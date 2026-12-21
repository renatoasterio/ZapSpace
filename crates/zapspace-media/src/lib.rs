//! Getting a file ready to send.
//!
//! The window hands over a path (or, for a screenshot or an edited picture, the
//! pixels) and gets back an [`OutgoingMedia`](zapspace_model::OutgoingMedia):
//! a file in the account's outbox folder, already shrunk, converted and given
//! its preview, plus everything the chat needs to draw the bubble. The engine
//! takes it from there (`AccountHandle::send_media`) and deletes the file once
//! the server has the message.
//!
//! | what it is        | what is sent                                                |
//! |-------------------|-------------------------------------------------------------|
//! | photo             | JPEG, at most 1600 px, upright, with no metadata            |
//! | video             | H.264 and AAC in an MP4, at most 16 MiB, without the place  |
//! | audio             | AAC in an `.m4a`, at most 16 MiB                            |
//! | anything else     | the file itself, under its own name (a PDF gets a preview)  |
//! | sticker           | WebP, 512 by 512, at most 100 KiB (see [`sticker`])         |
//! | voice note        | Opus in Ogg, with its waveform (see [`voice`])              |
//!
//! Everything here blocks, and a video can take a while: call it from a worker
//! thread, and keep a [`Cancel`] for the preview window's close button.
//!
//! Photos in PNG and JPEG are handled in Rust; for the rest (HEIC, video, audio,
//! previews) the system's own tools do the work, which costs no download, no memory
//! of ours and no licence. The one bundled codec is WebP, for stickers.
#![forbid(unsafe_code)]

mod audio;
pub mod codec;
mod document;
mod error;
mod gif;
mod kind;
pub mod link;
mod mp4;
mod outbox;
mod photo;
mod preview;
pub mod sticker;
mod tools;
mod transcribe;
mod video;
pub mod voice;

use std::path::Path;

use zapspace_model::OutgoingMedia;

// The window works on these (the editor, a pasted screenshot), so it uses ours: one `image` in the build.
pub use error::MediaError;
pub use image;
pub use kind::{Class, classify, mime_for_extension};
pub use link::fetch_preview as fetch_link_preview;
pub use photo::{
    PREVIEW_MAX_SIDE, PhotoOptions, THUMBNAIL_SIDE, card_picture, decode_preview, decode_small, load as load_picture,
    prepare as prepare_picture, sharp_preview, thumbnail as picture_thumbnail,
};
pub use tools::Cancel;
pub use transcribe::{TranscribeError, Transcript, transcribe};
pub use video::{STATUS_PART, prepare_parts as prepare_video_parts};

/// The limits, for the window to explain when a file is refused.
pub mod limits {
    pub use crate::audio::MAX_BYTES as AUDIO_BYTES;
    pub use crate::document::MAX_BYTES as DOCUMENT_BYTES;
    pub use crate::video::MAX_BYTES as VIDEO_BYTES;
}

/// How the user wants a file sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Intent {
    /// By what it is: a photo as a photo, a video as a video, and so on.
    #[default]
    Auto,
    /// As it is, whatever it is ("send as document", to keep a photo's full
    /// quality or a video that is too big).
    Document,
}

/// Makes `source` ready to send, putting the result in `outbox`.
///
/// `outbox` is the account's outbox folder (`AccountHandle::outbox_dir`): it has
/// to exist. The original file is only read, never changed or removed.
pub fn prepare(source: &Path, outbox: &Path, intent: Intent, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let class = match intent {
        Intent::Document => Class::Document,
        Intent::Auto => classify(source),
    };
    match class {
        Class::Image => photo::prepare_file(source, outbox, cancel),
        Class::Video => video::prepare(source, outbox, cancel),
        Class::Audio => audio::prepare(source, outbox, cancel),
        Class::Document => document::prepare(source, outbox, cancel),
    }
}

#[cfg(test)]
mod tests {
    use zapspace_model::MessageKind;

    use super::*;

    #[test]
    fn each_kind_of_file_takes_its_own_road() {
        let source = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let cancel = Cancel::new();

        let png = source.path().join("a.png");
        image::RgbImage::from_pixel(40, 30, image::Rgb([9, 99, 199])).save(&png).unwrap();
        assert_eq!(prepare(&png, outbox.path(), Intent::Auto, &cancel).unwrap().kind, MessageKind::Image);

        // The same picture, when the user asks for a document: byte for byte.
        let as_document = prepare(&png, outbox.path(), Intent::Document, &cancel).unwrap();
        assert_eq!(as_document.kind, MessageKind::Document);
        assert_eq!(as_document.info.file_name.as_deref(), Some("a.png"));
        assert_eq!(as_document.info.mime, "image/png");
        assert_eq!(std::fs::read(&as_document.path).unwrap(), std::fs::read(&png).unwrap());

        let text = source.path().join("notas.txt");
        std::fs::write(&text, "olá").unwrap();
        assert_eq!(prepare(&text, outbox.path(), Intent::Auto, &cancel).unwrap().kind, MessageKind::Document);
    }

    #[test]
    fn the_original_is_never_touched() {
        let source = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let png = source.path().join("a.png");
        image::RgbImage::from_pixel(40, 30, image::Rgb([9, 99, 199])).save(&png).unwrap();
        let before = std::fs::read(&png).unwrap();
        let media = prepare(&png, outbox.path(), Intent::Auto, &Cancel::new()).unwrap();
        std::fs::remove_file(&media.path).unwrap();
        assert_eq!(std::fs::read(&png).unwrap(), before);
    }
}
