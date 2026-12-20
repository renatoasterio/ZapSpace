//! Everything the program asks for that is one question to the service and its
//! answer: changing a message, reading a chat, bringing a file, finding a channel,
//! pressing a button of a program.

use std::path::Path;
use std::sync::Arc;

use grammers_client::{InvocationError, tl};
use zapspace_model::{Change, ChatFlags, ChatMeta, FetchError, Jid, LinkPreview, MediaPart, MessageChange, MessageId};
use zapspace_wa::{
    BotCommand, ButtonAnswer, Command, Event, GroupEnd, GroupInfo, GroupMember, GroupRefusal, Sponsored,
};

use crate::convert;
use crate::folders;
use crate::login::turn_down;
use crate::media::{FileRef, Note, picture};
use crate::peers::{GENERAL, dialog_id, input_channel, input_user};
use crate::send::peer_of_dialog;
use crate::session::Ctx;
use crate::sync;
use crate::wire::{Wire, is_connection};

pub async fn handle<W: Wire>(ctx: Arc<Ctx<W>>, command: Command) {
    let ctx = &*ctx;
    match command {
        Command::Edit { chat, id, text } => {
            // Words with signs that dress them go without the signs, with what they say
            // beside them, and are kept the same way.
            let signed = convert::signed(&text);
            let (words, entities) = match &signed {
                Some((words, _, entities)) => (words.as_str(), Some(entities.clone())),
                None => (text.as_str(), None),
            };
            let done = edit(ctx, &chat, &id, words, entities).await;
            let change = match signed {
                Some((words, spans, _)) => {
                    let extra = zapspace_model::Extra { spans, ..Default::default() };
                    Change::Rewritten { text: Some(words), extra: Some(extra), edited: true }
                }
                None => Change::Edited(text),
            };
            changed(ctx, chat, id, done.then_some(change)).await;
        }
        Command::Revoke { chat, id } => {
            let done = revoke(ctx, &chat, &id).await;
            changed(ctx, chat, id, done.then_some(Change::Revoked)).await;
        }
        Command::Remove { chat, id, .. } => {
            let done = remove(ctx, &chat, &id).await;
            changed(ctx, chat, id, done.then_some(Change::Removed)).await;
        }
        Command::React { chat, id, emoji, .. } => {
            if react(ctx, &chat, &id, emoji.as_deref()).await {
                changed(ctx, chat, id, Some(Change::Reacted(emoji))).await;
            }
        }
        Command::MarkRead { chat, messages } => {
            let through = messages.iter().filter_map(|message| convert::number_of(&message.id)).max();
            if let Some(through) = through {
                mark_read(ctx, &chat, through).await;
            }
        }
        // Telegram has nothing that is seen a single time among what is shown here.
        Command::OpenedOnce { .. } => {}
        Command::Typing { chat } => {
            if let Some(peer) = ctx.peer(&chat) {
                let action = tl::enums::SendMessageAction::SendMessageTypingAction;
                let top_msg_id = chat.topic_number().filter(|topic| *topic != GENERAL);
                let _ = ctx.wire.invoke(&tl::functions::messages::SetTyping { peer, top_msg_id, action }).await;
            }
        }
        Command::SetPresence { online } => {
            let _ = ctx.wire.invoke(&tl::functions::account::UpdateStatus { offline: !online }).await;
        }
        Command::History { chat, before, reply } => {
            let _ = reply.send(sync::history(ctx, &chat, before.as_ref()).await);
        }
        Command::Fetch { raw, part, into, reply, .. } => {
            let _ = reply.send(fetch(ctx, &raw, part, &into).await);
        }
        Command::FetchAvatar { jid, reply } => {
            let _ = reply.send(avatar(ctx, &jid).await);
        }
        Command::LinkPage { text, reply } => {
            let _ = reply.send(link_page(ctx, text).await);
        }
        Command::LinkPicture { raw, reply } => {
            let _ = reply.send(link_picture(ctx, &raw).await);
        }
        Command::SaveFolder { id, name, chat, reply } => {
            let _ = reply.send(folders::save(ctx, id.as_deref(), &name, chat.as_ref()).await);
        }
        Command::DeleteFolder { id, reply } => {
            let _ = reply.send(folders::delete(ctx, &id).await);
        }
        Command::FolderChat { id, chat, inside, reply } => {
            let _ = reply.send(folders::chat(ctx, &id, &chat, inside).await);
        }
        Command::SetChat { meta, reply } => {
            let done = set_chat(ctx, &meta).await;
            if done {
                ctx.tell(Event::Chats(vec![meta])).await;
            }
            let _ = reply.send(done);
        }
        // A topic is not left nor taken away alone: that would be the whole group.
        Command::DeleteChat { chat, reply, .. } => {
            let _ = reply.send(!chat.is_topic() && delete_chat(ctx, &chat).await);
        }
        Command::EndGroup { chat, reply, .. } => {
            let left = !chat.is_topic() && leave(ctx, &chat).await;
            let _ = reply.send(GroupEnd { left, closed: false, deleted_everywhere: left });
        }
        Command::GroupMembers { chat, reply } => {
            let group = members(ctx, &chat).await.map(|members| GroupInfo { members, ..GroupInfo::default() });
            let _ = reply.send(group);
        }
        // Who is in a group, and what it is called, is not changed from here yet.
        Command::ChangeGroup { reply, .. } => {
            let _ = reply.send(Err(GroupRefusal::Failed));
        }
        // What is sold on Telegram is not a catalog of the account.
        Command::Catalog { reply } => {
            let _ = reply.send(Err(zapspace_wa::CatalogRefusal::NotAllowed));
        }
        Command::FindHandle { handle, reply } => {
            let _ = reply.send(find(ctx, &handle).await);
        }
        Command::FindNumber { phone, reply } => {
            let _ = reply.send(find_number(ctx, &phone).await);
        }
        Command::Join { chat, reply } => {
            let _ = reply.send(join(ctx, &chat).await);
        }
        Command::PressButton { chat, id, data, reply } => {
            let _ = reply.send(press(ctx, &chat, &id, data).await);
        }
        Command::BotCommands { chat, reply } => {
            let _ = reply.send(bot_commands(ctx, &chat).await);
        }
        Command::Sponsored { chat, reply } => {
            let _ = reply.send(sponsored(ctx, &chat).await);
        }
        Command::SponsoredSeen { token, .. } => {
            let _ = ctx.wire.invoke(&tl::functions::messages::ViewSponsoredMessage { random_id: token }).await;
        }
        Command::SponsoredClicked { token, .. } => {
            let request =
                tl::functions::messages::ClickSponsoredMessage { media: false, fullscreen: false, random_id: token };
            let _ = ctx.wire.invoke(&request).await;
        }
        Command::CallLog => {
            if let Some(calls) = call_log(ctx).await {
                ctx.tell(Event::CallLog(calls)).await;
            }
        }
        // What only other services have: statuses, calls, their settings.
        other => turn_down(other, &ctx.events).await,
    }
}

/// Says how a change the user asked for ended: done, by this account, or refused.
async fn changed<W: Wire>(ctx: &Ctx<W>, chat: Jid, id: MessageId, change: Option<Change>) {
    let event = match change {
        Some(change) => {
            let change = MessageChange { chat, id, by: ctx.me_jid(), by_me: true, change };
            Event::Changes { changes: vec![change], committed: None }
        }
        None => Event::ChangeRefused { chat, id },
    };
    ctx.tell(event).await;
}

async fn edit<W: Wire>(
    ctx: &Ctx<W>,
    chat: &Jid,
    id: &MessageId,
    text: &str,
    entities: Option<Vec<tl::enums::MessageEntity>>,
) -> bool {
    let (Some(peer), Some(number)) = (ctx.peer(chat), convert::number_of(id)) else { return false };
    let request = tl::functions::messages::EditMessage {
        no_webpage: false,
        invert_media: false,
        peer,
        id: number,
        message: Some(text.to_owned()),
        media: None,
        reply_markup: None,
        entities: entities.filter(|entities| !entities.is_empty()),
        schedule_date: None,
        schedule_repeat_period: None,
        quick_reply_shortcut_id: None,
        rich_message: None,
    };
    match ctx.wire.invoke(&request).await {
        Ok(_) => true,
        // The words are the ones it has already.
        Err(error) => error.is("MESSAGE_NOT_MODIFIED"),
    }
}

async fn revoke<W: Wire>(ctx: &Ctx<W>, chat: &Jid, id: &MessageId) -> bool {
    let Some(number) = convert::number_of(id) else { return false };
    match input_channel(&*ctx.store, chat) {
        Some(channel) => {
            ctx.wire.invoke(&tl::functions::channels::DeleteMessages { channel, id: vec![number] }).await.is_ok()
        }
        None if chat.tg_id().is_some() && ctx.peer(chat).is_some() => {
            let request = tl::functions::messages::DeleteMessages { revoke: true, id: vec![number] };
            ctx.wire.invoke(&request).await.is_ok()
        }
        None => false,
    }
}

/// Takes a message out of the account's own list, on every device of it. The service
/// has this only for the conversations with people and the small groups: what is said
/// in a big group or in a channel is one copy for everybody, and stays.
async fn remove<W: Wire>(ctx: &Ctx<W>, chat: &Jid, id: &MessageId) -> bool {
    let Some(number) = convert::number_of(id) else { return false };
    if !matches!(chat.server(), Jid::TG_USER | Jid::TG_CHAT) || ctx.peer(chat).is_none() {
        return false;
    }
    let request = tl::functions::messages::DeleteMessages { revoke: false, id: vec![number] };
    ctx.wire.invoke(&request).await.is_ok()
}

async fn react<W: Wire>(ctx: &Ctx<W>, chat: &Jid, id: &MessageId, emoji: Option<&str>) -> bool {
    let (Some(peer), Some(number)) = (ctx.peer(chat), convert::number_of(id)) else { return false };
    let reaction =
        emoji.map(|emoji| vec![tl::types::ReactionEmoji { emoticon: emoji.to_owned() }.into()]).unwrap_or_default();
    let request = tl::functions::messages::SendReaction {
        big: false,
        add_to_recent: true,
        peer,
        msg_id: number,
        reaction: Some(reaction),
    };
    ctx.wire.invoke(&request).await.is_ok()
}

async fn mark_read<W: Wire>(ctx: &Ctx<W>, chat: &Jid, through: i32) {
    {
        let mut state = ctx.state();
        let read = state.read_inbox.entry(chat.clone()).or_insert(0);
        if *read >= through {
            return;
        }
        *read = through;
    }
    if let (Some(topic), Some(peer)) = (chat.topic_number(), ctx.peer(chat)) {
        let request = tl::functions::messages::ReadDiscussion { peer, msg_id: topic, read_max_id: through };
        if ctx.wire.invoke(&request).await.is_ok() || topic != GENERAL {
            return;
        }
        // "General" is no thread of replies on every server: what is read of the group reads it.
    }
    match input_channel(&*ctx.store, chat) {
        Some(channel) => {
            let _ = ctx.wire.invoke(&tl::functions::channels::ReadHistory { channel, max_id: through }).await;
        }
        None => {
            if let Some(peer) = ctx.peer(chat) {
                let _ = ctx.wire.invoke(&tl::functions::messages::ReadHistory { peer, max_id: through }).await;
            }
        }
    }
}

fn fetch_error(error: &InvocationError) -> FetchError {
    if error.is("FILE_REFERENCE_*") || error.is("FILE_ID_INVALID") || error.is("LOCATION_INVALID") {
        FetchError::Gone
    } else if matches!(error, InvocationError::Rpc(_)) {
        FetchError::Failed
    } else {
        FetchError::Offline
    }
}

/// Brings the file of a message into `into`. The proof that the file was seen in a
/// message runs out: when it has, the message is asked for again and gives a new one.
async fn fetch<W: Wire>(ctx: &Ctx<W>, raw: &[u8], part: MediaPart, into: &Path) -> Result<(), FetchError> {
    if part != MediaPart::Main {
        return Err(FetchError::NotMedia);
    }
    let note = Note::decode(raw).ok_or(FetchError::NotMedia)?;
    let file = note.file.clone().ok_or(FetchError::NotMedia)?;
    // Next to where it goes, so that putting it in place is a rename.
    let mut partial = into.as_os_str().to_owned();
    partial.push(".part");
    let partial = Path::new(&partial);
    let mut outcome = ctx.wire.download(&file.remote(), partial).await;
    if outcome.as_ref().is_err_and(is_connection) {
        // A line that broke with the file half way: the next request makes another.
        let _ = tokio::fs::remove_file(partial).await;
        outcome = ctx.wire.download(&file.remote(), partial).await;
    }
    if outcome.as_ref().is_err_and(|error| error.is("FILE_REFERENCE_*")) {
        let _ = tokio::fs::remove_file(partial).await;
        outcome = match renewed(ctx, &note).await {
            Some(file) => ctx.wire.download(&file.remote(), partial).await,
            None => {
                return Err(FetchError::Gone);
            }
        };
    }
    let moved = match &outcome {
        Ok(()) => tokio::fs::rename(partial, into).await.is_ok(),
        Err(_) => false,
    };
    if !moved {
        let _ = tokio::fs::remove_file(partial).await;
    }
    match outcome {
        Ok(()) if moved => Ok(()),
        Ok(()) => Err(FetchError::Failed),
        Err(error) => {
            tracing::warn!(%error, photo = file.photo, dc = file.dc, "a file of Telegram could not be downloaded");
            Err(fetch_error(&error))
        }
    }
}

/// The most calls asked for at once: the newest of the history.
const CALLS: i32 = 100;

/// The account's history of calls, as the lines Telegram leaves of them in the chats:
/// the newest, from every chat at once. `None` when the server could not be asked.
async fn call_log<W: Wire>(ctx: &Ctx<W>) -> Option<Vec<zapspace_model::CallRecord>> {
    let request = tl::functions::messages::Search {
        peer: tl::enums::InputPeer::Empty,
        q: String::new(),
        from_id: None,
        saved_peer_id: None,
        saved_reaction: None,
        top_msg_id: None,
        filter: tl::types::InputMessagesFilterPhoneCalls { missed: false }.into(),
        min_date: 0,
        max_date: 0,
        offset_id: 0,
        add_offset: 0,
        limit: CALLS,
        max_id: 0,
        min_id: 0,
        hash: 0,
    };
    let (messages, _, chats, users) = sync::unpack(ctx.wire.invoke(&request).await.ok()?);
    let book = ctx.book(&users, &chats);
    ctx.learn(&book).await;
    Some(messages.iter().filter_map(|raw| convert::call_record(raw, &book)).collect())
}

/// Asks for a message again, for what it says of its file now.
async fn renewed<W: Wire>(ctx: &Ctx<W>, note: &Note) -> Option<FileRef> {
    let ids = vec![tl::types::InputMessageId { id: note.message }.into()];
    let answer = match peer_of_dialog(ctx, note.chat)? {
        tl::enums::InputPeer::Channel(channel) => {
            let channel =
                tl::types::InputChannel { channel_id: channel.channel_id, access_hash: channel.access_hash }.into();
            ctx.wire.invoke(&tl::functions::channels::GetMessages { channel, id: ids }).await.ok()?
        }
        _ => ctx.wire.invoke(&tl::functions::messages::GetMessages { id: ids }).await.ok()?,
    };
    let (messages, _, chats, users) = sync::unpack(answer);
    let book = ctx.book(&users, &chats);
    let found = messages.iter().filter_map(|raw| convert::message(raw, &book)).next()?;
    let again = Note::decode(found.message.raw.as_deref()?)?;
    again.file.filter(|_| again.message == note.message)
}

/// The page the service makes of the address in `text`, as it would go with the
/// message: asked before sending, to show it while the message is written. Nothing is
/// asked of the site from here; the service is the one that reads it.
async fn link_page<W: Wire>(ctx: &Ctx<W>, text: String) -> Option<LinkPreview> {
    let request = tl::functions::messages::GetWebPagePreview { message: text, entities: None };
    let tl::enums::messages::WebPagePreview::Preview(answer) = ctx.wire.invoke(&request).await.ok()?;
    let tl::enums::MessageMedia::WebPage(media) = answer.media else { return None };
    let (mut page, picture) = convert::page(&media.webpage)?;
    if let Some(file) = picture.filter(|file| file.size <= LinkPreview::PICTURE_BYTES as u64) {
        page.thumbnail = ctx.wire.fetch(&file.remote()).await.ok().filter(|bytes| !bytes.is_empty());
    }
    Some(page)
}

/// The picture of the page that came with a message, which the service keeps apart.
async fn link_picture<W: Wire>(ctx: &Ctx<W>, raw: &[u8]) -> Option<Vec<u8>> {
    let note = Note::decode(raw)?;
    let file = note.file.clone().filter(|file| file.photo && file.size <= LinkPreview::PICTURE_BYTES as u64)?;
    let mut outcome = ctx.wire.fetch(&file.remote()).await;
    if outcome.as_ref().is_err_and(|error| error.is("FILE_REFERENCE_*")) {
        outcome = ctx.wire.fetch(&renewed(ctx, &note).await?.remote()).await;
    }
    outcome.ok().filter(|bytes| !bytes.is_empty())
}

async fn avatar<W: Wire>(ctx: &Ctx<W>, jid: &Jid) -> Result<Option<Vec<u8>>, ()> {
    let Some(dialog) = dialog_id(jid) else { return Ok(None) };
    let Some((photo_id, dc)) = ctx.store.picture(dialog).map_err(|_| ())? else { return Ok(None) };
    let Some(peer) = ctx.peer(jid) else { return Ok(None) };
    match ctx.wire.fetch(&picture(peer, photo_id, dc)).await {
        Ok(bytes) if bytes.is_empty() => Ok(None),
        Ok(bytes) => Ok(Some(bytes)),
        Err(InvocationError::Rpc(_)) => Ok(None),
        Err(_) => Err(()),
    }
}

async fn set_chat<W: Wire>(ctx: &Ctx<W>, meta: &ChatMeta) -> bool {
    let Some(peer) = ctx.peer(&meta.jid) else { return false };
    // A topic is only silenced on its own: pinning and putting away are the whole group's.
    let topic = meta.jid.topic_number();
    if topic.is_some() && (meta.pinned.is_some() || meta.archived.is_some()) {
        return false;
    }
    let mut done = true;
    if let Some(pinned) = meta.pinned {
        let peer = tl::types::InputDialogPeer { peer: peer.clone() }.into();
        done &= ctx.wire.invoke(&tl::functions::messages::ToggleDialogPin { pinned, peer }).await.unwrap_or(false);
    }
    if let Some(until) = meta.muted_until {
        let mute_until = match until {
            None => 0,
            Some(until) => i32::try_from(until.as_secs()).unwrap_or(i32::MAX),
        };
        let notify: tl::enums::InputNotifyPeer = match topic {
            Some(top_msg_id) => tl::types::InputNotifyForumTopic { peer: peer.clone(), top_msg_id }.into(),
            None => tl::types::InputNotifyPeer { peer: peer.clone() }.into(),
        };
        let request = tl::functions::account::UpdateNotifySettings {
            peer: notify,
            settings: tl::types::InputPeerNotifySettings {
                show_previews: None,
                silent: None,
                mute_until: Some(mute_until),
                sound: None,
                stories_muted: None,
                stories_hide_sender: None,
                stories_sound: None,
            }
            .into(),
        };
        done &= ctx.wire.invoke(&request).await.unwrap_or(false);
    }
    if let Some(archived) = meta.archived {
        let folder_peers = vec![tl::types::InputFolderPeer { peer, folder_id: i32::from(archived) }.into()];
        done &= ctx.wire.invoke(&tl::functions::folders::EditPeerFolders { folder_peers }).await.is_ok();
    }
    done
}

/// Takes everything of a chat away from the account's list, in every device of it.
async fn clear<W: Wire>(ctx: &Ctx<W>, chat: &Jid) -> bool {
    let Some(peer) = ctx.peer(chat) else { return false };
    // The service takes it away in pieces, and says when one is left.
    for _ in 0..50 {
        let request = tl::functions::messages::DeleteHistory {
            just_clear: false,
            revoke: false,
            peer: peer.clone(),
            max_id: 0,
            min_date: None,
            max_date: None,
        };
        match ctx.wire.invoke(&request).await {
            Ok(tl::enums::messages::AffectedHistory::History(done)) if done.offset <= 0 => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    true
}

async fn delete_chat<W: Wire>(ctx: &Ctx<W>, chat: &Jid) -> bool {
    if chat.is_person() { clear(ctx, chat).await } else { leave(ctx, chat).await }
}

/// Leaves a group or a channel, which takes it out of the list of chats too.
async fn leave<W: Wire>(ctx: &Ctx<W>, chat: &Jid) -> bool {
    if let Some(channel) = input_channel(&*ctx.store, chat) {
        return match ctx.wire.invoke(&tl::functions::channels::LeaveChannel { channel }).await {
            Ok(_) => true,
            // It was only being looked at.
            Err(error) => error.is("USER_NOT_PARTICIPANT"),
        };
    }
    let Some(chat_id) = chat.tg_id().filter(|_| chat.server() == Jid::TG_CHAT) else { return false };
    let request = tl::functions::messages::DeleteChatUser {
        revoke_history: false,
        chat_id,
        user_id: tl::enums::InputUser::UserSelf,
    };
    match ctx.wire.invoke(&request).await {
        Ok(_) => {}
        Err(error) if error.is("USER_NOT_PARTICIPANT") => {}
        Err(_) => return false,
    }
    clear(ctx, chat).await
}

async fn members<W: Wire>(ctx: &Ctx<W>, chat: &Jid) -> Result<Vec<GroupMember>, ()> {
    let (users, chats) = match input_channel(&*ctx.store, chat) {
        Some(channel) => {
            let request = tl::functions::channels::GetParticipants {
                channel,
                filter: tl::enums::ChannelParticipantsFilter::ChannelParticipantsRecent,
                offset: 0,
                limit: 200,
                hash: 0,
            };
            match ctx.wire.invoke(&request).await.map_err(|_| ())? {
                tl::enums::channels::ChannelParticipants::Participants(answer) => (answer.users, answer.chats),
                tl::enums::channels::ChannelParticipants::NotModified => (Vec::new(), Vec::new()),
            }
        }
        None => {
            let chat_id = chat.tg_id().filter(|_| chat.server() == Jid::TG_CHAT).ok_or(())?;
            let tl::enums::messages::ChatFull::Full(answer) =
                ctx.wire.invoke(&tl::functions::messages::GetFullChat { chat_id }).await.map_err(|_| ())?;
            (answer.users, answer.chats)
        }
    };
    let book = ctx.book(&users, &chats);
    ctx.learn(&book).await;
    Ok(users
        .iter()
        .filter_map(|user| match user {
            tl::enums::User::User(user) if !user.deleted => Some(GroupMember {
                jid: Jid::tg_user(user.id),
                phone: user.phone.clone().filter(|phone| !phone.is_empty()),
                hushed: false,
                admin: false,
                own: false,
            }),
            _ => None,
        })
        .collect())
}

/// What the service says when nobody answers by what was typed.
const NOBODY: [&str; 4] = ["USERNAME_NOT_OCCUPIED", "USERNAME_INVALID", "PHONE_NOT_OCCUPIED", "PHONE_NUMBER_INVALID"];

/// What somebody typed to find a chat by.
#[derive(Debug, PartialEq, Eq)]
enum Sought {
    Nothing,
    /// A name chosen on the service, without its "@" and without the address it came in.
    Name(String),
    /// A phone number, in digits. No name is made only of them.
    Phone(String),
}

impl Sought {
    fn of(typed: &str) -> Self {
        let typed = typed.trim();
        let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
        let only_a_number = typed.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c));
        if only_a_number {
            return if digits.len() >= 7 { Self::Phone(digits) } else { Self::Nothing };
        }
        let name = ["https://", "http://"].iter().find_map(|scheme| typed.strip_prefix(scheme)).unwrap_or(typed);
        let name = ["t.me/", "telegram.me/"].iter().find_map(|site| name.strip_prefix(site)).unwrap_or(name);
        let name = name.trim_start_matches('@');
        // An address may go on after the name: a message of a channel, a question mark.
        let name = name.split(['/', '?', '#']).next().unwrap_or_default();
        if name.is_empty() { Self::Nothing } else { Self::Name(name.to_owned()) }
    }
}

/// Finds who or what answers by a name or a phone number: a person, a program, a
/// group, a channel.
async fn find<W: Wire>(ctx: &Ctx<W>, handle: &str) -> Result<Option<ChatMeta>, ()> {
    let answer = match Sought::of(handle) {
        Sought::Nothing => return Ok(None),
        Sought::Phone(phone) => ctx.wire.invoke(&tl::functions::contacts::ResolvePhone { phone }).await,
        Sought::Name(username) => {
            ctx.wire.invoke(&tl::functions::contacts::ResolveUsername { username, referer: None }).await
        }
    };
    let answer = match answer {
        Ok(tl::enums::contacts::ResolvedPeer::Peer(answer)) => answer,
        Err(error) if NOBODY.iter().any(|name| error.is(name)) => return Ok(None),
        Err(_) => return Err(()),
    };
    let book = ctx.book(&answer.users, &answer.chats);
    ctx.learn(&book).await;
    let Some(jid) = book.jid(&answer.peer) else { return Ok(None) };
    let mut meta =
        book.chat_metas().into_iter().find(|meta| meta.jid == jid).unwrap_or_else(|| ChatMeta::new(jid.clone()));
    meta.name = meta.name.or_else(|| book.name(&answer.peer));
    if let tl::enums::Peer::User(user) = &answer.peer {
        // A program hears nothing from somebody who has not started it.
        let started = ctx.state().dialogs.contains(&jid);
        let flags = if book.is_bot(user.user_id) {
            ChatFlags::BOT.set(ChatFlags::NOT_STARTED, !started)
        } else {
            ChatFlags::NONE
        };
        meta.flags = Some(flags);
    }
    Ok(Some(meta))
}

/// Finds the person of a phone number, when they let themselves be found by it.
async fn find_number<W: Wire>(ctx: &Ctx<W>, phone: &str) -> Result<Option<Jid>, ()> {
    let Sought::Phone(phone) = Sought::of(phone) else { return Ok(None) };
    let answer = match ctx.wire.invoke(&tl::functions::contacts::ResolvePhone { phone }).await {
        Ok(tl::enums::contacts::ResolvedPeer::Peer(answer)) => answer,
        Err(error) if NOBODY.iter().any(|name| error.is(name)) => return Ok(None),
        Err(_) => return Err(()),
    };
    let book = ctx.book(&answer.users, &answer.chats);
    ctx.learn(&book).await;
    Ok(book.jid(&answer.peer).filter(Jid::is_person))
}

async fn join<W: Wire>(ctx: &Ctx<W>, chat: &Jid) -> bool {
    let Some(channel) = input_channel(&*ctx.store, chat) else { return false };
    match ctx.wire.invoke(&tl::functions::channels::JoinChannel { channel }).await {
        Ok(_) => {}
        Err(error) if error.is("USER_ALREADY_PARTICIPANT") => {}
        Err(_) => return false,
    }
    ctx.state().dialogs.insert(chat.clone());
    // What the chat is now comes with the next thing the service says of it; until
    // then, this much is known.
    let flags = ChatFlags::NONE.set(ChatFlags::READ_ONLY, chat.is_channel());
    ctx.tell(Event::Chats(vec![ChatMeta { flags: Some(flags), ..ChatMeta::new(chat.clone()) }])).await;
    true
}

async fn press<W: Wire>(ctx: &Ctx<W>, chat: &Jid, id: &MessageId, data: Vec<u8>) -> Result<ButtonAnswer, ()> {
    let (Some(peer), Some(msg_id)) = (ctx.peer(chat), convert::number_of(id)) else { return Err(()) };
    let request =
        tl::functions::messages::GetBotCallbackAnswer { game: false, peer, msg_id, data: Some(data), password: None };
    match ctx.wire.invoke(&request).await {
        Ok(tl::enums::messages::BotCallbackAnswer::Answer(answer)) => Ok(ButtonAnswer {
            text: answer.message.filter(|text| !text.trim().is_empty()),
            alert: answer.alert,
            url: answer.url.filter(|url| !url.trim().is_empty()),
        }),
        // The program took too long to say anything: the press went, there is nothing to show.
        Err(error) if error.is("BOT_RESPONSE_TIMEOUT") => Ok(ButtonAnswer::default()),
        Err(_) => Err(()),
    }
}

async fn bot_commands<W: Wire>(ctx: &Ctx<W>, chat: &Jid) -> Result<Vec<BotCommand>, ()> {
    let id = input_user(&*ctx.store, chat).ok_or(())?;
    let tl::enums::users::UserFull::Full(answer) =
        ctx.wire.invoke(&tl::functions::users::GetFullUser { id }).await.map_err(|_| ())?;
    let tl::enums::UserFull::Full(full) = answer.full_user;
    let Some(tl::enums::BotInfo::Info(info)) = full.bot_info else { return Ok(Vec::new()) };
    Ok(info
        .commands
        .unwrap_or_default()
        .into_iter()
        .map(|tl::enums::BotCommand::Command(command)| BotCommand {
            command: command.command,
            description: command.description,
        })
        .collect())
}

async fn sponsored<W: Wire>(ctx: &Ctx<W>, chat: &Jid) -> Result<Vec<Sponsored>, ()> {
    let peer = ctx.peer(chat).ok_or(())?;
    let request = tl::functions::messages::GetSponsoredMessages { peer, msg_id: None };
    match ctx.wire.invoke(&request).await.map_err(|_| ())? {
        tl::enums::messages::SponsoredMessages::Messages(answer) => {
            Ok(answer.messages.iter().map(convert::sponsored).collect())
        }
        tl::enums::messages::SponsoredMessages::Empty => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::Sought;

    #[test]
    fn what_was_typed_is_a_name_an_address_or_a_number() {
        let name = |text: &str| Sought::Name(text.to_owned());
        assert_eq!(Sought::of(" @climaagora "), name("climaagora"));
        assert_eq!(Sought::of("climaagora"), name("climaagora"));
        assert_eq!(Sought::of("https://t.me/climaagora"), name("climaagora"));
        assert_eq!(Sought::of("t.me/climaagora/123?single"), name("climaagora"));
        assert_eq!(Sought::of("telegram.me/ajuda_bot"), name("ajuda_bot"));
        assert_eq!(Sought::of("+55 (11) 97777-6666"), Sought::Phone("5511977776666".to_owned()));
        // Too short to be a number of anybody, and no name is made of digits.
        assert_eq!(Sought::of("123"), Sought::Nothing);
        assert_eq!(Sought::of("  "), Sought::Nothing);
        assert_eq!(Sought::of("@"), Sought::Nothing);
    }
}
