//! What people posted as their status ("stories"), one post at a time.
//!
//! It covers the window until it is closed. A click on the right goes to the next post, on
//! the left to the one before, and past a person's last post come the posts of the next
//! person. A picture or words stay for ten seconds and give way to the next post; a film or
//! a sound starts on its own and stays for as long as it lasts. Holding the mouse down on
//! the post holds it there. Nobody is told that their status was seen.
//!
//! Under somebody else's post there is a box to answer it and a heart: both send a message
//! to the chat with that person, saying which status it is about. The post waits while
//! an answer is being written.

use eframe::egui::{
    self, Align2, Color32, ColorImage, Context, Key, Rect, Sense, TextureHandle, TextureOptions, pos2, vec2,
};
use zapspace_media::decode_preview;
use zapspace_model::{AccountId, MessageId, MessageKind};

use super::icons::{self, Icon};
use super::paint;
use crate::film::{Film, Trouble};
use crate::fonts;
use crate::format;
use crate::state::Model;
use crate::theme::{account_color, status_card};

const BACKDROP: Color32 = Color32::from_rgb(0x0a, 0x0f, 0x12);
const CARD: Color32 = Color32::from_rgb(0x14, 0x1b, 0x20);
const INK: Color32 = Color32::from_rgb(0xf1, 0xf4, 0xf5);
const WEAK: Color32 = Color32::from_rgb(0xa8, 0xb2, 0xb8);
/// How long a post that does not play (a picture, words) stays on show.
const STILL_FOR: f32 = 10.0;
/// How long a post that plays stays when its length is not known.
const UNKNOWN_FOR: f32 = 30.0;
/// The room the bars, the face and the name take at the top of the card.
const TOP: f32 = 66.0;
/// The room under the card for the box that answers the post.
const FOOT: f32 = 56.0;
/// What the heart sends.
const LIKE: &str = "💚";
/// For how long the box says that the answer went.
const SENT_SHOWN: f32 = 2.5;

/// The picture of the post on show, as the graphics card has it.
#[derive(Default)]
pub struct State {
    shown: Option<Shown>,
    /// The post the user asked to remove and has not yet said yes to.
    removing: Option<(AccountId, MessageId)>,
    /// What is being written in answer to the post on show.
    reply: String,
    /// The box had the keyboard at the last frame: the keys are its own.
    typing: bool,
    /// When an answer last went, to say so for a moment.
    sent: Option<std::time::Instant>,
}

struct Shown {
    key: (AccountId, MessageId),
    kind: MessageKind,
    texture: Option<TextureHandle>,
    /// Made from the file itself, not from the small picture that came with the message.
    sharp: bool,
    /// Its film or its sound was asked to play.
    asked: bool,
    /// Seconds it has been on show; for one that plays, since its file came.
    shown_for: f32,
    /// When that was last counted. The clock, not the frames: a window that is covered
    /// draws seldom, and ten seconds are ten seconds.
    counted: std::time::Instant,
    /// Its film, playing here.
    film: Option<Film>,
    /// Why its film could not be played, said over its small picture.
    trouble: Option<Trouble>,
}

enum Outcome {
    Stay,
    Close,
    Step(bool),
    Open,
    /// Take the post back.
    Remove,
}

pub fn show(ctx: &Context, model: &mut Model, state: &mut State) {
    let Some(watching) = model.watching else {
        if let Some(left) = state.shown.take() {
            model.leave_story_post(left.kind);
        }
        return;
    };
    let Some(story) = model.stories.get(watching.story) else {
        model.stop_watching();
        return;
    };
    let Some(post) = story.items.get(watching.item) else {
        model.stop_watching();
        return;
    };
    let (account, count) = (story.account, story.items.len());
    let message = post.message.clone();
    let seq = post.seq;
    let key = (account, message.id.clone());
    let (name, initials, tint, sender) = (story.name.clone(), story.initials.clone(), story.tint, story.sender.clone());
    model.see_story_post(account, &message);
    let Some(tab) = model.tabs.iter().find(|tab| tab.handle.id() == account) else {
        model.stop_watching();
        return;
    };
    let color = account_color(tab.profile.color);
    // One's own status says how far it is on its way out.
    let on_its_way = match (message.from_me, message.status) {
        (true, zapspace_model::DeliveryStatus::Pending) => "  ·  publicando…",
        (true, zapspace_model::DeliveryStatus::Failed) => "  ·  não foi publicado",
        _ => "",
    };
    let line = format!("{}  ·  via {}{on_its_way}", model.hour_of(message.timestamp), tab.profile.label);
    let face = model.faces.borrow_mut().get(ctx, &tab.handle, &sender);

    // The picture: the small one at once, the file itself when it arrives.
    if state.shown.as_ref().is_none_or(|shown| shown.key != key) {
        let small = message.kind.has_media().then(|| tab.handle.archive().thumbnail(seq).ok().flatten()).flatten();
        let texture = small.and_then(|bytes| decode_preview(&bytes).ok()).map(|picture| {
            let size = [picture.width() as usize, picture.height() as usize];
            let image = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
            ctx.load_texture("status-small", image, TextureOptions::LINEAR)
        });
        if let Some(left) = state.shown.take() {
            model.leave_story_post(left.kind);
        }
        // An answer is to one post.
        state.reply.clear();
        state.sent = None;
        state.shown = Some(Shown {
            key: key.clone(),
            kind: message.kind,
            texture,
            sharp: false,
            asked: false,
            shown_for: 0.0,
            counted: std::time::Instant::now(),
            film: None,
            trouble: None,
        });
        if message.kind == MessageKind::Image {
            model.want_story_picture(account, &message.id);
        }
    }
    if message.kind == MessageKind::Image
        && let Some(shown) = state.shown.as_mut().filter(|shown| !shown.sharp)
        && let Some(at) = model.story_pictures.iter().position(|(of, _)| *of == key)
    {
        let (_, image) = model.story_pictures.remove(at);
        shown.sharp = true;
        // The ten seconds are of the picture itself, not of its blur.
        shown.shown_for = 0.0;
        if let Some(image) = image {
            shown.texture = Some(ctx.load_texture("status", image, TextureOptions::LINEAR));
        }
    }
    // The film of the post came: it plays here, over its small picture.
    if model.opened.story_reel.as_ref().is_some_and(|(of, _)| of.account == key.0 && of.id == key.1)
        && let Some((_, path)) = model.opened.story_reel.take()
        && let Some(shown) = state.shown.as_mut()
    {
        let room = ctx.content_rect().size() * ctx.pixels_per_point();
        shown.film = Film::start(&path, [room.x as u32, room.y as u32], model.opened.quiet, 0, ctx);
        if shown.film.is_none() && cfg!(windows) {
            shown.trouble = Some(Trouble::at_start());
        }
    }
    // Where the system may lack a decoder, a film that cannot be played says why for as long
    // as a picture stays, instead of being passed over.
    if cfg!(windows)
        && let Some(shown) = state.shown.as_mut()
        && let Some(trouble) = shown.film.as_mut().and_then(Film::trouble)
    {
        (shown.film, shown.trouble, shown.shown_for) = (None, Some(trouble), 0.0);
    }
    let trouble = state.shown.as_ref().and_then(|shown| shown.trouble);
    let mut film_progress = None;
    let mut film_ended = false;
    let mut film_texture = None;
    if let Some(film) = state.shown.as_mut().and_then(|shown| shown.film.as_mut()) {
        film_texture = film.tick(ctx);
        film_progress = Some(film.progress());
        // One that shows nothing is not over yet: why is about to be known.
        film_ended = film.ended() && (film_texture.is_some() || !cfg!(windows));
    }
    let has_film = film_progress.is_some();
    let texture = film_texture.or_else(|| {
        state.shown.as_ref().and_then(|shown| shown.texture.as_ref()).map(|t| (t.id(), t.resolution_vec2()))
    });
    let text = message.text.clone().filter(|text| !text.trim().is_empty());
    let opens =
        matches!(message.kind, MessageKind::Video | MessageKind::Audio | MessageKind::Voice | MessageKind::Document);

    // What plays starts on its own, and its time counts from when its file is here.
    let plays = matches!(message.kind, MessageKind::Video | MessageKind::Audio | MessageKind::Voice);
    let mut autoplay = false;
    let mut waiting = false;
    if plays && let Some(shown) = state.shown.as_mut() {
        if !shown.asked {
            shown.asked = true;
            autoplay = true;
        }
        waiting = autoplay || model.story_file_pending(account, &message);
    }
    if autoplay {
        model.open_story_file(account, &message);
    }
    let length = if plays && trouble.is_none() {
        match message.media.as_ref().map_or(0, |info| info.duration_ms) {
            0 => UNKNOWN_FOR,
            // A moment more: the player takes one to start.
            millis => millis as f32 / 1000.0 + 1.0,
        }
    } else {
        STILL_FOR
    };
    let progress = film_progress
        .unwrap_or_else(|| state.shown.as_ref().map_or(0.0, |shown| (shown.shown_for / length).clamp(0.0, 1.0)));
    // The question is about one post: with another on show it is forgotten.
    if state.removing.as_ref().is_some_and(|of| *of != key) {
        state.removing = None;
    }
    let asking = state.removing.is_some();
    let mut ask = false;
    let mut answer = None;
    // While the question stands the post waits for its answer.
    let mut held = asking;
    let was_typing = state.typing;
    let mut typing = false;
    let mut answer_with: Option<String> = None;
    let answerable = !message.from_me;
    let (reply, just_sent) = (&mut state.reply, state.sent.is_some_and(|at| at.elapsed().as_secs_f32() < SENT_SHOWN));

    let mut outcome = Outcome::Stay;
    egui::Modal::new(egui::Id::unique("status-viewer"))
        .frame(egui::Frame::new().fill(BACKDROP))
        .backdrop_color(BACKDROP)
        .show(ctx, |ui| {
            let (full, _) = ui.allocate_exact_size(ui.ctx().content_rect().size(), Sense::hover());
            let painter = ui.painter().clone();
            painter.rect_filled(full, 0.0, BACKDROP);
            let foot = if answerable { FOOT } else { 0.0 };
            let height = (full.height() - 36.0 - foot).max(200.0);
            let width = (height * 9.0 / 16.0).clamp(260.0, (full.width() - 36.0).max(260.0));
            let card = Rect::from_center_size(full.center() - vec2(0.0, foot / 2.0), vec2(width, height));
            if ui.interact(full, ui.scope_id().with("beside"), Sense::click()).clicked() {
                outcome = Outcome::Close;
            }
            // A post that is only words sits on the colour of the account it came to.
            let wordy = texture.is_none() && !opens;
            painter.rect_filled(card, 14.0, if wordy { status_card(color) } else { CARD });

            // Left third: back. The rest: on.
            let back = Rect::from_min_max(card.min, pos2(card.left() + card.width() / 3.0, card.bottom()));
            let on = Rect::from_min_max(back.right_top(), card.max);
            let back_click = ui.interact(back, ui.scope_id().with("back"), Sense::click());
            held |= back_click.is_pointer_button_down_on();
            if back_click.clicked() && !asking {
                outcome = Outcome::Step(false);
            }
            let ahead = ui.interact(on, ui.scope_id().with("on"), Sense::click());
            held |= ahead.is_pointer_button_down_on();
            if ahead.clicked() && !asking {
                outcome = Outcome::Step(true);
            }

            let room = Rect::from_min_max(pos2(card.left(), card.top() + TOP), card.max).shrink(10.0);
            match texture {
                Some((id, size)) => {
                    let rect = Rect::from_center_size(room.center(), paint::fit_inside(size, room.size(), 4.0));
                    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    paint::picture(&painter, rect, 8.0, id, whole, Color32::WHITE);
                }
                None if opens || message.kind.has_media() => {
                    let label = format::kind_label(message.kind);
                    painter.text(
                        room.center() - vec2(0.0, 44.0),
                        Align2::CENTER_CENTER,
                        label,
                        fonts::medium(15.0),
                        WEAK,
                    );
                }
                None => {}
            }
            if let Some(trouble) = trouble.filter(|_| !asking) {
                let mut job = egui::text::LayoutJob::simple(
                    trouble.why().to_owned(),
                    fonts::regular(14.0),
                    INK,
                    room.width() - 56.0,
                );
                job.halign = egui::Align::Center;
                let galley = painter.layout_job(job);
                let said = Rect::from_center_size(room.center(), galley.size() + vec2(28.0, 24.0));
                painter.rect_filled(said, 12.0, Color32::from_black_alpha(190));
                painter.galley(pos2(said.center().x, said.top() + 12.0), galley, INK);
            }
            if opens && !has_film && !asking && trouble.is_none() {
                // What is not a picture opens the way an attachment of a conversation does.
                let button = Rect::from_center_size(room.center(), vec2(64.0, 64.0));
                let click = ui.interact(button, ui.scope_id().with("open"), Sense::click());
                painter.circle_filled(button.center(), 32.0, Color32::from_black_alpha(150));
                icons::draw(&painter, button.center(), 26.0, Icon::Play, INK);
                if click.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Abrir").clicked() {
                    outcome = Outcome::Open;
                }
            }
            if let Some(text) = &text {
                let big = wordy;
                let font = if big { fonts::medium(21.0) } else { fonts::regular(14.5) };
                let mut job = egui::text::LayoutJob::simple(text.clone(), font, INK, room.width() - 28.0);
                // Words alone stand in the middle, line by line, the way they were written.
                job.halign = if big { egui::Align::Center } else { egui::Align::LEFT };
                let galley = painter.layout_job(job);
                if big {
                    painter.galley(pos2(room.center().x, room.center().y - galley.size().y / 2.0), galley, INK);
                } else {
                    // A caption: on a band at the foot of the card, over the picture.
                    let band = Rect::from_min_max(pos2(card.left(), card.bottom() - galley.size().y - 26.0), card.max);
                    painter.rect_filled(
                        band,
                        egui::CornerRadius { nw: 0, ne: 0, sw: 14, se: 14 },
                        Color32::from_black_alpha(170),
                    );
                    painter.galley(pos2(band.center().x - galley.size().x / 2.0, band.top() + 12.0), galley, INK);
                }
            }

            // One bar a post: the ones seen are lit, and the one on show fills as its time goes.
            let gap = 4.0;
            let bar = (card.width() - 24.0 - gap * (count as f32 - 1.0)) / count as f32;
            for index in 0..count {
                let left = card.left() + 12.0 + index as f32 * (bar + gap);
                let rect = Rect::from_min_size(pos2(left, card.top() + 10.0), vec2(bar.max(2.0), 3.0));
                let lit = if index < watching.item { INK } else { Color32::from_white_alpha(70) };
                painter.rect_filled(rect, 1.5, lit);
                if index == watching.item {
                    let done = Rect::from_min_size(rect.min, vec2(rect.width() * progress, rect.height()));
                    painter.rect_filled(done, 1.5, INK);
                }
            }
            let center = pos2(card.left() + 30.0, card.top() + 40.0);
            painter.circle_stroke(center, 20.0, egui::Stroke::new(2.0, color));
            match face {
                Some(texture) => paint::face(&painter, center, 17.0, texture),
                None => paint::avatar(&painter, center, 17.0, tint, &initials),
            }
            let text_left = center.x + 28.0;
            let text_room = card.right() - if message.from_me { 84.0 } else { 48.0 } - text_left;
            paint::ellipsized(&painter, pos2(text_left, center.y - 8.0), &name, fonts::semibold(14.0), INK, text_room);
            paint::ellipsized(&painter, pos2(text_left, center.y + 9.0), &line, fonts::regular(12.0), WEAK, text_room);

            let close = Rect::from_center_size(pos2(card.right() - 26.0, center.y), vec2(32.0, 32.0));
            let click = ui.interact(close, ui.scope_id().with("close"), Sense::click());
            if click.hovered() {
                painter.rect_filled(close, 10.0, Color32::from_white_alpha(28));
            }
            icons::draw(&painter, close.center(), 14.0, Icon::Close, INK);
            if click.on_hover_text("Fechar (Esc)").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                outcome = Outcome::Close;
            }

            // One's own post can be taken back.
            if message.from_me {
                let bin = close.translate(vec2(-36.0, 0.0));
                let click = ui.interact(bin, ui.scope_id().with("remove"), Sense::click());
                if click.hovered() {
                    painter.rect_filled(bin, 10.0, Color32::from_white_alpha(28));
                }
                icons::draw(&painter, bin.center(), 16.0, Icon::Trash, INK);
                if click.on_hover_text("Remover este status").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                {
                    ask = true;
                }
            }
            if asking {
                let sent = !matches!(
                    message.status,
                    zapspace_model::DeliveryStatus::Pending | zapspace_model::DeliveryStatus::Failed
                );
                answer = removal_question(ui, &painter, card, sent);
            }

            // Somebody else's post can be answered: words, or a heart.
            if answerable {
                let row = Rect::from_min_size(pos2(card.left(), card.bottom() + 10.0), vec2(card.width(), 40.0));
                let heart = Rect::from_min_max(pos2(row.right() - 40.0, row.top()), row.max);
                let field = Rect::from_min_max(row.min, pos2(heart.left() - 8.0, row.bottom()));
                painter.rect_filled(field, 20.0, Color32::from_white_alpha(22));
                let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(field.shrink2(vec2(14.0, 9.0))));
                *inside.visuals_mut() = egui::Visuals::dark();
                let hint = if just_sent { "Resposta enviada".to_owned() } else { format!("Responder a {name}…") };
                let edit = inside.add(
                    egui::TextEdit::singleline(reply)
                        .hint_text(hint)
                        .frame(egui::Frame::NONE)
                        .font(fonts::regular(14.0))
                        .text_color(INK)
                        .desired_width(f32::INFINITY),
                );
                typing = edit.has_focus();
                if edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) && !reply.trim().is_empty() {
                    answer_with = Some(std::mem::take(reply));
                }
                let like = ui.interact(heart, ui.scope_id().with("like"), Sense::click());
                painter.circle_filled(
                    heart.center(),
                    20.0,
                    Color32::from_white_alpha(if like.hovered() { 44 } else { 22 }),
                );
                painter.text(heart.center(), Align2::CENTER_CENTER, LIKE, fonts::regular(18.0), INK);
                if like
                    .on_hover_text("Curtir: envia um coração em resposta")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    answer_with = Some(LIKE.to_owned());
                }
                // The post waits for whoever is writing about it.
                held |= typing || !reply.trim().is_empty();
            }

            ui.input(|input| {
                if asking {
                    if input.key_pressed(Key::Escape) {
                        answer = Some(false);
                    }
                } else if typing || was_typing {
                    // The keys belong to the box: Escape only leaves it.
                } else if input.key_pressed(Key::Escape) {
                    outcome = Outcome::Close;
                } else if input.key_pressed(Key::ArrowRight) || input.key_pressed(Key::Space) {
                    outcome = Outcome::Step(true);
                } else if input.key_pressed(Key::ArrowLeft) {
                    outcome = Outcome::Step(false);
                }
            });
        });
    // The time of the post goes by, unless it is held or its file has not come.
    if let Some(shown) = state.shown.as_mut() {
        let now = std::time::Instant::now();
        if let Some(film) = shown.film.as_mut() {
            // The film keeps its own time, and holding the post holds it.
            film.set_paused(held);
        } else if !held && !waiting {
            // A long gap is the computer asleep, not the post being looked at.
            shown.shown_for += now.duration_since(shown.counted).as_secs_f32().min(2.0);
        }
        shown.counted = now;
        let over = if has_film { film_ended } else { shown.shown_for >= length };
        if over && !asking && matches!(outcome, Outcome::Stay) {
            outcome = Outcome::Step(true);
        }
        // Often enough for the bar to move smoothly; nothing else is redrawn for it.
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
    state.typing = typing;
    if let Some(text) = answer_with
        && model.reply_to_story(account, &message, &text)
    {
        state.sent = Some(std::time::Instant::now());
    }
    if ask {
        state.removing = Some(key.clone());
    }
    match answer {
        Some(true) => {
            state.removing = None;
            outcome = Outcome::Remove;
        }
        Some(false) => {
            state.removing = None;
            if matches!(outcome, Outcome::Close) {
                outcome = Outcome::Stay;
            }
        }
        None => {}
    }
    match outcome {
        Outcome::Remove => model.remove_status(account, &message),
        Outcome::Stay => {}
        Outcome::Close => model.stop_watching(),
        Outcome::Step(forward) => model.step_story(forward),
        Outcome::Open => model.open_story_file(account, &message),
    }
    if model.watching.is_none()
        && let Some(left) = state.shown.take()
    {
        model.leave_story_post(left.kind);
    }
}

/// "Remover este status?", over the foot of the card. Returns the answer, once given.
fn removal_question(ui: &mut egui::Ui, painter: &egui::Painter, card: Rect, sent: bool) -> Option<bool> {
    let band = Rect::from_min_max(pos2(card.left(), card.bottom() - 132.0), card.max);
    painter.rect_filled(band, egui::CornerRadius { nw: 0, ne: 0, sw: 14, se: 14 }, Color32::from_black_alpha(225));
    // A click on the band is not a click on the post under it.
    ui.interact(band, ui.scope_id().with("question"), Sense::click());
    let room = band.width() - 32.0;
    let top = pos2(band.left() + 16.0, band.top() + 14.0);
    painter.text(top, Align2::LEFT_TOP, "Remover este status?", fonts::semibold(15.0), INK);
    let detail = if sent {
        "Ele some para quem recebeu. Quem já viu, viu."
    } else {
        "Ele ainda não foi publicado: é só descartado."
    };
    let galley = painter.layout(detail.to_owned(), fonts::regular(12.5), WEAK, room);
    painter.galley(top + vec2(0.0, 24.0), galley, WEAK);

    let mut answer = None;
    let yes = Rect::from_min_size(pos2(band.right() - 16.0 - 104.0, band.bottom() - 50.0), vec2(104.0, 34.0));
    let no = Rect::from_min_size(pos2(yes.left() - 10.0 - 96.0, yes.top()), vec2(96.0, 34.0));
    let danger = Color32::from_rgb(0xd9, 0x4b, 0x4b);
    for (rect, label, fill, value) in
        [(no, "Cancelar", Color32::from_white_alpha(30), false), (yes, "Remover", danger, true)]
    {
        let click = ui.interact(rect, ui.scope_id().with(("answer", value)), Sense::click());
        let fill = if click.hovered() { fill.gamma_multiply(1.25) } else { fill };
        painter.rect_filled(rect, 17.0, fill);
        painter.text(rect.center(), Align2::CENTER_CENTER, label, fonts::semibold(13.5), INK);
        if click.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            answer = Some(value);
        }
    }
    answer
}
