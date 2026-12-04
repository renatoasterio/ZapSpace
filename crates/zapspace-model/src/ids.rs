use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Stable local identifier of one linked WhatsApp number.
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

/// A WhatsApp address: a person (`…@s.whatsapp.net` or `…@lid`), a group
/// (`…@g.us`), a broadcast list, a newsletter.
///
/// Cloning is a reference-count bump. `Display` prints the full address (the UI
/// needs it); `Debug` keeps only the last four characters of the user part.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Jid(Arc<str>);

impl Jid {
    /// The address statuses arrive under.
    pub const STATUS: &'static str = "status@broadcast";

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
        self.server() == "g.us"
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
        matches!(self.server(), "s.whatsapp.net" | "lid")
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

/// A WhatsApp message id. Unique only inside one chat of one account.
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
