//! The microphone, for voice notes.
//!
//! A recording is kept in memory, already mixed down to one channel and thinned to about
//! 16 thousand samples a second: plenty for speech, and a quarter of an hour of it weighs
//! under 30 MB. Nothing touches the disk until the user decides to send.
//!
//! The system asks the user for the microphone the first time; when the answer is no, the
//! stream still opens and brings silence, which is why a recording with no sound at all is
//! reported as such instead of being sent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::speaker::Playing;

/// The rate a recording is thinned towards.
const TARGET_RATE: u32 = 16_000;
/// How much sound one bar of the live meter stands for.
const METER_STEP: Duration = Duration::from_millis(60);
/// Under this a whole recording is taken for silence (a microphone that is not allowed).
const SILENCE: i16 = 24;

/// Why recording could not start.
#[derive(Debug, PartialEq, Eq)]
pub enum RecordError {
    NoMicrophone,
    /// The microphone speaks a format this build does not read.
    Unsupported,
    Failed,
}

impl RecordError {
    pub fn text(&self) -> &'static str {
        match self {
            Self::NoMicrophone => "Nenhum microfone foi encontrado neste computador.",
            Self::Unsupported => "Este microfone usa um formato de som que o ZapSpace não conhece.",
            Self::Failed => {
                "Não foi possível abrir o microfone. Veja se o ZapSpace tem permissão em Ajustes do Sistema, \
                 Privacidade e Segurança, Microfone."
            }
        }
    }
}

/// What was recorded.
pub struct Recording {
    pub rate: u32,
    pub samples: Vec<i16>,
}

impl Recording {
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.samples.len() as u64 * 1000 / u64::from(self.rate.max(1)))
    }

    /// Not a sound in it: the microphone is muted, or the system did not let us hear it.
    pub fn is_silent(&self) -> bool {
        self.samples.iter().all(|sample| sample.unsigned_abs() < SILENCE.unsigned_abs())
    }
}

/// A recording that was stopped and waits for the user to hear it, send it or throw it away.
///
/// To be heard it has to be a file for a moment: a WAV in the account's private outbox
/// folder, written when the user first asks to listen and removed when the review ends.
pub struct Review {
    recording: Recording,
    levels: Vec<u8>,
    file: Option<PathBuf>,
    playing: Option<(Playing, Instant)>,
    /// It was played and not heard: the speakers could not be opened.
    mute: bool,
    /// Play without sound (a script is at the controls).
    quiet: bool,
}

impl Review {
    pub fn new(recording: Recording, quiet: bool) -> Self {
        let levels = zapspace_media::voice::levels(&recording.samples, zapspace_media::voice::LEVELS);
        Self { recording, levels, file: None, playing: None, mute: false, quiet }
    }

    pub fn duration(&self) -> Duration {
        self.recording.duration()
    }

    /// The shape of the voice, 0 to 100.
    pub fn levels(&self) -> &[u8] {
        &self.levels
    }

    /// How far the playing is, from 0 to 1; `None` when nothing plays. Notices the end of the sound.
    pub fn progress(&mut self) -> Option<f32> {
        let (sound, started) = self.playing.as_mut()?;
        if sound.is_over() {
            self.mute = sound.was_mute();
            self.playing = None;
            return None;
        }
        let whole = self.recording.duration().as_secs_f32().max(0.001);
        Some((started.elapsed().as_secs_f32() / whole).min(1.0))
    }

    /// Whether the speakers could not be opened for it, said once.
    pub fn take_mute(&mut self) -> bool {
        std::mem::take(&mut self.mute)
    }

    /// Plays the recording, or stops it if it is playing. `folder` is where its file may be
    /// written. Returns false when it could not be played.
    pub fn toggle(&mut self, folder: Option<&Path>) -> bool {
        if self.playing.is_some() {
            self.stop();
            return true;
        }
        if self.file.is_none() {
            let Some(folder) = folder else {
                return false;
            };
            let path = folder.join(format!("review-{:016x}.wav", rand_tag()));
            let sound = zapspace_media::voice::wav::write(self.recording.rate, &self.recording.samples);
            let written = {
                use std::io::Write as _;
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt as _;
                    options.mode(0o600);
                }
                options.open(&path).and_then(|mut file| file.write_all(&sound))
            };
            if written.is_err() {
                let _ = std::fs::remove_file(&path);
                return false;
            }
            self.file = Some(path);
        }
        let Some(path) = &self.file else {
            return false;
        };
        match Playing::start(path, self.quiet) {
            Some(sound) => {
                self.playing = Some((sound, Instant::now()));
                true
            }
            None => false,
        }
    }

    fn stop(&mut self) {
        self.playing = None;
    }

    /// The recording, to be sent. The file it was heard from goes away.
    pub fn into_recording(mut self) -> Recording {
        Recording { rate: self.recording.rate, samples: std::mem::take(&mut self.recording.samples) }
    }
}

impl Drop for Review {
    fn drop(&mut self) {
        self.stop();
        if let Some(path) = self.file.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A name nobody else in the folder has.
fn rand_tag() -> u64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    hasher.finish()
}

/// The sound so far, shared with the thread the system calls with new samples.
struct Take {
    rate: u32,
    samples: Vec<i16>,
    /// The loudest moment of each `METER_STEP`, from 0 to 100.
    meter: Vec<u8>,
    meter_peak: u16,
    meter_filled: u32,
    /// No more than this many samples are kept.
    room: usize,
}

impl Take {
    fn new(rate: u32, longest: Duration) -> Self {
        let room = (u128::from(rate) * longest.as_millis() / 1000) as usize;
        Self { rate, samples: Vec::new(), meter: Vec::new(), meter_peak: 0, meter_filled: 0, room }
    }

    fn push(&mut self, sample: i16) {
        if self.samples.len() >= self.room {
            return;
        }
        self.samples.push(sample);
        self.meter_peak = self.meter_peak.max(sample.unsigned_abs());
        self.meter_filled += 1;
        if u128::from(self.meter_filled) * 1000 >= u128::from(self.rate) * METER_STEP.as_millis() {
            // A square root lifts quiet speech into view: the meter shows that something is heard.
            let level = (f32::from(self.meter_peak) / 32_768.0).sqrt() * 100.0;
            self.meter.push(level.min(100.0) as u8);
            self.meter_peak = 0;
            self.meter_filled = 0;
        }
    }

    fn is_full(&self) -> bool {
        self.samples.len() >= self.room
    }
}

/// Turns what the microphone gives (any number of channels, any rate) into the samples kept:
/// the channels are averaged, and every `factor` frames become one.
struct Mixer {
    channels: usize,
    factor: u32,
    sum: f32,
    held: u32,
}

impl Mixer {
    /// `(mixer, the rate of what it gives)`.
    fn new(channels: u16, rate: u32) -> (Self, u32) {
        let mut factor = (rate / TARGET_RATE).max(1);
        // Only a whole division keeps the pitch right.
        while factor > 1 && !rate.is_multiple_of(factor) {
            factor -= 1;
        }
        (Self { channels: usize::from(channels.max(1)), factor, sum: 0.0, held: 0 }, rate / factor)
    }

    /// `frames` are samples from -1 to 1, the channels one after the other.
    fn feed(&mut self, frames: impl Iterator<Item = f32>, take: &mut Take) {
        let mut frame = 0.0;
        for (index, sample) in frames.enumerate() {
            frame += sample;
            if (index + 1) % self.channels != 0 {
                continue;
            }
            self.sum += frame / self.channels as f32;
            frame = 0.0;
            self.held += 1;
            if self.held == self.factor {
                let value = (self.sum / self.factor as f32).clamp(-1.0, 1.0);
                take.push((value * 32_767.0) as i16);
                self.sum = 0.0;
                self.held = 0;
            }
        }
    }
}

fn lock(take: &Mutex<Take>) -> MutexGuard<'_, Take> {
    take.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Opens the default microphone, and has what it hears put in `take`. It can take long.
fn listen(take: &Arc<Mutex<Take>>, broken: &Arc<AtomicBool>, longest: Duration) -> Result<cpal::Stream, RecordError> {
    let device = cpal::default_host().default_input_device().ok_or(RecordError::NoMicrophone)?;
    let supported = device.default_input_config().map_err(|_| RecordError::Failed)?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let (mixer, rate) = Mixer::new(config.channels, config.sample_rate.0);
    // Now it is known how many samples a second there are.
    *lock(take) = Take::new(rate, longest);

    let on_error = {
        let broken = broken.clone();
        move |_error: cpal::StreamError| broken.store(true, Ordering::Relaxed)
    };
    let stream = match format {
        cpal::SampleFormat::F32 => {
            let (take, mut mixer) = (take.clone(), mixer);
            device.build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| mixer.feed(data.iter().copied(), &mut lock(&take)),
                on_error,
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let (take, mut mixer) = (take.clone(), mixer);
            device.build_input_stream(
                &config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    mixer.feed(data.iter().map(|&sample| f32::from(sample) / 32_768.0), &mut lock(&take));
                },
                on_error,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let (take, mut mixer) = (take.clone(), mixer);
            device.build_input_stream(
                &config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    mixer.feed(data.iter().map(|&sample| (f32::from(sample) - 32_768.0) / 32_768.0), &mut lock(&take));
                },
                on_error,
                None,
            )
        }
        _ => return Err(RecordError::Unsupported),
    }
    .map_err(|_| RecordError::Failed)?;
    stream.play().map_err(|_| RecordError::Failed)?;
    Ok(stream)
}

/// A recording in progress. Dropping it stops the microphone and forgets the sound.
///
/// The microphone belongs to a thread of its own, which opens and holds it: a system can
/// take long to hand it over, and the window must not wait for that.
pub struct Recorder {
    /// Gone, it tells the thread that holds the microphone to let go of it. `None` for the
    /// make-believe recorder of the scripted demo.
    end: Option<mpsc::Sender<()>>,
    take: Arc<Mutex<Take>>,
    broken: Arc<AtomicBool>,
    /// Why the microphone could not be opened, once that is known.
    refused: Arc<OnceLock<RecordError>>,
    started: Instant,
}

impl Recorder {
    /// Starts listening on the default microphone, which is opened away from here: until it
    /// is, nothing is heard, and if it cannot be, [`Recorder::refused`] tells why. At most
    /// `longest` is kept.
    pub fn start(longest: Duration) -> Self {
        let recorder = Self {
            end: None,
            take: Arc::new(Mutex::new(Take::new(TARGET_RATE, longest))),
            broken: Arc::new(AtomicBool::new(false)),
            refused: Arc::new(OnceLock::new()),
            started: Instant::now(),
        };
        let (end, ended) = mpsc::channel::<()>();
        let (take, broken, refused) = (recorder.take.clone(), recorder.broken.clone(), recorder.refused.clone());
        let opened = std::thread::Builder::new().name("zapspace-microphone".into()).spawn(move || {
            match listen(&take, &broken, longest) {
                // Nothing is ever sent: this ends when the recording does.
                Ok(_stream) => drop(ended.recv()),
                Err(error) => drop(refused.set(error)),
            }
        });
        if opened.is_err() {
            let _ = recorder.refused.set(RecordError::Failed);
        }
        Self { end: Some(end), ..recorder }
    }

    /// Why the microphone could not be opened, if it could not.
    pub fn refused(&self) -> Option<&RecordError> {
        self.refused.get()
    }

    /// A recorder with no microphone behind it: it makes up a voice as time passes. For the
    /// scripted demo, which must not ask anyone for their microphone.
    pub fn pretend(longest: Duration) -> Self {
        Self {
            end: None,
            take: Arc::new(Mutex::new(Take::new(TARGET_RATE, longest))),
            broken: Arc::new(AtomicBool::new(false)),
            refused: Arc::new(OnceLock::new()),
            started: Instant::now(),
        }
    }

    /// Call it every frame: the make-believe recorder catches up with the clock here.
    pub fn tick(&self) {
        if self.end.is_some() {
            return;
        }
        let mut take = lock(&self.take);
        let due = (self.started.elapsed().as_secs_f64() * f64::from(take.rate)) as usize;
        for index in take.samples.len()..due.min(take.room) {
            take.push(pretend_sample(index, TARGET_RATE));
        }
    }

    pub fn elapsed(&self) -> Duration {
        let take = lock(&self.take);
        Duration::from_millis(take.samples.len() as u64 * 1000 / u64::from(take.rate.max(1)))
    }

    /// The last `count` bars of the meter, the newest last; fewer while the recording is young.
    pub fn meter(&self, count: usize) -> Vec<u8> {
        let take = lock(&self.take);
        take.meter[take.meter.len().saturating_sub(count)..].to_vec()
    }

    /// The longest recording was reached: nothing more is being kept.
    pub fn is_full(&self) -> bool {
        lock(&self.take).is_full()
    }

    /// The microphone went away (unplugged, taken by the system).
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    /// Stops and hands the sound over.
    pub fn finish(mut self) -> Recording {
        self.tick();
        // The microphone is let go of. What it still gives until then is kept by nobody.
        self.end = None;
        let mut take = lock(&self.take);
        Recording { rate: take.rate, samples: std::mem::take(&mut take.samples) }
    }
}

/// A made-up voice: syllables of a low tone with pauses between words.
fn pretend_sample(index: usize, rate: u32) -> i16 {
    let time = index as f32 / rate as f32;
    let syllable = (time * 4.3 * std::f32::consts::TAU).sin().max(0.0);
    let word = if (time * 0.7).fract() < 0.78 { 1.0 } else { 0.0 };
    let tone = (time * 180.0 * std::f32::consts::TAU).sin() + 0.4 * (time * 410.0 * std::f32::consts::TAU).sin();
    (tone * syllable * word * 9000.0) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_channels_are_averaged_and_the_rate_is_thinned_by_a_whole_number() {
        let (mut mixer, rate) = Mixer::new(2, 48_000);
        assert_eq!((mixer.factor, rate), (3, 16_000));
        let mut take = Take::new(rate, Duration::from_secs(1));
        // Six stereo frames: left 0.5, right -0.1, so 0.2 each; they become two samples.
        mixer.feed([0.5f32, -0.1].into_iter().cycle().take(12), &mut take);
        assert_eq!(take.samples.len(), 2);
        assert!(take.samples.iter().all(|&sample| (6500..=6600).contains(&sample)), "{:?}", take.samples);
        // A callback that ends in the middle of a frame is finished by the next one.
        mixer.feed([0.5f32, -0.1, 0.5].into_iter(), &mut take);
        mixer.feed([-0.1f32, 0.5, -0.1, 0.5, -0.1].into_iter(), &mut take);
        assert_eq!(take.samples.len(), 3);

        assert_eq!(Mixer::new(1, 44_100).1, 22_050);
        assert_eq!(Mixer::new(1, 8_000).1, 8_000, "a slow microphone is left as it is");
        assert_eq!(Mixer::new(1, 96_000).1, 16_000);
        let (odd, rate) = Mixer::new(1, 50_000);
        assert_eq!(50_000 % odd.factor, 0);
        assert_eq!(rate * odd.factor, 50_000);
    }

    #[test]
    fn too_loud_is_clipped_and_nothing_is_kept_past_the_longest_recording() {
        let (mut mixer, rate) = Mixer::new(1, 16_000);
        let mut take = Take::new(rate, Duration::from_millis(500));
        mixer.feed(std::iter::repeat_n(3.0f32, 16_000), &mut take);
        assert_eq!(take.samples.len(), 8_000);
        assert!(take.is_full());
        assert!(take.samples.iter().all(|&sample| sample == 32_767));
    }

    #[test]
    fn the_meter_gets_a_bar_for_every_step_of_sound() {
        let mut take = Take::new(16_000, Duration::from_secs(10));
        for index in 0..16_000 {
            take.push(if index < 8_000 { 0 } else { 8_192 });
        }
        assert_eq!(take.meter.len(), 16, "a second in steps of 60 ms");
        assert_eq!(take.meter[0], 0);
        assert_eq!(*take.meter.last().unwrap(), 50, "a quarter of full scale shows as half a bar");
    }

    #[test]
    fn the_make_believe_recorder_follows_the_clock_and_is_not_silent() {
        let mut recorder = Recorder::pretend(Duration::from_secs(60));
        recorder.started = Instant::now() - Duration::from_secs(2);
        recorder.tick();
        assert!(recorder.elapsed() >= Duration::from_millis(1990));
        assert!(!recorder.meter(8).is_empty() && recorder.meter(8).len() <= 8);
        assert!(!recorder.is_full() && !recorder.is_broken());
        let recording = recorder.finish();
        assert_eq!(recording.rate, 16_000);
        assert!(recording.duration() >= Duration::from_millis(1990));
        assert!(!recording.is_silent());
        assert!(Recording { rate: 16_000, samples: vec![3, -9, 0] }.is_silent());
    }
}
