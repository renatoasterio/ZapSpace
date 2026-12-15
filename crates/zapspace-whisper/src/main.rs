//! zapspace-whisper: writes down what is said in a sound, on a system without the Mac's
//! recognizer.
//!
//!   zapspace-whisper --model <file> <sound> <language> [<language>…]
//!
//! It speaks as the Mac's helper does (`zapspace-ui/helper/transcribe.swift`), so the window
//! deals with one or the other without knowing which. On the standard output: the language
//! the sound was taken to be in, as it was given, on a line of its own, and then the words.
//! Nothing at all when nobody speaks in it. On the standard error one word, with a status:
//!
//!   3  unsupported  this processor cannot run the recognizer
//!   4  no-model     the model's file is not there, or is not one
//!   1  unreadable   the sound could not be read
//!   1  failed       anything else
//!
//! The recognizer is whisper.cpp, on the processor: neither the sound nor the words leave
//! the machine, and this program opens no connection. The model is a file the window brings
//! once (see `zapspace-ui/src/scribe.rs`); it is read here, and let go when this program ends,
//! which is as soon as the sound is written down.
//!
//! The sound is anything `symphonia` reads: a WAV, an MP3, an `.m4a`, Vorbis in Ogg. A voice
//! note (Opus in Ogg) is made a WAV by the window before it is handed over.

mod sound;
mod words;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// Why nothing was written down.
#[derive(Debug, PartialEq, Eq)]
enum Trouble {
    Usage,
    Unsupported,
    NoModel,
    Unreadable,
    Failed,
}

impl Trouble {
    fn word(&self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Unsupported => "unsupported",
            Self::NoModel => "no-model",
            Self::Unreadable => "unreadable",
            Self::Failed => "failed",
        }
    }

    fn status(&self) -> u8 {
        match self {
            Self::Unsupported => 3,
            Self::NoModel => 4,
            Self::Usage | Self::Unreadable | Self::Failed => 1,
        }
    }
}

/// What was asked for on the command line.
#[derive(Debug, PartialEq, Eq)]
struct Asked {
    model: PathBuf,
    sound: PathBuf,
    /// The languages the sound may be in, as they were given (`pt-BR`).
    languages: Vec<String>,
}

fn asked(mut args: impl Iterator<Item = String>) -> Option<Asked> {
    let mut model = None;
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--model" {
            model = Some(PathBuf::from(args.next()?));
        } else {
            rest.push(arg);
        }
    }
    let mut rest = rest.into_iter();
    let sound = PathBuf::from(rest.next()?);
    let languages: Vec<String> = rest.collect();
    (!languages.is_empty()).then_some(Asked { model: model?, sound, languages })
}

/// The recognizer's word for a language given as a tag: `pt` for `pt-BR`.
fn short(tag: &str) -> String {
    tag.split(['-', '_']).next().unwrap_or(tag).to_ascii_lowercase()
}

/// Whether this processor has what the recognizer was compiled to use. Without it the
/// recognizer would stop the program at its first sum.
fn processor_fits() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
            && std::arch::is_x86_feature_detected!("bmi2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

/// How many threads the recognizer is given: half of what the machine has, so that the
/// window stays quick while a sound is written down, and no more than eight, past which
/// it gains nothing.
fn threads() -> usize {
    let all = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    (all / 2).clamp(1, 8)
}

/// Which of `languages` the sound is in, by the recognizer's own ear, and how sure it is
/// that the sound is in that language and no other (0 to 1). Speech in one of them is
/// heard as such almost without doubt; music and noise are not.
fn language<'a>(
    state: &mut whisper_rs::WhisperState,
    sound: &[f32],
    languages: &'a [String],
    threads: usize,
) -> Result<(&'a str, f32), Trouble> {
    state.pcm_to_mel(sound, threads).map_err(|_| Trouble::Failed)?;
    let (_, sureness) = state.lang_detect(0, threads).map_err(|_| Trouble::Failed)?;
    let sure = |tag: &String| {
        whisper_rs::get_lang_id(&short(tag))
            .and_then(|id| usize::try_from(id).ok())
            .and_then(|id| sureness.get(id).copied())
            .unwrap_or(0.0)
    };
    let heard = languages.iter().max_by(|a, b| sure(a).total_cmp(&sure(b))).ok_or(Trouble::Failed)?;
    Ok((heard.as_str(), sure(heard)))
}

/// Writes down the sound: the language it was taken to be in and the words, or `None` when
/// nobody speaks in it.
fn write_down(asked: &Asked) -> Result<Option<(String, String)>, Trouble> {
    if !processor_fits() {
        return Err(Trouble::Unsupported);
    }
    if !asked.model.is_file() {
        return Err(Trouble::NoModel);
    }
    let sound = sound::read(&asked.sound).ok_or(Trouble::Unreadable)?;
    if sound::is_silent(&sound) {
        return Ok(None);
    }

    // What the recognizer has to say of itself goes nowhere: the standard output is the words'.
    whisper_rs::install_logging_hooks();
    let model = asked.model.to_str().ok_or(Trouble::NoModel)?;
    let context =
        WhisperContext::new_with_params(model, WhisperContextParameters::default()).map_err(|_| Trouble::NoModel)?;
    let mut state = context.create_state().map_err(|_| Trouble::Failed)?;
    let threads = threads();
    let (tag, sure) = language(&mut state, &sound, &asked.languages, threads)?;
    let spoken = short(tag);

    // One guess at a time, not five side by side: on voices of people, clean and under
    // noise, the words came out the same, with 120 MB less memory and a fifth less time.
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(i32::try_from(threads).unwrap_or(1));
    params.set_language(Some(&spoken));
    params.set_translate(false);
    // Each sound is on its own: what was said in another is no clue to this one.
    params.set_no_context(true);
    params.set_suppress_blank(true);
    params.set_suppress_nst(true);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    state.full(params, &sound).map_err(|_| Trouble::Failed)?;

    let parts: Vec<words::Part> = state
        .as_iter()
        .filter(|segment| segment.no_speech_probability() < words::NO_SPEECH)
        .filter_map(|segment| {
            // The recognizer counts time in hundredths of a second.
            let seconds = (segment.end_timestamp() - segment.start_timestamp()).max(0) as f32 / 100.0;
            segment.to_str_lossy().ok().map(|text| words::Part { text: text.into_owned(), seconds })
        })
        .collect();
    Ok(words::said(&parts, sure >= words::CLEAR).map(|said| (tag.to_owned(), said)))
}

fn run(args: impl Iterator<Item = String>) -> Result<Option<(String, String)>, Trouble> {
    let asked = asked(args).ok_or(Trouble::Usage)?;
    if !Path::new(&asked.sound).is_file() {
        return Err(Trouble::Unreadable);
    }
    write_down(&asked)
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1)) {
        Ok(Some((language, said))) => {
            println!("{language}\n{said}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(trouble) => {
            eprintln!("{}", trouble.word());
            ExitCode::from(trouble.status())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> impl Iterator<Item = String> {
        words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>().into_iter()
    }

    #[test]
    fn the_command_line_names_the_model_the_sound_and_the_languages() {
        let wanted = Asked {
            model: PathBuf::from("/m/model.bin"),
            sound: PathBuf::from("/v/a.wav"),
            languages: vec!["pt-BR".to_owned(), "en-US".to_owned()],
        };
        assert_eq!(asked(args(&["--model", "/m/model.bin", "/v/a.wav", "pt-BR", "en-US"])), Some(wanted));
        // The model may be named anywhere.
        let after = asked(args(&["/v/a.wav", "pt-BR", "--model", "/m/model.bin"])).unwrap();
        assert_eq!((after.model, after.languages), (PathBuf::from("/m/model.bin"), vec!["pt-BR".to_owned()]));
        assert_eq!(asked(args(&["/v/a.wav", "pt-BR"])), None, "no model");
        assert_eq!(asked(args(&["--model", "/m/model.bin", "/v/a.wav"])), None, "no language");
        assert_eq!(asked(args(&["--model"])), None);
        assert_eq!(asked(args(&[])), None);
    }

    #[test]
    fn a_language_is_known_to_the_recognizer_by_its_first_part() {
        assert_eq!(short("pt-BR"), "pt");
        assert_eq!(short("en_US"), "en");
        assert_eq!(short("EN"), "en");
    }

    #[test]
    fn what_cannot_be_done_is_said_in_a_word_and_a_status() {
        assert_eq!(run(args(&["nothing"])), Err(Trouble::Usage));
        let missing = ["--model", "/nowhere/model.bin", "/nowhere/sound.wav", "pt-BR"];
        assert_eq!(run(args(&missing)), Err(Trouble::Unreadable));
        assert_eq!((Trouble::NoModel.word(), Trouble::NoModel.status()), ("no-model", 4));
        assert_eq!((Trouble::Unsupported.word(), Trouble::Unsupported.status()), ("unsupported", 3));
        assert_eq!((Trouble::Unreadable.word(), Trouble::Unreadable.status()), ("unreadable", 1));
        assert_eq!((Trouble::Failed.word(), Trouble::Failed.status()), ("failed", 1));
    }

    #[test]
    fn a_sound_without_its_model_says_so_before_anything_is_read() {
        let dir = std::env::temp_dir().join(format!("zapspace-whisper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sound = dir.join("a.wav");
        std::fs::write(&sound, b"not a sound").unwrap();
        let model = dir.join("model.bin");
        let line = ["--model", model.to_str().unwrap(), sound.to_str().unwrap(), "pt-BR"];
        if processor_fits() {
            assert_eq!(run(args(&line)), Err(Trouble::NoModel));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
