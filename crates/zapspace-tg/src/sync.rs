//! What is asked of the service rather than pushed by it: the list of chats when a
//! connection starts, and older messages of a chat when the user scrolls up.

use std::collections::HashSet;
use std::sync::Arc;

use grammers_client::{InvocationError, tl};
use zapspace_model::{ChatFlags, ChatMeta, Jid, Message, MessageId, Origin};
use zapspace_wa::{Committed, Event};

use crate::convert;
use crate::peers::{Book, Known as _};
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
    let split = ctx.store.meta("topics_apart").ok().flatten().is_some();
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
            // A version that kept every topic of a group in one conversation left their
            // messages there: they go, and come again under their topics.
            if !split {
                let groups: Vec<Jid> =
                    book.forums().into_iter().filter(|(_, forum)| *forum).map(|(id, _)| Jid::tg_super(id)).collect();
                if !groups.is_empty() {
                    ctx.tell(Event::Unwanted(groups)).await;
                }
            }
            ctx.learn(&book).await;
            let mut metas = Vec::new();
            let mut groups = Vec::new();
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
                    let forum = chat.server() == Jid::TG_SUPER && chat.tg_id().is_some_and(|id| book.forum(id));
                    // What is unread in a group with topics is counted in each topic.
                    let unread = if forum {
                        groups.push(chat.clone());
                        0
                    } else {
                        u32::try_from(dialog.unread_count).unwrap_or(0).max(u32::from(dialog.unread_mark))
                    };
                    // A person is told as a contact or not, which folders sort by.
                    let person = match &dialog.peer {
                        tl::enums::Peer::User(user) => book.user(user.user_id).filter(|user| !user.bot),
                        _ => None,
                    };
                    metas.push(ChatMeta {
                        flags: person.map(|user| ChatFlags::NONE.set(ChatFlags::CONTACT, user.contact)),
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
            for group in groups {
                let _ = topics(ctx, &group).await;
            }
            let done = (index * pages + page + 1) * 100 / (2 * pages);
            ctx.tell(Event::HistoryProgress(u8::try_from(done).unwrap_or(100).min(99))).await;
            match next {
                Some(next) if listed >= PAGE as usize => (date, id, peer) = next,
                _ => break,
            }
        }
    }
    let _ = crate::folders::read(ctx).await;
    let _ = ctx.store.set_meta("chats_listed", b"1");
    let _ = ctx.store.set_meta("topics_apart", b"1");
    ctx.tell(Event::HistoryProgress(100)).await;
    Ok(())
}

/// Topics of a group asked for at a time, the most recent first.
const TOPICS: i32 = 100;

/// Brings the topics of a group: what each is called, how much of it is unread, up to
/// where it was read, and its newest message.
pub async fn topics<W: Wire>(ctx: &Ctx<W>, group: &Jid) -> Result<(), ()> {
    let peer = ctx.peer(group).ok_or(())?;
    let request = tl::functions::messages::GetForumTopics {
        peer,
        q: None,
        offset_date: 0,
        offset_id: 0,
        offset_topic: 0,
        limit: TOPICS,
    };
    let tl::enums::messages::ForumTopics::Topics(answer) = ctx.wire.invoke(&request).await.map_err(|_| ())?;
    let book = ctx.book(&answer.users, &answer.chats);
    ctx.learn(&book).await;
    let mut metas = Vec::new();
    let mut read = Vec::new();
    {
        let mut state = ctx.state();
        for topic in &answer.topics {
            let tl::enums::ForumTopic::Topic(topic) = topic else { continue };
            let Some(meta) = crate::session::topic_meta(group, topic) else { continue };
            state.read_inbox.insert(meta.jid.clone(), topic.read_inbox_max_id);
            state.read_outbox.insert(meta.jid.clone(), topic.read_outbox_max_id);
            state.counted.insert(meta.jid.clone(), topic.top_message);
            state.dialogs.insert(meta.jid.clone());
            if topic.read_outbox_max_id > 0 {
                read.push((meta.jid.clone(), topic.read_outbox_max_id));
            }
            metas.push(meta);
        }
    }
    ctx.know_topics(&metas);
    if !metas.is_empty() {
        ctx.tell(Event::Chats(metas)).await;
    }
    let (found, reactions) = ctx.messages(&answer.messages, &book).await;
    if !found.is_empty() {
        ctx.tell(Event::Messages { origin: Origin::History, messages: by_time(found), committed: None }).await;
    }
    if !reactions.is_empty() {
        ctx.tell(Event::Changes { changes: reactions, committed: None }).await;
    }
    for (chat, through) in read {
        ctx.tell(Event::ReadThrough { chat, through: convert::id_of(through) }).await;
    }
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
    // A group with topics has no messages of its own: asking for them brings its topics.
    if chat.server() == Jid::TG_SUPER && chat.tg_id().is_some_and(|id| ctx.store.forum(id)) {
        topics(ctx, chat).await?;
        return Ok(false);
    }
    if before.is_none() && (chat.is_channel() || chat.is_topic() || chat.server() == Jid::TG_SUPER) {
        ctx.state().watching = Some(chat.clone());
    }
    let mut offset = before.and_then(convert::number_of).unwrap_or(0);
    let mut passed = 0;
    let (more, found, reactions) = loop {
        let (messages, _, chats, users) = unpack(page(ctx, chat, &peer, offset).await.map_err(|_| ())?);
        let more = messages.len() >= HISTORY_PAGE as usize;
        let book = ctx.book(&users, &chats);
        ctx.learn(&book).await;
        let (mut found, reactions) = ctx.messages(&messages, &book).await;
        // A page of the whole group, for a topic the service gives no page of its own.
        found.retain(|message| message.chat == *chat);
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

/// A page of a chat from before `offset`: the messages of a topic, or all of the chat's.
async fn page<W: Wire>(
    ctx: &Ctx<W>,
    chat: &Jid,
    peer: &tl::enums::InputPeer,
    offset: i32,
) -> Result<tl::enums::messages::Messages, InvocationError> {
    let whole = tl::functions::messages::GetHistory {
        peer: peer.clone(),
        offset_id: offset,
        offset_date: 0,
        add_offset: 0,
        limit: HISTORY_PAGE,
        max_id: 0,
        min_id: 0,
        hash: 0,
    };
    let Some(topic) = chat.topic_number() else { return ctx.wire.invoke(&whole).await };
    let replies = tl::functions::messages::GetReplies {
        peer: peer.clone(),
        msg_id: topic,
        offset_id: offset,
        offset_date: 0,
        add_offset: 0,
        limit: HISTORY_PAGE,
        max_id: 0,
        min_id: 0,
        hash: 0,
    };
    match ctx.wire.invoke(&replies).await {
        Ok(answer) => Ok(answer),
        // "General" is no thread of replies on every server: its messages are picked out
        // of the whole group's.
        Err(_) if topic == crate::peers::GENERAL => ctx.wire.invoke(&whole).await,
        Err(error) => Err(error),
    }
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
