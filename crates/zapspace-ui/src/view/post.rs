//! The sheet where a status of words is written.
//!
//! The words sit on a card of the colour they will go out on, the way the people who see
//! the status will find them. When there is a web address among them its page is looked
//! up and shown under the card; the status takes it along unless the user says not to.

use eframe::egui::{
    self, Align, Color32, Context, Key, Layout, Margin, RichText, ScrollArea, Sense, Stroke, TextEdit, TextureHandle,
    Ui, vec2,
};

use super::dialogs::{primary, secondary};
use super::linkcard;
use crate::state::{Model, Page, STATUS_TEXT_MAX};
use crate::theme::{Palette, account_color, status_card};
use crate::{fonts, format};

const WIDTH: f32 = 440.0;
const CARD_HEIGHT: f32 = 280.0;
const INK: Color32 = Color32::from_rgb(0xf1, 0xf4, 0xf5);

/// What the sheet remembers between frames.
#[derive(Default)]
pub struct State {
    /// The words have had the cursor put in them.
    focused: bool,
    /// The picture of the page on show (if it has one), and the address it is of.
    picture: Option<(String, Option<TextureHandle>)>,
}

/// What the user did in the sheet this frame.
#[derive(Default)]
struct Chosen {
    changed: bool,
    publish: bool,
    cancel: bool,
    drop_page: bool,
}

pub fn show(ctx: &Context, model: &mut Model, state: &mut State) {
    let Some(account) = model.status_draft.as_ref().map(|draft| draft.account) else {
        *state = State::default();
        return;
    };
    let Some(who) = model.tabs.iter().find(|tab| tab.handle.id() == account).map(|tab| tab.profile.clone()) else {
        model.close_status_draft();
        return;
    };
    if let Some(wait) = model.tend_status_draft() {
        ctx.request_repaint_after(wait);
    }
    let accent = account_color(who.color);
    let card_fill = status_card(accent);
    let (note, _) = super::attach::status_note(model.status_reach.get(&account).copied(), false);
    let can_go = model.status_can_go(account);

    // The picture of the page becomes a texture once, and goes when the page does.
    let ready = model.status_draft.as_ref().and_then(|draft| match &draft.page {
        Page::Ready(preview) => Some(preview),
        _ => None,
    });
    match ready {
        Some(preview) if state.picture.as_ref().is_none_or(|(of, _)| *of != preview.url) => {
            state.picture = Some((preview.url.clone(), linkcard::texture(ctx, "status-page", preview)));
        }
        Some(_) => {}
        None => state.picture = None,
    }

    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(18)
        .inner_margin(Margin::same(22))
        .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });
    let mut chosen = Chosen::default();
    egui::Modal::new(egui::Id::unique("status-words")).frame(frame).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 10.0;
        super::attach::header(ui, &palette, "Publicar em ", "Meu status", &who.label, accent);
        let Some(draft) = model.status_draft.as_mut() else {
            return;
        };
        chosen.changed = card(ui, &mut draft.text, card_fill, state);
        match &draft.page {
            Page::None => {}
            Page::Resting { .. } | Page::Fetching { .. } => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(13.0).color(palette.weak));
                    weak(ui, &palette, "Buscando a prévia do endereço…");
                });
            }
            Page::Ready(preview) => {
                let texture = state.picture.as_ref().and_then(|(_, texture)| texture.as_ref());
                let words = linkcard::Words::of(preview);
                chosen.drop_page = linkcard::strip(ui, WIDTH, &words, texture, &palette, "Publicar sem a prévia");
            }
            Page::Missing { .. } => {
                weak(ui, &palette, "Este endereço não tem uma prévia para mostrar: o status sai só com o texto.");
            }
        }
        weak(ui, &palette, &note);
        ui.add_space(2.0);
        let length = draft.text.trim().chars().count();
        ui.horizontal(|ui| {
            let near = length * 10 >= STATUS_TEXT_MAX * 9;
            let counter = RichText::new(format!("{length}/{STATUS_TEXT_MAX}")).font(fonts::regular(12.5));
            ui.label(counter.color(if near { palette.text } else { palette.weak }));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let publish = primary(ui, "Publicar", accent, length > 0 && can_go);
                if publish.on_hover_text(format!("Publicar ({})", format::shortcut(false, "Enter"))).clicked() {
                    chosen.publish = true;
                }
                if secondary(ui, "Cancelar").clicked() {
                    chosen.cancel = true;
                }
            });
        });
    });
    ctx.input(|input| {
        chosen.cancel |= input.key_pressed(Key::Escape);
        // Read from the key itself: it carries the modifiers it was pressed with.
        chosen.publish |= input.events.iter().any(|event| {
            matches!(event, egui::Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.command)
        });
    });

    if chosen.changed {
        model.status_text_changed();
    }
    if chosen.drop_page {
        model.drop_status_page();
    }
    if chosen.cancel {
        model.close_status_draft();
    } else if chosen.publish {
        let [red, green, blue, _] = card_fill.to_array();
        model.publish_status_text(u32::from_be_bytes([0xff, red, green, blue]));
    }
}

/// The card and the words on it. Returns whether the words changed.
fn card(ui: &mut Ui, text: &mut String, fill: Color32, state: &mut State) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, CARD_HEIGHT), Sense::hover());
    ui.painter().rect_filled(rect, 14.0, fill);
    let room = rect.shrink2(vec2(26.0, 18.0));
    let font = fonts::medium(20.0);
    // The words stand in the middle of the card until they fill it.
    let measured = if text.is_empty() { "Ag" } else { text.as_str() };
    let tall = ui.painter().layout(measured.to_owned(), font.clone(), INK, room.width()).size().y;
    let above = ((room.height() - tall) / 2.0).max(0.0);
    let mut changed = false;
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(room).layout(Layout::top_down(Align::Center)));
    inside.visuals_mut().text_cursor.stroke.color = INK;
    inside.visuals_mut().selection.bg_fill = Color32::from_white_alpha(60);
    ScrollArea::vertical().id_salt("status-words").max_height(room.height()).auto_shrink([false, false]).show(
        &mut inside,
        |ui| {
            ui.add_space(above);
            let hint = RichText::new("Escreva o seu status").font(font.clone()).color(Color32::from_white_alpha(130));
            let edit = TextEdit::multiline(text)
                .id_salt("status-words-edit")
                .font(font)
                .text_color(INK)
                .hint_text(hint)
                .align(egui::Align2::CENTER_TOP)
                .char_limit(STATUS_TEXT_MAX)
                .desired_rows(1)
                .desired_width(room.width())
                .frame(egui::Frame::NONE);
            let response = ui.add(edit);
            // The words are all there is to type in here: the cursor is theirs whenever it
            // is nowhere (the menu that opened the sheet takes it along as it closes).
            if !state.focused || ui.memory(|memory| memory.focused().is_none()) {
                state.focused = true;
                response.request_focus();
            }
            changed = response.changed();
        },
    );
    changed
}

fn weak(ui: &mut Ui, palette: &Palette, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).font(fonts::regular(12.5)).color(palette.weak)).wrap());
}
