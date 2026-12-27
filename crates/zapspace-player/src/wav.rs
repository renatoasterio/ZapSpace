//! Writing the sound of a file down as a WAV of one channel and 16 bits.

use std::fs::File;
use std::io::{self, BufWriter, Seek as _, SeekFrom, Write as _};
use std::path::Path;

use crate::play::Heard;

/// The longest sound that is written: three hours at 48 kHz. Past it the rest is left out,
/// so that a file that says it never ends does not fill the disk.
const LONGEST: u32 = 3 * 60 * 60 * 48_000;

fn header(rate: u32, samples: u32) -> [u8; 44] {
    let bytes = samples * 2;
    let mut header = [0u8; 44];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&1u16.to_le_bytes());
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    header[32..34].copy_from_slice(&2u16.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..].copy_from_slice(&bytes.to_le_bytes());
    header
}

/// Writes all that `sound` gives at `to`. `Ok(false)` when it gave nothing. The caller takes
/// away what is left of one that failed.
pub fn write(sound: impl IntoIterator<Item = Result<Heard, ()>>, to: &Path) -> io::Result<bool> {
    let mut out = BufWriter::new(File::create(to)?);
    out.write_all(&[0; 44])?;
    let (mut rate, mut samples) = (0, 0u32);
    for heard in sound {
        let heard = heard.map_err(|()| io::Error::from(io::ErrorKind::InvalidData))?;
        if rate == 0 {
            rate = heard.rate;
        }
        for [left, right] in crate::deck::at_rate(heard.rate, rate, heard.frames) {
            let sample = ((left + right) / 2.0 * 32_767.0).clamp(-32_768.0, 32_767.0) as i16;
            out.write_all(&sample.to_le_bytes())?;
            samples += 1;
        }
        if samples >= LONGEST {
            break;
        }
    }
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&header(rate, samples))?;
    out.flush()?;
    Ok(samples > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_is_written_down_in_one_channel() {
        let to = std::env::temp_dir().join(format!("zapspace-player-{}.wav", std::process::id()));
        let heard = |frames| Ok(Heard { at: 0.0, rate: 8_000, frames });
        assert!(write([heard(vec![[1.0, 0.0], [2.0, 2.0]]), heard(vec![[-0.5, -0.5]])], &to).unwrap());
        let file = std::fs::read(&to).unwrap();
        assert_eq!(file.len(), 44 + 6);
        assert_eq!(&file[..44], &header(8_000, 3));
        let samples: Vec<i16> = file[44..].as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect();
        assert_eq!(samples, [16_383, 32_767, -16_383]);
        assert!(!write([], &to).unwrap());
        assert!(write([Err(())], &to).is_err());
        std::fs::remove_file(&to).unwrap();
    }
}
