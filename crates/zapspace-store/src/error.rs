use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    /// The key does not open this file, or the file is not an archive at all.
    #[error("the archive could not be unlocked (wrong key, or not an archive)")]
    BadKey,

    /// The SQLite linked into this build is not SQLCipher, so `PRAGMA key` would
    /// be ignored and the file written in clear. Refused outright.
    #[error("this build's SQLite is not SQLCipher: refusing to write the archive unencrypted")]
    NotEncrypted,

    /// The file was written by a newer version of ZapSpace. Opening it with
    /// older code could corrupt it, so it is refused.
    #[error("the archive uses schema {found}, but this build only understands up to {supported}")]
    SchemaTooNew { found: i64, supported: i64 },

    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("could not prepare the archive folder: {0}")]
    Io(#[from] std::io::Error),
}
