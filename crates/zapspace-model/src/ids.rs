use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Stable local identifier of one linked account: a WhatsApp number or a
/// Telegram account.
///
/// It is generated here and never derived from the phone number, so it
/// survives a number change and never leaks into file names.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(Uuid);

impl AccountId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// Deterministic id, for tests and fixtures.
    pub const fn from_u128(value: u128) -> Self {
        Self(Uuid::from_u128(value))
    }
}

impl Default for AccountId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.0.as_hyphenated(), f)
    }
}

impl fmt::Debug for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The first group is enough to tell accounts apart in a log.
        let full = self.0.as_hyphenated().to_string();
        write!(f, "Account({})", &full[..8])
    }
}

impl FromStr for AccountId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

/// The address of a conversation or of who wrote in it. On WhatsApp: a person
/// (`…@s.whatsapp.net` or `…@lid`), a group (`…@g.us`), a broadcast list, a
/// newsletter. On Telegram: a person or a bot (`…@user.tg`), a
/// small group (`…@chat.tg`), a big one (`…@super.tg`), a channel
/// (`…@channel.tg`), by the number Telegram gives each, or a topic of a big group
/// that has them (`<group>.<topic>@topic.tg`).
///
/// Cloning is a reference-count bump. `Display` prints the full address (the UI
/// needs it); `Debug` keeps only the last four characters of the user part.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Jid(Arc<str>);

impl Jid {
    /// The address statuses arrive under.
    pub const STATUS: &'static str = "status@broadcast";

    /// What comes after `@` in the address of a person or a bot on Telegram.
    pub const TG_USER: &'static str = "user.tg";
    /// The same for a small group, the kind Telegram calls a "basic group".
    pub const TG_CHAT: &'static str = "chat.tg";
    /// The same for a big group ("supergroup"), one with topics included.
    pub const TG_SUPER: &'static str = "super.tg";
    /// The same for a channel: only its owners write in it.
    pub const TG_CHANNEL: &'static str = "channel.tg";
    /// The same for a topic of a big group: a conversation of its own inside the group.
    pub const TG_TOPIC: &'static str = "topic.tg";

    /// The address of a person or a bot on Telegram.
    pub fn tg_user(id: i64) -> Self {
        Self(Arc::from(format!("{id}@{}", Self::TG_USER)))
    }

    /// The address of a small group on Telegram.
    pub fn tg_chat(id: i64) -> Self {
        Self(Arc::from(format!("{id}@{}", Self::TG_CHAT)))
    }

    /// The address of a big group on Telegram.
    pub fn tg_super(id: i64) -> Self {
        Self(Arc::from(format!("{id}@{}", Self::TG_SUPER)))
    }

    /// The address of a channel on Telegram.
    pub fn tg_channel(id: i64) -> Self {
        Self(Arc::from(format!("{id}@{}", Self::TG_CHANNEL)))
    }

    /// The address of a topic of a big group on Telegram, by the group's number and the
    /// topic's.
    pub fn tg_topic(group: i64, topic: i32) -> Self {
        Self(Arc::from(format!("{group}.{topic}@{}", Self::TG_TOPIC)))
    }

    /// The number Telegram knows this address by; `None` for an address of another
    /// service. For a topic, the number of its group.
    pub fn tg_id(&self) -> Option<i64> {
        if !self.is_telegram() {
            return None;
        }
        let user = self.user();
        let id = if self.is_topic() { user.split_once('.')?.0 } else { user };
        id.parse().ok()
    }

    /// The number of a topic inside its group; `None` for any other address.
    pub fn topic_number(&self) -> Option<i32> {
        if !self.is_topic() {
            return None;
        }
        self.user().split_once('.')?.1.parse().ok()
    }

    /// The group a topic belongs to; `None` for any other address.
    pub fn forum(&self) -> Option<Jid> {
        self.topic_number()?;
        Some(Self::tg_super(self.tg_id()?))
    }

    /// A topic of a big group: a conversation that lives inside another.
    pub fn is_topic(&self) -> bool {
        self.server() == Self::TG_TOPIC
    }

    pub fn new(value: impl AsRef<str>) -> Self {
        Self(Arc::from(value.as_ref()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The part before `@`, without a `:device` suffix.
    pub fn user(&self) -> &str {
        let before_at = self.0.split('@').next().unwrap_or("");
        before_at.split(':').next().unwrap_or(before_at)
    }

    /// The part after `@`, or an empty string when there is none.
    pub fn server(&self) -> &str {
        self.0.split_once('@').map_or("", |(_, server)| server)
    }

    pub fn is_group(&self) -> bool {
        matches!(self.server(), "g.us" | Self::TG_CHAT | Self::TG_SUPER | Self::TG_TOPIC)
    }

    /// A conversation only its owners write in, which the others follow.
    pub fn is_channel(&self) -> bool {
        self.server() == Self::TG_CHANNEL
    }

    pub fn is_telegram(&self) -> bool {
        matches!(self.server(), Self::TG_USER | Self::TG_CHAT | Self::TG_SUPER | Self::TG_CHANNEL | Self::TG_TOPIC)
    }

    /// Where what people post for a day ("status", stories) arrives: every contact's
    /// posts come under this one address, which is not a conversation.
    pub fn is_status(&self) -> bool {
        &*self.0 == Self::STATUS
    }

    pub fn is_broadcast(&self) -> bool {
        self.server() == "broadcast"
    }

    pub fn is_newsletter(&self) -> bool {
        self.server() == "newsletter"
    }

    pub fn is_person(&self) -> bool {
        matches!(self.server(), "s.whatsapp.net" | "lid" | Self::TG_USER)
    }
}

impl fmt::Display for Jid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Jid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let user = self.user();
        let start = user.char_indices().rev().nth(3).map_or(0, |(index, _)| index);
        write!(f, "Jid(…{}@{})", &user[start..], self.server())
    }
}

impl From<&str> for Jid {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for Jid {
    fn from(value: String) -> Self {
        Self(Arc::from(value))
    }
}

/// A message id, as the service gives it. Unique only inside one chat of one account.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageId(Arc<str>);

impl MessageId {
    pub fn new(value: impl AsRef<str>) -> Self {
        Self(Arc::from(value.as_ref()))
    }

    /// A fresh id in the shape WhatsApp Web uses: `3EB0` and 18 uppercase hex
    /// digits. Generating it here, instead of letting the protocol library pick
    /// one at send time, lets a message be stored as pending under its final id
    /// before anything goes over the network.
    pub fn generate() -> Self {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let random = Uuid::new_v4();
        let mut id = String::with_capacity(22);
        id.push_str("3EB0");
        for byte in &random.as_bytes()[..9] {
            id.push(HEX[usize::from(byte >> 4)] as char);
            id.push(HEX[usize::from(byte & 0x0f)] as char);
        }
        Self(Arc::from(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MessageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for MessageId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for MessageId {
    fn from(value: String) -> Self {
        Self(Arc::from(value))
    }
}

/// Milliseconds since the Unix epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const ZERO: Self = Self(0);
    pub const MAX: Self = Self(i64::MAX);

    pub const fn from_millis(millis: i64) -> Self {
        Self(millis)
    }

    pub const fn from_secs(secs: i64) -> Self {
        Self(secs.saturating_mul(1000))
    }

    pub const fn as_millis(self) -> i64 {
        self.0
    }

    pub const fn as_secs(self) -> i64 {
        self.0 / 1000
    }

    pub fn now() -> Self {
        let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64);
        Self(millis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jid_parts() {
        let person = Jid::new("5511999998888:12@s.whatsapp.net");
        assert_eq!(person.user(), "5511999998888");
        assert_eq!(person.server(), "s.whatsapp.net");
        assert!(person.is_person() && !person.is_group());
        assert!(Jid::new("120363@g.us").is_group());
        assert!(Jid::new("status@broadcast").is_broadcast());
    }

    #[test]
    fn telegram_addresses_say_what_they_are_of() {
        let (person, small, big, channel) =
            (Jid::tg_user(777000), Jid::tg_chat(4001), Jid::tg_super(1500000001), Jid::tg_channel(1005640892));
        assert_eq!(person.as_str(), "777000@user.tg");
        assert_eq!(big.as_str(), "1500000001@super.tg");
        assert!(person.is_person() && !person.is_group() && !person.is_channel());
        assert!(small.is_group() && big.is_group() && !small.is_person() && !big.is_channel());
        assert!(channel.is_channel() && !channel.is_group() && !channel.is_person());
        for jid in [&person, &small, &big, &channel] {
            assert!(jid.is_telegram() && !jid.is_status() && !jid.is_broadcast());
        }
        assert_eq!(channel.tg_id(), Some(1005640892));
        assert_eq!(Jid::new("5511999998888@s.whatsapp.net").tg_id(), None);
        assert!(!Jid::new("120363@g.us").is_telegram());
    }

    #[test]
    fn a_topic_says_which_group_it_is_in() {
        let topic = Jid::tg_topic(1500000001, 42);
        assert_eq!(topic.as_str(), "1500000001.42@topic.tg");
        assert!(topic.is_topic() && topic.is_group() && topic.is_telegram() && !topic.is_person());
        assert_eq!(topic.tg_id(), Some(1500000001));
        assert_eq!(topic.topic_number(), Some(42));
        assert_eq!(topic.forum(), Some(Jid::tg_super(1500000001)));
        let group = Jid::tg_super(1500000001);
        assert!(!group.is_topic());
        assert_eq!((group.topic_number(), group.forum()), (None, None));
        assert_eq!(Jid::new("1500000001@topic.tg").forum(), None);
    }

    #[test]
    fn jid_debug_hides_the_phone_number() {
        let jid = Jid::new("5511999998888@s.whatsapp.net");
        let shown = format!("{jid:?}");
        assert!(shown.contains("8888@s.whatsapp.net"));
        assert!(!shown.contains("551199"));
        assert_eq!(jid.to_string(), "5511999998888@s.whatsapp.net");
    }

    #[test]
    fn short_jid_debug_does_not_panic() {
        assert_eq!(format!("{:?}", Jid::new("12@lid")), "Jid(…12@lid)");
        assert_eq!(format!("{:?}", Jid::new("")), "Jid(…@)");
    }

    #[test]
    fn account_id_round_trips() {
        let id = AccountId::from_u128(7);
        assert_eq!(id.to_string().parse::<AccountId>().unwrap(), id);
        assert!(format!("{id:?}").starts_with("Account("));
    }

    #[test]
    fn generated_message_ids_look_like_whatsapp_web_ids() {
        let id = MessageId::generate();
        let text = id.as_str();
        assert_eq!(text.len(), 22);
        assert!(text.starts_with("3EB0"));
        assert!(text[4..].bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
        assert_ne!(MessageId::generate(), MessageId::generate());
    }

    #[test]
    fn timestamp_units() {
        assert_eq!(Timestamp::from_secs(3).as_millis(), 3000);
        assert_eq!(Timestamp::from_millis(3999).as_secs(), 3);
        assert!(Timestamp::now() > Timestamp::from_secs(1_700_000_000));
    }
}
