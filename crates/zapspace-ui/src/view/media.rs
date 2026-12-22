//! Attachments in the conversation: the picture of a photo or a video, and the cards of a
//! sound or a file.
//!
//! How a bubble looks is decided from what the message says about its attachment (the shape
//! of the picture, the length of the sound, the name of the file), so a row has its height
//! before a byte of the preview is read. The preview itself, the small picture the archive
//! keeps apart from the message, is read and opened only while its bubble is on screen, a
//! few per frame, and only the most recent few stay in memory as textures.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    Color32, ColorImage, Context, CornerRadius, Galley, Painter, Pos2, Rect, Stroke, TextureHandle, TextureId,
    TextureOptions, Vec2, pos2, vec2,
};
use zapspace_media::decode_preview;
use zapspace_media::sticker::Player;
use zapspace_model::{AccountId, DeliveryStatus, MediaInfo, Message, MessageId, MessageKind};
use zapspace_store::Archive;

use super::icons::{self, Icon};
use super::paint::{self, FAILED_RED};
use crate::fonts;
use crate::format;
use crate::open::{Busy, Speed};
use crate::theme::{Palette, mix, on_color};

/// How far a picture sits from the edge of its bubble.
pub const FRAME_PAD: f32 = 3.0;
/// The room between a picture and the caption under it.
pub const CAPTION_GAP: f32 = 5.0;
/// The room between a card and what is under it.
pub const CARD_GAP: f32 = 4.0;
/// The ink of what is written on top of a picture.
pub const STAMP_INK: Color32 = Color32::from_rgb(0xf2, 0xf2, 0xf2);

/// The room a photo or a video is drawn in, at most. It is filled, not just reached: a small
/// picture is enlarged to it, because the preview is all there is to show until the file can be opened.
/// A preview with its longer side under this many pixels is a blur in a bubble.
pub const COARSE_SIDE: f32 = 160.0;
const PICTURE_ROOM: Vec2 = vec2(300.0, 340.0);
const STICKER_ROOM: Vec2 = vec2(180.0, 180.0);
/// The shape of a picture whose sender did not say how big it is.
const UNKNOWN_SHAPE: Vec2 = vec2(4.0, 3.0);
/// The widest and the narrowest shapes drawn (width over height): beyond them the picture is cut
/// at its ends instead of being drawn as a sliver.
const WIDEST: f32 = 2.0;
const NARROWEST: f32 = 0.5;
const SOUND_SIZE: Vec2 = vec2(252.0, 46.0);
const FILE_SIZE: Vec2 = vec2(264.0, 58.0);
/// The distance between two bars of a sound's waveform, and the most bars drawn.
const BAR_STEP: f32 = 4.0;
const MAX_BARS: usize = 48;
const FAILED_PILL: Color32 = Color32::from_rgb(0xc4, 0x3d, 0x4f);

/// What an attachment is drawn as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Photo,
    Video,
    Sticker,
    Sound { voice: bool },
    File,
}

/// Where a message is on its way, as far as what is drawn on the attachment goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Done,
    /// What the user sent is being uploaded.
    Sending,
    /// It did not go out.
    Failed,
}

impl Phase {
    pub fn of(message: &Message) -> Self {
        match (message.from_me, message.status) {
            (true, DeliveryStatus::Pending) => Self::Sending,
            (true, DeliveryStatus::Failed) => Self::Failed,
            _ => Self::Done,
        }
    }
}

/// What a message's attachment looks like in the conversation: how big it is, and what is needed to draw it.
pub struct Plan<'a> {
    pub face: Face,
    pub phase: Phase,
    /// The block at its natural size. A picture is drawn at exactly this size; a card is stretched
    /// to the width of its bubble when the caption makes the bubble wider.
    pub size: Vec2,
    /// How much of it has gone up, while it is being sent and when that is known.
    pub percent: Option<u8>,
    info: &'a MediaInfo,
}

/// The block that takes the place of the text of `message`, or `None` for a message with no attachment
/// to draw (the caller then writes what kind of message it is). `max_width` is the widest the bubble
/// can be and `text_pad` how far text sits from its edge.
pub fn plan(message: &Message, max_width: f32, text_pad: f32) -> Option<Plan<'_>> {
    // What is to be seen a single time shows nothing of itself in the conversation.
    if message.once().is_some() {
        return None;
    }
    let info = message.media.as_ref()?;
    let face = match message.kind {
        MessageKind::Image => Face::Photo,
        MessageKind::Video => Face::Video,
        MessageKind::Sticker => Face::Sticker,
        MessageKind::Audio => Face::Sound { voice: false },
        MessageKind::Voice => Face::Sound { voice: true },
        MessageKind::Document => Face::File,
        _ => return None,
    };
    let picture_width = max_width - 2.0 * FRAME_PAD;
    let card_width = max_width - 2.0 * text_pad;
    let size = match face {
        Face::Photo | Face::Video => picture_size(info, PICTURE_ROOM, picture_width, true),
        Face::Sticker => picture_size(info, STICKER_ROOM, picture_width, false),
        Face::Sound { .. } => vec2(SOUND_SIZE.x.min(card_width), SOUND_SIZE.y),
        Face::File => vec2(FILE_SIZE.x.min(card_width), FILE_SIZE.y),
    };
    Some(Plan { face, phase: Phase::of(message), size, percent: None, info })
}

/// How big a picture is drawn: as big as `room` lets it be with the shape the sender declared.
fn picture_size(info: &MediaInfo, room: Vec2, width: f32, cut_extremes: bool) -> Vec2 {
    let shape =
        if info.width > 0 && info.height > 0 { vec2(info.width as f32, info.height as f32) } else { UNKNOWN_SHAPE };
    let mut ratio = shape.x / shape.y;
    if cut_extremes {
        ratio = ratio.clamp(NARROWEST, WIDEST);
    }
    let size = paint::fit_inside(vec2(ratio, 1.0), vec2(room.x.min(width), room.y), f32::INFINITY);
    vec2(size.x.round(), size.y.round())
}

/// The corners of a picture inside a bubble whose own corners have `bubble_radius`: a little rounder,
/// since it is inset. `tail` is whether the corner that points to the speaker is the picture's too.
pub fn radius(bubble_radius: u8, from_me: bool, tail: bool) -> CornerRadius {
    let mut round = CornerRadius::same(bubble_radius.saturating_sub(FRAME_PAD as u8));
    if tail {
        if from_me {
            round.ne = 2;
        } else {
            round.nw = 2;
        }
    }
    round
}

/// The room between two photos drawn together.
pub const TILE_GAP: f32 = 3.0;

/// How big the block of several photos drawn together is: a square of two by two.
pub fn album_size(max_width: f32) -> Vec2 {
    Vec2::splat(PICTURE_ROOM.x.min(max_width - 2.0 * FRAME_PAD).round())
}

/// Where the first four of several photos go in their block, and the corners of each: the
/// block's own on the outside, almost none between them.
pub fn album_tiles(block: Rect, round: CornerRadius) -> [(Rect, CornerRadius); 4] {
    let size = (block.size() - Vec2::splat(TILE_GAP)) / 2.0;
    let at = |column: f32, row: f32| {
        Rect::from_min_size(block.min + vec2(column * (size.x + TILE_GAP), row * (size.y + TILE_GAP)), size)
    };
    let inner = CornerRadius::same(2);
    [
        (at(0.0, 0.0), CornerRadius { nw: round.nw, ..inner }),
        (at(1.0, 0.0), CornerRadius { ne: round.ne, ..inner }),
        (at(0.0, 1.0), CornerRadius { sw: round.sw, ..inner }),
        (at(1.0, 1.0), CornerRadius { se: round.se, ..inner }),
    ]
}

/// The veil over the last photo shown of several, with how many more there are, that one included.
pub fn paint_more(painter: &Painter, tile: Rect, corners: CornerRadius, left: usize) {
    painter.rect_filled(tile, corners, Color32::from_black_alpha(140));
    painter.text(
        tile.center(),
        eframe::egui::Align2::CENTER_CENTER,
        format!("+{left}"),
        fonts::semibold(30.0),
        Color32::WHITE,
    );
}

impl Plan<'_> {
    /// A photo, a video or a sticker: what is drawn is a picture, which sets the width of its bubble.
    pub fn is_picture(&self) -> bool {
        matches!(self.face, Face::Photo | Face::Video | Face::Sticker)
    }

    /// What is written under the name of a file or the bars of a sound, besides how it is going.
    fn detail(&self, busy: Busy) -> String {
        let info = self.info;
        let base = match self.face {
            Face::File => format::file_detail(info.file_name.as_deref(), &info.mime, info.size),
            Face::Sound { .. } if info.duration_ms > 0 => format::duration_text(info.duration_ms),
            Face::Sound { voice } => {
                format::kind_label(if voice { MessageKind::Voice } else { MessageKind::Audio }).to_owned()
            }
            _ => String::new(),
        };
        let how = match self.phase {
            Phase::Done if busy == Busy::Loading => "Baixando…".to_owned(),
            Phase::Done => return base,
            Phase::Sending => self.sending_text(),
            Phase::Failed => "Não enviada".to_owned(),
        };
        if base.is_empty() { how } else { format!("{base} · {how}") }
    }

    /// "Enviando…", with how far it is when the upload has said so.
    fn sending_text(&self) -> String {
        match self.percent {
            Some(percent) => format!("Enviando… {percent}%"),
            None => "Enviando…".to_owned(),
        }
    }

    /// Paints a photo, a video or a sticker into `rect`, with its `preview` when it is ready.
    pub fn paint_picture(
        &self,
        painter: &Painter,
        palette: &Palette,
        rect: Rect,
        radius: CornerRadius,
        preview: Option<(TextureId, Vec2)>,
        busy: Busy,
    ) {
        match preview {
            Some((texture, size)) => {
                paint::picture(painter, rect, radius, texture, paint::cover_uv(size, rect.size()), Color32::WHITE);
            }
            None => {
                painter.rect_filled(rect, radius, mix(palette.raised, palette.text, 0.07));
                let glyph = if self.face == Face::Video { Icon::Play } else { Icon::Photo };
                icons::draw(painter, rect.center(), 40.0, glyph, palette.weak);
            }
        }
        match self.phase {
            Phase::Done if busy == Busy::Loading && self.face != Face::Sticker => {
                painter.rect_filled(rect, radius, Color32::from_black_alpha(72));
                status_pill(painter, rect.center(), "Abrindo…", None, Color32::from_black_alpha(150));
            }
            Phase::Done => {}
            Phase::Sending => {
                painter.rect_filled(rect, radius, Color32::from_black_alpha(96));
                status_pill(painter, rect.center(), &self.sending_text(), None, Color32::from_black_alpha(150));
            }
            Phase::Failed => {
                painter.rect_filled(rect, radius, Color32::from_black_alpha(120));
                status_pill(painter, rect.center(), "Não enviada", Some(Icon::Warning), FAILED_PILL);
            }
        }
        if self.face == Face::Video && self.info.animated {
            // A clip that plays in a loop: what everybody calls a GIF.
            chip(painter, pos2(rect.left() + 6.0, rect.bottom() - 6.0), None, "GIF");
        } else if self.face == Face::Video && self.info.duration_ms > 0 {
            let text = format::duration_text(self.info.duration_ms);
            chip(painter, pos2(rect.left() + 6.0, rect.bottom() - 6.0), Some(Icon::Play), &text);
        }
        if self.has_sound() {
            // A sticker that carries a sound says so, and how long it is; a click plays it.
            let (icon, text) = match busy {
                Busy::Playing(_) => (Icon::Stop, "Parar".to_owned()),
                Busy::Loading => (Icon::Wave, "Baixando…".to_owned()),
                Busy::Idle => (Icon::Wave, format::duration_text(self.info.duration_ms)),
            };
            chip(painter, pos2(rect.left() + 6.0, rect.bottom() - 6.0), Some(icon), &text);
        }
    }

    /// A sticker that plays a sound when clicked.
    pub fn has_sound(&self) -> bool {
        self.face == Face::Sticker && self.info.duration_ms > 0
    }

    /// A sound and nothing else: its time fits at the end of the line that says how long it is.
    pub fn is_sound(&self) -> bool {
        matches!(self.face, Face::Sound { .. })
    }

    /// Where in the sound a click at `at` on its card in `rect` falls, from 0 to 1 of the
    /// way through it: `None` outside its bars (on the disc, which plays and stops), and
    /// for what is not a sound that is all here.
    pub fn sound_place(&self, rect: Rect, at: Pos2) -> Option<f32> {
        if !self.is_sound() || self.phase != Phase::Done {
            return None;
        }
        let left = rect.left() + 54.0;
        let count = (((rect.right() - left).max(0.0) / BAR_STEP) as usize).min(MAX_BARS);
        let width = count as f32 * BAR_STEP;
        // The bars only, not the line under them that says how long it is.
        let inside = count > 0 && (left..=left + width).contains(&at.x) && at.y <= rect.top() + 28.0;
        inside.then(|| ((at.x - left) / width).clamp(0.0, 1.0))
    }

    /// Where the button of the speed is on the card of a sound in `rect`: on the line under
    /// its bars, after how long it is. It is there while the sound plays.
    pub fn speed_button(&self, rect: Rect) -> Option<Rect> {
        (self.is_sound() && self.phase == Phase::Done)
            .then(|| Rect::from_min_size(pos2(rect.left() + 54.0 + 40.0, rect.bottom() - 16.0), vec2(40.0, 17.0)))
    }

    /// Paints the button of the speed on the card of a sound that plays: how fast, and a
    /// click makes it faster.
    pub fn paint_speed(&self, painter: &Painter, palette: &Palette, rect: Rect, accent: Color32, speed: Speed) {
        let Some(button) = self.speed_button(rect) else {
            return;
        };
        let fast = speed != Speed::One;
        painter.rect_filled(button, 8.5, if fast { accent } else { palette.text.gamma_multiply(0.12) });
        painter.text(
            button.center(),
            eframe::egui::Align2::CENTER_CENTER,
            speed.label(),
            fonts::semibold(11.0),
            if fast { on_color(accent) } else { palette.text },
        );
    }

    /// Where the button that has a sound written down is on its card in `rect`: on the line
    /// under its bars, after the room of the button of the speed.
    pub fn scribe_button(&self, rect: Rect) -> Option<Rect> {
        (self.is_sound() && self.phase == Phase::Done)
            .then(|| Rect::from_min_size(pos2(rect.left() + 54.0 + 86.0, rect.bottom() - 16.0), vec2(28.0, 17.0)))
    }

    /// Paints the button that has a sound written down, at `button` (see [`Plan::scribe_button`]).
    pub fn paint_scribe(&self, painter: &Painter, palette: &Palette, button: Rect, hovered: bool) {
        painter.rect_filled(button, 8.5, palette.text.gamma_multiply(if hovered { 0.22 } else { 0.12 }));
        icons::draw(painter, button.center(), 11.0, Icon::Transcript, palette.text);
    }

    /// Paints the card of a sound or of a file into `rect`. `accent` is the colour of the account, and
    /// `reserve` the room to leave free at the right end of the card's last line (the time goes there).
    pub fn paint_card(
        &self,
        painter: &Painter,
        palette: &Palette,
        rect: Rect,
        accent: Color32,
        reserve: f32,
        busy: Busy,
    ) {
        let (ink, weak) = (palette.text, palette.weak);
        let detail_ink = if self.phase == Phase::Failed { FAILED_RED } else { weak };
        match self.face {
            Face::Sound { .. } => {
                let disc = pos2(rect.left() + 21.0, rect.center().y);
                painter.circle_filled(disc, 21.0, accent);
                // The disc is the button: it plays what is here, and stops what is playing.
                let glyph = match (self.phase, busy) {
                    (Phase::Done, Busy::Playing(_)) => Icon::Stop,
                    (Phase::Done, Busy::Idle) => Icon::Play,
                    _ => Icon::Wave,
                };
                icons::draw(painter, disc, 22.0, glyph, on_color(accent));
                let played = match busy {
                    Busy::Playing(progress) => progress,
                    _ => 0.0,
                };

                let left = rect.left() + 54.0;
                let count = (((rect.right() - left).max(0.0) / BAR_STEP) as usize).min(MAX_BARS);
                let waveform = self.info.waveform.as_deref();
                let bar_ink = if waveform.is_some_and(|levels| !levels.is_empty()) {
                    ink.gamma_multiply(0.8)
                } else {
                    weak.gamma_multiply(0.7)
                };
                let middle = rect.top() + 14.0;
                for (index, level) in bars(waveform, count).into_iter().enumerate() {
                    let x = left + 1.0 + index as f32 * BAR_STEP;
                    let half = 1.5 + level * 10.0;
                    let heard = played > 0.0 && (index as f32) < played * count as f32;
                    let colour = if heard { accent } else { bar_ink };
                    painter.line_segment([pos2(x, middle - half), pos2(x, middle + half)], Stroke::new(2.0, colour));
                }
                let galley = paint::ellipsis_galley(
                    painter,
                    &self.detail(busy),
                    fonts::regular(11.5),
                    detail_ink,
                    rect.right() - left - reserve,
                );
                painter.galley(pos2(left, rect.bottom() - galley.size().y), galley, detail_ink);
            }
            Face::File => {
                painter.rect_filled(rect, 10.0, ink.gamma_multiply(0.075));
                let tile = Rect::from_min_size(pos2(rect.left() + 9.0, rect.center().y - 20.0), vec2(40.0, 40.0));
                painter.rect_filled(tile, 9.0, accent);
                icons::draw(painter, tile.center(), 24.0, Icon::File, on_color(accent));

                let left = tile.right() + 11.0;
                let room = rect.right() - 10.0 - left;
                let name = self.info.file_name.as_deref().map(str::trim).filter(|name| !name.is_empty());
                let (title, extension) =
                    paint::file_name_galleys(painter, name.unwrap_or("Documento"), fonts::medium(13.5), ink, room);
                let title_at = pos2(left, rect.center().y - 2.0 - title.size().y);
                let title_width = title.size().x;
                painter.galley(title_at, title, ink);
                if let Some(extension) = extension {
                    painter.galley(pos2(title_at.x + title_width, title_at.y), extension, ink);
                }
                let detail =
                    paint::ellipsis_galley(painter, &self.detail(busy), fonts::regular(11.5), detail_ink, room);
                painter.galley(pos2(left, rect.center().y + 3.0), detail, detail_ink);
            }
            Face::Photo | Face::Video | Face::Sticker => {}
        }
    }
}

/// The bars of a waveform: `count` of them, each from 0 to 1, the loudest part of the stretch of the
/// recording it stands for. Flat when the sender sent no waveform.
fn bars(waveform: Option<&[u8]>, count: usize) -> Vec<f32> {
    let Some(levels) = waveform.filter(|levels| !levels.is_empty()) else {
        return vec![0.0; count];
    };
    (0..count)
        .map(|index| {
            let from = (index * levels.len() / count).min(levels.len() - 1);
            let to = ((index + 1) * levels.len() / count).clamp(from + 1, levels.len());
            let loudest = levels[from..to].iter().copied().max().unwrap_or(0);
            f32::from(loudest.min(100)) / 100.0
        })
        .collect()
}

/// A rounded label in the middle of a picture, with an icon if given.
fn status_pill(painter: &Painter, center: Pos2, text: &str, icon: Option<Icon>, fill: Color32) {
    let galley = painter.layout_no_wrap(text.to_owned(), fonts::medium(12.0), Color32::WHITE);
    let icon_room = if icon.is_some() { 20.0 } else { 0.0 };
    let pill = Rect::from_center_size(center, vec2(galley.size().x + 24.0 + icon_room, 28.0));
    painter.rect_filled(pill, 14.0, fill);
    let mut x = pill.left() + 12.0;
    if let Some(icon) = icon {
        icons::draw(painter, pos2(x + 7.0, pill.center().y), 15.0, icon, Color32::WHITE);
        x += icon_room;
    }
    painter.galley(pos2(x, pill.center().y - galley.size().y / 2.0), galley, Color32::WHITE);
}

/// A small dark label on a picture, anchored by its bottom left corner (a video's length).
fn chip(painter: &Painter, left_bottom: Pos2, icon: Option<Icon>, text: &str) {
    let galley = painter.layout_no_wrap(text.to_owned(), fonts::medium(11.0), STAMP_INK);
    let icon_room = if icon.is_some() { 13.0 } else { 0.0 };
    let size = vec2(galley.size().x + 14.0 + icon_room, 20.0);
    let pill = Rect::from_min_size(pos2(left_bottom.x, left_bottom.y - size.y), size);
    painter.rect_filled(pill, 10.0, Color32::from_black_alpha(120));
    let mut x = pill.left() + 7.0;
    if let Some(icon) = icon {
        icons::draw(painter, pos2(x + 4.0, pill.center().y), 11.0, icon, STAMP_INK);
        x += icon_room;
    }
    painter.galley(pos2(x, pill.center().y - galley.size().y / 2.0), galley, STAMP_INK);
}

/// The room the delivery mark takes at the end of the time on a picture.
const STAMP_MARK: f32 = 17.0;

/// The time of a message that is nothing but a picture (no caption to share a line with), in a dark
/// label in the corner of the picture; `mark` is the delivery mark when the user sent it.
pub fn stamp(painter: &Painter, picture: Rect, time: &Arc<Galley>, mark: Option<DeliveryStatus>) {
    let mark_room = if mark.is_some() { STAMP_MARK } else { 0.0 };
    let width = time.size().x + mark_room + 14.0;
    let pill =
        Rect::from_min_size(pos2(picture.right() - 6.0 - width, picture.bottom() - 6.0 - 20.0), vec2(width, 20.0));
    painter.rect_filled(pill, 10.0, Color32::from_black_alpha(120));
    painter.galley(pos2(pill.left() + 7.0, pill.center().y - time.size().y / 2.0), time.clone(), STAMP_INK);
    if let Some(status) = mark {
        paint::delivery_mark(painter, pos2(pill.right() - 7.0, pill.center().y + 0.5), status, STAMP_INK);
    }
}

// ---------------------------------------------------------------------------
// Previews
// ---------------------------------------------------------------------------

/// Most previews opened in one frame: a conversation full of photos appears at once, and the
/// rest follow on the next frames instead of stalling this one.
const OPENED_PER_FRAME: usize = 3;
/// Most previews that stay in memory as pictures. Each is 192 pixels on its side at most, so
/// all of them are under 10 MB. The sheet with all the photos of an album shows two dozen at a
/// time over a conversation with its own: fewer kept than on screen would be opened in circles.
const KEPT: usize = 64;

/// The previews of the pictures on screen, as textures.
#[derive(Default)]
pub struct Thumbs {
    slots: HashMap<(AccountId, i64), Slot>,
    tick: u64,
    budget: usize,
}

struct Slot {
    /// `None` when the message has no preview, or what came is not a picture that can be shown.
    texture: Option<TextureHandle>,
    last_used: u64,
}

impl Thumbs {
    /// Called at the start of a frame.
    pub fn begin_frame(&mut self) {
        self.budget = OPENED_PER_FRAME;
    }

    /// How many previews are held.
    #[cfg(test)]
    fn held(&self) -> usize {
        self.slots.len()
    }

    #[cfg(test)]
    fn holds(&self, account: AccountId, seq: i64) -> bool {
        self.slots.contains_key(&(account, seq))
    }

    /// Whether the message was looked up and has no preview that can be shown.
    pub fn lacks(&self, account: AccountId, seq: i64) -> bool {
        self.slots.get(&(account, seq)).is_some_and(|slot| slot.texture.is_none())
    }

    /// Forgets what is known of a message's preview: it has a new one.
    pub fn forget(&mut self, account: AccountId, seq: i64) {
        self.slots.remove(&(account, seq));
    }

    /// The preview of the message `seq` of `account`, if it is ready. A preview that is not held yet
    /// is fetched with `read` and opened, as long as this frame has room for another; when it has
    /// not, the answer is `None` and another frame is asked for.
    pub fn get(
        &mut self,
        ctx: &Context,
        account: AccountId,
        seq: i64,
        read: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<(TextureId, Vec2)> {
        self.tick += 1;
        let key = (account, seq);
        if let Some(slot) = self.slots.get_mut(&key) {
            slot.last_used = self.tick;
            return slot.texture.as_ref().map(shown);
        }
        if self.budget == 0 {
            ctx.request_repaint();
            return None;
        }
        self.budget -= 1;
        let texture = read().and_then(|bytes| open(ctx, seq, &bytes));
        let result = texture.as_ref().map(shown);
        self.slots.insert(key, Slot { texture, last_used: self.tick });
        if self.slots.len() > KEPT
            && let Some(oldest) = self.slots.iter().min_by_key(|(_, slot)| slot.last_used).map(|(key, _)| *key)
        {
            self.slots.remove(&oldest);
        }
        result
    }
}

fn shown(texture: &TextureHandle) -> (TextureId, Vec2) {
    (texture.id(), texture.resolution_vec2())
}

/// Opens a small picture a service sent (what a catalog shows of a product) as a texture
/// no bigger than `side` pixels; `None` when it is not a picture that can be shown.
pub fn small_texture(ctx: &Context, name: &str, bytes: &[u8], side: u32) -> Option<TextureHandle> {
    match zapspace_media::decode_small(bytes, side) {
        Ok(picture) => {
            let size = [picture.width() as usize, picture.height() as usize];
            let image = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
            Some(ctx.load_texture(name.to_owned(), image, TextureOptions::LINEAR))
        }
        Err(error) => {
            tracing::debug!(%error, "a small picture was not shown");
            None
        }
    }
}

/// Opens the bytes of a preview as a texture. They came from whoever wrote the message, so the
/// decoder refuses what is too big (see `decode_preview`).
fn open(ctx: &Context, seq: i64, bytes: &[u8]) -> Option<TextureHandle> {
    match decode_preview(bytes) {
        Ok(picture) => {
            let size = [picture.width() as usize, picture.height() as usize];
            let image = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
            Some(ctx.load_texture(format!("preview-{seq}"), image, TextureOptions::LINEAR))
        }
        Err(error) => {
            tracing::debug!(%error, "a preview was not shown");
            None
        }
    }
}

/// The most stickers that move at the same time. Any other on screen stays still.
const MOVING: usize = 4;
/// A sticker that was not due a frame for this long was not being played (the window was
/// away): it goes on from where it stopped instead of hurrying to catch up.
const STALLED: f64 = 0.25;

/// The animated stickers on screen. Each is played from its file a frame at a time, into one
/// texture; one that leaves the screen is let go of at the next frame.
#[derive(Default)]
pub struct Movers {
    slots: HashMap<(AccountId, i64), Mover>,
    frame: u64,
    /// A file was opened in this frame: the next one waits for the next frame.
    opened: bool,
}

struct Mover {
    /// `None` for a sticker that does not move, or whose file cannot be played.
    player: Option<Player>,
    texture: Option<TextureHandle>,
    /// When the frame after the one on show is due, in the clock of the window.
    due: f64,
    used: u64,
}

impl Movers {
    /// Called at the start of a frame: what was not drawn in the last one is let go.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        let frame = self.frame;
        self.slots.retain(|_, mover| mover.used + 1 >= frame);
        self.opened = false;
    }

    /// How many stickers are being played.
    fn playing(&self) -> usize {
        self.slots.values().filter(|mover| mover.player.is_some()).count()
    }

    /// The frame to show now of the sticker stored as `seq`, whose file is at `path`. `None`
    /// for one that does not move, and while there is no room to play another. With `run`
    /// off the frame on show stays.
    pub fn frame(
        &mut self,
        ctx: &Context,
        account: AccountId,
        seq: i64,
        path: &Path,
        run: bool,
    ) -> Option<(TextureId, Vec2)> {
        let key = (account, seq);
        let now = ctx.input(|input| input.time);
        if !self.slots.contains_key(&key) {
            if self.opened {
                ctx.request_repaint();
                return None;
            }
            if self.playing() >= MOVING {
                return None;
            }
            self.opened = true;
            let player = std::fs::read(path).ok().and_then(Player::open);
            self.slots.insert(key, Mover { player, texture: None, due: now, used: self.frame });
        }
        let mover = self.slots.get_mut(&key)?;
        mover.used = self.frame;
        let player = mover.player.as_mut()?;
        if mover.texture.is_none() || (run && now >= mover.due) {
            let Some((canvas, shown)) = player.advance() else {
                // A broken animation: its still picture is what there is to show.
                mover.player = None;
                mover.texture = None;
                return None;
            };
            let size = [canvas.width() as usize, canvas.height() as usize];
            let image = ColorImage::from_rgba_unmultiplied(size, canvas.as_raw());
            match &mut mover.texture {
                Some(texture) => texture.set(image, TextureOptions::LINEAR),
                None => mover.texture = Some(ctx.load_texture(format!("moving-{seq}"), image, TextureOptions::LINEAR)),
            }
            let from = if now - mover.due > STALLED { now } else { mover.due };
            mover.due = from + f64::from(shown) / 1000.0;
        }
        if run {
            ctx.request_repaint_after(Duration::from_secs_f64((mover.due - now).max(0.0)));
        }
        mover.texture.as_ref().map(shown)
    }
}

/// Where the previews of one conversation come from: the cache, and the archive of its account.
pub struct Previews<'a> {
    cache: &'a mut Thumbs,
    movers: &'a mut Movers,
    /// The files of the stickers that were brought, by message.
    files: &'a HashMap<(AccountId, MessageId), PathBuf>,
    archive: &'a Archive,
    account: AccountId,
}

impl<'a> Previews<'a> {
    pub fn new(
        cache: &'a mut Thumbs,
        movers: &'a mut Movers,
        files: &'a HashMap<(AccountId, MessageId), PathBuf>,
        archive: &'a Archive,
        account: AccountId,
    ) -> Self {
        Self { cache, movers, files, archive, account }
    }

    /// Whether the file of a sticker was brought already.
    pub fn has_file(&self, id: &MessageId) -> bool {
        // The key is built to look it up: stickers on screen are few.
        self.files.contains_key(&(self.account, id.clone()))
    }

    /// The frame to show now of a sticker that moves (see [`Movers::frame`]).
    pub fn moving(&mut self, ctx: &Context, seq: i64, id: &MessageId) -> Option<(TextureId, Vec2)> {
        let path = self.files.get(&(self.account, id.clone()))?;
        // A window nobody is looking at does not spend the processor on stickers.
        let run = ctx.input(|input| input.focused);
        self.movers.frame(ctx, self.account, seq, path, run)
    }

    /// Whether the message stored as `seq` was looked up and has no preview.
    pub fn lacks(&self, seq: i64) -> bool {
        self.cache.lacks(self.account, seq)
    }

    /// The picture of the page that goes with the words of the message stored as `seq`,
    /// which the message itself carries (see [`Thumbs::get`]). Words have no preview of
    /// their own, so the two never take each other's place.
    pub fn of_page(&mut self, ctx: &Context, seq: i64, picture: &[u8]) -> Option<(TextureId, Vec2)> {
        self.cache.get(ctx, self.account, seq, || Some(picture.to_vec()))
    }

    /// The preview of the message stored as `seq`, if it is ready (see [`Thumbs::get`]).
    pub fn of(&mut self, ctx: &Context, seq: i64) -> Option<(TextureId, Vec2)> {
        let archive = self.archive;
        self.cache.get(ctx, self.account, seq, || archive.thumbnail(seq).ok().flatten())
    }
}

#[cfg(test)]
mod tests {
    use zapspace_media::image::{DynamicImage, Rgb, RgbImage};
    use zapspace_model::{Jid, MessageId, Timestamp};

    use super::*;

    fn message(kind: MessageKind, media: Option<MediaInfo>) -> Message {
        Message {
            id: MessageId::new("M1"),
            chat: Jid::new("5511911110001@s.whatsapp.net"),
            sender: Jid::new("5511911110001@s.whatsapp.net"),
            sender_name: None,
            from_me: false,
            timestamp: Timestamp::from_secs(1),
            kind,
            text: None,
            status: DeliveryStatus::Sent,
            edited: false,
            forwarded: false,
            media,
            raw: None,
            quote: None,
            extra: None,
        }
    }

    fn info(width: u32, height: u32) -> MediaInfo {
        MediaInfo { mime: "image/jpeg".into(), width, height, ..MediaInfo::default() }
    }

    fn size_of(kind: MessageKind, media: MediaInfo, max_width: f32) -> Vec2 {
        plan(&message(kind, Some(media)), max_width, 12.0).expect("a block").size
    }

    #[test]
    fn a_photo_fills_the_room_with_the_shape_it_has() {
        let wide = size_of(MessageKind::Image, info(4000, 3000), 620.0);
        assert_eq!(wide, vec2(300.0, 225.0));
        let tall = size_of(MessageKind::Image, info(3000, 4000), 620.0);
        assert_eq!(tall, vec2(255.0, 340.0));
        let unknown = size_of(MessageKind::Image, info(0, 0), 620.0);
        assert_eq!(unknown, vec2(300.0, 225.0), "no shape declared: 4 by 3");
        let small = size_of(MessageKind::Image, info(60, 60), 620.0);
        assert_eq!(small, vec2(300.0, 300.0), "a preview is all there is, so it is drawn big");
    }

    #[test]
    fn extreme_shapes_are_cut_instead_of_drawn_as_slivers() {
        assert_eq!(size_of(MessageKind::Image, info(8000, 1000), 620.0), vec2(300.0, 150.0));
        assert_eq!(size_of(MessageKind::Video, info(1000, 8000), 620.0), vec2(170.0, 340.0));
        // A sticker is what it is.
        assert_eq!(size_of(MessageKind::Sticker, info(512, 512), 620.0), vec2(180.0, 180.0));
        assert_eq!(size_of(MessageKind::Sticker, info(512, 128), 620.0), vec2(180.0, 45.0));
    }

    #[test]
    fn nothing_is_drawn_wider_than_the_bubble_can_be() {
        // The narrowest bubble the conversation makes is 260 points wide.
        assert_eq!(size_of(MessageKind::Image, info(500, 500), 260.0), vec2(254.0, 254.0));
        assert_eq!(size_of(MessageKind::Voice, MediaInfo::default(), 260.0), vec2(236.0, 46.0));
        assert_eq!(size_of(MessageKind::Document, MediaInfo::default(), 260.0), vec2(236.0, 58.0));
        assert_eq!(size_of(MessageKind::Audio, MediaInfo::default(), 620.0), SOUND_SIZE);

        // A click in the bars of a sound is a place in it; one on its disc is not.
        let voice = message(MessageKind::Voice, Some(MediaInfo { duration_ms: 60_000, ..MediaInfo::default() }));
        let card = plan(&voice, 400.0, 12.0).unwrap();
        let rect = Rect::from_min_size(pos2(100.0, 50.0), card.size);
        assert_eq!(card.sound_place(rect, pos2(121.0, 70.0)), None);
        assert_eq!(card.sound_place(rect, pos2(154.0, 60.0)), Some(0.0));
        let width = (((rect.right() - 154.0) / BAR_STEP) as usize).min(MAX_BARS) as f32 * BAR_STEP;
        let middle = card.sound_place(rect, pos2(154.0 + width / 2.0, 60.0)).unwrap();
        assert!((middle - 0.5).abs() < 0.01, "{middle}");
        assert_eq!(card.sound_place(rect, pos2(160.0, 92.0)), None, "the line under the bars");
        // The button that has it written down is on that line too, after the one of the speed.
        let scribe = card.scribe_button(rect).unwrap();
        assert!(scribe.left() > card.speed_button(rect).unwrap().right());
        assert!(scribe.right() < rect.right() - 60.0, "the time has its room at the end of the line");
        assert_eq!(card.sound_place(rect, scribe.center()), None);
        // The button of the speed is on that line, clear of the bars and of the disc.
        let button = card.speed_button(rect).unwrap();
        assert!(rect.contains_rect(button.shrink(1.0)) && button.left() > 154.0 + 30.0);
        assert_eq!(card.sound_place(rect, button.center()), None);
        let file = message(MessageKind::Document, Some(MediaInfo::default()));
        assert_eq!(plan(&file, 400.0, 12.0).unwrap().sound_place(rect, pos2(160.0, 60.0)), None);
        assert_eq!(size_of(MessageKind::Document, MediaInfo::default(), 620.0), FILE_SIZE);
    }

    #[test]
    fn only_messages_with_an_attachment_to_draw_get_a_block() {
        assert!(plan(&message(MessageKind::Text, Some(info(10, 10))), 400.0, 12.0).is_none());
        assert!(plan(&message(MessageKind::Image, None), 400.0, 12.0).is_none(), "nothing is known about it");
        assert!(plan(&message(MessageKind::Location, Some(info(10, 10))), 400.0, 12.0).is_none());
        let (photo, voice) =
            (message(MessageKind::Image, Some(info(10, 10))), message(MessageKind::Voice, Some(info(0, 0))));
        assert!(plan(&photo, 400.0, 12.0).unwrap().is_picture());
        let voice = plan(&voice, 400.0, 12.0).unwrap();
        assert!(!voice.is_picture());
        assert_eq!(voice.face, Face::Sound { voice: true });
    }

    #[test]
    fn the_phase_follows_what_the_user_sent() {
        let mut sent = message(MessageKind::Image, Some(info(1, 1)));
        sent.from_me = true;
        sent.status = DeliveryStatus::Pending;
        assert_eq!(Phase::of(&sent), Phase::Sending);
        sent.status = DeliveryStatus::Failed;
        assert_eq!(Phase::of(&sent), Phase::Failed);
        sent.status = DeliveryStatus::Read;
        assert_eq!(Phase::of(&sent), Phase::Done);
        // What others sent is never "being sent", whatever the archive says.
        let mut received = message(MessageKind::Image, Some(info(1, 1)));
        received.status = DeliveryStatus::Pending;
        assert_eq!(Phase::of(&received), Phase::Done);
    }

    #[test]
    fn the_line_under_a_file_or_a_sound_says_how_it_is_going() {
        let document = MediaInfo {
            mime: "application/pdf".into(),
            file_name: Some("Contrato.pdf".into()),
            size: 2_400_000,
            ..MediaInfo::default()
        };
        let mut sent = message(MessageKind::Document, Some(document));
        sent.from_me = true;
        sent.status = DeliveryStatus::Sent;
        assert_eq!(plan(&sent, 400.0, 12.0).unwrap().detail(Busy::Idle), "PDF · 2,4 MB");
        sent.status = DeliveryStatus::Pending;
        assert_eq!(plan(&sent, 400.0, 12.0).unwrap().detail(Busy::Idle), "PDF · 2,4 MB · Enviando…");
        sent.status = DeliveryStatus::Failed;
        assert_eq!(plan(&sent, 400.0, 12.0).unwrap().detail(Busy::Idle), "PDF · 2,4 MB · Não enviada");

        let voice = message(MessageKind::Voice, Some(MediaInfo { duration_ms: 83_400, ..MediaInfo::default() }));
        assert_eq!(plan(&voice, 400.0, 12.0).unwrap().detail(Busy::Idle), "1:23");
        let audio = message(MessageKind::Audio, Some(MediaInfo::default()));
        assert_eq!(
            plan(&audio, 400.0, 12.0).unwrap().detail(Busy::Idle),
            "Áudio",
            "no length declared: say what it is"
        );
    }

    #[test]
    fn a_waveform_is_squeezed_or_stretched_to_the_bars_there_is_room_for() {
        assert_eq!(bars(None, 4), [0.0; 4], "no waveform: a flat line");
        assert_eq!(bars(Some(&[]), 3), [0.0; 3]);
        assert!(bars(Some(&[10, 20]), 0).is_empty());
        // 8 levels into 4 bars: the loudest of each pair.
        assert_eq!(bars(Some(&[10, 40, 20, 20, 0, 5, 100, 90]), 4), [0.4, 0.2, 0.05, 1.0]);
        // 2 levels into 4 bars: each level is held for two bars.
        assert_eq!(bars(Some(&[30, 80]), 4), [0.3, 0.3, 0.8, 0.8]);
        // A level past 100 does not poke out of the bar.
        assert_eq!(bars(Some(&[255]), 1), [1.0]);
    }

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([200, 30, 30])));
        zapspace_media::picture_thumbnail(&image).unwrap()
    }

    fn account() -> AccountId {
        AccountId::from_u128(7)
    }

    #[test]
    fn a_sticker_that_moves_is_played_while_it_is_drawn_and_let_go_after() {
        use zapspace_media::image::{DynamicImage, Rgba, RgbaImage};
        use zapspace_media::sticker;

        let frames: Vec<RgbaImage> =
            (0..3u8).map(|step| RgbaImage::from_pixel(512, 512, Rgba([step * 100, 90, 30, 255]))).collect();
        let folder = tempfile::tempdir().unwrap();
        let moving = folder.path().join("moving.webp");
        std::fs::write(&moving, sticker::animate(&frames, 50).unwrap()).unwrap();
        let still = folder.path().join("still.webp");
        let made = sticker::make(&DynamicImage::ImageRgba8(frames[0].clone())).unwrap();
        std::fs::write(&still, made.webp).unwrap();

        let ctx = Context::default();
        let mut movers = Movers::default();
        movers.begin_frame();
        let shown = movers.frame(&ctx, account(), 1, &moving, true);
        // One file is opened in a frame: the other waits for the next.
        assert!(movers.frame(&ctx, account(), 2, &still, true).is_none());
        assert_eq!(shown.map(|(_, size)| size), Some(vec2(512.0, 512.0)));
        assert_eq!(movers.playing(), 1);
        movers.begin_frame();
        // What does not move has no frame to show, and is not played.
        assert!(movers.frame(&ctx, account(), 2, &still, true).is_none());
        assert_eq!(movers.playing(), 1);
        // The one that moves was not drawn in the last frame: it is let go of.
        movers.begin_frame();
        assert_eq!(movers.playing(), 0);
    }

    #[test]
    fn a_preview_is_read_once_and_then_kept() {
        let ctx = Context::default();
        let mut thumbs = Thumbs::default();
        thumbs.begin_frame();
        let bytes = jpeg(256, 144); // a preview is made to fit 192 pixels
        let mut reads = 0;
        let first = thumbs.get(&ctx, account(), 1, || {
            reads += 1;
            Some(bytes.clone())
        });
        assert_eq!(first.expect("opened").1, vec2(192.0, 108.0));
        let again = thumbs.get(&ctx, account(), 1, || {
            reads += 1;
            None
        });
        assert_eq!(again.map(|(_, size)| size), Some(vec2(192.0, 108.0)));
        assert_eq!(reads, 1);
        assert_eq!(thumbs.held(), 1);
    }

    #[test]
    fn only_a_few_previews_are_opened_in_one_frame() {
        let ctx = Context::default();
        let mut thumbs = Thumbs::default();
        let bytes = jpeg(64, 64);
        let mut reads = 0;
        thumbs.begin_frame();
        let ready: Vec<bool> = (0..5)
            .map(|seq| {
                thumbs
                    .get(&ctx, account(), seq, || {
                        reads += 1;
                        Some(bytes.clone())
                    })
                    .is_some()
            })
            .collect();
        assert_eq!(ready, [true, true, true, false, false]);
        assert_eq!(reads, OPENED_PER_FRAME, "what had no room was not even read");
        assert_eq!(thumbs.held(), OPENED_PER_FRAME);

        thumbs.begin_frame();
        for seq in 3..5 {
            let opened = thumbs.get(&ctx, account(), seq, || {
                reads += 1;
                Some(bytes.clone())
            });
            assert!(opened.is_some(), "the next frame takes the rest");
        }
        assert_eq!(reads, 5);
    }

    #[test]
    fn the_previews_used_least_recently_are_let_go_first() {
        let ctx = Context::default();
        let mut thumbs = Thumbs::default();
        let bytes = jpeg(32, 32);
        for seq in 0..(KEPT as i64 + 8) {
            thumbs.begin_frame();
            // The first one is always on screen.
            thumbs.get(&ctx, account(), 0, || Some(bytes.clone()));
            thumbs.get(&ctx, account(), seq, || Some(bytes.clone()));
        }
        assert_eq!(thumbs.held(), KEPT);
        assert!(thumbs.holds(account(), 0), "in use, so kept");
        assert!(thumbs.holds(account(), KEPT as i64 + 7), "the newest is kept");
        assert!(!thumbs.holds(account(), 1), "the oldest that nobody looked at again is gone");
    }

    #[test]
    fn what_is_not_a_usable_picture_is_remembered_as_such() {
        let ctx = Context::default();
        let mut thumbs = Thumbs::default();
        let mut reads = 0;
        thumbs.begin_frame();
        for (seq, bytes) in [(1, Some(b"not a picture".to_vec())), (2, None), (3, Some(jpeg(64, 64)))] {
            let result = thumbs.get(&ctx, account(), seq, || {
                reads += 1;
                bytes.clone()
            });
            assert_eq!(result.is_some(), seq == 3, "{seq}");
        }
        // Too big to be a preview: refused without being opened.
        let big = {
            let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(900, 900, Rgb([1, 2, 3])));
            let mut out = std::io::Cursor::new(Vec::new());
            image.write_to(&mut out, zapspace_media::image::ImageFormat::Jpeg).unwrap();
            out.into_inner()
        };
        thumbs.begin_frame();
        assert!(thumbs.get(&ctx, account(), 4, || Some(big)).is_none());
        let before = reads;
        thumbs.begin_frame();
        for seq in 1..=4 {
            let result = thumbs.get(&ctx, account(), seq, || {
                reads += 1;
                None
            });
            assert_eq!(result.is_some(), seq == 3);
        }
        assert_eq!(reads, before, "asked once, answered for good");
    }
}
