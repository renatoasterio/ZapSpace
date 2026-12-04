//! The sound of a call: the microphone cut into frames for the other side, and the frames
//! the other side sends played on the speakers.
//!
//! A call speaks one channel at 16 thousand samples a second, in frames of 60 ms. The
//! devices speak whatever they like, so both ways go through a small change of rate: good
//! enough for a voice, and nothing to compile but a few lines.
//!
//! Nothing here cancels echo. With loudspeakers the other side hears itself back; with
//! headphones it does not.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_channel::{Receiver, Sender};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use zapspace_wa::{CALL_FRAME, CALL_RATE, CallAudio};

/// Frames of the microphone that may wait for the call to take them.
const MIC_WAITING: usize = 4;
/// Frames of the other side that may wait to be played. More than this is sound that is
/// already late: the oldest go.
const SPEAKER_WAITING: usize = 3;

/// Why the sound of a call could not be opened.
#[derive(Debug, PartialEq, Eq)]
pub enum TalkError {
    NoMicrophone,
    NoSpeaker,
    /// A device speaks a format this build does not read.
    Unsupported,
    Failed,
}

impl TalkError {
    pub fn text(&self) -> &'static str {
        match self {
            Self::NoMicrophone => "Nenhum microfone foi encontrado neste computador.",
            Self::NoSpeaker => "Nenhuma saída de som foi encontrada neste computador.",
            Self::Unsupported => "O microfone ou a saída de som usa um formato que o ZapSpace não conhece.",
            Self::Failed => {
                "Não foi possível abrir o microfone. Veja se o ZapSpace tem permissão em Ajustes do Sistema, \
                 Privacidade e Segurança, Microfone."
            }
        }
    }
}

/// Changes the rate of what the microphone gives to the call's: every sample that falls in
/// one sample of the call is averaged into it. A slower microphone has its samples repeated.
struct Thinner {
    rate: u32,
    phase: u32,
    sum: f32,
    held: u32,
    last: f32,
}

impl Thinner {
    fn new(rate: u32) -> Self {
        Self { rate: rate.max(1), phase: 0, sum: 0.0, held: 0, last: 0.0 }
    }

    fn feed(&mut self, sample: f32, mut give: impl FnMut(f32)) {
        self.sum += sample;
        self.held += 1;
        self.phase += CALL_RATE;
        while self.phase >= self.rate {
            self.phase -= self.rate;
            if self.held > 0 {
                self.last = self.sum / self.held as f32;
                self.sum = 0.0;
                self.held = 0;
            }
            give(self.last);
        }
    }
}

/// The microphone's side: channels averaged, the rate changed, frames filled and handed over.
struct Framer {
    channels: usize,
    thinner: Thinner,
    frame: Vec<i16>,
    out: Sender<Vec<i16>>,
}

impl Framer {
    fn new(channels: u16, rate: u32, out: Sender<Vec<i16>>) -> Self {
        Self {
            channels: usize::from(channels.max(1)),
            thinner: Thinner::new(rate),
            frame: Vec::with_capacity(CALL_FRAME),
            out,
        }
    }

    /// `samples` go from -1 to 1, the channels one after the other; a callback always
    /// brings whole frames.
    fn feed(&mut self, samples: impl Iterator<Item = f32>) {
        let (frame, out) = (&mut self.frame, &self.out);
        let mut mixed = 0.0;
        for (index, sample) in samples.enumerate() {
            mixed += sample;
            if (index + 1) % self.channels != 0 {
                continue;
            }
            let mono = mixed / self.channels as f32;
            mixed = 0.0;
            self.thinner.feed(mono, |value| {
                frame.push((value.clamp(-1.0, 1.0) * 32_767.0) as i16);
                if frame.len() == CALL_FRAME {
                    // A call that is not taking frames loses this one: late sound is no use.
                    let _ = out.try_send(std::mem::replace(frame, Vec::with_capacity(CALL_FRAME)));
                }
            });
        }
    }
}

/// The speakers' side: the frames of the call stretched to the rate of the device, a
/// straight line between one sample and the next.
struct Player {
    frames: Receiver<Vec<i16>>,
    frame: Vec<i16>,
    at: usize,
    before: f32,
    after: f32,
    /// How far between `before` and `after` the next sample of the device falls.
    between: f64,
    step: f64,
}

impl Player {
    fn new(rate: u32, frames: Receiver<Vec<i16>>) -> Self {
        let step = f64::from(CALL_RATE) / f64::from(rate.max(1));
        Self { frames, frame: Vec::new(), at: 0, before: 0.0, after: 0.0, between: 0.0, step }
    }

    /// The next sample of the call; silence while nothing came.
    fn pull(&mut self) -> f32 {
        if self.at >= self.frame.len() {
            while self.frames.len() > SPEAKER_WAITING {
                let _ = self.frames.try_recv();
            }
            match self.frames.try_recv() {
                Ok(frame) => {
                    self.frame = frame;
                    self.at = 0;
                }
                Err(_) => return 0.0,
            }
        }
        let sample = self.frame.get(self.at).copied().unwrap_or(0);
        self.at += 1;
        f32::from(sample) / 32_768.0
    }

    /// The next sample for the device, from -1 to 1.
    fn next(&mut self) -> f32 {
        self.between += self.step;
        while self.between >= 1.0 {
            self.between -= 1.0;
            self.before = self.after;
            self.after = self.pull();
        }
        self.before + (self.after - self.before) * self.between as f32
    }

    /// Fills what the device asks for: the same sample on every channel.
    fn fill<T: Copy>(&mut self, data: &mut [T], channels: usize, convert: impl Fn(f32) -> T) {
        for frame in data.chunks_mut(channels.max(1)) {
            let value = convert(self.next());
            frame.fill(value);
        }
    }
}

/// The ends of a call's sound that the devices would hold.
type FarEnds = (Sender<Vec<i16>>, Receiver<Vec<i16>>);

/// The devices of a call, open. Dropping it closes the microphone and the speakers.
pub struct Rig {
    /// `None` for the make-believe rig of the scripted demo.
    _input: Option<cpal::Stream>,
    _output: Option<cpal::Stream>,
    /// The far ends of a make-believe rig, kept so that the call does not see them closed.
    _held: Option<FarEnds>,
    broken: Arc<AtomicBool>,
}

impl Rig {
    /// Opens the default microphone and the default speakers. The second value is what the
    /// call takes: where its sound comes from and goes to.
    pub fn open() -> Result<(Self, CallAudio), TalkError> {
        let host = cpal::default_host();
        let microphone = host.default_input_device().ok_or(TalkError::NoMicrophone)?;
        let speakers = host.default_output_device().ok_or(TalkError::NoSpeaker)?;
        let (mic_in, mic) = async_channel::bounded(MIC_WAITING);
        let (speaker, speaker_out) = async_channel::bounded(SPEAKER_WAITING * 2);
        let broken = Arc::new(AtomicBool::new(false));
        let on_error = |broken: &Arc<AtomicBool>| {
            let broken = broken.clone();
            move |_error: cpal::StreamError| broken.store(true, Ordering::Relaxed)
        };

        let supported = microphone.default_input_config().map_err(|_| TalkError::Failed)?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let mut framer = Framer::new(config.channels, config.sample_rate.0, mic_in);
        let input = match format {
            cpal::SampleFormat::F32 => microphone.build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| framer.feed(data.iter().copied()),
                on_error(&broken),
                None,
            ),
            cpal::SampleFormat::I16 => microphone.build_input_stream(
                &config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    framer.feed(data.iter().map(|&sample| f32::from(sample) / 32_768.0));
                },
                on_error(&broken),
                None,
            ),
            cpal::SampleFormat::U16 => microphone.build_input_stream(
                &config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    framer.feed(data.iter().map(|&sample| (f32::from(sample) - 32_768.0) / 32_768.0));
                },
                on_error(&broken),
                None,
            ),
            _ => return Err(TalkError::Unsupported),
        }
        .map_err(|_| TalkError::Failed)?;

        let supported = speakers.default_output_config().map_err(|_| TalkError::NoSpeaker)?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let channels = usize::from(config.channels);
        let mut player = Player::new(config.sample_rate.0, speaker_out);
        let output = match format {
            cpal::SampleFormat::F32 => speakers.build_output_stream(
                &config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| player.fill(data, channels, |value| value),
                on_error(&broken),
                None,
            ),
            cpal::SampleFormat::I16 => speakers.build_output_stream(
                &config,
                move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    player.fill(data, channels, |value| (value.clamp(-1.0, 1.0) * 32_767.0) as i16);
                },
                on_error(&broken),
                None,
            ),
            cpal::SampleFormat::U16 => speakers.build_output_stream(
                &config,
                move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                    player.fill(data, channels, |value| ((value.clamp(-1.0, 1.0) + 1.0) * 32_767.5) as u16);
                },
                on_error(&broken),
                None,
            ),
            _ => return Err(TalkError::Unsupported),
        }
        .map_err(|_| TalkError::NoSpeaker)?;

        input.play().map_err(|_| TalkError::Failed)?;
        output.play().map_err(|_| TalkError::NoSpeaker)?;
        let rig = Self { _input: Some(input), _output: Some(output), _held: None, broken };
        Ok((rig, CallAudio { mic, speaker }))
    }

    /// A rig with no device behind it: nothing is heard and nothing is said. For the
    /// scripted demo, which must not ask anyone for their microphone nor make a sound.
    pub fn pretend() -> (Self, CallAudio) {
        let (mic_in, mic) = async_channel::bounded(MIC_WAITING);
        let (speaker, speaker_out) = async_channel::bounded(SPEAKER_WAITING * 2);
        let rig = Self {
            _input: None,
            _output: None,
            _held: Some((mic_in, speaker_out)),
            broken: Arc::new(AtomicBool::new(false)),
        };
        (rig, CallAudio { mic, speaker })
    }

    /// A device went away (unplugged, taken by the system).
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_microphone_is_mixed_thinned_and_cut_into_frames_of_the_call() {
        let (out, frames) = async_channel::bounded(MIC_WAITING);
        // Stereo at 48 kHz: left 0.5 and right -0.1 make 0.2; three frames become one sample.
        let mut framer = Framer::new(2, 48_000, out);
        framer.feed([0.5f32, -0.1].into_iter().cycle().take(2 * 3 * CALL_FRAME));
        let frame = frames.try_recv().expect("a whole frame");
        assert_eq!(frame.len(), CALL_FRAME);
        assert!(frame.iter().all(|&sample| (6500..=6600).contains(&sample)), "{:?}", &frame[..4]);
        assert!(frames.try_recv().is_err(), "and not a sample more");

        // 44.1 kHz does not divide: the frames still come at the call's pace.
        let (out, frames) = async_channel::bounded(64);
        let mut framer = Framer::new(1, 44_100, out);
        framer.feed(std::iter::repeat_n(0.25f32, 44_100));
        assert_eq!(frames.len(), 16_000 / CALL_FRAME, "a second of sound is a second of frames");

        // A slow microphone has its samples repeated.
        let (out, frames) = async_channel::bounded(64);
        let mut framer = Framer::new(1, 8_000, out);
        framer.feed(std::iter::repeat_n(3.0f32, 8_000));
        assert_eq!(frames.len(), 16_000 / CALL_FRAME);
        assert!(frames.try_recv().unwrap().iter().all(|&sample| sample == 32_767), "too loud is clipped");
    }

    #[test]
    fn a_call_that_takes_no_frames_loses_them_instead_of_holding_the_microphone() {
        let (out, frames) = async_channel::bounded(MIC_WAITING);
        let mut framer = Framer::new(1, 16_000, out);
        framer.feed(std::iter::repeat_n(0.1f32, CALL_FRAME * 20));
        assert_eq!(frames.len(), MIC_WAITING);
    }

    #[test]
    fn the_other_side_is_stretched_to_the_device_and_silence_fills_what_did_not_come() {
        let (speaker, frames) = async_channel::bounded(SPEAKER_WAITING * 2);
        let mut player = Player::new(48_000, frames);
        speaker.try_send(vec![16_384i16; CALL_FRAME]).unwrap();
        let mut data = vec![0.0f32; 2 * 3 * CALL_FRAME];
        player.fill(&mut data, 2, |value| value);
        // After the first few samples climb from silence, every one is the half scale sent.
        assert!(data[12..].iter().all(|&value| (value - 0.5).abs() < 0.001), "{:?}", &data[..16]);
        assert!(data.chunks(2).all(|frame| frame[0] == frame[1]), "both channels say the same");
        // Nothing more came: the sound falls to silence and stays there.
        let mut data = vec![1.0f32; 64];
        player.fill(&mut data, 2, |value| value);
        assert!(data[..10].windows(2).all(|pair| pair[0] >= pair[1]), "no click on the way down: {data:?}");
        assert!(data[10..].iter().all(|&value| value == 0.0), "{data:?}");
    }

    #[test]
    fn sound_that_is_late_is_dropped_so_the_talk_does_not_lag() {
        let (speaker, frames) = async_channel::bounded(SPEAKER_WAITING * 2);
        let mut player = Player::new(16_000, frames);
        for mark in 1..=6i16 {
            speaker.try_send(vec![mark * 1000; CALL_FRAME]).unwrap();
        }
        // Six wait and three may: the first three go, the fourth is what plays.
        let heard = player.pull();
        assert!((heard - 4000.0 / 32_768.0).abs() < 1e-6, "{heard}");
        assert_eq!(speaker.len(), 2);
    }

    #[test]
    fn the_make_believe_rig_keeps_the_call_fed_with_nothing() {
        let (rig, audio) = Rig::pretend();
        assert!(!rig.is_broken());
        assert!(!audio.mic.is_closed() && !audio.speaker.is_closed());
        assert!(audio.speaker.try_send(vec![0; CALL_FRAME]).is_ok());
        drop(rig);
        assert!(audio.mic.is_closed() && audio.speaker.is_closed());
    }
}
