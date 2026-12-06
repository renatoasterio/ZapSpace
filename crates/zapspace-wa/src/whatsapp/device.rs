//! The device database: whatsapp-rust's own store, encrypted like our archive.
//!
//! It holds the keys that make this computer a linked device of the phone, so
//! it is the most sensitive file of an account. It is opened with the account's
//! device key, on a SQLCipher build, and never in plain text.

use std::error::Error;
use std::fmt;
use std::path::Path;

use diesel::{Connection as _, RunQueryDsl as _, SqliteConnection};
use whatsapp_rust::store::{SqliteDatabase, SqliteDatabaseConfig, SqliteStore, StoredDeviceSummary};
use zapspace_model::SecretKey;
use zeroize::Zeroizing;

/// Why the device store could not be opened. Carries no key material.
#[derive(Debug)]
pub struct OpenError(String);

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for OpenError {}

fn failure(what: &str, error: impl fmt::Display) -> OpenError {
    OpenError(format!("{what}: {error}"))
}

/// The answer of `PRAGMA cipher_version`, which only SQLCipher gives.
#[derive(diesel::QueryableByName)]
struct CipherVersion {
    #[diesel(sql_type = diesel::sql_types::Text)]
    cipher_version: String,
}

/// The opened database and the one device it holds.
pub struct Device {
    pub database: SqliteDatabase,
    pub summary: StoredDeviceSummary,
}

impl Device {
    /// A handle on the device's data, which is what the protocol library runs on.
    pub fn store(&self) -> SqliteStore {
        self.database.store(self.summary.id)
    }
}

/// Keys a fresh connection and proves the key is the right one. Nothing may
/// touch the database before this.
fn unlock(connection: &mut SqliteConnection, key: &SecretKey) -> Result<(), Box<dyn Error + Send + Sync>> {
    // Plain SQLite takes `PRAGMA key` and ignores it without a word, which would
    // leave the device keys on disk in clear. Only SQLCipher answers this pragma,
    // so no answer means: stop before anything is written.
    let engine = diesel::sql_query("PRAGMA cipher_version;")
        .get_result::<CipherVersion>(connection)
        .map_err(|_| "the SQLite engine is not SQLCipher, so the device keys would not be encrypted")?;
    tracing::trace!(cipher_version = %engine.cipher_version, "device store engine");

    // `x'…'` is a raw key: no passphrase derivation runs, so opening one of the
    // pooled connections is cheap. The statement is wiped afterwards (diesel
    // keeps a copy of it that we cannot reach).
    let statement = Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", key.to_hex().as_str()));
    diesel::sql_query(statement.as_str()).execute(connection)?;

    // SQLCipher only notices a wrong key when it reads the first page.
    diesel::sql_query("SELECT count(*) FROM sqlite_master;")
        .execute(connection)
        .map_err(|_| "the device store could not be unlocked (wrong key, or not a device store)")?;
    Ok(())
}

/// Opens (or creates) `path` with `key` and returns its device, creating a
/// fresh unlinked one the first time.
pub async fn open(path: &Path, key: &SecretKey) -> Result<Device, OpenError> {
    let url = path.to_str().ok_or_else(|| OpenError("the account folder is not valid UTF-8".into()))?.to_owned();

    // Unlock a connection of our own first. A wrong key, or an engine that cannot
    // honour it, then fails at once and with its real reason; left to the
    // library's pool it would be retried until the pool's own timeout, half a
    // minute later, and reported as a generic pool error.
    let probe_key = key.clone();
    let probe_url = url.clone();
    tokio::task::spawn_blocking(move || -> Result<(), OpenError> {
        let mut connection =
            SqliteConnection::establish(&probe_url).map_err(|error| failure("open the device store", error))?;
        unlock(&mut connection, &probe_key).map_err(|error| failure("unlock the device store", error))
    })
    .await
    .map_err(|error| failure("unlock the device store", error))??;

    let key = key.clone();
    let config = SqliteDatabaseConfig::default().with_connection_init(move |connection| unlock(connection, &key));

    let database = SqliteDatabase::open(&url, config).await.map_err(|error| failure("open the device store", error))?;
    let mut devices = database.list_devices().await.map_err(|error| failure("list the devices", error))?;
    let summary = match devices.pop() {
        Some(summary) => summary,
        None => {
            let id = database.create_device().await.map_err(|error| failure("create the device", error))?.device_id();
            database
                .list_devices()
                .await
                .map_err(|error| failure("list the devices", error))?
                .into_iter()
                .find(|summary| summary.id == id)
                .ok_or_else(|| OpenError("the new device is missing".into()))?
        }
    };
    Ok(Device { database, summary })
}

/// Forgets the link: new keys under the same id, so the account can be paired
/// again from scratch. Called once the phone has revoked this device, when its
/// old keys can never work again.
///
/// Falls back to deleting the files, which has the same effect, if the store
/// refuses.
pub async fn forget(device: &Device, path: &Path) {
    if let Err(error) = device.database.reset_device(device.summary.id).await {
        tracing::warn!(%error, "could not reset the device store, deleting it instead");
        for suffix in ["", "-wal", "-shm"] {
            let mut file = path.as_os_str().to_owned();
            file.push(suffix);
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> SecretKey {
        SecretKey::from_bytes([byte; 32])
    }

    #[tokio::test]
    async fn a_new_store_holds_one_unlinked_device_and_reopens_to_the_same_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device.db");

        let first = open(&path, &key(1)).await.unwrap();
        assert!(!first.summary.linked);
        let id = first.summary.id;
        drop(first);

        let again = open(&path, &key(1)).await.unwrap();
        assert_eq!(again.summary.id, id, "the same device, not a second one");
        assert_eq!(again.database.list_devices().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_file_is_encrypted_and_the_wrong_key_does_not_open_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device.db");
        drop(open(&path, &key(1)).await.unwrap());

        let bytes = std::fs::read(&path).unwrap();
        assert!(
            !bytes.starts_with(b"SQLite format 3\0"),
            "a plain SQLite header means the keys are readable by anyone"
        );

        let started = std::time::Instant::now();
        assert!(open(&path, &key(2)).await.is_err(), "another key must not open it");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "a wrong key is reported at once, not after the pool gives up"
        );
        // And a failed attempt does not damage it.
        let reopened = open(&path, &key(1)).await;
        assert!(reopened.is_ok(), "{}", reopened.err().map(|error| error.to_string()).unwrap_or_default());
    }

    #[tokio::test]
    async fn a_plain_sqlite_file_is_not_taken_for_a_device_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device.db");
        {
            // No key: SQLCipher writes this one in clear.
            let mut plain = SqliteConnection::establish(path.to_str().unwrap()).unwrap();
            diesel::sql_query("CREATE TABLE secrets (value TEXT);").execute(&mut plain).unwrap();
        }
        assert!(open(&path, &key(1)).await.is_err());
    }

    #[tokio::test]
    async fn forgetting_gives_a_fresh_unlinked_device() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device.db");
        let device = open(&path, &key(3)).await.unwrap();
        forget(&device, &path).await;
        drop(device);

        let fresh = open(&path, &key(3)).await.unwrap();
        assert!(!fresh.summary.linked);
    }
}
