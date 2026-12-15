//! The signs people type to dress their words, as WhatsApp reads them: `*bold*`,
//! `_italic_`, `~struck~`, `` `code` ``, a block between two lines of three backticks,
//! a list line that starts with `- ` or `* `, a numbered one (`1. `) and a line of
//! somebody else's words (`> `).
//!
//! The rules of where a sign counts are the ones of the official app: it opens after
//! the start of the line, a space or punctuation and right before a letter, and closes
//! right after a letter and before the end, a space or punctuation, on the same line.
//! What does not close, or does not sit so, stays as it was typed.
//!
//! Plain functions of the text: reading it ([`bits`], [`read`]), writing the signs back
//! for words a service dressed in its own way ([`write`]), and what the keys of the text
//! box do ([`wrap`], [`list`], [`next_line`]). Places are bytes of the UTF-8 text and
//! always fall between characters.

use std::ops::Range;

use crate::{Span, SpanStyle};

/// How a stretch of the words is dressed: any of these, together.
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 1 << 1;
pub const STRIKE: u8 = 1 << 2;
/// Fixed-width, inside a line.
pub const CODE: u8 = 1 << 3;
/// Fixed-width, a block of its own.
pub const PRE: u8 = 1 << 4;
/// Somebody else's words.
pub const QUOTE: u8 = 1 << 5;

/// What a stretch of the text as it was typed is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Words, shown as they are.
    Words,
    /// A sign that dresses the words beside it: it is not shown with them.
    Sign,
    /// The sign that opens a line of a list: shown as a dot.
    Bullet,
}

/// A stretch of the text as it was typed. The stretches of a text follow one another
/// and leave nothing out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bit {
    pub src: Range<usize>,
    /// How it is dressed ([`BOLD`] and the others); for a sign, how the words it
    /// dresses are.
    pub looks: u8,
    pub part: Part,
}

/// The dot a line of a list starts with, where the signs are not shown.
pub const DOT: &str = "• ";

/// What becomes of the sign that opens a line of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lists {
    /// It is shown as a dot: how a message is read.
    Dots,
    /// It stays as it was typed: a service that has no lists takes them as plain words.
    Kept,
}

/// A text without its signs, and how its words are dressed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Marked {
    /// The words, with no signs.
    pub text: String,
    /// How stretches of `text` are dressed, in the order they start.
    pub spans: Vec<Span>,
    /// The stretches copied as they were: where each starts in the typed text, where it
    /// starts in `text`, and how long it is.
    runs: Vec<(usize, usize, usize)>,
}

impl std::fmt::Debug for Marked {
    // Never the words: they are a message.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Marked").field("text_len", &self.text.len()).field("spans", &self.spans).finish()
    }
}

impl Marked {
    /// Where a place of the typed text is in the words without signs. A place inside a
    /// sign is where the words after it start.
    pub fn place(&self, typed: usize) -> usize {
        let after = self.runs.partition_point(|(src, _, len)| src + len <= typed);
        match self.runs.get(after) {
            Some((src, dst, _)) => dst + typed.saturating_sub(*src),
            None => self.text.len(),
        }
    }
}

const SIGNS: [(u8, u8); 4] = [(b'*', BOLD), (b'_', ITALIC), (b'~', STRIKE), (b'`', CODE)];
const FENCE: &str = "```";

/// Whether a text has anything that may be a sign. Most messages have none, and nothing
/// more is done with them.
pub fn may_have_signs(text: &str) -> bool {
    text.bytes().any(|byte| matches!(byte, b'*' | b'_' | b'~' | b'`' | b'>' | b'-'))
}

/// The text cut into words and signs, in order and with nothing left out.
pub fn bits(text: &str) -> Vec<Bit> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let Some((open, close)) = fence(text, at) else {
            break;
        };
        lines(text, at..open, &mut out);
        // A line break right inside the fence belongs to it: the block is what is between the lines.
        let inside = open + FENCE.len()..close;
        let from = inside.start + usize::from(text[inside.clone()].starts_with('\n'));
        let to = (inside.end - usize::from(text[inside.clone()].ends_with('\n'))).max(from);
        push(&mut out, open..from, PRE, Part::Sign);
        push(&mut out, from..to, PRE, Part::Words);
        push(&mut out, to..close + FENCE.len(), PRE, Part::Sign);
        at = close + FENCE.len();
    }
    lines(text, at..text.len(), &mut out);
    out
}

/// The next block between two fences from `at` on: where each fence starts. A block
/// with nothing in it is none.
fn fence(text: &str, at: usize) -> Option<(usize, usize)> {
    let mut from = at;
    loop {
        let open = from + text[from..].find(FENCE)?;
        let inside = open + FENCE.len();
        let close = inside + text[inside..].find(FENCE)?;
        if !text[inside..close].trim().is_empty() {
            return Some((open, close));
        }
        from = inside;
    }
}

fn push(out: &mut Vec<Bit>, src: Range<usize>, looks: u8, part: Part) {
    if src.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.part == part && last.looks == looks && last.src.end == src.start => last.src.end = src.end,
        _ => out.push(Bit { src, looks, part }),
    }
}

/// The lines of a stretch outside any block: what each starts with, then its words.
fn lines(text: &str, stretch: Range<usize>, out: &mut Vec<Bit>) {
    let mut at = stretch.start;
    while at < stretch.end {
        let end = text[at..stretch.end].find('\n').map_or(stretch.end, |found| at + found);
        let starts_line = at == 0 || text.as_bytes()[at - 1] == b'\n';
        let line = &text[at..end];
        match starts_line.then(|| start_of(line)).flatten() {
            Some((Start::Quote, len)) => {
                push(out, at..at + len, QUOTE, Part::Sign);
                inline(text, at + len..end, QUOTE, out);
            }
            Some((Start::Dot, len)) => {
                push(out, at..at + len, 0, Part::Bullet);
                inline(text, at + len..end, 0, out);
            }
            Some((Start::Number(_), len)) => {
                push(out, at..at + len, 0, Part::Words);
                inline(text, at + len..end, 0, out);
            }
            None => inline(text, at..end, 0, out),
        }
        if end < stretch.end {
            push(out, end..end + 1, 0, Part::Words);
        }
        at = end + 1;
    }
}

/// What a line starts with, when that says what kind of line it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    Quote,
    Dot,
    Number(u32),
}

/// The start of a line that is of a list or of somebody else's words, and how many
/// bytes it takes. The line must say something after it.
fn start_of(line: &str) -> Option<(Start, usize)> {
    let (start, len) = bare_start_of(line)?;
    (!line[len..].trim().is_empty()).then_some((start, len))
}

/// The same, for a line that may say nothing yet: one being written.
fn bare_start_of(line: &str) -> Option<(Start, usize)> {
    if line.starts_with("> ") {
        return Some((Start::Quote, 2));
    }
    if line.starts_with("- ") || line.starts_with("* ") {
        return Some((Start::Dot, 2));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=4).contains(&digits) && line[digits..].starts_with(". ") {
        return Some((Start::Number(line[..digits].parse().ok()?), digits + 2));
    }
    None
}

/// The words of one line, or of what a pair of signs holds, with the signs inside them.
fn inline(text: &str, stretch: Range<usize>, looks: u8, out: &mut Vec<Bit>) {
    let bytes = text.as_bytes();
    let mut plain = stretch.start;
    let mut at = stretch.start;
    while at < stretch.end {
        // A web address is one thing: what looks like a sign inside it is part of it.
        if (at == stretch.start || bytes[at - 1].is_ascii_whitespace()) && is_address(&text[at..stretch.end]) {
            at += text[at..stretch.end].find(char::is_whitespace).unwrap_or(stretch.end - at);
            continue;
        }
        let sign = SIGNS.iter().find(|(sign, _)| *sign == bytes[at]);
        if let Some((sign, look)) = sign
            && let Some(close) = closes(text, stretch.clone(), at, *sign)
        {
            push(out, plain..at, looks, Part::Words);
            push(out, at..at + 1, looks | look, Part::Sign);
            if *look == CODE {
                // Nothing is a sign inside a piece of code.
                push(out, at + 1..close, looks | look, Part::Words);
            } else {
                inline(text, at + 1..close, looks | look, out);
            }
            push(out, close..close + 1, looks | look, Part::Sign);
            at = close + 1;
            plain = at;
            continue;
        }
        at += text[at..].chars().next().map_or(1, char::len_utf8);
    }
    push(out, plain..stretch.end, looks, Part::Words);
}

fn is_address(words: &str) -> bool {
    let start = words.get(..8).unwrap_or(words).to_ascii_lowercase();
    start.starts_with("http://") || start.starts_with("https://") || start.starts_with("www.")
}

/// Where the sign at `open` is closed, when it opens something: after the start, a space
/// or punctuation and right before what is not a space, closed by the first of its kind
/// that comes right after what is not a space and before the end, a space or punctuation.
fn closes(text: &str, stretch: Range<usize>, open: usize, sign: u8) -> Option<usize> {
    let before = text[stretch.start..open].chars().next_back();
    if before.is_some_and(|before| before.is_alphanumeric() || before == char::from(sign)) {
        return None;
    }
    let first = text[open + 1..stretch.end].chars().next()?;
    // A sign right after its like opens nothing: two in a row dress no words.
    if first.is_whitespace() || first == char::from(sign) {
        return None;
    }
    let mut from = open + 1 + first.len_utf8();
    loop {
        let close = from + text[from..stretch.end].bytes().position(|byte| byte == sign)?;
        let last = text[open + 1..close].chars().next_back();
        let after = text[close + 1..stretch.end].chars().next();
        if last.is_some_and(|last| !last.is_whitespace()) && after.is_none_or(|after| !after.is_alphanumeric()) {
            return Some(close);
        }
        from = close + 1;
    }
}

/// The words of a text without the signs, and how they are dressed. `None` when the
/// text has no sign that counts: it is shown as it is.
pub fn read(text: &str, lists: Lists) -> Option<Marked> {
    if !may_have_signs(text) {
        return None;
    }
    let bits = bits(text);
    let dressed = |bit: &Bit| match bit.part {
        Part::Sign => true,
        Part::Bullet => lists == Lists::Dots,
        Part::Words => false,
    };
    if !bits.iter().any(dressed) {
        return None;
    }
    let mut marked = Marked { text: String::with_capacity(text.len()), ..Marked::default() };
    // The stretch each look is on, while it lasts.
    let mut open: [Option<usize>; 6] = [None; 6];
    let close = |marked: &mut Marked, look: usize, from: usize| {
        let style = match 1u8 << look {
            BOLD => SpanStyle::Bold,
            ITALIC => SpanStyle::Italic,
            STRIKE => SpanStyle::Strike,
            CODE => SpanStyle::Code,
            PRE => SpanStyle::Pre,
            _ => SpanStyle::Quote,
        };
        let (start, len) = (span_number(from), span_number(marked.text.len() - from));
        if len > 0 {
            marked.spans.push(Span { start, len, style });
        }
    };
    for bit in &bits {
        let words = match bit.part {
            Part::Sign => continue,
            Part::Bullet if lists == Lists::Dots => {
                marked.text.push_str(DOT);
                continue;
            }
            Part::Bullet | Part::Words => &text[bit.src.clone()],
        };
        // Lines of somebody else's words that follow one another are one stretch.
        let between = bit.looks == 0 && words == "\n";
        for (look, from) in open.iter_mut().enumerate() {
            let worn = bit.looks & (1 << look) != 0;
            let quote_goes_on = between && 1u8 << look == QUOTE;
            match (*from, worn) {
                (None, true) => *from = Some(marked.text.len()),
                (Some(start), false) if !quote_goes_on => {
                    close(&mut marked, look, start);
                    *from = None;
                }
                _ => {}
            }
        }
        marked.runs.push((bit.src.start, marked.text.len(), words.len()));
        marked.text.push_str(words);
    }
    for (look, from) in open.into_iter().enumerate() {
        if let Some(start) = from {
            close(&mut marked, look, start);
        }
    }
    // A stretch of quoted lines does not take the line break that ends it.
    for span in &mut marked.spans {
        let end = (span.start + span.len) as usize;
        if span.style == SpanStyle::Quote && marked.text[..end].ends_with('\n') {
            span.len -= 1;
        }
    }
    marked.spans.retain(|span| span.len > 0);
    marked.spans.sort_by_key(|span| span.start);
    Some(marked)
}

fn span_number(bytes: usize) -> u32 {
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

/// The signs written back around words a service dressed in its own way (see [`read`]):
/// what the text box shows of a message that is being rewritten. Looks that have no sign
/// (underlined, hidden, an address under other words) are left out, and so is a stretch
/// that would not read back as it is: one that starts or ends in a space, or in the
/// middle of a word.
pub fn write(text: &str, spans: &[Span]) -> String {
    // Where a sign goes in, and which: closing ones first, so that pairs nest.
    let mut signs: Vec<(usize, bool, &str)> = Vec::new();
    for span in spans {
        let (start, end) = (span.start as usize, (span.start + span.len) as usize);
        let Some(words) = text.get(start..end).filter(|words| !words.is_empty()) else {
            continue;
        };
        let sign = match span.style {
            SpanStyle::Bold => "*",
            SpanStyle::Italic => "_",
            SpanStyle::Strike => "~",
            SpanStyle::Code => "`",
            SpanStyle::Pre => FENCE,
            SpanStyle::Quote => {
                // Every line of it starts with the sign.
                let mut at = start;
                for line in words.split('\n') {
                    signs.push((at, true, "> "));
                    at += line.len() + 1;
                }
                continue;
            }
            _ => continue,
        };
        let fits = span.style == SpanStyle::Pre || {
            let before = text[..start].chars().next_back();
            let after = text[end..].chars().next();
            !words.contains('\n')
                && !words.starts_with(char::is_whitespace)
                && !words.ends_with(char::is_whitespace)
                && before.is_none_or(|before| !before.is_alphanumeric())
                && after.is_none_or(|after| !after.is_alphanumeric())
        };
        if fits {
            signs.push((start, true, sign));
            signs.push((end, false, sign));
        }
    }
    signs.sort_by_key(|(at, opens, _)| (*at, *opens));
    let mut out = String::with_capacity(text.len() + signs.len() * 2);
    let mut at = 0;
    for (place, _, sign) in signs {
        out.push_str(&text[at..place]);
        out.push_str(sign);
        at = place;
    }
    out.push_str(&text[at..]);
    out
}

// -- what the keys of the text box do -------------------------------------------

/// A pair of signs put around what is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Bold,
    Italic,
    Strike,
    Code,
}

impl Mark {
    fn sign(self) -> &'static str {
        match self {
            Self::Bold => "*",
            Self::Italic => "_",
            Self::Strike => "~",
            Self::Code => "`",
        }
    }
}

/// Puts the signs of `mark` around what is selected, or takes them away when they are
/// there. Returns the new text and what is selected in it. The spaces at the ends of the
/// selection stay outside the signs; a selection of several lines gets a pair on each
/// line that says something (and code, one block around them all); with nothing
/// selected, a pair is written with the cursor inside it.
pub fn wrap(text: &str, selected: Range<usize>, mark: Mark) -> (String, Range<usize>) {
    let selected = fit(text, selected);
    let sign = mark.sign();
    let chosen = &text[selected.clone()];
    let lead = chosen.len() - chosen.trim_start().len();
    let inner = selected.start + lead..selected.start + chosen.trim_end().len().max(lead);
    if inner.is_empty() {
        let at = selected.start;
        return (format!("{}{sign}{sign}{}", &text[..at], &text[at..]), at + sign.len()..at + sign.len());
    }
    let words = &text[inner.clone()];
    if mark == Mark::Code && words.contains('\n') {
        // A block: the fences on lines of their own, or taken away with them.
        let (before, after) = (&text[..inner.start], &text[inner.end..]);
        if let (Some(before), Some(after)) = (
            before.strip_suffix("```\n").or_else(|| before.strip_suffix(FENCE)),
            after.strip_prefix("\n```").or_else(|| after.strip_prefix(FENCE)),
        ) {
            return (format!("{before}{words}{after}"), before.len()..before.len() + words.len());
        }
        let start = inner.start + FENCE.len() + 1;
        return (format!("{before}```\n{words}\n```{after}"), start..start + words.len());
    }
    // One line: the signs may sit right outside what is selected.
    if !words.contains('\n') {
        let (before, after) = (&text[..inner.start], &text[inner.end..]);
        if before.ends_with(sign) && after.starts_with(sign) {
            let start = inner.start - sign.len();
            let text = format!("{}{words}{}", &before[..start], &after[sign.len()..]);
            return (text, start..start + words.len());
        }
    }
    let pieces: Vec<Range<usize>> = pieces(text, inner.clone());
    let wrapped = |piece: &Range<usize>| {
        let words = &text[piece.clone()];
        words.len() > 2 * sign.len() && words.starts_with(sign) && words.ends_with(sign)
    };
    let undo = pieces.iter().all(wrapped);
    let mut out = String::with_capacity(text.len() + pieces.len() * 2);
    let mut at = 0;
    let (mut first, mut last) = (None, 0);
    for piece in &pieces {
        out.push_str(&text[at..piece.start]);
        first.get_or_insert(out.len());
        let words = &text[piece.clone()];
        if undo {
            out.push_str(&words[sign.len()..words.len() - sign.len()]);
        } else if wrapped(piece) {
            out.push_str(words);
        } else {
            out.push_str(sign);
            out.push_str(words);
            out.push_str(sign);
        }
        last = out.len();
        at = piece.end;
    }
    out.push_str(&text[at..]);
    let first = first.unwrap_or(last);
    // What was one stretch of words stays selected without its signs, to be dressed again.
    if pieces.len() == 1 && !undo {
        return (out, first + sign.len()..last - sign.len());
    }
    (out, first..last)
}

/// The stretches of each line of a selection that say something, without the spaces
/// around them.
fn pieces(text: &str, selected: Range<usize>) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = selected.start;
    for line in text[selected.clone()].split('\n') {
        let lead = line.len() - line.trim_start().len();
        let words = line.trim();
        if !words.is_empty() {
            out.push(at + lead..at + lead + words.len());
        }
        at += line.len() + 1;
    }
    out
}

/// A selection as the text can take it: inside it, in order, between characters.
fn fit(text: &str, selected: Range<usize>) -> Range<usize> {
    let snap = |mut at: usize| {
        at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let (start, end) = (snap(selected.start.min(selected.end)), snap(selected.start.max(selected.end)));
    start..end
}

/// Makes the lines a selection touches lines of a list, with a dot or numbered from 1; or
/// plain lines again, when they all are of that kind of list already. A line of the other
/// kind changes kind. Returns the new text and what is selected in it: the lines, or, when
/// nothing was selected, the cursor where it was in its line.
pub fn list(text: &str, selected: Range<usize>, numbered: bool) -> (String, Range<usize>) {
    let selected = fit(text, selected);
    let from = text[..selected.start].rfind('\n').map_or(0, |found| found + 1);
    let to = text[selected.end..].find('\n').map_or(text.len(), |found| selected.end + found);
    let lines: Vec<&str> = text[from..to].split('\n').collect();
    let kind = |line: &str| match bare_start_of(line) {
        Some((Start::Dot, len)) => Some((false, len)),
        Some((Start::Number(_), len)) => Some((true, len)),
        _ => None,
    };
    let says = |line: &str| !line.trim().is_empty() || lines.len() == 1;
    let undo = lines.iter().filter(|line| says(line)).all(|line| kind(line).is_some_and(|(is, _)| is == numbered));
    let mut out = String::with_capacity(text.len() + lines.len() * 3);
    out.push_str(&text[..from]);
    let mut number = 0;
    let mut cursor = selected.start;
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if !says(line) {
            out.push_str(line);
            continue;
        }
        let rest = &line[kind(line).map_or(0, |(_, len)| len)..];
        let start = if undo {
            String::new()
        } else if numbered {
            number += 1;
            format!("{number}. ")
        } else {
            "- ".to_owned()
        };
        if index == 0 {
            // The cursor keeps its place among the words of its line.
            let in_line = selected.start - from;
            let before = line.len() - rest.len();
            cursor = out.len() + start.len() + in_line.saturating_sub(before);
        }
        out.push_str(&start);
        out.push_str(rest);
    }
    let end = out.len();
    out.push_str(&text[to..]);
    if selected.is_empty() { (out, cursor..cursor) } else { (out, from..end) }
}

/// What the key that breaks the line does with the cursor at `cursor`, on a line of a
/// list: the list goes on in a new line (with the next number, or the same sign), and a
/// line of a list with nothing after its sign stops being one. Returns the new text and
/// where the cursor goes; `None` on any other line, where the key does what it always does.
pub fn next_line(text: &str, cursor: usize) -> Option<(String, usize)> {
    let cursor = fit(text, cursor..cursor).start;
    let from = text[..cursor].rfind('\n').map_or(0, |found| found + 1);
    let to = text[cursor..].find('\n').map_or(text.len(), |found| cursor + found);
    let line = &text[from..to];
    let (start, len) = bare_start_of(line)?;
    // The cursor is after the sign: before it, the key breaks the line as always.
    if start == Start::Quote || cursor < from + len {
        return None;
    }
    if line[len..].trim().is_empty() {
        return Some((format!("{}{}", &text[..from], &text[to..]), from));
    }
    let next = match start {
        Start::Number(number) => format!("\n{}. ", number.saturating_add(1)),
        _ => format!("\n{}", &line[..len]),
    };
    Some((format!("{}{next}{}", &text[..cursor], &text[cursor..]), cursor + next.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words without signs, and each dressed stretch with its look.
    fn shown(text: &str) -> (String, Vec<(String, SpanStyle)>) {
        let marked = read(text, Lists::Dots).unwrap_or_else(|| panic!("no sign counted in {text:?}"));
        let spans = marked
            .spans
            .iter()
            .map(|span| {
                let words = &marked.text[span.start as usize..(span.start + span.len) as usize];
                (words.to_owned(), span.style.clone())
            })
            .collect();
        (marked.text, spans)
    }

    fn one(text: &str, words: &str, dressed: &str, style: SpanStyle) {
        assert_eq!(shown(text), (words.to_owned(), vec![(dressed.to_owned(), style)]), "{text:?}");
    }

    fn plain(text: &str) {
        assert_eq!(read(text, Lists::Dots), None, "{text:?}");
    }

    #[test]
    fn each_sign_dresses_what_it_holds_and_goes_away() {
        one("*negrito*", "negrito", "negrito", SpanStyle::Bold);
        one("_itálico_", "itálico", "itálico", SpanStyle::Italic);
        one("~riscado~", "riscado", "riscado", SpanStyle::Strike);
        one("`código`", "código", "código", SpanStyle::Code);
        one("um *bom dia* a todos", "um bom dia a todos", "bom dia", SpanStyle::Bold);
        one("(*ação*)!", "(ação)!", "ação", SpanStyle::Bold);
        one("fim: _já_.", "fim: já.", "já", SpanStyle::Italic);
        one("olá 👋 *você* 🎉", "olá 👋 você 🎉", "você", SpanStyle::Bold);
        let (words, spans) = shown("*um* e _dois_ e ~três~");
        assert_eq!(words, "um e dois e três");
        assert_eq!(
            spans,
            [
                ("um".to_owned(), SpanStyle::Bold),
                ("dois".to_owned(), SpanStyle::Italic),
                ("três".to_owned(), SpanStyle::Strike)
            ]
        );
    }

    #[test]
    fn a_sign_counts_only_where_the_official_app_counts_it() {
        // Nothing to close it, or nothing inside.
        plain("*sem fim");
        plain("sem começo*");
        plain("**");
        plain("**não**");
        plain("~ ~");
        // A space right inside.
        plain("~ não~");
        plain("*não *");
        plain("_ não _");
        // An asterisk and a space start a line of a list, whatever comes after.
        assert_eq!(read("* não*", Lists::Dots).map(|marked| marked.text), Some("• não*".to_owned()));
        // In the middle of a word, or of a sum.
        plain("nome_de_arquivo");
        plain("2*3*4");
        plain("a*b*c");
        plain("fim*não* aqui");
        plain("*não*fim");
        plain("preço~10~reais");
        // Not across lines.
        plain("*uma\nlinha*");
        // The first that closes rightly closes it.
        one("*a * b*", "a * b", "a * b", SpanStyle::Bold);
        one("*a*b*", "a*b", "a*b", SpanStyle::Bold);
        // A hyphen and a greater-than sign alone are words.
        plain("uma coisa - outra");
        plain("a > b");
        plain("-sem espaço");
        plain("- ");
        plain(">sem espaço");
        // Nothing to look at.
        plain("bom dia, tudo certo? 😀");
        assert!(!may_have_signs("bom dia, tudo certo? 😀") && may_have_signs("a_b"));
    }

    #[test]
    fn signs_go_one_inside_another_and_never_inside_code() {
        let (words, spans) = shown("*negrito e _itálico_ juntos*");
        assert_eq!(words, "negrito e itálico juntos");
        assert_eq!(
            spans,
            [("negrito e itálico juntos".to_owned(), SpanStyle::Bold), ("itálico".to_owned(), SpanStyle::Italic)]
        );
        let (words, spans) = shown("_*~tudo~*_");
        assert_eq!(words, "tudo");
        assert_eq!(spans.len(), 3);
        one("`*não* _é_`", "*não* _é_", "*não* _é_", SpanStyle::Code);
        one(
            "```\nfn main() {\n    *p = 1;\n}\n```",
            "fn main() {\n    *p = 1;\n}",
            "fn main() {\n    *p = 1;\n}",
            SpanStyle::Pre,
        );
        one("veja ```a_b_c``` aqui", "veja a_b_c aqui", "a_b_c", SpanStyle::Pre);
        plain("``` ```");
        plain("```sem fim");
    }

    #[test]
    fn a_web_address_is_never_cut_by_what_looks_like_a_sign() {
        plain("https://exemplo.com.br/_rascunho_/a*b*");
        plain("veja www.exemplo.com/~maria~ depois");
        one("*leia* https://exemplo.com/_a_ hoje", "leia https://exemplo.com/_a_ hoje", "leia", SpanStyle::Bold);
        // An address inside a dressed stretch stays whole, and the stretch closes after it.
        one(
            "*veja https://a.b/c_d_e agora*",
            "veja https://a.b/c_d_e agora",
            "veja https://a.b/c_d_e agora",
            SpanStyle::Bold,
        );
    }

    #[test]
    fn lines_of_a_list_and_of_somebody_elses_words_are_told_by_how_they_start() {
        let (words, spans) = shown("Compras:\n- leite\n* pão *integral*\n1. um\n2. dois");
        assert_eq!(words, "Compras:\n• leite\n• pão integral\n1. um\n2. dois");
        assert_eq!(spans, [("integral".to_owned(), SpanStyle::Bold)]);
        // A service with no lists takes them as they were typed.
        let kept = read("- leite\n- *pão*", Lists::Kept).unwrap();
        assert_eq!(kept.text, "- leite\n- pão");
        assert_eq!(read("- leite\n- pão", Lists::Kept), None);

        one("> disse isso\nrespondo", "disse isso\nrespondo", "disse isso", SpanStyle::Quote);
        // Lines that follow one another are one stretch, and a sign inside still counts.
        let (words, spans) = shown("> uma\n> _duas_\n\nfim");
        assert_eq!(words, "uma\nduas\n\nfim");
        assert_eq!(spans, [("uma\nduas".to_owned(), SpanStyle::Quote), ("duas".to_owned(), SpanStyle::Italic)]);
        // Only at the start of a line.
        plain("a - b\nc > d");
    }

    #[test]
    fn a_place_of_the_typed_text_is_found_among_the_words() {
        let typed = "oi *Ana*, veja @Carla e _isto_";
        let marked = read(typed, Lists::Dots).unwrap();
        assert_eq!(marked.text, "oi Ana, veja @Carla e isto");
        let carla = typed.find("@Carla").unwrap();
        let there = marked.place(carla)..marked.place(carla + "@Carla".len());
        assert_eq!(&marked.text[there], "@Carla");
        assert_eq!((marked.place(0), marked.place(3), marked.place(4)), (0, 3, 3));
        assert_eq!(marked.place(typed.len()), marked.text.len());
        assert_eq!(marked.place(typed.len() + 9), marked.text.len());
        let dotted = read("- um\n- dois", Lists::Dots).unwrap();
        assert_eq!(&dotted.text[dotted.place(7)..], "dois");
    }

    #[test]
    fn the_bits_cover_the_typed_text_with_its_signs_told_apart() {
        let typed = "- *a* `b`\n> c";
        let cut = bits(typed);
        let joined: String = cut.iter().map(|bit| &typed[bit.src.clone()]).collect();
        assert_eq!(joined, typed);
        let parts: Vec<(&str, Part, u8)> =
            cut.iter().map(|bit| (&typed[bit.src.clone()], bit.part, bit.looks)).collect();
        assert_eq!(
            parts,
            [
                ("- ", Part::Bullet, 0),
                ("*", Part::Sign, BOLD),
                ("a", Part::Words, BOLD),
                ("*", Part::Sign, BOLD),
                (" ", Part::Words, 0),
                ("`", Part::Sign, CODE),
                ("b", Part::Words, CODE),
                ("`", Part::Sign, CODE),
                ("\n", Part::Words, 0),
                ("> ", Part::Sign, QUOTE),
                ("c", Part::Words, QUOTE),
            ]
        );
        assert!(bits("").is_empty());
    }

    #[test]
    fn signs_are_written_back_around_words_a_service_dressed() {
        for typed in [
            "um *bom* dia",
            "*negrito e _itálico_ juntos*",
            "~não~ `sim`",
            "```\nlet a = 1;\n```",
            "> uma\n> duas\nfim",
            "olá 👋 *você*",
        ] {
            let marked = read(typed, Lists::Kept).unwrap();
            let back = write(&marked.text, &marked.spans);
            let again = read(&back, Lists::Kept).unwrap();
            assert_eq!((&again.text, &again.spans), (&marked.text, &marked.spans), "{typed:?} came back as {back:?}");
        }
        assert_eq!(write("um bom dia", &[Span { start: 3, len: 3, style: SpanStyle::Bold }]), "um *bom* dia");
        // What would not read back is left as plain words, and so is a look with no sign.
        assert_eq!(write("um bom dia", &[Span { start: 2, len: 4, style: SpanStyle::Bold }]), "um bom dia");
        assert_eq!(write("abc", &[Span { start: 1, len: 1, style: SpanStyle::Italic }]), "abc");
        assert_eq!(write("abc", &[Span { start: 0, len: 3, style: SpanStyle::Underline }]), "abc");
        assert_eq!(write("abc", &[Span { start: 2, len: 9, style: SpanStyle::Bold }]), "abc");
    }

    #[test]
    fn the_selection_is_wrapped_in_the_signs_and_unwrapped_again() {
        let (text, selected) = wrap("um bom dia", 3..6, Mark::Bold);
        assert_eq!((text.as_str(), &text[selected.clone()]), ("um *bom* dia", "bom"));
        // Again on what stayed selected takes them away.
        let (text, selected) = wrap(&text, selected, Mark::Bold);
        assert_eq!((text.as_str(), &text[selected]), ("um bom dia", "bom"));
        // So does selecting the signs with the words.
        let (text, selected) = wrap("um *bom* dia", 3..8, Mark::Bold);
        assert_eq!((text.as_str(), &text[selected]), ("um bom dia", "bom"));
        // Another sign goes around the one that is there.
        let (text, selected) = wrap("um *bom* dia", 3..8, Mark::Italic);
        assert_eq!((text.as_str(), &text[selected]), ("um _*bom*_ dia", "*bom*"));
        // The spaces at the ends stay outside, where a sign would not count.
        let (text, selected) = wrap("um bom dia", 2..7, Mark::Strike);
        assert_eq!((text.as_str(), &text[selected]), ("um ~bom~ dia", "bom"));
        // Backwards, past the end, in the middle of a letter: it is put right.
        let backwards = Range { start: 4, end: 0 };
        assert_eq!(wrap("ação", backwards, Mark::Italic).0, "_aç_ão");
        assert_eq!(wrap("oi", 0..99, Mark::Code).0, "`oi`");
        // Nothing selected: a pair, with the cursor inside.
        assert_eq!(wrap("oi ", 3..3, Mark::Bold), ("oi **".to_owned(), 4..4));
        assert_eq!(wrap("a   b", 1..4, Mark::Bold), ("a**   b".to_owned(), 2..2));
    }

    #[test]
    fn a_selection_of_several_lines_is_wrapped_line_by_line() {
        let typed = "um\n\n  dois  \ntrês";
        let (text, selected) = wrap(typed, 0..typed.len(), Mark::Bold);
        assert_eq!(text, "*um*\n\n  *dois*  \n*três*");
        assert_eq!(read(&text, Lists::Dots).unwrap().spans.len(), 3);
        let (text, _) = wrap(&text, selected, Mark::Bold);
        assert_eq!(text, typed);
        // One line already dressed: the others join it.
        assert_eq!(wrap("*um*\ndois", 0..9, Mark::Bold).0, "*um*\n*dois*");
        // Code of several lines is one block, taken away the same way.
        let (text, selected) = wrap("antes\nlet a = 1;\nlet b = 2;", 6..27, Mark::Code);
        assert_eq!(text, "antes\n```\nlet a = 1;\nlet b = 2;\n```");
        assert_eq!(&text[selected.clone()], "let a = 1;\nlet b = 2;");
        assert_eq!(wrap(&text, selected, Mark::Code).0, "antes\nlet a = 1;\nlet b = 2;");
    }

    #[test]
    fn lines_become_a_list_change_kind_and_go_back() {
        let typed = "leite\npão\n\novos";
        let (dots, selected) = list(typed, 0..typed.len(), false);
        assert_eq!((dots.as_str(), selected.clone()), ("- leite\n- pão\n\n- ovos", 0..dots.len()));
        let (numbers, selected) = list(&dots, selected, true);
        assert_eq!(numbers, "1. leite\n2. pão\n\n3. ovos");
        let (back, selected) = list(&numbers, selected, true);
        assert_eq!((back.as_str(), selected), (typed, 0..typed.len()));
        // Only the lines the selection touches, wherever in them it starts and ends.
        assert_eq!(list("um\ndois\ntrês", 4..5, false).0, "um\n- dois\ntrês");
        assert_eq!(list("um\ndois\ntrês", 1..5, true).0, "1. um\n2. dois\ntrês");
        // With nothing selected the cursor keeps its place among the words.
        assert_eq!(list("um\ndois", 5..5, false), ("um\n- dois".to_owned(), 7..7));
        assert_eq!(list("um\n- dois", 7..7, false), ("um\ndois".to_owned(), 5..5));
        assert_eq!(list("", 0..0, true), ("1. ".to_owned(), 3..3));
        // A line with the other sign of a dot is of the list too.
        assert_eq!(list("* um\n- dois", 0..11, false).0, "um\ndois");
    }

    #[test]
    fn the_key_that_breaks_the_line_goes_on_with_the_list_or_leaves_it() {
        assert_eq!(next_line("- leite", 7), Some(("- leite\n- ".to_owned(), 10)));
        assert_eq!(next_line("* leite", 7), Some(("* leite\n* ".to_owned(), 10)));
        assert_eq!(next_line("1. um", 5), Some(("1. um\n2. ".to_owned(), 9)));
        assert_eq!(next_line("9. nove", 7), Some(("9. nove\n10. ".to_owned(), 12)));
        // In the middle of the line, what is after the cursor goes to the new one.
        assert_eq!(next_line("- leite e pão", 7), Some(("- leite\n-  e pão".to_owned(), 10)));
        // A line of the list with nothing in it ends the list.
        assert_eq!(next_line("- leite\n- ", 10), Some(("- leite\n".to_owned(), 8)));
        assert_eq!(next_line("1. um\n2. \nfim", 9), Some(("1. um\n\nfim".to_owned(), 6)));
        // Any other line, and the cursor before the sign: the key does what it always does.
        assert_eq!(next_line("leite", 5), None);
        assert_eq!(next_line("- leite", 1), None);
        assert_eq!(next_line("> disse", 7), None);
        assert_eq!(next_line("uma - coisa", 11), None);
        assert_eq!(next_line("", 0), None);
    }
}
