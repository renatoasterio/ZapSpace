//! The seam between ZapSpace and whatever speaks WhatsApp.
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

pub use backend::{
    AccountContext, AccountSettings, Backend, Blocked, CALL_FRAME, CALL_RATE, CallAudio, CallNotice, CallPerson,
    CallState, CallVideo, CameraUnit, Command, Committed, Event, FetchOf, GroupEnd, GroupMember, LastMessage,
    PrivacyKind, PrivacyRule, Profile, Reply, Session, SettingChange, StatusAudience, VideoUnit,
};
