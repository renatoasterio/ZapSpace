//! The sheet with all the photos of an album: the ones the conversation draws together, of
//! which it shows only the first few.

use std::sync::Arc;

use eframe::egui::accesskit::Role;
use eframe::egui::{
    self, Align, Align2, Color32, Context, CornerRadius, CursorIcon, Key, Layout, Margin, Rect, RichText, ScrollArea,
    Sense, Stroke, WidgetInfo, pos2, vec2,
};
use zapspace_model::{Message, MessageId};

use super::conversation::{Asked, Offers, RowAct, View, message_menu, obey, paint_tile, sender_name};
use super::dialogs::{primary, secondary};
use super::icons::{self, Icon};
use super::media::{self, Previews};
use super::menu;
use crate::fonts;
use crate::open::Want;
use crate::state::{Model, can_pick};
use crate::theme::{Palette, account_color, on_color};
use crate::thread::Album;

/// The widest and the narrowest the photos of the sheet are together.
const WIDEST: f32 = 640.0;
const NARROWEST: f32 = 280.0;
/// A photo is about this big: as many go side by side as fit.
const TILE: f32 = 150.0;
const GAP: f32 = 5.0;
/// The mark that picks a photo, in its corner.
const MARK: f32 = 11.0;

/// Shows the sheet, if it is open. `under` is whether something else was open over it when
/// the frame began: the Escape key is for that.
pub fn show(ctx: &Context, model: &mut Model, view: &mut View, under: bool) {
    let Some(open) = view.album.clone() else {
        return;
    };
    let Some((tab, _)) = model.current_chat() else {
        view.album = None;
        return;
    };
    let Some(thread) = model.thread.as_ref() else {
        view.album = None;
        return;
    };
    // Looked for in every frame: photos still arriving join it, and one taken back leaves it.
    let run = thread.rows().iter().position(|row| row.message.id == open).map(|index| thread.album_around(index));
    let Some(run) = run.map(|run| &thread.rows()[run]) else {
        view.album = None;
        return;
    };
    let Album::First(head) = &run[0].album else {
        view.album = None;
        return;
    };
    if !under {
        // What is typed is not for the box behind the sheet.
        ctx.memory_mut(egui::Memory::stop_text_input);
    }

    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let accent = account_color(model.tabs[tab].profile.color);
    let picked = model.picked.as_deref().unwrap_or_default();
    let can: Vec<&Message> = run.iter().map(|row| &row.message).filter(|message| can_pick(message)).collect();
    let chosen: Vec<&Message> = can.iter().copied().filter(|message| picked.contains(&message.id)).collect();
    let ids = || -> Vec<MessageId> { can.iter().map(|message| message.id.clone()).collect() };
    let owned = |messages: &[&Message]| -> Vec<Message> { messages.iter().map(|message| (*message).clone()).collect() };

    let archive = Arc::clone(model.tabs[tab].handle.archive());
    let mut previews =
        Previews::new(&mut view.thumbs, &mut view.movers, &model.sticker_files, &archive, thread.account);
    let screen = ctx.content_rect().size();
    let width = (screen.x - 120.0).clamp(NARROWEST, WIDEST);
    let columns = ((width + GAP) / (TILE + GAP)).round().max(2.0);
    let side = (width - GAP * (columns - 1.0)) / columns;
    let columns = columns as usize;
    let lines = run.len().div_ceil(columns);
    let tall = lines as f32 * (side + GAP) - GAP;

    let mut acts = Vec::new();
    let mut close = false;
    let frame = egui::Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(18)
        .inner_margin(Margin::same(20))
        .shadow(egui::Shadow { offset: [0, 14], blur: 40, spread: 0, color: Color32::from_black_alpha(120) });
    let modal = egui::Modal::new(egui::Id::unique("album")).frame(frame).show(ctx, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 8.0;
        let title = format!("{} {}", head.count, head.what);
        ui.label(RichText::new(title).font(fonts::semibold(17.0)).color(palette.text));
        let who = if run[0].message.from_me { "Você".to_owned() } else { sender_name(&run[0]) };
        let when = thread.clock().full(run[0].message.timestamp);
        ui.label(RichText::new(format!("{who} · {when}")).font(fonts::regular(12.5)).color(palette.weak));

        let room = tall.min((screen.y - 260.0).max(side));
        ScrollArea::vertical().max_height(room).min_scrolled_height(room).auto_shrink([false, true]).show_viewport(
            ui,
            |ui, seen| {
                let (_, area) = ui.allocate_space(vec2(width, tall));
                for (place, row) in run.iter().enumerate() {
                    let (column, line) = ((place % columns) as f32, (place / columns) as f32);
                    let top = line * (side + GAP);
                    if top > seen.max.y || top + side < seen.min.y {
                        continue;
                    }
                    let message = &row.message;
                    let tile = Rect::from_min_size(area.min + vec2(column * (side + GAP), top), vec2(side, side));
                    let corners = CornerRadius::same(8);
                    let painter = ui.painter().clone();
                    paint_tile(
                        ctx,
                        &painter,
                        &palette,
                        thread,
                        row,
                        tile,
                        corners,
                        &mut previews,
                        &model.opened,
                        &model.sending,
                        &mut acts,
                    );
                    let want = Want::by_default(message).filter(|_| media::Phase::of(message) == media::Phase::Done);
                    let on = picked.contains(&message.id);
                    if on {
                        painter.rect_stroke(tile, corners, Stroke::new(3.0, accent), egui::StrokeKind::Inside);
                    }
                    if let Some(first) = row.reactions.first() {
                        let at = tile.left_bottom() + vec2(8.0, -8.0);
                        painter.text(at, Align2::LEFT_BOTTOM, &first.emoji, fonts::regular(17.0), palette.text);
                    }

                    let button = ui.interact(tile, ui.make_persistent_id(("photo", row.seq)), Sense::click());
                    let label = format!("{} {} de {}", crate::format::kind_label(message.kind), place + 1, head.count);
                    button.widget_info(|| WidgetInfo::labeled(Role::Button, want.is_some(), &label));
                    menu::context(&button, &palette, menu::WIDE, |ui| {
                        let offers = Offers { by_default: want, ..Offers::default() };
                        message_menu(ui, &palette, accent, thread, row, &offers, &mut acts);
                    });
                    let button = button.on_hover_cursor(CursorIcon::PointingHand);
                    let mut marked = false;
                    // The mark shows under the pointer, and on every photo once one is picked.
                    if can_pick(message) && (!chosen.is_empty() || ui.rect_contains_pointer(tile)) {
                        let at = pos2(tile.right() - 8.0 - MARK, tile.top() + 8.0 + MARK);
                        let spot = Rect::from_center_size(at, vec2(4.0 * MARK, 4.0 * MARK)).intersect(tile);
                        let mark = ui
                            .interact(spot, ui.make_persistent_id(("mark", row.seq)), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        mark.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, "Selecionar"));
                        marked = mark.clicked();
                        painter.circle_filled(at, MARK, if on { accent } else { Color32::from_black_alpha(110) });
                        if on {
                            icons::draw(&painter, at, 15.0, Icon::Check, on_color(accent));
                        } else {
                            painter.circle_stroke(at, MARK - 0.75, Stroke::new(1.5, Color32::WHITE));
                        }
                    }
                    if marked || (button.clicked() && !chosen.is_empty() && can_pick(message)) {
                        acts.push(RowAct::Pick(message.id.clone()));
                    } else if button.clicked()
                        && let Some((want, part)) = want
                    {
                        acts.push(RowAct::Open(Box::new(message.clone()), part, want));
                    }
                }
            },
        );

        ui.add_space(4.0);
        // How the saving is going is told by the conversation, which is behind the sheet.
        let said = match (&model.notice, chosen.len()) {
            (Some(notice), _) => notice.clone(),
            (None, 0) => "Clique em uma para abrir.".to_owned(),
            (None, 1) => "1 selecionada".to_owned(),
            (None, count) => format!("{count} selecionadas"),
        };
        ui.label(RichText::new(said).font(fonts::regular(12.5)).color(palette.weak));
        ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
            // What the buttons are for: the ones picked, or all of them.
            let what = if chosen.is_empty() { &can } else { &chosen };
            let count = chosen.len();
            let save = if count == 0 { format!("Salvar {}", head.all) } else { format!("Salvar ({count})") };
            if primary(ui, &save, accent, !what.is_empty()).clicked() {
                acts.push(RowAct::SaveAll(owned(what)));
            }
            if !can.is_empty() {
                if secondary(ui, Want::SaveAs.verb()).clicked() {
                    acts.push(RowAct::SaveAllAs(owned(what)));
                }
                if secondary(ui, "Encaminhar…").clicked() {
                    acts.push(RowAct::Ask(Asked::Forward(owned(what))));
                }
                let all = chosen.len() == can.len();
                if secondary(ui, if all { "Limpar seleção" } else { "Selecionar tudo" }).clicked() {
                    acts.push(RowAct::PickAll(ids()));
                }
            }
            if secondary(ui, "Fechar").clicked() {
                close = true;
            }
        });
    });
    if !under {
        close |= ctx.input(|input| input.key_pressed(Key::Escape)) || modal.backdrop_response.clicked();
    }
    // What goes on in the box of the conversation, or in another one, is not seen from here.
    close |= acts.iter().any(|act| matches!(act, RowAct::Reply(_) | RowAct::ReplyPrivately(_)));
    if close {
        view.album = None;
    }
    obey(model, view, acts);
}
