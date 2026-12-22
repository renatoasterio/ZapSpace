//! The messages of the conversation on screen, as rows ready to be drawn.
//!
//! A [`Thread`] holds a window of one chat's history, oldest first: the newest
//! page the archive returned, plus every older page the user scrolled back
//! through. It merges what the archive says now into what it already has, so a
//! new message, a delivery mark or a gap-free refresh never throws away the
//! older pages, and it labels each row (first of its day, whose name to show in
//! a group) so that drawing needs no look at the neighbours.

use zapspace_model::markup::{self, Lists, Marked};
use zapspace_model::{
    AccountId, Cursor, DeliveryStatus, Jid, Message, MessageKind, MessagePage, Reaction, StoredMessage, Timestamp,
};

use crate::format::Clock;

/// This many photos and videos in a row, or more, are drawn together. Fewer stay as they are.
pub const ALBUM_LEAST: usize = 4;
/// Two photos sent further apart than this are not of the same album.
const ALBUM_PAUSE_MS: i64 = 10 * 60 * 1000;

/// Where a message is in a run of photos drawn together.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Album {
    /// It is drawn by itself.
    #[default]
    No,
    /// The first of the run: the whole of it is drawn in its place.
    First(Box<AlbumHead>),
    /// In the run, after the first: its row takes no room.
    Inside,
}

/// What the first photo of an album knows of the others.
#[derive(Clone, Debug, PartialEq)]
pub struct AlbumHead {
    /// How many there are, the first included.
    pub count: usize,
    /// What they are, in words: "fotos", "vídeos" or "fotos e vídeos".
    pub what: &'static str,
    /// "todas" or "todos", as `what` asks for.
    pub all: &'static str,
    /// When the last one was sent, `14:05`.
    pub time: String,
    /// How far the one that is furthest behind is on its way.
    pub status: DeliveryStatus,
    /// The emojis any of them was answered with.
    pub reactions: Vec<Reaction>,
}

/// Whether a message can be in an album: a photo or a video with nothing written with it.
/// One that did not go out stays by itself, with its way to be sent again.
fn joins_albums(message: &Message) -> bool {
    matches!(message.kind, MessageKind::Image | MessageKind::Video)
        && message.media.as_ref().is_some_and(|info| !info.animated)
        && message.text.as_deref().is_none_or(|text| text.trim().is_empty())
        && message.quote.is_none()
        && message.status != DeliveryStatus::Failed
        && message.extra.as_ref().is_none_or(|extra| {
            extra.once.is_none() && extra.buttons.is_empty() && extra.signature.is_none() && extra.link.is_none()
        })
}

/// One message, with what the view needs to draw it.
#[derive(Clone, Debug)]
pub struct Row {
    /// The archive's own row number: stable and unique within the chat.
    pub seq: i64,
    pub message: Message,
    /// The emojis it was answered with.
    pub reactions: Vec<Reaction>,
    /// What is said in its sound, once that was written down here.
    pub transcript: Option<String>,
    /// Its sound is being written down right now. Owned by the view.
    pub transcribing: bool,
    /// The calendar day as `yyyymmdd`.
    pub day: i32,
    /// `14:05`, worked out once instead of on every frame.
    pub time: String,
    /// The first message of its day: a separator is drawn above it.
    pub starts_day: bool,
    /// In a group, the author's name is drawn above this incoming message.
    pub show_sender: bool,
    /// The first message of a run from the same side (and, in a group, the same author):
    /// it gets the bubble's tail and a little more room above it.
    pub starts_run: bool,
    /// Where the text points at somebody ("@Ana"), in bytes of the text.
    pub mentions: Vec<std::ops::Range<usize>>,
    /// The words without the signs typed to dress them ("*bold*"), and how they are
    /// dressed: read once, when the message comes or changes, and not on every frame.
    /// `None` for words with no such sign, which are shown as they are.
    pub typed: Option<Marked>,
    /// The words of the message this one answers without such signs, when it has them.
    pub quote_plain: Option<String>,
    /// Who wrote the message this one answers, as the view names them.
    pub quote_who: Option<String>,
    /// The topic of the group it was written in is named above it: the first of a run in that topic.
    pub show_topic: bool,
    /// Whether it is drawn together with the photos around it.
    pub album: Album,
    /// What the message hides until it is clicked is shown. Owned by the view.
    pub revealed: bool,
    /// Height in points as last laid out, zero while unknown. Owned by the view.
    pub height: f32,
    /// What `height` was measured for (see [`Row::layout_key`]). Owned by the view.
    pub measured_key: u8,
}

impl Row {
    /// What in the row's neighbourhood changes how tall it is. When it differs from
    /// `measured_key` the height is out of date.
    pub fn layout_key(&self) -> u8 {
        u8::from(self.starts_day)
            | u8::from(self.show_sender) << 1
            | u8::from(self.starts_run) << 2
            | u8::from(!self.shown_reactions().is_empty()) << 3
            | u8::from(self.show_topic) << 4
            | u8::from(self.revealed) << 5
            | u8::from(self.transcribing) << 6
            | u8::from(matches!(self.album, Album::First(_))) << 7
    }

    /// The emojis drawn under it: those of the whole album when it stands for one.
    pub fn shown_reactions(&self) -> &[Reaction] {
        match &self.album {
            Album::First(head) => &head.reactions,
            _ => &self.reactions,
        }
    }

    /// The topic of the group the message was written in, where the group has them.
    pub fn topic(&self) -> Option<&str> {
        self.message.extra.as_ref()?.topic.as_deref().filter(|topic| !topic.trim().is_empty())
    }

    /// Where the row sits in the history: time first, then the archive's order.
    pub fn key(&self) -> (Timestamp, i64) {
        (self.message.timestamp, self.seq)
    }
}

/// What a merge did, from the point of view of the view that scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Change {
    #[default]
    Nothing,
    /// Something already shown changed (a delivery mark, a late message).
    Updated,
    /// This many messages arrived after the last one.
    Appended(usize),
    /// The rows are a different window now: scroll to the end.
    Reset,
}

impl Change {
    /// What two changes seen between two frames amount to together.
    pub fn then(self, next: Change) -> Change {
        match (self, next) {
            (Change::Reset, _) | (_, Change::Reset) => Change::Reset,
            (Change::Appended(a), Change::Appended(b)) => Change::Appended(a + b),
            (Change::Appended(n), _) | (_, Change::Appended(n)) => Change::Appended(n),
            (Change::Updated, _) | (_, Change::Updated) => Change::Updated,
            (Change::Nothing, Change::Nothing) => Change::Nothing,
        }
    }
}

/// The words of the message `message` answers without the signs typed to dress them, for
/// the line that quotes it. `None` when they are shown as they are.
fn quote_without_signs(message: &Message) -> Option<String> {
    let quote = message.quote.as_ref().filter(|_| !message.chat.is_telegram())?;
    crate::format::without_signs(&quote.text)
}

/// The words of a message without the signs typed to dress them, with how they are
/// dressed and the web addresses among them marked to be clicked. `None` when the words
/// are shown as they are: no sign counts in them, or the service dressed them itself.
///
/// On WhatsApp the signs travel in the words, so every message is read. On Telegram the
/// service is told how the words are dressed and gives them back without signs: only what
/// is still on its way out, or did not go, has them.
pub fn typed_signs(message: &Message) -> Option<Marked> {
    use zapspace_model::{DeliveryStatus, MessageKind, Span, SpanStyle};
    if matches!(message.kind, MessageKind::Contact | MessageKind::System | MessageKind::Revoked)
        || message.extra.as_ref().is_some_and(|extra| !extra.spans.is_empty())
    {
        return None;
    }
    let lists = if message.chat.is_telegram() {
        let waiting = matches!(message.status, DeliveryStatus::Pending | DeliveryStatus::Failed);
        if !(message.from_me && waiting) {
            return None;
        }
        Lists::Kept
    } else {
        Lists::Dots
    };
    let mut marked = markup::read(message.text.as_deref()?, lists)?;
    // An address inside a piece of code is code.
    let code: Vec<std::ops::Range<usize>> = marked
        .spans
        .iter()
        .filter(|span| matches!(span.style, SpanStyle::Code | SpanStyle::Pre))
        .map(|span| span.start as usize..(span.start + span.len) as usize)
        .collect();
    for link in crate::format::links(&marked.text) {
        if code.iter().all(|code| link.bytes.end <= code.start || code.end <= link.bytes.start) {
            let (start, len) = (link.bytes.start, link.bytes.len());
            marked.spans.push(Span { start: start as u32, len: len as u32, style: SpanStyle::Url });
        }
    }
    marked.spans.sort_by_key(|span| span.start);
    Some(marked)
}

/// Whether `row` goes on with the album that `before`, just above it, is or could be in.
fn follows(before: &Row, row: &Row) -> bool {
    let (one, two) = (&before.message, &row.message);
    joins_albums(two)
        && !row.starts_day
        && one.from_me == two.from_me
        && one.sender == two.sender
        && one.forwarded == two.forwarded
        && before.topic() == row.topic()
        && two.timestamp.as_millis().saturating_sub(one.timestamp.as_millis()) <= ALBUM_PAUSE_MS
}

/// See [`Thread::album_around`].
fn album_around(rows: &[Row], index: usize) -> std::ops::Range<usize> {
    let mut first = index;
    while first > 0 && rows.get(first).is_some_and(|row| row.album == Album::Inside) {
        first -= 1;
    }
    match rows.get(first).map(|row| &row.album) {
        Some(Album::First(head)) => first..(first + head.count).min(rows.len()),
        _ => index..index + 1,
    }
}

impl AlbumHead {
    fn of(run: &[Row]) -> Self {
        let mut reactions: Vec<Reaction> = Vec::new();
        for reaction in run.iter().flat_map(|row| &row.reactions) {
            match reactions.iter_mut().find(|known| known.emoji == reaction.emoji) {
                Some(known) => {
                    known.count += reaction.count;
                    known.mine |= reaction.mine;
                }
                None => reactions.push(reaction.clone()),
            }
        }
        let photos = run.iter().filter(|row| row.message.kind == MessageKind::Image).count();
        let behind = run.iter().map(|row| row.message.status).min_by_key(|status| status.code());
        let (what, all) = match photos {
            0 => ("vídeos", "todos"),
            photos if photos == run.len() => ("fotos", "todas"),
            _ => ("fotos e vídeos", "todos"),
        };
        Self {
            count: run.len(),
            what,
            all,
            time: run.last().map(|row| row.time.clone()).unwrap_or_default(),
            status: behind.unwrap_or(DeliveryStatus::Sent),
            reactions,
        }
    }
}

pub struct Thread {
    pub account: AccountId,
    pub chat: Jid,
    group: bool,
    clock: Clock,
    rows: Vec<Row>,
    older: Option<Cursor>,
}

impl Thread {
    pub fn new(account: AccountId, chat: Jid, clock: Clock) -> Self {
        let group = chat.is_group();
        Self { account, chat, group, clock, rows: Vec::new(), older: None }
    }

    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Tells which rows point at somebody, and where: `(seq, spans)` of the page just merged.
    pub fn mark_mentions(&mut self, marks: Vec<(i64, Vec<std::ops::Range<usize>>)>) {
        for (seq, spans) in marks {
            if let Some(row) = self.rows.iter_mut().find(|row| row.seq == seq) {
                row.mentions = spans;
            }
        }
    }

    /// Tells who wrote the messages that rows of the page just merged answer.
    pub fn mark_quotes(&mut self, names: Vec<(i64, String)>) {
        for (seq, who) in names {
            if let Some(row) = self.rows.iter_mut().find(|row| row.seq == seq) {
                row.quote_who = Some(who);
            }
        }
    }

    pub fn rows_mut(&mut self) -> &mut [Row] {
        &mut self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Where the next older page starts, or `None` at the start of the history.
    pub fn older(&self) -> Option<Cursor> {
        self.older
    }

    fn make_row(&self, stored: StoredMessage) -> Row {
        let timestamp = stored.message.timestamp;
        Row {
            typed: typed_signs(&stored.message),
            quote_plain: quote_without_signs(&stored.message),
            seq: stored.seq,
            message: stored.message,
            reactions: stored.reactions,
            transcript: stored.transcript,
            transcribing: false,
            day: self.clock.day_key(timestamp),
            time: self.clock.hour_minute(timestamp),
            starts_day: false,
            show_sender: false,
            starts_run: false,
            mentions: Vec::new(),
            quote_who: None,
            show_topic: false,
            album: Album::No,
            revealed: false,
            height: 0.0,
            measured_key: 0,
        }
    }

    /// Recomputes what depends on a row's neighbours.
    fn relabel(&mut self) {
        let group = self.group;
        for index in 0..self.rows.len() {
            let (before, rest) = self.rows.split_at_mut(index);
            let row = &mut rest[0];
            let previous = before.last();
            row.starts_day = previous.is_none_or(|previous| previous.day != row.day);
            row.starts_run = previous.is_none_or(|previous| {
                row.starts_day
                    || previous.message.from_me != row.message.from_me
                    || previous.message.sender != row.message.sender
            });
            row.show_sender = group
                && !row.message.from_me
                && previous.is_none_or(|previous| {
                    row.starts_day || previous.message.from_me || previous.message.sender != row.message.sender
                });
            row.show_topic =
                row.topic().is_some_and(|topic| row.starts_day || previous.and_then(Row::topic) != Some(topic));
        }
        self.gather_albums();
    }

    /// Finds the runs of photos that are drawn together.
    fn gather_albums(&mut self) {
        let mut from = 0;
        while from < self.rows.len() {
            let mut to = from + 1;
            if joins_albums(&self.rows[from].message) {
                while to < self.rows.len() && follows(&self.rows[to - 1], &self.rows[to]) {
                    to += 1;
                }
            }
            let run = &mut self.rows[from..to];
            if run.len() < ALBUM_LEAST {
                run.iter_mut().for_each(|row| row.album = Album::No);
            } else {
                let head = AlbumHead::of(run);
                run.iter_mut().for_each(|row| row.album = Album::Inside);
                run[0].album = Album::First(Box::new(head));
            }
            from = to;
        }
    }

    /// The places of the messages drawn together with the one at `index`: itself alone when
    /// it is not in an album.
    pub fn album_around(&self, index: usize) -> std::ops::Range<usize> {
        album_around(&self.rows, index)
    }

    /// Folds in the newest page of the chat (as `Archive::page` returns it,
    /// newest first). Rows already known are updated in place and the others
    /// inserted; the older pages already loaded stay. If the page does not touch
    /// what is loaded (more arrived than a page holds), the page replaces it.
    pub fn merge_newest(&mut self, page: MessagePage) -> Change {
        let MessagePage { mut messages, older } = page;
        messages.reverse();
        let Some(first) = messages.first() else {
            // The chat has nothing left: its last message was thrown away.
            if self.rows.is_empty() {
                return Change::Nothing;
            }
            self.rows.clear();
            self.older = None;
            return Change::Reset;
        };
        let first_key = (first.message.timestamp, first.seq);
        let gap = match self.rows.last() {
            None => true,
            Some(last) => older.is_some() && first_key > last.key(),
        };
        if gap {
            self.rows = messages.into_iter().map(|stored| self.make_row(stored)).collect();
            self.older = older;
            self.relabel();
            return Change::Reset;
        }

        // The page is everything the chat has from its first message on: a row in that stretch
        // that the page does not have was thrown away, or moved to the end to be sent again.
        let from = self.rows.partition_point(|row| row.key() < first_key);
        let before = self.rows.len();
        let moved: std::collections::HashSet<i64> = messages.iter().map(|stored| stored.seq).collect();
        let mut index = 0;
        self.rows.retain(|row| {
            let key = row.key();
            // A message of the page that sits anywhere else is the old place of one sent again.
            let keep = messages.binary_search_by(|stored| (stored.message.timestamp, stored.seq).cmp(&key)).is_ok()
                || (index < from && !moved.contains(&row.seq));
            index += 1;
            keep
        });
        let removed = self.rows.len() != before;

        let mut appended = 0;
        let mut updated = removed;
        let mut inserted = removed;
        for stored in messages {
            let key = (stored.message.timestamp, stored.seq);
            match self.rows.binary_search_by(|row| row.key().cmp(&key)) {
                Ok(index) => {
                    let row = &mut self.rows[index];
                    if row.reactions != stored.reactions {
                        row.reactions = stored.reactions;
                        updated = true;
                    }
                    if row.transcript != stored.transcript {
                        row.transcript = stored.transcript;
                        row.height = 0.0;
                        updated = true;
                    }
                    if row.message != stored.message {
                        if row.message.text != stored.message.text
                            || row.message.kind != stored.message.kind
                            || row.message.media != stored.message.media
                            || row.message.extra != stored.message.extra
                        {
                            row.height = 0.0;
                            // Whoever it pointed at is told again with the new words.
                            row.mentions.clear();
                        }
                        // The signs are read again: the words, or who dresses them, may be other.
                        row.typed = typed_signs(&stored.message);
                        row.quote_plain = quote_without_signs(&stored.message);
                        row.message = stored.message;
                        updated = true;
                    }
                }
                Err(index) => {
                    let row = self.make_row(stored);
                    inserted = true;
                    if index == self.rows.len() {
                        appended += 1;
                    } else {
                        updated = true;
                    }
                    self.rows.insert(index, row);
                }
            }
        }
        if inserted || updated {
            self.relabel();
        }
        match (appended, updated) {
            (0, false) => Change::Nothing,
            (0, true) => Change::Updated,
            (count, _) => Change::Appended(count),
        }
    }

    /// Puts an older page (newest first) before the rows already loaded and
    /// returns how many rows that added.
    pub fn prepend_older(&mut self, page: MessagePage) -> usize {
        let MessagePage { messages, older } = page;
        self.older = older;
        let first_key = self.rows.first().map(Row::key);
        let mut fresh: Vec<Row> = messages
            .into_iter()
            .rev()
            .filter(|stored| first_key.is_none_or(|first| (stored.message.timestamp, stored.seq) < first))
            .map(|stored| self.make_row(stored))
            .collect();
        let added = fresh.len();
        if added > 0 {
            fresh.append(&mut self.rows);
            self.rows = fresh;
            self.relabel();
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use zapspace_model::{MediaInfo, MessageId};

    use super::*;

    const CHAT: &str = "5511911110001@s.whatsapp.net";
    const GROUP: &str = "120363025@g.us";
    /// 2026-12-02 15:00 UTC.
    const BASE: i64 = 1_796_223_600_000;
    const MINUTE: i64 = 60_000;
    const DAY: i64 = 24 * 60 * MINUTE;

    fn stored(chat: &str, seq: i64, at: i64, from_me: bool, sender: &str) -> StoredMessage {
        StoredMessage {
            reactions: Vec::new(),
            transcript: None,
            seq,
            message: Message {
                id: MessageId::new(format!("M{seq}")),
                chat: Jid::new(chat),
                sender: Jid::new(sender),
                sender_name: None,
                from_me,
                timestamp: Timestamp::from_millis(BASE + at),
                kind: MessageKind::Text,
                text: Some(format!("texto {seq}")),
                status: DeliveryStatus::Sent,
                edited: false,
                forwarded: false,
                media: None,
                raw: None,
                quote: None,
                extra: None,
            },
        }
    }

    fn said(chat: &str, words: &str) -> Message {
        let mut message = stored(chat, 1, 0, false, chat).message;
        message.text = Some(words.to_owned());
        message
    }

    #[test]
    fn the_signs_typed_in_a_message_are_read_when_it_comes_and_its_addresses_marked() {
        use zapspace_model::{Extra, Span, SpanStyle};
        let typed = typed_signs(&said(CHAT, "*veja* https://exemplo.com.br/a_b_c e `www.exemplo.com`")).unwrap();
        assert_eq!(typed.text, "veja https://exemplo.com.br/a_b_c e www.exemplo.com");
        let styles: Vec<(&str, &SpanStyle)> = typed
            .spans
            .iter()
            .map(|span| (&typed.text[span.start as usize..(span.start + span.len) as usize], &span.style))
            .collect();
        // The address among the words is one to click; the one inside the code is code.
        assert_eq!(
            styles,
            [
                ("veja", &SpanStyle::Bold),
                ("https://exemplo.com.br/a_b_c", &SpanStyle::Url),
                ("www.exemplo.com", &SpanStyle::Code)
            ]
        );
        // Words with no sign are shown as they are, and so are the ones that are not words of somebody.
        assert!(typed_signs(&said(CHAT, "bom dia, 2*3*4")).is_none());
        let mut notice = said(GROUP, "*Ana* entrou");
        notice.kind = MessageKind::System;
        assert!(typed_signs(&notice).is_none());
        let mut card = said(CHAT, "_Ana_\n+5511999990000");
        card.kind = MessageKind::Contact;
        assert!(typed_signs(&card).is_none());
        // A caption is read like any other words.
        let mut photo = said(CHAT, "~antes~ depois");
        photo.kind = MessageKind::Image;
        assert_eq!(typed_signs(&photo).unwrap().text, "antes depois");

        // What the service dressed itself is left to it.
        let mut dressed = said(CHAT, "*já* vestido");
        dressed.extra =
            Some(Extra { spans: vec![Span { start: 0, len: 4, style: SpanStyle::Italic }], ..Extra::default() });
        assert!(typed_signs(&dressed).is_none());
    }

    #[test]
    fn on_telegram_only_what_is_still_going_out_has_signs() {
        const ANA: &str = "5@user.tg";
        // What came, and what the service already took, has its words as they are.
        assert!(typed_signs(&said(ANA, "*não* é sinal")).is_none());
        let mut mine = said(ANA, "- um\n- *dois*");
        mine.from_me = true;
        assert!(typed_signs(&mine).is_none());
        // On its way, or not gone: read as it will be sent, with the list as it was typed.
        for status in [DeliveryStatus::Pending, DeliveryStatus::Failed] {
            mine.status = status;
            assert_eq!(typed_signs(&mine).unwrap().text, "- um\n- dois");
        }
    }

    #[test]
    fn a_row_keeps_what_was_read_and_reads_again_when_the_words_change() {
        let mut thread = Thread::new(AccountId::from_u128(1), Jid::new(CHAT), Clock::utc());
        let mut first = stored(CHAT, 1, 0, false, CHAT);
        first.message.text = Some("um *bom* dia".to_owned());
        let mut answer = stored(CHAT, 2, MINUTE, true, CHAT);
        answer.message.quote = Some(zapspace_model::Quote::of(&first.message));
        thread.merge_newest(MessagePage { messages: vec![answer.clone(), first.clone()], older: None });
        assert_eq!(thread.rows()[0].typed.as_ref().map(|typed| typed.text.as_str()), Some("um bom dia"));
        assert_eq!(thread.rows()[0].message.text.as_deref(), Some("um *bom* dia"), "the words are kept as typed");
        assert_eq!(thread.rows()[1].typed, None);
        assert_eq!(thread.rows()[1].quote_plain.as_deref(), Some("um bom dia"));
        // Its author rewrote it without signs.
        first.message.text = Some("um dia".to_owned());
        first.message.edited = true;
        thread.merge_newest(MessagePage { messages: vec![answer, first], older: None });
        assert_eq!(thread.rows()[0].typed, None);
    }

    fn msg(seq: i64, minutes: i64) -> StoredMessage {
        stored(CHAT, seq, minutes * MINUTE, seq % 2 == 0, CHAT)
    }

    /// The archive hands pages over newest first.
    fn page(mut messages: Vec<StoredMessage>, older: Option<Cursor>) -> MessagePage {
        messages.sort_by_key(|stored| std::cmp::Reverse((stored.message.timestamp, stored.seq)));
        MessagePage { messages, older }
    }

    fn thread() -> Thread {
        Thread::new(AccountId::from_u128(1), Jid::new(CHAT), Clock::utc())
    }

    fn seqs(thread: &Thread) -> Vec<i64> {
        thread.rows().iter().map(|row| row.seq).collect()
    }

    #[test]
    fn the_first_page_resets_and_reads_oldest_first() {
        let mut thread = thread();
        let change = thread.merge_newest(page(vec![msg(3, 3), msg(2, 2), msg(1, 1)], None));
        assert_eq!(change, Change::Reset);
        assert_eq!(seqs(&thread), [1, 2, 3]);
        assert_eq!(thread.older(), None);
        assert_eq!(thread.rows()[0].time, "15:01");
    }

    #[test]
    fn a_new_message_is_appended_and_the_rest_is_left_alone() {
        let mut thread = thread();
        thread.merge_newest(page(vec![msg(1, 1), msg(2, 2)], None));
        thread.rows_mut()[0].height = 40.0;
        let change = thread.merge_newest(page(vec![msg(1, 1), msg(2, 2), msg(3, 3)], None));
        assert_eq!(change, Change::Appended(1));
        assert_eq!(seqs(&thread), [1, 2, 3]);
        assert_eq!(thread.rows()[0].height, 40.0, "a measured row keeps its height");
        assert_eq!(thread.merge_newest(page(vec![msg(1, 1), msg(2, 2), msg(3, 3)], None)), Change::Nothing);
    }

    #[test]
    fn a_message_thrown_away_or_sent_again_leaves_its_old_place() {
        let mut thread = thread();
        let cursor = Cursor { timestamp: Timestamp::from_millis(BASE + 3 * MINUTE), seq: 3 };
        thread.merge_newest(page(vec![msg(3, 3), msg(4, 4), msg(5, 5)], Some(cursor)));
        thread.prepend_older(page(vec![msg(1, 1), msg(2, 2)], None));

        // 4 was thrown away.
        assert_eq!(thread.merge_newest(page(vec![msg(3, 3), msg(5, 5)], Some(cursor))), Change::Updated);
        assert_eq!(seqs(&thread), [1, 2, 3, 5], "what is older than the page is not touched");
        // 3 is sent again: the same message, at a later time.
        let change = thread.merge_newest(page(vec![msg(5, 5), msg(3, 6)], Some(cursor)));
        assert_eq!(change, Change::Appended(1));
        assert_eq!(seqs(&thread), [1, 2, 5, 3]);
        // The last messages of a chat are thrown away.
        let mut short = Thread::new(AccountId::from_u128(1), Jid::new(CHAT), Clock::utc());
        short.merge_newest(page(vec![msg(1, 1)], None));
        assert_eq!(short.merge_newest(page(vec![], None)), Change::Reset);
        assert!(short.is_empty());
        assert_eq!(short.merge_newest(page(vec![], None)), Change::Nothing);
    }

    #[test]
    fn a_delivery_mark_updates_in_place() {
        let mut thread = thread();
        thread.merge_newest(page(vec![msg(1, 1), msg(2, 2)], None));
        thread.rows_mut()[1].height = 33.0;
        let mut read = msg(2, 2);
        read.message.status = DeliveryStatus::Read;
        assert_eq!(thread.merge_newest(page(vec![msg(1, 1), read], None)), Change::Updated);
        assert_eq!(thread.rows()[1].message.status, DeliveryStatus::Read);
        assert_eq!(thread.rows()[1].height, 33.0, "the text did not change, so neither did the height");
        let mut edited = msg(2, 2);
        edited.message.text = Some("texto bem mais comprido que o anterior".into());
        thread.merge_newest(page(vec![msg(1, 1), edited], None));
        assert_eq!(thread.rows()[1].height, 0.0, "new text must be measured again");
    }

    #[test]
    fn older_pages_survive_a_refresh() {
        let mut thread = thread();
        let cursor = Cursor { timestamp: Timestamp::from_millis(BASE + 3 * MINUTE), seq: 3 };
        thread.merge_newest(page(vec![msg(3, 3), msg(4, 4)], Some(cursor)));
        let added = thread.prepend_older(page(vec![msg(1, 1), msg(2, 2)], None));
        assert_eq!(added, 2);
        assert_eq!(seqs(&thread), [1, 2, 3, 4]);
        assert_eq!(thread.older(), None, "the start of the history was reached");

        let change = thread.merge_newest(page(vec![msg(3, 3), msg(4, 4), msg(5, 5)], Some(cursor)));
        assert_eq!(change, Change::Appended(1));
        assert_eq!(seqs(&thread), [1, 2, 3, 4, 5], "loading the newest page again keeps what was scrolled back to");
        assert_eq!(thread.older(), None, "and does not forget the history is fully loaded");
    }

    #[test]
    fn a_page_that_does_not_touch_the_loaded_rows_replaces_them() {
        let mut thread = thread();
        let cursor = Cursor { timestamp: Timestamp::from_millis(BASE + MINUTE), seq: 1 };
        thread.merge_newest(page(vec![msg(1, 1), msg(2, 2)], Some(cursor)));
        // A burst of messages bigger than a page: the new page starts after the last known row.
        let burst: Vec<_> = (10..14).map(|n| msg(n, n)).collect();
        let newer_cursor = Cursor { timestamp: Timestamp::from_millis(BASE + 10 * MINUTE), seq: 10 };
        let change = thread.merge_newest(page(burst, Some(newer_cursor)));
        assert_eq!(change, Change::Reset);
        assert_eq!(seqs(&thread), [10, 11, 12, 13]);
        assert_eq!(thread.older(), Some(newer_cursor));
    }

    #[test]
    fn older_pages_never_duplicate_what_is_loaded() {
        let mut thread = thread();
        thread.merge_newest(page(vec![msg(3, 3), msg(4, 4)], None));
        let added = thread.prepend_older(page(vec![msg(2, 2), msg(3, 3), msg(1, 1)], None));
        assert_eq!(added, 2);
        assert_eq!(seqs(&thread), [1, 2, 3, 4]);
        assert_eq!(thread.prepend_older(page(vec![], None)), 0);
    }

    #[test]
    fn a_message_that_arrives_late_lands_in_its_place() {
        let mut thread = thread();
        thread.merge_newest(page(vec![msg(1, 1), msg(3, 3)], None));
        let change = thread.merge_newest(page(vec![msg(1, 1), msg(2, 2), msg(3, 3)], None));
        assert_eq!(change, Change::Updated);
        assert_eq!(seqs(&thread), [1, 2, 3]);
    }

    #[test]
    fn days_start_where_the_calendar_says() {
        let mut thread = thread();
        let messages = vec![
            stored(CHAT, 1, -2 * DAY, false, CHAT),
            stored(CHAT, 2, -2 * DAY + MINUTE, false, CHAT),
            stored(CHAT, 3, -DAY, false, CHAT),
            stored(CHAT, 4, 0, true, CHAT),
            stored(CHAT, 5, MINUTE, true, CHAT),
        ];
        thread.merge_newest(page(messages, None));
        let starts: Vec<bool> = thread.rows().iter().map(|row| row.starts_day).collect();
        assert_eq!(starts, [true, false, true, true, false]);
        assert!(thread.rows()[0].day < thread.rows()[4].day);

        // Loading the older half of a day makes the row that used to open the day an ordinary one.
        let mut split = Thread::new(AccountId::from_u128(1), Jid::new(CHAT), Clock::utc());
        split.merge_newest(page(
            vec![stored(CHAT, 2, 0, false, CHAT)],
            Some(Cursor { timestamp: Timestamp::from_millis(BASE), seq: 2 }),
        ));
        assert!(split.rows()[0].starts_day);
        split.prepend_older(page(vec![stored(CHAT, 1, -MINUTE, false, CHAT)], None));
        assert_eq!(split.rows().iter().map(|row| row.starts_day).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn a_group_shows_who_is_talking_when_the_speaker_changes() {
        let (ana, bruno) = ("5511911110001@s.whatsapp.net", "5511911110002@s.whatsapp.net");
        let mut thread = Thread::new(AccountId::from_u128(1), Jid::new(GROUP), Clock::utc());
        let messages = vec![
            stored(GROUP, 1, MINUTE, false, ana),
            stored(GROUP, 2, 2 * MINUTE, false, ana),
            stored(GROUP, 3, 3 * MINUTE, false, bruno),
            stored(GROUP, 4, 4 * MINUTE, true, "me@s.whatsapp.net"),
            stored(GROUP, 5, 5 * MINUTE, false, bruno),
        ];
        thread.merge_newest(page(messages, None));
        let shown: Vec<bool> = thread.rows().iter().map(|row| row.show_sender).collect();
        assert_eq!(shown, [true, false, true, false, true]);

        // A one-to-one chat never shows names.
        let mut single = thread_for_pair();
        single.merge_newest(page(vec![msg(1, 1), msg(3, 3)], None));
        assert!(single.rows().iter().all(|row| !row.show_sender));
    }

    #[test]
    fn messages_in_a_row_from_one_side_form_a_run_and_only_its_first_has_the_tail() {
        let (ana, bruno, me) = ("5511911110001@s.whatsapp.net", "5511911110002@s.whatsapp.net", "me@s.whatsapp.net");
        let mut thread = Thread::new(AccountId::from_u128(1), Jid::new(GROUP), Clock::utc());
        let messages = vec![
            stored(GROUP, 1, MINUTE, false, ana),
            stored(GROUP, 2, 2 * MINUTE, false, ana),
            stored(GROUP, 3, 3 * MINUTE, false, bruno),
            stored(GROUP, 4, 4 * MINUTE, true, me),
            stored(GROUP, 5, 5 * MINUTE, true, me),
            stored(GROUP, 6, 6 * MINUTE, false, bruno),
            // The same author the next day starts a new run: the day separator comes between.
            stored(GROUP, 7, DAY + MINUTE, false, bruno),
        ];
        thread.merge_newest(page(messages, None));
        let runs: Vec<bool> = thread.rows().iter().map(|row| row.starts_run).collect();
        assert_eq!(runs, [true, false, true, true, false, true, true]);

        // What changes the height of a row is what its key tells apart.
        let keys: Vec<u8> = thread.rows().iter().map(Row::layout_key).collect();
        assert_eq!(keys[0], 0b111, "the first row has the day, the author's name and the run");
        assert_eq!(keys[1], 0, "a plain row in the middle of a run");
        assert_eq!(keys[3], 0b100, "my own message after someone else's: a run, with no name");
        assert_ne!(keys[5], keys[6], "the same author, but the next day");

        // Loading the older half of a run turns the row that opened it into a middle one.
        let mut split = Thread::new(AccountId::from_u128(1), Jid::new(CHAT), Clock::utc());
        split.merge_newest(page(
            vec![stored(CHAT, 2, MINUTE, false, CHAT)],
            Some(Cursor { timestamp: Timestamp::from_millis(BASE + MINUTE), seq: 2 }),
        ));
        assert!(split.rows()[0].starts_run);
        split.prepend_older(page(vec![stored(CHAT, 1, 0, false, CHAT)], None));
        assert_eq!(split.rows().iter().map(|row| row.starts_run).collect::<Vec<_>>(), [true, false]);
    }

    fn thread_for_pair() -> Thread {
        thread()
    }

    #[test]
    fn changes_combine_in_order_of_importance() {
        use Change::*;
        assert_eq!(Nothing.then(Nothing), Nothing);
        assert_eq!(Nothing.then(Updated), Updated);
        assert_eq!(Updated.then(Appended(2)), Appended(2));
        assert_eq!(Appended(1).then(Appended(2)), Appended(3));
        assert_eq!(Appended(1).then(Reset), Reset);
        assert_eq!(Reset.then(Updated), Reset);
    }

    #[test]
    fn a_sound_that_was_written_down_is_measured_again_with_its_words() {
        let mut thread = thread();
        thread.merge_newest(page(vec![msg(1, 1), msg(2, 2)], None));
        for row in thread.rows_mut() {
            row.height = 40.0;
        }
        let mut heard = msg(2, 2);
        heard.transcript = Some("a reunião ficou para sexta".to_owned());
        assert_eq!(thread.merge_newest(page(vec![msg(1, 1), heard.clone()], None)), Change::Updated);
        assert_eq!(thread.rows()[0].height, 40.0);
        assert_eq!(thread.rows()[1].height, 0.0, "the words need room");
        assert_eq!(thread.rows()[1].transcript.as_deref(), Some("a reunião ficou para sexta"));
        // Nothing new: nothing to do.
        assert_eq!(thread.merge_newest(page(vec![msg(1, 1), heard], None)), Change::Nothing);
        // While it is being written down the row says so, which takes a line.
        let before = thread.rows()[0].layout_key();
        thread.rows_mut()[0].transcribing = true;
        assert_ne!(thread.rows()[0].layout_key(), before);
    }

    fn in_topic(seq: i64, minutes: i64, topic: &str) -> StoredMessage {
        let mut stored = stored(CHAT, seq, minutes * MINUTE, false, CHAT);
        let topic = (!topic.is_empty()).then(|| topic.to_owned());
        stored.message.extra = Some(zapspace_model::Extra { topic, ..zapspace_model::Extra::default() });
        stored
    }

    #[test]
    fn the_topic_is_named_over_the_first_message_of_a_run_in_it() {
        let mut thread = thread();
        thread.merge_newest(page(
            vec![in_topic(1, 1, "Suporte"), in_topic(2, 2, "Suporte"), in_topic(3, 3, "Vendas"), in_topic(4, 4, "")],
            None,
        ));
        let shown: Vec<bool> = thread.rows().iter().map(|row| row.show_topic).collect();
        assert_eq!(shown, [true, false, true, false]);
        assert_eq!(thread.rows()[2].topic(), Some("Vendas"));
        assert_eq!(thread.rows()[3].topic(), None);
        // Naming it changes how tall the row is.
        assert_ne!(thread.rows()[0].layout_key(), thread.rows()[1].layout_key());
    }

    #[test]
    fn what_the_service_adds_to_a_message_has_it_measured_again_and_keeps_what_was_revealed() {
        let mut thread = thread();
        thread.merge_newest(page(vec![in_topic(1, 1, ""), in_topic(2, 2, "")], None));
        for row in thread.rows_mut() {
            row.height = 40.0;
            row.revealed = true;
        }
        // The post was seen by more people: the number beside its time grows.
        let mut seen = in_topic(2, 2, "");
        seen.message.extra = Some(zapspace_model::Extra { views: Some(1200), ..zapspace_model::Extra::default() });
        assert_eq!(thread.merge_newest(page(vec![in_topic(1, 1, ""), seen], None)), Change::Updated);
        assert_eq!(thread.rows()[0].height, 40.0);
        assert_eq!(thread.rows()[1].height, 0.0);
        assert!(thread.rows()[1].revealed, "what the reader uncovered stays uncovered");
    }

    fn photo(seq: i64, at: i64, sender: &str) -> StoredMessage {
        let mut stored = stored(GROUP, seq, at, false, sender);
        stored.message.kind = MessageKind::Image;
        stored.message.text = None;
        stored.message.media = Some(MediaInfo::default());
        stored
    }

    fn gathered(messages: Vec<StoredMessage>) -> (Thread, Vec<usize>) {
        let mut thread = Thread::new(AccountId::from_u128(1), Jid::new(GROUP), Clock::utc());
        thread.merge_newest(page(messages, None));
        let runs = counts(&thread);
        (thread, runs)
    }

    /// How many messages each thing drawn stands for.
    fn counts(thread: &Thread) -> Vec<usize> {
        let drawn = |row: &Row| match &row.album {
            Album::No => Some(1),
            Album::First(head) => Some(head.count),
            Album::Inside => None,
        };
        thread.rows().iter().filter_map(drawn).collect()
    }

    #[test]
    fn photos_in_a_row_are_drawn_together_and_what_breaks_the_row_stays_out() {
        let ana = "5511911110001@s.whatsapp.net";
        let many = |count: i64| (0..count).map(|seq| photo(seq + 1, seq * 1000, ana)).collect::<Vec<_>>();
        assert_eq!(gathered(many(22)).1, [22]);
        assert_eq!(gathered(many(3)).1, [1, 1, 1], "a few are shown as they are");

        let mut broken = many(10);
        broken[4].message.text = Some("a porta riscada".into());
        assert_eq!(gathered(broken).1, [4, 1, 5], "one with words is read with its words");
        let mut broken = many(9);
        broken[4].message.sender = Jid::new("5511911110002@s.whatsapp.net");
        assert_eq!(gathered(broken).1, [4, 1, 4], "somebody else's");
        let mut broken = many(8);
        for stored in &mut broken[4..] {
            stored.message.timestamp = Timestamp::from_millis(stored.message.timestamp.as_millis() + 30 * MINUTE);
        }
        assert_eq!(gathered(broken).1, [4, 4], "sent at another time");
        let mut broken = many(5);
        broken[2].message.status = DeliveryStatus::Failed;
        assert_eq!(gathered(broken).1, [1; 5]);
    }

    #[test]
    fn an_album_knows_its_messages_and_grows_with_the_ones_that_come() {
        let ana = "5511911110001@s.whatsapp.net";
        let mut all = vec![stored(GROUP, 1, 0, false, ana)];
        all.extend((2..=6).map(|seq| photo(seq, seq * 1000, ana)));
        all[2].reactions = vec![Reaction { emoji: "👍".into(), count: 1, mine: false }];
        all[4].reactions = vec![Reaction { emoji: "👍".into(), count: 1, mine: true }];
        let (mut thread, runs) = gathered(all.clone());
        assert_eq!(runs, [1, 5]);
        assert_eq!(thread.album_around(0), 0..1);
        for index in 1..6 {
            assert_eq!(thread.album_around(index), 1..6);
        }
        assert_eq!(thread.rows()[1].shown_reactions(), [Reaction { emoji: "👍".into(), count: 2, mine: true }]);

        all.push(photo(7, 8000, ana));
        thread.merge_newest(page(all.clone(), None));
        assert_eq!(counts(&thread), [1, 6]);
        // One of them is taken back: what is left on each side is too little.
        all[3].message.kind = MessageKind::Revoked;
        thread.merge_newest(page(all, None));
        assert_eq!(counts(&thread), [1; 7]);
    }
}
