//! The model of the recognizer that comes with the program: where it is kept, and how it is
//! brought.
//!
//! Where the system has no recognizer of its own (Windows, Linux, a macOS before 26) sounds
//! are written down by `zapspace-whisper`, which reads a model: one file, the same for every
//! account, too big to come inside the installer. It is brought once, when the user says
//! so, and kept beside the accounts.
//!
//! Only HTTPS is spoken, to where the authors of whisper.cpp publish their models and to
//! where that sends the file from. Nothing of the user goes with the request, and what
//! arrives is only kept if it is the file this program was written for: its size and its
//! SHA-256 are here. Nothing is brought in the demonstration, which talks to nobody.

use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

/// The name the model is kept under.
const FILE: &str = "ggml-large-v3-turbo-q5_0.bin";

/// Where it is brought from: the "large-v3-turbo" model of Whisper, in five bits, as the
/// authors of whisper.cpp publish it, at the revision this program was tried with. On
/// people talking in Portuguese it gets half as many words wrong as the "small" one that
/// came before it (see docs/MIDIA.md), for three times the file and four times the wait.
const ADDRESS: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/\
                       5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q5_0.bin";

/// The names earlier versions kept their model under. Nothing reads them any more: they
/// are taken away when the model of this one arrives.
const FORMER: [&str; 1] = ["ggml-small-q5_1.bin"];

/// Who it is brought from, as the user is told.
pub const HOST: &str = "huggingface.co";

/// How big it is.
pub const SIZE: u64 = 574_041_195;

/// What it is: anything else that arrives is thrown away.
const SHA256: &str = "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2";

/// Where the model is kept: in the folder of the program's data, `data`, unless
/// `ZAPSPACE_WHISPER_MODEL` names a file of the user's own choosing.
pub fn file(data: &Path) -> PathBuf {
    match std::env::var_os("ZAPSPACE_WHISPER_MODEL") {
        Some(named) => PathBuf::from(named),
        None => data.join("fala").join(FILE),
    }
}

/// Whether the file was named by the user: it is then brought there even in the
/// demonstration, which is how bringing it is tried from end to end with no real account.
pub fn named() -> bool {
    std::env::var_os("ZAPSPACE_WHISPER_MODEL").is_some()
}

/// Why the model was not brought. What the network or the system said is not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// No network, or the server said no.
    Network,
    /// What arrived is not the model: another size or another digest.
    Mismatch,
    /// The file could not be written.
    Disk,
}

impl Trouble {
    /// What the user is told.
    pub fn text(self) -> &'static str {
        match self {
            Self::Network => "Não foi possível baixar o modelo de fala. Confira a conexão e tente de novo.",
            Self::Mismatch => "O arquivo que chegou não é o modelo de fala esperado, e foi descartado.",
            Self::Disk => "Não foi possível gravar o modelo de fala no disco. Confira o espaço livre.",
        }
    }
}

/// Why a bringing stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    ByTheUser,
    /// The demonstration went as far as it goes: nothing was brought.
    Pretended,
    By(Trouble),
}

impl From<Trouble> for Stopped {
    fn from(trouble: Trouble) -> Self {
        Self::By(trouble)
    }
}

/// A bringing under way: how far it is, and the way to give it up.
#[derive(Clone, Debug, Default)]
pub struct Bringing {
    done: Arc<AtomicU64>,
    cancelled: Arc<AtomicBool>,
}

impl Bringing {
    /// How many bytes arrived.
    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// How far it is, from 0 to 1.
    pub fn fraction(&self) -> f32 {
        (self.done() as f64 / SIZE as f64).clamp(0.0, 1.0) as f32
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Where the bringing of the model is, as the window shows it.
#[derive(Clone, Debug, Default)]
pub enum Stage {
    /// Nothing to say.
    #[default]
    Quiet,
    /// The model is needed: the user is asked.
    Asked,
    Bringing(Bringing),
    Failed(Trouble),
}

/// A bringing for the background to do.
pub struct Order {
    /// Where the model is to be.
    pub file: PathBuf,
    pub bringing: Bringing,
    /// Show what a bringing looks like, with nothing brought.
    pub pretend: bool,
}

/// Brings the model to where `order` says. It blocks until the file is whole and checked,
/// or until it is given up: call it from a thread of its own.
pub fn bring(order: &Order) -> Result<(), Stopped> {
    if order.pretend {
        return pretend(&order.bringing);
    }
    let folder = order.file.parent().ok_or(Trouble::Disk)?;
    std::fs::create_dir_all(folder).map_err(|_| Trouble::Disk)?;
    let part = order.file.with_extension("bin.part");
    let outcome = download(&part, &order.bringing);
    if outcome.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    outcome?;
    std::fs::rename(&part, &order.file).map_err(|_| Trouble::Disk)?;
    // A folder the user named is the user's: only the program's own is tidied.
    if !named() {
        forget_former(folder);
    }
    Ok(())
}

/// Takes the model of an earlier version away from `folder`, where the program keeps its
/// own: a file as big as that one is not left behind with nothing to read it.
fn forget_former(folder: &Path) {
    for name in FORMER {
        let _ = std::fs::remove_file(folder.join(name));
    }
}

fn download(part: &Path, bringing: &Bringing) -> Result<(), Stopped> {
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(5)
        .user_agent(concat!("ZapSpace/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // A download that stops coming is given up, however long a whole one may take.
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .new_agent();
    let mut response = agent.get(ADDRESS).call().map_err(|_| Trouble::Network)?;
    receive(response.body_mut().as_reader(), part, SIZE, SHA256, bringing)
}

/// Writes what `body` gives to `part`, and says whether it is `size` bytes whose SHA-256 is
/// `sha256` (in hexadecimal).
fn receive(mut body: impl Read, part: &Path, size: u64, sha256: &str, bringing: &Bringing) -> Result<(), Stopped> {
    let mut file = std::fs::File::create(part).map_err(|_| Trouble::Disk)?;
    let mut sum = Sha256::new();
    let mut done = 0_u64;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        if bringing.cancelled() {
            return Err(Stopped::ByTheUser);
        }
        let read = body.read(&mut buffer).map_err(|_| Trouble::Network)?;
        if read == 0 {
            break;
        }
        done += read as u64;
        // More than the model is not the model: no need to take it all.
        if done > size {
            return Err(Trouble::Mismatch.into());
        }
        sum.update(&buffer[..read]);
        file.write_all(&buffer[..read]).map_err(|_| Trouble::Disk)?;
        bringing.done.store(done, Ordering::Relaxed);
    }
    file.sync_all().map_err(|_| Trouble::Disk)?;
    let digest: String = sum.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if done != size || digest != sha256 {
        return Err(Trouble::Mismatch.into());
    }
    Ok(())
}

/// What a bringing looks like, with nothing brought.
fn pretend(bringing: &Bringing) -> Result<(), Stopped> {
    for step in 0..=40 {
        if bringing.cancelled() {
            return Err(Stopped::ByTheUser);
        }
        bringing.done.store(SIZE / 40 * step, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(Stopped::Pretended)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn what_arrives_is_kept_only_when_it_is_what_was_expected() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("modelo.bin.part");
        let model = vec![7_u8; 200_000];
        let sha = digest(&model);
        let size = model.len() as u64;

        let bringing = Bringing::default();
        assert_eq!(receive(model.as_slice(), &part, size, &sha, &bringing), Ok(()));
        assert_eq!(std::fs::read(&part).unwrap(), model);
        assert_eq!(bringing.done(), size);

        // Cut short, longer, or another file of the same size: none of them is the model.
        let fresh = Bringing::default;
        assert_eq!(receive(&model[..1000], &part, size, &sha, &fresh()), Err(Stopped::By(Trouble::Mismatch)));
        let longer = vec![7_u8; 200_001];
        assert_eq!(receive(longer.as_slice(), &part, size, &sha, &fresh()), Err(Stopped::By(Trouble::Mismatch)));
        let other = vec![8_u8; 200_000];
        assert_eq!(receive(other.as_slice(), &part, size, &sha, &fresh()), Err(Stopped::By(Trouble::Mismatch)));

        // Given up: nothing more is read.
        let given_up = Bringing::default();
        given_up.cancel();
        assert_eq!(receive(model.as_slice(), &part, size, &sha, &given_up), Err(Stopped::ByTheUser));
        assert_eq!(given_up.done(), 0);

        // Nowhere to write it.
        let nowhere = dir.path().join("no").join("such").join("folder.part");
        assert_eq!(receive(model.as_slice(), &nowhere, size, &sha, &fresh()), Err(Stopped::By(Trouble::Disk)));
    }

    #[test]
    fn the_model_is_asked_of_one_address_over_https_and_checked_by_its_digest() {
        assert!(ADDRESS.starts_with(&format!("https://{HOST}/")));
        assert!(ADDRESS.ends_with(FILE));
        assert_eq!(SHA256.len(), 64);
        assert!(SHA256.bytes().all(|letter| letter.is_ascii_hexdigit() && !letter.is_ascii_uppercase()));
        // Where it is kept, when nobody says otherwise.
        if !named() {
            assert_eq!(file(Path::new("/dados")), Path::new("/dados").join("fala").join(FILE));
        }
    }

    #[test]
    fn the_model_of_an_earlier_version_is_taken_away_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let former = dir.path().join(FORMER[0]);
        let model = dir.path().join(FILE);
        let other = dir.path().join("outro.bin");
        for file in [&former, &model, &other] {
            std::fs::write(file, b"x").unwrap();
        }
        forget_former(dir.path());
        assert!(!former.exists());
        assert!(model.is_file() && other.is_file());
        // With nothing to take away, nothing happens.
        forget_former(dir.path());
        assert!(!FORMER.contains(&FILE));
    }

    #[test]
    fn the_demonstration_brings_nothing_and_can_be_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let bringing = Bringing::default();
        bringing.cancel();
        let order = Order { file: dir.path().join("fala").join(FILE), bringing, pretend: true };
        assert_eq!(bring(&order), Err(Stopped::ByTheUser));
        assert!(!dir.path().join("fala").exists(), "nothing was written");
        assert_eq!(Bringing::default().fraction(), 0.0);
    }
}
