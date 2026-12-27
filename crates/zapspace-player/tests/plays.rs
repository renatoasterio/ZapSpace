//! The program itself, with the decoders of the Windows it runs on, on small films made
//! with ffmpeg: red on one side, blue on the other, and a tone.

#![cfg(windows)]

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_zapspace-player");

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn start(name: &str, room: [&str; 2], more: &[&str]) -> Child {
    let mut command = Command::new(PROGRAM);
    command.arg(fixture(name)).args(room).args(more);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap()
}

struct Picture {
    size: (u32, u32),
    at: u32,
    lasts: u32,
    pixels: Vec<u8>,
}

impl Picture {
    /// "red", "blue" or something else, at a point of the picture.
    fn colour(&self, x: u32, y: u32) -> &'static str {
        let at = ((y * self.size.0 + x) * 4) as usize;
        match self.pixels[at..at + 3] {
            [0..=40, 0..=40, 215..=255] => "red",
            [215..=255, 0..=40, 0..=40] => "blue",
            _ => "something else",
        }
    }
}

/// The next thing it says: a picture, one without pixels at the end, or nothing.
fn read(child: &mut Child) -> Option<Picture> {
    let out = child.stdout.as_mut().unwrap();
    let mut header = [0u8; 20];
    out.read_exact(&mut header).ok()?;
    let word = |at: usize| u32::from_le_bytes(header[at * 4..at * 4 + 4].try_into().unwrap());
    assert_eq!(word(0), 0x4D4C_465A);
    let mut pixels = vec![0; (word(1) * word(2) * 4) as usize];
    out.read_exact(&mut pixels).unwrap();
    Some(Picture { size: (word(1), word(2)), at: word(3), lasts: word(4), pixels })
}

fn all(child: &mut Child) -> Vec<Picture> {
    std::iter::from_fn(|| read(child)).collect()
}

#[test]
fn a_film_plays_to_its_end_in_its_own_time_with_and_without_sound() {
    for more in [&["--mute"][..], &[]] {
        let mut child = start("halves.mp4", ["1000", "1000"], more);
        let first = read(&mut child).expect("a first picture");
        let started = Instant::now();
        assert_eq!((first.size, first.at), ((320, 240), 0));
        assert!((1_950..2_150).contains(&first.lasts), "{}", first.lasts);
        assert_eq!((first.colour(10, 120), first.colour(310, 120)), ("red", "blue"));
        let rest = all(&mut child);
        // The speakers may take a few seconds to say they are not there.
        assert!((1_700..9_000).contains(&started.elapsed().as_millis()), "{:?}", started.elapsed());
        let (end, pictures) = rest.split_last().unwrap();
        assert_eq!((end.size, end.at), ((0, 0), end.lasts), "it says it ended");
        assert!(pictures.len() >= 20, "{} pictures in two seconds", pictures.len());
        assert!(pictures.is_sorted_by_key(|picture| picture.at));
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }
}

#[test]
fn a_film_made_with_the_phone_upright_is_shown_upright_and_fits_its_room() {
    let mut child = start("upright.mp4", ["1000", "160"], &["--mute"]);
    let first = read(&mut child).expect("a first picture");
    assert_eq!(first.size, (120, 160));
    assert_eq!((first.colour(60, 10), first.colour(60, 150)), ("red", "blue"));
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_film_is_held_moved_about_in_and_left() {
    let mut child = start("halves.mp4", ["320", "240"], &["--mute", "--from", "500"]);
    assert_eq!(read(&mut child).unwrap().at, 500);
    let mut orders = child.stdin.take().unwrap();
    let mut seek = vec![b'p', b's'];
    seek.extend(1_500u32.to_le_bytes());
    orders.write_all(&seek).unwrap();
    // Some pictures may have come before it was held; the one of that point comes while held.
    let started = Instant::now();
    while read(&mut child).expect("the picture of that point").at != 1_500 {
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    orders.write_all(b"q").unwrap();
    assert!(all(&mut child).is_empty(), "held: nothing else came");
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn hevc_plays_where_there_is_a_decoder_and_says_so_where_there_is_none() {
    let mut child = start("hevc.mp4", ["320", "240"], &["--mute"]);
    let pictures = all(&mut child);
    let code = child.wait().unwrap().code();
    eprintln!("hevc: {} pictures, left with {code:?}", pictures.len());
    match code {
        Some(0) => assert_eq!(pictures[0].colour(10, 120), "red"),
        code => assert_eq!((code, pictures.len()), (Some(5), 0)),
    }
}

#[test]
fn what_is_not_a_film_is_refused_without_a_picture() {
    for (name, code) in [("song.mp3", 3), ("../plays.rs", 4), ("nowhere.mp4", 4)] {
        let mut child = start(name, ["320", "240"], &["--mute"]);
        assert!(all(&mut child).is_empty());
        assert_eq!(child.wait().unwrap().code(), Some(code), "{name}");
    }
}

#[test]
fn a_song_is_written_down_as_a_wav() {
    for name in ["song.mp3", "song.m4a"] {
        let to = std::env::temp_dir().join(format!("zapspace-{}-{name}.wav", std::process::id()));
        let status = Command::new(PROGRAM).arg("--sound").arg(fixture(name)).arg(&to).status().unwrap();
        assert_eq!(status.code(), Some(0), "{name}");
        let file = std::fs::read(&to).unwrap();
        std::fs::remove_file(&to).unwrap();
        assert_eq!((&file[..4], u32::from_le_bytes(file[24..28].try_into().unwrap())), (&b"RIFF"[..], 44_100));
        let samples: Vec<i16> = file[44..].as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect();
        let seconds = samples.len() as f64 / 44_100.0;
        assert!((1.9..2.2).contains(&seconds), "{name}: {seconds} s");
        let rises = samples.windows(2).filter(|pair| pair[0] < 0 && pair[1] >= 0).count();
        assert!((840..=920).contains(&rises), "{name}: {rises} waves in two seconds of 440 Hz");
    }
}
