//! The one menu of the window: the card that opens on a right click or under a button, and
//! the lines that go in it.
//!
//! Every menu is made of these pieces, so they all look the same: a raised card with round
//! corners and a soft shadow, an icon before each line, the line under the pointer lit up,
//! what cannot be undone in the colour of an alert. None of them is drawn with the stock
//! widgets of egui (`ui.button`, `ui.separator`, `Response::context_menu`).
//!
//! ```ignore
//! menu::context(&response, palette, menu::WIDE, |ui| {
//!     if menu::item(ui, palette, Icon::Pencil, "Editar…") {
//!         // what the line does
//!     }
//!     menu::rule(ui, palette);
//!     if menu::danger(ui, palette, Icon::Trash, "Remover…") {
//!         // what cannot be undone
//!     }
//! });
//! ```

use eframe::egui::{self, Align2, Color32, Response, Role, Sense, Ui, WidgetInfo, pos2, vec2};

use super::icons::{self, Icon};
use crate::fonts;
use crate::theme::{Palette, mix};

/// How wide a menu with long lines is: that of a chat, that of a message.
pub const WIDE: f32 = 264.0;
/// How wide a menu of a few short lines is.
pub const NARROW: f32 = 232.0;
/// How tall each line is.
const LINE: f32 = 36.0;
/// Where the icon of a line is centred, and where its words begin, from the left edge.
pub const ICON_AT: f32 = 21.0;
pub const WORDS_AT: f32 = 44.0;

/// The colour of the card: lifted from what is under it in the dark, white in the light.
pub fn fill(palette: &Palette) -> Color32 {
    if palette.dark { palette.raised } else { palette.panel }
}

/// The colour of an icon that is not an alert: between the weak words and the strong ones.
pub fn icon_ink(palette: &Palette) -> Color32 {
    mix(palette.weak, palette.text, 0.3)
}

/// The card a menu sits on: raised over the window, with a soft shadow.
fn frame(palette: &Palette) -> egui::Frame {
    let shadow = if palette.dark { 150 } else { 40 };
    egui::Frame::new()
        .fill(fill(palette))
        .stroke(egui::Stroke::new(1.0, palette.line))
        .corner_radius(14)
        .inner_margin(egui::Margin::same(6))
        .shadow(egui::Shadow { offset: [0, 10], blur: 28, spread: 0, color: Color32::from_black_alpha(shadow) })
}

/// What every menu sets before its lines: how wide it is, and how close they are.
fn begin(ui: &mut Ui, width: f32) {
    ui.set_width(width);
    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
}

/// The menu of `response` on a right click, `width` points wide. `add` puts the lines in it.
pub fn context(response: &Response, palette: &Palette, width: f32, add: impl FnOnce(&mut Ui)) {
    egui::Popup::context_menu(response).frame(frame(palette)).gap(4.0).show(|ui| {
        begin(ui, width);
        add(ui);
    });
}

/// The menu that opens when `response`, a button, is clicked, `width` points wide.
pub fn dropdown(response: &Response, palette: &Palette, width: f32, add: impl FnOnce(&mut Ui)) {
    egui::Popup::menu(response).frame(frame(palette)).gap(6.0).show(|ui| {
        begin(ui, width);
        add(ui);
    });
}

/// One thing the menu does: an icon and its words, lit up under the pointer.
pub fn item(ui: &mut Ui, palette: &Palette, icon: Icon, label: &str) -> bool {
    line(ui, palette, Some(icon), label, false, true)
}

/// The same, with the keys that do it without the menu written pale at the end of the line.
pub fn item_with_key(ui: &mut Ui, palette: &Palette, icon: Icon, label: &str, key: Option<&str>) -> bool {
    let right = ui.max_rect().right();
    let middle = ui.cursor().top() + LINE / 2.0;
    let clicked = line(ui, palette, Some(icon), label, false, true);
    if let Some(key) = key {
        ui.painter().text(pos2(right - 12.0, middle), Align2::RIGHT_CENTER, key, fonts::regular(12.0), palette.weak);
    }
    clicked
}

/// One thing the menu does that cannot be undone: the same line, in the colour of an alert.
pub fn danger(ui: &mut Ui, palette: &Palette, icon: Icon, label: &str) -> bool {
    line(ui, palette, Some(icon), label, true, true)
}

/// One of several things of which one is chosen: the chosen one has a tick where the icon goes.
/// One that is not `enabled` is pale and does nothing.
pub fn choice(ui: &mut Ui, palette: &Palette, label: &str, chosen: bool, enabled: bool) -> bool {
    line(ui, palette, chosen.then_some(Icon::Check), label, false, enabled)
}

fn line(ui: &mut Ui, palette: &Palette, icon: Option<Icon>, label: &str, destroys: bool, enabled: bool) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let (ink, icon_ink) = match (enabled, destroys) {
        (false, _) => (palette.weak, palette.weak),
        (true, true) => (palette.alert, palette.alert),
        (true, false) => (palette.text, icon_ink(palette)),
    };
    let painter = ui.painter();
    if enabled && response.hovered() {
        let fill = if destroys { palette.alert.gamma_multiply(0.14) } else { palette.hover };
        painter.rect_filled(rect, 9.0, fill);
    }
    if let Some(icon) = icon {
        icons::draw(painter, pos2(rect.left() + ICON_AT, rect.center().y), 17.0, icon, icon_ink);
    }
    painter.text(pos2(rect.left() + WORDS_AT, rect.center().y), Align2::LEFT_CENTER, label, fonts::regular(14.0), ink);
    if !enabled {
        return false;
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A thin line between the parts of the menu.
pub fn rule(ui: &mut Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    // The panel's own line is lost on the raised card: a shade of the words is used instead.
    let ink = mix(fill(palette), palette.text, 0.12);
    ui.painter().hline(rect.x_range().shrink(10.0), rect.center().y, egui::Stroke::new(1.0, ink));
}

/// Words that do nothing: what the lines under them are about, when a message was sent.
pub fn note(ui: &mut Ui, palette: &Palette, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        fonts::regular(12.0),
        palette.weak,
    );
}
