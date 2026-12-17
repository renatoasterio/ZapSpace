use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{AccountId, Channel};

/// A colour, kept as `#RRGGBB` on disk so the registry file stays readable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    pub fn from_hex(value: &str) -> Option<Self> {
        let digits = value.strip_prefix('#')?;
        if digits.len() != 6 || !digits.is_ascii() {
            return None;
        }
        let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&digits[range], 16).ok();
        Some(Self(channel(0..2)?, channel(2..4)?, channel(4..6)?))
    }
}

impl From<Rgb> for String {
    fn from(color: Rgb) -> Self {
        color.to_hex()
    }
}

impl TryFrom<String> for Rgb {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::from_hex(&value).ok_or_else(|| format!("not a #RRGGBB colour: {value}"))
    }
}

/// What the user sees to tell their accounts apart.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountProfile {
    pub id: AccountId,
    /// The service this account talks to.
    pub channel: Channel,
    /// Chosen by the user, for example "Empresa".
    pub label: String,
    pub color: Rgb,
    /// Digits only, once the protocol told us.
    pub phone: Option<String>,
    /// The name this number shows to others.
    pub push_name: Option<String>,
    /// Whether the number is a WhatsApp Business account.
    pub business: bool,
    /// The sound a message to this number makes, by the word the window knows it by;
    /// `None` for the window's usual one.
    pub sound: Option<String>,
    /// Whether what is said in the voice notes and audios that arrive is written down
    /// by itself, where the window can do it.
    pub transcribe: bool,
    /// Whether the messages that arrive for this number are not told of: no banner and no
    /// sound. They arrive and count as unread all the same.
    pub quiet: bool,
    /// The address the account writes under, once the service told it. `None` on a
    /// service where it is the phone number's.
    pub address: Option<crate::Jid>,
}

impl AccountProfile {
    /// The address this account's own messages are kept under, when it is known.
    pub fn own_address(&self) -> Option<crate::Jid> {
        self.address
            .clone()
            .or_else(|| self.phone.as_ref().map(|phone| crate::Jid::new(format!("{phone}@s.whatsapp.net"))))
    }
}

impl fmt::Debug for AccountProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountProfile")
            .field("id", &self.id)
            .field("channel", &self.channel)
            .field("label", &self.label)
            .field("business", &self.business)
            .finish_non_exhaustive()
    }
}

/// What the user must do to link the number.
#[derive(Clone, PartialEq, Eq)]
pub enum PairingPrompt {
    /// Text to render as a QR code and scan from the phone.
    Qr(String),
    /// Eight characters to type on the phone.
    Code(String),
    /// Something to type here, for a service that is entered step by step. It is
    /// answered with a [`LoginInput`].
    Ask(LoginAsk),
}

impl fmt::Debug for PairingPrompt {
    // The payload is a pairing secret until it is scanned.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Qr(_) => f.write_str("Qr(<redacted>)"),
            Self::Code(_) => f.write_str("Code(<redacted>)"),
            Self::Ask(ask) => write!(f, "Ask({:?})", ask.step.name()),
        }
    }
}

/// One step of entering an account, and what went wrong with the last answer to it.
#[derive(Clone, PartialEq, Eq)]
pub struct LoginAsk {
    pub step: LoginStep,
    pub problem: Option<LoginProblem>,
    /// The answer is on its way to the service: nothing to type until it says something.
    pub busy: bool,
}

impl fmt::Debug for LoginAsk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginAsk")
            .field("step", &self.step)
            .field("problem", &self.problem)
            .field("busy", &self.busy)
            .finish()
    }
}

impl fmt::Debug for LoginStep {
    // The number a code went to and the reminder of a password are the user's own.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl LoginAsk {
    pub fn new(step: LoginStep) -> Self {
        Self { step, problem: None, busy: false }
    }

    #[must_use]
    pub fn with(mut self, problem: LoginProblem) -> Self {
        self.problem = Some(problem);
        self
    }
}

/// What the service wants to know next.
#[derive(Clone, PartialEq, Eq)]
pub enum LoginStep {
    /// The two values that say which application is asking, which the user gets from
    /// the service itself.
    Credentials,
    /// The phone number of the account, with the country code.
    Phone,
    /// The code the service has just sent.
    Code {
        /// The number it was sent for, as it was typed.
        sent_to: String,
        via: CodeVia,
        /// How many characters it has, when the service says.
        length: Option<u8>,
    },
    /// The password of an account that asks for one after the code.
    Password {
        /// What the user wrote to remember it by.
        hint: Option<String>,
    },
}

impl LoginStep {
    /// A word for the step that tells nothing of what was typed, for the logs.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Credentials => "credentials",
            Self::Phone => "phone",
            Self::Code { .. } => "code",
            Self::Password { .. } => "password",
        }
    }
}

/// How a login code travels to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeVia {
    /// As a message in the service's own app, on a device already in the account.
    App,
    Sms,
    /// A phone call that reads it, or whose number holds it.
    Call,
    Email,
    Other,
}

/// Why the last answer of a login was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginProblem {
    /// The application's values are not ones the service knows.
    BadCredentials,
    /// Not a phone number of the service.
    BadPhone,
    /// The number was banned by the service.
    Banned,
    WrongCode,
    /// The code is no longer good: a new one has to be asked.
    ExpiredCode,
    WrongPassword,
    /// Too many tries: nothing is accepted for this many seconds.
    Wait(u32),
    /// The code shown was not scanned, or the service did not take it.
    QrFailed,
    /// The service could not be reached, or said something unexpected.
    Failed,
}

/// What the user typed in answer to a [`LoginAsk`], or chose on its screen.
#[derive(Clone, PartialEq, Eq)]
pub enum LoginInput {
    /// The application's values, as `id:hash`.
    Credentials(crate::Secret),
    Phone(String),
    Code(crate::Secret),
    Password(crate::Secret),
    /// Show a code to scan instead.
    UseQr,
    /// Ask for the phone number instead.
    UsePhone,
    /// Go back to the first step and forget what was typed.
    StartOver,
}

impl fmt::Debug for LoginInput {
    // Never what was typed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Credentials(_) => "Credentials",
            Self::Phone(_) => "Phone",
            Self::Code(_) => "Code",
            Self::Password(_) => "Password",
            Self::UseQr => "UseQr",
            Self::UsePhone => "UsePhone",
            Self::StartOver => "StartOver",
        })
    }
}

/// Why an account is stuck and will not retry by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// WhatsApp restricted the number for a while.
    TemporaryBan,
    /// The protocol library is too old for the current WhatsApp.
    ClientOutdated,
    /// Anything else, with a short non-sensitive description.
    Other(String),
}

/// Where an account's connection stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// Not linked to a phone yet and not asking to be.
    NotLinked,
    /// Waiting for the user to scan or type something on the phone.
    Pairing(PairingPrompt),
    Connecting,
    Online,
    /// The connection dropped and a new attempt is scheduled.
    Reconnecting {
        attempt: u32,
    },
    /// The link was revoked from the phone. Needs pairing again.
    LoggedOut,
    Blocked(BlockReason),
    /// Deliberately disconnected.
    Stopped,
}

impl LinkState {
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Online)
    }

    /// Whether the user has to act for this account to work again.
    pub fn needs_attention(&self) -> bool {
        matches!(self, Self::NotLinked | Self::Pairing(_) | Self::LoggedOut | Self::Blocked(_))
    }
}

/// Unread totals of one account, as the tab badge shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unread {
    /// Chats with something unread, not counting muted or archived ones.
    pub chats: u32,
    /// Unread messages inside those chats.
    pub messages: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_round_trips_through_hex() {
        let green = Rgb(0x25, 0xd3, 0x66);
        assert_eq!(green.to_hex(), "#25d366");
        assert_eq!(Rgb::from_hex("#25d366"), Some(green));
        assert_eq!(Rgb::from_hex("25d366"), None);
        assert_eq!(Rgb::from_hex("#25d36"), None);
        assert_eq!(Rgb::from_hex("#zzzzzz"), None);
        assert_eq!(Rgb::from_hex("#é1234"), None);
    }

    #[test]
    fn pairing_secret_is_not_printed() {
        let state = LinkState::Pairing(PairingPrompt::Qr("2@secret-key,more".into()));
        assert!(!format!("{state:?}").contains("secret"));
    }

    #[test]
    fn a_login_step_is_printed_by_its_name_and_never_by_what_was_typed() {
        let step = LoginStep::Code { sent_to: "5511999998888".into(), via: CodeVia::App, length: Some(5) };
        let state = LinkState::Pairing(PairingPrompt::Ask(LoginAsk::new(step).with(LoginProblem::WrongCode)));
        let shown = format!("{state:?}");
        assert!(shown.contains("code") && !shown.contains("99999"));
        assert!(state.needs_attention());
        let typed = [
            LoginInput::Credentials(crate::Secret::new("12345:0123456789abcdef0123456789abcdef")),
            LoginInput::Phone("5511999998888".into()),
            LoginInput::Code(crate::Secret::new("54321")),
            LoginInput::Password(crate::Secret::new("hunter2")),
        ];
        let shown = format!("{typed:?}");
        for secret in ["12345", "abcdef", "99999", "54321", "hunter2"] {
            assert!(!shown.contains(secret));
        }
    }

    #[test]
    fn attention_states() {
        assert!(LinkState::LoggedOut.needs_attention());
        assert!(LinkState::Pairing(PairingPrompt::Code("ABCD-EFGH".into())).needs_attention());
        assert!(!LinkState::Online.needs_attention());
        assert!(!LinkState::Reconnecting { attempt: 3 }.needs_attention());
    }
}
