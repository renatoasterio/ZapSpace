//! Audio files: a song or a recording, sent as an audio file.
//!
//! Always converted to AAC in an `.m4a`, which every WhatsApp plays, at a size
//! that goes through quickly. (A *voice note*, the kind that shows a waveform
//! and plays from a tap on the microphone, is a different thing: see the docs.)

use std::fs;
use std::path::Path;
use std::time::Duration;

use zapspace_model::{MediaInfo, MessageKind, OutgoingMedia};

use crate::error::MediaError;
use crate::outbox::{self, Fresh};
use crate::tools::{self, Cancel};

/// The biggest audio sent as audio. Bigger ones can still go as a document.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

const BITRATE: &str = "96000";
const CONVERSION_LIMIT: Duration = Duration::from_secs(10 * 60);

pub fn prepare(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(MediaError::Unsupported("only files can be sent, not folders"));
    }
    if meta.len() == 0 {
        return Err(MediaError::Empty);
    }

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
    Ok(OutgoingMedia { kind: MessageKind::Audio, caption: None, info, path: fresh.keep() })
}

/// How long the audio plays, asked of the system's `afinfo`.
fn duration_ms(path: &Path, cancel: &Cancel) -> Result<u32, MediaError> {
    let report = tools::capture("afinfo", &[path.as_os_str()], Duration::from_secs(30), cancel)?;
    parse_duration_ms(&report).ok_or(MediaError::Unsupported("the length of the audio is unknown"))
}

fn parse_duration_ms(report: &str) -> Option<u32> {
    let line = report.lines().find_map(|line| line.trim().strip_prefix("estimated duration:"))?;
    let seconds: f64 = line.trim().trim_end_matches("sec").trim().parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| (seconds * 1000.0).round().min(f64::from(u32::MAX)) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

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
