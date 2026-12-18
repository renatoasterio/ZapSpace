//! Audio files: a song or a recording, sent as an audio file.
//!
//! Always converted to AAC in an `.m4a`, which every WhatsApp plays, at a size
//! that goes through quickly. (A *voice note*, the kind that shows a waveform
//! and plays from a tap on the microphone, is a different thing: see the docs.)

use std::fs;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::time::Duration;

use zapspace_model::{MediaInfo, MessageKind, OutgoingMedia};

use crate::error::MediaError;
use crate::outbox::{self, Fresh};
#[cfg(target_os = "macos")]
use crate::tools;
use crate::tools::Cancel;

/// The biggest audio sent as audio. Bigger ones can still go as a document.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[cfg(target_os = "macos")]
const BITRATE: &str = "96000";
#[cfg(target_os = "macos")]
const CONVERSION_LIMIT: Duration = Duration::from_secs(10 * 60);

pub fn prepare(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(MediaError::Unsupported("only files can be sent, not folders"));
    }
    if meta.len() == 0 {
        return Err(MediaError::Empty);
    }
    convert(source, outbox, cancel)
}

/// Windows and Linux have no converter of the system to ask: what every WhatsApp already plays (MP3, AAC in an `.m4a`,
/// Opus in an `.ogg`) goes as it is, and a WAV is encoded to Opus here. Anything else
/// can still go as a document.
#[cfg(not(target_os = "macos"))]
fn convert(source: &Path, outbox: &Path, _cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let ending = source.extension().and_then(|ending| ending.to_str()).map(str::to_ascii_lowercase);
    let head = read_head(source)?;
    let (mime, bytes, duration_ms): (&str, Option<Vec<u8>>, u32) = if crate::voice::is_ogg(&head) {
        let whole = fs::read(source)?;
        let samples = crate::codec::decode(&whole).ok_or(MediaError::Unsupported("the audio could not be read"))?;
        ("audio/ogg; codecs=opus", None, crate::codec::duration_ms(&samples))
    } else if head.starts_with(b"RIFF") {
        let (rate, samples) = crate::voice::wav::samples(&fs::read(source)?)
            .ok_or(MediaError::Unsupported("only plain 16-bit WAV can be converted off the Mac"))?;
        let samples = crate::codec::resample(rate, &samples);
        let ogg = crate::codec::encode(&samples, crate::codec::Purpose::Music, 64_000)
            .ok_or(MediaError::Unsupported("the audio could not be encoded"))?;
        ("audio/ogg; codecs=opus", Some(ogg), crate::codec::duration_ms(&samples))
    } else {
        match ending.as_deref() {
            Some("mp3") => ("audio/mpeg", None, mp3_duration_ms(source).unwrap_or(0)),
            Some("m4a" | "mp4" | "aac") => ("audio/mp4", None, crate::mp4::duration_ms(source).unwrap_or(0)),
            _ => return Err(MediaError::Unsupported("off the Mac this kind of audio can only go as a document")),
        }
    };
    let extension = if mime == "audio/mpeg" {
        ".mp3"
    } else if mime == "audio/mp4" {
        ".m4a"
    } else {
        ".ogg"
    };
    let fresh = Fresh::name(outbox, extension)?;
    match &bytes {
        Some(bytes) => {
            use std::io::Write as _;
            outbox::private_options().open(fresh.path())?.write_all(bytes)?;
        }
        None => {
            fs::copy(source, fresh.path())?;
            outbox::make_private(fresh.path())?;
        }
    }
    let size = fs::metadata(fresh.path())?.len();
    if size > MAX_BYTES {
        return Err(MediaError::TooBig { size, limit: MAX_BYTES });
    }
    let info = MediaInfo { mime: mime.into(), size, duration_ms, ..MediaInfo::default() };
    Ok(OutgoingMedia { kind: MessageKind::Audio, caption: None, info, path: fresh.keep(), once: false })
}

/// The first bytes of a file, enough to tell what it is.
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "Windows and Linux only; tested everywhere"))]
fn read_head(path: &Path) -> Result<Vec<u8>, MediaError> {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(64);
    fs::File::open(path)?.take(64).read_to_end(&mut head)?;
    Ok(head)
}

/// How long an MP3 plays, from the size of the file and the bitrate of its first frame.
/// Right for the usual constant bitrate, near enough for a variable one.
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "Windows and Linux only; tested everywhere"))]
fn mp3_duration_ms(path: &Path) -> Option<u32> {
    use std::io::Read as _;
    let mut start = Vec::with_capacity(16 * 1024);
    fs::File::open(path).ok()?.take(16 * 1024).read_to_end(&mut start).ok()?;
    let size = fs::metadata(path).ok()?.len();
    mp3_duration_from(&start, size)
}

fn mp3_duration_from(start: &[u8], size: u64) -> Option<u32> {
    // An ID3v2 tag comes first, its length in four bytes of seven bits each.
    let skip = if start.starts_with(b"ID3") && start.len() >= 10 {
        10 + start[6..10].iter().fold(0usize, |length, &byte| (length << 7) | usize::from(byte & 0x7f))
    } else {
        0
    };
    // Bitrates (kbit/s) of MPEG-1 and of MPEG-2/2.5, layer III.
    const MPEG1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const MPEG2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let frames = start.get(skip..)?;
    let at = frames.windows(4).position(|bytes| bytes[0] == 0xff && bytes[1] & 0xe6 == 0xe2)?;
    let header = &frames[at..at + 4];
    let version_one = header[1] & 0x18 == 0x18;
    let index = usize::from(header[2] >> 4);
    let kbits = if version_one { MPEG1.get(index)? } else { MPEG2.get(index)? };
    if *kbits == 0 {
        return None;
    }
    let audio = size.checked_sub((skip + at) as u64)?;
    u32::try_from(audio * 8 / u64::from(*kbits)).ok()
}

/// Has the system's `afconvert` make an AAC `.m4a` of it, and measures it.
#[cfg(target_os = "macos")]
fn convert(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let fresh = Fresh::name(outbox, ".m4a")?;
    tools::run(
        "afconvert",
        &[
            "-f".as_ref(),
            "m4af".as_ref(),
            "-d".as_ref(),
            "aac".as_ref(),
            "-b".as_ref(),
            BITRATE.as_ref(),
            source.as_os_str(),
            fresh.path().as_os_str(),
        ],
        CONVERSION_LIMIT,
        cancel,
    )?;
    outbox::make_private(fresh.path())?;
    let size = fs::metadata(fresh.path())?.len();
    if size > MAX_BYTES {
        return Err(MediaError::TooBig { size, limit: MAX_BYTES });
    }
    let duration_ms = duration_ms(fresh.path(), cancel)?;

    let info = MediaInfo { mime: "audio/mp4".into(), size, duration_ms, ..MediaInfo::default() };
    Ok(OutgoingMedia { kind: MessageKind::Audio, caption: None, info, path: fresh.keep(), once: false })
}

/// How long the audio plays, asked of the system's `afinfo`.
#[cfg(target_os = "macos")]
fn duration_ms(path: &Path, cancel: &Cancel) -> Result<u32, MediaError> {
    let report = tools::capture("afinfo", &[path.as_os_str()], Duration::from_secs(30), cancel)?;
    parse_duration_ms(&report).ok_or(MediaError::Unsupported("the length of the audio is unknown"))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the Mac's `afinfo` report; tested everywhere"))]
fn parse_duration_ms(report: &str) -> Option<u32> {
    let line = report.lines().find_map(|line| line.trim().strip_prefix("estimated duration:"))?;
    let seconds: f64 = line.trim().trim_end_matches("sec").trim().parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| (seconds * 1000.0).round().min(f64::from(u32::MAX)) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn off_the_mac_a_wav_is_encoded_and_an_mp3_goes_as_it_is() {
        let (dir, outbox) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let wav = dir.path().join("musica.wav");
        let samples: Vec<i16> = (0..32_000).map(|i| ((f64::from(i) * 0.05).sin() * 9000.0) as i16).collect();
        fs::write(&wav, crate::voice::wav::write(16_000, &samples)).unwrap();
        let media = prepare(&wav, outbox.path(), &Cancel::new()).unwrap();
        assert_eq!((media.kind, media.info.mime.as_str()), (MessageKind::Audio, "audio/ogg; codecs=opus"));
        assert_eq!(media.info.duration_ms, 2000);
        assert!(crate::voice::is_ogg(&fs::read(&media.path).unwrap()));

        let mp3 = dir.path().join("musica.mp3");
        let mut bytes = vec![0xff, 0xfb, 0x90, 0x64];
        bytes.resize(16_000, 0);
        fs::write(&mp3, &bytes).unwrap();
        let media = prepare(&mp3, outbox.path(), &Cancel::new()).unwrap();
        assert_eq!((media.info.mime.as_str(), media.info.duration_ms), ("audio/mpeg", 1000));
        assert_eq!(fs::read(&media.path).unwrap(), bytes, "byte for byte");

        let flac = dir.path().join("musica.flac");
        fs::write(&flac, b"fLaC and more").unwrap();
        assert!(matches!(prepare(&flac, outbox.path(), &Cancel::new()), Err(MediaError::Unsupported(_))));
    }

    #[test]
    fn the_length_of_an_mp3_comes_from_its_size_and_first_frame() {
        // MPEG-1 layer III at 128 kbit/s (index 9), after a 100-byte ID3 tag.
        let mut start = b"ID3\x04\0\0\0\0\0\x5a".to_vec();
        start.resize(100, 0);
        start.extend_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
        // A minute at 128 kbit/s is 960 000 bytes of sound.
        assert_eq!(mp3_duration_from(&start, 100 + 960_000), Some(60_000));
        // MPEG-2 at 64 kbit/s (index 8): half a minute in 240 000 bytes.
        assert_eq!(mp3_duration_from(&[0xff, 0xf3, 0x80, 0x64], 240_000), Some(30_000));
        assert_eq!(mp3_duration_from(b"no frames in here at all", 1_000), None);
        assert_eq!(mp3_duration_from(&[0xff, 0xfb, 0x00, 0x64], 1_000), None, "a free bitrate says nothing");
    }

    #[test]
    fn the_length_is_read_from_the_system_report() {
        let report =
            "File:  x.m4a\nData format:   1 ch\nestimated duration: 3.250000 sec\nbit rate: 33189 bits per second\n";
        assert_eq!(parse_duration_ms(report), Some(3250));
        assert_eq!(parse_duration_ms("estimated duration: 0.0004 sec"), Some(0));
        assert_eq!(parse_duration_ms("estimated duration: nan sec"), None);
        assert_eq!(parse_duration_ms("nothing useful here"), None);
    }

    /// A mono 16-bit WAV with a tone, `seconds` long.
    #[cfg(target_os = "macos")]
    fn wav(seconds: u32) -> Vec<u8> {
        let rate = 44_100u32;
        let samples = rate * seconds;
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(samples * 2).to_le_bytes());
        for i in 0..samples {
            let wave = (f64::from(i) * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin();
            out.extend_from_slice(&((wave * 8000.0) as i16).to_le_bytes());
        }
        out
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_recording_becomes_an_m4a_with_its_length() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let source = dir.path().join("gravacao.wav");
        fs::write(&source, wav(3)).unwrap();

        let media = prepare(&source, outbox.path(), &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Audio);
        assert_eq!(media.info.mime, "audio/mp4");
        assert!((2950..=3100).contains(&media.info.duration_ms), "{:?}", media.info);
        assert_eq!(media.info.size, fs::metadata(&media.path).unwrap().len());
        assert!(media.info.size < 100_000, "it is compressed: {} bytes", media.info.size);
        assert_eq!(media.path.extension().unwrap(), "m4a");
        assert_eq!(media.path.parent(), Some(outbox.path()));
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 1, "the scratch folder is gone");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn what_is_not_audio_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let text = dir.path().join("falso.mp3");
        fs::write(&text, b"not audio").unwrap();
        assert!(prepare(&text, outbox.path(), &Cancel::new()).is_err());
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 0);
    }
}
