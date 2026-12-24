//! The conversation: header, messages and the box to write in.
//!
//! The messages are drawn by hand and only the ones on screen are laid out and
//! painted. Every loaded row is measured once, when it arrives or when the
//! window changes width, so the scroll bar is exact and loading older messages
//! never makes the text jump under the reader's eyes.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Galley, Key, KeyboardShortcut, Layout, Margin, Modifiers, Painter,
    Rect, Role, Sense, Shape, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use zapspace_core::Problem;
use zapspace_model::{
    AccountId, Capabilities, Channel, ChatFlags, DeliveryStatus, Jid, LinkState, MediaPart, Message, MessageId,
    MessageKind, Timestamp,
};
use zapspace_wa::Sponsored;

use super::extras;
use super::icons::{self, Icon};
use super::linkcard;
use super::markbox;
use super::media::{self, Movers, Previews, Thumbs};
use super::menu;
use super::paint;
use crate::dress::{self, Tap};
use crate::fonts;
use crate::format;
use crate::open::{Busy, Opened, Want};
use crate::record::{Recorder, Recording, Review};
use crate::service;
use crate::state::{Find, Instead, Model, OlderLine, Person};
use crate::theme::{AVATARS, Palette, account_color, mix, on_color};
use crate::thread::{Album, AlbumHead, Change, Row, Thread};

/// Space between a bubble and the edge of the conversation.
const MARGIN: f32 = 20.0;
const PAD_X: f32 = 12.0;
const PAD_TOP: f32 = 7.0;
const PAD_BOTTOM: f32 = 6.0;
/// Room above the first bubble of a run, and above the others.
const GAP_RUN: f32 = 10.0;
const GAP_INSIDE: f32 = 2.0;
const DAY_HEIGHT: f32 = 42.0;
const LIST_PAD: f32 = 12.0;
/// How close to the first loaded message the reader gets before the next page is read.
const LOAD_AHEAD: f32 = 400.0;
const RADIUS: u8 = 12;
/// How far the tail of the first bubble of a run sticks out.
const TAIL: f32 = 7.0;

/// The room between the name of the sender and a picture under it.
const ABOVE_PICTURE: f32 = 3.0;

const BODY: f32 = 14.5;
const SMALL: f32 = 11.0;
/// The room the delivery mark takes at the end of the time.
const MARK: f32 = 20.0;
/// The room the eye takes before the number of people who saw a post, and after it.
const VIEWS_MARK: f32 = 26.0;

/// What the conversation remembers between frames.
#[derive(Default)]
pub struct View {
    /// The signs that dress the words of the text box: what was read of them, and what is selected.
    signs: markbox::Signs,
    key: Option<(AccountId, Jid)>,
    /// The bubble width the row heights were measured for.
    wrap: f32,
    /// Go to the newest message on the next frame.
    stick: bool,
    /// Rows added at the start since the last frame; the scroll position is moved by their height.
    prepended: usize,
    offset: f32,
    at_bottom: bool,
    /// Messages that arrived while the reader was up in the history.
    unseen: usize,
    /// Put the cursor in the composer on the next frame.
    pub focus_composer: bool,
    /// Go to the oldest loaded message on the next frame.
    jump_top: bool,
    /// Put the cursor in the box of the search inside the chat on the next frame.
    focus_find: bool,
    /// The first message in view last frame, to notice when the text moves.
    first_seen: Option<i64>,
    /// The preview pictures of the photos and videos on screen.
    pub(super) thumbs: Thumbs,
    pub(super) movers: Movers,
    /// One of the photos drawn together whose sheet, with all of them, is open.
    pub album: Option<MessageId>,
    /// Where the sticker button was drawn this frame: the panel opens from it.
    pub sticker_button: Option<Rect>,
    /// The voice note being recorded for this chat. Leaving the chat throws it away: a
    /// recording never follows the user into another conversation.
    recorder: Option<Recorder>,
    /// The voice note that was stopped, to be heard before it is sent.
    review: Option<Review>,
    /// The voice note on the way goes to be heard a single time.
    voice_once: bool,
    /// Make a voice up instead of opening the microphone (the scripted demo).
    pretend_microphone: bool,
    /// A sheet a message asked for, until the window opens it.
    pub asked: Option<Asked>,
    /// The list of people open over the box, while an "@" word is being written in a group.
    point: Option<Pointing>,
    /// The "@" whose list the user closed: it stays closed while that word is written.
    point_closed: Option<usize>,
    /// Where the cursor goes on the next frame, in characters: after a name just written.
    point_cursor: Option<usize>,
    /// The message being pulled to the right, to answer it.
    swipe: Swipe,
    /// The command of a program the keys are on, in the list open over the box.
    command_chosen: usize,
    /// The user closed the list of commands: it stays closed while this "/" is written.
    command_closed: bool,
    /// The page of the address in the box, as it is drawn over it.
    page: Option<PageStrip>,
}

/// What is shown of the page that goes with the message being written: copied once from
/// what was brought, with its picture as a texture, until another page takes its place.
struct PageStrip {
    /// The asking that brought it: another page has another number.
    serial: u64,
    title: String,
    line: Option<String>,
    address: String,
    picture: Option<egui::TextureHandle>,
}

/// A message pulled to the right is answered: with the mouse held down on it, or with two
/// fingers on the trackpad.
#[derive(Default)]
struct Swipe {
    row: Option<i64>,
    /// How far it has been pulled, in points.
    pull: f32,
    /// What the trackpad has added up, and when it last moved.
    wheel: f32,
    wheel_at: f64,
    /// The trackpad goes on by itself after the fingers leave: nothing is heard until then.
    rest_until: f64,
}

/// How far a message follows the pull, and from where letting go answers it.
const SWIPE_MOST: f32 = 76.0;
const SWIPE_ANSWERS: f32 = 48.0;
/// The trackpad is taken to have stopped after this long without moving.
const SWIPE_STILL: f64 = 0.25;
/// The round mark at the left of a line, which picks its message.
const PICK_MARK: f32 = 7.5;
const EMOJI_CELL: f32 = 34.0;

/// The people an "@" word being written may be about.
#[derive(Default)]
struct Pointing {
    /// Where the word starts (its "@") and where the cursor is, in bytes.
    at: usize,
    end: usize,
    /// Empty while the group has not said yet who is in it.
    people: Vec<Person>,
    chosen: usize,
    /// Where the list was drawn.
    rect: Option<Rect>,
}

/// How many people the list shows at a time.
const POINT_MOST: usize = 6;
/// The box an answer shows the answered message in, above its own words.
const QUOTE_HEIGHT: f32 = 44.0;
const QUOTE_GAP: f32 = 5.0;
/// The room the arrow takes before "Encaminhada".
const FORWARDED_MARK: f32 = 16.0;
/// The room the mark of something to be seen a single time takes before its words.
const ONCE_MARK: f32 = 23.0;
const QUOTE_INSET: f32 = 11.0;
/// How wide the card of a shared contact is, at most.
const CARD_WIDTH: f32 = 260.0;
/// The part of that card with the face, the name and the number.
const CARD_HEAD: f32 = 54.0;
/// The radius of the face on it.
const CARD_FACE: f32 = 21.0;
/// The line under the card that opens a chat with the person.
const CARD_BUTTON: f32 = 38.0;
/// For how long a message gone to from its answer stands out.
const JUMP_SHOWN: f64 = 1.6;

impl View {
    /// `pretend_microphone`: voice notes are made up instead of recorded (the scripted demo).
    pub fn new(pretend_microphone: bool) -> Self {
        Self { pretend_microphone, ..Self::default() }
    }

    pub fn jump_to_top(&mut self) {
        self.jump_top = true;
    }

    /// Put the cursor in the box of the search inside the chat (Cmd+F).
    pub fn focus_find(&mut self) {
        self.focus_find = true;
    }

    /// Go to the newest message on the next frame (what the user sends is there).
    pub fn stick_to_newest(&mut self) {
        self.stick = true;
    }

    fn reset_for(&mut self, key: (AccountId, Jid)) {
        *self = Self {
            key: Some(key),
            stick: true,
            at_bottom: true,
            focus_composer: true,
            pretend_microphone: self.pretend_microphone,
            ..Self::default()
        };
    }
}

/// What the conversation asks the window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Open the window for choosing files to send.
    Attach,
    /// Open the sticker panel, or close it.
    Stickers,
    /// Show what is known of who the chat is with.
    Contact,
    /// Open the list of people whose contact card can be sent.
    ShareContact,
    /// Call who the chat is with.
    Call,
    /// The same, with the camera.
    VideoCall,
}

/// What the user did in the header.
enum Header {
    Nothing,
    Close,
    Contact,
    Call,
    /// The same, with the camera.
    VideoCall,
    /// Look for words in this chat.
    Find,
}

/// What the account the conversation belongs to looks like.
struct Who {
    /// Its position among the model's accounts.
    tab: usize,
    label: String,
    color: Color32,
    link: LinkState,
    problem: Option<Problem>,
    channel: Channel,
    /// What the channel of the account can do: what it cannot is not offered.
    caps: &'static Capabilities,
    /// What the chat is, beyond what its address tells: a program, a channel it only reads.
    flags: ChatFlags,
}

pub fn show(ui: &mut Ui, model: &mut Model, view: &mut View) -> Option<Action> {
    let palette = Palette::of_ui(ui);
    let (Some((tab_index, _)), Some(thread)) = (model.current_chat(), model.thread.as_ref()) else {
        placeholder(ui, model, &palette);
        return None;
    };
    let tab = &model.tabs[tab_index];
    let who = Who {
        tab: tab_index,
        label: tab.profile.label.clone(),
        color: account_color(tab.profile.color),
        link: tab.link.clone(),
        problem: tab.problem,
        channel: tab.profile.channel,
        caps: tab.profile.channel.caps(),
        flags: model.flags_here(),
    };
    let key = (thread.account, thread.chat.clone());
    if view.key.as_ref() != Some(&key) {
        view.reset_for(key);
    }
    // A message the service gave another id is the same message to whatever sheet is about to open for it.
    for (from, to) in std::mem::take(&mut model.renamed) {
        if view.album.as_ref() == Some(&from) {
            view.album = Some(to.clone());
        }
        match &mut view.asked {
            Some(Asked::Emojis(id)) if *id == from => *id = to,
            Some(Asked::Forward(messages)) => {
                messages.iter_mut().filter(|message| message.id == from).for_each(|message| message.id = to.clone());
            }
            _ => {}
        }
    }
    model.tend_service();
    // The microphone is opened away from here: that it could not be is known a little later.
    if let Some(why) = view.recorder.as_ref().and_then(Recorder::refused) {
        model.notice = Some(why.text().to_owned());
        view.recorder = None;
        view.voice_once = false;
    }

    match header(ui, model, &palette, &who) {
        Header::Close => {
            model.close_chat();
            return None;
        }
        Header::Contact => return Some(Action::Contact),
        Header::Call => return Some(Action::Call),
        Header::VideoCall => return Some(Action::VideoCall),
        Header::Find => {
            model.open_find();
            view.focus_find = true;
        }
        Header::Nothing => {}
    }
    if let Some(action) = banner(ui, &palette, &who) {
        match action {
            Banner::Reconnect => model.connect(who.tab),
        }
    }
    let action = if model.picked.is_some() {
        pick_bar(ui, model, view, &palette, &who);
        None
    } else if let Some(instead) = model.instead() {
        // The account cannot simply write here: the box gives way to why, or to what it can do.
        view.point = None;
        if extras::instead_bar(ui, &palette, who.color, instead) {
            match instead {
                Instead::Join { .. } => model.join_here(),
                Instead::Start => view.stick |= model.say("/start"),
                Instead::ReadOnly { .. } => {}
            }
        }
        None
    } else {
        let action = composer(ui, model, view, &palette, &who);
        // The ready answers a program offers sit over the box.
        if let Some((id, rows)) = model.keyboard_here()
            && let Some(words) = extras::keyboard(ui, &palette, &rows)
        {
            view.stick |= model.press_key(&id, &words);
        }
        action
    };

    // What happened to the rows since the last frame decides where to scroll.
    match model.take_change() {
        Change::Reset => view.stick = true,
        Change::Appended(count) => {
            if view.at_bottom {
                // Follow the new message exactly, whatever the scroll area thinks of its own position.
                view.stick = true;
            } else {
                view.unseen += count;
            }
        }
        Change::Updated | Change::Nothing => {}
    }
    messages(ui, model, view, &palette, &who);
    revoke_question(ui.ctx(), model, &palette);
    remove_question(ui.ctx(), model, &palette);
    reached_sheet(ui.ctx(), model, &palette);
    extras::sheets(ui.ctx(), model, &palette, who.color);
    action
}

/// "Are you sure?", before messages are taken back for everyone: it cannot be undone.
fn revoke_question(ctx: &egui::Context, model: &mut Model, palette: &Palette) {
    let Some(count) = model.revoke_asked.as_ref().map(Vec::len) else {
        return;
    };
    let (title, detail) = if count == 1 {
        (
            "Apagar esta mensagem para todos?".to_owned(),
            "Ela some desta conversa para você e para quem a recebeu. Não dá para desfazer.",
        )
    } else {
        (
            format!("Apagar {count} mensagens para todos?"),
            "Elas somem desta conversa para você e para quem as recebeu. Não dá para desfazer.",
        )
    };
    match erase_question(ctx, palette, "revoke-question", &title, detail, "Apagar para todos") {
        Some(true) => model.confirm_revoke(),
        Some(false) => model.revoke_asked = None,
        None => {}
    }
}

/// "Are you sure?", before messages go from this account only: they do not come back.
fn remove_question(ctx: &egui::Context, model: &mut Model, palette: &Palette) {
    let Some(count) = model.remove_asked.as_ref().map(Vec::len) else {
        return;
    };
    let (title, detail) = if count == 1 {
        (
            "Apagar esta mensagem para você?".to_owned(),
            "Ela some desta conversa só para você, em todos os seus aparelhos. As outras pessoas continuam \
             com ela. Não dá para desfazer.",
        )
    } else {
        (
            format!("Apagar {count} mensagens para você?"),
            "Elas somem desta conversa só para você, em todos os seus aparelhos. As outras pessoas continuam \
             com elas. Não dá para desfazer.",
        )
    };
    match erase_question(ctx, palette, "remove-question", &title, detail, "Apagar para mim") {
        Some(true) => model.confirm_remove(),
        Some(false) => model.remove_asked = None,
        None => {}
    }
}

/// The question before messages are erased, one way or the other: `Some(true)` when
/// the user said yes, `Some(false)` when they left it.
fn erase_question(
    ctx: &egui::Context,
    palette: &Palette,
    id: &'static str,
    title: &str,
    detail: &str,
    yes: &str,
) -> Option<bool> {
    let (mut go, mut leave) = (false, false);
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(22);
    let shown = egui::Modal::new(egui::Id::unique(id)).frame(frame).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(egui::RichText::new(title).font(fonts::semibold(16.0)).color(palette.text));
        ui.add_space(6.0);
        ui.label(egui::RichText::new(detail).font(fonts::regular(13.5)).color(palette.weak));
        ui.add_space(16.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            go = super::dialogs::primary(ui, yes, palette.alert, true).clicked();
            leave = super::dialogs::secondary(ui, "Cancelar").clicked();
        });
    });
    if go {
        Some(true)
    } else if leave || shown.should_close() {
        Some(false)
    } else {
        None
    }
}

/// Who a message sent from here reached: who read it, and who only received it.
fn reached_sheet(ctx: &egui::Context, model: &mut Model, palette: &Palette) {
    let Some(info) = model.reached.as_ref() else {
        return;
    };
    let mut leave = false;
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(22);
    let shown = egui::Modal::new(egui::Id::unique("reached-sheet")).frame(frame).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(egui::RichText::new("Dados da mensagem").font(fonts::semibold(16.0)).color(palette.text));
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(format!("Enviada em {}", info.sent)).font(fonts::regular(12.5)).color(palette.weak),
        );
        ui.add_space(10.0);
        let read: Vec<&crate::state::ReachedLine> =
            info.people.iter().filter(|line| line.read.is_some() || line.played.is_some()).collect();
        let delivered: Vec<&crate::state::ReachedLine> =
            info.people.iter().filter(|line| line.read.is_none() && line.played.is_none()).collect();
        let part = |ui: &mut Ui, title: &str, lines: &[&crate::state::ReachedLine], seen: bool| {
            if lines.is_empty() {
                return;
            }
            ui.label(egui::RichText::new(title).font(fonts::semibold(13.0)).color(palette.weak));
            ui.add_space(2.0);
            for line in lines {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&line.name).font(fonts::medium(14.0)).color(palette.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let when =
                            if seen { line.played.as_ref().or(line.read.as_ref()) } else { line.delivered.as_ref() };
                        let when = when.map_or("", String::as_str);
                        ui.label(egui::RichText::new(when).font(fonts::regular(12.5)).color(palette.weak));
                    });
                });
            }
            ui.add_space(10.0);
        };
        egui::ScrollArea::vertical().max_height(340.0).auto_shrink([false, true]).show(ui, |ui| {
            part(ui, if info.group { "Lida por" } else { "Lida" }, &read, true);
            part(ui, if info.group { "Entregue a" } else { "Entregue" }, &delivered, false);
            if info.people.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "Ainda sem confirmações guardadas para esta mensagem. Elas passam a ser guardadas \
                         quando chegam com o ZapSpace aberto; quem desligou as confirmações de leitura \
                         aparece só como entregue.",
                    )
                    .font(fonts::regular(13.5))
                    .color(palette.weak),
                );
                ui.add_space(10.0);
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            leave = super::dialogs::secondary(ui, "Fechar").clicked();
        });
    });
    if leave || shown.should_close() {
        model.reached = None;
    }
}

/// The width the bar of the picked messages needs to be a single line.
const PICK_BAR_WIDE: f32 = 980.0;

/// What stands in the place of the box while messages are being picked: how many there
/// are, and what to do with them.
fn pick_bar(ui: &mut Ui, model: &mut Model, view: &mut View, palette: &Palette, who: &Who) {
    let count = model.picked.as_ref().map_or(0, Vec::len);
    // Taken here, so that the same key does not go on to close the conversation.
    // While the question is up, the key answers the question.
    let mut leave = model.revoke_asked.is_none()
        && model.remove_asked.is_none()
        && view.album.is_none()
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    let bar = egui::Panel::bottom("pick_bar")
        .frame(egui::Frame::new().fill(palette.canvas).inner_margin(Margin {
            left: 20,
            right: 20,
            top: 12,
            bottom: 18,
        }))
        .show(ui, |ui| {
            let said = if count == 1 {
                "1 mensagem selecionada".to_owned()
            } else {
                format!("{count} mensagens selecionadas")
            };
            let counted = |ui: &mut Ui, hint: bool| {
                ui.label(egui::RichText::new(&said).font(fonts::semibold(14.0)).color(palette.text));
                if hint {
                    ui.label(
                        egui::RichText::new("Clique para marcar mais, ou Shift+clique para marcar até ali.")
                            .font(fonts::regular(12.5))
                            .color(palette.weak),
                    );
                }
            };
            let mut buttons = |ui: &mut Ui| {
                if super::dialogs::primary(ui, "Encaminhar…", who.color, count > 0).clicked() {
                    let messages = model.picked_messages();
                    if !messages.is_empty() {
                        view.asked = Some(Asked::Forward(messages));
                    }
                }
                // The files of all of them at once; messages of words alone are passed over.
                let files = model.picked_files().len();
                let save = ui
                    .add_enabled(
                        files > 0,
                        egui::Button::new(egui::RichText::new("Salvar").font(fonts::medium(14.0)))
                            .corner_radius(18)
                            .min_size(vec2(84.0, 36.0)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if files == 1 {
                        "Salvar o arquivo em Downloads".to_owned()
                    } else {
                        format!("Salvar os {files} arquivos em Downloads")
                    })
                    .on_disabled_hover_text("Nenhuma das mensagens selecionadas tem um arquivo.");
                if save.clicked() {
                    model.save_picked();
                }
                let save_as = ui
                    .add_enabled(
                        files > 0,
                        egui::Button::new(egui::RichText::new(Want::SaveAs.verb()).font(fonts::medium(14.0)))
                            .corner_radius(18)
                            .min_size(vec2(96.0, 36.0)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(if files == 1 {
                        "Escolher a pasta e o nome do arquivo".to_owned()
                    } else {
                        format!("Escolher a pasta onde salvar os {files} arquivos")
                    })
                    .on_disabled_hover_text("Nenhuma das mensagens selecionadas tem um arquivo.");
                if save_as.clicked() {
                    model.save_picked_as();
                }
                // Only what is the account's own, and went out not long ago, can be taken back.
                let revocable = model.picked_revocable();
                let erase = ui
                    .add_enabled(
                        revocable.is_some(),
                        egui::Button::new(
                            egui::RichText::new("Apagar para todos…")
                                .font(fonts::medium(14.0))
                                .color(Color32::from_rgb(232, 96, 92)),
                        )
                        .corner_radius(18)
                        .min_size(vec2(96.0, 36.0)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_disabled_hover_text(if count > crate::state::REVOKE_MOST {
                        "Dá para apagar até 50 mensagens de cada vez."
                    } else {
                        "Só dá para apagar para todos mensagens suas, já enviadas, de menos de dois dias."
                    });
                if erase.clicked()
                    && let Some(ids) = revocable
                {
                    model.ask_revoke(ids);
                }
                // Anybody's, out of this account's own copy only.
                let removable = model.picked_removable();
                let mine = ui
                    .add_enabled(
                        removable.is_some(),
                        egui::Button::new(
                            egui::RichText::new("Apagar para mim…").font(fonts::medium(14.0)).color(palette.alert),
                        )
                        .corner_radius(18)
                        .min_size(vec2(96.0, 36.0)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_disabled_hover_text(if count > crate::state::REVOKE_MOST {
                        "Dá para apagar até 50 mensagens de cada vez."
                    } else {
                        "Não dá para apagar só para você mensagens que ainda não saíram, avisos da conversa, \
                             nem o que está em um canal ou supergrupo do Telegram."
                    });
                if mine.clicked()
                    && let Some(ids) = removable
                {
                    model.ask_remove(ids);
                }
                if super::dialogs::secondary(ui, "Cancelar").clicked() {
                    leave = true;
                }
            };
            // Where they do not fit beside the buttons, the words have a line of their own, and
            // the buttons take as many as they need.
            let width = ui.available_width();
            if width < PICK_BAR_WIDE {
                ui.horizontal(|ui| counted(ui, width > 560.0));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    buttons(ui);
                });
                return;
            }
            ui.horizontal(|ui| {
                counted(ui, width > PICK_BAR_WIDE + 340.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), &mut buttons);
            });
        });
    // The panel is drawn with the height it had before: when the buttons need another, the
    // frame is laid out again, or they would be cut until the pointer moved.
    let height = bar.response.rect.height();
    let known = egui::Id::unique("height of pick_bar");
    let before: Option<f32> = ui.data_mut(|data| {
        let before = data.get_temp(known);
        data.insert_temp(known, height);
        before
    });
    if before.is_none_or(|before| (height - before).abs() > 0.5) {
        ui.ctx().request_discard("the bar of the picked messages changed its height");
        ui.ctx().request_repaint();
    }
    if leave {
        model.picked = None;
    }
}

/// The canvas behind the messages: plain, with a breath of the account's colour at the top.
fn paint_canvas(painter: &Painter, rect: Rect, account: Color32, palette: &Palette) {
    if palette.neon {
        let turn = crate::theme::beat(painter.ctx(), 28.0);
        paint::aurora(painter, rect, account, palette, turn);
        return;
    }
    painter.rect_filled(rect, 0.0, palette.canvas);
    let band = Rect::from_min_size(rect.min, vec2(rect.width(), rect.height().min(380.0)));
    let (top, bottom) = (palette.wash(account), palette.canvas);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(band.left_top(), top);
    mesh.colored_vertex(band.right_top(), top);
    mesh.colored_vertex(band.right_bottom(), bottom);
    mesh.colored_vertex(band.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Nothing is open: say where the user is and what the keys are.
fn placeholder(ui: &mut Ui, model: &Model, palette: &Palette) {
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let account = model.scope_tab().map(|tab| account_color(tab.profile.color));
    let painter = ui.painter();
    paint_canvas(painter, rect, account.unwrap_or(palette.accent), palette);

    let center = pos2(rect.center().x, rect.center().y - 40.0);
    let mark = Rect::from_center_size(pos2(center.x, center.y - 62.0), vec2(84.0, 84.0));
    let (title, detail) = match model.scope_tab() {
        Some(tab) => {
            let color = account_color(tab.profile.color);
            paint::tile(painter, mark, 26.0, color, &format::first_letter(&tab.profile.label), on_color(color));
            let detail = if tab.profile.channel == Channel::WhatsApp {
                "Escolha uma conversa na lista para ver e escrever mensagens por este número."
            } else {
                "Escolha uma conversa na lista para ver e escrever mensagens por esta conta."
            };
            (tab.profile.label.clone(), detail)
        }
        None => {
            let colors: Vec<Color32> = model.tabs.iter().take(4).map(|tab| account_color(tab.profile.color)).collect();
            paint::mosaic(painter, mark, 26.0, palette.raised, mix(palette.raised, palette.text, 0.10), &colors);
            (
                "Todas as suas conversas".to_owned(),
                "Escolha uma conversa na lista. Cada uma sai pela conta a que pertence.",
            )
        }
    };
    painter.text(pos2(center.x, center.y + 2.0), Align2::CENTER_CENTER, title, fonts::bold(22.0), palette.text);
    let detail_height = paint::centered(
        painter,
        center.x,
        center.y + 20.0,
        detail,
        fonts::regular(13.5),
        palette.weak,
        (rect.width() - 48.0).min(520.0),
    );

    // The keys, as a short list: a key cap and what it does.
    let key = |key: &str| format::shortcut(false, key);
    let rows = [
        (key("0"), "Todas as contas"),
        (format!("{} a {}", key("1"), key("9")), "Uma conta"),
        (key("F"), "Pesquisar"),
        ("Esc".to_owned(), "Fechar a conversa"),
    ];
    let mut y = center.y + 20.0 + detail_height + 44.0;
    for (keys, what) in rows {
        let galley = painter.layout_no_wrap(keys, fonts::medium(12.0), palette.weak);
        // "Ctrl+1 a Ctrl+9" is wider than the Mac's "⌘1 a ⌘9": the cap grows to the left.
        let width = (galley.size().x + 16.0).max(66.0);
        let cap = Rect::from_min_size(pos2(center.x - 26.0 - width, y - 12.0), vec2(width, 24.0));
        painter.rect_filled(cap, 7.0, palette.raised);
        painter.galley(cap.center() - galley.size() / 2.0, galley, palette.weak);
        painter.text(pos2(cap.right() + 12.0, y), Align2::LEFT_CENTER, what, fonts::regular(13.0), palette.weak);
        y += 30.0;
    }
}

// ---------------------------------------------------------------------------
// Header and banner
// ---------------------------------------------------------------------------

/// The header. Returns whether the user asked to close the conversation, or to see who
/// it is with (a click on the picture or the name).
/// A small round button of the header, beside the words it acts on, with what it does
/// said under the pointer.
fn small_button(ui: &Ui, palette: &Palette, rect: Rect, id: egui::Id, icon: Icon, what: &str) -> egui::Response {
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, what));
    if response.hovered() {
        ui.painter().rect_filled(rect, 7.0, palette.hover);
    }
    let color = if response.hovered() { palette.text } else { palette.weak };
    icons::draw(ui.painter(), rect.center(), 14.0, icon, color);
    response.on_hover_text(what).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn header(ui: &mut Ui, model: &Model, palette: &Palette, who: &Who) -> Header {
    let Some(thread) = model.thread.as_ref() else {
        return Header::Nothing;
    };
    let row = model.current_row();
    let title = row.map_or_else(
        || format::phone_text(&thread.chat).unwrap_or_else(|| thread.chat.user().to_owned()),
        |row| row.title.clone(),
    );
    let initials = row.map_or_else(|| format::initials(&title), |row| row.initials.clone());
    let tint = row.map_or(0, |row| row.tint);
    // What kind of chat it is, where the service has more kinds than people and groups.
    let kind_mark = row.and_then(|row| {
        if row.chat.jid.is_channel() {
            Some(Icon::Megaphone)
        } else if row.chat.flags.has(ChatFlags::BOT) {
            Some(Icon::Robot)
        } else {
            None
        }
    });
    let typing = model.typing_in(thread.account, &thread.chat);
    // A topic is said to be in its group.
    let group = model.current_chat().and_then(|(tab, jid)| model.group_of(tab, jid)).map(|row| row.title.clone());
    let mut number = None;
    let subtitle = if let Some(kind) = row.and_then(|row| format::chat_kind(&row.chat)).filter(|_| kind_mark.is_some())
    {
        kind.to_owned()
    } else if let Some(group) = group {
        format!("em {group}")
    } else if thread.chat.is_topic() {
        "Tópico".to_owned()
    } else if thread.chat.is_group() {
        "Grupo".to_owned()
    } else if who.channel != Channel::WhatsApp {
        format::channel_name(who.channel).to_owned()
    } else {
        // A person on WhatsApp: their number, hidden until asked for (see below).
        number = row
            .and_then(|row| format::chat_phone(&row.chat))
            .or_else(|| format::phone_text(&thread.chat))
            .filter(|phone| *phone != title);
        String::new()
    };
    // Whether the number was asked to be shown, in this chat, since the program started.
    let shown_id = egui::Id::unique(("conversation-number", thread.account, &thread.chat));
    let copied_id = shown_id.with("copied");
    let revealed = ui.ctx().data(|data| data.get_temp::<bool>(shown_id)).unwrap_or(false);
    let face =
        model.tabs.get(who.tab).and_then(|tab| model.faces.borrow_mut().get(ui.ctx(), &tab.handle, &thread.chat));

    let mut close = false;
    let mut contact = false;
    let mut call = false;
    let mut video_call = false;
    let mut find = false;
    egui::Panel::top("conversation_header")
        .exact_size(66.0)
        .frame(egui::Frame::new().fill(palette.panel).stroke(egui::Stroke::new(1.0, palette.line)))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            ui.allocate_rect(rect, Sense::hover());
            let center = pos2(rect.left() + 38.0, rect.center().y);
            match face {
                _ if thread.chat.is_topic() => paint::topic(ui.painter(), center, 21.0, tint),
                Some(texture) => paint::face(ui.painter(), center, 21.0, texture),
                None => paint::avatar(ui.painter(), center, 21.0, tint, &initials),
            }

            // The close button, at the far right.
            let button = Rect::from_center_size(pos2(rect.right() - 28.0, rect.center().y), vec2(32.0, 32.0));
            let response = ui.interact(button, ui.make_persistent_id("close_conversation"), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Fechar a conversa"));
            let painter = ui.painter();
            if response.hovered() {
                painter.rect_filled(button, 10.0, palette.hover);
            }
            icons::draw(
                painter,
                button.center(),
                15.0,
                Icon::Close,
                if response.hovered() { palette.text } else { palette.weak },
            );
            close = response
                .on_hover_text("Fechar a conversa (Esc)")
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked();

            // Which number the user writes from: the most important thing in this header.
            let painter = ui.painter();
            let chip_galley =
                painter.layout_no_wrap(format!("via {}", who.label), fonts::medium(12.5), palette.chip_text(who.color));
            let chip_width = chip_galley.size().x + 38.0;
            let chip = Rect::from_min_size(
                pos2(button.left() - 10.0 - chip_width, rect.center().y - 14.0),
                vec2(chip_width, 28.0),
            );
            painter.rect_filled(chip, 14.0, palette.chip_fill(who.color));
            painter.circle_filled(pos2(chip.left() + 15.0, chip.center().y), 5.0, who.color);
            painter.galley(
                pos2(chip.left() + 26.0, chip.center().y - chip_galley.size().y / 2.0),
                chip_galley,
                palette.chip_text(who.color),
            );

            // Look for words in the whole history of this chat.
            let glass = Rect::from_center_size(pos2(chip.left() - 26.0, rect.center().y), vec2(32.0, 32.0));
            let response = ui.interact(glass, ui.make_persistent_id("find_in_chat"), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Buscar nesta conversa"));
            let painter = ui.painter();
            if response.hovered() {
                painter.rect_filled(glass, 10.0, palette.hover);
            }
            let color = if response.hovered() { palette.text } else { palette.weak };
            icons::draw(painter, glass.center(), 17.0, Icon::Search, color);
            find = response
                .on_hover_text(format!("Buscar nesta conversa ({})", format::shortcut(false, "F")))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked();

            // The call buttons. A group is asked about first: it rings for everybody.
            let mut taken = glass.left();
            let group = thread.chat.is_group();
            if who.caps.calls && (thread.chat.is_person() || (group && who.caps.group_calls)) {
                let phone = Rect::from_center_size(pos2(glass.left() - 22.0, rect.center().y), vec2(32.0, 32.0));
                let response = ui.interact(phone, ui.make_persistent_id("call_contact"), Sense::click());
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Ligar"));
                let painter = ui.painter();
                if response.hovered() {
                    painter.rect_filled(phone, 10.0, palette.hover);
                }
                let color = if response.hovered() { palette.text } else { palette.weak };
                icons::draw(painter, phone.center(), 17.0, Icon::Phone, color);
                call = response
                    .on_hover_text(if group {
                        "Ligar para o grupo (só voz), pelo microfone deste computador"
                    } else {
                        "Ligar (só voz), pelo microfone deste computador"
                    })
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked();
                let camera = Rect::from_center_size(pos2(phone.left() - 22.0, rect.center().y), vec2(32.0, 32.0));
                taken = camera.left();
                let response = ui.interact(camera, ui.make_persistent_id("video_call_contact"), Sense::click());
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Ligar com vídeo"));
                let painter = ui.painter();
                if response.hovered() {
                    painter.rect_filled(camera, 10.0, palette.hover);
                }
                let color = if response.hovered() { palette.text } else { palette.weak };
                icons::draw(painter, camera.center(), 18.0, Icon::Camera, color);
                video_call = response
                    .on_hover_text(if group {
                        "Ligar para o grupo com vídeo, pela câmera e pelo microfone deste computador"
                    } else {
                        "Ligar com vídeo, pela câmera e pelo microfone deste computador"
                    })
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked();
            }

            let text_left = rect.left() + 72.0;
            let room = taken - 14.0 - text_left;
            // The picture and the name are one button: who this is.
            let person =
                Rect::from_min_max(pos2(rect.left() + 10.0, rect.top() + 8.0), pos2(taken - 14.0, rect.bottom() - 8.0));
            let asked = ui.interact(person, ui.make_persistent_id("contact_details"), Sense::click());
            asked.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Ver os dados do contato"));
            if asked.hovered() {
                ui.painter().rect_filled(person, 12.0, mix(palette.panel, palette.text, 0.05));
                match face {
                    Some(texture) => paint::face(ui.painter(), center, 21.0, texture),
                    None => paint::avatar(ui.painter(), center, 21.0, tint, &initials),
                }
            }
            contact = asked.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            let painter = ui.painter();
            let alone = subtitle.is_empty() && number.is_none() && typing.is_none();
            let title_y = if alone { rect.center().y } else { rect.center().y - 9.0 };
            paint::ellipsized(painter, pos2(text_left, title_y), &title, fonts::semibold(16.5), palette.text, room);
            let under = rect.center().y + 11.0;
            if let Some(typing) = &typing {
                // Somebody is writing: said where the kind of chat is, for as long as it lasts.
                paint::ellipsized(painter, pos2(text_left, under), typing, fonts::medium(12.5), palette.link(), room);
            } else if !subtitle.is_empty() {
                let mut left = text_left;
                if let Some(mark) = kind_mark {
                    icons::draw(painter, pos2(left + 6.5, under), 13.0, mark, palette.weak);
                    left += 19.0;
                }
                paint::ellipsized(
                    painter,
                    pos2(left, under),
                    &subtitle,
                    fonts::regular(12.5),
                    palette.weak,
                    room - (left - text_left),
                );
            } else if let Some(number) = &number {
                // The number, hidden at first; an eye shows it and a button copies it.
                let hidden = format::hidden_digits(number);
                let said = if revealed { number } else { &hidden };
                let most = room - 56.0;
                paint::ellipsized(painter, pos2(text_left, under), said, fonts::regular(12.5), palette.weak, most);
                // The buttons stand after the longer of the two ways of writing it: they do
                // not move from under the pointer when the number is shown or hidden.
                let wide =
                    |text: &str| painter.layout_no_wrap(text.to_owned(), fonts::regular(12.5), palette.weak).size().x;
                let width = wide(number).max(wide(&hidden)).min(most);
                let eye = Rect::from_center_size(pos2(text_left + width + 15.0, under), vec2(22.0, 22.0));
                let copy = Rect::from_center_size(pos2(eye.right() + 13.0, under), vec2(22.0, 22.0));
                let (icon, what) =
                    if revealed { (Icon::EyeShut, "Esconder o número") } else { (Icon::Eye, "Mostrar o número") };
                if small_button(ui, palette, eye, ui.make_persistent_id("show_number"), icon, what).clicked() {
                    ui.ctx().data_mut(|data| data.insert_temp(shown_id, !revealed));
                }
                let copied = ui
                    .ctx()
                    .data(|data| data.get_temp::<f64>(copied_id))
                    .is_some_and(|at| ui.input(|input| input.time) - at < 1.5);
                let what = if copied { "Número copiado" } else { "Copiar o número" };
                if small_button(ui, palette, copy, ui.make_persistent_id("copy_number"), Icon::Copy, what).clicked() {
                    ui.ctx().copy_text(number.clone());
                    let now = ui.input(|input| input.time);
                    ui.ctx().data_mut(|data| data.insert_temp(copied_id, now));
                }
            }
        });
    if close {
        Header::Close
    } else if contact {
        Header::Contact
    } else if call {
        Header::Call
    } else if video_call {
        Header::VideoCall
    } else if find {
        Header::Find
    } else {
        Header::Nothing
    }
}

enum Banner {
    Reconnect,
}

/// The strip under the header when the account is not simply online.
fn banner(ui: &mut Ui, palette: &Palette, who: &Who) -> Option<Banner> {
    let (text, button) = match (&who.link, who.problem) {
        (_, Some(Problem::Storage)) => (
            "Não foi possível gravar no disco (ele pode estar cheio). Mensagens novas podem não ser salvas.".to_owned(),
            None,
        ),
        (_, Some(Problem::Internal)) => ("Esta conta teve um erro interno e parou.".to_owned(), Some("Conectar")),
        (LinkState::Reconnecting { attempt }, _) => (
            format!("Sem conexão. Tentando de novo (tentativa {attempt}). O que você escrever sai assim que voltar."),
            None,
        ),
        (LinkState::Stopped, _) => ("Esta conta está pausada e não recebe mensagens.".to_owned(), Some("Conectar")),
        (LinkState::LoggedOut, _) if who.channel == Channel::Telegram => {
            ("Esta conta saiu do Telegram neste aplicativo.".to_owned(), Some("Entrar de novo"))
        }
        (LinkState::LoggedOut, _) => ("O celular desvinculou esta conta.".to_owned(), Some("Vincular de novo")),
        (LinkState::Blocked(zapspace_model::BlockReason::TemporaryBan), _) if who.channel == Channel::Telegram => (
            "O Telegram restringiu esta conta por um tempo. Espere antes de tentar de novo.".to_owned(),
            Some("Tentar de novo"),
        ),
        (LinkState::Blocked(zapspace_model::BlockReason::TemporaryBan), _) => (
            "O WhatsApp restringiu este número por um tempo. Espere antes de tentar de novo.".to_owned(),
            Some("Tentar de novo"),
        ),
        (LinkState::Blocked(zapspace_model::BlockReason::ClientOutdated), _) => (
            format!(
                "A versão do ZapSpace ficou antiga para o {} atual. É preciso atualizar.",
                format::channel_name(who.channel)
            ),
            None,
        ),
        (LinkState::Blocked(zapspace_model::BlockReason::Other(why)), _) => {
            (format!("Conta bloqueada: {why}"), Some("Tentar de novo"))
        }
        _ => return None,
    };
    let mut action = None;
    egui::Panel::top("conversation_banner")
        .exact_size(38.0)
        .frame(egui::Frame::new().fill(palette.warning).inner_margin(Margin::symmetric(16, 6)))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(egui::RichText::new(text).font(fonts::regular(12.5)).color(palette.warning_text));
                if let Some(label) = button {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(label).clicked() {
                            action = Some(Banner::Reconnect);
                        }
                    });
                }
            });
        });
    action
}

// ---------------------------------------------------------------------------
// Composer
// ---------------------------------------------------------------------------

/// Writes the name of somebody chosen from the list where the "@" word was, and leaves
/// the cursor after it.
fn write_name(draft: &mut String, at: usize, end: usize, who: &Person, view: &mut View) {
    if draft.get(at..end).is_none() {
        return;
    }
    draft.replace_range(at..end, &format!("@{} ", who.name));
    view.point_cursor = Some(draft[..at].chars().count() + who.name.chars().count() + 2);
    view.point = None;
}

/// The list of people over the box. Returns the one clicked, with the place of the word
/// their name goes in.
fn point_list(
    ui: &Ui,
    view: &mut View,
    palette: &Palette,
    accent: Color32,
    pill: Rect,
) -> Option<(usize, usize, Person)> {
    let point = view.point.as_mut()?;
    const LINE: f32 = 40.0;
    let lines = point.people.len().max(1) as f32;
    let size = vec2(pill.width().min(320.0), lines * LINE + 12.0);
    let rect = Rect::from_min_size(pos2(pill.left(), pill.top() - size.y - 8.0), size);
    point.rect = Some(rect);
    let mut clicked = None;
    egui::Area::new(egui::Id::unique("point-list")).order(egui::Order::Foreground).fixed_pos(rect.min).show(
        ui.ctx(),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect.expand(1.0), 13.0, palette.line);
            painter.rect_filled(rect, 12.0, palette.panel);
            if point.people.is_empty() {
                painter.text(
                    pos2(rect.left() + 16.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "Buscando quem está no grupo…",
                    fonts::regular(13.5),
                    palette.weak,
                );
                ui.ctx().request_repaint_after(Duration::from_millis(300));
                return;
            }
            for (index, person) in point.people.iter().enumerate() {
                let line = Rect::from_min_size(
                    pos2(rect.left() + 6.0, rect.top() + 6.0 + index as f32 * LINE),
                    vec2(size.x - 12.0, LINE),
                );
                let response = ui.interact(line, egui::Id::unique(("point-line", index)), Sense::click());
                if response.hovered() && ui.input(|input| input.pointer.delta() != egui::Vec2::ZERO) {
                    point.chosen = index;
                }
                if index == point.chosen {
                    painter.rect_filled(line, 9.0, palette.chip_fill(accent));
                }
                let badge = pos2(line.left() + 20.0, line.center().y);
                painter.circle_filled(badge, 13.0, palette.raised);
                painter.text(
                    badge,
                    egui::Align2::CENTER_CENTER,
                    format::first_letter(&person.name),
                    fonts::semibold(12.5),
                    palette.text,
                );
                paint::ellipsized(
                    painter,
                    pos2(line.left() + 42.0, line.center().y),
                    &person.name,
                    fonts::medium(14.0),
                    palette.text,
                    line.width() - 52.0,
                );
                if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    clicked = Some((point.at, point.end, person.clone()));
                }
            }
        },
    );
    clicked
}

fn composer(ui: &mut Ui, model: &mut Model, view: &mut View, palette: &Palette, who: &Who) -> Option<Action> {
    if model.hushed_here() {
        // Nothing can be written here: the box gives way to a line that says why.
        egui::Frame::new().fill(palette.panel).inner_margin(Margin::symmetric(16, 18)).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new("Só os administradores podem enviar mensagens neste grupo.")
                        .font(fonts::regular(13.5))
                        .color(palette.weak),
                );
            });
        });
        view.point = None;
        return None;
    }
    let online = who.link.is_online();
    let mut send = false;
    let mut action = None;
    // The page of the address in the words: looked after here, drawn over the box below.
    if let Some(wait) = model.tend_draft_link() {
        ui.ctx().request_repaint_after(wait);
    }
    match model.draft_page() {
        Some((serial, _)) if view.page.as_ref().is_some_and(|page| page.serial == serial) => {}
        Some((serial, preview)) => {
            view.page = Some(PageStrip {
                serial,
                title: preview.title.clone(),
                line: preview.description.clone(),
                address: preview.url.clone(),
                picture: linkcard::texture(ui.ctx(), "draft-page", preview),
            });
        }
        None => view.page = None,
    }
    let mut drop_page = false;
    // What is being made ready for this chat: it is read before the box takes hold of the model.
    let preparing: Vec<(u64, String)> = model
        .attach_target()
        .map(|target| model.attach.preparing_for(&target).map(|job| (job.id, job.name.clone())).collect())
        .unwrap_or_default();
    let picking = model.attach.picking;
    let shelf_open = model.shelf.open;
    view.sticker_button = None;
    let mut cancel_preparing = false;
    // Asked for only while there is something to hear: it makes sure the folder exists.
    let scratch = view.review.as_ref().and_then(|_| model.scratch_dir());
    let mut take = Take::Going;
    let mut record = false;
    let editing = model.editing_here();
    if model.editing.is_some() && !editing {
        // The chat changed under it: the message stays as it is.
        model.cancel_edit();
    }
    let mut cancel_edit = editing && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    let replying = model.replying.clone().filter(|_| !editing);
    let mut cancel_reply = replying.is_some() && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    // Who can be pointed at: asked only once an "@" is in the box of a group.
    let people = if model.draft_mut().is_some_and(|draft| draft.contains('@')) && !editing {
        model.people_to_point_at()
    } else {
        None
    };
    let mut pointed: Vec<Person> = Vec::new();
    // The commands of a program that a "/" being written can still become.
    let slash = model.draft_mut().is_some_and(|draft| draft.starts_with('/')) && !editing;
    view.command_closed &= slash;
    // What is being written is copied only while it can be a command.
    let commands = match slash && !view.command_closed {
        true => model.draft_mut().map(|draft| draft.clone()).map_or_else(Vec::new, |typed| model.commands_here(&typed)),
        false => Vec::new(),
    };
    let command_last = commands.len().min(extras::COMMANDS_MOST).saturating_sub(1);
    view.command_chosen = view.command_chosen.min(command_last);
    let mut command_pick = None;
    let mut say = None;
    let mut wrote = false;
    // The longest text the service takes, where a longer one would be refused whole.
    let most = who.caps.max_text;
    let draft = model.draft_mut()?;
    let has_text = !draft.trim().is_empty();
    egui::Panel::bottom("composer")
        .frame(egui::Frame::new().fill(palette.canvas).inner_margin(Margin {
            left: 20,
            right: 20,
            top: 10,
            bottom: 18,
        }))
        .show(ui, |ui| {
            if !online && !matches!(who.link, LinkState::Reconnecting { .. }) {
                let text = if who.channel == Channel::WhatsApp {
                    "Sem conexão com este número: o texto fica guardado e sai quando voltar."
                } else {
                    "Sem conexão com esta conta: o texto fica guardado e sai quando voltar."
                };
                ui.label(egui::RichText::new(text).font(fonts::regular(12.0)).color(palette.warning_text));
                ui.add_space(4.0);
            }
            if let Some(text) = most.and_then(|most| format::text_room(draft.chars().count(), most)) {
                ui.label(egui::RichText::new(text).font(fonts::regular(12.0)).color(palette.weak));
                ui.add_space(4.0);
            }
            if !preparing.is_empty() {
                cancel_preparing = preparing_line(ui, palette, &preparing);
            }
            if editing {
                ui.horizontal(|ui| {
                    ui.add_space(2.0 * 48.0);
                    ui.label(
                        egui::RichText::new("Editando a mensagem enviada").font(fonts::semibold(12.0)).color(who.color),
                    );
                    if ui.link(egui::RichText::new("Cancelar").font(fonts::regular(12.0))).clicked() {
                        cancel_edit = true;
                    }
                });
                ui.add_space(4.0);
            }
            if let Some(replying) = &replying {
                ui.horizontal(|ui| {
                    ui.add_space(2.0 * 48.0);
                    let room = (ui.available_width() - 150.0).max(120.0);
                    let (block, _) = ui.allocate_exact_size(vec2(room, QUOTE_HEIGHT), Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(block, 7.0, palette.raised);
                    let edge = Rect::from_min_size(block.min, vec2(3.5, QUOTE_HEIGHT));
                    painter.rect_filled(edge, egui::CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 }, who.color);
                    let inner = room - QUOTE_INSET - 8.0;
                    // One of a group, answered here in private, says which group.
                    let wrote = match &replying.place {
                        Some(place) => format!("Respondendo a {} · {place}", replying.who),
                        None => format!("Respondendo a {}", replying.who),
                    };
                    let wrote = painter.layout_job(one_line(wrote, fonts::semibold(12.5), who.color, inner));
                    let said = one_line(
                        quote_words(&replying.quote, replying.plain.as_deref()),
                        fonts::regular(13.0),
                        palette.weak,
                        inner,
                    );
                    let said = painter.layout_job(said);
                    painter.galley(block.min + vec2(QUOTE_INSET, 5.0), wrote, palette.text);
                    painter.galley(block.min + vec2(QUOTE_INSET, 23.0), said, palette.weak);
                    if ui.link(egui::RichText::new("Cancelar").font(fonts::regular(12.0))).clicked() {
                        cancel_reply = true;
                    }
                });
                ui.add_space(6.0);
            }
            // Heard a single time: offered where the service has that.
            let once = who.caps.view_once.then_some(&mut view.voice_once);
            if let Some(recorder) = &view.recorder {
                take = recording_row(ui, palette, who, recorder, once);
                return;
            }
            if let Some(review) = &mut view.review {
                take = review_row(ui, palette, who, review, scratch.as_deref(), once);
                return;
            }
            let button = 46.0;
            let gap = ui.spacing().item_spacing.x + 2.0;
            // The attach and sticker buttons sit at the left of the box, the send button at its right.
            let at_left = if who.caps.stickers { 2.0 } else { 1.0 };
            let field_width = (ui.available_width() - (at_left + 1.0) * (button + gap)).max(120.0);
            if let Some(page) = view.page.as_ref().filter(|_| !editing) {
                // Over the box and as wide as it: what will go with the words.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(at_left * (button + gap));
                    let words =
                        linkcard::Words { title: &page.title, line: page.line.as_deref(), address: &page.address };
                    let picture = page.picture.as_ref();
                    drop_page = linkcard::strip(ui, field_width, &words, picture, palette, "Enviar sem a prévia");
                });
                ui.add_space(6.0);
            }
            // The pill is as tall as the send button when it holds one line, and grows with the text.
            let font = fonts::regular(15.0);
            let line = ui.painter().layout_no_wrap("Ag".to_owned(), font.clone(), palette.text).size().y;
            let pad_y = ((button - 2.0 - line) / 2.0).ceil().max(8.0);
            let pill = ui
                .horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(at_left * (button + gap));
                    egui::Frame::new()
                        .fill(palette.raised)
                        .stroke(egui::Stroke::new(1.0, palette.line))
                        .corner_radius(23)
                        .inner_margin(Margin::symmetric(18, pad_y as i8))
                        .show(ui, |ui| {
                            ui.set_width(field_width - 36.0);
                            egui::ScrollArea::vertical().max_height(132.0).auto_shrink([false, true]).show(ui, |ui| {
                                // The keys that work the list of people are taken before the box sees them.
                                let mut pick = None;
                                if let Some(point) = view.point.as_mut().filter(|point| !point.people.is_empty()) {
                                    let last = point.people.len() - 1;
                                    let (down, up, take, leave) = ui.input_mut(|input| {
                                        (
                                            input.consume_key(Modifiers::NONE, Key::ArrowDown),
                                            input.consume_key(Modifiers::NONE, Key::ArrowUp),
                                            input.consume_key(Modifiers::NONE, Key::Enter)
                                                | input.consume_key(Modifiers::NONE, Key::Tab),
                                            input.consume_key(Modifiers::NONE, Key::Escape),
                                        )
                                    });
                                    if down {
                                        point.chosen = if point.chosen >= last { 0 } else { point.chosen + 1 };
                                    }
                                    if up {
                                        point.chosen = if point.chosen == 0 { last } else { point.chosen - 1 };
                                    }
                                    if take {
                                        pick = point
                                            .people
                                            .get(point.chosen)
                                            .cloned()
                                            .map(|who| (point.at, point.end, who));
                                    } else if leave {
                                        view.point_closed = Some(point.at);
                                        view.point = None;
                                    }
                                }
                                if let Some((at, end, who)) = pick {
                                    write_name(draft, at, end, &who, view);
                                    pointed.push(who);
                                }
                                // The same keys work the list of commands, when that is the one open.
                                if !commands.is_empty() {
                                    let (down, up, take, leave) = ui.input_mut(|input| {
                                        (
                                            input.consume_key(Modifiers::NONE, Key::ArrowDown),
                                            input.consume_key(Modifiers::NONE, Key::ArrowUp),
                                            input.consume_key(Modifiers::NONE, Key::Enter)
                                                | input.consume_key(Modifiers::NONE, Key::Tab),
                                            input.consume_key(Modifiers::NONE, Key::Escape),
                                        )
                                    });
                                    let chosen = &mut view.command_chosen;
                                    if down {
                                        *chosen = if *chosen >= command_last { 0 } else { *chosen + 1 };
                                    }
                                    if up {
                                        *chosen = if *chosen == 0 { command_last } else { *chosen - 1 };
                                    }
                                    if take {
                                        command_pick = Some(*chosen);
                                    } else if leave {
                                        view.command_closed = true;
                                    }
                                }
                                // The keys that dress what is selected, and the one that goes on
                                // with a list, are taken before the box sees them too.
                                let mut signs = std::mem::take(&mut view.signs);
                                wrote |= signs.keys(ui, draft, most, Modifiers::SHIFT);
                                let size = font.size;
                                let mut dressed = |ui: &Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                                    signs.layout(ui, text.as_str(), wrap, size, palette)
                                };
                                let mut edit = TextEdit::multiline(&mut *draft)
                                    .id_salt("composer_text")
                                    .font(font)
                                    .hint_text(format!("Escrever como {}", who.label))
                                    .desired_rows(1)
                                    .desired_width(f32::INFINITY)
                                    .frame(egui::Frame::NONE)
                                    .layouter(&mut dressed)
                                    .return_key(Some(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)));
                                if let Some(most) = most {
                                    edit = edit.char_limit(most);
                                }
                                let output = edit.show(ui);
                                let response = output.response.response;
                                wrote |= response.changed();
                                // The right click on the box: the same, from a menu.
                                wrote |= signs.menu(ui, &response, draft, most, palette);
                                view.signs = signs;
                                if let Some(index) = view.point_cursor.take() {
                                    let cursor = egui::text::CCursor::new(index);
                                    let mut state = output.state;
                                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(cursor)));
                                    state.store(ui.ctx(), response.id);
                                    ui.ctx().request_repaint();
                                } else if response.has_focus() {
                                    // The word under the cursor says whether the list is open, and of whom.
                                    let cursor = output.cursor_range.map(|range| range.primary.index.0);
                                    let end = cursor.map(|cursor| {
                                        draft.char_indices().nth(cursor).map_or(draft.len(), |(byte, _)| byte)
                                    });
                                    let word = end.and_then(|end| Some((end, format::pointing_word(draft, end)?)));
                                    view.point = match (word, &people) {
                                        (Some((end, (at, word))), Some(people)) if view.point_closed != Some(at) => {
                                            let wanted = format::fold(word);
                                            let mut found: Vec<Person> = people
                                                .iter()
                                                .filter(|person| {
                                                    let name = format::fold(&person.name);
                                                    name.split_whitespace().any(|part| part.starts_with(&wanted))
                                                        || name.starts_with(&wanted)
                                                })
                                                .take(POINT_MOST)
                                                .cloned()
                                                .collect();
                                            found.dedup();
                                            let before = view.point.take().filter(|before| before.at == at);
                                            let chosen = before.as_ref().map_or(0, |before| before.chosen);
                                            let waiting = people.is_empty();
                                            (waiting || !found.is_empty()).then(|| Pointing {
                                                at,
                                                end,
                                                chosen: chosen.min(found.len().saturating_sub(1)),
                                                people: found,
                                                rect: before.and_then(|before| before.rect),
                                            })
                                        }
                                        (Some(_), Some(_)) => None,
                                        _ => {
                                            view.point_closed = None;
                                            None
                                        }
                                    };
                                } else if !view
                                    .point
                                    .as_ref()
                                    .and_then(|point| point.rect)
                                    .zip(ui.input(|input| input.pointer.latest_pos()))
                                    .is_some_and(|(rect, pointer)| rect.contains(pointer))
                                {
                                    // The box lost the cursor, and not to a click on the list.
                                    view.point = None;
                                }
                                if std::mem::take(&mut view.focus_composer) {
                                    response.request_focus();
                                }
                                if response.has_focus()
                                    && ui.input(|input| input.key_pressed(Key::Enter) && !input.modifiers.shift)
                                {
                                    send = true;
                                }
                            });
                        })
                        .response
                        .rect
                })
                .inner;
            if let Some((at, end, who)) = point_list(ui, view, palette, who.color, pill) {
                write_name(draft, at, end, &who, view);
                view.focus_composer = true;
                pointed.push(who);
            }
            if !commands.is_empty() && !view.command_closed {
                let chosen = &mut view.command_chosen;
                let (_, clicked) = extras::command_list(ui, palette, who.color, pill, &commands, chosen);
                command_pick = command_pick.or(clicked);
            }
            // A command chosen from the list goes as it is, in the place of what was being typed.
            if let Some(command) = command_pick.and_then(|index| commands.get(index)) {
                draft.clear();
                say = Some(service::command_words(command));
                view.focus_composer = true;
            }
            // The attach button, level with the bottom edge of the box.
            let rect = Rect::from_min_size(
                pos2(pill.left() - at_left * (gap + button), pill.bottom() - button),
                vec2(button, button),
            );
            let response = ui.interact(rect, egui::Id::unique("composer-attach"), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, !picking, "Anexar"));
            let hovered = response.hovered() && !picking;
            ui.painter().circle_filled(
                rect.center(),
                button / 2.0,
                if hovered { palette.selected } else { palette.raised },
            );
            let ink = if hovered { palette.text } else { palette.weak };
            icons::draw(ui.painter(), rect.center(), 22.0, Icon::Paperclip, ink);
            let response = response
                .on_hover_text("Anexar fotos, vídeos, áudios e arquivos")
                .on_hover_cursor(if picking { egui::CursorIcon::Default } else { egui::CursorIcon::PointingHand });
            if !picking {
                menu::dropdown(&response, palette, menu::NARROW, |ui| {
                    if menu::item(ui, palette, Icon::Photo, "Fotos, vídeos e arquivos…") {
                        action = Some(Action::Attach);
                    }
                    if who.caps.contact_card && menu::item(ui, palette, Icon::Person, "Contato…") {
                        action = Some(Action::ShareContact);
                    }
                });
            }

            // The sticker button, between the attach button and the box.
            if who.caps.stickers {
                let rect =
                    Rect::from_min_size(pos2(pill.left() - gap - button, pill.bottom() - button), vec2(button, button));
                view.sticker_button = Some(rect);
                let response = ui.interact(rect, egui::Id::unique("composer-stickers"), Sense::click());
                response.widget_info(|| WidgetInfo::selected(Role::Button, true, shelf_open, "Figurinhas"));
                let lit = response.hovered() || shelf_open;
                ui.painter().circle_filled(
                    rect.center(),
                    button / 2.0,
                    if lit { palette.selected } else { palette.raised },
                );
                icons::draw(
                    ui.painter(),
                    rect.center(),
                    22.0,
                    Icon::Sticker,
                    if lit { palette.text } else { palette.weak },
                );
                if response.on_hover_text("Figurinhas").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    action = Some(Action::Stickers);
                }
            }

            // The send button sits beside the pill, level with its bottom edge. With nothing typed
            // it is the microphone: a voice note is what there is to send.
            let rect = Rect::from_min_size(pos2(pill.right() + gap, pill.bottom() - button), vec2(button, button));
            let response = ui.interact(rect, egui::Id::unique("composer-send"), Sense::click());
            let label = if has_text { "Enviar" } else { "Gravar nota de voz" };
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
            let fill = match (has_text, response.hovered()) {
                (false, false) => palette.raised,
                (false, true) => palette.selected,
                (true, true) => mix(who.color, Color32::WHITE, 0.14),
                (true, false) => who.color,
            };
            ui.painter().circle_filled(rect.center(), button / 2.0, fill);
            if has_text {
                icons::draw(ui.painter(), rect.center() + vec2(1.0, 0.0), 22.0, Icon::Send, on_color(who.color));
            } else {
                let ink = if response.hovered() { palette.text } else { palette.weak };
                icons::draw(ui.painter(), rect.center(), 22.0, Icon::Mic, ink);
            }
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if has_text {
                "Enviar (Enter)"
            } else {
                "Gravar uma nota de voz"
            });
            if response.clicked() {
                if has_text {
                    send = true;
                    view.focus_composer = true;
                } else {
                    record = true;
                }
            }
        });
    if record {
        let longest = Duration::from_millis(u64::from(zapspace_media::voice::MAX_MS));
        view.recorder =
            Some(if view.pretend_microphone { Recorder::pretend(longest) } else { Recorder::start(longest) });
    }
    match take {
        Take::Going => {}
        Take::Discard => {
            view.recorder = None;
            view.review = None;
            view.voice_once = false;
            view.focus_composer = true;
        }
        Take::Lost => {
            view.recorder = None;
            view.voice_once = false;
            model.notice = Some("O microfone parou de responder e a gravação foi descartada.".to_owned());
        }
        Take::CannotPlay => model.notice = Some("Não foi possível tocar a gravação.".to_owned()),
        Take::Stop => {
            // Stopped to be heard first. One that cannot be sent is said so now, not after the listening.
            if let Some(recording) = view.recorder.take().map(Recorder::finish) {
                match unfit(&recording) {
                    Some(why) => model.notice = Some(why.to_owned()),
                    None => view.review = Some(Review::new(recording, view.pretend_microphone)),
                }
            }
        }
        Take::Send => {
            let recording =
                view.recorder.take().map(Recorder::finish).or_else(|| view.review.take().map(Review::into_recording));
            if let Some(recording) = recording {
                match unfit(&recording) {
                    Some(why) => model.notice = Some(why.to_owned()),
                    None => {
                        model.send_voice(recording, view.voice_once);
                        view.stick = true;
                    }
                }
            }
            // The next one is a voice note like any other until the user says otherwise.
            view.voice_once = false;
            view.focus_composer = true;
        }
    }
    if cancel_preparing && let Some(target) = model.attach_target() {
        for job in model.attach.preparing_for(&target) {
            model.attach.cancel_preparing(job.id);
        }
    }
    if cancel_edit {
        model.cancel_edit();
        view.focus_composer = true;
    }
    if cancel_reply {
        model.replying = None;
        view.focus_composer = true;
    }
    if drop_page {
        model.drop_draft_page();
        view.page = None;
        view.focus_composer = true;
    }
    for person in pointed {
        model.point_at(person);
    }
    if let Some(words) = say {
        view.stick |= model.say(&words);
    } else if wrote && !send && model.draft_mut().is_some_and(|draft| !draft.trim().is_empty()) {
        // Whoever is on the other side sees that an answer is being written.
        model.wrote();
    }
    if send && model.send_draft() {
        view.stick = true;
        view.focus_composer = true;
    }
    action
}

/// What the user did with the recording this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Take {
    Going,
    Send,
    /// Stop recording and keep what was said, to hear it before sending.
    Stop,
    Discard,
    /// The recording under review could not be played.
    CannotPlay,
    /// The microphone went away.
    Lost,
}

/// Why a recording cannot be sent, if it cannot.
fn unfit(recording: &Recording) -> Option<&'static str> {
    if recording.is_silent() {
        Some(
            "O microfone não captou nenhum som. Veja se o ZapSpace tem permissão em Ajustes do Sistema, \
             Privacidade e Segurança, Microfone.",
        )
    } else if recording.duration() < Duration::from_millis(u64::from(zapspace_media::voice::MIN_MS)) {
        Some("A gravação ficou curta demais para enviar.")
    } else {
        None
    }
}

/// The round button at the left end of the box that throws the voice note away.
fn discard_button(ui: &mut Ui, palette: &Palette, rect: Rect) -> bool {
    let response = ui.interact(rect, egui::Id::unique("composer-discard"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Descartar a gravação"));
    let hovered = response.hovered();
    ui.painter().circle_filled(
        rect.center(),
        rect.width() / 2.0,
        if hovered { palette.selected } else { palette.raised },
    );
    icons::draw(ui.painter(), rect.center(), 22.0, Icon::Trash, if hovered { palette.alert } else { palette.weak });
    response.on_hover_text("Descartar a gravação (Esc)").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
        || ui.input(|input| input.key_pressed(Key::Escape))
}

/// The round button at the right end of the box that sends the voice note.
fn send_voice_button(ui: &mut Ui, who: &Who, rect: Rect) -> bool {
    let response = ui.interact(rect, egui::Id::unique("composer-send-voice"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Enviar a nota de voz"));
    let fill = if response.hovered() { mix(who.color, Color32::WHITE, 0.14) } else { who.color };
    ui.painter().circle_filled(rect.center(), rect.width() / 2.0, fill);
    icons::draw(ui.painter(), rect.center() + vec2(1.0, 0.0), 22.0, Icon::Send, on_color(who.color));
    response.on_hover_text("Enviar a nota de voz").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A small round button inside the pill of the voice note: stop, play.
fn pill_button(ui: &mut Ui, who: &Who, center: egui::Pos2, id: &'static str, icon: Icon, label: &'static str) -> bool {
    let rect = Rect::from_center_size(center, vec2(34.0, 34.0));
    let response = ui.interact(rect, egui::Id::unique(id), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let fill = if response.hovered() { mix(who.color, Color32::WHITE, 0.14) } else { who.color };
    ui.painter().circle_filled(center, 15.0, fill);
    icons::draw(ui.painter(), center, 17.0, icon, on_color(who.color));
    response.on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// "1" in a ring, inside the pill of the voice note: lit when the voice note goes to be
/// heard a single time. A click turns it on or off.
fn once_button(ui: &mut Ui, palette: &Palette, who: &Who, center: egui::Pos2, on: &mut bool) {
    let rect = Rect::from_center_size(center, vec2(34.0, 34.0));
    let response = ui.interact(rect, egui::Id::unique("composer-once"), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let lit = *on;
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, lit, "Visualização única"));
    let painter = ui.painter();
    let ink = if lit {
        painter.circle_filled(center, 15.0, who.color);
        on_color(who.color)
    } else {
        if response.hovered() {
            painter.circle_filled(center, 15.0, palette.selected);
        }
        if response.hovered() { palette.text } else { palette.weak }
    };
    icons::draw(painter, center, 20.0, Icon::Once, ink);
    response
        .on_hover_text(if lit {
            "Visualização única: quem receber ouve uma vez só. Clique para enviar como áudio comum."
        } else {
            "Enviar como visualização única: quem receber ouve uma vez só"
        })
        .on_hover_cursor(egui::CursorIcon::PointingHand);
}

/// The message box while a stopped voice note waits: throw it away at the left, hear it in the
/// middle, send it at the right.
fn review_row(
    ui: &mut Ui,
    palette: &Palette,
    who: &Who,
    review: &mut Review,
    scratch: Option<&std::path::Path>,
    once: Option<&mut bool>,
) -> Take {
    let button = 46.0;
    let gap = ui.spacing().item_spacing.x + 2.0;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), button), Sense::hover());
    let mut take = Take::Going;
    let trash = Rect::from_min_size(row.min, vec2(button, button));
    if discard_button(ui, palette, trash) {
        take = Take::Discard;
    }
    let send = Rect::from_min_size(pos2(row.right() - button, row.top()), vec2(button, button));
    if send_voice_button(ui, who, send) {
        take = Take::Send;
    }

    let pill =
        Rect::from_min_max(pos2(trash.right() + gap, row.top() + 1.0), pos2(send.left() - gap, row.bottom() - 1.0));
    ui.painter().rect_filled(pill, pill.height() / 2.0, palette.raised);
    // At the right end of the pill, beside the button that sends it.
    let pill = match once {
        Some(on) => {
            once_button(ui, palette, who, pos2(pill.right() - 23.0, pill.center().y), on);
            Rect::from_min_max(pill.min, pos2(pill.right() - 30.0, pill.bottom()))
        }
        None => pill,
    };
    let progress = review.progress();
    if review.take_mute() && matches!(take, Take::Going) {
        take = Take::CannotPlay;
    }
    let (icon, label) = if progress.is_some() { (Icon::Stop, "Parar") } else { (Icon::Play, "Ouvir a gravação") };
    if pill_button(ui, who, pos2(pill.left() + 23.0, pill.center().y), "composer-hear", icon, label)
        && !review.toggle(scratch)
    {
        take = Take::CannotPlay;
    }
    let painter = ui.painter();
    let length = format::duration_text(review.duration().as_millis().min(u128::from(u32::MAX)) as u32);
    let length = painter.layout_no_wrap(length, fonts::medium(15.0), palette.text);
    let text_at = pos2(pill.left() + 48.0, pill.center().y - length.size().y / 2.0);
    let bars_from = text_at.x + length.size().x.max(40.0) + 16.0;
    painter.galley(text_at, length, palette.text);

    // The whole voice, from its start at the left; what was heard takes the account's colour.
    let (pitch, bar) = (4.0, 2.5);
    let count = ((pill.right() - 20.0 - bars_from) / pitch).floor().max(0.0) as usize;
    let levels = review.levels();
    let tall = pill.height() - 18.0;
    let heard = progress.unwrap_or(0.0) * count as f32;
    for index in 0..count {
        let level = if levels.is_empty() { 0 } else { levels[(index * levels.len() / count).min(levels.len() - 1)] };
        let half = (f32::from(level) / 100.0 * tall / 2.0).max(1.0);
        let ink = if (index as f32) < heard { who.color } else { palette.text.gamma_multiply(0.55) };
        let x = bars_from + index as f32 * pitch;
        painter.rect_filled(Rect::from_center_size(pos2(x, pill.center().y), vec2(bar, half * 2.0)), 1.0, ink);
    }
    if progress.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }
    take
}

/// The message box while a voice note is being recorded: throw it away at the left, how long
/// it is and how loud the voice comes in, and send at the right.
fn recording_row(ui: &mut Ui, palette: &Palette, who: &Who, recorder: &Recorder, once: Option<&mut bool>) -> Take {
    recorder.tick();
    let button = 46.0;
    let gap = ui.spacing().item_spacing.x + 2.0;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), button), Sense::hover());
    let mut take = Take::Going;

    let rect = Rect::from_min_size(row.min, vec2(button, button));
    if discard_button(ui, palette, rect) {
        take = Take::Discard;
    }
    let left = rect.right() + gap;

    let rect = Rect::from_min_size(pos2(row.right() - button, row.top()), vec2(button, button));
    if send_voice_button(ui, who, rect) {
        take = Take::Send;
    }

    let pill = Rect::from_min_max(pos2(left, row.top() + 1.0), pos2(rect.left() - gap, row.bottom() - 1.0));
    ui.painter().rect_filled(pill, pill.height() / 2.0, palette.raised);
    // Stop here to hear it before it goes.
    let stop_at = pos2(pill.right() - 23.0, pill.center().y);
    if pill_button(ui, who, stop_at, "composer-stop", Icon::Stop, "Parar e ouvir antes de enviar") {
        take = Take::Stop;
    }
    let pill = Rect::from_min_max(pill.min, pos2(pill.right() - 30.0, pill.bottom()));
    let pill = match once {
        Some(on) => {
            once_button(ui, palette, who, pos2(pill.right() - 29.0, pill.center().y), on);
            Rect::from_min_max(pill.min, pos2(pill.right() - 36.0, pill.bottom()))
        }
        None => pill,
    };
    let painter = ui.painter();
    // The light that says "recording" breathes, so a still window is not mistaken for a stuck one.
    let beat = (ui.input(|input| input.time) * 3.2).sin() as f32 * 0.5 + 0.5;
    painter.circle_filled(
        pos2(pill.left() + 22.0, pill.center().y),
        5.0,
        palette.alert.gamma_multiply(0.45 + 0.55 * beat),
    );
    let length = format::duration_text(recorder.elapsed().as_millis().min(u128::from(u32::MAX)) as u32);
    let length = painter.layout_no_wrap(length, fonts::medium(15.0), palette.text);
    let text_at = pos2(pill.left() + 36.0, pill.center().y - length.size().y / 2.0);
    let bars_from = text_at.x + length.size().x.max(40.0) + 16.0;
    painter.galley(text_at, length, palette.text);

    // The voice, newest at the right, running to the left as it is spoken.
    let (pitch, bar) = (4.0, 2.5);
    let room = ((pill.right() - 20.0 - bars_from) / pitch).floor().max(0.0) as usize;
    let levels = recorder.meter(room);
    let tall = pill.height() - 18.0;
    for (index, level) in levels.iter().rev().enumerate() {
        let x = pill.right() - 20.0 - index as f32 * pitch;
        let half = (f32::from(*level) / 100.0 * tall / 2.0).max(1.0);
        let ink = if *level > 4 { who.color } else { palette.weak.gamma_multiply(0.6) };
        painter.rect_filled(Rect::from_center_size(pos2(x, pill.center().y), vec2(bar, half * 2.0)), 1.0, ink);
    }

    ui.ctx().request_repaint_after(Duration::from_millis(60));
    if recorder.is_broken() {
        return Take::Lost;
    }
    if recorder.is_full() {
        return Take::Send;
    }
    take
}

/// "Preparando 2 arquivos…" above the box, with a way to give up. Returns whether the user did.
fn preparing_line(ui: &mut Ui, palette: &Palette, jobs: &[(u64, String)]) -> bool {
    let text = match jobs {
        [(_, name)] => format!("Preparando \"{name}\"…"),
        many => format!("Preparando {} arquivos…", many.len()),
    };
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(text).font(fonts::regular(12.0)).color(palette.weak));
        let button = egui::Button::new(egui::RichText::new("Cancelar").font(fonts::medium(12.0)).color(palette.text))
            .frame(false);
        cancel = ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
    });
    ui.add_space(4.0);
    cancel
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// A message laid out: the text blocks and how big the bubble is.
struct Bubble<'a> {
    sender: Option<Arc<Galley>>,
    /// The topic of the group it was written in, over the first message of a run in it.
    topic: Option<Arc<Galley>>,
    /// "Encaminhada", over a message that was sent on from another conversation.
    forwarded: Option<Arc<Galley>>,
    label: Option<Arc<Galley>>,
    body: Option<Arc<Galley>>,
    /// The message it answers: who wrote it, and what it said.
    quote: Option<(Arc<Galley>, Arc<Galley>)>,
    time: Arc<Galley>,
    mark_width: f32,
    /// The web addresses in `body`.
    links: Vec<format::Link>,
    /// What a click does in a `body` the service dressed, by the letters it is on.
    taps: Vec<(std::ops::Range<usize>, Tap)>,
    /// The letters of `body` that are somebody else's words.
    quotes: Vec<std::ops::Range<usize>>,
    /// How many saw the post, beside its time.
    views: Option<Arc<Galley>>,
    /// The room the buttons of the message take under the bubble.
    buttons_room: f32,
    /// The time sits at the end of the last line of text instead of under it.
    inline: bool,
    /// What takes the place of the text: a picture, or the card of a sound or of a file.
    media: Option<media::Plan<'a>>,
    /// What takes the place of the text of a shared contact: its card.
    contact: Option<ContactCard>,
    /// The page of the address in the words, over them.
    page: Option<linkcard::Card>,
    /// The message is a picture and nothing else, so its time is written on the picture.
    stamped: bool,
    /// The message is a sound and nothing else, so its time shares the line that says how long it is.
    tucked: bool,
    size: egui::Vec2,
}

impl<'a> Bubble<'a> {
    fn build(painter: &Painter, row: &'a Row, max_width: f32, palette: &Palette) -> Self {
        let message = &row.message;
        let mut media = media::plan(message, max_width, PAD_X);
        // The first of the photos drawn together stands for all of them.
        let album = match &row.album {
            Album::First(head) => Some(head),
            _ => None,
        };
        if let Some(plan) = media.as_mut().filter(|_| album.is_some()) {
            plan.size = media::album_size(max_width);
        }
        let picture = media.as_ref().is_some_and(media::Plan::is_picture);
        // A picture sets the width of its bubble, and what is written under it wraps to that width.
        let width = match &media {
            Some(plan) if picture => plan.size.x + 2.0 * media::FRAME_PAD,
            _ => max_width,
        };
        let inner = (width - 2.0 * PAD_X).max(80.0);
        let sender = row.show_sender.then(|| {
            let index = format::tint_index(&message.sender, AVATARS.len());
            let color = if palette.dark { mix(AVATARS[index], Color32::WHITE, 0.4) } else { AVATARS[index] };
            painter.layout(sender_name(row), fonts::semibold(12.5), color, inner)
        });
        let extra = message.extra.as_ref();
        let topic = row
            .topic()
            .filter(|_| row.show_topic)
            .map(|topic| painter.layout_job(one_line(topic.to_owned(), fonts::medium(12.0), palette.link(), inner)));
        let forwarded = (message.forwarded && message.kind != MessageKind::Revoked)
            .then(|| painter.layout_no_wrap("Encaminhada".to_owned(), fonts::regular(12.0), palette.weak));
        let contact =
            (message.kind == MessageKind::Contact).then(|| ContactCard::build(painter, message, inner, palette));
        let label = (message.kind != MessageKind::Text && media.is_none() && contact.is_none()).then(|| {
            if let Some(once) = message.once() {
                // What it is, after its mark, and under it what can be done about it.
                let (what, about) = format::once_lines(message, once);
                let ink = if message.can_open_once() { palette.text } else { palette.weak };
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = inner;
                job.append(what, ONCE_MARK, egui::TextFormat::simple(fonts::medium(BODY - 1.0), ink));
                job.append("\n", 0.0, egui::TextFormat::simple(fonts::regular(12.0), palette.weak));
                job.append(about, ONCE_MARK, egui::TextFormat::simple(fonts::regular(12.0), palette.weak));
                return painter.layout_job(job);
            }
            let name = format::kind_label(message.kind);
            painter.layout(
                if message.kind == MessageKind::Revoked { name.to_owned() } else { format!("[{name}]") },
                fonts::regular(BODY - 1.0),
                palette.weak,
                inner,
            )
        });
        let quote = message.quote.as_ref().map(|quote| {
            let room = (inner - QUOTE_INSET - 8.0).max(60.0);
            let who = row.quote_who.clone().unwrap_or_default();
            (
                painter.layout_job(one_line(who, fonts::semibold(12.5), palette.link(), room)),
                painter.layout_job(one_line(
                    quote_words(quote, row.quote_plain.as_deref()),
                    fonts::regular(13.0),
                    palette.weak,
                    room,
                )),
            )
        });
        let quote_room = if quote.is_some() { QUOTE_HEIGHT + QUOTE_GAP } else { 0.0 };
        let quote_width =
            quote.as_ref().map_or(0.0, |(who, said)| who.size().x.max(said.size().x).max(110.0) + QUOTE_INSET + 8.0);
        // The page of the address in the words, when the message went or came with one.
        let link = extra
            .and_then(|extra| extra.link.as_deref())
            .filter(|_| message.kind == MessageKind::Text && media.is_none());
        let page = link.map(|link| linkcard::Card::build(painter, link, inner, palette));
        // The words of a contact card are its name and number: the card says them. Words
        // that are an address and nothing else are said by the card of its page.
        let words = message
            .text
            .as_deref()
            .filter(|text| !text.is_empty() && contact.is_none())
            .filter(|text| link.is_none_or(|link| text.trim() != link.url));
        // Words the service dressed say themselves what is an address; in the others it is looked for.
        let spans = extra.map(|extra| extra.spans.as_slice()).filter(|spans| !spans.is_empty());
        // Words with signs typed to dress them were read when the message came: what is
        // laid out is the words without the signs, with their addresses already marked.
        let typed = row.typed.as_ref().filter(|_| spans.is_none());
        let links = match (spans, typed) {
            (None, None) => words.map(format::links).unwrap_or_default(),
            _ => Vec::new(),
        };
        let (mut taps, mut quotes) = (Vec::new(), Vec::new());
        let body = words.map(|text| {
            if let Some(typed) = typed {
                // People pointed at are found where they are among the words without signs.
                let people: Vec<_> = row
                    .mentions
                    .iter()
                    .filter(|span| text.get((*span).clone()).is_some())
                    .map(|span| typed.place(span.start)..typed.place(span.end))
                    .collect();
                let dressed = extras::dressed_pointing(&typed.text, &typed.spans, &people, false, BODY, inner, palette);
                taps = dressed.taps;
                quotes = dressed.quotes;
                return painter.layout_job(dressed.job);
            }
            if let Some(spans) = spans {
                let dressed = extras::dressed(text, spans, row.revealed, BODY, inner, palette);
                taps = dressed.taps;
                quotes = dressed.quotes;
                return painter.layout_job(dressed.job);
            }
            // People pointed at stand out; a span that does not fit the words any more is let go.
            let people: Vec<_> = row.mentions.iter().filter(|span| text.get((*span).clone()).is_some()).collect();
            if links.is_empty() && people.is_empty() {
                return painter.layout(text.to_owned(), fonts::regular(BODY), palette.text, inner);
            }
            // The same text, with its web addresses in the colour of something to click
            // and the people it points at in the colour of a name.
            let plain = egui::TextFormat::simple(fonts::regular(BODY), palette.text);
            let linked = egui::TextFormat {
                color: palette.link(),
                underline: egui::Stroke::new(1.0, palette.link()),
                ..plain.clone()
            };
            let pointed = egui::TextFormat {
                color: palette.link(),
                background: palette.link().gamma_multiply(0.16),
                ..plain.clone()
            };
            let mut marks: Vec<(std::ops::Range<usize>, &egui::TextFormat)> =
                links.iter().map(|link| (link.bytes.clone(), &linked)).collect();
            marks.extend(people.into_iter().map(|span| (span.clone(), &pointed)));
            marks.sort_by_key(|(span, _)| span.start);
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = inner;
            let mut at = 0;
            for (span, format) in marks {
                // One inside another (an address that looks like a person): the first stands.
                if span.start < at {
                    continue;
                }
                job.append(&text[at..span.start], 0.0, plain.clone());
                job.append(&text[span.clone()], 0.0, format.clone());
                at = span.end;
            }
            job.append(&text[at..], 0.0, plain);
            painter.layout_job(job)
        });
        // What is said in a sound, written down here, goes where its words would be.
        let body = body.or_else(|| {
            let sound = media.as_ref().is_some_and(media::Plan::is_sound);
            said_words(painter, row, inner, palette).filter(|_| sound)
        });
        // Who signed a post of a channel, and how many saw it, go with its time.
        let signature = extra.and_then(|extra| extra.signature.as_deref()).filter(|name| !name.trim().is_empty());
        let views = extra
            .and_then(|extra| extra.views)
            .map(|views| painter.layout_no_wrap(format::views_text(views), fonts::regular(SMALL), palette.weak));
        let stamped = picture && body.is_none() && signature.is_none() && views.is_none();
        let tucked = body.is_none() && media.as_ref().is_some_and(media::Plan::is_sound);
        let when = match album {
            Some(head) => head.time.clone(),
            None if message.edited => format!("editada {}", row.time),
            None => row.time.clone(),
        };
        let time = painter.layout_no_wrap(
            signature.map_or(when.clone(), |name| format!("{name} · {when}")),
            fonts::regular(SMALL),
            if stamped { media::STAMP_INK } else { palette.weak },
        );
        let mark_width = if message.from_me { MARK } else { 0.0 };
        let foot = time.size().x + mark_width + views.as_ref().map_or(0.0, |views| views.size().x + VIEWS_MARK);
        let buttons_room = extra.map_or(0.0, |extra| extras::buttons_height(&extra.buttons));

        // The time goes at the end of the last line of text when it fits there.
        let last_line = body.as_ref().and_then(|body| body.rows.last()).map(|last| last.rect().max.x);
        let inline = label.is_none() && last_line.is_some_and(|end| end + 10.0 + foot <= inner);

        let size = match &media {
            Some(plan) if picture => {
                let above: f32 = [&sender, &topic, &forwarded]
                    .into_iter()
                    .flatten()
                    .map(|galley| galley.size().y + ABOVE_PICTURE)
                    .sum();
                let top = if above > 0.0 || quote.is_some() { PAD_TOP } else { media::FRAME_PAD };
                let mut height = top + above + quote_room + plan.size.y;
                match &body {
                    Some(body) => {
                        height += media::CAPTION_GAP + body.size().y + PAD_BOTTOM;
                        if !inline {
                            height += time.size().y + 1.0;
                        }
                    }
                    None if stamped => height += media::FRAME_PAD,
                    // Nothing is written under it, but who signed it or how many saw it is.
                    None => height += media::CAPTION_GAP + time.size().y + 1.0 + PAD_BOTTOM,
                }
                vec2(width, height)
            }
            _ => {
                let widest = [&sender, &topic, &label, &body]
                    .into_iter()
                    .flatten()
                    .map(|galley| galley.size().x)
                    .fold(0.0, f32::max);
                let widest = media.as_ref().map_or(widest, |plan| widest.max(plan.size.x)).max(quote_width.min(inner));
                let widest = contact.as_ref().map_or(widest, |card| widest.max(card.width));
                let widest = page.as_ref().map_or(widest, |card| widest.max(card.size.x));
                let widest = forwarded.as_ref().map_or(widest, |galley| widest.max(FORWARDED_MARK + galley.size().x));
                let content = match (inline, last_line) {
                    (true, Some(end)) => widest.max(end + 10.0 + foot),
                    _ => widest.max(foot),
                };
                // The buttons of a message are as wide as its bubble: their words need room.
                let content = if buttons_room > 0.0 {
                    content.max(extras::BUTTONS_WIDTH.min(max_width) - 2.0 * PAD_X)
                } else {
                    content
                };
                let mut height = PAD_TOP + PAD_BOTTOM + quote_room;
                for galley in [&sender, &topic, &forwarded, &label].into_iter().flatten() {
                    height += galley.size().y + 2.0;
                }
                if let Some(plan) = &media {
                    height += plan.size.y + if tucked { 0.0 } else { media::CARD_GAP };
                }
                if let Some(body) = &body {
                    height += body.size().y;
                }
                if let Some(card) = &contact {
                    height += CARD_HEAD + if card.phone.is_some() { CARD_BUTTON } else { 0.0 };
                }
                if let Some(card) = &page {
                    height += card.size.y + linkcard::GAP;
                }
                if !inline && !tucked {
                    height += time.size().y + 1.0;
                }
                vec2(content + 2.0 * PAD_X, height)
            }
        };
        Self {
            sender,
            topic,
            forwarded,
            label,
            body,
            quote,
            links,
            taps,
            quotes,
            views,
            buttons_room,
            time,
            mark_width,
            inline,
            media,
            contact,
            page,
            stamped,
            tucked,
            size,
        }
    }

    /// What a row takes in the list: the day separator, if any, the room above, and the bubble.
    fn row_height(&self, row: &Row) -> f32 {
        self.size.y
            + gap(row)
            + if row.starts_day { DAY_HEIGHT } else { 0.0 }
            + if row.shown_reactions().is_empty() { 0.0 } else { REACTIONS_ROOM }
            + self.buttons_room
    }
}

/// What is said in the sound of `row`, as it was written down here, under a word that says
/// nobody typed it; or that it is being written down right now. `None` for a row that has
/// neither.
fn said_words(painter: &Painter, row: &Row, inner: f32, palette: &Palette) -> Option<Arc<Galley>> {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = inner;
    match &row.transcript {
        Some(words) => {
            let heading = if row.transcribing { "Transcrevendo de novo…\n" } else { "Transcrição\n" };
            job.append(heading, 0.0, egui::TextFormat::simple(fonts::medium(11.0), palette.weak));
            job.append(words, 0.0, egui::TextFormat::simple(fonts::regular(BODY), palette.text));
        }
        None if row.transcribing => {
            job.append("Transcrevendo…", 0.0, egui::TextFormat::simple(fonts::regular(BODY - 1.0), palette.weak));
        }
        None => return None,
    }
    Some(painter.layout_job(job))
}

/// The card of a shared contact: a face, the name and the number, and under them a line
/// that opens the chat with the person, as the phone shows it.
struct ContactCard {
    /// How wide the card is.
    width: f32,
    name: Arc<Galley>,
    /// The number, when the card has one: written, and its digits.
    phone: Option<CardPhone>,
    initials: String,
    tint: usize,
    /// Whose picture goes on the card, when the number is known.
    jid: Option<Jid>,
}

struct CardPhone {
    shown: Arc<Galley>,
    digits: String,
}

impl ContactCard {
    fn build(painter: &Painter, message: &Message, inner: f32, palette: &Palette) -> Self {
        let (name, digits) = message.text.as_deref().map_or(("", None), zapspace_model::card_parts);
        let name = if name.is_empty() {
            digits.map(format::pretty_digits).unwrap_or_else(|| "Contato".to_owned())
        } else {
            name.to_owned()
        };
        let width = CARD_WIDTH.min(inner);
        let room = width - 2.0 * CARD_FACE - 12.0;
        let jid = digits.map(|digits| Jid::new(format!("{digits}@s.whatsapp.net")));
        // The same colour the person's initials have everywhere else, when the number is known.
        let tint = format::tint_index(jid.as_ref().unwrap_or(&Jid::new(&name)), AVATARS.len());
        Self {
            width,
            initials: format::initials(&name),
            name: painter.layout_job(one_line(name, fonts::semibold(BODY), palette.text, room)),
            phone: digits.map(|digits| CardPhone {
                shown: painter.layout_job(one_line(
                    format::pretty_digits(digits),
                    fonts::regular(12.5),
                    palette.weak,
                    room,
                )),
                digits: digits.to_owned(),
            }),
            tint,
            jid,
        }
    }

    /// The face, the name and the number, from `at` (the top left of the text).
    fn paint_head(&self, painter: &Painter, at: egui::Pos2, face: Option<egui::TextureId>) {
        let center = pos2(at.x + CARD_FACE, at.y + CARD_HEAD / 2.0);
        match face {
            Some(texture) => paint::face(painter, center, CARD_FACE, texture),
            None => paint::avatar(painter, center, CARD_FACE, self.tint, &self.initials),
        }
        let left = center.x + CARD_FACE + 12.0;
        match &self.phone {
            Some(phone) => {
                let name_top = center.y - 1.0 - self.name.size().y;
                painter.galley(pos2(left, name_top), self.name.clone(), Color32::PLACEHOLDER);
                painter.galley(pos2(left, center.y + 1.0), phone.shown.clone(), Color32::PLACEHOLDER);
            }
            None => {
                painter.galley(
                    pos2(left, center.y - self.name.size().y / 2.0),
                    self.name.clone(),
                    Color32::PLACEHOLDER,
                );
            }
        }
    }

    /// The line at the bottom of the bubble that opens the chat, in `block`.
    fn paint_button(&self, painter: &Painter, block: Rect, hovered: bool, palette: &Palette) {
        if hovered {
            let corners = egui::CornerRadius { nw: 0, ne: 0, sw: RADIUS, se: RADIUS };
            painter.rect_filled(block, corners, palette.text.gamma_multiply(0.06));
        }
        painter
            .line_segment([block.left_top(), block.right_top()], Stroke::new(1.0, palette.text.gamma_multiply(0.12)));
        painter.text(block.center(), egui::Align2::CENTER_CENTER, "Conversar", fonts::medium(BODY), palette.link());
    }
}

/// The room above a bubble: more where a new run starts.
fn gap(row: &Row) -> f32 {
    if row.starts_run { GAP_RUN } else { GAP_INSIDE }
}

pub(super) fn sender_name(row: &Row) -> String {
    let message = &row.message;
    message
        .sender_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| format::phone_text(&message.sender))
        .unwrap_or_else(|| message.sender.user().to_owned())
}

/// Words on one line of at most `room`, cut short with "…".
pub(super) fn one_line(text: String, font: egui::FontId, color: Color32, room: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap = egui::text::TextWrapping { max_width: room, max_rows: 1, break_anywhere: true, ..Default::default() };
    job
}

/// What a quote says on its one line: the words, or what kind of thing it was.
fn quote_words(quote: &zapspace_model::Quote, plain: Option<&str>) -> String {
    let words = plain.unwrap_or(&quote.text).split_whitespace().collect::<Vec<_>>().join(" ");
    let kind = format::kind_label(quote.kind);
    match (words.is_empty(), kind.is_empty()) {
        (false, true) => words,
        (false, false) => format!("{kind}: {words}"),
        (true, false) => kind.to_owned(),
        (true, true) => "Mensagem".to_owned(),
    }
}

fn bubble_max(width: f32) -> f32 {
    (width * 0.66).clamp(260.0, 620.0)
}

/// What is drawn around the rows of a conversation, where the service has more than messages.
struct Around<'a> {
    /// The room kept over the first row for what is said of older history.
    top: f32,
    older: Option<OlderLine>,
    /// The sponsored message after the last row of a channel.
    promo: Option<&'a Sponsored>,
    /// The button of a program that waits for its answer: its message and its bytes.
    waits: Option<(MessageId, Vec<u8>)>,
    /// What is said in a sound can be written down here (see [`crate::scribe`]).
    scribe: bool,
}

fn messages(ui: &mut Ui, model: &mut Model, view: &mut View, palette: &Palette, who: &Who) {
    let width = ui.available_width();
    let max_width = bubble_max(width);
    let rect = ui.available_rect_before_wrap();
    paint_canvas(ui.painter(), rect, who.color, palette);

    if model.thread.as_ref().is_none_or(|thread| thread.is_empty()) {
        if model.thread.is_none() {
            return;
        }
        let older = model.older_line();
        let text = match older {
            Some(OlderLine::Asking) => "Carregando as mensagens…",
            Some(OlderLine::Failed) => "Não foi possível carregar as mensagens desta conversa.",
            _ if model.instead().is_some() => "Nenhuma mensagem aqui ainda.",
            _ => "Nenhuma mensagem aqui ainda. Escreva abaixo para começar.",
        };
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, fonts::regular(13.5), palette.weak);
        ui.allocate_rect(rect, Sense::hover());
        if older == Some(OlderLine::Failed) {
            let room = Rect::from_center_size(rect.center() + vec2(0.0, 28.0), vec2(rect.width(), 24.0));
            let again = ui.painter().layout_no_wrap("Tentar de novo".to_owned(), fonts::semibold(13.0), palette.link());
            let spot = Rect::from_center_size(room.center(), again.size()).expand(4.0);
            ui.painter().galley(spot.shrink(4.0).min, again, palette.link());
            let response = ui.interact(spot, ui.make_persistent_id("older-again-empty"), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Tentar de novo"));
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                model.want_older(true);
            }
        }
        // What the service keeps of a chat that has nothing here is asked for once.
        model.want_older(false);
        extras::toast(ui, rect, model, palette);
        return;
    }
    // Read before the rows are taken hold of: what goes around them.
    let promo = model.sponsored_here().first().cloned();
    let around = Around {
        top: if model.older_on_demand() { extras::OLDER_ROOM } else { 0.0 },
        older: model.older_line(),
        promo: promo.as_ref(),
        waits: model
            .service
            .pressing
            .as_ref()
            .filter(|pressing| view.key.as_ref() == Some(&pressing.place))
            .map(|pressing| (pressing.message.clone(), pressing.data.clone())),
        scribe: model.scribe.can(),
    };
    // The sounds of this chat that are being written down: their rows say so.
    let listening =
        model.thread.as_ref().map(|thread| model.scribe.busy_in(thread.account, &thread.chat)).unwrap_or_default();
    let tail = around
        .promo
        .map_or(0.0, |post| extras::PROMO_GAP + extras::Promo::build(ui.painter(), post, max_width, palette).size.y);
    // Older history the service gave lands before what is on screen, like a page read from disk.
    view.prepended += model.service.take_older_added();
    let Some(thread) = model.thread.as_mut() else {
        return;
    };

    // Measure what has no height yet: new rows, rows whose neighbours changed what is drawn
    // above them, or everything after a change of width.
    if (view.wrap - max_width).abs() > 0.5 {
        for row in thread.rows_mut() {
            row.height = 0.0;
        }
        view.wrap = max_width;
    }
    // How much the first row that was already loaded grew or shrank, when older rows were put before it.
    // Photos drawn together with those just added change as one.
    let mut first_old_delta = 0.0;
    {
        let painter = ui.painter().clone();
        let old = view.prepended..thread.album_around(view.prepended).end.max(view.prepended + 1);
        for (index, row) in thread.rows_mut().iter_mut().enumerate() {
            row.transcribing = !listening.is_empty() && listening.contains(&row.message.id);
            let key = row.layout_key();
            if row.album == Album::Inside {
                // The first of them has the room of all.
                if old.contains(&index) {
                    first_old_delta -= row.height;
                }
                row.height = 0.0;
                continue;
            }
            if row.height <= 0.0 || row.measured_key != key {
                let before = row.height;
                let height = Bubble::build(&painter, row, max_width, palette).row_height(row);
                row.height = height;
                row.measured_key = key;
                if before > 0.0 && old.contains(&index) {
                    first_old_delta += row.height - before;
                }
            }
        }
    }

    // Older rows were added above what the reader sees: move by their height, and by the change
    // in the row that used to be first (it may have lost its day separator or its name).
    let mut forced_offset = None;
    if view.prepended > 0 {
        let added: f32 = thread.rows().iter().take(view.prepended).map(|row| row.height).sum();
        forced_offset = Some(view.offset + added + first_old_delta);
        view.prepended = 0;
    }
    // A scroll area that sticks to the bottom ignores any other offset asked for, so it is
    // told to let go for the frame in which the reader is taken somewhere else.
    let mut leaves_bottom = false;
    if std::mem::take(&mut view.jump_top) {
        view.stick = false;
        forced_offset = Some(0.0);
        leaves_bottom = true;
    }
    // The search found a message: it goes to the middle of what is seen.
    if let Some(seq) = model.find_goal.take()
        && let Some(index) = thread.rows().iter().position(|row| row.seq == seq)
    {
        let index = thread.album_around(index).start;
        let above: f32 = LIST_PAD + around.top + thread.rows()[..index].iter().map(|row| row.height).sum::<f32>();
        let spare = (ui.available_height() - thread.rows()[index].height).max(0.0);
        view.stick = false;
        view.prepended = 0;
        forced_offset = Some((above - spare / 2.0).max(0.0));
        leaves_bottom = true;
        ui.ctx().request_repaint();
    }
    if std::mem::take(&mut view.stick) {
        // Every height is known, so the end of the conversation is an exact position.
        let total = 2.0 * LIST_PAD + around.top + tail + thread.rows().iter().map(|row| row.height).sum::<f32>();
        forced_offset = Some((total - ui.available_height()).max(0.0));
        ui.ctx().request_repaint();
    }

    let mut wants_older = false;
    let mut wants_remote = false;
    let mut area = egui::ScrollArea::vertical()
        .id_salt(("messages", thread.account, thread.chat.as_str()))
        .auto_shrink([false, false])
        .stick_to_bottom(!leaves_bottom);
    if let Some(offset) = forced_offset {
        area = area.vertical_scroll_offset(offset);
    }
    // The scroll area takes any position past the end it knew last frame for an overscroll: it
    // springs back from it and then coasts, asking for a frame sixty times a second for seconds.
    // A position asked for here is past that end whenever rows were just added, and it is where
    // the reader has to be, so the elastic is off for the one frame that moves them.
    let elastic = ui.spacing().scroll.kinetic.rubber_band;
    if forced_offset.is_some() && elastic {
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
    }
    let thread_ref: &Thread = thread;
    let loaded = thread_ref.rows().len();
    let archive = Arc::clone(model.tabs[who.tab].handle.archive());
    view.thumbs.begin_frame();
    view.movers.begin_frame();
    for (account, seq) in model.thumbed.drain(..) {
        view.thumbs.forget(account, seq);
    }
    let opened = &model.opened;
    let sending = &model.sending;
    let found = model.find.as_ref().and_then(Find::seq);
    // A message gone to from its answer stands out for a moment, as a hit of the search does.
    let jumped = model.jumped.filter(|(_, since)| since.elapsed().as_secs_f64() < JUMP_SHOWN);
    if let Some((_, since)) = jumped {
        let left = (JUMP_SHOWN - since.elapsed().as_secs_f64()).max(0.0);
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left + 0.02));
    }
    let found = jumped.map(|(seq, _)| seq).or(found);
    let picked = model.picked.as_deref();
    let mut acts = Vec::new();
    let mut previews =
        Previews::new(&mut view.thumbs, &mut view.movers, &model.sticker_files, &archive, thread_ref.account);
    // The picture of the person on a shared contact card: their WhatsApp profile picture, as
    // the phone shows it (the card itself carries none).
    let card_face = |ctx: &egui::Context, jid: &Jid| {
        let tab = model.tabs.get(who.tab).filter(|_| who.channel == Channel::WhatsApp)?;
        model.faces.borrow_mut().get(ctx, &tab.handle, jid)
    };
    let output = area.show_viewport(ui, |ui, viewport| {
        if viewport.min.y < LOAD_AHEAD {
            // What is kept here comes first; past it, the service is asked where it can be.
            wants_older = thread_ref.older().is_some();
            wants_remote = !wants_older;
        }
        draw_rows(
            ui,
            viewport,
            thread_ref,
            max_width,
            palette,
            who,
            &around,
            &mut previews,
            &card_face,
            opened,
            sending,
            found,
            picked,
            &mut view.swipe,
            &mut acts,
        )
    });
    if forced_offset.is_some() && elastic {
        ui.spacing_mut().scroll.kinetic.rubber_band = true;
    }
    view.offset = output.state.clamped_offset().y;
    if output.inner != view.first_seen {
        tracing::debug!(first = ?output.inner, offset = view.offset, loaded, "the first message in view changed");
        view.first_seen = output.inner;
    }
    if let Some(wanted) = forced_offset
        && (view.offset - wanted).abs() > 1.0
    {
        tracing::debug!(wanted, actual = view.offset, "the scroll position did not take the offset asked for");
    }
    let furthest = (output.content_size.y - output.inner_rect.height()).max(0.0);
    view.at_bottom = view.offset >= furthest - 6.0;
    if view.at_bottom {
        view.unseen = 0;
    }

    obey(model, view, acts);
    if wants_remote {
        model.want_older(false);
    }
    if wants_older {
        let added = model.load_older();
        if added > 0 {
            view.prepended += added;
            ui.ctx().request_repaint();
        }
    }
    fade_under_header(ui.painter(), output.inner_rect, palette);
    if palette.neon {
        let area = output.inner_rect;
        let turn = crate::theme::beat(ui.ctx(), 7.0);
        paint::streak(ui.painter(), area.left_top(), area.width(), who.color, turn);
    }
    if !view.at_bottom {
        jump_button(ui, output.inner_rect, view, palette, who);
    }
    extras::toast(ui, output.inner_rect, model, palette);
    find_box(ui, output.inner_rect, model, view, palette);
}

/// Does what was asked of the messages.
pub(super) fn obey(model: &mut Model, view: &mut View, acts: Vec<RowAct>) {
    for act in acts {
        match act {
            RowAct::Open(message, part, want) => model.open_media(&message, part, want),
            RowAct::OpenOnce(message) => model.open_once(&message),
            RowAct::StopSound => model.opened.stop_sound(),
            RowAct::Seek(message, part, to) => model.seek_media(&message, part, to),
            RowAct::Speed => model.opened.next_speed(),
            RowAct::Transcribe(message) => model.transcribe_media(&message),
            RowAct::Retry(id) => {
                model.retry_send(&id);
                view.stick = true;
            }
            RowAct::Discard(id) => model.discard_send(&id),
            RowAct::Cancel(id) => model.cancel_send(&id),
            RowAct::Edit(id, text) => {
                model.begin_edit(&id, &text);
                view.focus_composer = true;
            }
            RowAct::Revoke(id) => model.ask_revoke(vec![id]),
            RowAct::Remove(id) => model.ask_remove(vec![id]),
            RowAct::Preview(id) => model.preview_sticker(&id),
            RowAct::PagePicture(id) => model.want_link_picture(&id),
            RowAct::React(id, emoji) => model.react(&id, emoji),
            RowAct::Ask(asked) => view.asked = Some(asked),
            RowAct::Reply(id) => {
                model.begin_reply(&id);
                view.focus_composer = true;
            }
            RowAct::ReplyPrivately(id) => view.focus_composer |= model.reply_privately(&id),
            RowAct::Jump(id) => model.show_message(&id),
            RowAct::Pick(id) => model.toggle_pick(&id),
            RowAct::PickAll(ids) => model.pick_all(&ids),
            RowAct::SaveAll(messages) => model.save_files(&messages),
            RowAct::SaveAllAs(messages) => model.save_files_as(&messages),
            RowAct::OpenAlbum(id) => view.album = Some(id),
            RowAct::PickThrough(id) => model.pick_through(&id),
            RowAct::ChatWith(phone) => model.chat_with_card(&phone),
            RowAct::Reached(id) => model.ask_reached(&id),
            RowAct::AskOpen(url) => model.service.open_asked = Some(url),
            RowAct::Mention(name) => model.find_mentioned(&name),
            RowAct::Say(words) => view.stick |= model.say(&words),
            RowAct::Reveal(seq) => {
                let rows = model.thread.as_mut().map(Thread::rows_mut).unwrap_or_default();
                if let Some(row) = rows.iter_mut().find(|row| row.seq == seq) {
                    row.revealed = true;
                }
            }
            RowAct::Press(id, row, column) => view.stick |= model.press_button(&id, row, column),
            RowAct::OlderAgain => model.want_older(true),
            RowAct::PromoSeen(token) => model.sponsored_seen(&token),
            RowAct::PromoOpen(token, url) => {
                // The words of the button are the advertiser's: the address is shown before it opens.
                if let Some(url) = dress::address(&url) {
                    model.sponsored_clicked(&token);
                    model.service.open_asked = Some(url);
                }
            }
        }
    }
}

/// The box of the search inside the chat, over the top right corner of the messages.
fn find_box(ui: &mut Ui, area: Rect, model: &mut Model, view: &mut View, palette: &Palette) {
    let Some(find) = model.find.as_mut() else {
        view.focus_find = false;
        return;
    };
    let size = vec2(area.width().min(380.0) - 24.0, 42.0);
    let at = pos2(area.right() - size.x - 16.0, area.top() + 12.0);
    let (mut changed, mut step, mut close) = (false, 0_isize, false);
    egui::Area::new(egui::Id::unique("find_in_chat_box")).order(egui::Order::Foreground).fixed_pos(at).show(
        ui.ctx(),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter().clone();
            painter.rect_filled(rect.translate(vec2(0.0, 2.0)).expand(1.0), 13.0, Color32::from_black_alpha(40));
            painter.rect_filled(rect, 12.0, palette.panel);
            painter.rect_stroke(rect, 12.0, Stroke::new(1.0, palette.hover), egui::StrokeKind::Inside);
            icons::draw(&painter, pos2(rect.left() + 20.0, rect.center().y), 16.0, Icon::Search, palette.weak);

            // From the right: close, newer, older, and how many there are.
            let mut right = rect.right() - 6.0;
            let mut button = |ui: &mut Ui, name: &str, icon: Icon, hint: &str, on: bool| {
                let spot = Rect::from_center_size(pos2(right - 15.0, rect.center().y), vec2(28.0, 28.0));
                right -= 30.0;
                let sense = if on { Sense::click() } else { Sense::hover() };
                let response = ui.interact(spot, ui.make_persistent_id(name), sense);
                response.widget_info(|| WidgetInfo::labeled(Role::Button, on, hint));
                let lit = on && response.hovered();
                if lit {
                    painter.rect_filled(spot, 9.0, palette.hover);
                }
                let color = if lit {
                    palette.text
                } else if on {
                    palette.weak
                } else {
                    mix(palette.panel, palette.weak, 0.4)
                };
                icons::draw(&painter, spot.center(), 14.0, icon, color);
                on && response.on_hover_text(hint).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
            };
            let some = find.count() > 0;
            close = button(ui, "find_close", Icon::Close, "Fechar a busca (Esc)", true);
            if button(ui, "find_newer", Icon::ChevronDown, "Mais recente (Shift+Enter)", some) {
                step = -1;
            }
            if button(ui, "find_older", Icon::ChevronUp, "Mais antiga (Enter)", some) {
                step = 1;
            }
            let count = if find.query.trim().is_empty() {
                String::new()
            } else if !some {
                "Nada encontrado".to_owned()
            } else {
                format!("{} de {}{}", find.place(), find.count(), if find.full() { "+" } else { "" })
            };
            let galley = painter.layout_no_wrap(count, fonts::regular(12.5), palette.weak);
            right -= 6.0 + galley.size().x;
            painter.galley(pos2(right, rect.center().y - galley.size().y / 2.0), galley, palette.weak);

            let edit_area = Rect::from_min_max(pos2(rect.left() + 38.0, rect.top()), pos2(right - 8.0, rect.bottom()));
            let mut edit_ui =
                ui.new_child(egui::UiBuilder::new().max_rect(edit_area).layout(Layout::left_to_right(Align::Center)));
            let response = edit_ui.add(
                TextEdit::singleline(&mut find.query)
                    .hint_text("Buscar nesta conversa")
                    .font(fonts::regular(14.0))
                    .desired_width(edit_area.width())
                    .frame(egui::Frame::NONE),
            );
            changed = response.changed();
            let (enter, shift, escape) = ui
                .input(|input| (input.key_pressed(Key::Enter), input.modifiers.shift, input.key_pressed(Key::Escape)));
            if response.lost_focus() && enter {
                // Enter in a one-line box lets go of it: the search goes on, and so does the cursor.
                step = if shift { -1 } else { 1 };
                response.request_focus();
            } else if (response.has_focus() || response.lost_focus()) && escape {
                close = true;
            }
            if std::mem::take(&mut view.focus_find) {
                response.request_focus();
            }
        },
    );
    if close {
        model.close_find();
        view.focus_composer = true;
    } else if changed {
        model.find_changed();
    } else if step != 0 {
        model.find_step(step);
    }
}

/// A soft shadow under the header, so that messages scrolling beneath it fade out instead of being cut.
fn fade_under_header(painter: &Painter, area: Rect, palette: &Palette) {
    let band = Rect::from_min_size(area.min, vec2(area.width(), 14.0));
    let top = Color32::from_black_alpha(if palette.dark { 70 } else { 22 });
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(band.left_top(), top);
    mesh.colored_vertex(band.right_top(), top);
    mesh.colored_vertex(band.right_bottom(), Color32::TRANSPARENT);
    mesh.colored_vertex(band.left_bottom(), Color32::TRANSPARENT);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// The round button that takes the reader to the newest message.
fn jump_button(ui: &mut Ui, area: Rect, view: &mut View, palette: &Palette, who: &Who) {
    let center = pos2(area.right() - 40.0, area.bottom() - 38.0);
    let rect = Rect::from_center_size(center, vec2(42.0, 42.0));
    let response = ui.interact(rect, ui.make_persistent_id("jump_to_newest"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Ir para a mensagem mais recente"));
    let painter = ui.painter();
    painter.circle_filled(center + vec2(0.0, 2.0), 21.0, Color32::from_black_alpha(70));
    painter.circle_filled(center, 21.0, if response.hovered() { palette.selected } else { palette.raised });
    icons::draw(painter, center, 18.0, Icon::ChevronDown, palette.text);
    if view.unseen > 0 {
        let text = format::badge_text(view.unseen.min(u32::MAX as usize) as u32);
        paint::pill(painter, pos2(rect.right() + 4.0, rect.top() + 2.0), &text, who.color, on_color(who.color));
    }
    if response.on_hover_text("Ir para a mensagem mais recente").clicked() {
        view.stick = true;
        ui.ctx().request_repaint();
    }
}

/// What the user asked of a message, from its bubble.
pub(super) enum RowAct {
    /// See, hear, look at or keep the file it carries.
    Open(Box<Message>, MediaPart, Want),
    /// Open what was sent to be seen a single time: after this it cannot be opened again.
    OpenOnce(Box<Message>),
    /// Stop the sound that plays.
    StopSound,
    /// Go on with its sound from a place in it, from 0 to 1 of the way through.
    Seek(Box<Message>, MediaPart, f32),
    /// Play the sound that plays, and the ones after it, faster.
    Speed,
    /// Write down what is said in the sound of this message.
    Transcribe(Box<Message>),
    /// Send again one that failed.
    Retry(MessageId),
    /// Throw away one that failed.
    Discard(MessageId),
    /// Give up on one that has not gone out yet.
    Cancel(MessageId),
    /// Put the words of one that was sent in the box, to rewrite them.
    Edit(MessageId, String),
    /// Take back, for everyone, one that was sent.
    Revoke(MessageId),
    Remove(MessageId),
    /// Bring the file of a sticker or a photo that has no picture, to show it.
    Preview(MessageId),
    /// Bring the picture of the page that came with its words.
    PagePicture(MessageId),
    /// Answer one with an emoji, or take the answer back.
    React(MessageId, Option<&'static str>),
    /// Something the window opens a sheet for.
    Ask(Asked),
    /// Make the next text an answer to this one.
    Reply(MessageId),
    /// Answer it in the chat with whoever wrote it, not in the group it is in.
    ReplyPrivately(MessageId),
    /// Go to the message this one answers.
    Jump(MessageId),
    /// Pick it to be sent on with others, or let go of it.
    Pick(MessageId),
    /// Pick all of these, or let go of them when all are picked.
    PickAll(Vec<MessageId>),
    /// Save the files of all of these.
    SaveAll(Vec<Message>),
    /// The same where the user says.
    SaveAllAs(Vec<Message>),
    /// See all the photos drawn together with this one.
    OpenAlbum(MessageId),
    /// The same for every message from the last one picked to this one.
    PickThrough(MessageId),
    /// Open the chat with the person of a contact card, by the digits of their number.
    ChatWith(String),
    /// Show who a message sent from here reached.
    Reached(MessageId),
    /// Ask before opening an address the words do not show.
    AskOpen(String),
    /// Look for who goes by a name on the service ("@name").
    Mention(String),
    /// Send these words as they are: a command of the program of the chat.
    Say(String),
    /// Show what the message at this place hides.
    Reveal(i64),
    /// Press a button under a message: its row and its column.
    Press(MessageId, usize, usize),
    /// Ask the service again for the older history it could not give.
    OlderAgain,
    /// The sponsored message with this token is in view.
    PromoSeen(Vec<u8>),
    /// The sponsored message with this token was clicked: its address opens.
    PromoOpen(Vec<u8>, String),
}

/// What a message asks the window to open a sheet for.
pub enum Asked {
    /// The whole list of emojis, to answer the message with one.
    Emojis(MessageId),
    /// The list of chats, to send the messages on to some of them.
    Forward(Vec<Message>),
}

/// The emojis offered to answer a message with. Any other arrives and is shown; these
/// are the ones a click gives.
pub(super) const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
/// The room the reactions of a message take under its bubble.
const REACTIONS_ROOM: f32 = 18.0;

/// For how long after it was sent a text can be rewritten (WhatsApp allows 15 minutes).
const CAN_EDIT_MS: i64 = 14 * 60 * 1000;

/// Paints the rows that are in `viewport`. Returns the `seq` of the first one.
#[allow(clippy::too_many_arguments)]
fn draw_rows(
    ui: &mut Ui,
    viewport: Rect,
    thread: &Thread,
    max_width: f32,
    palette: &Palette,
    who: &Who,
    around: &Around<'_>,
    previews: &mut Previews<'_>,
    card_face: &dyn Fn(&egui::Context, &Jid) -> Option<egui::TextureId>,
    opened: &Opened,
    sending: &HashMap<(AccountId, MessageId), u8>,
    found: Option<i64>,
    picked: Option<&[MessageId]>,
    swipe: &mut Swipe,
    acts: &mut Vec<RowAct>,
) -> Option<i64> {
    let rows = thread.rows();
    let count = rows.len();
    let mut tops = Vec::with_capacity(count + 1);
    let mut y = LIST_PAD + around.top;
    for row in rows {
        tops.push(y);
        y += row.height;
    }
    tops.push(y);

    let width = ui.available_width();
    let painter = ui.painter().clone();
    let promo = around.promo.map(|post| (post, extras::Promo::build(&painter, post, max_width, palette)));
    let tail = promo.as_ref().map_or(0.0, |(_, promo)| extras::PROMO_GAP + promo.size.y);
    let (_, area) = ui.allocate_space(vec2(width, y + tail + LIST_PAD));
    let origin = area.min;
    // Over the first row: what is known of the history the service keeps.
    if let Some(line) = around.older.filter(|_| viewport.min.y < LIST_PAD + around.top) {
        let room = Rect::from_min_size(pos2(origin.x, origin.y + LIST_PAD), vec2(width, around.top - 6.0));
        if extras::older_line(ui, room, line, palette) {
            acts.push(RowAct::OlderAgain);
        }
    }
    // After the last one: the sponsored message of a channel.
    if let Some((post, promo)) = promo {
        let top = tops[count] + extras::PROMO_GAP;
        if top < viewport.max.y && top + promo.size.y > viewport.min.y {
            let rect = Rect::from_min_size(pos2(origin.x + MARGIN, origin.y + top), promo.size);
            // Seen once most of it is in view, not when its edge shows.
            if top + promo.size.y * 0.6 < viewport.max.y {
                acts.push(RowAct::PromoSeen(post.token.clone()));
            }
            if promo.show(ui, rect, palette, &post.url) {
                acts.push(RowAct::PromoOpen(post.token.clone(), post.url.clone()));
            }
        }
    }
    let now = Timestamp::now();
    let (clock, pressed) = ui.input(|input| (input.time, input.pointer.any_down()));
    if swipe.row.is_some() && swipe.wheel > 0.0 {
        // Drawn until it is over: the trackpad's movement arrives a little in each frame.
        ui.ctx().request_repaint();
    }
    // A pull of the trackpad that stopped short goes back.
    if swipe.row.is_some() && swipe.wheel > 0.0 && !pressed && clock - swipe.wheel_at > SWIPE_STILL {
        swipe.row = None;
        swipe.pull = 0.0;
        swipe.wheel = 0.0;
    }

    let first = tops[..count].partition_point(|&top| top < viewport.min.y).saturating_sub(1);
    let first_seq = rows.get(first).map(|row| row.seq);
    for index in first..count {
        if tops[index] > viewport.max.y {
            break;
        }
        let row = &rows[index];
        if row.album == Album::Inside {
            // Drawn with the first of them.
            continue;
        }
        let message = &row.message;
        let album = match &row.album {
            Album::First(head) => Some(head),
            _ => None,
        };
        // The messages this row stands for: its own, or those of all the photos.
        let run = &rows[thread.album_around(index)];
        let mut top = origin.y + tops[index];
        if row.starts_day {
            let label = thread.clock().day_label(message.timestamp, now);
            let galley = painter.layout_no_wrap(label, fonts::medium(11.5), palette.weak);
            let pill = Rect::from_center_size(
                pos2(origin.x + width / 2.0, top + DAY_HEIGHT / 2.0 + 2.0),
                galley.size() + vec2(24.0, 11.0),
            );
            painter.rect_filled(pill, 11.0, mix(palette.canvas, palette.raised, 0.8));
            painter.galley(pill.center() - galley.size() / 2.0, galley, palette.weak);
            top += DAY_HEIGHT;
        }
        top += gap(row);

        let bubble = Bubble::build(&painter, row, max_width, palette);
        let pull = if swipe.row == Some(row.seq) { swipe.pull } else { 0.0 };
        let left = pull + if message.from_me { origin.x + width - MARGIN - bubble.size.x } else { origin.x + MARGIN };
        let rect = Rect::from_min_size(pos2(left, top), bubble.size);
        // What can be picked can be answered and sent on too.
        let answers = crate::state::can_pick(message);
        let can: Vec<&MessageId> = run
            .iter()
            .map(|row| &row.message)
            .filter(|message| crate::state::can_pick(message))
            .map(|m| &m.id)
            .collect();
        let whole = !can.is_empty();
        let taken = picked.map_or(0, |picked| can.iter().filter(|id| picked.contains(id)).count());
        let chosen = whole && taken == can.len();
        // A click on it picks what it stands for.
        let pick = || match album {
            Some(_) => RowAct::PickAll(can.iter().map(|id| (*id).clone()).collect()),
            None => RowAct::Pick(message.id.clone()),
        };
        let fill = if message.from_me { palette.outgoing(who.color) } else { palette.incoming };
        let band = Rect::from_min_max(pos2(origin.x, rect.top() - 1.0), pos2(origin.x + width, rect.bottom() + 1.0));
        if taken > 0 {
            painter.rect_filled(band, 0.0, who.color.gamma_multiply(if chosen { 0.2 } else { 0.1 }));
        }
        // The line itself, under everything on it: pulled to the right it answers the message,
        // and its left end picks the message, to send it on with others.
        let lane = ui.interact(band, ui.make_persistent_id(("lane", row.seq)), Sense::drag());
        let over = whole && ui.rect_contains_pointer(band);
        if whole && (picked.is_some() || over) {
            let mark = pos2(origin.x + MARGIN / 2.0 + 1.0, rect.center().y);
            let spot = Rect::from_min_max(pos2(origin.x, band.top()), pos2(origin.x + MARGIN + 2.0, band.bottom()));
            let mut near = false;
            if picked.is_none() {
                let margin = ui
                    .interact(spot, ui.make_persistent_id(("margin", row.seq)), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Selecionar para encaminhar, salvar ou apagar");
                margin.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, false, "Selecionar a mensagem"));
                near = margin.hovered();
                if margin.clicked() {
                    acts.push(pick());
                }
            }
            if chosen {
                painter.circle_filled(mark, PICK_MARK, who.color);
                icons::draw(&painter, mark, 13.0, Icon::Check, on_color(who.color));
            } else if taken > 0 {
                // Some of the photos, not all.
                painter.circle_filled(mark, PICK_MARK, who.color);
                let half = vec2(3.5, 0.0);
                painter.line_segment([mark - half, mark + half], Stroke::new(1.8, on_color(who.color)));
            } else {
                let ink = if near || picked.is_some() { palette.text } else { palette.weak.gamma_multiply(0.7) };
                painter.circle_stroke(mark, PICK_MARK - 0.75, Stroke::new(1.5, ink));
            }
        }
        if pull > 0.0 {
            // The arrow that says what letting go will do, once it is far enough.
            let ready = pull >= SWIPE_ANSWERS;
            let at = pos2(rect.left() - 24.0, rect.center().y);
            let ink =
                if ready { on_color(who.color) } else { palette.weak.gamma_multiply((pull / SWIPE_ANSWERS).min(1.0)) };
            if ready {
                painter.circle_filled(at, 14.0, who.color);
            }
            icons::draw(&painter, at, 17.0, Icon::Undo, ink);
        }
        paint_bubble(&painter, rect, fill, message.from_me, row.starts_run, palette);
        // Which of the photos drawn together the search is at.
        let found_here = found.and_then(|seq| run.iter().position(|row| row.seq == seq));
        if found_here.is_some() && album.is_none() {
            // The message the search is at.
            painter.rect_stroke(rect.expand(3.0), 15.0, Stroke::new(2.0, palette.accent), egui::StrokeKind::Outside);
        }
        if !row.shown_reactions().is_empty() {
            paint_reactions(&painter, rect, row, palette);
        }

        let Bubble {
            sender,
            topic,
            forwarded,
            label,
            body,
            quote,
            links,
            taps,
            quotes,
            views,
            time,
            mark_width,
            inline,
            mut media,
            contact,
            page,
            stamped,
            tucked,
            ..
        } = bubble;
        if let Some(plan) = media.as_mut().filter(|plan| plan.phase == media::Phase::Sending) {
            plan.percent = sending.get(&(thread.account, message.id.clone())).copied();
        }
        let picture = media.as_ref().is_some_and(media::Plan::is_picture);
        // Something is written over the picture: its top corners are not the bubble's.
        let has_sender = sender.is_some() || topic.is_some() || forwarded.is_some();
        let bare = picture && !has_sender && quote.is_none();
        let mut cursor = rect.top() + if bare { media::FRAME_PAD } else { PAD_TOP };
        let text_left = rect.left() + PAD_X;
        // Something to be seen a single time: how its file is doing, once it was asked for.
        let once = message.once();
        let once_busy = match once {
            Some(_) => opened.busy_at(thread.account, &thread.chat, &message.id, MediaPart::Main),
            None => Busy::Idle,
        };
        let mut once_rect = None;
        for (galley, sent_on, is_label) in
            [(sender, false, false), (topic, false, false), (forwarded, true, false), (label, false, true)]
        {
            let Some(galley) = galley else {
                continue;
            };
            let height = galley.size().y;
            let mut left = text_left;
            if is_label && once.is_some() {
                // Its mark, before what it is: lit while it can be opened, breathing while
                // its file is on the way or its sound plays.
                let first = galley.rows.first().map_or(height, |row| row.rect().height());
                let ink = if message.can_open_once() { who.color } else { palette.weak };
                let ink = if once_busy == Busy::Idle {
                    ink
                } else {
                    ui.ctx().request_repaint_after(Duration::from_millis(60));
                    let beat = (ui.input(|input| input.time) * 3.2).sin() as f32 * 0.5 + 0.5;
                    who.color.gamma_multiply(0.45 + 0.55 * beat)
                };
                icons::draw(&painter, pos2(left + 8.0, cursor + first / 2.0), 18.0, Icon::Once, ink);
                once_rect = Some(Rect::from_min_size(pos2(left, cursor), galley.size()));
            }
            if sent_on {
                // The arrow that turns and goes on, before the word.
                let (x, y) = (left + 1.0, cursor + height / 2.0);
                let stroke = Stroke::new(1.5, palette.weak);
                let tail = vec![pos2(x, y + 4.5), pos2(x, y + 1.5), pos2(x + 2.0, y - 0.5), pos2(x + 9.5, y - 0.5)];
                painter.add(egui::Shape::line(tail, stroke));
                let head = vec![pos2(x + 6.5, y - 4.0), pos2(x + 10.0, y - 0.5), pos2(x + 6.5, y + 3.0)];
                painter.add(egui::Shape::line(head, stroke));
                left += FORWARDED_MARK;
            }
            painter.galley(pos2(left, cursor), galley, palette.text);
            cursor += height + if picture { ABOVE_PICTURE } else { 2.0 };
        }
        let mut quote_rect = None;
        if let Some((wrote, said)) = quote {
            let block = Rect::from_min_size(pos2(text_left, cursor), vec2(rect.width() - 2.0 * PAD_X, QUOTE_HEIGHT));
            painter.rect_filled(block, 7.0, palette.text.gamma_multiply(0.08));
            let edge = Rect::from_min_size(block.min, vec2(3.5, QUOTE_HEIGHT));
            painter.rect_filled(edge, egui::CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 }, palette.link());
            painter.galley(block.min + vec2(QUOTE_INSET, 5.0), wrote, palette.text);
            painter.galley(block.min + vec2(QUOTE_INSET, 23.0), said, palette.weak);
            cursor += QUOTE_HEIGHT + QUOTE_GAP;
            quote_rect = Some(block);
        }
        let mut picture_rect = None;
        let mut card_bottom = cursor;
        // What a click on the attachment does, once the message is all here (or all sent).
        let by_default =
            media.as_ref().filter(|plan| plan.phase == media::Phase::Done).and_then(|_| Want::by_default(message));
        // Each of the photos drawn together has a click of its own, further down.
        let by_default = by_default.filter(|_| album.is_none());
        let busy = match by_default {
            Some((_, part)) => opened.busy_at(thread.account, &thread.chat, &message.id, part),
            None => Busy::Idle,
        };
        // A sound that came with no words of its own can be written down, where that is done.
        let sound = media.as_ref().is_some_and(media::Plan::is_sound);
        let wordless = message.text.as_deref().is_none_or(str::is_empty);
        let can_scribe = around.scribe && sound && wordless && by_default.is_some() && !row.transcribing;
        let said = row.transcript.as_deref().filter(|_| sound && wordless);
        let mut scribe_rect = None;
        let mut media_rect = None;
        if let Some(plan) = &media {
            let side = if picture { media::FRAME_PAD } else { PAD_X };
            let block =
                Rect::from_min_size(pos2(rect.left() + side, cursor), vec2(rect.width() - 2.0 * side, plan.size.y));
            if let Some(head) = album {
                let radius = media::radius(RADIUS, message.from_me, row.starts_run && !has_sender);
                let tiles = media::album_tiles(block, radius);
                for (place, (row, (tile, corners))) in run.iter().zip(tiles).enumerate() {
                    paint_tile(
                        ui.ctx(),
                        &painter,
                        palette,
                        thread,
                        row,
                        tile,
                        corners,
                        previews,
                        opened,
                        sending,
                        acts,
                    );
                    let more = place + 1 == tiles.len() && head.count > tiles.len();
                    if more {
                        media::paint_more(&painter, tile, corners, head.count - place);
                    }
                    if found_here == Some(place) || (more && found_here.is_some_and(|found| found > place)) {
                        painter.rect_stroke(tile, corners, Stroke::new(3.0, palette.accent), egui::StrokeKind::Inside);
                    }
                }
                picture_rect = Some(block);
                cursor += plan.size.y + media::CAPTION_GAP;
            } else if picture {
                let radius = media::radius(RADIUS, message.from_me, row.starts_run && !has_sender);
                let sticker = message.kind == MessageKind::Sticker && plan.phase == media::Phase::Done;
                let photo = message.kind == MessageKind::Image && plan.phase == media::Phase::Done;
                // A sticker that moves is played from its file; anything else, and that one
                // until its file is here, shows the small picture kept with the message.
                let moving = if sticker { previews.moving(ui.ctx(), row.seq, &message.id) } else { None };
                let preview = moving.or_else(|| previews.of(ui.ctx(), row.seq));
                // A sticker comes without a picture: its file is small, and is brought to show it,
                // and to play it when it moves.
                let unseen = preview.is_none() && previews.lacks(row.seq);
                let unplayed = message.media.as_ref().is_some_and(|info| info.animated);
                if ((sticker && (unseen || unplayed)) || (photo && wants_picture(message, row.seq, preview, previews)))
                    && !previews.has_file(&message.id)
                {
                    acts.push(RowAct::Preview(message.id.clone()));
                }
                plan.paint_picture(&painter, palette, block, radius, preview, busy);
                picture_rect = Some(block);
                cursor += plan.size.y + media::CAPTION_GAP;
            } else {
                let reserve = if tucked { time.size().x + mark_width + 10.0 } else { 0.0 };
                plan.paint_card(&painter, palette, block, who.color, reserve, busy);
                if matches!(busy, Busy::Playing(_)) {
                    plan.paint_speed(&painter, palette, block, who.color, opened.speed());
                }
                // Until it is written down, the button that does it is on the card.
                scribe_rect = plan
                    .scribe_button(block)
                    .filter(|button| can_scribe && said.is_none() && button.right() + 4.0 <= block.right() - reserve);
                if let Some(button) = scribe_rect {
                    let over = ui.input(|input| input.pointer.hover_pos()).is_some_and(|at| button.contains(at));
                    plan.paint_scribe(&painter, palette, button, over);
                }
                card_bottom = block.bottom();
                cursor += plan.size.y + media::CARD_GAP;
            }
            media_rect = Some(block);
        }
        if let Some(card) = &contact {
            let face = card.jid.as_ref().and_then(|jid| card_face(ui.ctx(), jid));
            card.paint_head(&painter, pos2(text_left, cursor), face);
            cursor += CARD_HEAD;
        }
        // The page of the address goes over the words; it is drawn further down, with its click.
        let mut page_rect = None;
        if let Some(card) = &page {
            page_rect =
                Some(Rect::from_min_size(pos2(text_left, cursor), vec2(rect.width() - 2.0 * PAD_X, card.size.y)));
            cursor += card.size.y + linkcard::GAP;
        }
        let body_text = message.text.clone().filter(|text| !text.is_empty());
        let mut body_bottom = cursor;
        // Drawn further down, once the bubble has its click target: the words go over it.
        let mut words = None;
        if let Some(body) = body {
            let height = body.size().y;
            words = Some((pos2(text_left, cursor), body));
            cursor += height;
            body_bottom = cursor;
        }
        // How far it is on its way: of several photos, the one that is furthest behind.
        let status = album.map_or(message.status, |head| head.status);
        if stamped {
            // A picture alone: the time is on the picture, in its corner.
            if let Some(block) = picture_rect {
                media::stamp(&painter, block, &time, message.from_me.then_some(status));
            }
        } else {
            let time_width = time.size().x;
            let time_height = time.size().y;
            let stamp_right = rect.right() - PAD_X;
            // At the end of the last line of text or of a sound's card, or on a line of its own.
            let time_top = if tucked {
                card_bottom - time_height
            } else if inline {
                body_bottom - time_height - 1.0
            } else {
                body_bottom + 1.0
            };
            painter.galley(pos2(stamp_right - mark_width - time_width, time_top), time, palette.weak);
            if let Some(views) = views {
                // How many saw the post, before its time: an eye and the number.
                let left = stamp_right - mark_width - time_width - 8.0 - views.size().x;
                painter.galley(pos2(left, time_top), views, palette.weak);
                icons::draw(&painter, pos2(left - 9.0, time_top + time_height * 0.52), 12.0, Icon::Eye, palette.weak);
            }
            if message.from_me {
                let mid = pos2(stamp_right, time_top + time_height * 0.58);
                paint::delivery_mark(&painter, mid, status, palette.weak);
            }
        }

        // The click target is the whole bubble: it carries the context menu and what a screen reader says.
        let response = ui.interact(rect, ui.make_persistent_id(("bubble", row.seq)), Sense::click_and_drag());
        response.widget_info(|| {
            let who_wrote = if message.from_me { "Você".to_owned() } else { sender_name(row) };
            let several = album.map(|head| format!("{} {}", head.count, head.what));
            let kind = several.as_deref().unwrap_or(format::kind_label(message.kind));
            let text = match &body_text {
                Some(caption) if message.kind != MessageKind::Text => format!("{kind}: {caption}"),
                Some(text) => text.clone(),
                None => said.map_or_else(|| kind.to_owned(), |said| format!("{kind}, transcrição: {said}")),
            };
            let status = if message.from_me { format!(". {}", format::status_text(status)) } else { String::new() };
            WidgetInfo::labeled(Role::Label, true, format!("{who_wrote}, {}: {text}{status}", row.time))
        });
        // Opened by a click on what stands for it, while nothing of it is on the way.
        let once_want = Want::by_default(message).filter(|_| message.can_open_once() && once_busy == Busy::Idle);
        let offers = Offers { by_default, said, can_scribe, opens_once: once_want.is_some() };
        let mut menu = |ui: &mut Ui| {
            if let Some(head) = album {
                album_menu(ui, palette, run, head, acts);
            } else {
                message_menu(ui, palette, who.color, thread, row, &offers, acts);
            }
        };
        menu::context(&response, palette, menu::WIDE, &mut menu);
        // Kept until the menu, which says what it does through the same list, is done with.
        let mut later = Vec::new();
        // Twice on the bubble, beside its words: answer it.
        if picked.is_none() && response.double_clicked() && message.kind != MessageKind::System {
            later.push(RowAct::Reply(message.id.clone()));
        }
        let mut pulled = lane.dragged() || response.dragged();
        let mut let_go = lane.drag_stopped() || response.drag_stopped();
        // The message it answers is a button: it goes there.
        if let (Some(block), Some(quote)) = (quote_rect, &message.quote) {
            let button = ui
                .interact(block, ui.make_persistent_id(("quote", row.seq)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Ir para a mensagem respondida"));
            if button.clicked() {
                later.push(RowAct::Jump(quote.id.clone()));
            }
        }
        // A shared contact: the line under its card opens the chat with the person.
        if let Some((card, phone)) = contact.as_ref().and_then(|card| Some((card, card.phone.as_ref()?)))
            && picked.is_none()
        {
            let block = Rect::from_min_max(pos2(rect.left(), rect.bottom() - CARD_BUTTON), rect.max);
            let button = ui
                .interact(block, ui.make_persistent_id(("contact", row.seq)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Conversar com o contato"));
            card.paint_button(&painter, block, button.hovered(), palette);
            menu::context(&button, palette, menu::WIDE, &mut menu);
            if button.clicked() {
                later.push(RowAct::ChatWith(phone.digits.clone()));
            }
        } else if let Some(card) = contact.as_ref().filter(|card| card.phone.is_some()) {
            let block = Rect::from_min_max(pos2(rect.left(), rect.bottom() - CARD_BUTTON), rect.max);
            card.paint_button(&painter, block, false, palette);
        }
        // The page of the address is a button: it opens the address in the browser.
        if let (Some(card), Some(block), Some(link)) =
            (&page, page_rect, message.extra.as_ref().and_then(|extra| extra.link.as_deref()))
        {
            let picture = match &link.thumbnail {
                Some(bytes) => previews.of_page(ui.ctx(), row.seq, bytes),
                None => {
                    // The service keeps the picture apart from the message: it is asked for it.
                    if link.size.is_some() {
                        later.push(RowAct::PagePicture(message.id.clone()));
                    }
                    None
                }
            };
            let button = ui.interact(block, ui.make_persistent_id(("page", row.seq)), Sense::click());
            let pointed = picked.is_none() && button.hovered();
            card.paint(&painter, block, picture, pointed, palette);
            menu::context(&button, palette, menu::WIDE, &mut menu);
            if picked.is_none() {
                let address = crate::state::to_open(&link.url);
                button.widget_info(|| WidgetInfo::labeled(Role::Link, true, format!("Abrir {}", link.title)));
                let button = button.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(address.as_str());
                if button.clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(address));
                }
            }
        }
        // The words are a target of their own: dragging over them selects text (Cmd+C copies
        // it), and a web address in them opens in the browser.
        if let Some((at, body)) = words {
            let spot = Rect::from_min_size(at, body.size());
            let text = ui.interact(spot, ui.make_persistent_id(("words", row.seq)), Sense::click_and_drag());
            extras::quote_bars(&painter, at, &body, &quotes, palette);
            let link_under =
                |pointer: Option<egui::Pos2>| pointer.and_then(|pointer| link_at(&body, &links, pointer - at));
            // A command is something to click where there is a program to take it.
            let tap_under = |pointer: Option<egui::Pos2>| {
                pointer
                    .and_then(|pointer| extras::tap_at(&body, &taps, pointer - at))
                    .filter(|tap| who.flags.has(ChatFlags::BOT) || !matches!(tap, Tap::Command(_)))
            };
            let text = match (tap_under(text.hover_pos()), link_under(text.hover_pos())) {
                (Some(tap), _) => {
                    text.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(extras::tap_hint(tap))
                }
                (None, Some(link)) => {
                    text.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(link.url.as_str())
                }
                (None, None) => text.on_hover_cursor(egui::CursorIcon::Text),
            };
            if text.clicked() {
                match tap_under(text.interact_pointer_pos()) {
                    Some(Tap::Open { url, hidden: false }) => ui.ctx().open_url(egui::OpenUrl::new_tab(url)),
                    // The words do not show where it goes: the user is told before it opens.
                    Some(Tap::Open { url, .. }) => later.push(RowAct::AskOpen(url.clone())),
                    Some(Tap::Mention(name)) => later.push(RowAct::Mention(name.clone())),
                    Some(Tap::Command(words)) => later.push(RowAct::Say(words.clone())),
                    Some(Tap::Reveal) => later.push(RowAct::Reveal(row.seq)),
                    None => {
                        if let Some(link) = link_under(text.interact_pointer_pos()) {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(&link.url));
                        }
                    }
                }
            }
            menu::context(&text, palette, menu::WIDE, &mut menu);
            egui::text_selection::LabelSelectionState::label_text_selection(
                ui,
                &text,
                at,
                body,
                palette.text,
                egui::Stroke::NONE,
            );
        }
        // What is to be seen a single time is a button: a click opens it, the one time, and
        // a click while its sound plays stops it.
        if let Some(block) = once_rect.filter(|_| picked.is_none() && (once_want.is_some() || once_busy != Busy::Idle))
        {
            let button = ui
                .interact(block.expand(4.0), ui.make_persistent_id(("once", row.seq)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Abrir uma vez"));
            menu::context(&button, palette, menu::WIDE, &mut menu);
            if button.clicked() {
                later.push(match once_busy {
                    Busy::Playing(_) => RowAct::StopSound,
                    _ => RowAct::OpenOnce(Box::new(message.clone())),
                });
            }
        }
        // The attachment is a button of its own, over the bubble.
        if let (Some(block), Some((want, part))) = (media_rect, by_default) {
            let button = ui
                .interact(block, ui.make_persistent_id(("attachment", row.seq)), Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            pulled |= button.dragged();
            let_go |= button.drag_stopped();
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, want.verb()));
            menu::context(&button, palette, menu::WIDE, &mut menu);
            // The button that has the sound written down is a place on its card.
            let on_scribe = |at: Option<egui::Pos2>| {
                at.is_some_and(|at| scribe_rect.is_some_and(|spot| spot.expand(3.0).contains(at)))
            };
            let button =
                if on_scribe(button.hover_pos()) { button.on_hover_text("Transcrever áudio") } else { button };
            if button.clicked() && on_scribe(button.interact_pointer_pos()) {
                acts.push(RowAct::Transcribe(Box::new(message.clone())));
            } else if button.clicked() {
                // A click in the bars of a sound takes it there; anywhere else plays or stops it.
                let at = button.interact_pointer_pos();
                let place = at.and_then(|at| media.as_ref().and_then(|plan| plan.sound_place(block, at)));
                // While it plays, the button of the speed is on its card.
                let speed = matches!(busy, Busy::Playing(_))
                    && at.is_some_and(|at| {
                        media
                            .as_ref()
                            .and_then(|plan| plan.speed_button(block))
                            .is_some_and(|button| button.expand(3.0).contains(at))
                    });
                acts.push(match place {
                    _ if speed => RowAct::Speed,
                    Some(to) => RowAct::Seek(Box::new(message.clone()), part, to),
                    None => RowAct::Open(Box::new(message.clone()), part, want),
                });
            }
        }
        // Each of the photos drawn together opens itself; the last one, with the count over
        // it, opens all of them.
        if let (Some(head), Some(block)) = (album, media_rect) {
            let tiles = media::album_tiles(block, CornerRadius::ZERO);
            for (place, (row, (tile, _))) in run.iter().zip(tiles).enumerate() {
                let message = &row.message;
                let more = place + 1 == tiles.len() && head.count > tiles.len();
                let want = Want::by_default(message)
                    .filter(|_| media::Phase::of(message) == media::Phase::Done)
                    .filter(|_| !more);
                let button = ui.interact(tile, ui.make_persistent_id(("tile", row.seq)), Sense::click_and_drag());
                pulled |= button.dragged();
                let_go |= button.drag_stopped();
                let hint = if more { format!("Ver {} ({})", head.all, head.count) } else { "Abrir".to_owned() };
                button.widget_info(|| WidgetInfo::labeled(Role::Button, more || want.is_some(), &hint));
                menu::context(&button, palette, menu::WIDE, |ui| {
                    album_menu(ui, palette, run, head, acts);
                    if !more {
                        menu::rule(ui, palette);
                        let offers = Offers { by_default: want, ..Offers::default() };
                        message_menu(ui, palette, who.color, thread, row, &offers, acts);
                    }
                });
                if !more && want.is_none() {
                    continue;
                }
                if button.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    acts.push(match want {
                        Some((want, part)) => RowAct::Open(Box::new(message.clone()), part, want),
                        None => RowAct::OpenAlbum(message.id.clone()),
                    });
                }
            }
        }
        if answers && picked.is_none() {
            // Held and pulled to the right, the message follows the pointer; let go far enough, it is answered.
            if pulled
                && let (Some(from), Some(at)) =
                    ui.input(|input| (input.pointer.press_origin(), input.pointer.interact_pos()))
            {
                let moved = at - from;
                if swipe.row == Some(row.seq) || (moved.x > 6.0 && moved.x > moved.y.abs() * 1.5) {
                    swipe.row = Some(row.seq);
                    swipe.pull = moved.x.clamp(0.0, SWIPE_MOST);
                    swipe.wheel = 0.0;
                }
            }
            if let_go && swipe.row == Some(row.seq) {
                if swipe.pull >= SWIPE_ANSWERS {
                    later.push(RowAct::Reply(message.id.clone()));
                }
                swipe.row = None;
                swipe.pull = 0.0;
            }
            // Two fingers to the right on the trackpad do the same.
            let slid = ui.input(|input| input.smooth_scroll_delta);
            if over && !pressed && clock >= swipe.rest_until && slid.x != 0.0 && slid.x.abs() > slid.y.abs() * 1.5 {
                if swipe.row != Some(row.seq) || clock - swipe.wheel_at > SWIPE_STILL {
                    swipe.wheel = 0.0;
                }
                swipe.wheel = (swipe.wheel + slid.x).max(0.0);
                swipe.wheel_at = clock;
                swipe.row = (swipe.wheel > 0.0).then_some(row.seq);
                swipe.pull = swipe.wheel.min(SWIPE_MOST);
                if swipe.wheel >= SWIPE_ANSWERS + 12.0 {
                    later.push(RowAct::Reply(message.id.clone()));
                    swipe.row = None;
                    swipe.pull = 0.0;
                    swipe.wheel = 0.0;
                    swipe.rest_until = clock + 1.0;
                }
                ui.ctx().request_repaint();
            }
        }
        acts.extend(later);
        // The buttons of a program, under the bubble and as wide as it.
        if let Some(buttons) = message.extra.as_ref().map(|extra| extra.buttons.as_slice())
            && extras::buttons_height(buttons) > 0.0
        {
            let below = rect.bottom() + if row.reactions.is_empty() { 0.0 } else { REACTIONS_ROOM };
            let waits = |data: &[u8]| {
                around.waits.as_ref().is_some_and(|(id, waiting)| *id == message.id && waiting.as_slice() == data)
            };
            let at = pos2(rect.left(), below);
            if let Some((line, column)) = extras::buttons(ui, palette, at, rect.width(), row.seq, buttons, waits)
                && picked.is_none()
            {
                acts.push(RowAct::Press(message.id.clone(), line, column));
            }
        }
        // While messages are being picked, the whole line is one target, over everything else.
        if picked.is_some() && whole {
            let line = ui
                .interact(band, ui.make_persistent_id(("pick", row.seq)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            line.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, chosen, "Selecionar a mensagem"));
            if line.clicked() {
                let stretch = ui.input(|input| input.modifiers.shift);
                acts.push(if stretch { RowAct::PickThrough(message.id.clone()) } else { pick() });
            }
        }
    }
    first_seq
}

/// What the menu of a message offers beyond what the message itself tells.
#[derive(Default)]
pub(super) struct Offers<'a> {
    /// What a click on its attachment does, once it is all here.
    pub by_default: Option<(Want, MediaPart)>,
    /// What is said in its sound, written down.
    pub said: Option<&'a str>,
    /// Its sound can be written down here.
    pub can_scribe: bool,
    /// It is to be seen a single time, and still can be.
    pub opens_once: bool,
}

/// The menu of several photos drawn together: what is done to all of them with one click.
pub(super) fn album_menu(ui: &mut Ui, palette: &Palette, run: &[Row], head: &AlbumHead, acts: &mut Vec<RowAct>) {
    let whole = || run.iter().map(|row| &row.message).filter(|message| crate::state::can_pick(message)).cloned();
    if menu::item(ui, palette, Icon::Photo, &format!("Ver {} ({})", head.all, head.count)) {
        acts.push(RowAct::OpenAlbum(run[0].message.id.clone()));
        ui.close();
    }
    // Those still on their way are not here to be kept or sent on.
    if whole().next().is_none() {
        return;
    }
    if menu::item(ui, palette, Icon::Download, &format!("Salvar {}", head.all)) {
        acts.push(RowAct::SaveAll(whole().collect()));
        ui.close();
    }
    if menu::item(ui, palette, Icon::Folder, &format!("Salvar {} como…", head.all)) {
        acts.push(RowAct::SaveAllAs(whole().collect()));
        ui.close();
    }
    if menu::item(ui, palette, Icon::Redo, &format!("Encaminhar {}…", head.all)) {
        acts.push(RowAct::Ask(Asked::Forward(whole().collect())));
        ui.close();
    }
    if menu::item(ui, palette, Icon::Check, &format!("Selecionar {}", head.all)) {
        acts.push(RowAct::PickAll(whole().map(|message| message.id).collect()));
        ui.close();
    }
}

/// The menu of a message: answering it with an emoji, and everything else that is done to it.
pub(super) fn message_menu(
    ui: &mut Ui,
    palette: &Palette,
    account: Color32,
    thread: &Thread,
    row: &Row,
    offers: &Offers<'_>,
    acts: &mut Vec<RowAct>,
) {
    let message = &row.message;
    let now = Timestamp::now();
    let there = !matches!(message.status, DeliveryStatus::Pending | DeliveryStatus::Failed) || !message.from_me;
    let body_text = message.text.as_ref().filter(|text| !text.is_empty());
    let Offers { by_default, said, can_scribe, .. } = *offers;
    let plain = !matches!(message.kind, MessageKind::Revoked | MessageKind::System);
    // Anything that reached the server can be answered with an emoji.
    if there && plain {
        let mine = row.reactions.iter().find(|reaction| reaction.mine).map(|reaction| reaction.emoji.as_str());
        match emoji_row(ui, palette, account, mine) {
            Some(Reacted::With(emoji, chosen)) => {
                acts.push(RowAct::React(message.id.clone(), (!chosen).then_some(emoji)));
                ui.close();
            }
            Some(Reacted::More) => {
                acts.push(RowAct::Ask(Asked::Emojis(message.id.clone())));
                ui.close();
            }
            None => {}
        }
        // One given from the phone with another emoji can still be taken back.
        if mine.is_some_and(|mine| !QUICK_REACTIONS.contains(&mine))
            && menu::item(ui, palette, Icon::Close, "Tirar a reação")
        {
            acts.push(RowAct::React(message.id.clone(), None));
            ui.close();
        }
        menu::rule(ui, palette);
    }
    if there && plain {
        if menu::item(ui, palette, Icon::Undo, "Responder") {
            acts.push(RowAct::Reply(message.id.clone()));
            ui.close();
        }
        // What somebody wrote in a group can be answered to them alone.
        if zapspace_model::Quote::can_go_private(message)
            && menu::item(ui, palette, Icon::Person, "Responder no particular")
        {
            acts.push(RowAct::ReplyPrivately(message.id.clone()));
            ui.close();
        }
        // What reached the server can be sent on to other chats.
        if message.once().is_none() && menu::item(ui, palette, Icon::Redo, "Encaminhar…") {
            acts.push(RowAct::Ask(Asked::Forward(vec![message.clone()])));
            ui.close();
        }
    }
    if let Some(text) = body_text
        && menu::item(ui, palette, Icon::Copy, "Copiar texto")
    {
        ui.ctx().copy_text(text.clone());
        ui.close();
    }
    if let Some(said) = said
        && menu::item(ui, palette, Icon::Copy, "Copiar transcrição")
    {
        ui.ctx().copy_text(said.to_owned());
        ui.close();
    }
    if message.kind == MessageKind::Contact
        && let Some((_, Some(phone))) = message.text.as_deref().map(zapspace_model::card_parts)
        && menu::item(ui, palette, Icon::Send, "Conversar com o contato")
    {
        acts.push(RowAct::ChatWith(phone.to_owned()));
        ui.close();
    }
    if there && plain && message.once().is_none() && menu::item(ui, palette, Icon::Check, "Selecionar") {
        acts.push(RowAct::Pick(message.id.clone()));
        ui.close();
    }
    if offers.opens_once {
        menu::rule(ui, palette);
        if menu::item(ui, palette, Icon::Once, "Abrir uma vez") {
            acts.push(RowAct::OpenOnce(Box::new(message.clone())));
            ui.close();
        }
    }
    if let Some((want, part)) = by_default {
        menu::rule(ui, palette);
        let icon = match message.kind {
            MessageKind::Image | MessageKind::Sticker => Icon::Photo,
            MessageKind::Document => Icon::File,
            _ => Icon::Play,
        };
        if menu::item(ui, palette, icon, want.verb()) {
            acts.push(RowAct::Open(Box::new(message.clone()), part, want));
            ui.close();
        }
        if can_scribe
            && menu::item(
                ui,
                palette,
                Icon::Transcript,
                if said.is_some() { "Transcrever de novo" } else { "Transcrever áudio" },
            )
        {
            acts.push(RowAct::Transcribe(Box::new(message.clone())));
            ui.close();
        }
        if part == MediaPart::StickerSound && menu::item(ui, palette, Icon::Photo, "Ver a figurinha") {
            acts.push(RowAct::Open(Box::new(message.clone()), MediaPart::Main, Want::View));
            ui.close();
        }
        if message.kind == MessageKind::Sticker && menu::item(ui, palette, Icon::Sticker, Want::Keep.verb()) {
            acts.push(RowAct::Open(Box::new(message.clone()), MediaPart::Main, Want::Keep));
            ui.close();
        }
        for (icon, save) in [(Icon::Download, Want::Save), (Icon::Folder, Want::SaveAs)] {
            if menu::item(ui, palette, icon, save.verb()) {
                acts.push(RowAct::Open(Box::new(message.clone()), MediaPart::Main, save));
                ui.close();
            }
        }
    }
    if message.from_me && message.status == DeliveryStatus::Pending {
        menu::rule(ui, palette);
        if menu::item(ui, palette, Icon::Close, "Cancelar o envio") {
            acts.push(RowAct::Cancel(message.id.clone()));
            ui.close();
        }
    }
    if message.from_me && message.status == DeliveryStatus::Failed {
        menu::rule(ui, palette);
        menu::note(ui, palette, "Não foi possível enviar esta mensagem.");
        if menu::item(ui, palette, Icon::Rotate, "Tentar de novo") {
            acts.push(RowAct::Retry(message.id.clone()));
            ui.close();
        }
        if menu::danger(ui, palette, Icon::Trash, "Descartar") {
            acts.push(RowAct::Discard(message.id.clone()));
            ui.close();
        }
    }
    // What went out can still be changed for a while: WhatsApp's own limits, kept a little short.
    let age = now.as_millis().saturating_sub(message.timestamp.as_millis());
    if message.from_me && there && plain {
        menu::rule(ui, palette);
        if menu::item(ui, palette, Icon::Check, "Dados da mensagem") {
            acts.push(RowAct::Reached(message.id.clone()));
            ui.close();
        }
    }
    let (revocable, removable) = (crate::state::can_revoke(message, now), crate::state::can_remove(message));
    if revocable || removable {
        menu::rule(ui, palette);
    }
    // What cannot be undone comes last.
    if revocable {
        if let (MessageKind::Text, Some(text), true) = (message.kind, body_text, age < CAN_EDIT_MS)
            && menu::item(ui, palette, Icon::Pencil, "Editar")
        {
            acts.push(RowAct::Edit(message.id.clone(), text.clone()));
            ui.close();
        }
        // It cannot be undone: the user is asked before anything is sent.
        if menu::danger(ui, palette, Icon::Trash, "Apagar para todos…") {
            acts.push(RowAct::Revoke(message.id.clone()));
            ui.close();
        }
    }
    // Anybody's message, out of this account's own copy only.
    if removable && menu::danger(ui, palette, Icon::Trash, "Apagar para mim…") {
        acts.push(RowAct::Remove(message.id.clone()));
        ui.close();
    }
    menu::rule(ui, palette);
    menu::note(ui, palette, &thread.clock().full(message.timestamp));
}

/// Whether the file of a photo is worth bringing to show it: it has no preview, or one of a
/// few dozen pixels, as phones send them, which a better one takes the place of.
fn wants_picture(
    message: &Message,
    seq: i64,
    preview: Option<(egui::TextureId, egui::Vec2)>,
    previews: &Previews<'_>,
) -> bool {
    let Some((_, size)) = preview else {
        return previews.lacks(seq);
    };
    !message.from_me
        && size.max_elem() < media::COARSE_SIDE
        && message.media.as_ref().is_some_and(|info| {
            let side = info.width.max(info.height) as f32;
            // A picture that says no size may be any size.
            side == 0.0 || side > media::COARSE_SIDE
        })
}

/// Paints one of several photos drawn together into `tile`, asking for its file when what
/// is here of it is too little to show.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_tile(
    ctx: &egui::Context,
    painter: &Painter,
    palette: &Palette,
    thread: &Thread,
    row: &Row,
    tile: Rect,
    corners: CornerRadius,
    previews: &mut Previews<'_>,
    opened: &Opened,
    sending: &HashMap<(AccountId, MessageId), u8>,
    acts: &mut Vec<RowAct>,
) {
    let message = &row.message;
    let Some(mut plan) = media::plan(message, tile.width(), 0.0) else {
        return;
    };
    let mut busy = Busy::Idle;
    match plan.phase {
        media::Phase::Sending => plan.percent = sending.get(&(thread.account, message.id.clone())).copied(),
        media::Phase::Done => {
            busy = opened.busy_at(thread.account, &thread.chat, &message.id, MediaPart::Main);
        }
        media::Phase::Failed => {}
    }
    let preview = previews.of(ctx, row.seq);
    if message.kind == MessageKind::Image
        && plan.phase == media::Phase::Done
        && wants_picture(message, row.seq, preview, previews)
        && !previews.has_file(&message.id)
    {
        acts.push(RowAct::Preview(message.id.clone()));
    }
    plan.paint_picture(painter, palette, tile, corners, preview, busy);
}

/// What the row of emojis of a message's menu was clicked for.
pub(super) enum Reacted {
    /// One of the quick ones; `true` when it was the one already given, which takes it back.
    With(&'static str, bool),
    /// The "+" at the end: the whole list.
    More,
}

/// The emojis at the top of a message's menu, with a "+" at the end that opens all of them.
pub(super) fn emoji_row(ui: &mut Ui, palette: &Palette, account: Color32, mine: Option<&str>) -> Option<Reacted> {
    let mut reacted = None;
    let cells = QUICK_REACTIONS.len() + 1;
    let (row, _) = ui.allocate_exact_size(vec2(menu::WIDE, EMOJI_CELL + 8.0), Sense::hover());
    let step = row.width() / cells as f32;
    for (index, emoji) in QUICK_REACTIONS.into_iter().enumerate() {
        let center = pos2(row.left() + step * (index as f32 + 0.5), row.center().y);
        let cell = Rect::from_center_size(center, vec2(EMOJI_CELL, EMOJI_CELL));
        let chosen = mine == Some(emoji);
        let response = ui
            .interact(cell, ui.make_persistent_id(("react", index)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if chosen { "Tirar a reação" } else { "Reagir" });
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, chosen, emoji));
        if chosen {
            ui.painter().circle_filled(center, EMOJI_CELL / 2.0, account.gamma_multiply(0.45));
        } else if response.hovered() {
            ui.painter().circle_filled(center, EMOJI_CELL / 2.0, palette.hover);
        }
        let size = if response.hovered() { 24.0 } else { 21.0 };
        ui.painter().text(center, Align2::CENTER_CENTER, emoji, fonts::regular(size), palette.text);
        if response.clicked() {
            reacted = Some(Reacted::With(emoji, chosen));
        }
    }
    let center = pos2(row.right() - step / 2.0, row.center().y);
    let cell = Rect::from_center_size(center, vec2(EMOJI_CELL, EMOJI_CELL));
    let more = ui
        .interact(cell, ui.make_persistent_id("react-more"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Mais emojis");
    more.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Mais emojis"));
    let fill = if more.hovered() { mix(palette.hover, palette.text, 0.12) } else { palette.hover };
    ui.painter().circle_filled(center, EMOJI_CELL / 2.0 - 2.0, fill);
    icons::draw(ui.painter(), center, 16.0, Icon::Plus, palette.text);
    if more.clicked() {
        reacted = Some(Reacted::More);
    }
    reacted
}

/// The emojis a message was answered with, in a pill that hangs from the bubble's lower edge.
fn paint_reactions(painter: &Painter, bubble: Rect, row: &Row, palette: &Palette) {
    let mut text: String = row.shown_reactions().iter().take(4).map(|reaction| reaction.emoji.as_str()).collect();
    let people: u32 = row.shown_reactions().iter().map(|reaction| reaction.count).sum();
    if people > 1 {
        text.push_str(&format!(" {people}"));
    }
    let mine = row.shown_reactions().iter().any(|reaction| reaction.mine);
    let galley = painter.layout_no_wrap(text, fonts::regular(12.5), palette.text);
    let size = galley.size() + vec2(14.0, 6.0);
    let top = bubble.bottom() - 5.0;
    let left = if row.message.from_me { bubble.right() - 10.0 - size.x } else { bubble.left() + 10.0 };
    let pill = Rect::from_min_size(pos2(left, top), size);
    let edge = if mine { mix(palette.raised, palette.text, 0.35) } else { palette.canvas };
    painter.rect(pill, size.y / 2.0, palette.raised, egui::Stroke::new(1.5, edge), egui::StrokeKind::Outside);
    painter.galley(pill.min + vec2(7.0, 3.0), galley, palette.text);
}

/// The web address under a point of a laid out text, if the point is on one. `at` is counted
/// from the text's top left corner.
fn link_at<'l>(body: &egui::Galley, links: &'l [format::Link], at: egui::Vec2) -> Option<&'l format::Link> {
    if links.is_empty() {
        return None;
    }
    // Past the end of a line there is no letter, though the nearest one is the line's last.
    let row = body.rows.iter().find(|row| row.rect().y_range().contains(at.y))?;
    if !row.rect().x_range().contains(at.x) {
        return None;
    }
    let index = body.cursor_from_pos(at).index.0;
    links.iter().find(|link| link.chars.start <= index && index <= link.chars.end)
}

/// The bubble: a rounded rectangle with a hairline of shadow under it, and, on the first
/// one of a run, a tail at its top corner that points to whoever is talking.
fn paint_bubble(painter: &Painter, rect: Rect, fill: Color32, from_me: bool, tail: bool, palette: &Palette) {
    let mut round = CornerRadius::same(RADIUS);
    if tail {
        if from_me {
            round.ne = 0;
        } else {
            round.nw = 0;
        }
    }
    let shadow = Color32::from_black_alpha(if palette.dark { 70 } else { 26 });
    painter.rect_filled(rect.translate(vec2(0.0, 1.0)), round, shadow);
    painter.rect_filled(rect, round, fill);
    if palette.neon {
        // A thin edge of light, as on glass.
        let edge = if from_me { mix(fill, Color32::WHITE, 0.30) } else { palette.line };
        painter.rect_stroke(rect, round, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    }
    if tail {
        let (edge, out) = if from_me { (rect.right(), TAIL) } else { (rect.left(), -TAIL) };
        let points = vec![pos2(edge + out, rect.top()), pos2(edge, rect.top()), pos2(edge, rect.top() + 9.0)];
        painter.add(Shape::convex_polygon(points, fill, egui::Stroke::NONE));
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::text::{CCursor, CCursorRange};
    use eframe::egui::text_edit::TextEditState;
    use eframe::egui::{Context, Event, Id, ImeEvent, RawInput, TextEdit};

    /// A frame of a message field like the composer's, with these events from the system.
    fn frame(ctx: &Context, draft: &mut String, events: Vec<Event>, focus: bool, cursor: Option<usize>) {
        let id = Id::unique("composer_text_under_test");
        let input = RawInput { events, focused: true, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            if let Some(index) = cursor {
                let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
                state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(index))));
                state.store(ui.ctx(), id);
            }
            if focus {
                ui.memory_mut(|memory| memory.request_focus(id));
            }
            ui.add(TextEdit::multiline(draft).id(id).desired_rows(1));
        });
        // Nothing is drawn here: the font atlas this frame asked for has nowhere to go.
        output.textures_delta.clear();
    }

    /// The emoji panel of macOS hands its text over as a commit of the input method, with no
    /// key and no composition before it.
    #[test]
    fn an_emoji_picked_in_the_system_panel_goes_in_at_the_cursor() {
        let ctx = Context::default();
        let mut draft = "oi fim".to_owned();
        frame(&ctx, &mut draft, Vec::new(), true, Some(2));
        frame(&ctx, &mut draft, vec![Event::Ime(ImeEvent::Commit("😀".to_owned()))], false, None);
        assert_eq!(draft, "oi😀 fim");
        // The cursor is left after it: the next one follows.
        frame(&ctx, &mut draft, vec![Event::Ime(ImeEvent::Commit("👍🏽".to_owned()))], false, None);
        assert_eq!(draft, "oi😀👍🏽 fim");
    }

    #[test]
    fn a_field_that_is_not_being_written_in_takes_no_emoji() {
        let ctx = Context::default();
        let mut draft = "oi".to_owned();
        frame(&ctx, &mut draft, Vec::new(), false, None);
        frame(&ctx, &mut draft, vec![Event::Ime(ImeEvent::Commit("😀".to_owned()))], false, None);
        assert_eq!(draft, "oi");
    }
}
