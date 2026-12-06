//! Opus with libopus itself, for a system with no `afconvert` (Windows, Linux).
//!
//! It is the libopus that voice calls already build (through the `opus` crate, the
//! same version whatsapp-rust uses), so nothing new is compiled. On the Mac voice
//! notes keep going through the system's converter; this module is built there too,
//! so that its tests run on every machine.
//!
//! The stream is laid into Ogg pages, and read out of them, by [`crate::voice`]'s
//! own Ogg code: this module only turns samples into packets and back.

use opus::{Application, Bitrate, Channels, Decoder, Encoder};

use crate::voice::{Opus, ogg};

/// Opus always counts in samples at 48 kHz, whatever it was given.
pub const RATE: u32 = 48_000;
/// 20 ms at 48 kHz: what one packet holds.
const FRAME: usize = 960;
/// The most one packet can hold: 120 ms at 48 kHz.
const LONGEST_PACKET: usize = 5_760;

/// What kind of sound is encoded: speech (a voice note) or anything (an audio file).
#[derive(Clone, Copy, Debug)]
pub enum Purpose {
    Speech,
    Music,
}

/// One channel of `rate` samples a second, brought to 48 kHz by drawing a straight line
/// between neighbours. Enough for speech from a microphone, which is all it is given.
pub fn resample(rate: u32, samples: &[i16]) -> Vec<i16> {
    if rate == RATE || rate == 0 || samples.is_empty() {
        return samples.to_vec();
    }
    let count = (samples.len() as u64 * u64::from(RATE) / u64::from(rate)) as usize;
    let step = f64::from(rate) / f64::from(RATE);
    (0..count)
        .map(|index| {
            let position = index as f64 * step;
            let at = (position as usize).min(samples.len() - 1);
            let before = f64::from(samples[at]);
            let after = f64::from(*samples.get(at + 1).unwrap_or(&samples[at]));
            (before + (after - before) * (position - at as f64)).round() as i16
        })
        .collect()
}

/// Encodes one channel at 48 kHz into an Ogg Opus file. `None` if libopus refuses.
pub fn encode(samples: &[i16], purpose: Purpose, bitrate: i32) -> Option<Vec<u8>> {
    let application = match purpose {
        Purpose::Speech => Application::Voip,
        Purpose::Music => Application::Audio,
    };
    let mut encoder = Encoder::new(RATE, Channels::Mono, application).ok()?;
    encoder.set_bitrate(Bitrate::Bits(bitrate)).ok()?;
    // The encoder is this many samples late: a reader throws them away (the pre-skip),
    // and the end is pushed out with silence so that the last of the sound is heard.
    let pre_skip = u16::try_from(encoder.get_lookahead().ok()?).ok()?;
    let mut padded = samples.to_vec();
    padded.resize((samples.len() + usize::from(pre_skip)).div_ceil(FRAME).max(1) * FRAME, 0);

    let mut buffer = [0u8; 4_000];
    let mut packets: Vec<Vec<u8>> = Vec::with_capacity(padded.len() / FRAME);
    for frame in padded.as_chunks::<FRAME>().0 {
        let length = encoder.encode(frame, &mut buffer).ok()?;
        packets.push(buffer[..length].to_vec());
    }
    let opus = Opus {
        channels: 1,
        pre_skip,
        valid: samples.len() as u64,
        per_packet: FRAME as u32,
        packets: packets.iter().map(Vec::as_slice).collect(),
    };
    Some(ogg::write(&opus, fastrand::u32(..)))
}

/// Decodes an Ogg Opus file to one channel at 48 kHz (two channels are mixed). `None`
/// when it is not Opus in Ogg, or a packet does not decode.
pub fn decode(file: &[u8]) -> Option<Vec<i16>> {
    let stream = ogg::read(file)?;
    let count = usize::from(stream.channels);
    let channels = if count == 2 { Channels::Stereo } else { Channels::Mono };
    let mut decoder = Decoder::new(RATE, channels).ok()?;
    let mut buffer = vec![0i16; LONGEST_PACKET * count];
    let mut out: Vec<i16> = Vec::new();
    for packet in &stream.packets {
        let decoded = decoder.decode(packet, &mut buffer, false).ok()?;
        out.extend(buffer[..decoded * count].chunks_exact(count).map(|frame| {
            let sum: i32 = frame.iter().map(|&sample| i32::from(sample)).sum();
            (sum / count as i32) as i16
        }));
    }
    let skip = usize::from(stream.pre_skip).min(out.len());
    out.drain(..skip);
    // Where the last page says the sound ends; a file cut short keeps what it has.
    let length = usize::try_from(stream.end.saturating_sub(u64::from(stream.pre_skip))).unwrap_or(usize::MAX);
    if length > 0 && length < out.len() {
        out.truncate(length);
    }
    Some(out)
}

/// How long `samples` at 48 kHz play, in milliseconds.
pub fn duration_ms(samples: &[i16]) -> u32 {
    (samples.len() as u64 * 1000 / u64::from(RATE)).min(u64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, millis: u32) -> Vec<i16> {
        let count = (u64::from(rate) * u64::from(millis) / 1000) as usize;
        (0..count)
            .map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin() * 8000.0) as i16)
            .collect()
    }

    #[test]
    fn a_recording_is_brought_to_48_khz_without_losing_its_length() {
        let sixteen = tone(16_000, 1000);
        let up = resample(16_000, &sixteen);
        assert_eq!(up.len(), 48_000);
        assert_eq!(up[0], sixteen[0]);
        assert_eq!(up[3], sixteen[1], "every third sample is one of the originals");
        assert_eq!(resample(44_100, &tone(44_100, 500)).len(), 24_000);
        assert_eq!(resample(RATE, &[1, 2, 3]), [1, 2, 3]);
        assert!(resample(16_000, &[]).is_empty());
    }

    #[test]
    fn what_is_encoded_decodes_to_the_same_length_and_still_sounds() {
        let sound = tone(RATE, 1_250);
        let file = encode(&sound, Purpose::Speech, 32_000).expect("libopus encodes");
        assert_eq!(&file[..4], b"OggS");
        assert!(crate::voice::is_ogg(&file));
        assert!(file.len() < sound.len(), "compressed: {} bytes", file.len());

        let back = decode(&file).expect("and decodes its own file");
        assert_eq!(back.len(), sound.len(), "the pre-skip and the padding are taken away again");
        assert_eq!(duration_ms(&back), 1_250);
        let loudest = back.iter().map(|sample| sample.unsigned_abs()).max().unwrap();
        assert!((4_000..=12_000).contains(&loudest), "the tone is still there: {loudest}");
    }

    #[test]
    fn a_whole_song_goes_too_and_what_is_not_opus_is_refused() {
        let file = encode(&tone(RATE, 300), Purpose::Music, 64_000).unwrap();
        assert_eq!(decode(&file).unwrap().len(), 14_400);
        assert!(decode(b"OggS but not really").is_none());
        assert!(decode(b"").is_none());
    }
}
