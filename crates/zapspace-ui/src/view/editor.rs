//! The picture editor: crop, turn, draw, write and hide, before a picture goes out.
//!
//! While it is open it has the whole window. The picture and what was done to it live in
//! `zapspace_editor::Editor`, which knows nothing about windows; this file is its hands and
//! its eyes: it turns what the pointer does into steps of the editor and shows the result.
//! A line that is being drawn is painted over the picture, which costs nothing; the picture
//! itself is drawn again only when a step is added or taken back.

use eframe::egui::epaint::{EllipseShape, PathShape};
use eframe::egui::{
    self, Align2, Color32, ColorImage, Context, CursorIcon, Key, KeyboardShortcut, Margin, Modifiers, Painter, Pos2,
    Rect, Role, Sense, Shape, Stroke, StrokeKind as Edge, TextEdit, TextureHandle, TextureId, TextureOptions, Ui,
    UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use zapspace_editor::{Align, Annotation, Color, Editor, Fonts, History, Point, Rect as PixelRect, StrokeKind};

use super::icons::{self, Icon};
use super::paint;
use crate::state::Model;
use crate::theme::{account_color, mix, on_color};
use crate::{fonts, format};

// The editor is dark whatever the theme: a picture is judged best against a quiet, dark wall.
const BACKDROP: Color32 = Color32::from_rgb(0x0a, 0x0f, 0x12);
const BAR: Color32 = Color32::from_rgb(0x14, 0x1b, 0x20);
const HOVER: Color32 = Color32::from_rgb(0x26, 0x31, 0x38);
const LINE: Color32 = Color32::from_rgb(0x2c, 0x38, 0x40);
const INK: Color32 = Color32::from_rgb(0xe9, 0xed, 0xef);
const WEAK: Color32 = Color32::from_rgb(0x8a, 0x9a, 0xa4);

/// The height of the bar above the picture and of the one below it.
const TOP: f32 = 60.0;
const BOTTOM: f32 = 118.0;
/// The room around the picture.
const MARGIN: f32 = 28.0;
const BUTTON: f32 = 40.0;
const GAP: f32 = 6.0;
const SWATCH: f32 = 26.0;
const SWATCHES_WIDTH: f32 = 8.0 * SWATCH + 7.0 * GAP;
const SIZE_BUTTON: f32 = 36.0;
const SIZES_WIDTH: f32 = 3.0 * SIZE_BUTTON + 2.0 * 4.0;
/// The room between two groups of controls.
const BETWEEN: f32 = 22.0;

/// What there is to draw with.
const COLORS: [(Color, &str); 8] = [
    (Color::rgb(0xff, 0x3b, 0x30), "Vermelho"),
    (Color::rgb(0xff, 0x95, 0x00), "Laranja"),
    (Color::rgb(0xff, 0xd6, 0x0a), "Amarelo"),
    (Color::rgb(0x34, 0xc7, 0x59), "Verde"),
    (Color::rgb(0x0a, 0x84, 0xff), "Azul"),
    (Color::rgb(0xbf, 0x5a, 0xf2), "Roxo"),
    (Color::WHITE, "Branco"),
    (Color::BLACK, "Preto"),
];
/// How thick a line is, as a part of the longest side of the picture on screen, so that "thin"
/// looks the same on a small picture and on a big one.
const WIDTHS: [(f32, &str); 3] = [(0.004, "Traço fino"), (0.008, "Traço médio"), (0.016, "Traço grosso")];
/// How tall the letters are, the same way.
const TEXT_SIZES: [(f32, &str); 3] = [(0.035, "Letra pequena"), (0.055, "Letra média"), (0.09, "Letra grande")];
/// The highlighter and the blur are wider than the pen at the same setting.
const MARKER_WIDER: f32 = 3.0;
const BLUR_WIDER: f32 = 5.0;
/// The least a crop keeps on each side, in pixels of the picture.
const MIN_CROP: f32 = 24.0;
/// How near the pointer has to be to an edge of the crop to take hold of it, in points.
const GRIP: f32 = 14.0;

/// Where the system keeps a font to write on pictures with: its own, set to bold, or else a plain one.
const TEXT_FONTS: &[(&str, bool)] = &[
    ("/System/Library/Fonts/SFNS.ttf", true),
    ("/System/Library/Fonts/Supplemental/Arial Bold.ttf", false),
    (r"C:\Windows\Fonts\SegUIVar.ttf", true),
    (r"C:\Windows\Fonts\segoeuib.ttf", false),
    (r"C:\Windows\Fonts\arialbd.ttf", false),
    ("/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf", true),
    ("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", false),
    ("/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf", false),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tool {
    Crop,
    #[default]
    Pen,
    Marker,
    Arrow,
    Line,
    Rectangle,
    Ellipse,
    Text,
    Blur,
}

impl Tool {
    /// The tools that put something on the picture, in the order of the bar.
    const DRAWING: [Tool; 8] =
        [Tool::Pen, Tool::Marker, Tool::Arrow, Tool::Line, Tool::Rectangle, Tool::Ellipse, Tool::Text, Tool::Blur];

    fn icon(self) -> Icon {
        match self {
            Tool::Crop => Icon::Crop,
            Tool::Pen => Icon::Pencil,
            Tool::Marker => Icon::Marker,
            Tool::Arrow => Icon::Arrow,
            Tool::Line => Icon::Line,
            Tool::Rectangle => Icon::Square,
            Tool::Ellipse => Icon::Circle,
            Tool::Text => Icon::Text,
            Tool::Blur => Icon::Blur,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Tool::Crop => "Recortar",
            Tool::Pen => "Caneta",
            Tool::Marker => "Marca-texto",
            Tool::Arrow => "Seta",
            Tool::Line => "Linha",
            Tool::Rectangle => "Retângulo",
            Tool::Ellipse => "Elipse",
            Tool::Text => "Texto",
            Tool::Blur => "Esconder (desfocar)",
        }
    }

    /// Drawn by following the pointer, as opposed to pulled from one point to another.
    fn is_freehand(self) -> bool {
        matches!(self, Tool::Pen | Tool::Marker | Tool::Blur)
    }
}

/// What the pointer is in the middle of drawing, in points of the screen.
enum Gesture {
    Free(Vec<Pos2>),
    /// From where the button went down to where the pointer is.
    Span(Pos2, Pos2),
}

/// The shapes a crop can be held to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Aspect {
    Free,
    Square,
    FourThree,
    SixteenNine,
}

impl Aspect {
    const ALL: [Aspect; 4] = [Aspect::Free, Aspect::Square, Aspect::FourThree, Aspect::SixteenNine];

    fn label(self) -> &'static str {
        match self {
            Aspect::Free => "Livre",
            Aspect::Square => "Quadrado",
            Aspect::FourThree => "4:3",
            Aspect::SixteenNine => "16:9",
        }
    }

    /// Width over height, or `None` for any shape. `tall` turns the shape on its side.
    fn ratio(self, tall: bool) -> Option<f32> {
        let wide = match self {
            Aspect::Free => return None,
            Aspect::Square => 1.0,
            Aspect::FourThree => 4.0 / 3.0,
            Aspect::SixteenNine => 16.0 / 9.0,
        };
        Some(if tall { 1.0 / wide } else { wide })
    }
}

/// What of the crop the pointer has hold of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    /// The whole rectangle.
    Move,
    /// Nothing: a new rectangle is pulled from where the button went down.
    New,
    /// A side or a corner: `x` is -1 for the left, 1 for the right, `y` is -1 for the top, 1 for the bottom.
    Edge { x: i8, y: i8 },
}

#[derive(Clone, Copy)]
struct CropDrag {
    handle: Handle,
    /// Where the button went down, in pixels of the frame.
    start: Vec2,
    /// The rectangle as it was then.
    from: PixelRect,
}

/// The crop being chosen. It becomes a step of the editor only when the user applies it.
struct Crop {
    /// In pixels of the frame: the picture as turned, with nothing cut.
    rect: PixelRect,
    aspect: Aspect,
    drag: Option<CropDrag>,
}

/// A text being typed on the picture.
struct Typing {
    /// Where its top-left corner is, as a fraction of the picture on screen.
    at: Point,
    text: String,
    /// The text as the box shows it, folded where it reached the edge of the picture.
    lines: String,
    /// The box still has to be given the cursor.
    focus: bool,
}

/// The picture as last drawn, and what it was drawn for: the file, the editor's revision, with or
/// without the crop, and how many pixels on its longest side.
struct Shown {
    key: (u64, u64, bool, u32),
    texture: TextureHandle,
}

#[derive(Default)]
enum FontState {
    #[default]
    Untried,
    Missing,
    Ready(Fonts),
}

/// What the editor remembers between frames.
pub struct State {
    /// The file the editor is open on. When it changes, what follows starts afresh.
    item: Option<u64>,
    /// What had been done to the picture when the editor opened: "Cancelar" goes back to it.
    before: Option<History>,
    /// The editor's revision when it opened, to know whether anything was done since.
    opened_at: u64,
    tool: Tool,
    /// The drawing tool that was in use before the crop, to go back to.
    drawing: Tool,
    color: usize,
    width: usize,
    filled: bool,
    text_size: usize,
    text_box: bool,
    gesture: Option<Gesture>,
    crop: Option<Crop>,
    typing: Option<Typing>,
    shown: Option<Shown>,
    fonts: FontState,
}

impl Default for State {
    fn default() -> Self {
        Self {
            item: None,
            before: None,
            opened_at: 0,
            tool: Tool::Pen,
            drawing: Tool::Pen,
            color: 0,
            width: 1,
            filled: false,
            text_size: 1,
            text_box: false,
            gesture: None,
            crop: None,
            typing: None,
            shown: None,
            fonts: FontState::Untried,
        }
    }
}

/// Shows the editor over the whole window while a picture of the sheet is being edited.
pub fn show(ctx: &Context, model: &mut Model, state: &mut State) {
    let accent = model
        .attach
        .sheet
        .as_ref()
        .and_then(|sheet| model.describe(&sheet.target))
        .map_or(INK, |(_, profile)| account_color(profile.color));
    let Some(sheet) = model.attach.sheet.as_mut() else {
        // Nothing is being sent: the font goes too.
        *state = State::default();
        return;
    };
    let Some(id) = sheet.editing else {
        state.leave();
        return;
    };
    let Some(editor) = sheet.editing_item_mut().and_then(|item| item.editor.as_deref_mut()) else {
        return;
    };
    if state.item != Some(id) {
        state.enter(id, editor);
    }

    let mut done = None;
    egui::Modal::new(egui::Id::unique("picture-editor"))
        .frame(egui::Frame::new().fill(BACKDROP))
        .backdrop_color(BACKDROP)
        .show(ctx, |ui| done = state.ui(ui, id, editor, accent));
    if let Some(keep) = done {
        state.commit_typing(editor);
        let before = state.before.take();
        model.attach.finish_editing(keep, before, state.fonts());
        state.leave();
    }
}

impl State {
    /// The font the texts on pictures are drawn with, if one was needed and found.
    pub fn fonts(&self) -> Option<&Fonts> {
        match &self.fonts {
            FontState::Ready(fonts) => Some(fonts),
            FontState::Untried | FontState::Missing => None,
        }
    }

    /// Reads the font the first time a text is going to be written or drawn.
    fn load_fonts(&mut self) {
        if !matches!(self.fonts, FontState::Untried) {
            return;
        }
        let found = TEXT_FONTS.iter().find_map(|&(path, variable)| {
            let data = std::fs::read(path).ok()?;
            if variable { Fonts::from_variable_bytes(data, 0, 700.0).ok() } else { Fonts::from_bytes(data, 0).ok() }
        });
        self.fonts = found.map_or(FontState::Missing, FontState::Ready);
        if matches!(self.fonts, FontState::Missing) {
            tracing::warn!("no system font to write on pictures with");
        }
    }

    fn enter(&mut self, id: u64, editor: &Editor) {
        self.leave();
        self.item = Some(id);
        self.before = Some(editor.history());
        self.opened_at = editor.revision();
        if self.tool == Tool::Crop {
            self.tool = self.drawing;
        }
        // A picture that already has text on it needs the font to be shown.
        if editor.annotations().any(|annotation| matches!(annotation, Annotation::Text { .. })) {
            self.load_fonts();
        }
    }

    /// Forgets the picture, and keeps what the user chose to draw with for the next one.
    fn leave(&mut self) {
        self.item = None;
        self.before = None;
        self.gesture = None;
        self.crop = None;
        self.typing = None;
        self.shown = None;
    }

    /// Draws the editor. `Some(true)` when the user is done, `Some(false)` when they gave up.
    fn ui(&mut self, ui: &mut Ui, id: u64, editor: &mut Editor, accent: Color32) -> Option<bool> {
        let (full, _) = ui.allocate_exact_size(ui.ctx().content_rect().size(), Sense::hover());
        ui.painter().rect_filled(full, 0.0, BACKDROP);
        let top = Rect::from_min_max(full.min, pos2(full.right(), full.top() + TOP));
        let bottom = Rect::from_min_max(pos2(full.left(), full.bottom() - BOTTOM), full.max);
        let canvas = Rect::from_min_max(top.left_bottom(), bottom.right_top()).shrink(MARGIN);

        let mut done = self.top_bar(ui, top, editor, accent);
        self.tool_bar(ui, bottom, editor, accent);
        if canvas.is_positive() {
            self.canvas(ui, canvas, id, editor);
        }
        self.keys(ui, editor, &mut done);
        done
    }

    fn keys(&mut self, ui: &mut Ui, editor: &mut Editor, done: &mut Option<bool>) {
        if self.typing.is_some() {
            // The keys belong to the text: Enter ends it, Escape throws it away.
            let (enter, escape) = ui.input(|input| {
                (input.key_pressed(Key::Enter) && !input.modifiers.shift, input.key_pressed(Key::Escape))
            });
            if escape {
                self.typing = None;
            } else if enter {
                self.commit_typing(editor);
            }
            return;
        }
        let (undo, redo, escape) = ui.input_mut(|input| {
            let redo = input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
            let undo = !redo && input.consume_key(Modifiers::COMMAND, Key::Z);
            (undo, redo, input.key_pressed(Key::Escape))
        });
        if undo {
            self.step(editor, false);
        }
        if redo {
            self.step(editor, true);
        }
        if escape {
            if self.tool == Tool::Crop {
                // Leaves the crop as it was.
                self.pick(self.drawing, editor);
            } else if editor.revision() == self.opened_at {
                // Nothing to lose: Escape closes. With work done, only the buttons do.
                *done = Some(false);
            }
        }
    }

    /// One step back or forward in what was done.
    fn step(&mut self, editor: &mut Editor, forward: bool) {
        if forward {
            editor.redo();
        } else {
            editor.undo();
        }
        self.gesture = None;
        self.crop = None;
    }

    fn pick(&mut self, tool: Tool, editor: &mut Editor) {
        self.commit_typing(editor);
        self.gesture = None;
        self.crop = None;
        if tool == Tool::Text {
            self.load_fonts();
            if self.fonts().is_none() {
                return;
            }
        }
        if tool != Tool::Crop {
            self.drawing = tool;
        }
        self.tool = tool;
    }

    // -----------------------------------------------------------------------
    // The bars
    // -----------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut Ui, bar: Rect, editor: &mut Editor, accent: Color32) -> Option<bool> {
        ui.painter().rect_filled(bar, 0.0, BAR);
        let middle = bar.center().y;
        let mut done = None;

        let cancel = Rect::from_min_size(pos2(bar.left() + 20.0, middle - 18.0), vec2(104.0, 36.0));
        if label_button(ui, cancel, "Cancelar", None) {
            done = Some(false);
        }
        let finish = Rect::from_min_size(pos2(bar.right() - 20.0 - 116.0, middle - 18.0), vec2(116.0, 36.0));
        if label_button(ui, finish, "Concluir", Some(accent)) {
            done = Some(true);
        }
        let redo = Rect::from_center_size(pos2(finish.left() - 16.0 - BUTTON / 2.0, middle), vec2(BUTTON, BUTTON));
        let undo = redo.translate(vec2(-(BUTTON + GAP), 0.0));
        let look = |can: bool| if can { Look::Plain } else { Look::Off };
        let (undo_tip, redo_tip) = (
            format!("Desfazer ({})", format::shortcut(false, "Z")),
            format!("Refazer ({})", format::shortcut(true, "Z")),
        );
        if icon_button(ui, undo, Icon::Undo, &undo_tip, look(editor.can_undo()), accent) {
            self.step(editor, false);
        }
        if icon_button(ui, redo, Icon::Redo, &redo_tip, look(editor.can_redo()), accent) {
            self.step(editor, true);
        }

        let painter = ui.painter();
        let center = bar.center().x;
        painter.text(pos2(center, middle - 9.0), Align2::CENTER_CENTER, "Editar foto", fonts::semibold(15.0), INK);
        let (width, height) = editor.output_size();
        let size = format!("{width} × {height}");
        painter.text(pos2(center, middle + 10.0), Align2::CENTER_CENTER, size, fonts::regular(11.5), WEAK);
        done
    }

    fn tool_bar(&mut self, ui: &mut Ui, bar: Rect, editor: &mut Editor, accent: Color32) {
        ui.painter().rect_filled(bar, 0.0, BAR);
        // The first row: what is done to the whole picture, a gap, what is drawn on it.
        let count = 3 + Tool::DRAWING.len();
        let total = count as f32 * BUTTON + (count - 1) as f32 * GAP + BETWEEN;
        let left = bar.center().x - total / 2.0;
        let top = bar.top() + 12.0;
        let slot = |index: usize| {
            let x = left + index as f32 * (BUTTON + GAP) + if index >= 3 { BETWEEN } else { 0.0 };
            Rect::from_min_size(pos2(x, top), vec2(BUTTON, BUTTON))
        };
        let chosen = |on: bool| if on { Look::Selected } else { Look::Plain };

        if icon_button(ui, slot(0), Icon::Crop, Tool::Crop.name(), chosen(self.tool == Tool::Crop), accent) {
            self.pick(Tool::Crop, editor);
        }
        if icon_button(ui, slot(1), Icon::Rotate, "Girar", Look::Plain, accent) {
            self.commit_typing(editor);
            editor.rotate_clockwise();
            self.crop = None;
        }
        if icon_button(ui, slot(2), Icon::Flip, "Espelhar", Look::Plain, accent) {
            self.commit_typing(editor);
            editor.flip_horizontal();
            self.crop = None;
        }
        let rule = slot(3).left() - (BETWEEN + GAP) / 2.0;
        ui.painter().line_segment([pos2(rule, top + 8.0), pos2(rule, top + BUTTON - 8.0)], Stroke::new(1.0, LINE));
        for (index, tool) in Tool::DRAWING.into_iter().enumerate() {
            let no_font = tool == Tool::Text && matches!(self.fonts, FontState::Missing);
            let (look, tip) = if no_font {
                (Look::Off, "Não encontrei uma fonte do sistema para escrever")
            } else {
                (chosen(self.tool == tool), tool.name())
            };
            if icon_button(ui, slot(3 + index), tool.icon(), tip, look, accent) {
                self.pick(tool, editor);
            }
        }

        // The second row: how the tool in hand draws.
        let row = Rect::from_min_max(pos2(bar.left(), top + BUTTON + 8.0), pos2(bar.right(), bar.bottom() - 8.0));
        self.options(ui, row, editor, accent);
    }

    fn options(&mut self, ui: &mut Ui, row: Rect, editor: &mut Editor, accent: Color32) {
        let middle = row.center().y;
        let center = row.center().x;
        let hint = |ui: &Ui, x: f32, text: &str| {
            ui.painter().text(pos2(x, middle), Align2::LEFT_CENTER, text, fonts::regular(12.0), WEAK);
        };
        match self.tool {
            Tool::Crop => {
                let widths = Aspect::ALL.map(|aspect| chip_width(ui, aspect.label()));
                let cut = editor.view().crop.is_some();
                let (apply, clear) = (132.0, 128.0);
                let total = widths.iter().sum::<f32>()
                    + (Aspect::ALL.len() - 1) as f32 * GAP
                    + BETWEEN
                    + apply
                    + if cut { GAP + clear } else { 0.0 };
                let mut x = center - total / 2.0;
                let current = self.crop.as_ref().map_or(Aspect::Free, |crop| crop.aspect);
                for (aspect, width) in Aspect::ALL.into_iter().zip(widths) {
                    let rect = Rect::from_min_size(pos2(x, middle - 16.0), vec2(width, 32.0));
                    if chip(ui, rect, aspect.label(), aspect == current, accent)
                        && let Some(crop) = self.crop.as_mut()
                    {
                        crop.aspect = aspect;
                        if let Some(ratio) = aspect.ratio(crop.rect.h > crop.rect.w) {
                            crop.rect = fit_aspect(crop.rect, ratio);
                        }
                    }
                    x += width + GAP;
                }
                x += BETWEEN - GAP;
                let rect = Rect::from_min_size(pos2(x, middle - 17.0), vec2(apply, 34.0));
                if label_button(ui, rect, "Aplicar corte", Some(accent)) {
                    if let Some(crop) = self.crop.take() {
                        editor.set_crop(Some(crop.rect));
                    }
                    self.pick(self.drawing, editor);
                }
                if cut {
                    let rect = Rect::from_min_size(pos2(x + apply + GAP, middle - 17.0), vec2(clear, 34.0));
                    if label_button(ui, rect, "Tirar o corte", None) {
                        editor.set_crop(None);
                        self.crop = None;
                    }
                }
            }
            Tool::Pen | Tool::Marker | Tool::Arrow | Tool::Line => {
                let mut x = center - (SWATCHES_WIDTH + BETWEEN + SIZES_WIDTH) / 2.0;
                self.swatches(ui, &mut x, middle);
                x += BETWEEN;
                self.width = sizes(ui, &mut x, middle, Sizes::Stroke, self.width, accent);
            }
            Tool::Rectangle | Tool::Ellipse => {
                let fill = chip_width(ui, "Preenchido");
                let mut x = center - (SWATCHES_WIDTH + BETWEEN + SIZES_WIDTH + BETWEEN + fill) / 2.0;
                self.swatches(ui, &mut x, middle);
                x += BETWEEN;
                self.width = sizes(ui, &mut x, middle, Sizes::Stroke, self.width, accent);
                x += BETWEEN;
                let rect = Rect::from_min_size(pos2(x, middle - 16.0), vec2(fill, 32.0));
                if chip(ui, rect, "Preenchido", self.filled, accent) {
                    self.filled = !self.filled;
                }
            }
            Tool::Text => {
                let boxed = chip_width(ui, "Com fundo");
                let tip = "Clique na foto para escrever. Enter confirma.";
                let tip_width = ui.painter().layout_no_wrap(tip.to_owned(), fonts::regular(12.0), WEAK).size().x;
                let total = SWATCHES_WIDTH + BETWEEN + SIZES_WIDTH + BETWEEN + boxed + BETWEEN + tip_width;
                let mut x = center - total / 2.0;
                self.swatches(ui, &mut x, middle);
                x += BETWEEN;
                self.text_size = sizes(ui, &mut x, middle, Sizes::Letter, self.text_size, accent);
                x += BETWEEN;
                let rect = Rect::from_min_size(pos2(x, middle - 16.0), vec2(boxed, 32.0));
                if chip(ui, rect, "Com fundo", self.text_box, accent) {
                    self.text_box = !self.text_box;
                }
                hint(ui, x + boxed + BETWEEN, tip);
            }
            Tool::Blur => {
                let tip = "Passe por cima do que não deve aparecer.";
                let tip_width = ui.painter().layout_no_wrap(tip.to_owned(), fonts::regular(12.0), WEAK).size().x;
                let mut x = center - (SIZES_WIDTH + BETWEEN + tip_width) / 2.0;
                self.width = sizes(ui, &mut x, middle, Sizes::Stroke, self.width, accent);
                hint(ui, x + BETWEEN, tip);
            }
        }
    }

    /// The colours, as a row of dots starting at `x`, which is left at the end of the row.
    fn swatches(&mut self, ui: &mut Ui, x: &mut f32, middle: f32) {
        for (index, (color, name)) in COLORS.into_iter().enumerate() {
            let rect = Rect::from_min_size(pos2(*x, middle - SWATCH / 2.0), vec2(SWATCH, SWATCH));
            let response = ui.interact(rect, egui::Id::unique(("editor-color", index)), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
            let painter = ui.painter();
            if index == self.color {
                painter.circle_stroke(rect.center(), SWATCH / 2.0 - 1.0, Stroke::new(2.0, INK));
            }
            painter.circle_filled(rect.center(), SWATCH / 2.0 - 5.0, color32(color));
            if color == Color::BLACK {
                // Black on a dark bar: a rim so that it can be seen.
                painter.circle_stroke(rect.center(), SWATCH / 2.0 - 5.0, Stroke::new(1.0, WEAK));
            }
            if response.on_hover_text(name).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                self.color = index;
            }
            *x += SWATCH + if index + 1 < COLORS.len() { GAP } else { 0.0 };
        }
    }

    // -----------------------------------------------------------------------
    // The picture
    // -----------------------------------------------------------------------

    fn canvas(&mut self, ui: &mut Ui, area: Rect, id: u64, editor: &mut Editor) {
        let cropping = self.tool == Tool::Crop;
        // While the crop is chosen the whole picture is on show, what is cut included.
        let (width, height) = editor.shown_size(!cropping);
        let shape = vec2(width.max(1) as f32, height.max(1) as f32);
        let picture = Rect::from_center_size(area.center(), paint::fit_inside(shape, area.size(), 8.0));
        let texture = self.texture(ui.ctx(), id, editor, !cropping, picture);
        if let Some(texture) = texture {
            paint::picture(ui.painter(), picture, 2.0, texture, paint::WHOLE, Color32::WHITE);
        }

        // The pointer is followed a little past the picture's edge, so a line can end on the edge.
        let reach = area.expand(MARGIN - 6.0);
        let response = ui.interact(reach, egui::Id::unique("editor-canvas"), Sense::click_and_drag());
        if cropping {
            self.crop_ui(ui, &response, picture, shape, editor);
        } else {
            self.draw_ui(ui, &response, picture, shape, editor);
        }
    }

    /// The picture as a texture, drawn again when what it shows has changed.
    fn texture(&mut self, ctx: &Context, id: u64, editor: &Editor, cropped: bool, picture: Rect) -> Option<TextureId> {
        // As many pixels as the screen shows, in steps, so that resizing the window by a hair
        // does not draw the picture again.
        let wanted = picture.size().max_elem() * ctx.pixels_per_point();
        let side = (((wanted / 256.0).ceil() as u32).max(2) * 256).min(2048);
        let key = (id, editor.revision(), cropped, side);
        if self.shown.as_ref().is_none_or(|shown| shown.key != key) {
            let image = editor.render(self.fonts(), Some(side), cropped);
            let size = [image.width() as usize, image.height() as usize];
            // The editor's picture is opaque, so its bytes are already what the screen wants.
            let image = ColorImage::from_rgba_premultiplied(size, image.as_raw());
            match self.shown.as_mut() {
                Some(shown) => {
                    shown.texture.set(image, TextureOptions::LINEAR);
                    shown.key = key;
                }
                None => {
                    let texture = ctx.load_texture("picture-editor", image, TextureOptions::LINEAR);
                    self.shown = Some(Shown { key, texture });
                }
            }
        }
        self.shown.as_ref().map(|shown| shown.texture.id())
    }

    /// How thick the tool in hand draws, in pixels of the picture whose longest side is `longest`.
    fn stroke_pixels(&self, longest: f32) -> f32 {
        let width = (WIDTHS[self.width.min(2)].0 * longest).max(2.0);
        match self.tool {
            Tool::Marker => width * MARKER_WIDER,
            Tool::Blur => width * BLUR_WIDER,
            _ => width,
        }
    }

    fn text_pixels(&self, longest: f32) -> f32 {
        (TEXT_SIZES[self.text_size.min(2)].0 * longest).max(10.0)
    }

    fn draw_ui(&mut self, ui: &mut Ui, response: &egui::Response, picture: Rect, shape: Vec2, editor: &mut Editor) {
        // Points of the screen per pixel of the picture.
        let scale = picture.width() / shape.x;
        let longest = shape.x.max(shape.y);
        let inside = |pos: Pos2| {
            pos2(pos.x.clamp(picture.left(), picture.right()), pos.y.clamp(picture.top(), picture.bottom()))
        };
        if response.hover_pos().is_some_and(|pos| picture.contains(pos)) {
            let cursor = if self.tool == Tool::Text { CursorIcon::Text } else { CursorIcon::Crosshair };
            ui.ctx().set_cursor_icon(cursor);
        }

        if self.tool == Tool::Text {
            if response.clicked()
                && let Some(pos) = response.interact_pointer_pos()
            {
                if self.typing.is_some() {
                    self.commit_typing(editor);
                } else if picture.contains(pos) {
                    self.typing =
                        Some(Typing { at: unit(picture, pos), text: String::new(), lines: String::new(), focus: true });
                }
            }
        } else {
            let freehand = self.tool.is_freehand();
            if response.drag_started()
                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
                && picture.expand(GRIP).contains(origin)
            {
                let origin = inside(origin);
                self.gesture = Some(if freehand { Gesture::Free(vec![origin]) } else { Gesture::Span(origin, origin) });
            }
            if response.dragged()
                && let Some(pos) = response.interact_pointer_pos()
            {
                let pos = inside(pos);
                match &mut self.gesture {
                    Some(Gesture::Free(points)) => {
                        if points.last().is_none_or(|last| last.distance(pos) >= 1.0) {
                            points.push(pos);
                        }
                    }
                    Some(Gesture::Span(_, to)) => *to = pos,
                    None => {}
                }
                ui.ctx().request_repaint();
            }
            if response.drag_stopped() {
                self.commit(editor, picture);
            }
            // A click with no drag is a dot, for the tools that follow the pointer.
            if freehand
                && response.clicked()
                && let Some(pos) = response.interact_pointer_pos()
                && picture.contains(pos)
            {
                self.gesture = Some(Gesture::Free(vec![pos]));
                self.commit(editor, picture);
            }
        }
        self.paint_gesture(ui.painter(), scale, longest);
        self.typing_ui(ui, picture, scale, longest);
    }

    /// What is being drawn, painted over the picture until it becomes a step of the editor.
    fn paint_gesture(&self, painter: &Painter, scale: f32, longest: f32) {
        let Some(gesture) = &self.gesture else {
            return;
        };
        let width = self.stroke_pixels(longest) * scale;
        let color = color32(COLORS[self.color].0);
        let free = |points: &[Pos2], color: Color32| match points {
            [] => {}
            [only] => {
                painter.circle_filled(*only, width / 2.0, color);
            }
            _ => {
                painter.add(PathShape::line(points.to_vec(), Stroke::new(width, color)));
            }
        };
        match (self.tool, gesture) {
            (Tool::Pen, Gesture::Free(points)) => free(points, color),
            (Tool::Marker, Gesture::Free(points)) => free(points, color.gamma_multiply(0.4)),
            (Tool::Blur, Gesture::Free(points)) => free(points, Color32::from_white_alpha(90)),
            (Tool::Line, Gesture::Span(from, to)) => {
                painter.line_segment([*from, *to], Stroke::new(width, color));
            }
            (Tool::Arrow, Gesture::Span(from, to)) => arrow(painter, *from, *to, width, 14.0 * scale, color),
            (Tool::Rectangle, Gesture::Span(from, to)) => {
                let rect = Rect::from_two_pos(*from, *to);
                if self.filled {
                    painter.rect_filled(rect, 0.0, color);
                } else {
                    painter.rect_stroke(rect, 0.0, Stroke::new(width, color), Edge::Middle);
                }
            }
            (Tool::Ellipse, Gesture::Span(from, to)) => {
                let rect = Rect::from_two_pos(*from, *to);
                let (center, radius) = (rect.center(), rect.size() / 2.0);
                painter.add(if self.filled {
                    EllipseShape::filled(center, radius, color)
                } else {
                    EllipseShape::stroke(center, radius, Stroke::new(width, color))
                });
            }
            _ => {}
        }
    }

    /// Turns what was drawn on screen into a step of the editor.
    fn commit(&mut self, editor: &mut Editor, picture: Rect) {
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        let (shown_width, shown_height) = editor.shown_size(true);
        let width = self.stroke_pixels(shown_width.max(shown_height) as f32);
        let color = COLORS[self.color].0;
        let source = |pos: Pos2| editor.unit_to_source(unit(picture, pos), true);
        let trace = |points: &[Pos2]| points.iter().map(|&pos| source(pos)).collect::<Vec<Point>>();
        let annotation = match (self.tool, gesture) {
            (Tool::Pen, Gesture::Free(points)) => Annotation::stroke(&trace(&points), width, color, StrokeKind::Pen),
            (Tool::Marker, Gesture::Free(points)) => {
                Annotation::stroke(&trace(&points), width, color, StrokeKind::Marker)
            }
            (Tool::Blur, Gesture::Free(points)) => Annotation::blur(&trace(&points), width),
            (Tool::Line, Gesture::Span(from, to)) => {
                Annotation::Line { from: source(from), to: source(to), width, color }
            }
            (Tool::Arrow, Gesture::Span(from, to)) => {
                Annotation::Arrow { from: source(from), to: source(to), width, color }
            }
            (Tool::Rectangle, Gesture::Span(from, to)) => Annotation::Rectangle {
                rect: PixelRect::from_corners(source(from), source(to)),
                width,
                color,
                filled: self.filled,
            },
            (Tool::Ellipse, Gesture::Span(from, to)) => Annotation::Ellipse {
                rect: PixelRect::from_corners(source(from), source(to)),
                width,
                color,
                filled: self.filled,
            },
            _ => return,
        };
        editor.add(annotation);
    }

    /// The box the user types a text in, right where the text will be.
    fn typing_ui(&mut self, ui: &mut Ui, picture: Rect, scale: f32, longest: f32) {
        let color = COLORS[self.color].0;
        let size = (self.text_pixels(longest) * scale).max(8.0);
        let boxed = self.text_box.then(|| color32(text_background(color)));
        let Some(typing) = self.typing.as_mut() else {
            return;
        };
        let at = pos2(picture.left() + typing.at.x * picture.width(), picture.top() + typing.at.y * picture.height());
        let room =
            Rect::from_min_max(at, pos2(picture.right().max(at.x + 80.0), picture.bottom().max(at.y + size * 1.5)));
        let font = fonts::bold(size);
        let under = ui.painter().add(Shape::Noop);
        let response = ui
            .scope_builder(UiBuilder::new().max_rect(room), |ui| {
                let edit = TextEdit::multiline(&mut typing.text)
                    .id(egui::Id::unique("editor-typing"))
                    .font(font.clone())
                    .text_color(color32(color))
                    .frame(egui::Frame::NONE)
                    .margin(Margin::ZERO)
                    .desired_rows(1)
                    .desired_width(room.width())
                    .return_key(Some(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)));
                ui.add(edit)
            })
            .inner;
        if std::mem::take(&mut typing.focus) {
            response.request_focus();
        }
        // A frame the size of what was typed, so the user sees where the text is before it has any.
        let laid = ui.painter().layout(typing.text.clone(), font, Color32::WHITE, room.width());
        // The picture keeps the lines as they are seen here: a line that was folded at the edge of
        // the picture stays folded, instead of running off it.
        typing.lines = laid.rows.iter().map(|row| row.text().trim_end().to_owned()).collect::<Vec<String>>().join("\n");
        let written = laid.size();
        let frame = Rect::from_min_size(at, vec2(written.x.max(size * 2.0), written.y.max(size * 1.2))).expand(5.0);
        let painter = ui.painter();
        if let Some(fill) = boxed {
            painter.set(under, Shape::rect_filled(frame, 6.0, fill));
        }
        painter.rect_stroke(frame, 6.0, Stroke::new(1.0, Color32::from_white_alpha(120)), Edge::Outside);
    }

    /// Puts the text being typed on the picture, if there is any.
    fn commit_typing(&mut self, editor: &mut Editor) {
        let Some(typing) = self.typing.take() else {
            return;
        };
        let folded = if typing.lines.trim().is_empty() { &typing.text } else { &typing.lines };
        let text = folded.trim_end().to_owned();
        if text.trim().is_empty() {
            return;
        }
        let (width, height) = editor.shown_size(true);
        let color = COLORS[self.color].0;
        let annotation = Annotation::Text {
            text,
            at: editor.unit_to_source(typing.at, true),
            size: self.text_pixels(width.max(height) as f32),
            color,
            background: self.text_box.then(|| text_background(color)),
            align: Align::Left,
            orientation: editor.text_orientation(),
        };
        editor.add(annotation);
    }

    /// The crop: a rectangle over the whole picture, moved and resized with the pointer.
    fn crop_ui(&mut self, ui: &mut Ui, response: &egui::Response, picture: Rect, frame: Vec2, editor: &Editor) {
        let crop = self.crop.get_or_insert_with(|| Crop {
            rect: editor.view().crop.unwrap_or(PixelRect::new(0.0, 0.0, frame.x, frame.y)),
            aspect: Aspect::Free,
            drag: None,
        });
        let to_frame = |pos: Pos2| (pos - picture.min) / picture.size() * frame;
        let on_screen = |rect: PixelRect| {
            Rect::from_min_size(
                picture.min + vec2(rect.x, rect.y) / frame * picture.size(),
                vec2(rect.w, rect.h) / frame * picture.size(),
            )
        };

        if response.drag_started()
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        {
            let handle = hit(on_screen(crop.rect), origin);
            let start = to_frame(origin);
            let from = match handle {
                Handle::New => PixelRect::new(start.x.clamp(0.0, frame.x), start.y.clamp(0.0, frame.y), 0.0, 0.0),
                Handle::Move | Handle::Edge { .. } => crop.rect,
            };
            crop.drag = Some(CropDrag { handle, start, from });
        }
        if response.dragged()
            && let (Some(drag), Some(pos)) = (crop.drag, response.interact_pointer_pos())
        {
            let delta = to_frame(pos) - drag.start;
            let tall = match drag.handle {
                Handle::New => delta.y.abs() > delta.x.abs(),
                Handle::Move | Handle::Edge { .. } => drag.from.h > drag.from.w,
            };
            crop.rect = drag_crop(drag.from, drag.handle, delta, frame, crop.aspect.ratio(tall));
            ui.ctx().request_repaint();
        }
        if response.drag_stopped() {
            crop.drag = None;
        }

        let kept = on_screen(crop.rect);
        let held = crop.drag.map(|drag| drag.handle);
        if let Some(handle) = held.or_else(|| response.hover_pos().map(|pos| hit(kept, pos))) {
            ui.ctx().set_cursor_icon(match handle {
                Handle::Move => CursorIcon::Grab,
                Handle::New => CursorIcon::Crosshair,
                Handle::Edge { x, y: 0 } if x != 0 => CursorIcon::ResizeHorizontal,
                Handle::Edge { x: 0, .. } => CursorIcon::ResizeVertical,
                Handle::Edge { x, y } if x == y => CursorIcon::ResizeNwSe,
                Handle::Edge { .. } => CursorIcon::ResizeNeSw,
            });
        }
        paint_crop(ui.painter(), picture, kept);
    }
}

// ---------------------------------------------------------------------------
// The crop, as arithmetic
// ---------------------------------------------------------------------------

/// What of the crop drawn at `rect` the pointer at `pos` would take hold of.
fn hit(rect: Rect, pos: Pos2) -> Handle {
    if !rect.expand(GRIP).contains(pos) {
        return Handle::New;
    }
    let near = |a: f32, b: f32| (a - b).abs() <= GRIP;
    let x = if near(pos.x, rect.left()) {
        -1
    } else if near(pos.x, rect.right()) {
        1
    } else {
        0
    };
    let y = if near(pos.y, rect.top()) {
        -1
    } else if near(pos.y, rect.bottom()) {
        1
    } else {
        0
    };
    if x == 0 && y == 0 { Handle::Move } else { Handle::Edge { x, y } }
}

/// The crop after `handle` was dragged by `delta` from the rectangle `from`: kept inside a frame of
/// `frame` pixels, no smaller than [`MIN_CROP`] on a side and, with `ratio`, of that shape (width
/// over height).
fn drag_crop(from: PixelRect, handle: Handle, delta: Vec2, frame: Vec2, ratio: Option<f32>) -> PixelRect {
    let (x, y) = match handle {
        Handle::Move => {
            return PixelRect::new(
                (from.x + delta.x).clamp(0.0, (frame.x - from.w).max(0.0)),
                (from.y + delta.y).clamp(0.0, (frame.y - from.h).max(0.0)),
                from.w,
                from.h,
            );
        }
        // A new rectangle grows from its starting point the way the pointer goes.
        Handle::New => (if delta.x < 0.0 { -1 } else { 1 }, if delta.y < 0.0 { -1 } else { 1 }),
        Handle::Edge { x, y } => (x, y),
    };
    let least = MIN_CROP.min(frame.x).min(frame.y);
    let (mut left, mut top, mut right, mut bottom) = (from.x, from.y, from.right(), from.bottom());
    let Some(ratio) = ratio.filter(|ratio| ratio.is_finite() && *ratio > 0.0) else {
        if x < 0 {
            left = (left + delta.x).clamp(0.0, (right - least).max(0.0));
        }
        if x > 0 {
            right = (right + delta.x).clamp((left + least).min(frame.x), frame.x);
        }
        if y < 0 {
            top = (top + delta.y).clamp(0.0, (bottom - least).max(0.0));
        }
        if y > 0 {
            bottom = (bottom + delta.y).clamp((top + least).min(frame.y), frame.y);
        }
        return PixelRect::new(left, top, right - left, bottom - top);
    };

    // With a shape to keep: the side or corner opposite the one in hand stays where it is (the
    // middle, for a side that is not being dragged), and the rectangle grows from there.
    let anchor_x = match x {
        -1 => right,
        1 => left,
        _ => (left + right) / 2.0,
    };
    let anchor_y = match y {
        -1 => bottom,
        1 => top,
        _ => (top + bottom) / 2.0,
    };
    let room_x = match x {
        -1 => anchor_x,
        1 => frame.x - anchor_x,
        _ => 2.0 * anchor_x.min(frame.x - anchor_x),
    };
    let room_y = match y {
        -1 => anchor_y,
        1 => frame.y - anchor_y,
        _ => 2.0 * anchor_y.min(frame.y - anchor_y),
    };
    let wanted = if x != 0 { from.w + f32::from(x) * delta.x } else { (from.h + f32::from(y) * delta.y) * ratio };
    let width = wanted.max(least * ratio.max(1.0)).min(room_x).min(room_y * ratio).max(0.0);
    let height = width / ratio;
    left = match x {
        -1 => anchor_x - width,
        1 => anchor_x,
        _ => anchor_x - width / 2.0,
    };
    top = match y {
        -1 => anchor_y - height,
        1 => anchor_y,
        _ => anchor_y - height / 2.0,
    };
    PixelRect::new(left, top, width, height)
}

/// The biggest rectangle of the shape `ratio` (width over height) inside `rect`, around the same middle.
fn fit_aspect(rect: PixelRect, ratio: f32) -> PixelRect {
    let (width, height) = if rect.w / rect.h > ratio { (rect.h * ratio, rect.h) } else { (rect.w, rect.w / ratio) };
    PixelRect::new(rect.x + (rect.w - width) / 2.0, rect.y + (rect.h - height) / 2.0, width, height)
}

/// The veil over what the crop leaves out, the frame of what it keeps, and its handles.
fn paint_crop(painter: &Painter, picture: Rect, kept: Rect) {
    let veil = Color32::from_black_alpha(160);
    for rect in [
        Rect::from_min_max(picture.min, pos2(picture.right(), kept.top())),
        Rect::from_min_max(pos2(picture.left(), kept.bottom()), picture.max),
        Rect::from_min_max(pos2(picture.left(), kept.top()), pos2(kept.left(), kept.bottom())),
        Rect::from_min_max(pos2(kept.right(), kept.top()), pos2(picture.right(), kept.bottom())),
    ] {
        if rect.is_positive() {
            painter.rect_filled(rect, 0.0, veil);
        }
    }
    let hair = Stroke::new(1.0, Color32::from_white_alpha(70));
    for third in [1.0 / 3.0, 2.0 / 3.0] {
        let x = kept.left() + kept.width() * third;
        let y = kept.top() + kept.height() * third;
        painter.line_segment([pos2(x, kept.top()), pos2(x, kept.bottom())], hair);
        painter.line_segment([pos2(kept.left(), y), pos2(kept.right(), y)], hair);
    }
    painter.rect_stroke(kept, 0.0, Stroke::new(1.5, Color32::WHITE), Edge::Inside);
    let arm = 18.0f32.min(kept.width() / 2.0).min(kept.height() / 2.0);
    let thick = Stroke::new(3.5, Color32::WHITE);
    for (corner, x, y) in [
        (kept.left_top(), 1.0, 1.0),
        (kept.right_top(), -1.0, 1.0),
        (kept.left_bottom(), 1.0, -1.0),
        (kept.right_bottom(), -1.0, -1.0),
    ] {
        painter.line_segment([corner, corner + vec2(arm * x, 0.0)], thick);
        painter.line_segment([corner, corner + vec2(0.0, arm * y)], thick);
    }
}

// ---------------------------------------------------------------------------
// Small things
// ---------------------------------------------------------------------------

/// Where a point of the screen is in the picture drawn at `picture`, as a fraction of it. A point
/// outside is brought to the edge.
fn unit(picture: Rect, pos: Pos2) -> Point {
    Point::new(
        ((pos.x - picture.left()) / picture.width()).clamp(0.0, 1.0),
        ((pos.y - picture.top()) / picture.height()).clamp(0.0, 1.0),
    )
}

fn color32(color: Color) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r, color.g, color.b, color.a)
}

/// The box behind a text: dark for light letters, light for dark ones.
fn text_background(color: Color) -> Color {
    let light = 0.299 * f32::from(color.r) + 0.587 * f32::from(color.g) + 0.114 * f32::from(color.b);
    if light > 140.0 { Color::rgba(0, 0, 0, 170) } else { Color::rgba(255, 255, 255, 215) }
}

/// An arrow as the editor will draw it: a shaft, and a head 3.5 widths long (`least` at least).
fn arrow(painter: &Painter, from: Pos2, to: Pos2, width: f32, least: f32, color: Color32) {
    let along = to - from;
    let length = along.length();
    if length < 1.0 {
        return;
    }
    let direction = along / length;
    let across = vec2(-direction.y, direction.x);
    let head = (3.5 * width).max(least).min(length * 0.65);
    let wing = (head * 0.5).max(width * 1.6);
    let base = to - direction * head;
    painter.line_segment([from, base], Stroke::new(width, color));
    painter.add(Shape::convex_polygon(vec![to, base + across * wing, base - across * wing], color, Stroke::NONE));
}

/// How a button of the bars looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Plain,
    /// The tool in hand.
    Selected,
    /// Cannot be used now.
    Off,
}

/// A square button with an icon. Returns whether it was clicked.
fn icon_button(ui: &mut Ui, rect: Rect, icon: Icon, tip: &str, look: Look, accent: Color32) -> bool {
    let sense = if look == Look::Off { Sense::hover() } else { Sense::click() };
    let response = ui.interact(rect, egui::Id::unique(("editor-icon", icon as u8 as u64)), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, look != Look::Off, tip));
    let (fill, ink) = match look {
        Look::Selected => (accent, on_color(accent)),
        Look::Plain if response.hovered() => (HOVER, INK),
        Look::Plain => (Color32::TRANSPARENT, INK),
        Look::Off => (Color32::TRANSPARENT, WEAK.gamma_multiply(0.45)),
    };
    ui.painter().rect_filled(rect, 11.0, fill);
    icons::draw(ui.painter(), rect.center(), 21.0, icon, ink);
    let response = response.on_hover_text(tip);
    look != Look::Off && response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// A button with a word on it: filled with `fill`, or outlined without it.
fn label_button(ui: &mut Ui, rect: Rect, label: &str, fill: Option<Color32>) -> bool {
    let response = ui.interact(rect, egui::Id::unique(("editor-button", label)), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let painter = ui.painter();
    let radius = rect.height() / 2.0;
    let ink = match fill {
        Some(fill) => {
            painter.rect_filled(rect, radius, if response.hovered() { mix(fill, Color32::WHITE, 0.14) } else { fill });
            on_color(fill)
        }
        None => {
            painter.rect_filled(rect, radius, if response.hovered() { HOVER } else { Color32::TRANSPARENT });
            painter.rect_stroke(rect, radius, Stroke::new(1.0, LINE), Edge::Inside);
            INK
        }
    };
    painter.text(rect.center(), Align2::CENTER_CENTER, label, fonts::semibold(13.5), ink);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn chip_width(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_owned(), fonts::medium(12.5), INK).size().x + 28.0
}

/// A small rounded choice that is on or off.
fn chip(ui: &mut Ui, rect: Rect, label: &str, on: bool, accent: Color32) -> bool {
    let response = ui.interact(rect, egui::Id::unique(("editor-chip", label)), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let painter = ui.painter();
    let radius = rect.height() / 2.0;
    let ink = if on {
        painter.rect_filled(rect, radius, accent);
        on_color(accent)
    } else {
        painter.rect_filled(rect, radius, if response.hovered() { HOVER } else { Color32::TRANSPARENT });
        painter.rect_stroke(rect, radius, Stroke::new(1.0, LINE), Edge::Inside);
        INK
    };
    painter.text(rect.center(), Align2::CENTER_CENTER, label, fonts::medium(12.5), ink);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// What a row of three sizes is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sizes {
    Stroke,
    Letter,
}

/// Three sizes to choose from, starting at `x` (left at the end of the row). Returns the one chosen,
/// which is `current` unless the user picked another.
fn sizes(ui: &mut Ui, x: &mut f32, middle: f32, kind: Sizes, current: usize, accent: Color32) -> usize {
    let mut chosen = current;
    for index in 0..3 {
        let rect = Rect::from_min_size(pos2(*x, middle - SIZE_BUTTON / 2.0), vec2(SIZE_BUTTON, SIZE_BUTTON));
        let tip = match kind {
            Sizes::Stroke => WIDTHS[index].1,
            Sizes::Letter => TEXT_SIZES[index].1,
        };
        let response = ui.interact(rect, egui::Id::unique(("editor-size", kind as u8, index)), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, tip));
        let on = index == current;
        let (fill, ink) = match (on, response.hovered()) {
            (true, _) => (accent, on_color(accent)),
            (false, true) => (HOVER, INK),
            (false, false) => (Color32::TRANSPARENT, INK),
        };
        let painter = ui.painter();
        painter.rect_filled(rect, 10.0, fill);
        match kind {
            Sizes::Stroke => {
                painter.circle_filled(rect.center(), [2.5, 4.5, 7.5][index], ink);
            }
            Sizes::Letter => {
                let font = fonts::bold([11.0, 15.0, 20.0][index]);
                painter.text(rect.center(), Align2::CENTER_CENTER, "A", font, ink);
            }
        }
        if response.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            chosen = index;
        }
        *x += SIZE_BUTTON + if index < 2 { 4.0 } else { 0.0 };
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Vec2 = vec2(800.0, 600.0);

    fn rect(x: f32, y: f32, w: f32, h: f32) -> PixelRect {
        PixelRect::new(x, y, w, h)
    }

    fn edge(x: i8, y: i8) -> Handle {
        Handle::Edge { x, y }
    }

    #[test]
    fn the_pointer_takes_the_corner_the_side_or_the_whole_crop() {
        let crop = Rect::from_min_size(pos2(100.0, 100.0), vec2(300.0, 200.0));
        assert_eq!(hit(crop, pos2(102.0, 97.0)), edge(-1, -1));
        assert_eq!(hit(crop, pos2(398.0, 305.0)), edge(1, 1));
        assert_eq!(hit(crop, pos2(405.0, 95.0)), edge(1, -1));
        assert_eq!(hit(crop, pos2(250.0, 104.0)), edge(0, -1));
        assert_eq!(hit(crop, pos2(95.0, 200.0)), edge(-1, 0));
        assert_eq!(hit(crop, pos2(250.0, 200.0)), Handle::Move);
        assert_eq!(hit(crop, pos2(40.0, 40.0)), Handle::New, "far from it: a new one starts");
        assert_eq!(hit(crop, pos2(250.0, 330.0)), Handle::New);
    }

    #[test]
    fn a_crop_is_moved_whole_and_stays_inside_the_picture() {
        let from = rect(100.0, 100.0, 300.0, 200.0);
        assert_eq!(drag_crop(from, Handle::Move, vec2(50.0, -20.0), FRAME, None), rect(150.0, 80.0, 300.0, 200.0));
        assert_eq!(drag_crop(from, Handle::Move, vec2(9000.0, 9000.0), FRAME, None), rect(500.0, 400.0, 300.0, 200.0));
        assert_eq!(drag_crop(from, Handle::Move, vec2(-9000.0, -9000.0), FRAME, None), rect(0.0, 0.0, 300.0, 200.0));
    }

    #[test]
    fn sides_and_corners_resize_and_stop_at_the_edge_and_at_the_least_size() {
        let from = rect(100.0, 100.0, 300.0, 200.0);
        assert_eq!(drag_crop(from, edge(1, 0), vec2(100.0, 55.0), FRAME, None), rect(100.0, 100.0, 400.0, 200.0));
        assert_eq!(drag_crop(from, edge(-1, -1), vec2(-40.0, 30.0), FRAME, None), rect(60.0, 130.0, 340.0, 170.0));
        // Past the edge of the picture: the edge.
        assert_eq!(drag_crop(from, edge(1, 1), vec2(9000.0, 9000.0), FRAME, None), rect(100.0, 100.0, 700.0, 500.0));
        assert_eq!(drag_crop(from, edge(-1, -1), vec2(-9000.0, -9000.0), FRAME, None), rect(0.0, 0.0, 400.0, 300.0));
        // Past the other side: the least size, not a rectangle inside out.
        let squeezed = drag_crop(from, edge(1, 1), vec2(-9000.0, -9000.0), FRAME, None);
        assert_eq!(squeezed, rect(100.0, 100.0, MIN_CROP, MIN_CROP));
        let squeezed = drag_crop(from, edge(-1, 0), vec2(9000.0, 0.0), FRAME, None);
        assert_eq!(squeezed, rect(400.0 - MIN_CROP, 100.0, MIN_CROP, 200.0));
    }

    #[test]
    fn a_new_crop_grows_from_where_the_button_went_down() {
        let start = rect(300.0, 300.0, 0.0, 0.0);
        assert_eq!(drag_crop(start, Handle::New, vec2(120.0, 80.0), FRAME, None), rect(300.0, 300.0, 120.0, 80.0));
        assert_eq!(drag_crop(start, Handle::New, vec2(-120.0, -80.0), FRAME, None), rect(180.0, 220.0, 120.0, 80.0));
        assert_eq!(drag_crop(start, Handle::New, vec2(-120.0, 80.0), FRAME, None), rect(180.0, 300.0, 120.0, 80.0));
    }

    #[test]
    fn a_shape_is_kept_while_resizing() {
        let from = rect(100.0, 100.0, 200.0, 200.0);
        // A corner: the opposite corner stays, the width follows the pointer, the height follows the width.
        assert_eq!(drag_crop(from, edge(1, 1), vec2(100.0, 5.0), FRAME, Some(1.0)), rect(100.0, 100.0, 300.0, 300.0));
        assert_eq!(drag_crop(from, edge(-1, -1), vec2(-50.0, 0.0), FRAME, Some(1.0)), rect(50.0, 50.0, 250.0, 250.0));
        // A side: the rectangle grows around the middle of the other direction.
        assert_eq!(drag_crop(from, edge(1, 0), vec2(100.0, 0.0), FRAME, Some(1.0)), rect(100.0, 50.0, 300.0, 300.0));
        let flat = rect(300.0, 100.0, 200.0, 100.0);
        assert_eq!(drag_crop(flat, edge(0, 1), vec2(0.0, 50.0), FRAME, Some(2.0)), rect(250.0, 100.0, 300.0, 150.0));
        // ... and no further than the picture goes on either side of that middle.
        assert_eq!(drag_crop(from, edge(0, 1), vec2(0.0, 100.0), FRAME, Some(2.0)), rect(0.0, 100.0, 400.0, 200.0));
        // The picture's edge stops it, in the shape asked for.
        let most = drag_crop(from, edge(1, 1), vec2(9000.0, 9000.0), FRAME, Some(1.0));
        assert_eq!(most, rect(100.0, 100.0, 500.0, 500.0), "the bottom is reached first");
        let wide = drag_crop(from, edge(1, 1), vec2(9000.0, 9000.0), FRAME, Some(16.0 / 9.0));
        assert!((wide.w / wide.h - 16.0 / 9.0).abs() < 1e-3 && wide.right() <= FRAME.x + 0.01, "{wide:?}");
        // Never thinner than the least size on its short side.
        let least = drag_crop(from, edge(1, 1), vec2(-9000.0, -9000.0), FRAME, Some(2.0));
        assert_eq!(least, rect(100.0, 100.0, 2.0 * MIN_CROP, MIN_CROP));
    }

    #[test]
    fn a_shape_is_fitted_inside_the_crop_there_is() {
        assert_eq!(fit_aspect(rect(0.0, 0.0, 800.0, 600.0), 1.0), rect(100.0, 0.0, 600.0, 600.0));
        assert_eq!(fit_aspect(rect(100.0, 100.0, 300.0, 300.0), 2.0), rect(100.0, 175.0, 300.0, 150.0));
        assert_eq!(Aspect::FourThree.ratio(false), Some(4.0 / 3.0));
        assert_eq!(Aspect::FourThree.ratio(true), Some(0.75));
        assert_eq!(Aspect::Free.ratio(true), None);
    }

    #[test]
    fn a_point_of_the_screen_is_a_fraction_of_the_picture() {
        let picture = Rect::from_min_size(pos2(100.0, 50.0), vec2(400.0, 200.0));
        assert_eq!(unit(picture, pos2(100.0, 50.0)), Point::new(0.0, 0.0));
        assert_eq!(unit(picture, pos2(300.0, 150.0)), Point::new(0.5, 0.5));
        assert_eq!(unit(picture, pos2(900.0, -40.0)), Point::new(1.0, 0.0), "outside: brought to the edge");
    }

    #[test]
    fn a_text_gets_a_box_it_can_be_read_on() {
        assert_eq!(text_background(Color::WHITE), Color::rgba(0, 0, 0, 170));
        assert_eq!(text_background(Color::rgb(0xff, 0xd6, 0x0a)), Color::rgba(0, 0, 0, 170), "yellow is light");
        assert_eq!(text_background(Color::BLACK), Color::rgba(255, 255, 255, 215));
        assert_eq!(text_background(Color::rgb(0x0a, 0x84, 0xff)), Color::rgba(255, 255, 255, 215), "blue is dark");
    }

    #[test]
    fn the_tools_have_a_place_a_name_and_a_width() {
        assert_eq!(Tool::DRAWING.len(), 8);
        assert!(!Tool::DRAWING.contains(&Tool::Crop));
        let state = State { tool: Tool::Marker, ..State::default() };
        assert_eq!(state.stroke_pixels(1000.0), 8.0 * MARKER_WIDER, "the middle width, three times wider");
        let state = State { tool: Tool::Pen, width: 0, ..State::default() };
        assert_eq!(state.stroke_pixels(1000.0), 4.0);
        assert_eq!(state.stroke_pixels(100.0), 2.0, "never thinner than two pixels");
        assert_eq!(state.text_pixels(1000.0), 55.0);
    }
}
