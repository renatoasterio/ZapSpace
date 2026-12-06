//! Where the keys come from.
//!
//! One 256-bit master key is kept in the operating system's secret store. From
//! it, HKDF derives an independent key for every account and purpose, so
//! leaking one account's key says nothing about another's, and nothing but the
//! master key has to be stored.

use hkdf::Hkdf;
use sha2::Sha256;
use thiserror::Error;
use zapspace_model::{AccountId, SecretKey};

#[derive(Debug, Error)]
pub enum KeyError {
    #[error("the secret store refused: {0}")]
    SecretStore(String),
    #[error("the stored master key is damaged")]
    Damaged,
}

/// Supplies the master key. Implementations decide where it lives.
pub trait KeyProvider: Send + Sync + 'static {
    /// The master key, created on first use.
    fn master_key(&self) -> Result<SecretKey, KeyError>;
}

/// What a derived key protects. Adding a purpose never changes the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// `archive.db`: our messages.
    Archive,
    /// `device.db`: the protocol library's identity and Signal sessions.
    Device,
}

impl Purpose {
    const fn label(self) -> &'static [u8] {
        match self {
            Self::Archive => b"archive",
            Self::Device => b"device",
        }
    }
}

/// The key for one account and purpose.
pub fn derive(master: &SecretKey, account: AccountId, purpose: Purpose) -> SecretKey {
    let hkdf = Hkdf::<Sha256>::new(Some(b"zapspace key derivation v1"), master.as_bytes());
    let mut info = Vec::with_capacity(64);
    info.extend_from_slice(purpose.label());
    info.push(0);
    info.extend_from_slice(account.to_string().as_bytes());
    let mut key = [0u8; 32];
    hkdf.expand(&info, &mut key).expect("32 bytes is a valid HKDF-SHA256 output length");
    SecretKey::from_bytes(key)
}

/// The key of the sticker library, which belongs to the workspace and not to an
/// account. Its label is one no account's key can have.
pub fn derive_stickers(master: &SecretKey) -> SecretKey {
    let hkdf = Hkdf::<Sha256>::new(Some(b"zapspace key derivation v1"), master.as_bytes());
    let mut key = [0u8; 32];
    hkdf.expand(b"stickers\0workspace", &mut key).expect("32 bytes is a valid HKDF-SHA256 output length");
    SecretKey::from_bytes(key)
}

/// A fixed key, for tests and for `zapspace demo`. Never use it for real data.
pub struct StaticKeys(SecretKey);

impl StaticKeys {
    pub fn new(key: SecretKey) -> Self {
        Self(key)
    }

    /// A key that exists only for this process.
    pub fn ephemeral() -> Self {
        let mut bytes = [0u8; 32];
        for chunk in bytes.chunks_mut(16) {
            chunk.copy_from_slice(uuid_bytes().as_slice());
        }
        Self(SecretKey::from_bytes(bytes))
    }
}

fn uuid_bytes() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    for byte in &mut bytes {
        *byte = fastrand::u8(..);
    }
    bytes
}

impl KeyProvider for StaticKeys {
    fn master_key(&self) -> Result<SecretKey, KeyError> {
        Ok(self.0.clone())
    }
}

#[cfg(target_os = "macos")]
pub use keychain::KeychainKeys;

/// The key store of the system the program runs on, the one every ZapSpace program
/// shares: the Keychain on macOS, the Credential Manager on Windows, the desktop's
/// keyring (Secret Service) on Linux.
#[cfg(target_os = "macos")]
pub type SystemKeys = KeychainKeys;

#[cfg(windows)]
pub use credentials::CredentialManagerKeys;

#[cfg(windows)]
pub type SystemKeys = CredentialManagerKeys;

#[cfg(target_os = "linux")]
pub use secret_service::SecretServiceKeys;

#[cfg(target_os = "linux")]
pub type SystemKeys = SecretServiceKeys;

#[cfg(target_os = "macos")]
mod keychain {
    use security_framework::passwords::{get_generic_password, set_generic_password};

    use super::*;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    /// Keeps the master key in the user's login Keychain, as a generic
    /// password. macOS may ask for permission the first time a rebuilt,
    /// differently signed binary reads it.
    pub struct KeychainKeys {
        service: String,
        account: String,
    }

    impl KeychainKeys {
        pub fn new(service: &str, account: &str) -> Self {
            Self { service: service.to_owned(), account: account.to_owned() }
        }

        /// The item every ZapSpace program shares: the command line and the
        /// window must open the same data, so they must ask for the same key.
        pub fn for_app() -> Self {
            Self::new("ZapSpace", "master-key")
        }
    }

    impl KeyProvider for KeychainKeys {
        fn master_key(&self) -> Result<SecretKey, KeyError> {
            match get_generic_password(&self.service, &self.account) {
                Ok(bytes) => {
                    let bytes: [u8; 32] = bytes.try_into().map_err(|_| KeyError::Damaged)?;
                    Ok(SecretKey::from_bytes(bytes))
                }
                Err(error) if error.code() == NOT_FOUND => {
                    let fresh = StaticKeys::ephemeral().0;
                    set_generic_password(&self.service, &self.account, fresh.as_bytes())
                        .map_err(|error| KeyError::SecretStore(error.to_string()))?;
                    Ok(fresh)
                }
                Err(error) => Err(KeyError::SecretStore(error.to_string())),
            }
        }
    }
}

#[cfg(windows)]
mod credentials {
    use std::collections::HashMap;
    use std::sync::Arc;

    use keyring_core::{CredentialStore, Entry, Error};

    use super::*;

    /// Keeps the master key in the Windows Credential Manager, as a generic credential
    /// of the signed-in user. It stays on this computer: `Local` persistence, so a
    /// roaming domain profile never carries it to another machine.
    pub struct CredentialManagerKeys {
        service: String,
        account: String,
    }

    impl CredentialManagerKeys {
        pub fn new(service: &str, account: &str) -> Self {
            Self { service: service.to_owned(), account: account.to_owned() }
        }

        /// The item every ZapSpace program shares: the command line and the
        /// window must open the same data, so they must ask for the same key.
        pub fn for_app() -> Self {
            Self::new("ZapSpace", "master-key")
        }

        fn entry(&self) -> Result<Entry, KeyError> {
            let store: Arc<CredentialStore> = windows_native_keyring_store::Store::new().map_err(refused)?;
            let local = HashMap::from([("persistence", "Local")]);
            Entry::new_in_store_with_modifiers(&store, &self.service, &self.account, &local).map_err(refused)
        }
    }

    fn refused(error: Error) -> KeyError {
        KeyError::SecretStore(error.to_string())
    }

    impl KeyProvider for CredentialManagerKeys {
        fn master_key(&self) -> Result<SecretKey, KeyError> {
            let entry = self.entry()?;
            match entry.get_secret() {
                Ok(bytes) => {
                    let bytes: [u8; 32] = bytes.try_into().map_err(|_| KeyError::Damaged)?;
                    Ok(SecretKey::from_bytes(bytes))
                }
                Err(Error::NoEntry) => {
                    let fresh = StaticKeys::ephemeral().0;
                    entry.set_secret(fresh.as_bytes()).map_err(refused)?;
                    Ok(fresh)
                }
                Err(error) => Err(refused(error)),
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod secret_service {
    use std::collections::HashMap;
    use std::sync::Arc;

    use keyring_core::{CredentialStore, Entry, Error};

    use super::*;

    /// Keeps the master key in the desktop's keyring through the Secret Service: GNOME
    /// Keyring on Ubuntu, the KDE Wallet on Plasma. The key is kept as text (64 hex
    /// digits), because the KDE Wallet only keeps text as a password.
    pub struct SecretServiceKeys {
        service: String,
        account: String,
    }

    impl SecretServiceKeys {
        pub fn new(service: &str, account: &str) -> Self {
            Self { service: service.to_owned(), account: account.to_owned() }
        }

        /// The item every ZapSpace program shares: the command line and the
        /// window must open the same data, so they must ask for the same key.
        pub fn for_app() -> Self {
            Self::new("ZapSpace", "master-key")
        }

        fn entry(&self) -> Result<Entry, KeyError> {
            // A session bus that accepts the connection but never answers would hang
            // the program at start: give up after a few seconds instead.
            let config = HashMap::from([("connect-timeout", "5")]);
            let store: Arc<CredentialStore> =
                dbus_secret_service_keyring_store::Store::new_with_configuration(&config).map_err(refused)?;
            Entry::new_in_store_with_modifiers(&store, &self.service, &self.account, &HashMap::new()).map_err(refused)
        }
    }

    fn refused(error: Error) -> KeyError {
        KeyError::SecretStore(error.to_string())
    }

    pub(super) fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub(super) fn from_hex(text: &str) -> Option<[u8; 32]> {
        let text = text.trim();
        if text.len() != 64 || !text.is_ascii() {
            return None;
        }
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(bytes)
    }

    impl KeyProvider for SecretServiceKeys {
        fn master_key(&self) -> Result<SecretKey, KeyError> {
            let entry = self.entry()?;
            match entry.get_password() {
                Ok(text) => from_hex(&text).map(SecretKey::from_bytes).ok_or(KeyError::Damaged),
                Err(Error::NoEntry) => {
                    let fresh = StaticKeys::ephemeral().0;
                    entry.set_password(&to_hex(fresh.as_bytes())).map_err(refused)?;
                    Ok(fresh)
                }
                Err(error) => Err(refused(error)),
            }
        }
    }

    /// Needs a desktop session with an unlocked keyring, so it only runs when asked for
    /// (`cargo test -p zapspace-core -- --ignored keyring`), as the Linux workflow does.
    #[test]
    #[ignore = "needs an unlocked desktop keyring"]
    fn the_desktop_keyring_keeps_the_key() {
        let keys = SecretServiceKeys::new(&format!("ZapSpace-test-{:08x}", fastrand::u32(..)), "master-key");
        let first = keys.master_key().expect("the keyring makes and keeps a key");
        let again = keys.master_key().expect("and gives it back");
        assert_eq!(first.as_bytes(), again.as_bytes());
        keys.entry().unwrap().delete_credential().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_keyring_text_gives_back_the_key() {
        let bytes: [u8; 32] = std::array::from_fn(|i| (i * 37) as u8);
        let text = secret_service::to_hex(&bytes);
        assert_eq!(text.len(), 64);
        assert_eq!(secret_service::from_hex(&text), Some(bytes));
        assert_eq!(secret_service::from_hex(&format!("{text}\n")), Some(bytes));
        assert_eq!(secret_service::from_hex(&text[2..]), None);
        assert_eq!(secret_service::from_hex(&"zz".repeat(32)), None);
    }

    #[test]
    fn derivation_is_deterministic() {
        let master = SecretKey::from_bytes([9; 32]);
        let id = AccountId::from_u128(1);
        assert_eq!(derive(&master, id, Purpose::Archive).as_bytes(), derive(&master, id, Purpose::Archive).as_bytes());
    }

    #[test]
    fn every_account_and_purpose_gets_its_own_key() {
        let master = SecretKey::from_bytes([9; 32]);
        let (a, b) = (AccountId::from_u128(1), AccountId::from_u128(2));
        let keys = [
            derive(&master, a, Purpose::Archive),
            derive(&master, a, Purpose::Device),
            derive(&master, b, Purpose::Archive),
            derive(&master, b, Purpose::Device),
        ];
        for (i, left) in keys.iter().enumerate() {
            for right in &keys[i + 1..] {
                assert_ne!(left.as_bytes(), right.as_bytes());
            }
            assert_ne!(left.as_bytes(), master.as_bytes());
        }
    }

    #[test]
    fn the_sticker_library_has_a_key_of_its_own() {
        let master = SecretKey::from_bytes([1; 32]);
        let stickers = derive_stickers(&master);
        assert_eq!(stickers.as_bytes(), derive_stickers(&master).as_bytes());
        assert_ne!(stickers.as_bytes(), derive(&master, AccountId::new(), Purpose::Archive).as_bytes());
        assert_ne!(stickers.as_bytes(), derive_stickers(&SecretKey::from_bytes([2; 32])).as_bytes());
    }

    #[test]
    fn a_different_master_gives_different_keys() {
        let id = AccountId::from_u128(1);
        let one = derive(&SecretKey::from_bytes([1; 32]), id, Purpose::Archive);
        let two = derive(&SecretKey::from_bytes([2; 32]), id, Purpose::Archive);
        assert_ne!(one.as_bytes(), two.as_bytes());
    }

    #[test]
    fn ephemeral_keys_differ_between_calls() {
        let one = StaticKeys::ephemeral().master_key().unwrap();
        let two = StaticKeys::ephemeral().master_key().unwrap();
        assert_ne!(one.as_bytes(), two.as_bytes());
        assert_ne!(one.as_bytes(), &[0u8; 32]);
    }
}
