//! Where prepared files go, and how they are named and cleaned up.
//!
//! Everything is made inside the account's outbox folder (private to the user),
//! under a random name: the original name of a photo never reaches the disk
//! twice. If preparing fails half way, what was made is deleted again.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

/// How many random names are tried before giving up. A clash is astronomically
/// unlikely; the loop is for the day it is not.
const TRIES: usize = 16;

/// A path in the outbox that is deleted again when dropped, unless it is kept.
#[derive(Debug)]
pub(crate) struct Fresh {
    path: PathBuf,
    keep: bool,
}

impl Fresh {
    /// Reserves a name that does not exist yet. Nothing is created.
    pub fn name(outbox: &Path, suffix: &str) -> io::Result<Self> {
        for _ in 0..TRIES {
            let path = outbox.join(format!("{:016x}{suffix}", fastrand::u64(..)));
            if !path.exists() {
                return Ok(Self { path, keep: false });
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free name in the outbox"))
    }

    /// Creates an empty file, readable only by the user.
    pub fn create(outbox: &Path, suffix: &str) -> io::Result<(Self, File)> {
        for _ in 0..TRIES {
            let path = outbox.join(format!("{:016x}{suffix}", fastrand::u64(..)));
            match private_options().open(&path) {
                Ok(file) => return Ok((Self { path, keep: false }, file)),
                Err(failure) if failure.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(failure) => return Err(failure),
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free name in the outbox"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file is good: it stays, and its path is handed over.
    pub fn keep(mut self) -> PathBuf {
        self.keep = true;
        std::mem::take(&mut self.path)
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// A scratch folder inside the outbox, deleted when dropped. Anything a crash
/// leaves behind is swept by the engine the next time the account starts.
pub(crate) fn scratch(outbox: &Path) -> io::Result<TempDir> {
    tempfile::Builder::new().prefix(".work-").tempdir_in(outbox)
}

#[cfg(unix)]
pub(crate) fn private_options() -> OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options
}

#[cfg(not(unix))]
pub(crate) fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    options
}

/// Makes a file we created ourselves readable only by the user. Never call it on
/// a hard link to the user's own file: it would change the original too.
#[cfg(unix)]
pub(crate) fn make_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
pub(crate) fn make_private(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_file_is_private_random_and_deleted_unless_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (dropped, _file) = Fresh::create(dir.path(), ".jpg").unwrap();
        let gone = dropped.path().to_owned();
        assert!(gone.exists());
        assert!(gone.to_string_lossy().ends_with(".jpg"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&gone).unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(dropped);
        assert!(!gone.exists(), "a file nobody kept is not left behind");

        let (kept, _file) = Fresh::create(dir.path(), "").unwrap();
        let path = kept.keep();
        assert!(path.exists());
        assert_ne!(Fresh::name(dir.path(), "").unwrap().path(), path.as_path());
    }

    #[test]
    fn a_scratch_folder_lives_inside_the_outbox_and_goes_away() {
        let dir = tempfile::tempdir().unwrap();
        let work = scratch(dir.path()).unwrap();
        let inside = work.path().to_owned();
        assert_eq!(inside.parent(), Some(dir.path()));
        assert!(inside.file_name().unwrap().to_string_lossy().starts_with(".work-"));
        drop(work);
        assert!(!inside.exists());
    }
}
