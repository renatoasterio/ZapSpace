//! The sound of a film on its way to the speakers, and the clock the pictures follow.
//!
//! The speakers take samples at their own pace, which is not quite the computer's: what a
//! film shows is what is heard at that moment, so with sound the time of the film is the
//! time of the sample being heard ([`Deck::now`]). A film without sound, or a computer
//! without speakers, goes by the computer's clock ([`Clock`]).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// One moment of sound, left and right.
pub type Frame = [f32; 2];

/// Two stretches of sound this close, in seconds, follow each other: the difference is only
/// how their times were rounded.
const TOUCHING: f64 = 0.03;
/// The longest silence put between two stretches of sound, in seconds.
const LONGEST_GAP: f64 = 60.0;
/// The speakers are taken for gone when they ask for nothing for this long.
const DEAF: Duration = Duration::from_secs(2);

/// `frames` recorded at `from` a second, brought to `to` a second by drawing a line between
/// neighbours.
pub fn at_rate(from: u32, to: u32, frames: Vec<Frame>) -> Vec<Frame> {
    if from == to || from == 0 || to == 0 || frames.is_empty() {
        return frames;
    }
    let count = (frames.len() as u64 * u64::from(to) / u64::from(from)) as usize;
    let last = frames.len() - 1;
    (0..count)
        .map(|n| {
            let place = n as f64 * f64::from(from) / f64::from(to);
            let (before, part) = (place as usize, place.fract() as f32);
            let (one, two) = (frames[before.min(last)], frames[(before + 1).min(last)]);
            [one[0] + (two[0] - one[0]) * part, one[1] + (two[1] - one[1]) * part]
        })
        .collect()
}

pub struct Deck {
    /// What is waiting to be heard and a little of what was; the first is number `first`.
    frames: VecDeque<Frame>,
    first: i64,
    rate: u32,
    /// The time of the film at frame number 0.
    start: f64,
    /// The frame taken next.
    at: f64,
    /// No more sound comes.
    over: bool,
    running: bool,
    muted: bool,
    speed: f32,
    pacer: Pacer,
    /// The two frames the next one for the speakers is between, and how far between them.
    before: Frame,
    after: Frame,
    between: f64,
    /// The time of the film at the start of the last stretch the speakers took, when that
    /// is heard, and how long it lasts.
    anchor: Option<(f64, Instant, f64)>,
    /// The latest time told: it never goes back by itself.
    told: f64,
    /// When the speakers last asked for sound, or started to be waited for.
    asked: Instant,
    lost: bool,
}

impl Deck {
    pub fn new() -> Self {
        Self {
            frames: VecDeque::new(),
            first: 0,
            rate: 0,
            start: 0.0,
            at: 0.0,
            over: false,
            running: false,
            muted: false,
            speed: 1.0,
            pacer: Pacer::new(48_000),
            before: [0.0; 2],
            after: [0.0; 2],
            between: 2.0,
            anchor: None,
            told: 0.0,
            asked: Instant::now(),
            lost: false,
        }
    }

    /// Stops at `to` seconds of the film, with no sound left: what comes next starts there.
    fn hold_at(&mut self, to: f64) {
        self.frames.clear();
        (self.first, self.at, self.start, self.told) = (0, 0.0, to, to);
        (self.over, self.running, self.rate, self.anchor) = (false, false, 0, None);
        (self.before, self.after, self.between) = ([0.0; 2], [0.0; 2], 2.0);
    }

    fn run(&mut self, running: bool) {
        self.told = self.now();
        self.running = running;
        self.anchor = None;
        self.asked = Instant::now();
    }

    fn set_speed(&mut self, speed: f32) {
        self.told = self.now();
        self.speed = speed;
        self.pacer.reset();
    }

    fn end(&self) -> i64 {
        self.first + self.frames.len() as i64
    }

    /// Takes a stretch of sound that starts at `at` seconds of the film. What is before the
    /// point the film was sent to is left out.
    pub fn push(&mut self, at: f64, rate: u32, frames: Vec<Frame>) {
        if rate == 0 || frames.is_empty() {
            return;
        }
        if self.rate == 0 {
            self.rate = rate;
            self.pacer = Pacer::new(rate);
        }
        let mut frames = at_rate(rate, self.rate, frames);
        let rate = f64::from(self.rate);
        let place = ((at - self.start) * rate).round() as i64;
        let apart = place - self.end();
        let touching = (TOUCHING * rate) as i64;
        if apart < 0 && (apart < -touching || self.end() == 0) {
            let early = usize::try_from(-apart).unwrap_or(usize::MAX).min(frames.len());
            frames.drain(..early);
        } else if apart > touching {
            let gap = apart.min((LONGEST_GAP * rate) as i64) as usize;
            self.frames.extend(std::iter::repeat_n([0.0; 2], gap));
        }
        self.frames.extend(frames);
    }

    pub fn finish(&mut self) {
        self.over = true;
    }

    /// How many seconds of the film are waiting to be heard.
    pub fn ahead(&self) -> f64 {
        if self.rate == 0 { 0.0 } else { (self.end() as f64 - self.at).max(0.0) / f64::from(self.rate) }
    }

    /// The time of the film being heard now, in seconds.
    fn now(&self) -> f64 {
        let Some((at, heard, lasts)) = self.anchor.filter(|_| self.running) else {
            return self.told;
        };
        let now = Instant::now();
        let since =
            now.saturating_duration_since(heard).as_secs_f64() - heard.saturating_duration_since(now).as_secs_f64();
        // When the speakers stop asking, the film stops too.
        (at + since.min(lasts + 0.05) * f64::from(self.speed)).max(self.told)
    }

    pub fn lose(&mut self) {
        self.lost = true;
    }

    fn frame(&self, number: i64) -> Frame {
        usize::try_from(number - self.first).ok().and_then(|at| self.frames.get(at)).copied().unwrap_or_default()
    }

    /// The next frame, at the rate of the film and the speed asked for. `None` when it has
    /// not come yet: the film waits for it.
    fn pull(&mut self) -> Option<Frame> {
        let needed = if self.speed == 1.0 { 1 } else { self.pacer.needs() };
        if self.rate == 0 && !self.over || !self.over && self.at as i64 + needed > self.end() {
            return None;
        }
        if self.speed == 1.0 {
            let frame = self.frame(self.at as i64);
            self.at += 1.0;
            return Some(frame);
        }
        let mut pacer = std::mem::take(&mut self.pacer);
        let mut at = self.at;
        let frame = pacer.next(&|number| self.frame(number), &mut at, self.speed);
        (self.at, self.pacer) = (at, pacer);
        Some(frame)
    }

    /// Gives the speakers `count` frames at `rate` a second, the first of them heard at
    /// `heard`.
    pub fn fill(&mut self, count: usize, rate: u32, heard: Instant, mut give: impl FnMut(Frame)) {
        self.asked = Instant::now();
        if !self.running {
            (0..count).for_each(|_| give([0.0; 2]));
            return;
        }
        let own = f64::from(if self.rate == 0 { rate } else { self.rate });
        self.told = self.now();
        self.anchor = Some((self.start + self.at / own, heard, count as f64 / f64::from(rate.max(1))));
        let step = own / f64::from(rate.max(1));
        for _ in 0..count {
            while self.between >= 1.0 {
                let Some(next) = self.pull() else { break };
                self.before = std::mem::replace(&mut self.after, next);
                self.between -= 1.0;
            }
            if self.between >= 1.0 {
                give([0.0; 2]);
                continue;
            }
            let part = self.between as f32;
            let side = |side: usize| self.before[side] + (self.after[side] - self.before[side]) * part;
            let frame = if self.muted { [0.0; 2] } else { [side(0), side(1)] };
            self.between += step;
            give(frame);
        }
        // A little of what was heard stays: the pacer looks back.
        let kept = self.at as i64 - self.pacer.looks_back();
        while self.first < kept && self.frames.pop_front().is_some() {
            self.first += 1;
        }
    }
}

pub fn lock(deck: &Mutex<Deck>) -> MutexGuard<'_, Deck> {
    deck.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Where the film is: by what is heard, or by the computer's clock.
pub enum Clock {
    Heard(Arc<Mutex<Deck>>),
    Wall { at: f64, since: Option<Instant>, speed: f32 },
}

impl Clock {
    pub fn now(&self) -> f64 {
        match self {
            Self::Heard(deck) => lock(deck).now(),
            Self::Wall { at, since, speed } => {
                at + since.map_or(0.0, |since| since.elapsed().as_secs_f64() * f64::from(*speed))
            }
        }
    }

    pub fn hold_at(&mut self, to: f64) {
        match self {
            Self::Heard(deck) => lock(deck).hold_at(to),
            Self::Wall { at, since, .. } => (*at, *since) = (to, None),
        }
    }

    pub fn run(&mut self, running: bool) {
        let now = self.now();
        match self {
            Self::Heard(deck) => lock(deck).run(running),
            Self::Wall { at, since, .. } => (*at, *since) = (now, running.then(Instant::now)),
        }
    }

    pub fn set_speed(&mut self, to: f32) {
        let now = self.now();
        match self {
            Self::Heard(deck) => lock(deck).set_speed(to),
            Self::Wall { at, since, speed } => {
                (*at, *speed) = (now, to);
                *since = since.map(|_| Instant::now());
            }
        }
    }

    pub fn mute(&mut self, muted: bool) {
        if let Self::Heard(deck) = self {
            lock(deck).muted = muted;
        }
    }

    /// The speakers went away, or stopped asking for sound.
    pub fn is_lost(&self) -> bool {
        matches!(self, Self::Heard(deck) if {
            let deck = lock(deck);
            deck.lost || (deck.running && deck.asked.elapsed() > DEAF)
        })
    }
}

/// Plays a sound faster or slower without making its voices higher or lower: the way
/// `speaker.rs` of the window does it (WSOLA, see there), on two channels and on a sound
/// that comes a piece at a time.
#[derive(Default)]
struct Pacer {
    /// Half a piece, in frames: how much is heard of each.
    hop: usize,
    /// How far from where it should start a piece is looked for, in frames.
    reach: i64,
    /// The half of the last piece that fades out under the next.
    tail: Vec<Frame>,
    /// The frames that are ready, and how many of them went out.
    out: Vec<Frame>,
    taken: usize,
    /// Where the last piece would have gone on.
    natural: i64,
    /// Nothing went out yet from where it is: the first piece does not fade in.
    fresh: bool,
}

impl Pacer {
    fn new(rate: u32) -> Self {
        let hop = (rate as usize * 15 / 1000).max(8);
        let reach = i64::from(rate / 100).max(4);
        Self { hop, reach, tail: vec![[0.0; 2]; hop], out: vec![[0.0; 2]; hop], taken: hop, natural: 0, fresh: true }
    }

    fn reset(&mut self) {
        self.tail.fill([0.0; 2]);
        self.taken = self.hop;
        self.fresh = true;
    }

    /// How many frames past the one it is at it may look at.
    fn needs(&self) -> i64 {
        self.reach + 2 * self.hop as i64
    }

    /// How many frames before the one it is at it may look at.
    fn looks_back(&self) -> i64 {
        2 * (self.reach + 4 * self.hop as i64)
    }

    fn next(&mut self, frame: &impl Fn(i64) -> Frame, at: &mut f64, speed: f32) -> Frame {
        if self.taken >= self.hop {
            self.piece(frame, *at as i64);
            *at += self.hop as f64 * f64::from(speed);
            self.taken = 0;
        }
        let value = self.out[self.taken];
        self.taken += 1;
        value
    }

    fn piece(&mut self, frame: &impl Fn(i64) -> Frame, target: i64) {
        let start = if self.fresh { target } else { self.best(frame, target) };
        for index in 0..self.hop {
            let wave = 0.5 * (std::f32::consts::PI * index as f32 / self.hop as f32).cos();
            let rise = if self.fresh { 1.0 } else { 0.5 - wave };
            let (new, old) = (frame(start + index as i64), self.tail[index]);
            self.out[index] = [old[0] + new[0] * rise, old[1] + new[1] * rise];
            let later = frame(start + (self.hop + index) as i64);
            self.tail[index] = later.map(|side| side * (0.5 + wave));
        }
        self.natural = start + self.hop as i64;
        self.fresh = false;
    }

    /// Where near `target` the sound most resembles the way the last piece would have gone on.
    fn best(&self, frame: &impl Fn(i64) -> Frame, target: i64) -> i64 {
        let both = |number: i64| {
            let [left, right] = frame(number);
            left + right
        };
        let expected: Vec<f32> = (0..self.hop as i64).step_by(4).map(|index| both(self.natural + index)).collect();
        let (mut best, mut most) = (target, f32::MIN);
        for shift in (-self.reach..=self.reach).step_by(2) {
            let (mut alike, mut loud) = (0.0_f32, 1e-6_f32);
            for (index, expected) in (0..).step_by(4).zip(&expected) {
                let there = both(target + shift + index);
                alike += there * expected;
                loud += there * there;
            }
            let score = alike / loud.sqrt();
            if score > most {
                (best, most) = (target + shift, score);
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(from: usize, count: usize) -> Vec<Frame> {
        (from..from + count).map(|n| [n as f32, -(n as f32)]).collect()
    }

    fn taken(deck: &mut Deck, count: usize, rate: u32) -> Vec<f32> {
        let mut out = Vec::new();
        deck.fill(count, rate, Instant::now(), |frame| out.push(frame[0]));
        out
    }

    #[test]
    fn a_sound_starts_where_the_film_was_sent_to_and_gaps_are_silent() {
        let mut deck = Deck::new();
        deck.hold_at(1.0);
        // Two seconds that start at half a second: the first half second is not heard.
        deck.push(0.5, 100, ramp(0, 200));
        assert!((deck.ahead() - 1.5).abs() < 1e-9);
        // It follows the last by a hair, then after a tenth of a second.
        deck.push(2.501, 100, ramp(200, 10));
        deck.push(2.7, 100, ramp(210, 10));
        assert!((deck.ahead() - 1.8).abs() < 1e-9);
        assert_eq!(taken(&mut deck, 4, 100), [0.0; 4], "held: nothing is heard");
        deck.run(true);
        let heard = taken(&mut deck, 180, 100);
        // One frame of silence goes before: the line is drawn from it.
        assert_eq!(heard[..3], [50.0, 51.0, 52.0]);
        assert_eq!(heard[159], 209.0);
        assert_eq!(heard[165], 0.0);
        assert_eq!(heard[170], 210.0);
    }

    #[test]
    fn the_film_waits_for_a_sound_that_has_not_come_and_not_for_one_that_is_over() {
        let mut deck = Deck::new();
        deck.run(true);
        taken(&mut deck, 480, 48_000);
        assert_eq!(deck.at, 0.0, "nothing has come yet");
        deck.push(0.0, 48_000, ramp(0, 100));
        taken(&mut deck, 480, 48_000);
        assert_eq!(deck.at, 100.0);
        deck.finish();
        taken(&mut deck, 480, 48_000);
        assert_eq!(deck.at, 580.0, "the pictures may go on after the sound");
    }

    #[test]
    fn the_clock_follows_what_is_heard_and_stands_while_held() {
        let mut deck = Deck::new();
        deck.hold_at(3.0);
        deck.push(3.0, 1_000, ramp(0, 1_000));
        assert_eq!(deck.now(), 3.0);
        deck.run(true);
        taken(&mut deck, 100, 1_000);
        // The speakers stop asking: it goes no further than what they took.
        std::thread::sleep(Duration::from_millis(250));
        assert!((deck.now() - 3.15).abs() < 1e-6, "{}", deck.now());
        deck.run(false);
        assert!((deck.now() - 3.15).abs() < 1e-6);
        // What is heard later has not been heard yet, and time does not go back.
        deck.run(true);
        deck.fill(100, 1_000, Instant::now() + Duration::from_millis(500), |_| {});
        assert!((deck.now() - 3.15).abs() < 1e-6);
    }

    #[test]
    fn twice_as_fast_takes_twice_as_much_and_keeps_the_tone() {
        let rate = 8_000;
        let tone: Vec<Frame> =
            (0..rate * 2).map(|n| [(n as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5; 2]).collect();
        let mut deck = Deck::new();
        deck.push(0.0, rate, tone);
        deck.set_speed(2.0);
        deck.run(true);
        let heard = taken(&mut deck, 4_000, rate);
        assert!((deck.at - 8_000.0).abs() < 400.0, "{}", deck.at);
        assert!(deck.frames.len() < 9_000, "what was heard is let go");
        let crossings = heard.windows(2).filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0).count();
        assert!((205..=235).contains(&crossings), "{crossings} in half a second of 440 Hz");
    }

    #[test]
    fn a_sound_is_brought_to_another_rate_without_losing_its_length() {
        assert_eq!(at_rate(100, 200, vec![[0.0; 2], [2.0, 4.0]]), [[0.0; 2], [1.0, 2.0], [2.0, 4.0], [2.0, 4.0]]);
        assert_eq!(at_rate(44_100, 48_000, vec![[0.0; 2]; 44_100]).len(), 48_000);
        assert_eq!(at_rate(0, 48_000, vec![[1.0; 2]]), [[1.0; 2]]);
        let mut deck = Deck::new();
        deck.push(0.0, 48_000, vec![[0.0; 2]; 48_000]);
        deck.push(1.0, 24_000, vec![[0.0; 2]; 24_000]);
        assert!((deck.ahead() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn speakers_that_go_away_are_noticed() {
        let deck = Arc::new(Mutex::new(Deck::new()));
        let clock = Clock::Heard(deck.clone());
        assert!(!clock.is_lost());
        lock(&deck).lose();
        assert!(clock.is_lost());
    }

    #[test]
    fn the_computers_clock_holds_and_hurries_too() {
        let mut clock = Clock::Wall { at: 0.0, since: None, speed: 1.0 };
        clock.hold_at(5.0);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(clock.now(), 5.0);
        clock.set_speed(4.0);
        clock.run(true);
        std::thread::sleep(Duration::from_millis(50));
        clock.run(false);
        assert!(clock.now() >= 5.2, "{}", clock.now());
        assert_eq!(clock.now(), clock.now());
    }
}
