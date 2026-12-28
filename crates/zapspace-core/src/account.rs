//! One account: its shared state, the handle the UI holds, and the actor that
//! owns its connection.
//!
//! The actor is a single task that is the only writer of the account's archive
//! and the only owner of its backend session. Everything that touches one
//! account goes through it, so there are no locks to order and one account
//! cannot stall another.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{debug, error, info, warn};
use zapspace_model::{
    AccountDirs, AccountId, AccountProfile, Change, Channel, ChatMeta, ContactInfo, DeliveryStatus, Extra, FetchError,
    Jid, LinkState, LoginInput, MediaPart, Message, MessageChange, MessageId, MessageKind, Once, Origin, OutgoingMedia,
    Quote, ReadTarget, Secret, SecretKey, Timestamp, Unread, sticker_sound_path,
};
use zapspace_store::{Archive, IngestOutcome, PendingMedia, PendingText, StoreError};
use zapspace_wa::{AccountContext, Backend, Command, Committed, Event as WaEvent, FetchOf, Profile, Reply, Session};

use crate::backoff::{Backoff, BackoffConfig};
use crate::event::{Event, Focus, Problem};
use crate::viewing;

/// The clocks the actor runs on.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub backoff: BackoffConfig,
    /// A session that stayed online this long was healthy: the back-off starts
    /// over instead of growing across unrelated failures.
    pub stable_after: Duration,
    /// How long a backend gets to stop cleanly before it is aborted.
    pub stop_grace: Duration,
    /// A text that waited longer than this for a connection is marked failed
    /// instead of being sent late, hours after the user wrote it.
    pub outbox_max_age: Duration,
    /// How long after connecting an account that knows nobody's saved name asks for
    /// the phone's address book. A device that was just linked gets it by itself in
    /// that time, and is then not asked.
    pub address_book_after: Duration,
    /// The pause between two profile pictures. Asking for many at once is what a
    /// program harvesting accounts does, and the servers treat it as that.
    pub avatar_spacing: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            backoff: BackoffConfig::default(),
            stable_after: Duration::from_secs(30),
            stop_grace: Duration::from_secs(5),
            outbox_max_age: Duration::from_secs(600),
            address_book_after: Duration::from_secs(45),
            avatar_spacing: Duration::from_millis(1500),
        }
    }
}

/// How long the prepared file of an attachment that failed to send is kept, so
/// that it can still be sent again. After that it is let go.
const FAILED_MEDIA_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

/// A file in the outbox folder that no message refers to is a leftover of a
/// crash, but only once it is this old: the window may have just prepared it.
const ORPHAN_GRACE: Duration = Duration::from_secs(10 * 60);

/// A profile picture is looked up again after this long.
const AVATAR_FRESH: Duration = Duration::from_secs(7 * 24 * 3600);

/// The most profile pictures asked for while the app runs, per account.
const AVATARS_PER_RUN: usize = 600;

/// The most hidden phone numbers looked up when an account connects.
const HIDDEN_NUMBERS_AT_ONCE: usize = 4000;
/// Chats shown as a bare number whose names are asked of the server at each start:
/// the newest ones, which is where a store's order updates are.
const NAMELESS_AT_ONCE: usize = 200;

/// Set in the archive once the address book was asked for, so that it is asked once.
const ADDRESS_BOOK_ASKED: &str = "contacts.address_book_asked";
/// Where the communities the account has groups in are kept, as [`zapspace_model::Community::encode`] writes them.
const COMMUNITIES: &str = "groups.communities";

/// The profile pictures waiting to be asked for, one at a time.
#[derive(Default)]
pub(crate) struct Avatars {
    waiting: std::collections::VecDeque<Jid>,
    /// Asked for since the app started, so that each is asked once.
    asked: HashSet<Jid>,
    /// Whether something is working through `waiting` right now.
    running: bool,
}

/// What the UI and the actor both see of an account.
pub(crate) struct Shared {
    pub(crate) id: AccountId,
    /// The service the account talks to. It never changes.
    pub(crate) channel: Channel,
    pub(crate) dirs: AccountDirs,
    pub(crate) archive: Arc<Archive>,
    events: broadcast::Sender<Event>,
    profile: Mutex<AccountProfile>,
    unread: Mutex<Unread>,
    state: watch::Sender<LinkState>,
    /// The colour of the card and the page of the address of each status of words that
    /// was asked for in this run: what the archive does not keep of them.
    status_cards: Mutex<HashMap<MessageId, StatusCard>>,
    /// One change of settings at a time: each is sent, and everything read again, before the
    /// next, so that what is told last is what the server has.
    settings_turn: tokio::sync::Mutex<()>,
}

/// How a status of words looks to who receives it.
#[derive(Clone)]
struct StatusCard {
    background: u32,
    link: Option<zapspace_model::LinkPreview>,
}

/// The card of a status whose colour was forgotten (the program was closed before it went).
const PLAIN_CARD: u32 = 0xFF1E_6E4F;

impl Shared {
    pub(crate) fn new(
        dirs: AccountDirs,
        archive: Arc<Archive>,
        events: broadcast::Sender<Event>,
        profile: AccountProfile,
    ) -> Self {
        Self {
            id: profile.id,
            channel: profile.channel,
            dirs,
            archive,
            events,
            profile: Mutex::new(profile),
            unread: Mutex::new(Unread::default()),
            state: watch::channel(LinkState::Connecting).0,
            status_cards: Mutex::default(),
            settings_turn: tokio::sync::Mutex::new(()),
        }
    }

    pub(crate) fn emit(&self, event: Event) {
        // No receiver is not an error: the UI may simply not be listening yet.
        let _ = self.events.send(event);
    }

    pub(crate) fn set_state(&self, state: LinkState) {
        let changed = self.state.send_if_modified(|current| {
            if *current == state {
                return false;
            }
            current.clone_from(&state);
            true
        });
        if changed {
            self.emit(Event::LinkChanged { account: self.id, state });
        }
    }

    pub(crate) fn profile(&self) -> AccountProfile {
        lock(&self.profile).clone()
    }

    pub(crate) fn change_profile(&self, change: impl FnOnce(&mut AccountProfile)) -> AccountProfile {
        let mut profile = lock(&self.profile);
        change(&mut profile);
        profile.clone()
    }

    fn unread(&self) -> Unread {
        *lock(&self.unread)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the UI asks of one account.
/// How long what a person posts as their status is kept, and shown.
pub const STORY_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

/// A change to the account's folders, made on the service.
#[derive(Clone, PartialEq, Eq)]
pub enum FolderChange {
    /// Make a folder called `name` with `chat` in it (`id` is `None`), or rename one.
    Save {
        id: Option<String>,
        name: String,
        chat: Option<Jid>,
    },
    Delete {
        id: String,
    },
    /// Put a chat in a folder, or take it out.
    Chat {
        id: String,
        chat: Jid,
        inside: bool,
    },
}

impl std::fmt::Debug for FolderChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Save { id, .. } => f.debug_struct("Save").field("id", id).finish_non_exhaustive(),
            Self::Delete { id } => f.debug_struct("Delete").field("id", id).finish(),
            Self::Chat { id, inside, .. } => {
                f.debug_struct("Chat").field("id", id).field("inside", inside).finish_non_exhaustive()
            }
        }
    }
}

pub(crate) enum Cmd {
    /// Change the account's folders.
    Folder(FolderChange),
    SendText {
        chat: Jid,
        id: MessageId,
        text: String,
        quote: Option<Quote>,
        /// The text is a contact card (see `zapspace_model::card_text`).
        card: bool,
        /// The page of the address in the text, and whether it goes without one.
        link: Option<zapspace_model::LinkPreview>,
        bare_link: bool,
    },
    SendMedia {
        chat: Jid,
        id: MessageId,
        media: OutgoingMedia,
    },
    MarkRead {
        chat: Jid,
    },
    /// What somebody sent to be seen a single time was opened.
    OpenOnce {
        chat: Jid,
        id: MessageId,
    },
    Fetch {
        chat: Jid,
        id: MessageId,
        part: MediaPart,
        /// The user asked for it, so the phone may be bothered for a file that expired.
        asked: bool,
    },
    /// Send again a message that failed.
    Retry {
        chat: Jid,
        id: MessageId,
    },
    /// Throw away a message that failed.
    Discard {
        chat: Jid,
        id: MessageId,
    },
    /// Delete a chat and all that is kept of it here.
    DeleteChat {
        chat: Jid,
    },
    /// Leave a group, take everybody out first when the account may, and delete the chat.
    EndGroup {
        chat: Jid,
    },
    /// Send a message that is kept here on to other chats.
    Forward {
        from: Jid,
        id: MessageId,
        to: Vec<Jid>,
    },
    /// Give up on a message that is still waiting or going out.
    Cancel {
        chat: Jid,
        id: MessageId,
    },
    /// Change the words of a message this account sent, or take it back.
    Change {
        chat: Jid,
        id: MessageId,
        change: Change,
    },
    /// The small picture of a person or a group is wanted on screen.
    Avatar {
        jid: Jid,
    },
    /// Start a conversation with a phone number.
    /// Who would see a status published now.
    StatusReach,
    FindNumber {
        phone: String,
    },
    /// Ask who is in a group.
    GroupMembers {
        chat: Jid,
    },
    /// Ask the service for the history of calls.
    CallLog,
    /// Change a group: its name, what it says about itself, who is in it.
    ChangeGroup {
        chat: Jid,
        change: zapspace_wa::GroupChange,
    },
    /// Ask what the account is set to on WhatsApp.
    Settings,
    /// Ask for what the account itself sells.
    Catalog,
    /// Change one of those settings.
    ChangeSetting {
        change: zapspace_wa::SettingChange,
    },
    /// Refuse a call that is ringing.
    RejectCall {
        id: String,
    },
    /// Answer, place, mute or end a call. Boxed: the ends of the sound are fat.
    Call(Box<Command>),
    /// Pin a chat in this app, or let it go.
    Pin {
        chat: Jid,
        pinned: bool,
    },
    /// Mute a chat, or unpin one on the phone.
    SetChat {
        meta: ChatMeta,
    },
    Start {
        pair_phone: Option<String>,
        /// What the user typed to link the account again, for a channel linked that way.
        credential: Option<Secret>,
    },
    /// What the user typed at a step of entering the account.
    Login(LoginInput),
    /// Something only a session that is running can answer.
    Ask(Ask),
    Stop,
    /// Stop and exit; the files stay.
    Shutdown {
        done: oneshot::Sender<()>,
    },
    /// Stop (unlinking from the phone if asked) and exit; the caller deletes
    /// the files afterwards.
    Remove {
        unlink: bool,
        done: oneshot::Sender<()>,
    },
}

/// What is asked of the service itself, on the side, for the services that have it.
/// With the account away each is answered at once as something that could not be asked.
pub(crate) enum Ask {
    /// A page of what the chat has from before what is kept.
    Older {
        chat: Jid,
    },
    /// The user is writing in the chat.
    Typing {
        chat: Jid,
    },
    Join {
        chat: Jid,
    },
    PressButton {
        chat: Jid,
        id: MessageId,
        data: Vec<u8>,
    },
    BotCommands {
        chat: Jid,
    },
    /// What the service makes of the address in a text that is being written.
    LinkPage {
        text: String,
        serial: u64,
    },
    /// The picture of the page of a message's address, which the service keeps apart.
    LinkPicture {
        chat: Jid,
        id: MessageId,
    },
    Sponsored {
        chat: Jid,
    },
    SponsoredSeen {
        chat: Jid,
        token: Vec<u8>,
    },
    SponsoredClicked {
        chat: Jid,
        token: Vec<u8>,
    },
}

/// A cheap, cloneable reference to one account. Methods return immediately:
/// they queue work for the account's actor.
#[derive(Clone)]
pub struct AccountHandle {
    pub(crate) shared: Arc<Shared>,
    pub(crate) commands: mpsc::UnboundedSender<Cmd>,
}

impl fmt::Debug for AccountHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountHandle").field("id", &self.shared.id).finish_non_exhaustive()
    }
}

impl AccountHandle {
    pub fn id(&self) -> AccountId {
        self.shared.id
    }

    pub fn profile(&self) -> AccountProfile {
        self.shared.profile()
    }

    pub fn link_state(&self) -> LinkState {
        self.shared.state.borrow().clone()
    }

    /// A receiver that always holds the latest [`LinkState`].
    pub fn watch_link_state(&self) -> watch::Receiver<LinkState> {
        self.shared.state.subscribe()
    }

    /// The account's archive. Reads are safe from any thread, including the UI
    /// thread: they use their own connection and never wait for a write.
    pub fn archive(&self) -> &Arc<Archive> {
        &self.shared.archive
    }

    /// The numbers for this account's tab badge.
    pub fn unread(&self) -> Unread {
        self.shared.unread()
    }

    /// Queues a text for sending and returns the id it will have. The message
    /// is stored as pending at once, so it shows up in the chat even before the
    /// network is involved, and it is sent when the account is online.
    pub fn send_text(&self, chat: &Jid, text: impl Into<String>) -> MessageId {
        let id = MessageId::generate();
        let _ = self.commands.send(Cmd::SendText {
            chat: chat.clone(),
            id: id.clone(),
            text: text.into(),
            quote: None,
            card: false,
            link: None,
            bare_link: false,
        });
        id
    }

    /// Queues somebody's contact card for sending: a name and a phone number (digits,
    /// with the country code). It waits in the outbox as a text does.
    pub fn send_contact(&self, chat: &Jid, name: &str, phone: &str) -> MessageId {
        let id = MessageId::generate();
        let _ = self.commands.send(Cmd::SendText {
            chat: chat.clone(),
            id: id.clone(),
            text: zapspace_model::card_text(name, phone),
            quote: None,
            card: true,
            link: None,
            bare_link: false,
        });
        id
    }

    /// As [`Self::send_text`], for a text that answers a message of the chat: it goes
    /// out saying which one, and shows it above its own words.
    pub fn send_reply(&self, chat: &Jid, text: impl Into<String>, quote: Quote) -> MessageId {
        let id = MessageId::generate();
        let _ = self.commands.send(Cmd::SendText {
            chat: chat.clone(),
            id: id.clone(),
            text: text.into(),
            quote: Some(quote),
            card: false,
            link: None,
            bare_link: false,
        });
        id
    }

    /// As [`Self::send_text`] and [`Self::send_reply`], saying what goes with the first
    /// web address of the text: with `link`, its page, shown as a card under the words
    /// here and wherever the message is read; with `bare_link`, nothing, even where the
    /// service would make a page of it by itself. The page is kept with the message, so
    /// a text that only goes out later goes with it all the same.
    pub fn send_text_linked(
        &self,
        chat: &Jid,
        text: impl Into<String>,
        quote: Option<Quote>,
        link: Option<zapspace_model::LinkPreview>,
        bare_link: bool,
    ) -> MessageId {
        let id = MessageId::generate();
        let link = link.and_then(zapspace_model::LinkPreview::kept);
        let bare_link = bare_link && link.is_none();
        let _ = self.commands.send(Cmd::SendText {
            chat: chat.clone(),
            id: id.clone(),
            text: text.into(),
            quote,
            card: false,
            link,
            bare_link,
        });
        id
    }

    /// Where prepared attachments go: a private folder of this account, created
    /// on first use. Put the file here, then hand it to [`AccountHandle::send_media`].
    pub fn outbox_dir(&self) -> io::Result<PathBuf> {
        self.shared.dirs.ensure_outbox()
    }

    /// Queues a prepared attachment for sending and returns the id it will have.
    /// Like a text, it is stored as pending at once, so it shows up in the chat
    /// before the network is involved, and it goes out when the account is
    /// online (and as long as the file is still there).
    ///
    /// The file has to stay where it is until the message is sent. The engine
    /// deletes it afterwards, but only when it lies inside
    /// [`AccountHandle::outbox_dir`]: a file anywhere else is only ever read.
    pub fn send_media(&self, chat: &Jid, media: OutgoingMedia) -> MessageId {
        let id = MessageId::generate();
        let _ = self.commands.send(Cmd::SendMedia { chat: chat.clone(), id: id.clone(), media });
        id
    }

    /// Publishes a prepared photo or video as a status ("story") of this account and
    /// returns the id it will have. It is kept and sent like an attachment, in the
    /// conversation of statuses, and goes to the people of the phone's address book that
    /// the rule set on the phone lets see it ([`AccountHandle::ask_status_reach`] tells
    /// who they are). With nobody to see it, or under a rule that cannot be followed, it
    /// fails like a message that could not be sent.
    pub fn post_status(&self, media: OutgoingMedia) -> MessageId {
        self.send_media(&Jid::new(Jid::STATUS), media)
    }

    /// Publishes words as a status of this account and returns the id it will have: on a
    /// card of the colour `background` (0xAARRGGBB) and, with `link`, showing the page of
    /// the address in the words. It is kept and sent like a text, in the conversation of
    /// statuses, for the people [`AccountHandle::post_status`] would reach. The colour and
    /// the page are not kept in the archive: a status that only goes out after the
    /// program was closed and opened again goes on a plain card.
    pub fn post_status_text(
        &self,
        text: impl Into<String>,
        background: u32,
        link: Option<zapspace_model::LinkPreview>,
    ) -> MessageId {
        let id = MessageId::generate();
        self.shared
            .status_cards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), StatusCard { background, link });
        let _ = self.commands.send(Cmd::SendText {
            chat: Jid::new(Jid::STATUS),
            id: id.clone(),
            text: text.into(),
            quote: None,
            card: false,
            link: None,
            bare_link: false,
        });
        id
    }

    /// Takes back a status this account published, for the people a status reaches now
    /// (the list it went to is not kept). It works like [`AccountHandle::revoke_message`].
    pub fn remove_status(&self, id: &MessageId) {
        self.revoke_message(&Jid::new(Jid::STATUS), id);
    }

    /// Sends a message of `from` on to each chat in `to`, marked as forwarded. Words go
    /// as words; an attachment goes by the keys it came with, so nothing is uploaded
    /// again and it works for a file that was never brought here. Each copy shows up in
    /// its chat as a message on its way out. The account has to be online and the
    /// message has to be one that can go on: otherwise [`Event::ForwardRefused`] says
    /// so and nothing is sent.
    pub fn forward(&self, from: &Jid, id: &MessageId, to: &[Jid]) {
        let _ = self.commands.send(Cmd::Forward { from: from.clone(), id: id.clone(), to: to.to_vec() });
    }

    /// Asks who would see a status published now. [`Event::StatusReach`] answers.
    pub fn ask_status_reach(&self) {
        let _ = self.commands.send(Cmd::StatusReach);
    }

    /// Brings the file of a message (the sharp photo, the audio, the document) to
    /// a private folder of this account and says where it is with
    /// [`Event::MediaFetched`]. A file that was already brought is answered at
    /// once, with no network. The folder is emptied whenever the account starts
    /// or stops, so the path is only good for now: ask again next time.
    pub fn fetch_media(&self, chat: &Jid, id: &MessageId, part: MediaPart) {
        let _ = self.commands.send(Cmd::Fetch { chat: chat.clone(), id: id.clone(), part, asked: true });
    }

    /// Says that the attachment of a message somebody sent to be seen a single time is
    /// on show: from here on it cannot be brought again, and whoever sent it is told it
    /// was opened. Ask once its file is here ([`Event::MediaFetched`]); the file itself
    /// is the caller's to delete when the user is done with it.
    pub fn open_once(&self, chat: &Jid, id: &MessageId) {
        let _ = self.commands.send(Cmd::OpenOnce { chat: chat.clone(), id: id.clone() });
    }

    /// As [`AccountHandle::fetch_media`], for a file nobody asked to open (a sticker
    /// the conversation wants to draw): when the servers no longer have it, that is
    /// the answer, and the phone is not asked to send it again.
    pub fn fetch_media_unasked(&self, chat: &Jid, id: &MessageId, part: MediaPart) {
        let _ = self.commands.send(Cmd::Fetch { chat: chat.clone(), id: id.clone(), part, asked: false });
    }

    /// Says that the picture of a person or a group is on screen and would be nice to
    /// have. One that is not kept, or was last looked up long ago, is asked of the
    /// server, a few at a time and never twice; [`Event::AvatarChanged`] says when the
    /// archive has it. Ask only for what the user is looking at.
    pub fn want_avatar(&self, jid: &Jid) {
        let _ = self.commands.send(Cmd::Avatar { jid: jid.clone() });
    }

    /// Sends again a message that failed to go out. It goes to the end of its chat and
    /// waits like a new one. An attachment can only be tried again while its prepared file
    /// is kept, which is for a week after it failed; nothing happens otherwise.
    pub fn retry_send(&self, chat: &Jid, id: &MessageId) {
        let _ = self.commands.send(Cmd::Retry { chat: chat.clone(), id: id.clone() });
    }

    /// Throws away a message that failed to go out, with its prepared file. A message that
    /// is waiting or was sent is left alone.
    pub fn discard_send(&self, chat: &Jid, id: &MessageId) {
        let _ = self.commands.send(Cmd::Discard { chat: chat.clone(), id: id.clone() });
    }

    /// Gives up on a message that has not gone out yet: one that waits for the connection, or
    /// an attachment that is going up (the upload stops). It becomes a message that failed,
    /// which can be sent again or thrown away. If the server had already taken it, it stays sent.
    pub fn cancel_send(&self, chat: &Jid, id: &MessageId) {
        let _ = self.commands.send(Cmd::Cancel { chat: chat.clone(), id: id.clone() });
    }

    /// Changes the words of a message this account sent. Nothing is stored until the server
    /// has taken the change: the message then shows the new words, marked as edited, and
    /// [`Event::MessagesChanged`] says so. If it could not be done (the account is offline,
    /// the server refused), [`Event::ChangeRefused`] says so and the message stays as it was.
    /// WhatsApp only lets a text be edited for some minutes after it was sent.
    pub fn edit_message(&self, chat: &Jid, id: &MessageId, text: &str) {
        let change = Change::Edited(text.to_owned());
        let _ = self.commands.send(Cmd::Change { chat: chat.clone(), id: id.clone(), change });
    }

    /// Takes a message, sent or received, out of this account's own copy of the chat.
    /// The others in the chat keep it. Answered as [`AccountHandle::revoke_message`] is.
    pub fn remove_message(&self, chat: &Jid, id: &MessageId) {
        let _ = self.commands.send(Cmd::Change { chat: chat.clone(), id: id.clone(), change: Change::Removed });
    }

    /// Takes back, for everyone in the chat, a message this account sent. It works like
    /// [`AccountHandle::edit_message`]; what the message was is then erased here too.
    pub fn revoke_message(&self, chat: &Jid, id: &MessageId) {
        let _ = self.commands.send(Cmd::Change { chat: chat.clone(), id: id.clone(), change: Change::Revoked });
    }

    /// Answers a message of the chat with an emoji, or, with `None`, takes the answer
    /// back. Anybody's message can be answered. It works like
    /// [`AccountHandle::edit_message`]: the archive changes when the server took it.
    pub fn react(&self, chat: &Jid, id: &MessageId, emoji: Option<&str>) {
        let change = Change::Reacted(emoji.map(str::to_owned));
        let _ = self.commands.send(Cmd::Change { chat: chat.clone(), id: id.clone(), change });
    }

    /// Starts a conversation with a phone number (digits only, with the country code).
    /// The server is asked whether the number is on WhatsApp and under which address;
    /// [`Event::NumberFound`] brings the answer, and the chat exists by then.
    ///
    /// On a service where people are found by the name they chose
    /// (`Capabilities::start_by_handle`), `phone` is that name, with or without "@",
    /// and what is found may be a person, a program, a group or a channel.
    pub fn start_chat(&self, phone: &str) {
        let _ = self.commands.send(Cmd::FindNumber { phone: phone.to_owned() });
    }

    /// Asks the service for what the account itself sells, when it is a company's;
    /// [`Event::Catalog`] brings the answer.
    pub fn ask_catalog(&self) {
        let _ = self.commands.send(Cmd::Catalog);
    }

    /// Asks the server what the account is set to on WhatsApp (privacy, who is blocked, the
    /// name and the line about itself); [`Event::Settings`] brings the answer.
    pub fn ask_settings(&self) {
        let _ = self.commands.send(Cmd::Settings);
    }

    /// Changes one setting of the account on WhatsApp, on every device. When the server
    /// takes it, [`Event::Settings`] brings everything as it is now; otherwise nothing
    /// changes and [`Event::SettingNotChanged`] says so.
    pub fn change_setting(&self, change: zapspace_wa::SettingChange) {
        let _ = self.commands.send(Cmd::ChangeSetting { change });
    }

    /// Asks the server who is in a group; [`Event::GroupMembers`] brings the answer. A text
    /// sent to the group with "@" and the digits of a member's address points at them.
    pub fn ask_group_members(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::GroupMembers { chat: chat.clone() });
    }

    /// Asks the service for the account's history of calls, received and placed, when it
    /// keeps one to ask for. What comes is kept in the archive (see `Archive::calls`), and
    /// [`Event::CallsChanged`] says so; calls heard here are kept as they end.
    pub fn ask_call_log(&self) {
        let _ = self.commands.send(Cmd::CallLog);
    }

    /// Changes a group on the service, for everybody in it: what it is called, what it says
    /// about itself, who is in it. When the service takes it, [`Event::GroupMembers`] brings
    /// the group as it is now; otherwise nothing changes and [`Event::GroupNotChanged`]
    /// says why.
    pub fn change_group(&self, chat: &Jid, change: zapspace_wa::GroupChange) {
        let _ = self.commands.send(Cmd::ChangeGroup { chat: chat.clone(), change });
    }

    /// Pins a chat to the top of the list, or lets it go. A pin is kept in this app only,
    /// so there may be as many as the user likes (WhatsApp keeps three) and it works with
    /// the account offline; the phone does not show it. Letting go of a chat that was
    /// pinned on the phone does ask the server, and [`Event::ChatRefused`] says when that
    /// could not be done. [`Event::ChatsChanged`] follows either way.
    pub fn pin_chat(&self, chat: &Jid, pinned: bool) {
        let _ = self.commands.send(Cmd::Pin { chat: chat.clone(), pinned });
    }

    /// Deletes a chat on every device of the account, the phone included, and then here,
    /// with everything kept of it: the messages, their small pictures, the files that
    /// were brought to be seen and the ones waiting to go out. [`Event::ChatsChanged`]
    /// follows. With the account away, or when the server does not take it, nothing is
    /// deleted anywhere and [`Event::ChatNotDeleted`] says so.
    pub fn delete_chat(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::DeleteChat { chat: chat.clone() });
    }

    /// Closes a group in one go, on WhatsApp and here: when the account is an admin of it
    /// everybody else is taken out, so that it is over for them too; then the account
    /// leaves it, and the chat is deleted like [`AccountHandle::delete_chat`] does.
    /// [`Event::GroupEnded`] says how far it went; with the account away, or when the
    /// server would not let the account out, nothing is deleted and
    /// [`Event::GroupNotEnded`] says so.
    pub fn end_group(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::EndGroup { chat: chat.clone() });
    }

    /// Refuses a call that is ringing ([`Event::Call`] told its id). The caller hears that
    /// it was declined; the account's other devices stop ringing.
    pub fn reject_call(&self, id: &str) {
        let _ = self.commands.send(Cmd::RejectCall { id: id.to_owned() });
    }

    /// Answers a voice call that is ringing; its sound goes through `audio`.
    /// [`Event::Call`] tells when the two sides hear each other, or that it failed.
    /// With `video`, and when the caller offered pictures, the call has them too.
    pub fn answer_call(&self, id: &str, audio: zapspace_wa::CallAudio, video: Option<zapspace_wa::CallVideo>) {
        let _ = self.commands.send(Cmd::Call(Box::new(Command::AnswerCall { id: id.to_owned(), audio, video })));
    }

    /// Calls `to`, voice only. [`Event::Call`] brings the call's id while it rings there,
    /// then what becomes of it; a call that could not even start comes with no id.
    /// With `video` it is a call with pictures.
    pub fn place_call(&self, to: &Jid, audio: zapspace_wa::CallAudio, video: Option<zapspace_wa::CallVideo>) {
        let _ = self.commands.send(Cmd::Call(Box::new(Command::PlaceCall { to: to.clone(), audio, video })));
    }

    /// Stops sending the camera's pictures in a call that has them, or sends them again.
    pub fn call_camera(&self, id: &str, on: bool) {
        let _ = self.commands.send(Cmd::Call(Box::new(Command::CallCamera { id: id.to_owned(), on })));
    }

    /// Ends a call answered or placed here.
    pub fn hang_up(&self, id: &str) {
        let _ = self.commands.send(Cmd::Call(Box::new(Command::HangUp { id: id.to_owned() })));
    }

    /// Closes or opens the microphone of a call, and tells the other side.
    pub fn mute_call(&self, id: &str, muted: bool) {
        let _ = self.commands.send(Cmd::Call(Box::new(Command::MuteCall { id: id.to_owned(), muted })));
    }

    /// Changes the account's folders on the service. What it takes comes back as
    /// [`Event::FoldersChanged`]; [`Event::FolderRefused`] says when it did not.
    pub fn change_folder(&self, change: FolderChange) {
        let _ = self.commands.send(Cmd::Folder(change));
    }

    /// The communities the account has groups in, as they were last told.
    pub fn communities(&self) -> Vec<zapspace_model::Community> {
        let kept = self.archive().meta(COMMUNITIES).ok().flatten().unwrap_or_default();
        zapspace_model::Community::decode(&kept)
    }

    /// The account's folders as they were last told, in order.
    pub fn folders(&self) -> Vec<zapspace_model::Folder> {
        self.archive().folders().unwrap_or_default()
    }

    /// Mutes a chat until `until` ([`Timestamp::MAX`] for good), or, with `None`, lets it
    /// ring again. Answered like [`AccountHandle::pin_chat`].
    pub fn mute_chat(&self, chat: &Jid, until: Option<Timestamp>) {
        let mut meta = ChatMeta::new(chat.clone());
        meta.muted_until = Some(until);
        let _ = self.commands.send(Cmd::SetChat { meta });
    }

    /// The user opened or read a chat: clears its unread count and tells the
    /// senders.
    pub fn mark_read(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::MarkRead { chat: chat.clone() });
    }

    /// Connects again after a stop, a logout or a refusal. With `pair_phone`
    /// an unlinked account asks for a code to type on the phone instead of
    /// showing a QR code.
    pub fn start(&self, pair_phone: Option<String>) {
        let _ = self.commands.send(Cmd::Start { pair_phone, credential: None });
    }

    /// Connects again an account that is linked by something the user types (the values
    /// of an application), with new ones: after the old ones were refused.
    pub fn start_with(&self, credential: Secret) {
        let _ = self.commands.send(Cmd::Start { pair_phone: None, credential: Some(credential) });
    }

    /// The service this account talks to.
    pub fn channel(&self) -> Channel {
        self.shared.channel
    }

    /// Answers a step of entering the account: what [`LinkState::Pairing`] asks with a
    /// `PairingPrompt::Ask`, or one of the choices of its screen. The next
    /// [`Event::LinkChanged`] tells what came of it. With the account stopped, it is
    /// started again (with the application's values, when that is what was typed).
    pub fn login(&self, input: LoginInput) {
        let _ = self.commands.send(Cmd::Login(input));
    }

    /// Asks the service for a page of what a chat has from before what is kept here,
    /// for a service that gives its history when asked
    /// (`Capabilities::history_on_demand`). [`Event::OlderLoaded`] tells when it is in
    /// the archive, and whether there may be more.
    pub fn load_older(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::Ask(Ask::Older { chat: chat.clone() }));
    }

    /// Tells the service the user is writing in a chat. To be said again every few
    /// seconds while they are.
    pub fn typing(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::Ask(Ask::Typing { chat: chat.clone() }));
    }

    /// Joins a channel or a group the account is only looking at; [`Event::Joined`]
    /// tells whether the service took it.
    pub fn join(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::Ask(Ask::Join { chat: chat.clone() }));
    }

    /// Presses a button under a message of a program; [`Event::ButtonAnswered`] brings
    /// what the program said.
    pub fn press_button(&self, chat: &Jid, id: &MessageId, data: Vec<u8>) {
        let _ = self.commands.send(Cmd::Ask(Ask::PressButton { chat: chat.clone(), id: id.clone(), data }));
    }

    /// Asks which commands a program takes; [`Event::BotCommands`] brings them.
    pub fn ask_bot_commands(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::Ask(Ask::BotCommands { chat: chat.clone() }));
    }

    /// Asks the service what it makes of the first web address in a text that is being
    /// written, where the service is the one that makes the page
    /// ([`zapspace_model::Capabilities::link_pages`]): it visits the site, this computer
    /// does not. [`Event::LinkPage`] brings the answer, with the `serial` given here.
    pub fn ask_link_page(&self, text: impl Into<String>, serial: u64) {
        let _ = self.commands.send(Cmd::Ask(Ask::LinkPage { text: text.into(), serial }));
    }

    /// Asks the service for the picture of the page of a message's address, where it is
    /// kept apart from the message. When it comes it is kept with the message, and
    /// [`Event::MessagesChanged`] says so; when it does not, nothing is said.
    pub fn want_link_picture(&self, chat: &Jid, id: &MessageId) {
        let _ = self.commands.send(Cmd::Ask(Ask::LinkPicture { chat: chat.clone(), id: id.clone() }));
    }

    /// Asks for the sponsored messages of a channel; [`Event::Sponsored`] brings them.
    pub fn ask_sponsored(&self, chat: &Jid) {
        let _ = self.commands.send(Cmd::Ask(Ask::Sponsored { chat: chat.clone() }));
    }

    /// A sponsored message was on screen.
    pub fn sponsored_seen(&self, chat: &Jid, token: Vec<u8>) {
        let _ = self.commands.send(Cmd::Ask(Ask::SponsoredSeen { chat: chat.clone(), token }));
    }

    /// A sponsored message was clicked.
    pub fn sponsored_clicked(&self, chat: &Jid, token: Vec<u8>) {
        let _ = self.commands.send(Cmd::Ask(Ask::SponsoredClicked { chat: chat.clone(), token }));
    }

    /// Disconnects. The data stays and the account can be started again.
    pub fn stop(&self) {
        let _ = self.commands.send(Cmd::Stop);
    }
}

// ---------------------------------------------------------------------------
// The actor
// ---------------------------------------------------------------------------

pub(crate) struct Actor {
    pub(crate) shared: Arc<Shared>,
    pub(crate) backend: Arc<dyn Backend>,
    pub(crate) focus: watch::Receiver<Focus>,
    pub(crate) commands: mpsc::UnboundedReceiver<Cmd>,
    pub(crate) device_key: SecretKey,
    pub(crate) pair_phone: Option<String>,
    /// What the user typed to link the account, until a session takes it: it is handed
    /// to the backend once, which keeps it.
    pub(crate) credential: Option<Secret>,
    pub(crate) timing: Timing,
    pub(crate) backoff: Backoff,
    /// The files being downloaded right now, so that one is not asked for twice.
    pub(crate) fetching: Arc<Mutex<HashSet<PathBuf>>>,
    pub(crate) avatars: Arc<Mutex<Avatars>>,
    /// Whether this run already looked for who people are.
    pub(crate) met_people: bool,
    /// The groups this run already looked at the name of: one that has none is asked
    /// about once, not at every message.
    pub(crate) groups_looked_at: HashSet<Jid>,
    /// For every address that hides a phone number that is known, the address of the
    /// number: one person has one chat, kept under the number. Read from the archive
    /// when the first event arrives.
    pub(crate) homes: Option<HashMap<Jid, Jid>>,
    /// The calls heard of while they ring or go on, until they end and are kept in the
    /// history: what is known of each, and when its two sides got connected.
    pub(crate) calls: HashMap<String, (zapspace_model::CallRecord, Option<Instant>)>,
    /// The sticker library of the workspace, for the favourites of the phone.
    pub(crate) stickers: Arc<crate::shelf::Shelf>,
}

/// State of the session that is running right now.
struct Live {
    commands: mpsc::Sender<Command>,
    /// Texts handed to the backend and not yet confirmed.
    in_flight: HashSet<MessageId>,
    online: bool,
    online_since: Option<Instant>,
    presence_sent: Option<bool>,
    /// The backend reported a state that retrying cannot fix.
    terminal: bool,
}

enum Ending {
    Idle,
    Exit { unlink: bool, done: Option<oneshot::Sender<()>> },
}

enum End {
    /// Nothing is running; wait for the app to say what to do.
    Idle,
    /// The session died unexpectedly: retry after a back-off.
    Crashed,
    Exit,
}

enum Waited {
    Elapsed,
    Idle,
    Exit,
}

/// A chat's muting, as far as alerts are concerned.
struct Quiet {
    muted_until: Option<Timestamp>,
    archived: bool,
}

impl Quiet {
    fn is_quiet(&self, now: Timestamp) -> bool {
        self.archived || self.muted_until.is_some_and(|until| until > now)
    }
}

struct Ingested {
    outcome: IngestOutcome,
    messages: Vec<Message>,
    quiet: HashMap<Jid, Quiet>,
}

impl Actor {
    pub(crate) async fn run(mut self) {
        self.run_until_told_to_exit().await;
        // Nothing readable outlives the session.
        viewing::empty(&self.shared.dirs.viewing());
    }

    async fn run_until_told_to_exit(&mut self) {
        info!(account = ?self.shared.id, "account started");
        self.refresh_unread().await;
        self.sweep_outbox().await;
        viewing::empty(&self.shared.dirs.viewing());
        let mut running = true;
        loop {
            if !running {
                if self.idle().await {
                    return;
                }
                running = true;
                continue;
            }
            match self.run_session().await {
                End::Exit => return,
                End::Idle => running = false,
                End::Crashed => {
                    let delay = self.backoff.next_delay();
                    let attempt = self.backoff.attempt();
                    warn!(account = ?self.shared.id, attempt, ?delay, "connection lost, retrying");
                    self.shared.set_state(LinkState::Reconnecting { attempt });
                    match self.backoff_wait(delay).await {
                        Waited::Elapsed => {}
                        Waited::Idle => running = false,
                        Waited::Exit => return,
                    }
                }
            }
        }
    }

    // -- the waiting rooms ---------------------------------------------------

    /// Nothing is connected. Returns `true` when the actor should exit, `false`
    /// when it should start a session.
    async fn idle(&mut self) -> bool {
        loop {
            match self.commands.recv().await {
                None => return true,
                Some(Cmd::Start { pair_phone, credential }) => {
                    self.pair_phone = pair_phone;
                    self.credential = credential.or(self.credential.take());
                    self.backoff.reset();
                    return false;
                }
                Some(Cmd::Login(input)) => {
                    // Nothing is running to hear it: the account is started, and asks again.
                    if let LoginInput::Credentials(credential) = input {
                        self.credential = Some(credential);
                    }
                    self.pair_phone = None;
                    self.backoff.reset();
                    return false;
                }
                Some(Cmd::Ask(ask)) => self.ask(None, ask),
                Some(Cmd::Stop) => {}
                Some(Cmd::Shutdown { done } | Cmd::Remove { done, .. }) => {
                    let _ = done.send(());
                    return true;
                }
                Some(Cmd::SendText { chat, id, text, quote, card, link, bare_link }) => {
                    self.store_pending(chat, id, text, quote, card, link, bare_link).await;
                }
                Some(Cmd::SendMedia { chat, id, media }) => {
                    self.store_pending_media(chat, id, media).await;
                }
                Some(Cmd::MarkRead { chat }) => self.read_offline(&chat).await,
                Some(Cmd::OpenOnce { chat, id }) => self.open_once(None, chat, id).await,
                Some(Cmd::Fetch { chat, id, part, asked }) => self.fetch(None, chat, id, part, asked).await,
                Some(Cmd::Retry { chat, id }) => {
                    self.retry(&chat, id).await;
                }
                Some(Cmd::Discard { chat, id }) => self.discard(&chat, id).await,
                Some(Cmd::Cancel { chat, id }) => self.apply_status(&chat, vec![id], DeliveryStatus::Failed).await,
                Some(Cmd::Forward { .. }) => self.refuse_forward(),
                Some(Cmd::DeleteChat { chat }) => self.delete_chat(None, chat).await,
                Some(Cmd::EndGroup { chat }) => self.end_group(None, chat).await,
                Some(Cmd::Change { chat, id, .. }) => self.refuse_change(chat, id),
                Some(Cmd::Avatar { jid }) => self.want_avatar(None, jid),
                Some(Cmd::StatusReach) => self.status_reach(None),
                Some(Cmd::FindNumber { phone }) => self.number_found(phone, Err(())),
                Some(Cmd::GroupMembers { chat }) => self.group_members(None, chat),
                // Without the account online there is nobody to ask: the history kept here is what there is.
                Some(Cmd::CallLog) => {}
                Some(Cmd::ChangeGroup { chat, change }) => self.change_group(None, chat, change),
                Some(Cmd::Settings) => self.settings(None),
                Some(Cmd::Catalog) => self.catalog(None),
                Some(Cmd::ChangeSetting { change }) => self.change_setting(None, change),
                Some(Cmd::SetChat { meta }) => self.refuse_chat(meta.jid),
                Some(Cmd::Folder(_)) => self.refuse_folder(),
                Some(Cmd::Pin { chat, pinned }) => self.pin_here(None, chat, pinned).await,
                // Nothing rings while the account is away.
                Some(Cmd::RejectCall { .. }) => {}
                Some(Cmd::Call(command)) => self.refuse_call(*command),
            }
        }
    }

    async fn backoff_wait(&mut self, delay: Duration) -> Waited {
        let deadline = Instant::now() + delay;
        loop {
            tokio::select! {
                () = sleep_until(deadline) => return Waited::Elapsed,
                command = self.commands.recv() => match command {
                    None => return Waited::Exit,
                    Some(Cmd::Start { pair_phone, credential }) => {
                        self.pair_phone = pair_phone;
                        self.credential = credential.or(self.credential.take());
                        self.backoff.reset();
                        return Waited::Elapsed;
                    }
                    Some(Cmd::Login(input)) => {
                        if let LoginInput::Credentials(credential) = input {
                            self.credential = Some(credential);
                        }
                        self.backoff.reset();
                        return Waited::Elapsed;
                    }
                    Some(Cmd::Ask(ask)) => self.ask(None, ask),
                    Some(Cmd::Stop) => {
                        self.shared.set_state(LinkState::Stopped);
                        return Waited::Idle;
                    }
                    Some(Cmd::Shutdown { done } | Cmd::Remove { done, .. }) => {
                        let _ = done.send(());
                        return Waited::Exit;
                    }
                    Some(Cmd::SendText { chat, id, text, quote, card, link, bare_link }) => {
                        self.store_pending(chat, id, text, quote, card, link, bare_link).await;
                    }
                    Some(Cmd::SendMedia { chat, id, media }) => {
                        self.store_pending_media(chat, id, media).await;
                    }
                    Some(Cmd::MarkRead { chat }) => self.read_offline(&chat).await,
                    Some(Cmd::OpenOnce { chat, id }) => self.open_once(None, chat, id).await,
                    Some(Cmd::Fetch { chat, id, part, asked }) => self.fetch(None, chat, id, part, asked).await,
                    Some(Cmd::Retry { chat, id }) => {
                        self.retry(&chat, id).await;
                    }
                    Some(Cmd::Discard { chat, id }) => self.discard(&chat, id).await,
                    Some(Cmd::Cancel { chat, id }) => {
                        self.apply_status(&chat, vec![id], DeliveryStatus::Failed).await;
                    }
                    Some(Cmd::Change { chat, id, .. }) => self.refuse_change(chat, id),
                    Some(Cmd::Forward { .. }) => self.refuse_forward(),
                    Some(Cmd::DeleteChat { chat }) => self.delete_chat(None, chat).await,
                    Some(Cmd::EndGroup { chat }) => self.end_group(None, chat).await,
                    Some(Cmd::Avatar { jid }) => self.want_avatar(None, jid),
                    Some(Cmd::StatusReach) => self.status_reach(None), Some(Cmd::FindNumber { phone }) => self.number_found(phone, Err(())),
                Some(Cmd::GroupMembers { chat }) => self.group_members(None, chat),
                // Without the account online there is nobody to ask: the history kept here is what there is.
                Some(Cmd::CallLog) => {}
                Some(Cmd::ChangeGroup { chat, change }) => self.change_group(None, chat, change),
                Some(Cmd::Settings) => self.settings(None),
                Some(Cmd::Catalog) => self.catalog(None),
                Some(Cmd::ChangeSetting { change }) => self.change_setting(None, change),
                    Some(Cmd::SetChat { meta }) => self.refuse_chat(meta.jid),
                    Some(Cmd::Folder(_)) => self.refuse_folder(),
                    Some(Cmd::Pin { chat, pinned }) => self.pin_here(None, chat, pinned).await,
                    Some(Cmd::RejectCall { .. }) => {}
                    Some(Cmd::Call(command)) => self.refuse_call(*command),
                },
            }
        }
    }

    // -- one session -----------------------------------------------------------

    async fn run_session(&mut self) -> End {
        let context = AccountContext {
            id: self.shared.id,
            dirs: self.shared.dirs.clone(),
            device_key: self.device_key.clone(),
            pair_phone: self.pair_phone.clone(),
            credential: self.credential.take(),
        };
        let Session { commands, mut events, mut task } = self.backend.clone().start(context);
        let mut live = Live {
            commands,
            in_flight: HashSet::new(),
            online: false,
            online_since: None,
            presence_sent: None,
            terminal: false,
        };
        self.shared.set_state(LinkState::Connecting);

        let mut events_open = true;
        let mut focus_open = true;
        let mut task_result = None;
        let ending = loop {
            tokio::select! {
                event = events.recv(), if events_open => match event {
                    Some(event) => self.on_event(&mut live, event).await,
                    None => events_open = false,
                },
                command = self.commands.recv() => match command {
                    Some(command) => {
                        if let Some(ending) = self.on_command(&mut live, command).await {
                            break Some(ending);
                        }
                    }
                    None => break Some(Ending::Exit { unlink: false, done: None }),
                },
                changed = self.focus.changed(), if focus_open => match changed {
                    Ok(()) => self.apply_presence(&mut live).await,
                    Err(_) => focus_open = false,
                },
                result = &mut task => {
                    task_result = Some(result);
                    break None;
                }
            }
        };

        match ending {
            Some(ending) => {
                let unlink = matches!(ending, Ending::Exit { unlink: true, .. });
                self.stop_backend(&mut live, &mut events, &mut task, unlink).await;
                match ending {
                    Ending::Idle => {
                        if !live.terminal {
                            self.shared.set_state(LinkState::Stopped);
                        }
                        End::Idle
                    }
                    Ending::Exit { done, .. } => {
                        if let Some(done) = done {
                            let _ = done.send(());
                        }
                        End::Exit
                    }
                }
            }
            None => {
                // The task is gone; whatever it said last may still be queued.
                while let Ok(event) = events.try_recv() {
                    self.on_event(&mut live, event).await;
                }
                if let Some(Err(error)) = &task_result {
                    error!(account = ?self.shared.id, panicked = error.is_panic(), "backend task failed");
                }
                if live.online_since.is_some_and(|since| since.elapsed() >= self.timing.stable_after) {
                    self.backoff.reset();
                }
                if live.terminal { End::Idle } else { End::Crashed }
            }
        }
    }

    /// Asks the backend to stop and keeps handling its last events (they may
    /// carry messages) until it has, or until the grace period is over.
    async fn stop_backend(
        &mut self,
        live: &mut Live,
        events: &mut mpsc::Receiver<WaEvent>,
        task: &mut JoinHandle<()>,
        unlink: bool,
    ) {
        let command = if unlink { Command::Logout } else { Command::Shutdown };
        let deadline = Instant::now() + self.timing.stop_grace;
        let _ = timeout(self.timing.stop_grace, live.commands.send(command)).await;
        let mut events_open = true;
        loop {
            tokio::select! {
                _ = &mut *task => break,
                event = events.recv(), if events_open => match event {
                    Some(event) => self.on_event(live, event).await,
                    None => events_open = false,
                },
                () = sleep_until(deadline) => {
                    warn!(account = ?self.shared.id, "backend did not stop in time, aborting it");
                    task.abort();
                    break;
                }
            }
        }
        while let Ok(event) = events.try_recv() {
            self.on_event(live, event).await;
        }
    }

    // -- commands from the app ---------------------------------------------------

    async fn on_command(&mut self, live: &mut Live, command: Cmd) -> Option<Ending> {
        match command {
            Cmd::SendText { chat, id, text, quote, card, link, bare_link } => {
                let stored = self
                    .store_pending(chat.clone(), id.clone(), text.clone(), quote.clone(), card, link.clone(), bare_link)
                    .await;
                if stored {
                    self.dispatch(live, chat, id, text, quote, card, link, bare_link).await;
                }
                None
            }
            Cmd::Forward { from, id, to } => {
                self.forward(live, from, id, to).await;
                None
            }
            Cmd::DeleteChat { chat } => {
                self.delete_chat(Some(live), chat).await;
                None
            }
            Cmd::EndGroup { chat } => {
                self.end_group(Some(live), chat).await;
                None
            }
            Cmd::SendMedia { chat, id, media } => {
                if self.store_pending_media(chat.clone(), id.clone(), media.clone()).await {
                    self.dispatch_media(live, chat, id, media).await;
                }
                None
            }
            Cmd::MarkRead { chat } => {
                self.read_chat(live, &chat, None).await;
                None
            }
            Cmd::OpenOnce { chat, id } => {
                self.open_once(Some(live), chat, id).await;
                None
            }
            Cmd::Fetch { chat, id, part, asked } => {
                self.fetch(Some(live), chat, id, part, asked).await;
                None
            }
            Cmd::Avatar { jid } => {
                self.want_avatar(Some(live), jid);
                None
            }
            Cmd::FindNumber { phone } => {
                self.find_number(live, phone);
                None
            }
            Cmd::GroupMembers { chat } => {
                self.group_members(Some(live), chat);
                None
            }
            Cmd::ChangeGroup { chat, change } => {
                self.change_group(Some(live), chat, change);
                None
            }
            Cmd::CallLog => {
                if live.online {
                    let _ = live.commands.try_send(Command::CallLog);
                }
                None
            }
            Cmd::Settings => {
                self.settings(Some(live));
                None
            }
            Cmd::Catalog => {
                self.catalog(Some(live));
                None
            }
            Cmd::ChangeSetting { change } => {
                self.change_setting(Some(live), change);
                None
            }
            Cmd::StatusReach => {
                self.status_reach(Some(live));
                None
            }
            Cmd::SetChat { meta } => {
                self.set_chat(live, meta);
                None
            }
            Cmd::Folder(change) => {
                self.change_folder(live, change);
                None
            }
            Cmd::Pin { chat, pinned } => {
                self.pin_here(Some(live), chat, pinned).await;
                None
            }
            Cmd::RejectCall { id } => {
                let _ = live.commands.try_send(Command::RejectCall { id });
                None
            }
            Cmd::Call(command) => {
                if let Err(refused) = live.commands.try_send(*command) {
                    self.refuse_call(refused.into_inner());
                }
                None
            }
            Cmd::Retry { chat, id } => {
                if self.retry(&chat, id).await {
                    self.flush_outbox(live).await;
                }
                None
            }
            Cmd::Discard { chat, id } => {
                self.discard(&chat, id).await;
                None
            }
            Cmd::Cancel { chat, id } => {
                // The backend stops what it can; whatever it answers, the message is no longer waiting.
                if live.in_flight.contains(&id) {
                    let _ = live.commands.try_send(Command::CancelSend { id: id.clone() });
                }
                self.apply_status(&chat, vec![id], DeliveryStatus::Failed).await;
                None
            }
            Cmd::Change { chat, id, change } => {
                // Not kept for later: a correction that goes out an hour afterwards helps nobody.
                let command = match change {
                    Change::Edited(text) => Some(Command::Edit { chat: chat.clone(), id: id.clone(), text }),
                    Change::Revoked => Some(Command::Revoke { chat: chat.clone(), id: id.clone() }),
                    // What a service says of a message: nothing the user can ask for.
                    Change::Rewritten { .. } | Change::ReactionsSet(_) | Change::Seen(_) => None,
                    Change::Removed => {
                        // The other devices find it by who wrote it and when.
                        let (of, which) = (chat.clone(), id.clone());
                        let found = self.blocking(move |archive| archive.message(&of, &which)).await;
                        self.checked(found).flatten().map(|stored| {
                            let sent = stored.message.timestamp;
                            let author = (!stored.message.from_me).then_some(stored.message.sender);
                            Command::Remove { chat: chat.clone(), id: id.clone(), author, sent }
                        })
                    }
                    Change::Reacted(emoji) => {
                        // The server wants to know whose message it is.
                        let (of, which) = (chat.clone(), id.clone());
                        let found = self.blocking(move |archive| archive.message(&of, &which)).await;
                        self.checked(found).flatten().map(|stored| {
                            let author = (!stored.message.from_me).then_some(stored.message.sender);
                            Command::React { chat: chat.clone(), id: id.clone(), author, emoji }
                        })
                    }
                };
                // A status is taken back for the people it reaches, who are worked out on the side.
                if let Some(Command::Revoke { chat, id }) = command.as_ref().filter(|_| live.online)
                    && chat.is_status()
                {
                    let (commands, shared, chat, id) =
                        (live.commands.clone(), self.shared.clone(), chat.clone(), id.clone());
                    tokio::spawn(async move {
                        let to = status_people(&commands, shared.archive.clone()).await.map(|(_, people)| people);
                        let asked = match to {
                            Some(to) if !to.is_empty() => {
                                commands.send(Command::RevokeStatus { id: id.clone(), to }).await.is_ok()
                            }
                            _ => false,
                        };
                        if !asked {
                            shared.emit(Event::ChangeRefused { account: shared.id, chat, message: id });
                        }
                    });
                    return None;
                }
                let sent = live.online && command.is_some_and(|command| live.commands.try_send(command).is_ok());
                if !sent {
                    self.refuse_change(chat, id);
                }
                None
            }
            Cmd::Login(input) => {
                let _ = live.commands.try_send(Command::Login(input));
                None
            }
            Cmd::Ask(ask) => {
                self.ask(Some(live), ask);
                None
            }
            // Already running.
            Cmd::Start { .. } => None,
            Cmd::Stop => Some(Ending::Idle),
            Cmd::Shutdown { done } => Some(Ending::Exit { unlink: false, done: Some(done) }),
            Cmd::Remove { unlink, done } => Some(Ending::Exit { unlink, done: Some(done) }),
        }
    }

    /// Deletes a chat on every device of the account and, once the server took that,
    /// here too. With the account away nothing is deleted anywhere.
    async fn delete_chat(&mut self, live: Option<&mut Live>, chat: Jid) {
        let shared = self.shared.clone();
        let refuse = |shared: &Shared, chat: Jid| shared.emit(Event::ChatNotDeleted { account: shared.id, chat });
        let Some(commands) = live.filter(|live| live.online).map(|live| live.commands.clone()) else {
            refuse(&shared, chat);
            return;
        };
        let target = chat.clone();
        let result = self.blocking(move |archive| archive.page(&target, None, 1)).await;
        let Some(page) = self.checked(result) else {
            return;
        };
        let last = page.messages.first().map(|stored| zapspace_wa::LastMessage {
            id: stored.message.id.clone(),
            author: (!stored.message.from_me).then(|| stored.message.sender.clone()),
            timestamp: stored.message.timestamp,
        });
        let (reply, answer) = oneshot::channel();
        if commands.try_send(Command::DeleteChat { chat: chat.clone(), last, reply }).is_err() {
            refuse(&shared, chat);
            return;
        }
        tokio::spawn(async move {
            if answer.await.unwrap_or(false) {
                delete_here(&shared, chat).await;
            } else {
                refuse(&shared, chat);
            }
        });
    }

    /// Closes a group on WhatsApp and, once the account is out of it, deletes it here.
    async fn end_group(&mut self, live: Option<&mut Live>, chat: Jid) {
        let shared = self.shared.clone();
        let refuse = |shared: &Shared, chat: Jid| shared.emit(Event::GroupNotEnded { account: shared.id, chat });
        let Some(commands) = live.filter(|live| live.online && chat.is_group()).map(|live| live.commands.clone())
        else {
            refuse(&shared, chat);
            return;
        };
        let target = chat.clone();
        let result = self.blocking(move |archive| archive.page(&target, None, 1)).await;
        let Some(page) = self.checked(result) else {
            return;
        };
        let last = page.messages.first().map(|stored| zapspace_wa::LastMessage {
            id: stored.message.id.clone(),
            author: (!stored.message.from_me).then(|| stored.message.sender.clone()),
            timestamp: stored.message.timestamp,
        });
        let (reply, answer) = oneshot::channel();
        if commands.try_send(Command::EndGroup { chat: chat.clone(), last, reply }).is_err() {
            refuse(&shared, chat);
            return;
        }
        tokio::spawn(async move {
            let end = answer.await.unwrap_or_default();
            if !end.left {
                refuse(&shared, chat);
                return;
            }
            // Out of the group, nothing more arrives from it: it goes from here even when the
            // other devices kept the chat.
            delete_here(&shared, chat.clone()).await;
            shared.emit(Event::GroupEnded {
                account: shared.id,
                chat,
                closed: end.closed,
                everywhere: end.deleted_everywhere,
            });
        });
    }

    fn refuse_forward(&self) {
        self.shared.emit(Event::ForwardRefused { account: self.shared.id });
    }

    /// Sends a kept message on to other chats: a copy is stored in each, on its way
    /// out, and the backend is handed what the message was made of.
    async fn forward(&mut self, live: &mut Live, from: Jid, id: MessageId, to: Vec<Jid>) {
        let found = self
            .blocking(move |archive| {
                let Some(stored) = archive.message(&from, &id)? else {
                    return Ok(None);
                };
                let thumb = archive.thumbnail(stored.seq)?;
                Ok(Some((stored.message, thumb)))
            })
            .await;
        let Some(Some((original, thumb))) = self.checked(found) else {
            return self.refuse_forward();
        };
        let words = original.text.as_deref().is_some_and(|text| !text.is_empty());
        let can_go = match original.kind {
            MessageKind::Revoked | MessageKind::System | MessageKind::Unsupported => false,
            // What is to be seen a single time is never sent on.
            _ if original.once().is_some() => false,
            MessageKind::Text => words,
            // An attachment goes by its keys, which are in what was kept of it.
            _ => original.raw.is_some(),
        };
        if !live.online || !can_go {
            return self.refuse_forward();
        }
        let own = self.shared.profile().own_address();
        for chat in to {
            let id = MessageId::generate();
            let media = original.media.clone().map(|mut info| {
                info.thumbnail = thumb.clone();
                info
            });
            let copy = Message {
                id: id.clone(),
                chat: chat.clone(),
                sender: own.clone().unwrap_or_else(|| chat.clone()),
                sender_name: None,
                from_me: true,
                timestamp: Timestamp::now(),
                kind: original.kind,
                text: original.text.clone(),
                status: DeliveryStatus::Pending,
                edited: false,
                forwarded: true,
                media,
                raw: original.raw.clone(),
                quote: None,
                // The page of its address goes on with it.
                extra: original
                    .extra
                    .as_ref()
                    .and_then(|extra| extra.link.clone())
                    .and_then(|link| zapspace_model::Extra { link: Some(link), ..Default::default() }.or_none()),
            };
            let result = self.blocking(move |archive| archive.ingest(Origin::Live, &[copy])).await;
            let Some(outcome) = self.checked(result) else {
                continue;
            };
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: outcome.chats });
            self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat: chat.clone() });
            live.in_flight.insert(id.clone());
            let command = Command::Forward {
                chat: chat.clone(),
                id: id.clone(),
                text: original.text.clone(),
                raw: original.raw.clone(),
            };
            let sent =
                timeout(self.timing.stop_grace, live.commands.send(command)).await.is_ok_and(|sent| sent.is_ok());
            if !sent {
                live.in_flight.remove(&id);
                self.apply_status(&chat, vec![id], DeliveryStatus::Failed).await;
            }
        }
    }

    /// Stores a text as pending. It is the outbox: if it cannot be sent now it
    /// is sent when the account is next online.
    #[allow(clippy::too_many_arguments)]
    async fn store_pending(
        &mut self,
        chat: Jid,
        id: MessageId,
        text: String,
        quote: Option<Quote>,
        card: bool,
        link: Option<zapspace_model::LinkPreview>,
        bare_link: bool,
    ) -> bool {
        let sender = self.shared.profile().own_address().unwrap_or_else(|| chat.clone());
        let message = Message {
            id,
            chat: chat.clone(),
            sender,
            sender_name: None,
            from_me: true,
            timestamp: Timestamp::now(),
            kind: if card { MessageKind::Contact } else { MessageKind::Text },
            text: Some(text),
            status: DeliveryStatus::Pending,
            edited: false,
            forwarded: false,
            media: None,
            raw: None,
            quote,
            // What goes with the address in the words waits with them, and is what is shown.
            extra: zapspace_model::Extra { link: link.map(Box::new), bare_link, ..Default::default() }.or_none(),
        };
        let result = self.blocking(move |archive| archive.ingest(Origin::Live, &[message])).await;
        let Some(outcome) = self.checked(result) else {
            return false;
        };
        self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: outcome.chats });
        self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat });
        true
    }

    /// Hands a stored text to the backend if the account is online.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        &mut self,
        live: &mut Live,
        chat: Jid,
        id: MessageId,
        text: String,
        quote: Option<Quote>,
        card: bool,
        link: Option<zapspace_model::LinkPreview>,
        bare_link: bool,
    ) {
        if !live.online || live.in_flight.contains(&id) {
            return;
        }
        live.in_flight.insert(id.clone());
        if card {
            let (name, phone) = zapspace_model::card_parts(&text);
            let command = Command::SendContact {
                chat,
                id: id.clone(),
                name: name.to_owned(),
                phone: phone.unwrap_or_default().to_owned(),
            };
            let sent =
                timeout(self.timing.stop_grace, live.commands.send(command)).await.is_ok_and(|result| result.is_ok());
            if !sent {
                live.in_flight.remove(&id);
            }
            return;
        }
        if chat.is_status() {
            // As with a photo: who it is for is worked out on the side.
            let card = self.shared.status_cards.lock().unwrap_or_else(PoisonError::into_inner).get(&id).cloned();
            let StatusCard { background, link } = card.unwrap_or(StatusCard { background: PLAIN_CARD, link: None });
            let (commands, archive) = (live.commands.clone(), self.shared.archive.clone());
            tokio::spawn(async move {
                let to = status_people(&commands, archive).await.map(|(_, people)| people).unwrap_or_default();
                let _ = commands.send(Command::PostStatusText { id, text, background, link, to }).await;
            });
            return;
        }
        // What was kept of the answered message goes along, so the other side sees its
        // picture too. Not finding it is no reason not to answer.
        let reply = match quote {
            Some(quote) => {
                // A message of a group answered in private is kept with the group.
                let (of, answered) = (quote.origin.clone().unwrap_or_else(|| chat.clone()), quote.id.clone());
                // An answer to a status goes to its author's chat, but the status is kept
                // with the statuses.
                let found = self
                    .blocking(move |archive| {
                        if let Some(stored) = archive.message(&of, &answered)? {
                            return Ok(Some((stored, false)));
                        }
                        Ok(archive.message(&Jid::new(Jid::STATUS), &answered)?.map(|stored| (stored, true)))
                    })
                    .await;
                let found = found.ok().flatten();
                let from_status = found.as_ref().is_some_and(|(_, status)| *status);
                let raw = found.and_then(|(stored, _)| stored.message.raw);
                Some(Reply { quote, raw, from_status })
            }
            None => None,
        };
        let command = Command::SendText { chat, id: id.clone(), text, reply, link, bare_link };
        let sent =
            timeout(self.timing.stop_grace, live.commands.send(command)).await.is_ok_and(|result| result.is_ok());
        if !sent {
            // It stays pending in the archive and goes out on the next flush.
            live.in_flight.remove(&id);
        }
    }

    /// Puts a message that failed back in the outbox. Returns whether it is waiting again.
    async fn retry(&mut self, chat: &Jid, id: MessageId) -> bool {
        let target = chat.clone();
        let result = self.blocking(move |archive| archive.retry_failed(&target, &id, Timestamp::now())).await;
        let waiting = self.checked(result).unwrap_or(false);
        if waiting {
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: vec![chat.clone()] });
            self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat: chat.clone() });
        }
        waiting
    }

    /// Throws away a message that failed, and the file that was prepared for it.
    async fn discard(&mut self, chat: &Jid, id: MessageId) {
        let target = chat.clone();
        let outbox = self.shared.dirs.outbox();
        let result = self
            .blocking(move |archive| {
                let discarded = archive.discard_failed(&target, &id)?;
                if let Some(Some(file)) = &discarded {
                    delete_prepared(&outbox, file);
                }
                Ok(discarded.is_some())
            })
            .await;
        if self.checked(result).unwrap_or(false) {
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: vec![chat.clone()] });
            self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat: chat.clone() });
        }
    }

    /// Stores an attachment as pending, together with the path of its prepared
    /// file: the media half of the outbox. Same promise as for a text.
    async fn store_pending_media(&mut self, chat: Jid, id: MessageId, media: OutgoingMedia) -> bool {
        let sender = self.shared.profile().own_address().unwrap_or_else(|| chat.clone());
        let mut message = Message {
            id,
            chat: chat.clone(),
            sender,
            sender_name: None,
            from_me: true,
            timestamp: Timestamp::now(),
            kind: media.kind,
            text: media.caption.clone(),
            status: DeliveryStatus::Pending,
            edited: false,
            forwarded: false,
            media: Some(media.info.clone()),
            raw: None,
            quote: None,
            extra: media.once.then(|| Extra { once: Some(Once::Sealed), ..Extra::default() }),
        };
        if media.once
            && let Some(info) = message.media.as_mut()
        {
            // Nothing of it is kept to be shown: not here either.
            info.thumbnail = None;
        }
        let file = media.path;
        let result = self.blocking(move |archive| archive.queue_media(&message, &file)).await;
        let Some(outcome) = self.checked(result) else {
            return false;
        };
        self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: outcome.chats });
        self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat });
        true
    }

    /// Hands a stored attachment to the backend if the account is online.
    async fn dispatch_media(&mut self, live: &mut Live, chat: Jid, id: MessageId, media: OutgoingMedia) {
        if !live.online || live.in_flight.contains(&id) {
            return;
        }
        if !media.path.is_file() {
            // Nothing to upload (the file was removed behind our back): say so
            // now, instead of making the backend find out.
            warn!(account = ?self.shared.id, "the file of an attachment is gone");
            self.apply_status(&chat, vec![id], DeliveryStatus::Failed).await;
            return;
        }
        live.in_flight.insert(id.clone());
        if chat.is_status() {
            // Who it is for is worked out on the side, then it goes to the backend like
            // any attachment. With nobody to name, the backend refuses it, and it fails
            // as an attachment that could not be sent does.
            let (commands, archive) = (live.commands.clone(), self.shared.archive.clone());
            tokio::spawn(async move {
                let to = match status_people(&commands, archive).await {
                    Some((_, people)) => people,
                    None => Vec::new(),
                };
                let _ = commands.send(Command::PostStatus { id, media, to }).await;
            });
            return;
        }
        let command = Command::SendMedia { chat, id: id.clone(), media };
        let sent =
            timeout(self.timing.stop_grace, live.commands.send(command)).await.is_ok_and(|result| result.is_ok());
        if !sent {
            // It stays pending in the archive and goes out on the next flush.
            live.in_flight.remove(&id);
        }
    }

    /// Sends every text and attachment that is still pending, oldest first so a
    /// chat keeps its order. Runs whenever the account comes online, so it
    /// covers what was written offline and what a crash interrupted.
    async fn flush_outbox(&mut self, live: &mut Live) {
        let result = self.blocking(|archive| Ok((archive.pending_outgoing(100)?, archive.pending_media(100)?))).await;
        let Some((texts, media)) = self.checked(result) else {
            return;
        };
        let mut queue: Vec<((Timestamp, i64), Pending)> = texts
            .into_iter()
            .map(|text| ((text.timestamp, text.seq), Pending::Text(text)))
            .chain(media.into_iter().map(|media| ((media.timestamp, media.seq), Pending::Media(media))))
            .collect();
        queue.sort_by_key(|(order, _)| *order);

        let now = Timestamp::now();
        let max_age = self.timing.outbox_max_age.as_millis() as i64;
        for ((timestamp, _), job) in queue {
            let (chat, id) = match &job {
                Pending::Text(text) => (&text.chat, &text.id),
                Pending::Media(media) => (&media.chat, &media.id),
            };
            if live.in_flight.contains(id) {
                continue;
            }
            if now.as_millis() - timestamp.as_millis() > max_age {
                let (chat, id) = (chat.clone(), id.clone());
                self.apply_status(&chat, vec![id], DeliveryStatus::Failed).await;
                continue;
            }
            match job {
                Pending::Text(text) => {
                    let (link, bare) = (text.link, text.bare_link);
                    self.dispatch(live, text.chat, text.id, text.text, text.quote, text.card, link, bare).await;
                }
                Pending::Media(media) => self.dispatch_media(live, media.chat, media.id, media.media).await,
            }
        }
    }

    // -- events from the backend ---------------------------------------------------

    /// Where the chat with `jid` is kept: under the phone number, when `jid` is an
    /// address that hides one that is known.
    fn at_home(&self, jid: &mut Jid) {
        if let Some(home) = self.homes.as_ref().and_then(|homes| homes.get(jid)) {
            *jid = home.clone();
        }
    }

    /// What the backend says about a chat is said about the chat it is kept in.
    async fn bring_home(&mut self, event: &mut WaEvent) {
        if self.homes.is_none() {
            let read = self.blocking(|archive| archive.homes()).await;
            self.homes = Some(self.checked(read).unwrap_or_default().into_iter().collect());
        }
        match event {
            WaEvent::Messages { messages, .. } => {
                messages.iter_mut().for_each(|message| self.at_home(&mut message.chat))
            }
            WaEvent::Chats(metas) => metas.iter_mut().for_each(|meta| self.at_home(&mut meta.jid)),
            WaEvent::Folders(folders) => {
                for folder in folders {
                    folder.chats.iter_mut().chain(folder.left_out.iter_mut()).for_each(|chat| self.at_home(chat));
                }
            }
            WaEvent::Call(call) => self.at_home(&mut call.from),
            WaEvent::CallLog(calls) => calls.iter_mut().for_each(|call| self.at_home(&mut call.chat)),
            WaEvent::CallPeople { people, .. } => people.iter_mut().for_each(|person| self.at_home(&mut person.who)),
            WaEvent::Changes { changes, .. } => changes.iter_mut().for_each(|change| self.at_home(&mut change.chat)),
            WaEvent::Receipt { chat, .. } => self.at_home(chat),
            WaEvent::Contacts(contacts) => {
                // Learnt before it is stored, so that what arrives next already goes to the right chat.
                let homes = self.homes.get_or_insert_default();
                for contact in contacts.iter().filter(|contact| contact.jid.server() == "lid") {
                    if let Some(phone) = contact.phone.as_deref().filter(|phone| !phone.is_empty()) {
                        homes.insert(contact.jid.clone(), zapspace_store::home_of(phone));
                    }
                }
            }
            _ => {}
        }
    }

    async fn on_event(&mut self, live: &mut Live, mut event: WaEvent) {
        self.bring_home(&mut event).await;
        match event {
            WaEvent::State(state) => self.on_state(live, state).await,
            WaEvent::Profile(profile) => self.on_profile(profile).await,
            WaEvent::Messages { origin, messages, committed } => {
                self.on_messages(live, origin, messages, committed).await;
            }
            WaEvent::Chats(metas) => self.on_chats(metas).await,
            WaEvent::Folders(folders) => self.on_folders(folders).await,
            WaEvent::Call(call) => {
                self.hear_call(&call).await;
                self.shared.emit(Event::Call { account: self.shared.id, call });
            }
            WaEvent::CallLog(calls) => self.keep_calls(calls).await,
            WaEvent::CallPeople { id, people } => {
                self.shared.emit(Event::CallPeople { account: self.shared.id, id, people });
            }
            WaEvent::Contacts(contacts) => self.on_contacts(contacts).await,
            WaEvent::GroupNames(names) => self.on_group_names(names).await,
            WaEvent::Communities(communities) => self.on_communities(communities).await,
            WaEvent::AvatarChanged(jid) => self.on_avatar_changed(jid).await,
            WaEvent::Receipt { chat, ids, status, by, at } => {
                if let Some(by) = by {
                    let (target, noted) = (chat.clone(), ids.clone());
                    let result =
                        self.blocking(move |archive| archive.note_receipts(&target, &noted, &by, status, at)).await;
                    self.checked(result);
                }
                self.apply_status(&chat, ids, status).await
            }
            WaEvent::Changes { changes, committed } => self.on_changes(changes, committed).await,
            WaEvent::ChangeRefused { chat, id } => self.refuse_change(chat, id),
            WaEvent::Accepted { chat, id, raw, server_id, .. } => {
                live.in_flight.remove(&id);
                let id = match server_id {
                    Some(server_id) => self.rename_sent(&chat, id, server_id).await,
                    None => id,
                };
                self.apply_status(&chat, vec![id.clone()], DeliveryStatus::Sent).await;
                self.finish_sent(&chat, &id, raw).await;
            }
            WaEvent::ReadThrough { chat, through } => {
                let target = chat.clone();
                let result = self.blocking(move |archive| archive.read_through(&target, &through)).await;
                if self.checked(result).is_some_and(|changed| changed > 0) {
                    self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat });
                }
            }
            WaEvent::Gone { chat, ids, committed } => {
                let result = self.blocking(move |archive| archive.gone(chat.as_ref(), &ids)).await;
                // Not stored: the backend is not told it was, and says it again.
                if let Some(chats) = self.checked(result) {
                    if let Some(committed) = committed {
                        committed.confirm();
                    }
                    for chat in &chats {
                        self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat: chat.clone() });
                    }
                    if !chats.is_empty() {
                        self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats });
                    }
                }
            }
            WaEvent::Typing { chat, who, name } => {
                self.shared.emit(Event::Typing { account: self.shared.id, chat, who, name });
            }
            WaEvent::Progress { chat, id, percent } => {
                self.shared.emit(Event::SendProgress { account: self.shared.id, chat, message: id, percent });
            }
            WaEvent::Rejected { chat, id } => {
                live.in_flight.remove(&id);
                self.apply_status(&chat, vec![id], DeliveryStatus::Failed).await;
            }
            WaEvent::Refused { chat, id, reason } => {
                live.in_flight.remove(&id);
                self.apply_status(&chat, vec![id.clone()], DeliveryStatus::Failed).await;
                self.shared.emit(Event::SendRefused { account: self.shared.id, chat, message: id, reason });
            }
            WaEvent::HistoryProgress(percent) => {
                self.shared.emit(Event::HistoryProgress { account: self.shared.id, percent });
            }
            WaEvent::Unwanted(chats) => {
                for chat in chats {
                    delete_here(&self.shared, chat).await;
                }
            }
            // One at a time, in the order they were told: the same sticker may come and go.
            WaEvent::FavoriteSticker(told) => {
                let (shelf, account) = (self.stickers.clone(), self.shared.id.to_string());
                let changed = tokio::task::spawn_blocking(move || shelf.told(&account, told)).await;
                if changed.unwrap_or(false) {
                    self.shared.emit(Event::StickersChanged);
                }
            }
        }
    }

    async fn on_state(&mut self, live: &mut Live, state: LinkState) {
        debug!(account = ?self.shared.id, ?state, "link state");
        match state {
            LinkState::Online => {
                live.online = true;
                live.terminal = false;
                live.online_since = Some(Instant::now());
                live.presence_sent = None;
                self.shared.set_state(state);
                self.apply_presence(live).await;
                self.flush_outbox(live).await;
                self.expire_stories().await;
                self.meet_people(live).await;
                self.ask_group_names(live);
                self.work_on_avatars(live);
                return;
            }
            LinkState::LoggedOut | LinkState::NotLinked | LinkState::Blocked(_) => {
                live.online = false;
                live.terminal = true;
            }
            // Still alive, whatever it said before: if the backend ends now it
            // is a crash to retry, not the end it had announced.
            _ => {
                live.online = false;
                live.terminal = false;
            }
        }
        self.shared.set_state(state);
    }

    /// Forgets what people posted more than a day ago: that is how long a status lasts.
    async fn expire_stories(&mut self) {
        let before = Timestamp::from_millis(Timestamp::now().as_millis() - STORY_LIFE.as_millis() as i64);
        let result = self.blocking(move |archive| archive.expire_stories(before)).await;
        if self.checked(result).is_some_and(|gone| gone > 0) {
            let chats = vec![Jid::new(Jid::STATUS)];
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats });
        }
    }

    async fn on_profile(&mut self, profile: Profile) {
        let updated = self.shared.change_profile(|current| {
            if let Some(phone) = &profile.phone {
                current.phone = Some(phone.clone());
            }
            if let Some(name) = &profile.push_name {
                current.push_name = Some(name.clone());
            }
            if let Some(business) = profile.business {
                current.business = business;
            }
            if let Some(address) = &profile.address {
                current.address = Some(address.clone());
            }
        });
        let saved = updated.clone();
        let result = self
            .blocking(move |archive| {
                if let Some(phone) = &saved.phone {
                    archive.set_meta("profile.phone", phone)?;
                }
                if let Some(name) = &saved.push_name {
                    archive.set_meta("profile.push_name", name)?;
                }
                if let Some(address) = &saved.address {
                    archive.set_meta("profile.address", address.as_str())?;
                }
                archive.set_meta("profile.business", if saved.business { "1" } else { "0" })
            })
            .await;
        self.checked(result);
        self.shared.emit(Event::ProfileChanged(updated));
    }

    async fn on_chats(&mut self, metas: Vec<ChatMeta>) {
        let jids: Vec<Jid> = metas.iter().map(|meta| meta.jid.clone()).collect();
        let result = self.blocking(move |archive| archive.upsert_chats(&metas)).await;
        if self.checked(result).is_some() {
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: jids });
            self.refresh_unread().await;
        }
    }

    /// Stores who people are and tells the UI when it was news.
    async fn on_contacts(&mut self, contacts: Vec<ContactInfo>) {
        let result = self.blocking(move |archive| archive.learn_contacts(&contacts)).await;
        if self.checked(result).is_some_and(|news| news > 0) {
            self.shared.emit(Event::ContactsChanged { account: self.shared.id });
            // Two chats of one person may have become one.
            self.refresh_unread().await;
        }
    }

    /// When the account connects: asks what the groups it is in are called. A group's
    /// name comes with the history a phone hands over when the device is linked, and
    /// with nothing else: not with the messages of a group the account joined later,
    /// nor when somebody renamed one while this was closed.
    ///
    /// Only of WhatsApp: elsewhere the name of a group comes with the list of chats.
    fn ask_group_names(&mut self, live: &Live) {
        if live.online && self.shared.channel.is_whatsapp() {
            let _ = live.commands.try_send(Command::GroupNames);
        }
    }

    /// Messages arrived in these chats: a group among them that is called nothing, and
    /// that this run had not looked at, has the names asked for again. That is how a
    /// group the account was just put in gets its name.
    async fn name_new_groups(&mut self, live: &Live, touched: &[Jid]) {
        let new: Vec<Jid> =
            touched.iter().filter(|jid| jid.is_group() && !self.groups_looked_at.contains(*jid)).cloned().collect();
        if new.is_empty() || !live.online || !self.shared.channel.is_whatsapp() {
            return;
        }
        let among = new.clone();
        let result = self.blocking(move |archive| archive.unnamed_groups(&among)).await;
        let Some(unnamed) = self.checked(result) else {
            return;
        };
        if !unnamed.is_empty() && live.commands.try_send(Command::GroupNames).is_err() {
            // Not asked: they are looked at again at the next message.
            return;
        }
        self.groups_looked_at.extend(new);
    }

    /// Stores what groups are called and tells the UI about the ones it was news for.
    /// Keeps which communities the account has groups in, and tells the UI when it was news.
    async fn on_communities(&mut self, communities: Vec<zapspace_model::Community>) {
        let told = zapspace_model::Community::encode(&communities);
        let result = self
            .blocking(move |archive| {
                let news = archive.meta(COMMUNITIES)?.unwrap_or_default() != told;
                if news {
                    archive.set_meta(COMMUNITIES, &told)?;
                }
                Ok(news)
            })
            .await;
        if self.checked(result) == Some(true) {
            self.shared.emit(Event::CommunitiesChanged { account: self.shared.id });
        }
    }

    async fn on_group_names(&mut self, names: Vec<(Jid, String)>) {
        let result = self.blocking(move |archive| archive.name_groups(&names)).await;
        if let Some(chats) = self.checked(result).filter(|chats| !chats.is_empty()) {
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats });
        }
    }

    /// Once per run, when the account connects: finds the phone numbers behind the
    /// addresses that hide them, the names of the companies among the chats that show
    /// only a number, and, for an account that knows nobody's saved name,
    /// asks for the address book. That one is asked once in the life of the archive:
    /// an account whose phone has no contacts saved is not asked at every start.
    async fn meet_people(&mut self, live: &mut Live) {
        // Hidden numbers and the phone's address book are WhatsApp's: another channel
        // has neither.
        if self.met_people || !self.shared.channel.is_whatsapp() {
            return;
        }
        self.met_people = true;
        let found = self
            .blocking(|archive| {
                let hidden = archive.hidden_numbers(HIDDEN_NUMBERS_AT_ONCE)?;
                let nameless = archive.nameless_people(NAMELESS_AT_ONCE)?;
                let ask = !archive.knows_the_address_book()? && archive.meta(ADDRESS_BOOK_ASKED)?.is_none();
                Ok((hidden, nameless, ask))
            })
            .await;
        let Some((hidden, nameless, ask)) = self.checked(found) else {
            return;
        };
        if !hidden.is_empty() {
            let _ = live.commands.try_send(Command::ResolveNumbers { jids: hidden });
        }
        // A company that wrote before its name was looked for (an order update, say)
        // is named by the server, not left as a number until it writes again.
        if !nameless.is_empty() {
            let _ = live.commands.try_send(Command::NameBusinesses { jids: nameless });
        }
        if ask {
            let commands = live.commands.clone();
            let archive = self.shared.archive.clone();
            let wait = self.timing.address_book_after;
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                // A device that was just linked has received it by now.
                let still = tokio::task::spawn_blocking(move || {
                    let still = !archive.knows_the_address_book()?;
                    if still {
                        archive.set_meta(ADDRESS_BOOK_ASKED, "1")?;
                    }
                    Ok::<_, StoreError>(still)
                })
                .await;
                if matches!(still, Ok(Ok(true))) {
                    let _ = commands.send(Command::SyncAddressBook).await;
                }
            });
        }
    }

    /// Queues a profile picture, unless it was asked for in this run already.
    fn want_avatar(&mut self, live: Option<&mut Live>, jid: Jid) {
        {
            let mut avatars = lock(&self.avatars);
            if avatars.asked.len() >= AVATARS_PER_RUN || !avatars.asked.insert(jid.clone()) {
                return;
            }
            avatars.waiting.push_back(jid);
        }
        if let Some(live) = live {
            self.work_on_avatars(live);
        }
    }

    /// Starts going through the pictures that wait, when nothing is and the account
    /// is connected. One at a time, with a pause between two, and only those the
    /// archive does not have or has not looked up for a while.
    fn work_on_avatars(&mut self, live: &mut Live) {
        if !live.online {
            return;
        }
        {
            let mut avatars = lock(&self.avatars);
            if avatars.running || avatars.waiting.is_empty() {
                return;
            }
            avatars.running = true;
        }
        let queue = self.avatars.clone();
        let shared = self.shared.clone();
        let commands = live.commands.clone();
        let spacing = self.timing.avatar_spacing;
        tokio::spawn(async move {
            loop {
                let next = {
                    let mut avatars = lock(&queue);
                    let next = avatars.waiting.pop_front();
                    if next.is_none() {
                        avatars.running = false;
                    }
                    next
                };
                let Some(jid) = next else {
                    return;
                };
                let archive = shared.archive.clone();
                let subject = jid.clone();
                let kept = tokio::task::spawn_blocking(move || archive.avatar(&subject)).await;
                let Ok(Ok(kept)) = kept else {
                    continue;
                };
                let now = Timestamp::now();
                let fresh_since = now.as_millis() - AVATAR_FRESH.as_millis() as i64;
                if kept.is_some_and(|(_, checked)| checked.as_millis() >= fresh_since) {
                    continue;
                }
                let (reply, answer) = oneshot::channel();
                let asked = commands.send(Command::FetchAvatar { jid: jid.clone(), reply }).await.is_ok();
                let answer = if asked { answer.await.ok() } else { None };
                let Some(answer) = answer else {
                    // The session ended. This one and the rest wait for the next.
                    let mut avatars = lock(&queue);
                    avatars.waiting.push_front(jid);
                    avatars.running = false;
                    return;
                };
                // A lookup that could not be made is not tried again in this run.
                if let Ok(picture) = answer {
                    let archive = shared.archive.clone();
                    let subject = jid.clone();
                    let stored =
                        tokio::task::spawn_blocking(move || archive.set_avatar(&subject, picture.as_deref(), now))
                            .await;
                    if matches!(stored, Ok(Ok(()))) {
                        shared.emit(Event::AvatarChanged { account: shared.id, jid });
                    }
                }
                tokio::time::sleep(spacing).await;
            }
        });
    }

    /// The picture of a person or a group changed: the one kept is due for another
    /// look, which happens when the UI wants it again.
    /// Follows a call as it rings, goes on and ends; once it ends, it is kept in the history.
    async fn hear_call(&mut self, notice: &zapspace_wa::CallNotice) {
        use zapspace_model::{CallOutcome, CallRecord};
        use zapspace_wa::CallState;
        if notice.id.is_empty() {
            return;
        }
        let fresh = |outgoing: bool, outcome: CallOutcome| CallRecord {
            id: notice.id.clone(),
            chat: notice.from.clone(),
            outgoing,
            video: notice.video,
            group: notice.group,
            at: Timestamp::now(),
            seconds: 0,
            outcome,
        };
        let entry = match notice.state {
            CallState::Ringing => fresh(false, CallOutcome::Missed),
            CallState::Calling => fresh(true, CallOutcome::Cancelled),
            // A call that ended without having been heard ringing here: the phone's
            // history tells of it.
            _ => match self.calls.get(&notice.id) {
                Some((call, _)) => call.clone(),
                None => return,
            },
        };
        let (call, connected) = self.calls.entry(notice.id.clone()).or_insert((entry, None));
        call.video |= notice.video;
        call.group |= notice.group;
        match notice.state {
            CallState::Ringing | CallState::Calling => return,
            CallState::Live => {
                call.outcome = CallOutcome::Answered;
                connected.get_or_insert_with(Instant::now);
                return;
            }
            CallState::Missed => call.outcome = CallOutcome::Missed,
            CallState::Failed if connected.is_none() => call.outcome = CallOutcome::Failed,
            CallState::Over | CallState::Failed => {}
        }
        if let Some(since) = connected {
            call.seconds = u32::try_from(since.elapsed().as_secs()).unwrap_or(u32::MAX);
        }
        let Some((call, _)) = self.calls.remove(&notice.id) else { return };
        self.keep_calls(vec![call]).await;
    }

    /// Keeps calls in the history, and says so.
    async fn keep_calls(&mut self, calls: Vec<zapspace_model::CallRecord>) {
        if calls.is_empty() {
            return;
        }
        let result = self.blocking(move |archive| archive.put_calls(&calls)).await;
        if self.checked(result).is_some() {
            self.shared.emit(Event::CallsChanged { account: self.shared.id });
        }
    }

    async fn on_avatar_changed(&mut self, jid: Jid) {
        let subject = jid.clone();
        let result = self.blocking(move |archive| archive.stale_avatar(&subject)).await;
        self.checked(result);
        lock(&self.avatars).asked.remove(&jid);
        self.shared.emit(Event::AvatarChanged { account: self.shared.id, jid });
    }

    /// The server took a message we sent. For an attachment: keeps the
    /// backend's record of it (the keys to download it again) and lets go of
    /// the prepared file. A text has neither.
    async fn finish_sent(&mut self, chat: &Jid, id: &MessageId, raw: Option<Vec<u8>>) {
        let (chat, id) = (chat.clone(), id.clone());
        let outbox = self.shared.dirs.outbox();
        let dirs = self.shared.dirs.clone();
        let result = self
            .blocking(move |archive| {
                // What goes to be seen a single time is not kept to be opened here: neither
                // the keys to it nor its file.
                let once = archive.message(&chat, &id)?.is_some_and(|stored| stored.message.once().is_some());
                if let Some(raw) = raw.filter(|_| !once) {
                    archive.set_raw(&chat, &id, &raw)?;
                }
                if let Some(file) = archive.finish_outbox(&chat, &id)? {
                    // What was just sent is what the user is most likely to open next:
                    // it goes to the viewing folder instead of being downloaded back.
                    let kept = !once
                        && archive.message(&chat, &id)?.is_some_and(|stored| keep_sent(&dirs, &file, &stored.message));
                    if !kept {
                        delete_prepared(&outbox, &file);
                    }
                }
                Ok(())
            })
            .await;
        self.checked(result);
    }

    /// Keeps a message the service took under the id the service gave it, and says so.
    /// Returns the id it is known by from here on.
    async fn rename_sent(&mut self, chat: &Jid, id: MessageId, server_id: MessageId) -> MessageId {
        let (target, from, to) = (chat.clone(), id.clone(), server_id.clone());
        let result = self.blocking(move |archive| archive.accept_sent(&target, &from, &to)).await;
        match self.checked(result) {
            Some(true) => {
                let account = self.shared.id;
                self.shared.emit(Event::MessageRenamed {
                    account,
                    chat: chat.clone(),
                    from: id,
                    to: server_id.clone(),
                });
                self.shared.emit(Event::MessagesChanged { account, chat: chat.clone() });
                self.shared.emit(Event::ChatsChanged { account, chats: vec![chat.clone()] });
                server_id
            }
            // Nothing was waiting under the old id: an answer that came twice.
            Some(false) => server_id,
            None => id,
        }
    }

    /// Asks the service something on the side and tells the UI what it said. With the
    /// account away, the UI is told at once that it could not be asked.
    fn ask(&self, live: Option<&mut Live>, ask: Ask) {
        let shared = self.shared.clone();
        let account = shared.id;
        let commands = live.filter(|live| live.online).map(|live| live.commands.clone());
        match ask {
            Ask::Older { chat } => {
                let Some(commands) = commands else {
                    return shared.emit(Event::OlderLoaded { account, chat, more: Err(()) });
                };
                tokio::spawn(async move {
                    let (archive, of) = (shared.archive.clone(), chat.clone());
                    let before = tokio::task::spawn_blocking(move || archive.oldest_numbered(&of)).await;
                    let before = before.ok().and_then(Result::ok).flatten();
                    let (reply, answer) = oneshot::channel();
                    let asked = commands.send(Command::History { chat: chat.clone(), before, reply }).await.is_ok();
                    let more = if asked { answer.await.unwrap_or(Err(())) } else { Err(()) };
                    shared.emit(Event::OlderLoaded { account, chat, more });
                });
            }
            Ask::Typing { chat } => {
                if let Some(commands) = commands {
                    let _ = commands.try_send(Command::Typing { chat });
                }
            }
            Ask::Join { chat } => {
                let Some(commands) = commands else {
                    return shared.emit(Event::Joined { account, chat, joined: false });
                };
                tokio::spawn(async move {
                    let (reply, answer) = oneshot::channel();
                    let joined = commands.send(Command::Join { chat: chat.clone(), reply }).await.is_ok()
                        && answer.await.unwrap_or(false);
                    shared.emit(Event::Joined { account, chat, joined });
                });
            }
            Ask::PressButton { chat, id, data } => {
                let Some(commands) = commands else {
                    return shared.emit(Event::ButtonAnswered { account, chat, message: id, answer: Err(()) });
                };
                tokio::spawn(async move {
                    let (reply, answer) = oneshot::channel();
                    let command = Command::PressButton { chat: chat.clone(), id: id.clone(), data, reply };
                    let answer = match commands.send(command).await {
                        Ok(()) => answer.await.unwrap_or(Err(())),
                        Err(_) => Err(()),
                    };
                    shared.emit(Event::ButtonAnswered { account, chat, message: id, answer });
                });
            }
            Ask::BotCommands { chat } => {
                let Some(commands) = commands else {
                    return shared.emit(Event::BotCommands { account, chat, commands: None });
                };
                tokio::spawn(async move {
                    let (reply, answer) = oneshot::channel();
                    let found = match commands.send(Command::BotCommands { chat: chat.clone(), reply }).await {
                        Ok(()) => answer.await.unwrap_or(Err(())).ok(),
                        Err(_) => None,
                    };
                    shared.emit(Event::BotCommands { account, chat, commands: found });
                });
            }
            Ask::LinkPage { text, serial } => {
                let Some(commands) = commands else {
                    return shared.emit(Event::LinkPage { account, serial, page: None });
                };
                tokio::spawn(async move {
                    let (reply, answer) = oneshot::channel();
                    let page = match commands.send(Command::LinkPage { text, reply }).await {
                        Ok(()) => answer.await.ok().flatten().and_then(zapspace_model::LinkPreview::kept),
                        Err(_) => None,
                    };
                    shared.emit(Event::LinkPage { account, serial, page });
                });
            }
            Ask::LinkPicture { chat, id } => {
                let Some(commands) = commands else {
                    return;
                };
                tokio::spawn(async move {
                    let (archive, of) = (shared.archive.clone(), (chat.clone(), id.clone()));
                    let kept = tokio::task::spawn_blocking(move || archive.message(&of.0, &of.1)).await;
                    let Some(message) = kept.ok().and_then(Result::ok).flatten().map(|stored| stored.message) else {
                        return;
                    };
                    // Only a page that came without its picture has one to bring.
                    let lacks = message.extra.and_then(|extra| extra.link).is_some_and(|link| link.thumbnail.is_none());
                    let Some(raw) = message.raw.filter(|_| lacks) else {
                        return;
                    };
                    let (reply, answer) = oneshot::channel();
                    if commands.send(Command::LinkPicture { raw, reply }).await.is_err() {
                        return;
                    }
                    let Some(picture) = answer.await.ok().flatten() else {
                        return;
                    };
                    let (archive, of) = (shared.archive.clone(), (chat.clone(), id));
                    let stored =
                        tokio::task::spawn_blocking(move || archive.set_link_picture(&of.0, &of.1, &picture)).await;
                    if matches!(stored, Ok(Ok(true))) {
                        shared.emit(Event::MessagesChanged { account, chat });
                    }
                });
            }
            Ask::Sponsored { chat } => {
                let Some(commands) = commands else {
                    return shared.emit(Event::Sponsored { account, chat, posts: Vec::new() });
                };
                tokio::spawn(async move {
                    let (reply, answer) = oneshot::channel();
                    let posts = match commands.send(Command::Sponsored { chat: chat.clone(), reply }).await {
                        Ok(()) => answer.await.unwrap_or(Err(())).unwrap_or_default(),
                        Err(_) => Vec::new(),
                    };
                    shared.emit(Event::Sponsored { account, chat, posts });
                });
            }
            Ask::SponsoredSeen { chat, token } => {
                if let Some(commands) = commands {
                    let _ = commands.try_send(Command::SponsoredSeen { chat, token });
                }
            }
            Ask::SponsoredClicked { chat, token } => {
                if let Some(commands) = commands {
                    let _ = commands.try_send(Command::SponsoredClicked { chat, token });
                }
            }
        }
    }

    /// The attachment of a message to be seen a single time is on show: the keys to it
    /// are thrown away, and whoever sent it is told, when there is a connection to say
    /// it through.
    async fn open_once(&mut self, live: Option<&mut Live>, chat: Jid, id: MessageId) {
        let result = {
            let (chat, id) = (chat.clone(), id.clone());
            self.blocking(move |archive| {
                if !archive.open_once(&chat, &id)? {
                    return Ok(None);
                }
                Ok(archive.message(&chat, &id)?.map(|stored| stored.message.sender))
            })
            .await
        };
        let Some(Some(sender)) = self.checked(result) else {
            return;
        };
        if let Some(live) = live.filter(|live| live.online) {
            let message = ReadTarget { id, sender };
            let _ = live.commands.try_send(Command::OpenedOnce { chat: chat.clone(), message });
        }
        self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat });
    }

    /// Brings the file of a message to the viewing folder and tells the UI where
    /// it is. `live` is the session, when there is one.
    async fn fetch(&mut self, live: Option<&mut Live>, chat: Jid, id: MessageId, part: MediaPart, asked: bool) {
        let shared = self.shared.clone();
        let answer = {
            let (chat, id) = (chat.clone(), id.clone());
            move |outcome: Result<PathBuf, FetchError>| {
                shared.emit(Event::MediaFetched { account: shared.id, chat, message: id, part, outcome });
            }
        };

        let stored = {
            let (chat, id) = (chat.clone(), id.clone());
            self.blocking(move |archive| archive.message(&chat, &id)).await
        };
        let Some(stored) = self.checked(stored) else {
            return answer(Err(FetchError::Failed));
        };
        let Some(message) = stored.map(|stored| stored.message) else {
            return answer(Err(FetchError::NotMedia));
        };
        let info = message.media.clone().unwrap_or_default();
        if message.once().is_some() && !(asked && message.can_open_once()) {
            // Opened already, ours, never here, or not asked for by the user: nothing of
            // it is brought, and a file of it that stayed behind goes.
            if !message.can_open_once()
                && let Ok(folder) = self.shared.dirs.ensure_viewing()
            {
                let file = folder.join(viewing::file_name(&chat, &id, part, message.kind, &info));
                let _ = std::fs::remove_file(file.with_extension("wav"));
                let _ = std::fs::remove_file(file);
            }
            return answer(Err(FetchError::NotMedia));
        }
        let has_part = match part {
            MediaPart::Main => message.kind.has_media(),
            MediaPart::StickerSound => message.kind == MessageKind::Sticker && info.duration_ms > 0,
        };
        if !has_part {
            return answer(Err(FetchError::NotMedia));
        }
        let Ok(folder) = self.shared.dirs.ensure_viewing() else {
            return answer(Err(FetchError::Failed));
        };
        let path = folder.join(viewing::file_name(&chat, &id, part, message.kind, &info));
        if path.is_file() {
            return answer(Ok(path));
        }
        let of = FetchOf {
            chat: chat.clone(),
            id: id.clone(),
            sender: message.sender.clone(),
            from_me: message.from_me,
            ask_phone: asked,
        };
        let Some(raw) = message.raw else {
            return answer(Err(FetchError::NotMedia));
        };
        let Some(live) = live.filter(|live| live.online) else {
            return answer(Err(FetchError::Offline));
        };
        if !lock(&self.fetching).insert(path.clone()) {
            // Already on its way: the answer to the first request is the answer to this one.
            return;
        }

        viewing::make_room(&folder, info.size, viewing::BUDGET);
        let partial = path.with_extension(viewing::PARTIAL);
        let _ = std::fs::remove_file(&partial);
        let (reply, reply_rx) = oneshot::channel();
        let command = Command::Fetch { raw, part, into: partial.clone(), of, reply };
        let sent =
            timeout(self.timing.stop_grace, live.commands.send(command)).await.is_ok_and(|result| result.is_ok());
        let fetching = self.fetching.clone();
        if !sent {
            lock(&fetching).remove(&path);
            return answer(Err(FetchError::Offline));
        }
        // The download takes as long as it takes; the account goes on meanwhile.
        tokio::spawn(async move {
            let outcome = match reply_rx.await {
                Ok(Ok(())) => std::fs::rename(&partial, &path).map(|()| path.clone()).map_err(|_| FetchError::Failed),
                Ok(Err(reason)) => Err(reason),
                // The session ended with the download in it.
                Err(_) => Err(FetchError::Offline),
            };
            if outcome.is_err() {
                let _ = std::fs::remove_file(&partial);
            }
            lock(&fetching).remove(&path);
            answer(outcome);
        });
    }

    /// On start: lets go of the files of attachments that failed long ago, and of
    /// leftovers that no message refers to (a crash between preparing a file and
    /// queueing its message).
    async fn sweep_outbox(&mut self) {
        let outbox = self.shared.dirs.outbox();
        if !outbox.is_dir() {
            return;
        }
        let cutoff = Timestamp::from_millis(Timestamp::now().as_millis() - FAILED_MEDIA_KEPT.as_millis() as i64);
        let result = self
            .blocking(move |archive| {
                for file in archive.expire_outbox(cutoff)? {
                    delete_prepared(&outbox, &file);
                }
                let referenced: HashSet<PathBuf> = archive.outbox_files()?.into_iter().collect();
                for leftover in leftovers(&outbox, &referenced, ORPHAN_GRACE) {
                    delete_prepared(&outbox, &leftover);
                }
                Ok(())
            })
            .await;
        self.checked(result);
    }

    async fn apply_status(&mut self, chat: &Jid, ids: Vec<MessageId>, status: DeliveryStatus) {
        let target = chat.clone();
        let result = self.blocking(move |archive| archive.set_statuses(&target, &ids, status)).await;
        if self.checked(result).is_some_and(|changed| changed > 0) {
            self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat: chat.clone() });
        }
    }

    /// Tells what came of looking a phone number up.
    fn number_found(&self, phone: String, chat: Result<Option<Jid>, ()>) {
        self.shared.emit(Event::NumberFound { account: self.shared.id, phone, chat });
    }

    /// Tells who would see a status published now; nobody can say with the account away.
    fn status_reach(&self, live: Option<&mut Live>) {
        let shared = self.shared.clone();
        let Some(commands) = live.filter(|live| live.online).map(|live| live.commands.clone()) else {
            shared.emit(Event::StatusReach { account: shared.id, reach: None });
            return;
        };
        tokio::spawn(async move {
            let reach = status_people(&commands, shared.archive.clone())
                .await
                .map(|(rule, people)| crate::StatusReach { rule, people: people.len() });
            shared.emit(Event::StatusReach { account: shared.id, reach });
        });
    }

    /// Asks the server what the account is set to, on the side; nobody can say with the account away.
    fn settings(&self, live: Option<&mut Live>) {
        let shared = self.shared.clone();
        let (reply, answer) = oneshot::channel();
        let asked = live.is_some_and(|live| live.online && live.commands.try_send(Command::Settings { reply }).is_ok());
        if !asked {
            shared.emit(Event::Settings { account: shared.id, settings: None });
            return;
        }
        tokio::spawn(async move {
            let settings = answer.await.unwrap_or(Err(())).ok();
            shared.emit(Event::Settings { account: shared.id, settings });
        });
    }

    /// Asks the service for what the account sells, on the side.
    fn catalog(&self, live: Option<&mut Live>) {
        use zapspace_wa::CatalogRefusal;
        let shared = self.shared.clone();
        let (reply, answer) = oneshot::channel();
        let asked = live.is_some_and(|live| live.online && live.commands.try_send(Command::Catalog { reply }).is_ok());
        if !asked {
            shared.emit(Event::Catalog { account: shared.id, catalog: Err(CatalogRefusal::Failed) });
            return;
        }
        tokio::spawn(async move {
            let catalog = answer.await.unwrap_or(Err(CatalogRefusal::Failed));
            shared.emit(Event::Catalog { account: shared.id, catalog });
        });
    }

    /// Changes one setting on the server, on the side, and reads them all again when it is taken.
    fn change_setting(&self, live: Option<&mut Live>, change: zapspace_wa::SettingChange) {
        let shared = self.shared.clone();
        let Some(commands) = live.filter(|live| live.online).map(|live| live.commands.clone()) else {
            shared.emit(Event::SettingNotChanged { account: shared.id });
            return;
        };
        tokio::spawn(async move {
            let _turn = shared.settings_turn.lock().await;
            let (reply, answer) = oneshot::channel();
            let taken =
                commands.send(Command::ChangeSetting { change, reply }).await.is_ok() && answer.await.unwrap_or(false);
            if !taken {
                shared.emit(Event::SettingNotChanged { account: shared.id });
                return;
            }
            let (reply, answer) = oneshot::channel();
            let settings = match commands.send(Command::Settings { reply }).await {
                Ok(()) => answer.await.unwrap_or(Err(())).ok(),
                Err(_) => None,
            };
            shared.emit(Event::Settings { account: shared.id, settings });
        });
    }

    /// Changes a group on the server, on the side, and reads it again when the change is taken.
    fn change_group(&self, live: Option<&mut Live>, chat: Jid, change: zapspace_wa::GroupChange) {
        use zapspace_wa::GroupRefusal;
        let shared = self.shared.clone();
        let Some(commands) = live.filter(|live| live.online).map(|live| live.commands.clone()) else {
            shared.emit(Event::GroupNotChanged { account: shared.id, chat, reason: GroupRefusal::Failed });
            return;
        };
        tokio::spawn(async move {
            let (reply, answer) = oneshot::channel();
            let command = Command::ChangeGroup { chat: chat.clone(), change, reply };
            let done = match commands.send(command).await {
                Ok(()) => answer.await.unwrap_or(Err(GroupRefusal::Failed)),
                Err(_) => Err(GroupRefusal::Failed),
            };
            if let Err(reason) = done {
                shared.emit(Event::GroupNotChanged { account: shared.id, chat, reason });
                return;
            }
            let (reply, answer) = oneshot::channel();
            let group = match commands.send(Command::GroupMembers { chat: chat.clone(), reply }).await {
                Ok(()) => answer.await.unwrap_or(Err(())).ok(),
                Err(_) => None,
            };
            shared.emit(Event::GroupMembers { account: shared.id, chat, group });
        });
    }

    /// Asks the server who is in a group, on the side; nobody can say with the account away.
    fn group_members(&self, live: Option<&mut Live>, chat: Jid) {
        let shared = self.shared.clone();
        let (reply, answer) = oneshot::channel();
        let asked = live.is_some_and(|live| {
            live.online && live.commands.try_send(Command::GroupMembers { chat: chat.clone(), reply }).is_ok()
        });
        if !asked {
            shared.emit(Event::GroupMembers { account: shared.id, chat, group: None });
            return;
        }
        tokio::spawn(async move {
            let group = answer.await.unwrap_or(Err(())).ok();
            shared.emit(Event::GroupMembers { account: shared.id, chat, group });
        });
    }

    /// Asks the server about a phone number, on the side, and makes the chat when the
    /// number is on WhatsApp.
    fn find_number(&mut self, live: &mut Live, phone: String) {
        // Where people are found by the name they chose, that is what was typed.
        if self.shared.channel.caps().start_by_handle {
            return self.find_handle(live, phone);
        }
        let (reply, answer) = oneshot::channel();
        let asked = live.online && live.commands.try_send(Command::FindNumber { phone: phone.clone(), reply }).is_ok();
        if !asked {
            self.number_found(phone, Err(()));
            return;
        }
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let found = answer.await.unwrap_or(Err(()));
            if let Ok(Some(jid)) = &found {
                let (archive, chat) = (shared.archive.clone(), jid.clone());
                let made = tokio::task::spawn_blocking(move || archive.ensure_chat(&chat, Timestamp::now())).await;
                if matches!(made, Ok(Ok(true))) {
                    shared.emit(Event::ChatsChanged { account: shared.id, chats: vec![jid.clone()] });
                }
            }
            shared.emit(Event::NumberFound { account: shared.id, phone, chat: found });
        });
    }

    /// Asks the service who or what answers by a name, on the side, and makes the chat
    /// as what was found: a person, a program, a group or a channel.
    fn find_handle(&mut self, live: &mut Live, typed: String) {
        let (reply, answer) = oneshot::channel();
        let handle = typed.trim().trim_start_matches('@').to_owned();
        let asked = live.online && live.commands.try_send(Command::FindHandle { handle, reply }).is_ok();
        if !asked {
            self.number_found(typed, Err(()));
            return;
        }
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let found = match answer.await.unwrap_or(Err(())) {
                Ok(Some(meta)) => {
                    let (archive, jid) = (shared.archive.clone(), meta.jid.clone());
                    let stored = tokio::task::spawn_blocking(move || {
                        archive.ensure_chat(&meta.jid, Timestamp::now())?;
                        archive.upsert_chats(&[meta])
                    })
                    .await;
                    match stored {
                        Ok(Ok(_)) => {
                            shared.emit(Event::ChatsChanged { account: shared.id, chats: vec![jid.clone()] });
                            Ok(Some(jid))
                        }
                        _ => Err(()),
                    }
                }
                Ok(None) => Ok(None),
                Err(()) => Err(()),
            };
            shared.emit(Event::NumberFound { account: shared.id, phone: typed, chat: found });
        });
    }

    /// Pins a chat here, or lets it go; a pin made on the phone is undone there.
    async fn pin_here(&mut self, live: Option<&mut Live>, chat: Jid, pinned: bool) {
        let jid = chat.clone();
        let result = self.blocking(move |archive| archive.pin_here(&jid, pinned)).await;
        let Some(on_phone) = self.checked(result) else {
            return self.refuse_chat(chat);
        };
        self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: vec![chat.clone()] });
        if !pinned && on_phone {
            let mut meta = ChatMeta::new(chat.clone());
            meta.pinned = Some(false);
            match live {
                Some(live) => self.set_chat(live, meta),
                None => self.refuse_chat(chat),
            }
        }
    }

    /// A call that cannot be answered or placed now (the account is away, or busy beyond
    /// measure) is told as failed, so that nobody waits for it. Ending or muting one that
    /// cannot be reached is nothing.
    fn refuse_call(&self, command: Command) {
        let (id, from) = match command {
            Command::AnswerCall { id, .. } => (id, Jid::new("0@s.whatsapp.net")),
            Command::PlaceCall { to, .. } => (String::new(), to),
            _ => return,
        };
        let call =
            zapspace_wa::CallNotice { id, from, video: false, group: false, state: zapspace_wa::CallState::Failed };
        self.shared.emit(Event::Call { account: self.shared.id, call });
    }

    fn refuse_chat(&self, chat: Jid) {
        self.shared.emit(Event::ChatRefused { account: self.shared.id, chat });
    }

    fn refuse_folder(&self) {
        self.shared.emit(Event::FolderRefused { account: self.shared.id });
    }

    /// Asks the service to change a folder. What it takes comes back as the folders.
    fn change_folder(&mut self, live: &mut Live, change: FolderChange) {
        let (reply, answer) = oneshot::channel();
        let command = match change {
            FolderChange::Save { id, name, chat } => Command::SaveFolder { id, name, chat, reply },
            FolderChange::Delete { id } => Command::DeleteFolder { id, reply },
            FolderChange::Chat { id, chat, inside } => Command::FolderChat { id, chat, inside, reply },
        };
        if !(live.online && live.commands.try_send(command).is_ok()) {
            self.refuse_folder();
            return;
        }
        let shared = self.shared.clone();
        tokio::spawn(async move {
            if !answer.await.unwrap_or(false) {
                shared.emit(Event::FolderRefused { account: shared.id });
            }
        });
    }

    /// Keeps the account's folders, in place of the ones kept before.
    async fn on_folders(&mut self, folders: Vec<zapspace_model::Folder>) {
        let result = self.blocking(move |archive| archive.set_folders(&folders)).await;
        if self.checked(result).is_some() {
            self.shared.emit(Event::FoldersChanged { account: self.shared.id });
        }
    }

    /// Asks the server to pin or mute a chat. What it takes comes back as a chat update,
    /// like one made on the phone; only a refusal is told from here.
    fn set_chat(&mut self, live: &mut Live, meta: ChatMeta) {
        let chat = meta.jid.clone();
        let (reply, answer) = oneshot::channel();
        if !(live.online && live.commands.try_send(Command::SetChat { meta, reply }).is_ok()) {
            self.refuse_chat(chat);
            return;
        }
        let shared = self.shared.clone();
        tokio::spawn(async move {
            if !answer.await.unwrap_or(false) {
                shared.emit(Event::ChatRefused { account: shared.id, chat });
            }
        });
    }

    fn refuse_change(&self, chat: Jid, message: MessageId) {
        self.shared.emit(Event::ChangeRefused { account: self.shared.id, chat, message });
    }

    /// Applies what authors did to their messages. The archive decides which of
    /// them are to be obeyed; the chats where something did change are announced.
    async fn on_changes(&mut self, changes: Vec<MessageChange>, committed: Option<Committed>) {
        let result = self
            .blocking(move |archive| {
                let mut chats: Vec<Jid> = Vec::new();
                for change in &changes {
                    if archive.apply_change(change)? && !chats.contains(&change.chat) {
                        chats.push(change.chat.clone());
                    }
                }
                Ok(chats)
            })
            .await;
        let Some(chats) = self.checked(result) else {
            // Not stored: the backend is not told it was, and is given them again.
            return;
        };
        if let Some(committed) = committed {
            committed.confirm();
        }
        for chat in &chats {
            self.shared.emit(Event::MessagesChanged { account: self.shared.id, chat: chat.clone() });
        }
        if !chats.is_empty() {
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats });
        }
    }

    /// Stores a batch, then applies the policy: what counts as unread, what is
    /// read on the spot because the user is looking at it, and what deserves an
    /// alert.
    async fn on_messages(
        &mut self,
        live: &mut Live,
        origin: Origin,
        messages: Vec<Message>,
        committed: Option<Committed>,
    ) {
        let result = self
            .blocking(move |archive| {
                let outcome = archive.ingest(origin, &messages)?;
                let mut quiet = HashMap::new();
                if origin != Origin::History {
                    for &index in &outcome.new_indices {
                        let message = &messages[index];
                        if message.from_me || quiet.contains_key(&message.chat) {
                            continue;
                        }
                        if let Some(chat) = archive.chat(&message.chat)? {
                            quiet.insert(
                                message.chat.clone(),
                                Quiet { muted_until: chat.muted_until, archived: chat.archived },
                            );
                        }
                    }
                }
                Ok(Ingested { outcome, messages, quiet })
            })
            .await;
        // If the archive refused them, `committed` is dropped here unconfirmed
        // and the backend keeps them to be sent again.
        let Some(Ingested { outcome, messages, quiet }) = self.checked(result) else {
            return;
        };
        if let Some(committed) = committed {
            committed.confirm();
        }
        if outcome.new_indices.is_empty() {
            return;
        }

        let account = self.shared.id;
        let focus = self.focus.borrow().clone();
        let now = Timestamp::now();

        let mut touched: Vec<Jid> = Vec::new();
        let mut seen: HashSet<&Jid> = HashSet::new();
        let mut viewing: Vec<(Jid, Vec<ReadTarget>)> = Vec::new();
        let mut alerts: Vec<(Jid, MessageId)> = Vec::new();
        // The sounds to write down, where the user asked for that of this account.
        let listens = self.shared.profile().transcribe;
        let mut sounds: Vec<(Jid, MessageId)> = Vec::new();
        for &index in &outcome.new_indices {
            let message = &messages[index];
            if seen.insert(&message.chat) {
                touched.push(message.chat.clone());
            }
            // What people post for a day rings no bell and is not read by being on screen.
            if message.from_me || origin == Origin::History || message.chat.is_status() {
                continue;
            }
            // Written down even when it rings no bell: it is read later all the same.
            if listens
                && matches!(message.kind, MessageKind::Voice | MessageKind::Audio)
                && message.text.as_deref().is_none_or(str::is_empty)
                // One to be heard a single time is not brought before it is opened.
                && message.once().is_none()
            {
                sounds.push((message.chat.clone(), message.id.clone()));
            }
            // Read on the phone before it got here: nothing to read again or to ring for.
            if outcome.read_elsewhere.contains(&index) {
                continue;
            }
            if focus.is_viewing(account, &message.chat) {
                let target = ReadTarget { id: message.id.clone(), sender: message.sender.clone() };
                match viewing.iter_mut().find(|(chat, _)| *chat == message.chat) {
                    Some((_, targets)) => targets.push(target),
                    None => viewing.push((message.chat.clone(), vec![target])),
                }
                continue;
            }
            if quiet.get(&message.chat).is_some_and(|q| q.is_quiet(now)) {
                continue;
            }
            match origin {
                Origin::Live => alerts.push((message.chat.clone(), message.id.clone())),
                // A burst of offline messages is one alert per chat, not one
                // per message.
                _ => match alerts.iter_mut().find(|(chat, _)| *chat == message.chat) {
                    Some((_, id)) => *id = message.id.clone(),
                    None => alerts.push((message.chat.clone(), message.id.clone())),
                },
            }
        }

        self.shared.emit(Event::ChatsChanged { account, chats: outcome.chats });
        self.name_new_groups(live, &touched).await;
        for chat in touched {
            // A history sync touches hundreds of chats; only the one on screen
            // can have something to redraw.
            if origin != Origin::History || focus.chat.as_ref() == Some(&chat) {
                self.shared.emit(Event::MessagesChanged { account, chat });
            }
        }
        for (chat, targets) in viewing {
            self.read_chat(live, &chat, Some(targets)).await;
        }
        for (chat, message) in alerts {
            self.shared.emit(Event::Notify { account, chat, message });
        }
        for (chat, message) in sounds {
            self.shared.emit(Event::SoundArrived { account, chat, message });
        }
        self.refresh_unread().await;
    }

    // -- reading, presence, unread -----------------------------------------------

    /// Marks a chat read locally and tells the senders. `targets` are the
    /// messages to name in the receipt; `None` means all the chat's unread ones.
    async fn read_chat(&mut self, live: &mut Live, chat: &Jid, targets: Option<Vec<ReadTarget>>) {
        let chat_jid = chat.clone();
        let result = self
            .blocking(move |archive| {
                let targets = match targets {
                    Some(targets) => targets,
                    None => archive.unread_targets(&chat_jid)?,
                };
                archive.mark_read(&chat_jid)?;
                Ok(targets)
            })
            .await;
        let Some(targets) = self.checked(result) else {
            return;
        };
        if live.online && !targets.is_empty() {
            let _ = live.commands.try_send(Command::MarkRead { chat: chat.clone(), messages: targets });
        }
        self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: vec![chat.clone()] });
        self.refresh_unread().await;
    }

    /// The same without a connection: the local count clears, but there is no
    /// way to tell the senders.
    async fn read_offline(&mut self, chat: &Jid) {
        let target = chat.clone();
        let result = self.blocking(move |archive| archive.mark_read(&target)).await;
        if self.checked(result).unwrap_or(false) {
            self.shared.emit(Event::ChatsChanged { account: self.shared.id, chats: vec![chat.clone()] });
            self.refresh_unread().await;
        }
    }

    /// Only the account the user is looking at appears online. The others stay
    /// quiet, so their phones keep ringing for new messages.
    async fn apply_presence(&mut self, live: &mut Live) {
        if !live.online {
            return;
        }
        let online = self.focus.borrow().is_foreground(self.shared.id);
        if live.presence_sent != Some(online) {
            live.presence_sent = Some(online);
            let _ = live.commands.try_send(Command::SetPresence { online });
        }
    }

    async fn refresh_unread(&mut self) {
        let now = Timestamp::now();
        let result = self.blocking(move |archive| archive.unread(now)).await;
        let Some(unread) = self.checked(result) else {
            return;
        };
        let changed = {
            let mut current = lock(&self.shared.unread);
            let changed = *current != unread;
            *current = unread;
            changed
        };
        if changed {
            self.shared.emit(Event::UnreadChanged { account: self.shared.id, unread });
        }
    }

    // -- plumbing ---------------------------------------------------------------------

    /// Runs archive work on the blocking pool, so a big write never stalls the
    /// runtime's few workers.
    async fn blocking<T, F>(&self, work: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&Archive) -> Result<T, StoreError> + Send + 'static,
    {
        let archive = self.shared.archive.clone();
        match tokio::task::spawn_blocking(move || work(&archive)).await {
            Ok(result) => result,
            Err(_) => Err(StoreError::Io(io::Error::other("storage task panicked"))),
        }
    }

    /// Logs a storage failure and tells the UI, without any message content.
    fn checked<T>(&self, result: Result<T, StoreError>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(failure) => {
                error!(account = ?self.shared.id, %failure, "storage failure");
                self.shared.emit(Event::Problem { account: self.shared.id, problem: Problem::Storage });
                None
            }
        }
    }
}

/// What the outbox holds: a text, or an attachment with its prepared file.
enum Pending {
    Text(PendingText),
    Media(PendingMedia),
}

/// What the media crate names its scratch folders inside the outbox.
const SCRATCH_PREFIX: &str = ".work-";

/// Deletes a prepared file (or a scratch folder), and only one that is directly
/// inside the account's outbox folder: the engine must never delete something
/// the user owns, such as the original of a photo, whatever path it is handed.
fn delete_prepared(outbox: &Path, file: &Path) {
    if file.parent() != Some(outbox) {
        warn!("not deleting a file outside the outbox");
        return;
    }
    // Looked at without following a link: a link is removed, never what it points to.
    let is_folder = file.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    let removed = if is_folder { std::fs::remove_dir_all(file) } else { std::fs::remove_file(file) };
    if let Err(failure) = removed
        && failure.kind() != io::ErrorKind::NotFound
    {
        warn!(%failure, "could not delete a prepared file");
    }
    // A sticker's sound lives and dies with the sticker.
    if !is_folder && !is_sticker_sound(file) {
        let _ = std::fs::remove_file(sticker_sound_path(file));
    }
}

/// Moves the prepared file of a message that was sent (and the sound of a
/// sticker) into the viewing folder, under the names a download would give them.
/// Returns whether the file was moved; when not, it is still in the outbox.
fn keep_sent(dirs: &AccountDirs, file: &Path, message: &Message) -> bool {
    if file.parent() != Some(dirs.outbox().as_path()) || !file.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let (Ok(folder), Some(info)) = (dirs.ensure_viewing(), message.media.as_ref()) else {
        return false;
    };
    let name = |part| viewing::file_name(&message.chat, &message.id, part, message.kind, info);
    viewing::make_room(&folder, info.size, viewing::BUDGET);
    if viewing::adopt(file, &folder, &name(MediaPart::Main)).is_err() {
        return false;
    }
    let sound = sticker_sound_path(file);
    if sound.is_file() && viewing::adopt(&sound, &folder, &name(MediaPart::StickerSound)).is_err() {
        let _ = std::fs::remove_file(sound);
    }
    true
}

fn is_sticker_sound(file: &Path) -> bool {
    file.extension().is_some_and(|extension| extension == "sound")
}

/// What in the outbox nothing refers to and is older than `grace`: files, and the
/// scratch folders the media crate works in. Any other folder is not ours.
fn leftovers(outbox: &Path, referenced: &HashSet<PathBuf>, grace: Duration) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(outbox) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let meta = entry.metadata().ok()?;
            let ours =
                meta.is_file() || (meta.is_dir() && entry.file_name().to_string_lossy().starts_with(SCRATCH_PREFIX));
            let old_enough = meta.modified().ok()?.elapsed().is_ok_and(|age| age >= grace);
            // The sound of a sticker is referred to through the sticker it sits beside.
            let kept = referenced.contains(&path)
                || (is_sticker_sound(&path) && referenced.contains(&path.with_extension("")));
            (ours && old_enough && !kept).then_some(path)
        })
        .collect()
}

/// The rule the phone set for the account's status and the people it lets see one
/// published now. `None` when the backend did not say, or the archive could not be read.
async fn status_people(
    commands: &mpsc::Sender<Command>,
    archive: Arc<Archive>,
) -> Option<(crate::StatusRule, Vec<Jid>)> {
    /// The backend answers from what the device already holds: more than this is no answer.
    const AUDIENCE_WAIT: Duration = Duration::from_secs(10);
    let (reply, answer) = oneshot::channel();
    commands.send(Command::StatusAudience { reply }).await.ok()?;
    let audience = timeout(AUDIENCE_WAIT, answer).await.ok()?.ok()?;
    let book = tokio::task::spawn_blocking(move || archive.address_book()).await.ok()?.ok()?;
    Some(crate::status::recipients(&audience, &book))
}

/// Deletes a chat from the archive and removes the files of its messages.
async fn delete_here(shared: &Arc<Shared>, chat: Jid) {
    let (archive, target) = (shared.archive.clone(), chat.clone());
    let done = tokio::task::spawn_blocking(move || {
        let gone = archive.delete_chat(&target)?;
        Ok::<_, StoreError>((gone, archive.unread(Timestamp::now())?))
    })
    .await;
    let (gone, unread) = match done {
        Ok(Ok((Some(gone), unread))) => (gone, unread),
        Ok(Ok((None, _))) => return,
        Ok(Err(failure)) => {
            error!(account = ?shared.id, %failure, "storage failure");
            shared.emit(Event::Problem { account: shared.id, problem: Problem::Storage });
            return;
        }
        Err(_) => return,
    };
    for file in &gone.outbox {
        let _ = std::fs::remove_file(file);
    }
    // What was brought to be seen or heard: found by how its name starts.
    if let Ok(folder) = shared.dirs.ensure_viewing() {
        let stems: HashSet<String> = gone.with_files.iter().map(|id| viewing::file_stem(&chat, id)).collect();
        if let Ok(files) = std::fs::read_dir(&folder) {
            for file in files.flatten() {
                let name = file.file_name();
                let ours = name.to_str().and_then(|name| name.get(..17)).is_some_and(|stem| stems.contains(stem));
                if ours {
                    let _ = std::fs::remove_file(file.path());
                }
            }
        }
    }
    debug!(account = ?shared.id, messages = gone.messages, "a chat was deleted");
    shared.emit(Event::ChatsChanged { account: shared.id, chats: vec![chat.clone()] });
    shared.emit(Event::MessagesChanged { account: shared.id, chat });
    let changed = {
        let mut current = lock(&shared.unread);
        let changed = *current != unread;
        *current = unread;
        changed
    };
    if changed {
        shared.emit(Event::UnreadChanged { account: shared.id, unread });
    }
}
