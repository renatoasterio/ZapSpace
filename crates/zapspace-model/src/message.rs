use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Jid, LinkPreview, MediaInfo, MessageId, Timestamp};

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
    /// What else the service said of it, for the services that say more: how its
    /// words are dressed, the buttons under it, how many saw it.
    #[serde(default)]
    pub extra: Option<Extra>,
}

impl Message {
    /// Where it stands as something to be seen a single time, when it is one.
    pub fn once(&self) -> Option<Once> {
        self.extra.as_ref().and_then(|extra| extra.once)
    }

    /// Whether its attachment can be opened here, this one time: it came from somebody
    /// else and was not opened yet.
    pub fn can_open_once(&self) -> bool {
        !self.from_me && self.once() == Some(Once::Sealed) && self.kind.has_media()
    }
}

/// What a message carries beyond its words and its attachment. Kept as one small
/// JSON text beside the message; what is empty is not written.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extra {
    /// How stretches of the text are dressed, in the order they start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<Span>,
    /// The buttons shown under the message, row by row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<Vec<Button>>,
    /// What the message does to the keyboard of ready answers over the text box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard: Option<Keyboard>,
    /// How many times it was seen, for a post of a channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub views: Option<u32>,
    /// The topic it belongs to, in a group that has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// Who signed a post of a channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// The page of the web address in the words, shown as a card with them: what came
    /// with the message, or what was shown to whoever wrote it before it was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Box<LinkPreview>>,
    /// The words go out without the page of their address: whoever wrote them said so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bare_link: bool,
    /// Its attachment is to be seen a single time: where that stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub once: Option<Once>,
}

/// A photo, a video or a voice note that whoever sent it lets be opened one time only.
/// Nothing of it is shown in the conversation: not a preview, not its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Once {
    /// Not opened yet. One we sent stays like this: only who receives it opens it.
    Sealed,
    /// Opened here: its file and the keys to it are gone.
    Opened,
    /// It never reached this device: the service only hands it to the phone.
    Elsewhere,
}

impl Extra {
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
            && self.buttons.is_empty()
            && self.keyboard.is_none()
            && self.views.is_none()
            && self.topic.is_none()
            && self.signature.is_none()
            && self.link.is_none()
            && !self.bare_link
            && self.once.is_none()
    }

    /// `None` when there is nothing to keep.
    pub fn or_none(self) -> Option<Self> {
        (!self.is_empty()).then_some(self)
    }
}

impl fmt::Debug for Extra {
    // Button labels and link addresses are message content.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Extra")
            .field("spans", &self.spans.len())
            .field("button_rows", &self.buttons.len())
            .field("views", &self.views)
            .finish_non_exhaustive()
    }
}

/// A stretch of a message's text and how it is shown. `start` and `len` count bytes of
/// the text as it is kept (UTF-8), and both fall between characters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: u32,
    pub len: u32,
    pub style: SpanStyle,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpanStyle {
    Bold,
    Italic,
    Underline,
    Strike,
    /// Fixed-width, inside a line.
    Code,
    /// Fixed-width, a block of its own.
    Pre,
    /// Hidden until it is clicked.
    Spoiler,
    Quote,
    /// The words open this address, which they do not show.
    Link(String),
    /// The words are a name chosen on the service ("@name"), a command for a program
    /// ("/start") or an address: something to click that is what it says.
    Mention,
    Command,
    Url,
}

impl fmt::Debug for SpanStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bold => "Bold",
            Self::Italic => "Italic",
            Self::Underline => "Underline",
            Self::Strike => "Strike",
            Self::Code => "Code",
            Self::Pre => "Pre",
            Self::Spoiler => "Spoiler",
            Self::Quote => "Quote",
            Self::Link(_) => "Link",
            Self::Mention => "Mention",
            Self::Command => "Command",
            Self::Url => "Url",
        })
    }
}

/// One button of a message, or of the keyboard of ready answers.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Button {
    pub text: String,
    pub action: ButtonAction,
}

impl fmt::Debug for Button {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Button({})", self.action.name())
    }
}

/// What pressing a button does.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ButtonAction {
    /// Tells the program which button it was, with these bytes; the program answers
    /// with a notice, or by changing the message.
    Callback(Vec<u8>),
    /// Opens an address in the browser.
    Url(String),
    /// Sends the button's own words as a message.
    Say,
    /// Something this app does not do (a mini app, a payment, a game): it is shown
    /// and cannot be pressed.
    Unsupported,
}

impl ButtonAction {
    fn name(&self) -> &'static str {
        match self {
            Self::Callback(_) => "callback",
            Self::Url(_) => "url",
            Self::Say => "say",
            Self::Unsupported => "unsupported",
        }
    }
}

/// What a message does to the keyboard of ready answers of its chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Keyboard {
    /// Shows these rows over the text box.
    Show {
        rows: Vec<Vec<Button>>,
        /// It goes away once one of its buttons is pressed.
        once: bool,
    },
    /// Takes away the one that was there.
    Hide,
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
    /// The conversation the answered message is in, when it is not the one the answer
    /// is in: a message of a group answered in the chat with whoever wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Jid>,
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
            origin: None,
        }
    }

    /// A quote of `message` for an answer that goes to another conversation than the
    /// one it is in: the answer says where the message is.
    pub fn from_elsewhere(message: &Message) -> Self {
        Self { origin: Some(message.chat.clone()), ..Self::of(message) }
    }

    /// Whether `message` can be answered in the chat with whoever wrote it alone: it is of
    /// somebody else, in a group. Not one of this account, not in a chat that already is
    /// of two, not in a channel, where nobody is written to.
    pub fn can_go_private(message: &Message) -> bool {
        !message.from_me
            && message.chat.is_group()
            && message.sender.is_person()
            && !matches!(message.kind, MessageKind::System | MessageKind::Revoked)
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

/// What the author of a message did to it after sending it.
#[derive(Clone, PartialEq, Eq)]
pub enum Change {
    /// The text (or the caption) is now this.
    Edited(String),
    /// It was taken back, for everyone.
    Revoked,
    /// The account took it out of its own copy of the chat, whoever wrote it: the
    /// others keep theirs. Nothing of it stays here, not even a mark.
    Removed,
    /// Somebody (not necessarily the author) answered it with an emoji, or, with `None`,
    /// took their emoji back. One person has one reaction on a message.
    Reacted(Option<String>),
    /// The service says what the message is now: its words and what comes with them
    /// (see [`Extra`]), which replace what was kept. `edited` is whether the author
    /// changed it; a program moving its own buttons does not count.
    Rewritten { text: Option<String>, extra: Option<Extra>, edited: bool },
    /// The service says how the message is answered now, as totals: they replace
    /// every reaction kept for it.
    ReactionsSet(Vec<Reaction>),
    /// The service says how many saw it.
    Seen(u32),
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
            Self::Removed => "Removed",
            Self::Reacted(_) => "Reacted",
            Self::Rewritten { .. } => "Rewritten",
            Self::ReactionsSet(_) => "ReactionsSet",
            Self::Seen(_) => "Seen",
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
    fn what_comes_with_a_message_is_written_without_what_is_empty() {
        assert!(Extra::default().is_empty() && Extra::default().or_none().is_none());
        let seen = Extra { views: Some(1200), ..Extra::default() };
        assert_eq!(serde_json::to_string(&seen).unwrap(), r#"{"views":1200}"#);
        let dressed = Extra {
            spans: vec![Span { start: 0, len: 4, style: SpanStyle::Bold }],
            buttons: vec![vec![Button { text: "Sim".into(), action: ButtonAction::Callback(vec![1, 2]) }]],
            keyboard: Some(Keyboard::Hide),
            ..Extra::default()
        };
        let text = serde_json::to_string(&dressed).unwrap();
        assert_eq!(serde_json::from_str::<Extra>(&text).unwrap(), dressed);
        assert_eq!(serde_json::from_str::<Extra>("{}").unwrap(), Extra::default());
    }

    #[test]
    fn the_page_of_an_address_is_kept_with_the_message_and_so_is_leaving_it_out() {
        let page = LinkPreview {
            url: "https://exemplo.com.br".into(),
            title: "Exemplo".into(),
            description: None,
            thumbnail: Some(vec![0xff, 0xd8, 0xff]),
            size: None,
        };
        let with = Extra { link: Some(Box::new(page)), ..Extra::default() };
        assert!(!with.is_empty());
        let text = serde_json::to_string(&with).unwrap();
        assert_eq!(text, r#"{"link":{"url":"https://exemplo.com.br","title":"Exemplo","thumbnail":"/9j/"}}"#);
        assert_eq!(serde_json::from_str::<Extra>(&text).unwrap(), with);

        let without = Extra { bare_link: true, ..Extra::default() };
        assert!(!without.is_empty());
        assert_eq!(serde_json::to_string(&without).unwrap(), r#"{"bare_link":true}"#);
        assert_eq!(serde_json::from_str::<Extra>(r#"{"bare_link":true}"#).unwrap(), without);
    }

    fn said(chat: &str, sender: &str, from_me: bool, kind: MessageKind) -> Message {
        Message {
            id: MessageId::new("G1"),
            chat: Jid::new(chat),
            sender: Jid::new(sender),
            sender_name: None,
            from_me,
            timestamp: Timestamp::from_secs(1),
            kind,
            text: Some("quem leva o bolo?".into()),
            status: DeliveryStatus::Delivered,
            edited: false,
            forwarded: false,
            media: None,
            raw: None,
            quote: None,
            extra: None,
        }
    }

    #[test]
    fn only_what_somebody_else_wrote_in_a_group_is_answered_in_private() {
        const ANA: &str = "5511988887777@s.whatsapp.net";
        let group = "120363000000000001@g.us";
        assert!(Quote::can_go_private(&said(group, ANA, false, MessageKind::Text)));
        assert!(Quote::can_go_private(&said(group, "77001122334455@lid", false, MessageKind::Image)));
        assert!(Quote::can_go_private(&said("4001@chat.tg", "42@user.tg", false, MessageKind::Text)));
        assert!(Quote::can_go_private(&said("900.7@topic.tg", "42@user.tg", false, MessageKind::Text)));
        // Mine, a chat of two, a channel, a post signed by the group itself, a notice.
        assert!(!Quote::can_go_private(&said(group, ANA, true, MessageKind::Text)));
        assert!(!Quote::can_go_private(&said(ANA, ANA, false, MessageKind::Text)));
        assert!(!Quote::can_go_private(&said("55@channel.tg", "55@channel.tg", false, MessageKind::Text)));
        assert!(!Quote::can_go_private(&said("1@newsletter", "1@newsletter", false, MessageKind::Text)));
        assert!(!Quote::can_go_private(&said("900@super.tg", "900@super.tg", false, MessageKind::Text)));
        assert!(!Quote::can_go_private(&said(group, ANA, false, MessageKind::System)));
        assert!(!Quote::can_go_private(&said(group, ANA, false, MessageKind::Revoked)));
    }

    #[test]
    fn a_quote_for_another_conversation_says_where_the_message_is() {
        let asked = said("120363000000000001@g.us", "5511988887777@s.whatsapp.net", false, MessageKind::Text);
        assert_eq!(Quote::of(&asked).origin, None);
        let quote = Quote::from_elsewhere(&asked);
        assert_eq!(quote.origin, Some(asked.chat.clone()));
        assert_eq!(
            (quote.id.clone(), quote.sender.clone(), quote.text.as_str()),
            (asked.id, asked.sender, "quem leva o bolo?")
        );
        // One kept before there was such a thing is of the conversation itself.
        let old = r#"{"id":"G1","sender":"5511988887777@s.whatsapp.net","kind":"Text","text":"oi"}"#;
        assert_eq!(serde_json::from_str::<Quote>(old).unwrap().origin, None);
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
            extra: Some(Extra {
                buttons: vec![vec![Button { text: "senha do cofre".into(), action: ButtonAction::Say }]],
                spans: vec![Span { start: 0, len: 5, style: SpanStyle::Link("https://banco.example/senha".into()) }],
                ..Extra::default()
            }),
        };
        let shown = format!("{message:?}");
        assert!(!shown.contains("cofre") && !shown.contains("banco"));
        assert!(!shown.contains("senha"));
        assert!(!shown.contains("Maria"));
        assert!(shown.contains("text_len"));
    }
}
