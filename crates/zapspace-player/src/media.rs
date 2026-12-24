//! Reading a file with Media Foundation, the decoders that are part of Windows.
//!
//! A source reader gives the decoded pictures (NV12, or P010 for ten bits) and the decoded
//! sound of a file, one at a time. This is the one place of the program with `unsafe`: every
//! function of Windows is, in Rust. The rules it keeps: COM is started on the thread that
//! asks, before anything is asked, and what is made here never leaves that thread; a buffer
//! is read only between its `Lock` and its `Unlock`, and only as far as it says it goes.

use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{GUID, PCWSTR};

use crate::code;
use crate::picture::{Colours, Shape, draw};
use crate::play::{Heard, Shown, Source};

const PICTURES: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const SOUND: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
const WHOLE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

/// Media Foundation counts time in tenths of a microsecond.
const TICKS: f64 = 10_000_000.0;
/// How long a picture that does not say is shown, in seconds.
const A_PICTURE: f64 = 1.0 / 30.0;

/// Why a file is not played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// There is nothing in it to play.
    Nothing,
    /// It is HEVC, and this Windows has no decoder for it.
    NoHevc,
    Failed,
}

impl Trouble {
    pub fn code(self) -> i32 {
        match self {
            Self::Nothing => code::NOTHING,
            Self::NoHevc => code::NO_HEVC,
            Self::Failed => code::FAILED,
        }
    }
}

impl From<windows::core::Error> for Trouble {
    fn from(_: windows::core::Error) -> Self {
        Self::Failed
    }
}

/// How the sound comes out of its decoder.
#[derive(Clone, Copy)]
struct Tone {
    rate: u32,
    channels: usize,
    /// Numbers of 32 bits with a point, and not of 16 without.
    float: bool,
}

/// An open file, nothing of it asked for yet.
fn reader(path: &Path) -> Result<IMFSourceReader, Trouble> {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: COM and Media Foundation are started before anything else is asked of them, and
    // stay so until the program ends. `name` ends in a zero and outlives the call.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let reader = MFCreateSourceReaderFromURL(PCWSTR(name.as_ptr()), None)?;
        reader.SetStreamSelection(ALL, false)?;
        Ok(reader)
    }
}

/// Asks for a stream decoded, as `format`.
fn decoded(reader: &IMFSourceReader, stream: u32, major: &GUID, format: &GUID) -> windows::core::Result<()> {
    // SAFETY: the identifiers outlive the calls, which keep none of them.
    unsafe {
        let wanted = MFCreateMediaType()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, format)?;
        if *format == MFAudioFormat_PCM {
            wanted.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        }
        reader.SetCurrentMediaType(stream, None, &wanted)?;
        reader.SetStreamSelection(stream, true)
    }
}

/// Whether a coding is HEVC (H.265), by any of the four letters it goes by.
fn is_hevc(coding: &GUID) -> bool {
    let letters = coding.data1.to_le_bytes();
    [b"HEVC", b"HEVS", b"H265", b"HVC1", b"HEV1", b"DVH1", b"DVHE"]
        .iter()
        .any(|known| letters.eq_ignore_ascii_case(*known))
}

fn tone(reader: &IMFSourceReader) -> windows::core::Result<Tone> {
    // SAFETY: plain questions about a type that is held until they are answered.
    unsafe {
        let kind = reader.GetCurrentMediaType(SOUND)?;
        Ok(Tone {
            rate: kind.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
            channels: kind.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?.max(1) as usize,
            float: kind.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_Float,
        })
    }
}

/// Asks for the sound of a file. `None` when it has none, or none that can be decoded.
fn open_sound(reader: &IMFSourceReader) -> Option<Tone> {
    [MFAudioFormat_Float, MFAudioFormat_PCM]
        .iter()
        .find(|format| decoded(reader, SOUND, &MFMediaType_Audio, format).is_ok())
        .and_then(|_| tone(reader).ok())
}

/// The next sample of a stream, when it is, and whether the stream changed its type with it.
struct Read {
    sample: IMFSample,
    at: f64,
    changed: bool,
}

/// `Ok(None)` at the end of the stream.
fn next(reader: &IMFSourceReader, stream: u32) -> Result<Option<Read>, ()> {
    let mut changed = false;
    loop {
        let (mut flags, mut at, mut sample) = (0u32, 0i64, None);
        // SAFETY: the three places written to outlive the call.
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut at), Some(&mut sample)) }
            .map_err(|_| ())?;
        let has = |flag: MF_SOURCE_READER_FLAG| flags & flag.0 as u32 != 0;
        if has(MF_SOURCE_READERF_ERROR) {
            return Err(());
        }
        changed |= has(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED);
        if let Some(sample) = sample {
            return Ok(Some(Read { sample, at: at as f64 / TICKS, changed }));
        }
        if has(MF_SOURCE_READERF_ENDOFSTREAM) {
            return Ok(None);
        }
    }
}

/// Reads the bytes of a sample with `with`.
fn bytes<T>(sample: &IMFSample, with: impl FnOnce(&[u8]) -> T) -> Result<T, ()> {
    // SAFETY: between `Lock` and `Unlock` the buffer stays where it is, and holds `length`
    // bytes from `start`; the slice made of them does not outlive `with`.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(|_| ())?;
        let (mut start, mut length) = (std::ptr::null_mut(), 0u32);
        buffer.Lock(&mut start, None, Some(&mut length)).map_err(|_| ())?;
        let data = if start.is_null() { &[][..] } else { std::slice::from_raw_parts(start, length as usize) };
        let read = with(data);
        let _ = buffer.Unlock();
        Ok(read)
    }
}

fn next_sound(reader: &IMFSourceReader, tone_now: &mut Tone) -> Result<Option<Heard>, ()> {
    let Some(read) = next(reader, SOUND)? else { return Ok(None) };
    if read.changed {
        *tone_now = tone(reader).map_err(|_| ())?;
    }
    let tone = *tone_now;
    let frames = bytes(&read.sample, |data| {
        let values: Vec<f32> = if tone.float {
            data.as_chunks::<4>().0.iter().map(|value| f32::from_le_bytes(*value)).collect()
        } else {
            data.as_chunks::<2>().0.iter().map(|value| f32::from(i16::from_le_bytes(*value)) / 32_768.0).collect()
        };
        values.chunks_exact(tone.channels).map(crate::play::two_sides).collect()
    })?;
    Ok(Some(Heard { at: read.at, rate: tone.rate, frames }))
}

/// How the pictures come out of their decoder. `turns` is said by the file, not by it.
fn shape(reader: &IMFSourceReader, turns: u8) -> windows::core::Result<Shape> {
    // SAFETY: plain questions about a type that is held until they are answered. The area is
    // written over a value made of whole numbers alone, of the size that is told.
    unsafe {
        let kind = reader.GetCurrentMediaType(PICTURES)?;
        let pair = |key: &GUID| kind.GetUINT64(key).map(|both| ((both >> 32) as u32, both as u32));
        let (wide, high) = pair(&MF_MT_FRAME_SIZE)?;
        let deep = kind.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_P010;
        let size = if deep { 2 } else { 1 };
        let stride = kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(0, |stride| (stride as i32).max(0) as u32);
        // The part of it that is seen: an MFVideoArea, two offsets and a size.
        let mut area = [0u8; 16];
        let mut seen = (0, 0, wide, high);
        if kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None).is_ok() {
            let offset = |at: usize| i16::from_le_bytes([area[at + 2], area[at + 3]]).max(0) as u32;
            let side = |at: usize| u32::from_le_bytes([area[at], area[at + 1], area[at + 2], area[at + 3]]);
            let area = (offset(0), offset(4), side(8), side(12));
            if area.2 > 0 && area.3 > 0 && area.0 + area.2 <= wide && area.1 + area.3 <= high {
                seen = area;
            }
        }
        let matrix = kind.GetUINT32(&MF_MT_YUV_MATRIX).unwrap_or(0) as i32;
        let is = |known: &[MFVideoTransferMatrix]| known.contains(&MFVideoTransferMatrix(matrix));
        let colours = if is(&[MFVideoTransferMatrix_BT709]) {
            Colours::Bt709
        } else if is(&[MFVideoTransferMatrix_BT601]) {
            Colours::Bt601
        } else if is(&[MFVideoTransferMatrix_BT2020_10, MFVideoTransferMatrix_BT2020_12]) {
            Colours::Bt2020
        } else if wide.min(high) >= 720 {
            // Not said: small pictures follow the older standard.
            Colours::Bt709
        } else {
            Colours::Bt601
        };
        Ok(Shape {
            wide: seen.2 as usize,
            high: seen.3 as usize,
            left: seen.0 as usize,
            top: seen.1 as usize,
            stride: stride.max(wide * size) as usize,
            rows: high as usize,
            deep,
            turns,
            aspect: pair(&MF_MT_PIXEL_ASPECT_RATIO).unwrap_or((1, 1)),
            colours,
            full: kind.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).is_ok_and(|range| range as i32 == MFNominalRange_0_255.0),
        })
    }
}

/// A film, its pictures and its sound decoded as they are asked for.
pub struct Film {
    reader: IMFSourceReader,
    lasts_ms: u32,
    turns: u8,
    shape: Shape,
    tone: Option<Tone>,
}

impl Film {
    pub fn open(path: &Path) -> Result<Self, Trouble> {
        let reader = reader(path)?;
        // SAFETY: plain questions about a type that is held until they are answered.
        let (coding, turns) = unsafe {
            let kind = reader.GetNativeMediaType(PICTURES, 0).map_err(|_| Trouble::Nothing)?;
            // How far the picture was turned against the clock: as much is turned back.
            let turned = kind.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);
            (kind.GetGUID(&MF_MT_SUBTYPE)?, (turned / 90 % 4) as u8)
        };
        let format = [MFVideoFormat_NV12, MFVideoFormat_P010]
            .iter()
            .any(|format| decoded(&reader, PICTURES, &MFMediaType_Video, format).is_ok());
        if !format {
            return Err(if is_hevc(&coding) { Trouble::NoHevc } else { Trouble::Failed });
        }
        let tone = open_sound(&reader);
        // SAFETY: as above.
        let ticks = unsafe { reader.GetPresentationAttribute(WHOLE, &MF_PD_DURATION) }
            .ok()
            .and_then(|length| u64::try_from(&length).ok())
            .unwrap_or(0);
        let lasts_ms = u32::try_from(ticks / 10_000).unwrap_or(0);
        Ok(Self { shape: shape(&reader, turns)?, reader, lasts_ms, turns, tone })
    }
}

impl Source for Film {
    /// A picture as it was decoded, and its shape: it is drawn only if it is shown.
    type Picture = (IMFSample, Shape);

    fn lasts_ms(&self) -> u32 {
        self.lasts_ms
    }

    fn has_sound(&self) -> bool {
        self.tone.is_some()
    }

    fn without_sound(&mut self) {
        self.tone = None;
        // Left selected, what is not asked for would pile up in the reader.
        // SAFETY: a plain call.
        let _ = unsafe { self.reader.SetStreamSelection(SOUND, false) };
    }

    fn picture(&mut self) -> Result<Option<Shown<Self::Picture>>, ()> {
        let Some(read) = next(&self.reader, PICTURES)? else { return Ok(None) };
        if read.changed {
            self.shape = shape(&self.reader, self.turns).map_err(|_| ())?;
        }
        // SAFETY: a plain question.
        let lasts = unsafe { read.sample.GetSampleDuration() }.map_or(0.0, |ticks| ticks as f64 / TICKS);
        let lasts = if lasts > 0.0 { lasts } else { A_PICTURE };
        Ok(Some(Shown { at: read.at, lasts, what: (read.sample, self.shape.clone()) }))
    }

    fn sound(&mut self) -> Result<Option<Heard>, ()> {
        match &mut self.tone {
            Some(tone) => next_sound(&self.reader, tone),
            None => Ok(None),
        }
    }

    fn go(&mut self, to: f64) -> Result<(), ()> {
        let to = PROPVARIANT::from((to.max(0.0) * TICKS) as i64);
        // SAFETY: both outlive the call. No name for the format of time is the usual one.
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &to) }.map_err(|_| ())
    }

    fn draw(&mut self, (sample, shape): &Self::Picture, room: [u32; 2], into: &mut Vec<u8>) -> Option<(usize, usize)> {
        let size = shape.fitted(room);
        bytes(sample, |data| draw(data, shape, size, into)).ok()?.then_some(size)
    }
}

/// The sound of a file, from its beginning to its end.
pub struct Tape {
    reader: IMFSourceReader,
    tone: Tone,
}

impl Tape {
    pub fn open(path: &Path) -> Result<Self, Trouble> {
        let reader = reader(path)?;
        let tone = open_sound(&reader).ok_or(Trouble::Nothing)?;
        Ok(Self { reader, tone })
    }
}

impl Iterator for Tape {
    type Item = Result<Heard, ()>;

    fn next(&mut self) -> Option<Self::Item> {
        next_sound(&self.reader, &mut self.tone).transpose()
    }
}
