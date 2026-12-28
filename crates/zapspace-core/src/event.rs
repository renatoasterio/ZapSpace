use std::path::PathBuf;

use zapspace_model::{AccountId, AccountProfile, FetchError, Jid, LinkState, MediaPart, MessageId, Unread};

/// What the engine tells the UI.
///
/// Events carry identifiers, never message text: the UI re-reads what changed
/// from the archive. That keeps the broadcast channel small and means a lagging
/// UI loses nothing but timeliness. If a receiver does lag
/// (`RecvError::Lagged`), it must treat that as "anything may have changed" and
/// reload what it is showing.
#[derive(Clone, Debug)]
pub enum Event {
    AccountAdded(AccountProfile),
    AccountRemoved(AccountId),
    /// The label, colour, phone number or name of an account changed.
    ProfileChanged(AccountProfile),
    /// The connection of an account moved to a new state. This includes the QR
    /// code or pairing code the user has to act on.
    LinkChanged {
        account: AccountId,
        state: LinkState,
    },
    /// Entries of the chat list changed (new message, name, pin, unread…).
    ChatsChanged {
        account: AccountId,
        chats: Vec<Jid>,
    },
    /// Messages of one chat were added or changed (including delivery marks).
    MessagesChanged {
        account: AccountId,
        chat: Jid,
    },
    /// Unread totals of an account changed.
    UnreadChanged {
        account: AccountId,
        unread: Unread,
    },
    /// A message from someone else deserves an alert: it is new, the chat is
    /// not muted or archived, and the user is not already looking at it.
    Notify {
        account: AccountId,
        chat: Jid,
        message: MessageId,
    },
    /// A voice note or an audio from someone else arrived, with no words of its own, on an
    /// account set to have them written down ([`crate::Workspace::set_transcribe`]). It is
    /// told of whatever the chat is: muted, archived or on screen. What the phone handed
    /// over as history is not.
    SoundArrived {
        account: AccountId,
        chat: Jid,
        message: MessageId,
    },
    /// How far the first history sync is, 0 to 100.
    HistoryProgress {
        account: AccountId,
        percent: u8,
    },
    /// How much of an attachment being sent has gone up, 0 to 100. Nothing is stored: it is
    /// only worth showing while the message waits.
    SendProgress {
        account: AccountId,
        chat: Jid,
        message: MessageId,
        percent: u8,
    },
    /// The service refused a message, for a reason the user can do something about. The
    /// message is marked failed as any other that did not go.
    SendRefused {
        account: AccountId,
        chat: Jid,
        message: MessageId,
        reason: zapspace_wa::SendRefusal,
    },
    /// A message could not be sent on to other chats: the account is away, or the
    /// message is of a kind that does not go on (taken back, or an attachment of which
    /// nothing but the notice was kept).
    ForwardRefused {
        account: AccountId,
    },
    /// Editing or taking back a message did not go through: it is as it was.
    ChangeRefused {
        account: AccountId,
        chat: Jid,
        message: MessageId,
    },
    /// Names or phone numbers of people became known: chat titles and the names next
    /// to messages may read differently now.
    /// What came of [`crate::AccountHandle::start_chat`]: the chat to open, `None` when the
    /// number is not on WhatsApp, or an error when the server could not be asked (the
    /// account is offline, or it did not answer).
    NumberFound {
        account: AccountId,
        phone: String,
        chat: Result<Option<Jid>, ()>,
    },
    /// What the account sells (see [`crate::AccountHandle::ask_catalog`]), or why it could
    /// not be read.
    Catalog {
        account: AccountId,
        catalog: Result<Vec<zapspace_wa::CatalogItem>, zapspace_wa::CatalogRefusal>,
    },
    /// What the account is set to on WhatsApp (see [`crate::AccountHandle::ask_settings`]), or
    /// `None` when the server could not be asked (the account is offline).
    Settings {
        account: AccountId,
        settings: Option<zapspace_wa::AccountSettings>,
    },
    /// The server did not take a change of [`crate::AccountHandle::change_setting`]: nothing changed.
    SettingNotChanged {
        account: AccountId,
    },
    /// What came of [`crate::AccountHandle::ask_group_members`], or of a change to the
    /// group that was taken: who is in the group and what it says about itself, or `None`
    /// when the server could not be asked.
    GroupMembers {
        account: AccountId,
        chat: Jid,
        group: Option<zapspace_wa::GroupInfo>,
    },
    /// The communities the account has groups in are not what they were:
    /// [`crate::AccountHandle::communities`] has them.
    CommunitiesChanged {
        account: AccountId,
    },
    /// The service did not take a change of [`crate::AccountHandle::change_group`]: the
    /// group is as it was.
    GroupNotChanged {
        account: AccountId,
        chat: Jid,
        reason: zapspace_wa::GroupRefusal,
    },
    /// What came of [`crate::AccountHandle::ask_status_reach`]: who would see a status
    /// published now, or `None` when it could not be asked (the account is offline).
    StatusReach {
        account: AccountId,
        reach: Option<crate::StatusReach>,
    },
    /// Somebody is calling the account, or a call stopped ringing. Calls are answered on
    /// the phone: here they are shown, and may be refused.
    Call {
        account: AccountId,
        call: zapspace_wa::CallNotice,
    },
    /// Who is in a call of several people answered or placed here, whenever that changes.
    CallPeople {
        account: AccountId,
        /// The call's id, as [`Event::Call`] tells it.
        id: String,
        people: Vec<zapspace_wa::CallPerson>,
    },
    /// The account's folders changed, here or on another device.
    FoldersChanged {
        account: AccountId,
    },
    /// A folder could not be changed: the account is offline, or the service did not take it.
    FolderRefused {
        account: AccountId,
    },
    /// A chat could not be pinned or muted: the account is offline, or the server did
    /// not take it.
    ChatRefused {
        account: AccountId,
        chat: Jid,
    },
    /// A chat could not be deleted: the account is offline, or the server did not take
    /// it. Nothing was deleted here either.
    ChatNotDeleted {
        account: AccountId,
        chat: Jid,
    },
    /// A group was closed as asked: the account left it and the chat is gone from here.
    /// `closed` says whether everybody else was taken out first (only an admin may);
    /// `everywhere`, whether the chat went from the account's other devices too.
    GroupEnded {
        account: AccountId,
        chat: Jid,
        closed: bool,
        everywhere: bool,
    },
    /// A group could not be left: the account is offline, or the server did not take
    /// it. The chat was kept here.
    GroupNotEnded {
        account: AccountId,
        chat: Jid,
    },
    ContactsChanged {
        account: AccountId,
    },
    /// The history of calls kept in the archive changed: calls came from the service, or
    /// one heard here ended. Read it again with `Archive::calls`.
    CallsChanged {
        account: AccountId,
    },
    /// The sticker library of the workspace is not what it was: a favourite of the phone
    /// of some account came in, or left. Read it again with `StickerVault::list`.
    StickersChanged,
    /// The archive has a new answer about the picture of a person or a group: a
    /// picture, none, or one that is due for another look.
    AvatarChanged {
        account: AccountId,
        jid: Jid,
    },
    /// The answer to [`AccountHandle::fetch_media`](crate::AccountHandle::fetch_media):
    /// where the file of a message is now, or why it could not be brought.
    MediaFetched {
        account: AccountId,
        chat: Jid,
        message: MessageId,
        part: MediaPart,
        outcome: Result<PathBuf, FetchError>,
    },
    /// Something failed that the user may want to know about. Never carries
    /// message content.
    Problem {
        account: AccountId,
        problem: Problem,
    },
    /// The service gave a message sent from here an id of its own: it is known by
    /// `to` from now on. [`Event::MessagesChanged`] comes with it.
    MessageRenamed {
        account: AccountId,
        chat: Jid,
        from: MessageId,
        to: MessageId,
    },
    /// Somebody is writing in a chat, right now: `who` in a group, with the name they
    /// go by when it is known. It holds for a few seconds, or until their message comes.
    Typing {
        account: AccountId,
        chat: Jid,
        who: Option<Jid>,
        name: Option<String>,
    },
    /// What came of [`crate::AccountHandle::load_older`]: whether the service may have
    /// more from before what is kept now, or `Err` when it could not be asked. The
    /// messages are in the archive by now.
    OlderLoaded {
        account: AccountId,
        chat: Jid,
        more: Result<bool, ()>,
    },
    /// What came of [`crate::AccountHandle::join`].
    Joined {
        account: AccountId,
        chat: Jid,
        joined: bool,
    },
    /// What a program answered to a button, or `Err` when it could not be pressed.
    ButtonAnswered {
        account: AccountId,
        chat: Jid,
        message: MessageId,
        answer: Result<zapspace_wa::ButtonAnswer, ()>,
    },
    /// What the service makes of the address in a text being written
    /// ([`crate::AccountHandle::ask_link_page`]); `None` when it makes nothing of it, or
    /// could not be asked.
    LinkPage {
        account: AccountId,
        serial: u64,
        page: Option<zapspace_model::LinkPreview>,
    },
    /// The commands a program takes; `None` when it could not be asked.
    BotCommands {
        account: AccountId,
        chat: Jid,
        commands: Option<Vec<zapspace_wa::BotCommand>>,
    },
    /// The sponsored messages to show in a channel now; none when there are none, or
    /// when the service could not be asked.
    Sponsored {
        account: AccountId,
        chat: Jid,
        posts: Vec<zapspace_wa::Sponsored>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Writing to or reading from the archive failed (disk full, damaged file).
    Storage,
    /// The account's engine task crashed and was not restarted.
    Internal,
}

/// What the user is looking at, which decides who is "online", what is
/// marked as read and what is worth a notification.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    pub account: Option<AccountId>,
    pub chat: Option<Jid>,
    /// Whether the window is in front and the user is active.
    pub window_active: bool,
}

impl Focus {
    /// Whether the user can see `chat` of `account` right now.
    pub fn is_viewing(&self, account: AccountId, chat: &Jid) -> bool {
        self.window_active && self.account == Some(account) && self.chat.as_ref() == Some(chat)
    }

    /// Whether `account` is the one on screen.
    pub fn is_foreground(&self, account: AccountId) -> bool {
        self.window_active && self.account == Some(account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewing_needs_the_window_the_account_and_the_chat() {
        let (a, b) = (AccountId::from_u128(1), AccountId::from_u128(2));
        let chat = Jid::new("1@s.whatsapp.net");
        let focus = Focus { account: Some(a), chat: Some(chat.clone()), window_active: true };
        assert!(focus.is_viewing(a, &chat));
        assert!(!focus.is_viewing(b, &chat));
        assert!(!focus.is_viewing(a, &Jid::new("2@s.whatsapp.net")));
        assert!(!Focus { window_active: false, ..focus.clone() }.is_viewing(a, &chat));
        assert!(focus.is_foreground(a) && !focus.is_foreground(b));
        assert!(!Focus::default().is_foreground(a));
    }
}
