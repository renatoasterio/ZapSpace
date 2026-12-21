//! The engine against the in-memory WhatsApp: real archives on disk, real
//! actors, a fake network.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tokio::sync::broadcast;
use tokio::time::{sleep, timeout};
use zapspace_core::{
    AccountHandle, Backends, BackoffConfig, CoreError, Event, Focus, FolderChange, StaticKeys, Timing, Workspace,
    WorkspaceConfig,
};
use zapspace_model::{
    AccountId, Change, Channel, ChatFlags, ChatMeta, ContactInfo, DeliveryStatus, FetchError, Folder, Jid, LinkState,
    LoginAsk, LoginInput, LoginProblem, LoginStep, MediaInfo, MediaPart, Message, MessageChange, MessageId,
    MessageKind, OutgoingMedia, PairingPrompt, Rgb, Secret, SecretKey, Timestamp, Unread,
};
use zapspace_wa::mock::{MockBackend, MockLogin, MockServer, fake_history, fake_incoming};

const ALICE: &str = "5511911112222@s.whatsapp.net";
const BOB: &str = "5511933334444@s.whatsapp.net";
const GREEN: Rgb = Rgb(0x25, 0xd3, 0x66);

struct Harness {
    dir: tempfile::TempDir,
    backend: MockBackend,
    workspace: Workspace,
    events: broadcast::Receiver<Event>,
}

fn fast() -> Timing {
    Timing {
        backoff: BackoffConfig { base: Duration::from_millis(20), max: Duration::from_millis(80), jitter: 0.0 },
        stable_after: Duration::from_millis(200),
        stop_grace: Duration::from_secs(2),
        outbox_max_age: Duration::from_secs(600),
        address_book_after: Duration::from_millis(60),
        avatar_spacing: Duration::from_millis(10),
    }
}

fn keys() -> StaticKeys {
    StaticKeys::new(SecretKey::from_bytes([42; 32]))
}

async fn open_in(dir: &Path, backend: &MockBackend, timing: Timing) -> Workspace {
    let mut config = WorkspaceConfig::new(dir);
    config.timing = timing;
    Workspace::open(config, Arc::new(backend.clone()), &keys()).await.unwrap()
}

async fn harness_with(timing: Timing) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let backend = MockBackend::new();
    let workspace = open_in(dir.path(), &backend, timing).await;
    let events = workspace.subscribe();
    Harness { dir, backend, workspace, events }
}

async fn harness() -> Harness {
    harness_with(fast()).await
}

/// Waits for an event `pick` accepts, failing the test after five seconds.
async fn wait_for<T>(events: &mut broadcast::Receiver<Event>, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("the event channel closed"),
            }
        }
    })
    .await
    .expect("the expected event did not arrive within 5 s")
}

async fn until_state(
    events: &mut broadcast::Receiver<Event>,
    account: AccountId,
    wanted: impl Fn(&LinkState) -> bool,
) -> LinkState {
    wait_for(events, |event| match event {
        Event::LinkChanged { account: id, state } if *id == account && wanted(state) => Some(state.clone()),
        _ => None,
    })
    .await
}

async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let waiting = async {
        while !condition() {
            sleep(Duration::from_millis(5)).await;
        }
    };
    if timeout(Duration::from_secs(5), waiting).await.is_err() {
        panic!("timed out waiting for: {what}");
    }
}

/// Adds an account, scans its QR code and waits until it is online.
async fn add_online(h: &mut Harness, label: &str) -> (AccountHandle, Arc<MockServer>) {
    let account = h.workspace.add_account(label, GREEN, None).await.unwrap();
    let server = h.backend.server(account.id());
    server.set_profile("5511999990001", label);
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Pairing(_))).await;
    server.scan();
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    (account, server)
}

fn status_of(account: &AccountHandle, chat: &Jid, id: &MessageId) -> Option<DeliveryStatus> {
    account.archive().message(chat, id).unwrap().map(|stored| stored.message.status)
}

fn incoming(chat: &str, name: &str) -> zapspace_model::Message {
    fake_incoming(&Jid::new(chat), name, Duration::ZERO)
}

/// A prepared file in the account's outbox, the way the media crate leaves one.
fn prepared(account: &AccountHandle, name: &str, bytes: &[u8]) -> PathBuf {
    let path = account.outbox_dir().unwrap().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn photo(path: &Path, caption: Option<&str>) -> OutgoingMedia {
    OutgoingMedia {
        kind: MessageKind::Image,
        caption: caption.map(str::to_owned),
        info: MediaInfo {
            mime: "image/jpeg".into(),
            size: std::fs::metadata(path).map_or(0, |meta| meta.len()),
            width: 640,
            height: 480,
            thumbnail: Some(vec![0xff, 0xd8, 0xff]),
            ..MediaInfo::default()
        },
        path: path.to_owned(),
        once: false,
    }
}

/// An attachment of ours as the archive would hold it, `age` old.
fn old_attachment(id: &str, age: Duration) -> Message {
    let at = Timestamp::from_millis(Timestamp::now().as_millis() - age.as_millis() as i64);
    Message {
        id: MessageId::new(id),
        chat: Jid::new(ALICE),
        sender: Jid::new(ALICE),
        sender_name: None,
        from_me: true,
        timestamp: at,
        kind: MessageKind::Image,
        text: None,
        status: DeliveryStatus::Pending,
        edited: false,
        forwarded: false,
        media: Some(MediaInfo { mime: "image/jpeg".into(), ..MediaInfo::default() }),
        raw: None,
        quote: None,
        extra: None,
    }
}

fn viewing(account: &AccountHandle, chat: &str, window_active: bool) -> Focus {
    Focus { account: Some(account.id()), chat: Some(Jid::new(chat)), window_active }
}

fn first_notified_chat(event: &Event) -> Option<Jid> {
    match event {
        Event::Notify { chat, .. } => Some(chat.clone()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_account_pairs_syncs_its_history_and_goes_online() {
    let mut h = harness().await;
    let account = h.workspace.add_account("  Empresa  ", GREEN, None).await.unwrap();
    assert_eq!(account.profile().label, "Empresa");
    wait_for(&mut h.events, |e| matches!(e, Event::AccountAdded(p) if p.id == account.id()).then_some(())).await;

    let alice = Jid::new(ALICE);
    let server = h.backend.server(account.id());
    server.set_profile("5511999990001", "Empresa Ltda");
    server.queue_history(fake_history(&alice, "Alice", 40, 30));

    let pairing = until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Pairing(_))).await;
    assert!(matches!(pairing, LinkState::Pairing(PairingPrompt::Qr(_))));
    server.scan();
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    wait_for(&mut h.events, |e| matches!(e, Event::HistoryProgress { percent: 100, .. }).then_some(())).await;

    eventually("the history to be stored", || account.archive().stats().unwrap().messages == 40).await;
    let chat = account.archive().chat(&alice).unwrap().unwrap();
    assert_eq!(chat.unread, 0, "old history is not unread");
    assert_eq!(account.unread(), Unread::default());
    assert_eq!(account.profile().phone.as_deref(), Some("5511999990001"));
    assert_eq!(account.profile().push_name.as_deref(), Some("Empresa Ltda"));
    assert_eq!(account.archive().meta("profile.phone").unwrap().as_deref(), Some("5511999990001"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_message_is_stored_counted_and_announced() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let message = incoming(ALICE, "Alice");
    let id = message.id.clone();
    server.deliver(vec![message]);

    let (chat, announced) = wait_for(&mut h.events, |e| match e {
        Event::Notify { chat, message, .. } => Some((chat.clone(), message.clone())),
        _ => None,
    })
    .await;
    assert_eq!((chat, announced), (Jid::new(ALICE), id));
    let unread = wait_for(&mut h.events, |e| match e {
        Event::UnreadChanged { unread, .. } => Some(*unread),
        _ => None,
    })
    .await;
    assert_eq!(unread, Unread { chats: 1, messages: 1 });
    assert_eq!(account.unread(), unread);
    assert_eq!(h.workspace.unread_total(), unread);
    assert_eq!(account.archive().page(&Jid::new(ALICE), None, 10).unwrap().messages.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_backend_is_told_a_message_is_stored_only_once_it_is() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    let first = incoming(ALICE, "Alice");
    let first_id = first.id.clone();
    server.deliver(vec![first.clone()]);
    eventually("the confirmation", || server.confirmed() == 1).await;
    assert!(account.archive().message(&alice, &first_id).unwrap().is_some(), "confirmed means stored");

    // A repeat (the server sends again what it was not sure about) is stored
    // already, so it is confirmed too, and not stored twice.
    server.deliver(vec![first]);
    eventually("the confirmation of the repeat", || server.confirmed() == 2).await;
    assert_eq!(account.archive().page(&alice, None, 10).unwrap().messages.len(), 1);

    // Offline messages are confirmed the same way when they are finally delivered.
    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    server.deliver(vec![incoming(BOB, "Bob"), incoming(BOB, "Bob")]);
    assert_eq!(server.confirmed(), 2, "nothing is confirmed while nothing is delivered");
    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    eventually("the offline confirmations", || server.confirmed() == 4).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn muted_and_archived_chats_are_counted_but_not_announced() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let (alice, bob) = (Jid::new(ALICE), Jid::new(BOB));

    let mut mute = ChatMeta::new(alice.clone());
    mute.muted_until = Some(Some(Timestamp::MAX));
    server.update_chats(vec![mute]);
    wait_for(&mut h.events, |e| matches!(e, Event::ChatsChanged { chats, .. } if chats.contains(&alice)).then_some(()))
        .await;

    // Events are handled in order, so if Alice's message had been announced
    // it would come before Bob's.
    server.deliver(vec![incoming(ALICE, "Alice")]);
    server.deliver(vec![incoming(BOB, "Bob")]);
    let first = wait_for(&mut h.events, first_notified_chat).await;
    assert_eq!(first, bob);
    assert_eq!(account.archive().chat(&alice).unwrap().unwrap().unread, 1, "still counted in the chat");

    let mut archive = ChatMeta::new(bob.clone());
    archive.archived = Some(true);
    server.update_chats(vec![archive]);
    wait_for(&mut h.events, |e| matches!(e, Event::ChatsChanged { chats, .. } if chats.contains(&bob)).then_some(()))
        .await;
    let carol = "5511955556666@s.whatsapp.net";
    server.deliver(vec![incoming(BOB, "Bob")]);
    server.deliver(vec![incoming(carol, "Carol")]);
    let first = wait_for(&mut h.events, first_notified_chat).await;
    assert_eq!(first, Jid::new(carol));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_chat_on_screen_is_read_as_messages_arrive() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let (alice, bob) = (Jid::new(ALICE), Jid::new(BOB));

    // The account is told to stay quiet when it connects. Moving the focus
    // earlier would be fine too, but then it would only ever hear "online".
    eventually("the quiet presence at connect", || server.presence_log() == [false]).await;
    h.workspace.set_focus(viewing(&account, ALICE, true));
    eventually("presence to follow the focus", || server.presence_log() == [false, true]).await;

    let seen = incoming(ALICE, "Alice");
    let seen_id = seen.id.clone();
    server.deliver(vec![seen]);
    server.deliver(vec![incoming(BOB, "Bob")]);
    let first = wait_for(&mut h.events, first_notified_chat).await;
    assert_eq!(first, bob, "the chat on screen makes no alert");
    assert_eq!(account.archive().chat(&alice).unwrap().unwrap().unread, 0);
    eventually("the read receipt", || server.read_log() == [(alice.clone(), vec![seen_id.clone()])]).await;

    // Looking away, even in the same chat, turns the alerts back on.
    h.workspace.set_focus(viewing(&account, ALICE, false));
    eventually("presence to drop", || server.presence_log() == [false, true, false]).await;
    server.deliver(vec![incoming(ALICE, "Alice")]);
    let again = wait_for(&mut h.events, first_notified_chat).await;
    assert_eq!(again, alice);
    assert_eq!(account.archive().chat(&alice).unwrap().unwrap().unread, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_account_on_screen_appears_online() {
    let mut h = harness().await;
    let (a, server_a) = add_online(&mut h, "Empresa").await;
    let (b, server_b) = add_online(&mut h, "Cliente").await;
    eventually("both to be told they are quiet", || {
        server_a.presence_log() == [false] && server_b.presence_log() == [false]
    })
    .await;

    h.workspace.set_focus(viewing(&a, ALICE, true));
    eventually("A to come forward", || server_a.presence_log() == [false, true]).await;

    h.workspace.set_focus(viewing(&b, ALICE, true));
    eventually("B to take over", || {
        server_a.presence_log() == [false, true, false] && server_b.presence_log() == [false, true]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sent_text_is_stored_pending_then_followed_to_read() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    let id = account.send_text(&alice, "olá, tudo bem?");
    eventually("the server to accept it", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    let sent = server.sent();
    assert_eq!((sent.len(), &sent[0].id, sent[0].text.as_str()), (1, &id, "olá, tudo bem?"));
    let chat = account.archive().chat(&alice).unwrap().unwrap();
    assert!(chat.last_from_me);
    assert_eq!(chat.last_text.as_deref(), Some("olá, tudo bem?"));

    server.receipt(&alice, std::slice::from_ref(&id), DeliveryStatus::Delivered);
    eventually("delivered", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Delivered)).await;
    server.receipt(&alice, std::slice::from_ref(&id), DeliveryStatus::Read);
    eventually("read", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Read)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_goes_out_saying_which_message_it_answers() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let bob = Jid::new(BOB);
    let asked = incoming(BOB, "Bob");
    server.deliver(vec![asked.clone()]);
    eventually("the question to arrive", || account.archive().message(&bob, &asked.id).unwrap().is_some()).await;

    let quote = zapspace_model::Quote::of(&asked);
    let id = account.send_reply(&bob, "é na terça", quote.clone());
    eventually("the server to accept it", || status_of(&account, &bob, &id) == Some(DeliveryStatus::Sent)).await;
    let sent = server.sent();
    assert_eq!((sent.len(), sent[0].answers.as_ref(), sent[0].answers_status), (1, Some(&asked.id), false));
    let stored = account.archive().message(&bob, &id).unwrap().unwrap();
    assert_eq!(stored.message.quote, Some(quote));

    // A status of Bob's is answered in the chat with Bob, and says it is a status.
    let mut posted = incoming(BOB, "Bob");
    posted.chat = Jid::new(Jid::STATUS);
    server.deliver(vec![posted.clone()]);
    let statuses = Jid::new(Jid::STATUS);
    eventually("the status to arrive", || account.archive().message(&statuses, &posted.id).unwrap().is_some()).await;
    let id = account.send_reply(&bob, "💚", zapspace_model::Quote::of(&posted));
    eventually("the server to accept it", || status_of(&account, &bob, &id) == Some(DeliveryStatus::Sent)).await;
    let sent = server.sent();
    assert_eq!((sent[1].chat.clone(), sent[1].answers.as_ref(), sent[1].answers_status), (bob, Some(&posted.id), true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_text_is_marked_failed() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    server.fail_sends(true);
    let id = account.send_text(&alice, "isto não vai");
    eventually("the failure", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Failed)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn texts_written_offline_go_out_when_the_account_is_back() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;

    let id = account.send_text(&alice, "escrita sem rede");
    eventually("the text to be stored", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Pending)).await;
    assert!(server.sent().is_empty());

    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    eventually("the text to go out", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    assert_eq!(server.sent().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_that_waited_too_long_is_not_sent_late() {
    let timing = Timing { outbox_max_age: Duration::from_millis(60), ..fast() };
    let mut h = harness_with(timing).await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    let id = account.send_text(&alice, "velha demais");
    eventually("stored", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Pending)).await;
    sleep(Duration::from_millis(150)).await;

    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    eventually("marked failed", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Failed)).await;
    assert!(server.sent().is_empty());
}

// --- attachments -----------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sticker_takes_its_sound_along_and_both_files_are_let_go() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let path = prepared(&account, "figurinha.webp", &[7; 900]);
    let sound = zapspace_model::sticker_sound_path(&path);
    std::fs::write(&sound, [1; 300]).unwrap();
    let sticker = OutgoingMedia {
        kind: MessageKind::Sticker,
        caption: None,
        info: MediaInfo {
            mime: "image/webp".into(),
            size: 900,
            width: 512,
            height: 512,
            duration_ms: 1500,
            ..MediaInfo::default()
        },
        path: path.clone(),
        once: false,
    };
    assert_eq!(sticker.sound_path().as_deref(), Some(sound.as_path()));

    let id = account.send_media(&alice, sticker);
    eventually("the server to accept it", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    eventually("both files to be let go", || !path.exists() && !sound.exists()).await;

    let sent = server.sent_media();
    assert_eq!((sent[0].kind, sent[0].file_len, sent[0].sound_len), (MessageKind::Sticker, Some(900), Some(300)));
    let stored = account.archive().message(&alice, &id).unwrap().unwrap();
    assert_eq!(stored.message.media.as_ref().unwrap().duration_ms, 1500, "the archive knows it makes a sound");
}

/// Waits for the answer to a `fetch_media` of `id`.
async fn fetched(h: &mut Harness, id: &MessageId, part: MediaPart) -> Result<PathBuf, FetchError> {
    wait_for(&mut h.events, |event| match event {
        Event::MediaFetched { message, part: got, outcome, .. } if message == id && *got == part => {
            Some(outcome.clone())
        }
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_file_of_a_message_is_brought_once_and_found_again_without_the_network() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let mut photo = old_attachment("3EB0FOTO", Duration::from_secs(60));
    photo.raw = Some(b"keys-of-the-photo".to_vec());
    let id = photo.id.clone();
    server.deliver(vec![photo]);
    eventually("the message to be stored", || account.archive().message(&alice, &id).unwrap().is_some()).await;

    // The server has it: it comes, into the private folder, whole.
    server.host_file(b"keys-of-the-photo", MediaPart::Main, vec![9; 4321]);
    account.fetch_media(&alice, &id, MediaPart::Main);
    let path = fetched(&mut h, &id, MediaPart::Main).await.expect("the photo comes");
    assert_eq!(std::fs::read(&path).unwrap(), vec![9; 4321]);
    assert!(path.parent().unwrap().ends_with("viewing"));
    assert!(!path.to_string_lossy().contains("3EB0"), "the name says nothing about the message");
    let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
    assert_eq!(leftovers.len(), 1, "no half-made file stays behind");

    // Asked again: the same file, and the server is not bothered.
    account.fetch_media(&alice, &id, MediaPart::Main);
    assert_eq!(fetched(&mut h, &id, MediaPart::Main).await.as_ref(), Ok(&path));
    assert_eq!(server.fetched().len(), 1);

    // What it does not have, and what is not a file at all.
    account.fetch_media(&alice, &id, MediaPart::StickerSound);
    assert_eq!(fetched(&mut h, &id, MediaPart::StickerSound).await, Err(FetchError::NotMedia));
    let mut expired = old_attachment("3EB0VELHA", Duration::from_secs(30));
    expired.raw = Some(b"keys-the-server-forgot".to_vec());
    let expired_id = expired.id.clone();
    server.deliver(vec![expired]);
    eventually("the second to be stored", || account.archive().message(&alice, &expired_id).unwrap().is_some()).await;
    account.fetch_media(&alice, &expired_id, MediaPart::Main);
    assert_eq!(fetched(&mut h, &expired_id, MediaPart::Main).await, Err(FetchError::Gone));
    account.fetch_media(&alice, &MessageId::new("3EB0NUNCA"), MediaPart::Main);
    assert_eq!(fetched(&mut h, &MessageId::new("3EB0NUNCA"), MediaPart::Main).await, Err(FetchError::NotMedia));

    // Offline: what is already here still opens, the rest says why not.
    account.stop();
    until_state(&mut h.events, account.id(), |state| matches!(state, LinkState::Stopped)).await;
    account.fetch_media(&alice, &id, MediaPart::Main);
    assert_eq!(fetched(&mut h, &id, MediaPart::Main).await.as_ref(), Ok(&path));
    account.fetch_media(&alice, &expired_id, MediaPart::Main);
    assert_eq!(fetched(&mut h, &expired_id, MediaPart::Main).await, Err(FetchError::Offline));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_sent_to_be_seen_once_is_opened_one_time_and_never_brought_again() {
    use zapspace_model::{Extra, Once};

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let mut photo = old_attachment("3EB0UNICA", Duration::from_secs(60));
    photo.raw = Some(b"keys-of-the-secret".to_vec());
    photo.from_me = false;
    photo.status = DeliveryStatus::Delivered;
    photo.extra = Some(Extra { once: Some(Once::Sealed), ..Extra::default() });
    let id = photo.id.clone();
    server.deliver(vec![photo]);
    eventually("the message to be stored", || account.archive().message(&alice, &id).unwrap().is_some()).await;
    server.host_file(b"keys-of-the-secret", MediaPart::Main, vec![5; 777]);

    // Nobody asked to open it: it is not brought (to be shown small, to be written down).
    account.fetch_media_unasked(&alice, &id, MediaPart::Main);
    assert_eq!(fetched(&mut h, &id, MediaPart::Main).await, Err(FetchError::NotMedia));
    assert!(server.fetched().is_empty());
    // And it is not sent on.
    account.forward(&alice, &id, &[Jid::new(BOB)]);

    // The user opens it: it comes, and whoever sent it is told.
    account.fetch_media(&alice, &id, MediaPart::Main);
    let path = fetched(&mut h, &id, MediaPart::Main).await.expect("it comes, the one time");
    account.open_once(&alice, &id);
    eventually("the sender to be told", || server.opened_once_log() == [(alice.clone(), id.clone())]).await;
    let stored = account.archive().message(&alice, &id).unwrap().unwrap().message;
    assert_eq!((stored.once(), stored.raw), (Some(Once::Opened), None));

    // Asked again, even with the file still there: no, and the file goes.
    account.fetch_media(&alice, &id, MediaPart::Main);
    assert_eq!(fetched(&mut h, &id, MediaPart::Main).await, Err(FetchError::NotMedia));
    assert!(!path.exists());
    account.open_once(&alice, &id);
    account.fetch_media(&alice, &MessageId::new("3EB0NUNCA"), MediaPart::Main);
    assert_eq!(fetched(&mut h, &MessageId::new("3EB0NUNCA"), MediaPart::Main).await, Err(FetchError::NotMedia));
    assert_eq!(server.opened_once_log().len(), 1, "told once");
    assert!(server.forwarded().is_empty(), "never sent on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_goes_to_be_seen_once_says_so_and_is_not_kept_to_be_opened_here() {
    use zapspace_model::Once;

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let path = prepared(&account, "segredo.jpg", &[7; 1234]);
    let mut media = photo(&path, None);
    media.once = true;
    let id = account.send_media(&alice, media);
    eventually("the prepared file to leave the outbox", || !path.exists()).await;

    let sent = server.sent_media();
    assert_eq!((sent.len(), sent[0].once, sent[0].file_len), (1, true, Some(1234)));
    let stored = account.archive().message(&alice, &id).unwrap().unwrap();
    assert_eq!((stored.message.once(), stored.message.raw.clone()), (Some(Once::Sealed), None));
    assert_eq!(account.archive().thumbnail(stored.seq).unwrap(), None, "no preview is kept of it");
    account.fetch_media(&alice, &id, MediaPart::Main);
    assert_eq!(fetched(&mut h, &id, MediaPart::Main).await, Err(FetchError::NotMedia));
    assert!(server.fetched().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_just_sent_opens_without_a_download_and_nothing_readable_outlives_the_session() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let path = prepared(&account, "foto.jpg", &[7; 1234]);
    let id = account.send_media(&alice, photo(&path, None));
    eventually("the prepared file to leave the outbox", || !path.exists()).await;

    account.fetch_media(&alice, &id, MediaPart::Main);
    let kept = fetched(&mut h, &id, MediaPart::Main).await.expect("it is at hand");
    assert_eq!(std::fs::read(&kept).unwrap(), vec![7; 1234]);
    assert!(server.fetched().is_empty(), "nothing was downloaded");

    h.workspace.shutdown().await;
    assert!(!kept.exists(), "the folder is emptied when the account stops");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sent_attachment_is_uploaded_recorded_and_its_prepared_file_let_go() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let path = prepared(&account, "foto.jpg", &[7; 1234]);

    let id = account.send_media(&alice, photo(&path, Some("olha só")));
    eventually("the server to accept it", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    eventually("the prepared file to be let go", || !path.exists()).await;

    let sent = server.sent_media();
    assert_eq!(sent.len(), 1);
    assert_eq!((&sent[0].id, sent[0].kind, sent[0].caption.as_deref()), (&id, MessageKind::Image, Some("olha só")));
    assert_eq!(sent[0].file_len, Some(1234), "the file was there when the backend read it");
    assert_eq!((sent[0].info.width, sent[0].info.height), (640, 480));

    let stored = account.archive().message(&alice, &id).unwrap().unwrap();
    assert!(stored.message.from_me);
    assert_eq!((stored.message.kind, stored.message.text.as_deref()), (MessageKind::Image, Some("olha só")));
    let media = stored.message.media.as_ref().expect("the facts of the attachment are kept");
    assert_eq!((media.mime.as_str(), media.width, media.height), ("image/jpeg", 640, 480));
    let record = format!("sent:{}", id.as_str());
    assert_eq!(stored.message.raw.as_deref(), Some(record.as_bytes()), "the backend's record is kept");
    assert_eq!(account.archive().thumbnail(stored.seq).unwrap(), Some(vec![0xff, 0xd8, 0xff]));
    assert!(account.archive().outbox_files().unwrap().is_empty());

    let chat = account.archive().chat(&alice).unwrap().unwrap();
    assert_eq!((chat.last_from_me, chat.last_kind), (true, MessageKind::Image));
    assert_eq!(chat.last_text.as_deref(), Some("olha só"));

    server.receipt(&alice, std::slice::from_ref(&id), DeliveryStatus::Read);
    eventually("read", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Read)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_attachment_is_marked_failed_and_keeps_its_file_for_another_try() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let path = prepared(&account, "foto.jpg", &[7; 100]);
    server.fail_sends(true);

    let id = account.send_media(&alice, photo(&path, None));
    eventually("the failure", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Failed)).await;
    sleep(Duration::from_millis(50)).await;
    assert!(path.exists(), "a failed attachment can still be sent again");
    assert_eq!(account.archive().outbox_files().unwrap(), vec![path]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_failed_is_sent_again_when_asked_or_thrown_away_with_its_file() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let kept = prepared(&account, "foto.jpg", &[7; 100]);
    let dropped = prepared(&account, "outra.jpg", &[8; 100]);
    server.fail_sends(true);
    let text = account.send_text(&alice, "isto vai na segunda");
    let photo_id = account.send_media(&alice, photo(&kept, None));
    let other = account.send_media(&alice, photo(&dropped, None));
    for id in [&text, &photo_id, &other] {
        eventually("the failure", || status_of(&account, &alice, id) == Some(DeliveryStatus::Failed)).await;
    }

    // Asked again with the server still refusing, they fail again; nothing is lost.
    account.retry_send(&alice, &photo_id);
    sleep(Duration::from_millis(150)).await;
    eventually("failed again", || status_of(&account, &alice, &photo_id) == Some(DeliveryStatus::Failed)).await;
    assert!(kept.exists());

    server.fail_sends(false);
    let (texts, files) = (server.sent().len(), server.sent_media().len());
    account.retry_send(&alice, &text);
    account.retry_send(&alice, &photo_id);
    eventually("the text went", || status_of(&account, &alice, &text) == Some(DeliveryStatus::Sent)).await;
    eventually("the photo went", || status_of(&account, &alice, &photo_id) == Some(DeliveryStatus::Sent)).await;
    assert_eq!(server.sent().len(), texts + 1, "once each");
    assert_eq!(server.sent_media().len(), files + 1);

    account.discard_send(&alice, &other);
    eventually("thrown away", || account.archive().message(&alice, &other).unwrap().is_none()).await;
    eventually("its file too", || !dropped.exists()).await;
    // What was sent is not thrown away, whoever asks.
    account.discard_send(&alice, &text);
    sleep(Duration::from_millis(100)).await;
    assert!(account.archive().message(&alice, &text).unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_says_how_far_it_is_and_stops_when_the_user_gives_up() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    // Slow enough for the user to change their mind half way.
    server.set_latency(Duration::from_secs(30));
    let path = prepared(&account, "video.mp4", &[3; 2000]);
    let id = account.send_media(&alice, photo(&path, None));
    let percent = wait_for(&mut h.events, |event| match event {
        Event::SendProgress { message, percent, .. } if *message == id => Some(*percent),
        _ => None,
    })
    .await;
    assert_eq!(percent, 50);

    account.cancel_send(&alice, &id);
    eventually("the message to stop waiting", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Failed))
        .await;
    assert!(path.exists(), "the prepared file stays, for another try");

    // The backend heard it: the next thing goes out at once instead of after the long upload.
    server.set_latency(Duration::from_millis(1));
    let next = account.send_text(&alice, "deixa pra lá");
    eventually("the next message to go out", || status_of(&account, &alice, &next) == Some(DeliveryStatus::Sent)).await;
    assert_eq!(status_of(&account, &alice, &id), Some(DeliveryStatus::Failed));

    // And it can still be sent after all.
    account.retry_send(&alice, &id);
    eventually("sent on the second try", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    eventually("the prepared file to be let go", || !path.exists()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_given_up_on_while_offline_does_not_go_out_later() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;

    let kept = account.send_text(&alice, "esta vai");
    let dropped = account.send_text(&alice, "esta não");
    for id in [&kept, &dropped] {
        eventually("stored", || status_of(&account, &alice, id) == Some(DeliveryStatus::Pending)).await;
    }
    account.cancel_send(&alice, &dropped);
    eventually("given up", || status_of(&account, &alice, &dropped) == Some(DeliveryStatus::Failed)).await;

    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    eventually("sent", || status_of(&account, &alice, &kept) == Some(DeliveryStatus::Sent)).await;
    assert_eq!(server.send_order(), vec![kept]);
    assert_eq!(status_of(&account, &alice, &dropped), Some(DeliveryStatus::Failed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_author_edits_or_takes_back_changes_here_too() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let message = incoming(ALICE, "Alice");
    let id = message.id.clone();
    server.deliver(vec![message]);
    eventually("stored", || account.archive().message(&alice, &id).unwrap().is_some()).await;
    let by = |who: &str, change: Change| MessageChange {
        chat: alice.clone(),
        id: id.clone(),
        by: Jid::new(who),
        by_me: false,
        change,
    };

    // Somebody who did not write it is not obeyed; its author is.
    server.change(vec![
        by("5511900000000@s.whatsapp.net", Change::Revoked),
        by(ALICE, Change::Edited("corrigido".into())),
    ]);
    eventually("the new words", || {
        let stored = account.archive().message(&alice, &id).unwrap().unwrap().message;
        stored.edited && stored.text.as_deref() == Some("corrigido")
    })
    .await;
    assert_eq!(account.archive().chat(&alice).unwrap().unwrap().last_text.as_deref(), Some("corrigido"));

    server.change(vec![by(ALICE, Change::Revoked)]);
    eventually("taken back", || {
        account.archive().message(&alice, &id).unwrap().unwrap().message.kind == MessageKind::Revoked
    })
    .await;
    assert_eq!(account.archive().chat(&alice).unwrap().unwrap().last_text, None);
}

const HIDDEN: &str = "79595088924837@lid";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_name_replaces_the_number_and_the_name_a_person_gave_themselves() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    server.deliver(vec![incoming(ALICE, "Alice do zap")]);
    wait_for(&mut h.events, first_notified_chat).await;
    assert_eq!(account.archive().chat(&alice).unwrap().unwrap().name.as_deref(), Some("Alice do zap"));

    let saved = ContactInfo { name: Some("Alice Contabilidade".into()), ..ContactInfo::new(alice.clone()) };
    server.tell_contacts(vec![saved.clone()]);
    wait_for(&mut h.events, |e| matches!(e, Event::ContactsChanged { .. }).then_some(())).await;
    assert_eq!(account.archive().chat(&alice).unwrap().unwrap().name.as_deref(), Some("Alice Contabilidade"));
    let page = account.archive().page(&alice, None, 10).unwrap();
    assert_eq!(page.messages[0].message.sender_name.as_deref(), Some("Alice Contabilidade"));

    // Told again, it is not news, and nobody is woken up for it.
    server.tell_contacts(vec![saved]);
    server.deliver(vec![incoming(BOB, "Bob")]);
    let next = wait_for(&mut h.events, |e| match e {
        Event::ContactsChanged { .. } => Some("contacts"),
        Event::Notify { .. } => Some("message"),
        _ => None,
    })
    .await;
    assert_eq!(next, "message");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_group_the_account_joined_after_it_was_linked_gets_its_name() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Pessoal").await;
    let family = Jid::new("120363000000000041@g.us");
    let never_opened = Jid::new("120363000000000042@g.us");
    server.set_group_name(&family, "Asterios");
    server.set_group_name(&never_opened, "Condomínio");
    eventually("the names to be asked for on connecting", || server.group_names_asks() == 1).await;

    // The messages of a group do not say what it is called: the server is asked.
    server.deliver(vec![incoming(family.as_str(), "Raphael Fernandes")]);
    let name = |jid: &Jid| account.archive().chat(jid).unwrap().and_then(|chat| chat.name);
    eventually("the name of the group", || name(&family).as_deref() == Some("Asterios")).await;
    assert_eq!(server.group_names_asks(), 2);
    // A group the account is in and never wrote or heard in gets no chat for it.
    assert_eq!(account.archive().chat(&never_opened).unwrap(), None);

    // Once looked at, more messages ask nothing more.
    server.deliver(vec![incoming(family.as_str(), "Hiago Araújo")]);
    sleep(Duration::from_millis(200)).await;
    assert_eq!(server.group_names_asks(), 2);

    // Somebody renames it while the account is connected.
    server.rename_group(&family, "Família Asterio");
    eventually("the new name", || name(&family).as_deref() == Some("Família Asterio")).await;
    h.workspace.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_knows_nobody_finds_numbers_and_asks_for_the_address_book_once() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let id = account.id();
    let hidden = Jid::new(HIDDEN);
    // A chat under an address that hides the number, with nothing known about it.
    let mut message = incoming(HIDDEN, "x");
    message.sender_name = None;
    server.deliver(vec![message]);
    wait_for(&mut h.events, first_notified_chat).await;
    let chat = account.archive().chat(&hidden).unwrap().unwrap();
    assert_eq!((chat.name, chat.phone), (None, None));
    eventually("the address book to be asked for", || server.address_book_asks() == 1).await;

    // The next time the app runs, the device knows the number and the phone has the name.
    h.workspace.shutdown().await;
    drop(account);
    server.know_number(&hidden, "5511955556666");
    let person = Jid::new("5511955556666@s.whatsapp.net");
    let again = open_in(h.dir.path(), &h.backend, fast()).await;
    let account = again.account(id).unwrap();
    // The chat moves to where the chats of a number are kept.
    eventually("the number", || account.archive().chat(&person).unwrap().is_some()).await;
    assert_eq!(account.archive().chat(&hidden).unwrap(), None);
    server.tell_contacts(vec![ContactInfo { name: Some("Carla Obras".into()), ..ContactInfo::new(person.clone()) }]);
    eventually("the name", || account.archive().chat(&person).unwrap().unwrap().name.as_deref() == Some("Carla Obras"))
        .await;
    sleep(Duration::from_millis(150)).await;
    assert_eq!(server.address_book_asks(), 1, "asked once in the life of the archive");
    again.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_person_has_one_chat_whichever_address_a_message_comes_under() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let hidden = Jid::new(HIDDEN);
    let alice = Jid::new(ALICE);
    server.deliver(vec![incoming(ALICE, "Alice")]);
    wait_for(&mut h.events, first_notified_chat).await;
    server.deliver(vec![incoming(HIDDEN, "Alice")]);
    wait_for(&mut h.events, first_notified_chat).await;
    assert_eq!(account.archive().chats(Default::default(), 10).unwrap().len(), 2);

    // The number behind the address becomes known: the two chats are one.
    server.tell_contacts(vec![ContactInfo { phone: Some("5511911112222".into()), ..ContactInfo::new(hidden.clone()) }]);
    wait_for(&mut h.events, |e| matches!(e, Event::ContactsChanged { .. }).then_some(())).await;
    let chats = account.archive().chats(Default::default(), 10).unwrap();
    assert_eq!((chats.len(), &chats[0].jid, chats[0].unread), (1, &alice, 2));

    // And what comes later under the hidden address is announced and kept in that chat.
    let mut late = incoming(HIDDEN, "Alice");
    late.text = Some("mais uma".into());
    server.deliver(vec![late]);
    assert_eq!(wait_for(&mut h.events, first_notified_chat).await, alice);
    let chats = account.archive().chats(Default::default(), 10).unwrap();
    assert_eq!((chats.len(), chats[0].last_text.as_deref()), (1, Some("mais uma")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_is_asked_for_once_kept_and_asked_again_when_it_changes() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let (alice, bob) = (Jid::new(ALICE), Jid::new(BOB));
    server.set_avatar(&alice, Some(vec![1, 2, 3]));
    wait_for(&mut h.events, |e| matches!(e, Event::AvatarChanged { .. }).then_some(())).await;

    for _ in 0..3 {
        account.want_avatar(&alice);
        account.want_avatar(&bob);
    }
    eventually("both answers", || {
        account.archive().avatar(&alice).unwrap().is_some() && account.archive().avatar(&bob).unwrap().is_some()
    })
    .await;
    assert_eq!(account.archive().avatar(&alice).unwrap().unwrap().0.as_deref(), Some(&[1u8, 2, 3][..]));
    assert_eq!(account.archive().avatar(&bob).unwrap().unwrap().0, None, "no picture is an answer too");
    assert_eq!(server.avatar_asks(), vec![alice.clone(), bob.clone()], "each asked once");

    // A new picture makes the kept one due, and it is brought when wanted again.
    server.set_avatar(&alice, Some(vec![9, 9]));
    eventually("the kept one to be due", || {
        account.archive().avatar(&alice).unwrap().unwrap().1 == Timestamp::from_millis(0)
    })
    .await;
    // The window hears that the answer changed, and wants the picture again when it draws it.
    eventually("the new picture to be asked for", || {
        account.want_avatar(&alice);
        server.avatar_asks().len() == 3
    })
    .await;
    eventually("the new picture", || {
        account.archive().avatar(&alice).unwrap().unwrap().0.as_deref() == Some(&[9u8, 9][..])
    })
    .await;
    assert_eq!(server.avatar_asks().len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn our_own_message_is_edited_and_taken_back_only_when_the_server_agrees() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let id = account.send_text(&alice, "chego as 10");
    eventually("sent", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    let text_now = |account: &AccountHandle| account.archive().message(&alice, &id).unwrap().unwrap().message;

    // Refused: nothing changes, and the window is told.
    server.fail_sends(true);
    account.edit_message(&alice, &id, "chego às 11");
    let refused = wait_for(&mut h.events, |event| match event {
        Event::ChangeRefused { message, .. } => Some(message.clone()),
        _ => None,
    })
    .await;
    assert_eq!(refused, id);
    assert_eq!((text_now(&account).text.as_deref(), text_now(&account).edited), (Some("chego as 10"), false));

    server.fail_sends(false);
    account.edit_message(&alice, &id, "chego às 11");
    eventually("edited", || text_now(&account).edited).await;
    assert_eq!(text_now(&account).text.as_deref(), Some("chego às 11"));

    account.revoke_message(&alice, &id);
    eventually("taken back", || text_now(&account).kind == MessageKind::Revoked).await;
    assert_eq!(
        server.changed().into_iter().map(|(_, _, change)| change).collect::<Vec<_>>(),
        vec![Change::Edited("chego às 11".into()), Change::Edited("chego às 11".into()), Change::Revoked]
    );

    // Offline, it is refused at once instead of going out late.
    let late = account.send_text(&alice, "outra");
    eventually("sent", || status_of(&account, &alice, &late) == Some(DeliveryStatus::Sent)).await;
    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    account.revoke_message(&alice, &late);
    let refused = wait_for(&mut h.events, |event| match event {
        Event::ChangeRefused { message, .. } => Some(message.clone()),
        _ => None,
    })
    .await;
    assert_eq!(refused, late);
    assert_eq!(account.archive().message(&alice, &late).unwrap().unwrap().message.kind, MessageKind::Text);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachments_and_texts_written_offline_go_out_in_the_order_they_were_written() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;

    let path = prepared(&account, "foto.jpg", &[1; 50]);
    let first = account.send_text(&alice, "primeiro");
    let second = account.send_media(&alice, photo(&path, Some("segundo")));
    let third = account.send_text(&alice, "terceiro");
    for id in [&first, &second, &third] {
        eventually("stored", || status_of(&account, &alice, id) == Some(DeliveryStatus::Pending)).await;
    }
    assert!(server.send_order().is_empty());
    assert!(path.exists());

    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    for id in [&first, &second, &third] {
        eventually("sent", || status_of(&account, &alice, id) == Some(DeliveryStatus::Sent)).await;
    }
    assert_eq!(server.send_order(), vec![first, second, third]);
    eventually("the prepared file to be let go", || !path.exists()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attachment_that_waited_too_long_is_not_sent_late() {
    let timing = Timing { outbox_max_age: Duration::from_millis(60), ..fast() };
    let mut h = harness_with(timing).await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    let path = prepared(&account, "foto.jpg", &[1; 50]);
    let id = account.send_media(&alice, photo(&path, None));
    eventually("stored", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Pending)).await;
    sleep(Duration::from_millis(150)).await;

    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    eventually("marked failed", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Failed)).await;
    assert!(server.sent_media().is_empty());
    assert!(path.exists(), "the file stays, so the user can still send it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attachment_whose_file_vanished_fails_without_bothering_the_backend() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);

    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    let path = prepared(&account, "foto.jpg", &[1; 50]);
    let id = account.send_media(&alice, photo(&path, None));
    eventually("stored", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Pending)).await;
    std::fs::remove_file(&path).unwrap();

    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    eventually("marked failed", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Failed)).await;
    assert!(server.sent_media().is_empty(), "there was nothing to upload");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_engine_never_deletes_a_file_that_is_not_in_its_outbox() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let pictures = h.dir.path().join("Fotos");
    std::fs::create_dir(&pictures).unwrap();
    let original = pictures.join("minha-foto.jpg");
    std::fs::write(&original, [9; 321]).unwrap();

    let id = account.send_media(&alice, photo(&original, None));
    eventually("the server to accept it", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    eventually("the bookkeeping to finish", || {
        account.archive().message(&alice, &id).unwrap().is_some_and(|stored| stored.message.raw.is_some())
            && account.archive().outbox_files().unwrap().is_empty()
    })
    .await;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(std::fs::read(&original).unwrap(), vec![9; 321], "the user's own file is untouched");
    assert_eq!(server.sent_media()[0].file_len, Some(321));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_outbox_is_swept_when_an_account_starts() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let week = Duration::from_secs(7 * 24 * 3600);

    // A leftover nobody refers to (a crash between preparing and queueing), one
    // old enough to be sure of, one a moment old: the window may be queueing it.
    let stale = prepared(&account, "sobra-antiga.jpg", b"x");
    File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    let fresh = prepared(&account, "sobra-recente.jpg", b"x");
    // The scratch folders of the media crate: one a crash left long ago, one in use right now,
    // and a folder that is none of ours.
    let outbox = account.outbox_dir().unwrap();
    let old_scratch = outbox.join(".work-velha");
    std::fs::create_dir(&old_scratch).unwrap();
    std::fs::write(old_scratch.join("converted.jpg"), b"x").unwrap();
    folder_handle(&old_scratch).set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    let live_scratch = outbox.join(".work-agora");
    std::fs::create_dir(&live_scratch).unwrap();
    let strangers = outbox.join("pasta-de-outro");
    std::fs::create_dir(&strangers).unwrap();
    folder_handle(&strangers).set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    // What the archive refers to, in each state it can be in.
    let waiting = prepared(&account, "esperando.jpg", b"x");
    let failed_long_ago = prepared(&account, "falhou-faz-tempo.jpg", b"x");
    let failed_just_now = prepared(&account, "falhou-agora.jpg", b"x");
    let already_sent = prepared(&account, "ja-enviada.jpg", b"x");
    let archive = account.archive();
    for (id, age, file, status) in [
        ("WAIT", Duration::from_secs(5), &waiting, DeliveryStatus::Pending),
        ("OLD", week * 2, &failed_long_ago, DeliveryStatus::Failed),
        ("NEW", Duration::from_secs(60), &failed_just_now, DeliveryStatus::Failed),
        ("SENT", Duration::from_secs(30), &already_sent, DeliveryStatus::Sent),
    ] {
        archive.queue_media(&old_attachment(id, age), file).unwrap();
        if status != DeliveryStatus::Pending {
            archive.set_status(&alice, &MessageId::new(id), status).unwrap();
        }
    }

    // Restart with the network down, so that the waiting one is not sent (and
    // its file let go) before we get to look.
    server.refuse_connections(true);
    h.workspace.shutdown().await;
    drop(account);
    let again = open_in(h.dir.path(), &h.backend, fast()).await;

    eventually("the leftovers to be swept", || !stale.exists()).await;
    assert!(!failed_long_ago.exists(), "failed a long time ago");
    assert!(!already_sent.exists(), "the server has it");
    assert!(fresh.exists(), "too young to be sure it is a leftover");
    assert!(!old_scratch.exists(), "an old scratch folder is swept with what is in it");
    assert!(live_scratch.exists(), "a scratch folder in use is left alone");
    assert!(strangers.exists(), "a folder that is not a scratch folder is not ours to delete");
    assert!(waiting.exists(), "still to be sent");
    assert!(failed_just_now.exists(), "failed recently, the user may still retry it");
    let mut kept = again.accounts()[0].archive().outbox_files().unwrap();
    kept.sort();
    let mut expected = vec![waiting, failed_just_now];
    expected.sort();
    assert_eq!(kept, expected);
    again.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dead_or_panicking_backend_is_restarted() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    assert_eq!(server.starts(), 1);

    server.kill();
    let attempt = until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    assert_eq!(attempt, LinkState::Reconnecting { attempt: 1 });
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    assert_eq!(server.starts(), 2);

    server.panic();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    assert_eq!(server.starts(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_failures_back_off_instead_of_hammering() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    server.refuse_connections(true);
    let started = tokio::time::Instant::now();
    server.kill();

    // Attempts 1, 2, 3… wait 20, 40, 80 ms before retrying. The third
    // "reconnecting" can only be announced after the first two waits, so it
    // cannot arrive sooner than 20 + 40 ms after the failure, however slow the
    // machine is.
    for expected in 1..=3 {
        let state = until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
        assert_eq!(state, LinkState::Reconnecting { attempt: expected });
    }
    assert!(started.elapsed() >= Duration::from_millis(60), "retried after only {:?}", started.elapsed());
    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_account_crashing_does_not_touch_the_others() {
    let mut h = harness().await;
    let (a, server_a) = add_online(&mut h, "Empresa").await;
    let (b, server_b) = add_online(&mut h, "Cliente").await;

    server_a.panic();
    server_b.deliver(vec![incoming(ALICE, "Alice")]);
    let account = wait_for(&mut h.events, |e| match e {
        Event::Notify { account, .. } => Some(*account),
        _ => None,
    })
    .await;
    assert_eq!(account, b.id());
    assert_eq!(b.link_state(), LinkState::Online);

    // A's restart may already have finished while B's alert was in flight, so
    // read its state instead of waiting for an event that could have passed.
    eventually("A to come back", || server_a.starts() == 2 && a.link_state().is_online()).await;
    assert_eq!(server_b.starts(), 1, "B was never restarted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn being_unlinked_from_the_phone_is_final_until_the_user_acts() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;

    server.log_out();
    until_state(&mut h.events, account.id(), |s| *s == LinkState::LoggedOut).await;
    sleep(Duration::from_millis(300)).await;
    assert_eq!(server.starts(), 1, "no retries after a logout");
    assert_eq!(account.link_state(), LinkState::LoggedOut);

    account.start(None);
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Pairing(_))).await;
    server.scan();
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    assert_eq!(server.starts(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_disconnects_and_starting_reconnects() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;

    account.stop();
    until_state(&mut h.events, account.id(), |s| *s == LinkState::Stopped).await;
    sleep(Duration::from_millis(200)).await;
    assert_eq!(server.starts(), 1, "a stopped account stays stopped");

    let id = account.send_text(&Jid::new(ALICE), "enquanto parado");
    eventually("stored while stopped", || status_of(&account, &Jid::new(ALICE), &id) == Some(DeliveryStatus::Pending))
        .await;

    account.start(None);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    eventually("sent after the start", || status_of(&account, &Jid::new(ALICE), &id) == Some(DeliveryStatus::Sent))
        .await;
    assert_eq!(server.starts(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_burst_of_offline_messages_is_one_alert_per_chat() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;

    // The network is down until the test says otherwise, so every message
    // waits on the server and arrives as part of one offline batch.
    server.refuse_connections(true);
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    for _ in 0..5 {
        server.deliver(vec![incoming(ALICE, "Alice")]);
    }
    for _ in 0..2 {
        server.deliver(vec![incoming(BOB, "Bob")]);
    }
    server.refuse_connections(false);
    until_state(&mut h.events, account.id(), LinkState::is_online).await;

    let mut alerts = Vec::new();
    wait_for(&mut h.events, |e| {
        if let Some(chat) = first_notified_chat(e) {
            alerts.push(chat);
        }
        matches!(e, Event::UnreadChanged { unread, .. } if unread.messages == 7).then_some(())
    })
    .await;
    alerts.sort();
    assert_eq!(alerts, [Jid::new(ALICE), Jid::new(BOB)]);
    assert_eq!(account.unread(), Unread { chats: 2, messages: 7 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_read_on_the_phone_is_read_here_too() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let (alice, bob) = (Jid::new(ALICE), Jid::new(BOB));
    let unread_in = |chat: &Jid| account.archive().chat(chat).unwrap().unwrap().unread;

    server.deliver(vec![incoming(ALICE, "Alice"), incoming(ALICE, "Alice"), incoming(BOB, "Bob")]);
    eventually("counted", || account.unread() == Unread { chats: 2, messages: 3 }).await;

    // Timestamps are whole milliseconds: the reading must not fall in that of a message.
    sleep(Duration::from_millis(5)).await;
    server.read_on_phone(&alice);
    wait_for(&mut h.events, |e| {
        matches!(e, Event::UnreadChanged { unread, .. } if *unread == Unread { chats: 1, messages: 1 }).then_some(())
    })
    .await;
    assert_eq!((unread_in(&alice), unread_in(&bob)), (0, 1));

    // What comes after the reading is unread again.
    sleep(Duration::from_millis(5)).await;
    server.deliver(vec![incoming(ALICE, "Alice")]);
    eventually("the new message to count", || account.unread() == Unread { chats: 2, messages: 2 }).await;
    assert_eq!(unread_in(&alice), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_read_on_the_phone_while_the_app_was_closed_is_not_unread_when_it_opens() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let (alice, bob) = (Jid::new(ALICE), Jid::new(BOB));
    // One message gets here before the app is closed.
    server.deliver(vec![incoming(ALICE, "Alice")]);
    eventually("counted", || account.unread() == Unread { chats: 1, messages: 1 }).await;
    h.workspace.shutdown().await;
    drop(account);

    // While it is closed: more arrives, the phone reads Alice's chat, and then Bob writes again.
    server.deliver(vec![incoming(ALICE, "Alice"), incoming(ALICE, "Alice"), incoming(BOB, "Bob")]);
    sleep(Duration::from_millis(5)).await;
    server.read_on_phone(&alice);
    server.read_on_phone(&bob);
    sleep(Duration::from_millis(5)).await;
    server.deliver(vec![incoming(BOB, "Bob")]);

    let again = open_in(h.dir.path(), &h.backend, fast()).await;
    let mut events = again.subscribe();
    let account = again.accounts().remove(0);
    let mut alerts = Vec::new();
    timeout(Duration::from_secs(5), async {
        while account.archive().page(&bob, None, 10).unwrap().messages.len() < 2 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the messages of the time away to be stored");
    eventually("only what the phone did not read to be unread", || {
        account.unread() == Unread { chats: 1, messages: 1 }
    })
    .await;
    while let Ok(event) = events.try_recv() {
        alerts.extend(first_notified_chat(&event));
    }
    assert_eq!(alerts, std::slice::from_ref(&bob), "no alert for what was read on the phone");
    let unread_in = |chat: &Jid| account.archive().chat(chat).unwrap().unwrap().unread;
    assert_eq!((unread_in(&alice), unread_in(&bob)), (0, 1));
    assert_eq!(account.archive().page(&alice, None, 10).unwrap().messages.len(), 3, "read, but all here");

    // And it stays so after another restart, with nothing new on the server.
    again.shutdown().await;
    drop(account);
    let third = open_in(h.dir.path(), &h.backend, fast()).await;
    let account = third.accounts().remove(0);
    eventually("the account to reconnect", || account.link_state().is_online()).await;
    assert_eq!(account.unread(), Unread { chats: 1, messages: 1 });
    third.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_an_account_unlinks_it_and_deletes_everything() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let id = account.id();
    let folder = h.dir.path().join("accounts").join(id.to_string());
    assert!(folder.join("archive.db").exists());

    h.workspace.remove_account(id, true).await.unwrap();
    assert_eq!(server.logouts(), 1);
    assert!(!folder.exists());
    assert!(h.workspace.accounts().is_empty());
    wait_for(&mut h.events, |e| matches!(e, Event::AccountRemoved(gone) if *gone == id).then_some(())).await;
    assert!(matches!(h.workspace.remove_account(id, false).await, Err(CoreError::NoSuchAccount)));

    let reopened = open_in(h.dir.path(), &h.backend, fast()).await;
    assert!(reopened.accounts().is_empty(), "the registry forgot it too");
    reopened.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_survives_a_restart() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let id = account.id();
    h.workspace.set_appearance(id, "  Empresa Matriz ", Rgb(9, 8, 7)).unwrap();
    server.deliver(vec![incoming(ALICE, "Alice")]);
    wait_for(&mut h.events, first_notified_chat).await;
    h.workspace.shutdown().await;
    drop(account);

    let again = open_in(h.dir.path(), &h.backend, fast()).await;
    let accounts = again.accounts();
    assert_eq!(accounts.len(), 1);
    let account = &accounts[0];
    assert_eq!(account.id(), id);
    assert_eq!(account.profile().label, "Empresa Matriz");
    assert_eq!(account.profile().color, Rgb(9, 8, 7));
    assert_eq!(account.profile().phone.as_deref(), Some("5511999990001"));

    eventually("the account to reconnect without a QR code", || account.link_state().is_online()).await;
    assert_eq!(server.starts(), 2);
    assert!(server.is_linked());
    assert_eq!(account.archive().page(&Jid::new(ALICE), None, 10).unwrap().messages.len(), 1);
    eventually("the unread count to be restored", || account.unread() == Unread { chats: 1, messages: 1 }).await;
    again.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_cannot_be_opened_does_not_stop_the_others() {
    let mut h = harness().await;
    let (broken, _) = add_online(&mut h, "Quebrada").await;
    let (healthy, _) = add_online(&mut h, "Saudável").await;
    let (broken_id, healthy_id) = (broken.id(), healthy.id());
    h.workspace.shutdown().await;
    drop((broken, healthy));

    let archive = h.dir.path().join("accounts").join(broken_id.to_string()).join("archive.db");
    std::fs::write(&archive, vec![0x55u8; 8192]).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", archive.display()));
    }

    let again = open_in(h.dir.path(), &h.backend, fast()).await;
    let failed = again.failed();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].record.id, broken_id);
    assert_eq!(failed[0].record.label, "Quebrada");
    let accounts = again.accounts();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id(), healthy_id);
    eventually("the healthy account to connect", || accounts[0].link_state().is_online()).await;

    again.remove_account(broken_id, false).await.unwrap();
    assert!(again.failed().is_empty());
    again.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_with_a_phone_number_reaches_the_backend() {
    let mut h = harness().await;
    let account = h.workspace.add_account("Cliente", GREEN, Some("5511988887777".into())).await.unwrap();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Pairing(_))).await;
    // The real backend turns the number into a code to type on the phone.
    let server = h.backend.server(account.id());
    assert_eq!(server.pair_phones(), [Some("5511988887777".to_owned())]);

    // A later start can switch back to the QR code.
    account.stop();
    until_state(&mut h.events, account.id(), |s| *s == LinkState::Stopped).await;
    account.start(None);
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Pairing(_))).await;
    assert_eq!(server.pair_phones(), [Some("5511988887777".to_owned()), None]);
    h.workspace.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_is_answered_with_an_emoji_from_here_and_from_others() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let message = incoming(ALICE, "Alice");
    let id = message.id.clone();
    server.deliver(vec![message]);
    eventually("stored", || account.archive().message(&alice, &id).unwrap().is_some()).await;
    let reactions = |account: &AccountHandle| account.archive().message(&alice, &id).unwrap().unwrap().reactions;

    account.react(&alice, &id, Some("👍"));
    eventually("answered", || reactions(&account).len() == 1).await;
    assert!(reactions(&account)[0].mine);
    // The other person answers too, with the same.
    server.change(vec![MessageChange {
        chat: alice.clone(),
        id: id.clone(),
        by: alice.clone(),
        by_me: false,
        change: Change::Reacted(Some("👍".into())),
    }]);
    eventually("two", || reactions(&account).first().is_some_and(|reaction| reaction.count == 2)).await;
    account.react(&alice, &id, None);
    eventually("taken back", || reactions(&account).first().is_some_and(|reaction| reaction.count == 1)).await;
    assert!(!reactions(&account)[0].mine);
    assert_eq!(
        server.changed().into_iter().map(|(_, _, change)| change).collect::<Vec<_>>(),
        vec![Change::Reacted(Some("👍".into())), Change::Reacted(None)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_is_started_with_a_number_that_is_on_whatsapp() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    server.no_such_number("5511900000000");
    let mut answer = async |phone: &str| {
        account.start_chat(phone);
        wait_for(&mut h.events, |event| match event {
            Event::NumberFound { chat, .. } => Some(chat.clone()),
            _ => None,
        })
        .await
    };
    assert_eq!(answer("5511900000000").await, Ok(None));
    assert!(account.archive().chats(Default::default(), 10).unwrap().is_empty());
    let found = answer("5511912341235").await.unwrap().unwrap();
    assert_eq!(found.as_str(), "5511912341235@s.whatsapp.net");
    assert_eq!(account.archive().chats(Default::default(), 10).unwrap()[0].jid, found);
    server.fail_sends(true);
    assert_eq!(answer("5511912341235").await, Err(()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_is_pinned_and_muted_when_the_server_takes_it() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    account.start_chat("5511912341235");
    let chat = wait_for(&mut h.events, |event| match event {
        Event::NumberFound { chat, .. } => chat.clone().ok().flatten(),
        _ => None,
    })
    .await;
    let kept = || account.archive().chat(&chat).unwrap().unwrap();
    account.pin_chat(&chat, true);
    account.mute_chat(&chat, Some(Timestamp::MAX));
    eventually("pinned and muted", || kept().pinned && kept().muted_until == Some(Timestamp::MAX)).await;
    account.mute_chat(&chat, None);
    eventually("rings again", || kept().muted_until.is_none()).await;
    assert!(kept().pinned);
    // The pin is this app's own: it does not need the server, which is asked to mute.
    server.fail_sends(true);
    account.mute_chat(&chat, Some(Timestamp::MAX));
    wait_for(&mut h.events, |event| matches!(event, Event::ChatRefused { .. }).then_some(())).await;
    assert!(kept().muted_until.is_none());
    account.pin_chat(&chat, false);
    eventually("let go", || !kept().pinned).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folders_come_from_the_service_and_are_changed_there() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let (alice, bob) = (Jid::new(ALICE), Jid::new(BOB));
    // Made on the phone.
    let mut work = Folder::new("2", "Trabalho");
    work.chats.push(alice.clone());
    server.set_folders(vec![work]);
    wait_for(&mut h.events, |event| matches!(event, Event::FoldersChanged { .. }).then_some(())).await;
    let names = || account.folders().into_iter().map(|folder| folder.name).collect::<Vec<_>>();
    assert_eq!(names(), ["Trabalho"]);

    // Made here, with a first chat; then the other chat goes in and the first comes out.
    account.change_folder(FolderChange::Save { id: None, name: "Estudos".into(), chat: Some(bob.clone()) });
    eventually("a second folder", || names() == ["Trabalho", "Estudos"]).await;
    account.change_folder(FolderChange::Chat { id: "2".into(), chat: bob.clone(), inside: true });
    account.change_folder(FolderChange::Chat { id: "2".into(), chat: alice.clone(), inside: false });
    eventually("one chat for another", || account.folders()[0].chats == [bob.clone()]).await;
    account.change_folder(FolderChange::Save { id: Some("3".into()), name: "Cursos".into(), chat: None });
    account.change_folder(FolderChange::Delete { id: "2".into() });
    eventually("renamed, and the other gone", || names() == ["Cursos"]).await;
    assert_eq!(server.folders().len(), 1);

    // What the service does not take changes nothing.
    server.fail_sends(true);
    account.change_folder(FolderChange::Delete { id: "3".into() });
    wait_for(&mut h.events, |event| matches!(event, Event::FolderRefused { .. }).then_some(())).await;
    assert_eq!(names(), ["Cursos"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_rings_is_told_and_may_be_refused() {
    use zapspace_wa::{CallNotice, CallState};

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let from = Jid::new("5511912341235@s.whatsapp.net");
    server.call(CallNotice {
        id: "CALL1".into(),
        from: from.clone(),
        video: true,
        group: false,
        state: CallState::Ringing,
    });
    let mut next = async || {
        wait_for(&mut h.events, |event| match event {
            Event::Call { call, .. } => Some(call.clone()),
            _ => None,
        })
        .await
    };
    let rang = next().await;
    assert_eq!((rang.from, rang.video, rang.state), (from, true, CallState::Ringing));
    account.reject_call("CALL1");
    assert_eq!(next().await.state, CallState::Over);
    assert_eq!(server.refused_calls(), vec!["CALL1".to_owned()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_is_answered_muted_and_hung_up_and_one_is_placed() {
    use zapspace_wa::{CallAudio, CallNotice, CallState};

    fn ends() -> CallAudio {
        // The far ends are dropped: no sound is made here.
        CallAudio { mic: async_channel::bounded(1).1, speaker: async_channel::bounded(1).0 }
    }

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let from = Jid::new("5511912341235@s.whatsapp.net");
    server.call(CallNotice { id: "CALL1".into(), from, video: false, group: false, state: CallState::Ringing });
    let mut next = async || {
        wait_for(&mut h.events, |event| match event {
            Event::Call { call, .. } => Some(call.clone()),
            _ => None,
        })
        .await
    };
    assert_eq!(next().await.state, CallState::Ringing);
    account.answer_call("CALL1", ends(), None);
    let live = next().await;
    assert_eq!((live.id.as_str(), live.state), ("CALL1", CallState::Live));
    assert!(server.call_audio("CALL1").is_some(), "the sound of the call reached the backend");
    account.mute_call("CALL1", true);
    account.hang_up("CALL1");
    assert_eq!(next().await.state, CallState::Over);
    assert_eq!(server.answered_calls(), vec!["CALL1".to_owned()]);
    assert_eq!(server.muted_calls(), vec![("CALL1".to_owned(), true)]);
    assert_eq!(server.hung_up_calls(), vec!["CALL1".to_owned()]);
    assert!(server.call_audio("CALL1").is_none());

    // One placed here rings there, is answered, and the other side hangs up.
    let to = Jid::new(BOB);
    server.answer_calls_after(Some(Duration::from_millis(30)));
    account.place_call(&to, ends(), None);
    let calling = next().await;
    assert_eq!((calling.from.clone(), calling.state), (to.clone(), CallState::Calling));
    assert_eq!(server.placed_calls(), vec![(to.clone(), calling.id.clone())]);
    assert_eq!(next().await.state, CallState::Live);
    server.call(CallNotice { id: calling.id, from: to.clone(), video: false, group: false, state: CallState::Over });
    assert_eq!(next().await.state, CallState::Over);

    // What the server does not take is told as failed, with nobody left waiting.
    server.fail_sends(true);
    account.place_call(&to, ends(), None);
    let failed = next().await;
    assert_eq!((failed.from, failed.state), (to, CallState::Failed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_calls_heard_here_and_those_the_service_keeps_make_the_history() {
    use zapspace_model::{CallOutcome, CallRecord, Timestamp};
    use zapspace_wa::{CallAudio, CallNotice, CallState};

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let from = Jid::new("5511912341235@s.whatsapp.net");
    let notice = |id: &str, state| CallNotice { id: id.into(), from: from.clone(), video: false, group: false, state };
    let mut changed = async || {
        wait_for(&mut h.events, |event| matches!(event, Event::CallsChanged { .. }).then_some(())).await;
    };

    // One rings and nobody answers.
    server.call(notice("MISSED", CallState::Ringing));
    server.call(notice("MISSED", CallState::Missed));
    changed().await;
    // One is answered here and hung up.
    server.call(notice("TALKED", CallState::Ringing));
    let ends = CallAudio { mic: async_channel::bounded(1).1, speaker: async_channel::bounded(1).0 };
    account.answer_call("TALKED", ends, None);
    account.hang_up("TALKED");
    changed().await;
    let kept = account.archive().calls(10).unwrap();
    let by_id = |id: &str| kept.iter().find(|call| call.id == id).cloned().unwrap();
    assert_eq!((by_id("MISSED").outcome, by_id("MISSED").outgoing), (CallOutcome::Missed, false));
    assert_eq!((by_id("TALKED").outcome, by_id("TALKED").chat), (CallOutcome::Answered, from.clone()));

    // What the service keeps comes when asked, and the same call is not kept twice.
    let old = CallRecord {
        id: "OLD".into(),
        chat: Jid::new(BOB),
        outgoing: true,
        video: true,
        group: false,
        at: Timestamp::from_secs(1_600_000_000),
        seconds: 42,
        outcome: CallOutcome::Answered,
    };
    let again =
        CallRecord { id: "MISSED".into(), chat: from.clone(), outgoing: false, at: Timestamp::now(), ..old.clone() };
    server.set_call_log(vec![old.clone(), CallRecord { outcome: CallOutcome::Missed, seconds: 0, ..again }]);
    account.ask_call_log();
    changed().await;
    let kept = account.archive().calls(10).unwrap();
    assert_eq!(kept.len(), 3);
    assert_eq!(kept.last(), Some(&old), "the oldest comes last");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_to_a_group_rings_everybody_and_tells_who_came_in_with_their_pictures() {
    use zapspace_wa::{CallAudio, CallState, GroupMember};

    const WAIT: Duration = Duration::from_secs(5);
    let ends = || CallAudio { mic: async_channel::bounded(1).1, speaker: async_channel::bounded(1).0 };
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let group = Jid::new("120363000000000009@g.us");
    let (ana, bia) = (Jid::new("196847041777911@lid"), Jid::new("196847041777912@lid"));
    let caio = Jid::new("196847041777913@lid");
    let member = |jid: &Jid| GroupMember { jid: jid.clone(), phone: None, hushed: false, admin: false, own: false };
    server.set_group_members(&group, vec![member(&ana), member(&bia), member(&caio)]);
    server.answer_calls_after(Some(Duration::from_millis(30)));

    let (camera_in, camera) = async_channel::bounded::<zapspace_wa::CameraUnit>(4);
    let (screen, screen_out) = async_channel::bounded::<zapspace_wa::VideoUnit>(8);
    let (refresh, _refresh_out) = async_channel::bounded::<()>(2);
    let (_ask_in, ask) = async_channel::bounded::<()>(2);
    account.place_call(
        &group,
        ends(),
        Some(zapspace_wa::CallVideo {
            camera,
            screen,
            refresh,
            ask,
            formats: vec![zapspace_wa::VideoFormat::H264],
            encode_as: async_channel::bounded(1).0,
        }),
    );

    let calling = wait_for(&mut h.events, |event| match event {
        Event::Call { call, .. } => Some(call.clone()),
        _ => None,
    })
    .await;
    assert_eq!((calling.from.clone(), calling.state), (group.clone(), CallState::Calling));
    assert_eq!(server.placed_calls(), vec![(group.clone(), calling.id.clone())]);
    let mut people = async || {
        wait_for(&mut h.events, |event| match event {
            Event::CallPeople { id, people, .. } => Some((id.clone(), people.clone())),
            _ => None,
        })
        .await
    };
    // Everybody is rung first; then they come in, one of them not.
    let (id, rung) = people().await;
    assert_eq!(id, calling.id);
    assert_eq!(
        rung.iter().map(|person| (person.who.clone(), person.there)).collect::<Vec<_>>(),
        [(ana.clone(), false), (bia.clone(), false), (caio, false)]
    );
    let (_, came) = people().await;
    assert_eq!(came.iter().map(|person| person.there).collect::<Vec<_>>(), [true, true, false]);

    // Each picture says whose it is, by the address the call knows the person by; who did
    // not come in sends none.
    camera_in
        .send(zapspace_wa::CameraUnit {
            data: vec![0, 0, 0, 1, 0x65, 2],
            format: zapspace_wa::VideoFormat::H264,
            stamp: 0,
        })
        .await
        .unwrap();
    let first = timeout(WAIT, screen_out.recv()).await.unwrap().unwrap();
    let second = timeout(WAIT, screen_out.recv()).await.unwrap().unwrap();
    assert_eq!((first.from, second.from), (Some(ana), Some(bia)));

    account.hang_up(&calling.id);
    wait_for(&mut h.events, |event| match event {
        Event::Call { call, .. } if call.state == CallState::Over => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_with_pictures_carries_them_both_ways_and_a_group_says_who_is_in_it() {
    use zapspace_wa::{CallAudio, CallState};

    const WAIT: Duration = Duration::from_secs(5);
    let ends = || CallAudio { mic: async_channel::bounded(1).1, speaker: async_channel::bounded(1).0 };
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let to = Jid::new(BOB);
    let (camera_in, camera) = async_channel::bounded::<zapspace_wa::CameraUnit>(4);
    let (screen, screen_out) = async_channel::bounded::<zapspace_wa::VideoUnit>(8);
    let (refresh, refresh_out) = async_channel::bounded::<()>(2);
    let (ask_in, ask) = async_channel::bounded::<()>(2);
    server.answer_calls_after(Some(Duration::from_millis(30)));
    account.place_call(
        &to,
        ends(),
        Some(zapspace_wa::CallVideo {
            camera,
            screen,
            refresh,
            ask,
            formats: vec![zapspace_wa::VideoFormat::H264],
            encode_as: async_channel::bounded(1).0,
        }),
    );
    let calling = wait_for(&mut h.events, |event| match event {
        Event::Call { call, .. } => Some(call.clone()),
        _ => None,
    })
    .await;
    assert_eq!(server.video_calls(), vec![calling.id.clone()]);

    // What the camera sends is shown back by the pretend other side, and a decoder
    // that lost its way gets the camera asked for a picture that stands alone.
    let unit = |data: Vec<u8>, stamp| zapspace_wa::CameraUnit { data, format: zapspace_wa::VideoFormat::H264, stamp };
    camera_in.send(unit(vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x65, 2], 0)).await.unwrap();
    camera_in.send(unit(vec![0, 0, 0, 1, 0x41, 3], 3000)).await.unwrap();
    let first = timeout(WAIT, screen_out.recv()).await.unwrap().unwrap();
    let second = timeout(WAIT, screen_out.recv()).await.unwrap().unwrap();
    assert_eq!((first.whole, first.data.len(), second.whole), (true, 12, false));
    ask_in.send(()).await.unwrap();
    timeout(WAIT, refresh_out.recv()).await.unwrap().unwrap();

    account.call_camera(&calling.id, false);
    account.hang_up(&calling.id);
    wait_for(&mut h.events, |event| match event {
        Event::Call { call, .. } if call.state == CallState::Over => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(server.camera_switches(), vec![(calling.id, false)]);

    let group = Jid::new("120363000000000001@g.us");
    let member = zapspace_wa::GroupMember {
        jid: Jid::new("196847041777902@lid"),
        phone: Some("5511999990001".into()),
        hushed: false,
        admin: false,
        own: false,
    };
    server.set_group_members(&group, vec![member.clone()]);
    account.ask_group_members(&group);
    let told = wait_for(&mut h.events, |event| match event {
        Event::GroupMembers { chat, group, .. } => Some((chat.clone(), group.clone().map(|group| group.members))),
        _ => None,
    })
    .await;
    assert_eq!(told, (group, Some(vec![member])));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_of_an_account_are_read_and_changed_on_the_server() {
    use zapspace_wa::{PrivacyKind, PrivacyRule, SettingChange};
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let rule = |settings: &zapspace_wa::AccountSettings, kind| {
        settings.privacy.iter().find(|(known, _)| *known == kind).map(|(_, rule)| *rule)
    };
    let next = async |h: &mut Harness| {
        wait_for(&mut h.events, |event| match event {
            Event::Settings { settings, .. } => Some(Ok(settings.clone())),
            Event::SettingNotChanged { .. } => Some(Err(())),
            _ => None,
        })
        .await
    };

    account.ask_settings();
    let read = next(&mut h).await.unwrap().expect("the account is online");
    assert_eq!(rule(&read, PrivacyKind::LastSeen), Some(PrivacyRule::Everyone));
    assert!(read.blocked.is_empty());

    // A change the server takes comes back with everything as it is now.
    account.change_setting(SettingChange::Privacy(PrivacyKind::LastSeen, PrivacyRule::Nobody));
    let read = next(&mut h).await.unwrap().unwrap();
    assert_eq!(rule(&read, PrivacyKind::LastSeen), Some(PrivacyRule::Nobody));
    account.change_setting(SettingChange::Block(Jid::new(BOB)));
    assert_eq!(next(&mut h).await.unwrap().unwrap().blocked.len(), 1);
    account.change_setting(SettingChange::Name("Empresa Ltda".into()));
    assert_eq!(next(&mut h).await.unwrap().unwrap().name.as_deref(), Some("Empresa Ltda"));
    account.change_setting(SettingChange::Unblock(Jid::new(BOB)));
    assert!(next(&mut h).await.unwrap().unwrap().blocked.is_empty());

    // A rule the kind does not have, and a server that refuses, change nothing.
    account.change_setting(SettingChange::Privacy(PrivacyKind::ReadReceipts, PrivacyRule::Contacts));
    assert!(next(&mut h).await.is_err());
    server.fail_sends(true);
    account.change_setting(SettingChange::Privacy(PrivacyKind::Photo, PrivacyRule::Nobody));
    assert!(next(&mut h).await.is_err());
    server.fail_sends(false);
    assert_eq!(rule(&server.settings(), PrivacyKind::Photo), Some(PrivacyRule::Everyone));
    assert_eq!(rule(&server.settings(), PrivacyKind::LastSeen), Some(PrivacyRule::Nobody));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_company_sells_is_read_when_asked() {
    use zapspace_wa::{CatalogItem, CatalogRefusal};
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let next = async |h: &mut Harness| {
        wait_for(&mut h.events, |event| match event {
            Event::Catalog { catalog, .. } => Some(catalog.clone()),
            _ => None,
        })
        .await
    };
    // An account that is not a company's has none.
    account.ask_catalog();
    assert_eq!(next(&mut h).await, Err(CatalogRefusal::NotAllowed));

    let cake = CatalogItem {
        id: "7654321098765432".into(),
        name: "Bolo de cenoura".into(),
        description: Some("Com cobertura de chocolate.".into()),
        price: Some("R$ 49,90".into()),
        url: Some("https://wa.me/p/7654321098765432/5511988887777".into()),
        picture: Some(vec![0xff, 0xd8, 0xff]),
        hidden: false,
        sold_out: false,
    };
    server.set_catalog(vec![cake.clone()]);
    account.ask_catalog();
    assert_eq!(next(&mut h).await, Ok(vec![cake]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_group_is_renamed_described_and_its_people_put_in_and_taken_out() {
    use zapspace_wa::{GroupChange, GroupMember, GroupRefusal};
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let group = Jid::new("120363000000000021@g.us");
    let (ana, bia) = (Jid::new("5511999990001@s.whatsapp.net"), Jid::new("5511999990002@s.whatsapp.net"));
    let me = GroupMember {
        jid: Jid::new("5511988887777@s.whatsapp.net"),
        phone: None,
        hushed: false,
        admin: true,
        own: true,
    };
    let other = GroupMember { jid: ana.clone(), phone: None, hushed: false, admin: false, own: false };
    server.set_group_members(&group, vec![me, other]);
    let next = async |h: &mut Harness| {
        wait_for(&mut h.events, |event| match event {
            Event::GroupMembers { group, .. } => Some(Ok(group.clone())),
            Event::GroupNotChanged { reason, .. } => Some(Err(*reason)),
            _ => None,
        })
        .await
    };

    // Who is in the group is for who runs it to say.
    account.change_group(&group, GroupChange::Add(vec![bia.clone()]));
    assert_eq!(next(&mut h).await, Err(GroupRefusal::NotAllowed));
    server.set_admin_of(&group);

    account.change_group(&group, GroupChange::Add(vec![bia.clone()]));
    let read = next(&mut h).await.unwrap().expect("the group is read again");
    assert_eq!(read.members.len(), 3);
    account.change_group(&group, GroupChange::AddNumber("5511999990003".into()));
    assert_eq!(next(&mut h).await.unwrap().unwrap().members.len(), 4);
    account.change_group(&group, GroupChange::Remove(vec![ana.clone()]));
    let read = next(&mut h).await.unwrap().unwrap();
    assert!(read.members.iter().all(|member| member.jid != ana) && read.members.len() == 3);

    account.change_group(&group, GroupChange::Description("Pedidos da semana".into()));
    assert_eq!(next(&mut h).await.unwrap().unwrap().description.as_deref(), Some("Pedidos da semana"));
    account.change_group(&group, GroupChange::Name("Time Comercial".into()));
    assert!(next(&mut h).await.is_ok());
    assert_eq!(server.group_name(&group).as_deref(), Some("Time Comercial"));

    // Somebody who does not let themselves be put in groups, a number nobody has, and a
    // server that refuses leave the group as it was.
    let carla = Jid::new("5511999990004@s.whatsapp.net");
    server.set_private(&carla);
    account.change_group(&group, GroupChange::Add(vec![carla]));
    assert_eq!(next(&mut h).await, Err(GroupRefusal::Private));
    server.no_such_number("5511900000000");
    account.change_group(&group, GroupChange::AddNumber("5511900000000".into()));
    assert_eq!(next(&mut h).await, Err(GroupRefusal::NoSuchNumber));
    server.fail_sends(true);
    account.change_group(&group, GroupChange::Remove(vec![bia]));
    assert_eq!(next(&mut h).await, Err(GroupRefusal::Failed));
    assert_eq!(server.group_members(&group).len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_is_deleted_everywhere_or_nowhere() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let chat = Jid::new(BOB);
    server.deliver(vec![fake_incoming(&chat, "Bob", Duration::from_secs(60))]);
    wait_for(&mut h.events, |event| matches!(event, Event::MessagesChanged { .. }).then_some(())).await;
    let newest = account.archive().page(&chat, None, 1).unwrap().messages[0].message.clone();

    // What the server does not take stays here too.
    server.fail_sends(true);
    account.delete_chat(&chat);
    wait_for(&mut h.events, |event| matches!(event, Event::ChatNotDeleted { .. }).then_some(())).await;
    assert!(account.archive().chat(&chat).unwrap().is_some());
    assert!(server.deleted_chats().is_empty());

    // Taken: the other devices are told which message was the newest here, and it goes.
    server.fail_sends(false);
    account.delete_chat(&chat);
    wait_for(&mut h.events, |event| matches!(event, Event::ChatsChanged { .. }).then_some(())).await;
    assert!(account.archive().chat(&chat).unwrap().is_none());
    let last = zapspace_wa::LastMessage { id: newest.id, author: Some(newest.sender), timestamp: newest.timestamp };
    assert_eq!(server.deleted_chats(), vec![(chat, Some(last))]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_group_is_closed_in_one_go_or_kept() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let group = Jid::new("120363000000000077@g.us");
    let mut said = incoming(BOB, "Bob");
    said.chat = group.clone();
    server.deliver(vec![said]);
    wait_for(&mut h.events, |event| matches!(event, Event::MessagesChanged { .. }).then_some(())).await;

    // The server does not let the account out: nothing goes, here or there.
    server.fail_sends(true);
    account.end_group(&group);
    wait_for(&mut h.events, |event| matches!(event, Event::GroupNotEnded { .. }).then_some(())).await;
    assert!(account.archive().chat(&group).unwrap().is_some());
    assert!(server.ended_groups().is_empty());

    // An admin takes everybody out, leaves, and the chat goes from every device and from here.
    server.fail_sends(false);
    server.set_admin_of(&group);
    account.end_group(&group);
    let (closed, everywhere) = wait_for(&mut h.events, |event| match event {
        Event::GroupEnded { closed, everywhere, .. } => Some((*closed, *everywhere)),
        _ => None,
    })
    .await;
    assert!(closed && everywhere);
    assert!(account.archive().chat(&group).unwrap().is_none());
    assert_eq!(server.ended_groups(), vec![(group.clone(), true)]);
    assert_eq!(server.deleted_chats().len(), 1);

    // A chat that is no group is no group to close.
    account.end_group(&Jid::new(BOB));
    wait_for(&mut h.events, |event| matches!(event, Event::GroupNotEnded { .. }).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_people_post_for_a_day_rings_no_bell_and_is_no_chat() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let mut post = incoming(ALICE, "Alice");
    post.chat = Jid::new(Jid::STATUS);
    let mut old = incoming(BOB, "Bob");
    old.chat = Jid::new(Jid::STATUS);
    old.timestamp = Timestamp::from_millis(Timestamp::now().as_millis() - 30 * 60 * 60 * 1000);
    server.deliver(vec![post, old]);
    // A message that does ring, to know the posts were gone through.
    server.deliver(vec![incoming(BOB, "Bob")]);
    let chat = wait_for(&mut h.events, first_notified_chat).await;
    assert_eq!(chat, Jid::new(BOB));
    eventually("counted", || account.unread() == Unread { chats: 1, messages: 1 }).await;
    assert_eq!(account.archive().chats(Default::default(), 10).unwrap().len(), 1);
    let day_ago = Timestamp::from_millis(Timestamp::now().as_millis() - 24 * 60 * 60 * 1000);
    let stories = account.archive().stories(day_ago).unwrap();
    assert_eq!(stories.len(), 1);
    assert_eq!(stories[0].message.sender.as_str(), ALICE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_status_goes_to_the_address_book_under_the_rule_of_the_phone() {
    use zapspace_core::{StatusReach, StatusRule};
    use zapspace_model::ContactInfo;
    use zapspace_wa::StatusAudience;

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let status = Jid::new(Jid::STATUS);
    let saved = |jid: &str, name: Option<&str>| ContactInfo {
        name: name.map(str::to_owned),
        ..ContactInfo::new(Jid::new(jid))
    };
    server.tell_contacts(vec![
        saved(ALICE, Some("Alice")),
        saved("5511900000002@s.whatsapp.net", Some("Bruno")),
        // Wrote once, was never saved: not in the address book.
        saved("5511900000003@s.whatsapp.net", None),
    ]);
    eventually("the address book to be kept", || account.archive().address_book().is_ok_and(|book| book.len() == 2))
        .await;
    let mut reach = async |account: &AccountHandle| {
        account.ask_status_reach();
        wait_for(&mut h.events, |event| match event {
            Event::StatusReach { reach, .. } => Some(*reach),
            _ => None,
        })
        .await
    };
    assert_eq!(reach(&account).await, Some(StatusReach { rule: StatusRule::Contacts, people: 2 }));

    let path = prepared(&account, "status.jpg", &[7; 1234]);
    let id = account.post_status(photo(&path, Some("bom dia")));
    eventually("the server to take it", || status_of(&account, &status, &id) == Some(DeliveryStatus::Sent)).await;
    let posted = server.posted_statuses();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].0, id);
    let mut people: Vec<&str> = posted[0].1.iter().map(Jid::as_str).collect();
    people.sort_unstable();
    assert_eq!(people, ["5511900000002@s.whatsapp.net", ALICE]);
    let sent = server.sent_media();
    assert_eq!((sent[0].chat.as_str(), sent[0].caption.as_deref()), (Jid::STATUS, Some("bom dia")));
    let since = zapspace_model::Timestamp::ZERO;
    let stories = account.archive().stories(since).unwrap();
    assert!(stories.iter().any(|post| post.message.id == id && post.message.from_me), "it is among the statuses");
    assert!(account.archive().chats(Default::default(), 50).unwrap().iter().all(|chat| !chat.jid.is_status()));

    // Somebody was left out on the phone: they do not get the next one.
    server.set_status_audience(StatusAudience::Except(vec![Jid::new(ALICE)]));
    assert_eq!(reach(&account).await, Some(StatusReach { rule: StatusRule::Except, people: 1 }));
    let path = prepared(&account, "status2.jpg", &[7; 100]);
    let second = account.post_status(photo(&path, None));
    eventually("the second to go", || status_of(&account, &status, &second) == Some(DeliveryStatus::Sent)).await;
    assert_eq!(server.posted_statuses()[1].1, vec![Jid::new("5511900000002@s.whatsapp.net")]);

    // A rule that cannot be followed publishes nothing, and says so.
    server.set_status_audience(StatusAudience::Unsupported);
    assert_eq!(reach(&account).await, Some(StatusReach { rule: StatusRule::Unsupported, people: 0 }));
    let path = prepared(&account, "status3.jpg", &[7; 100]);
    let third = account.post_status(photo(&path, None));
    eventually("the third to fail", || status_of(&account, &status, &third) == Some(DeliveryStatus::Failed)).await;
    assert_eq!(server.posted_statuses().len(), 2, "nobody was sent it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_goes_with_the_page_of_its_address_or_without_it_when_asked() {
    use zapspace_model::LinkPreview;

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let link = LinkPreview {
        url: "https://exemplo.com.br/pao".into(),
        title: "Pão caseiro".into(),
        description: Some("Receita de pão, passo a passo.".into()),
        thumbnail: Some(vec![0xff, 0xd8, 0xff]),
        size: None,
    };
    let words = "veja https://exemplo.com.br/pao";
    let with = account.send_text_linked(&alice, words, None, Some(link.clone()), false);
    eventually("the first to go", || status_of(&account, &alice, &with) == Some(DeliveryStatus::Sent)).await;
    let bare = account.send_text_linked(&alice, words, None, None, true);
    eventually("the second to go", || status_of(&account, &alice, &bare) == Some(DeliveryStatus::Sent)).await;

    // What the service was handed.
    let sent = server.sent();
    assert_eq!((sent[0].text.as_str(), sent[0].link.as_ref(), sent[0].bare_link), (words, Some(&link), false));
    assert_eq!((sent[1].text.as_str(), sent[1].link.as_ref(), sent[1].bare_link), (words, None, true));

    // What the conversation keeps: the page beside the words of the one it went with.
    let kept = |id: &MessageId| account.archive().message(&alice, id).unwrap().unwrap().message.extra;
    assert_eq!(kept(&with).and_then(|extra| extra.link), Some(Box::new(link)));
    assert!(kept(&bare).is_some_and(|extra| extra.link.is_none() && extra.bare_link));

    // A service that makes no page of its own has none to give while the message is written.
    account.ask_link_page(words, 7);
    let page = wait_for(&mut h.events, |event| match event {
        Event::LinkPage { serial: 7, page, .. } => Some(page.clone()),
        _ => None,
    })
    .await;
    assert_eq!(page, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn words_are_published_as_a_status_with_their_page_and_a_status_is_taken_back() {
    use zapspace_model::{ContactInfo, LinkPreview};

    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let status = Jid::new(Jid::STATUS);
    server.tell_contacts(vec![ContactInfo { name: Some("Alice".into()), ..ContactInfo::new(Jid::new(ALICE)) }]);
    eventually("the address book to be kept", || account.archive().address_book().is_ok_and(|book| book.len() == 1))
        .await;

    let link = LinkPreview {
        url: "https://exemplo.com.br/novidade".into(),
        title: "Novidade".into(),
        description: Some("Uma linha sobre a página".into()),
        thumbnail: Some(vec![0xff, 0xd8, 0xff]),
        size: None,
    };
    let id = account.post_status_text("Olha só https://exemplo.com.br/novidade", 0xFF12_3456, Some(link.clone()));
    eventually("the server to take it", || status_of(&account, &status, &id) == Some(DeliveryStatus::Sent)).await;
    assert_eq!(server.posted_statuses(), vec![(id.clone(), vec![Jid::new(ALICE)])]);
    assert_eq!(server.posted_texts(), vec![(id.clone(), 0xFF12_3456, Some(link))]);
    let sent = server.sent();
    assert_eq!(
        (sent[0].chat.as_str(), sent[0].text.as_str()),
        (Jid::STATUS, "Olha só https://exemplo.com.br/novidade")
    );
    let since = zapspace_model::Timestamp::ZERO;
    assert_eq!(account.archive().stories(since).unwrap().len(), 1);

    // Taken back: the people it reached are told, and it is no longer among the statuses.
    account.remove_status(&id);
    eventually("it to be gone", || account.archive().stories(since).unwrap().is_empty()).await;
    assert_eq!(server.revoked_statuses(), vec![(id.clone(), vec![Jid::new(ALICE)])]);

    // With the account away nothing is taken back, and the app is told so.
    let second = account.post_status_text("Bom dia", 0xFF00_0000, None);
    eventually("the second to go", || status_of(&account, &status, &second) == Some(DeliveryStatus::Sent)).await;
    server.fail_sends(true);
    account.remove_status(&second);
    wait_for(&mut h.events, |event| match event {
        Event::ChangeRefused { message, .. } if *message == second => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(account.archive().stories(since).unwrap().len(), 1, "it is still there");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_is_sent_on_to_other_chats_and_not_while_away() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let (alice, bob, carla) = (Jid::new(ALICE), Jid::new(BOB), Jid::new("5511955556666@s.whatsapp.net"));

    // Words, and a photo that was never brought here: only what came with it is kept.
    let mut words = incoming(ALICE, "Alice");
    words.text = Some("Segue o endereço".into());
    let mut picture = incoming(ALICE, "Alice");
    picture.kind = MessageKind::Image;
    picture.text = Some("a fachada".into());
    picture.media = Some(MediaInfo {
        mime: "image/jpeg".into(),
        width: 640,
        height: 480,
        thumbnail: Some(vec![0xff, 0xd8, 1, 2, 3]),
        ..MediaInfo::default()
    });
    picture.raw = Some(vec![9, 9, 9]);
    let (first, second) = (words.id.clone(), picture.id.clone());
    server.deliver(vec![words, picture]);
    eventually("the two to be kept", || account.archive().message(&alice, &second).unwrap().is_some()).await;

    account.forward(&alice, &first, &[bob.clone(), carla.clone()]);
    eventually("the words to go on", || server.forwarded().len() == 2).await;
    let went = server.forwarded();
    assert_eq!((&went[0].0, &went[1].0), (&bob, &carla));
    assert_eq!(went[0].2.as_deref(), Some("Segue o endereço"));
    eventually("the copy to be marked as sent", || status_of(&account, &bob, &went[0].1) == Some(DeliveryStatus::Sent))
        .await;
    let copy = account.archive().message(&bob, &went[0].1).unwrap().unwrap().message;
    assert!(copy.from_me && copy.text.as_deref() == Some("Segue o endereço"));
    assert_ne!(went[0].1, first, "a copy has an id of its own");

    account.forward(&alice, &second, std::slice::from_ref(&bob));
    eventually("the photo to go on", || server.forwarded().len() == 3).await;
    let photo_id = server.forwarded()[2].1.clone();
    eventually("the photo to be marked as sent", || status_of(&account, &bob, &photo_id) == Some(DeliveryStatus::Sent))
        .await;
    let stored = account.archive().message(&bob, &photo_id).unwrap().unwrap();
    assert_eq!((stored.message.kind, stored.message.text.as_deref()), (MessageKind::Image, Some("a fachada")));
    assert_eq!(stored.message.raw.as_deref(), Some(&[9u8, 9, 9][..]), "what it is made of goes with it");
    assert_eq!(account.archive().thumbnail(stored.seq).unwrap(), Some(vec![0xff, 0xd8, 1, 2, 3]));
    assert!(server.sent().is_empty() && server.sent_media().is_empty(), "nothing was typed or uploaded again");

    // Away, nothing is kept for later: the app is told.
    account.stop();
    until_state(&mut h.events, account.id(), |state| !state.is_online()).await;
    account.forward(&alice, &first, std::slice::from_ref(&bob));
    wait_for(&mut h.events, |event| matches!(event, Event::ForwardRefused { .. }).then_some(())).await;
    assert_eq!(server.forwarded().len(), 3);
}

/// A folder opened so that its dates can be changed. Windows opens a folder only with
/// `FILE_FLAG_BACKUP_SEMANTICS`, and changes its dates only with `FILE_WRITE_ATTRIBUTES`.
fn folder_handle(path: &Path) -> File {
    let mut options = File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.access_mode(0x0100).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    options.read(true);
    options.open(path).unwrap()
}

// ---------------------------------------------------------------------------
// Another channel
// ---------------------------------------------------------------------------

const CLIENT: &str = "24681012141618@user.tg";

/// Adds an account of another channel and waits until it is online. The mock plays every
/// channel, and asks to be "scanned" whatever the channel is.
async fn add_other(h: &mut Harness, label: &str) -> (AccountHandle, Arc<MockServer>) {
    let typed = Some(Secret::new("first-values"));
    let account = h.workspace.add_telegram_account(label, GREEN, typed).await.unwrap();
    let server = h.backend.server(account.id());
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Pairing(_))).await;
    server.scan();
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    (account, server)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_user_typed_to_link_an_account_reaches_the_backend_once() {
    let mut h = harness().await;
    let (account, server) = add_other(&mut h, "Pessoal").await;
    assert_eq!(account.channel(), Channel::Telegram);
    assert_eq!(account.profile().channel, Channel::Telegram);
    assert_eq!(server.credentials(), [Secret::new("first-values")]);

    // A session that starts again by itself has nothing to hand over: the backend kept it.
    server.kill();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Reconnecting { .. })).await;
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    assert_eq!(server.starts(), 2);
    assert_eq!(server.credentials().len(), 1);

    // Linking again, with a new one, hands that one over.
    account.stop();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Stopped)).await;
    account.start_with(Secret::new("other-values"));
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    assert_eq!(server.credentials(), [Secret::new("first-values"), Secret::new("other-values")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_of_another_channel_has_nothing_of_whatsapp_in_it() {
    let mut h = harness_with(Timing { address_book_after: Duration::from_millis(20), ..fast() }).await;
    let (account, server) = add_other(&mut h, "Pessoal").await;
    let client = Jid::new(CLIENT);

    server.deliver(vec![fake_incoming(&client, "Cliente", Duration::ZERO)]);
    eventually("the message to be stored", || account.unread().messages == 1).await;
    let id = account.send_text(&client, "bom dia");
    eventually("the answer to go out", || status_of(&account, &client, &id) == Some(DeliveryStatus::Sent)).await;

    // The phone's address book and the numbers behind hidden addresses are WhatsApp's.
    sleep(Duration::from_millis(120)).await;
    assert_eq!(server.address_book_asks(), 0);

    let chats = account.archive().chats(zapspace_model::ChatFilter::default(), 10).unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].jid, client);
    let sent = account.archive().message(&client, &id).unwrap().unwrap().message;
    assert_eq!(sent.sender, client, "with no number of its own, the account writes under the chat");
    assert_eq!(account.profile().phone, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_build_without_a_channel_refuses_its_accounts_and_leaves_their_files() {
    let dir = tempfile::tempdir().unwrap();
    let backend = MockBackend::new();
    let (other, number) = {
        let mut h = Harness {
            workspace: open_in(dir.path(), &backend, fast()).await,
            events: broadcast::channel(1).1,
            backend: backend.clone(),
            dir: tempfile::tempdir().unwrap(),
        };
        h.events = h.workspace.subscribe();
        let (other, _) = add_other(&mut h, "Pessoal").await;
        let (number, _) = add_online(&mut h, "Empresa").await;
        h.workspace.shutdown().await;
        (other.id(), number.id())
    };
    let folder = dir.path().join("accounts").join(other.to_string());
    assert!(folder.join("archive.db").exists());

    let only_whatsapp = Backends::new(Arc::new(backend.clone()));
    let workspace = Workspace::open(WorkspaceConfig::new(dir.path()), only_whatsapp, &keys()).await.unwrap();
    let opened: Vec<AccountId> = workspace.accounts().iter().map(AccountHandle::id).collect();
    assert_eq!(opened, [number]);
    let failed = workspace.failed();
    assert_eq!(failed.len(), 1);
    assert_eq!((failed[0].record.id, failed[0].record.channel), (other, Channel::Telegram));
    assert!(folder.join("archive.db").exists(), "what it cannot open it does not touch");
    assert!(matches!(
        workspace.add_telegram_account("Outra", GREEN, Some(Secret::new("t"))).await,
        Err(CoreError::NoSuchChannel)
    ));
    workspace.shutdown().await;

    // With the channel back, so is the account, as what it was.
    let workspace = open_in(dir.path(), &backend, fast()).await;
    assert_eq!(workspace.account(other).unwrap().channel(), Channel::Telegram);
    assert!(workspace.failed().is_empty());
    workspace.shutdown().await;
}

// ---------------------------------------------------------------------------
// Telegram: an account entered step by step, on a service that numbers the messages.
// ---------------------------------------------------------------------------

const TG_ME: &str = "777000111@user.tg";
const TG_ANA: &str = "5511911112222@user.tg";
const TG_BOT: &str = "93372553@user.tg";
const TG_NEWS: &str = "1005640892@channel.tg";
const APP: &str = "12345:0123456789abcdef0123456789abcdef";

/// A workspace whose Telegram accounts are played by a mock with Telegram's manners.
async fn tg_harness(login: MockLogin) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let backend = MockBackend::stepwise(login);
    let mut config = WorkspaceConfig::new(dir.path());
    config.timing = fast();
    let backends = Backends::new(Arc::new(MockBackend::new())).with_telegram(Arc::new(backend.clone()));
    let workspace = Workspace::open(config, backends, &keys()).await.unwrap();
    let events = workspace.subscribe();
    Harness { dir, backend, workspace, events }
}

/// The next thing a login asks for.
async fn next_ask(events: &mut broadcast::Receiver<Event>, account: AccountId) -> LoginAsk {
    wait_for(events, |event| match event {
        Event::LinkChanged { account: id, state: LinkState::Pairing(PairingPrompt::Ask(ask)) }
            if *id == account && !ask.busy =>
        {
            Some(ask.clone())
        }
        _ => None,
    })
    .await
}

async fn next_qr(events: &mut broadcast::Receiver<Event>, account: AccountId) -> String {
    wait_for(events, |event| match event {
        Event::LinkChanged { account: id, state: LinkState::Pairing(PairingPrompt::Qr(code)) } if *id == account => {
            Some(code.clone())
        }
        _ => None,
    })
    .await
}

/// The chat and the id the service gave a message that was sent under `id`.
async fn renamed_to(events: &mut broadcast::Receiver<Event>, id: MessageId) -> (Jid, MessageId) {
    wait_for(events, move |event| match event {
        Event::MessageRenamed { chat, from, to, .. } if *from == id => Some((chat.clone(), to.clone())),
        _ => None,
    })
    .await
}

async fn older_loaded(events: &mut broadcast::Receiver<Event>) -> Result<bool, ()> {
    wait_for(events, |event| match event {
        Event::OlderLoaded { more, .. } => Some(*more),
        _ => None,
    })
    .await
}

/// Adds a Telegram account with the application's values, scans its code and waits until it is online.
async fn add_telegram(h: &mut Harness, label: &str) -> (AccountHandle, Arc<MockServer>) {
    let account = h.workspace.add_telegram_account(label, GREEN, Some(Secret::new(APP))).await.unwrap();
    let server = h.backend.server(account.id());
    server.set_profile("5511999990001", label);
    server.set_address(&Jid::new(TG_ME));
    next_qr(&mut h.events, account.id()).await;
    server.scan();
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
    (account, server)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_telegram_account_is_entered_by_phone_code_and_password() {
    let login = MockLogin { password: Some(("abre-te".into(), Some("a do cofre".into()))), ..MockLogin::default() };
    let mut h = tg_harness(login).await;
    let account = h.workspace.add_telegram_account("Pessoal", GREEN, None).await.unwrap();
    let id = account.id();
    assert_eq!(account.channel(), Channel::Telegram);
    let server = h.backend.server(id);
    server.set_profile("5511999990001", "Renata");
    server.set_address(&Jid::new(TG_ME));

    // Nothing says which application is asking yet.
    let ask = next_ask(&mut h.events, id).await;
    assert_eq!((ask.step, ask.problem), (LoginStep::Credentials, None));
    assert!(account.link_state().needs_attention());
    account.login(LoginInput::Credentials(Secret::new(APP)));
    assert!(next_qr(&mut h.events, id).await.starts_with("tg://login?token="));

    account.login(LoginInput::UsePhone);
    assert_eq!(next_ask(&mut h.events, id).await.step, LoginStep::Phone);
    account.login(LoginInput::Phone("123".into()));
    let ask = next_ask(&mut h.events, id).await;
    assert_eq!((ask.step, ask.problem), (LoginStep::Phone, Some(LoginProblem::BadPhone)));
    account.login(LoginInput::Phone("+55 (11) 99999-0001".into()));
    let ask = next_ask(&mut h.events, id).await;
    assert!(matches!(&ask.step, LoginStep::Code { sent_to, length: Some(5), .. } if sent_to == "5511999990001"));

    account.login(LoginInput::Code(Secret::new("00000")));
    assert_eq!(next_ask(&mut h.events, id).await.problem, Some(LoginProblem::WrongCode));
    account.login(LoginInput::Code(Secret::new("12345")));
    let ask = next_ask(&mut h.events, id).await;
    assert_eq!(ask.step, LoginStep::Password { hint: Some("a do cofre".into()) });
    account.login(LoginInput::Password(Secret::new("sésamo")));
    assert_eq!(next_ask(&mut h.events, id).await.problem, Some(LoginProblem::WrongPassword));
    account.login(LoginInput::Password(Secret::new("abre-te")));
    until_state(&mut h.events, id, LinkState::is_online).await;

    assert_eq!(server.login_inputs().len(), 8);
    eventually("the account to know its own address", || account.profile().address == Some(Jid::new(TG_ME))).await;
    assert_eq!(account.profile().own_address(), Some(Jid::new(TG_ME)));

    // What it writes is kept under its own address, not under one made of its phone number.
    let ana = Jid::new(TG_ANA);
    let sent = account.send_text(&ana, "oi");
    let renamed = wait_for(&mut h.events, |event| match event {
        Event::MessageRenamed { from, to, .. } if *from == sent => Some(to.clone()),
        _ => None,
    })
    .await;
    assert_eq!(account.archive().message(&ana, &renamed).unwrap().unwrap().message.sender, Jid::new(TG_ME));

    // The address outlives the run, with the rest of the profile.
    h.workspace.shutdown().await;
    let backends = Backends::new(Arc::new(MockBackend::new())).with_telegram(Arc::new(h.backend.clone()));
    let again = Workspace::open(WorkspaceConfig::new(h.dir.path()), backends, &keys()).await.unwrap();
    let profile = again.account(id).unwrap().profile();
    assert_eq!((profile.channel, profile.address), (Channel::Telegram, Some(Jid::new(TG_ME))));
    again.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_telegram_account_is_entered_by_scanning_and_too_many_wrong_codes_make_it_wait() {
    let mut h = tg_harness(MockLogin { tries: 2, wait_secs: 90, ..MockLogin::default() }).await;
    let (account, server) = add_telegram(&mut h, "Pessoal").await;
    assert_eq!(server.credentials(), [Secret::new(APP)]);
    assert!(server.login_inputs().is_empty(), "the code was scanned: nothing was typed");

    // Out, and in again by the phone: the application's values are not asked for twice.
    server.log_out();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::LoggedOut)).await;
    account.login(LoginInput::UsePhone);
    next_qr(&mut h.events, account.id()).await;
    account.login(LoginInput::UsePhone);
    assert_eq!(next_ask(&mut h.events, account.id()).await.step, LoginStep::Phone);
    account.login(LoginInput::Phone("5511999990001".into()));
    next_ask(&mut h.events, account.id()).await;
    account.login(LoginInput::Code(Secret::new("1")));
    assert_eq!(next_ask(&mut h.events, account.id()).await.problem, Some(LoginProblem::WrongCode));
    account.login(LoginInput::Code(Secret::new("2")));
    assert_eq!(next_ask(&mut h.events, account.id()).await.problem, Some(LoginProblem::Wait(90)));
    // Even the right one is refused while the wait lasts.
    account.login(LoginInput::Code(Secret::new("12345")));
    assert_eq!(next_ask(&mut h.events, account.id()).await.problem, Some(LoginProblem::Wait(90)));
    account.login(LoginInput::UseQr);
    next_qr(&mut h.events, account.id()).await;
    server.scan();
    until_state(&mut h.events, account.id(), LinkState::is_online).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_that_carries_the_values_goes_straight_to_the_code() {
    let mut h = tg_harness(MockLogin { built_in: Some(APP.into()), ..MockLogin::default() }).await;
    let account = h.workspace.add_telegram_account("Pessoal", GREEN, None).await.unwrap();
    let first = wait_for(&mut h.events, |event| match event {
        Event::LinkChanged { account: id, state: LinkState::Pairing(prompt) } if *id == account.id() => {
            Some(prompt.clone())
        }
        _ => None,
    })
    .await;
    assert!(matches!(first, PairingPrompt::Qr(_)), "nothing is asked before the code: {first:?}");
    // None were given by the user: the backend was started with no values.
    assert!(h.backend.server(account.id()).credentials().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn values_telegram_does_not_know_are_asked_for_again() {
    let mut h = tg_harness(MockLogin { bad_credential: Some("1:bad".into()), ..MockLogin::default() }).await;
    let account = h.workspace.add_telegram_account("Pessoal", GREEN, Some(Secret::new("1:bad"))).await.unwrap();
    let ask = next_ask(&mut h.events, account.id()).await;
    assert_eq!((ask.step, ask.problem), (LoginStep::Credentials, Some(LoginProblem::BadCredentials)));
    account.login(LoginInput::Credentials(Secret::new("1:bad")));
    assert_eq!(next_ask(&mut h.events, account.id()).await.problem, Some(LoginProblem::BadCredentials));

    // Stopped, the answer starts the account again and reaches the backend as it starts.
    account.stop();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Stopped)).await;
    account.login(LoginInput::Credentials(Secret::new(APP)));
    next_qr(&mut h.events, account.id()).await;
    let server = h.backend.server(account.id());
    assert_eq!(server.credentials(), [Secret::new("1:bad"), Secret::new(APP)]);
    assert!(!format!("{:?}", server.login_inputs()).contains("bad"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_sent_takes_the_number_the_service_gives_and_is_read_up_to_one() {
    let mut h = tg_harness(MockLogin::default()).await;
    let (account, server) = add_telegram(&mut h, "Pessoal").await;
    let ana = Jid::new(TG_ANA);
    server.number_messages(500);

    let first = account.send_text(&ana, "bom dia");
    assert_eq!(renamed_to(&mut h.events, first.clone()).await, (ana.clone(), MessageId::new("500")));
    assert!(account.archive().message(&ana, &first).unwrap().is_none());
    assert_eq!(status_of(&account, &ana, &MessageId::new("500")), Some(DeliveryStatus::Sent));

    // An answer to it, written before or after, finds it under its number.
    let quote =
        zapspace_model::Quote::of(&account.archive().message(&ana, &MessageId::new("500")).unwrap().unwrap().message);
    let second = account.send_reply(&ana, "tudo bem?", quote);
    assert_eq!(renamed_to(&mut h.events, second).await.1, MessageId::new("501"));
    assert_eq!(server.sent()[1].answers, Some(MessageId::new("500")));
    let third = account.send_text(&ana, "?");
    renamed_to(&mut h.events, third).await;
    assert!(account.archive().pending_outgoing(10).unwrap().is_empty());

    server.read_through(&ana, &MessageId::new("501"));
    eventually("the first two to be read", || {
        status_of(&account, &ana, &MessageId::new("501")) == Some(DeliveryStatus::Read)
    })
    .await;
    assert_eq!(status_of(&account, &ana, &MessageId::new("500")), Some(DeliveryStatus::Read));
    assert_eq!(status_of(&account, &ana, &MessageId::new("502")), Some(DeliveryStatus::Sent));

    // A photo goes the same way, and its file is let go of under the new id.
    let file = prepared(&account, "foto.jpg", b"jpeg bytes");
    let sent = account.send_media(&ana, photo(&file, Some("olha")));
    assert_eq!(renamed_to(&mut h.events, sent).await.1, MessageId::new("503"));
    eventually("the outbox to be empty", || account.archive().pending_media(10).unwrap().is_empty()).await;
    assert_eq!(status_of(&account, &ana, &MessageId::new("503")), Some(DeliveryStatus::Sent));
}

/// A chat the service names as not worth keeping goes from the archive, and only
/// from here: nothing is asked of the service.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_not_worth_keeping_goes_from_here() {
    let mut h = tg_harness(MockLogin::default()).await;
    let (account, server) = add_telegram(&mut h, "Pessoal").await;
    let ana = Jid::new(TG_ANA);
    server.deliver(vec![Message { id: MessageId::new("900"), ..fake_incoming(&ana, "Ana", Duration::ZERO) }]);
    eventually("the message to be stored", || account.archive().chat(&ana).unwrap().is_some()).await;

    server.unwanted(&[ana.clone(), Jid::tg_user(404)]);
    eventually("the chat to go", || account.archive().chat(&ana).unwrap().is_none()).await;
    assert!(account.archive().message(&ana, &MessageId::new("900")).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_service_says_is_gone_is_marked_and_older_history_comes_when_asked() {
    let mut h = tg_harness(MockLogin::default()).await;
    let (account, server) = add_telegram(&mut h, "Pessoal").await;
    let ana = Jid::new(TG_ANA);
    let numbered = |id: u32, secs: i64| Message {
        id: MessageId::new(id.to_string()),
        timestamp: Timestamp::from_secs(secs),
        ..fake_incoming(&ana, "Ana", Duration::ZERO)
    };
    server.deliver(vec![numbered(900, 9_000), numbered(901, 9_001)]);
    eventually("the messages to be stored", || account.unread().messages == 2).await;

    // Telegram says which messages are gone, not where they were.
    server.gone(None, &[MessageId::new("900"), MessageId::new("77")]);
    let kind = |id: &str| account.archive().message(&ana, &MessageId::new(id)).unwrap().unwrap().message.kind;
    eventually("the message to be marked as deleted", || kind("900") == MessageKind::Revoked).await;
    assert_eq!(kind("901"), MessageKind::Text);

    // Somebody writing is told as it happens, and kept nowhere.
    server.typing(&ana, None, Some("Ana"));
    let who = wait_for(&mut h.events, |event| match event {
        Event::Typing { chat, name, .. } if *chat == ana => Some(name.clone()),
        _ => None,
    })
    .await;
    assert_eq!(who.as_deref(), Some("Ana"));
    account.typing(&ana);
    eventually("the service to hear the user is writing", || server.typing_log() == [ana.clone()]).await;

    // What came before is asked for a page at a time, from the oldest message kept.
    server.set_older(&ana, (0..45).map(|n| numbered(800 + n, 8_000 + i64::from(n))).collect());
    account.load_older(&ana);
    assert_eq!(older_loaded(&mut h.events).await, Ok(true));
    assert_eq!(server.history_asks(), [(ana.clone(), Some(MessageId::new("900")))]);
    account.load_older(&ana);
    assert_eq!(older_loaded(&mut h.events).await, Ok(false));
    assert_eq!(server.history_asks()[1].1, Some(MessageId::new("815")));
    assert_eq!(account.archive().page(&ana, None, 100).unwrap().messages.len(), 47);
    assert_eq!(account.unread().messages, 2, "old messages are not news");

    // Away, it cannot be asked: the window is told so at once.
    account.stop();
    until_state(&mut h.events, account.id(), |s| matches!(s, LinkState::Stopped)).await;
    account.load_older(&ana);
    assert_eq!(older_loaded(&mut h.events).await, Err(()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn channels_and_programs_are_found_by_name_joined_and_pressed() {
    use zapspace_wa::{BotCommand, ButtonAnswer, Sponsored};
    let mut h = tg_harness(MockLogin::default()).await;
    let (account, server) = add_telegram(&mut h, "Pessoal").await;
    let (news, bot) = (Jid::new(TG_NEWS), Jid::new(TG_BOT));

    // A channel found by its name is looked at before it is joined.
    let looking = ChatFlags::READ_ONLY.with(ChatFlags::NOT_JOINED);
    server.set_handle(
        "noticias",
        ChatMeta { name: Some("Notícias".into()), flags: Some(looking), ..ChatMeta::new(news.clone()) },
    );
    account.start_chat("@Noticias");
    let found = wait_for(&mut h.events, |event| match event {
        Event::NumberFound { chat, .. } => Some(chat.clone()),
        _ => None,
    })
    .await;
    assert_eq!(found, Ok(Some(news.clone())));
    let chat = account.archive().chat(&news).unwrap().unwrap();
    assert_eq!((chat.name.as_deref(), chat.flags), (Some("Notícias"), looking));
    account.start_chat("ninguem");
    let found = wait_for(&mut h.events, |event| match event {
        Event::NumberFound { phone, chat, .. } if phone == "ninguem" => Some(chat.clone()),
        _ => None,
    })
    .await;
    assert_eq!(found, Ok(None));

    account.join(&news);
    let joined = wait_for(&mut h.events, |event| match event {
        Event::Joined { joined, .. } => Some(*joined),
        _ => None,
    })
    .await;
    assert!(joined && server.joined() == [news.clone()]);
    eventually("the channel to be joined here too", || {
        account.archive().chat(&news).unwrap().unwrap().flags == ChatFlags::READ_ONLY
    })
    .await;

    // Its sponsored messages are asked for, and the service hears which were seen.
    let ad = Sponsored {
        token: vec![9, 9],
        title: "Padaria".into(),
        text: "Pão quente às 7h".into(),
        spans: Vec::new(),
        url: "https://padaria.example".into(),
        button: "Ver".into(),
        recommended: false,
        sponsor: None,
    };
    server.set_sponsored(&news, vec![ad.clone()]);
    account.ask_sponsored(&news);
    let posts = wait_for(&mut h.events, |event| match event {
        Event::Sponsored { posts, .. } => Some(posts.clone()),
        _ => None,
    })
    .await;
    assert_eq!(posts, [ad]);
    account.sponsored_seen(&news, vec![9, 9]);
    account.sponsored_clicked(&news, vec![9, 9]);
    eventually("the service to hear of the ad", || server.sponsored_log() == (vec![vec![9, 9]], vec![vec![9, 9]]))
        .await;

    // A program: its commands, and a button that changes the message it is under.
    server.set_bot_commands(&bot, vec![BotCommand { command: "start".into(), description: "Começar".into() }]);
    account.ask_bot_commands(&bot);
    let commands = wait_for(&mut h.events, |event| match event {
        Event::BotCommands { commands, .. } => Some(commands.clone()),
        _ => None,
    })
    .await;
    assert_eq!(commands.unwrap()[0].command, "start");

    let asked = Message { id: MessageId::new("40"), ..fake_incoming(&bot, "Robô", Duration::ZERO) };
    server.deliver(vec![asked]);
    eventually("the question to be stored", || {
        account.archive().message(&bot, &MessageId::new("40")).unwrap().is_some()
    })
    .await;
    server.answer_buttons(
        ButtonAnswer { text: Some("Anotado".into()), alert: false, url: None },
        Some(Change::Rewritten { text: Some("Você escolheu pão".into()), extra: None, edited: false }),
    );
    account.press_button(&bot, &MessageId::new("40"), vec![1, 2, 3]);
    let answer = wait_for(&mut h.events, |event| match event {
        Event::ButtonAnswered { answer, .. } => Some(answer.clone()),
        _ => None,
    })
    .await;
    assert_eq!(answer.unwrap().text.as_deref(), Some("Anotado"));
    assert_eq!(server.pressed(), [(bot.clone(), MessageId::new("40"), vec![1, 2, 3])]);
    eventually("the message to say what was chosen", || {
        let stored = account.archive().message(&bot, &MessageId::new("40")).unwrap().unwrap().message;
        stored.text.as_deref() == Some("Você escolheu pão") && !stored.edited
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_build_without_telegram_refuses_its_accounts_and_whatsapp_has_none_of_its_manners() {
    let mut h = harness().await;
    // The plain mock plays every channel, so the account exists; a build with WhatsApp alone refuses it.
    let only_whatsapp = Backends::new(Arc::new(MockBackend::new()));
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(WorkspaceConfig::new(dir.path()), only_whatsapp, &keys()).await.unwrap();
    assert!(matches!(workspace.add_telegram_account("Pessoal", GREEN, None).await, Err(CoreError::NoSuchChannel)));
    workspace.shutdown().await;

    // A WhatsApp account keeps the id it sent a message under, and looks a number up as a number.
    let (account, server) = add_online(&mut h, "Empresa").await;
    let alice = Jid::new(ALICE);
    let id = account.send_text(&alice, "oi");
    eventually("the text to go out", || status_of(&account, &alice, &id) == Some(DeliveryStatus::Sent)).await;
    assert_eq!(server.sent()[0].id, id);
    assert_eq!(account.profile().own_address(), Some(Jid::new("5511999990001@s.whatsapp.net")));
    account.start_chat("5511955556666");
    let found = wait_for(&mut h.events, |event| match event {
        Event::NumberFound { chat, .. } => Some(chat.clone()),
        _ => None,
    })
    .await;
    assert_eq!(found, Ok(Some(Jid::new("5511955556666@s.whatsapp.net"))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sound_that_arrives_is_told_of_on_an_account_set_to_write_them_down() {
    let mut h = harness().await;
    let (account, server) = add_online(&mut h, "Empresa").await;
    let voice = |from_me: bool, words: Option<&str>| {
        let mut message = incoming(ALICE, "Alice");
        message.kind = MessageKind::Voice;
        message.text = words.map(str::to_owned);
        message.from_me = from_me;
        message
    };

    // An account starts without it: the voice note is a message as any other.
    assert!(!account.profile().transcribe);
    server.deliver(vec![voice(false, None)]);
    wait_for(&mut h.events, |e| matches!(e, Event::Notify { .. }).then_some(())).await;

    h.workspace.set_transcribe(account.id(), true).unwrap();
    let told = wait_for(&mut h.events, |e| match e {
        Event::ProfileChanged(profile) => Some(profile.transcribe),
        _ => None,
    })
    .await;
    assert!(told && account.profile().transcribe);

    // Words, a sound that came with words of its own and a sound sent from the phone are
    // not to be written down. The one before the choice was made is not told of either:
    // the first sound told of is the last of these.
    let wanted = voice(false, None);
    let id = wanted.id.clone();
    server.deliver(vec![incoming(ALICE, "Alice"), voice(false, Some("ouça")), voice(true, None), wanted]);
    let (chat, message) = wait_for(&mut h.events, |e| match e {
        Event::SoundArrived { chat, message, .. } => Some((chat.clone(), message.clone())),
        _ => None,
    })
    .await;
    assert_eq!((chat, message), (Jid::new(ALICE), id));

    // The choice is kept with the account.
    h.workspace.set_transcribe(account.id(), false).unwrap();
    assert!(!account.profile().transcribe);
    assert!(matches!(h.workspace.set_transcribe(AccountId::new(), true), Err(CoreError::NoSuchAccount)));
}
