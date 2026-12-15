//! The sound a message makes when it arrives, chosen for each number.
//!
//! The sounds are made here, a few short tones, so that they are the same on the Mac and on
//! Windows and need no file shipped with the program. Each is written once as a WAV in a
//! folder of this run and played as any other sound ([`crate::speaker`]): `afplay` on the
//! Mac, the speakers through `cpal` on Windows. Several messages at once ring once, and
//! never more than once a second.

use std::f32::consts::TAU;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::speaker::Playing;

/// The rate the sounds are made at.
const RATE: u32 = 44_100;
/// How loud a sound is at its peak, out of 1: an alert, not an alarm.
const PEAK: f32 = 0.45;
/// The least time between two sounds of arriving messages.
const APART: Duration = Duration::from_secs(1);

/// A sound a message can make.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Chime {
    /// A drop falling: short and soft. The usual one.
    #[default]
    Drop,
    /// Two rising notes.
    TwoNotes,
    /// A small bell that rings on.
    Bell,
    /// Three notes going up, bright.
    Crystal,
    /// A quick pop.
    Pop,
    /// A low, gentle note.
    Soft,
    /// No sound: the banner only.
    Silent,
}

impl Chime {
    pub const ALL: [Self; 7] =
        [Self::Drop, Self::TwoNotes, Self::Bell, Self::Crystal, Self::Pop, Self::Soft, Self::Silent];

    /// What the user reads.
    pub fn name(self) -> &'static str {
        match self {
            Self::Drop => "Gota",
            Self::TwoNotes => "Duas notas",
            Self::Bell => "Sino",
            Self::Crystal => "Cristal",
            Self::Pop => "Estalo",
            Self::Soft => "Suave",
            Self::Silent => "Nenhum",
        }
    }

    /// What is kept with the account; the usual sound is kept as nothing.
    pub fn word(self) -> Option<&'static str> {
        match self {
            Self::Drop => None,
            Self::TwoNotes => Some("duas-notas"),
            Self::Bell => Some("sino"),
            Self::Crystal => Some("cristal"),
            Self::Pop => Some("estalo"),
            Self::Soft => Some("suave"),
            Self::Silent => Some("nenhum"),
        }
    }

    /// The sound kept as `word`: the usual one for nothing, or for a word this program
    /// does not know (written by a newer one).
    pub fn from_word(word: Option<&str>) -> Self {
        Self::ALL.into_iter().find(|chime| chime.word().is_some() && chime.word() == word).unwrap_or_default()
    }

    /// The sound, one channel at [`RATE`]; empty for [`Chime::Silent`].
    pub fn samples(self) -> Vec<i16> {
        let notes: &[Note] = match self {
            Self::Drop => {
                &[Note { at: 0.0, from: 1_480.0, to: 740.0, glide: 0.07, length: 0.22, decay: 0.05, bright: 0.15 }]
            }
            Self::TwoNotes => &[
                Note { at: 0.0, from: 1_046.5, to: 1_046.5, glide: 0.0, length: 0.32, decay: 0.09, bright: 0.25 },
                Note { at: 0.13, from: 1_396.9, to: 1_396.9, glide: 0.0, length: 0.45, decay: 0.13, bright: 0.25 },
            ],
            Self::Bell => {
                &[Note { at: 0.0, from: 880.0, to: 880.0, glide: 0.0, length: 1.2, decay: 0.35, bright: 0.45 }]
            }
            Self::Crystal => &[
                Note { at: 0.0, from: 1_568.0, to: 1_568.0, glide: 0.0, length: 0.3, decay: 0.08, bright: 0.3 },
                Note { at: 0.08, from: 1_975.5, to: 1_975.5, glide: 0.0, length: 0.3, decay: 0.08, bright: 0.3 },
                Note { at: 0.16, from: 2_349.3, to: 2_349.3, glide: 0.0, length: 0.5, decay: 0.15, bright: 0.3 },
            ],
            Self::Pop => {
                &[Note { at: 0.0, from: 900.0, to: 320.0, glide: 0.03, length: 0.09, decay: 0.022, bright: 0.0 }]
            }
            Self::Soft => &[
                Note { at: 0.0, from: 523.3, to: 523.3, glide: 0.0, length: 0.6, decay: 0.2, bright: 0.1 },
                Note { at: 0.0, from: 784.0, to: 784.0, glide: 0.0, length: 0.6, decay: 0.18, bright: 0.0 },
            ],
            Self::Silent => &[],
        };
        let length = notes.iter().map(|note| note.at + note.length).fold(0.0, f32::max);
        let mut out = vec![0.0_f32; (length * RATE as f32) as usize];
        for note in notes {
            note.add_to(&mut out);
        }
        let loudest = out.iter().fold(0.0_f32, |most, sample| most.max(sample.abs()));
        let scale = if loudest > 0.0 { PEAK / loudest } else { 0.0 };
        out.iter().map(|sample| (sample * scale * f32::from(i16::MAX)) as i16).collect()
    }
}

/// The tone heard while a call placed here rings on the other side: the one the telephone
/// has in Brazil, a second of 425 Hz and four of silence, to be played over and over
/// ([`Playing::tone`]). Softer than an alert: it is heard for as long as nobody answers.
pub fn ringback() -> (u32, Vec<i16>) {
    const PITCH: f32 = 425.0;
    const LEVEL: f32 = 0.22;
    let sounding = RATE as usize;
    // A few milliseconds to rise and to fall, so that nothing clicks.
    let edge = 0.015 * RATE as f32;
    let mut out = vec![0_i16; 5 * RATE as usize];
    for (index, slot) in out.iter_mut().take(sounding).enumerate() {
        let rise = (index as f32 / edge).min(1.0);
        let fall = ((sounding - index) as f32 / edge).min(1.0);
        let wave = (TAU * PITCH * index as f32 / RATE as f32).sin();
        *slot = (wave * LEVEL * rise * fall * f32::from(i16::MAX)) as i16;
    }
    (RATE, out)
}

/// The ring of a call that arrives, as a telephone rings: two short bursts of a quick
/// trill between two notes, then quiet, five seconds in all, to be played over and over
/// ([`Playing::tone`]) until the call is answered, refused, silenced or over. As loud as
/// the sounds of messages: it is meant to be heard from across the room.
pub fn ringtone() -> (u32, Vec<i16>) {
    const NOTES: [f32; 2] = [1_318.5, 1_568.0];
    /// Each note of the trill lasts this long, in seconds.
    const STEP: f32 = 0.05;
    /// The two bursts: when each starts and how long it lasts, in seconds.
    const BURSTS: [(f32, f32); 2] = [(0.0, 0.8), (1.2, 0.8)];
    let mut out = vec![0.0_f32; 5 * RATE as usize];
    // A few milliseconds to rise and to fall, so that nothing clicks.
    let edge = 0.01 * RATE as f32;
    for (at, length) in BURSTS {
        let start = (at * RATE as f32) as usize;
        let count = (length * RATE as f32) as usize;
        let mut phase = 0.0_f32;
        for index in 0..count {
            let time = index as f32 / RATE as f32;
            let pitch = NOTES[(time / STEP) as usize % 2];
            phase = (phase + TAU * pitch / RATE as f32) % TAU;
            let rise = (index as f32 / edge).min(1.0);
            let fall = ((count - index) as f32 / edge).min(1.0);
            out[start + index] = (phase.sin() + 0.2 * (2.0 * phase).sin()) * rise * fall;
        }
    }
    let loudest = out.iter().fold(0.0_f32, |most, sample| most.max(sample.abs()));
    let scale = PEAK / loudest.max(f32::EPSILON);
    (RATE, out.iter().map(|sample| (sample * scale * f32::from(i16::MAX)) as i16).collect())
}

/// One tone of a sound: a pitch that may glide, struck and dying away.
struct Note {
    /// When it starts, in seconds.
    at: f32,
    /// Its pitch when struck, and where it glides to, in Hz.
    from: f32,
    to: f32,
    /// How long the glide takes, in seconds.
    glide: f32,
    /// How long it is heard, in seconds.
    length: f32,
    /// How fast it dies away: the time it takes to fall to about a third, in seconds.
    decay: f32,
    /// How much of the octave above is in it, 0 to 1.
    bright: f32,
}

impl Note {
    fn add_to(&self, out: &mut [f32]) {
        let start = (self.at * RATE as f32) as usize;
        let count = (self.length * RATE as f32) as usize;
        // A few milliseconds to rise and to fall, so that nothing clicks.
        let edge = 0.004 * RATE as f32;
        let mut phase = 0.0_f32;
        for index in 0..count {
            let Some(slot) = out.get_mut(start + index) else {
                break;
            };
            let time = index as f32 / RATE as f32;
            let along = if self.glide > 0.0 { (time / self.glide).min(1.0) } else { 1.0 };
            let pitch = self.from + (self.to - self.from) * along;
            phase = (phase + TAU * pitch / RATE as f32) % TAU;
            let rise = (index as f32 / edge).min(1.0);
            let fall = ((count - index) as f32 / edge).min(1.0);
            let level = (-time / self.decay).exp() * rise * fall;
            *slot += level * (phase.sin() + self.bright * (2.0 * phase).sin());
        }
    }
}

/// Plays the sounds of arriving messages, and the one being chosen.
#[derive(Default)]
pub struct Player {
    /// Makes no sound at all (the demo with a script at the controls, the tests).
    pub quiet: bool,
    /// The folder of this run the sounds are written to, once each.
    folder: Option<tempfile::TempDir>,
    playing: Option<Playing>,
    last: Option<Instant>,
}

impl Player {
    /// A message arrived: its number's sound plays, unless one played less than a second ago.
    pub fn ring(&mut self, chime: Chime) {
        let now = Instant::now();
        if self.last.is_some_and(|last| now.duration_since(last) < APART) {
            return;
        }
        if self.play(chime) {
            self.last = Some(now);
        }
    }

    /// Plays a sound now, to hear it while choosing. Whether it plays.
    pub fn play(&mut self, chime: Chime) -> bool {
        if self.quiet || chime == Chime::Silent {
            return false;
        }
        let Some(path) = self.file(chime) else {
            return false;
        };
        // A new sound cuts the one before it short.
        self.playing = Playing::start(&path, false);
        self.playing.is_some()
    }

    /// The sound's file, written the first time it is needed.
    fn file(&mut self, chime: Chime) -> Option<PathBuf> {
        if self.folder.is_none() {
            self.folder = tempfile::Builder::new().prefix("zapspace-sons").tempdir().ok();
        }
        let path = self.folder.as_ref()?.path().join(format!("{}.wav", chime.word().unwrap_or("gota")));
        if !path.is_file() {
            let bytes = zapspace_media::voice::wav::write(RATE, &chime.samples());
            if let Err(error) = std::fs::write(&path, bytes) {
                tracing::warn!(%error, "the sound of a message could not be written");
                return None;
            }
        }
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_short_never_cut_and_kept_by_its_own_word() {
        for chime in Chime::ALL {
            assert_eq!(Chime::from_word(chime.word()), chime, "{}", chime.name());
            let samples = chime.samples();
            if chime == Chime::Silent {
                assert!(samples.is_empty());
                continue;
            }
            let seconds = samples.len() as f32 / RATE as f32;
            assert!((0.05..=1.5).contains(&seconds), "{}: {seconds} s", chime.name());
            let loudest = samples.iter().map(|sample| sample.unsigned_abs()).max().unwrap();
            let top = (PEAK * f32::from(i16::MAX)) as u16;
            assert!(loudest <= top && loudest > top / 2, "{}: peak {loudest}", chime.name());
            // It starts and ends in silence: no click.
            assert!(samples[0].unsigned_abs() < 200 && samples[samples.len() - 1].unsigned_abs() < 200);
        }
        // What is written is a WAV the players read back as it was made.
        let bell = Chime::Bell.samples();
        let file = zapspace_media::voice::wav::write(RATE, &bell);
        assert_eq!(zapspace_media::voice::wav::samples(&file), Some((RATE, bell)));
        assert_eq!(Chime::from_word(None), Chime::Drop);
        assert_eq!(Chime::from_word(Some("de-uma-versão-nova")), Chime::Drop);
    }

    #[test]
    fn the_tone_of_a_call_sounds_for_a_second_in_five_and_never_clicks() {
        let (rate, tone) = ringback();
        assert_eq!((rate, tone.len()), (RATE, 5 * RATE as usize));
        let second = RATE as usize;
        let loudest = tone[..second].iter().map(|sample| sample.unsigned_abs()).max().unwrap();
        assert!((6_000..8_000).contains(&loudest), "{loudest}");
        assert!(tone[second..].iter().all(|&sample| sample == 0), "silence until it rings again");
        // It starts and ends in silence, where one round meets the next too.
        assert!(tone[0].unsigned_abs() < 200 && tone[second - 1].unsigned_abs() < 200);
    }

    #[test]
    fn the_ring_of_a_call_has_two_bursts_in_five_seconds_and_quiet_after() {
        let (rate, ring) = ringtone();
        assert_eq!(ring.len(), 5 * rate as usize);
        let loud = |from: f32, to: f32| {
            ring[(from * rate as f32) as usize..(to * rate as f32) as usize]
                .iter()
                .map(|sample| i32::from(*sample).abs())
                .max()
                .unwrap_or(0)
        };
        let most = (PEAK * f32::from(i16::MAX)) as i32;
        assert!(loud(0.1, 0.7) > most * 9 / 10, "the first burst");
        assert!(loud(0.85, 1.15) == 0, "a breath between the two");
        assert!(loud(1.3, 1.9) > most * 9 / 10, "the second burst");
        assert!(loud(2.05, 5.0) == 0, "quiet until it rings again");
        // It starts and ends at nothing, so that it never clicks when played over and over.
        assert!(ring[0].abs() < 50 && ring[ring.len() - 1] == 0);
    }

    #[test]
    fn a_quiet_player_plays_nothing() {
        let mut player = Player { quiet: true, ..Player::default() };
        assert!(!player.play(Chime::Bell));
        player.ring(Chime::Bell);
        assert!(player.last.is_none());
    }
}
