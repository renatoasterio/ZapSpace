//! The page of a web address, as it is shown: a strip over the words while they are
//! written (in a conversation and in a status), and a card in the bubble of a message
//! that went or came with one.
//!
//! Nothing here asks anything of the network: what is drawn is what the message
//! carries, and a click on the card opens the address in the browser.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, ColorImage, Context, CornerRadius, Galley, Painter, Rect, Sense, Stroke, TextureHandle, TextureId,
    TextureOptions, Ui, Vec2, pos2, vec2,
};
use zapspace_media::decode_preview;
use zapspace_model::LinkPreview;

use super::icons::{self, Icon};
use super::paint;
use crate::fonts;
use crate::theme::Palette;

/// The side of the picture of a page in the strip.
const THUMB: f32 = 52.0;
/// How tall the strip is.
pub const STRIP_HEIGHT: f32 = THUMB + 16.0;

/// The picture of a page as a texture, when it has one that can be shown. The bytes may
/// have come from anywhere: the decoder refuses what is not a small picture.
pub fn texture(ctx: &Context, name: &str, preview: &LinkPreview) -> Option<TextureHandle> {
    let picture = decode_preview(preview.thumbnail.as_deref()?).ok()?;
    let size = [picture.width() as usize, picture.height() as usize];
    let image = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
    Some(ctx.load_texture(name, image, TextureOptions::LINEAR))
}

/// What the strip says of a page.
pub struct Words<'a> {
    pub title: &'a str,
    pub line: Option<&'a str>,
    /// The address, as it is written.
    pub address: &'a str,
}

impl<'a> Words<'a> {
    pub fn of(preview: &'a LinkPreview) -> Self {
        Self { title: &preview.title, line: preview.description.as_deref(), address: &preview.url }
    }
}

/// The page of the address over the words being written: its picture, its title, a line
/// about it, where it is, and a way to leave it out, which says `leave_out` when pointed
/// at. Returns whether the user asked for that.
pub fn strip(
    ui: &mut Ui,
    width: f32,
    words: &Words<'_>,
    texture: Option<&TextureHandle>,
    palette: &Palette,
    leave_out: &str,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width, STRIP_HEIGHT), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect(rect, 12.0, palette.raised, Stroke::new(1.0, palette.line), egui::StrokeKind::Inside);
    let mut left = rect.left() + 12.0;
    if let Some(texture) = texture {
        let thumb = Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 8.0), vec2(THUMB, THUMB));
        let uv = paint::cover_uv(texture.resolution_vec2(), thumb.size());
        paint::picture(&painter, thumb, 8.0, texture.id(), uv, Color32::WHITE);
        left = thumb.right() + 12.0;
    }
    let close = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(28.0, 28.0));
    let room = close.left() - 8.0 - left;
    let middle = rect.center().y;
    let described = words.line.filter(|text| !text.trim().is_empty());
    let (title_at, place_at) =
        if described.is_some() { (middle - 18.0, middle + 18.0) } else { (middle - 9.0, middle + 9.0) };
    paint::ellipsized(&painter, pos2(left, title_at), words.title, fonts::semibold(13.5), palette.text, room);
    if let Some(text) = described {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        paint::ellipsized(&painter, pos2(left, middle), &line, fonts::regular(12.0), palette.weak, room);
    }
    paint::ellipsized(&painter, pos2(left, place_at), &host(words.address), fonts::regular(12.0), palette.weak, room);

    let click = ui.interact(close, ui.scope_id().with("page-out"), Sense::click());
    if click.hovered() {
        painter.rect_filled(close, 9.0, palette.hover);
    }
    icons::draw(&painter, close.center(), 11.0, Icon::Close, if click.hovered() { palette.text } else { palette.weak });
    click.on_hover_text(leave_out).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Where an address is: what comes between its scheme and its first slash.
pub fn host(address: &str) -> String {
    let lower = address.to_ascii_lowercase();
    let rest = ["https://", "http://"].iter().find_map(|start| lower.strip_prefix(start)).unwrap_or(&lower);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host).to_owned()
}

// ---------------------------------------------------------------------------
// The card in a bubble
// ---------------------------------------------------------------------------

/// The room between the card and what comes under it in the bubble.
pub const GAP: f32 = 6.0;
/// How wide the card is, where the bubble has the room.
const WIDTH: f32 = 320.0;
const RADIUS: u8 = 8;
const PAD: f32 = 10.0;
/// The side of a picture that sits beside the words.
const SMALL: f32 = 60.0;
/// A picture goes across the top of the card when it is at least this wide and this
/// much wider than tall: anything else is an emblem, and sits beside the words.
const WIDE_PIXELS: u32 = 200;
const WIDE_SHAPE: f32 = 1.2;
/// The shortest and the tallest a picture across the top is drawn.
const BAND: (f32, f32) = (96.0, 170.0);
const PLACE_ICON: f32 = 12.0;

/// Where the picture of a page goes on its card.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Picture {
    None,
    /// Across the top, this tall.
    Band(f32),
    /// A square beside the words.
    Beside,
}

/// The card of a page, laid out.
pub struct Card {
    title: Arc<Galley>,
    line: Option<Arc<Galley>>,
    place: Arc<Galley>,
    picture: Picture,
    pub size: Vec2,
}

/// Words on at most `rows` lines of `room`, cut short with "…".
fn lines(painter: &Painter, text: &str, font: egui::FontId, color: Color32, room: f32, rows: usize) -> Arc<Galley> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut job = egui::text::LayoutJob::simple(text, font, color, room);
    job.wrap.max_rows = rows;
    painter.layout_job(job)
}

impl Card {
    /// Lays the card out for a bubble whose words have `room` across. How big it is
    /// depends on the page alone, never on whether its picture is here yet.
    pub fn build(painter: &Painter, link: &LinkPreview, room: f32, palette: &Palette) -> Self {
        let width = room.min(WIDTH);
        let picture = match link.picture_size() {
            Some((across, down)) if across >= WIDE_PIXELS && across as f32 >= down as f32 * WIDE_SHAPE => {
                Picture::Band((width * down as f32 / across as f32).clamp(BAND.0, BAND.1))
            }
            Some((across, down)) if across > 0 && down > 0 => Picture::Beside,
            _ => Picture::None,
        };
        let beside = if picture == Picture::Beside { SMALL + PAD } else { 0.0 };
        let inner = (width - 2.0 * PAD - beside).max(60.0);
        let title = lines(painter, &link.title, fonts::semibold(13.5), palette.text, inner, 2);
        let rows = if picture == Picture::Beside { 2 } else { 3 };
        let line = link
            .description
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(|text| lines(painter, text, fonts::regular(12.5), palette.weak, inner, rows));
        let place = paint::ellipsis_galley(
            painter,
            &host(&link.url),
            fonts::regular(12.0),
            palette.weak,
            inner - PLACE_ICON - 5.0,
        );
        let words = title.size().y
            + line.as_ref().map_or(0.0, |line| 3.0 + line.size().y)
            + 5.0
            + place.size().y.max(PLACE_ICON);
        let height = match picture {
            Picture::Band(band) => band + 2.0 * PAD + words,
            Picture::Beside => (2.0 * PAD + words).max(SMALL + 2.0 * PAD),
            Picture::None => 2.0 * PAD + words,
        };
        Self { title, line, place, picture, size: vec2(width, height) }
    }

    /// Draws the card in `rect` (as tall as it was laid out, as wide as the bubble gives).
    /// `texture` is the picture of the page, when it is here.
    pub fn paint(
        &self,
        painter: &Painter,
        rect: Rect,
        texture: Option<(TextureId, Vec2)>,
        hovered: bool,
        palette: &Palette,
    ) {
        painter.rect_filled(rect, RADIUS, palette.text.gamma_multiply(if hovered { 0.12 } else { 0.08 }));
        // Where a picture is on its way, its place is held in a shade of the card.
        let waiting = palette.text.gamma_multiply(0.07);
        let show = |frame: Rect, radius: CornerRadius| match texture {
            Some((id, size)) => {
                paint::picture(painter, frame, radius, id, paint::cover_uv(size, frame.size()), Color32::WHITE);
            }
            None => {
                painter.rect_filled(frame, radius, waiting);
            }
        };
        let mut at = pos2(rect.left() + PAD, rect.top() + PAD);
        match self.picture {
            Picture::Band(band) => {
                let frame = Rect::from_min_size(rect.min, vec2(rect.width(), band));
                show(frame, CornerRadius { nw: RADIUS, ne: RADIUS, sw: 0, se: 0 });
                at.y += band;
            }
            Picture::Beside => {
                let frame = Rect::from_min_size(at, vec2(SMALL, SMALL));
                show(frame, CornerRadius::same(RADIUS - 2));
                at.x += SMALL + PAD;
            }
            Picture::None => {}
        }
        let title = self.title.size().y;
        painter.galley(at, self.title.clone(), palette.text);
        at.y += title;
        if let Some(line) = &self.line {
            at.y += 3.0;
            painter.galley(at, line.clone(), palette.weak);
            at.y += line.size().y;
        }
        at.y += 5.0;
        let tall = self.place.size().y.max(PLACE_ICON);
        icons::draw(painter, pos2(at.x + PLACE_ICON / 2.0, at.y + tall / 2.0), PLACE_ICON, Icon::Link, palette.weak);
        let place_at = pos2(at.x + PLACE_ICON + 5.0, at.y + (tall - self.place.size().y) / 2.0);
        painter.galley(place_at, self.place.clone(), palette.weak);
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui;
    use zapspace_model::LinkPreview;

    use super::{BAND, Card, PAD, Picture, SMALL, WIDTH, host};
    use crate::theme::Palette;

    #[test]
    fn the_place_of_an_address_is_its_host() {
        assert_eq!(host("https://www.Exemplo.com.br/noticia?x=1"), "exemplo.com.br");
        assert_eq!(host("http://exemplo.org"), "exemplo.org");
        assert_eq!(host("www.exemplo.org/a"), "exemplo.org");
    }

    fn page(size: Option<(u32, u32)>) -> LinkPreview {
        LinkPreview {
            url: "https://exemplo.com.br/pao".into(),
            title: "Pão caseiro".into(),
            description: Some("Receita de pão, passo a passo, com fotos de cada etapa e dicas de fermentação.".into()),
            thumbnail: None,
            size,
        }
    }

    fn card(link: &LinkPreview, room: f32) -> Card {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let mut built = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            built = Some(Card::build(ui.painter(), link, room, &Palette::of(true)));
        });
        // Nothing is drawn here: the font atlas this frame asked for has nowhere to go.
        output.textures_delta.clear();
        built.unwrap()
    }

    #[test]
    fn a_wide_picture_goes_across_the_top_and_a_small_one_beside_the_words() {
        let wide = card(&page(Some((320, 168))), 500.0);
        assert_eq!(wide.picture, Picture::Band(168.0));
        assert_eq!(wide.size.x, WIDTH);
        assert!(wide.size.y > 168.0 + 2.0 * PAD);

        let emblem = card(&page(Some((96, 96))), 500.0);
        assert_eq!(emblem.picture, Picture::Beside);
        assert!(emblem.size.y >= SMALL + 2.0 * PAD && emblem.size.y < wide.size.y);

        let bare = card(&page(None), 500.0);
        assert_eq!(bare.picture, Picture::None);
        assert!(bare.size.y < wide.size.y - 168.0 + 1.0, "the words alone take no more than under a picture");

        // A banner is not drawn as a sliver, nor a tall picture as a tower.
        assert_eq!(card(&page(Some((320, 40))), 500.0).picture, Picture::Band(BAND.0));
        assert_eq!(card(&page(Some((300, 240))), 500.0).picture, Picture::Band(BAND.1));
    }

    #[test]
    fn the_card_is_no_wider_than_the_bubble_and_the_same_with_or_without_its_picture() {
        let narrow = card(&page(Some((320, 168))), 236.0);
        assert_eq!(narrow.size.x, 236.0);
        // The picture arriving later does not move the conversation: the pixels were known.
        let picture = {
            use zapspace_media::image::{ImageFormat, RgbImage};
            let mut bytes = std::io::Cursor::new(Vec::new());
            RgbImage::new(320, 168).write_to(&mut bytes, ImageFormat::Jpeg).unwrap();
            bytes.into_inner()
        };
        let before = card(&page(Some((320, 168))), 500.0);
        let after = card(&LinkPreview { thumbnail: Some(picture), ..page(Some((320, 168))) }, 500.0);
        assert_eq!(before.size, after.size);
    }
}
