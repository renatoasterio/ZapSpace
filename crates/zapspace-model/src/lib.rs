//! Domain types shared by every ZapSpace crate.
//!
//! Nothing here knows about a protocol library, SQLite or a UI
//! toolkit, so each of those can change without touching this crate.
//!
//! Privacy by default: the `Debug` output of anything that carries a phone
//! number, a message body or a key is redacted, so a stray `{:?}` in a log line
//! cannot leak it.

mod account;
mod call;
mod channel;
mod chat;
mod ids;
pub mod markup;
mod media;
mod message;
mod paths;
mod secret;

pub use account::{
    AccountProfile, BlockReason, CodeVia, LinkState, LoginAsk, LoginInput, LoginProblem, LoginStep, PairingPrompt, Rgb,
    Unread,
};
pub use call::{CallOutcome, CallRecord};
pub use channel::{Capabilities, Channel};
pub use chat::{
    Chat, ChatFilter, ChatFlags, ChatMeta, Community, CommunityGroup, ContactInfo, Cursor, Folder, FolderRules,
    LinkPreview, MessagePage, Origin, SearchHit, StoredMessage, price_text,
};
pub use ids::{AccountId, Jid, MessageId, Timestamp};
pub use media::{FetchError, MediaInfo, MediaPart, OutgoingMedia, picture_size, sticker_sound_path};
pub use message::{
    Button, ButtonAction, Change, DeliveryStatus, Extra, Keyboard, Message, MessageChange, MessageKind, Once, Quote,
    Reaction, ReadTarget, Span, SpanStyle, card_parts, card_text,
};
pub use paths::AccountDirs;
pub use secret::{Secret, SecretKey};
