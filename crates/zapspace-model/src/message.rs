use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Jid, MediaInfo, MessageId, Timestamp};

/// What a message carries. UI text for each kind (for example "Foto" in a chat
/// preview) belongs to the UI, so it can be localised; nothing here is
/// language-specific.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MessageKind {
    Text,
    Image,
    Video,
    Audio,
    Voice,
    Document,
    Sticker,
    Location,
    Contact,
    Poll,
    System,
    /// What its author took back for everyone. Nothing of what it was is kept.
    Revoked,
    Unsupported,
}

impl MessageKind {
    /// Stable number stored on disk. Never reuse or renumber.
    pub const fn code(self) -> u8 {
        match self {
            Self::Text => 0,
            Self::Image => 1,
            Self::Video => 2,
            Self::Audio => 3,
            Self::Voice => 4,
            Self::Document => 5,
            Self::Sticker => 6,
            Self::Location => 7,
            Self::Contact => 8,
            Self::Poll => 9,
            Self::System => 10,
            Self::Revoked => 11,
            Self::Unsupported => 255,
        }
    }

    pub const fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Text,
            1 => Self::Image,
            2 => Self::Video,
            3 => Self::Audio,
            4 => Self::Voice,
            5 => Self::Document,
            6 => Self::Sticker,
            7 => Self::Location,
            8 => Self::Contact,
            9 => Self::Poll,
            10 => Self::System,
            11 => Self::Revoked,
            _ => Self::Unsupported,
        }
    }

    /// Whether the kind has an attachment that is downloaded separately.
    pub const fn has_media(self) -> bool {
        matches!(self, Self::Image | Self::Video | Self::Audio | Self::Voice | Self::Document | Self::Sticker)
    }
}

/// Where an outgoing message is on its way to the recipient.
///
/// The numeric order is the order of progress, except `Failed`, which is only
/// reachable from `Pending`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeliveryStatus {
    Pending,
    Sent,
    Delivered,
    Read,
    Played,
    Failed,
}

impl DeliveryStatus {
    pub const fn code(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Sent => 1,
            Self::Delivered => 2,
            Self::Read => 3,
            Self::Played => 4,
            Self::Failed => 5,
        }
    }

    pub const fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Sent,
            2 => Self::Delivered,
            3 => Self::Read,
            4 => Self::Played,
            5 => Self::Failed,
            _ => Self::Pending,
        }
    }
}

/// An incoming message that a read receipt has to name. A receipt for a group
/// message also carries its author, which is why the id alone is not enough.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadTarget {
    pub id: MessageId,
    pub sender: Jid,
}

/// One message, in the shape the archive stores and the UI reads.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub chat: Jid,
    pub sender: Jid,
    /// The sender's own display name ("push name"), when the protocol sent one.
    pub sender_name: Option<String>,
    pub from_me: bool,
    pub timestamp: Timestamp,
    pub kind: MessageKind,
    /// The body, or the caption of a media message. This is what search indexes.
    pub text: Option<String>,
    pub status: DeliveryStatus,
    /// Whether its author changed the text after sending it.
    #[serde(default)]
    pub edited: bool,
    /// Whether it was sent on from another conversation, not written for this one.
    #[serde(default)]
    pub forwarded: bool,
    /// What the attachment looks like, for the kinds that have one. A page of
    /// history leaves out the preview picture inside it (see `MediaInfo`).
    pub media: Option<MediaInfo>,
    /// Opaque payload owned by the backend (the original protobuf for the real
    /// one). Kept because the keys needed to download an attachment live in it.
    pub raw: Option<Vec<u8>>,
    /// The message this one answers, when it answers one.
    #[serde(default)]
    pub quote: Option<Quote>,
}

/// What a message says of the one it answers: enough to show it above the answer and
/// to find it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub id: MessageId,
    /// Who wrote the message that is answered.
    pub sender: Jid,
    pub kind: MessageKind,
    /// Its words, or its caption; empty when it had none.
    pub text: String,
}

impl Quote {
    /// No more of the words than this is kept: it is a reminder, not a copy.
    pub const LONGEST: usize = 300;

    /// A quote of `message`, as an answer to it carries.
    pub fn of(message: &Message) -> Self {
        let text = message.text.as_deref().unwrap_or_default();
        Self {
            id: message.id.clone(),
            sender: message.sender.clone(),
            kind: message.kind,
            text: text.chars().take(Self::LONGEST).collect(),
        }
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("id", &self.id)
            .field("chat", &self.chat)
            .field("from_me", &self.from_me)
            .field("kind", &self.kind)
            .field("text_len", &self.text.as_ref().map(String::len))
            .finish_non_exhaustive()
    }
}

/// The text a contact card is kept as: the name, and under it "+" and the digits of the
/// phone number.
pub fn card_text(name: &str, phone: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() { name } else { format!("{name}\n+{digits}") }
}

/// The name and the digits of the phone number of a contact card kept as [`card_text`]
/// writes it. A card that came without a number has only the name.
pub fn card_parts(text: &str) -> (&str, Option<&str>) {
    match text.rsplit_once('\n') {
        Some((name, phone))
            if phone.len() > 1 && phone.starts_with('+') && phone[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            (name.trim(), Some(&phone[1..]))
        }
        _ => (text.trim(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contact_card_is_kept_as_a_name_over_a_number() {
        let kept = card_text("  Maria   Souza ", "+55 (11) 98888-7777");
        assert_eq!(kept, "Maria Souza\n+5511988887777");
        assert_eq!(card_parts(&kept), ("Maria Souza", Some("5511988887777")));
        assert_eq!(card_parts("Maria"), ("Maria", None));
        assert_eq!(card_parts("Maria\nSouza"), ("Maria\nSouza", None));
        assert_eq!(card_text("Maria", ""), "Maria");
    }

    #[test]
    fn codes_round_trip() {
        for kind in [
            MessageKind::Text,
            MessageKind::Image,
            MessageKind::Video,
            MessageKind::Audio,
            MessageKind::Voice,
            MessageKind::Document,
            MessageKind::Sticker,
            MessageKind::Location,
            MessageKind::Contact,
            MessageKind::Poll,
            MessageKind::System,
            MessageKind::Unsupported,
        ] {
            assert_eq!(MessageKind::from_code(kind.code()), kind);
        }
        assert_eq!(MessageKind::from_code(200), MessageKind::Unsupported);
        for status in [
            DeliveryStatus::Pending,
            DeliveryStatus::Sent,
            DeliveryStatus::Delivered,
            DeliveryStatus::Read,
            DeliveryStatus::Played,
            DeliveryStatus::Failed,
        ] {
            assert_eq!(DeliveryStatus::from_code(status.code()), status);
        }
    }

    #[test]
    fn debug_never_prints_the_body() {
        let message = Message {
            id: MessageId::new("ABC"),
            chat: Jid::new("5511999998888@s.whatsapp.net"),
            sender: Jid::new("5511999998888@s.whatsapp.net"),
            sender_name: Some("Maria".into()),
            from_me: false,
            timestamp: Timestamp::from_secs(1),
            kind: MessageKind::Text,
            text: Some("senha do banco: 1234".into()),
            status: DeliveryStatus::Pending,
            edited: false,
            forwarded: false,
            media: None,
            raw: None,
            quote: None,
        };
        let shown = format!("{message:?}");
        assert!(!shown.contains("senha"));
        assert!(!shown.contains("Maria"));
        assert!(shown.contains("text_len"));
    }
}

/// What the author of a message did to it after sending it.
#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    /// The text (or the caption) is now this.
    Edited(String),
    /// It was taken back, for everyone.
    Revoked,
    /// Somebody (not necessarily the author) answered it with an emoji, or, with `None`,
    /// took their emoji back. One person has one reaction on a message.
    Reacted(Option<String>),
}

/// The people who answered a message with the same emoji.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    pub emoji: String,
    pub count: u32,
    /// This account is one of them.
    pub mine: bool,
}

impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the text.
        f.write_str(match self {
            Self::Edited(_) => "Edited",
            Self::Revoked => "Revoked",
            Self::Reacted(_) => "Reacted",
        })
    }
}

/// A change to a message that already exists, and who asked for it. Only the
/// author of a message may change it: the archive checks `by` against the
/// message it has before doing anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageChange {
    pub chat: Jid,
    pub id: MessageId,
    /// Who asked for it.
    pub by: Jid,
    /// Whether that was this account (from here or from the phone).
    pub by_me: bool,
    pub change: Change,
}
