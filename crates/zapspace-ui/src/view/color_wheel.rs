//! Picking any colour for an account: a wheel of every hue, paler towards the middle, and a
//! bar of brightness under it. The pointer is dragged over them; the code of the colour can
//! also be typed.
//!
//! Every colour an account takes is painted under its messages, its name and its letter, so
//! the wheel only gives colours that still read there (see [`crate::theme::legible`]):
//! the brightness moves to the nearest that does.

use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use zapspace_model::Rgb;

use crate::fonts;
use crate::theme::{Palette, account_color, legible, on_color};

/// The wheel, across.
const WHEEL: f32 = 150.0;
/// The bar of brightness, tall.
const BAR: f32 = 14.0;
/// The darkest the bar goes.
const DARKEST: f32 = 0.25;

/// A colour as hue (0 to 1, around the wheel), saturation and value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hsv {
    pub hue: f32,
    pub saturation: f32,
    pub value: f32,
}

impl Hsv {
    pub fn rgb(self) -> Rgb {
        let Hsv { hue, saturation, value } = self;
        let h = hue.rem_euclid(1.0) * 6.0;
        let c = value * saturation;
        let x = c * (1.0 - (h % 2.0 - 1.0).abs());
        let (r, g, b) = match h as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = value - c;
        let byte = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
        Rgb(byte(r), byte(g), byte(b))
    }

    pub fn of(rgb: Rgb) -> Self {
        let (r, g, b) = (f32::from(rgb.0) / 255.0, f32::from(rgb.1) / 255.0, f32::from(rgb.2) / 255.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let hue = if delta == 0.0 {
            0.0
        } else if max == r {
            ((g - b) / delta).rem_euclid(6.0) / 6.0
        } else if max == g {
            ((b - r) / delta + 2.0) / 6.0
        } else {
            ((r - g) / delta + 4.0) / 6.0
        };
        let saturation = if max == 0.0 { 0.0 } else { delta / max };
        Self { hue, saturation, value: max }
    }

    /// This colour, or the nearest that reads: first another brightness of the same hue
    /// and saturation, then a little less saturation (the deepest blues read at no
    /// brightness). `None` only if nothing of the hue does.
    pub fn fitted(self) -> Option<Self> {
        let reads = |hsv: &Self| legible(account_color(hsv.rgb()));
        if reads(&self) {
            return Some(self);
        }
        (0..=20).find_map(|less| {
            let saturation = self.saturation - less as f32 * 0.05;
            if saturation < 0.0 {
                return None;
            }
            (0..=100)
                .flat_map(|step| {
                    let step = step as f32 / 100.0;
                    [self.value - step, self.value + step]
                })
                .filter(|value| (DARKEST..=1.0).contains(value))
                .map(|value| Self { saturation, value, ..self })
                .find(reads)
        })
    }
}

/// The colour as the code people type: `#25D366`.
pub fn hex(rgb: Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
}

/// A typed code of a colour, with or without the `#`, of six digits or three.
pub fn parse_hex(text: &str) -> Option<Rgb> {
    let digits = text.trim().trim_start_matches('#');
    let wide: String = match digits.len() {
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 => digits.to_owned(),
        _ => return None,
    };
    let byte = |at: usize| u8::from_str_radix(wide.get(at..at + 2)?, 16).ok();
    Some(Rgb(byte(0)?, byte(2)?, byte(4)?))
}

/// The wheel that is open under the swatches, and what is being typed in its field.
#[derive(Default)]
pub struct Picker {
    open: bool,
    /// Kept apart from the colour, so that a grey keeps the hue it was dragged from.
    hsv: Option<Hsv>,
    code: String,
}

impl Picker {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.hsv = None;
    }

    /// Opens the wheel on `color`, or closes it.
    pub fn toggle(&mut self, color: Rgb) {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.hsv = Some(Hsv::of(color));
            self.code = hex(color);
        }
    }

    /// The swatch that opens the wheel: a ring of every hue around a plus.
    pub fn swatch(&mut self, ui: &mut Ui, palette: &Palette, color: Rgb) {
        let (rect, response) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Mais cores"));
        let center = rect.center();
        ring(ui.painter(), center, 9.0, 13.0, 1.0);
        let ink = if response.hovered() { palette.text } else { palette.weak };
        super::icons::draw(ui.painter(), center, 12.0, super::icons::Icon::Plus, ink);
        if self.open {
            ui.painter().circle_stroke(center, 16.5, Stroke::new(2.0, palette.text));
        }
        let response = response.on_hover_text("Mais cores").on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked() {
            self.toggle(color);
        }
    }

    /// The wheel, the bar and the field of the code, when open. Changes `color` as the
    /// pointer drags.
    pub fn show(&mut self, ui: &mut Ui, palette: &Palette, color: &mut Rgb) {
        if !self.open {
            return;
        }
        let code_id = ui.scope_id().with("color-wheel-code");
        let typing = ui.memory(|m| m.has_focus(code_id));
        let mut hsv = match self.hsv {
            Some(hsv) if hsv.rgb() == *color => hsv,
            // Chosen elsewhere (one of the swatches): the wheel follows it.
            _ => {
                if !typing {
                    self.code = hex(*color);
                }
                Hsv::of(*color)
            }
        };
        let mut moved = false;
        let frame = egui::Frame::new().fill(palette.raised).corner_radius(14).inner_margin(egui::Margin::same(14));
        frame.show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                moved |= wheel(ui, palette, &mut hsv);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.label(egui::RichText::new("Brilho").font(fonts::medium(12.5)).color(palette.weak));
                    moved |= bar(ui, palette, &mut hsv);
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("Código").font(fonts::medium(12.5)).color(palette.weak));
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.code)
                            .id(code_id)
                            .background_color(palette.panel)
                            .font(fonts::regular(14.0))
                            .desired_width(110.0)
                            .margin(vec2(10.0, 7.0))
                            .char_limit(7),
                    );
                    if field.changed()
                        && let Some(typed) = parse_hex(&self.code)
                        && let Some(fit) = Hsv::of(typed).fitted()
                    {
                        hsv = fit;
                        moved = true;
                    }
                    if field.lost_focus() {
                        self.code = hex(hsv.rgb());
                    }
                    ui.add_space(4.0);
                    preview(ui, palette, hsv.rgb());
                });
            });
        });
        if moved {
            if let Some(fit) = hsv.fitted() {
                hsv = fit;
            }
            *color = hsv.rgb();
            if !typing {
                self.code = hex(*color);
            }
        }
        self.hsv = Some(hsv);
    }
}

/// The wheel of hues and saturations at the brightness of `hsv`. Says whether it moved it.
fn wheel(ui: &mut Ui, palette: &Palette, hsv: &mut Hsv) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(WHEEL, WHEEL), Sense::click_and_drag());
    let center = rect.center();
    let radius = WHEEL / 2.0;
    disc(ui.painter(), center, radius, hsv.value);
    ui.painter().circle_stroke(center, radius, Stroke::new(1.0, palette.line));
    let mut moved = false;
    if let Some(pointer) = response.interact_pointer_pos()
        && (response.dragged() || response.clicked() || response.drag_started())
    {
        let offset = pointer - center;
        hsv.hue = (offset.y.atan2(offset.x) / std::f32::consts::TAU).rem_euclid(1.0);
        hsv.saturation = (offset.length() / radius).clamp(0.0, 1.0);
        moved = true;
    }
    // The knob: where the colour is, ringed so that it shows on any hue.
    let angle = hsv.hue * std::f32::consts::TAU;
    let knob = center + vec2(angle.cos(), angle.sin()) * hsv.saturation * radius;
    let fill = account_color(hsv.rgb());
    ui.painter().circle_filled(knob, 8.0, fill);
    ui.painter().circle_stroke(knob, 8.0, Stroke::new(2.5, Color32::WHITE));
    ui.painter().circle_stroke(knob, 9.5, Stroke::new(1.0, Color32::from_black_alpha(90)));
    response.on_hover_cursor(egui::CursorIcon::Crosshair);
    moved
}

/// The bar from dark to bright, for the hue and saturation of `hsv`. Says whether it moved it.
fn bar(ui: &mut Ui, palette: &Palette, hsv: &mut Hsv) -> bool {
    let width = ui.available_width().clamp(120.0, 200.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, BAR + 8.0), Sense::click_and_drag());
    let track = Rect::from_center_size(rect.center(), vec2(width - 12.0, BAR));
    let mut mesh = Mesh::default();
    let steps = 24;
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let value = DARKEST + (1.0 - DARKEST) * t;
        let shade = account_color(Hsv { value, ..*hsv }.rgb());
        let x = track.left() + track.width() * t;
        mesh.colored_vertex(pos2(x, track.top()), shade);
        mesh.colored_vertex(pos2(x, track.bottom()), shade);
        if step > 0 {
            let at = (step * 2) as u32;
            mesh.add_triangle(at - 2, at - 1, at);
            mesh.add_triangle(at - 1, at, at + 1);
        }
    }
    ui.painter().add(mesh);
    // The stretches whose colour would not read are veiled: the knob does not stay there.
    for step in 0..steps {
        let t = (step as f32 + 0.5) / steps as f32;
        let value = DARKEST + (1.0 - DARKEST) * t;
        if !legible(account_color(Hsv { value, ..*hsv }.rgb())) {
            let left = track.left() + track.width() * step as f32 / steps as f32;
            let piece =
                Rect::from_min_max(pos2(left, track.top()), pos2(left + track.width() / steps as f32, track.bottom()));
            ui.painter().rect_filled(piece, 0.0, palette.raised.gamma_multiply(0.78));
        }
    }
    ui.painter().rect_stroke(track, 0.0, Stroke::new(1.0, palette.line), egui::StrokeKind::Outside);
    let mut moved = false;
    if let Some(pointer) = response.interact_pointer_pos()
        && (response.dragged() || response.clicked() || response.drag_started())
    {
        let t = ((pointer.x - track.left()) / track.width()).clamp(0.0, 1.0);
        hsv.value = DARKEST + (1.0 - DARKEST) * t;
        moved = true;
    }
    let t = ((hsv.value - DARKEST) / (1.0 - DARKEST)).clamp(0.0, 1.0);
    let knob = pos2(track.left() + track.width() * t, track.center().y);
    ui.painter().circle_filled(knob, 8.0, account_color(hsv.rgb()));
    ui.painter().circle_stroke(knob, 8.0, Stroke::new(2.5, Color32::WHITE));
    ui.painter().circle_stroke(knob, 9.5, Stroke::new(1.0, Color32::from_black_alpha(90)));
    response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    moved
}

/// How the tile of the account will look: its colour with a letter on it.
fn preview(ui: &mut Ui, palette: &Palette, color: Rgb) {
    let (rect, _) = ui.allocate_exact_size(vec2(110.0, 34.0), Sense::hover());
    let fill = account_color(color);
    ui.painter().rect_filled(rect, 10.0, fill);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, hex(color), fonts::semibold(13.0), on_color(fill));
    ui.painter().rect_stroke(rect, 10.0, Stroke::new(1.0, palette.line), egui::StrokeKind::Outside);
}

/// A disc of every hue around and every saturation from the middle out, at `value`.
fn disc(painter: &egui::Painter, center: Pos2, radius: f32, value: f32) {
    let mut mesh = Mesh::default();
    let around = 96;
    let rings = 8;
    for ring in 0..=rings {
        let saturation = ring as f32 / rings as f32;
        for step in 0..around {
            let hue = step as f32 / around as f32;
            let angle = hue * std::f32::consts::TAU;
            let at = center + vec2(angle.cos(), angle.sin()) * radius * saturation;
            mesh.colored_vertex(at, account_color(Hsv { hue, saturation, value }.rgb()));
        }
    }
    for ring in 0..rings {
        for step in 0..around {
            let next = (step + 1) % around;
            let a = ring * around + step;
            let b = ring * around + next;
            let c = (ring + 1) * around + step;
            let d = (ring + 1) * around + next;
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(b, d, c);
        }
    }
    painter.add(mesh);
}

/// A ring of every hue, from `inner` to `outer`, at full brightness.
fn ring(painter: &egui::Painter, center: Pos2, inner: f32, outer: f32, value: f32) {
    let mut mesh = Mesh::default();
    let around = 48;
    for step in 0..around {
        let hue = step as f32 / around as f32;
        let angle = hue * std::f32::consts::TAU;
        let way = vec2(angle.cos(), angle.sin());
        let shade = account_color(Hsv { hue, saturation: 0.85, value }.rgb());
        mesh.colored_vertex(center + way * inner, shade);
        mesh.colored_vertex(center + way * outer, shade);
    }
    for step in 0..around {
        let next = (step + 1) % around;
        let (a, b, c, d) = (step * 2, step * 2 + 1, next * 2, next * 2 + 1);
        mesh.add_triangle(a, b, c);
        mesh.add_triangle(b, d, c);
    }
    painter.add(mesh);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_goes_to_hsv_and_back() {
        for rgb in [Rgb(0x25, 0xd3, 0x66), Rgb(0xff, 0x00, 0x00), Rgb(0x12, 0x34, 0x56), Rgb(0x80, 0x80, 0x80)] {
            assert_eq!(Hsv::of(rgb).rgb(), rgb);
        }
    }

    #[test]
    fn a_typed_code_is_read_with_or_without_its_sign() {
        assert_eq!(parse_hex("#25D366"), Some(Rgb(0x25, 0xd3, 0x66)));
        assert_eq!(parse_hex("25d366"), Some(Rgb(0x25, 0xd3, 0x66)));
        assert_eq!(parse_hex("#f0a"), Some(Rgb(0xff, 0x00, 0xaa)));
        assert_eq!(parse_hex("#25D36"), None);
        assert_eq!(parse_hex("verde"), None);
        assert_eq!(hex(Rgb(0x25, 0xd3, 0x66)), "#25D366");
    }

    #[test]
    fn every_hue_has_a_colour_that_reads_and_the_wheel_gives_only_those() {
        for step in 0..72 {
            let hue = step as f32 / 72.0;
            for saturation in [0.0, 0.3, 0.6, 1.0] {
                for value in [0.25, 0.5, 0.75, 1.0] {
                    let asked = Hsv { hue, saturation, value };
                    let fit = asked.fitted();
                    let fit = fit.unwrap_or_else(|| panic!("nothing reads for {asked:?}"));
                    assert!(legible(account_color(fit.rgb())), "{fit:?}");
                    assert!((fit.hue - hue).abs() < 1e-6, "the hue stays");
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn print_the_map() {
        for value in [0.25, 0.35, 0.45, 0.55, 0.65, 0.75, 0.85, 0.95, 1.0] {
            let mut line = format!("v{value:.2} ");
            for saturation in [0.0, 0.2, 0.4, 0.6, 0.8, 1.0] {
                for step in 0..12 {
                    let hue = step as f32 / 12.0;
                    let ok = legible(account_color(Hsv { hue, saturation, value }.rgb()));
                    line.push(if ok { '#' } else { '.' });
                }
                line.push(' ');
            }
            println!("{line}");
        }
    }
}
