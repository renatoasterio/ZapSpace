//! The account's folders: read from the service whole, and changed one at a time.
//!
//! The service sends a folder back with the peers it holds, each with what it takes to
//! name it again. A change is made on the folder as it came, kept in the session's
//! state, so that the peers nobody touched go back as they were.

use grammers_client::{InvocationError, tl};
use zapspace_model::{Folder, FolderRules, Jid};
use zapspace_wa::Event;

use crate::peers::Known as _;
use crate::session::Ctx;
use crate::wire::Wire;

/// The first number the service lets a folder of the account have.
const FIRST_ID: i32 = 2;

/// Reads every folder of the account and tells them.
pub async fn read<W: Wire>(ctx: &Ctx<W>) -> Result<(), InvocationError> {
    let tl::enums::messages::DialogFilters::Filters(answer) =
        ctx.wire.invoke(&tl::functions::messages::GetDialogFilters {}).await?;
    let kept: Vec<tl::types::DialogFilter> = answer.filters.into_iter().filter_map(plain).collect();
    let folders = kept.iter().map(|filter| folder(ctx, filter)).collect();
    ctx.state().folders = kept;
    ctx.tell(Event::Folders(folders)).await;
    Ok(())
}

/// Makes a folder called `name` with `chat` in it, or renames the folder `id`.
pub async fn save<W: Wire>(ctx: &Ctx<W>, id: Option<&str>, name: &str, chat: Option<&Jid>) -> bool {
    let filter = match id {
        Some(id) => {
            let Some(mut filter) = kept(ctx, id) else { return false };
            filter.title = title(name);
            filter
        }
        None => {
            // The service keeps no folder with nothing in it.
            let Some(peer) = chat.and_then(|chat| ctx.peer(chat)) else { return false };
            let taken: Vec<i32> = ctx.state().folders.iter().map(|filter| filter.id).collect();
            let Some(id) = (FIRST_ID..=255).find(|id| !taken.contains(id)) else { return false };
            empty(id, name, peer)
        }
    };
    put(ctx, filter).await
}

/// Deletes the folder `id`. Its chats stay where they are.
pub async fn delete<W: Wire>(ctx: &Ctx<W>, id: &str) -> bool {
    let Ok(id) = id.parse() else { return false };
    let request = tl::functions::messages::UpdateDialogFilter { id, filter: None };
    ctx.wire.invoke(&request).await.is_ok() && read(ctx).await.is_ok()
}

/// Puts `chat` in the folder `id`, or takes it out. Out of a folder that takes its kind
/// whole, it is kept out by name.
pub async fn chat<W: Wire>(ctx: &Ctx<W>, id: &str, chat: &Jid, inside: bool) -> bool {
    let Some(mut filter) = kept(ctx, id) else { return false };
    let Some(peer) = ctx.peer(chat) else { return false };
    let this = |held: &tl::enums::InputPeer| jid_of(ctx, held).as_ref() == Some(chat);
    filter.include_peers.retain(|held| !this(held));
    filter.exclude_peers.retain(|held| !this(held));
    if inside {
        filter.include_peers.push(peer);
    } else {
        filter.pinned_peers.retain(|held| !this(held));
        if rules(&filter) != FolderRules::NONE {
            filter.exclude_peers.push(peer);
        }
    }
    put(ctx, filter).await
}

/// Sends a folder as it is to be, and reads them all again.
async fn put<W: Wire>(ctx: &Ctx<W>, filter: tl::types::DialogFilter) -> bool {
    let request = tl::functions::messages::UpdateDialogFilter {
        id: filter.id,
        filter: Some(tl::enums::DialogFilter::Filter(filter)),
    };
    ctx.wire.invoke(&request).await.is_ok() && read(ctx).await.is_ok()
}

/// A folder as it last came, by its number.
fn kept<W: Wire>(ctx: &Ctx<W>, id: &str) -> Option<tl::types::DialogFilter> {
    let id: i32 = id.parse().ok()?;
    ctx.state().folders.iter().find(|filter| filter.id == id).cloned()
}

/// A folder made by hand, as the service gives it. The one with every chat is none of
/// the account's; one shared by a link is told as the same thing.
fn plain(filter: tl::enums::DialogFilter) -> Option<tl::types::DialogFilter> {
    match filter {
        tl::enums::DialogFilter::Filter(filter) => Some(filter),
        tl::enums::DialogFilter::Chatlist(shared) => Some(tl::types::DialogFilter {
            contacts: false,
            non_contacts: false,
            groups: false,
            broadcasts: false,
            bots: false,
            exclude_muted: false,
            exclude_read: false,
            exclude_archived: false,
            title_noanimate: shared.title_noanimate,
            id: shared.id,
            title: shared.title,
            emoticon: shared.emoticon,
            color: shared.color,
            pinned_peers: shared.pinned_peers,
            include_peers: shared.include_peers,
            exclude_peers: Vec::new(),
        }),
        tl::enums::DialogFilter::Default => None,
    }
}

/// A new folder with one chat in it.
fn empty(id: i32, name: &str, peer: tl::enums::InputPeer) -> tl::types::DialogFilter {
    tl::types::DialogFilter {
        contacts: false,
        non_contacts: false,
        groups: false,
        broadcasts: false,
        bots: false,
        exclude_muted: false,
        exclude_read: false,
        exclude_archived: false,
        title_noanimate: false,
        id,
        title: title(name),
        emoticon: None,
        color: None,
        pinned_peers: Vec::new(),
        include_peers: vec![peer],
        exclude_peers: Vec::new(),
    }
}

fn title(name: &str) -> tl::enums::TextWithEntities {
    tl::enums::TextWithEntities::Entities(tl::types::TextWithEntities { text: name.to_owned(), entities: Vec::new() })
}

/// A folder as the program knows it.
fn folder<W: Wire>(ctx: &Ctx<W>, filter: &tl::types::DialogFilter) -> Folder {
    let tl::enums::TextWithEntities::Entities(title) = &filter.title;
    let mut folder = Folder::new(filter.id.to_string(), title.text.trim());
    let jids = |peers: &[tl::enums::InputPeer]| peers.iter().filter_map(|peer| jid_of(ctx, peer)).collect::<Vec<_>>();
    folder.chats = jids(&filter.pinned_peers);
    for chat in jids(&filter.include_peers) {
        if !folder.chats.contains(&chat) {
            folder.chats.push(chat);
        }
    }
    folder.left_out = jids(&filter.exclude_peers);
    folder.rules = rules(filter);
    folder
}

fn rules(filter: &tl::types::DialogFilter) -> FolderRules {
    FolderRules::NONE
        .set(FolderRules::CONTACTS, filter.contacts)
        .set(FolderRules::NON_CONTACTS, filter.non_contacts)
        .set(FolderRules::GROUPS, filter.groups)
        .set(FolderRules::CHANNELS, filter.broadcasts)
        .set(FolderRules::BOTS, filter.bots)
        .set(FolderRules::NO_MUTED, filter.exclude_muted)
        .set(FolderRules::NO_READ, filter.exclude_read)
        .set(FolderRules::NO_ARCHIVED, filter.exclude_archived)
}

/// The chat a peer of a folder names.
fn jid_of<W: Wire>(ctx: &Ctx<W>, peer: &tl::enums::InputPeer) -> Option<Jid> {
    match peer {
        tl::enums::InputPeer::User(user) => Some(Jid::tg_user(user.user_id)),
        tl::enums::InputPeer::UserFromMessage(user) => Some(Jid::tg_user(user.user_id)),
        tl::enums::InputPeer::Chat(chat) => Some(Jid::tg_chat(chat.chat_id)),
        tl::enums::InputPeer::Channel(channel) => Some(channel_jid(ctx, channel.channel_id)),
        tl::enums::InputPeer::ChannelFromMessage(channel) => Some(channel_jid(ctx, channel.channel_id)),
        tl::enums::InputPeer::PeerSelf => Some(Jid::tg_user(ctx.me)),
        tl::enums::InputPeer::Empty => None,
    }
}

fn channel_jid<W: Wire>(ctx: &Ctx<W>, id: i64) -> Jid {
    if ctx.store.broadcast(id) == Some(true) { Jid::tg_channel(id) } else { Jid::tg_super(id) }
}
