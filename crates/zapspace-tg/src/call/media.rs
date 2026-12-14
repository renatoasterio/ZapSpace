//! The media of a call: one UDP socket, the WebRTC session (ICE, DTLS-SRTP, the
//! "data" channel), the voice in Opus and, in a video call, the camera in H.264
//! or VP8, on a thread of its own.
//!
//! The session takes the offers, answers and candidates of the other side as the
//! JSON messages of call version 10.0.0, and gives back its own as text for the
//! signaling to carry. Its sound is the program's call sound (frames of 60 ms at
//! 16 kHz in, the same out) and its pictures the program's camera and screen.
//!
//! The video codec is H.264 when the other side takes it (the camera's own) and
//! VP8 otherwise: the official engine accepts only a codec it can both encode and
//! decode, and some phones' Telegram has no H.264 encoder. Each side may send in
//! its own codec.

use std::collections::{BTreeMap, VecDeque};
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::format::{Codec, PayloadParams};
use str0m::media::{Direction, Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::VideoOrientation;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::sync::mpsc::UnboundedSender;
use zapspace_wa::{CALL_FRAME, CALL_RATE, CallAudio, CallVideo, VideoFormat, VideoUnit};

/// Samples of one Opus packet at the call's rate: 20 ms.
const PACKET: usize = CALL_RATE as usize / 50;
/// The RTP clock of Opus is always 48 kHz: 960 ticks a packet.
const TICKS: u64 = 960;
/// How long the reflexive address is waited for before the offer goes.
const STUN_WAIT: Duration = Duration::from_millis(1500);
/// A connection that does not come up in this long, or stays broken this long, is lost.
const FIRST_CONNECT: Duration = Duration::from_secs(40);
const BROKEN_FOR: Duration = Duration::from_secs(20);

/// What the call's thread is told.
pub enum Order {
    /// A message of the other side, already decrypted and parsed.
    Remote(Value),
    /// The microphone is closed (or open again): nothing is sent, and the other side is told.
    Mute(bool),
    /// The camera is closed (or open again): the other side is told.
    Camera(bool),
    Stop,
}

/// What the call's thread tells the call.
#[derive(Debug, PartialEq, Eq)]
pub enum News {
    /// The sound flows: ICE and DTLS are up.
    Connected,
    /// The connection never came, or broke for good.
    Lost,
}

/// What the call's thread counted, for the log when it ends. Counts only.
#[derive(Default, Debug)]
pub struct Report {
    pub connected_after: Option<f32>,
    pub channel_open_after: Option<f32>,
    pub packets_out: u64,
    pub packets_in: u64,
    pub opus_out: u64,
    pub opus_in: u64,
    pub video_out: u64,
    pub video_in: u64,
    pub video_format_out: Option<VideoFormat>,
    pub video_format_in: Option<VideoFormat>,
    pub their_video_state: Option<String>,
    /// RTP that reached each media line, by kind: (packets, bytes).
    pub rtp_in: BTreeMap<&'static str, (u64, u64)>,
    pub errors: Vec<String>,
}

pub struct Media {
    pub orders: mpsc::Sender<Order>,
    thread: JoinHandle<Report>,
}

impl Media {
    /// Opens the socket and starts the thread. `outgoing` is the side that placed
    /// the call: it makes the offer and the data channel.
    pub fn start(
        outgoing: bool,
        stun: Vec<SocketAddr>,
        audio: CallAudio,
        video: Option<CallVideo>,
        out: UnboundedSender<String>,
        news: UnboundedSender<News>,
    ) -> Result<Self, String> {
        let (orders, inbox) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("telegram-call".into())
            .spawn(move || {
                let mut report = Report::default();
                let ends = Ends { out: &out, news: &news };
                if let Err(error) = run(outgoing, &stun, audio, video, &ends, &inbox, &mut report) {
                    report.errors.push(error);
                    let _ = news.send(News::Lost);
                }
                report
            })
            .map_err(|error| format!("the call's thread did not start: {error}"))?;
        Ok(Self { orders, thread })
    }

    pub fn stop(self) -> Report {
        let _ = self.orders.send(Order::Stop);
        self.thread
            .join()
            .unwrap_or_else(|_| Report { errors: vec!["the call's thread fell".into()], ..Default::default() })
    }
}

/// The address of this computer on the way to `toward`. A UDP `connect` sends
/// nothing: it only asks the system which interface it would use.
fn local_ip(toward: SocketAddr) -> Result<IpAddr, String> {
    let probe = UdpSocket::bind(if toward.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })
        .and_then(|socket| socket.connect(toward).map(|()| socket))
        .and_then(|socket| socket.local_addr())
        .map_err(|error| format!("no route to the call's servers: {error}"))?;
    Ok(probe.ip())
}

/// A STUN binding request (RFC 5389), with no attributes.
fn binding_request(id: &[u8; 12]) -> [u8; 20] {
    let mut packet = [0u8; 20];
    packet[..2].copy_from_slice(&1u16.to_be_bytes());
    packet[4..8].copy_from_slice(&0x2112_A442u32.to_be_bytes());
    packet[8..].copy_from_slice(id);
    packet
}

/// The address a STUN server saw, from its success answer to `id`.
fn mapped_address(packet: &[u8], id: &[u8; 12]) -> Option<SocketAddr> {
    if packet.len() < 20 || packet[..2] != [0x01, 0x01] || packet[8..20] != id[..] {
        return None;
    }
    let mut at = 20;
    let mut plain = None;
    while at + 4 <= packet.len() {
        let kind = u16::from_be_bytes([packet[at], packet[at + 1]]);
        let length = usize::from(u16::from_be_bytes([packet[at + 2], packet[at + 3]]));
        let value = packet.get(at + 4..at + 4 + length)?;
        if value.len() >= 8 && value[1] == 1 {
            let port = u16::from_be_bytes([value[2], value[3]]);
            let ip = [value[4], value[5], value[6], value[7]];
            match kind {
                0x0020 => {
                    let port = port ^ 0x2112;
                    let magic = 0x2112_A442u32.to_be_bytes();
                    let ip = [ip[0] ^ magic[0], ip[1] ^ magic[1], ip[2] ^ magic[2], ip[3] ^ magic[3]];
                    return Some(SocketAddr::from((ip, port)));
                }
                0x0001 => plain = Some(SocketAddr::from((ip, port))),
                _ => {}
            }
        }
        at += 4 + length.div_ceil(4) * 4;
    }
    plain
}

/// Asks the STUN servers of the call where this socket is seen from outside.
fn reflexive(socket: &UdpSocket, stun: &[SocketAddr]) -> Option<SocketAddr> {
    let mut id = [0u8; 12];
    getrandom::fill(&mut id).ok()?;
    let request = binding_request(&id);
    for server in stun.iter().filter(|server| server.is_ipv4()).take(3) {
        let _ = socket.send_to(&request, server);
    }
    let deadline = Instant::now() + STUN_WAIT;
    let mut buffer = [0u8; 1500];
    while let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()) {
        socket.set_read_timeout(Some(left)).ok()?;
        match socket.recv_from(&mut buffer) {
            Ok((size, from)) if stun.contains(&from) => {
                if let Some(address) = mapped_address(&buffer[..size], &id) {
                    return Some(address);
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    None
}

/// A candidate line of the other side, as libwebrtc writes it. Host names (mDNS,
/// reflector tags) and TCP are not for this side: `None`.
fn remote_candidate(line: &str) -> Option<Candidate> {
    let line = line.trim().trim_start_matches("a=");
    let candidate = Candidate::from_sdp_string(line).ok()?;
    (candidate.proto() == Protocol::Udp).then_some(candidate)
}

/// The shape of a session description, with no addresses, keys or fingerprints:
/// for each media line its kind, direction, codecs (H.264 and H.265 with their
/// profile and packetization), how many SSRCs it announces and whether it
/// carries the MID header extension. What the log may say of an offer.
pub fn sdp_outline(sdp: &str) -> String {
    let mut sections: Vec<Section> = Vec::new();
    for line in sdp.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("m=") {
            let mut parts = rest.split(' ');
            sections.push(Section {
                kind: parts.next().unwrap_or("?").to_owned(),
                rejected: parts.next() == Some("0"),
                direction: "sendrecv".into(),
                ..Section::default()
            });
            continue;
        }
        let Some(section) = sections.last_mut() else { continue };
        if let Some(direction) =
            ["sendrecv", "sendonly", "recvonly", "inactive"].iter().find(|d| line == format!("a={d}"))
        {
            section.direction = (*direction).to_owned();
        } else if let Some(rest) = line.strip_prefix("a=rtpmap:") {
            let mut parts = rest.splitn(2, ' ');
            let pt = parts.next().unwrap_or("").to_owned();
            let name = parts.next().unwrap_or("").split('/').next().unwrap_or("").to_owned();
            if !matches!(name.to_ascii_lowercase().as_str(), "rtx" | "red" | "ulpfec" | "flexfec-03") {
                section.codecs.push((pt, name));
            }
        } else if let Some(rest) = line.strip_prefix("a=fmtp:") {
            section.fmtp.push(rest.to_owned());
        } else if line.starts_with("a=ssrc:") && line.contains(" cname:") {
            section.ssrcs += 1;
        } else if line.starts_with("a=extmap:") && line.ends_with("urn:ietf:params:rtp-hdrext:sdes:mid") {
            section.mid_ext = true;
        }
    }
    sections.iter().map(Section::outline).collect::<Vec<_>>().join(" | ")
}

#[derive(Default)]
struct Section {
    kind: String,
    rejected: bool,
    direction: String,
    codecs: Vec<(String, String)>,
    fmtp: Vec<String>,
    ssrcs: usize,
    mid_ext: bool,
}

impl Section {
    fn outline(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for (pt, name) in &self.codecs {
            let detail = self
                .fmtp
                .iter()
                .find(|line| line.starts_with(&format!("{pt} ")))
                .filter(|_| name.eq_ignore_ascii_case("H264") || name.eq_ignore_ascii_case("H265"))
                .map(|line| {
                    line.split([' ', ';'])
                        .filter(|part| part.starts_with("profile-level-id=") || part.starts_with("packetization-mode="))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .filter(|detail| !detail.is_empty())
                .map(|detail| format!("({detail})"))
                .unwrap_or_default();
            let label = format!("{name}{detail}");
            if !names.contains(&label) {
                names.push(label);
            }
        }
        format!(
            "{}{} {} [{}] ssrc={}{}",
            self.kind,
            if self.rejected { " rejected" } else { "" },
            self.direction,
            names.join(" "),
            self.ssrcs,
            if self.mid_ext { " mid-ext" } else { "" }
        )
    }
}

/// Whether an encoded picture of the other side stands alone.
fn stands_alone(format: VideoFormat, data: &[u8]) -> bool {
    match format {
        VideoFormat::H264 => data.windows(4).any(|bytes| bytes[..3] == [0, 0, 1] && matches!(bytes[3] & 0x1F, 5 | 7)),
        // The lowest bit of a VP8 frame's first byte is 0 on a key frame.
        VideoFormat::Vp8 => data.first().is_some_and(|first| first & 1 == 0),
    }
}

fn format_of(codec: Codec) -> Option<VideoFormat> {
    match codec {
        Codec::H264 => Some(VideoFormat::H264),
        Codec::Vp8 => Some(VideoFormat::Vp8),
        _ => None,
    }
}

/// Where the thread's words go: the signaling, and the call.
struct Ends<'a> {
    out: &'a UnboundedSender<String>,
    news: &'a UnboundedSender<News>,
}

struct Call<'a> {
    rtc: Rtc,
    socket: UdpSocket,
    host: SocketAddr,
    ends: &'a Ends<'a>,
    pending: Option<SdpPendingOffer>,
    audio_mid: Option<Mid>,
    video_mid: Option<Mid>,
    /// DTLS came up once.
    up: bool,
    /// ICE is connected now.
    connected: bool,
    /// Since when the connection is broken (or not yet made).
    broken_since: Option<Instant>,
    lost: bool,
    started: Instant,
    encoder: opus::Encoder,
    decoder: opus::Decoder,
    /// Opus packets of the microphone waiting to be written, one mutation each.
    outgoing_packets: VecDeque<Vec<u8>>,
    ticks: u64,
    heard: Vec<i16>,
    audio: CallAudio,
    video: Option<CallVideo>,
    /// The codec this side sends its pictures in, once the other side's answer says.
    sending: Option<(VideoFormat, PayloadParams)>,
    channel: Option<ChannelId>,
    /// Messages of the other side that came on the data channel, applied one
    /// mutation at a time like those of the signaling.
    from_channel: VecDeque<Value>,
    /// Pictures of the camera were dropped while not connected.
    camera_waited: bool,
    muted: bool,
    camera_on: bool,
}

impl Call<'_> {
    fn elapsed(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    fn send(&self, message: Value) {
        let _ = self.ends.out.send(message.to_string());
    }

    /// Takes everything the session has to give until it only has a deadline.
    fn drain(&mut self, report: &mut Report) -> Result<Instant, String> {
        loop {
            match self.rtc.poll_output().map_err(|error| format!("session: {error}"))? {
                Output::Timeout(when) => return Ok(when),
                Output::Transmit(transmit) => {
                    report.packets_out += 1;
                    let _ = self.socket.send_to(&transmit.contents, transmit.destination);
                }
                Output::Event(event) => self.event(event, report),
            }
        }
    }

    fn event(&mut self, event: Event, report: &mut Report) {
        match event {
            Event::Connected => {
                self.up = true;
                self.connected = true;
                self.broken_since = None;
                report.connected_after = Some(self.elapsed());
                let _ = self.ends.news.send(News::Connected);
            }
            Event::IceConnectionStateChange(state) => {
                tracing::debug!(?state, after = self.elapsed(), "Telegram call: ICE");
                match state {
                    IceConnectionState::Disconnected => {
                        self.connected = false;
                        self.broken_since.get_or_insert_with(Instant::now);
                    }
                    IceConnectionState::Connected | IceConnectionState::Completed if self.up => {
                        self.connected = true;
                        self.broken_since = None;
                    }
                    _ => {}
                }
            }
            Event::MediaAdded(added) => {
                if added.kind == MediaKind::Audio && self.audio_mid.is_none() {
                    self.audio_mid = Some(added.mid);
                }
                if added.kind == MediaKind::Video && self.video_mid.is_none() {
                    self.video_mid = Some(added.mid);
                }
            }
            Event::MediaData(data) if data.params.spec().codec != Codec::Opus => {
                let Some(format) = format_of(data.params.spec().codec) else { return };
                report.video_in += 1;
                report.video_format_in.get_or_insert(format);
                let turns = match data.ext_vals.video_orientation {
                    Some(VideoOrientation::Deg90) => 1,
                    Some(VideoOrientation::Deg180) => 2,
                    Some(VideoOrientation::Deg270) => 3,
                    _ => 0,
                };
                if let Some(video) = &self.video {
                    let whole = stands_alone(format, &data.data);
                    let unit = VideoUnit { data: data.data.to_vec(), format, whole, turns, from: None };
                    let _ = video.screen.try_send(unit);
                }
            }
            Event::KeyframeRequest(_) => {
                if let Some(video) = &self.video {
                    let _ = video.refresh.try_send(());
                }
            }
            Event::MediaData(data) => {
                if Some(data.mid) != self.audio_mid {
                    return;
                }
                report.opus_in += 1;
                let mut samples = [0i16; CALL_FRAME * 2];
                match self.decoder.decode(&data.data, &mut samples, false) {
                    Ok(count) => {
                        for &sample in &samples[..count] {
                            self.heard.push(sample);
                            if self.heard.len() == CALL_FRAME {
                                let frame = std::mem::replace(&mut self.heard, Vec::with_capacity(CALL_FRAME));
                                let _ = self.audio.speaker.try_send(frame);
                            }
                        }
                    }
                    Err(error) => report.errors.push(format!("opus in: {error}")),
                }
            }
            Event::ChannelOpen(id, _) => {
                report.channel_open_after = Some(self.elapsed());
                self.channel = Some(id);
                self.tell_media_state(report);
            }
            Event::ChannelData(data) => {
                let Ok(value) = serde_json::from_slice::<Value>(&data.data) else { return };
                match value.get("@type").and_then(Value::as_str) {
                    Some("MediaState") => {
                        let video = value.get("videoState").and_then(Value::as_str).unwrap_or("?").to_owned();
                        report.their_video_state = Some(video);
                    }
                    Some("offer" | "answer" | "candidate") => self.from_channel.push_back(value),
                    _ => {}
                }
            }
            Event::MediaIngressStats(stats) => {
                let kind = if Some(stats.mid) == self.audio_mid {
                    "voice"
                } else if Some(stats.mid) == self.video_mid {
                    "video"
                } else {
                    "other"
                };
                report.rtp_in.insert(kind, (stats.packets, stats.bytes));
            }
            _ => {}
        }
    }

    /// What the official apps read to show (or not) this side's video and the
    /// "muted" sign: sent when the data channel opens, and again on each change.
    fn tell_media_state(&mut self, report: &mut Report) {
        let Some(id) = self.channel else { return };
        let video = if self.video.is_some() && self.camera_on { "active" } else { "inactive" };
        let state = json!({
            "@type": "MediaState",
            "muted": self.muted,
            "lowBattery": false,
            "videoState": video,
            "videoRotation": 0,
            "screencastState": "inactive",
        });
        let accepted = self.rtc.channel(id).map(|mut channel| channel.write(false, state.to_string().as_bytes()));
        if !matches!(accepted, Some(Ok(true))) {
            report.errors.push("the media state was not taken by the data channel".into());
        }
    }

    fn offer(&mut self) -> Result<(), String> {
        let mut change = self.rtc.sdp_api();
        let mid = change.add_media(MediaKind::Audio, Direction::SendRecv, Some("0".into()), Some("0".into()), None);
        if self.video.is_some() {
            self.video_mid =
                Some(change.add_media(MediaKind::Video, Direction::SendRecv, Some("0".into()), Some("1".into()), None));
        }
        change.add_channel("data".into());
        let (offer, pending) = change.apply().ok_or("nothing to offer")?;
        self.audio_mid = Some(mid);
        self.pending = Some(pending);
        let sdp = offer.to_sdp_string();
        tracing::debug!(outline = %sdp_outline(&sdp), "Telegram call: offer sent");
        self.send(json!({ "@type": "offer", "sdp": sdp }));
        Ok(())
    }

    fn remote(&mut self, message: &Value) -> Result<(), String> {
        let kind = message.get("@type").and_then(Value::as_str).unwrap_or("");
        let sdp = message.get("sdp").and_then(Value::as_str).unwrap_or("");
        if kind == "offer" || kind == "answer" {
            tracing::debug!(kind, outline = %sdp_outline(sdp), "Telegram call: description of the other side");
        }
        match kind {
            "offer" => {
                let offer = SdpOffer::from_sdp_string(sdp).map_err(|error| format!("an unreadable offer: {error}"))?;
                // A side that placed the call yields to the other's offer, as the
                // official clients do.
                self.pending = None;
                let answer =
                    self.rtc.sdp_api().accept_offer(offer).map_err(|error| format!("an offer refused: {error}"))?;
                self.sending = None;
                self.send(json!({ "@type": "answer", "sdp": answer.to_sdp_string() }));
            }
            "answer" => {
                let Some(pending) = self.pending.take() else { return Ok(()) };
                let answer =
                    SdpAnswer::from_sdp_string(sdp).map_err(|error| format!("an unreadable answer: {error}"))?;
                self.rtc
                    .sdp_api()
                    .accept_answer(pending, answer)
                    .map_err(|error| format!("an answer refused: {error}"))?;
                self.sending = None;
            }
            "candidate" => {
                if let Some(candidate) = remote_candidate(sdp) {
                    self.rtc.add_remote_candidate(candidate);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Writes one Opus packet of the microphone. False when there is none or the
    /// session is not ready for it.
    fn speak(&mut self, report: &mut Report) -> bool {
        let (Some(mid), true) = (self.audio_mid, self.connected) else { return false };
        let Some(packet) = self.outgoing_packets.pop_front() else { return false };
        let Some(writer) = self.rtc.writer(mid) else { return false };
        let Some(pt) = writer.payload_params().find(|params| params.spec().codec == Codec::Opus).map(|p| p.pt()) else {
            return false;
        };
        let time = MediaTime::new(self.ticks, Frequency::FORTY_EIGHT_KHZ);
        self.ticks += TICKS;
        match writer.write(pt, Instant::now(), time, packet) {
            Ok(()) => report.opus_out += 1,
            Err(error) => report.errors.push(format!("voice out: {error}")),
        }
        true
    }

    /// The codec this side's pictures go in: H.264 when the other side took it,
    /// VP8 when only that, among what the camera can do. The camera is told the
    /// first time.
    fn video_codec(&mut self) -> Option<(VideoFormat, PayloadParams)> {
        if let Some(sending) = self.sending {
            return Some(sending);
        }
        let mid = self.video_mid?;
        let formats = self.video.as_ref()?.formats.clone();
        let writer = self.rtc.writer(mid)?;
        let params: Vec<PayloadParams> = writer.payload_params().copied().collect();
        let chosen = [VideoFormat::H264, VideoFormat::Vp8]
            .into_iter()
            .filter(|format| formats.contains(format))
            .find_map(|format| {
                params.iter().find(|params| format_of(params.spec().codec) == Some(format)).map(|p| (format, *p))
            })?;
        if let Some(video) = &self.video
            && chosen.0 != VideoFormat::H264
        {
            let _ = video.encode_as.try_send(chosen.0);
        }
        self.sending = Some(chosen);
        Some(chosen)
    }

    /// Writes one encoded picture of the camera. False when there is none.
    fn show(&mut self, report: &mut Report) -> bool {
        let Some(unit) = self.video.as_ref().and_then(|video| video.camera.try_recv().ok()) else { return false };
        // Before the connection there is nobody to show it to: the picture goes,
        // and the first one after it is asked whole.
        if !self.connected || self.video_mid.is_none() {
            self.camera_waited = true;
            return true;
        }
        let chosen = self.video_codec();
        if std::mem::take(&mut self.camera_waited)
            && let Some(video) = &self.video
        {
            let _ = video.refresh.try_send(());
        }
        // No codec in common, or the camera not switched over yet.
        let Some((format, params)) = chosen.filter(|(format, _)| *format == unit.format) else { return true };
        if !self.camera_on {
            return true;
        }
        report.video_format_out.get_or_insert(format);
        let ticks = (self.started.elapsed().as_secs_f64() * 90_000.0) as u64;
        let (Some(mid), true) = (self.video_mid, self.connected) else { return true };
        let Some(writer) = self.rtc.writer(mid) else { return true };
        match writer.write(params.pt(), Instant::now(), MediaTime::new(ticks, Frequency::NINETY_KHZ), unit.data) {
            Ok(()) => report.video_out += 1,
            Err(error) => report.errors.push(format!("video out: {error}")),
        }
        true
    }

    /// Asks the other side for a whole picture, when the decoder needs one.
    fn ask_whole_picture(&mut self) -> bool {
        let Some(mid) = self.video_mid else { return false };
        if !self.video.as_ref().is_some_and(|video| video.ask.try_recv().is_ok()) {
            return false;
        }
        if let Some(mut writer) = self.rtc.writer(mid) {
            let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
        }
        true
    }

    /// Encodes a frame of the microphone into three packets of 20 ms.
    fn hear_microphone(&mut self, frame: &[i16], report: &mut Report) {
        for chunk in frame.chunks(PACKET) {
            let mut packet = vec![0u8; 400];
            match self.encoder.encode(chunk, &mut packet) {
                Ok(size) => {
                    packet.truncate(size);
                    self.outgoing_packets.push_back(packet);
                }
                Err(error) => report.errors.push(format!("opus out: {error}")),
            }
        }
        // Sound that waits more than 200 ms is no use any more.
        while self.outgoing_packets.len() > 10 {
            self.outgoing_packets.pop_front();
        }
    }

    /// Tells the call once when the connection did not come, or broke for good.
    fn watch_connection(&mut self) {
        if self.lost {
            return;
        }
        let gone = match self.broken_since {
            Some(since) => since.elapsed() > BROKEN_FOR,
            None => !self.up && self.started.elapsed() > FIRST_CONNECT,
        };
        if gone {
            self.lost = true;
            let _ = self.ends.news.send(News::Lost);
        }
    }
}

fn run(
    outgoing: bool,
    stun: &[SocketAddr],
    audio: CallAudio,
    video: Option<CallVideo>,
    ends: &Ends<'_>,
    inbox: &mpsc::Receiver<Order>,
    report: &mut Report,
) -> Result<(), String> {
    let started = Instant::now();
    // The route is asked toward the call's own servers; without them, toward one
    // of Telegram's datacenters. Nobody else is ever contacted.
    let toward = stun.first().copied().unwrap_or_else(|| SocketAddr::from(([149, 154, 167, 50], 443)));
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|error| format!("UDP socket: {error}"))?;
    let host = SocketAddr::new(local_ip(toward)?, socket.local_addr().map_err(|error| error.to_string())?.port());

    let formats = video.as_ref().map(|video| video.formats.clone()).unwrap_or_default();
    let mut rtc = RtcConfig::new()
        .clear_codecs()
        .enable_opus(true, false)
        .enable_h264(formats.contains(&VideoFormat::H264))
        .enable_vp8(formats.contains(&VideoFormat::Vp8))
        .set_stats_interval(Some(Duration::from_secs(5)))
        .build(started);
    rtc.add_local_candidate(Candidate::host(host, "udp").map_err(|error| format!("local candidate: {error}"))?);
    if let Some(seen) = reflexive(&socket, stun)
        && seen != host
        && let Ok(candidate) = Candidate::server_reflexive(seen, host, "udp")
    {
        rtc.add_local_candidate(candidate);
    }

    let mut call = Call {
        rtc,
        socket,
        host,
        ends,
        pending: None,
        audio_mid: None,
        video_mid: None,
        up: false,
        connected: false,
        broken_since: None,
        lost: false,
        started,
        encoder: opus::Encoder::new(CALL_RATE, opus::Channels::Mono, opus::Application::Voip)
            .map_err(|error| format!("opus: {error}"))?,
        decoder: opus::Decoder::new(CALL_RATE, opus::Channels::Mono).map_err(|error| format!("opus: {error}"))?,
        outgoing_packets: VecDeque::new(),
        ticks: 0,
        heard: Vec::with_capacity(CALL_FRAME),
        audio,
        video,
        sending: None,
        channel: None,
        from_channel: VecDeque::new(),
        camera_waited: false,
        muted: false,
        camera_on: true,
    };
    if outgoing {
        call.offer()?;
    }

    let mut buffer = vec![0u8; 2000];
    loop {
        let deadline = call.drain(report)?;
        call.watch_connection();
        // One mutation of the session, then everything it gives is taken again.
        match inbox.try_recv() {
            Ok(Order::Stop) | Err(mpsc::TryRecvError::Disconnected) => break,
            Ok(Order::Remote(message)) => {
                if let Err(error) = call.remote(&message) {
                    report.errors.push(error);
                }
                continue;
            }
            Ok(Order::Mute(muted)) => {
                call.muted = muted;
                call.outgoing_packets.clear();
                call.tell_media_state(report);
                continue;
            }
            Ok(Order::Camera(on)) => {
                call.camera_on = on;
                call.tell_media_state(report);
                if on && let Some(video) = &call.video {
                    let _ = video.refresh.try_send(());
                }
                continue;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if let Some(message) = call.from_channel.pop_front() {
            if let Err(error) = call.remote(&message) {
                report.errors.push(error);
            }
            continue;
        }
        if call.speak(report) || call.show(report) || call.ask_whole_picture() {
            continue;
        }
        if let Ok(frame) = call.audio.mic.try_recv() {
            if call.connected && !call.muted {
                call.hear_microphone(&frame, report);
            }
            continue;
        }
        let now = Instant::now();
        let wait = deadline.saturating_duration_since(now).clamp(Duration::from_millis(1), Duration::from_millis(5));
        call.socket.set_read_timeout(Some(wait)).map_err(|error| error.to_string())?;
        buffer.resize(2000, 0);
        let input = match call.socket.recv_from(&mut buffer) {
            Ok((size, source)) => {
                report.packets_in += 1;
                let Ok(contents) = buffer[..size].try_into() else { continue };
                Input::Receive(
                    Instant::now(),
                    Receive { proto: Protocol::Udp, source, destination: call.host, contents },
                )
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Input::Timeout(Instant::now())
            }
            // Windows tells of an ICMP "port unreachable" on the next receive: a
            // candidate that is not there, not a broken socket.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => continue,
            Err(error) => return Err(format!("socket: {error}")),
        };
        if let Err(error) = call.rtc.handle_input(input) {
            report.errors.push(format!("input: {error}"));
        }
    }
    call.rtc.disconnect();
    Ok(())
}

#[cfg(test)]
mod tests {
    use zapspace_wa::CameraUnit;
    use zeroize::Zeroizing;

    use super::*;
    use crate::call::dh::SIZE;
    use crate::call::signal::Signaling;

    #[test]
    fn the_mapped_address_is_read_from_a_stun_answer() {
        let id = [9u8; 12];
        let mut answer = vec![0x01, 0x01, 0, 12];
        answer.extend_from_slice(&0x2112_A442u32.to_be_bytes());
        answer.extend_from_slice(&id);
        // XOR-MAPPED-ADDRESS of 203.0.113.7:40000.
        let port = 40000u16 ^ 0x2112;
        let magic = 0x2112_A442u32.to_be_bytes();
        let ip = [203 ^ magic[0], magic[1], 113 ^ magic[2], 7 ^ magic[3]];
        answer.extend_from_slice(&[0x00, 0x20, 0, 8, 0, 1]);
        answer.extend_from_slice(&port.to_be_bytes());
        answer.extend_from_slice(&ip);
        assert_eq!(mapped_address(&answer, &id), Some(SocketAddr::from(([203, 0, 113, 7], 40000))));
        assert_eq!(mapped_address(&answer, &[0; 12]), None, "someone else's answer");
    }

    #[test]
    fn candidates_of_libwebrtc_are_read_and_host_names_left_out() {
        assert!(remote_candidate("candidate:1 1 udp 2122260223 192.0.2.10 50000 typ host generation 0").is_some());
        let relay = remote_candidate(
            "a=candidate:2 1 udp 41885439 198.51.100.4 3478 typ relay raddr 0.0.0.0 rport 0 generation 0",
        );
        assert!(relay.is_some());
        assert!(remote_candidate("candidate:3 1 udp 2122260223 abcd.local 50000 typ host").is_none());
        assert!(remote_candidate("candidate:4 1 tcp 1518280447 192.0.2.10 9 typ host tcptype active").is_none());
    }

    #[test]
    fn the_outline_keeps_the_shape_and_drops_addresses() {
        let sdp = "v=0\r\no=- 1 2 IN IP4 192.0.2.7\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\nc=IN IP4 192.0.2.7\r\n\
                   a=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=sendrecv\r\na=rtpmap:111 opus/48000/2\r\n\
                   a=ssrc:1 cname:x\r\na=ssrc:1 msid:0 0\r\nm=video 0 UDP/TLS/RTP/SAVPF 96 97\r\na=recvonly\r\n\
                   a=rtpmap:96 H264/90000\r\n\
                   a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f\r\n\
                   a=rtpmap:97 rtx/90000\r\na=fingerprint:sha-256 AA:BB\r\n";
        let outline = sdp_outline(sdp);
        assert_eq!(
            outline,
            "audio sendrecv [opus] ssrc=1 mid-ext | video rejected recvonly \
             [H264(packetization-mode=1,profile-level-id=42e01f)] ssrc=0"
        );
        assert!(!outline.contains("192.0.2"));
    }

    #[test]
    fn whole_pictures_are_told_apart_in_both_codecs() {
        assert!(stands_alone(VideoFormat::H264, &[0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x65, 2]));
        assert!(!stands_alone(VideoFormat::H264, &[0, 0, 0, 1, 0x41, 1]));
        assert!(stands_alone(VideoFormat::Vp8, &[0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a]));
        assert!(!stands_alone(VideoFormat::Vp8, &[0x11, 0x02, 0x00]));
    }

    /// The two ends of a call on this computer, through the encrypted framing.
    struct Pair {
        a: Media,
        b: Media,
        sig_a: Signaling,
        sig_b: Signaling,
        out_a: tokio::sync::mpsc::UnboundedReceiver<String>,
        out_b: tokio::sync::mpsc::UnboundedReceiver<String>,
        news_a: tokio::sync::mpsc::UnboundedReceiver<News>,
    }

    impl Pair {
        fn start(audio: (CallAudio, CallAudio), video: (Option<CallVideo>, Option<CallVideo>)) -> Self {
            let key = Zeroizing::new([5u8; SIZE]);
            let loopback = vec![SocketAddr::from(([127, 0, 0, 1], 9))];
            let (out_a_in, out_a) = tokio::sync::mpsc::unbounded_channel();
            let (out_b_in, out_b) = tokio::sync::mpsc::unbounded_channel();
            let (news_a_in, news_a) = tokio::sync::mpsc::unbounded_channel();
            let (news_b_in, _) = tokio::sync::mpsc::unbounded_channel();
            let a = Media::start(true, loopback.clone(), audio.0, video.0, out_a_in, news_a_in).unwrap();
            let b = Media::start(false, loopback, audio.1, video.1, out_b_in, news_b_in).unwrap();
            Self {
                a,
                b,
                sig_a: Signaling::new(key.clone(), true),
                sig_b: Signaling::new(key, false),
                out_a,
                out_b,
                news_a,
            }
        }

        /// Carries what each side said to the other, as the server does.
        fn carry(&mut self) {
            let now = Instant::now();
            while let Ok(text) = self.out_a.try_recv() {
                let packet = self.sig_a.send(text.as_bytes(), now).unwrap();
                for message in self.sig_b.receive(&packet).unwrap() {
                    self.b.orders.send(Order::Remote(serde_json::from_slice(&message).unwrap())).unwrap();
                }
            }
            while let Ok(text) = self.out_b.try_recv() {
                let packet = self.sig_b.send(text.as_bytes(), now).unwrap();
                for message in self.sig_a.receive(&packet).unwrap() {
                    self.a.orders.send(Order::Remote(serde_json::from_slice(&message).unwrap())).unwrap();
                }
            }
            if let Some(packet) = self.sig_b.service(now).unwrap() {
                self.sig_a.receive(&packet).unwrap();
            }
            if let Some(packet) = self.sig_a.service(now).unwrap() {
                self.sig_b.receive(&packet).unwrap();
            }
        }
    }

    fn sound() -> (async_channel::Sender<Vec<i16>>, async_channel::Receiver<Vec<i16>>, CallAudio) {
        let (mic_in, mic) = async_channel::bounded(4);
        let (speaker, heard) = async_channel::bounded(64);
        (mic_in, heard, CallAudio { mic, speaker })
    }

    #[test]
    fn two_ends_on_this_computer_hear_each_other() {
        let (mic_a, heard_a, audio_a) = sound();
        let (mic_b, heard_b, audio_b) = sound();
        let mut pair = Pair::start((audio_a, audio_b), (None, None));
        let tone: Vec<i16> = (0..CALL_FRAME).map(|i| ((i as f32 * 0.2).sin() * 8000.0) as i16).collect();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && (heard_a.len() < 3 || heard_b.len() < 3) {
            pair.carry();
            let _ = mic_a.try_send(tone.clone());
            let _ = mic_b.try_send(tone.clone());
            std::thread::sleep(Duration::from_millis(60));
        }
        assert_eq!(pair.news_a.try_recv(), Ok(News::Connected));
        let waiting = pair.sig_a.waiting();
        let (report_a, report_b) = (pair.a.stop(), pair.b.stop());
        assert!(report_a.channel_open_after.is_some(), "{report_a:?}");
        assert!(heard_a.len() >= 3 && heard_b.len() >= 3, "{report_a:?} {report_b:?}");
        assert_eq!(heard_b.try_recv().unwrap().len(), CALL_FRAME);
        assert_eq!(waiting, 0, "every signal acknowledged");
    }

    /// A camera that makes up pictures in whichever codec it is asked for.
    struct FakeCamera {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        screen: async_channel::Receiver<VideoUnit>,
    }

    impl FakeCamera {
        fn open(formats: Vec<VideoFormat>) -> (Self, CallVideo) {
            let (camera_in, camera) = async_channel::bounded::<CameraUnit>(8);
            let (screen, screen_out) = async_channel::bounded::<VideoUnit>(64);
            let (refresh, _refresh_out) = async_channel::bounded::<()>(8);
            let (_ask_in, ask) = async_channel::bounded::<()>(2);
            let (encode_as, encode_as_out) = async_channel::bounded::<VideoFormat>(2);
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (stopped, first) = (stop.clone(), formats[0]);
            std::thread::spawn(move || {
                let mut format = first;
                let mut index = 0u32;
                while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Ok(asked) = encode_as_out.try_recv() {
                        format = asked;
                    }
                    let whole = index.is_multiple_of(10);
                    let data = match (format, whole) {
                        (VideoFormat::H264, true) => {
                            vec![0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce, 0, 0, 0, 1, 0x65, 0x88, 1, 2]
                        }
                        (VideoFormat::H264, false) => vec![0, 0, 0, 1, 0x41, 0x9a, 3, 4],
                        (VideoFormat::Vp8, true) => {
                            vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x80, 0x02, 0xe0, 0x01, 5, 6]
                        }
                        (VideoFormat::Vp8, false) => vec![0x11, 0x02, 0x00, 7, 8],
                    };
                    let _ = camera_in.try_send(CameraUnit { data, format, stamp: index * 3000 });
                    index += 1;
                    std::thread::sleep(Duration::from_millis(33));
                }
            });
            let video = CallVideo { camera, screen, refresh, ask, formats, encode_as };
            (Self { stop, screen: screen_out }, video)
        }
    }

    impl Drop for FakeCamera {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Pictures both ways, in the codec the two sides have in common.
    fn see_each_other(formats_b: Vec<VideoFormat>, expected: VideoFormat) {
        let (_mic_a, _heard_a, audio_a) = sound();
        let (_mic_b, _heard_b, audio_b) = sound();
        let (camera_a, video_a) = FakeCamera::open(vec![VideoFormat::H264, VideoFormat::Vp8]);
        let (camera_b, video_b) = FakeCamera::open(formats_b);
        let mut pair = Pair::start((audio_a, audio_b), (Some(video_a), Some(video_b)));
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && (camera_a.screen.len() < 5 || camera_b.screen.len() < 5) {
            pair.carry();
            std::thread::sleep(Duration::from_millis(30));
        }
        let (report_a, report_b) = (pair.a.stop(), pair.b.stop());
        assert_eq!(report_a.video_format_out, Some(expected), "{report_a:?}");
        assert_eq!(report_b.video_format_out, Some(expected), "{report_b:?}");
        assert_eq!(report_a.their_video_state.as_deref(), Some("active"));
        let (seen_a, seen_b) = (camera_a.screen.try_recv().unwrap(), camera_b.screen.try_recv().unwrap());
        assert_eq!((seen_a.format, seen_b.format), (expected, expected));
        assert!(camera_a.screen.len() >= 4 && camera_b.screen.len() >= 4);
    }

    #[test]
    fn two_ends_see_each_other_in_h264() {
        see_each_other(vec![VideoFormat::H264, VideoFormat::Vp8], VideoFormat::H264);
    }

    /// Like a phone with no H.264 encoder: both sides fall to VP8.
    #[test]
    fn two_ends_see_each_other_in_vp8_when_one_has_no_h264() {
        see_each_other(vec![VideoFormat::Vp8], VideoFormat::Vp8);
    }
}
