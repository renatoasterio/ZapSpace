//! The calls of an account, as its history keeps them.

use crate::{Jid, Timestamp};

/// How a call ended, as the history of calls tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CallOutcome {
    /// The two sides talked.
    Answered,
    /// It rang and nobody answered.
    Missed,
    /// Who was called said no.
    Declined,
    /// Who called gave up before it was answered.
    Cancelled,
    /// It could not be made, or its connection was lost.
    Failed,
}

impl CallOutcome {
    /// The number this outcome is kept as.
    pub const fn code(self) -> i64 {
        match self {
            Self::Answered => 0,
            Self::Missed => 1,
            Self::Declined => 2,
            Self::Cancelled => 3,
            Self::Failed => 4,
        }
    }

    /// The outcome kept as `code`; what is not known is taken as a call that failed.
    pub const fn from_code(code: i64) -> Self {
        match code {
            0 => Self::Answered,
            1 => Self::Missed,
            2 => Self::Declined,
            3 => Self::Cancelled,
            _ => Self::Failed,
        }
    }
}

/// One call, received or placed, in the history of an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRecord {
    /// The call's own id on the service: the same however the call is heard of, so that
    /// the same call told twice is kept once.
    pub id: String,
    /// The chat of the call: the person, or the group whose call it was.
    pub chat: Jid,
    /// The account placed it.
    pub outgoing: bool,
    pub video: bool,
    pub group: bool,
    /// When it started.
    pub at: Timestamp,
    /// How long the two sides talked, in seconds; 0 when they did not.
    pub seconds: u32,
    pub outcome: CallOutcome,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outcome_is_kept_as_a_number_and_read_back() {
        for outcome in [
            CallOutcome::Answered,
            CallOutcome::Missed,
            CallOutcome::Declined,
            CallOutcome::Cancelled,
            CallOutcome::Failed,
        ] {
            assert_eq!(CallOutcome::from_code(outcome.code()), outcome);
        }
        assert_eq!(CallOutcome::from_code(99), CallOutcome::Failed);
    }
}
