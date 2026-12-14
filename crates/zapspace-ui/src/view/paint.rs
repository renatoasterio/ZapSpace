//! Small shapes drawn by hand: avatars, tiles, badges, delivery marks, the QR code.
//!
//! They are painted rather than typed with symbol characters, so they look the
//! same whatever fonts the machine has, and stay sharp at any size.

use eframe::egui::epaint::RectShape;
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    Align, Align2, Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Stroke, TextureId, Vec2, pos2, vec2,
};
use std::sync::Arc;

use zapspace_model::DeliveryStatus;

use crate::fonts;
use crate::theme::{AVATARS, Palette, mix};

/// The night sky of the neon look: the canvas with lights of the account's colour, of cyan
/// and of magenta that drift across it, slowly. `turn` is how far along the drift is (0 to 1).
pub fn aurora(painter: &Painter, rect: Rect, account: Color32, palette: &Palette, turn: f32) {
    const ACROSS: usize = 7;
    const DOWN: usize = 5;
    let angle = turn * std::f32::consts::TAU;
    let wave = |value: f32| 0.5 + 0.5 * value.sin();
    let mut mesh = eframe::egui::Mesh::default();
    for row in 0..=DOWN {
        for column in 0..=ACROSS {
            let (x, y) = (column as f32 / ACROSS as f32, row as f32 / DOWN as f32);
            let cyan = 0.15 * wave(x * 4.2 + y * 2.1 + angle);
            let magenta = 0.13 * wave(y * 5.0 - x * 1.6 - 2.0 * angle);
            let own = 0.16 * (1.0 - y) * wave(x * 2.3 - angle);
            let color = mix(mix(mix(palette.canvas, account, own), palette.accent, cyan), Palette::GLOW, magenta);
            mesh.colored_vertex(pos2(rect.left() + x * rect.width(), rect.top() + y * rect.height()), color);
        }
    }
    let wide = (ACROSS + 1) as u32;
    for row in 0..DOWN as u32 {
        for column in 0..ACROSS as u32 {
            let corner = row * wide + column;
            mesh.add_triangle(corner, corner + 1, corner + wide + 1);
            mesh.add_triangle(corner, corner + wide + 1, corner + wide);
        }
    }
    painter.add(eframe::egui::Shape::mesh(mesh));
}

/// A streak of light that runs along a horizontal edge, from left to right, and comes back.
pub fn streak(painter: &Painter, left: Pos2, width: f32, color: Color32, turn: f32) {
    let long = (width * 0.28).max(80.0);
    let middle = left.x - long + turn * (width + 2.0 * long);
    let clear = Color32::TRANSPARENT;
    let mut mesh = eframe::egui::Mesh::default();
    for (x, tint) in [(middle - long, clear), (middle, color), (middle + long, clear)] {
        let x = x.clamp(left.x, left.x + width);
        mesh.colored_vertex(pos2(x, left.y), tint);
        mesh.colored_vertex(pos2(x, left.y + 2.0), tint);
    }
    mesh.add_triangle(0, 2, 3);
    mesh.add_triangle(0, 3, 1);
    mesh.add_triangle(2, 4, 5);
    mesh.add_triangle(2, 5, 3);
    painter.add(eframe::egui::Shape::mesh(mesh));
}

/// The blue of a read mark.
pub const READ_BLUE: Color32 = Color32::from_rgb(0x53, 0xbd, 0xeb);
pub const FAILED_RED: Color32 = Color32::from_rgb(0xf1, 0x5c, 0x6d);

/// One line of text that ends in "…" instead of running past `max_width`.
pub fn ellipsis_galley(painter: &Painter, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    painter.layout_job(job)
}

/// One line of text that ends in "…" instead of running past `max_width`,
/// starting at `left_center` and centred on its height. Returns the width it took.
pub fn ellipsized(
    painter: &Painter,
    left_center: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> f32 {
    let galley = ellipsis_galley(painter, text, font, color, max_width);
    let size = galley.size();
    painter.galley(pos2(left_center.x, left_center.y - size.y / 2.0), galley, color);
    size.x
}

/// One line of text centred on `center`, ending in "…" instead of running past `max_width`.
pub fn centered_line(painter: &Painter, center: Pos2, text: &str, font: FontId, color: Color32, max_width: f32) {
    let galley = ellipsis_galley(painter, text, font, color, max_width);
    painter.galley(center - galley.size() / 2.0, galley, color);
}

/// Where the name of a file is cut so that its extension survives when the name is shortened: the
/// name up to the dot, and the dot with what follows. `None` when there is no extension worth
/// keeping: none at all, nothing before it, or something too long or too odd to be one.
pub fn split_extension(name: &str) -> Option<(&str, &str)> {
    let (stem, extension) = name.split_at(name.rfind('.')?);
    let letters = &extension[1..];
    let fine = (1..=5).contains(&letters.len()) && letters.bytes().all(|byte| byte.is_ascii_alphanumeric());
    (fine && !stem.trim().is_empty()).then_some((stem, extension))
}

/// The name of a file on one line no wider than `max_width`, to be painted one piece after the
/// other. A name that is too long loses the end of what comes before its extension, not the
/// extension, which says what the file is: "Proposta comercial de dez….pdf".
pub fn file_name_galleys(
    painter: &Painter,
    name: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> (Arc<Galley>, Option<Arc<Galley>>) {
    let whole = painter.layout_no_wrap(name.to_owned(), font.clone(), color);
    if whole.size().x <= max_width {
        return (whole, None);
    }
    let Some((stem, extension)) = split_extension(name) else {
        return (ellipsis_galley(painter, name, font, color, max_width), None);
    };
    let tail = painter.layout_no_wrap(extension.to_owned(), font.clone(), color);
    let head = ellipsis_galley(painter, stem, font, color, max_width - tail.size().x);
    (head, Some(tail))
}

/// Text centred on `center_x`, wrapped to `max_width`, with its top at `top`. Returns the height it took.
pub fn centered(
    painter: &Painter,
    center_x: f32,
    top: f32,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> f32 {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, max_width.max(1.0));
    job.halign = Align::Center;
    let galley = painter.layout_job(job);
    let height = galley.size().y;
    painter.galley(pos2(center_x, top), galley, color);
    height
}

/// The whole of a texture.
pub const WHOLE: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

/// Which part of a picture of `image` pixels fills a frame of the shape of `frame` with no bars and no
/// stretching: the middle of it, cut at the sides or at the top and bottom. In units of the picture.
pub fn cover_uv(image: Vec2, frame: Vec2) -> Rect {
    if image.x <= 0.0 || image.y <= 0.0 || frame.x <= 0.0 || frame.y <= 0.0 {
        return WHOLE;
    }
    let (image_ratio, frame_ratio) = (image.x / image.y, frame.x / frame.y);
    if image_ratio > frame_ratio {
        let margin = (1.0 - frame_ratio / image_ratio) / 2.0;
        Rect::from_min_max(pos2(margin, 0.0), pos2(1.0 - margin, 1.0))
    } else {
        let margin = (1.0 - image_ratio / frame_ratio) / 2.0;
        Rect::from_min_max(pos2(0.0, margin), pos2(1.0, 1.0 - margin))
    }
}

/// How big `image` is when it is made to fit inside `room`, keeping its shape, and never more than
/// `most` times its own size.
pub fn fit_inside(image: Vec2, room: Vec2, most: f32) -> Vec2 {
    if image.x <= 0.0 || image.y <= 0.0 {
        return Vec2::ZERO;
    }
    image * (room.x / image.x).min(room.y / image.y).min(most)
}

/// A texture (the `uv` part of it) in a rectangle with rounded corners. `tint` multiplies the colours:
/// white leaves them as they are.
pub fn picture(
    painter: &Painter,
    rect: Rect,
    radius: impl Into<CornerRadius>,
    texture: TextureId,
    uv: Rect,
    tint: Color32,
) {
    painter.add(RectShape::filled(rect, radius, tint).with_texture(texture, uv));
}

/// A whole texture as big as it fits in `room`, turned `turns` quarter turns clockwise.
pub fn turned(painter: &Painter, room: Rect, texture: TextureId, size: Vec2, turns: u8) {
    let turns = usize::from(turns & 3);
    let upright = if turns % 2 == 1 { vec2(size.y, size.x) } else { size };
    let fitted = fit_inside(upright, room.size(), f32::INFINITY);
    if fitted.x <= 0.0 || fitted.y <= 0.0 {
        return;
    }
    let rect = Rect::from_center_size(room.center(), fitted);
    // The corners of the screen, clockwise from the top left, and the corner of the
    // picture each one shows.
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let of_picture = [pos2(0.0, 0.0), pos2(1.0, 0.0), pos2(1.0, 1.0), pos2(0.0, 1.0)];
    let mut mesh = eframe::egui::Mesh::with_texture(texture);
    for (index, corner) in corners.into_iter().enumerate() {
        mesh.vertices.push(eframe::egui::epaint::Vertex {
            pos: corner,
            uv: of_picture[(index + 4 - turns) % 4],
            color: Color32::WHITE,
        });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3]);
    painter.add(eframe::egui::Shape::mesh(mesh));
}

/// A person's or a group's picture, cut to a circle.
pub fn face(painter: &Painter, center: Pos2, radius: f32, texture: TextureId) {
    let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    painter.add(RectShape::filled(rect, radius, Color32::WHITE).with_texture(texture, uv));
}

/// A coloured circle with the contact's initials.
pub fn avatar(painter: &Painter, center: Pos2, radius: f32, tint: usize, initials: &str) {
    painter.circle_filled(center, radius, AVATARS[tint % AVATARS.len()]);
    painter.text(center, Align2::CENTER_CENTER, initials, fonts::semibold(radius * 0.74), Color32::WHITE);
}

/// The face of a topic of a group: a hash sign in a circle of its colour.
pub fn topic(painter: &Painter, center: Pos2, radius: f32, tint: usize) {
    painter.circle_filled(center, radius, AVATARS[tint % AVATARS.len()]);
    super::icons::draw(painter, center, radius * 0.9, super::icons::Icon::Hash, Color32::WHITE);
}

/// An account's tile: a rounded square in its colour with the first letter of its name.
pub fn tile(painter: &Painter, rect: Rect, radius: f32, fill: Color32, letter: &str, ink: Color32) {
    painter.rect_filled(rect, radius, fill);
    painter.text(rect.center(), Align2::CENTER_CENTER, letter, fonts::semibold(rect.height() * 0.44), ink);
}

/// The tile of "all accounts": the colour of each account (four at most) as a cell of a mosaic.
/// Places that no account fills stay `empty`.
pub fn mosaic(painter: &Painter, rect: Rect, radius: f32, base: Color32, empty: Color32, colors: &[Color32]) {
    painter.rect_filled(rect, radius, base);
    let gap = rect.width() * 0.07;
    let margin = rect.width() * 0.2;
    let cell = (rect.width() - 2.0 * margin - gap) / 2.0;
    for index in 0..4 {
        let origin =
            rect.min + vec2(margin + (index % 2) as f32 * (cell + gap), margin + (index / 2) as f32 * (cell + gap));
        let fill = colors.get(index).copied().unwrap_or(empty);
        painter.rect_filled(Rect::from_min_size(origin, vec2(cell, cell)), cell * 0.34, fill);
    }
}

/// A small coloured dot with a ring in the colour of what is behind it, so it reads as cut out.
pub fn dot(painter: &Painter, center: Pos2, radius: f32, fill: Color32, ring: Color32) {
    painter.circle_filled(center, radius + 2.5, ring);
    painter.circle_filled(center, radius, fill);
}

/// A rounded counter, anchored by its right edge. Returns the rectangle it took.
pub fn pill(painter: &Painter, right_center: Pos2, text: &str, fill: Color32, text_color: Color32) -> Rect {
    let galley = painter.layout_no_wrap(text.to_owned(), fonts::semibold(11.0), text_color);
    let width = (galley.size().x + 12.0).max(20.0);
    let rect = Rect::from_min_size(pos2(right_center.x - width, right_center.y - 10.0), vec2(width, 20.0));
    painter.rect_filled(rect, 10.0, fill);
    painter.galley(rect.center() - galley.size() / 2.0, galley, text_color);
    rect
}

/// A check mark, `width` points wide, with its left end at `left` and centred on `center_y`.
fn check(painter: &Painter, left: f32, center_y: f32, stroke: Stroke) {
    let points = vec![pos2(left, center_y + 0.5), pos2(left + 3.2, center_y + 3.6), pos2(left + 9.0, center_y - 3.4)];
    painter.line(points, stroke);
}

/// The delivery mark of a message the user wrote, anchored by its right edge.
/// Returns how wide it is.
pub fn delivery_mark(painter: &Painter, right_center: Pos2, status: DeliveryStatus, weak: Color32) -> f32 {
    let stroke = |color| Stroke::new(1.5, color);
    match status {
        DeliveryStatus::Pending => {
            // A clock: the message is waiting for the network.
            let center = pos2(right_center.x - 6.0, right_center.y);
            painter.circle_stroke(center, 4.8, stroke(weak));
            painter
                .line(vec![pos2(center.x, center.y - 3.0), center, pos2(center.x + 2.4, center.y + 1.2)], stroke(weak));
            12.0
        }
        DeliveryStatus::Sent => {
            check(painter, right_center.x - 10.0, right_center.y, stroke(weak));
            10.0
        }
        DeliveryStatus::Delivered | DeliveryStatus::Read | DeliveryStatus::Played => {
            let color = if status == DeliveryStatus::Delivered { weak } else { READ_BLUE };
            check(painter, right_center.x - 15.0, right_center.y, stroke(color));
            check(painter, right_center.x - 10.0, right_center.y, stroke(color));
            15.0
        }
        DeliveryStatus::Failed => {
            let center = pos2(right_center.x - 6.0, right_center.y);
            painter.circle_filled(center, 6.0, FAILED_RED);
            painter.text(center, Align2::CENTER_CENTER, "!", fonts::bold(10.0), Color32::WHITE);
            12.0
        }
    }
}

/// Draws a QR code of `modules` (row by row, `true` for dark) inside `rect`,
/// with a white quiet zone around it. Runs of dark modules in a row are drawn as one rectangle.
pub fn qr(painter: &Painter, rect: Rect, modules: &[bool], width: usize) {
    painter.rect_filled(rect, 16.0, Color32::WHITE);
    if width == 0 {
        return;
    }
    const QUIET: f32 = 3.0;
    let cell = (rect.width().min(rect.height()) - 2.0 * 12.0) / (width as f32 + 2.0 * QUIET);
    let origin = rect.min + vec2(12.0, 12.0) + vec2(QUIET * cell, QUIET * cell);
    let dark = Color32::from_rgb(0x0b, 0x14, 0x1a);
    for (row, line) in modules.chunks(width).enumerate() {
        let mut column = 0;
        while column < line.len() {
            if !line[column] {
                column += 1;
                continue;
            }
            let start = column;
            while column < line.len() && line[column] {
                column += 1;
            }
            let top_left = origin + vec2(start as f32 * cell, row as f32 * cell);
            let size = vec2((column - start) as f32 * cell, cell);
            // A hair of overlap, so that no seam shows between neighbours at fractional sizes.
            painter.rect_filled(Rect::from_min_size(top_left, size + vec2(0.3, 0.3)), 0.0, dark);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_that_is_too_wide_is_cut_at_the_sides_and_one_too_tall_at_the_ends() {
        let uv = cover_uv(vec2(400.0, 100.0), vec2(100.0, 100.0));
        assert_eq!((uv.min.y, uv.max.y), (0.0, 1.0));
        assert!((uv.min.x - 0.375).abs() < 1e-5 && (uv.max.x - 0.625).abs() < 1e-5, "{uv:?}");
        let uv = cover_uv(vec2(100.0, 400.0), vec2(100.0, 100.0));
        assert_eq!((uv.min.x, uv.max.x), (0.0, 1.0));
        assert!((uv.min.y - 0.375).abs() < 1e-5 && (uv.max.y - 0.625).abs() < 1e-5, "{uv:?}");
        assert_eq!(cover_uv(vec2(300.0, 200.0), vec2(150.0, 100.0)), WHOLE, "the same shape: all of it");
        assert_eq!(cover_uv(vec2(0.0, 0.0), vec2(10.0, 10.0)), WHOLE, "nonsense does not divide by zero");
    }

    #[test]
    fn a_long_file_name_keeps_its_extension() {
        assert_eq!(split_extension("Proposta comercial.pdf"), Some(("Proposta comercial", ".pdf")));
        assert_eq!(split_extension("backup.2026.tar.gz"), Some(("backup.2026.tar", ".gz")));
        assert_eq!(split_extension("Orçamento versão 2.xlsx"), Some(("Orçamento versão 2", ".xlsx")));
        assert_eq!(split_extension("LEIAME"), None);
        assert_eq!(split_extension(".gitignore"), None, "nothing before the dot");
        assert_eq!(split_extension("ata."), None);
        assert_eq!(split_extension("Reunião de 2.12 com a diretoria"), None, "a dot in a sentence is not an extension");
        assert_eq!(split_extension("arquivo.extensaolonga"), None);
        assert_eq!(split_extension("nota.ção"), None, "extensions are plain letters and digits");
    }

    #[test]
    fn a_picture_is_fitted_inside_a_room_and_only_enlarged_so_far() {
        assert_eq!(fit_inside(vec2(960.0, 480.0), vec2(480.0, 300.0), 2.0), vec2(480.0, 240.0));
        assert_eq!(fit_inside(vec2(480.0, 960.0), vec2(480.0, 300.0), 2.0), vec2(150.0, 300.0));
        assert_eq!(
            fit_inside(vec2(100.0, 50.0), vec2(480.0, 300.0), 2.0),
            vec2(200.0, 100.0),
            "small pictures stay small"
        );
        assert_eq!(fit_inside(vec2(0.0, 50.0), vec2(480.0, 300.0), 2.0), Vec2::ZERO);
    }
}
