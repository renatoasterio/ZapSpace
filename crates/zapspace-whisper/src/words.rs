//! What the recognizer wrote, made into what was said.
//!
//! Given music, noise or silence the recognizer does not always keep quiet: it describes the
//! sound in brackets ("[Música]", "(risos)"), writes the credits it learnt from the
//! subtitles of films, or a "Thank you." over a quarter of a minute in which nobody spoke.
//! None of that was said by anybody, and none of it is kept.

/// Past this the recognizer itself takes a stretch for one in which nobody speaks.
pub const NO_SPEECH: f32 = 0.8;

/// From this on the recognizer heard the language of the sound clearly: speech in a
/// language it was asked for is heard at 0.95 and more, music and noise well under.
pub const CLEAR: f32 = 0.9;

/// A stretch this long (in seconds) with fewer words than [`SLOWEST`] is not somebody
/// speaking: nobody takes eight seconds over three words.
const LONG: f32 = 8.0;

/// Words a second in the slowest speech there is. People say two to four.
const SLOWEST: f32 = 0.5;

/// A stretch of the sound, as the recognizer wrote it.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub text: String,
    /// How long the stretch lasts.
    pub seconds: f32,
}

/// The words of the stretches the recognizer wrote, in order, or `None` when nothing in them
/// was said by anybody. `clear` says the language of the sound was heard clearly: without
/// that, a long stretch with next to no words is taken for words made up over a sound in
/// which nobody speaks.
pub fn said(parts: &[Part], clear: bool) -> Option<String> {
    let kept: Vec<String> = parts
        .iter()
        .map(|part| (strip_notes(&part.text), part.seconds))
        .filter(|(text, seconds)| is_speech(text) && (clear || !is_sparse(text, *seconds)))
        .map(|(text, _)| text)
        .collect();
    let said = kept.join(" ");
    (!said.is_empty()).then_some(said)
}

/// Whether so few words in so long a stretch cannot be somebody speaking.
fn is_sparse(text: &str, seconds: f32) -> bool {
    seconds >= LONG && (text.split_whitespace().count() as f32) < seconds * SLOWEST
}

/// Whether a stretch, without the recognizer's notes, is something somebody said.
fn is_speech(bare: &str) -> bool {
    bare.chars().any(char::is_alphanumeric) && !is_credit(bare)
}

/// `part` without what the recognizer says of the sound itself: whatever is between
/// brackets, parentheses or asterisks, and the notes it draws for music.
fn strip_notes(part: &str) -> String {
    let mut out = String::new();
    let mut closing: Option<char> = None;
    for letter in part.chars() {
        match (closing, letter) {
            (Some(end), _) if letter == end => closing = None,
            (Some(_), _) => {}
            (None, '[') => closing = Some(']'),
            (None, '(') => closing = Some(')'),
            (None, '*') => closing = Some('*'),
            (None, '♪' | '♫' | '♬' | '♩') => {}
            (None, _) => out.push(letter),
        }
    }
    out.trim().to_owned()
}

/// The credits of a subtitle, which the recognizer writes for a sound in which nobody speaks.
fn is_credit(part: &str) -> bool {
    let low = part.to_lowercase();
    ["amara.org", "legendas pela comunidade", "subtitles by", "legendado por", "legenda por"]
        .iter()
        .any(|credit| low.contains(credit))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stretches of two seconds each.
    fn parts(words: &[&str]) -> Vec<Part> {
        words.iter().map(|word| Part { text: (*word).to_owned(), seconds: 2.0 }).collect()
    }

    fn said(parts: &[Part]) -> Option<String> {
        super::said(parts, false)
    }

    #[test]
    fn a_few_words_over_a_long_stretch_are_made_up_unless_the_language_was_clear() {
        let thanks = [Part { text: " Thank you.".to_owned(), seconds: 17.0 }];
        assert_eq!(super::said(&thanks, false), None);
        // The same words in the time they take to say are somebody's.
        let quick = [Part { text: " Thank you.".to_owned(), seconds: 1.2 }];
        assert_eq!(super::said(&quick, false).as_deref(), Some("Thank you."));
        // A hello and a long wait, in a language heard clearly, is a hello.
        let hello = [Part { text: " Alô?".to_owned(), seconds: 15.0 }];
        assert_eq!(super::said(&hello, true).as_deref(), Some("Alô?"));
        // A long stretch of somebody speaking at their pace is kept either way.
        let long =
            [Part { text: " Então eu queria ver com você se a gente consegue remarcar".to_owned(), seconds: 9.0 }];
        assert!(super::said(&long, false).is_some());
        // The made up stretch goes, and what was said around it stays.
        let mixed = [quick[0].clone(), thanks[0].clone()];
        assert_eq!(super::said(&mixed, false).as_deref(), Some("Thank you."));
    }

    #[test]
    fn what_was_said_is_joined_in_order() {
        let told = said(&parts(&[" Oi, tudo bem?", " A reunião ficou para sexta. "]));
        assert_eq!(told.as_deref(), Some("Oi, tudo bem? A reunião ficou para sexta."));
    }

    #[test]
    fn what_the_recognizer_says_of_the_sound_is_not_what_was_said() {
        assert_eq!(said(&parts(&[" [Música]"])), None);
        assert_eq!(said(&parts(&["(risos)", " ♪♪ ", "*BEEP*", "..."])), None);
        assert_eq!(said(&parts(&[])), None);
        // Inside a stretch that was said, the note goes and the words stay.
        assert_eq!(said(&parts(&[" [risos] Pode deixar comigo."])).as_deref(), Some("Pode deixar comigo."));
        assert_eq!(said(&parts(&[" ♪ Parabéns pra você ♪"])).as_deref(), Some("Parabéns pra você"));
    }

    #[test]
    fn the_credits_of_a_subtitle_are_not_kept() {
        assert_eq!(said(&parts(&[" Legendas pela comunidade Amara.org"])), None);
        assert_eq!(said(&parts(&[" Subtitles by the Amara.org community"])), None);
        let told = said(&parts(&[" Fechado.", " Legendas pela comunidade Amara.org"]));
        assert_eq!(told.as_deref(), Some("Fechado."));
    }
}
