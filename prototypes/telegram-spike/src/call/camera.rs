//! The pictures of a video call through the program's own camera helper
//! (`zapspace-camera`, see `crates/zapspace-ui/helper/camera.swift`): it opens
//! the camera and encodes H.264, and decodes the other side's H.264 into
//! pixels. The same pipe protocol as `crates/zapspace-ui/src/sight.rs`.
//!
//! For VP8 (phones without an H.264 encoder) the helper's small picture of the
//! camera is encoded here with libvpx, and the other side's VP8 decoded here.
//!
//! The prototype has no window: a few pictures of the other side are saved as
//! PNG in the data folder, to show the video arrived and how it looks.

use std::io::{self, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};

use super::vp8;

/// "ZCAM", as the helper writes it.
const MARK: u32 = 0x4D41_435A;
const LARGEST: u32 = 4096;
const HEAVIEST: u32 = 4 << 20;
/// Pictures of the other side kept on disk, and how far apart.
const SAVED: usize = 8;
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// VP8 of the whole picture of the camera (640×480 from the helper), or of
/// its small one when the helper is older and has no whole pictures.
const VP8_KBPS: u32 = 1000;
const VP8_FPS: u32 = 30;

/// An encoded picture of the camera: an Annex-B access unit.
pub struct Unit {
    pub data: Vec<u8>,
    pub whole: bool,
}

/// What the call's thread holds of the video.
pub struct VideoEnds {
    /// The camera's pictures, encoded.
    pub camera: Receiver<Unit>,
    /// The other side's pictures to decode, with their quarter turns.
    pub screen: Sender<(Vec<u8>, u8)>,
    /// Asks the camera for a whole picture (the other side lost one).
    pub refresh: Sender<()>,
    /// The decoder needs a whole picture of the other side.
    pub ask: Receiver<()>,
    /// The camera's pictures in VP8, made only while `vp8_on` is set.
    pub vp8_camera: Receiver<Unit>,
    pub vp8_on: Arc<AtomicBool>,
    /// The next VP8 picture of the camera is to stand alone.
    pub vp8_key: Arc<AtomicBool>,
    /// The other side's VP8 frames to decode, with their quarter turns.
    pub vp8_screen: Sender<(Vec<u8>, u8)>,
    /// Only VP8 is offered (to try it between two ends of this program).
    pub only_vp8: bool,
}

/// What the helper did, for the summary.
#[derive(Default, Clone, Debug)]
pub struct Seen {
    pub units: u64,
    pub whole_units: u64,
    pub pictures: u64,
    pub size: Option<(u32, u32)>,
    pub turns: Option<u8>,
    pub saved: Vec<PathBuf>,
    pub notices: Vec<&'static str>,
    pub vp8_out: u64,
    pub vp8_whole_out: u64,
    pub vp8_in: u64,
    pub vp8_broken: u64,
    pub vp8_size: Option<(u32, u32)>,
    last_saved: Option<Instant>,
}

type Orders = Arc<Mutex<Option<ChildStdin>>>;

pub struct Camera {
    child: Child,
    orders: Orders,
    seen: Arc<Mutex<Seen>>,
}

/// Where the helper is: `ZAPSPACE_CAMERA`, one beside this program (built
/// from `crates/zapspace-ui/helper/camera.swift`), or the installed program's.
pub fn helper() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ZAPSPACE_CAMERA") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let beside = std::env::current_exe().ok().and_then(|me| Some(me.parent()?.join("zapspace-camera")));
    beside
        .filter(|path| path.is_file())
        .or_else(|| Some(PathBuf::from("/Applications/ZapSpace.app/Contents/MacOS/zapspace-camera")))
        .filter(|path| path.is_file())
}

fn order(orders: &Orders, letter: u8, parts: &[&[u8]]) -> bool {
    let mut guard = orders.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(pipe) = guard.as_mut() else { return false };
    let length: usize = parts.iter().map(|part| part.len()).sum();
    let mut done = pipe.write_all(&[letter]).and_then(|()| pipe.write_all(&(length as u32).to_le_bytes()));
    for part in parts {
        done = done.and_then(|()| pipe.write_all(part));
    }
    done.and_then(|()| pipe.flush()).is_ok()
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn save_png(path: &PathBuf, width: u32, height: u32, pixels: Vec<u8>) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    let mut encoder = png::Encoder::new(io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    writer.write_image_data(&pixels).map_err(|error| error.to_string())
}

/// Counts a decoded picture of the other side (RGBA) and saves one every few
/// seconds.
fn keep_picture(seen: &Mutex<Seen>, save_to: Option<&PathBuf>, width: u32, height: u32, turns: u8, rgba: Vec<u8>) {
    let mut seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    seen.pictures += 1;
    seen.size = Some((width, height));
    seen.turns = Some(turns);
    let due = seen.last_saved.is_none_or(|at| at.elapsed() >= SAVE_EVERY);
    if let Some(folder) = save_to
        && due
        && seen.saved.len() < SAVED
    {
        let path = folder.join(format!("deles-{:02}.png", seen.saved.len() + 1));
        match save_png(&path, width, height, rgba) {
            Ok(()) => seen.saved.push(path),
            Err(_) => seen.notices.push("uma imagem não pôde ser gravada"),
        }
        seen.last_saved = Some(Instant::now());
    }
}

/// The helper's pieces that the pump hands on.
type Raw = (u32, u32, Vec<u8>, bool);

struct Pumped {
    camera: Sender<Unit>,
    ask: Sender<()>,
    /// A picture of the camera for the VP8 encoder: width, height, BGRA, and
    /// whether it is mirrored (the small one is).
    raw: Sender<Raw>,
    vp8_on: Arc<AtomicBool>,
}

/// Reads what the helper writes until it goes away.
fn pump(
    mut from: impl Read,
    seen: &Mutex<Seen>,
    to: &Pumped,
    orders: &Orders,
    save_to: Option<&PathBuf>,
) -> io::Result<()> {
    let (camera, ask) = (&to.camera, &to.ask);
    // Whole pictures were asked of the helper, and some came (an older helper
    // has none: its small picture is used then).
    let (mut asked_whole, mut whole_came) = (false, false);
    loop {
        let mut header = [0u8; 20];
        from.read_exact(&mut header)?;
        let (mark, kind) = (word(&header[0..]), word(&header[4..]));
        let (a, b, c) = (word(&header[8..]), word(&header[12..]), word(&header[16..]));
        if mark != MARK {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match kind {
            1 => {
                if a > HEAVIEST {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut data = vec![0u8; a as usize];
                from.read_exact(&mut data)?;
                let whole = b == 1;
                {
                    let mut seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    seen.units += 1;
                    seen.whole_units += u64::from(whole);
                }
                if camera.try_send(Unit { data, whole }).is_err() {
                    // The call is behind: the next picture has to stand alone.
                    order(orders, b'K', &[]);
                }
            }
            2 | 3 | 5 => {
                if a == 0 || b == 0 || a > LARGEST || b > LARGEST {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut pixels = vec![0u8; a as usize * b as usize * 4];
                from.read_exact(&mut pixels)?;
                if kind == 3 || kind == 5 {
                    let wanted = to.vp8_on.load(Ordering::Relaxed);
                    if wanted && !asked_whole {
                        asked_whole = order(orders, b'R', &[&[1]]);
                    }
                    whole_came |= kind == 5;
                    if wanted && (kind == 5 || !whole_came) {
                        // A busy encoder skips the picture.
                        let _ = to.raw.try_send((a, b, pixels, kind == 3));
                    }
                    continue;
                }
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                    pixel[3] = 255;
                }
                keep_picture(seen, save_to, a, b, (c & 3) as u8, pixels);
            }
            4 => {
                let notice = match a {
                    1 => "o macOS não deixou usar a câmera",
                    2 => "não há câmera",
                    3 => "o decodificador pediu uma imagem inteira",
                    4 => "o codificador não abriu",
                    _ => "aviso desconhecido",
                };
                if a == 3 {
                    let _ = ask.try_send(());
                }
                let mut seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if !seen.notices.contains(&notice) {
                    println!("  câmera: {notice}");
                    seen.notices.push(notice);
                }
            }
            _ => {}
        }
    }
}

impl Camera {
    /// Starts the helper. With `pretend` the camera is not touched: the helper
    /// makes pictures up and encodes them the same way.
    pub fn open(pretend: bool, save_to: Option<PathBuf>, only_vp8: bool) -> Result<(Self, VideoEnds), String> {
        let path =
            helper().ok_or("o ajudante de câmera não foi encontrado (instale o ZapSpace ou use ZAPSPACE_CAMERA)")?;
        if let Some(folder) = &save_to {
            std::fs::create_dir_all(folder).map_err(|error| format!("pasta das imagens: {error}"))?;
        }
        let mut command = Command::new(path);
        if pretend {
            command.arg("--pretend");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("o ajudante de câmera não abriu: {error}"))?;
        let (input, output) = (child.stdin.take().ok_or("sem entrada")?, child.stdout.take().ok_or("sem saída")?);
        let orders: Orders = Arc::new(Mutex::new(Some(input)));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (camera_in, camera) = async_channel::bounded::<Unit>(8);
        let (screen, screen_out) = async_channel::bounded::<(Vec<u8>, u8)>(16);
        let (refresh, refresh_out) = async_channel::bounded::<()>(2);
        let (ask_in, ask) = async_channel::bounded::<()>(2);
        let (raw, raw_out) = async_channel::bounded::<Raw>(1);
        let (vp8_camera_in, vp8_camera) = async_channel::bounded::<Unit>(8);
        let (vp8_screen, vp8_screen_out) = async_channel::bounded::<(Vec<u8>, u8)>(16);
        let vp8_on = Arc::new(AtomicBool::new(false));
        let vp8_key = Arc::new(AtomicBool::new(true));

        let pumped = Pumped { camera: camera_in, ask: ask_in.clone(), raw, vp8_on: vp8_on.clone() };
        let (shared, pipe, folder) = (seen.clone(), orders.clone(), save_to.clone());
        std::thread::spawn(move || {
            let _ = pump(BufReader::with_capacity(1 << 16, output), &shared, &pumped, &pipe, folder.as_ref());
        });
        let (shared, key) = (seen.clone(), vp8_key.clone());
        std::thread::spawn(move || encode_vp8(&raw_out, &vp8_camera_in, &key, &shared));
        let shared = seen.clone();
        std::thread::spawn(move || decode_vp8(&vp8_screen_out, &ask_in, &shared, save_to.as_ref()));
        let pipe = orders.clone();
        std::thread::spawn(move || {
            while let Ok((unit, turns)) = screen_out.recv_blocking() {
                if !order(&pipe, b'D', &[&[turns & 3], &unit]) {
                    return;
                }
            }
        });
        let pipe = orders.clone();
        std::thread::spawn(move || {
            while refresh_out.recv_blocking().is_ok() {
                if !order(&pipe, b'K', &[]) {
                    return;
                }
            }
        });
        let ends = VideoEnds { camera, screen, refresh, ask, vp8_camera, vp8_on, vp8_key, vp8_screen, only_vp8 };
        Ok((Self { child, orders, seen }, ends))
    }

    pub fn seen(&self) -> Seen {
        self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

/// Encodes the small pictures of the camera in VP8 while they come.
fn encode_vp8(raw: &Receiver<Raw>, out: &Sender<Unit>, key: &AtomicBool, seen: &Mutex<Seen>) {
    let started = Instant::now();
    let mut encoder: Option<vp8::Encoder> = None;
    let mut last: Option<Instant> = None;
    while let Ok((width, height, bgra, mirrored)) = raw.recv_blocking() {
        // Never more than VP8_FPS.
        if last.is_some_and(|at| at.elapsed() < Duration::from_millis(u64::from(1000 / VP8_FPS) - 10)) {
            continue;
        }
        last = Some(Instant::now());
        let (w, h, i420) = vp8::bgra_to_i420(&bgra, width, height, mirrored);
        if encoder.as_ref().is_none_or(|encoder| encoder.size() != (w, h)) {
            encoder = vp8::Encoder::new(w, h, VP8_KBPS, VP8_FPS);
            key.store(true, Ordering::Relaxed);
        }
        let Some(encoder) = encoder.as_mut() else {
            let mut seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if !seen.notices.contains(&"o codificador VP8 não abriu") {
                seen.notices.push("o codificador VP8 não abriu");
            }
            continue;
        };
        let force = key.swap(false, Ordering::Relaxed);
        match encoder.encode(&i420, started.elapsed().as_millis() as i64, force) {
            Ok(Some((data, whole))) => {
                {
                    let mut seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    seen.vp8_out += 1;
                    seen.vp8_size = Some((w, h));
                    seen.vp8_whole_out += u64::from(whole);
                }
                if out.try_send(Unit { data, whole }).is_err() {
                    key.store(true, Ordering::Relaxed);
                }
            }
            Ok(None) => {}
            Err(_) => key.store(true, Ordering::Relaxed),
        }
    }
}

/// Decodes the other side's VP8 and keeps the pictures like the helper's.
fn decode_vp8(frames: &Receiver<(Vec<u8>, u8)>, ask: &Sender<()>, seen: &Mutex<Seen>, save_to: Option<&PathBuf>) {
    let Some(mut decoder) = vp8::Decoder::new() else {
        seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).notices.push("o decodificador VP8 não abriu");
        return;
    };
    while let Ok((frame, turns)) = frames.recv_blocking() {
        seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).vp8_in += 1;
        match decoder.decode(&frame) {
            vp8::Decoded::Picture { width, height, i420 } => {
                let rgba = vp8::i420_to_rgba(&i420, width, height);
                keep_picture(seen, save_to, width, height, turns, rgba);
            }
            vp8::Decoded::Nothing => {}
            vp8::Decoded::Broken => {
                seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).vp8_broken += 1;
                let _ = ask.try_send(());
            }
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        order(&self.orders, b'Q', &[]);
        *self.orders.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
