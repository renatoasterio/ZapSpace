use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Row, TransactionBehavior, named_params, params};
use zapspace_model::{
    CallOutcome, CallRecord, Change, Chat, ChatFilter, ChatFlags, ChatMeta, ContactInfo, Cursor, DeliveryStatus, Extra,
    Folder, FolderRules, Jid, LinkPreview, MediaInfo, Message, MessageChange, MessageId, MessageKind, MessagePage,
    Once, Origin, OutgoingMedia, Quote, Reaction, ReadTarget, SearchHit, SecretKey, StoredMessage, Timestamp, Unread,
};
use zeroize::Zeroizing;

use crate::error::StoreError;
use crate::schema;
use crate::text::{excerpt, fts_query};

const MAX_PAGE: usize = 500;
const MAX_CHATS: usize = 5_000;
const MAX_HITS: usize = 200;

/// Makes the list entry of `chat` say what its newest message is, after one was removed or moved.
fn summarize_chat(tx: &rusqlite::Transaction<'_>, chat: &Jid) -> Result<(), StoreError> {
    let newest: Option<(i64, i64, Option<String>, bool)> = tx
        .prepare_cached(
            "SELECT ts, kind, body, from_me FROM message WHERE chat = ?1 ORDER BY ts DESC, seq DESC LIMIT 1",
        )?
        .query_row([chat.as_str()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .optional()?;
    let (ts, kind, body, from_me) = newest.unwrap_or((0, 0, None, false));
    tx.prepare_cached(
        "UPDATE chat SET last_ts = ?2, last_kind = ?3, last_text = ?4, last_from_me = ?5 WHERE jid = ?1",
    )?
    .execute(rusqlite::params![chat.as_str(), ts, kind, body.as_deref().map(excerpt), from_me])?;
    Ok(())
}

/// A profile picture as the archive keeps it: the picture, if there is one, and when it
/// was last looked up.
pub type KeptAvatar = (Option<Vec<u8>>, Timestamp);

/// The address a chat with the person of this phone number is kept under.
pub fn home_of(phone: &str) -> Jid {
    Jid::from(format!("{phone}@s.whatsapp.net"))
}

/// One person, one chat: a chat kept under an address that hides a phone number that
/// has become known is moved into the chat of that number, with its messages. A
/// message both chats have is kept once.
fn join_split_chats(tx: &rusqlite::Transaction<'_>) -> Result<usize, StoreError> {
    let split: Vec<(String, String)> = tx
        .prepare_cached(SPLIT_CHATS)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (hidden, phone) in &split {
        let home = home_of(phone);
        tx.prepare_cached(JOIN_CHAT)?.execute(named_params! { ":home": home.as_str(), ":hidden": hidden })?;
        tx.prepare_cached("UPDATE OR IGNORE message SET chat = ?1 WHERE chat = ?2")?
            .execute([home.as_str(), hidden.as_str()])?;
        // What is left is what the other chat already had.
        tx.prepare_cached("DELETE FROM message WHERE chat = ?1")?.execute([hidden])?;
        tx.prepare_cached("DELETE FROM chat WHERE jid = ?1")?.execute([hidden])?;
        summarize_chat(tx, &home)?;
    }
    Ok(split.len())
}

/// Keeps the sharp copy of an attachment in place of the lighter one a message is kept
/// with: what it looks like and the record it is downloaded from. The message stays as
/// it is, where it is. Nothing happens to a message that is not that attachment any
/// more (taken back, say) or is still going out.
fn sharpen(
    tx: &rusqlite::Transaction<'_>,
    message: &Message,
    media: &MediaInfo,
    raw: &[u8],
) -> Result<bool, StoreError> {
    let seq: Option<i64> = tx
        .prepare_cached(
            "SELECT m.seq FROM message AS m JOIN media AS d ON d.seq = m.seq
             WHERE m.chat = ?1 AND m.id = ?2 AND m.from_me = ?3 AND m.kind = ?4 AND d.outbox IS NULL",
        )?
        .query_row(
            rusqlite::params![message.chat.as_str(), message.id.as_str(), message.from_me, message.kind.code()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(seq) = seq else { return Ok(false) };
    tx.prepare_cached(
        "UPDATE media SET mime = ?2, size = ?3, width = ?4, height = ?5, thumb = COALESCE(?6, thumb) WHERE seq = ?1",
    )?
    .execute(rusqlite::params![
        seq,
        media.mime,
        i64::try_from(media.size).unwrap_or(i64::MAX),
        media.width,
        media.height,
        media.thumbnail,
    ])?;
    tx.prepare_cached(
        "INSERT INTO message_raw (seq, data) VALUES (?1, ?2) ON CONFLICT (seq) DO UPDATE SET data = excluded.data",
    )?
    .execute((seq, raw))?;
    Ok(true)
}

/// Marks, in `meta`, that the sharp copies kept as messages of their own were joined.
const SHARPER_JOINED: &str = "sharper_joined";

// ---------------------------------------------------------------------------
// SQL. Kept as constants so the tests can ask SQLite for their query plans.
// ---------------------------------------------------------------------------

const INSERT_MESSAGE: &str = "
    INSERT INTO message (chat, id, sender, sender_name, from_me, ts, kind, status, body, edited, quote, forwarded, extra)
    VALUES (:chat, :id, :sender, :sender_name, :from_me, :ts, :kind, :status, :body, :edited, :quote, :forwarded, :extra)
    ON CONFLICT (chat, id) DO NOTHING";

const INSERT_RAW: &str = "INSERT INTO message_raw (seq, data) VALUES (?1, ?2)";

const INSERT_MEDIA: &str = "
    INSERT INTO media (seq, mime, file_name, size, width, height, duration, animated, waveform, outbox, thumb)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)";

/// Folds the new messages of one chat into its list entry. The last-message
/// columns only move forward in time, so a late history batch cannot replace a
/// newer preview.
const UPSERT_CHAT_FROM_MESSAGES: &str = "
    INSERT INTO chat (jid, name, is_group, last_ts, last_kind, last_text, last_from_me, unread)
    VALUES (:jid, :name, :is_group, :ts, :kind, :text, :from_me, :unread)
    ON CONFLICT (jid) DO UPDATE SET
        name         = COALESCE(chat.name, excluded.name),
        last_kind    = CASE WHEN excluded.last_ts >= chat.last_ts
                            THEN excluded.last_kind    ELSE chat.last_kind    END,
        last_text    = CASE WHEN excluded.last_ts >= chat.last_ts
                            THEN excluded.last_text    ELSE chat.last_text    END,
        last_from_me = CASE WHEN excluded.last_ts >= chat.last_ts
                            THEN excluded.last_from_me ELSE chat.last_from_me END,
        last_ts      = max(chat.last_ts, excluded.last_ts),
        unread       = CASE WHEN :reset THEN excluded.unread ELSE chat.unread + excluded.unread END";

/// Applies a partial update: a `NULL` parameter means "leave as it is", except
/// for the mute, which is told apart by `:mute_set`.
const UPSERT_CHAT_META: &str = "
    INSERT INTO chat (jid, name, is_group, pinned, archived, muted_until, unread, flags)
    VALUES (:jid, :name, :is_group, COALESCE(:pinned, 0), COALESCE(:archived, 0),
            CASE WHEN :mute_set THEN :muted ELSE NULL END, COALESCE(:unread, 0), COALESCE(:flags, 0))
    ON CONFLICT (jid) DO UPDATE SET
        flags       = COALESCE(:flags, chat.flags),
        name        = COALESCE(:name, chat.name),
        pinned      = COALESCE(:pinned, chat.pinned),
        archived    = COALESCE(:archived, chat.archived),
        muted_until = CASE WHEN :mute_set THEN :muted ELSE chat.muted_until END,
        unread      = COALESCE(:unread, chat.unread)";

/// The chat was read on another device at `:until`: what came later is all that can
/// still be unread, and what comes later from before it is not (see `ingest`). The
/// count only goes down here, and the moment only forward.
const READ_UNTIL: &str = "
    UPDATE chat SET
        unread     = min(unread, (SELECT count(*) FROM message
                                  WHERE chat = :jid AND from_me = 0 AND ts > :until)),
        read_until = max(COALESCE(read_until, :until), :until)
    WHERE jid = :jid";

/// A message only moves forward: sent, delivered, read, played. `Failed` is
/// only reachable from `Pending`, but a receipt proves a "failed" message did
/// get through, so it may leave `Failed`.
const SET_STATUS: &str = "
    UPDATE message SET status = :status
    WHERE chat = :chat AND id = :id AND from_me = 1
      AND ((:status = :failed AND status = :pending)
        OR (:status < :failed AND (status = :failed OR status < :status)))";

/// A chat with the best name known for it: the address book's first, under the chat's
/// address or under its phone number, then what the chat was called, then the name
/// the person gave themselves.
///
/// A chat kept under a phone number also takes what was told under the address that
/// hides that number (`other`), which is where the names people give themselves arrive.
///
/// A Telegram address starts with a number too, which is not a phone number: it is
/// never looked up as one, or a chat would take the name of a stranger whose phone
/// happens to have the same digits.
const CHATS: &str = "
    SELECT c.jid,
           COALESCE(k.name, p.name,
                    (SELECT o.name FROM contact AS o
                     WHERE c.is_group = 0 AND c.jid NOT LIKE '%.tg'
                       AND o.phone = substr(c.jid, 1, instr(c.jid, '@') - 1)
                       AND o.name IS NOT NULL LIMIT 1),
                    c.name, k.push_name, p.push_name,
                    (SELECT o.push_name FROM contact AS o
                     WHERE c.is_group = 0 AND c.jid NOT LIKE '%.tg'
                       AND o.phone = substr(c.jid, 1, instr(c.jid, '@') - 1)
                       AND o.push_name IS NOT NULL LIMIT 1)),
           c.is_group, c.last_ts,
           c.last_kind, c.last_text, c.last_from_me, c.unread, (c.pinned OR c.pinned_here), c.archived,
           c.muted_until, k.phone, c.flags
    FROM chat AS c
        LEFT JOIN contact AS k ON k.jid = c.jid AND c.is_group = 0
        LEFT JOIN contact AS p ON p.jid = k.phone || '@s.whatsapp.net'";

/// Tells who a person is. What is not told is left as it was, and a row that learns
/// nothing is not written, so the count of changes is the count of news.
const LEARN_CONTACT: &str = "
    INSERT INTO contact (jid, name, push_name, phone) VALUES (:jid, :name, :push_name, :phone)
    ON CONFLICT (jid) DO UPDATE SET
        name      = COALESCE(excluded.name, contact.name),
        push_name = COALESCE(excluded.push_name, contact.push_name),
        phone     = COALESCE(excluded.phone, contact.phone)
    WHERE (excluded.name IS NOT NULL AND excluded.name IS NOT contact.name)
       OR (excluded.push_name IS NOT NULL AND excluded.push_name IS NOT contact.push_name)
       OR (excluded.phone IS NOT NULL AND excluded.phone IS NOT contact.phone)";

/// Chats kept under an address that hides a phone number that is known: each belongs
/// with the chat of that number.
const SPLIT_CHATS: &str = "
    SELECT c.jid, k.phone FROM chat AS c JOIN contact AS k ON k.jid = c.jid
    WHERE c.jid LIKE '%@lid' AND k.phone IS NOT NULL AND k.phone <> ''";

/// Gives the chat of the number what the chat of the hidden address had. A pin and a
/// mute hold if either had them; what was unread in both is unread.
const JOIN_CHAT: &str = "
    INSERT INTO chat (jid, name, is_group, pinned, pinned_here, archived, muted_until, unread, read_until)
        SELECT :home, name, 0, pinned, pinned_here, archived, muted_until, unread, read_until
        FROM chat WHERE jid = :hidden
    ON CONFLICT (jid) DO UPDATE SET
        name        = COALESCE(chat.name, excluded.name),
        pinned      = max(chat.pinned, excluded.pinned),
        pinned_here = max(chat.pinned_here, excluded.pinned_here),
        muted_until = COALESCE(chat.muted_until, excluded.muted_until),
        unread      = chat.unread + excluded.unread,
        read_until  = NULLIF(max(COALESCE(chat.read_until, 0), COALESCE(excluded.read_until, 0)), 0)";

/// People whose address hides the phone number and whose number is not known yet:
/// the chats first, then who wrote in groups.
const HIDDEN_NUMBERS: &str = "
    SELECT jid FROM (
        SELECT jid FROM chat WHERE jid LIKE '%@lid'
        UNION
        SELECT DISTINCT sender FROM message WHERE from_me = 0 AND sender LIKE '%@lid'
    ) AS who
    WHERE NOT EXISTS (SELECT 1 FROM contact AS k WHERE k.jid = who.jid AND k.phone IS NOT NULL)
    LIMIT :limit";

/// People whose chat has no name at all, newest first: no subject, no saved name, no
/// name they gave themselves, under this address or the one that hides its number.
/// These are the chats shown as a bare number; companies often are among them.
const NAMELESS_PEOPLE: &str = "
    SELECT c.jid FROM chat AS c
    WHERE c.is_group = 0 AND c.name IS NULL
      AND (c.jid LIKE '%@s.whatsapp.net' OR c.jid LIKE '%@lid')
      AND NOT EXISTS (SELECT 1 FROM contact AS k
                      WHERE k.jid = c.jid AND (k.name IS NOT NULL OR k.push_name IS NOT NULL))
      AND NOT EXISTS (SELECT 1 FROM contact AS o
                      WHERE o.phone = substr(c.jid, 1, instr(c.jid, '@') - 1)
                        AND (o.name IS NOT NULL OR o.push_name IS NOT NULL))
    ORDER BY c.last_ts DESC
    LIMIT :limit";

const PAGE: &str = "
    SELECT m.seq, m.id, m.sender, COALESCE(k.name, p.name, m.sender_name, k.push_name, p.push_name),
           m.from_me, m.ts, m.kind, m.status, m.body,
           d.mime, d.file_name, d.size, d.width, d.height, d.duration, d.animated, d.waveform, m.edited, m.quote, COALESCE(m.forwarded, 0),
           (SELECT group_concat(r.emoji || char(31) || (r.sender = '') || char(31) || r.count, char(30))
            FROM reaction AS r WHERE r.seq = m.seq),
           m.extra, t.body
    FROM message AS m
        LEFT JOIN media AS d ON d.seq = m.seq
        LEFT JOIN transcript AS t ON t.seq = m.seq
        LEFT JOIN contact AS k ON k.jid = m.sender AND m.from_me = 0
        LEFT JOIN contact AS p ON p.jid = k.phone || '@s.whatsapp.net'
    WHERE m.chat = :chat AND (m.ts, m.seq) < (:ts, :seq)
    ORDER BY m.ts DESC, m.seq DESC
    LIMIT :limit";

/// What people posted for a day, since `:since`, oldest first. What was taken back is left out.
const STORIES: &str = "
    SELECT m.seq, m.id, m.sender, COALESCE(k.name, p.name, m.sender_name, k.push_name, p.push_name),
           m.from_me, m.ts, m.kind, m.status, m.body,
           d.mime, d.file_name, d.size, d.width, d.height, d.duration, d.animated, d.waveform, m.edited, m.quote, COALESCE(m.forwarded, 0),
           NULL, m.extra, NULL
    FROM message AS m
        LEFT JOIN media AS d ON d.seq = m.seq
        LEFT JOIN contact AS k ON k.jid = m.sender AND m.from_me = 0
        LEFT JOIN contact AS p ON p.jid = k.phone || '@s.whatsapp.net'
    WHERE m.chat = 'status@broadcast' AND m.ts >= :since AND m.kind NOT IN (10, 11, 255)
    ORDER BY m.ts, m.seq
    LIMIT :limit";

/// Who a person is, with what is known under the address that hides their number too.
const CONTACT: &str = "
    SELECT COALESCE(k.name, p.name), COALESCE(k.push_name, p.push_name), k.phone
    FROM contact AS k LEFT JOIN contact AS p ON p.jid = k.phone || '@s.whatsapp.net'
    WHERE k.jid = ?1";

const GET_MESSAGE: &str = "
    SELECT m.seq, m.id, m.sender, COALESCE(k.name, p.name, m.sender_name, k.push_name, p.push_name),
           m.from_me, m.ts, m.kind, m.status, m.body,
           d.mime, d.file_name, d.size, d.width, d.height, d.duration, d.animated, d.waveform, m.edited, m.quote, COALESCE(m.forwarded, 0),
           (SELECT group_concat(e.emoji || char(31) || (e.sender = '') || char(31) || e.count, char(30))
            FROM reaction AS e WHERE e.seq = m.seq),
           m.extra, t.body, r.data
    FROM message AS m
        LEFT JOIN media AS d ON d.seq = m.seq
        LEFT JOIN transcript AS t ON t.seq = m.seq
        LEFT JOIN message_raw AS r ON r.seq = m.seq
        LEFT JOIN contact AS k ON k.jid = m.sender AND m.from_me = 0
        LEFT JOIN contact AS p ON p.jid = k.phone || '@s.whatsapp.net'
    WHERE m.chat = :chat AND m.id = :id";

/// Attachments we are sending that the server has not taken yet: the media half
/// of the outbox. `outbox` is the prepared file; a row without one is not
/// sendable and is left alone.
const PENDING_MEDIA: &str = "
    SELECT m.chat, m.id, m.ts, m.kind, m.body,
           d.mime, d.file_name, d.size, d.width, d.height, d.duration, d.animated, d.waveform, d.outbox, d.thumb, m.seq,
           m.extra
    FROM message AS m JOIN media AS d ON d.seq = m.seq
    WHERE m.from_me = 1 AND m.status = 0 AND d.outbox IS NOT NULL
    ORDER BY m.ts, m.seq
    LIMIT :limit";

/// What was written, the names of the files, and what is said in the sounds that were
/// transcribed. A message found by more than one is shown once, by its text.
const SEARCH: &str = "
    SELECT seq, chat, ts, from_me, excerpt FROM (
        SELECT m.seq AS seq, m.chat AS chat, m.ts AS ts, m.from_me AS from_me,
               snippet(message_fts, 0, '[', ']', '…', 12) AS excerpt
        FROM message_fts
        JOIN message AS m ON m.seq = message_fts.rowid
        WHERE message_fts MATCH :query AND (:chat IS NULL OR m.chat = :chat) AND m.chat != 'status@broadcast'
        UNION ALL
        SELECT m.seq, m.chat, m.ts, m.from_me, snippet(file_fts, 0, '[', ']', '…', 12)
        FROM file_fts
        JOIN message AS m ON m.seq = file_fts.rowid
        WHERE file_fts MATCH :query AND (:chat IS NULL OR m.chat = :chat)
          AND m.seq NOT IN (SELECT rowid FROM message_fts WHERE message_fts MATCH :query)
        UNION ALL
        SELECT m.seq, m.chat, m.ts, m.from_me, snippet(transcript_fts, 0, '[', ']', '…', 12)
        FROM transcript_fts
        JOIN message AS m ON m.seq = transcript_fts.rowid
        WHERE transcript_fts MATCH :query AND (:chat IS NULL OR m.chat = :chat) AND m.chat != 'status@broadcast'
          AND m.seq NOT IN (SELECT rowid FROM message_fts WHERE message_fts MATCH :query)
    )
    ORDER BY ts DESC, seq DESC
    LIMIT :limit";

/// A message known by its id alone, among the chats of a Telegram account that share
/// one numbering. The first term is the one the partial index is made for.
const GONE_ANYWHERE: &str = "
    SELECT seq, chat FROM message
    WHERE id = ?1 AND length(id) < 12 AND kind <> ?2
      AND (chat LIKE '%@user.tg' OR chat LIKE '%@chat.tg')";

const UNREAD: &str = "
    SELECT count(*), COALESCE(sum(unread), 0) FROM chat
    WHERE unread > 0 AND archived = 0 AND (muted_until IS NULL OR muted_until <= :now)
      AND jid != 'status@broadcast'";

const PENDING: &str = "
    SELECT chat, id, body, ts, seq, quote, kind, extra FROM message
    WHERE from_me = 1 AND status = 0 AND kind IN (0, 8) AND body IS NOT NULL
    ORDER BY ts, seq
    LIMIT :limit";

/// The newest incoming messages of a chat, as many as the chat has unread.
const UNREAD_TARGETS: &str = "
    SELECT id, sender FROM message
    WHERE chat = :chat AND from_me = 0
    ORDER BY ts DESC, seq DESC
    LIMIT min(COALESCE((SELECT unread FROM chat WHERE jid = :chat), 0), :cap)";

// ---------------------------------------------------------------------------

/// What [`Archive::ingest`] changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct IngestOutcome {
    /// Positions, in the batch that was passed in, of the messages that were
    /// not archived yet. Duplicates are skipped silently.
    pub new_indices: Vec<usize>,
    /// How many of them counted as unread.
    pub unread_added: u32,
    /// Positions of the new messages from others that the account had already read on
    /// another device when they got here: not unread, and not worth an alert.
    pub read_elsewhere: Vec<usize>,
    /// Chats whose list entry changed.
    pub chats: Vec<Jid>,
}

/// A text we wrote that the server has not confirmed yet.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingText {
    pub chat: Jid,
    pub id: MessageId,
    pub text: String,
    pub timestamp: Timestamp,
    /// Where it sits in the archive: breaks ties between two messages written in
    /// the same millisecond, text or attachment alike.
    pub seq: i64,
    /// The message it answers.
    pub quote: Option<Quote>,
    /// Whether it is a contact card (see `zapspace_model::card_text`), not words.
    pub card: bool,
    /// The page of the address in its words, that goes with them.
    pub link: Option<LinkPreview>,
    /// It goes without the page of its address (see `zapspace_model::Extra::bare_link`).
    pub bare_link: bool,
}

/// Somebody a message sent from here reached, and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reached {
    pub who: Jid,
    /// The best name known for them.
    pub name: Option<String>,
    /// Their phone number, digits only, when their address hides it.
    pub phone: Option<String>,
    pub delivered: Option<Timestamp>,
    pub read: Option<Timestamp>,
    pub played: Option<Timestamp>,
}

impl fmt::Debug for PendingText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingText").field("id", &self.id).finish_non_exhaustive()
    }
}

/// An attachment we wrote that the server has not confirmed yet.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingMedia {
    pub chat: Jid,
    pub id: MessageId,
    pub timestamp: Timestamp,
    /// See [`PendingText::seq`].
    pub seq: i64,
    pub media: OutgoingMedia,
}

impl fmt::Debug for PendingMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingMedia").field("id", &self.id).field("kind", &self.media.kind).finish_non_exhaustive()
    }
}

/// How much of each sort of attachment a chat holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MediaCounts {
    /// Pictures and videos.
    pub pictures: u32,
    /// Sounds and voice notes.
    pub sounds: u32,
    pub documents: u32,
}

/// The attachments of a chat, by what they are for somebody looking through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaShelf {
    /// Pictures and videos.
    Pictures,
    /// Sounds and voice notes.
    Sounds,
    Documents,
}

/// What went with a chat that was deleted.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DeletedChat {
    pub messages: usize,
    /// The messages that had an attachment: files of theirs may be lying about.
    pub with_files: Vec<MessageId>,
    /// Files of attachments that were waiting to go out, or failed to.
    pub outbox: Vec<PathBuf>,
}

/// Sizes, for the diagnostics screen and the memory budget tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveStats {
    pub messages: u64,
    pub chats: u64,
    pub file_bytes: u64,
    pub wal_bytes: u64,
}

/// The encrypted archive of one account. See the crate docs.
pub struct Archive {
    path: PathBuf,
    writer: Mutex<Connection>,
    reader: Mutex<Connection>,
}

impl fmt::Debug for Archive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Archive").field("path", &self.path).finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    ReadWrite,
    ReadOnly,
}

impl Archive {
    /// Opens the archive at `path`, creating and encrypting it if it does not
    /// exist. A wrong key is [`StoreError::BadKey`]; nothing is modified.
    pub fn open(path: &Path, key: &SecretKey) -> Result<Self, StoreError> {
        let mut writer = connect(path, key, Access::ReadWrite)?;
        schema::migrate(&writer)?;
        {
            // What an older version left apart.
            let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
            join_split_chats(&tx)?;
            tx.commit()?;
        }
        restrict_permissions(path);
        let reader = connect(path, key, Access::ReadOnly)?;
        Ok(Self { path: path.to_path_buf(), writer: Mutex::new(writer), reader: Mutex::new(reader) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    // -- writing -----------------------------------------------------------

    /// Stores a batch of messages in one transaction.
    ///
    /// Messages already present (same chat and id) are skipped. Each chat's list
    /// entry is updated once for the whole batch. Messages from others count as
    /// unread unless the batch is [`Origin::History`], which only fills the
    /// archive: the phone reports unread counts for old chats itself.
    pub fn ingest(&self, origin: Origin, batch: &[Message]) -> Result<IngestOutcome, StoreError> {
        self.ingest_batch(origin, batch, None)
    }

    /// Stores an attachment the user is sending, together with the prepared file
    /// it will be uploaded from. Message and file path go in one transaction, so
    /// a crash cannot leave a message that has no file to send.
    ///
    /// The message must be pending and carry its [`MediaInfo`]; the archive keeps
    /// the preview picture inside it apart from the message row.
    pub fn queue_media(&self, message: &Message, file: &Path) -> Result<IngestOutcome, StoreError> {
        self.ingest_batch(Origin::Live, std::slice::from_ref(message), Some(file))
    }

    fn ingest_batch(
        &self,
        origin: Origin,
        batch: &[Message],
        outbox: Option<&Path>,
    ) -> Result<IngestOutcome, StoreError> {
        let mut outcome = IngestOutcome::default();
        if batch.is_empty() {
            return Ok(outcome);
        }

        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut deltas: HashMap<&Jid, ChatDelta<'_>> = HashMap::new();
        let mut push_names: HashMap<&str, &str> = HashMap::new();
        // Until when each chat of the batch was read on another device.
        let mut read_until: HashMap<&Jid, Option<i64>> = HashMap::new();
        {
            let mut insert = tx.prepare_cached(INSERT_MESSAGE)?;
            let mut insert_raw = tx.prepare_cached(INSERT_RAW)?;
            let mut insert_media = tx.prepare_cached(INSERT_MEDIA)?;
            for (index, message) in batch.iter().enumerate() {
                let inserted = insert.execute(named_params! {
                    ":chat": message.chat.as_str(),
                    ":id": message.id.as_str(),
                    ":sender": message.sender.as_str(),
                    ":sender_name": message.sender_name,
                    ":from_me": message.from_me,
                    ":ts": message.timestamp.as_millis(),
                    ":kind": message.kind.code(),
                    ":status": message.status.code(),
                    ":body": message.text,
                    ":edited": message.edited,
                    ":quote": message.quote.as_ref().map(quote_column),
                    ":forwarded": message.forwarded,
                    ":extra": message.extra.as_ref().and_then(extra_column),
                })?;
                if inserted == 0 {
                    // The sharp copy of a photo that is here in its lighter one.
                    if let (Some(media), Some(raw)) = (&message.media, &message.raw)
                        && media.sharper
                    {
                        sharpen(&tx, message, media, raw)?;
                    }
                    continue;
                }
                let seq = tx.last_insert_rowid();
                if let Some(raw) = &message.raw {
                    insert_raw.execute((seq, raw))?;
                }
                if let Some(media) = &message.media {
                    insert_media.execute(rusqlite::params![
                        seq,
                        media.mime,
                        media.file_name,
                        i64::try_from(media.size).unwrap_or(i64::MAX),
                        media.width,
                        media.height,
                        media.duration_ms,
                        media.animated,
                        media.waveform,
                        outbox.map(|path| path.to_string_lossy().into_owned()),
                        media.thumbnail,
                    ])?;
                }
                outcome.new_indices.push(index);

                let delta = deltas.entry(&message.chat).or_insert(ChatDelta {
                    newest: message,
                    unread: 0,
                    reset: false,
                    name_hint: None,
                });
                if message.timestamp >= delta.newest.timestamp {
                    delta.newest = message;
                }
                // What people post for a day is not a conversation: nothing in it is unread mail.
                let status = message.chat.is_status();
                if !message.from_me && origin != Origin::History && !status {
                    let until = match read_until.get(&message.chat) {
                        Some(until) => *until,
                        None => {
                            let until = tx
                                .prepare_cached("SELECT read_until FROM chat WHERE jid = ?1")?
                                .query_row([message.chat.as_str()], |row| row.get::<_, Option<i64>>(0))
                                .optional()?
                                .flatten();
                            read_until.insert(&message.chat, until);
                            until
                        }
                    };
                    // Read on the phone before it got here: the news of that came first.
                    if until.is_some_and(|until| message.timestamp.as_millis() <= until) {
                        outcome.read_elsewhere.push(index);
                    } else {
                        delta.unread += 1;
                        outcome.unread_added += 1;
                    }
                } else if message.from_me && origin != Origin::History && !status {
                    // Who answers has read: on the phone too, which is how this gets here.
                    outcome.unread_added -= delta.unread;
                    delta.unread = 0;
                    delta.reset = true;
                }
                // A person's own "push name" is a fine title for a chat we know
                // nothing else about. Groups are named by their subject instead.
                if delta.name_hint.is_none() && !message.from_me && !message.chat.is_group() && !status {
                    delta.name_hint = message.sender_name.as_deref();
                }
                if !message.from_me
                    && message.sender.is_person()
                    && let Some(name) = message.sender_name.as_deref()
                {
                    push_names.insert(message.sender.as_str(), name);
                }
            }
        }
        {
            let mut learn = tx.prepare_cached(LEARN_CONTACT)?;
            for (jid, name) in &push_names {
                learn.execute(
                    named_params! { ":jid": jid, ":name": None::<&str>, ":push_name": name, ":phone": None::<&str> },
                )?;
            }
        }
        {
            let mut upsert = tx.prepare_cached(UPSERT_CHAT_FROM_MESSAGES)?;
            for (jid, delta) in &deltas {
                let newest = delta.newest;
                upsert.execute(named_params! {
                    ":jid": jid.as_str(),
                    ":name": delta.name_hint,
                    ":is_group": jid.is_group(),
                    ":ts": newest.timestamp.as_millis(),
                    ":kind": newest.kind.code(),
                    ":text": newest.text.as_deref().map(excerpt),
                    ":from_me": newest.from_me,
                    ":unread": delta.unread,
                    ":reset": delta.reset,
                })?;
                outcome.chats.push((*jid).clone());
            }
        }
        tx.commit()?;
        Ok(outcome)
    }

    /// Applies partial chat updates (names, pins, mutes, unread counts) in one
    /// transaction. Chats that do not exist yet are created. A chat read on another
    /// device until some moment keeps as unread only what came after it.
    pub fn upsert_chats(&self, metas: &[ChatMeta]) -> Result<(), StoreError> {
        if metas.is_empty() {
            return Ok(());
        }
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut upsert = tx.prepare_cached(UPSERT_CHAT_META)?;
            for meta in metas {
                upsert.execute(named_params! {
                    ":jid": meta.jid.as_str(),
                    ":name": meta.name,
                    ":is_group": meta.jid.is_group(),
                    ":pinned": meta.pinned,
                    ":archived": meta.archived,
                    ":mute_set": meta.muted_until.is_some(),
                    ":muted": meta.muted_until.flatten().map(Timestamp::as_millis),
                    ":unread": meta.unread,
                    ":flags": meta.flags.map(|flags| flags.0),
                })?;
                if let Some(until) = meta.read_until {
                    tx.prepare_cached(READ_UNTIL)?
                        .execute(named_params! { ":jid": meta.jid.as_str(), ":until": until.as_millis() })?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Calls the groups that have a chat here by these names, and says which of them
    /// were called something else, or nothing. A group that has no chat is not given
    /// one: the account may be in groups it never opened.
    pub fn name_groups(&self, names: &[(Jid, String)]) -> Result<Vec<Jid>, StoreError> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut renamed = Vec::new();
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut rename = tx.prepare_cached(
                "UPDATE chat SET name = :name WHERE jid = :jid AND is_group = 1 AND name IS NOT :name",
            )?;
            for (jid, name) in names {
                let name = name.trim();
                if name.is_empty() || !jid.is_group() {
                    continue;
                }
                if rename.execute(named_params! { ":jid": jid.as_str(), ":name": name })? > 0 {
                    renamed.push(jid.clone());
                }
            }
        }
        tx.commit()?;
        Ok(renamed)
    }

    /// Which of these chats are groups that nothing here says the name of.
    pub fn unnamed_groups(&self, among: &[Jid]) -> Result<Vec<Jid>, StoreError> {
        let conn = self.read();
        let mut named = conn
            .prepare_cached("SELECT 1 FROM chat WHERE jid = ?1 AND is_group = 1 AND trim(COALESCE(name, '')) = ''")?;
        let mut unnamed = Vec::new();
        for jid in among.iter().filter(|jid| jid.is_group()) {
            if named.exists([jid.as_str()])? {
                unnamed.push(jid.clone());
            }
        }
        Ok(unnamed)
    }

    /// Moves an outgoing message forward (sent, delivered, read…). Returns
    /// whether anything changed; a status that would go backwards is ignored.
    pub fn set_status(&self, chat: &Jid, id: &MessageId, status: DeliveryStatus) -> Result<bool, StoreError> {
        Ok(self.set_statuses(chat, std::slice::from_ref(id), status)? > 0)
    }

    /// [`Archive::set_status`] for many messages of one chat in a single
    /// transaction (a read receipt names a whole run of messages). Returns how
    /// many changed.
    pub fn set_statuses(&self, chat: &Jid, ids: &[MessageId], status: DeliveryStatus) -> Result<usize, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut changed = 0;
        {
            let mut update = tx.prepare_cached(SET_STATUS)?;
            for id in ids {
                changed += update.execute(named_params! {
                    ":chat": chat.as_str(),
                    ":id": id.as_str(),
                    ":status": status.code(),
                    ":failed": DeliveryStatus::Failed.code(),
                    ":pending": DeliveryStatus::Pending.code(),
                })?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Stores a small fact about the account, such as its profile.
    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StoreError> {
        let conn = self.write();
        conn.prepare_cached(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )?
        .execute([key, value])?;
        Ok(())
    }

    /// Zeroes a chat's unread count. Returns whether it was not zero already.
    pub fn mark_read(&self, chat: &Jid) -> Result<bool, StoreError> {
        let conn = self.write();
        let changed = conn
            .prepare_cached("UPDATE chat SET unread = 0 WHERE jid = ?1 AND unread <> 0")?
            .execute([chat.as_str()])?;
        Ok(changed > 0)
    }

    /// Flushes the write-ahead log into the main file and lets SQLite refresh
    /// its statistics. Call it on a clean shutdown; skipping it is safe too.
    pub fn checkpoint(&self) -> Result<(), StoreError> {
        let conn = self.write();
        conn.execute_batch("PRAGMA optimize;")?;
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// [`Archive::checkpoint`], then closes the files.
    pub fn close(self) -> Result<(), StoreError> {
        self.checkpoint()
    }

    // -- reading -----------------------------------------------------------

    pub fn meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        let conn = self.read();
        let value = conn
            .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
            .query_row([key], |row| row.get(0))
            .optional()?;
        Ok(value)
    }

    /// The texts still waiting to be sent, oldest first. This is the outbox:
    /// it survives a crash because it is nothing but the archive.
    pub fn pending_outgoing(&self, limit: usize) -> Result<Vec<PendingText>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(PENDING)?;
        let rows = stmt.query_map(named_params! { ":limit": limit.clamp(1, MAX_PAGE) as i64 }, |row| {
            let extra = row.get::<_, Option<String>>(7)?.as_deref().and_then(extra_from).unwrap_or_default();
            Ok(PendingText {
                chat: Jid::from(row.get::<_, String>(0)?),
                id: MessageId::from(row.get::<_, String>(1)?),
                text: row.get(2)?,
                timestamp: Timestamp::from_millis(row.get(3)?),
                seq: row.get(4)?,
                quote: row.get::<_, Option<String>>(5)?.as_deref().and_then(quote_from),
                card: row.get::<_, i64>(6)? == i64::from(MessageKind::Contact.code()),
                link: extra.link.map(|link| *link),
                bare_link: extra.bare_link,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The attachments still waiting to be sent, oldest first: the other half of
    /// the outbox. Their files are in the account's outbox folder.
    pub fn pending_media(&self, limit: usize) -> Result<Vec<PendingMedia>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(PENDING_MEDIA)?;
        let rows = stmt.query_map(named_params! { ":limit": limit.clamp(1, MAX_PAGE) as i64 }, |row| {
            let info = MediaInfo {
                mime: row.get(5)?,
                file_name: row.get(6)?,
                size: u64::try_from(row.get::<_, i64>(7)?).unwrap_or(0),
                width: row.get(8)?,
                height: row.get(9)?,
                duration_ms: row.get(10)?,
                animated: row.get(11)?,
                waveform: row.get(12)?,
                thumbnail: row.get(14)?,
                sharper: false,
            };
            let extra = row.get::<_, Option<String>>(16)?.as_deref().and_then(extra_from);
            Ok(PendingMedia {
                chat: Jid::from(row.get::<_, String>(0)?),
                id: MessageId::from(row.get::<_, String>(1)?),
                timestamp: Timestamp::from_millis(row.get(2)?),
                seq: row.get(15)?,
                media: OutgoingMedia {
                    kind: MessageKind::from_code(row.get(3)?),
                    caption: row.get(4)?,
                    info,
                    path: PathBuf::from(row.get::<_, String>(13)?),
                    once: extra.is_some_and(|extra| extra.once.is_some()),
                },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The small preview picture of a message's attachment (JPEG or PNG), by the
    /// `seq` of the stored message. Pages of history leave it out; ask for it
    /// when the bubble is on screen.
    pub fn thumbnail(&self, seq: i64) -> Result<Option<Vec<u8>>, StoreError> {
        let conn = self.read();
        let thumb = conn
            .prepare_cached("SELECT thumb FROM media WHERE seq = ?1")?
            .query_row([seq], |row| row.get::<_, Option<Vec<u8>>>(0))
            .optional()?;
        Ok(thumb.flatten())
    }

    /// The server took the message: forgets its outbox file and returns the path
    /// so the caller can delete it. `None` when there was none.
    pub fn finish_outbox(&self, chat: &Jid, id: &MessageId) -> Result<Option<PathBuf>, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<(i64, Option<String>)> = tx
            .prepare_cached(
                "SELECT d.seq, d.outbox FROM media AS d JOIN message AS m ON m.seq = d.seq
                 WHERE m.chat = ?1 AND m.id = ?2",
            )?
            .query_row([chat.as_str(), id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let path = match found {
            Some((seq, Some(path))) => {
                tx.prepare_cached("UPDATE media SET outbox = NULL WHERE seq = ?1")?.execute([seq])?;
                Some(PathBuf::from(path))
            }
            _ => None,
        };
        tx.commit()?;
        Ok(path)
    }

    /// Puts a message that failed to send back in the outbox, as if it had been written at
    /// `now`: it goes to the end of its chat and is sent with the next flush. A text can always
    /// be tried again; an attachment only while its prepared file is still kept. Returns
    /// whether the message is waiting again.
    pub fn retry_failed(&self, chat: &Jid, id: &MessageId, now: Timestamp) -> Result<bool, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx
            .prepare_cached(
                "UPDATE message SET status = :pending, ts = max(ts, :now)
                 WHERE chat = :chat AND id = :id AND from_me = 1 AND status = :failed
                   AND ((kind = 0 AND body IS NOT NULL)
                     OR EXISTS (SELECT 1 FROM media AS d WHERE d.seq = message.seq AND d.outbox IS NOT NULL))",
            )?
            .execute(named_params! {
                ":chat": chat.as_str(),
                ":id": id.as_str(),
                ":now": now.as_millis(),
                ":pending": DeliveryStatus::Pending.code(),
                ":failed": DeliveryStatus::Failed.code(),
            })?;
        if changed > 0 {
            summarize_chat(&tx, chat)?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Throws away a message that failed to send: it leaves the chat for good. `None` when
    /// there is no such message (one that is waiting or was sent is not thrown away);
    /// otherwise its prepared file, if it had one, for the caller to delete.
    pub fn discard_failed(&self, chat: &Jid, id: &MessageId) -> Result<Option<Option<PathBuf>>, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<(i64, Option<String>)> = tx
            .prepare_cached(
                "SELECT m.seq, d.outbox FROM message AS m LEFT JOIN media AS d ON d.seq = m.seq
                 WHERE m.chat = ?1 AND m.id = ?2 AND m.from_me = 1 AND m.status = ?3",
            )?
            .query_row(rusqlite::params![chat.as_str(), id.as_str(), DeliveryStatus::Failed.code()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((seq, file)) = found else {
            return Ok(None);
        };
        // Its attachment, its raw record and its place in the search index go with it.
        tx.prepare_cached("DELETE FROM message WHERE seq = ?1")?.execute([seq])?;
        summarize_chat(&tx, chat)?;
        tx.commit()?;
        Ok(Some(file.map(PathBuf::from)))
    }

    /// Gives a message's attachment the small picture it arrived without (a sticker comes
    /// with none: its picture is made from the file, once that was brought). A message that
    /// already has one keeps it. Returns the message's `seq` when the picture was stored.
    pub fn set_thumbnail(&self, chat: &Jid, id: &MessageId, thumb: &[u8]) -> Result<Option<i64>, StoreError> {
        self.store_thumbnail(chat, id, thumb, false)
    }

    /// As [`Archive::set_thumbnail`], taking the place of the small picture the message has:
    /// the one a photo arrives with is a few dozen pixels, and a better one is made from its
    /// file once that was brought.
    pub fn replace_thumbnail(&self, chat: &Jid, id: &MessageId, thumb: &[u8]) -> Result<Option<i64>, StoreError> {
        self.store_thumbnail(chat, id, thumb, true)
    }

    fn store_thumbnail(
        &self,
        chat: &Jid,
        id: &MessageId,
        thumb: &[u8],
        replace: bool,
    ) -> Result<Option<i64>, StoreError> {
        let conn = self.write();
        let seq: Option<i64> = conn
            .prepare_cached("SELECT seq FROM message WHERE chat = ?1 AND id = ?2")?
            .query_row([chat.as_str(), id.as_str()], |row| row.get(0))
            .optional()?;
        let Some(seq) = seq else {
            return Ok(None);
        };
        let changed = conn
            .prepare_cached("UPDATE media SET thumb = ?2 WHERE seq = ?1 AND (?3 OR thumb IS NULL)")?
            .execute((seq, thumb, replace))?;
        Ok((changed > 0).then_some(seq))
    }

    /// Keeps what is said in the sound of a message, as it was written down on this machine
    /// in `language` (`pt-BR`, `en-US`). Words kept before give way to these. Only a sound
    /// that is still here has a transcript: for a message that is not one, that was taken
    /// back or that this archive does not have, nothing is kept. Returns the message's `seq`
    /// when the words were stored.
    pub fn set_transcript(
        &self,
        chat: &Jid,
        id: &MessageId,
        language: &str,
        words: &str,
    ) -> Result<Option<i64>, StoreError> {
        let words = words.trim();
        if words.is_empty() {
            return Ok(None);
        }
        let conn = self.write();
        let seq: Option<i64> = conn
            .prepare_cached("SELECT seq FROM message WHERE chat = ?1 AND id = ?2 AND kind IN (?3, ?4)")?
            .query_row(
                params![chat.as_str(), id.as_str(), MessageKind::Audio.code(), MessageKind::Voice.code()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(seq) = seq else {
            return Ok(None);
        };
        conn.prepare_cached(
            "INSERT INTO transcript (seq, lang, body) VALUES (?1, ?2, ?3)
             ON CONFLICT (seq) DO UPDATE SET lang = excluded.lang, body = excluded.body",
        )?
        .execute(params![seq, language, words])?;
        Ok(Some(seq))
    }

    /// Gives the page of a message's address the picture it came without: a service that
    /// keeps the picture apart sends it when asked. A page that already has one keeps it,
    /// and a picture too big to keep is refused. Returns whether it was stored.
    pub fn set_link_picture(&self, chat: &Jid, id: &MessageId, picture: &[u8]) -> Result<bool, StoreError> {
        if picture.is_empty() || picture.len() > LinkPreview::PICTURE_BYTES {
            return Ok(false);
        }
        let conn = self.write();
        let found: Option<(i64, Option<String>)> = conn
            .prepare_cached("SELECT seq, extra FROM message WHERE chat = ?1 AND id = ?2")?
            .query_row([chat.as_str(), id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((seq, Some(mut extra))) = found.map(|(seq, extra)| (seq, extra.as_deref().and_then(extra_from)))
        else {
            return Ok(false);
        };
        match extra.link.as_mut() {
            Some(link) if link.thumbnail.is_none() => link.thumbnail = Some(picture.to_vec()),
            _ => return Ok(false),
        }
        conn.prepare_cached("UPDATE message SET extra = ?2 WHERE seq = ?1")?.execute((seq, extra_column(&extra)))?;
        Ok(true)
    }

    /// Notes that the attachment of a message somebody sent to be seen a single time was
    /// opened: the keys to its file are thrown away with whatever preview it had, so it
    /// cannot be brought again. Returns whether it was one still to be opened.
    pub fn open_once(&self, chat: &Jid, id: &MessageId) -> Result<bool, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: Option<(i64, bool, Option<String>)> = tx
            .prepare_cached("SELECT seq, from_me, extra FROM message WHERE chat = ?1 AND id = ?2")?
            .query_row([chat.as_str(), id.as_str()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .optional()?;
        let Some((seq, false, Some(mut extra))) =
            found.map(|(seq, from_me, extra)| (seq, from_me, extra.as_deref().and_then(extra_from)))
        else {
            return Ok(false);
        };
        if extra.once != Some(Once::Sealed) {
            return Ok(false);
        }
        extra.once = Some(Once::Opened);
        tx.prepare_cached("UPDATE message SET extra = ?2 WHERE seq = ?1")?.execute((seq, extra_column(&extra)))?;
        tx.prepare_cached("DELETE FROM message_raw WHERE seq = ?1")?.execute([seq])?;
        tx.prepare_cached("UPDATE media SET thumb = NULL WHERE seq = ?1")?.execute([seq])?;
        tx.commit()?;
        Ok(true)
    }

    /// Applies what the author of a message did to it afterwards: a new text,
    /// or taking it back. Returns whether anything changed.
    ///
    /// Only the author is obeyed: a change asked by anyone else (or for a
    /// message this archive does not have) is ignored, so nobody can rewrite
    /// or erase what somebody else said. A group admin deleting a member's
    /// message is therefore not applied either.
    ///
    /// Taking a message back removes everything it was: its text, its place in
    /// the search, the facts and preview of its attachment and the keys to
    /// download it. The row stays, as a mark that something was there.
    ///
    /// The exception is [`Change::Removed`], which is the account clearing its own
    /// copy: any message may go, and no mark is left.
    pub fn apply_change(&self, change: &MessageChange) -> Result<bool, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        type Found = (i64, String, bool, u8, Option<String>, Option<String>, bool);
        let found: Option<Found> = tx
            .prepare_cached(
                "SELECT seq, sender, from_me, kind, body, extra, edited FROM message WHERE chat = ?1 AND id = ?2",
            )?
            .query_row([change.chat.as_str(), change.id.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
            })
            .optional()?;
        let Some((seq, sender, from_me, kind, body, extra, was_edited)) = found else {
            return Ok(false);
        };
        // The account's own copy is the account's to thin out, whoever wrote the message
        // and whatever became of it: the row goes, and all that hangs from it.
        if change.change == Change::Removed {
            if !change.by_me {
                return Ok(false);
            }
            tx.prepare_cached("DELETE FROM message WHERE seq = ?1")?.execute([seq])?;
            summarize_chat(&tx, &change.chat)?;
            tx.commit()?;
            return Ok(true);
        }
        // The service's own totals: they replace what was kept, whoever is told to have asked.
        if let Change::ReactionsSet(totals) = &change.change {
            if reactions_from(packed_reactions(&tx, seq)?.as_deref()) == sorted(totals) {
                return Ok(false);
            }
            tx.prepare_cached("DELETE FROM reaction WHERE seq = ?1")?.execute([seq])?;
            let mut insert = tx.prepare_cached(
                "INSERT OR REPLACE INTO reaction (seq, sender, emoji, count) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for total in totals.iter().filter(|total| total.count > 0 && !total.emoji.is_empty()) {
                let others = total.count - u32::from(total.mine);
                if total.mine {
                    insert.execute((seq, "", &total.emoji, 1))?;
                }
                if others > 0 {
                    insert.execute((seq, total_sender(&total.emoji), &total.emoji, others))?;
                }
            }
            drop(insert);
            tx.commit()?;
            return Ok(true);
        }
        if let Change::Seen(views) = &change.change {
            let mut kept = extra.as_deref().and_then(extra_from).unwrap_or_default();
            if kept.views == Some(*views) {
                return Ok(false);
            }
            kept.views = Some(*views);
            tx.prepare_cached("UPDATE message SET extra = ?2 WHERE seq = ?1")?.execute((seq, extra_column(&kept)))?;
            tx.commit()?;
            return Ok(true);
        }
        // Anybody in the chat may answer a message with an emoji.
        if let Change::Reacted(emoji) = &change.change {
            let who = if change.by_me { "" } else { change.by.as_str() };
            let changed = match emoji.as_deref().filter(|emoji| !emoji.is_empty()) {
                Some(emoji) => tx
                    .prepare_cached(
                        "INSERT INTO reaction (seq, sender, emoji) VALUES (?1, ?2, ?3)
                         ON CONFLICT (seq, sender) DO UPDATE SET emoji = excluded.emoji WHERE emoji != excluded.emoji",
                    )?
                    .execute((seq, who, emoji))?,
                None => {
                    tx.prepare_cached("DELETE FROM reaction WHERE seq = ?1 AND sender = ?2")?.execute((seq, who))?
                }
            };
            tx.commit()?;
            return Ok(changed > 0);
        }
        let by_its_author = if from_me { change.by_me } else { !change.by_me && sender == change.by.as_str() };
        let kind = MessageKind::from_code(kind);
        if !by_its_author || kind == MessageKind::Revoked {
            return Ok(false);
        }
        match &change.change {
            Change::Edited(text) => {
                // Only what has words can have other words.
                let wordless = matches!(kind, MessageKind::System | MessageKind::Unsupported | MessageKind::Sticker);
                if wordless || body.as_deref() == Some(text.as_str()) {
                    return Ok(false);
                }
                // The page of an address goes when the address is no longer in the words.
                let mut kept = extra.as_deref().and_then(extra_from).unwrap_or_default();
                if kept.link.as_ref().is_some_and(|link| !text.contains(link.url.as_str())) {
                    kept.link = None;
                    tx.prepare_cached("UPDATE message SET extra = ?2 WHERE seq = ?1")?
                        .execute((seq, extra_column(&kept)))?;
                }
                let text = Some(text.as_str()).filter(|text| !text.is_empty());
                tx.prepare_cached("UPDATE message SET body = ?2, edited = 1 WHERE seq = ?1")?.execute((seq, text))?;
            }
            Change::Rewritten { text, extra: now, edited } => {
                let text = text.as_deref().filter(|text| !text.is_empty());
                // The service says the page again without its picture, which it keeps apart:
                // the one brought for the same address stays.
                let had = extra.as_deref().and_then(extra_from).and_then(|kept| kept.link);
                let now = match (now.as_ref(), had) {
                    (Some(now), Some(had)) if now.link.as_ref().is_some_and(|link| link.url == had.url) => {
                        let mut now = now.clone();
                        if let Some(link) = now.link.as_mut().filter(|link| link.thumbnail.is_none()) {
                            link.thumbnail = had.thumbnail;
                        }
                        extra_column(&now)
                    }
                    (now, _) => now.and_then(extra_column),
                };
                let edited = was_edited || *edited;
                if body.as_deref() == text && extra == now && edited == was_edited {
                    return Ok(false);
                }
                tx.prepare_cached("UPDATE message SET body = ?2, extra = ?3, edited = ?4 WHERE seq = ?1")?
                    .execute((seq, text, now, edited))?;
            }
            Change::Reacted(_) | Change::ReactionsSet(_) | Change::Seen(_) | Change::Removed => return Ok(false),
            Change::Revoked => erase(&tx, seq)?,
        }
        summarize_chat(&tx, &change.chat)?;
        tx.commit()?;
        Ok(true)
    }

    /// The service took a message sent from here and gave it an id of its own: the
    /// message is kept under that id from now on, and counts as sent. When the same
    /// message already got here under the service's id (its echo came first), the
    /// one that was waiting gives its place to it. Returns whether anything changed.
    pub fn accept_sent(&self, chat: &Jid, id: &MessageId, server_id: &MessageId) -> Result<bool, StoreError> {
        if id == server_id {
            return Ok(false);
        }
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq_of = |id: &MessageId| -> Result<Option<i64>, StoreError> {
            Ok(tx
                .prepare_cached("SELECT seq FROM message WHERE chat = ?1 AND id = ?2")?
                .query_row([chat.as_str(), id.as_str()], |row| row.get(0))
                .optional()?)
        };
        let Some(waiting) = seq_of(id)? else {
            return Ok(false);
        };
        match seq_of(server_id)? {
            Some(echo) => {
                // The echo has no file to show and no place in the outbox: it takes them over.
                tx.prepare_cached("UPDATE OR IGNORE media SET seq = ?2 WHERE seq = ?1")?.execute((waiting, echo))?;
                tx.prepare_cached("UPDATE message SET ts = (SELECT ts FROM message WHERE seq = ?1) WHERE seq = ?2")?
                    .execute((waiting, echo))?;
                tx.prepare_cached("DELETE FROM message WHERE seq = ?1")?.execute([waiting])?;
            }
            None => {
                tx.prepare_cached("UPDATE message SET id = ?2, status = max(status, ?3) WHERE seq = ?1")?.execute((
                    waiting,
                    server_id.as_str(),
                    DeliveryStatus::Sent.code(),
                ))?;
            }
        }
        // What answers it, here, knows it by the new id too.
        tx.prepare_cached(
            "UPDATE message SET quote = ?3 || substr(quote, length(?2) + 1)
             WHERE chat = ?1 AND quote IS NOT NULL AND substr(quote, 1, length(?2) + 1) = ?2 || char(31)",
        )?
        .execute([chat.as_str(), id.as_str(), server_id.as_str()])?;
        summarize_chat(&tx, chat)?;
        tx.commit()?;
        Ok(true)
    }

    /// The other side read everything this account sent to `chat` up to the message
    /// `through`, for a service that numbers the messages of a chat in order and tells
    /// only the last one read. Returns how many messages that was news for.
    pub fn read_through(&self, chat: &Jid, through: &MessageId) -> Result<usize, StoreError> {
        let Ok(through) = through.as_str().parse::<i64>() else {
            return Ok(0);
        };
        let conn = self.write();
        let changed = conn
            .prepare_cached(
                "UPDATE message SET status = :read
                 WHERE chat = :chat AND from_me = 1 AND status IN (:sent, :delivered)
                   AND length(id) < 12 AND id NOT GLOB '*[^0-9]*' AND CAST(id AS INTEGER) <= :through",
            )?
            .execute(named_params! {
                ":chat": chat.as_str(),
                ":read": DeliveryStatus::Read.code(),
                ":sent": DeliveryStatus::Sent.code(),
                ":delivered": DeliveryStatus::Delivered.code(),
                ":through": through,
            })?;
        Ok(changed)
    }

    /// The service says these messages are no more, whoever deleted them: each leaves
    /// only a mark, as one taken back does. With no `chat`, they are looked for by id in
    /// the chats that share one numbering (see `schema`): the conversations with people
    /// and the small groups of a service that numbers the big ones apart. Returns the
    /// chats where something was erased.
    pub fn gone(&self, chat: Option<&Jid>, ids: &[MessageId]) -> Result<Vec<Jid>, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut touched: Vec<Jid> = Vec::new();
        for id in ids {
            let found: Vec<(i64, String)> = match chat {
                Some(chat) => tx
                    .prepare_cached("SELECT seq, chat FROM message WHERE chat = ?1 AND id = ?2 AND kind <> ?3")?
                    .query_map(params![chat.as_str(), id.as_str(), MessageKind::Revoked.code()], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?
                    .collect::<Result<_, _>>()?,
                None => tx
                    .prepare_cached(GONE_ANYWHERE)?
                    .query_map(params![id.as_str(), MessageKind::Revoked.code()], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<_, _>>()?,
            };
            for (seq, chat) in found {
                erase(&tx, seq)?;
                let chat = Jid::from(chat);
                if !touched.contains(&chat) {
                    touched.push(chat);
                }
            }
        }
        for chat in &touched {
            summarize_chat(&tx, chat)?;
        }
        tx.commit()?;
        Ok(touched)
    }

    /// The oldest message of a chat that the service numbered, to ask it for what
    /// came before: `None` when nothing of the chat is kept.
    pub fn oldest_numbered(&self, chat: &Jid) -> Result<Option<MessageId>, StoreError> {
        let conn = self.read();
        let found: Option<String> = conn
            .prepare_cached(
                "SELECT id FROM message WHERE chat = ?1 AND length(id) < 12 AND id NOT GLOB '*[^0-9]*'
                 ORDER BY CAST(id AS INTEGER) LIMIT 1",
            )?
            .query_row([chat.as_str()], |row| row.get(0))
            .optional()?;
        Ok(found.map(MessageId::from))
    }

    /// Every outbox file the archive still refers to, so that a sweep of the
    /// outbox folder can delete the ones nobody does (a crash between preparing
    /// a file and queueing its message leaves such leftovers).
    pub fn outbox_files(&self) -> Result<Vec<PathBuf>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached("SELECT outbox FROM media WHERE outbox IS NOT NULL")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Lets go of the files that no longer have a reason to exist, and returns
    /// their paths so the caller can delete them:
    ///
    /// * those of messages that failed to send before `before`, so that an
    ///   attachment nobody retries does not keep its photo on disk forever;
    /// * those of messages the server already has (a crash between "accepted"
    ///   and the cleanup leaves such a file behind).
    ///
    /// A message still being sent, or one that failed recently, keeps its file.
    pub fn expire_outbox(&self, before: Timestamp) -> Result<Vec<PathBuf>, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired: Vec<(i64, String)> = {
            let mut stmt = tx.prepare_cached(
                "SELECT d.seq, d.outbox FROM media AS d JOIN message AS m ON m.seq = d.seq
                 WHERE d.outbox IS NOT NULL
                   AND ((m.status = ?1 AND m.ts < ?2) OR m.status NOT IN (?3, ?1))",
            )?;
            let rows = stmt.query_map(
                rusqlite::params![DeliveryStatus::Failed.code(), before.as_millis(), DeliveryStatus::Pending.code()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            rows.collect::<Result<_, _>>()?
        };
        {
            let mut clear = tx.prepare_cached("UPDATE media SET outbox = NULL WHERE seq = ?1")?;
            for (seq, _) in &expired {
                clear.execute([seq])?;
            }
        }
        tx.commit()?;
        Ok(expired.into_iter().map(|(_, path)| PathBuf::from(path)).collect())
    }

    /// Tells, of the messages that were here before it was kept, which were sent on from
    /// another conversation: `reads` says so from the backend's own record of each. Only a
    /// message with such a record can have been sent on, and each is looked at once.
    /// Returns how many were looked at.
    pub fn fill_forwarded(&self, reads: impl Fn(&[u8]) -> bool) -> Result<usize, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let mut looked = 0;
        {
            let mut unknown = tx.prepare(
                "SELECT r.seq, r.data FROM message_raw AS r JOIN message AS m ON m.seq = r.seq
                 WHERE m.forwarded IS NULL",
            )?;
            let mut tell = tx.prepare("UPDATE message SET forwarded = ?2 WHERE seq = ?1")?;
            let mut rows = unknown.query([])?;
            while let Some(row) = rows.next()? {
                let seq: i64 = row.get(0)?;
                let forwarded = reads(row.get_ref(1)?.as_blob().unwrap_or_default());
                tell.execute((seq, forwarded))?;
                looked += 1;
            }
        }
        tx.commit()?;
        Ok(looked)
    }

    /// Reads again the messages kept as ones this app could not show, now that it may:
    /// `reads` gives the words of one from the backend's own record of it, `None` while
    /// it still cannot. A message that becomes words becomes text, is found by search,
    /// and is what its chat's entry says when it is the newest. Returns how many changed.
    pub fn fill_unsupported(&self, reads: impl Fn(&[u8]) -> Option<String>) -> Result<usize, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let mut changed = 0;
        {
            let mut unread = tx.prepare(
                "SELECT r.seq, r.data FROM message_raw AS r JOIN message AS m ON m.seq = r.seq WHERE m.kind = ?1",
            )?;
            let mut tell = tx.prepare("UPDATE message SET kind = ?2, body = ?3 WHERE seq = ?1")?;
            // The chat's entry, when this message is what it shows.
            let mut summary = tx.prepare(
                "UPDATE chat SET last_kind = ?2, last_text = ?3
                 FROM message AS m
                 WHERE m.seq = ?1 AND chat.jid = m.chat AND chat.last_ts = m.ts AND chat.last_kind = ?4",
            )?;
            let mut rows = unread.query([MessageKind::Unsupported.code()])?;
            while let Some(row) = rows.next()? {
                let Some(text) = reads(row.get_ref(1)?.as_blob().unwrap_or_default()) else { continue };
                let seq: i64 = row.get(0)?;
                tell.execute(rusqlite::params![seq, MessageKind::Text.code(), text])?;
                summary.execute(rusqlite::params![
                    seq,
                    MessageKind::Text.code(),
                    excerpt(&text),
                    MessageKind::Unsupported.code()
                ])?;
                changed += 1;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Takes out what was kept as a message this app could not show and is no message at all:
    /// `is_nothing` tells it from the backend's own record. Anything else stays as it is.
    /// Returns how many went.
    pub fn drop_unsupported(&self, is_nothing: impl Fn(&[u8]) -> bool) -> Result<usize, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction()?;
        let mut gone: Vec<(i64, i64, String)> = Vec::new();
        {
            let mut unread = tx.prepare(
                "SELECT r.seq, m.ts, m.chat, r.data FROM message_raw AS r JOIN message AS m ON m.seq = r.seq
                 WHERE m.kind = ?1",
            )?;
            let mut rows = unread.query([MessageKind::Unsupported.code()])?;
            while let Some(row) = rows.next()? {
                if is_nothing(row.get_ref(3)?.as_blob().unwrap_or_default()) {
                    gone.push((row.get(0)?, row.get(1)?, row.get(2)?));
                }
            }
        }
        for (seq, ts, chat) in &gone {
            tx.prepare_cached("DELETE FROM message WHERE seq = ?1")?.execute([seq])?;
            // The chat's entry, when it was what it showed.
            let shown: bool = tx
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM chat WHERE jid = ?1 AND last_ts = ?2 AND last_kind = ?3)",
                )?
                .query_row(rusqlite::params![chat, ts, MessageKind::Unsupported.code()], |row| row.get(0))?;
            if shown {
                summarize_chat(&tx, &Jid::new(chat))?;
            }
        }
        tx.commit()?;
        Ok(gone.len())
    }

    /// Makes one message of each photo or video kept as two: sent in high definition, it came
    /// as a lighter copy and then a sharp one, and both stood in the chat. `first_of` tells,
    /// from the backend's own record of a message, the id of the one it is the sharp copy of.
    /// The first message stays, with the sharp attachment; a sharp copy whose first message
    /// is not here takes its id, so the first is known when it comes. Done once: what
    /// arrives afterwards is joined as it is kept. Returns how many copies were joined.
    pub fn join_sharper_copies(&self, first_of: impl Fn(&[u8]) -> Option<String>) -> Result<usize, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let done: bool = tx
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1)")?
            .query_row([SHARPER_JOINED], |row| row.get(0))?;
        if done {
            return Ok(0);
        }
        // (the copy, its chat, the id of the first message)
        let mut copies: Vec<(i64, String, String)> = Vec::new();
        {
            let mut kept = tx.prepare(
                "SELECT r.seq, m.chat, m.id, r.data FROM message_raw AS r JOIN message AS m ON m.seq = r.seq
                 WHERE m.kind IN (?1, ?2) ORDER BY r.seq",
            )?;
            let mut rows = kept.query([MessageKind::Image.code(), MessageKind::Video.code()])?;
            while let Some(row) = rows.next()? {
                let Some(first) = first_of(row.get_ref(3)?.as_blob().unwrap_or_default()) else { continue };
                if first != row.get_ref(2)?.as_str().unwrap_or_default() {
                    copies.push((row.get(0)?, row.get(1)?, first));
                }
            }
        }
        let mut joined = 0;
        for (copy, chat, first) in &copies {
            let home: Option<(i64, bool)> = tx
                .prepare_cached(
                    "SELECT f.seq, f.kind = c.kind AND f.from_me = c.from_me
                     FROM message AS f, message AS c WHERE f.chat = ?1 AND f.id = ?2 AND c.seq = ?3",
                )?
                .query_row(rusqlite::params![chat, first, copy], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            match home {
                // Its first message is not here: the copy is the message.
                None => {
                    tx.prepare_cached("UPDATE OR IGNORE message SET id = ?2 WHERE seq = ?1")?.execute((copy, first))?;
                }
                Some((home, same)) => {
                    if same {
                        tx.prepare_cached(
                            "UPDATE media SET (mime, size, width, height, thumb) =
                                (SELECT c.mime, c.size, c.width, c.height, COALESCE(c.thumb, media.thumb)
                                 FROM media AS c WHERE c.seq = ?2)
                             WHERE seq = ?1 AND outbox IS NULL AND EXISTS (SELECT 1 FROM media WHERE seq = ?2)",
                        )?
                        .execute((home, copy))?;
                        tx.prepare_cached(
                            "INSERT INTO message_raw (seq, data) SELECT ?1, data FROM message_raw WHERE seq = ?2
                             ON CONFLICT (seq) DO UPDATE SET data = excluded.data",
                        )?
                        .execute((home, copy))?;
                        // What was answered with an emoji on the copy was answered on the message.
                        tx.prepare_cached("UPDATE OR IGNORE reaction SET seq = ?1 WHERE seq = ?2")?
                            .execute((home, copy))?;
                    }
                    // Otherwise the first message was taken back, and so was its copy.
                    tx.prepare_cached("DELETE FROM message WHERE seq = ?1")?.execute([copy])?;
                    summarize_chat(&tx, &Jid::new(chat))?;
                    joined += 1;
                }
            }
        }
        tx.prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')")?.execute([SHARPER_JOINED])?;
        tx.commit()?;
        Ok(joined)
    }

    /// Keeps the backend's own record of a message we sent (for an attachment,
    /// the keys to download it again), as [`Message::raw`] does for one that
    /// arrived. Returns whether the message was there.
    pub fn set_raw(&self, chat: &Jid, id: &MessageId, data: &[u8]) -> Result<bool, StoreError> {
        let conn = self.write();
        let changed = conn
            .prepare_cached(
                "INSERT INTO message_raw (seq, data)
                 SELECT seq, ?3 FROM message WHERE chat = ?1 AND id = ?2
                 ON CONFLICT (seq) DO UPDATE SET data = excluded.data",
            )?
            .execute(rusqlite::params![chat.as_str(), id.as_str(), data])?;
        Ok(changed > 0)
    }

    /// The incoming messages that make up a chat's unread count, newest first:
    /// what a read receipt has to name when the user opens the chat.
    pub fn unread_targets(&self, chat: &Jid) -> Result<Vec<ReadTarget>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(UNREAD_TARGETS)?;
        let rows = stmt.query_map(named_params! { ":chat": chat.as_str(), ":cap": MAX_PAGE as i64 }, |row| {
            Ok(ReadTarget {
                id: MessageId::from(row.get::<_, String>(0)?),
                sender: Jid::from(row.get::<_, String>(1)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Stores what became known about people. Says how many of them it was news for.
    pub fn learn_contacts(&self, contacts: &[ContactInfo]) -> Result<usize, StoreError> {
        if contacts.is_empty() {
            return Ok(0);
        }
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut news = 0;
        {
            let mut learn = tx.prepare_cached(LEARN_CONTACT)?;
            for contact in contacts.iter().filter(|contact| !contact.says_nothing()) {
                news += learn.execute(named_params! {
                    ":jid": contact.jid.as_str(),
                    ":name": contact.name,
                    ":push_name": contact.push_name,
                    ":phone": contact.phone,
                })?;
            }
        }
        if news > 0 {
            join_split_chats(&tx)?;
        }
        tx.commit()?;
        Ok(news)
    }

    /// Keeps `folders` as every folder of the account, in this order, in place of the
    /// ones kept before.
    pub fn set_folders(&self, folders: &[Folder]) -> Result<(), StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("DELETE FROM folder_chat; DELETE FROM folder;")?;
        {
            let mut folder_row =
                tx.prepare_cached("INSERT OR REPLACE INTO folder (id, name, position, rules) VALUES (?1, ?2, ?3, ?4)")?;
            let mut chat_row = tx.prepare_cached(
                "INSERT OR IGNORE INTO folder_chat (folder, chat, inside, position) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (position, folder) in folders.iter().enumerate() {
                folder_row.execute(params![folder.id, folder.name, position as i64, folder.rules.0])?;
                let held = folder.chats.iter().map(|chat| (chat, true));
                let out = folder.left_out.iter().map(|chat| (chat, false));
                for (position, (chat, inside)) in held.chain(out).enumerate() {
                    chat_row.execute(params![folder.id, chat.as_str(), inside, position as i64])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every folder of the account, in the order the service keeps them.
    pub fn folders(&self) -> Result<Vec<Folder>, StoreError> {
        let conn = self.read();
        let mut folders: Vec<Folder> = conn
            .prepare_cached("SELECT id, name, rules FROM folder ORDER BY position")?
            .query_map([], |row| {
                let mut folder = Folder::new(row.get::<_, String>(0)?, row.get::<_, String>(1)?);
                folder.rules = FolderRules(row.get(2)?);
                Ok(folder)
            })?
            .collect::<Result<_, _>>()?;
        let mut stmt = conn.prepare_cached("SELECT folder, chat, inside FROM folder_chat ORDER BY folder, position")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, Jid::from(row.get::<_, String>(1)?), row.get::<_, bool>(2)?))
        })?;
        for row in rows {
            let (id, chat, inside) = row?;
            if let Some(folder) = folders.iter_mut().find(|folder| folder.id == id) {
                if inside { folder.chats.push(chat) } else { folder.left_out.push(chat) }
            }
        }
        Ok(folders)
    }

    /// Every address that hides a phone number that is known, with the address of that
    /// number: where a chat of the first is kept.
    pub fn homes(&self) -> Result<Vec<(Jid, Jid)>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(
            "SELECT jid, phone FROM contact WHERE jid LIKE '%@lid' AND phone IS NOT NULL AND phone <> ''",
        )?;
        let rows =
            stmt.query_map([], |row| Ok((Jid::from(row.get::<_, String>(0)?), home_of(&row.get::<_, String>(1)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// People whose address hides their phone number, and whose number is not known.
    pub fn hidden_numbers(&self, limit: usize) -> Result<Vec<Jid>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(HIDDEN_NUMBERS)?;
        let rows = stmt.query_map(named_params! { ":limit": limit.clamp(1, MAX_CHATS) as i64 }, |row| {
            Ok(Jid::from(row.get::<_, String>(0)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The people whose chat shows only a number, newest first: see [`NAMELESS_PEOPLE`].
    pub fn nameless_people(&self, limit: usize) -> Result<Vec<Jid>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(NAMELESS_PEOPLE)?;
        let rows = stmt.query_map(named_params! { ":limit": limit.clamp(1, MAX_CHATS) as i64 }, |row| {
            Ok(Jid::from(row.get::<_, String>(0)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether anybody's name came from the phone's address book.
    pub fn knows_the_address_book(&self) -> Result<bool, StoreError> {
        let conn = self.read();
        Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM contact WHERE name IS NOT NULL)", [], |row| row.get(0))?)
    }

    /// A person's or a group's small picture, with when it was last looked up. The
    /// outer `None` means it never was; the inner one that there is no picture.
    pub fn avatar(&self, jid: &Jid) -> Result<Option<KeptAvatar>, StoreError> {
        let conn = self.read();
        let found = conn
            .prepare_cached("SELECT picture, checked FROM avatar WHERE jid = ?1")?
            .query_row([jid.as_str()], |row| Ok((row.get(0)?, Timestamp::from_millis(row.get(1)?))))
            .optional()?;
        Ok(found)
    }

    /// Keeps the picture that was found, or the fact that there is none.
    pub fn set_avatar(&self, jid: &Jid, picture: Option<&[u8]>, checked: Timestamp) -> Result<(), StoreError> {
        self.write()
            .prepare_cached(
                "INSERT INTO avatar (jid, picture, checked) VALUES (?1, ?2, ?3)
                 ON CONFLICT (jid) DO UPDATE SET picture = excluded.picture, checked = excluded.checked",
            )?
            .execute(rusqlite::params![jid.as_str(), picture, checked.as_millis()])?;
        Ok(())
    }

    /// Makes a picture due for another look, because it changed.
    pub fn stale_avatar(&self, jid: &Jid) -> Result<(), StoreError> {
        self.write().prepare_cached("UPDATE avatar SET checked = 0 WHERE jid = ?1")?.execute([jid.as_str()])?;
        Ok(())
    }

    /// Keeps these calls in the history. A call kept already, by its id, takes what is said
    /// now, except that a call that was answered stays answered, with the longer of the two
    /// durations: the phone's history and what was heard here may tell it differently.
    pub fn put_calls(&self, calls: &[CallRecord]) -> Result<(), StoreError> {
        if calls.is_empty() {
            return Ok(());
        }
        let conn = self.write();
        let tx = conn.unchecked_transaction()?;
        {
            let mut statement = tx.prepare_cached(
                "INSERT INTO call (id, chat, outgoing, video, grp, at, seconds, outcome)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (id) DO UPDATE SET
                     chat = excluded.chat,
                     outgoing = excluded.outgoing,
                     video = call.video OR excluded.video,
                     grp = call.grp OR excluded.grp,
                     at = MIN(call.at, excluded.at),
                     seconds = MAX(call.seconds, excluded.seconds),
                     outcome = CASE WHEN call.outcome = 0 THEN 0 ELSE excluded.outcome END",
            )?;
            for call in calls.iter().filter(|call| !call.id.is_empty()) {
                statement.execute(rusqlite::params![
                    call.id,
                    call.chat.as_str(),
                    call.outgoing,
                    call.video,
                    call.group,
                    call.at.as_millis(),
                    call.seconds,
                    call.outcome.code(),
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The calls of the history, newest first, at most `limit` of them.
    pub fn calls(&self, limit: usize) -> Result<Vec<CallRecord>, StoreError> {
        let conn = self.read();
        let mut statement = conn.prepare_cached(
            "SELECT id, chat, outgoing, video, grp, at, seconds, outcome FROM call ORDER BY at DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit as i64], |row| {
            Ok(CallRecord {
                id: row.get(0)?,
                chat: Jid::new(row.get::<_, String>(1)?),
                outgoing: row.get(2)?,
                video: row.get(3)?,
                group: row.get(4)?,
                at: Timestamp::from_millis(row.get(5)?),
                seconds: row.get(6)?,
                outcome: CallOutcome::from_code(row.get(7)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What people posted since `since`, oldest first (see [`Jid::is_status`]).
    pub fn stories(&self, since: Timestamp) -> Result<Vec<StoredMessage>, StoreError> {
        let chat = Jid::new(Jid::STATUS);
        let conn = self.read();
        let mut stmt = conn.prepare_cached(STORIES)?;
        let rows = stmt.query_map(named_params! { ":since": since.as_millis(), ":limit": MAX_PAGE as i64 }, |row| {
            message_from_row(row, &chat)
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets what people posted before `before`: a status lasts a day. Returns how many went.
    pub fn expire_stories(&self, before: Timestamp) -> Result<usize, StoreError> {
        let conn = self.write();
        let gone = conn
            .prepare_cached("DELETE FROM message WHERE chat = 'status@broadcast' AND ts < ?1")?
            .execute([before.as_millis()])?;
        conn.prepare_cached("DELETE FROM story_seen WHERE ts < ?1")?.execute([before.as_millis()])?;
        Ok(gone)
    }

    /// Remembers that messages sent from here reached somebody: their device, their eyes
    /// or their ears, by `status`. The first time of each is the one kept.
    pub fn note_receipts(
        &self,
        chat: &Jid,
        ids: &[MessageId],
        who: &Jid,
        status: DeliveryStatus,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        let column = match status {
            DeliveryStatus::Delivered => "delivered",
            DeliveryStatus::Read => "read",
            DeliveryStatus::Played => "played",
            _ => return Ok(()),
        };
        let mut conn = self.write();
        let tx = conn.transaction()?;
        {
            let mut statement = tx.prepare_cached(&format!(
                "INSERT INTO receipt (chat, id, who, {column}) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (chat, id, who) DO UPDATE SET {column} = COALESCE(receipt.{column}, excluded.{column})"
            ))?;
            for id in ids {
                statement.execute(rusqlite::params![chat.as_str(), id.as_str(), who.as_str(), at.as_millis()])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Who a message sent from here reached, as far as was told: the latest first.
    pub fn receipts(&self, chat: &Jid, id: &MessageId) -> Result<Vec<Reached>, StoreError> {
        let conn = self.read();
        let mut statement = conn.prepare_cached(
            "SELECT r.who, COALESCE(k.name, p.name, k.push_name, p.push_name), k.phone, r.delivered, r.read, r.played
             FROM receipt AS r
                 LEFT JOIN contact AS k ON k.jid = r.who
                 LEFT JOIN contact AS p ON p.jid = k.phone || '@s.whatsapp.net'
             WHERE r.chat = ?1 AND r.id = ?2
             ORDER BY COALESCE(r.played, r.read, r.delivered) DESC",
        )?;
        let moment = |value: Option<i64>| value.map(Timestamp::from_millis);
        let rows = statement.query_map([chat.as_str(), id.as_str()], |row| {
            Ok(Reached {
                who: Jid::from(row.get::<_, String>(0)?),
                name: row.get(1)?,
                phone: row.get(2)?,
                delivered: moment(row.get(3)?),
                read: moment(row.get(4)?),
                played: moment(row.get(5)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Remembers that the user looked at a status, posted at `posted`.
    pub fn see_story(&self, id: &MessageId, posted: Timestamp) -> Result<(), StoreError> {
        self.write()
            .prepare_cached("INSERT OR IGNORE INTO story_seen (id, ts) VALUES (?1, ?2)")?
            .execute(rusqlite::params![id.as_str(), posted.as_millis()])?;
        Ok(())
    }

    /// The statuses the user has looked at.
    pub fn stories_seen(&self) -> Result<Vec<MessageId>, StoreError> {
        let conn = self.read();
        let mut statement = conn.prepare_cached("SELECT id FROM story_seen")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.map(|id| id.map(MessageId::new)).collect::<Result<_, _>>()?)
    }

    /// Everybody saved in the phone's address book, under every address they are
    /// known by here.
    pub fn address_book(&self) -> Result<Vec<ContactInfo>, StoreError> {
        let conn = self.read();
        let mut statement = conn.prepare_cached(
            "SELECT jid, name, push_name, phone FROM contact
             WHERE name IS NOT NULL AND (jid LIKE '%@s.whatsapp.net' OR jid LIKE '%@lid')
             ORDER BY jid",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ContactInfo {
                jid: Jid::from(row.get::<_, String>(0)?),
                name: row.get(1)?,
                push_name: row.get(2)?,
                phone: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What is known of a person: the name in the address book, the name they gave
    /// themselves, and the phone number when their address hides it.
    pub fn contact(&self, jid: &Jid) -> Result<Option<ContactInfo>, StoreError> {
        let conn = self.read();
        let found = conn
            .prepare_cached(CONTACT)?
            .query_row([jid.as_str()], |row| {
                Ok(ContactInfo { jid: jid.clone(), name: row.get(0)?, push_name: row.get(1)?, phone: row.get(2)? })
            })
            .optional()?;
        Ok(found)
    }

    /// Pins a chat in this app only, or lets it go: as many as the user likes, and the
    /// account's other devices do not hear of it. Returns whether the chat is pinned on
    /// the phone too, which is for WhatsApp to undo.
    pub fn pin_here(&self, chat: &Jid, pinned: bool) -> Result<bool, StoreError> {
        let conn = self.write();
        conn.prepare_cached("UPDATE chat SET pinned_here = ?2 WHERE jid = ?1")?.execute((chat.as_str(), pinned))?;
        let on_phone = conn
            .prepare_cached("SELECT pinned FROM chat WHERE jid = ?1")?
            .query_row([chat.as_str()], |row| row.get::<_, bool>(0))
            .optional()?;
        Ok(on_phone.unwrap_or(false))
    }

    /// How many pictures and videos, sounds and documents a chat holds.
    pub fn media_counts(&self, chat: &Jid) -> Result<MediaCounts, StoreError> {
        let conn = self.read();
        let counts = conn
            .prepare_cached(
                "SELECT COALESCE(SUM(m.kind IN (1, 2)), 0), COALESCE(SUM(m.kind IN (3, 4)), 0),
                        COALESCE(SUM(m.kind = 5), 0)
                 FROM message AS m WHERE m.chat = ?1",
            )?
            .query_row([chat.as_str()], |row| {
                Ok(MediaCounts { pictures: row.get(0)?, sounds: row.get(1)?, documents: row.get(2)? })
            })?;
        Ok(counts)
    }

    /// The attachments of one kind a chat holds, newest first, a page at a time: the same
    /// rows [`Archive::page`] gives, without the messages in between.
    pub fn media_of(
        &self,
        chat: &Jid,
        shelf: MediaShelf,
        before: Option<Cursor>,
        limit: usize,
    ) -> Result<MessagePage, StoreError> {
        let limit = limit.clamp(1, MAX_PAGE);
        let (ts, seq) = before.map_or((i64::MAX, i64::MAX), |c| (c.timestamp.as_millis(), c.seq));
        let kinds = match shelf {
            MediaShelf::Pictures => "1, 2",
            MediaShelf::Sounds => "3, 4",
            MediaShelf::Documents => "5",
        };
        let query = PAGE.replace("WHERE m.chat = :chat", &format!("WHERE m.chat = :chat AND m.kind IN ({kinds})"));
        let conn = self.read();
        let mut stmt = conn.prepare_cached(&query)?;
        let rows = stmt.query_map(
            named_params! { ":chat": chat.as_str(), ":ts": ts, ":seq": seq, ":limit": (limit + 1) as i64 },
            |row| message_from_row(row, chat),
        )?;
        let mut messages = rows.collect::<Result<Vec<_>, _>>()?;
        let older = if messages.len() > limit {
            messages.truncate(limit);
            messages.last().map(|last| Cursor { timestamp: last.message.timestamp, seq: last.seq })
        } else {
            None
        };
        Ok(MessagePage { messages, older })
    }

    /// The picture or video of a chat next to the message `id`, the way the chat is read:
    /// the one before it, or with `newer` the one after it. With it, where it stands among
    /// the pictures and videos of the chat (1 is the oldest) and how many there are. `None`
    /// when there is no such message or it is the last one that way.
    pub fn picture_beside(
        &self,
        chat: &Jid,
        id: &MessageId,
        newer: bool,
    ) -> Result<Option<(StoredMessage, u64, u64)>, StoreError> {
        let conn = self.read();
        let at = conn
            .prepare_cached("SELECT ts, seq FROM message WHERE chat = ?1 AND id = ?2")?
            .query_row((chat.as_str(), id.as_str()), |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
            .optional()?;
        let Some((ts, seq)) = at else {
            return Ok(None);
        };
        // What is to be seen a single time is not one of them: it is opened by itself.
        let pictures =
            "WHERE m.chat = :chat AND m.kind IN (1, 2) AND (m.extra IS NULL OR m.extra NOT LIKE '%\"once\":%')";
        let query = if newer {
            PAGE.replace("WHERE m.chat = :chat", pictures)
                .replace("(m.ts, m.seq) < (:ts, :seq)", "(m.ts, m.seq) > (:ts, :seq)")
                .replace("ORDER BY m.ts DESC, m.seq DESC", "ORDER BY m.ts ASC, m.seq ASC")
        } else {
            PAGE.replace("WHERE m.chat = :chat", pictures)
        };
        let found = conn
            .prepare_cached(&query)?
            .query_row(named_params! { ":chat": chat.as_str(), ":ts": ts, ":seq": seq, ":limit": 1 }, |row| {
                message_from_row(row, chat)
            })
            .optional()?;
        let Some(found) = found else {
            return Ok(None);
        };
        let (place, total) = conn
            .prepare_cached(
                "SELECT COALESCE(SUM((m.ts, m.seq) <= (?2, ?3)), 0), COUNT(*)
                 FROM message AS m WHERE m.chat = ?1 AND m.kind IN (1, 2)
                   AND (m.extra IS NULL OR m.extra NOT LIKE '%\"once\":%')",
            )?
            .query_row((chat.as_str(), found.message.timestamp.as_millis(), found.seq), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?;
        Ok(Some((found, place.max(0) as u64, total.max(0) as u64)))
    }

    /// Where the message `id` stands among the pictures and videos of its chat (1 is the
    /// oldest; a message that is neither counts as after the ones before it) and how many
    /// there are.
    pub fn picture_place(&self, chat: &Jid, id: &MessageId) -> Result<(u64, u64), StoreError> {
        let conn = self.read();
        let counts = conn
            .prepare_cached(
                "SELECT COALESCE(SUM((m.ts, m.seq) <= (SELECT ts, seq FROM message WHERE chat = ?1 AND id = ?2)), 0),
                        COUNT(*)
                 FROM message AS m WHERE m.chat = ?1 AND m.kind IN (1, 2)
                   AND (m.extra IS NULL OR m.extra NOT LIKE '%\"once\":%')",
            )?
            .query_row((chat.as_str(), id.as_str()), |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?;
        Ok((counts.0.max(0) as u64, counts.1.max(0) as u64))
    }

    /// Deletes a chat and all that is kept of it: its messages, their small pictures,
    /// what they were made of, the answers to them and their place in the search. `None`
    /// when there is no such chat. The files are for the caller to remove.
    pub fn delete_chat(&self, chat: &Jid) -> Result<Option<DeletedChat>, StoreError> {
        let mut conn = self.write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gone = DeletedChat::default();
        {
            let mut stmt = tx.prepare_cached(
                "SELECT m.id, d.outbox FROM message AS m JOIN media AS d ON d.seq = m.seq WHERE m.chat = ?1",
            )?;
            let rows = stmt.query_map([chat.as_str()], |row| {
                Ok((MessageId::from(row.get::<_, String>(0)?), row.get::<_, Option<String>>(1)?))
            })?;
            for row in rows {
                let (id, outbox) = row?;
                gone.with_files.push(id);
                gone.outbox.extend(outbox.map(PathBuf::from));
            }
        }
        gone.messages = tx.prepare_cached("DELETE FROM message WHERE chat = ?1")?.execute([chat.as_str()])?;
        tx.prepare_cached("DELETE FROM receipt WHERE chat = ?1")?.execute([chat.as_str()])?;
        let chats = tx.prepare_cached("DELETE FROM chat WHERE jid = ?1")?.execute([chat.as_str()])?;
        tx.commit()?;
        Ok((chats > 0 || gone.messages > 0).then_some(gone))
    }

    /// Makes sure there is a chat with `jid`, for a conversation the user starts. One that
    /// exists is left as it is. Returns whether it was created.
    pub fn ensure_chat(&self, jid: &Jid, now: Timestamp) -> Result<bool, StoreError> {
        let conn = self.write();
        let made = conn
            .prepare_cached(
                "INSERT INTO chat (jid, is_group, last_ts) VALUES (?1, ?2, ?3) ON CONFLICT (jid) DO NOTHING",
            )?
            .execute(rusqlite::params![jid.as_str(), jid.is_group(), now.as_millis()])?;
        Ok(made > 0)
    }

    /// The chat list, pinned first and then newest first.
    pub fn chats(&self, filter: ChatFilter, limit: usize) -> Result<Vec<Chat>, StoreError> {
        let conn = self.read();
        let mut stmt = conn.prepare_cached(&format!(
            "{CHATS} WHERE c.archived = :archived AND c.jid != 'status@broadcast'
             ORDER BY (c.pinned OR c.pinned_here) DESC, c.last_ts DESC LIMIT :limit"
        ))?;
        let rows = stmt.query_map(
            named_params! { ":archived": filter.archived, ":limit": limit.clamp(1, MAX_CHATS) as i64 },
            chat_from_row,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn chat(&self, jid: &Jid) -> Result<Option<Chat>, StoreError> {
        let conn = self.read();
        let chat = conn
            .prepare_cached(&format!("{CHATS} WHERE c.jid = ?1"))?
            .query_row([jid.as_str()], chat_from_row)
            .optional()?;
        Ok(chat)
    }

    /// One page of a chat's history, newest first. Pass the previous page's
    /// `older` cursor as `before` to go further back. The original protobuf
    /// is not loaded here; see [`Archive::message`].
    pub fn page(&self, chat: &Jid, before: Option<Cursor>, limit: usize) -> Result<MessagePage, StoreError> {
        let limit = limit.clamp(1, MAX_PAGE);
        let (ts, seq) = before.map_or((i64::MAX, i64::MAX), |c| (c.timestamp.as_millis(), c.seq));
        let conn = self.read();
        let mut stmt = conn.prepare_cached(PAGE)?;
        let rows = stmt.query_map(
            named_params! {
                ":chat": chat.as_str(),
                ":ts": ts,
                ":seq": seq,
                // One extra row tells whether there is anything older.
                ":limit": (limit + 1) as i64,
            },
            |row| message_from_row(row, chat),
        )?;
        let mut messages = rows.collect::<Result<Vec<_>, _>>()?;
        let older = if messages.len() > limit {
            messages.truncate(limit);
            messages.last().map(|last| Cursor { timestamp: last.message.timestamp, seq: last.seq })
        } else {
            None
        };
        Ok(MessagePage { messages, older })
    }

    /// When the other side last wrote in a chat, if it ever did: what a channel that
    /// only lets an account answer for a while counts from.
    pub fn last_incoming(&self, chat: &Jid) -> Result<Option<Timestamp>, StoreError> {
        let newest: Option<i64> = self
            .read()
            .prepare_cached("SELECT max(ts) FROM message WHERE chat = ?1 AND from_me = 0 AND kind <> ?2")?
            .query_row(params![chat.as_str(), MessageKind::System.code()], |row| row.get(0))?;
        Ok(newest.map(Timestamp::from_millis))
    }

    /// One message with its original protobuf, which is needed to download its
    /// attachment.
    pub fn message(&self, chat: &Jid, id: &MessageId) -> Result<Option<StoredMessage>, StoreError> {
        let conn = self.read();
        let found = conn
            .prepare_cached(GET_MESSAGE)?
            .query_row(named_params! { ":chat": chat.as_str(), ":id": id.as_str() }, |row| {
                let mut stored = message_from_row(row, chat)?;
                stored.message.raw = row.get(23)?;
                Ok(stored)
            })
            .optional()?;
        Ok(found)
    }

    /// Full-text search, newest hits first, optionally inside one chat. Accents
    /// and case are ignored and the last word matches as a prefix.
    pub fn search(&self, query: &str, chat: Option<&Jid>, limit: usize) -> Result<Vec<SearchHit>, StoreError> {
        let Some(query) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let conn = self.read();
        let mut stmt = conn.prepare_cached(SEARCH)?;
        let rows = stmt.query_map(
            named_params! {
                ":query": query,
                ":chat": chat.map(Jid::as_str),
                ":limit": limit.clamp(1, MAX_HITS) as i64,
            },
            |row| {
                Ok(SearchHit {
                    seq: row.get(0)?,
                    chat: Jid::from(row.get::<_, String>(1)?),
                    timestamp: Timestamp::from_millis(row.get(2)?),
                    from_me: row.get(3)?,
                    snippet: row.get(4)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Unread totals for the account's tab badge: archived and muted chats do
    /// not count, as in WhatsApp itself.
    pub fn unread(&self, now: Timestamp) -> Result<Unread, StoreError> {
        let conn = self.read();
        let (chats, messages): (i64, i64) = conn
            .prepare_cached(UNREAD)?
            .query_row(named_params! { ":now": now.as_millis() }, |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(Unread {
            chats: u32::try_from(chats).unwrap_or(u32::MAX),
            messages: u32::try_from(messages).unwrap_or(u32::MAX),
        })
    }

    pub fn stats(&self) -> Result<ArchiveStats, StoreError> {
        let conn = self.read();
        let count = |table: &str| -> Result<u64, StoreError> {
            let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            Ok(u64::try_from(n).unwrap_or(0))
        };
        let size = |path: PathBuf| fs::metadata(path).map_or(0, |meta| meta.len());
        let mut wal = self.path.clone().into_os_string();
        wal.push("-wal");
        Ok(ArchiveStats {
            messages: count("message")?,
            chats: count("chat")?,
            file_bytes: size(self.path.clone()),
            wal_bytes: size(PathBuf::from(wal)),
        })
    }

    /// Lets go of the file for good: both connections are swapped for empty ones in
    /// memory, so every later call fails instead of touching the disk. Windows does not
    /// delete a file that is still open, and the window may still hold this archive
    /// when its account is removed, so the account's folder can only go after this.
    pub fn release(&self) {
        // The reader first: the writer, closing last, folds the WAL back into the file.
        for slot in [&self.reader, &self.writer] {
            if let Ok(empty) = Connection::open_in_memory() {
                let open = std::mem::replace(&mut *slot.lock().unwrap_or_else(PoisonError::into_inner), empty);
                drop(open);
            }
        }
    }

    fn write(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock rolls the transaction back when it
        // unwinds, so the connection is still consistent.
        self.writer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What one batch did to one chat, before it is written.
struct ChatDelta<'a> {
    newest: &'a Message,
    unread: u32,
    /// The account itself wrote in the chat, from whichever device: what came before
    /// that was read, so the count starts over.
    reset: bool,
    name_hint: Option<&'a str>,
}

pub(crate) fn connect(path: &Path, key: &SecretKey, access: Access) -> Result<Connection, StoreError> {
    let access_flags = match access {
        Access::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
    };
    let conn = Connection::open_with_flags(path, access_flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    unlock(&conn, key)?;
    conn.execute_batch(match access {
        // The page cache is the main per-connection memory cost, so it is
        // pinned explicitly: 1 MiB for the writer, which batches history, and
        // 512 KiB for the reader. The window measured 4 MiB + 2 MiB per
        // account at 7.7 MiB more in total with 3 accounts and 36,000
        // messages, and the smaller caches were not slower.
        Access::ReadWrite => {
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA cache_size = -1024;
             PRAGMA journal_size_limit = 4194304;"
        }
        Access::ReadOnly => "PRAGMA foreign_keys = ON; PRAGMA cache_size = -512;",
    })?;
    Ok(conn)
}

/// Gives SQLCipher the raw key and proves it is the right one.
///
/// `x'…'` is a raw key, so no passphrase derivation runs. That makes opening
/// a connection cheap instead of costing a quarter of a second each time.
pub(crate) fn unlock(conn: &Connection, key: &SecretKey) -> Result<(), StoreError> {
    // Plain SQLite takes `PRAGMA key` and ignores it without a word, which would
    // write everything in clear. Only SQLCipher answers `cipher_version`, so no
    // answer means: stop before anything is written.
    match conn.query_row("PRAGMA cipher_version", [], |row| row.get::<_, String>(0)) {
        Ok(_) => {}
        Err(rusqlite::Error::QueryReturnedNoRows) => return Err(StoreError::NotEncrypted),
        Err(other) => return Err(other.into()),
    }
    let sql = Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", key.to_hex().as_str()));
    conn.execute_batch(&sql)?;
    // SQLCipher only notices a wrong key when it reads the first page.
    match conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get::<_, i64>(0)) {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == ErrorCode::NotADatabase => {
            Err(StoreError::BadKey)
        }
        Err(other) => Err(other.into()),
    }
}

#[cfg(unix)]
pub(crate) fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // Best effort: the account folder is already private to the user, and
    // SQLite gives the -wal and -shm files the same mode as this one.
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
pub(crate) fn restrict_permissions(_path: &Path) {}

fn chat_from_row(row: &Row<'_>) -> rusqlite::Result<Chat> {
    Ok(Chat {
        jid: Jid::from(row.get::<_, String>(0)?),
        name: row.get(1)?,
        is_group: row.get(2)?,
        last_timestamp: Timestamp::from_millis(row.get(3)?),
        last_kind: MessageKind::from_code(row.get(4)?),
        last_text: row.get(5)?,
        last_from_me: row.get(6)?,
        unread: row.get(7)?,
        pinned: row.get(8)?,
        archived: row.get(9)?,
        muted_until: row.get::<_, Option<i64>>(10)?.map(Timestamp::from_millis),
        phone: row.get(11)?,
        flags: ChatFlags(row.get(12)?),
    })
}

/// Columns 9 to 16 of a message query: the attachment's facts, when it has any.
/// The preview picture is not among them.
fn media_from_row(row: &Row<'_>) -> rusqlite::Result<Option<MediaInfo>> {
    let Some(mime) = row.get::<_, Option<String>>(9)? else {
        return Ok(None);
    };
    Ok(Some(MediaInfo {
        mime,
        file_name: row.get(10)?,
        size: u64::try_from(row.get::<_, i64>(11)?).unwrap_or(0),
        width: row.get(12)?,
        height: row.get(13)?,
        duration_ms: row.get(14)?,
        animated: row.get(15)?,
        waveform: row.get(16)?,
        thumbnail: None,
        sharper: false,
    }))
}

/// A quote in the one column it is kept in: id, author, kind and words, parted by a
/// character no address or id has. The words come last, so they may hold anything. The
/// conversation the answered message is in, when it is another, goes after the author,
/// parted from it by a character of the same kind: a quote kept before that was
/// possible reads as one of the conversation itself.
fn quote_column(quote: &Quote) -> String {
    let origin = quote.origin.as_ref().map(|origin| format!("\u{1e}{}", origin.as_str())).unwrap_or_default();
    format!(
        "{}\u{1f}{}{origin}\u{1f}{}\u{1f}{}",
        quote.id.as_str(),
        quote.sender.as_str(),
        quote.kind.code(),
        quote.text
    )
}

fn quote_from(column: &str) -> Option<Quote> {
    let mut parts = column.splitn(4, '\u{1f}');
    let (id, sender, kind, text) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let (sender, origin) = match sender.split_once('\u{1e}') {
        Some((sender, origin)) => (sender, (!origin.is_empty()).then(|| Jid::new(origin))),
        None => (sender, None),
    };
    Some(Quote {
        id: MessageId::new(id),
        sender: Jid::new(sender),
        kind: MessageKind::from_code(kind.parse().ok()?),
        text: text.to_owned(),
        origin,
    })
}

fn message_from_row(row: &Row<'_>, chat: &Jid) -> rusqlite::Result<StoredMessage> {
    Ok(StoredMessage {
        seq: row.get(0)?,
        message: Message {
            id: MessageId::from(row.get::<_, String>(1)?),
            chat: chat.clone(),
            sender: Jid::from(row.get::<_, String>(2)?),
            sender_name: row.get(3)?,
            from_me: row.get(4)?,
            timestamp: Timestamp::from_millis(row.get(5)?),
            kind: MessageKind::from_code(row.get(6)?),
            status: DeliveryStatus::from_code(row.get(7)?),
            edited: row.get(17)?,
            forwarded: row.get(19)?,
            text: row.get(8)?,
            media: media_from_row(row)?,
            raw: None,
            quote: row.get::<_, Option<String>>(18)?.as_deref().and_then(quote_from),
            extra: row.get::<_, Option<String>>(21)?.as_deref().and_then(extra_from),
        },
        reactions: reactions_from(row.get::<_, Option<String>>(20)?.as_deref()),
        transcript: row.get(22)?,
    })
}

/// What comes with a message, in the one column it is kept in; nothing when it is empty.
fn extra_column(extra: &Extra) -> Option<String> {
    if extra.is_empty() { None } else { serde_json::to_string(extra).ok() }
}

/// A column written by a newer version that this one cannot read is as good as none.
fn extra_from(column: &str) -> Option<Extra> {
    serde_json::from_str(column).ok()
}

/// The sender a row of totals is kept under: no address starts with `#`.
fn total_sender(emoji: &str) -> String {
    format!("#{emoji}")
}

/// Takes a message back in place: nothing of what it was is left, only the mark.
fn erase(tx: &rusqlite::Transaction<'_>, seq: i64) -> Result<(), StoreError> {
    tx.prepare_cached("UPDATE message SET body = NULL, edited = 0, extra = NULL, kind = ?2 WHERE seq = ?1")?
        .execute((seq, MessageKind::Revoked.code()))?;
    tx.prepare_cached("DELETE FROM reaction WHERE seq = ?1")?.execute([seq])?;
    tx.prepare_cached("DELETE FROM media WHERE seq = ?1")?.execute([seq])?;
    tx.prepare_cached("DELETE FROM transcript WHERE seq = ?1")?.execute([seq])?;
    tx.prepare_cached("DELETE FROM message_raw WHERE seq = ?1")?.execute([seq])?;
    Ok(())
}

/// The reactions of a message out of the one column they are read in:
/// `emoji␟mine␟count` for each row, with `␞` between two.
fn reactions_from(packed: Option<&str>) -> Vec<Reaction> {
    let mut found: Vec<Reaction> = Vec::new();
    for one in packed.unwrap_or_default().split('\u{1e}').filter(|one| !one.is_empty()) {
        let mut parts = one.split('\u{1f}');
        let emoji = parts.next().unwrap_or(one);
        let mine = parts.next() == Some("1");
        let count = parts.next().and_then(|count| count.parse::<u32>().ok()).unwrap_or(1);
        match found.iter_mut().find(|reaction| reaction.emoji == emoji) {
            Some(reaction) => {
                reaction.count = reaction.count.saturating_add(count);
                reaction.mine |= mine;
            }
            None => found.push(Reaction { emoji: emoji.to_owned(), count, mine }),
        }
    }
    found.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.emoji.cmp(&b.emoji)));
    found
}

/// The reactions kept for a message, as the queries read them.
fn packed_reactions(tx: &rusqlite::Transaction<'_>, seq: i64) -> Result<Option<String>, StoreError> {
    Ok(tx
        .prepare_cached(
            "SELECT group_concat(emoji || char(31) || (sender = '') || char(31) || count, char(30))
             FROM reaction WHERE seq = ?1",
        )?
        .query_row([seq], |row| row.get(0))?)
}

/// Totals in the order [`reactions_from`] gives them, to tell whether anything changed.
fn sorted(totals: &[Reaction]) -> Vec<Reaction> {
    let mut totals: Vec<Reaction> = totals.iter().filter(|total| total.count > 0).cloned().collect();
    totals.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.emoji.cmp(&b.emoji)));
    totals
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str = "5511911112222@s.whatsapp.net";
    const BOB: &str = "5511933334444@s.whatsapp.net";
    const GROUP: &str = "120363000000000000@g.us";

    fn key() -> SecretKey {
        SecretKey::from_bytes([7; 32])
    }

    fn open_temp() -> (tempfile::TempDir, Archive) {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &key()).unwrap();
        (dir, archive)
    }

    #[test]
    fn folders_are_kept_whole_and_in_order_until_others_come() {
        let (_dir, archive) = open_temp();
        assert!(archive.folders().unwrap().is_empty());
        let mut work = Folder::new("7", "Trabalho");
        work.chats = vec![Jid::new(BOB), Jid::new(ALICE)];
        work.left_out = vec![Jid::new(GROUP)];
        work.rules = FolderRules::GROUPS.with(FolderRules::NO_MUTED);
        let study = Folder::new("2", "Estudos");
        archive.set_folders(&[work.clone(), study.clone()]).unwrap();
        assert_eq!(archive.folders().unwrap(), vec![work.clone(), study]);

        archive.set_folders(std::slice::from_ref(&work)).unwrap();
        assert_eq!(archive.folders().unwrap(), vec![work]);
    }

    #[test]
    fn the_last_time_the_other_side_wrote_is_told_apart_from_what_the_account_wrote() {
        let (_dir, archive) = open_temp();
        let client = "777000@user.tg";
        assert_eq!(archive.last_incoming(&Jid::new(client)).unwrap(), None);
        archive
            .ingest(
                Origin::Live,
                &[
                    text(client, "m1", 100, false, "oi"),
                    text(client, "m2", 200, false, "tem o produto?"),
                    text(client, "m3", 300, true, "temos sim"),
                    text(ALICE, "m4", 900, false, "outra conversa"),
                ],
            )
            .unwrap();
        assert_eq!(archive.last_incoming(&Jid::new(client)).unwrap(), Some(Timestamp::from_secs(200)));
        // A chat the account only ever wrote in has no such time.
        archive.ingest(Origin::Live, &[text(BOB, "m5", 400, true, "olá")]).unwrap();
        assert_eq!(archive.last_incoming(&Jid::new(BOB)).unwrap(), None);
    }

    #[test]
    fn an_answer_keeps_what_it_answers() {
        let (_dir, archive) = open_temp();
        let asked = text(ALICE, "Q1", 10, false, "a reunião é que dia?");
        let mut answer = text(ALICE, "A1", 11, true, "na terça\u{1f}de manhã");
        answer.quote = Some(Quote::of(&asked));
        archive.ingest(Origin::Live, &[asked.clone(), answer]).unwrap();
        let stored = archive.message(&Jid::new(ALICE), &MessageId::new("A1")).unwrap().unwrap();
        assert_eq!(stored.message.quote, Some(Quote::of(&asked)));
        let page = archive.page(&Jid::new(ALICE), None, 10).unwrap();
        assert_eq!(page.messages.iter().filter(|stored| stored.message.quote.is_some()).count(), 1);
        assert_eq!(archive.pending_outgoing(10).unwrap()[0].quote, Some(Quote::of(&asked)));
    }

    #[test]
    fn an_answer_given_in_private_keeps_where_the_message_it_answers_is() {
        let (_dir, archive) = open_temp();
        let mut asked = text(GROUP, "G1", 10, false, "quem leva o bolo?");
        asked.sender = Jid::new(ALICE);
        let mut answer = text(ALICE, "A1", 11, true, "eu levo");
        answer.quote = Some(Quote::from_elsewhere(&asked));
        archive.ingest(Origin::Live, &[asked.clone(), answer]).unwrap();
        // The message is not in the chat of the answer, and the answer still shows it.
        assert!(archive.message(&Jid::new(ALICE), &MessageId::new("G1")).unwrap().is_none());
        let kept = archive.message(&Jid::new(ALICE), &MessageId::new("A1")).unwrap().unwrap().message.quote.unwrap();
        assert_eq!(kept, Quote::from_elsewhere(&asked));
        assert_eq!(kept.origin, Some(Jid::new(GROUP)));
        assert_eq!((kept.sender, kept.text.as_str()), (Jid::new(ALICE), "quem leva o bolo?"));
        assert_eq!(archive.pending_outgoing(10).unwrap()[0].quote, Some(Quote::from_elsewhere(&asked)));
        // What was kept before a quote could say where is read as it always was.
        let old = "G1\u{1f}5511999990001@s.whatsapp.net\u{1f}0\u{1f}oi";
        assert_eq!(quote_from(old).unwrap().origin, None);
        assert_eq!(quote_from(&quote_column(&Quote::of(&asked))).unwrap(), Quote::of(&asked));
    }

    fn text(chat: &str, id: &str, secs: i64, from_me: bool, body: &str) -> Message {
        Message {
            id: MessageId::new(id),
            chat: Jid::new(chat),
            sender: Jid::new(chat),
            sender_name: None,
            from_me,
            timestamp: Timestamp::from_secs(secs),
            kind: MessageKind::Text,
            text: Some(body.to_owned()),
            status: if from_me { DeliveryStatus::Pending } else { DeliveryStatus::Delivered },
            edited: false,
            forwarded: false,
            media: None,
            raw: None,
            quote: None,
            extra: None,
        }
    }

    const TG_ANA: &str = "5511911112222@user.tg";
    const TG_BOT: &str = "93372553@user.tg";
    const TG_SMALL: &str = "4001@chat.tg";
    const TG_BIG: &str = "1500000001@super.tg";
    const TG_NEWS: &str = "1005640892@channel.tg";

    #[test]
    fn a_telegram_chat_never_takes_the_name_of_whoever_has_its_number_as_a_phone() {
        let (_dir, archive) = open_temp();
        // The id of this Telegram person is, digit for digit, the phone of somebody else.
        archive.learn_contacts(&[named(BOB, Some("Bruno do banco"), Some("Bruno"), Some("5511911112222"))]).unwrap();
        archive.ingest(Origin::Live, &[text(TG_ANA, "10", 10, false, "oi")]).unwrap();
        archive.ingest(Origin::Live, &[text(ALICE, "W1", 11, false, "oi")]).unwrap();
        let chats = archive.chats(ChatFilter::default(), 10).unwrap();
        let name_of = |jid: &str| chats.iter().find(|chat| chat.jid.as_str() == jid).unwrap().name.clone();
        assert_eq!(name_of(TG_ANA), None);
        // The same digits in a WhatsApp address are a phone number, and are still looked up.
        assert_eq!(name_of(ALICE).as_deref(), Some("Bruno do banco"));
        // A name told for the Telegram address itself is used.
        archive.learn_contacts(&[named(TG_ANA, Some("Ana Lima"), None, None)]).unwrap();
        assert_eq!(archive.chat(&Jid::new(TG_ANA)).unwrap().unwrap().name.as_deref(), Some("Ana Lima"));
    }

    #[test]
    fn telegram_groups_are_groups_and_a_chat_keeps_its_flags() {
        let (_dir, archive) = open_temp();
        archive
            .ingest(
                Origin::Live,
                &[
                    text(TG_SMALL, "1", 1, false, "a"),
                    text(TG_BIG, "1", 2, false, "b"),
                    text(TG_NEWS, "1", 3, false, "c"),
                ],
            )
            .unwrap();
        let flags = ChatFlags::READ_ONLY.with(ChatFlags::NOT_JOINED);
        archive
            .upsert_chats(&[
                ChatMeta { flags: Some(flags), ..ChatMeta::new(Jid::new(TG_NEWS)) },
                ChatMeta { flags: Some(ChatFlags::BOT), ..ChatMeta::new(Jid::new(TG_BOT)) },
            ])
            .unwrap();
        let chat = |jid: &str| archive.chat(&Jid::new(jid)).unwrap().unwrap();
        assert!(chat(TG_SMALL).is_group && chat(TG_BIG).is_group && !chat(TG_NEWS).is_group);
        assert_eq!(chat(TG_NEWS).flags, flags);
        assert!(chat(TG_BOT).flags.has(ChatFlags::BOT) && !chat(TG_BOT).flags.has(ChatFlags::READ_ONLY));
        // An update that does not tell the flags leaves them.
        archive.upsert_chats(&[ChatMeta { unread: Some(2), ..ChatMeta::new(Jid::new(TG_NEWS)) }]).unwrap();
        assert_eq!(chat(TG_NEWS).flags, flags);
        archive
            .upsert_chats(&[ChatMeta { flags: Some(ChatFlags::READ_ONLY), ..ChatMeta::new(Jid::new(TG_NEWS)) }])
            .unwrap();
        assert_eq!(chat(TG_NEWS).flags, ChatFlags::READ_ONLY);
        assert_eq!(chat(TG_SMALL).flags, ChatFlags::NONE);
    }

    fn dressed() -> Extra {
        use zapspace_model::{Button, ButtonAction, Span, SpanStyle};
        Extra {
            spans: vec![Span { start: 0, len: 3, style: SpanStyle::Bold }],
            buttons: vec![vec![Button { text: "Sim".into(), action: ButtonAction::Callback(vec![7]) }]],
            views: Some(10),
            ..Extra::default()
        }
    }

    #[test]
    fn what_comes_with_a_message_is_kept_and_rewritten_by_the_service() {
        let (_dir, archive) = open_temp();
        let bot = Jid::new(TG_BOT);
        let mut asked = text(TG_BOT, "20", 10, false, "Pão ou bolo?");
        asked.extra = Some(dressed());
        archive.ingest(Origin::Live, &[asked, text(TG_BOT, "21", 11, false, "sem nada")]).unwrap();
        let page = archive.page(&bot, None, 10).unwrap();
        assert_eq!(page.messages[1].message.extra, Some(dressed()));
        assert_eq!(page.messages[0].message.extra, None);
        assert_eq!(archive.message(&bot, &MessageId::new("20")).unwrap().unwrap().message.extra, Some(dressed()));

        // The program takes its buttons away: not an edit by its author's hand.
        let plain = Change::Rewritten { text: Some("Você escolheu pão".into()), extra: None, edited: false };
        assert!(archive.apply_change(&change(TG_BOT, "20", TG_BOT, false, plain.clone())).unwrap());
        let now = archive.message(&bot, &MessageId::new("20")).unwrap().unwrap().message;
        assert_eq!((now.text.as_deref(), now.extra, now.edited), (Some("Você escolheu pão"), None, false));
        assert!(!archive.apply_change(&change(TG_BOT, "20", TG_BOT, false, plain)).unwrap(), "nothing new");
        assert_eq!(archive.search("escolheu", None, 10).unwrap().len(), 1);
        assert!(archive.search("bolo", None, 10).unwrap().is_empty());

        // An edit stays an edit, even when a later rewrite does not say so.
        let edit = |edited| Change::Rewritten { text: Some("pão, então".into()), extra: None, edited };
        assert!(archive.apply_change(&change(TG_BOT, "20", TG_BOT, false, edit(true))).unwrap());
        assert!(!archive.apply_change(&change(TG_BOT, "20", TG_BOT, false, edit(false))).unwrap());
        assert!(archive.message(&bot, &MessageId::new("20")).unwrap().unwrap().message.edited);
        // Only the author is obeyed.
        assert!(!archive.apply_change(&change(TG_BOT, "20", TG_ANA, false, edit(true))).unwrap());

        // How many saw it changes alone, and keeps the rest.
        let mut post = text(TG_NEWS, "5", 20, false, "novidade");
        post.extra = Some(dressed());
        archive.ingest(Origin::Live, &[post]).unwrap();
        assert!(archive.apply_change(&change(TG_NEWS, "5", TG_NEWS, false, Change::Seen(1200))).unwrap());
        assert!(!archive.apply_change(&change(TG_NEWS, "5", TG_NEWS, false, Change::Seen(1200))).unwrap());
        let extra = archive.message(&Jid::new(TG_NEWS), &MessageId::new("5")).unwrap().unwrap().message.extra.unwrap();
        assert_eq!(extra, Extra { views: Some(1200), ..dressed() });
    }

    #[test]
    fn the_totals_the_service_tells_replace_the_reactions_kept() {
        let (_dir, archive) = open_temp();
        let news = Jid::new(TG_NEWS);
        archive.ingest(Origin::Live, &[text(TG_NEWS, "5", 20, false, "novidade")]).unwrap();
        let react = |emoji: &str, count, mine| Reaction { emoji: emoji.into(), count, mine };
        let set = |totals: Vec<Reaction>| change(TG_NEWS, "5", TG_NEWS, false, Change::ReactionsSet(totals));
        let kept = || archive.message(&news, &MessageId::new("5")).unwrap().unwrap().reactions;

        assert!(archive.apply_change(&set(vec![react("👍", 340, true), react("🔥", 12, false)])).unwrap());
        assert_eq!(kept(), vec![react("👍", 340, true), react("🔥", 12, false)]);
        assert_eq!(archive.page(&news, None, 5).unwrap().messages[0].reactions, kept());
        assert!(!archive.apply_change(&set(vec![react("🔥", 12, false), react("👍", 340, true)])).unwrap());

        // The account takes its own back here, before the service tells the new totals.
        assert!(archive.apply_change(&change(TG_NEWS, "5", TG_NEWS, true, Change::Reacted(None))).unwrap());
        assert_eq!(kept(), vec![react("👍", 339, false), react("🔥", 12, false)]);
        assert!(archive.apply_change(&set(vec![react("🔥", 13, true)])).unwrap());
        assert_eq!(kept(), vec![react("🔥", 13, true)]);
        assert!(archive.apply_change(&set(Vec::new())).unwrap());
        assert!(kept().is_empty());
    }

    #[test]
    fn a_sent_message_takes_the_id_the_service_gave_it() {
        let (_dir, archive) = open_temp();
        let ana = Jid::new(TG_ANA);
        let (waiting, server) = (MessageId::new("3EB0AAAAAAAAAAAAAAAAAA"), MessageId::new("1586"));
        let mut answer = text(TG_ANA, "3EB0BBBBBBBBBBBBBBBBBB", 12, true, "e mais isto");
        answer.quote = Some(Quote::of(&text(TG_ANA, waiting.as_str(), 10, true, "olá")));
        archive.ingest(Origin::Live, &[text(TG_ANA, waiting.as_str(), 10, true, "olá"), answer]).unwrap();

        assert!(archive.accept_sent(&ana, &waiting, &server).unwrap());
        assert!(archive.message(&ana, &waiting).unwrap().is_none());
        let sent = archive.message(&ana, &server).unwrap().unwrap().message;
        assert_eq!((sent.status, sent.text.as_deref()), (DeliveryStatus::Sent, Some("olá")));
        // It left the outbox, and what answers it follows it.
        assert_eq!(archive.pending_outgoing(10).unwrap().len(), 1);
        let answer = archive.message(&ana, &MessageId::new("3EB0BBBBBBBBBBBBBBBBBB")).unwrap().unwrap().message;
        assert_eq!(answer.quote.map(|quote| (quote.id, quote.text)), Some((server.clone(), "olá".to_owned())));
        // Told twice, or about a message that is not there: nothing to do.
        assert!(!archive.accept_sent(&ana, &waiting, &server).unwrap());
        assert!(!archive.accept_sent(&ana, &server, &server).unwrap());
    }

    #[test]
    fn a_sent_message_whose_echo_came_first_is_kept_once() {
        let (_dir, archive) = open_temp();
        let ana = Jid::new(TG_ANA);
        let (waiting, server) = (MessageId::new("3EB0AAAAAAAAAAAAAAAAAA"), MessageId::new("1586"));
        archive
            .queue_media(&outgoing_photo(TG_ANA, waiting.as_str(), 10, Some("a foto")), Path::new("/tmp/a.jpg"))
            .unwrap();
        let mut echo = text(TG_ANA, "1586", 11, true, "a foto");
        echo.status = DeliveryStatus::Sent;
        archive.ingest(Origin::Live, &[echo]).unwrap();
        assert_eq!(archive.page(&ana, None, 10).unwrap().messages.len(), 2);

        assert!(archive.accept_sent(&ana, &waiting, &server).unwrap());
        let page = archive.page(&ana, None, 10).unwrap();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].message.id, server);
        // The echo has the file that was being sent, to let go of or to show.
        assert_eq!(archive.finish_outbox(&ana, &server).unwrap(), Some(PathBuf::from("/tmp/a.jpg")));
        assert!(archive.pending_media(10).unwrap().is_empty());
        assert_eq!(archive.chat(&ana).unwrap().unwrap().last_text.as_deref(), Some("a foto"));
    }

    #[test]
    fn what_was_sent_is_read_up_to_the_message_the_service_names() {
        let (_dir, archive) = open_temp();
        let ana = Jid::new(TG_ANA);
        let sent = |id: &str, secs| Message { status: DeliveryStatus::Sent, ..text(TG_ANA, id, secs, true, "x") };
        archive
            .ingest(
                Origin::Live,
                &[
                    sent("98", 1),
                    sent("100", 2),
                    sent("101", 3),
                    text(TG_ANA, "99", 2, false, "dela"),
                    text(TG_ANA, "3EB0AAAAAAAAAAAAAAAAAA", 4, true, "ainda saindo"),
                    sent("100", 9),
                ],
            )
            .unwrap();
        archive
            .ingest(Origin::Live, &[Message { status: DeliveryStatus::Sent, ..text(TG_BIG, "50", 1, true, "y") }])
            .unwrap();

        assert_eq!(archive.read_through(&ana, &MessageId::new("100")).unwrap(), 2);
        let status = |chat: &str, id: &str| {
            archive.message(&Jid::new(chat), &MessageId::new(id)).unwrap().unwrap().message.status
        };
        assert_eq!((status(TG_ANA, "98"), status(TG_ANA, "100")), (DeliveryStatus::Read, DeliveryStatus::Read));
        assert_eq!(status(TG_ANA, "101"), DeliveryStatus::Sent);
        // What has not gone out has no number yet, whatever its id starts with.
        assert_eq!(status(TG_ANA, "3EB0AAAAAAAAAAAAAAAAAA"), DeliveryStatus::Pending);
        assert_eq!(status(TG_BIG, "50"), DeliveryStatus::Sent, "another chat has its own numbering");
        assert_eq!(archive.read_through(&ana, &MessageId::new("100")).unwrap(), 0);
        assert_eq!(archive.read_through(&ana, &MessageId::new("not a number")).unwrap(), 0);
    }

    #[test]
    fn messages_the_service_says_are_gone_leave_a_mark_wherever_they_were() {
        let (_dir, archive) = open_temp();
        archive
            .ingest(
                Origin::Live,
                &[
                    text(TG_ANA, "700", 1, false, "segredo da ana"),
                    text(TG_SMALL, "701", 2, false, "segredo do grupo"),
                    // The big groups and the channels number their own messages.
                    text(TG_BIG, "700", 3, false, "outra numeração"),
                    text(TG_NEWS, "701", 4, false, "postagem"),
                    text(TG_ANA, "702", 5, false, "fica"),
                    // An id as long as WhatsApp's is not looked for without its chat.
                    text(ALICE, "3EB0CCCCCCCCCCCCCCCCCC", 6, false, "zap"),
                ],
            )
            .unwrap();
        let kind =
            |chat: &str, id: &str| archive.message(&Jid::new(chat), &MessageId::new(id)).unwrap().unwrap().message.kind;

        let ids = [MessageId::new("700"), MessageId::new("701"), MessageId::new("999")];
        let mut touched = archive.gone(None, &ids).unwrap();
        touched.sort();
        assert_eq!(touched, vec![Jid::new(TG_SMALL), Jid::new(TG_ANA)]);
        assert_eq!((kind(TG_ANA, "700"), kind(TG_SMALL, "701")), (MessageKind::Revoked, MessageKind::Revoked));
        assert_eq!((kind(TG_BIG, "700"), kind(TG_NEWS, "701")), (MessageKind::Text, MessageKind::Text));
        assert!(archive.search("segredo", None, 10).unwrap().is_empty());
        assert_eq!(archive.chat(&Jid::new(TG_ANA)).unwrap().unwrap().last_text.as_deref(), Some("fica"));
        assert!(archive.gone(None, &ids).unwrap().is_empty(), "already gone");

        // With the chat told, only that chat.
        assert_eq!(archive.gone(Some(&Jid::new(TG_BIG)), &[MessageId::new("700")]).unwrap(), vec![Jid::new(TG_BIG)]);
        assert_eq!((kind(TG_BIG, "700"), kind(TG_NEWS, "701")), (MessageKind::Revoked, MessageKind::Text));
        assert!(archive.gone(None, &[MessageId::new("3EB0CCCCCCCCCCCCCCCCCC")]).unwrap().is_empty());
    }

    #[test]
    fn a_message_is_found_by_its_id_alone_through_the_index_of_short_ids() {
        let (_dir, archive) = open_temp();
        let conn = archive.read();
        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {GONE_ANYWHERE}"))
            .unwrap()
            .query_map(params!["700", 11], |row| row.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(plan.iter().any(|step| step.contains("message_short_id")), "{plan:?}");
    }

    #[test]
    fn the_oldest_numbered_message_is_where_older_history_is_asked_from() {
        let (_dir, archive) = open_temp();
        let ana = Jid::new(TG_ANA);
        assert_eq!(archive.oldest_numbered(&ana).unwrap(), None);
        archive
            .ingest(
                Origin::Live,
                &[
                    text(TG_ANA, "1000", 5, false, "a"),
                    text(TG_ANA, "998", 9, false, "b"),
                    text(TG_ANA, "3EB0AAAAAAAAAAAAAAAAAA", 1, true, "c"),
                ],
            )
            .unwrap();
        assert_eq!(archive.oldest_numbered(&ana).unwrap(), Some(MessageId::new("998")));
    }

    #[test]
    fn the_sqlcipher_build_has_fts5() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE VIRTUAL TABLE t USING fts5 (x, tokenize = 'unicode61 remove_diacritics 2');")
            .unwrap();
        let version: String = conn.query_row("PRAGMA cipher_version", [], |r| r.get(0)).unwrap();
        assert!(!version.is_empty(), "this is not SQLCipher");
    }

    #[test]
    fn the_file_is_encrypted_and_needs_the_right_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.db");
        let secret = "um-segredo-que-nao-pode-vazar-9c1f";

        let archive = Archive::open(&path, &key()).unwrap();
        archive.ingest(Origin::Live, &[text(ALICE, "A1", 10, false, secret)]).unwrap();
        archive.close().unwrap();

        let bytes = fs::read(&path).unwrap();
        assert!(!bytes.starts_with(b"SQLite format 3"), "header is in the clear");
        assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()), "body is in the clear");

        let wrong = SecretKey::from_bytes([8; 32]);
        assert!(matches!(Archive::open(&path, &wrong), Err(StoreError::BadKey)));

        let plain = Connection::open(&path).unwrap();
        assert!(plain.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).is_err());

        let reopened = Archive::open(&path, &key()).unwrap();
        let page = reopened.page(&Jid::new(ALICE), None, 10).unwrap();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].message.text.as_deref(), Some(secret));
    }

    #[test]
    fn a_released_archive_lets_its_folder_go_and_refuses_what_comes_after() {
        let (dir, archive) = open_temp();
        archive.ingest(Origin::Live, &[text(ALICE, "M1", 100, false, "Oi")]).unwrap();
        archive.release();
        archive.release();
        // On Windows this is what failed while the archive was still open.
        fs::remove_dir_all(dir.path()).unwrap();
        assert!(archive.page(&Jid::new(ALICE), None, 10).is_err());
        assert!(archive.ingest(Origin::Live, &[text(ALICE, "M2", 200, false, "Tchau")]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, _archive) = open_temp();
        let mode = fs::metadata(dir.path().join("archive.db")).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "group or others can read the archive: {mode:o}");
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.db");
        drop(Archive::open(&path, &key()).unwrap());

        let conn = Connection::open(&path).unwrap();
        unlock(&conn, &key()).unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
        drop(conn);

        match Archive::open(&path, &key()) {
            Err(StoreError::SchemaTooNew { found: 99, supported }) => assert_eq!(supported, schema::LATEST),
            other => panic!("expected SchemaTooNew, got {other:?}"),
        }
    }

    #[test]
    fn ingest_skips_duplicates_and_counts_unread_once() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let batch = [
            // Ours comes first: what arrives after an answer is what is unread.
            text(ALICE, "A3", 9, true, "tudo"),
            text(ALICE, "A1", 10, false, "oi"),
            text(ALICE, "A2", 11, false, "tudo bem?"),
            text(ALICE, "A1", 10, false, "oi"),
        ];

        let first = archive.ingest(Origin::Live, &batch).unwrap();
        assert_eq!(first.new_indices, vec![0, 1, 2]);
        assert_eq!(first.unread_added, 2);
        assert_eq!(first.chats, vec![alice.clone()]);

        let again = archive.ingest(Origin::Live, &batch).unwrap();
        assert!(again.new_indices.is_empty());
        assert_eq!(again.unread_added, 0);

        let chat = archive.chat(&alice).unwrap().unwrap();
        assert_eq!(chat.unread, 2);
        assert_eq!(archive.stats().unwrap().messages, 3);
    }

    #[test]
    fn offline_messages_are_new_but_history_is_not() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);

        archive.ingest(Origin::History, &[text(ALICE, "H1", 5, false, "antigo")]).unwrap();
        assert_eq!(archive.chat(&alice).unwrap().unwrap().unread, 0);

        archive.ingest(Origin::Offline, &[text(ALICE, "O1", 6, false, "enquanto dormia")]).unwrap();
        assert_eq!(archive.chat(&alice).unwrap().unwrap().unread, 1);

        assert!(archive.mark_read(&alice).unwrap());
        assert!(!archive.mark_read(&alice).unwrap(), "second call has nothing to do");
        assert_eq!(archive.chat(&alice).unwrap().unwrap().unread, 0);
    }

    #[test]
    fn the_preview_follows_the_newest_message_whatever_the_arrival_order() {
        let (_dir, archive) = open_temp();
        archive.ingest(Origin::Live, &[text(ALICE, "N", 100, false, "o mais novo")]).unwrap();
        archive.ingest(Origin::History, &[text(ALICE, "V", 50, true, "um velho")]).unwrap();

        let chat = archive.chat(&Jid::new(ALICE)).unwrap().unwrap();
        assert_eq!(chat.last_timestamp, Timestamp::from_secs(100));
        assert_eq!(chat.last_text.as_deref(), Some("o mais novo"));
        assert!(!chat.last_from_me);
    }

    #[test]
    fn what_the_account_writes_from_any_device_means_the_chat_was_read() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let unread = || archive.chat(&alice).unwrap().unwrap().unread;
        archive
            .ingest(Origin::Live, &[text(ALICE, "1", 10, false, "oi"), text(ALICE, "2", 11, false, "tudo bem?")])
            .unwrap();
        assert_eq!(unread(), 2);
        // Answered on the phone: it comes here as ours, and nothing is unread any more.
        let answered = archive.ingest(Origin::Live, &[text(ALICE, "3", 12, true, "tudo, e você?")]).unwrap();
        assert_eq!((unread(), answered.unread_added), (0, 0));
        // In one batch: only what came after our own counts.
        let batch =
            [text(ALICE, "4", 13, false, "a"), text(ALICE, "5", 14, true, "b"), text(ALICE, "6", 15, false, "c")];
        let mixed = archive.ingest(Origin::Live, &batch).unwrap();
        assert_eq!((unread(), mixed.unread_added), (1, 1));
        // Old history does not touch the count.
        archive.ingest(Origin::History, &[text(ALICE, "0", 5, true, "antiga")]).unwrap();
        assert_eq!(unread(), 1);
    }

    #[test]
    fn the_chat_list_orders_pinned_first_then_newest() {
        let (_dir, archive) = open_temp();
        archive
            .ingest(
                Origin::Live,
                &[text(ALICE, "1", 10, false, "a"), text(BOB, "2", 20, false, "b"), text(GROUP, "3", 30, false, "c")],
            )
            .unwrap();
        let mut pin = ChatMeta::new(Jid::new(ALICE));
        pin.pinned = Some(true);
        archive.upsert_chats(&[pin]).unwrap();

        let order: Vec<_> =
            archive.chats(ChatFilter::default(), 10).unwrap().into_iter().map(|chat| chat.jid.to_string()).collect();
        assert_eq!(order, [ALICE, GROUP, BOB]);
        assert!(archive.chats(ChatFilter { archived: true }, 10).unwrap().is_empty());
    }

    #[test]
    fn chat_meta_updates_are_partial() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);

        let mut first = ChatMeta::new(alice.clone());
        first.name = Some("Alice".into());
        first.pinned = Some(true);
        first.unread = Some(4);
        archive.upsert_chats(&[first]).unwrap();

        let mut mute = ChatMeta::new(alice.clone());
        mute.muted_until = Some(Some(Timestamp::MAX));
        archive.upsert_chats(&[mute]).unwrap();

        let chat = archive.chat(&alice).unwrap().unwrap();
        assert_eq!(chat.name.as_deref(), Some("Alice"));
        assert!(chat.pinned);
        assert_eq!(chat.unread, 4);
        assert!(chat.is_muted(Timestamp::now()));

        let mut unmute = ChatMeta::new(alice.clone());
        unmute.muted_until = Some(None);
        archive.upsert_chats(&[unmute]).unwrap();
        assert!(!archive.chat(&alice).unwrap().unwrap().is_muted(Timestamp::now()));
    }

    #[test]
    fn a_push_name_only_fills_a_blank_chat_title() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);

        let mut hello = text(ALICE, "1", 10, false, "oi");
        hello.sender_name = Some("Alice Push".into());
        archive.ingest(Origin::Live, &[hello]).unwrap();
        assert_eq!(archive.chat(&alice).unwrap().unwrap().name.as_deref(), Some("Alice Push"));

        let mut meta = ChatMeta::new(alice.clone());
        meta.name = Some("Alice (contato)".into());
        archive.upsert_chats(&[meta]).unwrap();

        let mut again = text(ALICE, "2", 11, false, "oi de novo");
        again.sender_name = Some("Outro Push".into());
        archive.ingest(Origin::Live, &[again]).unwrap();
        assert_eq!(archive.chat(&alice).unwrap().unwrap().name.as_deref(), Some("Alice (contato)"));

        let mut in_group = text(GROUP, "g", 12, false, "bom dia");
        in_group.sender_name = Some("Alice Push".into());
        archive.ingest(Origin::Live, &[in_group]).unwrap();
        assert_eq!(archive.chat(&Jid::new(GROUP)).unwrap().unwrap().name, None);
    }

    fn named(jid: &str, name: Option<&str>, push: Option<&str>, phone: Option<&str>) -> ContactInfo {
        ContactInfo {
            jid: Jid::from(jid),
            name: name.map(str::to_owned),
            push_name: push.map(str::to_owned),
            phone: phone.map(str::to_owned),
        }
    }

    #[test]
    fn a_group_is_named_once_it_has_a_chat_and_only_then() {
        let (_dir, archive) = open_temp();
        let family = Jid::from("120363000000000001@g.us");
        let work = Jid::from("120363000000000002@g.us");
        let never_opened = Jid::from("120363000000000003@g.us");
        let person = Jid::from("5511955556666@s.whatsapp.net");
        archive
            .ingest(
                Origin::Live,
                &[
                    text(family.as_str(), "m1", 10, false, "oi"),
                    text(work.as_str(), "m2", 20, false, "bom dia"),
                    text(person.as_str(), "m3", 30, false, "olá"),
                ],
            )
            .unwrap();
        let mut known = ChatMeta::new(work.clone());
        known.name = Some("Obras".to_owned());
        archive.upsert_chats(&[known]).unwrap();
        let everything = [family.clone(), work.clone(), never_opened.clone(), person.clone()];
        assert_eq!(archive.unnamed_groups(&everything).unwrap(), vec![family.clone()]);

        let names = [
            (family.clone(), " Asterios ".to_owned()),
            (work.clone(), "Obras".to_owned()),
            (never_opened.clone(), "Condomínio".to_owned()),
            (person.clone(), "não é grupo".to_owned()),
        ];
        // Only the one that was called nothing is news.
        assert_eq!(archive.name_groups(&names).unwrap(), vec![family.clone()]);
        assert_eq!(archive.chat(&family).unwrap().unwrap().name.as_deref(), Some("Asterios"));
        assert_eq!(archive.chat(&never_opened).unwrap(), None);
        assert_eq!(archive.chat(&person).unwrap().unwrap().name, None);
        assert!(archive.unnamed_groups(&everything).unwrap().is_empty());
        assert!(archive.name_groups(&names).unwrap().is_empty());

        // Another name later takes the place of the one before.
        assert_eq!(archive.name_groups(&[(work.clone(), "Obras 2027".to_owned())]).unwrap(), vec![work.clone()]);
        assert_eq!(archive.chat(&work).unwrap().unwrap().name.as_deref(), Some("Obras 2027"));
    }

    #[test]
    fn the_chats_that_show_only_a_number_are_the_ones_asked_about_newest_first() {
        let (_dir, archive) = open_temp();
        let store = Jid::from("551141302366@s.whatsapp.net");
        let older = Jid::from("5511900001111@s.whatsapp.net");
        let friend = Jid::from("5511922223333@s.whatsapp.net");
        archive
            .ingest(
                Origin::Live,
                &[
                    text(older.as_str(), "o", 10, false, "oi"),
                    text(store.as_str(), "s", 30, false, "pedido"),
                    text(friend.as_str(), "f", 20, false, "e aí"),
                    text(GROUP, "g", 40, false, "reunião"),
                ],
            )
            .unwrap();
        archive.learn_contacts(&[named(friend.as_str(), Some("Bia"), None, None)]).unwrap();
        assert_eq!(archive.nameless_people(10).unwrap(), vec![store.clone(), older.clone()]);
        assert_eq!(archive.nameless_people(1).unwrap(), vec![store.clone()]);

        // Once the server names the company, it is not asked about again.
        archive.learn_contacts(&[named(store.as_str(), None, Some("Amazon Brasil"), None)]).unwrap();
        assert_eq!(archive.chat(&store).unwrap().unwrap().name.as_deref(), Some("Amazon Brasil"));
        assert_eq!(archive.nameless_people(10).unwrap(), vec![older]);
    }

    #[test]
    fn a_chat_is_called_by_the_best_name_known_for_the_person() {
        let (_dir, archive) = open_temp();
        let hidden = Jid::from("79595088924837@lid");
        let home = Jid::from("5511955556666@s.whatsapp.net");
        let mut hello = text(hidden.as_str(), "m1", 10, false, "oi");
        hello.sender = hidden.clone();
        archive.ingest(Origin::Live, &[hello]).unwrap();
        let title = |archive: &Archive, jid: &Jid| archive.chat(jid).unwrap().unwrap().name;
        assert_eq!(title(&archive, &hidden), None);
        assert_eq!(archive.hidden_numbers(10).unwrap(), vec![hidden.clone()]);

        // The name the person gave themselves, then the number, then the address book
        // under the number: each one better than the last.
        assert_eq!(archive.learn_contacts(&[named(hidden.as_str(), None, Some("carlinha"), None)]).unwrap(), 1);
        assert_eq!(title(&archive, &hidden).as_deref(), Some("carlinha"));
        // With the number, the chat is kept where the chats of numbers are.
        assert_eq!(archive.learn_contacts(&[named(hidden.as_str(), None, None, Some("5511955556666"))]).unwrap(), 1);
        assert_eq!(archive.chat(&hidden).unwrap(), None);
        assert_eq!(title(&archive, &home).as_deref(), Some("carlinha"));
        assert!(archive.hidden_numbers(10).unwrap().is_empty());
        assert!(!archive.knows_the_address_book().unwrap());
        let saved = named(home.as_str(), Some("Carla Obras"), None, None);
        assert_eq!(archive.learn_contacts(std::slice::from_ref(&saved)).unwrap(), 1);
        assert_eq!(title(&archive, &home).as_deref(), Some("Carla Obras"));
        assert!(archive.knows_the_address_book().unwrap());
        assert_eq!(archive.chats(ChatFilter::default(), 10).unwrap()[0].name.as_deref(), Some("Carla Obras"));

        // The same again is not news, and nothing told is forgotten by a later silence.
        assert_eq!(archive.learn_contacts(&[saved, named(hidden.as_str(), None, None, None)]).unwrap(), 0);
        assert_eq!(title(&archive, &home).as_deref(), Some("Carla Obras"));

        // A name saved only under the hidden address names the chat of the number too.
        let other = Jid::from("5511977778888@s.whatsapp.net");
        archive.ingest(Origin::Live, &[text(other.as_str(), "m2", 11, true, "oi")]).unwrap();
        archive.learn_contacts(&[named("1234@lid", Some("Dona Lúcia"), None, Some("5511977778888"))]).unwrap();
        assert_eq!(title(&archive, &other).as_deref(), Some("Dona Lúcia"));
    }

    #[test]
    fn what_people_post_for_a_day_is_kept_apart_from_the_conversations() {
        let (_dir, archive) = open_temp();
        let post = |id: &str, secs: i64, who: &str, name: &str| {
            let mut message = text(Jid::STATUS, id, secs, false, "bom dia");
            message.sender = Jid::new(who);
            message.sender_name = Some(name.into());
            message
        };
        archive.ingest(Origin::Live, &[text(ALICE, "m", 5, false, "oi")]).unwrap();
        let outcome =
            archive.ingest(Origin::Live, &[post("s1", 10, ALICE, "Alice"), post("s2", 20, BOB, "Bob")]).unwrap();
        assert_eq!(outcome.unread_added, 0);
        // Not a chat of the list, and nothing in it is unread.
        let chats = archive.chats(ChatFilter::default(), 10).unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].jid.as_str(), ALICE);
        assert_eq!(archive.unread(Timestamp::from_secs(30)).unwrap().messages, 1);
        assert!(archive.search("bom dia", None, 10).unwrap().is_empty());

        let stories = archive.stories(Timestamp::from_secs(0)).unwrap();
        let who: Vec<(&str, Option<&str>)> =
            stories.iter().map(|s| (s.message.sender.as_str(), s.message.sender_name.as_deref())).collect();
        assert_eq!(who, [(ALICE, Some("Alice")), (BOB, Some("Bob"))]);
        assert_eq!(archive.stories(Timestamp::from_secs(15)).unwrap().len(), 1);
        // One that was taken back is not shown, and a day later they are gone.
        let back = MessageChange {
            chat: Jid::new(Jid::STATUS),
            id: MessageId::new("s2"),
            by: Jid::new(BOB),
            by_me: false,
            change: Change::Revoked,
        };
        assert!(archive.apply_change(&back).unwrap());
        assert_eq!(archive.stories(Timestamp::from_secs(0)).unwrap().len(), 1);
        // Who a message reached: the first time of each step stays.
        let (chat, sent, bia) = (Jid::new(ALICE), MessageId::new("m1"), Jid::new("5511988880002@s.whatsapp.net"));
        let at = Timestamp::from_secs;
        let ids = [sent.clone()];
        archive.note_receipts(&chat, &ids, &bia, DeliveryStatus::Delivered, at(50)).unwrap();
        archive.note_receipts(&chat, &ids, &bia, DeliveryStatus::Read, at(60)).unwrap();
        archive.note_receipts(&chat, &ids, &bia, DeliveryStatus::Read, at(70)).unwrap();
        archive.note_receipts(&chat, &ids, &chat, DeliveryStatus::Delivered, at(55)).unwrap();
        archive.note_receipts(&chat, &ids, &chat, DeliveryStatus::Sent, at(56)).unwrap();
        let reached = archive.receipts(&chat, &sent).unwrap();
        assert_eq!(reached.len(), 2);
        assert_eq!((reached[0].who.clone(), reached[0].delivered, reached[0].read), (bia, Some(at(50)), Some(at(60))));
        assert_eq!((reached[1].delivered, reached[1].read), (Some(at(55)), None));
        // What was looked at is remembered once, and forgotten with the status itself.
        archive.see_story(&MessageId::new("visto"), Timestamp::from_secs(20)).unwrap();
        archive.see_story(&MessageId::new("visto"), Timestamp::from_secs(20)).unwrap();
        archive.see_story(&MessageId::new("novo"), Timestamp::from_secs(200)).unwrap();
        assert_eq!(archive.stories_seen().unwrap().len(), 2);
        assert_eq!(archive.expire_stories(Timestamp::from_secs(100)).unwrap(), 2);
        assert_eq!(archive.stories_seen().unwrap(), vec![MessageId::new("novo")]);
        assert!(archive.stories(Timestamp::from_secs(0)).unwrap().is_empty());
        assert_eq!(archive.page(&Jid::new(ALICE), None, 10).unwrap().messages.len(), 1);
    }

    #[test]
    fn a_message_is_answered_with_one_emoji_a_person() {
        let (_dir, archive) = open_temp();
        archive.ingest(Origin::Live, &[text(GROUP, "m", 5, false, "quem vem?")]).unwrap();
        let react = |by: &str, by_me: bool, emoji: Option<&str>| MessageChange {
            chat: Jid::new(GROUP),
            id: MessageId::new("m"),
            by: Jid::new(by),
            by_me,
            change: Change::Reacted(emoji.map(str::to_owned)),
        };
        assert!(archive.apply_change(&react(ALICE, false, Some("👍"))).unwrap());
        assert!(!archive.apply_change(&react(ALICE, false, Some("👍"))).unwrap(), "nothing new");
        assert!(archive.apply_change(&react(BOB, false, Some("👍"))).unwrap());
        assert!(archive.apply_change(&react(BOB, true, Some("❤️"))).unwrap());
        let seen = |archive: &Archive| archive.page(&Jid::new(GROUP), None, 10).unwrap().messages[0].reactions.clone();
        assert_eq!(
            seen(&archive),
            [
                Reaction { emoji: "👍".into(), count: 2, mine: false },
                Reaction { emoji: "❤️".into(), count: 1, mine: true }
            ]
        );
        // A person changes their mind, and takes it back.
        assert!(archive.apply_change(&react(ALICE, false, Some("😂"))).unwrap());
        assert!(archive.apply_change(&react(BOB, true, None)).unwrap());
        assert!(!archive.apply_change(&react(BOB, true, None)).unwrap());
        let now = seen(&archive);
        assert_eq!(now.len(), 2);
        assert!(now.iter().all(|reaction| reaction.count == 1 && !reaction.mine));
        let one = archive.message(&Jid::new(GROUP), &MessageId::new("m")).unwrap().unwrap();
        assert_eq!(one.reactions.len(), 2);
        // A reaction to a message that is not here changes nothing.
        let mut lost = react(ALICE, false, Some("👍"));
        lost.id = MessageId::new("nope");
        assert!(!archive.apply_change(&lost).unwrap());
    }

    #[test]
    fn the_attachments_of_a_chat_are_listed_by_kind_and_a_chat_is_deleted_with_all_it_holds() {
        let (dir, archive) = open_temp();
        let (alice, bob) = (Jid::new(ALICE), Jid::new(BOB));
        let mut batch = vec![text(ALICE, "t1", 10, false, "achado na busca"), text(BOB, "b1", 11, false, "fica")];
        for (index, kind) in
            [MessageKind::Image, MessageKind::Video, MessageKind::Voice, MessageKind::Document].into_iter().enumerate()
        {
            let mut message = outgoing_photo(ALICE, &format!("m{index}"), 20 + index as i64, None);
            message.kind = kind;
            message.status = DeliveryStatus::Sent;
            batch.push(message);
        }
        archive.ingest(Origin::Live, &batch).unwrap();
        let waiting = dir.path().join("espera.jpg");
        std::fs::write(&waiting, b"x").unwrap();
        archive.queue_media(&outgoing_photo(ALICE, "w", 40, None), &waiting).unwrap();

        let ids = |shelf| -> Vec<String> {
            let page = archive.media_of(&alice, shelf, None, 10).unwrap();
            page.messages.iter().map(|stored| stored.message.id.as_str().to_owned()).collect()
        };
        assert_eq!(ids(MediaShelf::Pictures), ["w", "m1", "m0"], "newest first");
        assert_eq!(ids(MediaShelf::Sounds), ["m2"]);
        assert_eq!(ids(MediaShelf::Documents), ["m3"]);
        // From one picture to the next, the way the chat is read, skipping what is not one.
        let beside = |id: &str, newer| {
            archive
                .picture_beside(&alice, &MessageId::from(id), newer)
                .unwrap()
                .map(|(found, place, total)| (found.message.id.as_str().to_owned(), place, total))
        };
        assert_eq!(beside("m0", true), Some(("m1".to_owned(), 2, 3)));
        assert_eq!(beside("m1", true), Some(("w".to_owned(), 3, 3)));
        assert_eq!(beside("w", true), None, "nothing after the newest");
        assert_eq!(beside("w", false), Some(("m1".to_owned(), 2, 3)));
        assert_eq!(beside("m0", false), None, "nothing before the oldest");
        assert_eq!(beside("m2", false).map(|found| found.0), Some("m1".to_owned()), "from a sound, the picture before");
        assert_eq!(beside("nope", true), None);
        assert_eq!(archive.picture_place(&alice, &MessageId::from("m1")).unwrap(), (2, 3));
        let first = archive.media_of(&alice, MediaShelf::Pictures, None, 2).unwrap();
        let rest = archive.media_of(&alice, MediaShelf::Pictures, first.older, 2).unwrap();
        assert_eq!((first.messages.len(), rest.messages.len(), rest.older), (2, 1, None));

        let gone = archive.delete_chat(&alice).unwrap().unwrap();
        assert_eq!((gone.messages, gone.with_files.len()), (6, 5));
        assert_eq!(gone.outbox, [waiting]);
        assert!(archive.chat(&alice).unwrap().is_none());
        assert!(archive.page(&alice, None, 10).unwrap().messages.is_empty());
        assert!(archive.search("achado", None, 10).unwrap().is_empty(), "the search forgets it too");
        assert!(archive.pending_media(10).unwrap().is_empty());
        assert_eq!(archive.delete_chat(&alice).unwrap(), None);
        // The others are as they were.
        assert_eq!(archive.page(&bob, None, 10).unwrap().messages.len(), 1);
    }

    #[test]
    fn a_chat_is_made_for_a_number_and_a_person_is_looked_up() {
        let (_dir, archive) = open_temp();
        let jid = Jid::new(ALICE);
        assert!(archive.ensure_chat(&jid, Timestamp::from_secs(50)).unwrap());
        assert!(!archive.ensure_chat(&jid, Timestamp::from_secs(60)).unwrap());
        assert_eq!(archive.chats(ChatFilter::default(), 10).unwrap()[0].jid, jid);
        assert!(archive.contact(&jid).unwrap().is_none());
        assert_eq!(archive.media_counts(&jid).unwrap(), MediaCounts::default());
        // Pinned here only: the phone's own pin is another matter, and is told apart.
        assert!(!archive.pin_here(&jid, true).unwrap());
        assert!(archive.chat(&jid).unwrap().unwrap().pinned);
        let mut meta = ChatMeta::new(jid.clone());
        meta.pinned = Some(true);
        archive.upsert_chats(&[meta]).unwrap();
        assert!(archive.pin_here(&jid, false).unwrap());
        assert!(archive.chat(&jid).unwrap().unwrap().pinned, "the phone still pins it");
        let hidden = "79595088924837@lid";
        archive
            .learn_contacts(&[
                named(hidden, None, Some("carlinha"), Some("5511955556666")),
                named("5511955556666@s.whatsapp.net", Some("Carla"), None, None),
            ])
            .unwrap();
        let known = archive.contact(&Jid::new(hidden)).unwrap().unwrap();
        assert_eq!(
            (known.name.as_deref(), known.push_name.as_deref(), known.phone.as_deref()),
            (Some("Carla"), Some("carlinha"), Some("5511955556666"))
        );
    }

    #[test]
    fn the_two_chats_of_one_person_become_one_when_the_number_is_known() {
        let (dir, archive) = open_temp();
        let hidden = Jid::from("79595088924837@lid");
        let home = Jid::from("5511955556666@s.whatsapp.net");
        let from = |chat: &Jid, id: &str, secs: i64, from_me: bool, body: &str| {
            let mut message = text(chat.as_str(), id, secs, from_me, body);
            if !from_me {
                message.sender = hidden.clone();
                message.sender_name = Some("carlinha".into());
            }
            message
        };
        archive
            .ingest(Origin::Live, &[from(&home, "a", 10, true, "oi"), from(&home, "both", 20, true, "duas vezes")])
            .unwrap();
        archive
            .ingest(
                Origin::Live,
                &[from(&hidden, "both", 20, true, "duas vezes"), from(&hidden, "b", 30, false, "olá")],
            )
            .unwrap();
        let mut pin = ChatMeta::new(hidden.clone());
        pin.pinned = Some(true);
        archive.upsert_chats(&[pin]).unwrap();
        assert_eq!(archive.chats(ChatFilter::default(), 10).unwrap().len(), 2);

        archive.learn_contacts(&[named(hidden.as_str(), None, None, Some("5511955556666"))]).unwrap();
        let chats = archive.chats(ChatFilter::default(), 10).unwrap();
        assert_eq!(chats.len(), 1);
        let chat = &chats[0];
        assert_eq!(chat.jid, home);
        // Named by what the person calls themselves, though that was told under the other address.
        assert_eq!(chat.name.as_deref(), Some("carlinha"));
        assert_eq!((chat.unread, chat.pinned, chat.last_text.as_deref()), (1, true, Some("olá")));
        let page = archive.page(&home, None, 10).unwrap();
        let ids: Vec<&str> = page.messages.iter().map(|stored| stored.message.id.as_str()).collect();
        assert_eq!(ids, ["b", "both", "a"], "everything once, newest first");
        assert_eq!(archive.search("ola", None, 10).unwrap()[0].chat, home);
        assert_eq!(archive.homes().unwrap(), vec![(hidden.clone(), home.clone())]);

        // What an older version left apart is joined when the file is opened.
        archive.ingest(Origin::History, &[from(&hidden, "c", 40, false, "de novo")]).unwrap();
        let path = archive.path().to_path_buf();
        drop(archive);
        let archive = Archive::open(&path, &key()).unwrap();
        assert_eq!(archive.chats(ChatFilter::default(), 10).unwrap().len(), 1);
        assert_eq!(archive.page(&home, None, 10).unwrap().messages.len(), 4);
        drop(dir);
    }

    #[test]
    fn who_wrote_in_a_group_is_named_from_the_address_book_and_learnt_from_messages() {
        let (_dir, archive) = open_temp();
        let group = Jid::from("120363025246125486@g.us");
        let mut first = text(group.as_str(), "g1", 10, false, "bom dia");
        first.sender = Jid::from("5511911112222@s.whatsapp.net");
        first.sender_name = Some("ali".into());
        let mut mine = text(group.as_str(), "g2", 11, true, "bom dia!");
        mine.sender = Jid::from("5511999990001@s.whatsapp.net");
        archive.ingest(Origin::Live, &[first, mine]).unwrap();
        archive
            .upsert_chats(&[ChatMeta { name: Some("Obra da esquina".into()), ..ChatMeta::new(group.clone()) }])
            .unwrap();

        let names = |archive: &Archive| -> Vec<Option<String>> {
            let page = archive.page(&group, None, 10).unwrap();
            page.messages.into_iter().map(|stored| stored.message.sender_name).collect()
        };
        assert_eq!(names(&archive), vec![None, Some("ali".into())]);
        // The message taught the name the person uses; it was news to nobody afterwards.
        assert_eq!(
            archive.learn_contacts(&[named("5511911112222@s.whatsapp.net", None, Some("ali"), None)]).unwrap(),
            0
        );

        archive
            .learn_contacts(&[named("5511911112222@s.whatsapp.net", Some("Alice Contabilidade"), None, None)])
            .unwrap();
        assert_eq!(names(&archive), vec![None, Some("Alice Contabilidade".into())]);
        let one = archive.message(&group, &MessageId::new("g1")).unwrap().unwrap();
        assert_eq!(one.message.sender_name.as_deref(), Some("Alice Contabilidade"));
        // A group keeps its own name whatever is known about people.
        assert_eq!(archive.chat(&group).unwrap().unwrap().name.as_deref(), Some("Obra da esquina"));
    }

    #[test]
    fn a_picture_is_kept_with_when_it_was_looked_up_and_can_be_made_due_again() {
        let (_dir, archive) = open_temp();
        let alice = Jid::from("5511911112222@s.whatsapp.net");
        assert_eq!(archive.avatar(&alice).unwrap(), None);
        archive.set_avatar(&alice, Some(&[1, 2, 3]), Timestamp::from_millis(5_000)).unwrap();
        assert_eq!(archive.avatar(&alice).unwrap(), Some((Some(vec![1, 2, 3]), Timestamp::from_millis(5_000))));
        archive.stale_avatar(&alice).unwrap();
        assert_eq!(archive.avatar(&alice).unwrap(), Some((Some(vec![1, 2, 3]), Timestamp::from_millis(0))));
        // No picture is an answer worth keeping too: it is not asked again for a while.
        archive.set_avatar(&alice, None, Timestamp::from_millis(9_000)).unwrap();
        assert_eq!(archive.avatar(&alice).unwrap(), Some((None, Timestamp::from_millis(9_000))));
    }

    #[test]
    fn delivery_status_only_moves_forward() {
        let (_dir, archive) = open_temp();
        let (alice, id) = (Jid::new(ALICE), MessageId::new("M"));
        archive.ingest(Origin::Live, &[text(ALICE, "M", 10, true, "enviada")]).unwrap();
        let status = |archive: &Archive| archive.page(&alice, None, 1).unwrap().messages[0].message.status;

        assert!(archive.set_status(&alice, &id, DeliveryStatus::Sent).unwrap());
        assert!(archive.set_status(&alice, &id, DeliveryStatus::Read).unwrap());
        assert!(!archive.set_status(&alice, &id, DeliveryStatus::Delivered).unwrap());
        assert!(!archive.set_status(&alice, &id, DeliveryStatus::Failed).unwrap());
        assert_eq!(status(&archive), DeliveryStatus::Read);

        // Failed is only reachable from Pending, but a receipt can undo it.
        archive.ingest(Origin::Live, &[text(ALICE, "F", 11, true, "falhou")]).unwrap();
        let failed = MessageId::new("F");
        assert!(archive.set_status(&alice, &failed, DeliveryStatus::Failed).unwrap());
        assert!(archive.set_status(&alice, &failed, DeliveryStatus::Delivered).unwrap());

        // Incoming messages have no delivery status to track.
        archive.ingest(Origin::Live, &[text(ALICE, "I", 12, false, "recebida")]).unwrap();
        assert!(!archive.set_status(&alice, &MessageId::new("I"), DeliveryStatus::Read).unwrap());
    }

    #[test]
    fn history_pages_cover_everything_exactly_once() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        // Pairs of messages share a timestamp, to exercise the tie-break.
        let batch: Vec<_> = (0..250).map(|i| text(ALICE, &format!("M{i}"), i / 2, false, "x")).collect();
        archive.ingest(Origin::History, &batch).unwrap();

        let mut seen = Vec::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            let page = archive.page(&alice, cursor, 100).unwrap();
            pages += 1;
            seen.extend(page.messages.iter().map(|m| (m.message.timestamp, m.seq)));
            match page.older {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(pages, 3);
        assert_eq!(seen.len(), 250);
        assert!(seen.windows(2).all(|w| w[0] > w[1]), "not strictly newest-first");
    }

    #[test]
    fn a_page_that_fits_exactly_has_no_older_cursor() {
        let (_dir, archive) = open_temp();
        let batch: Vec<_> = (0..10).map(|i| text(ALICE, &format!("M{i}"), i, false, "x")).collect();
        archive.ingest(Origin::History, &batch).unwrap();

        let page = archive.page(&Jid::new(ALICE), None, 10).unwrap();
        assert_eq!(page.messages.len(), 10);
        assert_eq!(page.older, None);
        assert!(archive.page(&Jid::new(BOB), None, 10).unwrap().messages.is_empty());
    }

    #[test]
    fn history_paging_uses_the_chat_index() {
        let (_dir, archive) = open_temp();
        let conn = archive.read();
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {PAGE}")).unwrap();
        let plan: Vec<String> = stmt
            .query_map(named_params! { ":chat": ALICE, ":ts": 1_i64, ":seq": 1_i64, ":limit": 10_i64 }, |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let plan = plan.join(" | ");
        assert!(plan.contains("USING INDEX message_by_chat"), "{plan}");
        assert!(!plan.contains("TEMP B-TREE"), "needs a sort: {plan}");
    }

    #[test]
    fn search_ignores_accents_case_and_matches_prefixes() {
        let (_dir, archive) = open_temp();
        archive
            .ingest(
                Origin::History,
                &[
                    text(ALICE, "1", 10, false, "Reunião amanhã às 10h"),
                    text(BOB, "2", 20, true, "AÇÃO urgente no contrato"),
                    text(BOB, "3", 30, false, "nada a ver"),
                ],
            )
            .unwrap();

        let hits = archive.search("acao", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].chat, Jid::new(BOB));
        assert!(hits[0].from_me);
        assert!(hits[0].snippet.contains("[AÇÃO]"), "{}", hits[0].snippet);

        assert_eq!(archive.search("reuni", None, 10).unwrap().len(), 1, "prefix");
        assert_eq!(archive.search("reuniao AMANHA", None, 10).unwrap().len(), 1, "two words");
        assert_eq!(archive.search("reuniao contrato", None, 10).unwrap().len(), 0, "AND, not OR");
        assert_eq!(archive.search("acao", Some(&Jid::new(ALICE)), 10).unwrap().len(), 0, "scoped");
    }

    #[test]
    fn search_returns_newest_first_and_survives_hostile_input() {
        let (_dir, archive) = open_temp();
        let batch: Vec<_> = (0..5).map(|i| text(ALICE, &format!("M{i}"), i, false, "proposta comercial")).collect();
        archive.ingest(Origin::History, &batch).unwrap();

        let hits = archive.search("proposta", None, 10).unwrap();
        assert_eq!(hits.len(), 5);
        assert!(hits.windows(2).all(|w| w[0].timestamp > w[1].timestamp));
        assert_eq!(archive.search("proposta", None, 2).unwrap().len(), 2);

        for hostile in [
            "",
            "   ",
            "OR",
            "\"",
            "\"unterminated",
            "a AND",
            "NEAR(",
            "col:x",
            "*",
            "(",
            ")",
            "-",
            "^x",
            "{a b}",
            "a\0b",
        ] {
            archive.search(hostile, None, 10).unwrap_or_else(|e| panic!("{hostile:?} failed: {e}"));
        }
    }

    #[test]
    fn a_body_with_control_characters_is_stored_whole_and_indexed() {
        let (_dir, archive) = open_temp();
        let odd = "antes\0depois\u{7}fim";
        archive.ingest(Origin::Live, &[text(ALICE, "1", 10, false, odd)]).unwrap();

        let page = archive.page(&Jid::new(ALICE), None, 10).unwrap();
        assert_eq!(page.messages[0].message.text.as_deref(), Some(odd));
        assert_eq!(archive.search("antes", None, 10).unwrap().len(), 1);
        assert_eq!(archive.search("depois", None, 10).unwrap().len(), 1);
    }

    #[test]
    fn the_search_index_follows_edits_and_deletes() {
        let (_dir, archive) = open_temp();
        archive.ingest(Origin::Live, &[text(ALICE, "1", 10, false, "banana prata")]).unwrap();

        {
            let conn = archive.write();
            conn.execute("UPDATE message SET body = 'maçã verde' WHERE id = '1'", []).unwrap();
        }
        assert!(archive.search("banana", None, 10).unwrap().is_empty());
        assert_eq!(archive.search("maca", None, 10).unwrap().len(), 1);

        {
            let conn = archive.write();
            conn.execute("DELETE FROM message WHERE id = '1'", []).unwrap();
        }
        assert!(archive.search("maca", None, 10).unwrap().is_empty());
    }

    #[test]
    fn what_is_said_in_a_sound_is_kept_read_back_and_searched() {
        let (_dir, archive) = open_temp();
        let mut voice = text(ALICE, "V1", 10, false, "");
        voice.kind = MessageKind::Voice;
        voice.text = None;
        voice.raw = Some(vec![7]);
        voice.media =
            Some(MediaInfo { mime: "audio/ogg; codecs=opus".to_owned(), duration_ms: 9_000, ..MediaInfo::default() });
        archive.ingest(Origin::Live, &[voice, text(ALICE, "T1", 11, false, "oi")]).unwrap();
        let (chat, id) = (Jid::new(ALICE), MessageId::new("V1"));

        // Only a sound this archive has gets one, and no words are no transcript.
        assert_eq!(archive.set_transcript(&chat, &MessageId::new("T1"), "pt-BR", "oi").unwrap(), None);
        assert_eq!(archive.set_transcript(&chat, &MessageId::new("nope"), "pt-BR", "oi").unwrap(), None);
        assert_eq!(archive.set_transcript(&chat, &id, "pt-BR", "  ").unwrap(), None);

        let words = "A reunião ficou para sexta-feira.";
        let seq = archive.set_transcript(&chat, &id, "pt-BR", &format!(" {words}\n")).unwrap();
        assert!(seq.is_some());
        let page = archive.page(&chat, None, 10).unwrap();
        let said: Vec<_> = page.messages.iter().map(|stored| stored.transcript.as_deref()).collect();
        assert_eq!(said, [None, Some(words)]);
        let stored = archive.message(&chat, &id).unwrap().unwrap();
        assert_eq!(stored.transcript.as_deref(), Some(words));
        assert_eq!(stored.message.raw, Some(vec![7]), "the record is still read from its own column");
        assert!(!format!("{stored:?}").contains("sexta"), "the words stay out of the logs");

        // The words are found as the text of a message is, in the chat they were said in.
        let hits = archive.search("reuniao", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(Some(hits[0].seq), seq);
        assert!(hits[0].snippet.contains("[reunião]"), "{}", hits[0].snippet);
        assert!(archive.search("reuniao", Some(&Jid::new(BOB)), 10).unwrap().is_empty());

        // Written down again, the new words take the place of the old ones, in the search too.
        archive.set_transcript(&chat, &id, "en-US", "The meeting moved to Friday.").unwrap();
        assert!(archive.search("reuniao", None, 10).unwrap().is_empty());
        assert_eq!(archive.search("meeting", Some(&chat), 10).unwrap().len(), 1);

        // Taken back by who sent it: nothing of what was said is left.
        let taken = MessageChange {
            chat: chat.clone(),
            id: id.clone(),
            by: chat.clone(),
            by_me: false,
            change: Change::Revoked,
        };
        assert!(archive.apply_change(&taken).unwrap());
        assert!(archive.search("meeting", None, 10).unwrap().is_empty());
        assert_eq!(archive.message(&chat, &id).unwrap().unwrap().transcript, None);
        assert_eq!(archive.set_transcript(&chat, &id, "en-US", "again").unwrap(), None);
    }

    #[test]
    fn the_words_of_a_sound_go_with_its_chat_when_it_is_deleted() {
        let (_dir, archive) = open_temp();
        let mut voice = text(ALICE, "V1", 10, false, "");
        voice.kind = MessageKind::Voice;
        voice.text = None;
        voice.media = Some(MediaInfo { mime: "audio/ogg; codecs=opus".to_owned(), ..MediaInfo::default() });
        archive.ingest(Origin::Live, &[voice]).unwrap();
        let chat = Jid::new(ALICE);
        archive.set_transcript(&chat, &MessageId::new("V1"), "pt-BR", "o contrato chegou").unwrap();
        assert_eq!(archive.search("contrato", None, 10).unwrap().len(), 1);
        archive.delete_chat(&chat).unwrap();
        assert!(archive.search("contrato", None, 10).unwrap().is_empty());
        let left: i64 = archive.read().query_row("SELECT count(*) FROM transcript", [], |row| row.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn messages_that_could_not_be_shown_are_read_again_once_they_can() {
        let (_dir, archive) = open_temp();
        let mut older = text(ALICE, "A", 10, false, "x");
        older.kind = MessageKind::Unsupported;
        older.text = None;
        older.raw = Some(vec![1]);
        let mut newest = older.clone();
        newest.id = MessageId::new("B");
        newest.timestamp = Timestamp::from_secs(20);
        newest.raw = Some(vec![2]);
        let mut unknown = older.clone();
        unknown.id = MessageId::new("C");
        unknown.timestamp = Timestamp::from_secs(15);
        unknown.raw = Some(vec![3]);
        archive.ingest(Origin::Live, &[older, unknown, newest]).unwrap();

        let reads = |raw: &[u8]| match raw {
            [1] => Some("Recebemos seu pedido".to_owned()),
            [2] => Some("Seu pedido foi enviado".to_owned()),
            _ => None,
        };
        assert_eq!(archive.fill_unsupported(reads).unwrap(), 2, "what still cannot be read stays as it was");
        assert_eq!(archive.fill_unsupported(reads).unwrap(), 0, "and the rest is read once");

        let alice = Jid::new(ALICE);
        let page = archive.page(&alice, None, 10).unwrap();
        let shown: Vec<_> =
            page.messages.iter().map(|m| (m.message.id.as_str(), m.message.kind, m.message.text.as_deref())).collect();
        assert!(shown.contains(&("A", MessageKind::Text, Some("Recebemos seu pedido"))));
        assert!(shown.contains(&("C", MessageKind::Unsupported, None)));
        let chat = archive.chat(&alice).unwrap().unwrap();
        assert_eq!((chat.last_kind, chat.last_text.as_deref()), (MessageKind::Text, Some("Seu pedido foi enviado")));
        assert_eq!(archive.search("enviado", None, 10).unwrap().len(), 1, "and search finds it");
    }

    #[test]
    fn what_was_kept_as_a_message_and_is_not_one_is_taken_out() {
        let (_dir, archive) = open_temp();
        let words = text(ALICE, "A", 10, false, "oi");
        let mut unknown = text(ALICE, "B", 20, false, "x");
        (unknown.kind, unknown.text, unknown.raw) = (MessageKind::Unsupported, None, Some(vec![1]));
        let mut nothing = unknown.clone();
        (nothing.id, nothing.timestamp, nothing.raw) = (MessageId::new("C"), Timestamp::from_secs(30), Some(vec![2]));
        archive.ingest(Origin::Live, &[words, unknown, nothing]).unwrap();

        assert_eq!(archive.drop_unsupported(|raw| raw == [2]).unwrap(), 1);
        assert_eq!(archive.drop_unsupported(|raw| raw == [2]).unwrap(), 0);
        let alice = Jid::new(ALICE);
        let page = archive.page(&alice, None, 10).unwrap();
        let left: Vec<_> = page.messages.iter().map(|stored| stored.message.id.as_str()).collect();
        assert_eq!(left, ["B", "A"], "what cannot be shown yet stays");
        assert_eq!(archive.chat(&alice).unwrap().unwrap().last_timestamp, Timestamp::from_secs(20));
    }

    #[test]
    fn the_original_protobuf_is_kept_apart_and_loaded_on_request() {
        let (_dir, archive) = open_temp();
        let mut photo = text(ALICE, "P", 10, false, "legenda");
        photo.kind = MessageKind::Image;
        photo.raw = Some(vec![1, 2, 3, 4]);
        photo.forwarded = true;
        archive.ingest(Origin::Live, &[photo]).unwrap();

        let alice = Jid::new(ALICE);
        let page = archive.page(&alice, None, 10).unwrap();
        assert_eq!(page.messages[0].message.raw, None, "pages stay lean");
        assert!(page.messages[0].message.forwarded, "a page says it was sent on");
        // What was kept before that was told is told once, from the record kept with it.
        archive.write().execute("UPDATE message SET forwarded = NULL", []).unwrap();
        assert!(!archive.page(&alice, None, 10).unwrap().messages[0].message.forwarded);
        assert_eq!(archive.fill_forwarded(|raw| raw == [1, 2, 3, 4]).unwrap(), 1);
        assert!(archive.page(&alice, None, 10).unwrap().messages[0].message.forwarded);
        assert_eq!(archive.fill_forwarded(|_| false).unwrap(), 0, "and never again");

        let full = archive.message(&alice, &MessageId::new("P")).unwrap().unwrap();
        assert_eq!(full.message.raw.as_deref(), Some(&[1, 2, 3, 4][..]));
        assert_eq!(full.message.kind, MessageKind::Image);
        assert!(archive.message(&alice, &MessageId::new("nope")).unwrap().is_none());
    }

    #[test]
    fn unread_totals_skip_muted_and_archived_chats() {
        let (_dir, archive) = open_temp();
        archive
            .ingest(
                Origin::Live,
                &[
                    text(ALICE, "1", 1, false, "a"),
                    text(ALICE, "2", 2, false, "b"),
                    text(BOB, "3", 3, false, "c"),
                    text(GROUP, "4", 4, false, "d"),
                ],
            )
            .unwrap();
        let now = Timestamp::now();
        assert_eq!(archive.unread(now).unwrap(), Unread { chats: 3, messages: 4 });

        let mut mute = ChatMeta::new(Jid::new(BOB));
        mute.muted_until = Some(Some(Timestamp::MAX));
        let mut archive_it = ChatMeta::new(Jid::new(GROUP));
        archive_it.archived = Some(true);
        archive.upsert_chats(&[mute, archive_it]).unwrap();
        assert_eq!(archive.unread(now).unwrap(), Unread { chats: 1, messages: 2 });

        // A mute that already ended no longer hides the chat.
        let mut expired = ChatMeta::new(Jid::new(BOB));
        expired.muted_until = Some(Some(Timestamp::from_secs(1)));
        archive.upsert_chats(&[expired]).unwrap();
        assert_eq!(archive.unread(now).unwrap(), Unread { chats: 2, messages: 3 });
    }

    fn page(picture: Option<Vec<u8>>) -> LinkPreview {
        LinkPreview {
            url: "https://exemplo.com.br/pao".into(),
            title: "Pão caseiro".into(),
            description: Some("Receita de pão, passo a passo.".into()),
            thumbnail: picture,
            size: Some((320, 168)),
        }
    }

    #[test]
    fn the_page_of_an_address_is_kept_with_its_message_and_goes_out_with_it() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let picture = vec![0xff, 0xd8, 0xff, 1, 2, 3];
        let mut with = text(ALICE, "L1", 10, true, "veja https://exemplo.com.br/pao");
        with.extra = Some(Extra { link: Some(Box::new(page(Some(picture.clone())))), ..Extra::default() });
        let mut without = text(ALICE, "L2", 20, true, "https://exemplo.com.br/pao");
        without.extra = Some(Extra { bare_link: true, ..Extra::default() });
        let mut came = text(ALICE, "L3", 30, false, "https://exemplo.com.br/pao");
        came.extra = Some(Extra { link: Some(Box::new(page(None))), ..Extra::default() });
        archive.ingest(Origin::Live, &[with, without, came, text(ALICE, "L4", 40, true, "sem endereço")]).unwrap();

        // In a page of history, and looked up alone.
        let rows = archive.page(&alice, None, 10).unwrap().messages;
        let link_of = |id: &str| {
            let row = rows.iter().find(|row| row.message.id.as_str() == id).unwrap();
            row.message.extra.clone().and_then(|extra| extra.link).map(|link| *link)
        };
        assert_eq!(link_of("L1"), Some(page(Some(picture.clone()))));
        assert_eq!(link_of("L3"), Some(page(None)));
        assert_eq!(link_of("L4"), None);
        let alone = archive.message(&alice, &MessageId::new("L1")).unwrap().unwrap().message.extra.unwrap();
        assert_eq!(alone.link.as_deref(), Some(&page(Some(picture.clone()))));

        // In the outbox: what goes with each text.
        let outbox = archive.pending_outgoing(10).unwrap();
        let waiting: Vec<_> =
            outbox.iter().map(|text| (text.id.as_str(), text.link.is_some(), text.bare_link)).collect();
        assert_eq!(waiting, [("L1", true, false), ("L2", false, true), ("L4", false, false)]);
        assert_eq!(outbox[0].link, Some(page(Some(picture.clone()))));

        // The picture a service sends later fills a page that has none, once.
        let id = MessageId::new("L3");
        assert!(archive.set_link_picture(&alice, &id, &[9, 9]).unwrap());
        assert!(!archive.set_link_picture(&alice, &id, &[7]).unwrap(), "the one it has stays");
        let now = archive.message(&alice, &id).unwrap().unwrap().message.extra.unwrap().link.unwrap();
        assert_eq!(*now, page(Some(vec![9, 9])));
        assert!(!archive.set_link_picture(&alice, &MessageId::new("L4"), &[9]).unwrap(), "no page, no picture");
        assert!(!archive.set_link_picture(&alice, &MessageId::new("NOPE"), &[9]).unwrap());
        let huge = vec![1; LinkPreview::PICTURE_BYTES + 1];
        assert!(!archive.set_link_picture(&alice, &MessageId::new("L2"), &huge).unwrap());
    }

    #[test]
    fn the_page_follows_the_words_when_they_change() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let id = MessageId::new("L1");
        let mut sent = text(ALICE, "L1", 10, true, "veja https://exemplo.com.br/pao");
        sent.status = DeliveryStatus::Sent;
        sent.extra = Some(Extra { link: Some(Box::new(page(Some(vec![1, 2])))), ..Extra::default() });
        archive.ingest(Origin::Live, &[sent]).unwrap();
        let link = |archive: &Archive| {
            archive.message(&alice, &id).unwrap().unwrap().message.extra.and_then(|extra| extra.link).map(|link| *link)
        };

        // The service tells the page again, without its picture: the one kept stays.
        let again = Change::Rewritten {
            text: Some("veja https://exemplo.com.br/pao".into()),
            extra: Some(Extra { link: Some(Box::new(page(None))), ..Extra::default() }),
            edited: false,
        };
        archive.apply_change(&change(ALICE, "L1", ALICE, true, again)).unwrap();
        assert_eq!(link(&archive), Some(page(Some(vec![1, 2]))));

        // Other words around the same address: the page stays. Without the address: it goes.
        let edit = |words: &str| change(ALICE, "L1", ALICE, true, Change::Edited(words.to_owned()));
        assert!(archive.apply_change(&edit("olhem https://exemplo.com.br/pao que bom")).unwrap());
        assert_eq!(link(&archive), Some(page(Some(vec![1, 2]))));
        assert!(archive.apply_change(&edit("deixa para lá")).unwrap());
        assert_eq!(link(&archive), None);
    }

    #[test]
    fn the_outbox_is_the_pending_texts_oldest_first() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        archive
            .ingest(
                Origin::Live,
                &[
                    text(ALICE, "B", 20, true, "segunda"),
                    text(ALICE, "A", 10, true, "primeira"),
                    text(ALICE, "C", 30, true, "terceira"),
                    text(ALICE, "IN", 5, false, "recebida, não é saída"),
                ],
            )
            .unwrap();
        archive.set_status(&alice, &MessageId::new("C"), DeliveryStatus::Sent).unwrap();

        let outbox = archive.pending_outgoing(10).unwrap();
        let ids: Vec<_> = outbox.iter().map(|p| p.id.as_str().to_owned()).collect();
        assert_eq!(ids, ["A", "B"]);
        assert_eq!(outbox[0].text, "primeira");
        assert_eq!(outbox[0].timestamp, Timestamp::from_secs(10));
        assert_eq!(archive.pending_outgoing(1).unwrap().len(), 1);

        archive.set_status(&alice, &MessageId::new("A"), DeliveryStatus::Failed).unwrap();
        assert_eq!(archive.pending_outgoing(10).unwrap().len(), 1, "failed texts leave the outbox");
    }

    #[test]
    fn the_outbox_query_uses_the_partial_index() {
        let (_dir, archive) = open_temp();
        let conn = archive.read();
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {PENDING}")).unwrap();
        let plan: Vec<String> = stmt
            .query_map(named_params! { ":limit": 10_i64 }, |row| row.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let plan = plan.join(" | ");
        assert!(plan.contains("message_pending"), "scans the whole table: {plan}");
    }

    #[test]
    fn a_chat_read_on_another_device_keeps_unread_only_what_came_later() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let unread = || archive.chat(&alice).unwrap().unwrap().unread;
        let read_until =
            |secs: i64| ChatMeta { read_until: Some(Timestamp::from_secs(secs)), ..ChatMeta::new(alice.clone()) };
        archive
            .ingest(
                Origin::Live,
                &[
                    text(ALICE, "A", 100, false, "oi"),
                    text(ALICE, "B", 110, false, "oi"),
                    text(ALICE, "C", 120, false, "oi"),
                ],
            )
            .unwrap();
        assert_eq!(unread(), 3);

        // Read on the phone between the second and the third.
        archive.upsert_chats(&[read_until(110)]).unwrap();
        assert_eq!(unread(), 1);
        // Old news of an earlier reading, told again, reads nothing more and forgets nothing.
        archive.upsert_chats(&[read_until(50)]).unwrap();
        assert_eq!(unread(), 1);
        archive.upsert_chats(&[read_until(130)]).unwrap();
        assert_eq!(unread(), 0);

        // A message from before the reading that only gets here now was read there.
        let late = archive
            .ingest(Origin::Offline, &[text(ALICE, "D", 125, false, "oi"), text(ALICE, "E", 140, false, "oi")])
            .unwrap();
        assert_eq!(
            (late.new_indices.as_slice(), late.read_elsewhere.as_slice(), late.unread_added),
            (&[0, 1][..], &[0][..], 1)
        );
        assert_eq!(unread(), 1);
    }

    #[test]
    fn the_news_that_a_chat_was_read_may_come_before_its_messages() {
        let (_dir, archive) = open_temp();
        let bob = Jid::new(BOB);
        // Nothing of the chat is here yet: it is how a time away ends.
        archive
            .upsert_chats(&[ChatMeta { read_until: Some(Timestamp::from_secs(200)), ..ChatMeta::new(bob.clone()) }])
            .unwrap();
        let outcome = archive
            .ingest(Origin::Offline, &[text(BOB, "A", 150, false, "oi"), text(BOB, "B", 200, false, "oi")])
            .unwrap();
        assert_eq!((outcome.unread_added, outcome.read_elsewhere.len()), (0, 2));
        assert_eq!(archive.chat(&bob).unwrap().unwrap().unread, 0);
        assert_eq!(archive.unread(Timestamp::from_secs(300)).unwrap(), Unread::default());

        archive.ingest(Origin::Live, &[text(BOB, "C", 201, false, "oi")]).unwrap();
        assert_eq!(archive.chat(&bob).unwrap().unwrap().unread, 1);
    }

    #[test]
    fn unread_targets_are_the_newest_incoming_messages() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        archive
            .ingest(
                Origin::Live,
                &[
                    // Ours arrives first, though it was written between the others.
                    text(ALICE, "2", 2, true, "minha"),
                    text(ALICE, "1", 1, false, "a"),
                    text(ALICE, "3", 3, false, "b"),
                    text(ALICE, "4", 4, false, "c"),
                ],
            )
            .unwrap();
        let targets = archive.unread_targets(&alice).unwrap();
        let ids: Vec<_> = targets.iter().map(|t| t.id.as_str().to_owned()).collect();
        assert_eq!(ids, ["4", "3", "1"]);
        // A receipt for a group message has to name its author.
        assert!(targets.iter().all(|t| t.sender.as_str() == ALICE));

        archive.mark_read(&alice).unwrap();
        assert!(archive.unread_targets(&alice).unwrap().is_empty());
        assert!(archive.unread_targets(&Jid::new(BOB)).unwrap().is_empty());
    }

    #[test]
    fn many_statuses_change_in_one_call() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let batch: Vec<_> = (0..5).map(|i| text(ALICE, &format!("M{i}"), i, true, "x")).collect();
        archive.ingest(Origin::Live, &batch).unwrap();

        let ids: Vec<_> = (0..4).map(|i| MessageId::new(format!("M{i}"))).collect();
        assert_eq!(archive.set_statuses(&alice, &ids, DeliveryStatus::Delivered).unwrap(), 4);
        assert_eq!(archive.set_statuses(&alice, &ids, DeliveryStatus::Delivered).unwrap(), 0, "already there");
        assert_eq!(archive.set_statuses(&alice, &[], DeliveryStatus::Read).unwrap(), 0);
    }

    #[test]
    fn meta_values_are_stored_and_replaced() {
        let (_dir, archive) = open_temp();
        assert_eq!(archive.meta("profile.phone").unwrap(), None);
        archive.set_meta("profile.phone", "5511999990001").unwrap();
        archive.set_meta("profile.phone", "5511999990002").unwrap();
        assert_eq!(archive.meta("profile.phone").unwrap().as_deref(), Some("5511999990002"));
    }

    #[test]
    fn a_big_batch_is_one_transaction() {
        let (_dir, archive) = open_temp();
        let batch: Vec<_> = (0..5_000)
            .map(|i| text(if i % 2 == 0 { ALICE } else { BOB }, &format!("M{i}"), i, false, "mensagem de teste"))
            .collect();
        let outcome = archive.ingest(Origin::History, &batch).unwrap();
        assert_eq!(outcome.new_indices.len(), 5_000);
        assert_eq!(outcome.chats.len(), 2);
        let stats = archive.stats().unwrap();
        assert_eq!((stats.messages, stats.chats), (5_000, 2));
    }

    // -- attachments ---------------------------------------------------------------

    fn outgoing_photo(chat: &str, id: &str, secs: i64, caption: Option<&str>) -> Message {
        Message {
            id: MessageId::new(id),
            chat: Jid::new(chat),
            sender: Jid::new(chat),
            sender_name: None,
            from_me: true,
            timestamp: Timestamp::from_secs(secs),
            kind: MessageKind::Image,
            text: caption.map(str::to_owned),
            status: DeliveryStatus::Pending,
            edited: false,
            forwarded: false,
            media: Some(MediaInfo {
                mime: "image/jpeg".into(),
                size: 120_000,
                width: 1200,
                height: 800,
                thumbnail: Some(vec![0xFF, 0xD8, 9, 9, 9, 0xFF, 0xD9]),
                ..MediaInfo::default()
            }),
            raw: None,
            quote: None,
            extra: None,
        }
    }

    #[test]
    fn an_attachment_keeps_its_facts_in_the_page_and_its_preview_apart() {
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let file = dir.path().join("outbox").join("a.jpg");
        archive.queue_media(&outgoing_photo(ALICE, "P1", 10, Some("o recibo")), &file).unwrap();

        let page = archive.page(&alice, None, 10).unwrap();
        let stored = &page.messages[0];
        assert_eq!(stored.message.kind, MessageKind::Image);
        assert_eq!(stored.message.text.as_deref(), Some("o recibo"), "the caption is the body, so search finds it");
        let media = stored.message.media.as_ref().expect("the facts come with the page");
        assert_eq!((media.mime.as_str(), media.width, media.height, media.size), ("image/jpeg", 1200, 800, 120_000));
        assert_eq!(media.thumbnail, None, "a page of history does not carry the preview pictures");

        assert_eq!(archive.thumbnail(stored.seq).unwrap(), Some(vec![0xFF, 0xD8, 9, 9, 9, 0xFF, 0xD9]));
        assert_eq!(archive.thumbnail(9_999).unwrap(), None);
        assert_eq!(archive.search("recibo", None, 10).unwrap().len(), 1);

        let found = archive.message(&alice, &MessageId::new("P1")).unwrap().unwrap();
        assert_eq!(found.message.media.unwrap().mime, "image/jpeg");

        // A plain text has no attachment and no media row.
        archive.ingest(Origin::Live, &[text(ALICE, "T1", 20, true, "oi")]).unwrap();
        let page = archive.page(&alice, None, 10).unwrap();
        assert_eq!(page.messages[0].message.media, None);
    }

    #[test]
    fn an_attachment_that_arrived_is_stored_without_an_outbox_file() {
        let (_dir, archive) = open_temp();
        let mut incoming = outgoing_photo(ALICE, "IN1", 10, None);
        incoming.from_me = false;
        incoming.status = DeliveryStatus::Delivered;
        incoming.raw = Some(vec![1, 2, 3]);
        archive.ingest(Origin::Live, &[incoming]).unwrap();

        assert!(archive.pending_media(10).unwrap().is_empty());
        assert!(archive.outbox_files().unwrap().is_empty());
        let page = archive.page(&Jid::new(ALICE), None, 10).unwrap();
        assert_eq!(page.messages[0].message.media.as_ref().unwrap().width, 1200);
        assert_eq!(page.messages[0].message.raw, None, "pages stay lean");
        let full = archive.message(&Jid::new(ALICE), &MessageId::new("IN1")).unwrap().unwrap();
        assert_eq!(full.message.raw.as_deref(), Some(&[1, 2, 3][..]));
    }

    #[test]
    fn what_is_seen_once_loses_its_keys_when_it_is_opened_and_is_opened_only_once() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let sealed = || Some(Extra { once: Some(Once::Sealed), ..Extra::default() });
        let mut incoming = outgoing_photo(ALICE, "V1", 10, None);
        incoming.from_me = false;
        incoming.status = DeliveryStatus::Delivered;
        incoming.raw = Some(vec![1, 2, 3]);
        incoming.extra = sealed();
        let mut usual = incoming.clone();
        usual.id = MessageId::new("V2");
        usual.extra = None;
        archive.ingest(Origin::Live, &[incoming.clone(), usual]).unwrap();
        let page = archive.page(&alice, None, 10).unwrap();
        let row = page.messages.iter().find(|row| row.message.id.as_str() == "V1").unwrap();
        assert!(row.message.can_open_once(), "the page says it can be opened");

        assert!(archive.open_once(&alice, &MessageId::new("V1")).unwrap());
        let opened = archive.message(&alice, &MessageId::new("V1")).unwrap().unwrap();
        assert_eq!(opened.message.once(), Some(Once::Opened));
        assert_eq!(opened.message.raw, None, "nothing is left to bring the file with");
        assert_eq!(archive.thumbnail(opened.seq).unwrap(), None);
        assert!(!opened.message.can_open_once());
        assert!(!archive.open_once(&alice, &MessageId::new("V1")).unwrap(), "only once");
        // Arriving again (a history sync has it too) does not seal it back.
        archive.ingest(Origin::History, &[incoming]).unwrap();
        assert_eq!(archive.message(&alice, &MessageId::new("V1")).unwrap().unwrap().message.raw, None);

        // A photo like any other, and one of ours, are left alone.
        assert!(!archive.open_once(&alice, &MessageId::new("V2")).unwrap());
        assert!(archive.message(&alice, &MessageId::new("V2")).unwrap().unwrap().message.raw.is_some());
        let mut ours = outgoing_photo(ALICE, "V3", 30, None);
        ours.extra = sealed();
        let file = PathBuf::from("/outbox/v3.jpg");
        archive.queue_media(&ours, &file).unwrap();
        assert!(!archive.open_once(&alice, &MessageId::new("V3")).unwrap());
        // It waits in the outbox as one to be seen once; the others do not.
        archive.queue_media(&outgoing_photo(ALICE, "V4", 40, None), &PathBuf::from("/outbox/v4.jpg")).unwrap();
        let waiting: Vec<_> =
            archive.pending_media(10).unwrap().into_iter().map(|p| (p.id.as_str().to_owned(), p.media.once)).collect();
        assert_eq!(waiting, [("V3".to_owned(), true), ("V4".to_owned(), false)]);
    }

    #[test]
    fn the_media_outbox_is_separate_from_the_text_outbox_and_empties_when_the_server_takes_it() {
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let one = dir.path().join("outbox").join("one.jpg");
        let two = dir.path().join("outbox").join("two.jpg");
        archive.queue_media(&outgoing_photo(ALICE, "P1", 10, Some("primeira")), &one).unwrap();
        archive.ingest(Origin::Live, &[text(ALICE, "T1", 15, true, "um texto")]).unwrap();
        archive.queue_media(&outgoing_photo(ALICE, "P2", 20, None), &two).unwrap();

        let texts = archive.pending_outgoing(10).unwrap();
        assert_eq!(texts.len(), 1, "an attachment is never sent as if it were a text");
        assert_eq!(texts[0].id.as_str(), "T1");

        let media = archive.pending_media(10).unwrap();
        let ids: Vec<_> = media.iter().map(|p| p.id.as_str().to_owned()).collect();
        assert_eq!(ids, ["P1", "P2"]);
        assert_eq!(media[0].media.path, one);
        assert_eq!(media[0].media.kind, MessageKind::Image);
        assert_eq!(media[0].media.caption.as_deref(), Some("primeira"));
        assert_eq!(media[1].media.caption, None);
        assert_eq!(media[0].media.info.thumbnail.as_deref(), Some(&[0xFF, 0xD8, 9, 9, 9, 0xFF, 0xD9][..]));
        assert_eq!(archive.outbox_files().unwrap().len(), 2);

        archive.set_status(&alice, &MessageId::new("P1"), DeliveryStatus::Sent).unwrap();
        assert_eq!(archive.finish_outbox(&alice, &MessageId::new("P1")).unwrap(), Some(one));
        assert_eq!(archive.finish_outbox(&alice, &MessageId::new("P1")).unwrap(), None, "only once");
        assert_eq!(archive.finish_outbox(&alice, &MessageId::new("T1")).unwrap(), None, "a text has no file");
        let left: Vec<_> = archive.pending_media(10).unwrap().iter().map(|p| p.id.as_str().to_owned()).collect();
        assert_eq!(left, ["P2"]);
        assert_eq!(archive.outbox_files().unwrap(), vec![two]);
    }

    #[test]
    fn a_failed_attachment_keeps_its_file_until_it_is_old_enough_to_let_go() {
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let old = dir.path().join("old.jpg");
        let recent = dir.path().join("recent.jpg");
        let pending = dir.path().join("pending.jpg");
        archive.queue_media(&outgoing_photo(ALICE, "OLD", 100, None), &old).unwrap();
        archive.queue_media(&outgoing_photo(ALICE, "NEW", 900, None), &recent).unwrap();
        archive.queue_media(&outgoing_photo(ALICE, "WAIT", 50, None), &pending).unwrap();
        archive.set_status(&alice, &MessageId::new("OLD"), DeliveryStatus::Failed).unwrap();
        archive.set_status(&alice, &MessageId::new("NEW"), DeliveryStatus::Failed).unwrap();

        let ids: Vec<_> = archive.pending_media(10).unwrap().iter().map(|p| p.id.as_str().to_owned()).collect();
        assert_eq!(ids, ["WAIT"], "a failed message is not sent again by itself");

        let expired = archive.expire_outbox(Timestamp::from_secs(500)).unwrap();
        assert_eq!(expired, vec![old], "only the failed one that is old enough; a pending one is never let go");
        let mut kept = archive.outbox_files().unwrap();
        kept.sort();
        assert_eq!(kept, vec![pending, recent]);
        assert!(archive.expire_outbox(Timestamp::from_secs(500)).unwrap().is_empty());
    }

    #[test]
    fn a_document_is_found_by_its_name_whoever_sent_it_and_whatever_was_written_with_it() {
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let mut sent = outgoing_photo(ALICE, "D1", 100, Some("segue o que combinamos"));
        sent.kind = MessageKind::Document;
        sent.media.as_mut().unwrap().file_name = Some("Orçamento-2027_final.xlsx".into());
        archive.queue_media(&sent, &dir.path().join("d1")).unwrap();
        let mut both = outgoing_photo(ALICE, "D2", 200, Some("o orçamento antigo"));
        both.kind = MessageKind::Document;
        both.media.as_mut().unwrap().file_name = Some("orcamento 2026.pdf".into());
        archive.queue_media(&both, &dir.path().join("d2")).unwrap();
        archive.ingest(Origin::Live, &[text(ALICE, "T", 300, false, "nada a ver")]).unwrap();

        let hits = archive.search("orcamento", None, 10).unwrap();
        assert_eq!(hits.len(), 2, "one by its name alone, one by text and name, counted once");
        assert_eq!(hits[0].snippet, "o [orçamento] antigo", "the newest first, by what was written");
        assert_eq!(hits[1].snippet, "[Orçamento]-2027_final.xlsx");
        assert_eq!(archive.search("xlsx", Some(&alice), 10).unwrap().len(), 1);
        assert_eq!(archive.search("2027", Some(&Jid::new(BOB)), 10).unwrap().len(), 0);

        // A message thrown away takes its name out of the index.
        archive.set_status(&alice, &MessageId::new("D1"), DeliveryStatus::Failed).unwrap();
        archive.discard_failed(&alice, &MessageId::new("D1")).unwrap();
        assert!(archive.search("xlsx", None, 10).unwrap().is_empty());
    }

    fn change(chat: &str, id: &str, by: &str, by_me: bool, change: Change) -> MessageChange {
        MessageChange { chat: Jid::new(chat), id: MessageId::new(id), by: Jid::new(by), by_me, change }
    }

    #[test]
    fn an_edit_replaces_the_text_everywhere_and_only_its_author_is_obeyed() {
        let (_dir, archive) = open_temp();
        let group = Jid::new(GROUP);
        let mut said = text(GROUP, "M1", 100, false, "a reunião é na terça");
        said.sender = Jid::new(ALICE);
        archive.ingest(Origin::Live, &[said]).unwrap();

        // Somebody else in the group cannot rewrite it, nor can this account.
        let forged = Change::Edited("a reunião foi cancelada".into());
        assert!(!archive.apply_change(&change(GROUP, "M1", BOB, false, forged.clone())).unwrap());
        assert!(!archive.apply_change(&change(GROUP, "M1", ALICE, true, forged)).unwrap());
        assert!(!archive.apply_change(&change(GROUP, "NOPE", ALICE, false, Change::Revoked)).unwrap());
        let stored = archive.message(&group, &MessageId::new("M1")).unwrap().unwrap();
        assert_eq!((stored.message.text.as_deref(), stored.message.edited), (Some("a reunião é na terça"), false));

        let fixed = Change::Edited("a reunião é na quarta".into());
        assert!(archive.apply_change(&change(GROUP, "M1", ALICE, false, fixed.clone())).unwrap());
        assert!(!archive.apply_change(&change(GROUP, "M1", ALICE, false, fixed)).unwrap(), "told twice, done once");
        let stored = archive.message(&group, &MessageId::new("M1")).unwrap().unwrap();
        assert_eq!((stored.message.text.as_deref(), stored.message.edited), (Some("a reunião é na quarta"), true));
        let page = archive.page(&group, None, 10).unwrap();
        assert!(page.messages[0].message.edited, "a page of history says so too");
        assert_eq!(archive.chat(&group).unwrap().unwrap().last_text.as_deref(), Some("a reunião é na quarta"));
        assert_eq!(archive.search("quarta", None, 10).unwrap().len(), 1);
        assert!(archive.search("terca", None, 10).unwrap().is_empty(), "the old words are not found any more");
    }

    #[test]
    fn a_sticker_gets_its_small_picture_once_its_file_was_brought() {
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let mut sticker = outgoing_photo(ALICE, "S1", 100, None);
        sticker.kind = MessageKind::Sticker;
        sticker.media.as_mut().unwrap().thumbnail = None;
        archive.queue_media(&sticker, &dir.path().join("s1")).unwrap();
        let id = MessageId::new("S1");
        let seq = archive.message(&alice, &id).unwrap().unwrap().seq;
        assert_eq!(archive.thumbnail(seq).unwrap(), None);

        assert_eq!(archive.set_thumbnail(&alice, &id, &[1, 2, 3]).unwrap(), Some(seq));
        assert_eq!(archive.thumbnail(seq).unwrap(), Some(vec![1, 2, 3]));
        // The one it has is kept, and a message that is not there gets none.
        assert_eq!(archive.set_thumbnail(&alice, &id, &[9]).unwrap(), None);
        assert_eq!(archive.thumbnail(seq).unwrap(), Some(vec![1, 2, 3]));
        assert_eq!(archive.set_thumbnail(&alice, &MessageId::new("NOPE"), &[9]).unwrap(), None);
        // A better one takes its place when that is what was asked.
        assert_eq!(archive.replace_thumbnail(&alice, &id, &[7, 7]).unwrap(), Some(seq));
        assert_eq!(archive.thumbnail(seq).unwrap(), Some(vec![7, 7]));
    }

    #[test]
    fn a_message_taken_back_leaves_only_a_mark() {
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let mut sent = outgoing_photo(ALICE, "D1", 100, Some("contrato assinado"));
        sent.kind = MessageKind::Document;
        sent.media.as_mut().unwrap().file_name = Some("contrato.pdf".into());
        archive.queue_media(&sent, &dir.path().join("d1")).unwrap();
        archive.set_status(&alice, &MessageId::new("D1"), DeliveryStatus::Sent).unwrap();
        let mut got = text(ALICE, "T1", 200, false, "mandei errado, desculpa");
        got.raw = Some(b"keys".to_vec());
        archive.ingest(Origin::Live, &[got]).unwrap();

        // Theirs, by them.
        assert!(!archive.apply_change(&change(ALICE, "T1", BOB, false, Change::Revoked)).unwrap());
        assert!(archive.apply_change(&change(ALICE, "T1", ALICE, false, Change::Revoked)).unwrap());
        let gone = archive.message(&alice, &MessageId::new("T1")).unwrap().unwrap();
        assert_eq!((gone.message.kind, gone.message.text, gone.message.raw), (MessageKind::Revoked, None, None));
        assert!(archive.search("desculpa", None, 10).unwrap().is_empty());
        let chat = archive.chat(&alice).unwrap().unwrap();
        assert_eq!((chat.last_kind, chat.last_text), (MessageKind::Revoked, None));
        // What was taken back stays taken back.
        assert!(!archive.apply_change(&change(ALICE, "T1", ALICE, false, Change::Edited("voltei".into()))).unwrap());

        // Ours, by us (from here or from the phone): the attachment goes with it.
        assert!(!archive.apply_change(&change(ALICE, "D1", ALICE, false, Change::Revoked)).unwrap());
        assert!(archive.apply_change(&change(ALICE, "D1", ALICE, true, Change::Revoked)).unwrap());
        let gone = archive.message(&alice, &MessageId::new("D1")).unwrap().unwrap();
        assert_eq!((gone.message.kind, gone.message.text, gone.message.media), (MessageKind::Revoked, None, None));
        assert_eq!(archive.thumbnail(gone.seq).unwrap(), None);
        assert!(archive.search("contrato", None, 10).unwrap().is_empty(), "neither its words nor its file name");
    }

    #[test]
    fn a_message_taken_out_of_this_account_leaves_nothing_whoever_wrote_it() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("a.db"), &key()).unwrap();
        let alice = Jid::new(ALICE);
        let mut got = text(ALICE, "T1", 100, false, "segredo dela");
        got.raw = Some(b"keys".to_vec());
        archive.ingest(Origin::Live, &[got, text(ALICE, "T2", 200, true, "resposta minha")]).unwrap();
        archive.ingest(Origin::Live, &[text(ALICE, "T3", 300, false, "por último")]).unwrap();

        // Only the account clears its own copy: nobody else can ask for it.
        assert!(!archive.apply_change(&change(ALICE, "T1", ALICE, false, Change::Removed)).unwrap());
        // Hers and ours go alike, without a mark; what is not there changes nothing.
        for id in ["T1", "T2"] {
            assert!(archive.apply_change(&change(ALICE, id, ALICE, true, Change::Removed)).unwrap());
            assert!(archive.message(&alice, &MessageId::new(id)).unwrap().is_none());
            assert!(!archive.apply_change(&change(ALICE, id, ALICE, true, Change::Removed)).unwrap());
        }
        assert!(archive.search("segredo", None, 10).unwrap().is_empty());
        assert!(archive.search("resposta", None, 10).unwrap().is_empty());
        // One taken back for everyone goes too, mark and all; the list shows what is left.
        assert!(archive.apply_change(&change(ALICE, "T3", ALICE, false, Change::Revoked)).unwrap());
        assert_eq!(archive.chat(&alice).unwrap().unwrap().last_kind, MessageKind::Revoked);
        assert!(archive.apply_change(&change(ALICE, "T3", ALICE, true, Change::Removed)).unwrap());
        assert!(archive.message(&alice, &MessageId::new("T3")).unwrap().is_none());
        assert_eq!(archive.chat(&alice).unwrap().unwrap().last_text, None);
    }

    #[test]
    fn a_failed_message_is_tried_again_at_the_end_of_its_chat_or_thrown_away_for_good() {
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let file = dir.path().join("photo.jpg");
        archive.ingest(Origin::Live, &[text(ALICE, "T1", 100, true, "primeira tentativa")]).unwrap();
        archive.queue_media(&outgoing_photo(ALICE, "P1", 200, Some("a foto")), &file).unwrap();
        archive.ingest(Origin::Live, &[text(ALICE, "IN", 300, false, "chegou depois")]).unwrap();
        let (t1, p1) = (MessageId::new("T1"), MessageId::new("P1"));

        // Only what failed can be tried again or thrown away.
        assert!(!archive.retry_failed(&alice, &p1, Timestamp::from_secs(400)).unwrap());
        assert_eq!(archive.discard_failed(&alice, &p1).unwrap(), None);
        assert!(!archive.retry_failed(&alice, &MessageId::new("IN"), Timestamp::from_secs(400)).unwrap());
        archive.set_status(&alice, &t1, DeliveryStatus::Failed).unwrap();
        archive.set_status(&alice, &p1, DeliveryStatus::Failed).unwrap();
        assert!(archive.pending_media(10).unwrap().is_empty());

        assert!(archive.retry_failed(&alice, &p1, Timestamp::from_secs(400)).unwrap());
        let waiting = archive.pending_media(10).unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].timestamp, Timestamp::from_secs(400), "it is as young as its last try");
        assert_eq!(waiting[0].media.path, file);
        let page = archive.page(&alice, None, 10).unwrap();
        assert_eq!(page.messages[0].message.id, p1, "and the newest of its chat");
        let chat = archive.chat(&alice).unwrap().unwrap();
        assert_eq!(chat.last_text.as_deref(), Some("a foto"));
        assert_eq!(chat.last_timestamp, Timestamp::from_secs(400));

        // The text goes away, and the search forgets it.
        assert_eq!(archive.discard_failed(&alice, &t1).unwrap(), Some(None));
        assert!(archive.message(&alice, &t1).unwrap().is_none());
        assert!(archive.search("tentativa", None, 10).unwrap().is_empty());

        // The photo fails again and is thrown away: its file is handed back, the list goes back a message.
        archive.set_status(&alice, &p1, DeliveryStatus::Failed).unwrap();
        assert_eq!(archive.discard_failed(&alice, &p1).unwrap(), Some(Some(file)));
        assert!(archive.outbox_files().unwrap().is_empty());
        let chat = archive.chat(&alice).unwrap().unwrap();
        assert_eq!(chat.last_text.as_deref(), Some("chegou depois"));
        assert!(!chat.last_from_me);

        // An attachment whose file was already let go cannot be tried again.
        let gone = dir.path().join("gone.jpg");
        archive.queue_media(&outgoing_photo(ALICE, "P2", 500, None), &gone).unwrap();
        archive.set_status(&alice, &MessageId::new("P2"), DeliveryStatus::Failed).unwrap();
        assert_eq!(archive.expire_outbox(Timestamp::from_secs(900)).unwrap(), vec![gone]);
        assert!(!archive.retry_failed(&alice, &MessageId::new("P2"), Timestamp::from_secs(950)).unwrap());
    }

    #[test]
    fn a_message_the_server_already_has_lets_go_of_its_file_whatever_its_age() {
        // A crash between "the server took it" and the cleanup leaves this behind.
        let (dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let sent = dir.path().join("sent.jpg");
        let read = dir.path().join("read.jpg");
        let pending = dir.path().join("pending.jpg");
        archive.queue_media(&outgoing_photo(ALICE, "SENT", 900, None), &sent).unwrap();
        archive.queue_media(&outgoing_photo(ALICE, "READ", 950, None), &read).unwrap();
        archive.queue_media(&outgoing_photo(ALICE, "WAIT", 990, None), &pending).unwrap();
        archive.set_status(&alice, &MessageId::new("SENT"), DeliveryStatus::Sent).unwrap();
        archive.set_status(&alice, &MessageId::new("READ"), DeliveryStatus::Sent).unwrap();
        archive.set_status(&alice, &MessageId::new("READ"), DeliveryStatus::Read).unwrap();

        let mut released = archive.expire_outbox(Timestamp::from_secs(10)).unwrap();
        released.sort();
        assert_eq!(released, vec![read, sent]);
        assert_eq!(archive.outbox_files().unwrap(), vec![pending], "the one still being sent keeps its file");
    }

    /// A photo that arrived: `pixels` wide, downloaded from the record `raw`.
    fn arrived_photo(id: &str, secs: i64, pixels: u32, raw: &[u8], sharper: bool) -> Message {
        let mut photo = outgoing_photo(ALICE, id, secs, Some("a placa"));
        photo.from_me = false;
        photo.status = DeliveryStatus::Delivered;
        photo.raw = Some(raw.to_vec());
        let info = photo.media.as_mut().unwrap();
        info.width = pixels;
        info.size = u64::from(pixels) * 1000;
        info.sharper = sharper;
        photo
    }

    fn photos_of(archive: &Archive) -> Vec<(String, u32, Option<Vec<u8>>)> {
        let alice = Jid::new(ALICE);
        let page = archive.page(&alice, None, 10).unwrap();
        page.messages
            .iter()
            .filter_map(|stored| {
                let id = stored.message.id.clone();
                let full = archive.message(&alice, &id).unwrap().unwrap().message;
                Some((id.as_str().to_owned(), full.media?.width, full.raw))
            })
            .collect()
    }

    #[test]
    fn the_sharp_copy_of_a_photo_takes_the_place_of_the_lighter_one() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        let first = archive.ingest(Origin::Live, &[arrived_photo("P1", 10, 100, &[1], false)]).unwrap();
        assert_eq!(first.unread_added, 1);

        let second = archive.ingest(Origin::Live, &[arrived_photo("P1", 11, 200, &[2], true)]).unwrap();
        assert!(second.new_indices.is_empty(), "no new message: nothing to alert about");
        assert_eq!(second.unread_added, 0);
        assert_eq!(archive.chat(&alice).unwrap().unwrap().unread, 1);
        assert_eq!(photos_of(&archive), [("P1".to_owned(), 200, Some(vec![2]))]);

        // The lighter copy told again (by the phone, of the past) does not come back.
        archive.ingest(Origin::History, &[arrived_photo("P1", 10, 100, &[1], false)]).unwrap();
        assert_eq!(photos_of(&archive), [("P1".to_owned(), 200, Some(vec![2]))]);

        // The sharp one first: it is the message, and the lighter one adds nothing.
        archive.ingest(Origin::History, &[arrived_photo("P2", 21, 200, &[4], true)]).unwrap();
        archive.ingest(Origin::History, &[arrived_photo("P2", 20, 100, &[3], false)]).unwrap();
        assert_eq!(photos_of(&archive)[0], ("P2".to_owned(), 200, Some(vec![4])));

        // A message taken back stays taken back.
        archive.ingest(Origin::Live, &[arrived_photo("P3", 30, 100, &[5], false)]).unwrap();
        let revoke = MessageChange {
            chat: alice.clone(),
            id: MessageId::new("P3"),
            by: alice.clone(),
            by_me: false,
            change: Change::Revoked,
        };
        archive.apply_change(&revoke).unwrap();
        archive.ingest(Origin::Live, &[arrived_photo("P3", 31, 200, &[6], true)]).unwrap();
        let gone = archive.message(&alice, &MessageId::new("P3")).unwrap().unwrap().message;
        assert_eq!((gone.kind, gone.media, gone.raw), (MessageKind::Revoked, None, None));
    }

    #[test]
    fn sharp_copies_kept_as_messages_of_their_own_are_joined_once() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        // As they were kept before: two messages for one photo, and a sharp copy alone.
        archive
            .ingest(
                Origin::Live,
                &[
                    arrived_photo("P1", 10, 100, b"-", false),
                    arrived_photo("P1HD", 10, 200, b"P1", false),
                    arrived_photo("P2HD", 20, 200, b"P2", false),
                    text(ALICE, "T", 30, false, "kkk"),
                ],
            )
            .unwrap();
        let first_of = |raw: &[u8]| (raw != b"-").then(|| String::from_utf8(raw.to_vec()).unwrap());

        assert_eq!(archive.join_sharper_copies(first_of).unwrap(), 1);
        assert_eq!(archive.stats().unwrap().messages, 3);
        assert_eq!(
            photos_of(&archive),
            [("P2".to_owned(), 200, Some(b"P2".to_vec())), ("P1".to_owned(), 200, Some(b"P1".to_vec()))],
            "each photo once, sharp, under the id of its first copy"
        );
        assert_eq!(archive.chat(&alice).unwrap().unwrap().last_text.as_deref(), Some("kkk"));

        // The first copy of the one that was alone, when it comes, is the message that is here.
        archive.ingest(Origin::History, &[arrived_photo("P2", 19, 100, b"-", false)]).unwrap();
        assert_eq!(archive.stats().unwrap().messages, 3);

        // Done once: afterwards the archive is not read through again.
        assert_eq!(archive.join_sharper_copies(|_| panic!("read again")).unwrap(), 0);
    }

    #[test]
    fn the_raw_record_of_a_message_we_sent_can_be_added_later() {
        let (_dir, archive) = open_temp();
        let alice = Jid::new(ALICE);
        archive.queue_media(&outgoing_photo(ALICE, "P1", 10, None), Path::new("/x/a.jpg")).unwrap();
        assert_eq!(archive.message(&alice, &MessageId::new("P1")).unwrap().unwrap().message.raw, None);

        assert!(archive.set_raw(&alice, &MessageId::new("P1"), &[7, 7, 7]).unwrap());
        assert!(archive.set_raw(&alice, &MessageId::new("P1"), &[8, 8]).unwrap(), "replaces");
        let full = archive.message(&alice, &MessageId::new("P1")).unwrap().unwrap();
        assert_eq!(full.message.raw.as_deref(), Some(&[8, 8][..]));
        assert!(!archive.set_raw(&alice, &MessageId::new("nobody"), &[1]).unwrap());
    }

    #[test]
    fn a_version_1_archive_is_upgraded_in_place_and_keeps_its_messages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.db");
        {
            let conn = connect(&path, &key(), Access::ReadWrite).unwrap();
            conn.execute_batch(schema::V1).unwrap();
            conn.execute_batch("PRAGMA user_version = 1;").unwrap();
            conn.execute(
                "INSERT INTO message (chat, id, sender, from_me, ts, kind, status, body)
                 VALUES (?1, 'OLD1', ?1, 0, 1000, 0, 2, 'mensagem de antes')",
                [ALICE],
            )
            .unwrap();
        }
        let archive = Archive::open(&path, &key()).unwrap();
        let page = archive.page(&Jid::new(ALICE), None, 10).unwrap();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].message.text.as_deref(), Some("mensagem de antes"));
        assert_eq!(page.messages[0].message.media, None);

        archive.queue_media(&outgoing_photo(ALICE, "P1", 2, None), Path::new("/x/a.jpg")).unwrap();
        assert_eq!(archive.pending_media(10).unwrap().len(), 1);
        let version: i64 = archive.read().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, schema::LATEST);
    }

    #[test]
    fn the_media_outbox_query_walks_only_the_few_pending_rows() {
        let (_dir, archive) = open_temp();
        let conn = archive.read();
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {PENDING_MEDIA}")).unwrap();
        let plan: Vec<String> = stmt
            .query_map(named_params! { ":limit": 10_i64 }, |row| row.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let plan = plan.join(" | ");
        // The planner starts from the partial index of pending messages and looks
        // each attachment up by its key: the same few rows as the text outbox.
        assert!(plan.contains("message_pending"), "scans the whole table: {plan}");
    }

    fn call(id: &str, at: i64, outcome: CallOutcome, seconds: u32) -> CallRecord {
        CallRecord {
            id: id.to_owned(),
            chat: Jid::new(ALICE),
            outgoing: false,
            video: false,
            group: false,
            at: Timestamp::from_secs(at),
            seconds,
            outcome,
        }
    }

    #[test]
    fn calls_are_kept_once_by_id_and_read_newest_first() {
        let (_dir, archive) = open_temp();
        archive
            .put_calls(&[call("A", 100, CallOutcome::Missed, 0), call("B", 200, CallOutcome::Answered, 30)])
            .unwrap();
        // The phone's history tells of A again, and of B with less time.
        archive.put_calls(&[call("A", 100, CallOutcome::Missed, 0), call("B", 201, CallOutcome::Failed, 12)]).unwrap();
        let kept = archive.calls(10).unwrap();
        assert_eq!(kept.iter().map(|call| call.id.as_str()).collect::<Vec<_>>(), ["B", "A"]);
        assert_eq!(
            (kept[0].outcome, kept[0].seconds, kept[0].at),
            (CallOutcome::Answered, 30, Timestamp::from_secs(200))
        );
        assert_eq!(archive.calls(1).unwrap().len(), 1);
        // A call without an id cannot be told from the others: it is not kept.
        archive.put_calls(&[call("", 300, CallOutcome::Missed, 0)]).unwrap();
        assert_eq!(archive.calls(10).unwrap().len(), 2);
    }
}
