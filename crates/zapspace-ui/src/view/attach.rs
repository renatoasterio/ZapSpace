//! The sheet over the conversation: the files that are about to be sent, a line of
//! text for each, and the way into the editor. It is where the user changes their
//! mind, so nothing leaves until they say so.

use std::collections::HashMap;

use eframe::egui::{
    self, Align, Color32, Context, CursorIcon, Key, KeyboardShortcut, Layout, Margin, Modifiers, Pos2, Rect, Role,
    ScrollArea, Sense, Stroke, TextEdit, TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use zapspace_core::{StatusReach, StatusRule};
use zapspace_media::Class;
use zapspace_model::AccountProfile;

use super::dialogs::{primary, secondary};
use super::icons::{self, Icon};
use super::paint;
use crate::attach::{Item, Load, MAX_ITEMS, Sheet, Source};
use crate::fonts;
use crate::format;
use crate::state::{Model, Person};
use crate::theme::{AVATARS, Palette, account_color, on_color};

/// Width of what is inside the sheet.
const WIDTH: f32 = 540.0;
const STAGE_HEIGHT: f32 = 320.0;
const THUMB: f32 = 56.0;

/// What the sheet asks the window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    /// Send what is ready.
    Send,
    /// Open the file dialog to add more files.
    AddMore,
    /// Open the file dialog to choose the sound of the sticker made of this file.
    PickSound(u64),
}

/// What the sheet remembers between frames.
#[derive(Default)]
pub struct State {
    textures: HashMap<u64, TextureHandle>,
    /// The file whose caption has had the cursor put in it.
    focused_for: Option<u64>,
    /// The file the strip of small pictures was last brought to: with more files than fit
    /// across the sheet, the one on show is not left out of sight.
    strip_at: Option<u64>,
    /// The list of people open over the caption, while an "@" word is written for a group.
    point: Option<Pointing>,
    /// The "@" whose list the user closed: it stays closed while that word is written.
    point_closed: Option<usize>,
    /// Where the cursor goes on the next frame, in characters: after a name just written.
    point_cursor: Option<usize>,
    /// The signs that dress the words of the caption: what was read of them, and what is selected.
    signs: super::markbox::Signs,
}

/// The people an "@" word being written in a caption may be about.
struct Pointing {
    /// Where the word starts (its "@") and where the cursor is, in bytes.
    at: usize,
    end: usize,
    /// Empty while the group has not said yet who is in it.
    people: Vec<Person>,
    chosen: usize,
    /// Where the list was drawn.
    rect: Option<egui::Rect>,
}

/// How many people the list over the caption shows.
const POINT_MOST: usize = 6;

pub fn show(ctx: &Context, model: &mut Model, state: &mut State) -> Outcome {
    match model.attach.sheet.as_mut() {
        None => {
            state.textures.clear();
            state.focused_for = None;
            state.strip_at = None;
            state.point = None;
            state.point_closed = None;
            return Outcome::Stay;
        }
        Some(sheet) => {
            // Pictures that arrived become textures, and those of files that left the sheet are let go.
            for item in &mut sheet.items {
                if let Some(image) = item.preview.take() {
                    let name = format!("attach-{}", item.id);
                    state.textures.insert(item.id, ctx.load_texture(name, image, TextureOptions::LINEAR));
                }
            }
            state.textures.retain(|id, _| sheet.items.iter().any(|item| item.id == *id));
            // While the editor is open it has the whole window.
            if sheet.editing.is_some() {
                return Outcome::Stay;
            }
        }
    }
    let Some(target) = model.attach.sheet.as_ref().map(|sheet| sheet.target.clone()) else {
        return Outcome::Stay;
    };
    let Some((title, who)) = model.describe(&target).map(|(title, profile)| (title, profile.clone())) else {
        return Outcome::Stay;
    };

    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(18)
        .inner_margin(Margin::same(22))
        .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });
    let mut outcome = Outcome::Stay;
    egui::Modal::new(egui::Id::unique("attach-sheet")).frame(frame).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 10.0;
        outcome = content(ui, model, state, &palette, &title, &who);
    });
    if ctx.input(|input| input.key_pressed(Key::Escape)) {
        model.attach.close();
    }
    outcome
}

/// What the user did in the sheet this frame.
#[derive(Default)]
struct Chosen {
    select: Option<usize>,
    remove: Option<usize>,
    edit: bool,
    cancel: bool,
    send: bool,
    add: bool,
    /// Make a sticker of the picture on show, or stop making one.
    sticker: Option<bool>,
    /// Send what is on show to be opened a single time, or as usual.
    once: Option<bool>,
    pick_sound: bool,
}

fn content(
    ui: &mut Ui,
    model: &mut Model,
    state: &mut State,
    palette: &Palette,
    title: &str,
    who: &AccountProfile,
) -> Outcome {
    let accent = account_color(who.color);
    let status = model.attach.sheet.as_ref().filter(|sheet| sheet.target.chat.is_status()).map(|sheet| {
        let reach = model.status_reach.get(&sheet.target.account).copied();
        let video = sheet.items.iter().any(|item| item.class == Some(Class::Video));
        status_note(reach, video)
    });
    header(ui, palette, if status.is_some() { "Publicar em " } else { "Enviar para " }, title, &who.label, accent);

    let mut chosen = Chosen::default();
    // Who a caption can point at: asked only once an "@" is in one, for a group.
    let people =
        if model.attach.sheet.as_ref().is_some_and(|sheet| sheet.items.iter().any(|item| item.caption.contains('@'))) {
            model.people_for_sheet()
        } else {
            None
        };
    if let Some(sheet) = model.attach.sheet.as_mut() {
        let current = sheet.current.min(sheet.items.len().saturating_sub(1));
        if let Some(item) = sheet.items.get(current) {
            let result = stage(ui, item, state.textures.get(&item.id), palette);
            chosen.edit = result.edit;
            chosen.remove = result.remove.then_some(current);
            chosen.sticker = result.sticker;
            chosen.once = result.once;
        }
        if sheet.items.len() > 1 {
            let (select, remove) = strip(ui, sheet, state, palette, accent);
            chosen.select = select;
            chosen.remove = chosen.remove.or(remove);
        }
        if let Some(item) = sheet.items.get_mut(current) {
            if let Some(on) = chosen.sticker {
                item.set_sticker(on);
            }
            if let Some(on) = chosen.once {
                item.once = on;
            }
            if let Some(who) = caption_field(ui, item, state, palette, accent, people.as_deref(), &mut chosen.send)
                && !sheet.pointed.contains(&who)
            {
                sheet.pointed.push(who);
            }
            if item.is_sticker() && item.is_ready() {
                match sound_row(ui, item, palette) {
                    SoundAsk::Nothing => {}
                    SoundAsk::Pick => chosen.pick_sound = true,
                    SoundAsk::Clear => item.sound = None,
                }
            }
        }
        if let Some((note, _)) = &status {
            ui.add(egui::Label::new(egui::RichText::new(note).font(fonts::regular(12.5)).color(palette.weak)).wrap());
        }
        let blocked = status.as_ref().is_some_and(|(_, can)| !can);
        footer(ui, sheet, current, palette, accent, &mut chosen, status.is_some(), blocked);
        // Enter in the caption asks to send too: not while nobody can be named.
        chosen.send &= !blocked;
    }

    if let Some(index) = chosen.select {
        model.attach.select(index);
    }
    if let Some(index) = chosen.remove {
        model.attach.remove(index);
    }
    if chosen.edit {
        model.edit_current_picture();
    }
    if chosen.cancel {
        model.attach.close();
    }
    if chosen.pick_sound
        && let Some(id) =
            model.attach.sheet.as_ref().and_then(|sheet| sheet.items.get(sheet.current)).map(|item| item.id)
    {
        return Outcome::PickSound(id);
    }
    match (chosen.send, chosen.add) {
        (true, _)
            if model.attach.sheet.as_ref().is_some_and(|sheet| !sheet.is_opening() && sheet.ready_count() > 0) =>
        {
            Outcome::Send
        }
        (_, true) => Outcome::AddMore,
        _ => Outcome::Stay,
    }
}

/// Who will see the status, in a line, and whether it can be published at all.
pub(super) fn status_note(reach: Option<Option<StatusReach>>, video: bool) -> (String, bool) {
    let people = |count: usize| match count {
        1 => "1 contato".to_owned(),
        count => format!("{count} contatos"),
    };
    let (mut note, can) = match reach {
        None => ("Vendo quem pode ver o seu status…".to_owned(), false),
        Some(None) => ("Esta conta está desconectada: o status é publicado quando ela voltar.".to_owned(), true),
        Some(Some(StatusReach { rule: StatusRule::Unsupported, .. })) => (
            "A privacidade do status desta conta usa uma lista que o ZapSpace ainda não sabe seguir. Publique pelo celular."
                .to_owned(),
            false,
        ),
        Some(Some(StatusReach { people: 0, .. })) => (
            "Ninguém veria este status: a agenda do celular ainda não chegou aqui, ou a privacidade não deixa ninguém ver."
                .to_owned(),
            false,
        ),
        Some(Some(StatusReach { rule, people: count })) => {
            let who = people(count);
            let text = match rule {
                StatusRule::Contacts => format!("Será visto por {who} (Meus contatos)."),
                StatusRule::AssumedContacts => format!(
                    "Será visto por {who}: todos os da agenda. O celular ainda não informou a privacidade do status; se você restringiu quem vê, publique por lá."
                ),
                StatusRule::Only => format!("Será visto por {who} (Compartilhar somente com…)."),
                StatusRule::Except => format!("Será visto por {who} (Meus contatos, exceto…)."),
                StatusRule::Unsupported => String::new(),
            };
            (text, true)
        }
    };
    if video && can {
        note.push_str(" Vídeo com mais de 59 segundos é publicado em partes.");
    }
    (note, can)
}

/// "Enviar para Ana", and which number it goes out from.
pub(super) fn header(ui: &mut Ui, palette: &Palette, lead: &str, title: &str, label: &str, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, 30.0), Sense::hover());
    let painter = ui.painter();
    let ink = palette.chip_text(accent);
    let chip_galley = painter.layout_no_wrap(format!("via {label}"), fonts::medium(12.5), ink);
    let chip_width = chip_galley.size().x + 36.0;
    let chip = Rect::from_min_size(pos2(rect.right() - chip_width, rect.center().y - 13.0), vec2(chip_width, 26.0));
    painter.rect_filled(chip, 13.0, palette.chip_fill(accent));
    painter.circle_filled(pos2(chip.left() + 14.0, chip.center().y), 4.5, accent);
    painter.galley(pos2(chip.left() + 25.0, chip.center().y - chip_galley.size().y / 2.0), chip_galley, ink);

    let lead = painter.layout_no_wrap(lead.to_owned(), fonts::semibold(17.0), palette.weak);
    let lead_width = lead.size().x;
    painter.galley(pos2(rect.left(), rect.center().y - lead.size().y / 2.0), lead, palette.weak);
    let room = chip.left() - 12.0 - (rect.left() + lead_width);
    paint::ellipsized(
        painter,
        pos2(rect.left() + lead_width, rect.center().y),
        title,
        fonts::semibold(17.0),
        palette.text,
        room,
    );
}

#[derive(Default)]
struct StageResult {
    edit: bool,
    remove: bool,
    /// The user turned the sticker on or off.
    sticker: Option<bool>,
    /// The user turned "seen a single time" on or off.
    once: Option<bool>,
}

/// The big area: the picture of the file on show, or a card for what has none.
fn stage(ui: &mut Ui, item: &Item, texture: Option<&TextureHandle>, palette: &Palette) -> StageResult {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, STAGE_HEIGHT), Sense::hover());
    let mut result = StageResult::default();
    ui.painter().rect_filled(rect, 14.0, palette.canvas);
    let center = rect.center();
    match &item.load {
        Load::Opening => {
            ui.painter().text(center, egui::Align2::CENTER_CENTER, "Abrindo…", fonts::regular(14.0), palette.weak);
        }
        Load::Failed(reason) => {
            let painter = ui.painter();
            icons::draw(painter, pos2(center.x, center.y - 62.0), 38.0, Icon::Warning, palette.alert);
            painter.text(
                pos2(center.x, center.y - 24.0),
                egui::Align2::CENTER_CENTER,
                "Não dá para enviar este arquivo",
                fonts::semibold(15.5),
                palette.text,
            );
            paint::centered_line(
                painter,
                pos2(center.x, center.y + 2.0),
                &item.name,
                fonts::medium(12.5),
                palette.weak,
                WIDTH - 80.0,
            );
            let reason = capitalized(reason);
            paint::centered(
                painter,
                center.x,
                center.y + 18.0,
                &reason,
                fonts::regular(13.0),
                palette.weak,
                WIDTH - 80.0,
            );
            result.remove = pill(
                ui,
                "remove-failed",
                pos2(center.x + 62.0, center.y + 70.0),
                None,
                "Tirar da lista",
                palette,
                false,
            );
        }
        Load::Ready => {
            // What is written over the picture sits in its corners when it is big enough to carry
            // it, and in the corners of the area otherwise.
            let mut corners = rect.shrink(12.0);
            match (texture, item.picture) {
                (Some(texture), Some([width, height])) => {
                    let size = paint::fit_inside(vec2(width as f32, height as f32), rect.shrink(12.0).size(), 2.0);
                    let at = Rect::from_center_size(center, size);
                    ui.painter().rect_filled(at.translate(vec2(0.0, 2.0)), 10.0, Color32::from_black_alpha(50));
                    paint::picture(ui.painter(), at, 10.0, texture.id(), paint::WHOLE, Color32::WHITE);
                    // Two switches side by side need a wider picture to sit on.
                    let needed = if item.can_be_sticker() && item.can_be_once() { 340.0 } else { 240.0 };
                    if at.width() >= needed && at.height() >= 64.0 {
                        corners = at.shrink(10.0);
                    }
                }
                _ => file_card(ui, item, rect, palette),
            }
            if item.can_edit() {
                result.edit = pill(ui, "edit", corners.right_top(), Some(Icon::Pencil), "Editar", palette, true);
            }
            if item.is_edited() {
                badge(ui, corners.left_top(), "Editada");
            }
            if item.can_be_sticker() && sticker_toggle(ui, corners.left_bottom(), item.is_sticker()) {
                result.sticker = Some(!item.is_sticker());
            }
            if item.can_be_once() && once_toggle(ui, corners.right_bottom(), item.goes_once()) {
                result.once = Some(!item.goes_once());
            }
        }
    }
    result
}

/// "Figurinha", a switch over the bottom left corner of the picture: lit when the picture will go
/// as a sticker. Returns whether it was clicked.
fn sticker_toggle(ui: &mut Ui, bottom_left: Pos2, on: bool) -> bool {
    const LIT: Color32 = Color32::from_rgb(0x25, 0xd3, 0x66);
    let ink = if on { Color32::from_rgb(0x06, 0x2e, 0x1a) } else { Color32::WHITE };
    let galley = ui.painter().layout_no_wrap("Figurinha".to_owned(), fonts::medium(13.0), ink);
    let width = galley.size().x + 48.0;
    let rect = Rect::from_min_size(pos2(bottom_left.x, bottom_left.y - 34.0), vec2(width, 34.0));
    let response = ui.interact(rect, ui.make_persistent_id("attach-sticker-toggle"), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, "Enviar como figurinha"));
    let fill = match (on, response.hovered()) {
        (true, false) => LIT,
        (true, true) => Color32::from_rgb(0x4a, 0xe0, 0x82),
        (false, false) => Color32::from_black_alpha(150),
        (false, true) => Color32::from_black_alpha(200),
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 17.0, fill);
    icons::draw(painter, pos2(rect.left() + 23.0, rect.center().y), 19.0, Icon::Sticker, ink);
    painter.galley(pos2(rect.left() + 38.0, rect.center().y - galley.size().y / 2.0), galley, ink);
    response
        .on_hover_text(if on {
            "Vai como figurinha e fica guardada na biblioteca. Clique para enviar como foto."
        } else {
            "Fazer uma figurinha desta imagem"
        })
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}

/// "Visualização única", a switch over the bottom right corner of the picture: lit when whoever
/// receives it opens it a single time. Returns whether it was clicked.
fn once_toggle(ui: &mut Ui, bottom_right: Pos2, on: bool) -> bool {
    const LIT: Color32 = Color32::from_rgb(0x25, 0xd3, 0x66);
    let ink = if on { Color32::from_rgb(0x06, 0x2e, 0x1a) } else { Color32::WHITE };
    let galley = ui.painter().layout_no_wrap("Visualização única".to_owned(), fonts::medium(13.0), ink);
    let width = galley.size().x + 48.0;
    let rect = Rect::from_min_size(pos2(bottom_right.x - width, bottom_right.y - 34.0), vec2(width, 34.0));
    let response = ui.interact(rect, ui.make_persistent_id("attach-once-toggle"), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, "Enviar como visualização única"));
    let fill = match (on, response.hovered()) {
        (true, false) => LIT,
        (true, true) => Color32::from_rgb(0x4a, 0xe0, 0x82),
        (false, false) => Color32::from_black_alpha(150),
        (false, true) => Color32::from_black_alpha(200),
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 17.0, fill);
    icons::draw(painter, pos2(rect.left() + 23.0, rect.center().y), 19.0, Icon::Once, ink);
    painter.galley(pos2(rect.left() + 38.0, rect.center().y - galley.size().y / 2.0), galley, ink);
    response
        .on_hover_text(if on {
            "Quem receber abre uma vez só, e não pode salvar nem encaminhar. Clique para enviar normalmente."
        } else {
            "Enviar para ser aberto uma vez só"
        })
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}

enum SoundAsk {
    Nothing,
    Pick,
    Clear,
}

/// Under a picture that goes as a sticker: the sound it plays, and the way to give it one.
fn sound_row(ui: &mut Ui, item: &Item, palette: &Palette) -> SoundAsk {
    let mut ask = SoundAsk::Nothing;
    egui::Frame::new()
        .fill(palette.raised)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(20)
        .inner_margin(Margin::symmetric(16, 4))
        .show(ui, |ui| {
            ui.set_width(WIDTH - 32.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon, _) = ui.allocate_exact_size(vec2(20.0, 34.0), Sense::hover());
                icons::draw(ui.painter(), icon.center(), 18.0, Icon::Wave, palette.weak);
                match item.sound_name() {
                    None => {
                        ui.label(
                            egui::RichText::new("Figurinha sem som").font(fonts::regular(13.5)).color(palette.weak),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if quiet_button(ui, palette, "Escolher um som…") {
                                ask = SoundAsk::Pick;
                            }
                        });
                    }
                    Some(name) => {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if quiet_button(ui, palette, "Tirar o som") {
                                ask = SoundAsk::Clear;
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                                paint::ellipsized(
                                    ui.painter(),
                                    pos2(rect.left(), rect.center().y),
                                    &name,
                                    fonts::regular(13.5),
                                    palette.text,
                                    rect.width(),
                                );
                            });
                        });
                    }
                }
            });
        });
    ask
}

/// A button that is only its words until the pointer is over it.
fn quiet_button(ui: &mut Ui, palette: &Palette, label: &str) -> bool {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), fonts::medium(13.0), palette.text);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 24.0, 30.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let painter = ui.painter();
    painter.rect_filled(rect, 15.0, if response.hovered() { palette.selected } else { palette.hover });
    painter.galley(rect.center() - galley.size() / 2.0, galley, palette.text);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// A small label over the picture.
fn badge(ui: &mut Ui, top_left: Pos2, text: &str) {
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(text.to_owned(), fonts::medium(12.0), Color32::WHITE);
    let rect = Rect::from_min_size(top_left, galley.size() + vec2(20.0, 12.0));
    painter.rect_filled(rect, rect.height() / 2.0, Color32::from_black_alpha(150));
    painter.galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

/// What stands in for the picture of a video, a sound or a document: its kind, its name and its size.
fn file_card(ui: &mut Ui, item: &Item, rect: Rect, palette: &Palette) {
    let painter = ui.painter();
    let center = rect.center();
    let (icon, color) = glyph(item.sent_as());
    let tile = Rect::from_center_size(pos2(center.x, center.y - 34.0), vec2(88.0, 88.0));
    painter.rect_filled(tile, 24.0, color);
    icons::draw(painter, tile.center(), 46.0, icon, Color32::WHITE);
    let room = WIDTH - 80.0;
    let (name, extension) = paint::file_name_galleys(painter, &item.name, fonts::semibold(15.5), palette.text, room);
    let name_width = name.size().x + extension.as_ref().map_or(0.0, |extension| extension.size().x);
    let name_at = pos2(center.x - name_width / 2.0, center.y + 38.0 - name.size().y / 2.0);
    let stem_width = name.size().x;
    painter.galley(name_at, name, palette.text);
    if let Some(extension) = extension {
        painter.galley(pos2(name_at.x + stem_width, name_at.y), extension, palette.text);
    }
    let detail = kind_text(item);
    painter.text(
        pos2(center.x, center.y + 62.0),
        egui::Align2::CENTER_CENTER,
        detail,
        fonts::regular(13.0),
        palette.weak,
    );
}

/// The icon and colour of a kind of file.
fn glyph(class: Option<Class>) -> (Icon, Color32) {
    match class {
        Some(Class::Video) => (Icon::Play, AVATARS[1]),
        Some(Class::Audio) => (Icon::Wave, AVATARS[3]),
        _ => (Icon::File, AVATARS[0]),
    }
}

/// "PDF · 2,4 MB", "Vídeo · 14 MB".
fn kind_text(item: &Item) -> String {
    let kind = match item.sent_as() {
        Some(Class::Image) => "Foto".to_owned(),
        Some(Class::Video) => "Vídeo".to_owned(),
        Some(Class::Audio) => "Áudio".to_owned(),
        _ => match &item.source {
            Source::File(path) => path
                .extension()
                .map(|extension| extension.to_string_lossy().to_uppercase())
                .filter(|extension| !extension.is_empty() && extension.chars().count() <= 5)
                .unwrap_or_else(|| "Documento".to_owned()),
            Source::Pasted(_) => "Foto".to_owned(),
        },
    };
    if item.size > 0 { format!("{kind} · {}", format::bytes_text(item.size)) } else { kind }
}

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect::<String>() + ".")
}

/// A rounded button with its right edge at `top_right.x`. Over a picture it is dark glass;
/// elsewhere it is a regular button. Returns whether it was clicked.
fn pill(
    ui: &mut Ui,
    id: &str,
    top_right: Pos2,
    icon: Option<Icon>,
    label: &str,
    palette: &Palette,
    glass: bool,
) -> bool {
    let ink = if glass { Color32::WHITE } else { palette.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), fonts::medium(13.0), ink);
    let width = galley.size().x + if icon.is_some() { 48.0 } else { 30.0 };
    let rect = Rect::from_min_size(pos2(top_right.x - width, top_right.y), vec2(width, 34.0));
    let response = ui.interact(rect, ui.make_persistent_id(("attach-pill", id)), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let fill = match (glass, response.hovered()) {
        (true, false) => Color32::from_black_alpha(150),
        (true, true) => Color32::from_black_alpha(200),
        (false, false) => palette.raised,
        (false, true) => palette.selected,
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 17.0, fill);
    let mut left = rect.left() + 15.0;
    if let Some(icon) = icon {
        icons::draw(painter, pos2(left + 8.0, rect.center().y), 20.0, icon, ink);
        left += 23.0;
    }
    painter.galley(pos2(left, rect.center().y - galley.size().y / 2.0), galley, ink);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// The files, one small picture each, to pick the one on show and to take one out.
fn strip(
    ui: &mut Ui,
    sheet: &Sheet,
    state: &mut State,
    palette: &Palette,
    accent: Color32,
) -> (Option<usize>, Option<usize>) {
    let (mut select, mut remove) = (None, None);
    ScrollArea::horizontal().id_salt("attach-strip").auto_shrink([false, true]).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (index, item) in sheet.items.iter().enumerate() {
                let (rect, response) = ui.allocate_exact_size(vec2(THUMB, THUMB), Sense::click());
                let painter = ui.painter();
                match (state.textures.get(&item.id), item.picture) {
                    (Some(texture), Some([width, height])) => {
                        let uv = paint::cover_uv(vec2(width as f32, height as f32), rect.size());
                        paint::picture(painter, rect, 10.0, texture.id(), uv, Color32::WHITE);
                    }
                    _ => {
                        let (icon, color) = glyph(item.sent_as());
                        painter.rect_filled(rect, 10.0, if item.load == Load::Ready { color } else { palette.raised });
                        match &item.load {
                            Load::Failed(_) => icons::draw(painter, rect.center(), 24.0, Icon::Warning, palette.alert),
                            Load::Opening => {}
                            Load::Ready => icons::draw(painter, rect.center(), 26.0, icon, Color32::WHITE),
                        }
                    }
                }
                let selected = index == sheet.current;
                if selected && state.strip_at != Some(item.id) {
                    state.strip_at = Some(item.id);
                    response.scroll_to_me(Some(Align::Center));
                }
                if selected {
                    painter.rect_stroke(rect.expand(1.5), 11.5, Stroke::new(2.5, accent), egui::StrokeKind::Outside);
                } else if !response.hovered() {
                    painter.rect_filled(rect, 10.0, Color32::from_black_alpha(if palette.dark { 70 } else { 28 }));
                }
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, item.name.clone()));
                let hovered = response.hovered();
                if response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(&item.name).clicked() {
                    select = Some(index);
                }
                // The way to take it out, over its corner.
                if hovered || selected {
                    let cross = Rect::from_center_size(rect.right_top() + vec2(-8.0, 8.0), vec2(22.0, 22.0));
                    let click =
                        ui.interact(cross, ui.make_persistent_id(("attach-thumb-remove", item.id)), Sense::click());
                    let painter = ui.painter();
                    painter.circle_filled(
                        cross.center(),
                        9.0,
                        Color32::from_black_alpha(if click.hovered() { 220 } else { 170 }),
                    );
                    icons::draw(painter, cross.center(), 11.0, Icon::Close, Color32::WHITE);
                    if click.on_hover_text("Tirar da lista").on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        remove = Some(index);
                    }
                }
            }
        });
    });
    (select, remove)
}

/// The line of text that goes under the picture. Sets `send` when the user pressed Enter in
/// it. With `people` (a group), an "@" word opens the list of who is in it; returns the
/// person whose name was just written.
fn caption_field(
    ui: &mut Ui,
    item: &mut Item,
    state: &mut State,
    palette: &Palette,
    accent: Color32,
    people: Option<&[Person]>,
    send: &mut bool,
) -> Option<Person> {
    if !item.can_have_caption() {
        state.point = None;
        return None;
    }
    // The keys that work the list of people are taken before the box sees them.
    let mut pick = None;
    if let Some(point) = state.point.as_mut().filter(|point| !point.people.is_empty()) {
        let last = point.people.len() - 1;
        let (down, up, take, leave) = ui.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::Enter) | input.consume_key(Modifiers::NONE, Key::Tab),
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
            pick = point.people.get(point.chosen).cloned().map(|who| (point.at, point.end, who));
        } else if leave {
            state.point_closed = Some(point.at);
            state.point = None;
        }
    }
    let mut written = None;
    if let Some((at, end, who)) = pick {
        written = write_name(&mut item.caption, at, end, who, state);
    }
    let frame = egui::Frame::new()
        .fill(palette.raised)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(20)
        .inner_margin(Margin::symmetric(16, 9))
        .show(ui, |ui| {
            ui.set_width(WIDTH - 32.0);
            ScrollArea::vertical().max_height(96.0).auto_shrink([false, true]).show(ui, |ui| {
                // A caption takes the same signs as a message, by the same keys and the same menu.
                let mut signs = std::mem::take(&mut state.signs);
                signs.keys(ui, &mut item.caption, None, Modifiers::SHIFT);
                let mut dressed = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
                    signs.layout(ui, text.as_str(), wrap, 14.5, palette)
                };
                let edit = TextEdit::multiline(&mut item.caption)
                    .id_salt(("attach-caption", item.id))
                    .font(fonts::regular(14.5))
                    .hint_text("Adicionar uma legenda…")
                    .desired_rows(1)
                    .desired_width(f32::INFINITY)
                    .frame(egui::Frame::NONE)
                    .layouter(&mut dressed)
                    .return_key(Some(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)));
                let output = edit.show(ui);
                let response = output.response.response;
                signs.menu(ui, &response, &mut item.caption, None, palette);
                state.signs = signs;
                if state.focused_for != Some(item.id) {
                    state.focused_for = Some(item.id);
                    state.point = None;
                    state.point_closed = None;
                    response.request_focus();
                }
                if let Some(index) = state.point_cursor.take() {
                    let cursor = egui::text::CCursor::new(index);
                    let mut edit_state = output.state;
                    edit_state.cursor.set_char_range(Some(egui::text::CCursorRange::one(cursor)));
                    edit_state.store(ui.ctx(), response.id);
                    response.request_focus();
                    ui.ctx().request_repaint();
                } else if response.has_focus() {
                    // The word under the cursor says whether the list is open, and of whom.
                    let caption = item.caption.as_str();
                    let cursor = output.cursor_range.map(|range| range.primary.index.0);
                    let end =
                        cursor.map(|cursor| caption.char_indices().nth(cursor).map_or(caption.len(), |(byte, _)| byte));
                    let word = end.and_then(|end| Some((end, format::pointing_word(caption, end)?)));
                    state.point = match (word, people) {
                        (Some((end, (at, word))), Some(people)) if state.point_closed != Some(at) => {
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
                            let before = state.point.take().filter(|before| before.at == at);
                            let chosen = before.as_ref().map_or(0, |before| before.chosen);
                            (people.is_empty() || !found.is_empty()).then(|| Pointing {
                                at,
                                end,
                                chosen: chosen.min(found.len().saturating_sub(1)),
                                people: found,
                                rect: before.and_then(|before| before.rect),
                            })
                        }
                        (Some(_), Some(_)) => None,
                        _ => {
                            state.point_closed = None;
                            None
                        }
                    };
                } else if !state
                    .point
                    .as_ref()
                    .and_then(|point| point.rect)
                    .zip(ui.input(|input| input.pointer.latest_pos()))
                    .is_some_and(|(rect, pointer)| rect.contains(pointer))
                {
                    // The box lost the cursor, and not to a click on the list.
                    state.point = None;
                }
                if response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter) && !input.modifiers.shift) {
                    *send = true;
                }
            });
        });
    if let Some((at, end, who)) = point_list(ui, state, palette, accent, frame.response.rect) {
        written = write_name(&mut item.caption, at, end, who, state);
    }
    written
}

/// Writes the name of who was chosen where the "@" word was, and puts the cursor after it.
fn write_name(caption: &mut String, at: usize, end: usize, who: Person, state: &mut State) -> Option<Person> {
    caption.get(at..end)?;
    caption.replace_range(at..end, &format!("@{} ", who.name));
    state.point_cursor = Some(caption[..at].chars().count() + who.name.chars().count() + 2);
    state.point = None;
    Some(who)
}

/// The list of people over the caption. Returns the one clicked, with the place of the
/// word their name goes in.
fn point_list(
    ui: &Ui,
    state: &mut State,
    palette: &Palette,
    accent: Color32,
    field: egui::Rect,
) -> Option<(usize, usize, Person)> {
    let point = state.point.as_mut()?;
    const LINE: f32 = 40.0;
    let lines = point.people.len().max(1) as f32;
    let size = vec2(field.width().min(320.0), lines * LINE + 12.0);
    let rect = egui::Rect::from_min_size(pos2(field.left(), field.top() - size.y - 8.0), size);
    point.rect = Some(rect);
    let mut clicked = None;
    // Over the sheet, which is a modal: only what is drawn above it can be clicked.
    egui::Area::new(egui::Id::unique("attach-point-list")).order(egui::Order::Tooltip).fixed_pos(rect.min).show(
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
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                return;
            }
            for (index, person) in point.people.iter().enumerate() {
                let line = egui::Rect::from_min_size(
                    pos2(rect.left() + 6.0, rect.top() + 6.0 + index as f32 * LINE),
                    vec2(size.x - 12.0, LINE),
                );
                let response = ui.interact(line, egui::Id::unique(("attach-point-line", index)), Sense::click());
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
                if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    clicked = Some((point.at, point.end, person.clone()));
                }
            }
        },
    );
    clicked
}

/// Add more, send as a document, cancel, send.
#[allow(clippy::too_many_arguments)]
fn footer(
    ui: &mut Ui,
    sheet: &mut Sheet,
    current: usize,
    palette: &Palette,
    accent: Color32,
    chosen: &mut Chosen,
    publishing: bool,
    blocked: bool,
) {
    ui.add_space(2.0);
    let (ready, opening) = (sheet.ready_count(), sheet.is_opening());
    let room = sheet.items.len() < MAX_ITEMS;
    let document_toggle = sheet.items.get(current).is_some_and(Item::can_be_document);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if room && add_button(ui, palette) {
            chosen.add = true;
        }
        if document_toggle && let Some(item) = sheet.items.get_mut(current) {
            tick_box(ui, palette, accent, "Enviar como documento", &mut item.as_document);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let verb = if publishing { "Publicar" } else { "Enviar" };
            let label = if ready > 1 { format!("{verb} {ready}") } else { verb.to_owned() };
            let send = primary(ui, &label, accent, !opening && ready > 0 && !blocked);
            if opening {
                send.on_hover_text("Ainda abrindo os arquivos…");
            } else if send.clicked() && !blocked {
                chosen.send = true;
            }
            if secondary(ui, "Cancelar").clicked() {
                chosen.cancel = true;
            }
        });
    });
}

/// A box to tick, with what it means beside it. Painted by hand: the stock one is a dark square
/// that all but disappears into a dark panel.
pub(super) fn tick_box(ui: &mut Ui, palette: &Palette, accent: Color32, label: &str, on: &mut bool) {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), fonts::regular(13.0), palette.text);
    let (rect, response) = ui.allocate_exact_size(vec2(18.0 + 9.0 + galley.size().x + 4.0, 34.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let ticked = *on;
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, ticked, label));
    let square = Rect::from_center_size(pos2(rect.left() + 9.0, rect.center().y), vec2(18.0, 18.0));
    let painter = ui.painter();
    if ticked {
        painter.rect_filled(square, 5.0, accent);
        let mark = [vec2(4.2, 9.4), vec2(7.6, 12.8), vec2(13.8, 5.6)].map(|offset| square.min + offset);
        painter.line(mark.to_vec(), Stroke::new(1.8, on_color(accent)));
    } else {
        let edge = if response.hovered() { palette.text } else { palette.weak };
        painter.rect_stroke(square, 5.0, Stroke::new(1.5, edge), egui::StrokeKind::Inside);
    }
    painter.galley(pos2(square.right() + 9.0, rect.center().y - galley.size().y / 2.0), galley, palette.text);
    response.on_hover_cursor(CursorIcon::PointingHand);
}

/// "+ Adicionar", a quiet button at the left of the footer.
fn add_button(ui: &mut Ui, palette: &Palette) -> bool {
    let galley = ui.painter().layout_no_wrap("Adicionar".to_owned(), fonts::medium(13.0), palette.weak);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 40.0, 34.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Adicionar mais arquivos"));
    let ink = if response.hovered() { palette.text } else { palette.weak };
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, 17.0, palette.hover);
    }
    icons::draw(painter, pos2(rect.left() + 18.0, rect.center().y), 15.0, Icon::Plus, ink);
    painter.galley(pos2(rect.left() + 31.0, rect.center().y - galley.size().y / 2.0), galley, ink);
    response.on_hover_text("Adicionar mais arquivos").on_hover_cursor(CursorIcon::PointingHand).clicked()
}
