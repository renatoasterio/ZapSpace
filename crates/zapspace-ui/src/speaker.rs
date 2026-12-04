//! Playing a sound file: a voice note, an audio message, the recording being reviewed.
//!
//! On the Mac the system's `afplay` plays it, in a process of its own. Windows has no
//! such program: there the sound is decoded here (Opus with libopus, a WAV as it is) and
//! played on the default speakers through `cpal`, the library calls already use. What
//! this program does not decode (an MP3, an `.m4a`) is handed to the player Windows
//! has for it. Linux is played the same way, and hands what it does not decode to the
//! program the desktop opens it with.

use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::{Child, Command, Stdio};

/// A sound that is playing. Dropping it stops it.
pub struct Playing {
    inner: Inner,
}

enum Inner {
    #[cfg(target_os = "macos")]
    Process(Child),
    #[cfg(not(target_os = "macos"))]
    Device { _stream: cpal::Stream, over: std::sync::Arc<std::sync::atomic::AtomicBool> },
    /// Played by another program, or not at all (the quiet window of the tests): over at once
    /// for this one.
    #[cfg_attr(target_os = "macos", allow(dead_code, reason = "the Mac hands nothing over"))]
    Elsewhere,
}

impl Playing {
    /// Starts playing the file at `path`. `quiet` plays it without a sound (the window
    /// on show for tests). `None` when it cannot be played.
    #[cfg(target_os = "macos")]
    pub fn start(path: &Path, quiet: bool) -> Option<Self> {
        let mut command = Command::new("afplay");
        if quiet {
            command.args(["-v", "0"]);
        }
        let child = command.arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
        Some(Self { inner: Inner::Process(child) })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn start(path: &Path, quiet: bool) -> Option<Self> {
        let Some((rate, samples)) = decode(path) else {
            // Not a sound this program decodes: the system's player for it plays it.
            return device::open_elsewhere(path).then_some(Self { inner: Inner::Elsewhere });
        };
        if quiet {
            return Some(Self { inner: Inner::Elsewhere });
        }
        let (stream, over) = device::play(rate, samples)?;
        Some(Self { inner: Inner::Device { _stream: stream, over } })
    }

    /// Whether the sound has come to its end.
    pub fn is_over(&mut self) -> bool {
        match &mut self.inner {
            #[cfg(target_os = "macos")]
            Inner::Process(child) => !matches!(child.try_wait(), Ok(None)),
            #[cfg(not(target_os = "macos"))]
            Inner::Device { over, .. } => over.load(std::sync::atomic::Ordering::Relaxed),
            Inner::Elsewhere => true,
        }
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Inner::Process(child) = &mut self.inner {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Off the Mac the stream stops when it is dropped.
    }
}

/// The samples of a sound file this program decodes, one channel: a voice note or another
/// Ogg Opus file (at 48 kHz), or a 16-bit WAV (at its own rate). `None` for anything else.
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "the Mac's afplay decodes; tested everywhere"))]
pub fn decode(path: &Path) -> Option<(u32, Vec<i16>)> {
    let bytes = std::fs::read(path).ok()?;
    if zapspace_media::voice::is_ogg(&bytes) {
        return zapspace_media::codec::decode(&bytes).map(|samples| (zapspace_media::codec::RATE, samples));
    }
    zapspace_media::voice::wav::samples(&bytes)
}

#[cfg(not(target_os = "macos"))]
mod device {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};

    /// Plays `samples` (one channel, `rate` a second) on the default speakers. The flag turns
    /// true once the last of them has been handed to the device.
    pub fn play(rate: u32, samples: Vec<i16>) -> Option<(cpal::Stream, Arc<AtomicBool>)> {
        let device = cpal::default_host().default_output_device()?;
        let config = device.default_output_config().ok()?;
        let channels = usize::from(config.channels()).max(1);
        let step = f64::from(rate) / f64::from(config.sample_rate().0.max(1));
        let over = Arc::new(AtomicBool::new(false));
        let mut source = Source { samples, step, at: 0.0, over: over.clone() };
        let stream_config = config.config();
        let failed = |_| {};
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &stream_config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| source.fill(data, channels, |value| value),
                failed,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_output_stream(
                &stream_config,
                move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    source.fill(data, channels, |value| (value * 32_767.0) as i16);
                },
                failed,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_output_stream(
                &stream_config,
                move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                    source.fill(data, channels, |value| ((value + 1.0) * 32_767.5) as u16);
                },
                failed,
                None,
            ),
            _ => return None,
        }
        .ok()?;
        stream.play().ok()?;
        Some((stream, over))
    }

    /// The samples, stretched to the device's rate by drawing a line between neighbours.
    struct Source {
        samples: Vec<i16>,
        /// How far one sample of the device moves through `samples`.
        step: f64,
        at: f64,
        over: Arc<AtomicBool>,
    }

    impl Source {
        fn next(&mut self) -> f32 {
            let index = self.at as usize;
            let Some(&before) = self.samples.get(index) else {
                self.over.store(true, Ordering::Relaxed);
                return 0.0;
            };
            let after = self.samples.get(index + 1).copied().unwrap_or(before);
            let between = (self.at - index as f64) as f32;
            self.at += self.step;
            (f32::from(before) + (f32::from(after) - f32::from(before)) * between) / 32_768.0
        }

        /// The same sample on every channel of the device.
        fn fill<T: Copy>(&mut self, data: &mut [T], channels: usize, convert: impl Fn(f32) -> T) {
            for frame in data.chunks_mut(channels) {
                let value = convert(self.next());
                frame.fill(value);
            }
        }
    }

    /// Hands the file to the program Linux opens it with. A sound file carries nothing
    /// that runs, unlike a document, so it is opened, not only shown.
    #[cfg(target_os = "linux")]
    pub fn open_elsewhere(path: &Path) -> bool {
        crate::xdg::open_elsewhere(path)
    }

    /// Hands the file to the program Windows opens it with. A sound file carries nothing
    /// that runs, unlike a document, so it is opened, not only shown.
    #[cfg(windows)]
    pub fn open_elsewhere(path: &Path) -> bool {
        use std::os::windows::process::CommandExt as _;
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("\"{}\"", path.display()))
            .spawn()
            .map(|mut child| {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            })
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_notes_and_recordings_are_decoded_and_the_rest_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let samples: Vec<i16> = (0..24_000).map(|i| ((f64::from(i) * 0.05).sin() * 9000.0) as i16).collect();

        let wav = dir.path().join("gravacao.wav");
        std::fs::write(&wav, zapspace_media::voice::wav::write(16_000, &samples)).unwrap();
        assert_eq!(decode(&wav), Some((16_000, samples.clone())));

        let up = zapspace_media::codec::resample(16_000, &samples);
        let note = zapspace_media::codec::encode(&up, zapspace_media::codec::Purpose::Speech, 32_000).unwrap();
        let ogg = dir.path().join("nota.ogg");
        std::fs::write(&ogg, note).unwrap();
        let (rate, decoded) = decode(&ogg).unwrap();
        assert_eq!((rate, decoded.len()), (48_000, up.len()));

        let mp3 = dir.path().join("musica.mp3");
        std::fs::write(&mp3, [0xff, 0xfb, 0x90, 0x64, 0, 0]).unwrap();
        assert_eq!(decode(&mp3), None);
        assert_eq!(decode(&dir.path().join("sumiu.ogg")), None);
    }
}
