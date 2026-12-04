//! Preview pictures for what has no picture of its own: a video, a PDF.
//!
//! macOS already knows how to draw them (it is what Finder shows), through
//! `qlmanage`. A file it cannot draw simply gets no preview.

use std::path::Path;
use std::time::Duration;

use crate::outbox;
use crate::photo;
use crate::tools::{self, Cancel};

/// The most a preview is allowed to take. A hung generator must not hold the
/// attachment back.
const LIMIT: Duration = Duration::from_secs(20);

/// A JPEG preview of `source`, or `None` if the system cannot draw one.
/// `work` is a folder to make a scratch folder in.
pub(crate) fn quicklook(source: &Path, work: &Path, cancel: &Cancel) -> Option<Vec<u8>> {
    let scratch = outbox::scratch(work).ok()?;
    let size = (photo::THUMBNAIL_SIDE * 2).to_string();
    tools::run(
        "qlmanage",
        &["-t".as_ref(), "-s".as_ref(), size.as_ref(), "-o".as_ref(), scratch.path().as_os_str(), source.as_os_str()],
        LIMIT,
        cancel,
    )
    .ok()?;
    // It writes `<name of the file>.png` into the folder.
    let drawn = std::fs::read_dir(scratch.path())
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "png"))?;
    let image = photo::decode(&drawn).ok()?;
    photo::thumbnail(&image).ok()
}
