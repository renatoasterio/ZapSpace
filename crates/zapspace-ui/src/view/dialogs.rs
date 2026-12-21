//! The windows over the main one: add an account, edit one, remove one, and
//! the window that lists them all.

use eframe::egui::{self, Color32, Context, Key, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use zapspace_model::{Channel, Cursor, LinkState, MediaPart, Message, MessageKind, Rgb, Secret, StoredMessage};
use zapspace_store::MediaShelf;
use zapspace_wa::{GroupChange, PrivacyKind, PrivacyRule, SettingChange};
use zeroize::Zeroizing;

use super::icons::{self, Icon};
use super::media::Thumbs;
use super::paint;
use super::rail;
use crate::chime::Chime;
use crate::engine::{ACCOUNT_COLORS, Control};
use crate::fonts;
use crate::format;
use crate::open::{Busy, Want};
use crate::state::{AccountTab, CatalogState, ContactCard, GroupPerson, GroupSheet, Model, Scope, SettingsState};
use crate::theme::{Palette, account_color, mix, on_color};

/// Width of the contents of the small windows, in points.
const WIDTH: f32 = 400.0;
/// And of the one that says who a chat is with.
const CONTACT: f32 = 460.0;
/// An hour, in milliseconds.
const HOUR: i64 = 60 * 60 * 1000;
/// And of the one that lists the accounts.
const WIDE: f32 = 520.0;

/// The windows the command line can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Add,
    Edit,
    Remove,
    Manage,
    Settings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Open {
    #[default]
    Nothing,
    Add,
    /// The account at this position in the model's tabs.
    Edit(usize),
    Remove(usize),
    /// The account at this position among the ones that did not open: why, and the way out.
    Broken(usize),
    Manage,
    /// Start a conversation with a number, from the account at this position.
    NewChat(usize),
    /// Who the chat on screen is with.
    Contact,
    /// What the account at this position is set to on WhatsApp.
    Settings(usize),
    /// What the account at this position sells: the catalog of a company.
    Catalog(usize),
    /// The history of calls of the account at this position, received and placed.
    Calls(usize),
    /// A new name for a folder, or the question before one is deleted: what [`Dialogs::folder`] says.
    Folder,
    /// The model the recognizer reads: the question before it is brought, and how far it
    /// is (see [`crate::speech`]).
    Speech,
}

/// What is being done to a folder of the account at a position in the model's tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FolderJob {
    /// A new folder, with this chat in it.
    New(usize, zapspace_model::Jid),
    Rename(usize, String),
    Delete(usize, String),
}

/// What the window that says who a chat is with is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    /// Who it is, and what can be done.
    #[default]
    Card,
    /// The attachments of one kind the chat holds.
    Shelf(MediaShelf),
    /// The question before the chat is deleted.
    Delete,
    /// The question before the group is left, closed and deleted.
    EndGroup,
    /// Another name for the group.
    GroupName,
    /// What the group says about itself, to be written.
    GroupAbout,
    /// Who to put in the group.
    GroupAdd,
    /// The question before somebody is taken out of the group.
    GroupRemove,
}

/// The longest name of a group, and the longest text it says about itself, in characters.
const GROUP_NAME_MAX: usize = 100;
const GROUP_ABOUT_MAX: usize = 2048;

/// The attachments read so far for the page that lists them.
#[derive(Default)]
struct Shelf {
    items: Vec<StoredMessage>,
    /// Where the next, older page starts; `None` once the first was read and there is no more.
    older: Option<Cursor>,
    read: bool,
    thumbs: Thumbs,
}

/// How many attachments are read at a time.
const SHELF_PAGE: usize = 60;
/// Pictures across the page that lists them.
const ACROSS: usize = 4;

pub struct Dialogs {
    open: Open,
    page: Page,
    shelf: Shelf,
    /// What the window that says who a chat is with shows.
    card: Option<ContactCard>,
    /// The choices of how long to mute are on show.
    muting: bool,
    /// The number was copied since the window opened.
    copied: bool,
    /// The name of the group, or what it says about itself, being written; and what is
    /// typed to find who to put in it.
    group_text: String,
    /// Who is about to be taken out of the group: the address and the name.
    removing: Option<(zapspace_model::Jid, String)>,
    /// The pictures of the catalog on screen, by product; `None` for one that cannot be shown.
    catalog_faces: std::collections::HashMap<String, Option<egui::TextureHandle>>,
    /// The field of a page about the group takes the cursor the first time it is drawn.
    focus_group: bool,
    label: String,
    phone: String,
    color: Rgb,
    /// The sound of arriving messages being chosen for the account edited.
    chime: Chime,
    /// Whether the sounds that arrive for the account added or edited are written down by
    /// themselves.
    transcribe: bool,
    /// Whether the messages that arrive for the account edited are told of.
    notify: bool,
    /// Also take this device off the phone's linked devices when removing.
    unlink: bool,
    /// The user ticked that an account that did not open is to be removed all the same.
    sure: bool,
    /// The name field takes the cursor the first time the window is drawn.
    focus_name: bool,
    /// The name and the line about itself being written in the account's settings.
    own_name: String,
    own_about: String,
    /// What those two were filled from: when the server tells something else, they follow.
    own_filled: Option<(Option<String>, Option<String>)>,
    /// The user asked for a newer version to be looked for.
    update_asked: bool,
    /// What kind of account is being added.
    channel: Channel,
    /// The two values of a Telegram application being typed. The second is wiped when the
    /// window is done with it.
    app_id: String,
    app_hash: Zeroizing<String>,
    /// The new Telegram account uses the values another one was given.
    app_shared: bool,
    /// The program carries the values of an application: none are asked for.
    pub app_built_in: bool,
    /// The folder the window is about, and the name being typed for it.
    folder: Option<FolderJob>,
    folder_name: String,
    /// The wheel of every colour, open under the swatches of the account window.
    wheel: super::color_wheel::Picker,
}

/// What the user chose in a window this frame.
enum Outcome {
    Stay,
    Close,
    /// Call again whoever a call of the history was with, from the account at this
    /// position: with pictures, when that one had them.
    CallBack(usize, zapspace_model::Jid, bool),
    Add,
    /// Add a Telegram account, with the values of the application typed, or with the ones
    /// another account was given.
    AddTelegram,
    Save(usize),
    Remove(usize),
    /// Remove the account at this position among the ones that did not open.
    RemoveBroken(usize),
    Open(Open),
    /// Start a conversation with this number, from the account at this position.
    Start(usize, String),
    /// Pin the chat on screen, or let it go.
    Pin(bool),
    Mute(Quiet),
    /// Show another page of the window that says who a chat is with.
    Page(Page),
    /// Open an attachment of the chat on screen.
    Media(Box<Message>, MediaPart, Want),
    /// Delete the chat on screen from this computer.
    DeleteChat,
    /// Leave the group on screen, close it when the account may, and delete it.
    EndGroup,
    /// Change the group on screen: its name, what it says about itself, who is in it.
    Group(GroupChange),
    /// Show another chat of the account whose chat is on screen.
    OpenChat(usize, zapspace_model::Jid),
    /// Ask before this person is taken out of the group on screen.
    AskRemove(zapspace_model::Jid, String),
    /// Change a setting of the account at this position, on WhatsApp.
    Setting(usize, SettingChange),
    /// Ask again what the account at this position is set to.
    AskSettings(usize),
    /// Read again what the account at this position sells.
    AskCatalog(usize),
    /// Ask before this address is opened in the browser.
    OpenLink(String),
    /// Play a sound, to hear it while choosing.
    Hear(Chime),
    /// Change a folder of the account at this position.
    Folder(usize, zapspace_core::FolderChange),
    /// Let calls ring when they arrive, or make them arrive silently.
    SilentCalls(bool),
    /// Tell of the messages that arrive (a banner, a sound), or of none, whatever the number.
    SilentMessages(bool),
    /// Bring the model the recognizer reads.
    BringSpeech,
    /// Give its bringing up.
    CancelSpeech,
}

/// For how long a chat is to keep quiet.
#[derive(Clone, Copy)]
enum Quiet {
    /// So many milliseconds from now.
    For(i64),
    Always,
    /// Not any more.
    Ring,
}

impl Default for Dialogs {
    fn default() -> Self {
        Self {
            open: Open::Nothing,
            page: Page::Card,
            shelf: Shelf::default(),
            card: None,
            muting: false,
            copied: false,
            group_text: String::new(),
            removing: None,
            catalog_faces: std::collections::HashMap::new(),
            focus_group: false,
            label: String::new(),
            phone: String::new(),
            color: ACCOUNT_COLORS[0],
            chime: Chime::default(),
            transcribe: false,
            notify: true,
            unlink: false,
            sure: false,
            focus_name: false,
            own_name: String::new(),
            own_about: String::new(),
            own_filled: None,
            update_asked: false,
            channel: Channel::WhatsApp,
            app_id: String::new(),
            app_hash: Zeroizing::new(String::new()),
            app_shared: true,
            app_built_in: false,
            folder: None,
            folder_name: String::new(),
            wheel: super::color_wheel::Picker::default(),
        }
    }
}

impl Dialogs {
    pub fn is_open(&self) -> bool {
        self.open != Open::Nothing
    }

    /// Opens the window the command line asked for, on the account on screen (or the first).
    pub fn open_kind(&mut self, kind: Kind, model: &mut Model) {
        let tab = match model.scope {
            Scope::Account(index) => index,
            Scope::All => 0,
        };
        match kind {
            Kind::Add => self.add(model.tabs.len()),
            Kind::Manage => self.open = Open::Manage,
            Kind::Edit => self.edit(model, tab),
            Kind::Remove => self.remove(model, tab),
            Kind::Settings => self.settings(model, tab),
        }
    }

    /// Forgets the values of a Telegram application being typed.
    fn forget_typed(&mut self) {
        self.app_id.clear();
        self.app_hash = Zeroizing::new(String::new());
        self.app_shared = true;
    }

    /// Opens the window that adds a number, with the next free name and colour.
    pub fn add(&mut self, existing: usize) {
        self.forget_typed();
        self.channel = Channel::WhatsApp;
        self.open = Open::Add;
        self.label = format!("Conta {}", existing + 1);
        self.phone.clear();
        self.color = ACCOUNT_COLORS[existing % ACCOUNT_COLORS.len()];
        self.transcribe = false;
        self.wheel.close();
        self.focus_name = true;
    }

    pub fn edit(&mut self, model: &Model, tab: usize) {
        let Some(account) = model.tabs.get(tab) else {
            return;
        };
        self.open = Open::Edit(tab);
        self.label = account.profile.label.clone();
        self.color = account.profile.color;
        self.wheel.close();
        self.chime = Chime::from_word(account.profile.sound.as_deref());
        self.transcribe = account.profile.transcribe;
        self.notify = !account.profile.quiet;
        self.focus_name = true;
    }

    pub fn remove(&mut self, model: &Model, tab: usize) {
        if tab < model.tabs.len() {
            self.open = Open::Remove(tab);
            self.unlink = true;
        }
    }

    pub fn broken(&mut self, model: &Model, index: usize) {
        if index < model.broken.len() {
            self.open = Open::Broken(index);
            self.sure = false;
        }
    }

    pub fn manage(&mut self) {
        self.open = Open::Manage;
    }

    /// Whether the user asked, since the last time this was read, for a newer version to
    /// be looked for.
    pub fn take_update_ask(&mut self) -> bool {
        std::mem::take(&mut self.update_asked)
    }

    /// Opens what an account is set to on WhatsApp, asking the server for it.
    /// Opens the history of calls of the account at this position.
    pub fn calls(&mut self, model: &mut Model, tab: usize) {
        if tab < model.tabs.len() {
            self.open = Open::Calls(tab);
            model.ask_call_log(tab);
        }
    }

    pub fn settings(&mut self, model: &mut Model, tab: usize) {
        if tab < model.tabs.len() {
            self.open = Open::Settings(tab);
            self.own_filled = None;
            model.ask_settings(tab);
        }
    }

    /// Opens the window that starts a conversation with a number: from the account on
    /// screen, or, with every account on screen, from the first that is connected.
    pub fn new_chat(&mut self, model: &Model) {
        let tab = match model.scope {
            Scope::Account(index) => Some(index),
            Scope::All => model
                .current_chat()
                .map(|(tab, _)| tab)
                .or_else(|| model.tabs.iter().position(|tab| tab.link.is_online()))
                .or((!model.tabs.is_empty()).then_some(0)),
        };
        if let Some(tab) = tab {
            self.open = Open::NewChat(tab);
            self.phone.clear();
            self.focus_name = true;
        }
    }

    /// Opens the window that says who the chat on screen is with.
    pub fn contact(&mut self, model: &mut Model) {
        self.card = model.contact_card();
        // Who is blocked is asked once per account, the first time somebody's card is opened.
        if let Some(card) = &self.card
            && !card.group
            && model.tabs[card.tab].profile.channel.caps().remote_settings
            && model.tabs[card.tab].settings_state == SettingsState::Unasked
        {
            model.ask_settings(card.tab);
        }
        (self.muting, self.copied) = (false, false);
        (self.page, self.shelf) = (Page::Card, Shelf::default());
        if self.card.is_some() {
            self.open = Open::Contact;
            // Who is in a group changes without a word to this device: asked each time.
            model.group_note = None;
            model.ask_group();
        }
    }

    /// Asks the name of a new folder of the account at `tab`, which `chat` goes in.
    pub fn new_folder(&mut self, tab: usize, chat: zapspace_model::Jid) {
        self.folder_name.clear();
        self.folder = Some(FolderJob::New(tab, chat));
        (self.focus_name, self.open) = (true, Open::Folder);
    }

    /// Asks a new name for a folder of the account at `tab`.
    pub fn rename_folder(&mut self, model: &Model, tab: usize, id: String) {
        let Some(folder) = model.tabs.get(tab).and_then(|account| account.folders.iter().find(|f| f.id == id)) else {
            return;
        };
        self.folder_name = folder.name.clone();
        self.folder = Some(FolderJob::Rename(tab, id));
        (self.focus_name, self.open) = (true, Open::Folder);
    }

    /// Asks before a folder of the account at `tab` is deleted.
    pub fn ask_delete_folder(&mut self, tab: usize, id: String) {
        self.folder = Some(FolderJob::Delete(tab, id));
        self.open = Open::Folder;
    }

    /// Opens the question before the chat on screen is deleted, the way the window that says
    /// who it is with asks it.
    pub fn ask_delete_chat(&mut self, model: &mut Model) {
        self.contact(model);
        if self.open == Open::Contact {
            self.page = Page::Delete;
        }
    }

    /// Opens the question before the group on screen is left, closed and deleted.
    pub fn ask_end_group(&mut self, model: &mut Model) {
        self.contact(model);
        if self.open == Open::Contact {
            self.page = Page::EndGroup;
        }
    }

    /// The digits of the phone typed, if it can be a number with country code.
    fn phone_digits(&self) -> Option<String> {
        let digits: String = self.phone.chars().filter(char::is_ascii_digit).collect();
        (10..=15).contains(&digits.len()).then_some(digits)
    }

    /// A number was typed but cannot be a phone number yet.
    fn phone_incomplete(&self) -> bool {
        !self.phone.trim().is_empty() && self.phone_digits().is_none()
    }

    pub fn show(&mut self, ctx: &Context, control: &Control, model: &mut Model) {
        // The window about the speech model is the model's to ask for and to take away: it
        // waits for whatever else is open, and goes when the bringing is over.
        match self.open {
            Open::Nothing if model.speech_shown => self.open = Open::Speech,
            Open::Speech if !model.speech_shown => self.open = Open::Nothing,
            _ => {}
        }
        if !self.is_open() {
            return;
        }
        let palette = Palette::of(ctx.global_style().visuals.dark_mode);
        let width = match self.open {
            Open::Manage => WIDE,
            Open::Contact | Open::Settings(_) | Open::Catalog(_) | Open::Calls(_) => CONTACT,
            _ => WIDTH,
        };
        let frame = egui::Frame::new()
            .fill(palette.panel)
            .stroke(Stroke::new(1.0, palette.line))
            .corner_radius(18)
            .inner_margin(egui::Margin::same(26))
            .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });

        let mut outcome = Outcome::Stay;
        let modal = egui::Modal::new(egui::Id::unique("account-window")).frame(frame).show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 6.0;
            outcome = match self.open {
                Open::Add => fitted(ui, |ui| self.add_form(ui, model, &palette)),
                Open::Edit(tab) => fitted(ui, |ui| self.edit_form(ui, model, tab, &palette)),
                Open::Remove(tab) => self.remove_form(ui, model, tab, &palette),
                Open::Broken(index) => self.broken_form(ui, model, index, &palette),
                Open::Manage => manage_list(ui, model, &palette, &mut self.update_asked),
                Open::NewChat(tab) => self.new_chat_form(ui, model, tab, &palette),
                Open::Contact => self.contact_form(ui, model, &palette),
                Open::Settings(tab) => self.settings_form(ui, model, tab, &palette),
                Open::Catalog(tab) => self.catalog_form(ui, model, tab, &palette),
                Open::Calls(tab) => calls_form(ui, model, tab, &palette),
                Open::Folder => self.folder_form(ui, model, &palette),
                Open::Speech => speech_form(ui, model, &palette),
                Open::Nothing => Outcome::Close,
            };
        });
        if modal.should_close() {
            outcome = Outcome::Close;
        }

        match outcome {
            Outcome::Stay => {}
            Outcome::Close => {
                if self.open == Open::Speech {
                    model.hide_speech();
                }
                if matches!(self.open, Open::Calls(_)) {
                    model.forget_call_log();
                }
                self.forget_typed();
                self.open = Open::Nothing;
            }
            Outcome::CallBack(tab, jid, video) => {
                model.forget_call_log();
                self.open = Open::Nothing;
                let account = model.tabs[tab].handle.id();
                model.show_chat(account, &jid);
                model.call_current(video);
            }
            Outcome::BringSpeech => model.bring_speech(),
            Outcome::CancelSpeech => model.cancel_speech(),
            Outcome::AddTelegram => {
                // With the values of another account, none are sent: the engine has them.
                let credential = if self.app_built_in || (self.app_shared && telegram_account(model).is_some()) {
                    None
                } else {
                    format::telegram_app(&self.app_id, &self.app_hash).ok().map(|app| Secret::new(app.as_str()))
                };
                model.follow_next_account();
                control.add_telegram_account(self.label.trim().to_owned(), self.color, credential, self.transcribe);
                if self.transcribe {
                    model.speech_for_arrivals();
                }
                self.forget_typed();
                self.open = Open::Nothing;
            }
            Outcome::Open(Open::Add) => self.add(model.tabs.len()),
            Outcome::Open(Open::Edit(tab)) => self.edit(model, tab),
            Outcome::Open(Open::Remove(tab)) => self.remove(model, tab),
            Outcome::Open(Open::Settings(tab)) => self.settings(model, tab),
            Outcome::Setting(tab, change) => model.change_setting(tab, change),
            Outcome::AskSettings(tab) => model.ask_settings(tab),
            Outcome::Open(Open::Catalog(tab)) | Outcome::AskCatalog(tab) => {
                self.open = Open::Catalog(tab);
                self.catalog_faces.clear();
                model.ask_catalog(tab);
            }
            Outcome::OpenLink(url) => model.service.open_asked = Some(url),
            Outcome::Open(other) => self.open = other,
            Outcome::Pin(pinned) => model.pin_current(pinned),
            Outcome::Page(page) => {
                // The counts are read again on the way back: something may have arrived.
                if page == Page::Card {
                    self.card = model.contact_card();
                }
                // The pages that change a group start from what the group is now.
                let group = self.card.as_ref().and_then(|card| Some((card, model.group_sheet(card.tab, &card.jid)?)));
                self.group_text = match (page, group) {
                    (Page::GroupName, Some((card, _))) => card.title.clone(),
                    (Page::GroupAbout, Some((_, group))) => group.description.clone().unwrap_or_default(),
                    _ => String::new(),
                };
                self.focus_group = true;
                (self.page, self.shelf) = (page, Shelf::default());
            }
            Outcome::Group(change) => {
                model.change_current_group(change);
                self.removing = None;
                (self.page, self.shelf) = (Page::Card, Shelf::default());
            }
            Outcome::OpenChat(tab, jid) => {
                model.open_chat(tab, &jid);
                self.open = Open::Nothing;
            }
            Outcome::AskRemove(jid, name) => {
                self.removing = Some((jid, name));
                self.page = Page::GroupRemove;
            }
            Outcome::Media(message, part, want) => model.open_media(&message, part, want),
            Outcome::DeleteChat => {
                model.delete_current_chat();
                self.open = Open::Nothing;
            }
            Outcome::EndGroup => {
                model.end_current_group();
                self.open = Open::Nothing;
            }
            Outcome::Mute(Quiet::Ring) => model.unmute_current(),
            Outcome::Mute(Quiet::Always) => model.mute_current(None),
            Outcome::Mute(Quiet::For(millis)) => model.mute_current(Some(millis)),
            Outcome::Start(tab, phone) => {
                model.start_chat(tab, &phone);
                self.open = Open::Nothing;
            }
            Outcome::Add => {
                model.follow_next_account();
                control.add_account(self.label.trim().to_owned(), self.color, self.phone_digits(), self.transcribe);
                if self.transcribe {
                    model.speech_for_arrivals();
                }
                self.open = Open::Nothing;
            }
            Outcome::Folder(tab, change) => {
                model.change_folder(tab, change);
                self.folder = None;
                self.open = Open::Nothing;
            }
            Outcome::Hear(chime) => {
                model.chimes.play(chime);
            }
            Outcome::SilentCalls(silent) => model.set_calls_silent(silent),
            Outcome::SilentMessages(silent) => model.set_messages_silent(silent),
            Outcome::Save(tab) => {
                model.set_appearance(tab, self.label.trim(), self.color);
                model.set_chime(tab, self.chime);
                model.set_quiet(tab, !self.notify);
                // Left as it is where it is not offered: the choice was not on screen.
                if model.scribe.can() {
                    model.set_transcribe(tab, self.transcribe);
                }
                self.open = Open::Nothing;
            }
            Outcome::Remove(tab) => {
                if let Some(account) = model.tabs.get(tab) {
                    control.remove_account(account.handle.id(), self.unlink);
                }
                self.open = Open::Nothing;
            }
            Outcome::RemoveBroken(index) => {
                // Its files could not be opened, so nothing can be said to the phone.
                if let Some(account) = model.broken.get(index) {
                    control.remove_account(account.id, false);
                }
                self.open = Open::Nothing;
            }
        }
    }

    // -- the forms -----------------------------------------------------------

    fn add_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        heading(ui, palette, "Adicionar conta");
        hint(ui, palette, "Escolha o serviço e como a conta vai aparecer no ZapSpace.");
        ui.add_space(10.0);
        let accent = account_color(self.color);
        let gap = 8.0;
        let kinds = [Channel::WhatsApp, Channel::Telegram];
        let width = (ui.available_width() - gap * (kinds.len() as f32 - 1.0)) / kinds.len() as f32;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for channel in kinds {
                let chosen = self.channel == channel;
                let name = format::channel_name(channel);
                if channel_tile(ui, palette, width, channel, name, accent, chosen).clicked() && !chosen {
                    self.channel = channel;
                    self.focus_name = true;
                }
            }
        });
        ui.add_space(12.0);
        let about = format!("Nova conta do {}", format::channel_name(self.channel));
        account_preview(ui, palette, &self.label, self.color, self.channel, &about);
        ui.add_space(12.0);
        match self.channel {
            Channel::WhatsApp => self.add_number(ui, model, palette),
            Channel::Telegram => self.add_telegram(ui, model, palette),
        }
    }

    /// A Telegram account. The values of an application registered with Telegram are the
    /// program's own when it carries them; otherwise they are the user's, typed here, or
    /// the ones another account of this window was given.
    fn add_telegram(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        let name = self.name_field(ui, palette);
        self.color_field(ui, palette);
        self.transcribe_field(ui, model, palette);
        let accent = account_color(self.color);

        let other = telegram_account(model).filter(|_| !self.app_built_in);
        if let Some(other) = other {
            super::attach::tick_box(
                ui,
                palette,
                accent,
                &format!("Usar os mesmos dados de \"{}\"", other.profile.label),
                &mut self.app_shared,
            );
            hint(ui, palette, "Desmarque para informar o api_id e o api_hash de outro aplicativo.");
        }
        let typed = !self.app_built_in && (other.is_none() || !self.app_shared);
        let mut wrong = None;
        let mut left = false;
        if typed {
            field_label(ui, palette, "Dados do aplicativo");
            for step in [
                "1. Abra my.telegram.org e entre com o número da conta.",
                "2. Em \"API development tools\", crie um aplicativo com qualquer nome.",
                "3. Copie para cá o api_id e o api_hash que aparecem.",
            ] {
                ui.label(RichText::new(step).font(fonts::regular(12.5)).color(palette.text));
            }
            ui.add_space(4.0);
            let id = styled_field(
                ui,
                palette,
                accent,
                Icon::Hash,
                egui::TextEdit::singleline(&mut self.app_id)
                    .font(fonts::regular(14.5))
                    .hint_text("api_id")
                    .char_limit(12),
            );
            let hash = styled_field(
                ui,
                palette,
                accent,
                Icon::Lock,
                egui::TextEdit::singleline(&mut *self.app_hash)
                    .font(fonts::regular(14.5))
                    .password(true)
                    .hint_text("api_hash")
                    .char_limit(40),
            );
            left = id.lost_focus() || hash.lost_focus();
            hint(
                ui,
                palette,
                "São pedidos uma vez só e ficam cifrados neste computador. Só são enviados ao Telegram. O número, \
                 o código e a senha são pedidos no passo seguinte.",
            );
            // Said only of what was written: an empty field is not a mistake yet.
            wrong = match format::telegram_app(&self.app_id, &self.app_hash) {
                Err(format::AppDataProblem::Id) if !self.app_id.trim().is_empty() => Some(format::AppDataProblem::Id),
                Err(format::AppDataProblem::Hash) if !self.app_hash.trim().is_empty() => {
                    Some(format::AppDataProblem::Hash)
                }
                _ => None,
            };
            if let Some(problem) = wrong {
                ui.label(RichText::new(format::app_data_text(problem)).color(palette.warning_text).size(12.0));
            }
        }
        ui.add_space(6.0);
        callout(
            ui,
            palette,
            Icon::Info,
            if self.app_built_in {
                "No passo seguinte você lê um QR code com o celular ou entra com o número de telefone. O ZapSpace \
                 conecta pela API do Telegram e não é o aplicativo oficial."
            } else {
                "O ZapSpace conecta pela API do Telegram e não é o aplicativo oficial."
            },
        );

        let filled = !typed || format::telegram_app(&self.app_id, &self.app_hash).is_ok();
        let ready = !self.label.trim().is_empty() && filled && wrong.is_none();
        let enter = ui.input(|input| input.key_pressed(Key::Enter)) && (name.lost_focus() || left);
        let mut outcome = Outcome::Stay;
        foot_rule(ui, palette);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary(ui, "Continuar", accent, ready).clicked() || (enter && ready) {
                outcome = Outcome::AddTelegram;
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Close;
            }
        });
        outcome
    }

    fn add_number(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        let name = self.name_field(ui, palette);
        self.color_field(ui, palette);
        self.transcribe_field(ui, model, palette);

        field_label(ui, palette, "Número do celular (opcional)");
        let accent = account_color(self.color);
        let phone = styled_field(
            ui,
            palette,
            accent,
            Icon::Phone,
            egui::TextEdit::singleline(&mut self.phone).font(fonts::regular(14.5)).hint_text("+55 11 99999-0000"),
        );
        if self.phone_incomplete() {
            ui.label(RichText::new("O número parece incompleto.").color(palette.warning_text).size(12.0));
        }
        ui.add_space(6.0);
        callout(
            ui,
            palette,
            Icon::Info,
            "No passo seguinte você lê um QR code com o celular. Se preferir digitar um código no celular, \
             informe o número com o código do país.",
        );

        let ready = !self.label.trim().is_empty() && !self.phone_incomplete();
        let enter = ui.input(|input| input.key_pressed(Key::Enter)) && (name.lost_focus() || phone.lost_focus());
        let mut outcome = Outcome::Stay;
        foot_rule(ui, palette);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary(ui, "Vincular", accent, ready).clicked() || (enter && ready) {
                outcome = Outcome::Add;
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Close;
            }
        });
        outcome
    }

    fn new_chat_form(&mut self, ui: &mut Ui, model: &Model, tab: usize, palette: &Palette) -> Outcome {
        let Some(account) = model.tabs.get(tab) else {
            return Outcome::Close;
        };
        heading(ui, palette, "Nova conversa");
        // Where people go by a name they chose, the name finds them, and so does the number.
        let by_name = account.profile.channel.caps().start_by_handle;
        if by_name {
            hint(
                ui,
                palette,
                "Digite o @nome de quem você procura (também serve um endereço t.me/nome), ou o número com o \
                 código do país e o DDD.",
            );
        } else {
            hint(ui, palette, "Digite o número com o código do país e o DDD. Espaços, traços e o + são ignorados.");
        }
        ui.add_space(10.0);
        let mut outcome = Outcome::Stay;
        if model.tabs.len() > 1 {
            ui.label(RichText::new("Escrever como").font(fonts::medium(12.5)).color(palette.weak));
            ui.horizontal_wrapped(|ui| {
                for (index, other) in model.tabs.iter().enumerate() {
                    let color = account_color(other.profile.color);
                    let chosen = index == tab;
                    let ink = if chosen { on_color(color) } else { palette.text };
                    let button =
                        egui::Button::new(RichText::new(&other.profile.label).font(fonts::medium(13.0)).color(ink))
                            .fill(if chosen { color } else { palette.raised })
                            .corner_radius(14)
                            .min_size(vec2(0.0, 28.0));
                    if ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !chosen {
                        outcome = Outcome::Open(Open::NewChat(index));
                    }
                }
            });
            ui.add_space(6.0);
        }
        let title = if by_name { "Nome de usuário ou número" } else { "Número do celular" };
        ui.label(RichText::new(title).font(fonts::medium(12.5)).color(palette.weak));
        let phone = ui.add(
            egui::TextEdit::singleline(&mut self.phone)
                .font(fonts::regular(14.5))
                .hint_text(if by_name { "@nome" } else { "+55 11 91234-1235" })
                .desired_width(f32::INFINITY)
                .margin(vec2(12.0, 9.0))
                .char_limit(if by_name { 64 } else { 24 }),
        );
        if std::mem::take(&mut self.focus_name) {
            phone.request_focus();
        }
        let online = account.link.is_online();
        if !online {
            ui.label(
                RichText::new(format!("\"{}\" não está conectada agora.", account.profile.label))
                    .color(palette.warning_text)
                    .size(12.0),
            );
        } else if by_name && self.phone_incomplete() && format::handle_typed(&self.phone).is_none() {
            let text =
                "Um nome tem de 4 a 32 letras, números ou _, e começa por letra. Um número leva o código do país.";
            ui.label(RichText::new(text).color(palette.warning_text).size(12.0));
        } else if !by_name && self.phone_incomplete() {
            ui.label(RichText::new("O número parece incompleto.").color(palette.warning_text).size(12.0));
        }
        ui.add_space(14.0);
        // A name is looked for as it is; anything else has to be a number.
        let digits = by_name.then(|| format::handle_typed(&self.phone)).flatten().or_else(|| self.phone_digits());
        let ready = online && digits.is_some();
        let enter = ui.input(|input| input.key_pressed(Key::Enter)) && phone.lost_focus();
        ui.horizontal(|ui| {
            let accent = account_color(account.profile.color);
            if (primary(ui, "Conversar", accent, ready).clicked() || (enter && ready))
                && let Some(digits) = digits
            {
                outcome = Outcome::Start(tab, digits);
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Close;
            }
        });
        outcome
    }

    /// The name of a new folder, a new name for one, or the question before one is deleted.
    fn folder_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        use zapspace_core::FolderChange;
        let Some(job) = self.folder.clone() else {
            return Outcome::Close;
        };
        let (FolderJob::New(tab, _) | FolderJob::Rename(tab, _) | FolderJob::Delete(tab, _)) = job;
        let Some(account) = model.tabs.get(tab) else {
            return Outcome::Close;
        };
        let accent = account_color(account.profile.color);
        let online = account.link.is_online();
        let mut outcome = Outcome::Stay;
        if let FolderJob::Delete(_, id) = &job {
            let name = account.folders.iter().find(|folder| folder.id == *id).map_or("", |folder| &folder.name);
            heading(ui, palette, &format!("Apagar a pasta \"{name}\"?"));
            hint(
                ui,
                palette,
                &format!(
                    "A pasta some de \"{}\" aqui e nos outros aparelhos da conta. As conversas que estavam nela \
                     continuam onde estão.",
                    account.profile.label
                ),
            );
            offline_line(ui, palette, account, online);
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if primary(ui, "Apagar pasta", palette.alert, online).clicked() {
                    outcome = Outcome::Folder(tab, FolderChange::Delete { id: id.clone() });
                }
                if secondary(ui, "Cancelar").clicked() {
                    outcome = Outcome::Close;
                }
            });
            return outcome;
        }
        let new = matches!(job, FolderJob::New(..));
        heading(ui, palette, if new { "Nova pasta" } else { "Renomear pasta" });
        let what = if account.profile.channel == Channel::Telegram { "pastas" } else { "listas" };
        hint(
            ui,
            palette,
            &format!(
                "A pasta é de \"{}\" e aparece também nos outros aparelhos da conta, entre as suas {what}.",
                account.profile.label
            ),
        );
        ui.add_space(10.0);
        ui.label(RichText::new("Nome").font(fonts::medium(12.5)).color(palette.weak));
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.folder_name)
                .font(fonts::regular(14.5))
                .hint_text("Trabalho")
                .desired_width(f32::INFINITY)
                .margin(vec2(12.0, 9.0))
                .char_limit(if account.profile.channel == Channel::Telegram {
                    TELEGRAM_FOLDER_NAME
                } else {
                    FOLDER_NAME
                }),
        );
        if std::mem::take(&mut self.focus_name) {
            field.request_focus();
        }
        offline_line(ui, palette, account, online);
        ui.add_space(14.0);
        let name = self.folder_name.trim().to_owned();
        let ready = online && !name.is_empty();
        let enter = ui.input(|input| input.key_pressed(Key::Enter)) && field.lost_focus();
        ui.horizontal(|ui| {
            if primary(ui, if new { "Criar pasta" } else { "Salvar" }, accent, ready).clicked() || (enter && ready) {
                outcome = Outcome::Folder(
                    tab,
                    match job.clone() {
                        FolderJob::New(_, chat) => {
                            FolderChange::Save { id: None, name: name.clone(), chat: Some(chat) }
                        }
                        FolderJob::Rename(_, id) => FolderChange::Save { id: Some(id), name: name.clone(), chat: None },
                        FolderJob::Delete(..) => unreachable!("asked above"),
                    },
                );
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Close;
            }
        });
        outcome
    }

    fn contact_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        match self.page {
            Page::Card => {}
            Page::Shelf(which) => return self.shelf_form(ui, model, palette, which),
            Page::Delete => return self.delete_form(ui, model, palette),
            Page::EndGroup => return self.end_group_form(ui, model, palette),
            Page::GroupName | Page::GroupAbout => return self.group_text_form(ui, model, palette),
            Page::GroupAdd => return self.group_add_form(ui, model, palette),
            Page::GroupRemove => return self.group_remove_form(ui, model, palette),
        }
        // A group that was given another name is called by it at once.
        if let (Some(card), Some(row)) = (&mut self.card, model.current_row())
            && card.group
            && card.title != row.title
        {
            card.title = row.title.clone();
            card.initials = format::initials(&row.title);
        }
        let Some(card) = &self.card else {
            return Outcome::Close;
        };
        let Some(tab) = model.tabs.get(card.tab) else {
            return Outcome::Close;
        };
        if !model.is_open(card.tab, &card.jid) {
            return Outcome::Close;
        }
        let accent = account_color(tab.profile.color);
        let muted = model.muted_now();
        let pinned = model.current_row().is_some_and(|row| row.chat.pinned);
        let phone = card.phone.as_ref().filter(|_| !card.group);
        let mut outcome = Outcome::Stay;
        let mut copy = false;
        let mut choose = self.muting;

        // The window is as tall as the main one lets it be, whatever is in it: a height
        // that followed its contents left the lines under the buttons a slit to scroll in.
        let tall = (ui.ctx().content_rect().height() - 100.0).clamp(300.0, 720.0);
        let bottom = ui.cursor().top() + tall;
        ui.set_min_height(tall);

        // Who it is: the face, the name, the number, and the way out in the corner.
        let (top, _) = ui.allocate_exact_size(vec2(ui.available_width(), 132.0), Sense::hover());
        let center = pos2(top.center().x, top.top() + 66.0);
        match model.faces.borrow_mut().get(ui.ctx(), &tab.handle, &card.jid) {
            Some(texture) => paint::face(ui.painter(), center, 60.0, texture),
            None => paint::avatar(ui.painter(), center, 60.0, card.tint, &card.initials),
        }
        let close = Rect::from_min_size(top.left_top(), vec2(36.0, 36.0));
        let leave = ui.interact(close, egui::Id::unique("contact-close"), Sense::click());
        let fill = if leave.hovered() { palette.hover } else { palette.raised };
        ui.painter().circle_filled(close.center(), 18.0, fill);
        icons::draw(ui.painter(), close.center(), 17.0, Icon::Close, palette.text);
        if leave.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            outcome = Outcome::Close;
        }
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(&card.title).font(fonts::bold(22.0)).color(palette.text));
            // A channel and a program say what they are, as a group does.
            let kind = model.current_row().and_then(|row| format::chat_kind(&row.chat));
            let under = if card.group {
                Some(kind.unwrap_or("Grupo").to_owned())
            } else {
                kind.map(str::to_owned).or(card.phone.clone())
            };
            if let Some(under) = under.filter(|under| *under != card.title) {
                ui.label(RichText::new(under).font(fonts::regular(15.0)).color(palette.weak));
            }
        });
        ui.add_space(12.0);

        // What is done most, one tap away.
        let mut tiles = vec![
            (Icon::Bell, if muted.is_some() { "Reativar som" } else { "Silenciar" }, 0),
            (Icon::Pin, if pinned { "Desafixar" } else { "Fixar" }, 1),
        ];
        if phone.is_some() {
            tiles.push((Icon::Copy, if self.copied { "Copiado" } else { "Copiar número" }, 2));
        }
        let gap = 8.0;
        let width = (ui.available_width() - gap * (tiles.len() as f32 - 1.0)) / tiles.len() as f32;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (icon, label, what) in tiles {
                if tile(ui, palette, width, icon, label, accent).clicked() {
                    match what {
                        0 if muted.is_some() => outcome = Outcome::Mute(Quiet::Ring),
                        0 => choose = !choose,
                        1 => outcome = Outcome::Pin(!pinned),
                        _ => copy = true,
                    }
                }
            }
        });
        ui.add_space(10.0);

        if choose {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                let mut choices = vec![
                    ("8 horas", Quiet::For(8 * HOUR)),
                    ("1 semana", Quiet::For(7 * 24 * HOUR)),
                    ("Sempre", Quiet::Always),
                ];
                if muted.is_some() {
                    choices.push(("Reativar som", Quiet::Ring));
                }
                for (label, quiet) in choices {
                    if secondary(ui, label).clicked() {
                        outcome = Outcome::Mute(quiet);
                    }
                }
            });
            ui.add_space(10.0);
        }

        let room = (bottom - ui.cursor().top()).max(80.0);
        let lines = egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room).auto_shrink([false, true]);
        lines.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(phone) = phone {
                group(ui, palette, |ui| {
                    let own = card.own.as_ref().map(|own| format!("~{own}"));
                    let line = Line { title: phone, under: own.as_deref(), big: true, ..Line::default() };
                    if row(ui, palette, &line, Some(Icon::Copy)).clicked() {
                        copy = true;
                    }
                    divider(ui, palette);
                    let saved = card.saved.as_deref().unwrap_or("Não está na agenda");
                    row(ui, palette, &Line { title: "Nome na agenda", value: Some(saved), ..Line::default() }, None);
                });
                ui.add_space(12.0);
            }

            if card.group
                && !card.jid.is_topic()
                && let Some(asked) = group_lines(ui, model, palette, card, tab)
            {
                outcome = asked;
            }

            group(ui, palette, |ui| {
                let counts = [
                    (Icon::Photo, "Fotos e vídeos", card.counts.pictures),
                    (Icon::Wave, "Áudios", card.counts.sounds),
                    (Icon::File, "Documentos", card.counts.documents),
                ];
                for (index, (icon, title, count)) in counts.into_iter().enumerate() {
                    if index > 0 {
                        divider(ui, palette);
                    }
                    let value = if count == 0 { "Nenhum".to_owned() } else { count.to_string() };
                    let line = Line { icon: Some(icon), title, value: Some(&value), ..Line::default() };
                    let which = [MediaShelf::Pictures, MediaShelf::Sounds, MediaShelf::Documents][index];
                    if row(ui, palette, &line, (count > 0).then_some(Icon::ChevronRight)).clicked() {
                        outcome = Outcome::Page(Page::Shelf(which));
                    }
                }
            });
            ui.add_space(12.0);

            group(ui, palette, |ui| {
                let value = model.mute_text(muted);
                let line = Line { icon: Some(Icon::Bell), title: "Silenciar", value: Some(&value), ..Line::default() };
                if row(ui, palette, &line, Some(Icon::ChevronRight)).clicked() {
                    choose = !choose;
                }
                // Where a topic stands in its group is for who runs the group to say.
                if !card.jid.is_topic() {
                    divider(ui, palette);
                    let value = if pinned { "Sim" } else { "Não" };
                    let line =
                        Line { icon: Some(Icon::Pin), title: "Fixar no topo", value: Some(value), ..Line::default() };
                    if row(ui, palette, &line, Some(Icon::ChevronRight)).clicked() {
                        outcome = Outcome::Pin(!pinned);
                    }
                }
                divider(ui, palette);
                let line = Line { title: "Conversa pela conta", value: Some(&tab.profile.label), ..Line::default() };
                row(ui, palette, &line, None);
            });
            ui.add_space(12.0);

            group(ui, palette, |ui| {
                let line = Line {
                    icon: Some(Icon::Lock),
                    title: "Criptografia",
                    under: Some(if tab.profile.channel == Channel::Telegram {
                        "As conversas passam pelos servidores do Telegram e não são protegidas de ponta a ponta. \
                         Neste computador ficam guardadas cifradas."
                    } else {
                        "O WhatsApp protege as mensagens de ponta a ponta. Neste Mac elas ficam guardadas cifradas."
                    }),
                    ..Line::default()
                };
                row(ui, palette, &line, None);
            });
            ui.add_space(12.0);

            // A topic is not taken away alone: that would be leaving its whole group.
            if card.jid.is_topic() {
                return;
            }
            group(ui, palette, |ui| {
                let line = Line {
                    icon: Some(Icon::Trash),
                    title: "Apagar conversa",
                    under: Some(if tab.profile.channel == Channel::Telegram && !card.jid.is_person() {
                        "Sai daqui no Telegram e apaga a conversa e os arquivos dela deste computador."
                    } else if tab.profile.channel == Channel::Telegram {
                        "Apaga a conversa no Telegram, só para você, e os arquivos dela neste computador."
                    } else {
                        "Apaga a conversa no WhatsApp (celular incluído) e os arquivos dela neste Mac."
                    }),
                    ..Line::default()
                };
                if row(ui, palette, &line, Some(Icon::ChevronRight)).clicked() {
                    outcome = Outcome::Page(Page::Delete);
                }
                // Where the service has no such thing, deleting the conversation is what leaves the group.
                if card.group && tab.profile.channel != Channel::Telegram {
                    divider(ui, palette);
                    let line = Line {
                        icon: Some(Icon::Trash),
                        title: "Sair e excluir grupo",
                        under: Some(
                            "Sai do grupo, encerra o grupo se você for admin e apaga a conversa e os arquivos.",
                        ),
                        ..Line::default()
                    };
                    if row(ui, palette, &line, Some(Icon::ChevronRight)).clicked() {
                        outcome = Outcome::Page(Page::EndGroup);
                    }
                }
                if !card.group && tab.profile.channel.caps().remote_settings {
                    divider(ui, palette);
                    let listed = model.blocked_as(card.tab, &card.jid);
                    let (title, under, change) = match &listed {
                        Some(Some(listed)) => (
                            "Desbloquear contato",
                            "Esta pessoa está bloqueada: não consegue escrever nem ligar para esta conta.",
                            Some(SettingChange::Unblock(listed.clone())),
                        ),
                        Some(None) => (
                            "Bloquear contato",
                            "Quem está bloqueado não consegue escrever nem ligar para esta conta.",
                            Some(SettingChange::Block(card.jid.clone())),
                        ),
                        None => ("Bloquear contato", "Conecte a conta para saber quem está bloqueado.", None),
                    };
                    let line = Line { icon: Some(Icon::Warning), title, under: Some(under), ..Line::default() };
                    let more = change.is_some().then_some(Icon::ChevronRight);
                    if row(ui, palette, &line, more).clicked()
                        && let Some(change) = change
                    {
                        outcome = Outcome::Setting(card.tab, change);
                    }
                }
            });
        });

        if copy && let Some(phone) = phone {
            ui.ctx().copy_text(phone.clone());
            self.copied = true;
        }
        if matches!(outcome, Outcome::Mute(_)) {
            choose = false;
        }
        self.muting = choose;
        outcome
    }

    /// The chat the window is about, if it is still the one on screen.
    fn card_on_screen<'a>(&'a self, model: &'a Model) -> Option<(&'a ContactCard, &'a AccountTab)> {
        let card = self.card.as_ref()?;
        let tab = model.tabs.get(card.tab)?;
        model.is_open(card.tab, &card.jid).then_some((card, tab))
    }

    /// The page that lists the attachments of one kind, the newest first.
    fn shelf_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette, which: MediaShelf) -> Outcome {
        let Some(card) = &self.card else {
            return Outcome::Close;
        };
        let Some(tab) = model.tabs.get(card.tab).filter(|_| model.is_open(card.tab, &card.jid)) else {
            return Outcome::Close;
        };
        let (account, archive) = (tab.handle.id(), tab.handle.archive());
        let accent = account_color(tab.profile.color);
        let shelf = &mut self.shelf;
        let mut outcome = Outcome::Stay;
        let tall = (ui.ctx().content_rect().height() - 100.0).clamp(300.0, 720.0);
        let bottom = ui.cursor().top() + tall;
        ui.set_min_height(tall);

        let (title, count) = match which {
            MediaShelf::Pictures => ("Fotos e vídeos", card.counts.pictures),
            MediaShelf::Sounds => ("Áudios", card.counts.sounds),
            MediaShelf::Documents => ("Documentos", card.counts.documents),
        };
        ui.horizontal(|ui| {
            if secondary(ui, "Voltar").clicked() {
                outcome = Outcome::Page(Page::Card);
            }
            ui.add_space(6.0);
            ui.label(RichText::new(title).font(fonts::bold(18.0)).color(palette.text));
            ui.label(RichText::new(count.to_string()).font(fonts::regular(14.0)).color(palette.weak));
        });
        hint(ui, palette, &format!("De {}, do mais novo ao mais antigo.", card.title));
        ui.add_space(8.0);

        let mut more = !shelf.read;
        shelf.thumbs.begin_frame();
        let room = (bottom - ui.cursor().top()).max(80.0);
        let area = egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room).auto_shrink([false, false]);
        area.show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            if shelf.read && shelf.items.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("Esta conversa não tem nada disso guardado.")
                            .font(fonts::regular(13.5))
                            .color(palette.weak),
                    );
                });
                return;
            }
            let last = shelf.items.len().saturating_sub(1);
            if which == MediaShelf::Pictures {
                let gap = 4.0;
                let side = ((ui.available_width() - gap * (ACROSS as f32 - 1.0)) / ACROSS as f32).floor();
                for (line, items) in shelf.items.chunks(ACROSS).enumerate() {
                    let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), side + gap), Sense::hover());
                    if !ui.is_rect_visible(strip) {
                        continue;
                    }
                    for (column, stored) in items.iter().enumerate() {
                        let at = pos2(strip.left() + column as f32 * (side + gap), strip.top());
                        let rect = Rect::from_min_size(at, vec2(side, side));
                        let id = egui::Id::unique(("shelf-picture", stored.seq));
                        let click = ui.interact(rect, id, Sense::click());
                        let message = &stored.message;
                        let painter = ui.painter();
                        let seq = stored.seq;
                        match shelf.thumbs.get(ui.ctx(), account, seq, || archive.thumbnail(seq).ok().flatten()) {
                            Some((texture, size)) => {
                                let uv = paint::cover_uv(size, rect.size());
                                paint::picture(painter, rect, 8.0, texture, uv, Color32::WHITE);
                            }
                            None => {
                                painter.rect_filled(rect, 8.0, palette.raised);
                                icons::draw(painter, rect.center(), 22.0, Icon::Photo, palette.weak);
                            }
                        }
                        if message.kind == MessageKind::Video {
                            let length = message.media.as_ref().map_or(0, |info| info.duration_ms);
                            let label = if length > 0 { format::duration_text(length) } else { "Vídeo".to_owned() };
                            let band = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 22.0), rect.max);
                            painter.rect_filled(
                                band,
                                egui::CornerRadius { sw: 8, se: 8, ..Default::default() },
                                Color32::from_black_alpha(130),
                            );
                            icons::draw(
                                painter,
                                pos2(band.left() + 12.0, band.center().y),
                                11.0,
                                Icon::Play,
                                Color32::WHITE,
                            );
                            painter.text(
                                pos2(band.left() + 22.0, band.center().y),
                                egui::Align2::LEFT_CENTER,
                                label,
                                fonts::medium(11.5),
                                Color32::WHITE,
                            );
                        }
                        if model.opened.busy_at(account, &card.jid, &message.id, MediaPart::Main) == Busy::Loading {
                            painter.rect_filled(rect, 8.0, Color32::from_black_alpha(120));
                            egui::Spinner::new()
                                .color(Color32::WHITE)
                                .paint_at(ui, Rect::from_center_size(rect.center(), vec2(22.0, 22.0)));
                        } else if click.hovered() {
                            painter.rect_stroke(rect, 8.0, Stroke::new(2.0, accent), egui::StrokeKind::Inside);
                        }
                        let when = model.stamp(message.timestamp);
                        let click = click.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(when);
                        if click.clicked()
                            && let Some((want, part)) = Want::by_default(message)
                        {
                            outcome = Outcome::Media(Box::new(message.clone()), part, want);
                        }
                    }
                    more |= (line + 1) * ACROSS > last;
                }
            } else {
                for (index, stored) in shelf.items.iter().enumerate() {
                    let (rect, click) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::click());
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    more |= index == last;
                    let message = &stored.message;
                    let info = message.media.as_ref();
                    let busy = model.opened.busy_at(account, &card.jid, &message.id, MediaPart::Main);
                    let painter = ui.painter();
                    if click.hovered() {
                        painter.rect_filled(rect, 10.0, palette.hover);
                    }
                    let badge = pos2(rect.left() + 26.0, rect.center().y);
                    painter.circle_filled(badge, 19.0, palette.chip_fill(accent));
                    let icon = match (which, busy) {
                        (_, Busy::Playing(_)) => Icon::Stop,
                        (MediaShelf::Documents, _) => Icon::File,
                        (_, _) if message.kind == MessageKind::Voice => Icon::Mic,
                        _ => Icon::Wave,
                    };
                    icons::draw(painter, badge, 17.0, icon, palette.chip_text(accent));
                    let name = match (which, info.and_then(|info| info.file_name.as_deref())) {
                        (MediaShelf::Documents, Some(name)) => name.to_owned(),
                        _ => format::kind_label(message.kind).to_owned(),
                    };
                    let who = if message.from_me {
                        "Você".to_owned()
                    } else {
                        message.sender_name.clone().unwrap_or_else(|| card.title.clone())
                    };
                    let what = match (which, info) {
                        (_, None) => String::new(),
                        (MediaShelf::Documents, Some(info)) => {
                            format::file_detail(info.file_name.as_deref(), &info.mime, info.size)
                        }
                        (_, Some(info)) if info.duration_ms > 0 => format::duration_text(info.duration_ms),
                        (_, Some(info)) => format::bytes_text(info.size),
                    };
                    let under = match busy {
                        Busy::Loading => "Baixando…".to_owned(),
                        Busy::Playing(_) => format!("Tocando · {who}"),
                        Busy::Idle if what.is_empty() => who,
                        Busy::Idle => format!("{who} · {what}"),
                    };
                    let when = model.stamp(message.timestamp);
                    let stamp = painter.layout_no_wrap(when, fonts::regular(12.0), palette.weak);
                    let left = rect.left() + 56.0;
                    let room = rect.right() - left - stamp.size().x - 16.0;
                    paint::ellipsized(
                        painter,
                        pos2(left, rect.center().y - 9.0),
                        &name,
                        fonts::medium(14.0),
                        palette.text,
                        room,
                    );
                    paint::ellipsized(
                        painter,
                        pos2(left, rect.center().y + 10.0),
                        &under,
                        fonts::regular(12.5),
                        palette.weak,
                        room,
                    );
                    painter.galley(
                        pos2(rect.right() - stamp.size().x - 6.0, rect.center().y - 17.0),
                        stamp,
                        palette.weak,
                    );
                    if let Busy::Playing(done) = busy {
                        let track = Rect::from_min_max(
                            pos2(left, rect.bottom() - 3.0),
                            pos2(rect.right() - 6.0, rect.bottom() - 1.0),
                        );
                        painter.rect_filled(track, 1.0, palette.line);
                        let mut gone = track;
                        gone.set_width(track.width() * done.clamp(0.0, 1.0));
                        painter.rect_filled(gone, 1.0, accent);
                        ui.ctx().request_repaint();
                    }
                    if click.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                        && let Some((want, part)) = Want::by_default(message)
                    {
                        outcome = Outcome::Media(Box::new(message.clone()), part, want);
                    }
                }
            }
        });

        // The next page is read when the last line of this one comes into view.
        if more && (!shelf.read || shelf.older.is_some()) {
            let before = shelf.older.take();
            if let Ok(page) = archive.media_of(&card.jid, which, before, SHELF_PAGE) {
                shelf.items.extend(page.messages);
                shelf.older = page.older;
                ui.ctx().request_repaint();
            }
            shelf.read = true;
        }
        outcome
    }

    /// The question before the group on screen is left, closed and deleted, in one go.
    fn end_group_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        let Some((card, tab)) = self.card_on_screen(model) else {
            return Outcome::Close;
        };
        if !card.group {
            return Outcome::Page(Page::Card);
        }
        let online = tab.link.is_online();
        heading(ui, palette, &format!("Sair e excluir o grupo \"{}\"?", card.title));
        ui.add_space(4.0);
        let counts = card.counts;
        let files = counts.pictures + counts.sounds + counts.documents;
        let gone = match files {
            0 => "A conversa é apagada".to_owned(),
            1 => "A conversa e o arquivo dela são apagados".to_owned(),
            many => format!("A conversa e os {many} arquivos dela são apagados"),
        };
        let steps = [
            "Se você for admin, todos os participantes são removidos e o grupo deixa de existir para eles.".to_owned(),
            "Você sai do grupo e não recebe mais nada dele.".to_owned(),
            format!("{gone} no WhatsApp, em todos os seus aparelhos, e neste Mac."),
        ];
        for (index, step) in steps.iter().enumerate() {
            ui.label(RichText::new(format!("{}. {step}", index + 1)).font(fonts::regular(13.5)).color(palette.text));
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Não dá para desfazer.").font(fonts::semibold(13.5)).color(palette.text));
        ui.add_space(8.0);
        hint(
            ui,
            palette,
            if online {
                "Quem não é admin só pode sair: o grupo continua para os outros. O que você salvou em Downloads \
                 fica onde está."
            } else {
                "Esta conta está desconectada: conecte-a para sair do grupo."
            },
        );
        ui.add_space(14.0);
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            if primary(ui, "Sair e excluir", palette.alert, online).clicked() {
                outcome = Outcome::EndGroup;
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Page(Page::Card);
            }
        });
        outcome
    }

    /// The page where the name of the group, or what it says about itself, is written.
    fn group_text_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        let Some(card) = self.card.as_ref() else {
            return Outcome::Close;
        };
        let Some(tab) = model.tabs.get(card.tab).filter(|_| model.is_open(card.tab, &card.jid)) else {
            return Outcome::Close;
        };
        let naming = self.page == Page::GroupName;
        let was = match naming {
            true => card.title.clone(),
            false => {
                model.group_sheet(card.tab, &card.jid).and_then(|group| group.description.clone()).unwrap_or_default()
            }
        };
        let (accent, online) = (account_color(tab.profile.color), tab.link.is_online());
        heading(ui, palette, if naming { "Nome do grupo" } else { "Descrição do grupo" });
        hint(
            ui,
            palette,
            if naming {
                "Muda para todos os participantes, e eles são avisados na conversa."
            } else {
                "Aparece para todos os participantes. Deixe em branco para tirar a descrição."
            },
        );
        ui.add_space(10.0);
        let field = if naming {
            let edit = egui::TextEdit::singleline(&mut self.group_text)
                .font(fonts::regular(14.5))
                .hint_text("Nome do grupo")
                .char_limit(GROUP_NAME_MAX);
            styled_field(ui, palette, accent, Icon::Pencil, edit)
        } else {
            let shown = egui::Frame::new()
                .fill(palette.raised)
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.group_text)
                                    .font(fonts::regular(14.5))
                                    .hint_text("Do que o grupo trata, regras, avisos…")
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(6)
                                    .char_limit(GROUP_ABOUT_MAX),
                            )
                        })
                        .inner
                });
            let field = shown.inner;
            let ring = if field.has_focus() { Stroke::new(1.5, accent) } else { Stroke::NONE };
            ui.painter().rect_stroke(shown.response.rect, 12.0, ring, egui::StrokeKind::Inside);
            field
        };
        if std::mem::take(&mut self.focus_group) {
            field.request_focus();
        }
        let typed = self.group_text.trim();
        let limit = if naming { GROUP_NAME_MAX } else { GROUP_ABOUT_MAX };
        hint(ui, palette, &format!("{} de {limit}", self.group_text.chars().count()));
        if !online {
            ui.label(
                RichText::new(format!("\"{}\" não está conectada agora.", tab.profile.label))
                    .color(palette.warning_text)
                    .size(12.0),
            );
        }
        ui.add_space(14.0);
        let ready = online && typed != was.trim() && !(naming && typed.is_empty());
        let enter = naming && field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            if primary(ui, "Salvar", accent, ready).clicked() || (enter && ready) {
                let typed = typed.to_owned();
                outcome =
                    Outcome::Group(if naming { GroupChange::Name(typed) } else { GroupChange::Description(typed) });
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Page(Page::Card);
            }
        });
        outcome
    }

    /// The page that puts somebody in the group: the people the account talks to, found
    /// by name or number, or a number typed whole.
    fn group_add_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        let Some(card) = self.card.as_ref() else {
            return Outcome::Close;
        };
        let Some(tab) = model.tabs.get(card.tab).filter(|_| model.is_open(card.tab, &card.jid)) else {
            return Outcome::Close;
        };
        let (accent, online) = (account_color(tab.profile.color), tab.link.is_online());
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            if secondary(ui, "Voltar").clicked() {
                outcome = Outcome::Page(Page::Card);
            }
            ui.add_space(6.0);
            ui.label(RichText::new("Adicionar participante").font(fonts::bold(18.0)).color(palette.text));
        });
        hint(ui, palette, &format!("Quem entra em \"{}\" passa a ver as mensagens novas do grupo.", card.title));
        ui.add_space(8.0);
        let edit = egui::TextEdit::singleline(&mut self.group_text)
            .font(fonts::regular(14.5))
            .hint_text("Nome, ou número com o código do país e o DDD")
            .char_limit(64);
        let field = styled_field(ui, palette, accent, Icon::Search, edit);
        if std::mem::take(&mut self.focus_group) {
            field.request_focus();
        }
        if !online {
            ui.label(
                RichText::new(format!("\"{}\" não está conectada agora.", tab.profile.label))
                    .color(palette.warning_text)
                    .size(12.0),
            );
        }
        ui.add_space(8.0);

        let found = model.invitable(card.tab, &card.jid, &self.group_text);
        // What was typed is a whole number when it is nothing but one: it can be put in as it is.
        let typed = self.group_text.trim();
        let number: String = typed.chars().filter(char::is_ascii_digit).collect();
        let whole = (10..=15).contains(&number.len())
            && typed.chars().all(|letter| letter.is_ascii_digit() || " +-().".contains(letter));
        let tall = (ui.ctx().content_rect().height() - 320.0).clamp(160.0, 420.0);
        egui::ScrollArea::vertical().max_height(tall).min_scrolled_height(tall).auto_shrink([false, false]).show(
            ui,
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if whole {
                    group(ui, palette, |ui| {
                        let title = format!("Adicionar {}", format::pretty_digits(&number));
                        let line = Line {
                            icon: Some(Icon::Plus),
                            title: &title,
                            under: Some("O WhatsApp confere se o número tem conta."),
                            ..Line::default()
                        };
                        if row(ui, palette, &line, online.then_some(Icon::ChevronRight)).clicked() && online {
                            outcome = Outcome::Group(GroupChange::AddNumber(number.clone()));
                        }
                    });
                    ui.add_space(12.0);
                }
                if found.is_empty() {
                    if !whole {
                        ui.add_space(30.0);
                        ui.vertical_centered(|ui| {
                        let text = if typed.is_empty() {
                            "Todos com quem esta conta conversa já estão no grupo."
                        } else {
                            "Ninguém com esse nome nas conversas desta conta. Digite o número inteiro para adicionar."
                        };
                        ui.add(
                            egui::Label::new(RichText::new(text).font(fonts::regular(13.5)).color(palette.weak)).wrap(),
                        );
                    });
                    }
                    return;
                }
                group(ui, palette, |ui| {
                    for (index, person) in found.iter().enumerate() {
                        if index > 0 {
                            divider(ui, palette);
                        }
                        let look = Face {
                            key: person.jid.as_str(),
                            name: &person.name,
                            under: person.number.as_deref(),
                            under_ink: None,
                            tint: person.tint,
                            initials: &person.initials,
                        };
                        let click = person_row(
                            ui,
                            palette,
                            &look,
                            |ui| model.faces.borrow_mut().get(ui.ctx(), &tab.handle, &person.jid),
                            None,
                            online.then_some((Icon::Plus, accent, "Adicionar ao grupo")),
                        );
                        if click && online {
                            outcome = Outcome::Group(GroupChange::Add(vec![person.jid.clone()]));
                        }
                    }
                });
            },
        );
        outcome
    }

    /// The question before somebody is taken out of the group on screen.
    fn group_remove_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        let Some((card, tab)) = self.card_on_screen(model) else {
            return Outcome::Close;
        };
        let Some((jid, name)) = &self.removing else {
            return Outcome::Page(Page::Card);
        };
        let online = tab.link.is_online();
        heading(ui, palette, &format!("Remover {name} do grupo?"));
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "{name} sai de \"{}\" e deixa de receber as mensagens do grupo. Os outros participantes são \
                     avisados na conversa.",
                    card.title
                ))
                .font(fonts::regular(13.5))
                .color(palette.text),
            )
            .wrap(),
        );
        ui.add_space(8.0);
        hint(
            ui,
            palette,
            if online {
                "A pessoa pode ser adicionada de novo depois."
            } else {
                "Esta conta está desconectada: conecte-a para remover alguém."
            },
        );
        ui.add_space(14.0);
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            if primary(ui, "Remover", palette.alert, online).clicked() {
                outcome = Outcome::Group(GroupChange::Remove(vec![jid.clone()]));
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Page(Page::Card);
            }
        });
        outcome
    }

    /// The question before the chat on screen is deleted from this computer.
    fn delete_form(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
        let Some((card, tab)) = self.card_on_screen(model) else {
            return Outcome::Close;
        };
        let online = tab.link.is_online();
        heading(ui, palette, &format!("Apagar a conversa com \"{}\"?", card.title));
        ui.add_space(4.0);
        let counts = card.counts;
        let files = counts.pictures + counts.sounds + counts.documents;
        let holds = match files {
            _ if tab.profile.channel == Channel::Telegram && !card.jid.is_person() => {
                "Você sai daqui no Telegram, e a conversa e os arquivos dela são apagados deste computador.".to_owned()
            }
            _ if tab.profile.channel == Channel::Telegram => {
                "A conversa será apagada no Telegram, só para você, em todos os seus aparelhos, e neste computador, \
                 com os arquivos que ela tem."
                    .to_owned()
            }
            0 => "A conversa será apagada no WhatsApp, em todos os seus aparelhos, e neste Mac.".to_owned(),
            1 => "A conversa será apagada no WhatsApp, em todos os seus aparelhos, e neste Mac, com o arquivo que ela tem.".to_owned(),
            many => format!(
                "A conversa será apagada no WhatsApp, em todos os seus aparelhos, e neste Mac, com os {many} arquivos que ela tem."
            ),
        };
        ui.label(
            RichText::new(format!("{holds} Não dá para desfazer.")).font(fonts::regular(13.5)).color(palette.text),
        );
        ui.add_space(8.0);
        hint(
            ui,
            palette,
            if online {
                "Para a outra pessoa nada muda: ela continua com a conversa dela. O que você salvou em Downloads \
                 fica onde está."
            } else {
                "Esta conta está desconectada: conecte-a para apagar a conversa."
            },
        );
        ui.add_space(14.0);
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            if primary(ui, "Apagar conversa", palette.alert, online).clicked() {
                outcome = Outcome::DeleteChat;
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Page(Page::Card);
            }
        });
        outcome
    }

    fn settings_form(&mut self, ui: &mut Ui, model: &Model, tab: usize, palette: &Palette) -> Outcome {
        let Some(account) = model.tabs.get(tab) else {
            return Outcome::Close;
        };
        let accent = account_color(account.profile.color);
        let mut outcome = Outcome::Stay;
        heading(ui, palette, &format!("Configurações de {}", account.profile.label));
        hint(ui, palette, "O que está aqui fica no WhatsApp e vale em todos os aparelhos desta conta.");
        ui.add_space(8.0);

        let busy = account.settings_state == SettingsState::Asking;
        let Some(settings) = &account.settings else {
            let (text, again) = match account.settings_state {
                SettingsState::Unreachable => {
                    ("Não foi possível ler as configurações. A conta precisa estar conectada.", true)
                }
                _ => ("Lendo as configurações no WhatsApp…", false),
            };
            ui.add_space(18.0);
            ui.label(RichText::new(text).font(fonts::regular(14.0)).color(palette.weak));
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if again && primary(ui, "Tentar de novo", accent, true).clicked() {
                    outcome = Outcome::AskSettings(tab);
                }
                if secondary(ui, "Fechar").clicked() {
                    outcome = Outcome::Close;
                }
            });
            return outcome;
        };
        // The fields follow what the server tells, until the user writes in them.
        let told = (settings.name.clone(), settings.about.clone());
        if self.own_filled.as_ref() != Some(&told) {
            self.own_name = told.0.clone().unwrap_or_default();
            self.own_about = told.1.clone().unwrap_or_default();
            self.own_filled = Some(told);
        }
        let can = account.link.is_online() && !busy;
        let blocked = model.blocked_people(tab);

        let tall = (ui.ctx().content_rect().height() - 230.0).clamp(240.0, 560.0);
        egui::ScrollArea::vertical().max_height(tall).auto_shrink([false, true]).show(ui, |ui| {
            section(ui, palette, "Perfil");
            group(ui, palette, |ui| {
                let name = self.own_name.trim().to_owned();
                let changed = !name.is_empty() && Some(&name) != settings.name.as_ref();
                if field(ui, palette, "Nome", "Como as pessoas veem você", &mut self.own_name, 25, can && changed) {
                    outcome = Outcome::Setting(tab, SettingChange::Name(name));
                }
                divider(ui, palette);
                let about = self.own_about.trim().to_owned();
                let changed = about != settings.about.as_deref().unwrap_or_default();
                if field(ui, palette, "Recado", "Uma linha sobre você", &mut self.own_about, 139, can && changed) {
                    outcome = Outcome::Setting(tab, SettingChange::About(about));
                }
            });
            ui.add_space(12.0);

            section(ui, palette, "Conta comercial");
            group(ui, palette, |ui| {
                let line = Line {
                    title: "Catálogo de produtos",
                    under: Some("O que esta conta vende, como os clientes veem no perfil."),
                    ..Line::default()
                };
                if row(ui, palette, &line, Some(Icon::ChevronRight)).clicked() {
                    outcome = Outcome::Open(Open::Catalog(tab));
                }
            });
            ui.add_space(12.0);

            section(ui, palette, "Privacidade");
            group(ui, palette, |ui| {
                for (index, (kind, rule)) in settings.privacy.iter().copied().enumerate() {
                    if index > 0 {
                        divider(ui, palette);
                    }
                    let line = Line {
                        title: kind_title(kind),
                        under: Some(kind_about(kind)),
                        value: Some(rule_text(kind, rule)),
                        ..Line::default()
                    };
                    let response = row(ui, palette, &line, Some(Icon::ChevronDown));
                    super::menu::dropdown(&response, palette, super::menu::NARROW, |ui| {
                        for choice in kind.choices() {
                            if super::menu::choice(ui, palette, rule_text(kind, *choice), *choice == rule, can) {
                                if *choice != rule {
                                    outcome = Outcome::Setting(tab, SettingChange::Privacy(kind, *choice));
                                }
                                ui.close();
                            }
                        }
                    });
                }
                if settings.privacy.is_empty() {
                    let line = Line { title: "O WhatsApp não informou a privacidade desta conta.", ..Line::default() };
                    row(ui, palette, &line, None);
                }
            });
            if settings.privacy.iter().any(|(_, rule)| *rule == PrivacyRule::ContactsExcept) {
                ui.add_space(4.0);
                hint(ui, palette, "A lista de exceções de \"Meus contatos, exceto…\" só é editada no celular.");
            }
            ui.add_space(12.0);

            section(ui, palette, &format!("Bloqueados ({})", blocked.len()));
            group(ui, palette, |ui| {
                if blocked.is_empty() {
                    let line = Line {
                        title: "Ninguém bloqueado",
                        under: Some("Para bloquear alguém, abra a conversa e clique no nome, no alto."),
                        ..Line::default()
                    };
                    row(ui, palette, &line, None);
                }
                for (index, person) in blocked.iter().enumerate() {
                    if index > 0 {
                        divider(ui, palette);
                    }
                    let look = Face {
                        key: person.jid.as_str(),
                        name: &person.name,
                        under: person.number.as_deref(),
                        under_ink: None,
                        tint: person.tint,
                        initials: &person.initials,
                    };
                    let picture = |ui: &Ui| model.faces.borrow_mut().get(ui.ctx(), &account.handle, &person.face);
                    let action = can.then_some((Icon::Close, palette.alert, "Desbloquear"));
                    if person_row(ui, palette, &look, picture, None, action) {
                        outcome = Outcome::Setting(tab, SettingChange::Unblock(person.jid.clone()));
                    }
                }
            });
        });

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if secondary(ui, "Fechar").clicked() {
                outcome = Outcome::Close;
            }
            let state = if busy {
                "Falando com o WhatsApp…"
            } else if !account.link.is_online() {
                "Conta desconectada: nada pode ser mudado agora."
            } else {
                ""
            };
            ui.label(RichText::new(state).font(fonts::regular(12.5)).color(palette.weak));
        });
        outcome
    }

    /// What a company's account sells: its catalog on WhatsApp, to look at and to pass on.
    fn catalog_form(&mut self, ui: &mut Ui, model: &Model, tab: usize, palette: &Palette) -> Outcome {
        use zapspace_wa::CatalogRefusal;
        let Some(account) = model.tabs.get(tab) else {
            return Outcome::Close;
        };
        let accent = account_color(account.profile.color);
        let mut outcome = Outcome::Stay;
        heading(ui, palette, &format!("Catálogo de {}", account.profile.label));
        hint(
            ui,
            palette,
            "Os produtos desta conta no WhatsApp. Para mudar o catálogo, use o WhatsApp Business no celular.",
        );
        ui.add_space(8.0);

        let asking = account.catalog_state == CatalogState::Asking;
        let trouble = match account.catalog_state {
            CatalogState::Refused(CatalogRefusal::ConfirmOnPhone) => Some(
                "O WhatsApp pede que a conta seja confirmada no celular antes de mostrar o catálogo. Abra o WhatsApp \
                 Business no celular e tente de novo.",
            ),
            CatalogState::Refused(CatalogRefusal::NotAllowed) => {
                Some("O WhatsApp não mostrou um catálogo para esta conta. Só contas do WhatsApp Business têm catálogo.")
            }
            CatalogState::Refused(CatalogRefusal::Failed) => {
                Some("Não foi possível ler o catálogo agora. A conta precisa estar conectada.")
            }
            _ => None,
        };
        if account.catalog.is_empty() {
            let text = match (trouble, asking) {
                (Some(trouble), _) => trouble,
                (None, true) => "Lendo o catálogo no WhatsApp…",
                (None, false) => "Nenhum produto no catálogo desta conta.",
            };
            ui.add_space(18.0);
            ui.label(RichText::new(text).font(fonts::regular(14.0)).color(palette.weak));
            ui.add_space(18.0);
        } else {
            if let Some(trouble) = trouble {
                hint(ui, palette, trouble);
                ui.add_space(4.0);
            }
            section(ui, palette, &format!("Produtos ({})", account.catalog.len()));
            let tall = (ui.ctx().content_rect().height() - 250.0).clamp(220.0, 540.0);
            egui::ScrollArea::vertical().max_height(tall).auto_shrink([false, true]).show(ui, |ui| {
                group(ui, palette, |ui| {
                    for (index, item) in account.catalog.iter().enumerate() {
                        if index > 0 {
                            divider(ui, palette);
                        }
                        let face = self.catalog_faces.entry(item.id.clone()).or_insert_with(|| {
                            let name = format!("catalog-{tab}-{}", item.id);
                            super::media::small_texture(ui.ctx(), &name, item.picture.as_deref()?, 144)
                        });
                        match product_row(ui, palette, item, face.as_ref()) {
                            Some(ProductAct::Open(url)) => outcome = Outcome::OpenLink(url),
                            Some(ProductAct::Copy(url)) => ui.ctx().copy_text(url),
                            None => {}
                        }
                    }
                });
            });
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if secondary(ui, "Voltar").clicked() {
                outcome = Outcome::Open(Open::Settings(tab));
            }
            if primary(ui, "Atualizar", accent, !asking && account.link.is_online()).clicked() {
                outcome = Outcome::AskCatalog(tab);
            }
            let state = if asking && !account.catalog.is_empty() { "Lendo o catálogo…" } else { "" };
            ui.label(RichText::new(state).font(fonts::regular(12.5)).color(palette.weak));
        });
        outcome
    }

    fn edit_form(&mut self, ui: &mut Ui, model: &Model, tab: usize, palette: &Palette) -> Outcome {
        if tab >= model.tabs.len() {
            return Outcome::Close;
        }
        heading(ui, palette, "Editar conta");
        if model.tabs[tab].profile.channel == Channel::Telegram {
            hint(ui, palette, "O que se escolhe aqui só existe no ZapSpace. O Telegram não é avisado.");
        } else {
            hint(ui, palette, "O que se escolhe aqui só existe no ZapSpace. O WhatsApp não é avisado.");
        }
        ui.add_space(10.0);
        let name = self.name_field(ui, palette);
        self.color_field(ui, palette);
        let heard = self.chime_field(ui, palette);
        self.notify_field(ui, model, palette);
        self.transcribe_field(ui, model, palette);
        ui.add_space(8.0);
        let ready = !self.label.trim().is_empty();
        let enter = ui.input(|input| input.key_pressed(Key::Enter)) && name.lost_focus();
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            let accent = account_color(self.color);
            if primary(ui, "Salvar", accent, ready).clicked() || (enter && ready) {
                outcome = Outcome::Save(tab);
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Close;
            }
        });
        if let (Outcome::Stay, Some(chime)) = (&outcome, heard) {
            outcome = Outcome::Hear(chime);
        }
        outcome
    }

    fn remove_form(&mut self, ui: &mut Ui, model: &Model, tab: usize, palette: &Palette) -> Outcome {
        let Some(account) = model.tabs.get(tab) else {
            return Outcome::Close;
        };
        heading(ui, palette, &format!("Remover \"{}\"?", account.profile.label));
        ui.add_space(4.0);
        // An account of Telegram is not a phone's: what stays behind is a session, in Telegram.
        let (gone, also, needs) = if account.profile.channel == Channel::Telegram {
            (
                "As conversas desta conta guardadas neste computador serão apagadas. Elas continuam no Telegram.",
                "Encerrar também a sessão deste aplicativo no Telegram",
                "Precisa que a conta esteja conectada agora. Sem isso, a sessão continua na lista de dispositivos \
                 do Telegram.",
            )
        } else {
            (
                "As conversas deste número guardadas neste computador serão apagadas. \
                 As conversas continuam no celular.",
                "Desconectar também este aparelho no celular",
                "Precisa que o número esteja conectado agora. Sem isso, o aparelho continua na lista do celular.",
            )
        };
        ui.label(RichText::new(gone).font(fonts::regular(13.5)).color(palette.text));
        ui.add_space(8.0);
        ui.checkbox(&mut self.unlink, RichText::new(also).size(13.5));
        hint(ui, palette, needs);
        ui.add_space(14.0);
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            if primary(ui, "Remover", palette.alert, true).clicked() {
                outcome = Outcome::Remove(tab);
            }
            if secondary(ui, "Cancelar").clicked() {
                outcome = Outcome::Close;
            }
        });
        outcome
    }

    /// Why an account did not open, and the way to remove it: asked twice, since it throws
    /// away conversations nobody can look at first.
    fn broken_form(&mut self, ui: &mut Ui, model: &Model, index: usize, palette: &Palette) -> Outcome {
        let Some(account) = model.broken.get(index) else {
            return Outcome::Close;
        };
        heading(ui, palette, &format!("\"{}\" não abriu", account.label));
        ui.add_space(4.0);
        ui.label(RichText::new(&account.why).font(fonts::regular(13.5)).color(palette.text));
        ui.add_space(8.0);
        hint(
            ui,
            palette,
            "Nada foi apagado: as conversas desta conta continuam guardadas neste computador, e ela volta a \
             funcionar quando puder ser aberta.",
        );
        ui.add_space(8.0);
        ui.checkbox(
            &mut self.sure,
            RichText::new("Quero remover esta conta e apagar as conversas dela deste computador").size(13.5),
        );
        hint(ui, palette, "As conversas continuam no celular. O aparelho continua na lista do celular.");
        ui.add_space(14.0);
        let mut outcome = Outcome::Stay;
        ui.horizontal(|ui| {
            if primary(ui, "Remover conta", palette.alert, self.sure).clicked() {
                outcome = Outcome::RemoveBroken(index);
            }
            if secondary(ui, "Fechar").clicked() {
                outcome = Outcome::Close;
            }
        });
        outcome
    }

    fn name_field(&mut self, ui: &mut Ui, palette: &Palette) -> egui::Response {
        field_label(ui, palette, "Nome");
        let accent = account_color(self.color);
        let name = styled_field(
            ui,
            palette,
            accent,
            Icon::Person,
            egui::TextEdit::singleline(&mut self.label)
                .font(fonts::regular(14.5))
                .hint_text("Empresa, Pessoal, Loja…")
                .char_limit(24),
        );
        if std::mem::take(&mut self.focus_name) {
            name.request_focus();
        }
        ui.add_space(6.0);
        name
    }

    fn color_field(&mut self, ui: &mut Ui, palette: &Palette) {
        field_label(ui, palette, "Cor");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // A colour that is not one of the presets (set elsewhere) is kept as one more choice.
            let mut choices = ACCOUNT_COLORS.to_vec();
            if !choices.contains(&self.color) {
                choices.insert(0, self.color);
            }
            for color in choices {
                let fill = account_color(color);
                let (rect, response) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
                ui.painter().circle_filled(rect.center(), 13.0, fill);
                if color == self.color {
                    ui.painter().circle_stroke(rect.center(), 16.5, Stroke::new(2.0, palette.text));
                    paint_check(ui, rect, on_color(fill));
                }
                if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.color = color;
                }
            }
            self.wheel.swatch(ui, palette, self.color);
        });
        if self.wheel.is_open() {
            ui.add_space(6.0);
            self.wheel.show(ui, palette, &mut self.color);
            hint(
                ui,
                palette,
                "Arraste na roda para escolher a cor. O brilho se ajusta para as mensagens continuarem legíveis.",
            );
        }
        ui.add_space(6.0);
    }
}

impl Dialogs {
    /// Whether the messages that arrive for the account are told of: a banner and a sound.
    fn notify_field(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) {
        field_label(ui, palette, "Notificações");
        let accent = account_color(self.color);
        let about = if model.messages_silent {
            "Desligadas para todas as contas, em Contas."
        } else {
            "Desligado, chegam sem aviso do sistema e sem som."
        };
        egui::Frame::new().fill(palette.raised).corner_radius(14).inner_margin(egui::Margin::symmetric(14, 4)).show(
            ui,
            |ui| {
                switch_line(ui, palette, accent, "Avisar das mensagens desta conta", about, &mut self.notify);
            },
        );
        ui.add_space(6.0);
    }

    /// Whether the voice notes and audios that arrive for the account are written down by
    /// themselves. Nothing is shown where sounds cannot be written down at all.
    fn transcribe_field(&mut self, ui: &mut Ui, model: &Model, palette: &Palette) {
        if !model.scribe.can() {
            return;
        }
        field_label(ui, palette, "Transcrição de áudio");
        let accent = account_color(self.color);
        egui::Frame::new().fill(palette.raised).corner_radius(14).inner_margin(egui::Margin::symmetric(14, 4)).show(
            ui,
            |ui| {
                switch_line(
                    ui,
                    palette,
                    accent,
                    "Transcrever áudios ao chegar",
                    "Notas de voz e áudios viram texto, neste computador.",
                    &mut self.transcribe,
                );
            },
        );
        ui.add_space(6.0);
    }

    /// The sound of arriving messages: one choice for each, two rows of them. A click
    /// chooses it and plays it. Returns the sound to play, when one was clicked.
    fn chime_field(&mut self, ui: &mut Ui, palette: &Palette) -> Option<Chime> {
        ui.label(RichText::new("Som das notificações").font(fonts::medium(12.5)).color(palette.weak));
        let accent = account_color(self.color);
        let mut heard = None;
        let (gap, across) = (6.0, 4.0);
        let width = (ui.available_width() - gap * (across - 1.0)) / across;
        for row in Chime::ALL.chunks(across as usize) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &chime in row {
                    let (rect, response) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::RadioButton, true, chime == self.chime, chime.name())
                    });
                    let chosen = chime == self.chime;
                    let fill = if chosen {
                        accent.gamma_multiply(0.18)
                    } else if response.hovered() {
                        palette.hover
                    } else {
                        palette.raised
                    };
                    ui.painter().rect_filled(rect, 10.0, fill);
                    if chosen {
                        ui.painter().rect_stroke(rect, 10.0, Stroke::new(1.5, accent), egui::StrokeKind::Inside);
                    }
                    let icon = if chime == Chime::Silent { Icon::Muted } else { Icon::Bell };
                    let ink = if chosen { palette.text } else { palette.weak };
                    icons::draw(ui.painter(), pos2(rect.left() + 17.0, rect.center().y), 14.0, icon, ink);
                    ui.painter().text(
                        pos2(rect.left() + 31.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        chime.name(),
                        fonts::regular(13.0),
                        if chosen { palette.text } else { mix_text(palette) },
                    );
                    if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.chime = chime;
                        heard = Some(chime);
                    }
                }
            });
            ui.add_space(gap);
        }
        hint(ui, palette, "Toca quando chega mensagem para este número. Clique num som para ouvir.");
        ui.add_space(4.0);
        heard
    }
}

/// The words of a choice that is not the one chosen: a little softer than the rest.
fn mix_text(palette: &Palette) -> Color32 {
    crate::theme::mix(palette.weak, palette.text, 0.6)
}

/// A check mark inside a swatch.
fn paint_check(ui: &Ui, swatch: Rect, color: Color32) {
    let c = swatch.center();
    ui.painter().line(
        vec![pos2(c.x - 5.0, c.y + 0.5), pos2(c.x - 1.5, c.y + 4.0), pos2(c.x + 5.5, c.y - 3.5)],
        Stroke::new(2.2, color),
    );
}

/// One of the buttons under the name: a drawing over a word.
fn tile(ui: &mut Ui, palette: &Palette, width: f32, icon: Icon, label: &str, accent: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 64.0), Sense::click());
    let fill = if response.hovered() { palette.hover } else { palette.raised };
    ui.painter().rect_filled(rect, 14.0, fill);
    icons::draw(ui.painter(), pos2(rect.center().x, rect.top() + 23.0), 19.0, icon, accent);
    let at = pos2(rect.center().x, rect.top() + 46.0);
    paint::centered_line(ui.painter(), at, label, fonts::medium(12.5), palette.text, width - 10.0);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// What a group is, in the window that tells of it: its name and what it says about
/// itself, then everybody in it. Says what the user asked for, if anything.
fn group_lines(ui: &mut Ui, model: &Model, palette: &Palette, card: &ContactCard, tab: &AccountTab) -> Option<Outcome> {
    let mut outcome = None;
    let sheet = model.group_sheet(card.tab, &card.jid);
    let (online, busy) = (tab.link.is_online(), model.group_busy(card.tab, &card.jid));
    // Groups are changed from here on WhatsApp only, by an account that is connected and
    // has nothing else asked of this group.
    let here = tab.profile.channel == Channel::WhatsApp && online && !busy;
    let may = |allowed: fn(&GroupSheet) -> bool| here && sheet.is_some_and(allowed);
    if let Some((_, note)) = model.group_note.as_ref().filter(|(chat, _)| *chat == card.jid) {
        callout(ui, palette, Icon::Warning, note);
        ui.add_space(12.0);
    }

    group(ui, palette, |ui| {
        let line =
            Line { icon: Some(Icon::Pencil), title: "Nome do grupo", value: Some(&card.title), ..Line::default() };
        if row(ui, palette, &line, may(|group| group.may_edit).then_some(Icon::ChevronRight)).clicked() {
            outcome = Some(Outcome::Page(Page::GroupName));
        }
        divider(ui, palette);
        let about = match sheet {
            Some(group) => group.description.as_deref().unwrap_or("Sem descrição."),
            None if online => "Perguntando ao servidor…",
            None => "Conecte a conta para ver a descrição.",
        };
        let line = Line { icon: Some(Icon::File), title: "Descrição", under: Some(about), ..Line::default() };
        if row(ui, palette, &line, may(|group| group.may_edit).then_some(Icon::ChevronRight)).clicked() {
            outcome = Some(Outcome::Page(Page::GroupAbout));
        }
    });
    ui.add_space(12.0);

    let title = match sheet.map(|group| group.people.len()) {
        Some(1) => "1 participante".to_owned(),
        Some(many) => format!("{many} participantes"),
        None => "Participantes".to_owned(),
    };
    ui.horizontal(|ui| {
        section(ui, palette, &title);
        if busy {
            ui.add(egui::Spinner::new().size(12.0).color(palette.weak));
            ui.label(RichText::new("Aplicando no WhatsApp…").font(fonts::regular(12.5)).color(palette.weak));
        }
    });
    ui.add_space(4.0);
    group(ui, palette, |ui| {
        let Some(sheet) = sheet else {
            let text = if online {
                "Perguntando ao servidor quem está no grupo…"
            } else {
                "Conecte a conta para ver quem está no grupo."
            };
            row(ui, palette, &Line { icon: Some(Icon::Person), title: text, ..Line::default() }, None);
            return;
        };
        if may(|group| group.may_add) {
            let line = Line { icon: Some(Icon::Plus), title: "Adicionar participante", ..Line::default() };
            if row(ui, palette, &line, Some(Icon::ChevronRight)).clicked() {
                outcome = Some(Outcome::Page(Page::GroupAdd));
            }
            divider(ui, palette);
        }
        let removes = may(|group| group.admin);
        for (index, person) in sheet.people.iter().enumerate() {
            if index > 0 {
                divider(ui, palette);
            }
            let GroupPerson { name, number, tint, initials, .. } = person;
            let look = Face {
                key: person.jid.as_str(),
                name,
                under: number.as_deref(),
                under_ink: None,
                tint: *tint,
                initials,
            };
            let tag = person.admin.then_some("Admin");
            let action = (removes && !person.own).then_some((Icon::Close, palette.alert, "Remover do grupo"));
            let picture = |ui: &Ui| model.faces.borrow_mut().get(ui.ctx(), &tab.handle, &person.jid);
            if person_row(ui, palette, &look, picture, tag, action) {
                outcome = Some(Outcome::AskRemove(person.jid.clone(), name.clone()));
            }
        }
    });
    ui.add_space(12.0);

    // The community the group belongs to, with its other groups: one click away.
    if let Some((community, _)) = tab.community_of(&card.jid) {
        section(ui, palette, &format!("Comunidade {}", community.name.as_deref().unwrap_or("sem nome")));
        ui.add_space(4.0);
        group(ui, palette, |ui| {
            for (index, other) in community.groups.iter().enumerate() {
                if index > 0 {
                    divider(ui, palette);
                }
                let here = other.jid == card.jid;
                let known = tab.chats.iter().find(|row| row.chat.jid == other.jid);
                let title = known.map(|row| row.title.as_str()).or(other.name.as_deref()).unwrap_or("Grupo sem nome");
                let value = match (here, other.announcements) {
                    (true, _) => Some("Este grupo"),
                    (false, true) => Some("Grupo de avisos"),
                    (false, false) => None,
                };
                let icon = if other.announcements { Icon::Megaphone } else { Icon::Person };
                let line = Line { icon: Some(icon), title, value, ..Line::default() };
                let opens = !here && known.is_some();
                if row(ui, palette, &line, opens.then_some(Icon::ChevronRight)).clicked() && opens {
                    outcome = Some(Outcome::OpenChat(card.tab, other.jid.clone()));
                }
            }
        });
        ui.add_space(12.0);
    }
    outcome
}

/// The history of calls of an account, newest first: who, which way, how it ended, when
/// and for how long, with a button to call again.
fn calls_form(ui: &mut Ui, model: &Model, tab: usize, palette: &Palette) -> Outcome {
    let Some(account) = model.tabs.get(tab) else {
        return Outcome::Close;
    };
    let accent = account_color(account.profile.color);
    let caps = account.profile.channel.caps();
    let mut outcome = Outcome::Stay;
    heading(ui, palette, &format!("Ligações de {}", account.profile.label));
    let told = match account.profile.channel {
        Channel::Telegram => "As ligações recebidas e feitas por esta conta, como o Telegram as guarda.",
        _ => {
            "As ligações recebidas e feitas por esta conta, aqui e no celular. O que é anterior a este aparelho \
             vem do celular, quando ele manda."
        }
    };
    hint(ui, palette, told);
    ui.add_space(8.0);
    let calls = account.calls.as_deref().unwrap_or_default();
    if calls.is_empty() {
        let text = if account.link.is_online() {
            "Nenhuma ligação por enquanto."
        } else {
            "Nenhuma ligação guardada. Conecte a conta para buscar o histórico."
        };
        ui.add_space(18.0);
        ui.label(RichText::new(text).font(fonts::regular(14.0)).color(palette.weak));
        ui.add_space(18.0);
    } else {
        let missed = calls.iter().filter(|row| row.missed).count();
        let title = match (calls.len(), missed) {
            (1, _) => "1 ligação".to_owned(),
            (all, 0) => format!("{all} ligações"),
            (all, 1) => format!("{all} ligações · 1 perdida"),
            (all, missed) => format!("{all} ligações · {missed} perdidas"),
        };
        section(ui, palette, &title);
        ui.add_space(4.0);
        let online = account.link.is_online();
        let tall = (ui.ctx().content_rect().height() - 250.0).clamp(220.0, 540.0);
        egui::ScrollArea::vertical().max_height(tall).auto_shrink([false, true]).show(ui, |ui| {
            group(ui, palette, |ui| {
                for (index, row) in calls.iter().enumerate() {
                    if index > 0 {
                        divider(ui, palette);
                    }
                    let look = Face {
                        key: &row.call.id,
                        name: &row.name,
                        under: Some(&row.line),
                        under_ink: row.missed.then_some(palette.alert),
                        tint: row.tint,
                        initials: &row.initials,
                    };
                    let chat = &row.call.chat;
                    let may_call = online
                        && caps.calls
                        && (chat.is_person() || (chat.is_group() && caps.group_calls))
                        && model.talk.is_none();
                    let (icon, what) = if row.call.video {
                        (Icon::Camera, "Ligar de novo, com vídeo")
                    } else {
                        (Icon::Phone, "Ligar de novo")
                    };
                    let picture = |ui: &Ui| model.faces.borrow_mut().get(ui.ctx(), &account.handle, chat);
                    if person_row(ui, palette, &look, picture, None, may_call.then_some((icon, accent, what))) {
                        outcome = Outcome::CallBack(tab, chat.clone(), row.call.video);
                    }
                }
            });
        });
    }
    ui.add_space(10.0);
    if secondary(ui, "Fechar").clicked() {
        outcome = Outcome::Close;
    }
    outcome
}

/// Who a line of people shows.
struct Face<'a> {
    /// What tells this person from the others of the list: their address.
    key: &'a str,
    name: &'a str,
    /// The number, when the name is not it.
    under: Option<&'a str>,
    /// The colour of what is under the name, when it is not the weak one.
    under_ink: Option<Color32>,
    tint: usize,
    initials: &'a str,
}

/// A line of a card that shows a person: the face, the name, the number under it, a word
/// on the right, and a round button for what can be done to them (its drawing, its colour
/// under the pointer, what it does). Says whether the button was clicked.
///
/// `picture` gives the profile picture, when there is one ready; it is asked only for a
/// line that is on screen, so a group of hundreds does not read hundreds of pictures.
fn person_row(
    ui: &mut Ui,
    palette: &Palette,
    face: &Face<'_>,
    picture: impl FnOnce(&Ui) -> Option<egui::TextureId>,
    tag: Option<&str>,
    action: Option<(Icon, Color32, &str)>,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let painter = ui.painter().clone();
    let center = pos2(rect.left() + 18.0, rect.center().y);
    match picture(ui) {
        Some(texture) => paint::face(&painter, center, 18.0, texture),
        None => paint::avatar(&painter, center, 18.0, face.tint, face.initials),
    }
    let right = if action.is_some() { 40.0 } else { 0.0 };
    let tag = tag.map(|tag| painter.layout_no_wrap(tag.to_owned(), fonts::medium(11.5), palette.weak));
    let taken = tag.as_ref().map_or(0.0, |tag| tag.size().x + 26.0);
    let room = (rect.width() - 48.0 - right - taken).max(60.0);
    let name = paint::ellipsis_galley(&painter, face.name, fonts::medium(14.5), palette.text, room);
    let under = face.under.map(|under| {
        let ink = face.under_ink.unwrap_or(palette.weak);
        paint::ellipsis_galley(&painter, under, fonts::regular(12.5), ink, room)
    });
    let height = name.size().y + under.as_ref().map_or(0.0, |under| under.size().y + 2.0);
    let top = rect.center().y - height / 2.0;
    let name_height = name.size().y;
    painter.galley(pos2(rect.left() + 48.0, top), name, palette.text);
    if let Some(under) = under {
        painter.galley(
            pos2(rect.left() + 48.0, top + name_height + 2.0),
            under,
            face.under_ink.unwrap_or(palette.weak),
        );
    }
    if let Some(tag) = tag {
        let size = tag.size() + vec2(16.0, 8.0);
        let pill = Rect::from_min_size(pos2(rect.right() - right - size.x, rect.center().y - size.y / 2.0), size);
        painter.rect_filled(pill, size.y / 2.0, mix(palette.raised, palette.weak, 0.18));
        painter.galley(pill.min + vec2(8.0, 4.0), tag, palette.weak);
    }
    let Some((icon, ink, what)) = action else {
        return false;
    };
    let spot = Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(32.0, 32.0));
    let click = ui.interact(spot, egui::Id::unique(("person-act", face.key)), Sense::click());
    click.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, what));
    if click.hovered() {
        painter.circle_filled(spot.center(), 16.0, palette.hover);
    }
    icons::draw(&painter, spot.center(), 15.0, icon, if click.hovered() { ink } else { palette.weak });
    click.on_hover_text(what).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// The name of a part of a long window, over its card.
fn section(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(RichText::new(text).font(fonts::semibold(13.0)).color(palette.weak));
    ui.add_space(2.0);
}

/// A line of a card with something to write and the button that sends it. Says whether the
/// button was clicked (or Enter pressed in the field) while `ready`.
fn field(
    ui: &mut Ui,
    palette: &Palette,
    title: &str,
    hint_text: &str,
    text: &mut String,
    most: usize,
    ready: bool,
) -> bool {
    let mut asked = false;
    ui.add_space(8.0);
    ui.label(RichText::new(title).font(fonts::medium(12.5)).color(palette.weak));
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 96.0).max(120.0);
        let edit = egui::TextEdit::singleline(text)
            .hint_text(hint_text)
            .char_limit(most)
            .font(fonts::regular(14.5))
            .desired_width(width);
        let response = ui.add(edit);
        let enter = response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let button = egui::Button::new(RichText::new("Salvar").font(fonts::medium(13.0))).corner_radius(14);
        if (ui.add_enabled(ready, button).clicked() || enter) && ready {
            asked = true;
        }
    });
    ui.add_space(8.0);
    asked
}

/// A Telegram account of this window, whose application's values a new one can use.
fn telegram_account(model: &Model) -> Option<&AccountTab> {
    model.tabs.iter().find(|tab| tab.profile.channel == Channel::Telegram)
}

/// One of the kinds of account to add: the chosen one is ringed in the account's colour.
fn channel_tile(
    ui: &mut Ui,
    palette: &Palette,
    width: f32,
    channel: Channel,
    label: &str,
    accent: Color32,
    chosen: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 52.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, chosen, label));
    let fill = if chosen {
        palette.chip_fill(accent)
    } else if response.hovered() {
        palette.hover
    } else {
        palette.raised
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 14.0, fill);
    if chosen {
        painter.rect_stroke(rect, 14.0, Stroke::new(1.5, accent), egui::StrokeKind::Inside);
    }
    // The logo and the name side by side, in the middle of the button.
    let words = painter.layout_no_wrap(label.to_owned(), fonts::semibold(14.0), palette.text);
    let whole = 24.0 + 10.0 + words.size().x;
    let left = rect.center().x - whole / 2.0;
    super::brand::draw(painter, pos2(left + 12.0, rect.center().y), 24.0, channel);
    painter.galley(pos2(left + 34.0, rect.center().y - words.size().y / 2.0), words, palette.text);
    if chosen {
        // A tick in the corner: this one.
        let dot = pos2(rect.right() - 16.0, rect.top() + 16.0);
        painter.circle_filled(dot, 8.0, accent);
        icons::draw(painter, dot, 11.0, Icon::Check, on_color(accent));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn kind_title(kind: PrivacyKind) -> &'static str {
    match kind {
        PrivacyKind::LastSeen => "Visto por último",
        PrivacyKind::Online => "Online",
        PrivacyKind::Photo => "Foto do perfil",
        PrivacyKind::About => "Recado",
        PrivacyKind::Groups => "Grupos",
        PrivacyKind::ReadReceipts => "Confirmações de leitura",
        PrivacyKind::Calls => "Ligações",
    }
}

fn kind_about(kind: PrivacyKind) -> &'static str {
    match kind {
        PrivacyKind::LastSeen => "Quem vê quando você esteve no WhatsApp pela última vez.",
        PrivacyKind::Online => "Quem vê que você está no WhatsApp agora.",
        PrivacyKind::Photo => "Quem vê a sua foto.",
        PrivacyKind::About => "Quem vê o seu recado.",
        PrivacyKind::Groups => "Quem pode adicionar você a grupos.",
        PrivacyKind::ReadReceipts => "Sem elas, você também não vê quando leram.",
        PrivacyKind::Calls => "Ligações de números desconhecidos podem não tocar.",
    }
}

fn rule_text(kind: PrivacyKind, rule: PrivacyRule) -> &'static str {
    match (kind, rule) {
        (PrivacyKind::ReadReceipts, PrivacyRule::Everyone) => "Ativadas",
        (PrivacyKind::ReadReceipts, _) => "Desativadas",
        (PrivacyKind::Calls, PrivacyRule::Known) => "Silenciar desconhecidos",
        (_, PrivacyRule::Everyone) => "Todos",
        (_, PrivacyRule::Contacts) => "Meus contatos",
        (_, PrivacyRule::ContactsExcept) => "Meus contatos, exceto…",
        (_, PrivacyRule::Nobody) => "Ninguém",
        (_, PrivacyRule::SameAsLastSeen) => "Igual ao visto por último",
        (_, PrivacyRule::Known) => "Conhecidos",
    }
}

/// A card that holds a few lines about one subject.
fn group(ui: &mut Ui, palette: &Palette, lines: impl FnOnce(&mut Ui)) {
    egui::Frame::new().fill(palette.raised).corner_radius(14).inner_margin(egui::Margin::symmetric(16, 2)).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            lines(ui);
        },
    );
}

/// The hairline between two lines of a card.
fn divider(ui: &mut Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, palette.weak.gamma_multiply(0.22));
}

/// What one line of a card says.
#[derive(Default)]
struct Line<'a> {
    icon: Option<Icon>,
    title: &'a str,
    /// A smaller line under the title; it wraps.
    under: Option<&'a str>,
    /// What is on the right, in a weaker colour.
    value: Option<&'a str>,
    /// The title is the subject of the card, not a label.
    big: bool,
}

/// What was asked of a product in a catalog.
enum ProductAct {
    /// See it where anybody sees it.
    Open(String),
    /// Take its address, to send to somebody.
    Copy(String),
}

/// A product of a catalog: its picture, its name, what it costs and what is said of it.
/// One with an address opens when clicked, and has a button that copies the address.
fn product_row(
    ui: &mut Ui,
    palette: &Palette,
    item: &zapspace_wa::CatalogItem,
    face: Option<&egui::TextureHandle>,
) -> Option<ProductAct> {
    let sense = if item.url.is_some() { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), sense);
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let painter = ui.painter().clone();
    let frame = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(56.0, 56.0));
    match face {
        Some(texture) => {
            // The middle of the picture, as wide as it is tall.
            let size = texture.resolution_vec2();
            let (wide, tall) = if size.x > size.y { (size.y / size.x, 1.0) } else { (1.0, size.x / size.y) };
            let uv = Rect::from_center_size(pos2(0.5, 0.5), vec2(wide, tall));
            paint::picture(&painter, frame, 10, texture.id(), uv, Color32::WHITE);
        }
        None => {
            painter.rect_filled(frame, 10, mix(palette.raised, palette.weak, 0.16));
            icons::draw(&painter, frame.center(), 22.0, Icon::Photo, palette.weak);
        }
    }

    let right = if item.url.is_some() { 40.0 } else { 0.0 };
    let tag = match (item.hidden, item.sold_out) {
        (true, _) => Some("Oculto"),
        (false, true) => Some("Esgotado"),
        (false, false) => None,
    };
    let tag = tag.map(|tag| painter.layout_no_wrap(tag.to_owned(), fonts::medium(11.5), palette.weak));
    let taken = tag.as_ref().map_or(0.0, |tag| tag.size().x + 26.0);
    let left = rect.left() + 70.0;
    let room = (rect.right() - left - right - taken).max(60.0);
    let name = paint::ellipsis_galley(&painter, &item.name, fonts::medium(14.5), palette.text, room);
    let price = item
        .price
        .as_deref()
        .map(|price| painter.layout_no_wrap(price.to_owned(), fonts::semibold(13.0), palette.text));
    let about = item
        .description
        .as_deref()
        .map(|about| about.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|about| paint::ellipsis_galley(&painter, &about, fonts::regular(12.5), palette.weak, room));
    let lines = [Some(name), price, about];
    let height: f32 = lines.iter().flatten().map(|line| line.size().y + 2.0).sum::<f32>() - 2.0;
    let mut top = rect.center().y - height / 2.0;
    for line in lines.into_iter().flatten() {
        let tall = line.size().y;
        painter.galley(pos2(left, top), line, palette.text);
        top += tall + 2.0;
    }
    if let Some(tag) = tag {
        let size = tag.size() + vec2(16.0, 8.0);
        let pill = Rect::from_min_size(pos2(rect.right() - right - size.x, rect.center().y - size.y / 2.0), size);
        painter.rect_filled(pill, size.y / 2.0, mix(palette.raised, palette.weak, 0.18));
        painter.galley(pill.min + vec2(8.0, 4.0), tag, palette.weak);
    }

    let url = item.url.as_ref()?;
    let spot = Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(32.0, 32.0));
    let copy = ui.interact(spot, egui::Id::unique(("product-copy", &item.id)), Sense::click());
    copy.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Copiar o link do produto"));
    if copy.hovered() {
        painter.circle_filled(spot.center(), 16.0, palette.hover);
    }
    icons::draw(&painter, spot.center(), 15.0, Icon::Copy, if copy.hovered() { palette.text } else { palette.weak });
    if copy.on_hover_text("Copiar o link do produto").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        return Some(ProductAct::Copy(url.clone()));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked().then(|| ProductAct::Open(url.clone()))
}

/// A line of a card. With `more`, it is something to click, and the drawing says so.
fn row(ui: &mut Ui, palette: &Palette, line: &Line<'_>, more: Option<Icon>) -> egui::Response {
    let width = ui.available_width();
    let left = if line.icon.is_some() { 40.0 } else { 0.0 };
    let right = if more.is_some() { 26.0 } else { 0.0 };
    let title_font = if line.big { fonts::semibold(16.5) } else { fonts::medium(14.5) };
    let painter = ui.painter().clone();
    let value = line.value.map(|value| {
        paint::ellipsis_galley(&painter, value, fonts::regular(14.0), palette.weak, (width - left - right) * 0.55)
    });
    let taken = value.as_ref().map_or(0.0, |value| value.size().x + 12.0);
    let room = (width - left - right - taken).max(60.0);
    let title = paint::ellipsis_galley(&painter, line.title, title_font, palette.text, room);
    let under = line
        .under
        .map(|under| painter.layout(under.to_owned(), fonts::regular(12.5), palette.weak, width - left - right));
    let text_height = title.size().y + under.as_ref().map_or(0.0, |under| under.size().y + 3.0);
    let height = (text_height + 26.0).max(50.0);
    let sense = if more.is_some() { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    if let Some(icon) = line.icon {
        icons::draw(&painter, pos2(rect.left() + 12.0, rect.center().y), 19.0, icon, palette.text);
    }
    let top = rect.center().y - text_height / 2.0;
    let title_height = title.size().y;
    painter.galley(pos2(rect.left() + left, top), title, palette.text);
    if let Some(under) = under {
        painter.galley(pos2(rect.left() + left, top + title_height + 3.0), under, palette.weak);
    }
    if let Some(value) = value {
        let at = pos2(rect.right() - right - value.size().x, rect.center().y - value.size().y / 2.0);
        painter.galley(at, value, palette.weak);
    }
    if let Some(more) = more {
        let color = if response.hovered() { palette.text } else { palette.weak };
        icons::draw(&painter, pos2(rect.right() - 9.0, rect.center().y), 15.0, more, color);
        return response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    response
}

pub(super) fn heading(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(RichText::new(text).font(fonts::bold(20.0)).color(palette.text));
}

pub(super) fn hint(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(RichText::new(text).font(fonts::regular(12.5)).color(palette.weak));
}

/// The button that does what the window is for.
pub(super) fn primary(ui: &mut Ui, label: &str, fill: Color32, enabled: bool) -> egui::Response {
    let button = egui::Button::new(RichText::new(label).font(fonts::semibold(14.0)).color(on_color(fill)))
        .fill(fill)
        .corner_radius(18)
        .min_size(vec2(112.0, 36.0));
    ui.add_enabled(enabled, button).on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn secondary(ui: &mut Ui, label: &str) -> egui::Response {
    let button =
        egui::Button::new(RichText::new(label).font(fonts::medium(14.0))).corner_radius(18).min_size(vec2(96.0, 36.0));
    ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The small title over a field.
fn field_label(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.label(RichText::new(text).font(fonts::medium(12.5)).color(palette.weak));
}

/// A field to write in, in the look of the window: a rounded box with a drawing before the
/// words, ringed in `accent` while it has the cursor.
fn styled_field(
    ui: &mut Ui,
    palette: &Palette,
    accent: Color32,
    icon: Icon,
    edit: egui::TextEdit<'_>,
) -> egui::Response {
    let shown = egui::Frame::new()
        .fill(palette.raised)
        .corner_radius(12)
        .inner_margin(egui::Margin { left: 12, right: 8, top: 3, bottom: 3 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (mark, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                let field = ui.add(edit.frame(egui::Frame::NONE).desired_width(f32::INFINITY).margin(vec2(4.0, 8.0)));
                (mark, field)
            })
            .inner
        });
    let (mark, field) = shown.inner;
    let focused = field.has_focus();
    icons::draw(ui.painter(), mark.center(), 16.0, icon, if focused { accent } else { palette.weak });
    let ring = if focused {
        Stroke::new(1.5, accent)
    } else if shown.response.hovered() || field.hovered() {
        Stroke::new(1.0, palette.line)
    } else {
        Stroke::NONE
    };
    ui.painter().rect_stroke(shown.response.rect, 12.0, ring, egui::StrokeKind::Inside);
    field
}

/// A note in a card of its own, after a drawing: what to know before going on.
fn callout(ui: &mut Ui, palette: &Palette, icon: Icon, text: &str) {
    egui::Frame::new()
        .fill(crate::theme::mix(palette.panel, palette.raised, 0.6))
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                icons::draw_at(ui, 16.0, icon, palette.weak);
                ui.add(egui::Label::new(RichText::new(text).font(fonts::regular(12.5)).color(palette.weak)).wrap());
            });
        });
}

/// The window about the model the recognizer reads: the question before it is brought,
/// how far the bringing is, and what went wrong with it.
fn speech_form(ui: &mut Ui, model: &Model, palette: &Palette) -> Outcome {
    use crate::speech::{self, Stage};

    let size = crate::update::megabytes(speech::SIZE);
    let words = |ui: &mut Ui, text: &str| {
        ui.add(egui::Label::new(RichText::new(text).font(fonts::regular(13.5)).color(palette.text)).wrap());
    };
    let mut outcome = Outcome::Stay;
    match &model.speech {
        Stage::Quiet => return Outcome::Close,
        Stage::Asked => {
            heading(ui, palette, "Baixar o modelo de fala?");
            ui.add_space(4.0);
            words(
                ui,
                "Neste computador, quem transcreve os áudios é o próprio ZapSpace, com um modelo de \
                 reconhecimento de fala que é baixado uma única vez.",
            );
            ui.add_space(8.0);
            callout(
                ui,
                palette,
                Icon::Download,
                &format!("{size}, de {} (modelo Whisper, de código aberto).", speech::HOST),
            );
            ui.add_space(6.0);
            callout(
                ui,
                palette,
                Icon::Lock,
                "Depois disso a transcrição acontece toda aqui: nenhum áudio e nenhum texto saem do computador.",
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if primary(ui, "Baixar", palette.accent, true).clicked() {
                    outcome = Outcome::BringSpeech;
                }
                if secondary(ui, "Agora não").clicked() {
                    outcome = Outcome::Close;
                }
            });
        }
        Stage::Bringing(bringing) => {
            heading(ui, palette, "Baixando o modelo de fala");
            ui.add_space(4.0);
            words(ui, "Os áudios que você pediu são transcritos assim que ele chegar.");
            ui.add_space(12.0);
            let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
            ui.painter().rect_filled(track, 3.0, mix(palette.raised, palette.weak, 0.35));
            let mut arrived = track;
            arrived.set_width((track.width() * bringing.fraction()).max(6.0));
            ui.painter().rect_filled(arrived, 3.0, palette.accent);
            ui.add_space(6.0);
            hint(ui, palette, &format!("{} de {size}", crate::update::megabytes(bringing.done())));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if secondary(ui, "Continuar em segundo plano").clicked() {
                    outcome = Outcome::Close;
                }
                if secondary(ui, "Cancelar").clicked() {
                    outcome = Outcome::CancelSpeech;
                }
            });
            // The line moves while the window is looked at.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
        }
        Stage::Failed(trouble) => {
            heading(ui, palette, "O modelo de fala não foi baixado");
            ui.add_space(4.0);
            words(ui, trouble.text());
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if primary(ui, "Tentar de novo", palette.accent, true).clicked() {
                    outcome = Outcome::BringSpeech;
                }
                if secondary(ui, "Fechar").clicked() {
                    outcome = Outcome::Close;
                }
            });
        }
    }
    outcome
}

/// How the account will look: its tile, its name and its service, in a card of its colour.
fn account_preview(ui: &mut Ui, palette: &Palette, label: &str, color: Rgb, channel: Channel, about: &str) {
    let fill = account_color(color);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 16.0, crate::theme::mix(palette.panel, fill, if palette.dark { 0.16 } else { 0.12 }));
    painter.rect_stroke(rect, 16.0, Stroke::new(1.0, fill.gamma_multiply(0.45)), egui::StrokeKind::Inside);
    let tile = Rect::from_center_size(pos2(rect.left() + 40.0, rect.center().y), vec2(46.0, 46.0));
    let name = if label.trim().is_empty() { "Sem nome" } else { label.trim() };
    paint::tile(painter, tile, 14.0, fill, &format::first_letter(name), on_color(fill));
    let mark = tile.left_bottom() + vec2(3.0, -3.0);
    painter.circle_filled(mark, 9.0, palette.panel);
    super::brand::draw(painter, mark, 14.0, channel);
    let left = tile.right() + 14.0;
    let room = rect.right() - left - 16.0;
    paint::ellipsized(painter, pos2(left, rect.center().y - 10.0), name, fonts::semibold(16.0), palette.text, room);
    paint::ellipsized(painter, pos2(left, rect.center().y + 12.0), about, fonts::regular(12.5), palette.weak, room);
}

/// A round button with a drawing and no words: what it does is said when the pointer is over it.
fn icon_button(ui: &mut Ui, palette: &Palette, icon: Icon, ink: Color32, what: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, what));
    if response.hovered() {
        ui.painter().circle_filled(rect.center(), 17.0, palette.hover);
    }
    icons::draw(ui.painter(), rect.center(), 18.0, icon, ink);
    response.on_hover_text(what).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A quiet button: a drawing and a word, filled only under the pointer.
fn quiet_button(ui: &mut Ui, palette: &Palette, icon: Icon, label: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), fonts::medium(13.0), palette.weak);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 44.0, 34.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let ink = if response.hovered() { palette.text } else { palette.weak };
    if response.hovered() {
        ui.painter().rect_filled(rect, 17.0, palette.hover);
    }
    icons::draw(ui.painter(), pos2(rect.left() + 18.0, rect.center().y), 14.0, icon, ink);
    ui.painter().galley(pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0), galley, ink);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Shows a form that may be taller than the window is: it scrolls where it does not fit,
/// and is as it would be without this where it does.
fn fitted<R>(ui: &mut Ui, form: impl FnOnce(&mut Ui) -> R) -> R {
    // The window's own margins, and some air above and below it.
    let room = (ui.ctx().content_rect().height() - 100.0).max(200.0);
    egui::ScrollArea::vertical()
        .max_height(room)
        .min_scrolled_height(room)
        .auto_shrink([false, true])
        .show(ui, form)
        .inner
}

/// A switch that slides on and off, with what it is about at its left.
fn switch_line(ui: &mut Ui, palette: &Palette, accent: Color32, title: &str, about: &str, on: &mut bool) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 52.0), Sense::click());
    let ticked = *on;
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, ticked, title));
    if response.clicked() {
        *on = !*on;
    }
    let painter = ui.painter();
    let track = Rect::from_center_size(pos2(rect.right() - 24.0, rect.center().y), vec2(40.0, 22.0));
    let t = ui.ctx().animate_bool(response.id, *on);
    // Off, the track is a grey that shows on the card it lies on, in every theme.
    let off = crate::theme::mix(palette.raised, palette.weak, 0.35);
    let fill = crate::theme::mix(off, accent, t);
    painter.rect_filled(track, 11.0, fill);
    let knob = pos2(track.left() + 11.0 + t * 18.0, track.center().y);
    painter.circle_filled(knob, 8.5, if t > 0.5 { on_color(accent) } else { palette.panel });
    let room = track.left() - rect.left() - 16.0;
    paint::ellipsized(
        painter,
        pos2(rect.left(), rect.center().y - 9.0),
        title,
        fonts::medium(14.0),
        palette.text,
        room,
    );
    paint::ellipsized(
        painter,
        pos2(rect.left(), rect.center().y + 11.0),
        about,
        fonts::regular(12.0),
        palette.weak,
        room,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
}

/// The line over the buttons at the foot of a window.
fn foot_rule(ui: &mut Ui, palette: &Palette) {
    ui.add_space(14.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment([rect.left_center(), rect.right_center()], Stroke::new(1.0, palette.line));
    ui.add_space(14.0);
}

// ---------------------------------------------------------------------------
// The list of accounts
// ---------------------------------------------------------------------------

fn manage_list(ui: &mut Ui, model: &Model, palette: &Palette, update_asked: &mut bool) -> Outcome {
    let mut outcome = Outcome::Stay;
    heading(ui, palette, "Contas");
    hint(ui, palette, "Os números vinculados a este ZapSpace. Cada um tem a sua cor, em todo lugar.");
    ui.add_space(12.0);
    if model.tabs.is_empty() {
        callout(
            ui,
            palette,
            Icon::Info,
            "Nenhuma conta vinculada ainda. Adicione um número do WhatsApp ou uma conta do Telegram.",
        );
    }
    for (index, tab) in model.tabs.iter().enumerate() {
        if let Some(chosen) = account_line(ui, index, tab, palette) {
            outcome = chosen;
        }
        ui.add_space(8.0);
    }
    ui.add_space(8.0);
    field_label(ui, palette, "Mensagens");
    // For every number at once; one number is left quiet in its own menu, or where it is edited.
    let mut told = !model.messages_silent;
    egui::Frame::new().fill(palette.raised).corner_radius(14).inner_margin(egui::Margin::symmetric(14, 4)).show(
        ui,
        |ui| {
            switch_line(
                ui,
                palette,
                palette.accent,
                "Avisar quando chegar mensagem",
                "Desligado, nenhuma conta mostra aviso do sistema nem toca som.",
                &mut told,
            );
        },
    );
    if told == model.messages_silent {
        outcome = Outcome::SilentMessages(!told);
    }
    ui.add_space(8.0);
    field_label(ui, palette, "Ligações");
    // For a meeting: calls still show, in a band and a banner, without a sound.
    let mut ring = !model.calls_silent;
    egui::Frame::new().fill(palette.raised).corner_radius(14).inner_margin(egui::Margin::symmetric(14, 4)).show(
        ui,
        |ui| {
            switch_line(
                ui,
                palette,
                palette.accent,
                "Tocar quando alguém ligar",
                "Desligado, a ligação aparece no topo da janela e no aviso do sistema, sem som.",
                &mut ring,
            );
        },
    );
    if ring == model.calls_silent {
        outcome = Outcome::SilentCalls(!ring);
    }
    foot_rule(ui, palette);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(concat!("ZapSpace ", env!("CARGO_PKG_VERSION")))
                .font(fonts::regular(12.5))
                .color(palette.weak),
        );
        // The answer comes in a band at the top of the window: this one gets out of its way.
        let asked = quiet_button(ui, palette, Icon::Rotate, "Procurar atualização")
            .on_hover_text("Confere agora se saiu uma versão mais nova do ZapSpace")
            .clicked();
        if asked {
            *update_asked = true;
            outcome = Outcome::Close;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary(ui, "Adicionar conta", palette.accent, true).clicked() {
                outcome = Outcome::Open(Open::Add);
            }
            if secondary(ui, "Fechar").clicked() {
                outcome = Outcome::Close;
            }
        });
    });
    outcome
}

/// One account in the list: a card with its tile and service, its name, its state and number,
/// and round buttons that act on it.
fn account_line(ui: &mut Ui, index: usize, tab: &AccountTab, palette: &Palette) -> Option<Outcome> {
    let (rect, card) = ui.allocate_exact_size(vec2(ui.available_width(), 68.0), Sense::hover());
    let color = account_color(tab.profile.color);
    let painter = ui.painter();
    let fill = if card.hovered() { crate::theme::mix(palette.raised, palette.hover, 0.5) } else { palette.raised };
    painter.rect_filled(rect, 14.0, fill);
    // A strip of the account's colour at the left edge.
    let strip = Rect::from_min_max(rect.left_top() + vec2(0.0, 14.0), pos2(rect.left() + 3.0, rect.bottom() - 14.0));
    painter.rect_filled(strip, 2.0, color);
    let mark = Rect::from_center_size(pos2(rect.left() + 36.0, rect.center().y), vec2(42.0, 42.0));
    paint::tile(painter, mark, 13.0, color, &format::first_letter(&tab.profile.label), on_color(color));
    let corner = mark.left_bottom() + vec2(3.0, -3.0);
    painter.circle_filled(corner, 8.5, fill);
    super::brand::draw(painter, corner, 13.0, tab.profile.channel);

    /// What a button of the line does.
    #[derive(Clone, Copy)]
    enum Act {
        Remove,
        Toggle,
        Edit,
        Settings,
    }
    let running =
        !matches!(tab.link, LinkState::Stopped | LinkState::LoggedOut | LinkState::NotLinked | LinkState::Blocked(_));
    let (toggle_icon, toggle) =
        if running { (Icon::Pause, "Pausar (deixa de receber)") } else { (Icon::Play, "Conectar") };
    let mut chosen = None;
    let buttons = [
        (Icon::Trash, palette.alert, "Remover conta…", Act::Remove),
        (toggle_icon, palette.text, toggle, Act::Toggle),
        (Icon::Pencil, palette.text, "Editar nome, cor e som", Act::Edit),
        (Icon::Gear, palette.text, "Configurações", Act::Settings),
    ];
    let mut right = rect.right() - 10.0;
    for (icon, ink, what, act) in buttons {
        let button = Rect::from_center_size(pos2(right - 17.0, rect.center().y), vec2(34.0, 34.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button).id_salt(("account_action", index, what)));
        if icon_button(&mut child, palette, icon, ink, what).clicked() {
            match act {
                Act::Remove => chosen = Some(Outcome::Open(Open::Remove(index))),
                Act::Edit => chosen = Some(Outcome::Open(Open::Edit(index))),
                Act::Settings => chosen = Some(Outcome::Open(Open::Settings(index))),
                Act::Toggle if running => tab.handle.stop(),
                Act::Toggle => tab.handle.start(None),
            }
        }
        right = button.left() - 2.0;
    }
    // The name, and under it the state in a small pill and the number.
    let text_left = mark.right() + 14.0;
    let room = (right - 10.0 - text_left).max(60.0);
    let painter = ui.painter();
    paint::ellipsized(
        painter,
        pos2(text_left, rect.center().y - 11.0),
        &tab.profile.label,
        fonts::semibold(15.0),
        palette.text,
        room,
    );
    let state = rail::state_color(&tab.link, palette);
    let words = painter.layout_no_wrap(
        format::status_label(tab.profile.channel, &tab.link).to_owned(),
        fonts::medium(11.5),
        palette.text,
    );
    let pill_width = (words.size().x + 26.0).min(room);
    let pill = Rect::from_min_size(pos2(text_left, rect.center().y + 3.0), vec2(pill_width, 20.0));
    painter.rect_filled(pill, 10.0, state.gamma_multiply(0.16));
    painter.circle_filled(pos2(pill.left() + 9.0, pill.center().y), 3.5, state);
    let words_room = pill.width() - 20.0;
    let status = format::status_label(tab.profile.channel, &tab.link);
    paint::ellipsized(
        painter,
        pos2(pill.left() + 17.0, pill.center().y),
        status,
        fonts::medium(11.5),
        palette.text,
        words_room,
    );
    if let Some(phone) = tab.profile.phone.as_deref() {
        let left = pill.right() + 8.0;
        if right - 10.0 - left > 40.0 {
            paint::ellipsized(
                painter,
                pos2(left, pill.center().y),
                &format::pretty_digits(phone),
                fonts::regular(12.0),
                palette.weak,
                right - 10.0 - left,
            );
        }
    }
    chosen
}

/// The longest name a folder may have: what Telegram takes, and elsewhere.
const TELEGRAM_FOLDER_NAME: usize = 12;
const FOLDER_NAME: usize = 25;

/// Says that the account is not connected, when it is not: nothing about its folders can change.
fn offline_line(ui: &mut Ui, palette: &Palette, account: &AccountTab, online: bool) {
    if !online {
        ui.label(
            RichText::new(format!("\"{}\" não está conectada agora.", account.profile.label))
                .color(palette.warning_text)
                .size(12.0),
        );
    }
}
