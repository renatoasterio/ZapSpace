//! Small text helpers: the chat-list preview and the search query builder.

/// Longest preview kept in the chat list, in characters.
const MAX_EXCERPT: usize = 140;

/// A one-line preview: whitespace runs become single spaces, the ends are
/// trimmed, and anything past [`MAX_EXCERPT`] characters is replaced by "…".
pub(crate) fn excerpt(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_EXCERPT * 2));
    let mut chars = 0;
    let mut gap = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            gap = chars > 0;
            continue;
        }
        let needed = if gap { 2 } else { 1 };
        if chars + needed > MAX_EXCERPT {
            out.push('…');
            return out;
        }
        if gap {
            out.push(' ');
            chars += 1;
            gap = false;
        }
        out.push(ch);
        chars += 1;
    }
    out
}

/// Turns what the user typed into an FTS5 query that cannot be a syntax error.
///
/// Every word is quoted, so `OR`, `NEAR`, `-`, `:` or an unbalanced quote are
/// plain text rather than operators. Words are ANDed together and the last one
/// is a prefix match, so results appear while typing. Control characters (a NUL
/// would end the query early inside SQLite) separate words, as the tokenizer
/// treats them when it indexes. Returns `None` when nothing searchable was
/// typed.
pub(crate) fn fts_query(input: &str) -> Option<String> {
    let cleaned: String = input.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut parts: Vec<String> = cleaned
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    parts.last_mut()?.push('*');
    Some(parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_collapses_whitespace() {
        assert_eq!(excerpt("  olá   mundo\n\n tudo bem \t"), "olá mundo tudo bem");
        assert_eq!(excerpt(""), "");
        assert_eq!(excerpt(" \n "), "");
    }

    #[test]
    fn excerpt_is_capped_in_characters_not_bytes() {
        let long = "ç".repeat(500);
        let short = excerpt(&long);
        assert_eq!(short.chars().count(), MAX_EXCERPT + 1);
        assert!(short.ends_with('…'));

        let exact = "a".repeat(MAX_EXCERPT);
        assert_eq!(excerpt(&exact), exact);
    }

    #[test]
    fn query_quotes_every_word_and_prefixes_the_last() {
        assert_eq!(fts_query("reunião amanhã").as_deref(), Some("\"reunião\" \"amanhã\"*"));
        assert_eq!(fts_query("  um  ").as_deref(), Some("\"um\"*"));
    }

    #[test]
    fn query_neutralises_operators_and_quotes() {
        assert_eq!(fts_query("a OR b").as_deref(), Some("\"a\" \"OR\" \"b\"*"));
        assert_eq!(fts_query("say \"hi\"").as_deref(), Some("\"say\" \"\"\"hi\"\"\"*"));
        assert_eq!(fts_query("col:foo NEAR(").as_deref(), Some("\"col:foo\" \"NEAR(\"*"));
    }

    #[test]
    fn query_treats_control_characters_as_separators() {
        assert_eq!(fts_query("a\0b").as_deref(), Some("\"a\" \"b\"*"));
        assert_eq!(fts_query("linha1\nlinha2\t").as_deref(), Some("\"linha1\" \"linha2\"*"));
        assert_eq!(fts_query("\0\0"), None);
    }

    #[test]
    fn query_ignores_punctuation_only_input() {
        assert_eq!(fts_query(""), None);
        assert_eq!(fts_query("   "), None);
        assert_eq!(fts_query("?? -- ***"), None);
    }
}
