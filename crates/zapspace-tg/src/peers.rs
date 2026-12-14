//! Who is who: Telegram's users, groups and channels as the addresses the rest of
//! the program knows them by, and back.
//!
//! An address says what the thing is (`user.tg`, `chat.tg`, `super.tg`,
//! `channel.tg`) and carries its id. What Telegram asks for besides the id, the
//! access hash, never leaves the session store.

use std::collections::HashMap;

use grammers_client::session::types::{ChannelKind, PeerAuth, PeerInfo};
use grammers_client::tl;
use zapspace_model::{ChatFlags, ChatMeta, ContactInfo, Jid};

/// What is remembered of peers seen before: enough to address them again.
pub trait Known: Send + Sync {
    /// The access hash of a peer, by the id it has in a list of dialogs (a user's own
    /// id, a group's negated, a channel's under `-100…`).
    fn hash(&self, dialog_id: i64) -> Option<i64>;
    /// Whether a channel is one where few write and many read; `false` for a
    /// supergroup, `None` when it was never seen.
    fn broadcast(&self, channel_id: i64) -> Option<bool>;
    /// Whether a user is a program.
    fn bot(&self, user_id: i64) -> Option<bool>;
    /// Whether a big group sorts its messages into topics, as it was last seen.
    fn forum(&self, channel_id: i64) -> bool;
}

/// The id a channel or supergroup has in a list of dialogs.
pub fn channel_dialog_id(id: i64) -> i64 {
    -(1_000_000_000_000 + id)
}

/// The id an address has in a list of dialogs.
pub fn dialog_id(jid: &Jid) -> Option<i64> {
    let id = jid.tg_id()?;
    match jid.server() {
        Jid::TG_USER => Some(id),
        Jid::TG_CHAT => Some(-id),
        Jid::TG_SUPER | Jid::TG_CHANNEL | Jid::TG_TOPIC => Some(channel_dialog_id(id)),
        _ => None,
    }
}

/// Where a message of a chat goes: a big group that sorts its messages into topics
/// keeps each under its topic, and what is under none is in the first, "General".
pub fn place(chat: Jid, topic: Option<i32>, book: &Book<'_>) -> Jid {
    match chat.tg_id() {
        Some(id) if chat.server() == Jid::TG_SUPER && book.forum(id) => Jid::tg_topic(id, topic.unwrap_or(GENERAL)),
        _ => chat,
    }
}

/// The number of the topic every group with topics has, where what is under no other goes.
pub const GENERAL: i32 = 1;

/// Whose picture it is, the id of their dialog, and the picture's id with where it
/// is kept; `None` for somebody who has none.
pub type Picture = (Jid, i64, Option<(i64, i32)>);

/// The users and chats that came with an answer, and what was known before it.
pub struct Book<'a> {
    users: HashMap<i64, &'a tl::types::User>,
    chats: HashMap<i64, &'a tl::enums::Chat>,
    known: &'a dyn Known,
    /// The account's own id.
    pub me: i64,
}

impl<'a> Book<'a> {
    pub fn new(users: &'a [tl::enums::User], chats: &'a [tl::enums::Chat], known: &'a dyn Known, me: i64) -> Self {
        let users = users
            .iter()
            .filter_map(|user| match user {
                tl::enums::User::User(user) => Some((user.id, user)),
                tl::enums::User::Empty(_) => None,
            })
            .collect();
        let chats = chats.iter().filter_map(|chat| Some((chat_id(chat)?, chat))).collect();
        Self { users, chats, known, me }
    }

    pub fn user(&self, id: i64) -> Option<&'a tl::types::User> {
        self.users.get(&id).copied()
    }

    /// The address of a channel or supergroup, when it is known which of the two it is.
    pub fn channel(&self, id: i64) -> Option<Jid> {
        let broadcast = match self.chats.get(&id) {
            Some(tl::enums::Chat::Channel(channel)) => Some(channel.broadcast && !channel.megagroup),
            Some(tl::enums::Chat::ChannelForbidden(channel)) => Some(channel.broadcast && !channel.megagroup),
            _ => None,
        };
        match broadcast.or_else(|| self.known.broadcast(id))? {
            true => Some(Jid::tg_channel(id)),
            false => Some(Jid::tg_super(id)),
        }
    }

    pub fn jid(&self, peer: &tl::enums::Peer) -> Option<Jid> {
        match peer {
            tl::enums::Peer::User(user) => Some(Jid::tg_user(user.user_id)),
            tl::enums::Peer::Chat(chat) => Some(Jid::tg_chat(chat.chat_id)),
            tl::enums::Peer::Channel(channel) => self.channel(channel.channel_id),
        }
    }

    /// What somebody or something is called, when this answer says so.
    pub fn name(&self, peer: &tl::enums::Peer) -> Option<String> {
        match peer {
            tl::enums::Peer::User(user) => self.user(user.user_id).and_then(user_name),
            tl::enums::Peer::Chat(chat) => self.chats.get(&chat.chat_id).and_then(|chat| chat_title(chat)),
            tl::enums::Peer::Channel(channel) => self.chats.get(&channel.channel_id).and_then(|chat| chat_title(chat)),
        }
    }

    /// Whether a big group sorts its messages into topics.
    pub fn forum(&self, channel_id: i64) -> bool {
        match self.chats.get(&channel_id) {
            Some(tl::enums::Chat::Channel(channel)) if !channel.min => channel.forum,
            _ => self.known.forum(channel_id),
        }
    }

    /// The big groups of this answer and whether each sorts its messages into topics.
    pub fn forums(&self) -> Vec<(i64, bool)> {
        self.chats
            .values()
            .filter_map(|chat| match chat {
                tl::enums::Chat::Channel(channel) if !channel.min && channel.megagroup => {
                    Some((channel.id, channel.forum))
                }
                _ => None,
            })
            .collect()
    }

    pub fn is_bot(&self, user_id: i64) -> bool {
        self.user(user_id).map(|user| user.bot).or_else(|| self.known.bot(user_id)).unwrap_or(false)
    }

    /// Every chat of this answer as the list of chats is to know it: its name and
    /// what kind of thing it is. A person's name is told as a contact, not here.
    pub fn chat_metas(&self) -> Vec<ChatMeta> {
        let mut metas: Vec<ChatMeta> = self.chats.values().filter_map(|chat| chat_meta(chat)).collect();
        metas.extend(
            self.users
                .values()
                .filter(|user| user.bot && !user.min)
                .map(|user| ChatMeta { flags: Some(ChatFlags::BOT), ..ChatMeta::new(Jid::tg_user(user.id)) }),
        );
        metas
    }

    /// Every person of this answer, as the list of contacts is to know them.
    pub fn contacts(&self) -> Vec<ContactInfo> {
        self.users.values().filter(|user| !user.min).map(|user| contact(user)).filter(|c| !c.says_nothing()).collect()
    }

    /// What the session store is to remember of this answer.
    pub fn infos(&self) -> Vec<PeerInfo> {
        let users = self.users.values().map(|user| PeerInfo::User {
            id: user.id,
            auth: user.access_hash.filter(|_| !user.min).map(PeerAuth::from_hash),
            bot: Some(user.bot),
            is_self: Some(user.is_self),
        });
        let chats = self.chats.values().filter_map(|chat| match chat {
            tl::enums::Chat::Chat(chat) => Some(PeerInfo::Chat { id: chat.id }),
            tl::enums::Chat::Forbidden(chat) => Some(PeerInfo::Chat { id: chat.id }),
            tl::enums::Chat::Channel(channel) => Some(PeerInfo::Channel {
                id: channel.id,
                auth: channel.access_hash.filter(|_| !channel.min).map(PeerAuth::from_hash),
                kind: Some(if channel.gigagroup {
                    ChannelKind::Gigagroup
                } else if channel.megagroup {
                    ChannelKind::Megagroup
                } else {
                    ChannelKind::Broadcast
                }),
            }),
            tl::enums::Chat::ChannelForbidden(channel) => Some(PeerInfo::Channel {
                id: channel.id,
                auth: Some(PeerAuth::from_hash(channel.access_hash)),
                kind: Some(if channel.megagroup { ChannelKind::Megagroup } else { ChannelKind::Broadcast }),
            }),
            _ => None,
        });
        users.chain(chats).collect()
    }

    /// The picture each peer of this answer has, by the id it has in a list of
    /// dialogs: the picture's id and the datacenter that holds it, or `None` for a
    /// peer that has none. Peers told only in part say nothing of their picture.
    pub fn pictures(&self) -> Vec<Picture> {
        let users = self.users.values().filter(|user| !user.min).map(|user| {
            let photo = match &user.photo {
                Some(tl::enums::UserProfilePhoto::Photo(photo)) => Some((photo.photo_id, photo.dc_id)),
                _ => None,
            };
            (Jid::tg_user(user.id), user.id, photo)
        });
        let chats = self.chats.values().filter_map(|chat| {
            let (jid, id, photo) = match chat {
                tl::enums::Chat::Chat(chat) => (Jid::tg_chat(chat.id), -chat.id, &chat.photo),
                tl::enums::Chat::Channel(channel) if !channel.min => {
                    (self.channel(channel.id)?, channel_dialog_id(channel.id), &channel.photo)
                }
                _ => return None,
            };
            let photo = match photo {
                tl::enums::ChatPhoto::Photo(photo) => Some((photo.photo_id, photo.dc_id)),
                tl::enums::ChatPhoto::Empty => None,
            };
            Some((jid, id, photo))
        });
        users.chain(chats).collect()
    }
}

fn chat_id(chat: &tl::enums::Chat) -> Option<i64> {
    match chat {
        tl::enums::Chat::Chat(chat) => Some(chat.id),
        tl::enums::Chat::Forbidden(chat) => Some(chat.id),
        tl::enums::Chat::Channel(channel) => Some(channel.id),
        tl::enums::Chat::ChannelForbidden(channel) => Some(channel.id),
        _ => None,
    }
}

fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn chat_title(chat: &tl::enums::Chat) -> Option<String> {
    match chat {
        tl::enums::Chat::Chat(chat) => non_empty(&chat.title),
        tl::enums::Chat::Forbidden(chat) => non_empty(&chat.title),
        tl::enums::Chat::Channel(channel) => non_empty(&channel.title),
        tl::enums::Chat::ChannelForbidden(channel) => non_empty(&channel.title),
        _ => None,
    }
}

/// The name a person goes by: what they chose, or what the account saved them as.
pub fn user_name(user: &tl::types::User) -> Option<String> {
    if user.deleted {
        return Some("Conta excluída".to_owned());
    }
    let first = user.first_name.as_deref().unwrap_or_default().trim();
    let last = user.last_name.as_deref().unwrap_or_default().trim();
    non_empty(&format!("{first} {last}")).or_else(|| user.username.as_deref().and_then(non_empty))
}

fn contact(user: &tl::types::User) -> ContactInfo {
    let name = user_name(user);
    // For somebody in the address book, the names Telegram tells are the ones saved there.
    let (saved, chosen) = if user.contact { (name, None) } else { (None, name) };
    ContactInfo {
        jid: Jid::tg_user(user.id),
        name: saved,
        push_name: chosen,
        phone: user.phone.as_deref().and_then(non_empty),
    }
}

/// A group or a channel as the list of chats is to know it.
fn chat_meta(chat: &tl::enums::Chat) -> Option<ChatMeta> {
    let (jid, flags) = match chat {
        tl::enums::Chat::Chat(chat) => {
            let gone = chat.left || chat.deactivated;
            (Jid::tg_chat(chat.id), if gone { ChatFlags::READ_ONLY } else { ChatFlags::NONE })
        }
        tl::enums::Chat::Forbidden(chat) => (Jid::tg_chat(chat.id), ChatFlags::READ_ONLY),
        // Told only in part: not enough to say what the account may do there.
        tl::enums::Chat::Channel(channel) if channel.min => return None,
        tl::enums::Chat::Channel(channel) => {
            let broadcast = channel.broadcast && !channel.megagroup;
            let runs_it = channel.creator || channel.admin_rights.is_some();
            let may_post = match &channel.admin_rights {
                _ if channel.creator => true,
                Some(tl::enums::ChatAdminRights::Rights(rights)) => !broadcast || rights.post_messages,
                None => false,
            };
            let silenced = |rights: &Option<tl::enums::ChatBannedRights>| matches!(rights, Some(tl::enums::ChatBannedRights::Rights(rights)) if rights.send_messages);
            let muted_here = !runs_it && (silenced(&channel.banned_rights) || silenced(&channel.default_banned_rights));
            let flags = ChatFlags::NONE
                .set(ChatFlags::READ_ONLY, if broadcast { !may_post } else { muted_here })
                .set(ChatFlags::FORUM, channel.forum)
                .set(ChatFlags::NOT_JOINED, channel.left);
            (if broadcast { Jid::tg_channel(channel.id) } else { Jid::tg_super(channel.id) }, flags)
        }
        tl::enums::Chat::ChannelForbidden(channel) => {
            let broadcast = channel.broadcast && !channel.megagroup;
            (if broadcast { Jid::tg_channel(channel.id) } else { Jid::tg_super(channel.id) }, ChatFlags::READ_ONLY)
        }
        _ => return None,
    };
    Some(ChatMeta { name: chat_title(chat), flags: Some(flags), ..ChatMeta::new(jid) })
}

/// The address of a chat as Telegram wants it in a request. `None` when the account
/// never saw it, and so cannot name it.
pub fn input_peer(known: &dyn Known, jid: &Jid) -> Option<tl::enums::InputPeer> {
    let id = jid.tg_id()?;
    Some(match jid.server() {
        Jid::TG_USER => tl::types::InputPeerUser { user_id: id, access_hash: known.hash(id)? }.into(),
        Jid::TG_CHAT => tl::types::InputPeerChat { chat_id: id }.into(),
        Jid::TG_SUPER | Jid::TG_CHANNEL | Jid::TG_TOPIC => {
            tl::types::InputPeerChannel { channel_id: id, access_hash: known.hash(channel_dialog_id(id))? }.into()
        }
        _ => return None,
    })
}

pub fn input_channel(known: &dyn Known, jid: &Jid) -> Option<tl::enums::InputChannel> {
    let id = jid.tg_id().filter(|_| matches!(jid.server(), Jid::TG_SUPER | Jid::TG_CHANNEL | Jid::TG_TOPIC))?;
    Some(tl::types::InputChannel { channel_id: id, access_hash: known.hash(channel_dialog_id(id))? }.into())
}

pub fn input_user(known: &dyn Known, jid: &Jid) -> Option<tl::enums::InputUser> {
    let id = jid.tg_id().filter(|_| jid.server() == Jid::TG_USER)?;
    Some(tl::types::InputUser { user_id: id, access_hash: known.hash(id)? }.into())
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// What a test says was seen before.
    #[derive(Default)]
    pub struct Memory {
        pub hashes: HashMap<i64, i64>,
        pub broadcasts: HashMap<i64, bool>,
        pub bots: HashMap<i64, bool>,
        pub forums: std::collections::HashSet<i64>,
    }

    impl Known for Memory {
        fn hash(&self, dialog_id: i64) -> Option<i64> {
            self.hashes.get(&dialog_id).copied()
        }

        fn broadcast(&self, channel_id: i64) -> Option<bool> {
            self.broadcasts.get(&channel_id).copied()
        }

        fn bot(&self, user_id: i64) -> Option<bool> {
            self.bots.get(&user_id).copied()
        }

        fn forum(&self, channel_id: i64) -> bool {
            self.forums.contains(&channel_id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Memory;
    use super::*;
    use crate::fixtures;

    const ME: i64 = 1;

    fn rights(post_messages: bool) -> tl::enums::ChatAdminRights {
        tl::types::ChatAdminRights {
            change_info: false,
            post_messages,
            edit_messages: false,
            delete_messages: false,
            ban_users: false,
            invite_users: false,
            pin_messages: false,
            add_admins: false,
            anonymous: false,
            manage_call: false,
            other: false,
            manage_topics: false,
            post_stories: false,
            edit_stories: false,
            delete_stories: false,
            manage_direct_messages: false,
            manage_ranks: false,
            manage_linked_peers: false,
            manage_welcome_messages: false,
        }
        .into()
    }

    fn flags_of(channel: tl::types::Channel) -> (Jid, ChatFlags) {
        let meta = chat_meta(&channel.into()).unwrap();
        (meta.jid, meta.flags.unwrap())
    }

    #[test]
    fn an_address_says_what_the_thing_is_and_goes_back_to_its_dialog_id() {
        assert_eq!(dialog_id(&Jid::tg_user(42)), Some(42));
        assert_eq!(dialog_id(&Jid::tg_chat(42)), Some(-42));
        assert_eq!(dialog_id(&Jid::tg_super(42)), Some(-1_000_000_000_042));
        assert_eq!(dialog_id(&Jid::tg_channel(42)), Some(-1_000_000_000_042));
    }

    #[test]
    fn a_channel_is_told_from_a_group_by_what_the_answer_or_the_memory_says() {
        let chats = [fixtures::channel(10, "Notícias", true).into(), fixtures::channel(11, "Turma", false).into()];
        let mut memory = Memory::default();
        memory.broadcasts.insert(12, true);
        let book = Book::new(&[], &chats, &memory, ME);
        assert_eq!(book.jid(&fixtures::peer_channel(10)), Some(Jid::tg_channel(10)));
        assert_eq!(book.jid(&fixtures::peer_channel(11)), Some(Jid::tg_super(11)));
        // Not in this answer, but seen before.
        assert_eq!(book.jid(&fixtures::peer_channel(12)), Some(Jid::tg_channel(12)));
        // Never seen: nothing says which of the two it is.
        assert_eq!(book.jid(&fixtures::peer_channel(13)), None);
        assert_eq!(book.jid(&fixtures::peer_user(5)), Some(Jid::tg_user(5)));
        assert_eq!(book.jid(&fixtures::peer_chat(6)), Some(Jid::tg_chat(6)));
    }

    #[test]
    fn what_the_account_may_do_in_a_channel_or_a_group_becomes_flags() {
        // A channel somebody else runs is only read.
        assert_eq!(flags_of(fixtures::channel(10, "Notícias", true)), (Jid::tg_channel(10), ChatFlags::READ_ONLY));
        // The account's own, or one where it may post, is written in.
        let own = tl::types::Channel { creator: true, ..fixtures::channel(10, "Meu", true) };
        assert_eq!(flags_of(own).1, ChatFlags::NONE);
        let posts = tl::types::Channel { admin_rights: Some(rights(true)), ..fixtures::channel(10, "Meu", true) };
        assert_eq!(flags_of(posts).1, ChatFlags::NONE);
        let helps = tl::types::Channel { admin_rights: Some(rights(false)), ..fixtures::channel(10, "Meu", true) };
        assert_eq!(flags_of(helps).1, ChatFlags::READ_ONLY);
        // A group is written in, unless its owners closed it; it may have topics, and
        // may be one the account only looks at.
        assert_eq!(flags_of(fixtures::channel(11, "Turma", false)), (Jid::tg_super(11), ChatFlags::NONE));
        let forum = tl::types::Channel { forum: true, left: true, ..fixtures::channel(11, "Turma", false) };
        assert_eq!(flags_of(forum).1, ChatFlags::FORUM.with(ChatFlags::NOT_JOINED));
        let closed = tl::types::ChatBannedRights {
            view_messages: false,
            send_messages: true,
            send_media: false,
            send_stickers: false,
            send_gifs: false,
            send_games: false,
            send_inline: false,
            embed_links: false,
            send_polls: false,
            change_info: false,
            invite_users: false,
            pin_messages: false,
            manage_topics: false,
            send_photos: false,
            send_videos: false,
            send_roundvideos: false,
            send_audios: false,
            send_voices: false,
            send_docs: false,
            send_plain: false,
            edit_rank: false,
            send_reactions: false,
            manage_linked_peers: false,
            until_date: 0,
        };
        let hushed =
            tl::types::Channel { default_banned_rights: Some(closed.into()), ..fixtures::channel(11, "Turma", false) };
        assert_eq!(flags_of(hushed).1, ChatFlags::READ_ONLY);
        // One told only in part says nothing of what may be done there.
        let partial = tl::types::Channel { min: true, ..fixtures::channel(11, "Turma", false) };
        assert!(chat_meta(&partial.into()).is_none());
        let left = tl::types::Chat { left: true, ..fixtures::group(7, "Família") };
        let meta = chat_meta(&left.into()).unwrap();
        assert_eq!(
            (meta.jid, meta.name.as_deref(), meta.flags),
            (Jid::tg_chat(7), Some("Família"), Some(ChatFlags::READ_ONLY))
        );
    }

    #[test]
    fn people_are_told_by_the_name_saved_or_the_one_they_chose() {
        let saved = tl::types::User {
            contact: true,
            last_name: Some("Souza".to_owned()),
            phone: Some("5511988887777".to_owned()),
            ..fixtures::user(5, "Ana")
        };
        let stranger = tl::types::User { username: Some("beto".to_owned()), ..fixtures::user(6, " ") };
        let partial = tl::types::User { min: true, ..fixtures::user(7, "Caio") };
        let bot = tl::types::User { bot: true, ..fixtures::user(8, "Ajudante") };
        let users = [saved.into(), stranger.into(), partial.into(), bot.into()];
        let memory = Memory::default();
        let book = Book::new(&users, &[], &memory, ME);
        let mut contacts = book.contacts();
        contacts.sort_by_key(|contact| contact.jid.tg_id());
        assert_eq!(contacts.len(), 3);
        assert_eq!(contacts[0].name.as_deref(), Some("Ana Souza"));
        assert_eq!((contacts[0].push_name.as_deref(), contacts[0].phone.as_deref()), (None, Some("5511988887777")));
        // No name at all: the one they answer by.
        assert_eq!((contacts[1].name.as_deref(), contacts[1].push_name.as_deref()), (None, Some("beto")));
        // A program is a chat of its own kind.
        let metas = book.chat_metas();
        assert_eq!(metas.len(), 1);
        assert_eq!((metas[0].jid.clone(), metas[0].flags), (Jid::tg_user(8), Some(ChatFlags::BOT)));
        assert!(book.is_bot(8) && !book.is_bot(5));
    }

    #[test]
    fn what_is_kept_of_peers_never_holds_a_hash_that_only_works_in_passing() {
        let partial = tl::types::User { min: true, ..fixtures::user(7, "Caio") };
        let users = [fixtures::me(ME).into(), partial.into()];
        let chats = [fixtures::channel(10, "Notícias", true).into(), fixtures::group(3, "Família").into()];
        let memory = Memory::default();
        let book = Book::new(&users, &chats, &memory, ME);
        let infos = book.infos();
        assert_eq!(infos.len(), 4);
        for info in infos {
            match info {
                PeerInfo::User { id: ME, auth, is_self, .. } => assert!(auth.is_some() && is_self == Some(true)),
                PeerInfo::User { id: 7, auth, .. } => assert!(auth.is_none()),
                PeerInfo::Channel { id: 10, auth, kind } => {
                    assert!(auth.is_some() && kind == Some(ChannelKind::Broadcast));
                }
                PeerInfo::Chat { id: 3 } => {}
                other => panic!("not one of them: {other:?}"),
            }
        }
    }

    #[test]
    fn a_request_names_a_chat_only_when_its_hash_is_known() {
        let mut memory = Memory::default();
        memory.hashes.insert(5, 55);
        memory.hashes.insert(channel_dialog_id(10), 1010);
        assert!(matches!(
            input_peer(&memory, &Jid::tg_user(5)),
            Some(tl::enums::InputPeer::User(user)) if user.access_hash == 55
        ));
        assert!(input_peer(&memory, &Jid::tg_user(6)).is_none());
        assert!(
            matches!(input_peer(&memory, &Jid::tg_chat(3)), Some(tl::enums::InputPeer::Chat(chat)) if chat.chat_id == 3)
        );
        for jid in [Jid::tg_super(10), Jid::tg_channel(10)] {
            assert!(matches!(
                input_peer(&memory, &jid),
                Some(tl::enums::InputPeer::Channel(channel)) if channel.access_hash == 1010
            ));
            assert!(input_channel(&memory, &jid).is_some());
        }
        assert!(input_channel(&memory, &Jid::tg_chat(3)).is_none());
        assert!(input_user(&memory, &Jid::tg_user(5)).is_some());
        assert!(input_user(&memory, &Jid::tg_chat(5)).is_none());
        assert!(input_peer(&memory, &Jid::new("5511999990000@s.whatsapp.net")).is_none());
    }

    #[test]
    fn pictures_are_told_by_their_id_and_where_they_are_kept() {
        let photo = tl::types::UserProfilePhoto {
            has_video: false,
            personal: false,
            photo_id: 900,
            stripped_thumb: None,
            dc_id: 2,
        };
        let with = tl::types::User { photo: Some(photo.into()), ..fixtures::user(5, "Ana") };
        let users = [with.into(), fixtures::user(6, "Beto").into()];
        let memory = Memory::default();
        let book = Book::new(&users, &[], &memory, ME);
        let mut pictures = book.pictures();
        pictures.sort_by_key(|(_, id, _)| *id);
        assert_eq!(pictures, [(Jid::tg_user(5), 5, Some((900, 2))), (Jid::tg_user(6), 6, None)]);
    }
}
