//! The sticker library: one encrypted file for the whole workspace, shared by
//! every account.
//!
//! A sticker is small (a WebP of at most half a megabyte, a preview, sometimes a
//! short sound), so each is a row and the whole of it is a blob. Listing never
//! reads a blob: the window asks for a preview when a sticker is on screen and
//! for the file when one is sent.
//!
//! The stickers an account keeps as favourites on the phone are in here too, each
//! tied to the account it is a favourite of: one that stops being a favourite there
//! leaves, unless it was kept here on purpose as well.

use std::fmt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, params};
use zapspace_model::{SecretKey, Timestamp};

use crate::archive::{Access, connect, restrict_permissions};
use crate::error::StoreError;

const LATEST: i64 = 2;

/// "ZAPF" (figurinhas), so the file is not taken for a message archive.
const APPLICATION_ID: i64 = 0x5A41_5046;

const V1: &str = "
CREATE TABLE sticker (
    id       INTEGER PRIMARY KEY,
    webp     BLOB    NOT NULL,
    preview  BLOB    NOT NULL,
    width    INTEGER NOT NULL,
    height   INTEGER NOT NULL,
    animated INTEGER NOT NULL DEFAULT 0,
    sound    BLOB,
    sound_ms INTEGER NOT NULL DEFAULT 0,
    added    INTEGER NOT NULL,
    used     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX sticker_recent ON sticker (used DESC, added DESC);
";

/// Which stickers are favourites on the phone of which account, by the name the service
/// knows each by. `phone` marks a sticker that is here only because it is one of those.
const V2: &str = "
ALTER TABLE sticker ADD COLUMN phone INTEGER NOT NULL DEFAULT 0;
CREATE TABLE favorite (
    account TEXT    NOT NULL,
    hash    TEXT    NOT NULL,
    sticker INTEGER NOT NULL,
    PRIMARY KEY (account, hash)
) WITHOUT ROWID;
CREATE INDEX favorite_sticker ON favorite (sticker);
";

/// The most stickers the library takes. Past this the user removes some first.
pub const MAX_STICKERS: usize = 2000;

/// A sticker as it goes into the library, or comes out to be sent.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct StickerData {
    pub webp: Vec<u8>,
    /// A small PNG of it.
    pub preview: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    /// The audio it plays, if any, and how long that is.
    pub sound: Option<Vec<u8>>,
    pub sound_ms: u32,
}

impl fmt::Debug for StickerData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StickerData")
            .field("bytes", &self.webp.len())
            .field("animated", &self.animated)
            .field("sound_ms", &self.sound_ms)
            .finish_non_exhaustive()
    }
}

/// One line of the library: everything but the bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StickerEntry {
    pub id: i64,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    /// 0 for a silent one.
    pub sound_ms: u32,
}

/// What [`StickerVault::add`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    New(i64),
    /// The very same sticker (and sound) was there already.
    Known(i64),
    /// The library is full.
    Full,
}

pub struct StickerVault {
    conn: Mutex<Connection>,
}

impl StickerVault {
    /// Opens the library at `path`, creating and encrypting it if it does not exist.
    pub fn open(path: &Path, key: &SecretKey) -> Result<Self, StoreError> {
        let conn = connect(path, key, Access::ReadWrite)?;
        // A handful of rows are ever read at once: the smallest cache will do.
        conn.execute_batch("PRAGMA cache_size = -256;")?;
        let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if current > LATEST {
            return Err(StoreError::SchemaTooNew { found: current, supported: LATEST });
        }
        if current < LATEST {
            let tx = conn.unchecked_transaction()?;
            if current < 1 {
                tx.execute_batch(V1)?;
            }
            tx.execute_batch(V2)?;
            tx.execute_batch(&format!("PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {LATEST};"))?;
            tx.commit()?;
        }
        restrict_permissions(path);
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps a sticker. The same one twice is one sticker, which only moves to the front.
    /// One that was here as a favourite of the phone stays from now on, whatever the phone does.
    pub fn add(&self, sticker: &StickerData, now: Timestamp) -> Result<Added, StoreError> {
        let conn = self.conn();
        let added = keep(&conn, sticker, now, false)?;
        if let Added::Known(id) = added {
            conn.prepare_cached("UPDATE sticker SET used = ?2, phone = 0 WHERE id = ?1")?
                .execute(params![id, now.as_millis()])?;
        }
        Ok(added)
    }

    /// Keeps a sticker that is a favourite on the phone of `account`, where the service
    /// knows it by `hash`. One that is here already is only tied to the account, and
    /// stays where it is in the list.
    pub fn favorite(
        &self,
        account: &str,
        hash: &str,
        sticker: &StickerData,
        now: Timestamp,
    ) -> Result<Added, StoreError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let added = keep(&tx, sticker, now, true)?;
        if let Added::New(id) | Added::Known(id) = added {
            tx.prepare_cached("INSERT OR REPLACE INTO favorite (account, hash, sticker) VALUES (?1, ?2, ?3)")?
                .execute(params![account, hash, id])?;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Whether the favourite `hash` of `account` is here already.
    pub fn is_favorite(&self, account: &str, hash: &str) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM favorite WHERE account = ?1 AND hash = ?2)")?
            .query_row([account, hash], |row| row.get(0))?)
    }

    /// The sticker is no longer a favourite on the phone of `account`. It leaves the
    /// library when it was here only for that, and is a favourite of no other account.
    /// Whether it left.
    pub fn unfavorite(&self, account: &str, hash: &str) -> Result<bool, StoreError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let sticker: Option<i64> = tx
            .prepare_cached("SELECT sticker FROM favorite WHERE account = ?1 AND hash = ?2")?
            .query_row([account, hash], |row| row.get(0))
            .optional()?;
        let Some(sticker) = sticker else { return Ok(false) };
        tx.prepare_cached("DELETE FROM favorite WHERE account = ?1 AND hash = ?2")?.execute([account, hash])?;
        let left = tx
            .prepare_cached(
                "DELETE FROM sticker WHERE id = ?1 AND phone = 1
                 AND NOT EXISTS (SELECT 1 FROM favorite WHERE sticker = ?1)",
            )?
            .execute([sticker])?
            > 0;
        tx.commit()?;
        Ok(left)
    }

    /// The library, the most recently used (or added) first.
    pub fn list(&self) -> Result<Vec<StickerEntry>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT id, width, height, animated, sound_ms FROM sticker ORDER BY used DESC, added DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(StickerEntry {
                id: row.get(0)?,
                width: row.get(1)?,
                height: row.get(2)?,
                animated: row.get(3)?,
                sound_ms: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The small PNG of a sticker.
    pub fn preview(&self, id: i64) -> Result<Option<Vec<u8>>, StoreError> {
        let conn = self.conn();
        Ok(conn
            .prepare_cached("SELECT preview FROM sticker WHERE id = ?1")?
            .query_row([id], |row| row.get(0))
            .optional()?)
    }

    /// The whole of a sticker, to send it.
    pub fn get(&self, id: i64) -> Result<Option<StickerData>, StoreError> {
        let conn = self.conn();
        let found = conn
            .prepare_cached(
                "SELECT webp, preview, width, height, animated, sound, sound_ms FROM sticker WHERE id = ?1",
            )?
            .query_row([id], |row| {
                Ok(StickerData {
                    webp: row.get(0)?,
                    preview: row.get(1)?,
                    width: row.get(2)?,
                    height: row.get(3)?,
                    animated: row.get(4)?,
                    sound: row.get(5)?,
                    sound_ms: row.get(6)?,
                })
            })
            .optional()?;
        Ok(found)
    }

    /// The sticker was just sent: it goes to the front of the list.
    pub fn touch(&self, id: i64, now: Timestamp) -> Result<(), StoreError> {
        self.conn()
            .prepare_cached("UPDATE sticker SET used = ?2 WHERE id = ?1")?
            .execute(params![id, now.as_millis()])?;
        Ok(())
    }

    /// Takes a sticker out of the library. Whether there was one.
    pub fn remove(&self, id: i64) -> Result<bool, StoreError> {
        let conn = self.conn();
        conn.prepare_cached("DELETE FROM favorite WHERE sticker = ?1")?.execute([id])?;
        Ok(conn.prepare_cached("DELETE FROM sticker WHERE id = ?1")?.execute([id])? > 0)
    }

    pub fn count(&self) -> Result<usize, StoreError> {
        let count: i64 = self.conn().query_row("SELECT count(*) FROM sticker", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }
}

/// Puts a sticker in the library unless the very same one (and sound) is there.
/// `phone` says that it comes as a favourite of the phone.
fn keep(conn: &Connection, sticker: &StickerData, now: Timestamp, phone: bool) -> Result<Added, StoreError> {
    let known: Option<i64> = conn
        .prepare_cached("SELECT id FROM sticker WHERE length(webp) = ?1 AND webp = ?2 AND sound IS ?3")?
        .query_row(params![sticker.webp.len() as i64, sticker.webp, sticker.sound], |row| row.get(0))
        .optional()?;
    if let Some(id) = known {
        return Ok(Added::Known(id));
    }
    let count: i64 = conn.query_row("SELECT count(*) FROM sticker", [], |row| row.get(0))?;
    if count >= MAX_STICKERS as i64 {
        return Ok(Added::Full);
    }
    conn.prepare_cached(
        "INSERT INTO sticker (webp, preview, width, height, animated, sound, sound_ms, added, used, phone)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
    )?
    .execute(params![
        sticker.webp,
        sticker.preview,
        sticker.width,
        sticker.height,
        sticker.animated,
        sticker.sound,
        if sticker.sound.is_some() { sticker.sound_ms.max(1) } else { 0 },
        now.as_millis(),
        phone,
    ])?;
    Ok(Added::New(conn.last_insert_rowid()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SecretKey {
        SecretKey::from_bytes([9; 32])
    }

    fn sticker(seed: u8) -> StickerData {
        StickerData {
            webp: vec![seed; 600],
            preview: vec![seed, 1, 2],
            width: 512,
            height: 512,
            ..StickerData::default()
        }
    }

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_secs(secs)
    }

    #[test]
    fn a_sticker_is_kept_listed_and_read_back_whole() {
        let dir = tempfile::tempdir().unwrap();
        let vault = StickerVault::open(&dir.path().join("stickers.db"), &key()).unwrap();
        let loud = StickerData { sound: Some(vec![5; 40]), sound_ms: 1800, animated: true, ..sticker(1) };
        let Added::New(id) = vault.add(&loud, at(10)).unwrap() else { panic!("not added") };

        assert_eq!(
            vault.list().unwrap(),
            [StickerEntry { id, width: 512, height: 512, animated: true, sound_ms: 1800 }]
        );
        assert_eq!(vault.preview(id).unwrap(), Some(vec![1, 1, 2]));
        assert_eq!(vault.get(id).unwrap(), Some(loud));
        assert_eq!(vault.get(id + 1).unwrap(), None);
        assert_eq!(vault.count().unwrap(), 1);
    }

    #[test]
    fn the_same_sticker_twice_is_one_and_a_sound_makes_it_another() {
        let dir = tempfile::tempdir().unwrap();
        let vault = StickerVault::open(&dir.path().join("stickers.db"), &key()).unwrap();
        let Added::New(first) = vault.add(&sticker(1), at(10)).unwrap() else { panic!() };
        assert_eq!(vault.add(&sticker(1), at(20)).unwrap(), Added::Known(first));
        let loud = StickerData { sound: Some(vec![5; 40]), sound_ms: 900, ..sticker(1) };
        assert!(matches!(vault.add(&loud, at(30)).unwrap(), Added::New(other) if other != first));
        assert_eq!(vault.add(&loud, at(40)).unwrap(), Added::Known(first + 1));
        assert_eq!(vault.count().unwrap(), 2);
    }

    #[test]
    fn the_list_puts_what_was_used_last_first_and_removal_is_final() {
        let dir = tempfile::tempdir().unwrap();
        let vault = StickerVault::open(&dir.path().join("stickers.db"), &key()).unwrap();
        let ids: Vec<i64> = (1..=3u8)
            .map(|seed| match vault.add(&sticker(seed), at(i64::from(seed))).unwrap() {
                Added::New(id) => id,
                other => panic!("{other:?}"),
            })
            .collect();
        let order = |vault: &StickerVault| vault.list().unwrap().into_iter().map(|entry| entry.id).collect::<Vec<_>>();
        assert_eq!(order(&vault), [ids[2], ids[1], ids[0]]);
        vault.touch(ids[0], at(50)).unwrap();
        assert_eq!(order(&vault), [ids[0], ids[2], ids[1]]);
        assert!(vault.remove(ids[2]).unwrap());
        assert!(!vault.remove(ids[2]).unwrap());
        assert_eq!(order(&vault), [ids[0], ids[1]]);
    }

    #[test]
    fn a_favourite_of_the_phone_comes_once_and_leaves_with_the_last_account_that_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let vault = StickerVault::open(&dir.path().join("stickers.db"), &key()).unwrap();
        let Added::New(id) = vault.favorite("work", "h1", &sticker(1), at(10)).unwrap() else { panic!() };
        assert!(vault.is_favorite("work", "h1").unwrap() && !vault.is_favorite("home", "h1").unwrap());
        // Told again, and a favourite of another account too: still one sticker.
        assert_eq!(vault.favorite("work", "h1", &sticker(1), at(20)).unwrap(), Added::Known(id));
        assert_eq!(vault.favorite("home", "h1", &sticker(1), at(30)).unwrap(), Added::Known(id));
        assert_eq!(vault.count().unwrap(), 1);

        assert!(!vault.unfavorite("work", "h1").unwrap(), "the other account still has it");
        assert!(!vault.unfavorite("work", "h1").unwrap());
        assert_eq!(vault.count().unwrap(), 1);
        assert!(vault.unfavorite("home", "h1").unwrap());
        assert_eq!(vault.count().unwrap(), 0);
        assert!(!vault.unfavorite("home", "never").unwrap());
    }

    #[test]
    fn what_was_kept_here_on_purpose_stays_when_the_phone_lets_go_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let vault = StickerVault::open(&dir.path().join("stickers.db"), &key()).unwrap();
        // Here before it was a favourite there.
        let Added::New(mine) = vault.add(&sticker(1), at(10)).unwrap() else { panic!() };
        assert_eq!(vault.favorite("work", "h1", &sticker(1), at(20)).unwrap(), Added::Known(mine));
        assert!(!vault.unfavorite("work", "h1").unwrap());
        // A favourite there first, then kept here.
        let Added::New(theirs) = vault.favorite("work", "h2", &sticker(2), at(30)).unwrap() else { panic!() };
        assert_eq!(vault.add(&sticker(2), at(40)).unwrap(), Added::Known(theirs));
        assert!(!vault.unfavorite("work", "h2").unwrap());
        assert_eq!(vault.count().unwrap(), 2);

        // Taken out here, it is not a favourite of anybody here any more.
        vault.favorite("work", "h3", &sticker(3), at(50)).unwrap();
        let third = vault.list().unwrap()[0].id;
        assert!(vault.remove(third).unwrap());
        assert!(!vault.is_favorite("work", "h3").unwrap());
    }

    #[test]
    fn a_library_of_before_the_favourites_is_brought_up_with_what_it_had() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stickers.db");
        {
            let conn = connect(&path, &key(), Access::ReadWrite).unwrap();
            conn.execute_batch(V1).unwrap();
            conn.execute_batch(&format!("PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = 1;")).unwrap();
            conn.execute(
                "INSERT INTO sticker (webp, preview, width, height, added, used) VALUES (x'0102', x'03', 512, 512, 5, 5)",
                [],
            )
            .unwrap();
        }
        let vault = StickerVault::open(&path, &key()).unwrap();
        assert_eq!(vault.count().unwrap(), 1);
        assert!(matches!(vault.favorite("work", "h1", &sticker(1), at(10)).unwrap(), Added::New(_)));
        drop(vault);
        assert_eq!(StickerVault::open(&path, &key()).unwrap().count().unwrap(), 2);
    }

    #[test]
    fn the_library_is_encrypted_and_survives_being_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stickers.db");
        let secret = StickerData { webp: b"FIGURINHA-SECRETA-FIGURINHA-SECRETA".repeat(20), ..sticker(1) };
        {
            let vault = StickerVault::open(&path, &key()).unwrap();
            vault.add(&secret, at(1)).unwrap();
        }
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(17).any(|window| window == b"FIGURINHA-SECRETA"), "the file holds it in clear");
        assert!(matches!(StickerVault::open(&path, &SecretKey::from_bytes([1; 32])), Err(StoreError::BadKey)));
        let again = StickerVault::open(&path, &key()).unwrap();
        assert_eq!(again.count().unwrap(), 1);
    }
}
