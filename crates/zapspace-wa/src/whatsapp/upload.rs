//! Getting a prepared file ready to go up: encrypted the way WhatsApp wants.
//!
//! A small file is encrypted into memory. A big one (a video) is encrypted into
//! a temporary file next to the original, so that it never sits in memory
//! twice, and the library streams it from there. Either way the plain file is
//! only read, never touched.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::upload::{EncryptedMediaInfo, UploadSource, encrypt_media_streaming, encrypted_len};
use zapspace_model::MessageKind;

/// Up to this size the ciphertext is kept in memory; past it, in a file.
const IN_MEMORY_LIMIT: u64 = 4 * 1024 * 1024;

/// The slowest upload worth waiting for, in bytes per second.
const SLOWEST_UPLOAD: u64 = 50_000;

/// How WhatsApp classes an attachment, which decides the keys and the upload
/// route. A voice note is audio as far as the server is concerned (that is what
/// WhatsApp Web does).
pub fn media_type(kind: MessageKind) -> Option<MediaType> {
    match kind {
        MessageKind::Image => Some(MediaType::Image),
        MessageKind::Video => Some(MediaType::Video),
        MessageKind::Audio | MessageKind::Voice => Some(MediaType::Audio),
        MessageKind::Document => Some(MediaType::Document),
        MessageKind::Sticker => Some(MediaType::Sticker),
        _ => None,
    }
}

/// How long one upload attempt may take: long enough for a slow line, short
/// enough that a dead connection does not hold the queue for an hour.
pub fn attempt_timeout(len: u64) -> Duration {
    Duration::from_secs((30 + len / SLOWEST_UPLOAD).clamp(60, 600))
}

/// A temporary file of ciphertext, deleted when the last holder lets go.
pub struct Scratch {
    path: PathBuf,
    len: u64,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The encrypted bytes, wherever they are kept. Cheap to clone, so that a retry
/// does not encrypt again.
#[derive(Clone)]
pub enum Source {
    Memory(Bytes),
    File(Arc<Scratch>),
}

impl UploadSource for Source {
    fn len(&self) -> u64 {
        match self {
            Self::Memory(bytes) => bytes.len() as u64,
            Self::File(scratch) => scratch.len,
        }
    }

    fn reader_from(&self, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        match self {
            Self::Memory(bytes) => {
                let mut cursor = Cursor::new(bytes.clone());
                cursor.set_position(offset.min(bytes.len() as u64));
                Ok(Box::new(cursor))
            }
            Self::File(scratch) => {
                let mut file = File::open(&scratch.path)?;
                file.seek(SeekFrom::Start(offset))?;
                Ok(Box::new(BufReader::new(file)))
            }
        }
    }
}

/// What watches an upload: told how much has been read to be sent, and asked whether to go on.
pub struct Watch {
    /// Called with a percentage, 0 to 100, each time it changes.
    pub progress: Box<dyn Fn(u8) + Send + Sync>,
    /// Whether the user gave up on the message.
    pub cancelled: Box<dyn Fn() -> bool + Send + Sync>,
}

/// A source that is watched while it is read.
#[derive(Clone)]
pub struct Watched {
    source: Source,
    watch: Arc<Watch>,
}

impl Watched {
    pub fn new(source: Source, watch: Arc<Watch>) -> Self {
        Self { source, watch }
    }
}

impl UploadSource for Watched {
    fn len(&self) -> u64 {
        self.source.len()
    }

    fn reader_from(&self, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let total = self.source.len().max(1);
        let reader = WatchedReader {
            inner: self.source.reader_from(offset)?,
            watch: self.watch.clone(),
            read: offset,
            total,
            told: None,
        };
        Ok(Box::new(reader))
    }
}

struct WatchedReader {
    inner: Box<dyn Read + Send>,
    watch: Arc<Watch>,
    read: u64,
    total: u64,
    told: Option<u8>,
}

impl Read for WatchedReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if (self.watch.cancelled)() {
            return Err(io::Error::other("the user gave up on the message"));
        }
        let count = self.inner.read(buffer)?;
        self.read += count as u64;
        // What was read is on its way, not yet there: the last step is the server's answer.
        let percent = ((self.read.min(self.total) * 100) / self.total).min(99) as u8;
        if self.told != Some(percent) {
            self.told = Some(percent);
            (self.watch.progress)(percent);
        }
        Ok(count)
    }
}

/// An encrypted file and the keys that open it.
pub struct Sealed {
    pub source: Source,
    media_key: [u8; 32],
    file_sha256: [u8; 32],
    file_enc_sha256: [u8; 32],
    file_length: u64,
    streaming_sidecar: Option<Vec<u8>>,
}

impl Sealed {
    fn new(source: Source, info: EncryptedMediaInfo) -> Self {
        Self {
            source,
            media_key: info.media_key,
            file_sha256: info.file_sha256,
            file_enc_sha256: info.file_enc_sha256,
            file_length: info.file_length,
            streaming_sidecar: info.streaming_sidecar,
        }
    }

    /// The library consumes this description on every upload attempt, and it is
    /// not `Clone`, so it is rebuilt for each.
    pub fn info(&self) -> EncryptedMediaInfo {
        EncryptedMediaInfo {
            media_key: self.media_key,
            file_sha256: self.file_sha256,
            file_enc_sha256: self.file_enc_sha256,
            file_length: self.file_length,
            streaming_sidecar: self.streaming_sidecar.clone(),
        }
    }
}

/// Encrypts the file at `path`. Blocking: call it from a blocking thread.
pub fn seal(path: &Path, media_type: MediaType) -> io::Result<Sealed> {
    let plain_len = fs::metadata(path)?.len();
    let reader = BufReader::new(File::open(path)?);
    let expected = encrypted_len(usize::try_from(plain_len).unwrap_or(usize::MAX)) as u64;

    if plain_len <= IN_MEMORY_LIMIT {
        let mut out = Vec::with_capacity(expected as usize);
        let info = encrypt_media_streaming(reader, &mut out, media_type).map_err(io::Error::other)?;
        return Ok(Sealed::new(Source::Memory(Bytes::from(out)), info));
    }

    let mut name = path.file_name().map(|name| name.to_os_string()).unwrap_or_default();
    name.push(".enc");
    let scratch_path = path.with_file_name(name);
    // Created before the work, so a failure half way still cleans it up.
    let scratch = Scratch { path: scratch_path, len: expected };
    let file = create_private(&scratch.path)?;
    let info = encrypt_media_streaming(reader, BufWriter::new(file), media_type).map_err(io::Error::other)?;
    Ok(Sealed::new(Source::File(Arc::new(scratch)), info))
}

#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> io::Result<File> {
    File::create(path)
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::wacore::download::DownloadUtils;

    use super::*;

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    fn read_all(source: &Source, offset: u64) -> Vec<u8> {
        let mut out = Vec::new();
        source.reader_from(offset).unwrap().read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn a_small_file_is_encrypted_in_memory_and_opens_with_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("foto.jpg");
        let plain = pattern(10_000);
        fs::write(&path, &plain).unwrap();

        let sealed = seal(&path, MediaType::Image).unwrap();
        assert!(matches!(sealed.source, Source::Memory(_)));
        assert_eq!(sealed.source.len(), encrypted_len(plain.len()) as u64);
        assert_eq!(sealed.info().file_length, plain.len() as u64);
        assert!(sealed.info().streaming_sidecar.is_none(), "photos have no sidecar");

        let cipher = read_all(&sealed.source, 0);
        assert_ne!(&cipher[..plain.len().min(64)], &plain[..64], "it is not the plain text");
        let opened = DownloadUtils::decrypt_stream(&cipher[..], &sealed.info().media_key, MediaType::Image).unwrap();
        assert_eq!(opened, plain);
        assert_eq!(fs::read(&path).unwrap(), plain, "the prepared file is left alone");

        // A resumed upload reads from where it stopped.
        assert_eq!(read_all(&sealed.source, 100), cipher[100..]);
        assert!(read_all(&sealed.source, 1 << 40).is_empty());
    }

    #[test]
    fn a_big_file_is_encrypted_into_a_temporary_file_that_goes_away() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.mp4");
        let plain = pattern(IN_MEMORY_LIMIT as usize + 12_345);
        fs::write(&path, &plain).unwrap();

        let sealed = seal(&path, MediaType::Video).unwrap();
        let Source::File(scratch) = &sealed.source else { panic!("a big file stays out of memory") };
        let scratch_path = scratch.path.clone();
        assert_eq!(fs::metadata(&scratch_path).unwrap().len(), encrypted_len(plain.len()) as u64);
        assert_eq!(sealed.source.len(), encrypted_len(plain.len()) as u64);
        assert!(sealed.info().streaming_sidecar.is_some(), "videos play while they download");

        let cipher = read_all(&sealed.source, 0);
        let opened = DownloadUtils::decrypt_stream(&cipher[..], &sealed.info().media_key, MediaType::Video).unwrap();
        assert!(opened == plain, "the video did not survive the round trip");
        assert_eq!(read_all(&sealed.source, 70_000), cipher[70_000..]);

        let again = sealed.source.clone();
        drop(sealed);
        assert!(scratch_path.exists(), "a retry still holds it");
        drop(again);
        assert!(!scratch_path.exists(), "the last holder deletes it");
        assert_eq!(fs::read(&path).unwrap(), plain, "the prepared file is left alone");
    }

    #[test]
    fn a_watched_upload_tells_how_far_it_is_and_stops_when_the_user_gives_up() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicBool, Ordering};

        let told = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let watch = Arc::new(Watch {
            progress: Box::new({
                let told = told.clone();
                move |percent| told.lock().unwrap().push(percent)
            }),
            cancelled: Box::new({
                let stop = stop.clone();
                move || stop.load(Ordering::Relaxed)
            }),
        });
        let watched = Watched::new(Source::Memory(Bytes::from(pattern(1000))), watch);
        assert_eq!(watched.len(), 1000);

        let mut reader = watched.reader_from(0).unwrap();
        let mut piece = [0u8; 250];
        reader.read_exact(&mut piece).unwrap();
        reader.read_exact(&mut piece).unwrap();
        assert_eq!(*told.lock().unwrap(), [25, 50]);
        stop.store(true, Ordering::Relaxed);
        assert!(reader.read(&mut piece).is_err(), "a cancelled upload reads no further");

        // A resumed upload starts counting from where it resumes, and never says 100 by itself.
        stop.store(false, Ordering::Relaxed);
        told.lock().unwrap().clear();
        let mut rest = Vec::new();
        watched.reader_from(900).unwrap().read_to_end(&mut rest).unwrap();
        assert_eq!(rest.len(), 100);
        assert_eq!(told.lock().unwrap().last(), Some(&99));
    }

    #[test]
    fn a_missing_file_is_an_error_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        assert!(seal(&dir.path().join("sumiu.jpg"), MediaType::Image).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn every_attachment_kind_has_a_media_type_and_nothing_else_does() {
        assert!(matches!(media_type(MessageKind::Voice), Some(MediaType::Audio)));
        assert!(matches!(media_type(MessageKind::Audio), Some(MediaType::Audio)));
        assert!(matches!(media_type(MessageKind::Sticker), Some(MediaType::Sticker)));
        assert!(media_type(MessageKind::Text).is_none());
        assert!(media_type(MessageKind::Poll).is_none());
    }

    #[test]
    fn the_timeout_grows_with_the_file_but_stays_within_bounds() {
        assert_eq!(attempt_timeout(1_000), Duration::from_secs(60));
        assert_eq!(attempt_timeout(10_000_000), Duration::from_secs(230));
        assert_eq!(attempt_timeout(1 << 40), Duration::from_secs(600));
    }
}
