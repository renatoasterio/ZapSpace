//! H.264 both ways, with OpenH264: the camera's pictures encoded the way the call wants
//! them (constrained baseline, no reordering, about 1 Mbit/s, a whole picture every three
//! seconds or when asked, parameter sets before each whole one, Annex-B), and the other
//! side's pictures decoded, one decoder for each person.

use std::time::{Duration, Instant};

use openh264::OpenH264API;
use openh264::decoder::Decoder as H264Decoder;
use openh264::encoder::{
    BitRate, Encoder as H264Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, Profile, UsageType,
};
use openh264::formats::{YUVSlices, YUVSource};

use crate::pixels::Planar;

/// What an encoded picture is: the access unit, and whether it stands alone.
pub struct Encoded {
    pub unit: Vec<u8>,
    pub whole: bool,
}

/// The camera's encoder. It is made again when the size of the pictures changes.
pub struct Encoder {
    inner: Option<(H264Encoder, (usize, usize))>,
    /// The encoder could not be made: said once, and not tried again for that size.
    failed: Option<(usize, usize)>,
}

impl Encoder {
    pub fn new() -> Self {
        Self { inner: None, failed: None }
    }

    fn make() -> Option<H264Encoder> {
        let config = EncoderConfig::new()
            .usage_type(UsageType::CameraVideoRealTime)
            .profile(Profile::Baseline)
            .bitrate(BitRate::from_bps(1_000_000))
            .max_frame_rate(FrameRate::from_hz(30.0))
            .intra_frame_period(IntraFramePeriod::from_num_frames(90))
            // Over the bitrate, a picture may be left out rather than sent late.
            .skip_frames(true);
        // The size is taken from the first picture.
        H264Encoder::with_api_config(OpenH264API::from_source(), config).ok()
    }

    /// Encodes one picture. `whole` asks for one that stands alone. `Err(())` when the
    /// encoder could not be made (the window is to be told); `Ok(None)` when the encoder
    /// gave nothing for this picture.
    pub fn encode(&mut self, picture: &Planar, whole: bool) -> Result<Option<Encoded>, ()> {
        let size = (picture.width, picture.height);
        if self.inner.as_ref().is_none_or(|(_, made)| *made != size) {
            if self.failed == Some(size) {
                return Ok(None);
            }
            match Self::make() {
                Some(encoder) => self.inner = Some((encoder, size)),
                None => {
                    self.inner = None;
                    self.failed = Some(size);
                    return Err(());
                }
            }
        }
        let Some((encoder, _)) = self.inner.as_mut() else {
            return Ok(None);
        };
        if whole {
            encoder.force_intra_frame();
        }
        let ((y, ys), (u, us), (v, vs)) = picture.planes();
        let source = YUVSlices::new((y, u, v), size, (ys, us, vs));
        let Ok(stream) = encoder.encode(&source) else {
            return Ok(None);
        };
        let kind = stream.frame_type();
        if matches!(kind, FrameType::Skip | FrameType::Invalid) {
            return Ok(None);
        }
        let unit = stream.to_vec();
        if unit.is_empty() {
            return Ok(None);
        }
        Ok(Some(Encoded { unit, whole: matches!(kind, FrameType::IDR | FrameType::I) }))
    }
}

/// A decoded picture of the other side, in BGRA, no wider than was asked.
pub struct Decoded {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// The decoder of one person's pictures.
pub struct Decoder {
    inner: Option<H264Decoder>,
    /// Whether a picture that stands alone came: the ones before it cannot be decoded.
    started: bool,
    asked: Option<Instant>,
}

/// The kind of each part of an Annex-B access unit.
fn part_kinds(unit: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        while at + 3 < unit.len() {
            if unit[at] == 0 && unit[at + 1] == 0 && unit[at + 2] == 1 {
                at += 3;
                return Some(unit[at] & 0x1F);
            }
            at += 1;
        }
        None
    })
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            inner: H264Decoder::with_api_config(OpenH264API::from_source(), Default::default()).ok(),
            started: false,
            asked: None,
        }
    }

    /// Whether to ask the other side for a whole picture now: not more than once a second.
    fn want_whole(&mut self) -> bool {
        if self.asked.is_some_and(|asked| asked.elapsed() < Duration::from_secs(1)) {
            return false;
        }
        self.asked = Some(Instant::now());
        true
    }

    /// Decodes one access unit. `Err(true)` when a whole picture is to be asked for.
    pub fn feed(&mut self, unit: &[u8], most: usize) -> Result<Option<Decoded>, bool> {
        if !self.started {
            // Until a whole picture (with its parameter sets) comes, nothing can be decoded.
            if !part_kinds(unit).any(|kind| kind == 7) {
                return Err(self.want_whole());
            }
            self.started = true;
        }
        let Some(decoder) = self.inner.as_mut() else {
            return Err(false);
        };
        match decoder.decode(unit) {
            Ok(Some(picture)) => {
                let (width, height) = picture.dimensions();
                let (ys, us, vs) = picture.strides();
                let planes = ((picture.y(), ys), (picture.u(), us), (picture.v(), vs));
                let shown = crate::pixels::to_bgra(planes, width, height, most, false);
                Ok(shown.map(|(width, height, pixels)| Decoded { width, height, pixels }))
            }
            Ok(None) => Ok(None),
            Err(_) => {
                // A lost picture: the next ones lean on it until a whole one comes.
                self.started = false;
                Err(self.want_whole())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pixels::{Planar, yuv};

    fn picture(width: usize, height: usize, shift: usize) -> Planar {
        let mut planar = Planar::new(width, height);
        let (w, h) = (planar.width, planar.height);
        let luma = w * h;
        for row in 0..h {
            for x in 0..w {
                let (y, u, v) = yuv(((x + shift) * 3 % 256) as u8, (row * 2 % 256) as u8, 120);
                planar.data[row * w + x] = y;
                if row % 2 == 0 && x % 2 == 0 {
                    planar.data[luma + row / 2 * (w / 2) + x / 2] = u;
                    planar.data[luma + luma / 4 + row / 2 * (w / 2) + x / 2] = v;
                }
            }
        }
        planar
    }

    #[test]
    fn what_is_encoded_decodes_and_the_first_picture_stands_alone() {
        let mut encoder = Encoder::new();
        let mut decoder = Decoder::new();
        let mut shown = 0;
        for index in 0..10 {
            let encoded = encoder.encode(&picture(320, 240, index * 4), index == 6).unwrap().unwrap();
            let kinds: Vec<u8> = part_kinds(&encoded.unit).collect();
            if index == 0 || index == 6 {
                assert!(encoded.whole, "picture {index} was to stand alone");
                assert!(kinds.contains(&7) && kinds.contains(&8) && kinds.contains(&5), "{kinds:?}");
            } else {
                assert!(!encoded.whole);
                assert!(kinds.contains(&1), "{kinds:?}");
            }
            assert!(encoded.unit.starts_with(&[0, 0, 0, 1]), "Annex-B");
            if let Ok(Some(decoded)) = decoder.feed(&encoded.unit, 960) {
                assert_eq!((decoded.width, decoded.height), (320, 240));
                assert_eq!(decoded.pixels.len(), 320 * 240 * 4);
                shown += 1;
            }
        }
        assert!(shown >= 9, "{shown} of 10 pictures came out");
    }

    #[test]
    fn a_decoder_that_joins_late_asks_for_a_whole_picture_once_a_second() {
        let mut encoder = Encoder::new();
        let _first = encoder.encode(&picture(64, 48, 0), false).unwrap();
        let second = encoder.encode(&picture(64, 48, 2), false).unwrap().unwrap();
        let mut decoder = Decoder::new();
        assert_eq!(decoder.feed(&second.unit, 960).err(), Some(true));
        assert_eq!(decoder.feed(&second.unit, 960).err(), Some(false), "not again so soon");
    }

    #[test]
    fn the_size_can_change_in_the_middle() {
        let mut encoder = Encoder::new();
        assert!(encoder.encode(&picture(64, 48, 0), false).unwrap().unwrap().whole);
        assert!(!encoder.encode(&picture(64, 48, 1), false).unwrap().unwrap().whole);
        assert!(encoder.encode(&picture(96, 64, 0), false).unwrap().unwrap().whole, "a new size starts whole");
    }
}
