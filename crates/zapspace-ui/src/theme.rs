//! Colours and spacing, for each look of the window: light, dark, and the one of neon lights.
//!
//! Unless the user picks a look, the window follows the system appearance (egui reads it from the OS). Each
//! account has a colour of its own and it shows up on the rail, in the chat list,
//! in the conversation header and in the bubbles of what the user writes, so that
//! it is never unclear which number a message will leave from.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use eframe::egui::{self, Color32, Context, CornerRadius, Stroke, Theme, vec2};
use zapspace_model::Rgb;

pub fn account_color(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.0, rgb.1, rgb.2)
}

/// `base` moved `amount` (0 to 1) of the way towards `over`.
pub fn mix(base: Color32, over: Color32, amount: f32) -> Color32 {
    let blend = |a: u8, b: u8| (f32::from(a) * (1.0 - amount) + f32::from(b) * amount).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(blend(base.r(), over.r()), blend(base.g(), over.g()), blend(base.b(), over.b()))
}

/// The card a status of words sits on, for an account of this colour: dark enough for
/// white words to read on it.
pub fn status_card(account: Color32) -> Color32 {
    mix(account, Color32::BLACK, 0.55)
}

/// Black or white, whichever reads better on `background`.
pub fn on_color(background: Color32) -> Color32 {
    let channel = |value: u8| {
        let value = f32::from(value) / 255.0;
        if value <= 0.039_28 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    let luminance =
        0.2126 * channel(background.r()) + 0.7152 * channel(background.g()) + 0.0722 * channel(background.b());
    if luminance > 0.30 { Color32::from_rgb(0x0b, 0x14, 0x1a) } else { Color32::WHITE }
}

/// Avatar backgrounds for contacts, picked by [`crate::format::tint_index`]. White letters read on all of them.
pub const AVATARS: [Color32; 8] = [
    Color32::from_rgb(0x4f, 0x7d, 0xd9),
    Color32::from_rgb(0xc2, 0x5b, 0x8c),
    Color32::from_rgb(0x3f, 0x9a, 0x7a),
    Color32::from_rgb(0xb9, 0x7c, 0x2c),
    Color32::from_rgb(0x84, 0x5b, 0xc4),
    Color32::from_rgb(0x2f, 0x93, 0xb0),
    Color32::from_rgb(0xc2, 0x5d, 0x4d),
    Color32::from_rgb(0x66, 0x77, 0x85),
];

/// How the window looks, as the user chose it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// Light or dark, with the system.
    #[default]
    System,
    Light,
    Dark,
    /// Dark, with neon lights that move.
    Neon,
}

/// The look in use. One for the whole program: there is one window.
static LOOK: AtomicU8 = AtomicU8::new(0);
/// Where the look is kept between runs; nowhere in the demo.
static KEPT: OnceLock<Option<PathBuf>> = OnceLock::new();

impl Look {
    pub const ALL: [Self; 4] = [Self::System, Self::Light, Self::Dark, Self::Neon];

    /// What the user reads.
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "Igual ao sistema",
            Self::Light => "Claro",
            Self::Dark => "Escuro",
            Self::Neon => "Futurista",
        }
    }

    /// What is written in the file and taken on the command line.
    pub fn word(self) -> &'static str {
        match self {
            Self::System => "sistema",
            Self::Light => "claro",
            Self::Dark => "escuro",
            Self::Neon => "futurista",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        match word.trim() {
            "sistema" | "system" => Some(Self::System),
            "claro" | "light" => Some(Self::Light),
            "escuro" | "dark" => Some(Self::Dark),
            "futurista" | "neon" => Some(Self::Neon),
            _ => None,
        }
    }

    /// The look in use.
    pub fn current() -> Self {
        Self::ALL[usize::from(LOOK.load(Ordering::Relaxed)) % Self::ALL.len()]
    }
}

/// Says where the look is kept between runs, and reads what is there. Call once, before [`install`].
pub fn keep_in(file: Option<PathBuf>) -> Look {
    let kept = KEPT.get_or_init(|| file);
    kept.as_ref()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|word| Look::from_word(&word))
        .unwrap_or_default()
}

/// The file beside the look's that says the list of chats is kept narrow.
fn narrow_file() -> Option<PathBuf> {
    KEPT.get()?.as_ref().map(|file| file.with_file_name("lista-estreita"))
}

/// Whether the list of chats was left narrow (faces only) in the last run.
pub fn narrow_list() -> bool {
    narrow_file().is_some_and(|file| file.is_file())
}

/// Keeps for the next runs whether the list of chats is narrow.
pub fn keep_narrow_list(narrow: bool) {
    let Some(file) = narrow_file() else {
        return;
    };
    let kept = if narrow { std::fs::write(&file, "1") } else { std::fs::remove_file(&file) };
    if let Err(error) = kept
        && (narrow || error.kind() != std::io::ErrorKind::NotFound)
    {
        tracing::warn!(%error, "the width of the list of chats could not be kept");
    }
}

/// The file beside the look's that says calls arrive without ringing.
fn silent_calls_file() -> Option<PathBuf> {
    KEPT.get()?.as_ref().map(|file| file.with_file_name("ligacoes-sem-toque"))
}

/// Whether calls were left to arrive without ringing in the last run.
pub fn silent_calls() -> bool {
    silent_calls_file().is_some_and(|file| file.is_file())
}

/// Keeps for the next runs whether calls arrive without ringing.
pub fn keep_silent_calls(silent: bool) {
    let Some(file) = silent_calls_file() else {
        return;
    };
    let kept = if silent { std::fs::write(&file, "1") } else { std::fs::remove_file(&file) };
    if let Err(error) = kept
        && (silent || error.kind() != std::io::ErrorKind::NotFound)
    {
        tracing::warn!(%error, "whether calls ring could not be kept");
    }
}

/// The file beside the look's that says messages arrive with no banner and no sound.
fn silent_messages_file() -> Option<PathBuf> {
    KEPT.get()?.as_ref().map(|file| file.with_file_name("mensagens-sem-aviso"))
}

/// Whether messages were left to arrive without being told of in the last run.
pub fn silent_messages() -> bool {
    silent_messages_file().is_some_and(|file| file.is_file())
}

/// Keeps for the next runs whether messages arrive without being told of.
pub fn keep_silent_messages(silent: bool) {
    let Some(file) = silent_messages_file() else {
        return;
    };
    let kept = if silent { std::fs::write(&file, "1") } else { std::fs::remove_file(&file) };
    if let Err(error) = kept
        && (silent || error.kind() != std::io::ErrorKind::NotFound)
    {
        tracing::warn!(%error, "whether messages are told of could not be kept");
    }
}

/// Changes the look of the window, now and for the next runs.
pub fn set_look(ctx: &Context, look: Look) {
    use_look(ctx, look);
    if let Some(Some(file)) = KEPT.get()
        && let Err(error) = std::fs::write(file, look.word())
    {
        tracing::warn!(%error, "the look of the window could not be kept");
    }
}

/// Changes the look of the window for this run only.
pub fn use_look(ctx: &Context, look: Look) {
    LOOK.store(Look::ALL.iter().position(|known| *known == look).unwrap_or(0) as u8, Ordering::Relaxed);
    ctx.set_theme(match look {
        Look::System => egui::ThemePreference::System,
        Look::Light => egui::ThemePreference::Light,
        Look::Dark | Look::Neon => egui::ThemePreference::Dark,
    });
    install(ctx);
    ctx.request_repaint();
}

/// How far along a movement that repeats every `period` seconds the window is, from 0 to 1.
/// Asks for the next frame of it, a few times a second and only while the window is in
/// front: lights that move are not worth a busy processor behind another window.
pub fn beat(ctx: &Context, period: f64) -> f32 {
    let (time, focused) = ctx.input(|input| (input.time, input.focused));
    if focused {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    ((time / period).fract()) as f32
}

/// The colours the drawing code needs that egui's own visuals do not name.
///
/// The layers go from the outside in: the rail of accounts, the chat list, the
/// conversation. In the dark appearance each is a step lighter than the one
/// before it, so that the eye reads the structure without lines.
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// The look of neon lights: what glows and moves is drawn only in it.
    pub neon: bool,
    /// The strip of accounts on the far left.
    pub rail: Color32,
    /// Behind the messages.
    pub canvas: Color32,
    /// The chat list and the conversation header.
    pub panel: Color32,
    /// Search field, composer, anything that sits on a panel.
    pub raised: Color32,
    pub line: Color32,
    pub text: Color32,
    pub weak: Color32,
    /// Bubbles of what the others write.
    pub incoming: Color32,
    pub selected: Color32,
    pub hover: Color32,
    /// A strip that asks for attention.
    pub warning: Color32,
    pub warning_text: Color32,
    /// The colour of WhatsApp, for what belongs to no account in particular.
    pub accent: Color32,
    /// Notification counters on the rail, and what destroys.
    pub alert: Color32,
}

impl Palette {
    /// A web address inside a message.
    pub fn link(&self) -> Color32 {
        if self.dark { Color32::from_rgb(0x7c, 0xc4, 0xff) } else { Color32::from_rgb(0x0a, 0x5f, 0xc2) }
    }
}

/// A connection that works, as the dot on an account's tile shows it.
pub const ONLINE: Color32 = Color32::from_rgb(0x2e, 0xd5, 0x73);
/// One that is on its way.
pub const BUSY: Color32 = Color32::from_rgb(0xf5, 0xb8, 0x3d);
/// One that needs the user.
pub const BROKEN: Color32 = Color32::from_rgb(0xf1, 0x5c, 0x6d);

impl Palette {
    /// The second light of the neon look, beside [`Self::accent`].
    pub const GLOW: Color32 = Color32::from_rgb(0xd9, 0x46, 0xef);

    /// The colours of the look in use, for the appearance egui is in.
    pub fn of(dark: bool) -> Self {
        if dark && Look::current() == Look::Neon { Self::neon() } else { Self::plain(dark) }
    }

    /// Deep blue night, with cyan for what is alive.
    pub fn neon() -> Self {
        Self {
            dark: true,
            neon: true,
            rail: Color32::from_rgb(0x04, 0x05, 0x10),
            canvas: Color32::from_rgb(0x06, 0x07, 0x18),
            panel: Color32::from_rgb(0x0b, 0x0d, 0x24),
            raised: Color32::from_rgb(0x17, 0x1b, 0x3d),
            line: Color32::from_rgb(0x24, 0x2a, 0x5c),
            text: Color32::from_rgb(0xea, 0xee, 0xff),
            weak: Color32::from_rgb(0x94, 0x9d, 0xcf),
            incoming: Color32::from_rgb(0x17, 0x1b, 0x3d),
            selected: Color32::from_rgb(0x23, 0x29, 0x5e),
            hover: Color32::from_rgb(0x13, 0x16, 0x34),
            warning: Color32::from_rgb(0x3d, 0x2f, 0x10),
            warning_text: Color32::from_rgb(0xf3, 0xd5, 0x8a),
            accent: Color32::from_rgb(0x22, 0xd3, 0xee),
            alert: Color32::from_rgb(0xff, 0x4d, 0x8d),
        }
    }

    /// The light and the dark look.
    pub fn plain(dark: bool) -> Self {
        if dark {
            Self {
                dark,
                neon: false,
                rail: Color32::from_rgb(0x08, 0x0e, 0x12),
                canvas: Color32::from_rgb(0x0b, 0x14, 0x1a),
                panel: Color32::from_rgb(0x11, 0x1b, 0x21),
                raised: Color32::from_rgb(0x20, 0x2c, 0x33),
                line: Color32::from_rgb(0x20, 0x2b, 0x32),
                text: Color32::from_rgb(0xe9, 0xed, 0xef),
                weak: Color32::from_rgb(0x8a, 0x9a, 0xa4),
                incoming: Color32::from_rgb(0x20, 0x2c, 0x33),
                selected: Color32::from_rgb(0x2a, 0x39, 0x42),
                hover: Color32::from_rgb(0x19, 0x25, 0x2c),
                warning: Color32::from_rgb(0x4a, 0x3a, 0x12),
                warning_text: Color32::from_rgb(0xf3, 0xd5, 0x8a),
                accent: Color32::from_rgb(0x00, 0xa8, 0x84),
                alert: Color32::from_rgb(0xf2, 0x4a, 0x5d),
            }
        } else {
            Self {
                dark,
                neon: false,
                rail: Color32::from_rgb(0xdd, 0xe3, 0xe8),
                canvas: Color32::from_rgb(0xed, 0xf0, 0xf3),
                panel: Color32::from_rgb(0xff, 0xff, 0xff),
                raised: Color32::from_rgb(0xf0, 0xf2, 0xf5),
                line: Color32::from_rgb(0xe4, 0xe7, 0xea),
                text: Color32::from_rgb(0x11, 0x1b, 0x21),
                weak: Color32::from_rgb(0x5a, 0x6b, 0x75),
                incoming: Color32::WHITE,
                selected: Color32::from_rgb(0xe6, 0xea, 0xed),
                hover: Color32::from_rgb(0xf4, 0xf6, 0xf7),
                warning: Color32::from_rgb(0xff, 0xf1, 0xc7),
                warning_text: Color32::from_rgb(0x6b, 0x4e, 0x00),
                accent: Color32::from_rgb(0x00, 0x8a, 0x6e),
                alert: Color32::from_rgb(0xe0, 0x3a, 0x4d),
            }
        }
    }

    pub fn of_ui(ui: &egui::Ui) -> Self {
        Self::of(ui.visuals().dark_mode)
    }

    /// The bubble of a message the user wrote, tinted by the account it left from.
    pub fn outgoing(&self, account: Color32) -> Color32 {
        if self.dark { mix(self.canvas, account, 0.36) } else { mix(Color32::WHITE, account, 0.22) }
    }

    /// The top of the conversation: the canvas with a breath of the account's colour,
    /// so that it is never in doubt which number is on screen.
    pub fn wash(&self, account: Color32) -> Color32 {
        mix(self.canvas, account, if self.dark { 0.11 } else { 0.16 })
    }

    /// The fill of an account's name where it sits on a panel (the chip in a chat row).
    pub fn chip_fill(&self, account: Color32) -> Color32 {
        mix(self.panel, account, if self.dark { 0.24 } else { 0.15 })
    }

    /// Writing in the colour of an account that still reads on [`Self::chip_fill`].
    pub fn chip_text(&self, account: Color32) -> Color32 {
        if self.dark { mix(account, Color32::WHITE, 0.30) } else { mix(account, Color32::BLACK, 0.42) }
    }

    /// An account colour made quieter, for the tile of an account that is not the one on screen.
    pub fn muted_tile(&self, account: Color32) -> Color32 {
        mix(self.rail, account, if self.dark { 0.74 } else { 0.86 })
    }
}

/// Sets the look of every widget, for both appearances. Called again when the look changes.
pub fn install(ctx: &Context) {
    for theme in [Theme::Dark, Theme::Light] {
        let palette = Palette::of(theme == Theme::Dark);
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = vec2(8.0, 6.0);
            style.spacing.button_padding = vec2(12.0, 6.0);
            style.spacing.scroll.bar_width = 8.0;
            style.spacing.scroll.floating = true;
            style.interaction.selectable_labels = false;
            let visuals = &mut style.visuals;
            visuals.panel_fill = palette.panel;
            visuals.window_fill = palette.panel;
            visuals.extreme_bg_color = palette.raised;
            visuals.faint_bg_color = palette.raised;
            visuals.override_text_color = Some(palette.text);
            visuals.weak_text_color = Some(palette.weak);
            visuals.window_stroke = Stroke::new(1.0, palette.line);
            visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.line);
            visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);
            visuals.widgets.inactive.bg_fill = palette.raised;
            visuals.widgets.inactive.weak_bg_fill = palette.raised;
            visuals.widgets.hovered.weak_bg_fill = palette.hover;
            visuals.widgets.hovered.bg_fill = palette.hover;
            visuals.selection.bg_fill = mix(palette.panel, Color32::from_rgb(0x34, 0xb7, 0xf1), 0.55);
            // Round, like the rest of the window: buttons, fields, menus and dialogs.
            let rounded = CornerRadius::same(10);
            let widgets = &mut visuals.widgets;
            for state in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                state.corner_radius = rounded;
            }
            visuals.menu_corner_radius = rounded;
            visuals.window_corner_radius = CornerRadius::same(18);
        });
    }
}

/// The WCAG contrast ratio of two colours: 1 (none) to 21 (black on white).
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let luminance = |color: Color32| {
        let channel = |value: u8| {
            let value = f32::from(value) / 255.0;
            if value <= 0.039_28 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Whether everything an account's colour is painted under still reads, in every look of the
/// window: the messages on its bubbles, its name on its chip and the letter on its tile. The
/// colours a user picks are held to it.
pub fn legible(account: Color32) -> bool {
    [Palette::plain(true), Palette::plain(false), Palette::neon()].iter().all(|palette| {
        contrast(palette.text, palette.outgoing(account)) >= 7.0
            && contrast(palette.chip_text(account), palette.chip_fill(account)) >= 4.5
            && contrast(on_color(account), account) >= 3.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_look_has_a_word_that_brings_it_back() {
        for look in Look::ALL {
            assert_eq!(Look::from_word(look.word()), Some(look));
        }
        assert_eq!(Look::from_word(" futurista\n"), Some(Look::Neon));
        assert_eq!(Look::from_word("roxo"), None);
    }

    #[test]
    fn mixing_moves_between_the_two_colours() {
        let (black, white) = (Color32::BLACK, Color32::WHITE);
        assert_eq!(mix(black, white, 0.0), black);
        assert_eq!(mix(black, white, 1.0), white);
        assert_eq!(mix(black, white, 0.5), Color32::from_rgb(128, 128, 128));
    }

    #[test]
    fn text_on_an_account_colour_is_legible() {
        // Light account colours get dark text, dark ones white.
        assert_eq!(on_color(account_color(Rgb(0x25, 0xd3, 0x66))), Color32::from_rgb(0x0b, 0x14, 0x1a));
        assert_eq!(on_color(account_color(Rgb(0xff, 0x9f, 0x1c))), Color32::from_rgb(0x0b, 0x14, 0x1a));
        assert_eq!(on_color(account_color(Rgb(0xa2, 0x59, 0xff))), Color32::WHITE);
        assert_eq!(on_color(Color32::BLACK), Color32::WHITE);
    }

    #[test]
    fn what_the_user_wrote_stands_out_from_what_they_received_in_both_appearances() {
        for palette in [Palette::plain(true), Palette::plain(false), Palette::neon()] {
            for color in crate::engine::ACCOUNT_COLORS {
                assert_ne!(palette.outgoing(account_color(color)), palette.incoming);
            }
        }
    }

    #[test]
    fn writing_reads_on_every_account_colour_in_both_appearances() {
        for palette in [Palette::plain(true), Palette::plain(false), Palette::neon()] {
            for color in crate::engine::ACCOUNT_COLORS {
                let account = account_color(color);
                let appearance = if palette.neon {
                    "neon"
                } else if palette.dark {
                    "dark"
                } else {
                    "light"
                };
                let message = contrast(palette.text, palette.outgoing(account));
                assert!(message >= 7.0, "message text on the bubble of {color:?} ({appearance}): {message:.1}");
                let chip = contrast(palette.chip_text(account), palette.chip_fill(account));
                assert!(chip >= 4.5, "account name on its chip, {color:?} ({appearance}): {chip:.1}");
                // The letter of a tile is large and bold, which WCAG holds to 3:1.
                let tile = contrast(on_color(account), account);
                assert!(tile >= 3.0, "letter on the tile of {color:?}: {tile:.1}");
            }
            // What is said in a muted voice still has to be readable on the panel and on the canvas.
            assert!(contrast(palette.weak, palette.panel) >= 4.5);
            assert!(contrast(palette.weak, palette.canvas) >= 4.5);
        }
    }
}
