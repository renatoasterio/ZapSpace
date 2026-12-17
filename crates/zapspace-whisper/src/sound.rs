//! Reading a sound file as the recognizer wants it: one channel, 16 kHz, between -1 and 1.

use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// What the recognizer listens at.
pub const RATE: u32 = 16_000;

/// The longest sound that is read: three hours. Past it the rest is left out, so that a
/// file that says it never ends does not fill the memory.
const LONGEST: usize = 3 * 60 * 60 * RATE as usize;

/// Under this, at its loudest, a sound is silence: about -54 dB of full scale.
const QUIET: f32 = 0.002;

/// The stretches a sound is cut into to see how its loudness goes: a twentieth of a second.
const STRETCH: usize = RATE as usize / 20;

/// A sound shorter than this many stretches (a second and a half) is not judged by how its
/// loudness goes: one "é" held from end to end is as even as a hum.
const FEWEST: usize = 30;

/// A sound whose loudness stays within this many decibels is not somebody speaking. Hiss,
/// hum and tones stay within 4; people talking, with other voices and noise behind them,
/// went over 8 in every recording measured (see docs/MIDIA.md).
const EVEN: f32 = 4.0;

/// Reads the sound at `path`. `None` when it is not a sound this program reads, or holds
/// nothing.
pub fn read(path: &Path) -> Option<Vec<f32>> {
    let (rate, sound) = decode(path)?;
    let sound = resample(rate, &sound);
    (!sound.is_empty()).then_some(sound)
}

/// Whether there is nothing to hear in `sound`: the recognizer makes words up for silence.
pub fn is_silent(sound: &[f32]) -> bool {
    sound.iter().all(|sample| sample.abs() < QUIET)
}

/// Whether `sound` is as loud from end to end, as a hiss, a hum or a tone is and a voice
/// never is: speech comes in syllables and pauses. The loudest and the quietest twentieth
/// of the stretches are left out, so that one knock does not make a hum into speech.
pub fn is_steady(sound: &[f32]) -> bool {
    let mut loudness: Vec<f32> = sound
        .as_chunks::<STRETCH>()
        .0
        .iter()
        .map(|stretch| {
            let power = stretch.iter().map(|sample| sample * sample).sum::<f32>() / STRETCH as f32;
            10.0 * (power + 1e-12).log10()
        })
        .collect();
    if loudness.len() < FEWEST {
        return false;
    }
    loudness.sort_by(f32::total_cmp);
    let at = |part: f32| loudness[((loudness.len() - 1) as f32 * part) as usize];
    at(0.95) - at(0.10) < EVEN
}

/// Decodes the first track of sound in the file to one channel, at the rate it was recorded.
fn decode(path: &Path) -> Option<(u32, Vec<f32>)> {
    let stream = MediaSourceStream::new(Box::new(File::open(path).ok()?), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .ok()?;
    let mut format = probed.format;
    let track = format.tracks().iter().find(|track| track.codec_params.codec != CODEC_TYPE_NULL)?;
    let id = track.id;
    let mut rate = track.codec_params.sample_rate;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).ok()?;

    let mut sound: Vec<f32> = Vec::new();
    let mut buffer: Option<SampleBuffer<f32>> = None;
    // A file that ends, or one that is cut short, ends the reading: what was read is kept.
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // One packet that does not decode is skipped.
            Err(Error::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        rate = Some(spec.rate);
        let room = decoded.capacity();
        if buffer.as_ref().is_none_or(|buffer| buffer.capacity() < room * channels) {
            buffer = Some(SampleBuffer::new(room as u64, spec));
        }
        let buffer = buffer.as_mut()?;
        buffer.copy_interleaved_ref(decoded);
        sound.extend(buffer.samples().chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32));
        // Counted at the file's own rate, which is never under the recognizer's by much.
        if sound.len() > LONGEST * 3 {
            break;
        }
    }
    Some((rate.filter(|rate| *rate > 0)?, sound))
}

/// Brings `sound`, recorded at `rate`, to the recognizer's rate. Going down, each sample is
/// the mean of the stretch it stands for, which keeps what is above the new rate from
/// folding into the speech; going up, the line between its two neighbours.
fn resample(rate: u32, sound: &[f32]) -> Vec<f32> {
    if rate == RATE || sound.is_empty() {
        return sound[..sound.len().min(LONGEST)].to_vec();
    }
    let step = f64::from(rate) / f64::from(RATE);
    let count = ((sound.len() as f64 / step).floor() as usize).min(LONGEST);
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let from = index as f64 * step;
        if step > 1.0 {
            let first = from.floor() as usize;
            let last = (((index + 1) as f64 * step).ceil() as usize).min(sound.len()).max(first + 1);
            let stretch = &sound[first..last];
            out.push(stretch.iter().sum::<f32>() / stretch.len() as f32);
        } else {
            let first = from.floor() as usize;
            let next = (first + 1).min(sound.len() - 1);
            let along = (from - first as f64) as f32;
            out.push(sound[first] * (1.0 - along) + sound[next] * along);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV of one channel of 16-bit samples.
    fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data = samples.len() as u32 * 2;
        let mut file = Vec::new();
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(36 + data).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt ");
        file.extend_from_slice(&16u32.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&channels.to_le_bytes());
        file.extend_from_slice(&rate.to_le_bytes());
        file.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        file.extend_from_slice(&(channels * 2).to_le_bytes());
        file.extend_from_slice(&16u16.to_le_bytes());
        file.extend_from_slice(b"data");
        file.extend_from_slice(&data.to_le_bytes());
        for sample in samples {
            file.extend_from_slice(&sample.to_le_bytes());
        }
        file
    }

    fn kept(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("zapspace-whisper-sound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn tone(rate: u32, seconds: f32) -> Vec<i16> {
        let count = (rate as f32 * seconds) as usize;
        (0..count).map(|n| ((n as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12_000.0) as i16).collect()
    }

    #[test]
    fn a_wav_is_read_at_the_recognizers_rate_whatever_its_own() {
        // A second at the recognizer's own rate comes as it is.
        let same = read(&kept("same.wav", &wav(RATE, 1, &tone(RATE, 1.0)))).unwrap();
        assert_eq!(same.len(), RATE as usize);
        assert!(same.iter().any(|sample| sample.abs() > 0.3), "it is heard");
        assert!(same.iter().all(|sample| sample.abs() <= 1.0));

        // A second at 48 kHz, as a voice note is decoded, is a second still.
        let down = read(&kept("down.wav", &wav(48_000, 1, &tone(48_000, 1.0)))).unwrap();
        assert_eq!(down.len(), RATE as usize);
        assert!(down.iter().any(|sample| sample.abs() > 0.3));

        // And so is one at 8 kHz, as a telephone records.
        let up = read(&kept("up.wav", &wav(8_000, 1, &tone(8_000, 1.0)))).unwrap();
        assert_eq!(up.len(), RATE as usize);

        // Two channels are mixed into one: the same in both is the same in one.
        let both: Vec<i16> = tone(RATE, 1.0).into_iter().flat_map(|sample| [sample, sample]).collect();
        let mixed = read(&kept("two.wav", &wav(RATE, 2, &both))).unwrap();
        assert_eq!(mixed.len(), RATE as usize);
        assert!(mixed.iter().zip(&same).all(|(a, b)| (a - b).abs() < 0.001));
    }

    #[test]
    fn what_is_not_a_sound_is_not_read() {
        assert_eq!(read(&kept("words.wav", b"these are words, not a sound")), None);
        assert_eq!(read(&kept("empty.wav", &wav(RATE, 1, &[]))), None);
        assert_eq!(read(Path::new("/nowhere/at/all.wav")), None);
    }

    #[test]
    fn a_sound_as_loud_from_end_to_end_is_told_from_a_voice() {
        let seconds = |count: f32| (RATE as f32 * count) as usize;
        let hum: Vec<f32> =
            (0..seconds(3.0)).map(|n| (n as f32 * 60.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.1).collect();
        assert!(is_steady(&hum));
        // A hiss: no two samples alike, and as loud all along.
        let mut seed = 7_u32;
        let hiss: Vec<f32> = (0..seconds(3.0))
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 * 0.02 - 0.01
            })
            .collect();
        assert!(is_steady(&hiss));
        // One knock in it does not make it a voice.
        let mut knocked = hiss.clone();
        knocked[seconds(1.0)..seconds(1.05)].iter_mut().for_each(|sample| *sample *= 40.0);
        assert!(is_steady(&knocked));

        // Syllables: loud a fifth of a second, nearly quiet the next, over the same hiss.
        let voice: Vec<f32> = hiss
            .iter()
            .enumerate()
            .map(|(n, hiss)| if n / seconds(0.2) % 2 == 0 { hum[n] * 3.0 + hiss } else { *hiss })
            .collect();
        assert!(!is_steady(&voice));
        // Too short to tell: it is left to the recognizer.
        assert!(!is_steady(&hum[..seconds(1.0)]));
        assert!(!is_steady(&[]));
    }

    #[test]
    fn silence_is_told_from_a_sound() {
        assert!(is_silent(&[0.0; 800]));
        assert!(is_silent(&[0.001, -0.001, 0.0005]));
        assert!(!is_silent(&[0.0, 0.0, 0.05, 0.0]));
    }

    #[test]
    fn the_rate_goes_down_by_the_mean_and_up_by_the_line() {
        // Three to one: each sample is the mean of three.
        assert_eq!(resample(48_000, &[0.0, 0.3, 0.6, 1.0, 1.0, 1.0]), [0.3, 1.0]);
        // One to two: the line between neighbours.
        let up = resample(8_000, &[0.0, 1.0]);
        assert_eq!(up.len(), 4);
        assert!((up[1] - 0.5).abs() < 1e-6 && (up[2] - 1.0).abs() < 1e-6);
        assert!(resample(44_100, &[]).is_empty());
    }
}
