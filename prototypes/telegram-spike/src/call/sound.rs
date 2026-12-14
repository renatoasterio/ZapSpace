//! The microphone and the speakers, in the program's call format: one
//! channel at 16 kHz, frames of 60 ms. A trimmed copy of the program's own
//! `talk.rs`, without the echo cleaner: use headphones.

use async_channel::{Receiver, Sender};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub const CALL_RATE: u32 = 16_000;
pub const CALL_FRAME: usize = 960;

/// The two ends of the call's sound, as the program's backends get them.
pub struct CallAudio {
    pub mic: Receiver<Vec<i16>>,
    pub speaker: Sender<Vec<i16>>,
}

/// Averages what falls in one sample of the call; repeats on a slower device.
struct Thinner {
    rate: u32,
    phase: u32,
    sum: f32,
    held: u32,
    last: f32,
}

impl Thinner {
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

struct Framer {
    channels: usize,
    thinner: Thinner,
    frame: Vec<i16>,
    out: Sender<Vec<i16>>,
}

impl Framer {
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
                    let _ = out.try_send(std::mem::replace(frame, Vec::with_capacity(CALL_FRAME)));
                }
            });
        }
    }
}

/// The call's frames stretched to the device's rate; silence when none came.
struct Player {
    frames: Receiver<Vec<i16>>,
    frame: Vec<i16>,
    at: usize,
    before: f32,
    after: f32,
    between: f64,
    step: f64,
}

impl Player {
    fn pull(&mut self) -> f32 {
        if self.at >= self.frame.len() {
            // Sound that is late goes: the talk must not lag.
            while self.frames.len() > 3 {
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
        let sample = f32::from(self.frame[self.at]) / 32_768.0;
        self.at += 1;
        sample
    }

    fn next(&mut self) -> f32 {
        self.between += self.step;
        while self.between >= 1.0 {
            self.between -= 1.0;
            self.before = self.after;
            self.after = self.pull();
        }
        self.before + (self.after - self.before) * self.between as f32
    }
}

/// The open devices. Dropping it closes them.
pub struct Rig {
    _input: cpal::Stream,
    _output: cpal::Stream,
}

impl Rig {
    pub fn open() -> Result<(Self, CallAudio), String> {
        let host = cpal::default_host();
        let microphone = host.default_input_device().ok_or("nenhum microfone")?;
        let speakers = host.default_output_device().ok_or("nenhuma saída de som")?;
        let (mic_in, mic) = async_channel::bounded(4);
        let (speaker, speaker_out) = async_channel::bounded(6);

        let supported = microphone.default_input_config().map_err(|error| format!("microfone: {error}"))?;
        if supported.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!("microfone em formato {:?}; o protótipo só lê f32", supported.sample_format()));
        }
        let config: cpal::StreamConfig = supported.into();
        let mut framer = Framer {
            channels: usize::from(config.channels.max(1)),
            thinner: Thinner { rate: config.sample_rate.0.max(1), phase: 0, sum: 0.0, held: 0, last: 0.0 },
            frame: Vec::with_capacity(CALL_FRAME),
            out: mic_in,
        };
        let input = microphone
            .build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| framer.feed(data.iter().copied()),
                |error| eprintln!("microfone: {error}"),
                None,
            )
            .map_err(|error| format!("microfone: {error} (veja a permissão do Terminal em Privacidade e Segurança)"))?;

        let supported = speakers.default_output_config().map_err(|error| format!("saída de som: {error}"))?;
        if supported.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!("saída em formato {:?}; o protótipo só escreve f32", supported.sample_format()));
        }
        let config: cpal::StreamConfig = supported.into();
        let channels = usize::from(config.channels.max(1));
        let mut player = Player {
            frames: speaker_out,
            frame: Vec::new(),
            at: 0,
            before: 0.0,
            after: 0.0,
            between: 0.0,
            step: f64::from(CALL_RATE) / f64::from(config.sample_rate.0.max(1)),
        };
        let output = speakers
            .build_output_stream(
                &config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    for frame in data.chunks_mut(channels) {
                        frame.fill(player.next());
                    }
                },
                |error| eprintln!("saída de som: {error}"),
                None,
            )
            .map_err(|error| format!("saída de som: {error}"))?;
        input.play().map_err(|error| format!("microfone: {error}"))?;
        output.play().map_err(|error| format!("saída de som: {error}"))?;
        Ok((Self { _input: input, _output: output }, CallAudio { mic, speaker }))
    }
}
