//! The signs that dress words (`*bold*`, `_italic_`, a list) in a box where text is
//! written: the keys that put them around what is selected, the menu of the right click
//! that does the same, the key that breaks a line going on with a list, and the words
//! shown dressed as they are typed, with their signs pale beside them.
//!
//! What a sign is and where it counts is told by `zapspace_model::markup`; here is only
//! what a text box of the window does with that. The box is egui's own: this goes around
//! it, [`Signs::keys`] before it is shown, [`Signs::layout`] as its layouter and
//! [`Signs::menu`] after it.

use std::ops::Range;
use std::sync::Arc;

use eframe::egui::text::{CCursor, CCursorRange, LayoutJob};
use eframe::egui::{Galley, Id, Key, Modifiers, Response, Stroke, TextEdit, TextFormat, Ui};
use zapspace_model::markup::{self, Bit, Mark, Part};

use super::icons::Icon;
use super::menu;
use crate::fonts;
use crate::theme::Palette;

/// What a text box remembers between frames to work its signs.
#[derive(Default)]
pub struct Signs {
    /// The text the signs were last read in, and what was read: it is read again only
    /// when the text changes, not on every frame.
    read: Option<(String, Vec<Bit>)>,
    /// The box, as egui knows it, once it was shown.
    id: Option<Id>,
    /// What was selected (in letters) before the pointer was last pressed: a right click
    /// puts the cursor where it lands, and the menu it opens is about what was selected.
    selected: Option<Range<usize>>,
    /// The menu is open, or about to be: `selected` is kept as it is.
    held: bool,
}

/// What can be done to what is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Wrap(Mark),
    /// A list: numbered or not.
    List(bool),
}

/// A line of the menu: icon, words, what it does and the key that does it (with Shift or
/// not, and the letter).
type Line = (Icon, &'static str, Act, Option<(bool, &'static str)>);

/// The lines of the menu, in order.
const ACTS: [Line; 6] = [
    (Icon::Bold, "Negrito", Act::Wrap(Mark::Bold), Some((false, "B"))),
    (Icon::Italic, "Itálico", Act::Wrap(Mark::Italic), Some((false, "I"))),
    (Icon::Strike, "Riscado", Act::Wrap(Mark::Strike), Some((true, "X"))),
    (Icon::Code, "Código", Act::Wrap(Mark::Code), None),
    (Icon::List, "Lista", Act::List(false), None),
    (Icon::Numbered, "Lista numerada", Act::List(true), None),
];

/// The place, in bytes, of the letter at `index`.
fn byte_at(text: &str, index: usize) -> usize {
    text.char_indices().nth(index).map_or(text.len(), |(byte, _)| byte)
}

/// How many letters come before the byte at `at`.
fn letter_at(text: &str, at: usize) -> usize {
    text[..at.min(text.len())].chars().count()
}

/// What `act` makes of `text` with these letters selected: the new text and what is
/// selected in it, in letters. `None` when the text would be longer than the box takes.
fn done(text: &str, selected: Range<usize>, act: Act, most: Option<usize>) -> Option<(String, Range<usize>)> {
    let bytes = byte_at(text, selected.start)..byte_at(text, selected.end);
    let (new, chosen) = match act {
        Act::Wrap(mark) => markup::wrap(text, bytes, mark),
        Act::List(numbered) => markup::list(text, bytes, numbered),
    };
    if most.is_some_and(|most| new.chars().count() > most) {
        return None;
    }
    let letters = letter_at(&new, chosen.start)..letter_at(&new, chosen.end);
    Some((new, letters))
}

impl Signs {
    /// What is selected in the box right now, in letters and in order.
    fn selection(ui: &Ui, id: Id) -> Option<Range<usize>> {
        let range = TextEdit::load_state(ui.ctx(), id)?.cursor.char_range()?;
        let [from, to] = range.sorted_cursors();
        Some(from.index.0..to.index.0)
    }

    /// Selects these letters in the box.
    fn select(ui: &Ui, id: Id, letters: Range<usize>) {
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(letters.start), CCursor::new(letters.end))));
        state.store(ui.ctx(), id);
        ui.ctx().request_repaint();
    }

    /// The keys, taken before the box sees them: ⌘B, ⌘I and ⌘⇧X (Ctrl elsewhere) dress
    /// what is selected, and the key that breaks the line goes on with a list. `most` is
    /// the longest text the box takes. Returns whether the text changed.
    pub fn keys(&mut self, ui: &Ui, text: &mut String, most: Option<usize>, line_break: Modifiers) -> bool {
        let Some(id) = self.id.filter(|id| ui.memory(|memory| memory.has_focus(*id))) else {
            return false;
        };
        let Some(selected) = Self::selection(ui, id) else {
            return false;
        };
        let act = ui.input_mut(|input| {
            // The one with Shift first: without it, it would be taken for the other.
            if input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::X) {
                Some(Act::Wrap(Mark::Strike))
            } else if input.consume_key(Modifiers::COMMAND, Key::B) {
                Some(Act::Wrap(Mark::Bold))
            } else if input.consume_key(Modifiers::COMMAND, Key::I) {
                Some(Act::Wrap(Mark::Italic))
            } else {
                None
            }
        });
        if let Some(act) = act {
            return self.apply(ui, id, text, selected, act, most);
        }
        // On a line of a list, the break goes on with the list, or ends it.
        if selected.is_empty()
            && ui.input(|input| input.key_pressed(Key::Enter) && input.modifiers == line_break)
            && let Some((new, cursor)) = markup::next_line(text, byte_at(text, selected.start))
            && most.is_none_or(|most| new.chars().count() <= most)
        {
            ui.input_mut(|input| input.consume_key(line_break, Key::Enter));
            let cursor = letter_at(&new, cursor);
            *text = new;
            Self::select(ui, id, cursor..cursor);
            return true;
        }
        false
    }

    fn apply(
        &mut self,
        ui: &Ui,
        id: Id,
        text: &mut String,
        selected: Range<usize>,
        act: Act,
        most: Option<usize>,
    ) -> bool {
        let Some((new, letters)) = done(text, selected, act, most) else {
            return false;
        };
        *text = new;
        self.selected = Some(letters.clone());
        Self::select(ui, id, letters);
        true
    }

    /// The text laid out for the box: the words dressed as their signs say, and the signs
    /// pale. The signs are read only when the text is another than the last time.
    pub fn layout(&mut self, ui: &Ui, text: &str, wrap: f32, size: f32, palette: &Palette) -> Arc<Galley> {
        let plain = TextFormat::simple(fonts::regular(size), palette.text);
        let mut job = LayoutJob::default();
        job.wrap.max_width = wrap;
        if !markup::may_have_signs(text) {
            job.append(text, 0.0, plain);
            return ui.fonts_mut(|fonts| fonts.layout_job(job));
        }
        if self.read.as_ref().is_none_or(|(read, _)| read != text) {
            self.read = Some((text.to_owned(), markup::bits(text)));
        }
        let bits = self.read.as_ref().map_or(&[][..], |(_, bits)| bits.as_slice());
        for bit in bits {
            let mut format = plain.clone();
            let code = bit.looks & (markup::CODE | markup::PRE) != 0;
            if bit.part == Part::Words {
                if code {
                    format.font_id = fonts::mono(size - 1.0);
                    format.background = palette.text.gamma_multiply(0.09);
                } else if bit.looks & markup::BOLD != 0 {
                    format.font_id = fonts::bold(size);
                }
                format.italics = bit.looks & markup::ITALIC != 0 && !code;
                if bit.looks & markup::STRIKE != 0 && !code {
                    format.strikethrough = Stroke::new(1.0, palette.text);
                }
                if bit.looks & markup::QUOTE != 0 {
                    format.color = palette.weak;
                    format.italics = true;
                }
            } else {
                format.color = palette.weak.gamma_multiply(0.75);
            }
            job.append(&text[bit.src.clone()], 0.0, format);
        }
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    }

    /// The menu of a right click on the box, and what it does. Call after the box was
    /// shown, with its response. Returns whether the text changed; the box then has the
    /// cursor again.
    pub fn menu(
        &mut self,
        ui: &Ui,
        response: &Response,
        text: &mut String,
        most: Option<usize>,
        palette: &Palette,
    ) -> bool {
        let id = response.id;
        if self.id.replace(id) != Some(id) {
            // Another box (the caption of another file): nothing of the last one holds.
            (self.selected, self.held) = (None, false);
        }
        let pressed = ui.input(|input| input.pointer.secondary_pressed()) && response.hovered();
        if pressed {
            // The press put the cursor where it landed: what was selected is selected again.
            self.held = true;
            if let Some(selected) = self.selected.clone().filter(|selected| !selected.is_empty()) {
                Self::select(ui, id, selected);
            }
        }
        let mut chosen = None;
        let mut open = false;
        menu::context(response, palette, menu::NARROW, |ui| {
            open = true;
            for (index, (icon, words, act, key)) in ACTS.into_iter().enumerate() {
                if index == 4 {
                    menu::rule(ui, palette);
                }
                let key = key.map(|(shift, key)| crate::format::shortcut(shift, key));
                if menu::item_with_key(ui, palette, icon, words, key.as_deref()) {
                    chosen = Some(act);
                    ui.close();
                }
            }
        });
        let down = ui.input(|input| input.pointer.secondary_down());
        if !open && !down && !pressed {
            self.held = false;
        }
        if !self.held && response.has_focus() {
            self.selected = Self::selection(ui, id);
        }
        let Some(act) = chosen else {
            return false;
        };
        self.held = false;
        let selected = self.selected.clone().unwrap_or_else(|| {
            let end = text.chars().count();
            end..end
        });
        response.request_focus();
        self.apply(ui, id, text, selected, act, most)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_selected_is_counted_in_letters_and_dressed_in_bytes() {
        // "ação" is four letters and six bytes: the box counts one way, the text the other.
        let (text, selected) = done("uma ação já", 4..8, Act::Wrap(Mark::Bold), None).unwrap();
        assert_eq!((text.as_str(), selected.clone()), ("uma *ação* já", 5..9));
        let (text, selected) = done(&text, selected, Act::Wrap(Mark::Bold), None).unwrap();
        assert_eq!((text.as_str(), selected), ("uma ação já", 4..8));
        let (text, selected) = done("pão\nmaçã", 0..8, Act::List(true), None).unwrap();
        assert_eq!((text.as_str(), selected), ("1. pão\n2. maçã", 0..14));
        // A text that would no longer fit the box is left as it is.
        assert_eq!(done("ação", 0..4, Act::Wrap(Mark::Italic), Some(5)), None);
        assert!(done("ação", 0..4, Act::Wrap(Mark::Italic), Some(6)).is_some());
        // Every line of the menu does something else.
        for (index, (_, _, act, _)) in ACTS.iter().enumerate() {
            assert!(ACTS.iter().skip(index + 1).all(|(_, _, other, _)| other != act));
        }
    }
}
