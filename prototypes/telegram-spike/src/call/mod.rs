//! A voice call with the person's own account, against an official app on
//! the other end: the question the calls plan opens with. It prints the steps,
//! kinds, counts and timings; never a name, a number or an address.
//!
//! - `call @nome` places the call and hangs up after `--seconds`;
//! - `answer` waits for a call and takes it.
//!
//! Both offer only call version 10.0.0: SDP offer/answer and candidates as
//! JSON, carried by `phone.sendSignalingData` in the framing of `wire.rs`.

mod camera;
mod dh;
mod media;
mod sound;
mod vp8;
mod wire;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use grammers_client::sender::UpdatesConfiguration;
use grammers_client::update::Update;
use grammers_client::{InvocationError, tl};
use tokio::sync::mpsc;

use crate::keys;
use crate::link::{Failure, Link, explain, tl_name};
use dh::{Group, Key};
use media::{Media, Order};
use wire::Wire;

/// How the camera takes part.
pub struct Video {
    /// A video call is placed (`call`); an incoming one is taken with video
    /// when it is one, whatever this says.
    pub wanted: bool,
    /// The helper makes pictures up instead of opening the camera.
    pub pretend: bool,
    /// Where a few pictures of the other side are saved.
    pub folder: PathBuf,
    /// Only VP8 is offered, never H.264.
    pub only_vp8: bool,
}

/// The only call version this side speaks.
const VERSION: &str = "10.0.0";
/// How long a placed call rings before it is given up.
const RING: Duration = Duration::from_secs(60);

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

async fn group(link: &Link) -> Result<(Group, Vec<u8>), Failure> {
    let config = link.client.invoke(&tl::functions::messages::GetDhConfig { version: 0, random_length: 256 }).await;
    match config.map_err(explain)? {
        tl::enums::messages::DhConfig::Config(config) => Ok((Group::new(config.g, &config.p)?, config.random)),
        tl::enums::messages::DhConfig::NotModified(_) => Err("o servidor não mandou o grupo".into()),
    }
}

fn input_call(id: i64, access_hash: i64) -> tl::enums::InputPhoneCall {
    tl::types::InputPhoneCall { id, access_hash }.into()
}

/// What the server says about calls, without anything of the person.
enum Seen {
    Call(tl::enums::PhoneCall),
    Signal { id: i64, data: Vec<u8> },
    Other,
}

fn seen(update: Update) -> Seen {
    let Update::Raw(raw) = update else { return Seen::Other };
    match raw.raw {
        tl::enums::Update::PhoneCall(call) => Seen::Call(call.phone_call),
        tl::enums::Update::PhoneCallSignalingData(signal) => {
            Seen::Signal { id: signal.phone_call_id, data: signal.data }
        }
        _ => Seen::Other,
    }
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

fn discarded(call: &tl::types::PhoneCallDiscarded) -> String {
    let reason = call.reason.as_ref().map_or("sem motivo", |reason| match reason {
        tl::enums::PhoneCallDiscardReason::Missed => "não atendida",
        tl::enums::PhoneCallDiscardReason::Disconnect => "conexão caiu",
        tl::enums::PhoneCallDiscardReason::Hangup => "desligada",
        tl::enums::PhoneCallDiscardReason::Busy => "ocupado",
        tl::enums::PhoneCallDiscardReason::MigrateConferenceCall(_) => "virou chamada em grupo",
    });
    format!("chamada encerrada pelo servidor: {reason} (duração {}s)", call.duration.unwrap_or(0))
}

fn started(clock: Instant) -> String {
    format!("+{:.1}s", clock.elapsed().as_secs_f32())
}

/// The STUN servers of the call, and a description of everything offered.
fn servers(call: &tl::types::PhoneCall) -> Vec<SocketAddr> {
    let (mut reflectors, mut stun, mut turn) = (0, 0, 0);
    let mut addresses = Vec::new();
    for connection in &call.connections {
        match connection {
            tl::enums::PhoneConnection::Connection(_) => reflectors += 1,
            tl::enums::PhoneConnection::Webrtc(server) => {
                stun += usize::from(server.stun);
                turn += usize::from(server.turn);
                let port = u16::try_from(server.port).unwrap_or(0);
                if let Ok(ip) = server.ip.parse::<IpAddr>()
                    && port != 0
                {
                    let address = SocketAddr::new(ip, port);
                    // A TURN server answers binding requests too.
                    if (server.stun || server.turn) && !addresses.contains(&address) {
                        addresses.push(address);
                    }
                }
            }
        }
    }
    let parameters = call.custom_parameters.as_ref().map_or(0, |tl::enums::DataJson::Json(data)| {
        serde_json::from_str::<serde_json::Value>(&data.data)
            .ok()
            .and_then(|v| v.as_object().map(|o| o.len()))
            .unwrap_or(0)
    });
    println!(
        "  servidores: {reflectors} refletores, {stun} STUN, {turn} TURN; p2p permitido: {}; parâmetros do servidor: {parameters}",
        crate::link::yes_no(call.p2p_allowed)
    );
    addresses
}

fn agreed_versions(call: &tl::types::PhoneCall) -> Vec<String> {
    let tl::enums::PhoneCallProtocol::Protocol(protocol) = &call.protocol;
    protocol.library_versions.clone()
}

/// Places a call to `username` and keeps it for `seconds` once it connects.
pub async fn place(link: &mut Link, username: &str, seconds: u64, video: &Video) -> Result<(), Failure> {
    let peer = link.client.resolve_username(username.trim().trim_start_matches(['@', '＠'])).await.map_err(explain)?;
    let Some(peer) = peer else {
        println!("Esse nome de usuário não existe.");
        return Ok(());
    };
    let peer = peer.to_ref().await?.ok_or("a pessoa veio sem referência")?;
    let user = tl::enums::InputUser::from(&peer);
    let updates = link.updates.take().ok_or("os updates já têm dono")?;
    let mut stream = link.client.stream_updates(updates, UpdatesConfiguration { catch_up: false }).await?;
    let clock = Instant::now();

    let (group, server_random) = group(link).await?;
    let a = dh::secret(&server_random)?;
    let g_a = group.public(&a)?;
    let request = tl::functions::phone::RequestCall {
        video: video.wanted,
        user_id: user,
        random_id: keys::random_i64()? as i32,
        g_a_hash: dh::commitment(&g_a).to_vec(),
        protocol: protocol(),
    };
    let tl::enums::phone::PhoneCall::Call(answer) = link.client.invoke(&request).await.map_err(explain)?;
    let (id, access_hash) = match &answer.phone_call {
        tl::enums::PhoneCall::Waiting(call) => (call.id, call.access_hash),
        other => return Err(format!("resposta inesperada ao pedido: {}", tl_name(other)).into()),
    };
    println!("{} chamada pedida; esperando o outro lado atender (até {}s)", started(clock), RING.as_secs());

    let mut early = Vec::new();
    let ring_until = tokio::time::Instant::now() + RING;
    let confirmed = loop {
        let next = tokio::select! {
            _ = tokio::signal::ctrl_c() => None,
            _ = tokio::time::sleep_until(ring_until) => None,
            next = stream.next() => Some(next),
        };
        let Some(next) = next else {
            println!("{} desistindo", started(clock));
            hang_up(link, id, access_hash, 0, true).await;
            return Ok(());
        };
        match seen(next?) {
            Seen::Signal { id: of, data } if of == id => early.push(data),
            Seen::Call(call) if call_id(&call) == id => match call {
                tl::enums::PhoneCall::Waiting(call) if call.receive_date.is_some() => {
                    println!("{} tocando no aparelho do outro lado", started(clock));
                }
                tl::enums::PhoneCall::Accepted(call) => {
                    println!("{} atendida; confirmando a chave", started(clock));
                    let key = group.shared(&call.g_b, &a)?;
                    let confirm = tl::functions::phone::ConfirmCall {
                        peer: input_call(id, access_hash),
                        g_a: g_a.to_vec(),
                        key_fingerprint: dh::fingerprint(&key),
                        protocol: protocol(),
                    };
                    let tl::enums::phone::PhoneCall::Call(done) =
                        link.client.invoke(&confirm).await.map_err(explain)?;
                    match done.phone_call {
                        tl::enums::PhoneCall::Call(call) => break (call, key),
                        tl::enums::PhoneCall::Discarded(call) => {
                            println!("{} {}", started(clock), discarded(&call));
                            return Ok(());
                        }
                        other => return Err(format!("confirmação inesperada: {}", tl_name(&other)).into()),
                    }
                }
                tl::enums::PhoneCall::Discarded(call) => {
                    println!("{} {}", started(clock), discarded(&call));
                    return Ok(());
                }
                _ => {}
            },
            _ => {}
        }
    };
    let (call, key) = confirmed;
    talk(link, &mut stream, &call, key, true, early, seconds, clock, video.wanted.then_some(video)).await
}

/// Waits up to `wait` seconds for a call, takes it and keeps it for `seconds`.
pub async fn answer(link: &mut Link, wait: u64, seconds: u64, video: &Video) -> Result<(), Failure> {
    let updates = link.updates.take().ok_or("os updates já têm dono")?;
    let mut stream = link.client.stream_updates(updates, UpdatesConfiguration { catch_up: false }).await?;
    println!("esperando uma chamada por até {wait}s (ligue do celular para esta conta)…");
    let until = tokio::time::Instant::now() + Duration::from_secs(wait);
    let mut clock = Instant::now();
    let mut early = Vec::new();
    let mut requested: Option<(i64, i64, Vec<u8>)> = None;
    let mut with_video = false;
    let mut secret = None;
    let (group, server_random) = group(link).await?;

    let (call, key) = loop {
        let next = tokio::select! {
            _ = tokio::signal::ctrl_c() => None,
            _ = tokio::time::sleep_until(until) => None,
            next = stream.next() => Some(next),
        };
        let Some(next) = next else {
            println!("nenhuma chamada atendida");
            if let Some((id, access_hash, _)) = requested {
                hang_up(link, id, access_hash, 0, false).await;
            }
            return Ok(());
        };
        match seen(next?) {
            Seen::Signal { id, data } if requested.as_ref().is_some_and(|r| r.0 == id) => early.push(data),
            Seen::Call(tl::enums::PhoneCall::Requested(call)) if requested.is_none() => {
                clock = Instant::now();
                let tl::enums::PhoneCallProtocol::Protocol(theirs) = &call.protocol;
                println!(
                    "{} chamada recebida (vídeo: {}; versões do outro lado: {})",
                    started(clock),
                    crate::link::yes_no(call.video),
                    theirs.library_versions.join(", ")
                );
                let peer = input_call(call.id, call.access_hash);
                link.client
                    .invoke(&tl::functions::phone::ReceivedCall { peer: peer.clone() })
                    .await
                    .map_err(explain)?;
                let b = dh::secret(&server_random)?;
                let g_b = group.public(&b)?;
                let accept = tl::functions::phone::AcceptCall { peer, g_b: g_b.to_vec(), protocol: protocol() };
                match link.client.invoke(&accept).await {
                    Ok(_) => println!("{} atendida; esperando a chave do outro lado", started(clock)),
                    Err(error) => return Err(explain(error)),
                }
                with_video = call.video;
                requested = Some((call.id, call.access_hash, call.g_a_hash));
                secret = Some(b);
            }
            Seen::Call(call) if requested.as_ref().is_some_and(|r| r.0 == call_id(&call)) => match call {
                tl::enums::PhoneCall::Call(call) => {
                    let (_, _, g_a_hash) = requested.as_ref().expect("checked above");
                    if dh::commitment(&call.g_a_or_b)[..] != g_a_hash[..] {
                        return Err("o valor do outro lado não confere com o que ele prometeu".into());
                    }
                    let key = group.shared(&call.g_a_or_b, secret.as_ref().expect("set with requested"))?;
                    if dh::fingerprint(&key) != call.key_fingerprint {
                        return Err("a impressão da chave não confere".into());
                    }
                    println!("{} chave conferida", started(clock));
                    break (call, key);
                }
                tl::enums::PhoneCall::Discarded(call) => {
                    println!("{} {}", started(clock), discarded(&call));
                    return Ok(());
                }
                _ => {}
            },
            _ => {}
        }
    };
    talk(link, &mut stream, &call, key, false, early, seconds, clock, with_video.then_some(video)).await
}

async fn send_signal(link: &Link, call: &tl::types::PhoneCall, packet: Vec<u8>) -> Result<(), InvocationError> {
    let request = tl::functions::phone::SendSignalingData { peer: input_call(call.id, call.access_hash), data: packet };
    link.client.invoke(&request).await.map(|_| ())
}

async fn hang_up(link: &Link, id: i64, access_hash: i64, duration: i32, missed: bool) {
    let reason =
        if missed { tl::enums::PhoneCallDiscardReason::Missed } else { tl::enums::PhoneCallDiscardReason::Hangup };
    let request = tl::functions::phone::DiscardCall {
        video: false,
        peer: input_call(id, access_hash),
        duration,
        reason,
        connection_id: 0,
    };
    if let Err(error) = link.client.invoke(&request).await {
        println!("  não foi possível desligar: {}", explain(error));
    }
}

/// The call itself: media on its thread, signaling here.
#[allow(clippy::too_many_arguments)]
async fn talk(
    link: &Link,
    stream: &mut grammers_client::client::UpdateStream,
    call: &tl::types::PhoneCall,
    key: Key,
    outgoing: bool,
    early: Vec<Vec<u8>>,
    seconds: u64,
    clock: Instant,
    video: Option<&Video>,
) -> Result<(), Failure> {
    let versions = agreed_versions(call);
    println!("{} versões combinadas: {}", started(clock), versions.join(", "));
    let stun = servers(call);
    if !versions.iter().any(|version| version == VERSION) {
        println!("O outro lado não fala a versão {VERSION}: desligando.");
        hang_up(link, call.id, call.access_hash, 0, false).await;
        return Ok(());
    }

    let (rig, audio) = sound::Rig::open()?;
    let (out, mut outbox) = mpsc::unbounded_channel();
    let (camera, ends) = match video {
        Some(video) => match camera::Camera::open(video.pretend, Some(video.folder.clone()), video.only_vp8) {
            Ok((camera, ends)) => {
                println!(
                    "{} câmera aberta{}",
                    started(clock),
                    if video.pretend { " (imagens inventadas)" } else { "" }
                );
                (Some(camera), Some(ends))
            }
            Err(error) => {
                println!("{} sem vídeo: {error}", started(clock));
                (None, None)
            }
        },
        None => (None, None),
    };
    let media = Media::start(outgoing, stun, audio, ends, out)?;
    let mut wire = Wire::new(key, outgoing);
    let talking_from = Instant::now();
    let mut received_kinds: Vec<String> = Vec::new();
    let (mut signals_out, mut signals_in, mut signal_errors) = (0usize, 0usize, 0usize);

    let handle = |wire: &mut Wire, data: &[u8], media: &Media, kinds: &mut Vec<String>| match wire.receive(data) {
        Ok(messages) => {
            for message in messages {
                match serde_json::from_slice::<serde_json::Value>(&message) {
                    Ok(value) => {
                        let kind = value.get("@type").and_then(|kind| kind.as_str()).unwrap_or("?").to_owned();
                        println!("  {} sinal recebido: {kind}", started(clock));
                        kinds.push(kind);
                        let _ = media.orders.send(Order::Remote(value));
                    }
                    Err(_) => {
                        println!("  {} sinal recebido que não é JSON ({} bytes)", started(clock), message.len());
                        kinds.push("não-JSON".into());
                    }
                }
            }
            Ok(())
        }
        Err(error) => Err(error),
    };
    for data in &early {
        signals_in += 1;
        if let Err(error) = handle(&mut wire, data, &media, &mut received_kinds) {
            signal_errors += 1;
            println!("  sinal descartado: {error}");
        }
    }

    println!("{} falando por até {seconds}s (Ctrl-C desliga)", started(clock));
    let until = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut ended_by_other = false;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep_until(until) => break,
            _ = tick.tick() => {
                if let Some(packet) = wire.service(Instant::now())? {
                    signals_out += 1;
                    if let Err(error) = send_signal(link, call, packet).await {
                        println!("  envio de sinal falhou: {}", explain(error));
                    }
                }
            }
            Some(message) = outbox.recv() => {
                let packet = wire.send(message.as_bytes(), Instant::now())?;
                signals_out += 1;
                if let Err(error) = send_signal(link, call, packet).await {
                    println!("  envio de sinal falhou: {}", explain(error));
                }
            }
            next = stream.next() => match seen(next?) {
                Seen::Signal { id, data } if id == call.id => {
                    signals_in += 1;
                    if let Err(error) = handle(&mut wire, &data, &media, &mut received_kinds) {
                        signal_errors += 1;
                        println!("  sinal descartado: {error}");
                    }
                }
                Seen::Call(tl::enums::PhoneCall::Discarded(gone)) if gone.id == call.id => {
                    println!("{} {}", started(clock), discarded(&gone));
                    ended_by_other = true;
                    break;
                }
                _ => {}
            }
        }
    }
    let report = media.stop();
    drop(rig);
    let seen = camera.as_ref().map(camera::Camera::seen);
    drop(camera);
    if !ended_by_other {
        let duration = i32::try_from(talking_from.elapsed().as_secs()).unwrap_or(i32::MAX);
        hang_up(link, call.id, call.access_hash, duration, false).await;
        println!("{} desliguei", started(clock));
    }

    println!("\nresumo");
    println!(
        "  sinais: {signals_out} enviados, {signals_in} recebidos, {signal_errors} descartados, {} sem confirmação",
        wire.waiting()
    );
    println!("  tipos recebidos: {}", received_kinds.join(", "));
    println!("  candidatos: locais {:?}, do outro lado {:?}", report.candidates_local, report.candidates_remote);
    println!("  ICE: {:?}", report.ice);
    println!(
        "  conectado em: {}; canal de dados em: {}",
        report.connected_after.map_or("nunca".to_owned(), |at| format!("{at:.1}s")),
        report.channel_open_after.map_or("nunca".to_owned(), |at| format!("{at:.1}s"))
    );
    println!("  UDP: {} enviados, {} recebidos", report.packets_out, report.packets_in);
    println!("  voz: {} pacotes enviados, {} recebidos", report.opus_out, report.opus_in);
    println!("  canal de dados: {:?}", report.channel_messages);
    println!("  RTP recebido por linha (pacotes, bytes): {:?}", report.rtp_in);
    if let Some(seen) = seen {
        println!(
            "  vídeo: {} imagens enviadas ({} da câmera, {} inteiras), {} pacotes recebidos ({}), {} imagens decodificadas",
            report.video_out,
            seen.units,
            seen.whole_units,
            report.video_in,
            report.video_codec_in.as_deref().unwrap_or("nenhum"),
            seen.pictures
        );
        println!(
            "  vídeo: tamanho recebido {:?}, giro {:?}, estado do outro lado {}, pedidos de imagem inteira {} feitos / {} recebidos",
            seen.size,
            seen.turns,
            report.their_video_state.as_deref().unwrap_or("não veio"),
            report.keyframes_asked,
            report.keyframes_requested_by_them
        );
        println!(
            "  vídeo: formato enviado {}; VP8: {} quadros feitos de {:?} ({} inteiros), {} recebidos, {} quebrados",
            report.video_codec_out.as_deref().unwrap_or("nenhum"),
            seen.vp8_out,
            seen.vp8_size,
            seen.vp8_whole_out,
            seen.vp8_in,
            seen.vp8_broken
        );
        if !seen.notices.is_empty() {
            println!("  câmera: {}", seen.notices.join("; "));
        }
        for path in &seen.saved {
            println!("  imagem do outro lado: {}", path.display());
        }
    }
    if !report.errors.is_empty() {
        println!("  erros: {:?}", report.errors);
    }
    Ok(())
}
