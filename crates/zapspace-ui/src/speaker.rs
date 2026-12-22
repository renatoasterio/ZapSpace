//! Playing a sound file: a voice note, an audio message, the recording being reviewed.
//!
//! On the Mac the system's `afplay` plays it, in a process of its own. Windows has no
//! such program: there the sound is decoded here (Opus with libopus, a WAV as it is) and
//! played on the default speakers through `cpal`, the library calls already use. What
//! this program does not decode (an MP3, an `.m4a`) is handed to the player Windows
//! has for it. Linux is played the same way, and hands what it does not decode to the
//! program the desktop opens it with.
//!
//! A sound the user may move about in (the audio of a message) is played through `cpal`
//! on the Mac too, whenever it is one this program decodes: `afplay` starts at the
//! beginning and nowhere else. So is the tone heard while a call rings on the other side.
//!
//! The device is opened, held and let go by a thread of the sound's own, never by the
//! window's: opening it asks the system's sound service, and letting it go waits for the
//! device's thread to end. On Windows either may take seconds (a Bluetooth headset that
//! wakes up, a driver that does not answer), and the window would stop answering with it.

use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A sound that is playing. Dropping it stops it.
pub struct Playing {
    inner: Inner,
}

enum Inner {
    #[cfg(target_os = "macos")]
    Process(Child),
    Device {
        _held: device::Held,
        place: Arc<Place>,
    },
    /// Played without a sound and without a device (the window on show for tests): only
    /// the time goes by. `at` is how far it was at `since`.
    Silent {
        since: Instant,
        at: Duration,
        length: Duration,
        speed: f32,
    },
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
        let (held, place) = device::play(rate, samples, 0.0, false, 1.0)?;
        Some(Self { inner: Inner::Device { _held: held, place } })
    }

    /// Starts playing the file at `path` so that it can be moved about in
    /// ([`Playing::seek`]) and hurried ([`Playing::set_speed`]), from `from` of the way
    /// through it (0 is the beginning) and `speed` times as fast as it was recorded. A
    /// file this program does not decode is played as [`Playing::start`] plays it, from
    /// the beginning and at its own speed.
    pub fn start_seekable(path: &Path, quiet: bool, from: f32, speed: f32) -> Option<Self> {
        let Some((rate, samples)) = decode(path) else {
            return Self::start(path, quiet);
        };
        let from = from.clamp(0.0, 1.0);
        if quiet {
            let length = Duration::from_secs_f64(samples.len() as f64 / f64::from(rate.max(1)));
            let (since, at) = (Instant::now(), length.mul_f32(from));
            return Some(Self { inner: Inner::Silent { since, at, length, speed } });
        }
        let (held, place) = device::play(rate, samples, from, false, speed)?;
        Some(Self { inner: Inner::Device { _held: held, place } })
    }

    /// Plays `samples` (one channel, `rate` a second) over and over, until dropped.
    pub fn tone(rate: u32, samples: Vec<i16>) -> Option<Self> {
        let (held, place) = device::play(rate, samples, 0.0, true, 1.0)?;
        Some(Self { inner: Inner::Device { _held: held, place } })
    }

    /// How far through the sound it is, from 0 to 1; `None` for one played by another
    /// program, which does not say.
    pub fn progress(&self) -> Option<f32> {
        match &self.inner {
            Inner::Device { place, .. } => {
                Some((place.at.load(Ordering::Relaxed) as f32 / place.length.max(1) as f32).min(1.0))
            }
            Inner::Silent { since, at, length, speed } if !length.is_zero() => {
                Some(((*at + since.elapsed().mul_f32(*speed)).as_secs_f32() / length.as_secs_f32()).min(1.0))
            }
            _ => None,
        }
    }

    /// Goes on from `to` of the way through the sound (0 to 1). Whether it could: a sound
    /// played by another program stays where it is.
    pub fn seek(&mut self, to: f32) -> bool {
        let to = to.clamp(0.0, 1.0);
        match &mut self.inner {
            Inner::Device { place, .. } => {
                let sample = (f64::from(to) * place.length as f64) as u64;
                place.jump.store(sample, Ordering::Relaxed);
                // Told at once, so that the bars do not wait for the device to take it.
                place.at.store(sample, Ordering::Relaxed);
                true
            }
            Inner::Silent { since, at, length, .. } => {
                *since = Instant::now();
                *at = length.mul_f32(to);
                true
            }
            _ => false,
        }
    }

    /// Plays on `speed` times as fast as the sound was recorded, the voices in it no
    /// higher for that. Whether it could: a sound played by another program keeps its own.
    pub fn set_speed(&mut self, speed: f32) -> bool {
        match &mut self.inner {
            Inner::Device { place, .. } => {
                place.speed.store(speed.to_bits(), Ordering::Relaxed);
                true
            }
            Inner::Silent { since, at, speed: old, .. } => {
                *at += since.elapsed().mul_f32(*old);
                *since = Instant::now();
                *old = speed;
                true
            }
            _ => false,
        }
    }

    /// Whether nothing was heard of a sound that is over: the speakers could not be opened.
    pub fn was_mute(&self) -> bool {
        matches!(&self.inner, Inner::Device { place, .. } if place.mute.load(Ordering::Relaxed))
    }

    /// Whether the sound has come to its end.
    pub fn is_over(&mut self) -> bool {
        match &mut self.inner {
            #[cfg(target_os = "macos")]
            Inner::Process(child) => !matches!(child.try_wait(), Ok(None)),
            Inner::Device { place, .. } => place.over.load(Ordering::Acquire),
            Inner::Silent { since, at, length, speed } => *at + since.elapsed().mul_f32(*speed) >= *length,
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
        // The thread that holds the device lets it go once nobody holds the other end.
    }
}

/// The samples of a sound file this program decodes, one channel: a voice note or another
/// Ogg Opus file (at 48 kHz), or a 16-bit WAV (at its own rate). `None` for anything else.
pub fn decode(path: &Path) -> Option<(u32, Vec<i16>)> {
    let bytes = std::fs::read(path).ok()?;
    if zapspace_media::voice::is_ogg(&bytes) {
        return zapspace_media::codec::decode(&bytes).map(|samples| (zapspace_media::codec::RATE, samples));
    }
    zapspace_media::voice::wav::samples(&bytes)
}

/// Where a sound played on the speakers is, shared with the device's own thread.
struct Place {
    /// How many samples the sound has.
    length: u64,
    /// The sample being played.
    at: AtomicU64,
    /// The sample to go on from, asked for and not taken yet; [`NO_JUMP`] for none.
    jump: AtomicU64,
    /// The last sample has been handed to the device.
    over: AtomicBool,
    /// The device could not be opened: nothing was heard.
    mute: AtomicBool,
    /// How many times as fast as it was recorded it plays: the bits of an `f32`.
    speed: AtomicU32,
}

const NO_JUMP: u64 = u64::MAX;

/// Plays a sound faster or slower without making its voices higher or lower.
///
/// The sound goes out in short pieces, each faded into the next: half a piece is heard,
/// and the next one is taken from further on than that, by as much as the speed asks.
/// So that the two meet without a jolt, the next piece is looked for a little before and
/// after where it should start, and taken where it most resembles the way the last one
/// would have gone on (what is known as WSOLA).
struct Pacer {
    /// Half a piece, in samples: how much is heard of each.
    hop: usize,
    /// How far from where it should start a piece is looked for, in samples.
    reach: isize,
    /// The half of the last piece that fades out under the next.
    tail: Vec<f32>,
    /// The samples that are ready, and how many of them went out.
    out: Vec<f32>,
    taken: usize,
    /// Where the last piece would have gone on.
    natural: isize,
    /// Nothing went out yet from where it is: the first piece does not fade in.
    fresh: bool,
}

impl Pacer {
    fn new(rate: u32) -> Self {
        // Pieces of 30 ms, looked for within 10 ms: what suits a voice.
        let hop = (rate as usize * 15 / 1000).max(8);
        let reach = (rate as isize / 100).max(4);
        Self { hop, reach, tail: vec![0.0; hop], out: vec![0.0; hop], taken: hop, natural: 0, fresh: true }
    }

    /// The sound went somewhere else, or its speed changed: what was ready is dropped.
    fn reset(&mut self) {
        self.tail.fill(0.0);
        self.taken = self.hop;
        self.fresh = true;
    }

    /// The next sample. `at` is where in `samples` the sound is, moved on here.
    fn next(&mut self, samples: &[i16], at: &mut f64, speed: f32) -> f32 {
        if self.taken >= self.hop {
            self.piece(samples, *at as isize);
            *at += self.hop as f64 * f64::from(speed);
            self.taken = 0;
        }
        let value = self.out[self.taken];
        self.taken += 1;
        value
    }

    fn piece(&mut self, samples: &[i16], target: isize) {
        let sample = |index: isize| {
            usize::try_from(index).ok().and_then(|index| samples.get(index)).map_or(0.0, |&value| f32::from(value))
                / 32_768.0
        };
        let start = if self.fresh { target } else { self.best(&sample, target) };
        for index in 0..self.hop {
            let rise = if self.fresh {
                1.0
            } else {
                0.5 - 0.5 * (std::f32::consts::PI * index as f32 / self.hop as f32).cos()
            };
            let fall = 0.5 + 0.5 * (std::f32::consts::PI * index as f32 / self.hop as f32).cos();
            self.out[index] = self.tail[index] + sample(start + index as isize) * rise;
            self.tail[index] = sample(start + (self.hop + index) as isize) * fall;
        }
        self.natural = start + self.hop as isize;
        self.fresh = false;
    }

    /// Where near `target` the sound most resembles the way the last piece would have
    /// gone on. One sample in four is looked at, and one place in two: enough for a voice.
    fn best(&self, sample: &impl Fn(isize) -> f32, target: isize) -> isize {
        let (mut best, mut most) = (target, f32::MIN);
        let mut shift = -self.reach;
        while shift <= self.reach {
            let (mut alike, mut loud) = (0.0_f32, 1e-6_f32);
            let mut index = 0;
            while index < self.hop as isize {
                let there = sample(target + shift + index);
                alike += there * sample(self.natural + index);
                loud += there * there;
                index += 4;
            }
            let score = alike / loud.sqrt();
            if score > most {
                (best, most) = (target + shift, score);
            }
            shift += 2;
        }
        best
    }
}

mod device {
    #[cfg(not(target_os = "macos"))]
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::time::Duration;

    use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};

    use super::{NO_JUMP, Pacer, Place};

    /// How often the thread that holds a device looks whether its sound is over.
    const LOOK: Duration = Duration::from_millis(250);

    /// Keeps a sound playing. Dropping it stops the sound, and waits for nothing.
    pub struct Held {
        _end: Sender<()>,
    }

    /// Plays `samples` (one channel, `rate` a second) on the default speakers, from `from`
    /// of the way through them and `speed` times as fast; `looped` starts again at the
    /// end, for ever. What is returned with it tells how far it is and takes where to go
    /// on from, and how fast. It returns at once: speakers that cannot be opened are known
    /// later, as a sound that is over.
    pub fn play(rate: u32, samples: Vec<i16>, from: f32, looped: bool, speed: f32) -> Option<(Held, Arc<Place>)> {
        let start = (f64::from(from) * samples.len() as f64).floor();
        let place = Arc::new(Place {
            length: samples.len() as u64,
            at: AtomicU64::new(start as u64),
            jump: AtomicU64::new(NO_JUMP),
            over: AtomicBool::new(false),
            mute: AtomicBool::new(false),
            speed: AtomicU32::new(speed.to_bits()),
        });
        let (end, ended) = mpsc::channel();
        let shared = place.clone();
        std::thread::Builder::new()
            .name("zapspace-sound".into())
            .spawn(move || {
                hold(|| open(rate, samples, start, looped, speed, shared.clone()), &ended, &shared);
            })
            .ok()?;
        Some((Held { _end: end }, place))
    }

    /// Opens a device with `open` and holds it until its sound is over, or nobody wants it
    /// any more.
    pub fn hold<S>(open: impl FnOnce() -> Option<S>, ended: &Receiver<()>, place: &Place) {
        let nobody = |wait| !matches!(ended.recv_timeout(wait), Err(RecvTimeoutError::Timeout));
        // Stopped before its turn came: the device is not even asked for.
        if nobody(Duration::ZERO) {
            return;
        }
        let Some(_stream) = open() else {
            tracing::warn!("the speakers could not be opened: a sound was not played");
            place.mute.store(true, Ordering::Relaxed);
            place.over.store(true, Ordering::Release);
            return;
        };
        // Over is when the last sample was handed to the device, not when it was heard: the
        // device is let go a look later.
        let mut last_look = false;
        while !nobody(LOOK) && !last_look {
            last_look = place.over.load(Ordering::Relaxed);
        }
    }

    /// Opens the default speakers and starts the sound on them.
    fn open(
        rate: u32,
        samples: Vec<i16>,
        start: f64,
        looped: bool,
        speed: f32,
        place: Arc<Place>,
    ) -> Option<cpal::Stream> {
        let device = cpal::default_host().default_output_device()?;
        let config = device.default_output_config().ok()?;
        let channels = usize::from(config.channels()).max(1);
        let step = f64::from(rate) / f64::from(config.sample_rate().0.max(1));
        // The device went away while it played (a headset taken off): the sound is over.
        let lost = place.clone();
        let failed = move |error| {
            tracing::warn!(%error, "the speakers stopped a sound");
            lost.over.store(true, Ordering::Relaxed);
        };
        let mut source = Source {
            samples,
            step,
            at: start,
            looped,
            place,
            pacer: Pacer::new(rate),
            speed,
            before: 0.0,
            after: 0.0,
            // Two samples are drawn before the first is played: the line is between them.
            between: 2.0,
        };
        let stream_config = config.config();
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
        Some(stream)
    }

    /// The samples, at the speed asked for, stretched to the device's rate by drawing a
    /// line between neighbours.
    struct Source {
        samples: Vec<i16>,
        /// How far one sample of the device moves through the sound.
        step: f64,
        /// The sample of the sound that plays next.
        at: f64,
        looped: bool,
        place: Arc<Place>,
        pacer: Pacer,
        speed: f32,
        /// The two samples the device's next one is between, and how far between them.
        before: f32,
        after: f32,
        between: f64,
    }

    impl Source {
        /// The next sample of the sound, at its own rate and at the speed asked for.
        fn pull(&mut self) -> f32 {
            if self.looped && !self.samples.is_empty() && self.at as usize >= self.samples.len() {
                self.at -= self.samples.len() as f64;
            }
            let Some(&sample) = self.samples.get(self.at as usize) else {
                self.place.over.store(true, Ordering::Relaxed);
                return 0.0;
            };
            if self.speed == 1.0 {
                self.at += 1.0;
                return f32::from(sample) / 32_768.0;
            }
            self.pacer.next(&self.samples, &mut self.at, self.speed)
        }

        fn next(&mut self) -> f32 {
            while self.between >= 1.0 {
                self.before = self.after;
                self.after = self.pull();
                self.between -= 1.0;
            }
            let value = self.before + (self.after - self.before) * self.between as f32;
            self.between += self.step;
            value
        }

        /// The same sample on every channel of the device.
        fn fill<T: Copy>(&mut self, data: &mut [T], channels: usize, convert: impl Fn(f32) -> T) {
            let jump = self.place.jump.swap(NO_JUMP, Ordering::Relaxed);
            if jump != NO_JUMP {
                self.at = jump as f64;
                self.pacer.reset();
            }
            let speed = f32::from_bits(self.place.speed.load(Ordering::Relaxed));
            if speed != self.speed && speed.is_finite() && speed > 0.0 {
                self.speed = speed;
                self.pacer.reset();
            }
            for frame in data.chunks_mut(channels) {
                let value = convert(self.next());
                frame.fill(value);
            }
            // Not over what was asked for while this ran: that one is where it is going.
            if self.place.jump.load(Ordering::Relaxed) == NO_JUMP {
                self.place.at.store(self.at as u64, Ordering::Relaxed);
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

    #[test]
    fn a_sound_is_moved_about_in_and_ends_where_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("dois-segundos.wav");
        std::fs::write(&wav, zapspace_media::voice::wav::write(8_000, &vec![0; 16_000])).unwrap();
        // Quiet: the time goes by and no device is opened.
        let mut sound = Playing::start_seekable(&wav, true, 0.5, 1.0).unwrap();
        let at = sound.progress().unwrap();
        assert!((0.5..0.6).contains(&at), "{at}");
        assert!(!sound.is_over());
        assert!(sound.seek(0.25));
        let at = sound.progress().unwrap();
        assert!((0.25..0.35).contains(&at), "{at}");
        assert!(sound.seek(1.0));
        assert!(sound.is_over());
        assert_eq!(sound.progress(), Some(1.0));

        // Twice as fast, the same wait takes it twice as far.
        let mut fast = Playing::start_seekable(&wav, true, 0.0, 2.0).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let at = fast.progress().unwrap();
        assert!((0.19..0.35).contains(&at), "{at}");
        assert!(fast.set_speed(1.0));
        assert!(fast.progress().unwrap() >= at);
    }

    #[test]
    fn a_sound_is_let_go_without_waiting_for_its_device() {
        use std::sync::mpsc;

        /// Stands for a device; tells when it is let go.
        struct Device(mpsc::Sender<()>);
        impl Drop for Device {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let place = |over| {
            Arc::new(Place {
                length: 1,
                at: AtomicU64::new(0),
                jump: AtomicU64::new(NO_JUMP),
                over: AtomicBool::new(over),
                mute: AtomicBool::new(false),
                speed: AtomicU32::new(1.0_f32.to_bits()),
            })
        };
        let soon = Duration::from_secs(5);

        // A device that takes its time to open: whoever stops the sound does not wait for it.
        let (end, ended) = mpsc::channel::<()>();
        let (opening, opened) = mpsc::channel();
        let (answer, answered) = mpsc::channel::<()>();
        let (gone, went) = mpsc::channel();
        let slow = place(false);
        std::thread::spawn(move || {
            let open = || {
                opening.send(()).unwrap();
                answered.recv().unwrap();
                Some(Device(gone))
            };
            device::hold(open, &ended, &slow);
        });
        opened.recv_timeout(soon).unwrap();
        drop(end);
        answer.send(()).unwrap();
        went.recv_timeout(soon).expect("the device is let go once it answers");

        // A sound that came to its end lets go of the device by itself.
        let (_end, ended) = mpsc::channel::<()>();
        let (gone, went) = mpsc::channel();
        device::hold(|| Some(Device(gone)), &ended, &place(true));
        went.try_recv().unwrap();

        // Speakers that cannot be opened: the sound is over, so that nobody waits for it.
        let (_end, ended) = mpsc::channel::<()>();
        let none = place(false);
        device::hold(|| None::<Device>, &ended, &none);
        assert!(none.over.load(Ordering::Relaxed) && none.mute.load(Ordering::Relaxed));
    }

    /// How many times a sound crosses from below to above nothing.
    fn crossings(sound: &[f32]) -> usize {
        sound.windows(2).filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0).count()
    }

    #[test]
    fn a_sound_played_faster_is_shorter_and_no_higher() {
        const RATE: u32 = 16_000;
        // Four seconds of a note of 200 Hz.
        let note: Vec<i16> = (0..4 * RATE)
            .map(|i| ((f64::from(i) * 200.0 * std::f64::consts::TAU / f64::from(RATE)).sin() * 12_000.0) as i16)
            .collect();
        for speed in [1.2_f32, 1.5, 2.0, 2.5] {
            let mut pacer = Pacer::new(RATE);
            let (mut at, mut heard) = (0.0_f64, Vec::new());
            while (at as usize) < note.len() {
                heard.push(pacer.next(&note, &mut at, speed));
            }
            let seconds = heard.len() as f32 / RATE as f32;
            assert!((seconds - 4.0 / speed).abs() < 0.1, "{speed}x lasted {seconds} s");
            // The same note: 200 crossings a second, not 200 times the speed.
            let pitch = crossings(&heard) as f32 / seconds;
            assert!((pitch - 200.0).abs() < 6.0, "{speed}x sounded at {pitch} Hz");
            // And as loud as it was, with no hole where two pieces meet.
            let middle = &heard[heard.len() / 4..heard.len() * 3 / 4];
            let loudest = middle.iter().fold(0.0_f32, |most, value| most.max(value.abs()));
            assert!((0.3..0.45).contains(&loudest), "{speed}x peaked at {loudest}");
            let quiet = middle.chunks(RATE as usize / 100).any(|piece| piece.iter().all(|value| value.abs() < 0.1));
            assert!(!quiet, "{speed}x has a hole");
        }
    }
}
