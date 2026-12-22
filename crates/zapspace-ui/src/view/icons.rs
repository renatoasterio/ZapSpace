//! The small pictures of the window, drawn by hand with lines and circles.
//!
//! They are painted rather than typed with symbol characters, so they look the
//! same whatever fonts the machine has, stay sharp at any size and weigh nothing.
//! Each one is drawn inside a square of `size` points around `center`.

use std::f32::consts::PI;

use eframe::egui::epaint::PathShape;
use eframe::egui::{Color32, Painter, Pos2, Shape, Stroke, pos2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Search,
    Plus,
    Close,
    /// A paper plane pointing right.
    Send,
    /// Two sliders: where the accounts are managed.
    Sliders,
    Pin,
    /// A bell with a stroke through it.
    Muted,
    /// A bell.
    Bell,
    /// Two sheets, one over the other: copy.
    Copy,
    /// A padlock.
    Lock,
    ChevronDown,
    ChevronUp,
    /// A disc half in light and half in shadow: the look of the window.
    Theme,
    ChevronRight,
    ChevronLeft,
    /// A paperclip: add a file to the message.
    Paperclip,
    /// A pencil: edit the picture.
    Pencil,
    /// A square note with a corner peeling off and a face on it: a sticker.
    Sticker,
    /// A page with a folded corner: a document.
    File,
    /// A triangle pointing right: a video.
    Play,
    /// A square: stop what is playing.
    Stop,
    /// A few bars of different heights: a sound.
    Wave,
    /// A microphone on its stand: record a voice note.
    Mic,
    /// A telephone handset.
    Phone,
    /// A film camera seen from the side: a call with pictures.
    Camera,
    /// A bin with its lid: throw the recording away.
    Trash,
    /// A circle with an exclamation mark.
    Warning,
    /// A frame with a sun and two hills: a picture.
    Photo,
    /// Two corners that cross: cut the picture.
    Crop,
    /// An arrow going round, clockwise: turn the picture.
    Rotate,
    /// A shape and its reflection: mirror the picture.
    Flip,
    /// A wide tip over a line: the highlighter.
    Marker,
    /// An arrow pointing up and to the right.
    Arrow,
    /// A straight line.
    Line,
    Square,
    Circle,
    /// The letter T.
    Text,
    /// A board of little squares: hide what is under it.
    Blur,
    /// An arrow that turns back, to the left.
    Undo,
    /// The same to the right.
    Redo,
    /// A tick: chosen.
    Check,
    /// A circle with an "i": what is known of something.
    Info,
    /// Two upright bars: hold what is running.
    Pause,
    /// A wheel with teeth: the settings.
    Gear,
    /// A head over its shoulders: a person, a contact.
    Person,
    /// A megaphone: a channel, where one writes and many read.
    Megaphone,
    /// A square head with two eyes and an antenna: a program that answers.
    Robot,
    /// An eye: how many saw a post; show what is hidden.
    Eye,
    /// An eye struck through: hide it again.
    EyeShut,
    /// A hash sign: a topic of a group, and a group whose talk is sorted into topics.
    Hash,
    /// A folder: where the account sorts its chats.
    Folder,
    /// An arrow going down into a tray: a newer version to bring.
    Download,
    /// Lines of writing, the last one short: what is said in a sound, written down.
    Transcript,
    /// Two links of a chain: a web address.
    Link,
    /// A heavy letter B: bold words.
    Bold,
    /// A leaning letter I: italic words.
    Italic,
    /// A letter S with a line through it: struck words.
    Strike,
    /// Two angle brackets: a piece of code.
    Code,
    /// Three dots, each with its line: a list.
    List,
    /// A 1 and a 2, each with its line: a numbered list.
    Numbered,
    /// A 1 inside a ring: what is seen a single time.
    Once,
}

/// Draws `icon` as a thing of its own in a layout, `size` points tall.
pub fn draw_at(ui: &mut eframe::egui::Ui, size: f32, icon: Icon, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(eframe::egui::vec2(size, size), eframe::egui::Sense::hover());
    draw(ui.painter(), rect.center(), size, icon, color);
}

/// Draws `icon` centred on `center`, `size` points tall.
pub fn draw(painter: &Painter, center: Pos2, size: f32, icon: Icon, color: Color32) {
    // A point of the icon, given in units of `size` from the centre.
    let at = |x: f32, y: f32| pos2(center.x + x * size, center.y + y * size);
    let stroke = Stroke::new((size * 0.095).clamp(1.4, 2.4), color);
    let line = |points: &[(f32, f32)]| {
        painter.add(PathShape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
    };
    let filled = |points: &[(f32, f32)]| {
        painter.add(Shape::convex_polygon(points.iter().map(|&(x, y)| at(x, y)).collect(), color, Stroke::NONE));
    };
    match icon {
        Icon::Search => {
            painter.circle_stroke(at(-0.08, -0.08), size * 0.31, stroke);
            line(&[(0.15, 0.15), (0.40, 0.40)]);
        }
        Icon::Check => {
            line(&[(-0.27, 0.03), (-0.08, 0.22), (0.28, -0.20)]);
        }
        Icon::Plus => {
            line(&[(-0.34, 0.0), (0.34, 0.0)]);
            line(&[(0.0, -0.34), (0.0, 0.34)]);
        }
        Icon::Close => {
            line(&[(-0.28, -0.28), (0.28, 0.28)]);
            line(&[(-0.28, 0.28), (0.28, -0.28)]);
        }
        Icon::Send => {
            // The plane is not convex, so it is two triangles that share the notch.
            filled(&[(0.46, 0.0), (-0.44, -0.38), (-0.22, 0.0)]);
            filled(&[(0.46, 0.0), (-0.22, 0.0), (-0.44, 0.38)]);
        }
        Icon::Sliders => {
            for (y, knob) in [(-0.19, 0.13), (0.19, -0.15)] {
                let radius = 0.115;
                line(&[(-0.40, y), (knob - radius, y)]);
                line(&[(knob + radius, y), (0.40, y)]);
                painter.circle_stroke(at(knob, y), size * radius, stroke);
            }
        }
        Icon::Pin => {
            // A pin seen from the side, leaning: the head, the body, the needle.
            filled(&[(0.10, -0.40), (0.40, -0.10), (0.20, 0.10), (-0.10, -0.20)]);
            line(&[(-0.04, -0.06), (-0.34, 0.34)]);
        }
        Icon::Copy => {
            line(&[(-0.10, -0.16), (0.36, -0.16), (0.36, 0.40), (-0.10, 0.40), (-0.10, -0.16)]);
            line(&[(-0.10, 0.18), (-0.36, 0.18), (-0.36, -0.40), (0.12, -0.40), (0.12, -0.16)]);
        }
        Icon::Lock => {
            line(&[(-0.30, -0.04), (0.30, -0.04), (0.30, 0.40), (-0.30, 0.40), (-0.30, -0.04)]);
            let mut shackle = vec![(-0.18, -0.04), (-0.18, -0.22)];
            shackle.extend(arc((0.0, -0.22), 0.18, -PI, 0.0));
            shackle.push((0.18, -0.04));
            line(&shackle);
        }
        Icon::Muted | Icon::Bell => {
            // The dome and the rim of a bell, then the stroke across it.
            let mut dome: Vec<(f32, f32)> = (0..=8)
                .map(|step| {
                    let angle = std::f32::consts::PI * (1.0 + step as f32 / 8.0);
                    (0.27 * angle.cos(), -0.08 + 0.27 * angle.sin())
                })
                .collect();
            dome.extend([(0.27, 0.22), (0.40, 0.30), (-0.40, 0.30), (-0.27, 0.22)]);
            dome.push(dome[0]);
            line(&dome);
            if icon == Icon::Muted {
                line(&[(-0.38, -0.34), (0.38, 0.40)]);
            }
        }
        Icon::ChevronRight => line(&[(-0.12, -0.30), (0.18, 0.0), (-0.12, 0.30)]),
        Icon::ChevronLeft => line(&[(0.12, -0.30), (-0.18, 0.0), (0.12, 0.30)]),
        Icon::ChevronDown => line(&[(-0.30, -0.12), (0.0, 0.18), (0.30, -0.12)]),
        Icon::Theme => {
            painter.circle_stroke(at(0.0, 0.0), size * 0.36, stroke);
            let half: Vec<(f32, f32)> = (0..=12)
                .map(|step| {
                    let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * step as f32 / 12.0;
                    (0.36 * angle.cos(), 0.36 * angle.sin())
                })
                .collect();
            filled(&half);
        }
        Icon::ChevronUp => line(&[(-0.30, 0.12), (0.0, -0.18), (0.30, 0.12)]),
        Icon::Paperclip => {
            // The wire of a clip with its three bends, standing up, then tilted.
            let mut wire = vec![(-0.06, -0.12), (-0.06, 0.26)];
            wire.extend(arc((0.04, 0.26), 0.10, PI, 0.0));
            wire.push((0.14, -0.30));
            wire.extend(arc((-0.03, -0.30), 0.17, 0.0, -PI));
            wire.push((-0.20, 0.30));
            wire.extend(arc((0.02, 0.30), 0.22, PI, 0.0));
            wire.push((0.24, -0.22));
            let tilt = 0.62_f32;
            let (sin, cos) = tilt.sin_cos();
            let tilted: Vec<(f32, f32)> = wire.iter().map(|&(x, y)| (x * cos - y * sin, x * sin + y * cos)).collect();
            line(&tilted);
        }
        Icon::Sticker => {
            // The note, with its bottom right corner cut where it peels.
            let mut note = vec![(0.36, 0.06), (0.36, -0.24)];
            note.extend(arc((0.24, -0.24), 0.12, 0.0, -PI / 2.0));
            note.push((-0.24, -0.36));
            note.extend(arc((-0.24, -0.24), 0.12, -PI / 2.0, -PI));
            note.push((-0.36, 0.24));
            note.extend(arc((-0.24, 0.24), 0.12, PI, PI / 2.0));
            note.push((0.06, 0.36));
            note.push((0.36, 0.06));
            line(&note);
            // The peel.
            line(&[(0.36, 0.06), (0.14, 0.06), (0.06, 0.14), (0.06, 0.36)]);
            // The face.
            painter.circle_filled(at(-0.15, -0.12), size * 0.045, color);
            painter.circle_filled(at(0.10, -0.12), size * 0.045, color);
            let mut smile = vec![(-0.17, 0.06)];
            smile.extend(arc((-0.05, 0.04), 0.12, PI * 0.9, PI * 0.25));
            line(&smile);
        }
        Icon::Pencil => {
            // Along the pencil, from the tip (t = 0) to the end; across it, w.
            let frame = |t: f32, w: f32| {
                let d = std::f32::consts::FRAC_1_SQRT_2;
                let (along, across) = ((d, -d), (d, d));
                (-0.34 + t * along.0 + w * across.0, 0.34 + t * along.1 + w * across.1)
            };
            filled(&[frame(0.0, 0.0), frame(0.17, -0.085), frame(0.17, 0.085)]);
            filled(&[frame(0.20, -0.085), frame(0.58, -0.085), frame(0.58, 0.085), frame(0.20, 0.085)]);
        }
        Icon::File => {
            line(&[(-0.24, -0.36), (0.06, -0.36), (0.26, -0.16), (0.26, 0.36), (-0.24, 0.36), (-0.24, -0.36)]);
            line(&[(0.06, -0.36), (0.06, -0.16), (0.26, -0.16)]);
        }
        Icon::Play => filled(&[(-0.20, -0.32), (0.34, 0.0), (-0.20, 0.32)]),
        Icon::Stop => filled(&[(-0.24, -0.24), (0.24, -0.24), (0.24, 0.24), (-0.24, 0.24)]),
        Icon::Wave => {
            for (x, half) in [(-0.36, 0.08), (-0.22, 0.20), (-0.08, 0.34), (0.06, 0.16), (0.20, 0.28), (0.34, 0.10)] {
                line(&[(x, -half), (x, half)]);
            }
        }
        Icon::Phone => line(&[
            (-0.34, -0.28),
            (-0.20, -0.38),
            (-0.06, -0.16),
            (-0.16, -0.06),
            (0.06, 0.16),
            (0.16, 0.06),
            (0.38, 0.20),
            (0.28, 0.34),
            (0.10, 0.36),
            (-0.18, 0.14),
            (-0.36, -0.10),
            (-0.34, -0.28),
        ]),
        Icon::Link => {
            // Each link is a rounded bar leaning to the right, one caught in the other.
            let lean = -PI / 4.0;
            let (along, across) = ((lean.cos(), lean.sin()), 0.13);
            for middle in [(-0.13, 0.13), (0.13, -0.13)] {
                let end = |side: f32| (middle.0 + side * 0.12 * along.0, middle.1 + side * 0.12 * along.1);
                let mut link = arc(end(1.0), across, lean - PI / 2.0, lean + PI / 2.0);
                link.extend(arc(end(-1.0), across, lean + PI / 2.0, lean + PI * 1.5));
                link.push(link[0]);
                line(&link);
            }
        }
        Icon::Bold => {
            // The stem twice, side by side, and the two bowls: a letter that weighs.
            let mut letter = vec![(-0.20, -0.34), (0.04, -0.34)];
            letter.extend(arc((0.04, -0.17), 0.17, -PI / 2.0, PI / 2.0));
            letter.push((-0.20, 0.0));
            line(&letter);
            let mut lower = vec![(-0.20, 0.0), (0.09, 0.0)];
            lower.extend(arc((0.09, 0.17), 0.17, -PI / 2.0, PI / 2.0));
            lower.push((-0.20, 0.34));
            line(&lower);
            line(&[(-0.20, -0.34), (-0.20, 0.34)]);
            line(&[(-0.12, -0.34), (-0.12, 0.34)]);
        }
        Icon::Italic => {
            line(&[(0.10, -0.34), (-0.10, 0.34)]);
            line(&[(-0.04, -0.34), (0.26, -0.34)]);
            line(&[(-0.26, 0.34), (0.04, 0.34)]);
        }
        Icon::Strike => {
            let mut letter = arc((0.0, -0.17), 0.17, -PI / 6.0, -PI * 1.5);
            letter.extend(arc((0.0, 0.17), 0.17, -PI / 2.0, PI * 5.0 / 6.0));
            line(&letter);
            line(&[(-0.38, 0.0), (0.38, 0.0)]);
        }
        Icon::Code => {
            line(&[(-0.14, -0.24), (-0.38, 0.0), (-0.14, 0.24)]);
            line(&[(0.14, -0.24), (0.38, 0.0), (0.14, 0.24)]);
        }
        Icon::List => {
            for y in [-0.26, 0.0, 0.26] {
                painter.circle_filled(at(-0.32, y), size * 0.055, color);
                line(&[(-0.12, y), (0.38, y)]);
            }
        }
        Icon::Numbered => {
            line(&[(-0.40, -0.27), (-0.31, -0.36), (-0.31, -0.06)]);
            line(&[(-0.42, 0.12), (-0.36, 0.06), (-0.28, 0.06), (-0.23, 0.13), (-0.42, 0.35), (-0.21, 0.35)]);
            line(&[(-0.04, -0.21), (0.38, -0.21)]);
            line(&[(-0.04, 0.21), (0.38, 0.21)]);
        }
        Icon::Once => {
            painter.circle_stroke(at(0.0, 0.0), size * 0.38, stroke);
            line(&[(-0.10, -0.08), (0.03, -0.19), (0.03, 0.19)]);
        }
        Icon::Download => {
            line(&[(0.0, -0.36), (0.0, 0.12)]);
            line(&[(-0.17, -0.04), (0.0, 0.13), (0.17, -0.04)]);
            line(&[(-0.34, 0.10), (-0.34, 0.32), (0.34, 0.32), (0.34, 0.10)]);
        }
        Icon::Transcript => {
            line(&[(-0.34, -0.26), (0.34, -0.26)]);
            line(&[(-0.34, 0.0), (0.34, 0.0)]);
            line(&[(-0.34, 0.26), (0.08, 0.26)]);
        }
        Icon::Megaphone => {
            let horn = [(-0.38, -0.10), (-0.16, -0.10), (0.26, -0.34), (0.26, 0.34), (-0.16, 0.10), (-0.38, 0.10)];
            line(&horn);
            line(&[horn[5], horn[0]]);
            line(&[(-0.26, 0.10), (-0.18, 0.36), (-0.04, 0.36), (-0.10, 0.14)]);
            line(&[(0.38, -0.10), (0.38, 0.10)]);
        }
        Icon::Robot => {
            line(&[(-0.30, -0.14), (0.30, -0.14), (0.30, 0.32), (-0.30, 0.32), (-0.30, -0.14)]);
            line(&[(0.0, -0.14), (0.0, -0.32)]);
            painter.circle_filled(at(0.0, -0.36), size * 0.05, color);
            painter.circle_filled(at(-0.13, 0.06), size * 0.055, color);
            painter.circle_filled(at(0.13, 0.06), size * 0.055, color);
            line(&[(-0.40, 0.02), (-0.40, 0.18)]);
            line(&[(0.40, 0.02), (0.40, 0.18)]);
        }
        Icon::Folder => line(&[
            (-0.38, -0.26),
            (-0.10, -0.26),
            (0.00, -0.14),
            (0.38, -0.14),
            (0.38, 0.30),
            (-0.38, 0.30),
            (-0.38, -0.26),
        ]),
        Icon::Hash => {
            line(&[(-0.08, -0.38), (-0.18, 0.38)]);
            line(&[(0.18, -0.38), (0.08, 0.38)]);
            line(&[(-0.34, -0.13), (0.38, -0.13)]);
            line(&[(-0.38, 0.13), (0.34, 0.13)]);
        }
        Icon::Eye => {
            let mut lid = arc((0.0, 0.26), 0.48, PI * 1.20, PI * 1.80);
            lid.extend(arc((0.0, -0.26), 0.48, PI * 0.20, PI * 0.80));
            lid.push(lid[0]);
            line(&lid);
            painter.circle_filled(at(0.0, 0.0), size * 0.09, color);
        }
        Icon::EyeShut => {
            let mut lid = arc((0.0, 0.26), 0.48, PI * 1.20, PI * 1.80);
            lid.extend(arc((0.0, -0.26), 0.48, PI * 0.20, PI * 0.80));
            lid.push(lid[0]);
            line(&lid);
            painter.circle_filled(at(0.0, 0.0), size * 0.09, color);
            line(&[(-0.40, -0.40), (0.40, 0.40)]);
        }
        Icon::Camera => {
            line(&[(-0.40, -0.24), (0.12, -0.24), (0.12, 0.24), (-0.40, 0.24), (-0.40, -0.24)]);
            line(&[(0.12, -0.06), (0.40, -0.22), (0.40, 0.22), (0.12, 0.06)]);
        }
        Icon::Mic => {
            // The capsule, the cradle under it and the stand.
            let mut capsule = vec![(-0.12, -0.02), (-0.12, -0.28)];
            capsule.extend(arc((0.0, -0.28), 0.12, -PI, 0.0));
            capsule.push((0.12, -0.02));
            capsule.extend(arc((0.0, -0.02), 0.12, 0.0, PI));
            line(&capsule);
            let mut cradle = vec![(0.25, -0.04)];
            cradle.extend(arc((0.0, -0.04), 0.25, 0.0, PI));
            line(&cradle);
            line(&[(0.0, 0.21), (0.0, 0.38)]);
            line(&[(-0.13, 0.38), (0.13, 0.38)]);
        }
        Icon::Trash => {
            line(&[(-0.34, -0.24), (0.34, -0.24)]);
            line(&[(-0.11, -0.24), (-0.11, -0.36), (0.11, -0.36), (0.11, -0.24)]);
            line(&[(-0.26, -0.24), (-0.21, 0.38), (0.21, 0.38), (0.26, -0.24)]);
            line(&[(-0.08, -0.08), (-0.08, 0.22)]);
            line(&[(0.08, -0.08), (0.08, 0.22)]);
        }
        Icon::Warning => {
            painter.circle_stroke(at(0.0, 0.0), size * 0.38, stroke);
            line(&[(0.0, -0.18), (0.0, 0.05)]);
            line(&[(0.0, 0.17), (0.0, 0.18)]);
        }
        Icon::Pause => {
            for x in [-0.14, 0.14] {
                filled(&[(x - 0.075, -0.28), (x + 0.075, -0.28), (x + 0.075, 0.28), (x - 0.075, 0.28)]);
            }
        }
        Icon::Gear => {
            painter.circle_stroke(at(0.0, 0.0), size * 0.27, stroke);
            painter.circle_stroke(at(0.0, 0.0), size * 0.09, stroke);
            for tooth in 0..8 {
                let (sin, cos) = (tooth as f32 * PI / 4.0).sin_cos();
                line(&[(0.29 * cos, 0.29 * sin), (0.41 * cos, 0.41 * sin)]);
            }
        }
        Icon::Person => {
            painter.circle_stroke(at(0.0, -0.17), size * 0.17, stroke);
            let mut shoulders = vec![(-0.34, 0.38)];
            shoulders.extend(arc((0.0, 0.38), 0.34, -PI, 0.0));
            line(&shoulders);
        }
        Icon::Info => {
            painter.circle_stroke(at(0.0, 0.0), size * 0.38, stroke);
            line(&[(0.0, -0.04), (0.0, 0.18)]);
            painter.circle_filled(at(0.0, -0.17), stroke.width * 0.75, color);
        }
        Icon::Photo => {
            line(&[(-0.38, -0.28), (0.38, -0.28), (0.38, 0.28), (-0.38, 0.28), (-0.38, -0.28)]);
            painter.circle_filled(at(-0.16, -0.10), size * 0.06, color);
            line(&[(-0.38, 0.22), (-0.10, 0.0), (0.06, 0.14), (0.20, -0.02), (0.38, 0.20)]);
        }
        Icon::Crop => {
            line(&[(-0.22, -0.42), (-0.22, 0.22), (0.42, 0.22)]);
            line(&[(-0.42, -0.22), (0.22, -0.22), (0.22, 0.42)]);
        }
        Icon::Rotate => {
            // Most of a circle, clockwise from the left, and a head where it ends.
            let (radius, from, to) = (0.30, PI * 0.95, PI * 2.30);
            let middle = (from + to) / 2.0;
            let mut ring = vec![(radius * from.cos(), radius * from.sin())];
            ring.extend(arc((0.0, 0.0), radius, from, middle));
            ring.extend(arc((0.0, 0.0), radius, middle, to));
            line(&ring);
            let (sin, cos) = to.sin_cos();
            let end = (radius * cos, radius * sin);
            filled(&[
                (end.0 - sin * 0.17, end.1 + cos * 0.17),
                (end.0 + cos * 0.13, end.1 + sin * 0.13),
                (end.0 - cos * 0.13, end.1 - sin * 0.13),
            ]);
        }
        Icon::Flip => {
            line(&[(0.0, -0.42), (0.0, 0.42)]);
            line(&[(-0.12, -0.26), (-0.12, 0.26), (-0.42, 0.26), (-0.12, -0.26)]);
            filled(&[(0.12, -0.26), (0.12, 0.26), (0.42, 0.26)]);
        }
        Icon::Marker => {
            filled(&[(-0.30, 0.06), (0.10, -0.34), (0.32, -0.12), (-0.08, 0.28)]);
            line(&[(-0.36, 0.40), (0.36, 0.40)]);
        }
        Icon::Arrow => {
            line(&[(-0.34, 0.34), (0.30, -0.30)]);
            line(&[(0.0, -0.34), (0.34, -0.34), (0.34, 0.0)]);
        }
        Icon::Line => line(&[(-0.34, 0.34), (0.34, -0.34)]),
        Icon::Square => line(&[(-0.32, -0.26), (0.32, -0.26), (0.32, 0.26), (-0.32, 0.26), (-0.32, -0.26)]),
        Icon::Circle => {
            painter.circle_stroke(at(0.0, 0.0), size * 0.33, stroke);
        }
        Icon::Text => {
            line(&[(-0.28, -0.32), (0.28, -0.32)]);
            line(&[(0.0, -0.32), (0.0, 0.34)]);
            line(&[(-0.12, 0.34), (0.12, 0.34)]);
        }
        Icon::Blur => {
            for row in 0..3 {
                for column in 0..3 {
                    if (row + column) % 2 == 0 {
                        let (x, y) = (-0.26 + 0.26 * column as f32, -0.26 + 0.26 * row as f32);
                        filled(&[
                            (x - 0.10, y - 0.10),
                            (x + 0.10, y - 0.10),
                            (x + 0.10, y + 0.10),
                            (x - 0.10, y + 0.10),
                        ]);
                    }
                }
            }
        }
        Icon::Undo | Icon::Redo => {
            // Drawn pointing left; the other one is its reflection.
            let side = if icon == Icon::Undo { 1.0 } else { -1.0 };
            let mut bend = vec![(-0.34, -0.10), (0.10, -0.10)];
            bend.extend(arc((0.10, 0.11), 0.21, -PI / 2.0, PI / 2.0));
            bend.push((-0.16, 0.32));
            let turned: Vec<(f32, f32)> = bend.iter().map(|&(x, y)| (x * side, y)).collect();
            line(&turned);
            line(&[(-0.16 * side, -0.28), (-0.34 * side, -0.10), (-0.16 * side, 0.08)]);
        }
    }
}

/// Points along a circle of `radius` around `center`, from angle `from` to angle `to` (radians; the
/// screen's y axis points down, so `PI / 2` is the bottom).
fn arc(center: (f32, f32), radius: f32, from: f32, to: f32) -> Vec<(f32, f32)> {
    const STEPS: usize = 8;
    (1..=STEPS)
        .map(|step| {
            let angle = from + (to - from) * step as f32 / STEPS as f32;
            (center.0 + radius * angle.cos(), center.1 + radius * angle.sin())
        })
        .collect()
}
