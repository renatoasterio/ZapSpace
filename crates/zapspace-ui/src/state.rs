//! What the window knows, with no drawing in it.
//!
//! The [`Model`] is the whole screen as data: one [`AccountTab`] per account
//! (its chat list, the chat it remembers, what the user was typing), what the
//! chat list shows ([`Scope`]: every account at once, or one), and the
//! [`Thread`] of the conversation on screen. It reads the archives directly and
//! acts through the engine's non-blocking calls, exactly as the engine's
//! contract describes; the drawing code only looks at it and calls its methods.
//!
//! Engine events carry identifiers and no text. They only mark things stale;
//! [`Model::refresh`] then re-reads each stale thing once per frame, so a burst
//! of a hundred events costs one read.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zapspace_core::{AccountHandle, Event, Focus, FolderChange, Problem, StatusReach, Workspace};
use zapspace_editor::Fonts;
use zapspace_media::Cancel;
use zapspace_model::{
    AccountId, AccountProfile, Button, ButtonAction, Capabilities, Channel, Chat, ChatFilter, ChatFlags, Cursor,
    DeliveryStatus, Folder, Jid, LinkPreview, LinkState, MediaPart, Message, MessageId, Quote, Rgb, StoredMessage,
    Timestamp, Unread,
};
use zapspace_wa::{AccountSettings, SettingChange};

use crate::attach::{self, Attach, Dispatch, FromLibrary, MAX_ITEMS, Shelf, Source, Target, Task};
use crate::desk::{Alert, Counts};
use crate::faces::Faces;
use crate::format::{self, Clock};
use crate::haul::{Haul, Wanted};
use crate::open::{MediaKey, Next, Opened, SaveAsk, Want};
use crate::record::Recording;
use crate::service::{self, Older, Place, Pressing, Service};
use crate::thread::{Change, Thread};

mod draft_link;
pub use draft_link::to_open;

/// Chats read per account. The archive caps it at 5,000; a list that long is
/// searched, not scrolled.
const CHAT_LIMIT: usize = 1_000;
/// Messages read when a conversation opens or refreshes.
const NEWEST_PAGE: usize = 150;
/// Messages added each time the user scrolls back to the start of what is loaded.
const OLDER_PAGE: usize = 100;
/// How many messages a search inside a chat finds at most: the newest ones.
const FIND_MOST: usize = 200;
/// How much history is read at a time on the way back to a message that was found.
const FIND_PAGE: usize = 500;

/// The search inside the open chat: what was typed and the messages that have it.
#[derive(Default)]
pub struct Find {
    pub query: String,
    /// When each message found was written and its number in the archive, newest first.
    hits: Vec<(Timestamp, i64)>,
    /// Which of them is on show.
    at: usize,
}

impl Find {
    pub fn count(&self) -> usize {
        self.hits.len()
    }

    /// The place of the hit on show among the hits, from one.
    pub fn place(&self) -> usize {
        self.at + 1
    }

    /// There may be more than was found: only the newest are kept.
    pub fn full(&self) -> bool {
        self.hits.len() >= FIND_MOST
    }

    /// The archive's number of the message on show.
    pub fn seq(&self) -> Option<i64> {
        self.hits.get(self.at).map(|hit| hit.1)
    }
}
/// The least time between two reads of one account's chats while events keep
/// marking them stale. A history sync does that hundreds of times a second.
const CHATS_MIN_INTERVAL: Duration = Duration::from_millis(150);
/// How soon to look again for an account the workspace has not finished opening.
const RESYNC_RETRY: Duration = Duration::from_millis(50);
/// How long the typing of a status rests before the page of its address is asked for:
/// an address half typed is not one to go knocking at.
const PAGE_REST: Duration = Duration::from_millis(900);
/// The most characters WhatsApp takes in a status of words.
pub const STATUS_TEXT_MAX: usize = 700;
/// How many avatar colours the theme has.
pub const AVATAR_COLORS: usize = 8;

/// What reaches the window from outside: the engine's events, and notes from
/// background work that failed.
pub enum Msg {
    Event(Event),
    /// A receiver fell behind and lost events: anything may have changed.
    Resync,
    /// Something the user should read, in a line.
    Notice(String),
    /// The user chose these files in the system's file dialog (none if they gave up).
    Picked {
        target: Target,
        paths: Vec<PathBuf>,
        /// The pictures among them are to become stickers.
        stickers: bool,
    },
    /// The background worker finished something to do with attachments.
    Attach(attach::Done),
    /// The user chose the audio a sticker plays (or gave up).
    PickedSound {
        item: u64,
        path: Option<PathBuf>,
    },
    /// The system's window for saving a file closed: where the copy is, `None` when the
    /// user gave up, or what to tell them when it could not be made.
    SavedAs(Result<Option<PathBuf>, String>),
    /// The system's window for choosing a folder closed: the one several files are to be
    /// saved in, `None` when the user gave up, or what to tell them.
    FolderChosen(Result<Option<PathBuf>, String>),
    /// The page of an address in the status being written, or `None` when it has none
    /// that could be shown.
    LinkPreview {
        serial: u64,
        preview: Option<LinkPreview>,
    },
    /// The bringing of the speech model ended (see [`crate::speech`]).
    Speech(Result<(), crate::speech::Stopped>),
}

/// Whose chats the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The chats of every account in one list, the most recent on top.
    All,
    /// The chats of the account at this position in [`Model::tabs`].
    Account(usize),
}

/// What the list is narrowed to, besides the search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    #[default]
    Everything,
    Unread,
    Groups,
    /// The groups that belong to a community, each community's together.
    Communities,
}

/// One line of the list: a chat of one of the accounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Position in [`Model::tabs`].
    pub tab: usize,
    /// Position in that tab's `chats`.
    pub row: usize,
}

/// A chat as the list draws it, with its texts built once.
pub struct ChatRow {
    pub chat: Chat,
    pub title: String,
    pub preview: String,
    pub stamp: String,
    pub initials: String,
    pub tint: usize,
}

impl ChatRow {
    fn new(chat: Chat, clock: &Clock, now: Timestamp) -> Self {
        let title = format::chat_title(&chat);
        Self {
            preview: format::chat_preview(&chat),
            stamp: clock.list_stamp(chat.last_timestamp, now),
            initials: format::initials(&title),
            tint: format::tint_index(&chat.jid, AVATAR_COLORS),
            title,
            chat,
        }
    }
}

/// One account as the window knows it.
pub struct AccountTab {
    pub handle: AccountHandle,
    pub profile: AccountProfile,
    pub link: LinkState,
    /// When `link` became what it is: a wait the service asks for is counted from here.
    pub link_since: Instant,
    pub unread: Unread,
    /// How far the first history sync is, while it runs.
    pub history: Option<u8>,
    pub problem: Option<Problem>,
    pub chats: Vec<ChatRow>,
    chats_stale: bool,
    /// When `chats` was last read.
    loaded_at: Option<Instant>,
    /// The chat this account shows, remembered while the user looks at something else.
    pub selected: Option<Jid>,
    /// What the user typed and did not send, per chat, so that nothing is lost
    /// by changing chat or account.
    pub drafts: HashMap<Jid, String>,
    /// The pages of the web addresses in them, and in the messages on screen.
    links: draft_link::Links,
    /// Who is in the groups the user wrote "@" in, as the server told it.
    members: HashMap<Jid, Vec<Person>>,
    /// When each of those groups was last asked about.
    members_asked: HashMap<Jid, Instant>,
    /// What the groups are, for the window that tells of them, as the server told it.
    groups: HashMap<Jid, GroupSheet>,
    /// The group a change was asked of, until the service answers.
    group_busy: Option<Jid>,
    /// The groups where only who runs them may write, and this account does not.
    hushed: std::collections::HashSet<Jid>,
    /// The people chosen from the list while writing, per chat: what is sent is "@" and
    /// the digits of their address, not the name on screen.
    pointing: HashMap<Jid, Vec<Person>>,
    /// What the account is set to on WhatsApp, as the server last told it.
    pub settings: Option<AccountSettings>,
    pub settings_state: SettingsState,
    /// What the account sells, as the service last told it, when it is a company's.
    pub catalog: Vec<zapspace_wa::CatalogItem>,
    pub catalog_state: CatalogState,
    /// The folders the account sorts its chats into, as the service last told them.
    pub folders: Vec<Folder>,
    /// The communities the account has groups in, as the service last told them.
    pub communities: Vec<zapspace_model::Community>,
    /// The history of calls, newest first, while the window that shows it is open.
    pub calls: Option<Vec<CallRow>>,
}

/// A call of the history, as the window of calls lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRow {
    pub call: zapspace_model::CallRecord,
    /// Who it was with: the name of their chat, what is known of them, or the number.
    pub name: String,
    /// What is said under the name: which way, how it ended, when, how long.
    pub line: String,
    /// It came and was not answered.
    pub missed: bool,
    pub initials: String,
    pub tint: usize,
}

/// Somebody an account blocked, as the list of the blocked shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedPerson {
    /// The address the server lists them by; unblocking takes it.
    pub jid: Jid,
    /// The address their picture is asked by.
    pub face: Jid,
    pub name: String,
    /// Their number, when the name is not it.
    pub number: Option<String>,
    pub initials: String,
    pub tint: usize,
}

/// The most calls the window of calls shows: the newest.
const CALLS_SHOWN: usize = 300;

/// How much is known of what an account sells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CatalogState {
    /// Nobody asked yet.
    #[default]
    Unasked,
    Asking,
    Known,
    /// It could not be read, and why.
    Refused(zapspace_wa::CatalogRefusal),
}

/// How much is known of what an account is set to on WhatsApp.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsState {
    /// Nobody asked yet.
    #[default]
    Unasked,
    /// The server was asked, or told to change something, and has not answered.
    Asking,
    Known,
    /// The server could not be asked: the account is not connected.
    Unreachable,
}

/// A group, as the window that tells of it shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupSheet {
    /// What the group says about itself.
    pub description: Option<String>,
    /// Everybody in it: this account first, then who runs it, then the others by name.
    pub people: Vec<GroupPerson>,
    /// This account runs the group: it may take people out.
    pub admin: bool,
    /// This account may change the name and what the group says about itself.
    pub may_edit: bool,
    /// This account may put people in.
    pub may_add: bool,
}

/// Somebody of a group, as the window that tells of it lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupPerson {
    /// The address the group knows them by.
    pub jid: Jid,
    /// The best name known: from the address book, the one they gave themselves, the number.
    pub name: String,
    /// The number, written to be read, when the name is not it.
    pub number: Option<String>,
    /// The digits of the number, when the group tells it.
    pub phone: Option<String>,
    pub admin: bool,
    /// It is this account.
    pub own: bool,
    pub initials: String,
    pub tint: usize,
}

/// Somebody who can be put in a group: a person the account has a chat with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invitable {
    pub jid: Jid,
    pub name: String,
    pub number: Option<String>,
    pub initials: String,
    pub tint: usize,
}

/// Somebody of a group who can be pointed at with "@".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// The digits of the address the group knows them by.
    pub digits: String,
}

/// Who a message sent from here reached, as the sheet about it shows.
pub struct ReachedInfo {
    pub group: bool,
    /// When it was sent, in full.
    pub sent: String,
    pub people: Vec<ReachedLine>,
}

/// One person a message reached: the best name known, and when, in full.
pub struct ReachedLine {
    pub name: String,
    pub delivered: Option<String>,
    pub read: Option<String>,
    pub played: Option<String>,
}

/// Somebody whose contact card can be sent: a name and the digits of a phone number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    pub phone: String,
}

/// A group whose members could not be told is asked about again after this long.
const MEMBERS_AGAIN: Duration = Duration::from_secs(30);
/// Who is in a group, and who may write in it, is asked about again after this long.
const MEMBERS_STALE: Duration = Duration::from_secs(600);

impl AccountTab {
    /// The community a group belongs to, and the group as the community lists it.
    pub fn community_of(&self, jid: &Jid) -> Option<(&zapspace_model::Community, &zapspace_model::CommunityGroup)> {
        if !jid.is_group() {
            return None;
        }
        self.communities
            .iter()
            .find_map(|community| Some((community, community.groups.iter().find(|group| group.jid == *jid)?)))
    }

    /// Takes the state the engine tells, and notes when it changed.
    fn set_link(&mut self, state: LinkState) {
        if self.link != state {
            self.link = state;
            self.link_since = Instant::now();
        }
    }

    fn new(handle: AccountHandle) -> Self {
        let folders = handle.folders();
        let communities = handle.communities();
        Self {
            communities,
            profile: handle.profile(),
            link: handle.link_state(),
            link_since: Instant::now(),
            unread: handle.unread(),
            handle,
            history: None,
            problem: None,
            chats: Vec::new(),
            chats_stale: true,
            loaded_at: None,
            selected: None,
            drafts: HashMap::new(),
            links: draft_link::Links::default(),
            members: HashMap::new(),
            members_asked: HashMap::new(),
            groups: HashMap::new(),
            group_busy: None,
            hushed: std::collections::HashSet::new(),
            pointing: HashMap::new(),
            settings: None,
            settings_state: SettingsState::Unasked,
            catalog: Vec::new(),
            catalog_state: CatalogState::Unasked,
            folders,
            calls: None,
        }
    }

    fn reload_chats(&mut self, clock: &Clock, now: Timestamp) -> Result<(), String> {
        self.loaded_at = Some(Instant::now());
        let chats = self
            .handle
            .archive()
            .chats(ChatFilter::default(), CHAT_LIMIT)
            .map_err(|error| format!("Não foi possível ler as conversas: {error}"))?;
        let (archive, own) = (self.handle.archive().clone(), self.profile.phone.clone());
        self.chats = chats
            .into_iter()
            .map(|mut chat| {
                // The line under a group's name tells who was pointed at by name, as the conversation does.
                if let Some(named) = chat.last_text.as_deref().and_then(|text| {
                    format::name_mentions(text, |digits| mentioned(&archive, own.as_deref(), digits)).text
                }) {
                    chat.last_text = Some(named);
                }
                // And leaves out the signs that dress the words, where they travel in them.
                if !chat.jid.is_telegram()
                    && let Some(plain) = chat.last_text.as_deref().and_then(format::without_signs)
                {
                    chat.last_text = Some(plain);
                }
                ChatRow::new(chat, clock, now)
            })
            .collect();
        gather_topics(&mut self.chats, clock, now);
        self.chats_stale = false;
        Ok(())
    }

    fn unread_in(&self, jid: &Jid) -> u32 {
        self.chats.iter().find(|row| &row.chat.jid == jid).map_or(0, |row| row.chat.unread)
    }
}

/// A group with topics stands in the list for all of them: as new as its newest topic, with
/// that topic's last message under its name, and what is unread in all of them.
fn gather_topics(rows: &mut [ChatRow], clock: &Clock, now: Timestamp) {
    let mut gathered = false;
    for index in 0..rows.len() {
        let group = &rows[index].chat;
        if !group.flags.has(ChatFlags::FORUM) || group.jid.is_topic() {
            continue;
        }
        let jid = group.jid.clone();
        let topics: Vec<&ChatRow> = rows.iter().filter(|row| row.chat.jid.forum().as_ref() == Some(&jid)).collect();
        let Some(newest) = topics.iter().max_by_key(|row| row.chat.last_timestamp) else { continue };
        let unread = topics.iter().map(|row| row.chat.unread).sum();
        let (last, preview) = (newest.chat.last_timestamp, newest.preview.clone());
        let preview = if preview.is_empty() { newest.title.clone() } else { format!("{}: {preview}", newest.title) };
        let row = &mut rows[index];
        row.chat.unread = unread;
        row.chat.last_timestamp = row.chat.last_timestamp.max(last);
        row.preview = preview;
        row.stamp = clock.list_stamp(row.chat.last_timestamp, now);
        gathered = true;
    }
    if gathered {
        rows.sort_by(|a, b| b.chat.pinned.cmp(&a.chat.pinned).then(b.chat.last_timestamp.cmp(&a.chat.last_timestamp)));
    }
}

/// One fetched picture of a status post, by account and message; `None` when it could not be had.
pub type StoryPicture = ((AccountId, MessageId), Option<std::sync::Arc<eframe::egui::ColorImage>>);

/// What one person posted as their status in the last day.
pub struct Story {
    pub account: AccountId,
    pub sender: Jid,
    /// "Meu status" for what this account posted.
    pub name: String,
    pub initials: String,
    pub tint: usize,
    /// Oldest first.
    pub items: Vec<StoredMessage>,
}

/// A status of words being written.
pub struct StatusDraft {
    pub account: AccountId,
    pub text: String,
    /// The page of the first address in the words.
    pub page: Page,
    /// The address whose page the user chose not to show.
    dropped: Option<String>,
    /// Which asking for a page is the latest: answers to older ones are let go.
    serial: u64,
    /// Stops the asking that is under way.
    cancel: Cancel,
}

/// The page of the address in a status being written.
#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    None,
    /// The address just appeared: its page is asked for when the typing rests.
    Resting {
        shown: String,
        since: Instant,
    },
    Fetching {
        shown: String,
    },
    Ready(LinkPreview),
    /// The address has no page that could be shown.
    Missing {
        shown: String,
    },
}

impl Page {
    /// The address, as it is written in the words.
    fn shown(&self) -> Option<&str> {
        match self {
            Page::None => None,
            Page::Resting { shown, .. } | Page::Fetching { shown } | Page::Missing { shown } => Some(shown),
            Page::Ready(preview) => Some(&preview.url),
        }
    }
}

/// A page to bring from the web, for the status being written.
pub struct LinkAsk {
    pub serial: u64,
    /// Where to ask.
    pub address: String,
    /// A private folder for what is on its way.
    pub work: PathBuf,
    pub cancel: Cancel,
}

/// The status on show: whose, and which of their posts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watching {
    pub story: usize,
    pub item: usize,
}

/// An account whose files could not be opened: it is not running, and stays on the rail,
/// marked, so that it does not go missing without a word.
pub struct BrokenAccount {
    pub id: AccountId,
    pub label: String,
    pub color: zapspace_model::Rgb,
    /// Why it did not open, for the user.
    pub why: String,
}

/// What to tell the user of an account that did not open, from what the engine said of it.
fn broken_text(reason: &str) -> String {
    if reason.contains("uses schema") {
        "As conversas desta conta foram gravadas por uma versão mais nova do ZapSpace, e esta versão não sabe \
         lê-las. Atualize o ZapSpace para voltar a usar a conta."
            .to_owned()
    } else {
        format!("Os arquivos desta conta não puderam ser abertos ({reason}).")
    }
}

/// The sound of a message that plays on after its chat left the screen.
pub struct SoundElsewhere {
    pub account: AccountId,
    pub chat: Jid,
    /// Whose chat it is of, by the best name known.
    pub name: String,
    /// How far it is, from 0 to 1.
    pub done: f32,
}

/// What a call is, in words: "Ligação de voz", "Ligação de vídeo em grupo".
pub fn call_kind(video: bool, group: bool) -> &'static str {
    match (video, group) {
        (true, true) => "Ligação de vídeo em grupo",
        (true, false) => "Ligação de vídeo",
        (false, true) => "Ligação de voz em grupo",
        (false, false) => "Ligação de voz",
    }
}

/// A call that is ringing on one of the accounts.
pub struct Ringing {
    pub account: AccountId,
    pub id: String,
    /// Who is calling, by the best name known.
    pub name: String,
    pub video: bool,
    pub group: bool,
    /// Silenced here: it shows, and no longer rings.
    pub hushed: bool,
    since: std::time::Instant,
}

/// How far a call answered or placed here has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TalkStage {
    /// Answered here; the two sides are still being connected.
    Connecting,
    /// Placed here; it rings on the other side.
    Calling,
    /// The two sides hear each other, since then.
    Live(std::time::Instant),
}

/// Somebody of a call of several people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TalkPerson {
    /// The address the call's pictures name them by.
    pub wire: Jid,
    /// The best name known.
    pub name: String,
    /// In the call now; otherwise still being rung, or gone.
    pub there: bool,
}

/// A call to a whole group, waiting for the user to say that it is meant: it rings for
/// everybody in the group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupCallAsked {
    pub tab: usize,
    pub chat: Jid,
    pub name: String,
    pub video: bool,
}

/// What went out can still be taken back for everyone for a while: WhatsApp's own limit,
/// kept a little short.
pub const CAN_REVOKE_MS: i64 = 47 * 60 * 60 * 1000;
/// The most messages taken back in one go: each is its own message to the server.
pub const REVOKE_MOST: usize = 50;

/// Said when the system's window for saving is asked for while it is open.
const SAVE_WINDOW_OPEN: &str = "A janela de salvar já está aberta: termine ou cancele nela primeiro.";

/// Whether a message can be picked along with others, to be sent on, saved or erased: it
/// reached the server and is still a message. What is to be seen a single time is never
/// sent on, so it is not picked either.
pub fn can_pick(message: &Message) -> bool {
    use zapspace_model::MessageKind::{Revoked, System};
    let there = !message.from_me || !matches!(message.status, DeliveryStatus::Pending | DeliveryStatus::Failed);
    there && !matches!(message.kind, Revoked | System) && message.once().is_none()
}

/// Whether `message` can be taken back for everyone: one of the account's own, that went
/// out not too long ago and is still there.
pub fn can_revoke(message: &Message, now: Timestamp) -> bool {
    message.from_me
        && !matches!(message.status, DeliveryStatus::Pending | DeliveryStatus::Failed)
        && !matches!(message.kind, zapspace_model::MessageKind::Revoked | zapspace_model::MessageKind::System)
        && now.as_millis().saturating_sub(message.timestamp.as_millis()) < CAN_REVOKE_MS
}

/// Whether `message` can be taken out of this account's own copy of its chat, whoever
/// wrote it. What never went out is discarded instead; a status has its own way; and a
/// big group or a channel of Telegram is one copy for everybody, with nothing of one's own
/// to take from.
pub fn can_remove(message: &Message) -> bool {
    let waiting = message.from_me && matches!(message.status, DeliveryStatus::Pending | DeliveryStatus::Failed);
    let shared = matches!(message.chat.server(), Jid::TG_SUPER | Jid::TG_CHANNEL | Jid::TG_TOPIC);
    !waiting && !shared && !message.chat.is_status() && message.kind != zapspace_model::MessageKind::System
}

/// The microphone and the speakers being opened, and the call they are for.
struct Opening {
    devices: std::sync::mpsc::Receiver<crate::talk::Opened>,
    call: OpeningFor,
}

/// A call that goes on once its devices are open.
enum OpeningFor {
    /// One that is ringing, by its id.
    Answer { id: String, video: bool },
    /// One from here.
    Place { account: AccountId, chat: Jid, video: bool },
}

/// How often the devices being opened are looked at.
const OPENING_LOOK: Duration = Duration::from_millis(30);

/// The call answered or placed here: one at a time.
pub struct Talk {
    pub account: AccountId,
    /// Not known yet for a call that was just placed.
    pub id: Option<String>,
    /// Who is on the other side, by the best name known.
    pub name: String,
    /// A call of several people: of a group.
    pub group: bool,
    /// Who is in it, for a call of several people, as far as the call told.
    pub people: Vec<TalkPerson>,
    pub stage: TalkStage,
    /// The microphone is closed.
    pub muted: bool,
    /// The user ended it before its id was known: it is ended as soon as it is.
    leaving: bool,
    /// The microphone and the speakers, open while the call lasts.
    rig: crate::talk::Rig,
    /// The tone heard while a call placed here rings on the other side, until it is
    /// answered or over.
    tone: Option<crate::speaker::Playing>,
    /// The camera and the other side's pictures, in a call that has them.
    pub sight: Option<crate::sight::Sight>,
}

/// A call nobody stopped is taken to have stopped after this long.
const RING_FOR: Duration = Duration::from_secs(75);

/// What is known of the person (or the group) of the chat on screen.
pub struct ContactCard {
    pub tab: usize,
    pub jid: Jid,
    pub title: String,
    pub initials: String,
    pub tint: usize,
    pub group: bool,
    /// The name in the phone's address book.
    pub saved: Option<String>,
    /// The name the person gave themselves.
    pub own: Option<String>,
    pub phone: Option<String>,
    /// How much of each sort of attachment the chat holds.
    pub counts: zapspace_store::MediaCounts,
}

/// The message the next text answers, as the box shows it above what is typed.
#[derive(Clone, Debug)]
pub struct Replying {
    pub quote: Quote,
    /// Who wrote it, as the view names them.
    pub who: String,
    /// The group the message is in, by its name, when the answer goes to the chat with
    /// whoever wrote it and not to the group.
    pub place: Option<String>,
    /// Its words as the line over the text box shows them: without the signs typed to
    /// dress them. `None` when they are shown as they are.
    pub plain: Option<String>,
}

impl Replying {
    /// An answer to `message`, of the chat it goes to or of the group named by `place`.
    fn to(message: &Message, quote: Quote, who: String, place: Option<String>) -> Self {
        // Only where the signs travel in the words are there any to leave out.
        let plain = (!message.chat.is_telegram()).then(|| format::without_signs(&quote.text)).flatten();
        Self { quote, who, place, plain }
    }
}

/// A sent message whose words are in the box, being rewritten.
#[derive(Clone, Debug)]
pub struct Editing {
    pub account: AccountId,
    pub chat: Jid,
    pub id: MessageId,
    /// What it says now.
    was: String,
    /// What was being typed in the box before, to give back.
    kept: String,
}

pub struct Model {
    workspace: Workspace,
    clock: Clock,
    pub tabs: Vec<AccountTab>,
    /// The accounts that did not open.
    pub broken: Vec<BrokenAccount>,
    pub scope: Scope,
    pub show: Show,
    /// What the user typed in the search box; the list keeps what matches.
    pub search: String,
    /// What the list shows: the chats of the scope that pass `show` and `search`.
    pub list: Vec<Entry>,
    list_stale: bool,
    /// The chat open while the list shows every account.
    all_selected: Option<(AccountId, Jid)>,
    /// The group whose topics the list shows in the place of the chats, while it does.
    pub forum: Option<(AccountId, Jid)>,
    /// The folder the list is narrowed to, in the place of [`Model::show`]: the account's, by its id.
    pub folder: Option<(AccountId, String)>,
    /// The conversation on screen: the chat the scope has open.
    pub thread: Option<Thread>,
    thread_stale: bool,
    /// The search inside the open chat (Cmd+F), while its box is open.
    pub find: Option<Find>,
    /// The message the conversation has to bring into sight: the hit the search is at.
    pub find_goal: Option<i64>,
    /// The message just gone to from an answer to it, and when: it stands out for a moment.
    pub jumped: Option<(i64, Instant)>,
    /// The message of the open chat the next text answers.
    pub replying: Option<Replying>,
    /// The messages of the open chat picked to be sent on together; `Some` while picking.
    pub picked: Option<Vec<MessageId>>,
    /// Messages of the chat on screen the user asked to take back for everyone, until
    /// the answer to "are you sure?": it cannot be undone.
    pub revoke_asked: Option<Vec<MessageId>>,
    /// The messages the user is being asked about before they go from this account only.
    pub remove_asked: Option<Vec<MessageId>>,
    /// Who a message of the chat on screen reached, while the user is looking at that.
    pub reached: Option<ReachedInfo>,
    /// What changed in the thread since the view last looked.
    change: Change,
    /// What the engine was last told the user is looking at.
    focus: Focus,
    /// The next account that appears should be switched to (the user just added it).
    follow_new: bool,
    /// An account was announced before the engine could hand it over.
    resync_wanted: bool,
    /// A line for the user, shown until they dismiss it.
    pub notice: Option<String>,
    /// Why the last change asked of a group did not hold, for the window of that group.
    pub group_note: Option<(Jid, String)>,
    /// The files being attached, and the ones on their way out.
    pub attach: Attach,
    /// The sticker panel.
    pub shelf: Shelf,
    /// What was opened from the conversation: the picture on show, the sound that plays.
    pub opened: Opened,
    /// The sounds being written down.
    pub scribe: crate::scribe::Scribe,
    /// Where the bringing of the model the recognizer reads is (see [`crate::speech`]).
    pub speech: crate::speech::Stage,
    /// The window about that model is to be on screen.
    pub speech_shown: bool,
    /// Sounds the user asked to have written down that wait for the model.
    speech_waiting: Vec<MediaKey>,
    /// Bringings of the model, until the window hands them over.
    speech_orders: Vec<crate::speech::Order>,
    /// How much of each attachment being sent has gone up, 0 to 100.
    pub sending: HashMap<(AccountId, MessageId), u8>,
    /// The sent message whose words are being rewritten in the box, if any.
    pub editing: Option<Editing>,
    /// Messages that deserve a banner, until the window hands them to the system.
    alerts: Vec<Alert>,
    /// Messages arrive with no banner and no sound, whatever number they are for. A number
    /// can be left so by itself: that is its profile's `quiet`.
    pub messages_silent: bool,
    /// What was sent to be seen a single time and was asked for, until its file is here.
    once_asked: std::collections::HashSet<MediaKey>,
    /// The files of what was seen a single time, to delete once they are closed.
    once_files: Vec<(MediaKey, PathBuf)>,
    /// Stickers whose file was asked for so that the conversation can show them. One that
    /// could not be brought stays here, so that it is not asked for again and again.
    previewing: std::collections::HashSet<(AccountId, MessageId)>,
    /// Where the files of those stickers are, for the ones that move to be played.
    pub sticker_files: HashMap<(AccountId, MessageId), PathBuf>,
    /// Messages that got their small picture since the conversation last looked.
    pub thumbed: Vec<(AccountId, i64)>,
    /// The calls ringing now, oldest first.
    pub ringing: Vec<Ringing>,
    /// Calls arrive without ringing: they show, and make no sound.
    pub calls_silent: bool,
    /// The ring heard while a call arrives, until it is answered, refused or silenced. Inside,
    /// nothing when no speaker could play it: it is not tried again until the next ring.
    ring_tone: Option<Option<crate::speaker::Playing>>,
    /// Calls that began to ring and deserve a banner, until the window hands them over.
    call_alerts: Vec<Alert>,
    /// The call answered or placed here, if any.
    pub talk: Option<Talk>,
    /// The devices of the call about to be answered or placed.
    opening: Option<Opening>,
    /// A call to a group the user is being asked about.
    pub group_call_asked: Option<GroupCallAsked>,
    /// Calls open no microphone and no speaker (the demo, a script at the controls).
    pub pretend_sound: bool,
    /// The sounds of arriving messages, and the one being chosen for a number.
    pub chimes: crate::chime::Player,
    /// The name of the chat of the sound that plays on, kept while it plays.
    sound_named: Option<(AccountId, Jid, String)>,
    /// The profile pictures on screen. Whatever draws a chat borrows it for a moment.
    pub faces: std::cell::RefCell<Faces>,
    /// What people posted as their status in the last day, the newest poster first.
    pub stories: Vec<Story>,
    stories_stale: bool,
    pub watching: Option<Watching>,
    /// The statuses whose picture was asked for, to be shown sharp.
    story_wanted: std::collections::HashSet<(AccountId, MessageId)>,
    /// The statuses already looked at: they leave the row, and come back only by search.
    stories_seen: std::collections::HashSet<(AccountId, MessageId)>,
    /// The last few of those pictures, until the view takes them.
    pub story_pictures: Vec<StoryPicture>,
    /// The number a conversation is being started with: the chat opens when it is found.
    finding: Option<(AccountId, String)>,
    /// A link that more than one account could open: the window asks which.
    pub link_choice: Option<crate::link::Link>,
    /// The message a link brought, for the chat it opens: which account, who, the words.
    link_text: Option<(AccountId, String, String)>,
    /// Who would see a status of each account, as last answered: `None` inside when it
    /// could not be asked. Nothing for an account means the answer has not come yet.
    pub status_reach: HashMap<AccountId, Option<StatusReach>>,
    /// The status of words being written, if any.
    pub status_draft: Option<StatusDraft>,
    /// Pages to bring for it, until the window hands them over.
    link_asks: Vec<LinkAsk>,
    /// Files to be saved where the user says, until the window opens the system's window
    /// for each.
    save_asks: Vec<SaveAsk>,
    /// The files of picked messages that are being saved together.
    haul: Haul,
    /// The line that says how that is going, while it is the one on screen.
    haul_said: Option<String>,
    /// The system's window for saving, or the one for choosing a folder, is open.
    saving_as: bool,
    /// Files that wait for the user to choose their folder.
    homeless: Vec<Wanted>,
    /// The window for choosing it is to be opened, starting from this folder.
    folder_ask: Option<Option<PathBuf>>,
    /// The folder it opens in: Downloads, then wherever the last file went.
    save_folder: Option<PathBuf>,
    /// Work for the background worker that the window has not handed over yet.
    tasks: Vec<Task>,
    /// What only some services have: who is writing, the history asked from the service,
    /// the buttons and commands of a program, the sponsored messages of a channel.
    pub service: Service,
    /// Messages of the chat on screen that the service gave another id since the view last
    /// looked: what it holds by the old one follows.
    pub renamed: Vec<(MessageId, MessageId)>,
}

impl Model {
    pub fn new(workspace: Workspace, clock: Clock) -> Self {
        let tabs: Vec<AccountTab> = workspace.accounts().into_iter().map(AccountTab::new).collect();
        let broken: Vec<BrokenAccount> = workspace
            .failed()
            .into_iter()
            .map(|failed| BrokenAccount {
                id: failed.record.id,
                why: broken_text(&failed.reason),
                label: failed.record.label,
                color: failed.record.color,
            })
            .collect();
        // Said once too, for whoever does not look at the rail: it stays there, marked.
        let notice = match broken.as_slice() {
            [] => None,
            [one] => Some(format!("A conta \"{}\" não abriu. Ela está na barra, marcada: clique nela.", one.label)),
            many => Some(format!("{} contas não abriram. Elas estão na barra, marcadas: clique nelas.", many.len())),
        };
        let scribe = crate::scribe::Scribe::new(workspace.root());
        let mut model = Self {
            workspace,
            clock,
            tabs,
            broken,
            scope: Scope::All,
            show: Show::Everything,
            search: String::new(),
            list: Vec::new(),
            find: None,
            find_goal: None,
            jumped: None,
            replying: None,
            picked: None,
            revoke_asked: None,
            remove_asked: None,
            reached: None,
            list_stale: true,
            all_selected: None,
            forum: None,
            folder: None,
            thread: None,
            thread_stale: false,
            change: Change::Nothing,
            focus: Focus::default(),
            follow_new: false,
            resync_wanted: false,
            notice,
            group_note: None,
            attach: Attach::default(),
            shelf: Shelf::default(),
            opened: Opened::default(),
            scribe,
            speech: crate::speech::Stage::Quiet,
            speech_shown: false,
            speech_waiting: Vec::new(),
            speech_orders: Vec::new(),
            sending: HashMap::new(),
            editing: None,
            alerts: Vec::new(),
            messages_silent: false,
            once_asked: std::collections::HashSet::new(),
            once_files: Vec::new(),
            previewing: std::collections::HashSet::new(),
            sticker_files: HashMap::new(),
            thumbed: Vec::new(),
            ringing: Vec::new(),
            calls_silent: false,
            ring_tone: None,
            call_alerts: Vec::new(),
            talk: None,
            opening: None,
            group_call_asked: None,
            pretend_sound: false,
            chimes: crate::chime::Player::default(),
            sound_named: None,
            faces: std::cell::RefCell::default(),
            stories: Vec::new(),
            stories_stale: true,
            watching: None,
            story_wanted: std::collections::HashSet::new(),
            stories_seen: std::collections::HashSet::new(),
            story_pictures: Vec::new(),
            finding: None,
            link_choice: None,
            link_text: None,
            status_reach: HashMap::new(),
            status_draft: None,
            link_asks: Vec::new(),
            save_asks: Vec::new(),
            haul: Haul::default(),
            haul_said: None,
            homeless: Vec::new(),
            folder_ask: None,
            saving_as: false,
            save_folder: None,
            tasks: Vec::new(),
            service: Service::default(),
            renamed: Vec::new(),
        };
        model.refresh();
        model
    }

    // -- what is on screen -----------------------------------------------------

    /// What the channel of the chat on screen can do; WhatsApp's when no chat is open.
    pub fn caps_here(&self) -> &'static Capabilities {
        self.current_chat().map_or(Channel::WhatsApp, |(index, _)| self.tabs[index].profile.channel).caps()
    }

    /// Whether accounts of more than one channel are side by side: then each says which it is of.
    pub fn mixed_channels(&self) -> bool {
        self.tabs.iter().any(|tab| tab.profile.channel != Channel::WhatsApp)
    }

    /// The account the list is limited to, when it is limited to one.
    pub fn scope_tab(&self) -> Option<&AccountTab> {
        match self.scope {
            Scope::All => None,
            Scope::Account(index) => self.tabs.get(index),
        }
    }

    /// The chat on screen, as the position of its account in `tabs` and its address.
    pub fn current_chat(&self) -> Option<(usize, &Jid)> {
        match self.scope {
            Scope::Account(index) => Some((index, self.tabs.get(index)?.selected.as_ref()?)),
            Scope::All => {
                let (account, jid) = self.all_selected.as_ref()?;
                let index = self.tabs.iter().position(|tab| tab.handle.id() == *account)?;
                Some((index, jid))
            }
        }
    }

    /// The list's row for the chat on screen, if the account has it loaded.
    pub fn current_row(&self) -> Option<&ChatRow> {
        let (index, jid) = self.current_chat()?;
        self.tabs[index].chats.iter().find(|row| &row.chat.jid == jid)
    }

    pub fn is_open(&self, tab: usize, jid: &Jid) -> bool {
        self.current_chat() == Some((tab, jid))
    }

    pub fn entry(&self, entry: Entry) -> (&AccountTab, &ChatRow) {
        let tab = &self.tabs[entry.tab];
        (tab, &tab.chats[entry.row])
    }

    /// Unread chats among the ones the scope covers, for the filter and the title of the list.
    pub fn unread_in_scope(&self) -> u32 {
        match self.scope {
            Scope::All => self.unread_chats(),
            Scope::Account(index) => self.tabs.get(index).map_or(0, |tab| tab.unread.chats),
        }
    }

    /// Unread chats over all accounts, for the window title and the "all accounts" badge.
    pub fn unread_chats(&self) -> u32 {
        self.tabs.iter().map(|tab| tab.unread.chats).sum()
    }

    /// The accounts that wait for the user to do something (link, link again, wait out a block).
    pub fn needing_attention(&self) -> Vec<usize> {
        (0..self.tabs.len()).filter(|&index| self.tabs[index].link.needs_attention()).collect()
    }

    /// The messages that deserve a banner since the last call.
    pub fn take_alerts(&mut self) -> Vec<Alert> {
        std::mem::take(&mut self.alerts)
    }

    /// The calls that began to ring since the last call, each deserving a banner.
    pub fn take_call_alerts(&mut self) -> Vec<Alert> {
        std::mem::take(&mut self.call_alerts)
    }

    /// The sound a message to this number makes.
    pub fn chime_of(&self, account: AccountId) -> crate::chime::Chime {
        let tab = self.tabs.iter().find(|tab| tab.handle.id() == account);
        crate::chime::Chime::from_word(tab.and_then(|tab| tab.profile.sound.as_deref()))
    }

    /// Changes the sound a message to the account at `tab` makes, now and for the next runs.
    pub fn set_chime(&mut self, tab: usize, chime: crate::chime::Chime) {
        let Some(tab) = self.tabs.get(tab) else {
            return;
        };
        if crate::chime::Chime::from_word(tab.profile.sound.as_deref()) == chime {
            return;
        }
        if let Err(error) = self.workspace.set_sound(tab.handle.id(), chime.word()) {
            self.notice = Some(format!("Não foi possível salvar o som: {error}"));
        }
    }

    /// How much is unread, for the Dock and the menu bar.
    pub fn unread_counts(&self) -> Counts {
        let accounts = self
            .tabs
            .iter()
            .filter(|tab| tab.unread.chats > 0)
            .map(|tab| (tab.profile.label.clone(), tab.unread.chats))
            .collect();
        Counts { chats: self.unread_chats(), accounts }
    }

    pub fn window_title(&self) -> String {
        match self.unread_chats() {
            0 => "ZapSpace".to_owned(),
            count => format!("({}) ZapSpace", format::badge_text(count)),
        }
    }

    /// What changed in the open conversation since the last call.
    pub fn take_change(&mut self) -> Change {
        std::mem::take(&mut self.change)
    }

    // -- from the engine -----------------------------------------------------

    pub fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Event(event) => self.on_event(event),
            Msg::Resync => self.resync(),
            Msg::Notice(text) => self.notice = Some(text),
            Msg::SavedAs(outcome) => self.saved_as(outcome),
            Msg::FolderChosen(outcome) => self.folder_chosen(outcome),
            Msg::Picked { target, paths, stickers } => {
                self.attach.picking = false;
                self.attach.stickers_next = stickers && !paths.is_empty();
                self.attach_files(&target, paths.into_iter().map(Source::File).collect());
            }
            Msg::Attach(done) => {
                let text = match done {
                    done @ (attach::Done::Stickers(_)
                    | attach::Done::StickerPreview { .. }
                    | attach::Done::StickerSent(_)) => self.shelf.apply(done),
                    attach::Done::Picture { key, image } => {
                        let story = (key.account, key.id.clone());
                        if self.story_wanted.contains(&story) && self.opened.viewer.is_none() {
                            if self.story_pictures.len() >= 3 {
                                self.story_pictures.remove(0);
                            }
                            self.story_pictures.push((story, image));
                        } else {
                            self.opened.picture(&key, image);
                        }
                        None
                    }
                    attach::Done::Sound { key, path } => self.opened.sound_ready(key, path),
                    attach::Done::Thumbed { account, seq } => {
                        self.thumbed.extend(seq.map(|seq| (account, seq)));
                        None
                    }
                    attach::Done::Transcribed { key, outcome } => {
                        let unread = outcome == Err(crate::scribe::Trouble::NeedsModel);
                        // Nothing is said of a sound that was written down by itself.
                        let mut trouble = self.scribe.done(&key, outcome);
                        if unread {
                            // The model has to be brought: the user who asked is offered it,
                            // and the sound waits. Of one that came by itself a line is said.
                            let asked = trouble.take().is_some();
                            if asked {
                                self.want_speech(Some(key.clone()));
                            } else if matches!(self.speech, crate::speech::Stage::Quiet) {
                                self.notice = Some(
                                    "Para transcrever os áudios que chegam, falta baixar o modelo de fala: \
                                     clique no botão de transcrever de um áudio."
                                        .to_owned(),
                                );
                            }
                        }
                        // The words are in the archive: the conversation on screen reads them.
                        let on_screen = self
                            .thread
                            .as_ref()
                            .is_some_and(|thread| thread.account == key.account && thread.chat == key.chat);
                        self.thread_stale |= on_screen;
                        self.write_down_arrived();
                        trouble.map(|trouble| trouble.text().to_owned())
                    }
                    attach::Done::Kept(outcome) => {
                        // An open panel shows the newcomer.
                        if outcome.is_ok() && self.shelf.open {
                            self.tasks.push(Task::Stickers(self.workspace.clone()));
                        }
                        Some(match outcome {
                            Ok(true) => "Figurinha guardada. Ela está no painel de figurinhas.".to_owned(),
                            Ok(false) => "Essa figurinha já estava guardada.".to_owned(),
                            Err(reason) => format!("Não foi possível guardar a figurinha: {reason}."),
                        })
                    }
                    attach::Done::SavedOneOfMany(outcome) => {
                        self.haul.copied(outcome);
                        self.pull_haul();
                        None
                    }
                    attach::Done::Saved(Ok(name)) => Some(format!("Salvo na pasta Downloads como \"{name}\".")),
                    attach::Done::Saved(Err(reason)) => Some(format!("Não foi possível salvar: {reason}.")),
                    done => {
                        // A sticker that was just made is in the library now: an open panel shows it.
                        let made = matches!(done, attach::Done::Dispatched { .. });
                        let text = self.attach.apply(done);
                        // A picture brought from the viewer to be edited: the editor opens on it.
                        if self.attach.edit_due() {
                            self.edit_current_picture();
                        }
                        if made && self.shelf.open {
                            self.tasks.push(Task::Stickers(self.workspace.clone()));
                        }
                        text
                    }
                };
                if let Some(text) = text {
                    self.notice = Some(text);
                }
            }
            Msg::LinkPreview { serial, preview } => {
                if draft_link::is_of_a_message(serial) {
                    self.draft_page_came(serial, preview);
                } else if let Some(draft) = self.status_draft.as_mut().filter(|draft| draft.serial == serial)
                    && let Page::Fetching { shown } = &draft.page
                {
                    draft.page = match preview {
                        Some(preview) => Page::Ready(LinkPreview { url: shown.clone(), ..preview }),
                        None => Page::Missing { shown: shown.clone() },
                    };
                }
            }
            Msg::Speech(outcome) => self.speech_ended(outcome),
            Msg::PickedSound { item, path } => {
                self.attach.picking = false;
                if let (Some(path), Some(sheet)) = (path, self.attach.sheet.as_mut())
                    && let Some(item) = sheet.item_mut(item).filter(|item| item.is_sticker())
                {
                    item.sound = Some(path);
                }
            }
        }
    }

    fn tab_mut(&mut self, id: AccountId) -> Option<&mut AccountTab> {
        self.tabs.iter_mut().find(|tab| tab.handle.id() == id)
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::AccountAdded(profile) => {
                if let Some(tab) = self.tab_mut(profile.id) {
                    tab.profile = profile;
                } else if let Some(handle) = self.workspace.account(profile.id) {
                    self.tabs.push(AccountTab::new(handle));
                    self.list_stale = true;
                    if self.follow_new {
                        self.follow_new = false;
                        self.set_scope(Scope::Account(self.tabs.len() - 1));
                    }
                } else {
                    // Announced a moment before the engine lists it.
                    self.resync_wanted = true;
                }
            }
            Event::AccountRemoved(id) => {
                self.scribe.forget(id);
                self.haul.forget(id);
                self.pull_haul();
                self.broken.retain(|account| account.id != id);
                if let Some(index) = self.tabs.iter().position(|tab| tab.handle.id() == id) {
                    self.remove_tab(index);
                }
            }
            Event::ProfileChanged(profile) => {
                if let Some(tab) = self.tab_mut(profile.id) {
                    tab.profile = profile;
                }
            }
            Event::LinkChanged { account, state } => {
                if let Some(tab) = self.tab_mut(account) {
                    tab.set_link(state);
                }
            }
            Event::ChatsChanged { account, chats } => {
                self.stories_stale |= chats.iter().any(Jid::is_status);
                if let Some(tab) = self.tab_mut(account) {
                    tab.chats_stale = true;
                }
            }
            Event::StatusReach { account, reach } => {
                self.status_reach.insert(account, reach);
            }
            Event::LinkPage { serial, page, .. } => {
                self.draft_page_came(serial, page);
            }
            Event::GroupNotChanged { account, chat, reason } => {
                let Some(tab) = self.tab_mut(account) else {
                    return;
                };
                if tab.group_busy.as_ref() == Some(&chat) {
                    tab.group_busy = None;
                }
                use zapspace_wa::GroupRefusal;
                let why = match reason {
                    GroupRefusal::NotAllowed => "Só quem administra o grupo pode fazer isso; nada mudou.",
                    GroupRefusal::NoSuchNumber => "Esse número não está no WhatsApp; ninguém foi adicionado.",
                    GroupRefusal::Private => {
                        "Essa pessoa não permite ser adicionada a grupos por esta conta; ninguém foi adicionado. \
                         Ela pode entrar por um convite enviado do celular."
                    }
                    GroupRefusal::Failed => {
                        "O WhatsApp não aceitou a mudança; nada mudou. A conta precisa estar conectada."
                    }
                };
                self.group_note = Some((chat, why.to_owned()));
            }
            Event::GroupMembers { account, chat, group } => {
                let Some(tab) = self.tab_mut(account) else {
                    return;
                };
                if tab.group_busy.as_ref() == Some(&chat) {
                    tab.group_busy = None;
                }
                let Some(group) = group else {
                    return;
                };
                tab.groups.insert(chat.clone(), group_sheet(tab, &group));
                let members = group.members;
                if members.iter().any(|member| member.hushed) {
                    tab.hushed.insert(chat.clone());
                } else {
                    tab.hushed.remove(&chat);
                }
                let (archive, own) = (tab.handle.archive(), tab.profile.phone.as_deref());
                let mut people: Vec<Person> = members
                    .iter()
                    .filter(|member| member.phone.as_deref() != own || own.is_none())
                    .filter_map(|member| {
                        let digits = member.jid.user().to_owned();
                        let name = mentioned(archive, own, &digits)
                            .or_else(|| member.phone.as_deref().and_then(|phone| mentioned(archive, own, phone)))
                            .or_else(|| member.phone.as_deref().map(format::pretty_digits))?;
                        (name != "Você").then_some(Person { name, digits })
                    })
                    .collect();
                people.sort_by_cached_key(|person| format::fold(&person.name));
                tab.members.insert(chat, people);
            }
            Event::NumberFound { account, phone, chat } => {
                if self.finding.as_ref() != Some(&(account, phone.clone())) {
                    return;
                }
                self.finding = None;
                // What was looked for: a phone number, or a name chosen on the service ("@name").
                let handle = phone.starts_with('@');
                let shown = if handle { phone.clone() } else { format::pretty_digits(&phone) };
                match chat {
                    Ok(Some(jid)) => {
                        if let Some(index) = self.tabs.iter().position(|tab| tab.handle.id() == account) {
                            // The list is read again first: the chat was just made.
                            self.tabs[index].chats_stale = true;
                            self.tabs[index].loaded_at = None;
                            self.refresh();
                            if matches!(self.scope, Scope::Account(on_screen) if on_screen != index) {
                                self.set_scope(Scope::Account(index));
                            }
                            self.open_chat(index, &jid);
                            // A link that came with a message leaves it written, to be sent.
                            if let Some((_, _, text)) =
                                self.link_text.take_if(|(on, who, _)| *on == account && *who == phone)
                            {
                                let draft = self.tabs[index].drafts.entry(jid.clone()).or_default();
                                if draft.trim().is_empty() {
                                    *draft = text;
                                }
                            }
                        }
                    }
                    Ok(None) if handle => self.notice = Some(format!("Ninguém usa o nome {shown} no Telegram.")),
                    Ok(None) => {
                        let telegram = self
                            .tabs
                            .iter()
                            .any(|tab| tab.handle.id() == account && tab.profile.channel == Channel::Telegram);
                        self.notice = Some(if telegram {
                            format!("Ninguém foi achado no Telegram pelo número {shown}.")
                        } else {
                            format!("O número {shown} não está no WhatsApp.")
                        });
                    }
                    Err(()) if handle => {
                        self.notice =
                            Some(format!("Não foi possível procurar {shown}. A conta precisa estar conectada."));
                    }
                    Err(()) => {
                        self.notice = Some(format!(
                            "Não foi possível procurar o número {shown}. A conta precisa estar conectada."
                        ));
                    }
                }
            }
            Event::ContactsChanged { account } => {
                self.stories_stale = true;
                // Titles in the list, and the names next to messages in a group.
                if let Some(tab) = self.tab_mut(account) {
                    tab.chats_stale = true;
                }
                if self.thread.as_ref().is_some_and(|thread| thread.account == account) {
                    self.thread_stale = true;
                }
            }
            Event::AvatarChanged { account, jid } => self.faces.get_mut().forget(account, &jid),
            Event::CallsChanged { account } => {
                if let Some(index) = self.tabs.iter().position(|tab| tab.handle.id() == account)
                    && self.tabs[index].calls.is_some()
                {
                    self.read_calls(index);
                }
            }
            Event::MessagesChanged { account, chat } => {
                // A status that went out, failed or was dropped reads differently among the statuses.
                self.stories_stale |= chat.is_status();
                if self.thread.as_ref().is_some_and(|thread| thread.account == account && thread.chat == chat) {
                    self.thread_stale = true;
                }
                // What somebody was writing may be what has just come.
                let place = (account, chat);
                if self.service.typing_watched(&place)
                    && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account)
                {
                    let last = tab.handle.archive().last_incoming(&place.1).ok().flatten();
                    self.service.messages_changed(&place, last);
                }
            }
            Event::UnreadChanged { account, unread } => {
                if let Some(tab) = self.tab_mut(account) {
                    tab.unread = unread;
                }
            }
            Event::HistoryProgress { account, percent } => {
                if let Some(tab) = self.tab_mut(account) {
                    tab.history = (percent < 100).then_some(percent);
                }
            }
            // A favourite of the phone came in or left: the panel, when open, shows it.
            Event::StickersChanged => {
                if self.shelf.open {
                    self.tasks.push(Task::Stickers(self.workspace.clone()));
                }
            }
            Event::Problem { account, problem } => {
                if let Some(tab) = self.tab_mut(account) {
                    tab.problem = Some(problem);
                }
            }
            Event::Call { account, call } => {
                use zapspace_wa::CallState;
                let was_ringing = self.ringing.iter().any(|ringing| ringing.id == call.id);
                self.ringing.retain(|ringing| ringing.id != call.id);
                // The call of this device: by its id, or, while it has none yet, by being
                // the only one that can be placed.
                let ours = self.talk.as_ref().is_some_and(|talk| {
                    talk.account == account
                        && match &talk.id {
                            Some(id) => *id == call.id,
                            None => matches!(call.state, CallState::Calling | CallState::Failed),
                        }
                });
                match call.state {
                    CallState::Calling | CallState::Live | CallState::Over | CallState::Failed if ours => {
                        self.talk_step(call.id, call.state);
                    }
                    // A step of a call that is not on screen any more.
                    CallState::Calling | CallState::Live | CallState::Failed => {}
                    CallState::Ringing => {
                        let name = self.caller_name(account, &call.from);
                        if self.ringing.len() >= 4 {
                            self.ringing.remove(0);
                        }
                        if !was_ringing && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) {
                            self.call_alerts.push(Alert {
                                chat: name.clone(),
                                account: tab.profile.label.clone(),
                                what: call_kind(call.video, call.group).to_owned(),
                                target: (account, call.from.clone()),
                            });
                        }
                        self.ringing.push(Ringing {
                            account,
                            id: call.id,
                            name,
                            video: call.video,
                            group: call.group,
                            hushed: false,
                            since: std::time::Instant::now(),
                        });
                    }
                    CallState::Missed => {
                        let name = self.caller_name(account, &call.from);
                        self.notice = Some(format!("Ligação perdida de {name}."));
                    }
                    CallState::Over => {
                        // Nothing to say of a call that was not on screen.
                        let _ = was_ringing;
                    }
                }
            }
            Event::CallPeople { account, id, people } => {
                let named: Vec<TalkPerson> = people
                    .into_iter()
                    .map(|person| TalkPerson {
                        name: self.caller_name(account, &person.who),
                        wire: person.wire,
                        there: person.there,
                    })
                    .collect();
                if let Some(talk) = self.talk.as_mut()
                    && talk.account == account
                    && talk.id.as_deref().is_none_or(|own| own == id)
                {
                    // Told at all, it is a call of several people, whatever it began as.
                    talk.group = true;
                    talk.people = named;
                }
            }
            Event::SendRefused { reason, .. } => self.notice = Some(format::refusal_text(reason).to_owned()),
            Event::ForwardRefused { account } => {
                let service = self.service_name(account);
                self.notice = Some(format!(
                    "Não foi possível encaminhar: a conta precisa estar conectada, e a mensagem precisa ser uma que \
                     ainda dá para enviar (não apagada, e com o anexo ainda guardado pelo {service})."
                ));
            }
            Event::Catalog { account, catalog } => {
                let Some(tab) = self.tab_mut(account) else {
                    return;
                };
                match catalog {
                    Ok(items) => {
                        tab.catalog = items;
                        tab.catalog_state = CatalogState::Known;
                    }
                    // What was read before stays on screen: it is still what was there.
                    Err(reason) => tab.catalog_state = CatalogState::Refused(reason),
                }
            }
            Event::Settings { account, settings } => {
                let Some(tab) = self.tab_mut(account) else {
                    return;
                };
                match settings {
                    Some(settings) => {
                        tab.settings = Some(settings);
                        tab.settings_state = SettingsState::Known;
                    }
                    None => tab.settings_state = SettingsState::Unreachable,
                }
            }
            Event::SettingNotChanged { account } => {
                if let Some(tab) = self.tab_mut(account) {
                    tab.settings_state =
                        if tab.settings.is_some() { SettingsState::Known } else { SettingsState::Unreachable };
                }
                self.notice =
                    Some("O WhatsApp não aceitou a mudança; nada mudou. A conta precisa estar conectada.".to_owned());
            }
            Event::ChatNotDeleted { account, .. } => {
                let service = self.service_name(account);
                self.notice = Some(format!(
                    "Não foi possível apagar a conversa no {service}; nada foi apagado. A conta precisa estar conectada."
                ));
            }
            Event::GroupNotEnded { .. } => {
                self.notice = Some(
                    "Não foi possível sair do grupo no WhatsApp; nada foi apagado. A conta precisa estar conectada."
                        .to_owned(),
                );
            }
            Event::GroupEnded { closed, everywhere, .. } => {
                let what = if closed {
                    "Grupo excluído: todos foram removidos e você saiu."
                } else {
                    "Você saiu do grupo. Ele continua para os outros: só um admin pode excluí-lo."
                };
                let rest = if everywhere {
                    " A conversa e os arquivos foram apagados."
                } else {
                    " A conversa foi apagada neste Mac; nos outros aparelhos ela pode continuar."
                };
                self.notice = Some(format!("{what}{rest}"));
            }
            Event::CommunitiesChanged { account } => {
                if let Some(tab) = self.tab_mut(account) {
                    tab.communities = tab.handle.communities();
                }
                self.list_stale = true;
            }
            Event::FoldersChanged { account } => {
                if let Some(tab) = self.tab_mut(account) {
                    tab.folders = tab.handle.folders();
                }
                // A folder deleted on the phone is not shown any more.
                if self.folder_shown().is_none() {
                    self.folder = None;
                }
                self.list_stale = true;
            }
            Event::FolderRefused { account } => {
                let name = self.tab_mut(account).map(|tab| tab.profile.label.clone()).unwrap_or_default();
                self.notice = Some(format!("Não foi possível mudar a pasta. \"{name}\" precisa estar conectada."));
            }
            Event::ChatRefused { .. } => {
                self.notice = Some("Não foi possível mudar a conversa. A conta precisa estar conectada.".to_owned());
            }
            // Alerts outside the window (banner, sound, Dock) are not wired yet.
            Event::ChangeRefused { chat, .. } if chat.is_status() => {
                self.notice = Some(
                    "Não foi possível remover o status: continua publicado. É preciso estar conectado e ter a \
                     agenda do celular aqui."
                        .to_owned(),
                );
            }
            Event::ChangeRefused { account, .. } if self.service_name(account) != "WhatsApp" => {
                let service = self.service_name(account);
                self.notice = Some(format!(
                    "Não foi possível alterar a mensagem nem reagir a ela: continua como estava. O {service} só \
                     deixa editar por um tempo, e é preciso estar conectado."
                ));
            }
            Event::ChangeRefused { .. } => {
                self.notice = Some(
                    "Não foi possível alterar a mensagem nem reagir a ela: continua como estava. O WhatsApp só \
                     deixa editar por alguns minutos, e é preciso estar conectado."
                        .to_owned(),
                );
            }
            Event::SendProgress { account, message, percent, .. } => {
                // Messages that went out or failed long ago are of no interest any more.
                if self.sending.len() > 64 {
                    self.sending.clear();
                }
                self.sending.insert((account, message), percent);
            }
            Event::MediaFetched { account, chat, message, part, outcome } => {
                let key = MediaKey { account, chat, id: message, part };
                // The picture of a status, wanted sharp.
                if part == MediaPart::Main
                    && key.chat.is_status()
                    && self.story_wanted.contains(&(account, key.id.clone()))
                    && !self.opened.is_waiting(&key)
                {
                    match &outcome {
                        Ok(path) => self.tasks.push(Task::Picture { key: key.clone(), path: path.clone() }),
                        Err(_) => self.story_pictures.push(((account, key.id.clone()), None)),
                    }
                }
                // A sticker brought to be shown in the conversation gets its small picture made.
                if part == MediaPart::Main
                    && self.previewing.contains(&(account, key.id.clone()))
                    && let Ok(path) = &outcome
                    && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account)
                {
                    self.sticker_files.insert((account, key.id.clone()), path.clone());
                    self.tasks.push(Task::Thumb {
                        account,
                        archive: tab.handle.archive().clone(),
                        chat: key.chat.clone(),
                        id: key.id.clone(),
                        path: path.clone(),
                    });
                }
                // One of several being saved together.
                self.haul.arrived(&key, &outcome);
                self.pull_haul();
                // A sound that is to be written down goes to the helper.
                match self.scribe.arrived(&key, &outcome) {
                    Some(Ok((readers, path))) => match self.tabs.iter().find(|tab| tab.handle.id() == account) {
                        Some(tab) => self.tasks.push(Task::Transcribe {
                            key: key.clone(),
                            archive: tab.handle.archive().clone(),
                            readers,
                            path,
                        }),
                        None => self.scribe.forget(account),
                    },
                    Some(Err(trouble)) => self.notice = Some(trouble.text().to_owned()),
                    None => {}
                }
                self.write_down_arrived();
                // Something to be seen a single time: with its file here it counts as opened.
                // It cannot be brought again, and whoever sent it is told.
                let once = part == MediaPart::Main && self.once_asked.remove(&key);
                if once
                    && let Ok(path) = &outcome
                    && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account)
                {
                    tab.handle.open_once(&key.chat, &key.id);
                    self.once_files.push((key.clone(), path.clone()));
                }
                let once_key = once.then(|| key.clone());
                let next = self.opened.arrived(key, outcome);
                if let (Some(key), Some(viewer)) = (once_key, self.opened.viewer.as_mut())
                    && viewer.key == key
                {
                    viewer.once = true;
                }
                match next {
                    Next::Nothing => {}
                    Next::LoadPicture { key, path } => self.tasks.push(Task::Picture { key, path }),
                    Next::PrepareSound { key, path } => self.tasks.push(Task::Sound { key, path }),
                    Next::Save { from, name } => self.tasks.push(Task::Save { from, name }),
                    Next::SaveAs { from, name } => self.ask_save_as(from, &name),
                    Next::Keep { path } => {
                        self.tasks.push(Task::KeepSticker { workspace: self.workspace.clone(), path });
                    }
                    Next::Notice(text) => self.notice = Some(text),
                }
            }
            Event::MessageRenamed { account, chat, from, to } => self.message_renamed(account, chat, &from, &to),
            Event::Typing { account, chat, who, name } => {
                let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) else {
                    return;
                };
                // The archive is asked only for the first one heard in a chat: the service
                // repeats "is writing" every few seconds while it lasts.
                let (place, now) = ((account, chat), Instant::now());
                let last = match self.service.typing_now(&place, now) {
                    true => None,
                    false => tab.handle.archive().last_incoming(&place.1).ok().flatten(),
                };
                self.service.heard_typing(place, who, name, last, now);
            }
            Event::OlderLoaded { account, chat, more } => {
                let place = (account, chat);
                let on_screen =
                    self.thread.as_ref().is_some_and(|thread| thread.account == place.0 && thread.chat == place.1);
                if on_screen && more.is_ok() {
                    self.read_before_first();
                }
                self.service.older_came(&place, more, on_screen);
            }
            Event::Joined { account, chat, joined } => {
                let place = (account, chat);
                if self.service.joining.as_ref() == Some(&place) {
                    self.service.joining = None;
                }
                if let Some(tab) = self.tab_mut(account) {
                    tab.chats_stale = true;
                }
                if !joined {
                    self.notice = Some(
                        "Não foi possível entrar agora. A conta precisa estar conectada; tente de novo.".to_owned(),
                    );
                }
            }
            Event::ButtonAnswered { account, chat, message, answer } => {
                let place = (account, chat);
                let waited = |pressing: &Pressing| pressing.place == place && pressing.message == message;
                if self.service.pressing.as_ref().is_some_and(waited) {
                    self.service.pressing = None;
                }
                // What a program answers is for whoever is looking at its chat.
                if self.place().is_none_or(|(_, here)| here != place) {
                    return;
                }
                match answer {
                    Ok(answer) => {
                        match answer.text.filter(|text| !text.trim().is_empty()) {
                            Some(text) if answer.alert => self.service.alert = Some(text),
                            Some(text) => self.service.say(text, Instant::now()),
                            None => {}
                        }
                        if let Some(url) = answer.url.as_deref().and_then(crate::dress::address) {
                            self.service.open_asked = Some(url);
                        }
                    }
                    Err(()) => self.service.say("O bot não respondeu. Tente de novo.", Instant::now()),
                }
            }
            Event::BotCommands { account, chat, commands } => self.service.commands_came((account, chat), commands),
            Event::Sponsored { account, chat, posts } => self.service.sponsored_came((account, chat), posts),
            Event::SoundArrived { account, chat, message } => {
                // Asked of the account again: the choice may have changed on the way here.
                if self.tabs.iter().any(|tab| tab.handle.id() == account && tab.profile.transcribe) {
                    self.scribe.arrives(MediaKey { account, chat, id: message, part: MediaPart::Main });
                    self.write_down_arrived();
                }
            }
            Event::Notify { account, chat, .. } => {
                // Asked of the account here: the choice may have changed on the way.
                let told = |tab: &&AccountTab| tab.handle.id() == account && !tab.profile.quiet;
                if !self.messages_silent
                    && let Some(tab) = self.tabs.iter().find(told)
                {
                    // Read here, not from the list: the list is not kept fresh while the window is hidden.
                    let archive = tab.handle.archive();
                    let mut title = match archive.chat(&chat) {
                        Ok(Some(chat)) => format::chat_title(&chat),
                        _ => "Nova conversa".to_owned(),
                    };
                    // A topic is named with its group: "Vendas · Comunidade".
                    if let Some(Ok(Some(group))) = chat.forum().map(|group| archive.chat(&group)) {
                        title = format!("{title} · {}", format::chat_title(&group));
                    }
                    if self.alerts.len() < 16 {
                        self.alerts.push(Alert {
                            chat: title,
                            account: tab.profile.label.clone(),
                            what: "Nova mensagem".to_owned(),
                            target: (account, chat.clone()),
                        });
                    }
                }
            }
        }
    }

    /// Forgets the account at `index`, and moves what pointed at it: a list limited to it
    /// goes back to every account, and one that came after it is one place closer.
    fn remove_tab(&mut self, index: usize) {
        let removed = self.tabs.remove(index).handle.id();
        self.service.forget_account(removed);
        self.scope = match self.scope {
            Scope::Account(on_screen) if on_screen == index => Scope::All,
            Scope::Account(on_screen) if on_screen > index => Scope::Account(on_screen - 1),
            scope => scope,
        };
        if self.all_selected.as_ref().is_some_and(|(account, _)| *account == removed) {
            self.all_selected = None;
        }
        if self.folder.as_ref().is_some_and(|(account, _)| *account == removed) {
            self.folder = None;
        }
        if self.forum.as_ref().is_some_and(|(account, _)| *account == removed) {
            self.forum = None;
        }
        // Whatever was about to be sent from that number has nowhere to go.
        if self.attach.sheet.as_ref().is_some_and(|sheet| sheet.target.account == removed) {
            self.attach.close();
        }
        self.list_stale = true;
        self.sync_thread();
    }

    /// Rebuilds everything from the engine's current state, for when events
    /// were lost.
    fn resync(&mut self) {
        let handles = self.workspace.accounts();
        for index in (0..self.tabs.len()).rev() {
            if !handles.iter().any(|handle| handle.id() == self.tabs[index].handle.id()) {
                self.remove_tab(index);
            }
        }
        for handle in handles {
            match self.tab_mut(handle.id()) {
                Some(tab) => {
                    tab.profile = handle.profile();
                    tab.set_link(handle.link_state());
                    tab.unread = handle.unread();
                    tab.chats_stale = true;
                }
                None => self.tabs.push(AccountTab::new(handle)),
            }
        }
        if let Scope::Account(index) = self.scope
            && index >= self.tabs.len()
        {
            self.scope = Scope::All;
        }
        self.list_stale = true;
        self.sync_thread();
        self.thread_stale = self.thread.is_some();
    }

    /// Reads what events marked stale. Returns how long until it has to run again, when it
    /// has to (an account that is still on its way, or a read put off to spare the disk).
    pub fn refresh(&mut self) -> Option<Duration> {
        let mut again = None;
        if std::mem::take(&mut self.resync_wanted) {
            self.resync();
            if self.tabs.len() < self.workspace.accounts().len() {
                again = Some(RESYNC_RETRY);
            }
        }
        let (reloaded, waiting) = self.load_stale_chats();
        if let Some(wait) = waiting {
            again = Some(again.map_or(wait, |sooner: Duration| sooner.min(wait)));
        }
        if self.list_stale {
            self.rebuild_list();
        }
        // Whatever the user is looking at counts as read.
        if reloaded && self.focus.window_active {
            self.mark_open_chat_read();
        }
        if self.thread_stale {
            self.reload_thread();
        }
        if std::mem::take(&mut self.stories_stale) {
            self.reload_stories();
        }
        again
    }

    /// Reads the chats of the accounts the screen needs, if events marked them stale.
    /// Returns whether it read any, and how long until the first one it put off may be read.
    fn load_stale_chats(&mut self) -> (bool, Option<Duration>) {
        let now = Timestamp::now();
        let open = self.current_chat().map(|(index, _)| index);
        let (mut reloaded, mut waiting) = (false, None::<Duration>);
        for index in 0..self.tabs.len() {
            let wanted = match self.scope {
                Scope::All => true,
                Scope::Account(on_screen) => on_screen == index,
            } || open == Some(index);
            let tab = &mut self.tabs[index];
            if !wanted || !tab.chats_stale {
                continue;
            }
            let since = tab.loaded_at.map(|at| at.elapsed());
            if let Some(since) = since.filter(|since| *since < CHATS_MIN_INTERVAL) {
                let wait = CHATS_MIN_INTERVAL - since;
                waiting = Some(waiting.map_or(wait, |sooner| sooner.min(wait)));
                continue;
            }
            if let Err(error) = tab.reload_chats(&self.clock, now) {
                tab.chats_stale = false;
                self.notice = Some(error);
            }
            reloaded = true;
        }
        if reloaded {
            self.list_stale = true;
        }
        (reloaded, waiting)
    }

    /// Works out which chats the list shows. Call after changing `search` or `show`;
    /// everything else that changes what is shown marks the list stale on its own.
    pub fn rebuild_list(&mut self) {
        self.list_stale = false;
        let query = format::fold(self.search.trim());
        let open = self.current_chat().map(|(index, jid)| (index, jid.clone()));
        let tabs = match self.scope {
            Scope::All => 0..self.tabs.len(),
            Scope::Account(index) => index..(index + 1).min(self.tabs.len()),
        };
        self.list.clear();
        let forum = self.forum_shown();
        let folder =
            if forum.is_some() { None } else { self.folder_shown().map(|(tab, folder)| (tab, folder.clone())) };
        let now = Timestamp::now();
        for index in tabs {
            if forum.as_ref().is_some_and(|(tab, _)| *tab != index) {
                continue;
            }
            if folder.as_ref().is_some_and(|(tab, _)| *tab != index) {
                continue;
            }
            for (position, row) in self.tabs[index].chats.iter().enumerate() {
                // The topics of a group are in it, not in the list of chats.
                if row.chat.jid.forum() != forum.as_ref().map(|(_, group)| group.clone()) {
                    continue;
                }
                // The chat on screen stays in the list, even once reading it made it "read".
                let is_open = open.as_ref().is_some_and(|(tab, jid)| {
                    *tab == index && (*jid == row.chat.jid || jid.forum().as_ref() == Some(&row.chat.jid))
                });
                let shown = match self.show {
                    _ if forum.is_some() => true,
                    _ if let Some((_, folder)) = &folder => folder.holds(&row.chat, now) || is_open,
                    Show::Everything => true,
                    Show::Unread => row.chat.unread > 0 || is_open,
                    Show::Groups => row.chat.is_group,
                    Show::Communities => self.tabs[index].community_of(&row.chat.jid).is_some(),
                };
                // A group is found by the name of its community too.
                let community =
                    self.tabs[index].community_of(&row.chat.jid).and_then(|(community, _)| community.name.as_deref());
                let found = matches_query(&query, row)
                    || community.is_some_and(|name| format::contains_all_words(&format::fold(name), &query));
                if shown && found {
                    self.list.push(Entry { tab: index, row: position });
                }
            }
        }
        if self.scope == Scope::All && self.tabs.len() > 1 && forum.is_none() {
            // Each account's chats come ordered already; merge them the same way
            // (pinned ones first, then the most recent). The sort keeps ties in account order.
            let tabs = &self.tabs;
            self.list.sort_by(|a, b| {
                let (a, b) = (&tabs[a.tab].chats[a.row].chat, &tabs[b.tab].chats[b.row].chat);
                b.pinned.cmp(&a.pinned).then(b.last_timestamp.cmp(&a.last_timestamp))
            });
        }
        if self.show == Show::Communities && self.folder.is_none() && forum.is_none() {
            // The groups of a community stay together, the one for announcements first.
            let tabs = &self.tabs;
            self.list.sort_by_cached_key(|entry| {
                let tab = &tabs[entry.tab];
                let chat = &tab.chats[entry.row].chat;
                let place = tab.community_of(&chat.jid).map(|(community, group)| {
                    (format::fold(community.name.as_deref().unwrap_or("")), community.jid.clone(), !group.announcements)
                });
                (entry.tab, place, std::cmp::Reverse(chat.last_timestamp))
            });
        }
    }

    fn reload_thread(&mut self) {
        self.thread_stale = false;
        let Some(thread) = self.thread.as_mut() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == thread.account) else {
            self.thread = None;
            return;
        };
        match tab.handle.archive().page(&thread.chat, None, NEWEST_PAGE) {
            Ok(mut page) => {
                let marks = name_people(&mut page, tab);
                let quotes = name_quotes(&page, tab, &thread.chat);
                let first = thread.rows().first().map(|row| row.seq);
                let change = thread.merge_newest(page);
                // Where the service gives older history when asked, it lands before what is on
                // screen: the view is told how much, to stay where the reader is.
                if tab.profile.channel.caps().history_on_demand
                    && change != Change::Reset
                    && let Some(first) = first
                    && let Some(before) = thread.rows().iter().position(|row| row.seq == first)
                    && before > 0
                {
                    self.service.rows_came_before(before);
                }
                self.change = self.change.then(change);
                thread.mark_mentions(marks);
                thread.mark_quotes(quotes);
            }
            Err(error) => self.notice = Some(format!("Não foi possível ler as mensagens: {error}")),
        }
    }

    // -- from the user -------------------------------------------------------

    /// Shows the chats of every account, or of one. A scope that does not exist is ignored.
    pub fn set_scope(&mut self, scope: Scope) {
        let exists = match scope {
            Scope::All => true,
            Scope::Account(index) => index < self.tabs.len(),
        };
        if !exists || scope == self.scope {
            return;
        }
        self.drop_empty_drafts();
        self.scope = scope;
        self.forum = None;
        // A folder is of one account: it stays only while that account is in view.
        if let (Scope::Account(index), Some((account, _))) = (scope, &self.folder)
            && self.tabs[index].handle.id() != *account
        {
            self.folder = None;
        }
        // Read what the new scope needs now, so that the very next frame draws it.
        self.load_stale_chats();
        self.rebuild_list();
        self.sync_thread();
        self.mark_open_chat_read();
    }

    pub fn set_show(&mut self, show: Show) {
        if self.show != show || self.folder.is_some() {
            self.show = show;
            self.folder = None;
            self.rebuild_list();
        }
    }

    /// Narrows the list to a folder of the account at `tab`.
    pub fn set_folder(&mut self, tab: usize, id: &str) {
        let Some(account) = self.tabs.get(tab).filter(|tab| tab.folders.iter().any(|folder| folder.id == id)) else {
            return;
        };
        self.folder = Some((account.handle.id(), id.to_owned()));
        self.forum = None;
        self.rebuild_list();
    }

    /// The folder the list is narrowed to, with the position of its account, while it exists.
    pub fn folder_shown(&self) -> Option<(usize, &Folder)> {
        let (account, id) = self.folder.as_ref()?;
        let tab = self.tabs.iter().position(|tab| tab.handle.id() == *account)?;
        let folder = self.tabs[tab].folders.iter().find(|folder| folder.id == *id)?;
        Some((tab, folder))
    }

    /// The folders of the accounts in view, each with the position of its account. A folder
    /// of every unread chat is left out: the "Não lidas" filter already shows the same.
    pub fn folders_in_scope(&self) -> Vec<(usize, &Folder)> {
        let tabs = match self.scope {
            Scope::All => 0..self.tabs.len(),
            Scope::Account(index) => index..(index + 1).min(self.tabs.len()),
        };
        tabs.flat_map(|tab| self.tabs[tab].folders.iter().map(move |folder| (tab, folder)))
            .filter(|(_, folder)| !folder.is_every_unread())
            .collect()
    }

    /// Changes a folder of the account at `tab`, on the service.
    pub fn change_folder(&mut self, tab: usize, change: FolderChange) {
        if let Some(tab) = self.tabs.get(tab) {
            tab.handle.change_folder(change);
        }
    }

    /// Call after `search` changes.
    pub fn search_changed(&mut self) {
        self.rebuild_list();
    }

    /// The group whose topics the list shows, as the position of its account and its address.
    pub fn forum_shown(&self) -> Option<(usize, Jid)> {
        let (account, group) = self.forum.as_ref()?;
        let tab = self.tabs.iter().position(|tab| tab.handle.id() == *account)?;
        Some((tab, group.clone()))
    }

    /// Shows the topics of a group of the account at `tab` in the place of the chats, and
    /// asks the service for news of them.
    pub fn open_forum(&mut self, tab: usize, group: &Jid) {
        let Some(account) = self.tabs.get(tab).map(|tab| tab.handle.id()) else { return };
        self.forum = Some((account, group.clone()));
        self.search.clear();
        self.tabs[tab].handle.load_older(group);
        self.rebuild_list();
    }

    /// Back from the topics of a group to the list of chats.
    pub fn close_forum(&mut self) {
        if self.forum.take().is_some() {
            self.search.clear();
            self.rebuild_list();
        }
    }

    /// The row of the group a topic is in, of the account at `tab`.
    pub fn group_of(&self, tab: usize, topic: &Jid) -> Option<&ChatRow> {
        let group = topic.forum()?;
        self.tabs.get(tab)?.chats.iter().find(|row| row.chat.jid == group)
    }

    /// Opens a chat of the account at `tab`. In a list limited to another account this does nothing.
    pub fn open_chat(&mut self, tab: usize, jid: &Jid) {
        if tab >= self.tabs.len() || self.is_open(tab, jid) {
            return;
        }
        match self.scope {
            Scope::Account(on_screen) if on_screen != tab => return,
            Scope::Account(_) => {}
            Scope::All => self.all_selected = Some((self.tabs[tab].handle.id(), jid.clone())),
        }
        // The account remembers it too, for when the user goes to it.
        self.tabs[tab].selected = Some(jid.clone());
        self.drop_empty_drafts();
        self.list_stale = true;
        self.sync_thread();
        self.mark_open_chat_read();
    }

    /// Opens a chat of an account wherever the window is: what a click on a banner asks.
    pub fn show_chat(&mut self, account: AccountId, jid: &Jid) {
        let Some(tab) = self.tabs.iter().position(|tab| tab.handle.id() == account) else {
            return;
        };
        if matches!(self.scope, Scope::Account(on_screen) if on_screen != tab) {
            self.set_scope(Scope::Account(tab));
        }
        self.open_chat(tab, jid);
        // A topic is shown among the others of its group.
        if let Some(group) = jid.forum() {
            self.forum = Some((account, group));
            self.search.clear();
            self.rebuild_list();
        }
    }

    /// Leaves the open chat (Escape).
    pub fn close_chat(&mut self) {
        if let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) {
            let tab = &mut self.tabs[index];
            if tab.selected.as_ref() == Some(&jid) {
                tab.selected = None;
            }
        }
        self.all_selected = match self.scope {
            Scope::All => None,
            Scope::Account(_) => self.all_selected.take(),
        };
        // The chat that was open may have been kept in the list only because it was open.
        self.rebuild_list();
        self.sync_thread();
    }

    /// The next account the engine announces becomes the one on screen.
    pub fn follow_next_account(&mut self) {
        self.follow_new = true;
    }

    /// Makes the thread on screen the open chat's, reading it afresh only when the chat is another.
    fn sync_thread(&mut self) {
        let wanted = self.current_chat().map(|(index, jid)| (self.tabs[index].handle.id(), jid.clone()));
        let shown = self.thread.as_ref().map(|thread| (thread.account, thread.chat.clone()));
        if wanted == shown {
            return;
        }
        // What was on show belonged to the chat that is leaving the screen. A sound that
        // is playing plays on: the band at the top says so, and stops it.
        self.opened.leave_chat();
        self.opened.viewer = None;
        self.opened.stepped = None;
        // A search is about the chat it was made in.
        self.find = None;
        self.find_goal = None;
        // So are an answer being written and what was picked.
        self.jumped = None;
        self.replying = None;
        self.picked = None;
        self.revoke_asked = None;
        self.remove_asked = None;
        if let Some(place) = &wanted {
            self.service.chat_opened(place);
        }
        self.service.take_older_added();
        self.renamed.clear();
        self.thread = wanted.map(|(account, chat)| Thread::new(account, chat, self.clock.clone()));
        self.thread_stale = self.thread.is_some();
        self.change = Change::Nothing;
    }

    fn drop_empty_drafts(&mut self) {
        for tab in &mut self.tabs {
            tab.drafts.retain(|_, text| !text.is_empty());
        }
    }

    fn mark_open_chat_read(&self) {
        let Some((index, jid)) = self.current_chat() else {
            return;
        };
        let tab = &self.tabs[index];
        if tab.unread_in(jid) > 0 {
            tab.handle.mark_read(jid);
        }
    }

    /// Tells the engine what the user is looking at. Call every frame; it only
    /// speaks when something changed.
    pub fn sync_focus(&mut self, window_active: bool) {
        let open = self.current_chat();
        let account = match (open, self.scope) {
            (Some((index, _)), _) | (None, Scope::Account(index)) => self.tabs.get(index).map(|tab| tab.handle.id()),
            (None, Scope::All) => None,
        };
        let wanted = Focus { account, chat: open.map(|(_, jid)| jid.clone()), window_active };
        if wanted == self.focus {
            return;
        }
        let regained = window_active && !self.focus.window_active;
        self.focus = wanted.clone();
        self.workspace.set_focus(wanted);
        if regained {
            self.mark_open_chat_read();
        }
    }

    /// What the user is typing in the open chat.
    pub fn draft_mut(&mut self) -> Option<&mut String> {
        let (index, jid) = self.current_chat().map(|(index, jid)| (index, jid.clone()))?;
        Some(self.tabs[index].drafts.entry(jid).or_default())
    }

    /// Sends what is typed in the open chat. The engine stores it as pending at
    /// once and sends it when the account is online. Returns whether anything
    /// was sent.
    pub fn send_draft(&mut self) -> bool {
        if self.finish_edit() {
            return true;
        }
        let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) else {
            return false;
        };
        let tab = &mut self.tabs[index];
        if tab.hushed.contains(&jid) {
            return false;
        }
        let text = tab.drafts.get(&jid).map(|draft| draft.trim().to_owned()).unwrap_or_default();
        if text.is_empty() {
            return false;
        }
        let text = point_by_address(text, tab.pointing.remove(&jid).unwrap_or_default());
        let quote = self.replying.take().map(|replying| replying.quote);
        tab.links.send(&tab.handle, &jid, text, quote);
        tab.drafts.remove(&jid);
        self.service.sent();
        true
    }

    /// Who can be pointed at with "@" in the chat on screen: the members of the group, by
    /// name. `None` when it is not a group; empty until the server answers. The server is
    /// asked the first time, and again after a while when it did not answer.
    pub fn people_to_point_at(&mut self) -> Option<Vec<Person>> {
        let (index, jid) = self.current_chat().map(|(index, jid)| (index, jid.clone()))?;
        self.people_of(index, jid)
    }

    /// The same, for the chat the files in the sheet go to: for their captions.
    pub fn people_for_sheet(&mut self) -> Option<Vec<Person>> {
        let target = self.attach.sheet.as_ref()?.target.clone();
        let index = self.tabs.iter().position(|tab| tab.handle.id() == target.account)?;
        self.people_of(index, target.chat)
    }

    fn people_of(&mut self, index: usize, jid: Jid) -> Option<Vec<Person>> {
        if !jid.is_group() {
            return None;
        }
        self.ask_members_when_due(index, &jid);
        Some(self.tabs[index].members.get(&jid).cloned().unwrap_or_default())
    }

    /// Asks the server who is in a group when that is not known (again soon, if it does
    /// not answer) or was heard long ago: who may write there changes.
    fn ask_members_when_due(&mut self, index: usize, jid: &Jid) {
        let tab = &mut self.tabs[index];
        let known = tab.members.contains_key(jid);
        let since = tab.members_asked.get(jid).map(Instant::elapsed);
        let due = since.is_none_or(|since| since >= if known { MEMBERS_STALE } else { MEMBERS_AGAIN });
        if due && tab.link.is_online() {
            tab.members_asked.insert(jid.clone(), Instant::now());
            tab.handle.ask_group_members(jid);
        }
    }

    /// Whether the chat on screen is a group where only who runs it may write, and this
    /// account does not. Looking asks the server who is in the group, when that is not
    /// known or was heard long ago.
    pub fn hushed_here(&mut self) -> bool {
        let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) else {
            return false;
        };
        if !jid.is_group() {
            return false;
        }
        self.ask_members_when_due(index, &jid);
        self.tabs[index].hushed.contains(&jid)
    }

    /// The user chose somebody from the list while writing in the chat on screen.
    pub fn point_at(&mut self, person: Person) {
        if let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) {
            let chosen = self.tabs[index].pointing.entry(jid).or_default();
            if !chosen.contains(&person) {
                chosen.push(person);
            }
        }
    }

    // -- changing what was sent ------------------------------------------------

    /// Whether the box of the chat on screen holds the words of a sent message being rewritten.
    pub fn editing_here(&self) -> bool {
        match (&self.editing, self.current_chat()) {
            (Some(editing), Some((index, jid))) => {
                self.tabs[index].handle.id() == editing.account && *jid == editing.chat
            }
            _ => false,
        }
    }

    /// Puts the words of a sent message of the chat on screen in the box, to be rewritten.
    /// What was being typed there is kept and comes back afterwards.
    pub fn begin_edit(&mut self, id: &MessageId, text: &str) {
        self.cancel_edit();
        let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) else {
            return;
        };
        // Words the service dressed in its own way come to the box with the signs that
        // say the same, so that rewriting them does not undress them.
        let spans = self.thread.as_ref().and_then(|thread| {
            let message = thread.rows().iter().map(|row| &row.message).find(|message| message.id == *id)?;
            Some(message.extra.as_ref()?.spans.clone()).filter(|spans| !spans.is_empty())
        });
        let text = spans.map_or_else(|| text.to_owned(), |spans| zapspace_model::markup::write(text, &spans));
        let tab = &mut self.tabs[index];
        let kept = tab.drafts.insert(jid.clone(), text.clone()).unwrap_or_default();
        self.editing = Some(Editing { account: tab.handle.id(), chat: jid, id: id.clone(), was: text, kept });
    }

    /// Leaves the message as it is and gives the box back what was being typed.
    pub fn cancel_edit(&mut self) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.handle.id() == editing.account) {
            if editing.kept.is_empty() {
                tab.drafts.remove(&editing.chat);
            } else {
                tab.drafts.insert(editing.chat, editing.kept);
            }
        }
    }

    /// Asks for the message being rewritten to say what is in the box now. Words that are
    /// the same, or none at all, change nothing. Returns whether there was a message being
    /// rewritten in the chat on screen.
    fn finish_edit(&mut self) -> bool {
        if !self.editing_here() {
            return false;
        }
        let Some(editing) = self.editing.clone() else {
            return false;
        };
        if let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == editing.account) {
            let text = tab.drafts.get(&editing.chat).map(|draft| draft.trim().to_owned()).unwrap_or_default();
            if !text.is_empty() && text != editing.was.trim() {
                tab.handle.edit_message(&editing.chat, &editing.id, &text);
            }
        }
        self.cancel_edit();
        true
    }

    /// Takes back, for everyone, a sent message of the chat on screen.
    pub fn revoke_message(&mut self, id: &MessageId) {
        if self.editing.as_ref().is_some_and(|editing| editing.id == *id) {
            self.cancel_edit();
        }
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.revoke_message(chat, id);
        }
    }

    /// The picked messages, when every one of them can be taken out of this account's
    /// own copy of the chat and they are not too many for one go.
    pub fn picked_removable(&self) -> Option<Vec<MessageId>> {
        let picked = self.picked_messages();
        let fine = !picked.is_empty()
            && picked.len() <= REVOKE_MOST
            && picked.len() == self.picked.as_ref().map_or(0, Vec::len)
            && picked.iter().all(can_remove);
        fine.then(|| picked.into_iter().map(|message| message.id).collect())
    }

    /// Asks the user whether these messages of the chat on screen are to go from this
    /// account only. Nothing is sent before [`Model::confirm_remove`].
    pub fn ask_remove(&mut self, ids: Vec<MessageId>) {
        if !ids.is_empty() && self.current_chat().is_some() {
            self.remove_asked = Some(ids);
        }
    }

    /// Takes the messages the user was asked about out of this account's own copy of
    /// the chat on screen. The others in the chat keep them.
    pub fn confirm_remove(&mut self) {
        let Some(ids) = self.remove_asked.take() else {
            return;
        };
        if self.editing.as_ref().is_some_and(|editing| ids.contains(&editing.id)) {
            self.cancel_edit();
        }
        if self.replying.as_ref().is_some_and(|replying| ids.contains(&replying.quote.id)) {
            self.replying = None;
        }
        if let Some((tab, chat)) = self.current_chat() {
            for id in &ids {
                self.tabs[tab].handle.remove_message(chat, id);
            }
        }
        // What was picked for this is done with.
        if self.picked.as_ref().is_some_and(|picked| picked.iter().all(|id| ids.contains(id))) {
            self.picked = None;
        }
    }

    /// The picked messages, when every one of them can be taken back for everyone and
    /// they are not too many for one go.
    pub fn picked_revocable(&self) -> Option<Vec<MessageId>> {
        let picked = self.picked_messages();
        let now = Timestamp::now();
        let fine = !picked.is_empty()
            && picked.len() <= REVOKE_MOST
            && picked.len() == self.picked.as_ref().map_or(0, Vec::len)
            && picked.iter().all(|message| can_revoke(message, now));
        fine.then(|| picked.into_iter().map(|message| message.id).collect())
    }

    /// Asks the user whether these messages of the chat on screen are to be taken back
    /// for everyone. Nothing is sent before [`Model::confirm_revoke`].
    pub fn ask_revoke(&mut self, ids: Vec<MessageId>) {
        if !ids.is_empty() && self.current_chat().is_some() {
            self.revoke_asked = Some(ids);
        }
    }

    /// Takes back, for everyone, the messages the user was asked about.
    pub fn confirm_revoke(&mut self) {
        let Some(ids) = self.revoke_asked.take() else {
            return;
        };
        for id in &ids {
            self.revoke_message(id);
        }
        // What was picked for this is done with.
        if self.picked.as_ref().is_some_and(|picked| picked.iter().all(|id| ids.contains(id))) {
            self.picked = None;
        }
    }

    /// Makes the next text of the chat on screen an answer to one of its messages.
    pub fn begin_reply(&mut self, id: &MessageId) {
        self.cancel_edit();
        let Some(row) = self.thread.as_ref().and_then(|thread| thread.rows().iter().find(|row| row.message.id == *id))
        else {
            return;
        };
        let message = &row.message;
        let who = if message.from_me {
            "Você".to_owned()
        } else {
            let named = message.sender_name.clone().filter(|name| !name.trim().is_empty());
            named.or_else(|| format::phone_text(&message.sender)).unwrap_or_else(|| message.sender.user().to_owned())
        };
        self.replying = Some(Replying::to(message, Quote::of(message), who, None));
    }

    /// Answers a message somebody wrote in the group on screen in the chat with that
    /// person alone: the chat opens (it is made, when there was none) with the message
    /// quoted over the text box, and what is sent from there says which group it is of.
    /// Giving up the answer leaves the chat open. Returns whether the chat opened.
    pub fn reply_privately(&mut self, id: &MessageId) -> bool {
        self.cancel_edit();
        let Some(thread) = self.thread.as_ref() else {
            return false;
        };
        let Some(message) = thread.rows().iter().map(|row| &row.message).find(|message| message.id == *id) else {
            return false;
        };
        if !Quote::can_go_private(message) {
            return false;
        }
        let Some(index) = self.tabs.iter().position(|tab| tab.handle.id() == thread.account) else {
            return false;
        };
        let tab = &self.tabs[index];
        let (account, archive) = (tab.handle.id(), tab.handle.archive().clone());
        let named = message.sender_name.clone().filter(|name| !name.trim().is_empty());
        let who = named
            .or_else(|| mentioned(&archive, tab.profile.phone.as_deref(), message.sender.user()))
            .or_else(|| format::phone_text(&message.sender))
            .unwrap_or_else(|| message.sender.user().to_owned());
        let place = place_name(tab, &message.chat);
        let replying = Replying::to(message, Quote::from_elsewhere(message), who.clone(), place);
        let chat = chat_with(&archive, &message.sender);
        if let Err(error) = archive.ensure_chat(&chat, Timestamp::now()) {
            self.notice = Some(format!("Não foi possível abrir a conversa com {who}: {error}"));
            return false;
        }
        // The list is read again first: the chat may have just been made.
        self.tabs[index].chats_stale = true;
        self.tabs[index].loaded_at = None;
        self.refresh();
        self.show_chat(account, &chat);
        if !self.is_open(index, &chat) {
            return false;
        }
        self.replying = Some(replying);
        true
    }

    /// Brings into sight the message of the chat on screen that an answer was given to,
    /// reading the history back to it if need be.
    pub fn show_message(&mut self, id: &MessageId) {
        // One answered from another chat (a message of a group, answered in private) is
        // shown where it is: that chat opens.
        let quote = self.thread.as_ref().and_then(|thread| {
            let answers = thread.rows().iter().filter_map(|row| row.message.quote.as_ref());
            Some((thread.account, answers.filter(|quote| quote.id == *id).find_map(|quote| quote.origin.clone())?))
        });
        if let Some((account, origin)) = quote {
            let known = self.tabs.iter().find(|tab| tab.handle.id() == account).is_some_and(|tab| {
                matches!(tab.handle.archive().message(&origin, id), Ok(Some(_)))
                    && tab.chats.iter().any(|row| row.chat.jid == origin)
            });
            if !known {
                self.notice = Some("A mensagem respondida não está guardada neste Mac.".to_owned());
                return;
            }
            self.show_chat(account, &origin);
        }
        let Some((tab, chat)) = self.current_chat() else {
            return;
        };
        let Ok(Some(stored)) = self.tabs[tab].handle.archive().message(chat, id) else {
            self.notice = Some("A mensagem respondida não está guardada neste Mac.".to_owned());
            return;
        };
        let key = (stored.message.timestamp, stored.seq);
        if self.thread_stale {
            self.reload_thread();
        }
        while self.thread.as_ref().is_some_and(|thread| thread.rows().first().is_none_or(|row| row.key() > key))
            && self.load_older_by(FIND_PAGE) > 0
        {}
        self.find_goal = Some(key.1);
        self.jumped = Some((key.1, Instant::now()));
    }

    /// Picks a message of the chat on screen to be sent on with others, or lets go of it.
    /// Letting go of the last one ends the picking.
    pub fn toggle_pick(&mut self, id: &MessageId) {
        let picked = self.picked.get_or_insert_with(Vec::new);
        match picked.iter().position(|known| known == id) {
            Some(index) => {
                picked.remove(index);
            }
            None => picked.push(id.clone()),
        }
        if picked.is_empty() {
            self.picked = None;
        }
    }

    /// Picks all of these messages, or lets go of them when all were picked already. Those
    /// that cannot be picked are passed over.
    pub fn pick_all(&mut self, ids: &[MessageId]) {
        let Some(thread) = &self.thread else {
            return;
        };
        let can = |id: &MessageId| thread.rows().iter().any(|row| row.message.id == *id && can_pick(&row.message));
        let ids: Vec<&MessageId> = ids.iter().filter(|id| can(id)).collect();
        let picked = self.picked.get_or_insert_with(Vec::new);
        if ids.iter().all(|id| picked.contains(id)) {
            picked.retain(|known| !ids.contains(&known));
        } else {
            for id in ids {
                if !picked.contains(id) {
                    picked.push(id.clone());
                }
            }
        }
        if picked.is_empty() {
            self.picked = None;
        }
    }

    /// Picks every message from the last one picked to `id`, both ends included, whichever
    /// comes first, along with what was picked before. Those that cannot be picked are
    /// passed over. With nothing picked yet, or the last one no longer among the messages
    /// that were read, it is `id` alone.
    pub fn pick_through(&mut self, id: &MessageId) {
        let ends = self.picked.as_ref().and_then(|picked| picked.last()).zip(self.thread.as_ref()).and_then(
            |(last, thread)| {
                let place = |id: &MessageId| thread.rows().iter().position(|row| row.message.id == *id);
                Some((place(last)?, place(id)?))
            },
        );
        let (Some((from, to)), Some(picked), Some(thread)) = (ends, &mut self.picked, &self.thread) else {
            if self.picked.as_ref().is_none_or(|picked| !picked.contains(id)) {
                self.toggle_pick(id);
            }
            return;
        };
        // Photos drawn together are one thing to click: the whole of them is in the stretch.
        let stretch = thread.album_around(from.min(to)).start..thread.album_around(from.max(to)).end;
        for row in &thread.rows()[stretch] {
            if can_pick(&row.message) && !picked.contains(&row.message.id) {
                picked.push(row.message.id.clone());
            }
        }
        // The next stretch starts where this one ended.
        if let Some(index) = picked.iter().position(|known| known == id) {
            let last = picked.remove(index);
            picked.push(last);
        }
    }

    /// The picked messages in the order of the conversation, as they are sent on.
    pub fn picked_messages(&self) -> Vec<Message> {
        let (Some(picked), Some(thread)) = (&self.picked, &self.thread) else {
            return Vec::new();
        };
        thread.rows().iter().filter(|row| picked.contains(&row.message.id)).map(|row| row.message.clone()).collect()
    }

    /// Sends a message of the chat on screen on to other chats of the same account.
    pub fn forward(&mut self, id: &MessageId, to: &[Jid]) {
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.forward(chat, id, to);
        }
    }

    // -- who a message reached -------------------------------------------------

    /// Opens what is known of who a message of the chat on screen, sent from here, reached.
    pub fn ask_reached(&mut self, id: &MessageId) {
        let Some((index, chat)) = self.current_chat().map(|(index, chat)| (index, chat.clone())) else {
            return;
        };
        let archive = self.tabs[index].handle.archive();
        let Ok(Some(stored)) = archive.message(&chat, id) else {
            return;
        };
        let full = |at: Option<Timestamp>| at.map(|at| self.clock.full(at));
        let people = archive
            .receipts(&chat, id)
            .unwrap_or_default()
            .into_iter()
            .map(|reached| ReachedLine {
                name: reached
                    .name
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| reached.phone.as_deref().map(format::pretty_digits))
                    .or_else(|| format::phone_text(&reached.who))
                    .unwrap_or_else(|| "Contato".to_owned()),
                delivered: full(reached.delivered),
                read: full(reached.read),
                played: full(reached.played),
            })
            .collect();
        self.reached =
            Some(ReachedInfo { group: chat.is_group(), sent: self.clock.full(stored.message.timestamp), people });
    }

    // -- contact cards ---------------------------------------------------------

    /// Everybody whose card can be sent from the chat on screen: the address book of its
    /// account, and the people it talks to, each once, by name.
    pub fn cards_to_share(&self) -> Vec<Card> {
        let Some((tab, _)) = self.current_chat() else {
            return Vec::new();
        };
        let tab = &self.tabs[tab];
        let mut known = std::collections::HashSet::new();
        let mut cards = Vec::new();
        let digits_of = |jid: &Jid| {
            (jid.server() == "s.whatsapp.net"
                && !jid.user().is_empty()
                && jid.user().bytes().all(|b| b.is_ascii_digit()))
            .then(|| jid.user().to_owned())
        };
        for contact in tab.handle.archive().address_book().unwrap_or_default() {
            let Some(phone) =
                contact.phone.clone().filter(|phone| !phone.is_empty()).or_else(|| digits_of(&contact.jid))
            else {
                continue;
            };
            let Some(name) = contact.name.or(contact.push_name).filter(|name| !name.trim().is_empty()) else {
                continue;
            };
            if known.insert(phone.clone()) {
                cards.push(Card { name, phone });
            }
        }
        for row in &tab.chats {
            if let Some(phone) = digits_of(&row.chat.jid)
                && known.insert(phone.clone())
            {
                cards.push(Card { name: row.title.clone(), phone });
            }
        }
        cards.sort_by_cached_key(|card| format::fold(&card.name));
        cards
    }

    /// Sends the cards of these people to the chat on screen, one message each.
    pub fn share_contacts(&mut self, cards: &[Card]) {
        if let Some((tab, chat)) = self.current_chat().map(|(tab, chat)| (tab, chat.clone()))
            && !self.tabs[tab].hushed.contains(&chat)
        {
            for card in cards {
                self.tabs[tab].handle.send_contact(&chat, &card.name, &card.phone);
            }
        }
    }

    /// Opens the chat with the person of a contact card somebody sent, from the account
    /// of the chat on screen.
    pub fn chat_with_card(&mut self, phone: &str) {
        if let Some((tab, _)) = self.current_chat() {
            self.start_chat(tab, phone);
        }
    }

    // -- attachments ---------------------------------------------------------

    /// Where an attachment would go if the user chose one now: the chat on screen.
    pub fn attach_target(&self) -> Option<Target> {
        let (index, jid) = self.current_chat()?;
        if self.tabs[index].hushed.contains(jid) {
            return None;
        }
        Some(Target { account: self.tabs[index].handle.id(), chat: jid.clone() })
    }

    /// Where a photo or a video goes to be published as the status of an account.
    pub fn status_target(account: AccountId) -> Target {
        Target { account, chat: Jid::new(Jid::STATUS) }
    }

    /// The name of a chat and of the number it belongs to, and that number's colour, for the sheet.
    pub fn describe(&self, target: &Target) -> Option<(String, &AccountProfile)> {
        let tab = self.tabs.iter().find(|tab| tab.handle.id() == target.account)?;
        if target.chat.is_status() {
            return Some(("Meu status".to_owned(), &tab.profile));
        }
        let title = tab.chats.iter().find(|row| row.chat.jid == target.chat).map_or_else(
            || format::phone_text(&target.chat).unwrap_or_else(|| target.chat.user().to_owned()),
            |row| row.title.clone(),
        );
        Some((title, &tab.profile))
    }

    /// Puts files in the sheet of `target`. The worker looks at them; the sheet shows them meanwhile.
    pub fn attach_files(&mut self, target: &Target, sources: Vec<Source>) {
        if sources.is_empty() {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == target.account) else {
            return;
        };
        let work = match tab.handle.outbox_dir() {
            Ok(dir) => dir,
            Err(error) => {
                self.notice = Some(format!("Não foi possível preparar a pasta de envio: {error}"));
                return;
            }
        };
        if target.chat.is_status() {
            // Who will see it is shown in the sheet: asked anew each time, the rule may have changed.
            self.status_reach.remove(&target.account);
            tab.handle.ask_status_reach();
        }
        let once_offered = tab.profile.channel.caps().view_once;
        match self.attach.stage(target, sources, &work) {
            Ok(staged) => {
                for item in self.attach.sheet.iter_mut().flat_map(|sheet| sheet.items.iter_mut()) {
                    item.once_offered = once_offered;
                }
                self.tasks.extend(staged.tasks);
                if staged.left_out > 0 {
                    let left_out = match staged.left_out {
                        1 => "1 ficou de fora".to_owned(),
                        many => format!("{many} ficaram de fora"),
                    };
                    self.notice = Some(format!("Dá para enviar até {MAX_ITEMS} arquivos por vez: {left_out}."));
                }
            }
            Err(reason) => self.notice = Some(reason),
        }
    }

    /// The outbox folder of the account the sheet is for.
    fn sheet_outbox(&mut self) -> Option<(AccountHandle, PathBuf)> {
        let account = self.attach.sheet.as_ref()?.target.account;
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) else {
            self.attach.close();
            self.notice = Some("Este número não está mais no ZapSpace.".to_owned());
            return None;
        };
        match tab.handle.outbox_dir() {
            Ok(dir) => Some((tab.handle.clone(), dir)),
            Err(error) => {
                self.notice = Some(format!("Não foi possível preparar a pasta de envio: {error}"));
                None
            }
        }
    }

    /// Sends what is ready in the sheet and closes it. The files are made ready, and handed to the
    /// account one after the other, by the worker; `fonts` draws the text of edited pictures.
    pub fn send_sheet(&mut self, fonts: Option<&Fonts>) {
        let Some((handle, outbox)) = self.sheet_outbox() else {
            return;
        };
        match self.attach.take_jobs(fonts) {
            Ok((target, jobs)) => {
                self.tasks.extend(jobs.into_iter().map(|job| {
                    Task::Dispatch(Box::new(Dispatch {
                        job,
                        handle: handle.clone(),
                        chat: target.chat.clone(),
                        outbox: outbox.clone(),
                        workspace: self.workspace.clone(),
                    }))
                }));
            }
            Err(reason) => self.notice = Some(reason),
        }
    }

    /// Opens the sticker panel, or closes it.
    pub fn toggle_stickers(&mut self) {
        if self.shelf.open {
            self.shelf.close();
        } else {
            let task = self.shelf.open(&self.workspace);
            self.tasks.push(task);
        }
    }

    /// The picture of a sticker is about to be drawn: has it read, once.
    pub fn want_sticker_preview(&mut self, id: i64) {
        self.tasks.extend(self.shelf.want(&self.workspace, id));
    }

    /// Sends a sticker of the library to the chat on screen, from the number it belongs to.
    pub fn send_sticker(&mut self, id: i64) {
        let Some(target) = self.attach_target() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == target.account) else {
            return;
        };
        match tab.handle.outbox_dir() {
            Ok(outbox) => self.tasks.push(Task::SendSticker(Box::new(FromLibrary {
                id,
                handle: tab.handle.clone(),
                chat: target.chat,
                outbox,
                workspace: self.workspace.clone(),
            }))),
            Err(error) => self.notice = Some(format!("Não foi possível preparar a pasta de envio: {error}")),
        }
    }

    /// The user asked for the file of a message of the chat on screen: to see it, hear it,
    /// have the system show it or keep a copy.
    pub fn open_media(&mut self, message: &Message, part: MediaPart, want: Want) {
        let Some(target) = self.attach_target() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == target.account) else {
            return;
        };
        let key = MediaKey { account: target.account, chat: target.chat.clone(), id: message.id.clone(), part };
        if self.opened.ask(key, want, message) {
            tab.handle.fetch_media(&target.chat, &message.id, part);
        }
    }

    /// The user opened something of the chat on screen that was sent to be seen a single
    /// time: it is shown or played as its kind is, and from then on it is gone.
    pub fn open_once(&mut self, message: &Message) {
        let Some((want, part)) = Want::by_default(message).filter(|_| message.can_open_once()) else {
            return;
        };
        let Some(target) = self.attach_target() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == target.account) else {
            return;
        };
        if !tab.link.is_online() {
            // Nothing is spent on a try that cannot work.
            self.notice = Some("Conecte a conta para abrir: uma visualização única é baixada na hora.".to_owned());
            return;
        }
        let key = MediaKey { account: target.account, chat: target.chat.clone(), id: message.id.clone(), part };
        if self.opened.is_waiting(&key) {
            return;
        }
        if self.opened.ask(key.clone(), want, message) {
            self.once_asked.insert(key);
            tab.handle.fetch_media(&target.chat, &message.id, part);
        }
    }

    /// Deletes the files of what was seen a single time and is no longer on show or playing.
    pub fn sweep_once(&mut self) {
        if self.once_files.is_empty() {
            return;
        }
        let opened = &self.opened;
        self.once_files.retain(|(key, path)| {
            if opened.holds(key, path) {
                return true;
            }
            // The sound made ready to be played sits beside it.
            let _ = std::fs::remove_file(path.with_extension("wav"));
            let _ = std::fs::remove_file(path);
            false
        });
    }

    /// The user asked to have what is said in a sound of the chat on screen written down.
    /// Its file is brought as it is to be played; the words come with the conversation
    /// once they are kept (see [`crate::scribe`]).
    pub fn transcribe_media(&mut self, message: &Message) {
        let Some(target) = self.attach_target() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == target.account) else {
            return;
        };
        let key = MediaKey {
            account: target.account,
            chat: target.chat.clone(),
            id: message.id.clone(),
            part: MediaPart::Main,
        };
        // The recognizer here reads a model that has not been brought: the user is asked,
        // and the sound waits for it.
        if self.scribe.needs_model() {
            self.want_speech(Some(key));
            return;
        }
        if self.scribe.ask(key) {
            tab.handle.fetch_media(&target.chat, &message.id, MediaPart::Main);
        }
    }

    /// The model the recognizer reads is needed: the window that offers to bring it is
    /// shown, and `key`, a sound the user asked for, waits for it.
    fn want_speech(&mut self, key: Option<MediaKey>) {
        if self.scribe.model_file().is_none() {
            return;
        }
        if let Some(key) = key
            && !self.speech_waiting.contains(&key)
        {
            self.speech_waiting.push(key);
        }
        if matches!(self.speech, crate::speech::Stage::Quiet) {
            self.speech = crate::speech::Stage::Asked;
        }
        self.speech_shown = true;
    }

    /// An account was set to have its sounds written down by themselves: where that needs
    /// the model and it is not there, the user is offered it.
    pub fn speech_for_arrivals(&mut self) {
        if self.scribe.needs_model() {
            self.want_speech(None);
        }
    }

    /// "Download": the user wants the model brought (or wants it tried again).
    pub fn bring_speech(&mut self) {
        let Some(file) = self.scribe.model_file().map(std::path::Path::to_owned) else {
            return;
        };
        if matches!(self.speech, crate::speech::Stage::Bringing(_)) {
            return;
        }
        let bringing = crate::speech::Bringing::default();
        // The demonstration talks to nobody, unless the file was named for it to be tried.
        let pretend = self.pretend_sound && !crate::speech::named();
        self.speech_orders.push(crate::speech::Order { file, bringing: bringing.clone(), pretend });
        self.speech = crate::speech::Stage::Bringing(bringing);
    }

    /// The user gave the bringing up. It ends when the background says so.
    pub fn cancel_speech(&mut self) {
        if let crate::speech::Stage::Bringing(bringing) = &self.speech {
            bringing.cancel();
        }
    }

    /// The window about the model is closed. A bringing under way goes on, and is told of
    /// when it ends; a question left unanswered is a no.
    pub fn hide_speech(&mut self) {
        self.speech_shown = false;
        if !matches!(self.speech, crate::speech::Stage::Bringing(_)) {
            self.speech = crate::speech::Stage::Quiet;
            self.speech_waiting.clear();
        }
    }

    /// The bringings of the model the background is to do.
    pub fn take_speech_orders(&mut self) -> Vec<crate::speech::Order> {
        std::mem::take(&mut self.speech_orders)
    }

    /// The bringing of the model ended: with it here, the sounds that waited go.
    fn speech_ended(&mut self, outcome: Result<(), crate::speech::Stopped>) {
        use crate::speech::{Stage, Stopped};

        if !matches!(self.speech, Stage::Bringing(_)) {
            return;
        }
        match outcome {
            Ok(()) => {
                self.speech = Stage::Quiet;
                self.speech_shown = false;
                self.scribe.model_arrived();
                self.notice = Some("O modelo de fala está pronto: os áudios já podem ser transcritos.".to_owned());
                for key in std::mem::take(&mut self.speech_waiting) {
                    let tab = self.tabs.iter().find(|tab| tab.handle.id() == key.account);
                    if let Some(tab) = tab
                        && self.scribe.ask(key.clone())
                    {
                        tab.handle.fetch_media(&key.chat, &key.id, MediaPart::Main);
                    }
                }
                self.write_down_arrived();
            }
            Err(Stopped::By(trouble)) => {
                // With its window closed, a line says it; the window says it when it is open.
                if !self.speech_shown {
                    self.notice = Some(trouble.text().to_owned());
                }
                self.speech = Stage::Failed(trouble);
            }
            Err(stopped) => {
                self.speech = Stage::Quiet;
                self.speech_shown = false;
                self.speech_waiting.clear();
                if stopped == Stopped::Pretended {
                    self.notice = Some("A demonstração não baixa nada: o modelo de fala continua faltando.".to_owned());
                }
            }
        }
    }

    /// Asks for the files of the sounds that arrived and are to be written down by
    /// themselves, as many as there is room for (see [`crate::scribe`]). The rest wait for
    /// one of these to be done.
    fn write_down_arrived(&mut self) {
        while let Some(key) = self.scribe.next() {
            match self.tabs.iter().find(|tab| tab.handle.id() == key.account) {
                // Nobody asked to open it: a file the servers let go of is not asked of the phone.
                Some(tab) => tab.handle.fetch_media_unasked(&key.chat, &key.id, MediaPart::Main),
                None => self.scribe.forget(key.account),
            }
        }
    }

    /// Has the voice notes and audios that arrive for an account written down by
    /// themselves, or not any more. It is kept with the account's name and colour.
    pub fn set_transcribe(&mut self, tab: usize, on: bool) {
        let Some(tab) = self.tabs.get(tab) else {
            return;
        };
        let id = tab.handle.id();
        if tab.profile.transcribe == on {
            return;
        }
        if let Err(error) = self.workspace.set_transcribe(id, on) {
            self.notice = Some(format!("Não foi possível salvar a transcrição automática: {error}"));
            return;
        }
        if on {
            self.speech_for_arrivals();
        } else {
            self.scribe.leave(id);
        }
    }

    /// The user clicked a place in the bars of a sound of the chat on screen, `to` of the
    /// way through it (0 to 1): it goes on from there, or starts there.
    pub fn seek_media(&mut self, message: &Message, part: MediaPart, to: f32) {
        let Some(target) = self.attach_target() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == target.account) else {
            return;
        };
        let key = MediaKey { account: target.account, chat: target.chat.clone(), id: message.id.clone(), part };
        if self.opened.ask_at(key, message, to) {
            tab.handle.fetch_media(&target.chat, &message.id, part);
        }
    }

    /// The sound that plays on after its chat left the screen: whose chat it is of, by the
    /// best name known, and how far it is, from 0 to 1. `None` while its chat is on screen
    /// (its own bars show it there) and for the sound of a status.
    pub fn sound_elsewhere(&mut self) -> Option<SoundElsewhere> {
        let (key, done) = self.opened.playing()?;
        if key.chat == Jid::new(Jid::STATUS) {
            return None;
        }
        let (account, chat) = (key.account, key.chat.clone());
        if self
            .current_chat()
            .is_some_and(|(tab, on_screen)| self.tabs[tab].handle.id() == account && *on_screen == chat)
        {
            return None;
        }
        // The name is read from the archive once for each sound, not for each frame.
        if !self.sound_named.as_ref().is_some_and(|(of, at, _)| *of == account && *at == chat) {
            self.sound_named = Some((account, chat.clone(), self.caller_name(account, &chat)));
        }
        let name = self.sound_named.as_ref().map(|(_, _, name)| name.clone())?;
        Some(SoundElsewhere { account, chat, name, done })
    }

    /// Where the picture or video on show stands among the ones of its chat (1 is the
    /// oldest) and how many there are.
    pub fn viewed_place(&self) -> Option<(u64, u64)> {
        let key = &self.opened.viewer.as_ref().filter(|viewer| !viewer.once)?.key;
        let tab = self.tabs.iter().find(|tab| tab.handle.id() == key.account)?;
        tab.handle.archive().picture_place(&key.chat, &key.id).ok()
    }

    /// The message of the picture or video on show, when it can be sent on to other chats:
    /// one of the chat on screen (the sheet sends from there), that reached the server.
    pub fn viewed_forwardable(&self) -> Option<Message> {
        let key = &self.opened.viewer.as_ref().filter(|viewer| !viewer.once)?.key;
        let (index, chat) = self.current_chat()?;
        let tab = &self.tabs[index];
        if tab.handle.id() != key.account || *chat != key.chat {
            return None;
        }
        let message = tab.handle.archive().message(&key.chat, &key.id).ok()??.message;
        let there = !matches!(message.status, DeliveryStatus::Pending | DeliveryStatus::Failed) || !message.from_me;
        let plain = !matches!(message.kind, zapspace_model::MessageKind::Revoked | zapspace_model::MessageKind::System);
        (there && plain).then_some(message)
    }

    /// Takes the viewer to the picture or video beside the one on show, the way the chat
    /// is read: the one before, or with `newer` the one after. Returns whether there is one.
    pub fn step_viewer(&mut self, newer: bool) -> bool {
        let Some(viewer) = self.opened.viewer.as_ref() else {
            return false;
        };
        let (account, chat) = (viewer.key.account, viewer.key.chat.clone());
        let from = self.opened.stepped.clone().unwrap_or_else(|| viewer.key.id.clone());
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) else {
            return false;
        };
        let Ok(Some((found, ..))) = tab.handle.archive().picture_beside(&chat, &from, newer) else {
            return false;
        };
        let Some((want, part)) = Want::by_default(&found.message) else {
            return false;
        };
        let key = MediaKey { account, chat: chat.clone(), id: found.message.id.clone(), part };
        self.opened.stepped = Some(found.message.id.clone());
        if self.opened.ask(key, want, &found.message) {
            tab.handle.fetch_media(&chat, &found.message.id, part);
        }
        true
    }

    // -- statuses ("stories") ---------------------------------------------------

    /// Reads what people posted in the last day, of every account.
    fn reload_stories(&mut self) {
        let since = Timestamp::from_millis(Timestamp::now().as_millis() - zapspace_core::STORY_LIFE.as_millis() as i64);
        let on_show = self
            .watching
            .and_then(|watching| self.stories.get(watching.story))
            .map(|story| (story.account, story.sender.clone(), self.watching.map_or(0, |watching| watching.item)));
        let mut stories: Vec<Story> = Vec::new();
        self.stories_seen.clear();
        for tab in &self.tabs {
            let account = tab.handle.id();
            if let Ok(seen) = tab.handle.archive().stories_seen() {
                self.stories_seen.extend(seen.into_iter().map(|id| (account, id)));
            }
            let Ok(posts) = tab.handle.archive().stories(since) else {
                continue;
            };
            for post in posts {
                let mine = post.message.from_me;
                let found = stories.iter_mut().find(|story| {
                    story.account == account
                        && if mine { story.items[0].message.from_me } else { story.sender == post.message.sender }
                });
                match found {
                    Some(story) => story.items.push(post),
                    None => {
                        let sender = post.message.sender.clone();
                        let name = if mine {
                            "Meu status".to_owned()
                        } else {
                            post.message
                                .sender_name
                                .clone()
                                .filter(|name| !name.trim().is_empty())
                                .or_else(|| format::phone_text(&sender))
                                .unwrap_or_else(|| "Contato".to_owned())
                        };
                        stories.push(Story {
                            account,
                            initials: format::initials(&name),
                            tint: format::tint_index(&sender, AVATAR_COLORS),
                            name,
                            sender,
                            items: vec![post],
                        });
                    }
                }
            }
        }
        let newest = |story: &Story| story.items.last().map_or(Timestamp::ZERO, |post| post.message.timestamp);
        stories.sort_by_key(|story| std::cmp::Reverse(newest(story)));
        self.stories = stories;
        // What is on show stays on show, if it is still there.
        self.watching = on_show.and_then(|(account, sender, item)| {
            let story = self.stories.iter().position(|story| story.account == account && story.sender == sender)?;
            Some(Watching { story, item: item.min(self.stories[story].items.len() - 1) })
        });
    }

    // -- a status of words ---------------------------------------------------------

    /// Opens the sheet where a status of words is written for `account`.
    pub fn write_status(&mut self, account: AccountId) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) else {
            return;
        };
        // Who will see it is shown in the sheet: asked anew each time, the rule may have changed.
        self.status_reach.remove(&account);
        tab.handle.ask_status_reach();
        self.close_status_draft();
        self.status_draft = Some(StatusDraft {
            account,
            text: String::new(),
            page: Page::None,
            dropped: None,
            serial: 0,
            cancel: Cancel::new(),
        });
    }

    /// Gives up on the status being written.
    pub fn close_status_draft(&mut self) {
        if let Some(draft) = self.status_draft.take() {
            draft.cancel.cancel();
        }
    }

    /// The words of the status changed: the page shown is that of their first address.
    pub fn status_text_changed(&mut self) {
        let Some(draft) = self.status_draft.as_mut() else {
            return;
        };
        let shown = format::links(&draft.text).first().map(|link| draft.text[link.bytes.clone()].to_owned());
        let shown = shown.filter(|shown| draft.dropped.as_ref() != Some(shown));
        if shown.as_deref() == draft.page.shown() {
            return;
        }
        // Whatever was being asked is of no use any more.
        draft.cancel.cancel();
        draft.cancel = Cancel::new();
        draft.serial += 1;
        draft.page = match shown {
            Some(shown) => Page::Resting { shown, since: Instant::now() },
            None => Page::None,
        };
    }

    /// Asks for the page of the address once the typing has rested. Returns how soon to
    /// look again, while there is something to wait for.
    pub fn tend_status_draft(&mut self) -> Option<Duration> {
        let pretend = self.pretend_sound;
        let draft = self.status_draft.as_mut()?;
        let Page::Resting { shown, since } = &draft.page else {
            return None;
        };
        let rested = since.elapsed();
        if rested < PAGE_REST {
            return Some(PAGE_REST - rested);
        }
        let shown = shown.clone();
        if pretend {
            // A demonstration and a script ask nothing of the network.
            draft.page = Page::Ready(pretend_page(&shown));
            return None;
        }
        let address = format::links(&shown).first().map(|link| link.url.clone());
        let work = self.tabs.iter().find(|tab| tab.handle.id() == draft.account).map(|tab| tab.handle.outbox_dir());
        draft.page = match (address, work) {
            (Some(address), Some(Ok(work))) => {
                self.link_asks.push(LinkAsk { serial: draft.serial, address, work, cancel: draft.cancel.clone() });
                Page::Fetching { shown }
            }
            _ => Page::Missing { shown },
        };
        None
    }

    /// The status goes out without the page of its address.
    pub fn drop_status_page(&mut self) {
        if let Some(draft) = self.status_draft.as_mut()
            && let Some(shown) = draft.page.shown().map(str::to_owned)
        {
            draft.cancel.cancel();
            draft.cancel = Cancel::new();
            draft.serial += 1;
            draft.dropped = Some(shown);
            draft.page = Page::None;
        }
    }

    /// Whether a status of `account` published now would reach anybody, as far as is known.
    pub fn status_can_go(&self, account: AccountId) -> bool {
        match self.status_reach.get(&account) {
            None => false,
            // Away: it is kept and goes out when the account is back.
            Some(None) => true,
            Some(Some(reach)) => reach.rule != zapspace_core::StatusRule::Unsupported && reach.people > 0,
        }
    }

    /// Whether the status being written can be published as it is.
    pub fn status_draft_ready(&self) -> bool {
        self.status_draft.as_ref().is_some_and(|draft| {
            let length = draft.text.trim().chars().count();
            (1..=STATUS_TEXT_MAX).contains(&length) && self.status_can_go(draft.account)
        })
    }

    /// Publishes the status being written, on a card of the colour `background`
    /// (0xAARRGGBB). Returns whether it went.
    pub fn publish_status_text(&mut self, background: u32) -> bool {
        if !self.status_draft_ready() {
            return false;
        }
        let Some(draft) = self.status_draft.take() else {
            return false;
        };
        draft.cancel.cancel();
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == draft.account) else {
            return false;
        };
        let link = match draft.page {
            Page::Ready(preview) => Some(preview),
            _ => None,
        };
        tab.handle.post_status_text(draft.text.trim(), background, link);
        true
    }

    /// The pages to bring from the web that have piled up since the last call.
    pub fn take_link_asks(&mut self) -> Vec<LinkAsk> {
        std::mem::take(&mut self.link_asks)
    }

    /// The picked messages that carry a file, in the order of the conversation.
    pub fn picked_files(&self) -> Vec<Message> {
        let mut messages = self.picked_messages();
        messages.retain(|message| message.kind.has_media() && message.once().is_none());
        messages
    }

    /// Saves the files of the picked messages in the Downloads folder, all of them with
    /// this one click, and ends the picking. Messages without a file are passed over.
    pub fn save_picked(&mut self) {
        let messages = self.picked_files();
        if !messages.is_empty() && self.attach_target().is_some() {
            self.save_files(&messages);
            self.picked = None;
        }
    }

    /// The same where the user says. The picking ends once they said it.
    pub fn save_picked_as(&mut self) {
        let messages = self.picked_files();
        self.save_files_as(&messages);
        // A single file has the window for saving, which knows nothing of what was picked.
        if messages.len() == 1 {
            self.picked = None;
        }
    }

    /// Saves the files of these messages of the chat on screen in the Downloads folder.
    pub fn save_files(&mut self, messages: &[Message]) {
        let wanted = self.wanted(messages);
        self.save_wanted(wanted);
    }

    /// Saves the files of these messages of the chat on screen where the user says: one by
    /// itself through the system's window for saving, several in a folder they choose.
    pub fn save_files_as(&mut self, messages: &[Message]) {
        if let [message] = messages {
            self.open_media(message, MediaPart::Main, Want::SaveAs);
            return;
        }
        let wanted = self.wanted(messages);
        if wanted.is_empty() {
            return;
        }
        if std::mem::replace(&mut self.saving_as, true) {
            self.notice = Some(SAVE_WINDOW_OPEN.to_owned());
            return;
        }
        self.homeless = wanted;
        self.folder_ask = Some(self.save_folder.clone().or_else(crate::open::downloads));
    }

    /// The folder to start from, when the window for choosing one is to be opened now.
    pub fn take_folder_ask(&mut self) -> Option<Option<PathBuf>> {
        self.folder_ask.take()
    }

    /// The system's window for choosing a folder closed.
    fn folder_chosen(&mut self, outcome: Result<Option<PathBuf>, String>) {
        self.saving_as = false;
        let mut wanted = std::mem::take(&mut self.homeless);
        match outcome {
            // The user gave up: what was picked stays picked.
            Ok(None) => {}
            Ok(Some(folder)) => {
                // What was picked for this is done with.
                if self.picked.as_ref().is_some_and(|picked| wanted.iter().any(|file| picked.contains(&file.key.id))) {
                    self.picked = None;
                }
                for file in &mut wanted {
                    file.folder = Some(folder.clone());
                }
                self.save_wanted(wanted);
                // The next one starts where these went.
                self.save_folder = Some(folder);
            }
            Err(text) => self.notice = Some(text),
        }
    }

    /// The files of these messages of the chat on screen, to be saved in Downloads.
    fn wanted(&self, messages: &[Message]) -> Vec<Wanted> {
        let Some(target) = self.attach_target() else {
            return Vec::new();
        };
        let wanted = messages.iter().map(|message| Wanted {
            key: MediaKey {
                account: target.account,
                chat: target.chat.clone(),
                id: message.id.clone(),
                part: MediaPart::Main,
            },
            name: crate::open::save_name(message),
            size: message.media.as_ref().map_or(0, |info| info.size),
            folder: None,
        });
        wanted.collect()
    }

    /// Starts saving these files, along with those that are being saved already.
    fn save_wanted(&mut self, wanted: Vec<Wanted>) {
        if wanted.is_empty() {
            return;
        }
        self.haul.add(wanted);
        let said = self.haul.progress();
        self.notice = Some(said.clone());
        self.haul_said = Some(said);
        self.pull_haul();
    }

    /// Moves the files being saved together one step on: copies those that are here, asks
    /// for the next ones and says how it is going. A line the user dismissed, or that gave
    /// way to another, does not come back until the end.
    fn pull_haul(&mut self) {
        loop {
            for copy in self.haul.next_copies() {
                self.tasks.push(Task::SaveOneOfMany(copy));
            }
            let mut nobody = false;
            for key in self.haul.next_asks() {
                match self.tabs.iter().find(|tab| tab.handle.id() == key.account) {
                    Some(tab) => tab.handle.fetch_media(&key.chat, &key.id, key.part),
                    // There is no account to bring it: the ones after it still get their turn.
                    None => {
                        self.haul.arrived(&key, &Err(zapspace_model::FetchError::Offline));
                        nobody = true;
                    }
                }
            }
            if !nobody {
                break;
            }
        }
        if let Some(said) = self.haul.take_outcome() {
            self.haul_said = None;
            self.notice = Some(said);
        } else if self.haul_said.is_some() && self.notice == self.haul_said {
            let said = self.haul.progress();
            self.notice = Some(said.clone());
            self.haul_said = Some(said);
        }
    }

    /// The files to be saved where the user says, that have piled up since the last call.
    pub fn take_save_asks(&mut self) -> Vec<SaveAsk> {
        std::mem::take(&mut self.save_asks)
    }

    /// The file at `from` is to be saved where the user says: the system's window for
    /// that is asked for, starting from `name`. One at a time.
    fn ask_save_as(&mut self, from: PathBuf, name: &str) {
        if std::mem::replace(&mut self.saving_as, true) {
            self.notice = Some(SAVE_WINDOW_OPEN.to_owned());
            return;
        }
        let folder = self.save_folder.clone().or_else(crate::open::downloads);
        self.save_asks.push(SaveAsk { name: crate::open::suggested_name(&from, name), from, folder });
    }

    /// The system's window for saving closed.
    fn saved_as(&mut self, outcome: Result<Option<PathBuf>, String>) {
        self.saving_as = false;
        match outcome {
            // The user gave up: nothing happened, and nothing is said.
            Ok(None) => {}
            Ok(Some(path)) => {
                let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty());
                let place = folder.and_then(|folder| folder.file_name()).map(|folder| folder.to_string_lossy());
                self.notice = Some(match place {
                    Some(place) => format!("Salvo como \"{name}\" na pasta \"{place}\"."),
                    None => format!("Salvo como \"{name}\"."),
                });
                // The next one starts where this one went.
                self.save_folder = folder.map(Path::to_owned);
            }
            Err(text) => self.notice = Some(text),
        }
    }

    /// Takes a status of `account` back: one that went out, for everybody who got it;
    /// one still on its way or that failed is simply dropped.
    pub fn remove_status(&mut self, account: AccountId, message: &Message) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) else {
            return;
        };
        if !message.from_me {
            return;
        }
        let chat = Jid::new(Jid::STATUS);
        match message.status {
            DeliveryStatus::Pending => tab.handle.cancel_send(&chat, &message.id),
            DeliveryStatus::Failed => tab.handle.discard_send(&chat, &message.id),
            _ => tab.handle.remove_status(&message.id),
        }
    }

    /// The hour and minute of a moment, in the clock of the window.
    pub fn hour_of(&self, at: Timestamp) -> String {
        self.clock.hour_minute(at)
    }

    /// Whether a status belongs to what the list shows: every account, or the one on screen.
    pub fn story_in_scope(&self, story: &Story) -> bool {
        match self.scope_tab() {
            Some(tab) => tab.handle.id() == story.account,
            None => true,
        }
    }

    /// Whether a person posted something the user has not looked at yet.
    pub fn story_fresh(&self, story: &Story) -> bool {
        story.items.iter().any(|post| self.story_post_fresh(story.account, &post.message))
    }

    fn story_post_fresh(&self, account: AccountId, post: &Message) -> bool {
        !post.from_me && !self.stories_seen.contains(&(account, post.id.clone()))
    }

    /// Whether the row of statuses shows this one. Without a search: one's own, and what
    /// was not looked at yet. With one: whoever it names, looked at or not.
    pub fn story_listed(&self, index: usize) -> bool {
        let Some(story) = self.stories.get(index) else {
            return false;
        };
        if !self.story_in_scope(story) {
            return false;
        }
        let query = format::fold(self.search.trim());
        if query.is_empty() {
            story.items[0].message.from_me || self.story_fresh(story)
        } else {
            format::contains_all_words(&format::fold(&story.name), &query)
        }
    }

    /// Remembers that a status was looked at, for good.
    pub fn see_story_post(&mut self, account: AccountId, post: &Message) {
        if post.from_me || !self.stories_seen.insert((account, post.id.clone())) {
            return;
        }
        if let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) {
            // If it cannot be written, the status only comes back after a restart.
            let _ = tab.handle.archive().see_story(&post.id, post.timestamp);
        }
    }

    /// Shows what a person posted, from the first post not looked at yet (or from the
    /// first of the day, when all were).
    pub fn watch(&mut self, story: usize) {
        if let Some(found) = self.stories.get(story) {
            let item =
                found.items.iter().position(|post| self.story_post_fresh(found.account, &post.message)).unwrap_or(0);
            self.watching = Some(Watching { story, item });
        }
    }

    /// Answers a status somebody posted: the words go to the chat with that person,
    /// saying which status they are about. Returns whether anything was sent.
    pub fn reply_to_story(&mut self, account: AccountId, post: &Message, text: &str) -> bool {
        let text = text.trim();
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) else {
            return false;
        };
        if text.is_empty() || post.from_me {
            return false;
        }
        let chat = chat_with(tab.handle.archive(), &post.sender);
        tab.handle.send_reply(&chat, text, Quote::of(post));
        true
    }

    pub fn stop_watching(&mut self) {
        self.watching = None;
        self.story_pictures.clear();
    }

    /// Whether the file of a status that plays (a film, a sound) was asked for and has not
    /// come, or is being made ready to play.
    pub fn story_file_pending(&self, account: AccountId, message: &Message) -> bool {
        Want::by_default(message).is_some_and(|(_, part)| {
            let key = MediaKey { account, chat: Jid::new(Jid::STATUS), id: message.id.clone(), part };
            self.opened.is_waiting(&key)
        })
    }

    /// The status on show is left behind: what it was playing stops.
    pub fn leave_story_post(&mut self, kind: zapspace_model::MessageKind) {
        match kind {
            zapspace_model::MessageKind::Video => self.opened.close_story_film(),
            zapspace_model::MessageKind::Audio | zapspace_model::MessageKind::Voice => self.opened.hush(),
            _ => {}
        }
    }

    /// Goes to the next post (or the one before): of the same person, then of the next
    /// person the list shows. Past the last one, the statuses close.
    pub fn step_story(&mut self, forward: bool) {
        let Some(Watching { story, item }) = self.watching else {
            return;
        };
        let Some(current) = self.stories.get(story) else {
            self.watching = None;
            return;
        };
        if forward && item + 1 < current.items.len() {
            self.watching = Some(Watching { story, item: item + 1 });
        } else if !forward && item > 0 {
            self.watching = Some(Watching { story, item: item - 1 });
        } else {
            let in_scope = |index: &usize| self.story_listed(*index);
            let next = if forward {
                (story + 1..self.stories.len()).find(in_scope).map(|story| Watching { story, item: 0 })
            } else {
                (0..story)
                    .rev()
                    .find(in_scope)
                    .map(|story| Watching { story, item: self.stories[story].items.len() - 1 })
            };
            match next {
                Some(next) => self.watching = Some(next),
                None if forward => self.stop_watching(),
                None => {}
            }
        }
    }

    /// Asks for the file of a status that is a picture, to show it sharp. Each time the post
    /// comes on show: the sharp picture of the last time was let go, and without asking again
    /// the post would only have its small blurred one.
    pub fn want_story_picture(&mut self, account: AccountId, id: &MessageId) {
        let story = (account, id.clone());
        if !self.story_wanted.contains(&story) && self.story_wanted.len() >= 512 {
            return;
        }
        self.story_wanted.insert(story);
        if let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) {
            tab.handle.fetch_media_unasked(&Jid::new(Jid::STATUS), id, MediaPart::Main);
        }
    }

    /// Opens the file of a status the way a click on an attachment does: a video goes to
    /// the system's viewer, a sound plays.
    pub fn open_story_file(&mut self, account: AccountId, message: &Message) {
        let Some((want, part)) = Want::by_default(message) else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == account) else {
            return;
        };
        let chat = Jid::new(Jid::STATUS);
        let key = MediaKey { account, chat: chat.clone(), id: message.id.clone(), part };
        if self.opened.ask(key, want, message) {
            tab.handle.fetch_media(&chat, &message.id, part);
        }
    }

    // -- people ------------------------------------------------------------------

    /// Starts a conversation with a phone number, from the account at `tab`. The chat
    /// opens when the server says the number is on WhatsApp; a line says so when it is not.
    pub fn start_chat(&mut self, tab: usize, phone: &str) {
        let Some(account) = self.tabs.get(tab) else {
            return;
        };
        self.finding = Some((account.handle.id(), phone.to_owned()));
        account.handle.start_chat(phone);
    }

    /// Follows a link of WhatsApp or Telegram the system handed over: the chat it points to
    /// opens on the account of its service. With more than one such account, the one on
    /// screen takes it; otherwise the window asks which ([`Self::link_choice`]).
    pub fn open_link(&mut self, link: crate::link::Link) {
        use crate::link::Link;
        let channel = link.channel();
        let able: Vec<usize> =
            self.tabs.iter().enumerate().filter(|(_, tab)| tab.profile.channel == channel).map(|(i, _)| i).collect();
        let service = format::channel_name(channel);
        if matches!(link, Link::TelegramInvite) {
            self.notice = Some("O ZapSpace ainda não entra em grupos e canais por link de convite.".to_owned());
            return;
        }
        match able.as_slice() {
            [] => self.notice = Some(format!("Nenhuma conta do {service} no ZapSpace para abrir o link.")),
            [only] => self.follow_link(*only, link),
            _ => match self.scope {
                Scope::Account(on_screen) if able.contains(&on_screen) => self.follow_link(on_screen, link),
                _ => self.link_choice = Some(link),
            },
        }
    }

    /// Opens what `link` points to from the account at `tab`.
    pub fn follow_link(&mut self, tab: usize, link: crate::link::Link) {
        use crate::link::Link;
        self.link_choice = None;
        let (who, text) = match link {
            Link::WhatsApp { phone, text } => (phone, text),
            Link::Telegram { who, text } => (who, text),
            Link::TelegramInvite => return,
        };
        let Some(account) = self.tabs.get(tab).map(|tab| tab.handle.id()) else {
            return;
        };
        self.link_text = text.map(|text| (account, who.clone(), text));
        self.start_chat(tab, &who);
    }

    /// When something of a chat was sent, the short way: the hour today, then the day.
    pub fn stamp(&self, at: Timestamp) -> String {
        self.clock.list_stamp(at, Timestamp::now())
    }

    /// Deletes the chat on screen on every device of the account and from this computer,
    /// with everything it holds: its messages, its previews and the files brought to be
    /// seen. It goes from the list once the server took it.
    pub fn delete_current_chat(&mut self) {
        let Some((tab, jid)) = self.current_chat().map(|(tab, jid)| (tab, jid.clone())) else {
            return;
        };
        if self.editing.as_ref().is_some_and(|editing| editing.chat == jid) {
            self.cancel_edit();
        }
        self.opened.hush();
        self.close_chat();
        self.tabs[tab].drafts.remove(&jid);
        self.tabs[tab].handle.delete_chat(&jid);
    }

    /// Leaves the group on screen in one go, on WhatsApp and here: everybody else is taken
    /// out first when the account is an admin, then the account leaves, and the chat goes
    /// with everything it holds. It goes from the list once the account is out.
    pub fn end_current_group(&mut self) {
        let Some((tab, jid)) = self.current_chat().map(|(tab, jid)| (tab, jid.clone())) else {
            return;
        };
        if !jid.is_group() {
            return;
        }
        if self.editing.as_ref().is_some_and(|editing| editing.chat == jid) {
            self.cancel_edit();
        }
        self.opened.hush();
        self.close_chat();
        self.tabs[tab].drafts.remove(&jid);
        self.tabs[tab].handle.end_group(&jid);
    }

    /// What is known of a group, when the server told it since the program started.
    pub fn group_sheet(&self, tab: usize, chat: &Jid) -> Option<&GroupSheet> {
        self.tabs.get(tab)?.groups.get(chat)
    }

    /// Whether a change asked of a group is still to be answered.
    pub fn group_busy(&self, tab: usize, chat: &Jid) -> bool {
        self.tabs.get(tab).is_some_and(|tab| tab.group_busy.as_ref() == Some(chat))
    }

    /// Asks the server what the group on screen is now, for the window that tells of it.
    pub fn ask_group(&mut self) {
        let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) else {
            return;
        };
        let tab = &mut self.tabs[index];
        if jid.is_group() && !jid.is_topic() && tab.link.is_online() {
            tab.members_asked.insert(jid.clone(), Instant::now());
            tab.handle.ask_group_members(&jid);
        }
    }

    /// Changes the group on screen, for everybody in it. What the window says of the
    /// group follows when the service takes it; [`Model::group_note`] says when it does not.
    pub fn change_current_group(&mut self, change: zapspace_wa::GroupChange) {
        let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) else {
            return;
        };
        if !jid.is_group() || self.tabs[index].group_busy.is_some() {
            return;
        }
        self.group_note = None;
        self.tabs[index].group_busy = Some(jid.clone());
        self.tabs[index].handle.change_group(&jid, change);
    }

    /// The people of the account at `tab` who can be put in the group `chat`: the ones it
    /// has a chat with and who are not in the group, by name. `typed` narrows them down,
    /// by a piece of the name or of the number.
    pub fn invitable(&self, tab: usize, chat: &Jid, typed: &str) -> Vec<Invitable> {
        let Some(account) = self.tabs.get(tab) else {
            return Vec::new();
        };
        let inside = account.groups.get(chat).map(|group| group.people.as_slice()).unwrap_or_default();
        let wanted = format::fold(typed.trim());
        let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
        let mut found: Vec<Invitable> = account
            .chats
            .iter()
            .filter(|row| row.chat.jid.is_person() && row.chat.jid.as_str().ends_with("@s.whatsapp.net"))
            .filter(|row| {
                let user = row.chat.jid.user();
                !inside.iter().any(|person| person.jid == row.chat.jid || person.phone.as_deref() == Some(user))
            })
            .filter(|row| {
                wanted.is_empty()
                    || format::fold(&row.title).contains(&wanted)
                    || (digits.len() >= 3 && row.chat.jid.user().contains(&digits))
            })
            .map(|row| {
                let number = format::phone_text(&row.chat.jid).filter(|number| *number != row.title);
                Invitable {
                    jid: row.chat.jid.clone(),
                    name: row.title.clone(),
                    number,
                    initials: format::initials(&row.title),
                    tint: format::tint_index(&row.chat.jid, AVATAR_COLORS),
                }
            })
            .collect();
        found.sort_by_cached_key(|person| format::fold(&person.name));
        found
    }

    /// What is known of who the chat on screen is with.
    pub fn contact_card(&self) -> Option<ContactCard> {
        let (tab, jid) = self.current_chat()?;
        let row = self.current_row();
        let known = self.tabs[tab].handle.archive().contact(jid).ok().flatten();
        let title = row.map_or_else(|| jid.user().to_owned(), |row| row.title.clone());
        let phone = row
            .and_then(|row| format::chat_phone(&row.chat))
            .or_else(|| format::phone_text(jid))
            .or_else(|| known.as_ref().and_then(|known| known.phone.as_deref()).map(format::pretty_digits));
        Some(ContactCard {
            tab,
            jid: jid.clone(),
            initials: format::initials(&title),
            tint: format::tint_index(jid, AVATAR_COLORS),
            title,
            group: jid.is_group(),
            saved: known.as_ref().and_then(|known| known.name.clone()),
            own: known.as_ref().and_then(|known| known.push_name.clone()),
            phone,
            counts: self.tabs[tab].handle.archive().media_counts(jid).unwrap_or_default(),
        })
    }

    /// Who is calling: the name of their chat, or what is known of them, or the number.
    fn caller_name(&self, account: AccountId, from: &Jid) -> String {
        let archive = self.tabs.iter().find(|tab| tab.handle.id() == account).map(|tab| tab.handle.archive());
        archive
            .and_then(|archive| archive.chat(from).ok().flatten())
            .map(|chat| format::chat_title(&chat))
            .or_else(|| {
                let known = archive?.contact(from).ok().flatten()?;
                known.name.or(known.push_name)
            })
            .or_else(|| format::phone_text(from))
            .unwrap_or_else(|| "número desconhecido".to_owned())
    }

    /// Refuses a call that is ringing; it leaves the screen when the server says it stopped.
    pub fn reject_call(&mut self, id: &str) {
        if let Some(ringing) = self.ringing.iter().find(|ringing| ringing.id == id)
            && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == ringing.account)
        {
            tab.handle.reject_call(id);
        }
        self.dismiss_call(id);
    }

    /// What became of the call of this device.
    fn talk_step(&mut self, id: String, state: zapspace_wa::CallState) {
        use zapspace_wa::CallState;
        let Some(talk) = self.talk.as_mut() else {
            return;
        };
        match state {
            CallState::Calling => {
                talk.id = Some(id);
                talk.stage = TalkStage::Calling;
                if talk.leaving {
                    self.hang_up();
                }
            }
            CallState::Live => {
                if !matches!(talk.stage, TalkStage::Live(_)) {
                    talk.stage = TalkStage::Live(std::time::Instant::now());
                }
                // Answered: it rings no more.
                talk.tone = None;
                // A microphone closed while it rang is told now that somebody listens.
                if talk.muted
                    && let Some(id) = talk.id.clone()
                    && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == talk.account)
                {
                    tab.handle.mute_call(&id, true);
                }
            }
            CallState::Over | CallState::Failed => {
                let Some(talk) = self.talk.take() else {
                    return;
                };
                if talk.leaving {
                    return;
                }
                self.notice = Some(match (state, talk.stage) {
                    (CallState::Failed, _) => format!(
                        "Não foi possível completar a ligação com {}. Veja se a conta está conectada.",
                        talk.name
                    ),
                    (_, TalkStage::Calling) if talk.group => format!("Ninguém de {} atendeu.", talk.name),
                    (_, TalkStage::Calling) => format!("{} não atendeu.", talk.name),
                    (_, TalkStage::Connecting) => format!("A ligação de {} terminou antes de conectar.", talk.name),
                    (_, TalkStage::Live(since)) => format!(
                        "Ligação com {} encerrada ({}).",
                        talk.name,
                        format::duration_text(u32::try_from(since.elapsed().as_millis()).unwrap_or(u32::MAX))
                    ),
                });
            }
            CallState::Ringing | CallState::Missed => {}
        }
    }

    /// Opens the microphone and the speakers for a call, which goes on once they are open
    /// (see [`Model::tend_talk`]). While another call is going on, it says so instead.
    fn open_sound(&mut self, call: OpeningFor) {
        if self.talk.is_some() {
            self.notice = Some("Termine a ligação atual antes de começar outra.".to_owned());
            return;
        }
        // Clicked again while the devices are still on their way.
        if self.opening.is_some() {
            return;
        }
        // A sound of a message that was playing gives way to the call.
        self.opened.stop_sound();
        if self.pretend_sound {
            let (rig, audio) = crate::talk::Rig::pretend();
            self.begin_talk(call, rig, audio);
            return;
        }
        self.opening = Some(Opening { devices: crate::talk::Rig::open(), call });
    }

    /// Goes on with the call whose devices were being opened, when that is over. Returns
    /// whether they are still being opened.
    fn tend_opening(&mut self) -> bool {
        use std::sync::mpsc::TryRecvError;
        let Some(opening) = &self.opening else {
            return false;
        };
        // Whoever was calling gave up: the devices are let go of as soon as they open.
        if let OpeningFor::Answer { id, .. } = &opening.call
            && !self.ringing.iter().any(|ringing| ringing.id == *id)
        {
            self.opening = None;
            return false;
        }
        let outcome = match opening.devices.try_recv() {
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => Err(crate::talk::TalkError::Failed),
            Ok(outcome) => outcome,
        };
        let Some(opening) = self.opening.take() else {
            return false;
        };
        match outcome {
            Ok((rig, audio)) => self.begin_talk(opening.call, rig, audio),
            Err(error) => self.notice = Some(error.text().to_owned()),
        }
        false
    }

    /// The devices are open: the call is answered, or placed.
    fn begin_talk(&mut self, call: OpeningFor, rig: crate::talk::Rig, audio: zapspace_wa::CallAudio) {
        match call {
            OpeningFor::Answer { id, video } => self.begin_answer(&id, video, rig, audio),
            OpeningFor::Place { account, chat, video } => self.begin_call(account, &chat, video, rig, audio),
        }
    }

    /// Opens the camera for a call with pictures. `None`, with the reason on screen, when
    /// this build cannot show them: the call is then voice only.
    fn open_sight(&mut self, group: bool) -> Option<(crate::sight::Sight, zapspace_wa::CallVideo)> {
        let opened = crate::sight::Sight::open(self.pretend_sound, group);
        if opened.is_none() {
            self.notice = Some("Esta instalação não tem o auxiliar de vídeo; a ligação segue só com voz.".to_owned());
        }
        opened
    }

    /// Answers a call that is ringing: with voice only, or, with `video` and when the
    /// caller offered pictures, with the camera too.
    pub fn answer_call(&mut self, id: &str, video: bool) {
        if self.ringing.iter().any(|ringing| ringing.id == id) {
            self.open_sound(OpeningFor::Answer { id: id.to_owned(), video });
        }
    }

    fn begin_answer(&mut self, id: &str, video: bool, rig: crate::talk::Rig, audio: zapspace_wa::CallAudio) {
        let Some(at) = self.ringing.iter().position(|ringing| ringing.id == id) else {
            return;
        };
        let ringing = self.ringing.remove(at);
        let (sight, pictures) = if video && ringing.video { self.open_sight(ringing.group) } else { None }.unzip();
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == ringing.account) else {
            return;
        };
        tab.handle.answer_call(id, audio, pictures);
        self.talk = Some(Talk {
            account: ringing.account,
            id: Some(ringing.id),
            name: ringing.name,
            group: ringing.group,
            people: Vec::new(),
            stage: TalkStage::Connecting,
            muted: false,
            leaving: false,
            rig,
            tone: None,
            sight,
        });
    }

    /// Calls who the chat on screen is with: voice only, or with the camera too. A group
    /// is not called at once: it rings for everybody in it, so the user is asked first
    /// ([`Model::group_call_asked`], then [`Model::confirm_group_call`]).
    pub fn call_current(&mut self, video: bool) {
        let Some((tab, chat)) = self.current_chat().map(|(tab, chat)| (tab, chat.clone())) else {
            return;
        };
        let caps = self.caps_here();
        if !caps.calls || !(chat.is_person() || (chat.is_group() && caps.group_calls)) {
            return;
        }
        if chat.is_group() {
            if self.talk.is_some() {
                self.notice = Some("Termine a ligação atual antes de começar outra.".to_owned());
                return;
            }
            let name = self.caller_name(self.tabs[tab].handle.id(), &chat);
            self.group_call_asked = Some(GroupCallAsked { tab, chat, name, video });
            return;
        }
        self.place_call(tab, &chat, video);
    }

    /// Places the call to a group the user was asked about.
    pub fn confirm_group_call(&mut self) {
        if let Some(asked) = self.group_call_asked.take()
            && asked.tab < self.tabs.len()
        {
            self.place_call(asked.tab, &asked.chat, asked.video);
        }
    }

    fn place_call(&mut self, tab: usize, chat: &Jid, video: bool) {
        let account = self.tabs[tab].handle.id();
        self.open_sound(OpeningFor::Place { account, chat: chat.clone(), video });
    }

    fn begin_call(
        &mut self,
        account: AccountId,
        chat: &Jid,
        video: bool,
        rig: crate::talk::Rig,
        audio: zapspace_wa::CallAudio,
    ) {
        // The account may have been removed meanwhile.
        let Some(tab) = self.tabs.iter().position(|tab| tab.handle.id() == account) else {
            return;
        };
        let group = chat.is_group();
        let (sight, pictures) = if video { self.open_sight(group) } else { None }.unzip();
        let name = self.caller_name(account, chat);
        self.tabs[tab].handle.place_call(chat, audio, pictures);
        // Heard until somebody answers: without it nothing tells that the call is going.
        let tone = if self.pretend_sound {
            None
        } else {
            let (rate, samples) = crate::chime::ringback();
            crate::speaker::Playing::tone(rate, samples)
        };
        self.talk = Some(Talk {
            account,
            id: None,
            name,
            group,
            people: Vec::new(),
            stage: TalkStage::Calling,
            muted: false,
            leaving: false,
            rig,
            tone,
            sight,
        });
    }

    /// Closes the camera of the call (the other side stops seeing the user, and the
    /// camera's light goes out), or opens it again.
    pub fn toggle_talk_camera(&mut self) {
        let Some(talk) = self.talk.as_mut() else {
            return;
        };
        let Some(sight) = talk.sight.as_mut() else {
            return;
        };
        let on = !sight.camera_on();
        sight.set_camera(on);
        if let Some(id) = &talk.id
            && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == talk.account)
        {
            tab.handle.call_camera(id, on);
        }
    }

    /// Ends the call of this device.
    pub fn hang_up(&mut self) {
        let Some(talk) = self.talk.as_mut() else {
            return;
        };
        match talk.id.clone() {
            Some(id) => {
                if let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == talk.account) {
                    tab.handle.hang_up(&id);
                }
                // The devices close now; what the server says of the end finds nothing here.
                self.talk = None;
            }
            // It has not left yet: it is ended when its id comes. The microphone stays
            // open until then, which is a moment.
            None => {
                talk.leaving = true;
                talk.tone = None;
            }
        }
    }

    /// Closes the microphone of the call, or opens it again.
    pub fn toggle_talk_mute(&mut self) {
        let Some(talk) = self.talk.as_mut() else {
            return;
        };
        talk.muted = !talk.muted;
        if let Some(id) = &talk.id
            && let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == talk.account)
        {
            tab.handle.mute_call(id, talk.muted);
        }
    }

    /// Goes on with a call whose devices were being opened, and looks after the call of this
    /// device: one whose microphone or speakers went away is
    /// ended. Returns when to look again, while there is a call.
    pub fn tend_talk(&mut self) -> Option<Duration> {
        if self.tend_opening() {
            return Some(OPENING_LOOK);
        }
        let talk = self.talk.as_mut()?;
        if let Some(trouble) = talk.sight.as_mut().and_then(crate::sight::Sight::take_trouble) {
            self.notice = Some(trouble.text().to_owned());
        }
        let talk = self.talk.as_ref()?;
        if talk.rig.is_broken() {
            self.hang_up();
            self.notice =
                Some("O microfone ou a saída de som deixou de funcionar; a ligação foi encerrada.".to_owned());
            return None;
        }
        Some(Duration::from_millis(500))
    }

    /// Takes a call off the screen. It keeps ringing on the phone.
    pub fn dismiss_call(&mut self, id: &str) {
        self.ringing.retain(|ringing| ringing.id != id);
    }

    /// Stops the ring of a call here; it stays on screen, to be answered or refused.
    pub fn hush_call(&mut self, id: &str) {
        if let Some(ringing) = self.ringing.iter_mut().find(|ringing| ringing.id == id) {
            ringing.hushed = true;
        }
    }

    /// Has the messages of every number told of when they arrive (a banner, a sound), or
    /// none of them, now and in the next runs. What each number is set to is not touched.
    pub fn set_messages_silent(&mut self, silent: bool) {
        self.messages_silent = silent;
        if silent {
            self.alerts.clear();
        }
        crate::theme::keep_silent_messages(silent);
    }

    /// Has the messages that arrive for one number told of, or not any more. It is kept
    /// with the account's name and colour.
    pub fn set_quiet(&mut self, tab: usize, quiet: bool) {
        let Some(tab) = self.tabs.get(tab) else {
            return;
        };
        if tab.profile.quiet == quiet {
            return;
        }
        let id = tab.handle.id();
        if let Err(error) = self.workspace.set_quiet(id, quiet) {
            self.notice = Some(format!("Não foi possível salvar as notificações da conta: {error}"));
            return;
        }
        if quiet {
            self.alerts.retain(|alert| alert.target.0 != id);
        }
    }

    /// Lets calls ring when they arrive, or makes them arrive silently, now and in the next runs.
    pub fn set_calls_silent(&mut self, silent: bool) {
        self.calls_silent = silent;
        crate::theme::keep_silent_calls(silent);
    }

    /// Whether a ring should be heard now: a call arrives that was not silenced, and no call
    /// is going on here, whose sound it would cover.
    pub fn ring_wanted(&self) -> bool {
        !self.calls_silent && self.talk.is_none() && self.ringing.iter().any(|ringing| !ringing.hushed)
    }

    /// Starts the ring when one is wanted and stops it when it is not. `quiet` plays nothing
    /// (a script at the controls).
    pub fn tend_ring(&mut self, quiet: bool) {
        if !self.ring_wanted() || quiet {
            self.ring_tone = None;
        } else if self.ring_tone.is_none() {
            let (rate, samples) = crate::chime::ringtone();
            self.ring_tone = Some(crate::speaker::Playing::tone(rate, samples));
        }
    }

    /// Lets go of calls that rang for too long. Returns when to look again, if any rings.
    pub fn expire_calls(&mut self) -> Option<Duration> {
        self.ringing.retain(|ringing| ringing.since.elapsed() < RING_FOR);
        (!self.ringing.is_empty()).then_some(Duration::from_secs(5))
    }

    /// Pins a chat to the top of the list, or lets it go: here only, and as many as wanted.
    pub fn pin_chat(&mut self, tab: usize, chat: &Jid, pinned: bool) {
        if let Some(account) = self.tabs.get(tab) {
            account.handle.pin_chat(chat, pinned);
        }
    }

    /// Mutes a chat of the list for `millis` from now (`None` for good), on every device.
    pub fn mute_chat(&mut self, tab: usize, chat: &Jid, millis: Option<i64>) {
        if let Some(account) = self.tabs.get(tab) {
            let until =
                millis.map_or(Timestamp::MAX, |millis| Timestamp::from_millis(Timestamp::now().as_millis() + millis));
            account.handle.mute_chat(chat, Some(until));
        }
    }

    /// Lets a chat of the list ring again.
    pub fn unmute_chat(&mut self, tab: usize, chat: &Jid) {
        if let Some(account) = self.tabs.get(tab) {
            account.handle.mute_chat(chat, None);
        }
    }

    /// Clears the unread count of a chat of the list without opening it, and tells the senders.
    pub fn mark_chat_read(&mut self, tab: usize, chat: &Jid) {
        if let Some(account) = self.tabs.get(tab) {
            account.handle.mark_read(chat);
            // A group with topics is read in each of them.
            for row in account.chats.iter().filter(|row| row.chat.jid.forum().as_ref() == Some(chat)) {
                if row.chat.unread > 0 {
                    account.handle.mark_read(&row.chat.jid);
                }
            }
        }
    }

    /// Pins the chat on screen, or lets it go.
    pub fn pin_current(&mut self, pinned: bool) {
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.pin_chat(chat, pinned);
        }
    }

    /// Mutes the chat on screen for `millis` from now (`None` for good), on every device.
    pub fn mute_current(&mut self, millis: Option<i64>) {
        if let Some((tab, chat)) = self.current_chat() {
            let until =
                millis.map_or(Timestamp::MAX, |millis| Timestamp::from_millis(Timestamp::now().as_millis() + millis));
            self.tabs[tab].handle.mute_chat(chat, Some(until));
        }
    }

    /// Lets the chat on screen ring again.
    pub fn unmute_current(&mut self) {
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.mute_chat(chat, None);
        }
    }

    /// Until when the chat on screen is muted, if it is now.
    pub fn muted_now(&self) -> Option<Timestamp> {
        let now = Timestamp::now();
        self.current_row().and_then(|row| row.chat.muted_until).filter(|until| *until > now)
    }

    /// Says for how long a chat is muted, in a few words.
    pub fn mute_text(&self, until: Option<Timestamp>) -> String {
        const DAY: i64 = 24 * 60 * 60 * 1000;
        let Some(until) = until else {
            return "Não".to_owned();
        };
        let left = until.as_millis().saturating_sub(Timestamp::now().as_millis());
        if left > 400 * DAY {
            "Sempre".to_owned()
        } else if left > DAY {
            format!("Por mais {} dias", (left + DAY - 1) / DAY)
        } else {
            format!("Até {}", self.hour_of(until))
        }
    }

    /// Answers a message of the chat on screen with an emoji, or takes the answer back.
    pub fn react(&mut self, id: &MessageId, emoji: Option<&str>) {
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.react(chat, id, emoji);
        }
    }

    /// Asks for the file of a sticker or a photo of the chat on screen that has no small
    /// picture, so that the conversation can show it: a sticker arrives without one, and so
    /// do some photos. Asked once; a few hundred at most in a session.
    pub fn preview_sticker(&mut self, id: &MessageId) {
        let Some((tab, chat)) = self.current_chat() else {
            return;
        };
        let chat = chat.clone();
        let account = self.tabs[tab].handle.id();
        if self.previewing.len() < 4096 && self.previewing.insert((account, id.clone())) {
            self.tabs[tab].handle.fetch_media_unasked(&chat, id, MediaPart::Main);
        }
    }

    /// A private folder of the account of the chat on screen, for a file that lives a moment.
    pub fn scratch_dir(&self) -> Option<PathBuf> {
        let (tab, _) = self.current_chat()?;
        self.tabs[tab].handle.outbox_dir().ok()
    }

    /// Sends again a message of the chat on screen that failed to go out.
    pub fn retry_send(&mut self, id: &MessageId) {
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.retry_send(chat, id);
        }
    }

    /// Gives up on a message of the chat on screen that has not gone out yet.
    pub fn cancel_send(&mut self, id: &MessageId) {
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.cancel_send(chat, id);
        }
    }

    /// Throws away a message of the chat on screen that failed to go out.
    pub fn discard_send(&mut self, id: &MessageId) {
        if let Some((tab, chat)) = self.current_chat() {
            self.tabs[tab].handle.discard_send(chat, id);
        }
    }

    /// Copies the picture on show to the Downloads folder.
    pub fn save_viewed(&mut self) {
        if let Some(viewer) = self.opened.viewer.as_ref().filter(|viewer| !viewer.once) {
            self.tasks.push(Task::Save { from: viewer.path.clone(), name: viewer.name.clone() });
        }
    }

    /// Copies the picture or the film on show to where the user says.
    pub fn save_viewed_as(&mut self) {
        let viewer = self.opened.viewer.as_ref().filter(|viewer| !viewer.once);
        if let Some((from, name)) = viewer.map(|viewer| (viewer.path.clone(), viewer.name.clone())) {
            self.ask_save_as(from, &name);
        }
    }

    /// Sends what the microphone recorded to the chat on screen, as a voice note; with
    /// `once`, one that is heard a single time, where the service has that.
    pub fn send_voice(&mut self, recording: Recording, once: bool) {
        let Some(target) = self.attach_target() else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == target.account) else {
            return;
        };
        match tab.handle.outbox_dir() {
            Ok(outbox) => {
                let once = once && tab.profile.channel.caps().view_once;
                let job = self.attach.voice_job(&target, recording.rate, recording.samples, once);
                self.tasks.push(Task::Dispatch(Box::new(Dispatch {
                    job,
                    handle: tab.handle.clone(),
                    chat: target.chat,
                    outbox,
                    workspace: self.workspace.clone(),
                })));
            }
            Err(error) => self.notice = Some(format!("Não foi possível preparar a pasta de envio: {error}")),
        }
    }

    /// Takes a sticker out of the library.
    pub fn remove_sticker(&mut self, id: i64) {
        self.tasks.push(Task::RemoveSticker { workspace: self.workspace.clone(), id });
    }

    /// Whether the picture on show in the viewer can be edited: a picture, not sent to be seen
    /// a single time, of a chat that takes attachments (it goes out from there when done).
    pub fn can_edit_viewed(&self) -> bool {
        self.opened.viewer.as_ref().is_some_and(|viewer| !viewer.once && !viewer.film && !viewer.failed)
            && self.attach_target().is_some()
    }

    /// Takes the picture on show in the viewer to the editor: the viewer closes, the picture
    /// goes into the sheet of the chat on screen and the editor opens on it. What comes out
    /// is sent from the sheet, or given up on there; the picture that was received stays as it is.
    pub fn edit_viewed(&mut self) {
        if !self.can_edit_viewed() {
            return;
        }
        let (Some(viewer), Some(target)) = (self.opened.viewer.take(), self.attach_target()) else {
            return;
        };
        self.opened.stepped = None;
        self.attach_files(&target, vec![Source::File(viewer.path)]);
        // Only when it went in: a sheet open for another chat refuses it, and says so.
        self.attach.edit_next = self.attach.sheet.as_ref().is_some_and(|sheet| sheet.target == target);
    }

    /// Opens the editor on the picture on show in the sheet.
    pub fn edit_current_picture(&mut self) {
        let Some((_, work)) = self.sheet_outbox() else {
            return;
        };
        self.tasks.extend(self.attach.edit_current(&work));
    }

    /// The work for the background worker that has piled up since the last call.
    pub fn take_tasks(&mut self) -> Vec<Task> {
        std::mem::take(&mut self.tasks)
    }

    /// Asks the service for what an account sells; `catalog` of the tab has the answer.
    pub fn ask_catalog(&mut self, tab: usize) {
        if let Some(tab) = self.tabs.get_mut(tab) {
            tab.catalog_state = CatalogState::Asking;
            tab.handle.ask_catalog();
        }
    }

    /// Asks the server what an account is set to on WhatsApp; `settings` of the tab has the answer.
    /// Shows the history of calls of an account: what is kept here, and what the service
    /// has to add when it is asked (Telegram keeps it; WhatsApp sends what the phone has).
    pub fn ask_call_log(&mut self, tab: usize) {
        if tab < self.tabs.len() {
            self.read_calls(tab);
            self.tabs[tab].handle.ask_call_log();
        }
    }

    /// Lets go of the history of calls: its window was closed.
    pub fn forget_call_log(&mut self) {
        for tab in &mut self.tabs {
            tab.calls = None;
        }
    }

    /// Reads the history of calls of an account again from its archive.
    fn read_calls(&mut self, tab: usize) {
        let Some(account) = self.tabs.get(tab) else { return };
        let (id, kept) = (account.handle.id(), account.handle.archive().calls(CALLS_SHOWN).unwrap_or_default());
        let mut names: HashMap<Jid, String> = HashMap::new();
        let now = Timestamp::now();
        let rows = kept
            .into_iter()
            .map(|call| {
                let name = names.entry(call.chat.clone()).or_insert_with(|| self.caller_name(id, &call.chat)).clone();
                CallRow {
                    line: format::call_line(&call, &self.clock, now),
                    missed: format::call_missed(&call),
                    initials: format::initials(&name),
                    tint: format::tint_index(&call.chat, AVATAR_COLORS),
                    name,
                    call,
                }
            })
            .collect();
        self.tabs[tab].calls = Some(rows);
    }

    pub fn ask_settings(&mut self, tab: usize) {
        if let Some(tab) = self.tabs.get_mut(tab) {
            tab.settings_state = SettingsState::Asking;
            tab.handle.ask_settings();
        }
    }

    /// Changes one setting of an account on WhatsApp, on every device of it.
    pub fn change_setting(&mut self, tab: usize, change: SettingChange) {
        if let Some(tab) = self.tabs.get_mut(tab) {
            tab.settings_state = SettingsState::Asking;
            tab.handle.change_setting(change);
        }
    }

    /// The people an account blocked, by the name they are known by here (or their number),
    /// with what their line shows of them.
    pub fn blocked_people(&self, tab: usize) -> Vec<BlockedPerson> {
        let Some(tab) = self.tabs.get(tab) else {
            return Vec::new();
        };
        let (archive, own) = (tab.handle.archive(), tab.profile.phone.as_deref());
        tab.settings
            .iter()
            .flat_map(|settings| &settings.blocked)
            .map(|blocked| {
                let number = blocked.phone.as_deref().map(format::pretty_digits);
                let name = mentioned(archive, None, blocked.jid.user())
                    .or_else(|| blocked.phone.as_deref().and_then(|phone| mentioned(archive, own, phone)))
                    .or_else(|| number.clone())
                    .unwrap_or_else(|| "Contato sem número conhecido".to_owned());
                // The picture is asked by the number when it is known: that is the address
                // the profile is kept by, whichever one the server lists them by.
                let face = blocked
                    .phone
                    .as_deref()
                    .map_or_else(|| blocked.jid.clone(), |phone| Jid::new(format!("{phone}@s.whatsapp.net")));
                BlockedPerson {
                    initials: format::initials(&name),
                    tint: format::tint_index(&face, AVATAR_COLORS),
                    number: number.filter(|number| *number != name),
                    jid: blocked.jid.clone(),
                    face,
                    name,
                }
            })
            .collect()
    }

    /// Whether the account blocked who this chat is with: the address it is listed by, when
    /// it is. `None` while the server has not told who is blocked.
    pub fn blocked_as(&self, tab: usize, chat: &Jid) -> Option<Option<Jid>> {
        let settings = self.tabs.get(tab)?.settings.as_ref()?;
        let phone = chat.as_str().ends_with("@s.whatsapp.net").then(|| chat.user());
        Some(
            settings
                .blocked
                .iter()
                .find(|blocked| blocked.jid == *chat || (phone.is_some() && blocked.phone.as_deref() == phone))
                .map(|blocked| blocked.jid.clone()),
        )
    }

    /// Opens the search inside the chat on screen. Returns whether there is a chat to search.
    pub fn open_find(&mut self) -> bool {
        if self.thread.is_none() {
            return false;
        }
        self.find.get_or_insert_with(Find::default);
        true
    }

    pub fn close_find(&mut self) {
        self.find = None;
        self.find_goal = None;
    }

    /// Call after the words of the search change: looks through the whole history of the chat,
    /// in the archive, and goes to the newest message that has them.
    pub fn find_changed(&mut self) {
        let (Some(find), Some(thread)) = (self.find.as_mut(), self.thread.as_ref()) else {
            return;
        };
        find.at = 0;
        find.hits.clear();
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == thread.account) else {
            return;
        };
        match tab.handle.archive().search(&find.query, Some(&thread.chat), FIND_MOST) {
            Ok(hits) => find.hits = hits.into_iter().map(|hit| (hit.timestamp, hit.seq)).collect(),
            Err(error) => self.notice = Some(format!("Não foi possível buscar na conversa: {error}")),
        }
        self.show_hit();
    }

    /// Goes to the next hit back in time (`1`) or forward (`-1`), around the ends.
    pub fn find_step(&mut self, by: isize) {
        let Some(find) = self.find.as_mut().filter(|find| !find.hits.is_empty()) else {
            return;
        };
        find.at = (find.at as isize + by).rem_euclid(find.hits.len() as isize) as usize;
        self.show_hit();
    }

    /// Reads the history back to the hit the search is at, and asks the conversation to show it.
    fn show_hit(&mut self) {
        let Some(key) = self.find.as_ref().and_then(|find| find.hits.get(find.at).copied()) else {
            self.find_goal = None;
            return;
        };
        if self.thread_stale {
            self.reload_thread();
        }
        while self.thread.as_ref().is_some_and(|thread| thread.rows().first().is_none_or(|row| row.key() > key))
            && self.load_older_by(FIND_PAGE) > 0
        {}
        self.find_goal = Some(key.1);
    }

    /// Reads one more page of history before what is loaded. Returns how many
    /// rows it added at the start.
    pub fn load_older(&mut self) -> usize {
        self.load_older_by(OLDER_PAGE)
    }

    fn load_older_by(&mut self, limit: usize) -> usize {
        let Some(thread) = self.thread.as_mut() else {
            return 0;
        };
        let Some(cursor) = thread.older() else {
            return 0;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == thread.account) else {
            return 0;
        };
        match tab.handle.archive().page(&thread.chat, Some(cursor), limit) {
            Ok(mut page) => {
                let marks = name_people(&mut page, tab);
                let quotes = name_quotes(&page, tab, &thread.chat);
                let added = thread.prepend_older(page);
                thread.mark_mentions(marks);
                thread.mark_quotes(quotes);
                added
            }
            Err(error) => {
                self.notice = Some(format!("Não foi possível ler as mensagens antigas: {error}"));
                0
            }
        }
    }

    // -- accounts ------------------------------------------------------------

    /// Connects the account again (after a stop, a logout or a refusal).
    pub fn connect(&self, tab: usize) {
        if let Some(tab) = self.tabs.get(tab) {
            tab.handle.start(None);
        }
    }

    /// Gives the account another name and colour.
    pub fn set_appearance(&mut self, tab: usize, label: &str, color: Rgb) {
        let Some(tab) = self.tabs.get(tab) else {
            return;
        };
        if let Err(error) = self.workspace.set_appearance(tab.handle.id(), label, color) {
            self.notice = Some(format!("Não foi possível salvar o nome e a cor: {error}"));
        }
    }
}

/// Whether a chat's title or last message has every word of the folded `query`.
fn matches_query(query: &str, row: &ChatRow) -> bool {
    query.is_empty()
        || format::contains_all_words(&format::fold(&row.title), query)
        || format::contains_all_words(&format::fold(&row.preview), query)
}

/// The name to write for somebody a message points at with "@" and the digits of their
/// address: the name in the address book, else the one they gave themselves, else their
/// phone number when the digits are of the address that hides it. `None` for a stranger.
/// Writes "@" and the digits of the address where the text has "@" and the name of
/// somebody chosen from the list: that is how WhatsApp points at a person.
pub(crate) fn point_by_address(mut text: String, mut chosen: Vec<Person>) -> String {
    // A name that starts with another is looked for first.
    chosen.sort_by_key(|person| std::cmp::Reverse(person.name.len()));
    for person in &chosen {
        text = text.replace(&format!("@{}", person.name), &format!("@{}", person.digits));
    }
    text
}

/// A group as its window shows it: everybody by the best name known, in the order of
/// [`GroupSheet::people`].
fn group_sheet(tab: &AccountTab, group: &zapspace_wa::GroupInfo) -> GroupSheet {
    let (archive, own) = (tab.handle.archive(), tab.profile.phone.as_deref());
    let mut people: Vec<GroupPerson> = group
        .members
        .iter()
        .map(|member| {
            let own_entry = member.own || (own.is_some() && member.phone.as_deref() == own);
            let number = member.phone.as_deref().map(format::pretty_digits);
            let known = mentioned(archive, own, member.jid.user())
                .or_else(|| member.phone.as_deref().and_then(|phone| mentioned(archive, own, phone)))
                .filter(|name| name != "Você");
            let name = match (own_entry, known) {
                (true, _) => "Você".to_owned(),
                (false, Some(name)) => name,
                (false, None) => number.clone().unwrap_or_else(|| "Participante".to_owned()),
            };
            GroupPerson {
                initials: if own_entry { format::initials(&tab.profile.label) } else { format::initials(&name) },
                tint: format::tint_index(&member.jid, AVATAR_COLORS),
                number: number.filter(|number| *number != name),
                phone: member.phone.clone(),
                admin: member.admin,
                own: own_entry,
                jid: member.jid.clone(),
                name,
            }
        })
        .collect();
    people.sort_by_cached_key(|person| {
        (!person.own, !person.admin, person.name == "Participante", format::fold(&person.name))
    });
    let admin = people.iter().any(|person| person.own && person.admin);
    GroupSheet {
        description: group.description.clone(),
        people,
        admin,
        may_edit: admin || !group.locked,
        may_add: admin || !group.admins_add,
    }
}

fn mentioned(archive: &zapspace_store::Archive, own_phone: Option<&str>, digits: &str) -> Option<String> {
    if own_phone == Some(digits) {
        return Some("Você".to_owned());
    }
    // The digits do not say which kind of address they are of: the hidden kind first,
    // which is what groups use.
    for server in ["lid", "s.whatsapp.net"] {
        let Ok(Some(contact)) = archive.contact(&Jid::new(format!("{digits}@{server}"))) else {
            continue;
        };
        if contact.phone.as_deref().is_some_and(|phone| own_phone == Some(phone)) {
            return Some("Você".to_owned());
        }
        let name = contact.name.or(contact.push_name).filter(|name| !name.trim().is_empty());
        if let Some(shown) = name.or_else(|| contact.phone.as_deref().map(format::pretty_digits)) {
            return Some(shown);
        }
    }
    None
}

/// Who wrote the messages that messages of a page answer, by the answer's place in the
/// archive: as the answered message itself says when it is kept here, and by the
/// address the answer names otherwise.
/// What the chat at `jid` is called in the list of its account: the name of a group, for
/// a quote that says where the message it shows is. A topic is called by its group.
fn place_name(tab: &AccountTab, jid: &Jid) -> Option<String> {
    let group = jid.forum().unwrap_or_else(|| jid.clone());
    let title = tab.chats.iter().find(|row| row.chat.jid == group).map(|row| row.title.trim().to_owned());
    title.filter(|title| !title.is_empty())
}

/// The chat with one person, for something that goes to them alone: the one there
/// already is, under either of their addresses, and otherwise the address they wrote from.
fn chat_with(archive: &zapspace_store::Archive, person: &Jid) -> Jid {
    if matches!(archive.chat(person), Ok(Some(_))) || person.is_telegram() {
        return person.clone();
    }
    let by_phone = archive.contact(person).ok().flatten().and_then(|contact| contact.phone);
    by_phone.map_or_else(|| person.clone(), |phone| Jid::new(format!("{phone}@s.whatsapp.net")))
}

fn name_quotes(page: &zapspace_model::MessagePage, tab: &AccountTab, chat: &Jid) -> Vec<(i64, String)> {
    let (archive, own) = (tab.handle.archive(), tab.profile.phone.as_deref());
    let mut names = Vec::new();
    for stored in &page.messages {
        let Some(quote) = &stored.message.quote else {
            continue;
        };
        // One of another chat (a message of a group answered in private) is looked for there.
        let who = match archive.message(quote.origin.as_ref().unwrap_or(chat), &quote.id) {
            Ok(Some(answered)) if answered.message.from_me => Some("Você".to_owned()),
            Ok(Some(answered)) => answered.message.sender_name.filter(|name| !name.trim().is_empty()),
            _ => None,
        };
        let who = who
            .or_else(|| mentioned(archive, own, quote.sender.user()))
            .or_else(|| format::phone_text(&quote.sender))
            .unwrap_or_else(|| quote.sender.user().to_owned());
        // And it is named with the group it is in.
        let who = match quote.origin.as_ref().and_then(|origin| place_name(tab, origin)) {
            Some(place) => format!("{who} · {place}"),
            None => who,
        };
        names.push((stored.seq, who));
    }
    names
}

/// Writes by name the people the messages of a page point at. Returns where they are
/// in each message that points at somebody, by the message's place in the archive.
fn name_people(page: &mut zapspace_model::MessagePage, tab: &AccountTab) -> Vec<(i64, Vec<std::ops::Range<usize>>)> {
    let (archive, own) = (tab.handle.archive(), tab.profile.phone.as_deref());
    // The same few people are pointed at again and again in a conversation.
    let mut known: HashMap<String, Option<String>> = HashMap::new();
    let mut marks = Vec::new();
    for stored in &mut page.messages {
        // The words of the message it answers point at people the same way.
        if let Some(quote) = stored.message.quote.as_mut().filter(|quote| quote.text.contains('@')) {
            let pointed = format::name_mentions(&quote.text, |digits| {
                known.entry(digits.to_owned()).or_insert_with(|| mentioned(archive, own, digits)).clone()
            });
            if let Some(named) = pointed.text {
                quote.text = named;
            }
        }
        // Words the service dressed are kept as they came: its marks count their bytes.
        if stored.message.extra.as_ref().is_some_and(|extra| !extra.spans.is_empty()) {
            continue;
        }
        let Some(text) = stored.message.text.as_deref().filter(|text| text.contains('@')) else {
            continue;
        };
        let pointed = format::name_mentions(text, |digits| {
            known.entry(digits.to_owned()).or_insert_with(|| mentioned(archive, own, digits)).clone()
        });
        if let Some(named) = pointed.text {
            stored.message.text = Some(named);
        }
        if !pointed.spans.is_empty() {
            marks.push((stored.seq, pointed.spans));
        }
    }
    marks
}

// ---------------------------------------------------------------------------
// What only some services have
// ---------------------------------------------------------------------------

/// What the top of a conversation says of the history the service keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OlderLine {
    /// The service is being asked.
    Asking,
    /// It could not be asked: the user may try again.
    Failed,
    /// There is nothing from before.
    Start,
}

/// What stands in the place of the box where messages are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instead {
    /// The account is not in the channel or the group: a button to enter it.
    Join { channel: bool, joining: bool },
    /// Only who runs it writes there.
    ReadOnly { channel: bool },
    /// A program that hears nothing until it is started: a button that starts it.
    Start,
}

impl Model {
    /// The name of the service an account is of, for what is said when it refuses something.
    fn service_name(&self, account: AccountId) -> &'static str {
        let channel = self.tabs.iter().find(|tab| tab.handle.id() == account).map(|tab| tab.profile.channel);
        format::channel_name(channel.unwrap_or(Channel::WhatsApp))
    }

    /// The chat on screen: the position of its account, and how the service state knows it.
    fn place(&self) -> Option<(usize, Place)> {
        let (index, jid) = self.current_chat()?;
        Some((index, (self.tabs[index].handle.id(), jid.clone())))
    }

    /// What the chat on screen is, beyond what its address tells.
    pub fn flags_here(&self) -> ChatFlags {
        let Some(row) = self.current_row() else { return ChatFlags::NONE };
        // What the account may do in a topic is what it may do in its group, and then some.
        let group = self.current_chat().and_then(|(tab, jid)| self.group_of(tab, jid)).map(|row| row.chat.flags);
        match group {
            Some(group) => {
                let shared = ChatFlags(group.0 & (ChatFlags::READ_ONLY.0 | ChatFlags::NOT_JOINED.0));
                ChatFlags(row.chat.flags.0 | shared.0)
            }
            None => row.chat.flags,
        }
    }

    /// "digitando…" for a chat, while somebody writes in it.
    pub fn typing_in(&self, account: AccountId, chat: &Jid) -> Option<String> {
        let place = (account, chat.clone());
        let names = self.service.typists(&place, Instant::now());
        (!names.is_empty()).then(|| format::typing_text(&names, chat.is_group()))
    }

    /// When to draw again for what passes by itself: "digitando…" and the passing notice.
    pub fn service_wakes_in(&self) -> Option<Duration> {
        let now = Instant::now();
        let toast = self.service.toast(now).map(|(_, left)| left);
        [self.service.typing_ends_in(now), toast].into_iter().flatten().min()
    }

    /// The user wrote in the box of the chat on screen: the service is told, now and then,
    /// where it wants to be. An account that is not connected tells nothing.
    pub fn wrote(&mut self) {
        let Some((index, place)) = self.place() else {
            return;
        };
        let tab = &self.tabs[index];
        if tab.profile.channel.caps().typing && tab.link.is_online() && self.service.wrote(&place, Instant::now()) {
            tab.handle.typing(&place.1);
        }
    }

    /// What the chat on screen needs from the service once it is on screen: the sponsored
    /// messages of a channel, each time it is opened, and the commands of a program, once.
    pub fn tend_service(&mut self) {
        let Some((index, place)) = self.place() else {
            self.service.leave_sponsored();
            return;
        };
        let flags = self.flags_here();
        let tab = &self.tabs[index];
        let (caps, online) = (tab.profile.channel.caps(), tab.link.is_online());
        if caps.channels && place.1.is_channel() {
            if online && self.service.wants_sponsored(&place) {
                tab.handle.ask_sponsored(&place.1);
            }
        } else {
            self.service.leave_sponsored();
        }
        if caps.bots && online && flags.has(ChatFlags::BOT) && self.service.wants_commands(&place) {
            tab.handle.ask_bot_commands(&place.1);
        }
    }

    /// The top of the chat on screen was reached with nothing older kept here: the service is
    /// asked for what it has from before, a page at a time. `again` is the user asking
    /// after a page that could not be brought.
    pub fn want_older(&mut self, again: bool) {
        let Some(thread) = &self.thread else {
            return;
        };
        if thread.older().is_some() {
            return;
        }
        let place = (thread.account, thread.chat.clone());
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == place.0) else {
            return;
        };
        if !tab.profile.channel.caps().history_on_demand || !tab.link.is_online() {
            return;
        }
        if self.service.wants_older(&place, again) {
            tab.handle.load_older(&place.1);
        }
    }

    /// What the top of the chat on screen says of the history the service keeps; nothing
    /// where the service is not asked for it, or while there is still more kept here.
    pub fn older_line(&self) -> Option<OlderLine> {
        let thread = self.thread.as_ref()?;
        let tab = self.tabs.iter().find(|tab| tab.handle.id() == thread.account)?;
        if !tab.profile.channel.caps().history_on_demand || thread.older().is_some() {
            return None;
        }
        match self.service.older(&(thread.account, thread.chat.clone())) {
            Older::Unknown => None,
            Older::Asking => Some(OlderLine::Asking),
            Older::Failed => Some(OlderLine::Failed),
            Older::Start => Some(OlderLine::Start),
        }
    }

    /// Whether the chat on screen keeps room at its top for what is said of older history.
    pub fn older_on_demand(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| {
            self.tabs
                .iter()
                .find(|tab| tab.handle.id() == thread.account)
                .is_some_and(|tab| tab.profile.channel.caps().history_on_demand)
        })
    }

    /// Reads what the archive now has from before the first row on screen, and puts it there.
    fn read_before_first(&mut self) {
        let Some(thread) = self.thread.as_mut() else {
            return;
        };
        // While there is more kept here than is loaded, scrolling brings it.
        if thread.older().is_some() {
            return;
        }
        let Some(first) = thread.rows().first() else {
            // Nothing was on screen: what came is read as the chat's newest page. Only what
            // is really kept now counts as gained, or an answer that brought nothing and
            // promised more would be asked for again without end.
            self.thread_stale = true;
            let came = self.tabs.iter().find(|tab| tab.handle.id() == thread.account).is_some_and(|tab| {
                tab.handle.archive().page(&thread.chat, None, 1).is_ok_and(|page| !page.messages.is_empty())
            });
            if came {
                self.service.rows_came_before(1);
                self.service.take_older_added();
            }
            return;
        };
        let cursor = Cursor { timestamp: first.message.timestamp, seq: first.seq };
        let Some(tab) = self.tabs.iter().find(|tab| tab.handle.id() == thread.account) else {
            return;
        };
        if let Ok(mut page) = tab.handle.archive().page(&thread.chat, Some(cursor), OLDER_PAGE) {
            let marks = name_people(&mut page, tab);
            let quotes = name_quotes(&page, tab, &thread.chat);
            let added = thread.prepend_older(page);
            thread.mark_mentions(marks);
            thread.mark_quotes(quotes);
            self.service.rows_came_before(added);
        }
    }

    /// The service gave a message sent from here an id of its own: whatever holds it by
    /// the old one (an answer being written, what was picked, a question on screen) follows.
    fn message_renamed(&mut self, account: AccountId, chat: Jid, from: &MessageId, to: &MessageId) {
        let swap = |id: &mut MessageId| {
            if id == from {
                *id = to.clone();
            }
        };
        if self.thread.as_ref().is_some_and(|thread| thread.account == account && thread.chat == chat) {
            if let Some(replying) = &mut self.replying {
                swap(&mut replying.quote.id);
            }
            for ids in [&mut self.picked, &mut self.revoke_asked, &mut self.remove_asked].into_iter().flatten() {
                ids.iter_mut().for_each(swap);
            }
            if let Some(thread) = &mut self.thread {
                for row in thread.rows_mut() {
                    swap(&mut row.message.id);
                    if let Some(quote) = &mut row.message.quote {
                        swap(&mut quote.id);
                    }
                }
            }
            self.renamed.push((from.clone(), to.clone()));
            self.thread_stale = true;
        }
        if let Some(editing) = &mut self.editing
            && editing.account == account
            && editing.chat == chat
        {
            swap(&mut editing.id);
        }
        if let Some(percent) = self.sending.remove(&(account, from.clone())) {
            self.sending.insert((account, to.clone()), percent);
        }
        if let Some(file) = self.sticker_files.remove(&(account, from.clone())) {
            self.sticker_files.insert((account, to.clone()), file);
        }
        if self.previewing.remove(&(account, from.clone())) {
            self.previewing.insert((account, to.clone()));
        }
        self.service.renamed(&(account, chat), from, to);
    }

    /// Sends words to the chat on screen as they are, leaving what is being typed alone:
    /// a ready answer, a command, the start of a program. Says whether they went.
    pub fn say(&mut self, words: &str) -> bool {
        let Some((index, place)) = self.place() else {
            return false;
        };
        let words = words.trim();
        if words.is_empty() || self.instead().is_some_and(|instead| instead != Instead::Start) {
            return false;
        }
        self.tabs[index].handle.send_text(&place.1, words);
        self.service.sent();
        true
    }

    /// What stands in the place of the box in the chat on screen, where the account cannot
    /// simply write: a channel, a group it is not in, a program that was not started.
    pub fn instead(&self) -> Option<Instead> {
        let (index, place) = self.place()?;
        let caps = self.tabs[index].profile.channel.caps();
        if !(caps.channels || caps.bots) {
            return None;
        }
        let flags = self.flags_here();
        let channel = place.1.is_channel();
        if flags.has(ChatFlags::NOT_JOINED) {
            let joining = self.service.joining.as_ref() == Some(&place);
            return Some(Instead::Join { channel, joining });
        }
        if flags.has(ChatFlags::READ_ONLY) {
            return Some(Instead::ReadOnly { channel });
        }
        // A program hears nothing until it is started; one with which nothing was ever
        // said is started the same way. Once the account wrote to it, it was started,
        // whenever the service comes to say so.
        if !flags.has(ChatFlags::BOT) {
            return None;
        }
        let silent = self.thread.as_ref().is_some_and(|thread| thread.is_empty()) && !self.thread_stale;
        // The rows are looked through only for a program not yet started: this runs every frame.
        let wrote = || self.thread.as_ref().is_some_and(|thread| thread.rows().iter().any(|row| row.message.from_me));
        let unstarted = flags.has(ChatFlags::NOT_STARTED) && !wrote();
        (unstarted || silent).then_some(Instead::Start)
    }

    /// Enters the channel or the group on screen.
    pub fn join_here(&mut self) {
        let Some((index, place)) = self.place() else {
            return;
        };
        // One the service has not answered yet is not asked for twice; another chat is not held by it.
        if self.service.joining.as_ref() == Some(&place) {
            return;
        }
        let tab = &self.tabs[index];
        if !tab.link.is_online() {
            self.notice = Some(format!("\"{}\" não está conectada agora.", tab.profile.label));
            return;
        }
        tab.handle.join(&place.1);
        self.service.joining = Some(place);
    }

    /// Presses a button under a message of the chat on screen: the one at `column` of `row`.
    /// Says whether words were sent (the reader is taken to them).
    pub fn press_button(&mut self, id: &MessageId, row: usize, column: usize) -> bool {
        let Some((index, place)) = self.place() else {
            return false;
        };
        let button = self.thread.as_ref().and_then(|thread| {
            let message = &thread.rows().iter().find(|row| row.message.id == *id)?.message;
            message.extra.as_ref()?.buttons.get(row)?.get(column).cloned()
        });
        let Some(button) = button else {
            return false;
        };
        match button.action {
            ButtonAction::Callback(data) => {
                let tab = &self.tabs[index];
                // While the bot has not answered a button of this chat, another is not pressed,
                // and it is said why. A press left without answer in another chat holds nothing.
                if self.service.pressing.as_ref().is_some_and(|pressing| pressing.place == place) {
                    self.service.say("Aguarde a resposta do bot.", Instant::now());
                    return false;
                }
                if !tab.link.is_online() {
                    self.service.say(format!("\"{}\" não está conectada agora.", tab.profile.label), Instant::now());
                    return false;
                }
                tab.handle.press_button(&place.1, id, data.clone());
                self.service.pressing = Some(Pressing { place, message: id.clone(), data });
                false
            }
            ButtonAction::Url(url) => {
                match crate::dress::address(&url) {
                    Some(url) => self.service.open_asked = Some(url),
                    None => self.service.say(ONLY_IN_TELEGRAM, Instant::now()),
                }
                false
            }
            ButtonAction::Say => self.say(&button.text),
            ButtonAction::Unsupported => false,
        }
    }

    /// The keyboard of ready answers on show over the box of the chat on screen.
    pub fn keyboard_here(&self) -> Option<(MessageId, Vec<Vec<Button>>)> {
        let (index, place) = self.place()?;
        if !self.tabs[index].profile.channel.caps().bots || self.instead().is_some() {
            return None;
        }
        let thread = self.thread.as_ref()?;
        let (id, rows) = self.service.keyboard(&place, thread.rows().iter().rev().map(|row| &row.message))?;
        Some((id.clone(), rows.to_vec()))
    }

    /// Sends a ready answer of the keyboard that the message `id` put on show.
    pub fn press_key(&mut self, id: &MessageId, words: &str) -> bool {
        let Some((_, place)) = self.place() else {
            return false;
        };
        let sent = self.say(words);
        if sent {
            self.service.keyboard_used(place, id.clone());
        }
        sent
    }

    /// The commands of the program on screen that what is typed can still become.
    pub fn commands_here(&self, draft: &str) -> Vec<zapspace_wa::BotCommand> {
        let Some((_, place)) = self.place() else {
            return Vec::new();
        };
        match self.service.commands(&place) {
            service::Commands::Known(commands) => service::commands_for(draft, commands).into_iter().cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// The sponsored messages shown at the end of the channel on screen.
    pub fn sponsored_here(&self) -> &[zapspace_wa::Sponsored] {
        match self.thread.as_ref() {
            Some(thread) => self.service.sponsored(&(thread.account, thread.chat.clone())),
            None => &[],
        }
    }

    /// A sponsored message of the channel on screen is in view: the service is told, once.
    pub fn sponsored_seen(&mut self, token: &[u8]) {
        if let Some((index, place)) = self.place()
            && self.service.sponsored_shown(token)
        {
            self.tabs[index].handle.sponsored_seen(&place.1, token.to_vec());
        }
    }

    /// A sponsored message of the channel on screen was clicked: the service is told.
    pub fn sponsored_clicked(&mut self, token: &[u8]) {
        if let Some((index, place)) = self.place() {
            self.tabs[index].handle.sponsored_clicked(&place.1, token.to_vec());
        }
    }

    /// Looks for who goes by a name on the service ("@name"), from the account of the chat on screen.
    pub fn find_mentioned(&mut self, name: &str) {
        if let Some((index, _)) = self.place()
            && self.tabs[index].profile.channel.caps().start_by_handle
        {
            self.start_chat(index, name);
        }
    }
}

/// What is said of a button that does something this app does not do.
pub const ONLY_IN_TELEGRAM: &str = "Disponível só no aplicativo do Telegram";

/// What stands for the page of an address where nothing is asked of the network.
fn pretend_page(shown: &str) -> LinkPreview {
    use zapspace_media::image::{ImageFormat, Rgb, RgbImage};
    let picture = RgbImage::from_fn(96, 96, |x, y| Rgb([40 + x as u8, 110 + y as u8, 150]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    let thumbnail = picture.write_to(&mut bytes, ImageFormat::Jpeg).ok().map(|()| bytes.into_inner());
    LinkPreview {
        url: shown.to_owned(),
        title: "Página de demonstração".to_owned(),
        description: Some("Na demonstração nada é buscado na internet: esta prévia é de mentira.".to_owned()),
        thumbnail,
        size: None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::runtime::Runtime;
    use tokio::sync::broadcast;
    use tokio::time::{sleep, timeout};
    use zapspace_core::{StaticKeys, WorkspaceConfig};
    use zapspace_model::{DeliveryStatus, FolderRules};
    use zapspace_wa::mock::{MockBackend, MockServer, fake_history};

    use super::*;

    #[test]
    fn an_account_that_did_not_open_says_why_in_the_users_words() {
        let newer = broken_text("storage: the archive uses schema 11, but this build only understands up to 10");
        assert!(newer.contains("versão mais nova") && newer.contains("Atualize"), "{newer}");
        let other = broken_text("storage: database error: file is not a database");
        assert!(other.contains("não puderam ser abertos") && other.contains("file is not a database"), "{other}");
    }

    const ANA: &str = "5511911110001@s.whatsapp.net";
    const BRUNO: &str = "5511911110002@s.whatsapp.net";
    const EMPRESA: usize = 0;
    const PESSOAL: usize = 1;

    /// A workspace of two linked mock accounts, each with two chats of history.
    struct Fixture {
        runtime: Runtime,
        workspace: Workspace,
        servers: Vec<Arc<MockServer>>,
        events: broadcast::Receiver<Event>,
        model: Model,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let runtime = Runtime::new().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let backend = MockBackend::new();
            let (workspace, servers, events) = runtime.block_on(async {
                let workspace = Workspace::open(
                    WorkspaceConfig::new(dir.path()),
                    Arc::new(backend.clone()),
                    &StaticKeys::ephemeral(),
                )
                .await
                .unwrap();
                let events = workspace.subscribe();
                let mut servers = Vec::new();
                for (label, phone) in [("Empresa", "5511900000001"), ("Pessoal", "5511900000003")] {
                    let handle = workspace.add_account(label, Rgb(0x25, 0xd3, 0x66), None).await.unwrap();
                    let server = backend.server(handle.id());
                    server.set_profile(phone, label);
                    server.queue_history(fake_history(&Jid::new(ANA), "Ana Souza", 30, 10));
                    server.queue_history(fake_history(&Jid::new(BRUNO), "Bruno Lima", 20, 30));
                    let mut state = handle.watch_link_state();
                    timeout(Duration::from_secs(10), state.wait_for(|s| matches!(s, LinkState::Pairing(_))))
                        .await
                        .unwrap()
                        .unwrap();
                    server.scan();
                    timeout(Duration::from_secs(10), state.wait_for(LinkState::is_online)).await.unwrap().unwrap();
                    let filled = async {
                        while handle.archive().stats().map_or(0, |stats| stats.messages) < 50 {
                            sleep(Duration::from_millis(20)).await;
                        }
                    };
                    timeout(Duration::from_secs(10), filled).await.unwrap();
                    servers.push(server);
                }
                (workspace, servers, events)
            });
            let model = Model::new(workspace.clone(), Clock::utc());
            Self { runtime, workspace, servers, events, model, _dir: dir }
        }

        /// Hands the model every event the engine has produced so far, after
        /// giving the engine a moment to finish what it is doing.
        fn settle(&mut self) {
            self.runtime.block_on(async { sleep(Duration::from_millis(250)).await });
            while let Ok(event) = self.events.try_recv() {
                self.model.apply(Msg::Event(event));
            }
            self.model.refresh();
        }

        /// Settles until `done` says that what is waited for has happened: a busy machine
        /// takes longer than one moment. Gives up after some ten seconds.
        fn settle_until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
            for _ in 0..40 {
                self.settle();
                if done(self) {
                    return;
                }
            }
            panic!("it took too long: {what}");
        }

        /// Whether the archive of an account holds this message of the chat with Ana.
        fn holds(&self, tab: usize, id: &MessageId) -> bool {
            matches!(self.model.tabs[tab].handle.archive().message(&jid(ANA), id), Ok(Some(_)))
        }

        /// The (account, title) of every line of the list, in order.
        fn lines(&self) -> Vec<(usize, String)> {
            self.model.list.iter().map(|&entry| (entry.tab, self.model.entry(entry).1.title.clone())).collect()
        }
    }

    fn jid(text: &str) -> Jid {
        Jid::new(text)
    }

    #[test]
    fn it_starts_on_every_account_with_all_their_chats_in_one_list() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let model = &fixture.model;
        assert_eq!(model.scope, Scope::All);
        assert_eq!(model.tabs.len(), 2);
        assert_eq!(model.tabs[EMPRESA].profile.label, "Empresa");
        assert_eq!(model.tabs[PESSOAL].profile.label, "Pessoal");
        assert!(model.tabs[EMPRESA].link.is_online());
        assert_eq!(model.list.len(), 4, "two chats of each account: {:?}", fixture.lines());
        let accounts: Vec<usize> = model.list.iter().map(|entry| entry.tab).collect();
        assert!(accounts.contains(&EMPRESA) && accounts.contains(&PESSOAL));
        // Ana's last message is newer than Bruno's in both accounts, so her two chats come first.
        let titles: Vec<String> = fixture.lines().into_iter().map(|(_, title)| title).collect();
        assert_eq!(titles, ["Ana Souza", "Ana Souza", "Bruno Lima", "Bruno Lima"]);
        let stamps: Vec<Timestamp> = model.list.iter().map(|&entry| model.entry(entry).1.chat.last_timestamp).collect();
        assert!(stamps.windows(2).all(|pair| pair[0] >= pair[1]), "the most recent first: {stamps:?}");
        assert!(model.thread.is_none(), "no chat is open until the user picks one");
    }

    #[test]
    fn a_sound_that_arrives_is_brought_and_written_down_by_itself_where_the_account_says_so() {
        use zapspace_wa::mock::fake_incoming;

        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.scribe = crate::scribe::Scribe::with_helper("/bin/zapspace-transcribe");
        let voice = |raw: &[u8]| {
            let mut message = fake_incoming(&jid(ANA), "Ana Souza", Duration::ZERO);
            message.kind = zapspace_model::MessageKind::Voice;
            message.text = None;
            message.raw = Some(raw.to_vec());
            message
        };
        let written = |tasks: Vec<Task>| -> Vec<MediaKey> {
            let keys = tasks.into_iter().filter_map(|task| match task {
                Task::Transcribe { key, .. } => Some(key),
                _ => None,
            });
            keys.collect()
        };
        for (server, raw) in [(EMPRESA, &b"one"[..]), (EMPRESA, b"two"), (PESSOAL, b"three")] {
            fixture.servers[server].host_file(raw, MediaPart::Main, vec![7; 64]);
        }

        // An account starts without it: the voice note is a message as any other.
        assert!(!fixture.model.tabs[EMPRESA].profile.transcribe);
        let first = voice(b"one");
        let id = first.id.clone();
        fixture.servers[EMPRESA].deliver(vec![first]);
        fixture.settle_until("the first sound arrives", |fixture| fixture.holds(EMPRESA, &id));
        fixture.settle();
        assert!(fixture.servers[EMPRESA].fetched().is_empty(), "nothing is brought that nobody asked for");
        assert!(written(fixture.model.take_tasks()).is_empty());

        // Set to it, the next one is brought and handed to be written down, with no click.
        fixture.model.set_transcribe(EMPRESA, true);
        fixture.settle();
        assert!(fixture.model.tabs[EMPRESA].profile.transcribe);
        assert!(!fixture.model.tabs[PESSOAL].profile.transcribe, "the choice is of one account");
        let second = voice(b"two");
        let id = second.id.clone();
        fixture.servers[EMPRESA].deliver(vec![second]);
        let third = voice(b"three");
        let other = third.id.clone();
        fixture.servers[PESSOAL].deliver(vec![third]);
        fixture.settle_until("the sound of the other account arrives", |fixture| fixture.holds(PESSOAL, &other));
        let mut keys = Vec::new();
        fixture.settle_until("the second sound is handed to be written down", |fixture| {
            keys.extend(written(fixture.model.take_tasks()));
            !keys.is_empty()
        });
        assert_eq!(fixture.servers[EMPRESA].fetched(), [(b"two".to_vec(), MediaPart::Main)]);
        assert!(fixture.servers[PESSOAL].fetched().is_empty());
        let account = fixture.model.tabs[EMPRESA].handle.id();
        let key = MediaKey { account, chat: jid(ANA), id, part: MediaPart::Main };
        assert_eq!(keys, std::slice::from_ref(&key));
        assert_eq!(fixture.model.scribe.busy_in(account, &jid(ANA)), std::slice::from_ref(&key.id));

        // Nobody asked: a sound in which nobody speaks is not worth a word.
        fixture.model.notice = None;
        let outcome = Err(crate::scribe::Trouble::Silent);
        fixture.model.apply(Msg::Attach(attach::Done::Transcribed { key, outcome }));
        assert_eq!(fixture.model.notice, None);
        assert!(fixture.model.scribe.busy_in(account, &jid(ANA)).is_empty());

        // The choice is kept with the account, and can be taken back.
        let kept = fixture.workspace.accounts()[EMPRESA].profile().transcribe;
        assert!(kept);
        fixture.model.set_transcribe(EMPRESA, false);
        fixture.settle();
        assert!(!fixture.model.tabs[EMPRESA].profile.transcribe);
    }

    #[test]
    fn where_the_recognizer_reads_a_model_it_is_offered_first_and_the_sounds_wait_for_it() {
        use zapspace_wa::mock::fake_incoming;

        use crate::scribe::{Reader, Scribe, Trouble};
        use crate::speech::{Stage, Stopped, Trouble as Lost};

        let mut fixture = Fixture::new();
        fixture.settle();
        let model = PathBuf::from("/dados/fala/modelo.bin");
        let own = Reader { helper: PathBuf::from("/bin/zapspace-whisper"), model: Some(model.clone()) };
        fixture.model.scribe = Scribe::with_readers(vec![own], false);
        // Nothing is asked of the network here.
        fixture.model.pretend_sound = true;
        let voice = |raw: &[u8]| {
            let mut message = fake_incoming(&jid(ANA), "Ana Souza", Duration::ZERO);
            message.kind = zapspace_model::MessageKind::Voice;
            message.text = None;
            message.raw = Some(raw.to_vec());
            message
        };
        let written = |tasks: Vec<Task>| -> Vec<MediaKey> {
            let keys = tasks.into_iter().filter_map(|task| match task {
                Task::Transcribe { key, .. } => Some(key),
                _ => None,
            });
            keys.collect()
        };
        for raw in [&b"one"[..], b"two"] {
            fixture.servers[EMPRESA].host_file(raw, MediaPart::Main, vec![7; 64]);
        }
        let account = fixture.model.tabs[EMPRESA].handle.id();
        let key = |id: &MessageId| MediaKey { account, chat: jid(ANA), id: id.clone(), part: MediaPart::Main };

        // Setting an account to have its sounds written down offers the model. "Not now"
        // takes the question away, and the choice of the account stays.
        fixture.model.set_transcribe(EMPRESA, true);
        fixture.settle();
        assert!(matches!(fixture.model.speech, Stage::Asked) && fixture.model.speech_shown);
        fixture.model.hide_speech();
        assert!(matches!(fixture.model.speech, Stage::Quiet) && !fixture.model.speech_shown);
        assert!(fixture.model.tabs[EMPRESA].profile.transcribe);

        // A sound that arrives waits for the model: nothing is brought for nothing.
        let first = voice(b"one");
        let first_id = first.id.clone();
        fixture.servers[EMPRESA].deliver(vec![first]);
        fixture.settle();
        fixture.settle();
        assert!(fixture.servers[EMPRESA].fetched().is_empty());

        // One the user asks for has the model offered, and waits too.
        let second = voice(b"two");
        let second_id = second.id.clone();
        fixture.servers[EMPRESA].deliver(vec![second.clone()]);
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.refresh();
        fixture.model.transcribe_media(&second);
        fixture.settle();
        assert!(matches!(fixture.model.speech, Stage::Asked) && fixture.model.speech_shown);
        assert!(fixture.servers[EMPRESA].fetched().is_empty());
        assert!(fixture.model.scribe.busy_in(account, &jid(ANA)).is_empty());

        // "Download": one bringing for the background, to where the helper reads it from.
        fixture.model.bring_speech();
        fixture.model.bring_speech();
        let orders = fixture.model.take_speech_orders();
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].file, model);
        assert!(orders[0].pretend, "the demonstration brings nothing");
        assert!(matches!(fixture.model.speech, Stage::Bringing(_)));
        // Its window closed, it goes on; given up, the background is told.
        fixture.model.hide_speech();
        assert!(matches!(fixture.model.speech, Stage::Bringing(_)) && !fixture.model.speech_shown);
        fixture.model.cancel_speech();
        assert_eq!(crate::speech::bring(&orders[0]), Err(Stopped::ByTheUser));

        // It fails with nobody looking: a line says so, and it can be tried again.
        fixture.model.notice = None;
        fixture.model.apply(Msg::Speech(Err(Stopped::By(Lost::Network))));
        assert!(matches!(fixture.model.speech, Stage::Failed(Lost::Network)));
        assert_eq!(fixture.model.notice.as_deref(), Some(Lost::Network.text()));
        assert!(fixture.model.scribe.needs_model());
        fixture.model.bring_speech();
        assert_eq!(fixture.model.take_speech_orders().len(), 1);

        // It arrives: the sound the user asked for and the one that came by itself go.
        fixture.model.apply(Msg::Speech(Ok(())));
        assert!(matches!(fixture.model.speech, Stage::Quiet) && !fixture.model.speech_shown);
        assert!(!fixture.model.scribe.needs_model());
        fixture.settle();
        fixture.settle();
        let mut fetched = fixture.servers[EMPRESA].fetched();
        fetched.sort();
        assert_eq!(fetched, [(b"one".to_vec(), MediaPart::Main), (b"two".to_vec(), MediaPart::Main)]);
        let mut keys = written(fixture.model.take_tasks());
        keys.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        let mut wanted = vec![key(&first_id), key(&second_id)];
        wanted.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        assert_eq!(keys, wanted);

        // The file is gone when the helper looks for it: the one who asked is offered the
        // model again, with no line about a failure, and the sound waits once more.
        fixture.model.notice = None;
        let outcome = Err(Trouble::NeedsModel);
        fixture.model.apply(Msg::Attach(attach::Done::Transcribed { key: key(&second_id), outcome }));
        assert_eq!(fixture.model.notice, None);
        assert!(matches!(fixture.model.speech, Stage::Asked) && fixture.model.speech_shown);
        assert!(fixture.model.scribe.needs_model());
        // Of the one nobody asked for, nothing more is said while the question is up.
        let outcome = Err(Trouble::NeedsModel);
        fixture.model.apply(Msg::Attach(attach::Done::Transcribed { key: key(&first_id), outcome }));
        assert_eq!(fixture.model.notice, None);
        // Where a bringing only pretends, nothing is there at its end, and that is said.
        fixture.model.bring_speech();
        fixture.model.apply(Msg::Speech(Err(Stopped::Pretended)));
        assert!(matches!(fixture.model.speech, Stage::Quiet) && !fixture.model.speech_shown);
        assert!(fixture.model.notice.as_deref().is_some_and(|notice| notice.contains("demonstração")));
        assert!(fixture.model.scribe.needs_model());
    }

    #[test]
    fn saving_where_the_user_says_asks_for_one_window_at_a_time_and_remembers_the_folder() {
        use zapspace_model::{MediaInfo, MessageKind};

        use crate::open::Viewer;

        let mut fixture = Fixture::new();
        fixture.settle();
        let model = &mut fixture.model;
        let account = model.tabs[EMPRESA].handle.id();
        let key = MediaKey { account, chat: jid(ANA), id: MessageId::new("3EB0AAAA"), part: MediaPart::Main };
        let photo = PathBuf::from("/tmp/viewing/0123abcd-a.jpg");
        model.opened.viewer = Some(Viewer {
            key: key.clone(),
            path: photo.clone(),
            name: "Foto do ZapSpace".into(),
            image: None,
            failed: false,
            film: false,
            once: false,
        });

        // From the viewer: the file is here, the window is asked for at once, in Downloads.
        model.save_viewed_as();
        let asked = model.take_save_asks();
        let downloads = crate::open::downloads();
        assert_eq!(asked, [SaveAsk { from: photo.clone(), name: "Foto do ZapSpace.jpg".into(), folder: downloads }]);
        assert!(model.take_tasks().is_empty(), "nothing is copied until the user says where");
        // While it is open, another is not asked for, and a line says why.
        model.save_viewed_as();
        assert!(model.take_save_asks().is_empty());
        assert!(model.notice.take().is_some_and(|text| text.contains("já está aberta")));

        // The user gave up: nothing is said, and the next one opens.
        model.apply(Msg::SavedAs(Ok(None)));
        assert_eq!(model.notice, None);
        model.save_viewed_as();
        assert_eq!(model.take_save_asks().len(), 1);

        // Saved: a line says under what name and where, and the next window starts there.
        let fotos = std::env::temp_dir().join("Fotos da praia");
        model.apply(Msg::SavedAs(Ok(Some(fotos.join("Praia.jpg")))));
        assert_eq!(model.notice.take().as_deref(), Some("Salvo como \"Praia.jpg\" na pasta \"Fotos da praia\"."));

        // From the menu of a message: the file is brought first, then the window is asked for.
        let voice = Message {
            id: key.id.clone(),
            chat: jid(ANA),
            sender: jid(ANA),
            sender_name: None,
            from_me: false,
            timestamp: Timestamp::now(),
            kind: MessageKind::Voice,
            text: None,
            status: DeliveryStatus::Delivered,
            edited: false,
            forwarded: false,
            media: Some(MediaInfo { duration_ms: 4000, ..MediaInfo::default() }),
            raw: None,
            quote: None,
            extra: None,
        };
        assert!(model.opened.ask(key.clone(), Want::SaveAs, &voice));
        assert!(model.take_save_asks().is_empty(), "not before the file is here");
        let sound = PathBuf::from("/tmp/viewing/9f-a.ogg");
        model.apply(Msg::Event(Event::MediaFetched {
            account,
            chat: jid(ANA),
            message: key.id.clone(),
            part: MediaPart::Main,
            outcome: Ok(sound.clone()),
        }));
        assert_eq!(
            model.take_save_asks(),
            [SaveAsk { from: sound, name: "Nota de voz do ZapSpace.ogg".into(), folder: Some(fotos) }]
        );

        // A copy that could not be made is told as it came, and the way is free again.
        model.apply(Msg::SavedAs(Err("Não foi possível salvar: não consegui gravar na pasta \"Fotos\".".into())));
        assert!(model.notice.take().is_some_and(|text| text.contains("não consegui gravar")));
        model.save_viewed_as();
        assert_eq!(model.take_save_asks().len(), 1);
    }

    #[test]
    fn a_stretch_of_messages_is_picked_with_two_clicks_in_either_direction() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.settle();
        // One in the middle was taken back, and is passed over.
        fixture.model.thread.as_mut().unwrap().rows_mut()[5].message.kind = zapspace_model::MessageKind::Revoked;
        let ids: Vec<MessageId> =
            fixture.model.thread.as_ref().unwrap().rows().iter().map(|row| row.message.id.clone()).collect();
        let picked = |model: &Model| -> Vec<usize> {
            let picked = model.picked.clone().unwrap_or_default();
            (0..ids.len()).filter(|&index| picked.contains(&ids[index])).collect()
        };
        let model = &mut fixture.model;

        // With nothing picked, it is a click like any other, and never lets go of one.
        model.pick_through(&ids[3]);
        model.pick_through(&ids[3]);
        assert_eq!(picked(model), [3]);
        model.pick_through(&ids[7]);
        assert_eq!(picked(model), [3, 4, 6, 7]);
        // Upwards, from where the last one ended, keeping what was picked, none of it twice.
        model.pick_through(&ids[1]);
        assert_eq!(picked(model), [1, 2, 3, 4, 6, 7]);
        assert_eq!(model.picked.as_ref().unwrap().len(), 6);
        // One picked by itself is where the next stretch starts.
        model.toggle_pick(&ids[10]);
        model.pick_through(&ids[12]);
        assert_eq!(picked(model), [1, 2, 3, 4, 6, 7, 10, 11, 12]);
        // Letting go of one leaves the others.
        model.toggle_pick(&ids[11]);
        assert_eq!(picked(model), [1, 2, 3, 4, 6, 7, 10, 12]);
    }

    #[test]
    fn a_call_waits_for_its_devices_without_holding_the_window() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let account = fixture.model.tabs[EMPRESA].handle.id();
        let opening = |call| {
            let (tell, devices) = std::sync::mpsc::channel();
            (tell, Some(Opening { devices, call }))
        };
        let place = || OpeningFor::Place { account, chat: jid(ANA), video: false };

        // Still being opened: nothing is placed, and it is looked at again soon.
        let (tell, waiting) = opening(place());
        fixture.model.opening = waiting;
        assert_eq!(fixture.model.tend_talk(), Some(OPENING_LOOK));
        assert!(fixture.model.talk.is_none());
        tell.send(Ok(crate::talk::Rig::pretend())).ok().unwrap();
        fixture.model.tend_talk();
        assert!(fixture.model.opening.is_none());
        assert_eq!(fixture.model.talk.as_ref().unwrap().stage, TalkStage::Calling);
        fixture.model.talk = None;

        // Without a microphone there is no call, and the user is told why.
        let (tell, waiting) = opening(place());
        fixture.model.opening = waiting;
        tell.send(Err(crate::talk::TalkError::NoMicrophone)).ok().unwrap();
        assert_eq!(fixture.model.tend_talk(), None);
        assert!(fixture.model.talk.is_none());
        assert_eq!(fixture.model.notice.as_deref(), Some(crate::talk::TalkError::NoMicrophone.text()));

        // Whoever was calling gave up before they opened: they are let go of.
        let (tell, waiting) = opening(OpeningFor::Answer { id: "gone".to_owned(), video: false });
        fixture.model.opening = waiting;
        assert_eq!(fixture.model.tend_talk(), None);
        assert!(tell.send(Ok(crate::talk::Rig::pretend())).is_err());
    }

    #[test]
    fn photos_drawn_together_are_picked_together() {
        use zapspace_model::{MediaInfo, MessageKind};
        use zapspace_wa::mock::fake_incoming;

        let mut fixture = Fixture::new();
        fixture.settle();
        let sent: Vec<Message> = (0..12)
            .map(|index| {
                let mut message = fake_incoming(&jid(ANA), "Ana Souza", Duration::from_secs(60 - index));
                if (3..10).contains(&index) {
                    (message.kind, message.text) = (MessageKind::Image, None);
                    message.media = Some(MediaInfo { mime: "image/jpeg".to_owned(), ..MediaInfo::default() });
                }
                message
            })
            .collect();
        fixture.servers[EMPRESA].deliver(sent.clone());
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.settle();
        let model = &mut fixture.model;
        let picked = |model: &Model| -> Vec<usize> {
            let picked = model.picked.clone().unwrap_or_default();
            (0..sent.len()).filter(|&index| picked.contains(&sent[index].id)).collect()
        };
        let photos: Vec<MessageId> = sent[3..10].iter().map(|message| message.id.clone()).collect();
        model.pick_all(&photos);
        assert_eq!(picked(model), [3, 4, 5, 6, 7, 8, 9]);
        // One let go of by itself: the next click picks what is missing, the one after none.
        model.toggle_pick(&photos[2]);
        model.pick_all(&photos);
        assert_eq!(model.picked.as_ref().unwrap().len(), 7);
        model.pick_all(&photos);
        assert!(model.picked.is_none());
        // A stretch that ends on them, from either side, takes them all: the click is on the first.
        model.pick_through(&sent[1].id);
        model.pick_through(&photos[0]);
        assert_eq!(picked(model), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        model.picked = None;
        model.pick_through(&sent[11].id);
        model.pick_through(&photos[0]);
        assert_eq!(picked(model), [3, 4, 5, 6, 7, 8, 9, 10, 11]);
    }

    #[test]
    fn the_files_of_the_picked_messages_are_all_saved_with_one_click() {
        use zapspace_model::{MediaInfo, MessageKind};
        use zapspace_wa::mock::fake_incoming;

        let mut fixture = Fixture::new();
        fixture.settle();
        // What Ana sends: 22 photos, a document, a photo the server no longer has, and words.
        let sent: Vec<Message> = (0..25)
            .map(|index| {
                let mut message = fake_incoming(&jid(ANA), "Ana Souza", Duration::from_secs(60 - index));
                let raw = format!("file {index}").into_bytes();
                if index < 23 {
                    fixture.servers[EMPRESA].host_file(&raw, MediaPart::Main, vec![index as u8; 64]);
                }
                if index < 24 {
                    message.kind = if index == 22 { MessageKind::Document } else { MessageKind::Image };
                    let file_name = (index == 22).then(|| "Laudo.pdf".to_owned());
                    message.media = Some(MediaInfo { size: 64, file_name, ..MediaInfo::default() });
                    message.raw = Some(raw);
                    message.text = None;
                }
                message
            })
            .collect();
        fixture.servers[EMPRESA].deliver(sent.clone());
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.settle();

        // Words alone have nothing to save.
        fixture.model.toggle_pick(&sent[24].id);
        assert!(fixture.model.picked_files().is_empty());
        fixture.model.save_picked();
        assert!(fixture.model.picked.is_some() && fixture.model.notice.is_none());

        // Picked in any order, they are saved in the order of the conversation.
        for message in sent[..24].iter().rev() {
            fixture.model.toggle_pick(&message.id);
        }
        assert_eq!(fixture.model.picked_files().len(), 24);
        fixture.model.save_picked();
        assert!(fixture.model.picked.is_none(), "the picking is over");
        assert!(fixture.model.notice.as_deref().is_some_and(|said| said.contains("0 de 24")));

        let folder = tempfile::tempdir().unwrap();
        for _ in 0..40 {
            fixture.settle();
            for task in fixture.model.take_tasks() {
                if let Task::SaveOneOfMany(copy) = task {
                    assert_eq!(copy.folder, None, "in Downloads, without asking");
                    let copied = crate::open::save_copy(&copy.from, folder.path(), &copy.name)
                        .map_err(|error| error.to_string());
                    fixture.model.apply(Msg::Attach(attach::Done::SavedOneOfMany(copied)));
                }
            }
            if fixture.model.notice.as_deref().is_some_and(|said| said.starts_with("23 de 24")) {
                break;
            }
        }
        let said = fixture.model.notice.take().unwrap();
        assert!(said.starts_with("23 de 24 arquivos salvos") && said.contains("não guarda mais"), "{said}");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 23);
        assert!(folder.path().join("Laudo.pdf").is_file());
        let ending = |number: usize| if number == 0 { String::new() } else { format!(" ({})", number + 1) };
        for index in 0..22 {
            let names =
                ["jpg", "bin"].map(|kind| folder.path().join(format!("Foto do ZapSpace{}.{kind}", ending(index))));
            let bytes = names.iter().find_map(|path| std::fs::read(path).ok()).expect("every photo has its name");
            assert_eq!(bytes[0], index as u8, "in the order of the conversation");
        }
        assert!(fixture.model.opened.viewer.is_none(), "nothing opens by itself");
    }

    #[test]
    fn the_files_of_the_picked_messages_go_to_the_folder_the_user_chooses() {
        use zapspace_model::{MediaInfo, MessageKind};
        use zapspace_wa::mock::fake_incoming;

        let mut fixture = Fixture::new();
        fixture.settle();
        // A photo, a video, a document, and words.
        let kinds = [MessageKind::Image, MessageKind::Video, MessageKind::Document, MessageKind::Text];
        let sent: Vec<Message> = (0..4)
            .map(|index| {
                let mut message = fake_incoming(&jid(ANA), "Ana Souza", Duration::from_secs(60 - index as u64));
                message.kind = kinds[index];
                if index < 3 {
                    let raw = format!("file {index}").into_bytes();
                    fixture.servers[EMPRESA].host_file(&raw, MediaPart::Main, vec![index as u8; 64]);
                    message.media = Some(MediaInfo { size: 64, ..MediaInfo::default() });
                    message.raw = Some(raw);
                    message.text = None;
                }
                message
            })
            .collect();
        fixture.servers[EMPRESA].deliver(sent.clone());
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.settle();

        // Words alone open no window.
        fixture.model.toggle_pick(&sent[3].id);
        fixture.model.save_picked_as();
        assert!(fixture.model.take_folder_ask().is_none() && fixture.model.picked.is_some());

        for message in &sent[..3] {
            fixture.model.toggle_pick(&message.id);
        }
        fixture.model.save_picked_as();
        assert_eq!(fixture.model.take_folder_ask(), Some(crate::open::downloads()));
        assert!(fixture.model.take_folder_ask().is_none(), "one window");
        // While it is open another is not asked for, and a line says why.
        fixture.model.save_picked_as();
        assert!(fixture.model.take_folder_ask().is_none());
        assert!(fixture.model.notice.take().is_some_and(|text| text.contains("já está aberta")));

        // Given up: nothing is saved, nothing is said, and what was picked still is.
        fixture.model.apply(Msg::FolderChosen(Ok(None)));
        fixture.settle();
        assert!(fixture.model.notice.is_none() && fixture.model.picked.as_ref().is_some_and(|ids| ids.len() == 4));
        assert!(!fixture.model.take_tasks().iter().any(|task| matches!(task, Task::SaveOneOfMany(_))));

        // Chosen: all of them go there, and the picking is over.
        let folder = tempfile::tempdir().unwrap();
        let obra = folder.path().join("Obra");
        fixture.model.save_picked_as();
        assert!(fixture.model.take_folder_ask().is_some());
        fixture.model.apply(Msg::FolderChosen(Ok(Some(obra.clone()))));
        assert!(fixture.model.picked.is_none());
        assert_eq!(fixture.model.notice.as_deref(), Some("Salvando 3 arquivos na pasta \"Obra\"… 0 de 3"));
        for _ in 0..10 {
            fixture.settle();
            for task in fixture.model.take_tasks() {
                if let Task::SaveOneOfMany(copy) = task {
                    assert_eq!(copy.folder.as_ref(), Some(&obra));
                    let copied = crate::open::save_copy(&copy.from, &obra, &copy.name).map_err(|e| e.to_string());
                    fixture.model.apply(Msg::Attach(attach::Done::SavedOneOfMany(copied)));
                }
            }
        }
        assert_eq!(fixture.model.notice.take().as_deref(), Some("3 arquivos salvos na pasta \"Obra\"."));
        assert_eq!(std::fs::read_dir(&obra).unwrap().count(), 3);

        // The next window starts there, and one that did not open says so and frees the way.
        fixture.model.save_files_as(&sent[..2]);
        assert_eq!(fixture.model.take_folder_ask(), Some(Some(obra)));
        fixture.model.apply(Msg::FolderChosen(Err("O macOS não abriu a janela.".into())));
        assert!(fixture.model.notice.take().is_some_and(|text| text.contains("não abriu")));

        // One file alone has the window for saving, where its name can be changed too.
        fixture.model.toggle_pick(&sent[0].id);
        fixture.model.save_picked_as();
        assert!(fixture.model.picked.is_none() && fixture.model.take_folder_ask().is_none());
        fixture.settle();
        assert_eq!(fixture.model.take_save_asks().len(), 1);
    }

    #[test]
    fn a_message_goes_with_the_page_of_its_address_unless_the_user_takes_it_away() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        let write = |model: &mut Model, text: &str| *model.draft_mut().unwrap() = text.to_owned();
        let page = |title: &str| LinkPreview {
            url: "https://www.exemplo.com.br/pao".into(),
            title: title.into(),
            description: Some("Receita de pão".into()),
            thumbnail: Some(vec![0xff, 0xd8, 0xff]),
            size: None,
        };
        let came = |model: &mut Model, serial: u64, preview: Option<LinkPreview>| {
            model.apply(Msg::LinkPreview { serial, preview });
        };
        // What the service was handed with the last message: its words, its page, "without a page".
        let last = |fixture: &mut Fixture| {
            fixture.settle();
            let sent = fixture.servers[EMPRESA].sent().pop().expect("a message went");
            (sent.text, sent.link, sent.bare_link)
        };

        // Words with no address have no page, and nothing to wait for.
        write(&mut fixture.model, "oi, tudo bem?");
        assert!(fixture.model.tend_draft_link().is_none());
        assert!(fixture.model.draft_page().is_none());

        // An address is typed: its page is asked for once the typing rests, not before.
        write(&mut fixture.model, "veja www.exemplo.com.br/pao agora");
        assert!(fixture.model.tend_draft_link().is_some(), "it waits for the typing to rest");
        assert!(fixture.model.take_link_asks().is_empty());
        fixture.model.rest_draft_link();
        assert!(fixture.model.tend_draft_link().is_none());
        let asks = fixture.model.take_link_asks();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].address, "https://www.exemplo.com.br/pao");
        // Only the first address counts: another one further on asks for nothing.
        write(&mut fixture.model, "veja www.exemplo.com.br/pao agora, e https://exemplo.org/outra");
        assert!(fixture.model.tend_draft_link().is_none());
        assert!(fixture.model.take_link_asks().is_empty());

        // The answer to another asking is let go; the one to this is shown, with the
        // address as it is written.
        came(&mut fixture.model, asks[0].serial + 7, Some(page("Outra")));
        assert!(fixture.model.draft_page().is_none());
        came(&mut fixture.model, asks[0].serial, Some(page("Pão caseiro")));
        let shown = LinkPreview { url: "www.exemplo.com.br/pao".into(), ..page("Pão caseiro") };
        assert_eq!(fixture.model.draft_page().map(|(_, page)| page), Some(&shown));
        // The status being written is another matter: it never saw this one.
        assert!(fixture.model.status_draft.is_none());

        // Sent: the page goes with the words, and the box is left with nothing.
        assert!(fixture.model.send_draft());
        let words = "veja www.exemplo.com.br/pao agora, e https://exemplo.org/outra".to_owned();
        assert_eq!(last(&mut fixture), (words, Some(shown), false));
        assert!(fixture.model.draft_page().is_none());
        assert!(fixture.model.tend_draft_link().is_none());

        // Taken away: it does not come back for that address while this message is written,
        // and the message says it goes without one.
        let bring = |fixture: &mut Fixture, words: &str| {
            write(&mut fixture.model, words);
            fixture.model.tend_draft_link();
            fixture.model.rest_draft_link();
            fixture.model.tend_draft_link();
            fixture.model.take_link_asks()
        };
        let asks = bring(&mut fixture, "https://exemplo.com.br/a");
        came(&mut fixture.model, asks[0].serial, Some(page("A")));
        assert!(fixture.model.draft_page().is_some());
        fixture.model.drop_draft_page();
        assert!(fixture.model.draft_page().is_none());
        assert!(bring(&mut fixture, "https://exemplo.com.br/a é este").is_empty(), "it is not asked again");
        assert!(fixture.model.send_draft());
        assert_eq!(last(&mut fixture), ("https://exemplo.com.br/a é este".to_owned(), None, true));

        // The next message starts with nothing set aside: the same address has its page again.
        let first = bring(&mut fixture, "https://exemplo.com.br/a");
        assert_eq!(first.len(), 1);
        // Another address in its place: what was being asked is stopped, and its answer let go.
        let second = bring(&mut fixture, "https://exemplo.com.br/b");
        assert!(first[0].cancel.is_cancelled() && !second[0].cancel.is_cancelled());
        came(&mut fixture.model, first[0].serial, Some(page("A")));
        assert!(fixture.model.draft_page().is_none());
        // A site with nothing to show: no page, no complaint, and the message goes alone.
        came(&mut fixture.model, second[0].serial, None);
        assert!(fixture.model.draft_page().is_none());
        assert!(fixture.model.notice.is_none());
        assert!(fixture.model.send_draft());
        assert_eq!(last(&mut fixture), ("https://exemplo.com.br/b".to_owned(), None, false));

        // Sent before the page came: it goes without it, and the late answer finds nobody.
        let late = bring(&mut fixture, "https://exemplo.com.br/c");
        assert!(fixture.model.send_draft());
        assert!(late[0].cancel.is_cancelled());
        came(&mut fixture.model, late[0].serial, Some(page("C")));
        assert!(fixture.model.draft_page().is_none());
        assert_eq!(last(&mut fixture), ("https://exemplo.com.br/c".to_owned(), None, false));

        // Where nothing is asked of the network (a demonstration), the page is a pretend one.
        fixture.model.pretend_sound = true;
        assert!(bring(&mut fixture, "https://exemplo.org/demo").is_empty());
        assert_eq!(fixture.model.draft_page().map(|(_, page)| page.url.as_str()), Some("https://exemplo.org/demo"));
        // The words are erased: the page goes with them.
        write(&mut fixture.model, "");
        assert!(fixture.model.tend_draft_link().is_none());
        assert!(fixture.model.draft_page().is_none());
    }

    #[test]
    fn a_status_of_words_goes_out_with_the_page_of_its_address_and_is_taken_back() {
        use zapspace_model::ContactInfo;

        let mut fixture = Fixture::new();
        fixture.servers[EMPRESA]
            .tell_contacts(vec![ContactInfo { name: Some("Ana Souza".into()), ..ContactInfo::new(jid(ANA)) }]);
        fixture.settle();
        let account = fixture.model.tabs[EMPRESA].handle.id();
        fixture.model.write_status(account);
        assert!(!fixture.model.status_can_go(account), "who would see it is not known yet");
        fixture.settle();
        assert!(fixture.model.status_can_go(account));
        assert!(!fixture.model.status_draft_ready(), "there is nothing written");

        // An address is typed: its page is asked for once the typing rests, not before.
        let rest = |model: &mut Model| {
            if let Some(Page::Resting { since, .. }) = model.status_draft.as_mut().map(|draft| &mut draft.page) {
                *since -= PAGE_REST;
            }
        };
        let write = |model: &mut Model, text: &str| {
            model.status_draft.as_mut().unwrap().text = text.to_owned();
            model.status_text_changed();
        };
        write(&mut fixture.model, "Novidade em www.exemplo.com.br, vejam!");
        assert!(fixture.model.tend_status_draft().is_some(), "it waits for the typing to rest");
        assert!(fixture.model.take_link_asks().is_empty());
        rest(&mut fixture.model);
        assert!(fixture.model.tend_status_draft().is_none());
        let asks = fixture.model.take_link_asks();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].address, "https://www.exemplo.com.br");
        let page = |title: &str| LinkPreview {
            url: "https://www.exemplo.com.br".into(),
            title: title.into(),
            description: None,
            thumbnail: None,
            size: None,
        };
        // An answer to an older asking is let go; the one awaited is shown under the
        // address as it was written.
        fixture.model.apply(Msg::LinkPreview { serial: asks[0].serial + 7, preview: Some(page("Outra")) });
        assert!(matches!(fixture.model.status_draft.as_ref().unwrap().page, Page::Fetching { .. }));
        fixture.model.apply(Msg::LinkPreview { serial: asks[0].serial, preview: Some(page("Exemplo")) });
        let shown = LinkPreview { url: "www.exemplo.com.br".into(), ..page("Exemplo") };
        assert_eq!(fixture.model.status_draft.as_ref().unwrap().page, Page::Ready(shown.clone()));
        // More words around the same address ask for nothing again.
        write(&mut fixture.model, "Novidade em www.exemplo.com.br, vejam só!");
        assert_eq!(fixture.model.status_draft.as_ref().unwrap().page, Page::Ready(shown.clone()));

        // The page is left out, and stays out while the address is the same.
        fixture.model.drop_status_page();
        write(&mut fixture.model, "Novidade em www.exemplo.com.br, vejam!");
        assert_eq!(fixture.model.status_draft.as_ref().unwrap().page, Page::None);
        // Another address: where nothing is asked of the network its page is a pretend one.
        fixture.model.pretend_sound = true;
        write(&mut fixture.model, "  Agora em https://exemplo.org/a  ");
        rest(&mut fixture.model);
        assert!(fixture.model.tend_status_draft().is_none());
        assert!(fixture.model.take_link_asks().is_empty(), "nothing is asked of the network");
        let Page::Ready(pretend) = fixture.model.status_draft.as_ref().unwrap().page.clone() else {
            panic!("the pretend page is there at once");
        };
        assert_eq!(pretend.url, "https://exemplo.org/a");

        assert!(fixture.model.publish_status_text(0xFF10_2030));
        assert!(fixture.model.status_draft.is_none(), "the sheet closes");
        fixture.settle();
        let posted = fixture.servers[EMPRESA].posted_texts();
        assert_eq!(posted.len(), 1);
        assert_eq!((posted[0].1, posted[0].2.as_ref()), (0xFF10_2030, Some(&pretend)));
        let mine = fixture.model.stories.iter().find(|story| story.items[0].message.from_me).expect("my status");
        assert_eq!((mine.account, mine.name.as_str(), mine.items.len()), (account, "Meu status", 1));
        let message = mine.items[0].message.clone();
        assert_eq!(message.text.as_deref(), Some("Agora em https://exemplo.org/a"), "without the blanks around");

        // Somebody else's status is nobody's to take back; one's own goes for everyone.
        let mut theirs = message.clone();
        theirs.from_me = false;
        fixture.model.remove_status(account, &theirs);
        fixture.settle();
        assert!(fixture.servers[EMPRESA].revoked_statuses().is_empty());
        fixture.model.remove_status(account, &message);
        fixture.settle();
        assert_eq!(fixture.servers[EMPRESA].revoked_statuses(), vec![(message.id.clone(), vec![jid(ANA)])]);
        assert!(fixture.model.stories.iter().all(|story| !story.items[0].message.from_me), "it is gone from here");

        // Too many words do not go.
        fixture.model.write_status(account);
        fixture.settle();
        write(&mut fixture.model, &"a".repeat(STATUS_TEXT_MAX + 1));
        assert!(!fixture.model.publish_status_text(0xFF10_2030));
        fixture.model.close_status_draft();
        assert!(fixture.model.status_draft.is_none());
    }

    #[test]
    fn names_chosen_from_the_list_go_out_as_addresses() {
        let chosen = vec![
            Person { name: "Ana".into(), digits: "111112222".into() },
            Person { name: "Ana Paula".into(), digits: "333334444".into() },
        ];
        let sent = point_by_address("Oi @Ana Paula e @Ana, e @Bruno".into(), chosen);
        assert_eq!(sent, "Oi @333334444 e @111112222, e @Bruno");
    }

    #[test]
    fn a_status_already_looked_at_leaves_the_row_and_comes_back_by_search() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let post = |name: &str, who: &str, words: &str| {
            let mut post = zapspace_wa::mock::fake_incoming(&jid(Jid::STATUS), name, Duration::ZERO);
            post.sender = jid(who);
            post.text = Some(words.to_owned());
            post
        };
        fixture.servers[EMPRESA].deliver(vec![post("Ana Souza", ANA, "um"), post("Bruno Lima", BRUNO, "dois")]);
        fixture.settle();
        let listed = |model: &Model| -> Vec<String> {
            (0..model.stories.len()).filter(|&i| model.story_listed(i)).map(|i| model.stories[i].name.clone()).collect()
        };
        let mut both = listed(&fixture.model);
        both.sort();
        assert_eq!(both, ["Ana Souza", "Bruno Lima"]);
        assert!(fixture.model.tabs[EMPRESA].chats.iter().all(|row| row.chat.unread == 0 || !row.chat.jid.is_status()));

        // Looking at one takes it from the row, and it stays out after everything is read again.
        let ana = fixture.model.stories.iter().position(|story| story.name == "Ana Souza").unwrap();
        let (account, seen) = (fixture.model.stories[ana].account, fixture.model.stories[ana].items[0].message.clone());
        fixture.model.see_story_post(account, &seen);
        assert_eq!(listed(&fixture.model), ["Bruno Lima"]);
        fixture.model.reload_stories();
        assert_eq!(listed(&fixture.model), ["Bruno Lima"]);

        // Searching for the person brings it back, to be seen again.
        fixture.model.search = "ana".into();
        assert_eq!(listed(&fixture.model), ["Ana Souza"]);
        fixture.model.search.clear();

        // Something new from the same person shows them again, starting at what is new.
        fixture.servers[EMPRESA].deliver(vec![post("Ana Souza", ANA, "três")]);
        fixture.settle();
        let ana = fixture.model.stories.iter().position(|story| story.name == "Ana Souza").unwrap();
        assert!(fixture.model.story_listed(ana));
        fixture.model.watch(ana);
        assert_eq!(fixture.model.watching, Some(Watching { story: ana, item: 1 }));
    }

    #[test]
    fn the_picture_of_a_status_is_brought_sharp_every_time_it_is_shown() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let mut photo = zapspace_wa::mock::fake_incoming(&jid(ANA), "Ana Souza", Duration::ZERO);
        photo.chat = jid(Jid::STATUS);
        photo.kind = zapspace_model::MessageKind::Image;
        photo.text = None;
        photo.raw = Some(b"photo".to_vec());
        let id = photo.id.clone();
        fixture.servers[EMPRESA].host_file(b"photo", MediaPart::Main, vec![7; 64]);
        fixture.servers[EMPRESA].deliver(vec![photo]);
        fixture.settle();
        let account = fixture.model.tabs[EMPRESA].handle.id();
        let pictures = |tasks: Vec<Task>| tasks.iter().filter(|task| matches!(task, Task::Picture { .. })).count();

        fixture.model.want_story_picture(account, &id);
        fixture.settle();
        assert_eq!(pictures(fixture.model.take_tasks()), 1, "the first time");
        // Seen again later, its sharp picture is made again: the one of the last time is gone.
        fixture.model.want_story_picture(account, &id);
        fixture.settle();
        assert_eq!(pictures(fixture.model.take_tasks()), 1, "and the next");
        assert_eq!(fixture.servers[EMPRESA].fetched().len(), 1, "the file is brought from the server once");
    }

    #[test]
    fn a_group_only_its_admins_write_in_takes_nothing_and_a_contact_card_goes_out() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let group = jid("120363111111111111@g.us");
        let said = zapspace_wa::mock::fake_incoming(&group, "Ana Souza", Duration::ZERO);
        fixture.servers[EMPRESA].deliver(vec![said]);
        let member = |address: &str, hushed: bool| zapspace_wa::GroupMember {
            jid: jid(address),
            phone: None,
            hushed,
            admin: false,
            own: hushed,
        };
        fixture.servers[EMPRESA]
            .set_group_members(&group, vec![member(ANA, false), member("5511955554444@s.whatsapp.net", true)]);
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &group);
        assert!(!fixture.model.hushed_here(), "not known yet: the server is asked");
        fixture.settle();
        assert!(fixture.model.hushed_here());
        *fixture.model.draft_mut().unwrap() = "oi".into();
        assert!(!fixture.model.send_draft());
        assert!(fixture.model.attach_target().is_none());
        fixture.settle();
        assert!(fixture.servers[EMPRESA].sent().is_empty());

        // In a chat that takes messages, a card goes out as a name over a number.
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        assert!(!fixture.model.hushed_here());
        let cards = fixture.model.cards_to_share();
        assert!(cards.iter().any(|card| card.name == "Bruno Lima"), "{cards:?}");
        fixture.model.share_contacts(&[Card { name: "Bruno Lima".into(), phone: "5511977776666".into() }]);
        fixture.settle();
        let sent = fixture.servers[EMPRESA].sent();
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].chat.clone(), sent[0].text.as_str()), (jid(ANA), "Bruno Lima\n+5511977776666"));
        let last = fixture.model.thread.as_ref().unwrap().rows().last().unwrap().message.clone();
        assert_eq!((last.kind, last.status), (zapspace_model::MessageKind::Contact, DeliveryStatus::Sent));
        let row = fixture.model.tabs[EMPRESA].chats.iter().find(|row| row.chat.jid == jid(ANA)).unwrap();
        assert_eq!(row.preview, "Você: Contato: Bruno Lima");
    }

    #[test]
    fn the_window_of_a_group_lists_its_people_and_changes_it() {
        use zapspace_wa::GroupChange;
        let mut fixture = Fixture::new();
        fixture.settle();
        let group = jid("120363111111111111@g.us");
        let said = zapspace_wa::mock::fake_incoming(&group, "Ana Souza", Duration::ZERO);
        fixture.servers[EMPRESA].deliver(vec![said]);
        let member = |address: &str, admin: bool, own: bool| zapspace_wa::GroupMember {
            jid: jid(address),
            phone: Some(jid(address).user().to_owned()),
            hushed: false,
            admin,
            own,
        };
        let me = "5511955554444@s.whatsapp.net";
        fixture.servers[EMPRESA].set_group_members(&group, vec![member(ANA, false, false), member(me, true, true)]);
        fixture.servers[EMPRESA].set_group_description(&group, "Pedidos da semana");
        fixture.servers[EMPRESA].set_admin_of(&group);
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &group);
        fixture.model.ask_group();
        fixture.settle();

        let sheet = fixture.model.group_sheet(EMPRESA, &group).expect("the server told of the group").clone();
        assert_eq!(sheet.description.as_deref(), Some("Pedidos da semana"));
        assert!(sheet.admin && sheet.may_edit && sheet.may_add);
        // This account comes first, whatever its name; the others follow.
        let shown: Vec<(&str, bool)> = sheet.people.iter().map(|person| (person.name.as_str(), person.admin)).collect();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0], ("Você", true));
        assert!(!shown[1].1);

        // Somebody the account talks to and who is not in the group can be put in it.
        let bruno = jid(BRUNO);
        let free = fixture.model.invitable(EMPRESA, &group, "");
        assert!(free.iter().any(|person| person.jid == bruno) && free.iter().all(|person| person.jid != jid(ANA)));
        fixture.model.change_current_group(GroupChange::Add(vec![bruno.clone()]));
        assert!(fixture.model.group_busy(EMPRESA, &group));
        fixture.settle();
        assert!(!fixture.model.group_busy(EMPRESA, &group));
        assert_eq!(fixture.model.group_sheet(EMPRESA, &group).unwrap().people.len(), 3);
        assert!(fixture.model.invitable(EMPRESA, &group, "").iter().all(|person| person.jid != bruno));

        fixture.model.change_current_group(GroupChange::Remove(vec![bruno]));
        fixture.model.change_current_group(GroupChange::Description(String::new()));
        fixture.settle();
        let sheet = fixture.model.group_sheet(EMPRESA, &group).unwrap();
        assert_eq!(
            (sheet.people.len(), sheet.description.as_deref()),
            (2, Some("Pedidos da semana")),
            "one change at a time"
        );

        fixture.model.change_current_group(GroupChange::Name("Time Comercial".into()));
        fixture.settle();
        let row = fixture.model.tabs[EMPRESA].chats.iter().find(|row| row.chat.jid == group).expect("the group");
        assert_eq!(row.title, "Time Comercial");

        // What the server refuses is told in the window of the group, and nothing changes.
        fixture.servers[EMPRESA].fail_sends(true);
        fixture.model.change_current_group(GroupChange::Description("Outra".into()));
        fixture.settle();
        assert!(fixture.model.group_note.as_ref().is_some_and(|(chat, _)| *chat == group));
        assert!(!fixture.model.group_busy(EMPRESA, &group));
    }

    #[test]
    fn the_groups_of_a_community_are_found_by_it_and_shown_together() {
        use zapspace_model::{Community, CommunityGroup};
        let mut fixture = Fixture::new();
        fixture.settle();
        let (news, sales, loose) =
            (jid("120363111111111101@g.us"), jid("120363111111111102@g.us"), jid("120363111111111103@g.us"));
        for (group, age) in [(&sales, 10), (&loose, 20), (&news, 30)] {
            let said = zapspace_wa::mock::fake_incoming(group, "Ana Souza", Duration::from_secs(age));
            fixture.servers[EMPRESA].deliver(vec![said]);
        }
        fixture.servers[EMPRESA].set_communities(vec![Community {
            jid: jid("120363111111111100@g.us"),
            name: Some("Rede de Lojas".into()),
            groups: vec![
                CommunityGroup { jid: news.clone(), name: Some("Avisos".into()), announcements: true },
                CommunityGroup { jid: sales.clone(), name: Some("Vendas".into()), announcements: false },
            ],
        }]);
        // The communities come with the names of the groups, asked when the account connects.
        fixture.servers[EMPRESA].drop_connection();
        fixture.settle();
        let tab = &fixture.model.tabs[EMPRESA];
        assert_eq!(
            tab.community_of(&sales).map(|(community, group)| (community.name.as_deref(), group.announcements)),
            Some((Some("Rede de Lojas"), false))
        );
        assert!(tab.community_of(&loose).is_none());

        let shown = |fixture: &Fixture| -> Vec<Jid> {
            fixture
                .model
                .list
                .iter()
                .map(|entry| fixture.model.tabs[entry.tab].chats[entry.row].chat.jid.clone())
                .collect()
        };
        fixture.model.set_show(Show::Communities);
        assert_eq!(shown(&fixture), [news.clone(), sales.clone()], "the announcements first, whatever came last");
        fixture.model.set_show(Show::Everything);
        fixture.model.search = "rede de lojas".into();
        fixture.model.search_changed();
        let found = shown(&fixture);
        assert!(found.len() == 2 && found.contains(&news) && found.contains(&sales));
    }

    #[test]
    fn people_pointed_at_in_a_group_are_shown_by_name() {
        use zapspace_model::ContactInfo;

        let mut fixture = Fixture::new();
        fixture.settle();
        let group = jid("120363111111111111@g.us");
        let hidden = jid("196847041777902@lid");
        fixture.servers[EMPRESA].tell_contacts(vec![
            ContactInfo { name: Some("Carla Obras".into()), ..ContactInfo::new(hidden) },
            ContactInfo { phone: Some("5511900000001".into()), ..ContactInfo::new(jid("777000111222333@lid")) },
        ]);
        let mut said = zapspace_wa::mock::fake_incoming(&group, "Ana Souza", Duration::ZERO);
        said.sender = jid(ANA);
        // Somebody of the address book, the account itself under its hidden address and
        // under its number, and a stranger.
        said.text = Some("@196847041777902 e @777000111222333 (@5511900000001), falem com @5511955554444".to_owned());
        // It answers a photo whose caption points at somebody too.
        said.quote = Some(zapspace_model::Quote {
            id: MessageId::new("3EB0FOTOANTIGA"),
            sender: jid(ANA),
            kind: zapspace_model::MessageKind::Image,
            text: "Foto: @196847041777902".to_owned(),
            origin: None,
        });
        fixture.servers[EMPRESA].deliver(vec![said]);
        fixture.settle();
        let named = "@Carla Obras e @Você (@Você), falem com @5511955554444";
        let row = fixture.model.tabs[EMPRESA].chats.iter().find(|row| row.chat.jid == group).expect("the group");
        assert!(row.preview.ends_with(named), "the list says it by name too: {}", row.preview);
        fixture.model.open_chat(EMPRESA, &group);
        fixture.model.refresh();
        let thread = fixture.model.thread.as_ref().unwrap();
        let last = thread.rows().last().unwrap();
        assert_eq!(last.message.text.as_deref(), Some(named));
        let quoted = last.message.quote.as_ref().map(|quote| quote.text.as_str());
        assert_eq!(quoted, Some("Foto: @Carla Obras"), "and so do the words it answers");
        let marked: Vec<&str> = last.mentions.iter().map(|span| &named[span.clone()]).collect();
        assert_eq!(marked, ["@Carla Obras", "@Você", "@Você", "@5511955554444"]);
    }

    #[test]
    fn a_call_that_arrives_rings_gets_a_banner_and_can_be_silenced() {
        use zapspace_wa::{CallNotice, CallState};

        let mut fixture = Fixture::new();
        fixture.model.pretend_sound = true;
        fixture.settle();
        let ring = |id: &str, video| CallNotice {
            id: id.into(),
            from: jid(ANA),
            video,
            group: false,
            state: CallState::Ringing,
        };
        fixture.servers[EMPRESA].call(ring("C1", false));
        fixture.settle();
        assert!(fixture.model.ring_wanted());
        let banners = fixture.model.take_call_alerts();
        assert_eq!(banners.len(), 1);
        assert_eq!((banners[0].chat.as_str(), banners[0].what.as_str()), ("Ana Souza", "Ligação de voz"));
        assert_eq!(banners[0].target.1, jid(ANA), "a click on it opens the chat with whoever calls");
        assert!(fixture.model.take_alerts().is_empty(), "nor is it taken for a message, with its sound");

        // Silenced, it stays on screen to be answered, and no longer rings.
        fixture.model.hush_call("C1");
        assert_eq!(fixture.model.ringing.len(), 1);
        assert!(!fixture.model.ring_wanted());
        // Another one that comes rings again.
        fixture.servers[PESSOAL].call(ring("C2", true));
        fixture.settle();
        assert!(fixture.model.ring_wanted());
        assert_eq!(fixture.model.take_call_alerts()[0].what, "Ligação de vídeo");

        // With calls set to arrive silently, nothing rings, and they still show.
        fixture.model.set_calls_silent(true);
        assert!(!fixture.model.ring_wanted());
        assert_eq!(fixture.model.ringing.len(), 2);
        fixture.model.set_calls_silent(false);

        // Answered, the ring stops: the call has a sound of its own.
        fixture.model.answer_call("C2", false);
        assert!(!fixture.model.ring_wanted());
    }

    #[test]
    fn a_call_is_answered_here_and_one_is_placed_from_the_open_chat() {
        use zapspace_wa::{CallNotice, CallState};

        let mut fixture = Fixture::new();
        fixture.model.pretend_sound = true;
        fixture.settle();
        let ring = |id: &str, state| CallNotice { id: id.into(), from: jid(ANA), video: false, group: false, state };
        fixture.servers[EMPRESA].call(ring("C1", CallState::Ringing));
        fixture.settle();
        assert_eq!(fixture.model.ringing.len(), 1);
        fixture.model.answer_call("C1", false);
        assert!(fixture.model.ringing.is_empty(), "the band of the ring gives way to the band of the call");
        let talk = fixture.model.talk.as_ref().expect("a call is going on");
        assert_eq!((talk.name.as_str(), talk.stage), ("Ana Souza", TalkStage::Connecting));
        fixture.settle();
        assert!(matches!(fixture.model.talk.as_ref().unwrap().stage, TalkStage::Live(_)));
        assert_eq!(fixture.servers[EMPRESA].answered_calls(), ["C1"]);

        // Another call rings meanwhile: it cannot be answered until this one ends.
        fixture.servers[PESSOAL].call(ring("C2", CallState::Ringing));
        fixture.settle();
        fixture.model.answer_call("C2", false);
        assert_eq!(fixture.model.talk.as_ref().unwrap().id.as_deref(), Some("C1"));
        assert_eq!(fixture.model.ringing.len(), 1);
        assert!(fixture.model.notice.take().unwrap().contains("ligação atual"));

        fixture.model.toggle_talk_mute();
        assert!(fixture.model.talk.as_ref().unwrap().muted);
        fixture.model.hang_up();
        assert!(fixture.model.talk.is_none());
        fixture.settle();
        assert_eq!(fixture.servers[EMPRESA].muted_calls(), [("C1".to_owned(), true)]);
        assert_eq!(fixture.servers[EMPRESA].hung_up_calls(), ["C1"]);
        assert!(fixture.model.notice.is_none(), "ending it oneself needs no telling");

        // Placing one: it rings there, is answered, and the other side hangs up.
        fixture.servers[PESSOAL].answer_calls_after(Some(Duration::from_millis(400)));
        fixture.model.open_chat(PESSOAL, &jid(BRUNO));
        fixture.model.call_current(false);
        let talk = fixture.model.talk.as_ref().expect("the call is on screen at once");
        assert_eq!((talk.name.as_str(), talk.stage, talk.id.as_deref()), ("Bruno Lima", TalkStage::Calling, None));
        fixture.settle();
        let placed = fixture.servers[PESSOAL].placed_calls();
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].0, jid(BRUNO));
        assert_eq!(fixture.model.talk.as_ref().unwrap().id.as_deref(), Some(placed[0].1.as_str()));
        fixture.settle();
        fixture.settle();
        assert!(matches!(fixture.model.talk.as_ref().unwrap().stage, TalkStage::Live(_)));
        fixture.servers[PESSOAL].call(CallNotice {
            id: placed[0].1.clone(),
            from: jid(BRUNO),
            video: false,
            group: false,
            state: CallState::Over,
        });
        fixture.settle();
        assert!(fixture.model.talk.is_none());
        assert!(fixture.model.notice.take().unwrap().starts_with("Ligação com Bruno Lima encerrada"));

        // One the server does not take is told, and nothing is left on screen.
        fixture.servers[PESSOAL].fail_sends(true);
        fixture.model.call_current(false);
        fixture.settle();
        assert!(fixture.model.talk.is_none());
        assert!(fixture.model.notice.take().unwrap().contains("Não foi possível completar"));

        // One given up before it left is ended as soon as it has an id.
        fixture.servers[PESSOAL].fail_sends(false);
        fixture.servers[PESSOAL].answer_calls_after(None);
        fixture.model.call_current(false);
        fixture.model.hang_up();
        assert!(fixture.model.talk.is_some(), "it waits for its id");
        fixture.settle();
        assert!(fixture.model.talk.is_none());
        fixture.settle();
        assert_eq!(fixture.servers[PESSOAL].hung_up_calls().len(), 1);
        assert!(fixture.model.notice.is_none());
    }

    #[test]
    fn a_group_is_called_only_after_the_user_says_so_and_the_call_tells_who_came_in() {
        let mut fixture = Fixture::new();
        fixture.model.pretend_sound = true;
        fixture.settle();
        let group = jid("120363111111111111@g.us");
        let said = zapspace_wa::mock::fake_incoming(&group, "Ana Souza", Duration::ZERO);
        fixture.servers[EMPRESA].deliver(vec![said]);
        let member = |address: &str| zapspace_wa::GroupMember {
            jid: jid(address),
            phone: None,
            hushed: false,
            admin: false,
            own: false,
        };
        fixture.servers[EMPRESA].set_group_members(&group, vec![member(ANA), member(BRUNO)]);
        fixture.servers[EMPRESA].answer_calls_after(Some(Duration::from_millis(400)));
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &group);

        // Asked first: nothing rings yet, and it can be given up.
        fixture.model.call_current(false);
        assert!(fixture.model.talk.is_none());
        assert_eq!(
            fixture.model.group_call_asked.as_ref().map(|asked| (&asked.chat, asked.video)),
            Some((&group, false))
        );
        fixture.settle();
        assert!(fixture.servers[EMPRESA].placed_calls().is_empty());
        fixture.model.group_call_asked = None;
        fixture.model.confirm_group_call();
        assert!(fixture.model.talk.is_none(), "given up, there is nothing to confirm");

        fixture.model.call_current(false);
        fixture.model.confirm_group_call();
        assert!(fixture.model.group_call_asked.is_none());
        let talk = fixture.model.talk.as_ref().expect("the call is on screen at once");
        assert!(talk.group);
        assert_eq!(talk.stage, TalkStage::Calling);
        fixture.settle();
        assert_eq!(fixture.servers[EMPRESA].placed_calls()[0].0, group);
        let people = &fixture.model.talk.as_ref().unwrap().people;
        assert_eq!(people.len(), 2, "everybody of the group is rung");
        assert!(people.iter().all(|person| !person.there));
        assert!(people.iter().any(|person| person.name == "Ana Souza"), "by the names the chats know: {people:?}");
        fixture.settle();
        fixture.settle();
        let talk = fixture.model.talk.as_ref().unwrap();
        assert!(matches!(talk.stage, TalkStage::Live(_)));
        assert_eq!(talk.people.iter().filter(|person| person.there).count(), 1, "one came in, one is still rung");
        fixture.model.hang_up();
        assert!(fixture.model.talk.is_none());
    }

    #[test]
    fn one_account_shows_only_its_own_chats_and_all_accounts_brings_the_rest_back() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert_eq!(fixture.model.scope_tab().unwrap().profile.label, "Pessoal");
        assert_eq!(fixture.model.list.len(), 2);
        assert!(fixture.model.list.iter().all(|entry| entry.tab == PESSOAL));
        fixture.model.set_scope(Scope::Account(7));
        assert_eq!(fixture.model.scope, Scope::Account(PESSOAL), "an account that does not exist is ignored");
        fixture.model.set_scope(Scope::All);
        assert_eq!(fixture.model.list.len(), 4);
        assert!(fixture.model.scope_tab().is_none());
    }

    #[test]
    fn a_message_is_told_of_unless_its_number_or_every_number_is_left_quiet() {
        use zapspace_wa::{CallNotice, CallState};

        let mut fixture = Fixture::new();
        fixture.settle();
        // A message for each number, and who is told of.
        let arrive = |fixture: &mut Fixture| -> Vec<String> {
            for tab in [EMPRESA, PESSOAL] {
                let incoming = zapspace_wa::mock::fake_incoming(&jid(BRUNO), "Bruno Lima", Duration::ZERO);
                fixture.servers[tab].deliver(vec![incoming]);
            }
            fixture.settle();
            let mut told: Vec<String> = fixture.model.take_alerts().into_iter().map(|alert| alert.account).collect();
            told.sort();
            told
        };
        assert_eq!(arrive(&mut fixture), ["Empresa", "Pessoal"]);

        // One number left quiet: the other is told of, and its messages count all the same.
        fixture.model.set_quiet(EMPRESA, true);
        fixture.settle();
        assert!(fixture.model.tabs[EMPRESA].profile.quiet && !fixture.model.tabs[PESSOAL].profile.quiet);
        let unread = fixture.model.tabs[EMPRESA].unread.messages;
        assert_eq!(arrive(&mut fixture), ["Pessoal"]);
        assert_eq!(fixture.model.tabs[EMPRESA].unread.messages, unread + 1);
        assert!(fixture.workspace.accounts()[EMPRESA].profile().quiet, "it is kept with the account");

        // Every number at once, whatever each is set to.
        fixture.model.set_messages_silent(true);
        assert!(arrive(&mut fixture).is_empty());
        assert!(!fixture.model.tabs[PESSOAL].profile.quiet, "what each number is set to is not touched");
        fixture.model.set_messages_silent(false);
        assert_eq!(arrive(&mut fixture), ["Pessoal"]);

        // And told of again.
        fixture.model.set_quiet(EMPRESA, false);
        fixture.settle();
        assert_eq!(arrive(&mut fixture), ["Empresa", "Pessoal"]);

        // A call is not a message: it rings and shows whatever was chosen here.
        fixture.model.set_quiet(PESSOAL, true);
        fixture.model.set_messages_silent(true);
        fixture.settle();
        let ring =
            CallNotice { id: "Q1".into(), from: jid(ANA), video: false, group: false, state: CallState::Ringing };
        fixture.servers[PESSOAL].call(ring);
        fixture.settle();
        assert_eq!(fixture.model.take_call_alerts().len(), 1);
    }

    #[test]
    fn a_new_message_takes_its_chat_to_the_top_of_the_list_of_all_accounts() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        let incoming = zapspace_wa::mock::fake_incoming(&jid(BRUNO), "Bruno Lima", Duration::ZERO);
        fixture.servers[PESSOAL].deliver(vec![incoming]);
        fixture.settle();

        let first = fixture.model.list[0];
        let (tab, row) = fixture.model.entry(first);
        assert_eq!((first.tab, row.chat.jid.clone()), (PESSOAL, jid(BRUNO)), "{:?}", fixture.lines());
        assert_eq!(row.chat.unread, 1);
        assert_eq!(tab.unread.chats, 1);
        assert_eq!(fixture.model.unread_in_scope(), 1);
        assert_eq!(fixture.model.window_title(), "(1) ZapSpace");
        fixture.model.set_scope(Scope::Account(EMPRESA));
        assert_eq!(fixture.model.unread_in_scope(), 0, "that account has nothing new");
    }

    #[test]
    fn a_folder_narrows_the_list_to_its_chats_until_another_filter_is_chosen() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let group = jid("120363111111111111@g.us");
        fixture.servers[PESSOAL].deliver(fake_history(&group, "Time Comercial", 5, 3));
        let bruno = zapspace_wa::mock::fake_incoming(&jid(BRUNO), "Bruno Lima", Duration::ZERO);
        fixture.servers[EMPRESA].deliver(vec![bruno]);
        let mut clients = Folder::new("1", "Clientes");
        clients.chats.push(group.clone());
        fixture.servers[PESSOAL].set_folders(vec![clients]);
        fixture.settle();
        let folders = fixture.model.folders_in_scope();
        assert_eq!(
            folders.iter().map(|(tab, folder)| (*tab, folder.name.as_str())).collect::<Vec<_>>(),
            [(PESSOAL, "Clientes")]
        );

        fixture.model.set_folder(PESSOAL, "1");
        assert_eq!(fixture.lines(), [(PESSOAL, "Grupo sem nome".to_owned())]);
        // Another account in view keeps the folder; one shown alone that is not its account drops it.
        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert!(fixture.model.folder.is_some());
        fixture.model.set_scope(Scope::Account(EMPRESA));
        assert!(fixture.model.folder.is_none());
        fixture.model.set_scope(Scope::All);

        // A folder deleted on the phone takes the list back to everything.
        fixture.model.set_folder(PESSOAL, "1");
        fixture.servers[PESSOAL].set_folders(Vec::new());
        fixture.settle();
        assert!(fixture.model.folder.is_none());
        assert!(fixture.model.list.len() > 1);
        fixture.model.set_folder(PESSOAL, "1");
        assert!(fixture.model.folder.is_none(), "there is no such folder any more");
    }

    #[test]
    fn a_folder_of_every_unread_chat_is_not_a_second_unread_filter() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let every = FolderRules::CONTACTS
            .with(FolderRules::NON_CONTACTS)
            .with(FolderRules::GROUPS)
            .with(FolderRules::CHANNELS)
            .with(FolderRules::BOTS)
            .with(FolderRules::NO_READ);
        let mut unread = Folder::new("1", "Não Lido");
        unread.rules = every.with(FolderRules::NO_ARCHIVED);
        // Without the muted ones it is not the same as the filter, and stays.
        let mut quiet = Folder::new("2", "Não lidas sem silêncio");
        quiet.rules = every.with(FolderRules::NO_MUTED);
        let mut picked = Folder::new("3", "Escolhidas");
        picked.rules = every;
        picked.chats.push(jid(BRUNO));
        fixture.servers[PESSOAL].set_folders(vec![unread, quiet, picked]);
        fixture.settle();
        let names = |fixture: &Fixture| {
            fixture.model.folders_in_scope().iter().map(|(_, folder)| folder.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&fixture), ["Não lidas sem silêncio", "Escolhidas"]);
        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert_eq!(names(&fixture), ["Não lidas sem silêncio", "Escolhidas"]);
    }

    #[test]
    fn the_unread_filter_keeps_the_chat_being_read_and_the_group_filter_finds_groups() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        let incoming = zapspace_wa::mock::fake_incoming(&jid(BRUNO), "Bruno Lima", Duration::ZERO);
        fixture.servers[EMPRESA].deliver(vec![incoming]);
        let group = jid("120363111111111111@g.us");
        fixture.servers[PESSOAL].deliver(fake_history(&group, "Time Comercial", 5, 3));
        fixture.settle();
        // A group's subject is not in what its messages carry, so the list calls it by the placeholder.
        let group_line = (PESSOAL, "Grupo sem nome".to_owned());

        fixture.model.set_show(Show::Unread);
        assert_eq!(fixture.lines(), [(EMPRESA, "Bruno Lima".to_owned()), group_line.clone()]);
        fixture.model.set_show(Show::Groups);
        assert_eq!(fixture.lines(), std::slice::from_ref(&group_line));

        // Opening the unread chat reads it, and it does not vanish from under the user's eyes.
        fixture.model.set_show(Show::Unread);
        fixture.model.open_chat(EMPRESA, &jid(BRUNO));
        fixture.model.sync_focus(true);
        fixture.settle();
        assert_eq!(fixture.model.tabs[EMPRESA].unread.chats, 0, "it was read");
        assert!(fixture.lines().contains(&(EMPRESA, "Bruno Lima".to_owned())), "{:?}", fixture.lines());
        // Leave it, and the list is only what is still unread.
        fixture.model.close_chat();
        assert_eq!(fixture.lines(), [group_line]);
        fixture.model.set_show(Show::Everything);
        assert_eq!(fixture.model.list.len(), 5);
    }

    #[test]
    fn the_search_box_looks_through_every_account_without_caring_for_accents_or_case() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.search = "BRUNO".into();
        fixture.model.search_changed();
        // Both accounts have a Bruno made a moment apart, so which one is newer is not what is being tested.
        let mut found = fixture.lines();
        found.sort();
        assert_eq!(found, [(EMPRESA, "Bruno Lima".to_owned()), (PESSOAL, "Bruno Lima".to_owned())]);
        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert_eq!(fixture.lines(), [(PESSOAL, "Bruno Lima".to_owned())], "the words stay, the scope narrows");
        fixture.model.search = "zzz".into();
        fixture.model.search_changed();
        assert!(fixture.model.list.is_empty());
        fixture.model.search = "  ".into();
        fixture.model.search_changed();
        assert_eq!(fixture.model.list.len(), 2);
    }

    #[test]
    fn opening_a_chat_shows_its_messages_and_tells_the_engine() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.sync_focus(true);
        fixture.model.refresh();
        let thread = fixture.model.thread.as_ref().expect("the chat is open");
        assert_eq!(thread.rows().len(), 30);
        assert_eq!(fixture.model.take_change(), Change::Reset);
        assert_eq!(fixture.model.take_change(), Change::Nothing, "taking the change clears it");
        let focus = fixture.workspace.focus();
        assert_eq!(focus.chat, Some(jid(ANA)));
        assert_eq!(focus.account, Some(fixture.model.tabs[EMPRESA].handle.id()));
        assert!(focus.window_active);
    }

    #[test]
    fn a_chat_opened_from_the_list_of_all_accounts_belongs_to_its_account() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.open_chat(PESSOAL, &jid(BRUNO));
        fixture.model.sync_focus(true);
        let pessoal = fixture.model.tabs[PESSOAL].handle.id();
        assert_eq!(fixture.model.current_chat(), Some((PESSOAL, &jid(BRUNO))));
        assert_eq!(fixture.model.tabs[PESSOAL].profile.label, "Pessoal");
        assert_eq!(fixture.model.thread.as_ref().unwrap().account, pessoal, "the thread reads that account's archive");
        assert_eq!(fixture.workspace.focus().account, Some(pessoal), "only that number is online");
        assert!(fixture.model.is_open(PESSOAL, &jid(BRUNO)) && !fixture.model.is_open(EMPRESA, &jid(BRUNO)));
        assert_eq!(fixture.model.current_row().unwrap().title, "Bruno Lima");

        // The account has it open too, and keeps the very same conversation on screen.
        fixture.model.refresh();
        fixture.model.take_change();
        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert_eq!(fixture.model.current_chat(), Some((PESSOAL, &jid(BRUNO))));
        assert_eq!(fixture.model.take_change(), Change::Nothing, "the conversation was not read again");
        // The other account has no chat of its own open yet.
        fixture.model.set_scope(Scope::Account(EMPRESA));
        assert!(fixture.model.thread.is_none());
        assert_eq!(fixture.workspace.focus().account, Some(pessoal), "not told yet: it is told every frame");
        fixture.model.sync_focus(true);
        assert_eq!(fixture.workspace.focus().account, Some(fixture.model.tabs[EMPRESA].handle.id()));
        assert_eq!(fixture.workspace.focus().chat, None);

        // Leaving the chat with Escape forgets it everywhere.
        fixture.model.set_scope(Scope::All);
        assert_eq!(fixture.model.current_chat(), Some((PESSOAL, &jid(BRUNO))));
        fixture.model.close_chat();
        assert!(fixture.model.thread.is_none());
        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert!(fixture.model.thread.is_none(), "closed there too");
        fixture.model.sync_focus(true);
        fixture.model.set_scope(Scope::All);
        fixture.model.sync_focus(true);
        assert_eq!(fixture.workspace.focus().account, None, "no chat open on all accounts: nobody is online");
    }

    #[test]
    fn a_message_that_arrives_in_the_open_chat_appears_and_is_read_at_once() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.sync_focus(true);
        fixture.model.refresh();
        fixture.model.take_change();

        let incoming = zapspace_wa::mock::fake_incoming(&jid(ANA), "Ana Souza", Duration::ZERO);
        fixture.servers[EMPRESA].deliver(vec![incoming]);
        fixture.settle();

        assert_eq!(fixture.model.thread.as_ref().unwrap().rows().len(), 31);
        assert_eq!(fixture.model.take_change(), Change::Appended(1));
        let ana = fixture.model.tabs[EMPRESA].chats.iter().find(|row| row.chat.jid == jid(ANA)).unwrap();
        assert_eq!(ana.chat.unread, 0, "the user is looking at it");
        assert_eq!(fixture.model.tabs[EMPRESA].unread.chats, 0);
    }

    #[test]
    fn a_message_in_another_chat_is_counted_and_not_opened() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.sync_focus(true);
        fixture.model.refresh();

        let incoming = zapspace_wa::mock::fake_incoming(&jid(BRUNO), "Bruno Lima", Duration::ZERO);
        fixture.servers[EMPRESA].deliver(vec![incoming]);
        fixture.settle();

        let bruno = fixture.model.tabs[EMPRESA].chats.iter().find(|row| row.chat.jid == jid(BRUNO)).unwrap();
        assert_eq!(bruno.chat.unread, 1);
        assert_eq!(fixture.model.tabs[EMPRESA].unread.chats, 1);
        assert_eq!(fixture.model.window_title(), "(1) ZapSpace");
        assert_eq!(fixture.model.thread.as_ref().unwrap().chat, jid(ANA), "the open chat did not change");
        assert_eq!(fixture.model.tabs[EMPRESA].chats[0].chat.jid, jid(BRUNO), "the chat with the news goes to the top");
    }

    #[test]
    fn a_message_for_an_account_not_on_screen_is_counted_on_its_badge() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.set_scope(Scope::Account(EMPRESA));
        fixture.model.sync_focus(true);
        let incoming = zapspace_wa::mock::fake_incoming(&jid(ANA), "Ana Souza", Duration::ZERO);
        fixture.servers[PESSOAL].deliver(vec![incoming]);
        fixture.settle();
        assert_eq!(fixture.model.tabs[EMPRESA].unread.chats, 0);
        assert_eq!(fixture.model.tabs[PESSOAL].unread.chats, 1, "the badge of the other account counts it");
        assert_eq!(fixture.model.list.len(), 2, "the list of this account did not change");
        // The list of that account is read when the user gets there.
        fixture.model.set_scope(Scope::Account(PESSOAL));
        let ana = fixture.model.tabs[PESSOAL].chats.iter().find(|row| row.chat.jid == jid(ANA)).unwrap();
        assert_eq!(ana.chat.unread, 1);
    }

    #[test]
    fn each_account_remembers_its_chat_and_its_drafts() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.set_scope(Scope::Account(EMPRESA));
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        *fixture.model.draft_mut().unwrap() = "rascunho da empresa".into();

        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert!(fixture.model.thread.is_none(), "the other account has no chat open yet");
        assert!(fixture.model.draft_mut().is_none());
        fixture.model.refresh();
        fixture.model.open_chat(PESSOAL, &jid(BRUNO));
        *fixture.model.draft_mut().unwrap() = "rascunho pessoal".into();
        fixture.model.open_chat(EMPRESA, &jid(BRUNO));
        assert_eq!(fixture.model.current_chat(), Some((PESSOAL, &jid(BRUNO))), "this list holds Pessoal's chats only");

        fixture.model.set_scope(Scope::Account(EMPRESA));
        fixture.model.refresh();
        assert_eq!(fixture.model.thread.as_ref().unwrap().chat, jid(ANA), "back where the user was");
        assert_eq!(fixture.model.draft_mut().unwrap().as_str(), "rascunho da empresa");
        fixture.model.set_scope(Scope::Account(PESSOAL));
        assert_eq!(fixture.model.draft_mut().unwrap().as_str(), "rascunho pessoal");
        // The drafts are still there on the list of all accounts, for whichever chat is open.
        fixture.model.set_scope(Scope::All);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        assert_eq!(fixture.model.draft_mut().unwrap().as_str(), "rascunho da empresa");
    }

    #[test]
    fn messages_are_taken_back_for_everyone_only_after_the_user_says_so_one_or_many_at_once() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.refresh();
        for text in ["um", "dois", "três"] {
            *fixture.model.draft_mut().unwrap() = text.into();
            assert!(fixture.model.send_draft());
            fixture.settle();
        }
        fixture.model.refresh();
        let own = |model: &Model| -> Vec<(MessageId, zapspace_model::MessageKind)> {
            let rows = model.thread.as_ref().unwrap().rows();
            rows.iter()
                .filter(|row| row.message.from_me)
                .map(|row| (row.message.id.clone(), row.message.kind))
                .collect()
        };
        // The history has others of ours from before: these are the three just sent.
        let own = move |model: &Model| {
            let all = own(model);
            all[all.len() - 3..].to_vec()
        };
        let sent = own(&fixture.model);
        let theirs = {
            let rows = fixture.model.thread.as_ref().unwrap().rows();
            rows.iter().find(|row| !row.message.from_me).map(|row| row.message.id.clone()).expect("one of Ana's")
        };

        // One: asked first, and giving up sends nothing.
        fixture.model.ask_revoke(vec![sent[0].0.clone()]);
        assert_eq!(fixture.model.revoke_asked.as_ref().map(Vec::len), Some(1));
        fixture.model.revoke_asked = None;
        fixture.model.confirm_revoke();
        fixture.settle();
        fixture.model.refresh();
        assert!(own(&fixture.model).iter().all(|(_, kind)| *kind == zapspace_model::MessageKind::Text));

        // Several picked: with somebody else's among them it is not offered.
        fixture.model.toggle_pick(&sent[1].0);
        fixture.model.toggle_pick(&theirs);
        assert!(fixture.model.picked_revocable().is_none(), "what is not ours cannot be taken back");
        fixture.model.toggle_pick(&theirs);
        fixture.model.toggle_pick(&sent[2].0);
        let ids = fixture.model.picked_revocable().expect("two of our own");
        assert_eq!(ids.len(), 2);
        fixture.model.ask_revoke(ids);
        fixture.model.confirm_revoke();
        assert!(fixture.model.picked.is_none() && fixture.model.revoke_asked.is_none());
        fixture.settle();
        fixture.settle();
        fixture.model.refresh();
        let kinds: Vec<_> = own(&fixture.model).into_iter().map(|(_, kind)| kind).collect();
        use zapspace_model::MessageKind::{Revoked, Text};
        assert_eq!(kinds, [Text, Revoked, Revoked], "both went, the one not picked stayed");
        assert!(fixture.model.picked_revocable().is_none());
    }

    #[test]
    fn messages_go_from_this_account_only_after_the_user_says_so_theirs_and_ours_alike() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.refresh();
        *fixture.model.draft_mut().unwrap() = "mandei aqui".into();
        assert!(fixture.model.send_draft());
        fixture.settle();
        fixture.model.refresh();
        let ids = |model: &Model| -> Vec<MessageId> {
            model.thread.as_ref().unwrap().rows().iter().map(|row| row.message.id.clone()).collect()
        };
        let (theirs, ours) = {
            let rows = fixture.model.thread.as_ref().unwrap().rows();
            let of = |mine: bool| rows.iter().rev().find(|row| row.message.from_me == mine).unwrap().message.clone();
            (of(false), of(true))
        };
        assert!(can_remove(&theirs) && can_remove(&ours));
        let before = ids(&fixture.model).len();

        // Asked first, and giving up sends nothing.
        fixture.model.ask_remove(vec![theirs.id.clone()]);
        assert_eq!(fixture.model.remove_asked.as_ref().map(Vec::len), Some(1));
        fixture.model.remove_asked = None;
        fixture.model.confirm_remove();
        fixture.settle();
        fixture.model.refresh();
        assert_eq!(ids(&fixture.model).len(), before);

        // Picked together, somebody else's and our own: both go, and leave no mark.
        fixture.model.toggle_pick(&theirs.id);
        fixture.model.toggle_pick(&ours.id);
        let picked = fixture.model.picked_removable().expect("anybody's message can go from here");
        fixture.model.ask_remove(picked);
        fixture.model.confirm_remove();
        assert!(fixture.model.picked.is_none() && fixture.model.remove_asked.is_none());
        fixture.settle();
        fixture.settle();
        fixture.model.refresh();
        let left = ids(&fixture.model);
        assert_eq!(left.len(), before - 2);
        assert!(!left.contains(&theirs.id) && !left.contains(&ours.id));
        let asked: Vec<_> =
            fixture.servers[EMPRESA].changed().into_iter().map(|(_, id, change)| (id, change)).collect();
        assert!(
            asked.contains(&(theirs.id.clone(), zapspace_model::Change::Removed))
                && asked.contains(&(ours.id, zapspace_model::Change::Removed))
        );

        // What never went out, a notice of the chat and a big group of Telegram are not offered.
        let mut other = theirs.clone();
        other.kind = zapspace_model::MessageKind::System;
        assert!(!can_remove(&other));
        other = theirs.clone();
        other.chat = Jid::tg_super(7);
        assert!(!can_remove(&other));
        other.chat = Jid::tg_user(7);
        assert!(can_remove(&other));
        other.from_me = true;
        other.status = DeliveryStatus::Failed;
        assert!(!can_remove(&other));
    }

    #[test]
    fn sending_stores_the_text_first_and_hands_it_to_the_engine() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.sync_focus(true);
        fixture.model.refresh();

        assert!(!fixture.model.send_draft(), "nothing typed, nothing sent");
        *fixture.model.draft_mut().unwrap() = "  Olá, tudo bem?\n ".into();
        assert!(fixture.model.send_draft());
        assert!(fixture.model.draft_mut().unwrap().is_empty(), "the box is empty again");
        fixture.settle();

        let sent = fixture.servers[EMPRESA].sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].text, "Olá, tudo bem?");
        assert_eq!(sent[0].chat, jid(ANA));
        assert!(fixture.servers[PESSOAL].sent().is_empty(), "nothing left the other number");
        let rows = fixture.model.thread.as_ref().unwrap().rows();
        let last = rows.last().unwrap();
        assert!(last.message.from_me);
        assert_eq!(last.message.text.as_deref(), Some("Olá, tudo bem?"));
        assert!(matches!(last.message.status, DeliveryStatus::Sent | DeliveryStatus::Delivered));
    }

    /// Does the background work of the window right here, until there is none left.
    fn work_through(model: &mut Model) {
        loop {
            let tasks = model.take_tasks();
            if tasks.is_empty() {
                return;
            }
            let reports = std::cell::RefCell::new(Vec::new());
            for task in tasks {
                crate::attach::run(task, &|msg| reports.borrow_mut().push(msg));
            }
            for msg in reports.into_inner() {
                model.apply(msg);
            }
        }
    }

    #[test]
    fn files_chosen_for_a_chat_reach_that_number_in_order_with_their_captions() {
        use zapspace_media::image::{Rgb, RgbImage};

        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.sync_focus(true);
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        fixture.model.sync_focus(true);
        fixture.model.refresh();
        let files = tempfile::tempdir().unwrap();
        let photo = files.path().join("foto.png");
        RgbImage::from_pixel(3000, 2000, Rgb([20, 120, 220])).save(&photo).unwrap();
        let contract = files.path().join("contrato.pdf");
        std::fs::write(&contract, "%PDF-1.4 teste").unwrap();

        let target = fixture.model.attach_target().expect("a chat is open");
        assert_eq!((target.chat.clone(), target.account), (jid(ANA), fixture.model.tabs[EMPRESA].handle.id()));
        fixture.model.attach_files(&target, vec![Source::File(photo), Source::File(contract)]);
        assert!(fixture.model.attach.sheet.is_some(), "the sheet opens at once, before the worker has looked");
        work_through(&mut fixture.model);
        {
            let sheet = fixture.model.attach.sheet.as_mut().unwrap();
            assert_eq!(sheet.ready_count(), 2);
            sheet.items[0].caption = "olha a foto".into();
            sheet.items[1].caption = "o contrato".into();
        }
        let (title, profile) = fixture.model.describe(&target).unwrap();
        assert_eq!((title.as_str(), profile.label.as_str()), ("Ana Souza", "Empresa"));

        fixture.model.send_sheet(None);
        assert!(fixture.model.attach.sheet.is_none());
        assert_eq!(fixture.model.attach.preparing.len(), 2, "both are being made ready");
        work_through(&mut fixture.model);
        assert!(fixture.model.attach.preparing.is_empty());
        fixture.settle();

        let sent = fixture.servers[EMPRESA].sent_media();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(
            (sent[0].kind, sent[0].caption.as_deref()),
            (zapspace_model::MessageKind::Image, Some("olha a foto"))
        );
        assert_eq!(
            (sent[1].kind, sent[1].caption.as_deref()),
            (zapspace_model::MessageKind::Document, Some("o contrato"))
        );
        assert_eq!(sent[0].info.mime, "image/jpeg");
        assert_eq!((sent[0].info.width, sent[0].info.height), (1600, 1067), "shrunk to what WhatsApp takes");
        assert_eq!(sent[1].info.file_name.as_deref(), Some("contrato.pdf"));
        assert!(sent.iter().all(|media| media.chat == jid(ANA) && media.file_len.is_some_and(|len| len > 0)));
        assert!(fixture.servers[PESSOAL].sent_media().is_empty(), "nothing left the other number");

        // And they are in the conversation, where the user can see them.
        let rows = fixture.model.thread.as_ref().unwrap().rows();
        let kinds: Vec<_> = rows.iter().rev().take(2).map(|row| row.message.kind).collect();
        assert_eq!(kinds, [zapspace_model::MessageKind::Document, zapspace_model::MessageKind::Image]);
        assert!(rows.last().unwrap().message.media.is_some());
        assert!(fixture.model.notice.is_none(), "{:?}", fixture.model.notice);
    }

    #[test]
    fn a_file_that_cannot_be_sent_is_left_in_the_sheet_and_says_why() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        let files = tempfile::tempdir().unwrap();
        let empty = files.path().join("vazio.txt");
        std::fs::write(&empty, "").unwrap();
        let target = fixture.model.attach_target().unwrap();
        fixture.model.attach_files(&target, vec![Source::File(empty)]);
        work_through(&mut fixture.model);
        let sheet = fixture.model.attach.sheet.as_ref().unwrap();
        assert!(matches!(&sheet.items[0].load, crate::attach::Load::Failed(why) if why == "o arquivo está vazio"));
        fixture.model.send_sheet(None);
        assert_eq!(fixture.model.notice.as_deref(), Some("Nenhum arquivo está pronto para enviar."));
        assert!(fixture.model.attach.sheet.is_some(), "the sheet is still there to fix it");
        assert!(fixture.servers[EMPRESA].sent_media().is_empty());
    }

    #[test]
    fn removing_the_number_closes_the_sheet_that_was_for_it() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.open_chat(PESSOAL, &jid(ANA));
        let target = fixture.model.attach_target().unwrap();
        fixture.model.attach_files(&target, vec![Source::File(PathBuf::from("/nowhere/a.txt"))]);
        assert!(fixture.model.attach.sheet.is_some());
        let id = fixture.model.tabs[PESSOAL].handle.id();
        fixture.runtime.block_on(fixture.workspace.remove_account(id, false)).unwrap();
        fixture.settle();
        assert!(fixture.model.attach.sheet.is_none());
    }

    #[test]
    fn more_files_than_the_sheet_holds_are_said_to_be_left_out() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        let target = fixture.model.attach_target().unwrap();
        let many =
            (0..MAX_ITEMS + 3).map(|number| Source::File(PathBuf::from(format!("/nowhere/{number}.txt")))).collect();
        fixture.model.attach_files(&target, many);
        assert_eq!(fixture.model.attach.sheet.as_ref().unwrap().items.len(), MAX_ITEMS);
        assert_eq!(fixture.model.notice.as_deref(), Some("Dá para enviar até 50 arquivos por vez: 3 ficaram de fora."));
        assert_eq!(fixture.model.take_tasks().len(), MAX_ITEMS);
        // One more, with the sheet full.
        fixture.model.attach_files(&target, vec![Source::File(PathBuf::from("/nowhere/mais.txt"))]);
        assert_eq!(fixture.model.notice.as_deref(), Some("Dá para enviar até 50 arquivos por vez: 1 ficou de fora."));
    }

    #[test]
    fn a_message_is_answered_and_its_answer_leads_back_to_it() {
        let mut fixture = Fixture::new();
        let chat = jid("5511911110009@s.whatsapp.net");
        let mut big = fake_history(&chat, "Muita Conversa", 400, 60);
        big.sort_by_key(|message| message.timestamp);
        for message in &mut big {
            message.quote = None;
        }
        // An answer near the end to a message far back, beyond what is loaded.
        big[5].from_me = false;
        big[5].text = Some("qual é o prazo?".into());
        big[395].quote = Some(Quote::of(&big[5]));
        let (asked, answer, last) = (big[5].id.clone(), big[395].id.clone(), big[399].id.clone());
        fixture.servers[EMPRESA].deliver(big);
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &chat);
        fixture.model.refresh();
        let row = |model: &Model, id: &MessageId| {
            model.thread.as_ref().unwrap().rows().iter().find(|row| row.message.id == *id).cloned()
        };
        assert!(row(&fixture.model, &asked).is_none(), "not loaded yet");
        let shown = row(&fixture.model, &answer).unwrap();
        assert_eq!(shown.quote_who.as_deref(), Some("Muita Conversa"));

        fixture.model.show_message(&asked);
        let found = row(&fixture.model, &asked).expect("the history was read back to it");
        assert_eq!(fixture.model.find_goal, Some(found.seq));
        assert_eq!(fixture.model.jumped.map(|(seq, _)| seq), Some(found.seq));

        // The next text answers the message chosen, and only that one.
        fixture.model.begin_reply(&last);
        let replying = fixture.model.replying.clone().unwrap();
        assert_eq!(replying.quote.id, last);
        *fixture.model.draft_mut().unwrap() = "é sexta".into();
        assert!(fixture.model.send_draft());
        assert!(fixture.model.replying.is_none());
        *fixture.model.draft_mut().unwrap() = "combinado".into();
        assert!(fixture.model.send_draft());
        fixture.settle();
        let sent = fixture.servers[EMPRESA].sent();
        let answers: Vec<_> = sent.iter().map(|sent| sent.answers.clone()).collect();
        assert_eq!(answers, [Some(last), None]);

        // Messages picked go on together, in the order of the conversation.
        fixture.model.toggle_pick(&answer);
        fixture.model.toggle_pick(&asked);
        let picked: Vec<_> = fixture.model.picked_messages().into_iter().map(|message| message.id).collect();
        assert_eq!(picked, [asked.clone(), answer.clone()]);
        fixture.model.toggle_pick(&answer);
        fixture.model.toggle_pick(&asked);
        assert!(fixture.model.picked.is_none(), "letting go of the last one ends the picking");
    }

    #[test]
    fn a_message_of_a_group_is_answered_in_the_chat_with_whoever_wrote_it() {
        let mut fixture = Fixture::new();
        fixture.settle();
        let group = jid("120363111111111111@g.us");
        let carla = jid("5511933330001@s.whatsapp.net");
        let mut asked = zapspace_wa::mock::fake_incoming(&group, "Carla Obras", Duration::from_secs(60));
        asked.sender = carla.clone();
        asked.text = Some("quem leva o bolo?".to_owned());
        let mut mine = zapspace_wa::mock::fake_incoming(&group, "Eu", Duration::from_secs(30));
        mine.from_me = true;
        let (asked_id, mine_id) = (asked.id.clone(), mine.id.clone());
        fixture.servers[EMPRESA].deliver(vec![asked, mine]);
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &group);
        fixture.model.refresh();
        let place = fixture.model.tabs[EMPRESA].chats.iter().find(|row| row.chat.jid == group).unwrap().title.clone();
        assert!(fixture.model.tabs[EMPRESA].chats.iter().all(|row| row.chat.jid != carla), "no chat with her yet");

        // Not what this account wrote, and not a message that is not there.
        assert!(!fixture.model.reply_privately(&mine_id));
        assert!(!fixture.model.reply_privately(&MessageId::new("NOPE")));
        assert!(fixture.model.is_open(EMPRESA, &group) && fixture.model.replying.is_none());

        // The chat with her is made and opens, with the message of the group quoted.
        assert!(fixture.model.reply_privately(&asked_id));
        assert!(fixture.model.is_open(EMPRESA, &carla));
        assert!(fixture.model.tabs[EMPRESA].chats.iter().any(|row| row.chat.jid == carla));
        let replying = fixture.model.replying.clone().unwrap();
        assert_eq!((replying.quote.id.clone(), replying.quote.origin.clone()), (asked_id.clone(), Some(group.clone())));
        assert_eq!((replying.who.as_str(), replying.place.as_deref()), ("Carla Obras", Some(place.as_str())));
        assert_eq!(replying.quote.text, "quem leva o bolo?");

        // What is sent goes to her alone and says which group the message is of.
        *fixture.model.draft_mut().unwrap() = "eu levo".into();
        assert!(fixture.model.send_draft());
        assert!(fixture.model.replying.is_none());
        fixture.settle();
        let sent = fixture.servers[EMPRESA].sent();
        let last = sent.last().unwrap();
        assert_eq!((last.chat.clone(), last.text.as_str()), (carla.clone(), "eu levo"));
        assert_eq!((last.answers.clone(), last.answers_in.clone()), (Some(asked_id.clone()), Some(group.clone())));
        // The bubble shows the quote though the message is not in this chat, with the group named.
        fixture.model.refresh();
        let row = fixture.model.thread.as_ref().unwrap().rows().last().unwrap().clone();
        assert_eq!(row.message.quote.as_ref().and_then(|quote| quote.origin.clone()), Some(group.clone()));
        assert_eq!(row.message.quote.as_ref().map(|quote| quote.text.as_str()), Some("quem leva o bolo?"));
        assert_eq!(row.quote_who, Some(format!("Carla Obras · {place}")));
        // A click on the quote goes to the message, where it is.
        fixture.model.show_message(&asked_id);
        assert!(fixture.model.is_open(EMPRESA, &group));
        assert!(fixture.model.find_goal.is_some());

        // Giving the answer up leaves the chat with her open, with nothing quoted.
        assert!(fixture.model.reply_privately(&asked_id));
        fixture.model.replying = None;
        assert!(fixture.model.is_open(EMPRESA, &carla));
        *fixture.model.draft_mut().unwrap() = "até lá".into();
        assert!(fixture.model.send_draft());
        fixture.settle();
        let sent = fixture.servers[EMPRESA].sent();
        assert_eq!((sent.last().unwrap().answers.clone(), sent.last().unwrap().answers_in.clone()), (None, None));
    }

    #[test]
    fn a_word_is_found_in_the_whole_history_of_the_open_chat() {
        let mut fixture = Fixture::new();
        let chat = jid("5511911110009@s.whatsapp.net");
        let mut big = fake_history(&chat, "Muita Conversa", 400, 60);
        // Oldest first: one far back, beyond what is loaded, and one near the end.
        big.sort_by_key(|message| message.timestamp);
        big[5].text = Some("o orçamento da Padaria ficou pronto".into());
        big[390].text = Some("mande para a padaria amanhã".into());
        let (old, new) = (big[5].id.clone(), big[390].id.clone());
        fixture.servers[EMPRESA].deliver(big);
        fixture.settle();
        assert!(!fixture.model.open_find(), "no chat is open");
        fixture.model.open_chat(EMPRESA, &chat);
        fixture.model.refresh();
        assert_eq!(fixture.model.thread.as_ref().unwrap().rows().len(), NEWEST_PAGE);

        assert!(fixture.model.open_find());
        fixture.model.find.as_mut().unwrap().query = "PADARIA".into();
        fixture.model.find_changed();
        let shown = |model: &Model| {
            let seq = model.find.as_ref().unwrap().seq().unwrap();
            assert_eq!(model.find_goal, Some(seq));
            model.thread.as_ref().unwrap().rows().iter().find(|row| row.seq == seq).unwrap().message.id.clone()
        };
        let find = fixture.model.find.as_ref().unwrap();
        assert_eq!((find.count(), find.place(), find.full()), (2, 1, false));
        assert_eq!(shown(&fixture.model), new, "the newest first");
        assert_eq!(fixture.model.thread.as_ref().unwrap().rows().len(), NEWEST_PAGE, "it was already loaded");

        // The older one is far back: the history is read up to it.
        fixture.model.find_step(1);
        assert_eq!(fixture.model.find.as_ref().unwrap().place(), 2);
        assert_eq!(shown(&fixture.model), old);
        fixture.model.find_step(1);
        assert_eq!(shown(&fixture.model), new, "around the end");
        fixture.model.find_step(-1);
        assert_eq!(shown(&fixture.model), old);

        fixture.model.find.as_mut().unwrap().query = "zzz".into();
        fixture.model.find_changed();
        assert_eq!(fixture.model.find.as_ref().unwrap().count(), 0);
        assert_eq!(fixture.model.find_goal, None);

        fixture.model.close_chat();
        assert!(fixture.model.find.is_none(), "a search belongs to its chat");
    }

    #[test]
    fn what_an_account_sells_is_read_and_kept_when_it_cannot_be_read_again() {
        let mut fixture = Fixture::new();
        assert_eq!(fixture.model.tabs[EMPRESA].catalog_state, CatalogState::Unasked);
        fixture.model.ask_catalog(EMPRESA);
        assert_eq!(fixture.model.tabs[EMPRESA].catalog_state, CatalogState::Asking);
        fixture.settle();
        let refused = CatalogState::Refused(zapspace_wa::CatalogRefusal::NotAllowed);
        assert_eq!(fixture.model.tabs[EMPRESA].catalog_state, refused, "not a company's account");

        let cake = zapspace_wa::CatalogItem {
            id: "1".into(),
            name: "Bolo de cenoura".into(),
            description: None,
            price: Some("R$ 49,90".into()),
            url: None,
            picture: None,
            hidden: false,
            sold_out: false,
        };
        fixture.servers[EMPRESA].set_catalog(vec![cake.clone()]);
        fixture.model.ask_catalog(EMPRESA);
        fixture.settle();
        assert_eq!(fixture.model.tabs[EMPRESA].catalog_state, CatalogState::Known);
        assert_eq!(fixture.model.tabs[EMPRESA].catalog, vec![cake.clone()]);

        fixture.servers[EMPRESA].fail_sends(true);
        fixture.model.ask_catalog(EMPRESA);
        fixture.settle();
        let failed = CatalogState::Refused(zapspace_wa::CatalogRefusal::Failed);
        assert_eq!(fixture.model.tabs[EMPRESA].catalog_state, failed);
        assert_eq!(fixture.model.tabs[EMPRESA].catalog, vec![cake], "what was read stays");
    }

    #[test]
    fn the_settings_of_an_account_are_shown_and_changed() {
        use zapspace_wa::{PrivacyKind, PrivacyRule};
        let mut fixture = Fixture::new();
        assert_eq!(fixture.model.tabs[EMPRESA].settings_state, SettingsState::Unasked);
        fixture.model.ask_settings(EMPRESA);
        assert_eq!(fixture.model.tabs[EMPRESA].settings_state, SettingsState::Asking);
        fixture.settle();
        assert_eq!(fixture.model.tabs[EMPRESA].settings_state, SettingsState::Known);
        let chat = jid("5511911110001@s.whatsapp.net");
        assert_eq!(fixture.model.blocked_as(EMPRESA, &chat), Some(None));
        assert_eq!(fixture.model.blocked_as(EMPRESA + 1, &chat), None, "that account was not asked");

        fixture.model.change_setting(EMPRESA, SettingChange::Privacy(PrivacyKind::ReadReceipts, PrivacyRule::Nobody));
        fixture.model.change_setting(EMPRESA, SettingChange::Block(chat.clone()));
        fixture.settle();
        let settings = fixture.model.tabs[EMPRESA].settings.as_ref().unwrap();
        assert!(settings.privacy.contains(&(PrivacyKind::ReadReceipts, PrivacyRule::Nobody)));
        assert_eq!(fixture.model.blocked_as(EMPRESA, &chat), Some(Some(chat.clone())));
        assert_eq!(fixture.model.blocked_people(EMPRESA).len(), 1);

        // What the server refuses is said, and what was known stays.
        fixture.servers[EMPRESA].fail_sends(true);
        fixture.model.change_setting(EMPRESA, SettingChange::Unblock(chat.clone()));
        fixture.settle();
        assert!(fixture.model.notice.as_deref().is_some_and(|notice| notice.contains("não aceitou")));
        assert_eq!(fixture.model.tabs[EMPRESA].settings_state, SettingsState::Known);
        assert_eq!(fixture.model.blocked_people(EMPRESA).len(), 1);
    }

    #[test]
    fn older_history_is_loaded_in_pages() {
        let mut fixture = Fixture::new();
        // Enough history in one chat for more than one page.
        let big = fake_history(&jid("5511911110009@s.whatsapp.net"), "Muita Conversa", 400, 60);
        fixture.servers[EMPRESA].deliver(big);
        fixture.settle();
        fixture.model.open_chat(EMPRESA, &jid("5511911110009@s.whatsapp.net"));
        fixture.model.refresh();
        assert_eq!(fixture.model.thread.as_ref().unwrap().rows().len(), NEWEST_PAGE);
        assert!(fixture.model.thread.as_ref().unwrap().older().is_some());

        assert_eq!(fixture.model.load_older(), OLDER_PAGE);
        assert_eq!(fixture.model.thread.as_ref().unwrap().rows().len(), NEWEST_PAGE + OLDER_PAGE);
        assert_eq!(fixture.model.load_older(), OLDER_PAGE);
        assert_eq!(fixture.model.load_older(), 400 - NEWEST_PAGE - 2 * OLDER_PAGE, "what is left");
        assert_eq!(fixture.model.load_older(), 0, "that was the start of the conversation");
        let rows = fixture.model.thread.as_ref().unwrap().rows();
        assert!(rows.windows(2).all(|pair| pair[0].key() < pair[1].key()), "oldest first, no repeats");
    }

    #[test]
    fn a_link_change_reaches_the_account() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.servers[PESSOAL].drop_connection();
        // Wait until the engine says it is reconnecting, then until it is back.
        let mut saw_reconnecting = false;
        for _ in 0..40 {
            fixture.settle();
            saw_reconnecting |= matches!(fixture.model.tabs[PESSOAL].link, LinkState::Reconnecting { .. });
            if saw_reconnecting && fixture.model.tabs[PESSOAL].link.is_online() {
                break;
            }
        }
        assert!(fixture.model.tabs[PESSOAL].link.is_online() || saw_reconnecting);
        assert!(fixture.model.tabs[EMPRESA].link.is_online(), "the other account never noticed");
    }

    #[test]
    fn removing_the_account_on_screen_goes_back_to_all_accounts() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.set_scope(Scope::Account(EMPRESA));
        fixture.model.open_chat(EMPRESA, &jid(ANA));
        let id = fixture.model.tabs[EMPRESA].handle.id();
        fixture.runtime.block_on(fixture.workspace.remove_account(id, false)).unwrap();
        fixture.settle();
        assert_eq!(fixture.model.tabs.len(), 1);
        assert_eq!(fixture.model.scope, Scope::All);
        assert_eq!(fixture.model.tabs[0].profile.label, "Pessoal");
        assert!(fixture.model.thread.is_none(), "the open chat belonged to the removed account");
        assert_eq!(fixture.lines().len(), 2, "what is left is the chats of the account that stayed");
        assert!(fixture.model.list.iter().all(|entry| entry.tab == 0));
    }

    #[test]
    fn removing_an_account_before_the_one_on_screen_keeps_the_screen_on_that_one() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.set_scope(Scope::Account(PESSOAL));
        fixture.model.open_chat(PESSOAL, &jid(BRUNO));
        let id = fixture.model.tabs[EMPRESA].handle.id();
        fixture.runtime.block_on(fixture.workspace.remove_account(id, false)).unwrap();
        fixture.settle();
        assert_eq!(fixture.model.scope, Scope::Account(0), "Pessoal moved one place down the rail");
        assert_eq!(fixture.model.scope_tab().unwrap().profile.label, "Pessoal");
        assert_eq!(fixture.model.thread.as_ref().unwrap().chat, jid(BRUNO), "and its chat stayed open");
    }

    #[test]
    fn removing_the_account_of_the_chat_open_on_all_accounts_closes_it() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.open_chat(PESSOAL, &jid(ANA));
        let id = fixture.model.tabs[PESSOAL].handle.id();
        fixture.runtime.block_on(fixture.workspace.remove_account(id, false)).unwrap();
        fixture.settle();
        assert_eq!(fixture.model.scope, Scope::All);
        assert!(fixture.model.thread.is_none() && fixture.model.current_chat().is_none());
    }

    #[test]
    fn a_new_name_and_colour_reach_the_account() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.set_appearance(EMPRESA, "  Vendas ", Rgb(1, 2, 3));
        fixture.settle();
        assert_eq!(fixture.model.tabs[EMPRESA].profile.label, "Vendas");
        assert_eq!(fixture.model.tabs[EMPRESA].profile.color, Rgb(1, 2, 3));
        assert_eq!(fixture.model.tabs[PESSOAL].profile.label, "Pessoal");
        fixture.model.set_appearance(9, "x", Rgb(0, 0, 0));
        assert!(fixture.model.notice.is_none(), "an account that does not exist is ignored");
    }

    #[test]
    fn lost_events_are_made_up_for_by_resyncing() {
        let mut fixture = Fixture::new();
        fixture.settle();
        // The model never hears about this account being added.
        let handle = fixture.runtime.block_on(fixture.workspace.add_account("Nova", Rgb(1, 2, 3), None)).unwrap();
        while fixture.events.try_recv().is_ok() {}
        fixture.model.apply(Msg::Resync);
        fixture.model.refresh();
        assert_eq!(fixture.model.tabs.len(), 3);
        assert_eq!(fixture.model.tabs[2].handle.id(), handle.id());
    }

    #[test]
    fn a_new_account_can_take_the_screen_when_it_appears() {
        let mut fixture = Fixture::new();
        fixture.settle();
        fixture.model.follow_next_account();
        fixture.runtime.block_on(fixture.workspace.add_account("Nova", Rgb(1, 2, 3), None)).unwrap();
        fixture.settle();
        assert_eq!(fixture.model.tabs.len(), 3);
        assert_eq!(fixture.model.scope, Scope::Account(2));
        assert!(fixture.model.tabs[2].link.needs_attention(), "waiting for the QR code to be read");
        assert_eq!(fixture.model.needing_attention(), [2]);
    }

    #[test]
    fn notices_are_kept_until_dismissed() {
        let mut fixture = Fixture::new();
        fixture.model.apply(Msg::Notice("algo deu errado".into()));
        assert_eq!(fixture.model.notice.as_deref(), Some("algo deu errado"));
    }

    // -- what only some services have ---------------------------------------

    const TG_FRIEND: i64 = 7001;
    const TG_BOT: i64 = 7300;
    const TG_CHANNEL: i64 = 7200;

    /// A workspace with one account of the kind that is entered step by step, online, with
    /// a friend, a program and a channel the account only looks at.
    struct Telegram {
        runtime: Runtime,
        server: Arc<MockServer>,
        events: broadcast::Receiver<Event>,
        model: Model,
        _workspace: Workspace,
        _dir: tempfile::TempDir,
    }

    fn said(chat: &Jid, number: u64, minutes_ago: u64, text: &str) -> Message {
        let mut message = zapspace_wa::mock::fake_incoming(chat, "", Duration::from_secs(minutes_ago * 60));
        message.id = MessageId::new(number.to_string());
        message.text = Some(text.to_owned());
        message.sender_name = None;
        message
    }

    impl Telegram {
        fn new() -> Self {
            use zapspace_core::Backends;
            use zapspace_model::{ChatMeta, Extra, Keyboard, Secret};
            use zapspace_wa::mock::MockLogin;

            let runtime = Runtime::new().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let whatsapp = MockBackend::new();
            let telegram = MockBackend::stepwise(MockLogin::default());
            let (friend, bot, channel) = (Jid::tg_user(TG_FRIEND), Jid::tg_user(TG_BOT), Jid::tg_channel(TG_CHANNEL));
            let (workspace, server, events) = runtime.block_on(async {
                let backends = Backends::new(Arc::new(whatsapp)).with_telegram(Arc::new(telegram.clone()));
                let workspace = Workspace::open(WorkspaceConfig::new(dir.path()), backends, &StaticKeys::ephemeral())
                    .await
                    .unwrap();
                let events = workspace.subscribe();
                let app = Secret::new("123456:0123456789abcdef0123456789abcdef");
                let handle =
                    workspace.add_telegram_account("Telegram", Rgb(0x3d, 0x8b, 0xfd), Some(app)).await.unwrap();
                let server = telegram.server(handle.id());
                server.set_profile("5511940000004", "Eu");
                server.set_address(&Jid::tg_user(7000));

                let mut history: Vec<Message> =
                    (0..5).map(|index| said(&friend, 500 + index, 50 - index, "do amigo")).collect();
                let button = |text: &str, action| Button { text: text.to_owned(), action };
                let mut asks = said(&bot, 600, 20, "Como posso ajudar?");
                asks.extra = Some(Extra {
                    buttons: vec![
                        vec![button("Pedidos", ButtonAction::Callback(b"orders".to_vec()))],
                        vec![button("Site", ButtonAction::Url("example.com/loja".to_owned()))],
                    ],
                    keyboard: Some(Keyboard::Show { rows: vec![vec![button("Sim", ButtonAction::Say)]], once: true }),
                    ..Extra::default()
                });
                history.push(asks);
                history.push(said(&channel, 700, 30, "um post"));
                server.queue_history(history);

                let mut state = handle.watch_link_state();
                let scanned = state.wait_for(|state| matches!(state, LinkState::Pairing(_)));
                timeout(Duration::from_secs(10), scanned).await.unwrap().unwrap();
                server.scan();
                timeout(Duration::from_secs(10), state.wait_for(LinkState::is_online)).await.unwrap().unwrap();
                let filled = async {
                    while handle.archive().stats().map_or(0, |stats| stats.messages) < 7 {
                        sleep(Duration::from_millis(20)).await;
                    }
                };
                timeout(Duration::from_secs(10), filled).await.unwrap();
                let meta = |jid: &Jid, name: &str, flags: ChatFlags| ChatMeta {
                    name: Some(name.to_owned()),
                    flags: Some(flags),
                    ..ChatMeta::new(jid.clone())
                };
                server.update_chats(vec![
                    meta(&friend, "Marina", ChatFlags::NONE),
                    meta(&bot, "Padaria", ChatFlags::BOT),
                    meta(&channel, "Trilhas", ChatFlags::READ_ONLY.with(ChatFlags::NOT_JOINED)),
                ]);
                (workspace, server, events)
            });
            let model = Model::new(workspace.clone(), Clock::utc());
            let mut fixture = Self { runtime, server, events, model, _workspace: workspace, _dir: dir };
            fixture.settle();
            fixture
        }

        fn settle(&mut self) {
            self.runtime.block_on(async { sleep(Duration::from_millis(250)).await });
            while let Ok(event) = self.events.try_recv() {
                self.model.apply(Msg::Event(event));
            }
            self.model.refresh();
        }

        fn open(&mut self, chat: &Jid) {
            self.model.open_chat(0, chat);
            self.model.refresh();
            self.model.tend_service();
            self.settle();
        }

        fn rows(&self) -> usize {
            self.model.thread.as_ref().map_or(0, |thread| thread.rows().len())
        }
    }

    #[test]
    fn older_history_is_asked_from_the_service_a_page_at_a_time_until_its_start() {
        let mut fixture = Telegram::new();
        let friend = Jid::tg_user(TG_FRIEND);
        // Forty messages from before what was handed over: the service gives thirty at a time.
        let older = (0..40).map(|index| said(&friend, 100 + index, 5000 - index, "de antes")).collect();
        fixture.server.set_older(&friend, older);
        fixture.open(&friend);
        assert_eq!(fixture.rows(), 5);
        assert_eq!(fixture.model.older_line(), None, "nothing is said until the top is reached");
        assert!(fixture.model.older_on_demand());

        fixture.model.want_older(false);
        assert_eq!(fixture.model.older_line(), Some(OlderLine::Asking));
        // Reaching the top again while the page is on its way asks nothing more.
        fixture.model.want_older(false);
        fixture.settle();
        assert_eq!(fixture.rows(), 35);
        assert_eq!(fixture.model.service.take_older_added(), 30, "the view moves by what landed before it");
        assert_eq!(fixture.model.older_line(), None);

        fixture.model.want_older(false);
        fixture.settle();
        assert_eq!(fixture.rows(), 45);
        assert_eq!(fixture.model.older_line(), Some(OlderLine::Start));
        fixture.model.want_older(false);
        fixture.settle();
        assert_eq!(fixture.server.history_asks().len(), 2, "the start is not asked about again");
        // The rows are in order of time, the oldest first.
        let thread = fixture.model.thread.as_ref().unwrap();
        assert!(thread.rows().windows(2).all(|pair| pair[0].key() < pair[1].key()));
    }

    #[test]
    fn somebody_writing_is_said_until_their_message_comes_and_the_user_writing_is_told() {
        let mut fixture = Telegram::new();
        let friend = Jid::tg_user(TG_FRIEND);
        let account = fixture.model.tabs[0].handle.id();
        fixture.open(&friend);
        assert_eq!(fixture.model.typing_in(account, &friend), None);
        fixture.server.typing(&friend, None, None);
        fixture.settle();
        assert_eq!(fixture.model.typing_in(account, &friend).as_deref(), Some("digitando…"));
        assert!(fixture.model.service_wakes_in().is_some());
        // What she was writing arrives: nobody is writing any more.
        fixture.server.deliver(vec![said(&friend, 900, 0, "pronto")]);
        fixture.settle();
        assert_eq!(fixture.model.typing_in(account, &friend), None);

        // The user writes: the service is told once, not at every letter.
        fixture.model.wrote();
        fixture.model.wrote();
        fixture.settle();
        assert_eq!(fixture.server.typing_log(), [friend]);
    }

    #[test]
    fn the_buttons_the_keyboard_and_the_commands_of_a_program_work() {
        use zapspace_wa::{BotCommand, ButtonAnswer};
        let mut fixture = Telegram::new();
        let bot = Jid::tg_user(TG_BOT);
        let command = |name: &str| BotCommand { command: name.to_owned(), description: String::new() };
        fixture.server.set_bot_commands(&bot, vec![command("start"), command("pedidos"), command("pagar")]);
        fixture
            .server
            .answer_buttons(ButtonAnswer { text: Some("Nada a caminho.".to_owned()), ..ButtonAnswer::default() }, None);
        fixture.open(&bot);
        assert_eq!(fixture.model.instead(), None, "a program that was started is written to as anybody");

        // Its commands were asked for on opening.
        let names =
            |model: &Model, typed: &str| model.commands_here(typed).into_iter().map(|c| c.command).collect::<Vec<_>>();
        assert_eq!(names(&fixture.model, "/"), ["start", "pedidos", "pagar"]);
        assert_eq!(names(&fixture.model, "/p"), ["pedidos", "pagar"]);
        assert!(names(&fixture.model, "oi").is_empty());

        // A button that asks the program: it waits, then the answer passes by.
        let id = MessageId::new("600");
        assert!(!fixture.model.press_button(&id, 0, 0));
        assert!(fixture.model.service.pressing.is_some());
        // Pressed again before the answer: nothing more is asked, and it is said why.
        assert!(!fixture.model.press_button(&id, 0, 0));
        assert_eq!(
            fixture.model.service.toast(Instant::now()).map(|(text, _)| text),
            Some("Aguarde a resposta do bot.")
        );
        fixture.settle();
        assert!(fixture.model.service.pressing.is_none());
        assert_eq!(fixture.model.service.toast(Instant::now()).map(|(text, _)| text), Some("Nada a caminho."));
        assert_eq!(fixture.server.pressed(), [(bot.clone(), id.clone(), b"orders".to_vec())]);

        // A button with an address asks before it opens, with the address made whole.
        assert!(!fixture.model.press_button(&id, 1, 0));
        assert_eq!(fixture.model.service.open_asked.as_deref(), Some("https://example.com/loja"));

        // The keyboard of ready answers: one answer, and it goes away.
        let (from, rows) = fixture.model.keyboard_here().expect("the keyboard the program put on show");
        assert_eq!((from.as_str(), rows[0][0].text.as_str()), ("600", "Sim"));
        assert!(fixture.model.press_key(&from, "Sim"));
        assert_eq!(fixture.model.keyboard_here(), None);
        fixture.settle();
        assert_eq!(fixture.server.sent().last().map(|sent| sent.text.as_str()), Some("Sim"));
    }

    #[test]
    fn a_channel_is_entered_before_it_is_read_as_one_of_the_account() {
        use zapspace_wa::Sponsored;
        let mut fixture = Telegram::new();
        let channel = Jid::tg_channel(TG_CHANNEL);
        let post = Sponsored {
            token: b"t1".to_vec(),
            title: "Loja".to_owned(),
            text: "Oferta".to_owned(),
            spans: Vec::new(),
            url: "https://example.com".to_owned(),
            button: "Ver".to_owned(),
            recommended: false,
            sponsor: None,
        };
        fixture.server.set_sponsored(&channel, vec![post]);
        fixture.open(&channel);
        assert_eq!(fixture.model.instead(), Some(Instead::Join { channel: true, joining: false }));
        assert!(!fixture.model.say("oi"), "nothing is written where the account is not");
        // Its sponsored message was asked for on opening, and is reported seen once.
        assert_eq!(fixture.model.sponsored_here().len(), 1);
        fixture.model.sponsored_seen(b"t1");
        fixture.model.sponsored_seen(b"t1");
        fixture.model.sponsored_clicked(b"t1");

        fixture.model.join_here();
        assert_eq!(fixture.model.instead(), Some(Instead::Join { channel: true, joining: true }));
        // The answer and the chat it changes come one after the other: on a busy machine
        // one pause may see only the first.
        for _ in 0..20 {
            fixture.settle();
            if fixture.model.instead() == Some(Instead::ReadOnly { channel: true }) {
                break;
            }
        }
        assert_eq!(fixture.model.instead(), Some(Instead::ReadOnly { channel: true }));
        assert_eq!(fixture.server.joined(), [channel]);
        assert_eq!(fixture.server.sponsored_log(), (vec![b"t1".to_vec()], vec![b"t1".to_vec()]));
    }

    #[test]
    fn a_message_given_another_id_is_still_the_one_being_answered_and_picked() {
        let mut fixture = Telegram::new();
        let friend = Jid::tg_user(TG_FRIEND);
        let account = fixture.model.tabs[0].handle.id();
        fixture.open(&friend);
        let old = MessageId::new("504");
        fixture.model.begin_reply(&old);
        fixture.model.toggle_pick(&old);
        fixture.model.revoke_asked = Some(vec![old.clone()]);
        assert!(fixture.model.replying.is_some());

        let new = MessageId::new("9001");
        let renamed = Event::MessageRenamed { account, chat: friend.clone(), from: old.clone(), to: new.clone() };
        fixture.model.apply(Msg::Event(renamed));
        assert_eq!(fixture.model.replying.as_ref().map(|replying| &replying.quote.id), Some(&new));
        assert_eq!(fixture.model.picked.as_deref(), Some([new.clone()].as_slice()));
        assert_eq!(fixture.model.revoke_asked.as_deref(), Some([new.clone()].as_slice()));
        assert_eq!(fixture.model.renamed, [(old.clone(), new.clone())], "the view is told, for what it holds");
        let thread = fixture.model.thread.as_ref().unwrap();
        assert!(thread.rows().iter().any(|row| row.message.id == new));
        assert!(!thread.rows().iter().any(|row| row.message.id == old));

        // Of another chat, nothing here changes.
        let other = Event::MessageRenamed { account, chat: Jid::tg_user(TG_BOT), from: new.clone(), to: old };
        fixture.model.apply(Msg::Event(other));
        assert_eq!(fixture.model.replying.as_ref().map(|replying| &replying.quote.id), Some(&new));
    }

    #[test]
    fn a_program_is_started_once_and_then_written_to() {
        use zapspace_model::ChatMeta;
        let mut fixture = Telegram::new();
        let weather = Jid::tg_user(7301);
        let flags = ChatFlags::BOT.with(ChatFlags::NOT_STARTED);
        let meta = ChatMeta { name: Some("Clima".to_owned()), flags: Some(flags), ..ChatMeta::new(weather.clone()) };
        fixture.server.set_handle("climaagora", meta);
        fixture.model.start_chat(0, "@climaagora");
        fixture.settle();
        fixture.settle();
        assert_eq!(fixture.model.place().map(|(_, place)| place.1), Some(weather));
        assert_eq!(fixture.model.instead(), Some(Instead::Start));
        assert!(fixture.model.say("/start"));
        fixture.settle();
        assert_eq!(fixture.server.sent().last().map(|sent| sent.text.as_str()), Some("/start"));
        assert_eq!(fixture.model.instead(), None, "the box is back once the program was started");
    }

    #[test]
    fn a_name_that_nobody_uses_is_said_in_the_words_of_the_service() {
        let mut fixture = Telegram::new();
        fixture.model.start_chat(0, "@ninguemaqui");
        fixture.settle();
        assert_eq!(fixture.model.notice.as_deref(), Some("Ninguém usa o nome @ninguemaqui no Telegram."));
    }
}

#[cfg(test)]
mod topics_tests {
    use super::*;
    use zapspace_model::MessageKind;

    fn row(jid: Jid, name: &str, last: i64, unread: u32, flags: ChatFlags) -> ChatRow {
        let chat = Chat {
            jid,
            name: Some(name.to_owned()),
            is_group: true,
            last_timestamp: Timestamp::from_secs(last),
            last_kind: MessageKind::Text,
            last_text: Some(format!("em {name}")),
            last_from_me: false,
            unread,
            pinned: false,
            archived: false,
            muted_until: None,
            phone: None,
            flags,
        };
        ChatRow::new(chat, &Clock::utc(), Timestamp::from_secs(1_700_100_000))
    }

    #[test]
    fn a_group_with_topics_stands_for_them_in_the_list() {
        let mut rows = vec![
            row(Jid::tg_user(5), "Ana", 1_700_000_500, 1, ChatFlags::NONE),
            row(Jid::tg_super(50), "Comunidade", 1_700_000_000, 0, ChatFlags::FORUM),
            row(Jid::tg_topic(50, 1), "General", 1_700_000_100, 2, ChatFlags::NONE),
            row(Jid::tg_topic(50, 40), "Vendas", 1_700_000_900, 3, ChatFlags::NONE),
        ];
        gather_topics(&mut rows, &Clock::utc(), Timestamp::from_secs(1_700_100_000));
        // As new as its newest topic, so it goes before Ana.
        assert_eq!(rows[0].chat.jid, Jid::tg_super(50));
        let group = &rows[0];
        assert_eq!(group.chat.unread, 5);
        assert_eq!(group.chat.last_timestamp, Timestamp::from_secs(1_700_000_900));
        assert_eq!(group.preview, "Vendas: em Vendas");
    }
}
