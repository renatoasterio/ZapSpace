use std::fmt;

use serde::{Deserialize, Serialize};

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

/// A price as it is read: thousandths of a unit of the currency (an ISO 4217 code), the
/// way the services count money. Reais are written as in Brazil ("R$ 1.234,50"); anything
/// else as the number and the code ("12.50 USD").
pub fn price_text(amount_1000: i64, currency: Option<&str>) -> String {
    let cents = (amount_1000.unsigned_abs() + 5) / 10;
    let (whole, cents) = (cents / 100, cents % 100);
    let sign = if amount_1000 < 0 { "-" } else { "" };
    match currency.map(str::trim).filter(|code| !code.is_empty()) {
        Some(code) if code.eq_ignore_ascii_case("BRL") => {
            let digits = whole.to_string();
            let mut dotted = String::new();
            for (index, digit) in digits.chars().enumerate() {
                if index > 0 && (digits.len() - index) % 3 == 0 {
                    dotted.push('.');
                }
                dotted.push(digit);
            }
            format!("{sign}R$ {dotted},{cents:02}")
        }
        Some(code) => format!("{sign}{whole}.{cents:02} {}", code.to_ascii_uppercase()),
        None => format!("{sign}{whole}.{cents:02}"),
    }
}

/// A community: groups gathered under one name, as WhatsApp has them. The community is
/// not a chat itself; its groups are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Community {
    /// The address of the community: what its groups name as the one they belong to.
    pub jid: Jid,
    pub name: Option<String>,
    /// The groups of it the account is in.
    pub groups: Vec<CommunityGroup>,
}

/// One group of a [`Community`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityGroup {
    pub jid: Jid,
    pub name: Option<String>,
    /// The group where who runs the community tells everybody of it.
    pub announcements: bool,
}

impl Community {
    /// The communities as one text, to be kept: a line for each community and for each
    /// group under it, the fields set apart by tabs.
    pub fn encode(communities: &[Community]) -> String {
        let plain = |name: &Option<String>| name.as_deref().unwrap_or("").replace(['\t', '\n', '\r'], " ");
        let mut out = String::new();
        for community in communities {
            out.push_str(&format!("C\t{}\t{}\n", community.jid.as_str(), plain(&community.name)));
            for group in &community.groups {
                let kind = if group.announcements { "A" } else { "G" };
                out.push_str(&format!("{kind}\t{}\t{}\n", group.jid.as_str(), plain(&group.name)));
            }
        }
        out
    }

    /// Reads back what [`Community::encode`] wrote. A line that is not understood is left out.
    pub fn decode(text: &str) -> Vec<Community> {
        let mut communities: Vec<Community> = Vec::new();
        for line in text.lines() {
            let mut fields = line.splitn(3, '\t');
            let (Some(kind), Some(jid), Some(name)) = (fields.next(), fields.next(), fields.next()) else {
                continue;
            };
            if jid.is_empty() {
                continue;
            }
            let (jid, name) = (Jid::new(jid), Some(name.to_owned()).filter(|name| !name.is_empty()));
            match (kind, communities.last_mut()) {
                ("C", _) => communities.push(Community { jid, name, groups: Vec::new() }),
                ("A" | "G", Some(community)) => {
                    community.groups.push(CommunityGroup { jid, name, announcements: kind == "A" });
                }
                _ => {}
            }
        }
        communities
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
///
/// It is kept with the message it goes with (see [`crate::Extra::link`]), as part of one
/// small text: the picture is written there in base64, which is why it has to stay small
/// ([`LinkPreview::PICTURE_BYTES`]).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPreview {
    /// The address as it is written in the text.
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "picture_text")]
    pub thumbnail: Option<Vec<u8>>,
    /// The pixels of the picture, when they are known before the picture is here: a
    /// service that keeps it apart from the message says them first, and the card is
    /// laid out by them while the picture is brought.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
}

impl LinkPreview {
    /// The longest a title and a line about the page are kept, in characters.
    pub const TITLE_CHARS: usize = 160;
    pub const LINE_CHARS: usize = 300;
    /// The biggest picture kept with a message, in bytes. A bigger one is left out.
    pub const PICTURE_BYTES: usize = 48 * 1024;

    /// The pixels of the picture: as said, or read from the picture itself.
    pub fn picture_size(&self) -> Option<(u32, u32)> {
        self.size.or_else(|| self.thumbnail.as_deref().and_then(crate::picture_size))
    }

    /// The same page held to what is kept of one: a stranger wrote it. The words are cut
    /// to their longest, a picture too big to keep is left out, and a page with no title
    /// is none at all.
    pub fn kept(mut self) -> Option<Self> {
        let cut = |text: &str, most: usize| -> String {
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            match line.char_indices().nth(most) {
                Some((at, _)) => format!("{}…", line[..at].trim_end()),
                None => line,
            }
        };
        self.title = cut(&self.title, Self::TITLE_CHARS);
        self.description = self.description.map(|line| cut(&line, Self::LINE_CHARS)).filter(|line| !line.is_empty());
        self.thumbnail = self.thumbnail.filter(|picture| !picture.is_empty() && picture.len() <= Self::PICTURE_BYTES);
        (!self.title.is_empty() && !self.url.trim().is_empty()).then_some(self)
    }
}

impl fmt::Debug for LinkPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkPreview").field("thumbnail", &self.thumbnail.as_ref().map(Vec::len)).finish_non_exhaustive()
    }
}

/// A picture as text, for the one small text a message's extras are kept as: base64,
/// about a third longer than the bytes, where a list of numbers would be four times.
mod picture_text {
    use serde::{Deserialize, Deserializer, Serializer};

    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub(super) fn encode(bytes: &[u8]) -> String {
        let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let group = u32::from(chunk[0]) << 16
                | u32::from(chunk.get(1).copied().unwrap_or(0)) << 8
                | u32::from(chunk.get(2).copied().unwrap_or(0));
            for place in 0..4 {
                if place <= chunk.len() {
                    text.push(char::from(LETTERS[(group >> (18 - 6 * place) & 63) as usize]));
                } else {
                    text.push('=');
                }
            }
        }
        text
    }

    /// `None` for what is not base64.
    pub(super) fn decode(text: &str) -> Option<Vec<u8>> {
        let letters = text.trim_end_matches('=').as_bytes();
        let mut bytes = Vec::with_capacity(letters.len() * 3 / 4);
        for chunk in letters.chunks(4) {
            if chunk.len() == 1 {
                return None;
            }
            let mut group = 0u32;
            for (place, letter) in chunk.iter().enumerate() {
                let value = LETTERS.iter().position(|known| known == letter)? as u32;
                group |= value << (18 - 6 * place);
            }
            let whole = group.to_be_bytes();
            bytes.extend_from_slice(&whole[1..chunk.len()]);
        }
        Some(bytes)
    }

    pub(super) fn serialize<S: Serializer>(picture: &Option<Vec<u8>>, to: S) -> Result<S::Ok, S::Error> {
        match picture {
            Some(bytes) => to.serialize_str(&encode(bytes)),
            None => to.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Vec<u8>>, D::Error> {
        // A picture that cannot be read is no picture: the rest of the page still stands.
        Ok(Option::<String>::deserialize(from)?.and_then(|text| decode(&text)))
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

    fn page() -> LinkPreview {
        LinkPreview {
            url: "https://exemplo.com.br/receitas".into(),
            title: "Receitas de pão".into(),
            description: Some("Pão caseiro, passo a passo.".into()),
            thumbnail: Some(vec![0xff, 0xd8, 0xff, 0x00, 0x7f, 0x80, 0xfe]),
            size: None,
        }
    }

    #[test]
    fn a_picture_goes_into_text_and_comes_back_whatever_its_length() {
        assert_eq!(picture_text::encode(b""), "");
        assert_eq!(picture_text::encode(b"f"), "Zg==");
        assert_eq!(picture_text::encode(b"fo"), "Zm8=");
        assert_eq!(picture_text::encode(b"foobar"), "Zm9vYmFy");
        for length in 0..40usize {
            let bytes: Vec<u8> = (0..length).map(|at| (at * 37 + 201) as u8).collect();
            assert_eq!(picture_text::decode(&picture_text::encode(&bytes)), Some(bytes));
        }
        assert_eq!(picture_text::decode("não é"), None);
        assert_eq!(picture_text::decode("Z"), None);
    }

    #[test]
    fn a_page_is_kept_as_text_with_its_picture_and_read_back() {
        let text = serde_json::to_string(&page()).unwrap();
        assert!(text.contains("\"thumbnail\":\"/9j/AH+A/g==\""), "{text}");
        assert_eq!(serde_json::from_str::<LinkPreview>(&text).unwrap(), page());

        let bare = LinkPreview { description: None, thumbnail: None, ..page() };
        let text = serde_json::to_string(&bare).unwrap();
        assert_eq!(text, r#"{"url":"https://exemplo.com.br/receitas","title":"Receitas de pão"}"#);
        assert_eq!(serde_json::from_str::<LinkPreview>(&text).unwrap(), bare);
        // A picture that is not what it should be is left out; the page stays.
        let broken = r#"{"url":"https://a.example","title":"A","thumbnail":"***"}"#;
        assert_eq!(serde_json::from_str::<LinkPreview>(broken).unwrap().thumbnail, None);
    }

    #[test]
    fn what_a_stranger_says_of_a_page_is_held_to_a_size() {
        let long = "palavra ".repeat(200);
        let big = LinkPreview {
            title: format!("  {long}"),
            description: Some(long.clone()),
            thumbnail: Some(vec![7; LinkPreview::PICTURE_BYTES + 1]),
            ..page()
        };
        let kept = big.kept().unwrap();
        assert!(kept.title.chars().count() <= LinkPreview::TITLE_CHARS + 1 && kept.title.ends_with('…'));
        assert!(kept.description.unwrap().chars().count() <= LinkPreview::LINE_CHARS + 1);
        assert_eq!(kept.thumbnail, None);
        assert_eq!(page().kept(), Some(page()));
        assert_eq!(LinkPreview { title: "  \n ".into(), ..page() }.kept(), None);
        assert_eq!(LinkPreview { description: Some("   ".into()), ..page() }.kept().unwrap().description, None);
    }

    #[test]
    fn the_pixels_of_a_page_s_picture_are_the_ones_said_or_the_picture_s_own() {
        assert_eq!(page().picture_size(), None, "three bytes of a picture say no size");
        assert_eq!(LinkPreview { size: Some((320, 168)), thumbnail: None, ..page() }.picture_size(), Some((320, 168)));
    }

    #[test]
    fn prices_are_written_to_be_read() {
        assert_eq!(price_text(49_900, Some("BRL")), "R$ 49,90");
        assert_eq!(price_text(1_234_500, Some("brl")), "R$ 1.234,50");
        assert_eq!(price_text(12_495, Some("usd")), "12.50 USD");
        assert_eq!(price_text(5_000, None), "5.00");
    }

    #[test]
    fn communities_are_read_back_as_they_were_written() {
        let community = Community {
            jid: Jid::new("120363000000000100@g.us"),
            name: Some("Condomínio\tSol".into()),
            groups: vec![
                CommunityGroup { jid: Jid::new("120363000000000101@g.us"), name: None, announcements: true },
                CommunityGroup {
                    jid: Jid::new("120363000000000102@g.us"),
                    name: Some("Portaria".into()),
                    announcements: false,
                },
            ],
        };
        let lone = Community { jid: Jid::new("120363000000000200@g.us"), name: None, groups: Vec::new() };
        let read = Community::decode(&Community::encode(&[community.clone(), lone.clone()]));
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].name.as_deref(), Some("Condomínio Sol"));
        assert_eq!(read[0].groups, community.groups);
        assert_eq!(read[1], lone);
        assert!(Community::decode("nonsense\nG\t1@g.us\tSolto\n").is_empty());
    }
}
