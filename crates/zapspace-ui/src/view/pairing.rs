//! Linking an account to a phone: the QR code to scan, or the code to type.
//!
//! The user does this with their own phone. Nothing here is automatic: the
//! account only connects to WhatsApp when it is added or asked to start.

use eframe::egui::{self, Align2, Color32, Painter, Rect, Sense, Ui, pos2, vec2};
use qrcode::{Color as QrColor, QrCode};
use zapspace_model::{LinkState, PairingPrompt};

use super::paint;
use crate::fonts;
use crate::format;
use crate::state::Model;
use crate::theme::{Palette, account_color, mix, on_color};

/// The widest the steps and the code get, however wide the window is.
const COLUMN: f32 = 440.0;

/// The modules of the last QR code, so that it is built when WhatsApp rotates
/// it (every few seconds at most) and not on every frame.
#[derive(Default)]
pub struct QrCache {
    data: String,
    modules: Vec<bool>,
    width: usize,
}

impl QrCache {
    fn get(&mut self, data: &str) -> Option<(&[bool], usize)> {
        if self.data != data {
            let code = QrCode::new(data.as_bytes()).ok()?;
            self.width = code.width();
            self.modules = code.to_colors().into_iter().map(|color| color == QrColor::Dark).collect();
            self.data = data.to_owned();
        }
        Some((&self.modules, self.width))
    }
}

/// Whether the account on screen is waiting to be linked, so that this screen replaces the conversation.
pub fn applies(model: &Model) -> bool {
    model.scope_tab().is_some_and(|tab| matches!(tab.link, LinkState::Pairing(_) | LinkState::NotLinked))
}

pub fn show(ui: &mut Ui, model: &Model, cache: &mut QrCache) {
    let palette = Palette::of_ui(ui);
    let Some(tab) = model.scope_tab() else {
        return;
    };
    let account = account_color(tab.profile.color);
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, palette.canvas);

    let center_x = rect.center().x;
    let column = (rect.width() - 48.0).clamp(220.0, COLUMN);
    let mut y = (rect.top() + 34.0).max(rect.center().y - 290.0);

    // Whose number this is: the tile, and the name in the title.
    let mark = Rect::from_center_size(pos2(center_x, y + 22.0), vec2(44.0, 44.0));
    paint::tile(&painter, mark, 14.0, account, &format::first_letter(&tab.profile.label), on_color(account));
    y += 62.0;
    painter.text(
        pos2(center_x, y),
        Align2::CENTER_CENTER,
        format!("Vincular \"{}\"", tab.profile.label),
        fonts::bold(24.0),
        palette.text,
    );
    y += 34.0;

    match &tab.link {
        LinkState::Pairing(PairingPrompt::Qr(data)) => {
            y = steps(
                &painter,
                &palette,
                account,
                center_x,
                y,
                column,
                &[
                    "Abra o WhatsApp no celular deste número.",
                    "Toque em Configurações, depois em Aparelhos conectados, depois em Conectar um aparelho.",
                    "Aponte a câmera do celular para este código.",
                ],
            );
            y += 18.0;
            let size = 296.0_f32.min((rect.bottom() - y - 64.0).max(160.0));
            let qr_rect = Rect::from_center_size(pos2(center_x, y + size / 2.0), vec2(size, size));
            // A soft shadow, so that the white card sits on the canvas instead of cutting a hole in it.
            let shadow = egui::Shadow {
                offset: [0, 10],
                blur: 32,
                spread: 0,
                color: Color32::from_black_alpha(if palette.dark { 130 } else { 36 }),
            };
            painter.add(shadow.as_shape(qr_rect, 16.0));
            match cache.get(data) {
                Some((modules, width)) => paint::qr(&painter, qr_rect, modules, width),
                None => {
                    painter.text(
                        qr_rect.center(),
                        Align2::CENTER_CENTER,
                        "Não foi possível desenhar o código.",
                        fonts::regular(13.0),
                        palette.weak,
                    );
                }
            }
            y = qr_rect.bottom() + 18.0;
            let note = fonts::regular(12.0);
            y += paint::centered(
                &painter,
                center_x,
                y,
                "O código muda sozinho a cada poucos segundos.",
                note.clone(),
                palette.weak,
                column,
            );
            paint::centered(
                &painter,
                center_x,
                y + 2.0,
                "Este aplicativo não é o WhatsApp oficial.",
                note,
                palette.weak,
                column,
            );
        }
        LinkState::Pairing(PairingPrompt::Code(code)) => {
            y = steps(
                &painter,
                &palette,
                account,
                center_x,
                y,
                column,
                &[
                    "Abra o WhatsApp no celular deste número.",
                    "Toque em Configurações, Aparelhos conectados, Conectar um aparelho.",
                    "Escolha \"Conectar com número de telefone\" e digite o código abaixo.",
                ],
            );
            y += 34.0;
            let spaced: String = code.chars().flat_map(|ch| [ch, ' ']).collect();
            let galley =
                painter.layout_no_wrap(spaced.trim_end().to_owned(), egui::FontId::monospace(36.0), palette.text);
            let box_rect = Rect::from_center_size(pos2(center_x, y + 30.0), galley.size() + vec2(64.0, 40.0));
            painter.rect_filled(box_rect, 16.0, palette.raised);
            painter.galley(box_rect.center() - galley.size() / 2.0, galley, palette.text);
        }
        _ => {
            // Not linked and not asking to be: a button to start.
            paint::centered(
                &painter,
                center_x,
                y - 6.0,
                "Esta conta ainda não está vinculada a um celular.",
                fonts::regular(14.0),
                palette.weak,
                column,
            );
            let button_rect = Rect::from_center_size(pos2(center_x, y + 62.0), vec2(200.0, 42.0));
            let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button_rect));
            let button = egui::Button::new(
                egui::RichText::new("Vincular agora").font(fonts::semibold(14.5)).color(on_color(account)),
            )
            .fill(account)
            .corner_radius(21)
            .min_size(button_rect.size());
            if button_ui.add(button).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                tab.handle.start(None);
            }
        }
    }
}

/// The instructions, numbered because they are a sequence: a disc with the number, then the sentence.
/// Returns the height reached.
fn steps(
    painter: &Painter,
    palette: &Palette,
    account: Color32,
    center_x: f32,
    mut y: f32,
    column: f32,
    steps: &[&str],
) -> f32 {
    let left = center_x - column / 2.0;
    for (index, step) in steps.iter().enumerate() {
        let galley = painter.layout(step.to_string(), fonts::regular(13.5), palette.text, column - 38.0);
        let height = galley.size().y.max(24.0);
        let disc = pos2(left + 12.0, y + 12.0);
        painter.circle_filled(disc, 12.0, mix(palette.canvas, account, if palette.dark { 0.30 } else { 0.22 }));
        painter.text(
            disc,
            Align2::CENTER_CENTER,
            (index + 1).to_string(),
            fonts::semibold(12.5),
            palette.chip_text(account),
        );
        painter.galley(pos2(left + 38.0, y + (height - galley.size().y) / 2.0), galley, palette.text);
        y += height + 10.0;
    }
    y
}
