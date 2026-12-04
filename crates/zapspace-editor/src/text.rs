//! Letters: laid out with `ab_glyph` and turned into paths for `tiny-skia` to
//! fill, so text is drawn as sharp at any size as any other shape.
//!
//! The font is the caller's: the window already has the system font loaded, so
//! the editor does not bring (or look for) one of its own.

use ab_glyph::{Font, FontArc, FontVec, GlyphId, OutlineCurve, VariableFont};
use tiny_skia::PathBuilder;

use crate::model::Align;

/// A font the editor can draw with.
#[derive(Clone, Debug)]
pub struct Fonts {
    font: FontArc,
}

/// The file was not a font the editor can read.
#[derive(Debug, thiserror::Error)]
#[error("this is not a font the editor can read")]
pub struct FontError;

impl Fonts {
    /// `data` is the whole font file (`.ttf` or `.otf`; for a collection, `.ttc`,
    /// `face` says which one). It is kept for as long as the editor lives.
    pub fn from_bytes(data: Vec<u8>, face: u32) -> Result<Self, FontError> {
        let font = FontVec::try_from_vec_and_index(data, face).map_err(|_| FontError)?;
        Ok(Self { font: FontArc::new(font) })
    }

    /// Like [`Fonts::from_bytes`], for a variable font (the system font of macOS is
    /// one), set to the `weight` asked for: 400 is regular, 700 bold. A font that
    /// has no weight to set is used as it is.
    pub fn from_variable_bytes(data: Vec<u8>, face: u32, weight: f32) -> Result<Self, FontError> {
        let mut font = FontVec::try_from_vec_and_index(data, face).map_err(|_| FontError)?;
        // `false` only says the font has no `wght` axis, which is no reason to refuse it.
        let _ = font.set_variation(b"wght", weight);
        Ok(Self { font: FontArc::new(font) })
    }

    /// The size a block of text takes, in pixels: the widest line, and all the
    /// lines together.
    pub fn measure(&self, text: &str, size: f32) -> (f32, f32) {
        let laid = layout(&self.font, text, size, Align::Left);
        (laid.width, laid.height)
    }

    pub(crate) fn font(&self) -> &FontArc {
        &self.font
    }
}

/// One line of text, placed.
pub(crate) struct Line {
    /// Each glyph and where its origin sits on the baseline, from the left edge of the block.
    pub glyphs: Vec<(GlyphId, f32)>,
}

/// A block of text, placed, from its top-left corner.
pub(crate) struct Layout {
    pub lines: Vec<Line>,
    pub width: f32,
    pub height: f32,
    /// How far the first baseline is below the top.
    pub ascent: f32,
    pub line_height: f32,
    /// Font units to pixels.
    pub factor: f32,
}

/// The whole font height for `size` pixels of text: it is the em that `size` names.
fn factor(font: &FontArc, size: f32) -> f32 {
    let units = font.units_per_em().unwrap_or_else(|| font.height_unscaled()).max(1.0);
    size / units
}

pub(crate) fn layout(font: &FontArc, text: &str, size: f32, align: Align) -> Layout {
    let factor = factor(font, size);
    let ascent = font.ascent_unscaled() * factor;
    let descent = font.descent_unscaled() * factor; // negative
    let line_height = (ascent - descent + font.line_gap_unscaled() * factor).max(size);

    let mut lines = Vec::new();
    let mut widest = 0.0f32;
    for text_line in text.split('\n') {
        let mut glyphs = Vec::new();
        let mut pen = 0.0f32;
        let mut previous: Option<GlyphId> = None;
        for c in text_line.chars().filter(|c| !c.is_control()) {
            let id = font.glyph_id(c);
            if let Some(before) = previous {
                pen += font.kern_unscaled(before, id) * factor;
            }
            glyphs.push((id, pen));
            pen += font.h_advance_unscaled(id) * factor;
            previous = Some(id);
        }
        widest = widest.max(pen);
        lines.push((glyphs, pen));
    }

    let lines = lines
        .into_iter()
        .map(|(glyphs, width)| {
            let shift = match align {
                Align::Left => 0.0,
                Align::Center => (widest - width) / 2.0,
                Align::Right => widest - width,
            };
            Line { glyphs: glyphs.into_iter().map(|(id, x)| (id, x + shift)).collect() }
        })
        .collect::<Vec<_>>();
    let height = line_height * lines.len() as f32;
    Layout { lines, width: widest, height, ascent, line_height, factor }
}

/// Adds the outline of one glyph, its origin at `(x, baseline)`, to `builder`.
/// Returns whether the glyph has an outline at all (a space does not).
pub(crate) fn push_glyph(
    builder: &mut PathBuilder,
    font: &FontArc,
    id: GlyphId,
    x: f32,
    baseline: f32,
    factor: f32,
) -> bool {
    let Some(outline) = font.outline(id) else { return false };
    let at = |p: ab_glyph::Point| (x + p.x * factor, baseline - p.y * factor);
    let mut end: Option<ab_glyph::Point> = None;
    for curve in &outline.curves {
        let start = match curve {
            OutlineCurve::Line(a, _) | OutlineCurve::Quad(a, _, _) | OutlineCurve::Cubic(a, _, _, _) => *a,
        };
        // A new contour starts wherever a curve does not continue the last one.
        if end.is_none_or(|last| (last.x - start.x).abs() > 1e-3 || (last.y - start.y).abs() > 1e-3) {
            if end.is_some() {
                builder.close();
            }
            let (px, py) = at(start);
            builder.move_to(px, py);
        }
        match curve {
            OutlineCurve::Line(_, b) => {
                let (bx, by) = at(*b);
                builder.line_to(bx, by);
                end = Some(*b);
            }
            OutlineCurve::Quad(_, c, b) => {
                let ((cx, cy), (bx, by)) = (at(*c), at(*b));
                builder.quad_to(cx, cy, bx, by);
                end = Some(*b);
            }
            OutlineCurve::Cubic(_, c1, c2, b) => {
                let ((x1, y1), (x2, y2), (bx, by)) = (at(*c1), at(*c2), at(*b));
                builder.cubic_to(x1, y1, x2, y2, bx, by);
                end = Some(*b);
            }
        }
    }
    if end.is_some() {
        builder.close();
    }
    end.is_some()
}

/// The outline of one glyph as a path of its own.
#[cfg(test)]
pub(crate) fn glyph_path(font: &FontArc, id: GlyphId, x: f32, baseline: f32, factor: f32) -> Option<tiny_skia::Path> {
    let mut builder = PathBuilder::new();
    if push_glyph(&mut builder, font, id, x, baseline, factor) { builder.finish() } else { None }
}

/// A font to test with, if this machine has one.
#[cfg(test)]
pub(crate) fn test_font() -> Option<Fonts> {
    const CANDIDATES: &[&str] = &[
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Supplemental/Verdana.ttf",
        "/System/Library/Fonts/Supplemental/Tahoma.ttf",
        "/Library/Fonts/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ];
    CANDIDATES.iter().find_map(|path| std::fs::read(path).ok()).and_then(|data| Fonts::from_bytes(data, 0).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn something_that_is_not_a_font_is_refused() {
        assert!(Fonts::from_bytes(b"definitely not a font".to_vec(), 0).is_err());
        assert!(Fonts::from_bytes(Vec::new(), 0).is_err());
    }

    #[test]
    fn a_variable_font_can_be_set_to_a_heavier_weight() {
        let Ok(data) = std::fs::read("/System/Library/Fonts/SFNS.ttf") else {
            eprintln!("no variable system font on this machine; skipping");
            return;
        };
        let regular = Fonts::from_variable_bytes(data.clone(), 0, 400.0).unwrap();
        let bold = Fonts::from_variable_bytes(data, 0, 700.0).unwrap();
        let (regular_width, _) = regular.measure("Atenção ao prazo", 40.0);
        let (bold_width, _) = bold.measure("Atenção ao prazo", 40.0);
        assert!(bold_width > regular_width + 1.0, "bold letters are wider: {regular_width} and {bold_width}");
        // A font with no weight axis is still a font.
        if let Ok(arial) = std::fs::read("/System/Library/Fonts/Supplemental/Arial.ttf") {
            assert!(Fonts::from_variable_bytes(arial, 0, 700.0).is_ok());
        }
        assert!(Fonts::from_variable_bytes(b"not a font".to_vec(), 0, 700.0).is_err());
    }

    #[test]
    fn text_is_measured_line_by_line() {
        let Some(fonts) = test_font() else {
            eprintln!("no test font on this machine; skipping");
            return;
        };
        let (one_w, one_h) = fonts.measure("Olá", 40.0);
        assert!(one_w > 40.0 && one_w < 120.0, "{one_w}");
        assert!((40.0..60.0).contains(&one_h), "{one_h}");
        let (two_w, two_h) = fonts.measure("Olá\nOlá mundo", 40.0);
        assert!(two_w > one_w, "the widest line sets the width");
        assert!((two_h - 2.0 * one_h).abs() < 1e-3, "two lines are twice as tall");
        let (big_w, _) = fonts.measure("Olá", 80.0);
        assert!((big_w - 2.0 * one_w).abs() < 0.5, "twice the size, twice the width");
        assert_eq!(fonts.measure("", 40.0).0, 0.0);
    }

    #[test]
    fn lines_are_aligned_inside_the_block() {
        let Some(fonts) = test_font() else { return };
        let first_x = |align| {
            let laid = layout(fonts.font(), "iiiiiiii\ni", 30.0, align);
            laid.lines[1].glyphs[0].1
        };
        let (left, centre, right) = (first_x(Align::Left), first_x(Align::Center), first_x(Align::Right));
        assert_eq!(left, 0.0);
        assert!(centre > 0.0 && right > centre);
        assert!((right - 2.0 * centre).abs() < 1e-3, "centred is half the way to the right edge");
    }

    #[test]
    fn a_letter_becomes_a_closed_path_inside_its_line() {
        let Some(fonts) = test_font() else { return };
        let laid = layout(fonts.font(), "Hg", 100.0, Align::Left);
        let (id, x) = laid.lines[0].glyphs[0];
        let path = glyph_path(fonts.font(), id, x, laid.ascent, laid.factor).expect("H has an outline");
        let bounds = path.bounds();
        assert!(bounds.top() >= 0.0 && bounds.bottom() <= laid.ascent + 1.0, "H sits on the baseline: {bounds:?}");
        assert!(bounds.height() > 60.0, "a capital is most of the em: {bounds:?}");
        // A space has no outline and no path.
        let space = fonts.font().glyph_id(' ');
        assert!(glyph_path(fonts.font(), space, 0.0, 0.0, laid.factor).is_none());
    }
}
