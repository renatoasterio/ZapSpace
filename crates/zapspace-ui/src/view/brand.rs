//! The marks of the services, WhatsApp and Telegram, in their own colours: where an account
//! of each kind sits beside the other (the rail, the list of every account, the window that
//! adds one), the mark says at a glance which service it is.
//!
//! The outlines are the services' own logos, given as SVG path data on a square of 24 units.
//! They are filled with tiny-skia (the same rasterizer the picture editor draws with), once
//! for each size on screen, and kept as a texture.

use std::collections::HashMap;

use eframe::egui::{self, Color32, Painter, Pos2, Rect, TextureHandle, TextureOptions, vec2};
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point, SpreadMode, Transform,
};
use zapspace_model::Channel;

/// The handset, the inside of the bubble and its outside: the WhatsApp logo.
const WHATSAPP: &str = "M17.472 14.382c-.297-.149-1.758-.867-2.03-.967-.273-.099-.471-.148-.67.15-.197.297-.767.966-.94 1.164-.173.199-.347.223-.644.075-.297-.15-1.255-.463-2.39-1.475-.883-.788-1.48-1.761-1.653-2.059-.173-.297-.018-.458.13-.606.134-.133.298-.347.446-.52.149-.174.198-.298.298-.497.099-.198.05-.371-.025-.52-.075-.149-.669-1.612-.916-2.207-.242-.579-.487-.5-.669-.51-.173-.008-.371-.01-.57-.01-.198 0-.52.074-.792.372-.272.297-1.04 1.016-1.04 2.479 0 1.462 1.065 2.875 1.213 3.074.149.198 2.096 3.2 5.077 4.487.709.306 1.262.489 1.694.625.712.227 1.36.195 1.871.118.571-.085 1.758-.719 2.006-1.413.248-.694.248-1.289.173-1.413-.074-.124-.272-.198-.57-.347m-5.421 7.403h-.004a9.87 9.87 0 01-5.031-1.378l-.361-.214-3.741.982.998-3.648-.235-.374a9.86 9.86 0 01-1.51-5.26c.001-5.45 4.436-9.884 9.888-9.884 2.64 0 5.122 1.03 6.988 2.898a9.825 9.825 0 012.893 6.994c-.003 5.45-4.437 9.884-9.885 9.884m8.413-18.297A11.815 11.815 0 0012.05 0C5.495 0 .16 5.335.157 11.892c0 2.096.547 4.142 1.588 5.945L.057 24l6.305-1.654a11.882 11.882 0 005.683 1.448h.005c6.554 0 11.89-5.335 11.893-11.893a11.821 11.821 0 00-3.48-8.413Z";

/// The disc and the paper plane: the Telegram logo.
const TELEGRAM: &str = "M11.944 0A12 12 0 0 0 0 12a12 12 0 0 0 12 12 12 12 0 0 0 12-12A12 12 0 0 0 12 0a12 12 0 0 0-.056 0zm4.962 7.224c.1-.002.321.023.465.14a.506.506 0 0 1 .171.325c.016.093.036.306.02.472-.18 1.898-.962 6.502-1.36 8.627-.168.9-.499 1.201-.82 1.23-.696.065-1.225-.46-1.9-.902-1.056-.693-1.653-1.124-2.678-1.8-1.185-.78-.417-1.21.258-1.91.177-.184 3.247-2.977 3.307-3.23.007-.032.014-.15-.056-.212s-.174-.041-.249-.024c-.106.024-1.793 1.14-5.061 3.345-.48.33-.913.49-1.302.48-.428-.008-1.252-.241-1.865-.44-.752-.245-1.349-.374-1.297-.789.027-.216.325-.437.893-.663 3.498-1.524 5.83-2.529 6.998-3.014 3.332-1.386 4.025-1.627 4.476-1.635z";

/// The green of WhatsApp.
const WHATSAPP_GREEN: [u8; 3] = [0x25, 0xd3, 0x66];
/// The blue of Telegram, lighter at the top and deeper at the bottom.
const TELEGRAM_TOP: [u8; 3] = [0x2a, 0xab, 0xee];
const TELEGRAM_BOTTOM: [u8; 3] = [0x22, 0x9e, 0xd9];

/// Draws the logo of `channel`, `size` points across, centred on `center`.
pub fn draw(painter: &Painter, center: Pos2, size: f32, channel: Channel) {
    let pixels = (size * painter.ctx().pixels_per_point()).round().max(4.0) as u32;
    let Some(texture) = texture(painter.ctx(), channel, pixels) else {
        return;
    };
    let rect = Rect::from_center_size(center, vec2(size, size));
    let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    painter.image(texture.id(), rect, uv, Color32::WHITE);
}

/// Draws the logo as a thing of its own in a layout, `size` points tall.
pub fn draw_at(ui: &mut egui::Ui, size: f32, channel: Channel) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    draw(ui.painter(), rect.center(), size, channel);
}

type Textures = HashMap<(Channel, u32), TextureHandle>;

/// The logo filled at `pixels` across, made the first time it is asked for at that size.
fn texture(ctx: &egui::Context, channel: Channel, pixels: u32) -> Option<TextureHandle> {
    let id = egui::Id::unique("zapspace-brand-marks");
    if let Some(found) =
        ctx.data(|data| data.get_temp::<Textures>(id).and_then(|all| all.get(&(channel, pixels)).cloned()))
    {
        return Some(found);
    }
    let image = render(channel, pixels)?;
    let handle = ctx.load_texture(format!("brand-{channel:?}-{pixels}"), image, TextureOptions::LINEAR);
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Textures>(id).insert((channel, pixels), handle.clone());
    });
    Some(handle)
}

/// The logo as egui takes it: tiny-skia keeps the colours premultiplied, as this does.
fn render(channel: Channel, pixels: u32) -> Option<egui::ColorImage> {
    let pixmap = fill(channel, pixels)?;
    let size = [pixmap.width() as usize, pixmap.height() as usize];
    Some(egui::ColorImage::from_rgba_premultiplied(size, pixmap.data()))
}

/// The logo filled on a transparent square of `pixels` across.
fn fill(channel: Channel, pixels: u32) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(pixels, pixels)?;
    let scale = pixels as f32 / 24.0;
    let transform = Transform::from_scale(scale, scale);
    let solid = |[r, g, b]: [u8; 3]| {
        let mut paint = Paint::default();
        paint.set_color_rgba8(r, g, b, 255);
        paint.anti_alias = true;
        paint
    };
    let white = solid([0xff, 0xff, 0xff]);
    match channel {
        Channel::WhatsApp => {
            let parts = parse(WHATSAPP);
            let [handset, inside, outside] = parts.as_slice() else {
                return None;
            };
            // A white bubble, green inside its rim, and the white handset over it.
            pixmap.fill_path(outside, &white, FillRule::Winding, transform, None);
            pixmap.fill_path(inside, &solid(WHATSAPP_GREEN), FillRule::Winding, transform, None);
            pixmap.fill_path(handset, &white, FillRule::Winding, transform, None);
        }
        Channel::Telegram => {
            let parts = parse(TELEGRAM);
            let [disc, plane] = parts.as_slice() else {
                return None;
            };
            let mut blue = solid(TELEGRAM_TOP);
            let stop = |at: f32, [r, g, b]: [u8; 3]| GradientStop::new(at, tiny_skia::Color::from_rgba8(r, g, b, 255));
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(12.0, 0.0),
                Point::from_xy(12.0, 24.0),
                vec![stop(0.0, TELEGRAM_TOP), stop(1.0, TELEGRAM_BOTTOM)],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                blue.shader = shader;
            }
            pixmap.fill_path(disc, &blue, FillRule::Winding, transform, None);
            pixmap.fill_path(plane, &white, FillRule::Winding, transform, None);
        }
    }
    Some(pixmap)
}

/// The pieces of SVG path data, one for each `M`/`m` that starts one: the commands of
/// lines, curves (cubic, smooth cubic, quadratic, smooth quadratic) and arcs, absolute
/// and relative, which is all the two logos use.
fn parse(data: &str) -> Vec<Path> {
    let mut reader = Reader { bytes: data.as_bytes(), at: 0 };
    let mut parts = Vec::new();
    let mut builder: Option<PathBuilder> = None;
    let (mut x, mut y) = (0.0_f32, 0.0_f32);
    let (mut start_x, mut start_y) = (0.0_f32, 0.0_f32);
    // The second control point of the last curve, for the smooth ones that mirror it.
    let mut last_cubic: Option<(f32, f32)> = None;
    let mut last_quad: Option<(f32, f32)> = None;
    let mut command = b'M';
    let finish = |builder: &mut Option<PathBuilder>, parts: &mut Vec<Path>| {
        if let Some(path) = builder.take().and_then(PathBuilder::finish) {
            parts.push(path);
        }
    };
    loop {
        reader.skip_separators();
        let Some(&next) = reader.bytes.get(reader.at) else { break };
        if next.is_ascii_alphabetic() {
            command = next;
            reader.at += 1;
            if command == b'Z' || command == b'z' {
                if let Some(b) = builder.as_mut() {
                    b.close();
                }
                (x, y) = (start_x, start_y);
                last_cubic = None;
                last_quad = None;
                continue;
            }
        }
        let relative = command.is_ascii_lowercase();
        let (ox, oy) = if relative { (x, y) } else { (0.0, 0.0) };
        let mut cubic = None;
        let mut quad = None;
        match command.to_ascii_uppercase() {
            b'M' => {
                let (Some(nx), Some(ny)) = (reader.number(), reader.number()) else { break };
                finish(&mut builder, &mut parts);
                (x, y) = (ox + nx, oy + ny);
                (start_x, start_y) = (x, y);
                let mut fresh = PathBuilder::new();
                fresh.move_to(x, y);
                builder = Some(fresh);
                // Pairs that follow a move are lines.
                command = if relative { b'l' } else { b'L' };
            }
            b'L' => {
                let (Some(nx), Some(ny)) = (reader.number(), reader.number()) else { break };
                (x, y) = (ox + nx, oy + ny);
                if let Some(b) = builder.as_mut() {
                    b.line_to(x, y);
                }
            }
            b'H' => {
                let Some(nx) = reader.number() else { break };
                x = ox + nx;
                if let Some(b) = builder.as_mut() {
                    b.line_to(x, y);
                }
            }
            b'V' => {
                let Some(ny) = reader.number() else { break };
                y = oy + ny;
                if let Some(b) = builder.as_mut() {
                    b.line_to(x, y);
                }
            }
            b'C' | b'S' => {
                let (x1, y1) = if command.eq_ignore_ascii_case(&b'C') {
                    let (Some(a), Some(b)) = (reader.number(), reader.number()) else { break };
                    (ox + a, oy + b)
                } else {
                    last_cubic.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy))
                };
                let (Some(a), Some(b), Some(c), Some(d)) =
                    (reader.number(), reader.number(), reader.number(), reader.number())
                else {
                    break;
                };
                let (x2, y2) = (ox + a, oy + b);
                (x, y) = (ox + c, oy + d);
                if let Some(p) = builder.as_mut() {
                    p.cubic_to(x1, y1, x2, y2, x, y);
                }
                cubic = Some((x2, y2));
            }
            b'Q' | b'T' => {
                let (x1, y1) = if command.eq_ignore_ascii_case(&b'Q') {
                    let (Some(a), Some(b)) = (reader.number(), reader.number()) else { break };
                    (ox + a, oy + b)
                } else {
                    last_quad.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy))
                };
                let (Some(a), Some(b)) = (reader.number(), reader.number()) else { break };
                (x, y) = (ox + a, oy + b);
                if let Some(p) = builder.as_mut() {
                    p.quad_to(x1, y1, x, y);
                }
                quad = Some((x1, y1));
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(turn)) = (reader.number(), reader.number(), reader.number()) else {
                    break;
                };
                let (Some(large), Some(sweep)) = (reader.flag(), reader.flag()) else { break };
                let (Some(a), Some(b)) = (reader.number(), reader.number()) else { break };
                let (to_x, to_y) = (ox + a, oy + b);
                if let Some(p) = builder.as_mut() {
                    arc(p, (x, y), rx, ry, turn, large, sweep, (to_x, to_y));
                }
                (x, y) = (to_x, to_y);
            }
            _ => break,
        }
        last_cubic = cubic;
        last_quad = quad;
    }
    finish(&mut builder, &mut parts);
    parts
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip_separators(&mut self) {
        while self.bytes.get(self.at).is_some_and(|b| b.is_ascii_whitespace() || *b == b',') {
            self.at += 1;
        }
    }

    /// A number, as SVG writes them: `-.5`, `1.2.3` (two numbers), `1e-3`.
    fn number(&mut self) -> Option<f32> {
        self.skip_separators();
        let start = self.at;
        let mut end = self.at;
        if matches!(self.bytes.get(end), Some(b'-' | b'+')) {
            end += 1;
        }
        let mut dot = false;
        while let Some(&b) = self.bytes.get(end) {
            if b.is_ascii_digit() {
                end += 1;
            } else if b == b'.' && !dot {
                dot = true;
                end += 1;
            } else {
                break;
            }
        }
        if matches!(self.bytes.get(end), Some(b'e' | b'E')) {
            let mut after = end + 1;
            if matches!(self.bytes.get(after), Some(b'-' | b'+')) {
                after += 1;
            }
            if self.bytes.get(after).is_some_and(u8::is_ascii_digit) {
                end = after;
                while self.bytes.get(end).is_some_and(u8::is_ascii_digit) {
                    end += 1;
                }
            }
        }
        let value = std::str::from_utf8(&self.bytes[start..end]).ok()?.parse().ok()?;
        self.at = end;
        Some(value)
    }

    /// A flag of an arc: one digit, which may touch the next number (`01-5.03`).
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let flag = match self.bytes.get(self.at)? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.at += 1;
        Some(flag)
    }
}

/// An elliptical arc as cubic curves of at most a quarter turn each (SVG 1.1, appendix F.6).
#[allow(clippy::too_many_arguments)]
fn arc(
    path: &mut PathBuilder,
    from: (f32, f32),
    rx: f32,
    ry: f32,
    turn: f32,
    large: bool,
    sweep: bool,
    to: (f32, f32),
) {
    let (x1, y1) = from;
    let (x2, y2) = to;
    if (x1 - x2).abs() < f32::EPSILON && (y1 - y2).abs() < f32::EPSILON {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 {
        path.line_to(x2, y2);
        return;
    }
    let (sin, cos) = turn.to_radians().sin_cos();
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cos * dx + sin * dy;
    let y1p = -sin * dx + cos * dy;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let numerator = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let denominator = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut factor = (numerator / denominator).max(0.0).sqrt();
    if large == sweep {
        factor = -factor;
    }
    let cxp = factor * rx * y1p / ry;
    let cyp = -factor * ry * x1p / rx;
    let cx = cos * cxp - sin * cyp + (x1 + x2) / 2.0;
    let cy = sin * cxp + cos * cyp + (y1 + y2) / 2.0;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let sign = if ux * vy - uy * vx < 0.0 { -1.0 } else { 1.0 };
        let dot = (ux * vx + uy * vy) / ((ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt());
        sign * dot.clamp(-1.0, 1.0).acos()
    };
    let start = angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut span = angle((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
    let tau = std::f32::consts::TAU;
    if !sweep && span > 0.0 {
        span -= tau;
    } else if sweep && span < 0.0 {
        span += tau;
    }
    let pieces = (span.abs() / (tau / 4.0)).ceil().max(1.0) as usize;
    let step = span / pieces as f32;
    let handle = 4.0 / 3.0 * (step / 4.0).tan();
    let point = |theta: f32| {
        let (s, c) = theta.sin_cos();
        (cx + rx * c * cos - ry * s * sin, cy + rx * c * sin + ry * s * cos)
    };
    let tangent = |theta: f32| {
        let (s, c) = theta.sin_cos();
        (-rx * s * cos - ry * c * sin, -rx * s * sin + ry * c * cos)
    };
    let mut theta = start;
    for index in 0..pieces {
        let next = theta + step;
        let (ax, ay) = point(theta);
        let (bx, by) = if index + 1 == pieces { (x2, y2) } else { point(next) };
        let (tax, tay) = tangent(theta);
        let (tbx, tby) = tangent(next);
        path.cubic_to(ax + handle * tax, ay + handle * tay, bx - handle * tbx, by - handle * tby, bx, by);
        theta = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logos_come_apart_into_their_pieces_and_fill_the_square() {
        assert_eq!(parse(WHATSAPP).len(), 3);
        assert_eq!(parse(TELEGRAM).len(), 2);
        for path in parse(WHATSAPP).iter().chain(parse(TELEGRAM).iter()) {
            let bounds = path.bounds();
            assert!(bounds.left() >= -0.01 && bounds.top() >= -0.01, "{bounds:?}");
            assert!(bounds.right() <= 24.01 && bounds.bottom() <= 24.01, "{bounds:?}");
        }
        // The outside of the bubble and the disc take the whole square.
        let outside = parse(WHATSAPP)[2].bounds();
        assert!(outside.width() > 23.0 && outside.height() > 23.0);
        let disc = parse(TELEGRAM)[0].bounds();
        assert!((disc.width() - 24.0).abs() < 0.1 && (disc.height() - 24.0).abs() < 0.1, "{disc:?}");
    }

    #[test]
    fn a_logo_is_drawn_in_its_colours() {
        for channel in [Channel::WhatsApp, Channel::Telegram] {
            let pixmap = fill(channel, 48).expect("drawn");
            let middle_left = pixmap.pixel(8, 24).expect("inside");
            let corner = pixmap.pixel(0, 0).expect("inside");
            assert_eq!(corner.alpha(), 0, "{channel:?}: the corner is empty");
            assert_eq!(middle_left.alpha(), 255, "{channel:?}: the inside is filled");
            // Inside, the service's own colour: green for one, blue for the other.
            match channel {
                Channel::WhatsApp => assert!(middle_left.green() > middle_left.blue()),
                Channel::Telegram => assert!(middle_left.blue() > middle_left.red()),
            }
        }
    }
}
