//! The key of the spike's session store.
//!
//! The program proper derives it from its master key (HKDF, purpose "device").
//! The spike has no master key, so it keeps one of its own: in the Keychain on
//! macOS, and in a file of the data folder elsewhere, which is only good
//! enough for a prototype.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use zeroize::Zeroizing;

pub type Key = Zeroizing<[u8; 32]>;

fn random_key() -> Result<Key, String> {
    let mut key = Zeroizing::new([0u8; 32]);
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(key.as_mut()))
        .map_err(|error| format!("não foi possível gerar a chave: {error}"))?;
    Ok(key)
}

/// Fills `out` with the system's random bytes.
pub fn fill_random(out: &mut [u8]) -> Result<(), String> {
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(out))
        .map_err(|error| format!("não foi possível gerar bytes aleatórios: {error}"))
}

/// A random 64-bit number from the system, for the ids the probes invent.
pub fn random_i64() -> Result<i64, String> {
    let mut bytes = [0u8; 8];
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|error| format!("não foi possível gerar um número aleatório: {error}"))?;
    Ok(i64::from_le_bytes(bytes))
}

#[cfg(target_os = "macos")]
pub fn session_key(_data: &Path) -> Result<Key, String> {
    use security_framework::passwords::{get_generic_password, set_generic_password};

    const SERVICE: &str = "ZapSpace Telegram spike";
    const ACCOUNT: &str = "session-key";
    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    match get_generic_password(SERVICE, ACCOUNT) {
        Ok(stored) => {
            let stored = Zeroizing::new(stored);
            let bytes: [u8; 32] =
                stored.as_slice().try_into().map_err(|_| "a chave guardada no Keychain não tem 32 bytes".to_owned())?;
            Ok(Zeroizing::new(bytes))
        }
        Err(error) if error.code() == NOT_FOUND => {
            let key = random_key()?;
            set_generic_password(SERVICE, ACCOUNT, key.as_ref())
                .map_err(|error| format!("o Keychain recusou guardar a chave: {error}"))?;
            Ok(key)
        }
        Err(error) => Err(format!("o Keychain recusou entregar a chave: {error}")),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn session_key(data: &Path) -> Result<Key, String> {
    use std::io::Write as _;

    let path = data.join("session.key");
    if let Ok(bytes) = std::fs::read(&path) {
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| "o arquivo da chave não tem 32 bytes".to_owned())?;
        return Ok(Zeroizing::new(bytes));
    }
    let key = random_key()?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(&path)
        .and_then(|mut file| file.write_all(key.as_ref()))
        .map_err(|error| format!("não foi possível guardar a chave: {error}"))?;
    Ok(key)
}
