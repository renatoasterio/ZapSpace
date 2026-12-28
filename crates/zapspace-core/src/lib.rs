//! The engine of ZapSpace, with no user interface in it.
//!
//! A [`Workspace`] owns every account. Each account is one actor task: it owns
//! the connection (through a [`zapspace_wa::Backend`]) and is the only writer
//! of the account's encrypted archive. The UI never touches those; it
//!
//! * reads the archive directly (reads never wait for writes),
//! * calls the small, non-blocking methods of [`AccountHandle`] to act,
//! * listens to [`Event`]s, which carry identifiers and never message text,
//! * tells the engine what the user is looking at with [`Workspace::set_focus`].
//!
//! What the engine decides on its own, so that every UI behaves the same:
//!
//! * Every account stays connected in the background. Only the one on screen
//!   appears online; the others stay quiet so their phones keep notifying.
//! * A message that arrives in the chat on screen is read at once; one that
//!   arrives anywhere else is counted and, unless the chat is muted or
//!   archived, becomes a [`Event::Notify`]. Old history never notifies.
//! * Texts are stored as pending before they are sent, so nothing typed is lost
//!   when the network is not there; they go out when the account is online.
//! * A crashed or unreachable account is restarted with an exponential back-off,
//!   and one account's failure never touches another.
#![forbid(unsafe_code)]

mod account;
mod backoff;
mod dirs;
mod error;
mod event;
mod keys;
mod registry;
mod shelf;
mod status;
mod viewing;
mod workspace;

pub use account::{AccountHandle, FolderChange, STORY_LIFE, Timing};
pub use backoff::{Backoff, BackoffConfig};
pub use dirs::default_data_dir;
pub use error::CoreError;
pub use event::{Event, Focus, Problem};
#[cfg(windows)]
pub use keys::CredentialManagerKeys;
#[cfg(target_os = "macos")]
pub use keys::KeychainKeys;
#[cfg(target_os = "linux")]
pub use keys::SecretServiceKeys;
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub use keys::SystemKeys;
pub use keys::{KeyError, KeyProvider, Purpose, StaticKeys, derive as derive_key};
pub use registry::AccountRecord;
pub use status::{StatusReach, StatusRule};
pub use workspace::{Backends, Failed, Workspace, WorkspaceConfig};
