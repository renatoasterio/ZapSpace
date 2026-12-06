use std::fmt;

use serde::{Deserialize, Serialize};

use crate::AccountId;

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

/// What the user sees to tell their numbers apart.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountProfile {
    pub id: AccountId,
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
}

impl fmt::Debug for AccountProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountProfile")
            .field("id", &self.id)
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
}

impl fmt::Debug for PairingPrompt {
    // The payload is a pairing secret until it is scanned.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Qr(_) => f.write_str("Qr(<redacted>)"),
            Self::Code(_) => f.write_str("Code(<redacted>)"),
        }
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
    fn attention_states() {
        assert!(LinkState::LoggedOut.needs_attention());
        assert!(LinkState::Pairing(PairingPrompt::Code("ABCD-EFGH".into())).needs_attention());
        assert!(!LinkState::Online.needs_attention());
        assert!(!LinkState::Reconnecting { attempt: 3 }.needs_attention());
    }
}
