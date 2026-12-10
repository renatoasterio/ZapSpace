//! The sticker panel: the library, one small picture each, over the conversation.
//! A click sends the sticker to the chat on screen, from the number that chat belongs to.

use std::collections::HashMap;

use eframe::egui::{
    self, Color32, Context, CursorIcon, Key, Modifiers, Order, Rect, Role, ScrollArea, Sense, Stroke, TextureHandle,
    TextureOptions, Ui, WidgetInfo, pos2, vec2,
};

use super::icons::{self, Icon};
use super::paint;
use crate::fonts;
use crate::state::Model;
use crate::theme::Palette;

const COLUMNS: usize = 5;
const CELL: f32 = 78.0;
const GAP: f32 = 6.0;
const WIDTH: f32 = COLUMNS as f32 * CELL + (COLUMNS as f32 - 1.0) * GAP;
const MAX_HEIGHT: f32 = 3.0 * CELL + 2.0 * GAP + 30.0;

/// What the panel asks the window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    /// Send this sticker of the library.
    Send(i64),
    /// Choose a picture to make a sticker of.
    Create,
}

/// What the panel remembers between frames.
#[derive(Default)]
pub struct State {
    textures: HashMap<i64, TextureHandle>,
}

/// Draws the panel when it is open, its bottom left corner at the top of `button` (the button that opens it).
pub fn show(ctx: &Context, model: &mut Model, state: &mut State, button: Option<Rect>) -> Outcome {
    let Some(button) = button.filter(|_| model.shelf.open && model.attach.sheet.is_none()) else {
        if !model.shelf.open {
            state.textures.clear();
        } else if model.attach.sheet.is_some() {
            // The sheet took over (a sticker is being made): the panel gets out of the way.
            model.shelf.close();
        }
        return Outcome::Stay;
    };
    for (id, image) in model.shelf.arrived.drain(..) {
        state.textures.insert(id, ctx.load_texture(format!("sticker-{id}"), image, TextureOptions::LINEAR));
    }
    if let Some(entries) = &model.shelf.entries {
        state.textures.retain(|id, _| entries.iter().any(|entry| entry.id == *id));
    }

    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(16)
        .inner_margin(14)
        .shadow(egui::Shadow { offset: [0, 10], blur: 30, spread: 0, color: Color32::from_black_alpha(90) });
    let mut outcome = Outcome::Stay;
    let mut remove = None;
    let area = egui::Area::new(egui::Id::unique("sticker-panel"))
        .order(Order::Foreground)
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(pos2(button.left() - 50.0, button.top() - 10.0))
        .constrain(true)
        .show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = vec2(GAP, GAP);
                if header(ui, &palette) {
                    outcome = Outcome::Create;
                }
                ui.add_space(4.0);
                match model.shelf.entries.clone() {
                    None => note(ui, &palette, "Abrindo…"),
                    Some(entries) if entries.is_empty() => {
                        note(ui, &palette, "Nenhuma figurinha ainda.\nUse \"Criar\" para fazer uma de uma imagem.");
                    }
                    Some(entries) => {
                        // The height is said outright: an area that grows upwards has no room of its own to offer.
                        let rows = entries.len().div_ceil(COLUMNS) as f32;
                        let height = (rows * CELL + (rows - 1.0) * GAP).min(MAX_HEIGHT);
                        ScrollArea::vertical()
                            .max_height(height)
                            .min_scrolled_height(height)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for row in entries.chunks(COLUMNS) {
                                    ui.horizontal(|ui| {
                                        for entry in row {
                                            let (rect, response) =
                                                ui.allocate_exact_size(vec2(CELL, CELL), Sense::click());
                                            if !ui.is_rect_visible(rect) {
                                                continue;
                                            }
                                            let texture = state.textures.get(&entry.id);
                                            if texture.is_none() {
                                                model.want_sticker_preview(entry.id);
                                            }
                                            cell(
                                                ui,
                                                &palette,
                                                rect,
                                                response.hovered(),
                                                texture,
                                                entry.animated,
                                                entry.sound_ms,
                                            );
                                            let label = match (entry.animated, entry.sound_ms > 0) {
                                                (_, true) => "Figurinha com som",
                                                (true, false) => "Figurinha animada",
                                                (false, false) => "Figurinha",
                                            };
                                            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
                                            super::menu::context(&response, &palette, super::menu::NARROW, |ui| {
                                                if super::menu::danger(
                                                    ui,
                                                    &palette,
                                                    Icon::Trash,
                                                    "Remover da biblioteca",
                                                ) {
                                                    remove = Some(entry.id);
                                                    ui.close();
                                                }
                                            });
                                            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                                outcome = Outcome::Send(entry.id);
                                            }
                                        }
                                    });
                                }
                            });
                    }
                }
            });
        });
    if let Some(id) = remove {
        model.remove_sticker(id);
    }

    // A press anywhere else, or Esc, puts the panel away. A press on the button is the button's own business.
    let panel = area.response.rect;
    let pressed_outside = ctx.input(|input| {
        input.pointer.any_pressed()
            && input.pointer.interact_pos().is_some_and(|at| !panel.contains(at) && !button.contains(at))
    });
    let menu_open = egui::Popup::is_any_open(ctx);
    let escaped = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    if escaped || (pressed_outside && !menu_open) || outcome != Outcome::Stay {
        model.shelf.close();
        state.textures.clear();
    }
    outcome
}

/// "Figurinhas", and the way to make one. Returns whether that was clicked.
fn header(ui: &mut Ui, palette: &Palette) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, 30.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 2.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "Figurinhas",
        fonts::semibold(15.0),
        palette.text,
    );
    let galley = ui.painter().layout_no_wrap("Criar".to_owned(), fonts::medium(13.0), palette.text);
    let width = galley.size().x + 44.0;
    let pill = Rect::from_min_size(pos2(rect.right() - width, rect.top()), vec2(width, 30.0));
    let response = ui.interact(pill, egui::Id::unique("sticker-create"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Criar figurinha"));
    let painter = ui.painter();
    painter.rect_filled(pill, 15.0, if response.hovered() { palette.selected } else { palette.raised });
    icons::draw(painter, pos2(pill.left() + 18.0, pill.center().y), 14.0, Icon::Plus, palette.text);
    painter.galley(pos2(pill.left() + 30.0, pill.center().y - galley.size().y / 2.0), galley, palette.text);
    response
        .on_hover_text("Fazer uma figurinha de uma imagem do computador")
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}

fn note(ui: &mut Ui, palette: &Palette, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, 96.0), Sense::hover());
    paint::centered(
        ui.painter(),
        rect.center().x,
        rect.center().y - 18.0,
        text,
        fonts::regular(13.0),
        palette.weak,
        WIDTH - 40.0,
    );
}

/// One sticker of the grid: its picture, and small marks for one that moves or makes a sound.
fn cell(
    ui: &Ui,
    palette: &Palette,
    rect: Rect,
    hovered: bool,
    texture: Option<&TextureHandle>,
    animated: bool,
    sound_ms: u32,
) {
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect, 12.0, palette.hover);
    }
    let room = rect.shrink(6.0);
    match texture {
        Some(texture) => {
            let size = paint::fit_inside(texture.resolution_vec2(), room.size(), 1.0);
            let at = Rect::from_center_size(room.center(), size);
            paint::picture(painter, at, 4.0, texture.id(), paint::WHOLE, Color32::WHITE);
        }
        None => {
            painter.rect_filled(room, 10.0, palette.raised);
        }
    }
    let mark = |corner: egui::Pos2, icon: Icon| {
        painter.circle_filled(corner, 9.0, Color32::from_black_alpha(170));
        icons::draw(painter, corner, 11.0, icon, Color32::WHITE);
    };
    if sound_ms > 0 {
        mark(rect.right_bottom() - vec2(12.0, 12.0), Icon::Wave);
    }
    if animated {
        mark(rect.left_bottom() + vec2(12.0, -12.0), Icon::Play);
    }
}
