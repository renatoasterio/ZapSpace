//! What the user has done to a picture, and how to take it back.
//!
//! The picture itself is never changed. What the user does is a list of steps
//! (a stroke, an arrow, a turn, a crop...) and the result is drawn from the
//! original and that list, every time. That is what makes *undo* exact (it just
//! stops reading the list sooner), lets a turn or a crop carry the drawings
//! along, and keeps the original sharp however much is drawn on it.

use std::fmt;
use std::sync::{Mutex, PoisonError};

use image::imageops::{self, FilterType};
use image::{DynamicImage, RgbaImage};

use crate::geometry::{Color, Orientation, Point, Rect, View};
use crate::render;
use crate::text::Fonts;

/// How a freehand line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrokeKind {
    /// A solid line.
    Pen,
    /// A wide translucent line, like a highlighter: the picture shows through.
    Marker,
}

/// How the lines of a text are lined up with each other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// One thing drawn on the picture. Every position and size is in pixels of the
/// original picture (see `geometry` for why).
#[derive(Clone, PartialEq)]
pub enum Annotation {
    /// A freehand line.
    Stroke {
        points: Vec<Point>,
        width: f32,
        color: Color,
        kind: StrokeKind,
    },
    /// A straight line.
    Line {
        from: Point,
        to: Point,
        width: f32,
        color: Color,
    },
    /// A line with its head at `to`.
    Arrow {
        from: Point,
        to: Point,
        width: f32,
        color: Color,
    },
    Rectangle {
        rect: Rect,
        width: f32,
        color: Color,
        filled: bool,
    },
    Ellipse {
        rect: Rect,
        width: f32,
        color: Color,
        filled: bool,
    },
    /// Text whose top-left corner is `at`, laid out along `orientation` (see
    /// [`Editor::text_orientation`]). `size` is the height of the text in pixels;
    /// `background` puts a rounded box of that colour behind it.
    Text {
        text: String,
        at: Point,
        size: f32,
        color: Color,
        background: Option<Color>,
        align: Align,
        orientation: Orientation,
    },
    /// Hides what is under a freehand line behind coarse squares.
    Blur {
        points: Vec<Point>,
        width: f32,
    },
}

impl fmt::Debug for Annotation {
    // A text typed by the user does not belong in a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stroke { points, kind, .. } => {
                f.debug_struct("Stroke").field("points", &points.len()).field("kind", kind).finish()
            }
            Self::Line { .. } => f.write_str("Line"),
            Self::Arrow { .. } => f.write_str("Arrow"),
            Self::Rectangle { filled, .. } => f.debug_struct("Rectangle").field("filled", filled).finish(),
            Self::Ellipse { filled, .. } => f.debug_struct("Ellipse").field("filled", filled).finish(),
            Self::Text { text, size, .. } => {
                f.debug_struct("Text").field("chars", &text.chars().count()).field("size", size).finish()
            }
            Self::Blur { points, .. } => f.debug_struct("Blur").field("points", &points.len()).finish(),
        }
    }
}

impl Annotation {
    /// A freehand line through `points`, with the points the eye cannot tell
    /// apart left out: a finger or a mouse reports many more than a line needs.
    pub fn stroke(points: &[Point], width: f32, color: Color, kind: StrokeKind) -> Self {
        Self::Stroke { points: simplify(points, 0.75), width, color, kind }
    }

    /// A blurred (pixelated) swipe through `points`.
    pub fn blur(points: &[Point], width: f32) -> Self {
        Self::Blur { points: simplify(points, 1.5), width }
    }

    /// Whether drawing this would change nothing (an empty text, a stroke with no
    /// points, a line that goes nowhere, numbers that are not numbers): such a
    /// step is not worth a place in the history.
    pub(crate) fn is_empty(&self) -> bool {
        let finite = |values: &[f32]| values.iter().all(|value| value.is_finite());
        let finite_rect = |rect: &Rect| finite(&[rect.x, rect.y, rect.w, rect.h]);
        match self {
            Self::Stroke { points, width, .. } | Self::Blur { points, width } => {
                points.is_empty() || !finite(&[*width])
            }
            Self::Line { from, to, width, .. } | Self::Arrow { from, to, width, .. } => {
                !finite(&[from.x, from.y, to.x, to.y, *width]) || from.distance(*to) < 1.0
            }
            Self::Rectangle { rect, width, .. } | Self::Ellipse { rect, width, .. } => {
                rect.is_empty() || !finite_rect(rect) || !finite(&[*width])
            }
            Self::Text { text, at, size, .. } => text.trim().is_empty() || !finite(&[at.x, at.y, *size]),
        }
    }
}

/// Drops repeated points and the ones that lie within `tolerance` pixels of the
/// straight line between their neighbours (Ramer-Douglas-Peucker).
fn simplify(points: &[Point], tolerance: f32) -> Vec<Point> {
    let mut kept: Vec<Point> = Vec::with_capacity(points.len());
    for &point in points.iter().filter(|point| point.x.is_finite() && point.y.is_finite()) {
        if kept.last().is_none_or(|last| last.distance(point) >= 0.5) {
            kept.push(point);
        }
    }
    if kept.len() < 3 {
        return kept;
    }
    let mut keep = vec![false; kept.len()];
    keep[0] = true;
    keep[kept.len() - 1] = true;
    let mut pending = vec![(0, kept.len() - 1)];
    while let Some((first, last)) = pending.pop() {
        let (mut farthest, mut distance) = (first, 0.0f32);
        for i in first + 1..last {
            let d = distance_to_segment(kept[i], kept[first], kept[last]);
            if d > distance {
                (farthest, distance) = (i, d);
            }
        }
        if distance > tolerance {
            keep[farthest] = true;
            pending.push((first, farthest));
            pending.push((farthest, last));
        }
    }
    kept.into_iter().zip(keep).filter_map(|(point, keep)| keep.then_some(point)).collect()
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length2 = dx * dx + dy * dy;
    if length2 == 0.0 {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / length2).clamp(0.0, 1.0);
    p.distance(Point::new(a.x + t * dx, a.y + t * dy))
}

/// One step of the history.
#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Annotate(Annotation),
    /// The view as it is after this step.
    Reframe(View),
}

/// A picture being edited.
pub struct Editor {
    source: RgbaImage,
    /// The source shrunk to the size of the last preview: drawing the next one
    /// (after every stroke) does not have to shrink the picture again.
    shrunk: Mutex<Option<RgbaImage>>,
    entries: Vec<Entry>,
    /// How many entries are in force. Undo lowers it; a new step cuts off what
    /// was undone.
    cursor: usize,
    /// Goes up with every change to what is drawn, so that whoever keeps a picture
    /// of the result knows when it is out of date.
    revision: u64,
}

/// What the user had done at some moment, kept to be able to go back to it
/// ([`Editor::history`], [`Editor::set_history`]). It holds the steps, not the
/// picture, so it is small.
#[derive(Clone, Debug, PartialEq)]
pub struct History {
    entries: Vec<Entry>,
    cursor: usize,
}

impl fmt::Debug for Editor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Editor")
            .field("source", &self.source_size())
            .field("steps", &self.cursor)
            .field("undone", &(self.entries.len() - self.cursor))
            .finish()
    }
}

impl Editor {
    /// Starts editing `image`. A picture with transparency is laid over white,
    /// because what is sent is a JPEG.
    pub fn new(image: DynamicImage) -> Self {
        let has_alpha = image.color().has_alpha();
        let mut source = match image {
            DynamicImage::ImageRgba8(rgba) => rgba,
            other => other.to_rgba8(),
        };
        if has_alpha {
            for pixel in source.pixels_mut() {
                let alpha = u32::from(pixel[3]);
                for channel in &mut pixel.0[..3] {
                    *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
                }
                pixel[3] = 255;
            }
        }
        Self { source, shrunk: Mutex::new(None), entries: Vec::new(), cursor: 0, revision: 0 }
    }

    /// A number that changes whenever what the picture looks like does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The steps taken so far, and the ones taken back that can still be done again.
    pub fn history(&self) -> History {
        History { entries: self.entries.clone(), cursor: self.cursor }
    }

    /// Goes back to `history`, which has to come from this editor.
    pub fn set_history(&mut self, history: History) {
        if history.entries.len() >= history.cursor {
            self.entries = history.entries;
            self.cursor = history.cursor;
            self.revision += 1;
        }
    }

    /// The size of the picture as it was opened.
    pub fn source_size(&self) -> (u32, u32) {
        self.source.dimensions()
    }

    /// How the picture is turned and cropped now.
    pub fn view(&self) -> View {
        self.entries[..self.cursor]
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Reframe(view) => Some(*view),
                Entry::Annotate(_) => None,
            })
            .unwrap_or_default()
    }

    /// The size of what will be sent.
    pub fn output_size(&self) -> (u32, u32) {
        self.view().output_size(self.source_size())
    }

    /// Everything drawn so far, oldest first.
    pub fn annotations(&self) -> impl Iterator<Item = &Annotation> {
        self.entries[..self.cursor].iter().filter_map(|entry| match entry {
            Entry::Annotate(annotation) => Some(annotation),
            Entry::Reframe(_) => None,
        })
    }

    /// Whether anything has been done (and not undone).
    pub fn is_edited(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_redo(&self) -> bool {
        self.cursor < self.entries.len()
    }

    /// Takes back the last step. Returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let can = self.can_undo();
        if can {
            self.cursor -= 1;
            self.revision += 1;
        }
        can
    }

    /// Does again the step that was taken back. Returns whether there was one.
    pub fn redo(&mut self) -> bool {
        let can = self.can_redo();
        if can {
            self.cursor += 1;
            self.revision += 1;
        }
        can
    }

    /// Takes back everything.
    pub fn reset(&mut self) {
        if self.cursor > 0 {
            self.cursor = 0;
            self.revision += 1;
        }
    }

    fn push(&mut self, entry: Entry) {
        self.entries.truncate(self.cursor);
        self.entries.push(entry);
        self.cursor = self.entries.len();
        self.revision += 1;
    }

    /// Draws something. A step that would change nothing is ignored.
    pub fn add(&mut self, annotation: Annotation) {
        if !annotation.is_empty() {
            self.push(Entry::Annotate(annotation));
        }
    }

    fn reframe(&mut self, view: View) {
        if view != self.view() {
            self.push(Entry::Reframe(view));
        }
    }

    /// Turns the picture a quarter clockwise, drawings and crop included.
    pub fn rotate_clockwise(&mut self) {
        let view = self.view().rotated_clockwise(self.source_size());
        self.reframe(view);
    }

    /// Mirrors the picture left to right, drawings and crop included.
    pub fn flip_horizontal(&mut self) {
        let view = self.view().mirrored(self.source_size());
        self.reframe(view);
    }

    /// Keeps only `crop` (in frame coordinates), or everything with `None`. A
    /// crop that keeps the whole picture is the same as none.
    pub fn set_crop(&mut self, crop: Option<Rect>) {
        let mut view = self.view();
        let (width, height) = view.frame_size(self.source_size());
        let crop = crop.map(|rect| rect.clamped(width as f32, height as f32)).filter(|rect| {
            let whole = rect.x < 0.5
                && rect.y < 0.5
                && rect.right() > width as f32 - 0.5
                && rect.bottom() > height as f32 - 0.5;
            !whole && !rect.is_empty()
        });
        view.crop = crop;
        self.reframe(view);
    }

    /// Where a point of the frame (the turned, uncropped picture) is in the
    /// original, to place a drawing the user made on screen.
    pub fn frame_to_source(&self, at: Point) -> Point {
        self.view().frame_to_source(self.source_size(), at)
    }

    /// The size, in pixels of the original, of what [`Editor::render`] shows with
    /// the same `cropped`: the picture as turned, with or without the crop.
    pub fn shown_size(&self, cropped: bool) -> (u32, u32) {
        let area = self.shown_area(cropped);
        (area.w.round() as u32, area.h.round() as u32)
    }

    fn shown_area(&self, cropped: bool) -> Rect {
        let view = self.view();
        let source = self.source_size();
        let (width, height) = view.frame_size(source);
        match view.crop_pixels(source).filter(|_| cropped) {
            Some((x, y, w, h)) => Rect::new(x as f32, y as f32, w as f32, h as f32),
            None => Rect::new(0.0, 0.0, width as f32, height as f32),
        }
    }

    /// Where a point of the picture on screen is in the original. `unit` is a
    /// fraction of what [`Editor::render`] returned with the same `cropped`:
    /// `(0, 0)` is its top-left corner and `(1, 1)` its bottom-right one.
    pub fn unit_to_source(&self, unit: Point, cropped: bool) -> Point {
        let area = self.shown_area(cropped);
        self.frame_to_source(Point::new(area.x + unit.x * area.w, area.y + unit.y * area.h))
    }

    /// The other way: where a point of the original is on screen, as a fraction
    /// of what [`Editor::render`] returned with the same `cropped`.
    pub fn source_to_unit(&self, at: Point, cropped: bool) -> Point {
        let area = self.shown_area(cropped);
        let frame = self.view().source_to_frame(self.source_size(), at);
        Point::new((frame.x - area.x) / area.w, (frame.y - area.y) / area.h)
    }

    /// How to lay a new text so that it reads upright in the picture as it is
    /// shown now, however it is turned or mirrored.
    pub fn text_orientation(&self) -> Orientation {
        Orientation::upright_in(self.view())
    }

    /// Draws the picture with everything done to it.
    ///
    /// * `max_side`: the longest side of the result in pixels, for showing it on
    ///   screen; `None` gives the full size, which is what is sent.
    /// * `apply_crop`: `false` keeps what the crop leaves out, to show the whole
    ///   picture while the user is choosing the crop.
    /// * `fonts`: needed to draw text; without it text is left out.
    pub fn render(&self, fonts: Option<&Fonts>, max_side: Option<u32>, apply_crop: bool) -> RgbaImage {
        let source = self.source_size();
        let view = self.view();
        let result = if apply_crop { view.output_size(source) } else { view.frame_size(source) };
        let longest = result.0.max(result.1);
        let scale = match max_side {
            Some(max) if max > 0 && longest > max => max as f32 / longest as f32,
            _ => 1.0,
        };

        let annotations: Vec<&Annotation> = self.annotations().collect();
        let mut image = if render::scaled_size(source, scale) == source {
            render::paint(&self.source, &annotations, fonts, scale)
        } else {
            let (width, height) = render::scaled_size(source, scale);
            let mut cache = self.shrunk.lock().unwrap_or_else(PoisonError::into_inner);
            if cache.as_ref().is_none_or(|base| base.dimensions() != (width, height)) {
                *cache = Some(imageops::resize(&self.source, width, height, FilterType::Triangle));
            }
            let base = cache.as_ref().expect("filled just above");
            render::paint(base, &annotations, fonts, scale)
        };
        image = match view.quarters % 4 {
            1 => imageops::rotate90(&image),
            2 => imageops::rotate180(&image),
            3 => imageops::rotate270(&image),
            _ => image,
        };
        if view.flipped {
            image = imageops::flip_horizontal(&image);
        }
        if apply_crop && let Some((x, y, w, h)) = view.crop_pixels(source) {
            let (width, height) = image.dimensions();
            let at = |value: u32| (value as f32 * scale).round() as u32;
            let (x, y) = (at(x).min(width.saturating_sub(1)), at(y).min(height.saturating_sub(1)));
            let (w, h) = (at(w).clamp(1, width - x), at(h).clamp(1, height - y));
            image = imageops::crop_imm(&image, x, y, w, h).to_image();
        }
        image
    }

    /// The picture to send: full size, with everything done to it.
    pub fn finish(&self, fonts: Option<&Fonts>) -> DynamicImage {
        DynamicImage::ImageRgba8(self.render(fonts, None, true))
    }
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    fn gradient(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
            Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 40])
        }))
    }

    fn pixel(image: &RgbaImage, x: u32, y: u32) -> [u8; 3] {
        let p = image.get_pixel(x, y);
        [p[0], p[1], p[2]]
    }

    #[test]
    fn a_new_editor_renders_the_picture_unchanged() {
        let editor = Editor::new(gradient(120, 80));
        assert!(!editor.is_edited() && !editor.can_undo() && !editor.can_redo());
        assert_eq!(editor.output_size(), (120, 80));
        let out = editor.render(None, None, true);
        assert_eq!(out.dimensions(), (120, 80));
        assert_eq!(pixel(&out, 60, 40), pixel(&gradient(120, 80).to_rgba8(), 60, 40));
    }

    #[test]
    fn undo_and_redo_walk_the_history_and_a_new_step_cuts_off_what_was_undone() {
        let mut editor = Editor::new(gradient(100, 100));
        let line = |y| Annotation::Line {
            from: Point::new(0.0, y),
            to: Point::new(99.0, y),
            width: 3.0,
            color: Color::rgb(255, 0, 0),
        };
        editor.add(line(10.0));
        editor.add(line(20.0));
        editor.rotate_clockwise();
        assert_eq!(editor.annotations().count(), 2);
        assert_eq!(editor.view().quarters, 1);

        assert!(editor.undo());
        assert_eq!(editor.view().quarters, 0, "the turn is taken back like any other step");
        assert!(editor.undo());
        assert_eq!(editor.annotations().count(), 1);
        assert!(editor.can_redo());
        assert!(editor.redo());
        assert_eq!(editor.annotations().count(), 2);

        editor.undo();
        editor.add(line(30.0));
        assert!(!editor.can_redo(), "a new step cuts off the old future");
        assert_eq!(editor.annotations().count(), 2);
        while editor.undo() {}
        assert!(!editor.is_edited());
        assert!(!editor.undo(), "nothing left to take back");
        editor.reset();
        assert_eq!(editor.annotations().count(), 0);
    }

    #[test]
    fn the_revision_moves_with_every_change_and_only_then() {
        let mut editor = Editor::new(gradient(100, 100));
        let line = |y| Annotation::Line {
            from: Point::new(0.0, y),
            to: Point::new(99.0, y),
            width: 3.0,
            color: Color::rgb(255, 0, 0),
        };
        let start = editor.revision();
        editor.add(line(10.0));
        let one = editor.revision();
        assert_ne!(one, start);
        editor.add(Annotation::stroke(&[], 5.0, Color::BLACK, StrokeKind::Pen));
        assert_eq!(editor.revision(), one, "a step that changes nothing is not a change");
        editor.undo();
        let undone = editor.revision();
        assert!(undone != one && undone != start, "undoing is a change: the picture is not what it was");
        // Undo, then a different step: the same number of steps as before, another picture.
        editor.add(line(50.0));
        assert!(![start, one, undone].contains(&editor.revision()));
        let before = editor.revision();
        assert!(!editor.redo(), "nothing to do again");
        editor.reset();
        let after = editor.revision();
        assert_ne!(after, before);
        editor.reset();
        assert_eq!(editor.revision(), after, "nothing to take back, nothing changed");
    }

    #[test]
    fn the_history_can_be_kept_and_gone_back_to() {
        let mut editor = Editor::new(gradient(100, 100));
        let line = |y| Annotation::Line {
            from: Point::new(0.0, y),
            to: Point::new(99.0, y),
            width: 3.0,
            color: Color::rgb(255, 0, 0),
        };
        editor.add(line(10.0));
        editor.add(line(20.0));
        editor.undo();
        let kept = editor.history();
        let looks_like_kept = editor.render(None, None, true);
        // Do a lot more: a step that cuts off the redo, a turn, a crop.
        editor.add(line(60.0));
        editor.rotate_clockwise();
        editor.set_crop(Some(Rect::new(0.0, 0.0, 50.0, 50.0)));
        assert_ne!(editor.render(None, None, true).dimensions(), looks_like_kept.dimensions());
        let busy = editor.revision();

        editor.set_history(kept);
        assert!(editor.revision() > busy);
        assert_eq!(editor.render(None, None, true), looks_like_kept);
        assert!(editor.can_redo(), "what was taken back before is still there to be done again");
        assert!(editor.redo());
        assert_eq!(editor.annotations().count(), 2);
    }

    #[test]
    fn steps_that_change_nothing_are_not_recorded() {
        let mut editor = Editor::new(gradient(100, 100));
        editor.add(Annotation::stroke(&[], 5.0, Color::BLACK, StrokeKind::Pen));
        editor.add(Annotation::Text {
            text: "   ".into(),
            at: Point::default(),
            size: 20.0,
            color: Color::BLACK,
            background: None,
            align: Align::Left,
            orientation: Orientation::default(),
        });
        editor.add(Annotation::Rectangle {
            rect: Rect::new(5.0, 5.0, 0.0, 10.0),
            width: 2.0,
            color: Color::BLACK,
            filled: false,
        });
        editor.set_crop(None);
        editor.set_crop(Some(Rect::new(0.0, 0.0, 100.0, 100.0)));
        assert!(!editor.is_edited(), "{editor:?}");
        editor.flip_horizontal();
        editor.flip_horizontal();
        assert_eq!(editor.view(), View::default());
        assert!(editor.is_edited(), "two flips are two steps, even if they cancel");
    }

    #[test]
    fn drawings_follow_the_picture_when_it_is_turned() {
        let mut editor = Editor::new(gradient(200, 100));
        // A red horizontal bar across the top of the picture...
        editor.add(Annotation::Line {
            from: Point::new(0.0, 6.0),
            to: Point::new(199.0, 6.0),
            width: 8.0,
            color: Color::rgb(255, 0, 0),
        });
        // ...after a quarter turn clockwise is a vertical bar down the right side.
        editor.rotate_clockwise();
        let out = editor.render(None, None, true);
        assert_eq!(out.dimensions(), (100, 200));
        assert_eq!(pixel(&out, 94, 100), [255, 0, 0]);
        assert_ne!(pixel(&out, 40, 100), [255, 0, 0]);
        // Turned and mirrored: the bar jumps to the left side.
        editor.flip_horizontal();
        let out = editor.render(None, None, true);
        assert_eq!(pixel(&out, 5, 100), [255, 0, 0]);
    }

    #[test]
    fn the_crop_decides_the_size_and_keeps_the_drawings_in_place() {
        let mut editor = Editor::new(gradient(200, 100));
        editor.add(Annotation::Line {
            from: Point::new(150.0, 0.0),
            to: Point::new(150.0, 99.0),
            width: 6.0,
            color: Color::rgb(0, 0, 255),
        });
        editor.set_crop(Some(Rect::new(100.0, 20.0, 80.0, 60.0)));
        assert_eq!(editor.output_size(), (80, 60));
        let out = editor.render(None, None, true);
        assert_eq!(out.dimensions(), (80, 60));
        assert_eq!(pixel(&out, 50, 30), [0, 0, 255], "the line at x = 150 is at x = 50 of the crop");
        // While choosing the crop the whole picture is shown.
        let whole = editor.render(None, None, false);
        assert_eq!(whole.dimensions(), (200, 100));
        assert_eq!(pixel(&whole, 150, 50), [0, 0, 255]);
        // A turn carries the crop along.
        editor.rotate_clockwise();
        assert_eq!(editor.output_size(), (60, 80));
        let turned = editor.render(None, None, true);
        assert_eq!(turned.dimensions(), (60, 80));
    }

    #[test]
    fn a_preview_is_the_same_picture_smaller() {
        let mut editor = Editor::new(gradient(400, 200));
        editor.add(Annotation::Rectangle {
            rect: Rect::new(100.0, 50.0, 200.0, 100.0),
            width: 10.0,
            color: Color::rgb(0, 200, 0),
            filled: true,
        });
        let small = editor.render(None, Some(100), true);
        assert_eq!(small.dimensions(), (100, 50));
        assert_eq!(pixel(&small, 50, 25), [0, 200, 0]);
        let full = editor.render(None, Some(4000), true);
        assert_eq!(full.dimensions(), (400, 200), "a picture is never enlarged");
        let cropped = {
            editor.set_crop(Some(Rect::new(0.0, 0.0, 200.0, 200.0)));
            editor.render(None, Some(100), true)
        };
        assert_eq!(cropped.dimensions(), (100, 100));
    }

    #[test]
    fn the_shrunk_picture_is_kept_between_previews_and_replaced_when_the_size_changes() {
        let mut editor = Editor::new(gradient(400, 200));
        let kept = |editor: &Editor| editor.shrunk.lock().unwrap().as_ref().map(|image| image.dimensions());
        assert_eq!(kept(&editor), None);

        let first = editor.render(None, Some(100), true);
        assert_eq!(kept(&editor), Some((100, 50)));
        editor.add(Annotation::Rectangle {
            rect: Rect::new(100.0, 50.0, 200.0, 100.0),
            width: 4.0,
            color: Color::rgb(255, 0, 0),
            filled: true,
        });
        let second = editor.render(None, Some(100), true);
        assert_ne!(first, second, "the next preview shows the new drawing");
        assert_eq!(pixel(&second, 50, 25), [255, 0, 0]);
        assert_eq!(kept(&editor), Some((100, 50)));

        editor.render(None, Some(200), true);
        assert_eq!(kept(&editor), Some((200, 100)), "another size replaces it");
        let full = editor.render(None, None, true);
        assert_eq!(full.dimensions(), (400, 200));
        assert_eq!(kept(&editor), Some((200, 100)), "the full size does not need it");
    }

    #[test]
    fn a_point_on_screen_and_a_point_of_the_original_find_each_other_again() {
        let mut editor = Editor::new(gradient(200, 100));
        let corners = [
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.0),
            Point::new(0.0, 1.0),
            Point::new(1.0, 1.0),
            Point::new(0.3, 0.8),
        ];
        let check = |editor: &Editor, cropped: bool| {
            for unit in corners {
                let back = editor.source_to_unit(editor.unit_to_source(unit, cropped), cropped);
                assert!(back.distance(unit) < 1e-3, "{unit:?} -> {back:?} ({:?}, cropped = {cropped})", editor.view());
            }
        };
        check(&editor, true);
        // Unturned: the corners of the screen are the corners of the picture.
        assert_eq!(editor.unit_to_source(Point::new(0.0, 0.0), true), Point::new(0.0, 0.0));
        assert_eq!(editor.unit_to_source(Point::new(1.0, 1.0), true), Point::new(200.0, 100.0));
        // A quarter turn clockwise: the top-left of what is shown is the bottom-left of the original.
        editor.rotate_clockwise();
        assert!(editor.unit_to_source(Point::new(0.0, 0.0), true).distance(Point::new(0.0, 100.0)) < 1e-3);
        assert_eq!(editor.shown_size(true), (100, 200));
        check(&editor, true);
        editor.flip_horizontal();
        check(&editor, true);
        // With a crop, the fractions are of the crop, or of the whole picture while it is being chosen.
        editor.set_crop(Some(Rect::new(10.0, 20.0, 50.0, 100.0)));
        assert_eq!(editor.shown_size(true), (50, 100));
        assert_eq!(editor.shown_size(false), (100, 200));
        check(&editor, true);
        check(&editor, false);
        let inside = editor.unit_to_source(Point::new(0.5, 0.5), true);
        let shown = editor.source_to_unit(inside, false);
        assert!(
            shown.x > 0.0 && shown.x < 1.0 && shown.y > 0.0 && shown.y < 1.0,
            "the middle of the crop is inside the whole: {shown:?}"
        );
    }

    #[test]
    fn text_added_to_a_turned_picture_reads_upright() {
        let Some(fonts) = crate::text::test_font() else { return };
        let white = || DynamicImage::ImageRgb8(RgbImage::from_pixel(160, 160, Rgb([255, 255, 255])));
        let write = |editor: &mut Editor| {
            let at = editor.unit_to_source(Point::new(0.1, 0.2), true);
            let orientation = editor.text_orientation();
            editor.add(Annotation::Text {
                text: "Teste 12".into(),
                at,
                size: 30.0,
                color: Color::BLACK,
                background: None,
                align: Align::Left,
                orientation,
            });
        };
        let mut plain = Editor::new(white());
        write(&mut plain);
        let reference = plain.render(Some(&fonts), None, true);
        let ink = reference.pixels().filter(|p| p[0] < 200).count();
        assert!(ink > 200, "the reference has text: {ink}");

        for (turns, flip) in [(1, false), (2, false), (3, false), (0, true), (1, true), (2, true), (3, true)] {
            let mut editor = Editor::new(white());
            for _ in 0..turns {
                editor.rotate_clockwise();
            }
            if flip {
                editor.flip_horizontal();
            }
            write(&mut editor);
            let out = editor.render(Some(&fonts), None, true);
            let different = out.pixels().zip(reference.pixels()).filter(|(a, b)| a[0].abs_diff(b[0]) > 90).count();
            assert!(different * 25 < ink, "turns = {turns}, flipped = {flip}: {different} of {ink} ink pixels differ");
        }
    }

    #[test]
    fn a_stroke_loses_the_points_nobody_can_see() {
        // 200 points on a straight line, plus a corner.
        let mut points: Vec<Point> = (0..200).map(|i| Point::new(i as f32, 10.0)).collect();
        points.extend((0..100).map(|i| Point::new(199.0, 10.0 + i as f32)));
        let Annotation::Stroke { points: kept, .. } = Annotation::stroke(&points, 4.0, Color::BLACK, StrokeKind::Pen)
        else {
            unreachable!()
        };
        assert_eq!(kept.len(), 3, "the start, the corner and the end: {kept:?}");
        assert_eq!(kept[1], Point::new(199.0, 10.0));
        // A tap is one point, and is kept.
        let Annotation::Stroke { points: dot, .. } =
            Annotation::stroke(&[Point::new(5.0, 5.0), Point::new(5.1, 5.0)], 4.0, Color::BLACK, StrokeKind::Pen)
        else {
            unreachable!()
        };
        assert_eq!(dot.len(), 1);
    }

    #[test]
    fn what_was_typed_is_not_printed() {
        let text = Annotation::Text {
            text: "segredo do cliente".into(),
            at: Point::default(),
            size: 20.0,
            color: Color::BLACK,
            background: None,
            align: Align::Left,
            orientation: Orientation::default(),
        };
        let shown = format!("{text:?}");
        assert!(!shown.contains("segredo"), "{shown}");
    }

    #[test]
    fn a_picture_with_transparency_starts_on_white() {
        let mut rgba = image::RgbaImage::from_pixel(10, 10, image::Rgba([0, 0, 0, 0]));
        rgba.put_pixel(0, 0, image::Rgba([200, 0, 0, 255]));
        let editor = Editor::new(DynamicImage::ImageRgba8(rgba));
        let out = editor.render(None, None, true);
        assert_eq!(pixel(&out, 5, 5), [255, 255, 255]);
        assert_eq!(pixel(&out, 0, 0), [200, 0, 0]);
        assert_eq!(out.get_pixel(5, 5)[3], 255, "the result is opaque");
    }
}
