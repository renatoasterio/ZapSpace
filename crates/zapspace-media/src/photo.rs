//! Photos: turned upright, flattened, shrunk and re-encoded as JPEG.
//!
//! Re-encoding is also what strips the metadata: a photo from a phone carries
//! the place where it was taken, the device and the time, and none of that is
//! copied to the new file. Nothing leaves the machine that the user did not see.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, Cursor, Write};
use std::path::Path;
use std::time::Duration;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, Rgb, RgbImage, RgbaImage};
use zapspace_model::{MediaInfo, MessageKind, OutgoingMedia};

use crate::error::MediaError;
use crate::outbox::{self, Fresh};
use crate::tools::{self, Cancel};

/// How a photo is shrunk and compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhotoOptions {
    /// The longest side, in pixels. A smaller photo is not enlarged.
    pub max_side: u32,
    /// JPEG quality, 1 to 100.
    pub quality: u8,
}

impl Default for PhotoOptions {
    /// What WhatsApp itself does by default: 1600 pixels, a bit of compression.
    fn default() -> Self {
        Self { max_side: 1600, quality: 80 }
    }
}

/// The longest side of the preview picture, in pixels. It is what the chat shows
/// until the full picture is somewhere to be loaded from, and what the other
/// side shows while it downloads: small on purpose.
pub const THUMBNAIL_SIDE: u32 = 192;
const THUMBNAIL_QUALITY: u8 = 70;

/// When a picture is read here and when the system reads it first.
#[derive(Clone, Copy, Debug)]
struct Plan {
    /// A PNG or JPEG with no more pixels than this is decoded right here.
    direct_pixels: u64,
    /// A bigger one is first shrunk to this many pixels on its longest side.
    shrink_side: u32,
}

impl Plan {
    /// About 4 megapixels decode in a few tens of MiB. A phone photo has three
    /// times that, and a big one eight: decoded whole it would be a spike of a
    /// few hundred MiB in the window's own memory. The system's `sips` decodes
    /// it in a process of its own, shrinking as it goes, and hands over a picture
    /// that still has more pixels than the 1600 that are sent.
    const DEFAULT: Self = Self { direct_pixels: 4_000_000, shrink_side: 2400 };
}

/// Opens a picture of any kind the system understands, turned upright.
///
/// Small PNGs and JPEGs are decoded by this program. Anything else is read by
/// the system's own `sips` first: a big photo (to keep the memory of the window
/// flat) or a format this program does not decode (a HEIC from an iPhone, a
/// WebP, a TIFF). That is why `work` is needed: a folder to put the converted
/// copy in for a moment.
pub fn load(source: &Path, work: &Path, cancel: &Cancel) -> Result<DynamicImage, MediaError> {
    load_with(source, work, cancel, Plan::DEFAULT)
}

fn load_with(source: &Path, work: &Path, cancel: &Cancel, plan: Plan) -> Result<DynamicImage, MediaError> {
    drop(File::open(source)?);
    let known = header_size(source);
    if known.is_some_and(|(width, height)| u64::from(width) * u64::from(height) <= plan.direct_pixels) {
        return match decode(source) {
            Ok(image) => Ok(image),
            Err(first) => via_sips(source, work, None, cancel).map_err(|_| first),
        };
    }

    // Big, or not a format decoded here: the system does the heavy part.
    let size = known.or_else(|| system_size(source, cancel));
    let shrink = size.filter(|&(width, height)| width.max(height) > plan.shrink_side).map(|_| plan.shrink_side);
    match via_sips(source, work, shrink, cancel) {
        Ok(image) => Ok(image),
        Err(MediaError::Cancelled) => Err(MediaError::Cancelled),
        // No `sips`, or it could not read it: try here, whatever it costs.
        Err(from_system) => match decode(source) {
            Ok(image) => Ok(image),
            Err(from_here) if known.is_some() => Err(from_here),
            Err(_) => Err(match from_system {
                // `sips` could not read it, or there is no `sips` at all (Windows, Linux): either
                // way neither the system nor this program reads it as a picture.
                MediaError::Tool { .. } | MediaError::ToolMissing(_) => {
                    MediaError::Picture("this is not a picture the system can read".into())
                }
                other => other,
            }),
        },
    }
}

/// The size of a PNG or JPEG, read from its header without decoding anything.
fn header_size(path: &Path) -> Option<(u32, u32)> {
    ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// The size of any picture the system can open.
fn system_size(path: &Path, cancel: &Cancel) -> Option<(u32, u32)> {
    let report = tools::capture(
        "sips",
        &["-g".as_ref(), "pixelWidth".as_ref(), "-g".as_ref(), "pixelHeight".as_ref(), path.as_os_str()],
        Duration::from_secs(30),
        cancel,
    )
    .ok()?;
    let value = |name: &str| -> Option<u32> {
        report.lines().find_map(|line| line.trim().strip_prefix(name)?.trim_start_matches(':').trim().parse().ok())
    };
    Some((value("pixelWidth")?, value("pixelHeight")?))
}

pub(crate) fn decode(path: &Path) -> Result<DynamicImage, MediaError> {
    if let Some(image) = decode_webp(path)? {
        return Ok(image);
    }
    let file = File::open(path)?;
    let reader = ImageReader::new(BufReader::new(file)).with_guessed_format()?;
    let mut decoder = reader.into_decoder().map_err(picture)?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(picture)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// A WebP picture, decoded by libwebp (built for stickers already): this program's own
/// decoders read only PNG, JPEG and GIF, and Windows and Linux have no `sips` to ask. `None` when the
/// file is not a WebP; an animated one gives its first frame.
fn decode_webp(path: &Path) -> Result<Option<DynamicImage>, MediaError> {
    use std::io::Read as _;
    let mut head = [0u8; 12];
    let mut file = File::open(path)?;
    if file.read_exact(&mut head).is_err() || &head[..4] != b"RIFF" || &head[8..] != b"WEBP" {
        return Ok(None);
    }
    let bytes = std::fs::read(path)?;
    let unreadable = || MediaError::Picture("the WebP picture could not be decoded".into());
    let decoded = webp::Decoder::new(&bytes).decode().ok_or_else(unreadable)?;
    let (width, height, pixels) = (decoded.width(), decoded.height(), decoded.to_vec());
    let image = if decoded.is_alpha() {
        image::RgbaImage::from_raw(width, height, pixels).map(DynamicImage::ImageRgba8)
    } else {
        image::RgbImage::from_raw(width, height, pixels).map(DynamicImage::ImageRgb8)
    };
    image.map(Some).ok_or_else(unreadable)
}

/// Has the system convert the picture to a JPEG, shrinking it to `shrink_to`
/// pixels on its longest side if given (never ask for that on a picture that is
/// already smaller: `sips` would enlarge it), then decodes that copy.
fn via_sips(source: &Path, work: &Path, shrink_to: Option<u32>, cancel: &Cancel) -> Result<DynamicImage, MediaError> {
    let scratch = outbox::scratch(work)?;
    let converted = scratch.path().join("converted.jpg");
    let side = shrink_to.map(|side| side.to_string());
    let mut args: Vec<&OsStr> =
        vec!["-s".as_ref(), "format".as_ref(), "jpeg".as_ref(), "-s".as_ref(), "formatOptions".as_ref(), "92".as_ref()];
    if let Some(side) = &side {
        args.push("--resampleHeightWidthMax".as_ref());
        args.push(side.as_ref());
    }
    args.push(source.as_os_str());
    args.push("--out".as_ref());
    args.push(converted.as_os_str());
    tools::run("sips", &args, Duration::from_secs(60), cancel)?;
    decode(&converted)
}

fn picture(failure: image::ImageError) -> MediaError {
    MediaError::Picture(failure.to_string())
}

/// Prepares the picture in `source`.
pub fn prepare_file(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    if std::fs::metadata(source)?.len() == 0 {
        return Err(MediaError::Empty);
    }
    let image = load(source, outbox, cancel)?;
    prepare(&image, outbox, &PhotoOptions::default())
}

/// Prepares a picture that is already in memory (a screenshot from the clipboard,
/// or one the user has just edited).
pub fn prepare(image: &DynamicImage, outbox: &Path, options: &PhotoOptions) -> Result<OutgoingMedia, MediaError> {
    let flat = flatten(image);
    let fitted = fit(&flat, options.max_side.max(16));
    let (width, height) = (fitted.width(), fitted.height());
    let jpeg = encode(&rgb(&fitted), options.quality.clamp(1, 100))?;
    let thumbnail = thumbnail(&fitted)?;

    let (fresh, mut file) = Fresh::create(outbox, ".jpg")?;
    file.write_all(&jpeg)?;
    file.flush()?;
    let info = MediaInfo {
        mime: "image/jpeg".into(),
        size: jpeg.len() as u64,
        width,
        height,
        thumbnail: Some(thumbnail),
        ..MediaInfo::default()
    };
    Ok(OutgoingMedia { kind: MessageKind::Image, caption: None, info, path: fresh.keep(), once: false })
}

/// The preview of a picture that was received, made here from its file: as big as a preview
/// may be ([`PREVIEW_MAX_SIDE`]), because the one its sender embeds is a blur once it fills
/// a bubble. Never sent to anybody.
pub fn sharp_preview(image: &DynamicImage) -> Result<Vec<u8>, MediaError> {
    let flat = flatten(image);
    let small = flat.thumbnail(PREVIEW_MAX_SIDE, PREVIEW_MAX_SIDE);
    encode(&rgb(&small), 82)
}

/// The small JPEG preview of a picture.
pub fn thumbnail(image: &DynamicImage) -> Result<Vec<u8>, MediaError> {
    let flat = flatten(image);
    let small = flat.thumbnail(THUMBNAIL_SIDE, THUMBNAIL_SIDE);
    encode(&rgb(&small), THUMBNAIL_QUALITY)
}

/// The most the picture of a web page weighs when it goes with a message, in bytes.
pub const CARD_PICTURE_BYTES: usize = 16 * 1024;

/// The picture of a web page, as it goes with the text that carries its address: as big
/// as a preview may be ([`PREVIEW_MAX_SIDE`]) when that stays light, and smaller until it
/// does. It travels inside the message itself, and is kept with it.
pub fn card_picture(image: &DynamicImage) -> Result<Vec<u8>, MediaError> {
    let flat = flatten(image);
    for (side, quality) in [(PREVIEW_MAX_SIDE, 72), (PREVIEW_MAX_SIDE, 55), (256, 55)] {
        // A picture that is small already is not made bigger.
        let made = if flat.width().max(flat.height()) <= side {
            encode(&rgb(flat.as_ref()), quality)?
        } else {
            encode(&rgb(&flat.thumbnail(side, side)), quality)?
        };
        if made.len() <= CARD_PICTURE_BYTES {
            return Ok(made);
        }
    }
    thumbnail(image)
}

/// The longest side, in pixels, of a preview that came with someone else's message.
/// The ones this program makes have 192; anything much bigger is not a preview.
pub const PREVIEW_MAX_SIDE: u32 = 320;

/// Opens the preview picture that came with a message, as pixels for the screen.
///
/// Whoever sent the message wrote these bytes, so nothing is taken on trust: the size
/// is read from the header first and a picture bigger than [`PREVIEW_MAX_SIDE`] is
/// refused without being decoded, and the decoder is held to a small allocation. Only
/// PNG and JPEG are read, which is what the protocol carries.
pub fn decode_preview(bytes: &[u8]) -> Result<RgbaImage, MediaError> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(MediaError::Io);
    let (width, height) = reader()?.into_dimensions().map_err(picture)?;
    if width == 0 || height == 0 || width.max(height) > PREVIEW_MAX_SIDE {
        return Err(MediaError::Picture(format!("a preview of {width}x{height} pixels")));
    }
    let mut reader = reader()?;
    let mut limits = Limits::no_limits();
    limits.max_image_width = Some(PREVIEW_MAX_SIDE);
    limits.max_image_height = Some(PREVIEW_MAX_SIDE);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode().map_err(picture)?.to_rgba8())
}

/// Opens a picture a service sent to be shown small (what a catalog shows of a product),
/// made no bigger than `side` pixels. It came from outside, so one that is too big to be
/// what was asked for is refused before it is opened.
pub fn decode_small(bytes: &[u8], side: u32) -> Result<RgbaImage, MediaError> {
    const MOST: u32 = 4096;
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(MediaError::Io);
    let (width, height) = reader()?.into_dimensions().map_err(picture)?;
    if width == 0 || height == 0 || width.max(height) > MOST {
        return Err(MediaError::Picture(format!("a small picture of {width}x{height} pixels")));
    }
    let mut reader = reader()?;
    let mut limits = Limits::no_limits();
    limits.max_image_width = Some(MOST);
    limits.max_image_height = Some(MOST);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(picture)?;
    let image = if width.max(height) > side { image.thumbnail(side, side) } else { image };
    Ok(image.to_rgba8())
}

/// A picture with transparency is laid over white: JPEG has none, and what lies
/// under a transparent pixel is usually black.
fn flatten(image: &DynamicImage) -> Cow<'_, DynamicImage> {
    if !image.color().has_alpha() {
        return Cow::Borrowed(image);
    }
    let rgba = image.to_rgba8();
    let mut flat = RgbImage::new(rgba.width(), rgba.height());
    for (from, to) in rgba.pixels().zip(flat.pixels_mut()) {
        let alpha = u32::from(from[3]);
        let over_white = |channel: u8| ((u32::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        *to = Rgb([over_white(from[0]), over_white(from[1]), over_white(from[2])]);
    }
    Cow::Owned(DynamicImage::ImageRgb8(flat))
}

fn fit(image: &DynamicImage, max_side: u32) -> Cow<'_, DynamicImage> {
    if image.width().max(image.height()) <= max_side {
        return Cow::Borrowed(image);
    }
    Cow::Owned(image.resize(max_side, max_side, FilterType::Lanczos3))
}

fn rgb(image: &DynamicImage) -> Cow<'_, RgbImage> {
    match image {
        DynamicImage::ImageRgb8(buffer) => Cow::Borrowed(buffer),
        other => Cow::Owned(other.to_rgb8()),
    }
}

fn encode(image: &RgbImage, quality: u8) -> Result<Vec<u8>, MediaError> {
    let mut out = Vec::with_capacity(image.as_raw().len() / 6);
    JpegEncoder::new_with_quality(&mut out, quality).encode_image(image).map_err(picture)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, Rgba, RgbaImage};

    use super::*;

    /// A picture where every pixel's colour says where it is, so that a rotation
    /// or a crop is visible in the result.
    fn gradient(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            Rgb([(x * 255 / width.max(1)) as u8, (y * 255 / height.max(1)) as u8, 90])
        })
    }

    fn save(dir: &Path, name: &str, image: &DynamicImage, format: ImageFormat) -> std::path::PathBuf {
        let path = dir.join(name);
        image.save_with_format(&path, format).unwrap();
        path
    }

    fn open_prepared(media: &OutgoingMedia) -> DynamicImage {
        decode(&media.path).unwrap()
    }

    fn near(pixel: Rgb<u8>, expected: [u8; 3], tolerance: i32) -> bool {
        pixel.0.iter().zip(expected).all(|(&got, want)| (i32::from(got) - i32::from(want)).abs() <= tolerance)
    }

    #[test]
    fn a_big_photo_is_shrunk_to_the_limit_keeping_its_proportions() {
        let dir = tempfile::tempdir().unwrap();
        let source = save(dir.path(), "grande.png", &DynamicImage::ImageRgb8(gradient(3200, 2400)), ImageFormat::Png);

        let media = prepare_file(&source, dir.path(), &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Image);
        assert_eq!((media.info.width, media.info.height), (1600, 1200));
        assert_eq!(media.info.mime, "image/jpeg");
        assert_eq!(media.info.size, std::fs::metadata(&media.path).unwrap().len());
        let bytes = std::fs::read(&media.path).unwrap();
        assert_eq!(&bytes[..3], &[0xff, 0xd8, 0xff], "it is a JPEG");
        assert_eq!(media.path.extension().unwrap(), "jpg");
        assert_eq!(media.path.parent(), Some(dir.path()), "it is made in the outbox");
        assert_ne!(media.path, source);
        let reopened = open_prepared(&media);
        assert_eq!((reopened.width(), reopened.height()), (1600, 1200));
    }

    #[test]
    fn a_small_photo_is_not_enlarged_and_a_portrait_is_limited_by_its_height() {
        let dir = tempfile::tempdir().unwrap();
        let small = save(dir.path(), "pequena.png", &DynamicImage::ImageRgb8(gradient(300, 200)), ImageFormat::Png);
        let media = prepare_file(&small, dir.path(), &Cancel::new()).unwrap();
        assert_eq!((media.info.width, media.info.height), (300, 200));

        let tall = save(dir.path(), "alta.png", &DynamicImage::ImageRgb8(gradient(1200, 2400)), ImageFormat::Png);
        let media = prepare_file(&tall, dir.path(), &Cancel::new()).unwrap();
        assert_eq!((media.info.width, media.info.height), (800, 1600));
    }

    #[test]
    fn the_preview_is_a_small_jpeg_with_the_same_proportions() {
        let dir = tempfile::tempdir().unwrap();
        let source = save(dir.path(), "a.png", &DynamicImage::ImageRgb8(gradient(1600, 800)), ImageFormat::Png);
        let media = prepare_file(&source, dir.path(), &Cancel::new()).unwrap();
        let thumb = media.info.thumbnail.expect("a photo always has a preview");
        assert_eq!(&thumb[..3], &[0xff, 0xd8, 0xff]);
        assert!(thumb.len() < 12_000, "a preview is small: {} bytes", thumb.len());
        let decoded = image::load_from_memory(&thumb).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (192, 96));
    }

    #[test]
    fn a_preview_from_a_message_is_opened_and_one_that_is_too_big_is_refused_unread() {
        let sharp = sharp_preview(&DynamicImage::ImageRgb8(gradient(1600, 800))).unwrap();
        let sharp = decode_preview(&sharp).unwrap();
        assert_eq!((sharp.width(), sharp.height()), (PREVIEW_MAX_SIDE, PREVIEW_MAX_SIDE / 2));
        let thumb = thumbnail(&DynamicImage::ImageRgb8(gradient(1600, 800))).unwrap();
        let opened = decode_preview(&thumb).unwrap();
        assert_eq!((opened.width(), opened.height()), (192, 96));
        assert!(opened.pixels().all(|pixel| pixel[3] == 255));

        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([1, 2, 3, 128])))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let opened = decode_preview(png.get_ref()).unwrap();
        assert_eq!(opened.get_pixel(3, 3).0, [1, 2, 3, 128], "a PNG keeps its transparency");

        let big = encode(&gradient(PREVIEW_MAX_SIDE + 1, 40), 80).unwrap();
        let refused = decode_preview(&big).unwrap_err().to_string();
        assert!(refused.contains("321x40"), "{refused}");
        assert!(
            decode_preview(&encode(&gradient(PREVIEW_MAX_SIDE, 40), 80).unwrap()).is_ok(),
            "the limit itself is fine"
        );

        assert!(decode_preview(b"not a picture at all").is_err());
        assert!(decode_preview(&[]).is_err());
        assert!(decode_preview(&thumb[..10]).is_err(), "a header that stops short");
    }

    #[test]
    fn transparency_is_laid_over_white() {
        let dir = tempfile::tempdir().unwrap();
        let mut picture = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        for y in 0..64 {
            for x in 32..64 {
                picture.put_pixel(x, y, Rgba([200, 30, 30, 255]));
            }
        }
        let source = save(dir.path(), "recorte.png", &DynamicImage::ImageRgba8(picture), ImageFormat::Png);
        let media = prepare_file(&source, dir.path(), &Cancel::new()).unwrap();
        let out = open_prepared(&media).to_rgb8();
        assert!(
            near(*out.get_pixel(8, 32), [255, 255, 255], 6),
            "transparent became white: {:?}",
            out.get_pixel(8, 32)
        );
        assert!(near(*out.get_pixel(56, 32), [200, 30, 30], 30), "opaque stayed: {:?}", out.get_pixel(56, 32));
    }

    /// A JPEG with an EXIF block, written by hand: orientation and a place.
    fn jpeg_with_exif(image: &RgbImage, orientation: u16) -> Vec<u8> {
        let plain = encode(image, 90).unwrap();
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        app1.extend_from_slice(b"GPS-LATITUDE-SECRET");
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&plain[2..]);
        out
    }

    #[test]
    fn the_orientation_in_the_metadata_is_applied_and_the_metadata_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        // 300x200 on disk, "rotate 90° clockwise" in its EXIF: it is shown 200x300.
        let source = dir.path().join("iphone.jpg");
        std::fs::write(&source, jpeg_with_exif(&gradient(300, 200), 6)).unwrap();
        assert!(std::fs::read(&source).unwrap().windows(6).any(|w| w == b"GPS-LA"));

        let media = prepare_file(&source, dir.path(), &Cancel::new()).unwrap();
        assert_eq!((media.info.width, media.info.height), (200, 300), "the photo is turned upright");
        let out = std::fs::read(&media.path).unwrap();
        assert!(!out.windows(4).any(|w| w == b"Exif"), "no EXIF block is carried over");
        assert!(!out.windows(6).any(|w| w == b"GPS-LA"), "the place is gone");
        // The top-left of the source (reddish-less, greenless) ends up at the top-right.
        let upright = open_prepared(&media).to_rgb8();
        let (top_right, bottom_left) = (upright.get_pixel(199, 2), upright.get_pixel(2, 297));
        assert!(top_right[0] < 40 && top_right[1] < 40, "source (0,0) is now top right: {top_right:?}");
        assert!(bottom_left[0] > 200 && bottom_left[1] > 200, "source (w,h) is now bottom left: {bottom_left:?}");
    }

    #[test]
    fn a_picture_in_memory_is_prepared_the_same_way_with_its_own_limits() {
        let dir = tempfile::tempdir().unwrap();
        let image = DynamicImage::ImageRgb8(gradient(1000, 500));
        let media = prepare(&image, dir.path(), &PhotoOptions { max_side: 400, quality: 60 }).unwrap();
        assert_eq!((media.info.width, media.info.height), (400, 200));
        let heavy = prepare(&image, dir.path(), &PhotoOptions { max_side: 400, quality: 95 }).unwrap();
        assert!(heavy.info.size > media.info.size, "a higher quality is a bigger file");
    }

    #[test]
    fn what_is_not_a_picture_is_refused_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("nao-e-foto.jpg");
        std::fs::write(&text, b"this is not a picture at all").unwrap();
        assert!(prepare_file(&text, dir.path(), &Cancel::new()).is_err());

        let empty = dir.path().join("vazia.png");
        std::fs::write(&empty, b"").unwrap();
        assert!(matches!(prepare_file(&empty, dir.path(), &Cancel::new()), Err(MediaError::Empty)));
        assert!(matches!(
            prepare_file(&dir.path().join("sumiu.png"), dir.path(), &Cancel::new()),
            Err(MediaError::Io(_))
        ));

        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 2, "only the two files we made: {left:?}");
    }

    /// A plan that sends everything bigger than a postage stamp through the system.
    #[cfg(target_os = "macos")]
    const EAGER: Plan = Plan { direct_pixels: 1_000, shrink_side: 300 };

    #[cfg(target_os = "macos")]
    #[test]
    fn a_big_photo_is_shrunk_by_the_system_first_and_still_comes_out_upright() {
        let dir = tempfile::tempdir().unwrap();
        // 900x600 on disk, turned a quarter by its metadata: upright it is 600x900.
        let source = dir.path().join("grande.jpg");
        std::fs::write(&source, jpeg_with_exif(&gradient(900, 600), 6)).unwrap();

        let image = load_with(&source, dir.path(), &Cancel::new(), EAGER).unwrap();
        assert_eq!((image.width(), image.height()), (200, 300), "shrunk to 300 on the long side, and upright");
        let upright = image.to_rgb8();
        let (top_right, bottom_left) = (upright.get_pixel(197, 2), upright.get_pixel(2, 297));
        assert!(top_right[0] < 60 && top_right[1] < 60, "source (0,0) is now top right: {top_right:?}");
        assert!(bottom_left[0] > 190 && bottom_left[1] > 190, "source (w,h) is now bottom left: {bottom_left:?}");
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "the converted copy is gone: {left:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_small_picture_is_not_enlarged_by_the_system_road() {
        let dir = tempfile::tempdir().unwrap();
        let source = save(dir.path(), "pequena.png", &DynamicImage::ImageRgb8(gradient(120, 80)), ImageFormat::Png);
        // Over the "direct" limit, but under the shrink side: converted, not stretched.
        let plan = Plan { direct_pixels: 1_000, shrink_side: 2400 };
        let image = load_with(&source, dir.path(), &Cancel::new(), plan).unwrap();
        assert_eq!((image.width(), image.height()), (120, 80));
    }

    #[test]
    fn a_webp_is_read_here_with_its_transparency() {
        let dir = tempfile::tempdir().unwrap();
        let mut pixels = image::RgbaImage::from_pixel(64, 48, image::Rgba([200, 30, 30, 255]));
        pixels.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        let encoded = webp::Encoder::from_rgba(pixels.as_raw(), 64, 48).encode_lossless();
        let path = dir.path().join("figura.webp");
        std::fs::write(&path, &*encoded).unwrap();
        let image = decode(&path).unwrap();
        assert_eq!((image.width(), image.height()), (64, 48));
        let rgba = image.to_rgba8();
        assert_eq!(rgba.get_pixel(0, 0)[3], 0);
        assert_eq!(rgba.get_pixel(10, 10), &image::Rgba([200, 30, 30, 255]));
        let broken = dir.path().join("quebrada.webp");
        std::fs::write(&broken, b"RIFF\0\0\0\0WEBPnothing").unwrap();
        assert!(matches!(decode(&broken), Err(MediaError::Picture(_))));
    }

    #[test]
    fn a_missing_file_is_an_io_error_and_a_text_file_a_picture_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(load(&dir.path().join("sumiu.jpg"), dir.path(), &Cancel::new()), Err(MediaError::Io(_))));
        let text = dir.path().join("texto.png");
        std::fs::write(&text, b"definitely not a picture").unwrap();
        let failure = load(&text, dir.path(), &Cancel::new()).unwrap_err();
        assert!(matches!(failure, MediaError::Picture(_)), "{failure:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_heic_from_the_system_converter_is_prepared_too() {
        let dir = tempfile::tempdir().unwrap();
        let png = save(dir.path(), "origem.png", &DynamicImage::ImageRgb8(gradient(640, 480)), ImageFormat::Png);
        let heic = dir.path().join("foto.heic");
        let made = tools::run(
            "sips",
            &["-s".as_ref(), "format".as_ref(), "heic".as_ref(), png.as_os_str(), "--out".as_ref(), heic.as_os_str()],
            std::time::Duration::from_secs(60),
            &Cancel::new(),
        );
        if made.is_err() || !heic.exists() {
            eprintln!("this machine cannot write HEIC; skipping");
            return;
        }
        let media = prepare_file(&heic, dir.path(), &Cancel::new()).unwrap();
        assert_eq!((media.info.width, media.info.height), (640, 480));
    }

    #[test]
    fn the_picture_of_a_page_is_small_enough_to_go_inside_a_message() {
        // A wide, busy picture, as a site's cover is.
        let cover = RgbImage::from_fn(1200, 630, |x, y| Rgb([(x * 7 + y * 3) as u8, (x ^ y) as u8, (y * 5) as u8]));
        let made = card_picture(&DynamicImage::ImageRgb8(cover)).unwrap();
        assert_eq!(&made[..3], &[0xff, 0xd8, 0xff]);
        assert!(made.len() <= CARD_PICTURE_BYTES, "{} bytes", made.len());
        let shown = decode_preview(&made).unwrap();
        assert!(shown.width() <= PREVIEW_MAX_SIDE && shown.width() >= THUMBNAIL_SIDE, "{} wide", shown.width());
        assert!((shown.width() * 630).div_ceil(1200).abs_diff(shown.height()) <= 1);

        // A small one keeps its size: it is not made bigger.
        let small = RgbImage::from_pixel(96, 64, Rgb([200, 60, 40]));
        let made = card_picture(&DynamicImage::ImageRgb8(small)).unwrap();
        let shown = decode_preview(&made).unwrap();
        assert_eq!((shown.width(), shown.height()), (96, 64));
    }
}
