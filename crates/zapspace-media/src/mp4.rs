//! The few facts a video's header holds: how long it plays and how big it looks.
//!
//! An MP4 or MOV file is a tree of boxes. `moov` holds `mvhd` (the timescale and
//! the length) and one `trak` per track, each with a `tkhd` (size and rotation)
//! and a handler saying whether it is video or sound. Nothing else is read, and
//! nothing is decoded.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::MediaError;

/// A header bigger than this is not a header.
const MAX_MOOV: u64 = 64 * 1024 * 1024;

/// What the window needs to lay a video bubble out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VideoFacts {
    pub duration_ms: u32,
    /// As shown: a phone video recorded upright says so with a rotation, and it
    /// is counted here already.
    pub width: u32,
    pub height: u32,
}

pub(crate) fn probe(path: &Path) -> Result<VideoFacts, MediaError> {
    facts(&moov(path)?).ok_or(MediaError::Unsupported("the video header could not be understood"))
}

/// How long any MP4 plays, a song in an `.m4a` as much as a film. `None` when the header
/// says nothing of it.
#[cfg_attr(not(windows), allow(dead_code, reason = "the Mac asks `afinfo`; tested everywhere"))]
pub(crate) fn duration_ms(path: &Path) -> Option<u32> {
    length(&moov(path).ok()?)
}

/// Whether the first video track is H.264, the one video every WhatsApp plays. Windows
/// sends a video as it is (it has nothing to convert one with), so it has to be this.
#[cfg_attr(not(windows), allow(dead_code, reason = "the Mac converts every video; tested everywhere"))]
pub(crate) fn is_h264(path: &Path) -> bool {
    moov(path).ok().is_some_and(|moov| video_format(&moov) == Some(*b"avc1"))
}

/// The `moov` box: the header, wherever in the file it is.
fn moov(path: &Path) -> Result<Vec<u8>, MediaError> {
    let mut file = File::open(path)?;
    let end = file.metadata()?.len();
    let mut at = 0u64;
    while at + 8 <= end {
        file.seek(SeekFrom::Start(at))?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        let mut size = u64::from(u32::from_be_bytes([header[0], header[1], header[2], header[3]]));
        let kind = [header[4], header[5], header[6], header[7]];
        let mut head_len = 8u64;
        if size == 1 {
            let mut large = [0u8; 8];
            file.read_exact(&mut large)?;
            size = u64::from_be_bytes(large);
            head_len = 16;
        } else if size == 0 {
            size = end - at;
        }
        if size < head_len {
            break;
        }
        if &kind == b"moov" {
            let len = size - head_len;
            if len > MAX_MOOV || at + size > end {
                break;
            }
            let mut moov = vec![0u8; len as usize];
            file.read_exact(&mut moov)?;
            return Ok(moov);
        }
        at += size;
    }
    Err(MediaError::Unsupported("this is not a video file"))
}

/// The boxes one after the other inside `data`: their kind and their contents.
fn children(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size = u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        let kind = [data[at + 4], data[at + 5], data[at + 6], data[at + 7]];
        let (head, size) = match size {
            0 => (8, data.len() - at),
            1 if at + 16 <= data.len() => {
                let mut large = [0u8; 8];
                large.copy_from_slice(&data[at + 8..at + 16]);
                (16, usize::try_from(u64::from_be_bytes(large)).unwrap_or(usize::MAX))
            }
            other => (8, other),
        };
        if size < head || at + size > data.len() {
            break;
        }
        out.push((kind, &data[at + head..at + size]));
        at += size;
    }
    out
}

fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(data).into_iter().find(|(found, _)| found == kind).map(|(_, payload)| payload)
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn be64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// The length the movie header (`mvhd`) gives, in milliseconds.
fn length(moov: &[u8]) -> Option<u32> {
    let header = child(moov, b"mvhd")?;
    let (timescale, duration) = if *header.first()? == 1 {
        (be32(header, 20)?, be64(header, 24)?)
    } else {
        (be32(header, 12)?, u64::from(be32(header, 16)?))
    };
    Some(if timescale == 0 {
        0
    } else {
        u32::try_from(duration.saturating_mul(1000) / u64::from(timescale)).unwrap_or(u32::MAX)
    })
}

/// The coding of the first video track's first sample description (`avc1`, `hvc1`...).
fn video_format(moov: &[u8]) -> Option<[u8; 4]> {
    for (kind, track) in children(moov) {
        let media = child(track, b"mdia");
        if &kind != b"trak"
            || media.and_then(|media| child(media, b"hdlr")).and_then(|hdlr| hdlr.get(8..12)) != Some(b"vide")
        {
            continue;
        }
        let stsd = child(child(child(media?, b"minf")?, b"stbl")?, b"stsd")?;
        // Version and flags, the number of entries, then the first entry's size and kind.
        return stsd.get(12..16)?.try_into().ok();
    }
    None
}

fn facts(moov: &[u8]) -> Option<VideoFacts> {
    let header = child(moov, b"mvhd")?;
    let (timescale, duration) = if *header.first()? == 1 {
        (be32(header, 20)?, be64(header, 24)?)
    } else {
        (be32(header, 12)?, u64::from(be32(header, 16)?))
    };
    let duration_ms = if timescale == 0 {
        0
    } else {
        u32::try_from(duration.saturating_mul(1000) / u64::from(timescale)).unwrap_or(u32::MAX)
    };

    for (kind, track) in children(moov) {
        if &kind != b"trak" {
            continue;
        }
        let handler = child(track, b"mdia").and_then(|media| child(media, b"hdlr"));
        if handler.and_then(|hdlr| hdlr.get(8..12)) != Some(b"vide") {
            continue;
        }
        let tkhd = child(track, b"tkhd")?;
        // The matrix starts after the ids and the length: 16 bytes of reserved
        // fields, layer, group, volume. Its width and height follow it.
        let base = if *tkhd.first()? == 1 { 36 } else { 24 } + 16;
        let (a, d) = (be32(tkhd, base)? as i32, be32(tkhd, base + 16)? as i32);
        let width = be32(tkhd, base + 36)? >> 16;
        let height = be32(tkhd, base + 40)? >> 16;
        // Turned a quarter: what the header calls width is the height on screen.
        let quarter = a == 0 && d == 0;
        let (width, height) = if quarter { (height, width) } else { (width, height) };
        return Some(VideoFacts { duration_ms, width, height });
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    fn mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
        let mut p = vec![0u8; 4]; // version and flags
        p.extend_from_slice(&[0; 8]); // creation, modification
        p.extend_from_slice(&timescale.to_be_bytes());
        p.extend_from_slice(&duration.to_be_bytes());
        p.extend_from_slice(&[0; 80]);
        boxed(b"mvhd", &p)
    }

    fn mvhd_v1(timescale: u32, duration: u64) -> Vec<u8> {
        let mut p = vec![1u8, 0, 0, 0];
        p.extend_from_slice(&[0; 16]);
        p.extend_from_slice(&timescale.to_be_bytes());
        p.extend_from_slice(&duration.to_be_bytes());
        p.extend_from_slice(&[0; 80]);
        boxed(b"mvhd", &p)
    }

    /// `quarter` writes the matrix of a video recorded with the phone upright.
    fn trak(handler: &[u8; 4], width: u32, height: u32, quarter: bool) -> Vec<u8> {
        let one = 0x0001_0000i32;
        let (a, b, c, d) = if quarter { (0, one, -one, 0) } else { (one, 0, 0, one) };
        let mut tkhd = vec![0u8, 0, 0, 3];
        tkhd.extend_from_slice(&[0; 20]); // dates, id, reserved, duration
        tkhd.extend_from_slice(&[0; 16]); // reserved, layer, group, volume
        for value in [a, b, 0, c, d, 0, 0, 0, 0x4000_0000] {
            tkhd.extend_from_slice(&value.to_be_bytes());
        }
        tkhd.extend_from_slice(&(width << 16).to_be_bytes());
        tkhd.extend_from_slice(&(height << 16).to_be_bytes());
        let mut hdlr = vec![0u8; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0; 13]);
        let mdia = boxed(b"mdia", &boxed(b"hdlr", &hdlr));
        boxed(b"trak", &[boxed(b"tkhd", &tkhd), mdia].concat())
    }

    fn mp4(moov_children: &[Vec<u8>]) -> Vec<u8> {
        [boxed(b"ftyp", b"isom\0\0\0\0isom"), boxed(b"mdat", &[0; 32]), boxed(b"moov", &moov_children.concat())]
            .concat()
    }

    fn probed(bytes: &[u8]) -> Result<VideoFacts, MediaError> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v.mp4");
        std::fs::write(&path, bytes).unwrap();
        probe(&path)
    }

    #[test]
    fn the_length_and_the_size_come_from_the_header_even_when_moov_is_last() {
        let bytes = mp4(&[mvhd_v0(600, 1500), trak(b"soun", 0, 0, false), trak(b"vide", 1920, 1080, false)]);
        assert_eq!(probed(&bytes).unwrap(), VideoFacts { duration_ms: 2500, width: 1920, height: 1080 });
    }

    #[test]
    fn a_video_recorded_upright_is_reported_upright() {
        let bytes = mp4(&[mvhd_v0(1000, 4000), trak(b"vide", 1920, 1080, true)]);
        assert_eq!(probed(&bytes).unwrap(), VideoFacts { duration_ms: 4000, width: 1080, height: 1920 });
    }

    #[test]
    fn the_64_bit_header_is_read_too() {
        let bytes = mp4(&[mvhd_v1(48_000, 48_000 * 90), trak(b"vide", 640, 360, false)]);
        assert_eq!(probed(&bytes).unwrap(), VideoFacts { duration_ms: 90_000, width: 640, height: 360 });
    }

    #[test]
    fn what_is_not_a_video_is_refused() {
        assert!(matches!(probed(b"just text, no boxes in here"), Err(MediaError::Unsupported(_))));
        assert!(matches!(
            probed(&mp4(&[mvhd_v0(1000, 1000), trak(b"soun", 0, 0, false)])),
            Err(MediaError::Unsupported(_))
        ));
        assert!(probed(&[]).is_err());
        // A box that claims to be bigger than the file.
        let mut lying = boxed(b"moov", &[0; 16]);
        lying[3] = 0xff;
        assert!(probed(&lying).is_err());
    }

    #[test]
    fn a_real_file_made_by_ffmpeg_reads_back_what_ffprobe_says() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tiny.mp4");
        let facts = probe(Path::new(path)).unwrap();
        // ffprobe: 2.000 s, 160x120 (and a 90° rotation tag on `tiny-rotated.mp4`).
        assert_eq!((facts.width, facts.height), (160, 120));
        assert!((1900..=2100).contains(&facts.duration_ms), "{facts:?}");
    }

    #[test]
    fn a_song_in_an_mp4_has_a_length_but_no_picture() {
        let dir = tempfile::tempdir().unwrap();
        let song = dir.path().join("musica.m4a");
        std::fs::write(&song, mp4(&[mvhd_v0(44_100, 44_100 * 3), trak(b"soun", 0, 0, false)])).unwrap();
        assert_eq!(duration_ms(&song), Some(3000));
        assert!(probe(&song).is_err(), "not a video");
        assert!(!is_h264(&song));
        assert_eq!(duration_ms(&dir.path().join("sumiu.m4a")), None);
    }

    #[test]
    fn the_video_coding_is_read_from_the_sample_description() {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tiny.mp4"));
        assert!(is_h264(path), "ffmpeg's default is H.264");
        // A made-up HEVC track: the same boxes, another coding.
        let stsd = boxed(b"stsd", &[&[0u8; 4][..], &1u32.to_be_bytes(), &boxed(b"hvc1", &[0; 8])].concat());
        let mut hdlr = vec![0u8; 8];
        hdlr.extend_from_slice(b"vide");
        let mdia = boxed(b"mdia", &[boxed(b"hdlr", &hdlr), boxed(b"minf", &boxed(b"stbl", &stsd))].concat());
        let moov = [mvhd_v0(1000, 1000), boxed(b"trak", &mdia)].concat();
        assert_eq!(video_format(&moov), Some(*b"hvc1"));
    }

    #[test]
    fn a_real_phone_style_rotated_file_is_reported_upright() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tiny-rotated.mp4");
        let facts = probe(Path::new(path)).unwrap();
        assert_eq!((facts.width, facts.height), (120, 160), "{facts:?}");
    }
}
