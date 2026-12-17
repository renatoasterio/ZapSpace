//! The list of accounts, in tab order.
//!
//! It holds only what the user chose (a label and a colour) and an id. Phone
//! numbers and names stay inside each account's encrypted archive.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zapspace_model::{AccountId, Channel, Rgb};

use crate::CoreError;

/// The newest format this program reads.
const VERSION: u32 = 2;

/// The format of a list of WhatsApp accounts only, which is every list written before
/// there was another channel. Such a list is still written this way, so that an older
/// program goes on reading it.
const VERSION_WHATSAPP_ONLY: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRecord {
    pub id: AccountId,
    pub label: String,
    pub color: Rgb,
    /// The service the account talks to. Not written for WhatsApp, which is what a
    /// list without it means.
    #[serde(default, skip_serializing_if = "Channel::is_whatsapp")]
    pub channel: Channel,
    /// The sound a message to this number makes, by the window's word for it; `None` for
    /// the usual one. Lists written before there was a choice have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    /// Whether the sounds that arrive are written down by themselves. Written only when
    /// they are: lists from before there was a choice have it off.
    #[serde(default, skip_serializing_if = "is_off")]
    pub transcribe: bool,
    /// Whether the messages that arrive for this number are not told of. Written only when
    /// they are not: lists from before there was a choice tell of them.
    #[serde(default, skip_serializing_if = "is_off")]
    pub quiet: bool,
}

fn is_off(on: &bool) -> bool {
    !*on
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    accounts: Vec<AccountRecord>,
}

/// The registry file, read once and written whole on every change.
#[derive(Debug)]
pub struct Registry {
    path: PathBuf,
    accounts: Vec<AccountRecord>,
}

impl Registry {
    /// Loads the file, or starts empty if there is none yet. A damaged file is
    /// an error rather than silently becoming an empty list: that would hide
    /// every account from the user.
    pub fn load(path: &Path) -> Result<Self, CoreError> {
        let accounts = match fs::read(path) {
            Ok(bytes) => {
                let file: File =
                    serde_json::from_slice(&bytes).map_err(|error| CoreError::Registry(error.to_string()))?;
                if file.version > VERSION {
                    return Err(CoreError::Registry(format!("written by a newer version (format {})", file.version)));
                }
                file.accounts
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(CoreError::io("read the account list", error)),
        };
        Ok(Self { path: path.to_path_buf(), accounts })
    }

    pub fn accounts(&self) -> &[AccountRecord] {
        &self.accounts
    }

    pub fn add(&mut self, record: AccountRecord) -> Result<(), CoreError> {
        self.accounts.push(record);
        self.save()
    }

    pub fn remove(&mut self, id: AccountId) -> Result<bool, CoreError> {
        let before = self.accounts.len();
        self.accounts.retain(|record| record.id != id);
        let removed = self.accounts.len() != before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn update(&mut self, id: AccountId, label: &str, color: Rgb) -> Result<bool, CoreError> {
        let Some(record) = self.accounts.iter_mut().find(|record| record.id == id) else {
            return Ok(false);
        };
        record.label = label.to_owned();
        record.color = color;
        self.save()?;
        Ok(true)
    }

    /// Changes the sound a message to an account makes. `false` when there is no such account.
    pub fn set_sound(&mut self, id: AccountId, sound: Option<&str>) -> Result<bool, CoreError> {
        let Some(record) = self.accounts.iter_mut().find(|record| record.id == id) else {
            return Ok(false);
        };
        record.sound = sound.map(str::to_owned);
        self.save()?;
        Ok(true)
    }

    /// Has the sounds that arrive for an account written down by themselves, or not any
    /// more. `false` when there is no such account.
    pub fn set_transcribe(&mut self, id: AccountId, on: bool) -> Result<bool, CoreError> {
        let Some(record) = self.accounts.iter_mut().find(|record| record.id == id) else {
            return Ok(false);
        };
        record.transcribe = on;
        self.save()?;
        Ok(true)
    }

    /// Has the messages that arrive for an account told of (a banner, a sound), or not any
    /// more. `false` when there is no such account.
    pub fn set_quiet(&mut self, id: AccountId, quiet: bool) -> Result<bool, CoreError> {
        let Some(record) = self.accounts.iter_mut().find(|record| record.id == id) else {
            return Ok(false);
        };
        record.quiet = quiet;
        self.save()?;
        Ok(true)
    }

    /// Writes a temporary file, flushes it, and renames it over the real one,
    /// so a crash leaves either the old list or the new one, never half.
    fn save(&self) -> Result<(), CoreError> {
        // An older program ignores what it does not know of a record, and would open an
        // account of another channel as a WhatsApp number. The newer format makes it
        // refuse the list instead.
        let only_whatsapp = self.accounts.iter().all(|record| record.channel.is_whatsapp());
        let version = if only_whatsapp { VERSION_WHATSAPP_ONLY } else { VERSION };
        let file = File { version, accounts: self.accounts.clone() };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|error| CoreError::Registry(error.to_string()))?;
        let io = |error| CoreError::io("save the account list", error);

        let mut temporary = self.path.clone().into_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        {
            let mut out = open_private(&temporary).map_err(io)?;
            out.write_all(&bytes).map_err(io)?;
            out.sync_all().map_err(io)?;
        }
        fs::rename(&temporary, &self.path).map_err(io)?;
        Ok(())
    }
}

#[cfg(unix)]
fn open_private(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new().write(true).create(true).truncate(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(n: u128, label: &str) -> AccountRecord {
        AccountRecord {
            id: AccountId::from_u128(n),
            label: label.into(),
            color: Rgb(1, 2, 3),
            channel: Channel::WhatsApp,
            sound: None,
            transcribe: false,
            quiet: false,
        }
    }

    #[test]
    fn a_list_from_before_there_were_channels_reads_as_whatsapp_and_is_written_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let mut registry = Registry::load(&path).unwrap();
        registry.add(record(1, "Empresa")).unwrap();
        let old = fs::read(&path).unwrap();
        let text = String::from_utf8(old.clone()).unwrap();
        assert!(text.contains(r#""version": 1"#) && !text.contains("channel"));

        let mut reloaded = Registry::load(&path).unwrap();
        assert_eq!(reloaded.accounts()[0].channel, Channel::WhatsApp);
        assert!(reloaded.update(AccountId::from_u128(1), "Empresa", Rgb(1, 2, 3)).unwrap());
        assert_eq!(fs::read(&path).unwrap(), old);
    }

    #[test]
    fn a_list_with_another_channel_is_in_a_format_older_programs_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let mut registry = Registry::load(&path).unwrap();
        registry.add(record(1, "Empresa")).unwrap();
        registry.add(AccountRecord { channel: Channel::Telegram, ..record(2, "Pessoal") }).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#""version": 2"#) && text.contains(r#""channel": "telegram""#));
        let reloaded = Registry::load(&path).unwrap();
        assert_eq!(reloaded.accounts()[1].channel, Channel::Telegram);
        registry.add(AccountRecord { channel: Channel::Telegram, ..record(3, "Pessoal") }).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains(r#""channel": "telegram""#));
        assert_eq!(Registry::load(&path).unwrap().accounts()[2].channel, Channel::Telegram);
        assert!(registry.remove(AccountId::from_u128(3)).unwrap());

        // Without it the list is again one any version reads.
        assert!(registry.remove(AccountId::from_u128(2)).unwrap());
        assert!(fs::read_to_string(&path).unwrap().contains(r#""version": 1"#));
    }

    #[test]
    fn a_missing_file_is_an_empty_registry() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::load(&dir.path().join("accounts.json")).unwrap();
        assert!(registry.accounts().is_empty());
    }

    #[test]
    fn changes_survive_a_reload_and_keep_their_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let mut registry = Registry::load(&path).unwrap();
        registry.add(record(1, "Empresa")).unwrap();
        registry.add(record(2, "Cliente")).unwrap();
        registry.add(record(3, "Pessoal")).unwrap();
        assert!(registry.update(AccountId::from_u128(2), "Cliente X", Rgb(9, 9, 9)).unwrap());
        assert!(registry.remove(AccountId::from_u128(1)).unwrap());
        assert!(!registry.remove(AccountId::from_u128(1)).unwrap());

        let reloaded = Registry::load(&path).unwrap();
        let labels: Vec<_> = reloaded.accounts().iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Cliente X", "Pessoal"]);
        assert_eq!(reloaded.accounts()[0].color, Rgb(9, 9, 9));
        assert!(!dir.path().join("accounts.json.tmp").exists());
    }

    #[test]
    fn the_sound_is_kept_and_an_older_list_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        // With no sound chosen the list is written as it was before there was a choice,
        // and such a list reads back with none.
        let id = AccountId::from_u128(7);
        let mut registry = Registry::load(&path).unwrap();
        registry.add(record(7, "Empresa")).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("sound"));
        assert_eq!(Registry::load(&path).unwrap().accounts()[0].sound, None);
        assert!(registry.set_sound(id, Some("sino")).unwrap());
        assert_eq!(Registry::load(&path).unwrap().accounts()[0].sound.as_deref(), Some("sino"));
        assert!(registry.set_sound(id, None).unwrap());
        assert!(!fs::read_to_string(&path).unwrap().contains("sound"), "the usual sound is not written");
        assert!(!registry.set_sound(AccountId::from_u128(8), Some("sino")).unwrap());
    }

    #[test]
    fn writing_sounds_down_is_kept_and_an_older_list_has_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let id = AccountId::from_u128(7);
        let mut registry = Registry::load(&path).unwrap();
        registry.add(record(7, "Empresa")).unwrap();
        // Off, the list is written as it was before there was a choice, and reads back off.
        assert!(!fs::read_to_string(&path).unwrap().contains("transcribe"));
        assert!(!Registry::load(&path).unwrap().accounts()[0].transcribe);
        assert!(registry.set_transcribe(id, true).unwrap());
        assert!(Registry::load(&path).unwrap().accounts()[0].transcribe);
        // The other choices of the account are not touched by it.
        assert!(registry.set_sound(id, Some("sino")).unwrap());
        assert!(registry.update(id, "Vendas", Rgb(4, 5, 6)).unwrap());
        assert!(Registry::load(&path).unwrap().accounts()[0].transcribe);
        assert!(registry.set_transcribe(id, false).unwrap());
        assert!(!fs::read_to_string(&path).unwrap().contains("transcribe"));
        assert!(!registry.set_transcribe(AccountId::from_u128(8), true).unwrap());
    }

    #[test]
    fn a_number_left_quiet_is_kept_so_and_an_older_list_tells_of_its_messages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let id = AccountId::from_u128(7);
        let mut registry = Registry::load(&path).unwrap();
        registry.add(record(7, "Empresa")).unwrap();
        registry.add(record(9, "Pessoal")).unwrap();
        // Told of, the list is written as it was before there was a choice.
        assert!(!fs::read_to_string(&path).unwrap().contains("quiet"));
        assert!(registry.set_quiet(id, true).unwrap());
        let kept = Registry::load(&path).unwrap();
        assert_eq!(kept.accounts().iter().map(|record| record.quiet).collect::<Vec<_>>(), [true, false]);
        // The other choices of the account are not touched by it, nor it by them.
        assert!(registry.set_transcribe(id, true).unwrap());
        assert!(registry.update(id, "Vendas", Rgb(4, 5, 6)).unwrap());
        let kept = Registry::load(&path).unwrap();
        assert!(kept.accounts()[0].quiet && kept.accounts()[0].transcribe);
        assert!(registry.set_quiet(id, false).unwrap());
        assert!(!fs::read_to_string(&path).unwrap().contains("quiet"));
        assert!(!registry.set_quiet(AccountId::from_u128(8), true).unwrap());
    }

    #[test]
    fn a_damaged_file_is_reported_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        fs::write(&path, b"{ not json").unwrap();
        assert!(matches!(Registry::load(&path), Err(CoreError::Registry(_))));
        assert_eq!(fs::read(&path).unwrap(), b"{ not json");
    }

    #[test]
    fn a_file_from_the_future_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        fs::write(&path, br#"{"version": 99, "accounts": []}"#).unwrap();
        assert!(matches!(Registry::load(&path), Err(CoreError::Registry(_))));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        Registry::load(&path).unwrap().add(record(1, "x")).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }
}
