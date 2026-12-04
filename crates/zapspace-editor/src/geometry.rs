//! Points, rectangles, colours, and how a picture is turned, mirrored and cropped.
//!
//! Two coordinate systems are in play, and mixing them up is the classic bug of
//! picture editors, so they are named:
//!
//! * **source**: the pixels of the picture as it was opened. Every drawing lives
//!   here, so turning or cropping the picture afterwards carries the drawings
//!   along, and undoing a turn puts everything back.
//! * **frame**: the picture after it is turned and mirrored but before it is
//!   cropped. This is what the window shows while the user crops.
//!
//! The cropped result is the frame minus what the crop leaves out; its pixel
//! `(0, 0)` is the crop's corner.

/// A position in pixels. Fractions are meaningful: the drawing is anti-aliased.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Self) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// An axis-aligned rectangle: its top-left corner and its size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// The rectangle with these two opposite corners, whichever way they were dragged.
    pub fn from_corners(a: Point, b: Point) -> Self {
        Self { x: a.x.min(b.x), y: a.y.min(b.y), w: (a.x - b.x).abs(), h: (a.y - b.y).abs() }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn is_empty(self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }

    /// The part of this rectangle that lies inside `0..width, 0..height`.
    pub fn clamped(self, width: f32, height: f32) -> Self {
        let (x0, y0) = (self.x.clamp(0.0, width), self.y.clamp(0.0, height));
        let (x1, y1) = (self.right().clamp(0.0, width), self.bottom().clamp(0.0, height));
        Self { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }
}

/// A colour with transparency, not premultiplied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

/// How the picture is turned, mirrored and cropped.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    /// Quarter turns clockwise, 0 to 3. Applied first.
    pub quarters: u8,
    /// Mirrored left to right, after the turns.
    pub flipped: bool,
    /// What is kept, in frame coordinates. `None` keeps everything.
    pub crop: Option<Rect>,
}

impl View {
    /// The size of the frame for a source of `source` pixels.
    pub fn frame_size(self, source: (u32, u32)) -> (u32, u32) {
        if self.quarters % 2 == 1 { (source.1, source.0) } else { source }
    }

    /// The size of the cropped result: whole pixels, at least 1 x 1.
    pub fn output_size(self, source: (u32, u32)) -> (u32, u32) {
        let (width, height) = self.frame_size(source);
        match self.crop_pixels(source) {
            Some((_, _, w, h)) => (w, h),
            None => (width, height),
        }
    }

    /// The crop as whole pixels inside the frame: `(x, y, width, height)`.
    pub fn crop_pixels(self, source: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
        let crop = self.crop?;
        let (width, height) = self.frame_size(source);
        let crop = crop.clamped(width as f32, height as f32);
        let (x, y) = (crop.x.round() as u32, crop.y.round() as u32);
        let right = (crop.right().round() as u32).min(width);
        let bottom = (crop.bottom().round() as u32).min(height);
        let (w, h) = (right.saturating_sub(x).max(1), bottom.saturating_sub(y).max(1));
        // A crop that starts on the last pixel still has to fit.
        let (x, y) = (x.min(width.saturating_sub(w)), y.min(height.saturating_sub(h)));
        Some((x, y, w, h))
    }

    /// The view after the user turns the picture they are looking at a quarter
    /// clockwise. A crop turns with it.
    pub fn rotated_clockwise(self, source: (u32, u32)) -> Self {
        let (_, height) = self.frame_size(source);
        // The picture on screen is `mirror(turn(source))`. Turning *that* clockwise
        // equals mirroring a picture turned one quarter further when it is not
        // mirrored, and one quarter back when it is.
        let quarters = if self.flipped { (self.quarters + 3) % 4 } else { (self.quarters + 1) % 4 };
        let crop = self.crop.map(|c| Rect { x: height as f32 - c.bottom(), y: c.x, w: c.h, h: c.w });
        Self { quarters, flipped: self.flipped, crop }
    }

    /// The view after the user mirrors the picture they are looking at.
    pub fn mirrored(self, source: (u32, u32)) -> Self {
        let (width, _) = self.frame_size(source);
        let crop = self.crop.map(|c| Rect { x: width as f32 - c.right(), ..c });
        Self { quarters: self.quarters, flipped: !self.flipped, crop }
    }

    /// Where a point of the source ends up in the frame.
    pub fn source_to_frame(self, source: (u32, u32), at: Point) -> Point {
        let (mut p, mut size) = (at, (source.0 as f32, source.1 as f32));
        for _ in 0..self.quarters % 4 {
            p = Point::new(size.1 - p.y, p.x);
            size = (size.1, size.0);
        }
        if self.flipped {
            p.x = size.0 - p.x;
        }
        p
    }

    /// Where a point of the frame comes from in the source.
    pub fn frame_to_source(self, source: (u32, u32), at: Point) -> Point {
        let frame = self.frame_size(source);
        let (mut p, mut size) = (at, (frame.0 as f32, frame.1 as f32));
        if self.flipped {
            p.x = size.0 - p.x;
        }
        // Undoing a clockwise quarter is a counter-clockwise one.
        for _ in 0..self.quarters % 4 {
            p = Point::new(p.y, size.0 - p.x);
            size = (size.1, size.0);
        }
        p
    }
}

/// How a block of text sits in the pixels of the original picture.
///
/// A line, a box or a blur looks the same whichever way the picture is turned,
/// but text has an up. A text added while the picture is shown turned has to be
/// laid sideways in the original so that it reads upright on screen; from then
/// on it turns with the picture, like everything else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Orientation {
    /// Mirrored left to right, first...
    pub mirrored: bool,
    /// ...and then turned this many quarters clockwise.
    pub quarters: u8,
}

impl Orientation {
    /// The orientation that reads upright when the picture is shown with `view`.
    pub fn upright_in(view: View) -> Self {
        Self { mirrored: view.flipped, quarters: (4 - view.quarters % 4) % 4 }
    }

    /// Where a direction of the text's own axes (right, down) points in the original.
    pub fn apply(self, (mut x, mut y): (f32, f32)) -> (f32, f32) {
        if self.mirrored {
            x = -x;
        }
        for _ in 0..self.quarters % 4 {
            (x, y) = (-y, x);
        }
        (x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: (u32, u32) = (300, 200);

    fn near(a: Point, b: Point) -> bool {
        a.distance(b) < 1e-3
    }

    #[test]
    fn corners_come_out_normalised() {
        assert_eq!(Rect::from_corners(Point::new(10.0, 40.0), Point::new(4.0, 6.0)), Rect::new(4.0, 6.0, 6.0, 34.0));
        assert!(Rect::new(1.0, 1.0, 0.0, 5.0).is_empty());
        assert!(!Rect::new(1.0, 1.0, 2.0, 5.0).is_empty());
        assert_eq!(Rect::new(-10.0, 5.0, 50.0, 400.0).clamped(100.0, 100.0), Rect::new(0.0, 5.0, 40.0, 95.0));
    }

    #[test]
    fn a_quarter_turn_swaps_the_frame_and_moves_the_corners_clockwise() {
        let view = View { quarters: 1, ..View::default() };
        assert_eq!(view.frame_size(SOURCE), (200, 300));
        // The top-left corner of the source goes to the top-right of the frame.
        assert!(near(view.source_to_frame(SOURCE, Point::new(0.0, 0.0)), Point::new(200.0, 0.0)));
        // The bottom-left goes to the top-left.
        assert!(near(view.source_to_frame(SOURCE, Point::new(0.0, 200.0)), Point::new(0.0, 0.0)));
        let half = View { quarters: 2, ..View::default() };
        assert!(near(half.source_to_frame(SOURCE, Point::new(10.0, 20.0)), Point::new(290.0, 180.0)));
        let three = View { quarters: 3, ..View::default() };
        assert_eq!(three.frame_size(SOURCE), (200, 300));
        assert!(near(three.source_to_frame(SOURCE, Point::new(0.0, 0.0)), Point::new(0.0, 300.0)));
    }

    #[test]
    fn frame_and_source_are_inverse_for_every_turn_and_mirror() {
        for quarters in 0..4 {
            for flipped in [false, true] {
                let view = View { quarters, flipped, crop: None };
                for at in
                    [Point::new(0.0, 0.0), Point::new(17.5, 3.25), Point::new(300.0, 200.0), Point::new(120.0, 80.0)]
                {
                    let there = view.source_to_frame(SOURCE, at);
                    assert!(near(view.frame_to_source(SOURCE, there), at), "{view:?} {at:?}");
                }
            }
        }
    }

    #[test]
    fn turning_what_is_on_screen_four_times_is_the_identity_with_or_without_mirror() {
        for flipped in [false, true] {
            let start = View { quarters: 0, flipped, crop: Some(Rect::new(10.0, 20.0, 100.0, 50.0)) };
            let mut view = start;
            for _ in 0..4 {
                view = view.rotated_clockwise(SOURCE);
            }
            assert_eq!(view.quarters, start.quarters);
            assert_eq!(view.flipped, start.flipped);
            let (a, b) = (view.crop.unwrap(), start.crop.unwrap());
            assert!(
                near(Point::new(a.x, a.y), Point::new(b.x, b.y))
                    && (a.w - b.w).abs() < 1e-3
                    && (a.h - b.h).abs() < 1e-3
            );
        }
    }

    #[test]
    fn turning_clockwise_moves_a_mirrored_picture_the_way_the_eye_expects() {
        // Whatever the mirror, a point on screen goes clockwise: the top-left corner of
        // what is shown ends up at the top-right of the new frame.
        for flipped in [false, true] {
            let before = View { quarters: 0, flipped, crop: None };
            let after = before.rotated_clockwise(SOURCE);
            let source_point = Point::new(30.0, 20.0);
            let on_screen_before = before.source_to_frame(SOURCE, source_point);
            let (w, h) = before.frame_size(SOURCE);
            assert_eq!((w, h), (300, 200));
            let expected = Point::new(h as f32 - on_screen_before.y, on_screen_before.x);
            assert!(near(after.source_to_frame(SOURCE, source_point), expected), "flipped = {flipped}");
        }
    }

    #[test]
    fn a_crop_turns_and_mirrors_with_the_picture() {
        let view = View { crop: Some(Rect::new(10.0, 20.0, 100.0, 50.0)), ..View::default() };
        let turned = view.rotated_clockwise(SOURCE);
        // The frame is now 200 x 300; the crop that was 100 wide and 50 tall is 50 wide and 100 tall.
        assert_eq!(turned.crop, Some(Rect::new(200.0 - 70.0, 10.0, 50.0, 100.0)));
        let mirrored = view.mirrored(SOURCE);
        assert_eq!(mirrored.crop, Some(Rect::new(300.0 - 110.0, 20.0, 100.0, 50.0)));
        assert!(mirrored.flipped);
    }

    #[test]
    fn a_text_laid_for_a_view_reads_right_and_down_once_the_view_is_applied() {
        for quarters in 0..4 {
            for flipped in [false, true] {
                let view = View { quarters, flipped, crop: None };
                let orientation = Orientation::upright_in(view);
                let origin = Point::new(120.0, 80.0);
                let (right, down) = (orientation.apply((1.0, 0.0)), orientation.apply((0.0, 1.0)));
                let shown = |p: Point| view.source_to_frame(SOURCE, p);
                let (o, r, d) = (
                    shown(origin),
                    shown(Point::new(origin.x + right.0, origin.y + right.1)),
                    shown(Point::new(origin.x + down.0, origin.y + down.1)),
                );
                assert!(
                    near(Point::new(r.x - o.x, r.y - o.y), Point::new(1.0, 0.0)),
                    "{view:?}: the text runs along the screen"
                );
                assert!(
                    near(Point::new(d.x - o.x, d.y - o.y), Point::new(0.0, 1.0)),
                    "{view:?}: and its next line is below"
                );
            }
        }
        assert_eq!(Orientation::upright_in(View::default()), Orientation::default());
    }

    #[test]
    fn the_output_is_the_crop_in_whole_pixels_and_never_empty() {
        let view = View { crop: Some(Rect::new(10.4, 20.6, 100.2, 49.9)), ..View::default() };
        // The edges are rounded, not the size: 10.4 -> 10 and 110.6 -> 111; 20.6 -> 21 and 70.5 -> 71.
        assert_eq!(view.crop_pixels(SOURCE), Some((10, 21, 101, 50)));
        assert_eq!(view.output_size(SOURCE), (101, 50));
        assert_eq!(View::default().output_size(SOURCE), (300, 200));
        assert_eq!(View { quarters: 1, ..View::default() }.output_size(SOURCE), (200, 300));
        let sliver = View { crop: Some(Rect::new(299.9, 0.0, 0.0, 0.0)), ..View::default() };
        let (x, _, w, h) = sliver.crop_pixels(SOURCE).unwrap();
        assert!(w >= 1 && h >= 1 && x + w <= 300);
        let outside = View { crop: Some(Rect::new(500.0, 500.0, 10.0, 10.0)), ..View::default() };
        let (x, y, w, h) = outside.crop_pixels(SOURCE).unwrap();
        assert!(x + w <= 300 && y + h <= 200 && w >= 1 && h >= 1);
    }
}
