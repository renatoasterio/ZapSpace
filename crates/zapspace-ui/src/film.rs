//! Films played inside the window.
//!
//! The decoding is the system's: a small helper (`helper/film.swift`, built next to this
//! binary as `zapspace-film`) plays the file with AVFoundation, sends its sound to the
//! speakers and writes each picture to a pipe. Here a thread reads the pipe and the view
//! draws the newest picture. Nothing of the film is kept: one picture at a time, and the
//! helper goes away with the film.
//!
//! On Windows the helper is another program that says and hears the same (the
//! `zapspace-player` crate), with the decoders of Windows (Media Foundation). It also turns
//! the sounds this program does not decode (an MP3, an `.m4a`) into ones it does ([`sound`]).
//!
//! When the helper is not there (a build without it), or the system has no decoder for the
//! film, the viewer says why it could not be played ([`Trouble`]) and offers to save it.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions, Vec2};

/// "ZFLM", as the helper writes it.
const MARK: u32 = 0x4D4C_465A;
/// No picture is taken to be wider or taller than this: more is a broken stream.
const LARGEST: u32 = 4096;

/// What the helper says, one at a time.
#[derive(Debug, PartialEq)]
enum Step {
    Picture { image: ColorImage, at_ms: u32, lasts_ms: u32 },
    End,
}

/// The helper's name: the Mac's in Swift, or the one in Rust.
const HELPER: &str = if cfg!(target_os = "macos") { "zapspace-film" } else { "zapspace-player" };

/// Why a film could not be played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It is HEVC (H.265), and this Windows has no decoder for it.
    NoHevc,
    /// This Windows came without the part that decodes films (the N editions).
    NoMedia,
    Other,
}

impl Trouble {
    /// What the helper left with, as `crates/zapspace-player/src/main.rs` says it.
    fn of(code: Option<i32>) -> Self {
        if code == Some(5) { Self::NoHevc } else { Self::Other }
    }

    /// Why a helper could not be started.
    pub fn at_start() -> Self {
        if lacks_media() { Self::NoMedia } else { Self::Other }
    }

    /// Why, for the user.
    pub fn why(self) -> &'static str {
        match self {
            Self::NoHevc => {
                "Este vídeo está em HEVC (H.265) e este Windows não tem o decodificador desse formato. \
                 Ele é acrescentado pelas Extensões de Vídeo HEVC, da Microsoft Store."
            }
            Self::NoMedia => {
                "Este Windows (edição N) veio sem os recursos de mídia. Instale o Pacote de Recursos de Mídia em \
                 Configurações > Sistema > Recursos opcionais para tocar vídeos aqui."
            }
            Self::Other => "Não foi possível tocar este vídeo.",
        }
    }

    /// Why, and what can be done where the film can be saved.
    pub fn text(self) -> String {
        let then = match self {
            Self::Other => "Salve-o em Downloads para abrir em outro programa.",
            _ => "Você também pode salvar o vídeo e abrir em outro programa.",
        };
        format!("{} {then}", self.why())
    }
}

/// Whether this Windows has no Media Foundation: the helper would not even start.
fn lacks_media() -> bool {
    cfg!(windows)
        && std::env::var_os("SystemRoot")
            .is_some_and(|root| !Path::new(&root).join("System32").join("mfreadwrite.dll").is_file())
}

/// The helper, ready to be told what to do; it opens no console on Windows.
fn command() -> Option<Command> {
    if lacks_media() {
        return None;
    }
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(helper()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW`: the helper is a console program, and the window has no console.
        const NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(NO_WINDOW);
    }
    Some(command)
}

/// Writes the sound of the file at `path` down at `to`, as a WAV this program plays. Whether
/// it could. It waits for the helper: never call it on the window's thread.
#[cfg(windows)]
pub fn sound(path: &Path, to: &Path) -> bool {
    let Some(mut command) = command() else { return false };
    command.arg("--sound").arg(path).arg(to);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.status().is_ok_and(|status| status.success())
}

/// Where the helper is (with `.exe` on Windows): beside this binary, unless
/// `ZAPSPACE_FILM_HELPER` says otherwise.
pub fn helper() -> Option<PathBuf> {
    let path = match std::env::var_os("ZAPSPACE_FILM_HELPER") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe().ok()?.parent()?.join(format!("{HELPER}{}", std::env::consts::EXE_SUFFIX)),
    };
    path.is_file().then_some(path)
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Reads the next thing the helper wrote. An error is the end of the stream, or a stream
/// that is not the helper's.
fn read_step(from: &mut impl Read) -> io::Result<Step> {
    let mut header = [0u8; 20];
    from.read_exact(&mut header)?;
    let (mark, width, height) = (word(&header[0..]), word(&header[4..]), word(&header[8..]));
    let (at_ms, lasts_ms) = (word(&header[12..]), word(&header[16..]));
    if mark != MARK || width > LARGEST || height > LARGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if width == 0 || height == 0 {
        return Ok(Step::End);
    }
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    from.read_exact(&mut pixels)?;
    // They come blue first; the screen wants red first.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let image = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &pixels);
    Ok(Step::Picture { image, at_ms, lasts_ms })
}

/// What the reading thread leaves for the view: only the newest picture. A window that
/// draws slower than the film skips pictures instead of falling behind the sound.
#[derive(Default)]
struct Latest {
    picture: Option<(ColorImage, u32, u32)>,
    ended: bool,
}

fn lock(latest: &Mutex<Latest>) -> MutexGuard<'_, Latest> {
    latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn pump(mut from: impl Read, latest: &Mutex<Latest>, wake: &Context) {
    loop {
        match read_step(&mut from) {
            Ok(Step::Picture { image, at_ms, lasts_ms }) => lock(latest).picture = Some((image, at_ms, lasts_ms)),
            Ok(Step::End) | Err(_) => {
                lock(latest).ended = true;
                wake.request_repaint();
                return;
            }
        }
        wake.request_repaint();
    }
}

/// A film that is playing. Dropping it stops the sound and the helper.
pub struct Film {
    child: Child,
    orders: Option<ChildStdin>,
    latest: Arc<Mutex<Latest>>,
    texture: Option<TextureHandle>,
    at_ms: u32,
    lasts_ms: u32,
    ended: bool,
    paused: bool,
}

impl Film {
    /// Starts playing `path`, its pictures no bigger than `room` (in pixels). `None` when
    /// the helper is not there or could not be started.
    pub fn start(path: &Path, room: [u32; 2], muted: bool, from_ms: u32, ctx: &Context) -> Option<Self> {
        Self::start_at_speed(path, room, muted, from_ms, 1.0, ctx)
    }

    /// As [`Film::start`], `speed` times as fast as the film was made.
    pub fn start_at_speed(
        path: &Path,
        room: [u32; 2],
        muted: bool,
        from_ms: u32,
        speed: f32,
        ctx: &Context,
    ) -> Option<Self> {
        let mut command = command()?;
        command.arg(path).arg(room[0].max(2).to_string()).arg(room[1].max(2).to_string());
        if muted {
            command.arg("--mute");
        }
        if from_ms > 0 {
            command.arg("--from").arg(from_ms.to_string());
        }
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let (orders, pictures) = (child.stdin.take(), child.stdout.take()?);
        let latest = Arc::new(Mutex::new(Latest::default()));
        let (shared, wake) = (latest.clone(), ctx.clone());
        std::thread::spawn(move || pump(io::BufReader::with_capacity(1 << 16, pictures), &shared, &wake));
        let mut film =
            Self { child, orders, latest, texture: None, at_ms: 0, lasts_ms: 0, ended: false, paused: false };
        if speed != 1.0 {
            film.set_speed(speed);
        }
        Some(film)
    }

    fn order_with(&mut self, letter: u8, number: u32) {
        if let Some(orders) = &mut self.orders {
            let mut order = [letter, 0, 0, 0, 0];
            order[1..].copy_from_slice(&number.to_le_bytes());
            if orders.write_all(&order).is_err() || orders.flush().is_err() {
                self.orders = None;
            }
        }
    }

    /// Plays on `speed` times as fast as the film was made, its voices no higher for that.
    pub fn set_speed(&mut self, speed: f32) {
        if !self.ended {
            // In hundredths: 150 is one and a half times.
            self.order_with(b'v', (speed.clamp(0.25, 4.0) * 100.0).round() as u32);
        }
    }

    /// Takes what came since the last frame. Returns the picture to draw, once there is one.
    pub fn tick(&mut self, ctx: &Context) -> Option<(TextureId, Vec2)> {
        let (picture, ended) = {
            let mut latest = lock(&self.latest);
            (latest.picture.take(), latest.ended)
        };
        if let Some((image, at_ms, lasts_ms)) = picture {
            (self.at_ms, self.lasts_ms) = (at_ms, lasts_ms);
            match &mut self.texture {
                Some(texture) => texture.set(image, TextureOptions::LINEAR),
                None => self.texture = Some(ctx.load_texture("film", image, TextureOptions::LINEAR)),
            }
        }
        self.ended |= ended;
        self.texture.as_ref().map(|texture| (texture.id(), texture.resolution_vec2()))
    }

    fn order(&mut self, letter: u8) {
        if let Some(orders) = &mut self.orders
            && (orders.write_all(&[letter]).is_err() || orders.flush().is_err())
        {
            self.orders = None;
        }
    }

    /// Holds the film where it is, or lets it go on.
    pub fn set_paused(&mut self, paused: bool) {
        if self.paused != paused && !self.ended {
            self.paused = paused;
            self.order(if paused { b'p' } else { b'r' });
        }
    }

    /// Goes to a point of the film, in milliseconds from its start. Not for one that
    /// ended: its helper is gone, and a new one is started from that point instead.
    pub fn seek(&mut self, to_ms: u32) {
        if self.ended {
            return;
        }
        let to_ms = to_ms.min(self.lasts_ms);
        self.at_ms = to_ms;
        self.order_with(b's', to_ms);
    }

    /// Where it is and how long it is, in milliseconds. The length is zero until the
    /// first picture came.
    pub fn times(&self) -> (u32, u32) {
        (if self.ended { self.lasts_ms } else { self.at_ms }, self.lasts_ms)
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// How far it is, from 0 to 1.
    pub fn progress(&self) -> f32 {
        if self.ended {
            1.0
        } else if self.lasts_ms == 0 {
            0.0
        } else {
            (self.at_ms as f32 / self.lasts_ms as f32).clamp(0.0, 1.0)
        }
    }

    /// It came to its end, or it could not be played.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Not one picture came and none will: why the file is not a film the system plays.
    /// `None` too while the helper is still leaving, which takes it a moment.
    pub fn trouble(&mut self) -> Option<Trouble> {
        if !self.ended || self.texture.is_some() {
            return None;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => Some(Trouble::of(status.code())),
            Ok(None) => None,
            Err(_) => Some(Trouble::Other),
        }
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.order(b'q');
        self.orders = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(width: u32, height: u32, at: u32, lasts: u32) -> Vec<u8> {
        [MARK, width, height, at, lasts].iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    #[test]
    fn pictures_are_read_one_after_the_other_and_turned_red_first() {
        let mut stream = header(2, 1, 40, 2000);
        stream.extend([10, 20, 30, 0, 1, 2, 3, 0]);
        stream.extend(header(0, 0, 2000, 2000));
        let mut from = stream.as_slice();
        let Step::Picture { image, at_ms, lasts_ms } = read_step(&mut from).unwrap() else {
            panic!("a picture");
        };
        assert_eq!((image.resolution(), at_ms, lasts_ms), ([2, 1], 40, 2000));
        assert_eq!(image.pixels()[0].to_array(), [30, 20, 10, 255]);
        assert_eq!(image.pixels()[1].to_array(), [3, 2, 1, 255]);
        assert_eq!(read_step(&mut from).unwrap(), Step::End);
        assert!(read_step(&mut from).is_err(), "and then the stream is over");
    }

    #[test]
    fn why_a_film_is_not_played_is_told_by_what_the_helper_left_with() {
        assert_eq!(Trouble::of(Some(5)), Trouble::NoHevc);
        assert!(Trouble::NoHevc.text().contains("HEVC"));
        for code in [Some(0), Some(3), Some(4), None] {
            assert_eq!(Trouble::of(code), Trouble::Other);
        }
        assert_eq!(
            Trouble::Other.text(),
            "Não foi possível tocar este vídeo. Salve-o em Downloads para abrir em outro programa."
        );
    }

    #[test]
    fn what_is_not_the_helpers_stream_is_refused_before_anything_is_allocated() {
        let mut wrong = header(2, 2, 0, 0);
        wrong[0] = b'X';
        assert!(read_step(&mut wrong.as_slice()).is_err());
        let huge = header(LARGEST + 1, 10, 0, 0);
        assert!(read_step(&mut huge.as_slice()).is_err());
        let mut short = header(4, 4, 0, 0);
        short.extend([0u8; 10]);
        assert!(read_step(&mut short.as_slice()).is_err(), "a picture cut short is the end");
    }
}

#[cfg(test)]
mod pump_tests {
    use super::*;

    #[test]
    fn only_the_newest_picture_is_kept_and_the_end_is_told() {
        let mut stream = Vec::new();
        for at in [0u32, 33, 66] {
            stream.extend([MARK, 1, 1, at, 100].iter().flat_map(|word| word.to_le_bytes()));
            stream.extend([at as u8, 0, 0, 0]);
        }
        let latest = Mutex::new(Latest::default());
        // The stream stops without the mark of the end: the helper died.
        pump(stream.as_slice(), &latest, &Context::default());
        let latest = lock(&latest);
        let (image, at_ms, lasts_ms) = latest.picture.as_ref().expect("the last picture");
        assert_eq!((image.pixels()[0].b(), *at_ms, *lasts_ms), (66, 66, 100));
        assert!(latest.ended);
    }
}
