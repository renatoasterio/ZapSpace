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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMessage {
    pub seq: i64,
    pub message: Message,
    /// The emojis it was answered with, the most used first.
    pub reactions: Vec<Reaction>,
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
