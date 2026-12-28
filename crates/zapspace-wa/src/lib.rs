//! The seam between ZapSpace and whatever speaks to a messaging service.
//!
//! The contract was written for WhatsApp and carries its vocabulary, but nothing
//! in it needs WhatsApp: another channel implements [`Backend`] in a crate of its
//! own, answers what it supports and refuses the rest at once.
//!
//! The rest of the program only knows the [`Backend`] trait: "start a
//! connection for this account and give me a channel of [`Event`]s and a
//! channel for [`Command`]s". Two things implement it:
//!
//! * [`mock::MockBackend`], an in-memory WhatsApp used by the tests and by
//!   `zapspace demo`. It can play the phone, the network and the server.
//! * `whatsapp::WhatsAppBackend` (feature `whatsapp`), which drives the
//!   `whatsapp-rust` library.
//!
//! Keeping the protocol library behind this seam means a change in its API, or
//! a switch to another library, touches one module.
#![forbid(unsafe_code)]

mod backend;
pub mod mock;
#[cfg(feature = "whatsapp")]
pub mod whatsapp;

/// Tells whether the record kept with a message is of one that was sent on from another
/// conversation, when this build speaks WhatsApp; `None` when it does not, and cannot read
/// such a record.
pub fn forwarded_reader() -> Option<fn(&[u8]) -> bool> {
    #[cfg(feature = "whatsapp")]
    {
        Some(whatsapp::raw_is_forwarded)
    }
    #[cfg(not(feature = "whatsapp"))]
    {
        None
    }
}

/// Reads the words of a message from the record kept with it; `None` while it cannot.
pub type WordsReader = fn(&[u8]) -> Option<String>;

/// Gives the words of a message kept as one this app could not show, when this build
/// speaks WhatsApp and now can show it; `None` when it does not speak WhatsApp.
pub fn words_reader() -> Option<WordsReader> {
    #[cfg(feature = "whatsapp")]
    {
        Some(whatsapp::raw_words)
    }
    #[cfg(not(feature = "whatsapp"))]
    {
        None
    }
}

/// Tells whether the record kept with a message this app could not show is of no message at
/// all, when this build speaks WhatsApp; `None` when it does not.
pub fn nothing_reader() -> Option<fn(&[u8]) -> bool> {
    #[cfg(feature = "whatsapp")]
    {
        Some(whatsapp::raw_is_nothing)
    }
    #[cfg(not(feature = "whatsapp"))]
    {
        None
    }
}

/// Tells, from the record kept with a photo or a video, the id of the message it is the
/// sharp copy of, when this build speaks WhatsApp; `None` when it does not.
pub fn sharper_reader() -> Option<WordsReader> {
    #[cfg(feature = "whatsapp")]
    {
        Some(whatsapp::raw_sharper_of)
    }
    #[cfg(not(feature = "whatsapp"))]
    {
        None
    }
}

pub use backend::{
    AccountContext, AccountSettings, Backend, Blocked, BotCommand, ButtonAnswer, CALL_FRAME, CALL_RATE, CallAudio,
    CallNotice, CallPerson, CallState, CallVideo, CameraUnit, CatalogItem, CatalogRefusal, Command, Committed, Event,
    FavoriteSticker, FetchOf, GroupChange, GroupEnd, GroupInfo, GroupMember, GroupRefusal, LastMessage, PrivacyKind,
    PrivacyRule, Profile, Reply, SendRefusal, Session, SettingChange, Sponsored, StatusAudience, VideoFormat,
    VideoUnit,
};
