//! The window: the rail of accounts on the left, the chat list beside it, the
//! conversation on the right. This module owns the frame loop; the parts live next to it.

mod album;
mod attach;
mod brand;
mod chats;
mod color_wheel;
mod conversation;
mod dialogs;
mod editor;
mod emoji;
mod extras;
mod forward;
mod icons;
mod linkcard;
mod markbox;
mod media;
mod menu;
mod paint;
mod pairing;
mod play;
mod post;
mod rail;
mod share;
mod status;
mod stickers;
mod update;
mod viewer;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Key, Modifiers, Sense, Ui, pos2, vec2};

pub use self::dialogs::Kind as Dialog;
pub use self::play::Play;
use crate::attach::{Source, Target, Worker};
use crate::desk::Desk;
use crate::engine::{ACCOUNT_COLORS, Control};
use crate::fonts;
use crate::picker;
use crate::state::{Model, Msg, Scope, Show};
use crate::theme::{Palette, account_color, mix, on_color};
use crate::updater::Updater;
use icons::Icon;

/// How long the caret goes on blinking after the last thing the user did, in seconds.
const CARET_BLINKS_FOR: f64 = 5.0;

/// What the command line asked of the window beyond showing the app.
#[derive(Default)]
pub struct Options {
    /// Writes a picture of the window (PPM) once it has been up for `shot_after` seconds.
    pub shot: Option<PathBuf>,
    pub shot_after: f64,
    /// Scrolls the conversation to its oldest loaded message after this many seconds.
    pub scroll_top: Option<f64>,
    /// Closes the window after this many seconds.
    pub exit_after: Option<f64>,
    /// Starts on this list (0 is every account, 1 the first account, and so on), with this
    /// chat (a position in the list) open.
    pub open: Option<(usize, Option<usize>)>,
    /// Starts with this window over the main one.
    pub dialog: Option<Dialog>,
    /// Leaves this text typed in the message box of the chat opened by `open`.
    pub draft: Option<String>,
    /// Starts with the list narrowed to this.
    pub show: Show,
    /// Starts with this typed in the search box.
    pub search: Option<String>,
    /// What a person would do at the window, done by a script.
    pub play: Option<Play>,
}

pub struct ZapApp {
    model: Model,
    inbox: Receiver<Msg>,
    control: Control,
    options: Options,
    started: Instant,
    shot_requested: bool,
    scrolled: bool,
    opened_from_options: bool,
    /// What the script asked of the window itself, to be done in this frame.
    asks: Vec<play::Ask>,
    conversation: conversation::View,
    chats: chats::Request,
    qr: pairing::QrCache,
    /// What is being typed to enter a Telegram account.
    login: pairing::Login,
    dialogs: dialogs::Dialogs,
    /// The sheet that shows what is about to be sent.
    sheet: attach::State,
    /// The picture editor, which takes the whole window while a picture of the sheet is being changed.
    editor: editor::State,
    stickers: stickers::State,
    /// The picture of a message, shown over the window.
    viewer: viewer::State,
    status: status::State,
    post: post::State,
    emoji: emoji::State,
    forward: forward::State,
    share: share::State,
    /// The Dock icon, the menu bar item and the system's banners.
    desk: Desk,
    /// Looks at files and makes them ready, off the window's thread.
    worker: Worker,
    /// Looks for a newer version, and installs it when the user says so.
    updates: Updater,
    /// The window was told to close for the new version to take its place.
    leaving: bool,
    /// The notes of the newer version are open; and the last version they opened by
    /// themselves for, once a run.
    notes_open: bool,
    notes_shown: Option<crate::update::Version>,
    /// Files are being dragged over the window.
    drop_hover: bool,
    title: String,
    /// When the user last did anything to the window, in the window's own time.
    last_input: f64,
    caret_blinks: bool,
    /// The Dock icon was asked to bounce for a call that rings.
    asking_attention: bool,
}

impl ZapApp {
    pub fn new(mut model: Model, inbox: Receiver<Msg>, control: Control, updates: Updater, options: Options) -> Self {
        let mut dialogs = dialogs::Dialogs::default();
        dialogs.app_built_in = control.telegram_app_built_in();
        model.show = options.show;
        if let Some(text) = &options.search {
            model.search = text.clone();
        }
        model.rebuild_list();
        let worker = {
            let control = control.clone();
            Worker::start(Arc::new(move |msg| control.post(msg)))
        };
        let pretend_microphone = options.play.is_some();
        // A script leaves the Dock, the menu bar and the banners alone.
        let quiet_desk = options.play.is_some();
        // A script makes no sound and opens no window of the system.
        model.opened.quiet = options.play.is_some();
        model.pretend_sound |= options.play.is_some();
        model.chimes.quiet = options.play.is_some();
        model.calls_silent = crate::theme::silent_calls();
        model.messages_silent = crate::theme::silent_messages();
        Self {
            model,
            inbox,
            control,
            options,
            started: Instant::now(),
            shot_requested: false,
            scrolled: false,
            opened_from_options: false,
            asks: Vec::new(),
            conversation: conversation::View::new(pretend_microphone),
            chats: chats::Request { narrow: crate::theme::narrow_list(), ..chats::Request::default() },
            qr: pairing::QrCache::default(),
            login: pairing::Login::default(),
            dialogs,
            sheet: attach::State::default(),
            editor: editor::State::default(),
            stickers: stickers::State::default(),
            desk: Desk::new(quiet_desk),
            viewer: viewer::State::default(),
            status: status::State::default(),
            post: post::State::default(),
            emoji: emoji::State::default(),
            forward: forward::State::default(),
            share: share::State::default(),
            worker,
            updates,
            leaving: false,
            notes_open: false,
            notes_shown: None,
            drop_hover: false,
            title: String::new(),
            last_input: 0.0,
            caret_blinks: true,
            asking_attention: false,
        }
    }

    /// A caret that blinks is two frames a second for as long as the window is in front, with
    /// nobody typing. It blinks while the user is at the window, and stays lit once they stop.
    fn rest_caret(&mut self, ctx: &egui::Context) {
        let (now, active) = ctx.input(|input| (input.time, !input.events.is_empty()));
        if active {
            self.last_input = now;
        }
        let blinks = now - self.last_input < CARET_BLINKS_FOR;
        if blinks != self.caret_blinks {
            self.caret_blinks = blinks;
            ctx.all_styles_mut(|style| style.visuals.text_cursor.blink = blinks);
            // A frame reads its style when it starts: the next one draws the caret the new way.
            ctx.request_repaint();
        }
    }

    /// Opens the list, the chat and the window the command line asked for, once there is something to open.
    fn open_from_options(&mut self) {
        if self.opened_from_options {
            return;
        }
        if let Some((scope, chat)) = self.options.open {
            if scope > self.model.tabs.len() {
                return;
            }
            self.model.set_scope(if scope == 0 { Scope::All } else { Scope::Account(scope - 1) });
            self.model.refresh();
            if let Some(position) = chat
                && let Some(entry) = self.model.list.get(position).copied()
            {
                let jid = self.model.entry(entry).1.chat.jid.clone();
                self.model.open_chat(entry.tab, &jid);
                if let (Some(text), Some(draft)) = (self.options.draft.clone(), self.model.draft_mut()) {
                    *draft = text;
                }
            }
        }
        if let Some(kind) = self.options.dialog {
            self.dialogs.open_kind(kind, &mut self.model);
        }
        self.opened_from_options = true;
    }

    /// Screenshot, timed scroll and timed exit, for trying the window without a person at it.
    /// They run from `logic`, so that the picture is taken and the window closes on time even
    /// when it is covered or minimized.
    fn script(&mut self, ctx: &egui::Context) {
        let elapsed = self.started.elapsed().as_secs_f64();
        if let Some(path) = self.options.shot.clone()
            && !self.shot_requested
        {
            if elapsed >= self.options.shot_after {
                self.shot_requested = true;
                shoot(ctx, path);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(self.options.shot_after - elapsed + 0.02));
            }
        }
        if let Some(at) = self.options.scroll_top
            && !self.scrolled
        {
            if elapsed >= at {
                self.scrolled = true;
                self.conversation.jump_to_top();
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(at - elapsed + 0.02));
            }
        }
        if let Some(end) = self.options.exit_after {
            if elapsed >= end {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(end - elapsed + 0.02));
            }
        }
        for ask in self.asks.drain(..) {
            match ask {
                play::Ask::Shot(path) => shoot(ctx, path),
                play::Ask::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
        if let Some(wait) = self.options.play.as_ref().and_then(|play| play.wait(elapsed)) {
            ctx.request_repaint_after(wait);
            // A step is taken in by a frame that is drawn, and a window nobody can see is drawn
            // only when its picture is asked for: one is asked for, and thrown away.
            let hidden = ctx.input(|input| input.viewport().visible() == Some(false));
            if hidden && wait.is_zero() {
                ctx.request_screenshot(|_| {});
            }
        }
    }

    /// Cmd+0 shows every account, Cmd+1..9 pick an account, Ctrl+Tab cycles, Cmd+F searches,
    /// Escape leaves the chat.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        const NUMBERS: [Key; 10] = [
            Key::Num0,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        let mut go_to = None;
        let mut search = false;
        let mut cycle = 0_isize;
        ctx.input_mut(|input| {
            for (index, key) in NUMBERS.into_iter().enumerate() {
                if input.consume_key(Modifiers::COMMAND, key) {
                    go_to = Some(index);
                }
            }
            // Cmd+F looks inside the open chat; with Shift, or with no chat open, through the list.
            if input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::F) {
                search = true;
            } else if input.consume_key(Modifiers::COMMAND, Key::F) {
                if self.model.open_find() {
                    self.conversation.focus_find();
                } else {
                    search = true;
                }
            }
            if input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
                cycle = -1;
            } else if input.consume_key(Modifiers::CTRL, Key::Tab) {
                cycle = 1;
            }
        });
        // The places the list can be: every account, then each account.
        let places = self.model.tabs.len() + 1;
        if let Some(index) = go_to {
            self.model.set_scope(if index == 0 { Scope::All } else { Scope::Account(index - 1) });
        }
        if cycle != 0 && places > 2 {
            let here = match self.model.scope {
                Scope::All => 0,
                Scope::Account(index) => index + 1,
            };
            let next = (here as isize + cycle).rem_euclid(places as isize) as usize;
            self.model.set_scope(if next == 0 { Scope::All } else { Scope::Account(next - 1) });
        }
        if search {
            self.chats.focus_search = true;
        }
        // Escape leaves the open chat, unless it is being used to leave a text field or a window.
        let typing = ctx.egui_wants_keyboard_input();
        let covered = self.dialogs.is_open()
            || self.model.attach.sheet.is_some()
            || self.model.opened.viewer.is_some()
            || self.model.watching.is_some()
            || self.model.status_draft.is_some()
            || self.emoji.is_open()
            || self.forward.is_open()
            || self.conversation.album.is_some()
            || self.share.is_open()
            // An open menu is what the key closes.
            || egui::Popup::is_any_open(ctx)
            // The key first leaves what is being done in the conversation.
            || self.model.picked.is_some()
            || self.model.revoke_asked.is_some()
            || self.model.remove_asked.is_some()
            || self.model.reached.is_some()
            || self.model.service.alert.is_some()
            || self.model.service.open_asked.is_some()
            || self.model.replying.is_some()
            || self.model.editing.is_some();
        if !typing && !covered && ctx.input(|input| input.key_pressed(Key::Escape)) {
            self.model.close_chat();
        }
    }
}

/// Writes a picture of the window to `path`, as a PPM. A picture is painted for, even of a window
/// that cannot be seen.
fn shoot(ctx: &egui::Context, path: PathBuf) {
    ctx.request_screenshot(move |image| {
        let [width, height] = image.resolution();
        let mut file = format!("P6\n{width} {height}\n255\n").into_bytes();
        for pixel in image.pixels() {
            file.extend_from_slice(&[pixel.r(), pixel.g(), pixel.b()]);
        }
        let _ = std::fs::write(&path, file);
    });
    ctx.request_repaint();
}

/// What was copied, as pixels the media crate can work with: egui keeps colours with the opacity
/// already multiplied in, and a picture has them as they are.
fn picture_from_clipboard(image: &egui::ColorImage) -> Option<Arc<zapspace_media::image::RgbaImage>> {
    let [width, height] = image.resolution();
    let bytes: Vec<u8> = if image.pixels().iter().all(|pixel| pixel.a() == u8::MAX) {
        image.as_raw().to_vec()
    } else {
        image.pixels().iter().flat_map(|pixel| pixel.to_srgba_unmultiplied()).collect()
    };
    zapspace_media::image::RgbaImage::from_raw(u32::try_from(width).ok()?, u32::try_from(height).ok()?, bytes)
        .map(Arc::new)
}

impl eframe::App for ZapApp {
    /// What the engine said since the last time. This runs before every frame, and it goes on
    /// running, alone, while the window is covered or minimized and nothing is drawn: the
    /// accounts keep being followed and the title keeps its count, without a single frame.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::watch::enter("mensagens");
        for msg in self.inbox.try_iter() {
            self.model.apply(msg);
        }
        self.worker.submit(self.model.take_tasks());
        let (in_front, shown) = ctx.input(|input| (input.raw.focused, input.viewport().visible() != Some(false)));
        self.model.sync_focus(in_front && shown);
        crate::watch::enter("listas");
        // The lists are read from the disk when there is somebody to look at them.
        if shown && let Some(wait) = self.model.refresh() {
            ctx.request_repaint_after(wait);
        }
        crate::watch::enter("avisos");
        self.desk.show(&self.model.unread_counts());
        let alerts = self.model.take_alerts();
        if !alerts.is_empty() {
            // One sound for what arrived together: the number of the first message's.
            let chime = self.model.chime_of(alerts[0].target.0);
            self.model.chimes.ring(chime);
            self.desk.alert(&alerts);
        }
        // A call has its own sound, the ring: its banner comes alone.
        let calls = self.model.take_call_alerts();
        if !calls.is_empty() {
            self.desk.alert(&calls);
        }
        // A banner was clicked: the window comes to the front, on the chat it was about.
        self.desk.attach(ctx);
        self.updates.attach(ctx);
        self.leave_for_update(ctx);
        // A link of WhatsApp or Telegram from the browser: the window comes forward and opens it.
        // It waits for the accounts, which a link given at start arrives before.
        let ready = !self.model.tabs.is_empty() || ctx.input(|input| input.time) > 5.0;
        let links = if ready { crate::link::take() } else { Vec::new() };
        if !ready && crate::link::waiting() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if !links.is_empty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            for link in links {
                self.model.open_link(link);
            }
        }
        if let Some(target) = self.desk.take_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if let Some((account, chat)) = target {
                self.model.show_chat(account, &chat);
                self.conversation.stick_to_newest();
            }
        }
        let title = self.model.window_title();
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        self.script(ctx);
        crate::watch::rest();
    }

    /// The script's turn (`--play`): its pointer, keys and files go into the frame's input.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if let Some(play) = self.options.play.as_mut() {
            let elapsed = self.started.elapsed().as_secs_f64();
            self.asks.extend(play.feed(elapsed, raw_input));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        crate::watch::enter("desenho");
        let ctx = ui.ctx().clone();
        if let Some(play) = self.options.play.as_mut() {
            play.drawn();
        }
        // What passes by itself ("digitando…", a passing notice) is taken off the screen when its time comes.
        if let Some(wait) = self.model.service_wakes_in() {
            ctx.request_repaint_after(wait + std::time::Duration::from_millis(20));
        }

        self.model.faces.get_mut().begin_frame();

        // 1. What the user did since the last frame. What the engine said was read in `logic`.
        self.rest_caret(&ctx);
        self.open_from_options();
        self.shortcuts(&ctx);
        self.attachments_from_the_system(&ctx);

        // 2. The areas, from the left edge in: the rail, the list, the conversation.
        let palette = Palette::of_ui(ui);
        self.notice(ui, &palette);
        self.update_band(ui, &palette);
        self.calls(ui, &palette);
        let has_accounts = !self.model.tabs.is_empty();
        if has_accounts {
            let mut rail_action = None;
            egui::Panel::left("rail")
                .exact_size(rail::WIDTH)
                .resizable(false)
                .frame(egui::Frame::new().fill(palette.rail))
                .show(ui, |ui| rail_action = rail::show(ui, &mut self.model));
            match rail_action {
                Some(rail::Action::Add) => self.dialogs.add(self.model.tabs.len()),
                Some(rail::Action::Manage) => self.dialogs.manage(),
                Some(rail::Action::Edit(index)) => self.dialogs.edit(&self.model, index),
                Some(rail::Action::Settings(index)) => self.dialogs.settings(&mut self.model, index),
                Some(rail::Action::Calls(index)) => self.dialogs.calls(&mut self.model, index),
                Some(rail::Action::Remove(index)) => self.dialogs.remove(&self.model, index),
                Some(rail::Action::Broken(index)) => self.dialogs.broken(&self.model, index),
                Some(rail::Action::Quiet(index, quiet)) => self.model.set_quiet(index, quiet),
                Some(rail::Action::QuietAll(quiet)) => self.model.set_messages_silent(quiet),
                None => {}
            }

            let mut list_action = None;
            // Narrow, the list shows faces only: what is on screen names nobody.
            let list = if self.chats.narrow {
                egui::Panel::left("chats_narrow").exact_size(chats::NARROW_WIDTH).resizable(false)
            } else {
                egui::Panel::left("chats")
                    .default_size((ctx.content_rect().width() * 0.30).clamp(284.0, 344.0))
                    .size_range(284.0..=480.0)
                    .resizable(true)
            };
            list.frame(egui::Frame::new().fill(palette.panel).stroke(egui::Stroke::new(1.0, palette.line)))
                .show(ui, |ui| list_action = chats::show(ui, &mut self.model, &mut self.chats));
            match list_action {
                Some(chats::Action::Manage) => self.dialogs.manage(),
                Some(chats::Action::NewChat) => self.dialogs.new_chat(&self.model),
                Some(chats::Action::WriteStatus(account)) => self.model.write_status(account),
                // Both windows are about the chat on screen: it is opened first.
                Some(chats::Action::Details(tab, jid)) => {
                    self.model.open_chat(tab, &jid);
                    self.dialogs.contact(&mut self.model);
                }
                Some(chats::Action::DeleteChat(tab, jid)) => {
                    self.model.open_chat(tab, &jid);
                    self.dialogs.ask_delete_chat(&mut self.model);
                }
                Some(chats::Action::EndGroup(tab, jid)) => {
                    self.model.open_chat(tab, &jid);
                    self.dialogs.ask_end_group(&mut self.model);
                }
                Some(chats::Action::NewFolder(tab, jid)) => self.dialogs.new_folder(tab, jid),
                Some(chats::Action::RenameFolder(tab, id)) => self.dialogs.rename_folder(&self.model, tab, id),
                Some(chats::Action::DeleteFolder(tab, id)) => self.dialogs.ask_delete_folder(tab, id),
                Some(chats::Action::PostStatus(account)) => {
                    let target = Model::status_target(account);
                    // A script cannot use the system's window: in a demonstration the
                    // file to publish may be named beforehand, `ZAPSPACE_DEMO_POST=<file>`.
                    match std::env::var_os("ZAPSPACE_DEMO_POST").filter(|_| self.model.pretend_sound) {
                        Some(path) => self.model.attach_files(&target, vec![Source::File(PathBuf::from(path))]),
                        None => self.start_picker(target, false),
                    }
                }
                None => {}
            }
        }
        // What is open over the sheet of an album now, before this frame's Escape closes it.
        let over_album = self.dialogs.is_open()
            || self.model.opened.viewer.is_some()
            || self.emoji.is_open()
            || self.forward.is_open()
            || self.model.revoke_asked.is_some()
            || self.model.remove_asked.is_some()
            || self.model.reached.is_some()
            || egui::Popup::is_any_open(&ctx);
        let mut action = None;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(palette.canvas)).show(ui, |ui| {
            if !has_accounts {
                self.welcome(ui, &palette);
            } else if pairing::applies(&self.model) {
                pairing::show(ui, &self.model, &mut self.qr, &mut self.login, &self.control);
            } else {
                action = conversation::show(ui, &mut self.model, &mut self.conversation);
            }
        });
        match action {
            Some(conversation::Action::Attach) => {
                if let Some(target) = self.model.attach_target() {
                    self.start_picker(target, false);
                }
            }
            Some(conversation::Action::ShareContact) => self.share.open(self.model.cards_to_share()),
            Some(conversation::Action::Stickers) => self.model.toggle_stickers(),
            Some(conversation::Action::Contact) => self.dialogs.contact(&mut self.model),
            Some(conversation::Action::Call) => self.model.call_current(false),
            Some(conversation::Action::VideoCall) => self.model.call_current(true),
            None => {}
        }
        match stickers::show(&ctx, &mut self.model, &mut self.stickers, self.conversation.sticker_button) {
            stickers::Outcome::Send(id) => {
                self.model.send_sticker(id);
                self.conversation.stick_to_newest();
            }
            stickers::Outcome::Create => {
                if let Some(target) = self.model.attach_target() {
                    self.start_picker(target, true);
                }
            }
            stickers::Outcome::Stay => {}
        }

        self.dialogs.show(&ctx, &self.control, &mut self.model);
        extras::link_sheet(&ctx, &mut self.model, &palette);
        if self.dialogs.take_update_ask() {
            self.updates.look_now();
        }
        match attach::show(&ctx, &mut self.model, &mut self.sheet) {
            attach::Outcome::Send => {
                self.model.send_sheet(self.editor.fonts());
                self.conversation.stick_to_newest();
            }
            attach::Outcome::AddMore => {
                if let Some(target) = self.model.attach.sheet.as_ref().map(|sheet| sheet.target.clone()) {
                    self.start_picker(target, false);
                }
            }
            attach::Outcome::PickSound(item) => self.start_sound_picker(item),
            attach::Outcome::Stay => {}
        }
        editor::show(&ctx, &mut self.model, &mut self.editor);
        post::show(&ctx, &mut self.model, &mut self.post);
        album::show(&ctx, &mut self.model, &mut self.conversation, over_album);
        match self.conversation.asked.take() {
            Some(conversation::Asked::Emojis(message)) => self.emoji.open(message),
            Some(conversation::Asked::Forward(message)) => self.forward.open(message),
            None => {}
        }
        forward::show(&ctx, &mut self.model, &mut self.forward);
        share::show(&ctx, &mut self.model, &mut self.share);
        if let Some((message, emoji)) = emoji::show(&ctx, &mut self.emoji) {
            self.model.react(&message, Some(emoji));
        }
        // Under the picture viewer and the dialogs: a status may open either.
        if !self.dialogs.is_open() && self.model.opened.viewer.is_none() {
            status::show(&ctx, &mut self.model, &mut self.status);
        }
        match viewer::show(&ctx, &mut self.model, &mut self.viewer) {
            Some(viewer::Asked::Forward(message)) => self.forward.open(vec![*message]),
            Some(viewer::Asked::Emojis(message)) => self.emoji.open(message),
            Some(viewer::Asked::Reply) => self.conversation.focus_composer = true,
            None => {}
        }
        // A sound that plays moves its bars; a file on its way is waited for.
        if self.model.opened.tick() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.model.opened.take_mute() {
            self.model.notice = Some(crate::open::CANNOT_PLAY.to_owned());
        }
        // What was seen a single time leaves nothing behind once it is closed.
        self.model.sweep_once();
        if self.drop_hover {
            self.drop_overlay(&ctx);
        }
        for ask in self.model.take_save_asks() {
            self.start_save_window(ask);
        }
        if let Some(folder) = self.model.take_folder_ask() {
            self.start_folder_window(folder);
        }
        // Whatever the user did above may have asked the worker for something.
        self.worker.submit(self.model.take_tasks());
        for ask in self.model.take_link_asks() {
            self.worker.fetch_link(ask);
        }
        for order in self.model.take_speech_orders() {
            self.worker.bring_speech(order);
        }
        crate::watch::rest();
    }
}

impl ZapApp {
    /// Opens the system's window for choosing files, which sends them to the chat of `target`.
    fn start_picker(&mut self, target: Target, stickers: bool) {
        if !self.model.attach.begin_pick() {
            return;
        }
        let control = self.control.clone();
        let spawned = std::thread::Builder::new().name("zapspace-picker".into()).spawn(move || {
            let paths = picker::choose_files().unwrap_or_else(|text| {
                control.post(Msg::Notice(text));
                Vec::new()
            });
            control.post(Msg::Picked { target, paths, stickers });
        });
        if spawned.is_err() {
            self.model.attach.picking = false;
            self.model.notice = Some("Não consegui abrir a janela para escolher arquivos.".to_owned());
        }
    }

    /// Opens the system's window for saving a file, and copies the file of `ask` to where
    /// the user says in it. The window is another process and takes as long as the user
    /// does: a thread of its own waits for it, and this one goes on drawing.
    fn start_save_window(&mut self, ask: crate::open::SaveAsk) {
        // A script is at the controls: there is nobody to answer a window of the system.
        if self.model.opened.quiet {
            self.model.apply(Msg::SavedAs(Ok(None)));
            return;
        }
        let control = self.control.clone();
        let spawned = std::thread::Builder::new().name("zapspace-save".into()).spawn(move || {
            control.post(Msg::SavedAs(crate::open::save_where_asked(&ask, picker::choose_save)));
        });
        if spawned.is_err() {
            self.model.apply(Msg::SavedAs(Err("Não consegui abrir a janela para escolher onde salvar.".to_owned())));
        }
    }

    /// Opens the system's window for choosing the folder several files are saved in,
    /// starting from `folder`, on a thread of its own like the one for saving a file.
    fn start_folder_window(&mut self, folder: Option<PathBuf>) {
        // A script is at the controls: there is nobody to answer a window of the system.
        if self.model.opened.quiet {
            self.model.apply(Msg::FolderChosen(Ok(None)));
            return;
        }
        let control = self.control.clone();
        let spawned = std::thread::Builder::new().name("zapspace-save".into()).spawn(move || {
            // The last one used may be gone by now.
            let folder = folder.filter(|folder| folder.is_dir());
            control.post(Msg::FolderChosen(picker::choose_folder(folder.as_deref())));
        });
        if spawned.is_err() {
            self.model
                .apply(Msg::FolderChosen(Err("Não consegui abrir a janela para escolher onde salvar.".to_owned())));
        }
    }

    /// Opens the system's window for choosing the audio that the sticker made of `item` plays.
    fn start_sound_picker(&mut self, item: u64) {
        if !self.model.attach.begin_pick() {
            return;
        }
        let control = self.control.clone();
        let spawned = std::thread::Builder::new().name("zapspace-picker".into()).spawn(move || {
            let path = picker::choose_sound().unwrap_or_else(|text| {
                control.post(Msg::Notice(text));
                None
            });
            control.post(Msg::PickedSound { item, path });
        });
        if spawned.is_err() {
            self.model.attach.picking = false;
            self.model.notice = Some("Não consegui abrir a janela para escolher arquivos.".to_owned());
        }
    }

    /// Files dropped on the window and pictures pasted from the clipboard go to the chat on screen,
    /// or join the sheet if one is open.
    fn attachments_from_the_system(&mut self, ctx: &egui::Context) {
        let (dropped, hovering, pasted) = ctx.input(|input| {
            let dropped: Vec<PathBuf> = input.raw.dropped_files.iter().map(|file| file.path().to_path_buf()).collect();
            let pasted: Vec<Arc<egui::ColorImage>> = input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::PasteImage(image) => Some(image.clone()),
                    _ => None,
                })
                .collect();
            (dropped, !input.raw.hovered_files.is_empty(), pasted)
        });
        let editing = self.model.attach.sheet.as_ref().is_some_and(|sheet| sheet.editing.is_some());
        let target = match &self.model.attach.sheet {
            Some(sheet) => Some(sheet.target.clone()),
            None => self.model.attach_target(),
        };
        self.drop_hover = hovering && target.is_some() && !editing;
        if editing || (dropped.is_empty() && pasted.is_empty()) {
            return;
        }
        let Some(target) = target else {
            self.model.notice = Some("Abra uma conversa para escolher a quem enviar.".to_owned());
            return;
        };
        let mut sources: Vec<Source> = dropped.into_iter().map(Source::File).collect();
        sources.extend(pasted.iter().filter_map(|image| picture_from_clipboard(image)).map(Source::Pasted));
        self.model.attach_files(&target, sources);
    }

    /// A veil over the window while files are dragged over it, and where they will go.
    fn drop_overlay(&self, ctx: &egui::Context) {
        let target = match &self.model.attach.sheet {
            Some(sheet) => Some(sheet.target.clone()),
            None => self.model.attach_target(),
        };
        let Some((title, who)) = target.as_ref().and_then(|target| self.model.describe(target)) else {
            return;
        };
        let palette = Palette::of(ctx.global_style().visuals.dark_mode);
        let accent = account_color(who.color);
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop-overlay")));
        let screen = ctx.content_rect();
        painter.rect_filled(screen, 0.0, egui::Color32::from_black_alpha(if palette.dark { 150 } else { 90 }));
        let card = egui::Rect::from_center_size(screen.center(), vec2(420.0, 170.0));
        painter.rect_filled(card, 22.0, palette.panel);
        painter.rect_stroke(card.shrink(8.0), 16.0, egui::Stroke::new(2.0, accent), egui::StrokeKind::Inside);
        let top = card.center().y;
        painter.text(
            pos2(card.center().x, top - 30.0),
            Align2::CENTER_CENTER,
            "Solte para enviar",
            fonts::bold(21.0),
            palette.text,
        );
        paint::centered_line(
            &painter,
            pos2(card.center().x, top + 4.0),
            &format!("para {title}"),
            fonts::medium(14.5),
            palette.weak,
            card.width() - 80.0,
        );
        painter.text(
            pos2(card.center().x, top + 34.0),
            Align2::CENTER_CENTER,
            format!("pelo número {}", who.label),
            fonts::regular(13.0),
            palette.weak,
        );
    }

    /// A band for each call that is ringing: who, on which account, and the ways out.
    fn calls(&mut self, ui: &mut Ui, palette: &Palette) {
        if let Some(again) = self.model.expire_calls() {
            ui.ctx().request_repaint_after(again);
        }
        self.talk(ui, palette);
        self.sound_band(ui, palette);
        self.group_call_asked(ui, palette);
        let mut refuse = None;
        let mut dismiss = None;
        let mut answer = None;
        let mut hush = None;
        let sounding = self.model.ring_wanted();
        for ringing in &self.model.ringing {
            let account = self.model.tabs.iter().find(|tab| tab.handle.id() == ringing.account);
            let tint = account.map_or(palette.accent, |tab| account_color(tab.profile.color));
            let label = account.map_or("", |tab| tab.profile.label.as_str());
            let kind = crate::state::call_kind(ringing.video, ringing.group);
            let rings = sounding && !ringing.hushed;
            egui::Panel::top(egui::Id::unique(("call", &ringing.id)))
                .exact_size(RING_BAND)
                .frame(
                    egui::Frame::new()
                        .fill(mix(palette.raised, tint, 0.16))
                        .inner_margin(egui::Margin::symmetric(16, 0)),
                )
                .show(ui, |ui| {
                    let room = ui.max_rect();
                    // The colour of the number, down the edge: whose call it is, at a glance.
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(pos2(room.left() - 16.0, room.top()), vec2(4.0, room.height())),
                        0.0,
                        tint,
                    );
                    // The phone, in a circle whose ripples spread for as long as it rings.
                    let center = pos2(room.left() + 22.0, room.center().y);
                    let beat = crate::theme::beat(ui.ctx(), 1.4);
                    for wave in [beat, (beat + 0.5).fract()] {
                        let fade = (1.0 - wave) * 0.5;
                        ui.painter().circle_stroke(
                            center,
                            20.0 + 10.0 * wave,
                            egui::Stroke::new(2.0, tint.gamma_multiply(fade)),
                        );
                    }
                    ui.painter().circle_filled(center, 20.0, tint);
                    let icon = if ringing.video { Icon::Camera } else { Icon::Phone };
                    icons::draw(ui.painter(), center, 20.0, icon, on_color(tint));
                    let text_left = center.x + 34.0;
                    ui.painter().text(
                        pos2(text_left, room.center().y - 10.0),
                        Align2::LEFT_CENTER,
                        format!("{kind} de {}", ringing.name),
                        fonts::semibold(15.0),
                        palette.text,
                    );
                    let state = if rings { "tocando" } else { "sem toque" };
                    ui.painter().text(
                        pos2(text_left, room.center().y + 11.0),
                        Align2::LEFT_CENTER,
                        format!("na conta {label} · {state}"),
                        fonts::regular(12.5),
                        palette.weak,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (text, hint, icon) = if ringing.video {
                            (
                                "Atender com vídeo",
                                "Atende aqui, pela câmera e pelo microfone deste computador",
                                Icon::Camera,
                            )
                        } else {
                            ("Atender", "Atende aqui, pelo microfone deste computador", Icon::Phone)
                        };
                        if band_button(ui, palette, Some(icon), text, Some(palette.accent), hint) {
                            answer = Some((ringing.id.clone(), ringing.video));
                        }
                        if ringing.video
                            && band_button(
                                ui,
                                palette,
                                Some(Icon::Phone),
                                "Sem vídeo",
                                Some(palette.accent),
                                "Atende aqui só com voz, pelo microfone deste computador",
                            )
                        {
                            answer = Some((ringing.id.clone(), false));
                        }
                        if band_button(
                            ui,
                            palette,
                            Some(Icon::Close),
                            "Recusar",
                            Some(palette.alert),
                            "Recusa a ligação em todos os aparelhos",
                        ) {
                            refuse = Some(ringing.id.clone());
                        }
                        if rings
                            && band_button(
                                ui,
                                palette,
                                Some(Icon::Muted),
                                "Silenciar",
                                None,
                                "Para o toque neste computador; a ligação continua aqui para atender ou recusar",
                            )
                        {
                            hush = Some(ringing.id.clone());
                        }
                        if band_button(
                            ui,
                            palette,
                            None,
                            "Dispensar",
                            None,
                            "Tira o aviso; a ligação continua tocando no celular",
                        ) {
                            dismiss = Some(ringing.id.clone());
                        }
                    });
                });
        }
        if let Some(id) = hush {
            self.model.hush_call(&id);
        }
        if let Some(id) = refuse {
            self.model.reject_call(&id);
        }
        if let Some(id) = dismiss {
            self.model.dismiss_call(&id);
        }
        if let Some((id, video)) = answer {
            self.model.answer_call(&id, video);
        }
        self.model.tend_ring(self.model.chimes.quiet);
        // Until the call is answered or gone, the Dock icon (the taskbar button) keeps asking
        // to be looked at: the band is only seen by whoever looks at the window.
        let asking = !self.model.ringing.is_empty() && !self.model.chimes.quiet;
        if asking != self.asking_attention {
            self.asking_attention = asking;
            let kind = if asking { egui::UserAttentionType::Critical } else { egui::UserAttentionType::Reset };
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(kind));
        }
    }

    /// The band of the sound that plays on after its chat left the screen: whose it is, how
    /// far it is, the way back to its chat and the way to stop it.
    fn sound_band(&mut self, ui: &mut Ui, palette: &Palette) {
        let Some(sound) = self.model.sound_elsewhere() else {
            return;
        };
        let account = self.model.tabs.iter().find(|tab| tab.handle.id() == sound.account);
        let tint = account.map_or(palette.accent, |tab| account_color(tab.profile.color));
        let (mut stop, mut back, mut faster) = (false, false, false);
        let speed = self.model.opened.speed();
        egui::Panel::top("sound-elsewhere")
            .exact_size(38.0)
            .frame(egui::Frame::new().fill(palette.raised).inner_margin(egui::Margin::symmetric(16, 4)))
            .show(ui, |ui| {
                // How far it is, along the foot of the band.
                let band = ui.max_rect().expand2(egui::vec2(16.0, 4.0));
                let mut gone = egui::Rect::from_min_max(egui::pos2(band.left(), band.bottom() - 2.0), band.max);
                ui.painter().rect_filled(gone, 0.0, palette.line);
                gone.set_width(band.width() * sound.done.clamp(0.0, 1.0));
                ui.painter().rect_filled(gone, 0.0, tint);
                ui.horizontal_centered(|ui| {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 5.0, tint);
                    ui.label(
                        egui::RichText::new(format!("Tocando áudio de {}", sound.name))
                            .font(fonts::semibold(13.0))
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        stop = ui.button("Parar").on_hover_text("Para o áudio").clicked();
                        faster = ui
                            .button(speed.label())
                            .on_hover_text("Velocidade do áudio: um clique passa para a seguinte")
                            .clicked();
                        back = ui
                            .button("Ir para a conversa")
                            .on_hover_text("Abre a conversa em que este áudio está")
                            .clicked();
                    });
                });
            });
        if back {
            self.model.show_chat(sound.account, &sound.chat);
        }
        if faster {
            self.model.opened.next_speed();
        }
        if stop {
            self.model.opened.stop_sound();
        }
    }

    /// The band of the call answered or placed here: who, how far it got, and the ways out.
    fn talk(&mut self, ui: &mut Ui, palette: &Palette) {
        if let Some(again) = self.model.tend_talk() {
            ui.ctx().request_repaint_after(again);
        }
        let Some(talk) = &self.model.talk else {
            return;
        };
        let account = self.model.tabs.iter().find(|tab| tab.handle.id() == talk.account);
        let tint = account.map_or(palette.accent, |tab| account_color(tab.profile.color));
        let label = account.map_or("", |tab| tab.profile.label.as_str());
        let stage = match talk.stage {
            crate::state::TalkStage::Connecting => "Conectando…".to_owned(),
            crate::state::TalkStage::Calling => "Chamando…".to_owned(),
            crate::state::TalkStage::Live(since) => {
                crate::format::duration_text(u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX))
            }
        };
        let muted = talk.muted;
        let camera = talk.sight.as_ref().map(crate::sight::Sight::camera_on);
        let live = matches!(talk.stage, crate::state::TalkStage::Live(_));
        let name = talk.name.clone();
        let group = talk.group;
        let people = talk.people.clone();
        let there = people.iter().filter(|person| person.there).count();
        let (mut hang_up, mut mute, mut switch_camera) = (false, false, false);
        egui::Panel::top("talk")
            .exact_size(46.0)
            .frame(egui::Frame::new().fill(palette.raised).inner_margin(egui::Margin::symmetric(16, 6)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 5.0, tint);
                    ui.label(
                        egui::RichText::new(if group {
                            format!("Ligação em grupo: {}", talk.name)
                        } else {
                            format!("Em ligação com {}", talk.name)
                        })
                        .font(fonts::semibold(13.5))
                        .color(palette.text),
                    );
                    ui.label(egui::RichText::new(stage).font(fonts::medium(13.0)).color(palette.text));
                    let mut note = format!("na conta {label}.");
                    if group && !people.is_empty() {
                        note.push_str(&match there {
                            0 => " Ninguém entrou ainda.".to_owned(),
                            1 => " 1 pessoa na ligação.".to_owned(),
                            many => format!(" {many} pessoas na ligação."),
                        });
                    }
                    if muted {
                        note.push_str(" Microfone fechado.");
                    }
                    let noted = ui.label(egui::RichText::new(note).font(fonts::regular(12.5)).color(palette.weak));
                    if group && !people.is_empty() {
                        noted.on_hover_ui(|ui| {
                            for person in &people {
                                let state = if person.there { "na ligação" } else { "chamando…" };
                                ui.label(
                                    egui::RichText::new(format!("{} · {state}", person.name))
                                        .font(fonts::regular(12.5))
                                        .color(if person.there { palette.text } else { palette.weak }),
                                );
                            }
                        });
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let end = egui::Button::new(
                            egui::RichText::new("Desligar").font(fonts::semibold(13.0)).color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(214, 69, 65));
                        hang_up = ui.add(end).on_hover_text("Encerra a ligação").clicked();
                        let (text, hint) = if muted {
                            ("Abrir microfone", "Voltam a ouvir você na ligação")
                        } else {
                            ("Fechar microfone", "Deixam de ouvir você na ligação")
                        };
                        mute = ui.button(text).on_hover_text(hint).clicked();
                        if let Some(on) = camera {
                            let (text, hint) = if on {
                                ("Fechar câmera", "Deixam de ver você na ligação; a câmera é desligada")
                            } else {
                                ("Abrir câmera", "Voltam a ver você na ligação")
                            };
                            switch_camera = ui.button(text).on_hover_text(hint).clicked();
                        }
                    });
                });
            });
        // The pictures of a call that has them: the other side, big, and the user in a corner.
        if let Some(sight) = self.model.talk.as_mut().and_then(|talk| talk.sight.as_mut()) {
            let (theirs, mine) = sight.tick(ui.ctx());
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
            let tall = (ui.ctx().content_rect().height() * 0.46).clamp(180.0, 420.0);
            egui::Panel::top("talk-pictures")
                .exact_size(tall)
                .frame(egui::Frame::new().fill(egui::Color32::from_rgb(8, 10, 12)))
                .show(ui, |ui| {
                    let room = ui.available_rect_before_wrap();
                    ui.allocate_rect(room, egui::Sense::hover());
                    let painter = ui.painter();
                    let tiles: Vec<_> = if live { theirs } else { Vec::new() };
                    match tiles.as_slice() {
                        [(_, shown)] if !group => {
                            paint::turned(painter, room.shrink(6.0), shown.texture, shown.size, shown.turns);
                        }
                        [_, ..] => {
                            // Side by side, in as many rows as keep the pictures widest.
                            let columns = match tiles.len() {
                                1 => 1,
                                2..=4 => 2,
                                5..=6 => 3,
                                _ => 4,
                            };
                            let rows = tiles.len().div_ceil(columns);
                            // The user's own picture keeps its corner to itself.
                            let mut inner = room.shrink(6.0);
                            inner.max.x -= 172.0;
                            let cell = egui::vec2(inner.width() / columns as f32, inner.height() / rows as f32);
                            for (index, (who, shown)) in tiles.iter().enumerate() {
                                let (column, row) = (index % columns, index / columns);
                                // A last row that is not full stays in the middle.
                                let in_row = if row + 1 == rows { tiles.len() - row * columns } else { columns };
                                let left = inner.left() + (inner.width() - cell.x * in_row as f32) / 2.0;
                                let tile = egui::Rect::from_min_size(
                                    egui::pos2(left + cell.x * column as f32, inner.top() + cell.y * row as f32),
                                    cell,
                                )
                                .shrink(3.0);
                                painter.rect_filled(tile, 8.0, egui::Color32::from_gray(20));
                                paint::turned(painter, tile, shown.texture, shown.size, shown.turns);
                                let named = who
                                    .as_ref()
                                    .and_then(|who| people.iter().find(|person| person.wire == *who))
                                    .map(|person| person.name.as_str());
                                if let Some(named) = named {
                                    let galley = painter.layout_no_wrap(
                                        named.to_owned(),
                                        fonts::medium(12.0),
                                        egui::Color32::WHITE,
                                    );
                                    let at = tile.left_bottom() + egui::vec2(8.0, -8.0 - galley.size().y);
                                    let plate =
                                        egui::Rect::from_min_size(at, galley.size()).expand2(egui::vec2(6.0, 3.0));
                                    painter.rect_filled(plate, 6.0, egui::Color32::from_black_alpha(150));
                                    painter.galley(at, galley, egui::Color32::WHITE);
                                }
                            }
                        }
                        [] => {
                            let text = match (live, group) {
                                (true, true) => "Ninguém com a câmera aberta ainda.".to_owned(),
                                (true, false) => format!("Aguardando o vídeo de {name}…"),
                                (false, true) => format!("Chamando o grupo {name} com vídeo…"),
                                (false, false) => format!("Chamando {name} com vídeo…"),
                            };
                            painter.text(
                                room.center(),
                                egui::Align2::CENTER_CENTER,
                                text,
                                fonts::regular(14.0),
                                egui::Color32::from_gray(170),
                            );
                        }
                    }
                    let corner = egui::vec2(160.0, 120.0);
                    let small =
                        egui::Rect::from_min_size(room.right_bottom() - corner - egui::vec2(12.0, 12.0), corner);
                    match mine {
                        Some(shown) => {
                            let uv = paint::cover_uv(shown.size, small.size());
                            paint::picture(painter, small, 10.0, shown.texture, uv, egui::Color32::WHITE);
                        }
                        None => {
                            painter.rect_filled(small, 10.0, egui::Color32::from_gray(28));
                            let text = if camera == Some(false) { "Câmera fechada" } else { "Abrindo a câmera…" };
                            painter.text(
                                small.center(),
                                egui::Align2::CENTER_CENTER,
                                text,
                                fonts::regular(12.0),
                                egui::Color32::from_gray(150),
                            );
                        }
                    }
                    painter.rect_stroke(
                        small,
                        10.0,
                        egui::Stroke::new(1.0, egui::Color32::from_white_alpha(40)),
                        egui::StrokeKind::Inside,
                    );
                });
        }
        if switch_camera {
            self.model.toggle_talk_camera();
        }
        if mute {
            self.model.toggle_talk_mute();
        }
        if hang_up {
            self.model.hang_up();
        }
    }

    /// The question before a whole group is rung.
    fn group_call_asked(&mut self, ui: &mut Ui, palette: &Palette) {
        let Some(asked) = self.model.group_call_asked.clone() else {
            return;
        };
        let (mut place, mut leave) = (false, false);
        egui::Panel::top("group-call-asked")
            .exact_size(46.0)
            .frame(egui::Frame::new().fill(palette.raised).inner_margin(egui::Margin::symmetric(16, 6)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    let kind = if asked.video { "com vídeo" } else { "de voz" };
                    ui.label(
                        egui::RichText::new(format!("Ligar {kind} para o grupo {}?", asked.name))
                            .font(fonts::semibold(13.5))
                            .color(palette.text),
                    );
                    ui.label(
                        egui::RichText::new("Vai tocar para todos do grupo.")
                            .font(fonts::regular(12.5))
                            .color(palette.weak),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        leave = ui.button("Cancelar").clicked();
                        let button = egui::Button::new(
                            egui::RichText::new("Ligar para o grupo")
                                .font(fonts::semibold(13.0))
                                .color(egui::Color32::WHITE),
                        )
                        .fill(palette.accent);
                        place = ui.add(button).clicked();
                    });
                });
            });
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            leave = true;
        }
        if place {
            self.model.confirm_group_call();
        } else if leave {
            self.model.group_call_asked = None;
        }
    }

    /// A one-line message that stays until the user dismisses it.
    fn notice(&mut self, ui: &mut Ui, palette: &Palette) {
        let Some(text) = self.model.notice.clone() else {
            return;
        };
        egui::Panel::top("notice")
            .exact_size(36.0)
            .frame(egui::Frame::new().fill(palette.warning).inner_margin(egui::Margin::symmetric(16, 5)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(egui::RichText::new(text).font(fonts::regular(12.5)).color(palette.warning_text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Dispensar").clicked() {
                            self.model.notice = None;
                        }
                    });
                });
            });
    }

    /// The first run: no account yet.
    fn welcome(&mut self, ui: &mut Ui, palette: &Palette) {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, Sense::hover());
        let painter = ui.painter();
        let center = rect.center();
        let colors: Vec<_> = ACCOUNT_COLORS.iter().take(4).copied().map(account_color).collect();
        let mark = egui::Rect::from_center_size(pos2(center.x, center.y - 120.0), vec2(96.0, 96.0));
        paint::mosaic(painter, mark, 30.0, palette.raised, mix(palette.raised, palette.text, 0.10), &colors);
        painter.text(
            pos2(center.x, center.y - 44.0),
            Align2::CENTER_CENTER,
            "ZapSpace",
            fonts::bold(32.0),
            palette.text,
        );
        painter.text(
            pos2(center.x, center.y - 6.0),
            Align2::CENTER_CENTER,
            "Seus números de WhatsApp e suas contas do Telegram em uma só janela.",
            fonts::regular(15.0),
            palette.weak,
        );
        painter.text(
            pos2(center.x, center.y + 16.0),
            Align2::CENTER_CENTER,
            "Veja as conversas de todas as contas juntas, ou de uma por vez.",
            fonts::regular(15.0),
            palette.weak,
        );
        let accent = account_color(ACCOUNT_COLORS[0]);
        let button = egui::Rect::from_center_size(pos2(center.x, center.y + 74.0), vec2(250.0, 44.0));
        let widget = egui::Button::new(
            egui::RichText::new("Adicionar a primeira conta").font(fonts::semibold(14.5)).color(on_color(accent)),
        )
        .fill(accent)
        .corner_radius(22)
        .min_size(button.size());
        // `put` centres the label inside the rectangle given.
        if ui.put(button, widget).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.dialogs.add(0);
        }
        ui.painter().text(
            pos2(center.x, center.y + 126.0),
            Align2::CENTER_CENTER,
            "Aplicativo independente: não é o WhatsApp nem o Telegram oficial. Use com cuidado e comece pelo seu número pessoal.",
            fonts::regular(12.0),
            palette.weak,
        );
    }
}

/// How tall the band of a call that rings is: taller than the others, to be seen.
const RING_BAND: f32 = 64.0;

/// A button of the band of a call: a pill with an icon and its words, filled with `fill` or
/// plain. Whether it was clicked.
fn band_button(
    ui: &mut Ui,
    palette: &Palette,
    icon: Option<Icon>,
    text: &str,
    fill: Option<egui::Color32>,
    hint: &str,
) -> bool {
    let ink = fill.map_or(palette.text, on_color);
    let font = if fill.is_some() { fonts::semibold(13.0) } else { fonts::medium(13.0) };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, ink);
    let lead = if icon.is_some() { 22.0 } else { 0.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 32.0 + lead, 36.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    let hovered = response.hovered();
    let painter = ui.painter();
    match fill {
        Some(fill) => {
            painter.rect_filled(rect, 18.0, if hovered { mix(fill, palette.text, 0.12) } else { fill });
        }
        None => {
            painter.rect_filled(rect, 18.0, if hovered { palette.hover } else { palette.raised });
            painter.rect_stroke(rect, 18.0, egui::Stroke::new(1.0, palette.line), egui::StrokeKind::Inside);
        }
    }
    if let Some(icon) = icon {
        icons::draw(painter, pos2(rect.left() + 16.0 + 7.0, rect.center().y), 15.0, icon, ink);
    }
    painter.galley(pos2(rect.left() + 16.0 + lead, rect.center().y - galley.size().y / 2.0), galley, ink);
    response.on_hover_text(hint).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}
