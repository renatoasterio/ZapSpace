//! The line to Telegram: requests, the stream of updates, files.
//!
//! Everything above this module talks to the service through [`Wire`], so that it
//! can be tried without a network. [`Live`] is the real one, over the protocol
//! library.

use std::future::Future;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grammers_client::client::PasswordToken;
use grammers_client::media::Downloadable;
use grammers_client::sender::{ConnectionParams, NoRetries, SenderPoolHandle, UpdatesConfiguration, UpdatesReceiver};
use grammers_client::session::Session as _;
use grammers_client::session::storages::ErasedSession;
use grammers_client::session::updates::UpdatesLike;
use grammers_client::{Client, InvocationError, SenderPool, SignInError, tl};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::store::Store;

/// What the server pushed in one go, with everybody it mentions.
pub struct Batch {
    pub updates: Vec<tl::enums::Update>,
    pub users: Vec<tl::enums::User>,
    pub chats: Vec<tl::enums::Chat>,
    /// Hears that everything the batch brought is stored. Only then is the place in
    /// the stream of updates written down: a batch that was not stored comes again.
    pub stored: oneshot::Sender<()>,
}

/// The stream of updates, one batch at a time. An error ends it.
pub type Batches = mpsc::Receiver<Result<Batch, InvocationError>>;

/// What became of a code shown to be scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    /// The server says it was used.
    Seen,
    /// Its time is up.
    Expired,
    /// The connection is gone.
    Closed,
}

/// A file on Telegram's servers, as a request for it says.
#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub location: tl::enums::InputFileLocation,
    /// The datacenter that holds it.
    pub dc: i32,
    pub size: Option<usize>,
}

impl Downloadable for Remote {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(self.location.clone())
    }

    fn size(&self) -> Option<usize> {
        self.size
    }

    fn dc_id(&self) -> Option<i32> {
        Some(self.dc)
    }
}

pub trait Wire: Send + Sync + 'static {
    fn invoke<R>(&self, request: &R) -> impl Future<Output = Result<R::Return, InvocationError>> + Send
    where
        R: tl::RemoteCall + Send + Sync + 'static,
        R::Return: Send + 'static;

    /// Makes another datacenter the account's own: the next request goes there.
    fn move_home(&self, dc: i32) -> impl Future<Output = Result<(), InvocationError>> + Send;

    /// Waits for the server to say that a login code was scanned, for no longer than `wait`.
    fn scanned(&self, wait: Duration) -> impl Future<Output = Scan> + Send;

    /// Proves the second-step password of the account. `Ok(false)` when it is not that one.
    fn check_password(
        &self,
        info: tl::types::account::Password,
        password: Zeroizing<Vec<u8>>,
    ) -> impl Future<Output = Result<bool, InvocationError>> + Send;

    /// Starts following what happens to the account, from where the last run left it.
    fn follow(&self) -> impl Future<Output = Result<Batches, InvocationError>> + Send;

    /// Brings a file into `into`.
    fn download(&self, file: &Remote, into: &Path) -> impl Future<Output = Result<(), InvocationError>> + Send;

    /// Brings a small file into memory.
    fn fetch(&self, file: &Remote) -> impl Future<Output = Result<Vec<u8>, InvocationError>> + Send;

    /// Lets go of the connection.
    fn close(&self) -> impl Future<Output = ()> + Send;
}

/// Whether an error is of the connection and not of what was asked: the same request
/// may go through on another connection.
pub fn is_connection(error: &InvocationError) -> bool {
    !matches!(error, InvocationError::Rpc(_))
}

/// Whether the server no longer takes this session for the account.
pub fn is_signed_out(error: &InvocationError) -> bool {
    matches!(error, InvocationError::Rpc(rpc) if rpc.code == 401)
}

/// The seconds the server wants waited before the same thing is asked again.
pub fn flood_wait(error: &InvocationError) -> Option<u32> {
    match error {
        InvocationError::Rpc(rpc) if rpc.code == 420 => Some(rpc.value.unwrap_or(0)),
        _ => None,
    }
}

/// The error as the server gave it. The library writes a small file through a path
/// that only carries errors of the disk, and puts the server's answer inside one: left
/// like that, a proof that ran out reads as a line that broke.
fn unwrapped(error: InvocationError) -> InvocationError {
    match error {
        InvocationError::Io(io) if io.get_ref().is_some_and(|inner| inner.is::<InvocationError>()) => {
            match io.into_inner().map(|inner| inner.downcast::<InvocationError>()) {
                Some(Ok(inner)) => unwrapped(*inner),
                _ => InvocationError::Dropped("an error lost what it carried"),
            }
        }
        other => other,
    }
}

fn session_error(error: impl std::error::Error + Send + Sync + 'static) -> InvocationError {
    InvocationError::Session(Box::new(error))
}

/// The real line.
pub struct Live {
    client: Client,
    pool: SenderPoolHandle,
    session: Arc<ErasedSession>,
    store: Arc<Store>,
    /// What the server pushes, until [`Wire::follow`] takes it.
    pushed: tokio::sync::Mutex<Option<mpsc::Receiver<UpdatesLike>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Live {
    /// Sets the line up. Nothing is dialled before the first request. Must be called
    /// from inside a Tokio runtime.
    pub fn open(store: Arc<Store>, api_id: i32) -> Self {
        let params = ConnectionParams {
            device_model: "ZapSpace".to_owned(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            // The default (100) drops updates once the reader falls behind.
            updates_channel_capacity: NonZeroUsize::new(4096).expect("not zero"),
            // A wait the server asks for is told to whoever asked, never slept through.
            retry_policy: Box::new(NoRetries),
            ..Default::default()
        };
        let SenderPool { runner, handle, updates } = SenderPool::with_configuration(Arc::clone(&store), api_id, params);
        let pool = handle.thin.clone();
        let session = Arc::clone(&handle.session);
        let client = Client::new(handle);
        let runner = tokio::spawn(runner.run());
        Self {
            client,
            pool,
            session,
            store,
            pushed: tokio::sync::Mutex::new(Some(updates)),
            tasks: Mutex::new(vec![runner]),
        }
    }

    fn keep(&self, task: JoinHandle<()>) {
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.push(task);
        }
    }
}

fn mentions_login_token(update: &UpdatesLike) -> bool {
    let is_token = |update: &tl::enums::Update| matches!(update, tl::enums::Update::LoginToken);
    match update {
        UpdatesLike::Updates(tl::enums::Updates::UpdateShort(short)) => is_token(&short.update),
        UpdatesLike::Updates(tl::enums::Updates::Updates(all)) => all.updates.iter().any(is_token),
        UpdatesLike::Updates(tl::enums::Updates::Combined(all)) => all.updates.iter().any(is_token),
        _ => false,
    }
}

impl Wire for Live {
    async fn invoke<R>(&self, request: &R) -> Result<R::Return, InvocationError>
    where
        R: tl::RemoteCall + Send + Sync + 'static,
        R::Return: Send + 'static,
    {
        self.client.invoke(request).await
    }

    async fn move_home(&self, dc: i32) -> Result<(), InvocationError> {
        let old = self.store.home_dc_id().map_err(session_error)?;
        self.pool.disconnect_from_dc(old);
        self.store.set_home_dc_id(dc).await.map_err(session_error)
    }

    async fn scanned(&self, wait: Duration) -> Scan {
        let mut pushed = self.pushed.lock().await;
        let Some(updates) = pushed.as_mut() else { return Scan::Closed };
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            match tokio::time::timeout_at(deadline, updates.recv()).await {
                Err(_) => return Scan::Expired,
                Ok(None) => return Scan::Closed,
                Ok(Some(update)) if mentions_login_token(&update) => return Scan::Seen,
                // Nothing else is of an account that is not in yet.
                Ok(Some(_)) => {}
            }
        }
    }

    async fn check_password(
        &self,
        info: tl::types::account::Password,
        password: Zeroizing<Vec<u8>>,
    ) -> Result<bool, InvocationError> {
        // The library takes these for granted.
        if info.current_algo.is_none() || info.srp_b.is_none() || info.srp_id.is_none() {
            return Err(InvocationError::Dropped("the account has no password to check"));
        }
        match self.client.check_password(PasswordToken::new(info), password.as_slice()).await {
            Ok(_) => Ok(true),
            Err(SignInError::InvalidPassword(_)) => Ok(false),
            Err(SignInError::Other(error)) => Err(error),
            Err(_) => Err(InvocationError::Dropped("the password check ended where it should not")),
        }
    }

    async fn follow(&self) -> Result<Batches, InvocationError> {
        let updates =
            self.pushed.lock().await.take().ok_or(InvocationError::Dropped("the updates are already followed"))?;
        let configuration = UpdatesConfiguration { catch_up: true };
        let mut receiver =
            UpdatesReceiver::create(self.pool.clone(), Arc::clone(&self.session), updates, configuration)
                .await
                .map_err(InvocationError::Session)?;
        let (batches, stream) = mpsc::channel(1);
        // In a task of its own: the library's reader is not to be dropped half way
        // through a step, which waiting on it beside other things would do.
        self.keep(tokio::spawn(async move {
            loop {
                let (updates, users, chats) = match receiver.next().await {
                    Ok(batch) => batch,
                    Err(error) => {
                        let _ = batches.send(Err(error)).await;
                        return;
                    }
                };
                let (stored, heard) = oneshot::channel();
                let updates = updates.into_iter().map(|(update, _)| update).collect();
                if batches.send(Ok(Batch { updates, users, chats, stored })).await.is_err() || heard.await.is_err() {
                    return;
                }
                if let Err(error) = receiver.sync_update_state().await {
                    let _ = batches.send(Err(InvocationError::Session(error))).await;
                    return;
                }
            }
        }));
        Ok(stream)
    }

    async fn download(&self, file: &Remote, into: &Path) -> Result<(), InvocationError> {
        self.client.download_media(file, into).await.map_err(unwrapped)
    }

    async fn fetch(&self, file: &Remote) -> Result<Vec<u8>, InvocationError> {
        let mut bytes = Vec::new();
        let mut download = self.client.iter_download(file);
        while let Some(chunk) = download.next().await? {
            bytes.extend(chunk);
        }
        Ok(bytes)
    }

    async fn close(&self) {
        self.client.disconnect();
        let tasks = self.tasks.lock().map(|mut tasks| std::mem::take(&mut *tasks)).unwrap_or_default();
        for task in tasks {
            task.abort();
        }
    }
}

#[cfg(test)]
pub mod testing {
    //! A line that answers what a test tells it to.

    use std::any::{Any, TypeId, type_name};
    use std::collections::HashMap;
    use std::sync::Mutex;

    use grammers_client::sender::RpcError;

    use super::*;

    type Handler = Box<dyn FnMut(&dyn Any) -> Result<Box<dyn Any + Send>, InvocationError> + Send>;

    /// An error of the server, by its name: `rpc(420, "FLOOD_WAIT_30")`.
    pub fn rpc(code: i32, message: &str) -> InvocationError {
        InvocationError::Rpc(RpcError::from(tl::types::RpcError {
            error_code: code,
            error_message: message.to_owned(),
        }))
    }

    #[derive(Default)]
    pub struct Fake {
        handlers: Mutex<HashMap<TypeId, Handler>>,
        /// The requests made, by the name of their type, in order.
        asked: Mutex<Vec<&'static str>>,
        /// The datacenters the account was moved to.
        pub homes: Mutex<Vec<i32>>,
        scans: Mutex<Option<mpsc::UnboundedReceiver<Scan>>>,
        scan: Mutex<Option<mpsc::UnboundedSender<Scan>>>,
        /// The password the account has, when it has one.
        pub password: Mutex<Option<String>>,
        batches: Mutex<Option<Batches>>,
        feed: Mutex<Option<mpsc::Sender<Result<Batch, InvocationError>>>>,
        /// What a download brings, whatever is asked for.
        pub file: Mutex<Vec<u8>>,
        /// The errors the next downloads end in, by name, before one brings the file.
        pub file_errors: Mutex<Vec<&'static str>>,
        pub downloads: Mutex<Vec<Remote>>,
        pub closed: Mutex<bool>,
    }

    impl Fake {
        pub fn new() -> Arc<Self> {
            let (scan, scans) = mpsc::unbounded_channel();
            let (feed, batches) = mpsc::channel(16);
            Arc::new(Self {
                scans: Mutex::new(Some(scans)),
                scan: Mutex::new(Some(scan)),
                batches: Mutex::new(Some(batches)),
                feed: Mutex::new(Some(feed)),
                ..Self::default()
            })
        }

        /// Says how a kind of request is answered from now on.
        pub fn on<R, F>(&self, mut answer: F)
        where
            R: tl::RemoteCall + 'static,
            R::Return: Send + 'static,
            F: FnMut(&R) -> Result<R::Return, InvocationError> + Send + 'static,
        {
            let handler: Handler = Box::new(move |request| {
                let request = request.downcast_ref::<R>().expect("a handler is kept by the type it takes");
                answer(request).map(|answer| Box::new(answer) as Box<dyn Any + Send>)
            });
            self.handlers.lock().unwrap().insert(TypeId::of::<R>(), handler);
        }

        /// The requests made so far, by the last part of their type's name.
        pub fn asked(&self) -> Vec<&'static str> {
            self.asked.lock().unwrap().clone()
        }

        pub fn count(&self, name: &str) -> usize {
            self.asked().iter().filter(|asked| **asked == name).count()
        }

        /// The phone scanned the code on screen.
        pub fn scan(&self) {
            if let Some(scan) = self.scan.lock().unwrap().as_ref() {
                let _ = scan.send(Scan::Seen);
            }
        }

        /// The code on screen ran out of time.
        pub fn expire(&self) {
            if let Some(scan) = self.scan.lock().unwrap().as_ref() {
                let _ = scan.send(Scan::Expired);
            }
        }

        /// The server pushes a batch. The receiver hears when it was stored; it fails
        /// when it was not.
        pub async fn push(
            &self,
            updates: Vec<tl::enums::Update>,
            users: Vec<tl::enums::User>,
            chats: Vec<tl::enums::Chat>,
        ) -> oneshot::Receiver<()> {
            let (stored, heard) = oneshot::channel();
            let feed = self.feed.lock().unwrap().clone().expect("the stream is open");
            feed.send(Ok(Batch { updates, users, chats, stored })).await.expect("somebody follows the updates");
            heard
        }

        /// The stream of updates breaks.
        pub async fn break_stream(&self, error: InvocationError) {
            let feed = self.feed.lock().unwrap().take().expect("the stream is open");
            let _ = feed.send(Err(error)).await;
        }
    }

    impl Wire for Fake {
        async fn invoke<R>(&self, request: &R) -> Result<R::Return, InvocationError>
        where
            R: tl::RemoteCall + Send + Sync + 'static,
            R::Return: Send + 'static,
        {
            let name = type_name::<R>().rsplit("::").next().unwrap_or_default();
            self.asked.lock().unwrap().push(name);
            let answer = match self.handlers.lock().unwrap().get_mut(&TypeId::of::<R>()) {
                Some(handler) => handler(request as &dyn Any),
                None => return Err(rpc(400, "NOT_SCRIPTED")),
            };
            answer.map(|answer| *answer.downcast::<R::Return>().expect("a handler answers with its request's type"))
        }

        async fn move_home(&self, dc: i32) -> Result<(), InvocationError> {
            self.homes.lock().unwrap().push(dc);
            Ok(())
        }

        async fn scanned(&self, wait: Duration) -> Scan {
            let Some(mut scans) = self.scans.lock().unwrap().take() else { return Scan::Closed };
            let scan = tokio::time::timeout(wait, scans.recv()).await;
            *self.scans.lock().unwrap() = Some(scans);
            match scan {
                Ok(Some(scan)) => scan,
                Ok(None) => Scan::Closed,
                Err(_) => Scan::Expired,
            }
        }

        async fn check_password(
            &self,
            _info: tl::types::account::Password,
            password: Zeroizing<Vec<u8>>,
        ) -> Result<bool, InvocationError> {
            self.asked.lock().unwrap().push("CheckPassword");
            Ok(self.password.lock().unwrap().as_deref().map(str::as_bytes) == Some(password.as_slice()))
        }

        async fn follow(&self) -> Result<Batches, InvocationError> {
            self.batches.lock().unwrap().take().ok_or(InvocationError::Dropped("the updates are already followed"))
        }

        async fn download(&self, file: &Remote, into: &Path) -> Result<(), InvocationError> {
            let bytes = self.fetch(file).await?;
            std::fs::write(into, bytes).map_err(InvocationError::Io)
        }

        async fn fetch(&self, file: &Remote) -> Result<Vec<u8>, InvocationError> {
            self.downloads.lock().unwrap().push(file.clone());
            let mut errors = self.file_errors.lock().unwrap();
            if errors.is_empty() {
                return Ok(self.file.lock().unwrap().clone());
            }
            match errors.remove(0) {
                // The line broke with the file half way.
                "DROPPED" => Err(InvocationError::Dropped("the line broke")),
                name => Err(rpc(400, name)),
            }
        }

        async fn close(&self) {
            *self.closed.lock().unwrap() = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::rpc;
    use super::*;

    #[test]
    fn an_answer_of_the_server_is_read_through_an_error_of_the_disk() {
        let wrapped = InvocationError::Io(std::io::Error::other(rpc(400, "FILE_REFERENCE_EXPIRED")));
        assert!(!wrapped.is("FILE_REFERENCE_*"));
        let read = unwrapped(wrapped);
        assert!(read.is("FILE_REFERENCE_*") && !is_connection(&read));
        // What is of the disk or of the line stays what it is.
        let disk = unwrapped(InvocationError::Io(std::io::Error::other("no room")));
        assert!(matches!(disk, InvocationError::Io(_)));
        let line = unwrapped(InvocationError::Io(std::io::Error::other(InvocationError::Dropped("gone"))));
        assert!(matches!(line, InvocationError::Dropped(_)));
    }
}
