use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::MessageKind;

/// What an attachment looks like, in the shape the window draws it and the
/// archive stores it. Nothing here is the file itself.
///
/// For a message that arrived, the backend fills it from what the sender
/// declared; for one we send, from the file we prepared. Either way the window
/// can lay a bubble out (aspect ratio, duration, size) before a single byte is
/// downloaded.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaInfo {
    /// MIME type, such as `image/jpeg` or `audio/ogg; codecs=opus`.
    pub mime: String,
    /// The file's name. Only documents have one.
    pub file_name: Option<String>,
    /// Size of the file in bytes; 0 when the sender did not say.
    pub size: u64,
    /// Pixels, as shown (rotation already applied); 0 when unknown.
    pub width: u32,
    pub height: u32,
    /// Length of an audio or a video in milliseconds; 0 when unknown. On a sticker
    /// it is the length of its sound: 0 for one that makes none.
    pub duration_ms: u32,
    /// A looping clip (a GIF-style video) or an animated sticker.
    pub animated: bool,
    /// For voice notes: loudness levels from 0 to 100, about 64 of them.
    pub waveform: Option<Vec<u8>>,
    /// A small preview image (JPEG or PNG). The archive keeps it apart from the
    /// message, so a page of history does not carry it: ask for it with
    /// `Archive::thumbnail` when the bubble is on screen.
    pub thumbnail: Option<Vec<u8>>,
}

impl fmt::Debug for MediaInfo {
    // No file name, no pixels of the preview: this ends up in logs.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaInfo")
            .field("mime", &self.mime)
            .field("size", &self.size)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("duration_ms", &self.duration_ms)
            .field("animated", &self.animated)
            .field("thumbnail_len", &self.thumbnail.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

/// A file that is ready to go out: already resized, converted and given its
/// preview. It waits in the account's outbox folder until the backend has
/// uploaded it.
#[derive(Clone, PartialEq, Eq)]
pub struct OutgoingMedia {
    /// `Image`, `Video`, `Audio`, `Voice`, `Document` or `Sticker`.
    pub kind: MessageKind,
    /// The text under the picture or video; the name of a document is in `info`.
    pub caption: Option<String>,
    pub info: MediaInfo,
    /// The prepared file, inside the account's outbox folder (see
    /// `AccountDirs::outbox`). The engine deletes it once the server has taken
    /// the message.
    pub path: PathBuf,
}

impl OutgoingMedia {
    /// Where the sound of this sticker waits to be sent, when it has one (see
    /// [`sticker_sound_path`]). `None` for a silent sticker and for anything else.
    pub fn sound_path(&self) -> Option<PathBuf> {
        (self.kind == MessageKind::Sticker && self.info.duration_ms > 0).then(|| sticker_sound_path(&self.path))
    }
}

/// The file a sticker's sound travels in: the sticker's own name with `.sound`
/// after it, in the same outbox folder. The archive only records the sticker; the
/// sound is found (and deleted) through this name.
pub fn sticker_sound_path(sticker: &Path) -> PathBuf {
    let mut name = sticker.as_os_str().to_owned();
    name.push(".sound");
    PathBuf::from(name)
}

/// Which file of a message is meant: a sticker that plays a sound has two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MediaPart {
    /// The photo, the video, the audio, the document, the sticker itself.
    Main,
    /// The sound a sticker plays.
    StickerSound,
}

/// Why the file of a message could not be brought from the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// The account is not connected right now.
    Offline,
    /// The server no longer has the file: it only keeps attachments for a while.
    Gone,
    /// The message has no such file (or its keys were never stored).
    NotMedia,
    /// Anything else: the network, the disk.
    Failed,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Offline => "the account is offline",
            Self::Gone => "the server no longer has the file",
            Self::NotMedia => "the message has no such file",
            Self::Failed => "the file could not be brought",
        })
    }
}

impl std::error::Error for FetchError {}

impl fmt::Debug for OutgoingMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutgoingMedia").field("kind", &self.kind).field("info", &self.info).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_names_captions_or_paths() {
        let media = OutgoingMedia {
            kind: MessageKind::Document,
            caption: Some("contrato do cliente".into()),
            info: MediaInfo {
                mime: "application/pdf".into(),
                file_name: Some("proposta-secreta.pdf".into()),
                size: 1234,
                thumbnail: Some(vec![1, 2, 3]),
                ..MediaInfo::default()
            },
            path: PathBuf::from("/Users/fulano/Library/outbox/proposta-secreta.pdf"),
        };
        let shown = format!("{media:?} {:?}", media.info);
        assert!(!shown.contains("secreta"), "{shown}");
        assert!(!shown.contains("contrato"), "{shown}");
        assert!(!shown.contains("fulano"), "{shown}");
        assert!(shown.contains("application/pdf"));
        assert!(shown.contains("thumbnail_len"));
    }
}
