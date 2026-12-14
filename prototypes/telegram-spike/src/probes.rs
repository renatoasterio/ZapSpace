//! One probe per open question of the plan.
//!
//! They print kinds, counts, ids of messages and timings. Never a name, a
//! username, a phone number or a text: the output is meant to be pasted into a
//! report.

use std::path::Path;
use std::time::{Duration, Instant};

use grammers_client::media::{Downloadable, Media};
use grammers_client::peer::Peer;
use grammers_client::sender::UpdatesConfiguration;
use grammers_client::session::Session as _;
use grammers_client::session::types::{PeerId, PeerKind, PeerRef, UpdateState};
use grammers_client::session::updates::{MessageBox, State};
use grammers_client::update::Update;
use grammers_client::{InvocationError, tl};
use tokio::sync::oneshot;

use crate::keys;
use crate::link::{Failure, Link, explain, tl_name, yes_no};
use crate::store::SqlCipherSession;
use crate::term;

/// When the stored update state is written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Commit {
    /// After every update, exactly as far as that update: what the adapter
    /// will do once the engine has confirmed the batch.
    Each,
    /// Once, when the probe ends in an orderly way, by the library's own call.
    Exit,
    /// Not at all: everything received must come again on the next run.
    Never,
}

async fn signed_in(link: &Link) -> Result<bool, Failure> {
    if link.client.is_authorized().await.map_err(explain)? {
        return Ok(true);
    }
    println!("Esta pasta não tem sessão ativa. Rode `login` ou `qr` primeiro.");
    Ok(false)
}

/// The account itself, as the session store knows it.
async fn myself(link: &Link) -> Result<PeerRef, Failure> {
    Ok(link.session.peer_ref(PeerId::self_user()).await?.ok_or("a sessão não sabe quem é a conta")?)
}

async fn resolve(link: &Link, username: &str) -> Result<Option<Peer>, Failure> {
    let peer = link.client.resolve_username(username.trim().trim_start_matches(['@', '＠'])).await.map_err(explain)?;
    if peer.is_none() {
        println!("Esse nome de usuário não existe.");
    }
    Ok(peer)
}

fn peer_kind(peer: &Peer) -> &'static str {
    match peer {
        Peer::User(user) if user.is_bot() => "bot",
        Peer::User(_) => "pessoa",
        Peer::Group(_) => "grupo",
        Peer::Channel(_) => "canal",
        Peer::Community(_) => "comunidade",
    }
}

fn id_kind(peer: PeerId) -> &'static str {
    match peer.kind() {
        PeerKind::User => "privada",
        PeerKind::Chat => "grupo",
        PeerKind::Channel => "canal/supergrupo",
    }
}

fn media_kind(media: Option<Media>) -> &'static str {
    match media {
        None => "-",
        Some(Media::Photo(_)) => "foto",
        Some(Media::Document(_)) => "documento",
        Some(Media::Sticker(_)) => "figurinha",
        Some(Media::Contact(_)) => "contato",
        Some(Media::Poll(_)) => "enquete",
        Some(Media::Geo(_)) => "local",
        Some(Media::Dice(_)) => "dado",
        Some(Media::Venue(_)) => "lugar",
        Some(Media::GeoLive(_)) => "local ao vivo",
        Some(Media::WebPage(_)) => "prévia de link",
        Some(_) => "outra",
    }
}

pub async fn whoami(link: &Link) -> Result<(), Failure> {
    println!("camada da API embutida na biblioteca: {}", tl::LAYER);
    if !signed_in(link).await? {
        return Ok(());
    }
    let me = link.client.get_me().await.map_err(explain)?;
    let state = link.session.updates_state().await?;
    println!("sessão ativa: sim");
    println!("  é bot: {}", yes_no(me.is_bot()));
    println!("  tem nome de usuário público: {}", yes_no(me.username().is_some()));
    println!("  datacenter da conta: {}", link.session.home_dc_id()?);
    println!("  datacenters com chave guardada: {:?}", link.session.keyed_dcs()?);
    println!("  peers lembrados: {}", link.session.peer_count()?);
    println!("  updates: pts {} qts {} seq {} canais {}", state.pts, state.qts, state.seq, state.channels.len());
    println!("  {}", term::usage_text());
    Ok(())
}

/// Walks the conversation list: how many of each kind, how long it takes and
/// what it costs in memory and in remembered peers.
pub async fn dialogs(link: &Link, limit: usize) -> Result<(), Failure> {
    if !signed_in(link).await? {
        return Ok(());
    }
    let before = term::usage_text();
    let started = Instant::now();
    let mut dialogs = link.client.iter_dialogs();
    let total = dialogs.total().await.map_err(explain)?;
    let (mut people, mut bots, mut groups, mut channels, mut communities) = (0, 0, 0, 0, 0);
    let (mut seen, mut with_media, mut with_markup, mut empty) = (0usize, 0, 0, 0);
    while seen < limit
        && let Some(dialog) = dialogs.next().await.map_err(explain)?
    {
        seen += 1;
        match dialog.peer() {
            Peer::User(user) if user.is_bot() => bots += 1,
            Peer::User(_) => people += 1,
            Peer::Group(_) => groups += 1,
            Peer::Channel(_) => channels += 1,
            Peer::Community(_) => communities += 1,
        }
        match &dialog.last_message {
            None => empty += 1,
            Some(message) => {
                with_media += usize::from(message.media().is_some());
                with_markup += usize::from(message.reply_markup().is_some());
            }
        }
    }
    println!("conversas na conta: {total}; lidas agora: {seen} em {:.1}s", started.elapsed().as_secs_f32());
    println!(
        "  pessoas {people}, bots {bots}, grupos e supergrupos {groups}, canais {channels}, comunidades {communities}"
    );
    println!("  última mensagem com mídia: {with_media}; com teclado: {with_markup}; sem última mensagem: {empty}");
    println!("  peers lembrados na sessão: {}", link.session.peer_count()?);
    println!("  antes: {before}");
    println!("  depois: {}", term::usage_text());
    Ok(())
}

/// What an update is, without what it says.
fn describe(update: &Update) -> (String, Option<State>) {
    match update {
        Update::NewMessage(message) | Update::MessageEdited(message) => {
            let verb = if matches!(update, Update::NewMessage(_)) { "nova" } else { "editada" };
            (
                format!(
                    "mensagem {verb} id={} em {} enviada_por_mim={} mídia={} teclado={} letras={}",
                    message.id(),
                    id_kind(message.peer_id()),
                    yes_no(message.outgoing()),
                    media_kind(message.media()),
                    yes_no(message.reply_markup().is_some()),
                    message.text().chars().count(),
                ),
                Some(message.state.clone()),
            )
        }
        Update::MessageDeleted(deletion) => (
            format!(
                "apagadas {} mensagens (de canal: {})",
                deletion.messages().len(),
                yes_no(deletion.channel_id().is_some())
            ),
            Some(deletion.state.clone()),
        ),
        Update::Raw(raw) => (format!("cru {}", tl_name(&raw.raw)), Some(raw.state.clone())),
        _ => ("consulta de bot".to_owned(), None),
    }
}

fn state_text(state: Option<&State>) -> String {
    let Some(state) = state else { return "sem estado".to_owned() };
    let counter = match state.message_box {
        Some(MessageBox::Common { pts }) => format!("pts={pts}"),
        Some(MessageBox::Secondary { qts }) => format!("qts={qts}"),
        Some(MessageBox::Channel { pts, .. }) => format!("canal pts={pts}"),
        None => "sem contador".to_owned(),
    };
    format!("[{counter} seq={} data={}]", state.seq, state.date)
}

/// Writes the stored state up to one update and no further.
async fn commit(session: &SqlCipherSession, state: &State) -> Result<bool, Failure> {
    let update = match state.message_box {
        Some(MessageBox::Common { pts }) => UpdateState::Primary { pts, date: state.date, seq: state.seq },
        Some(MessageBox::Secondary { qts }) => UpdateState::Secondary { qts },
        Some(MessageBox::Channel { channel_id, pts }) => UpdateState::Channel { id: channel_id, pts },
        None => return Ok(false),
    };
    session.set_update_state(update).await?;
    Ok(true)
}

/// Listens. Answers the durability questions: what comes again after a
/// `kill -9`, what happens when the network goes away and comes back, and what
/// the connection costs at rest.
pub async fn watch(link: &mut Link, seconds: u64, mode: Commit, quiet: bool) -> Result<(), Failure> {
    if !signed_in(link).await? {
        return Ok(());
    }
    let before = link.session.updates_state().await?;
    println!(
        "estado guardado ao começar: pts {} qts {} seq {} canais {}",
        before.pts,
        before.qts,
        before.seq,
        before.channels.len()
    );
    println!("ao começar: {}", term::usage_text());
    let updates = link.updates.take().ok_or("os updates já têm dono")?;
    let mut stream = link.client.stream_updates(updates, UpdatesConfiguration { catch_up: true }).await?;

    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let (mut received, mut committed, mut errors) = (0usize, 0usize, 0usize);
    println!("ouvindo por {seconds}s (Ctrl-C encerra com ordem; `kill -9` é o teste de queda)…");
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep_until(deadline) => break,
            next = stream.next() => match next {
                Ok(update) => {
                    received += 1;
                    let (what, state) = describe(&update);
                    if !quiet {
                        println!("#{received:<4} +{:>7.2}s {what} {}", started.elapsed().as_secs_f32(), state_text(state.as_ref()));
                    }
                    if mode == Commit::Each && let Some(state) = &state {
                        committed += usize::from(commit(&link.session, state).await?);
                    }
                }
                Err(error) => {
                    errors += 1;
                    println!("      +{:>7.2}s erro nº {errors}: {}", started.elapsed().as_secs_f32(), explain(error));
                    if errors >= 30 {
                        println!("erros demais; encerrando");
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }
    if mode == Commit::Exit {
        stream.sync_update_state().await?;
    }
    let after = link.session.updates_state().await?;
    println!("\nrecebidos {received}, gravados um a um {committed}, erros {errors}");
    println!(
        "estado guardado ao terminar: pts {} qts {} seq {} canais {}",
        after.pts,
        after.qts,
        after.seq,
        after.channels.len()
    );
    println!("ao terminar: {}", term::usage_text());
    Ok(())
}

/// One thing seen on the update stream while a message was being sent.
struct Seen {
    at: Instant,
    what: String,
}

/// Sends one message to Saved Messages with an id of our own and times what
/// comes back: the answer of the call against the echo on the stream. Then
/// sends the same id again, and removes what it created.
pub async fn echo(link: &mut Link) -> Result<(), Failure> {
    if !signed_in(link).await? {
        return Ok(());
    }
    let me = myself(link).await?;
    let updates = link.updates.take().ok_or("os updates já têm dono")?;
    let mut stream = link.client.stream_updates(updates, UpdatesConfiguration { catch_up: true }).await?;

    // The backlog first, so that what is timed below is only the echo.
    let mut backlog = 0;
    while tokio::time::timeout(Duration::from_secs(2), stream.next()).await.is_ok_and(|next| next.is_ok()) {
        backlog += 1;
    }
    println!("updates pendentes descartados antes do teste: {backlog}");

    let (stop, mut stopped) = oneshot::channel::<()>();
    let listener = tokio::spawn(async move {
        let mut seen = Vec::new();
        loop {
            tokio::select! {
                _ = &mut stopped => break,
                next = stream.next() => match next {
                    Ok(update) => {
                        let at = Instant::now();
                        let what = match &update {
                            Update::Raw(raw) => match &raw.raw {
                                tl::enums::Update::MessageId(ids) => format!("updateMessageID id={} random_id={}", ids.id, ids.random_id),
                                other => format!("cru {}", tl_name(other)),
                            },
                            other => describe(other).0,
                        };
                        seen.push(Seen { at, what });
                    }
                    Err(_) => break,
                },
            }
        }
        (stream, seen)
    });

    let random_id = keys::random_i64()?;
    let request = |text: &str| tl::functions::messages::SendMessage {
        no_webpage: true,
        silent: true,
        background: false,
        clear_draft: false,
        peer: me.into(),
        reply_to: None,
        message: text.to_owned(),
        random_id,
        reply_markup: None,
        entities: None,
        schedule_date: None,
        schedule_repeat_period: None,
        send_as: None,
        noforwards: false,
        update_stickersets_order: false,
        invert_media: false,
        quick_reply_shortcut: None,
        effect: None,
        allow_paid_floodskip: false,
        allow_paid_stars: None,
        suggested_post: None,
        rich_message: None,
    };

    let sent_at = Instant::now();
    let answer = link.client.invoke(&request("teste de eco do protótipo")).await;
    let answered_at = Instant::now();
    let mut created = Vec::new();
    println!("random_id escolhido aqui: {random_id}");
    match &answer {
        Ok(updates) => {
            let ids = sent_ids(updates, random_id);
            println!(
                "retorno da chamada em {}ms: {} → ids {ids:?}",
                (answered_at - sent_at).as_millis(),
                tl_name(updates)
            );
            created.extend(ids);
        }
        Err(error) => println!("a chamada falhou: {error}"),
    }

    tokio::time::sleep(Duration::from_secs(3)).await;

    let again = link.client.invoke(&request("teste de eco do protótipo (repetido)")).await;
    match &again {
        Ok(updates) => {
            let ids = sent_ids(updates, random_id);
            println!(
                "mesmo random_id de novo: ACEITO, {} → ids {ids:?} (duplicou: {})",
                tl_name(updates),
                yes_no(ids != created)
            );
            created.extend(ids);
        }
        Err(InvocationError::Rpc(rpc)) => println!("mesmo random_id de novo: recusado com {} ({})", rpc.name, rpc.code),
        Err(error) => println!("mesmo random_id de novo: falhou sem resposta do servidor: {error}"),
    }

    tokio::time::sleep(Duration::from_secs(2)).await;
    created.sort_unstable();
    created.dedup();
    if !created.is_empty() {
        match link.client.delete_messages(me, &created).await {
            Ok(count) => println!("mensagens de teste apagadas: {count}"),
            Err(error) => println!("não foi possível apagar as mensagens de teste {created:?}: {error}"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    let _ = stop.send(());
    let (stream, seen) = listener.await?;
    println!("\no que a stream de updates mostrou (tempo contado do envio):");
    if seen.is_empty() {
        println!("  nada");
    }
    for event in &seen {
        let offset = event.at.saturating_duration_since(sent_at).as_millis();
        let side = if event.at < answered_at { "ANTES do retorno" } else { "depois do retorno" };
        println!("  +{offset:>5}ms ({side}) {}", event.what);
    }
    stream.sync_update_state().await?;
    Ok(())
}

/// The ids the server gave to what was just sent.
fn sent_ids(updates: &tl::enums::Updates, random_id: i64) -> Vec<i32> {
    let mapped = |updates: &[tl::enums::Update]| {
        updates
            .iter()
            .filter_map(|update| match update {
                tl::enums::Update::MessageId(ids) if ids.random_id == random_id => Some(ids.id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    match updates {
        tl::enums::Updates::UpdateShortSentMessage(sent) => vec![sent.id],
        tl::enums::Updates::Updates(all) => mapped(&all.updates),
        tl::enums::Updates::Combined(all) => mapped(&all.updates),
        _ => Vec::new(),
    }
}

/// A file of the server, as we would keep it beside a message: our own
/// format, not the library's types, which change with every version of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredFile {
    photo: bool,
    id: i64,
    access_hash: i64,
    file_reference: Vec<u8>,
    thumb_size: String,
    dc_id: i32,
    size: usize,
    message: i32,
    checksum: u64,
}

impl StoredFile {
    fn capture(media: &impl Downloadable, message: i32) -> Option<Self> {
        let (photo, id, access_hash, file_reference, thumb_size) = match media.to_raw_input_location()? {
            tl::enums::InputFileLocation::InputPhotoFileLocation(location) => {
                (true, location.id, location.access_hash, location.file_reference, location.thumb_size)
            }
            tl::enums::InputFileLocation::InputDocumentFileLocation(location) => {
                (false, location.id, location.access_hash, location.file_reference, location.thumb_size)
            }
            _ => return None,
        };
        Some(Self {
            photo,
            id,
            access_hash,
            file_reference,
            thumb_size,
            dc_id: media.dc_id()?,
            size: media.size()?,
            message,
            checksum: 0,
        })
    }

    fn encode(&self) -> String {
        let reference: String = self.file_reference.iter().map(|byte| format!("{byte:02x}")).collect();
        format!(
            "1|{}|{}|{}|{reference}|{}|{}|{}|{}|{}",
            u8::from(self.photo),
            self.id,
            self.access_hash,
            self.thumb_size,
            self.dc_id,
            self.size,
            self.message,
            self.checksum
        )
    }

    fn decode(text: &str) -> Option<Self> {
        let fields: Vec<&str> = text.split('|').collect();
        let [version, photo, id, access_hash, reference, thumb_size, dc_id, size, message, checksum] =
            fields.as_slice()
        else {
            return None;
        };
        if *version != "1" || reference.len() % 2 != 0 {
            return None;
        }
        let file_reference = (0..reference.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(reference.get(index..index + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        Some(Self {
            photo: *photo == "1",
            id: id.parse().ok()?,
            access_hash: access_hash.parse().ok()?,
            file_reference,
            thumb_size: (*thumb_size).to_owned(),
            dc_id: dc_id.parse().ok()?,
            size: size.parse().ok()?,
            message: message.parse().ok()?,
            checksum: checksum.parse().ok()?,
        })
    }
}

impl Downloadable for StoredFile {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(if self.photo {
            tl::types::InputPhotoFileLocation {
                id: self.id,
                access_hash: self.access_hash,
                file_reference: self.file_reference.clone(),
                thumb_size: self.thumb_size.clone(),
            }
            .into()
        } else {
            tl::types::InputDocumentFileLocation {
                id: self.id,
                access_hash: self.access_hash,
                file_reference: self.file_reference.clone(),
                thumb_size: self.thumb_size.clone(),
            }
            .into()
        })
    }

    fn size(&self) -> Option<usize> {
        Some(self.size)
    }

    fn dc_id(&self) -> Option<i32> {
        Some(self.dc_id)
    }
}

/// FNV-1a: enough to tell whether two downloads are the same bytes.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3))
}

async fn download(link: &Link, file: &StoredFile, data: &Path) -> Result<(usize, u64, Duration), InvocationError> {
    let path = data.join("probe.media");
    let started = Instant::now();
    let outcome = link.client.download_media(file, &path).await;
    let elapsed = started.elapsed();
    let bytes = std::fs::read(&path).unwrap_or_default();
    // It is the person's own photo or file: it does not stay on disk.
    let _ = std::fs::remove_file(&path);
    outcome.map(|()| (bytes.len(), checksum(&bytes), elapsed))
}

/// Downloads the newest photo or file of Saved Messages and writes down, in
/// our own format, what is needed to fetch it again. With `again`, in a new
/// process, fetches it from that note alone.
pub async fn media(link: &Link, data: &Path, again: bool) -> Result<(), Failure> {
    if !signed_in(link).await? {
        return Ok(());
    }
    let me = myself(link).await?;
    if again {
        let Some(note) = link.session.meta("probe_media")? else {
            println!("Rode `media` sem `--again` primeiro.");
            return Ok(());
        };
        let mut file = StoredFile::decode(std::str::from_utf8(&note)?).ok_or("a anotação da mídia está ilegível")?;
        println!("baixando de novo só com a anotação (datacenter {}, {} bytes)…", file.dc_id, file.size);
        let outcome = match download(link, &file, data).await {
            Err(error) if error.is("FILE_REFERENCE_*") => {
                println!("  a referência do arquivo venceu ({error}); buscando a mensagem de novo");
                let message =
                    link.client.get_messages_by_id(me, &[file.message]).await.map_err(explain)?.pop().flatten();
                let media = message.and_then(|message| message.media()).ok_or("a mensagem não existe mais")?;
                let fresh = StoredFile::capture(&media, file.message).ok_or("a mídia mudou de tipo")?;
                file = StoredFile { checksum: file.checksum, ..fresh };
                link.session.set_meta("probe_media", file.encode().as_bytes())?;
                download(link, &file, data).await
            }
            other => other,
        };
        let (length, sum, elapsed) = outcome.map_err(explain)?;
        println!(
            "  {length} bytes em {:.2}s; iguais aos da primeira vez: {}",
            elapsed.as_secs_f32(),
            yes_no(sum == file.checksum && length == file.size)
        );
        return Ok(());
    }

    let mut messages = link.client.iter_messages(me).limit(50);
    let (mut read, mut other_media) = (0, Vec::new());
    while let Some(message) = messages.next().await.map_err(explain)? {
        read += 1;
        let Some(media) = message.media() else { continue };
        let kind = media_kind(Some(media.clone()));
        let Some(mut file) = StoredFile::capture(&media, message.id()) else {
            other_media.push(kind);
            continue;
        };
        println!(
            "mídia mais recente das Mensagens Salvas: {kind}, {} bytes, datacenter {} (o da conta é {})",
            file.size,
            file.dc_id,
            link.session.home_dc_id()?
        );
        let (length, sum, elapsed) = download(link, &file, data).await.map_err(explain)?;
        println!(
            "  baixados {length} bytes em {:.2}s (tamanho confere: {})",
            elapsed.as_secs_f32(),
            yes_no(length == file.size)
        );
        file.checksum = sum;
        link.session.set_meta("probe_media", file.encode().as_bytes())?;
        println!("  anotação guardada ({} bytes). Agora rode `media --again` num processo novo.", file.encode().len());
        println!("  datacenters com chave guardada: {:?}", link.session.keyed_dcs()?);
        return Ok(());
    }
    println!("Mensagens Salvas lidas: {read}; nenhuma com foto ou arquivo (outras mídias vistas: {other_media:?}).");
    println!("Envie uma foto para si e rode de novo.");
    Ok(())
}

/// What a keyboard is made of, and the first button that can be pressed by a
/// plain call.
fn keyboard(markup: &tl::enums::ReplyMarkup) -> (String, Option<Vec<u8>>) {
    match markup {
        tl::enums::ReplyMarkup::ReplyInlineMarkup(inline) => {
            let mut kinds = Vec::new();
            let mut pressable = None;
            for tl::enums::KeyboardInlineButtonRow::Row(row) in &inline.rows {
                for tl::enums::KeyboardInlineButton::Button(button) in &row.buttons {
                    kinds.push(tl_name(&button.r#type));
                    if let tl::enums::InlineButtonType::Callback(callback) = &button.r#type
                        && !callback.requires_password
                        && pressable.is_none()
                    {
                        pressable = Some(callback.data.clone());
                    }
                }
            }
            (format!("botões sob a mensagem: {} linhas, tipos {kinds:?}", inline.rows.len()), pressable)
        }
        tl::enums::ReplyMarkup::ReplyKeyboardMarkup(keys) => {
            let mut kinds = Vec::new();
            for tl::enums::KeyboardButtonRow::Row(row) in &keys.rows {
                for tl::enums::KeyboardButton::Button(button) in &row.buttons {
                    kinds.push(tl_name(&button.r#type));
                }
            }
            (format!("teclado no lugar do de digitar: {} linhas, tipos {kinds:?}", keys.rows.len()), None)
        }
        other => (tl_name(other).to_owned(), None),
    }
}

/// Looks at the bots the account already talks to and describes the keyboard
/// of the last message of each. Sends nothing and names no one.
pub async fn bots(link: &Link) -> Result<(), Failure> {
    if !signed_in(link).await? {
        return Ok(());
    }
    let mut dialogs = link.client.iter_dialogs();
    let (mut bots, mut with_keyboard) = (0, 0);
    while let Some(dialog) = dialogs.next().await.map_err(explain)? {
        if !matches!(dialog.peer(), Peer::User(user) if user.is_bot()) {
            continue;
        }
        bots += 1;
        let Some(markup) = dialog.last_message.as_ref().and_then(|message| message.reply_markup()) else { continue };
        with_keyboard += 1;
        let (what, pressable) = keyboard(&markup);
        println!("  bot nº {bots}: {what}; tem botão de callback: {}", yes_no(pressable.is_some()));
    }
    println!("bots entre as conversas: {bots}; com teclado na última mensagem: {with_keyboard}");
    Ok(())
}

/// Reads the keyboards a bot sent and, if asked, presses one button.
pub async fn bot(link: &Link, username: &str, start: bool, press: bool) -> Result<(), Failure> {
    if !signed_in(link).await? {
        return Ok(());
    }
    let Some(peer) = resolve(link, username).await? else { return Ok(()) };
    if !matches!(&peer, Peer::User(user) if user.is_bot()) {
        println!("Isso é {}, não um bot.", peer_kind(&peer));
        return Ok(());
    }
    let bot = peer.to_ref().await?.ok_or("o bot veio sem referência")?;
    if start {
        link.client.send_message(bot, "/start").await.map_err(explain)?;
        println!("`/start` enviado; esperando a resposta…");
        tokio::time::sleep(Duration::from_secs(4)).await;
    }

    let mut messages = link.client.iter_messages(bot).limit(20);
    let (mut read, mut with_keyboard) = (0, 0);
    let mut target = None;
    while let Some(message) = messages.next().await.map_err(explain)? {
        read += 1;
        let Some(markup) = message.reply_markup() else { continue };
        with_keyboard += 1;
        let (what, pressable) = keyboard(&markup);
        println!("  mensagem {}: {what}", message.id());
        if target.is_none()
            && let Some(data) = pressable
        {
            target = Some((message.id(), data));
        }
    }
    println!("mensagens lidas: {read}; com teclado: {with_keyboard}");
    if with_keyboard == 0 {
        println!("Nenhum teclado. Rode com `--start`, ou escolha um bot que responda com botões.");
    }
    if !press {
        return Ok(());
    }
    let Some((message, data)) = target else {
        println!("Nenhum botão de callback para apertar.");
        return Ok(());
    };
    let request = tl::functions::messages::GetBotCallbackAnswer {
        game: false,
        peer: bot.into(),
        msg_id: message,
        data: Some(data),
        password: None,
    };
    let started = Instant::now();
    match link.client.invoke(&request).await {
        Ok(tl::enums::messages::BotCallbackAnswer::Answer(answer)) => println!(
            "botão da mensagem {message} apertado em {}ms: aviso={} texto={} link={} cache={}s",
            started.elapsed().as_millis(),
            yes_no(answer.alert),
            yes_no(answer.message.is_some()),
            yes_no(answer.url.is_some()),
            answer.cache_time
        ),
        // A bot that does not answer in time is the bot's matter: the call
        // itself went through.
        Err(error) if error.is("BOT_RESPONSE_TIMEOUT") => {
            println!(
                "botão apertado; o bot não respondeu a tempo (BOT_RESPONSE_TIMEOUT), o que é do bot e não da chamada"
            );
        }
        Err(error) => return Err(explain(error)),
    }
    Ok(())
}

/// Asks for the sponsored messages of a channel, which the terms of the API
/// oblige a client to show, and reads its latest posts.
pub async fn sponsored(link: &Link, username: &str) -> Result<(), Failure> {
    if !signed_in(link).await? {
        return Ok(());
    }
    let Some(peer) = resolve(link, username).await? else { return Ok(()) };
    println!("isso é: {}", peer_kind(&peer));
    let channel = peer.to_ref().await?.ok_or("o canal veio sem referência")?;

    match link
        .client
        .invoke(&tl::functions::messages::GetSponsoredMessages { peer: channel.into(), msg_id: None })
        .await
    {
        Ok(tl::enums::messages::SponsoredMessages::Messages(answer)) => {
            println!(
                "patrocinadas: {} (uma a cada {} postagens; atrasos {:?} e {:?})",
                answer.messages.len(),
                answer.posts_between.map_or_else(|| "?".to_owned(), |posts| posts.to_string()),
                answer.start_delay,
                answer.between_delay
            );
            for tl::enums::SponsoredMessage::Message(message) in &answer.messages {
                println!(
                    "  título {} letras, texto {} letras, botão {} letras, foto={} mídia={} recomendada={} denunciável={} id de {} bytes",
                    message.title.chars().count(),
                    message.message.chars().count(),
                    message.button_text.chars().count(),
                    yes_no(message.photo.is_some()),
                    yes_no(message.media.is_some()),
                    yes_no(message.recommended),
                    yes_no(message.can_report),
                    message.random_id.len()
                );
            }
        }
        Ok(tl::enums::messages::SponsoredMessages::Empty) => {
            println!(
                "patrocinadas: nenhuma agora (canal pequeno, conta Premium ou sem anúncio no momento). A chamada funciona."
            );
        }
        Err(error) => println!("patrocinadas: o servidor respondeu {error}"),
    }

    let mut posts = link.client.iter_messages(channel).limit(5);
    let (mut read, mut with_views, mut with_keyboard) = (0, 0, 0);
    while let Some(post) = posts.next().await.map_err(explain)? {
        read += 1;
        with_views += usize::from(post.view_count().is_some());
        with_keyboard += usize::from(post.reply_markup().is_some());
    }
    println!(
        "últimas postagens lidas: {read}; com contagem de visualizações: {with_views}; com botões: {with_keyboard}"
    );
    Ok(())
}

/// Ends the session on the server and removes it from this folder. The API
/// credentials stay, so that the next login does not ask for them.
pub async fn logout(link: Link, data: &Path) -> Result<(), Failure> {
    if link.client.is_authorized().await.map_err(explain)? {
        link.client.sign_out().await.map_err(explain)?;
        println!("Sessão encerrada no servidor.");
    } else {
        println!("Não havia sessão ativa no servidor.");
    }
    let credentials = (link.session.meta("api_id")?, link.session.meta("api_hash")?);
    link.close().await;
    for suffix in ["", "-wal", "-shm"] {
        let mut file = data.join("device.db").into_os_string();
        file.push(suffix);
        let _ = std::fs::remove_file(file);
    }
    if let (Some(id), Some(hash)) = credentials {
        let store = crate::link::open_store(data)?;
        store.set_meta("api_id", &id)?;
        store.set_meta("api_hash", &hash)?;
    }
    println!("Sessão removida desta pasta; as credenciais da API foram mantidas.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(photo: bool) -> StoredFile {
        StoredFile {
            photo,
            id: -5_000_000_000_000_001,
            access_hash: i64::MIN,
            file_reference: vec![0, 1, 0xfe, 0xff],
            thumb_size: if photo { "y".to_owned() } else { String::new() },
            dc_id: 4,
            size: 123_456,
            message: 77,
            checksum: u64::MAX,
        }
    }

    #[test]
    fn a_stored_file_comes_back_as_it_went() {
        for photo in [true, false] {
            let file = file(photo);
            assert_eq!(StoredFile::decode(&file.encode()), Some(file));
        }
        assert_eq!(StoredFile::decode(""), None);
        assert_eq!(StoredFile::decode("2|1|1|1||y|4|1|1|1"), None);
        assert_eq!(StoredFile::decode("1|1|1|1|abc|y|4|1|1|1"), None);
    }

    #[test]
    fn a_stored_file_is_enough_to_ask_for_the_bytes() {
        let photo = file(true);
        let Some(tl::enums::InputFileLocation::InputPhotoFileLocation(location)) = photo.to_raw_input_location() else {
            panic!("a photo is asked for as a photo");
        };
        assert_eq!(
            (location.id, location.access_hash, location.thumb_size.as_str()),
            (photo.id, photo.access_hash, "y")
        );
        assert_eq!(location.file_reference, photo.file_reference);

        let document = file(false);
        assert!(matches!(
            document.to_raw_input_location(),
            Some(tl::enums::InputFileLocation::InputDocumentFileLocation(_))
        ));
        assert_eq!(StoredFile::capture(&document, 9).map(|again| again.message), Some(9));
    }

    #[test]
    fn the_ids_of_what_was_sent_are_found_in_either_answer() {
        let short = tl::enums::Updates::UpdateShortSentMessage(tl::types::UpdateShortSentMessage {
            out: true,
            id: 41,
            pts: 1,
            pts_count: 1,
            date: 0,
            media: None,
            entities: None,
            ttl_period: None,
        });
        assert_eq!(sent_ids(&short, 7), vec![41]);

        let full = tl::enums::Updates::Updates(tl::types::Updates {
            updates: vec![
                tl::types::UpdateMessageId { id: 42, random_id: 7 }.into(),
                tl::types::UpdateMessageId { id: 43, random_id: 8 }.into(),
            ],
            users: Vec::new(),
            chats: Vec::new(),
            date: 0,
            seq: 0,
        });
        assert_eq!(sent_ids(&full, 7), vec![42]);
        assert_eq!(tl_name(&full), "updates");
    }
}
