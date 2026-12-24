//! Attaching files to a chat: what the user has chosen and not sent yet, the
//! background work that opens and prepares it, and what that work reports back.
//!
//! The window never waits for a file. Choosing one (the file dialog, a drop, a
//! paste) only adds it to the *sheet*, the window that shows what is about to go;
//! a worker thread then looks at each file, off the window's thread, and opens
//! each picture for its preview. When the user says send, the same worker makes
//! each file ready (shrinks, converts, previews it) and hands it to the account.
//! It does one thing at a time, in order, so neither the order of what is sent
//! nor the memory that pictures take while they are decoded depends on how many
//! files were chosen.
//!
//! Everything here is plain data and functions: the sheet and the editor are
//! drawn elsewhere, and the tests run with no window.

use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};

use eframe::egui::ColorImage;
use zapspace_core::{AccountHandle, Workspace};
use zapspace_editor::{Editor, Fonts, History};
use zapspace_media::image::imageops::FilterType;
use zapspace_media::image::{DynamicImage, RgbaImage};
use zapspace_media::{
    Cancel, Class, Intent, MediaError, PhotoOptions, STATUS_PART, classify, load_picture, prepare, prepare_picture,
    prepare_video_parts, sticker, voice,
};
use zapspace_model::{AccountId, Jid, MessageId, MessageKind, Timestamp};
use zapspace_store::{Added, Archive, StickerData, StickerEntry};

use crate::format;
use crate::open::{self, MediaKey};
use crate::state::Msg;

/// Most files in one sheet: what a folder of photos of one occasion comes to. Each picture
/// is kept decoded for its preview, so there has to be an end to it.
pub const MAX_ITEMS: usize = 50;
/// The longest side of the picture the sheet shows, in pixels.
const PREVIEW_SIDE: u32 = 960;

/// Where an attachment is going.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub account: AccountId,
    pub chat: Jid,
}

/// What the user chose.
#[derive(Clone)]
pub enum Source {
    /// A file on the disk, from the file dialog or a drop.
    File(PathBuf),
    /// A picture from the clipboard (a screenshot, say), already small enough to send.
    Pasted(Arc<RgbaImage>),
}

impl Source {
    /// What the user would call it.
    fn name(&self) -> String {
        match self {
            Self::File(path) => {
                path.file_name().map_or_else(|| "arquivo".to_owned(), |n| n.to_string_lossy().into_owned())
            }
            Self::Pasted(_) => "Imagem colada".to_owned(),
        }
    }
}

/// How far the worker is with looking at a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Load {
    Opening,
    Ready,
    /// It cannot be sent; the text says why, in a few words.
    Failed(String),
}

/// One file in the sheet.
pub struct Item {
    pub id: u64,
    pub source: Source,
    pub name: String,
    /// What the file is; known once the worker has looked at it.
    pub class: Option<Class>,
    /// Bytes on the disk (0 for a pasted picture).
    pub size: u64,
    pub caption: String,
    /// Send it as it is, as a document, instead of as a photo or a video.
    pub as_document: bool,
    /// Make a sticker of the picture: it is sent as one and kept in the library.
    pub as_sticker: bool,
    /// The audio file the sticker plays, if the user gave it one.
    pub sound: Option<PathBuf>,
    /// Whoever receives it opens it a single time (see [`Item::goes_once`]).
    pub once: bool,
    /// The service it goes through has things that are seen a single time.
    pub once_offered: bool,
    pub load: Load,
    /// It is going to the account's status, which takes photos and videos only.
    pub for_status: bool,
    /// The size of the picture the sheet shows, once there is one (what is not a picture has none).
    pub picture: Option<[usize; 2]>,
    /// A picture that is not on screen yet: whoever draws the sheet takes it and keeps it as a texture.
    pub preview: Option<Arc<ColorImage>>,
    /// What the user has done to the picture, once they have opened the editor on it.
    pub editor: Option<Box<Editor>>,
    /// The worker is opening the picture for the editor.
    pub opening_editor: bool,
    cancel: Cancel,
}

impl Item {
    fn new(id: u64, source: Source) -> Self {
        Self {
            id,
            name: source.name(),
            source,
            class: None,
            size: 0,
            caption: String::new(),
            as_document: false,
            as_sticker: false,
            sound: None,
            once: false,
            once_offered: false,
            load: Load::Opening,
            for_status: false,
            picture: None,
            preview: None,
            editor: None,
            opening_editor: false,
            cancel: Cancel::new(),
        }
    }

    pub fn is_ready(&self) -> bool {
        self.load == Load::Ready
    }

    /// How it will go out, which is what decides what can be done to it.
    pub fn sent_as(&self) -> Option<Class> {
        if self.as_document { Some(Class::Document) } else { self.class }
    }

    /// A picture can be made into a sticker.
    pub fn can_be_sticker(&self) -> bool {
        self.is_ready() && self.class == Some(Class::Image) && !self.for_status
    }

    /// Whether it goes as a sticker.
    pub fn is_sticker(&self) -> bool {
        self.as_sticker && self.class == Some(Class::Image)
    }

    /// Turns the sticker on or off. A sticker is never a document, and only a sticker has a sound.
    pub fn set_sticker(&mut self, on: bool) {
        self.as_sticker = on && self.class == Some(Class::Image);
        if self.as_sticker {
            self.as_document = false;
        } else {
            self.sound = None;
        }
    }

    /// The name of the sticker's sound, for the sheet.
    pub fn sound_name(&self) -> Option<String> {
        let name = self.sound.as_ref()?.file_name()?;
        Some(name.to_string_lossy().into_owned())
    }

    /// A photo, a video or an audio can go to be opened a single time, where the service
    /// has that: not a sticker, not a document, not what is published as a status.
    pub fn can_be_once(&self) -> bool {
        self.is_ready()
            && self.once_offered
            && !self.for_status
            && !self.is_sticker()
            && matches!(self.sent_as(), Some(Class::Image | Class::Video | Class::Audio))
    }

    /// Whether it goes to be opened a single time.
    pub fn goes_once(&self) -> bool {
        self.once && self.can_be_once()
    }

    /// A photo that is not going as a document can be cropped and drawn on.
    pub fn can_edit(&self) -> bool {
        self.is_ready() && self.sent_as() == Some(Class::Image)
    }

    /// Photos and videos can also go as they are, as a document. A pasted picture has no file to send.
    pub fn can_be_document(&self) -> bool {
        self.is_ready()
            && !self.is_sticker()
            && !self.for_status
            && matches!(self.class, Some(Class::Image | Class::Video))
            && matches!(self.source, Source::File(_))
    }

    /// Everything but an audio file and a sticker can carry a line of text.
    pub fn can_have_caption(&self) -> bool {
        self.is_ready() && self.sent_as() != Some(Class::Audio) && !self.is_sticker()
    }

    /// Whether the user has changed the picture.
    pub fn is_edited(&self) -> bool {
        self.editor.as_ref().is_some_and(|editor| editor.is_edited())
    }
}

/// What the user is about to send: the files, and which one is on show.
pub struct Sheet {
    pub target: Target,
    pub items: Vec<Item>,
    pub current: usize,
    /// The item whose editor is open.
    pub editing: Option<u64>,
    /// The people chosen from the list while a caption was written, in a group.
    pub pointed: Vec<crate::state::Person>,
}

impl Sheet {
    /// The item being edited.
    pub fn editing_item_mut(&mut self) -> Option<&mut Item> {
        let id = self.editing?;
        self.items.iter_mut().find(|item| item.id == id)
    }

    pub fn item_mut(&mut self, id: u64) -> Option<&mut Item> {
        self.items.iter_mut().find(|item| item.id == id)
    }

    /// Whether the worker is still looking at something.
    pub fn is_opening(&self) -> bool {
        self.items.iter().any(|item| item.load == Load::Opening)
    }

    /// How many files will go.
    pub fn ready_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_ready()).count()
    }
}

/// A file on its way out: being made ready, then handed to the account.
pub struct Preparing {
    pub id: u64,
    pub target: Target,
    pub name: String,
    cancel: Cancel,
}

/// The attachments of the window.
#[derive(Default)]
pub struct Attach {
    next: u64,
    pub sheet: Option<Sheet>,
    pub preparing: Vec<Preparing>,
    /// The system's file dialog is open.
    pub picking: bool,
    /// The pictures chosen next are to become stickers (the user asked to make one).
    pub stickers_next: bool,
    /// The picture just put in the sheet was put there to be edited: the editor opens on it
    /// as soon as the worker has looked at it (see [`Attach::edit_due`]).
    pub edit_next: bool,
}

/// What [`Attach::stage`] did.
pub struct Staged {
    pub tasks: Vec<Task>,
    /// Files that did not fit in the sheet.
    pub left_out: usize,
}

impl Attach {
    fn fresh(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Notes that the file dialog is about to open. `false` if it already is.
    pub fn begin_pick(&mut self) -> bool {
        !std::mem::replace(&mut self.picking, true)
    }

    /// Puts files in the sheet (opening it if it is closed) and returns the work that
    /// looks at them. A sheet holds files for one chat: `Err` says why these cannot join it.
    pub fn stage(&mut self, target: &Target, sources: Vec<Source>, work: &Path) -> Result<Staged, String> {
        if self.sheet.as_ref().is_some_and(|sheet| sheet.target != *target) {
            return Err("Termine ou cancele o envio que está aberto antes de anexar em outra conversa.".to_owned());
        }
        let room = MAX_ITEMS.saturating_sub(self.sheet.as_ref().map_or(0, |sheet| sheet.items.len()));
        let left_out = sources.len().saturating_sub(room);
        let mut items: Vec<Item> = Vec::new();
        for source in sources.into_iter().take(room) {
            let id = self.fresh();
            let mut item = Item::new(id, source);
            item.for_status = target.chat.is_status();
            // Taken for a sticker until the worker says it is not a picture.
            item.as_sticker = self.stickers_next && !item.for_status;
            items.push(item);
        }
        self.stickers_next = false;
        let tasks = items
            .iter()
            .map(|item| Task::Open {
                item: item.id,
                source: item.source.clone(),
                work: work.to_owned(),
                cancel: item.cancel.clone(),
            })
            .collect();
        if !items.is_empty() {
            let sheet = self.sheet.get_or_insert_with(|| Sheet {
                target: target.clone(),
                items: Vec::new(),
                current: 0,
                editing: None,
                pointed: Vec::new(),
            });
            sheet.current = sheet.items.len();
            sheet.items.extend(items);
        }
        Ok(Staged { tasks, left_out })
    }

    /// Shows the file at `index`.
    pub fn select(&mut self, index: usize) {
        if let Some(sheet) = self.sheet.as_mut().filter(|sheet| index < sheet.items.len()) {
            sheet.current = index;
        }
    }

    /// Takes the file at `index` out of the sheet; the sheet closes with its last file.
    pub fn remove(&mut self, index: usize) {
        let Some(sheet) = self.sheet.as_mut().filter(|sheet| index < sheet.items.len()) else {
            return;
        };
        sheet.items.remove(index).cancel.cancel();
        if sheet.items.is_empty() {
            self.sheet = None;
            return;
        }
        if index < sheet.current || sheet.current >= sheet.items.len() {
            sheet.current = sheet.current.saturating_sub(1);
        }
    }

    /// Gives up on everything in the sheet.
    pub fn close(&mut self) {
        if let Some(sheet) = self.sheet.take() {
            for item in &sheet.items {
                item.cancel.cancel();
            }
        }
    }

    /// Whether the picture on show, put in the sheet to be edited, can be edited now. Says so
    /// once; a file that turned out not to be a picture, or a sheet that is gone, ends the wait.
    pub fn edit_due(&mut self) -> bool {
        if !self.edit_next {
            return false;
        }
        let item = self.sheet.as_ref().and_then(|sheet| sheet.items.get(sheet.current));
        let (due, waiting) = match item {
            Some(item) => (item.can_edit(), matches!(item.load, Load::Opening)),
            None => (false, false),
        };
        self.edit_next = waiting && !due;
        due
    }

    /// Opens the editor on the file on show. If the picture has to be read first this returns the
    /// work that does it, and the editor opens when the worker is done.
    pub fn edit_current(&mut self, work: &Path) -> Option<Task> {
        let sheet = self.sheet.as_mut()?;
        let item = sheet.items.get_mut(sheet.current).filter(|item| item.can_edit())?;
        if item.editor.is_some() {
            sheet.editing = Some(item.id);
            return None;
        }
        if item.opening_editor {
            return None;
        }
        item.opening_editor = true;
        Some(Task::Edit {
            item: item.id,
            source: item.source.clone(),
            work: work.to_owned(),
            cancel: item.cancel.clone(),
        })
    }

    /// Closes the editor. With `keep` what the user did stays; without it the picture goes back
    /// to how it was when the editor opened (`before`, taken then). Either way the sheet shows
    /// the picture as it is now.
    pub fn finish_editing(&mut self, keep: bool, before: Option<History>, fonts: Option<&Fonts>) {
        let Some(sheet) = self.sheet.as_mut() else {
            return;
        };
        let Some(item) = sheet.editing.take().and_then(|id| sheet.item_mut(id)) else {
            return;
        };
        let Some(editor) = item.editor.as_mut() else {
            return;
        };
        if let Some(before) = before.filter(|_| !keep) {
            editor.set_history(before);
        }
        let preview = preview_of_editor(editor, fonts);
        item.picture = Some(preview.resolution());
        item.preview = Some(preview);
        // An editor with nothing done is just the picture again: its memory is not worth keeping.
        if !editor.is_edited() {
            item.editor = None;
        }
    }

    /// Turns the sheet into the work of sending what is ready in it, and closes the sheet.
    /// `fonts` draws the text of a picture that was edited.
    pub fn take_jobs(&mut self, fonts: Option<&Fonts>) -> Result<(Target, Vec<Job>), String> {
        if !self.sheet.as_ref().is_some_and(|sheet| sheet.ready_count() > 0) {
            return Err("Nenhum arquivo está pronto para enviar.".to_owned());
        }
        let Some(sheet) = self.sheet.take() else {
            return Err("Não há nada para enviar.".to_owned());
        };
        let target = sheet.target;
        let pointed = sheet.pointed;
        let mut jobs = Vec::new();
        for mut item in sheet.items {
            if !item.is_ready() {
                item.cancel.cancel();
                continue;
            }
            let caption = Some(item.caption.trim().to_owned())
                .filter(|text| !text.is_empty() && item.can_have_caption())
                .map(|text| crate::state::point_by_address(text, pointed.clone()));
            let once = item.goes_once();
            let editor = item.editor.take().filter(|editor| editor.is_edited());
            let what = if item.is_sticker() {
                let picture = match (item.source, editor) {
                    (_, Some(editor)) => StickerPicture::Edited { editor, fonts: fonts.cloned() },
                    (Source::Pasted(image), None) => StickerPicture::Pasted(image),
                    (Source::File(path), None) => StickerPicture::File(path),
                };
                Work::Sticker { picture, sound: item.sound.take() }
            } else {
                match (item.source, item.class, editor) {
                    (_, Some(Class::Image), Some(editor)) if !item.as_document => {
                        Work::Edited { editor, fonts: fonts.cloned() }
                    }
                    (Source::Pasted(image), ..) => Work::Pasted(image),
                    (Source::File(path), ..) => {
                        Work::File { path, intent: if item.as_document { Intent::Document } else { Intent::Auto } }
                    }
                }
            };
            let cancel = Cancel::new();
            let id = self.fresh();
            self.preparing.push(Preparing {
                id,
                target: target.clone(),
                name: item.name.clone(),
                cancel: cancel.clone(),
            });
            jobs.push(Job { id, what, caption, once, cancel });
        }
        Ok((target, jobs))
    }

    /// The work of sending a recording to `target` as a voice note; with `once`, one
    /// that is heard a single time.
    pub fn voice_job(&mut self, target: &Target, rate: u32, samples: Vec<i16>, once: bool) -> Job {
        let cancel = Cancel::new();
        let id = self.fresh();
        self.preparing.push(Preparing {
            id,
            target: target.clone(),
            name: "nota de voz".to_owned(),
            cancel: cancel.clone(),
        });
        Job { id, what: Work::Voice { rate, samples }, caption: None, once, cancel }
    }

    /// What is being made ready for this chat.
    pub fn preparing_for<'a>(&'a self, target: &'a Target) -> impl Iterator<Item = &'a Preparing> {
        self.preparing.iter().filter(move |preparing| preparing.target == *target)
    }

    /// Stops making `id` ready; it is not sent.
    pub fn cancel_preparing(&self, id: u64) {
        if let Some(preparing) = self.preparing.iter().find(|preparing| preparing.id == id) {
            preparing.cancel.cancel();
        }
    }

    /// Takes in what the worker finished. Returns a line for the user when something failed.
    pub fn apply(&mut self, done: Done) -> Option<String> {
        match done {
            Done::Opened { item, outcome } => {
                let item = self.sheet.as_mut()?.item_mut(item)?;
                match outcome {
                    Ok(opened) if item.for_status && !matches!(opened.class, Class::Image | Class::Video) => {
                        item.class = Some(opened.class);
                        item.size = opened.size;
                        item.load = Load::Failed("O status aceita só fotos e vídeos.".to_owned());
                    }
                    Ok(opened) => {
                        item.class = Some(opened.class);
                        item.as_sticker &= opened.class == Class::Image;
                        item.size = opened.size;
                        item.picture = opened.preview.as_ref().map(|preview| preview.resolution());
                        item.preview = opened.preview;
                        item.load = Load::Ready;
                    }
                    Err(reason) => item.load = Load::Failed(reason),
                }
                None
            }
            Done::EditorReady { item, outcome } => {
                let sheet = self.sheet.as_mut()?;
                let found = sheet.item_mut(item)?;
                found.opening_editor = false;
                match outcome {
                    Ok(editor) => {
                        found.editor = Some(editor);
                        sheet.editing = Some(item);
                        None
                    }
                    Err(reason) => Some(format!("Não foi possível abrir \"{}\" para editar: {reason}.", found.name)),
                }
            }
            Done::Dispatched { job, outcome } => {
                let index = self.preparing.iter().position(|preparing| preparing.id == job)?;
                let preparing = self.preparing.remove(index);
                outcome.err().map(|reason| format!("Não foi possível enviar \"{}\": {reason}.", preparing.name))
            }
            // The library's own news: the shelf takes them (see `Shelf::apply`).
            Done::Stickers(_) | Done::StickerPreview { .. } | Done::StickerSent(_) => None,
            // What was opened from the conversation: the model takes these.
            Done::Picture { .. }
            | Done::Sound { .. }
            | Done::Saved(_)
            | Done::SavedOneOfMany(_)
            | Done::Kept(_)
            | Done::Thumbed { .. }
            | Done::Transcribed { .. } => None,
        }
    }
}

// ---------------------------------------------------------------------------
// The sticker library, as the window sees it
// ---------------------------------------------------------------------------

/// The sticker panel: what is in the library, read when the panel opens and let go when it closes.
#[derive(Default)]
pub struct Shelf {
    pub open: bool,
    /// `None` until the worker has read the list.
    pub entries: Option<Vec<StickerEntry>>,
    /// Pictures that arrived and are not on screen yet: whoever draws the panel takes them.
    pub arrived: Vec<(i64, Arc<ColorImage>)>,
    /// Stickers whose picture was asked for (or came, or is not to be had).
    asked: std::collections::HashSet<i64>,
}

impl Shelf {
    /// Opens the panel and asks for the list.
    pub fn open(&mut self, workspace: &Workspace) -> Task {
        self.open = true;
        Task::Stickers(workspace.clone())
    }

    /// Closes the panel and lets go of what it held.
    pub fn close(&mut self) {
        *self = Self::default();
    }

    /// Asks for the picture of a sticker that is about to be drawn, once.
    pub fn want(&mut self, workspace: &Workspace, id: i64) -> Option<Task> {
        self.asked.insert(id).then(|| Task::StickerPreview { workspace: workspace.clone(), id })
    }

    /// Takes in the library's news. Returns a line for the user when something failed.
    pub fn apply(&mut self, done: Done) -> Option<String> {
        match done {
            Done::Stickers(Ok(entries)) => {
                if self.open {
                    self.entries = Some(entries);
                }
                None
            }
            Done::Stickers(Err(reason)) => {
                self.entries.get_or_insert_with(Vec::new);
                Some(format!("Figurinhas: {reason}."))
            }
            Done::StickerPreview { id, image } => {
                if let Some(image) = image.filter(|_| self.open) {
                    self.arrived.push((id, image));
                }
                None
            }
            Done::StickerSent(outcome) => {
                outcome.err().map(|reason| format!("Não foi possível enviar a figurinha: {reason}."))
            }
            Done::Opened { .. }
            | Done::EditorReady { .. }
            | Done::Dispatched { .. }
            | Done::Picture { .. }
            | Done::Sound { .. }
            | Done::Saved(_)
            | Done::SavedOneOfMany(_)
            | Done::Kept(_)
            | Done::Thumbed { .. }
            | Done::Transcribed { .. } => None,
        }
    }
}

// ---------------------------------------------------------------------------
// The work
// ---------------------------------------------------------------------------

/// How a file is made ready to send.
pub enum Work {
    /// A file as it is on the disk: the media crate converts it the way `intent` says.
    File { path: PathBuf, intent: Intent },
    /// A picture from the clipboard.
    Pasted(Arc<RgbaImage>),
    /// A picture the user cropped or drew on.
    Edited { editor: Box<Editor>, fonts: Option<Fonts> },
    /// A picture to make a sticker of, with the audio it plays. It is kept in the library too.
    Sticker { picture: StickerPicture, sound: Option<PathBuf> },
    /// What the microphone recorded, to go as a voice note: one channel, `rate` samples a second.
    Voice { rate: u32, samples: Vec<i16> },
}

/// Where the picture of a new sticker comes from.
pub enum StickerPicture {
    /// A file: a `.webp` that already is a sticker goes as it is, moving or not.
    File(PathBuf),
    Pasted(Arc<RgbaImage>),
    Edited {
        editor: Box<Editor>,
        fonts: Option<Fonts>,
    },
}

/// One file to send.
pub struct Job {
    pub id: u64,
    pub what: Work,
    pub caption: Option<String>,
    /// Whoever receives it opens it a single time.
    pub once: bool,
    cancel: Cancel,
}

/// A [`Job`] with where it goes.
pub struct Dispatch {
    pub job: Job,
    pub handle: AccountHandle,
    pub chat: Jid,
    /// The account's outbox folder, where the prepared file is put.
    pub outbox: PathBuf,
    /// Where the sticker library is.
    pub workspace: Workspace,
}

/// A sticker of the library to send as it is.
pub struct FromLibrary {
    pub id: i64,
    pub handle: AccountHandle,
    pub chat: Jid,
    pub outbox: PathBuf,
    pub workspace: Workspace,
}

/// What the worker is asked to do.
pub enum Task {
    /// Look at a file the user chose: what it is, how big, and a picture of it.
    Open { item: u64, source: Source, work: PathBuf, cancel: Cancel },
    /// Open a picture for the editor.
    Edit { item: u64, source: Source, work: PathBuf, cancel: Cancel },
    /// Make a file ready and hand it to the account.
    Dispatch(Box<Dispatch>),
    /// Read the list of the sticker library.
    Stickers(Workspace),
    /// Read the small picture of a sticker of the library.
    StickerPreview { workspace: Workspace, id: i64 },
    /// Send a sticker of the library.
    SendSticker(Box<FromLibrary>),
    /// Take a sticker out of the library.
    RemoveSticker { workspace: Workspace, id: i64 },
    /// Open a picture that was brought from the server, for the viewer.
    Picture { key: MediaKey, path: PathBuf },
    /// Make a sound that was brought from the server into something the system plays.
    Sound { key: MediaKey, path: PathBuf },
    /// Copy a file that was brought from the server to the Downloads folder.
    Save { from: PathBuf, name: String },
    /// The same for one of several saved together (see [`crate::haul`]).
    SaveOneOfMany(crate::haul::Copy),
    /// Put the sticker in this file, which somebody sent, in the library.
    KeepSticker { workspace: Workspace, path: PathBuf },
    /// Make the small picture of a sticker that was brought from the server, and keep it
    /// with its message.
    Thumb { account: AccountId, archive: Arc<Archive>, chat: Jid, id: MessageId, path: PathBuf },
    /// Write down what is said in the sound at `path`, which was brought from the server,
    /// with the first of `readers` that can, and keep the words with its message. It has a
    /// thread of its own (see [`Worker`]).
    Transcribe { key: MediaKey, archive: Arc<Archive>, readers: Vec<crate::scribe::Reader>, path: PathBuf },
}

/// What the worker found out about a file.
pub struct Opened {
    pub class: Class,
    pub size: u64,
    pub preview: Option<Arc<ColorImage>>,
}

/// What the worker reports.
pub enum Done {
    Opened {
        item: u64,
        outcome: Result<Opened, String>,
    },
    EditorReady {
        item: u64,
        outcome: Result<Box<Editor>, String>,
    },
    Dispatched {
        job: u64,
        outcome: Result<(), String>,
    },
    /// The library as it is now.
    Stickers(Result<Vec<StickerEntry>, String>),
    StickerPreview {
        id: i64,
        image: Option<Arc<ColorImage>>,
    },
    StickerSent(Result<(), String>),
    /// The viewer's picture, or `None` when it could not be opened.
    Picture {
        key: MediaKey,
        image: Option<Arc<ColorImage>>,
    },
    /// The file to play, or `None` when the sound is of a kind that cannot be played here.
    Sound {
        key: MediaKey,
        path: Option<PathBuf>,
    },
    /// The name a file got in the Downloads folder.
    Saved(Result<String, String>),
    /// The same for one of several saved together.
    SavedOneOfMany(Result<String, String>),
    /// A sticker somebody sent was put in the library (`false`: it was there already).
    Kept(Result<bool, String>),
    /// The message (by its place in the archive) that has a small picture now, if it got one.
    Thumbed {
        account: AccountId,
        seq: Option<i64>,
    },
    /// What is said in a sound was written down and kept with its message, or why it was not.
    Transcribed {
        key: MediaKey,
        outcome: Result<(), crate::scribe::Trouble>,
    },
}

/// Called from the worker's thread to hand a message to the window.
pub type Post = Arc<dyn Fn(Msg) + Send + Sync>;

/// The thread that does the work, one task at a time.
pub struct Worker {
    queue: Option<Sender<Task>>,
    /// Sounds to write down wait in a line of their own, with a thread of its own: the
    /// first of a language may wait minutes for the system to bring that language's model,
    /// and a picture to open must not wait behind it.
    sounds: Option<Sender<Task>>,
    post: Post,
}

impl Worker {
    pub fn start(post: Post) -> Self {
        let (queue, tasks) = mpsc::channel::<Task>();
        let runner = post.clone();
        let started = std::thread::Builder::new().name("zapspace-media".into()).spawn(move || {
            for task in tasks {
                run(task, &*runner);
            }
        });
        let (sounds, heard) = mpsc::channel::<Task>();
        let runner = post.clone();
        let listening = std::thread::Builder::new().name("zapspace-scribe".into()).spawn(move || {
            for task in heard {
                run(task, &*runner);
            }
        });
        Self { queue: started.is_ok().then_some(queue), sounds: listening.is_ok().then_some(sounds), post }
    }

    pub fn submit(&self, tasks: Vec<Task>) {
        for task in tasks {
            let line = if matches!(task, Task::Transcribe { .. }) { &self.sounds } else { &self.queue };
            if !line.as_ref().is_some_and(|queue| queue.send(task).is_ok()) {
                (self.post)(Msg::Notice("Não foi possível preparar os arquivos em segundo plano.".to_owned()));
            }
        }
    }

    /// Brings the model the recognizer reads (see [`crate::speech`]). On a thread of its
    /// own: it is a long download, and neither the files nor the sounds wait for it.
    pub fn bring_speech(&self, order: crate::speech::Order) {
        let post = self.post.clone();
        let started = std::thread::Builder::new().name("zapspace-speech".into()).spawn(move || {
            let brought = catch_unwind(AssertUnwindSafe(|| crate::speech::bring(&order)));
            post(Msg::Speech(brought.unwrap_or(Err(crate::speech::Trouble::Network.into()))));
        });
        if started.is_err() {
            (self.post)(Msg::Speech(Err(crate::speech::Trouble::Disk.into())));
        }
    }

    /// Brings the page of an address for the status being written. On a thread of its
    /// own: the network may take seconds, and the files in the queue must not wait for it.
    pub fn fetch_link(&self, ask: crate::state::LinkAsk) {
        let (post, serial) = (self.post.clone(), ask.serial);
        let started = std::thread::Builder::new().name("zapspace-link".into()).spawn(move || {
            let fetched = catch_unwind(AssertUnwindSafe(|| {
                zapspace_media::fetch_link_preview(&ask.address, &ask.work, &ask.cancel)
            }));
            let preview = match fetched {
                Ok(Ok(preview)) => Some(preview),
                Ok(Err(error)) => {
                    tracing::debug!(%error, "an address has no page to show");
                    None
                }
                Err(_) => {
                    tracing::error!("a web page made the link preview panic");
                    None
                }
            };
            post(Msg::LinkPreview { serial, preview });
        });
        if started.is_err() {
            (self.post)(Msg::LinkPreview { serial, preview: None });
        }
    }
}

/// Does `task` and reports it. A bug in a decoder must not take the thread down with it,
/// or every later file would wait forever.
pub fn run(task: Task, post: &dyn Fn(Msg)) {
    let failure = match &task {
        Task::Open { item, .. } => Done::Opened { item: *item, outcome: Err("erro interno".to_owned()) },
        Task::Edit { item, .. } => Done::EditorReady { item: *item, outcome: Err("erro interno".to_owned()) },
        Task::Dispatch(dispatch) => Done::Dispatched { job: dispatch.job.id, outcome: Err("erro interno".to_owned()) },
        Task::Stickers(_) | Task::RemoveSticker { .. } => Done::Stickers(Err("erro interno".to_owned())),
        Task::StickerPreview { id, .. } => Done::StickerPreview { id: *id, image: None },
        Task::SendSticker(_) => Done::StickerSent(Err("erro interno".to_owned())),
        Task::Picture { key, .. } => Done::Picture { key: key.clone(), image: None },
        Task::Sound { key, .. } => Done::Sound { key: key.clone(), path: None },
        Task::Save { .. } => Done::Saved(Err("erro interno".to_owned())),
        Task::SaveOneOfMany(_) => Done::SavedOneOfMany(Err("erro interno".to_owned())),
        Task::KeepSticker { .. } => Done::Kept(Err("erro interno".to_owned())),
        Task::Thumb { account, .. } => Done::Thumbed { account: *account, seq: None },
        Task::Transcribe { key, .. } => {
            Done::Transcribed { key: key.clone(), outcome: Err(crate::scribe::Trouble::Failed) }
        }
    };
    let done = catch_unwind(AssertUnwindSafe(|| perform(task))).unwrap_or_else(|_| {
        tracing::error!("a picture or a file made the media worker panic");
        failure
    });
    post(Msg::Attach(done));
}

fn perform(task: Task) -> Done {
    match task {
        Task::Open { item, source, work, cancel } => Done::Opened { item, outcome: open(&source, &work, &cancel) },
        Task::Edit { item, source, work, cancel } => {
            Done::EditorReady { item, outcome: open_editor(&source, &work, &cancel) }
        }
        Task::Dispatch(dispatch) => {
            let job = dispatch.job.id;
            Done::Dispatched { job, outcome: dispatch_job(*dispatch) }
        }
        Task::Stickers(workspace) => Done::Stickers(library_list(&workspace)),
        Task::StickerPreview { workspace, id } => Done::StickerPreview { id, image: library_preview(&workspace, id) },
        Task::SendSticker(send) => Done::StickerSent(send_from_library(*send)),
        Task::Picture { key, path } => Done::Picture { key, image: open_for_viewer(&path) },
        Task::Sound { key, path } => Done::Sound { key, path: playable_sound(&path) },
        Task::Save { from, name } => Done::Saved(save_to_downloads(&from, &name)),
        Task::SaveOneOfMany(copy) => Done::SavedOneOfMany(match &copy.folder {
            Some(folder) => save_to(&copy.from, folder, &copy.name),
            None => save_to_downloads(&copy.from, &copy.name),
        }),
        Task::KeepSticker { workspace, path } => Done::Kept(keep_sticker(&workspace, &path)),
        Task::Thumb { account, archive, chat, id, path } => {
            Done::Thumbed { account, seq: sticker_thumb(&archive, &chat, &id, &path) }
        }
        Task::Transcribe { key, archive, readers, path } => {
            let outcome = write_down(&archive, &key, &readers, &path);
            Done::Transcribed { key, outcome }
        }
        Task::RemoveSticker { workspace, id } => {
            let removed =
                workspace.stickers().map_err(library_error).and_then(|vault| vault.remove(id).map_err(library_error));
            Done::Stickers(removed.and_then(|_| library_list(&workspace)))
        }
    }
}

/// The longest side of the picture the viewer shows: sharp on any screen, and a bounded
/// number of bytes whatever the camera was.
const VIEWER_SIDE: u32 = 2560;

/// Opens a photo or a sticker that was brought from the server.
fn open_for_viewer(path: &Path) -> Option<Arc<ColorImage>> {
    let is_webp = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("webp"));
    let image = if is_webp {
        DynamicImage::ImageRgba8(sticker::decode(&std::fs::read(path).ok()?).ok()?)
    } else {
        // The folder the file is in is private to the account: scratch work can go there.
        load_picture(path, path.parent()?, &Cancel::new()).ok()?
    };
    let image = if image.width().max(image.height()) > VIEWER_SIDE {
        image.resize(VIEWER_SIDE, VIEWER_SIDE, FilterType::Triangle)
    } else {
        image
    };
    let rgba = image.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(Arc::new(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())))
}

/// Writes down what is said in the sound at `path`, the file of the message of `key`, and
/// keeps the words with that message.
fn write_down(
    archive: &Archive,
    key: &MediaKey,
    readers: &[crate::scribe::Reader],
    path: &Path,
) -> Result<(), crate::scribe::Trouble> {
    let heard = hear(readers, path)?;
    // A message taken back while its sound was listened to keeps nothing, and that is as it should be.
    archive.set_transcript(&key.chat, &key.id, &heard.language, &heard.text).map(drop).map_err(|error| {
        tracing::warn!(%error, "what was said in a sound could not be kept");
        crate::scribe::Trouble::Failed
    })
}

/// What is said in the sound at `path`, as the first of `readers` that can do it here
/// writes it down. One that says it cannot (a system without a recognizer of its own, a
/// processor that does not run the other) leaves it to the next.
fn hear(readers: &[crate::scribe::Reader], path: &Path) -> Result<zapspace_media::Transcript, crate::scribe::Trouble> {
    use crate::scribe::{LANGUAGES, Trouble};
    use zapspace_media::TranscribeError;

    // A voice note travels as Opus in an Ogg file, which no recognizer reads as it is.
    let sound = readable_sound(path).ok_or(Trouble::Failed)?;
    let mut last = Trouble::Failed;
    for reader in readers {
        match zapspace_media::transcribe(&reader.helper, reader.model.as_deref(), &sound, &LANGUAGES, &Cancel::new()) {
            Ok(Some(heard)) => return Ok(heard),
            Ok(None) => return Err(Trouble::Silent),
            Err(TranscribeError::NoRecognizer) => last = Trouble::NoRecognizer,
            // The one that reads a model has none: it is the window's to bring.
            Err(TranscribeError::NoModel) if reader.model.is_some() => return Err(Trouble::NeedsModel),
            Err(TranscribeError::NoModel) => return Err(Trouble::NoModel),
            Err(error) => {
                tracing::warn!(%error, "a sound could not be written down");
                return Err(Trouble::Failed);
            }
        }
    }
    Err(last)
}

/// The longest voice note decoded into a WAV: far more than WhatsApp lets one be.
const PLAYABLE_LIMIT: u64 = 64 * 1024 * 1024;

/// The file the player is given for the sound at `path`: on Linux the file itself, since
/// [`crate::speaker`] decodes voice notes there.
#[cfg(target_os = "linux")]
fn playable_sound(path: &Path) -> Option<PathBuf> {
    path.is_file().then(|| path.to_owned())
}

/// The file the player is given for the sound at `path`: the file itself when
/// [`crate::speaker`] decodes it (a voice note, a plain WAV). Anything else (an MP3, an
/// `.m4a`) is turned into a WAV by the helper that plays films, with the decoders of Windows,
/// beside the original, in the account's private viewing folder.
#[cfg(windows)]
fn playable_sound(path: &Path) -> Option<PathBuf> {
    // Not only `.wav`: the sound may be a WAV of a kind that has to be turned too.
    let ready = path.with_extension("tocar.wav");
    if ready.exists() {
        return Some(ready);
    }
    if crate::speaker::decode(path).is_some() {
        return Some(path.to_owned());
    }
    // Written whole under another name first: a file half written is never played.
    let partial = path.with_extension("tocar.part");
    if crate::film::sound(path, &partial) && std::fs::rename(&partial, &ready).is_ok() {
        return Some(ready);
    }
    let _ = std::fs::remove_file(&partial);
    None
}

/// The file the player is given for the sound at `path`: one it can move about in, which is
/// a WAV ([`crate::speaker`]). A voice note travels as Opus in an Ogg file and is decoded;
/// anything else (an MP3, an `.m4a`) is turned into one by the system's `afconvert`. The WAV
/// is written beside the original, in the account's private viewing folder. A sound the
/// system cannot turn is played as it is, from the beginning only.
#[cfg(target_os = "macos")]
fn playable_sound(path: &Path) -> Option<PathBuf> {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path).ok()?;
    let mut start = [0u8; 4];
    let read = file.read_exact(&mut start).is_ok();
    if read && &start == b"RIFF" {
        return Some(path.to_owned());
    }
    let ready = path.with_extension("wav");
    if ready.exists() {
        return Some(ready);
    }
    if read && voice::is_ogg(&start) {
        return voice_wav(path);
    }
    // Written whole under another name first: a file half written is never played.
    let partial = path.with_extension("wav.part");
    let turned = std::process::Command::new("afconvert")
        .args(["-f", "WAVE", "-d", "LEI16", "-c", "1"])
        .arg(path)
        .arg(&partial)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if turned && std::fs::rename(&partial, &ready).is_ok() {
        return Some(ready);
    }
    let _ = std::fs::remove_file(&partial);
    Some(path.to_owned())
}

/// The voice note at `path` (Opus in an Ogg file) as a WAV, written beside it in the
/// account's private viewing folder, or the one written there before. `None` when it is
/// not a voice note, or is one that cannot be decoded.
fn voice_wav(path: &Path) -> Option<PathBuf> {
    use std::io::Write as _;

    let ready = path.with_extension("wav");
    if ready.exists() {
        return Some(ready);
    }
    if std::fs::metadata(path).ok()?.len() > PLAYABLE_LIMIT {
        return None;
    }
    let samples = zapspace_media::codec::decode(&std::fs::read(path).ok()?)?;
    let sound = voice::wav::write(zapspace_media::codec::RATE, &samples);
    // Written whole under another name first: a file half written is never read.
    let partial = path.with_extension("wav.part");
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut out = options.open(&partial)?;
        out.write_all(&sound)?;
        std::fs::rename(&partial, &ready)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
        return None;
    }
    Some(ready)
}

/// The file a helper that writes sounds down is given for the sound at `path`. On the Mac,
/// what the player is given: a WAV. Elsewhere a voice note, which travels as Opus in an
/// Ogg file that the helper does not read, is decoded into a WAV as the player decodes it;
/// anything else (an MP3, an `.m4a`, a WAV) the helper reads by itself.
fn readable_sound(path: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return playable_sound(path);
    }
    decoded_voice(path)
}

/// The sound at `path` with a voice note made a WAV, and anything else as it is.
fn decoded_voice(path: &Path) -> Option<PathBuf> {
    use std::io::Read as _;

    let mut start = [0u8; 4];
    let read = std::fs::File::open(path).ok()?.read_exact(&mut start).is_ok();
    if read && voice::is_ogg(&start) {
        // An Ogg file that holds something else (Vorbis) is left to the helper.
        return voice_wav(path).or_else(|| Some(path.to_owned()));
    }
    Some(path.to_owned())
}

fn save_to_downloads(from: &Path, name: &str) -> Result<String, String> {
    let folder = open::downloads().ok_or_else(|| "não encontrei a pasta Downloads".to_owned())?;
    open::save_copy(from, &folder, name).map_err(|_| "não consegui gravar na pasta Downloads".to_owned())
}

/// The same in a folder the user chose.
fn save_to(from: &Path, folder: &Path, name: &str) -> Result<String, String> {
    open::save_copy(from, folder, name)
        .map_err(|_| format!("não consegui gravar na {}", crate::haul::folder_words(Some(folder))))
}

/// Keeps a sticker somebody sent: the file as it came when it is a sticker as WhatsApp
/// wants them, so that one that moves keeps moving. Its sound, if it has one, is not kept.
fn keep_sticker(workspace: &Workspace, path: &Path) -> Result<bool, String> {
    let bytes = std::fs::read(path).map_err(|_| "o arquivo não está mais aqui".to_owned())?;
    let made = sticker::import(&bytes).map_err(|error| {
        tracing::debug!(%error, "a sticker that was sent could not be kept");
        "ela não é uma figurinha que o ZapSpace saiba guardar".to_owned()
    })?;
    let data = StickerData {
        webp: made.webp,
        preview: made.preview,
        width: made.width,
        height: made.height,
        animated: made.animated,
        sound: None,
        sound_ms: 0,
    };
    match workspace.stickers().map_err(library_error)?.add(&data, Timestamp::now()).map_err(library_error)? {
        Added::New(_) => Ok(true),
        Added::Known(_) => Ok(false),
        Added::Full => Err("a biblioteca está cheia".to_owned()),
    }
}

fn library_error(error: impl std::fmt::Display) -> String {
    tracing::warn!(%error, "the sticker library failed");
    "não consegui abrir a biblioteca de figurinhas".to_owned()
}

fn library_list(workspace: &Workspace) -> Result<Vec<StickerEntry>, String> {
    workspace.stickers().map_err(library_error)?.list().map_err(library_error)
}

/// Makes the small picture of a sticker out of its file and stores it with the message.
/// Stickers arrive without one, and the bubble has nothing to show until this is done.
fn sticker_thumb(archive: &Archive, chat: &Jid, id: &MessageId, path: &Path) -> Option<i64> {
    let bytes = std::fs::read(path).ok()?;
    let side = zapspace_media::THUMBNAIL_SIDE;
    match sticker::decode(&bytes) {
        Ok(image) => {
            // A PNG, to keep what is transparent in a sticker.
            let small = DynamicImage::ImageRgba8(image).thumbnail(side, side);
            let mut png = Vec::new();
            small.write_to(&mut std::io::Cursor::new(&mut png), zapspace_media::image::ImageFormat::Png).ok()?;
            archive.set_thumbnail(chat, id, &png).ok()?
        }
        // Not a sticker: a photo, whose own small picture is missing or a blur.
        Err(_) => {
            let image = zapspace_media::image::load_from_memory(&bytes).ok()?;
            let sharp = zapspace_media::sharp_preview(&image).ok()?;
            archive.replace_thumbnail(chat, id, &sharp).ok()?
        }
    }
}

/// The side, in pixels, of the picture of a sticker in the library's grid.
const SHELF_SIDE: u32 = 128;

fn library_preview(workspace: &Workspace, id: i64) -> Option<Arc<ColorImage>> {
    let png = workspace.stickers().ok()?.preview(id).ok()??;
    let image = zapspace_media::decode_preview(&png).ok()?;
    let image = if image.width().max(image.height()) > SHELF_SIDE {
        DynamicImage::ImageRgba8(image).thumbnail(SHELF_SIDE, SHELF_SIDE).to_rgba8()
    } else {
        image
    };
    let size = [image.width() as usize, image.height() as usize];
    Some(Arc::new(ColorImage::from_rgba_unmultiplied(size, image.as_raw())))
}

fn send_from_library(send: FromLibrary) -> Result<(), String> {
    let FromLibrary { id, handle, chat, outbox, workspace } = send;
    let vault = workspace.stickers().map_err(library_error)?;
    let Some(data) = vault.get(id).map_err(library_error)? else {
        return Err("essa figurinha não está mais na biblioteca".to_owned());
    };
    let sound = data.sound.map(|bytes| sticker::Sound { bytes, duration_ms: data.sound_ms });
    let ready = sticker::Sticker {
        webp: data.webp,
        preview: data.preview,
        width: data.width,
        height: data.height,
        animated: data.animated,
    };
    let media = sticker::prepare(&ready, sound.as_ref(), &outbox).map_err(|error| media_error_text(&error))?;
    let _ = vault.touch(id, Timestamp::now());
    handle.send_media(&chat, media);
    Ok(())
}

/// Makes the sticker, keeps it in the library and puts it in the outbox.
fn make_sticker(
    picture: StickerPicture,
    sound: Option<PathBuf>,
    outbox: &Path,
    workspace: &Workspace,
    cancel: &Cancel,
) -> Result<zapspace_model::OutgoingMedia, MediaError> {
    let made = match picture {
        StickerPicture::File(path) => sticker::from_file(&path, outbox, cancel)?,
        StickerPicture::Pasted(image) => {
            let image = Arc::try_unwrap(image).unwrap_or_else(|shared| (*shared).clone());
            sticker::make(&DynamicImage::ImageRgba8(image))?
        }
        StickerPicture::Edited { editor, fonts } => sticker::make(&editor.finish(fonts.as_ref()))?,
    };
    let sound = sound.map(|audio| sticker::prepare_sound(&audio, outbox, cancel)).transpose()?;
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }
    // Kept for next time. A library that cannot be opened does not stop this one from going.
    let data = StickerData {
        webp: made.webp.clone(),
        preview: made.preview.clone(),
        width: made.width,
        height: made.height,
        animated: made.animated,
        sound: sound.as_ref().map(|sound| sound.bytes.clone()),
        sound_ms: sound.as_ref().map_or(0, |sound| sound.duration_ms),
    };
    match workspace
        .stickers()
        .map_err(|error| error.to_string())
        .and_then(|vault| vault.add(&data, Timestamp::now()).map_err(|error| error.to_string()))
    {
        Ok(Added::Full) => tracing::warn!("the sticker library is full: this one was not kept"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "the sticker could not be kept in the library"),
    }
    sticker::prepare(&made, sound.as_ref(), outbox)
}

fn open(source: &Source, work: &Path, cancel: &Cancel) -> Result<Opened, String> {
    if cancel.is_cancelled() {
        return Err("cancelado".to_owned());
    }
    match source {
        Source::File(path) => {
            let meta = std::fs::metadata(path).map_err(|_| "não consegui ler o arquivo".to_owned())?;
            if meta.is_dir() {
                return Err("pastas não podem ser enviadas: escolha os arquivos de dentro dela".to_owned());
            }
            if meta.len() == 0 {
                return Err("o arquivo está vazio".to_owned());
            }
            let class = classify(path);
            let preview = if class == Class::Image {
                let image = load_picture(path, work, cancel).map_err(|error| media_error_text(&error))?;
                Some(preview_of(&image))
            } else {
                None
            };
            Ok(Opened { class, size: meta.len(), preview })
        }
        Source::Pasted(image) => {
            Ok(Opened { class: Class::Image, size: 0, preview: Some(preview_of_rgba(Cow::Borrowed(image.as_ref()))) })
        }
    }
}

fn open_editor(source: &Source, work: &Path, cancel: &Cancel) -> Result<Box<Editor>, String> {
    let image = match source {
        Source::File(path) => load_picture(path, work, cancel).map_err(|error| media_error_text(&error))?,
        Source::Pasted(image) => DynamicImage::ImageRgba8(image.as_ref().clone()),
    };
    // The editor works at the size that is sent: nothing is gained from more pixels.
    let side = PhotoOptions::default().max_side;
    let image =
        if image.width().max(image.height()) > side { image.resize(side, side, FilterType::Lanczos3) } else { image };
    Ok(Box::new(Editor::new(image)))
}

fn dispatch_job(dispatch: Dispatch) -> Result<(), String> {
    let Dispatch { job, handle, chat, outbox, workspace } = dispatch;
    let Job { what, caption, once, cancel, .. } = job;
    let options = PhotoOptions::default();
    // A video for the status goes in parts when it is longer than a status holds.
    if chat.is_status()
        && let Work::File { path, intent: Intent::Auto } = &what
        && classify(path) == Class::Video
    {
        let parts = match prepare_video_parts(path, &outbox, &cancel, STATUS_PART) {
            Ok(parts) => parts,
            Err(MediaError::Cancelled) => return Ok(()),
            Err(error) => return Err(media_error_text(&error)),
        };
        if cancel.is_cancelled() {
            for part in &parts {
                let _ = std::fs::remove_file(&part.path);
            }
            return Ok(());
        }
        // In order, the words with the first: the others continue it.
        let mut caption = caption;
        for mut part in parts {
            part.caption = caption.take();
            handle.post_status(part);
        }
        return Ok(());
    }
    let prepared = match what {
        Work::File { path, intent } => prepare(&path, &outbox, intent, &cancel),
        Work::Pasted(image) => {
            let image = Arc::try_unwrap(image).unwrap_or_else(|shared| (*shared).clone());
            prepare_picture(&DynamicImage::ImageRgba8(image), &outbox, &options)
        }
        Work::Edited { editor, fonts } => prepare_picture(&editor.finish(fonts.as_ref()), &outbox, &options),
        Work::Sticker { picture, sound } => make_sticker(picture, sound, &outbox, &workspace, &cancel),
        Work::Voice { rate, samples } => voice::prepare_recording(rate, &samples, &outbox, &cancel),
    };
    let mut media = match prepared {
        Ok(media) => media,
        Err(MediaError::Cancelled) => return Ok(()),
        Err(error) => return Err(media_error_text(&error)),
    };
    if cancel.is_cancelled() {
        // The user gave up while the last bit was being done: nothing goes, and nothing stays behind.
        let _ = std::fs::remove_file(&media.path);
        if let Some(sound) = media.sound_path() {
            let _ = std::fs::remove_file(sound);
        }
        return Ok(());
    }
    media.caption = caption;
    // Only what is looked at or heard: never a document, a sticker or a clip that loops.
    media.once = once
        && !chat.is_status()
        && !media.info.animated
        && matches!(media.kind, MessageKind::Image | MessageKind::Video | MessageKind::Audio | MessageKind::Voice);
    handle.send_media(&chat, media);
    Ok(())
}

/// What a failure of the media crate says, for the user.
/// The system the program runs on, as a phrase begins with it ("no Windows ...").
pub const HERE: &str = if cfg!(windows) {
    "no Windows"
} else if cfg!(target_os = "macos") {
    "no macOS"
} else {
    "no Linux"
};

pub fn media_error_text(error: &MediaError) -> String {
    match error {
        MediaError::Io(_) => "não consegui ler o arquivo".to_owned(),
        MediaError::Empty => "o arquivo está vazio".to_owned(),
        MediaError::TooBig { size, limit } => {
            format!("o arquivo tem {} e o limite é {}", format::bytes_text(*size), format::bytes_text(*limit))
        }
        MediaError::Unsupported(what) if what.contains("30 seconds") => {
            "o som de uma figurinha pode ter até 30 segundos".to_owned()
        }
        MediaError::Unsupported(what) if what.contains("animated sticker") => {
            "uma figurinha animada precisa ter 512 por 512 pixels e poucos quadros".to_owned()
        }
        MediaError::Unsupported(what) if what.contains("too short") => "a gravação ficou curta demais".to_owned(),
        MediaError::Unsupported(what) if what.contains("15 minutes") => {
            "uma nota de voz pode ter até 15 minutos".to_owned()
        }
        MediaError::Unsupported(what) if what.contains("cut into parts") => {
            format!("{HERE} não dá para dividir um vídeo longo; envie como documento")
        }
        MediaError::Unsupported(what) if what.contains("off the Mac") && what.contains("video") => {
            format!("{HERE} só vídeos MP4 (H.264) vão como vídeo; envie como documento")
        }
        MediaError::Unsupported(what) if what.contains("off the Mac") => {
            format!("{HERE} este arquivo só pode ir como documento")
        }
        MediaError::Unsupported(_) => "este tipo de arquivo não pode ser enviado assim".to_owned(),
        MediaError::Picture(_) => "não consegui abrir a imagem".to_owned(),
        MediaError::ToolMissing(tool) => format!("falta a ferramenta \"{tool}\" do macOS"),
        MediaError::Tool { .. } => "o macOS não conseguiu converter o arquivo".to_owned(),
        MediaError::TimedOut(_) => "a conversão demorou demais".to_owned(),
        MediaError::Cancelled => "cancelado".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Pictures for the screen
// ---------------------------------------------------------------------------

/// The picture the sheet shows for `image`: small, and over white, which is what a
/// transparent picture gets when it is sent.
fn preview_of(image: &DynamicImage) -> Arc<ColorImage> {
    let small: Cow<'_, DynamicImage> = if image.width().max(image.height()) > PREVIEW_SIDE {
        Cow::Owned(image.thumbnail(PREVIEW_SIDE, PREVIEW_SIDE))
    } else {
        Cow::Borrowed(image)
    };
    preview_of_rgba(Cow::Owned(small.to_rgba8()))
}

fn preview_of_rgba(image: Cow<'_, RgbaImage>) -> Arc<ColorImage> {
    let mut image = if image.width().max(image.height()) > PREVIEW_SIDE {
        Cow::Owned(DynamicImage::ImageRgba8(image.into_owned()).thumbnail(PREVIEW_SIDE, PREVIEW_SIDE).to_rgba8())
    } else {
        image
    };
    if image.pixels().any(|pixel| pixel[3] < 255) {
        for pixel in image.to_mut().pixels_mut() {
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel.0[..3] {
                *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
            }
            pixel[3] = 255;
        }
    }
    let size = [image.width() as usize, image.height() as usize];
    Arc::new(ColorImage::from_rgba_unmultiplied(size, image.as_raw()))
}

fn preview_of_editor(editor: &Editor, fonts: Option<&Fonts>) -> Arc<ColorImage> {
    preview_of_rgba(Cow::Owned(editor.render(fonts, Some(PREVIEW_SIDE), true)))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use zapspace_editor::{Annotation, Color, Point, StrokeKind};
    use zapspace_media::image::{ImageFormat, Rgb, RgbImage};

    use super::*;

    #[test]
    fn a_sticker_somebody_sent_is_kept_once_and_a_file_that_is_none_is_refused() {
        use zapspace_core::{StaticKeys, WorkspaceConfig};
        use zapspace_wa::mock::MockBackend;

        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let workspace = runtime
            .block_on(Workspace::open(
                WorkspaceConfig::new(dir.path().join("data")),
                Arc::new(MockBackend::new()),
                &StaticKeys::ephemeral(),
            ))
            .unwrap();
        let picture = DynamicImage::ImageRgb8(RgbImage::from_pixel(300, 200, Rgb([200, 40, 40])));
        let file = dir.path().join("sent.webp");
        std::fs::write(&file, sticker::make(&picture).unwrap().webp).unwrap();

        assert_eq!(keep_sticker(&workspace, &file), Ok(true));
        assert_eq!(keep_sticker(&workspace, &file), Ok(false));
        assert_eq!(workspace.stickers().unwrap().count().unwrap(), 1);

        let text = dir.path().join("note.webp");
        std::fs::write(&text, b"not a picture").unwrap();
        assert!(keep_sticker(&workspace, &text).is_err());
        assert!(keep_sticker(&workspace, &dir.path().join("gone.webp")).is_err());
    }

    fn target() -> Target {
        Target { account: AccountId::from_u128(7), chat: Jid::new("5511911110001@s.whatsapp.net") }
    }

    fn other_target() -> Target {
        Target { chat: Jid::new("5511911110002@s.whatsapp.net"), ..target() }
    }

    fn file(path: &Path) -> Source {
        Source::File(path.to_owned())
    }

    fn png(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
        let path = dir.join(name);
        RgbImage::from_fn(width, height, |x, y| Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 90]))
            .save_with_format(&path, ImageFormat::Png)
            .unwrap();
        path
    }

    /// Runs what the worker is asked to do right here, and hands back what it reports.
    fn work_through(tasks: Vec<Task>) -> Vec<Done> {
        let reports = Mutex::new(Vec::new());
        for task in tasks {
            run(task, &|msg| {
                if let Msg::Attach(done) = msg {
                    reports.lock().unwrap().push(done);
                }
            });
        }
        reports.into_inner().unwrap()
    }

    fn opened(attach: &mut Attach, tasks: Vec<Task>) {
        for done in work_through(tasks) {
            attach.apply(done);
        }
    }

    #[test]
    fn staging_opens_the_sheet_with_a_file_each_and_asks_the_worker_to_look_at_them() {
        let work = tempfile::tempdir().unwrap();
        let mut attach = Attach::default();
        let staged =
            attach.stage(&target(), vec![file(Path::new("/a/foto.png")), file(Path::new("/a/nota.pdf"))], work.path());
        let staged = staged.unwrap();
        assert_eq!(staged.tasks.len(), 2);
        assert_eq!(staged.left_out, 0);
        let sheet = attach.sheet.as_ref().unwrap();
        assert_eq!(sheet.items.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(), ["foto.png", "nota.pdf"]);
        assert!(sheet.items.iter().all(|item| item.load == Load::Opening));
        assert_ne!(sheet.items[0].id, sheet.items[1].id);
        assert!(sheet.is_opening() && sheet.ready_count() == 0);
        assert_eq!(sheet.current, 0);
        assert!(attach.take_jobs(None).is_err(), "nothing is ready yet");
        assert!(attach.sheet.is_some(), "and the sheet stays");
    }

    #[test]
    fn more_files_join_the_sheet_of_the_same_chat_and_never_of_another() {
        let work = tempfile::tempdir().unwrap();
        let mut attach = Attach::default();
        attach.stage(&target(), vec![file(Path::new("/a/um.png"))], work.path()).unwrap();
        attach.stage(&target(), vec![file(Path::new("/a/dois.png"))], work.path()).unwrap();
        let sheet = attach.sheet.as_ref().unwrap();
        assert_eq!(sheet.items.len(), 2);
        assert_eq!(sheet.current, 1, "the newest file is the one on show");
        let refused = attach.stage(&other_target(), vec![file(Path::new("/a/tres.png"))], work.path());
        assert!(refused.is_err());
        assert_eq!(attach.sheet.as_ref().unwrap().items.len(), 2, "nothing was added");
    }

    #[test]
    fn a_sheet_has_room_for_fifty_files_and_no_more() {
        let work = tempfile::tempdir().unwrap();
        let mut attach = Attach::default();
        assert_eq!(MAX_ITEMS, 50);
        let many = (0..MAX_ITEMS + 2).map(|number| file(Path::new(&format!("/a/{number}.png")))).collect();
        let staged = attach.stage(&target(), many, work.path()).unwrap();
        assert_eq!((staged.tasks.len(), staged.left_out), (MAX_ITEMS, 2));
        let more = attach.stage(&target(), vec![file(Path::new("/a/x.png"))], work.path()).unwrap();
        assert_eq!((more.tasks.len(), more.left_out), (0, 1), "the sheet is full");
        assert_eq!(attach.sheet.as_ref().unwrap().items.len(), MAX_ITEMS);
    }

    #[test]
    fn the_worker_says_what_a_file_is_and_shows_a_small_picture_of_a_photo() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let photo = png(source.path(), "foto.png", 2000, 1000);
        let note = source.path().join("notas.txt");
        std::fs::write(&note, "olá").unwrap();
        let mut attach = Attach::default();
        let staged = attach.stage(&target(), vec![file(&photo), file(&note)], work.path()).unwrap();
        opened(&mut attach, staged.tasks);

        let sheet = attach.sheet.as_ref().unwrap();
        let (photo, note) = (&sheet.items[0], &sheet.items[1]);
        assert!(photo.is_ready() && note.is_ready());
        assert_eq!(photo.class, Some(Class::Image));
        assert!(photo.size > 0);
        let preview = photo.preview.as_ref().expect("a photo has a picture");
        assert_eq!(preview.resolution(), [960, 480], "shrunk to the longest side the sheet shows, in proportion");
        assert_eq!(photo.picture, Some([960, 480]));
        assert_eq!((note.class, note.picture, note.preview.is_none()), (Some(Class::Document), None, true));
        assert_eq!(note.size, 4, "the bytes of \"olá\"");
        assert!(!sheet.is_opening());
        assert!(photo.can_edit() && photo.can_be_document() && photo.can_have_caption());
        assert!(!note.can_edit() && !note.can_be_document() && note.can_have_caption());
    }

    #[test]
    fn what_cannot_be_sent_fails_in_a_few_words_and_does_not_stop_the_others() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let empty = source.path().join("vazio.txt");
        std::fs::write(&empty, "").unwrap();
        let broken = source.path().join("quebrada.png");
        std::fs::write(&broken, b"this is not a picture at all").unwrap();
        let folder = source.path().join("pasta");
        std::fs::create_dir(&folder).unwrap();
        let good = source.path().join("bom.txt");
        std::fs::write(&good, "ok").unwrap();
        let missing = source.path().join("sumiu.pdf");

        let mut attach = Attach::default();
        let sources = [&empty, &broken, &folder, &good, &missing].map(|path| file(path)).to_vec();
        let staged = attach.stage(&target(), sources, work.path()).unwrap();
        opened(&mut attach, staged.tasks);

        let loads: Vec<&Load> = attach.sheet.as_ref().unwrap().items.iter().map(|item| &item.load).collect();
        assert_eq!(loads[0], &Load::Failed("o arquivo está vazio".into()));
        assert_eq!(loads[1], &Load::Failed("não consegui abrir a imagem".into()));
        assert!(matches!(loads[2], Load::Failed(why) if why.starts_with("pastas")));
        assert_eq!(loads[3], &Load::Ready);
        assert_eq!(loads[4], &Load::Failed("não consegui ler o arquivo".into()));

        // Sending takes what is ready and leaves the rest behind.
        let (_, jobs) = attach.take_jobs(None).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(attach.preparing.iter().map(|waiting| waiting.name.as_str()).collect::<Vec<_>>(), ["bom.txt"]);
        assert!(attach.sheet.is_none());
    }

    #[test]
    fn the_status_takes_photos_and_videos_only_and_never_a_sticker_or_a_document() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let photo = png(source.path(), "foto.png", 40, 30);
        let text = source.path().join("nota.txt");
        std::fs::write(&text, "ok").unwrap();
        let status = Target { account: AccountId::from_u128(7), chat: Jid::new(Jid::STATUS) };

        // Even when the sticker panel asked for the files.
        let mut attach = Attach { stickers_next: true, ..Attach::default() };
        let staged = attach.stage(&status, vec![file(&photo), file(&text)], work.path()).unwrap();
        opened(&mut attach, staged.tasks);
        let items = &attach.sheet.as_ref().unwrap().items;
        assert_eq!(items[0].load, Load::Ready);
        assert!(!items[0].is_sticker() && !items[0].can_be_sticker() && !items[0].can_be_document());
        assert!(items[0].can_edit() && items[0].can_have_caption());
        assert_eq!(items[1].load, Load::Failed("O status aceita só fotos e vídeos.".into()));

        let (target, jobs) = attach.take_jobs(None).unwrap();
        assert!(target.chat.is_status());
        assert_eq!(jobs.len(), 1);
    }

    #[test]
    fn a_pasted_picture_is_a_photo_with_no_file() {
        let work = tempfile::tempdir().unwrap();
        let shot = RgbaImage::from_pixel(300, 200, zapspace_media::image::Rgba([10, 120, 200, 255]));
        let mut attach = Attach::default();
        let staged = attach.stage(&target(), vec![Source::Pasted(Arc::new(shot))], work.path()).unwrap();
        opened(&mut attach, staged.tasks);
        let item = &attach.sheet.as_ref().unwrap().items[0];
        assert_eq!((item.name.as_str(), item.class, item.size), ("Imagem colada", Some(Class::Image), 0));
        assert!(item.can_edit());
        assert!(!item.can_be_document(), "there is no file to send as a document");
        let (_, jobs) = attach.take_jobs(None).unwrap();
        assert!(matches!(jobs[0].what, Work::Pasted(_)));
    }

    #[test]
    fn a_transparent_picture_is_shown_over_white_as_it_will_be_sent() {
        let clear = RgbaImage::from_pixel(4, 4, zapspace_media::image::Rgba([0, 0, 0, 0]));
        let shown = preview_of_rgba(Cow::Owned(clear));
        assert!(
            shown
                .pixels()
                .iter()
                .all(|pixel| pixel.r() == 255 && pixel.g() == 255 && pixel.b() == 255 && pixel.a() == 255)
        );
    }

    #[test]
    fn sending_makes_a_job_for_each_ready_file_in_order_and_closes_the_sheet() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (photo, doc, song) =
            (png(source.path(), "foto.png", 64, 48), source.path().join("a.pdf"), source.path().join("b.m4a"));
        std::fs::write(&doc, "%PDF").unwrap();
        std::fs::write(&song, "m4a").unwrap();
        let mut attach = Attach::default();
        let staged = attach.stage(&target(), vec![file(&photo), file(&doc), file(&song)], work.path()).unwrap();
        opened(&mut attach, staged.tasks);
        {
            let sheet = attach.sheet.as_mut().unwrap();
            sheet.items[0].caption = "  olha só @Ana Paula  ".into();
            sheet.pointed = vec![crate::state::Person { name: "Ana Paula".into(), digits: "5511999990001".into() }];
            sheet.items[0].as_document = true;
            sheet.items[1].caption = "contrato".into();
            sheet.items[2].caption = "isto some: áudio não tem legenda".into();
        }
        let (to, jobs) = attach.take_jobs(None).unwrap();
        assert_eq!(to, target());
        assert!(attach.sheet.is_none());
        let names: Vec<&str> = attach.preparing.iter().map(|waiting| waiting.name.as_str()).collect();
        assert_eq!(names, ["foto.png", "a.pdf", "b.m4a"]);
        assert_eq!(
            jobs.iter().map(|job| job.caption.as_deref()).collect::<Vec<_>>(),
            [Some("olha só @5511999990001"), Some("contrato"), None]
        );
        assert!(matches!(&jobs[0].what, Work::File { intent: Intent::Document, .. }), "the photo went as a document");
        assert!(matches!(&jobs[1].what, Work::File { intent: Intent::Auto, .. }));
        assert_eq!(attach.preparing.len(), 3);
        assert_eq!(attach.preparing_for(&target()).count(), 3);
        assert_eq!(attach.preparing_for(&other_target()).count(), 0);
        let ids: Vec<u64> = jobs.iter().map(|job| job.id).collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "in the order they were chosen");
    }

    #[test]
    fn a_job_that_finishes_leaves_the_list_and_a_failure_says_so() {
        let work = tempfile::tempdir().unwrap();
        let mut attach = Attach::default();
        let staged =
            attach.stage(&target(), vec![Source::Pasted(Arc::new(RgbaImage::new(8, 8)))], work.path()).unwrap();
        opened(&mut attach, staged.tasks);
        let (_, jobs) = attach.take_jobs(None).unwrap();
        let id = jobs[0].id;
        assert_eq!(
            attach.apply(Done::Dispatched { job: id, outcome: Err("o arquivo está vazio".into()) }).as_deref(),
            Some("Não foi possível enviar \"Imagem colada\": o arquivo está vazio.")
        );
        assert!(attach.preparing.is_empty());
        assert_eq!(attach.apply(Done::Dispatched { job: id, outcome: Ok(()) }), None, "a second report is ignored");
    }

    #[test]
    fn the_user_can_stop_a_file_that_is_being_made_ready() {
        let work = tempfile::tempdir().unwrap();
        let mut attach = Attach::default();
        let staged =
            attach.stage(&target(), vec![Source::Pasted(Arc::new(RgbaImage::new(8, 8)))], work.path()).unwrap();
        opened(&mut attach, staged.tasks);
        let (_, jobs) = attach.take_jobs(None).unwrap();
        assert!(!jobs[0].cancel.is_cancelled());
        attach.cancel_preparing(jobs[0].id);
        assert!(jobs[0].cancel.is_cancelled());
        attach.cancel_preparing(999);
    }

    #[test]
    fn taking_a_file_out_moves_the_one_on_show_and_the_last_one_closes_the_sheet() {
        let work = tempfile::tempdir().unwrap();
        let mut attach = Attach::default();
        let names = ["a.txt", "b.txt", "c.txt"];
        attach.stage(&target(), names.iter().map(|name| file(Path::new(name))).collect(), work.path()).unwrap();
        attach.select(2);
        attach.remove(0);
        let on_show = |attach: &Attach| {
            let sheet = attach.sheet.as_ref().unwrap();
            sheet.items[sheet.current].name.clone()
        };
        assert_eq!(on_show(&attach), "c.txt", "still the same file");
        attach.remove(1);
        assert_eq!(on_show(&attach), "b.txt");
        attach.remove(7);
        attach.remove(0);
        assert!(attach.sheet.is_none(), "nothing left to send");
        attach.remove(0);
        attach.select(3);
    }

    #[test]
    fn closing_the_sheet_stops_the_work_on_its_files() {
        let work = tempfile::tempdir().unwrap();
        let mut attach = Attach::default();
        let staged = attach.stage(&target(), vec![file(Path::new("/a/x.png"))], work.path()).unwrap();
        let Task::Open { cancel, .. } = &staged.tasks[0] else { panic!("a task to look at the file") };
        assert!(!cancel.is_cancelled());
        let cancel = cancel.clone();
        attach.close();
        assert!(attach.sheet.is_none() && cancel.is_cancelled());
        // What the worker had under way arrives late and finds nobody waiting.
        let late = work_through(staged.tasks);
        for done in late {
            assert_eq!(attach.apply(done), None);
        }
    }

    #[test]
    fn a_picture_put_in_the_sheet_to_be_edited_is_due_once_it_was_looked_at() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let photo = png(source.path(), "foto.png", 640, 480);
        let mut attach = Attach::default();
        assert!(!attach.edit_due(), "nobody asked");
        let staged = attach.stage(&target(), vec![file(&photo)], work.path()).unwrap();
        attach.edit_next = true;
        assert!(!attach.edit_due() && attach.edit_next, "the worker has not looked at it yet");
        opened(&mut attach, staged.tasks);
        assert!(attach.edit_due(), "it is a picture, and ready");
        assert!(!attach.edit_due(), "said once");

        // A sheet that is closed meanwhile ends the wait.
        attach.edit_next = true;
        attach.close();
        assert!(!attach.edit_due() && !attach.edit_next);
    }

    #[test]
    fn the_editor_opens_after_the_worker_has_read_the_picture_and_only_once() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let photo = png(source.path(), "grande.png", 3200, 1600);
        let mut attach = Attach::default();
        let staged = attach.stage(&target(), vec![file(&photo)], work.path()).unwrap();
        opened(&mut attach, staged.tasks);

        let task = attach.edit_current(work.path()).expect("the picture has to be read for the editor");
        assert!(attach.sheet.as_ref().unwrap().items[0].opening_editor);
        assert!(attach.edit_current(work.path()).is_none(), "already being opened");
        opened(&mut attach, vec![task]);
        let sheet = attach.sheet.as_ref().unwrap();
        let item = &sheet.items[0];
        assert!(!item.opening_editor);
        assert_eq!(sheet.editing, Some(item.id));
        assert_eq!(
            item.editor.as_ref().unwrap().source_size(),
            (1600, 800),
            "the editor works at the size that is sent"
        );

        // Closing it with nothing done gives the memory back; opening it again reads the picture again.
        attach.finish_editing(true, None, None);
        let item = &attach.sheet.as_ref().unwrap().items[0];
        assert!(item.editor.is_none() && attach.sheet.as_ref().unwrap().editing.is_none());
        assert!(attach.edit_current(work.path()).is_some());
    }

    #[test]
    fn what_was_drawn_stays_when_the_editor_is_kept_and_goes_when_it_is_not() {
        let work = tempfile::tempdir().unwrap();
        let shot = RgbaImage::from_pixel(400, 300, zapspace_media::image::Rgba([240, 240, 240, 255]));
        let mut attach = Attach::default();
        let staged = attach.stage(&target(), vec![Source::Pasted(Arc::new(shot))], work.path()).unwrap();
        opened(&mut attach, staged.tasks);
        let before_preview = attach.sheet.as_mut().unwrap().items[0].preview.take().unwrap();

        let task = attach.edit_current(work.path()).unwrap();
        opened(&mut attach, vec![task]);
        let first = attach.sheet.as_mut().unwrap().editing_item_mut().unwrap();
        let history = first.editor.as_ref().unwrap().history();
        first.editor.as_mut().unwrap().add(Annotation::Line {
            from: Point::new(0.0, 150.0),
            to: Point::new(399.0, 150.0),
            width: 20.0,
            color: Color::rgb(255, 0, 0),
        });
        // Cancelled: back to the picture as it was, and no editor to keep.
        attach.finish_editing(false, Some(history), None);
        let item = &attach.sheet.as_ref().unwrap().items[0];
        assert!(item.editor.is_none());
        assert_eq!(
            item.preview.as_ref().unwrap().pixels(),
            before_preview.pixels(),
            "a picture to put on screen again"
        );

        // Done, this time: the preview shows the red line, and the editor stays for sending.
        let task = attach.edit_current(work.path()).unwrap();
        opened(&mut attach, vec![task]);
        let editing = attach.sheet.as_mut().unwrap().editing_item_mut().unwrap();
        editing.editor.as_mut().unwrap().add(Annotation::stroke(
            &[Point::new(0.0, 150.0), Point::new(399.0, 150.0)],
            20.0,
            Color::rgb(255, 0, 0),
            StrokeKind::Pen,
        ));
        attach.finish_editing(true, None, None);
        let item = &attach.sheet.as_ref().unwrap().items[0];
        assert!(item.is_edited());
        let preview = item.preview.as_ref().unwrap();
        let [width, height] = preview.resolution();
        let middle = preview.pixels()[(height / 2) * width + width / 2];
        assert!(middle.r() > 200 && middle.g() < 60, "the line is in the preview: {middle:?}");
        let (_, jobs) = attach.take_jobs(None).unwrap();
        assert!(matches!(jobs[0].what, Work::Edited { .. }), "an edited picture goes out as edited");
    }

    #[test]
    fn a_photo_that_goes_as_a_document_is_not_edited() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let photo = png(source.path(), "foto.png", 100, 80);
        let mut attach = Attach::default();
        let staged = attach.stage(&target(), vec![file(&photo)], work.path()).unwrap();
        opened(&mut attach, staged.tasks);
        attach.sheet.as_mut().unwrap().items[0].as_document = true;
        assert!(attach.edit_current(work.path()).is_none());
        assert!(!attach.sheet.as_ref().unwrap().items[0].can_edit());
    }

    #[test]
    fn a_panic_in_the_work_is_reported_instead_of_taking_the_thread_down() {
        // A picture that is the wrong size for its pixels would panic when it is made into a texture.
        let bad = Source::Pasted(Arc::new(RgbaImage::new(1, 1)));
        let reports =
            work_through(vec![Task::Open { item: 1, source: bad, work: PathBuf::new(), cancel: Cancel::new() }]);
        assert!(matches!(reports.as_slice(), [Done::Opened { item: 1, outcome: Ok(_) }]));

        let cancelled = Cancel::new();
        cancelled.cancel();
        let reports = work_through(vec![Task::Open {
            item: 2,
            source: Source::File(PathBuf::from("/nowhere")),
            work: PathBuf::new(),
            cancel: cancelled,
        }]);
        assert!(matches!(reports.as_slice(), [Done::Opened { item: 2, outcome: Err(_) }]));
    }

    #[test]
    fn the_worker_thread_does_what_it_is_given_in_order() {
        let (source, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let photo = png(source.path(), "foto.png", 64, 64);
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        let worker = Worker::start(Arc::new(move |msg| {
            if let Msg::Attach(Done::Opened { item, outcome }) = msg {
                let _ = sender.lock().unwrap().send((item, outcome.is_ok()));
            }
        }));
        let mut attach = Attach::default();
        let sources = vec![file(&photo), file(&source.path().join("nada.txt")), file(&photo)];
        let staged = attach.stage(&target(), sources, work.path()).unwrap();
        let ids: Vec<u64> = attach.sheet.as_ref().unwrap().items.iter().map(|item| item.id).collect();
        worker.submit(staged.tasks);
        let answers: Vec<(u64, bool)> =
            (0..3).map(|_| receiver.recv_timeout(std::time::Duration::from_secs(20)).unwrap()).collect();
        assert_eq!(answers, [(ids[0], true), (ids[1], false), (ids[2], true)]);
    }

    #[test]
    fn a_recording_waits_in_line_like_any_file_and_says_what_it_is() {
        let mut attach = Attach::default();
        let job = attach.voice_job(&target(), 16_000, vec![1, 2, 3], false);
        assert!(matches!(&job.what, Work::Voice { rate: 16_000, samples } if samples.len() == 3));
        assert_eq!(job.caption, None);
        let waiting: Vec<_> = attach.preparing_for(&target()).map(|job| job.name.clone()).collect();
        assert_eq!(waiting, ["nota de voz"]);
        assert_eq!(attach.preparing_for(&other_target()).count(), 0);
        assert_eq!(
            media_error_text(&MediaError::Unsupported("the recording is too short")),
            "a gravação ficou curta demais"
        );
        assert_eq!(
            media_error_text(&MediaError::Unsupported("off the Mac a long video cannot be cut into parts")),
            format!("{HERE} não dá para dividir um vídeo longo; envie como documento")
        );
        assert_eq!(
            media_error_text(&MediaError::Unsupported("off the Mac only H.264 videos can be sent as video")),
            format!("{HERE} só vídeos MP4 (H.264) vão como vídeo; envie como documento")
        );
        assert_eq!(
            media_error_text(&MediaError::Unsupported("off the Mac this kind of audio can only go as a document")),
            format!("{HERE} este arquivo só pode ir como documento")
        );
    }

    /// A voice note in which the system's own voice says `words`, as one travels: Opus in an
    /// Ogg file. `None` where the system has no such voice.
    #[cfg(target_os = "macos")]
    fn spoken_note(folder: &Path, name: &str, voice_name: &str, words: &str) -> Option<PathBuf> {
        let wav = folder.join(format!("{name}.said.wav"));
        let said = std::process::Command::new("say")
            .args(["-v", voice_name, "--data-format=LEI16@16000", "-o"])
            .arg(&wav)
            .arg(words)
            .status()
            .is_ok_and(|status| status.success());
        let (rate, samples) = voice::wav::samples(&std::fs::read(&wav).ok().filter(|_| said)?)?;
        let outbox = tempfile::tempdir().ok()?;
        let note = voice::prepare_recording(rate, &samples, outbox.path(), &Cancel::new()).ok()?;
        let ogg = folder.join(format!("{name}.ogg"));
        std::fs::copy(&note.path, &ogg).ok()?;
        Some(ogg)
    }

    /// A voice note as one travels (Opus in an Ogg file), of a tone.
    fn toned_note(folder: &Path) -> PathBuf {
        let tone: Vec<i16> = (0..32_000).map(|i| ((f64::from(i) * 0.2).sin() * 6000.0) as i16).collect();
        let outbox = tempfile::tempdir().unwrap();
        let note = voice::prepare_recording(16_000, &tone, outbox.path(), &Cancel::new()).unwrap();
        let ogg = folder.join("nota.ogg");
        std::fs::copy(&note.path, &ogg).unwrap();
        ogg
    }

    #[test]
    fn off_the_mac_a_voice_note_is_made_a_wav_for_the_helper_and_the_rest_goes_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let note = toned_note(dir.path());
        let given = decoded_voice(&note).unwrap();
        assert_eq!(given, dir.path().join("nota.wav"));
        let (rate, samples) = voice::wav::samples(&std::fs::read(&given).unwrap()).unwrap();
        assert_eq!(rate, zapspace_media::codec::RATE);
        assert!(samples.len() > 80_000, "two seconds of it, at the rate it is decoded at");
        assert!(samples.iter().any(|sample| sample.abs() > 1000), "and it is heard");
        // Asked again, it is the one written before.
        assert_eq!(decoded_voice(&note).unwrap(), given);
        assert!(!dir.path().join("nota.wav.part").exists());

        // A WAV, an MP3: the helper reads them by itself.
        let wav = dir.path().join("som.wav");
        std::fs::write(&wav, voice::wav::write(16_000, &[0, 1, 2, 3])).unwrap();
        assert_eq!(decoded_voice(&wav).unwrap(), wav);
        let other = dir.path().join("musica.mp3");
        std::fs::write(&other, b"ID3 and what follows").unwrap();
        assert_eq!(decoded_voice(&other).unwrap(), other);
        // An Ogg file that is not a voice note is left to the helper too.
        let vorbis = dir.path().join("outro.ogg");
        std::fs::write(&vorbis, b"OggS but nothing that decodes").unwrap();
        assert_eq!(decoded_voice(&vorbis).unwrap(), vorbis);
        assert_eq!(decoded_voice(&dir.path().join("gone.ogg")), None);
    }

    /// A stand-in for a helper: a script that answers as one would.
    #[cfg(unix)]
    fn stand_in(folder: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = folder.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_that_cannot_do_it_here_leaves_the_sound_to_the_next() {
        use crate::scribe::{Reader, Trouble};

        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("som.wav");
        std::fs::write(&wav, voice::wav::write(16_000, &[0; 1600])).unwrap();
        let model = dir.path().join("modelo.bin");
        let deaf = Reader { helper: stand_in(dir.path(), "system", "echo unsupported >&2; exit 3"), model: None };
        let own = |script: &str| Reader { helper: stand_in(dir.path(), "own", script), model: Some(model.clone()) };

        // The system has no recognizer: the one that comes with the program writes it down,
        // told where its model is.
        let heard = hear(&[deaf.clone(), own(r#"echo pt-BR; basename "$2""#)], &wav).unwrap();
        assert_eq!((heard.language.as_str(), heard.text.as_str()), ("pt-BR", "modelo.bin"));
        // Its model is not there: that is the window's to bring.
        assert_eq!(hear(&[deaf.clone(), own("echo no-model >&2; exit 4")], &wav), Err(Trouble::NeedsModel));
        assert_eq!(hear(&[own("echo no-model >&2; exit 4")], &wav), Err(Trouble::NeedsModel));
        // The system's own has none for the languages: that is another matter.
        let system = Reader { helper: stand_in(dir.path(), "modelless", "echo no-model >&2; exit 4"), model: None };
        assert_eq!(hear(&[system, own("echo pt-BR; echo never")], &wav), Err(Trouble::NoModel));
        // Neither can: there is no recognizer here.
        assert_eq!(hear(&[deaf.clone(), own("echo unsupported >&2; exit 3")], &wav), Err(Trouble::NoRecognizer));
        assert_eq!(hear(std::slice::from_ref(&deaf), &wav), Err(Trouble::NoRecognizer));
        // Nobody speaks in it, or it goes wrong: the next is not asked.
        assert_eq!(hear(&[own("exit 0"), deaf.clone()], &wav), Err(Trouble::Silent));
        assert_eq!(hear(&[own("echo failed >&2; exit 1"), deaf], &wav), Err(Trouble::Failed));
        assert_eq!(hear(&[], &wav), Err(Trouble::Failed));
    }

    /// With `zapspace-whisper` built and `ZAPSPACE_WHISPER_MODEL` naming its model, this
    /// goes all the way with the recognizer of Windows and Linux: a voice note as it
    /// arrives, decoded as it is off the Mac, and written down in the language it is spoken
    /// in. The voices are the Mac's, so it is here that it is tried.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_recognizer_that_comes_with_the_program_writes_a_voice_note_down() {
        use crate::scribe::{Reader, Trouble};

        let beside = std::env::current_exe().unwrap();
        let helper =
            beside.ancestors().skip(1).take(5).map(|folder| folder.join("zapspace-whisper")).find(|at| at.is_file());
        let model = std::env::var_os("ZAPSPACE_WHISPER_MODEL").map(PathBuf::from).filter(|model| model.is_file());
        let (Some(helper), Some(model)) = (helper, model) else {
            eprintln!("zapspace-whisper or its model is not here (ZAPSPACE_WHISPER_MODEL): nothing was written down");
            return;
        };
        let reader = Reader { helper, model: Some(model) };
        let dir = tempfile::tempdir().unwrap();
        let spoken = [
            ("pt", "Luciana", "pt-BR", "Oi, tudo bem? Preciso confirmar a reunião de amanhã às dez e meia.", "reunião"),
            ("en", "Samantha", "en-US", "Hi, the build passed this morning. Can you review the migration?", "build"),
        ];
        for (name, voice_name, language, words, expected) in spoken {
            let Some(note) = spoken_note(dir.path(), name, voice_name, words) else {
                eprintln!("the system has no voice {voice_name}: {language} was not tried");
                continue;
            };
            // As it is done off the Mac: the voice note decoded here, and handed over.
            let sound = decoded_voice(&note).unwrap();
            assert_eq!(sound.extension().and_then(|extension| extension.to_str()), Some("wav"));
            let heard = hear(std::slice::from_ref(&reader), &sound).unwrap();
            assert_eq!(heard.language, language);
            assert!(heard.text.to_lowercase().contains(expected), "{} letters heard", heard.text.len());
        }
        let tone = toned_note(dir.path());
        assert_eq!(hear(std::slice::from_ref(&reader), &decoded_voice(&tone).unwrap()), Err(Trouble::Silent));
        // Without its model it says so.
        let lost = Reader { model: Some(dir.path().join("nowhere.bin")), ..reader };
        assert_eq!(hear(&[lost], &decoded_voice(&tone).unwrap()), Err(Trouble::NeedsModel));
    }

    /// With the helper built (`scripts/build-film-helper.sh`) on a system that has the
    /// recognizer and the voices, this goes all the way: a voice note as it arrives, made a
    /// sound the system reads, and written down in the language it is spoken in.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_voice_note_is_written_down_in_the_language_it_is_spoken_in() {
        use crate::scribe::Trouble;

        // The helper is built beside the window's binary; a test's own is a few folders further in.
        let beside = std::env::current_exe().unwrap();
        let helper =
            beside.ancestors().skip(1).take(5).map(|folder| folder.join("zapspace-transcribe")).find(|at| at.is_file());
        let Some(helper) = helper else {
            eprintln!("zapspace-transcribe was not built (scripts/build-film-helper.sh): nothing was written down");
            return;
        };
        let helper = crate::scribe::Reader { helper, model: None };
        let dir = tempfile::tempdir().unwrap();
        let spoken = [
            ("pt", "Luciana", "pt-BR", "Oi, tudo bem? Preciso confirmar a reunião de amanhã às dez e meia.", "reunião"),
            ("en", "Samantha", "en-US", "Hi, the build passed this morning. Can you review the migration?", "build"),
        ];
        for (name, voice_name, language, words, expected) in spoken {
            let Some(note) = spoken_note(dir.path(), name, voice_name, words) else {
                eprintln!("the system has no voice {voice_name}: {language} was not tried");
                continue;
            };
            match hear(std::slice::from_ref(&helper), &note) {
                Ok(heard) => {
                    assert_eq!(heard.language, language);
                    assert!(heard.text.to_lowercase().contains(expected), "{} letters heard", heard.text.len());
                }
                Err(Trouble::NoRecognizer | Trouble::NoModel) => {
                    eprintln!("this system cannot write {language} down: only the way there was tried");
                    return;
                }
                Err(trouble) => panic!("{language} was not written down: {trouble:?}"),
            }
        }

        // Nobody speaks in a tone: there is nothing to write down, and that is said.
        let tone: Vec<i16> = (0..48_000).map(|i| ((f64::from(i) * 0.2).sin() * 6000.0) as i16).collect();
        let wav = dir.path().join("tone.wav");
        std::fs::write(&wav, voice::wav::write(16_000, &tone)).unwrap();
        assert_eq!(hear(std::slice::from_ref(&helper), &wav), Err(Trouble::Silent));
        assert_eq!(hear(std::slice::from_ref(&helper), &dir.path().join("gone.ogg")), Err(Trouble::Failed));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_voice_note_is_made_playable_beside_itself_and_other_sounds_are_played_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let samples: Vec<i16> = (0..16_000).map(|i| ((f64::from(i) * 0.2).sin() * 6000.0) as i16).collect();
        let plain = dir.path().join("0a-a.wav");
        std::fs::write(&plain, voice::wav::write(16_000, &samples)).unwrap();
        assert_eq!(playable_sound(&plain), Some(plain.clone()));

        let outbox = tempfile::tempdir().unwrap();
        let note = voice::prepare_recording(16_000, &samples, outbox.path(), &Cancel::new()).unwrap();
        let ogg = dir.path().join("0b-a.ogg");
        std::fs::copy(&note.path, &ogg).unwrap();
        let wrapped = playable_sound(&ogg).unwrap();
        assert_eq!(wrapped, dir.path().join("0b-a.wav"));
        let (rate, decoded) = voice::wav::samples(&std::fs::read(&wrapped).unwrap()).unwrap();
        assert_eq!(rate, 48_000);
        assert!((47_000..=49_000).contains(&decoded.len()), "a second of sound: {}", decoded.len());
        assert_eq!(playable_sound(&ogg), Some(wrapped), "made once, found again");
        assert!(!dir.path().join("0b-a.wav.part").exists());

        // What the system cannot turn into a WAV is played as it is.
        let odd = dir.path().join("0d-a.mp3");
        std::fs::write(&odd, [0xff, 0xfb, 0x90, 0x64, 0, 0]).unwrap();
        assert_eq!(playable_sound(&odd), Some(odd.clone()));
        assert!(!dir.path().join("0d-a.wav.part").exists());

        let broken = dir.path().join("0c-a.ogg");
        std::fs::write(&broken, b"OggS and nothing else").unwrap();
        assert_eq!(playable_sound(&broken), None);
        assert_eq!(playable_sound(&dir.path().join("gone.ogg")), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_sound_this_program_decodes_is_played_as_it_is_and_one_nobody_turns_is_not_opened_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("0a-a.wav");
        std::fs::write(&plain, voice::wav::write(16_000, &[0; 1_600])).unwrap();
        assert_eq!(playable_sound(&plain), Some(plain.clone()));

        let broken = dir.path().join("0d-a.mp3");
        std::fs::write(&broken, b"nothing that sounds").unwrap();
        assert_eq!(playable_sound(&broken), None);
        assert!(!dir.path().join("0d-a.tocar.part").exists());

        // One turned before is found again.
        let ready = dir.path().join("0e-a.tocar.wav");
        std::fs::copy(&plain, &ready).unwrap();
        assert_eq!(playable_sound(&dir.path().join("0e-a.mp3")), Some(ready));
    }

    #[test]
    fn errors_of_the_media_crate_never_carry_a_path() {
        let io = std::io::Error::other("/Users/fulano/segredo.pdf");
        let all = [
            media_error_text(&MediaError::Io(io)),
            media_error_text(&MediaError::Empty),
            media_error_text(&MediaError::TooBig { size: 120_000_000, limit: 100_000_000 }),
            media_error_text(&MediaError::Unsupported("secret.bin")),
            media_error_text(&MediaError::Picture("/Users/fulano/x.png".into())),
            media_error_text(&MediaError::ToolMissing("avconvert")),
            media_error_text(&MediaError::Tool { tool: "sips", detail: "/Users/fulano/y.png".into() }),
            media_error_text(&MediaError::TimedOut("avconvert")),
        ];
        for text in &all {
            assert!(!text.contains("fulano") && !text.contains("secret"), "{text}");
        }
        assert_eq!(all[2], "o arquivo tem 120 MB e o limite é 100 MB");
    }
}
