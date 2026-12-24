//! Opening what a message carries: the sharp photo, the audio, the video, the document.
//!
//! The conversation only has small previews. When the user clicks one, the account brings the
//! file to its private viewing folder (see `AccountHandle::fetch_media`) and this module decides
//! what happens with it: a photo goes to the viewer inside the window, and so does a video on
//! the Mac and on Windows; a sound is played, a document is shown by the system's Quick Look,
//! and anything can be copied to the Downloads folder, or to wherever the user says in the system's own window for saving.
//!
//! On the Mac, Quick Look is done by the system's own tool (`qlmanage`), as a child process.
//! Windows and Linux have none: see [`show`]. A sound is played by [`crate::speaker`], which
//! lets the user move about in it, and it plays on when the chat it is of leaves the screen.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Child;
#[cfg(not(target_os = "linux"))]
use std::process::Command;
#[cfg(target_os = "macos")]
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::ColorImage;
use zapspace_model::{AccountId, FetchError, Jid, MediaPart, Message, MessageId, MessageKind};

use crate::speaker::Playing;

/// One file of one message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MediaKey {
    pub account: AccountId,
    pub chat: Jid,
    pub id: MessageId,
    pub part: MediaPart,
}

/// What the user wants done with a file, once it is here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// Show the picture, big, inside the window.
    View,
    /// Play the sound.
    Play,
    /// Show it with the system's Quick Look (a video, a document).
    Look,
    /// Copy it to the Downloads folder.
    Save,
    /// Copy it to where the user says, under the name they give it.
    SaveAs,
    /// Keep a sticker somebody sent in the library, to send it too.
    Keep,
}

impl Want {
    /// What the menu and a screen reader call it.
    pub fn verb(self) -> &'static str {
        match self {
            Self::View => "Abrir",
            Self::Play => "Tocar",
            Self::Look => "Abrir com a Visualização Rápida",
            Self::Save => "Salvar em Downloads",
            Self::SaveAs => "Salvar como…",
            Self::Keep => "Guardar nas minhas figurinhas",
        }
    }

    /// What a click on the attachment of `message` does.
    pub fn by_default(message: &Message) -> Option<(Self, MediaPart)> {
        let sound = message.media.as_ref().is_some_and(|info| info.duration_ms > 0);
        Some(match message.kind {
            MessageKind::Image => (Self::View, MediaPart::Main),
            MessageKind::Sticker if sound => (Self::Play, MediaPart::StickerSound),
            MessageKind::Sticker => (Self::View, MediaPart::Main),
            MessageKind::Audio | MessageKind::Voice => (Self::Play, MediaPart::Main),
            MessageKind::Video | MessageKind::Document => (Self::Look, MediaPart::Main),
            _ => return None,
        })
    }
}

/// How an attachment is doing, for the bubble that shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Busy {
    Idle,
    /// The file is on its way.
    Loading,
    /// Its sound is playing; how far, from 0 to 1.
    Playing(f32),
}

/// How fast the sound of a message plays, against how it was recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Speed {
    #[default]
    One,
    OneTwo,
    OneHalf,
    Two,
    TwoHalf,
}

impl Speed {
    pub fn times(self) -> f32 {
        match self {
            Self::One => 1.0,
            Self::OneTwo => 1.2,
            Self::OneHalf => 1.5,
            Self::Two => 2.0,
            Self::TwoHalf => 2.5,
        }
    }

    /// What the button that changes it says.
    pub fn label(self) -> &'static str {
        match self {
            Self::One => "1×",
            Self::OneTwo => "1,2×",
            Self::OneHalf => "1,5×",
            Self::Two => "2×",
            Self::TwoHalf => "2,5×",
        }
    }

    /// The one a click on the button goes to: each faster than the last, then back.
    pub fn next(self) -> Self {
        match self {
            Self::One => Self::OneTwo,
            Self::OneTwo => Self::OneHalf,
            Self::OneHalf => Self::Two,
            Self::Two => Self::TwoHalf,
            Self::TwoHalf => Self::One,
        }
    }
}

/// What was asked of a file that has not arrived yet.
struct Waiting {
    want: Want,
    /// The name it gets when saved.
    name: String,
    duration: Duration,
    /// Where a sound starts, from 0 to 1 of the way through it.
    from: f32,
}

/// The picture on show over the window.
pub struct Viewer {
    pub key: MediaKey,
    pub path: PathBuf,
    /// The name it gets when saved.
    pub name: String,
    /// `None` while it is being opened.
    pub image: Option<Arc<ColorImage>>,
    pub failed: bool,
    /// It is a film: the viewer plays it instead of waiting for a picture.
    pub film: bool,
    /// It was sent to be seen a single time: it is not saved, copied or sent on, and
    /// the viewer does not go from it to the ones beside it.
    pub once: bool,
}

/// Everything that is open or being opened.
#[derive(Default)]
pub struct Opened {
    waiting: HashMap<MediaKey, Waiting>,
    pub viewer: Option<Viewer>,
    /// The message the viewer was last sent to from the one beside it, until it is on
    /// show: the next step goes on from there, and one that arrives late is not shown.
    pub stepped: Option<MessageId>,
    player: Player,
    /// How fast sounds play: kept from one sound to the next, while the window is open.
    speed: Speed,
    look: Option<Child>,
    /// Play without sound and open no window of the system: a script is at the controls.
    pub quiet: bool,
    /// What Quick Look was last asked to show.
    pub looked: Option<PathBuf>,
    /// The film of a status, here and waiting for the status on show to play it.
    pub story_reel: Option<(MediaKey, PathBuf)>,
}

/// What has to happen outside this module after a file arrived.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    /// Open the picture at `path` for the viewer.
    LoadPicture {
        key: MediaKey,
        path: PathBuf,
    },
    /// Make the sound at `path` ready to be played, then call `sound_ready`.
    PrepareSound {
        key: MediaKey,
        path: PathBuf,
    },
    /// Copy `from` to the Downloads folder as `name`.
    Save {
        from: PathBuf,
        name: String,
    },
    /// Ask the user where `from` goes, with `name` as the name to start from.
    SaveAs {
        from: PathBuf,
        name: String,
    },
    /// Put the sticker at `path` in the library.
    Keep {
        path: PathBuf,
    },
    /// Tell the user.
    Notice(String),
}

impl Opened {
    /// Notes that `want` was asked of `key`. Returns whether the file has to be asked for
    /// (false when the click stopped the sound that was playing).
    pub fn ask(&mut self, key: MediaKey, want: Want, message: &Message) -> bool {
        if want == Want::Play && self.player.is_playing(&key) {
            self.player.stop();
            return false;
        }
        let duration = Duration::from_millis(u64::from(message.media.as_ref().map_or(0, |info| info.duration_ms)));
        self.waiting.insert(key, Waiting { want, name: save_name(message), duration, from: 0.0 });
        true
    }

    /// The user clicked a place in the bars of the sound of `key`, `to` of the way through
    /// it (0 to 1): the sound goes on from there when it is playing, and starts there when
    /// it is not. Returns whether the file has to be asked for.
    pub fn ask_at(&mut self, key: MediaKey, message: &Message, to: f32) -> bool {
        if self.player.is_playing(&key) {
            self.player.seek(to);
            return false;
        }
        let asked = self.ask(key.clone(), Want::Play, message);
        if let Some(waiting) = self.waiting.get_mut(&key) {
            waiting.from = to.clamp(0.0, 1.0);
        }
        asked
    }

    /// The sound that is playing and how far it is, from 0 to 1.
    pub fn playing(&self) -> Option<(&MediaKey, f32)> {
        self.player.playing.as_ref().map(|sound| (&sound.key, sound.how_far()))
    }

    /// How fast sounds play.
    pub fn speed(&self) -> Speed {
        self.speed
    }

    /// The button of the speed was clicked: the sound that plays goes on faster (or, past
    /// the fastest, as it was recorded), and so do the ones played after it.
    pub fn next_speed(&mut self) {
        self.speed = self.speed.next();
        if let Some(playing) = &mut self.player.playing {
            playing.sound.set_speed(self.speed.times());
        }
    }

    /// Stops the sound that is playing.
    pub fn stop_sound(&mut self) {
        self.player.stop();
    }

    /// The chat on screen changed: what the system was showing for it is closed. A sound
    /// that is playing plays on.
    pub fn leave_chat(&mut self) {
        self.close_look();
    }

    /// Whether the file at `path`, of `key`, is still in use: awaited, on show in the
    /// viewer, playing, or shown by a program of the system.
    pub fn holds(&self, key: &MediaKey, path: &Path) -> bool {
        self.waiting.contains_key(key)
            || self.viewer.as_ref().is_some_and(|viewer| viewer.key == *key)
            || self.player.is_playing(key)
            || (self.look.is_some() && self.looked.as_deref() == Some(path))
    }

    /// Whether the user asked for the file of `key` and it has not arrived.
    pub fn is_waiting(&self, key: &MediaKey) -> bool {
        self.waiting.contains_key(key)
    }

    /// The account answered about `key`.
    pub fn arrived(&mut self, key: MediaKey, outcome: Result<PathBuf, FetchError>) -> Next {
        let Some(waiting) = self.waiting.remove(&key) else {
            return Next::Nothing;
        };
        let path = match outcome {
            Ok(path) => path,
            Err(reason) => return Next::Notice(fetch_error_text(reason).to_owned()),
        };
        // The viewer went on to another one while this was on its way.
        let passed = matches!(waiting.want, Want::View | Want::Look)
            && self.viewer.is_some()
            && self.stepped.as_ref().is_some_and(|stepped| *stepped != key.id);
        if passed {
            return Next::Nothing;
        }
        match waiting.want {
            Want::View => {
                self.stepped = None;
                self.viewer = Some(Viewer {
                    key: key.clone(),
                    path: path.clone(),
                    name: waiting.name,
                    image: None,
                    failed: false,
                    film: false,
                    once: false,
                });
                Next::LoadPicture { key, path }
            }
            Want::Play => {
                // Still awaited: a voice note has to be made playable first, off this thread.
                self.waiting.insert(key.clone(), waiting);
                Next::PrepareSound { key, path }
            }
            // A film plays inside the window, never in a program of the system: in the status
            // it belongs to, or in the viewer. Linux has no helper that plays one in the
            // window: there the film player of the system has it (see `show`).
            Want::Look if is_film(&path) && cfg!(any(target_os = "macos", windows)) => {
                if key.chat == Jid::new(Jid::STATUS) {
                    self.story_reel = Some((key, path));
                } else {
                    self.stepped = None;
                    self.viewer = Some(Viewer {
                        key,
                        path,
                        name: waiting.name,
                        image: None,
                        failed: false,
                        film: true,
                        once: false,
                    });
                }
                Next::Nothing
            }
            Want::Look => {
                self.look(&path);
                Next::Nothing
            }
            Want::Save => Next::Save { from: path, name: waiting.name },
            Want::SaveAs => Next::SaveAs { from: path, name: waiting.name },
            Want::Keep => Next::Keep { path },
        }
    }

    /// The sound of `key` can be played from `path`, or cannot be played at all. Returns what to
    /// tell the user, if anything.
    pub fn sound_ready(&mut self, key: MediaKey, path: Option<PathBuf>) -> Option<String> {
        let waiting = self.waiting.remove(&key)?;
        let (from, speed) = (waiting.from, self.speed.times());
        let played = path.is_some_and(|path| self.player.play(&path, key, waiting.duration, from, speed, self.quiet));
        (!played).then(|| CANNOT_PLAY.to_owned())
    }

    /// The viewer's picture was opened (or could not be).
    pub fn picture(&mut self, key: &MediaKey, image: Option<Arc<ColorImage>>) {
        if let Some(viewer) = self.viewer.as_mut().filter(|viewer| viewer.key == *key) {
            viewer.failed = image.is_none();
            viewer.image = image;
        }
    }

    #[cfg(test)]
    pub fn busy(&self, key: &MediaKey) -> Busy {
        self.busy_at(key.account, &key.chat, &key.id, key.part)
    }

    /// How the attachment of a message is doing. Asked by every bubble drawn: nothing is allocated.
    pub fn busy_at(&self, account: AccountId, chat: &Jid, id: &MessageId, part: MediaPart) -> Busy {
        let same = |key: &MediaKey| key.account == account && key.part == part && key.id == *id && key.chat == *chat;
        if let Some(sound) = self.player.playing.as_ref()
            && same(&sound.key)
        {
            return Busy::Playing(sound.how_far());
        }
        if self.waiting.keys().any(same) { Busy::Loading } else { Busy::Idle }
    }

    /// Call it every frame. Returns whether something is moving (a sound is playing, a file is
    /// awaited), so the window keeps drawing.
    pub fn tick(&mut self) -> bool {
        if let Some(child) = &mut self.look
            && !matches!(child.try_wait(), Ok(None))
        {
            self.look = None;
        }
        self.player.tick() || !self.waiting.is_empty()
    }

    /// Whether the speakers could not be opened for the last sound, said once.
    pub fn take_mute(&mut self) -> bool {
        std::mem::take(&mut self.player.mute)
    }

    /// Stops the sound and closes what the system is showing: the chat is gone, or the window closes.
    pub fn hush(&mut self) {
        self.player.stop();
        self.close_look();
    }

    fn look(&mut self, path: &Path) {
        self.close_look();
        self.looked = Some(path.to_owned());
        if self.quiet {
            return;
        }
        self.look = show(path);
    }

    /// The status on show moved on or was closed: a film that came for it is not played.
    pub fn close_story_film(&mut self) {
        self.story_reel = None;
    }

    fn close_look(&mut self) {
        if let Some(mut child) = self.look.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Shows a document without opening it. Quick Look only shows: unlike opening the file,
/// it never runs what a document carries.
#[cfg(target_os = "macos")]
fn show(path: &Path) -> Option<Child> {
    Command::new("qlmanage")
        .arg("-p")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Windows has no Quick Look, and opening a document would run what it carries: it is
/// shown selected in Explorer instead, and opening it is the user's own choice. Explorer
/// hands the window to the one already running and goes, so nothing is kept to close.
#[cfg(windows)]
fn show(path: &Path) -> Option<Child> {
    use std::os::windows::process::CommandExt as _;
    // Explorer reads `/select,` and the quoted path as one word, which Rust's own
    // quoting of arguments would not give it.
    let spawned = Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
    if let Ok(mut child) = spawned {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    None
}

/// Linux has no Quick Look either: a document is shown selected in the file manager, and
/// opening it is the user's own choice; a film is opened in the system's player. Neither
/// is kept to close.
#[cfg(target_os = "linux")]
fn show(path: &Path) -> Option<Child> {
    if is_film(path) {
        crate::xdg::open_elsewhere(path);
    } else {
        crate::xdg::show_in_folder(path);
    }
    None
}

/// Whether a file is a film, by the ending the engine gave it when it was fetched.
fn is_film(path: &Path) -> bool {
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| ["mp4", "m4v", "mov", "3gp"].iter().any(|film| ending.eq_ignore_ascii_case(film)))
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.close_look();
    }
}

/// A sound that is playing (see [`crate::speaker`]).
#[derive(Default)]
struct Player {
    playing: Option<Sound>,
    /// The last sound ended without being heard: the speakers could not be opened.
    mute: bool,
}

struct Sound {
    key: MediaKey,
    sound: Playing,
    started: Instant,
    /// How long the message says it is: what tells how far a sound is when its player does not.
    duration: Duration,
}

impl Sound {
    fn how_far(&self) -> f32 {
        self.sound.progress().unwrap_or_else(|| {
            if self.duration.is_zero() {
                0.0
            } else {
                (self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32()).min(1.0)
            }
        })
    }
}

impl Player {
    fn play(&mut self, path: &Path, key: MediaKey, duration: Duration, from: f32, speed: f32, quiet: bool) -> bool {
        self.stop();
        match Playing::start_seekable(path, quiet, from, speed) {
            Some(sound) => {
                self.playing = Some(Sound { key, sound, started: Instant::now(), duration });
                true
            }
            None => false,
        }
    }

    fn stop(&mut self) {
        self.playing = None;
    }

    fn is_playing(&self, key: &MediaKey) -> bool {
        self.playing.as_ref().is_some_and(|playing| playing.key == *key)
    }

    fn seek(&mut self, to: f32) {
        if let Some(playing) = &mut self.playing {
            playing.sound.seek(to);
        }
    }

    /// Notices the end of the sound. Returns whether one is still playing.
    fn tick(&mut self) -> bool {
        if let Some(playing) = &mut self.playing
            && playing.sound.is_over()
        {
            self.mute = playing.sound.was_mute();
            self.playing = None;
        }
        self.playing.is_some()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What is said of a sound that could not be played.
pub const CANNOT_PLAY: &str = "Não foi possível tocar este áudio.";

pub fn fetch_error_text(reason: FetchError) -> &'static str {
    match reason {
        FetchError::Offline => "Este número está sem conexão: o arquivo abre quando ela voltar.",
        FetchError::Gone => {
            "O WhatsApp não guarda mais este arquivo e o celular não o reenviou. Abra o WhatsApp no celular e tente de novo."
        }
        FetchError::NotMedia => "Esta mensagem não tem um arquivo que possa ser aberto.",
        FetchError::Failed => "Não foi possível baixar o arquivo. Tente de novo.",
    }
}

/// The name a saved file gets: a document keeps its own, anything else is named after what it is.
pub fn save_name(message: &Message) -> String {
    let own = message.media.as_ref().and_then(|info| info.file_name.as_deref()).map(clean_name).unwrap_or_default();
    if !own.is_empty() {
        return own;
    }
    let what = match message.kind {
        MessageKind::Image => "Foto",
        MessageKind::Video => "Vídeo",
        MessageKind::Voice => "Nota de voz",
        MessageKind::Audio => "Áudio",
        MessageKind::Sticker => "Figurinha",
        _ => "Arquivo",
    };
    // The file's own extension is added when it is copied.
    format!("{what} do ZapSpace")
}

/// A name with nothing in it that could make it a path. Windows refuses a few signs more
/// in a name than the others do.
fn clean_name(name: &str) -> String {
    let unfit = |c: char| {
        matches!(c, '/' | ':' | '\\')
            || c.is_control()
            || (cfg!(windows) && matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    };
    let cleaned: String = name.chars().map(|c| if unfit(c) { '-' } else { c }).collect();
    cleaned.trim().trim_start_matches('.').chars().take(120).collect::<String>().trim().to_owned()
}

/// A name and the ending that says what kind of file it is, when it has one: what comes
/// after the last dot, if it is short and made of letters and digits alone.
fn split_ending(name: &str) -> Option<(&str, &str)> {
    name.rsplit_once('.').filter(|(stem, ending)| {
        !stem.is_empty() && !ending.is_empty() && ending.len() <= 8 && ending.chars().all(char::is_alphanumeric)
    })
}

/// The name the copy of `from` goes by: `name`, made fit to be one, with the ending of
/// `from` when it has none of its own. Returns it in two, the ending last.
fn fitted_name(from: &Path, name: &str) -> (String, String) {
    let name = clean_name(name);
    let name = if name.is_empty() { "Arquivo do ZapSpace".to_owned() } else { name };
    match split_ending(&name) {
        Some((stem, ending)) => (stem.to_owned(), ending.to_owned()),
        None => {
            let ending = from.extension().and_then(|ending| ending.to_str()).unwrap_or("bin").to_owned();
            (name.trim_end_matches('.').to_owned(), ending)
        }
    }
}

/// The name the system's window for saving starts from: the one the copy of `from` would
/// get in the Downloads folder, with its ending.
pub fn suggested_name(from: &Path, name: &str) -> String {
    let (stem, ending) = fitted_name(from, name);
    format!("{stem}.{ending}")
}

/// Copies `from` into `folder` as `name` (given the extension of `from` if it has none), never
/// over a file that is there: a number is added instead. Returns the name it got.
pub fn save_copy(from: &Path, folder: &Path, name: &str) -> std::io::Result<String> {
    let (stem, extension) = fitted_name(from, name);
    std::fs::create_dir_all(folder)?;
    for attempt in 1..=999 {
        let candidate =
            if attempt == 1 { format!("{stem}.{extension}") } else { format!("{stem} ({attempt}).{extension}") };
        let to = folder.join(&candidate);
        // `create_new` is what keeps two saves, or a file that is there, from being run over.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&to) {
            Ok(mut file) => {
                let copied = std::fs::File::open(from).and_then(|mut source| std::io::copy(&mut source, &mut file));
                return match copied {
                    Ok(_) => Ok(candidate),
                    Err(failure) => {
                        let _ = std::fs::remove_file(&to);
                        Err(failure)
                    }
                };
            }
            Err(failure) if failure.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(failure) => return Err(failure),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "too many files with this name"))
}

/// A file the user wants saved where they say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveAsk {
    /// The file, as it was brought from the server.
    pub from: PathBuf,
    /// The name the system's window starts from, with its ending.
    pub name: String,
    /// The folder it opens in, when one is known.
    pub folder: Option<PathBuf>,
}

/// Copies `from` to `to`, the place the user chose in the system's window for saving. A
/// file that is there is replaced: the window asked about it before it let the name
/// through. A name left without an ending gets the one of `from`, and that one is new to
/// the window, so it never replaces anything (a number is added instead). Returns where
/// the copy is.
pub fn save_as(from: &Path, to: &Path) -> std::io::Result<PathBuf> {
    let nowhere = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "not the path of a file");
    let folder = to.parent().filter(|folder| !folder.as_os_str().is_empty()).ok_or_else(nowhere)?;
    let name = to.file_name().ok_or_else(nowhere)?;
    if let Some(name) = name.to_str()
        && split_ending(name).is_none()
    {
        return save_copy(from, folder, name).map(|name| folder.join(name));
    }
    // Written beside it first: a copy that fails half way leaves what was there as it was.
    let mut partial = std::ffi::OsString::from(".");
    partial.push(name);
    partial.push(".zapspace-salvando");
    let partial = folder.join(partial);
    let written = std::fs::File::open(from)
        .and_then(|mut source| std::io::copy(&mut source, &mut std::fs::File::create(&partial)?))
        .and_then(|_| std::fs::rename(&partial, to));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written.map(|()| to.to_owned())
}

/// Asks the user where the file of `ask` goes, through `choose` (the system's window: it
/// is given the name and the folder to start from, and waits for the user), and copies
/// it there. `Ok(None)` means they changed their mind, and nothing was written. `Err`
/// is what to tell them.
pub fn save_where_asked(
    ask: &SaveAsk,
    choose: impl FnOnce(&str, Option<&Path>) -> Result<Option<PathBuf>, String>,
) -> Result<Option<PathBuf>, String> {
    let Some(to) = choose(&ask.name, ask.folder.as_deref().filter(|folder| folder.is_dir()))? else {
        return Ok(None);
    };
    save_as(&ask.from, &to).map(Some).map_err(|_| {
        let folder = to.parent().and_then(Path::file_name).map(|folder| folder.to_string_lossy().into_owned());
        match folder {
            Some(folder) => format!("Não foi possível salvar: não consegui gravar na pasta \"{folder}\"."),
            None => "Não foi possível salvar: não consegui gravar nesse lugar.".to_owned(),
        }
    })
}

/// The user's Downloads folder.
pub fn downloads() -> Option<PathBuf> {
    // Windows names the user's folder in a variable of its own.
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE").filter(|_| cfg!(windows)))?;
    Some(PathBuf::from(home).join("Downloads"))
}

#[cfg(test)]
mod tests {
    use zapspace_model::{DeliveryStatus, MediaInfo, Timestamp};

    use super::*;

    fn message(kind: MessageKind, info: MediaInfo) -> Message {
        Message {
            id: MessageId::new("3EB0AAAA"),
            chat: Jid::new("5511911112222@s.whatsapp.net"),
            sender: Jid::new("5511911112222@s.whatsapp.net"),
            sender_name: None,
            from_me: false,
            timestamp: Timestamp::now(),
            kind,
            text: None,
            status: DeliveryStatus::Delivered,
            edited: false,
            forwarded: false,
            media: Some(info),
            raw: None,
            quote: None,
            extra: None,
        }
    }

    #[test]
    fn a_film_is_told_from_a_document_by_its_ending() {
        assert!(is_film(Path::new("/tmp/a/3EB0.mp4")));
        assert!(is_film(Path::new("clip.MOV")));
        assert!(!is_film(Path::new("contrato.pdf")));
        assert!(!is_film(Path::new("mp4")));
    }

    fn quiet() -> Opened {
        let mut opened = Opened::default();
        opened.quiet = true;
        opened
    }

    fn key(part: MediaPart) -> MediaKey {
        MediaKey {
            account: AccountId::from_u128(1),
            chat: Jid::new("5511911112222@s.whatsapp.net"),
            id: MessageId::new("3EB0AAAA"),
            part,
        }
    }

    #[test]
    fn a_click_does_what_the_kind_of_attachment_calls_for() {
        let plain = MediaInfo::default();
        let loud = MediaInfo { duration_ms: 1500, ..MediaInfo::default() };
        let by = |kind, info: &MediaInfo| Want::by_default(&message(kind, info.clone()));
        assert_eq!(by(MessageKind::Image, &plain), Some((Want::View, MediaPart::Main)));
        assert_eq!(by(MessageKind::Voice, &loud), Some((Want::Play, MediaPart::Main)));
        assert_eq!(by(MessageKind::Audio, &plain), Some((Want::Play, MediaPart::Main)));
        assert_eq!(by(MessageKind::Video, &loud), Some((Want::Look, MediaPart::Main)));
        assert_eq!(by(MessageKind::Document, &plain), Some((Want::Look, MediaPart::Main)));
        assert_eq!(by(MessageKind::Sticker, &plain), Some((Want::View, MediaPart::Main)));
        assert_eq!(by(MessageKind::Sticker, &loud), Some((Want::Play, MediaPart::StickerSound)));
        assert_eq!(by(MessageKind::Text, &plain), None);
    }

    #[test]
    fn going_on_from_one_picture_to_the_next_shows_only_the_last_one_asked_for() {
        let mut opened = quiet();
        let photo = message(MessageKind::Image, MediaInfo::default());
        let of = |id: &str| MediaKey { id: MessageId::new(id), ..key(MediaPart::Main) };
        assert!(opened.ask(of("a"), Want::View, &photo));
        opened.arrived(of("a"), Ok(PathBuf::from("/tmp/viewing/a.jpg")));
        // Two steps in a row: the first is still on its way when the second is asked.
        for id in ["b", "c"] {
            opened.stepped = Some(MessageId::new(id));
            assert!(opened.ask(of(id), Want::View, &photo));
        }
        assert_eq!(opened.arrived(of("b"), Ok(PathBuf::from("/tmp/viewing/b.jpg"))), Next::Nothing);
        assert_eq!(opened.viewer.as_ref().unwrap().key, of("a"), "what was passed by is not shown");
        let next = opened.arrived(of("c"), Ok(PathBuf::from("/tmp/viewing/c.jpg")));
        assert!(matches!(next, Next::LoadPicture { .. }));
        assert_eq!(opened.viewer.as_ref().unwrap().key, of("c"));
        assert!(opened.stepped.is_none(), "it is on show: the next step goes on from it");

        // One that cannot be had leaves the viewer as it is, and the next step goes past it.
        opened.stepped = Some(MessageId::new("d"));
        assert!(opened.ask(of("d"), Want::View, &photo));
        assert!(matches!(opened.arrived(of("d"), Err(FetchError::Gone)), Next::Notice(_)));
        assert_eq!(opened.viewer.as_ref().unwrap().key, of("c"));
        assert_eq!(opened.stepped, Some(MessageId::new("d")));
    }

    #[test]
    fn a_photo_waits_then_goes_to_the_viewer_and_a_failure_says_why() {
        let mut opened = quiet();
        let photo = message(MessageKind::Image, MediaInfo::default());
        assert!(opened.ask(key(MediaPart::Main), Want::View, &photo));
        assert_eq!(opened.busy(&key(MediaPart::Main)), Busy::Loading);
        assert!(opened.tick(), "the window keeps drawing while a file is awaited");

        let path = PathBuf::from("/tmp/viewing/abc-a.jpg");
        let next = opened.arrived(key(MediaPart::Main), Ok(path.clone()));
        assert_eq!(next, Next::LoadPicture { key: key(MediaPart::Main), path });
        assert_eq!(opened.busy(&key(MediaPart::Main)), Busy::Idle);
        let viewer = opened.viewer.as_ref().unwrap();
        assert!(viewer.image.is_none() && !viewer.failed);
        opened.picture(&key(MediaPart::Main), None);
        assert!(opened.viewer.as_ref().unwrap().failed);

        // An answer nobody is waiting for changes nothing.
        assert_eq!(opened.arrived(key(MediaPart::Main), Err(FetchError::Gone)), Next::Nothing);
        assert!(opened.ask(key(MediaPart::Main), Want::Save, &photo));
        let Next::Notice(text) = opened.arrived(key(MediaPart::Main), Err(FetchError::Gone)) else {
            panic!("a failure is told");
        };
        assert!(text.contains("não guarda mais"), "{text}");
        assert!(!opened.tick());
    }

    #[test]
    fn a_film_plays_in_the_window_and_only_on_linux_in_the_system() {
        let path = PathBuf::from("/tmp/viewing/abc-a.mp4");
        let mut opened = quiet();
        opened.ask(key(MediaPart::Main), Want::Look, &message(MessageKind::Video, MediaInfo::default()));
        assert_eq!(opened.arrived(key(MediaPart::Main), Ok(path.clone())), Next::Nothing);
        if cfg!(target_os = "linux") {
            assert_eq!(opened.looked.as_deref(), Some(path.as_path()));
        } else {
            assert!(opened.viewer.as_ref().is_some_and(|viewer| viewer.film && viewer.path == path));
            assert_eq!(opened.looked, None, "no other program is opened");
        }

        // The film of a status goes to the status on show.
        let mut opened = quiet();
        let story = MediaKey { chat: Jid::new(Jid::STATUS), ..key(MediaPart::Main) };
        opened.ask(story.clone(), Want::Look, &message(MessageKind::Video, MediaInfo::default()));
        opened.arrived(story.clone(), Ok(path.clone()));
        assert!(opened.viewer.is_none());
        assert_eq!(opened.story_reel.is_some(), !cfg!(target_os = "linux"));
    }

    #[test]
    fn a_document_is_shown_by_the_system_and_saved_under_its_own_name() {
        let mut opened = quiet();
        let info = MediaInfo { file_name: Some("../Proposta: final.pdf".into()), ..MediaInfo::default() };
        let document = message(MessageKind::Document, info);
        opened.ask(key(MediaPart::Main), Want::Look, &document);
        let path = PathBuf::from("/tmp/viewing/abc-a.pdf");
        assert_eq!(opened.arrived(key(MediaPart::Main), Ok(path.clone())), Next::Nothing);
        assert_eq!(opened.looked.as_deref(), Some(path.as_path()));

        opened.ask(key(MediaPart::Main), Want::Save, &document);
        assert_eq!(
            opened.arrived(key(MediaPart::Main), Ok(path.clone())),
            Next::Save { from: path, name: "-Proposta- final.pdf".into() }
        );
        assert_eq!(save_name(&message(MessageKind::Voice, MediaInfo::default())), "Nota de voz do ZapSpace");

        // A sticker somebody sent goes to the library from its file.
        let sticker = message(MessageKind::Sticker, MediaInfo::default());
        let file = PathBuf::from("/tmp/viewing/abc-a.webp");
        opened.ask(key(MediaPart::Main), Want::Keep, &sticker);
        assert_eq!(opened.arrived(key(MediaPart::Main), Ok(file.clone())), Next::Keep { path: file });
    }

    #[test]
    fn saving_never_runs_over_a_file_and_gives_a_nameless_one_its_extension() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("0123abcd-a.jpg");
        std::fs::write(&from, b"picture").unwrap();
        let to = dir.path().join("Downloads");

        assert_eq!(save_copy(&from, &to, "Foto do ZapSpace").unwrap(), "Foto do ZapSpace.jpg");
        assert_eq!(save_copy(&from, &to, "Foto do ZapSpace").unwrap(), "Foto do ZapSpace (2).jpg");
        assert_eq!(save_copy(&from, &to, "relatório.final.pdf").unwrap(), "relatório.final.pdf");
        assert_eq!(save_copy(&from, &to, "../../escapou.txt").unwrap(), "-..-escapou.txt");
        assert_eq!(save_copy(&from, &to, "  ").unwrap(), "Arquivo do ZapSpace.jpg");
        assert_eq!(std::fs::read(to.join("Foto do ZapSpace (2).jpg")).unwrap(), b"picture");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2, "nothing was written outside the folder");
        assert!(save_copy(&dir.path().join("gone.jpg"), &to, "x").is_err());
        assert!(!to.join("x.jpg").exists(), "a copy that failed leaves no empty file");
    }

    #[test]
    fn saving_somewhere_else_waits_for_the_file_and_then_asks_where() {
        let mut opened = quiet();
        let video = message(MessageKind::Video, MediaInfo { duration_ms: 9000, ..MediaInfo::default() });
        assert_eq!(Want::SaveAs.verb(), "Salvar como…");
        assert!(opened.ask(key(MediaPart::Main), Want::SaveAs, &video), "it is brought first, like any other");
        assert_eq!(opened.busy(&key(MediaPart::Main)), Busy::Loading);
        let path = PathBuf::from("/tmp/viewing/abc-a.mp4");
        assert_eq!(
            opened.arrived(key(MediaPart::Main), Ok(path.clone())),
            Next::SaveAs { from: path, name: "Vídeo do ZapSpace".into() }
        );
        assert!(opened.viewer.is_none(), "nothing is shown: it was only to be saved");
        // One that cannot be had says why, and no window is asked for.
        assert!(opened.ask(key(MediaPart::Main), Want::SaveAs, &video));
        assert!(matches!(opened.arrived(key(MediaPart::Main), Err(FetchError::Offline)), Next::Notice(_)));
    }

    #[test]
    fn the_window_for_saving_starts_from_a_name_with_the_ending_of_the_file() {
        let photo = Path::new("/tmp/viewing/0123abcd-a.jpg");
        assert_eq!(suggested_name(photo, "Foto do ZapSpace"), "Foto do ZapSpace.jpg");
        assert_eq!(
            suggested_name(Path::new("/tmp/viewing/9f-a.ogg"), "Nota de voz do ZapSpace"),
            "Nota de voz do ZapSpace.ogg"
        );
        assert_eq!(suggested_name(Path::new("/tmp/viewing/9f-a.mp4"), "Vídeo do ZapSpace"), "Vídeo do ZapSpace.mp4");
        // A document keeps the name and the ending it came with, whatever the file is called here.
        assert_eq!(suggested_name(Path::new("/tmp/viewing/9f-a.bin"), "relatório.final.pdf"), "relatório.final.pdf");
        // What looks like an ending and is not one does not count.
        assert_eq!(suggested_name(photo, "Praia. Dia 2"), "Praia. Dia 2.jpg");
        assert_eq!(suggested_name(photo, "Praia."), "Praia.jpg");
        assert_eq!(suggested_name(photo, "  "), "Arquivo do ZapSpace.jpg");
        assert_eq!(suggested_name(photo, "../../escapou"), "-..-escapou.jpg", "never a path");
        assert_eq!(suggested_name(Path::new("/tmp/viewing/sem-final"), "Arquivo"), "Arquivo.bin");
        // Windows refuses a few signs more in a name.
        let asked = suggested_name(photo, "O que é isto?");
        assert_eq!(asked, if cfg!(windows) { "O que é isto-.jpg" } else { "O que é isto?.jpg" });
    }

    #[test]
    fn saving_where_the_user_said_replaces_only_what_the_window_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("0123abcd-a.jpg");
        std::fs::write(&from, b"picture").unwrap();
        let folder = dir.path().join("Fotos");
        std::fs::create_dir(&folder).unwrap();

        // The name as it was chosen, ending and all.
        let chosen = folder.join("Praia.jpg");
        assert_eq!(save_as(&from, &chosen).unwrap(), chosen);
        assert_eq!(std::fs::read(&chosen).unwrap(), b"picture");
        // The user may give it another ending: it is their file.
        assert_eq!(save_as(&from, &folder.join("Praia.jpeg")).unwrap(), folder.join("Praia.jpeg"));
        // A file that is there was asked about by the window: it is replaced.
        std::fs::write(&chosen, b"an older picture").unwrap();
        assert_eq!(save_as(&from, &chosen).unwrap(), chosen);
        assert_eq!(std::fs::read(&chosen).unwrap(), b"picture");

        // A name left without an ending gets the one of the file...
        assert_eq!(save_as(&from, &folder.join("Serra")).unwrap(), folder.join("Serra.jpg"));
        // ...and that name the window never asked about: nothing is replaced.
        std::fs::write(folder.join("Mar.jpg"), b"somebody else's").unwrap();
        assert_eq!(save_as(&from, &folder.join("Mar")).unwrap(), folder.join("Mar (2).jpg"));
        assert_eq!(std::fs::read(folder.join("Mar.jpg")).unwrap(), b"somebody else's");

        // A copy that fails leaves what was there as it was, and nothing half written.
        std::fs::write(&chosen, b"kept").unwrap();
        assert!(save_as(&dir.path().join("gone.jpg"), &chosen).is_err());
        assert_eq!(std::fs::read(&chosen).unwrap(), b"kept");
        assert!(save_as(&from, &dir.path().join("no such folder").join("x.jpg")).is_err());
        let mut left: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["Mar (2).jpg", "Mar.jpg", "Praia.jpeg", "Praia.jpg", "Serra.jpg"]);
        assert!(save_as(&from, Path::new("Praia.jpg")).is_err(), "a bare name is no place");
    }

    #[test]
    fn the_window_for_saving_is_asked_and_giving_up_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("0123abcd-a.jpg");
        std::fs::write(&from, b"picture").unwrap();
        let folder = dir.path().join("Fotos");
        std::fs::create_dir(&folder).unwrap();
        let ask = SaveAsk { from: from.clone(), name: "Foto do ZapSpace.jpg".into(), folder: Some(folder.clone()) };

        // The window starts from the name and the folder; the user gives up.
        let gave_up = save_where_asked(&ask, |name, start| {
            assert_eq!((name, start), ("Foto do ZapSpace.jpg", Some(folder.as_path())));
            Ok(None)
        });
        assert_eq!(gave_up, Ok(None));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "nothing was written");

        // The user chooses a place: the copy is there.
        let chosen = folder.join("Praia.jpg");
        assert_eq!(save_where_asked(&ask, |_, _| Ok(Some(chosen.clone()))), Ok(Some(chosen.clone())));
        assert_eq!(std::fs::read(&chosen).unwrap(), b"picture");

        // A folder that is gone is not where the window starts.
        let lost = SaveAsk { folder: Some(dir.path().join("apagada")), ..ask.clone() };
        let started = save_where_asked(&lost, |_, start| {
            assert_eq!(start, None);
            Ok(None)
        });
        assert_eq!(started, Ok(None));

        // A window that did not open says so in its own words, and a copy that failed names the folder.
        let closed = save_where_asked(&ask, |_, _| Err("O sistema não abriu a janela.".to_owned()));
        assert_eq!(closed, Err("O sistema não abriu a janela.".to_owned()));
        let nowhere = dir.path().join("Sem pasta").join("x.jpg");
        let failed = save_where_asked(&ask, |_, _| Ok(Some(nowhere.clone()))).unwrap_err();
        assert_eq!(failed, "Não foi possível salvar: não consegui gravar na pasta \"Sem pasta\".");
    }

    #[test]
    fn a_sound_plays_to_its_end_and_a_second_click_stops_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tom.wav");
        let samples: Vec<i16> = (0..3200).map(|i| ((f64::from(i) * 0.3).sin() * 3000.0) as i16).collect();
        std::fs::write(&path, zapspace_media::voice::wav::write(16_000, &samples)).unwrap();
        let voice = message(MessageKind::Voice, MediaInfo { duration_ms: 200, ..MediaInfo::default() });
        let mut opened = quiet();

        assert!(opened.ask(key(MediaPart::Main), Want::Play, &voice));
        let next = opened.arrived(key(MediaPart::Main), Ok(path.clone()));
        assert_eq!(next, Next::PrepareSound { key: key(MediaPart::Main), path: path.clone() });
        assert_eq!(opened.busy(&key(MediaPart::Main)), Busy::Loading, "still awaited while it is made ready");
        assert_eq!(opened.sound_ready(key(MediaPart::Main), Some(path.clone())), None);
        assert!(matches!(opened.busy(&key(MediaPart::Main)), Busy::Playing(_)));
        assert_eq!(opened.busy(&key(MediaPart::StickerSound)), Busy::Idle);
        // A click while it plays stops it, and asks for nothing.
        assert!(!opened.ask(key(MediaPart::Main), Want::Play, &voice));
        assert_eq!(opened.busy(&key(MediaPart::Main)), Busy::Idle);

        // Played again and left alone, it ends by itself.
        assert!(opened.ask(key(MediaPart::Main), Want::Play, &voice));
        opened.arrived(key(MediaPart::Main), Ok(path.clone()));
        opened.sound_ready(key(MediaPart::Main), Some(path.clone()));
        let started = Instant::now();
        while opened.tick() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(opened.busy(&key(MediaPart::Main)), Busy::Idle, "the end of the sound is noticed");

        // A click in its bars starts it there, and another, while it plays, takes it elsewhere.
        let long: Vec<i16> = vec![0; 32_000];
        std::fs::write(&path, zapspace_media::voice::wav::write(16_000, &long)).unwrap();
        assert!(opened.ask_at(key(MediaPart::Main), &voice, 0.5));
        opened.arrived(key(MediaPart::Main), Ok(path.clone()));
        opened.sound_ready(key(MediaPart::Main), Some(path.clone()));
        let Busy::Playing(at) = opened.busy(&key(MediaPart::Main)) else { panic!("it plays") };
        assert!((0.5..0.6).contains(&at), "{at}");
        assert!(!opened.ask_at(key(MediaPart::Main), &voice, 0.1), "nothing is asked for: it is here");
        let Busy::Playing(at) = opened.busy(&key(MediaPart::Main)) else { panic!("it plays on") };
        assert!((0.1..0.2).contains(&at), "{at}");
        // The button of the speed goes round, and the sound goes on from where it was.
        let seen: Vec<&str> = (0..5)
            .map(|_| {
                opened.next_speed();
                opened.speed().label()
            })
            .collect();
        assert_eq!(seen, ["1,2×", "1,5×", "2×", "2,5×", "1×"]);
        assert!(matches!(opened.busy(&key(MediaPart::Main)), Busy::Playing(at) if (0.1..0.3).contains(&at)));
        // Leaving the chat closes what the system shows, and the sound plays on.
        opened.leave_chat();
        assert_eq!(opened.playing().map(|(playing, _)| playing.clone()), Some(key(MediaPart::Main)));
        opened.stop_sound();
        assert!(opened.playing().is_none());

        // A sound of a kind that cannot be played says so, and one nobody waits for says nothing.
        assert!(opened.ask(key(MediaPart::Main), Want::Play, &voice));
        assert!(opened.sound_ready(key(MediaPart::Main), None).unwrap().contains("tocar"));
        assert_eq!(opened.sound_ready(key(MediaPart::Main), None), None);
    }
}
