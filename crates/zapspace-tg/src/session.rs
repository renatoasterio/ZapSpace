//! One connection of one account: from the encrypted store to being online, and
//! then the loop that hears the program on one side and the service on the other.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use grammers_client::session::Session as _;
use grammers_client::{InvocationError, tl};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;
use zapspace_model::{
    BlockReason, ChatFlags, ChatMeta, ContactInfo, DeliveryStatus, Jid, LinkState, LoginProblem, Message,
    MessageChange, MessageId, MessageKind, Quote,
};
use zapspace_wa::{AccountContext, Command, Event, Profile};

use crate::call::Calls;
use crate::convert::{self, Parsed};
use crate::login::{self, End};
use crate::peers::{Book, dialog_id, input_channel, input_peer, user_name};
use crate::store::{AppKeys, Store};
use crate::wire::{Wire, is_signed_out};
use crate::{act, call, send, sync, updates};

/// What the accounts of one run of the program share: the application's values, so
/// that a second account does not ask for them again.
#[derive(Default)]
pub struct Shared {
    keys: Mutex<Option<AppKeys>>,
}

impl Shared {
    /// Starting with the values the program itself carries, when it carries any.
    pub fn with(keys: Option<AppKeys>) -> Self {
        Self { keys: Mutex::new(keys) }
    }

    fn keys(&self) -> Option<AppKeys> {
        self.keys.lock().ok()?.clone()
    }

    fn remember(&self, keys: &AppKeys) {
        if let Ok(mut kept) = self.keys.lock() {
            *kept = Some(keys.clone());
        }
    }

    fn forget(&self, keys: &AppKeys) {
        if let Ok(mut kept) = self.keys.lock()
            && kept.as_ref().is_some_and(|kept| kept.id == keys.id)
        {
            *kept = None;
        }
    }
}

/// How many answered messages are remembered, to show above their answers.
const QUOTES: usize = 4_000;

/// What a connection remembers while it lasts. Nothing here is the truth of
/// anything: it saves requests and tells news from what was already said.
#[derive(Default)]
pub struct State {
    /// Up to which message the account read each chat.
    pub read_inbox: HashMap<Jid, i32>,
    /// Up to which message the other side read each chat.
    pub read_outbox: HashMap<Jid, i32>,
    /// The newest message each chat had when its unread count was told: what came up
    /// to it is in that count already.
    pub counted: HashMap<Jid, i32>,
    /// The newest message seen in each chat.
    pub newest: HashMap<Jid, i32>,
    /// What was last said of each chat and of each person.
    metas: HashMap<Jid, (Option<String>, Option<ChatFlags>)>,
    contacts: HashMap<Jid, ContactInfo>,
    quotes: HashMap<(i64, i32), Quote>,
    quote_order: VecDeque<(i64, i32)>,
    /// The names of the topics of groups that have them, by the group's dialog id and
    /// the topic's number: the ones the program was told of.
    pub topics: HashMap<(i64, i32), String>,
    /// The chats the account has a conversation in.
    pub dialogs: HashSet<Jid>,
    /// The numbers the service gave to what was sent, by the random id it went with.
    pub numbered: HashMap<i64, i32>,
    /// What the user gave up sending.
    pub cancelled: HashSet<MessageId>,
    /// The channel or group on screen, looked at more often than the service tells.
    pub watching: Option<Jid>,
    /// The account's folders as they last came, which a change is made on.
    pub folders: Vec<tl::types::DialogFilter>,
}

impl State {
    fn keep_quote(&mut self, key: (i64, i32), quote: Quote) {
        if self.quotes.insert(key, quote).is_none() {
            self.quote_order.push_back(key);
            if self.quote_order.len() > QUOTES
                && let Some(oldest) = self.quote_order.pop_front()
            {
                self.quotes.remove(&oldest);
            }
        }
    }

    /// The topics known of a group that has them.
    pub fn topics_of(&self, group: &Jid) -> Vec<Jid> {
        let (Some(dialog), Some(id)) = (dialog_id(group), group.tg_id()) else { return Vec::new() };
        self.topics.keys().filter(|(of, _)| *of == dialog).map(|(_, topic)| Jid::tg_topic(id, *topic)).collect()
    }

    /// The name a person is known by, for a line that says who is writing.
    pub fn name_of(&self, jid: &Jid) -> Option<String> {
        let contact = self.contacts.get(jid)?;
        contact.name.clone().or_else(|| contact.push_name.clone())
    }
}

/// Everything a piece of the session needs to do its part.
pub struct Ctx<W: Wire> {
    pub wire: Arc<W>,
    pub store: Arc<Store>,
    pub events: mpsc::Sender<Event>,
    /// The account's own id.
    pub me: i64,
    state: Mutex<State>,
    /// Rung when something is added to [`State::cancelled`].
    pub gave_up: Notify,
    /// The calls going on.
    pub calls: Calls,
}

impl<W: Wire> Ctx<W> {
    pub fn new(wire: Arc<W>, store: Arc<Store>, events: mpsc::Sender<Event>, me: i64) -> Arc<Self> {
        Arc::new(Self {
            wire,
            store,
            events,
            me,
            state: Mutex::default(),
            gave_up: Notify::new(),
            calls: Calls::default(),
        })
    }

    /// Never held across a wait.
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn me_jid(&self) -> Jid {
        Jid::tg_user(self.me)
    }

    /// Tells the program something. `false` when nobody listens any more.
    pub async fn tell(&self, event: Event) -> bool {
        self.events.send(event).await.is_ok()
    }

    pub fn book<'a>(&'a self, users: &'a [tl::enums::User], chats: &'a [tl::enums::Chat]) -> Book<'a> {
        Book::new(users, chats, &*self.store, self.me)
    }

    pub fn peer(&self, jid: &Jid) -> Option<tl::enums::InputPeer> {
        input_peer(&*self.store, jid)
    }

    /// Remembers everybody an answer mentions, and tells the program what is news of
    /// them: names, what kind of thing a chat is, a picture that changed.
    pub async fn learn(&self, book: &Book<'_>) {
        let _ = self.store.cache_peers(book.infos()).await;
        let _ = self.store.set_forums(&book.forums());
        let mut changed = Vec::new();
        for (jid, id, photo) in book.pictures() {
            if self.store.picture_changed(id, photo).unwrap_or(false) {
                changed.push(jid);
            }
        }
        let (contacts, metas) = {
            let mut state = self.state();
            let mut contacts = Vec::new();
            for contact in book.contacts() {
                if state.contacts.get(&contact.jid) != Some(&contact) {
                    state.contacts.insert(contact.jid.clone(), contact.clone());
                    contacts.push(contact);
                }
            }
            let metas: Vec<ChatMeta> = book
                .chat_metas()
                .into_iter()
                .filter(|meta| {
                    let said = (meta.name.clone(), meta.flags);
                    state.metas.insert(meta.jid.clone(), said.clone()) != Some(said)
                })
                .collect();
            (contacts, metas)
        };
        if !contacts.is_empty() {
            self.tell(Event::Contacts(contacts)).await;
        }
        if !metas.is_empty() {
            self.tell(Event::Chats(metas)).await;
        }
        for jid in changed {
            self.tell(Event::AvatarChanged(jid)).await;
        }
    }

    /// Turns messages of the server into ours, with what they point at filled in: the
    /// message each answers, the name of its topic, whether it was read. Beside them,
    /// how each is answered with emoji, for the ones that are.
    pub async fn messages(&self, raws: &[tl::enums::Message], book: &Book<'_>) -> (Vec<Message>, Vec<MessageChange>) {
        let mut parsed: Vec<Parsed> = raws.iter().filter_map(|raw| convert::message(raw, book)).collect();
        // What is answered and is neither in this answer nor remembered is asked for.
        let mut missing: HashMap<Jid, Vec<i32>> = HashMap::new();
        let mut unnamed: HashMap<Jid, Vec<i32>> = HashMap::new();
        {
            let mut state = self.state();
            for one in &parsed {
                let (Some(chat), Some(number)) = (dialog_id(&one.message.chat), convert::number_of(&one.message.id))
                else {
                    continue;
                };
                state.keep_quote((chat, number), Quote::of(&one.message));
                let newest = state.newest.entry(one.message.chat.clone()).or_insert(0);
                *newest = (*newest).max(number);
                state.dialogs.insert(one.message.chat.clone());
            }
            for one in &parsed {
                let Some(chat) = dialog_id(&one.message.chat) else { continue };
                // What is answered from another chat is not asked for here: it is not in this one.
                if let Some(answered) = one.answers
                    && one.answers_in.is_none()
                    && !state.quotes.contains_key(&(chat, answered))
                {
                    missing.entry(one.message.chat.clone()).or_default().push(answered);
                }
                if let (Some(group), Some(topic)) = (one.message.chat.forum(), one.message.chat.topic_number())
                    && !state.topics.contains_key(&(chat, topic))
                {
                    let numbers = unnamed.entry(group).or_default();
                    if !numbers.contains(&topic) {
                        numbers.push(topic);
                    }
                }
            }
        }
        for (chat, numbers) in missing {
            self.recall(&chat, numbers).await;
        }
        for (chat, topics) in unnamed {
            self.name_topics(&chat, topics).await;
        }
        let state = self.state();
        let mut changes = Vec::new();
        let messages = parsed
            .drain(..)
            .map(|one| {
                let Parsed { mut message, answers, answers_in, answered_text, reactions } = one;
                // A message of a group answered in private is remembered under the group.
                let chat = dialog_id(answers_in.as_ref().unwrap_or(&message.chat)).unwrap_or_default();
                if let Some(answered) = answers {
                    let mut quote = state.quotes.get(&(chat, answered)).cloned().unwrap_or_else(|| Quote {
                        id: convert::id_of(answered),
                        // Nothing says who wrote it: in the chat of two, the one who did not answer.
                        sender: message.chat.clone(),
                        kind: MessageKind::Text,
                        text: String::new(),
                        origin: None,
                    });
                    quote.origin = answers_in;
                    // Only a part of it was picked to be answered.
                    if let Some(picked) = answered_text {
                        quote.text = picked.chars().take(Quote::LONGEST).collect();
                    }
                    message.quote = Some(quote);
                }
                let number = convert::number_of(&message.id).unwrap_or(i32::MAX);
                if message.from_me && state.read_outbox.get(&message.chat).is_some_and(|read| number <= *read) {
                    message.status = DeliveryStatus::Read;
                }
                if let Some(reactions) = reactions.filter(|reactions| !reactions.is_empty()) {
                    changes.push(MessageChange {
                        chat: message.chat.clone(),
                        id: message.id.clone(),
                        by: message.chat.clone(),
                        by_me: false,
                        change: zapspace_model::Change::ReactionsSet(reactions),
                    });
                }
                message
            })
            .collect();
        (messages, changes)
    }

    /// Brings messages by their numbers, for the ones that answer them. What is not
    /// found is not asked for again.
    async fn recall(&self, chat: &Jid, numbers: Vec<i32>) {
        let ids: Vec<tl::enums::InputMessage> =
            numbers.iter().map(|id| tl::types::InputMessageId { id: *id }.into()).collect();
        let answer = match input_channel(&*self.store, chat) {
            Some(channel) => self.wire.invoke(&tl::functions::channels::GetMessages { channel, id: ids }).await,
            None => self.wire.invoke(&tl::functions::messages::GetMessages { id: ids }).await,
        };
        let Ok(answer) = answer else { return };
        let (messages, _, chats, users) = sync::unpack(answer);
        let book = self.book(&users, &chats);
        let found: Vec<Message> =
            messages.iter().filter_map(|raw| convert::message(raw, &book)).map(|one| one.message).collect();
        let Some(dialog) = dialog_id(chat) else { return };
        let mut state = self.state();
        for message in found.iter().filter(|message| message.chat == *chat) {
            if let Some(number) = convert::number_of(&message.id) {
                state.keep_quote((dialog, number), Quote::of(message));
            }
        }
    }

    /// Tells the program of topics it has messages of and was never told of: what each
    /// is called and whether it is closed. How much of it is unread is the program's to
    /// count, from the messages that come.
    async fn name_topics(&self, group: &Jid, numbers: Vec<i32>) {
        let Some(peer) = self.peer(group) else { return };
        let request = tl::functions::messages::GetForumTopicsById { peer, topics: numbers.clone() };
        let topics = match self.wire.invoke(&request).await {
            Ok(tl::enums::messages::ForumTopics::Topics(answer)) => answer.topics,
            Err(_) => Vec::new(),
        };
        let mut metas: Vec<ChatMeta> = topics
            .iter()
            .filter_map(|topic| match topic {
                tl::enums::ForumTopic::Topic(topic) => {
                    Some(ChatMeta { unread: None, pinned: None, ..topic_meta(group, topic)? })
                }
                tl::enums::ForumTopic::Deleted(_) => None,
            })
            .collect();
        // One the service did not say anything of still gets a name, and is not asked about again.
        for number in numbers {
            let jid = group.tg_id().map(|id| Jid::tg_topic(id, number));
            if let Some(jid) = jid.filter(|jid| !metas.iter().any(|meta| meta.jid == *jid)) {
                metas.push(ChatMeta { name: Some(unnamed_topic(number)), ..ChatMeta::new(jid) });
            }
        }
        self.know_topics(&metas);
        if !metas.is_empty() {
            self.tell(Event::Chats(metas)).await;
        }
    }

    /// Remembers that the program was told of these topics.
    pub fn know_topics(&self, metas: &[ChatMeta]) {
        let mut state = self.state();
        for meta in metas {
            if let (Some(dialog), Some(number)) = (dialog_id(&meta.jid), meta.jid.topic_number()) {
                state.topics.insert((dialog, number), meta.name.clone().unwrap_or_default());
            }
        }
    }
}

/// The name of a topic the service says nothing of.
fn unnamed_topic(number: i32) -> String {
    if number == crate::peers::GENERAL { "Geral".to_owned() } else { "Tópico".to_owned() }
}

/// A topic of a group as the list of chats is to know it.
pub fn topic_meta(group: &Jid, topic: &tl::types::ForumTopic) -> Option<ChatMeta> {
    let jid = Jid::tg_topic(group.tg_id()?, topic.id);
    let name = Some(topic.title.trim().to_owned()).filter(|name| !name.is_empty() && !topic.title_missing);
    Some(ChatMeta {
        name: name.or_else(|| Some(unnamed_topic(topic.id))),
        pinned: Some(topic.pinned),
        muted_until: Some(updates::muted_until(&topic.notify_settings)),
        unread: Some(u32::try_from(topic.unread_count).unwrap_or(0)),
        // Only who runs the group writes in a closed topic.
        flags: Some(ChatFlags::NONE.set(ChatFlags::READ_ONLY, topic.closed)),
        ..ChatMeta::new(jid)
    })
}

/// How being online ended.
enum Over {
    /// The program asked for it.
    Quit,
    /// The account was taken out, here or from another device.
    SignedOut,
    /// The connection broke: the program will make another.
    Dropped,
}

/// Runs one connection of an account until it is told to stop or the line breaks.
/// `dial` makes the line, once the application's values are known.
pub async fn run<W, D>(
    context: AccountContext,
    shared: Arc<Shared>,
    dial: D,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
) where
    W: Wire,
    D: Fn(Arc<Store>, i32) -> Arc<W> + Send,
{
    let _ = events.send(Event::State(LinkState::Connecting)).await;
    let store = match Store::open(&context.dirs.device_db(), context.device_key.as_bytes()) {
        Ok(store) => Arc::new(store),
        Err(error) => {
            tracing::error!(account = %context.id, %error, "the session store of a Telegram account does not open");
            let reason = BlockReason::Other("não foi possível abrir os dados desta conta".to_owned());
            let _ = events.send(Event::State(LinkState::Blocked(reason))).await;
            return;
        }
    };
    let typed = context.credential.as_ref().map(|typed| AppKeys::parse(typed.expose()));
    let mut problem = matches!(typed, Some(None)).then_some(LoginProblem::BadCredentials);
    let mut keys = typed.flatten().or_else(|| store.app_keys().ok().flatten()).or_else(|| shared.keys());
    loop {
        let chosen = match keys.take() {
            Some(keys) => keys,
            None => match login::ask_keys(&mut commands, &events, problem.take()).await {
                Ok(keys) => keys,
                Err(_) => return,
            },
        };
        let wire = dial(Arc::clone(&store), chosen.id);
        let entered = if store.me().ok().flatten().is_some() {
            match login::who_am_i(&*wire).await {
                Ok(user) => Ok(user),
                Err(error) if is_signed_out(&error) => {
                    wire.close().await;
                    signed_out(&store, &events, &error).await;
                    return;
                }
                Err(error) if error.is("API_ID_INVALID") => Err(End::BadKeys),
                Err(_) => Err(End::Dropped),
            }
        } else {
            login::enter(&*wire, &store, &chosen, &mut commands, &events).await
        };
        match entered {
            Ok(user) => {
                let _ = store.set_app_keys(&chosen);
                shared.remember(&chosen);
                let ctx = Ctx::new(Arc::clone(&wire), Arc::clone(&store), events.clone(), user.id);
                let over = online(&ctx, &user, &mut commands).await;
                ctx.calls.end_all();
                wire.close().await;
                if let Over::Dropped = over {
                    tracing::debug!(account = %context.id, "the line of a Telegram account broke");
                }
                return;
            }
            Err(End::BadKeys) => {
                wire.close().await;
                let _ = store.forget_app_keys();
                shared.forget(&chosen);
                problem = Some(LoginProblem::BadCredentials);
            }
            Err(End::NewKeys(other)) => {
                wire.close().await;
                keys = Some(other);
            }
            Err(End::Quit | End::Dropped) => {
                wire.close().await;
                return;
            }
        }
    }
}

/// The service no longer takes this session for the account: what was kept of it is
/// of no use, and says so.
async fn signed_out(store: &Store, events: &mpsc::Sender<Event>, error: &InvocationError) {
    let _ = store.forget_account();
    let state = if error.is("USER_DEACTIVATED*") {
        LinkState::Blocked(BlockReason::Other("a conta foi desativada pelo Telegram".to_owned()))
    } else {
        LinkState::LoggedOut
    };
    let _ = events.send(Event::State(state)).await;
}

/// How often the channel or group on screen is looked at.
const WATCH: std::time::Duration = std::time::Duration::from_secs(20);

async fn online<W: Wire>(ctx: &Arc<Ctx<W>>, user: &tl::types::User, commands: &mut mpsc::Receiver<Command>) -> Over {
    let profile = Profile {
        phone: user.phone.as_ref().map(|phone| phone.chars().filter(char::is_ascii_digit).collect()),
        push_name: user_name(user),
        business: None,
        address: Some(ctx.me_jid()),
    };
    if !ctx.tell(Event::Profile(profile)).await {
        return Over::Quit;
    }
    let Ok(mut batches) = ctx.wire.follow().await else { return Over::Dropped };
    if !ctx.tell(Event::State(LinkState::Online)).await {
        return Over::Quit;
    }
    if let Err(error) = sync::dialogs(ctx).await {
        if is_signed_out(&error) {
            signed_out(&ctx.store, &ctx.events, &error).await;
            return Over::SignedOut;
        }
        return Over::Dropped;
    }
    // What goes out goes one at a time, so that a chat keeps its order.
    let (outbox, queue) = mpsc::unbounded_channel();
    let mut tasks = JoinSet::new();
    tasks.spawn(send::run(Arc::clone(ctx), queue));
    let mut watch = tokio::time::interval(WATCH);
    watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                None | Some(Command::Shutdown) => {
                    let _ = ctx.wire.invoke(&tl::functions::account::UpdateStatus { offline: true }).await;
                    return Over::Quit;
                }
                Some(Command::Logout) => {
                    let _ = ctx.wire.invoke(&tl::functions::auth::LogOut {}).await;
                    let _ = ctx.store.forget_account();
                    ctx.tell(Event::State(LinkState::LoggedOut)).await;
                    return Over::SignedOut;
                }
                Some(
                    command @ (Command::SendText { .. }
                    | Command::SendContact { .. }
                    | Command::SendMedia { .. }
                    | Command::Forward { .. }),
                ) => {
                    let _ = outbox.send(command);
                }
                Some(Command::CancelSend { id }) => {
                    ctx.state().cancelled.insert(id);
                    ctx.gave_up.notify_waiters();
                }
                // The account is in: there is no step to answer.
                Some(Command::Login(_)) => {}
                Some(
                    command @ (Command::PlaceCall { .. }
                    | Command::AnswerCall { .. }
                    | Command::RejectCall { .. }
                    | Command::HangUp { .. }
                    | Command::MuteCall { .. }
                    | Command::CallCamera { .. }),
                ) => {
                    tasks.spawn(call::command(Arc::clone(ctx), command));
                }
                Some(command) => {
                    tasks.spawn(act::handle(Arc::clone(ctx), command));
                }
            },
            batch = batches.recv() => match batch {
                Some(Ok(batch)) => {
                    if !updates::apply(ctx, batch).await {
                        return Over::Quit;
                    }
                }
                Some(Err(error)) if is_signed_out(&error) => {
                    signed_out(&ctx.store, &ctx.events, &error).await;
                    return Over::SignedOut;
                }
                Some(Err(_)) | None => return Over::Dropped,
            },
            // Only to let go of what finished.
            Some(_) = tasks.join_next() => {}
            _ = watch.tick() => {
                let watched = ctx.state().watching.clone();
                if let Some(chat) = watched {
                    tasks.spawn(sync::peek(Arc::clone(ctx), chat));
                }
            }
        }
    }
}
