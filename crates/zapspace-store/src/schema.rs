use rusqlite::Connection;

use crate::error::StoreError;

/// The schema version this build writes and understands.
pub(crate) const LATEST: i64 = 16;

/// "ZAPS", so a file can be told apart from other SQLite databases.
const APPLICATION_ID: i64 = 0x5A41_5053;

/// Version 1.
///
/// * `message.seq` is the rowid: stable, unique, and the join key of the search
///   index. Messages are unique per `(chat, id)`.
/// * The original protobuf lives in `message_raw`, apart from the message, so
///   the rows the UI pages through stay small and dense in the cache.
/// * The chat list is denormalised (last message, unread count) so showing it
///   never touches the message table.
/// * Search is an external-content FTS5 table kept in step by triggers. Only the
///   body is indexed; `remove_diacritics 2` makes "acao" find "ação".
pub(crate) const V1: &str = r#"
CREATE TABLE chat (
    jid          TEXT    NOT NULL PRIMARY KEY,
    name         TEXT,
    is_group     INTEGER NOT NULL DEFAULT 0,
    last_ts      INTEGER NOT NULL DEFAULT 0,
    last_kind    INTEGER NOT NULL DEFAULT 0,
    last_text    TEXT,
    last_from_me INTEGER NOT NULL DEFAULT 0,
    unread       INTEGER NOT NULL DEFAULT 0,
    pinned       INTEGER NOT NULL DEFAULT 0,
    archived     INTEGER NOT NULL DEFAULT 0,
    muted_until  INTEGER
) WITHOUT ROWID;

CREATE INDEX chat_list ON chat (archived, pinned DESC, last_ts DESC);

CREATE TABLE message (
    seq         INTEGER PRIMARY KEY,
    chat        TEXT    NOT NULL,
    id          TEXT    NOT NULL,
    sender      TEXT    NOT NULL,
    sender_name TEXT,
    from_me     INTEGER NOT NULL,
    ts          INTEGER NOT NULL,
    kind        INTEGER NOT NULL,
    status      INTEGER NOT NULL DEFAULT 0,
    body        TEXT,
    UNIQUE (chat, id)
);

CREATE INDEX message_by_chat ON message (chat, ts);

-- Texts waiting to be sent: the app's outbox. Only these few rows are indexed.
CREATE INDEX message_pending ON message (ts) WHERE from_me = 1 AND status = 0;

-- Small facts about the account (its profile), kept inside the encrypted file.
CREATE TABLE meta (
    key   TEXT NOT NULL PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE message_raw (
    seq  INTEGER PRIMARY KEY REFERENCES message (seq) ON DELETE CASCADE,
    data BLOB NOT NULL
);

CREATE VIRTUAL TABLE message_fts USING fts5 (
    body,
    content = 'message',
    content_rowid = 'seq',
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER message_after_insert AFTER INSERT ON message
WHEN new.body IS NOT NULL
BEGIN
    INSERT INTO message_fts (rowid, body) VALUES (new.seq, new.body);
END;

CREATE TRIGGER message_after_delete AFTER DELETE ON message
WHEN old.body IS NOT NULL
BEGIN
    INSERT INTO message_fts (message_fts, rowid, body) VALUES ('delete', old.seq, old.body);
END;

CREATE TRIGGER message_after_update AFTER UPDATE OF body ON message
BEGIN
    INSERT INTO message_fts (message_fts, rowid, body)
        SELECT 'delete', old.seq, old.body WHERE old.body IS NOT NULL;
    INSERT INTO message_fts (rowid, body)
        SELECT new.seq, new.body WHERE new.body IS NOT NULL;
END;
"#;

/// Version 2: attachments.
///
/// * One row per message that has an attachment, joined by `seq`. It holds what
///   the window needs to lay a bubble out (size, pixels, duration, waveform)
///   and, last on purpose, the preview picture: a query that stops before
///   `thumb` never reads the pages that hold it, so a page of history stays
///   cheap however many photos it has.
/// * `outbox` is the prepared file of a message still being sent. It is the
///   media half of the outbox, and it is empty once the server has the message.
const V2: &str = r#"
CREATE TABLE media (
    seq       INTEGER PRIMARY KEY REFERENCES message (seq) ON DELETE CASCADE,
    mime      TEXT    NOT NULL,
    file_name TEXT,
    size      INTEGER NOT NULL DEFAULT 0,
    width     INTEGER NOT NULL DEFAULT 0,
    height    INTEGER NOT NULL DEFAULT 0,
    duration  INTEGER NOT NULL DEFAULT 0,
    animated  INTEGER NOT NULL DEFAULT 0,
    waveform  BLOB,
    outbox    TEXT,
    thumb     BLOB
);

CREATE INDEX media_outbox ON media (seq) WHERE outbox IS NOT NULL;
"#;

/// Version 3: the names of the files are searched too.
///
/// A document is looked for by its name as often as by what was written with it. The names
/// get an index of their own, over the `media` table, so the index of the texts stays as it
/// is; `rebuild` fills it with the names already stored.
const V3: &str = r#"
CREATE VIRTUAL TABLE file_fts USING fts5 (
    file_name,
    content = 'media',
    content_rowid = 'seq',
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER media_after_insert AFTER INSERT ON media
WHEN new.file_name IS NOT NULL
BEGIN
    INSERT INTO file_fts (rowid, file_name) VALUES (new.seq, new.file_name);
END;

CREATE TRIGGER media_after_delete AFTER DELETE ON media
WHEN old.file_name IS NOT NULL
BEGIN
    INSERT INTO file_fts (file_fts, rowid, file_name) VALUES ('delete', old.seq, old.file_name);
END;

INSERT INTO file_fts (file_fts) VALUES ('rebuild');
"#;

/// Version 4: a message says whether its author changed it after sending it.
const V4: &str = "ALTER TABLE message ADD COLUMN edited INTEGER NOT NULL DEFAULT 0;";

/// Version 5: who people are, and their pictures.
///
/// * `contact` is keyed by the address a message carries. `name` is the phone's address
///   book, `push_name` what the person calls themselves, `phone` the number behind an
///   address that hides it (`…@lid`). A name is looked up under the address and under
///   the phone number, since the address book may know either.
/// * `avatar` keeps a small profile picture, or the fact that there is none, with the
///   time it was looked up, so the server is not asked again for a week.
/// * The names people gave themselves are taken from the messages already stored.
const V5: &str = r#"
CREATE TABLE contact (
    jid       TEXT NOT NULL PRIMARY KEY,
    name      TEXT,
    push_name TEXT,
    phone     TEXT
) WITHOUT ROWID;

CREATE TABLE avatar (
    jid     TEXT    NOT NULL PRIMARY KEY,
    picture BLOB,
    checked INTEGER NOT NULL
) WITHOUT ROWID;

INSERT INTO contact (jid, push_name)
    SELECT sender, sender_name FROM message
    WHERE seq IN (SELECT max(seq) FROM message
                  WHERE from_me = 0 AND sender_name IS NOT NULL GROUP BY sender);
"#;

/// Version 6: a person is found by phone number too, for the chat that is kept under
/// the number while what is known was told under the address that hides it.
const V6: &str = "CREATE INDEX contact_by_phone ON contact (phone) WHERE phone IS NOT NULL;";

/// Version 7: the emojis messages were answered with, one per person and message (this
/// account's own under an empty `sender`). What people post for a day is no longer
/// counted as unread messages of a chat.
const V7: &str = "
CREATE TABLE reaction (
    seq    INTEGER NOT NULL REFERENCES message (seq) ON DELETE CASCADE,
    sender TEXT    NOT NULL,
    emoji  TEXT    NOT NULL,
    PRIMARY KEY (seq, sender)
) WITHOUT ROWID;

UPDATE chat SET unread = 0, name = NULL WHERE jid = 'status@broadcast';
";

/// Version 8: chats pinned in this app only. WhatsApp keeps three pins; these are as many
/// as the user likes, and its phone never hears of them.
const V8: &str = "ALTER TABLE chat ADD COLUMN pinned_here INTEGER NOT NULL DEFAULT 0;";

/// Version 9: the message a message answers, in one column (see `archive::quote_column`).
const V9: &str = "ALTER TABLE message ADD COLUMN quote TEXT;";

/// Version 10: the statuses the user has looked at here, so they are not offered again.
/// And who each message sent from here reached, and when: on their device, under their
/// eyes, and to their ears.
const V10: &str = "
CREATE TABLE story_seen (id TEXT PRIMARY KEY, ts INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE receipt (
    chat      TEXT NOT NULL,
    id        TEXT NOT NULL,
    who       TEXT NOT NULL,
    delivered INTEGER,
    read      INTEGER,
    played    INTEGER,
    PRIMARY KEY (chat, id, who)
) WITHOUT ROWID;
";

/// Version 11: a message says whether it was sent on from another conversation. Nothing
/// is known of the ones that were here already: they are told from the record kept with
/// them, once (see `Archive::fill_forwarded`).
const V11: &str = "ALTER TABLE message ADD COLUMN forwarded INTEGER;";

/// Version 12: until when the account read a chat on another of its devices. A message
/// from before that moment is not unread, even one that gets here after the news that
/// it was read (which is the order they come in after a time away).
const V12: &str = "ALTER TABLE chat ADD COLUMN read_until INTEGER;";

/// Version 13: what the services that say more of a message say of it.
///
/// * `message.extra` is a small JSON text: how the words are dressed, the buttons under
///   the message, how many saw it (see `zapspace_model::Extra`).
/// * `reaction.count` is how many people a row stands for: a service that only tells the
///   totals gets one row an emoji, under a sender that is not an address.
/// * `chat.flags` are the bits of `zapspace_model::ChatFlags`.
/// * `message_short_id` finds a message by its id alone, for a service that says "these
///   were deleted" without saying where. Only short ids are in it: the long ones are of
///   the services that always say the chat, so their archives gain nothing in size.
const V13: &str = "
ALTER TABLE message ADD COLUMN extra TEXT;
ALTER TABLE reaction ADD COLUMN count INTEGER NOT NULL DEFAULT 1;
ALTER TABLE chat ADD COLUMN flags INTEGER NOT NULL DEFAULT 0;
CREATE INDEX message_short_id ON message (id) WHERE length(id) < 12;
";

/// v14: the folders the account sorts its chats into, as the service keeps them.
///
/// * `folder.position` is the order the service shows them in; `rules` are the bits of
///   `zapspace_model::FolderRules`.
/// * `folder_chat.inside` is 1 for a chat put in the folder by hand, 0 for one kept out
///   of it though a rule would take it.
const V14: &str = "
CREATE TABLE folder (
    id       TEXT PRIMARY KEY,
    name     TEXT NOT NULL,
    position INTEGER NOT NULL,
    rules    INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE folder_chat (
    folder   TEXT NOT NULL,
    chat     TEXT NOT NULL,
    inside   INTEGER NOT NULL,
    position INTEGER NOT NULL,
    PRIMARY KEY (folder, chat)
) WITHOUT ROWID;
";

/// Version 15: what is said in a sound, written down on this machine.
///
/// * One row per sound that was transcribed, joined by `seq`: the words, and the language
///   they were recognized in (`pt-BR`, `en-US`). It is a table of its own, not a column of
///   `media`, so that a page of history never reads past a preview picture to get to it.
/// * The words are searched like the text of a message, through an index of their own.
const V15: &str = r#"
CREATE TABLE transcript (
    seq  INTEGER PRIMARY KEY REFERENCES message (seq) ON DELETE CASCADE,
    lang TEXT NOT NULL,
    body TEXT NOT NULL
);

CREATE VIRTUAL TABLE transcript_fts USING fts5 (
    body,
    content = 'transcript',
    content_rowid = 'seq',
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER transcript_after_insert AFTER INSERT ON transcript
BEGIN
    INSERT INTO transcript_fts (rowid, body) VALUES (new.seq, new.body);
END;

CREATE TRIGGER transcript_after_delete AFTER DELETE ON transcript
BEGIN
    INSERT INTO transcript_fts (transcript_fts, rowid, body) VALUES ('delete', old.seq, old.body);
END;

CREATE TRIGGER transcript_after_update AFTER UPDATE OF body ON transcript
BEGIN
    INSERT INTO transcript_fts (transcript_fts, rowid, body) VALUES ('delete', old.seq, old.body);
    INSERT INTO transcript_fts (rowid, body) VALUES (new.seq, new.body);
END;
"#;

/// Version 16: the history of calls, received and placed.
///
/// * One row per call, by the service's own id, so that a call heard of twice (as it
///   rang here, and again from the phone's history) is kept once.
/// * `outgoing`, `video` and `grp` are 0 or 1; `outcome` is a `CallOutcome` code;
///   `seconds` is how long the two sides talked.
/// * The newest are read first, through the index on `at`.
const V16: &str = "
CREATE TABLE call (
    id       TEXT PRIMARY KEY,
    chat     TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    video    INTEGER NOT NULL,
    grp      INTEGER NOT NULL,
    at       INTEGER NOT NULL,
    seconds  INTEGER NOT NULL DEFAULT 0,
    outcome  INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX call_by_time ON call (at DESC);
";

/// Brings the file to [`LATEST`]. Refuses files from the future.
pub(crate) fn migrate(conn: &Connection) -> Result<(), StoreError> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if current > LATEST {
        return Err(StoreError::SchemaTooNew { found: current, supported: LATEST });
    }
    if current == LATEST {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    if current < 1 {
        tx.execute_batch(V1)?;
        tx.execute_batch(&format!("PRAGMA application_id = {APPLICATION_ID};"))?;
    }
    if current < 2 {
        tx.execute_batch(V2)?;
    }
    if current < 3 {
        tx.execute_batch(V3)?;
    }
    if current < 4 {
        tx.execute_batch(V4)?;
    }
    if current < 5 {
        tx.execute_batch(V5)?;
    }
    if current < 6 {
        tx.execute_batch(V6)?;
    }
    if current < 7 {
        tx.execute_batch(V7)?;
    }
    if current < 8 {
        tx.execute_batch(V8)?;
    }
    if current < 9 {
        tx.execute_batch(V9)?;
    }
    if current < 10 {
        tx.execute_batch(V10)?;
    }
    if current < 11 {
        tx.execute_batch(V11)?;
    }
    if current < 12 {
        tx.execute_batch(V12)?;
    }
    if current < 13 {
        tx.execute_batch(V13)?;
    }
    if current < 14 {
        tx.execute_batch(V14)?;
    }
    if current < 15 {
        tx.execute_batch(V15)?;
    }
    if current < 16 {
        tx.execute_batch(V16)?;
    }
    tx.execute_batch(&format!("PRAGMA user_version = {LATEST};"))?;
    tx.commit()?;
    Ok(())
}
