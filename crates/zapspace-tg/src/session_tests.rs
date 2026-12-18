//! A whole connection of an account, against a line that answers what the test says.

use std::sync::Arc;
use std::time::Duration;

use grammers_client::session::Session as _;
use grammers_client::session::types::{PeerAuth, PeerInfo};
use grammers_client::{InvocationError, tl};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zapspace_model::{
    AccountDirs, AccountId, Change, ChatFlags, ChatMeta, DeliveryStatus, FetchError, Jid, LinkPreview, LinkState,
    LoginInput, LoginProblem, LoginStep, MediaInfo, MediaPart, Message, MessageId, MessageKind, Origin, OutgoingMedia,
    PairingPrompt, Quote, ReadTarget, Secret, SecretKey, Timestamp,
};
use zapspace_wa::{AccountContext, Command, Committed, Event, FetchOf, Reply, SendRefusal};

use crate::fixtures;
use crate::media::{FileRef, Note};
use crate::send::random_id;
use crate::session::{self, Ctx, Shared};
use crate::store::{AppKeys, Store};
use crate::sync;
use crate::wire::testing::{Fake, rpc};

pub(crate) const ME: i64 = 1;
pub(crate) const ANA: i64 = 5;
const BOT: i64 = 8;
pub(crate) const GROUP: i64 = 3;
pub(crate) const NEWS: i64 = 10;
const CLASS: i64 = 11;
const KEY: [u8; 32] = [7; 32];
pub(crate) const HASH: &str = "0123456789abcdef0123456789abcdef";

pub(crate) fn ana() -> Jid {
    Jid::tg_user(ANA)
}

pub(crate) fn news() -> Jid {
    Jid::tg_channel(NEWS)
}

pub(crate) fn people() -> Vec<tl::enums::User> {
    vec![fixtures::me(ME).into(), fixtures::user(ANA, "Ana").into()]
}

fn places() -> Vec<tl::enums::Chat> {
    vec![
        fixtures::channel(NEWS, "Notícias", true).into(),
        fixtures::channel(CLASS, "Turma", false).into(),
        fixtures::group(GROUP, "Família").into(),
    ]
}

pub(crate) fn from_ana(id: i32, text: &str) -> tl::types::Message {
    fixtures::message(id, fixtures::peer_user(ANA), text)
}

pub(crate) fn new_message(message: tl::types::Message) -> tl::enums::Update {
    tl::types::UpdateNewMessage { message: message.into(), pts: 0, pts_count: 1 }.into()
}

/// The list of chats the account has: Ana with two unread, a channel, a group.
fn chats_page() -> tl::enums::messages::Dialogs {
    let with_ana = tl::types::Dialog {
        unread_count: 2,
        read_inbox_max_id: 8,
        read_outbox_max_id: 9,
        ..fixtures::dialog(fixtures::peer_user(ANA), 10)
    };
    let channel = tl::types::Dialog { pinned: true, ..fixtures::dialog(fixtures::peer_channel(NEWS), 100) };
    let group = tl::types::Dialog {
        notify_settings: fixtures::notify(Some(i32::MAX)),
        ..fixtures::dialog(fixtures::peer_chat(GROUP), 20)
    };
    let in_group = tl::types::Message {
        from_id: Some(fixtures::peer_user(ANA)),
        ..fixtures::message(20, fixtures::peer_chat(GROUP), "bom dia")
    };
    let mine = tl::types::Message { out: true, ..from_ana(9, "tudo bem?") };
    tl::types::messages::Dialogs {
        dialogs: vec![with_ana.into(), channel.into(), group.into()],
        messages: vec![
            from_ana(10, "oi").into(),
            fixtures::message(100, fixtures::peer_channel(NEWS), "novidade").into(),
            in_group.into(),
            mine.into(),
        ],
        chats: places(),
        users: people(),
    }
    .into()
}

fn no_chats() -> tl::enums::messages::Dialogs {
    tl::types::messages::Dialogs { dialogs: Vec::new(), messages: Vec::new(), chats: Vec::new(), users: Vec::new() }
        .into()
}

/// A line that answers as the service does to an account that is in.
pub(crate) fn line() -> Arc<Fake> {
    let wire = Fake::new();
    wire.on(|_: &tl::functions::users::GetUsers| Ok(vec![fixtures::me(ME).into()]));
    wire.on(|_: &tl::functions::updates::GetState| Ok(fixtures::state()));
    wire.on(|request: &tl::functions::messages::GetDialogs| {
        Ok(if request.folder_id == Some(0) { chats_page() } else { no_chats() })
    });
    wire.on(|_: &tl::functions::account::UpdateStatus| Ok(true));
    wire
}

struct Folder {
    dir: tempfile::TempDir,
}

impl Folder {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    fn dirs(&self) -> AccountDirs {
        let dirs = AccountDirs::new(self.dir.path().to_owned());
        dirs.ensure().unwrap();
        dirs
    }

    fn store(&self) -> Store {
        Store::open(&self.dirs().device_db(), &KEY).unwrap()
    }

    /// As a run that ended with the account in left it.
    async fn signed_in(self) -> Self {
        let store = self.store();
        let me = PeerInfo::User { id: ME, auth: Some(PeerAuth::from_hash(7)), bot: Some(false), is_self: Some(true) };
        store.cache_peer(me).await.unwrap();
        store.set_app_keys(&AppKeys::parse(&format!("12345:{HASH}")).unwrap()).unwrap();
        self
    }

    fn context(&self, credential: Option<&str>) -> AccountContext {
        AccountContext {
            id: AccountId::from_u128(1),
            dirs: self.dirs(),
            device_key: SecretKey::from_bytes(KEY),
            pair_phone: None,
            credential: credential.map(Secret::new),
        }
    }
}

struct Run {
    wire: Arc<Fake>,
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    task: JoinHandle<()>,
    folder: Folder,
}

fn start_with(folder: Folder, wire: Arc<Fake>, shared: Arc<Shared>, credential: Option<&str>) -> Run {
    let (commands, heard) = mpsc::channel(64);
    let (told, events) = mpsc::channel(256);
    let dial = {
        let wire = Arc::clone(&wire);
        move |_store: Arc<Store>, _api_id: i32| Arc::clone(&wire)
    };
    let task = tokio::spawn(session::run(folder.context(credential), shared, dial, heard, told));
    Run { wire, commands, events, task, folder }
}

fn start(folder: Folder, wire: Arc<Fake>) -> Run {
    start_with(folder, wire, Arc::default(), None)
}

impl Run {
    async fn next(&mut self) -> Event {
        tokio::time::timeout(Duration::from_secs(5), self.events.recv())
            .await
            .expect("the session says something")
            .expect("the session goes on")
    }

    /// The next event `pick` takes; the ones before it are let go.
    async fn until<T>(&mut self, mut pick: impl FnMut(Event) -> Option<T>) -> T {
        loop {
            if let Some(found) = pick(self.next().await) {
                return found;
            }
        }
    }

    /// Lets the connection start: online, with its list of chats told.
    async fn online(mut self) -> Self {
        self.until(|event| matches!(event, Event::HistoryProgress(100)).then_some(())).await;
        self
    }

    async fn tell(&self, command: Command) {
        self.commands.send(command).await.unwrap();
    }

    async fn ended(&mut self) {
        tokio::time::timeout(Duration::from_secs(5), &mut self.task).await.expect("the session ends").unwrap();
    }

    /// Nothing more is said for a moment.
    async fn quiet(&mut self) {
        let more = tokio::time::timeout(Duration::from_millis(150), self.events.recv()).await;
        assert!(more.is_err(), "something was said: {more:?}");
    }
}

async fn heard<T>(reply: oneshot::Receiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), reply).await.expect("an answer comes").expect("somebody answers")
}

fn messages_of(event: Event) -> Option<(Origin, Vec<Message>, Option<Committed>)> {
    match event {
        Event::Messages { origin, messages, committed } => Some((origin, messages, committed)),
        _ => None,
    }
}

#[tokio::test]
async fn a_kept_session_goes_online_and_tells_its_chats() {
    let mut run = start(Folder::new().signed_in().await, line());
    assert!(matches!(run.next().await, Event::State(LinkState::Connecting)));
    let Event::Profile(profile) = run.next().await else { panic!("who the account is comes first") };
    assert_eq!((profile.address, profile.phone.as_deref()), (Some(Jid::tg_user(ME)), Some("5511999990000")));
    assert!(matches!(run.next().await, Event::State(LinkState::Online)));

    let mut names: Vec<ChatMeta> = Vec::new();
    let mut found = Vec::new();
    let mut read = Vec::new();
    let mut contacts = Vec::new();
    loop {
        match run.next().await {
            Event::HistoryProgress(100) => break,
            Event::Chats(metas) => names.extend(metas),
            Event::Messages { origin, messages, committed } => {
                assert_eq!(origin, Origin::History);
                assert!(committed.is_none());
                found.extend(messages);
            }
            Event::ReadThrough { chat, through } => read.push((chat, through)),
            Event::Contacts(told) => contacts.extend(told),
            Event::HistoryProgress(_) => {}
            other => panic!("not part of listing the chats: {other:?}"),
        }
    }
    let of = |jid: &Jid, pick: &dyn Fn(&ChatMeta) -> bool| names.iter().any(|meta| meta.jid == *jid && pick(meta));
    assert!(of(&news(), &|meta| meta.name.as_deref() == Some("Notícias") && meta.flags == Some(ChatFlags::READ_ONLY)));
    assert!(of(&news(), &|meta| meta.pinned == Some(true) && meta.unread == Some(0)));
    assert!(of(&ana(), &|meta| meta.unread == Some(2) && meta.pinned == Some(false) && meta.archived == Some(false)));
    assert!(of(&Jid::tg_chat(GROUP), &|meta| meta.muted_until == Some(Some(Timestamp::MAX))));
    assert!(of(&ana(), &|meta| meta.muted_until == Some(None)));
    assert!(contacts.iter().any(|contact| contact.jid == ana() && contact.push_name.as_deref() == Some("Ana")));
    // In the order they were written, with what the other side read marked as read.
    let ids: Vec<&str> = found.iter().map(|message| message.id.as_str()).collect();
    assert_eq!(ids, ["9", "10", "20", "100"]);
    assert_eq!((found[0].from_me, found[0].status), (true, DeliveryStatus::Read));
    assert_eq!(read, [(ana(), MessageId::new("9"))]);
    // Both lists were asked for: the chats in view and the ones put away.
    assert_eq!(run.wire.count("GetDialogs"), 2);
    assert!(run.folder.store().meta("chats_listed").unwrap().is_some());
}

#[tokio::test]
async fn what_the_service_pushes_is_stored_before_its_place_is_kept() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    // One that was counted already when the chats were listed, then one that was not.
    let stored = run
        .wire
        .push(vec![new_message(from_ana(10, "oi")), new_message(from_ana(11, "está aí?"))], people(), vec![])
        .await;
    let (origin, messages, committed) = run.until(messages_of).await;
    assert_eq!((origin, messages[0].id.as_str()), (Origin::History, "10"));
    let (origin, messages, second) = run.until(messages_of).await;
    assert_eq!(
        (origin, messages[0].id.as_str(), messages[0].text.as_deref()),
        (Origin::Offline, "11", Some("está aí?"))
    );
    let mut stored = stored;
    committed.unwrap().confirm();
    // One of the two is not stored yet: the place in the stream is not kept.
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut stored).await.is_err());
    second.unwrap().confirm();
    heard(stored).await;

    // A batch the program does not store is not marked: the service sends it again.
    let stored = run.wire.push(vec![new_message(from_ana(12, "alô"))], people(), vec![]).await;
    let (_, _, committed) = run.until(messages_of).await;
    drop(committed);
    assert!(tokio::time::timeout(Duration::from_secs(5), stored).await.unwrap().is_err());
}

#[tokio::test]
async fn a_message_that_just_arrived_is_news() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    let now = i32::try_from(Timestamp::now().as_secs()).unwrap();
    let fresh = tl::types::Message { date: now, ..from_ana(13, "agora") };
    let _stored = run.wire.push(vec![new_message(fresh)], people(), vec![]).await;
    let (origin, messages, _) = run.until(messages_of).await;
    assert_eq!((origin, messages[0].status, messages[0].from_me), (Origin::Live, DeliveryStatus::Delivered, false));
}

#[tokio::test]
async fn a_session_the_service_no_longer_takes_is_forgotten() {
    let wire = line();
    wire.on(|_: &tl::functions::users::GetUsers| Err(rpc(401, "AUTH_KEY_UNREGISTERED")));
    let mut run = start(Folder::new().signed_in().await, wire);
    run.until(|event| matches!(event, Event::State(LinkState::LoggedOut)).then_some(())).await;
    run.ended().await;
    let store = run.folder.store();
    assert_eq!(store.me().unwrap(), None);
    // Entering again does not ask for the application's values.
    assert!(store.app_keys().unwrap().is_some());
    assert!(*run.wire.closed.lock().unwrap());
}

#[tokio::test]
async fn an_account_the_service_closed_says_so_and_is_not_tried_again() {
    let wire = line();
    wire.on(|_: &tl::functions::users::GetUsers| Err(rpc(401, "USER_DEACTIVATED_BAN")));
    let mut run = start(Folder::new().signed_in().await, wire);
    run.until(|event| matches!(event, Event::State(LinkState::Blocked(_))).then_some(())).await;
    run.ended().await;
}

#[tokio::test]
async fn a_line_that_breaks_ends_the_session_without_a_word() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    run.wire.break_stream(InvocationError::Dropped("gone")).await;
    run.ended().await;
    // Nothing says the account is out: the program tries again by itself.
    while let Ok(event) = run.events.try_recv() {
        assert!(!matches!(event, Event::State(_)), "{event:?}");
    }
    assert_eq!(run.folder.store().me().unwrap(), Some(ME));
}

#[tokio::test]
async fn being_taken_out_from_another_device_is_told() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    run.wire.break_stream(rpc(401, "SESSION_REVOKED")).await;
    run.until(|event| matches!(event, Event::State(LinkState::LoggedOut)).then_some(())).await;
    run.ended().await;
    assert_eq!(run.folder.store().me().unwrap(), None);
}

#[tokio::test]
async fn leaving_the_account_tells_the_service_and_forgets_it() {
    let wire = line();
    wire.on(|_: &tl::functions::auth::LogOut| Ok(tl::types::auth::LoggedOut { future_auth_token: None }.into()));
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    run.tell(Command::Logout).await;
    run.until(|event| matches!(event, Event::State(LinkState::LoggedOut)).then_some(())).await;
    run.ended().await;
    assert_eq!(run.wire.count("LogOut"), 1);
    assert_eq!(run.folder.store().me().unwrap(), None);
}

#[tokio::test]
async fn stopping_leaves_the_account_in() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    run.tell(Command::Shutdown).await;
    run.ended().await;
    assert_eq!(run.folder.store().me().unwrap(), Some(ME));
    assert!(*run.wire.closed.lock().unwrap());
}

pub(crate) fn token() -> tl::enums::auth::LoginToken {
    tl::types::auth::LoginToken { expires: i32::MAX, token: vec![1; 8] }.into()
}

pub(crate) fn success() -> tl::enums::auth::LoginToken {
    tl::types::auth::LoginTokenSuccess { authorization: fixtures::authorization(fixtures::me(ME)) }.into()
}

fn asked(event: Event) -> Option<(LoginStep, Option<LoginProblem>)> {
    match event {
        Event::State(LinkState::Pairing(PairingPrompt::Ask(ask))) if !ask.busy => Some((ask.step, ask.problem)),
        _ => None,
    }
}

fn shown(event: Event) -> Option<String> {
    match event {
        Event::State(LinkState::Pairing(PairingPrompt::Qr(link))) => Some(link),
        _ => None,
    }
}

#[tokio::test]
async fn a_new_account_asks_for_the_values_then_shows_a_code_and_enters() {
    let wire = line();
    let mut codes = 0;
    wire.on(move |request: &tl::functions::auth::ExportLoginToken| {
        assert_eq!((request.api_id, request.api_hash.as_str()), (12345, HASH));
        codes += 1;
        Ok(if codes == 1 { token() } else { success() })
    });
    let shared = Arc::<Shared>::default();
    let mut run = start_with(Folder::new(), Arc::clone(&wire), Arc::clone(&shared), None);
    assert_eq!(run.until(asked).await, (LoginStep::Credentials, None));
    run.tell(Command::Login(LoginInput::Credentials(Secret::new(format!("12345:{HASH}"))))).await;
    assert!(run.until(shown).await.starts_with("tg://login?token="));
    run.wire.scan();
    let mut run = run.online().await;
    assert_eq!(run.folder.store().app_keys().unwrap().unwrap().id, 12345);

    // Another account of the same run does not ask again: it goes straight to its code.
    let other = line();
    other.on(|_: &tl::functions::auth::ExportLoginToken| Ok(token()));
    let mut second = start_with(Folder::new(), other, shared, None);
    assert!(
        second
            .until(|event| asked(event.clone_state()).map(|_| panic!("asked again")).or(shown(event)))
            .await
            .starts_with("tg://")
    );
    run.tell(Command::Shutdown).await;
    run.ended().await;
}

/// A copy of a state, for looking at an event twice.
trait CloneState {
    fn clone_state(&self) -> Event;
}

impl CloneState for Event {
    fn clone_state(&self) -> Event {
        match self {
            Event::State(state) => Event::State(state.clone()),
            _ => Event::HistoryProgress(0),
        }
    }
}

#[tokio::test]
async fn values_given_when_the_account_was_added_are_used_at_once() {
    let wire = line();
    wire.on(|_: &tl::functions::auth::ExportLoginToken| Ok(token()));
    let mut run = start_with(Folder::new(), wire, Arc::default(), Some(&format!("12345:{HASH}")));
    assert!(
        run.until(|event| asked(event.clone_state()).map(|_| panic!("asked")).or(shown(event)))
            .await
            .starts_with("tg://")
    );
    // Ones that cannot be values are said to be wrong, and asked again.
    let mut run = start_with(Folder::new(), line(), Arc::default(), Some("isto não"));
    assert_eq!(run.until(asked).await, (LoginStep::Credentials, Some(LoginProblem::BadCredentials)));
}

#[tokio::test]
async fn a_program_that_carries_the_values_asks_for_none() {
    let wire = line();
    wire.on(|request: &tl::functions::auth::ExportLoginToken| {
        assert_eq!((request.api_id, request.api_hash.as_str()), (4242, HASH));
        Ok(token())
    });
    let own = Arc::new(Shared::with(AppKeys::parse(&format!("4242:{HASH}"))));
    let mut run = start_with(Folder::new(), wire, Arc::clone(&own), None);
    assert!(
        run.until(|event| asked(event.clone_state()).map(|_| panic!("asked")).or(shown(event)))
            .await
            .starts_with("tg://")
    );

    // When the service takes them no more, the user's own are asked for, and used.
    let refusing = line();
    refusing.on(|_: &tl::functions::auth::ExportLoginToken| Err(rpc(400, "API_ID_PUBLISHED_FLOOD")));
    let mut run = start_with(Folder::new(), refusing, own, None);
    assert_eq!(run.until(asked).await, (LoginStep::Credentials, Some(LoginProblem::BadCredentials)));
    run.wire.on(|request: &tl::functions::auth::ExportLoginToken| {
        assert_eq!(request.api_id, 777);
        Ok(token())
    });
    run.tell(Command::Login(LoginInput::Credentials(Secret::new(format!("777:{HASH}"))))).await;
    assert!(run.until(shown).await.starts_with("tg://"));
}

#[tokio::test]
async fn values_the_service_refuses_are_forgotten_and_asked_again() {
    let wire = line();
    wire.on(|_: &tl::functions::auth::ExportLoginToken| Err(rpc(400, "API_ID_INVALID")));
    let folder = Folder::new();
    folder.store().set_app_keys(&AppKeys::parse(&format!("12345:{HASH}")).unwrap()).unwrap();
    let mut run = start(folder, wire);
    assert_eq!(run.until(asked).await, (LoginStep::Credentials, Some(LoginProblem::BadCredentials)));
    assert!(run.folder.store().app_keys().unwrap().is_none());
    // Other values start it over.
    run.wire.on(|request: &tl::functions::auth::ExportLoginToken| {
        assert_eq!(request.api_id, 777);
        Ok(token())
    });
    run.tell(Command::Login(LoginInput::Credentials(Secret::new(format!("777:{HASH}"))))).await;
    assert!(run.until(shown).await.starts_with("tg://"));
}

fn changes_of(event: Event) -> Option<Vec<zapspace_model::MessageChange>> {
    match event {
        Event::Changes { changes, committed } => {
            if let Some(committed) = committed {
                committed.confirm();
            }
            Some(changes)
        }
        _ => None,
    }
}

fn metas_of(event: Event) -> Option<Vec<ChatMeta>> {
    match event {
        Event::Chats(metas) => Some(metas),
        _ => None,
    }
}

#[tokio::test]
async fn what_happens_to_messages_and_chats_is_told_as_it_comes() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    let edited = tl::types::Message { edit_date: Some(9), ..from_ana(10, "oi!") };
    let updates: Vec<tl::enums::Update> = vec![
        tl::types::UpdateEditMessage { message: edited.into(), pts: 0, pts_count: 1 }.into(),
        tl::types::UpdateDeleteMessages { messages: vec![4, 5], pts: 0, pts_count: 2 }.into(),
        tl::types::UpdateDeleteChannelMessages { channel_id: NEWS, messages: vec![99], pts: 0, pts_count: 1 }.into(),
        tl::types::UpdateReadHistoryOutbox { peer: fixtures::peer_user(ANA), max_id: 30, pts: 0, pts_count: 1 }.into(),
        tl::types::UpdateReadHistoryInbox {
            folder_id: None,
            peer: fixtures::peer_user(ANA),
            top_msg_id: None,
            max_id: 10,
            still_unread_count: 0,
            pts: 0,
            pts_count: 1,
        }
        .into(),
        tl::types::UpdateUserTyping {
            user_id: ANA,
            top_msg_id: None,
            action: tl::enums::SendMessageAction::SendMessageTypingAction,
        }
        .into(),
        tl::types::UpdateChatUserTyping {
            chat_id: GROUP,
            from_id: fixtures::peer_user(ANA),
            action: tl::enums::SendMessageAction::SendMessageTypingAction,
        }
        .into(),
        tl::types::UpdateChannelMessageViews { channel_id: NEWS, id: 100, views: 321 }.into(),
        tl::types::UpdateNotifySettings {
            peer: tl::types::NotifyPeer { peer: fixtures::peer_user(ANA) }.into(),
            notify_settings: fixtures::notify(Some(i32::MAX)),
        }
        .into(),
        tl::types::UpdateDialogPinned {
            pinned: true,
            folder_id: None,
            peer: tl::types::DialogPeer { peer: fixtures::peer_user(ANA) }.into(),
        }
        .into(),
        tl::types::UpdateFolderPeers {
            folder_peers: vec![tl::types::FolderPeer { peer: fixtures::peer_user(ANA), folder_id: 1 }.into()],
            pts: 0,
            pts_count: 1,
        }
        .into(),
    ];
    let stored = run.wire.push(updates, people(), places()).await;

    let changes = run.until(changes_of).await;
    assert_eq!(
        (changes[0].chat.clone(), changes[0].id.as_str(), changes[0].by.clone(), changes[0].by_me),
        (ana(), "10", ana(), false)
    );
    assert!(matches!(&changes[0].change, Change::Rewritten { text: Some(text), edited: true, .. } if text == "oi!"));

    let gone = |event| match event {
        Event::Gone { chat, ids, committed } => {
            committed.unwrap().confirm();
            Some((chat, ids))
        }
        _ => None,
    };
    // The service does not say where a message of a person or of a small group was.
    assert_eq!(run.until(gone).await, (None, vec![MessageId::new("4"), MessageId::new("5")]));
    assert_eq!(run.until(gone).await, (Some(news()), vec![MessageId::new("99")]));
    let read = run.until(|event| match event {
        Event::ReadThrough { chat, through } => Some((chat, through)),
        _ => None,
    });
    assert_eq!(read.await, (ana(), MessageId::new("30")));
    let metas = run.until(metas_of).await;
    assert_eq!((metas[0].jid.clone(), metas[0].unread), (ana(), Some(0)));
    let typing = |event| match event {
        Event::Typing { chat, who, name } => Some((chat, who, name)),
        _ => None,
    };
    assert_eq!(run.until(typing).await, (ana(), None, None));
    assert_eq!(run.until(typing).await, (Jid::tg_chat(GROUP), Some(ana()), Some("Ana".to_owned())));
    let changes = run.until(changes_of).await;
    assert!(matches!(changes[0].change, Change::Seen(321)) && changes[0].chat == news());
    assert_eq!(run.until(metas_of).await[0].muted_until, Some(Some(Timestamp::MAX)));
    assert_eq!(run.until(metas_of).await[0].pinned, Some(true));
    assert_eq!(run.until(metas_of).await[0].archived, Some(true));
    // Everything that had to be stored was: the batch is done with.
    heard(stored).await;
}

#[tokio::test]
async fn a_name_or_a_picture_that_changes_is_told_once() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    let photo = |id: i64| -> tl::enums::UserProfilePhoto {
        tl::types::UserProfilePhoto { has_video: false, personal: false, photo_id: id, stripped_thumb: None, dc_id: 2 }
            .into()
    };
    let with = |id: i64, name: &str| -> Vec<tl::enums::User> {
        vec![tl::types::User { photo: Some(photo(id)), ..fixtures::user(ANA, name) }.into()]
    };
    // She had none when the chats were listed: getting one is a change.
    drop(run.wire.push(vec![], with(900, "Ana"), vec![]).await);
    assert!(matches!(run.next().await, Event::AvatarChanged(jid) if jid == ana()));
    drop(run.wire.push(vec![], with(901, "Ana Souza"), vec![]).await);
    let contacts = run.until(|event| match event {
        Event::Contacts(contacts) => Some(contacts),
        _ => None,
    });
    assert_eq!(contacts.await[0].push_name.as_deref(), Some("Ana Souza"));
    assert!(matches!(run.next().await, Event::AvatarChanged(jid) if jid == ana()));
    // The same again says nothing.
    drop(run.wire.push(vec![], with(901, "Ana Souza"), vec![]).await);
    run.quiet().await;

    // The picture is brought by what was kept of it.
    *run.wire.file.lock().unwrap() = vec![1, 2, 3];
    let (reply, answer) = oneshot::channel();
    run.tell(Command::FetchAvatar { jid: ana(), reply }).await;
    assert_eq!(heard(answer).await, Ok(Some(vec![1, 2, 3])));
    let asked = run.wire.downloads.lock().unwrap().pop().unwrap();
    assert!(matches!(
        asked.location,
        tl::enums::InputFileLocation::InputPeerPhotoFileLocation(location) if location.photo_id == 901 && !location.big
    ));
    // Somebody without one has nothing to bring, and nothing is asked.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::FetchAvatar { jid: Jid::tg_chat(GROUP), reply }).await;
    assert_eq!(heard(answer).await, Ok(None));
    assert!(run.wire.downloads.lock().unwrap().is_empty());
}

/// The id a message went under, the one the service gave it, its note and its moment.
type Taken = (MessageId, Option<MessageId>, Option<Vec<u8>>, Timestamp);

fn accepted(event: Event) -> Option<Taken> {
    match event {
        Event::Accepted { id, server_id, raw, timestamp, .. } => Some((id, server_id, raw, timestamp)),
        _ => None,
    }
}

#[tokio::test]
async fn a_text_goes_out_under_a_number_made_of_its_id_and_comes_back_numbered() {
    let wire = line();
    wire.on(|request: &tl::functions::messages::SendMessage| {
        assert_eq!(request.random_id, random_id(&MessageId::new("LOCAL1")));
        assert!(matches!(&request.peer, tl::enums::InputPeer::User(user) if user.user_id == ANA && user.access_hash == ANA * 7));
        assert_eq!(request.message, "olá");
        assert!(matches!(
            &request.reply_to,
            Some(tl::enums::InputReplyTo::Message(answered)) if answered.reply_to_msg_id == 10
        ));
        let sent = tl::types::UpdateShortSentMessage {
            out: true,
            id: 77,
            pts: 0,
            pts_count: 1,
            date: 1_700_000_500,
            media: None,
            entities: None,
            ttl_period: None,
        };
        Ok(sent.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let quote =
        Quote { id: MessageId::new("10"), sender: ana(), kind: MessageKind::Text, text: "oi".to_owned(), origin: None };
    run.tell(Command::SendText {
        chat: ana(),
        id: MessageId::new("LOCAL1"),
        text: "olá".to_owned(),
        reply: Some(Reply { quote, raw: None, from_status: false }),
        link: None,
        bare_link: false,
    })
    .await;
    let (id, server_id, raw, timestamp) = run.until(accepted).await;
    assert_eq!((id.as_str(), server_id), ("LOCAL1", Some(MessageId::new("77"))));
    assert_eq!(Note::decode(&raw.unwrap()), Some(Note { chat: ANA, message: 77, file: None }));
    assert_eq!(timestamp, Timestamp::from_millis(1_700_000_500_077));
}

#[tokio::test]
async fn an_answer_given_in_private_names_the_group_and_goes_bare_when_the_group_keeps_its_messages() {
    let wire = line();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    wire.on(move |request: &tl::functions::messages::SendMessage| {
        let answered = match &request.reply_to {
            Some(tl::enums::InputReplyTo::Message(answered)) => {
                let group = matches!(
                    &answered.reply_to_peer_id,
                    Some(tl::enums::InputPeer::Chat(chat)) if chat.chat_id == GROUP
                );
                Some((answered.reply_to_msg_id, group))
            }
            _ => None,
        };
        assert!(matches!(&request.peer, tl::enums::InputPeer::User(user) if user.user_id == ANA));
        let mut seen = seen.lock().unwrap();
        seen.push((request.message.clone(), answered));
        // The second message is of a group that does not let its messages be quoted outside.
        if request.message == "protegida" && answered.is_some() {
            return Err(rpc(400, "CHAT_FORWARDS_RESTRICTED"));
        }
        let sent = tl::types::UpdateShortSentMessage {
            out: true,
            id: 90 + seen.len() as i32,
            pts: 0,
            pts_count: 1,
            date: 1_700_000_500,
            media: None,
            entities: None,
            ttl_period: None,
        };
        Ok(sent.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let text = |id: &str, words: &str| Command::SendText {
        chat: ana(),
        id: MessageId::new(id),
        text: words.to_owned(),
        reply: Some(Reply {
            quote: Quote {
                id: MessageId::new("10"),
                sender: ana(),
                kind: MessageKind::Text,
                text: "quem leva o bolo?".to_owned(),
                origin: Some(Jid::tg_chat(GROUP)),
            },
            raw: None,
            from_status: false,
        }),
        link: None,
        bare_link: false,
    };
    run.tell(text("LOCAL1", "eu levo")).await;
    assert_eq!(run.until(accepted).await.0.as_str(), "LOCAL1");
    run.tell(text("LOCAL2", "protegida")).await;
    assert_eq!(run.until(accepted).await.0.as_str(), "LOCAL2");
    assert_eq!(
        *asked.lock().unwrap(),
        [
            ("eu levo".to_owned(), Some((10, true))),
            ("protegida".to_owned(), Some((10, true))),
            // Refused with the quote, it went without it: the number alone would name
            // another message, one of the chat of two.
            ("protegida".to_owned(), None),
        ]
    );
}

#[tokio::test]
async fn words_typed_with_signs_go_dressed_and_are_kept_as_the_service_keeps_them() {
    let wire = line();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    wire.on(move |request: &tl::functions::messages::SendMessage| {
        let dressed: Vec<(i32, i32)> = request
            .entities
            .iter()
            .flatten()
            .filter_map(|entity| match entity {
                tl::enums::MessageEntity::Bold(bold) => Some((bold.offset, bold.length)),
                _ => None,
            })
            .collect();
        seen.lock().unwrap().push((request.message.clone(), request.entities.is_some(), dressed));
        let sent = tl::types::UpdateShortSentMessage {
            out: true,
            id: 60 + seen.lock().unwrap().len() as i32,
            pts: 0,
            pts_count: 1,
            date: 1_700_000_500,
            media: None,
            entities: None,
            ttl_period: None,
        };
        Ok(sent.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let text = |id: &str, words: &str| Command::SendText {
        chat: ana(),
        id: MessageId::new(id),
        text: words.to_owned(),
        reply: None,
        link: None,
        bare_link: false,
    };
    run.tell(text("LOCAL1", "até *amanhã*")).await;
    assert_eq!(run.until(accepted).await.1, Some(MessageId::new("61")));
    // The message kept under the number the service gave is told as the service has it.
    let changes = run.until(changes_of).await;
    assert_eq!(changes[0].id, MessageId::new("61"));
    let Change::Rewritten { text: Some(words), extra: Some(extra), edited: false } = &changes[0].change else {
        panic!("the words were not told again: {:?}", changes[0].change);
    };
    assert_eq!(words, "até amanhã");
    assert_eq!(extra.spans, [zapspace_model::Span { start: 5, len: 7, style: zapspace_model::SpanStyle::Bold }]);
    // Words with no sign go as they always did, and nothing is told again.
    run.tell(text("LOCAL2", "2*3*4")).await;
    assert_eq!(run.until(accepted).await.1, Some(MessageId::new("62")));
    assert_eq!(
        *asked.lock().unwrap(),
        [("até amanhã".to_owned(), true, vec![(4, 6)]), ("2*3*4".to_owned(), false, vec![])]
    );
}

#[tokio::test]
async fn a_text_goes_without_the_page_of_its_address_when_that_was_asked() {
    let wire = line();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    wire.on(move |request: &tl::functions::messages::SendMessage| {
        seen.lock().unwrap().push((request.message.clone(), request.no_webpage));
        let sent = tl::types::UpdateShortSentMessage {
            out: true,
            id: 80 + seen.lock().unwrap().len() as i32,
            pts: 0,
            pts_count: 1,
            date: 1_700_000_500,
            media: None,
            entities: None,
            ttl_period: None,
        };
        Ok(sent.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    for (id, bare_link) in [("A", false), ("B", true)] {
        run.tell(Command::SendText {
            chat: ana(),
            id: MessageId::new(id),
            text: "https://exemplo.com.br/pao".to_owned(),
            reply: None,
            link: None,
            bare_link,
        })
        .await;
        run.until(accepted).await;
    }
    let words = "https://exemplo.com.br/pao".to_owned();
    assert_eq!(*asked.lock().unwrap(), [(words.clone(), false), (words, true)]);
}

#[tokio::test]
async fn words_sent_before_their_page_was_shown_take_the_one_the_service_made() {
    let wire = line();
    wire.on(|request: &tl::functions::messages::SendMessage| {
        let sent = tl::types::UpdateShortSentMessage {
            out: true,
            id: 90,
            pts: 0,
            pts_count: 1,
            date: 1_700_000_500,
            media: (!request.no_webpage)
                .then(|| fixtures::web_page("https://exemplo.com.br/pao", "Pão caseiro", Some(50))),
            entities: None,
            ttl_period: None,
        };
        Ok(sent.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let text = |id: &str, link: Option<LinkPreview>| Command::SendText {
        chat: ana(),
        id: MessageId::new(id),
        text: "veja exemplo.com.br/pao".to_owned(),
        reply: None,
        link,
        bare_link: false,
    };
    run.tell(text("A", None)).await;
    let (_, server_id, raw, _) = run.until(accepted).await;
    assert_eq!(server_id, Some(MessageId::new("90")));
    // Where its picture is goes with it, to be brought when the card is on screen.
    let file = Note::decode(&raw.unwrap()).unwrap().file.expect("the picture of the page");
    assert_eq!((file.id, file.thumb.as_str()), (50, "m"));
    let change = run
        .until(|event| match event {
            Event::Changes { mut changes, .. } => changes.pop(),
            _ => None,
        })
        .await;
    assert_eq!((change.id.as_str(), change.by_me), ("90", true));
    let Change::Rewritten { text: words, extra, edited: false } = change.change else {
        panic!("the page is told as what the message is now");
    };
    assert_eq!(words.as_deref(), Some("veja exemplo.com.br/pao"));
    let link = extra.unwrap().link.unwrap();
    assert_eq!(
        (link.url.as_str(), link.title.as_str(), link.size),
        ("https://exemplo.com.br/pao", "Pão caseiro", Some((320, 213)))
    );

    // One that went with the page the program had shown keeps that one: nothing more is told.
    let shown = LinkPreview {
        url: "exemplo.com.br/pao".into(),
        title: "Pão caseiro".into(),
        description: None,
        thumbnail: None,
        size: None,
    };
    run.tell(text("B", Some(shown))).await;
    run.until(accepted).await;
    run.tell(text("C", None)).await;
    let next = run
        .until(|event| match event {
            Event::Changes { .. } => Some("a change"),
            Event::Accepted { id, .. } if id.as_str() == "C" => Some("the next message"),
            _ => None,
        })
        .await;
    assert_eq!(next, "the next message");
}

#[tokio::test]
async fn the_page_of_an_address_is_asked_of_the_service_while_it_is_written() {
    let wire = line();
    wire.on(|request: &tl::functions::messages::GetWebPagePreview| {
        let media = match request.message.as_str() {
            "veja https://exemplo.com.br/pao" => {
                fixtures::web_page("https://exemplo.com.br/pao", "Pão caseiro", Some(50))
            }
            _ => tl::enums::MessageMedia::Empty,
        };
        Ok(tl::types::messages::WebPagePreview { media, chats: vec![], users: vec![] }.into())
    });
    let run = start(Folder::new().signed_in().await, wire).online().await;
    *run.wire.file.lock().unwrap() = vec![0xff, 0xd8, 0xff, 7];
    let ask = |text: &str| {
        let (reply, answer) = oneshot::channel();
        (Command::LinkPage { text: text.to_owned(), reply }, answer)
    };
    let (command, answer) = ask("veja https://exemplo.com.br/pao");
    run.tell(command).await;
    let page = heard(answer).await.expect("the service made a page");
    assert_eq!((page.url.as_str(), page.title.as_str()), ("https://exemplo.com.br/pao", "Pão caseiro"));
    // Its picture comes along, in the small size.
    assert_eq!((page.thumbnail.as_deref(), page.size), (Some(&[0xff, 0xd8, 0xff, 7][..]), Some((320, 213))));
    let asked = run.wire.downloads.lock().unwrap().last().cloned().unwrap();
    assert!(matches!(
        asked.location,
        tl::enums::InputFileLocation::InputPhotoFileLocation(location) if location.id == 50 && location.thumb_size == "m"
    ));

    // An address the service makes nothing of has no page, and nothing is brought for it.
    let before = run.wire.downloads.lock().unwrap().len();
    let (command, answer) = ask("https://exemplo.com.br/nada");
    run.tell(command).await;
    assert!(heard(answer).await.is_none());
    assert_eq!(run.wire.downloads.lock().unwrap().len(), before);
}

#[tokio::test]
async fn the_picture_of_a_page_that_came_with_a_message_is_brought_when_asked() {
    let run = start(Folder::new().signed_in().await, line()).online().await;
    *run.wire.file.lock().unwrap() = vec![0xff, 0xd8, 0xff, 9];
    let ask = |note: &Note| {
        let (reply, answer) = oneshot::channel();
        (Command::LinkPicture { raw: note.encode(), reply }, answer)
    };
    let file = FileRef {
        photo: true,
        id: 50,
        access_hash: 150,
        reference: vec![1],
        thumb: "m".to_owned(),
        dc: 2,
        size: 20_000,
    };
    let (command, answer) = ask(&Note { chat: ANA, message: 50, file: Some(file.clone()) });
    run.tell(command).await;
    assert_eq!(heard(answer).await, Some(vec![0xff, 0xd8, 0xff, 9]));

    // A message with no picture to bring, or with one too big to keep, brings nothing.
    let before = run.wire.downloads.lock().unwrap().len();
    let (command, answer) = ask(&Note { chat: ANA, message: 51, file: None });
    run.tell(command).await;
    assert_eq!(heard(answer).await, None);
    let huge = FileRef { size: 900_000, ..file };
    let (command, answer) = ask(&Note { chat: ANA, message: 52, file: Some(huge) });
    run.tell(command).await;
    assert_eq!(heard(answer).await, None);
    assert_eq!(run.wire.downloads.lock().unwrap().len(), before);
}

#[tokio::test]
async fn what_the_service_will_not_take_is_told_with_its_reason() {
    let wire = line();
    let mut tries = 0;
    wire.on(move |_: &tl::functions::messages::SendMessage| {
        tries += 1;
        Err(if tries == 1 { rpc(403, "CHAT_WRITE_FORBIDDEN") } else { rpc(420, "FLOOD_WAIT_9") })
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let text = |id: &str, chat: Jid| Command::SendText {
        chat,
        id: MessageId::new(id),
        text: "olá".to_owned(),
        reply: None,
        link: None,
        bare_link: false,
    };
    run.tell(text("A", ana())).await;
    let refused = run.until(|event| match event {
        Event::Refused { id, reason, .. } => Some((id, reason)),
        _ => None,
    });
    assert_eq!(refused.await, (MessageId::new("A"), SendRefusal::NotAllowed));
    // What may go at another time is told too, so that the person knows to ask again.
    run.tell(text("B", ana())).await;
    let failed = run.until(|event| match event {
        Event::Refused { id, reason, .. } => Some((id, reason)),
        _ => None,
    });
    assert_eq!(failed.await, (MessageId::new("B"), SendRefusal::Failed));
    let rejected = |event| match event {
        Event::Rejected { id, .. } => Some(id),
        _ => None,
    };
    // Somebody the account never saw cannot be written to.
    run.tell(text("C", Jid::tg_user(404))).await;
    let refused = run.until(|event| match event {
        Event::Refused { id, .. } => Some(id),
        _ => None,
    });
    assert_eq!(refused.await, MessageId::new("C"));
    // What the user gave up before its turn does not go, and there is nothing to tell them.
    run.tell(Command::CancelSend { id: MessageId::new("D") }).await;
    run.tell(text("D", ana())).await;
    assert_eq!(run.until(rejected).await, MessageId::new("D"));
    assert_eq!(run.wire.count("SendMessage"), 2);
}

#[tokio::test]
async fn a_file_goes_up_in_parts_and_is_kept_with_how_to_bring_it_back() {
    let wire = line();
    let parts = Arc::new(std::sync::Mutex::new(Vec::new()));
    wire.on({
        let parts = Arc::clone(&parts);
        move |request: &tl::functions::upload::SaveFilePart| {
            parts.lock().unwrap().push((request.file_part, request.bytes.len()));
            Ok(true)
        }
    });
    wire.on(|request: &tl::functions::messages::SendMedia| {
        assert_eq!(request.message, "o contrato");
        let tl::enums::InputMedia::UploadedDocument(media) = &request.media else { panic!("a document goes as one") };
        assert!(media.force_file && media.mime_type == "application/pdf");
        assert!(
            matches!(&media.file, tl::enums::InputFile::File(file) if file.parts == 3 && file.name == "contrato.pdf")
        );
        assert!(media.attributes.iter().any(|attribute| matches!(
            attribute,
            tl::enums::DocumentAttribute::Filename(name) if name.file_name == "contrato.pdf"
        )));
        let name = tl::types::DocumentAttributeFilename { file_name: "contrato.pdf".to_owned() };
        let media = tl::types::MessageMediaDocument {
            nopremium: false,
            spoiler: false,
            video: false,
            round: false,
            voice: false,
            document: Some(fixtures::document(70, "application/pdf", vec![name.into()]).into()),
            alt_documents: None,
            video_cover: None,
            video_timestamp: None,
            ttl_seconds: None,
        };
        let echo = tl::types::Message { out: true, media: Some(media.into()), ..from_ana(80, "o contrato") };
        let updates =
            vec![tl::types::UpdateMessageId { id: 80, random_id: request.random_id }.into(), new_message(echo)];
        Ok(tl::types::Updates { updates, users: people(), chats: vec![], date: 0, seq: 0 }.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let path = run.folder.dir.path().join("saida.bin");
    std::fs::write(&path, vec![5u8; 512 * 1024 * 2 + 100]).unwrap();
    let info = MediaInfo {
        mime: "application/pdf".to_owned(),
        file_name: Some("contrato.pdf".to_owned()),
        ..MediaInfo::default()
    };
    let media =
        OutgoingMedia { kind: MessageKind::Document, caption: Some("o contrato".to_owned()), info, path, once: false };
    run.tell(Command::SendMedia { chat: ana(), id: MessageId::new("LOCAL2"), media }).await;
    let mut percents = Vec::new();
    let (id, server_id, raw, _) = loop {
        match run.next().await {
            Event::Progress { percent, .. } => percents.push(percent),
            event => {
                if let Some(done) = accepted(event) {
                    break done;
                }
            }
        }
    };
    assert_eq!(percents, [33, 66, 100]);
    assert_eq!(*parts.lock().unwrap(), [(0, 512 * 1024), (1, 512 * 1024), (2, 100)]);
    assert_eq!((id.as_str(), server_id), ("LOCAL2", Some(MessageId::new("80"))));
    let file = Note::decode(&raw.unwrap()).unwrap().file.unwrap();
    assert_eq!((file.photo, file.id, file.dc), (false, 70, 4));
}

#[tokio::test]
async fn a_photo_a_contact_card_and_a_message_passed_on_go_as_what_they_are() {
    let wire = line();
    wire.on(|_: &tl::functions::upload::SaveFilePart| Ok(true));
    let kinds = Arc::new(std::sync::Mutex::new(Vec::new()));
    wire.on({
        let kinds = Arc::clone(&kinds);
        move |request: &tl::functions::messages::SendMedia| {
            kinds.lock().unwrap().push(match &request.media {
                tl::enums::InputMedia::UploadedPhoto(_) => "photo".to_owned(),
                tl::enums::InputMedia::Contact(card) => format!("{} {}", card.first_name, card.phone_number),
                _ => "other".to_owned(),
            });
            Ok(tl::types::Updates { updates: vec![], users: vec![], chats: vec![], date: 0, seq: 0 }.into())
        }
    });
    wire.on(|request: &tl::functions::messages::ForwardMessages| {
        assert_eq!((request.id.clone(), request.random_id.len()), (vec![100], 1));
        assert!(matches!(&request.from_peer, tl::enums::InputPeer::Channel(channel) if channel.channel_id == NEWS));
        assert!(matches!(&request.to_peer, tl::enums::InputPeer::User(user) if user.user_id == ANA));
        let updates = vec![tl::types::UpdateMessageId { id: 90, random_id: request.random_id[0] }.into()];
        Ok(tl::types::Updates { updates, users: vec![], chats: vec![], date: 0, seq: 0 }.into())
    });
    wire.on(|request: &tl::functions::messages::SendMessage| {
        assert_eq!(request.message, "só as palavras");
        Ok(tl::types::Updates { updates: vec![], users: vec![], chats: vec![], date: 0, seq: 0 }.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let path = run.folder.dir.path().join("foto.jpg");
    std::fs::write(&path, [1u8; 64]).unwrap();
    let info = MediaInfo { mime: "image/jpeg".to_owned(), ..MediaInfo::default() };
    let media = OutgoingMedia { kind: MessageKind::Image, caption: None, info, path, once: false };
    run.tell(Command::SendMedia { chat: ana(), id: MessageId::new("P"), media }).await;
    run.tell(Command::SendContact {
        chat: ana(),
        id: MessageId::new("C"),
        name: "Beto".to_owned(),
        phone: "5511977776666".to_owned(),
    })
    .await;
    // Without a number of the service the message keeps the id it went under.
    assert_eq!(run.until(accepted).await.1, None);
    run.until(accepted).await;
    assert_eq!(*kinds.lock().unwrap(), ["photo", "Beto 5511977776666"]);

    let raw = Note { chat: -1_000_000_000_010, message: 100, file: None }.encode();
    run.tell(Command::Forward {
        chat: ana(),
        id: MessageId::new("F"),
        text: Some("novidade".to_owned()),
        raw: Some(raw),
    })
    .await;
    assert_eq!(run.until(accepted).await.1, Some(MessageId::new("90")));
    // One that the service does not know where is goes as words of its own.
    run.tell(Command::Forward {
        chat: ana(),
        id: MessageId::new("G"),
        text: Some("só as palavras".to_owned()),
        raw: None,
    })
    .await;
    assert_eq!(run.until(accepted).await.0, MessageId::new("G"));
    assert_eq!((run.wire.count("ForwardMessages"), run.wire.count("SendMessage")), (1, 1));
}

fn updates() -> tl::enums::Updates {
    tl::types::Updates { updates: vec![], users: vec![], chats: vec![], date: 0, seq: 0 }.into()
}

fn affected() -> tl::enums::messages::AffectedMessages {
    tl::types::messages::AffectedMessages { pts: 0, pts_count: 0 }.into()
}

#[tokio::test]
async fn changing_a_message_is_confirmed_by_the_account_itself_or_refused() {
    let wire = line();
    let mut edits = 0;
    wire.on(move |request: &tl::functions::messages::EditMessage| {
        assert_eq!((request.id, request.message.as_deref()), (9, Some("tudo bem??")));
        edits += 1;
        if edits == 1 { Ok(updates()) } else { Err(rpc(400, "MESSAGE_EDIT_TIME_EXPIRED")) }
    });
    wire.on(|request: &tl::functions::messages::DeleteMessages| {
        // Nine is taken back for everyone; eleven goes from this account only.
        assert!(request.id == [9] && request.revoke || request.id == [11] && !request.revoke);
        Ok(affected())
    });
    wire.on(|request: &tl::functions::channels::DeleteMessages| {
        assert_eq!(request.id, [100]);
        Ok(affected())
    });
    wire.on(|request: &tl::functions::messages::SendReaction| {
        let emoji: Vec<String> = request
            .reaction
            .iter()
            .flatten()
            .filter_map(|reaction| match reaction {
                tl::enums::Reaction::Emoji(emoji) => Some(emoji.emoticon.clone()),
                _ => None,
            })
            .collect();
        assert!(request.msg_id == 10 && (emoji == ["👍"] || emoji.is_empty()));
        Ok(updates())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let nine = MessageId::new("9");
    let edit = || Command::Edit { chat: ana(), id: MessageId::new("9"), text: "tudo bem??".to_owned() };
    run.tell(edit()).await;
    let changes = run.until(changes_of).await;
    assert_eq!(
        (changes[0].id.clone(), changes[0].by.clone(), changes[0].by_me),
        (nine.clone(), Jid::tg_user(ME), true)
    );
    assert!(matches!(&changes[0].change, Change::Edited(text) if text == "tudo bem??"));
    run.tell(edit()).await;
    let refused = |event| match event {
        Event::ChangeRefused { id, .. } => Some(id),
        _ => None,
    };
    assert_eq!(run.until(refused).await, nine);
    // An id the service never gave is of a message that has not gone yet.
    run.tell(Command::Edit { chat: ana(), id: MessageId::new("LOCAL"), text: "x".to_owned() }).await;
    assert_eq!(run.until(refused).await, MessageId::new("LOCAL"));

    run.tell(Command::Revoke { chat: ana(), id: nine.clone() }).await;
    assert!(matches!(run.until(changes_of).await[0].change, Change::Revoked));
    run.tell(Command::Revoke { chat: news(), id: MessageId::new("100") }).await;
    assert!(matches!(run.until(changes_of).await[0].change, Change::Revoked));
    assert_eq!((run.wire.count("DeleteMessages"), 2), (2, 2));

    // Out of this account only, whoever wrote it: where the service keeps a copy for each.
    let remove = |chat: Jid| Command::Remove {
        chat,
        id: MessageId::new("11"),
        author: Some(ana()),
        sent: zapspace_model::Timestamp::from_millis(1),
    };
    run.tell(remove(ana())).await;
    assert!(matches!(run.until(changes_of).await[0].change, Change::Removed));
    assert_eq!(run.wire.count("DeleteMessages"), 3);
    // A channel is one copy for everybody: nothing is asked of the service.
    run.tell(remove(news())).await;
    assert_eq!(run.until(refused).await, MessageId::new("11"));
    assert_eq!(run.wire.count("DeleteMessages"), 3);

    let react = |emoji: Option<&str>| Command::React {
        chat: ana(),
        id: MessageId::new("10"),
        author: Some(ana()),
        emoji: emoji.map(str::to_owned),
    };
    run.tell(react(Some("👍"))).await;
    assert!(matches!(&run.until(changes_of).await[0].change, Change::Reacted(Some(emoji)) if emoji == "👍"));
    run.tell(react(None)).await;
    assert!(matches!(&run.until(changes_of).await[0].change, Change::Reacted(None)));
}

#[tokio::test]
async fn reading_writing_and_what_a_chat_is_set_to_reach_the_service() {
    let wire = line();
    wire.on(|request: &tl::functions::messages::ReadHistory| {
        assert_eq!(request.max_id, 12);
        Ok(affected())
    });
    wire.on(|request: &tl::functions::channels::ReadHistory| {
        assert_eq!(request.max_id, 101);
        Ok(true)
    });
    wire.on(|_: &tl::functions::messages::SetTyping| Ok(true));
    wire.on(|request: &tl::functions::messages::ToggleDialogPin| Ok(request.pinned));
    wire.on(|request: &tl::functions::account::UpdateNotifySettings| {
        let tl::enums::InputPeerNotifySettings::Settings(settings) = &request.settings;
        Ok(settings.mute_until == Some(0))
    });
    wire.on(|request: &tl::functions::folders::EditPeerFolders| {
        let tl::enums::InputFolderPeer::Peer(moved) = &request.folder_peers[0];
        assert_eq!(moved.folder_id, 1);
        Ok(updates())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let target = |id: &str| ReadTarget { id: MessageId::new(id), sender: ana() };
    run.tell(Command::MarkRead { chat: ana(), messages: vec![target("11"), target("12"), target("LOCAL")] }).await;
    // Already read up to there: nothing more to say.
    run.tell(Command::MarkRead { chat: ana(), messages: vec![target("11")] }).await;
    run.tell(Command::MarkRead {
        chat: news(),
        messages: vec![ReadTarget { id: MessageId::new("101"), sender: news() }],
    })
    .await;
    run.tell(Command::Typing { chat: ana() }).await;
    run.tell(Command::SetPresence { online: true }).await;

    let set = |meta: ChatMeta| {
        let (reply, answer) = oneshot::channel();
        (Command::SetChat { meta, reply }, answer)
    };
    let (command, answer) =
        set(ChatMeta { pinned: Some(true), muted_until: Some(None), archived: Some(true), ..ChatMeta::new(ana()) });
    run.tell(command).await;
    assert!(heard(answer).await);
    let metas = run.until(metas_of).await;
    assert_eq!((metas[0].pinned, metas[0].archived), (Some(true), Some(true)));
    // The service not taking it leaves the chat as it was.
    let (command, answer) = set(ChatMeta { muted_until: Some(Some(Timestamp::MAX)), ..ChatMeta::new(ana()) });
    run.tell(command).await;
    assert!(!heard(answer).await);
    run.quiet().await;
    let asked = run.wire.asked();
    let count = |name: &str| asked.iter().filter(|asked| **asked == name).count();
    assert_eq!(count("ReadHistory"), 2);
    assert_eq!((count("SetTyping"), count("ToggleDialogPin"), count("EditPeerFolders")), (1, 1, 1));
    assert!(count("UpdateStatus") >= 1);
}

#[tokio::test]
async fn a_page_with_nothing_to_keep_is_passed_over_and_never_asked_for_twice() {
    let wire = line();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    wire.on(move |request: &tl::functions::messages::GetHistory| {
        seen.lock().unwrap().push(request.offset_id);
        // Whole pages of what was erased: nothing in them is a message to keep.
        let lowest = request.offset_id - sync::HISTORY_PAGE;
        let messages =
            (lowest..request.offset_id).rev().map(|id| tl::types::MessageEmpty { id, peer_id: None }.into()).collect();
        Ok(tl::types::messages::Messages { messages, topics: vec![], chats: vec![], users: people() }.into())
    });
    let run = start(Folder::new().signed_in().await, wire).online().await;
    let (reply, answer) = oneshot::channel();
    run.tell(Command::History { chat: ana(), before: Some(MessageId::new("900")), reply }).await;
    // Nothing came, so nothing more is promised: the one who asked has no reason to ask again.
    assert_eq!(heard(answer).await, Ok(false));
    assert_eq!(*asked.lock().unwrap(), [900, 850, 800, 750]);
}

#[tokio::test]
async fn older_messages_are_stored_before_the_answer_and_bring_what_they_answer() {
    let wire = line();
    wire.on(|request: &tl::functions::messages::GetHistory| {
        assert_eq!((request.offset_id, request.limit), (9, sync::HISTORY_PAGE));
        let answer = tl::types::Message { reply_to: Some(fixtures::answering(2).into()), ..from_ana(8, "isso") };
        let older = tl::types::Message { out: true, ..from_ana(7, "combinado") };
        Ok(tl::types::messages::Messages {
            messages: vec![answer.into(), older.into()],
            topics: vec![],
            chats: vec![],
            users: people(),
        }
        .into())
    });
    wire.on(|request: &tl::functions::messages::GetMessages| {
        assert!(matches!(&request.id[..], [tl::enums::InputMessage::Id(id)] if id.id == 2));
        Ok(tl::types::messages::Messages {
            messages: vec![from_ana(2, "às oito?").into()],
            topics: vec![],
            chats: vec![],
            users: people(),
        }
        .into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let (reply, mut answer) = oneshot::channel();
    run.tell(Command::History { chat: ana(), before: Some(MessageId::new("9")), reply }).await;
    let (origin, messages, committed) = run.until(messages_of).await;
    assert_eq!(origin, Origin::History);
    let ids: Vec<&str> = messages.iter().map(|message| message.id.as_str()).collect();
    assert_eq!(ids, ["7", "8"]);
    // The other side read up to 9, as the list of chats said.
    assert_eq!(messages[0].status, DeliveryStatus::Read);
    let quote = messages[1].quote.clone().unwrap();
    assert_eq!((quote.id.as_str(), quote.text.as_str(), quote.sender), ("2", "às oito?", ana()));
    // Nothing is answered before the page is stored.
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut answer).await.is_err());
    committed.unwrap().confirm();
    assert_eq!(heard(answer).await, Ok(false));
    // A chat the account never saw has nothing to bring.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::History { chat: Jid::tg_user(404), before: None, reply }).await;
    assert_eq!(heard(answer).await, Err(()));
}

fn fetch(
    note: &Note,
    into: std::path::PathBuf,
    part: MediaPart,
) -> (Command, oneshot::Receiver<Result<(), FetchError>>) {
    let (reply, answer) = oneshot::channel();
    let of = FetchOf { chat: ana(), id: MessageId::new("50"), sender: ana(), from_me: false, ask_phone: true };
    (Command::Fetch { raw: note.encode(), part, into, of, reply }, answer)
}

#[tokio::test]
async fn a_file_is_brought_and_its_proof_renewed_when_it_ran_out() {
    let wire = line();
    wire.on(|request: &tl::functions::messages::GetMessages| {
        assert!(matches!(&request.id[..], [tl::enums::InputMessage::Id(id)] if id.id == 50));
        let media = tl::types::MessageMediaDocument {
            nopremium: false,
            spoiler: false,
            video: false,
            round: false,
            voice: false,
            document: Some(fixtures::document(70, "application/pdf", vec![]).into()),
            alt_documents: None,
            video_cover: None,
            video_timestamp: None,
            ttl_seconds: None,
        };
        let again = tl::types::Message { media: Some(media.into()), ..from_ana(50, "") };
        Ok(tl::types::messages::Messages {
            messages: vec![again.into()],
            topics: vec![],
            chats: vec![],
            users: people(),
        }
        .into())
    });
    let run = start(Folder::new().signed_in().await, wire).online().await;
    let file =
        FileRef { photo: false, id: 70, access_hash: 350, reference: vec![0], thumb: String::new(), dc: 4, size: 3 };
    let note = Note { chat: ANA, message: 50, file: Some(file) };
    *run.wire.file.lock().unwrap() = b"pdf".to_vec();
    let into = run.folder.dir.path().join("arquivo.pdf");
    let (command, answer) = fetch(&note, into.clone(), MediaPart::Main);
    run.tell(command).await;
    assert_eq!(heard(answer).await, Ok(()));
    assert_eq!(std::fs::read(&into).unwrap(), b"pdf");
    assert_eq!(run.wire.count("GetMessages"), 0);

    // The proof ran out: the message is asked for again, and gives a new one.
    run.wire.file_errors.lock().unwrap().push("FILE_REFERENCE_EXPIRED");
    let again = run.folder.dir.path().join("de novo.pdf");
    let (command, answer) = fetch(&note, again.clone(), MediaPart::Main);
    run.tell(command).await;
    assert_eq!(heard(answer).await, Ok(()));
    assert_eq!(std::fs::read(&again).unwrap(), b"pdf");
    let asked = run.wire.downloads.lock().unwrap().last().cloned().unwrap();
    assert!(matches!(
        asked.location,
        tl::enums::InputFileLocation::InputDocumentFileLocation(location) if location.file_reference == [9, 8, 7]
    ));

    // A failure leaves nothing behind.
    run.wire.file_errors.lock().unwrap().push("LIMIT_INVALID");
    let failed = run.folder.dir.path().join("falhou.pdf");
    let (command, answer) = fetch(&note, failed.clone(), MediaPart::Main);
    run.tell(command).await;
    assert_eq!(heard(answer).await, Err(FetchError::Failed));
    let left: Vec<String> = std::fs::read_dir(run.folder.dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("falhou"))
        .collect();
    assert!(left.is_empty(), "{left:?}");

    // A line that breaks half way is tried once more; one that stays broken says so.
    run.wire.file_errors.lock().unwrap().push("DROPPED");
    let retried = run.folder.dir.path().join("outra vez.pdf");
    let (command, answer) = fetch(&note, retried.clone(), MediaPart::Main);
    run.tell(command).await;
    assert_eq!(heard(answer).await, Ok(()));
    assert_eq!(std::fs::read(&retried).unwrap(), b"pdf");
    run.wire.file_errors.lock().unwrap().extend(["DROPPED", "DROPPED"]);
    let (command, answer) = fetch(&note, failed.clone(), MediaPart::Main);
    run.tell(command).await;
    assert_eq!(heard(answer).await, Err(FetchError::Offline));

    // What has no file, or no such part, is said to have none.
    let (command, answer) = fetch(&Note { file: None, ..note.clone() }, failed.clone(), MediaPart::Main);
    run.tell(command).await;
    assert_eq!(heard(answer).await, Err(FetchError::NotMedia));
    let (command, answer) = fetch(&note, failed, MediaPart::StickerSound);
    run.tell(command).await;
    assert_eq!(heard(answer).await, Err(FetchError::NotMedia));
}

fn bot() -> tl::types::User {
    tl::types::User { bot: true, username: Some("ajuda_bot".to_owned()), ..fixtures::user(BOT, "Ajuda") }
}

fn resolved(
    peer: tl::enums::Peer,
    users: Vec<tl::enums::User>,
    chats: Vec<tl::enums::Chat>,
) -> tl::enums::contacts::ResolvedPeer {
    tl::types::contacts::ResolvedPeer { peer, chats, users }.into()
}

async fn find(run: &Run, handle: &str) -> Result<Option<ChatMeta>, ()> {
    let (reply, answer) = oneshot::channel();
    run.tell(Command::FindHandle { handle: handle.to_owned(), reply }).await;
    heard(answer).await
}

#[tokio::test]
async fn a_name_finds_a_person_a_program_or_a_channel() {
    let wire = line();
    wire.on(|request: &tl::functions::contacts::ResolveUsername| match request.username.as_str() {
        "ajuda_bot" => Ok(resolved(fixtures::peer_user(BOT), vec![bot().into()], vec![])),
        "ana" => Ok(resolved(fixtures::peer_user(ANA), vec![fixtures::user(ANA, "Ana").into()], vec![])),
        "ofertas" => {
            let channel = tl::types::Channel { left: true, ..fixtures::channel(77, "Ofertas", true) };
            Ok(resolved(fixtures::peer_channel(77), vec![], vec![channel.into()]))
        }
        "ninguem" => Err(rpc(400, "USERNAME_NOT_OCCUPIED")),
        _ => Err(rpc(500, "INTERNAL")),
    });
    wire.on(|request: &tl::functions::channels::JoinChannel| {
        assert!(matches!(&request.channel, tl::enums::InputChannel::Channel(channel) if channel.channel_id == 77));
        Ok(tl::types::messages::ChatInviteJoinResultOk { updates: updates() }.into())
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;

    // A program nothing was ever written to has to be started first.
    let found = find(&run, " @ajuda_bot ").await.unwrap().unwrap();
    assert_eq!((found.jid.clone(), found.name.as_deref()), (Jid::tg_user(BOT), Some("Ajuda")));
    assert_eq!(found.flags, Some(ChatFlags::BOT.with(ChatFlags::NOT_STARTED)));
    // Somebody the account already talks to is just that person.
    let found = find(&run, "ana").await.unwrap().unwrap();
    assert_eq!((found.jid, found.flags), (ana(), Some(ChatFlags::NONE)));
    assert_eq!(find(&run, "ninguem").await, Ok(None));
    assert_eq!(find(&run, "  ").await, Ok(None));
    assert_eq!(find(&run, "quebrado").await, Err(()));

    // A channel the account is not in can be read, and entered.
    let offers = Jid::tg_channel(77);
    let found = find(&run, "ofertas").await.unwrap().unwrap();
    assert_eq!((found.jid.clone(), found.name.as_deref()), (offers.clone(), Some("Ofertas")));
    assert_eq!(found.flags, Some(ChatFlags::READ_ONLY.with(ChatFlags::NOT_JOINED)));
    let (reply, answer) = oneshot::channel();
    run.tell(Command::Join { chat: offers.clone(), reply }).await;
    assert!(heard(answer).await);
    let entered = run.until(|event| metas_of(event).filter(|metas| metas[0].flags == Some(ChatFlags::READ_ONLY))).await;
    assert_eq!(entered[0].jid, offers);
    // One nothing is known of cannot be entered.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::Join { chat: Jid::tg_channel(404), reply }).await;
    assert!(!heard(answer).await);
    assert_eq!(run.wire.count("JoinChannel"), 1);
}

#[tokio::test]
async fn a_phone_number_finds_who_lets_themselves_be_found_by_it() {
    let wire = line();
    wire.on(|request: &tl::functions::contacts::ResolvePhone| match request.phone.as_str() {
        "5511977776666" => Ok(resolved(fixtures::peer_user(7), vec![fixtures::user(7, "Beto").into()], vec![])),
        "5511900000000" => Err(rpc(400, "PHONE_NOT_OCCUPIED")),
        _ => Err(rpc(500, "INTERNAL")),
    });
    let run = start(Folder::new().signed_in().await, wire).online().await;
    let find = |phone: &str| {
        let (reply, answer) = oneshot::channel();
        (Command::FindNumber { phone: phone.to_owned(), reply }, answer)
    };
    // As people type it: the service takes digits only.
    let (command, answer) = find("+55 (11) 97777-6666");
    run.tell(command).await;
    assert_eq!(heard(answer).await, Ok(Some(Jid::tg_user(7))));
    let (command, answer) = find("5511900000000");
    run.tell(command).await;
    assert_eq!(heard(answer).await, Ok(None));
    let (command, answer) = find("5511912345678");
    run.tell(command).await;
    assert_eq!(heard(answer).await, Err(()));
    let (command, answer) = find("sem número");
    run.tell(command).await;
    assert_eq!(heard(answer).await, Ok(None));
    // Who was found can be written to at once: what names them was kept.
    assert!(crate::peers::input_peer(&run.folder.store(), &Jid::tg_user(7)).is_some());
    // Typed where a name is asked for, a number finds the same person.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::FindHandle { handle: "+55 11 97777-6666".to_owned(), reply }).await;
    let found = heard(answer).await.unwrap().unwrap();
    assert_eq!((found.jid, found.name.as_deref(), found.flags), (Jid::tg_user(7), Some("Beto"), Some(ChatFlags::NONE)));
}

#[tokio::test]
async fn a_program_says_what_it_takes_and_answers_a_button() {
    let wire = line();
    wire.on(|request: &tl::functions::users::GetFullUser| {
        assert!(matches!(&request.id, tl::enums::InputUser::User(user) if user.user_id == BOT));
        Ok(fixtures::user_full(BOT, Some(vec![("start", "Começar"), ("ajuda", "Como usar")])))
    });
    let mut presses = 0;
    wire.on(move |request: &tl::functions::messages::GetBotCallbackAnswer| {
        assert_eq!((request.msg_id, request.data.as_deref()), (31, Some(&[1u8, 2][..])));
        presses += 1;
        match presses {
            1 => Ok(tl::types::messages::BotCallbackAnswer {
                alert: true,
                has_url: false,
                native_ui: false,
                message: Some("Feito!".to_owned()),
                url: Some(" ".to_owned()),
                cache_time: 0,
            }
            .into()),
            2 => Err(rpc(400, "BOT_RESPONSE_TIMEOUT")),
            _ => Err(rpc(400, "MESSAGE_ID_INVALID")),
        }
    });
    let run = start(Folder::new().signed_in().await, wire).online().await;
    // The program is known from something the service said of it.
    drop(run.wire.push(vec![], vec![bot().into()], vec![]).await);
    let commands = || async {
        let (reply, answer) = oneshot::channel();
        run.tell(Command::BotCommands { chat: Jid::tg_user(BOT), reply }).await;
        heard(answer).await
    };
    let mut known = commands().await;
    // The push may still be on its way to what the account remembers.
    for _ in 0..50 {
        if known.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        known = commands().await;
    }
    let known = known.unwrap();
    assert_eq!(known.len(), 2);
    assert_eq!((known[0].command.as_str(), known[1].description.as_str()), ("start", "Como usar"));

    let press = |id: &str| {
        let (reply, answer) = oneshot::channel();
        let command = Command::PressButton { chat: Jid::tg_user(BOT), id: MessageId::new(id), data: vec![1, 2], reply };
        (command, answer)
    };
    let (command, answer) = press("31");
    run.tell(command).await;
    let said = heard(answer).await.unwrap();
    assert_eq!((said.text.as_deref(), said.alert, said.url), (Some("Feito!"), true, None));
    // A program that says nothing in time took the press all the same.
    let (command, answer) = press("31");
    run.tell(command).await;
    let said = heard(answer).await.unwrap();
    assert!(said.text.is_none() && !said.alert && said.url.is_none());
    let (command, answer) = press("31");
    run.tell(command).await;
    assert!(heard(answer).await.is_err());
    // A message that has not gone yet has no button to press.
    let (command, answer) = press("LOCAL");
    run.tell(command).await;
    assert!(heard(answer).await.is_err());
    assert_eq!(run.wire.count("GetBotCallbackAnswer"), 3);
}

#[tokio::test]
async fn a_channel_shows_what_is_paid_for_and_tells_when_it_was_seen() {
    let wire = line();
    wire.on(|request: &tl::functions::messages::GetSponsoredMessages| {
        let tl::enums::InputPeer::Channel(channel) = &request.peer else { panic!("asked of a channel") };
        if channel.channel_id == CLASS {
            return Ok(tl::enums::messages::SponsoredMessages::Empty);
        }
        let paid = tl::types::SponsoredMessage {
            recommended: false,
            can_report: false,
            random_id: vec![4, 2],
            url: "https://example.org".to_owned(),
            title: "Loja".to_owned(),
            message: "Tudo em oferta".to_owned(),
            entities: None,
            photo: None,
            media: None,
            color: None,
            button_text: "Abrir".to_owned(),
            sponsor_info: Some("Loja Ltda.".to_owned()),
            additional_info: None,
            min_display_duration: None,
            max_display_duration: None,
        };
        Ok(tl::types::messages::SponsoredMessages {
            posts_between: None,
            start_delay: None,
            between_delay: None,
            messages: vec![paid.into()],
            chats: vec![],
            users: vec![],
        }
        .into())
    });
    wire.on(|request: &tl::functions::messages::ViewSponsoredMessage| Ok(request.random_id == [4, 2]));
    wire.on(|request: &tl::functions::messages::ClickSponsoredMessage| Ok(request.random_id == [4, 2]));
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let ask = |chat: Jid| {
        let (reply, answer) = oneshot::channel();
        (Command::Sponsored { chat, reply }, answer)
    };
    let (command, answer) = ask(news());
    run.tell(command).await;
    let shown = heard(answer).await.unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(
        (shown[0].token.clone(), shown[0].text.as_str(), shown[0].sponsor.as_deref()),
        (vec![4, 2], "Tudo em oferta", Some("Loja Ltda."))
    );
    let (command, answer) = ask(Jid::tg_super(CLASS));
    run.tell(command).await;
    assert!(heard(answer).await.unwrap().is_empty());
    let (command, answer) = ask(Jid::tg_channel(404));
    run.tell(command).await;
    assert!(heard(answer).await.is_err());

    run.tell(Command::SponsoredSeen { chat: news(), token: vec![4, 2] }).await;
    run.tell(Command::SponsoredClicked { chat: news(), token: vec![4, 2] }).await;
    run.quiet().await;
    assert_eq!((run.wire.count("ViewSponsoredMessage"), run.wire.count("ClickSponsoredMessage")), (1, 1));
}

#[tokio::test]
async fn who_is_in_a_group_is_asked_as_each_kind_of_group_tells_it() {
    let wire = line();
    let crowd = || -> Vec<tl::enums::User> {
        let gone = tl::types::User { deleted: true, ..fixtures::user(6, "") };
        let beto = tl::types::User { phone: Some("5511977776666".to_owned()), ..fixtures::user(7, "Beto") };
        vec![fixtures::user(ANA, "Ana").into(), gone.into(), beto.into()]
    };
    wire.on(move |request: &tl::functions::channels::GetParticipants| {
        assert!(matches!(&request.channel, tl::enums::InputChannel::Channel(channel) if channel.channel_id == CLASS));
        Ok(tl::types::channels::ChannelParticipants { count: 3, participants: vec![], chats: vec![], users: crowd() }
            .into())
    });
    wire.on(move |request: &tl::functions::messages::GetFullChat| {
        assert_eq!(request.chat_id, GROUP);
        Ok(fixtures::chat_full(GROUP, vec![fixtures::user(ANA, "Ana").into()]))
    });
    let run = start(Folder::new().signed_in().await, wire).online().await;
    let members = |chat: Jid| {
        let (reply, answer) = oneshot::channel();
        (Command::GroupMembers { chat, reply }, answer)
    };
    let (command, answer) = members(Jid::tg_super(CLASS));
    run.tell(command).await;
    let found = heard(answer).await.unwrap().members;
    let who: Vec<(Jid, Option<&str>)> =
        found.iter().map(|member| (member.jid.clone(), member.phone.as_deref())).collect();
    assert_eq!(who, [(ana(), None), (Jid::tg_user(7), Some("5511977776666"))]);
    let (command, answer) = members(Jid::tg_chat(GROUP));
    run.tell(command).await;
    assert_eq!(heard(answer).await.unwrap().members.len(), 1);
    // A person is not a group.
    let (command, answer) = members(ana());
    run.tell(command).await;
    assert!(heard(answer).await.is_err());
}

#[tokio::test]
async fn a_chat_is_taken_away_as_its_kind_asks() {
    let wire = line();
    let mut pieces = 0;
    wire.on(move |request: &tl::functions::messages::DeleteHistory| {
        assert!(!request.revoke && !request.just_clear);
        pieces += 1;
        // The first answer says there is more to take.
        let offset = if pieces == 1 { 40 } else { 0 };
        Ok(tl::types::messages::AffectedHistory { pts: 0, pts_count: 0, offset }.into())
    });
    wire.on(|request: &tl::functions::channels::LeaveChannel| {
        let tl::enums::InputChannel::Channel(channel) = &request.channel else { panic!("a channel to leave") };
        if channel.channel_id == NEWS { Ok(updates()) } else { Err(rpc(400, "USER_NOT_PARTICIPANT")) }
    });
    wire.on(|request: &tl::functions::messages::DeleteChatUser| {
        assert!(request.chat_id == GROUP && matches!(request.user_id, tl::enums::InputUser::UserSelf));
        Ok(updates())
    });
    let run = start(Folder::new().signed_in().await, wire).online().await;
    let delete = |chat: Jid| {
        let (reply, answer) = oneshot::channel();
        (Command::DeleteChat { chat, last: None, reply }, answer)
    };
    // With a person: only the account's copy of the conversation goes.
    let (command, answer) = delete(ana());
    run.tell(command).await;
    assert!(heard(answer).await);
    assert_eq!(run.wire.count("DeleteHistory"), 2);
    // A channel is left; one that was only being looked at is as good as left.
    let (command, answer) = delete(news());
    run.tell(command).await;
    assert!(heard(answer).await);
    let (command, answer) = delete(Jid::tg_super(CLASS));
    run.tell(command).await;
    assert!(heard(answer).await);
    // A small group is left and then taken off the list.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::EndGroup { chat: Jid::tg_chat(GROUP), last: None, reply }).await;
    let ended = heard(answer).await;
    assert!(ended.left && !ended.closed && ended.deleted_everywhere);
    assert_eq!(
        (run.wire.count("DeleteChatUser"), run.wire.count("DeleteHistory"), run.wire.count("LeaveChannel")),
        (1, 3, 2)
    );
}

#[tokio::test]
async fn what_only_other_services_have_is_refused_at_once() {
    let mut run = start(Folder::new().signed_in().await, line()).online().await;
    let (reply, answer) = oneshot::channel();
    run.tell(Command::Settings { reply }).await;
    assert!(heard(answer).await.is_err());
    run.tell(Command::PostStatusText {
        id: MessageId::new("S"),
        text: "olá".to_owned(),
        background: 0,
        link: None,
        to: Vec::new(),
    })
    .await;
    let rejected = run.until(|event| match event {
        Event::Rejected { id, .. } => Some(id),
        _ => None,
    });
    assert_eq!(rejected.await, MessageId::new("S"));
}

#[tokio::test]
async fn the_channel_on_screen_is_looked_at_for_what_was_not_pushed() {
    let folder = Folder::new().signed_in().await;
    let wire = line();
    wire.on(|request: &tl::functions::messages::GetHistory| {
        assert_eq!((request.min_id, request.offset_id), (100, 0));
        let seen = fixtures::message(100, fixtures::peer_channel(NEWS), "novidade");
        let fresh = fixtures::message(101, fixtures::peer_channel(NEWS), "mais uma");
        Ok(tl::types::messages::Messages {
            messages: vec![fresh.into(), seen.into()],
            topics: vec![],
            chats: places(),
            users: vec![],
        }
        .into())
    });
    let (told, mut events) = mpsc::channel(64);
    let ctx = Ctx::new(Arc::clone(&wire), Arc::new(folder.store()), told, ME);
    let chats = places();
    ctx.learn(&ctx.book(&[], &chats)).await;
    while events.try_recv().is_ok() {}
    // Nothing was ever seen of it: there is nothing to be newer than.
    sync::peek(Arc::clone(&ctx), news()).await;
    assert_eq!(wire.count("GetHistory"), 0);
    ctx.state().newest.insert(news(), 100);
    sync::peek(Arc::clone(&ctx), news()).await;
    let Some((origin, messages, committed)) = events.try_recv().ok().and_then(messages_of) else {
        panic!("the new post is told")
    };
    assert_eq!(origin, Origin::Live);
    assert!(committed.is_none());
    let ids: Vec<&str> = messages.iter().map(|message| message.id.as_str()).collect();
    assert_eq!(ids, ["101"]);
    // Told once: the next look asks from there on.
    assert_eq!(ctx.state().newest.get(&news()).copied(), Some(101));
}

/// A chat with nothing but the notice that somebody joined Telegram, and one with an
/// account that was deleted, are named as not worth keeping, and nothing of them is told.
#[tokio::test]
async fn chats_of_joined_notices_and_deleted_accounts_are_unwanted() {
    const BIA: i64 = 12;
    const GONE: i64 = 13;
    let folder = Folder::new().signed_in().await;
    let wire = line();
    wire.on(|request: &tl::functions::messages::GetDialogs| {
        if request.folder_id != Some(0) {
            return Ok(no_chats());
        }
        let joined = fixtures::service(30, fixtures::peer_user(BIA), tl::enums::MessageAction::ContactSignUp);
        let gone = tl::types::User { deleted: true, ..fixtures::user(GONE, "") };
        Ok(tl::types::messages::Dialogs {
            dialogs: vec![
                fixtures::dialog(fixtures::peer_user(ANA), 10).into(),
                fixtures::dialog(fixtures::peer_user(BIA), 30).into(),
                fixtures::dialog(fixtures::peer_user(GONE), 40).into(),
            ],
            messages: vec![
                from_ana(10, "oi").into(),
                joined.into(),
                fixtures::message(40, fixtures::peer_user(GONE), "olá").into(),
            ],
            chats: vec![],
            users: vec![
                fixtures::me(ME).into(),
                fixtures::user(ANA, "Ana").into(),
                fixtures::user(BIA, "Bia").into(),
                gone.into(),
            ],
        }
        .into())
    });
    let (told, mut events) = mpsc::channel(64);
    let ctx = Ctx::new(Arc::clone(&wire), Arc::new(folder.store()), told, ME);
    sync::dialogs(&ctx).await.unwrap();
    drop(ctx);
    let (mut unwanted, mut listed, mut kept) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(event) = events.recv().await {
        match event {
            Event::Unwanted(chats) => unwanted.extend(chats),
            Event::Chats(metas) => listed.extend(metas.into_iter().map(|meta| meta.jid)),
            Event::Messages { messages, .. } => kept.extend(messages.into_iter().map(|message| message.chat)),
            _ => {}
        }
    }
    assert_eq!(unwanted, [Jid::tg_user(BIA), Jid::tg_user(GONE)]);
    assert_eq!(listed, [Jid::tg_user(ANA)]);
    assert_eq!(kept, [Jid::tg_user(ANA)]);
}

const FORUM: i64 = 50;

/// A topic of the group with topics, with how much of it is unread.
fn topic(id: i32, title: &str, top_message: i32, unread_count: i32) -> tl::types::ForumTopic {
    tl::types::ForumTopic {
        my: false,
        closed: false,
        pinned: false,
        short: false,
        hidden: false,
        title_missing: false,
        id,
        date: 1_700_000_000,
        peer: fixtures::peer_channel(FORUM),
        title: title.to_owned(),
        icon_color: 0,
        icon_emoji_id: None,
        top_message,
        read_inbox_max_id: 0,
        read_outbox_max_id: 0,
        unread_count,
        unread_mentions_count: 0,
        unread_reactions_count: 0,
        unread_poll_votes_count: 0,
        from_id: fixtures::peer_user(ANA),
        notify_settings: fixtures::notify(None),
        draft: None,
    }
}

/// A message of the group with topics, under a topic or under none.
fn in_forum(id: i32, topic: Option<i32>, text: &str) -> tl::types::Message {
    tl::types::Message {
        from_id: Some(fixtures::peer_user(ANA)),
        reply_to: topic
            .map(|topic| tl::types::MessageReplyHeader { forum_topic: true, ..fixtures::answering(topic) }.into()),
        ..fixtures::message(id, fixtures::peer_channel(FORUM), text)
    }
}

/// A line whose account is in one group, which sorts its messages into two topics.
fn forum_line() -> Arc<Fake> {
    let wire = line();
    wire.on(|request: &tl::functions::messages::GetDialogs| {
        if request.folder_id != Some(0) {
            return Ok(no_chats());
        }
        let forum = tl::types::Channel { forum: true, ..fixtures::channel(FORUM, "Comunidade", false) };
        Ok(tl::types::messages::Dialogs {
            dialogs: vec![
                tl::types::Dialog { unread_count: 9, ..fixtures::dialog(fixtures::peer_channel(FORUM), 61) }.into(),
            ],
            messages: vec![in_forum(61, Some(40), "oferta").into()],
            chats: vec![forum.into()],
            users: people(),
        }
        .into())
    });
    wire.on(|request: &tl::functions::messages::GetForumTopics| {
        assert_eq!(request.limit, 100);
        let forum = tl::types::Channel { forum: true, ..fixtures::channel(FORUM, "Comunidade", false) };
        Ok(tl::types::messages::ForumTopics {
            order_by_create_date: false,
            count: 2,
            topics: vec![
                tl::types::ForumTopic { closed: true, ..topic(40, "Vendas", 61, 3) }.into(),
                topic(1, "General", 55, 0).into(),
            ],
            messages: vec![in_forum(61, Some(40), "oferta").into(), in_forum(55, None, "bem-vindos").into()],
            chats: vec![forum.into()],
            users: people(),
            pts: 0,
        }
        .into())
    });
    wire
}

#[tokio::test]
async fn a_group_with_topics_is_listed_as_its_topics() {
    let folder = Folder::new().signed_in().await;
    let (told, mut events) = mpsc::channel(64);
    let ctx = Ctx::new(forum_line(), Arc::new(folder.store()), told, ME);
    sync::dialogs(&ctx).await.unwrap();
    drop(ctx);
    let (mut unwanted, mut metas, mut kept) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(event) = events.recv().await {
        match event {
            Event::Unwanted(chats) => unwanted.extend(chats),
            Event::Chats(told) => metas.extend(told),
            Event::Messages { messages, .. } => {
                kept.extend(messages.into_iter().map(|message| (message.chat, message.text)))
            }
            _ => {}
        }
    }
    let group = Jid::tg_super(FORUM);
    let (sales, general) = (Jid::tg_topic(FORUM, 40), Jid::tg_topic(FORUM, 1));
    // What an older version kept of it in one conversation goes, once.
    assert_eq!(unwanted, std::slice::from_ref(&group));
    let of = |jid: &Jid| metas.iter().filter(|meta| meta.jid == *jid).cloned().collect::<Vec<_>>();
    // The group itself has nothing unread: its topics do.
    assert!(of(&group).iter().any(|meta| meta.unread == Some(0)));
    assert!(of(&group).iter().any(|meta| meta.flags.is_some_and(|flags| flags.has(ChatFlags::FORUM))));
    let sales_meta = of(&sales).pop().unwrap();
    assert_eq!((sales_meta.name.as_deref(), sales_meta.unread), (Some("Vendas"), Some(3)));
    assert!(sales_meta.flags.unwrap().has(ChatFlags::READ_ONLY));
    assert_eq!(of(&general).pop().unwrap().name.as_deref(), Some("General"));
    assert!(kept.contains(&(sales.clone(), Some("oferta".to_owned()))));
    assert!(kept.contains(&(general, Some("bem-vindos".to_owned()))));
    assert!(kept.iter().all(|(chat, _)| *chat != group));

    // A later listing does not take it away again.
    let (told, mut events) = mpsc::channel(64);
    let ctx = Ctx::new(forum_line(), Arc::new(folder.store()), told, ME);
    sync::dialogs(&ctx).await.unwrap();
    drop(ctx);
    while let Some(event) = events.recv().await {
        assert!(!matches!(event, Event::Unwanted(_)));
    }
}

#[tokio::test]
async fn what_is_written_and_read_in_a_topic_stays_in_it() {
    let wire = forum_line();
    wire.on(|request: &tl::functions::messages::SendMessage| {
        let Some(tl::enums::InputReplyTo::Message(to)) = &request.reply_to else { panic!("sent outside the topic") };
        assert_eq!((to.reply_to_msg_id, to.top_msg_id), (40, Some(40)));
        let sent = tl::types::UpdateShortSentMessage {
            out: true,
            id: 70,
            pts: 0,
            pts_count: 1,
            date: 1_700_000_500,
            media: None,
            entities: None,
            ttl_period: None,
        };
        Ok(sent.into())
    });
    wire.on(|request: &tl::functions::messages::ReadDiscussion| {
        assert_eq!((request.msg_id, request.read_max_id), (40, 61));
        Ok(true)
    });
    wire.on(|request: &tl::functions::messages::SetTyping| {
        assert_eq!(request.top_msg_id, Some(40));
        Ok(true)
    });
    let mut run = start(Folder::new().signed_in().await, wire).online().await;
    let sales = Jid::tg_topic(FORUM, 40);
    run.tell(Command::SendText {
        chat: sales.clone(),
        id: MessageId::new("LOCAL1"),
        text: "eu quero".to_owned(),
        reply: None,
        link: None,
        bare_link: false,
    })
    .await;
    run.until(accepted).await;
    run.tell(Command::Typing { chat: sales.clone() }).await;
    run.tell(Command::MarkRead {
        chat: sales.clone(),
        messages: vec![ReadTarget { id: MessageId::new("61"), sender: ana() }],
    })
    .await;
    // Leaving a topic would leave the whole group: it is refused.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::DeleteChat { chat: sales, last: None, reply }).await;
    assert!(!heard(answer).await);
    run.quiet().await;
    let asked = run.wire.asked();
    let count = |name: &str| asked.iter().filter(|asked| **asked == name).count();
    assert_eq!((count("ReadDiscussion"), count("SetTyping"), count("LeaveChannel")), (1, 1, 0));
}

/// A folder of the account as the service gives it: people among the contacts, and Ana by name.
fn work_folder() -> tl::types::DialogFilter {
    tl::types::DialogFilter {
        contacts: true,
        non_contacts: false,
        groups: false,
        broadcasts: false,
        bots: false,
        exclude_muted: false,
        exclude_read: false,
        exclude_archived: false,
        title_noanimate: false,
        id: 2,
        title: tl::types::TextWithEntities { text: "Trabalho".to_owned(), entities: Vec::new() }.into(),
        emoticon: None,
        color: None,
        pinned_peers: Vec::new(),
        include_peers: vec![tl::types::InputPeerUser { user_id: ANA, access_hash: 1 }.into()],
        exclude_peers: Vec::new(),
    }
}

fn user_ids(peers: &[tl::enums::InputPeer]) -> Vec<i64> {
    peers
        .iter()
        .filter_map(|peer| match peer {
            tl::enums::InputPeer::User(user) => Some(user.user_id),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_folders_of_the_account_are_read_and_changed_on_the_service() {
    let wire = line();
    wire.on(|_: &tl::functions::messages::GetDialogFilters| {
        Ok(tl::types::messages::DialogFilters {
            tags_enabled: false,
            filters: vec![tl::enums::DialogFilter::Default, work_folder().into()],
        }
        .into())
    });
    let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
    let keep = sent.clone();
    wire.on(move |request: &tl::functions::messages::UpdateDialogFilter| {
        keep.lock().unwrap().push(request.clone());
        Ok(true)
    });
    let mut run = start(Folder::new().signed_in().await, wire);
    let mut person = None;
    let folders = run
        .until(|event| match event {
            Event::Chats(metas) => {
                person = person.or(metas.into_iter().find(|meta| meta.jid == Jid::tg_user(ANA)).and_then(|m| m.flags));
                None
            }
            Event::Folders(folders) => Some(folders),
            _ => None,
        })
        .await;
    // Ana is no contact of the account: what the rule of the folder looks at.
    assert_eq!(person, Some(ChatFlags::NONE));
    let mut work = zapspace_model::Folder::new("2", "Trabalho");
    work.chats.push(Jid::tg_user(ANA));
    work.rules = zapspace_model::FolderRules::CONTACTS;
    assert_eq!(folders, [work]);
    let run = run.online().await;

    // Out of a folder that takes contacts whole, Ana is kept out by name.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::FolderChat { id: "2".into(), chat: Jid::tg_user(ANA), inside: false, reply }).await;
    assert!(heard(answer).await);
    // A new folder takes the first number free, with its first chat in it.
    let (reply, answer) = oneshot::channel();
    let chat = Some(Jid::tg_user(ANA));
    run.tell(Command::SaveFolder { id: None, name: "Estudos".into(), chat, reply }).await;
    assert!(heard(answer).await);
    let (reply, answer) = oneshot::channel();
    run.tell(Command::DeleteFolder { id: "2".into(), reply }).await;
    assert!(heard(answer).await);
    // One that is not there is not changed.
    let (reply, answer) = oneshot::channel();
    run.tell(Command::SaveFolder { id: Some("9".into()), name: "Nada".into(), chat: None, reply }).await;
    assert!(!heard(answer).await);

    let sent = sent.lock().unwrap().clone();
    let filter = |index: usize| match &sent[index].filter {
        Some(tl::enums::DialogFilter::Filter(filter)) => filter.clone(),
        other => panic!("not a folder: {other:?}"),
    };
    let (out, new) = (filter(0), filter(1));
    assert_eq!((out.id, user_ids(&out.include_peers), user_ids(&out.exclude_peers)), (2, vec![], vec![ANA]));
    let tl::enums::TextWithEntities::Entities(title) = &new.title;
    assert_eq!((new.id, title.text.as_str(), user_ids(&new.include_peers)), (3, "Estudos", vec![ANA]));
    assert_eq!((sent[2].id, sent[2].filter.is_none(), sent.len()), (2, true, 3));
}
