use std::fmt;
use std::path::PathBuf;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zapspace_model::{
    AccountDirs, AccountId, ChatMeta, ContactInfo, DeliveryStatus, FetchError, Folder, Jid, LinkPreview, LinkState,
    LoginInput, MediaPart, Message, MessageChange, MessageId, Origin, OutgoingMedia, Quote, ReadTarget, Secret,
    SecretKey, Span, Timestamp,
};

/// Everything a backend needs to start a connection for one account.
#[derive(Clone)]
pub struct AccountContext {
    pub id: AccountId,
    /// The account's private folder. The backend keeps its own files in there
    /// (the real one: `device.db`).
    pub dirs: AccountDirs,
    /// Encrypts whatever the backend writes to disk. Never logged.
    pub device_key: SecretKey,
    /// When set and the account is not linked yet, pair by typing a code on the
    /// phone for this number instead of scanning a QR code.
    pub pair_phone: Option<String>,
    /// Something the user has just typed to link the account, for a channel that is
    /// linked that way (the values of an application). It comes once: the backend that wants it
    /// keeps it, encrypted, in the account's folder.
    pub credential: Option<Secret>,
}

impl fmt::Debug for AccountContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountContext")
            .field("id", &self.id)
            .field("pair_phone", &self.pair_phone.as_ref().map(|_| "<set>"))
            .field("credential", &self.credential.as_ref().map(|_| "<set>"))
            .finish_non_exhaustive()
    }
}

/// Who an account lets see its status, as set on the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusAudience {
    /// The phone has not said: WhatsApp starts every account at "my contacts".
    Unknown,
    /// Everybody in the address book.
    Contacts,
    /// Only these people. Each may be listed under more than one of their addresses.
    Only(Vec<Jid>),
    /// The address book without these people, listed as in [`StatusAudience::Only`].
    Except(Vec<Jid>),
    /// A rule this program does not know how to follow (a custom list): nothing is
    /// published, rather than shown to the wrong people.
    Unsupported,
}

/// The newest message of a chat, for the devices to agree on what is being deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastMessage {
    pub id: MessageId,
    /// Who wrote it; `None` when this account did.
    pub author: Option<Jid>,
    pub timestamp: Timestamp,
}

/// What became of a group the user asked to leave and close.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupEnd {
    /// The account is out of the group. Without this nothing else was done.
    pub left: bool,
    /// Everybody else was taken out first, so the group is over for them too. Only an
    /// admin may do that; for anybody else the group goes on without the account.
    pub closed: bool,
    /// The chat was deleted on the account's other devices too, the phone included.
    pub deleted_everywhere: bool,
}

/// One thing an account lets other people see of it, or do to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrivacyKind {
    /// When the account was last on WhatsApp.
    LastSeen,
    /// That it is on WhatsApp right now.
    Online,
    /// Its profile picture.
    Photo,
    /// The line it says about itself.
    About,
    /// Who may put it in a group.
    Groups,
    /// The blue ticks: whether others are told their messages were read.
    ReadReceipts,
    /// Whose calls ring.
    Calls,
}

/// Who a [`PrivacyKind`] is open to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrivacyRule {
    Everyone,
    Contacts,
    /// The contacts but a few; the few are kept by the phone and are not told here.
    ContactsExcept,
    Nobody,
    /// Online only: the same people as [`PrivacyKind::LastSeen`].
    SameAsLastSeen,
    /// Calls only: contacts and people the account has talked to; the others do not ring.
    Known,
}

impl PrivacyKind {
    pub const ALL: [Self; 7] =
        [Self::LastSeen, Self::Online, Self::Photo, Self::About, Self::Groups, Self::ReadReceipts, Self::Calls];

    /// What can be chosen for it here. [`PrivacyRule::ContactsExcept`] is never among them:
    /// it needs the list of exceptions, which only the phone edits.
    pub fn choices(self) -> &'static [PrivacyRule] {
        match self {
            Self::LastSeen | Self::Photo | Self::About | Self::Groups => {
                &[PrivacyRule::Everyone, PrivacyRule::Contacts, PrivacyRule::Nobody]
            }
            Self::Online => &[PrivacyRule::Everyone, PrivacyRule::SameAsLastSeen],
            Self::ReadReceipts => &[PrivacyRule::Everyone, PrivacyRule::Nobody],
            Self::Calls => &[PrivacyRule::Everyone, PrivacyRule::Known],
        }
    }
}

/// Somebody the account blocked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    /// The address the server lists them by; unblocking takes it.
    pub jid: Jid,
    /// Their phone number, digits only, when it is known.
    pub phone: Option<String>,
}

/// What an account is set to on WhatsApp itself, as the server tells it now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountSettings {
    /// The name other people see.
    pub name: Option<String>,
    /// The line the account says about itself; `None` when the server did not tell.
    pub about: Option<String>,
    /// The kinds the server told, in the order of [`PrivacyKind::ALL`].
    pub privacy: Vec<(PrivacyKind, PrivacyRule)>,
    pub blocked: Vec<Blocked>,
}

/// One change to what an account is set to on WhatsApp. It holds on every device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingChange {
    Privacy(PrivacyKind, PrivacyRule),
    Name(String),
    About(String),
    Block(Jid),
    Unblock(Jid),
}

/// Somebody who is in a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupMember {
    /// The address the group knows the person by; a message points at them with it.
    pub jid: Jid,
    /// Their phone number, digits only, when the group tells it.
    pub phone: Option<String>,
    /// Set on this account's own entry when the group lets only who runs it write, and
    /// this account does not run it.
    pub hushed: bool,
    /// They run the group.
    pub admin: bool,
    /// It is this account's own entry.
    pub own: bool,
}

/// A group, as the server tells it now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupInfo {
    pub members: Vec<GroupMember>,
    /// What the group says about itself.
    pub description: Option<String>,
    /// Only who runs the group may change its name and what it says about itself.
    pub locked: bool,
    /// Only who runs the group may put people in it.
    pub admins_add: bool,
}

/// One change to a group, for everybody in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupChange {
    /// What the group is called.
    Name(String),
    /// What the group says about itself; nothing takes it away.
    Description(String),
    /// Put these people in the group.
    Add(Vec<Jid>),
    /// Put in the group whoever has this phone number (digits only, with the country code).
    AddNumber(String),
    /// Take these people out of the group.
    Remove(Vec<Jid>),
}

/// Why a [`GroupChange`] did not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupRefusal {
    /// The group lets only who runs it do that, and this account does not.
    NotAllowed,
    /// The phone number is not on the service.
    NoSuchNumber,
    /// The person does not let themselves be put in groups by this account.
    Private,
    /// It could not be asked now, or the service did not take it.
    Failed,
}

/// Something a company sells, as its catalog on the service shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct CatalogItem {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// What it costs, written to be read ("R$ 49,90"); `None` when no price is set.
    pub price: Option<String>,
    /// The address anybody opens to see it.
    pub url: Option<String>,
    /// A small picture of it (JPEG, PNG or WebP), when one could be brought.
    pub picture: Option<Vec<u8>>,
    /// The company keeps it out of sight of its customers.
    pub hidden: bool,
    /// The service says there is none to sell now.
    pub sold_out: bool,
}

impl std::fmt::Debug for CatalogItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogItem")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("picture", &self.picture.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

/// Why a catalog could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogRefusal {
    /// The service wants the account confirmed on the phone before it shows its catalog.
    ConfirmOnPhone,
    /// The service did not let this account read a catalog (it may not be a company's).
    NotAllowed,
    /// It could not be asked now, or the answer could not be read.
    Failed,
}

/// The message a text answers, as it goes out with the answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub quote: Quote,
    /// What was kept of the answered message (see `Message::raw`), so that the other
    /// side sees its picture and not only its words.
    pub raw: Option<Vec<u8>>,
    /// The answered message is a status of the person written to, not a message of the chat.
    pub from_status: bool,
}

/// What the app asks a backend to do.
#[derive(Debug)]
pub enum Command {
    /// Send a text message under an id the caller already chose.
    SendText {
        chat: Jid,
        id: MessageId,
        text: String,
        /// The message it answers.
        reply: Option<Reply>,
        /// The page of the first web address in the text, to go with it as a card. Where
        /// the service makes the page itself ([`zapspace_model::Capabilities::link_pages`])
        /// nothing of it is sent: the service is only let do it.
        link: Option<LinkPreview>,
        /// The text goes without the page of its address, where the service would make one.
        bare_link: bool,
    },
    /// Send somebody's contact card: a name and a phone number (digits, with the
    /// country code).
    SendContact {
        chat: Jid,
        id: MessageId,
        name: String,
        phone: String,
    },
    /// Upload a prepared attachment and send it under an id the caller already
    /// chose. The backend only reads the file; deleting it is the engine's job,
    /// once it has heard [`Event::Accepted`]. A big upload takes a while, and
    /// the messages queued behind it wait their turn, so that a chat keeps its
    /// order.
    SendMedia {
        chat: Jid,
        id: MessageId,
        media: OutgoingMedia,
    },
    /// Publish a prepared photo or video as a status ("story") of this account, for the
    /// people in `to` and nobody else: who may see it is the caller's to work out, from
    /// the address book and [`Command::StatusAudience`]. Answered as a `SendMedia` to
    /// the status address is, and it waits its turn in the same queue.
    /// Sends on to `chat` a message that is kept here, marked as forwarded: `raw` is
    /// its protobuf (it holds the keys of its attachment, which is not uploaded
    /// again), and `text` its words, for one that has no protobuf kept. Answered like
    /// a text: [`Event::Accepted`] (with the protobuf that went out) or [`Event::Rejected`].
    Forward {
        chat: Jid,
        id: MessageId,
        text: Option<String>,
        raw: Option<Vec<u8>>,
    },
    PostStatus {
        id: MessageId,
        media: OutgoingMedia,
        to: Vec<Jid>,
    },
    /// Publish words as a status, on a card of the colour `background` (0xAARRGGBB), for
    /// the people in `to`. With `link`, the address in the words shows its page. Answered
    /// as a `SendText` to the status address is.
    PostStatusText {
        id: MessageId,
        text: String,
        background: u32,
        link: Option<LinkPreview>,
        to: Vec<Jid>,
    },
    /// Take back a status this account published, for the people in `to`: those it was
    /// published for. Answered as [`Command::Revoke`] is.
    RevokeStatus {
        id: MessageId,
        to: Vec<Jid>,
    },
    /// Who the account lets see its status, as the phone last said.
    StatusAudience {
        reply: oneshot::Sender<StatusAudience>,
    },
    /// Bring the file of a message from the server, decrypted, into `into` (a
    /// path that does not exist yet, in a private folder). `raw` is what the
    /// backend left in [`Message::raw`]. It does not wait behind what is being
    /// sent. The answer comes through `reply`; on failure nothing is left at
    /// `into`.
    ///
    /// `of` says which message it is: when the server no longer has the file, the
    /// phone is asked to send it up again, and it needs to know for what.
    Fetch {
        raw: Vec<u8>,
        part: MediaPart,
        into: PathBuf,
        of: FetchOf,
        reply: oneshot::Sender<Result<(), FetchError>>,
    },
    /// Find the phone numbers behind addresses that hide them, from what this device
    /// already knows: the server is not asked. Answered with [`Event::Contacts`], when
    /// there is anything to say.
    ResolveNumbers {
        jids: Vec<Jid>,
    },
    /// Ask the server which of these people are companies, and the name each one's
    /// certificate gives it (what WhatsApp shows next to the check mark). The names
    /// come as [`Event::Contacts`], as the names those companies call themselves.
    NameBusinesses {
        jids: Vec<Jid>,
    },
    /// Ask for the phone's address book again. The names come as [`Event::Contacts`].
    SyncAddressBook,
    /// Bring the small profile picture of a person or a group. `Ok(None)` means there
    /// is none to show (none set, or hidden from this account); `Err` that it could not
    /// be asked now.
    FetchAvatar {
        jid: Jid,
        reply: oneshot::Sender<Result<Option<Vec<u8>>, ()>>,
    },
    /// Give up on a message that was handed over with `SendText` or `SendMedia` and has not
    /// gone out yet: an upload in progress stops. It is answered with [`Event::Rejected`],
    /// unless the server had already taken the message.
    CancelSend {
        id: MessageId,
    },
    /// Change the text of a message this account sent. It does not wait behind what is being
    /// sent. Answered with [`Event::Changes`] when the server took it and with
    /// [`Event::ChangeRefused`] otherwise.
    Edit {
        chat: Jid,
        id: MessageId,
        text: String,
    },
    /// Take back, for everyone, a message this account sent. Answered as [`Command::Edit`] is.
    Revoke {
        chat: Jid,
        id: MessageId,
    },
    /// Take a message out of this account's own copy of the chat, on every device of
    /// the account; the others in the chat keep it. `author` is who wrote it, when it
    /// was not this account, and `sent` when it was sent. Answered as [`Command::Edit`]
    /// is, with [`Change::Removed`](zapspace_model::Change::Removed).
    Remove {
        chat: Jid,
        id: MessageId,
        author: Option<Jid>,
        sent: Timestamp,
    },
    /// Answer a message with an emoji, or, with none, take the answer back. `author` is
    /// who wrote the message, when it was not this account. Answered like an edit: by
    /// [`Event::Changes`] or [`Event::ChangeRefused`].
    React {
        chat: Jid,
        id: MessageId,
        author: Option<Jid>,
        emoji: Option<String>,
    },
    /// Find out whether a phone number (digits only, with the country code) is on WhatsApp,
    /// and under which address: the server knows numbers that are written in more than
    /// one way. `Ok(None)` when it is not; `Err` when the question could not be asked.
    FindNumber {
        phone: String,
        reply: oneshot::Sender<Result<Option<Jid>, ()>>,
    },
    /// Delete a chat on every device of the account, the phone included, with its
    /// attachments. `last` is the newest message known here: the other devices use it to
    /// tell whether something arrived that this one had not seen, in which case they keep
    /// the chat. `reply` hears whether the server took it.
    DeleteChat {
        chat: Jid,
        last: Option<LastMessage>,
        reply: oneshot::Sender<bool>,
    },
    /// Close a group, in one go: when the account is an admin everybody else is taken
    /// out, then the account leaves, and the chat is deleted on every device as
    /// [`Command::DeleteChat`] does. A step that fails stops the ones after it; `reply`
    /// hears how far it went.
    EndGroup {
        chat: Jid,
        last: Option<LastMessage>,
        reply: oneshot::Sender<GroupEnd>,
    },
    /// Ask what the account is set to on WhatsApp. `Err` when the server could not be asked.
    Settings {
        reply: oneshot::Sender<Result<AccountSettings, ()>>,
    },
    /// Change one setting of the account on WhatsApp. `reply` hears whether the server took it.
    ChangeSetting {
        change: SettingChange,
        reply: oneshot::Sender<bool>,
    },
    /// Ask the service for the history of the account's calls, received and placed.
    /// Answered with [`Event::CallLog`], when the service keeps one to ask for; where
    /// the history comes by itself (WhatsApp sends what the phone has), nothing is asked.
    CallLog,
    /// Ask who is in a group, and what it says about itself. `Err` when the server could not be asked. A text sent to
    /// a group with "@" and the digits of a member's address points at that member.
    GroupMembers {
        chat: Jid,
        reply: oneshot::Sender<Result<GroupInfo, ()>>,
    },
    /// Change a group: its name, what it says about itself, who is in it. `reply` hears
    /// whether the service took it. A new name comes as [`Event::GroupNames`] too.
    ChangeGroup {
        chat: Jid,
        change: GroupChange,
        reply: oneshot::Sender<Result<(), GroupRefusal>>,
    },
    /// Ask for what the account itself sells: the catalog of a company's account.
    Catalog {
        reply: oneshot::Sender<Result<Vec<CatalogItem>, CatalogRefusal>>,
    },
    /// Ask what the groups the account is in are called. Answered with
    /// [`Event::GroupNames`], when the server could be asked: one answer for all of them.
    GroupNames,
    /// Pin or mute a chat, on every device of the account: the fields of `meta` that are
    /// set (`pinned`, `muted_until`). When the server takes it, [`Event::Chats`] brings the
    /// same `meta` and `reply` hears `true`; otherwise nothing changes and it hears `false`.
    SetChat {
        meta: ChatMeta,
        reply: oneshot::Sender<bool>,
    },
    /// Make a folder called `name` with `chat` in it (`id` is `None`), or rename the folder
    /// `id`. A service may refuse a folder with nothing in it. When the service takes it,
    /// [`Event::Folders`] brings all the folders again and `reply` hears `true`.
    SaveFolder {
        id: Option<String>,
        name: String,
        chat: Option<Jid>,
        reply: oneshot::Sender<bool>,
    },
    /// Delete a folder. Its chats stay where they are. Answered like [`Command::SaveFolder`].
    DeleteFolder {
        id: String,
        reply: oneshot::Sender<bool>,
    },
    /// Put a chat in a folder, or take it out. Answered like [`Command::SaveFolder`].
    FolderChat {
        id: String,
        chat: Jid,
        inside: bool,
        reply: oneshot::Sender<bool>,
    },
    /// Refuse a call that is ringing, by its id. One that is not ringing any more is
    /// nothing to refuse. [`Event::Call`] says it is over.
    RejectCall {
        id: String,
    },
    /// Answer a voice call that is ringing, with the sound going through `audio`.
    /// [`Event::Call`] tells what becomes of it: [`CallState::Live`] once the two sides
    /// hear each other, [`CallState::Failed`] when it could not be set up.
    /// With `video`, and when the caller offered pictures, they go by it too.
    AnswerCall {
        id: String,
        audio: CallAudio,
        video: Option<CallVideo>,
    },
    /// Call somebody, or everybody of a group when `to` is one (a call of several
    /// people, told about by [`Event::CallPeople`]): voice only, or with pictures when `video` is given. [`Event::Call`]
    /// brings the call's id with [`CallState::Calling`] and `from` set to `to`, then what
    /// becomes of it.
    PlaceCall {
        to: Jid,
        audio: CallAudio,
        video: Option<CallVideo>,
    },
    /// Stop sending the camera's pictures in a call that has them, or send them again.
    /// The other side's pictures keep coming either way.
    CallCamera {
        id: String,
        on: bool,
    },
    /// End a call that was answered or placed here. One that is over is nothing to end.
    HangUp {
        id: String,
    },
    /// Close or open the microphone of a call, and tell the other side.
    MuteCall {
        id: String,
        muted: bool,
    },
    /// Tell the senders that these messages were read, and the account's other
    /// devices that the chat was.
    MarkRead {
        chat: Jid,
        messages: Vec<ReadTarget>,
    },
    /// Tell whoever sent it that the attachment of this message, one to be seen a
    /// single time, was opened here.
    OpenedOnce {
        chat: Jid,
        message: ReadTarget,
    },
    /// Whether this account should look "online" to its contacts. Only the
    /// account the user is looking at does; the others stay quiet so their
    /// phones keep notifying.
    SetPresence {
        online: bool,
    },
    /// What the user typed, or chose, at a step of entering the account: the answer to
    /// a [`zapspace_model::PairingPrompt::Ask`]. What comes of it is told by
    /// [`Event::State`]: first the same step marked `busy`, while the service is asked,
    /// then the next step, the same one with what went wrong, or online.
    Login(LoginInput),
    /// Bring a page of what a chat has from before the message `before` (from its
    /// newest, with `None`), for a service that keeps the history and gives it when
    /// asked. The messages come as [`Event::Messages`] with [`Origin::History`] and are
    /// stored (see [`Committed`]) before `reply` hears whether there may be more.
    History {
        chat: Jid,
        before: Option<MessageId>,
        reply: oneshot::Sender<Result<bool, ()>>,
    },
    /// The user is writing in a chat, right now. Said again every few seconds while
    /// they are; the service forgets it by itself.
    Typing {
        chat: Jid,
    },
    /// Find who or what answers by a name chosen on the service ("@name": a person, a
    /// program, a group, a channel). `Ok(None)` when nobody does; `Err` when the
    /// question could not be asked. `reply` hears what was found as the chat it is,
    /// with its name and what kind of thing it is, so that it exists before anybody
    /// is told it was found.
    FindHandle {
        handle: String,
        reply: oneshot::Sender<Result<Option<ChatMeta>, ()>>,
    },
    /// Join a channel or a group the account is only looking at. `reply` hears whether
    /// the service took it; [`Event::Chats`] brings the chat's new flags.
    Join {
        chat: Jid,
        reply: oneshot::Sender<bool>,
    },
    /// Press a button under a message of a program: `data` is what the button holds
    /// (see `zapspace_model::ButtonAction::Callback`).
    PressButton {
        chat: Jid,
        id: MessageId,
        data: Vec<u8>,
        reply: oneshot::Sender<Result<ButtonAnswer, ()>>,
    },
    /// The commands a program says it takes, for the list shown when "/" is typed.
    BotCommands {
        chat: Jid,
        reply: oneshot::Sender<Result<Vec<BotCommand>, ()>>,
    },
    /// What the service makes of the first web address in `text`, for the services that
    /// make the page themselves: asked while the text is being written, to show what
    /// will go with it. `None` when it makes nothing of it.
    LinkPage {
        text: String,
        reply: oneshot::Sender<Option<LinkPreview>>,
    },
    /// The picture of the page of a message's address, where the service keeps it apart
    /// from the message: a small JPEG. `raw` is what was kept of the message.
    LinkPicture {
        raw: Vec<u8>,
        reply: oneshot::Sender<Option<Vec<u8>>>,
    },
    /// The sponsored messages the service wants shown in a channel, now. They are not
    /// kept: they are asked for each time the channel is opened.
    Sponsored {
        chat: Jid,
        reply: oneshot::Sender<Result<Vec<Sponsored>, ()>>,
    },
    /// A sponsored message was on screen.
    SponsoredSeen {
        chat: Jid,
        token: Vec<u8>,
    },
    /// A sponsored message was clicked.
    SponsoredClicked {
        chat: Jid,
        token: Vec<u8>,
    },
    /// Unlink this device from the phone, then stop.
    Logout,
    /// Disconnect cleanly and stop.
    Shutdown,
}

impl Command {
    /// Answers, as a service that has none of it, a command only some services take:
    /// the step-by-step login, the history on demand, the programs and the channels.
    /// Whoever waits for an answer hears that there is none. Any other command is
    /// dropped: this is only for the ones matched by [`Command::is_for_some_services`].
    pub fn not_here(self) {
        match self {
            Self::History { reply, .. } => {
                let _ = reply.send(Err(()));
            }
            Self::FindHandle { reply, .. } => {
                let _ = reply.send(Err(()));
            }
            Self::Join { reply, .. } => {
                let _ = reply.send(false);
            }
            Self::PressButton { reply, .. } => {
                let _ = reply.send(Err(()));
            }
            Self::BotCommands { reply, .. } => {
                let _ = reply.send(Err(()));
            }
            Self::Sponsored { reply, .. } => {
                let _ = reply.send(Ok(Vec::new()));
            }
            Self::LinkPage { reply, .. } => {
                let _ = reply.send(None);
            }
            Self::LinkPicture { reply, .. } => {
                let _ = reply.send(None);
            }
            _ => {}
        }
    }

    /// Whether this is one of the commands [`Command::not_here`] answers.
    pub fn is_for_some_services(&self) -> bool {
        matches!(
            self,
            Self::Login(_)
                | Self::History { .. }
                | Self::Typing { .. }
                | Self::FindHandle { .. }
                | Self::Join { .. }
                | Self::PressButton { .. }
                | Self::BotCommands { .. }
                | Self::LinkPage { .. }
                | Self::LinkPicture { .. }
                | Self::Sponsored { .. }
                | Self::SponsoredSeen { .. }
                | Self::SponsoredClicked { .. }
        )
    }
}

/// What a program answers when one of its buttons is pressed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ButtonAnswer {
    /// Words to show for a moment; nothing when the program only changed the message.
    pub text: Option<String>,
    /// The words are to be shown in a box that has to be closed, not in passing.
    pub alert: bool,
    /// An address to open.
    pub url: Option<String>,
}

impl fmt::Debug for ButtonAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ButtonAnswer").field("alert", &self.alert).finish_non_exhaustive()
    }
}

/// One command of a program: the word after "/", and what it says it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotCommand {
    pub command: String,
    pub description: String,
}

/// A sponsored message of a channel, as the service wants it shown.
#[derive(Clone, PartialEq, Eq)]
pub struct Sponsored {
    /// What the service knows it by: it goes back with [`Command::SponsoredSeen`] and
    /// [`Command::SponsoredClicked`].
    pub token: Vec<u8>,
    pub title: String,
    pub text: String,
    pub spans: Vec<Span>,
    /// Where a click goes.
    pub url: String,
    /// The words of its button.
    pub button: String,
    /// The service calls it a recommendation, not an ad.
    pub recommended: bool,
    /// Who pays for it, when the service says.
    pub sponsor: Option<String>,
}

impl fmt::Debug for Sponsored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sponsored").field("recommended", &self.recommended).finish_non_exhaustive()
    }
}

/// The message a file belongs to.
#[derive(Clone, Debug)]
pub struct FetchOf {
    pub chat: Jid,
    pub id: MessageId,
    pub sender: Jid,
    pub from_me: bool,
    /// Whether the phone may be asked to send up again a file the servers no longer
    /// have. For what the user asked to open; not for what is brought unasked.
    pub ask_phone: bool,
}

/// Where a call's sound comes from and goes to: frames of one channel at
/// [`CALL_RATE`] samples a second, [`CALL_FRAME`] samples each.
#[derive(Clone)]
pub struct CallAudio {
    /// What the microphone hears.
    pub mic: async_channel::Receiver<Vec<i16>>,
    /// What the other side says, to be played.
    pub speaker: async_channel::Sender<Vec<i16>>,
}

/// Where a call's pictures come from and go to. They travel encoded, as H.264 or, for
/// the services whose apps may have no H.264, VP8: this crate neither opens a camera nor
/// draws anything.
#[derive(Clone)]
pub struct CallVideo {
    /// What the camera sees: one whole encoded picture at a time, up to thirty a second.
    pub camera: async_channel::Receiver<CameraUnit>,
    /// What the other side shows, to be decoded and drawn.
    pub screen: async_channel::Sender<VideoUnit>,
    /// Told when the other side needs a picture that stands alone from the camera.
    pub refresh: async_channel::Sender<()>,
    /// Hears when the decoder here lost its way and needs one from the other side.
    pub ask: async_channel::Receiver<()>,
    /// What the camera can encode and the screen decode. H.264 always, first.
    pub formats: Vec<VideoFormat>,
    /// Asks the camera to encode in another of its `formats` (it starts in H.264). A
    /// backend that only speaks H.264 never uses it.
    pub encode_as: async_channel::Sender<VideoFormat>,
}

/// How a call's pictures are encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VideoFormat {
    /// Annex-B access units; a picture that stands alone carries its parameter sets.
    #[default]
    H264,
    /// One VP8 frame each.
    Vp8,
}

impl fmt::Debug for CallVideo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallVideo").finish_non_exhaustive()
    }
}

/// One encoded picture of the camera.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraUnit {
    /// An Annex-B access unit (a picture that stands alone carries its parameter sets),
    /// or a VP8 frame: `format` says which.
    pub data: Vec<u8>,
    pub format: VideoFormat,
    /// When it was taken, on a clock of 90 000 ticks a second that wraps around. The
    /// other side shows the pictures by it, so it has to be the camera's own time: the
    /// camera does not keep an even pace.
    pub stamp: u32,
}

/// One encoded picture of the other side of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoUnit {
    /// An Annex-B access unit or a VP8 frame: `format` says which.
    pub data: Vec<u8>,
    pub format: VideoFormat,
    /// It stands alone: a decoder can start from it.
    pub whole: bool,
    /// Quarter turns clockwise the picture needs to be upright, 0 to 3.
    pub turns: u8,
    /// Whose picture it is, in a call of several people: the address the call knows that
    /// person by ([`CallPerson::wire`]). `None` in a call of two.
    pub from: Option<Jid>,
}

/// Somebody in a call of several people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallPerson {
    /// Who it is, as the chats know them.
    pub who: Jid,
    /// The address the call itself knows them by: what [`VideoUnit::from`] says.
    pub wire: Jid,
    /// In the call now; otherwise still being rung, or gone.
    pub there: bool,
}

/// Samples a second in a call's sound.
pub const CALL_RATE: u32 = 16_000;
/// Samples in one frame of a call's sound: 60 ms.
pub const CALL_FRAME: usize = 960;

impl fmt::Debug for CallAudio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallAudio").finish_non_exhaustive()
    }
}

/// A call of the account, as it rings, goes on and stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallNotice {
    /// The call's own id: the same while it rings and when it stops.
    pub id: String,
    pub from: Jid,
    pub video: bool,
    pub group: bool,
    pub state: CallState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    /// It is ringing now.
    Ringing,
    /// It rang and nobody answered.
    Missed,
    /// It stopped: answered or refused somewhere, the caller gave up, or somebody hung up.
    Over,
    /// A call placed here is ringing on the other side.
    Calling,
    /// The two sides are connected: the sound flows.
    Live,
    /// A call answered or placed here could not be set up, or its connection was lost.
    Failed,
}

/// What a backend tells the app.
#[derive(Debug)]
pub enum Event {
    /// The connection moved to a new state.
    State(LinkState),
    /// Facts about the account itself, as they become known.
    Profile(Profile),
    /// Messages, in the order they must be stored. When `committed` is there,
    /// the backend is waiting for the app to say they are stored (see
    /// [`Committed`]).
    Messages { origin: Origin, messages: Vec<Message>, committed: Option<Committed> },
    /// Chat names, pins, mutes and unread counts.
    Chats(Vec<ChatMeta>),
    /// Every folder of the account, in the order the service keeps them: what was kept
    /// before is replaced.
    Folders(Vec<Folder>),
    /// Somebody is calling, or a call of this device got somewhere: it rings there, the
    /// two sides are connected, it is over. The sound goes by [`CallAudio`], not by here.
    Call(CallNotice),
    /// Who is in a call of several people answered or placed here, whenever that changes.
    /// The account itself is not in the list.
    CallPeople { id: String, people: Vec<CallPerson> },
    /// Calls of the account's history, received and placed, here or on another device:
    /// some or all of them, newest or oldest first. A call told again replaces what was
    /// told of it.
    CallLog(Vec<zapspace_model::CallRecord>),
    /// Delivery or read receipts for messages we sent.
    /// `by` is whose device or eyes they reached, when that is told, and `at` when.
    Receipt { chat: Jid, ids: Vec<MessageId>, status: DeliveryStatus, by: Option<Jid>, at: Timestamp },
    /// The server accepted an outgoing message. `raw` is the backend's own
    /// record of what it sent, when that is worth keeping (for an attachment,
    /// the keys to download it again): it is stored as [`Message::raw`] is.
    ///
    /// `server_id` is the id the service gave the message, for a service that numbers
    /// the messages itself: from here on the message is known by it, in everything the
    /// backend says and hears. `None` when the id it was sent under is the one it keeps.
    Accepted { chat: Jid, id: MessageId, timestamp: Timestamp, raw: Option<Vec<u8>>, server_id: Option<MessageId> },
    /// An outgoing message could not be sent.
    Rejected { chat: Jid, id: MessageId },
    /// An outgoing message could not be sent, for a reason worth telling the user: the
    /// service refuses it and trying again will not help. It counts as an
    /// [`Event::Rejected`] too.
    Refused { chat: Jid, id: MessageId, reason: SendRefusal },
    /// How much of an attachment has gone up, 0 to 100. Told as it changes; a slow
    /// listener misses some.
    Progress { chat: Jid, id: MessageId, percent: u8 },
    /// What authors did to messages that already exist: new words, or taking them back.
    /// Also how the backend says that a [`Command::Edit`] or [`Command::Revoke`] went
    /// through. `committed` works as in [`Event::Messages`].
    Changes { changes: Vec<MessageChange>, committed: Option<Committed> },
    /// A [`Command::Edit`] or [`Command::Revoke`] did not go through: the message is as it was.
    ChangeRefused { chat: Jid, id: MessageId },
    /// Who people are: names from the address book, the names they gave themselves,
    /// and the phone numbers behind addresses that hide them.
    Contacts(Vec<ContactInfo>),
    /// What groups are called: every group the account is in, after
    /// [`Command::GroupNames`], or one that was just given another name. A group that
    /// has no chat yet is not given one by this.
    GroupNames(Vec<(Jid, String)>),
    /// Every community the account has groups in, after [`Command::GroupNames`]: what was
    /// kept before is replaced.
    Communities(Vec<zapspace_model::Community>),
    /// A person's or a group's profile picture is no longer the one that was fetched.
    AvatarChanged(Jid),
    /// History sync progress, 0 to 100.
    HistoryProgress(u8),
    /// The other side read what this account sent to a chat, up to this message and
    /// everything before it: how a service that numbers the messages of a chat tells it.
    ReadThrough { chat: Jid, through: MessageId },
    /// These messages are no more, whoever deleted them: the service says so, and is
    /// obeyed. `chat` is `None` when it does not say where they were.
    Gone { chat: Option<Jid>, ids: Vec<MessageId>, committed: Option<Committed> },
    /// Somebody is writing in a chat, right now: `who` in a group, with the name they
    /// go by when it is known. It holds for a few seconds, or until their message comes.
    Typing { chat: Jid, who: Option<Jid>, name: Option<String> },
    /// Chats not worth showing: one with an account that was deleted, or with nothing in it
    /// but the notice that somebody joined the service. They go from here, with what was
    /// kept of them; nothing is asked of the service, where they stay.
    Unwanted(Vec<Jid>),
    /// What the phone says of one of the stickers the account keeps as favourites there:
    /// it is one now, or it stopped being one.
    FavoriteSticker(FavoriteSticker),
}

/// A sticker the account keeps, or kept, as a favourite on the phone.
#[derive(Clone, PartialEq, Eq)]
pub struct FavoriteSticker {
    /// The name the service knows the sticker by: the same for the same file, whoever has it.
    pub hash: String,
    /// The file, as it was downloaded, when the sticker is a favourite; `None` when it
    /// stopped being one.
    pub file: Option<Vec<u8>>,
}

impl fmt::Debug for FavoriteSticker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FavoriteSticker").field("bytes", &self.file.as_ref().map(Vec::len)).finish_non_exhaustive()
    }
}

/// Why a service refuses to take a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendRefusal {
    /// The file is bigger than the service takes.
    TooLarge,
    /// The service does not carry this kind of message, or not for this account.
    NotAllowed,
    /// It did not go out this time: the connection fell on the way, or the service did not
    /// take it. Nothing says it never will, so it is kept, to be tried again when asked.
    Failed,
}

/// The app's answer about a batch of messages: "they are stored".
///
/// WhatsApp lets a client tell it that a message arrived, and from then on the
/// server forgets it. The real backend therefore waits to do that until the app
/// has stored the message, so a message the app fails to store (a crash, a full
/// disk) is sent again at the next connection instead of being lost.
///
/// The app calls [`Committed::confirm`] after the messages are safely in the
/// archive. Dropping it without confirming means they are not.
#[derive(Debug)]
pub struct Committed(oneshot::Sender<()>);

impl Committed {
    /// A promise to hand to the app, and the end the backend waits on. The
    /// receiver completes with `Ok` when the app confirmed and with `Err` when
    /// it dropped the promise.
    pub fn channel() -> (Self, oneshot::Receiver<()>) {
        let (sender, receiver) = oneshot::channel();
        (Self(sender), receiver)
    }

    pub fn confirm(self) {
        let _ = self.0.send(());
    }
}

/// Facts about the account, with `None` meaning "not told".
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Profile {
    /// Digits only.
    pub phone: Option<String>,
    pub push_name: Option<String>,
    pub business: Option<bool>,
    /// The address the account itself writes under, for a service where it is not
    /// made of the phone number.
    pub address: Option<Jid>,
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile").field("business", &self.business).finish_non_exhaustive()
    }
}

/// One running connection attempt.
///
/// The backend owns `task`. When the task ends without having been asked to
/// ([`Command::Shutdown`] or [`Command::Logout`]), the app treats it as a crash
/// and restarts the account with a back-off.
pub struct Session {
    pub commands: mpsc::Sender<Command>,
    pub events: mpsc::Receiver<Event>,
    pub task: JoinHandle<()>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

/// Something that can connect accounts to a messaging service.
///
/// `start` is synchronous and returns at once: the connection is made by the
/// task it spawns, and progress is reported through the session's events. That
/// keeps the trait usable as `Arc<dyn Backend>` without async-trait machinery.
/// It must be called from inside a Tokio runtime.
pub trait Backend: Send + Sync + 'static {
    fn start(&self, context: AccountContext) -> Session;
}
