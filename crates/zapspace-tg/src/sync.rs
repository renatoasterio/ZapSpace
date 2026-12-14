//! What is asked of the service rather than pushed by it: the list of chats when a
//! connection starts, and older messages of a chat when the user scrolls up.

use std::collections::HashSet;
use std::sync::Arc;

use grammers_client::{InvocationError, tl};
use zapspace_model::{ChatMeta, Jid, Message, MessageId, Origin};
use zapspace_wa::{Committed, Event};

use crate::convert;
use crate::peers::Book;
use crate::session::Ctx;
use crate::updates::muted_until;
use crate::wire::Wire;

/// Chats asked for at a time.
const PAGE: i32 = 100;
/// Pages of chats brought the first time an account connects, and from then on.
const FIRST_PAGES: usize = 10;
const LATER_PAGES: usize = 2;
/// Messages of a chat brought at a time.
pub const HISTORY_PAGE: i32 = 50;

type Unpacked = (Vec<tl::enums::Message>, Option<i32>, Vec<tl::enums::Chat>, Vec<tl::enums::User>);

/// The messages of an answer, how many the chat has in all when the answer is a part
/// of them, and everybody it mentions.
pub fn unpack(answer: tl::enums::messages::Messages) -> Unpacked {
    use tl::enums::messages::Messages;
    match answer {
        Messages::Messages(all) => (all.messages, None, all.chats, all.users),
        Messages::Slice(part) => (part.messages, Some(part.count), part.chats, part.users),
        Messages::ChannelMessages(part) => (part.messages, Some(part.count), part.chats, part.users),
        Messages::NotModified(_) => (Vec::new(), None, Vec::new(), Vec::new()),
    }
}

fn by_time(mut messages: Vec<Message>) -> Vec<Message> {
    messages.sort_by_key(|message| message.timestamp);
    messages
}

/// The chats of a page whose newest message is the notice that somebody joined
/// Telegram, with that message's number: there is nothing else to see in them.
fn joined_only(messages: &[tl::enums::Message], book: &Book<'_>) -> HashSet<(Jid, i32)> {
    messages
        .iter()
        .filter_map(|message| match message {
            tl::enums::Message::Service(service)
                if matches!(service.action, tl::enums::MessageAction::ContactSignUp) =>
            {
                Some((book.jid(&service.peer_id)?, service.id))
            }
            _ => None,
        })
        .collect()
}

/// A chat with an account that no longer exists.
fn deleted(peer: &tl::enums::Peer, book: &Book<'_>) -> bool {
    matches!(peer, tl::enums::Peer::User(user) if book.user(user.user_id).is_some_and(|user| user.deleted))
}

/// When a message of a page was sent, by its chat and number.
fn date_of(messages: &[tl::enums::Message], book: &Book<'_>, chat: &Jid, number: i32) -> Option<i32> {
    messages.iter().find_map(|message| {
        let (peer, id, date) = match message {
            tl::enums::Message::Message(message) => (&message.peer_id, message.id, message.date),
            tl::enums::Message::Service(service) => (&service.peer_id, service.id, service.date),
            tl::enums::Message::Empty(_) => return None,
        };
        (id == number && book.jid(peer).as_ref() == Some(chat)).then_some(date)
    })
}

/// Brings the list of chats: what each is called, how much of it is unread, up to
/// where each side read it, and its newest message.
pub async fn dialogs<W: Wire>(ctx: &Ctx<W>) -> Result<(), InvocationError> {
    let first = ctx.store.meta("chats_listed").ok().flatten().is_none();
    let pages = if first { FIRST_PAGES } else { LATER_PAGES };
    ctx.tell(Event::HistoryProgress(0)).await;
    // The chats in view, then the ones put away.
    for (index, folder) in [0, 1].into_iter().enumerate() {
        let (mut date, mut id, mut peer) = (0, 0, tl::enums::InputPeer::Empty);
        for page in 0..pages {
            let request = tl::functions::messages::GetDialogs {
                exclude_pinned: false,
                folder_id: Some(folder),
                offset_date: date,
                offset_id: id,
                offset_peer: peer.clone(),
                limit: PAGE,
                hash: 0,
            };
            let (dialogs, messages, chats, users) = match ctx.wire.invoke(&request).await? {
                tl::enums::messages::Dialogs::Dialogs(all) => (all.dialogs, all.messages, all.chats, all.users),
                tl::enums::messages::Dialogs::Slice(part) => (part.dialogs, part.messages, part.chats, part.users),
                tl::enums::messages::Dialogs::NotModified(_) => break,
            };
            let book = ctx.book(&users, &chats);
            ctx.learn(&book).await;
            let mut metas = Vec::new();
            let mut read: Vec<(Jid, i32)> = Vec::new();
            let mut last = None;
            let joined = joined_only(&messages, &book);
            let mut unwanted = Vec::new();
            {
                let mut state = ctx.state();
                for dialog in &dialogs {
                    let tl::enums::Dialog::Dialog(dialog) = dialog else { continue };
                    let Some(chat) = book.jid(&dialog.peer) else { continue };
                    last = Some((chat.clone(), dialog.top_message));
                    if joined.contains(&(chat.clone(), dialog.top_message)) || deleted(&dialog.peer, &book) {
                        unwanted.push(chat);
                        continue;
                    }
                    state.read_inbox.insert(chat.clone(), dialog.read_inbox_max_id);
                    state.read_outbox.insert(chat.clone(), dialog.read_outbox_max_id);
                    state.counted.insert(chat.clone(), dialog.top_message);
                    state.dialogs.insert(chat.clone());
                    let unread = u32::try_from(dialog.unread_count).unwrap_or(0).max(u32::from(dialog.unread_mark));
                    metas.push(ChatMeta {
                        pinned: Some(dialog.pinned),
                        archived: Some(dialog.folder_id == Some(1)),
                        muted_until: Some(muted_until(&dialog.notify_settings)),
                        unread: Some(unread),
                        ..ChatMeta::new(chat.clone())
                    });
                    // A channel does not say who read what.
                    if dialog.read_outbox_max_id > 0 && !chat.is_channel() {
                        read.push((chat.clone(), dialog.read_outbox_max_id));
                    }
                }
            }
            let listed = dialogs.len();
            let (mut found, mut reactions) = ctx.messages(&messages, &book).await;
            found.retain(|message| !unwanted.contains(&message.chat));
            reactions.retain(|change| !unwanted.contains(&change.chat));
            // Where the next page starts: at the newest message of the last chat of this one.
            let next = last.and_then(|(chat, top)| {
                let date = date_of(&messages, &book, &chat, top)?;
                Some((date, top, ctx.peer(&chat)?))
            });
            if !unwanted.is_empty() {
                ctx.tell(Event::Unwanted(unwanted)).await;
            }
            if !metas.is_empty() {
                ctx.tell(Event::Chats(metas)).await;
            }
            if !found.is_empty() {
                let messages = by_time(found);
                ctx.tell(Event::Messages { origin: Origin::History, messages, committed: None }).await;
            }
            if !reactions.is_empty() {
                ctx.tell(Event::Changes { changes: reactions, committed: None }).await;
            }
            for (chat, through) in read {
                ctx.tell(Event::ReadThrough { chat, through: convert::id_of(through) }).await;
            }
            let done = (index * pages + page + 1) * 100 / (2 * pages);
            ctx.tell(Event::HistoryProgress(u8::try_from(done).unwrap_or(100).min(99))).await;
            match next {
                Some(next) if listed >= PAGE as usize => (date, id, peer) = next,
                _ => break,
            }
        }
    }
    let _ = ctx.store.set_meta("chats_listed", b"1");
    ctx.tell(Event::HistoryProgress(100)).await;
    Ok(())
}

/// How many pages in a row with nothing to keep are passed over before a chat is given up on.
const EMPTY_PAGES: usize = 4;

/// The number the service gave a message, whatever its kind.
fn number(message: &tl::enums::Message) -> i32 {
    match message {
        tl::enums::Message::Message(message) => message.id,
        tl::enums::Message::Service(message) => message.id,
        tl::enums::Message::Empty(message) => message.id,
    }
}

/// Brings a page of a chat from before `before`. Says whether there may be more, once
/// the program stored what came.
pub async fn history<W: Wire>(ctx: &Ctx<W>, chat: &Jid, before: Option<&MessageId>) -> Result<bool, ()> {
    let peer = ctx.peer(chat).ok_or(())?;
    if before.is_none() && (chat.is_channel() || chat.server() == Jid::TG_SUPER) {
        ctx.state().watching = Some(chat.clone());
    }
    let mut offset = before.and_then(convert::number_of).unwrap_or(0);
    let mut passed = 0;
    let (more, found, reactions) = loop {
        let request = tl::functions::messages::GetHistory {
            peer: peer.clone(),
            offset_id: offset,
            offset_date: 0,
            add_offset: 0,
            limit: HISTORY_PAGE,
            max_id: 0,
            min_id: 0,
            hash: 0,
        };
        let (messages, _, chats, users) = unpack(ctx.wire.invoke(&request).await.map_err(|_| ())?);
        let more = messages.len() >= HISTORY_PAGE as usize;
        let book = ctx.book(&users, &chats);
        ctx.learn(&book).await;
        let (found, reactions) = ctx.messages(&messages, &book).await;
        if !found.is_empty() || !more {
            break (more, found, reactions);
        }
        // A whole page with nothing to keep: what is before it is asked for, so that "there
        // may be more" is never answered with nothing brought. Whoever asked would ask again
        // from the same place, without end.
        passed += 1;
        match messages.iter().map(number).filter(|number| *number > 0).min() {
            Some(lowest) if passed < EMPTY_PAGES && lowest != offset => offset = lowest,
            _ => return Ok(false),
        }
    };
    if found.is_empty() {
        return Ok(false);
    }
    let (committed, stored) = Committed::channel();
    let event = Event::Messages { origin: Origin::History, messages: by_time(found), committed: Some(committed) };
    if !ctx.tell(event).await {
        return Err(());
    }
    stored.await.map_err(|_| ())?;
    if !reactions.is_empty() {
        ctx.tell(Event::Changes { changes: reactions, committed: None }).await;
    }
    Ok(more)
}

/// Looks at the channel or group on screen for what the service did not push: it
/// pushes nothing of a channel the account is only looking at, and is slow with
/// some it is in.
pub async fn peek<W: Wire>(ctx: Arc<Ctx<W>>, chat: Jid) {
    let Some(peer) = ctx.peer(&chat) else { return };
    let newest = ctx.state().newest.get(&chat).copied().unwrap_or(0);
    if newest == 0 {
        return;
    }
    let request = tl::functions::messages::GetHistory {
        peer,
        offset_id: 0,
        offset_date: 0,
        add_offset: 0,
        limit: 30,
        max_id: 0,
        min_id: newest,
        hash: 0,
    };
    let Ok(answer) = ctx.wire.invoke(&request).await else { return };
    let (messages, _, chats, users) = unpack(answer);
    let book = ctx.book(&users, &chats);
    ctx.learn(&book).await;
    let (found, reactions) = ctx.messages(&messages, &book).await;
    let fresh: Vec<Message> =
        found.into_iter().filter(|message| convert::number_of(&message.id).is_some_and(|id| id > newest)).collect();
    if fresh.is_empty() {
        return;
    }
    ctx.tell(Event::Messages { origin: Origin::Live, messages: by_time(fresh), committed: None }).await;
    if !reactions.is_empty() {
        ctx.tell(Event::Changes { changes: reactions, committed: None }).await;
    }
}
