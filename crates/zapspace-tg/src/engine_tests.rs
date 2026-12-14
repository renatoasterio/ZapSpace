//! The engine itself driving this adapter, against a line that answers what the test
//! says: what the two agree on is only proved with both of them running.

use std::sync::Arc;
use std::time::Duration;

use grammers_client::tl;
use tokio::sync::{broadcast, mpsc};
use tokio::time::{sleep, timeout};
use zapspace_core::{AccountHandle, Backends, BackoffConfig, Event, StaticKeys, Timing, Workspace, WorkspaceConfig};
use zapspace_model::{
    Channel, ChatFlags, DeliveryStatus, Jid, LinkState, MessageId, PairingPrompt, Rgb, Secret, SecretKey, Timestamp,
};
use zapspace_wa::mock::MockBackend;
use zapspace_wa::{AccountContext, Backend, Session};

use crate::fixtures;
use crate::session::{self, Shared};
use crate::session_tests::{ANA, GROUP, HASH, ME, ana, from_ana, line, new_message, news, people, success, token};
use crate::store::Store;
use crate::wire::testing::Fake;

/// This adapter with a line of the test's in the place of the service.
struct Played {
    wire: Arc<Fake>,
    shared: Arc<Shared>,
}

impl Backend for Played {
    fn start(&self, context: AccountContext) -> Session {
        let (commands, heard) = mpsc::channel(256);
        let (told, events) = mpsc::channel(256);
        let wire = Arc::clone(&self.wire);
        let dial = move |_store: Arc<Store>, _api_id: i32| Arc::clone(&wire);
        let task = tokio::spawn(session::run(context, Arc::clone(&self.shared), dial, heard, told));
        Session { commands, events, task }
    }
}

async fn wait_for<T>(events: &mut broadcast::Receiver<Event>, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
    let waiting = async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("the engine stopped telling"),
            }
        }
    };
    timeout(Duration::from_secs(5), waiting).await.expect("the engine tells it")
}

async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let waiting = async {
        while !condition() {
            sleep(Duration::from_millis(5)).await;
        }
    };
    assert!(timeout(Duration::from_secs(5), waiting).await.is_ok(), "timed out waiting for: {what}");
}

fn status_of(account: &AccountHandle, chat: &Jid, id: &str) -> Option<DeliveryStatus> {
    account.archive().message(chat, &MessageId::new(id)).unwrap().map(|stored| stored.message.status)
}

/// The ids of a chat's messages, from the oldest: the archive tells them from the newest.
fn ids_of(account: &AccountHandle, chat: &Jid) -> Vec<String> {
    let page = account.archive().page(chat, None, 100).unwrap();
    page.messages.iter().rev().map(|stored| stored.message.id.as_str().to_owned()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_engine_enters_an_account_keeps_what_comes_and_numbers_what_goes() {
    let wire = line();
    let mut codes = 0;
    wire.on(move |_: &tl::functions::auth::ExportLoginToken| {
        codes += 1;
        Ok(if codes == 1 { token() } else { success() })
    });
    wire.on(|request: &tl::functions::messages::SendMessage| {
        assert_eq!(request.message, "olá");
        let sent = tl::types::UpdateShortSentMessage {
            out: true,
            id: 77,
            pts: 0,
            pts_count: 1,
            date: i32::try_from(Timestamp::now().as_secs()).unwrap(),
            media: None,
            entities: None,
            ttl_period: None,
        };
        Ok(sent.into())
    });
    wire.on(|request: &tl::functions::messages::GetHistory| {
        assert_eq!(request.offset_id, 9);
        let older = vec![from_ana(8, "isso").into(), from_ana(7, "combinado").into()];
        Ok(tl::types::messages::Messages { messages: older, topics: vec![], chats: vec![], users: people() }.into())
    });

    let dir = tempfile::tempdir().unwrap();
    let mut config = WorkspaceConfig::new(dir.path());
    config.timing = Timing {
        backoff: BackoffConfig { base: Duration::from_millis(20), max: Duration::from_millis(80), jitter: 0.0 },
        stable_after: Duration::from_millis(200),
        stop_grace: Duration::from_secs(2),
        outbox_max_age: Duration::from_secs(600),
        address_book_after: Duration::from_millis(60),
        avatar_spacing: Duration::from_millis(10),
    };
    let played = Played { wire: Arc::clone(&wire), shared: Arc::default() };
    let backends = Backends::new(Arc::new(MockBackend::new())).with_telegram(Arc::new(played));
    let keys = StaticKeys::new(SecretKey::from_bytes([42; 32]));
    let workspace = Workspace::open(config, backends, &keys).await.unwrap();
    let mut events = workspace.subscribe();

    // Entering: the values typed when the account was added, then the code to scan.
    let values = Secret::new(format!("12345:{HASH}"));
    let account = workspace.add_telegram_account("Pessoal", Rgb(0x25, 0xd3, 0x66), Some(values)).await.unwrap();
    assert_eq!(account.channel(), Channel::Telegram);
    let id = account.id();
    let code = wait_for(&mut events, |event| match event {
        Event::LinkChanged { account, state: LinkState::Pairing(PairingPrompt::Qr(code)) } if *account == id => {
            Some(code.clone())
        }
        _ => None,
    })
    .await;
    assert!(code.starts_with("tg://login?token="));
    wire.scan();
    wait_for(&mut events, |event| match event {
        Event::LinkChanged { account, state } if *account == id && state.is_online() => Some(()),
        _ => None,
    })
    .await;
    let profile = account.profile();
    assert_eq!((profile.phone.as_deref(), profile.address), (Some("5511999990000"), Some(Jid::tg_user(ME))));

    // The chats the service lists, as it tells them.
    let archive = account.archive();
    eventually("the chats to be listed", || archive.chat(&news()).unwrap().is_some_and(|chat| chat.pinned)).await;
    // What is said of each chat is stored a piece at a time: the last pieces are waited for too.
    eventually("the group to be silenced", || {
        archive.chat(&Jid::tg_chat(GROUP)).unwrap().is_some_and(|chat| chat.is_muted(Timestamp::now()))
    })
    .await;
    eventually("the last messages to be stored", || ids_of(&account, &ana()).len() == 2).await;
    eventually("what was read to be marked", || status_of(&account, &ana(), "9") == Some(DeliveryStatus::Read)).await;
    let with_ana = archive.chat(&ana()).unwrap().unwrap();
    assert_eq!((with_ana.name.as_deref(), with_ana.unread, with_ana.is_group), (Some("Ana"), 2, false));
    let channel = archive.chat(&news()).unwrap().unwrap();
    assert_eq!((channel.name.as_deref(), channel.flags, channel.unread), (Some("Notícias"), ChatFlags::READ_ONLY, 0));
    let family = archive.chat(&Jid::tg_chat(GROUP)).unwrap().unwrap();
    assert!(family.is_group && family.is_muted(Timestamp::now()));
    assert_eq!(ids_of(&account, &ana()), ["9", "10"]);
    assert_eq!(status_of(&account, &ana(), "9"), Some(DeliveryStatus::Read));
    assert_eq!(account.unread().messages, 2);

    // A message that arrives: the service is only told it was taken once it is stored.
    let now = i32::try_from(Timestamp::now().as_secs()).unwrap();
    let fresh = tl::types::Message { date: now, ..from_ana(11, "está aí?") };
    let stored = wire.push(vec![new_message(fresh)], people(), vec![]).await;
    timeout(Duration::from_secs(5), stored).await.expect("the engine stores it").expect("and says so");
    assert_eq!(ids_of(&account, &ana()), ["9", "10", "11"]);
    assert_eq!(archive.chat(&ana()).unwrap().unwrap().unread, 3);

    // What came before is brought when asked, and is not news.
    eventually("the new message to be counted", || account.unread().messages == 3).await;
    account.load_older(&ana());
    let more = wait_for(&mut events, |event| match event {
        Event::OlderLoaded { more, .. } => Some(*more),
        _ => None,
    })
    .await;
    assert_eq!(more, Ok(false));
    assert_eq!(ids_of(&account, &ana()), ["7", "8", "9", "10", "11"]);
    assert_eq!((account.unread().messages, archive.chat(&ana()).unwrap().unwrap().unread), (3, 3));
    assert_eq!(wire.count("GetHistory"), 1);

    // What is sent goes under its own id and is kept under the one the service gave.
    let local = account.send_text(&ana(), "olá");
    let numbered = wait_for(&mut events, |event| match event {
        Event::MessageRenamed { from, to, .. } if *from == local => Some(to.clone()),
        _ => None,
    })
    .await;
    assert_eq!(numbered, MessageId::new("77"));
    assert!(archive.message(&ana(), &local).unwrap().is_none());
    eventually("the message to be marked as sent", || status_of(&account, &ana(), "77") == Some(DeliveryStatus::Sent))
        .await;
    // Its echo on the stream is not a second message, and a read mark reaches it.
    let echo = tl::types::Message { out: true, date: now, ..from_ana(77, "olá") };
    let read = tl::types::UpdateReadHistoryOutbox { peer: fixtures::peer_user(ANA), max_id: 77, pts: 0, pts_count: 1 };
    let stored = wire.push(vec![new_message(echo), read.into()], people(), vec![]).await;
    timeout(Duration::from_secs(5), stored).await.expect("the engine stores it").expect("and says so");
    eventually("the message to be read", || status_of(&account, &ana(), "77") == Some(DeliveryStatus::Read)).await;
    assert_eq!(ids_of(&account, &ana()), ["7", "8", "9", "10", "11", "77"]);
    // Who answers has read.
    assert_eq!(archive.chat(&ana()).unwrap().unwrap().unread, 0);

    workspace.shutdown().await;
    assert!(*wire.closed.lock().unwrap());
}
