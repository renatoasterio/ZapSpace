//! The typeface: the system's own, in four weights. San Francisco on macOS; on
//! Windows 11 Segoe UI Variable, which has the same kind of weight axis; on Linux
//! Ubuntu Sans (Ubuntu 24.04 and later) or else GNOME's Cantarell, both variable too.
//!
//! The file is memory-mapped by `fontique` (the crate egui's own font provider
//! uses), so the 7.8 MB variable font costs address space, not memory: only the
//! pages of the glyphs that are drawn are ever read, and the system shares them
//! with every other app. One file serves all the weights: each weight is the
//! same font with another value on its `wght` axis, and each one is a family of
//! its own for egui (`medium`, `semibold`, `bold`; the regular weight is the
//! proportional family).
//!
//! If the machine has no such file, egui's built-in fonts stay in charge, the
//! four weights all look alike, and the window works the same.

use std::path::Path;
use std::sync::{Arc, LazyLock};

use eframe::egui::epaint::text::VariationCoords;
use eframe::egui::{Context, FontData, FontDefinitions, FontFamily, FontId, FontTweak};
use fontique::{SourceCache, SourceCacheOptions, SourceId, SourceInfo, SourceKind};

/// The system font on macOS 11 and later: San Francisco, with its weight axis.
#[cfg(target_os = "macos")]
const SYSTEM_FONTS: &[&str] = &["/System/Library/Fonts/SFNS.ttf"];

/// The system font on Windows 11: Segoe UI Variable, with its weight axis. Windows 10
/// has no variable Segoe, so it gets egui's own fonts.
#[cfg(windows)]
const SYSTEM_FONTS: &[&str] = &[r"C:\Windows\Fonts\SegUIVar.ttf"];

/// Linux: the first of these the machine has. Ubuntu Sans is Ubuntu's own font since
/// 24.04; Cantarell is GNOME's. Both have a weight axis. Without either, egui's fonts.
#[cfg(not(any(target_os = "macos", windows)))]
const SYSTEM_FONTS: &[&str] = &[
    "/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf",
    "/usr/share/fonts/opentype/cantarell/Cantarell-VF.otf",
    "/usr/share/fonts/cantarell/Cantarell-VF.otf",
];

/// The system font file this machine has, if any.
fn system_font() -> Option<&'static str> {
    SYSTEM_FONTS.iter().copied().find(|path| Path::new(path).is_file())
}

/// Shared bytes of a font file, as epaint wants them.
type Bytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// How heavy each weight is on the font's `wght` axis (100 to 900).
const REGULAR: f32 = 400.0;
const MEDIUM: f32 = 500.0;
const SEMIBOLD: f32 = 600.0;
const BOLD: f32 = 700.0;

static MEDIUM_FAMILY: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("medium".into()));
static SEMIBOLD_FAMILY: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("semibold".into()));
static BOLD_FAMILY: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("bold".into()));

/// Body text.
pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Names in a list, small labels that must stand out a little.
pub fn medium(size: f32) -> FontId {
    FontId::new(size, MEDIUM_FAMILY.clone())
}

/// Titles and what is unread.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, SEMIBOLD_FAMILY.clone())
}

/// The biggest headings.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, BOLD_FAMILY.clone())
}

/// Letters of one width: a piece of code inside a message.
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Maps the system font into memory. `None` when the file is not there.
fn map_system_font() -> Option<Bytes> {
    let mut cache = SourceCache::new(SourceCacheOptions::default());
    let source = SourceInfo::new(SourceId::new(), SourceKind::Path(Arc::from(Path::new(system_font()?))));
    let (bytes, _id) = cache.get(&source)?.into_raw_parts();
    Some(bytes)
}

/// egui's own fonts with the four weights of `bytes` put in front of them, so
/// that what the font lacks (emoji, symbols) still comes from the fallbacks.
fn definitions(bytes: &Bytes) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let fallbacks = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let weights = [
        ("regular", FontFamily::Proportional, REGULAR),
        ("medium", MEDIUM_FAMILY.clone(), MEDIUM),
        ("semibold", SEMIBOLD_FAMILY.clone(), SEMIBOLD),
        ("bold", BOLD_FAMILY.clone(), BOLD),
    ];
    for (name, family, weight) in weights {
        let key = format!("sf-{name}");
        let tweak = FontTweak { coords: VariationCoords::new([(b"wght", weight)]), ..FontTweak::default() };
        fonts.font_data.insert(key.clone(), Arc::new(FontData::from_blob(bytes.clone(), 0).tweak(tweak)));
        let mut chain = vec![key];
        chain.extend(fallbacks.iter().cloned());
        fonts.families.insert(family, chain);
    }
    fonts
}

/// Installs the typeface. Call once, before the first frame.
pub fn install(ctx: &Context) {
    match map_system_font() {
        Some(bytes) => ctx.set_fonts(definitions(&bytes)),
        None => tracing::warn!("none of {SYSTEM_FONTS:?} was found: using egui's own fonts"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_weight_is_a_family_that_falls_back_to_the_default_fonts() {
        let bytes: Bytes = Arc::new(vec![0_u8; 8]);
        let fonts = definitions(&bytes);
        let regular = &fonts.families[&FontFamily::Proportional];
        assert_eq!(regular[0], "sf-regular");
        assert!(regular.len() > 1, "the default fonts stay behind it: {regular:?}");
        for (family, key) in
            [(&*MEDIUM_FAMILY, "sf-medium"), (&*SEMIBOLD_FAMILY, "sf-semibold"), (&*BOLD_FAMILY, "sf-bold")]
        {
            let chain = &fonts.families[family];
            assert_eq!(chain[0], key);
            assert_eq!(chain[1..], regular[1..], "the same fallbacks as the regular weight");
        }
        // The four weights share one file: nothing is copied.
        let first = &fonts.font_data["sf-regular"].font;
        assert!(Arc::ptr_eq(first, &fonts.font_data["sf-bold"].font));
    }

    #[test]
    fn the_system_font_has_the_weights_we_ask_of_it() {
        if system_font().is_none() {
            return; // Not a system that has it: the window falls back to egui's fonts.
        }
        let bytes = map_system_font().expect("the file exists, so it maps");
        let axes = FontData::from_blob(bytes, 0).variation_axes();
        let weight = axes.iter().find(|axis| axis.tag == "wght").expect("a weight axis");
        for wanted in [REGULAR, MEDIUM, SEMIBOLD, BOLD] {
            assert!(weight.range.min <= wanted && wanted <= weight.range.max, "{wanted} is outside {:?}", weight.range);
        }
    }
}
