//! What the service pushes, told to the program in the order it happened.

use std::sync::Arc;

use grammers_client::tl;
use tokio::sync::oneshot;
use zapspace_model::{Change, ChatMeta, Jid, MessageChange, Origin, Timestamp};
use zapspace_wa::{Committed, Event};

use crate::peers::Book;
use crate::session::Ctx;
use crate::wire::{Batch, Wire};
use crate::{call, convert};

/// A message older than this did not arrive just now: it waited on the server.
const WAITED: i64 = 120_000;

/// When a chat stops being muted, as the list of chats keeps it.
pub fn muted_until(settings: &tl::enums::PeerNotifySettings) -> Option<Timestamp> {
    let tl::enums::PeerNotifySettings::Settings(settings) = settings;
    let until = i64::from(settings.mute_until.unwrap_or(0));
    if until <= Timestamp::now().as_secs() {
        None
    } else if until >= i64::from(i32::MAX) - 86_400 {
        Some(Timestamp::MAX)
    } else {
        Some(Timestamp::from_secs(until))
    }
}

/// What is told of one batch, and the promises that it was stored.
struct Telling<'a, W: Wire> {
    ctx: &'a Arc<Ctx<W>>,
    book: &'a Book<'a>,
    /// New messages in a row, told together.
    fresh: Vec<&'a tl::enums::Message>,
    stored: Vec<oneshot::Receiver<()>>,
    listening: bool,
}

impl<W: Wire> Telling<'_, W> {
    async fn tell(&mut self, event: Event) {
        self.listening &= self.ctx.tell(event).await;
    }

    fn promise(&mut self) -> Option<Committed> {
        let (committed, heard) = Committed::channel();
        self.stored.push(heard);
        Some(committed)
    }

    async fn changes(&mut self, changes: Vec<MessageChange>) {
        if !changes.is_empty() {
            let committed = self.promise();
            self.tell(Event::Changes { changes, committed }).await;
        }
    }

    async fn meta(&mut self, meta: ChatMeta) {
        self.tell(Event::Chats(vec![meta])).await;
    }

    /// Whether a message is news, or was waiting, or was counted already.
    fn origin(&self, message: &zapspace_model::Message) -> Origin {
        let number = convert::number_of(&message.id).unwrap_or(i32::MAX);
        let state = self.ctx.state();
        let counted = state.counted.get(&message.chat).copied().unwrap_or(0);
        let read = state.read_inbox.get(&message.chat).copied().unwrap_or(0);
        if !message.from_me && number <= counted.max(read) {
            Origin::History
        } else if Timestamp::now().as_millis() - message.timestamp.as_millis() > WAITED {
            Origin::Offline
        } else {
            Origin::Live
        }
    }

    async fn flush(&mut self) {
        if self.fresh.is_empty() {
            return;
        }
        let raws: Vec<tl::enums::Message> = self.fresh.drain(..).cloned().collect();
        let (messages, reactions) = self.ctx.messages(&raws, self.book).await;
        let mut run: Vec<zapspace_model::Message> = Vec::new();
        let mut run_origin = Origin::Live;
        for message in messages {
            let origin = self.origin(&message);
            if origin != run_origin && !run.is_empty() {
                let committed = self.promise();
                let messages = std::mem::take(&mut run);
                self.tell(Event::Messages { origin: run_origin, messages, committed }).await;
            }
            run_origin = origin;
            run.push(message);
        }
        if !run.is_empty() {
            let committed = self.promise();
            self.tell(Event::Messages { origin: run_origin, messages: run, committed }).await;
        }
        self.changes(reactions).await;
    }

    async fn edited(&mut self, raw: &tl::enums::Message) {
        let (mut messages, reactions) = self.ctx.messages(std::slice::from_ref(raw), self.book).await;
        let Some(message) = messages.pop() else { return };
        let change = MessageChange {
            chat: message.chat.clone(),
            id: message.id.clone(),
            by: message.sender.clone(),
            by_me: message.from_me,
            change: Change::Rewritten { text: message.text, extra: message.extra, edited: message.edited },
        };
        let mut changes = vec![change];
        changes.extend(reactions);
        self.changes(changes).await;
    }

    async fn typing(&mut self, chat: Jid, from: Option<&tl::enums::Peer>, action: &tl::enums::SendMessageAction) {
        if matches!(action, tl::enums::SendMessageAction::SendMessageCancelAction) {
            return;
        }
        let who = from.and_then(|from| self.book.jid(from));
        if who.as_ref() == Some(&self.ctx.me_jid()) {
            return;
        }
        let name = from
            .and_then(|from| self.book.name(from))
            .or_else(|| who.as_ref().and_then(|who| self.ctx.state().name_of(who)));
        self.tell(Event::Typing { chat, who, name }).await;
    }

    async fn one(&mut self, update: &tl::enums::Update) {
        use tl::enums::Update;
        match update {
            Update::EditMessage(edit) => self.edited(&edit.message).await,
            Update::EditChannelMessage(edit) => self.edited(&edit.message).await,
            Update::MessageId(numbered) => {
                self.ctx.state().numbered.insert(numbered.random_id, numbered.id);
            }
            Update::DeleteMessages(gone) => {
                let ids = gone.messages.iter().map(|id| convert::id_of(*id)).collect();
                let committed = self.promise();
                self.tell(Event::Gone { chat: None, ids, committed }).await;
            }
            Update::DeleteChannelMessages(gone) => {
                let Some(chat) = self.book.channel(gone.channel_id) else { return };
                let ids: Vec<_> = gone.messages.iter().map(|id| convert::id_of(*id)).collect();
                // Which topic of a group they were in is not said: they go from each.
                for chat in self.split(chat) {
                    let committed = self.promise();
                    self.tell(Event::Gone { chat: Some(chat), ids: ids.clone(), committed }).await;
                }
            }
            Update::ReadHistoryOutbox(read) => {
                let Some(chat) = self.book.jid(&read.peer) else { return };
                self.read_by_them(chat, read.max_id).await;
            }
            Update::ReadChannelOutbox(read) => {
                let Some(chat) = self.book.channel(read.channel_id) else { return };
                for chat in self.split(chat) {
                    self.read_by_them(chat, read.max_id).await;
                }
            }
            Update::ReadHistoryInbox(read) => {
                let Some(chat) = self.book.jid(&read.peer) else { return };
                self.read_by_me(chat, read.max_id, read.still_unread_count).await;
            }
            Update::ReadChannelInbox(read) => {
                let Some(chat) = self.book.channel(read.channel_id) else { return };
                // A group with topics is read topic by topic.
                if !self.is_forum(&chat) {
                    self.read_by_me(chat, read.max_id, read.still_unread_count).await;
                }
            }
            Update::ReadChannelDiscussionInbox(read) => {
                let Some(chat) = self.book.channel(read.channel_id) else { return };
                if !self.is_forum(&chat) {
                    return;
                }
                let topic = crate::peers::place(chat, Some(read.top_msg_id), self.book);
                let newest = self.ctx.state().newest.get(&topic).copied().unwrap_or(0);
                self.ctx.state().read_inbox.insert(topic.clone(), read.read_max_id);
                // How much is left unread is not said: only that nothing is, when that is so.
                if read.read_max_id >= newest {
                    self.meta(ChatMeta { unread: Some(0), ..ChatMeta::new(topic) }).await;
                }
            }
            Update::UserTyping(typing) => {
                self.typing(Jid::tg_user(typing.user_id), None, &typing.action).await;
            }
            Update::ChatUserTyping(typing) => {
                self.typing(Jid::tg_chat(typing.chat_id), Some(&typing.from_id), &typing.action).await;
            }
            Update::ChannelUserTyping(typing) => {
                let Some(chat) = self.book.channel(typing.channel_id) else { return };
                let chat = crate::peers::place(chat, typing.top_msg_id, self.book);
                self.typing(chat, Some(&typing.from_id), &typing.action).await;
            }
            Update::MessageReactions(update) => {
                let Some(chat) = self.book.jid(&update.peer) else { return };
                let chat = crate::peers::place(chat, update.top_msg_id, self.book);
                let change = MessageChange {
                    id: convert::id_of(update.msg_id),
                    by: chat.clone(),
                    chat,
                    by_me: false,
                    change: Change::ReactionsSet(convert::reactions(&update.reactions)),
                };
                self.changes(vec![change]).await;
            }
            Update::ChannelMessageViews(update) => {
                let Some(chat) = self.book.channel(update.channel_id) else { return };
                let Ok(views) = u32::try_from(update.views) else { return };
                let change = MessageChange {
                    id: convert::id_of(update.id),
                    by: chat.clone(),
                    chat,
                    by_me: false,
                    change: Change::Seen(views),
                };
                self.changes(vec![change]).await;
            }
            Update::NotifySettings(update) => {
                let chat = match &update.peer {
                    tl::enums::NotifyPeer::Peer(peer) => self.book.jid(&peer.peer),
                    tl::enums::NotifyPeer::NotifyForumTopic(topic) => self
                        .book
                        .jid(&topic.peer)
                        .map(|chat| crate::peers::place(chat, Some(topic.top_msg_id), self.book)),
                    _ => None,
                };
                let Some(chat) = chat else { return };
                let muted = muted_until(&update.notify_settings);
                self.meta(ChatMeta { muted_until: Some(muted), ..ChatMeta::new(chat) }).await;
            }
            Update::DialogPinned(update) => {
                let tl::enums::DialogPeer::Peer(peer) = &update.peer else { return };
                let Some(chat) = self.book.jid(&peer.peer) else { return };
                self.meta(ChatMeta { pinned: Some(update.pinned), ..ChatMeta::new(chat) }).await;
            }
            Update::FolderPeers(update) => {
                for tl::enums::FolderPeer::Peer(moved) in &update.folder_peers {
                    let Some(chat) = self.book.jid(&moved.peer) else { continue };
                    self.meta(ChatMeta { archived: Some(moved.folder_id == 1), ..ChatMeta::new(chat) }).await;
                }
            }
            // Read again whole: a change says little, and the peers of a folder come with it.
            Update::DialogFilter(_) | Update::DialogFilterOrder(_) | Update::DialogFilters => {
                let _ = crate::folders::read(self.ctx).await;
            }
            Update::PhoneCall(update) => call::heard(self.ctx, &update.phone_call),
            Update::PhoneCallSignalingData(update) => call::signal(self.ctx, update.phone_call_id, update.data.clone()),
            _ => {}
        }
    }

    fn is_forum(&self, chat: &Jid) -> bool {
        chat.server() == Jid::TG_SUPER && chat.tg_id().is_some_and(|id| self.book.forum(id))
    }

    /// A group with topics as the topics known of it; any other chat as itself.
    fn split(&self, chat: Jid) -> Vec<Jid> {
        if self.is_forum(&chat) { self.ctx.state().topics_of(&chat) } else { vec![chat] }
    }

    async fn read_by_them(&mut self, chat: Jid, through: i32) {
        self.ctx.state().read_outbox.insert(chat.clone(), through);
        self.tell(Event::ReadThrough { chat, through: convert::id_of(through) }).await;
    }

    async fn read_by_me(&mut self, chat: Jid, through: i32, unread: i32) {
        self.ctx.state().read_inbox.insert(chat.clone(), through);
        self.meta(ChatMeta { unread: Some(u32::try_from(unread).unwrap_or(0)), ..ChatMeta::new(chat) }).await;
    }
}

/// Tells the program everything one batch brought. The batch is marked as stored once
/// the program says it stored it; one that it does not store comes again from the
/// service. `false` when the program no longer listens.
pub async fn apply<W: Wire>(ctx: &Arc<Ctx<W>>, batch: Batch) -> bool {
    let Batch { updates, users, chats, stored } = batch;
    let book = ctx.book(&users, &chats);
    ctx.learn(&book).await;
    let mut telling = Telling { ctx, book: &book, fresh: Vec::new(), stored: Vec::new(), listening: true };
    for update in &updates {
        match update {
            tl::enums::Update::NewMessage(new) => telling.fresh.push(&new.message),
            tl::enums::Update::NewChannelMessage(new) => telling.fresh.push(&new.message),
            other => {
                telling.flush().await;
                telling.one(other).await;
            }
        }
    }
    telling.flush().await;
    let (promises, listening) = (telling.stored, telling.listening);
    // Waited for apart, so that the program is heard meanwhile: it may have a command
    // to give before it gets to storing.
    tokio::spawn(async move {
        for promise in promises {
            if promise.await.is_err() {
                return;
            }
        }
        let _ = stored.send(());
    });
    listening
}
