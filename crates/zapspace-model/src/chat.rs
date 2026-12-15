use std::fmt;

use crate::{Jid, Message, MessageKind, Reaction, Timestamp};

/// Where a batch of messages came from, which decides whether it counts as new.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Arrived right now over the open connection.
    Live,
    /// Waiting for us on the server while we were offline. Counts as new.
    Offline,
    /// Old messages from the phone's history sync. Never counts as new.
    History,
}

/// What a conversation is, beyond what its address tells: small facts the service
/// gives, kept as bits so that a new one costs nothing in the archive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChatFlags(pub u32);

impl ChatFlags {
    pub const NONE: Self = Self(0);
    /// The account may read it but not write in it: a channel it does not run, a
    /// group whose owners closed it.
    pub const READ_ONLY: Self = Self(1);
    /// The other side is a program.
    pub const BOT: Self = Self(1 << 1);
    /// A group whose messages are sorted into topics.
    pub const FORUM: Self = Self(1 << 2);
    /// The account is not in it: a channel or a group it is only looking at.
    pub const NOT_JOINED: Self = Self(1 << 3);
    /// A program that has not been started yet: it hears nothing until it is.
    pub const NOT_STARTED: Self = Self(1 << 4);
    /// A person the account keeps among its contacts, where the service tells it.
    pub const CONTACT: Self = Self(1 << 5);

    pub const fn has(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    #[must_use]
    pub const fn with(self, flag: Self) -> Self {
        Self(self.0 | flag.0)
    }

    #[must_use]
    pub const fn without(self, flag: Self) -> Self {
        Self(self.0 & !flag.0)
    }

    #[must_use]
    pub const fn set(self, flag: Self, on: bool) -> Self {
        if on { self.with(flag) } else { self.without(flag) }
    }
}

/// A chat as the chat list shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Chat {
    pub jid: Jid,
    pub name: Option<String>,
    pub is_group: bool,
    pub last_timestamp: Timestamp,
    pub last_kind: MessageKind,
    /// A short excerpt of the last message, when it has text.
    pub last_text: Option<String>,
    pub last_from_me: bool,
    pub unread: u32,
    pub pinned: bool,
    pub archived: bool,
    /// `Some(Timestamp::MAX)` means muted forever.
    pub muted_until: Option<Timestamp>,
    /// The phone number (digits only) of a person whose address does not carry it.
    pub phone: Option<String>,
    pub flags: ChatFlags,
}

impl Chat {
    pub fn is_muted(&self, now: Timestamp) -> bool {
        self.muted_until.is_some_and(|until| until > now)
    }
}

impl fmt::Debug for Chat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chat")
            .field("jid", &self.jid)
            .field("is_group", &self.is_group)
            .field("unread", &self.unread)
            .finish_non_exhaustive()
    }
}

/// A partial update of a chat. `None` means "leave as it is".
#[derive(Clone, PartialEq, Eq)]
pub struct ChatMeta {
    pub jid: Jid,
    pub name: Option<String>,
    pub pinned: Option<bool>,
    pub archived: Option<bool>,
    /// `Some(None)` unmutes; `Some(Some(t))` mutes until `t`.
    pub muted_until: Option<Option<Timestamp>>,
    /// An absolute unread count, as the phone reports it.
    pub unread: Option<u32>,
    /// The account read the chat on another of its devices at this moment: nothing
    /// that came before it is unread, whether it is archived already or arrives later.
    pub read_until: Option<Timestamp>,
    /// All the flags at once, when the service told them.
    pub flags: Option<ChatFlags>,
}

impl ChatMeta {
    pub fn new(jid: Jid) -> Self {
        Self {
            jid,
            name: None,
            pinned: None,
            archived: None,
            muted_until: None,
            unread: None,
            read_until: None,
            flags: None,
        }
    }
}

impl fmt::Debug for ChatMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatMeta").field("jid", &self.jid).finish_non_exhaustive()
    }
}

/// What became known about a person: any of a name from the address book, the name
/// they gave themselves, and the phone number behind an address that hides it.
/// `None` means "not told", never "forget it".
#[derive(Clone, PartialEq, Eq)]
pub struct ContactInfo {
    pub jid: Jid,
    /// As saved in the phone's address book.
    pub name: Option<String>,
    /// As the person calls themselves.
    pub push_name: Option<String>,
    /// Digits only.
    pub phone: Option<String>,
}

impl ContactInfo {
    pub fn new(jid: Jid) -> Self {
        Self { jid, name: None, push_name: None, phone: None }
    }

    pub fn says_nothing(&self) -> bool {
        self.name.is_none() && self.push_name.is_none() && self.phone.is_none()
    }
}

impl fmt::Debug for ContactInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContactInfo").field("jid", &self.jid).finish_non_exhaustive()
    }
}

/// A folder the account sorts its chats into, as the service keeps it: a Telegram
/// folder, a WhatsApp list. It holds the chats put in it by hand and, on Telegram,
/// whole kinds of chat at once.
#[derive(Clone, PartialEq, Eq)]
pub struct Folder {
    /// The service's own name for it, which the folder is changed by.
    pub id: String,
    pub name: String,
    /// The chats put in it by hand. They are in it whatever the rules say.
    pub chats: Vec<Jid>,
    /// The chats kept out of it, though a rule would take them.
    pub left_out: Vec<Jid>,
    pub rules: FolderRules,
}

impl Folder {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), chats: Vec::new(), left_out: Vec::new(), rules: FolderRules::NONE }
    }

    /// Whether the folder is every chat with something unread, and nothing else: what
    /// Telegram suggests as "Unread". It holds what the app's own unread filter shows.
    pub fn is_every_unread(&self) -> bool {
        let every = FolderRules::CONTACTS
            .with(FolderRules::NON_CONTACTS)
            .with(FolderRules::GROUPS)
            .with(FolderRules::CHANNELS)
            .with(FolderRules::BOTS)
            .with(FolderRules::NO_READ);
        self.chats.is_empty() && self.left_out.is_empty() && self.rules.set(FolderRules::NO_ARCHIVED, false) == every
    }

    /// Whether `chat` is in the folder at `now`.
    pub fn holds(&self, chat: &Chat, now: Timestamp) -> bool {
        if self.chats.contains(&chat.jid) {
            return true;
        }
        if self.left_out.contains(&chat.jid) {
            return false;
        }
        let rules = self.rules;
        let kind = if chat.jid.is_channel() {
            FolderRules::CHANNELS
        } else if chat.is_group {
            FolderRules::GROUPS
        } else if chat.flags.has(ChatFlags::BOT) {
            FolderRules::BOTS
        } else if chat.flags.has(ChatFlags::CONTACT) {
            FolderRules::CONTACTS
        } else {
            FolderRules::NON_CONTACTS
        };
        rules.has(kind)
            && !(rules.has(FolderRules::NO_MUTED) && chat.is_muted(now))
            && !(rules.has(FolderRules::NO_READ) && chat.unread == 0)
            && !(rules.has(FolderRules::NO_ARCHIVED) && chat.archived)
    }
}

impl fmt::Debug for Folder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Folder")
            .field("id", &self.id)
            .field("chats", &self.chats.len())
            .field("rules", &self.rules)
            .finish_non_exhaustive()
    }
}

/// The kinds of chat a folder takes whole, and the ones it leaves out of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FolderRules(pub u32);

impl FolderRules {
    pub const NONE: Self = Self(0);
    /// People among the account's contacts.
    pub const CONTACTS: Self = Self(1);
    /// People who are not.
    pub const NON_CONTACTS: Self = Self(1 << 1);
    pub const GROUPS: Self = Self(1 << 2);
    pub const CHANNELS: Self = Self(1 << 3);
    pub const BOTS: Self = Self(1 << 4);
    /// Of those, not the ones that are muted,
    pub const NO_MUTED: Self = Self(1 << 5);
    /// nor the ones with nothing unread,
    pub const NO_READ: Self = Self(1 << 6);
    /// nor the archived ones.
    pub const NO_ARCHIVED: Self = Self(1 << 7);

    pub const fn has(self, rule: Self) -> bool {
        self.0 & rule.0 == rule.0
    }

    #[must_use]
    pub const fn with(self, rule: Self) -> Self {
        Self(self.0 | rule.0)
    }

    #[must_use]
    pub const fn set(self, rule: Self, on: bool) -> Self {
        if on { Self(self.0 | rule.0) } else { Self(self.0 & !rule.0) }
    }
}

/// Which chats a list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ChatFilter {
    pub archived: bool,
}

/// Position inside a chat's history, used to page backwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub timestamp: Timestamp,
    pub seq: i64,
}

/// A message plus the archive's own row number, which is stable and unique.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredMessage {
    pub seq: i64,
    pub message: Message,
    /// The emojis it was answered with, the most used first.
    pub reactions: Vec<Reaction>,
    /// What is said in its sound, when that was written down here (see
    /// `Archive::set_transcript`). Nobody sent these words: they are this machine's reading.
    pub transcript: Option<String>,
}

impl fmt::Debug for StoredMessage {
    // Never the words of a transcript: this ends up in logs.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredMessage")
            .field("seq", &self.seq)
            .field("message", &self.message)
            .field("reactions", &self.reactions.len())
            .field("transcript_len", &self.transcript.as_ref().map(String::len))
            .finish()
    }
}

/// One page of a chat's history, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MessagePage {
    pub messages: Vec<StoredMessage>,
    /// Pass this as `before` to get the next, older page. `None` at the start
    /// of the history.
    pub older: Option<Cursor>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub chat: Jid,
    pub seq: i64,
    pub timestamp: Timestamp,
    pub from_me: bool,
    /// The matching excerpt with `[` and `]` around the matched words.
    pub snippet: String,
}

impl fmt::Debug for SearchHit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchHit").field("chat", &self.chat).field("seq", &self.seq).finish_non_exhaustive()
    }
}

/// What a web address shows of itself, to go with a text that carries it: the title of
/// the page, a line about it and a small picture (a JPEG).
#[derive(Clone, PartialEq, Eq)]
pub struct LinkPreview {
    /// The address as it is written in the text.
    pub url: String,
    pub title: String,
    pub description: Option<String>,
    pub thumbnail: Option<Vec<u8>>,
}

impl fmt::Debug for LinkPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkPreview").field("thumbnail", &self.thumbnail.as_ref().map(Vec::len)).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(jid: Jid, is_group: bool, flags: ChatFlags) -> Chat {
        Chat {
            jid,
            name: None,
            is_group,
            last_timestamp: Timestamp::from_secs(100),
            last_kind: MessageKind::Text,
            last_text: None,
            last_from_me: false,
            unread: 0,
            pinned: false,
            archived: false,
            muted_until: None,
            phone: None,
            flags,
        }
    }

    #[test]
    fn a_folder_holds_what_was_put_in_it_and_the_kinds_it_takes() {
        let now = Timestamp::from_secs(200);
        let friend = chat(Jid::tg_user(1), false, ChatFlags::CONTACT);
        let stranger = chat(Jid::tg_user(2), false, ChatFlags::NONE);
        let mut group = chat(Jid::tg_super(3), true, ChatFlags::NONE);
        let news = chat(Jid::tg_channel(4), false, ChatFlags::READ_ONLY);

        let mut work = Folder::new("2", "Trabalho");
        work.chats.push(stranger.jid.clone());
        assert!(work.holds(&stranger, now));
        assert!(!work.holds(&friend, now));

        // Every group, but one, and only the unread.
        work.rules = FolderRules::GROUPS.with(FolderRules::NO_READ);
        assert!(!work.holds(&group, now));
        group.unread = 3;
        assert!(work.holds(&group, now));
        work.left_out.push(group.jid.clone());
        assert!(!work.holds(&group, now));
        assert!(!work.holds(&news, now));

        work.rules = FolderRules::CONTACTS;
        assert!(work.holds(&friend, now));
        // One put in by hand stays, whatever the rules.
        assert!(work.holds(&stranger, now));
    }
}
