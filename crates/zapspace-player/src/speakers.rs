//! The speakers of the computer, through `cpal`, as the window opens them.

use std::any::Any;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};

use crate::deck::{Deck, lock};

/// How long the speakers are waited for. A Bluetooth headset may take seconds to wake up.
const PATIENCE: Duration = Duration::from_secs(4);

/// Opens the default speakers for `deck`. A thread holds them, and lets them go once what is
/// returned is dropped.
pub fn open(deck: Arc<Mutex<Deck>>) -> Option<Box<dyn Any>> {
    let (opened, ready) = channel();
    let (hold, held): (Sender<()>, Receiver<()>) = channel();
    std::thread::spawn(move || {
        let stream = stream(deck);
        if opened.send(stream.is_some()).is_ok() && stream.is_some() {
            // Ends when the other side is dropped.
            let _ = held.recv();
        }
    });
    ready.recv_timeout(PATIENCE).unwrap_or(false).then(|| Box::new(hold) as Box<dyn Any>)
}

fn stream(deck: Arc<Mutex<Deck>>) -> Option<cpal::Stream> {
    let device = cpal::default_host().default_output_device()?;
    let config = device.default_output_config().ok()?;
    let (channels, rate) = (usize::from(config.channels()).max(1), config.sample_rate().0);
    let lost = deck.clone();
    let failed = move |_| lock(&lost).lose();
    let options = config.config();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &options,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                fill(&deck, data, channels, rate, info, |value| value)
            },
            failed,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream(
            &options,
            move |data: &mut [i16], info: &cpal::OutputCallbackInfo| {
                fill(&deck, data, channels, rate, info, |value| (value * 32_767.0) as i16);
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

fn fill<T: Copy>(
    deck: &Mutex<Deck>,
    data: &mut [T],
    channels: usize,
    rate: u32,
    info: &cpal::OutputCallbackInfo,
    convert: impl Fn(f32) -> T,
) {
    let stamp = info.timestamp();
    let later = stamp.playback.duration_since(&stamp.callback).unwrap_or_default().min(Duration::from_secs(1));
    let mut places = data.chunks_mut(channels);
    let count = places.len();
    lock(deck).fill(count, rate, Instant::now() + later, |[left, right]| {
        if let Some(place) = places.next() {
            // Only the two in front sound, of speakers all around.
            place.fill(convert(0.0));
            match place {
                [one] => *one = convert((left + right) / 2.0),
                [one, two, ..] => (*one, *two) = (convert(left), convert(right)),
                [] => {}
            }
        }
    });
}
