//! The picture editor behind the attach button: crop, turn, draw, write, point
//! arrows, hide things.
//!
//! This crate knows nothing about windows. It holds a picture and the list of
//! things done to it, and draws the result on demand:
//!
//! ```
//! use image::{DynamicImage, RgbImage};
//! use zapspace_editor::{Annotation, Color, Editor, Point, Rect, StrokeKind};
//!
//! let picture = DynamicImage::ImageRgb8(RgbImage::new(1600, 1200));
//! let mut editor = Editor::new(picture);
//! let points = [Point::new(100.0, 100.0), Point::new(400.0, 300.0)];
//! editor.add(Annotation::stroke(&points, 6.0, Color::rgb(255, 59, 48), StrokeKind::Pen));
//! editor.rotate_clockwise();
//! editor.set_crop(Some(Rect::new(40.0, 40.0, 800.0, 600.0)));
//!
//! let shown = editor.render(None, Some(1200), true); // for the screen
//! let sent = editor.finish(None); // for the server
//! assert_eq!((shown.width(), shown.height()), (800, 600));
//! assert_eq!((sent.width(), sent.height()), (800, 600));
//! ```
//!
//! The picture is never changed: undo just stops reading the list sooner, so
//! going back is exact and the original stays sharp however much is drawn on it.
//! Drawings are kept in pixels of the original, so turning or cropping the
//! picture carries them along (see [`geometry`] for the two coordinate systems).
//!
//! Text is the one thing that needs a font, and the editor does not go looking
//! for one: the window hands over the file it already loaded ([`Fonts`]).

#![forbid(unsafe_code)]

mod geometry;
mod model;
mod render;
mod text;

pub use geometry::{Color, Orientation, Point, Rect, View};
pub use model::{Align, Annotation, Editor, History, StrokeKind};
pub use text::{FontError, Fonts};
