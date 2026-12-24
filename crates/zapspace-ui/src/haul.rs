//! Several files of a conversation saved with one click: the ones of the messages picked.
//!
//! Each file is brought from the server and then copied to the Downloads folder, or to the
//! one the user chose. A few come
//! at a time, so that a long selection neither floods the account nor pushes its own files
//! out of the private viewing folder, and they are copied in the order of the conversation,
//! whatever the order they arrive in: "Foto do ZapSpace (2)" is the second photo. One that
//! cannot be brought does not stop the others. What is said of it all is a single line.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use zapspace_model::{AccountId, FetchError};

use crate::open::{self, MediaKey};

/// How many files are on their way, or here waiting for one before them, at a time.
const AT_ONCE: usize = 4;

/// How much those may weigh together (one alone may weigh anything): well under what the
/// viewing folder holds, so none is let go before it is copied.
const WEIGHT_AT_ONCE: u64 = 128 * 1024 * 1024;

/// One file to be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub key: MediaKey,
    /// The name it gets.
    pub name: String,
    pub size: u64,
    /// The folder it goes to: Downloads, without one.
    pub folder: Option<PathBuf>,
}

/// One file that is here, to be copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub from: PathBuf,
    pub name: String,
    pub folder: Option<PathBuf>,
}

/// A folder in the middle of a line: `pasta Downloads`, `pasta "Obra"`.
pub fn folder_words(folder: Option<&Path>) -> String {
    match folder {
        None => "pasta Downloads".to_owned(),
        // The root of a disk has no name of its own.
        Some(folder) => {
            let name = folder.file_name().map_or_else(|| folder.to_string_lossy(), |name| name.to_string_lossy());
            format!("pasta \"{name}\"")
        }
    }
}

enum Stage {
    /// Not asked for yet.
    Queued,
    /// On its way.
    Asked,
    /// Brought, or known not to come.
    Answered(Result<PathBuf, FetchError>),
}

/// The files being saved together. Picking more while some are on their way adds to them.
#[derive(Default)]
pub struct Haul {
    files: VecDeque<(Wanted, Stage)>,
    /// Handed over to be copied, with no word of it yet.
    copying: usize,
    total: usize,
    saved: usize,
    /// The folders they go to, each once.
    folders: Vec<Option<PathBuf>>,
    /// Why the first of those that failed did.
    trouble: Option<String>,
}

impl Haul {
    /// Adds files to be saved. One that is already waiting for its turn is not saved
    /// twice in the same folder.
    pub fn add(&mut self, wanted: Vec<Wanted>) {
        for file in wanted {
            if !self.files.iter().any(|(known, _)| known.key == file.key && known.folder == file.folder) {
                self.total += 1;
                if !self.folders.contains(&file.folder) {
                    self.folders.push(file.folder.clone());
                }
                self.files.push_back((file, Stage::Queued));
            }
        }
    }

    /// The files to ask the accounts for now.
    pub fn next_asks(&mut self) -> Vec<MediaKey> {
        let under_way = self.files.iter().filter(|(_, stage)| !matches!(stage, Stage::Queued));
        let (mut count, mut weight) =
            under_way.fold((0, 0u64), |(count, weight), (file, _)| (count + 1, weight + file.size));
        let mut asks = Vec::new();
        for (file, stage) in self.files.iter_mut().filter(|(_, stage)| matches!(stage, Stage::Queued)) {
            if count > 0 && (count >= AT_ONCE || weight.saturating_add(file.size) > WEIGHT_AT_ONCE) {
                break;
            }
            *stage = Stage::Asked;
            count += 1;
            weight = weight.saturating_add(file.size);
            asks.push(file.key.clone());
        }
        asks
    }

    /// An account answered about `key`, whoever asked for it.
    pub fn arrived(&mut self, key: &MediaKey, outcome: &Result<PathBuf, FetchError>) {
        // The same file may be going to two folders.
        for (_, stage) in self.files.iter_mut().filter(|(file, _)| file.key == *key) {
            if matches!(stage, Stage::Asked) {
                *stage = Stage::Answered(outcome.clone());
            }
        }
    }

    /// The files to be copied now, each with its name and its folder: those that are here with none before
    /// them still to come.
    pub fn next_copies(&mut self) -> Vec<Copy> {
        let mut copies = Vec::new();
        while let Some((file, stage)) = self.files.pop_front() {
            match stage {
                Stage::Answered(Ok(path)) => {
                    self.copying += 1;
                    copies.push(Copy { from: path, name: file.name, folder: file.folder });
                }
                Stage::Answered(Err(reason)) => self.failed(open::fetch_error_text(reason).to_owned()),
                waiting => {
                    self.files.push_front((file, waiting));
                    break;
                }
            }
        }
        copies
    }

    /// A copy was made, or could not be.
    pub fn copied(&mut self, outcome: Result<String, String>) {
        self.copying = self.copying.saturating_sub(1);
        match outcome {
            Ok(_) => self.saved += 1,
            Err(reason) => self.failed(format!("Motivo: {reason}.")),
        }
    }

    /// The account left: nothing more of it comes.
    pub fn forget(&mut self, account: AccountId) {
        let before = self.files.len();
        self.files.retain(|(file, _)| file.key.account != account);
        if self.files.len() < before {
            self.failed("A conta foi removida.".to_owned());
        }
    }

    fn failed(&mut self, why: String) {
        self.trouble.get_or_insert(why);
    }

    /// Where the files go, as a line says it.
    fn place(&self) -> String {
        match self.folders.as_slice() {
            [folder] => format!("na {}", folder_words(folder.as_deref())),
            _ => "nas pastas escolhidas".to_owned(),
        }
    }

    /// What to say while files are being saved.
    pub fn progress(&self) -> String {
        let place = self.place();
        match self.total {
            1 => format!("Salvando 1 arquivo {place}…"),
            total => format!("Salvando {total} arquivos {place}… {} de {total}", self.saved),
        }
    }

    /// Once every file is done with, what came of them, said a single time.
    pub fn take_outcome(&mut self) -> Option<String> {
        if self.total == 0 || self.copying > 0 || !self.files.is_empty() {
            return None;
        }
        let done = std::mem::take(self);
        let place = done.place();
        let trouble = done.trouble.unwrap_or_default();
        Some(match (done.saved, done.total) {
            (1, 1) => format!("1 arquivo salvo {place}."),
            (saved, total) if saved == total => format!("{total} arquivos salvos {place}."),
            (0, _) => format!("Nenhum arquivo foi salvo. {trouble}"),
            (saved, total) => format!("{saved} de {total} arquivos salvos {place}. {trouble}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use zapspace_model::{Jid, MediaPart, MessageId};

    use super::*;

    fn wanted(id: usize, size: u64) -> Wanted {
        let key = MediaKey {
            account: AccountId::from_u128(7),
            chat: Jid::new("5511999990000@s.whatsapp.net"),
            id: MessageId::new(format!("M{id}")),
            part: MediaPart::Main,
        };
        Wanted { key, name: format!("Foto {id}"), size, folder: None }
    }

    fn path(id: usize) -> PathBuf {
        PathBuf::from(format!("/tmp/{id}.jpg"))
    }

    #[test]
    fn many_files_come_a_few_at_a_time_and_are_copied_in_order() {
        let files: Vec<_> = (0..22).map(|id| wanted(id, 3_000_000)).collect();
        let mut haul = Haul::default();
        haul.add(files.clone());
        haul.add(files[..2].to_vec());
        assert!(haul.progress().ends_with("0 de 22"), "none is saved twice");

        let mut names = Vec::new();
        loop {
            let mut asks = haul.next_asks();
            if asks.is_empty() {
                break;
            }
            assert!(asks.len() <= AT_ONCE);
            assert!(haul.next_asks().is_empty(), "no more until some are done with");
            // The last asked for is the first to come.
            asks.reverse();
            for key in &asks {
                haul.arrived(key, &Ok(path(1)));
            }
            for Copy { name, .. } in haul.next_copies() {
                haul.copied(Ok(name.clone()));
                names.push(name);
            }
        }
        assert_eq!(names, files.iter().map(|file| file.name.clone()).collect::<Vec<_>>());
        assert_eq!(haul.take_outcome().as_deref(), Some("22 arquivos salvos na pasta Downloads."));
        assert_eq!(haul.take_outcome(), None, "said once");
    }

    #[test]
    fn one_waits_for_those_before_it_and_a_failure_stops_nobody() {
        let files: Vec<_> = (0..3).map(|id| wanted(id, 10)).collect();
        let mut haul = Haul::default();
        haul.add(files.clone());
        assert_eq!(haul.next_asks().len(), 3);
        haul.arrived(&files[1].key, &Ok(path(1)));
        assert!(haul.next_copies().is_empty(), "the first has not come");
        haul.arrived(&files[0].key, &Err(FetchError::Gone));
        assert_eq!(haul.next_copies(), [Copy { from: path(1), name: "Foto 1".to_owned(), folder: None }]);
        haul.arrived(&files[2].key, &Ok(path(2)));
        assert_eq!(haul.next_copies().len(), 1);
        haul.copied(Ok("Foto 1.jpg".into()));
        assert_eq!(haul.take_outcome(), None, "a copy is still being made");
        haul.copied(Ok("Foto 2.jpg".into()));
        let said = haul.take_outcome().unwrap();
        assert!(said.starts_with("2 de 3 arquivos salvos") && said.contains("não guarda mais"), "{said}");
    }

    #[test]
    fn files_go_to_the_folder_chosen_and_the_line_names_it() {
        let to = |id, folder: &str| Wanted { folder: Some(PathBuf::from(folder)), ..wanted(id, 10) };
        let mut haul = Haul::default();
        haul.add(vec![to(0, "/fotos/Obra"), to(1, "/fotos/Obra")]);
        assert_eq!(haul.progress(), "Salvando 2 arquivos na pasta \"Obra\"… 0 de 2");
        // The same file to another folder is another copy; to the same one it is not.
        haul.add(vec![to(0, "/fotos/Obra"), wanted(0, 10)]);
        assert_eq!(haul.progress(), "Salvando 3 arquivos nas pastas escolhidas… 0 de 3");
        for key in haul.next_asks() {
            haul.arrived(&key, &Ok(path(1)));
        }
        let folders: Vec<_> = haul.next_copies().into_iter().map(|copy| copy.folder).collect();
        assert_eq!(folders, [Some("/fotos/Obra".into()), Some("/fotos/Obra".into()), None]);
        for _ in 0..3 {
            haul.copied(Ok("Foto.jpg".into()));
        }
        assert_eq!(haul.take_outcome().as_deref(), Some("3 arquivos salvos nas pastas escolhidas."));
        // What comes next starts anew.
        haul.add(vec![to(2, "/fotos/Obra")]);
        assert_eq!(haul.progress(), "Salvando 1 arquivo na pasta \"Obra\"…");
        assert_eq!(folder_words(Some(Path::new("/"))), "pasta \"/\"");
    }

    #[test]
    fn heavy_files_come_alone_and_an_account_that_leaves_holds_nothing() {
        let files: Vec<_> = (0..3).map(|id| wanted(id, 2 * WEIGHT_AT_ONCE)).collect();
        let mut haul = Haul::default();
        haul.add(files.clone());
        assert_eq!(haul.next_asks(), [files[0].key.clone()]);
        assert!(haul.next_asks().is_empty());
        haul.forget(files[0].key.account);
        assert_eq!(haul.take_outcome().as_deref(), Some("Nenhum arquivo foi salvo. A conta foi removida."));
    }
}
