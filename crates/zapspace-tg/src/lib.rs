//! The Telegram channel: a personal account, through Telegram's own API.
//!
//! The account is the user's own, entered with the values of an application the user
//! registered with Telegram (`api_id` and `api_hash`): nothing of the kind is built
//! into the program. Secret chats and calls are not part of it.

#![forbid(unsafe_code)]

mod act;
mod convert;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod fixtures;
mod login;
mod media;
mod peers;
mod send;
mod session;
#[cfg(test)]
mod session_tests;
mod store;
mod sync;
mod updates;
mod wire;

use std::sync::Arc;

use tokio::sync::mpsc;
use zapspace_wa::{AccountContext, Backend, Session};

pub use store::StoreError;

/// Connects accounts to Telegram.
#[derive(Default)]
pub struct TelegramBackend {
    shared: Arc<session::Shared>,
}

impl TelegramBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Backend for TelegramBackend {
    fn start(&self, context: AccountContext) -> Session {
        let (commands, heard) = mpsc::channel(256);
        let (told, events) = mpsc::channel(256);
        let dial = |store, api_id| Arc::new(wire::Live::open(store, api_id));
        let task = tokio::spawn(session::run(context, Arc::clone(&self.shared), dial, heard, told));
        Session { commands, events, task }
    }
}
