//! What only some services put in a conversation: words dressed by the service, the
//! buttons and the keyboard of a program, the sponsored message of a channel, and what
//! stands in the place of the box where the account cannot simply write.
//!
//! Each piece is drawn here and says what the user did; the conversation decides what
//! comes of it.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Color32, CornerRadius, Galley, Margin, Painter, Pos2, Rect, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2,
};
use zapspace_model::{Button, ButtonAction, Span};
use zapspace_wa::{BotCommand, Sponsored};

use super::icons::{self, Icon};
use super::paint;
use crate::dress::{self, Tap};
use crate::fonts;
use crate::state::{Instead, Model, ONLY_IN_TELEGRAM, OlderLine};
use crate::theme::{Palette, mix, on_color};

// ---------------------------------------------------------------------------
// Dressed words
// ---------------------------------------------------------------------------

/// A text with what the service said of its stretches, ready to be laid out.
pub struct Dressed {
    pub job: egui::text::LayoutJob,
    /// What a click does, by the letters it is on.
    pub taps: Vec<(Range<usize>, Tap)>,
    /// The letters that are somebody else's words, set apart with a bar.
    pub quotes: Vec<Range<usize>>,
}

/// Lays `text` out as its spans say. `revealed`: what is hidden until clicked is shown.
pub fn dressed(text: &str, spans: &[Span], revealed: bool, size: f32, width: f32, palette: &Palette) -> Dressed {
    dressed_pointing(text, spans, &[], revealed, size, width, palette)
}

/// The same, with the stretches (in bytes) where the text points at somebody of the chat,
/// which stand out as a name does.
pub fn dressed_pointing(
    text: &str,
    spans: &[Span],
    pointed: &[Range<usize>],
    revealed: bool,
    size: f32,
    width: f32,
    palette: &Palette,
) -> Dressed {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    let (mut taps, mut quotes) = (Vec::new(), Vec::<Range<usize>>::new());
    for piece in dress::pieces_pointing(text, spans, pointed) {
        let look = &piece.look;
        let hidden = look.spoiler && !revealed;
        let font = match (look.mono, look.bold) {
            (true, _) => fonts::mono(size - 1.0),
            (false, true) => fonts::bold(size),
            (false, false) => fonts::regular(size),
        };
        let tap = if hidden { Some(Tap::Reveal) } else { look.tap.clone().filter(|tap| *tap != Tap::Reveal) };
        let ink = if tap.is_some() || look.pointed { palette.link() } else { palette.text };
        let mut format = egui::TextFormat::simple(font, ink);
        format.italics = look.italic;
        if look.underline || matches!(tap, Some(Tap::Open { .. })) {
            format.underline = Stroke::new(1.0, ink);
        }
        if look.strike {
            format.strikethrough = Stroke::new(1.0, ink);
        }
        if look.mono {
            format.background = palette.text.gamma_multiply(0.09);
        }
        if look.quote {
            format.background = palette.link().gamma_multiply(0.10);
        }
        if look.pointed {
            format.background = palette.link().gamma_multiply(0.16);
        }
        if hidden {
            // The same ink over and under: the room the words take is there, the words are not.
            let cover = mix(palette.incoming, palette.weak, 0.75);
            format.color = cover;
            format.background = cover;
            format.underline = Stroke::NONE;
            format.strikethrough = Stroke::NONE;
        }
        job.append(&text[piece.bytes.clone()], 0.0, format);
        if let Some(tap) = tap {
            taps.push((piece.chars.clone(), tap));
        }
        if look.quote {
            match quotes.last_mut() {
                Some(last) if last.end == piece.chars.start => last.end = piece.chars.end,
                _ => quotes.push(piece.chars.clone()),
            }
        }
    }
    Dressed { job, taps, quotes }
}

/// What a click at `at` (from the text's corner) does, if it is on something to click.
pub fn tap_at<'t>(body: &Galley, taps: &'t [(Range<usize>, Tap)], at: egui::Vec2) -> Option<&'t Tap> {
    if taps.is_empty() {
        return None;
    }
    // Past the end of a line there is no letter, though the nearest one is the line's last.
    let row = body.rows.iter().find(|row| row.rect().y_range().contains(at.y))?;
    if !row.rect().x_range().contains(at.x) {
        return None;
    }
    let index = body.cursor_from_pos(at).index.0;
    taps.iter().find(|(chars, _)| chars.start <= index && index <= chars.end).map(|(_, tap)| tap)
}

/// What the pointer says over something to click in a text.
pub fn tap_hint(tap: &Tap) -> String {
    match tap {
        Tap::Open { url, .. } => url.clone(),
        Tap::Mention(name) => format!("Conversar com {name}"),
        Tap::Command(command) => format!("Enviar {command}"),
        Tap::Reveal => "Mostrar o que está escondido".to_owned(),
    }
}

/// The bar beside the lines of a text that are somebody else's words. `at` is the text's corner.
pub fn quote_bars(painter: &Painter, at: Pos2, body: &Galley, quotes: &[Range<usize>], palette: &Palette) {
    if quotes.is_empty() {
        return;
    }
    let mut letter = 0;
    for row in &body.rows {
        let end = letter + row.char_count_excluding_newline().0;
        if quotes.iter().any(|quote| quote.start < end.max(letter + 1) && letter < quote.end) {
            let rect = row.rect();
            let bar = Rect::from_min_max(pos2(at.x - 7.0, at.y + rect.top()), pos2(at.x - 4.0, at.y + rect.bottom()));
            painter.rect_filled(bar, 1.5, palette.link());
        }
        letter += row.char_count_including_newline().0;
    }
}

// ---------------------------------------------------------------------------
// The buttons under a message of a program
// ---------------------------------------------------------------------------

const BUTTON_HEIGHT: f32 = 34.0;
const BUTTON_GAP: f32 = 4.0;
/// A message with buttons is at least this wide, so that their words fit.
pub const BUTTONS_WIDTH: f32 = 280.0;

/// The room the buttons of a message take under its bubble.
pub fn buttons_height(rows: &[Vec<Button>]) -> f32 {
    let rows = rows.iter().filter(|row| !row.is_empty()).count();
    if rows == 0 { 0.0 } else { rows as f32 * (BUTTON_HEIGHT + BUTTON_GAP) + 2.0 }
}

/// One button the size of its cell. Returns whether it was clicked.
#[allow(clippy::too_many_arguments)]
fn button(
    ui: &Ui,
    palette: &Palette,
    rect: Rect,
    id: egui::Id,
    text: &str,
    action: &ButtonAction,
    waiting: bool,
    fill: Color32,
) -> bool {
    let dead = matches!(action, ButtonAction::Unsupported);
    let response = ui.interact(rect, id, if dead { Sense::hover() } else { Sense::click() });
    response.widget_info(|| WidgetInfo::labeled(Role::Button, !dead, text));
    let painter = ui.painter();
    let lit = !dead && !waiting && response.hovered();
    painter.rect_filled(rect, 9.0, if lit { mix(fill, palette.text, 0.10) } else { fill });
    painter.rect_stroke(rect, 9.0, Stroke::new(1.0, palette.line), egui::StrokeKind::Inside);
    let ink = if dead { palette.weak.gamma_multiply(0.7) } else { palette.text };
    if waiting {
        egui::Spinner::new().color(palette.weak).paint_at(ui, Rect::from_center_size(rect.center(), vec2(16.0, 16.0)));
    } else {
        let room = rect.width() - 28.0;
        let galley = paint::ellipsis_galley(painter, text, fonts::medium(13.0), ink, room);
        painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
    }
    if matches!(action, ButtonAction::Url(_)) {
        icons::draw(painter, pos2(rect.right() - 11.0, rect.top() + 11.0), 9.0, Icon::Arrow, palette.weak);
    }
    let response = match action {
        ButtonAction::Unsupported => response.on_hover_text(ONLY_IN_TELEGRAM),
        ButtonAction::Url(url) => response.on_hover_text(url.as_str()).on_hover_cursor(egui::CursorIcon::PointingHand),
        _ => response.on_hover_cursor(egui::CursorIcon::PointingHand),
    };
    !waiting && response.clicked()
}

/// The buttons of a message, in rows under its bubble from `origin`, `width` wide.
/// `waits` says whether a button with these bytes waits for the program's answer.
/// Returns the row and the column of the one that was clicked.
pub fn buttons(
    ui: &Ui,
    palette: &Palette,
    origin: Pos2,
    width: f32,
    seq: i64,
    rows: &[Vec<Button>],
    waits: impl Fn(&[u8]) -> bool,
) -> Option<(usize, usize)> {
    let mut clicked = None;
    let mut top = origin.y + BUTTON_GAP;
    let fill = mix(palette.incoming, palette.canvas, 0.25);
    for (row_index, row) in rows.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        let cell = (width - BUTTON_GAP * (row.len() - 1) as f32) / row.len() as f32;
        for (column, item) in row.iter().enumerate() {
            let left = origin.x + column as f32 * (cell + BUTTON_GAP);
            let rect = Rect::from_min_size(pos2(left, top), vec2(cell, BUTTON_HEIGHT));
            let waiting = matches!(&item.action, ButtonAction::Callback(data) if waits(data));
            let id = ui.make_persistent_id(("message-button", seq, row_index, column));
            if button(ui, palette, rect, id, &item.text, &item.action, waiting, fill) {
                clicked = Some((row_index, column));
            }
        }
        top += BUTTON_HEIGHT + BUTTON_GAP;
    }
    clicked
}

// ---------------------------------------------------------------------------
// The keyboard of ready answers, over the box
// ---------------------------------------------------------------------------

/// The keyboard of ready answers a program put on show. Returns the words of the one clicked.
pub fn keyboard(ui: &mut Ui, palette: &Palette, rows: &[Vec<Button>]) -> Option<String> {
    let mut said = None;
    let lines = rows.iter().filter(|row| !row.is_empty()).count() as f32;
    let tall = lines * (BUTTON_HEIGHT + BUTTON_GAP);
    // As tall as its keys, up to four rows of them: past that it scrolls.
    let shown = tall.min(4.0 * (BUTTON_HEIGHT + BUTTON_GAP));
    egui::Panel::bottom("reply_keyboard")
        .exact_size(shown + 12.0)
        .frame(egui::Frame::new().fill(palette.canvas).inner_margin(Margin { left: 20, right: 20, top: 6, bottom: 0 }))
        .show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(shown).auto_shrink([false, false]).show(ui, |ui| {
                let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), tall), Sense::hover());
                let mut top = area.top();
                for (row_index, row) in rows.iter().filter(|row| !row.is_empty()).enumerate() {
                    let cell = (area.width() - BUTTON_GAP * (row.len() - 1) as f32) / row.len() as f32;
                    for (column, item) in row.iter().enumerate() {
                        let left = area.left() + column as f32 * (cell + BUTTON_GAP);
                        let rect = Rect::from_min_size(pos2(left, top), vec2(cell, BUTTON_HEIGHT));
                        let id = ui.make_persistent_id(("keyboard-button", row_index, column));
                        // A key of this keyboard only ever says its own words.
                        if button(ui, palette, rect, id, &item.text, &ButtonAction::Say, false, palette.raised) {
                            said = Some(item.text.clone());
                        }
                    }
                    top += BUTTON_HEIGHT + BUTTON_GAP;
                }
            });
        });
    said
}

// ---------------------------------------------------------------------------
// The commands of a program, while a "/" is being written
// ---------------------------------------------------------------------------

/// How many commands the list shows at once.
pub const COMMANDS_MOST: usize = 6;

/// The list of commands over the box (`pill`). `chosen` is the one the keys are on.
/// Returns where the list is and the place of the command that was clicked.
pub fn command_list(
    ui: &Ui,
    palette: &Palette,
    accent: Color32,
    pill: Rect,
    commands: &[BotCommand],
    chosen: &mut usize,
) -> (Rect, Option<usize>) {
    const LINE: f32 = 38.0;
    let shown = &commands[..commands.len().min(COMMANDS_MOST)];
    let size = vec2(pill.width().min(420.0), shown.len() as f32 * LINE + 12.0);
    let rect = Rect::from_min_size(pos2(pill.left(), pill.top() - size.y - 8.0), size);
    let mut clicked = None;
    egui::Area::new(egui::Id::unique("command-list")).order(egui::Order::Foreground).fixed_pos(rect.min).show(
        ui.ctx(),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect.expand(1.0), 13.0, palette.line);
            painter.rect_filled(rect, 12.0, palette.panel);
            for (index, command) in shown.iter().enumerate() {
                let line = Rect::from_min_size(
                    pos2(rect.left() + 6.0, rect.top() + 6.0 + index as f32 * LINE),
                    vec2(size.x - 12.0, LINE),
                );
                let response = ui.interact(line, egui::Id::unique(("command-line", index)), Sense::click());
                let words = crate::service::command_words(command);
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &words));
                if response.hovered() && ui.input(|input| input.pointer.delta() != egui::Vec2::ZERO) {
                    *chosen = index;
                }
                if index == *chosen {
                    painter.rect_filled(line, 9.0, palette.chip_fill(accent));
                }
                let name = painter.layout_no_wrap(words, fonts::medium(14.0), palette.link());
                let name_width = name.size().x;
                painter.galley(pos2(line.left() + 12.0, line.center().y - name.size().y / 2.0), name, palette.link());
                paint::ellipsized(
                    painter,
                    pos2(line.left() + 24.0 + name_width, line.center().y),
                    &command.description,
                    fonts::regular(13.0),
                    palette.weak,
                    (line.width() - 36.0 - name_width).max(0.0),
                );
                if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    clicked = Some(index);
                }
            }
        },
    );
    (rect, clicked)
}

// ---------------------------------------------------------------------------
// In the place of the box
// ---------------------------------------------------------------------------

/// What stands where the box would be. Returns whether its button was clicked.
pub fn instead_bar(ui: &mut Ui, palette: &Palette, accent: Color32, instead: Instead) -> bool {
    let mut clicked = false;
    egui::Panel::bottom("composer_instead")
        .frame(egui::Frame::new().fill(palette.panel).inner_margin(Margin::symmetric(28, 14)))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| match instead {
                Instead::ReadOnly { channel } => {
                    icons::draw_at(ui, 18.0, if channel { Icon::Megaphone } else { Icon::Lock }, palette.weak);
                    ui.add_space(4.0);
                    let text = if channel {
                        "Só administradores publicam neste canal."
                    } else {
                        "Só administradores publicam aqui."
                    };
                    ui.label(egui::RichText::new(text).font(fonts::regular(13.5)).color(palette.weak));
                }
                Instead::Join { channel, joining } => {
                    let label = match (joining, channel) {
                        (true, _) => "Entrando…",
                        (false, true) => "Entrar no canal",
                        (false, false) => "Entrar no grupo",
                    };
                    clicked = super::dialogs::primary(ui, label, accent, !joining).clicked();
                    if joining {
                        ui.ctx().request_repaint_after(Duration::from_millis(200));
                    }
                }
                Instead::Start => {
                    clicked = super::dialogs::primary(ui, "Iniciar", accent, true)
                        .on_hover_text("Envia /start: é assim que uma conversa com um bot começa")
                        .clicked();
                }
            });
        });
    clicked
}

// ---------------------------------------------------------------------------
// The history the service keeps
// ---------------------------------------------------------------------------

/// The room kept at the top of a conversation whose older history is asked from the service.
pub const OLDER_ROOM: f32 = 40.0;

/// What the top of the conversation says of older history, in `room`. Returns whether the
/// user asked to try again.
pub fn older_line(ui: &Ui, room: Rect, line: OlderLine, palette: &Palette) -> bool {
    let painter = ui.painter();
    let center = room.center();
    match line {
        OlderLine::Asking => {
            let galley = painter.layout_no_wrap(
                "Carregando mensagens anteriores…".to_owned(),
                fonts::regular(12.5),
                palette.weak,
            );
            let left = center.x - (galley.size().x + 24.0) / 2.0;
            egui::Spinner::new()
                .color(palette.weak)
                .paint_at(ui, Rect::from_center_size(pos2(left + 8.0, center.y), vec2(14.0, 14.0)));
            painter.galley(pos2(left + 24.0, center.y - galley.size().y / 2.0), galley, palette.weak);
            false
        }
        OlderLine::Start => {
            let galley = painter.layout_no_wrap("Início da conversa".to_owned(), fonts::medium(11.5), palette.weak);
            let pill = Rect::from_center_size(center, galley.size() + vec2(24.0, 11.0));
            painter.rect_filled(pill, 11.0, mix(palette.canvas, palette.raised, 0.8));
            painter.galley(pill.center() - galley.size() / 2.0, galley, palette.weak);
            false
        }
        OlderLine::Failed => {
            let said = painter.layout_no_wrap(
                "Não foi possível carregar as mensagens anteriores.".to_owned(),
                fonts::regular(12.5),
                palette.warning_text,
            );
            let again = painter.layout_no_wrap("Tentar de novo".to_owned(), fonts::semibold(12.5), palette.link());
            let left = center.x - (said.size().x + 12.0 + again.size().x) / 2.0;
            let again_at = pos2(left + said.size().x + 12.0, center.y - again.size().y / 2.0);
            let spot = Rect::from_min_size(again_at, again.size()).expand(4.0);
            painter.galley(pos2(left, center.y - said.size().y / 2.0), said, palette.warning_text);
            painter.galley(again_at, again, palette.link());
            let response = ui.interact(spot, ui.make_persistent_id("older-again"), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Tentar de novo"));
            response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
        }
    }
}

// ---------------------------------------------------------------------------
// The sponsored message of a channel
// ---------------------------------------------------------------------------

/// The sponsored message at the end of a channel, laid out.
pub struct Promo {
    label: Arc<Galley>,
    title: Arc<Galley>,
    text: Arc<Galley>,
    button: Arc<Galley>,
    pub size: egui::Vec2,
}

const PROMO_PAD: f32 = 14.0;
const PROMO_BUTTON: f32 = 34.0;
/// The room between the last message and the sponsored one.
pub const PROMO_GAP: f32 = 14.0;

impl Promo {
    pub fn build(painter: &Painter, post: &Sponsored, max_width: f32, palette: &Palette) -> Self {
        let width = max_width.min(440.0);
        let inner = width - 2.0 * PROMO_PAD;
        let label = if post.recommended { "Recomendado" } else { "Patrocinado" };
        let label = match post.sponsor.as_deref().filter(|sponsor| !sponsor.trim().is_empty()) {
            Some(sponsor) => format!("{label} · {sponsor}"),
            None => label.to_owned(),
        };
        let label = painter.layout_job(super::conversation::one_line(label, fonts::medium(11.5), palette.weak, inner));
        let title = painter.layout_job(super::conversation::one_line(
            post.title.clone(),
            fonts::semibold(14.0),
            palette.text,
            inner,
        ));
        let text = painter.layout_job(dressed(&post.text, &post.spans, true, 14.0, inner, palette).job);
        let words = if post.button.trim().is_empty() { "Abrir".to_owned() } else { post.button.clone() };
        let button =
            painter.layout_job(super::conversation::one_line(words, fonts::semibold(13.0), palette.link(), inner));
        let height =
            PROMO_PAD + label.size().y + 6.0 + title.size().y + 3.0 + text.size().y + 12.0 + PROMO_BUTTON + PROMO_PAD;
        Self { label, title, text, button, size: vec2(width, height) }
    }

    /// Paints it in `rect`. Returns whether it was clicked.
    pub fn show(self, ui: &Ui, rect: Rect, palette: &Palette, hint: &str) -> bool {
        let response = ui.interact(rect, ui.make_persistent_id("sponsored-message"), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Mensagem patrocinada"));
        let painter = ui.painter();
        let lit = response.hovered();
        painter.rect_filled(
            rect.translate(vec2(0.0, 1.0)),
            14.0,
            Color32::from_black_alpha(if palette.dark { 70 } else { 26 }),
        );
        painter.rect_filled(rect, 14.0, palette.incoming);
        painter.rect_stroke(rect, 14.0, Stroke::new(1.0, palette.line), egui::StrokeKind::Inside);
        let left = rect.left() + PROMO_PAD;
        let mut y = rect.top() + PROMO_PAD;
        for (galley, gap, ink) in
            [(self.label, 6.0, palette.weak), (self.title, 3.0, palette.text), (self.text, 12.0, palette.text)]
        {
            let height = galley.size().y;
            painter.galley(pos2(left, y), galley, ink);
            y += height + gap;
        }
        let button = Rect::from_min_size(pos2(left, y), vec2(rect.width() - 2.0 * PROMO_PAD, PROMO_BUTTON));
        let fill = palette.link().gamma_multiply(if lit { 0.22 } else { 0.13 });
        painter.rect_filled(button, CornerRadius::same(9), fill);
        let words = self.button;
        painter.galley(button.center() - words.size() / 2.0, words, palette.link());
        icons::draw(painter, pos2(button.right() - 13.0, button.top() + 12.0), 9.0, Icon::Arrow, palette.link());
        response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hint).clicked()
    }
}

// ---------------------------------------------------------------------------
// What a program says, and addresses that ask before they open
// ---------------------------------------------------------------------------

/// The passing notice of a program's answer, over the end of the messages in `area`.
pub fn toast(ui: &Ui, area: Rect, model: &Model, palette: &Palette) {
    let Some((text, left)) = model.service.toast(std::time::Instant::now()) else {
        return;
    };
    let painter =
        ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("service-toast")));
    let fill =
        if palette.dark { mix(palette.raised, Color32::WHITE, 0.10) } else { mix(palette.text, palette.panel, 0.08) };
    let ink = on_color(fill);
    let galley = painter.layout(text.to_owned(), fonts::medium(13.0), ink, (area.width() - 96.0).clamp(120.0, 420.0));
    let rect = Rect::from_center_size(
        pos2(area.center().x, area.bottom() - 26.0 - galley.size().y / 2.0),
        galley.size() + vec2(32.0, 18.0),
    );
    painter.rect_filled(rect.translate(vec2(0.0, 2.0)), 14.0, Color32::from_black_alpha(50));
    painter.rect_filled(rect, 14.0, fill);
    painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
    ui.ctx().request_repaint_after(left + Duration::from_millis(20));
}

/// What a program wants said in a window of its own, and the question before an address opens.
pub fn sheets(ctx: &egui::Context, model: &mut Model, palette: &Palette, accent: Color32) {
    if let Some(text) = model.service.alert.clone() {
        let mut leave = false;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(22);
        let shown = egui::Modal::new(egui::Id::unique("program-alert")).frame(frame).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(egui::RichText::new("O bot respondeu").font(fonts::semibold(16.0)).color(palette.text));
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                ui.label(egui::RichText::new(text).font(fonts::regular(13.5)).color(palette.text));
            });
            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                leave = super::dialogs::primary(ui, "Entendi", accent, true).clicked();
            });
        });
        if leave || shown.should_close() {
            model.service.alert = None;
        }
        return;
    }
    if let Some(url) = model.service.open_asked.clone() {
        let (mut go, mut leave) = (false, false);
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(22);
        let shown = egui::Modal::new(egui::Id::unique("open-address")).frame(frame).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(egui::RichText::new("Abrir este endereço?").font(fonts::semibold(16.0)).color(palette.text));
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Ele abre no navegador, fora do ZapSpace. Confira se é o que você espera:")
                    .font(fonts::regular(13.5))
                    .color(palette.weak),
            );
            ui.add_space(10.0);
            egui::Frame::new().fill(palette.raised).corner_radius(9).inner_margin(Margin::symmetric(12, 9)).show(
                ui,
                |ui| {
                    ui.set_width(ui.available_width());
                    // The site first and alone: a long address is cut, and what is cut
                    // may be where it really leads.
                    if let Some(site) = dress::site(&url) {
                        let mut site = egui::text::LayoutJob::simple(
                            site,
                            fonts::semibold(15.0),
                            palette.text,
                            ui.available_width(),
                        );
                        site.wrap.break_anywhere = true;
                        site.wrap.max_rows = 3;
                        ui.label(site);
                        ui.add_space(4.0);
                    }
                    let mut job = egui::text::LayoutJob::simple(
                        url.clone(),
                        fonts::mono(12.5),
                        palette.weak,
                        ui.available_width(),
                    );
                    job.wrap.break_anywhere = true;
                    job.wrap.max_rows = 5;
                    ui.label(job);
                },
            );
            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                go = super::dialogs::primary(ui, "Abrir", accent, true).clicked();
                leave = super::dialogs::secondary(ui, "Cancelar").clicked();
            });
        });
        if go {
            ctx.open_url(egui::OpenUrl::new_tab(&url));
            model.service.open_asked = None;
        } else if leave || shown.should_close() {
            model.service.open_asked = None;
        }
    }
}

/// A link of WhatsApp or Telegram that more than one account could open: which one?
pub fn link_sheet(ctx: &egui::Context, model: &mut Model, palette: &Palette) {
    use crate::link::Link;
    let Some(link) = model.link_choice.clone() else {
        return;
    };
    let channel = link.channel();
    let who = match &link {
        Link::WhatsApp { phone, .. } => crate::format::pretty_digits(phone),
        Link::Telegram { who, .. } if who.starts_with('@') => who.clone(),
        Link::Telegram { who, .. } => crate::format::pretty_digits(who),
        Link::TelegramInvite => String::new(),
    };
    let (mut chosen, mut leave) = (None, false);
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(22);
    let shown = egui::Modal::new(egui::Id::unique("link-account")).frame(frame).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.horizontal(|ui| {
            super::brand::draw_at(ui, 22.0, channel);
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!("Conversar com {who}")).font(fonts::semibold(16.0)).color(palette.text),
            );
        });
        ui.add_space(6.0);
        let service = crate::format::channel_name(channel);
        ui.label(
            egui::RichText::new(format!("O link veio do navegador. Por qual conta do {service} você quer conversar?"))
                .font(fonts::regular(13.5))
                .color(palette.weak),
        );
        ui.add_space(12.0);
        for (index, tab) in model.tabs.iter().enumerate().filter(|(_, tab)| tab.profile.channel == channel) {
            let width = ui.available_width();
            let (rect, response) = ui.allocate_exact_size(vec2(width, 52.0), egui::Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tab.profile.label));
            let fill = if response.hovered() { palette.hover } else { palette.raised };
            ui.painter().rect_filled(rect, 12.0, fill);
            let color = crate::theme::account_color(tab.profile.color);
            let tile = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(34.0, 34.0));
            paint::tile(
                ui.painter(),
                tile,
                10.0,
                color,
                &crate::format::first_letter(&tab.profile.label),
                on_color(color),
            );
            paint::ellipsized(
                ui.painter(),
                pos2(tile.right() + 12.0, rect.center().y),
                &tab.profile.label,
                fonts::medium(14.5),
                palette.text,
                rect.right() - tile.right() - 48.0,
            );
            icons::draw(
                ui.painter(),
                pos2(rect.right() - 20.0, rect.center().y),
                14.0,
                Icon::ChevronRight,
                palette.weak,
            );
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                chosen = Some(index);
            }
            ui.add_space(6.0);
        }
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            leave = super::dialogs::secondary(ui, "Cancelar").clicked();
        });
    });
    if let Some(index) = chosen {
        model.follow_link(index, link);
    } else if leave || shown.should_close() {
        model.link_choice = None;
    }
}

#[cfg(test)]
mod tests {
    use zapspace_model::SpanStyle;

    use super::*;

    fn span(start: u32, len: u32, style: SpanStyle) -> Span {
        Span { start, len, style }
    }

    #[test]
    fn dressed_words_keep_every_letter_and_say_where_a_click_does_something() {
        let palette = Palette::of(true);
        let text = "veja o guia e fale com @ana";
        let spans = [
            span(7, 4, SpanStyle::Link("https://example.com/guia".to_owned())),
            span(23, 4, SpanStyle::Mention),
            span(0, 4, SpanStyle::Bold),
        ];
        let dressed = dressed(text, &spans, false, 15.0, 300.0, &palette);
        assert_eq!(dressed.job.text, text);
        assert_eq!(dressed.taps.len(), 2);
        assert_eq!(dressed.taps[0].0, 7..11);
        assert_eq!(dressed.taps[0].1, Tap::Open { url: "https://example.com/guia".to_owned(), hidden: true });
        assert_eq!(dressed.taps[1], (23..27, Tap::Mention("@ana".to_owned())));
        assert!(dressed.quotes.is_empty());
    }

    #[test]
    fn what_is_hidden_is_a_click_away_and_an_address_inside_it_waits_for_that_click() {
        let palette = Palette::of(true);
        let text = "senha: example.com";
        let spans = [span(7, 11, SpanStyle::Spoiler), span(7, 11, SpanStyle::Url)];
        let hidden = dressed(text, &spans, false, 15.0, 300.0, &palette);
        assert_eq!(hidden.taps, [(7..18, Tap::Reveal)]);
        let cover = &hidden.job.sections[1].format;
        assert_eq!(cover.color, cover.background, "the words cannot be read through the cover");
        let shown = dressed(text, &spans, true, 15.0, 300.0, &palette);
        assert_eq!(shown.taps, [(7..18, Tap::Open { url: "https://example.com".to_owned(), hidden: false })]);
        assert_ne!(shown.job.sections[1].format.color, shown.job.sections[1].format.background);
    }

    #[test]
    fn the_words_of_somebody_else_are_marked_as_one_stretch_however_they_are_dressed() {
        let palette = Palette::of(true);
        let text = "ela disse: até o fim do mês, sem falta. ok";
        let quote = text.find("até").unwrap() as u32;
        let len = "até o fim do mês, sem falta.".len() as u32;
        let bold = text.find("sem").unwrap() as u32;
        let spans = [span(quote, len, SpanStyle::Quote), span(bold, 3, SpanStyle::Bold)];
        let dressed = dressed(text, &spans, false, 15.0, 300.0, &palette);
        // Three pieces inside the quote (plain, bold, plain) are one quote.
        assert_eq!(dressed.quotes.len(), 1);
        let letters = |bytes: usize| text[..bytes].chars().count();
        assert_eq!(dressed.quotes[0], letters(quote as usize)..letters((quote + len) as usize));
    }

    #[test]
    fn the_buttons_of_a_message_take_room_only_for_the_rows_that_have_any() {
        let button = |text: &str| Button { text: text.to_owned(), action: ButtonAction::Say };
        assert_eq!(buttons_height(&[]), 0.0);
        assert_eq!(buttons_height(&[Vec::new()]), 0.0);
        let one = buttons_height(&[vec![button("a"), button("b")]]);
        let two = buttons_height(&[vec![button("a")], Vec::new(), vec![button("b")]]);
        assert!(one > 0.0 && two > one);
        assert_eq!(two - one, BUTTON_HEIGHT + BUTTON_GAP);
    }

    #[test]
    fn what_the_pointer_says_over_something_to_click_names_what_the_click_does() {
        assert_eq!(tap_hint(&Tap::Open { url: "https://example.com".to_owned(), hidden: true }), "https://example.com");
        assert!(tap_hint(&Tap::Mention("@ana".to_owned())).contains("@ana"));
        assert!(tap_hint(&Tap::Command("/start".to_owned())).contains("/start"));
    }
}
