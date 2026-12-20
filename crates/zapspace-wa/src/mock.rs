//! An in-memory WhatsApp, for tests and for `zapspace demo`.
//!
//! [`MockBackend`] is the [`Backend`] the app talks to. For every account it
//! also keeps a [`MockServer`], which plays the phone, the network and
//! WhatsApp's servers: tests and the demo use it to scan a QR code, deliver
//! messages, cut the connection, crash the backend and read back what the app
//! sent.

use std::collections::HashMap;
use std::fmt;
use std::mem;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::sleep;
use zapspace_model::{
    AccountId, Change, ChatFlags, ChatMeta, CodeVia, ContactInfo, DeliveryStatus, FetchError, Folder, FolderRules, Jid,
    LinkPreview, LinkState, LoginAsk, LoginInput, LoginProblem, LoginStep, MediaInfo, MediaPart, Message,
    MessageChange, MessageId, MessageKind, Origin, PairingPrompt, Secret, Timestamp,
};

use crate::{
    AccountContext, Backend, BotCommand, ButtonAnswer, CallAudio, CallNotice, CallState, Command, Committed, Event,
    Profile, Session, Sponsored, StatusAudience,
};

/// The mock [`Backend`]. Cheap to clone; clones share the same servers.
#[derive(Clone, Default)]
pub struct MockBackend {
    servers: Arc<Mutex<HashMap<AccountId, Arc<MockServer>>>>,
    /// When set, every account of this backend is entered step by step, this way,
    /// and has its messages numbered by the server: the manners of Telegram.
    stepwise: Option<MockLogin>,
}

impl MockBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// A backend whose accounts behave as Telegram's do: entered step by step (see
    /// [`MockLogin`]), with the messages numbered by the server.
    pub fn stepwise(login: MockLogin) -> Self {
        Self { servers: Arc::default(), stepwise: Some(login) }
    }

    /// The fake server of one account, created on first use.
    pub fn server(&self, account: AccountId) -> Arc<MockServer> {
        lock(&self.servers)
            .entry(account)
            .or_insert_with(|| {
                let server = Arc::new(MockServer::default());
                if let Some(login) = &self.stepwise {
                    server.set_login(login.clone());
                    server.number_messages(1);
                }
                server
            })
            .clone()
    }
}

impl Backend for MockBackend {
    fn start(&self, context: AccountContext) -> Session {
        let server = self.server(context.id);
        server.lock().pair_phones.push(context.pair_phone.clone());
        if let Some(credential) = context.credential.clone() {
            let mut inner = server.lock();
            inner.credentials.push(credential.clone());
            inner.app_credential = Some(credential);
        } else if let Some(own) = self.stepwise.as_ref().and_then(|login| login.built_in.as_deref()) {
            let mut inner = server.lock();
            if inner.app_credential.is_none() {
                inner.app_credential = Some(Secret::new(own));
            }
        }
        let (commands, command_rx) = mpsc::channel(64);
        let (event_tx, events) = mpsc::channel(256);
        let task = tokio::spawn(run(server, command_rx, event_tx));
        Session { commands, events, task }
    }
}

/// An outgoing text the app asked the mock to send.
#[derive(Clone, PartialEq, Eq)]
pub struct SentText {
    pub chat: Jid,
    pub id: MessageId,
    pub text: String,
    /// The id of the message it answers.
    pub answers: Option<MessageId>,
    /// What it answers is a status.
    pub answers_status: bool,
    /// The chat the message it answers is in, when it is not the one it went to.
    pub answers_in: Option<Jid>,
    /// The page of its address that went with it.
    pub link: Option<LinkPreview>,
    /// It was to go without the page of its address.
    pub bare_link: bool,
}

impl fmt::Debug for SentText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SentText").field("id", &self.id).finish_non_exhaustive()
    }
}

/// An outgoing attachment the app asked the mock to send.
#[derive(Clone, PartialEq, Eq)]
pub struct SentMedia {
    pub chat: Jid,
    pub id: MessageId,
    pub kind: MessageKind,
    pub caption: Option<String>,
    pub info: MediaInfo,
    /// The size of the prepared file at the moment the mock "uploaded" it, or
    /// `None` if it was not there: the proof that the app does not delete a file
    /// before the backend has read it.
    pub file_len: Option<u64>,
    /// The same for the sound of a sticker; `None` for anything that has none.
    pub sound_len: Option<u64>,
    /// It was to be seen a single time.
    pub once: bool,
}

impl fmt::Debug for SentMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SentMedia").field("id", &self.id).field("kind", &self.kind).finish_non_exhaustive()
    }
}

/// The other side of one mock account. See the module docs.
#[derive(Default)]
pub struct MockServer {
    inner: Mutex<Inner>,
    starts: AtomicU32,
    /// Messages the app confirmed having stored.
    confirmed: AtomicU32,
}

struct Inner {
    linked: bool,
    /// Whether a session is online right now. Messages delivered while it is
    /// not wait in `offline`, like on the real server.
    connected: bool,
    profile: Profile,
    latency: Duration,
    refuse: bool,
    no_such_numbers: std::collections::HashSet<String>,
    /// The calls answered or placed with pictures, and the camera switched in them.
    deleted_chats: Vec<(Jid, Option<crate::LastMessage>)>,
    /// The groups the account left, and whether everybody else was taken out first.
    ended_groups: Vec<(Jid, bool)>,
    /// The groups in which the account is an admin.
    admin_of: std::collections::HashSet<Jid>,
    video_calls: Vec<String>,
    camera_switches: Vec<(String, bool)>,
    members: HashMap<Jid, Vec<crate::GroupMember>>,
    /// What each group says about itself.
    descriptions: HashMap<Jid, String>,
    /// The history of calls the pretend server keeps, told when it is asked for.
    call_log: Vec<zapspace_model::CallRecord>,
    /// The communities the account has groups in.
    communities: Vec<zapspace_model::Community>,
    /// What the account sells; `None` when it is not a company's.
    catalog: Option<Vec<crate::CatalogItem>>,
    /// The people who do not let themselves be put in groups.
    private_people: std::collections::HashSet<Jid>,
    group_names: Vec<(Jid, String)>,
    group_names_asks: u32,
    settings: crate::AccountSettings,
    fail_sends: bool,
    history_on_link: Vec<Message>,
    offline: Vec<Message>,
    /// Chats the account read on the phone while nobody was connected, and when.
    offline_reads: Vec<(Jid, Timestamp)>,
    live: Option<mpsc::UnboundedSender<Inject>>,
    sent: Vec<SentText>,
    sent_media: Vec<SentMedia>,
    /// Statuses the app asked to publish, and for whom.
    posted: Vec<(MessageId, Vec<Jid>)>,
    /// The colour and the page of each status that was words.
    posted_texts: Vec<(MessageId, u32, Option<LinkPreview>)>,
    /// Messages sent on to other chats: where to, under which id, and their words.
    forwarded: Vec<(Jid, MessageId, Option<String>)>,
    /// Statuses the app asked to take back, and for whom.
    revoked_statuses: Vec<(MessageId, Vec<Jid>)>,
    status_audience: StatusAudience,
    /// Ids of every send, text or attachment, in the order they arrived.
    send_order: Vec<MessageId>,
    presence: Vec<bool>,
    read: Vec<(Jid, Vec<MessageId>)>,
    opened_once: Vec<(Jid, MessageId)>,
    logouts: u32,
    pair_phones: Vec<Option<String>>,
    credentials: Vec<zapspace_model::Secret>,
    /// What the server gives back for a download, by the `raw` of the message
    /// and the part asked for.
    files: HashMap<(Vec<u8>, MediaPart), Arc<[u8]>>,
    fetched: Vec<(Vec<u8>, MediaPart)>,
    /// Sends the app gave up on.
    cancelled: std::collections::HashSet<MessageId>,
    /// What the app asked to change in its own messages, in order.
    changed: Vec<(Jid, MessageId, Change)>,
    refused_calls: Vec<String>,
    /// Calls answered or placed here that are not over, with the ends of their sound.
    calls: HashMap<String, CallAudio>,
    answered_calls: Vec<String>,
    placed_calls: Vec<(Jid, String)>,
    hung_up_calls: Vec<String>,
    muted_calls: Vec<(String, bool)>,
    /// When set, a call placed here is answered after this long.
    answer_after: Option<Duration>,
    /// Profile pictures the server has, and who was asked about, in order.
    avatars: HashMap<Jid, Arc<[u8]>>,
    avatar_asks: Vec<Jid>,
    /// Phone numbers this device knows for addresses that hide them.
    numbers: HashMap<Jid, String>,
    /// The phone's address book, and how many times it was asked for.
    address_book: Vec<ContactInfo>,
    address_book_asks: u32,
    /// When set, the account is entered step by step, as on Telegram.
    login: Option<MockLogin>,
    /// The application's values the account was last given, as a real backend keeps them.
    app_credential: Option<Secret>,
    /// What was typed at each step of a login, in order.
    login_inputs: Vec<LoginInput>,
    /// When set, the server numbers what is sent: the next number it gives.
    next_number: Option<u64>,
    /// What each chat has from before what was handed over, oldest first.
    older: HashMap<Jid, Vec<Message>>,
    history_asks: Vec<(Jid, Option<MessageId>)>,
    typing: Vec<Jid>,
    /// Who answers by each name, and how the chat is told.
    handles: HashMap<String, ChatMeta>,
    joined: Vec<Jid>,
    pressed: Vec<(Jid, MessageId, Vec<u8>)>,
    button_answer: ButtonAnswer,
    /// What happens to a message when one of its buttons is pressed.
    on_press: Option<Change>,
    bot_commands: HashMap<Jid, Vec<BotCommand>>,
    sponsored: HashMap<Jid, Vec<Sponsored>>,
    sponsored_seen: Vec<Vec<u8>>,
    sponsored_clicked: Vec<Vec<u8>>,
    /// The account's folders, as the server keeps them.
    folders: Vec<Folder>,
}

/// How an account that is entered step by step answers.
#[derive(Clone, Debug)]
pub struct MockLogin {
    /// The code the server "sends".
    pub code: String,
    /// The password asked after the code or the scan, when the account has one, and
    /// what the user wrote to remember it by.
    pub password: Option<(String, Option<String>)>,
    /// The application's values the server does not know.
    pub bad_credential: Option<String>,
    /// The application's values the program brings itself: an account started with none
    /// is entered with these, and asked for none.
    pub built_in: Option<String>,
    /// A phone number the server banned.
    pub banned_phone: Option<String>,
    /// After this many wrong codes, nothing is taken for [`MockLogin::wait_secs`].
    pub tries: u32,
    pub wait_secs: u32,
}

impl Default for MockLogin {
    fn default() -> Self {
        Self {
            code: "12345".into(),
            password: None,
            bad_credential: None,
            built_in: None,
            banned_phone: None,
            tries: 3,
            wait_secs: 120,
        }
    }
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            linked: false,
            connected: false,
            profile: Profile::default(),
            latency: Duration::from_millis(5),
            no_such_numbers: std::collections::HashSet::new(),
            deleted_chats: Vec::new(),
            ended_groups: Vec::new(),
            admin_of: std::collections::HashSet::new(),
            video_calls: Vec::new(),
            camera_switches: Vec::new(),
            members: HashMap::new(),
            descriptions: HashMap::new(),
            call_log: Vec::new(),
            communities: Vec::new(),
            catalog: None,
            private_people: std::collections::HashSet::new(),
            group_names: Vec::new(),
            group_names_asks: 0,
            refuse: false,
            settings: starting_settings(),
            fail_sends: false,
            history_on_link: Vec::new(),
            offline: Vec::new(),
            offline_reads: Vec::new(),
            live: None,
            sent: Vec::new(),
            sent_media: Vec::new(),
            posted: Vec::new(),
            posted_texts: Vec::new(),
            forwarded: Vec::new(),
            revoked_statuses: Vec::new(),
            status_audience: StatusAudience::Contacts,
            send_order: Vec::new(),
            presence: Vec::new(),
            read: Vec::new(),
            opened_once: Vec::new(),
            logouts: 0,
            pair_phones: Vec::new(),
            credentials: Vec::new(),
            files: HashMap::new(),
            fetched: Vec::new(),
            cancelled: std::collections::HashSet::new(),
            changed: Vec::new(),
            refused_calls: Vec::new(),
            calls: HashMap::new(),
            answered_calls: Vec::new(),
            placed_calls: Vec::new(),
            hung_up_calls: Vec::new(),
            muted_calls: Vec::new(),
            answer_after: None,
            avatars: HashMap::new(),
            avatar_asks: Vec::new(),
            numbers: HashMap::new(),
            address_book: Vec::new(),
            address_book_asks: 0,
            login: None,
            app_credential: None,
            login_inputs: Vec::new(),
            next_number: None,
            older: HashMap::new(),
            history_asks: Vec::new(),
            typing: Vec::new(),
            handles: HashMap::new(),
            joined: Vec::new(),
            pressed: Vec::new(),
            button_answer: ButtonAnswer::default(),
            on_press: None,
            bot_commands: HashMap::new(),
            sponsored: HashMap::new(),
            sponsored_seen: Vec::new(),
            sponsored_clicked: Vec::new(),
            folders: Vec::new(),
        }
    }
}

enum Inject {
    Scan,
    Messages(Vec<Message>),
    Chats(Vec<ChatMeta>),
    Folders(Vec<Folder>),
    Call(CallNotice),
    CallPeople(String, Vec<crate::CallPerson>),
    Receipt(Jid, Vec<MessageId>, DeliveryStatus),
    Changes(Vec<MessageChange>),
    Contacts(Vec<ContactInfo>),
    GroupNames(Vec<(Jid, String)>),
    AvatarChanged(Jid),
    DropConnection,
    Kill,
    Panic,
    LogOut,
    ReadThrough(Jid, MessageId),
    Gone(Option<Jid>, Vec<MessageId>),
    Typing(Jid, Option<Jid>, Option<String>),
    Unwanted(Vec<Jid>),
}

impl MockServer {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    fn inject(&self, what: Inject) {
        if let Some(live) = &self.lock().live {
            let _ = live.send(what);
        }
    }

    fn latency(&self) -> Duration {
        self.lock().latency
    }

    /// How many times a session was started for this account.
    pub fn starts(&self) -> u32 {
        self.starts.load(Ordering::SeqCst)
    }

    /// How many delivered messages the app has confirmed as stored. Those it
    /// never confirmed come again at the next connection, as on the real server.
    pub fn confirmed(&self) -> u32 {
        self.confirmed.load(Ordering::SeqCst)
    }

    /// Puts messages back at the head of the queue for the next connection.
    fn requeue(&self, mut messages: Vec<Message>) {
        let mut inner = self.lock();
        messages.append(&mut inner.offline);
        inner.offline = messages;
    }

    /// Whether the phone has linked this account.
    pub fn is_linked(&self) -> bool {
        self.lock().linked
    }

    /// Pretends the account was linked in an earlier run.
    pub fn set_linked(&self, linked: bool) {
        self.lock().linked = linked;
    }

    pub fn set_profile(&self, phone: &str, push_name: &str) {
        self.lock().profile = Profile {
            phone: Some(phone.to_owned()),
            push_name: Some(push_name.to_owned()),
            business: Some(false),
            address: None,
        };
    }

    /// The address the account writes under, on a service where it is not the phone number's.
    pub fn set_address(&self, address: &Jid) {
        self.lock().profile.address = Some(address.clone());
    }

    /// How long the fake network takes for each step.
    pub fn set_latency(&self, latency: Duration) {
        self.lock().latency = latency;
    }

    /// While set, a new session cannot connect and its task ends at once.
    pub fn refuse_connections(&self, refuse: bool) {
        self.lock().refuse = refuse;
    }

    /// While set, the server rejects every outgoing message.
    pub fn fail_sends(&self, fail: bool) {
        self.lock().fail_sends = fail;
    }

    /// Messages the phone sends right after the next successful pairing, as a
    /// history sync.
    pub fn queue_history(&self, messages: Vec<Message>) {
        self.lock().history_on_link.extend(messages);
    }

    /// The user scans the QR code with the phone.
    pub fn scan(&self) {
        self.inject(Inject::Scan);
    }

    /// New messages arrive. If nobody is connected they wait on the server and
    /// are delivered, as offline messages, when a session comes online.
    pub fn deliver(&self, messages: Vec<Message>) {
        let mut inner = self.lock();
        let Some(live) = inner.live.clone().filter(|_| inner.connected) else {
            inner.offline.extend(messages);
            return;
        };
        if let Err(mpsc::error::SendError(Inject::Messages(back))) = live.send(Inject::Messages(messages)) {
            inner.offline.extend(back);
        }
    }

    /// The phone changed something about chats (a pin, a mute, a read mark).
    pub fn update_chats(&self, metas: Vec<ChatMeta>) {
        self.inject(Inject::Chats(metas));
    }

    /// The account reads a chat on its phone, now. If nobody is connected the news waits
    /// on the server, as the messages do.
    pub fn read_on_phone(&self, chat: &Jid) {
        let mut meta = ChatMeta::new(chat.clone());
        let at = Timestamp::now();
        meta.read_until = Some(at);
        let mut inner = self.lock();
        match inner.live.clone().filter(|_| inner.connected) {
            Some(live) if live.send(Inject::Chats(vec![meta])).is_ok() => {}
            _ => inner.offline_reads.push((chat.clone(), at)),
        }
    }

    /// The recipient's phone reports delivery or read.
    pub fn receipt(&self, chat: &Jid, ids: &[MessageId], status: DeliveryStatus) {
        self.inject(Inject::Receipt(chat.clone(), ids.to_vec(), status));
    }

    /// Somebody calls the account, or a call stops.
    pub fn call(&self, notice: CallNotice) {
        self.inject(Inject::Call(notice));
    }

    /// Who is in a call of several people changes.
    pub fn call_people(&self, id: &str, people: Vec<crate::CallPerson>) {
        self.inject(Inject::CallPeople(id.to_owned(), people));
    }

    /// The calls the app answered, by id.
    pub fn answered_calls(&self) -> Vec<String> {
        self.lock().answered_calls.clone()
    }

    /// The calls the app placed: to whom, and the id each was given.
    pub fn placed_calls(&self) -> Vec<(Jid, String)> {
        self.lock().placed_calls.clone()
    }

    /// The calls the app hung up, by id.
    pub fn hung_up_calls(&self) -> Vec<String> {
        self.lock().hung_up_calls.clone()
    }

    /// Every time the app closed or opened the microphone of a call.
    pub fn muted_calls(&self) -> Vec<(String, bool)> {
        self.lock().muted_calls.clone()
    }

    /// The ends of the sound of a call that is going on, as the app gave them.
    pub fn call_audio(&self, id: &str) -> Option<CallAudio> {
        self.lock().calls.get(id).cloned()
    }

    /// From now on a call the app places is answered after `after`; `None` leaves it ringing.
    pub fn answer_calls_after(&self, after: Option<Duration>) {
        self.lock().answer_after = after;
    }

    /// The calls the app refused.
    pub fn refused_calls(&self) -> Vec<String> {
        self.lock().refused_calls.clone()
    }

    /// Authors change or take back messages that already arrived.
    pub fn change(&self, changes: Vec<MessageChange>) {
        self.inject(Inject::Changes(changes));
    }

    /// What the app asked to change in its own messages, refused ones included.
    pub fn changed(&self) -> Vec<(Jid, MessageId, Change)> {
        self.lock().changed.clone()
    }

    /// The network drops. The session reconnects by itself, like the real one.
    pub fn drop_connection(&self) {
        self.inject(Inject::DropConnection);
    }

    /// The backend task dies without a word, like a bug would make it.
    pub fn kill(&self) {
        self.inject(Inject::Kill);
    }

    /// The backend task panics.
    pub fn panic(&self) {
        self.inject(Inject::Panic);
    }

    /// The user unlinks the device from the phone.
    pub fn log_out(&self) {
        self.inject(Inject::LogOut);
    }

    /// The phone tells who people are, as it does when a contact is saved or writes.
    pub fn tell_contacts(&self, contacts: Vec<ContactInfo>) {
        self.inject(Inject::Contacts(contacts));
    }

    /// What the phone's address book holds: what asking for it again brings.
    pub fn set_address_book(&self, contacts: Vec<ContactInfo>) {
        self.lock().address_book = contacts;
    }

    pub fn address_book_asks(&self) -> u32 {
        self.lock().address_book_asks
    }

    /// Makes this device know the phone number behind an address that hides it.
    pub fn know_number(&self, hidden: &Jid, phone: &str) {
        self.lock().numbers.insert(hidden.clone(), phone.to_owned());
    }

    /// Makes a phone number one that is not on WhatsApp.
    pub fn no_such_number(&self, phone: &str) {
        self.lock().no_such_numbers.insert(phone.to_owned());
    }

    /// The ids of the calls answered or placed with pictures.
    pub fn video_calls(&self) -> Vec<String> {
        self.lock().video_calls.clone()
    }

    /// Every time the camera of a call was closed (`false`) or opened again.
    pub fn camera_switches(&self) -> Vec<(String, bool)> {
        self.lock().camera_switches.clone()
    }

    /// The chats the app asked to delete everywhere, with the newest message it knew.
    pub fn deleted_chats(&self) -> Vec<(Jid, Option<crate::LastMessage>)> {
        self.lock().deleted_chats.clone()
    }

    /// The groups the account left, and whether it took everybody else out first.
    pub fn ended_groups(&self) -> Vec<(Jid, bool)> {
        self.lock().ended_groups.clone()
    }

    /// Makes the account an admin of a group, who may take the others out.
    pub fn set_admin_of(&self, group: &Jid) {
        self.lock().admin_of.insert(group.clone());
    }

    /// What the account is set to, as the phone would show it.
    pub fn settings(&self) -> crate::AccountSettings {
        self.lock().settings.clone()
    }

    /// Sets the account up as the phone would have: the session reads it when asked.
    pub fn set_settings(&self, settings: crate::AccountSettings) {
        self.lock().settings = settings;
    }

    /// What a group the account is in is called: what asking for the names brings.
    pub fn set_group_name(&self, group: &Jid, name: &str) {
        let mut inner = self.lock();
        inner.group_names.retain(|(jid, _)| jid != group);
        inner.group_names.push((group.clone(), name.to_owned()));
    }

    pub fn group_names_asks(&self) -> u32 {
        self.lock().group_names_asks
    }

    /// Somebody gave a group another name while the account is connected.
    pub fn rename_group(&self, group: &Jid, name: &str) {
        self.set_group_name(group, name);
        self.inject(Inject::GroupNames(vec![(group.clone(), name.to_owned())]));
    }

    /// Says who is in a group.
    pub fn set_group_members(&self, group: &Jid, members: Vec<crate::GroupMember>) {
        self.lock().members.insert(group.clone(), members);
    }

    /// Who is in a group now, by address.
    pub fn group_members(&self, group: &Jid) -> Vec<Jid> {
        self.lock()
            .members
            .get(group)
            .map(|members| members.iter().map(|member| member.jid.clone()).collect())
            .unwrap_or_default()
    }

    /// Says which communities the account has groups in: told with the names of the groups.
    pub fn set_communities(&self, communities: Vec<zapspace_model::Community>) {
        self.lock().communities = communities;
    }

    /// Says what the account sells: it is a company's from here on.
    pub fn set_catalog(&self, items: Vec<crate::CatalogItem>) {
        self.lock().catalog = Some(items);
    }

    /// The history of calls the pretend server tells when it is asked for it.
    pub fn set_call_log(&self, calls: Vec<zapspace_model::CallRecord>) {
        self.lock().call_log = calls;
    }

    /// Says what a group says about itself.
    pub fn set_group_description(&self, group: &Jid, text: &str) {
        self.lock().descriptions.insert(group.clone(), text.to_owned());
    }

    pub fn group_description(&self, group: &Jid) -> Option<String> {
        self.lock().descriptions.get(group).cloned()
    }

    /// What a group is called on the pretend server.
    pub fn group_name(&self, group: &Jid) -> Option<String> {
        self.lock().group_names.iter().find(|(jid, _)| jid == group).map(|(_, name)| name.clone())
    }

    /// Makes a person refuse to be put in groups.
    pub fn set_private(&self, person: &Jid) {
        self.lock().private_people.insert(person.clone());
    }

    /// Gives a person or a group a profile picture, or takes it away, and says so
    /// when a session is listening.
    pub fn set_avatar(&self, jid: &Jid, picture: Option<Vec<u8>>) {
        {
            let mut inner = self.lock();
            match picture {
                Some(bytes) => inner.avatars.insert(jid.clone(), bytes.into()),
                None => inner.avatars.remove(jid),
            };
        }
        self.inject(Inject::AvatarChanged(jid.clone()));
    }

    /// Whose picture was asked for, in order.
    pub fn avatar_asks(&self) -> Vec<Jid> {
        self.lock().avatar_asks.clone()
    }

    /// Puts a file on the server: what a download of `part` of the message whose
    /// [`Message::raw`] is `raw` gives back. Without one, the file is "gone".
    pub fn host_file(&self, raw: &[u8], part: MediaPart, bytes: Vec<u8>) {
        self.lock().files.insert((raw.to_vec(), part), bytes.into());
    }

    /// Every download asked for, in order.
    pub fn fetched(&self) -> Vec<(Vec<u8>, MediaPart)> {
        self.lock().fetched.clone()
    }

    pub fn sent(&self) -> Vec<SentText> {
        self.lock().sent.clone()
    }

    /// Every attachment the app asked to send, oldest first.
    pub fn sent_media(&self) -> Vec<SentMedia> {
        self.lock().sent_media.clone()
    }

    /// The statuses the app asked to publish, oldest first, each with the people it
    /// was for. What was published is in [`MockServer::sent_media`], under the same id.
    pub fn posted_statuses(&self) -> Vec<(MessageId, Vec<Jid>)> {
        self.lock().posted.clone()
    }

    /// The statuses of words the app asked to publish: the colour of the card and the
    /// page their address shows. The words are in [`MockServer::sent`], under the same id.
    pub fn posted_texts(&self) -> Vec<(MessageId, u32, Option<LinkPreview>)> {
        self.lock().posted_texts.clone()
    }

    /// The messages the app sent on to other chats: where to, the new id, and the words.
    pub fn forwarded(&self) -> Vec<(Jid, MessageId, Option<String>)> {
        self.lock().forwarded.clone()
    }

    /// The statuses the app asked to take back, each with the people it was taken back for.
    pub fn revoked_statuses(&self) -> Vec<(MessageId, Vec<Jid>)> {
        self.lock().revoked_statuses.clone()
    }

    /// Who the pretend phone lets see the account's status.
    pub fn set_status_audience(&self, audience: StatusAudience) {
        self.lock().status_audience = audience;
    }

    /// The ids of everything the app asked to send, texts and attachments
    /// together, in the order the requests arrived.
    pub fn send_order(&self) -> Vec<MessageId> {
        self.lock().send_order.clone()
    }

    /// Every `SetPresence` the app issued, oldest first.
    pub fn presence_log(&self) -> Vec<bool> {
        self.lock().presence.clone()
    }

    /// Every `MarkRead` the app issued, oldest first.
    pub fn read_log(&self) -> Vec<(Jid, Vec<MessageId>)> {
        self.lock().read.clone()
    }

    /// Every message to be seen a single time the app said it opened, oldest first.
    pub fn opened_once_log(&self) -> Vec<(Jid, MessageId)> {
        self.lock().opened_once.clone()
    }

    /// How many times the app asked to unlink the device.
    pub fn logouts(&self) -> u32 {
        self.lock().logouts
    }

    /// The phone number each session was asked to pair with, oldest first
    /// (`None` for the ones that use a QR code).
    pub fn pair_phones(&self) -> Vec<Option<String>> {
        self.lock().pair_phones.clone()
    }

    /// Every credential a session was started with, in order. A start without one
    /// leaves nothing here.
    pub fn credentials(&self) -> Vec<zapspace_model::Secret> {
        self.lock().credentials.clone()
    }

    // -- the manners of a service that is entered step by step ----------------

    /// Makes the account one that is entered step by step: the application's values,
    /// then a code to scan or the phone number, the code and the password.
    pub fn set_login(&self, login: MockLogin) {
        self.lock().login = Some(login);
    }

    /// The application's values the account holds, as if given in an earlier run.
    pub fn set_app_credential(&self, credential: &str) {
        self.lock().app_credential = Some(Secret::new(credential));
    }

    /// What was typed at each step of a login, in order.
    pub fn login_inputs(&self) -> Vec<LoginInput> {
        self.lock().login_inputs.clone()
    }

    /// From now on the server numbers what is sent, starting here, as Telegram does.
    pub fn number_messages(&self, from: u64) {
        self.lock().next_number = Some(from);
    }

    /// What a chat has from before what was handed over, oldest first: given a page at
    /// a time when asked for.
    pub fn set_older(&self, chat: &Jid, messages: Vec<Message>) {
        self.lock().older.insert(chat.clone(), messages);
    }

    /// The pages of history asked for: the chat and the message they were to end before.
    pub fn history_asks(&self) -> Vec<(Jid, Option<MessageId>)> {
        self.lock().history_asks.clone()
    }

    /// The chats the app said the user was writing in, once for each time it said so.
    pub fn typing_log(&self) -> Vec<Jid> {
        self.lock().typing.clone()
    }

    /// Makes `handle` (without "@") the name of a chat, told as `meta` when it is found.
    pub fn set_handle(&self, handle: &str, meta: ChatMeta) {
        self.lock().handles.insert(handle.to_lowercase(), meta);
    }

    pub fn joined(&self) -> Vec<Jid> {
        self.lock().joined.clone()
    }

    /// The buttons pressed: where, under which message, and what each held.
    pub fn pressed(&self) -> Vec<(Jid, MessageId, Vec<u8>)> {
        self.lock().pressed.clone()
    }

    /// What a program answers to a button, and what it does to the message it is under.
    pub fn answer_buttons(&self, answer: ButtonAnswer, change: Option<Change>) {
        let mut inner = self.lock();
        inner.button_answer = answer;
        inner.on_press = change;
    }

    /// The account's folders, changed on the phone: every one of them, in order.
    pub fn set_folders(&self, folders: Vec<Folder>) {
        self.lock().folders = folders.clone();
        self.inject(Inject::Folders(folders));
    }

    /// The folders as the server keeps them now.
    pub fn folders(&self) -> Vec<Folder> {
        self.lock().folders.clone()
    }

    pub fn set_bot_commands(&self, bot: &Jid, commands: Vec<BotCommand>) {
        self.lock().bot_commands.insert(bot.clone(), commands);
    }

    pub fn set_sponsored(&self, channel: &Jid, posts: Vec<Sponsored>) {
        self.lock().sponsored.insert(channel.clone(), posts);
    }

    /// The sponsored messages the app said were on screen, and the ones it said were clicked.
    pub fn sponsored_log(&self) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let inner = self.lock();
        (inner.sponsored_seen.clone(), inner.sponsored_clicked.clone())
    }

    /// The other side read what the account sent, up to this message.
    pub fn read_through(&self, chat: &Jid, through: &MessageId) {
        self.inject(Inject::ReadThrough(chat.clone(), through.clone()));
    }

    /// The service says these messages are no more.
    pub fn gone(&self, chat: Option<&Jid>, ids: &[MessageId]) {
        self.inject(Inject::Gone(chat.cloned(), ids.to_vec()));
    }

    /// The service names chats not worth keeping.
    pub fn unwanted(&self, chats: &[Jid]) {
        self.inject(Inject::Unwanted(chats.to_vec()));
    }

    /// Somebody is writing in a chat.
    pub fn typing(&self, chat: &Jid, who: Option<&Jid>, name: Option<&str>) {
        self.inject(Inject::Typing(chat.clone(), who.cloned(), name.map(str::to_owned)));
    }

    /// The id a message sent now would get: the server's number when it numbers them.
    fn numbered(&self) -> Option<MessageId> {
        let mut inner = self.lock();
        let number = inner.next_number?;
        inner.next_number = Some(number + 1);
        Some(MessageId::new(number.to_string()))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Marks the server as having no session once the session task is gone, even
/// if it got there by panicking.
struct Detach<'a>(&'a MockServer);

impl Drop for Detach<'_> {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.live = None;
        inner.connected = false;
    }
}

enum Flow {
    Continue,
    Stop,
}

async fn run(server: Arc<MockServer>, mut commands: mpsc::Receiver<Command>, events: mpsc::Sender<Event>) {
    let (inject_tx, mut inject_rx) = mpsc::unbounded_channel();
    server.starts.fetch_add(1, Ordering::SeqCst);
    server.lock().live = Some(inject_tx);
    let _detach = Detach(&server);
    // `None` means the events were dropped or the session was killed: either
    // way there is nothing left to do.
    let _ = session(&server, &mut commands, &mut inject_rx, &events).await;
}

async fn session(
    server: &Arc<MockServer>,
    commands: &mut mpsc::Receiver<Command>,
    inject: &mut mpsc::UnboundedReceiver<Inject>,
    events: &mpsc::Sender<Event>,
) -> Option<()> {
    events.send(Event::State(LinkState::Connecting)).await.ok()?;
    sleep(server.latency()).await;
    if server.lock().refuse {
        return None;
    }

    if !server.is_linked() && server.lock().login.is_some() {
        if !step_login(server, commands, inject, events).await? {
            return Some(());
        }
        sleep(server.latency()).await;
        let (profile, history) = {
            let mut inner = server.lock();
            inner.linked = true;
            (inner.profile.clone(), mem::take(&mut inner.history_on_link))
        };
        events.send(Event::Profile(profile)).await.ok()?;
        go_online(server, events).await?;
        if !history.is_empty() {
            events.send(Event::Messages { origin: Origin::History, messages: history, committed: None }).await.ok()?;
            events.send(Event::HistoryProgress(100)).await.ok()?;
        }
    } else if !server.is_linked() {
        let attempt = server.starts();
        let qr = PairingPrompt::Qr(format!("mock-qr-{attempt}"));
        events.send(Event::State(LinkState::Pairing(qr))).await.ok()?;
        loop {
            tokio::select! {
                injected = inject.recv() => match injected? {
                    Inject::Scan => break,
                    Inject::Kill => return None,
                    Inject::Panic => panic!("the mock backend was told to panic"),
                    Inject::Messages(messages) => server.lock().offline.extend(messages),
                    _ => {}
                },
                command = commands.recv() => match command? {
                    Command::Shutdown | Command::Logout => return Some(()),
                    _ => {}
                },
            }
        }
        sleep(server.latency()).await;
        let (profile, history) = {
            let mut inner = server.lock();
            inner.linked = true;
            (inner.profile.clone(), mem::take(&mut inner.history_on_link))
        };
        events.send(Event::Profile(profile)).await.ok()?;
        go_online(server, events).await?;
        if !history.is_empty() {
            events.send(Event::Messages { origin: Origin::History, messages: history, committed: None }).await.ok()?;
            events.send(Event::HistoryProgress(100)).await.ok()?;
        }
    } else {
        let profile = server.lock().profile.clone();
        events.send(Event::Profile(profile)).await.ok()?;
        go_online(server, events).await?;
    }

    // What arrived while an upload was on its way, to be done right after it.
    let mut waiting = std::collections::VecDeque::new();
    loop {
        let flow = if let Some(command) = waiting.pop_front() {
            on_command(server, events, command, commands, &mut waiting).await?
        } else {
            tokio::select! {
                injected = inject.recv() => on_inject(server, events, injected?).await?,
                command = commands.recv() => on_command(server, events, command?, commands, &mut waiting).await?,
            }
        };
        if matches!(flow, Flow::Stop) {
            return Some(());
        }
    }
}

/// Where a step-by-step login stands.
enum Step {
    Credentials,
    Qr,
    Phone,
    Code(String),
    Password,
}

/// Enters an account step by step, as [`MockLogin`] says. `Some(true)` when it is in,
/// `Some(false)` when the session was told to stop first.
async fn step_login(
    server: &Arc<MockServer>,
    commands: &mut mpsc::Receiver<Command>,
    inject: &mut mpsc::UnboundedReceiver<Inject>,
    events: &mpsc::Sender<Event>,
) -> Option<bool> {
    let login = server.lock().login.clone()?;
    let known = |credential: &Secret| login.bad_credential.as_deref() != Some(credential.expose());
    let after_code = || if login.password.is_some() { Some(Step::Password) } else { None };
    let (mut step, mut problem) = match server.lock().app_credential.clone() {
        Some(credential) if known(&credential) => (Step::Qr, None),
        Some(_) => (Step::Credentials, Some(LoginProblem::BadCredentials)),
        None => (Step::Credentials, None),
    };
    let mut wrong = 0u32;
    let mut codes = 0u32;
    loop {
        let prompt = match &step {
            Step::Qr => {
                codes += 1;
                PairingPrompt::Qr(format!("tg://login?token=mock-{}-{codes}", server.starts()))
            }
            Step::Credentials => PairingPrompt::Ask(LoginAsk { step: LoginStep::Credentials, problem, busy: false }),
            Step::Phone => PairingPrompt::Ask(LoginAsk { step: LoginStep::Phone, problem, busy: false }),
            Step::Code(phone) => PairingPrompt::Ask(LoginAsk {
                step: LoginStep::Code {
                    sent_to: phone.clone(),
                    via: CodeVia::App,
                    length: u8::try_from(login.code.len()).ok(),
                },
                problem,
                busy: false,
            }),
            Step::Password => PairingPrompt::Ask(LoginAsk {
                step: LoginStep::Password { hint: login.password.as_ref().and_then(|(_, hint)| hint.clone()) },
                problem,
                busy: false,
            }),
        };
        let asked = prompt.clone();
        events.send(Event::State(LinkState::Pairing(prompt))).await.ok()?;
        problem = None;
        let input = loop {
            tokio::select! {
                injected = inject.recv() => match injected? {
                    Inject::Scan if matches!(step, Step::Qr) => break None,
                    Inject::Kill => return None,
                    Inject::Panic => panic!("the mock backend was told to panic"),
                    Inject::Messages(messages) => server.lock().offline.extend(messages),
                    _ => {}
                },
                command = commands.recv() => match command? {
                    Command::Shutdown | Command::Logout => return Some(false),
                    Command::Login(input) => break Some(input),
                    other => other.not_here(),
                },
            }
        };
        // The answer is on its way: said so, which also makes the next state news even
        // when it is the same question with the same complaint.
        if let (Some(_), PairingPrompt::Ask(ask)) = (&input, asked) {
            let busy = LoginAsk { problem: None, busy: true, ..ask };
            events.send(Event::State(LinkState::Pairing(PairingPrompt::Ask(busy)))).await.ok()?;
        }
        sleep(server.latency()).await;
        let Some(input) = input else {
            // The code was scanned.
            match after_code() {
                Some(next) => step = next,
                None => return Some(true),
            }
            continue;
        };
        server.lock().login_inputs.push(input.clone());
        match (input, &step) {
            (LoginInput::Credentials(credential), _) => {
                if known(&credential) {
                    server.lock().app_credential = Some(credential);
                    step = Step::Qr;
                } else {
                    server.lock().app_credential = None;
                    (step, problem) = (Step::Credentials, Some(LoginProblem::BadCredentials));
                }
            }
            (_, Step::Credentials) => {}
            (LoginInput::UseQr, _) => step = Step::Qr,
            (LoginInput::UsePhone | LoginInput::StartOver, _) => step = Step::Phone,
            (LoginInput::Phone(phone), Step::Phone) => {
                let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
                if login.banned_phone.as_deref() == Some(digits.as_str()) {
                    problem = Some(LoginProblem::Banned);
                } else if digits.len() < 8 {
                    problem = Some(LoginProblem::BadPhone);
                } else {
                    step = Step::Code(digits);
                }
            }
            (LoginInput::Code(code), Step::Code(_)) => {
                if wrong >= login.tries {
                    problem = Some(LoginProblem::Wait(login.wait_secs));
                } else if code.expose() == login.code {
                    match after_code() {
                        Some(next) => step = next,
                        None => return Some(true),
                    }
                } else {
                    wrong += 1;
                    problem = Some(if wrong >= login.tries {
                        LoginProblem::Wait(login.wait_secs)
                    } else {
                        LoginProblem::WrongCode
                    });
                }
            }
            (LoginInput::Password(password), Step::Password) => {
                if login.password.as_ref().is_some_and(|(right, _)| right == password.expose()) {
                    return Some(true);
                }
                problem = Some(LoginProblem::WrongPassword);
            }
            // An answer to a step that is not the one being asked: asked again.
            _ => {}
        }
    }
}

/// Reports `Online` and hands over what piled up while nobody was connected.
async fn go_online(server: &Arc<MockServer>, events: &mpsc::Sender<Event>) -> Option<()> {
    let (waiting, reads) = {
        let mut inner = server.lock();
        inner.connected = true;
        (mem::take(&mut inner.offline), mem::take(&mut inner.offline_reads))
    };
    events.send(Event::State(LinkState::Online)).await.ok()?;
    // Before the messages they are about, as with the real library: it hands a receipt
    // over at once and the messages of a time away in batches.
    if !reads.is_empty() {
        let metas = reads.into_iter().map(|(chat, at)| ChatMeta { read_until: Some(at), ..ChatMeta::new(chat) });
        events.send(Event::Chats(metas.collect())).await.ok()?;
    }
    if !waiting.is_empty() {
        deliver_gated(server, events, Origin::Offline, waiting).await?;
    }
    Some(())
}

/// Sends messages the way the real backend does: the "server" keeps them until
/// the app confirms that it stored them, and sends them again at the next
/// connection if it never did.
async fn deliver_gated(
    server: &Arc<MockServer>,
    events: &mpsc::Sender<Event>,
    origin: Origin,
    messages: Vec<Message>,
) -> Option<()> {
    let (committed, stored) = Committed::channel();
    let event = Event::Messages { origin, messages: messages.clone(), committed: Some(committed) };
    if events.send(event).await.is_err() {
        server.requeue(messages);
        return None;
    }
    let server = server.clone();
    tokio::spawn(async move {
        match stored.await {
            Ok(()) => {
                server.confirmed.fetch_add(messages.len() as u32, Ordering::SeqCst);
            }
            Err(_) => server.requeue(messages),
        }
    });
    Some(())
}

/// Changes the server's folders, unless sends are made to fail or `change` finds nothing
/// to change. Gives all of them when it did.
fn change_folders(server: &MockServer, change: impl FnOnce(&mut Vec<Folder>) -> bool) -> Option<Vec<Folder>> {
    let mut inner = server.lock();
    if inner.fail_sends {
        return None;
    }
    change(&mut inner.folders).then(|| inner.folders.clone())
}

/// Tells the folders that came out of a change, and whether there was one.
async fn answer_folders(
    events: &mpsc::Sender<Event>,
    reply: tokio::sync::oneshot::Sender<bool>,
    folders: Option<Vec<Folder>>,
) -> Option<()> {
    let taken = folders.is_some();
    if let Some(folders) = folders {
        events.send(Event::Folders(folders)).await.ok()?;
    }
    let _ = reply.send(taken);
    Some(())
}

async fn on_inject(server: &Arc<MockServer>, events: &mpsc::Sender<Event>, what: Inject) -> Option<Flow> {
    match what {
        Inject::Messages(messages) => {
            deliver_gated(server, events, Origin::Live, messages).await?;
        }
        Inject::Chats(metas) => events.send(Event::Chats(metas)).await.ok()?,
        Inject::Folders(folders) => events.send(Event::Folders(folders)).await.ok()?,
        Inject::Receipt(chat, ids, status) => {
            // In a chat of two it is the other one; a group does not say who here.
            let by = (!chat.is_group()).then(|| chat.clone());
            events.send(Event::Receipt { chat, ids, status, by, at: Timestamp::now() }).await.ok()?;
        }
        Inject::CallPeople(id, people) => {
            events.send(Event::CallPeople { id, people }).await.ok()?;
        }
        Inject::Call(notice) => {
            if matches!(notice.state, CallState::Over | CallState::Missed | CallState::Failed) {
                server.lock().calls.remove(&notice.id);
            }
            events.send(Event::Call(notice)).await.ok()?;
        }
        Inject::Changes(changes) => {
            events.send(Event::Changes { changes, committed: None }).await.ok()?;
        }
        Inject::Contacts(contacts) => events.send(Event::Contacts(contacts)).await.ok()?,
        Inject::GroupNames(names) => events.send(Event::GroupNames(names)).await.ok()?,
        Inject::AvatarChanged(jid) => events.send(Event::AvatarChanged(jid)).await.ok()?,
        Inject::DropConnection => {
            server.lock().connected = false;
            events.send(Event::State(LinkState::Reconnecting { attempt: 1 })).await.ok()?;
            let latency = server.latency();
            sleep(latency * 2).await;
            events.send(Event::State(LinkState::Connecting)).await.ok()?;
            sleep(latency).await;
            go_online(server, events).await?;
        }
        Inject::Kill => return None,
        Inject::Panic => panic!("the mock backend was told to panic"),
        Inject::LogOut => {
            {
                let mut inner = server.lock();
                inner.linked = false;
                inner.connected = false;
            }
            events.send(Event::State(LinkState::LoggedOut)).await.ok()?;
            return Some(Flow::Stop);
        }
        Inject::ReadThrough(chat, through) => events.send(Event::ReadThrough { chat, through }).await.ok()?,
        Inject::Gone(chat, ids) => events.send(Event::Gone { chat, ids, committed: None }).await.ok()?,
        Inject::Typing(chat, who, name) => events.send(Event::Typing { chat, who, name }).await.ok()?,
        Inject::Unwanted(chats) => events.send(Event::Unwanted(chats)).await.ok()?,
        Inject::Scan => {}
    }
    Some(Flow::Continue)
}

/// How many messages a page of older history has.
const MOCK_PAGE: usize = 30;

/// The biggest sent file the mock server keeps to give back.
const KEEP_SENT_BYTES: u64 = 24 * 1024 * 1024;

fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// The server's answer to a change the account asks for one of its own messages.
fn own_change(server: &MockServer, chat: Jid, id: MessageId, change: Change) -> Event {
    let mut inner = server.lock();
    inner.changed.push((chat.clone(), id.clone(), change.clone()));
    if inner.fail_sends {
        Event::ChangeRefused { chat, id }
    } else {
        let change = MessageChange { chat, id, by: Jid::new(""), by_me: true, change };
        Event::Changes { changes: vec![change], committed: None }
    }
}

/// Lets an upload take its time, listening meanwhile for the user giving up
/// on it. Anything else that arrives is kept for afterwards, in order.
async fn upload_given_up(
    id: &MessageId,
    latency: Duration,
    commands: &mut mpsc::Receiver<Command>,
    waiting: &mut std::collections::VecDeque<Command>,
) -> bool {
    let done = sleep(latency);
    tokio::pin!(done);
    loop {
        tokio::select! {
            () = &mut done => return false,
            command = commands.recv() => match command {
                Some(Command::CancelSend { id: given_up }) if given_up == *id => return true,
                Some(other) => waiting.push_back(other),
                None => return false,
            },
        }
    }
}

/// The other side of a pretend call with pictures: it shows back what the camera sends,
/// and asks for a picture that stands alone when the decoder here asks it for one.
async fn mirror(video: crate::CallVideo, faces: Vec<Jid>) {
    loop {
        tokio::select! {
            unit = video.camera.recv() => {
                let Ok(crate::CameraUnit { data, format, .. }) = unit else {
                    return;
                };
                let whole = data.windows(5).any(|bytes| bytes[..4] == [0, 0, 0, 1] && matches!(bytes[4] & 0x1F, 5 | 7));
                // In a call of several people, everybody shows what the camera here sees.
                if faces.is_empty() {
                    if video.screen.send(crate::VideoUnit { data, format, whole, turns: 0, from: None }).await.is_err() {
                        return;
                    }
                } else {
                    for face in &faces {
                        let unit = crate::VideoUnit { data: data.clone(), format, whole, turns: 0, from: Some(face.clone()) };
                        if video.screen.send(unit).await.is_err() {
                            return;
                        }
                    }
                }
            }
            asked = video.ask.recv() => {
                if asked.is_err() || video.refresh.send(()).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// A step of a call the app answered or placed. The server does not keep who is on the
/// other side of one it did not start, so that one comes with nobody's address.
fn call_step(id: String, with: Option<Jid>, state: CallState) -> CallNotice {
    let from = with.unwrap_or_else(|| Jid::new("0@s.whatsapp.net"));
    CallNotice { id, from, video: false, group: false, state }
}

async fn on_command(
    server: &Arc<MockServer>,
    events: &mpsc::Sender<Event>,
    command: Command,
    commands: &mut mpsc::Receiver<Command>,
    waiting: &mut std::collections::VecDeque<Command>,
) -> Option<Flow> {
    // A status is an attachment to the status address, with the people it is for on the side.
    let command = match command {
        Command::PostStatus { id, media, to } => {
            if to.is_empty() {
                // Nobody would see it: refused, as the real one does.
                events.send(Event::Rejected { chat: Jid::new(Jid::STATUS), id }).await.ok()?;
                return Some(Flow::Continue);
            }
            server.lock().posted.push((id.clone(), to));
            Command::SendMedia { chat: Jid::new(Jid::STATUS), id, media }
        }
        Command::PostStatusText { id, text, background, link, to } => {
            if to.is_empty() {
                events.send(Event::Rejected { chat: Jid::new(Jid::STATUS), id }).await.ok()?;
                return Some(Flow::Continue);
            }
            {
                let mut inner = server.lock();
                inner.posted.push((id.clone(), to));
                inner.posted_texts.push((id.clone(), background, link));
            }
            Command::SendText { chat: Jid::new(Jid::STATUS), id, text, reply: None, link: None, bare_link: false }
        }
        Command::RevokeStatus { id, to } => {
            if to.is_empty() {
                events.send(Event::ChangeRefused { chat: Jid::new(Jid::STATUS), id }).await.ok()?;
                return Some(Flow::Continue);
            }
            server.lock().revoked_statuses.push((id.clone(), to));
            Command::Revoke { chat: Jid::new(Jid::STATUS), id }
        }
        other => other,
    };
    match command {
        Command::PostStatus { .. } | Command::PostStatusText { .. } | Command::RevokeStatus { .. } => {}
        Command::StatusAudience { reply } => {
            let _ = reply.send(server.lock().status_audience.clone());
        }
        Command::SendText { chat, id, text, reply, link, bare_link } => {
            let (fail, latency) = {
                let mut inner = server.lock();
                inner.send_order.push(id.clone());
                let answers_status = reply.as_ref().is_some_and(|reply| reply.from_status);
                let answers_in = reply.as_ref().and_then(|reply| reply.quote.origin.clone());
                let answers = reply.map(|reply| reply.quote.id);
                inner.sent.push(SentText {
                    chat: chat.clone(),
                    id: id.clone(),
                    text,
                    answers,
                    answers_status,
                    answers_in,
                    link,
                    bare_link,
                });
                (inner.fail_sends, inner.latency)
            };
            sleep(latency).await;
            let reply = if fail {
                Event::Rejected { chat, id }
            } else {
                Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: None, server_id: server.numbered() }
            };
            events.send(reply).await.ok()?;
        }
        Command::SendContact { chat, id, name, phone } => {
            let (fail, latency) = {
                let mut inner = server.lock();
                inner.send_order.push(id.clone());
                let text = zapspace_model::card_text(&name, &phone);
                inner.sent.push(SentText {
                    chat: chat.clone(),
                    id: id.clone(),
                    text,
                    answers: None,
                    answers_status: false,
                    answers_in: None,
                    link: None,
                    bare_link: false,
                });
                (inner.fail_sends, inner.latency)
            };
            sleep(latency).await;
            let reply = if fail {
                Event::Rejected { chat, id }
            } else {
                Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: None, server_id: server.numbered() }
            };
            events.send(reply).await.ok()?;
        }
        Command::Forward { chat, id, text, raw } => {
            let (fail, latency) = {
                let mut inner = server.lock();
                inner.send_order.push(id.clone());
                inner.forwarded.push((chat.clone(), id.clone(), text.clone()));
                (inner.fail_sends || (text.is_none() && raw.is_none()), inner.latency)
            };
            sleep(latency).await;
            let reply = if fail {
                Event::Rejected { chat, id }
            } else {
                Event::Accepted { chat, id, timestamp: Timestamp::now(), raw, server_id: server.numbered() }
            };
            events.send(reply).await.ok()?;
        }
        Command::SendMedia { chat, id, media } => {
            let file_len = std::fs::metadata(&media.path).ok().map(|meta| meta.len());
            let (fail, latency) = {
                let mut inner = server.lock();
                inner.send_order.push(id.clone());
                inner.sent_media.push(SentMedia {
                    chat: chat.clone(),
                    id: id.clone(),
                    kind: media.kind,
                    caption: media.caption.clone(),
                    info: media.info.clone(),
                    file_len,
                    sound_len: media.sound_path().and_then(|path| std::fs::metadata(path).ok()).map(|meta| meta.len()),
                    once: media.once,
                });
                (inner.fail_sends || file_len.is_none(), inner.latency)
            };
            // An upload says how far it is on the way.
            events.send(Event::Progress { chat: chat.clone(), id: id.clone(), percent: 50 }).await.ok()?;
            let given_up = upload_given_up(&id, latency, commands, waiting).await;
            let cancelled = server.lock().cancelled.remove(&id) || given_up;
            let reply = if fail || cancelled {
                Event::Rejected { chat, id }
            } else {
                // What a real backend keeps so the attachment can be downloaded again.
                let raw = format!("sent:{}", id.as_str()).into_bytes();
                // And what the server would give back for it (small files only: this is a mock).
                let keep = |path: &std::path::Path| {
                    std::fs::metadata(path).ok().filter(|meta| meta.len() <= KEEP_SENT_BYTES)?;
                    std::fs::read(path).ok()
                };
                if let Some(bytes) = keep(&media.path) {
                    server.lock().files.insert((raw.clone(), MediaPart::Main), bytes.into());
                }
                if let Some(bytes) = media.sound_path().as_deref().and_then(keep) {
                    server.lock().files.insert((raw.clone(), MediaPart::StickerSound), bytes.into());
                }
                let raw = Some(raw);
                Event::Accepted { chat, id, timestamp: Timestamp::now(), raw, server_id: server.numbered() }
            };
            events.send(reply).await.ok()?;
        }
        Command::Edit { chat, id, text } => {
            let reply = own_change(server, chat, id, Change::Edited(text));
            events.send(reply).await.ok()?;
        }
        Command::Revoke { chat, id } => {
            let reply = own_change(server, chat, id, Change::Revoked);
            events.send(reply).await.ok()?;
        }
        Command::Remove { chat, id, .. } => {
            let reply = own_change(server, chat, id, Change::Removed);
            events.send(reply).await.ok()?;
        }
        Command::React { chat, id, emoji, author: _ } => {
            let reply = own_change(server, chat, id, Change::Reacted(emoji));
            events.send(reply).await.ok()?;
        }
        Command::RejectCall { id } => {
            server.lock().refused_calls.push(id.clone());
            let over = CallNotice {
                id,
                from: Jid::new("0@s.whatsapp.net"),
                video: false,
                group: false,
                state: CallState::Over,
            };
            events.send(Event::Call(over)).await.ok()?;
        }
        Command::CallCamera { id, on } => {
            server.lock().camera_switches.push((id, on));
        }
        Command::AnswerCall { id, audio, video } => {
            if let Some(video) = video {
                server.lock().video_calls.push(id.clone());
                tokio::spawn(mirror(video, Vec::new()));
            }
            let state = {
                let mut inner = server.lock();
                inner.answered_calls.push(id.clone());
                if inner.fail_sends {
                    CallState::Failed
                } else {
                    inner.calls.insert(id.clone(), audio);
                    CallState::Live
                }
            };
            events.send(Event::Call(call_step(id, None, state))).await.ok()?;
        }
        Command::PlaceCall { to, audio, video } => {
            // Called as a group, everybody in it is rung: a call of several people.
            let people: Vec<crate::CallPerson> = if to.is_group() {
                let members = server.lock().members.get(&to).cloned().unwrap_or_default();
                members
                    .into_iter()
                    .map(|member| crate::CallPerson { who: member.jid.clone(), wire: member.jid, there: false })
                    .collect()
            } else {
                Vec::new()
            };
            let (id, state, answer_after) = {
                let mut inner = server.lock();
                let id = format!("mock-call-{}", inner.placed_calls.len() + 1);
                if let Some(video) = video {
                    inner.video_calls.push(id.clone());
                    // The first few of those who answer do it with pictures.
                    let answer = people.len().saturating_sub(1).clamp(1, 3);
                    tokio::spawn(mirror(video, people.iter().take(answer).map(|person| person.wire.clone()).collect()));
                }
                inner.placed_calls.push((to.clone(), id.clone()));
                if inner.fail_sends {
                    (id, CallState::Failed, None)
                } else {
                    inner.calls.insert(id.clone(), audio);
                    (id, CallState::Calling, inner.answer_after)
                }
            };
            events.send(Event::Call(call_step(id.clone(), Some(to.clone()), state))).await.ok()?;
            if !people.is_empty() && state == CallState::Calling {
                events.send(Event::CallPeople { id: id.clone(), people: people.clone() }).await.ok()?;
            }
            if let Some(after) = answer_after {
                let (server, events) = (server.clone(), events.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    if server.lock().calls.contains_key(&id) {
                        let _ = events.send(Event::Call(call_step(id.clone(), Some(to), CallState::Live))).await;
                        if !people.is_empty() {
                            // All but the last one answer.
                            let last = people.len() - 1;
                            let people = people
                                .into_iter()
                                .enumerate()
                                .map(|(index, person)| crate::CallPerson { there: index < last.max(1), ..person })
                                .collect();
                            let _ = events.send(Event::CallPeople { id, people }).await;
                        }
                    }
                });
            }
        }
        Command::HangUp { id } => {
            let was = {
                let mut inner = server.lock();
                inner.hung_up_calls.push(id.clone());
                inner.calls.remove(&id).is_some()
            };
            if was {
                events.send(Event::Call(call_step(id, None, CallState::Over))).await.ok()?;
            }
        }
        Command::MuteCall { id, muted } => server.lock().muted_calls.push((id, muted)),
        Command::SetChat { meta, reply } => {
            let taken = !server.lock().fail_sends;
            if taken {
                events.send(Event::Chats(vec![meta])).await.ok()?;
            }
            let _ = reply.send(taken);
        }
        Command::SaveFolder { id, name, chat, reply } => {
            let folders = change_folders(server, |folders| match id {
                Some(id) => {
                    folders.iter_mut().find(|folder| folder.id == id).map(|folder| folder.name = name).is_some()
                }
                None => {
                    let next = folders.iter().filter_map(|folder| folder.id.parse::<u32>().ok()).max().unwrap_or(1) + 1;
                    let mut folder = Folder::new(next.to_string(), name);
                    folder.chats.extend(chat);
                    folders.push(folder);
                    true
                }
            });
            answer_folders(events, reply, folders).await?;
        }
        Command::DeleteFolder { id, reply } => {
            let folders = change_folders(server, |folders| {
                let before = folders.len();
                folders.retain(|folder| folder.id != id);
                folders.len() < before
            });
            answer_folders(events, reply, folders).await?;
        }
        Command::FolderChat { id, chat, inside, reply } => {
            let folders = change_folders(server, |folders| {
                let Some(folder) = folders.iter_mut().find(|folder| folder.id == id) else {
                    return false;
                };
                folder.chats.retain(|held| *held != chat);
                folder.left_out.retain(|out| *out != chat);
                if inside {
                    folder.chats.push(chat);
                } else if folder.rules != FolderRules::NONE {
                    folder.left_out.push(chat);
                }
                true
            });
            answer_folders(events, reply, folders).await?;
        }
        Command::DeleteChat { chat, last, reply } => {
            let taken = {
                let mut inner = server.lock();
                if !inner.fail_sends {
                    inner.deleted_chats.push((chat, last));
                }
                !inner.fail_sends
            };
            let _ = reply.send(taken);
        }
        Command::EndGroup { chat, last, reply } => {
            let end = {
                let mut inner = server.lock();
                if inner.fail_sends {
                    crate::GroupEnd::default()
                } else {
                    let closed = inner.admin_of.contains(&chat);
                    if closed {
                        inner.members.remove(&chat);
                    }
                    inner.ended_groups.push((chat.clone(), closed));
                    inner.deleted_chats.push((chat, last));
                    crate::GroupEnd { left: true, closed, deleted_everywhere: true }
                }
            };
            let _ = reply.send(end);
        }
        Command::Settings { reply } => {
            let inner = server.lock();
            let _ = reply.send(if inner.fail_sends { Err(()) } else { Ok(inner.settings.clone()) });
        }
        Command::ChangeSetting { change, reply } => {
            let mut inner = server.lock();
            let taken = !inner.fail_sends && change_setting(&mut inner.settings, change);
            let _ = reply.send(taken);
        }
        Command::GroupMembers { chat, reply } => {
            let inner = server.lock();
            let answer = if inner.fail_sends {
                Err(())
            } else {
                Ok(crate::GroupInfo {
                    members: inner.members.get(&chat).cloned().unwrap_or_default(),
                    description: inner.descriptions.get(&chat).cloned(),
                    locked: false,
                    admins_add: true,
                })
            };
            let _ = reply.send(answer);
        }
        Command::Catalog { reply } => {
            let inner = server.lock();
            let _ = reply.send(match &inner.catalog {
                _ if inner.fail_sends => Err(crate::CatalogRefusal::Failed),
                Some(items) => Ok(items.clone()),
                None => Err(crate::CatalogRefusal::NotAllowed),
            });
        }
        Command::ChangeGroup { chat, change, reply } => {
            let (done, renamed) = {
                let mut inner = server.lock();
                change_group(&mut inner, &chat, change)
            };
            if let Some(name) = renamed {
                events.send(Event::GroupNames(vec![(chat, name)])).await.ok()?;
            }
            let _ = reply.send(done);
        }
        Command::FindNumber { phone, reply } => {
            let inner = server.lock();
            let answer = if inner.fail_sends {
                Err(())
            } else if inner.no_such_numbers.contains(&phone) {
                Ok(None)
            } else {
                Ok(Some(Jid::new(format!("{phone}@s.whatsapp.net"))))
            };
            let _ = reply.send(answer);
        }
        // Heard outside an upload, this is about something that has not started yet.
        Command::CancelSend { id } => {
            server.lock().cancelled.insert(id);
        }
        Command::ResolveNumbers { jids } => {
            let contacts: Vec<ContactInfo> = {
                let inner = server.lock();
                jids.into_iter()
                    .filter_map(|jid| {
                        let phone = inner.numbers.get(&jid).cloned()?;
                        Some(ContactInfo { phone: Some(phone), ..ContactInfo::new(jid) })
                    })
                    .collect()
            };
            if !contacts.is_empty() {
                events.send(Event::Contacts(contacts)).await.ok()?;
            }
        }
        // The pretend server has no companies.
        Command::NameBusinesses { .. } => {}
        Command::GroupNames => {
            let (names, communities) = {
                let mut inner = server.lock();
                inner.group_names_asks += 1;
                if inner.fail_sends {
                    (Vec::new(), None)
                } else {
                    (inner.group_names.clone(), Some(inner.communities.clone()))
                }
            };
            if !names.is_empty() {
                events.send(Event::GroupNames(names)).await.ok()?;
            }
            if let Some(communities) = communities {
                events.send(Event::Communities(communities)).await.ok()?;
            }
        }
        Command::CallLog => {
            let calls = server.lock().call_log.clone();
            if !calls.is_empty() {
                events.send(Event::CallLog(calls)).await.ok()?;
            }
        }
        Command::SyncAddressBook => {
            let contacts = {
                let mut inner = server.lock();
                inner.address_book_asks += 1;
                inner.address_book.clone()
            };
            if !contacts.is_empty() {
                events.send(Event::Contacts(contacts)).await.ok()?;
            }
        }
        Command::FetchAvatar { jid, reply } => {
            let (picture, latency) = {
                let mut inner = server.lock();
                inner.avatar_asks.push(jid.clone());
                (inner.avatars.get(&jid).map(|bytes| bytes.to_vec()), inner.latency)
            };
            sleep(latency).await;
            let _ = reply.send(Ok(picture));
        }
        Command::Fetch { raw, part, into, reply, of: _ } => {
            let (file, latency) = {
                let mut inner = server.lock();
                inner.fetched.push((raw.clone(), part));
                (inner.files.get(&(raw, part)).cloned(), inner.latency)
            };
            sleep(latency).await;
            let outcome = match file {
                None => Err(FetchError::Gone),
                Some(bytes) => write_private(&into, &bytes).map_err(|_| FetchError::Failed),
            };
            let _ = reply.send(outcome);
        }
        Command::MarkRead { chat, messages } => {
            let ids = messages.into_iter().map(|target| target.id).collect();
            server.lock().read.push((chat, ids));
        }
        Command::OpenedOnce { chat, message } => server.lock().opened_once.push((chat, message.id)),
        Command::SetPresence { online } => server.lock().presence.push(online),
        // Nothing is being asked: the account is in.
        Command::Login(input) => server.lock().login_inputs.push(input),
        Command::History { chat, before, reply } => {
            let (page, more, latency) = {
                let mut inner = server.lock();
                inner.history_asks.push((chat.clone(), before.clone()));
                let latency = inner.latency;
                let kept = inner.older.entry(chat.clone()).or_default();
                // What is left is what is older than everything given so far.
                let from = kept.len().saturating_sub(MOCK_PAGE);
                let page: Vec<Message> = kept.drain(from..).collect();
                (page, !kept.is_empty(), latency)
            };
            sleep(latency).await;
            if server.lock().fail_sends {
                let _ = reply.send(Err(()));
            } else if page.is_empty() {
                let _ = reply.send(Ok(more));
            } else {
                // The answer waits until the page is stored: whoever hears it finds the messages.
                let (committed, stored) = Committed::channel();
                let event = Event::Messages { origin: Origin::History, messages: page, committed: Some(committed) };
                events.send(event).await.ok()?;
                tokio::spawn(async move {
                    let _ = reply.send(stored.await.map(|()| more).map_err(|_| ()));
                });
            }
        }
        Command::Typing { chat } => server.lock().typing.push(chat),
        Command::FindHandle { handle, reply } => {
            let (found, fail) = {
                let inner = server.lock();
                (inner.handles.get(&handle.trim_start_matches('@').to_lowercase()).cloned(), inner.fail_sends)
            };
            let _ = reply.send(if fail { Err(()) } else { Ok(found) });
        }
        Command::Join { chat, reply } => {
            let fail = {
                let mut inner = server.lock();
                if !inner.fail_sends {
                    inner.joined.push(chat.clone());
                }
                inner.fail_sends
            };
            if !fail {
                let flags = if chat.is_channel() { ChatFlags::READ_ONLY } else { ChatFlags::NONE };
                events.send(Event::Chats(vec![ChatMeta { flags: Some(flags), ..ChatMeta::new(chat) }])).await.ok()?;
            }
            let _ = reply.send(!fail);
        }
        Command::PressButton { chat, id, data, reply } => {
            let (answer, change, latency) = {
                let mut inner = server.lock();
                inner.pressed.push((chat.clone(), id.clone(), data));
                let answer = if inner.fail_sends { Err(()) } else { Ok(inner.button_answer.clone()) };
                (answer, inner.on_press.clone(), inner.latency)
            };
            sleep(latency).await;
            if let (Ok(_), Some(change)) = (&answer, change) {
                let change = MessageChange { chat: chat.clone(), id, by: chat, by_me: false, change };
                events.send(Event::Changes { changes: vec![change], committed: None }).await.ok()?;
            }
            let _ = reply.send(answer);
        }
        Command::BotCommands { chat, reply } => {
            let inner = server.lock();
            let _ = reply.send(if inner.fail_sends {
                Err(())
            } else {
                Ok(inner.bot_commands.get(&chat).cloned().unwrap_or_default())
            });
        }
        Command::Sponsored { chat, reply } => {
            let inner = server.lock();
            let _ = reply.send(if inner.fail_sends {
                Err(())
            } else {
                Ok(inner.sponsored.get(&chat).cloned().unwrap_or_default())
            });
        }
        // The pretend service makes no page of an address, and keeps no picture apart.
        command @ (Command::LinkPage { .. } | Command::LinkPicture { .. }) => command.not_here(),
        Command::SponsoredSeen { token, .. } => server.lock().sponsored_seen.push(token),
        Command::SponsoredClicked { token, .. } => server.lock().sponsored_clicked.push(token),
        Command::Logout => {
            {
                let mut inner = server.lock();
                inner.logouts += 1;
                inner.linked = false;
                inner.connected = false;
            }
            events.send(Event::State(LinkState::LoggedOut)).await.ok()?;
            return Some(Flow::Stop);
        }
        Command::Shutdown => return Some(Flow::Stop),
    }
    Some(Flow::Continue)
}

// ---------------------------------------------------------------------------
// Fake traffic, for the demo and for load tests.
// ---------------------------------------------------------------------------

const PHRASES: &[&str] = &[
    "Bom dia! Conseguiu ver o orçamento que mandei?",
    "Pode me ligar quando tiver um minuto?",
    "Fechado, então combinamos assim.",
    "Reunião remarcada para amanhã às 10h.",
    "Obrigado pelo retorno rápido!",
    "Não consegui abrir o arquivo, pode reenviar?",
    "Vamos almoçar hoje?",
    "O pagamento caiu agora há pouco.",
    "Preciso de uma ajuda com a proposta comercial.",
    "Ótimo, aguardo a confirmação.",
    "Chego em 15 minutos, pode ser?",
    "Já atualizei o contrato com as mudanças que pediu.",
    "Tudo certo por aqui, e com você?",
    "Mandei o endereço no outro grupo.",
    "Qual o prazo de entrega para a próxima semana?",
];

/// One fake message from `contact` to the account, `age` old.
pub fn fake_incoming(contact: &Jid, name: &str, age: Duration) -> Message {
    let text = PHRASES[fastrand::usize(..PHRASES.len())];
    Message {
        id: MessageId::generate(),
        chat: contact.clone(),
        sender: contact.clone(),
        sender_name: Some(name.to_owned()),
        from_me: false,
        timestamp: Timestamp::from_millis(Timestamp::now().as_millis() - age.as_millis() as i64),
        kind: MessageKind::Text,
        text: Some(text.to_owned()),
        status: DeliveryStatus::Delivered,
        edited: false,
        forwarded: false,
        media: None,
        raw: None,
        quote: None,
        extra: None,
    }
}

/// `count` old messages spread over the last `days` days, alternating between
/// the contact and the account owner, newest last.
/// What a number that was never set up looks like: open to everybody, nobody blocked.
fn starting_settings() -> crate::AccountSettings {
    use crate::{PrivacyKind, PrivacyRule};
    crate::AccountSettings {
        name: Some("Conta de teste".to_owned()),
        about: Some("Disponível".to_owned()),
        privacy: PrivacyKind::ALL.into_iter().map(|kind| (kind, PrivacyRule::Everyone)).collect(),
        blocked: Vec::new(),
    }
}

/// Does to the settings what the server would. A rule the kind does not have, an empty
/// name and a group are refused.
/// Changes a group of the pretend server as the real one would: who is in it is for who
/// runs it to say. A new name comes back, to be told.
fn change_group(
    inner: &mut Inner,
    chat: &Jid,
    change: crate::GroupChange,
) -> (Result<(), crate::GroupRefusal>, Option<String>) {
    use crate::{GroupChange, GroupRefusal};
    if inner.fail_sends {
        return (Err(GroupRefusal::Failed), None);
    }
    let admin = inner.admin_of.contains(chat);
    let member = |jid: Jid| crate::GroupMember {
        phone: jid.as_str().ends_with("@s.whatsapp.net").then(|| jid.user().to_owned()),
        jid,
        hushed: false,
        admin: false,
        own: false,
    };
    match change {
        GroupChange::Name(name) => {
            let name = name.trim().to_owned();
            if name.is_empty() {
                return (Err(GroupRefusal::Failed), None);
            }
            inner.group_names.retain(|(jid, _)| jid != chat);
            inner.group_names.push((chat.clone(), name.clone()));
            (Ok(()), Some(name))
        }
        GroupChange::Description(text) => {
            match text.trim() {
                "" => inner.descriptions.remove(chat),
                text => inner.descriptions.insert(chat.clone(), text.to_owned()),
            };
            (Ok(()), None)
        }
        GroupChange::Add(_) | GroupChange::AddNumber(_) | GroupChange::Remove(_) if !admin => {
            (Err(GroupRefusal::NotAllowed), None)
        }
        GroupChange::Add(people) => {
            if people.iter().any(|person| inner.private_people.contains(person)) {
                return (Err(GroupRefusal::Private), None);
            }
            let members = inner.members.entry(chat.clone()).or_default();
            for person in people {
                if !members.iter().any(|known| known.jid == person) {
                    members.push(member(person));
                }
            }
            (Ok(()), None)
        }
        GroupChange::AddNumber(phone) => {
            if inner.no_such_numbers.contains(&phone) {
                return (Err(GroupRefusal::NoSuchNumber), None);
            }
            let person = Jid::new(format!("{phone}@s.whatsapp.net"));
            let members = inner.members.entry(chat.clone()).or_default();
            if !members.iter().any(|known| known.jid == person) {
                members.push(member(person));
            }
            (Ok(()), None)
        }
        GroupChange::Remove(people) => {
            if let Some(members) = inner.members.get_mut(chat) {
                members.retain(|known| !people.contains(&known.jid));
            }
            (Ok(()), None)
        }
    }
}

fn change_setting(settings: &mut crate::AccountSettings, change: crate::SettingChange) -> bool {
    use crate::SettingChange;
    match change {
        SettingChange::Privacy(kind, rule) => {
            if !kind.choices().contains(&rule) {
                return false;
            }
            match settings.privacy.iter_mut().find(|(known, _)| *known == kind) {
                Some(entry) => entry.1 = rule,
                None => settings.privacy.push((kind, rule)),
            }
        }
        SettingChange::Name(name) => {
            if name.trim().is_empty() {
                return false;
            }
            settings.name = Some(name.trim().to_owned());
        }
        SettingChange::About(about) => settings.about = Some(about.trim().to_owned()),
        SettingChange::Block(jid) => {
            if jid.is_group() {
                return false;
            }
            if !settings.blocked.iter().any(|blocked| blocked.jid == jid) {
                let phone = jid.as_str().ends_with("@s.whatsapp.net").then(|| jid.user().to_owned());
                settings.blocked.push(crate::Blocked { jid, phone });
            }
        }
        SettingChange::Unblock(jid) => settings.blocked.retain(|blocked| blocked.jid != jid),
    }
    true
}

pub fn fake_history(contact: &Jid, name: &str, count: usize, days: u64) -> Vec<Message> {
    let span = Duration::from_secs(days * 86_400);
    let mut history: Vec<Message> = Vec::with_capacity(count);
    for index in 0..count {
        let age = span.mul_f64(1.0 - (index as f64 + 1.0) / (count as f64 + 1.0));
        let mut message = fake_incoming(contact, name, age);
        if index % 3 == 2 {
            message.from_me = true;
            message.sender_name = None;
            message.status = DeliveryStatus::Read;
        }
        // Now and then one answers the one before it.
        if index % 7 == 5 {
            message.quote = history.last().map(zapspace_model::Quote::of);
        }
        history.push(message);
    }
    history
}

/// Delivers a fake message from a random contact every `every`, until the
/// returned task is aborted.
pub fn spawn_chatter(server: Arc<MockServer>, contacts: Vec<(Jid, String)>, every: Duration) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            sleep(every).await;
            let (jid, name) = &contacts[fastrand::usize(..contacts.len())];
            server.deliver(vec![fake_incoming(jid, name, Duration::ZERO)]);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;
    use zapspace_model::ReadTarget;

    const ALICE: &str = "5511911112222@s.whatsapp.net";

    fn context(id: AccountId) -> AccountContext {
        AccountContext {
            id,
            dirs: zapspace_model::AccountDirs::new(std::env::temp_dir().join("zapspace-mock-unused")),
            device_key: zapspace_model::SecretKey::from_bytes([1; 32]),
            pair_phone: None,
            credential: None,
        }
    }

    async fn next(session: &mut Session) -> Event {
        timeout(Duration::from_secs(5), session.events.recv())
            .await
            .expect("no event within 5 s")
            .expect("event channel closed")
    }

    async fn until_state(session: &mut Session, wanted: impl Fn(&LinkState) -> bool) -> LinkState {
        loop {
            if let Event::State(state) = next(session).await
                && wanted(&state)
            {
                return state;
            }
        }
    }

    fn incoming(id: &str) -> Message {
        let mut message = fake_incoming(&Jid::new(ALICE), "Alice", Duration::ZERO);
        message.id = MessageId::new(id);
        message
    }

    #[tokio::test]
    async fn an_unlinked_account_shows_a_qr_and_goes_online_after_the_scan() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(1);
        let server = backend.server(id);
        server.set_profile("5511999990001", "Empresa");
        server.queue_history(vec![incoming("H1"), incoming("H2")]);

        let mut session = backend.start(context(id));
        let pairing = until_state(&mut session, |s| matches!(s, LinkState::Pairing(_))).await;
        assert!(matches!(pairing, LinkState::Pairing(PairingPrompt::Qr(_))));
        assert!(!server.is_linked());

        server.scan();
        until_state(&mut session, LinkState::is_online).await;
        assert!(server.is_linked());
        match next(&mut session).await {
            Event::Messages { origin: Origin::History, messages, .. } => assert_eq!(messages.len(), 2),
            other => panic!("expected the history, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_linked_account_goes_straight_online() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(2);
        backend.server(id).set_linked(true);
        let mut session = backend.start(context(id));
        until_state(&mut session, LinkState::is_online).await;
        assert_eq!(backend.server(id).starts(), 1);
    }

    #[tokio::test]
    async fn a_chat_read_on_the_phone_while_away_is_told_before_its_messages() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(30);
        let server = backend.server(id);
        server.set_linked(true);
        server.deliver(vec![incoming("W1")]);
        server.read_on_phone(&Jid::new(ALICE));

        let mut session = backend.start(context(id));
        until_state(&mut session, LinkState::is_online).await;
        match next(&mut session).await {
            Event::Chats(metas) => {
                assert_eq!(metas[0].jid.as_str(), ALICE);
                assert!(metas[0].read_until.is_some() && metas[0].unread.is_none());
            }
            other => panic!("expected the news of the reading, got {other:?}"),
        }
        assert!(matches!(next(&mut session).await, Event::Messages { origin: Origin::Offline, .. }));

        // With a session connected it is told at once.
        server.read_on_phone(&Jid::new(ALICE));
        assert!(matches!(next(&mut session).await, Event::Chats(metas) if metas[0].read_until.is_some()));
    }

    #[tokio::test]
    async fn messages_sent_while_nobody_is_connected_arrive_as_offline_messages() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(3);
        let server = backend.server(id);
        server.set_linked(true);
        server.deliver(vec![incoming("W1")]);

        let mut session = backend.start(context(id));
        until_state(&mut session, LinkState::is_online).await;
        match next(&mut session).await {
            Event::Messages { origin: Origin::Offline, messages, .. } => assert_eq!(messages[0].id.as_str(), "W1"),
            other => panic!("expected offline messages, got {other:?}"),
        }

        server.deliver(vec![incoming("L1")]);
        match next(&mut session).await {
            Event::Messages { origin: Origin::Live, messages, .. } => assert_eq!(messages[0].id.as_str(), "L1"),
            other => panic!("expected a live message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn what_the_app_confirms_is_not_sent_again_and_what_it_does_not_is() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(30);
        let server = backend.server(id);
        server.set_linked(true);

        let mut session = backend.start(context(id));
        until_state(&mut session, LinkState::is_online).await;

        server.deliver(vec![incoming("KEEP")]);
        match next(&mut session).await {
            Event::Messages { committed: Some(committed), .. } => committed.confirm(),
            other => panic!("expected a live message to confirm, got {other:?}"),
        }
        server.deliver(vec![incoming("LOST")]);
        match next(&mut session).await {
            Event::Messages { committed: Some(committed), messages, .. } => {
                assert_eq!(messages[0].id.as_str(), "LOST");
                drop(committed); // the app failed to store it
            }
            other => panic!("expected a live message, got {other:?}"),
        }

        // Only the lost one comes again, as an offline message, after a reconnection.
        server.drop_connection();
        until_state(&mut session, LinkState::is_online).await;
        match next(&mut session).await {
            Event::Messages { origin: Origin::Offline, messages, committed: Some(committed) } => {
                let ids: Vec<_> = messages.iter().map(|m| m.id.as_str().to_owned()).collect();
                assert_eq!(ids, ["LOST"]);
                committed.confirm();
            }
            other => panic!("expected the lost message again, got {other:?}"),
        }
        timeout(Duration::from_secs(5), async {
            while server.confirmed() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("both confirmations are counted");
        assert_eq!(server.confirmed(), 2);
    }

    #[tokio::test]
    async fn a_dropped_connection_comes_back_by_itself_and_replays_what_it_missed() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(4);
        let server = backend.server(id);
        server.set_linked(true);
        let mut session = backend.start(context(id));
        until_state(&mut session, LinkState::is_online).await;

        server.drop_connection();
        until_state(&mut session, |s| matches!(s, LinkState::Reconnecting { .. })).await;
        server.deliver(vec![incoming("M1")]);
        until_state(&mut session, LinkState::is_online).await;
        match next(&mut session).await {
            Event::Messages { origin: Origin::Offline, messages, .. } => assert_eq!(messages[0].id.as_str(), "M1"),
            other => panic!("expected offline messages, got {other:?}"),
        }
        assert_eq!(server.starts(), 1, "the same session reconnected");
    }

    #[tokio::test]
    async fn sends_are_accepted_or_rejected_and_recorded() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(5);
        let server = backend.server(id);
        server.set_linked(true);
        let mut session = backend.start(context(id));
        until_state(&mut session, LinkState::is_online).await;

        let (chat, first) = (Jid::new(ALICE), MessageId::generate());
        session
            .commands
            .send(Command::SendText {
                chat: chat.clone(),
                id: first.clone(),
                text: "oi".into(),
                reply: None,
                link: None,
                bare_link: false,
            })
            .await
            .unwrap();
        assert!(matches!(next(&mut session).await, Event::Accepted { id, .. } if id == first));

        server.fail_sends(true);
        let second = MessageId::generate();
        session
            .commands
            .send(Command::SendText {
                chat,
                id: second.clone(),
                text: "oi?".into(),
                reply: None,
                link: None,
                bare_link: false,
            })
            .await
            .unwrap();
        assert!(matches!(next(&mut session).await, Event::Rejected { id, .. } if id == second));
        assert_eq!(server.sent().len(), 2);
    }

    #[tokio::test]
    async fn presence_and_read_marks_are_recorded() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(6);
        let server = backend.server(id);
        server.set_linked(true);
        let mut session = backend.start(context(id));
        until_state(&mut session, LinkState::is_online).await;

        session.commands.send(Command::SetPresence { online: true }).await.unwrap();
        session.commands.send(Command::SetPresence { online: false }).await.unwrap();
        let ids = vec![MessageId::new("X")];
        let messages = vec![ReadTarget { id: MessageId::new("X"), sender: Jid::new(ALICE) }];
        session.commands.send(Command::MarkRead { chat: Jid::new(ALICE), messages }).await.unwrap();
        session.commands.send(Command::Shutdown).await.unwrap();
        timeout(Duration::from_secs(5), session.task).await.unwrap().unwrap();

        assert_eq!(server.presence_log(), [true, false]);
        assert_eq!(server.read_log(), [(Jid::new(ALICE), ids)]);
    }

    #[tokio::test]
    async fn shutdown_ends_the_task_cleanly_and_kill_and_panic_do_not() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(7);
        let server = backend.server(id);
        server.set_linked(true);

        let mut clean = backend.start(context(id));
        until_state(&mut clean, LinkState::is_online).await;
        clean.commands.send(Command::Shutdown).await.unwrap();
        assert!(timeout(Duration::from_secs(5), clean.task).await.unwrap().is_ok());

        let mut killed = backend.start(context(id));
        until_state(&mut killed, LinkState::is_online).await;
        server.kill();
        assert!(timeout(Duration::from_secs(5), killed.task).await.unwrap().is_ok());
        assert!(killed.events.recv().await.is_none(), "events end with the task");

        let mut panicking = backend.start(context(id));
        until_state(&mut panicking, LinkState::is_online).await;
        server.panic();
        let outcome = timeout(Duration::from_secs(5), panicking.task).await.unwrap();
        assert!(outcome.unwrap_err().is_panic());

        // A dead session no longer counts as connected: new messages wait.
        server.deliver(vec![incoming("Z")]);
        assert_eq!(server.starts(), 3);
    }

    #[tokio::test]
    async fn unlinking_from_the_phone_or_the_app_ends_in_logged_out() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(8);
        let server = backend.server(id);
        server.set_linked(true);

        let mut from_phone = backend.start(context(id));
        until_state(&mut from_phone, LinkState::is_online).await;
        server.log_out();
        until_state(&mut from_phone, |s| *s == LinkState::LoggedOut).await;
        assert!(!server.is_linked());

        server.set_linked(true);
        let mut from_app = backend.start(context(id));
        until_state(&mut from_app, LinkState::is_online).await;
        from_app.commands.send(Command::Logout).await.unwrap();
        until_state(&mut from_app, |s| *s == LinkState::LoggedOut).await;
        assert_eq!(server.logouts(), 1);
    }

    #[tokio::test]
    async fn a_refused_connection_ends_the_task() {
        let backend = MockBackend::new();
        let id = AccountId::from_u128(9);
        let server = backend.server(id);
        server.set_linked(true);
        server.refuse_connections(true);
        let session = backend.start(context(id));
        assert!(timeout(Duration::from_secs(5), session.task).await.unwrap().is_ok());
    }

    #[test]
    fn fake_history_is_ordered_and_mixed() {
        let history = fake_history(&Jid::new(ALICE), "Alice", 30, 10);
        assert_eq!(history.len(), 30);
        assert!(history.windows(2).all(|w| w[0].timestamp <= w[1].timestamp));
        assert_eq!(history.iter().filter(|m| m.from_me).count(), 10);
    }
}
