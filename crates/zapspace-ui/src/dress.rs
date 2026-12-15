//! How the stretches of a message's text are dressed: what a service says of its words
//! (bold here, an address there, a part hidden until it is clicked) turned into pieces
//! that follow one another, each with everything that applies to it.
//!
//! Plain functions of the text and its spans, so that the rules are tested with no window.

use std::ops::Range;

use zapspace_model::{Span, SpanStyle};

/// Everything that dresses one stretch of text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Letters of one width: a piece of code, inside a line or as a block.
    pub mono: bool,
    /// Hidden until it is clicked.
    pub spoiler: bool,
    /// Words of somebody else, set apart.
    pub quote: bool,
    /// Somebody of the chat, pointed at by name.
    pub pointed: bool,
    /// What a click on it does.
    pub tap: Option<Tap>,
}

/// What a click on a stretch of text does.
#[derive(Clone, PartialEq, Eq)]
pub enum Tap {
    /// Opens an address in the browser. `hidden` when the words do not show it: the
    /// user is told where it goes before it opens.
    Open { url: String, hidden: bool },
    /// Looks for who goes by this name on the service ("@name").
    Mention(String),
    /// Sends these words ("/start") to the program of the chat.
    Command(String),
    /// Shows what was hidden.
    Reveal,
}

/// Says which kind of click it is and never the words: they are a piece of a message.
impl std::fmt::Debug for Tap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Open { hidden: true, .. } => "Open(hidden)",
            Self::Open { .. } => "Open",
            Self::Mention(_) => "Mention",
            Self::Command(_) => "Command",
            Self::Reveal => "Reveal",
        })
    }
}

/// A stretch of the text with one look. `bytes` and `chars` are the same stretch, counted
/// both ways: the text is cut by bytes and a click is found by letters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub bytes: Range<usize>,
    pub chars: Range<usize>,
    pub look: Look,
}

/// The text cut where any span starts or ends, in order and with nothing left out. A span
/// that does not fit the text (past its end, or cutting a letter in two) is pulled back to
/// where it fits; spans may overlap, and each piece takes all that cover it.
#[cfg(test)]
pub fn pieces(text: &str, spans: &[Span]) -> Vec<Piece> {
    pieces_pointing(text, spans, &[])
}

/// The same, with the stretches (in bytes) where the text points at somebody of the chat:
/// they are cut apart and marked like the spans.
pub fn pieces_pointing(text: &str, spans: &[Span], pointed: &[Range<usize>]) -> Vec<Piece> {
    if text.is_empty() {
        return Vec::new();
    }
    let fit = |at: u64| {
        let mut at = usize::try_from(at).unwrap_or(usize::MAX).min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let people = pointed.iter().map(|span| {
        let start = fit(span.start as u64);
        (start..fit(span.end as u64).max(start), None)
    });
    let stretches: Vec<(Range<usize>, Option<&SpanStyle>)> = spans
        .iter()
        .map(|span| {
            let start = fit(u64::from(span.start));
            (start..fit(u64::from(span.start) + u64::from(span.len)).max(start), Some(&span.style))
        })
        .chain(people)
        .filter(|(stretch, _)| !stretch.is_empty())
        .collect();
    let mut cuts: Vec<usize> = stretches.iter().flat_map(|(stretch, _)| [stretch.start, stretch.end]).collect();
    cuts.extend([0, text.len()]);
    cuts.sort_unstable();
    cuts.dedup();

    let mut out: Vec<Piece> = Vec::with_capacity(cuts.len());
    let mut letters = 0;
    for pair in cuts.windows(2) {
        let bytes = pair[0]..pair[1];
        let words = &text[bytes.clone()];
        let mut look = Look::default();
        for (stretch, style) in &stretches {
            if stretch.start <= bytes.start && bytes.end <= stretch.end {
                match style {
                    Some(style) => wear(&mut look, style, &text[stretch.clone()]),
                    None => look.pointed = true,
                }
            }
        }
        let count = words.chars().count();
        let chars = letters..letters + count;
        letters += count;
        match out.last_mut() {
            // Two spans that meet with the same look are one piece.
            Some(last) if last.look == look => {
                last.bytes.end = bytes.end;
                last.chars.end = chars.end;
            }
            _ => out.push(Piece { bytes, chars, look }),
        }
    }
    out
}

/// Adds what one span says to a look. `words` is the whole stretch the span covers.
fn wear(look: &mut Look, style: &SpanStyle, words: &str) {
    match style {
        SpanStyle::Bold => look.bold = true,
        SpanStyle::Italic => look.italic = true,
        SpanStyle::Underline => look.underline = true,
        SpanStyle::Strike => look.strike = true,
        SpanStyle::Code | SpanStyle::Pre => look.mono = true,
        SpanStyle::Spoiler => look.spoiler = true,
        SpanStyle::Quote => look.quote = true,
        SpanStyle::Link(url) => {
            if let Some(url) = address(url) {
                look.tap = Some(Tap::Open { url, hidden: true });
            }
        }
        SpanStyle::Url => {
            if let Some(url) = address(words) {
                look.tap = Some(Tap::Open { url, hidden: false });
            }
        }
        SpanStyle::Mention => {
            let name = words.trim();
            if name.len() > 1 && name.starts_with('@') {
                look.tap = Some(Tap::Mention(name.to_owned()));
            }
        }
        SpanStyle::Command => {
            let command = words.trim();
            if command.len() > 1 && command.starts_with('/') {
                look.tap = Some(Tap::Command(command.to_owned()));
            }
        }
    }
}

/// An address as the browser takes it, when it is one of the web or of e-mail: nothing
/// else is opened from a message. One written without "https://" gets it.
pub fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\' || unseen(ch)) {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("mailto:") {
        return Some(raw.to_owned());
    }
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return site(raw).map(|_| raw.to_owned());
    }
    // Any other scheme ("file:", "javascript:") is left alone.
    let scheme = raw.split_once(':').map(|(scheme, _)| scheme);
    if scheme.is_some_and(|scheme| !scheme.contains(['.', '/', '@']) && raw.contains("://")) {
        return None;
    }
    if !raw.contains('/') && raw.contains('@') {
        return Some(format!("mailto:{raw}"));
    }
    if scheme.is_some_and(|scheme| !scheme.contains('.')) {
        return None;
    }
    let whole = format!("https://{raw}");
    site(&whole)?;
    Some(whole)
}

/// The site an address of the web leads to, as the browser will read it: what is shown
/// to the user before it opens. `None` for an address that is not of the web, and for one
/// that names somebody before the site ("bank.com@elsewhere.example"), which is how an
/// address is made to look like another: those are not opened at all.
pub fn site(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    // The browser reads "\" as "/": what comes after either is no longer the site.
    let place = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    if place.is_empty() || place.contains('@') {
        return None;
    }
    Some(place.to_owned())
}

/// Characters that take no room or turn the direction of the text around: with them an
/// address reads as another.
fn unseen(ch: char) -> bool {
    matches!(
        ch,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: u32, len: u32, style: SpanStyle) -> Span {
        Span { start, len, style }
    }

    fn cut<'t>(text: &'t str, pieces: &[Piece]) -> Vec<&'t str> {
        pieces.iter().map(|piece| &text[piece.bytes.clone()]).collect()
    }

    #[test]
    fn somebody_pointed_at_is_a_piece_of_its_own_with_what_else_dresses_it() {
        let text = "fale com @Ana Souza hoje";
        let pointed = std::iter::once(9..19).collect::<Vec<_>>();
        let found = pieces_pointing(text, &[span(0, 19, SpanStyle::Bold)], &pointed);
        assert_eq!(cut(text, &found), ["fale com ", "@Ana Souza", " hoje"]);
        assert!(found[0].look.bold && !found[0].look.pointed);
        assert!(found[1].look.bold && found[1].look.pointed && found[1].look.tap.is_none());
        assert_eq!(found[2].look, Look::default());
        // With nobody pointed at it is the same as the plain cut.
        assert_eq!(pieces_pointing(text, &[], &[]), pieces(text, &[]));
    }

    #[test]
    fn text_with_no_spans_is_one_plain_piece() {
        let found = pieces("bom dia", &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].bytes, 0..7);
        assert_eq!(found[0].look, Look::default());
        assert!(pieces("", &[span(0, 3, SpanStyle::Bold)]).is_empty());
    }

    #[test]
    fn the_pieces_follow_one_another_and_leave_nothing_out() {
        let text = "um dois três quatro";
        let found = pieces(text, &[span(3, 4, SpanStyle::Bold), span(14, 6, SpanStyle::Italic)]);
        assert_eq!(cut(text, &found), ["um ", "dois", " três ", "quatro"]);
        assert!(found[1].look.bold && !found[1].look.italic);
        assert!(found[3].look.italic);
        assert_eq!(found.iter().map(|piece| piece.bytes.len()).sum::<usize>(), text.len());
    }

    #[test]
    fn letters_are_counted_apart_from_bytes() {
        // "ação" has four letters in six bytes.
        let text = "ação já";
        let found = pieces(text, &[span(7, 3, SpanStyle::Bold)]);
        assert_eq!(cut(text, &found), ["ação ", "já"]);
        assert_eq!(found[1].chars, 5..7);
    }

    #[test]
    fn spans_that_overlap_add_up_where_they_meet() {
        let text = "abcdef";
        let found = pieces(text, &[span(0, 4, SpanStyle::Bold), span(2, 4, SpanStyle::Italic)]);
        assert_eq!(cut(text, &found), ["ab", "cd", "ef"]);
        assert!(found[0].look.bold && !found[0].look.italic);
        assert!(found[1].look.bold && found[1].look.italic);
        assert!(!found[2].look.bold && found[2].look.italic);
    }

    #[test]
    fn a_span_that_does_not_fit_the_text_is_pulled_back() {
        let text = "olá";
        // Past the end, and one that would cut the "á" in two.
        let found = pieces(text, &[span(1, 90, SpanStyle::Bold)]);
        assert_eq!(cut(text, &found), ["o", "lá"]);
        let found = pieces(text, &[span(0, 3, SpanStyle::Strike)]);
        assert_eq!(cut(text, &found), ["ol", "á"]);
        assert!(pieces(text, &[span(40, 2, SpanStyle::Bold)]).iter().all(|piece| piece.look == Look::default()));
    }

    #[test]
    fn two_spans_of_the_same_look_that_meet_are_one_piece() {
        let text = "abcd";
        let found = pieces(text, &[span(0, 2, SpanStyle::Bold), span(2, 2, SpanStyle::Bold)]);
        assert_eq!(cut(text, &found), ["abcd"]);
    }

    #[test]
    fn what_can_be_clicked_says_what_the_click_does() {
        let text = "veja aqui, @ana, /start e example.com";
        let found = pieces(
            text,
            &[
                span(5, 4, SpanStyle::Link("https://example.com/x".into())),
                span(11, 4, SpanStyle::Mention),
                span(17, 6, SpanStyle::Command),
                span(26, 11, SpanStyle::Url),
            ],
        );
        let taps: Vec<_> = found.iter().filter_map(|piece| piece.look.tap.clone()).collect();
        assert_eq!(
            taps,
            [
                Tap::Open { url: "https://example.com/x".into(), hidden: true },
                Tap::Mention("@ana".into()),
                Tap::Command("/start".into()),
                Tap::Open { url: "https://example.com".into(), hidden: false },
            ]
        );
    }

    #[test]
    fn only_addresses_of_the_web_and_of_mail_are_opened() {
        assert_eq!(address("https://a.b/c").as_deref(), Some("https://a.b/c"));
        assert_eq!(address("a.b/c").as_deref(), Some("https://a.b/c"));
        assert_eq!(address("example.com:8080/x").as_deref(), Some("https://example.com:8080/x"));
        assert_eq!(address("ana@example.com").as_deref(), Some("mailto:ana@example.com"));
        assert_eq!(address("file:///etc/passwd"), None);
        assert_eq!(address("javascript:alert(1)"), None);
        assert_eq!(address("tg://resolve?domain=x"), None);
        assert_eq!(address("a b"), None);
        assert_eq!(address(""), None);
        // An address made to look like another is not opened at all.
        assert_eq!(
            address("https://bank.example/entrar@elsewhere.example/"),
            Some("https://bank.example/entrar@elsewhere.example/".to_owned())
        );
        assert_eq!(address("https://bank.example@elsewhere.example/"), None);
        assert_eq!(address("bank.example@elsewhere.example/x"), None);
        assert_eq!(address("https://elsewhere.example\\@bank.example/"), None);
        assert_eq!(address("https://bank.example/\u{202e}moc.elpmaxe"), None);
        assert_eq!(address("https://bank\u{200b}.example/"), None);
        assert_eq!(address("https:///x"), None);
    }

    #[test]
    fn the_site_of_an_address_is_what_the_browser_reads() {
        assert_eq!(site("https://Example.com/a/b?c#d").as_deref(), Some("example.com"));
        assert_eq!(site("http://example.com:8080").as_deref(), Some("example.com:8080"));
        assert_eq!(site("https://bank.example\\.elsewhere.example/").as_deref(), Some("bank.example"));
        assert_eq!(site("https://a.example/caminho/longo@b.example").as_deref(), Some("a.example"));
        assert_eq!(site("mailto:ana@example.com"), None);
        assert_eq!(site("https://ana@example.com"), None);
    }

    #[test]
    fn a_code_block_and_a_hidden_part_are_told_apart() {
        let text = "x = 1 segredo";
        let found = pieces(text, &[span(0, 5, SpanStyle::Pre), span(6, 7, SpanStyle::Spoiler)]);
        assert!(found[0].look.mono && !found[0].look.spoiler);
        assert!(found[2].look.spoiler && !found[2].look.mono);
    }
}
