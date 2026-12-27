//! The picture a message carries, sharp and as big as the window lets it be; or its film,
//! playing. A click on a film (or the space bar) holds it or lets it go on; at its end, a
//! click plays it again. Under a film are its button, its line of time, which a click or a
//! drag moves the film along, and where it is of how long; the arrows go five seconds
//! back and on with Shift held.
//!
//! The arrows alone, or the round buttons at the sides, go to the picture or video before
//! and after it in the chat, without closing the viewer; the top says which one of how
//! many is on show.
//!
//! A right click on what is on show opens its menu, which does what the menu of its message
//! does in the conversation, without going back there: answer it with an emoji or with
//! words, send it on to other chats, go to where it is in the conversation, see who it
//! reached, delete it. It also copies the picture, as a picture, for other programs
//! (Command-C does the same), takes it to the editor to be cropped and drawn on and sent
//! from there, and saves the file, in the Downloads folder or where the user says. The top
//! has the two ways of saving too.
//!
//! It covers the window until it is closed: with Escape, with its button, or with a click
//! beside the picture. The picture is one texture, made when the file is opened and dropped
//! when the viewer closes; the pixels it was made from are kept beside it, to be copied.

use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, ColorImage, Context, Key, Layout, Rect, Sense, TextureHandle, TextureOptions, Ui, UiBuilder,
    pos2, vec2,
};
use zapspace_model::{Message, MessageId, Timestamp};

use super::conversation::{QUICK_REACTIONS, Reacted, emoji_row};
use super::icons::{self, Icon};
use super::{menu, paint};
use crate::film::{Film, Trouble};
use crate::fonts;
use crate::open::{MediaKey, Want};
use crate::state::Model;
use crate::theme::{Palette, account_color};

const BACKDROP: Color32 = Color32::from_rgb(0x0a, 0x0f, 0x12);
const INK: Color32 = Color32::from_rgb(0xe9, 0xed, 0xef);
const WEAK: Color32 = Color32::from_rgb(0x9a, 0xa5, 0xab);
const TOP: f32 = 52.0;
const MARGIN: f32 = 24.0;
/// The room under a film for its button and its line of time.
const CONTROLS: f32 = 44.0;
/// How far an arrow key moves a film.
const STEP_MS: u32 = 5_000;
/// How long the top says the picture was copied, or its message answered.
const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(1_800);

/// What the viewer keeps between frames: the picture, as the graphics card has it.
#[derive(Default)]
pub struct State {
    shown: Option<(MediaKey, TextureHandle)>,
    /// The pixels of the texture, for the clipboard.
    pixels: Option<(MediaKey, Arc<ColorImage>)>,
    /// The message of what is on show, when its menu can act on it.
    forwardable: Option<(MediaKey, Option<About>)>,
    /// When the picture was last copied, or its message answered with an emoji: the top
    /// says so for a moment, in the words of `told`.
    copied_at: Option<std::time::Instant>,
    told: &'static str,
    film: Option<(MediaKey, Film)>,
    /// Why the film on show could not be played.
    trouble: Option<Trouble>,
    /// Where the next helper starts the film: one that ended is moved by starting it anew.
    resume_at: u32,
    /// Where the film was last sent to, so that a drag does not ask for the same point twice.
    sent_to: Option<u32>,
    /// How fast films play: kept from one film to the next, while the window is open.
    speed: crate::open::Speed,
    /// Where what is on show stands among the pictures and videos of its chat.
    place: Option<(MediaKey, (u64, u64))>,
}

/// What the menu needs to know of the message on show.
#[derive(Clone)]
struct About {
    message: Message,
    /// It is among the messages the conversation has read: it can be answered from here.
    loaded: bool,
    /// The emoji this account answered it with.
    mine: Option<String>,
    /// The colour of the account it is in.
    accent: Color32,
}

/// The message on show, when it is one of the chat on screen that reached the server.
fn about(model: &Model) -> Option<About> {
    let message = model.viewed_forwardable()?;
    let account = model.opened.viewer.as_ref()?.key.account;
    let row = model.thread.as_ref().and_then(|thread| thread.rows().iter().find(|row| row.message.id == message.id));
    let mine = row.and_then(|row| row.reactions.iter().find(|given| given.mine)).map(|given| given.emoji.clone());
    let color = model.tabs.iter().find(|tab| tab.handle.id() == account)?.profile.color;
    Some(About { loaded: row.is_some(), mine, accent: account_color(color), message })
}

enum Outcome {
    Stay,
    Close,
    Save,
    SaveAs,
    Forward(Box<Message>),
    /// Answer the message with an emoji, or take the answer back.
    React(MessageId, Option<&'static str>),
    /// The whole list of emojis, to answer it with one.
    Emojis(MessageId),
    Reply(MessageId),
    /// Show it where it is in the conversation.
    Goto(MessageId),
    /// Who it reached.
    Reached(MessageId),
    Revoke(MessageId),
    Remove(MessageId),
    /// Take the picture to the editor.
    Edit,
}

/// What the window does next, when the menu of what was on show asked for something the
/// viewer does not do itself. The viewer is closed by then.
pub enum Asked {
    /// The list of chats, to send the message on to some of them.
    Forward(Box<Message>),
    /// The whole list of emojis, to answer the message with one.
    Emojis(MessageId),
    /// The next text answers the message: the box where it is written takes the keys.
    Reply,
}

/// Shows what is open, if anything. Returns what its menu asked of the window, if anything:
/// the viewer is closed then, for the sheet or the box that does it.
pub fn show(ctx: &Context, model: &mut Model, state: &mut State) -> Option<Asked> {
    let quiet = model.opened.quiet;
    let on_show = model.opened.viewer.as_ref().map(|viewer| viewer.key.clone());
    if state.place.as_ref().map(|(key, _)| key) != on_show.as_ref() {
        state.place = on_show.clone().zip(model.viewed_place());
    }
    if state.forwardable.as_ref().map(|(key, _)| key) != on_show.as_ref() {
        state.forwardable = on_show.map(|key| (key, about(model)));
    }
    let about = state.forwardable.as_ref().and_then(|(_, about)| about.clone());
    let can_edit = model.can_edit_viewed();
    let now = Timestamp::now();
    let (place, total) = state.place.as_ref().map_or((0, 0), |(_, place)| *place);
    let (has_older, has_newer) = (place > 1, place < total);
    let mut step: Option<bool> = None;
    let Some(viewer) = model.opened.viewer.as_mut() else {
        state.shown = None;
        state.film = None;
        state.resume_at = 0;
        state.place = None;
        state.pixels = None;
        state.forwardable = None;
        state.copied_at = None;
        return None;
    };
    if state.film.as_ref().is_some_and(|(key, _)| *key != viewer.key) {
        state.film = None;
        state.resume_at = 0;
    }
    if viewer.film && !viewer.failed && state.film.is_none() {
        // As many pixels as the window has: the helper never hands over more.
        let room = ctx.content_rect().size() * ctx.pixels_per_point();
        let from = std::mem::take(&mut state.resume_at);
        state.sent_to = None;
        let speed = state.speed.times();
        match Film::start_at_speed(&viewer.path, [room.x as u32, room.y as u32], quiet, from, speed, ctx) {
            Some(film) => state.film = Some((viewer.key.clone(), film)),
            None => (viewer.failed, state.trouble) = (true, Some(Trouble::at_start())),
        }
    }
    let mut film_ended = false;
    let mut film_progress = None;
    let mut film_texture = None;
    let (mut film_times, mut film_paused) = ((0, 0), false);
    let mut seek_to: Option<u32> = None;
    let film_speed = state.speed;
    let mut faster = false;
    if let Some((_, film)) = state.film.as_mut() {
        film_texture = film.tick(ctx);
        film_ended = film.ended();
        film_progress = Some(film.progress());
        film_times = film.times();
        film_paused = film.is_paused();
        if film_ended && film_texture.is_none() && !viewer.failed {
            match film.trouble() {
                Some(trouble) => (viewer.failed, state.trouble) = (true, Some(trouble)),
                // It is still leaving: it is asked again in a moment.
                None => ctx.request_repaint_after(std::time::Duration::from_millis(20)),
            }
        }
    }
    let is_film = viewer.film;
    // Sent to be seen a single time: it is looked at, and nothing else.
    let once = viewer.once;
    let mut film_click = false;
    if state.shown.as_ref().is_some_and(|(key, _)| *key != viewer.key) {
        state.shown = None;
        state.pixels = None;
    }
    if let Some(image) = viewer.image.take() {
        let texture = ctx.load_texture("viewer", image.clone(), TextureOptions::LINEAR);
        state.shown = Some((viewer.key.clone(), texture));
        state.pixels = Some((viewer.key.clone(), image));
    }
    let pixels = if is_film { None } else { state.pixels.as_ref().map(|(_, pixels)| pixels.clone()) };
    let palette = Palette::of(ctx.global_style().visuals.dark_mode);
    let mut copy = false;
    let copied = state.copied_at.filter(|at| at.elapsed() < COPIED_FOR);
    let told = state.told;
    if let Some(at) = copied {
        ctx.request_repaint_after(COPIED_FOR.saturating_sub(at.elapsed()));
    }
    let texture =
        film_texture.or_else(|| state.shown.as_ref().map(|(_, texture)| (texture.id(), texture.resolution_vec2())));
    let (name, failed) = (viewer.name.clone(), viewer.failed);
    let trouble = state.trouble.unwrap_or(Trouble::Other);

    let mut outcome = Outcome::Stay;
    egui::Modal::new(egui::Id::unique("picture-viewer"))
        .frame(egui::Frame::new().fill(BACKDROP))
        .backdrop_color(BACKDROP)
        .show(ctx, |ui| {
            let (full, _) = ui.allocate_exact_size(ui.ctx().content_rect().size(), Sense::hover());
            ui.painter().rect_filled(full, 0.0, BACKDROP);
            let top = Rect::from_min_max(full.min, pos2(full.right(), full.top() + TOP));
            let mut room = Rect::from_min_max(top.left_bottom(), full.max).shrink(MARGIN);
            if is_film {
                room.max.y -= CONTROLS;
            }

            // A click beside the picture closes it; the picture itself swallows its clicks.
            let beside = ui.interact(room.expand(MARGIN), ui.scope_id().with("beside"), Sense::click());
            match texture {
                Some((id, size)) if room.is_positive() => {
                    let fitted = paint::fit_inside(size, room.size(), 1.0);
                    let rect = Rect::from_center_size(room.center(), fitted);
                    paint::picture(
                        ui.painter(),
                        rect,
                        4.0,
                        id,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    let click = ui.interact(rect, ui.scope_id().with("picture"), Sense::click());
                    menu::context(&click, &palette, menu::WIDE, |ui| {
                        if once {
                            menu::note(ui, &palette, "Visualização única: não pode ser salva");
                            return;
                        }
                        // What the menu of the message does in the conversation, first.
                        if let Some(about) = &about {
                            let id = &about.message.id;
                            match emoji_row(ui, &palette, about.accent, about.mine.as_deref()) {
                                Some(Reacted::With(emoji, chosen)) => {
                                    outcome = Outcome::React(id.clone(), (!chosen).then_some(emoji));
                                    ui.close();
                                }
                                Some(Reacted::More) => {
                                    outcome = Outcome::Emojis(id.clone());
                                    ui.close();
                                }
                                None => {}
                            }
                            // One given from the phone with another emoji can still be taken back.
                            if about.mine.as_deref().is_some_and(|mine| !QUICK_REACTIONS.contains(&mine))
                                && menu::item(ui, &palette, Icon::Close, "Tirar a reação")
                            {
                                outcome = Outcome::React(id.clone(), None);
                                ui.close();
                            }
                            menu::rule(ui, &palette);
                            if about.loaded && menu::item(ui, &palette, Icon::Undo, "Responder") {
                                outcome = Outcome::Reply(id.clone());
                                ui.close();
                            }
                            if menu::item(ui, &palette, Icon::Redo, "Encaminhar…") {
                                outcome = Outcome::Forward(Box::new(about.message.clone()));
                                ui.close();
                            }
                            if menu::item(ui, &palette, Icon::Search, "Ir para a mensagem") {
                                outcome = Outcome::Goto(id.clone());
                                ui.close();
                            }
                            menu::rule(ui, &palette);
                        }
                        if pixels.is_some() && menu::item(ui, &palette, Icon::Copy, "Copiar imagem") {
                            copy = true;
                            ui.close();
                        }
                        if can_edit && pixels.is_some() && menu::item(ui, &palette, Icon::Pencil, "Editar…") {
                            outcome = Outcome::Edit;
                            ui.close();
                        }
                        if menu::item(ui, &palette, Icon::Download, Want::Save.verb()) {
                            outcome = Outcome::Save;
                            ui.close();
                        }
                        if menu::item(ui, &palette, Icon::Folder, Want::SaveAs.verb()) {
                            outcome = Outcome::SaveAs;
                            ui.close();
                        }
                        let Some(about) = &about else {
                            return;
                        };
                        let (message, id) = (&about.message, &about.message.id);
                        if message.from_me {
                            menu::rule(ui, &palette);
                            if menu::item(ui, &palette, Icon::Check, "Dados da mensagem") {
                                outcome = Outcome::Reached(id.clone());
                                ui.close();
                            }
                        }
                        // What cannot be undone comes last.
                        let revocable = crate::state::can_revoke(message, now);
                        let removable = crate::state::can_remove(message);
                        if revocable || removable {
                            menu::rule(ui, &palette);
                        }
                        if revocable && menu::danger(ui, &palette, Icon::Trash, "Apagar para todos…") {
                            outcome = Outcome::Revoke(id.clone());
                            ui.close();
                        }
                        if removable && menu::danger(ui, &palette, Icon::Trash, "Apagar para mim…") {
                            outcome = Outcome::Remove(id.clone());
                            ui.close();
                        }
                    });
                    if is_film {
                        film_click = click.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                        if let Some(progress) = film_progress {
                            let wide = rect.width().max(340.0).min(room.width());
                            let row = Rect::from_center_size(
                                pos2(room.center().x, rect.bottom() + 8.0 + 15.0),
                                vec2(wide, 30.0),
                            );
                            // Its own ground: a click between its parts does not close the viewer.
                            ui.interact(row.expand(6.0), ui.scope_id().with("controls"), Sense::click());
                            let painter = ui.painter().clone();
                            // Hold it, or let it go on.
                            let button = Rect::from_min_size(row.min, vec2(30.0, 30.0));
                            let press = ui
                                .interact(button, ui.scope_id().with("hold"), Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if press.hovered() {
                                painter.circle_filled(button.center(), 15.0, Color32::from_white_alpha(28));
                            }
                            if film_paused || film_ended {
                                let (x, y) = (button.center().x, button.center().y);
                                let play = vec![pos2(x - 4.0, y - 7.0), pos2(x + 7.0, y), pos2(x - 4.0, y + 7.0)];
                                painter.add(egui::Shape::convex_polygon(play, INK, egui::Stroke::NONE));
                            } else {
                                for side in [-4.5, 1.5] {
                                    let bar = Rect::from_min_size(button.center() + vec2(side, -6.5), vec2(3.0, 13.0));
                                    painter.rect_filled(bar, 1.0, INK);
                                }
                            }
                            let press = press.on_hover_text(if film_paused || film_ended {
                                "Tocar (espaço)"
                            } else {
                                "Pausar (espaço)"
                            });
                            film_click |= press.clicked();
                            // Where it is, of how long.
                            let (at, lasts) = film_times;
                            let said = format!(
                                "{} / {}",
                                crate::format::duration_text(at),
                                crate::format::duration_text(lasts)
                            );
                            let said = painter.layout_no_wrap(said, fonts::regular(12.5), INK);
                            // How fast it plays: a click makes it faster.
                            let pace =
                                Rect::from_min_size(pos2(row.right() - 44.0, row.center().y - 11.0), vec2(44.0, 22.0));
                            let pressed = ui
                                .interact(pace, ui.scope_id().with("speed"), Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Velocidade: um clique passa para a seguinte");
                            let ground = if pressed.hovered() { 60 } else { 34 };
                            painter.rect_filled(pace, 11.0, Color32::from_white_alpha(ground));
                            painter.text(
                                pace.center(),
                                egui::Align2::CENTER_CENTER,
                                film_speed.label(),
                                fonts::semibold(12.0),
                                INK,
                            );
                            faster |= pressed.clicked();
                            let said_at =
                                pos2(pace.left() - 12.0 - said.size().x, row.center().y - said.size().y / 2.0);
                            let line = Rect::from_min_max(
                                pos2(button.right() + 12.0, row.center().y - 2.0),
                                pos2(said_at.x - 14.0, row.center().y + 2.0),
                            );
                            painter.galley(said_at, said, INK);
                            // The line of time: a click or a drag moves the film along it.
                            let grip = ui
                                .interact(
                                    line.expand2(vec2(6.0, 11.0)),
                                    ui.scope_id().with("time"),
                                    Sense::click_and_drag(),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            let mut shown = progress;
                            if lasts > 0
                                && line.width() > 1.0
                                && (grip.is_pointer_button_down_on() || grip.dragged() || grip.clicked())
                                && let Some(pointer) = grip.interact_pointer_pos()
                            {
                                shown = ((pointer.x - line.left()) / line.width()).clamp(0.0, 1.0);
                                seek_to = Some((shown * lasts as f32) as u32);
                            }
                            painter.rect_filled(line, 2.0, Color32::from_white_alpha(50));
                            let done = Rect::from_min_size(line.min, vec2(line.width() * shown, line.height()));
                            painter.rect_filled(done, 2.0, INK);
                            let knob = pos2(done.right(), line.center().y);
                            painter.circle_filled(knob, if grip.hovered() || grip.dragged() { 7.0 } else { 5.5 }, INK);
                        }
                    }
                }
                _ => {
                    let text = match (failed, is_film) {
                        (true, true) => &trouble.text(),
                        (true, false) => "Não foi possível abrir esta imagem.",
                        (false, _) => "Abrindo…",
                    };
                    paint_notice(ui, room, text);
                }
            }
            if beside.clicked() {
                outcome = Outcome::Close;
            }
            // To the one before and the one after, over whatever is under them.
            for (newer, there) in [(false, has_older), (true, has_newer)] {
                if !there {
                    continue;
                }
                let x = if newer { full.right() - 40.0 } else { full.left() + 40.0 };
                let button = Rect::from_center_size(pos2(x, room.center().y), vec2(44.0, 44.0));
                let press = ui
                    .interact(button, ui.scope_id().with(("step", newer)), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                press.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        true,
                        if newer { "Próxima mídia" } else { "Mídia anterior" },
                    )
                });
                let ground = if press.hovered() { 210 } else { 140 };
                ui.painter().circle_filled(button.center(), 22.0, Color32::from_black_alpha(ground));
                ui.painter().circle_stroke(
                    button.center(),
                    22.0,
                    egui::Stroke::new(1.0, Color32::from_white_alpha(36)),
                );
                let icon = if newer { Icon::ChevronRight } else { Icon::ChevronLeft };
                icons::draw(ui.painter(), button.center(), 20.0, icon, INK);
                if press.on_hover_text(if newer { "Próxima (→)" } else { "Anterior (←)" }).clicked() {
                    step = Some(newer);
                }
            }

            let mut bar = ui.new_child(UiBuilder::new().max_rect(top.shrink2(vec2(16.0, 10.0))));
            *bar.visuals_mut() = egui::Visuals::dark();
            bar.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Fechar").clicked() {
                    outcome = Outcome::Close;
                }
                // Read from the left: Downloads first, as in the menus.
                if !once && ui.add_enabled(!failed || is_film, egui::Button::new(Want::SaveAs.verb())).clicked() {
                    outcome = Outcome::SaveAs;
                }
                if !once && ui.add_enabled(!failed || is_film, egui::Button::new(Want::Save.verb())).clicked() {
                    outcome = Outcome::Save;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if copied.is_some() {
                        icons::draw_at(ui, 16.0, Icon::Check, INK);
                        ui.label(egui::RichText::new(told).font(fonts::regular(13.0)).color(INK));
                        ui.add_space(10.0);
                    }
                    if total > 1 && place > 0 {
                        ui.label(
                            egui::RichText::new(format!("{place} de {total}")).font(fonts::regular(13.0)).color(WEAK),
                        );
                        ui.add_space(6.0);
                    }
                    title(ui, &name);
                });
            });
            if ui.input(|input| input.key_pressed(Key::Escape)) {
                outcome = Outcome::Close;
            }
            // Command-C (Control-C elsewhere) copies the picture, there being no text here: the
            // system's shortcut comes as a copy, a key sent some other way as the key.
            copy |= ui.input(|input| {
                input.events.iter().any(|event| matches!(event, egui::Event::Copy))
                    || input.events.iter().any(|event| {
                        matches!(event, egui::Event::Key { key: Key::C, pressed: true, modifiers, .. } if modifiers.command)
                    })
            });
            // The arrows go from one to the next; with Shift, along a film.
            let (left, right, along) = ui.input(|input| {
                (input.key_pressed(Key::ArrowLeft), input.key_pressed(Key::ArrowRight), input.modifiers.shift)
            });
            if is_film && along {
                let (at, lasts) = film_times;
                if lasts > 0 && right {
                    seek_to = Some(at.saturating_add(STEP_MS).min(lasts));
                }
                if lasts > 0 && left {
                    seek_to = Some(at.saturating_sub(STEP_MS));
                }
            } else if right && has_newer {
                step = Some(true);
            } else if left && has_older {
                step = Some(false);
            }
            if is_film {
                film_click |= ui.input(|input| input.key_pressed(Key::Space));
            }
        });
    if faster {
        state.speed = state.speed.next();
        if let Some((_, film)) = state.film.as_mut() {
            film.set_speed(state.speed.times());
        }
    }
    if let Some(to) = seek_to
        && state.sent_to != Some(to)
    {
        state.sent_to = Some(to);
        if film_ended {
            // Its helper is gone: a new one, from there (a little short of the very end).
            state.resume_at = to.min(film_times.1.saturating_sub(500));
            state.film = None;
        } else if let Some((_, film)) = state.film.as_mut() {
            film.seek(to);
        }
        film_click = false;
    }
    if film_click {
        if film_ended {
            // Again, from the start: a new helper for the same file.
            state.film = None;
        } else if let Some((_, film)) = state.film.as_mut() {
            let paused = film.is_paused();
            film.set_paused(!paused);
        }
    }
    if copy
        && !once
        && let Some(pixels) = &pixels
    {
        ctx.copy_image(ColorImage::clone(pixels));
        state.told = "Imagem copiada";
        state.copied_at = Some(std::time::Instant::now());
        ctx.request_repaint();
    }
    match outcome {
        Outcome::Stay => {
            if let Some(newer) = step {
                model.step_viewer(newer);
            }
        }
        Outcome::Save => model.save_viewed(),
        Outcome::SaveAs => model.save_viewed_as(),
        // The answer shows on the message, in the conversation: here the menu marks it next time.
        Outcome::React(id, emoji) => {
            model.react(&id, emoji);
            state.forwardable = None;
            state.told = if emoji.is_some() { "Reação enviada" } else { "Reação retirada" };
            state.copied_at = Some(std::time::Instant::now());
            ctx.request_repaint();
        }
        Outcome::Edit => {
            model.edit_viewed();
            (state.place, state.shown, state.film) = (None, None, None);
        }
        // The rest is done by the window behind: the viewer gets out of its way.
        asked => {
            model.opened.viewer = None;
            model.opened.stepped = None;
            (state.place, state.shown, state.film) = (None, None, None);
            match asked {
                Outcome::Forward(message) => return Some(Asked::Forward(message)),
                Outcome::Emojis(id) => return Some(Asked::Emojis(id)),
                Outcome::Reply(id) => {
                    model.begin_reply(&id);
                    return Some(Asked::Reply);
                }
                Outcome::Goto(id) => model.show_message(&id),
                Outcome::Reached(id) => model.ask_reached(&id),
                Outcome::Revoke(id) => model.ask_revoke(vec![id]),
                Outcome::Remove(id) => model.ask_remove(vec![id]),
                _ => {}
            }
        }
    }
    None
}

/// What is said in place of a picture, in the middle of its room, in lines short enough to read.
fn paint_notice(ui: &Ui, room: Rect, text: &str) {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), fonts::regular(14.0), WEAK, room.width().min(460.0));
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let at = pos2(room.center().x, room.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, WEAK);
}

fn title(ui: &mut Ui, name: &str) {
    let width = ui.available_width();
    let galley = paint::ellipsis_galley(ui.painter(), name, fonts::medium(14.0), INK, width);
    let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
    ui.painter().galley(rect.min, galley, INK);
}
