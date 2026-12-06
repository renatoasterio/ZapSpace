//! The sheet that sends somebody's contact card to the chat on screen.

use eframe::egui::{
    self, Align, Color32, Context, Key, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, pos2, vec2,
};

use super::dialogs::{primary, secondary};
use super::paint;
use crate::fonts;
use crate::format;
use crate::state::{Card, Model};
use crate::theme::{AVATARS, Palette, account_color, on_color};

const WIDTH: f32 = 420.0;
const LINE: f32 = 52.0;
/// How many cards go out at a time.
pub const MOST: usize = 5;

/// What the sheet remembers between frames.
#[derive(Default)]
pub struct State {
    open: bool,
    /// Everybody whose card can be sent, by name.
    people: Vec<Card>,
    query: String,
    /// The phone numbers of the people chosen, in the order they go.
    chosen: Vec<String>,
    focused: bool,
}

impl State {
    pub fn open(&mut self, people: Vec<Card>) {
        *self = Self { open: true, people, ..Self::default() };
    }

    pub fn is_open(&self) -> bool {
        self.open
    }
}

pub fn show(ctx: &Context, model: &mut Model, state: &mut State) {
    if !state.open {
        return;
    }
    // The card goes to the chat on screen, from the account it is in.
    let Some((tab, _)) = model.current_chat() else {
        *state = State::default();
        return;
    };
    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let accent = account_color(model.tabs[tab].profile.color);
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(18)
        .inner_margin(Margin::same(20))
        .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });
    let (mut send, mut close) = (false, false);
    egui::Modal::new(egui::Id::unique("share-contact")).frame(frame).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(RichText::new("Enviar contato").font(fonts::semibold(17.0)).color(palette.text));
        egui::Frame::new().fill(palette.raised).corner_radius(11).inner_margin(Margin::symmetric(12, 7)).show(
            ui,
            |ui| {
                let edit = TextEdit::singleline(&mut state.query)
                    .hint_text("Procurar por nome ou número")
                    .font(fonts::regular(14.0))
                    .desired_width(f32::INFINITY)
                    .frame(egui::Frame::NONE);
                let response = ui.add(edit);
                if !state.focused || ui.memory(|memory| memory.focused().is_none()) {
                    state.focused = true;
                    response.request_focus();
                }
            },
        );
        let wanted = format::fold(state.query.trim());
        let digits: String = state.query.chars().filter(char::is_ascii_digit).collect();
        let full = state.chosen.len() >= MOST;
        ScrollArea::vertical().max_height(LINE * 6.0).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut any = false;
            for person in &state.people {
                let named = format::contains_all_words(&format::fold(&person.name), &wanted);
                let numbered = digits.len() >= 3 && person.phone.contains(&digits);
                if !wanted.is_empty() && !named && !numbered {
                    continue;
                }
                any = true;
                let (rect, click) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::click());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let on = state.chosen.contains(&person.phone);
                let painter = ui.painter();
                if on || click.hovered() {
                    painter.rect_filled(rect, 10.0, if on { palette.chip_fill(accent) } else { palette.hover });
                }
                let center = pos2(rect.left() + 28.0, rect.center().y);
                let tint =
                    person.phone.bytes().fold(0usize, |sum, byte| sum.wrapping_add(byte as usize)) % AVATARS.len();
                paint::avatar(painter, center, 18.0, tint, &format::initials(&person.name));
                let room = rect.width() - 56.0 - 44.0;
                paint::ellipsized(
                    painter,
                    pos2(rect.left() + 56.0, rect.center().y - 9.0),
                    &person.name,
                    fonts::medium(14.0),
                    palette.text,
                    room,
                );
                paint::ellipsized(
                    painter,
                    pos2(rect.left() + 56.0, rect.center().y + 10.0),
                    &format::pretty_digits(&person.phone),
                    fonts::regular(12.5),
                    palette.weak,
                    room,
                );
                let tick = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(20.0, 20.0));
                if on {
                    painter.circle_filled(tick.center(), 10.0, accent);
                    painter.text(
                        tick.center(),
                        egui::Align2::CENTER_CENTER,
                        "✓",
                        fonts::semibold(12.0),
                        on_color(accent),
                    );
                } else {
                    painter.circle_stroke(tick.center(), 9.5, Stroke::new(1.3, palette.line));
                }
                if click.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if on {
                        state.chosen.retain(|chosen| chosen != &person.phone);
                    } else if !full {
                        state.chosen.push(person.phone.clone());
                    }
                }
            }
            if !any {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    let none = if state.people.is_empty() {
                        "Nenhum contato com número conhecido nesta conta."
                    } else {
                        "Nenhum contato com esse nome ou número."
                    };
                    ui.label(RichText::new(none).font(fonts::regular(13.5)).color(palette.weak));
                });
            }
        });
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let count = state.chosen.len();
            let note =
                if full { format!("{count} de {MOST}: é o máximo por vez") } else { format!("{count} de {MOST}") };
            ui.label(RichText::new(note).font(fonts::regular(12.5)).color(palette.weak));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary(ui, "Enviar", accent, count > 0).clicked() {
                    send = true;
                }
                if secondary(ui, "Cancelar").clicked() {
                    close = true;
                }
            });
        });
    });
    close |= ctx.input(|input| input.key_pressed(Key::Escape));
    if send && !state.chosen.is_empty() {
        let cards: Vec<Card> = state
            .chosen
            .iter()
            .filter_map(|phone| state.people.iter().find(|person| &person.phone == phone).cloned())
            .collect();
        model.share_contacts(&cards);
        close = true;
    }
    if close {
        *state = State::default();
    }
}
