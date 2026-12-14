//! The Telegram channel: a personal account, through Telegram's own API.
//!
//! The account is the user's own. Telegram asks every program for the values of an
//! application registered with it (`api_id` and `api_hash`): a build that was given
//! them when compiled uses its own, and entering an account asks for none; a build
//! without them asks the user for theirs. They are never in the repository.
//!
//! Calls of two people, with voice and pictures, go as the official apps make them
//! (`call`). Secret chats and group calls are not part of it.

#![forbid(unsafe_code)]

mod act;
mod call;
mod convert;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod fixtures;
mod folders;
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
    /// With the application's values this build carries, when it carries any.
    pub fn new() -> Self {
        Self { shared: Arc::new(session::Shared::with(store::AppKeys::built_in())) }
    }
}

/// Whether this build carries the application's values, so that an account is entered
/// without asking the user for any.
pub fn has_built_in_app() -> bool {
    store::AppKeys::built_in().is_some()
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
