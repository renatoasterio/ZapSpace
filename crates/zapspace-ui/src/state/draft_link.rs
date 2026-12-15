//! The page of the address in a message being written.
//!
//! When the words in the box of a conversation have a web address, the page of the
//! first one is shown over the box, and goes with the message unless the user takes it
//! away. Who makes the page depends on the service: where the service makes one of its
//! own (Telegram) it is asked for the one it would send; where it makes none (WhatsApp)
//! the page is read from the site, by `zapspace_media::fetch_link_preview`, which says
//! what it refuses to ask. Only an address the user wrote is ever looked up: the page of
//! one that came in a message is shown as it came, or not at all.
//!
//! One page is on its way at a time, it waits for the typing to rest, and whatever
//! fails leaves the message as it would be without any of this.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use zapspace_core::AccountHandle;
use zapspace_media::Cancel;
use zapspace_model::{Jid, LinkPreview, MessageId, Quote};

use super::{LinkAsk, Model, PAGE_REST, Page, pretend_page};
use crate::format;

/// The asking for a page of a message is told from that of a status (which counts from
/// nothing, one status at a time) by where its numbers start.
const FIRST_SERIAL: u64 = 1 << 40;
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(FIRST_SERIAL);

/// Whether `serial` numbers the asking for the page of a message, not of a status.
pub(super) fn is_of_a_message(serial: u64) -> bool {
    serial >= FIRST_SERIAL
}

/// What one account knows of the pages of addresses, in what is being written and in
/// what is on screen.
#[derive(Default)]
pub struct Links {
    /// By conversation, for the words in its box.
    drafts: HashMap<Jid, DraftLink>,
    /// The messages whose page came without its picture, and had it asked for.
    asked: HashSet<(Jid, MessageId)>,
}

impl Links {
    /// Sends `text` to `chat` with whatever goes with it: the message it answers and
    /// the page of its address, as the box of that chat has it.
    pub(super) fn send(&mut self, handle: &AccountHandle, chat: &Jid, text: String, quote: Option<Quote>) {
        let (link, bare_link) = self.drafts.remove(chat).map_or((None, false), |link| link.going(&text));
        handle.send_text_linked(chat, text, quote, link, bare_link);
    }
}

/// What is known of the address in the words being written in one conversation.
pub struct DraftLink {
    /// The words the page was last worked out from.
    words: String,
    page: Page,
    /// The address whose page the user chose not to send.
    dropped: Option<String>,
    /// Which asking is the latest: answers to older ones are let go.
    serial: u64,
    /// Stops the asking that is under way.
    cancel: Cancel,
}

impl DraftLink {
    fn new() -> Self {
        Self { words: String::new(), page: Page::None, dropped: None, serial: 0, cancel: Cancel::new() }
    }

    /// Whatever was being asked is of no use any more.
    fn let_go(&mut self) {
        self.cancel.cancel();
        self.cancel = Cancel::new();
        self.serial = 0;
    }

    /// The words changed: the page is that of their first address.
    fn read(&mut self, words: &str) {
        words.clone_into(&mut self.words);
        let shown = first_address(words).filter(|shown| self.dropped.as_deref() != Some(shown));
        if shown == self.page.shown() {
            return;
        }
        let page = match shown {
            Some(shown) => Page::Resting { shown: shown.to_owned(), since: Instant::now() },
            None => Page::None,
        };
        self.let_go();
        self.page = page;
    }

    /// What goes with `text` as it is sent: the page of its address, and whether it goes
    /// without one because the user said so.
    fn going(self, text: &str) -> (Option<LinkPreview>, bool) {
        self.cancel.cancel();
        let first = first_address(text);
        let bare = first.is_some() && first == self.dropped.as_deref();
        match self.page {
            Page::Ready(preview) if first == Some(preview.url.as_str()) => (Some(preview), false),
            _ => (None, bare),
        }
    }
}

/// The first web address in `words`, as it is written there.
fn first_address(words: &str) -> Option<&str> {
    format::links(words).first().and_then(|link| words.get(link.bytes.clone()))
}

/// The address a click on the page of `address` opens: what is written, with the start
/// a browser needs when the words left it out.
pub fn to_open(address: &str) -> String {
    format::links(address).first().map_or_else(|| address.to_owned(), |link| link.url.clone())
}

impl Model {
    /// Looks after the page of the address in the box of the open chat: follows the
    /// words, and asks for the page once the typing has rested. Returns how soon to look
    /// again, while there is something to wait for.
    pub fn tend_draft_link(&mut self) -> Option<Duration> {
        let (index, jid) = self.current_chat().map(|(index, jid)| (index, jid.clone()))?;
        // A message being put right keeps what it went with.
        if self.editing_here() {
            return None;
        }
        let pretend = self.pretend_sound;
        let tab = &mut self.tabs[index];
        let words = tab.drafts.get(&jid).map_or("", String::as_str);
        if words.trim().is_empty() || tab.hushed.contains(&jid) {
            // Nothing is being written: the next message starts with nothing set aside.
            if let Some(link) = tab.links.drafts.remove(&jid) {
                link.cancel.cancel();
            }
            return None;
        }
        let link = tab.links.drafts.entry(jid.clone()).or_insert_with(DraftLink::new);
        if link.words != words {
            link.read(words);
        }
        let Page::Resting { shown, since } = &link.page else {
            return None;
        };
        let rested = since.elapsed();
        if rested < PAGE_REST {
            return Some(PAGE_REST - rested);
        }
        let shown = shown.clone();
        link.serial = NEXT_SERIAL.fetch_add(1, Ordering::Relaxed);
        if pretend {
            // A demonstration and a script ask nothing of the network.
            link.page = Page::Ready(pretend_page(&shown));
            return None;
        }
        let serial = link.serial;
        let asked = if tab.profile.channel.caps().link_pages {
            // The service makes the page, and is the one that reads the site. It is told
            // the address and nothing else of what is being written.
            tab.handle.ask_link_page(to_open(&shown), serial);
            true
        } else {
            match tab.handle.outbox_dir() {
                Ok(work) => {
                    let (address, cancel) = (to_open(&shown), link.cancel.clone());
                    self.link_asks.push(LinkAsk { serial, address, work, cancel });
                    true
                }
                Err(_) => false,
            }
        };
        let tab = &mut self.tabs[index];
        if let Some(link) = tab.links.drafts.get_mut(&jid) {
            link.page = if asked { Page::Fetching { shown } } else { Page::Missing { shown } };
        }
        // One page is on its way at a time: another conversation's waits its turn, and is
        // asked for again when the user is back in it.
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            for (chat, other) in &mut tab.links.drafts {
                if (at, chat) != (index, &jid)
                    && let Page::Fetching { shown } = &other.page
                {
                    let shown = shown.clone();
                    other.let_go();
                    other.page = Page::Resting { shown, since: Instant::now() };
                }
            }
        }
        None
    }

    /// Takes the typing in the open chat to have rested long enough.
    #[cfg(test)]
    pub(super) fn rest_draft_link(&mut self) {
        let (index, jid) = self.current_chat().map(|(index, jid)| (index, jid.clone())).unwrap();
        if let Some(Page::Resting { since, .. }) =
            self.tabs[index].links.drafts.get_mut(&jid).map(|link| &mut link.page)
        {
            *since -= PAGE_REST;
        }
    }

    /// The page that goes with what is written in the open chat, once it is here, and
    /// the number of the asking that brought it (another page has another number).
    pub fn draft_page(&self) -> Option<(u64, &LinkPreview)> {
        let (index, jid) = self.current_chat()?;
        match self.tabs[index].links.drafts.get(jid) {
            Some(DraftLink { page: Page::Ready(preview), serial, .. }) if !self.editing_here() => {
                Some((*serial, preview))
            }
            _ => None,
        }
    }

    /// The message in the open chat goes without the page of its address. The page does
    /// not come back for the same address while this message is being written.
    pub fn drop_draft_page(&mut self) {
        let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) else {
            return;
        };
        if let Some(link) = self.tabs[index].links.drafts.get_mut(&jid)
            && let Some(shown) = link.page.shown().map(str::to_owned)
        {
            link.let_go();
            link.dropped = Some(shown);
            link.page = Page::None;
        }
    }

    /// The answer to an asking for the page of a message being written.
    pub(super) fn draft_page_came(&mut self, serial: u64, preview: Option<LinkPreview>) {
        let waiting =
            self.tabs.iter_mut().flat_map(|tab| tab.links.drafts.values_mut()).find(|link| link.serial == serial);
        if let Some(link) = waiting
            && let Page::Fetching { shown } = &link.page
        {
            link.page = match preview.and_then(LinkPreview::kept) {
                // The address is kept as it is written: that is how the page is tied to the words.
                Some(preview) => Page::Ready(LinkPreview { url: shown.clone(), ..preview }),
                None => Page::Missing { shown: shown.clone() },
            };
        }
    }

    /// Asks the service for the picture of the page that came with a message of the
    /// open chat, where it keeps the picture apart. Once for each message.
    pub fn want_link_picture(&mut self, id: &MessageId) {
        let Some((index, jid)) = self.current_chat().map(|(index, jid)| (index, jid.clone())) else {
            return;
        };
        let tab = &mut self.tabs[index];
        if tab.link.is_online() && tab.links.asked.insert((jid.clone(), id.clone())) {
            tab.handle.want_link_picture(&jid, id);
        }
    }
}
