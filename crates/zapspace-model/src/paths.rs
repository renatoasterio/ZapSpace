use std::io;
use std::path::{Path, PathBuf};

/// Where one account keeps its files. Nothing is shared between accounts, so
/// removing an account is deleting one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountDirs {
    root: PathBuf,
}

impl AccountDirs {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Our message archive (encrypted).
    pub fn archive_db(&self) -> PathBuf {
        self.root.join("archive.db")
    }

    /// The protocol library's device store: identity, Signal sessions, app-state
    /// keys (encrypted).
    pub fn device_db(&self) -> PathBuf {
        self.root.join("device.db")
    }

    /// A small marker file, for backends that need to remember a flag.
    pub fn marker(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Where files wait to be uploaded: photos, videos and voice notes the user
    /// is sending, already prepared. Each one is deleted as soon as the server
    /// has taken its message.
    pub fn outbox(&self) -> PathBuf {
        self.root.join("outbox")
    }

    /// Where attachments the user opened are kept, decrypted, while the app runs:
    /// the sharp photo, the audio that is playing. It is emptied every time the
    /// account starts and when it stops, so nothing readable outlives the session.
    pub fn viewing(&self) -> PathBuf {
        self.root.join("viewing")
    }

    /// [`AccountDirs::viewing`], created if needed, readable by the current user only.
    pub fn ensure_viewing(&self) -> io::Result<PathBuf> {
        Self::ensure_private(self.viewing())
    }

    /// [`AccountDirs::outbox`], created if needed, readable by the current user only.
    pub fn ensure_outbox(&self) -> io::Result<PathBuf> {
        Self::ensure_private(self.outbox())
    }

    fn ensure_private(path: PathBuf) -> io::Result<PathBuf> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(&path)?;
        }
        Ok(path)
    }

    /// Creates the folder, readable by the current user only.
    pub fn ensure(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.root)
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(&self.root)
        }
    }
}
