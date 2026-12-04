//! Domain types shared by every ZapSpace crate.
//!
//! Nothing here knows about the WhatsApp protocol library, SQLite or a UI
//! toolkit, so each of those can change without touching this crate.
//!
//! Privacy by default: the `Debug` output of anything that carries a phone
//! number, a message body or a key is redacted, so a stray `{:?}` in a log line
//! cannot leak it.

mod account;
mod chat;
mod ids;
mod media;
mod message;
mod paths;
mod secret;

pub use account::{AccountProfile, BlockReason, LinkState, PairingPrompt, Rgb, Unread};
pub use chat::{
    Chat, ChatFilter, ChatMeta, ContactInfo, Cursor, LinkPreview, MessagePage, Origin, SearchHit, StoredMessage,
};
pub use ids::{AccountId, Jid, MessageId, Timestamp};
pub use media::{FetchError, MediaInfo, MediaPart, OutgoingMedia, sticker_sound_path};
pub use message::{
    Change, DeliveryStatus, Message, MessageChange, MessageKind, Quote, Reaction, ReadTarget, card_parts, card_text,
};
pub use paths::AccountDirs;
pub use secret::SecretKey;
