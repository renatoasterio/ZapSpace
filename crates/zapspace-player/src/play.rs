//! Playing: the pictures of a film handed over when their time comes, its sound kept ahead
//! of the speakers, and the window's orders followed.

use std::any::Any;
use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::deck::{Clock, Deck, Frame, lock};

/// "ZFLM", as the window reads it.
const MARK: u32 = 0x4D4C_465A;
/// How much sound is kept ready, in seconds.
const READY: f64 = 1.0;
/// A film whose pictures all come late still shows one this often.
const AT_LEAST: Duration = Duration::from_millis(200);
/// A picture that stays is handed over again this often: the line of time moves with it.
const AGAIN: Duration = Duration::from_millis(250);
/// The longest it goes without looking at the orders.
const LOOK: Duration = Duration::from_millis(10);
/// Times are given in fractions: two this close, in seconds, are the same.
const ROUNDED: f64 = 0.001;
/// How many times speakers that went away are looked for again.
const TRIES: u32 = 3;

/// A picture of the film: when it is shown and for how long, in seconds.
pub struct Shown<P> {
    pub at: f64,
    pub lasts: f64,
    pub what: P,
}

/// A stretch of the film's sound, and when it starts, in seconds.
pub struct Heard {
    pub at: f64,
    pub rate: u32,
    pub frames: Vec<Frame>,
}

/// One moment of a sound of any number of channels, on two sides. Of more than two, the third
/// (the voices, in front) goes to both.
pub fn two_sides(channels: &[f32]) -> Frame {
    match channels {
        [] => [0.0; 2],
        [one] => [*one; 2],
        [left, right] => [*left, *right],
        [left, right, middle, ..] => [(left + middle * 0.7) / 1.7, (right + middle * 0.7) / 1.7],
    }
}

/// What a film is read from. An error is a file that cannot be read any further.
pub trait Source {
    type Picture;
    /// How long the film is, in milliseconds; 0 when it does not say.
    fn lasts_ms(&self) -> u32;
    fn has_sound(&self) -> bool;
    /// Its sound is not going to be asked for.
    fn without_sound(&mut self);
    /// The next picture; `None` after the last.
    fn picture(&mut self) -> Result<Option<Shown<Self::Picture>>, ()>;
    /// The next stretch of sound; `None` after the last.
    fn sound(&mut self) -> Result<Option<Heard>, ()>;
    /// Goes to a point, in seconds, or to a little before it.
    fn go(&mut self, to: f64) -> Result<(), ()>;
    /// Draws a picture no bigger than `room`: its size, and its pixels in `into`.
    fn draw(&mut self, picture: &Self::Picture, room: [u32; 2], into: &mut Vec<u8>) -> Option<(usize, usize)>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Order {
    Hold,
    GoOn,
    Mute(bool),
    Seek(u32),
    /// In hundredths.
    Speed(u32),
    Leave,
}

fn read_order(from: &mut impl Read) -> Option<Order> {
    loop {
        let mut letter = [0u8];
        from.read_exact(&mut letter).ok()?;
        let mut number = || {
            let mut bytes = [0u8; 4];
            from.read_exact(&mut bytes).ok().map(|()| u32::from_le_bytes(bytes))
        };
        return Some(match letter[0] {
            b'p' => Order::Hold,
            b'r' => Order::GoOn,
            b'm' => Order::Mute(true),
            b'u' => Order::Mute(false),
            b's' => Order::Seek(number()?),
            b'v' => Order::Speed(number()?),
            b'q' => Order::Leave,
            _ => continue,
        });
    }
}

/// Reads the window's orders on a thread of its own. The end of them is an order to leave.
pub fn orders(mut from: impl Read + Send + 'static) -> Receiver<Order> {
    let (tell, told) = channel();
    std::thread::spawn(move || {
        while let Some(order) = read_order(&mut from) {
            if tell.send(order).is_err() {
                return;
            }
        }
        let _ = tell.send(Order::Leave);
    });
    told
}

/// Opens the speakers for a deck. They play for as long as what is returned is held.
pub type Speakers = Box<dyn FnMut(Arc<Mutex<Deck>>) -> Option<Box<dyn Any>>>;

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The film came to its end.
    Over,
    /// The window said to leave, or went away.
    Left,
    /// The file could not be read.
    Failed,
}

pub struct Player<S: Source, W: Write> {
    source: S,
    out: W,
    room: [u32; 2],
    speakers: Option<Speakers>,
    /// The speakers, open.
    open: Option<Box<dyn Any>>,
    tries: u32,
    clock: Clock,
    speed: f32,
    held: bool,
    /// The picture that waits for its time.
    next: Option<Shown<S::Picture>>,
    pictures_over: bool,
    sound_over: bool,
    /// When the last picture ends.
    ends: f64,
    /// The last picture handed over, and when.
    pixels: Vec<u8>,
    size: (usize, usize),
    handed: Instant,
}

impl<S: Source, W: Write> Player<S, W> {
    /// Without `speakers` the film plays with no sound.
    pub fn new(mut source: S, out: W, room: [u32; 2], speakers: Option<Speakers>) -> Self {
        let speakers = speakers.filter(|_| source.has_sound());
        let clock = if speakers.is_some() {
            Clock::Heard(Arc::new(Mutex::new(Deck::new())))
        } else {
            source.without_sound();
            Clock::Wall { at: 0.0, since: None, speed: 1.0 }
        };
        Self {
            source,
            out,
            room,
            speakers,
            open: None,
            tries: TRIES,
            clock,
            speed: 1.0,
            held: false,
            next: None,
            pictures_over: false,
            sound_over: false,
            ends: 0.0,
            pixels: Vec::new(),
            size: (0, 0),
            handed: Instant::now(),
        }
    }

    pub fn run(mut self, from_ms: u32, orders: &Receiver<Order>) -> End {
        match self.play(from_ms, orders) {
            Ok(end) | Err(end) => end,
        }
    }

    fn play(&mut self, from_ms: u32, orders: &Receiver<Order>) -> Result<End, End> {
        // The first picture is shown before the speakers are asked for: they may take a while.
        self.go(f64::from(from_ms) / 1000.0, from_ms > 0)?;
        self.open_speakers()?;
        self.clock.run(!self.held);
        loop {
            self.obey(orders)?;
            if self.clock.is_lost() {
                self.find_speakers()?;
            }
            self.keep_sound_ready()?;
            let now = self.clock.now();
            self.show_until(now)?;
            if !self.held && self.is_over(now) {
                self.header((0, 0), self.length())?;
                return Ok(End::Over);
            }
            let wait = self.next.as_ref().map_or(LOOK, |next| {
                Duration::from_secs_f64(((next.at - now) / f64::from(self.speed)).clamp(0.001, LOOK.as_secs_f64()))
            });
            std::thread::sleep(if self.held { LOOK } else { wait });
        }
    }

    /// Follows what the window ordered since the last look. Of many points to go to, as a
    /// drag along the line of time gives, only the last is gone to.
    fn obey(&mut self, orders: &Receiver<Order>) -> Result<(), End> {
        let mut to = None;
        loop {
            match orders.try_recv() {
                Ok(Order::Hold) => {
                    self.held = true;
                    self.clock.run(false);
                }
                Ok(Order::GoOn) => {
                    self.held = false;
                    self.clock.run(true);
                }
                Ok(Order::Mute(muted)) => self.clock.mute(muted),
                Ok(Order::Seek(ms)) => to = Some(ms),
                Ok(Order::Speed(hundredths)) => {
                    self.speed = hundredths.clamp(25, 400) as f32 / 100.0;
                    self.clock.set_speed(self.speed);
                }
                Ok(Order::Leave) | Err(TryRecvError::Disconnected) => return Err(End::Left),
                Err(TryRecvError::Empty) => break,
            }
        }
        if let Some(ms) = to {
            let ms = if self.source.lasts_ms() > 0 { ms.min(self.source.lasts_ms()) } else { ms };
            self.go(f64::from(ms) / 1000.0, true)?;
            self.clock.run(!self.held);
        }
        Ok(())
    }

    /// Stands at a point of the film, in seconds, and shows its picture, even while held.
    fn go(&mut self, to: f64, moved: bool) -> Result<(), End> {
        self.clock.hold_at(to);
        let mut standing = None;
        // Past its last whole picture a file may have nothing to give: it is read from further back.
        for back in [0.0, 2.0, 10.0, f64::INFINITY] {
            if moved && self.source.go((to - back).max(0.0)).is_err() {
                continue;
            }
            (self.pictures_over, self.sound_over, self.next) = (false, false, None);
            // The film is read from a whole picture before the point: up to it, none is shown.
            while let Some(picture) = self.picture()? {
                let passed = picture.at + picture.lasts <= to + ROUNDED;
                standing = Some(picture);
                if !passed {
                    break;
                }
            }
            if standing.is_some() || !moved {
                break;
            }
        }
        if let Some(picture) = standing {
            self.hand(&picture, to)?;
        } else if self.size == (0, 0) {
            return Err(End::Failed);
        }
        self.keep_sound_ready()
    }

    /// The next picture, and when the film ends with it.
    fn picture(&mut self) -> Result<Option<Shown<S::Picture>>, End> {
        if self.pictures_over {
            return Ok(None);
        }
        let picture = self.source.picture().map_err(|()| End::Failed)?;
        match &picture {
            Some(picture) => self.ends = picture.at + picture.lasts,
            None => self.pictures_over = true,
        }
        Ok(picture)
    }

    /// Hands over the newest picture whose time has come. One that is already late when the
    /// next is due too is skipped: the pictures keep up with the sound.
    fn show_until(&mut self, now: f64) -> Result<(), End> {
        if self.next.is_none() {
            self.next = self.picture()?;
        }
        while let Some(due) = self.next.take_if(|next| next.at <= now) {
            self.next = self.picture()?;
            let late = self.next.as_ref().is_some_and(|next| next.at <= now);
            if !late || self.handed.elapsed() > AT_LEAST {
                self.hand(&due, now)?;
            }
        }
        if !self.held && self.handed.elapsed() > AGAIN {
            self.header(self.size, now)?;
            self.out.write_all(&self.pixels).and_then(|()| self.out.flush()).map_err(|_| End::Left)?;
            self.handed = Instant::now();
        }
        Ok(())
    }

    fn hand(&mut self, picture: &Shown<S::Picture>, at: f64) -> Result<(), End> {
        self.size = self.source.draw(&picture.what, self.room, &mut self.pixels).ok_or(End::Failed)?;
        self.header(self.size, at)?;
        // Nobody reads any more: the window went away.
        self.out.write_all(&self.pixels).and_then(|()| self.out.flush()).map_err(|_| End::Left)?;
        self.handed = Instant::now();
        Ok(())
    }

    /// How long the film is, in seconds.
    fn length(&self) -> f64 {
        match self.source.lasts_ms() {
            0 => self.ends,
            ms => f64::from(ms) / 1000.0,
        }
    }

    fn header(&mut self, size: (usize, usize), at: f64) -> Result<(), End> {
        let millis = |seconds: f64| (seconds * 1000.0).round().clamp(0.0, 4e9) as u32;
        let (at, lasts) = (millis(at.min(self.length())), millis(self.length()));
        let words = [MARK, size.0 as u32, size.1 as u32, at, lasts];
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        self.out.write_all(&bytes).and_then(|()| self.out.flush()).map_err(|_| End::Left)
    }

    fn keep_sound_ready(&mut self) -> Result<(), End> {
        let Clock::Heard(deck) = &self.clock else { return Ok(()) };
        while !self.sound_over && lock(deck).ahead() < READY * f64::from(self.speed.max(1.0)) {
            // A sound that breaks off does not take the pictures with it.
            match self.source.sound() {
                Ok(Some(heard)) => lock(deck).push(heard.at, heard.rate, heard.frames),
                Ok(None) | Err(()) => {
                    lock(deck).finish();
                    self.sound_over = true;
                }
            }
        }
        Ok(())
    }

    fn is_over(&self, now: f64) -> bool {
        let heard = match &self.clock {
            Clock::Heard(deck) => self.sound_over && lock(deck).ahead() <= 0.0,
            // What is not heard is waited for all the same: the film is as long as it says.
            Clock::Wall { .. } => now >= self.length(),
        };
        self.pictures_over && self.next.is_none() && now >= self.ends && heard
    }

    /// Opens the speakers. A computer without any plays the film without its sound.
    fn open_speakers(&mut self) -> Result<(), End> {
        let (Some(speakers), Clock::Heard(deck)) = (&mut self.speakers, &self.clock) else { return Ok(()) };
        self.open = speakers(deck.clone());
        if self.open.is_none() {
            let at = self.clock.now();
            self.clock = Clock::Wall { at, since: None, speed: self.speed };
            self.source.without_sound();
        }
        Ok(())
    }

    /// The speakers went away (a headset taken off): the film goes on in the ones there are.
    fn find_speakers(&mut self) -> Result<(), End> {
        let at = self.clock.now();
        self.open = None;
        let mut clock = Clock::Heard(Arc::new(Mutex::new(Deck::new())));
        clock.set_speed(self.speed);
        clock.hold_at(at);
        self.clock = clock;
        if self.tries == 0 {
            self.speakers = Some(Box::new(|_| None));
        }
        self.tries = self.tries.saturating_sub(1);
        self.open_speakers()?;
        self.go(at, true)?;
        self.clock.run(!self.held);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A film of ten pictures a second, each of one pixel that says its number.
    struct Reel {
        count: u32,
        at: u32,
        heard: u32,
        broken: bool,
        loud: bool,
    }

    impl Reel {
        fn new(count: u32) -> Self {
            Self { count, at: 0, heard: 0, broken: false, loud: false }
        }
    }

    impl Source for Reel {
        type Picture = u32;

        fn lasts_ms(&self) -> u32 {
            self.count * 100
        }

        fn has_sound(&self) -> bool {
            self.loud
        }

        fn without_sound(&mut self) {
            self.loud = false;
        }

        fn picture(&mut self) -> Result<Option<Shown<u32>>, ()> {
            if self.broken {
                return Err(());
            }
            let number = self.at;
            self.at += 1;
            Ok((number < self.count).then(|| Shown { at: f64::from(number) / 10.0, lasts: 0.1, what: number }))
        }

        fn sound(&mut self) -> Result<Option<Heard>, ()> {
            assert!(self.loud, "a sound nobody hears is not asked for");
            let number = self.heard;
            self.heard += 1;
            let frames = vec![[1.0; 2]; 100];
            Ok((number < self.count).then(|| Heard { at: f64::from(number) / 10.0, rate: 1_000, frames }))
        }

        /// Whole pictures come one in five.
        fn go(&mut self, to: f64) -> Result<(), ()> {
            self.at = (to * 10.0) as u32 / 5 * 5;
            self.heard = self.at;
            Ok(())
        }

        fn draw(&mut self, picture: &u32, _: [u32; 2], into: &mut Vec<u8>) -> Option<(usize, usize)> {
            *into = picture.to_le_bytes().to_vec();
            Some((1, 1))
        }
    }

    /// Everything handed over: the picture's number (none for the end), and the two times.
    fn handed(bytes: &[u8]) -> Vec<(Option<u32>, u32, u32)> {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let (mut at, mut all) = (0, Vec::new());
        while at < bytes.len() {
            assert_eq!(word(at), MARK);
            let shown = word(at + 4) > 0;
            all.push((shown.then(|| word(at + 20)), word(at + 12), word(at + 16)));
            at += if shown { 24 } else { 20 };
        }
        all
    }

    fn play(reel: Reel, from: u32, speakers: Option<Speakers>, orders: &Receiver<Order>) -> (End, Vec<u8>) {
        let mut out = Vec::new();
        let end = Player::new(reel, &mut out, [9, 9], speakers).run(from, orders);
        (end, out)
    }

    #[test]
    fn every_picture_comes_at_its_time_and_then_the_end() {
        let (_window, orders) = channel();
        let started = Instant::now();
        let (end, out) = play(Reel::new(4), 0, None, &orders);
        assert_eq!(end, End::Over);
        assert!(started.elapsed() >= Duration::from_millis(400));
        let all = handed(&out);
        assert_eq!(all.last(), Some(&(None, 400, 400)));
        // A busy machine may skip some, and never puts one before its time.
        for (number, at, lasts) in &all[..all.len() - 1] {
            assert!(*at >= number.unwrap() * 100, "{all:?}");
            assert_eq!(*lasts, 400);
        }
        assert!(all[..all.len() - 1].is_sorted_by_key(|(number, ..)| *number));
    }

    #[test]
    fn a_film_starts_at_the_very_picture_it_is_asked_for() {
        let (_window, orders) = channel();
        let (end, out) = play(Reel::new(10), 850, None, &orders);
        assert_eq!(end, End::Over);
        assert_eq!(handed(&out)[0], (Some(8), 850, 1000));
        // Past the last picture, the last is shown.
        let (_, out) = play(Reel::new(10), 1000, None, &orders);
        assert_eq!(handed(&out)[0].0, Some(9));
    }

    #[test]
    fn orders_hold_move_and_let_go_and_only_the_last_point_of_a_drag_counts() {
        let (window, orders) = channel();
        for order in [Order::Hold, Order::Seek(100), Order::Seek(5_200), Order::Seek(3_300)] {
            window.send(order).unwrap();
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            window.send(Order::Leave).unwrap();
        });
        let (end, out) = play(Reel::new(60), 0, None, &orders);
        assert_eq!(end, End::Left);
        assert_eq!(handed(&out), [(Some(0), 0, 6000), (Some(33), 3300, 6000)], "held: nothing else moves");
    }

    #[test]
    fn a_faster_film_ends_sooner() {
        let (window, orders) = channel();
        window.send(Order::Speed(400)).unwrap();
        let started = Instant::now();
        assert_eq!(play(Reel::new(20), 0, None, &orders).0, End::Over);
        let took = started.elapsed();
        assert!((400..1_500).contains(&took.as_millis()), "{took:?}");
    }

    #[test]
    fn with_sound_the_pictures_follow_the_speakers() {
        let (_window, orders) = channel();
        // Speakers that take the sound twice as fast as the clock goes: the film follows them.
        let speakers: Speakers = Box::new(|deck| {
            std::thread::spawn(move || {
                for _ in 0..200 {
                    lock(&deck).fill(20, 1_000, Instant::now(), |_| {});
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            Some(Box::new(()))
        });
        let (end, out) = play(Reel { loud: true, ..Reel::new(10) }, 0, Some(speakers), &orders);
        assert_eq!(end, End::Over);
        assert_eq!(handed(&out).last(), Some(&(None, 1000, 1000)));
    }

    #[test]
    fn without_speakers_a_film_plays_by_the_clock() {
        let (_window, orders) = channel();
        let (end, out) = play(Reel { loud: true, ..Reel::new(3) }, 0, Some(Box::new(|_| None)), &orders);
        assert_eq!(end, End::Over);
        assert_eq!(handed(&out).last(), Some(&(None, 300, 300)));
    }

    #[test]
    fn speakers_that_go_away_are_looked_for_and_the_film_goes_on() {
        let (_window, orders) = channel();
        let mut asked = 0;
        let speakers: Speakers = Box::new(move |deck| {
            asked += 1;
            if asked > 1 {
                return None;
            }
            lock(&deck).lose();
            Some(Box::new(()))
        });
        let (end, out) = play(Reel { loud: true, ..Reel::new(3) }, 0, Some(speakers), &orders);
        assert_eq!(end, End::Over);
        assert_eq!(handed(&out).last(), Some(&(None, 300, 300)));
    }

    #[test]
    fn a_film_that_cannot_be_read_fails_and_a_window_that_left_ends_it() {
        let (window, orders) = channel();
        assert_eq!(play(Reel { broken: true, ..Reel::new(3) }, 0, None, &orders), (End::Failed, vec![]));
        assert_eq!(play(Reel::new(0), 0, None, &orders).0, End::Failed);
        drop(window);
        assert_eq!(play(Reel::new(3), 0, None, &orders).0, End::Left);
    }

    #[test]
    fn every_number_of_channels_is_brought_to_two() {
        assert_eq!(two_sides(&[0.5]), [0.5; 2]);
        assert_eq!(two_sides(&[0.5, -0.5]), [0.5, -0.5]);
        let around = two_sides(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        assert!(around[0] > 0.4 && around[0] == around[1]);
    }

    #[test]
    fn orders_are_read_as_the_window_writes_them() {
        let mut bytes = b"p?rs".to_vec();
        bytes.extend(1_500u32.to_le_bytes());
        bytes.push(b'v');
        bytes.extend(150u32.to_le_bytes());
        bytes.extend(b"mus\x01");
        let told = orders(std::io::Cursor::new(bytes));
        let all: Vec<Order> = told.iter().collect();
        let expected = [Order::Hold, Order::GoOn, Order::Seek(1_500), Order::Speed(150)];
        assert_eq!(all[..4], expected);
        assert_eq!(all[4..], [Order::Mute(true), Order::Mute(false), Order::Leave]);
    }
}
