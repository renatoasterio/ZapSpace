//! Calls against a line that answers as the server does: what rings, what is
//! answered, refused, placed and hung up, and the key both sides agree on.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use grammers_client::session::Session as _;
use grammers_client::session::types::{PeerAuth, PeerInfo};
use grammers_client::tl;
use tokio::sync::mpsc;
use zapspace_model::{AccountDirs, Jid};
use zapspace_wa::{CallAudio, CallNotice, CallState, Command, Event};

use super::dh::{self, Group};
use super::{VERSION, command, heard};
use crate::session::Ctx;
use crate::store::Store;
use crate::wire::testing::{Fake, rpc};

const ME: i64 = 1;
const ANA: i64 = 5;
const GROUP: i64 = 3;

struct Setup {
    ctx: Arc<Ctx<Fake>>,
    wire: Arc<Fake>,
    events: mpsc::Receiver<Event>,
    /// The reasons each hang-up gave, in order.
    discarded: Arc<Mutex<Vec<tl::enums::PhoneCallDiscardReason>>>,
    _folder: tempfile::TempDir,
}

async fn setup() -> Setup {
    let folder = tempfile::tempdir().unwrap();
    let dirs = AccountDirs::new(folder.path().to_owned());
    dirs.ensure().unwrap();
    let store = Store::open(&dirs.device_db(), &[7; 32]).unwrap();
    let ana = PeerInfo::User { id: ANA, auth: Some(PeerAuth::from_hash(55)), bot: Some(false), is_self: Some(false) };
    store.cache_peer(ana).await.unwrap();
    let wire = Fake::new();
    wire.on(|_: &tl::functions::messages::GetDhConfig| {
        Ok(tl::types::messages::DhConfig { g: 2, p: dh::rfc3526(), version: 1, random: vec![3; 256] }.into())
    });
    wire.on(|_: &tl::functions::phone::ReceivedCall| Ok(true));
    wire.on(|_: &tl::functions::phone::SendSignalingData| Ok(true));
    let discarded = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&discarded);
    wire.on(move |request: &tl::functions::phone::DiscardCall| {
        kept.lock().unwrap().push(request.reason.clone());
        Ok(tl::enums::Updates::TooLong)
    });
    let (told, events) = mpsc::channel(64);
    let ctx = Ctx::new(Arc::clone(&wire), Arc::new(store), told, ME);
    Setup { ctx, wire, events, discarded, _folder: folder }
}

impl Setup {
    /// The next thing told of a call.
    async fn call(&mut self) -> CallNotice {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), self.events.recv()).await;
            match event.expect("something is told in time").expect("the line is open") {
                Event::Call(notice) => return notice,
                _ => continue,
            }
        }
    }

    /// Nothing is told of a call for a while.
    async fn quiet(&mut self) {
        let event = tokio::time::timeout(Duration::from_millis(300), self.events.recv()).await;
        assert!(!matches!(event, Ok(Some(Event::Call(_)))), "{event:?}");
    }

    fn reasons(&self) -> Vec<tl::enums::PhoneCallDiscardReason> {
        self.discarded.lock().unwrap().clone()
    }

    /// Waits for the line to have been asked something.
    async fn asked(&self, name: &str) {
        for _ in 0..200 {
            if self.wire.count(name) > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{name} was never asked: {:?}", self.wire.asked());
    }
}

fn protocol(version: &str) -> tl::enums::PhoneCallProtocol {
    tl::types::PhoneCallProtocol {
        udp_p2p: true,
        udp_reflector: true,
        min_layer: 65,
        max_layer: 92,
        library_versions: vec![version.to_owned()],
    }
    .into()
}

fn sound() -> CallAudio {
    let (_mic_in, mic) = async_channel::bounded(4);
    let (speaker, _heard) = async_channel::bounded(4);
    CallAudio { mic, speaker }
}

fn group() -> Group {
    Group::new(2, &dh::rfc3526()).unwrap()
}

fn requested(id: i64, video: bool, g_a_hash: Vec<u8>, version: &str) -> tl::enums::PhoneCall {
    tl::types::PhoneCallRequested {
        video,
        id,
        access_hash: id + 1,
        date: 0,
        admin_id: ANA,
        participant_id: ME,
        g_a_hash,
        protocol: protocol(version),
    }
    .into()
}

fn ready(id: i64, admin: i64, g_a_or_b: Vec<u8>, key_fingerprint: i64) -> tl::enums::PhoneCall {
    let stun = tl::types::PhoneConnectionWebrtc {
        turn: false,
        stun: true,
        id: 1,
        ip: "127.0.0.1".into(),
        ipv6: String::new(),
        port: 9,
        username: String::new(),
        password: String::new(),
    };
    tl::types::PhoneCall {
        p2p_allowed: true,
        video: false,
        conference_supported: false,
        id,
        access_hash: id + 1,
        date: 0,
        admin_id: admin,
        participant_id: if admin == ME { ANA } else { ME },
        g_a_or_b,
        key_fingerprint,
        protocol: protocol(VERSION),
        connections: vec![stun.into()],
        start_date: 0,
        custom_parameters: None,
    }
    .into()
}

fn discarded(id: i64, reason: tl::enums::PhoneCallDiscardReason) -> tl::enums::PhoneCall {
    tl::types::PhoneCallDiscarded {
        need_rating: false,
        need_debug: false,
        video: false,
        id,
        reason: Some(reason),
        duration: None,
    }
    .into()
}

#[tokio::test]
async fn a_call_rings_and_is_refused() {
    let mut setup = setup().await;
    heard(&setup.ctx, &requested(40, true, vec![1; 32], VERSION));
    let ringing = setup.call().await;
    assert_eq!(ringing.state, CallState::Ringing);
    assert_eq!((ringing.id.as_str(), &ringing.from, ringing.video), ("40", &Jid::tg_user(ANA), true));
    assert_eq!(setup.wire.count("ReceivedCall"), 1, "the caller hears it rings here");
    // The server says it again: it rings once.
    heard(&setup.ctx, &requested(40, true, vec![1; 32], VERSION));
    command(Arc::clone(&setup.ctx), Command::RejectCall { id: "40".into() }).await;
    assert_eq!(setup.call().await.state, CallState::Over);
    assert_eq!(setup.reasons(), [tl::enums::PhoneCallDiscardReason::Busy]);
    assert_eq!(setup.wire.count("ReceivedCall"), 1);
}

#[tokio::test]
async fn a_call_the_caller_gave_up_is_missed() {
    let mut setup = setup().await;
    heard(&setup.ctx, &requested(41, false, vec![1; 32], VERSION));
    assert_eq!(setup.call().await.state, CallState::Ringing);
    heard(&setup.ctx, &discarded(41, tl::enums::PhoneCallDiscardReason::Missed));
    let missed = setup.call().await;
    assert_eq!((missed.id.as_str(), missed.state), ("41", CallState::Missed));
    assert!(setup.reasons().is_empty(), "nothing to hang up");
}

#[tokio::test]
async fn a_call_answered_on_another_device_is_over_here() {
    let mut setup = setup().await;
    heard(&setup.ctx, &requested(42, false, vec![1; 32], VERSION));
    assert_eq!(setup.call().await.state, CallState::Ringing);
    heard(&setup.ctx, &tl::types::PhoneCallEmpty { id: 42 }.into());
    assert_eq!(setup.call().await.state, CallState::Over);
}

#[tokio::test]
async fn a_call_in_a_version_this_side_does_not_speak_rings_elsewhere_only() {
    let mut setup = setup().await;
    heard(&setup.ctx, &requested(43, false, vec![1; 32], "11.0.0"));
    setup.quiet().await;
    assert_eq!(setup.wire.count("ReceivedCall"), 0);
}

#[tokio::test]
async fn answering_a_call_that_does_not_ring_fails_at_once() {
    let mut setup = setup().await;
    command(Arc::clone(&setup.ctx), Command::AnswerCall { id: "44".into(), audio: sound(), video: None }).await;
    let failed = setup.call().await;
    assert_eq!((failed.id.as_str(), failed.state), ("44", CallState::Failed));
}

/// Answered here: the key is the one both sides compute, and the call goes on
/// until it is hung up.
#[tokio::test]
async fn a_call_is_answered_with_the_key_the_caller_promised() {
    let mut setup = setup().await;
    let group = group();
    let a = dh::secret(&[]).unwrap();
    let g_a = group.public(&a).unwrap();
    let g_b = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&g_b);
    setup.wire.on(move |request: &tl::functions::phone::AcceptCall| {
        *kept.lock().unwrap() = request.g_b.clone();
        Ok(tl::types::phone::PhoneCall { phone_call: tl::types::PhoneCallEmpty { id: 45 }.into(), users: vec![] }
            .into())
    });
    heard(&setup.ctx, &requested(45, false, dh::commitment(&g_a).to_vec(), VERSION));
    assert_eq!(setup.call().await.state, CallState::Ringing);
    let answer = Command::AnswerCall { id: "45".into(), audio: sound(), video: None };
    command(Arc::clone(&setup.ctx), answer).await;
    setup.asked("AcceptCall").await;
    let key = group.shared(&g_b.lock().unwrap(), &a).unwrap();
    heard(&setup.ctx, &ready(45, ANA, g_a.to_vec(), dh::fingerprint(&key)));
    // The key matched: nothing failed, and the call waits for the other side.
    setup.quiet().await;
    command(Arc::clone(&setup.ctx), Command::HangUp { id: "45".into() }).await;
    assert_eq!(setup.call().await.state, CallState::Over);
    assert_eq!(setup.reasons(), [tl::enums::PhoneCallDiscardReason::Hangup]);
}

#[tokio::test]
async fn a_caller_whose_key_is_not_the_promised_one_is_refused() {
    let mut setup = setup().await;
    let group = group();
    let a = dh::secret(&[]).unwrap();
    let g_a = group.public(&a).unwrap();
    setup.wire.on(|_: &tl::functions::phone::AcceptCall| {
        Ok(tl::types::phone::PhoneCall { phone_call: tl::types::PhoneCallEmpty { id: 46 }.into(), users: vec![] }
            .into())
    });
    // It promised another value than the one it brings.
    heard(&setup.ctx, &requested(46, false, vec![9; 32], VERSION));
    assert_eq!(setup.call().await.state, CallState::Ringing);
    command(Arc::clone(&setup.ctx), Command::AnswerCall { id: "46".into(), audio: sound(), video: None }).await;
    setup.asked("AcceptCall").await;
    heard(&setup.ctx, &ready(46, ANA, g_a.to_vec(), 0));
    assert_eq!(setup.call().await.state, CallState::Failed);
    assert_eq!(setup.reasons(), [tl::enums::PhoneCallDiscardReason::Disconnect]);
}

/// Placed here: told as calling with its id, the key confirmed once the other side
/// answers, the offer sent through the signaling, then hung up.
#[tokio::test]
async fn a_call_is_placed_confirmed_and_hung_up() {
    let mut setup = setup().await;
    let promised = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&promised);
    setup.wire.on(move |request: &tl::functions::phone::RequestCall| {
        assert_eq!(request.user_id, tl::enums::InputUser::User(tl::types::InputUser { user_id: ANA, access_hash: 55 }));
        assert!(request.video);
        *kept.lock().unwrap() = request.g_a_hash.clone();
        let waiting = tl::types::PhoneCallWaiting {
            video: true,
            id: 50,
            access_hash: 51,
            date: 0,
            admin_id: ME,
            participant_id: ANA,
            protocol: protocol(VERSION),
            receive_date: None,
        };
        Ok(tl::types::phone::PhoneCall { phone_call: waiting.into(), users: vec![] }.into())
    });
    let confirmed = Arc::new(Mutex::new((Vec::new(), 0)));
    let kept = Arc::clone(&confirmed);
    setup.wire.on(move |request: &tl::functions::phone::ConfirmCall| {
        *kept.lock().unwrap() = (request.g_a.clone(), request.key_fingerprint);
        Ok(tl::types::phone::PhoneCall { phone_call: ready(50, ME, vec![], request.key_fingerprint), users: vec![] }
            .into())
    });
    let (camera, video) = video();
    let place = Command::PlaceCall { to: Jid::tg_user(ANA), audio: sound(), video: Some(video) };
    let call = tokio::spawn(command(Arc::clone(&setup.ctx), place));
    let calling = setup.call().await;
    assert_eq!(calling.state, CallState::Calling);
    assert_eq!((calling.id.as_str(), &calling.from, calling.video), ("50", &Jid::tg_user(ANA), true));

    let group = group();
    let b = dh::secret(&[]).unwrap();
    let g_b = group.public(&b).unwrap();
    let accepted = tl::types::PhoneCallAccepted {
        video: true,
        id: 50,
        access_hash: 51,
        date: 0,
        admin_id: ME,
        participant_id: ANA,
        g_b: g_b.to_vec(),
        protocol: protocol(VERSION),
    };
    heard(&setup.ctx, &accepted.into());
    // The offer goes through the signaling once the key is there.
    setup.asked("SendSignalingData").await;
    let (g_a, fingerprint) = confirmed.lock().unwrap().clone();
    assert_eq!(dh::commitment(&g_a)[..], promised.lock().unwrap()[..], "the value is the promised one");
    assert_eq!(fingerprint, dh::fingerprint(&group.shared(&g_a, &b).unwrap()), "both sides have the same key");

    command(Arc::clone(&setup.ctx), Command::HangUp { id: "50".into() }).await;
    assert_eq!(setup.call().await.state, CallState::Over);
    assert_eq!(setup.reasons(), [tl::enums::PhoneCallDiscardReason::Hangup]);
    tokio::time::timeout(Duration::from_secs(5), call).await.unwrap().unwrap();
    drop(camera);
}

#[tokio::test]
async fn a_placed_call_the_other_side_refuses_is_over() {
    let mut setup = setup().await;
    setup.wire.on(|_: &tl::functions::phone::RequestCall| {
        let waiting = tl::types::PhoneCallWaiting {
            video: false,
            id: 52,
            access_hash: 53,
            date: 0,
            admin_id: ME,
            participant_id: ANA,
            protocol: protocol(VERSION),
            receive_date: Some(1),
        };
        Ok(tl::types::phone::PhoneCall { phone_call: waiting.into(), users: vec![] }.into())
    });
    let place = Command::PlaceCall { to: Jid::tg_user(ANA), audio: sound(), video: None };
    let call = tokio::spawn(command(Arc::clone(&setup.ctx), place));
    assert_eq!(setup.call().await.state, CallState::Calling);
    heard(&setup.ctx, &discarded(52, tl::enums::PhoneCallDiscardReason::Busy));
    assert_eq!(setup.call().await.state, CallState::Over);
    assert!(setup.reasons().is_empty(), "it is over already");
    call.await.unwrap();
}

#[tokio::test]
async fn a_call_that_cannot_be_placed_fails_without_an_id() {
    let mut setup = setup().await;
    // A group is not called.
    let place = Command::PlaceCall { to: Jid::tg_chat(GROUP), audio: sound(), video: None };
    command(Arc::clone(&setup.ctx), place).await;
    let failed = setup.call().await;
    assert_eq!((failed.id.as_str(), &failed.from, failed.state), ("", &Jid::tg_chat(GROUP), CallState::Failed));
    // The person does not take calls.
    setup.wire.on(|_: &tl::functions::phone::RequestCall| Err(rpc(403, "USER_PRIVACY_RESTRICTED")));
    let place = Command::PlaceCall { to: Jid::tg_user(ANA), audio: sound(), video: None };
    command(Arc::clone(&setup.ctx), place).await;
    let failed = setup.call().await;
    assert_eq!((failed.id.as_str(), failed.state), ("", CallState::Failed));
}

/// The ends of a camera that shows nothing.
fn video() -> (
    (async_channel::Sender<zapspace_wa::CameraUnit>, async_channel::Receiver<zapspace_wa::VideoUnit>),
    zapspace_wa::CallVideo,
) {
    let (camera_in, camera) = async_channel::bounded(4);
    let (screen, screen_out) = async_channel::bounded(4);
    let (refresh, _) = async_channel::bounded(4);
    let (_, ask) = async_channel::bounded(1);
    let (encode_as, _) = async_channel::bounded(1);
    let formats = vec![zapspace_wa::VideoFormat::H264, zapspace_wa::VideoFormat::Vp8];
    ((camera_in, screen_out), zapspace_wa::CallVideo { camera, screen, refresh, ask, formats, encode_as })
}
