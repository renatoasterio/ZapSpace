//! Stickers: a square WebP of 512 pixels, small enough to pop up at once in a chat.
//!
//! One is made from any picture ([`make`]), or taken as it is from a `.webp` that
//! already is a sticker ([`import`]), which is the only way an animated one gets
//! in: nothing the user does here builds an animation. One that moves is played a frame
//! at a time ([`Player`]). A sticker may carry a short sound
//! ([`prepare_sound`]), which travels in a second file next to it.
//!
//! WebP is the one codec this crate bundles (Google's libwebp): the system has no
//! tool that writes it.

use std::fmt;
use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageFormat, RgbaImage};
use zapspace_model::{MediaInfo, MessageKind, OutgoingMedia, sticker_sound_path};

use crate::audio;
use crate::error::MediaError;
use crate::outbox::Fresh;
use crate::photo;
use crate::tools::Cancel;

/// The side of a sticker, in pixels. Every WhatsApp expects exactly this.
pub const SIDE: u32 = 512;
/// The most a still sticker weighs. The official apps refuse heavier ones in a pack.
pub const STILL_BYTES: usize = 100 * 1024;
/// The most an animated sticker weighs.
pub const ANIMATED_BYTES: usize = 500 * 1024;
/// The longest sound a sticker carries.
pub const SOUND_MS: u32 = 30_000;
/// The side of the preview kept with a sticker (a PNG, to keep the transparency).
pub const PREVIEW_SIDE: u32 = 160;

/// The most frames an animated sticker is let in with.
const MAX_FRAMES: usize = 240;
/// A `.webp` bigger than this on a side is not opened to be made into a sticker.
const MAX_SOURCE_SIDE: u32 = 8192;
/// From the best to the worst that still looks like the picture.
const QUALITIES: [f32; 9] = [90.0, 80.0, 70.0, 60.0, 50.0, 40.0, 30.0, 20.0, 10.0];

/// A sticker ready to be kept in the library or sent.
#[derive(Clone, PartialEq, Eq)]
pub struct Sticker {
    /// The WebP file.
    pub webp: Vec<u8>,
    /// A small PNG of it (of the first frame, when it moves).
    pub preview: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

impl fmt::Debug for Sticker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sticker")
            .field("bytes", &self.webp.len())
            .field("width", &self.width)
            .field("height", &self.height)
            .field("animated", &self.animated)
            .finish_non_exhaustive()
    }
}

/// The sound of a sticker, ready to be sent: AAC in an `.m4a`.
#[derive(Clone, PartialEq, Eq)]
pub struct Sound {
    pub bytes: Vec<u8>,
    pub duration_ms: u32,
}

impl fmt::Debug for Sound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sound").field("bytes", &self.bytes.len()).field("duration_ms", &self.duration_ms).finish()
    }
}

/// The MIME type of a sticker's sound.
pub const SOUND_MIME: &str = "audio/mp4";

/// Makes a sticker of a picture: the whole of it, centred on a transparent square.
/// Cut it square first (the editor does) for it to fill the sticker.
pub fn make(image: &DynamicImage) -> Result<Sticker, MediaError> {
    let canvas = square(&image.to_rgba8());
    let encoder = webp::Encoder::from_rgba(canvas.as_raw(), SIDE, SIDE);
    let mut smallest = None;
    for quality in QUALITIES {
        let Ok(encoded) = encoder.encode_simple(false, quality) else {
            return Err(MediaError::Picture("the sticker could not be encoded".into()));
        };
        if encoded.len() <= STILL_BYTES {
            let preview = preview(&canvas)?;
            return Ok(Sticker { webp: encoded.to_vec(), preview, width: SIDE, height: SIDE, animated: false });
        }
        smallest = Some(encoded.len());
    }
    Err(MediaError::TooBig { size: smallest.unwrap_or(0) as u64, limit: STILL_BYTES as u64 })
}

/// Takes a `.webp` in. One that already is a sticker (the right size and light enough)
/// is kept byte for byte, which is what keeps an animated one moving; any other still
/// picture is made into one. An animation of the wrong size or weight is refused.
pub fn import(bytes: &[u8]) -> Result<Sticker, MediaError> {
    let not_webp = || MediaError::Picture("this is not a WebP picture".into());
    let features = webp::BitstreamFeatures::new(bytes).ok_or_else(not_webp)?;
    let (width, height) = (features.width(), features.height());
    if width == 0 || height == 0 {
        return Err(not_webp());
    }
    if features.has_animation() {
        if width != SIDE || height != SIDE {
            return Err(MediaError::Unsupported("an animated sticker has to be 512 by 512 pixels"));
        }
        if bytes.len() > ANIMATED_BYTES {
            return Err(MediaError::TooBig { size: bytes.len() as u64, limit: ANIMATED_BYTES as u64 });
        }
        let frames = riff::frames(bytes).ok_or_else(not_webp)?;
        if frames.is_empty() || frames.len() > MAX_FRAMES {
            return Err(MediaError::Unsupported("an animated sticker with no frames, or with too many"));
        }
        let first = first_frame(&frames[0]).ok_or_else(not_webp)?;
        return Ok(Sticker { webp: bytes.to_vec(), preview: preview(&first)?, width, height, animated: true });
    }
    if width.max(height) > MAX_SOURCE_SIDE {
        return Err(MediaError::Picture(format!("a WebP of {width}x{height} pixels")));
    }
    let pixels = still(bytes).ok_or_else(not_webp)?;
    if width == SIDE && height == SIDE && bytes.len() <= STILL_BYTES {
        return Ok(Sticker { webp: bytes.to_vec(), preview: preview(&pixels)?, width, height, animated: false });
    }
    make(&DynamicImage::ImageRgba8(pixels))
}

/// Makes a sticker of the file in `source`: a `.webp` goes through [`import`], any
/// other picture through [`make`]. `work` is a folder for a converted copy.
pub fn from_file(source: &Path, work: &Path, cancel: &Cancel) -> Result<Sticker, MediaError> {
    let meta = fs::metadata(source)?;
    if meta.len() == 0 {
        return Err(MediaError::Empty);
    }
    let is_webp = source.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("webp"));
    if is_webp {
        const LIMIT: u64 = 32 * 1024 * 1024;
        if meta.len() > LIMIT {
            return Err(MediaError::TooBig { size: meta.len(), limit: LIMIT });
        }
        return import(&fs::read(source)?);
    }
    make(&photo::load(source, work, cancel)?)
}

/// The pixels of a sticker (of its first frame, when it moves), for the screen.
pub fn decode(bytes: &[u8]) -> Result<RgbaImage, MediaError> {
    let not_webp = || MediaError::Picture("this is not a WebP picture".into());
    let features = webp::BitstreamFeatures::new(bytes).ok_or_else(not_webp)?;
    if features.width().max(features.height()) > SIDE * 2 {
        return Err(MediaError::Picture("a sticker bigger than a sticker".into()));
    }
    if features.has_animation() {
        let frames = riff::frames(bytes).ok_or_else(not_webp)?;
        return frames.first().and_then(first_frame).ok_or_else(not_webp);
    }
    still(bytes).ok_or_else(not_webp)
}

/// An animated sticker being played: one frame is decoded at a time, onto the one canvas
/// that is kept, so a long animation costs no more memory than a short one.
pub struct Player {
    file: Vec<u8>,
    spots: Vec<riff::Spot>,
    canvas: RgbaImage,
    /// The frame [`Player::advance`] draws next.
    next: usize,
}

impl fmt::Debug for Player {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Player").field("frames", &self.spots.len()).field("next", &self.next).finish_non_exhaustive()
    }
}

impl Player {
    /// The canvas of an animation is not let be bigger than this on a side.
    const MAX_SIDE: u32 = 1024;
    /// A file heavier than this is not played (a sticker weighs a quarter of it at most).
    const MAX_BYTES: usize = 4 * ANIMATED_BYTES;
    /// A frame that asks for less time than this is shown for [`Self::SLOW_MS`], as browsers do.
    const FAST_MS: u32 = 11;
    const SLOW_MS: u32 = 100;

    /// Opens the file of a sticker to play it. `None` when it does not move, or is not
    /// something that can be played: what is shown then is its still picture.
    pub fn open(file: Vec<u8>) -> Option<Self> {
        if file.len() > Self::MAX_BYTES {
            return None;
        }
        let spots: Vec<riff::Spot> = riff::frames(&file)?.iter().map(|frame| frame.spot(&file)).collect();
        let (width, height) = spots.first()?.canvas;
        let fits = |spot: &riff::Spot| spot.x + spot.width <= width && spot.y + spot.height <= height;
        if spots.len() < 2 || spots.len() > MAX_FRAMES || width.max(height) > Self::MAX_SIDE || !spots.iter().all(fits)
        {
            return None;
        }
        Some(Self { file, spots, canvas: RgbaImage::new(width, height), next: 0 })
    }

    /// How many frames the animation has.
    pub fn frames(&self) -> usize {
        self.spots.len()
    }

    /// Draws the next frame (the first again after the last) and says for how many
    /// milliseconds it is to be shown. `None` when the frame cannot be decoded: the
    /// animation is broken, and is not to be played further.
    pub fn advance(&mut self) -> Option<(&RgbaImage, u32)> {
        let index = self.next;
        if index == 0 {
            self.canvas.fill(0);
        } else {
            let before = &self.spots[index - 1];
            if before.dispose {
                let clear = RgbaImage::new(before.width, before.height);
                imageops::replace(&mut self.canvas, &clear, i64::from(before.x), i64::from(before.y));
            }
        }
        let spot = &self.spots[index];
        let pixels = still(&riff::still_file(spot.width, spot.height, &self.file[spot.data.clone()]))?;
        if pixels.dimensions() != (spot.width, spot.height) {
            return None;
        }
        if spot.blend {
            imageops::overlay(&mut self.canvas, &pixels, i64::from(spot.x), i64::from(spot.y));
        } else {
            imageops::replace(&mut self.canvas, &pixels, i64::from(spot.x), i64::from(spot.y));
        }
        self.next = (index + 1) % self.spots.len();
        let shown = if spot.duration < Self::FAST_MS { Self::SLOW_MS } else { spot.duration };
        Some((&self.canvas, shown))
    }
}

/// Makes an animated sticker out of pictures of the size of one, each shown for `frame_ms`.
/// Nothing the user does draws an animation: this is for the demonstration and the tests.
pub fn animate(pictures: &[RgbaImage], frame_ms: u32) -> Option<Vec<u8>> {
    let config = webp::WebPConfig::new().ok()?;
    let mut encoder = webp::AnimEncoder::new(SIDE, SIDE, &config);
    for (index, picture) in pictures.iter().enumerate() {
        if picture.dimensions() != (SIDE, SIDE) {
            return None;
        }
        let at = i32::try_from(index as u32 * frame_ms).ok()?;
        encoder.add_frame(webp::AnimFrame::from_rgba(picture.as_raw(), SIDE, SIDE, at));
    }
    Some(encoder.encode().to_vec())
}

/// Converts the audio in `source` into the sound of a sticker. `work` is a folder
/// (the account's outbox) the converted file lives in for a moment.
pub fn prepare_sound(source: &Path, work: &Path, cancel: &Cancel) -> Result<Sound, MediaError> {
    let media = audio::prepare(source, work, cancel)?;
    let bytes = fs::read(&media.path);
    let _ = fs::remove_file(&media.path);
    let bytes = bytes?;
    if media.info.duration_ms == 0 {
        return Err(MediaError::Unsupported("an audio with no length"));
    }
    if media.info.duration_ms > SOUND_MS {
        return Err(MediaError::Unsupported("the sound of a sticker is at most 30 seconds long"));
    }
    Ok(Sound { bytes, duration_ms: media.info.duration_ms })
}

/// Puts a sticker (and its sound) in the outbox, ready for `AccountHandle::send_media`.
pub fn prepare(sticker: &Sticker, sound: Option<&Sound>, outbox: &Path) -> Result<OutgoingMedia, MediaError> {
    let (fresh, mut file) = Fresh::create(outbox, ".webp")?;
    file.write_all(&sticker.webp)?;
    file.flush()?;
    let mut info = MediaInfo {
        mime: "image/webp".into(),
        size: sticker.webp.len() as u64,
        width: sticker.width,
        height: sticker.height,
        animated: sticker.animated,
        thumbnail: Some(sticker.preview.clone()),
        ..MediaInfo::default()
    };
    if let Some(sound) = sound {
        // The sound waits next to the sticker, under the name the engine looks for.
        let beside = sticker_sound_path(fresh.path());
        let mut file = crate::outbox::private_options().open(&beside)?;
        if let Err(failure) = file.write_all(&sound.bytes).and_then(|()| file.flush()) {
            let _ = fs::remove_file(&beside);
            return Err(failure.into());
        }
        info.duration_ms = sound.duration_ms.max(1);
    }
    Ok(OutgoingMedia { kind: MessageKind::Sticker, caption: None, info, path: fresh.keep(), once: false })
}

/// The picture, whole, in the middle of a transparent square of [`SIDE`] pixels.
fn square(image: &RgbaImage) -> RgbaImage {
    let (width, height) = (image.width().max(1), image.height().max(1));
    let scale = f64::from(SIDE) / f64::from(width.max(height));
    let fitted_width = ((f64::from(width) * scale).round() as u32).clamp(1, SIDE);
    let fitted_height = ((f64::from(height) * scale).round() as u32).clamp(1, SIDE);
    let fitted = if (fitted_width, fitted_height) == (width, height) {
        image.clone()
    } else {
        imageops::resize(image, fitted_width, fitted_height, FilterType::Lanczos3)
    };
    let mut canvas = RgbaImage::new(SIDE, SIDE);
    imageops::replace(
        &mut canvas,
        &fitted,
        i64::from((SIDE - fitted_width) / 2),
        i64::from((SIDE - fitted_height) / 2),
    );
    canvas
}

fn preview(pixels: &RgbaImage) -> Result<Vec<u8>, MediaError> {
    let small = if pixels.width().max(pixels.height()) > PREVIEW_SIDE {
        imageops::thumbnail(pixels, PREVIEW_SIDE, PREVIEW_SIDE)
    } else {
        pixels.clone()
    };
    let mut png = Vec::new();
    small
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|failure| MediaError::Picture(failure.to_string()))?;
    Ok(png)
}

/// Decodes a WebP that does not move.
fn still(bytes: &[u8]) -> Option<RgbaImage> {
    let decoded = webp::Decoder::new(bytes).decode()?;
    let (width, height) = (decoded.width(), decoded.height());
    if decoded.is_alpha() {
        RgbaImage::from_raw(width, height, decoded.to_vec())
    } else {
        let rgb = image::RgbImage::from_raw(width, height, decoded.to_vec())?;
        Some(DynamicImage::ImageRgb8(rgb).to_rgba8())
    }
}

/// The first frame of an animation, on a canvas of the animation's size.
fn first_frame(frame: &riff::Frame<'_>) -> Option<RgbaImage> {
    let pixels = still(&frame.as_still())?;
    let mut canvas = RgbaImage::new(frame.canvas.0, frame.canvas.1);
    imageops::replace(&mut canvas, &pixels, i64::from(frame.x), i64::from(frame.y));
    Some(canvas)
}

/// Just enough of the WebP container to find the frames of an animation, so that the
/// first one can be shown without decoding the others.
mod riff {
    pub struct Frame<'a> {
        pub canvas: (u32, u32),
        pub x: u32,
        pub y: u32,
        width: u32,
        height: u32,
        /// For how long the frame is shown, in milliseconds.
        duration: u32,
        /// Its rectangle is emptied before the next frame is drawn.
        dispose: bool,
        /// It is drawn over what is there, instead of in its place.
        blend: bool,
        /// The frame's own chunks (`ALPH`, `VP8 `, `VP8L`), as they are in the file.
        data: &'a [u8],
    }

    /// A frame of an animation without the file it is in: where its data is, instead.
    pub struct Spot {
        pub canvas: (u32, u32),
        pub x: u32,
        pub y: u32,
        pub width: u32,
        pub height: u32,
        pub duration: u32,
        pub dispose: bool,
        pub blend: bool,
        pub data: std::ops::Range<usize>,
    }

    /// The chunks of one frame as a WebP file of its own.
    pub fn still_file(width: u32, height: u32, data: &[u8]) -> Vec<u8> {
        let mut header = [0u8; 10];
        // The alpha flag: harmless when the frame turns out to have none.
        header[0] = 0x10;
        header[4..7].copy_from_slice(&(width - 1).to_le_bytes()[..3]);
        header[7..10].copy_from_slice(&(height - 1).to_le_bytes()[..3]);
        let body = 4 + 8 + header.len() + data.len();
        let mut file = Vec::with_capacity(8 + body);
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(body as u32).to_le_bytes());
        file.extend_from_slice(b"WEBPVP8X");
        file.extend_from_slice(&(header.len() as u32).to_le_bytes());
        file.extend_from_slice(&header);
        file.extend_from_slice(data);
        file
    }

    impl Frame<'_> {
        /// The frame as a WebP file of its own.
        pub fn as_still(&self) -> Vec<u8> {
            still_file(self.width, self.height, self.data)
        }

        /// The frame without its borrow of `file`, which is the file it was found in.
        pub fn spot(&self, file: &[u8]) -> Spot {
            let start = self.data.as_ptr() as usize - file.as_ptr() as usize;
            Spot {
                canvas: self.canvas,
                x: self.x,
                y: self.y,
                width: self.width,
                height: self.height,
                duration: self.duration,
                dispose: self.dispose,
                blend: self.blend,
                data: start..start + self.data.len(),
            }
        }
    }

    fn u24(bytes: &[u8]) -> u32 {
        u32::from(bytes[0]) | u32::from(bytes[1]) << 8 | u32::from(bytes[2]) << 16
    }

    /// The frames of an animated WebP, in order. `None` when the file is not one.
    pub fn frames(file: &[u8]) -> Option<Vec<Frame<'_>>> {
        if file.len() < 12 || &file[..4] != b"RIFF" || &file[8..12] != b"WEBP" {
            return None;
        }
        let mut canvas = None;
        let mut frames = Vec::new();
        let mut at = 12;
        while at + 8 <= file.len() {
            let name = &file[at..at + 4];
            let size = u32::from_le_bytes(file[at + 4..at + 8].try_into().ok()?) as usize;
            let start = at + 8;
            let end = start.checked_add(size)?;
            if end > file.len() {
                return None;
            }
            let payload = &file[start..end];
            match name {
                b"VP8X" if payload.len() >= 10 => canvas = Some((u24(&payload[4..7]) + 1, u24(&payload[7..10]) + 1)),
                b"ANMF" if payload.len() > 16 => frames.push(Frame {
                    canvas: canvas?,
                    x: u24(&payload[0..3]) * 2,
                    y: u24(&payload[3..6]) * 2,
                    width: u24(&payload[6..9]) + 1,
                    height: u24(&payload[9..12]) + 1,
                    duration: u24(&payload[12..15]),
                    dispose: payload[15] & 1 != 0,
                    blend: payload[15] & 2 == 0,
                    data: &payload[16..],
                }),
                _ => {}
            }
            // Chunks are padded to an even size.
            at = end + (size & 1);
        }
        Some(frames)
    }
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    fn picture(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_fn(width, height, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
        }))
    }

    /// Noise, which no codec makes small: the worst a photo can be.
    fn noise(side: u32) -> DynamicImage {
        let mut random = fastrand::Rng::with_seed(7);
        DynamicImage::ImageRgba8(RgbaImage::from_fn(side, side, |_, _| {
            Rgba([random.u8(..), random.u8(..), random.u8(..), 255])
        }))
    }

    #[test]
    fn a_picture_becomes_a_square_light_sticker_with_room_around_it() {
        let sticker = make(&picture(800, 400)).unwrap();
        assert_eq!((sticker.width, sticker.height, sticker.animated), (SIDE, SIDE, false));
        assert!(sticker.webp.len() <= STILL_BYTES);
        let pixels = decode(&sticker.webp).unwrap();
        assert_eq!(pixels.dimensions(), (SIDE, SIDE));
        // 800x400 fits as 512x256: a band of nothing above and below.
        assert_eq!(pixels.get_pixel(256, 20)[3], 0, "transparent above the picture");
        assert_eq!(pixels.get_pixel(256, 256)[3], 255, "the picture in the middle");
        assert_eq!(pixels.get_pixel(256, 500)[3], 0, "transparent below the picture");
        let preview = image::load_from_memory(&sticker.preview).unwrap();
        assert_eq!((preview.width(), preview.height()), (PREVIEW_SIDE, PREVIEW_SIDE));
        assert!(sticker.preview.starts_with(b"\x89PNG"));
    }

    #[test]
    fn a_small_picture_is_enlarged_to_fill_the_sticker() {
        let sticker = make(&picture(64, 64)).unwrap();
        let pixels = decode(&sticker.webp).unwrap();
        assert_eq!(pixels.get_pixel(2, 2)[3], 255);
        assert_eq!(pixels.get_pixel(509, 509)[3], 255);
    }

    #[test]
    fn the_quality_goes_down_until_the_sticker_is_light_enough() {
        let sticker = make(&noise(512)).unwrap();
        assert!(sticker.webp.len() <= STILL_BYTES, "{} bytes", sticker.webp.len());
    }

    #[test]
    fn a_webp_that_already_is_a_sticker_is_kept_byte_for_byte() {
        let first = make(&picture(512, 512)).unwrap();
        let again = import(&first.webp).unwrap();
        assert_eq!(again.webp, first.webp);
        assert!(!again.animated);
    }

    #[test]
    fn a_webp_of_another_size_is_made_into_a_sticker() {
        let pixels = picture(300, 200).to_rgba8();
        let other = webp::Encoder::from_rgba(pixels.as_raw(), 300, 200).encode(80.0).to_vec();
        let sticker = import(&other).unwrap();
        assert_eq!((sticker.width, sticker.height), (SIDE, SIDE));
        assert_ne!(sticker.webp, other);
    }

    #[test]
    fn what_is_not_a_webp_is_refused() {
        assert!(matches!(import(b"not a picture at all"), Err(MediaError::Picture(_))));
        assert!(matches!(import(b""), Err(MediaError::Picture(_))));
        assert!(decode(b"RIFF\x04\0\0\0WEBP").is_err());
    }

    fn animation(side: u32, frames: usize) -> Vec<u8> {
        let config = webp::WebPConfig::new().unwrap();
        let pictures: Vec<RgbaImage> = (0..frames)
            .map(|index| RgbaImage::from_pixel(side, side, Rgba([(index * 80) as u8, 200, 40, 255])))
            .collect();
        let mut encoder = webp::AnimEncoder::new(side, side, &config);
        for (index, picture) in pictures.iter().enumerate() {
            encoder.add_frame(webp::AnimFrame::from_rgba(picture.as_raw(), side, side, index as i32 * 100));
        }
        encoder.encode().to_vec()
    }

    #[test]
    fn an_animated_sticker_is_kept_as_it_is_and_previewed_by_its_first_frame() {
        let file = animation(SIDE, 3);
        let sticker = import(&file).unwrap();
        assert!(sticker.animated);
        assert_eq!(sticker.webp, file);
        let first = decode(&file).unwrap();
        assert_eq!(first.dimensions(), (SIDE, SIDE));
        let pixel = first.get_pixel(100, 100);
        assert!(pixel[0] < 30 && pixel[1] > 170 && pixel[3] == 255, "{pixel:?}");
        assert!(sticker.preview.starts_with(b"\x89PNG"));
    }

    #[test]
    fn an_animation_is_played_a_frame_at_a_time_and_starts_over() {
        let pictures: Vec<RgbaImage> = (0..3u8)
            .map(|index| {
                // A square that moves over nothing: what is left behind has to go away.
                RgbaImage::from_fn(SIDE, SIDE, |x, y| {
                    let left = u32::from(index) * 150;
                    if (left..left + 100).contains(&x) && y < 100 {
                        Rgba([250, 20, 20, 255])
                    } else {
                        Rgba([0, 0, 0, 0])
                    }
                })
            })
            .collect();
        let file = animate(&pictures, 70).unwrap();
        assert!(import(&file).unwrap().animated);
        let mut player = Player::open(file).unwrap();
        assert_eq!(player.frames(), 3);
        for turn in 0..7usize {
            let index = (turn % 3) as u32;
            let (canvas, shown) = player.advance().unwrap();
            assert!(shown >= 11, "{shown}");
            if index < 2 {
                assert_eq!(shown, 70);
            }
            for square in 0..3u32 {
                let pixel = canvas.get_pixel(square * 150 + 50, 50);
                if square == index {
                    assert!(pixel[0] > 200 && pixel[3] > 200, "turn {turn}, square {square}: {pixel:?}");
                } else {
                    assert!(pixel[3] < 40, "turn {turn}, square {square}: {pixel:?}");
                }
            }
        }
        // What does not move is not played.
        let still = make(&picture(300, 300)).unwrap();
        assert!(Player::open(still.webp).is_none());
        assert!(Player::open(b"RIFF\x04\0\0\0WEBP".to_vec()).is_none());
        assert!(Player::open(Vec::new()).is_none());
    }

    #[test]
    fn an_animation_of_the_wrong_size_is_refused() {
        assert!(matches!(import(&animation(256, 2)), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn a_broken_container_does_not_panic() {
        let file = animation(SIDE, 2);
        for cut in [0, 5, 12, 20, 31, 60, file.len() / 2, file.len() - 1] {
            let _ = import(&file[..cut]);
            let _ = decode(&file[..cut]);
        }
        let mut lying = file.clone();
        lying[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        let _ = import(&lying);
    }

    #[test]
    fn a_sticker_goes_to_the_outbox_with_its_sound_beside_it() {
        let outbox = tempfile::tempdir().unwrap();
        let sticker = make(&picture(512, 512)).unwrap();

        let silent = prepare(&sticker, None, outbox.path()).unwrap();
        assert_eq!(silent.kind, MessageKind::Sticker);
        assert_eq!(silent.info.mime, "image/webp");
        assert_eq!(silent.info.duration_ms, 0);
        assert_eq!(silent.sound_path(), None);
        assert_eq!(fs::read(&silent.path).unwrap(), sticker.webp);

        let sound = Sound { bytes: vec![1, 2, 3], duration_ms: 2400 };
        let loud = prepare(&sticker, Some(&sound), outbox.path()).unwrap();
        assert_eq!(loud.info.duration_ms, 2400);
        let beside = loud.sound_path().unwrap();
        assert_eq!(beside.parent(), Some(outbox.path()));
        assert_eq!(fs::read(beside).unwrap(), [1, 2, 3]);
    }
}
