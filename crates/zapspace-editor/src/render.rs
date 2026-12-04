//! Drawing the annotations onto the picture with `tiny-skia`.
//!
//! Everything is drawn on a copy of the source picture at `scale`: 1.0 for the
//! picture that is sent, less for the one shown while the user edits. The
//! annotations are in pixels of the source, so every point and width is
//! multiplied by the scale here, once, and from then on the code speaks in
//! pixels of the canvas.

use image::RgbaImage;
#[cfg(test)]
use image::imageops::{self, FilterType};
use tiny_skia::{
    FillRule, FilterQuality, LineCap, LineJoin, Paint, Path, PathBuilder, Pattern, Pixmap, SpreadMode, Stroke,
    Transform,
};

use crate::geometry::{Color, Point, Rect};
use crate::model::{Annotation, StrokeKind};
use crate::text::{self, Fonts};

/// How much of the colour a highlighter lays down.
const MARKER_OPACITY: f32 = 0.4;

/// The size of the picture drawn at `scale`: never empty.
pub(crate) fn scaled_size(size: (u32, u32), scale: f32) -> (u32, u32) {
    let scaled = |side: u32| if scale >= 1.0 { side } else { ((side as f32 * scale).round() as u32).max(1) };
    (scaled(size.0), scaled(size.1))
}

/// A copy of `source` shrunk to `scale`, to paint on.
#[cfg(test)]
pub(crate) fn shrink(source: &RgbaImage, scale: f32) -> RgbaImage {
    let (width, height) = scaled_size(source.dimensions(), scale);
    imageops::resize(source, width, height, FilterType::Triangle)
}

/// `base` with `annotations` drawn on it in order. `base` is the source picture
/// already at `scale` (so `scaled_size` of the source), and the annotations, in
/// pixels of the source, are brought to it by multiplying with `scale`.
pub(crate) fn paint(base: &RgbaImage, annotations: &[&Annotation], fonts: Option<&Fonts>, scale: f32) -> RgbaImage {
    let (width, height) = base.dimensions();
    let Some(mut pixmap) = Pixmap::new(width, height) else { return base.clone() };
    pixmap.data_mut().copy_from_slice(base.as_raw());

    let mut canvas = Canvas { pixmap, scale, fonts };
    for annotation in annotations {
        canvas.draw(annotation);
    }
    // The picture underneath is opaque, and drawing over an opaque picture keeps
    // it opaque, so the premultiplied bytes of the canvas are the plain ones.
    RgbaImage::from_raw(width, height, canvas.pixmap.take()).expect("the canvas has exactly width x height RGBA pixels")
}

struct Canvas<'a> {
    pixmap: Pixmap,
    scale: f32,
    fonts: Option<&'a Fonts>,
}

type Dot = (f32, f32);

impl Canvas<'_> {
    fn dev(&self, p: Point) -> Dot {
        (p.x * self.scale, p.y * self.scale)
    }

    fn draw(&mut self, annotation: &Annotation) {
        match annotation {
            Annotation::Stroke { points, width, color, kind } => {
                let color = match kind {
                    StrokeKind::Pen => *color,
                    StrokeKind::Marker => color.with_alpha((f32::from(color.a) * MARKER_OPACITY).round() as u8),
                };
                self.trail(points, *width, &solid(color));
            }
            Annotation::Line { from, to, width, color } => self.trail(&[*from, *to], *width, &solid(*color)),
            Annotation::Arrow { from, to, width, color } => self.arrow(*from, *to, *width, *color),
            Annotation::Rectangle { rect, width, color, filled } => {
                if let Some(rect) = self.rect(*rect) {
                    self.shape(&PathBuilder::from_rect(rect), *width, *color, *filled, LineJoin::Miter);
                }
            }
            Annotation::Ellipse { rect, width, color, filled } => {
                if let Some(path) = self.rect(*rect).and_then(PathBuilder::from_oval) {
                    self.shape(&path, *width, *color, *filled, LineJoin::Round);
                }
            }
            Annotation::Text { .. } => self.text(annotation),
            Annotation::Blur { points, width } => self.blur(points, *width),
        }
    }

    /// `rect` in canvas pixels, for `tiny-skia`.
    fn rect(&self, rect: Rect) -> Option<tiny_skia::Rect> {
        let s = self.scale;
        tiny_skia::Rect::from_xywh(rect.x * s, rect.y * s, rect.w * s, rect.h * s)
    }

    /// A line through `points`, smoothed, `width` source pixels thick and round at both ends.
    fn trail(&mut self, points: &[Point], width: f32, paint: &Paint) {
        let width = width * self.scale;
        let dots: Vec<Dot> = points.iter().map(|&p| self.dev(p)).collect();
        if !is_positive(width) {
            return;
        }
        if let Some(path) = smooth_path(&dots) {
            self.pixmap.stroke_path(&path, paint, &round_stroke(width), Transform::identity(), None);
        } else if let Some(&(x, y)) = dots.first() {
            // A single tap is a dot.
            if let Some(path) = PathBuilder::from_circle(x, y, width / 2.0) {
                self.pixmap.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    fn shape(&mut self, path: &Path, width: f32, color: Color, filled: bool, join: LineJoin) {
        let paint = solid(color);
        if filled {
            self.pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
        } else if width * self.scale > 0.0 {
            let stroke = Stroke { width: width * self.scale, line_join: join, ..Stroke::default() };
            self.pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
        }
    }

    /// A straight arrow, drawn as one solid shape so that a translucent colour is
    /// even all over and the head meets the shaft without a seam.
    fn arrow(&mut self, from: Point, to: Point, width: f32, color: Color) {
        let (from, to) = (self.dev(from), self.dev(to));
        let width = width * self.scale;
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = dx.hypot(dy);
        if !is_positive(length) || !is_positive(width) {
            return;
        }
        let (ux, uy) = (dx / length, dy / length);
        let (nx, ny) = (-uy, ux);
        // The head is 3.5 line widths long (14 source pixels at least), and never more
        // than most of the arrow, so that a short arrow is still a visible arrow.
        let head = (3.5 * width).max(14.0 * self.scale).min(length * 0.65);
        let shaft = width / 2.0;
        let wing = (head * 0.5).max(shaft * 1.6);
        let base = (to.0 - ux * head, to.1 - uy * head);

        let mut outline = PathBuilder::new();
        outline.move_to(from.0 + nx * shaft, from.1 + ny * shaft);
        outline.line_to(base.0 + nx * shaft, base.1 + ny * shaft);
        outline.line_to(base.0 + nx * wing, base.1 + ny * wing);
        outline.line_to(to.0, to.1);
        outline.line_to(base.0 - nx * wing, base.1 - ny * wing);
        outline.line_to(base.0 - nx * shaft, base.1 - ny * shaft);
        outline.line_to(from.0 - nx * shaft, from.1 - ny * shaft);
        outline.close();
        if let Some(path) = outline.finish() {
            self.pixmap.fill_path(&path, &solid(color), FillRule::Winding, Transform::identity(), None);
        }
    }

    fn text(&mut self, annotation: &Annotation) {
        let Annotation::Text { text, at, size, color, background, align, orientation } = annotation else { return };
        let Some(fonts) = self.fonts else { return };
        let size = size * self.scale;
        if !is_positive(size) || text.trim().is_empty() {
            return;
        }
        let laid = text::layout(fonts.font(), text, size, *align);
        // The text is built along its own axes, its top-left corner at the origin,
        // and put on the picture, turned as it has to be, by this transform.
        let (left, top) = self.dev(*at);
        let (right, down) = (orientation.apply((1.0, 0.0)), orientation.apply((0.0, 1.0)));
        let place = Transform::from_row(right.0, right.1, down.0, down.1, left, top);

        if let Some(background) = background {
            let (pad_x, pad_y) = (size * 0.3, size * 0.12);
            let (w, h) = (laid.width + 2.0 * pad_x, laid.height + 2.0 * pad_y);
            if let Some(path) = rounded_rect(-pad_x, -pad_y, w, h, size * 0.28) {
                self.pixmap.fill_path(&path, &solid(*background), FillRule::Winding, place, None);
            }
        }

        // All the letters in one path, so that a translucent colour is even too.
        let mut letters = PathBuilder::new();
        for (row, line) in laid.lines.iter().enumerate() {
            let baseline = laid.ascent + row as f32 * laid.line_height;
            for &(id, x) in &line.glyphs {
                text::push_glyph(&mut letters, fonts.font(), id, x, baseline, laid.factor);
            }
        }
        if let Some(path) = letters.finish() {
            self.pixmap.fill_path(&path, &solid(*color), FillRule::Winding, place, None);
        }
    }

    /// Replaces what is under the line with coarse squares of its average colour.
    ///
    /// The squares sit on a grid that starts at the corner of the picture, so a
    /// longer swipe does not move the squares of a shorter one, and they are
    /// averaged from the whole square, not just the part under the line.
    fn blur(&mut self, points: &[Point], width: f32) {
        let width_source = width;
        let width = width * self.scale;
        let dots: Vec<Dot> = points.iter().map(|&p| self.dev(p)).collect();
        if dots.is_empty() || !is_positive(width) {
            return;
        }
        let reach = width / 2.0 + 1.0;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &dots {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        let (canvas_w, canvas_h) = (self.pixmap.width(), self.pixmap.height());
        let clamp = |value: f32, max: u32| (value.max(0.0) as u32).min(max);
        let region = [
            clamp((x0 - reach).floor(), canvas_w),
            clamp((y0 - reach).floor(), canvas_h),
            clamp((x1 + reach).ceil(), canvas_w),
            clamp((y1 + reach).ceil(), canvas_h),
        ];
        if region[2] <= region[0] || region[3] <= region[1] {
            return;
        }
        let block = (((width_source / 3.0).max(4.0) * self.scale).round() as u32).clamp(2, 256);
        let Some(patch) = pixelate(&self.pixmap, region, block) else { return };

        let paint = Paint {
            shader: Pattern::new(
                patch.as_ref(),
                SpreadMode::Pad,
                FilterQuality::Nearest,
                1.0,
                Transform::from_translate(region[0] as f32, region[1] as f32),
            ),
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(path) = smooth_path(&dots) {
            self.pixmap.stroke_path(&path, &paint, &round_stroke(width), Transform::identity(), None);
        } else if let Some(path) = PathBuilder::from_circle(dots[0].0, dots[0].1, width / 2.0) {
            self.pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }
}

/// Whether `value` is a number above zero (not zero, not negative, not NaN).
fn is_positive(value: f32) -> bool {
    value > 0.0
}

fn solid(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint.anti_alias = true;
    paint
}

fn round_stroke(width: f32) -> Stroke {
    Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() }
}

/// A smooth line through `points`: straight to the first midpoint, then curves
/// that pass through the midpoints and are steered by the points between them
/// (so it never overshoots), then straight to the last point. `None` for fewer
/// than two points.
fn smooth_path(points: &[Dot]) -> Option<Path> {
    let (&first, rest) = points.split_first()?;
    let (&last, _) = rest.split_last()?;
    let middle = |a: Dot, b: Dot| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);

    let mut builder = PathBuilder::new();
    builder.move_to(first.0, first.1);
    if rest.len() == 1 {
        builder.line_to(last.0, last.1);
    } else {
        let start = middle(first, rest[0]);
        builder.line_to(start.0, start.1);
        for pair in rest.windows(2) {
            let end = middle(pair[0], pair[1]);
            builder.quad_to(pair[0].0, pair[0].1, end.0, end.1);
        }
        builder.line_to(last.0, last.1);
    }
    builder.finish()
}

/// A rectangle with rounded corners, from four cubic curves.
fn rounded_rect(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    // How far from the corner the controls of a cubic curve sit to make a quarter circle.
    let k = r * 0.552_284_8;
    let (right, bottom) = (x + w, y + h);
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(right - r, y);
    b.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    b.line_to(right, bottom - r);
    b.cubic_to(right, bottom - r + k, right - r + k, bottom, right - r, bottom);
    b.line_to(x + r, bottom);
    b.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    b.line_to(x, y + r);
    b.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    b.close();
    b.finish()
}

/// The part `region` (`[left, top, right, bottom]`, in canvas pixels) of `canvas`
/// with every `block`-sized square of the grid replaced by its average colour.
fn pixelate(canvas: &Pixmap, region: [u32; 4], block: u32) -> Option<Pixmap> {
    let [left, top, right, bottom] = region;
    let (width, height) = (canvas.width(), canvas.height());
    let mut patch = Pixmap::new(right - left, bottom - top)?;
    let patch_stride = (right - left) as usize * 4;
    let stride = width as usize * 4;
    let (source, out) = (canvas.data(), patch.data_mut());

    let mut square_top = top / block * block;
    while square_top < bottom {
        let (y0, y1) = (square_top, (square_top + block).min(height));
        let mut square_left = left / block * block;
        while square_left < right {
            let (x0, x1) = (square_left, (square_left + block).min(width));
            let mut sum = [0u32; 4];
            for y in y0..y1 {
                let row = &source[y as usize * stride + x0 as usize * 4..y as usize * stride + x1 as usize * 4];
                for pixel in row.as_chunks::<4>().0 {
                    for (total, &channel) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(channel);
                    }
                }
            }
            let count = (y1 - y0) * (x1 - x0);
            let average = sum.map(|total| ((total + count / 2) / count) as u8);
            // Only the part of the square inside the region goes into the patch.
            for y in y0.max(top)..y1.min(bottom) {
                for x in x0.max(left)..x1.min(right) {
                    let at = (y - top) as usize * patch_stride + (x - left) as usize * 4;
                    out[at..at + 4].copy_from_slice(&average);
                }
            }
            square_left += block;
        }
        square_top += block;
    }
    Some(patch)
}

#[cfg(test)]
mod tests {
    use image::{Rgba, RgbaImage};

    use super::*;
    use crate::geometry::Orientation;
    use crate::model::Align;
    use crate::text::test_font;

    fn white(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba([255, 255, 255, 255]))
    }

    fn draw(image: &RgbaImage, annotation: Annotation, fonts: Option<&Fonts>, scale: f32) -> RgbaImage {
        let base = if scale < 1.0 { shrink(image, scale) } else { image.clone() };
        paint(&base, &[&annotation], fonts, scale)
    }

    fn at(image: &RgbaImage, x: u32, y: u32) -> [u8; 3] {
        let p = image.get_pixel(x, y);
        [p[0], p[1], p[2]]
    }

    const RED: Color = Color::rgb(255, 0, 0);

    fn changed(before: &RgbaImage, after: &RgbaImage) -> Vec<(u32, u32)> {
        after.enumerate_pixels().filter(|(x, y, p)| *p != before.get_pixel(*x, *y)).map(|(x, y, _)| (x, y)).collect()
    }

    #[test]
    fn nothing_to_draw_gives_the_picture_back_untouched() {
        let image = RgbaImage::from_fn(30, 20, |x, y| Rgba([x as u8 * 8, y as u8 * 12, 7, 255]));
        assert_eq!(paint(&image, &[], None, 1.0), image);
        let small = paint(&shrink(&image, 0.5), &[], None, 0.5);
        assert_eq!(small.dimensions(), (15, 10));
    }

    #[test]
    fn a_pen_stroke_colours_its_path_and_only_its_path() {
        let image = white(100, 60);
        let stroke = Annotation::stroke(
            &[Point::new(10.0, 30.0), Point::new(50.0, 30.0), Point::new(90.0, 30.0)],
            8.0,
            RED,
            StrokeKind::Pen,
        );
        let out = draw(&image, stroke, None, 1.0);
        assert_eq!(at(&out, 50, 30), [255, 0, 0]);
        assert_eq!(at(&out, 50, 28), [255, 0, 0], "it is 8 pixels thick");
        assert_eq!(at(&out, 50, 40), [255, 255, 255]);
        assert_eq!(at(&out, 3, 30), [255, 255, 255], "it starts where it was started, with a round end");
        assert_eq!(at(&out, 8, 30), [255, 0, 0], "the round end reaches half a width past the start");
        for (x, y) in changed(&image, &out) {
            assert!((24..=36).contains(&y) && (5..=95).contains(&x), "stray pixel at {x},{y}");
        }
    }

    #[test]
    fn a_tap_is_a_dot_and_a_curve_stays_between_its_points() {
        let image = white(80, 80);
        let dot = draw(&image, Annotation::stroke(&[Point::new(40.0, 40.0)], 20.0, RED, StrokeKind::Pen), None, 1.0);
        assert_eq!(at(&dot, 40, 40), [255, 0, 0]);
        assert_eq!(at(&dot, 40, 33), [255, 0, 0]);
        assert_eq!(at(&dot, 40, 25), [255, 255, 255]);
        assert_eq!(at(&dot, 31, 31), [255, 255, 255], "round, not square");

        let corner = [Point::new(10.0, 10.0), Point::new(70.0, 10.0), Point::new(70.0, 70.0)];
        let curve = draw(
            &image,
            Annotation::Stroke { points: corner.to_vec(), width: 4.0, color: RED, kind: StrokeKind::Pen },
            None,
            1.0,
        );
        assert_eq!(at(&curve, 40, 10), [255, 0, 0], "the straight part is straight");
        assert_eq!(at(&curve, 70, 40), [255, 0, 0]);
        assert_eq!(at(&curve, 10, 70), [255, 255, 255]);
        assert!(changed(&image, &curve).iter().all(|&(x, y)| x >= 6 && y >= 6), "no overshoot to the top or left");
    }

    #[test]
    fn a_marker_lets_the_picture_show_through_and_does_not_darken_where_it_crosses_itself() {
        let image = RgbaImage::from_pixel(100, 60, Rgba([0, 0, 200, 255]));
        // A loop that crosses itself.
        let points = [Point::new(10.0, 10.0), Point::new(90.0, 50.0), Point::new(90.0, 10.0), Point::new(10.0, 50.0)];
        let out =
            draw(&image, Annotation::stroke(&points, 12.0, Color::rgb(255, 255, 0), StrokeKind::Marker), None, 1.0);
        let [r, g, b] = at(&out, 50, 30);
        assert!(
            r > 80 && r < 130 && g > 80 && g < 130 && b > 100 && b < 200,
            "a blend of yellow and blue: {r},{g},{b}"
        );
        let [r2, g2, b2] = at(&out, 20, 14);
        assert!(
            (i32::from(r2) - i32::from(r)).abs() <= 2
                && (i32::from(g2) - i32::from(g)).abs() <= 2
                && (i32::from(b2) - i32::from(b)).abs() <= 2,
            "the crossing is as light as the rest: {r2},{g2},{b2}"
        );
    }

    #[test]
    fn an_arrow_has_its_head_at_the_end_and_a_wider_head_than_shaft() {
        let image = white(200, 100);
        let arrow =
            Annotation::Arrow { from: Point::new(20.0, 50.0), to: Point::new(180.0, 50.0), width: 6.0, color: RED };
        let out = draw(&image, arrow, None, 1.0);
        assert_eq!(at(&out, 100, 50), [255, 0, 0], "the shaft");
        assert_eq!(at(&out, 100, 56), [255, 255, 255], "the shaft is 6 wide");
        assert_eq!(at(&out, 174, 50), [255, 0, 0], "the tip, where it is still wide enough to fill a pixel");
        assert_ne!(at(&out, 179, 50), [255, 255, 255], "and the point itself is there");
        assert_eq!(at(&out, 183, 50), [255, 255, 255], "nothing past the tip");
        // 21 pixels (3.5 widths) behind the tip the head is much wider than the shaft.
        let tall = |x| (0..100).filter(|&y| at(&out, x, y) != [255, 255, 255]).count();
        assert!(tall(100) <= 8, "{}", tall(100));
        assert!(tall(165) >= 14, "{}", tall(165));
        // A short arrow is still an arrow, with the head taking most of it.
        let short = draw(
            &image,
            Annotation::Arrow { from: Point::new(100.0, 50.0), to: Point::new(112.0, 50.0), width: 4.0, color: RED },
            None,
            1.0,
        );
        assert_eq!(at(&short, 106, 50), [255, 0, 0], "the head, 6 pixels from the point");
        assert!(changed(&image, &short).len() > 20);
        // Pointing any other way works the same.
        let down = draw(
            &image,
            Annotation::Arrow { from: Point::new(100.0, 10.0), to: Point::new(100.0, 90.0), width: 6.0, color: RED },
            None,
            1.0,
        );
        assert_eq!(at(&down, 100, 84), [255, 0, 0]);
        assert_eq!(at(&down, 100, 92), [255, 255, 255]);
    }

    #[test]
    fn a_translucent_arrow_is_even_where_the_head_meets_the_shaft() {
        let image = white(200, 100);
        let ghost = Color::rgba(0, 0, 255, 128);
        let out = draw(
            &image,
            Annotation::Arrow { from: Point::new(20.0, 50.0), to: Point::new(180.0, 50.0), width: 8.0, color: ghost },
            None,
            1.0,
        );
        let shaft = at(&out, 60, 50);
        for x in 100..170 {
            assert_eq!(at(&out, x, 50), shaft, "uneven at x = {x}");
        }
    }

    #[test]
    fn rectangles_and_ellipses_can_be_outlined_or_filled() {
        let image = white(120, 80);
        let rect = Rect::new(20.0, 20.0, 80.0, 40.0);
        let outline = draw(&image, Annotation::Rectangle { rect, width: 4.0, color: RED, filled: false }, None, 1.0);
        assert_eq!(at(&outline, 60, 20), [255, 0, 0], "top edge");
        assert_eq!(at(&outline, 20, 40), [255, 0, 0], "left edge");
        assert_eq!(at(&outline, 60, 40), [255, 255, 255], "hollow");
        assert_eq!(at(&outline, 19, 19), [255, 0, 0], "square corner");
        let solid = draw(&image, Annotation::Rectangle { rect, width: 4.0, color: RED, filled: true }, None, 1.0);
        assert_eq!(at(&solid, 60, 40), [255, 0, 0]);
        assert_eq!(at(&solid, 18, 40), [255, 255, 255], "no border outside a filled one");

        let ring = draw(&image, Annotation::Ellipse { rect, width: 4.0, color: RED, filled: false }, None, 1.0);
        assert_eq!(at(&ring, 60, 20), [255, 0, 0]);
        assert_eq!(at(&ring, 60, 40), [255, 255, 255]);
        assert_eq!(at(&ring, 22, 22), [255, 255, 255], "the corners of its box are empty");
        let disc = draw(&image, Annotation::Ellipse { rect, width: 4.0, color: RED, filled: true }, None, 1.0);
        assert_eq!(at(&disc, 60, 40), [255, 0, 0]);
        assert_eq!(at(&disc, 22, 22), [255, 255, 255]);
    }

    #[test]
    fn text_is_drawn_inside_its_box_and_not_without_a_font() {
        let Some(fonts) = test_font() else {
            eprintln!("no test font on this machine; skipping");
            return;
        };
        let image = white(300, 120);
        let note = |background| Annotation::Text {
            text: "Olá\nmundo".into(),
            at: Point::new(30.0, 20.0),
            size: 36.0,
            color: Color::BLACK,
            background,
            align: Align::Left,
            orientation: Orientation::default(),
        };

        let none = draw(&image, note(None), None, 1.0);
        assert_eq!(none, image, "no font, no text");

        let out = draw(&image, note(None), Some(&fonts), 1.0);
        let (w, h) = fonts.measure("Olá\nmundo", 36.0);
        let touched = changed(&image, &out);
        assert!(touched.len() > 300, "{}", touched.len());
        for (x, y) in touched {
            assert!(
                x as f32 >= 28.0 && x as f32 <= 30.0 + w + 2.0 && y as f32 >= 18.0 && y as f32 <= 20.0 + h + 2.0,
                "stray pixel at {x},{y} (box {w} x {h})"
            );
        }

        let boxed = draw(&image, note(Some(Color::rgb(255, 230, 0))), Some(&fonts), 1.0);
        // Inside the padding, left of the first letter: the box colour.
        assert_eq!(at(&boxed, 24, 40), [255, 230, 0]);
        assert_eq!(at(&boxed, 5, 5), [255, 255, 255]);
        // The letters are still black on top of it.
        assert!(boxed.pixels().any(|p| p[0] < 40 && p[1] < 40 && p[2] < 40));
    }

    #[test]
    fn text_grows_with_its_size_and_centres_its_lines() {
        let Some(fonts) = test_font() else { return };
        let image = white(400, 160);
        let at_size = |size: f32, align| {
            let note = Annotation::Text {
                text: "WWWWWWWW\nW".into(),
                at: Point::new(10.0, 10.0),
                size,
                color: Color::BLACK,
                background: None,
                align,
                orientation: Orientation::default(),
            };
            draw(&image, note, Some(&fonts), 1.0)
        };
        let ink = |out: &RgbaImage| changed(&image, out);
        let (small, big) = (ink(&at_size(20.0, Align::Left)), ink(&at_size(40.0, Align::Left)));
        assert!(big.len() > small.len() * 3, "{} vs {}", big.len(), small.len());
        let second_line = |out: &RgbaImage| {
            let rows: Vec<u32> = ink(out).iter().map(|&(_, y)| y).collect();
            let low = *rows.iter().max().unwrap();
            let xs: Vec<u32> = ink(out).iter().filter(|&&(_, y)| y + 8 >= low).map(|&(x, _)| x).collect();
            (*xs.iter().min().unwrap(), *xs.iter().max().unwrap())
        };
        let (left_min, _) = second_line(&at_size(30.0, Align::Left));
        let (centre_min, _) = second_line(&at_size(30.0, Align::Center));
        let (right_min, _) = second_line(&at_size(30.0, Align::Right));
        assert!(left_min < centre_min && centre_min < right_min, "{left_min} {centre_min} {right_min}");
    }

    fn checkers(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            if (x / 2 + y / 2) % 2 == 0 { Rgba([0, 0, 0, 255]) } else { Rgba([255, 255, 255, 255]) }
        })
    }

    #[test]
    fn blur_turns_what_is_under_the_line_into_flat_squares_and_leaves_the_rest() {
        let image = checkers(200, 100);
        let out = draw(&image, Annotation::blur(&[Point::new(40.0, 50.0), Point::new(160.0, 50.0)], 30.0), None, 1.0);
        // The fine checkers average to grey, in big flat squares.
        let [r, g, b] = at(&out, 100, 50);
        assert!((100..155).contains(&r) && r == g && g == b, "{r},{g},{b}");
        let squares: std::collections::HashSet<u32> = (60..140).map(|x| u32::from(at(&out, x, 50)[0])).collect();
        assert!(squares.len() <= 12, "a few flat colours, not noise: {}", squares.len());
        let run = (60..140).filter(|&x| at(&out, x, 50) == at(&out, x + 1, 50)).count();
        assert!(run > 60, "mostly flat along the line: {run}");
        // Away from the line nothing changed.
        for (x, y) in changed(&image, &out) {
            // The line is 30 thick and round at both ends: 25..175 by 35..65.
            assert!((24..=176).contains(&x) && (34..=66).contains(&y), "stray pixel at {x},{y}");
        }
        assert_eq!(at(&out, 100, 10), at(&image, 100, 10));
        assert_eq!(at(&out, 100, 90), at(&image, 100, 90));
    }

    #[test]
    fn a_longer_blur_keeps_the_squares_of_a_shorter_one() {
        let image = RgbaImage::from_fn(200, 60, |x, y| {
            Rgba([(x * 255 / 200) as u8, (y * 255 / 60) as u8, ((x * y) % 256) as u8, 255])
        });
        let short = draw(&image, Annotation::blur(&[Point::new(40.0, 30.0), Point::new(100.0, 30.0)], 24.0), None, 1.0);
        let long = draw(&image, Annotation::blur(&[Point::new(40.0, 30.0), Point::new(150.0, 30.0)], 24.0), None, 1.0);
        for x in 46..92 {
            assert_eq!(at(&short, x, 30), at(&long, x, 30), "the square at x = {x} moved");
        }
    }

    #[test]
    fn blur_sees_what_was_drawn_before_it() {
        let image = white(120, 60);
        let drawn = Annotation::Rectangle {
            rect: Rect::new(20.0, 10.0, 80.0, 40.0),
            width: 2.0,
            color: Color::BLACK,
            filled: true,
        };
        let blur = Annotation::blur(&[Point::new(10.0, 30.0), Point::new(110.0, 30.0)], 30.0);
        let out = paint(&image, &[&drawn, &blur], None, 1.0);
        let [r, ..] = at(&out, 60, 30);
        assert!(r < 20, "the black box is still black under the blur: {r}");
        let [edge, ..] = at(&out, 22, 30);
        assert!(edge < 255, "and the edges are smeared");
    }

    #[test]
    fn drawing_outside_or_at_the_edge_of_the_picture_is_harmless() {
        let image = checkers(50, 40);
        let far = Annotation::blur(&[Point::new(500.0, 500.0), Point::new(600.0, 520.0)], 30.0);
        assert_eq!(draw(&image, far, None, 1.0), image);
        let edge = Annotation::blur(&[Point::new(-20.0, 20.0), Point::new(20.0, 20.0)], 40.0);
        let out = draw(&image, edge, None, 1.0);
        assert_eq!(out.dimensions(), (50, 40));
        assert_ne!(out, image);
        let big = Annotation::Rectangle {
            rect: Rect::new(-100.0, -100.0, 1000.0, 1000.0),
            width: 3.0,
            color: RED,
            filled: true,
        };
        let all = draw(&image, big, None, 1.0);
        assert!(all.pixels().all(|p| p[0] == 255 && p[1] == 0));
        let edge_line =
            Annotation::stroke(&[Point::new(-30.0, -30.0), Point::new(80.0, 70.0)], 5.0, RED, StrokeKind::Pen);
        assert_ne!(draw(&image, edge_line, None, 1.0), image);
    }

    #[test]
    fn nonsense_numbers_draw_nothing_and_do_not_panic() {
        let image = white(40, 40);
        let nan = f32::NAN;
        for annotation in [
            Annotation::Stroke {
                points: vec![Point::new(nan, 1.0), Point::new(5.0, nan)],
                width: 3.0,
                color: RED,
                kind: StrokeKind::Pen,
            },
            Annotation::Stroke {
                points: vec![Point::new(1.0, 1.0), Point::new(30.0, 30.0)],
                width: 0.0,
                color: RED,
                kind: StrokeKind::Pen,
            },
            Annotation::Stroke {
                points: vec![Point::new(1.0, 1.0), Point::new(30.0, 30.0)],
                width: -4.0,
                color: RED,
                kind: StrokeKind::Pen,
            },
            Annotation::Line { from: Point::new(f32::INFINITY, 0.0), to: Point::new(3.0, 3.0), width: 2.0, color: RED },
            Annotation::Arrow { from: Point::new(5.0, 5.0), to: Point::new(5.0, 5.0), width: 2.0, color: RED },
            Annotation::Rectangle { rect: Rect::new(nan, 0.0, 5.0, 5.0), width: 2.0, color: RED, filled: true },
            Annotation::Blur { points: vec![Point::new(nan, nan)], width: 10.0 },
            Annotation::Blur { points: vec![Point::new(5.0, 5.0)], width: nan },
        ] {
            let out = draw(&image, annotation, None, 1.0);
            assert_eq!(out.dimensions(), (40, 40));
        }
    }

    #[test]
    fn a_smaller_canvas_draws_the_same_picture_smaller() {
        let image = white(400, 200);
        let rect = Annotation::Rectangle {
            rect: Rect::new(100.0, 50.0, 200.0, 100.0),
            width: 10.0,
            color: RED,
            filled: false,
        };
        let full = draw(&image, rect.clone(), None, 1.0);
        let half = draw(&image, rect, None, 0.5);
        assert_eq!(half.dimensions(), (200, 100));
        assert_eq!(at(&full, 100, 100), [255, 0, 0]);
        assert_eq!(at(&half, 50, 50), [255, 0, 0], "the left edge of the box");
        assert_eq!(at(&half, 100, 50), [255, 255, 255], "hollow inside");
        assert_eq!(at(&half, 100, 25), [255, 0, 0], "the top edge, 5 pixels thick");
        assert_eq!(scaled_size((400, 200), 0.001), (1, 1));
        assert_eq!(scaled_size((400, 200), 2.0), (400, 200), "never larger");
    }
}
