//! Notices when the window stops answering, and writes in the log what it was doing.
//!
//! A window that hangs is closed by force, and nothing is left to tell why: it happens on
//! somebody else's machine, with that machine's sound card, antivirus and accounts. A thread
//! of its own looks at the window every couple of seconds. The window says what it is about
//! to do ([`enter`]) and when it is done ([`rest`]); whoever wakes it says so too ([`woken`]),
//! so that a window that was woken and never came is noticed as well: then it is held
//! outside this program's own code (the graphics driver, the system).
//!
//! Only the name of the step and the time go to the log: nothing of the accounts, of the
//! chats or of the messages.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How often the window is looked at.
const LOOK: Duration = Duration::from_secs(2);
/// A window that took this long over one step, or to come when woken, is not answering.
/// It is about when Windows itself says so.
const LATE: Duration = Duration::from_secs(5);

/// The step of a window that was woken and did not come.
const AWAY: &str = "fora do programa (sistema ou vídeo)";

static WATCH: Mutex<Watch> = Mutex::new(Watch::new());

#[derive(Debug, PartialEq, Eq)]
enum Said {
    /// It is held in this step, for this long so far.
    Held(&'static str, Duration),
    /// It answers again, after about this long in this step.
    Back(&'static str, Duration),
}

struct Watch {
    /// What the window is doing, and since when; `None` while it rests.
    step: Option<(&'static str, Instant)>,
    /// When it was woken, until it comes.
    woken: Option<Instant>,
    /// The step it was told to be held in, and since when it was.
    told: Option<(&'static str, Instant)>,
}

impl Watch {
    const fn new() -> Self {
        Self { step: None, woken: None, told: None }
    }

    fn enter(&mut self, step: &'static str, now: Instant) {
        self.woken = None;
        self.step = Some((step, now));
    }

    /// What there is to say of the window now. Each time it is held is told of once.
    fn look(&mut self, now: Instant) -> Option<Said> {
        let busy = self.step.or(self.woken.map(|since| (AWAY, since)));
        if let Some((step, since)) = self.told {
            if busy == Some((step, since)) {
                return None;
            }
            self.told = None;
            return Some(Said::Back(step, now.saturating_duration_since(since)));
        }
        let (step, since) = busy?;
        let held = now.saturating_duration_since(since);
        if held < LATE {
            return None;
        }
        self.told = Some((step, since));
        Some(Said::Held(step, held))
    }
}

fn watch<T>(with: impl FnOnce(&mut Watch) -> T) -> T {
    with(&mut WATCH.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The window is about to do `step`.
pub fn enter(step: &'static str) {
    watch(|watch| watch.enter(step, Instant::now()));
}

/// The window has nothing more to do for now.
pub fn rest() {
    watch(|watch| watch.step = None);
}

/// The window is being woken: it is to come soon.
pub fn woken() {
    watch(|watch| {
        watch.woken.get_or_insert_with(Instant::now);
    });
}

/// Starts looking. Call it once, when the window is there.
pub fn start() {
    let _ = std::thread::Builder::new().name("zapspace-watch".into()).spawn(|| {
        loop {
            std::thread::sleep(LOOK);
            // The log is written with the lock let go: the window never waits for the disk here.
            match watch(|watch| watch.look(Instant::now())) {
                Some(Said::Held(step, held)) => {
                    tracing::warn!(step, seconds = held.as_secs(), "the window is not answering");
                }
                Some(Said::Back(step, held)) => {
                    tracing::warn!(step, seconds = held.as_secs(), "the window answers again");
                }
                None => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_is_held_is_told_of_once_and_so_is_its_coming_back() {
        let begun = Instant::now();
        let at = |seconds| begun + Duration::from_secs(seconds);
        let mut watch = Watch::new();
        assert_eq!(watch.look(at(100)), None, "at rest it may be for hours");

        watch.enter("som", at(100));
        assert_eq!(watch.look(at(102)), None);
        assert_eq!(watch.look(at(106)), Some(Said::Held("som", Duration::from_secs(6))));
        assert_eq!(watch.look(at(108)), None, "told already");
        watch.step = None;
        assert_eq!(watch.look(at(110)), Some(Said::Back("som", Duration::from_secs(10))));
        assert_eq!(watch.look(at(112)), None);
    }

    #[test]
    fn a_window_that_was_woken_and_did_not_come_is_noticed() {
        let begun = Instant::now();
        let at = |seconds| begun + Duration::from_secs(seconds);
        let mut watch = Watch::new();
        watch.woken = Some(at(0));
        assert_eq!(watch.look(at(7)), Some(Said::Held(AWAY, Duration::from_secs(7))));
        watch.enter("mensagens", at(9));
        assert_eq!(watch.look(at(9)), Some(Said::Back(AWAY, Duration::from_secs(9))));
        assert_eq!(watch.woken, None, "it came");
    }
}
