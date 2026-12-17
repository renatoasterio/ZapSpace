//! Writing down what is said in a sound.
//!
//! The recognition is done on this machine, by a small helper beside the
//! window's binary that prints the words and is gone as soon as it is done.
//! There are two, which answer in the same way:
//!
//! - `zapspace-transcribe` hands the sound to the recognizer macOS ships with
//!   (macOS 26 and later). It carries no model: the system has its own, and
//!   brings the one of a language the first time it is asked for.
//! - `zapspace-whisper` is the recognizer everywhere else (Windows, Linux, an
//!   older macOS): whisper.cpp, on the processor, reading a model that is a
//!   file the window brings once and names with `--model`.
//!
//! Nothing of the sound or of the words leaves the computer with either.
//!
//! A sound does not say which language it is in. The first of the languages asked
//! for is the one it is expected in: the helper keeps it unless the recognizer
//! hears another clearly, and more surely than it.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use crate::error::MediaError;
use crate::tools::{self, Cancel};

/// The longest a sound is listened to. The first one of a language waits for the
/// system to bring its model, which is the slow part.
const LIMIT: Duration = Duration::from_secs(600);

/// What was said in a sound.
#[derive(Clone, PartialEq, Eq)]
pub struct Transcript {
    /// The language it was recognized in, as it was asked for (`pt-BR`, `en-US`).
    pub language: String,
    pub text: String,
}

impl fmt::Debug for Transcript {
    // Never the words: this ends up in logs.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transcript").field("language", &self.language).field("text_len", &self.text.len()).finish()
    }
}

/// Why a sound could not be written down.
#[derive(Debug, thiserror::Error)]
pub enum TranscribeError {
    /// The helper cannot work here: the system has no recognizer that works on the
    /// machine itself (before macOS 26), or the processor cannot run the one given.
    #[error("this system has no speech recognizer to use")]
    NoRecognizer,
    /// There is no model to read: the system has none for any of the languages and could
    /// not bring one, or the file named is not there.
    #[error("there is no model for the languages asked for")]
    NoModel,
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Failed(MediaError),
}

/// Writes down what is said in `sound` (a WAV, or anything else the system reads), in
/// whichever of `languages` it is spoken; the first is the one it is expected in. `None`
/// when no speech was recognized: music, noise, silence.
///
/// `helper` is the program that does it, and `model` the file it reads, for the one that
/// has none of its own (`zapspace-whisper`). It blocks for as long as the sound takes: call
/// it from a worker thread.
pub fn transcribe(
    helper: &Path,
    model: Option<&Path>,
    sound: &Path,
    languages: &[&str],
    cancel: &Cancel,
) -> Result<Option<Transcript>, TranscribeError> {
    let mut args: Vec<&OsStr> = Vec::new();
    if let Some(model) = model {
        args.extend([OsStr::new("--model"), model.as_os_str()]);
    }
    args.push(sound.as_os_str());
    args.extend(languages.iter().map(OsStr::new));
    let name = if model.is_some() { "zapspace-whisper" } else { "zapspace-transcribe" };
    match tools::capture_from(helper, name, &args, LIMIT, cancel) {
        Ok(said) => Ok(read(&said)),
        Err(MediaError::Cancelled) => Err(TranscribeError::Cancelled),
        Err(MediaError::Tool { detail, .. }) if detail == "unsupported" => Err(TranscribeError::NoRecognizer),
        Err(MediaError::Tool { detail, .. }) if detail == "no-model" => Err(TranscribeError::NoModel),
        Err(other) => Err(TranscribeError::Failed(other)),
    }
}

/// What the helper printed: the language on the first line, then the words.
fn read(said: &str) -> Option<Transcript> {
    let (language, text) = said.split_once('\n')?;
    let (language, text) = (language.trim(), text.trim());
    (!language.is_empty() && !text.is_empty())
        .then(|| Transcript { language: language.to_owned(), text: text.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_helper_prints_is_a_language_and_the_words() {
        let heard = read("pt-BR\nOi, tudo bem?\nMe liga quando puder.\n").unwrap();
        assert_eq!(heard.language, "pt-BR");
        assert_eq!(heard.text, "Oi, tudo bem?\nMe liga quando puder.");
        assert_eq!(read(""), None);
        assert_eq!(read("pt-BR\n"), None);
        assert_eq!(read("pt-BR\n  \n"), None);
        assert_eq!(read("\nwords with no language"), None);
        let shown = format!("{heard:?}");
        assert!(!shown.contains("liga"), "{shown}");
    }

    /// A stand-in for the helper: a script that answers as it would.
    #[cfg(unix)]
    fn stand_in(folder: &Path, script: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = folder.join("zapspace-transcribe");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn the_helper_is_given_the_sound_and_the_languages_and_its_answers_are_told_apart() {
        let folder = tempfile::tempdir().unwrap();
        let sound = folder.path().join("nota.wav");
        let languages = ["pt-BR", "en-US"];
        let ask = |script: &str| transcribe(&stand_in(folder.path(), script), None, &sound, &languages, &Cancel::new());

        // It answers with the last language it was given and the name of the file as the words.
        let heard = ask(r#"echo "$3"; basename "$1""#).unwrap().unwrap();
        assert_eq!(heard, Transcript { language: "en-US".to_owned(), text: "nota.wav".to_owned() });
        assert_eq!(ask("exit 0").unwrap(), None);
        assert!(matches!(ask("echo unsupported >&2; exit 3"), Err(TranscribeError::NoRecognizer)));
        assert!(matches!(ask("echo no-model >&2; exit 4"), Err(TranscribeError::NoModel)));
        assert!(matches!(ask("echo failed >&2; exit 1"), Err(TranscribeError::Failed(MediaError::Tool { .. }))));

        let cancelled = Cancel::new();
        cancelled.cancel();
        let stopped = transcribe(&stand_in(folder.path(), "exit 0"), None, &sound, &languages, &cancelled);
        assert!(matches!(stopped, Err(TranscribeError::Cancelled)));
        let missing = transcribe(&folder.path().join("nowhere"), None, &sound, &languages, &Cancel::new());
        assert!(matches!(missing, Err(TranscribeError::Failed(MediaError::ToolMissing(_)))));

        // The one that reads a model is told where it is, before the sound.
        let model = folder.path().join("modelo.bin");
        let with_model = transcribe(
            &stand_in(folder.path(), r#"echo "$4"; echo "$1"; basename "$2"; basename "$3""#),
            Some(&model),
            &sound,
            &languages,
            &Cancel::new(),
        );
        let heard = with_model.unwrap().unwrap();
        assert_eq!(
            heard,
            Transcript { language: "pt-BR".to_owned(), text: "--model\nmodelo.bin\nnota.wav".to_owned() }
        );
    }
}
