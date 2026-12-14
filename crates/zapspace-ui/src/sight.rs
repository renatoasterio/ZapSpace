//! The pictures of a video call.
//!
//! The camera and the codec are the system's: a small helper (`helper/camera.swift`, built
//! next to this binary as `zapspace-camera`) opens the camera, encodes what it sees as
//! H.264 and decodes what the other side sends. Linux and Windows have their own helper, in
//! Rust, that speaks the same (the `zapspace-webcam` crate: Video4Linux2 or Media Foundation,
//! and OpenH264). The Mac's also speaks VP8, for the services whose apps may have no H.264
//! (Telegram), when it was built with libvpx. Here its pipes are joined to the channels
//! the engine carries the call's pictures by, and the newest picture of each side is kept
//! for the view to draw. Nothing is stored: the helper goes away with the call, and the
//! camera's light with it.
//!
//! When the helper is not there (a build without it), calls are voice only.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions, Vec2};
use zapspace_model::Jid;
use zapspace_wa::{CallVideo, CameraUnit, VideoFormat, VideoUnit};

/// "ZCAM", as the helper writes it.
const MARK: u32 = 0x4D41_435A;
/// No picture is taken to be wider or taller than this: more is a broken stream.
const LARGEST: u32 = 4096;
/// Nor an encoded picture bigger than this.
const HEAVIEST: u32 = 4 << 20;
/// The most people of a group call whose pictures are decoded at once: the helper has a
/// decoder for each, and more would not fit the window anyway.
pub const SEATS: usize = 8;
/// A person whose pictures stopped for this long gives the seat up (the camera was closed,
/// or the person left).
const SEAT_IDLE: Duration = Duration::from_secs(4);

/// Why the other side does not see the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The system does not let this app use the camera.
    Denied,
    NoCamera,
    /// The pictures could not be encoded.
    Encoder,
    /// The helper went away.
    Gone,
}

impl Trouble {
    pub fn text(self) -> &'static str {
        match self {
            Self::Denied if cfg!(target_os = "macos") => {
                "O macOS não deixou o ZapSpace usar a câmera. Libere em Ajustes do Sistema › Privacidade e \
                 Segurança › Câmera. A ligação segue com voz."
            }
            Self::Denied if cfg!(windows) => {
                "O Windows não deixou o ZapSpace usar a câmera. Libere em Configurações › Privacidade e \
                 segurança › Câmera, e ligue o acesso dos aplicativos da área de trabalho. A ligação segue \
                 com voz."
            }
            Self::Denied => {
                "O sistema não deixou o ZapSpace abrir a câmera. Confira se o seu usuário está no grupo \
                 \"video\" (sudo usermod -aG video $USER e entre de novo). A ligação segue com voz."
            }
            Self::NoCamera => "Nenhuma câmera foi encontrada neste computador. A ligação segue com voz.",
            Self::Encoder => "O vídeo da câmera não pôde ser preparado. A ligação segue com voz.",
            Self::Gone => "O vídeo da ligação parou de funcionar. A ligação segue com voz.",
        }
    }
}

/// What the helper says, one at a time.
#[derive(Debug, PartialEq)]
enum Step {
    /// An encoded picture of the camera.
    Encoded(CameraUnit),
    /// A picture of the other side, its quarter turns and, in a group, whose seat it is of.
    Theirs(ColorImage, u8, u8),
    Mine(ColorImage),
    Trouble(Trouble),
    /// The decoder needs a picture that stands alone from the other side.
    Lost,
    /// Something this version does not know: skipped.
    Other,
}

/// The helper's name: the Mac's in Swift, or the one in Rust elsewhere.
const HELPER: &str = if cfg!(target_os = "macos") { "zapspace-camera" } else { "zapspace-webcam" };

/// Where the helper is (with `.exe` on Windows): beside this binary, unless `ZAPSPACE_CAMERA_HELPER` says otherwise.
pub fn helper() -> Option<PathBuf> {
    let path = match std::env::var_os("ZAPSPACE_CAMERA_HELPER") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe().ok()?.parent()?.join(format!("{HELPER}{}", std::env::consts::EXE_SUFFIX)),
    };
    path.is_file().then_some(path)
}

/// What the helper can encode and decode: H.264 always, and VP8 when the Mac's says so
/// (`--abilities`). Asked once; the Rust helper has no VP8 and is not asked.
fn formats(helper: &std::path::Path) -> Vec<VideoFormat> {
    static FORMATS: OnceLock<Vec<VideoFormat>> = OnceLock::new();
    FORMATS
        .get_or_init(|| {
            let vp8 = cfg!(target_os = "macos")
                && Command::new(helper)
                    .arg("--abilities")
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .is_ok_and(|said| String::from_utf8_lossy(&said.stdout).trim() == "vp8=1");
            if vp8 { vec![VideoFormat::H264, VideoFormat::Vp8] } else { vec![VideoFormat::H264] }
        })
        .clone()
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_picture(from: &mut impl Read, width: u32, height: u32) -> io::Result<ColorImage> {
    if width == 0 || height == 0 || width > LARGEST || height > LARGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    from.read_exact(&mut pixels)?;
    // They come blue first; the screen wants red first.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    Ok(ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &pixels))
}

/// Reads the next thing the helper wrote. An error is the end of the stream, or a stream
/// that is not the helper's.
fn read_step(from: &mut impl Read) -> io::Result<Step> {
    let mut header = [0u8; 20];
    from.read_exact(&mut header)?;
    let (mark, kind) = (word(&header[0..]), word(&header[4..]));
    let (a, b, c) = (word(&header[8..]), word(&header[12..]), word(&header[16..]));
    if mark != MARK {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(match kind {
        1 => {
            if a > HEAVIEST {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut unit = vec![0u8; a as usize];
            from.read_exact(&mut unit)?;
            Step::Encoded(CameraUnit { data: unit, format: VideoFormat::H264, stamp: c })
        }
        6 => {
            if a > HEAVIEST {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut frame = vec![0u8; a as usize];
            from.read_exact(&mut frame)?;
            Step::Encoded(CameraUnit { data: frame, format: VideoFormat::Vp8, stamp: c })
        }
        2 => Step::Theirs(read_picture(from, a, b)?, (c & 3) as u8, (c >> 8 & 0xFF) as u8),
        3 => Step::Mine(read_picture(from, a, b)?),
        // A whole picture of the camera, which this side never asks for: read past it.
        5 => {
            read_picture(from, a, b)?;
            Step::Other
        }
        4 => match a {
            1 => Step::Trouble(Trouble::Denied),
            2 => Step::Trouble(Trouble::NoCamera),
            3 => Step::Lost,
            4 => Step::Trouble(Trouble::Encoder),
            _ => Step::Other,
        },
        // A kind with nothing after its header, as far as this version knows.
        _ => Step::Other,
    })
}

/// What the reading thread leaves for the view: only the newest picture of each side.
#[derive(Default)]
struct Seen {
    /// By seat: 0 is the other side of a call between two, the others are people of a group.
    theirs: HashMap<u8, (ColorImage, u8)>,
    /// Who sits where in a group call (seat 1 is the first), and when their last picture came.
    seats: [Option<(Jid, Instant)>; SEATS],
    mine: Option<ColorImage>,
    trouble: Option<Trouble>,
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

type Orders = Arc<Mutex<Option<ChildStdin>>>;

/// Writes an order to the helper. `false` when it is not listening any more.
fn order(orders: &Orders, letter: u8, parts: &[&[u8]]) -> bool {
    let mut guard = lock(orders);
    let Some(pipe) = guard.as_mut() else {
        return false;
    };
    let length: usize = parts.iter().map(|part| part.len()).sum();
    let mut done = pipe.write_all(&[letter]).and_then(|()| pipe.write_all(&(length as u32).to_le_bytes()));
    for part in parts {
        done = done.and_then(|()| pipe.write_all(part));
    }
    if done.and_then(|()| pipe.flush()).is_err() {
        *guard = None;
        return false;
    }
    true
}

/// Reads what the helper says until it stops: the camera's encoded pictures go to the
/// call, the raw ones stay for the view.
fn pump(
    mut from: impl Read,
    seen: &Mutex<Seen>,
    camera: &async_channel::Sender<CameraUnit>,
    ask: &async_channel::Sender<()>,
    mut refresh: impl FnMut(),
) {
    loop {
        match read_step(&mut from) {
            Ok(Step::Encoded(unit)) => match camera.try_send(unit) {
                Ok(()) => {}
                // The call has no room: this picture is lost to the other side, and the
                // ones after it lean on it, so the next is to stand alone.
                Err(async_channel::TrySendError::Full(_)) => refresh(),
                // No call takes them (yet, or any more): they are only for the user to see.
                Err(async_channel::TrySendError::Closed(_)) => {}
            },
            Ok(Step::Theirs(image, turns, seat)) => {
                lock(seen).theirs.insert(seat, (image, turns));
            }
            Ok(Step::Mine(image)) => lock(seen).mine = Some(image),
            Ok(Step::Trouble(trouble)) => lock(seen).trouble = Some(trouble),
            Ok(Step::Lost) => {
                let _ = ask.try_send(());
            }
            Ok(Step::Other) => {}
            Err(_) => {
                lock(seen).trouble.get_or_insert(Trouble::Gone);
                return;
            }
        }
    }
}

/// The seat of who sent a picture of a group call, taking a free one for somebody new.
/// `None` when all are taken: that person is heard but not seen.
fn seat_of(seen: &Mutex<Seen>, who: &Jid) -> Option<u8> {
    let mut seen = lock(seen);
    let now = Instant::now();
    let found = seen.seats.iter().position(|seat| seat.as_ref().is_some_and(|(sits, _)| sits == who));
    let at = found.or_else(|| seen.seats.iter().position(Option::is_none))?;
    seen.seats[at] = Some((who.clone(), now));
    Some(at as u8 + 1)
}

/// The picture of one side, as the view draws it.
#[derive(Clone, Copy)]
pub struct Shown {
    pub texture: TextureId,
    pub size: Vec2,
    /// Quarter turns clockwise it needs to be upright.
    pub turns: u8,
}

/// The camera and the screen of a video call. Dropping it closes the camera.
pub struct Sight {
    child: Child,
    orders: Orders,
    seen: Arc<Mutex<Seen>>,
    theirs: HashMap<u8, (TextureHandle, u8)>,
    mine: Option<TextureHandle>,
    camera_on: bool,
    told: bool,
}

impl Sight {
    /// Starts the helper and gives the ends the engine carries the call's pictures by.
    /// With `pretend` the camera is never opened: the pictures are made up. `None` when
    /// the helper is not there or could not be started.
    ///
    /// In a call of a `group` each person who sends pictures gets a seat, up to [`SEATS`].
    pub fn open(pretend: bool, group: bool) -> Option<(Self, CallVideo)> {
        let path = helper()?;
        let formats = formats(&path);
        let mut command = Command::new(path);
        if pretend {
            command.arg("--pretend");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            /// `CREATE_NO_WINDOW`: the helper is a console program, and the window has no console.
            const NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(NO_WINDOW);
        }
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let (orders, pictures) = (child.stdin.take()?, child.stdout.take()?);
        let orders: Orders = Arc::new(Mutex::new(Some(orders)));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (camera_in, camera) = async_channel::bounded::<CameraUnit>(8);
        let (screen, screen_out) = async_channel::bounded::<VideoUnit>(8);
        let (refresh, refresh_out) = async_channel::bounded::<()>(2);
        let (ask_in, ask) = async_channel::bounded::<()>(2);
        let (encode_as, encode_as_out) = async_channel::bounded::<VideoFormat>(2);

        let (shared, pipe) = (seen.clone(), orders.clone());
        std::thread::spawn(move || {
            let from = io::BufReader::with_capacity(1 << 16, pictures);
            pump(from, &shared, &camera_in, &ask_in, || {
                order(&pipe, b'K', &[]);
            });
        });
        let (shared, pipe) = (seen.clone(), orders.clone());
        std::thread::spawn(move || {
            // Ends when the call lets go of its end, or the helper of its own.
            while let Ok(unit) = screen_out.recv_blocking() {
                let seat = match unit.from.as_ref().filter(|_| group) {
                    Some(who) => match seat_of(&shared, who) {
                        Some(seat) => seat,
                        None => continue,
                    },
                    None => 0,
                };
                let letter = match unit.format {
                    VideoFormat::H264 => b'D',
                    VideoFormat::Vp8 => b'E',
                };
                if !order(&pipe, letter, &[&[unit.turns & 3 | seat << 2], &unit.data]) {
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
        let (pipe, able) = (orders.clone(), formats.clone());
        std::thread::spawn(move || {
            while let Ok(format) = encode_as_out.recv_blocking() {
                let vp8 = format == VideoFormat::Vp8 && able.contains(&VideoFormat::Vp8);
                if !order(&pipe, b'F', &[&[u8::from(vp8)]]) {
                    return;
                }
            }
        });
        let sight = Self { child, orders, seen, theirs: HashMap::new(), mine: None, camera_on: true, told: false };
        Some((sight, CallVideo { camera, screen, refresh, ask, formats, encode_as }))
    }

    /// Takes what came since the last frame. Returns the pictures of the other side (one,
    /// or in a group one for each person seen, with who it is) and the user's own, once
    /// there are any.
    pub fn tick(&mut self, ctx: &Context) -> (Vec<(Option<Jid>, Shown)>, Option<Shown>) {
        let (theirs, mine, seats, left) = {
            let mut seen = lock(&self.seen);
            let mut left = Vec::new();
            for (at, seat) in seen.seats.iter_mut().enumerate() {
                if seat.as_ref().is_some_and(|(_, last)| last.elapsed() > SEAT_IDLE) {
                    *seat = None;
                    left.push(at as u8 + 1);
                }
            }
            for seat in &left {
                seen.theirs.remove(seat);
            }
            let seats: Vec<Option<Jid>> =
                seen.seats.iter().map(|seat| seat.as_ref().map(|(who, _)| who.clone())).collect();
            (std::mem::take(&mut seen.theirs), seen.mine.take(), seats, left)
        };
        for seat in left {
            self.theirs.remove(&seat);
            order(&self.orders, b'X', &[&[seat]]);
        }
        for (seat, (image, turns)) in theirs {
            // A last picture of somebody whose seat was given up meanwhile.
            if seat != 0 && seats.get(usize::from(seat) - 1).is_none_or(Option::is_none) {
                continue;
            }
            match self.theirs.get_mut(&seat) {
                Some((texture, kept)) => {
                    texture.set(image, TextureOptions::LINEAR);
                    *kept = turns;
                }
                None => {
                    let texture = ctx.load_texture(format!("call-theirs-{seat}"), image, TextureOptions::LINEAR);
                    self.theirs.insert(seat, (texture, turns));
                }
            }
        }
        if let Some(image) = mine {
            match &mut self.mine {
                Some(texture) => texture.set(image, TextureOptions::LINEAR),
                None => self.mine = Some(ctx.load_texture("call-mine", image, TextureOptions::LINEAR)),
            }
        }
        let shown =
            |texture: &TextureHandle, turns| Shown { texture: texture.id(), size: texture.resolution_vec2(), turns };
        let mut tiles: Vec<(u8, Option<Jid>, Shown)> = self
            .theirs
            .iter()
            .map(|(seat, (texture, turns))| {
                let who = seat.checked_sub(1).and_then(|at| seats.get(usize::from(at)).cloned().flatten());
                (*seat, who, shown(texture, *turns))
            })
            .collect();
        // Always in the same order, so nobody jumps from place to place.
        tiles.sort_by_key(|(seat, ..)| *seat);
        (
            tiles.into_iter().map(|(_, who, shown)| (who, shown)).collect(),
            self.mine.as_ref().filter(|_| self.camera_on).map(|texture| shown(texture, 0)),
        )
    }

    /// What went wrong with the camera, told once.
    pub fn take_trouble(&mut self) -> Option<Trouble> {
        if self.told {
            return None;
        }
        let trouble = lock(&self.seen).trouble?;
        self.told = true;
        Some(trouble)
    }

    pub fn camera_on(&self) -> bool {
        self.camera_on
    }

    /// Closes the camera (its light goes out), or opens it again.
    pub fn set_camera(&mut self, on: bool) {
        if self.camera_on != on {
            self.camera_on = on;
            order(&self.orders, b'C', &[&[u8::from(on)]]);
        }
    }
}

impl Drop for Sight {
    fn drop(&mut self) {
        order(&self.orders, b'Q', &[]);
        *lock(&self.orders) = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(kind: u32, a: u32, b: u32, c: u32) -> Vec<u8> {
        [MARK, kind, a, b, c].iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    #[test]
    fn what_the_helper_writes_is_read_one_thing_at_a_time() {
        let mut stream = header(1, 3, 1, 0);
        stream.extend([7, 8, 9]);
        stream.extend(header(2, 2, 1, 5 | 3 << 8));
        stream.extend([10, 20, 30, 0, 1, 2, 3, 0]);
        stream.extend(header(3, 1, 1, 0));
        stream.extend([4, 5, 6, 0]);
        stream.extend(header(4, 3, 0, 0));
        stream.extend(header(4, 1, 0, 0));
        stream.extend(header(6, 2, 1, 90));
        stream.extend([5, 6]);
        stream.extend(header(5, 1, 1, 0));
        stream.extend([1, 2, 3, 0]);
        stream.extend(header(9, 0, 0, 0));
        let mut from = stream.as_slice();
        assert_eq!(
            read_step(&mut from).unwrap(),
            Step::Encoded(CameraUnit { data: vec![7, 8, 9], format: VideoFormat::H264, stamp: 0 })
        );
        let Step::Theirs(image, turns, seat) = read_step(&mut from).unwrap() else {
            panic!("a picture of the other side");
        };
        assert_eq!((image.resolution(), turns, seat), ([2, 1], 1, 3), "the turns are kept under four");
        assert_eq!(image.pixels()[0].to_array(), [30, 20, 10, 255], "red first");
        let Step::Mine(image) = read_step(&mut from).unwrap() else {
            panic!("a picture of the camera");
        };
        assert_eq!(image.pixels()[0].to_array(), [6, 5, 4, 255]);
        assert_eq!(read_step(&mut from).unwrap(), Step::Lost);
        assert_eq!(read_step(&mut from).unwrap(), Step::Trouble(Trouble::Denied));
        assert_eq!(
            read_step(&mut from).unwrap(),
            Step::Encoded(CameraUnit { data: vec![5, 6], format: VideoFormat::Vp8, stamp: 90 })
        );
        assert_eq!(read_step(&mut from).unwrap(), Step::Other, "a whole picture is read past");
        assert_eq!(read_step(&mut from).unwrap(), Step::Other);
        assert!(read_step(&mut from).is_err(), "and then the stream is over");
    }

    #[test]
    fn what_is_not_the_helpers_stream_is_refused_before_anything_is_allocated() {
        let mut wrong = header(2, 2, 2, 0);
        wrong[0] = b'X';
        assert!(read_step(&mut wrong.as_slice()).is_err());
        assert!(read_step(&mut header(2, LARGEST + 1, 10, 0).as_slice()).is_err());
        assert!(read_step(&mut header(3, 0, 10, 0).as_slice()).is_err());
        assert!(read_step(&mut header(1, HEAVIEST + 1, 0, 0).as_slice()).is_err());
    }

    #[test]
    fn the_cameras_pictures_go_to_the_call_and_one_it_has_no_room_for_asks_for_a_whole_one() {
        let mut stream = Vec::new();
        for index in 0..3u8 {
            stream.extend(header(1, 1, 0, 3000 * u32::from(index)));
            stream.push(index);
        }
        stream.extend(header(4, 3, 0, 0));
        stream.extend(header(3, 1, 1, 0));
        stream.extend([1, 2, 3, 0]);
        let seen = Mutex::new(Seen::default());
        let (camera_in, camera) = async_channel::bounded::<CameraUnit>(2);
        let (ask_in, ask) = async_channel::bounded::<()>(2);
        let mut refreshed = 0;
        pump(stream.as_slice(), &seen, &camera_in, &ask_in, || refreshed += 1);
        let unit = |data, stamp| CameraUnit { data, format: VideoFormat::H264, stamp };
        assert_eq!((camera.try_recv().unwrap(), camera.try_recv().unwrap()), (unit(vec![0], 0), unit(vec![1], 3000)));
        assert!(camera.try_recv().is_err(), "the third had no room");
        assert_eq!(refreshed, 1);
        assert!(ask.try_recv().is_ok(), "the decoder asked for a whole picture");
        let seen = lock(&seen);
        assert!(seen.mine.is_some());
        assert_eq!(seen.trouble, Some(Trouble::Gone), "the stream stopped: the helper went away");
    }

    #[test]
    fn each_person_of_a_group_keeps_a_seat_and_one_too_many_gets_none() {
        let seen = Mutex::new(Seen::default());
        let who = |index: usize| Jid::new(format!("5511{index:08}@s.whatsapp.net"));
        for index in 0..SEATS {
            assert_eq!(seat_of(&seen, &who(index)), Some(index as u8 + 1));
        }
        assert_eq!(seat_of(&seen, &who(2)), Some(3), "the same person, the same seat");
        assert_eq!(seat_of(&seen, &who(SEATS)), None, "no seat is left");
        lock(&seen).seats[4] = None;
        assert_eq!(seat_of(&seen, &who(SEATS)), Some(5), "a seat given up is taken by who comes next");
    }
}
