//! The session the protocol library runs on, kept in a SQLCipher database of our own.
//!
//! It holds the authorization keys of the account, so it is the most sensitive
//! file there is: opened with a raw key, on a SQLCipher build, never in clear.
//! The library's own storage is left out of the build: it would bring a second,
//! unencrypted SQLite. Beside the session it keeps what the adapter itself has to
//! remember from one run to the next: the values that say which application is
//! asking, and which picture each chat had.

use std::collections::HashMap;
use std::fmt;
use std::net::{SocketAddrV4, SocketAddrV6};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use grammers_client::session::types::{
    ChannelKind, ChannelState, DcOption, PeerAuth, PeerId, PeerInfo, PeerKind, UpdateState, UpdatesState,
};
use grammers_client::session::{BoxFuture, Session, SessionData};
use rusqlite::{Connection, OptionalExtension as _, params};
use zeroize::Zeroizing;

/// "ZSTG": tells this file apart from any other SQLite database of the program.
const APPLICATION_ID: i32 = 0x5A53_5447;
const SCHEMA_VERSION: i32 = 1;

/// The bits of `peer_info.subtype`, the same the library's own storage uses.
mod subtype {
    pub const USER_SELF: i64 = 1;
    pub const USER_BOT: i64 = 2;
    pub const MEGAGROUP: i64 = 4;
    pub const BROADCAST: i64 = 8;
    pub const GIGAGROUP: i64 = 12;
    pub const COMMUNITY: i64 = 16;
}

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS dc_home (
        id    INTEGER PRIMARY KEY CHECK (id = 1),
        dc_id INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS dc_option (
        dc_id    INTEGER PRIMARY KEY,
        ipv4     TEXT NOT NULL,
        ipv6     TEXT NOT NULL,
        auth_key BLOB
    );
    CREATE TABLE IF NOT EXISTS peer_info (
        peer_id INTEGER PRIMARY KEY,
        hash    INTEGER,
        subtype INTEGER
    );
    CREATE TABLE IF NOT EXISTS update_state (
        id   INTEGER PRIMARY KEY CHECK (id = 1),
        pts  INTEGER NOT NULL,
        qts  INTEGER NOT NULL,
        date INTEGER NOT NULL,
        seq  INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS channel_state (
        channel_id INTEGER PRIMARY KEY,
        pts        INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS meta (
        name  TEXT PRIMARY KEY,
        value BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS peer_photo (
        peer_id  INTEGER PRIMARY KEY,
        photo_id INTEGER NOT NULL,
        dc_id    INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS forum (
        channel_id INTEGER PRIMARY KEY
    ) WITHOUT ROWID;
";

/// The values that say which application is asking: Telegram's `api_id` and `api_hash`.
#[derive(Clone)]
pub struct AppKeys {
    pub id: i32,
    pub hash: Zeroizing<String>,
}

impl AppKeys {
    /// Reads them as the user gives them, `id:hash`. `None` when they cannot be that.
    pub fn parse(text: &str) -> Option<Self> {
        let (id, hash) = text.trim().split_once(':')?;
        let id: i32 = id.trim().parse().ok().filter(|id| *id > 0)?;
        let hash = hash.trim();
        (hash.len() == 32 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| Self { id, hash: Zeroizing::new(hash.to_ascii_lowercase()) })
    }

    /// The values this build of the program carries, so that entering an account asks
    /// for none: `ZAPSPACE_TELEGRAM_API_ID` and `ZAPSPACE_TELEGRAM_API_HASH`, read when
    /// the program is compiled. They are never in the repository. `None` in a build that
    /// was given none, or something that cannot be them: such a build asks the user.
    pub fn built_in() -> Option<Self> {
        let id = option_env!("ZAPSPACE_TELEGRAM_API_ID")?;
        let hash = option_env!("ZAPSPACE_TELEGRAM_API_HASH")?;
        Self::parse(&format!("{id}:{hash}"))
    }
}

impl fmt::Debug for AppKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AppKeys(..)")
    }
}

/// Why the store failed. Carries no key material and no row contents.
#[derive(Debug)]
pub enum StoreError {
    /// The linked SQLite is not SQLCipher: nothing would be encrypted.
    NotEncrypted,
    /// Wrong key, or the file is not one of ours.
    Locked,
    /// The file belongs to another program or to a newer version of this one.
    Foreign,
    /// A row that cannot be what we wrote.
    Corrupt(&'static str),
    Poisoned,
    Sqlite(rusqlite::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotEncrypted => {
                f.write_str("the SQLite engine is not SQLCipher, so the session would not be encrypted")
            }
            Self::Locked => f.write_str("the session store could not be unlocked (wrong key, or not a session store)"),
            Self::Foreign => f.write_str("the file is not a session store of this version"),
            Self::Corrupt(what) => write!(f, "the session store holds an invalid {what}"),
            Self::Poisoned => f.write_str("the session store lock is poisoned"),
            Self::Sqlite(error) => write!(f, "session store: {error}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

type Outcome<T> = Result<T, StoreError>;

/// What the sender asks for on every request, kept in memory because the
/// trait wants it without waiting.
struct Cache {
    home_dc: i32,
    dc_options: HashMap<i32, DcOption>,
}

pub struct Store {
    conn: Mutex<Connection>,
    cache: Mutex<Cache>,
}

impl Store {
    /// Opens (or creates) `path` with `key`. Nothing is read or written before
    /// the engine has proved to be SQLCipher and the key to be the right one.
    pub fn open(path: &Path, key: &[u8; 32]) -> Outcome<Self> {
        let conn = Connection::open(path)?;
        unlock(&conn, key)?;

        let application_id: i32 = conn.query_row("PRAGMA application_id", [], |row| row.get(0))?;
        let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))?;
        match (application_id, version, tables) {
            (0, 0, 0) => {
                conn.execute_batch(&format!(
                    "PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {SCHEMA_VERSION};"
                ))?;
            }
            (APPLICATION_ID, SCHEMA_VERSION, _) => {}
            _ => return Err(StoreError::Foreign),
        }
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        conn.execute_batch(SCHEMA)?;

        // The library's defaults (home DC and the well-known addresses) stay in
        // memory; only what the server told us goes to disk.
        let defaults = SessionData::default();
        let mut cache = Cache { home_dc: defaults.home_dc, dc_options: defaults.dc_options };
        if let Some(dc) = conn.query_row("SELECT dc_id FROM dc_home WHERE id = 1", [], |row| row.get(0)).optional()? {
            cache.home_dc = dc;
        }
        {
            let mut statement = conn.prepare("SELECT dc_id, ipv4, ipv6, auth_key FROM dc_option")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let ipv4: String = row.get(1)?;
                let ipv6: String = row.get(2)?;
                let auth_key: Option<Vec<u8>> = row.get(3)?;
                let option = DcOption {
                    id: row.get(0)?,
                    ipv4: ipv4.parse::<SocketAddrV4>().map_err(|_| StoreError::Corrupt("IPv4 address"))?,
                    ipv6: ipv6.parse::<SocketAddrV6>().map_err(|_| StoreError::Corrupt("IPv6 address"))?,
                    auth_key: auth_key
                        .map(|key| <[u8; 256]>::try_from(key).map_err(|_| StoreError::Corrupt("authorization key")))
                        .transpose()?,
                };
                cache.dc_options.insert(option.id, option);
            }
        }

        Ok(Self { conn: Mutex::new(conn), cache: Mutex::new(cache) })
    }

    fn conn(&self) -> Outcome<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StoreError::Poisoned)
    }

    fn cache(&self) -> Outcome<MutexGuard<'_, Cache>> {
        self.cache.lock().map_err(|_| StoreError::Poisoned)
    }

    /// A value of our own, next to the session: the API credentials live here,
    /// encrypted with everything else.
    pub fn meta(&self, name: &str) -> Outcome<Option<Zeroizing<Vec<u8>>>> {
        let conn = self.conn()?;
        let value: Option<Vec<u8>> =
            conn.query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| row.get(0)).optional()?;
        Ok(value.map(Zeroizing::new))
    }

    pub fn set_meta(&self, name: &str, value: &[u8]) -> Outcome<()> {
        self.conn()?.execute(
            "INSERT INTO meta (name, value) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET value = excluded.value",
            params![name, value],
        )?;
        Ok(())
    }

    /// Which datacenters hold an authorization key. Never the keys.
    #[cfg(test)]
    fn keyed_dcs(&self) -> Outcome<Vec<i32>> {
        let mut dcs: Vec<i32> = self
            .cache()?
            .dc_options
            .values()
            .filter(|option| option.auth_key.is_some())
            .map(|option| option.id)
            .collect();
        dcs.sort_unstable();
        Ok(dcs)
    }

    #[cfg(test)]
    fn peer_count(&self) -> Outcome<i64> {
        Ok(self.conn()?.query_row("SELECT count(*) FROM peer_info", [], |row| row.get(0))?)
    }

    /// The application's values, when the account was given them.
    pub fn app_keys(&self) -> Outcome<Option<AppKeys>> {
        let (Some(id), Some(hash)) = (self.meta("api_id")?, self.meta("api_hash")?) else { return Ok(None) };
        let text =
            |bytes: &[u8]| std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| StoreError::Corrupt("value"));
        let id = text(&id)?.parse().map_err(|_| StoreError::Corrupt("application id"))?;
        Ok(Some(AppKeys { id, hash: Zeroizing::new(text(&hash)?) }))
    }

    pub fn set_app_keys(&self, keys: &AppKeys) -> Outcome<()> {
        self.set_meta("api_id", keys.id.to_string().as_bytes())?;
        self.set_meta("api_hash", keys.hash.as_bytes())
    }

    pub fn forget_app_keys(&self) -> Outcome<()> {
        self.conn()?.execute("DELETE FROM meta WHERE name IN ('api_id', 'api_hash')", [])?;
        Ok(())
    }

    /// Forgets the account: its keys, where it lives, who it knows and where its
    /// updates stand. The application's values stay, so that entering again does not
    /// ask for them.
    pub fn forget_account(&self) -> Outcome<()> {
        self.conn()?.execute_batch(
            "BEGIN;
             DELETE FROM dc_home; DELETE FROM dc_option; DELETE FROM peer_info;
             DELETE FROM update_state; DELETE FROM channel_state; DELETE FROM peer_photo;
             DELETE FROM forum;
             COMMIT;",
        )?;
        let defaults = SessionData::default();
        let mut cache = self.cache()?;
        cache.home_dc = defaults.home_dc;
        cache.dc_options = defaults.dc_options;
        Ok(())
    }

    /// The account's own id, once it is in.
    pub fn me(&self) -> Outcome<Option<i64>> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT peer_id FROM peer_info WHERE subtype & ?1 AND peer_id > 0 LIMIT 1",
                [subtype::USER_SELF],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// What is kept of a peer, by the id it has in a list of dialogs: its hash and what
    /// kind of thing it is.
    fn peer_row(&self, dialog_id: i64) -> Option<(Option<i64>, Option<i64>)> {
        let conn = self.conn().ok()?;
        conn.query_row("SELECT hash, subtype FROM peer_info WHERE peer_id = ?1", [dialog_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .ok()
        .flatten()
    }

    /// Which picture a peer has now. Returns whether it is another than the one it
    /// was known to have: a peer seen for the first time has not changed its picture.
    pub fn picture_changed(&self, dialog_id: i64, photo: Option<(i64, i32)>) -> Outcome<bool> {
        let conn = self.conn()?;
        let known: Option<i64> = conn
            .query_row("SELECT photo_id FROM peer_photo WHERE peer_id = ?1", [dialog_id], |row| row.get(0))
            .optional()?;
        let (photo_id, dc_id) = photo.unwrap_or((0, 0));
        if known == Some(photo_id) {
            return Ok(false);
        }
        conn.execute(
            "INSERT OR REPLACE INTO peer_photo (peer_id, photo_id, dc_id) VALUES (?1, ?2, ?3)",
            params![dialog_id, photo_id, dc_id],
        )?;
        Ok(known.is_some())
    }

    /// Remembers which big groups sort their messages into topics, and which no longer do.
    pub fn set_forums(&self, groups: &[(i64, bool)]) -> Outcome<()> {
        let mut conn = self.conn()?;
        let transaction = conn.transaction()?;
        for (channel_id, forum) in groups {
            if *forum {
                transaction.execute("INSERT OR IGNORE INTO forum (channel_id) VALUES (?1)", [channel_id])?;
            } else {
                transaction.execute("DELETE FROM forum WHERE channel_id = ?1", [channel_id])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// The picture a peer has: its id and the datacenter that holds it.
    pub fn picture(&self, dialog_id: i64) -> Outcome<Option<(i64, i32)>> {
        let found: Option<(i64, i32)> = self
            .conn()?
            .query_row("SELECT photo_id, dc_id FROM peer_photo WHERE peer_id = ?1", [dialog_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        Ok(found.filter(|(photo_id, _)| *photo_id != 0))
    }

    fn store_home_dc(&self, dc_id: i32) -> Outcome<()> {
        self.cache()?.home_dc = dc_id;
        self.conn()?.execute(
            "INSERT INTO dc_home (id, dc_id) VALUES (1, ?1) ON CONFLICT (id) DO UPDATE SET dc_id = excluded.dc_id",
            [dc_id],
        )?;
        Ok(())
    }

    fn store_dc_option(&self, option: &DcOption) -> Outcome<()> {
        self.cache()?.dc_options.insert(option.id, option.clone());
        self.conn()?.execute(
            "INSERT OR REPLACE INTO dc_option (dc_id, ipv4, ipv6, auth_key) VALUES (?1, ?2, ?3, ?4)",
            params![
                option.id,
                option.ipv4.to_string(),
                option.ipv6.to_string(),
                option.auth_key.as_ref().map(|key| key.as_slice())
            ],
        )?;
        Ok(())
    }

    fn load_peer(conn: &Connection, peer: PeerId) -> Outcome<Option<PeerInfo>> {
        // The "self" id is a marker, not a row: the account is whichever user
        // row carries the self bit.
        let row: Option<(i64, Option<i64>, Option<i64>)> = match peer.bot_api_dialog_id() {
            Some(id) => conn
                .query_row("SELECT peer_id, hash, subtype FROM peer_info WHERE peer_id = ?1", [id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .optional()?,
            None => conn
                .query_row(
                    "SELECT peer_id, hash, subtype FROM peer_info WHERE subtype & ?1 AND peer_id > 0 LIMIT 1",
                    [subtype::USER_SELF],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?,
        };
        let Some((id, hash, subtype)) = row else { return Ok(None) };
        let auth = hash.map(PeerAuth::from_hash);
        Ok(Some(match peer.kind() {
            PeerKind::User => PeerInfo::User {
                id,
                auth,
                bot: subtype.map(|bits| bits & subtype::USER_BOT != 0),
                is_self: subtype.map(|bits| bits & subtype::USER_SELF != 0),
            },
            PeerKind::Chat => PeerInfo::Chat { id: bare_id(peer)? },
            PeerKind::Channel => PeerInfo::Channel {
                id: bare_id(peer)?,
                auth,
                kind: subtype.and_then(|bits| {
                    if bits & subtype::COMMUNITY != 0 {
                        Some(ChannelKind::Community)
                    } else if bits & subtype::GIGAGROUP == subtype::GIGAGROUP {
                        Some(ChannelKind::Gigagroup)
                    } else if bits & subtype::BROADCAST != 0 {
                        Some(ChannelKind::Broadcast)
                    } else if bits & subtype::MEGAGROUP != 0 {
                        Some(ChannelKind::Megagroup)
                    } else {
                        None
                    }
                }),
            },
        }))
    }

    fn store_peers(&self, peers: Vec<PeerInfo>) -> Outcome<()> {
        let mut conn = self.conn()?;
        let transaction = conn.transaction()?;
        for peer in peers {
            // What is already known is kept: a peer seen without its hash must
            // not erase the hash an earlier sighting brought.
            let peer = match Self::load_peer(&transaction, peer.id())? {
                Some(mut known) => {
                    known.extend_info(&peer);
                    known
                }
                None => peer,
            };
            let subtype = match &peer {
                PeerInfo::User { bot, is_self, .. } => match (bot.unwrap_or_default(), is_self.unwrap_or_default()) {
                    (false, false) => None,
                    (bot, is_self) => {
                        Some(i64::from(bot) * subtype::USER_BOT + i64::from(is_self) * subtype::USER_SELF)
                    }
                },
                PeerInfo::Chat { .. } => None,
                PeerInfo::Channel { kind, .. } => kind.map(|kind| match kind {
                    ChannelKind::Megagroup => subtype::MEGAGROUP,
                    ChannelKind::Broadcast => subtype::BROADCAST,
                    ChannelKind::Gigagroup => subtype::GIGAGROUP,
                    ChannelKind::Community => subtype::COMMUNITY,
                }),
            };
            let id = peer.id().bot_api_dialog_id().ok_or(StoreError::Corrupt("peer id"))?;
            let hash = match &peer {
                PeerInfo::Chat { .. } => None,
                other => other.auth().map(PeerAuth::hash),
            };
            transaction.execute(
                "INSERT OR REPLACE INTO peer_info (peer_id, hash, subtype) VALUES (?1, ?2, ?3)",
                params![id, hash, subtype],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn load_updates_state(&self) -> Outcome<UpdatesState> {
        let conn = self.conn()?;
        let mut state = conn
            .query_row("SELECT pts, qts, date, seq FROM update_state WHERE id = 1", [], |row| {
                Ok(UpdatesState {
                    pts: row.get(0)?,
                    qts: row.get(1)?,
                    date: row.get(2)?,
                    seq: row.get(3)?,
                    channels: Vec::new(),
                })
            })
            .optional()?
            .unwrap_or_default();
        let mut statement = conn.prepare("SELECT channel_id, pts FROM channel_state ORDER BY channel_id")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            state.channels.push(ChannelState { id: row.get(0)?, pts: row.get(1)? });
        }
        Ok(state)
    }

    fn store_update_state(&self, update: UpdateState) -> Outcome<()> {
        let mut conn = self.conn()?;
        let transaction = conn.transaction()?;
        // The row always exists from here on, so the partial writes below are
        // plain updates.
        transaction
            .execute("INSERT OR IGNORE INTO update_state (id, pts, qts, date, seq) VALUES (1, 0, 0, 0, 0)", [])?;
        match update {
            UpdateState::All(state) => {
                transaction.execute(
                    "UPDATE update_state SET pts = ?1, qts = ?2, date = ?3, seq = ?4 WHERE id = 1",
                    params![state.pts, state.qts, state.date, state.seq],
                )?;
                transaction.execute("DELETE FROM channel_state", [])?;
                for channel in state.channels {
                    transaction.execute(
                        "INSERT OR REPLACE INTO channel_state (channel_id, pts) VALUES (?1, ?2)",
                        params![channel.id, channel.pts],
                    )?;
                }
            }
            UpdateState::Primary { pts, date, seq } => {
                transaction.execute(
                    "UPDATE update_state SET pts = ?1, date = ?2, seq = ?3 WHERE id = 1",
                    params![pts, date, seq],
                )?;
            }
            UpdateState::Secondary { qts } => {
                transaction.execute("UPDATE update_state SET qts = ?1 WHERE id = 1", [qts])?;
            }
            UpdateState::Channel { id, pts } => {
                transaction.execute(
                    "INSERT OR REPLACE INTO channel_state (channel_id, pts) VALUES (?1, ?2)",
                    params![id, pts],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }
}

impl crate::peers::Known for Store {
    fn hash(&self, dialog_id: i64) -> Option<i64> {
        self.peer_row(dialog_id)?.0
    }

    fn broadcast(&self, channel_id: i64) -> Option<bool> {
        let bits = self.peer_row(-(1_000_000_000_000 + channel_id))?.1?;
        if bits & subtype::COMMUNITY != 0 {
            None
        } else if bits & subtype::GIGAGROUP == subtype::GIGAGROUP || bits & subtype::MEGAGROUP != 0 {
            Some(false)
        } else if bits & subtype::BROADCAST != 0 {
            Some(true)
        } else {
            None
        }
    }

    fn bot(&self, user_id: i64) -> Option<bool> {
        Some(self.peer_row(user_id)?.1? & subtype::USER_BOT != 0)
    }

    fn forum(&self, channel_id: i64) -> bool {
        let Ok(conn) = self.conn() else { return false };
        conn.query_row("SELECT 1 FROM forum WHERE channel_id = ?1", [channel_id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }
}

fn bare_id(peer: PeerId) -> Outcome<i64> {
    peer.bare_id().ok_or(StoreError::Corrupt("peer id"))
}

/// Keys a fresh connection and proves the key is the right one.
fn unlock(conn: &Connection, key: &[u8; 32]) -> Outcome<()> {
    // Plain SQLite takes `PRAGMA key` and ignores it without a word. Only
    // SQLCipher answers this pragma, so no answer means: stop before writing.
    let engine: Option<String> = conn.query_row("PRAGMA cipher_version", [], |row| row.get(0)).optional()?;
    if engine.is_none_or(|version| version.is_empty()) {
        return Err(StoreError::NotEncrypted);
    }

    // `x'…'` is a raw key: no passphrase derivation runs.
    let mut statement = Zeroizing::new(String::with_capacity(96));
    statement.push_str("PRAGMA key = \"x'");
    for byte in key {
        use fmt::Write as _;
        let _ = write!(statement, "{byte:02x}");
    }
    statement.push_str("'\";");
    conn.execute_batch(&statement)?;

    // SQLCipher only notices a wrong key when it reads the first page.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get::<_, i64>(0))
        .map_err(|_| StoreError::Locked)?;
    Ok(())
}

// Every write is a handful of rows, done at once on the calling thread; the
// futures the trait asks for are already resolved. The adapter proper may want
// `spawn_blocking` for the peer batches of a large dialog list.
fn done<'a, T: Send + 'a>(outcome: Outcome<T>) -> BoxFuture<'a, Outcome<T>> {
    Box::pin(std::future::ready(outcome))
}

impl Session for Store {
    type Error = StoreError;

    fn home_dc_id(&self) -> Outcome<i32> {
        Ok(self.cache()?.home_dc)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Outcome<()>> {
        done(self.store_home_dc(dc_id))
    }

    fn dc_option(&self, dc_id: i32) -> Outcome<Option<DcOption>> {
        Ok(self.cache()?.dc_options.get(&dc_id).cloned())
    }

    fn set_dc_option(&self, dc_option: &DcOption) -> BoxFuture<'_, Outcome<()>> {
        done(self.store_dc_option(dc_option))
    }

    fn peer(&self, peer: PeerId) -> BoxFuture<'_, Outcome<Option<PeerInfo>>> {
        done(self.conn().and_then(|conn| Self::load_peer(&conn, peer)))
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Outcome<()>> {
        done(self.store_peers(vec![peer]))
    }

    fn cache_peers(&self, peers: Vec<PeerInfo>) -> BoxFuture<'_, Outcome<()>> {
        done(self.store_peers(peers))
    }

    fn updates_state(&self) -> BoxFuture<'_, Outcome<UpdatesState>> {
        done(self.load_updates_state())
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Outcome<()>> {
        done(self.store_update_state(update))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const KEY: [u8; 32] = [7; 32];

    fn wait<T>(future: BoxFuture<'_, T>) -> T {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(future)
    }

    fn fresh() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device.db");
        (dir, path)
    }

    #[test]
    fn the_file_is_encrypted_on_disk() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        session.set_meta("api_hash", b"0123456789abcdef0123456789abcdef").unwrap();
        wait(session.set_home_dc_id(4)).unwrap();
        drop(session);

        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.starts_with(b"SQLite format 3"), "the header is in clear");
        let needle = b"0123456789abcdef0123456789abcdef";
        assert!(!bytes.windows(needle.len()).any(|window| window == needle), "a stored value is in clear");
        for suffix in ["-wal", "-shm"] {
            let mut side = path.clone().into_os_string();
            side.push(suffix);
            if let Ok(bytes) = std::fs::read(side) {
                assert!(!bytes.windows(needle.len()).any(|window| window == needle), "{suffix} holds a value in clear");
            }
        }
    }

    #[test]
    fn a_wrong_key_does_not_open_it() {
        let (_dir, path) = fresh();
        drop(Store::open(&path, &KEY).unwrap());
        assert!(matches!(Store::open(&path, &[8; 32]), Err(StoreError::Locked)));
        assert!(Store::open(&path, &KEY).is_ok());
    }

    #[test]
    fn a_plain_sqlite_file_is_refused() {
        let (_dir, path) = fresh();
        let plain = Connection::open(&path).unwrap();
        plain.execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);").unwrap();
        drop(plain);
        assert!(matches!(Store::open(&path, &KEY), Err(StoreError::Locked)));
    }

    #[test]
    fn another_programs_encrypted_file_is_refused() {
        let (_dir, path) = fresh();
        let other = Connection::open(&path).unwrap();
        unlock(&other, &KEY).unwrap();
        other.execute_batch("PRAGMA application_id = 1; CREATE TABLE t (x);").unwrap();
        drop(other);
        assert!(matches!(Store::open(&path, &KEY), Err(StoreError::Foreign)));
    }

    #[test]
    fn a_new_store_knows_where_to_connect() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        let defaults = SessionData::default();
        assert_eq!(session.home_dc_id().unwrap(), defaults.home_dc);
        assert!(defaults.dc_options.len() >= 5);
        for (id, option) in &defaults.dc_options {
            assert_eq!(session.dc_option(*id).unwrap().as_ref(), Some(option));
        }
        assert_eq!(session.dc_option(999).unwrap(), None);
        assert!(session.keyed_dcs().unwrap().is_empty());
    }

    #[test]
    fn the_home_dc_and_its_key_survive_a_restart() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        let mut option = session.dc_option(4).unwrap().unwrap();
        option.auth_key = Some([0xAB; 256]);
        wait(session.set_dc_option(&option)).unwrap();
        wait(session.set_home_dc_id(4)).unwrap();
        assert_eq!(session.dc_option(4).unwrap().unwrap(), option);
        drop(session);

        let session = Store::open(&path, &KEY).unwrap();
        assert_eq!(session.home_dc_id().unwrap(), 4);
        assert_eq!(session.dc_option(4).unwrap().unwrap(), option);
        assert_eq!(session.keyed_dcs().unwrap(), vec![4]);
        // The others are still the defaults.
        assert!(session.dc_option(2).unwrap().unwrap().auth_key.is_none());

        // Signing out clears the key.
        option.auth_key = None;
        wait(session.set_dc_option(&option)).unwrap();
        drop(session);
        assert!(Store::open(&path, &KEY).unwrap().keyed_dcs().unwrap().is_empty());
    }

    #[test]
    fn peers_are_remembered_and_never_lose_what_was_known() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        let user =
            PeerInfo::User { id: 777, auth: Some(PeerAuth::from_hash(-42)), bot: Some(true), is_self: Some(false) };
        let chat = PeerInfo::Chat { id: 55 };
        let channel = PeerInfo::Channel {
            id: 1234567890,
            auth: Some(PeerAuth::from_hash(99)),
            kind: Some(ChannelKind::Broadcast),
        };
        wait(session.cache_peers(vec![user.clone(), chat.clone(), channel.clone()])).unwrap();

        assert_eq!(wait(session.peer(user.id())).unwrap(), Some(user.clone()));
        assert_eq!(wait(session.peer(chat.id())).unwrap(), Some(chat.clone()));
        assert_eq!(wait(session.peer(channel.id())).unwrap(), Some(channel.clone()));
        assert_eq!(wait(session.peer(PeerId::user_unchecked(1))).unwrap(), None);
        assert_eq!(wait(session.peer_ref(channel.id())).unwrap().map(|peer| peer.auth.hash()), Some(99));

        // A later sighting without the hash (a "min" peer) keeps the hash.
        wait(session.cache_peer(PeerInfo::User { id: 777, auth: None, bot: None, is_self: None })).unwrap();
        wait(session.cache_peer(PeerInfo::Channel { id: 1234567890, auth: None, kind: None })).unwrap();
        assert_eq!(wait(session.peer(user.id())).unwrap(), Some(user));
        assert_eq!(wait(session.peer(channel.id())).unwrap(), Some(channel));
        assert_eq!(session.peer_count().unwrap(), 3);
    }

    #[test]
    fn every_kind_of_channel_comes_back_as_it_went() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        let kinds = [ChannelKind::Broadcast, ChannelKind::Megagroup, ChannelKind::Gigagroup, ChannelKind::Community];
        for (index, kind) in kinds.into_iter().enumerate() {
            let peer =
                PeerInfo::Channel { id: 1000 + index as i64, auth: Some(PeerAuth::from_hash(1)), kind: Some(kind) };
            wait(session.cache_peer(peer.clone())).unwrap();
            assert_eq!(wait(session.peer(peer.id())).unwrap(), Some(peer));
        }
    }

    #[test]
    fn the_account_itself_is_found_without_its_id() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        assert_eq!(wait(session.peer(PeerId::self_user())).unwrap(), None);

        let me = PeerInfo::User { id: 4242, auth: Some(PeerAuth::from_hash(5)), bot: Some(false), is_self: Some(true) };
        wait(session.cache_peer(PeerInfo::User {
            id: 1,
            auth: Some(PeerAuth::from_hash(6)),
            bot: Some(true),
            is_self: Some(false),
        }))
        .unwrap();
        wait(session.cache_peer(me.clone())).unwrap();
        drop(session);

        let session = Store::open(&path, &KEY).unwrap();
        assert_eq!(wait(session.peer(PeerId::self_user())).unwrap(), Some(me));
    }

    #[test]
    fn the_update_state_is_written_piece_by_piece() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        assert_eq!(wait(session.updates_state()).unwrap(), UpdatesState::default());

        // A partial write on an empty store must not be lost.
        wait(session.set_update_state(UpdateState::Secondary { qts: 3 })).unwrap();
        assert_eq!(wait(session.updates_state()).unwrap().qts, 3);

        let all = UpdatesState {
            pts: 10,
            qts: 20,
            date: 30,
            seq: 40,
            channels: vec![ChannelState { id: 1, pts: 100 }, ChannelState { id: 2, pts: 200 }],
        };
        wait(session.set_update_state(UpdateState::All(all.clone()))).unwrap();
        assert_eq!(wait(session.updates_state()).unwrap(), all);

        wait(session.set_update_state(UpdateState::Primary { pts: 11, date: 31, seq: 41 })).unwrap();
        wait(session.set_update_state(UpdateState::Secondary { qts: 21 })).unwrap();
        wait(session.set_update_state(UpdateState::Channel { id: 2, pts: 201 })).unwrap();
        wait(session.set_update_state(UpdateState::Channel { id: 3, pts: 300 })).unwrap();
        drop(session);

        let session = Store::open(&path, &KEY).unwrap();
        let expected = UpdatesState {
            pts: 11,
            qts: 21,
            date: 31,
            seq: 41,
            channels: vec![
                ChannelState { id: 1, pts: 100 },
                ChannelState { id: 2, pts: 201 },
                ChannelState { id: 3, pts: 300 },
            ],
        };
        assert_eq!(wait(session.updates_state()).unwrap(), expected);

        // `All` replaces the channels too: one that left is forgotten.
        wait(session.set_update_state(UpdateState::All(UpdatesState { channels: Vec::new(), ..all.clone() }))).unwrap();
        assert!(wait(session.updates_state()).unwrap().channels.is_empty());
    }

    #[test]
    fn our_own_values_are_kept_beside_the_session() {
        let (_dir, path) = fresh();
        let session = Store::open(&path, &KEY).unwrap();
        assert!(session.meta("api_id").unwrap().is_none());
        session.set_meta("api_id", b"12345").unwrap();
        session.set_meta("api_id", b"67890").unwrap();
        drop(session);
        let session = Store::open(&path, &KEY).unwrap();
        assert_eq!(session.meta("api_id").unwrap().unwrap().as_slice(), b"67890");
    }

    /// The library accepts it where it accepts its own storage. Compiling is
    /// the test; nothing connects.
    #[test]
    fn the_library_takes_it_as_a_session() {
        fn accepted<S>(_: &Arc<S>)
        where
            S: Session,
            S::Error: std::error::Error + Send + Sync + 'static,
        {
        }
        let (_dir, path) = fresh();
        let session = Arc::new(Store::open(&path, &KEY).unwrap());
        accepted(&session);
        let _pool: fn(Arc<Store>, i32) -> grammers_client::SenderPool =
            |session, api_id| grammers_client::SenderPool::new(session, api_id);
    }
}
