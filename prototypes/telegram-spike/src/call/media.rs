//! The media of a call: one UDP socket, the WebRTC session (ICE, DTLS-SRTP,
//! the "data" channel), the voice in Opus and, in a video call, the camera in
//! H.264, on a thread of its own.
//!
//! The session takes the offers, answers and candidates of the other side as
//! the JSON messages of call version 10.0.0, and gives back its own as text
//! for the signaling to carry. Its sound is the call's sound of the program:
//! frames of 60 ms at 16 kHz in, the same out.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::format::Codec;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::VideoOrientation;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::sync::mpsc::UnboundedSender;

use super::camera::VideoEnds;
use super::sound::{CALL_FRAME, CALL_RATE, CallAudio};

/// Samples of one Opus packet at the call's rate: 20 ms.
const PACKET: usize = CALL_RATE as usize / 50;
/// The RTP clock of Opus is always 48 kHz: 960 ticks a packet.
const TICKS: u64 = 960;
/// How long the reflexive address is waited for before the offer goes.
const STUN_WAIT: Duration = Duration::from_millis(1500);

/// What the call's thread is told.
pub enum Order {
    /// A message of the other side, already decrypted and parsed.
    Remote(Value),
    Stop,
}

/// What the call's thread counted, printed when it ends.
#[derive(Default, Debug)]
pub struct Report {
    pub candidates_local: Vec<&'static str>,
    pub candidates_remote: Vec<String>,
    pub ice: Vec<(f32, String)>,
    pub connected_after: Option<f32>,
    pub channel_open_after: Option<f32>,
    pub packets_out: u64,
    pub packets_in: u64,
    pub opus_out: u64,
    pub opus_in: u64,
    pub video_out: u64,
    pub video_in: u64,
    pub keyframes_asked: u64,
    pub keyframes_requested_by_them: u64,
    pub video_codec_in: Option<String>,
    pub video_codec_out: Option<String>,
    pub their_video_state: Option<String>,
    pub channel_messages: Vec<String>,
    /// RTP that reached each media line, by kind: (packets, bytes).
    pub rtp_in: std::collections::BTreeMap<String, (u64, u64)>,
    pub errors: Vec<String>,
}

pub struct Media {
    pub orders: mpsc::Sender<Order>,
    thread: JoinHandle<Report>,
}

impl Media {
    /// Opens the socket and starts the thread. `outgoing` is the side that
    /// placed the call: it makes the offer and the data channel.
    pub fn start(
        outgoing: bool,
        stun: Vec<SocketAddr>,
        audio: CallAudio,
        video: Option<VideoEnds>,
        out: UnboundedSender<String>,
    ) -> Result<Self, String> {
        let (orders, inbox) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("chamada".into())
            .spawn(move || {
                let mut report = Report::default();
                if let Err(error) = run(outgoing, &stun, audio, video, &out, &inbox, &mut report) {
                    report.errors.push(error);
                }
                report
            })
            .map_err(|error| format!("a thread da chamada não abriu: {error}"))?;
        Ok(Self { orders, thread })
    }

    pub fn stop(self) -> Report {
        let _ = self.orders.send(Order::Stop);
        self.thread
            .join()
            .unwrap_or_else(|_| Report { errors: vec!["a thread da chamada caiu".into()], ..Default::default() })
    }
}

/// The address of this computer on the way to `toward`. A UDP `connect`
/// sends nothing: it only asks the system which interface it would use.
fn local_ip(toward: SocketAddr) -> Result<IpAddr, String> {
    let probe = UdpSocket::bind(if toward.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })
        .and_then(|socket| socket.connect(toward).map(|()| socket))
        .and_then(|socket| socket.local_addr())
        .map_err(|error| format!("sem rota até o servidor: {error}"))?;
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
    crate::keys::fill_random(&mut id).ok()?;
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

fn kind_of(candidate: &Candidate) -> String {
    format!("{:?}", candidate.kind()).to_lowercase()
}

/// A candidate line of the other side, as libwebrtc writes it. Host names
/// (mDNS, reflector tags) and TCP are not for this side: `None`.
/// The shape of a session description, with no addresses, keys or
/// fingerprints: for each media line its kind, direction, codecs (H.264 and
/// H.265 with their profile and packetization), how many SSRCs it announces
/// and whether it carries the MID header extension.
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
            if self.rejected { " RECUSADA" } else { "" },
            self.direction,
            names.join(" "),
            self.ssrcs,
            if self.mid_ext { " mid-ext" } else { "" }
        )
    }
}

fn remote_candidate(line: &str) -> Option<Candidate> {
    let line = line.trim().trim_start_matches("a=");
    let candidate = Candidate::from_sdp_string(line).ok()?;
    (candidate.proto() == Protocol::Udp).then_some(candidate)
}

struct Call<'a> {
    rtc: Rtc,
    socket: UdpSocket,
    host: SocketAddr,
    out: &'a UnboundedSender<String>,
    pending: Option<SdpPendingOffer>,
    audio_mid: Option<Mid>,
    connected: bool,
    started: Instant,
    encoder: opus::Encoder,
    decoder: opus::Decoder,
    /// Opus packets of the microphone waiting to be written, one mutation each.
    outgoing_packets: VecDeque<Vec<u8>>,
    ticks: u64,
    heard: Vec<i16>,
    audio: CallAudio,
    video: Option<VideoEnds>,
    video_mid: Option<Mid>,
    channel: Option<ChannelId>,
    /// Messages of the other side that came on the data channel, applied
    /// one mutation at a time like those of the signaling.
    from_channel: VecDeque<Value>,
    /// Pictures of the camera were dropped while not connected.
    camera_waited: bool,
}

impl Call<'_> {
    fn elapsed(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    fn send(&self, message: Value) {
        let _ = self.out.send(message.to_string());
    }

    /// Takes everything the session has to give until it only has a deadline.
    fn drain(&mut self, report: &mut Report) -> Result<Instant, String> {
        loop {
            match self.rtc.poll_output().map_err(|error| format!("sessão: {error}"))? {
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
                self.connected = true;
                report.connected_after = Some(self.elapsed());
                println!("  +{:.1}s conectado (DTLS pronto)", self.elapsed());
            }
            Event::IceConnectionStateChange(state) => {
                let name = format!("{state:?}");
                println!("  +{:.1}s ICE {name}", self.elapsed());
                report.ice.push((self.elapsed(), name));
                if state == IceConnectionState::Disconnected {
                    self.connected = false;
                }
            }
            Event::MediaAdded(added) => {
                println!("  +{:.1}s mídia {:?} {:?} mid={}", self.elapsed(), added.kind, added.direction, added.mid);
                if added.kind == MediaKind::Audio && self.audio_mid.is_none() {
                    self.audio_mid = Some(added.mid);
                }
                if added.kind == MediaKind::Video && self.video_mid.is_none() {
                    self.video_mid = Some(added.mid);
                }
            }
            Event::MediaData(data) if data.params.spec().codec != Codec::Opus => {
                let codec = format!("{:?}", data.params.spec().codec);
                report.video_in += 1;
                if report.video_in == 1 {
                    println!("  +{:.1}s primeira imagem do outro lado ({codec})", self.elapsed());
                    report.video_codec_in = Some(codec);
                }
                let turns = match data.ext_vals.video_orientation {
                    Some(VideoOrientation::Deg90) => 1,
                    Some(VideoOrientation::Deg180) => 2,
                    Some(VideoOrientation::Deg270) => 3,
                    _ => 0,
                };
                if let Some(video) = &self.video {
                    match data.params.spec().codec {
                        Codec::H264 => drop(video.screen.try_send((data.data.to_vec(), turns))),
                        Codec::Vp8 => drop(video.vp8_screen.try_send((data.data.to_vec(), turns))),
                        _ => {}
                    }
                }
            }
            Event::KeyframeRequest(_) => {
                report.keyframes_requested_by_them += 1;
                if let Some(video) = &self.video {
                    let _ = video.refresh.try_send(());
                    video.vp8_key.store(true, Ordering::Relaxed);
                }
            }
            Event::MediaData(data) => {
                if Some(data.mid) != self.audio_mid {
                    return;
                }
                report.opus_in += 1;
                if report.opus_in == 1 {
                    println!("  +{:.1}s primeiro pacote de voz do outro lado", self.elapsed());
                }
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
                    Err(error) => report.errors.push(format!("opus (entrada): {error}")),
                }
            }
            Event::ChannelOpen(id, label) => {
                report.channel_open_after = Some(self.elapsed());
                println!("  +{:.1}s canal de dados aberto ({label})", self.elapsed());
                self.channel = Some(id);
                self.tell_media_state(report);
            }
            Event::ChannelData(data) => {
                // Only the kind and the video state: the rest stays out of the report.
                let value = serde_json::from_slice::<Value>(&data.data).ok();
                let kind = value
                    .as_ref()
                    .and_then(|value| value.get("@type").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_else(|| format!("{} bytes", data.data.len()));
                match (kind.as_str(), value) {
                    ("MediaState", Some(value)) => {
                        let video = value.get("videoState").and_then(Value::as_str).unwrap_or("?").to_owned();
                        let muted = value.get("muted").and_then(Value::as_bool).unwrap_or(false);
                        println!("  +{:.1}s estado do outro lado: vídeo {video}, mudo {muted}", self.elapsed());
                        report.their_video_state = Some(video);
                    }
                    ("offer" | "answer" | "candidate", Some(value)) => self.from_channel.push_back(value),
                    _ => println!("  +{:.1}s canal de dados: {kind}", self.elapsed()),
                }
                report.channel_messages.push(kind);
            }
            Event::ChannelClose(_) => println!("  +{:.1}s canal de dados fechado", self.elapsed()),
            Event::MediaIngressStats(stats) => {
                let kind = if Some(stats.mid) == self.audio_mid {
                    "voz".to_owned()
                } else if Some(stats.mid) == self.video_mid {
                    "vídeo".to_owned()
                } else {
                    format!("mid {}", stats.mid)
                };
                report.rtp_in.insert(kind, (stats.packets, stats.bytes));
            }
            _ => {}
        }
    }

    /// What the official apps read to show (or not) this side's video and
    /// the "muted" sign: sent once the data channel opens.
    fn tell_media_state(&mut self, report: &mut Report) {
        let Some(id) = self.channel else { return };
        let video = if self.video.is_some() { "active" } else { "inactive" };
        let state = json!({
            "@type": "MediaState",
            "muted": false,
            "lowBattery": false,
            "videoState": video,
            "videoRotation": 0,
            "screencastState": "inactive",
        });
        let accepted = self.rtc.channel(id).map(|mut channel| channel.write(false, state.to_string().as_bytes()));
        match accepted {
            Some(Ok(true)) => println!("  +{:.1}s estado enviado: vídeo {video}", self.elapsed()),
            _ => report.errors.push("o estado de mídia não foi aceito pelo canal".into()),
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
        let (offer, pending) = change.apply().ok_or("nada a oferecer")?;
        self.audio_mid = Some(mid);
        self.pending = Some(pending);
        let sdp = offer.to_sdp_string();
        println!("  +{:.1}s oferta enviada: {}", self.elapsed(), sdp_outline(&sdp));
        self.send(json!({ "@type": "offer", "sdp": sdp }));
        Ok(())
    }

    fn remote(&mut self, message: &Value, report: &mut Report) -> Result<(), String> {
        let kind = message.get("@type").and_then(Value::as_str).unwrap_or("");
        let sdp = message.get("sdp").and_then(Value::as_str).unwrap_or("");
        if kind == "offer" || kind == "answer" {
            println!("  +{:.1}s {kind} do outro lado: {}", self.elapsed(), sdp_outline(sdp));
        }
        match kind {
            "offer" => {
                let offer = SdpOffer::from_sdp_string(sdp).map_err(|error| format!("oferta ilegível: {error}"))?;
                // A side that placed the call yields to the other's offer, as
                // the official clients do.
                self.pending = None;
                let answer =
                    self.rtc.sdp_api().accept_offer(offer).map_err(|error| format!("oferta recusada: {error}"))?;
                let sdp = answer.to_sdp_string();
                println!("  +{:.1}s resposta enviada: {}", self.elapsed(), sdp_outline(&sdp));
                self.send(json!({ "@type": "answer", "sdp": sdp }));
            }
            "answer" => {
                let Some(pending) = self.pending.take() else {
                    println!("  +{:.1}s resposta sem oferta pendente: ignorada", self.elapsed());
                    return Ok(());
                };
                let answer = SdpAnswer::from_sdp_string(sdp).map_err(|error| format!("resposta ilegível: {error}"))?;
                self.rtc
                    .sdp_api()
                    .accept_answer(pending, answer)
                    .map_err(|error| format!("resposta recusada: {error}"))?;
                println!("  +{:.1}s resposta recebida", self.elapsed());
            }
            "candidate" => match remote_candidate(sdp) {
                Some(candidate) => {
                    report.candidates_remote.push(kind_of(&candidate));
                    self.rtc.add_remote_candidate(candidate);
                }
                None => report.candidates_remote.push("ignorado".into()),
            },
            other => println!("  +{:.1}s mensagem de sinalização desconhecida: {other}", self.elapsed()),
        }
        Ok(())
    }

    /// Writes one Opus packet of the microphone. False when there is none or
    /// the session is not ready for it.
    fn speak(&mut self, report: &mut Report) -> bool {
        let (Some(mid), true) = (self.audio_mid, self.connected) else { return false };
        let Some(packet) = self.outgoing_packets.pop_front() else { return false };
        let Some(writer) = self.rtc.writer(mid) else { return false };
        let Some(pt) = writer.payload_params().find(|params| params.spec().codec == Codec::Opus).map(|p| p.pt()) else {
            return false;
        };
        let time = MediaTime::new(self.ticks, str0m::media::Frequency::FORTY_EIGHT_KHZ);
        self.ticks += TICKS;
        match writer.write(pt, Instant::now(), time, packet) {
            Ok(()) => report.opus_out += 1,
            Err(error) => report.errors.push(format!("envio de voz: {error}")),
        }
        true
    }

    /// The video codec the other side took, with its payload type: H.264
    /// when it can (the helper encodes it with the system's codec), VP8
    /// otherwise.
    fn video_codec(&mut self) -> Option<(Codec, str0m::format::PayloadParams)> {
        let mid = self.video_mid.filter(|_| self.connected)?;
        let writer = self.rtc.writer(mid)?;
        let params: Vec<_> = writer.payload_params().cloned().collect();
        [Codec::H264, Codec::Vp8]
            .into_iter()
            .find_map(|codec| params.iter().find(|params| params.spec().codec == codec).map(|p| (codec, *p)))
    }

    /// Writes one encoded picture of the camera. False when there is none or
    /// the session is not ready for it.
    fn show(&mut self, report: &mut Report) -> bool {
        if self.video.is_none() {
            return false;
        }
        let connected = self.connected && self.video_mid.is_some();
        let chosen = if connected { self.video_codec() } else { None };
        let Some(video) = self.video.as_ref() else { return false };
        let unit = match chosen {
            Some((Codec::Vp8, _)) => {
                video.vp8_on.store(true, Ordering::Relaxed);
                // The helper still encodes H.264: nobody takes it.
                while video.camera.try_recv().is_ok() {}
                video.vp8_camera.try_recv().ok()
            }
            _ => video.camera.try_recv().ok(),
        };
        let Some(unit) = unit else { return false };
        // Before the connection there is nobody to show it to: the picture
        // goes, and the first one after it is asked whole.
        if !connected {
            self.camera_waited = true;
            return true;
        }
        if std::mem::take(&mut self.camera_waited) {
            let _ = video.refresh.try_send(());
            video.vp8_key.store(true, Ordering::Relaxed);
        }
        let Some((codec, params)) = chosen else {
            let refused = "o outro lado não aceitou H.264 nem VP8 (a linha de vídeo veio recusada)";
            if !report.errors.iter().any(|error| error == refused) {
                report.errors.push(refused.into());
            }
            return true;
        };
        if report.video_codec_out.is_none() {
            println!("  +{:.1}s vídeo em {codec:?}", self.elapsed());
            report.video_codec_out = Some(format!("{codec:?}"));
        }
        let ticks = (self.started.elapsed().as_secs_f64() * 90_000.0) as u64;
        let Some(mid) = self.video_mid else { return true };
        let Some(writer) = self.rtc.writer(mid) else { return true };
        let time = MediaTime::new(ticks, str0m::media::Frequency::NINETY_KHZ);
        match writer.write(params.pt(), Instant::now(), time, unit.data) {
            Ok(()) => {
                report.video_out += 1;
                if report.video_out == 1 {
                    println!("  +{:.1}s primeira imagem da câmera enviada (inteira: {})", self.elapsed(), unit.whole);
                }
            }
            Err(error) => report.errors.push(format!("envio de vídeo: {error}")),
        }
        true
    }

    /// Asks the other side for a whole picture, when the decoder needs one.
    fn ask_whole_picture(&mut self, report: &mut Report) -> bool {
        let Some(mid) = self.video_mid else { return false };
        if !self.video.as_ref().is_some_and(|video| video.ask.try_recv().is_ok()) {
            return false;
        }
        if let Some(mut writer) = self.rtc.writer(mid)
            && writer.request_keyframe(None, KeyframeRequestKind::Pli).is_ok()
        {
            report.keyframes_asked += 1;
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
                Err(error) => report.errors.push(format!("opus (saída): {error}")),
            }
        }
        // Sound that waits more than 200 ms is no use any more.
        while self.outgoing_packets.len() > 10 {
            self.outgoing_packets.pop_front();
        }
    }
}

fn run(
    outgoing: bool,
    stun: &[SocketAddr],
    audio: CallAudio,
    video: Option<VideoEnds>,
    out: &UnboundedSender<String>,
    inbox: &mpsc::Receiver<Order>,
    report: &mut Report,
) -> Result<(), String> {
    let started = Instant::now();
    // The route is asked toward the call's own servers; without them, toward
    // one of Telegram's datacenters. Nobody else is ever contacted.
    let toward = stun.first().copied().unwrap_or_else(|| SocketAddr::from(([149, 154, 167, 50], 443)));
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|error| format!("socket UDP: {error}"))?;
    let host = SocketAddr::new(local_ip(toward)?, socket.local_addr().map_err(|error| error.to_string())?.port());

    // Voice in Opus; video in H.264 (the camera helper's, and the first the
    // official apps prefer after H.265) and VP8 (the phones with no H.264
    // encoder, and Telegram Web).
    let only_vp8 = video.as_ref().is_some_and(|video| video.only_vp8);
    let mut rtc = RtcConfig::new()
        .clear_codecs()
        .enable_opus(true, false)
        .enable_h264(!only_vp8)
        .enable_vp8(true)
        .set_stats_interval(Some(Duration::from_secs(2)))
        .build(started);
    rtc.add_local_candidate(Candidate::host(host, "udp").map_err(|error| format!("candidato local: {error}"))?);
    report.candidates_local.push("host");
    if let Some(seen) = reflexive(&socket, stun)
        && seen != host
        && let Ok(candidate) = Candidate::server_reflexive(seen, host, "udp")
    {
        rtc.add_local_candidate(candidate);
        report.candidates_local.push("srflx");
    }
    println!("  candidatos locais: {}", report.candidates_local.join(", "));

    let mut call = Call {
        rtc,
        socket,
        host,
        out,
        pending: None,
        audio_mid: None,
        connected: false,
        started,
        encoder: opus::Encoder::new(CALL_RATE, opus::Channels::Mono, opus::Application::Voip)
            .map_err(|error| format!("opus: {error}"))?,
        decoder: opus::Decoder::new(CALL_RATE, opus::Channels::Mono).map_err(|error| format!("opus: {error}"))?,
        outgoing_packets: VecDeque::new(),
        ticks: 0,
        heard: Vec::with_capacity(CALL_FRAME),
        audio,
        video,
        video_mid: None,
        channel: None,
        from_channel: VecDeque::new(),
        camera_waited: false,
    };
    if outgoing {
        call.offer()?;
    }

    let mut buffer = vec![0u8; 2000];
    loop {
        let deadline = call.drain(report)?;
        // One mutation of the session, then everything it gives is taken again.
        match inbox.try_recv() {
            Ok(Order::Stop) | Err(mpsc::TryRecvError::Disconnected) => break,
            Ok(Order::Remote(message)) => {
                if let Err(error) = call.remote(&message, report) {
                    println!("  +{:.1}s {error}", call.elapsed());
                    report.errors.push(error);
                }
                continue;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if let Some(message) = call.from_channel.pop_front() {
            if let Err(error) = call.remote(&message, report) {
                report.errors.push(error);
            }
            continue;
        }
        if call.speak(report) || call.show(report) || call.ask_whole_picture(report) {
            continue;
        }
        if let Ok(frame) = call.audio.mic.try_recv() {
            if call.connected {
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
            Err(error) => return Err(format!("socket: {error}")),
        };
        if let Err(error) = call.rtc.handle_input(input) {
            report.errors.push(format!("entrada: {error}"));
        }
    }
    call.rtc.disconnect();
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn outline_keeps_shape_and_drops_addresses() {
        let sdp = "v=0\r\no=- 1 2 IN IP4 192.0.2.7\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\nc=IN IP4 192.0.2.7\r\na=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=sendrecv\r\na=rtpmap:111 opus/48000/2\r\na=ssrc:1 cname:x\r\na=ssrc:1 msid:0 0\r\nm=video 0 UDP/TLS/RTP/SAVPF 96 97\r\na=recvonly\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f\r\na=rtpmap:97 rtx/90000\r\na=fingerprint:sha-256 AA:BB\r\n";
        let outline = sdp_outline(sdp);
        assert_eq!(
            outline,
            "audio sendrecv [opus] ssrc=1 mid-ext | video RECUSADA recvonly [H264(packetization-mode=1,profile-level-id=42e01f)] ssrc=0"
        );
        assert!(!outline.contains("192.0.2"));
    }

    use super::*;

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
        let host = remote_candidate("candidate:1 1 udp 2122260223 192.0.2.10 50000 typ host generation 0").unwrap();
        assert_eq!(kind_of(&host), "host");
        let relay = remote_candidate(
            "a=candidate:2 1 udp 41885439 198.51.100.4 3478 typ relay raddr 0.0.0.0 rport 0 generation 0",
        )
        .unwrap();
        assert_eq!(kind_of(&relay), "relayed");
        assert!(remote_candidate("candidate:3 1 udp 2122260223 abcd.local 50000 typ host").is_none());
        assert!(remote_candidate("candidate:4 1 tcp 1518280447 192.0.2.10 9 typ host tcptype active").is_none());
    }

    #[test]
    fn an_offer_of_this_side_has_voice_and_the_data_channel() {
        let mut rtc = RtcConfig::new().build(Instant::now());
        rtc.add_local_candidate(Candidate::host(SocketAddr::from(([192, 0, 2, 1], 5000)), "udp").unwrap());
        let mut change = rtc.sdp_api();
        change.add_media(MediaKind::Audio, Direction::SendRecv, Some("0".into()), Some("0".into()), None);
        change.add_channel("data".into());
        let (offer, _) = change.apply().unwrap();
        let sdp = offer.to_sdp_string();
        assert!(sdp.contains("m=audio"), "{sdp}");
        assert!(sdp.contains("opus/48000/2"), "{sdp}");
        assert!(sdp.contains("m=application"), "{sdp}");
        assert!(sdp.contains("a=setup:actpass"), "{sdp}");
    }

    /// Both ends of a call on this computer: offer and answer through the
    /// encrypted framing, ICE and DTLS over loopback, voice both ways.
    #[test]
    fn two_ends_on_this_computer_hear_each_other() {
        use crate::call::wire::Wire;
        use zeroize::Zeroizing;

        let key = Zeroizing::new([5u8; crate::call::dh::SIZE]);
        let (mut wire_a, mut wire_b) = (Wire::new(key.clone(), true), Wire::new(key, false));
        let loopback = vec![SocketAddr::from(([127, 0, 0, 1], 9))];
        let ends = || {
            let (mic_in, mic) = async_channel::bounded(4);
            let (speaker, heard) = async_channel::bounded(64);
            (mic_in, heard, CallAudio { mic, speaker })
        };
        let (mic_a, heard_a, audio_a) = ends();
        let (mic_b, heard_b, audio_b) = ends();
        let (out_a, mut outbox_a) = tokio::sync::mpsc::unbounded_channel();
        let (out_b, mut outbox_b) = tokio::sync::mpsc::unbounded_channel();
        let a = Media::start(true, loopback.clone(), audio_a, None, out_a).unwrap();
        let b = Media::start(false, loopback, audio_b, None, out_b).unwrap();

        let tone: Vec<i16> = (0..CALL_FRAME).map(|i| ((i as f32 * 0.2).sin() * 8000.0) as i16).collect();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && (heard_a.len() < 3 || heard_b.len() < 3) {
            let now = Instant::now();
            // What each side says goes through the framing, as on the server.
            while let Ok(text) = outbox_a.try_recv() {
                let packet = wire_a.send(text.as_bytes(), now).unwrap();
                for message in wire_b.receive(&packet).unwrap() {
                    b.orders.send(Order::Remote(serde_json::from_slice(&message).unwrap())).unwrap();
                }
            }
            while let Ok(text) = outbox_b.try_recv() {
                let packet = wire_b.send(text.as_bytes(), now).unwrap();
                for message in wire_a.receive(&packet).unwrap() {
                    a.orders.send(Order::Remote(serde_json::from_slice(&message).unwrap())).unwrap();
                }
            }
            if let Some(packet) = wire_b.service(now).unwrap() {
                wire_a.receive(&packet).unwrap();
            }
            if let Some(packet) = wire_a.service(now).unwrap() {
                wire_b.receive(&packet).unwrap();
            }
            let _ = mic_a.try_send(tone.clone());
            let _ = mic_b.try_send(tone.clone());
            std::thread::sleep(Duration::from_millis(60));
        }
        let (report_a, report_b) = (a.stop(), b.stop());
        assert!(report_a.connected_after.is_some() && report_b.connected_after.is_some(), "{report_a:?} {report_b:?}");
        assert!(report_a.channel_open_after.is_some(), "{report_a:?}");
        assert!(heard_a.len() >= 3 && heard_b.len() >= 3, "{report_a:?} {report_b:?}");
        assert_eq!(heard_b.try_recv().unwrap().len(), CALL_FRAME);
        assert_eq!(wire_a.waiting(), 0, "every signal acknowledged");
    }

    /// A video call on this computer, with the camera helper making pictures
    /// up: H.264 both ways, the media state on the data channel, pictures
    /// decoded on each side. Skipped where the helper is not installed.
    #[test]
    fn two_ends_on_this_computer_see_each_other() {
        see_each_other(false, "H264");
    }

    /// The same with an answering side that has VP8 only, like a phone with
    /// no H.264 encoder: both sides fall to VP8.
    #[test]
    fn two_ends_see_each_other_in_vp8_when_one_has_no_h264() {
        see_each_other(true, "Vp8");
    }

    fn see_each_other(answer_only_vp8: bool, codec: &str) {
        use crate::call::camera::{self, Camera};
        use crate::call::wire::Wire;
        use zeroize::Zeroizing;

        if camera::helper().is_none() {
            eprintln!("sem o ajudante de câmera: teste pulado");
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let key = Zeroizing::new([6u8; crate::call::dh::SIZE]);
        let (mut wire_a, mut wire_b) = (Wire::new(key.clone(), true), Wire::new(key, false));
        let loopback = vec![SocketAddr::from(([127, 0, 0, 1], 9))];
        let audio = || {
            let (mic_in, mic) = async_channel::bounded(4);
            let (speaker, heard) = async_channel::bounded(64);
            ((mic_in, heard), CallAudio { mic, speaker })
        };
        let (_held_a, audio_a) = audio();
        let (_held_b, audio_b) = audio();
        let (camera_a, ends_a) = Camera::open(true, Some(folder.path().join("a")), false).unwrap();
        let (camera_b, ends_b) = Camera::open(true, Some(folder.path().join("b")), answer_only_vp8).unwrap();
        let (out_a, mut outbox_a) = tokio::sync::mpsc::unbounded_channel();
        let (out_b, mut outbox_b) = tokio::sync::mpsc::unbounded_channel();
        let a = Media::start(true, loopback.clone(), audio_a, Some(ends_a), out_a).unwrap();
        let b = Media::start(false, loopback, audio_b, Some(ends_b), out_b).unwrap();

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && (camera_a.seen().pictures < 5 || camera_b.seen().pictures < 5) {
            let now = Instant::now();
            while let Ok(text) = outbox_a.try_recv() {
                for message in wire_b.receive(&wire_a.send(text.as_bytes(), now).unwrap()).unwrap() {
                    b.orders.send(Order::Remote(serde_json::from_slice(&message).unwrap())).unwrap();
                }
            }
            while let Ok(text) = outbox_b.try_recv() {
                for message in wire_a.receive(&wire_b.send(text.as_bytes(), now).unwrap()).unwrap() {
                    a.orders.send(Order::Remote(serde_json::from_slice(&message).unwrap())).unwrap();
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (seen_a, seen_b) = (camera_a.seen(), camera_b.seen());
        let (report_a, report_b) = (a.stop(), b.stop());
        drop((camera_a, camera_b));
        println!("a: {report_a:?}\n{seen_a:?}\nb: {report_b:?}\n{seen_b:?}");
        assert!(report_a.video_out > 0 && report_b.video_out > 0);
        assert!(report_a.video_in > 0 && report_b.video_in > 0);
        assert!(seen_a.pictures >= 5 && seen_b.pictures >= 5, "pictures decoded on both sides");
        assert_eq!(report_a.their_video_state.as_deref(), Some("active"));
        assert_eq!(report_b.their_video_state.as_deref(), Some("active"));
        assert!(!seen_a.saved.is_empty() && seen_a.saved[0].is_file());
        assert_eq!(report_a.video_codec_out.as_deref(), Some(codec));
        assert_eq!(report_b.video_codec_out.as_deref(), Some(codec));
        if codec == "Vp8" {
            assert!(seen_a.vp8_out > 0 && seen_b.vp8_out > 0 && seen_a.vp8_in > 0 && seen_b.vp8_in > 0);
        }
    }
}
