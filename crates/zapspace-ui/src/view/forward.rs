//! The sheet that sends a message on to other chats of the same account.

use eframe::egui::{
    self, Align, Color32, Context, Key, Layout, Margin, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, pos2, vec2,
};
use zapspace_model::{Jid, Message, MessageKind};

use super::dialogs::{primary, secondary};
use super::paint;
use crate::fonts;
use crate::format;
use crate::state::Model;
use crate::theme::{Palette, account_color, on_color};

const WIDTH: f32 = 420.0;
const LINE: f32 = 52.0;
/// WhatsApp lets a message go on to this many chats at a time.
pub const MOST: usize = 5;

/// What the sheet remembers between frames.
#[derive(Default)]
pub struct State {
    /// The messages going on, in the order they go, while the sheet is open.
    messages: Vec<Message>,
    query: String,
    chosen: Vec<Jid>,
    focused: bool,
}

impl State {
    pub fn open(&mut self, messages: Vec<Message>) {
        *self = Self { messages, ..Self::default() };
    }

    pub fn is_open(&self) -> bool {
        !self.messages.is_empty()
    }
}

pub fn show(ctx: &Context, model: &mut Model, state: &mut State) {
    let Some(message) = state.messages.first() else {
        return;
    };
    // The chats are those of the account the message is in: it goes out from that number.
    let Some((tab, _)) = model.current_chat() else {
        *state = State::default();
        return;
    };
    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let accent = account_color(model.tabs[tab].profile.color);
    let several = state.messages.len();
    let what = match (message.kind, message.text.as_deref().filter(|text| !text.trim().is_empty())) {
        (MessageKind::Text, Some(text)) => text.split_whitespace().collect::<Vec<_>>().join(" "),
        (kind, Some(caption)) => {
            format!("{}: {}", format::kind_label(kind), caption.split_whitespace().collect::<Vec<_>>().join(" "))
        }
        (kind, None) => format::kind_label(kind).to_owned(),
    };
    let what = if several > 1 { format!("{several} mensagens") } else { what };
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(18)
        .inner_margin(Margin::same(20))
        .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });
    let (mut send, mut close) = (false, false);
    egui::Modal::new(egui::Id::unique("forward")).frame(frame).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(RichText::new("Encaminhar para").font(fonts::semibold(17.0)).color(palette.text));
        let (line, _) = ui.allocate_exact_size(vec2(WIDTH, 18.0), Sense::hover());
        paint::ellipsized(
            ui.painter(),
            pos2(line.left(), line.center().y),
            &what,
            fonts::regular(12.5),
            palette.weak,
            WIDTH,
        );
        egui::Frame::new().fill(palette.raised).corner_radius(11).inner_margin(Margin::symmetric(12, 7)).show(
            ui,
            |ui| {
                let edit = TextEdit::singleline(&mut state.query)
                    .hint_text("Procurar conversa ou grupo")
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
        let full = state.chosen.len() >= MOST;
        ScrollArea::vertical().max_height(LINE * 6.0).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut any = false;
            for row in &model.tabs[tab].chats {
                let jid = &row.chat.jid;
                if jid.is_status() || (!wanted.is_empty() && !format::fold(&row.title).contains(&wanted)) {
                    continue;
                }
                any = true;
                let (rect, click) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::click());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let on = state.chosen.contains(jid);
                let painter = ui.painter();
                if on || click.hovered() {
                    painter.rect_filled(rect, 10.0, if on { palette.chip_fill(accent) } else { palette.hover });
                }
                let center = pos2(rect.left() + 28.0, rect.center().y);
                paint::avatar(painter, center, 18.0, row.tint, &row.initials);
                let room = rect.width() - 56.0 - 44.0;
                paint::ellipsized(
                    painter,
                    pos2(rect.left() + 56.0, rect.center().y),
                    &row.title,
                    fonts::medium(14.0),
                    palette.text,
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
                let click = click.on_hover_cursor(egui::CursorIcon::PointingHand);
                if click.clicked() {
                    if on {
                        state.chosen.retain(|chosen| chosen != jid);
                    } else if !full {
                        state.chosen.push(jid.clone());
                    }
                }
            }
            if !any {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("Nenhuma conversa com esse nome.").font(fonts::regular(13.5)).color(palette.weak),
                    );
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
                if primary(ui, "Encaminhar", accent, count > 0).clicked() {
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
        for message in std::mem::take(&mut state.messages) {
            model.forward(&message.id, &state.chosen);
        }
        model.picked = None;
        close = true;
    }
    if close {
        *state = State::default();
    }
}
