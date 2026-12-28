//! The workspace: every account the user has, side by side.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tracing::{error, info, warn};
use zapspace_model::{
    AccountDirs, AccountId, AccountProfile, BlockReason, Channel, LinkState, Rgb, Secret, SecretKey, Unread,
};
use zapspace_store::{Archive, StickerVault};
use zapspace_wa::Backend;

use crate::account::{AccountHandle, Actor, Cmd, Shared, Timing};
use crate::backoff::Backoff;
use crate::error::CoreError;
use crate::event::{Event, Focus, Problem};
use crate::keys::{self, KeyProvider, Purpose, derive};
use crate::registry::{AccountRecord, Registry};

#[derive(Clone, Debug)]
pub struct WorkspaceConfig {
    /// Where everything lives: `accounts.json` and one folder per account.
    pub root: PathBuf,
    pub timing: Timing,
    /// How many events a slow UI may fall behind before it has to resync.
    pub events_capacity: usize,
}

impl WorkspaceConfig {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), timing: Timing::default(), events_capacity: 1024 }
    }
}

/// An account whose files could not be opened. The others carry on; the user
/// can still remove this one.
#[derive(Clone, Debug)]
pub struct Failed {
    pub record: AccountRecord,
    pub reason: String,
}

/// What connects the accounts of each channel.
#[derive(Clone)]
pub struct Backends {
    whatsapp: Arc<dyn Backend>,
    telegram: Option<Arc<dyn Backend>>,
}

impl Backends {
    /// Only WhatsApp: an account of another channel is listed as one that could not be
    /// opened, and its files are left alone.
    pub fn new(whatsapp: Arc<dyn Backend>) -> Self {
        Self { whatsapp, telegram: None }
    }

    pub fn with_telegram(mut self, telegram: Arc<dyn Backend>) -> Self {
        self.telegram = Some(telegram);
        self
    }

    fn of(&self, channel: Channel) -> Option<Arc<dyn Backend>> {
        match channel {
            Channel::WhatsApp => Some(self.whatsapp.clone()),
            Channel::Telegram => self.telegram.clone(),
        }
    }
}

/// One backend for every channel: what a mock that plays them all is given as.
impl<B: Backend> From<Arc<B>> for Backends {
    fn from(backend: Arc<B>) -> Self {
        let backend: Arc<dyn Backend> = backend;
        Self { whatsapp: backend.clone(), telegram: Some(backend) }
    }
}

/// All the accounts. Cheap to clone; clones are the same workspace.
#[derive(Clone)]
pub struct Workspace {
    inner: Arc<Inner>,
}

struct Inner {
    config: WorkspaceConfig,
    backends: Backends,
    master: SecretKey,
    events: broadcast::Sender<Event>,
    focus: watch::Sender<Focus>,
    state: Mutex<State>,
    /// The sticker library, opened the first time someone asks for it.
    stickers: Mutex<Option<Arc<StickerVault>>>,
}

struct State {
    registry: Registry,
    accounts: Vec<Running>,
    failed: Vec<Failed>,
}

struct Running {
    handle: AccountHandle,
    /// Ends when the account's actor has. Also reports a crash of the actor.
    task: JoinHandle<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Workspace {
    /// Opens the workspace and connects every account. It must run inside a
    /// Tokio runtime, which it uses for all the accounts together.
    pub async fn open(
        config: WorkspaceConfig,
        backends: impl Into<Backends>,
        keys: &dyn KeyProvider,
    ) -> Result<Self, CoreError> {
        for dir in [config.root.clone(), config.root.join("accounts")] {
            AccountDirs::new(dir).ensure().map_err(|error| CoreError::io("create the data folder", error))?;
        }
        let master = keys.master_key()?;
        let registry = Registry::load(&config.root.join("accounts.json"))?;
        let records = registry.accounts().to_vec();
        let (events, _) = broadcast::channel(config.events_capacity.max(16));
        let (focus, _) = watch::channel(Focus::default());
        let inner = Arc::new(Inner {
            config,
            backends: backends.into(),
            master,
            events,
            focus,
            state: Mutex::new(State { registry, accounts: Vec::new(), failed: Vec::new() }),
            stickers: Mutex::new(None),
        });

        for record in records {
            match inner.build(&record, None, None) {
                Ok((handle, actor)) => {
                    let running = inner.start(handle, actor);
                    lock(&inner.state).accounts.push(running);
                }
                Err(error) => {
                    warn!(account = ?record.id, %error, "account could not be opened");
                    lock(&inner.state).failed.push(Failed { record, reason: error.to_string() });
                }
            }
        }
        info!(accounts = lock(&inner.state).accounts.len(), "workspace open");
        Ok(Self { inner })
    }

    /// The folder everything of the workspace is kept in.
    pub fn root(&self) -> &Path {
        &self.inner.config.root
    }

    /// The sticker library: one for the whole workspace, whatever the account a
    /// sticker is sent from. Encrypted like the archives, under a key of its own.
    /// It is opened on first use; the calls on it touch the disk, so make them
    /// off the interface's thread.
    pub fn stickers(&self) -> Result<Arc<StickerVault>, CoreError> {
        let mut slot = lock(&self.inner.stickers);
        if let Some(vault) = slot.as_ref() {
            return Ok(vault.clone());
        }
        let key = keys::derive_stickers(&self.inner.master);
        let vault = Arc::new(StickerVault::open(&self.inner.config.root.join("stickers.db"), &key)?);
        *slot = Some(vault.clone());
        Ok(vault)
    }

    /// Everything the engine tells the UI. Each call is an independent
    /// subscription. See [`Event`] for what to do when a receiver lags.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// The accounts, in tab order.
    pub fn accounts(&self) -> Vec<AccountHandle> {
        lock(&self.inner.state).accounts.iter().map(|running| running.handle.clone()).collect()
    }

    pub fn account(&self, id: AccountId) -> Option<AccountHandle> {
        lock(&self.inner.state)
            .accounts
            .iter()
            .find(|running| running.handle.id() == id)
            .map(|running| running.handle.clone())
    }

    /// Accounts that exist on disk but could not be opened.
    pub fn failed(&self) -> Vec<Failed> {
        lock(&self.inner.state).failed.clone()
    }

    /// Adds an account and starts connecting it. Watch [`Event::LinkChanged`]
    /// for the QR code (or the pairing code, with `pair_phone`).
    pub async fn add_account(
        &self,
        label: &str,
        color: Rgb,
        pair_phone: Option<String>,
    ) -> Result<AccountHandle, CoreError> {
        self.add(Channel::WhatsApp, label, color, pair_phone, None)
    }

    /// Adds a Telegram account and starts entering it. `credential` is what says which
    /// application is asking (`id:hash`, as the user got them from Telegram): it is
    /// handed to the backend, which keeps it encrypted in the account's folder.
    /// Without one the backend uses what another Telegram account of this run was
    /// given, or asks for it. Watch [`Event::LinkChanged`] for what to type next, or
    /// for the code to scan; answer with [`AccountHandle::login`].
    pub async fn add_telegram_account(
        &self,
        label: &str,
        color: Rgb,
        credential: Option<Secret>,
    ) -> Result<AccountHandle, CoreError> {
        self.add(Channel::Telegram, label, color, None, credential)
    }

    fn add(
        &self,
        channel: Channel,
        label: &str,
        color: Rgb,
        pair_phone: Option<String>,
        credential: Option<Secret>,
    ) -> Result<AccountHandle, CoreError> {
        if self.inner.backends.of(channel).is_none() {
            return Err(CoreError::NoSuchChannel);
        }
        let record = AccountRecord {
            id: AccountId::new(),
            label: label.trim().to_owned(),
            color,
            channel,
            sound: None,
            transcribe: false,
            quiet: false,
        };
        lock(&self.inner.state).registry.add(record.clone())?;

        let (handle, actor) = match self.inner.build(&record, pair_phone, credential) {
            Ok(built) => built,
            Err(error) => {
                let _ = lock(&self.inner.state).registry.remove(record.id);
                let _ = fs::remove_dir_all(self.inner.account_dir(record.id));
                return Err(error);
            }
        };
        // Announced before the actor runs, so the UI knows the account by the
        // time its first state change arrives.
        self.inner.emit(Event::AccountAdded(handle.profile()));
        let running = self.inner.start(handle.clone(), actor);
        lock(&self.inner.state).accounts.push(running);
        Ok(handle)
    }

    /// Disconnects and forgets an account and deletes its files. With `unlink`
    /// the device is also removed from the phone's linked devices, which needs
    /// the account to be online.
    pub async fn remove_account(&self, id: AccountId, unlink: bool) -> Result<(), CoreError> {
        let (running, was_failed) = {
            let mut state = lock(&self.inner.state);
            let running = state
                .accounts
                .iter()
                .position(|running| running.handle.id() == id)
                .map(|index| state.accounts.remove(index));
            let failed_before = state.failed.len();
            state.failed.retain(|failed| failed.record.id != id);
            (running, state.failed.len() != failed_before)
        };
        if running.is_none() && !was_failed {
            return Err(CoreError::NoSuchAccount);
        }

        if let Some(running) = running {
            let patience = self.inner.config.timing.stop_grace * 3;
            let (done, finished) = oneshot::channel();
            if running.handle.commands.send(Cmd::Remove { unlink, done }).is_ok() {
                let _ = timeout(patience, finished).await;
            }
            if timeout(patience, running.task).await.is_err() {
                warn!(account = ?id, "account task did not finish in time");
            }
            // Every copy of the handle (the window keeps some) shares the archive, and
            // Windows refuses to delete a folder with an open file in it.
            running.handle.archive().release();
        }

        lock(&self.inner.state).registry.remove(id)?;
        let dir = self.inner.account_dir(id);
        let deleted = tokio::task::spawn_blocking(move || match fs::remove_dir_all(dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        })
        .await;
        self.inner.emit(Event::AccountRemoved(id));
        match deleted {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(CoreError::io("delete the account's files", error)),
            Err(_) => Ok(()),
        }
    }

    /// Changes the label and colour the user gave an account.
    pub fn set_appearance(&self, id: AccountId, label: &str, color: Rgb) -> Result<(), CoreError> {
        let handle = self.account(id).ok_or(CoreError::NoSuchAccount)?;
        let label = label.trim();
        lock(&self.inner.state).registry.update(id, label, color)?;
        let profile = handle.shared.change_profile(|profile| {
            profile.label = label.to_owned();
            profile.color = color;
        });
        self.inner.emit(Event::ProfileChanged(profile));
        Ok(())
    }

    /// Changes the sound a message to an account makes, by the window's word for it
    /// (`None` for the usual one). It is kept with the label and the colour.
    pub fn set_sound(&self, id: AccountId, sound: Option<&str>) -> Result<(), CoreError> {
        let handle = self.account(id).ok_or(CoreError::NoSuchAccount)?;
        lock(&self.inner.state).registry.set_sound(id, sound)?;
        let profile = handle.shared.change_profile(|profile| profile.sound = sound.map(str::to_owned));
        self.inner.emit(Event::ProfileChanged(profile));
        Ok(())
    }

    /// Has what is said in the voice notes and audios that arrive for an account written
    /// down by itself, or not any more. It is kept with the label and the colour; the
    /// writing down is the window's (see [`Event::SoundArrived`]).
    pub fn set_transcribe(&self, id: AccountId, on: bool) -> Result<(), CoreError> {
        let handle = self.account(id).ok_or(CoreError::NoSuchAccount)?;
        lock(&self.inner.state).registry.set_transcribe(id, on)?;
        let profile = handle.shared.change_profile(|profile| profile.transcribe = on);
        self.inner.emit(Event::ProfileChanged(profile));
        Ok(())
    }

    /// Has the messages that arrive for an account told of, or not any more. It is kept
    /// with the label and the colour. The messages become an [`Event::Notify`] either way:
    /// whether a banner and a sound are made of it is the window's to see to.
    pub fn set_quiet(&self, id: AccountId, quiet: bool) -> Result<(), CoreError> {
        let handle = self.account(id).ok_or(CoreError::NoSuchAccount)?;
        lock(&self.inner.state).registry.set_quiet(id, quiet)?;
        let profile = handle.shared.change_profile(|profile| profile.quiet = quiet);
        self.inner.emit(Event::ProfileChanged(profile));
        Ok(())
    }

    /// Tells the engine what the user is looking at. This is what makes one
    /// account "online", what marks messages read as they arrive, and what
    /// silences alerts for the chat that is open.
    pub fn set_focus(&self, focus: Focus) {
        self.inner.focus.send_replace(focus);
    }

    pub fn focus(&self) -> Focus {
        self.inner.focus.borrow().clone()
    }

    /// Unread totals over all accounts, for the Dock badge.
    pub fn unread_total(&self) -> Unread {
        let mut total = Unread::default();
        for handle in self.accounts() {
            let unread = handle.unread();
            total.chats = total.chats.saturating_add(unread.chats);
            total.messages = total.messages.saturating_add(unread.messages);
        }
        total
    }

    /// Disconnects every account cleanly and flushes the archives. The data
    /// stays; call it when quitting.
    pub async fn shutdown(&self) {
        let running: Vec<Running> = std::mem::take(&mut lock(&self.inner.state).accounts);
        let patience = self.inner.config.timing.stop_grace * 3;

        let mut finished = Vec::new();
        for account in &running {
            let (done, wait) = oneshot::channel();
            if account.handle.commands.send(Cmd::Shutdown { done }).is_ok() {
                finished.push(wait);
            }
        }
        for wait in finished {
            let _ = timeout(patience, wait).await;
        }
        for account in running {
            let _ = timeout(patience, account.task).await;
            let archive = account.handle.archive().clone();
            let _ = tokio::task::spawn_blocking(move || archive.checkpoint()).await;
        }
    }
}

impl Inner {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn account_dir(&self, id: AccountId) -> PathBuf {
        self.config.root.join("accounts").join(id.to_string())
    }

    /// Opens an account's files and prepares its actor, without starting it.
    fn build(
        &self,
        record: &AccountRecord,
        pair_phone: Option<String>,
        credential: Option<Secret>,
    ) -> Result<(AccountHandle, Actor), CoreError> {
        let id = record.id;
        // Before anything is created on disk: an account this build cannot run is left as it is.
        let backend = self.backends.of(record.channel).ok_or(CoreError::NoSuchChannel)?;
        let dirs = AccountDirs::new(self.account_dir(id));
        dirs.ensure().map_err(|error| CoreError::io("create the account folder", error))?;
        let archive = Arc::new(Archive::open(&dirs.archive_db(), &derive(&self.master, id, Purpose::Archive))?);
        // The messages kept before "sent on" was: told once, from the records kept with them.
        // Only WhatsApp's records are read: another channel keeps something else there.
        if record.channel.is_whatsapp()
            && let Some(reads) = zapspace_wa::forwarded_reader()
            && let Err(error) = archive.fill_forwarded(reads)
        {
            tracing::warn!(%error, "could not tell which of the old messages were sent on");
        }
        // Messages kept as ones this app could not show (a company's order update, say):
        // read again, since this build may show them.
        if record.channel.is_whatsapp()
            && let Some(reads) = zapspace_wa::words_reader()
            && let Err(error) = archive.fill_unsupported(reads)
        {
            tracing::warn!(%error, "could not read again the messages that were not shown");
        }
        // And some of them were never a message: they stood in the chat as one all the same.
        if record.channel.is_whatsapp()
            && let Some(is_nothing) = zapspace_wa::nothing_reader()
            && let Err(error) = archive.drop_unsupported(is_nothing)
        {
            tracing::warn!(%error, "could not take out what was kept as a message and is not one");
        }
        // A photo sent in high definition comes as two messages, and both stood in the chat:
        // the ones kept so become one.
        if record.channel.is_whatsapp()
            && let Some(first_of) = zapspace_wa::sharper_reader()
            && let Err(error) = archive.join_sharper_copies(first_of)
        {
            tracing::warn!(%error, "could not join the sharp copies of photos to their messages");
        }
        let profile = load_profile(record, &archive);
        let shared = Arc::new(Shared::new(dirs, archive, self.events.clone(), profile));
        let (commands, receiver) = mpsc::unbounded_channel();
        let timing = self.config.timing;
        let actor = Actor {
            shared: shared.clone(),
            backend,
            focus: self.focus.subscribe(),
            commands: receiver,
            device_key: derive(&self.master, id, Purpose::Device),
            pair_phone,
            credential,
            timing,
            backoff: Backoff::new(timing.backoff),
            fetching: Arc::default(),
            avatars: Arc::default(),
            met_people: false,
            groups_looked_at: Default::default(),
            homes: None,
            calls: std::collections::HashMap::new(),
        };
        Ok((AccountHandle { shared, commands }, actor))
    }

    /// Runs the actor, with a watcher that turns a crash of the actor itself
    /// into a visible problem instead of a silently dead tab.
    fn start(&self, handle: AccountHandle, actor: Actor) -> Running {
        let join = tokio::spawn(actor.run());
        let shared = handle.shared.clone();
        let task = tokio::spawn(async move {
            if let Err(failure) = join.await
                && failure.is_panic()
            {
                error!(account = ?shared.id, "account task panicked");
                shared.set_state(LinkState::Blocked(BlockReason::Other("internal error".into())));
                shared.emit(Event::Problem { account: shared.id, problem: Problem::Internal });
            }
        });
        Running { handle, task }
    }
}

/// What the user chose, plus what the account's own archive remembers.
fn load_profile(record: &AccountRecord, archive: &Archive) -> AccountProfile {
    let meta = |key: &str| archive.meta(key).ok().flatten();
    AccountProfile {
        id: record.id,
        channel: record.channel,
        label: record.label.clone(),
        color: record.color,
        phone: meta("profile.phone"),
        push_name: meta("profile.push_name"),
        business: meta("profile.business").as_deref() == Some("1"),
        sound: record.sound.clone(),
        transcribe: record.transcribe,
        quiet: record.quiet,
        address: meta("profile.address").map(zapspace_model::Jid::from),
    }
}
