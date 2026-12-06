//! What a call's microphone hears, cleaned before it goes to the other side.
//!
//! Without this, a call on loudspeakers has two faults. The microphone hears the speakers,
//! so the other side's voice goes back to them a moment later: an echo they hear of
//! themselves. And a loud voice runs past the top of the scale and is cut off flat: the
//! sound "bursts", and a cut sound is also an echo the other side's own canceller cannot
//! take out, so it comes back here.
//!
//! WebRTC's audio processing, in Rust (`sonora`), does what a phone does: it is told what
//! the speakers play, finds that sound in what the microphone hears and takes it out
//! (AEC3), lowers the steady noise, and evens the level of the voice, with a limiter that
//! bends the loud peaks instead of cutting them (AGC2). It works on blocks of 10 ms at the
//! call's rate, the same on the Mac and on Windows, with any device.
//!
//! `ZAPSPACE_CALL_RAW=1` turns it off, to hear the difference: only the soft limit stays.

use async_channel::{Receiver, Sender};
use sonora::config::{
    AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter, NoiseSuppression, NoiseSuppressionLevel,
};
use sonora::{AudioProcessing, Config, StreamConfig};
use zapspace_wa::CALL_RATE;

/// Samples in a block of the processing: 10 ms of the call's sound.
pub const BLOCK: usize = (CALL_RATE / 100) as usize;

/// One block of sound, from -1 to 1.
pub type Block = [f32; BLOCK];

/// Blocks of what the speakers played that may wait for the microphone's side: half a
/// second. The microphone takes them every 10 ms; more than this waiting means it has
/// stopped, and the newest are let go.
const PLAYED_WAITING: usize = 50;

/// Where the limit starts bending: about -2 dB of the top. Below it the sound is untouched.
const KNEE: f32 = 0.8;

/// A sample brought under the top of the scale without a hard edge: untouched up to the
/// knee, then bent smoothly towards 1, which it never reaches. A sound cut flat at the top
/// is heard as a burst and is an echo no canceller takes out; a bent one is only quieter.
pub fn soft_limit(sample: f32) -> f32 {
    let size = sample.abs();
    if size <= KNEE || size.is_nan() {
        return if size.is_nan() { 0.0 } else { sample };
    }
    let room = 1.0 - KNEE;
    (KNEE + room * ((size - KNEE) / room).tanh()).copysign(sample)
}

/// A sample from -1 to 1 as the call carries it.
pub fn to_i16(sample: f32) -> i16 {
    (soft_limit(sample) * 32_767.0).round() as i16
}

/// The speakers' end: what is played, block by block, for the canceller to know it.
pub struct Played {
    block: Block,
    filled: usize,
    out: Sender<Block>,
}

impl Played {
    /// One more sample of the call's sound that the speakers are about to play.
    pub fn push(&mut self, sample: f32) {
        self.block[self.filled] = sample;
        self.filled += 1;
        if self.filled == BLOCK {
            self.filled = 0;
            // A microphone that stopped taking them loses the newest: never wait here, this
            // runs where the speakers are fed.
            let _ = self.out.try_send(self.block);
        }
    }
}

/// The microphone's end: cleans each block it hears with what was played meanwhile.
pub struct Cleaner {
    /// `None` when the processing is turned off.
    processing: Option<Box<AudioProcessing>>,
    played: Receiver<Block>,
    heard: Block,
    /// Blocks that reached the top of the scale before any processing, and blocks in all:
    /// a microphone set too loud in the system is said once in the log.
    loud: u32,
    blocks: u32,
    warned: bool,
}

/// The two ends of the cleaning of a call: the speakers' and the microphone's.
pub fn pair(raw: bool) -> (Played, Cleaner) {
    let (out, played) = async_channel::bounded(PLAYED_WAITING);
    let processing = (!raw).then(|| Box::new(processing()));
    let cleaner = Cleaner { processing, played, heard: [0.0; BLOCK], loud: 0, blocks: 0, warned: false };
    (Played { block: [0.0; BLOCK], filled: 0, out }, cleaner)
}

/// Whether the user asked for the call's sound as it comes, with no processing.
pub fn raw_from_env() -> bool {
    std::env::var_os("ZAPSPACE_CALL_RAW").is_some_and(|value| !value.is_empty() && value != "0")
}

/// WebRTC's processing as a voice call wants it: one channel at the call's rate both ways.
fn processing() -> AudioProcessing {
    let stream = StreamConfig::new(CALL_RATE, 1);
    let config = Config {
        high_pass_filter: Some(HighPassFilter::default()),
        echo_canceller: Some(EchoCanceller::default()),
        noise_suppression: Some(NoiseSuppression { level: NoiseSuppressionLevel::Moderate, ..Default::default() }),
        gain_controller2: Some(GainController2 {
            // A quiet microphone is brought up, but not by as much as WebRTC would: a loud
            // room is not a voice. The loud one is held under the top by the limiter.
            adaptive_digital: Some(AdaptiveDigital { initial_gain_db: 6.0, max_gain_db: 30.0, ..Default::default() }),
            ..Default::default()
        }),
        ..Default::default()
    };
    AudioProcessing::builder().config(config).capture_config(stream).render_config(stream).build()
}

impl Cleaner {
    /// Cleans one block the microphone heard, in place. What was played before it is
    /// taken first, so the canceller knows the speakers' sound before it meets its echo.
    pub fn clean(&mut self, block: &mut Block) {
        self.watch_level(block);
        let Some(processing) = self.processing.as_mut() else {
            // Even raw, the played blocks are taken, so that they do not pile up.
            while self.played.try_recv().is_ok() {}
            return;
        };
        while let Ok(played) = self.played.try_recv() {
            let mut unused = [0.0; BLOCK];
            let _ = processing.process_render_f32(&[&played], &mut [&mut unused]);
        }
        self.heard = *block;
        if processing.process_capture_f32(&[&self.heard], &mut [&mut block[..]]).is_err() {
            // The format is fixed and right: this does not happen. If it did, the sound goes as
            // it was heard rather than not at all.
            *block = self.heard;
        }
    }

    /// Counts the blocks that reached the top of the scale; says once when many do.
    fn watch_level(&mut self, block: &Block) {
        self.blocks = self.blocks.saturating_add(1);
        if block.iter().any(|sample| sample.abs() >= 0.99) {
            self.loud = self.loud.saturating_add(1);
        }
        // After ten seconds, one block in twenty cut at the top is a microphone set too loud.
        if !self.warned && self.blocks >= 1000 && self.loud * 20 >= self.blocks {
            self.warned = true;
            tracing::warn!(
                loud = self.loud,
                blocks = self.blocks,
                "the microphone of the call reaches the top of its scale: its volume in the system is too high"
            );
        }
    }

    /// Whether the processing is on.
    #[cfg(test)]
    pub fn is_processing(&self) -> bool {
        self.processing.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_soft_limit_leaves_the_voice_alone_and_bends_the_peaks_under_the_top() {
        for sample in [0.0f32, 0.1, -0.5, 0.79, -0.8] {
            assert_eq!(soft_limit(sample), sample);
        }
        let mut before = 0.0;
        for step in 0..=4000 {
            let sample = step as f32 / 1000.0;
            let limited = soft_limit(sample);
            assert!(limited < 1.0 || sample > 2.0, "never the top: {sample} -> {limited}");
            assert!(limited <= 1.0);
            assert!(limited >= before, "it never turns back: {sample}");
            assert!(limited - before < 0.0011, "no step at the knee: {sample}");
            assert_eq!(soft_limit(-sample), -limited, "the same both ways");
            before = limited;
        }
        assert!(soft_limit(1.0) > 0.95, "a full voice stays loud");
        assert_eq!(soft_limit(f32::NAN), 0.0);
        assert_eq!(soft_limit(f32::INFINITY), 1.0);
    }

    #[test]
    fn samples_become_the_calls_without_wrapping_round() {
        assert_eq!(to_i16(0.0), 0);
        assert_eq!(to_i16(0.5), 16_384);
        assert_eq!(to_i16(-0.5), -16_384);
        assert!(to_i16(3.0) > 32_000, "past the top is the top, not the bottom");
        assert!(to_i16(-3.0) < -32_000 && to_i16(-3.0) > i16::MIN);
    }

    #[test]
    fn played_sound_reaches_the_microphones_side_in_blocks_and_never_piles_up() {
        let (mut played, cleaner) = pair(true);
        for index in 0..BLOCK * 2 + 5 {
            played.push(index as f32);
        }
        assert_eq!(cleaner.played.len(), 2);
        assert_eq!(cleaner.played.try_recv().unwrap()[BLOCK - 1], (BLOCK - 1) as f32);
        for _ in 0..BLOCK * (PLAYED_WAITING + 10) {
            played.push(0.0);
        }
        assert_eq!(cleaner.played.len(), PLAYED_WAITING, "a stopped microphone does not hold the speakers");
    }

    #[test]
    fn raw_sound_goes_as_it_was_heard() {
        let (mut played, mut cleaner) = pair(true);
        assert!(!cleaner.is_processing());
        for _ in 0..BLOCK * 3 {
            played.push(0.3);
        }
        let mut block = [0.25; BLOCK];
        cleaner.clean(&mut block);
        assert_eq!(block, [0.25; BLOCK]);
        assert!(cleaner.played.is_empty());
    }

    /// A sound like a voice: broad noise in syllables that come and go. (A few pure tones
    /// would not do: a canceller cannot tell one period of a tone from the next.)
    fn voice(seed: u32, len: usize) -> Vec<f32> {
        let mut state = seed;
        let mut smooth = 0.0;
        (0..len)
            .map(|index| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (state >> 8) as f32 / 16_777_216.0 - 0.5;
                // A little weight to the low end, as a voice has.
                smooth = 0.6 * smooth + noise;
                let t = index as f32 / CALL_RATE as f32;
                let syllable = (t * 3.0 + seed as f32).sin().abs();
                smooth * syllable * 0.3
            })
            .collect()
    }

    fn energy(samples: &[f32]) -> f32 {
        samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len().max(1) as f32
    }

    fn decibels(before: &[f32], after: &[f32]) -> f32 {
        10.0 * (energy(before) / energy(after).max(1e-12)).log10()
    }

    /// Runs `seconds` of a call through a cleaner: the other side says `far`, the room
    /// brings it back to the microphone 30 ms later at half its level, a little blurred,
    /// and the user says `near`. Gives what the microphone heard and what went, for the
    /// last two seconds.
    fn call(far: &[f32], near: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let (mut played, mut cleaner) = pair(false);
        assert!(cleaner.is_processing());
        let delay = 480;
        let tail = far.len() - 2 * CALL_RATE as usize;
        let (mut heard, mut went) = (Vec::new(), Vec::new());
        for (index, chunk) in far.as_chunks::<BLOCK>().0.iter().enumerate() {
            for &sample in chunk {
                played.push(sample);
            }
            let mut block = [0.0; BLOCK];
            for (at, value) in block.iter_mut().enumerate() {
                let now = index * BLOCK + at;
                let echo = |back: usize| now.checked_sub(back).map_or(0.0, |then| far[then]);
                *value = 0.5 * echo(delay) + 0.2 * echo(delay + 7) + near[now];
            }
            let before = block;
            cleaner.clean(&mut block);
            if index * BLOCK >= tail {
                heard.extend_from_slice(&before);
                went.extend_from_slice(&block);
            }
        }
        (heard, went)
    }

    #[test]
    fn the_echo_of_the_speakers_is_taken_out_of_what_the_microphone_hears() {
        let len = CALL_RATE as usize * 8;
        let (heard, went) = call(&voice(7, len), &vec![0.0; len]);
        let taken = decibels(&heard, &went);
        assert!(taken > 30.0, "the echo is at least 30 dB lower: only {taken:.1} dB");
    }

    #[test]
    fn the_users_own_voice_still_goes() {
        let len = CALL_RATE as usize * 8;
        let near = voice(3, len);
        let (heard, went) = call(&vec![0.0; len], &near);
        let change = decibels(&heard, &went).abs();
        assert!(change < 10.0, "the voice goes at about its level: {change:.1} dB off");
    }

    #[test]
    fn a_voice_too_loud_is_held_under_the_top_instead_of_cut() {
        let (_played, mut cleaner) = pair(false);
        let near: Vec<f32> = voice(3, CALL_RATE as usize * 4).iter().map(|sample| sample * 6.0).collect();
        assert!(near.iter().any(|sample| sample.abs() > 1.5), "it does go past the top");
        for chunk in near.as_chunks::<BLOCK>().0 {
            let mut block = *chunk;
            cleaner.clean(&mut block);
            assert!(block.iter().all(|sample| sample.abs() <= 1.0), "the limiter holds it at the scale");
            // And on its way to the call, under the top: nothing is cut flat.
            assert!(block.iter().all(|&sample| to_i16(sample).unsigned_abs() < 32_000));
        }
    }
}
