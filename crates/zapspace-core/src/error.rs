use thiserror::Error;
use zapspace_store::StoreError;

use crate::keys::KeyError;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("storage: {0}")]
    Store(#[from] StoreError),

    #[error("could not {what}: {source}")]
    Io { what: &'static str, source: std::io::Error },

    /// The account list is damaged or from a newer version. It is never
    /// silently replaced: that would hide every account from the user.
    #[error("the account list is unusable: {0}")]
    Registry(String),

    #[error(transparent)]
    Keys(#[from] KeyError),

    #[error("there is no such account")]
    NoSuchAccount,

    /// The account is of a channel this build was not given a backend for.
    #[error("this version cannot open accounts of that kind")]
    NoSuchChannel,
}

impl CoreError {
    pub(crate) fn io(what: &'static str, source: std::io::Error) -> Self {
        Self::Io { what, source }
    }
}
