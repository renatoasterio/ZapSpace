//! Writing down what is said in the sounds of a conversation.
//!
//! The user asks for it on the card of a voice note or of an audio. The account brings the
//! file to its private viewing folder, as it does to play it; the background worker makes it
//! a sound the recognizer reads and hands it to a small helper beside this binary, which
//! writes it down on this machine. The words are kept in the account's archive with the
//! message (`Archive::set_transcript`), so they are shown from then on and found by the
//! search.
//!
//! There are two helpers, tried in this order where both are there:
//!
//! - `zapspace-transcribe` (`helper/transcribe.swift`) has the recognizer of macOS 26 and
//!   later do it. It needs nothing brought.
//! - `zapspace-whisper` (`crates/zapspace-whisper`) is the recognizer on Windows, on Linux
//!   and on a macOS that has none of its own. It reads a model, a file that is brought
//!   once, when the user says so ([`crate::speech`]). Until it is there, a sound the user
//!   asks for has the window offer to bring it, and the ones that arrive wait.
//!
//! An account may be set to have it done by itself (`AccountProfile::transcribe`): the
//! engine tells of each sound that arrives for it, and they wait here for their turn, a few
//! at a time, so that a morning of voice notes arriving at once is not a morning of files
//! all brought together. What goes wrong with one of those is not told: nobody asked.
//!
//! Where neither helper is there (a build without them) nothing is offered, and the choice
//! of the account is not shown.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use zapspace_model::{AccountId, FetchError, Jid, MessageId};

use crate::open::MediaKey;

/// The languages a sound may be in. The first is the one the sounds are expected in: the
/// helpers keep it unless they hear another clearly, and more surely than it.
pub const LANGUAGES: [&str; 2] = ["pt-BR", "en-US"];

/// A program that writes sounds down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reader {
    pub helper: PathBuf,
    /// The model it reads, for the one that has none of its own.
    pub model: Option<PathBuf>,
}

/// Where a helper is: beside this binary under `name`, unless the variable says otherwise.
fn beside(name: &str, variable: &str) -> Option<PathBuf> {
    let path = match std::env::var_os(variable) {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe().ok()?.parent()?.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
    };
    path.is_file().then_some(path)
}

/// The helpers that are here, in the order they are tried: the system's recognizer, where
/// there is one, before the one that comes with the program and reads `model`.
fn readers(model: &Path) -> Vec<Reader> {
    let system =
        beside("zapspace-transcribe", "ZAPSPACE_TRANSCRIBE_HELPER").map(|helper| Reader { helper, model: None });
    let own = beside("zapspace-whisper", "ZAPSPACE_WHISPER_HELPER")
        .map(|helper| Reader { helper, model: Some(model.to_owned()) });
    system.into_iter().chain(own).collect()
}

/// How many sounds that arrived are brought and written down at a time.
const AT_ONCE: usize = 2;

/// How many sounds that arrived wait for their turn. Past it the oldest is let go: it can
/// still be written down by hand.
const WAITING: usize = 200;

/// Why a sound was not written down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// Its file could not be brought.
    Fetch(FetchError),
    /// Nobody speaks in it: music, noise, silence.
    Silent,
    /// Nothing here can write a sound down: the system has no recognizer that works on the
    /// machine itself, and the processor cannot run the one that comes with the program.
    NoRecognizer,
    /// The system has no model for the languages, and could not bring one.
    NoModel,
    /// The model of the recognizer that comes with the program has not been brought.
    NeedsModel,
    Failed,
}

impl Trouble {
    /// What the user is told.
    pub fn text(self) -> &'static str {
        match self {
            Self::Fetch(FetchError::Offline) => {
                "A conta está desconectada: não foi possível baixar o áudio para transcrever."
            }
            Self::Fetch(FetchError::Gone) => "O servidor não tem mais este áudio: não há o que transcrever.",
            Self::Fetch(_) => "Não foi possível baixar o áudio para transcrever.",
            Self::Silent => "Nenhuma fala foi reconhecida neste áudio.",
            Self::NoRecognizer if cfg!(target_os = "macos") => {
                "Este Mac não consegue transcrever: a transcrição usa o reconhecimento de fala do macOS 26 ou mais novo."
            }
            Self::NoRecognizer => {
                "Este computador não consegue transcrever: o processador não tem os recursos (AVX2) que o \
                 reconhecimento de fala usa."
            }
            Self::NoModel => {
                "O sistema não tem o modelo de fala em português nem em inglês, e não conseguiu baixá-lo. \
                 Confira a conexão e tente de novo."
            }
            Self::NeedsModel => "Para transcrever neste computador, falta baixar o modelo de fala.",
            Self::Failed => "Não foi possível transcrever este áudio.",
        }
    }
}

/// The sounds being written down.
#[derive(Default)]
pub struct Scribe {
    /// The helpers that are here, in the order they are tried.
    readers: Vec<Reader>,
    /// The model of the helper that reads one is where it is to be.
    model_here: bool,
    /// Asked for, and their file is on its way.
    fetching: HashSet<MediaKey>,
    /// Their file is here and the helper has it.
    reading: HashSet<MediaKey>,
    /// Sounds that arrived, to be written down by themselves when there is room.
    waiting: VecDeque<MediaKey>,
    /// Of the ones under way, those nobody asked for by hand: what goes wrong is not told.
    unasked: HashSet<MediaKey>,
    /// Nothing here can write a sound down, as the helpers said: nothing is tried by itself
    /// any more.
    deaf: bool,
}

impl Scribe {
    /// The helpers beside this binary, with the model kept in the folder of the program's
    /// data, `data`.
    pub fn new(data: &Path) -> Self {
        let model = crate::speech::file(data);
        Self { readers: readers(&model), model_here: model.is_file(), ..Self::default() }
    }

    /// One whose only helper, the system's, is said to be at `helper`, for a test.
    #[cfg(test)]
    pub fn with_helper(helper: &str) -> Self {
        Self { readers: vec![Reader { helper: PathBuf::from(helper), model: None }], ..Self::default() }
    }

    /// One whose helpers are said to be these, with the model there or not, for a test.
    #[cfg(test)]
    pub fn with_readers(readers: Vec<Reader>, model_here: bool) -> Self {
        Self { readers, model_here, ..Self::default() }
    }

    /// Whether sounds can be written down here at all.
    pub fn can(&self) -> bool {
        !self.readers.is_empty()
    }

    /// Whether nothing can be written down before the model is brought: the helper that
    /// reads one is the one there is, and its model is not there.
    pub fn needs_model(&self) -> bool {
        !self.model_here && self.readers.first().is_some_and(|reader| reader.model.is_some())
    }

    /// Where the model is to be, when there is a helper that reads one.
    pub fn model_file(&self) -> Option<&Path> {
        self.readers.iter().find_map(|reader| reader.model.as_deref())
    }

    /// The model was brought: the sounds that waited for it can go.
    pub fn model_arrived(&mut self) {
        self.model_here = true;
    }

    /// Notes that the sound of `key` is to be written down. Returns whether its file has to
    /// be asked for (false when that is already under way, or cannot be done here).
    ///
    /// A sound that was to be written down by itself is the user's from here on: it does not
    /// wait for its turn, and what goes wrong with it is told.
    pub fn ask(&mut self, key: MediaKey) -> bool {
        if !self.can() {
            return false;
        }
        self.waiting.retain(|waiting| *waiting != key);
        self.unasked.remove(&key);
        !self.reading.contains(&key) && self.fetching.insert(key)
    }

    /// Notes that a sound arrived on an account that has them written down by themselves.
    /// It waits for [`Scribe::next`].
    pub fn arrives(&mut self, key: MediaKey) {
        let known = self.fetching.contains(&key) || self.reading.contains(&key) || self.waiting.contains(&key);
        if !self.can() || self.deaf || known {
            return;
        }
        if self.waiting.len() >= WAITING {
            self.waiting.pop_front();
        }
        self.waiting.push_back(key);
    }

    /// The next sound that arrived whose file is to be asked for now, while there is room
    /// for one more. Call it until it gives none.
    pub fn next(&mut self) -> Option<MediaKey> {
        // Without its model nothing would be written down: they wait for it.
        if self.needs_model() || self.fetching.len() + self.reading.len() >= AT_ONCE {
            return None;
        }
        let key = self.waiting.pop_front()?;
        self.fetching.insert(key.clone());
        self.unasked.insert(key.clone());
        Some(key)
    }

    /// The sounds of an account that wait for their turn are let go: it is not to have them
    /// written down by themselves any more. The ones under way are finished.
    pub fn leave(&mut self, account: AccountId) {
        self.waiting.retain(|key| key.account != account);
    }

    /// Lets go of everything of an account that is not there any more.
    pub fn forget(&mut self, account: AccountId) {
        self.fetching.retain(|key| key.account != account);
        self.reading.retain(|key| key.account != account);
        self.waiting.retain(|key| key.account != account);
        self.unasked.retain(|key| key.account != account);
    }

    /// The messages of a chat whose sound is being written down.
    pub fn busy_in(&self, account: AccountId, chat: &Jid) -> Vec<MessageId> {
        let of_chat = |key: &&MediaKey| key.account == account && key.chat == *chat;
        self.fetching.iter().chain(&self.reading).filter(of_chat).map(|key| key.id.clone()).collect()
    }

    /// The account answered about the file of `key`. `None` when nobody asked for it to be
    /// written down; otherwise the helpers to try, in order, and the file to give them, or
    /// why there is none.
    pub fn arrived(
        &mut self,
        key: &MediaKey,
        outcome: &Result<PathBuf, FetchError>,
    ) -> Option<Result<(Vec<Reader>, PathBuf), Trouble>> {
        if !self.fetching.remove(key) {
            return None;
        }
        Some(match outcome {
            Ok(path) if self.can() => {
                self.reading.insert(key.clone());
                Ok((self.readers.clone(), path.clone()))
            }
            Ok(_) => Err(self.told(key, Trouble::Failed)?),
            Err(reason) => Err(self.told(key, Trouble::Fetch(*reason))?),
        })
    }

    /// The helper is done with `key`. Returns what the user is to be told went wrong: nothing
    /// of a sound nobody asked for.
    pub fn done(&mut self, key: &MediaKey, outcome: Result<(), Trouble>) -> Option<Trouble> {
        self.reading.remove(key);
        let trouble = outcome.err();
        // Nothing here writes sounds down: the ones that wait would only say the same.
        if trouble == Some(Trouble::NoRecognizer) {
            self.deaf = true;
            self.waiting.clear();
        }
        // The helper that reads a model was reached, and its model is not there: whatever
        // comes before it said it cannot do it, and is not asked again.
        if trouble == Some(Trouble::NeedsModel) {
            self.model_here = false;
            self.readers.retain(|reader| reader.model.is_some());
        }
        match trouble {
            Some(trouble) => self.told(key, trouble),
            None => {
                self.unasked.remove(key);
                None
            }
        }
    }

    /// `trouble`, when the user is to hear of it. `key` is over either way.
    fn told(&mut self, key: &MediaKey, trouble: Trouble) -> Option<Trouble> {
        (!self.unasked.remove(key)).then_some(trouble)
    }
}

#[cfg(test)]
mod tests {
    use zapspace_model::MediaPart;

    use super::*;

    fn key(id: &str) -> MediaKey {
        MediaKey {
            account: AccountId::from_u128(1),
            chat: Jid::new("5511999998888@s.whatsapp.net"),
            id: MessageId::new(id),
            part: MediaPart::Main,
        }
    }

    fn scribe() -> Scribe {
        Scribe::with_helper("/bin/zapspace-transcribe")
    }

    #[test]
    fn a_sound_is_asked_for_once_and_followed_until_it_is_written_down() {
        let mut scribe = scribe();
        let chat = key("A").chat;
        assert!(scribe.ask(key("A")));
        assert!(!scribe.ask(key("A")), "its file is already on its way");
        assert_eq!(scribe.busy_in(key("A").account, &chat), [MessageId::new("A")]);
        assert!(scribe.busy_in(key("A").account, &Jid::new("other@s.whatsapp.net")).is_empty());

        // A file nobody asked to have written down is somebody else's.
        assert_eq!(scribe.arrived(&key("B"), &Ok(PathBuf::from("/v/b.ogg"))), None);
        let given = scribe.arrived(&key("A"), &Ok(PathBuf::from("/v/a.ogg"))).unwrap().unwrap();
        let system = Reader { helper: PathBuf::from("/bin/zapspace-transcribe"), model: None };
        assert_eq!(given, (vec![system], PathBuf::from("/v/a.ogg")));
        // The same file told of again (it was asked for to be played too) starts nothing.
        assert_eq!(scribe.arrived(&key("A"), &Ok(PathBuf::from("/v/a.ogg"))), None);
        assert!(!scribe.ask(key("A")), "the helper has it");
        assert_eq!(scribe.busy_in(key("A").account, &chat), [MessageId::new("A")]);

        assert_eq!(scribe.done(&key("A"), Ok(())), None);
        assert!(scribe.busy_in(key("A").account, &chat).is_empty());
        assert!(scribe.ask(key("A")), "it can be asked for again");
        // What goes wrong with a sound the user asked for is told.
        scribe.arrived(&key("A"), &Ok(PathBuf::from("/v/a.ogg"))).unwrap().unwrap();
        assert_eq!(scribe.done(&key("A"), Err(Trouble::Silent)), Some(Trouble::Silent));
    }

    #[test]
    fn sounds_that_arrive_take_their_turn_and_say_nothing_of_what_goes_wrong() {
        let mut scribe = scribe();
        let file = |name: &str| Ok(PathBuf::from(format!("/v/{name}.ogg")));
        for id in ["A", "B", "C", "D"] {
            scribe.arrives(key(id));
        }
        scribe.arrives(key("A"));
        // Two at a time, in the order they came.
        assert_eq!(scribe.next(), Some(key("A")));
        assert_eq!(scribe.next(), Some(key("B")));
        assert_eq!(scribe.next(), None);
        assert_eq!(scribe.busy_in(key("A").account, &key("A").chat).len(), 2, "the ones that wait are not shown");

        // A file that does not come is nobody's trouble, and makes room for the next.
        assert_eq!(scribe.arrived(&key("A"), &Err(FetchError::Gone)), None);
        assert_eq!(scribe.next(), Some(key("C")));
        assert_eq!(scribe.next(), None);
        // Nor is a sound in which nobody speaks.
        assert!(scribe.arrived(&key("B"), &file("b")).unwrap().is_ok());
        assert_eq!(scribe.next(), None, "the helper has one and a file is on its way");
        assert_eq!(scribe.done(&key("B"), Err(Trouble::Silent)), None);

        // Asked for by hand while it waits, a sound is the user's: it goes now, and is told of.
        assert!(scribe.ask(key("D")));
        assert_eq!(scribe.next(), None);
        assert_eq!(
            scribe.arrived(&key("D"), &Err(FetchError::Offline)),
            Some(Err(Trouble::Fetch(FetchError::Offline)))
        );
        // And so is one that was already on its way by itself.
        assert!(!scribe.ask(key("C")), "its file is already asked for");
        assert!(scribe.arrived(&key("C"), &file("c")).unwrap().is_ok());
        assert_eq!(scribe.done(&key("C"), Err(Trouble::Failed)), Some(Trouble::Failed));
        assert!(scribe.busy_in(key("A").account, &key("A").chat).is_empty());
    }

    #[test]
    fn a_system_without_a_recognizer_is_not_asked_again_by_itself() {
        let mut scribe = scribe();
        for id in ["A", "B", "C"] {
            scribe.arrives(key(id));
        }
        assert_eq!(scribe.next(), Some(key("A")));
        assert_eq!(scribe.next(), Some(key("B")));
        scribe.arrived(&key("A"), &Ok(PathBuf::from("/v/a.ogg"))).unwrap().unwrap();
        assert_eq!(scribe.done(&key("A"), Err(Trouble::NoRecognizer)), None);
        assert_eq!(scribe.next(), None, "the one that waited is let go");
        // The one that was already on its way ends, and none comes after it.
        assert_eq!(scribe.arrived(&key("B"), &Err(FetchError::Gone)), None);
        scribe.arrives(key("D"));
        assert_eq!(scribe.next(), None);
        // By hand it is still tried, and the user is told why it cannot be.
        assert!(scribe.ask(key("D")));
        scribe.arrived(&key("D"), &Ok(PathBuf::from("/v/d.ogg"))).unwrap().unwrap();
        assert_eq!(scribe.done(&key("D"), Err(Trouble::NoRecognizer)), Some(Trouble::NoRecognizer));
    }

    #[test]
    fn an_account_that_stops_or_goes_takes_its_sounds_with_it() {
        let mut scribe = scribe();
        let other = MediaKey { account: AccountId::from_u128(2), ..key("Z") };
        for waiting in [key("A"), key("B"), key("C"), other.clone()] {
            scribe.arrives(waiting);
        }
        assert_eq!(scribe.next(), Some(key("A")));
        assert_eq!(scribe.next(), Some(key("B")));
        // Not written down by themselves any more: what waits is let go, what is under way ends.
        scribe.leave(key("A").account);
        assert_eq!(scribe.busy_in(key("A").account, &key("A").chat).len(), 2);
        // Removed: nothing of it is left, and the other account's sound has its turn.
        scribe.forget(key("A").account);
        assert!(scribe.busy_in(key("A").account, &key("A").chat).is_empty());
        assert_eq!(scribe.next(), Some(other));
        assert_eq!(scribe.next(), None);
    }

    #[test]
    fn a_file_that_does_not_come_is_told_and_forgotten() {
        let mut scribe = scribe();
        assert!(scribe.ask(key("A")));
        let trouble = scribe.arrived(&key("A"), &Err(FetchError::Gone)).unwrap().unwrap_err();
        assert_eq!(trouble, Trouble::Fetch(FetchError::Gone));
        assert!(trouble.text().contains("não tem mais"));
        assert!(scribe.busy_in(key("A").account, &key("A").chat).is_empty());
    }

    #[test]
    fn the_helper_that_reads_a_model_waits_for_it_to_be_brought() {
        let own =
            Reader { helper: PathBuf::from("/bin/zapspace-whisper"), model: Some(PathBuf::from("/d/fala/m.bin")) };
        let mut scribe = Scribe::with_readers(vec![own.clone()], false);
        assert!(scribe.can());
        assert!(scribe.needs_model());
        assert_eq!(scribe.model_file(), Some(Path::new("/d/fala/m.bin")));
        // The sounds that arrive wait for it, and go once it is there.
        scribe.arrives(key("A"));
        assert_eq!(scribe.next(), None);
        scribe.model_arrived();
        assert!(!scribe.needs_model());
        assert_eq!(scribe.next(), Some(key("A")));
        let given = scribe.arrived(&key("A"), &Ok(PathBuf::from("/v/a.ogg"))).unwrap().unwrap();
        assert_eq!(given, (vec![own.clone()], PathBuf::from("/v/a.ogg")));
        // The file went away since: it is known from then on, and nobody is told of a
        // sound nobody asked for.
        assert_eq!(scribe.done(&key("A"), Err(Trouble::NeedsModel)), None);
        assert!(scribe.needs_model());

        // With the system's helper first, nothing is known of the model until the system
        // says it has no recognizer and the other one is reached.
        let system = Reader { helper: PathBuf::from("/bin/zapspace-transcribe"), model: None };
        let mut scribe = Scribe::with_readers(vec![system.clone(), own.clone()], false);
        assert!(!scribe.needs_model());
        assert!(scribe.ask(key("B")));
        let given = scribe.arrived(&key("B"), &Ok(PathBuf::from("/v/b.ogg"))).unwrap().unwrap();
        assert_eq!(given.0, [system, own.clone()]);
        assert_eq!(scribe.done(&key("B"), Err(Trouble::NeedsModel)), Some(Trouble::NeedsModel));
        assert!(scribe.needs_model());
        // The system's is not asked again.
        scribe.model_arrived();
        assert!(scribe.ask(key("B")));
        assert_eq!(scribe.arrived(&key("B"), &Ok(PathBuf::from("/v/b.ogg"))).unwrap().unwrap().0, [own]);
        // One that needs no model never waits for one.
        assert!(!Scribe::with_helper("/bin/zapspace-transcribe").needs_model());
        assert_eq!(Scribe::with_helper("/bin/zapspace-transcribe").model_file(), None);
    }

    #[test]
    fn nothing_is_offered_where_the_helper_is_not() {
        let mut scribe = Scribe::default();
        assert!(!scribe.can());
        assert!(!scribe.needs_model());
        assert!(!scribe.ask(key("A")));
        scribe.arrives(key("A"));
        assert_eq!(scribe.next(), None);
        assert!(scribe.busy_in(key("A").account, &key("A").chat).is_empty());
    }
}
