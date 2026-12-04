//! Animated GIFs: sent the way WhatsApp sends them, as a short video that plays in a loop.
//!
//! The system converts videos (`avconvert`) but does not read a GIF as one. So the frames are
//! decoded here, one at a time, and written as a plain QuickTime file of JPEG pictures, which
//! the system does read; from there on it is a video like any other. A frame is in memory only
//! while it is being written, however long the animation is.

use std::fs::File;
use std::io::{BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, RgbImage};
use zapspace_model::OutgoingMedia;

use crate::error::MediaError;
use crate::outbox;
use crate::tools::Cancel;
use crate::video;

/// The most frames taken from one animation, and the longest it may play.
const MAX_FRAMES: usize = 1_500;
const MAX_MS: u64 = 90_000;
/// The biggest side a frame keeps. A GIF is a small thing; a huge one is shrunk.
const MAX_SIDE: u32 = 720;
/// The smallest side the system's encoder is given.
const MIN_SIDE: u32 = 16;
/// What a frame that declares no delay (or an absurdly short one) lasts, as browsers do.
const DEFAULT_FRAME_MS: u32 = 100;
const JPEG_QUALITY: u8 = 92;
/// Milliseconds: the unit of every time in the file.
const TIMESCALE: u32 = 1_000;

/// Whether `path` starts as a GIF does.
pub(crate) fn is_gif(path: &Path) -> bool {
    use std::io::Read as _;
    let mut head = [0u8; 6];
    File::open(path).and_then(|mut file| file.read_exact(&mut head)).is_ok()
        && (&head == b"GIF87a" || &head == b"GIF89a")
}

/// Makes the GIF at `source` ready to send as a looping video. A GIF that does not move is
/// refused with `Unsupported`, for the caller to send it as the picture it is.
pub(crate) fn prepare(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let work = outbox::scratch(outbox)?;
    let movie = work.path().join("frames.mov");
    write_movie(source, &movie, cancel)?;
    let mut media = video::convert(&movie, outbox, cancel)?;
    media.info.animated = true;
    Ok(media)
}

fn picture_error(error: impl std::fmt::Display) -> MediaError {
    MediaError::Picture(error.to_string())
}

/// What is known of the frames once they are written: the size of each and how long it shows.
#[derive(Default)]
struct Frames {
    sizes: Vec<u32>,
    lengths: Vec<u32>,
}

fn write_movie(source: &Path, movie: &Path, cancel: &Cancel) -> Result<(), MediaError> {
    let decoder = GifDecoder::new(BufReader::new(File::open(source)?)).map_err(picture_error)?;
    let mut out = BufWriter::new(outbox::private_options().open(movie)?);

    let brand = boxed(b"ftyp", &[b"qt  ", &0u32.to_be_bytes(), b"qt  "]);
    out.write_all(&brand)?;
    // The pictures, back to back. Their box says how long it is once they are all written.
    let data_at = brand.len() as u64;
    out.write_all(&[0, 0, 0, 0])?;
    out.write_all(b"mdat")?;

    let mut frames = Frames::default();
    let mut size = None;
    let mut total_ms = 0u64;
    let mut written = 8u64;
    let mut jpeg = Vec::new();
    for frame in decoder.into_frames() {
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }
        let frame = frame.map_err(picture_error)?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let shown = numerator.checked_div(denominator).unwrap_or(0);
        let shown = if shown < 20 { DEFAULT_FRAME_MS } else { shown.min(10_000) };

        // Transparent parts go white, as a chat shows them; every frame gets the first one's size.
        let rgba = frame.into_buffer();
        let (wide, tall) = *size.get_or_insert_with(|| fitted(rgba.width(), rgba.height()));
        let mut flat = RgbImage::new(rgba.width(), rgba.height());
        for (from, to) in rgba.pixels().zip(flat.pixels_mut()) {
            let alpha = u32::from(from[3]);
            to.0 = [0, 1, 2].map(|channel| ((u32::from(from[channel]) * alpha + 255 * (255 - alpha)) / 255) as u8);
        }
        let flat = if (flat.width(), flat.height()) == (wide, tall) {
            flat
        } else {
            DynamicImage::ImageRgb8(flat).resize_exact(wide, tall, FilterType::Triangle).into_rgb8()
        };
        jpeg.clear();
        JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY).encode_image(&flat).map_err(picture_error)?;
        out.write_all(&jpeg)?;
        written += jpeg.len() as u64;
        frames.sizes.push(jpeg.len() as u32);
        frames.lengths.push(shown);
        total_ms += u64::from(shown);
        if frames.sizes.len() >= MAX_FRAMES || total_ms >= MAX_MS {
            break;
        }
        if written > u64::from(u32::MAX) / 2 {
            return Err(MediaError::TooBig { size: written, limit: u64::from(u32::MAX) / 2 });
        }
    }
    let Some((wide, tall)) = size else {
        return Err(MediaError::Empty);
    };
    if frames.sizes.len() < 2 {
        return Err(MediaError::Unsupported("a GIF that does not move is a picture"));
    }

    out.write_all(&index(&frames, wide, tall, data_at + 8, total_ms as u32))?;
    let mut file = out.into_inner().map_err(|error| MediaError::Io(error.into_error()))?;
    file.seek(SeekFrom::Start(data_at))?;
    file.write_all(&(written as u32).to_be_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// The size the frames are written at: no side above `MAX_SIDE`, both even (the video encoder
/// works on pairs of pixels) and neither too small for it.
fn fitted(wide: u32, tall: u32) -> (u32, u32) {
    let biggest = wide.max(tall).max(1);
    let scale = if biggest > MAX_SIDE { f64::from(MAX_SIDE) / f64::from(biggest) } else { 1.0 };
    let even = |side: u32| (((f64::from(side) * scale).round() as u32).max(MIN_SIDE) + 1) & !1;
    (even(wide), even(tall))
}

/// A box of a QuickTime file: its length, its name, what is in it.
fn boxed(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let length: usize = 8 + parts.iter().map(|part| part.len()).sum::<usize>();
    let mut out = Vec::with_capacity(length);
    out.extend_from_slice(&(length as u32).to_be_bytes());
    out.extend_from_slice(name);
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn be32(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_be_bytes()).collect()
}

/// The `moov` box: what the pictures are, where each one is and how long it shows.
fn index(frames: &Frames, wide: u32, tall: u32, first_at: u64, total_ms: u32) -> Vec<u8> {
    let count = frames.sizes.len() as u32;
    // "Nothing turned, nothing moved."
    let matrix = be32(&[0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000]);

    let movie_header = boxed(
        b"mvhd",
        &[&be32(&[0, 0, 0, TIMESCALE, total_ms, 0x1_0000]), &[1, 0], &[0; 10], &matrix, &[0; 24], &be32(&[2])],
    );
    let track_header =
        boxed(b"tkhd", &[&be32(&[0xf, 0, 0, 1, 0, total_ms]), &[0; 16], &matrix, &be32(&[wide << 16, tall << 16])]);
    let media_header = boxed(b"mdhd", &[&be32(&[0, 0, 0, TIMESCALE, total_ms]), &[0; 4]]);
    let handler = boxed(b"hdlr", &[&[0; 4], b"mhlr", b"vide", &[0; 12], &[0]]);
    let video_header = boxed(b"vmhd", &[&be32(&[1]), &[0; 8]]);
    let data_handler = boxed(b"hdlr", &[&[0; 4], b"dhlr", b"alis", &[0; 12], &[0]]);
    let data_reference = boxed(b"dinf", &[&boxed(b"dref", &[&be32(&[0, 1]), &boxed(b"alis", &[&be32(&[1])])])]);

    // The one kind of picture in the track: a JPEG, of this size, in full colour.
    let mut name = [0u8; 32];
    name[0] = 10;
    name[1..11].copy_from_slice(b"Photo JPEG");
    let mut description = b"jpeg".to_vec();
    description.extend_from_slice(&[0; 6]);
    description.extend_from_slice(&1u16.to_be_bytes()); // the data reference
    description.extend_from_slice(&[0; 4]); // version, revision
    description.extend_from_slice(&be32(&[0, 0, 512])); // vendor, temporal and spatial quality
    description.extend_from_slice(&(wide as u16).to_be_bytes());
    description.extend_from_slice(&(tall as u16).to_be_bytes());
    description.extend_from_slice(&be32(&[0x48_0000, 0x48_0000, 0])); // 72 dpi, data size
    description.extend_from_slice(&1u16.to_be_bytes()); // one picture a sample
    description.extend_from_slice(&name);
    description.extend_from_slice(&24u16.to_be_bytes());
    description.extend_from_slice(&(-1i16).to_be_bytes()); // no colour table
    let descriptions = boxed(b"stsd", &[&be32(&[0, 1]), &be32(&[4 + description.len() as u32]), &description]);

    // How long each shows: runs of frames with the same length.
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &length in &frames.lengths {
        match runs.last_mut() {
            Some((run, same)) if *same == length => *run += 1,
            _ => runs.push((1, length)),
        }
    }
    let mut times = be32(&[0, runs.len() as u32]);
    for (run, length) in runs {
        times.extend_from_slice(&be32(&[run, length]));
    }
    let times = boxed(b"stts", &[&times]);
    let chunks = boxed(b"stsc", &[&be32(&[0, 1, 1, 1, 1])]);
    let sizes = boxed(b"stsz", &[&be32(&[0, 0, count]), &be32(&frames.sizes)]);
    let mut at = first_at as u32;
    let mut offsets = Vec::with_capacity(frames.sizes.len());
    for size in &frames.sizes {
        offsets.push(at);
        at += size;
    }
    let offsets = boxed(b"stco", &[&be32(&[0, count]), &be32(&offsets)]);

    let table = boxed(b"stbl", &[&descriptions, &times, &chunks, &sizes, &offsets]);
    let media_info = boxed(b"minf", &[&video_header, &data_handler, &data_reference, &table]);
    let media = boxed(b"mdia", &[&media_header, &handler, &media_info]);
    boxed(b"moov", &[&movie_header, &boxed(b"trak", &[&track_header, &media])])
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage};
    use zapspace_model::MessageKind;

    use super::*;

    /// A dot that crosses the picture, `count` frames of `ms` milliseconds.
    fn animation(path: &Path, wide: u32, tall: u32, count: u32, ms: u32) {
        let mut encoder = GifEncoder::new(File::create(path).unwrap());
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for index in 0..count {
            let dot = index * wide / count.max(1);
            let image = RgbaImage::from_fn(wide, tall, |x, y| {
                if x.abs_diff(dot) < 6 && y.abs_diff(tall / 2) < 6 {
                    Rgba([250, 200, 40, 255])
                } else {
                    Rgba([20, 30, 60, 255])
                }
            });
            encoder.encode_frame(Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(ms, 1))).unwrap();
        }
    }

    #[test]
    fn a_gif_becomes_a_looping_video_of_the_same_length() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let gif = dir.path().join("bola.gif");
        animation(&gif, 121, 90, 12, 150);
        assert!(is_gif(&gif));

        let media = crate::prepare(&gif, outbox.path(), crate::Intent::Auto, &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Video);
        assert_eq!(media.info.mime, "video/mp4");
        assert!(media.info.animated, "it plays in a loop, as a GIF does");
        assert_eq!((media.info.width, media.info.height), (122, 90), "an odd side is made even");
        assert!((1_700..=1_900).contains(&media.info.duration_ms), "{:?}", media.info);
        assert!(media.info.thumbnail.is_some());
        assert_eq!(std::fs::read_dir(outbox.path()).unwrap().count(), 1, "the frames are gone");
    }

    #[test]
    fn a_gif_that_does_not_move_goes_as_a_picture_and_a_broken_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let still = dir.path().join("parada.gif");
        animation(&still, 64, 48, 1, 100);
        let media = crate::prepare(&still, outbox.path(), crate::Intent::Auto, &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Image);

        let broken = dir.path().join("quebrada.gif");
        std::fs::write(&broken, b"GIF89a and then nothing").unwrap();
        assert!(crate::prepare(&broken, outbox.path(), crate::Intent::Auto, &Cancel::new()).is_err());
        assert_eq!(std::fs::read_dir(outbox.path()).unwrap().count(), 1, "only the picture is left");

        let cancelled = Cancel::new();
        cancelled.cancel();
        let moving = dir.path().join("bola.gif");
        animation(&moving, 64, 48, 5, 100);
        assert!(matches!(prepare(&moving, outbox.path(), &cancelled), Err(MediaError::Cancelled)));
    }

    #[test]
    fn frames_are_fitted_to_what_the_encoder_takes() {
        assert_eq!(fitted(320, 240), (320, 240));
        assert_eq!(fitted(121, 91), (122, 92));
        assert_eq!(fitted(1440, 720), (720, 360));
        assert_eq!(fitted(4, 4), (16, 16));
    }
}
