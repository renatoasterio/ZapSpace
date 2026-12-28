//! The real thing: `whatsapp-rust` behind the [`Backend`] trait.
//!
//! One session is one task that owns the account's protocol client. Around it:
//!
//! * a **bridge** turns the library's events into ours (see `convert` for the
//!   rules) and keeps the little state the translation needs;
//! * an **inbound durability hook** hands every incoming message to the app and
//!   waits until the app confirms that it is stored before the library tells
//!   WhatsApp the message arrived. A message the app fails to store is sent
//!   again by the server: the app never loses one because it crashed or was
//!   closed at the wrong moment;
//! * two small sequential workers, so that a slow send never holds up reading
//!   a chat or changing presence, and none of them can reorder itself: one
//!   sends texts, the other does presence and read receipts.
//!
//! Account health: this is an unofficial client. It behaves like WhatsApp Web
//! (that is what the library speaks), sends only what the user types, and never
//! sends in bulk. Nothing here automates messaging.

mod convert;
pub use convert::{raw_is_forwarded, raw_is_nothing, raw_sharper_of, raw_words};
mod device;
mod favorites;
mod fetch;
mod outgoing;
mod upload;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tracing::{debug, info, warn};
use whatsapp_rust::bot::{Bot, EventDelivery};
use whatsapp_rust::http::HttpRequest;
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::privacy_settings;
use whatsapp_rust::proto_helpers::MessageBuilderExt as _;
use whatsapp_rust::types::call::{CallAction, IncomingCall};
use whatsapp_rust::types::events::{Event as WaEvent, EventKind, InboundMessage, LazyHistorySync, MessageBatch};
use whatsapp_rust::voip::{
    CallEvent, CallEvents, CallHandle, KeyframeUrgency, TimedVideoFrame, VideoFrame, VideoSource,
};
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore_binary::JidExt as _;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::device_props::PlatformType;
use whatsapp_rust::{
    AppStateResyncMode, ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType,
    WAPatchName,
};
use whatsapp_rust::{
    Client, InboundDurabilityHook, PresenceError, PresencePolicy, SendError, SendOptions, SendRequest,
    StatusPrivacySetting, StatusSendOptions,
};
use zapspace_model::{
    BlockReason, Change, ChatMeta, ContactInfo, Folder, Jid, LinkPreview, LinkState, Message, MessageChange, MessageId,
    Origin, OutgoingMedia, PairingPrompt, ReadTarget, Timestamp,
};

use crate::{
    AccountContext, Backend, CallAudio, CallNotice, CallState, CallVideo, Command, Committed, Event, Profile, Reply,
    SendRefusal, Session, StatusAudience,
};

/// Setting a call up (keys, the offer or the answer, the relay) may take this long.
const CALL_SETUP: Duration = Duration::from_secs(45);
/// A call placed here rings this long before it is given up.
const CALL_UNANSWERED: Duration = Duration::from_secs(60);

/// The next thing a call tells; never, once it has nothing more to tell.
/// The two ends of a call's pictures: the app's, and the one the library fills.
#[derive(Clone)]
struct Sight {
    video: CallVideo,
    camera: Camera,
    sink: async_channel::Sender<VideoFrame>,
}

impl Sight {
    /// Hands the other side's pictures on to the app as they come. One the app has no
    /// room for is dropped: the decoder asks for a picture that stands alone.
    fn new(video: CallVideo) -> Self {
        let (sink, pictures) = async_channel::bounded::<VideoFrame>(8);
        let screen = video.screen.clone();
        tokio::spawn(async move {
            while let Ok(frame) = pictures.recv().await {
                let unit = crate::VideoUnit {
                    data: frame.data,
                    format: crate::VideoFormat::H264,
                    whole: frame.keyframe,
                    turns: upright_turns(frame.orientation),
                    from: frame.sender.as_ref().map(convert::jid),
                };
                if matches!(screen.try_send(unit), Err(async_channel::TrySendError::Closed(_))) {
                    return;
                }
            }
        });
        // Blocking here is what the app's end watches: when it finds no room it drops a
        // picture and has the camera make one that stands alone.
        let (timed, frames) = async_channel::bounded::<TimedVideoFrame>(2);
        let camera = video.camera.clone();
        tokio::spawn(async move {
            while let Ok(unit) = camera.recv().await {
                // WhatsApp's calls are H.264 only, and this side never asks for another.
                if unit.format != crate::VideoFormat::H264 {
                    continue;
                }
                let frame = TimedVideoFrame::builder().data(unit.data).timestamp(unit.stamp).build();
                if timed.send(frame).await.is_err() {
                    return;
                }
            }
        });
        Self { video, camera: Camera { frames }, sink }
    }
}

/// The camera as the library takes it: every picture with the time it was taken at, so
/// the other side shows them at the camera's own pace. Counted evenly instead, a camera
/// that slows down in poor light plays in fits and starts over there.
#[derive(Clone)]
struct Camera {
    frames: async_channel::Receiver<TimedVideoFrame>,
}

impl VideoSource for Camera {
    fn frames(&self) -> async_channel::Receiver<Vec<u8>> {
        // Never used: the pictures go by `timed_frames`.
        async_channel::bounded(1).1
    }

    fn timed_frames(&self) -> Option<async_channel::Receiver<TimedVideoFrame>> {
        Some(self.frames.clone())
    }

    fn rtp_timestamp_stride(&self) -> u32 {
        // Thirty pictures a second, for whatever still counts them evenly.
        3000
    }
}

/// What an answer says of the message it answers: which one, whose, and what it was.
fn answered(reply: &Reply) -> wa::ContextInfo {
    use whatsapp_rust::prelude::MessageExt;
    use whatsapp_rust::waproto::protobuf::MessageField;
    let kept = reply.raw.as_deref().and_then(|raw| whatsapp_rust::waproto::codec::message_decode(raw).ok());
    let mut quoted = match kept {
        Some(kept) => kept.get_base_message().clone(),
        None => wa::Message::text(reply.quote.text.clone()),
    };
    // Its own bookkeeping, and the message it answered in turn, are not passed along.
    quoted.message_context_info = Default::default();
    macro_rules! bare {
        ($($part:ident),*) => {$(
            if let Some(part) = quoted.$part.as_option_mut() {
                part.context_info = Default::default();
            }
        )*};
    }
    bare!(extended_text_message, image_message, video_message, audio_message, document_message, sticker_message);
    let mut context = wa::ContextInfo::default();
    context.stanza_id = Some(reply.quote.id.as_str().to_owned());
    context.participant = Some(reply.quote.sender.as_str().to_owned());
    if reply.from_status {
        // Where the answered message lives: among the statuses, not in this chat.
        context.remote_jid = Some(Jid::STATUS.to_owned());
    } else if let Some(origin) = &reply.quote.origin {
        // A message of a group, answered in the chat with whoever wrote it: the other
        // side shows the quote with the name of the group.
        context.remote_jid = Some(origin.as_str().to_owned());
    }
    context.quoted_message = MessageField::some(quoted);
    context
}

/// Quarter turns clockwise that put a picture upright, from what the other side says of
/// it: how far its camera is turned clockwise, which is undone the other way round.
fn upright_turns(orientation: u8) -> u8 {
    (4 - (orientation & 3)) & 3
}

/// The addresses the account itself has in a call: it is not shown among the others.
fn own_addresses(client: &Client) -> Vec<whatsapp_rust::Jid> {
    [client.lid(), client.pn()].into_iter().flatten().collect()
}

/// The next time the decoder of a call asks for a picture that stands alone.
async fn next_ask(sight: &mut Option<Sight>) {
    let asked = match sight {
        Some(sight) => sight.video.ask.recv().await.is_ok(),
        None => std::future::pending().await,
    };
    if !asked {
        // The app let go of its end: nothing more will be asked.
        *sight = None;
        std::future::pending::<()>().await;
    }
}

async fn next_call_event(events: &mut Option<CallEvents>) -> Option<CallEvent> {
    match events {
        Some(events) => events.recv().await.ok(),
        None => std::future::pending().await,
    }
}

/// One attempt to send a text may take this long before it is tried again.
const SEND_ATTEMPT: Duration = Duration::from_secs(45);
/// How many times a text is tried (always under the same id, so the server and
/// the recipient see one message even if an earlier attempt got through).
const SEND_ATTEMPTS: u32 = 3;
/// How long a text waits for the connection to come back.
const SEND_WAITS_FOR_CONNECTION: Duration = Duration::from_secs(60);
/// The most one attachment may hold the queue, uploads and retries together.
/// Past it the attachment is given up on (it stays in the outbox, marked
/// failed) so the messages behind it are not stuck for hours.
const MEDIA_JOB_MAX: Duration = Duration::from_secs(15 * 60);
/// How long the app has to say a batch of messages is stored. Past this the
/// batch is not acknowledged, and the server sends it again later.
const COMMIT_DEADLINE: Duration = Duration::from_secs(30);
/// How long a clean disconnection may take.
/// The address book arrives one entry per event, hundreds in a row: they are handed
/// over together after this long, so that the app stores them at once.
const CONTACTS_SETTLE: Duration = Duration::from_millis(400);
/// A profile picture is small; a server that takes longer is not answering.
const AVATAR_WAIT: Duration = Duration::from_secs(20);
/// Pictures bigger than this are not what was asked for (the small one is a few KiB).
const AVATAR_MAX_BYTES: usize = 512 * 1024;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(8);
/// Messages and chats of a history sync are handed over in batches of this size.
const HISTORY_BATCH_MESSAGES: usize = 500;
const HISTORY_BATCH_CHATS: usize = 100;
/// People asked about in one question to the server, when looking for companies.
const BUSINESSES_AT_ONCE: usize = 50;

/// The kinds of event the bridge listens to. Everything else the library
/// reports (typing, who is seen online…) is not materialised at all.
const KINDS: &[EventKind] = &[
    EventKind::Connected,
    EventKind::Disconnected,
    EventKind::PairSuccess,
    EventKind::PairError,
    EventKind::LoggedOut,
    EventKind::PairingQrCode,
    EventKind::PairingCode,
    EventKind::PairingCodeError,
    EventKind::PairingQrCodesExhausted,
    EventKind::ClientOutdated,
    EventKind::TemporaryBan,
    EventKind::ConnectFailure,
    EventKind::StreamReplaced,
    EventKind::Messages,
    // What only the phone was given, something to be seen a single time among it.
    EventKind::UndecryptableMessage,
    EventKind::Receipt,
    EventKind::HistorySync,
    EventKind::SelfPushNameUpdated,
    EventKind::PinUpdate,
    EventKind::MuteUpdate,
    EventKind::ArchiveUpdate,
    EventKind::MarkChatAsReadUpdate,
    EventKind::DeleteMessageForMeUpdate,
    EventKind::ContactUpdate,
    EventKind::PictureUpdate,
    EventKind::GroupUpdate,
    EventKind::IncomingCall,
    EventKind::MissedCall,
    EventKind::CallEndedElsewhere,
    // The phone's history of calls: what it had when this device was linked, and each
    // call after that, placed or received anywhere.
    EventKind::CallLogSync,
    EventKind::CallLogHistory,
    EventKind::LabelEditUpdate,
    EventKind::LabelAssociationUpdate,
    EventKind::OfflineSyncCompleted,
    EventKind::FavoriteStickerUpdate,
];

/// Connects accounts to WhatsApp through `whatsapp-rust`.
#[derive(Clone, Debug, Default)]
pub struct WhatsAppBackend;

impl WhatsAppBackend {
    pub fn new() -> Self {
        Self
    }
}

impl Backend for WhatsAppBackend {
    fn start(&self, context: AccountContext) -> Session {
        let (commands, command_rx) = mpsc::channel(64);
        let (event_tx, events) = mpsc::channel(256);
        let task = tokio::spawn(session(context, command_rx, event_tx));
        Session { commands, events, task }
    }
}

// -- the bridge ----------------------------------------------------------------

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the event handlers share with the session task.
struct Bridge {
    events: mpsc::Sender<Event>,
    /// Disconnections since the last connection, for `Reconnecting { attempt }`.
    attempts: AtomicU32,
    /// Rung when the library has given up for good (logged out, banned…).
    ended: Notify,
    logged_out: AtomicBool,
    /// Set once the session is being taken down, so the disconnection that
    /// follows is not reported as a connection that dropped.
    closing: AtomicBool,
    /// Whether the connection is up, for texts that wait for it.
    online: watch::Sender<bool>,
    /// The user asked to link with a code typed on the phone, so the QR code is
    /// not shown. Cleared if the code could not be had.
    code_only: AtomicBool,
    /// A presence the app asked for before the library knew the account's name.
    pending_presence: Mutex<Option<bool>>,
    /// Messages the user gave up on before they went out.
    cancelled: Mutex<std::collections::HashSet<MessageId>>,
    /// The calls that are ringing, as they were offered: what refusing one needs.
    ringing: Mutex<std::collections::HashMap<String, IncomingCall>>,
    /// The calls answered or placed here that are not over.
    live: Mutex<std::collections::HashMap<String, CallHandle>>,
    /// The calls being answered: how to give one up before it is set up.
    answering: Mutex<std::collections::HashMap<String, Arc<Notify>>>,
    /// The pictures of the calls that have them, by the call's id.
    sights: Mutex<std::collections::HashMap<String, Sight>>,
    /// Address book entries waiting to be handed over together.
    contacts: Mutex<Vec<ContactInfo>>,
    /// Addresses whose phone number was already told, so that it is told once.
    numbered: Mutex<std::collections::HashSet<Jid>>,
    /// The question of what the groups are called, while it is out.
    naming_groups: Mutex<NamingGroups>,
    /// Whether the lists are about to be read again: changes to them come one by one,
    /// by the hundred when the phone hands everything over, and are read together.
    reading_lists: Arc<AtomicBool>,
    /// What the phone says of its favourite stickers, for the task that downloads them.
    favorites: mpsc::UnboundedSender<favorites::Told>,
}

#[derive(Default)]
struct NamingGroups {
    asking: bool,
    /// Asked for once more meanwhile: a group may have a chat now that it had not.
    again: bool,
}

impl Bridge {
    async fn call(&self, id: &str, from: &whatsapp_rust::Jid, video: bool, group: bool, state: CallState) {
        let notice = CallNotice { id: id.to_owned(), from: convert::jid(from), video, group, state };
        self.emit(Event::Call(notice)).await;
    }

    /// A step of a call somebody makes: it starts to ring, or it stops. What
    /// happens inside a call answered or placed here is told by the task that watches it.
    async fn on_call(&self, call: &IncomingCall) {
        let id = call.action.call_id();
        match &call.action {
            // One that rang while the account was away is told as missed, by its own event.
            CallAction::Offer { is_video, group_jid, .. } if !call.offline => {
                {
                    let mut ringing = lock(&self.ringing);
                    if ringing.len() >= 16 {
                        ringing.clear();
                    }
                    ringing.insert(id.to_owned(), call.clone());
                }
                self.call(id, &call.from, *is_video, group_jid.is_some(), CallState::Ringing).await;
            }
            CallAction::OfferNotice { is_video, is_group, .. } if !call.offline => {
                self.call(id, &call.from, *is_video, *is_group, CallState::Ringing).await;
            }
            CallAction::Accept { .. } | CallAction::Reject { .. } | CallAction::Terminate { .. } => {
                lock(&self.ringing).remove(id);
                // One that goes on here is watched by its own task, which knows better how
                // it ends: the other side answering is not the end of it.
                if !lock(&self.live).contains_key(id) && !lock(&self.answering).contains_key(id) {
                    self.call(id, &call.from, false, false, CallState::Over).await;
                }
            }
            _ => {}
        }
    }

    /// A step of a call that was answered or placed here.
    async fn step(&self, id: &str, with: &Jid, state: CallState) {
        let notice = CallNotice { id: id.to_owned(), from: with.clone(), video: false, group: false, state };
        self.emit(Event::Call(notice)).await;
    }

    /// Answers a call that is ringing and stays with it until it is over. It has pictures
    /// when the caller offered them and `video` is there to carry them.
    async fn answer(
        self: Arc<Self>,
        client: &Client,
        id: String,
        offered: Option<IncomingCall>,
        audio: CallAudio,
        video: Option<CallVideo>,
    ) {
        let Some(offered) = offered else {
            // It stopped ringing before the answer got here.
            self.step(&id, &Jid::new("0@s.whatsapp.net"), CallState::Over).await;
            return;
        };
        let with = convert::jid(&offered.from);
        let give_up = Arc::new(Notify::new());
        lock(&self.answering).insert(id.clone(), give_up.clone());
        let with_pictures = matches!(offered.action, CallAction::Offer { is_video: true, .. });
        let sight = video.filter(|_| with_pictures).map(Sight::new);
        let started = {
            let voip = client.voip();
            let mut accept = voip.accept(&offered).audio(audio.mic, audio.speaker);
            if let Some(sight) = &sight {
                accept = accept.video(sight.camera.clone(), sight.sink.clone());
            }
            let start = accept.start();
            tokio::select! {
                started = timeout(CALL_SETUP, start) => started.ok().and_then(|started| {
                    started.inspect_err(|error| warn!(%error, "a call could not be answered")).ok()
                }),
                // Dropping the answer half-way tells the caller it was given up.
                () = give_up.notified() => None,
            }
        };
        match started {
            Some(handle) => {
                lock(&self.live).insert(id.clone(), handle.clone());
                lock(&self.answering).remove(&id);
                let own = own_addresses(client);
                self.watch(id, with, handle, None, sight, own).await;
            }
            None => {
                lock(&self.answering).remove(&id);
                self.step(&id, &with, CallState::Failed).await;
            }
        }
    }

    /// Calls somebody, with pictures when `video` is given, and stays with the call until
    /// it is over.
    async fn place(self: Arc<Self>, client: &Client, to: Jid, audio: CallAudio, video: Option<CallVideo>) {
        let sight = video.map(Sight::new);
        let started = match convert::wa_jid(&to) {
            // A group: everybody in it is rung, and the call is one of several people.
            Some(group) if to.is_group() => {
                let voip = client.voip();
                let mut call = voip.group_call_by_id(&group).audio(audio.mic, audio.speaker);
                if let Some(sight) = &sight {
                    call = call.video(sight.camera.clone(), sight.sink.clone());
                }
                let start = call.start();
                timeout(CALL_SETUP, start).await.ok().and_then(|started| {
                    started.inspect_err(|error| warn!(%error, "a call to a group could not be placed")).ok()
                })
            }
            Some(peer) => {
                let voip = client.voip();
                let mut call = voip.call(&peer).audio(audio.mic, audio.speaker);
                if let Some(sight) = &sight {
                    call = call.video(sight.camera.clone(), sight.sink.clone());
                }
                let start = call.start();
                timeout(CALL_SETUP, start)
                    .await
                    .ok()
                    .and_then(|started| started.inspect_err(|error| warn!(%error, "a call could not be placed")).ok())
            }
            None => None,
        };
        let Some(handle) = started else {
            self.step("", &to, CallState::Failed).await;
            return;
        };
        let id = handle.call_id().to_owned();
        lock(&self.live).insert(id.clone(), handle.clone());
        self.step(&id, &to, CallState::Calling).await;
        let own = own_addresses(client);
        self.watch(id, to, handle, Some(Instant::now() + CALL_UNANSWERED), sight, own).await;
    }

    /// Follows a call until it ends, telling when the two sides connect and how it stops.
    /// One placed here that nobody answers by `answer_by` is ended.
    async fn watch(
        &self,
        id: String,
        with: Jid,
        handle: CallHandle,
        answer_by: Option<Instant>,
        mut sight: Option<Sight>,
        own: Vec<whatsapp_rust::Jid>,
    ) {
        if let Some(sight) = &sight {
            lock(&self.sights).insert(id.clone(), sight.clone());
        }
        let mut events = handle.take_events();
        // A call of several people already knows who was rung.
        if let Some(update) = handle.group_state().and_then(|state| state.snapshot().cloned()) {
            self.people(&id, &update, &own).await;
        }
        let mut look = tokio::time::interval(Duration::from_millis(300));
        let (mut connected, mut failed) = (false, false);
        loop {
            tokio::select! {
                () = handle.wait_ended() => break,
                _ = look.tick() => {
                    if !connected && handle.media_connected() {
                        connected = true;
                        self.step(&id, &with, CallState::Live).await;
                    }
                    if !connected && answer_by.is_some_and(|by| Instant::now() >= by) {
                        handle.terminate().await;
                        break;
                    }
                }
                event = next_call_event(&mut events) => match event {
                    Some(
                        CallEvent::MediaSetupFailed(_)
                        | CallEvent::RelayAllocateFailed(_)
                        | CallEvent::RelayAllocateTimedOut
                        | CallEvent::RelayReconnectTimedOut,
                    ) => {
                        warn!("a call lost its connection");
                        failed = true;
                        handle.terminate().await;
                        break;
                    }
                    // The other side cannot go on from what it has: the camera's next
                    // picture is to stand alone.
                    Some(CallEvent::VideoKeyframeNeeded) => {
                        if let Some(sight) = &sight {
                            let _ = sight.video.refresh.try_send(());
                        }
                    }
                    // Somebody came into a call of several people, or left it.
                    Some(CallEvent::GroupUpdated(update)) => self.people(&id, &update, &own).await,
                    Some(_) => {}
                    // Nothing more will be told: the end comes by `wait_ended`.
                    None => events = None,
                },
                () = next_ask(&mut sight) => handle.request_peer_keyframe(KeyframeUrgency::Immediate),
            }
        }
        lock(&self.live).remove(&id);
        lock(&self.sights).remove(&id);
        self.step(&id, &with, if failed { CallState::Failed } else { CallState::Over }).await;
    }

    /// Tells who is in a call of several people, the account itself left out.
    async fn people(
        &self,
        id: &str,
        update: &whatsapp_rust::types::group_call::GroupCallUpdate,
        own: &[whatsapp_rust::Jid],
    ) {
        let people = update
            .participants
            .iter()
            .filter(|person| {
                let same = |mine: &whatsapp_rust::Jid| mine.user == person.jid.user && mine.server == person.jid.server;
                !own.iter().any(same)
                    && !person.pn.as_ref().is_some_and(|phone| own.iter().any(|mine| mine.user == phone.user))
            })
            .map(|person| {
                let wire = convert::jid(&person.jid);
                crate::CallPerson { who: wire.clone(), wire, there: person.is_connected() }
            })
            .collect();
        self.emit(Event::CallPeople { id: id.to_owned(), people }).await;
    }

    /// Ends a call of this device: one that goes on, or one still being answered.
    async fn hang_up(&self, id: &str) {
        let handle = lock(&self.live).get(id).cloned();
        if let Some(handle) = handle {
            handle.terminate().await;
        } else if let Some(give_up) = lock(&self.answering).get(id).cloned() {
            give_up.notify_one();
        }
    }

    /// Ends every call of this device, for when the session goes away.
    async fn hang_up_all(&self) {
        let handles: Vec<CallHandle> = lock(&self.live).values().cloned().collect();
        for handle in handles {
            let _ = timeout(Duration::from_secs(3), handle.terminate()).await;
        }
    }

    fn new(events: mpsc::Sender<Event>, code_only: bool, favorites: mpsc::UnboundedSender<favorites::Told>) -> Self {
        Self {
            events,
            attempts: AtomicU32::new(0),
            ended: Notify::new(),
            logged_out: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            online: watch::channel(false).0,
            code_only: AtomicBool::new(code_only),
            pending_presence: Mutex::new(None),
            cancelled: Mutex::default(),
            ringing: Mutex::default(),
            live: Mutex::default(),
            answering: Mutex::default(),
            sights: Mutex::default(),
            contacts: Mutex::default(),
            numbered: Mutex::default(),
            naming_groups: Mutex::default(),
            reading_lists: Arc::default(),
            favorites,
        }
    }

    /// Hands an event to the app. `false` means the app is gone.
    async fn emit(&self, event: Event) -> bool {
        self.events.send(event).await.is_ok()
    }

    fn cancel(&self, id: MessageId) {
        let mut cancelled = lock(&self.cancelled);
        // Ids of messages that were never here pile up otherwise; nobody cancels this many at once.
        if cancelled.len() >= 256 {
            cancelled.clear();
        }
        cancelled.insert(id);
    }

    fn is_cancelled(&self, id: &MessageId) -> bool {
        lock(&self.cancelled).contains(id)
    }

    fn forget_cancel(&self, id: &MessageId) {
        lock(&self.cancelled).remove(id);
    }

    /// Keeps what was learnt about people and hands it over a moment later, with
    /// whatever else arrives in the meantime. Returns at once: the address book
    /// comes as a burst of events, and one that waits makes the next ones be dropped.
    fn gather(self: &Arc<Self>, contacts: Vec<ContactInfo>) {
        if contacts.is_empty() {
            return;
        }
        let first = {
            let mut waiting = lock(&self.contacts);
            let first = waiting.is_empty();
            waiting.extend(contacts);
            first
        };
        if first {
            let bridge = self.clone();
            tokio::spawn(async move {
                sleep(CONTACTS_SETTLE).await;
                let batch = std::mem::take(&mut *lock(&bridge.contacts));
                if !batch.is_empty() {
                    bridge.emit(Event::Contacts(batch)).await;
                }
            });
        }
    }

    /// Whether the phone number behind this address was not told yet.
    fn is_news(&self, contact: &ContactInfo) -> bool {
        let mut numbered = lock(&self.numbered);
        if numbered.len() >= 8192 {
            numbered.clear();
        }
        numbered.insert(contact.jid.clone())
    }

    /// Looks up, in what this device already knows, the phone numbers behind addresses
    /// that hide them. Nothing is asked of the server.
    async fn resolve(&self, client: &Client, jids: Vec<Jid>) {
        let mut contacts = Vec::new();
        for jid in jids {
            let Some(address) = convert::wa_jid(&jid) else {
                continue;
            };
            if let Ok(Some(entry)) = client.get_lid_pn_entry(&address).await {
                let phone: String =
                    entry.phone_number.chars().take_while(|c| *c != '@').filter(char::is_ascii_digit).collect();
                if !phone.is_empty() {
                    contacts.push(ContactInfo { phone: Some(phone), ..ContactInfo::new(jid) });
                }
            }
        }
        debug!(found = contacts.len(), "looked up phone numbers this device knows");
        if !contacts.is_empty() {
            self.emit(Event::Contacts(contacts)).await;
        }
    }

    /// The verified names of the companies among `jids`, asked of the server a few at a
    /// time. A batch that fails is let go: the next message from a company names it too.
    async fn name_businesses(&self, client: &Client, jids: Vec<Jid>) {
        let addresses: Vec<whatsapp_rust::Jid> = jids.iter().filter_map(convert::wa_jid).collect();
        let mut contacts = Vec::new();
        for batch in addresses.chunks(BUSINESSES_AT_ONCE) {
            match timeout(NUMBER_WAIT, client.contacts().get_user_info(batch)).await {
                Ok(Ok(found)) => {
                    contacts.extend(found.iter().filter_map(|(jid, info)| convert::business_name(jid, info)))
                }
                Ok(Err(error)) => debug!(%error, "could not ask which people are companies"),
                Err(_) => debug!("asking which people are companies took too long"),
            }
        }
        debug!(found = contacts.len(), "looked up the names of companies");
        if !contacts.is_empty() {
            self.emit(Event::Contacts(contacts)).await;
        }
    }

    async fn state(&self, state: LinkState) {
        self.emit(Event::State(state)).await;
    }

    /// A state the library will not leave by itself.
    async fn end(&self, state: LinkState) {
        self.online.send_replace(false);
        self.state(state).await;
        self.ended.notify_one();
    }

    async fn handle(self: &Arc<Self>, event: &WaEvent, client: &Arc<Client>) {
        match event {
            WaEvent::PairingQrCode(qr) => {
                if !self.code_only.load(Ordering::Relaxed) {
                    self.state(LinkState::Pairing(PairingPrompt::Qr(qr.code.clone()))).await;
                }
            }
            WaEvent::PairingCode(code) => {
                self.state(LinkState::Pairing(PairingPrompt::Code(code.code.clone()))).await;
            }
            WaEvent::PairingCodeError(_) => {
                // Fall back to the QR code, which keeps being generated.
                warn!("the pairing code could not be had, showing the QR code instead");
                self.code_only.store(false, Ordering::Relaxed);
            }
            WaEvent::PairSuccess(_) => self.state(LinkState::Connecting).await,
            WaEvent::PairError(_) => {
                warn!("pairing failed");
                self.end(LinkState::NotLinked).await;
            }
            // Nobody scanned in time. Stop asking until the user says so, rather
            // than reconnecting for a new QR code nobody is looking at.
            WaEvent::PairingQrCodesExhausted(_) => self.end(LinkState::NotLinked).await,

            WaEvent::Connected(_) => self.connected(client).await,
            WaEvent::Disconnected(_) => {
                self.online.send_replace(false);
                if !self.closing.load(Ordering::Relaxed) {
                    let attempt = self.attempts.fetch_add(1, Ordering::Relaxed) + 1;
                    self.state(LinkState::Reconnecting { attempt }).await;
                }
            }
            WaEvent::LoggedOut(_) => {
                self.logged_out.store(true, Ordering::Relaxed);
                self.end(LinkState::LoggedOut).await;
            }
            WaEvent::StreamReplaced(_) => {
                self.end(LinkState::Blocked(BlockReason::Other("another session replaced this one".into()))).await;
            }
            WaEvent::TemporaryBan(_) => self.end(LinkState::Blocked(BlockReason::TemporaryBan)).await,
            WaEvent::ClientOutdated(_) => self.end(LinkState::Blocked(BlockReason::ClientOutdated)).await,
            WaEvent::ConnectFailure(failure) => {
                // Two codes are the server being busy; the library retries those.
                // Every other refusal ends the session, and so it does here.
                if let Some(state) = convert::refusal(failure.reason) {
                    if state == LinkState::LoggedOut {
                        self.logged_out.store(true, Ordering::Relaxed);
                    }
                    self.end(state).await;
                }
            }

            WaEvent::Messages(batch) => self.recovered(batch).await,
            // Something to be seen a single time that only the phone was given: the
            // conversation says it came, and where it can be opened.
            WaEvent::UndecryptableMessage(lost) => {
                if let Some(message) = convert::unavailable_once(lost) {
                    let origin = if lost.info.is_offline { Origin::Offline } else { Origin::Live };
                    self.emit(Event::Messages { origin, messages: vec![message], committed: None }).await;
                }
            }
            WaEvent::Receipt(receipt) => {
                if let Some((chat, ids, status)) = convert::receipt(receipt) {
                    let (by, at) = convert::receipt_by(receipt);
                    self.emit(Event::Receipt { chat, ids, status, by, at }).await;
                } else if let Some(meta) = convert::read_elsewhere(receipt) {
                    self.emit(Event::Chats(vec![meta])).await;
                }
            }
            WaEvent::HistorySync(history) => self.history(history, client),

            WaEvent::SelfPushNameUpdated(update) => {
                let push_name = update.new_name.trim();
                if !push_name.is_empty() {
                    let profile = Profile { push_name: Some(push_name.to_owned()), ..Profile::default() };
                    self.emit(Event::Profile(profile)).await;
                }
                // The library refuses to announce presence before it knows the
                // name; the app may have asked in the meantime.
                let wanted = lock(&self.pending_presence).take();
                if let Some(online) = wanted {
                    self.presence(client, online).await;
                }
            }
            WaEvent::LabelEditUpdate(_) | WaEvent::LabelAssociationUpdate(_) | WaEvent::OfflineSyncCompleted(_) => {
                self.read_lists_soon(client);
            }
            WaEvent::FavoriteStickerUpdate(update) => {
                if let Some(told) = favorites::told(update) {
                    let _ = self.favorites.send(told);
                }
            }
            WaEvent::PinUpdate(update) => {
                self.emit(Event::Chats(vec![convert::pin_meta(update)])).await;
            }
            WaEvent::ArchiveUpdate(update) => {
                self.emit(Event::Chats(vec![convert::archive_meta(update)])).await;
            }
            WaEvent::MuteUpdate(update) => {
                self.emit(Event::Chats(vec![convert::mute_meta(update)])).await;
            }
            WaEvent::MarkChatAsReadUpdate(update) => {
                self.emit(Event::Chats(vec![convert::read_meta(update)])).await;
            }
            // Another device of the account took a message out of its copy: so does this one.
            WaEvent::DeleteMessageForMeUpdate(update) => {
                let change = MessageChange {
                    chat: convert::jid(&update.chat_jid),
                    id: MessageId::new(update.message_id.as_str()),
                    by: Jid::new(""),
                    by_me: true,
                    change: Change::Removed,
                };
                self.emit(Event::Changes { changes: vec![change], committed: None }).await;
            }
            WaEvent::ContactUpdate(update) => self.gather(convert::contact_update(update)),
            WaEvent::PictureUpdate(update) => {
                self.emit(Event::AvatarChanged(convert::jid(&update.jid))).await;
            }
            // Of all that changes in a group, only what it is called is kept.
            WaEvent::GroupUpdate(update) => {
                if let GroupNotificationAction::Subject { subject, .. } = update.action.as_ref()
                    && !subject.trim().is_empty()
                {
                    let name = (convert::jid(&update.group_jid), subject.trim().to_owned());
                    self.emit(Event::GroupNames(vec![name])).await;
                }
            }
            WaEvent::IncomingCall(call) => self.on_call(call).await,
            WaEvent::MissedCall(call) => {
                lock(&self.ringing).remove(&call.call_id);
                self.call(&call.call_id, &call.from, false, false, CallState::Missed).await;
            }
            WaEvent::CallEndedElsewhere(call) => {
                lock(&self.ringing).remove(&call.call_id);
                self.call(&call.call_id, &call.from, false, false, CallState::Over).await;
            }
            WaEvent::CallLogSync(sync) => {
                let me = client.pn().map(|jid| convert::jid(&jid));
                let record =
                    convert::call_record(&sync.record, Some(&sync.call_creator_jid), Some(sync.from_me), me.as_ref());
                if let Some(record) = record {
                    self.emit(Event::CallLog(vec![record])).await;
                }
            }
            WaEvent::CallLogHistory(history) => {
                let me = client.pn().map(|jid| convert::jid(&jid));
                let record = convert::call_record(
                    &history.record,
                    history.call_creator_jid.as_ref(),
                    history.from_me,
                    me.as_ref(),
                );
                if let Some(record) = record {
                    self.emit(Event::CallLog(vec![record])).await;
                }
            }
            _ => {}
        }
    }

    async fn connected(&self, client: &Arc<Client>) {
        self.attempts.store(0, Ordering::Relaxed);
        let push_name = client.push_name();
        let profile = Profile {
            phone: client.pn().map(|jid| jid.user().to_owned()),
            push_name: Some(push_name.trim().to_owned()).filter(|name| !name.is_empty()),
            business: None,
            address: None,
        };
        self.emit(Event::Profile(profile)).await;
        self.online.send_replace(true);
        self.state(LinkState::Online).await;
        self.read_lists_soon(client);
    }

    /// Reads the account's lists a moment from now and hands them over, once for all the
    /// changes that come before then.
    fn read_lists_soon(&self, client: &Arc<Client>) {
        if self.reading_lists.swap(true, Ordering::Relaxed) {
            return;
        }
        let (client, events, reading) = (client.clone(), self.events.clone(), self.reading_lists.clone());
        tokio::spawn(async move {
            sleep(LISTS_SETTLE).await;
            reading.store(false, Ordering::Relaxed);
            if let Some(folders) = read_lists(&client).await {
                let _ = events.send(Event::Folders(folders)).await;
            }
        });
    }

    /// Messages that come around the durability hook (the library recovers a
    /// message it could not decrypt, later, by asking the phone for it). They are
    /// not acknowledged through us, so there is nothing to confirm.
    async fn recovered(&self, batch: &MessageBatch) {
        let messages: Vec<Message> = batch
            .messages
            .iter()
            .filter(|inbound| inbound.info.unavailable_request_id.is_some())
            .filter_map(convert::live_message)
            .collect();
        if !messages.is_empty() {
            self.emit(Event::Messages { origin: Origin::Offline, messages, committed: None }).await;
        }
    }

    async fn presence(&self, client: &Client, online: bool) {
        let presence = client.presence();
        let result = if online { presence.set_available().await } else { presence.set_unavailable().await };
        match result {
            Ok(()) => *lock(&self.pending_presence) = None,
            Err(PresenceError::PushNameEmpty) => *lock(&self.pending_presence) = Some(online),
            Err(error) => debug!(%error, "presence not sent"),
        }
    }

    /// Decodes a history chunk on a blocking thread, one conversation at a time,
    /// so memory stays near the size of the biggest conversation and the events
    /// behind this one are not held up (a full queue would drop them).
    fn history(self: &Arc<Self>, history: &LazyHistorySync, client: &Arc<Client>) {
        let history = history.clone();
        let me = client.pn().map(|jid| convert::jid(&jid));
        let bridge = self.clone();
        tokio::task::spawn_blocking(move || bridge.drain_history(&history, me.as_ref()));
    }

    fn drain_history(&self, history: &LazyHistorySync, me: Option<&Jid>) {
        let mut stream = history.stream();
        let mut chunk = HistoryBatch::default();
        let mut whole = false;
        loop {
            match stream.next_conversation() {
                Ok(Some(conversation)) => {
                    chunk.contacts.extend(convert::conversation_contact(&conversation));
                    chunk.chats.push(convert::conversation_meta(&conversation));
                    chunk.messages.extend(convert::history_messages(&conversation, me));
                    if chunk.is_full() && !self.flush_history(&mut chunk) {
                        return;
                    }
                }
                Ok(None) => {
                    whole = true;
                    break;
                }
                Err(error) => {
                    warn!(%error, "a history chunk ended early");
                    break;
                }
            }
        }
        if whole {
            // Besides conversations, a chunk says who people are.
            match stream.remainder() {
                Ok(rest) => chunk.contacts.extend(convert::history_contacts(&rest)),
                Err(error) => warn!(%error, "the names in a history chunk could not be read"),
            }
        }
        if !self.flush_history(&mut chunk) {
            return;
        }
        if let Some(progress) = history.progress() {
            let _ = self.events.blocking_send(Event::HistoryProgress(progress.min(100) as u8));
        }
    }

    /// Hands a batch over. `false` means the app is gone and the rest is moot.
    fn flush_history(&self, chunk: &mut HistoryBatch) -> bool {
        let chats = std::mem::take(&mut chunk.chats);
        let messages = std::mem::take(&mut chunk.messages);
        let contacts = std::mem::take(&mut chunk.contacts);
        if !contacts.is_empty() && self.events.blocking_send(Event::Contacts(contacts)).is_err() {
            return false;
        }
        if !chats.is_empty() && self.events.blocking_send(Event::Chats(chats)).is_err() {
            return false;
        }
        if !messages.is_empty() {
            let event = Event::Messages { origin: Origin::History, messages, committed: None };
            return self.events.blocking_send(event).is_ok();
        }
        true
    }
}

#[derive(Default)]
struct HistoryBatch {
    chats: Vec<ChatMeta>,
    messages: Vec<Message>,
    contacts: Vec<ContactInfo>,
}

impl HistoryBatch {
    fn is_full(&self) -> bool {
        self.messages.len() >= HISTORY_BATCH_MESSAGES || self.chats.len() >= HISTORY_BATCH_CHATS
    }
}

// -- the durability hook -------------------------------------------------------------

/// Every incoming message goes through here before WhatsApp is told it arrived.
struct Durable(Arc<Bridge>);

#[whatsapp_rust::async_trait]
impl InboundDurabilityHook for Durable {
    async fn on_messages(
        &self,
        _client: Arc<Client>,
        batch: &[InboundMessage],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let messages: Vec<Message> = batch.iter().filter_map(convert::live_message).collect();
        // After the messages, so that a message and its correction arriving together end right.
        let changes: Vec<MessageChange> = batch.iter().filter_map(convert::live_change).collect();
        let contacts: Vec<ContactInfo> =
            batch.iter().filter_map(convert::live_contact).filter(|contact| self.0.is_news(contact)).collect();
        if !contacts.is_empty() {
            self.0.emit(Event::Contacts(contacts)).await;
        }
        if !messages.is_empty() {
            let origin =
                if batch.iter().all(|inbound| inbound.info.is_offline) { Origin::Offline } else { Origin::Live };
            let (committed, stored) = Committed::channel();
            self.stored(Event::Messages { origin, messages, committed: Some(committed) }, stored).await?;
        }
        if !changes.is_empty() {
            let (committed, stored) = Committed::channel();
            self.stored(Event::Changes { changes, committed: Some(committed) }, stored).await?;
        }
        // Protocol traffic only: nothing to keep, safe to acknowledge.
        Ok(())
    }
}

impl Durable {
    /// Hands something to the app and waits until it says it is stored.
    async fn stored(
        &self,
        event: Event,
        stored: oneshot::Receiver<()>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if !self.0.emit(event).await {
            return Err("the app is gone".into());
        }
        match timeout(COMMIT_DEADLINE, stored).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err("the app did not store the messages".into()),
            Err(_) => Err("the app took too long to store the messages".into()),
        }
    }
}

// -- the session --------------------------------------------------------------------

/// What the session task does when it leaves its loop.
enum Exit {
    /// The app asked to disconnect.
    Shutdown,
    /// The app asked to unlink this device from the phone.
    Logout,
    /// The library gave up for good and the app was told why.
    Ended,
    /// The library stopped on its own without saying why.
    Stopped,
}

/// What waits in the sending queue. One queue for both kinds, so that what the
/// user sent first arrives first.
enum Outgoing {
    Text {
        chat: Jid,
        id: MessageId,
        text: String,
        reply: Option<Reply>,
        /// The page of the address in the text, that goes with it.
        link: Option<LinkPreview>,
    },
    /// Somebody's contact card.
    Contact {
        chat: Jid,
        id: MessageId,
        name: String,
        phone: String,
    },
    /// A message kept here, sent on to another chat.
    Forward {
        chat: Jid,
        id: MessageId,
        text: Option<String>,
        raw: Option<Vec<u8>>,
    },
    Media {
        chat: Jid,
        id: MessageId,
        media: OutgoingMedia,
    },
    /// A status, for the people in `to`.
    Status {
        id: MessageId,
        media: OutgoingMedia,
        to: Vec<Jid>,
    },
    /// A status that is words, on a card of a colour, with the page its address shows.
    StatusText {
        id: MessageId,
        text: String,
        background: u32,
        link: Option<LinkPreview>,
        to: Vec<Jid>,
    },
}

impl Outgoing {
    fn into_target(self) -> (Jid, MessageId) {
        match self {
            Self::Text { chat, id, .. }
            | Self::Contact { chat, id, .. }
            | Self::Media { chat, id, .. }
            | Self::Forward { chat, id, .. } => (chat, id),
            Self::Status { id, .. } | Self::StatusText { id, .. } => (Jid::new(Jid::STATUS), id),
        }
    }
}

enum Control {
    Presence(bool),
    Read {
        chat: Jid,
        messages: Vec<ReadTarget>,
    },
    /// What was to be seen a single time was opened.
    Opened {
        chat: Jid,
        message: ReadTarget,
    },
    /// `author` is who wrote the message, for a reaction to what somebody else wrote.
    Change {
        chat: Jid,
        id: MessageId,
        change: Change,
        author: Option<Jid>,
    },
}

async fn session(context: AccountContext, mut commands: mpsc::Receiver<Command>, events: mpsc::Sender<Event>) {
    let path = context.dirs.device_db();
    let device = match device::open(&path, &context.device_key).await {
        Ok(device) => device,
        Err(error) => {
            warn!(%error, "the device store could not be opened");
            let reason = BlockReason::Other("the device store could not be opened".into());
            let _ = events.send(Event::State(LinkState::Blocked(reason))).await;
            return;
        }
    };

    // A code typed on the phone only makes sense for a device that is not linked.
    let phone: Option<String> = context
        .pair_phone
        .as_deref()
        .map(|phone| phone.chars().filter(char::is_ascii_digit).collect::<String>())
        .filter(|digits| !digits.is_empty() && !device.summary.linked);
    // A device linked from now on is told the phone's favourite stickers as it is linked;
    // one that was linked before asks for them, once.
    let favorites_asked = context.dirs.marker("favorites-asked");
    if !device.summary.linked {
        favorites::mark(&favorites_asked);
    }
    let (favorites, favorites_rx) = mpsc::unbounded_channel();
    let bridge = Arc::new(Bridge::new(events.clone(), phone.is_some(), favorites));

    let mut builder = Bot::builder()
        .with_backend(device.store())
        // The app decides who looks online: only the account on screen does, so
        // the phones of the others keep notifying.
        .with_presence_policy(PresencePolicy::Manual)
        .with_device_props(DevicePropsOverride::new().with_os("Mac OS").with_platform_type(PlatformType::CHROME))
        // Handlers only translate and forward, so the queue stays short. A full
        // one drops events, so it is sized for bursts rather than for the average.
        .with_event_delivery(EventDelivery::Ordered { capacity: 4096 })
        .with_inbound_durability_hook(Durable(bridge.clone()));
    if let Some(phone_number) = phone {
        builder = builder.with_pair_code(PairCodeOptions { phone_number, ..PairCodeOptions::default() });
    }
    let handler = bridge.clone();
    let bot = builder
        .on_event_for(KINDS, move |event, client| {
            let bridge = handler.clone();
            async move { bridge.handle(&event, &client).await }
        })
        .build()
        .await;
    let bot = match bot {
        Ok(bot) => bot,
        Err(error) => {
            warn!(%error, "the protocol client could not be built");
            let reason = BlockReason::Other("the protocol client could not be built".into());
            let _ = events.send(Event::State(LinkState::Blocked(reason))).await;
            return;
        }
    };

    let mut handle = bot.spawn();
    let client = handle.client();
    let (texts, text_rx) = mpsc::channel::<Outgoing>(256);
    let (controls, control_rx) = mpsc::channel::<Control>(64);
    let sender = tokio::spawn(send_loop(client.clone(), bridge.clone(), text_rx));
    let controller = tokio::spawn(control_loop(client.clone(), bridge.clone(), control_rx));
    let bringing = tokio::spawn(favorites::bring(client.clone(), events.clone(), favorites_rx));
    let asking = tokio::spawn(favorites::ask_once(client.clone(), bridge.online.subscribe(), favorites_asked));

    let exit = loop {
        tokio::select! {
            command = commands.recv() => match command {
                None | Some(Command::Shutdown) => break Exit::Shutdown,
                Some(Command::Logout) => break Exit::Logout,
                // WhatsApp makes no page of an address: without one, the text goes bare anyway.
                Some(Command::SendText { chat, id, text, reply, link, bare_link: _ }) => {
                    queue(&texts, &bridge, Outgoing::Text { chat, id, text, reply, link }).await;
                }
                Some(Command::SendContact { chat, id, name, phone }) => {
                    queue(&texts, &bridge, Outgoing::Contact { chat, id, name, phone }).await;
                }
                Some(Command::SendMedia { chat, id, media }) => {
                    queue(&texts, &bridge, Outgoing::Media { chat, id, media }).await;
                }
                Some(Command::Forward { chat, id, text, raw }) => {
                    queue(&texts, &bridge, Outgoing::Forward { chat, id, text, raw }).await;
                }
                Some(Command::PostStatus { id, media, to }) => {
                    queue(&texts, &bridge, Outgoing::Status { id, media, to }).await;
                }
                Some(Command::PostStatusText { id, text, background, link, to }) => {
                    queue(&texts, &bridge, Outgoing::StatusText { id, text, background, link, to }).await;
                }
                Some(Command::RevokeStatus { id, to }) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move {
                        let chat = Jid::new(Jid::STATUS);
                        let event = if revoke_status(&client, &id, &to).await {
                            let change = MessageChange { chat, id, by: Jid::new(""), by_me: true, change: Change::Revoked };
                            Event::Changes { changes: vec![change], committed: None }
                        } else {
                            Event::ChangeRefused { chat, id }
                        };
                        bridge.emit(event).await;
                    });
                }
                Some(Command::StatusAudience { reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(status_audience(&client).await);
                    });
                }
                Some(Command::Fetch { raw, part, into, of, reply }) => {
                    // On its own, so that a download never waits behind an upload.
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(fetch::fetch(&client, &raw, part, &into, &of).await);
                    });
                }
                Some(Command::ResolveNumbers { jids }) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move { bridge.resolve(&client, jids).await });
                }
                Some(Command::NameBusinesses { jids }) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move { bridge.name_businesses(&client, jids).await });
                }
                Some(Command::SyncAddressBook) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move { sync_address_book(&client, &bridge).await });
                }
                Some(Command::FetchAvatar { jid, reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(avatar(&client, &jid).await);
                    });
                }
                Some(Command::CancelSend { id }) => bridge.cancel(id),
                Some(Command::Edit { chat, id, text }) => {
                    refuse_if_full(&controls, &bridge, chat, id, Change::Edited(text), None).await;
                }
                Some(Command::Revoke { chat, id }) => {
                    refuse_if_full(&controls, &bridge, chat, id, Change::Revoked, None).await;
                }
                Some(Command::Remove { chat, id, author, sent }) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move {
                        let event = if remove_for_me(&client, &chat, &id, author.as_ref(), sent).await {
                            let change = MessageChange { chat, id, by: Jid::new(""), by_me: true, change: Change::Removed };
                            Event::Changes { changes: vec![change], committed: None }
                        } else {
                            Event::ChangeRefused { chat, id }
                        };
                        bridge.emit(event).await;
                    });
                }
                Some(Command::React { chat, id, author, emoji }) => {
                    refuse_if_full(&controls, &bridge, chat, id, Change::Reacted(emoji), author).await;
                }
                Some(Command::FindNumber { phone, reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(find_number(&client, &phone).await);
                    });
                }
                Some(Command::DeleteChat { chat, last, reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(delete_chat(&client, &chat, last.as_ref()).await);
                    });
                }
                Some(Command::EndGroup { chat, last, reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(end_group(&client, &chat, last.as_ref()).await);
                    });
                }
                Some(Command::Settings { reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(account_settings(&client).await);
                    });
                }
                Some(Command::Catalog { reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(own_catalog(&client).await);
                    });
                }
                Some(Command::ChangeSetting { change, reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(change_setting(&client, change).await);
                    });
                }
                // WhatsApp sends the phone's history of calls by itself (see `CallLogSync`):
                // there is nothing to ask for.
                Some(Command::CallLog) => {}
                Some(Command::GroupNames) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move { group_names(&client, &bridge).await });
                }
                Some(Command::GroupMembers { chat, reply }) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(group_info(&client, &chat).await);
                    });
                }
                Some(Command::ChangeGroup { chat, change, reply }) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move {
                        let renamed = match &change {
                            crate::GroupChange::Name(name) => Some(name.trim().to_owned()),
                            _ => None,
                        };
                        let done = change_group(&client, &chat, change).await;
                        // The server tells the other devices of the new name, not the one that gave it.
                        if let (Ok(()), Some(name)) = (&done, renamed) {
                            bridge.emit(Event::GroupNames(vec![(chat, name)])).await;
                        }
                        let _ = reply.send(done);
                    });
                }
                Some(Command::RejectCall { id }) => {
                    let offered = lock(&bridge.ringing).remove(&id);
                    if let Some(offered) = offered {
                        let (client, bridge) = (client.clone(), bridge.clone());
                        tokio::spawn(async move {
                            if let Err(error) = client.voip().reject(&offered).await {
                                debug!(%error, "a call could not be refused");
                            }
                            bridge.call(&id, &offered.from, false, false, CallState::Over).await;
                        });
                    }
                }
                Some(Command::AnswerCall { id, audio, video }) => {
                    let offered = lock(&bridge.ringing).remove(&id);
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move { bridge.answer(&client, id, offered, audio, video).await });
                }
                Some(Command::PlaceCall { to, audio, video }) => {
                    let (client, bridge) = (client.clone(), bridge.clone());
                    tokio::spawn(async move { bridge.place(&client, to, audio, video).await });
                }
                Some(Command::CallCamera { id, on }) => {
                    let handle = lock(&bridge.live).get(&id).cloned();
                    let sight = lock(&bridge.sights).get(&id).cloned();
                    if let (Some(handle), Some(sight)) = (handle, sight) {
                        tokio::spawn(async move {
                            let done = if on {
                                handle.resume_video(sight.camera.clone(), sight.sink.clone()).await
                            } else {
                                handle.stop_video().await
                            };
                            if let Err(error) = done {
                                debug!(%error, "the camera of a call could not be switched");
                            }
                        });
                    }
                }
                Some(Command::HangUp { id }) => {
                    let bridge = bridge.clone();
                    tokio::spawn(async move { bridge.hang_up(&id).await });
                }
                Some(Command::MuteCall { id, muted }) => {
                    let handle = lock(&bridge.live).get(&id).cloned();
                    if let Some(handle) = handle {
                        tokio::spawn(async move {
                            if let Err(error) = handle.set_muted(muted).await {
                                debug!(%error, "the microphone of a call could not be switched");
                            }
                        });
                    }
                }
                Some(Command::SaveFolder { id, name, chat, reply }) => {
                    let (client, events) = (client.clone(), events.clone());
                    tokio::spawn(async move {
                        let taken = save_list(&client, id, &name, chat.as_ref()).await;
                        answer_lists(&client, &events, reply, taken).await;
                    });
                }
                Some(Command::DeleteFolder { id, reply }) => {
                    let (client, events) = (client.clone(), events.clone());
                    tokio::spawn(async move {
                        let labels = client.labels();
                        let taken = patiently("a list could not be deleted", labels.delete_label(&id)).await;
                        answer_lists(&client, &events, reply, taken).await;
                    });
                }
                Some(Command::FolderChat { id, chat, inside, reply }) => {
                    let (client, events) = (client.clone(), events.clone());
                    tokio::spawn(async move {
                        let taken = match convert::wa_jid(&chat) {
                            Some(jid) if inside => {
                                patiently("a chat could not be put in a list", client.labels().add_chat_label(&id, &jid))
                                    .await
                            }
                            Some(jid) => {
                                let labels = client.labels();
                                patiently("a chat could not be taken out of a list", labels.remove_chat_label(&id, &jid))
                                    .await
                            }
                            None => false,
                        };
                        answer_lists(&client, &events, reply, taken).await;
                    });
                }
                Some(Command::SetChat { meta, reply }) => {
                    let (client, events) = (client.clone(), events.clone());
                    tokio::spawn(async move {
                        let taken = set_chat(&client, &meta).await;
                        if taken {
                            let _ = events.send(Event::Chats(vec![meta])).await;
                        }
                        let _ = reply.send(taken);
                    });
                }
                Some(Command::MarkRead { chat, messages }) => {
                    let _ = controls.try_send(Control::Read { chat, messages });
                }
                Some(Command::OpenedOnce { chat, message }) => {
                    let _ = controls.try_send(Control::Opened { chat, message });
                }
                Some(Command::SetPresence { online }) => {
                    let _ = controls.try_send(Control::Presence(online));
                }
                // What WhatsApp has none of.
                Some(
                    command @ (Command::Login(_)
                    | Command::History { .. }
                    | Command::Typing { .. }
                    | Command::FindHandle { .. }
                    | Command::Join { .. }
                    | Command::PressButton { .. }
                    | Command::BotCommands { .. }
                    | Command::LinkPage { .. }
                    | Command::LinkPicture { .. }
                    | Command::Sponsored { .. }
                    | Command::SponsoredSeen { .. }
                    | Command::SponsoredClicked { .. }),
                ) => command.not_here(),
            },
            outcome = &mut handle => {
                debug!(?outcome, "the protocol client stopped");
                break if bridge.logged_out.load(Ordering::Relaxed) { Exit::Ended } else { Exit::Stopped };
            }
            () = bridge.ended.notified() => break Exit::Ended,
        }
    };

    // Whatever is still queued is not lost: the app keeps unsent texts and
    // sends them when the account is back.
    bridge.closing.store(true, Ordering::Relaxed);
    drop(texts);
    drop(controls);
    for worker in [sender, controller] {
        stop(worker).await;
    }
    bringing.abort();
    asking.abort();
    bridge.hang_up_all().await;

    match exit {
        Exit::Shutdown | Exit::Ended => {
            if timeout(SHUTDOWN_GRACE, handle.shutdown()).await.is_err() {
                warn!("the protocol client did not disconnect in time");
            }
        }
        Exit::Logout => {
            if timeout(SHUTDOWN_GRACE, client.logout()).await.is_err() {
                warn!("could not tell WhatsApp about the logout in time");
            }
            if timeout(SHUTDOWN_GRACE, handle.shutdown()).await.is_err() {
                warn!("the protocol client did not disconnect in time");
            }
        }
        // Nothing to do: the app sees the task end and restarts the account
        // with a back-off.
        Exit::Stopped => {}
    }
    drop(client);

    // The phone revoked this device (or the app asked to): its keys are dead.
    // Start the next link from scratch, so it can be paired again.
    if matches!(exit, Exit::Logout) || bridge.logged_out.load(Ordering::Relaxed) {
        device::forget(&device, &path).await;
    }
    info!("session ended");
}

/// Gives a worker a moment to finish what it is doing, then stops it.
async fn stop(worker: JoinHandle<()>) {
    let abort = worker.abort_handle();
    if timeout(Duration::from_secs(2), worker).await.is_err() {
        abort.abort();
    }
}

// -- sending -------------------------------------------------------------------------

/// Puts a job in the sending queue, or tells the app right away that it was
/// refused (the queue is full).
async fn queue(queue: &mpsc::Sender<Outgoing>, bridge: &Bridge, job: Outgoing) {
    if let Err(refused) = queue.try_send(job) {
        let (chat, id) = refused.into_inner().into_target();
        bridge.emit(Event::Rejected { chat, id }).await;
    }
}

/// What the app is told of a message that did not go out: that it failed, for the person
/// to know and ask again; or only that it is no longer waiting, when it was the person who
/// gave up on it.
fn not_sent(bridge: &Bridge, chat: Jid, id: MessageId) -> Event {
    let given_up = bridge.is_cancelled(&id);
    bridge.forget_cancel(&id);
    if given_up { Event::Rejected { chat, id } } else { Event::Refused { chat, id, reason: SendRefusal::Failed } }
}

/// Sends texts and attachments one after the other, in the order the app gave
/// them.
async fn send_loop(client: Arc<Client>, bridge: Arc<Bridge>, mut jobs: mpsc::Receiver<Outgoing>) {
    while let Some(job) = jobs.recv().await {
        let event = match job {
            // Given up on while it waited its turn.
            Outgoing::Text { chat, id, .. } | Outgoing::Media { chat, id, .. } if bridge.is_cancelled(&id) => {
                bridge.forget_cancel(&id);
                Event::Rejected { chat, id }
            }
            Outgoing::Text { chat, id, text, reply, link } => {
                let message = text_message(&client, &chat, text, reply, link.as_ref()).await;
                if deliver(&client, &bridge, &chat, &id, message).await {
                    Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: None, server_id: None }
                } else {
                    not_sent(&bridge, chat, id)
                }
            }
            Outgoing::Contact { chat, id, name, phone } => {
                let message = outgoing::contact(&name, &phone);
                let sent = whatsapp_rust::waproto::codec::message_to_vec(&message);
                if deliver(&client, &bridge, &chat, &id, message).await {
                    Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: Some(sent), server_id: None }
                } else {
                    not_sent(&bridge, chat, id)
                }
            }
            Outgoing::Forward { chat, id, text, raw } => match forwarded_message(text.as_deref(), raw.as_deref()) {
                Some(message) => {
                    let sent = whatsapp_rust::waproto::codec::message_to_vec(&message);
                    if deliver(&client, &bridge, &chat, &id, message).await {
                        Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: Some(sent), server_id: None }
                    } else {
                        not_sent(&bridge, chat, id)
                    }
                }
                None => {
                    warn!("a message of a kind that cannot be sent on was not forwarded");
                    Event::Rejected { chat, id }
                }
            },
            Outgoing::Status { id, .. } | Outgoing::StatusText { id, .. } if bridge.is_cancelled(&id) => {
                bridge.forget_cancel(&id);
                Event::Rejected { chat: Jid::new(Jid::STATUS), id }
            }
            Outgoing::Status { id, media, to } => {
                let chat = Jid::new(Jid::STATUS);
                let sent = timeout(MEDIA_JOB_MAX, deliver_media(&client, &bridge, &chat, &id, &media, Some(&to))).await;
                match sent {
                    Ok(Some(raw)) => {
                        bridge.forget_cancel(&id);
                        Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: Some(raw), server_id: None }
                    }
                    Ok(None) => not_sent(&bridge, chat, id),
                    Err(_) => {
                        warn!("the status took too long and was given up on");
                        not_sent(&bridge, chat, id)
                    }
                }
            }
            Outgoing::StatusText { id, text, background, link, to } => {
                let chat = Jid::new(Jid::STATUS);
                match deliver_status_text(&client, &bridge, &id, &text, background, link.as_ref(), &to).await {
                    Some(raw) => {
                        Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: Some(raw), server_id: None }
                    }
                    None => not_sent(&bridge, chat, id),
                }
            }
            Outgoing::Media { chat, id, media } => {
                let sent = timeout(MEDIA_JOB_MAX, deliver_media(&client, &bridge, &chat, &id, &media, None)).await;
                match sent {
                    Ok(Some(raw)) => {
                        bridge.forget_cancel(&id);
                        Event::Accepted { chat, id, timestamp: Timestamp::now(), raw: Some(raw), server_id: None }
                    }
                    Ok(None) => not_sent(&bridge, chat, id),
                    Err(_) => {
                        warn!("the attachment took too long and was given up on");
                        not_sent(&bridge, chat, id)
                    }
                }
            }
        };
        if !bridge.emit(event).await {
            return;
        }
    }
}

/// Whether the server took the text. A failure that looks like the connection
/// (not the message) is retried under the same id, which makes a retry safe: if
/// an earlier attempt did get through, it is still one message.
/// A message kept here, as it goes on to another chat: the same words or the same
/// attachment (by its keys: nothing is uploaded again), marked as forwarded and without
/// what tied it to its first conversation (the message it answered, who it pointed at).
/// `None` for a kind that is not sent on.
fn forwarded_message(text: Option<&str>, raw: Option<&[u8]>) -> Option<wa::Message> {
    use whatsapp_rust::prelude::MessageExt;
    use whatsapp_rust::waproto::protobuf::MessageField;
    let kept = raw.and_then(|raw| whatsapp_rust::waproto::codec::message_decode(raw).ok());
    let mut message = kept.map(|kept| kept.get_base_message().clone()).unwrap_or_default();
    // Its secrets and its bookkeeping stay with the first conversation.
    message.message_context_info = Default::default();
    if let Some(words) = message.conversation.take() {
        let mut extended = wa::message::ExtendedTextMessage::default();
        extended.text = Some(words);
        message.extended_text_message = MessageField::some(extended);
    }
    let mark = || {
        let mut context = wa::ContextInfo::default();
        context.is_forwarded = Some(true);
        context.forwarding_score = Some(1);
        MessageField::some(context)
    };
    let mut marked = false;
    macro_rules! mark_in {
        ($($part:ident),*) => {$(
            if let Some(part) = message.$part.as_option_mut() {
                part.context_info = mark();
                marked = true;
            }
        )*};
    }
    mark_in!(extended_text_message, image_message, video_message, audio_message, document_message, sticker_message);
    if !marked {
        // Nothing kept that can go on as it is: its words, if it has any.
        let mut extended = wa::message::ExtendedTextMessage::default();
        extended.text = Some(text.filter(|text| !text.is_empty())?.to_owned());
        extended.context_info = mark();
        message = wa::Message::default();
        message.extended_text_message = MessageField::some(extended);
    }
    Some(message)
}

async fn deliver(client: &Client, bridge: &Bridge, chat: &Jid, message_id: &MessageId, message: wa::Message) -> bool {
    let Some(to) = convert::wa_jid(chat) else {
        warn!("refusing to send to an address that is not a JID");
        return false;
    };
    let Ok(id) = whatsapp_rust::MessageId::new(message_id.as_str()) else {
        warn!("refusing to send under an id WhatsApp would not accept");
        return false;
    };

    let mut fresh = false;
    for attempt in 1..=SEND_ATTEMPTS {
        if !wait_until_online(bridge).await {
            warn!("gave up waiting for the connection to send a text");
            return false;
        }
        let request = SendRequest::new(&to, message.clone()).with_options(send_options(&id, fresh));
        match timeout(SEND_ATTEMPT, client.send(request)).await {
            Ok(Ok(_)) => return true,
            Ok(Err(error)) if attempt < SEND_ATTEMPTS && tries_again(&error, &mut fresh) => {
                debug!(%error, attempt, fresh, "sending failed, trying again");
                sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
            }
            Ok(Err(error)) => {
                warn!(%error, chain = %chain_of(&error), fresh, "the text could not be sent");
                if refused_by_server(&error) {
                    why_refused(client, &to).await;
                }
                return false;
            }
            Err(_) if attempt < SEND_ATTEMPTS => debug!(attempt, "sending took too long, trying again"),
            Err(_) => {
                warn!("sending took too long");
                return false;
            }
        }
    }
    false
}

/// Encrypts and uploads an attachment, then sends the message that points to
/// it. Returns the protobuf that went out (it holds the keys to download the
/// attachment again), or `None` when it could not be sent.
///
/// The upload happens once: if sending the message fails afterwards for a
/// reason that looks like the connection, only the sending is tried again, under
/// the same id.
///
/// With `audience`, it is published as a status for those people instead of being sent
/// to `chat` (which is then the status address, for the events about it).
async fn deliver_media(
    client: &Client,
    bridge: &Arc<Bridge>,
    chat: &Jid,
    message_id: &MessageId,
    media: &OutgoingMedia,
    audience: Option<&[Jid]>,
) -> Option<Vec<u8>> {
    let Some(to) = convert::wa_jid(chat) else {
        warn!("refusing to send to an address that is not a JID");
        return None;
    };
    // Who the status is for, as the library wants them. Nobody is added: an address
    // that cannot be read is left out.
    let audience: Option<Vec<whatsapp_rust::Jid>> = audience.map(status_people);
    if audience.as_ref().is_some_and(Vec::is_empty) {
        warn!("refusing to publish a status that nobody would see");
        return None;
    }
    let privacy = match audience {
        Some(_) => status_privacy(client),
        None => StatusPrivacySetting::Contacts,
    };
    let Ok(id) = whatsapp_rust::MessageId::new(message_id.as_str()) else {
        warn!("refusing to send under an id WhatsApp would not accept");
        return None;
    };
    let Some(media_type) = upload::media_type(media.kind) else {
        warn!(kind = ?media.kind, "this kind of message is not an attachment");
        return None;
    };

    let path = media.path.clone();
    let sealed = match tokio::task::spawn_blocking(move || upload::seal(&path, media_type)).await {
        Ok(Ok(sealed)) => sealed,
        Ok(Err(error)) => {
            warn!(%error, "the attachment could not be read or encrypted");
            return None;
        }
        Err(_) => return None,
    };
    let attempt_limit = upload::attempt_timeout(whatsapp_rust::wacore::upload::UploadSource::len(&sealed.source));
    // The upload says how far it is, and stops when the user gives up on the message.
    let watch = Arc::new(upload::Watch {
        progress: Box::new({
            let (events, chat, id) = (bridge.events.clone(), chat.clone(), message_id.clone());
            move |percent| {
                let _ = events.try_send(Event::Progress { chat: chat.clone(), id: id.clone(), percent });
            }
        }),
        cancelled: Box::new({
            let (bridge, id) = (bridge.clone(), message_id.clone());
            move || bridge.is_cancelled(&id)
        }),
    });

    // A sticker that makes a sound has it in a second file, which goes up as an audio.
    let sound_type = whatsapp_rust::wacore::download::MediaType::Audio;
    let sound_sealed = match media.sound_path() {
        None => None,
        Some(path) => match tokio::task::spawn_blocking(move || upload::seal(&path, sound_type)).await {
            Ok(Ok(sealed)) => Some(sealed),
            Ok(Err(error)) => {
                // Better a silent sticker than none: the picture is what was asked for.
                warn!(%error, "the sound of the sticker could not be read, sending it silent");
                None
            }
            Err(_) => return None,
        },
    };
    let mut sound: Option<outgoing::Uploaded> = None;
    // Who the caption points at, in a group: asked once, not at every attempt.
    let pointed = match media.caption.as_deref() {
        Some(caption) if audience.is_none() => pointed_members(client, chat, caption).await,
        _ => Vec::new(),
    };

    let mut uploaded: Option<outgoing::Uploaded> = None;
    let mut fresh = false;
    for attempt in 1..=SEND_ATTEMPTS {
        if !wait_until_online(bridge).await {
            warn!("gave up waiting for the connection to send an attachment");
            return None;
        }
        if bridge.is_cancelled(message_id) {
            debug!("the user gave up on the attachment");
            return None;
        }

        if uploaded.is_none() {
            let source = upload::Watched::new(sealed.source.clone(), watch.clone());
            let upload = client.upload_stream(source, sealed.info(), media_type);
            match timeout(attempt_limit, upload).await {
                Ok(Ok(response)) => uploaded = Some(outgoing::Uploaded::from(&response)),
                Ok(Err(error)) if attempt < SEND_ATTEMPTS && is_transient_upload(&error) => {
                    debug!(%error, attempt, "the upload failed, trying again");
                    sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
                    continue;
                }
                Ok(Err(error)) => {
                    warn!(%error, "the attachment could not be uploaded");
                    return None;
                }
                Err(_) if attempt < SEND_ATTEMPTS => {
                    debug!(attempt, "the upload took too long, trying again");
                    continue;
                }
                Err(_) => {
                    warn!("the upload took too long");
                    return None;
                }
            }
        }

        if let Some(sealed) = sound_sealed.as_ref().filter(|_| sound.is_none()) {
            let upload = client.upload_stream(sealed.source.clone(), sealed.info(), sound_type);
            match timeout(attempt_limit, upload).await {
                Ok(Ok(response)) => sound = Some(outgoing::Uploaded::from(&response)),
                Ok(Err(error)) if attempt < SEND_ATTEMPTS && is_transient_upload(&error) => {
                    debug!(%error, attempt, "the upload of the sound failed, trying again");
                    sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
                    continue;
                }
                Ok(Err(error)) => {
                    warn!(%error, "the sound of the sticker could not be uploaded");
                    return None;
                }
                Err(_) if attempt < SEND_ATTEMPTS => {
                    debug!(attempt, "the upload of the sound took too long, trying again");
                    continue;
                }
                Err(_) => {
                    warn!("the upload of the sound took too long");
                    return None;
                }
            }
        }

        let mut message = outgoing::message(uploaded.clone()?, sound.clone(), media)?;
        outgoing::point_at(&mut message, &pointed);
        let asks_again = fresh;
        let sending = async {
            match &audience {
                Some(people) => {
                    let options = StatusSendOptions::default().with_privacy(privacy).with_message_id(id.clone());
                    client.status().send_raw(message.clone(), people, options).await.map(drop)
                }
                None => {
                    let options = send_options(&id, asks_again);
                    client.send(SendRequest::new(&to, message.clone()).with_options(options)).await.map(drop)
                }
            }
        };
        match timeout(SEND_ATTEMPT, sending).await {
            Ok(Ok(())) => return Some(whatsapp_rust::waproto::codec::message_to_vec(&message)),
            Ok(Err(error)) if attempt < SEND_ATTEMPTS && tries_again(&error, &mut fresh) => {
                debug!(%error, attempt, fresh, "sending failed, trying again");
                sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
            }
            Ok(Err(error)) => {
                warn!(%error, chain = %chain_of(&error), fresh, "the attachment could not be sent");
                if audience.is_none() && refused_by_server(&error) {
                    why_refused(client, &to).await;
                }
                return None;
            }
            Err(_) if attempt < SEND_ATTEMPTS => debug!(attempt, "sending took too long, trying again"),
            Err(_) => {
                warn!("sending took too long");
                return None;
            }
        }
    }
    None
}

/// The people of a status as the library wants them: nobody is added, and an address
/// that cannot be read is left out.
fn status_people(people: &[Jid]) -> Vec<whatsapp_rust::Jid> {
    people.iter().filter_map(convert::wa_jid).filter(|jid| jid.is_pn() || jid.is_lid()).collect()
}

/// The message of a status that is words: the card's colour, and the page of its address.
fn status_text_message(text: &str, background: u32, link: Option<&LinkPreview>) -> wa::Message {
    use whatsapp_rust::waproto::protobuf::MessageField;
    let mut extended = wa::message::ExtendedTextMessage::default();
    extended.text = Some(text.to_owned());
    extended.background_argb = Some(background);
    extended.text_argb = Some(0xFFFF_FFFF);
    extended.font = Some(wa::message::extended_text_message::FontType::SYSTEM);
    if let Some(link) = link {
        extended.matched_text = Some(link.url.clone());
        extended.title = Some(link.title.clone());
        extended.description = link.description.clone();
        extended.jpeg_thumbnail = link.thumbnail.clone();
    }
    let mut message = wa::Message::default();
    message.extended_text_message = MessageField::some(extended);
    message
}

/// Publishes words as a status. Returns the protobuf that went out, or `None`. As with a
/// text, what looks like the connection is tried again under the same id.
async fn deliver_status_text(
    client: &Client,
    bridge: &Bridge,
    message_id: &MessageId,
    text: &str,
    background: u32,
    link: Option<&LinkPreview>,
    to: &[Jid],
) -> Option<Vec<u8>> {
    let people = status_people(to);
    if people.is_empty() {
        warn!("refusing to publish a status that nobody would see");
        return None;
    }
    let Ok(id) = whatsapp_rust::MessageId::new(message_id.as_str()) else {
        warn!("refusing to publish under an id WhatsApp would not accept");
        return None;
    };
    let message = status_text_message(text, background, link);
    for attempt in 1..=SEND_ATTEMPTS {
        if !wait_until_online(bridge).await {
            warn!("gave up waiting for the connection to publish a status");
            return None;
        }
        let options = StatusSendOptions::default().with_privacy(status_privacy(client)).with_message_id(id.clone());
        match timeout(SEND_ATTEMPT, client.status().send_raw(message.clone(), &people, options)).await {
            Ok(Ok(_)) => return Some(whatsapp_rust::waproto::codec::message_to_vec(&message)),
            Ok(Err(error)) if attempt < SEND_ATTEMPTS && again(&error) == Again::Wait => {
                debug!(%error, attempt, "publishing failed, trying again");
                sleep(Duration::from_secs(u64::from(attempt) * 2)).await;
            }
            Ok(Err(error)) => {
                warn!(%error, "the status could not be published");
                return None;
            }
            Err(_) if attempt < SEND_ATTEMPTS => debug!(attempt, "publishing took too long, trying again"),
            Err(_) => {
                warn!("publishing took too long");
                return None;
            }
        }
    }
    None
}

/// Takes back a status this account published, for the people it was published for.
/// One attempt: the user sees it did not happen and may ask again.
async fn revoke_status(client: &Client, id: &MessageId, to: &[Jid]) -> bool {
    let people = status_people(to);
    let Ok(id) = whatsapp_rust::MessageId::new(id.as_str()) else {
        return false;
    };
    if people.is_empty() {
        return false;
    }
    let options = StatusSendOptions::default().with_privacy(status_privacy(client));
    match timeout(SEND_ATTEMPT, client.status().revoke(id, &people, options)).await {
        Ok(Ok(_)) => true,
        Ok(Err(error)) => {
            warn!(%error, "the status could not be taken back");
            false
        }
        Err(_) => {
            warn!("taking the status back took too long");
            false
        }
    }
}

/// The rule the phone set for who sees the status, as the stanza names it.
fn status_privacy(client: &Client) -> StatusPrivacySetting {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
    match client.status().audience().and_then(|rule| rule.mode?.as_known()) {
        Some(Mode::ALLOW_LIST) => StatusPrivacySetting::AllowList,
        Some(Mode::DENY_LIST) => StatusPrivacySetting::DenyList,
        _ => StatusPrivacySetting::Contacts,
    }
}

/// Who the account lets see its status, as the phone last said. The people of a list
/// are given under every address this device knows them by (number and hidden one), so
/// that nobody on it is missed for being known here under the other.
async fn status_audience(client: &Client) -> StatusAudience {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
    let Some(rule) = client.status().audience() else {
        return StatusAudience::Unknown;
    };
    let mut people = Vec::new();
    for written in &rule.user_jid {
        let Ok(address) = written.parse::<whatsapp_rust::Jid>() else {
            // A name on the list that cannot be read: nobody can be sure who is left out.
            return StatusAudience::Unsupported;
        };
        let address = address.to_non_ad();
        if let Ok(Some(entry)) = client.get_lid_pn_entry(&address).await {
            people.push(Jid::new(whatsapp_rust::Jid::pn(&*entry.phone_number).to_string()));
            people.push(Jid::new(whatsapp_rust::Jid::lid(&*entry.lid).to_string()));
        }
        people.push(Jid::new(address.to_string()));
    }
    people.sort();
    people.dedup();
    match rule.mode.and_then(|mode| mode.as_known()) {
        Some(Mode::CONTACTS) => StatusAudience::Contacts,
        Some(Mode::ALLOW_LIST) => StatusAudience::Only(people),
        Some(Mode::DENY_LIST) => StatusAudience::Except(people),
        _ => StatusAudience::Unsupported,
    }
}

/// What a send that failed asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Again {
    /// The failure is about the connection and not about the message: the same send, once
    /// the connection is there.
    Wait,
    /// The server refused one of the questions that come before a message goes out, or no
    /// device of the other side could be written to. What is kept here about who receives
    /// it may be old (a phone that was changed, a device that was unlinked): the same send,
    /// with the devices and the group asked for again.
    Fresh,
    /// The message itself cannot go.
    No,
}

fn again(error: &SendError) -> Again {
    use whatsapp_rust::error::ErrorChainExt as _;
    again_knowing(error, error.server_rejection().is_some())
}

/// [`again`], told whether a refusal of the server is somewhere behind the error. A send to
/// a group asks its questions (who is in it, their devices, their keys) deep inside the
/// library, and a refusal of one of them comes back wrapped as a failure of its own, with
/// nothing on the outside that says the server was the one to refuse.
fn again_knowing(error: &SendError, refused: bool) -> Again {
    use whatsapp_rust::request::IqError;
    match error {
        SendError::NotLoggedIn | SendError::Client(_) => Again::Wait,
        // A question to the server that the connection did not carry. The library tells of
        // these apart from the ones above, and they are the same thing: the link fell while
        // the message was on its way out.
        SendError::Iq(
            IqError::Timeout
            | IqError::NotConnected
            | IqError::Socket(_)
            | IqError::EncryptSend(_)
            | IqError::ClientState(_)
            | IqError::Disconnected(_)
            | IqError::InternalChannelClosed,
        ) => Again::Wait,
        SendError::Iq(IqError::ServerError { .. })
        | SendError::NoRecipientDevice(_)
        | SendError::PrimaryDeviceRejected(_) => Again::Fresh,
        _ if refused => Again::Fresh,
        _ => Again::No,
    }
}

/// Every error behind a failed send, nearest first, for the log: the outermost one alone
/// does not say which question the server refused.
fn chain_of(error: &SendError) -> String {
    use whatsapp_rust::error::ErrorChainExt as _;
    let kind = match error {
        SendError::Iq(_) => "iq",
        SendError::Client(_) => "client",
        SendError::Internal(_) => "internal",
        SendError::NoRecipientDevice(_) => "no-device",
        SendError::PrimaryDeviceRejected(_) => "primary-rejected",
        _ => "other",
    };
    let mut told: Vec<String> = Vec::new();
    for source in error.sources() {
        let line = source.to_string();
        if told.last() != Some(&line) {
            told.push(line);
        }
    }
    format!("{kind}: {}", told.join(" <- "))
}

/// Whether a send that failed with `error` is worth another attempt. Asking for the
/// devices again is tried once: `fresh` says it is to be done, and that it was.
fn tries_again(error: &SendError, fresh: &mut bool) -> bool {
    match again(error) {
        Again::Wait => true,
        Again::Fresh if !*fresh => {
            *fresh = true;
            true
        }
        Again::Fresh | Again::No => false,
    }
}

/// How a message goes out under `id`; with `fresh`, without trusting what is kept about
/// the devices of who receives it and about the group.
fn send_options(id: &whatsapp_rust::MessageId, fresh: bool) -> SendOptions {
    let options = SendOptions::default().with_message_id(id.clone());
    if !fresh {
        return options;
    }
    let again = whatsapp_rust::cache::Freshness::Refresh;
    options.with_device_freshness(again).with_group_metadata_freshness(again)
}

/// The server answered one of the questions that come before a message goes out with an
/// error of its own, which says a number and not which question it was.
fn refused_by_server(error: &SendError) -> bool {
    use whatsapp_rust::error::ErrorChainExt as _;
    error.server_rejection().is_some()
}

/// A message to a group was refused by the server before it went out. Sending to a group
/// asks three things first (what the group is, which devices its members have, and the
/// keys of the ones never written to), and the refusal does not say which of them it was
/// about: this asks each one again, on its own, and writes down in the log how far it
/// got. Nothing is sent, and no address or name is written.
async fn why_refused(client: &Client, to: &whatsapp_rust::Jid) {
    if !to.is_group() {
        return;
    }
    let group = match timeout(NUMBER_WAIT, client.groups().fetch_metadata(to)).await {
        Ok(Ok(group)) => group,
        Ok(Err(error)) => {
            warn!(detail = ?error, "refused send: the group itself cannot be read");
            return;
        }
        Err(_) => {
            warn!("refused send: reading the group took too long");
            return;
        }
    };
    let members = group.participants.len();
    let hidden = group.participants.iter().filter(|member| member.jid.is_lid()).count();
    let numbered = group.participants.iter().filter(|member| member.phone_number.is_some()).count();
    warn!(mode = ?group.addressing_mode, members, hidden, numbered, "refused send: the group can be read");

    let people: Vec<whatsapp_rust::Jid> = group.participants.iter().map(|member| member.jid.to_non_ad()).collect();
    let devices = match timeout(NUMBER_WAIT, client.signal().get_user_devices(&people)).await {
        Ok(Ok(devices)) => devices,
        Ok(Err(error)) => {
            warn!(detail = ?error, "refused send: the devices of the members cannot be asked for");
            // Under the other address of each one, to tell whether the kind of address is the matter.
            let numbers: Vec<whatsapp_rust::Jid> = group
                .participants
                .iter()
                .filter_map(|member| member.phone_number.as_ref())
                .map(|number| number.to_non_ad())
                .collect();
            if !numbers.is_empty() {
                match timeout(NUMBER_WAIT, client.signal().get_user_devices(&numbers)).await {
                    Ok(Ok(devices)) => warn!(devices = devices.len(), "refused send: by phone number they are told"),
                    Ok(Err(error)) => warn!(detail = ?error, "refused send: nor by phone number"),
                    Err(_) => warn!("refused send: asking by phone number took too long"),
                }
            }
            return;
        }
        Err(_) => {
            warn!("refused send: asking for the devices took too long");
            return;
        }
    };
    let hosted = devices.iter().filter(|device| device.is_hosted()).count();
    warn!(devices = devices.len(), hosted, "refused send: the devices of the members are told");
    match timeout(NUMBER_WAIT, client.signal().assert_sessions(&devices)).await {
        Ok(Ok(())) => warn!("refused send: the keys of the devices are given"),
        Ok(Err(error)) => warn!(detail = ?error, "refused send: the keys of the devices are not given"),
        Err(_) => warn!("refused send: asking for the keys took too long"),
    }
}

/// Upload failures that are about the network or the media hosts and not about
/// the file.
fn is_transient_upload(error: &whatsapp_rust::upload::ClientUploadError) -> bool {
    use whatsapp_rust::upload::ClientUploadError as Failure;
    matches!(
        error,
        Failure::Session(_) | Failure::Http(_) | Failure::Status { .. } | Failure::NoHosts | Failure::AllHostsFailed
    )
}

async fn wait_until_online(bridge: &Bridge) -> bool {
    let mut online = bridge.online.subscribe();
    matches!(timeout(SEND_WAITS_FOR_CONNECTION, online.wait_for(|up| *up)).await, Ok(Ok(_)))
}

// -- who people are ----------------------------------------------------------------------

/// Asks for the collection that holds the phone's address book, whole. Its entries
/// come back as the events a first sync brings, and reach the app from there.
async fn sync_address_book(client: &Client, bridge: &Bridge) {
    if !wait_until_online(bridge).await {
        return;
    }
    let asked = client.resync_app_state([WAPatchName::CriticalUnblockLow], AppStateResyncMode::Snapshot).await;
    match asked {
        Ok(report) => info!(synced = report.all_synced(), "asked for the address book again"),
        Err(error) => warn!(%error, "the address book could not be asked for"),
    }
}

/// The small profile picture of a person or a group, as the bytes of an image file.
async fn avatar(client: &Client, jid: &Jid) -> Result<Option<Vec<u8>>, ()> {
    let address = convert::wa_jid(jid).ok_or(())?;
    let target =
        if jid.is_group() { ProfilePictureTarget::Group(&address) } else { ProfilePictureTarget::Contact(&address) };
    let request = ProfilePictureRequest::new(target, ProfilePictureType::Preview);
    let found = match timeout(AVATAR_WAIT, client.pictures().lookup(request)).await {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => {
            debug!(%error, "a profile picture could not be asked for");
            return Err(());
        }
        Err(_) => return Err(()),
    };
    let ProfilePictureLookup::Found(picture) = found else {
        // None set, or not for this account to see.
        return Ok(None);
    };
    let response = timeout(AVATAR_WAIT, client.http_client().execute(HttpRequest::get(picture.url)))
        .await
        .map_err(drop)?
        .map_err(|error| debug!(%error, "a profile picture could not be downloaded"))?;
    if response.status_code != 200 {
        debug!(status = response.status_code, "a profile picture was not served");
        return Err(());
    }
    Ok(Some(response.body).filter(|body| !body.is_empty() && body.len() <= AVATAR_MAX_BYTES))
}

// -- the catalog of a company ------------------------------------------------------------

/// How long one page of a catalog is waited for, and a picture of it.
const CATALOG_WAIT: Duration = Duration::from_secs(40);
const CATALOG_PICTURE_WAIT: Duration = Duration::from_secs(15);
/// How much of a catalog is read: the products of a page, the pages, and the side of the
/// pictures asked for, in pixels.
const CATALOG_PAGE: u32 = 50;
const CATALOG_PAGES: usize = 6;
const CATALOG_PICTURE_SIDE: u32 = 200;
/// The pictures brought at the same time, and the biggest one kept, in bytes.
const CATALOG_PICTURES_AT_ONCE: usize = 6;
const CATALOG_PICTURE_BYTES: usize = 256 * 1024;

/// What the account itself sells, with a small picture of each thing.
async fn own_catalog(client: &Arc<Client>) -> Result<Vec<crate::CatalogItem>, crate::CatalogRefusal> {
    use crate::CatalogRefusal as Refusal;
    use whatsapp_rust::features::{BusinessError, CatalogOptions};
    let Some(own) = client.pn() else {
        return Err(Refusal::Failed);
    };
    let mut products = Vec::new();
    let mut after: Option<String> = None;
    for page in 0..CATALOG_PAGES {
        let mut options = CatalogOptions::default()
            .with_limit(CATALOG_PAGE)
            .with_image_dimensions(CATALOG_PICTURE_SIDE, CATALOG_PICTURE_SIDE);
        if let Some(after) = after.take() {
            options = options.with_after(after);
        }
        let found = match timeout(CATALOG_WAIT, client.business().get_catalog(&own, &options)).await {
            Ok(Ok(found)) => found,
            Ok(Err(error)) => {
                // Said aloud: this is how a catalog that does not open is understood later.
                warn!(%error, page, "the catalog of the account could not be read");
                if page > 0 {
                    break;
                }
                return Err(match error {
                    BusinessError::CatalogOwnerRecoveryRequired => Refusal::ConfirmOnPhone,
                    BusinessError::OwnCatalogUnsupported
                    | BusinessError::CatalogOwnerAuthentication { .. }
                    | BusinessError::CatalogGraphQl { .. } => Refusal::NotAllowed,
                    _ => Refusal::Failed,
                });
            }
            Err(_) => {
                warn!(page, "reading the catalog of the account took too long");
                if page > 0 {
                    break;
                }
                return Err(Refusal::Failed);
            }
        };
        let read = found.products.len();
        products.extend(found.products);
        after = found.after_cursor.filter(|cursor| !cursor.is_empty() && read > 0);
        if after.is_none() {
            break;
        }
    }
    info!(products = products.len(), "read the catalog of the account");

    let addresses: Vec<Option<String>> = products
        .iter()
        .map(|product| {
            let image = product.images.first()?;
            image.request_image_url.clone().or_else(|| image.original_image_url.clone())
        })
        .collect();
    let mut pictures: Vec<Option<Vec<u8>>> = vec![None; products.len()];
    let wanted: Vec<(usize, String)> =
        addresses.into_iter().enumerate().filter_map(|(index, url)| Some((index, url?))).collect();
    for batch in wanted.chunks(CATALOG_PICTURES_AT_ONCE) {
        let mut tasks = tokio::task::JoinSet::new();
        for (index, url) in batch.iter().cloned() {
            let client = client.clone();
            tasks.spawn(async move { (index, catalog_picture(&client, url).await) });
        }
        while let Some(done) = tasks.join_next().await {
            if let Ok((index, picture)) = done {
                pictures[index] = picture;
            }
        }
    }
    Ok(products.iter().zip(pictures).map(|(product, picture)| convert::catalog_item(product, picture)).collect())
}

/// The picture of something in a catalog, from the address the service gave for it.
async fn catalog_picture(client: &Client, url: String) -> Option<Vec<u8>> {
    if !url.starts_with("https://") {
        return None;
    }
    let response =
        timeout(CATALOG_PICTURE_WAIT, client.http_client().execute(HttpRequest::get(url))).await.ok()?.ok()?;
    (response.status_code == 200 && !response.body.is_empty() && response.body.len() <= CATALOG_PICTURE_BYTES)
        .then_some(response.body)
}

// -- presence and read receipts ---------------------------------------------------------

async fn control_loop(client: Arc<Client>, bridge: Arc<Bridge>, mut controls: mpsc::Receiver<Control>) {
    while let Some(control) = controls.recv().await {
        match control {
            Control::Presence(online) => bridge.presence(&client, online).await,
            Control::Read { chat, messages } => mark_read(&client, &chat, &messages).await,
            Control::Opened { chat, message } => mark_opened(&client, &chat, &message).await,
            Control::Change { chat, id, change, author } => {
                let event = if change_own(&client, &chat, &id, &change, author.as_ref()).await {
                    // Told as any change is: the app applies it as it does the ones from the phone.
                    let by = Jid::new("");
                    let change = MessageChange { chat, id, by, by_me: true, change };
                    Event::Changes { changes: vec![change], committed: None }
                } else {
                    Event::ChangeRefused { chat, id }
                };
                bridge.emit(event).await;
            }
        }
    }
}

/// Queues a change to one of our messages, or says at once that it was not made.
async fn refuse_if_full(
    controls: &mpsc::Sender<Control>,
    bridge: &Bridge,
    chat: Jid,
    id: MessageId,
    change: Change,
    author: Option<Jid>,
) {
    if let Err(refused) = controls.try_send(Control::Change { chat, id, change, author })
        && let Control::Change { chat, id, .. } = refused.into_inner()
    {
        bridge.emit(Event::ChangeRefused { chat, id }).await;
    }
}

/// How long the server is given to say whether a number is on WhatsApp.
const NUMBER_WAIT: Duration = Duration::from_secs(20);

/// Asks the server whether a phone number is on WhatsApp, and under which address.
/// Deletes a chat on every device of the account, with its attachments. One attempt,
/// with the same patience as a number looked up.
async fn delete_chat(client: &Client, chat: &Jid, last: Option<&crate::LastMessage>) -> bool {
    let Some(jid) = convert::wa_jid(chat) else {
        return false;
    };
    // The newest message known here goes along: a device that has a newer one keeps the chat.
    let range = last.and_then(|last| {
        let id = whatsapp_rust::MessageId::new(last.id.as_str()).ok()?;
        let author = last.author.as_ref().and_then(convert::wa_jid);
        let newest = whatsapp_rust::MessageRef::new(&jid, id, author.as_ref(), author.is_none()).ok()?;
        let seconds = last.timestamp.as_millis() / 1000;
        Some(whatsapp_rust::message_range(seconds, None, [(newest, seconds)]))
    });
    match timeout(NUMBER_WAIT, client.chat_actions().delete_chat(&jid, true, range)).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            debug!(%error, "a chat could not be deleted");
            false
        }
        Err(_) => {
            debug!("deleting a chat took too long");
            false
        }
    }
}

/// How many people are taken out of a group in one request.
const REMOVE_AT_ONCE: usize = 50;

/// Closes a group in one go: an admin takes everybody else out first, so that the group is
/// over for them too; then the account leaves, and the chat is deleted on every device.
/// Each step waits for the one before it to be taken: nothing is left half done on this
/// side, and what the server refused is said in what comes back.
async fn end_group(client: &Client, chat: &Jid, last: Option<&crate::LastMessage>) -> crate::GroupEnd {
    let mut end = crate::GroupEnd::default();
    let Some(group) = convert::wa_jid(chat).filter(|_| chat.is_group()) else {
        return end;
    };
    let metadata = match timeout(NUMBER_WAIT, client.groups().fetch_metadata(&group)).await {
        Ok(Ok(metadata)) => metadata,
        Ok(Err(error)) => {
            debug!(%error, "a group to close could not be read");
            return end;
        }
        Err(_) => {
            debug!("reading a group to close took too long");
            return end;
        }
    };
    // The account is in the group under its number or under its hidden address.
    let own: Vec<String> = own_addresses(client).iter().map(|jid| jid.user.to_string()).collect();
    let is_own = |member: &whatsapp_rust::GroupParticipant| {
        [Some(&member.jid), member.phone_number.as_ref(), member.lid.as_ref()]
            .into_iter()
            .flatten()
            .any(|jid| own.iter().any(|user| *user == jid.user.as_str()))
    };
    let admin = metadata.participants.iter().any(|member| is_own(member) && member.participant_type.is_admin());
    let others: Vec<whatsapp_rust::Jid> =
        metadata.participants.iter().filter(|member| !is_own(member)).map(|member| member.jid.clone()).collect();
    let mut everybody_out = admin;
    if admin {
        for batch in others.chunks(REMOVE_AT_ONCE) {
            match timeout(NUMBER_WAIT, client.groups().remove_participants(group.clone(), batch)).await {
                Ok(Ok(answers)) => everybody_out &= answers.iter().all(|answer| answer.is_ok()),
                Ok(Err(error)) => {
                    debug!(%error, "the members of a group could not be taken out");
                    return end;
                }
                Err(_) => {
                    debug!("taking the members of a group out took too long");
                    return end;
                }
            }
        }
    }
    match timeout(NUMBER_WAIT, client.groups().leave(group.clone())).await {
        Ok(Ok(())) => end.left = true,
        Ok(Err(error)) => {
            debug!(%error, "a group could not be left");
            return end;
        }
        Err(_) => {
            debug!("leaving a group took too long");
            return end;
        }
    }
    end.closed = everybody_out;
    end.deleted_everywhere = delete_chat(client, chat, last).await;
    end
}

/// What the server calls a kind of privacy.
fn privacy_category(kind: crate::PrivacyKind) -> privacy_settings::PrivacyCategory {
    use crate::PrivacyKind as Kind;
    use privacy_settings::PrivacyCategory as Category;
    match kind {
        Kind::LastSeen => Category::Last,
        Kind::Online => Category::Online,
        Kind::Photo => Category::Profile,
        Kind::About => Category::Status,
        Kind::Groups => Category::GroupAdd,
        Kind::ReadReceipts => Category::ReadReceipts,
        Kind::Calls => Category::CallAdd,
    }
}

fn privacy_value(rule: crate::PrivacyRule) -> privacy_settings::PrivacyValue {
    use crate::PrivacyRule as Rule;
    use privacy_settings::PrivacyValue as Value;
    match rule {
        Rule::Everyone => Value::All,
        Rule::Contacts => Value::Contacts,
        Rule::ContactsExcept => Value::ContactBlacklist,
        Rule::Nobody => Value::None,
        Rule::SameAsLastSeen => Value::MatchLastSeen,
        Rule::Known => Value::Known,
    }
}

/// The rule a value of the server stands for; `None` for one this program does not know.
fn privacy_rule(value: &privacy_settings::PrivacyValue) -> Option<crate::PrivacyRule> {
    use crate::PrivacyRule as Rule;
    use privacy_settings::PrivacyValue as Value;
    Some(match value {
        Value::All => Rule::Everyone,
        Value::Contacts => Rule::Contacts,
        Value::ContactBlacklist => Rule::ContactsExcept,
        Value::None => Rule::Nobody,
        Value::MatchLastSeen => Rule::SameAsLastSeen,
        Value::Known => Rule::Known,
        _ => return None,
    })
}

/// What the account is set to on WhatsApp, as the server tells it now. The privacy is what
/// is asked for; the people blocked and the line about itself are left out when the server
/// does not tell them.
async fn account_settings(client: &Client) -> Result<crate::AccountSettings, ()> {
    let told = timeout(NUMBER_WAIT, client.execute(privacy_settings::PrivacySettingsSpec::new()))
        .await
        .map_err(|_| debug!("asking for the privacy settings took too long"))?
        .map_err(|error| debug!(%error, "the privacy settings could not be asked"))?;
    let privacy = crate::PrivacyKind::ALL
        .into_iter()
        .filter_map(|kind| Some((kind, privacy_rule(told.get_value(&privacy_category(kind))?)?)))
        .collect();

    let mut blocked = Vec::new();
    match timeout(NUMBER_WAIT, client.blocking().get_blocklist()).await {
        Ok(Ok(entries)) => {
            for entry in entries {
                let bare = entry.jid.to_non_ad();
                let phone = if bare.is_pn() {
                    Some(bare.user.to_string())
                } else {
                    client.get_lid_pn_entry(&bare).await.ok().flatten().map(|known| known.phone_number.to_string())
                };
                blocked.push(crate::Blocked { jid: convert::jid(&bare), phone });
            }
        }
        Ok(Err(error)) => debug!(%error, "the people blocked could not be asked"),
        Err(_) => debug!("asking for the people blocked took too long"),
    }

    let mut about = None;
    if let Some(own) = client.pn() {
        let own = own.to_non_ad();
        match timeout(NUMBER_WAIT, client.contacts().get_user_info(std::slice::from_ref(&own))).await {
            Ok(Ok(found)) => about = found.into_values().next().and_then(|info| info.status),
            Ok(Err(error)) => debug!(%error, "the account's own line could not be asked"),
            Err(_) => debug!("asking for the account's own line took too long"),
        }
    }
    let name = Some(client.push_name().trim().to_owned()).filter(|name| !name.is_empty());
    Ok(crate::AccountSettings { name, about, privacy, blocked })
}

/// Changes one setting of the account on WhatsApp. Says whether the server took it.
async fn change_setting(client: &Client, change: crate::SettingChange) -> bool {
    use crate::SettingChange;
    let done = match change {
        SettingChange::Privacy(kind, rule) => {
            if !kind.choices().contains(&rule) {
                return false;
            }
            let spec = privacy_settings::SetPrivacySettingSpec::new(privacy_category(kind), privacy_value(rule));
            timeout(NUMBER_WAIT, client.execute(spec)).await.map(|answer| answer.map(drop).map_err(|e| e.to_string()))
        }
        SettingChange::Name(name) => {
            let name = name.trim().to_owned();
            if name.is_empty() {
                return false;
            }
            // The name is out once the server has it; the other devices may hear of it a little later.
            timeout(NUMBER_WAIT, client.profile().set_push_name(&name))
                .await
                .map(|answer| answer.map(drop).map_err(|e| e.to_string()))
        }
        SettingChange::About(about) => {
            let about = about.trim().to_owned();
            let profile = client.profile();
            let asked = async {
                if about.is_empty() {
                    profile.clear_text_status().await
                } else {
                    profile.set_text_status(&about, None, whatsapp_rust::TextStatusExpiry::Never).await
                }
            };
            timeout(NUMBER_WAIT, asked).await.map(|answer| answer.map_err(|e| e.to_string()))
        }
        SettingChange::Block(jid) => {
            let Some(jid) = convert::wa_jid(&jid).filter(|_| !jid.is_group()) else {
                return false;
            };
            timeout(NUMBER_WAIT, client.blocking().block(&jid)).await.map(|answer| answer.map_err(|e| e.to_string()))
        }
        SettingChange::Unblock(jid) => {
            let Some(jid) = convert::wa_jid(&jid) else {
                return false;
            };
            timeout(NUMBER_WAIT, client.blocking().unblock(&jid)).await.map(|answer| answer.map_err(|e| e.to_string()))
        }
    };
    match done {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            debug!(%error, "the server did not take a change of settings");
            false
        }
        Err(_) => {
            debug!("changing a setting took too long");
            false
        }
    }
}

/// What every group the account is in is called, as the server tells it now: one
/// question for all of them. Asked for again while that question is out, it is put
/// once more when the answer comes, and no more than once.
async fn group_names(client: &Client, bridge: &Bridge) {
    {
        let mut naming = lock(&bridge.naming_groups);
        if naming.asking {
            naming.again = true;
            return;
        }
        naming.asking = true;
    }
    loop {
        if wait_until_online(bridge).await {
            match timeout(NUMBER_WAIT, client.groups().list_participating()).await {
                Ok(Ok(groups)) => {
                    let names: Vec<(Jid, String)> = groups
                        .iter()
                        .filter_map(|group| {
                            let name = group.subject.as_deref().map(str::trim).filter(|name| !name.is_empty())?;
                            Some((convert::jid(&group.id), name.to_owned()))
                        })
                        .collect();
                    debug!(groups = groups.len(), named = names.len(), "asked what the groups are called");
                    if !names.is_empty() {
                        bridge.emit(Event::GroupNames(names)).await;
                    }
                    bridge.emit(Event::Communities(communities(&groups))).await;
                }
                Ok(Err(error)) => debug!(%error, "what the groups are called could not be asked"),
                Err(_) => debug!("asking what the groups are called took too long"),
            }
        }
        let mut naming = lock(&bridge.naming_groups);
        if !naming.again {
            naming.asking = false;
            return;
        }
        naming.again = false;
    }
}

/// The communities among the groups the account is in, each with its groups: the one for
/// announcements first, then the others by name.
fn communities(groups: &[whatsapp_rust::GroupOverview]) -> Vec<zapspace_model::Community> {
    use zapspace_model::{Community, CommunityGroup};
    let named = |group: &whatsapp_rust::GroupOverview| {
        group.subject.as_deref().map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned)
    };
    let mut found: Vec<Community> = Vec::new();
    for group in groups {
        let Some(parent) = group.parent_group_jid() else {
            continue;
        };
        let parent = convert::jid(parent);
        let at = found.iter().position(|community| community.jid == parent).unwrap_or_else(|| {
            let name = groups.iter().find(|other| convert::jid(&other.id) == parent).and_then(named);
            found.push(Community { jid: parent.clone(), name, groups: Vec::new() });
            found.len() - 1
        });
        found[at].groups.push(CommunityGroup {
            jid: convert::jid(&group.id),
            name: named(group),
            announcements: group.is_default_sub_group(),
        });
    }
    for community in &mut found {
        community
            .groups
            .sort_by_cached_key(|group| (!group.announcements, group.name.clone().unwrap_or_default().to_lowercase()));
    }
    found.sort_by_cached_key(|community| community.name.clone().unwrap_or_default().to_lowercase());
    found
}

/// Who is in a group and what it says about itself, as the server tells it now.
async fn group_info(client: &Client, chat: &Jid) -> Result<crate::GroupInfo, ()> {
    let group = convert::wa_jid(chat).filter(|_| chat.is_group()).ok_or(())?;
    let known = timeout(NUMBER_WAIT, client.groups().fetch_metadata(&group))
        .await
        .map_err(|_| debug!("asking who is in a group took too long"))?
        .map_err(|error| debug!(%error, "who is in a group could not be asked"))?;
    let own = own_addresses(client);
    let is_own = |address: &whatsapp_rust::Jid| own.iter().any(|mine| mine.user == address.user);
    let members = known
        .participants
        .iter()
        .map(|member| {
            let me = is_own(&member.jid)
                || member.phone_number.as_ref().is_some_and(is_own)
                || member.lid.as_ref().is_some_and(is_own);
            let hushed = me && known.is_announcement && !member.is_admin();
            let jid = convert::jid(&member.jid);
            let phone = member
                .phone_number
                .as_ref()
                .map(|number| number.user.to_string())
                .or_else(|| jid.as_str().ends_with("@s.whatsapp.net").then(|| jid.user().to_owned()));
            crate::GroupMember { jid, phone, hushed, admin: member.is_admin(), own: me }
        })
        .collect();
    Ok(crate::GroupInfo {
        members,
        description: known.description.as_deref().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned),
        locked: known.is_locked,
        admins_add: known.member_add_mode != Some(whatsapp_rust::MemberAddMode::AllMemberAdd),
    })
}

/// Who is in a group, as the server tells it now.
async fn group_members(client: &Client, chat: &Jid) -> Result<Vec<crate::GroupMember>, ()> {
    group_info(client, chat).await.map(|group| group.members)
}

/// What the server says when a person does not let this account put them in groups.
const ADD_PRIVATE: &str = "403";
/// What it says when the account may not do what it asked of a group.
const NOT_ADMIN: u16 = 403;

/// Changes a group on WhatsApp, for everybody in it.
async fn change_group(client: &Client, chat: &Jid, change: crate::GroupChange) -> Result<(), crate::GroupRefusal> {
    use crate::{GroupChange, GroupRefusal};
    use whatsapp_rust::{GroupDescription, GroupError, GroupSubject, PreviousDescription};
    let group = convert::wa_jid(chat).filter(|_| chat.is_group()).ok_or(GroupRefusal::Failed)?;
    let refused = |error: GroupError| {
        debug!(%error, "a group could not be changed");
        match error {
            GroupError::Iq(whatsapp_rust::IqError::ServerError { code: NOT_ADMIN, .. }) => GroupRefusal::NotAllowed,
            _ => GroupRefusal::Failed,
        }
    };
    let slow = |_| {
        debug!("changing a group took too long");
        GroupRefusal::Failed
    };
    let people = |jids: &[Jid]| -> Vec<whatsapp_rust::Jid> { jids.iter().filter_map(convert::wa_jid).collect() };
    // Each person is answered for apart: one refusal is the refusal of the whole, as only
    // one person is put in or taken out at a time from the window.
    let each = |answers: Vec<whatsapp_rust::ParticipantChangeResponse>| match answers
        .iter()
        .find(|answer| !answer.is_ok())
    {
        None => Ok(()),
        Some(answer) => {
            debug!(error = ?answer.error, "the server refused somebody of a group");
            Err(if answer.error.as_deref() == Some(ADD_PRIVATE) { GroupRefusal::Private } else { GroupRefusal::Failed })
        }
    };
    match change {
        GroupChange::Name(name) => {
            let subject = GroupSubject::new(name.trim()).map_err(|_| GroupRefusal::Failed)?;
            timeout(NUMBER_WAIT, client.groups().set_subject(group, subject)).await.map_err(slow)?.map_err(refused)
        }
        GroupChange::Description(text) => {
            let text = text.trim();
            let description = match text.is_empty() {
                true => None,
                false => Some(GroupDescription::new(text).map_err(|_| GroupRefusal::Failed)?),
            };
            timeout(NUMBER_WAIT, client.groups().set_description(group, description, PreviousDescription::Resolve))
                .await
                .map_err(slow)?
                .map_err(refused)
        }
        GroupChange::Add(jids) => {
            let people = people(&jids);
            if people.is_empty() {
                return Err(GroupRefusal::Failed);
            }
            each(
                timeout(NUMBER_WAIT, client.groups().add_participants(group, &people))
                    .await
                    .map_err(slow)?
                    .map_err(refused)?,
            )
        }
        GroupChange::AddNumber(phone) => {
            let found = find_number(client, &phone).await.map_err(|()| GroupRefusal::Failed)?;
            let person = found.as_ref().and_then(convert::wa_jid).ok_or(GroupRefusal::NoSuchNumber)?;
            each(
                timeout(NUMBER_WAIT, client.groups().add_participants(group, &[person]))
                    .await
                    .map_err(slow)?
                    .map_err(refused)?,
            )
        }
        GroupChange::Remove(jids) => {
            let people = people(&jids);
            if people.is_empty() {
                return Err(GroupRefusal::Failed);
            }
            each(
                timeout(NUMBER_WAIT, client.groups().remove_participants(group, &people))
                    .await
                    .map_err(slow)?
                    .map_err(refused)?,
            )
        }
    }
}

/// The runs of digits a text points at people with: "@" and 5 to 20 digits, as a word.
fn pointed_digits(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    let mut before = None::<char>;
    while let Some(at) = rest.find('@') {
        let leading = rest[..at].chars().next_back().or(before);
        let after = &rest[at + 1..];
        let length = after.bytes().take_while(u8::is_ascii_digit).count();
        let ends = after[length..].chars().next().is_none_or(|next| !next.is_alphanumeric() && next != '@');
        let starts = leading.is_none_or(|leading| !leading.is_alphanumeric() && leading != '@');
        if starts && ends && (5..=20).contains(&length) {
            found.push(&after[..length]);
        }
        before = Some('@');
        rest = &after[length..];
    }
    found
}

/// The addresses of the members of a group that a text points at with "@" and their digits.
/// Empty out of a group, and when the text points at nobody who is in it.
async fn pointed_members(client: &Client, chat: &Jid, text: &str) -> Vec<String> {
    let digits = if chat.is_group() { pointed_digits(text) } else { Vec::new() };
    let mut pointed: Vec<String> = Vec::new();
    if !digits.is_empty() {
        let members = group_members(client, chat).await.unwrap_or_default();
        for member in &members {
            let address = member.jid.as_str();
            if digits.contains(&member.jid.user()) && !pointed.iter().any(|known| known == address) {
                pointed.push(address.to_owned());
            }
        }
    }
    pointed
}

/// What a text goes out as: plain, or, in a group, with the list of the members it
/// points at, so that their phones tell them and show their names.
async fn text_message(
    client: &Client,
    chat: &Jid,
    text: String,
    reply: Option<Reply>,
    link: Option<&LinkPreview>,
) -> wa::Message {
    let pointed = pointed_members(client, chat, &text).await;
    if pointed.is_empty() && reply.is_none() {
        return outgoing::text(text, None, link);
    }
    let mut context = reply.as_ref().map(answered).unwrap_or_default();
    context.mentioned_jid = pointed;
    outgoing::text(text, Some(context), link)
}

async fn find_number(client: &Client, phone: &str) -> Result<Option<Jid>, ()> {
    let asked: whatsapp_rust::Jid = format!("{phone}@s.whatsapp.net").parse().map_err(drop)?;
    let found = timeout(NUMBER_WAIT, client.contacts().is_on_whatsapp(&[asked]))
        .await
        .map_err(|_| debug!("looking a number up took too long"))?
        .map_err(|error| debug!(%error, "a number could not be looked up"))?;
    Ok(found.into_iter().find(|result| result.is_registered).map(|result| {
        // The address the server answers with is the one to write to.
        let number = result.pn_jid.unwrap_or(result.jid);
        Jid::new(format!("{}@s.whatsapp.net", number.user))
    }))
}

/// How long the changes to the lists are let come before they are read.
const LISTS_SETTLE: Duration = Duration::from_millis(1500);

/// The lists the account made, in the order the phone shows them. `None` when they
/// could not be read.
async fn read_lists(client: &Client) -> Option<Vec<Folder>> {
    let view = match client.labels().view().await {
        Ok(view) => view,
        Err(error) => {
            debug!(%error, "the lists could not be read");
            return None;
        }
    };
    let mut labels: Vec<_> =
        view.labels.iter().filter(|label| label.is_custom() && label.is_active != Some(false)).collect();
    labels.sort_by_key(|label| (label.order_index.unwrap_or(i32::MAX), label.id.parse::<u64>().unwrap_or(u64::MAX)));
    let folders = labels
        .into_iter()
        .map(|label| {
            let mut folder = Folder::new(label.id.clone(), label.name.clone());
            folder.chats = view
                .memberships
                .iter()
                .filter(|member| member.label_id == label.id)
                .map(|member| convert::jid(&member.chat_jid))
                .collect();
            folder
        })
        .collect();
    Some(folders)
}

/// Makes a list with a first chat in it, or renames one.
async fn save_list(client: &Client, id: Option<String>, name: &str, chat: Option<&Jid>) -> bool {
    let labels = client.labels();
    let Ok(view) = labels.view().await else {
        return false;
    };
    let (id, color) = match id {
        Some(id) => {
            let color = view.labels.iter().find(|label| label.id == id).and_then(|label| label.color);
            (id, color.unwrap_or(0))
        }
        // The phone numbers its labels; the next number is free.
        None => {
            let last = view.labels.iter().filter_map(|label| label.id.parse::<u64>().ok()).max().unwrap_or(0);
            (format!("{}", last + 1), (view.labels.len() % LIST_COLORS) as i32)
        }
    };
    if !patiently("a list could not be saved", labels.create_label(&id, name, color)).await {
        return false;
    }
    match chat.and_then(convert::wa_jid) {
        Some(jid) => patiently("a chat could not be put in a new list", labels.add_chat_label(&id, &jid)).await,
        None => true,
    }
}

/// How many colors WhatsApp gives its lists.
const LIST_COLORS: usize = 20;

/// One attempt at changing the lists, with the same patience as a number looked up.
async fn patiently<E: std::fmt::Display>(what: &str, work: impl std::future::Future<Output = Result<(), E>>) -> bool {
    match timeout(NUMBER_WAIT, work).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            debug!(%error, "{what}");
            false
        }
        Err(_) => {
            debug!("{what}: it took too long");
            false
        }
    }
}

/// Answers a change to the lists, and hands over all of them when it was taken.
async fn answer_lists(client: &Client, events: &mpsc::Sender<Event>, reply: oneshot::Sender<bool>, taken: bool) {
    if taken && let Some(folders) = read_lists(client).await {
        let _ = events.send(Event::Folders(folders)).await;
    }
    let _ = reply.send(taken);
}

/// Pins or mutes a chat on every device of the account. One attempt, with the same
/// patience as a number looked up.
async fn set_chat(client: &Client, meta: &ChatMeta) -> bool {
    let Some(jid) = convert::wa_jid(&meta.jid) else {
        return false;
    };
    let actions = client.chat_actions();
    let work = async {
        if let Some(pinned) = meta.pinned {
            if pinned { actions.pin_chat(&jid).await } else { actions.unpin_chat(&jid).await }?;
        }
        match meta.muted_until {
            None => Ok(()),
            Some(None) => actions.unmute_chat(&jid).await,
            Some(Some(until)) if until.as_millis() >= convert::FOREVER_SECS * 1000 => actions.mute_chat(&jid).await,
            Some(Some(until)) => actions.mute_chat_until(&jid, until.as_millis()).await,
        }
    };
    match timeout(NUMBER_WAIT, work).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            debug!(%error, "a chat could not be pinned or muted");
            false
        }
        Err(_) => {
            debug!("pinning or muting a chat took too long");
            false
        }
    }
}

/// Takes a message out of the account's own copy of a chat, on every device of the
/// account, with its attachment. Nobody else in the chat is told. One attempt.
async fn remove_for_me(client: &Client, chat: &Jid, id: &MessageId, author: Option<&Jid>, sent: Timestamp) -> bool {
    let Some(to) = convert::wa_jid(chat) else {
        return false;
    };
    let Ok(id) = whatsapp_rust::MessageId::new(id.as_str()) else {
        return false;
    };
    let author = author.and_then(convert::wa_jid);
    let Ok(target) = whatsapp_rust::MessageRef::new(&to, id, author.as_ref(), author.is_none()) else {
        return false;
    };
    let seconds = sent.as_millis() / 1000;
    match timeout(NUMBER_WAIT, client.chat_actions().delete_message_for_me(&target, true, Some(seconds))).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            warn!(%error, "a message could not be removed from this account");
            false
        }
        Err(_) => {
            warn!("removing a message from this account took too long");
            false
        }
    }
}

/// Changes the words of a message this account sent, or takes it back for
/// everyone; or answers any message with an emoji. One attempt: the user sees it
/// did not happen and may ask again.
async fn change_own(client: &Client, chat: &Jid, id: &MessageId, change: &Change, author: Option<&Jid>) -> bool {
    let Some(to) = convert::wa_jid(chat) else {
        return false;
    };
    let Ok(id) = whatsapp_rust::MessageId::new(id.as_str()) else {
        return false;
    };
    let author = author.and_then(convert::wa_jid);
    let Ok(target) = whatsapp_rust::MessageRef::new(&to, id, author.as_ref(), author.is_none()) else {
        return false;
    };
    let sent = match change {
        // No emoji takes the reaction back.
        Change::Reacted(emoji) => {
            timeout(SEND_ATTEMPT, client.send_reaction(&target, emoji.as_deref().unwrap_or_default())).await
        }
        Change::Edited(text) => {
            let request = whatsapp_rust::EditRequest::new(target, wa::Message::text(text.clone()));
            timeout(SEND_ATTEMPT, client.edit_message(request)).await
        }
        Change::Revoked => timeout(SEND_ATTEMPT, client.revoke_message(&target)).await,
        // What a service says of a message, not something an account asks for; and
        // what goes to the account's own devices, which `remove_for_me` tells.
        Change::Rewritten { .. } | Change::ReactionsSet(_) | Change::Seen(_) | Change::Removed => return false,
    };
    match sent {
        Ok(Ok(_)) => true,
        Ok(Err(error)) => {
            warn!(%error, detail = ?error, "the message could not be changed");
            false
        }
        Err(_) => {
            warn!("changing the message took too long");
            false
        }
    }
}

/// Tells the senders their messages were read, and the account's other devices
/// that the chat was, so the phone clears its own badge.
async fn mark_read(client: &Client, chat: &Jid, messages: &[ReadTarget]) {
    let Some(chat) = convert::wa_jid(chat) else {
        return;
    };
    if chat.is_status_broadcast() || chat.is_newsletter() {
        return;
    }

    if chat.is_group() {
        // A receipt for a group message names its author, so they go one author
        // at a time.
        let mut by_author: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for target in messages {
            by_author.entry(target.sender.as_str()).or_default().push(target.id.as_str());
        }
        for (author, ids) in by_author {
            let Ok(author) = author.parse::<whatsapp_rust::Jid>() else {
                continue;
            };
            if let Err(error) = client.mark_as_read(&chat, Some(&author), &ids).await {
                debug!(%error, "read receipt not sent");
            }
        }
    } else {
        let ids: Vec<&str> = messages.iter().map(|target| target.id.as_str()).collect();
        if let Err(error) = client.mark_as_read(&chat, None, &ids).await {
            debug!(%error, "read receipt not sent");
        }
    }
    if let Err(error) = client.chat_actions().mark_chat_as_read(&chat, true, None).await {
        debug!(%error, "the chat was not marked read on the other devices");
    }
}

/// Tells whoever sent something to be seen a single time that it was opened: the
/// receipt a voice note gets when it is heard, which is what their phone shows as
/// "opened" for these.
async fn mark_opened(client: &Client, chat: &Jid, message: &ReadTarget) {
    let Some(chat) = convert::wa_jid(chat) else {
        return;
    };
    let author = if chat.is_group() { message.sender.as_str().parse::<whatsapp_rust::Jid>().ok() } else { None };
    if chat.is_group() && author.is_none() {
        return;
    }
    if let Err(error) = client.mark_as_played(&chat, author.as_ref(), &[message.id.as_str()]).await {
        debug!(%error, "the receipt of something seen once was not sent");
    }
}

#[cfg(test)]
mod tests {
    use super::{Again, again, again_knowing, answered, pointed_digits, send_options, tries_again, upright_turns};

    /// The library hands over only the kinds it was asked for: what is seen once and
    /// stayed on the phone comes as one of them, and unasked it would never be shown.
    #[test]
    fn what_stayed_on_the_phone_is_listened_for() {
        assert!(super::KINDS.contains(&super::EventKind::UndecryptableMessage));
    }

    #[test]
    fn a_send_the_connection_did_not_carry_is_tried_again_and_not_given_up_on() {
        use whatsapp_rust::request::IqError;
        use whatsapp_rust::send::SendError;

        // The link fell while the message was on its way out: every way the library says it.
        for error in [
            SendError::NotLoggedIn,
            SendError::Iq(IqError::NotConnected),
            SendError::Iq(IqError::Timeout),
            SendError::Iq(IqError::InternalChannelClosed),
        ] {
            assert_eq!(again(&error), Again::Wait, "{error}");
            let mut fresh = false;
            assert!(tries_again(&error, &mut fresh) && tries_again(&error, &mut fresh), "{error}");
            assert!(!fresh, "nothing about the devices is asked again for a fallen link");
        }
        // What is wrong with the message itself stays wrong.
        let wrong = SendError::InvalidRequest("x".into());
        assert_eq!(again(&wrong), Again::No);
        assert!(!tries_again(&wrong, &mut false));
    }

    #[test]
    fn the_devices_are_asked_for_again_once_and_only_when_told_to() {
        use whatsapp_rust::Freshness;
        use whatsapp_rust::send::SendError;
        use whatsapp_rust::wacore::send::PrimaryDeviceRejected;

        let refused = SendError::PrimaryDeviceRejected(PrimaryDeviceRejected::new(400));
        assert_eq!(again(&refused), Again::Fresh);

        // A refusal of the server that comes wrapped, as the ones of a send to a group do:
        // tried once more with everything asked for again, and not given up on at once.
        let wrapped = || SendError::Internal("received a server error response: code=400".into());
        assert_eq!(again(&wrapped()), Again::No, "nothing behind it says the server refused");
        assert_eq!(again_knowing(&wrapped(), true), Again::Fresh);
        assert_eq!(again_knowing(&SendError::NotLoggedIn, true), Again::Wait, "the connection comes first");
        let mut fresh = false;
        assert!(tries_again(&refused, &mut fresh), "once, with the devices asked for again");
        assert!(fresh);
        assert!(!tries_again(&refused, &mut fresh), "refused again with fresh devices: it is given up on");

        let id = whatsapp_rust::MessageId::new("3EB0ABCDEF").unwrap();
        let plain = send_options(&id, false);
        assert_eq!(plain.device_freshness, Freshness::CachePreferred);
        assert_eq!(plain.group_metadata_freshness, Freshness::CachePreferred);
        let asked = send_options(&id, true);
        assert_eq!(asked.device_freshness, Freshness::Refresh);
        assert_eq!(asked.group_metadata_freshness, Freshness::Refresh);
        assert_eq!(asked.message_id, Some(id), "the same message, under the same id");
    }

    #[test]
    fn an_answer_says_what_it_answers_and_is_read_back_the_same() {
        use whatsapp_rust::prelude::MessageBuilderExt as _;
        use whatsapp_rust::waproto::protobuf::MessageField;
        use whatsapp_rust::waproto::whatsapp as wa;
        use zapspace_model::{Jid, MessageId, MessageKind, Quote};

        let quote = Quote {
            id: MessageId::new("3EB0ABCDEF"),
            sender: Jid::new("5511911110001@s.whatsapp.net"),
            kind: MessageKind::Text,
            text: "qual é o prazo?".into(),
            origin: None,
        };
        let mut extended = wa::message::ExtendedTextMessage::default();
        extended.text = Some("sexta".into());
        extended.context_info =
            MessageField::some(answered(&crate::Reply { quote: quote.clone(), raw: None, from_status: false }));
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some(extended);
        let chat = Jid::new("120363000000000001@g.us");
        assert_eq!(super::convert::quote_of(&message, &chat), Some(quote));
        assert_eq!(super::convert::quote_of(&wa::Message::text("oi".to_owned()), &chat), None);
    }

    #[test]
    fn an_answer_given_in_private_says_which_group_the_message_is_in() {
        use whatsapp_rust::waproto::protobuf::MessageField;
        use whatsapp_rust::waproto::whatsapp as wa;
        use zapspace_model::{Jid, MessageId, MessageKind, Quote};

        let group = Jid::new("120363000000000001@g.us");
        let ana = Jid::new("5511911110001@s.whatsapp.net");
        let quote = Quote {
            id: MessageId::new("3EB0ABCDEF"),
            sender: ana.clone(),
            kind: MessageKind::Text,
            text: "quem leva o bolo?".into(),
            origin: Some(group.clone()),
        };
        let context = answered(&crate::Reply { quote: quote.clone(), raw: None, from_status: false });
        // Which message, whose, and where it is: the three the other side needs.
        assert_eq!(context.stanza_id.as_deref(), Some("3EB0ABCDEF"));
        assert_eq!(context.participant.as_deref(), Some(ana.as_str()));
        assert_eq!(context.remote_jid.as_deref(), Some(group.as_str()));
        let words = context.quoted_message.as_option().and_then(|quoted| quoted.conversation.clone());
        assert_eq!(words.as_deref(), Some("quem leva o bolo?"));

        let mut extended = wa::message::ExtendedTextMessage::default();
        extended.text = Some("eu levo".into());
        extended.context_info = MessageField::some(context);
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some(extended);
        // Read in the chat of two, it is a quote of the group; read in the group itself
        // (an answer there that names its own chat), it is one of the chat.
        assert_eq!(super::convert::quote_of(&message, &ana), Some(quote.clone()));
        assert_eq!(super::convert::quote_of(&message, &group), Some(Quote { origin: None, ..quote }));
    }

    #[test]
    fn an_answer_in_the_same_chat_names_no_other() {
        use zapspace_model::{Jid, MessageId, MessageKind, Quote};
        let quote = Quote {
            id: MessageId::new("3EB0ABCDEF"),
            sender: Jid::new("5511911110001@s.whatsapp.net"),
            kind: MessageKind::Text,
            text: "oi".into(),
            origin: None,
        };
        assert_eq!(answered(&crate::Reply { quote, raw: None, from_status: false }).remote_jid, None);
    }

    #[test]
    fn a_phone_held_upright_is_shown_upright() {
        // A phone's camera sits sideways in it: held upright it says one quarter turn,
        // and the picture is put right by turning it back, not on.
        assert_eq!([0, 1, 2, 3].map(upright_turns), [0, 3, 2, 1]);
        assert_eq!(upright_turns(7), 1);
    }

    #[test]
    fn the_digits_a_text_points_at_people_with_are_found() {
        assert_eq!(pointed_digits("Oi @196847041777902, e @5511999990001!"), ["196847041777902", "5511999990001"]);
        assert_eq!(pointed_digits("@12345"), ["12345"]);
        // An address, a short number, a number glued to letters.
        assert!(pointed_digits("ana@12345678 @1234 @123456abc x@@123456").is_empty());
    }
}
