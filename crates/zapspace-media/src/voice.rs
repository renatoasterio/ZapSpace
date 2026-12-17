//! Voice notes: the kind of audio that shows its waveform and plays from a tap.
//!
//! WhatsApp wants Opus in an Ogg file for these. The system's `afconvert` encodes
//! Opus but only into its own container (CAF), so the packets are taken out of that
//! and laid into Ogg pages here: no codec of ours, only bookkeeping.
//!
//! The waveform (64 loudness levels) and the length come from a second, tiny decode
//! of the same recording to plain samples.

use std::fs;
use std::io::Write;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::time::Duration;

use zapspace_model::{MediaInfo, MessageKind, OutgoingMedia};

use crate::error::MediaError;
use crate::outbox::{self, Fresh};
#[cfg(target_os = "macos")]
use crate::tools;
use crate::tools::Cancel;

/// The longest voice note: a quarter of an hour.
pub const MAX_MS: u32 = 15 * 60 * 1000;
/// The shortest: anything under this is a slip of the finger.
pub const MIN_MS: u32 = 300;
/// How many loudness levels travel with a voice note.
pub const LEVELS: usize = 64;
pub const MIME: &str = "audio/ogg; codecs=opus";

/// Speech needs little: this is about 4 KiB a second.
#[cfg(target_os = "macos")]
const BITRATE: &str = "32000";
#[cfg(not(target_os = "macos"))]
const BITRATE: i32 = 32_000;
/// The rate of the samples the waveform is measured on.
#[cfg(target_os = "macos")]
const MEASURE_RATE: &str = "LEI16@8000";
#[cfg(target_os = "macos")]
const CONVERSION_LIMIT: Duration = Duration::from_secs(5 * 60);
/// The biggest WAV that can still be shorter than [`MIN_MS`]: 300 ms of 48 kHz stereo
/// in 32-bit samples is 113 KiB.
const SLIP_BYTES_MOST: u64 = 128 * 1024;

/// Makes a voice note of a recording (a WAV from the microphone, or any audio the
/// system reads) and puts it in `outbox`. The recording itself is left alone.
pub fn prepare(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(MediaError::Unsupported("only files can be sent, not folders"));
    }
    if meta.len() == 0 {
        return Err(MediaError::Empty);
    }
    // A slip of the finger is a tiny WAV from the microphone: refused before anything is
    // converted. A WAV short enough to be one is small, so reading it whole costs nothing.
    if meta.len() <= SLIP_BYTES_MOST
        && let Some((rate, samples)) = wav::samples(&fs::read(source)?)
        && (samples.len() as u64 * 1000 / u64::from(rate.max(1))) < u64::from(MIN_MS)
    {
        return Err(MediaError::Unsupported("the recording is too short"));
    }
    convert(source, outbox, cancel)
}

/// Encodes the recording here, with libopus: Windows and Linux have no `afconvert`. A WAV (what the
/// microphone records) is encoded; an Ogg Opus file already is a voice note, and is only
/// read, for its length and waveform.
#[cfg(not(target_os = "macos"))]
fn convert(source: &Path, outbox: &Path, _cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let file = fs::read(source)?;
    let (samples, ogg) = if is_ogg(&file) {
        let samples = crate::codec::decode(&file).ok_or(MediaError::Unsupported("the voice note could not be read"))?;
        (samples, file)
    } else {
        let (rate, samples) =
            wav::samples(&file).ok_or(MediaError::Unsupported("off the Mac only WAV recordings become voice notes"))?;
        let samples = crate::codec::resample(rate, &samples);
        let ogg = crate::codec::encode(&samples, crate::codec::Purpose::Speech, BITRATE)
            .ok_or(MediaError::Unsupported("the recording could not be encoded"))?;
        (samples, ogg)
    };
    let duration_ms = crate::codec::duration_ms(&samples);
    if duration_ms < MIN_MS {
        return Err(MediaError::Unsupported("the recording is too short"));
    }
    if duration_ms > MAX_MS {
        return Err(MediaError::Unsupported("a voice note is at most 15 minutes long"));
    }
    let (fresh, mut file) = Fresh::create(outbox, ".ogg")?;
    file.write_all(&ogg)?;
    file.flush()?;
    let info = MediaInfo {
        mime: MIME.into(),
        size: ogg.len() as u64,
        duration_ms,
        waveform: Some(levels(&samples, LEVELS)),
        ..MediaInfo::default()
    };
    Ok(OutgoingMedia { kind: MessageKind::Voice, caption: None, info, path: fresh.keep(), once: false })
}

/// Has the system's `afconvert` encode the recording to Opus, and measure it.
#[cfg(target_os = "macos")]
fn convert(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let work = outbox::scratch(outbox)?;
    let caf_path = work.path().join("voice.caf");
    let wav_path = work.path().join("levels.wav");
    let convert = |format: &str, data: &str, extra: &[&str], to: &Path| {
        let mut args: Vec<&std::ffi::OsStr> = vec!["-f".as_ref(), format.as_ref(), "-d".as_ref(), data.as_ref()];
        args.extend(extra.iter().map(std::ffi::OsStr::new));
        args.extend(["-c".as_ref(), "1".as_ref(), source.as_os_str(), to.as_os_str()]);
        tools::run("afconvert", &args, CONVERSION_LIMIT, cancel)
    };
    convert("caff", "opus@48000", &["-b", BITRATE], &caf_path)?;
    convert("WAVE", MEASURE_RATE, &[], &wav_path)?;

    let unreadable = || MediaError::Unsupported("the recording could not be read back");
    let wav = fs::read(&wav_path)?;
    let (rate, samples) = wav::samples(&wav).ok_or_else(unreadable)?;
    let duration_ms = (samples.len() as u64 * 1000 / u64::from(rate.max(1))).min(u64::from(u32::MAX)) as u32;
    if duration_ms < MIN_MS {
        return Err(MediaError::Unsupported("the recording is too short"));
    }
    if duration_ms > MAX_MS {
        return Err(MediaError::Unsupported("a voice note is at most 15 minutes long"));
    }

    let caf = fs::read(&caf_path)?;
    let opus = caf::read(&caf).ok_or_else(unreadable)?;
    let ogg = ogg::write(&opus, fastrand::u32(..));

    let (fresh, mut file) = Fresh::create(outbox, ".ogg")?;
    file.write_all(&ogg)?;
    file.flush()?;
    let info = MediaInfo {
        mime: MIME.into(),
        size: ogg.len() as u64,
        duration_ms,
        waveform: Some(levels(&samples, LEVELS)),
        ..MediaInfo::default()
    };
    Ok(OutgoingMedia { kind: MessageKind::Voice, caption: None, info, path: fresh.keep(), once: false })
}

/// Makes a voice note of what the microphone recorded: `samples` of one channel, `rate` of
/// them a second. The sound only reaches the disk inside the outbox, and only for the
/// conversion.
pub fn prepare_recording(
    rate: u32,
    samples: &[i16],
    outbox: &Path,
    cancel: &Cancel,
) -> Result<OutgoingMedia, MediaError> {
    if samples.is_empty() || rate == 0 {
        return Err(MediaError::Empty);
    }
    let work = outbox::scratch(outbox)?;
    let source = work.path().join("recording.wav");
    outbox::private_options().open(&source)?.write_all(&wav::write(rate, samples))?;
    prepare(&source, outbox, cancel)
}

/// The loudness of a recording in `count` steps from 0 to 100: the loudest moment
/// of each stretch, on a scale where the loudest stretch of all reaches the top (so
/// a quiet recording still shows its shape), but silence stays flat.
pub fn levels(samples: &[i16], count: usize) -> Vec<u8> {
    if samples.is_empty() || count == 0 {
        return vec![0; count];
    }
    let peaks: Vec<u32> = (0..count)
        .map(|index| {
            let from = index * samples.len() / count;
            let to = ((index + 1) * samples.len() / count).max(from + 1).min(samples.len());
            samples[from.min(samples.len() - 1)..to]
                .iter()
                .map(|sample| u32::from(sample.unsigned_abs()))
                .max()
                .unwrap_or(0)
        })
        .collect();
    // Below this the "loudest" is the hiss of the room: do not blow it up.
    const FLOOR: u32 = 1200;
    let top = peaks.iter().copied().max().unwrap_or(0).max(FLOOR);
    peaks.into_iter().map(|peak| (peak * 100 / top).min(100) as u8).collect()
}

/// The samples of a plain 16-bit WAV, mixed down to one channel.
pub mod wav {
    /// `(samples per second, samples)`; `None` for anything that is not 16-bit PCM.
    pub fn samples(file: &[u8]) -> Option<(u32, Vec<i16>)> {
        if file.len() < 12 || &file[..4] != b"RIFF" || &file[8..12] != b"WAVE" {
            return None;
        }
        let mut at = 12;
        let mut format: Option<(u16, u32)> = None;
        while at + 8 <= file.len() {
            let name = &file[at..at + 4];
            let size = u32::from_le_bytes(file[at + 4..at + 8].try_into().ok()?) as usize;
            let body_from = at + 8;
            // A recording cut short says more than it has: take what is there.
            let body = &file[body_from..body_from.checked_add(size)?.min(file.len())];
            match name {
                b"fmt " => {
                    if body.len() < 16 {
                        return None;
                    }
                    let coding = u16::from_le_bytes([body[0], body[1]]);
                    let channels = u16::from_le_bytes([body[2], body[3]]);
                    let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
                    let bits = u16::from_le_bytes([body[14], body[15]]);
                    // The extensible form says what it holds further on: plain samples are 1 there too.
                    let plain = coding == 1 || (coding == 0xfffe && body.get(24..26) == Some(&[1, 0][..]));
                    if !plain || bits != 16 || channels == 0 || rate == 0 {
                        return None;
                    }
                    format = Some((channels, rate));
                }
                b"data" => {
                    let (channels, rate) = format?;
                    let channels = usize::from(channels);
                    let samples = body
                        .chunks_exact(2 * channels)
                        .map(|frame| {
                            let sum: i32 =
                                frame.as_chunks::<2>().0.iter().map(|pair| i32::from(i16::from_le_bytes(*pair))).sum();
                            (sum / channels as i32) as i16
                        })
                        .collect();
                    return Some((rate, samples));
                }
                _ => {}
            }
            at = body_from.checked_add(size)?.checked_add(size & 1)?;
        }
        None
    }

    /// A 16-bit WAV of one channel: what the microphone's recording is kept as.
    pub fn write(rate: u32, samples: &[i16]) -> Vec<u8> {
        let bytes = (samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + samples.len() * 2);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + bytes).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&bytes.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }
}

/// Rewraps a voice note as it travels on WhatsApp (Opus in an Ogg file) into the file the system
/// plays (the same Opus, in Apple's Core Audio Format). Nothing is decoded: the packets are
/// moved from one wrapping to the other. `None` when `ogg` is not such a sound.
///
/// A phone puts several frames in a packet (six of 20 ms is usual, and fewer in the last
/// one), and the system's decoder takes one frame a packet. So every packet is taken apart
/// into its frames, each sent on as a packet of its own.
pub fn playable(ogg: &[u8]) -> Option<Vec<u8>> {
    let stream = ogg::read(ogg)?;
    let mut singles: Vec<Vec<u8>> = Vec::with_capacity(stream.packets.len());
    for packet in &stream.packets {
        singles.extend(frames(packet)?);
    }
    let per_packet = singles.first().and_then(|packet| packet_samples(packet))?;
    // One length for every frame, which is what a voice encoder writes and what the file can say.
    if singles.iter().any(|packet| packet_samples(packet) != Some(per_packet)) {
        return None;
    }
    let total = singles.len() as u64 * u64::from(per_packet);
    let valid = stream.end.min(total).checked_sub(u64::from(stream.pre_skip))?;
    let opus = Opus {
        channels: stream.channels,
        pre_skip: stream.pre_skip,
        valid,
        per_packet,
        packets: singles.iter().map(Vec::as_slice).collect(),
    };
    Some(caf::write(&opus))
}

/// The frames of an Opus packet, each as a packet that holds only it (RFC 6716, section 3.2).
/// `None` for a packet that is not well formed.
fn frames(packet: &[u8]) -> Option<Vec<Vec<u8>>> {
    /// A frame length: one byte up to 251, or two (the second counting fours).
    fn length(bytes: &[u8]) -> Option<(usize, usize)> {
        let first = usize::from(*bytes.first()?);
        if first < 252 {
            return Some((first, 1));
        }
        Some((first + 4 * usize::from(*bytes.get(1)?), 2))
    }
    let (&toc, rest) = packet.split_first()?;
    let alone = toc & 0xfc;
    let single = |frame: &[u8]| {
        let mut out = Vec::with_capacity(frame.len() + 1);
        out.push(alone);
        out.extend_from_slice(frame);
        out
    };
    match toc & 3 {
        0 => Some(vec![packet.to_vec()]),
        1 => {
            if rest.len() % 2 != 0 {
                return None;
            }
            let (one, two) = rest.split_at(rest.len() / 2);
            Some(vec![single(one), single(two)])
        }
        2 => {
            let (first, used) = length(rest)?;
            let body = rest.get(used..)?;
            if first > body.len() {
                return None;
            }
            let (one, two) = body.split_at(first);
            Some(vec![single(one), single(two)])
        }
        _ => {
            let (&count_byte, mut body) = rest.split_first()?;
            let count = usize::from(count_byte & 0x3f);
            if count == 0 {
                return None;
            }
            if count_byte & 0x40 != 0 {
                // Padding at the end: its length is written here, 255 meaning "254 and go on".
                let mut padding = 0usize;
                loop {
                    let (&byte, after) = body.split_first()?;
                    body = after;
                    if byte == 255 {
                        padding += 254;
                    } else {
                        padding += usize::from(byte);
                        break;
                    }
                }
                body = body.get(..body.len().checked_sub(padding)?)?;
            }
            let mut lengths = Vec::with_capacity(count);
            if count_byte & 0x80 != 0 {
                // Each frame says its length, but for the last, which takes what is left.
                for _ in 1..count {
                    let (size, used) = length(body)?;
                    body = body.get(used..)?;
                    lengths.push(size);
                }
                let told: usize = lengths.iter().sum();
                lengths.push(body.len().checked_sub(told)?);
            } else {
                if body.len() % count != 0 {
                    return None;
                }
                lengths.resize(count, body.len() / count);
            }
            let mut out = Vec::with_capacity(count);
            for size in lengths {
                let (frame, after) = body.split_at_checked(size)?;
                out.push(single(frame));
                body = after;
            }
            Some(out)
        }
    }
}

/// Whether `file` starts as an Ogg file does.
pub fn is_ogg(file: &[u8]) -> bool {
    file.starts_with(b"OggS")
}

/// How many samples (at 48 kHz) an Opus packet holds, from its first bytes (RFC 6716, section 3.1).
fn packet_samples(packet: &[u8]) -> Option<u32> {
    let toc = *packet.first()?;
    let config = toc >> 3;
    // In 2.5 ms units, which are 120 samples.
    let frame = match config {
        0..=11 => [4, 8, 16, 24][usize::from(config % 4)],
        12..=15 => [4, 8][usize::from(config % 2)],
        _ => [1, 2, 4, 8][usize::from(config % 4)],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u32::from(*packet.get(1)? & 0x3f),
    };
    (frames > 0).then_some(frame * 120 * frames)
}

/// What an Opus stream is made of, whatever file it came in.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Opus<'a> {
    pub channels: u8,
    /// Samples (at 48 kHz) the decoder throws away at the start.
    pub pre_skip: u16,
    /// Samples (at 48 kHz) that are the recording itself.
    pub valid: u64,
    /// Samples (at 48 kHz) each packet holds.
    pub per_packet: u32,
    pub packets: Vec<&'a [u8]>,
}

/// Reading Opus out of Apple's Core Audio Format, as `afconvert` writes it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "afconvert is the Mac's; tested everywhere"))]
mod caf {
    use super::Opus;

    fn be32(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }

    fn be64(bytes: &[u8], at: usize) -> Option<i64> {
        Some(i64::from_be_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
    }

    pub fn read(file: &[u8]) -> Option<Opus<'_>> {
        if file.get(..4)? != b"caff" {
            return None;
        }
        let (mut desc, mut pakt, mut data) = (None, None, None);
        let mut at = 8;
        while at + 12 <= file.len() {
            let name = &file[at..at + 4];
            let size = be64(file, at + 4)?;
            let from = at + 12;
            // A size of -1 means "to the end of the file" (only the data chunk may).
            let to = if size < 0 { file.len() } else { from.checked_add(usize::try_from(size).ok()?)?.min(file.len()) };
            let body = &file[from..to];
            match name {
                b"desc" => desc = Some(body),
                b"pakt" => pakt = Some(body),
                b"data" => data = Some(body),
                _ => {}
            }
            at = to;
        }
        let (desc, pakt, data) = (desc?, pakt?, data?);

        // desc: sample rate (f64), format id, flags, bytes per packet, frames per packet, channels, bits.
        if desc.get(8..12)? != b"opus" {
            return None;
        }
        let bytes_per_packet = be32(desc, 16)?;
        let per_packet = be32(desc, 20)?;
        let channels = u8::try_from(be32(desc, 24)?).ok().filter(|&count| count == 1 || count == 2)?;
        if per_packet == 0 {
            return None;
        }

        // pakt: packets, valid frames, priming, remainder, then one size per packet.
        let count = usize::try_from(be64(pakt, 0)?).ok()?;
        let valid = u64::try_from(be64(pakt, 8)?).ok()?;
        let pre_skip = u16::try_from(be32(pakt, 16)?).ok()?;
        let mut sizes = pakt.get(24..)?.iter();
        // data: an edit count, then the packets back to back.
        let mut rest = data.get(4..)?;
        let mut packets = Vec::with_capacity(count.min(1 << 20));
        for _ in 0..count {
            let size = if bytes_per_packet != 0 {
                bytes_per_packet as usize
            } else {
                // Seven bits a byte, the top bit meaning "more follows".
                let mut size = 0usize;
                loop {
                    let byte = *sizes.next()?;
                    size = size.checked_mul(128)? | usize::from(byte & 0x7f);
                    if byte & 0x80 == 0 {
                        break size;
                    }
                }
            };
            if size > rest.len() {
                return None;
            }
            let (packet, after) = rest.split_at(size);
            packets.push(packet);
            rest = after;
        }
        if packets.is_empty() {
            return None;
        }
        Some(Opus { channels, pre_skip, valid, per_packet, packets })
    }

    /// The same stream, written the way `afconvert` writes it, so that the system plays it.
    pub fn write(opus: &Opus<'_>) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, name: &[u8; 4], body: &[u8]) {
            out.extend_from_slice(name);
            out.extend_from_slice(&(body.len() as i64).to_be_bytes());
            out.extend_from_slice(body);
        }
        let channels = u32::from(opus.channels);
        let mut out = b"caff\x00\x01\x00\x00".to_vec();

        let mut desc = 48_000f64.to_be_bytes().to_vec();
        desc.extend_from_slice(b"opus");
        for field in [0, 0, opus.per_packet, channels, 0] {
            desc.extend_from_slice(&field.to_be_bytes());
        }
        chunk(&mut out, b"desc", &desc);

        // What the decoder is set up with: a version, the rate, the samples a packet holds,
        // a bit rate left for it to find out, and the channels.
        let mut cookie = Vec::new();
        for field in [0x800, 48_000, opus.per_packet, (-1000i32) as u32, channels, 0, 0] {
            cookie.extend_from_slice(&field.to_be_bytes());
        }
        chunk(&mut out, b"kuki", &cookie);

        // The layout of the channels: mono, or left and right.
        let layout: u32 = if opus.channels == 1 { (100 << 16) | 1 } else { (101 << 16) | 2 };
        let mut chan = layout.to_be_bytes().to_vec();
        chan.extend_from_slice(&[0; 8]);
        chunk(&mut out, b"chan", &chan);

        let total = opus.packets.len() as u64 * u64::from(opus.per_packet);
        let remainder = total.saturating_sub(u64::from(opus.pre_skip) + opus.valid);
        let mut pakt = (opus.packets.len() as i64).to_be_bytes().to_vec();
        pakt.extend_from_slice(&(opus.valid as i64).to_be_bytes());
        pakt.extend_from_slice(&i32::from(opus.pre_skip).to_be_bytes());
        pakt.extend_from_slice(&(remainder.min(i32::MAX as u64) as i32).to_be_bytes());
        for packet in &opus.packets {
            // Seven bits a byte, the most significant first, the top bit meaning "more follows".
            let size = packet.len();
            let mut shift = (usize::BITS - size.leading_zeros()).div_ceil(7).max(1) * 7;
            while shift > 0 {
                shift -= 7;
                let more = if shift > 0 { 0x80 } else { 0 };
                pakt.push(((size >> shift) & 0x7f) as u8 | more);
            }
        }
        chunk(&mut out, b"pakt", &pakt);

        let mut data = 1u32.to_be_bytes().to_vec();
        for packet in &opus.packets {
            data.extend_from_slice(packet);
        }
        chunk(&mut out, b"data", &data);
        out
    }
}

/// Writing an Opus stream as an Ogg file (RFC 3533 and RFC 7845).
pub(crate) mod ogg {
    use super::Opus;

    /// About a second of sound a page, as the reference encoder does.
    const PACKETS_PER_PAGE: usize = 50;
    const VENDOR: &[u8] = b"ZapSpace";

    pub fn write(opus: &Opus<'_>, serial: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut sequence = 0u32;

        let mut head = b"OpusHead".to_vec();
        head.push(1); // version
        head.push(opus.channels);
        head.extend_from_slice(&opus.pre_skip.to_le_bytes());
        head.extend_from_slice(&48_000u32.to_le_bytes()); // the rate of the original, for information
        head.extend_from_slice(&0i16.to_le_bytes()); // gain
        head.push(0); // one stream, mono or stereo
        page(&mut out, serial, &mut sequence, 0x02, 0, &[&head]);

        let mut tags = b"OpusTags".to_vec();
        tags.extend_from_slice(&(VENDOR.len() as u32).to_le_bytes());
        tags.extend_from_slice(VENDOR);
        tags.extend_from_slice(&0u32.to_le_bytes()); // no comments
        page(&mut out, serial, &mut sequence, 0, 0, &[&tags]);

        // The last page says where the recording really ends, which is how the padding of
        // the final packet is cut off.
        let end = u64::from(opus.pre_skip) + opus.valid;
        let mut written = 0u64;
        let groups: Vec<&[&[u8]]> = paginate(&opus.packets);
        for (index, group) in groups.iter().enumerate() {
            written += group.len() as u64 * u64::from(opus.per_packet);
            let last = index + 1 == groups.len();
            let position = if last { end.min(written) } else { written };
            page(&mut out, serial, &mut sequence, if last { 0x04 } else { 0 }, position, group);
        }
        out
    }

    /// Whole packets on every page: at most `PACKETS_PER_PAGE`, and never more than the 255
    /// lacing values a page has room for.
    fn paginate<'a, 'b>(packets: &'b [&'a [u8]]) -> Vec<&'b [&'a [u8]]> {
        let mut groups = Vec::new();
        let mut from = 0;
        while from < packets.len() {
            let mut to = from;
            let mut segments = 0;
            while to < packets.len() && to - from < PACKETS_PER_PAGE {
                let needed = packets[to].len() / 255 + 1;
                if segments + needed > 255 {
                    break;
                }
                segments += needed;
                to += 1;
            }
            // A packet too long for any page cannot come out of a voice encoder; if it ever
            // does, it goes alone and is cut by `page`.
            let to = to.max(from + 1);
            groups.push(&packets[from..to]);
            from = to;
        }
        groups
    }

    fn page(out: &mut Vec<u8>, serial: u32, sequence: &mut u32, flags: u8, position: u64, packets: &[&[u8]]) {
        let mut lacing = Vec::new();
        let mut body = Vec::new();
        for packet in packets {
            let packet = &packet[..packet.len().min(254 * 255)];
            lacing.extend(std::iter::repeat_n(255u8, packet.len() / 255));
            lacing.push((packet.len() % 255) as u8);
            body.extend_from_slice(packet);
        }
        lacing.truncate(255);

        let start = out.len();
        out.extend_from_slice(b"OggS");
        out.push(0); // version
        out.push(flags);
        out.extend_from_slice(&position.to_le_bytes());
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&sequence.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // the checksum, once the page is whole
        out.push(lacing.len() as u8);
        out.extend_from_slice(&lacing);
        out.extend_from_slice(&body);
        let sum = checksum(&out[start..]);
        out[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
        *sequence += 1;
    }

    /// An Opus stream as it came out of an Ogg file.
    pub struct Stream {
        pub channels: u8,
        pub pre_skip: u16,
        /// Where the sound ends, in samples from the start of the stream (the pre-skip included).
        pub end: u64,
        pub packets: Vec<Vec<u8>>,
    }

    /// Reads the first stream of an Ogg file, if it is Opus. Checksums are not verified: what
    /// was downloaded was already checked against the hash its sender declared.
    pub fn read(file: &[u8]) -> Option<Stream> {
        let mut packets: Vec<Vec<u8>> = Vec::new();
        let mut current: Vec<u8> = Vec::new();
        let mut serial = None;
        let mut end = 0u64;
        let mut at = 0;
        while let Some(header) = file.get(at..at + 27) {
            if &header[..4] != b"OggS" {
                break;
            }
            let position = u64::from_le_bytes(header[6..14].try_into().ok()?);
            let stream = u32::from_le_bytes(header[14..18].try_into().ok()?);
            let segments = usize::from(header[26]);
            let lacing = file.get(at + 27..at + 27 + segments)?;
            let mut body = at + 27 + segments;
            let length: usize = lacing.iter().map(|&value| usize::from(value)).sum();
            let next = body.checked_add(length)?;
            if next > file.len() {
                break; // a file cut short: what came whole is played
            }
            if *serial.get_or_insert(stream) == stream {
                for &value in lacing {
                    let piece = usize::from(value);
                    current.extend_from_slice(&file[body..body + piece]);
                    body += piece;
                    if value < 255 {
                        packets.push(std::mem::take(&mut current));
                    }
                }
                // A position of all ones means no packet ends on the page.
                if position != u64::MAX {
                    end = position;
                }
            }
            at = next;
        }
        let head = packets.first()?;
        if head.len() < 19 || &head[..8] != b"OpusHead" {
            return None;
        }
        let channels = Some(head[9]).filter(|&count| count == 1 || count == 2)?;
        let pre_skip = u16::from_le_bytes([head[10], head[11]]);
        // The second packet is the comments.
        let sound: Vec<Vec<u8>> = packets.into_iter().skip(2).filter(|packet| !packet.is_empty()).collect();
        if sound.is_empty() {
            return None;
        }
        Some(Stream { channels, pre_skip, end, packets: sound })
    }

    /// Ogg's own CRC-32: polynomial 0x04c11db7, nothing reflected, starting from zero.
    pub fn checksum(bytes: &[u8]) -> u32 {
        let mut sum = 0u32;
        for &byte in bytes {
            sum ^= u32::from(byte) << 24;
            for _ in 0..8 {
                sum = if sum & 0x8000_0000 != 0 { (sum << 1) ^ 0x04c1_1db7 } else { sum << 1 };
            }
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_is_taken_apart_into_one_frame_a_packet() {
        // Hybrid full band, 20 ms (configuration 13): the first bytes of what a phone sends.
        let toc = 13 << 3;
        assert_eq!(frames(&[toc, 1, 2, 3]).unwrap(), vec![vec![toc, 1, 2, 3]]);
        // Two frames of the same size.
        assert_eq!(frames(&[toc | 1, 1, 2, 3, 4]).unwrap(), vec![vec![toc, 1, 2], vec![toc, 3, 4]]);
        assert_eq!(frames(&[toc | 1, 1, 2, 3]), None);
        // Two frames, the first one saying its size.
        assert_eq!(frames(&[toc | 2, 1, 9, 8, 7]).unwrap(), vec![vec![toc, 9], vec![toc, 8, 7]]);
        assert_eq!(frames(&[toc | 2, 5, 9]), None);
        // Three frames of the same size, with two bytes of padding after them.
        let padded = [toc | 3, 0x40 | 3, 2, 1, 1, 2, 2, 3, 3, 0, 0];
        assert_eq!(frames(&padded).unwrap(), vec![vec![toc, 1, 1], vec![toc, 2, 2], vec![toc, 3, 3]]);
        // Three frames of sizes 1, 0 and what is left: a silent frame is a packet with nothing in it.
        let varied = [toc | 3, 0x80 | 3, 1, 0, 7, 5, 5];
        assert_eq!(frames(&varied).unwrap(), vec![vec![toc, 7], vec![toc], vec![toc, 5, 5]]);
        // A long frame says its size in two bytes: 252 + 4 x 1 = 256.
        let mut long = vec![toc | 2, 252, 1];
        long.extend(std::iter::repeat_n(6, 256));
        long.push(4);
        let taken = frames(&long).unwrap();
        assert_eq!((taken[0].len(), &taken[1]), (257, &vec![toc, 4]));
        // What is cut short is refused, not guessed.
        assert_eq!(frames(&[toc | 3]), None);
        assert_eq!(frames(&[toc | 3, 0]), None);
        assert_eq!(frames(&[toc | 3, 0x80 | 2, 9, 1]), None);
        assert_eq!(frames(&[]), None);
    }

    #[test]
    fn a_voice_note_with_several_frames_a_packet_becomes_one_frame_a_packet() {
        // Two packets as a phone writes them: six frames of 20 ms, then two for the end.
        let toc = 13 << 3;
        let mut six = vec![toc | 3, 6];
        six.extend((0..6u8).flat_map(|frame| [frame, frame]));
        let two = vec![toc | 1, 7, 7, 8, 8];
        let stream =
            Opus { channels: 1, pre_skip: 312, valid: 8 * 960 - 312, per_packet: 5760, packets: vec![&six, &two] };
        // The Ogg writer counts 5760 samples for each; what matters here is where it ends.
        let ogg = ogg::write(&stream, 7);
        let wrapped = playable(&ogg).unwrap();
        let read = caf::read(&wrapped).unwrap();
        assert_eq!((read.per_packet, read.packets.len()), (960, 8));
        assert_eq!(read.packets[0], &[toc, 0, 0][..]);
        assert_eq!(read.packets[7], &[toc, 8, 8][..]);
        assert_eq!(u64::from(read.pre_skip) + read.valid, 8 * 960);
    }

    /// The pages of an Ogg file: `(flags, position, sequence, packets)`, checking every checksum.
    fn pages(file: &[u8]) -> Vec<(u8, u64, u32, Vec<Vec<u8>>)> {
        let mut pages = Vec::new();
        let mut at = 0;
        while at < file.len() {
            assert_eq!(&file[at..at + 4], b"OggS");
            let flags = file[at + 5];
            let position = u64::from_le_bytes(file[at + 6..at + 14].try_into().unwrap());
            let sequence = u32::from_le_bytes(file[at + 18..at + 22].try_into().unwrap());
            let stored = u32::from_le_bytes(file[at + 22..at + 26].try_into().unwrap());
            let segments = usize::from(file[at + 26]);
            let lacing = &file[at + 27..at + 27 + segments];
            let body_len: usize = lacing.iter().map(|&value| usize::from(value)).sum();
            let end = at + 27 + segments + body_len;
            let mut whole = file[at..end].to_vec();
            whole[22..26].fill(0);
            assert_eq!(ogg::checksum(&whole), stored, "page {sequence}");

            let mut body = &file[at + 27 + segments..end];
            let (mut packets, mut current) = (Vec::new(), Vec::new());
            for &value in lacing {
                let (piece, rest) = body.split_at(usize::from(value));
                current.extend_from_slice(piece);
                body = rest;
                if value < 255 {
                    packets.push(std::mem::take(&mut current));
                }
            }
            assert!(current.is_empty(), "every packet ends on its page");
            pages.push((flags, position, sequence, packets));
            at = end;
        }
        pages
    }

    #[test]
    fn the_checksum_is_the_one_every_ogg_reader_expects() {
        // CRC-32/MPEG-2 without the initial ones: the standard check values.
        assert_eq!(ogg::checksum(b""), 0);
        assert_eq!(ogg::checksum(b"123456789"), 0x89a1_897f);
    }

    #[test]
    fn packets_are_laid_into_pages_and_the_last_one_tells_where_the_sound_ends() {
        let long = vec![7u8; 600];
        let short = vec![9u8; 255];
        let mut packets: Vec<&[u8]> = vec![&long, &short];
        let filler = [1u8; 40];
        packets.extend(std::iter::repeat_n(&filler[..], 118));
        let opus = Opus { channels: 1, pre_skip: 312, valid: 114_000, per_packet: 960, packets };
        let file = ogg::write(&opus, 0xfeed);
        let pages = pages(&file);

        assert_eq!(pages[0].0, 0x02, "the first page opens the stream");
        assert_eq!(&pages[0].3[0][..8], b"OpusHead");
        assert_eq!(pages[0].3[0][9], 1, "one channel");
        assert_eq!(u16::from_le_bytes([pages[0].3[0][10], pages[0].3[0][11]]), 312);
        assert_eq!(&pages[1].3[0][..8], b"OpusTags");
        assert_eq!(pages.iter().map(|page| page.2).collect::<Vec<_>>(), (0..pages.len() as u32).collect::<Vec<_>>());

        let audio: Vec<&Vec<u8>> = pages[2..].iter().flat_map(|page| &page.3).collect();
        assert_eq!(audio.len(), 120);
        assert_eq!(audio[0], &long, "a packet longer than 255 bytes comes back whole");
        assert_eq!(audio[1], &short, "and so does one of exactly 255");
        assert_eq!(pages[2].1, 50 * 960);
        assert_eq!(pages[3].1, 100 * 960);
        let last = pages.last().unwrap();
        assert_eq!(last.0, 0x04, "the last page closes the stream");
        assert_eq!(last.1, 312 + 114_000, "and cuts the padding of the last packet off");
    }

    #[test]
    fn loudness_keeps_the_shape_of_the_recording() {
        let mut samples = vec![0i16; 4000];
        samples[1000..2000].fill(8000);
        samples[2000..3000].fill(-16000);
        assert_eq!(levels(&samples, 4), [0, 50, 100, 0]);
        assert_eq!(levels(&samples, 64).len(), 64);
        assert_eq!(levels(&[], 3), [0, 0, 0]);
        assert_eq!(levels(&[5, -7, 3], 8).len(), 8, "more levels than samples");
        assert!(levels(&[300; 4000], 4).iter().all(|&level| level <= 25), "the hiss of a quiet room stays low");
    }

    #[test]
    fn a_wav_is_written_and_read_back_and_a_cut_one_gives_what_it_has() {
        let samples: Vec<i16> = (0..500).map(|i| (i * 13 % 2000 - 1000) as i16).collect();
        let file = wav::write(16_000, &samples);
        assert_eq!(wav::samples(&file), Some((16_000, samples.clone())));
        let cut = &file[..file.len() - 101];
        assert_eq!(wav::samples(cut).unwrap().1, samples[..449]);
        assert_eq!(wav::samples(b"RIFF....WAVE"), None);
        assert_eq!(wav::samples(b"not a wav at all"), None);
    }

    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    fn tone(seconds: u32) -> Vec<u8> {
        let rate = 16_000u32;
        let samples: Vec<i16> = (0..rate * seconds)
            .map(|i| {
                let wave = (f64::from(i) * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin();
                // Loud in the first half, soft in the second.
                (wave * if i < rate * seconds / 2 { 12_000.0 } else { 3_000.0 }) as i16
            })
            .collect();
        wav::write(rate, &samples)
    }

    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    #[test]
    fn a_recording_becomes_an_ogg_voice_note_with_its_length_and_waveform() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let source = dir.path().join("gravacao.wav");
        fs::write(&source, tone(3)).unwrap();

        let media = prepare(&source, outbox.path(), &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Voice);
        assert_eq!(media.info.mime, MIME);
        assert!((2950..=3050).contains(&media.info.duration_ms), "{:?}", media.info);
        let waveform = media.info.waveform.clone().unwrap();
        assert_eq!(waveform.len(), LEVELS);
        assert!(waveform[5] > 80 && waveform[60] < 40, "{waveform:?}");
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 1, "the scratch folder is gone");

        let file = fs::read(&media.path).unwrap();
        assert_eq!(media.info.size, file.len() as u64);
        assert!(file.len() < 20_000, "speech weighs little: {} bytes", file.len());
        let pages = pages(&file);
        let head = &pages[0].3[0];
        assert_eq!(&head[..8], b"OpusHead");
        let pre_skip = u64::from(u16::from_le_bytes([head[10], head[11]]));
        let last = pages.last().unwrap();
        assert_eq!(last.0 & 0x04, 0x04);
        assert_eq!(last.1 - pre_skip, 3 * 48_000, "three seconds, to the sample");
        let packets: usize = pages[2..].iter().map(|page| page.3.len()).sum();
        assert!((150..=153).contains(&packets), "{packets} packets of 20 ms");
        // libopus reads it back whole, whichever encoder made it: a note made on the Mac
        // plays on Windows and Linux, and the other way round.
        let back = crate::codec::decode(&file).expect("libopus decodes it");
        assert_eq!(back.len(), 3 * 48_000);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_voice_note_is_rewrapped_into_what_the_system_plays_without_losing_a_sample() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let source = dir.path().join("gravacao.wav");
        fs::write(&source, tone(3)).unwrap();
        let media = prepare(&source, outbox.path(), &Cancel::new()).unwrap();
        let note = fs::read(&media.path).unwrap();
        assert!(is_ogg(&note));

        let wrapped = playable(&note).unwrap();
        let stream = ogg::read(&note).unwrap();
        let opus = caf::read(&wrapped).unwrap();
        assert_eq!(opus.valid, 3 * 48_000);
        assert_eq!(opus.per_packet, 960);
        assert_eq!(opus.pre_skip, stream.pre_skip);
        assert_eq!(opus.packets, stream.packets.iter().map(Vec::as_slice).collect::<Vec<_>>());

        // The system's own decoder takes it, and finds three seconds of sound in it.
        let caf = dir.path().join("nota.caf");
        let decoded = dir.path().join("nota.wav");
        fs::write(&caf, &wrapped).unwrap();
        let status = std::process::Command::new("afconvert")
            .args(["-f", "WAVE", "-d", "LEI16@16000"])
            .arg(&caf)
            .arg(&decoded)
            .status()
            .unwrap();
        assert!(status.success());
        let (rate, samples) = wav::samples(&fs::read(&decoded).unwrap()).unwrap();
        assert_eq!(rate, 16_000);
        assert!((47_000..=49_000).contains(&samples.len()), "{} samples", samples.len());
        assert!(samples.iter().any(|sample| sample.unsigned_abs() > 2_000), "it is not silence");

        assert!(playable(b"OggS and then nothing of the kind").is_none());
        assert!(playable(&wrapped).is_none(), "only an Ogg file is rewrapped");
    }

    #[test]
    fn the_length_of_a_packet_is_read_from_its_first_bytes() {
        assert_eq!(packet_samples(&[0x78]), Some(960), "20 ms of voice, one frame");
        assert_eq!(packet_samples(&[0x48 | 3, 3]), Some(2_880), "three frames of 20 ms");
        assert_eq!(packet_samples(&[0xf8 | 1]), Some(1_920), "two frames of 20 ms of music");
        assert_eq!(packet_samples(&[0x80]), Some(120));
        assert_eq!(packet_samples(&[]), None);
        assert_eq!(packet_samples(&[3]), None, "it says more frames follow and stops");
    }

    #[test]
    fn a_slip_of_the_finger_and_what_is_not_audio_are_refused_and_leave_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let blip = dir.path().join("blip.wav");
        fs::write(&blip, wav::write(16_000, &[900; 1600])).unwrap();
        assert!(matches!(prepare(&blip, outbox.path(), &Cancel::new()), Err(MediaError::Unsupported(_))));
        let text = dir.path().join("falso.wav");
        fs::write(&text, b"not audio").unwrap();
        assert!(prepare(&text, outbox.path(), &Cancel::new()).is_err());
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn what_the_microphone_recorded_becomes_a_voice_note_and_leaves_no_recording_behind() {
        let outbox = tempfile::tempdir().unwrap();
        let samples: Vec<i16> = (0..32_000).map(|i| ((f64::from(i) * 0.2).sin() * 9000.0) as i16).collect();
        let media = prepare_recording(16_000, &samples, outbox.path(), &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Voice);
        assert!((1950..=2050).contains(&media.info.duration_ms));
        let left: Vec<_> = fs::read_dir(outbox.path()).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(left, std::slice::from_ref(&media.path));
        assert!(matches!(prepare_recording(16_000, &[], outbox.path(), &Cancel::new()), Err(MediaError::Empty)));
    }
}
