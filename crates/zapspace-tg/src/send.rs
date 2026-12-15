//! What goes out: texts, files, contact cards and messages passed on. One at a time,
//! in the order they were handed over, so that a chat keeps its order.

use std::path::Path;
use std::sync::Arc;

use grammers_client::{InvocationError, tl};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use zapspace_model::{
    Change, Extra, Jid, LinkPreview, MessageChange, MessageId, MessageKind, OutgoingMedia, Timestamp,
};
use zapspace_wa::{Command, Event, Reply, SendRefusal};

use crate::convert;
use crate::media::Note;
use crate::peers::{GENERAL, channel_dialog_id, dialog_id};
use crate::session::Ctx;
use crate::wire::Wire;

/// The size of a part of a file that goes up.
const PART: usize = 512 * 1024;
/// From this size on a file goes up as a big one.
const BIG: u64 = 10 * 1024 * 1024;
/// The biggest file the service takes from an account without a subscription.
const LARGEST: u64 = 2000 * 1024 * 1024;

/// Why something did not go out.
enum Failure {
    /// It may go at another time.
    Rejected,
    /// The service will not take it.
    Refused(SendRefusal),
}

/// What the service made of a message it took.
struct Sent {
    number: Option<i32>,
    timestamp: Timestamp,
    raw: Option<Vec<u8>>,
    /// The page the service made of the address in the words, as its answer tells it.
    page: Option<LinkPreview>,
}

/// The number the service tells a message apart by when it is sent twice: made of the
/// id the program gave it, so that sending it again does not make another.
pub fn random_id(id: &MessageId) -> i64 {
    fnv(id.as_str().as_bytes()) as i64
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

fn failure(error: &InvocationError) -> Failure {
    const FORBIDDEN: [&str; 14] = [
        "CHAT_WRITE_FORBIDDEN",
        "CHAT_SEND_*",
        "CHAT_RESTRICTED",
        "CHAT_ADMIN_REQUIRED",
        "CHAT_GUEST_SEND_FORBIDDEN",
        "CHANNEL_PRIVATE",
        "USER_IS_BLOCKED",
        "YOU_BLOCKED_USER",
        "USER_BANNED_IN_CHANNEL",
        "INPUT_USER_DEACTIVATED",
        "PRIVACY_PREMIUM_REQUIRED",
        "VOICE_MESSAGES_FORBIDDEN",
        "ALLOW_PAYMENT_REQUIRED*",
        "PEER_ID_INVALID",
    ];
    if FORBIDDEN.iter().any(|name| error.is(name)) {
        Failure::Refused(SendRefusal::NotAllowed)
    } else if error.is("FILE_PARTS_INVALID") || error.is("*_TOO_BIG") || error.is("*_TOO_LARGE") {
        Failure::Refused(SendRefusal::TooLarge)
    } else {
        Failure::Rejected
    }
}

/// Takes what is handed over and sends it, one at a time, until the session ends.
pub async fn run<W: Wire>(ctx: Arc<Ctx<W>>, mut queue: mpsc::UnboundedReceiver<Command>) {
    while let Some(command) = queue.recv().await {
        let (chat, id) = match &command {
            Command::SendText { chat, id, .. }
            | Command::SendContact { chat, id, .. }
            | Command::SendMedia { chat, id, .. }
            | Command::Forward { chat, id, .. } => (chat.clone(), id.clone()),
            _ => continue,
        };
        // Words sent before the program had the page of their address to show: the one
        // the service made of it is taken from its answer.
        let words = match &command {
            Command::SendText { text, link: None, bare_link: false, .. } => Some(text.clone()),
            _ => None,
        };
        // Words that go with signs that dress them ("*bold*") are kept, once sent, as the
        // service keeps them: without the signs, with what they say beside the words.
        let dressed = match &command {
            Command::SendText { text, link, bare_link, .. } => convert::signed(text).map(|(text, spans, _)| {
                (text, Extra { spans, link: link.clone().map(Box::new), bare_link: *bare_link, ..Extra::default() })
            }),
            Command::SendMedia { media, .. } => {
                let signed = media.caption.as_deref().and_then(convert::signed);
                signed.map(|(text, spans, _)| (text, Extra { spans, ..Extra::default() }))
            }
            _ => None,
        };
        let waiting = ctx.state().cancelled.remove(&id);
        let outcome = if waiting { Err(Failure::Rejected) } else { one(&ctx, command).await };
        // Given up on by the person, before its turn or on its way: nothing to tell them.
        let given_up = ctx.state().cancelled.remove(&id) || waiting;
        let mut page = None;
        let mut rewritten = None;
        let event = match outcome {
            Ok(sent) => {
                rewritten = dressed.zip(sent.number).map(|((text, mut extra), number)| {
                    // The page the service made of the address in them comes along.
                    if extra.link.is_none() && !extra.bare_link {
                        extra.link = sent.page.clone().map(Box::new);
                    }
                    (chat.clone(), text, extra, number)
                });
                page = sent.page.zip(words).zip(sent.number).map(|found| (chat.clone(), found));
                Event::Accepted {
                    chat,
                    id,
                    timestamp: sent.timestamp,
                    raw: sent.raw,
                    server_id: sent.number.map(convert::id_of),
                }
            }
            Err(Failure::Rejected) if given_up => Event::Rejected { chat, id },
            Err(Failure::Rejected) => Event::Refused { chat, id, reason: SendRefusal::Failed },
            Err(Failure::Refused(reason)) => Event::Refused { chat, id, reason },
        };
        if !ctx.tell(event).await {
            return;
        }
        if let Some((chat, text, extra, number)) = rewritten {
            let change = Change::Rewritten { text: Some(text), extra: Some(extra), edited: false };
            let change = MessageChange { chat, id: convert::id_of(number), by: ctx.me_jid(), by_me: true, change };
            if !ctx.tell(Event::Changes { changes: vec![change], committed: None }).await {
                return;
            }
        } else if let Some((chat, ((link, text), number))) = page {
            let extra = Extra { link: Some(Box::new(link)), ..Extra::default() };
            let change = Change::Rewritten { text: Some(text), extra: Some(extra), edited: false };
            let change = MessageChange { chat, id: convert::id_of(number), by: ctx.me_jid(), by_me: true, change };
            if !ctx.tell(Event::Changes { changes: vec![change], committed: None }).await {
                return;
            }
        }
    }
}

async fn one<W: Wire>(ctx: &Ctx<W>, command: Command) -> Result<Sent, Failure> {
    match command {
        Command::SendText { chat, id, text, reply, bare_link, .. } => {
            text_message(ctx, &chat, &id, text, reply, bare_link).await
        }
        Command::SendContact { chat, id, name, phone } => {
            let media = tl::types::InputMediaContact {
                phone_number: phone,
                first_name: name,
                last_name: String::new(),
                vcard: String::new(),
            };
            with_media(ctx, &chat, &id, media.into(), String::new()).await
        }
        Command::SendMedia { chat, id, media } => {
            let caption = media.caption.clone().unwrap_or_default();
            let uploaded = upload(ctx, &chat, &id, &media).await?;
            with_media(ctx, &chat, &id, uploaded, caption).await
        }
        Command::Forward { chat, id, text, raw } => forward(ctx, &chat, &id, text, raw).await,
        _ => Err(Failure::Rejected),
    }
}

/// The topic a message to a chat goes under, when the chat is a topic other than "General":
/// what is under no topic is in that one.
fn topic_of(chat: &Jid) -> Option<i32> {
    chat.topic_number().filter(|topic| *topic != GENERAL)
}

/// What a message answers: the message picked, inside the topic it is written in.
/// `elsewhere` names the chat the answered message is in when it is another one (a
/// message of a group answered in private); without it such an answer goes as a
/// message that answers nothing, since its number means nothing in this chat.
fn answering(
    chat: &Jid,
    reply: Option<&Reply>,
    elsewhere: Option<tl::enums::InputPeer>,
) -> Option<tl::enums::InputReplyTo> {
    let abroad = reply.is_some_and(|reply| reply.quote.origin.is_some());
    let answered =
        reply.filter(|_| !abroad || elsewhere.is_some()).and_then(|reply| convert::number_of(&reply.quote.id));
    let topic = topic_of(chat);
    Some(
        tl::types::InputReplyToMessage {
            reply_to_msg_id: answered.or(topic)?,
            top_msg_id: topic,
            reply_to_peer_id: elsewhere.filter(|_| answered.is_some()),
            quote_text: None,
            quote_entities: None,
            quote_offset: None,
            monoforum_peer_id: None,
            todo_item_id: None,
            poll_option: None,
            quote_rich: None,
        }
        .into(),
    )
}

async fn text_message<W: Wire>(
    ctx: &Ctx<W>,
    chat: &Jid,
    id: &MessageId,
    text: String,
    reply: Option<Reply>,
    bare_link: bool,
) -> Result<Sent, Failure> {
    let peer = ctx.peer(chat).ok_or(Failure::Refused(SendRefusal::NotAllowed))?;
    // The group a message answered in private is in, as the service names it.
    let elsewhere = reply
        .as_ref()
        .and_then(|reply| reply.quote.origin.as_ref())
        .and_then(|origin| ctx.peer(&origin.forum().unwrap_or_else(|| origin.clone())));
    let abroad = elsewhere.is_some();
    let (text, entities) = match convert::signed(&text) {
        Some((words, _, entities)) => (words, Some(entities).filter(|entities| !entities.is_empty())),
        None => (text, None),
    };
    let mut request = tl::functions::messages::SendMessage {
        // The page of an address is made by the service: all there is to say is not to.
        no_webpage: bare_link,
        silent: false,
        background: false,
        clear_draft: true,
        peer,
        reply_to: answering(chat, reply.as_ref(), elsewhere),
        message: text,
        random_id: random_id(id),
        reply_markup: None,
        entities,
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
    let answer = match ctx.wire.invoke(&request).await {
        Ok(answer) => answer,
        // A group that does not let its messages out (protected content, a private group
        // the other side is not in) refuses the quote: the words go without it.
        Err(error)
            if abroad && matches!(error, InvocationError::Rpc(_)) && matches!(failure(&error), Failure::Rejected) =>
        {
            request.reply_to = answering(chat, None, None);
            ctx.wire.invoke(&request).await.map_err(|error| failure(&error))?
        }
        Err(error) => return Err(failure(&error)),
    };
    Ok(taken(ctx, chat, id, answer).await)
}

async fn with_media<W: Wire>(
    ctx: &Ctx<W>,
    chat: &Jid,
    id: &MessageId,
    media: tl::enums::InputMedia,
    caption: String,
) -> Result<Sent, Failure> {
    let peer = ctx.peer(chat).ok_or(Failure::Refused(SendRefusal::NotAllowed))?;
    let (caption, entities) = match convert::signed(&caption) {
        Some((words, _, entities)) => (words, Some(entities).filter(|entities| !entities.is_empty())),
        None => (caption, None),
    };
    let request = tl::functions::messages::SendMedia {
        silent: false,
        background: false,
        clear_draft: false,
        noforwards: false,
        update_stickersets_order: false,
        invert_media: false,
        allow_paid_floodskip: false,
        peer,
        reply_to: answering(chat, None, None),
        media,
        message: caption,
        random_id: random_id(id),
        reply_markup: None,
        entities,
        schedule_date: None,
        schedule_repeat_period: None,
        send_as: None,
        quick_reply_shortcut: None,
        effect: None,
        allow_paid_stars: None,
        suggested_post: None,
    };
    let answer = ctx.wire.invoke(&request).await.map_err(|error| failure(&error))?;
    Ok(taken(ctx, chat, id, answer).await)
}

/// The chat a note says a message is in, as a request names it.
pub fn peer_of_dialog<W: Wire>(ctx: &Ctx<W>, dialog: i64) -> Option<tl::enums::InputPeer> {
    let jid = if dialog > 0 {
        Jid::tg_user(dialog)
    } else if dialog > channel_dialog_id(0) {
        Jid::tg_chat(-dialog)
    } else {
        // Whether it is a channel or a group makes no difference to how it is named.
        Jid::tg_super(-dialog + channel_dialog_id(0))
    };
    ctx.peer(&jid)
}

async fn forward<W: Wire>(
    ctx: &Ctx<W>,
    chat: &Jid,
    id: &MessageId,
    text: Option<String>,
    raw: Option<Vec<u8>>,
) -> Result<Sent, Failure> {
    let from = raw.as_deref().and_then(Note::decode).and_then(|note| Some((peer_of_dialog(ctx, note.chat)?, note)));
    let Some((from_peer, note)) = from else {
        // Nothing says where it is on the service: its words go as a message of their own.
        return match text.filter(|text| !text.trim().is_empty()) {
            Some(text) => text_message(ctx, chat, id, text, None, false).await,
            None => Err(Failure::Rejected),
        };
    };
    let to_peer = ctx.peer(chat).ok_or(Failure::Refused(SendRefusal::NotAllowed))?;
    let request = tl::functions::messages::ForwardMessages {
        silent: false,
        background: false,
        with_my_score: false,
        drop_author: false,
        drop_media_captions: false,
        noforwards: false,
        allow_paid_floodskip: false,
        from_ephemeral: false,
        from_peer,
        id: vec![note.message],
        random_id: vec![random_id(id)],
        to_peer,
        top_msg_id: topic_of(chat),
        reply_to: None,
        schedule_date: None,
        schedule_repeat_period: None,
        send_as: None,
        quick_reply_shortcut: None,
        effect: None,
        video_timestamp: None,
        allow_paid_stars: None,
        suggested_post: None,
    };
    let answer = ctx.wire.invoke(&request).await.map_err(|error| failure(&error))?;
    Ok(taken(ctx, chat, id, answer).await)
}

/// Reads, in what the service answered to a send, the number it gave the message,
/// when it was sent and what is to be kept of it.
async fn taken<W: Wire>(ctx: &Ctx<W>, chat: &Jid, id: &MessageId, answer: tl::enums::Updates) -> Sent {
    let random = random_id(id);
    let plain = |number: i32| dialog_id(chat).map(|chat| Note { chat, message: number, file: None }.encode());
    let (updates, users, chats) = match answer {
        tl::enums::Updates::UpdateShortSentMessage(sent) => {
            // All that comes back is its number, and the page of its address when there is one.
            let (page, picture) = match &sent.media {
                Some(tl::enums::MessageMedia::WebPage(media)) => convert::page(&media.webpage).unzip(),
                _ => (None, None),
            };
            let raw = dialog_id(chat).map(|chat| Note { chat, message: sent.id, file: picture.flatten() }.encode());
            return Sent { number: Some(sent.id), timestamp: convert::moment(sent.date, sent.id), raw, page };
        }
        tl::enums::Updates::Updates(all) => (all.updates, all.users, all.chats),
        tl::enums::Updates::Combined(all) => (all.updates, all.users, all.chats),
        tl::enums::Updates::UpdateShort(short) => (vec![short.update], Vec::new(), Vec::new()),
        _ => (Vec::new(), Vec::new(), Vec::new()),
    };
    let new: Vec<&tl::enums::Message> = updates
        .iter()
        .filter_map(|update| match update {
            tl::enums::Update::NewMessage(new) => Some(&new.message),
            tl::enums::Update::NewChannelMessage(new) => Some(&new.message),
            _ => None,
        })
        .collect();
    let told = updates.iter().find_map(|update| match update {
        tl::enums::Update::MessageId(numbered) if numbered.random_id == random => Some(numbered.id),
        _ => None,
    });
    // The stream of updates may have said it first.
    let number = told.or_else(|| ctx.state().numbered.remove(&random));
    ctx.state().numbered.remove(&random);
    let book = ctx.book(&users, &chats);
    ctx.learn(&book).await;
    let message = new
        .iter()
        .filter_map(|raw| convert::message(raw, &book))
        .map(|parsed| parsed.message)
        .find(|message| number.is_none_or(|number| message.id == convert::id_of(number)));
    let number = number.or_else(|| message.as_ref().and_then(|message| convert::number_of(&message.id)));
    let page = message.as_ref().and_then(|message| message.extra.as_ref()?.link.as_deref().cloned());
    Sent {
        number,
        timestamp: message.as_ref().map_or_else(Timestamp::now, |message| message.timestamp),
        raw: message.and_then(|message| message.raw).or_else(|| number.and_then(plain)),
        page,
    }
}

/// The loudness of a voice note as the service packs it: five bits a level.
fn pack_waveform(levels: &[u8]) -> Vec<u8> {
    let mut packed = vec![0u8; (levels.len() * 5).div_ceil(8)];
    for (index, level) in levels.iter().enumerate() {
        let value = u16::from((u32::from(*level).min(100) * 31 / 100) as u8);
        let bit = index * 5;
        let shifted = value << (bit % 8);
        packed[bit / 8] |= shifted as u8;
        if let Some(next) = packed.get_mut(bit / 8 + 1) {
            *next |= (shifted >> 8) as u8;
        }
    }
    packed
}

/// What says, beside a file, what kind of thing it is.
fn attributes(media: &OutgoingMedia, name: &str) -> Vec<tl::enums::DocumentAttribute> {
    let info = &media.info;
    let pixels = |value: u32| i32::try_from(value).unwrap_or(0);
    let mut attributes: Vec<tl::enums::DocumentAttribute> =
        vec![tl::types::DocumentAttributeFilename { file_name: name.to_owned() }.into()];
    match media.kind {
        MessageKind::Video => attributes.push(
            tl::types::DocumentAttributeVideo {
                round_message: false,
                supports_streaming: true,
                nosound: info.animated,
                duration: f64::from(info.duration_ms) / 1000.0,
                w: pixels(info.width),
                h: pixels(info.height),
                preload_prefix_size: None,
                video_start_ts: None,
                video_codec: None,
            }
            .into(),
        ),
        MessageKind::Voice | MessageKind::Audio => attributes.push(
            tl::types::DocumentAttributeAudio {
                voice: media.kind == MessageKind::Voice,
                duration: i32::try_from(info.duration_ms.div_ceil(1000)).unwrap_or(0),
                title: None,
                performer: None,
                waveform: info.waveform.as_deref().map(pack_waveform),
            }
            .into(),
        ),
        MessageKind::Sticker => {
            attributes
                .push(tl::types::DocumentAttributeImageSize { w: pixels(info.width), h: pixels(info.height) }.into());
            attributes.push(
                tl::types::DocumentAttributeSticker {
                    mask: false,
                    alt: String::new(),
                    stickerset: tl::enums::InputStickerSet::Empty,
                    mask_coords: None,
                }
                .into(),
            );
        }
        _ => {}
    }
    if info.animated && media.kind == MessageKind::Video {
        attributes.push(tl::enums::DocumentAttribute::Animated);
    }
    attributes
}

/// Sends a file up, part by part, and says how it is named in a message.
async fn upload<W: Wire>(
    ctx: &Ctx<W>,
    chat: &Jid,
    id: &MessageId,
    media: &OutgoingMedia,
) -> Result<tl::enums::InputMedia, Failure> {
    let size = tokio::fs::metadata(&media.path).await.map_err(|_| Failure::Rejected)?.len();
    if size > LARGEST {
        return Err(Failure::Refused(SendRefusal::TooLarge));
    }
    if size == 0 {
        return Err(Failure::Rejected);
    }
    let name = media
        .info
        .file_name
        .clone()
        .or_else(|| Path::new(&media.path).file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "arquivo".to_owned());
    let file = send_parts(ctx, chat, id, &media.path, size, &name).await?;
    Ok(match media.kind {
        MessageKind::Image => tl::types::InputMediaUploadedPhoto {
            spoiler: false,
            live_photo: false,
            file,
            stickers: None,
            ttl_seconds: None,
            video: None,
        }
        .into(),
        _ => tl::types::InputMediaUploadedDocument {
            nosound_video: media.info.animated,
            force_file: media.kind == MessageKind::Document,
            spoiler: false,
            file,
            thumb: None,
            mime_type: media.info.mime.clone(),
            attributes: attributes(media, &name),
            stickers: None,
            video_cover: None,
            video_timestamp: None,
            ttl_seconds: None,
        }
        .into(),
    })
}

async fn send_parts<W: Wire>(
    ctx: &Ctx<W>,
    chat: &Jid,
    id: &MessageId,
    path: &Path,
    size: u64,
    name: &str,
) -> Result<tl::enums::InputFile, Failure> {
    let mut file = tokio::fs::File::open(path).await.map_err(|_| Failure::Rejected)?;
    // Only has to differ from the other files this account is sending now.
    let file_id = (fnv(id.as_str().as_bytes()) ^ Timestamp::now().as_millis() as u64) as i64;
    let total = i32::try_from(size.div_ceil(PART as u64)).map_err(|_| Failure::Refused(SendRefusal::TooLarge))?;
    let big = size > BIG;
    let mut said = None;
    for part in 0..total {
        if ctx.state().cancelled.contains(id) {
            return Err(Failure::Rejected);
        }
        let mut bytes = vec![0u8; PART];
        let mut filled = 0;
        while filled < PART {
            match file.read(&mut bytes[filled..]).await {
                Ok(0) => break,
                Ok(read) => filled += read,
                Err(_) => return Err(Failure::Rejected),
            }
        }
        bytes.truncate(filled);
        let taken = if big {
            let request =
                tl::functions::upload::SaveBigFilePart { file_id, file_part: part, file_total_parts: total, bytes };
            ctx.wire.invoke(&request).await
        } else {
            ctx.wire.invoke(&tl::functions::upload::SaveFilePart { file_id, file_part: part, bytes }).await
        };
        match taken {
            Ok(true) => {}
            Ok(false) => return Err(Failure::Rejected),
            Err(error) => return Err(failure(&error)),
        }
        let percent = u8::try_from((i64::from(part) + 1) * 100 / i64::from(total)).unwrap_or(100);
        if said != Some(percent) {
            said = Some(percent);
            ctx.tell(Event::Progress { chat: chat.clone(), id: id.clone(), percent }).await;
        }
    }
    Ok(if big {
        tl::types::InputFileBig { id: file_id, parts: total, name: name.to_owned() }.into()
    } else {
        tl::types::InputFile { id: file_id, parts: total, name: name.to_owned(), md5_checksum: String::new() }.into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::waveform;

    #[test]
    fn the_same_id_always_goes_with_the_same_number() {
        let id = MessageId::new("3EB0AAAA");
        assert_eq!(random_id(&id), random_id(&id));
        assert_ne!(random_id(&id), random_id(&MessageId::new("3EB0AAAB")));
        // FNV-1a of nothing is its offset basis.
        assert_eq!(fnv(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn the_loudness_of_a_voice_note_survives_being_packed() {
        let levels = [0, 100, 48, 100, 0, 22, 77];
        let unpacked = waveform(&pack_waveform(&levels)).unwrap();
        for (index, level) in levels.iter().enumerate() {
            assert!(unpacked[index].abs_diff(*level) <= 4, "{unpacked:?}");
        }
    }
}
