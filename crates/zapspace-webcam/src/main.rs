//! zapspace-webcam: the pictures of a video call, on a system without the Mac's helper.
//!
//!   zapspace-webcam [--pretend]
//!
//! It speaks exactly what `helper/camera.swift` speaks on the Mac (see there, and
//! `sight.rs` in the window), so the window runs one or the other the same way: it opens
//! the camera (Video4Linux2 on Linux, Media Foundation on Windows), encodes what it sees as H.264 with OpenH264, writes each
//! encoded picture out with a small mirrored copy for the user, and decodes the other
//! side's pictures it is given.
//!
//! Out (little-endian u32: the mark "ZCAM", a kind, three numbers; then what the kind says):
//!
//!   1  an encoded picture: its length, 1 when it stands alone, when it was taken (90 kHz)
//!   2  a picture of the other side: width, height, quarter turns | place << 8; BGRA pixels
//!   3  the camera's own picture, small and mirrored: width, height, 0; BGRA pixels
//!   4  a notice: 1 the camera may not be used, 2 there is no camera, 3 the decoder needs a
//!      whole picture, 4 the encoder could not be made
//!
//! In (one byte, a little-endian u32 length, then): `D` turns | place << 2 and an access
//! unit; `X` a place whose decoder is let go; `K` the next picture is to stand alone;
//! `C` 1 opens the camera, 0 closes it; `Q` leave. When the input closes it leaves too.
//!
//! It opens no window, reads no file but the camera and writes nowhere but its output.

mod camera;
mod codec;
mod pixels;

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use crate::camera::Order;
use crate::pixels::Planar;

const MARK: u32 = 0x4D41_435A;
/// The most places of a group call whose pictures are decoded at once.
const PLACES: u8 = 8;
/// No order is longer than this.
const LONGEST: usize = 8 << 20;

/// The standard output, shared by the camera's thread and the decoders.
struct Out<W: Write> {
    to: Mutex<W>,
}

impl<W: Write> Out<W> {
    /// Writes one thing out. `false` when nobody reads any more.
    fn send(&self, kind: u32, a: u32, b: u32, c: u32, payload: &[u8]) -> bool {
        let header: Vec<u8> = [MARK, kind, a, b, c].iter().flat_map(|word| word.to_le_bytes()).collect();
        let mut to = self.to.lock().unwrap_or_else(PoisonError::into_inner);
        to.write_all(&header).and_then(|()| to.write_all(payload)).and_then(|()| to.flush()).is_ok()
    }

    fn notice(&self, code: u32) -> bool {
        self.send(4, code, 0, 0, &[])
    }
}

/// What the camera's thread does with each picture: a small mirrored copy for the user
/// (every other picture is enough), and the picture encoded for the call.
struct Taker<W: Write> {
    out: Arc<Out<W>>,
    encoder: codec::Encoder,
    whole: Arc<AtomicBool>,
    started: Instant,
    count: u64,
}

impl<W: Write> Taker<W> {
    fn take(&mut self, picture: &Planar, at: Instant) -> bool {
        self.count += 1;
        if self.count % 2 == 1
            && let Some((w, h, pixels)) = pixels::to_bgra(picture.planes(), picture.width, picture.height, 240, true)
            && !self.out.send(3, w as u32, h as u32, 0, &pixels)
        {
            return false;
        }
        let whole = self.whole.swap(false, Ordering::Relaxed);
        match self.encoder.encode(picture, whole) {
            Ok(Some(encoded)) => {
                // When it was taken, on the 90 kHz clock a call counts pictures by.
                let stamp = (at.duration_since(self.started).as_micros() * 9 / 100) as u32;
                self.out.send(1, encoded.unit.len() as u32, u32::from(encoded.whole), stamp, &encoded.unit)
            }
            Ok(None) => true,
            Err(()) => self.out.notice(4),
        }
    }
}

/// Reads one order: its letter and what comes with it. `None` at the end of the input.
fn read_order(from: &mut impl Read) -> Option<(u8, Vec<u8>)> {
    let mut header = [0u8; 5];
    from.read_exact(&mut header).ok()?;
    let length = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if length > LONGEST {
        return None;
    }
    let mut payload = vec![0u8; length];
    from.read_exact(&mut payload).ok()?;
    Some((header[0], payload))
}

/// Follows the window's orders until it says to leave or goes away.
fn obey<W: Write>(mut orders: impl Read, out: &Out<W>, whole: &AtomicBool, camera: &Sender<Order>) {
    let mut decoders: HashMap<u8, codec::Decoder> = HashMap::new();
    while let Some((letter, payload)) = read_order(&mut orders) {
        match letter {
            b'D' if payload.len() > 1 => {
                let (turns, place) = (payload[0] & 3, payload[0] >> 2);
                if place > PLACES {
                    continue;
                }
                let decoder = decoders.entry(place).or_insert_with(codec::Decoder::new);
                // The pictures of a group are drawn small, side by side.
                let most = if place == 0 { 960 } else { 480 };
                let sent = match decoder.feed(&payload[1..], most) {
                    Ok(Some(picture)) => out.send(
                        2,
                        picture.width as u32,
                        picture.height as u32,
                        u32::from(turns) | u32::from(place) << 8,
                        &picture.pixels,
                    ),
                    Ok(None) | Err(false) => true,
                    Err(true) => out.notice(3),
                };
                if !sent {
                    return;
                }
            }
            b'X' => {
                if let Some(place) = payload.first() {
                    decoders.remove(place);
                }
            }
            b'K' => whole.store(true, Ordering::Relaxed),
            b'C' => {
                let _ = camera.send(if payload.first() == Some(&1) { Order::Open } else { Order::Close });
            }
            b'Q' => return,
            _ => {}
        }
    }
}

/// Runs the helper on these ends. Returns when the window says to leave or goes away;
/// the camera is let go before it returns. `gone` is what happens when nobody reads the
/// pictures any more (the program leaves).
fn serve<W: Write + Send + 'static>(pretend: bool, orders: impl Read, out: W, gone: fn()) {
    let out = Arc::new(Out { to: Mutex::new(out) });
    let whole = Arc::new(AtomicBool::new(true));
    let (camera, heard) = channel();
    let mut taker = Taker {
        out: out.clone(),
        encoder: codec::Encoder::new(),
        whole: whole.clone(),
        started: Instant::now(),
        count: 0,
    };
    let told = out.clone();
    let worker = std::thread::spawn(move || {
        camera::run(
            pretend,
            &heard,
            |picture, at| {
                if !taker.take(&picture, at) {
                    gone();
                }
            },
            |trouble| {
                told.notice(match trouble {
                    camera::Trouble::Denied => 1,
                    camera::Trouble::NoCamera => 2,
                });
            },
        );
    });
    obey(orders, &out, &whole, &camera);
    drop(camera);
    let _ = worker.join();
}

fn main() {
    let pretend = std::env::args().skip(1).any(|arg| arg == "--pretend");
    serve(pretend, io::stdin().lock(), io::stdout(), || std::process::exit(0));
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// A writer the test can read back.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    type Thing = (u32, u32, u32, u32, Vec<u8>);

    /// Everything written out, one (kind, a, b, c, payload) at a time.
    fn things(bytes: &[u8]) -> Vec<Thing> {
        let mut found = Vec::new();
        let mut at = 0;
        while at + 20 <= bytes.len() {
            assert_eq!(word(bytes, at), MARK);
            let (kind, a, b, c) =
                (word(bytes, at + 4), word(bytes, at + 8), word(bytes, at + 12), word(bytes, at + 16));
            at += 20;
            let length = match kind {
                1 => a as usize,
                2 | 3 => (a * b * 4) as usize,
                _ => 0,
            };
            found.push((kind, a, b, c, bytes[at..at + length].to_vec()));
            at += length;
        }
        found
    }

    fn order(letter: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![letter];
        bytes.extend((payload.len() as u32).to_le_bytes());
        bytes.extend(payload);
        bytes
    }

    /// Orders that come slowly: nothing for a while, then a `Q`.
    struct Later(Option<std::time::Duration>, Cursor<Vec<u8>>);

    impl Read for Later {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            if let Some(wait) = self.0.take() {
                std::thread::sleep(wait);
            }
            self.1.read(into)
        }
    }

    #[test]
    fn made_up_pictures_go_out_encoded_and_come_back_decoded() {
        // First, what the camera sends for a moment.
        let out = Shared::default();
        let wait = Later(Some(std::time::Duration::from_millis(800)), Cursor::new(order(b'Q', &[])));
        serve(true, wait, out.clone(), || panic!("the test reads everything"));
        let sent = things(&out.0.lock().unwrap());
        let encoded: Vec<&Thing> = sent.iter().filter(|thing| thing.0 == 1).collect();
        let mine: Vec<&Thing> = sent.iter().filter(|thing| thing.0 == 3).collect();
        assert!(encoded.len() >= 5, "{} pictures in 800 ms", encoded.len());
        assert_eq!(encoded[0].2, 1, "the first stands alone");
        assert!(encoded[1..].iter().all(|thing| thing.2 == 0));
        assert!(encoded.windows(2).all(|pair| pair[1].3 > pair[0].3), "the clock moves on");
        assert!(!mine.is_empty());
        assert_eq!((mine[0].1, mine[0].2), (213, 160), "the user's own, small");

        // Then the same pictures given back, as the other side's.
        let mut orders = order(b'C', &[0]);
        for thing in &encoded {
            let mut payload = vec![1 | 2 << 2]; // one quarter turn, place 2
            payload.extend(&thing.4);
            orders.extend(order(b'D', &payload));
        }
        let back = Shared::default();
        serve(true, Cursor::new(orders), back.clone(), || panic!("the test reads everything"));
        let theirs: Vec<Thing> = things(&back.0.lock().unwrap()).into_iter().filter(|thing| thing.0 == 2).collect();
        assert_eq!(theirs.len(), encoded.len(), "every picture decoded");
        assert_eq!((theirs[0].1, theirs[0].2), (320, 240), "a place of a group is drawn small");
        assert_eq!(theirs[0].3, 1 | 2 << 8);
    }

    #[test]
    fn a_picture_that_does_not_stand_alone_first_asks_for_one() {
        let out = Shared::default();
        let decoders = Out { to: Mutex::new(out.clone()) };
        let mut orders = order(b'D', &[0, 0, 0, 0, 1, 0x41, 0x9a, 0x02]);
        orders.extend(order(b'K', &[]));
        let whole = AtomicBool::new(false);
        let (camera, _heard) = channel();
        obey(Cursor::new(orders), &decoders, &whole, &camera);
        let notices: Vec<Thing> = things(&out.0.lock().unwrap()).into_iter().filter(|thing| thing.0 == 4).collect();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].1, 3);
        assert!(whole.load(Ordering::Relaxed), "K asks for a whole picture of the camera");
    }

    #[test]
    fn an_order_longer_than_any_is_the_end() {
        let mut bytes = vec![b'D'];
        bytes.extend(((LONGEST + 1) as u32).to_le_bytes());
        assert!(read_order(&mut bytes.as_slice()).is_none());
        assert_eq!(read_order(&mut order(b'K', &[]).as_slice()), Some((b'K', vec![])));
    }
}
