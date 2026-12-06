//! The encrypted message archive of one WhatsApp account.
//!
//! One account, one file: `archive.db`, a SQLCipher database opened with a raw
//! 256-bit key. Inside it live the chat list, the messages and a full-text
//! index (FTS5, accent-insensitive). Nothing here talks to the network.
//!
//! Concurrency: an [`Archive`] owns one writer and one reader connection in WAL
//! mode, so the UI can read while a history sync is being written. Every method
//! takes `&self`; share it with an `Arc`.
//!
//! Writes always go through a transaction per batch. Writing message by message
//! makes the first history sync an order of magnitude slower and wears the disk.
#![forbid(unsafe_code)]

mod archive;
mod error;
mod schema;
mod stickers;
mod text;

pub use archive::{
    Archive, ArchiveStats, DeletedChat, IngestOutcome, KeptAvatar, MediaCounts, MediaShelf, PendingMedia, PendingText,
    Reached, home_of,
};
pub use error::StoreError;
pub use stickers::{Added, MAX_STICKERS, StickerData, StickerEntry, StickerVault};
