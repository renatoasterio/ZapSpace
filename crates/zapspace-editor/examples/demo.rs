//! Draws every kind of annotation on a test picture and writes the result, to
//! see with your own eyes what the editor makes.
//!
//! ```text
//! cargo run --offline -p zapspace-editor --example demo -- <out.png> [picture | WIDTHxHEIGHT]
//! ```
//!
//! Without a picture (or with a size such as `3000x2000`) it makes up one (a colourful gradient with a patch of fine
//! checkers, to show the blur). A second file, `<out>-turned.png`, shows the
//! same drawings after a turn, a mirror and a crop.

use std::path::PathBuf;
use std::time::Instant;

use image::{DynamicImage, Rgb, RgbImage};
use zapspace_editor::{Align, Annotation, Color, Editor, Fonts, Orientation, Point, Rect, StrokeKind};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().ok_or("usage: demo <out.png> [picture | WIDTHxHEIGHT]")?);
    let picture = match args.next() {
        Some(size) if size.contains('x') && size.chars().all(|c| c.is_ascii_digit() || c == 'x') => {
            let (w, h) = size.split_once('x').ok_or("size is WIDTHxHEIGHT")?;
            made_up(w.parse()?, h.parse()?)
        }
        Some(path) => image::open(path)?,
        None => made_up(1600, 1200),
    };
    let fonts = system_font();
    if fonts.is_none() {
        eprintln!("no system font found: the text is left out");
    }

    let started = Instant::now();
    let (width, height) = (picture.width() as f32, picture.height() as f32);
    let mut editor = Editor::new(picture);
    let (w, h) = (width / 1600.0, height / 1200.0);
    let p = |x: f32, y: f32| Point::new(x * w, y * h);
    let thick = |value: f32| value * w.min(h);

    let wave: Vec<Point> =
        (0..=120).map(|i| p(100.0 + i as f32 * 6.0, 200.0 + (i as f32 * 0.25).sin() * 70.0)).collect();
    editor.add(Annotation::stroke(&wave, thick(10.0), Color::rgb(255, 59, 48), StrokeKind::Pen));
    let highlight = [p(120.0, 330.0), p(700.0, 340.0), p(720.0, 360.0)];
    editor.add(Annotation::stroke(&highlight, thick(46.0), Color::rgb(255, 214, 10), StrokeKind::Marker));
    editor.add(Annotation::Arrow {
        from: p(300.0, 900.0),
        to: p(640.0, 650.0),
        width: thick(10.0),
        color: Color::rgb(10, 132, 255),
    });
    editor.add(Annotation::Line {
        from: p(900.0, 560.0),
        to: p(1500.0, 620.0),
        width: thick(6.0),
        color: Color::WHITE,
    });
    let boxed = Rect::new(900.0 * w, 700.0 * h, 560.0 * w, 300.0 * h);
    editor.add(Annotation::Rectangle { rect: boxed, width: thick(8.0), color: Color::rgb(52, 199, 89), filled: false });
    let ring = Rect::new(1000.0 * w, 760.0 * h, 360.0 * w, 180.0 * h);
    editor.add(Annotation::Ellipse { rect: ring, width: thick(6.0), color: Color::rgb(191, 90, 242), filled: false });
    let disc = Rect::new(1180.0 * w, 790.0 * h, 220.0 * w, 120.0 * h);
    editor.add(Annotation::Ellipse { rect: disc, width: 1.0, color: Color::rgba(255, 255, 255, 140), filled: true });
    editor.add(Annotation::Text {
        text: "Reunião às 15h\nSala do segundo andar".into(),
        at: p(110.0, 440.0),
        size: thick(64.0),
        color: Color::WHITE,
        background: Some(Color::rgba(20, 20, 20, 210)),
        align: Align::Left,
        orientation: Orientation::default(),
    });
    editor.add(Annotation::blur(&[p(150.0, 1010.0), p(600.0, 1010.0), p(640.0, 1050.0)], thick(70.0)));
    let built = started.elapsed();

    let started = Instant::now();
    let full = editor.finish(fonts.as_ref());
    let sent = started.elapsed();
    full.save(&out)?;

    let started = Instant::now();
    let shown = editor.render(fonts.as_ref(), Some(1000), true);
    let preview = started.elapsed();

    editor.rotate_clockwise();
    editor.flip_horizontal();
    editor.set_crop(Some(Rect::new(80.0 * h, 120.0 * w, 700.0 * h, 1100.0 * w)));
    // Text added to the turned picture is laid so that it reads upright as shown.
    editor.add(Annotation::Text {
        text: "Escrito depois de virar".into(),
        at: editor.unit_to_source(Point::new(0.06, 0.45), true),
        size: thick(54.0),
        color: Color::rgb(255, 214, 10),
        background: Some(Color::rgba(20, 20, 20, 210)),
        align: Align::Left,
        orientation: editor.text_orientation(),
    });
    let turned = editor.finish(fonts.as_ref());
    let turned_path =
        out.with_file_name(format!("{}-turned.png", out.file_stem().and_then(|s| s.to_str()).unwrap_or("demo")));
    turned.save(&turned_path)?;

    println!("picture {}x{}: adding the drawings {built:?}", width as u32, height as u32);
    println!(
        "full size {}x{} in {sent:?}; preview {}x{} in {preview:?}",
        full.width(),
        full.height(),
        shown.width(),
        shown.height()
    );
    println!("turned, mirrored and cropped: {}x{}", turned.width(), turned.height());
    println!("{}\n{}", out.display(), turned_path.display());
    Ok(())
}

/// A gradient with a patch of coarse speckle for the blur to chew on.
fn made_up(width: u32, height: u32) -> DynamicImage {
    DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
        let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
        if (100..700).contains(&x) && (980..1080).contains(&y) {
            // Cells of 7 pixels, each with a brightness of its own: it looks like small print.
            let cell = (x / 7).wrapping_mul(2_654_435_761) ^ (y / 7).wrapping_mul(40_503);
            let shade = 30 + (cell >> 7) % 200;
            return Rgb([shade as u8, shade as u8, (shade as u8).saturating_add(20)]);
        }
        let r = (40.0 + 150.0 * u + 40.0 * (v * 9.0).sin()) as u8;
        let g = (90.0 + 110.0 * v) as u8;
        let b = (200.0 - 120.0 * u + 30.0 * (u * 12.0).cos()) as u8;
        Rgb([r, g, b])
    }))
}

fn system_font() -> Option<Fonts> {
    const CANDIDATES: &[&str] = &[
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Supplemental/Verdana.ttf",
        "/Library/Fonts/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    CANDIDATES.iter().find_map(|path| std::fs::read(path).ok()).and_then(|data| Fonts::from_bytes(data, 0).ok())
}
