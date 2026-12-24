//! zapspace-player: plays one film for the window on Windows, as `helper/film.swift` does on
//! the Mac.
//!
//!   zapspace-player <file> <max-width> <max-height> [--mute] [--from <milliseconds>]
//!   zapspace-player --sound <file> <wav>
//!
//! The first form speaks exactly what the Mac's helper speaks (see there, and `film.rs` in
//! the window). The sound goes straight to the speakers, in step with the pictures; each
//! picture is written to the standard output as a header of five little-endian u32 (the mark
//! "ZFLM", width, height, where the film is and how long it is, both in milliseconds)
//! followed by its pixels, blue first. A header with no width says the film came to its end.
//! Orders are read from the standard input: p pauses, r resumes, m mutes, u unmutes, q
//! leaves; s and a little-endian u32 of milliseconds goes to that point; v and a
//! little-endian u32 of hundredths sets how fast it plays. When the input closes it leaves.
//!
//! The second form writes the sound of a file (an MP3, an `.m4a`) down as a WAV of one
//! channel and 16 bits, which the window plays by itself, as `afconvert` does on the Mac.
//!
//! It leaves with 0 when all went well, 2 when it was called wrongly, 3 when the file has
//! nothing to play, 4 when it could not be played, and 5 when it is HEVC (H.265) and this
//! Windows has no decoder for it.
//!
//! It opens no window, reads the one file it is given and writes nowhere else. The decoding
//! is Media Foundation's, which part of Windows it is; all the `unsafe` code that asks for
//! it is in `media.rs`. On the other systems this program does nothing.

#![deny(unsafe_code)]
#![cfg_attr(not(windows), allow(dead_code, reason = "only Windows plays with it; tested everywhere"))]

mod deck;
#[cfg(windows)]
#[allow(unsafe_code)]
mod media;
mod picture;
mod play;
#[cfg(windows)]
mod speakers;
mod wav;

/// What the program leaves with.
mod code {
    pub const WRONG: i32 = 2;
    pub const NOTHING: i32 = 3;
    pub const FAILED: i32 = 4;
    pub const NO_HEVC: i32 = 5;
}

/// What it was asked to do.
#[derive(Debug, PartialEq)]
enum Asked {
    Film { path: std::path::PathBuf, room: [u32; 2], mute: bool, from_ms: u32 },
    Sound { path: std::path::PathBuf, to: std::path::PathBuf },
}

fn asked(mut words: impl Iterator<Item = std::ffi::OsString>) -> Option<Asked> {
    let first = words.next()?;
    if first == "--sound" {
        return Some(Asked::Sound { path: words.next()?.into(), to: words.next()?.into() });
    }
    let mut side = || words.next()?.to_str()?.parse::<u32>().ok().filter(|side| *side >= 2);
    let room = [side()?, side()?];
    let (mut mute, mut from_ms) = (false, 0);
    while let Some(word) = words.next() {
        match word.to_str()? {
            "--mute" => mute = true,
            "--from" => from_ms = words.next()?.to_str()?.parse().ok()?,
            _ => return None,
        }
    }
    Some(Asked::Film { path: first.into(), room, mute, from_ms })
}

fn main() {
    let code = match asked(std::env::args_os().skip(1)) {
        Some(asked) => run(asked),
        None => code::WRONG,
    };
    std::process::exit(code);
}

#[cfg(windows)]
fn run(asked: Asked) -> i32 {
    match asked {
        Asked::Film { path, room, mute, from_ms } => {
            let film = match media::Film::open(&path) {
                Ok(film) => film,
                Err(trouble) => return trouble.code(),
            };
            let orders = play::orders(std::io::stdin());
            let speakers: Option<play::Speakers> = if mute { None } else { Some(Box::new(speakers::open)) };
            match play::Player::new(film, std::io::stdout(), room, speakers).run(from_ms, &orders) {
                play::End::Over | play::End::Left => 0,
                play::End::Failed => code::FAILED,
            }
        }
        Asked::Sound { path, to } => match media::Tape::open(&path) {
            Ok(tape) => match wav::write(tape, &to) {
                Ok(true) => 0,
                Ok(false) => code::NOTHING,
                Err(_) => code::FAILED,
            },
            Err(trouble) => trouble.code(),
        },
    }
}

#[cfg(not(windows))]
fn run(_: Asked) -> i32 {
    eprintln!("zapspace-player only plays on Windows");
    code::FAILED
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(words: &[&str]) -> Option<Asked> {
        asked(words.iter().map(Into::into))
    }

    #[test]
    fn what_it_is_asked_is_read_and_nonsense_is_refused() {
        let film = |mute, from_ms| Some(Asked::Film { path: "a.mp4".into(), room: [640, 480], mute, from_ms });
        assert_eq!(said(&["a.mp4", "640", "480"]), film(false, 0));
        assert_eq!(said(&["a.mp4", "640", "480", "--mute", "--from", "1500"]), film(true, 1500));
        let sound = Some(Asked::Sound { path: "a.mp3".into(), to: "a.wav".into() });
        assert_eq!(said(&["--sound", "a.mp3", "a.wav"]), sound);
        for wrong in [&[][..], &["a.mp4"], &["a.mp4", "640", "1"], &["a.mp4", "x", "9"], &["--sound", "a.mp3"]] {
            assert_eq!(said(wrong), None, "{wrong:?}");
        }
        assert_eq!(said(&["a.mp4", "640", "480", "--from"]), None);
    }
}
