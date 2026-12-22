//! A script of what a person would do at the window, played with nobody at it.
//!
//! `--play FILE` reads one step per line: a time in seconds, counted from when the window opened,
//! and what happens then. The pointer, the keys and the files go in through the same door as the
//! real ones (the raw input of a frame), so what is tried is the window itself, not a shortcut
//! into it. It is there to try a screen end to end and to photograph it on the way.
//!
//! ```text
//! # what            arguments
//! 2.0 drop          /path/to/photo.jpg       a file is dropped on the window
//! 2.0 hover 1.5     /path/to/photo.jpg       a file is held over the window for 1.5 s
//! 3.0 click         640 480
//! 3.1 shiftclick    640 520                  the same with Shift held down
//! 3.2 menu          640 480                  the other button: opens the menu of what is there
//! 3.5 drag          300 300 520 410          press, move and release, a frame at a time
//! 4.0 move          10 10
//! 4.0 scroll        0 240                    the wheel: the content moves 240 points down
//! 4.0 down
//! 4.0 up
//! 4.5 key           Enter                    or: key Z cmd shift
//! 4.6 text          Olá, mundo
//! 5.0 shot          /path/to/picture.ppm
//! 6.0 exit
//! ```
//!
//! Positions are in points from the top left corner of the window's content. Steps that have the
//! same time happen in the order they are written, each in a frame of its own.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    DroppedFile, Event, HoveredFile, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput,
    TouchPhase, Vec2, pos2, vec2,
};

/// How many frames a drag takes between pressing and letting go, unless the script says.
const DRAG_FRAMES: usize = 12;

/// One thing that happens.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    Move(Pos2),
    Press,
    Release,
    /// The button goes up with Shift held down.
    ShiftRelease,
    /// The other button, down or up: what opens a menu.
    Other(bool),
    /// The wheel: how far the content moves, in points.
    Scroll(Vec2),
    Key(Key, Modifiers),
    Text(String),
    Drop(PathBuf),
    /// A file is held over the window for this many seconds.
    Hover(f64, PathBuf),
    Shot(PathBuf),
    Exit,
}

/// What the window has to do itself, as it is not something done with the pointer or the keys.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Write a picture of the window (PPM) to this file.
    Shot(PathBuf),
    /// Close the window.
    Exit,
}

/// A file as the script drops it: where it is, and nothing else.
#[derive(Debug)]
struct Dropped(PathBuf);

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

#[derive(Default)]
pub struct Play {
    steps: VecDeque<(f64, Act)>,
    /// Where the script last put the pointer.
    pointer: Pos2,
    /// A file held over the window, and until when.
    hover: Option<(PathBuf, f64)>,
    /// A step was put in, and no frame was drawn since to take it in.
    waiting: bool,
    /// The last key went with Shift, Cmd or the like, which are still down.
    held: bool,
}

impl Play {
    /// Reads a script. An error says which line is wrong, for the user to fix.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut steps: Vec<(f64, Act)> = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let wrong = |why: &str| format!("linha {}: {why}", index + 1);
            let (time, rest) = line.split_once(char::is_whitespace).ok_or_else(|| wrong("falta o que fazer"))?;
            let at = time
                .parse::<f64>()
                .ok()
                .filter(|at| at.is_finite() && *at >= 0.0)
                .ok_or_else(|| wrong("começa com o tempo, em segundos"))?;
            let rest = rest.trim();
            let (what, rest) =
                rest.split_once(char::is_whitespace).map_or((rest, ""), |(what, rest)| (what, rest.trim()));
            let numbers = |least: usize, most: usize| -> Result<Vec<f32>, String> {
                let found: Result<Vec<f32>, _> = rest.split_whitespace().map(str::parse::<f32>).collect();
                found
                    .ok()
                    .filter(|found| {
                        (least..=most).contains(&found.len()) && found.iter().all(|number| number.is_finite())
                    })
                    .ok_or_else(|| wrong(&format!("\"{what}\" quer de {least} a {most} números")))
            };
            let path = || if rest.is_empty() { Err(wrong("falta o arquivo")) } else { Ok(PathBuf::from(rest)) };
            match what {
                "move" => {
                    let at_point = numbers(2, 2)?;
                    steps.push((at, Act::Move(pos2(at_point[0], at_point[1]))));
                }
                "scroll" => {
                    let by = numbers(2, 2)?;
                    steps.push((at, Act::Scroll(vec2(by[0], by[1]))));
                }
                "down" => steps.push((at, Act::Press)),
                "up" => steps.push((at, Act::Release)),
                "click" | "shiftclick" => {
                    let at_point = numbers(2, 2)?;
                    let release = if what == "click" { Act::Release } else { Act::ShiftRelease };
                    steps.extend([(at, Act::Move(pos2(at_point[0], at_point[1]))), (at, Act::Press), (at, release)]);
                }
                "menu" => {
                    let at_point = numbers(2, 2)?;
                    steps.extend([
                        (at, Act::Move(pos2(at_point[0], at_point[1]))),
                        (at, Act::Other(true)),
                        (at, Act::Other(false)),
                    ]);
                }
                "drag" => {
                    let found = numbers(4, 5)?;
                    let (from, to) = (pos2(found[0], found[1]), pos2(found[2], found[3]));
                    let frames = found.get(4).map_or(DRAG_FRAMES, |frames| (*frames as usize).clamp(1, 600));
                    steps.extend([(at, Act::Move(from)), (at, Act::Press)]);
                    steps
                        .extend((1..=frames).map(|frame| (at, Act::Move(from.lerp(to, frame as f32 / frames as f32)))));
                    steps.push((at, Act::Release));
                }
                "key" => {
                    let mut words = rest.split_whitespace();
                    let key = words.next().and_then(Key::from_name).ok_or_else(|| wrong("não conheço essa tecla"))?;
                    let mut modifiers = Modifiers::NONE;
                    for word in words {
                        modifiers |= match word {
                            "cmd" => Modifiers::COMMAND,
                            "shift" => Modifiers::SHIFT,
                            "alt" => Modifiers::ALT,
                            "ctrl" => Modifiers::CTRL,
                            _ => return Err(wrong("depois da tecla só cabem cmd, shift, alt e ctrl")),
                        };
                    }
                    steps.push((at, Act::Key(key, modifiers)));
                }
                "text" => steps.push((at, Act::Text(rest.replace("\\n", "\n")))),
                "drop" => steps.push((at, Act::Drop(path()?))),
                "hover" => {
                    let (seconds, file) =
                        rest.split_once(char::is_whitespace).ok_or_else(|| wrong("falta o arquivo"))?;
                    let seconds = seconds
                        .parse::<f64>()
                        .ok()
                        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                        .ok_or_else(|| wrong("\"hover\" quer por quantos segundos e o arquivo"))?;
                    steps.push((at, Act::Hover(seconds, PathBuf::from(file.trim()))));
                }
                "shot" => steps.push((at, Act::Shot(path()?))),
                "exit" => steps.push((at, Act::Exit)),
                other => return Err(wrong(&format!("não sei o que é \"{other}\""))),
            }
        }
        // By time, and as written among those of the same time.
        steps.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(Self { steps: steps.into(), ..Self::default() })
    }

    /// Nothing is left to happen.
    pub fn is_over(&self) -> bool {
        self.steps.is_empty() && self.hover.is_none()
    }

    /// A frame was drawn: what was put in has been taken in, and the next step can go.
    pub fn drawn(&mut self) {
        self.waiting = false;
    }

    /// How long until there is something to do, at `elapsed` seconds. Zero when it is due now.
    pub fn wait(&self, elapsed: f64) -> Option<Duration> {
        let step = self.steps.front().map(|(at, _)| *at);
        let hover = self.hover.as_ref().map(|(_, until)| *until);
        let next = match (step, hover) {
            (Some(step), Some(hover)) => step.min(hover),
            (step, hover) => step.or(hover)?,
        };
        Some(Duration::from_secs_f64((next - elapsed).max(0.0)))
    }

    /// Puts into a frame's input what is due at `elapsed` seconds: one step at most, so that each has
    /// a frame of its own, as when a person does it. Returns what the window has to do itself.
    ///
    /// While the script runs the real pointer and keyboard are left out, so that a mouse resting
    /// over the window, or someone typing, does not get in the way.
    pub fn feed(&mut self, elapsed: f64, raw: &mut RawInput) -> Option<Ask> {
        if self.is_over() {
            return None;
        }
        raw.focused = true;
        // Nothing real gets in: a key typed by someone who did not notice the window taking the
        // focus would land in the middle of the script (and Esc would close what it had opened).
        raw.events.clear();
        raw.dropped_files.clear();
        raw.hovered_files.clear();
        if std::mem::take(&mut self.held) {
            raw.events.push(Event::ModifiersChanged(Modifiers::NONE));
        }
        if let Some((path, until)) = &self.hover {
            if elapsed < *until {
                raw.hovered_files.push(HoveredFile { path: Some(path.clone()), mime: String::new() });
            } else {
                self.hover = None;
            }
        }
        if self.waiting || self.steps.front().is_none_or(|(at, _)| *at > elapsed) {
            return None;
        }
        let (_, act) = self.steps.pop_front()?;
        self.waiting = true;
        let button = |pressed: bool, pos: Pos2| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        match act {
            Act::Move(pos) => {
                self.pointer = pos;
                raw.events.push(Event::PointerMoved(pos));
            }
            Act::Press => raw.events.push(button(true, self.pointer)),
            Act::Release => raw.events.push(button(false, self.pointer)),
            Act::ShiftRelease => {
                raw.events.push(Event::ModifiersChanged(Modifiers::SHIFT));
                raw.events.push(button(false, self.pointer));
                self.held = true;
            }
            Act::Other(pressed) => raw.events.push(Event::PointerButton {
                pos: self.pointer,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }),
            Act::Scroll(delta) => raw.events.push(Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta,
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }),
            Act::Key(key, modifiers) => {
                // A real keyboard says which of these keys are down, not only on the key that is
                // pressed with them: what asks "is Shift down?" has to hear yes. They are let go
                // in the next frame.
                if modifiers != Modifiers::NONE {
                    raw.events.push(Event::ModifiersChanged(modifiers));
                    self.held = true;
                }
                for pressed in [true, false] {
                    raw.events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
                }
            }
            Act::Text(text) => raw.events.push(Event::Text(text)),
            Act::Drop(path) => raw.dropped_files.push(Arc::new(Dropped(path))),
            Act::Hover(seconds, path) => {
                raw.hovered_files.push(HoveredFile { path: Some(path.clone()), mime: String::new() });
                self.hover = Some((path, elapsed + seconds));
            }
            Act::Shot(path) => return Some(Ask::Shot(path)),
            Act::Exit => return Some(Ask::Exit),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the script frame by frame, every frame drawn, and tells what went into each.
    fn frames(play: &mut Play, times: &[f64]) -> Vec<(Vec<Event>, usize, usize, Option<Ask>)> {
        times
            .iter()
            .map(|&elapsed| {
                let mut raw = RawInput::default();
                let ask = play.feed(elapsed, &mut raw);
                play.drawn();
                (raw.events, raw.dropped_files.len(), raw.hovered_files.len(), ask)
            })
            .collect()
    }

    #[test]
    fn a_script_is_read_line_by_line_and_put_in_order() {
        let play = Play::parse(
            "# a comment\n\n3.0 exit\n1.0 click 10 20\n2.0 key Z cmd shift\n2.0 text Olá\\nmundo\n2.5 shot /tmp/a.ppm\n",
        )
        .unwrap();
        let acts: Vec<Act> = play.steps.iter().map(|(_, act)| act.clone()).collect();
        assert_eq!(
            acts,
            [
                Act::Move(pos2(10.0, 20.0)),
                Act::Press,
                Act::Release,
                Act::Key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT),
                Act::Text("Olá\nmundo".to_owned()),
                Act::Shot(PathBuf::from("/tmp/a.ppm")),
                Act::Exit,
            ]
        );
        assert!(Play::parse("").unwrap().is_over());
    }

    #[test]
    fn a_wrong_line_is_named() {
        for (script, line) in [
            ("1.0 click 10", "linha 1"),
            ("1.0 exit\nagora click 1 2", "linha 2"),
            ("1.0 dance", "linha 1"),
            ("1.0", "linha 1"),
            ("1.0 key Qualquer", "linha 1"),
            ("1.0 key Z super", "linha 1"),
            ("1.0 shot", "linha 1"),
            ("1.0 hover /tmp/a.jpg", "linha 1"),
            ("-1 exit", "linha 1"),
        ] {
            let error = Play::parse(script).err().unwrap_or_else(|| panic!("{script:?} was taken"));
            assert!(error.starts_with(line), "{script:?}: {error}");
        }
    }

    #[test]
    fn a_drag_is_a_press_some_moves_and_a_release_each_in_its_frame() {
        let mut play = Play::parse("1.0 drag 0 0 30 60 3").unwrap();
        let seen = frames(&mut play, &[0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
        let events: Vec<Vec<Event>> = seen.into_iter().map(|frame| frame.0).collect();
        let button = |pressed: bool, pos: Pos2| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            events,
            [
                vec![],
                vec![Event::PointerMoved(pos2(0.0, 0.0))],
                vec![button(true, pos2(0.0, 0.0))],
                vec![Event::PointerMoved(pos2(10.0, 20.0))],
                vec![Event::PointerMoved(pos2(20.0, 40.0))],
                vec![Event::PointerMoved(pos2(30.0, 60.0))],
                vec![button(false, pos2(30.0, 60.0))],
                vec![],
            ]
        );
        assert!(play.is_over());
    }

    #[test]
    fn a_step_waits_for_a_frame_to_be_drawn() {
        let mut play = Play::parse("1.0 click 5 5").unwrap();
        let mut raw = RawInput::default();
        assert_eq!(play.feed(1.0, &mut raw), None);
        assert_eq!(raw.events.len(), 1);
        // The window was not drawn (it is covered): the press is not piled on top of the move.
        let mut raw = RawInput::default();
        play.feed(1.1, &mut raw);
        assert!(raw.events.is_empty());
        play.drawn();
        let mut raw = RawInput::default();
        play.feed(1.2, &mut raw);
        assert_eq!(raw.events.len(), 1, "now the press goes in");
    }

    #[test]
    fn the_real_pointer_and_keys_are_left_out_while_the_script_runs_and_let_in_after() {
        let mut play = Play::parse("1.0 move 5 5").unwrap();
        let real =
            || RawInput { events: vec![Event::PointerMoved(pos2(400.0, 300.0)), Event::Copy], ..RawInput::default() };
        let mut raw = real();
        play.feed(0.2, &mut raw);
        assert_eq!(raw.events, []);
        assert!(raw.focused);
        play.drawn();
        let mut raw = real();
        play.feed(1.0, &mut raw);
        assert_eq!(raw.events, [Event::PointerMoved(pos2(5.0, 5.0))]);
        play.drawn();
        let mut raw = real();
        play.feed(1.5, &mut raw);
        assert_eq!(raw.events.len(), 2, "the script is over: the window is the user's again");
    }

    #[test]
    fn files_are_dropped_and_held_over_the_window() {
        let mut play =
            Play::parse("1.0 hover 0.5 /tmp/a.jpg\n2.0 drop /tmp/a.jpg\n3.0 shot /tmp/b.ppm\n3.0 exit").unwrap();
        assert_eq!(play.wait(0.0), Some(Duration::from_secs(1)));
        let seen = frames(&mut play, &[1.0, 1.2, 1.6, 2.0, 3.0, 3.0]);
        let files: Vec<(usize, usize)> = seen.iter().map(|frame| (frame.1, frame.2)).collect();
        assert_eq!(files, [(0, 1), (0, 1), (0, 0), (1, 0), (0, 0), (0, 0)]);
        assert_eq!(seen[4].3, Some(Ask::Shot(PathBuf::from("/tmp/b.ppm"))));
        assert_eq!(seen[5].3, Some(Ask::Exit));
        assert!(play.is_over());
        assert_eq!(play.wait(9.0), None);
    }
}
