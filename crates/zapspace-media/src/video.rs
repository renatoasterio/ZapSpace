//! Videos: always converted, so that what leaves is an MP4 every WhatsApp can
//! play, small enough to send, and without the place it was filmed.
//!
//! The conversion is the system's own (the hardware encoder), so it is fast and
//! the program carries no codec. Whatever the source (an iPhone's HEVC `.mov`, a
//! screen recording) the result is H.264 and AAC.
//!
//! It is done by a small helper (`zapspace-video`, beside the window's binary),
//! which works out how many bits the movie may have from its length and gives it
//! the largest picture those bits draw well. Where the helper is not there (a
//! build without it), `avconvert` does it with its ready-made qualities: each is
//! one fixed size and number of bits, so a long movie comes out small and blurred.

use std::fs;
use std::path::Path;
use std::time::Duration;

use zapspace_model::{MediaInfo, MessageKind, OutgoingMedia};

use crate::error::MediaError;
use crate::mp4;
use crate::outbox::{self, Fresh};
#[cfg(target_os = "macos")]
use crate::preview;
#[cfg(target_os = "macos")]
use crate::tools;
use crate::tools::Cancel;

/// The biggest video sent as a video. Bigger ones can still go as a document.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Where the helper that converts is: beside this binary, unless `ZAPSPACE_VIDEO_HELPER`
/// says otherwise.
#[cfg(target_os = "macos")]
fn helper() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("ZAPSPACE_VIDEO_HELPER") {
        let path = std::path::PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let beside = std::env::current_exe().ok()?;
    let folder = beside.parent()?;
    // A test's binary is one folder further in (`target/debug/deps`).
    let folders = [Some(folder), if cfg!(test) { folder.parent() } else { None }];
    folders.into_iter().flatten().map(|folder| folder.join("zapspace-video")).find(|path| path.is_file())
}

/// Without the helper. From the best picture to the smallest: the first that fits the limit wins.
#[cfg(target_os = "macos")]
const PRESETS: [&str; 3] = ["Preset1280x720", "Preset960x540", "Preset640x480"];

/// A conversion that runs longer than this is given up on.
#[cfg(target_os = "macos")]
const CONVERSION_LIMIT: Duration = Duration::from_secs(20 * 60);

pub fn prepare(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    if crate::gif::is_gif(source) {
        return match crate::gif::prepare(source, outbox, cancel) {
            // One frame: it is a picture, and goes as one.
            Err(MediaError::Unsupported(_)) => crate::photo::prepare_file(source, outbox, cancel),
            other => other,
        };
    }
    convert(source, outbox, cancel)
}

/// The longest video a status holds: WhatsApp cuts what is longer, so a longer one is
/// published as several, one after the other.
pub const STATUS_PART: Duration = Duration::from_secs(59);

/// An end shorter than this is not worth a part of its own.
const SHORTEST_PART: Duration = Duration::from_millis(500);

/// Prepares a video as one or more parts, none longer than `part`: the whole of it when
/// it is short enough, or cut in order otherwise. Each part is a video of its own, ready
/// to send. When one part fails, none is left behind.
pub fn prepare_parts(
    source: &Path,
    outbox: &Path,
    cancel: &Cancel,
    part: Duration,
) -> Result<Vec<OutgoingMedia>, MediaError> {
    if crate::gif::is_gif(source) {
        return prepare(source, outbox, cancel).map(|media| vec![media]);
    }
    let Some(whole) = mp4::probe(source).ok().map(|facts| facts.duration_ms).filter(|millis| *millis > 0) else {
        // Its length cannot be read as it is: converted first, it can.
        let media = convert(source, outbox, cancel)?;
        if Duration::from_millis(u64::from(media.info.duration_ms)) <= part {
            return Ok(vec![media]);
        }
        let parts = prepare_parts(&media.path, outbox, cancel, part);
        let _ = fs::remove_file(&media.path);
        return parts;
    };
    let whole = Duration::from_millis(u64::from(whole));
    if whole <= part || part.is_zero() {
        return convert(source, outbox, cancel).map(|media| vec![media]);
    }
    let mut parts: Vec<OutgoingMedia> = Vec::new();
    let mut start = Duration::ZERO;
    while start < whole {
        let length = part.min(whole - start);
        if length < SHORTEST_PART && !parts.is_empty() {
            break;
        }
        match convert_span(source, outbox, cancel, Some((start, length))) {
            Ok(media) => parts.push(media),
            Err(failure) => {
                for made in &parts {
                    let _ = fs::remove_file(&made.path);
                }
                return Err(failure);
            }
        }
        start += part;
    }
    Ok(parts)
}

/// Converts what the system reads as a movie into the MP4 that is sent.
pub(crate) fn convert(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    convert_span(source, outbox, cancel, None)
}

/// Windows and Linux have nothing of the system to convert a video with: an H.264 MP4 within the limit goes as it
/// is, and anything else can still go as a document. Nor can it cut one into parts.
#[cfg(not(target_os = "macos"))]
fn convert_span(
    source: &Path,
    outbox: &Path,
    _cancel: &Cancel,
    span: Option<(Duration, Duration)>,
) -> Result<OutgoingMedia, MediaError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(MediaError::Unsupported("only files can be sent, not folders"));
    }
    if meta.len() == 0 {
        return Err(MediaError::Empty);
    }
    if span.is_some() {
        return Err(MediaError::Unsupported("off the Mac a long video cannot be cut into parts"));
    }
    let facts =
        mp4::probe(source).map_err(|_| MediaError::Unsupported("off the Mac only MP4 videos can be sent as video"))?;
    if !mp4::is_h264(source) {
        return Err(MediaError::Unsupported("off the Mac only H.264 videos can be sent as video"));
    }
    let size = meta.len();
    if size > MAX_BYTES {
        return Err(MediaError::TooBig { size, limit: MAX_BYTES });
    }
    let fresh = Fresh::name(outbox, ".mp4")?;
    fs::copy(source, fresh.path())?;
    outbox::make_private(fresh.path())?;
    let info = MediaInfo {
        mime: "video/mp4".into(),
        size,
        width: facts.width,
        height: facts.height,
        duration_ms: facts.duration_ms,
        ..MediaInfo::default()
    };
    Ok(OutgoingMedia { kind: MessageKind::Video, caption: None, info, path: fresh.keep(), once: false })
}

/// As [`convert`], of only a stretch of the movie: from where, and for how long.
#[cfg(target_os = "macos")]
fn convert_span(
    source: &Path,
    outbox: &Path,
    cancel: &Cancel,
    span: Option<(Duration, Duration)>,
) -> Result<OutgoingMedia, MediaError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(MediaError::Unsupported("only files can be sent, not folders"));
    }
    if meta.len() == 0 {
        return Err(MediaError::Empty);
    }

    let fresh = Fresh::name(outbox, ".mp4")?;
    let stretch =
        span.map(|(start, length)| (format!("{:.3}", start.as_secs_f64()), format!("{:.3}", length.as_secs_f64())));
    let size = match helper() {
        Some(helper) => fitted(&helper, source, fresh.path(), stretch.as_ref(), meta.len(), cancel)?,
        None => by_presets(source, fresh.path(), stretch.as_ref(), cancel)?,
    };
    outbox::make_private(fresh.path())?;

    let facts = mp4::probe(fresh.path())?;
    let thumbnail = preview::quicklook(fresh.path(), outbox, cancel);
    let info = MediaInfo {
        mime: "video/mp4".into(),
        size,
        width: facts.width,
        height: facts.height,
        duration_ms: facts.duration_ms,
        thumbnail,
        ..MediaInfo::default()
    };
    Ok(OutgoingMedia { kind: MessageKind::Video, caption: None, info, path: fresh.keep(), once: false })
}

/// Converted by the helper, to the best picture that fits [`MAX_BYTES`]. The size of what was made.
#[cfg(target_os = "macos")]
fn fitted(
    helper: &Path,
    source: &Path,
    made: &Path,
    stretch: Option<&(String, String)>,
    source_size: u64,
    cancel: &Cancel,
) -> Result<u64, MediaError> {
    let most = MAX_BYTES.to_string();
    let mut args: Vec<&std::ffi::OsStr> = vec![
        "--source".as_ref(),
        source.as_os_str(),
        "--output".as_ref(),
        made.as_os_str(),
        "--bytes".as_ref(),
        most.as_ref(),
    ];
    if let Some((start, length)) = stretch {
        let extra: [&std::ffi::OsStr; 4] = ["--start".as_ref(), start.as_ref(), "--duration".as_ref(), length.as_ref()];
        args.extend(extra);
    }
    match tools::run_at(helper, "zapspace-video", &args, CONVERSION_LIMIT, cancel) {
        Ok(()) => {}
        // So long that no picture worth sending fits.
        Err(MediaError::Tool { detail, .. }) if detail.contains("too long to fit") => {
            return Err(MediaError::TooBig { size: source_size, limit: MAX_BYTES });
        }
        Err(failure) => return Err(failure),
    }
    let size = fs::metadata(made)?.len();
    if size > MAX_BYTES {
        return Err(MediaError::TooBig { size, limit: MAX_BYTES });
    }
    Ok(size)
}

/// Converted by `avconvert`, at the first of its qualities that fits. The size of what was made.
#[cfg(target_os = "macos")]
fn by_presets(
    source: &Path,
    made: &Path,
    stretch: Option<&(String, String)>,
    cancel: &Cancel,
) -> Result<u64, MediaError> {
    let mut size = 0;
    for (attempt, preset) in PRESETS.iter().enumerate() {
        let mut args: Vec<&std::ffi::OsStr> = vec![
            "--preset".as_ref(),
            preset.as_ref(),
            "--source".as_ref(),
            source.as_os_str(),
            "--output".as_ref(),
            made.as_os_str(),
            "--replace".as_ref(),
        ];
        if let Some((start, length)) = stretch {
            let extra: [&std::ffi::OsStr; 4] =
                ["--start".as_ref(), start.as_ref(), "--duration".as_ref(), length.as_ref()];
            args.extend(extra);
        }
        tools::run("avconvert", &args, CONVERSION_LIMIT, cancel)?;
        size = fs::metadata(made)?.len();
        if size <= MAX_BYTES {
            break;
        }
        if attempt + 1 == PRESETS.len() {
            return Err(MediaError::TooBig { size, limit: MAX_BYTES });
        }
    }
    Ok(size)
}

#[cfg(all(test, not(target_os = "macos")))]
mod off_the_mac_tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    #[test]
    fn an_h264_video_goes_as_it_is_and_a_long_one_cannot_be_cut() {
        let outbox = tempfile::tempdir().unwrap();
        let media = prepare(&fixture("tiny.mp4"), outbox.path(), &Cancel::new()).unwrap();
        assert_eq!((media.kind, media.info.width, media.info.height), (MessageKind::Video, 160, 120));
        assert_eq!(fs::read(&media.path).unwrap(), fs::read(fixture("tiny.mp4")).unwrap());
        let whole = prepare_parts(&fixture("tiny.mp4"), outbox.path(), &Cancel::new(), STATUS_PART).unwrap();
        assert_eq!(whole.len(), 1, "short enough for one status");
        let cut = prepare_parts(&fixture("tiny.mp4"), outbox.path(), &Cancel::new(), Duration::from_millis(700));
        assert!(matches!(cut, Err(MediaError::Unsupported(_))));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    #[test]
    fn a_video_is_converted_measured_and_given_a_preview() {
        let outbox = tempfile::tempdir().unwrap();
        let media = prepare(&fixture("tiny.mp4"), outbox.path(), &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Video);
        assert_eq!(media.info.mime, "video/mp4");
        assert_eq!((media.info.width, media.info.height), (160, 120));
        assert!((1900..=2100).contains(&media.info.duration_ms), "{:?}", media.info);
        assert_eq!(media.info.size, fs::metadata(&media.path).unwrap().len());
        assert!(media.info.size <= MAX_BYTES);
        assert_eq!(media.path.extension().unwrap(), "mp4");
        assert_eq!(media.path.parent(), Some(outbox.path()));
        let thumb = media.info.thumbnail.expect("the system draws a frame of the video");
        assert_eq!(&thumb[..3], &[0xff, 0xd8, 0xff]);
        assert!(thumb.len() < 20_000, "{} bytes", thumb.len());
        // Nothing but the video is left in the outbox: the scratch folder is gone.
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 1);
    }

    /// The same movie both ways: with the helper (when it was built) and without it.
    #[test]
    fn the_helper_and_the_ready_made_qualities_both_make_the_video() {
        let outbox = tempfile::tempdir().unwrap();
        let old = outbox.path().join("old.mp4");
        let size = by_presets(&fixture("tiny.mp4"), &old, None, &Cancel::new()).unwrap();
        assert_eq!(size, fs::metadata(&old).unwrap().len());
        let Some(helper) = helper() else {
            eprintln!("zapspace-video was not built (scripts/build-film-helper.sh): only avconvert was tested");
            return;
        };
        let new = outbox.path().join("new.mp4");
        let source = fs::metadata(fixture("tiny.mp4")).unwrap().len();
        let size = fitted(&helper, &fixture("tiny.mp4"), &new, None, source, &Cancel::new()).unwrap();
        assert_eq!(size, fs::metadata(&new).unwrap().len());
        let facts = mp4::probe(&new).unwrap();
        assert_eq!((facts.width, facts.height), (160, 120));
        assert!((1900..=2100).contains(&facts.duration_ms), "{}", facts.duration_ms);
        assert!(mp4::is_h264(&new));
        // A stretch of it, and what is not a movie.
        let cut = outbox.path().join("cut.mp4");
        let stretch = ("0.700".to_owned(), "0.700".to_owned());
        fitted(&helper, &fixture("tiny.mp4"), &cut, Some(&stretch), source, &Cancel::new()).unwrap();
        assert!((600..=800).contains(&mp4::probe(&cut).unwrap().duration_ms));
        let fake = outbox.path().join("falso.mp4");
        fs::write(&fake, b"not a video").unwrap();
        let failed = fitted(&helper, &fake, &outbox.path().join("no.mp4"), None, 11, &Cancel::new());
        assert!(matches!(failed, Err(MediaError::Tool { tool: "zapspace-video", .. })), "{failed:?}");
        assert!(!outbox.path().join("no.mp4").exists());
    }

    #[test]
    fn a_long_video_is_cut_in_parts_in_order_and_a_short_one_is_left_whole() {
        let outbox = tempfile::tempdir().unwrap();
        // Two seconds, in parts of 700 ms: 700, 700 and what is left.
        let parts =
            prepare_parts(&fixture("tiny.mp4"), outbox.path(), &Cancel::new(), Duration::from_millis(700)).unwrap();
        let lengths: Vec<u32> = parts.iter().map(|part| part.info.duration_ms).collect();
        assert_eq!(parts.len(), 3, "{lengths:?}");
        assert!(lengths[..2].iter().all(|length| (600..=800).contains(length)), "{lengths:?}");
        assert!((450..=750).contains(&lengths[2]), "{lengths:?}");
        assert!((1900..=2200).contains(&lengths.iter().sum::<u32>()), "nothing is lost or doubled: {lengths:?}");
        for part in &parts {
            assert_eq!((part.kind, part.info.width, part.info.height), (MessageKind::Video, 160, 120));
            assert!(part.info.thumbnail.is_some());
            assert!(part.path.is_file());
        }
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 3);

        let whole = tempfile::tempdir().unwrap();
        let one = prepare_parts(&fixture("tiny.mp4"), whole.path(), &Cancel::new(), STATUS_PART).unwrap();
        assert_eq!(one.len(), 1);
        assert!((1900..=2100).contains(&one[0].info.duration_ms));

        // An end too short to be a part is dropped: 2 s in parts of 1.9 s is one part.
        let short_end = tempfile::tempdir().unwrap();
        let cut =
            prepare_parts(&fixture("tiny.mp4"), short_end.path(), &Cancel::new(), Duration::from_millis(1900)).unwrap();
        assert_eq!(cut.len(), 1);
    }

    #[test]
    fn cancelling_or_a_broken_file_leaves_no_part_behind() {
        let outbox = tempfile::tempdir().unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let stopped = prepare_parts(&fixture("tiny.mp4"), outbox.path(), &cancel, Duration::from_millis(700));
        assert!(matches!(stopped, Err(MediaError::Cancelled)));
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("falso.mp4");
        fs::write(&fake, b"not a video").unwrap();
        assert!(prepare_parts(&fake, outbox.path(), &Cancel::new(), STATUS_PART).is_err());
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_video_recorded_upright_keeps_its_orientation() {
        let outbox = tempfile::tempdir().unwrap();
        let media = prepare(&fixture("tiny-rotated.mp4"), outbox.path(), &Cancel::new()).unwrap();
        assert_eq!((media.info.width, media.info.height), (120, 160), "{:?}", media.info);
    }

    #[test]
    fn what_is_not_a_video_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let text = dir.path().join("falso.mp4");
        fs::write(&text, b"not a video").unwrap();
        assert!(prepare(&text, outbox.path(), &Cancel::new()).is_err());
        let empty = dir.path().join("vazio.mov");
        fs::write(&empty, b"").unwrap();
        assert!(matches!(prepare(&empty, outbox.path(), &Cancel::new()), Err(MediaError::Empty)));
        assert!(matches!(
            prepare(&dir.path().join("sumiu.mp4"), outbox.path(), &Cancel::new()),
            Err(MediaError::Io(_))
        ));
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 0, "a failed conversion leaves nothing behind");
    }

    #[test]
    fn cancelling_stops_the_conversion_and_cleans_up() {
        let outbox = tempfile::tempdir().unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(matches!(prepare(&fixture("tiny.mp4"), outbox.path(), &cancel), Err(MediaError::Cancelled)));
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 0);
    }
}
