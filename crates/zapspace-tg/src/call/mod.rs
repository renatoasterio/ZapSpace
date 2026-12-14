//! Voice and video calls of two people, as the official apps make them.
//!
//! The key is agreed with Diffie-Hellman through the server (`phone.requestCall`,
//! `acceptCall`, `confirmCall`; [`dh`]). Then the two ends talk through the server
//! in the encrypted framing of call version 10.0.0 ([`signal`]): offers, answers
//! and candidates of WebRTC as JSON. The sound and the pictures go straight
//! between them, or through the STUN/TURN servers the call came with ([`media`]).
//!
//! Each call is a task of its own, from the moment it rings or is placed until it
//! is over. What the server says of a call and what the program asks of it reach
//! the task through its line in [`Calls`].

mod dh;
mod media;
mod signal;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use grammers_client::tl;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use zapspace_model::Jid;
use zapspace_wa::{CallAudio, CallNotice, CallState, CallVideo, Command, Event};

use crate::peers::input_user;
use crate::session::Ctx;
use crate::wire::Wire;
use dh::{Group, Key};
use media::{Media, News, Order};
use signal::Signaling;

/// The only call version this side speaks.
const VERSION: &str = "10.0.0";
/// How long a placed call rings before it is given up.
const RING: Duration = Duration::from_secs(60);
/// How long the exchange of keys may take once a call is answered.
const KEYS: Duration = Duration::from_secs(30);
/// How often the signaling sends again what was not acknowledged.
const SERVICE: Duration = Duration::from_millis(500);

/// What a call's task hears.
#[derive(Debug)]
enum Input {
    /// What the server says the call became.
    Update(tl::enums::PhoneCall),
    /// A packet of the other side's signaling.
    Signal(Vec<u8>),
    Answer {
        audio: CallAudio,
        video: Option<CallVideo>,
    },
    Reject,
    HangUp,
    Mute(bool),
    Camera(bool),
}

/// The calls of the account going on now, each by its line.
#[derive(Default)]
pub struct Calls {
    lines: Mutex<HashMap<i64, UnboundedSender<Input>>>,
}

impl Calls {
    fn lines(&self) -> std::sync::MutexGuard<'_, HashMap<i64, UnboundedSender<Input>>> {
        self.lines.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Opens the line of a call. `None` when it has one already.
    fn open(&self, id: i64) -> Option<UnboundedReceiver<Input>> {
        let mut lines = self.lines();
        if lines.contains_key(&id) {
            return None;
        }
        let (line, inbox) = mpsc::unbounded_channel();
        lines.insert(id, line);
        Some(inbox)
    }

    fn close(&self, id: i64) {
        self.lines().remove(&id);
    }

    /// Gives a call something to hear. `false` when no call has that id.
    fn pass(&self, id: i64, input: Input) -> bool {
        self.lines().get(&id).is_some_and(|line| line.send(input).is_ok())
    }

    /// Hangs up everything: the connection of the account is ending.
    pub fn end_all(&self) {
        for line in self.lines().values() {
            let _ = line.send(Input::HangUp);
        }
    }
}

/// Closes the line of a call when its task ends, however it ends.
struct Closing<'a, W: Wire> {
    ctx: &'a Ctx<W>,
    id: i64,
}

impl<W: Wire> Drop for Closing<'_, W> {
    fn drop(&mut self) {
        self.ctx.calls.close(self.id);
    }
}

/// Something the server pushed about a call.
pub fn heard<W: Wire>(ctx: &Arc<Ctx<W>>, call: &tl::enums::PhoneCall) {
    let id = call_id(call);
    if ctx.calls.pass(id, Input::Update(call.clone())) {
        return;
    }
    if let tl::enums::PhoneCall::Requested(requested) = call {
        let tl::enums::PhoneCallProtocol::Protocol(theirs) = &requested.protocol;
        // A caller that does not speak this side's version rings on the other
        // devices of the account only.
        if !theirs.library_versions.iter().any(|version| version == VERSION) {
            tracing::debug!("a Telegram call in a version this side does not speak");
            return;
        }
        if let Some(inbox) = ctx.calls.open(requested.id) {
            tokio::spawn(incoming(Arc::clone(ctx), requested.clone(), inbox));
        }
    }
}

/// A packet of the signaling of a call.
pub fn signal<W: Wire>(ctx: &Ctx<W>, id: i64, data: Vec<u8>) {
    ctx.calls.pass(id, Input::Signal(data));
}

/// What the program asks of calls.
pub async fn command<W: Wire>(ctx: Arc<Ctx<W>>, command: Command) {
    let pass = |id: &str, input: Input| id.parse::<i64>().is_ok_and(|id| ctx.calls.pass(id, input));
    match command {
        Command::PlaceCall { to, audio, video } => place(&ctx, to, audio, video).await,
        Command::AnswerCall { id, audio, video } => {
            if !pass(&id, Input::Answer { audio, video }) {
                // Not ringing any more: nobody is to wait for it.
                let from = Jid::tg_user(0);
                let notice = CallNotice { id, from, video: false, group: false, state: CallState::Failed };
                ctx.tell(Event::Call(notice)).await;
            }
        }
        Command::RejectCall { id } => {
            pass(&id, Input::Reject);
        }
        Command::HangUp { id } => {
            pass(&id, Input::HangUp);
        }
        Command::MuteCall { id, muted } => {
            pass(&id, Input::Mute(muted));
        }
        Command::CallCamera { id, on } => {
            pass(&id, Input::Camera(on));
        }
        _ => {}
    }
}

fn protocol() -> tl::enums::PhoneCallProtocol {
    tl::types::PhoneCallProtocol {
        udp_p2p: true,
        udp_reflector: true,
        min_layer: 65,
        max_layer: 92,
        library_versions: vec![VERSION.to_owned()],
    }
    .into()
}

fn call_id(call: &tl::enums::PhoneCall) -> i64 {
    match call {
        tl::enums::PhoneCall::Empty(call) => call.id,
        tl::enums::PhoneCall::Waiting(call) => call.id,
        tl::enums::PhoneCall::Requested(call) => call.id,
        tl::enums::PhoneCall::Accepted(call) => call.id,
        tl::enums::PhoneCall::Call(call) => call.id,
        tl::enums::PhoneCall::Discarded(call) => call.id,
    }
}

fn input_call(id: i64, access_hash: i64) -> tl::enums::InputPhoneCall {
    tl::types::InputPhoneCall { id, access_hash }.into()
}

/// The group the key is agreed in, and the server's random bytes to mix in.
async fn group<W: Wire>(ctx: &Ctx<W>) -> Result<(Group, Vec<u8>), String> {
    let config = ctx.wire.invoke(&tl::functions::messages::GetDhConfig { version: 0, random_length: 256 }).await;
    match config.map_err(|error| error.to_string())? {
        tl::enums::messages::DhConfig::Config(config) => Ok((Group::new(config.g, &config.p)?, config.random)),
        tl::enums::messages::DhConfig::NotModified(_) => Err("the server sent no group".into()),
    }
}

/// The STUN and TURN servers of a call. A TURN server answers binding requests too.
fn servers(call: &tl::types::PhoneCall) -> Vec<SocketAddr> {
    let mut addresses = Vec::new();
    for connection in &call.connections {
        let tl::enums::PhoneConnection::Webrtc(server) = connection else { continue };
        let port = u16::try_from(server.port).unwrap_or(0);
        if let Ok(ip) = server.ip.parse::<IpAddr>()
            && port != 0
            && (server.stun || server.turn)
        {
            let address = SocketAddr::new(ip, port);
            if !addresses.contains(&address) {
                addresses.push(address);
            }
        }
    }
    addresses
}

/// One call of this account, as the program is told of it.
struct Line<'a, W: Wire> {
    ctx: &'a Ctx<W>,
    id: i64,
    access_hash: i64,
    from: Jid,
    video: bool,
    inbox: UnboundedReceiver<Input>,
    /// Signaling that came before the key.
    early: Vec<Vec<u8>>,
    muted: bool,
    camera_on: bool,
}

impl<W: Wire> Line<'_, W> {
    async fn tell(&self, state: CallState) {
        let notice =
            CallNotice { id: self.id.to_string(), from: self.from.clone(), video: self.video, group: false, state };
        self.ctx.tell(Event::Call(notice)).await;
    }

    async fn discard(&self, reason: tl::enums::PhoneCallDiscardReason, duration: Duration) {
        let request = tl::functions::phone::DiscardCall {
            video: self.video,
            peer: input_call(self.id, self.access_hash),
            duration: i32::try_from(duration.as_secs()).unwrap_or(i32::MAX),
            reason,
            connection_id: 0,
        };
        if let Err(error) = self.ctx.wire.invoke(&request).await {
            tracing::debug!(%error, "a Telegram call was not hung up at the server");
        }
    }

    /// Keeps what the program said while the key is not there yet. `Some` with the
    /// input when it is for the caller to decide.
    fn keep(&mut self, input: Input) -> Option<Input> {
        match input {
            Input::Signal(data) => self.early.push(data),
            Input::Mute(muted) => self.muted = muted,
            Input::Camera(on) => self.camera_on = on,
            other => return Some(other),
        }
        None
    }
}

/// Places a call: the call is told as [`CallState::Calling`] once the server gives
/// it an id, and its task goes on here until it is over.
async fn place<W: Wire>(ctx: &Arc<Ctx<W>>, to: Jid, audio: CallAudio, video: Option<CallVideo>) {
    let failed = |reason: String| {
        let to = to.clone();
        let wants_video = video.is_some();
        async move {
            tracing::info!(%reason, "a Telegram call could not be placed");
            let notice =
                CallNotice { id: String::new(), from: to, video: wants_video, group: false, state: CallState::Failed };
            ctx.tell(Event::Call(notice)).await;
        }
    };
    let Some(user) = input_user(&*ctx.store, &to) else {
        return failed("only a person can be called".into()).await;
    };
    let (group, server_random) = match group(ctx).await {
        Ok(group) => group,
        Err(error) => return failed(error).await,
    };
    let keys = dh::secret(&server_random).and_then(|a| Ok((group.public(&a)?, a)));
    let (g_a, a) = match keys {
        Ok(keys) => keys,
        Err(error) => return failed(error).await,
    };
    let mut random = [0u8; 4];
    if getrandom::fill(&mut random).is_err() {
        return failed("no random bytes".into()).await;
    }
    let request = tl::functions::phone::RequestCall {
        video: video.is_some(),
        user_id: user,
        random_id: i32::from_le_bytes(random),
        g_a_hash: dh::commitment(&g_a).to_vec(),
        protocol: protocol(),
    };
    let (id, access_hash) = match ctx.wire.invoke(&request).await {
        Ok(tl::enums::phone::PhoneCall::Call(answer)) => match answer.phone_call {
            tl::enums::PhoneCall::Waiting(call) => (call.id, call.access_hash),
            _ => return failed("an unexpected answer to the request".into()).await,
        },
        Err(error) => return failed(error.to_string()).await,
    };
    let Some(inbox) = ctx.calls.open(id) else { return };
    let _closing = Closing { ctx, id };
    let mut line = Line {
        ctx,
        id,
        access_hash,
        from: to,
        video: video.is_some(),
        inbox,
        early: Vec::new(),
        muted: false,
        camera_on: true,
    };
    line.tell(CallState::Calling).await;

    let ring_until = tokio::time::Instant::now() + RING;
    let call = loop {
        let input = tokio::select! {
            input = line.inbox.recv() => input,
            () = tokio::time::sleep_until(ring_until) => None,
        };
        let Some(input) = input else {
            // Nobody answered, or the account is going away.
            line.discard(tl::enums::PhoneCallDiscardReason::Missed, Duration::ZERO).await;
            return line.tell(CallState::Over).await;
        };
        match line.keep(input) {
            Some(Input::HangUp | Input::Reject) => {
                line.discard(tl::enums::PhoneCallDiscardReason::Missed, Duration::ZERO).await;
                return line.tell(CallState::Over).await;
            }
            Some(Input::Update(tl::enums::PhoneCall::Accepted(accepted))) => {
                let confirmed = tokio::time::timeout(KEYS, confirm(ctx, &group, &a, &g_a, &accepted)).await;
                match confirmed.unwrap_or_else(|_| Err("the server did not confirm in time".into())) {
                    Ok(Some(call)) => break call,
                    Ok(None) => return line.tell(CallState::Over).await,
                    Err(error) => {
                        tracing::info!(%error, "the key of a Telegram call was not agreed");
                        line.discard(tl::enums::PhoneCallDiscardReason::Disconnect, Duration::ZERO).await;
                        return line.tell(CallState::Failed).await;
                    }
                }
            }
            Some(Input::Update(tl::enums::PhoneCall::Discarded(_) | tl::enums::PhoneCall::Empty(_))) => {
                return line.tell(CallState::Over).await;
            }
            _ => {}
        }
    };
    let (call, key) = call;
    talk(&mut line, &call, key, true, audio, video).await;
}

/// The key of a call placed here, once the other side answered: confirmed to the
/// server, which gives the call back ready. `None` when it was over meanwhile.
async fn confirm<W: Wire>(
    ctx: &Ctx<W>,
    group: &Group,
    a: &[u8; dh::SIZE],
    g_a: &[u8; dh::SIZE],
    accepted: &tl::types::PhoneCallAccepted,
) -> Result<Option<(tl::types::PhoneCall, Key)>, String> {
    let key = group.shared(&accepted.g_b, a)?;
    let request = tl::functions::phone::ConfirmCall {
        peer: input_call(accepted.id, accepted.access_hash),
        g_a: g_a.to_vec(),
        key_fingerprint: dh::fingerprint(&key),
        protocol: protocol(),
    };
    let tl::enums::phone::PhoneCall::Call(done) = ctx.wire.invoke(&request).await.map_err(|error| error.to_string())?;
    match done.phone_call {
        tl::enums::PhoneCall::Call(call) => Ok(Some((call, key))),
        tl::enums::PhoneCall::Discarded(_) | tl::enums::PhoneCall::Empty(_) => Ok(None),
        _ => Err("an unexpected confirmation".into()),
    }
}

/// A call that rings here: told as [`CallState::Ringing`], then answered, refused or
/// given up by the caller.
async fn incoming<W: Wire>(ctx: Arc<Ctx<W>>, call: tl::types::PhoneCallRequested, inbox: UnboundedReceiver<Input>) {
    let ctx = &*ctx;
    let _closing = Closing { ctx, id: call.id };
    let mut line = Line {
        ctx,
        id: call.id,
        access_hash: call.access_hash,
        from: Jid::tg_user(call.admin_id),
        video: call.video,
        inbox,
        early: Vec::new(),
        muted: false,
        camera_on: true,
    };
    let peer = input_call(call.id, call.access_hash);
    let _ = ctx.wire.invoke(&tl::functions::phone::ReceivedCall { peer: peer.clone() }).await;
    line.tell(CallState::Ringing).await;

    // Rings until the program says what to do, or the caller gives up.
    let (audio, video) = loop {
        let Some(input) = line.inbox.recv().await else {
            line.discard(tl::enums::PhoneCallDiscardReason::Hangup, Duration::ZERO).await;
            return line.tell(CallState::Over).await;
        };
        match line.keep(input) {
            Some(Input::Answer { audio, video }) => break (audio, video),
            Some(Input::Reject | Input::HangUp) => {
                line.discard(tl::enums::PhoneCallDiscardReason::Busy, Duration::ZERO).await;
                return line.tell(CallState::Over).await;
            }
            Some(Input::Update(tl::enums::PhoneCall::Discarded(gone))) => {
                let missed = matches!(gone.reason, Some(tl::enums::PhoneCallDiscardReason::Missed));
                return line.tell(if missed { CallState::Missed } else { CallState::Over }).await;
            }
            // Answered on another device of the account.
            Some(Input::Update(tl::enums::PhoneCall::Empty(_))) => return line.tell(CallState::Over).await,
            _ => {}
        }
    };
    // Pictures only go in a call that was placed with them.
    let video = video.filter(|_| call.video);

    let agreed = async {
        let (group, server_random) = group(ctx).await?;
        let b = dh::secret(&server_random)?;
        let g_b = group.public(&b)?;
        let accept = tl::functions::phone::AcceptCall { peer, g_b: g_b.to_vec(), protocol: protocol() };
        ctx.wire.invoke(&accept).await.map_err(|error| error.to_string())?;
        Ok::<_, String>((group, b))
    };
    let (group, b) = match agreed.await {
        Ok(agreed) => agreed,
        Err(error) => {
            tracing::info!(%error, "a Telegram call could not be answered");
            line.discard(tl::enums::PhoneCallDiscardReason::Disconnect, Duration::ZERO).await;
            return line.tell(CallState::Failed).await;
        }
    };
    let keys_until = tokio::time::Instant::now() + KEYS;
    let ready = loop {
        let input = tokio::select! {
            input = line.inbox.recv() => input,
            () = tokio::time::sleep_until(keys_until) => None,
        };
        let Some(input) = input else {
            line.discard(tl::enums::PhoneCallDiscardReason::Disconnect, Duration::ZERO).await;
            return line.tell(CallState::Failed).await;
        };
        match line.keep(input) {
            Some(Input::HangUp | Input::Reject) => {
                line.discard(tl::enums::PhoneCallDiscardReason::Hangup, Duration::ZERO).await;
                return line.tell(CallState::Over).await;
            }
            Some(Input::Update(tl::enums::PhoneCall::Call(ready))) => break ready,
            Some(Input::Update(tl::enums::PhoneCall::Discarded(_) | tl::enums::PhoneCall::Empty(_))) => {
                return line.tell(CallState::Over).await;
            }
            _ => {}
        }
    };
    let key = check_key(&group, &b, &call.g_a_hash, &ready);
    match key {
        Ok(key) => talk(&mut line, &ready, key, false, audio, video).await,
        Err(error) => {
            tracing::info!(%error, "the key of a Telegram call did not match");
            line.discard(tl::enums::PhoneCallDiscardReason::Disconnect, Duration::ZERO).await;
            line.tell(CallState::Failed).await;
        }
    }
}

/// The key of a call answered here: the caller's value has to be the one it
/// promised, and the fingerprint the one it gave the server.
fn check_key(group: &Group, b: &[u8; dh::SIZE], promised: &[u8], call: &tl::types::PhoneCall) -> Result<Key, String> {
    if dh::commitment(&call.g_a_or_b)[..] != promised[..] {
        return Err("the caller's value is not the one it promised".into());
    }
    let key = group.shared(&call.g_a_or_b, b)?;
    if dh::fingerprint(&key) != call.key_fingerprint {
        return Err("the fingerprint of the key does not match".into());
    }
    Ok(key)
}

/// The call itself, once the key is agreed: media on its thread, signaling here,
/// until somebody hangs up or the connection is lost.
async fn talk<W: Wire>(
    line: &mut Line<'_, W>,
    call: &tl::types::PhoneCall,
    key: Key,
    outgoing: bool,
    audio: CallAudio,
    video: Option<CallVideo>,
) {
    let tl::enums::PhoneCallProtocol::Protocol(agreed) = &call.protocol;
    if !agreed.library_versions.iter().any(|version| version == VERSION) {
        tracing::info!("the other side of a Telegram call does not speak version {VERSION}");
        line.discard(tl::enums::PhoneCallDiscardReason::Disconnect, Duration::ZERO).await;
        return line.tell(CallState::Failed).await;
    }
    let (out, mut outbox) = mpsc::unbounded_channel();
    let (news_in, mut news) = mpsc::unbounded_channel();
    let media = match Media::start(outgoing, servers(call), audio, video, out, news_in) {
        Ok(media) => media,
        Err(error) => {
            tracing::info!(%error, "the media of a Telegram call did not start");
            line.discard(tl::enums::PhoneCallDiscardReason::Disconnect, Duration::ZERO).await;
            return line.tell(CallState::Failed).await;
        }
    };
    if line.muted {
        let _ = media.orders.send(Order::Mute(true));
    }
    if !line.camera_on {
        let _ = media.orders.send(Order::Camera(false));
    }
    let mut signaling = Signaling::new(key, outgoing);
    for data in std::mem::take(&mut line.early) {
        hear_signal(&mut signaling, &data, &media);
    }

    let mut service = tokio::time::interval(SERVICE);
    let mut live_since: Option<Instant> = None;
    let peer = input_call(call.id, call.access_hash);
    let end = loop {
        tokio::select! {
            _ = service.tick() => {
                match signaling.service(Instant::now()) {
                    Ok(Some(packet)) => send_signal(line.ctx, &peer, packet).await,
                    Ok(None) => {}
                    Err(error) => tracing::debug!(%error, "Telegram call: signaling"),
                }
            }
            Some(message) = outbox.recv() => match signaling.send(message.as_bytes(), Instant::now()) {
                Ok(packet) => send_signal(line.ctx, &peer, packet).await,
                Err(error) => tracing::debug!(%error, "Telegram call: signaling"),
            },
            Some(news) = news.recv() => match news {
                News::Connected => {
                    if live_since.is_none() {
                        live_since = Some(Instant::now());
                        line.tell(CallState::Live).await;
                    }
                }
                News::Lost => break End::Lost,
            },
            input = line.inbox.recv() => match input {
                None | Some(Input::HangUp | Input::Reject) => break End::HungUp,
                Some(Input::Signal(data)) => hear_signal(&mut signaling, &data, &media),
                Some(Input::Update(tl::enums::PhoneCall::Discarded(_) | tl::enums::PhoneCall::Empty(_))) => {
                    break End::ByThem;
                }
                Some(Input::Mute(muted)) => {
                    let _ = media.orders.send(Order::Mute(muted));
                }
                Some(Input::Camera(on)) => {
                    let _ = media.orders.send(Order::Camera(on));
                }
                Some(Input::Update(_) | Input::Answer { .. }) => {}
            },
        }
    };
    let report = tokio::task::spawn_blocking(move || media.stop()).await.unwrap_or_default();
    tracing::debug!(
        connected_after = ?report.connected_after,
        packets = ?(report.packets_out, report.packets_in),
        voice = ?(report.opus_out, report.opus_in),
        video = ?(report.video_out, report.video_in),
        formats = ?(report.video_format_out, report.video_format_in),
        rtp_in = ?report.rtp_in,
        errors = ?report.errors,
        "a Telegram call ended"
    );
    let duration = live_since.map_or(Duration::ZERO, |since| since.elapsed());
    match end {
        End::HungUp => {
            line.discard(tl::enums::PhoneCallDiscardReason::Hangup, duration).await;
            line.tell(CallState::Over).await;
        }
        End::ByThem => line.tell(CallState::Over).await,
        End::Lost => {
            line.discard(tl::enums::PhoneCallDiscardReason::Disconnect, duration).await;
            line.tell(CallState::Failed).await;
        }
    }
}

/// How a call that was talking ended.
enum End {
    HungUp,
    ByThem,
    Lost,
}

fn hear_signal(signaling: &mut Signaling, data: &[u8], media: &Media) {
    match signaling.receive(data) {
        Ok(messages) => {
            for message in messages {
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&message) {
                    let _ = media.orders.send(Order::Remote(value));
                }
            }
        }
        Err(error) => tracing::debug!(%error, "Telegram call: a signal was dropped"),
    }
}

async fn send_signal<W: Wire>(ctx: &Ctx<W>, peer: &tl::enums::InputPhoneCall, data: Vec<u8>) {
    let request = tl::functions::phone::SendSignalingData { peer: peer.clone(), data };
    if let Err(error) = ctx.wire.invoke(&request).await {
        tracing::debug!(%error, "Telegram call: a signal did not go");
    }
}

#[cfg(test)]
mod tests;
