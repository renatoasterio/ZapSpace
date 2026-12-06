//! The words and numbers the window shows, built from engine data.
//!
//! Everything here is a plain function of its inputs (the time zone and "now"
//! are passed in), so each rule is tested without a window.

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use zapspace_model::{Chat, DeliveryStatus, Jid, MessageKind, Timestamp};

const WEEKDAYS: [&str; 7] =
    ["Segunda-feira", "Terça-feira", "Quarta-feira", "Quinta-feira", "Sexta-feira", "Sábado", "Domingo"];
const WEEKDAYS_SHORT: [&str; 7] = ["Seg", "Ter", "Qua", "Qui", "Sex", "Sáb", "Dom"];

/// The user's time zone, which decides what "today" and "14:05" mean.
#[derive(Clone, Debug)]
pub struct Clock {
    zone: TimeZone,
}

impl Clock {
    pub fn system() -> Self {
        Self { zone: TimeZone::system() }
    }

    /// A fixed zone, so tests do not depend on the machine they run on.
    #[cfg(test)]
    pub fn utc() -> Self {
        Self { zone: TimeZone::UTC }
    }

    fn civil(&self, at: Timestamp) -> Option<DateTime> {
        let instant = jiff::Timestamp::from_millisecond(at.as_millis()).ok()?;
        Some(instant.to_zoned(self.zone.clone()).datetime())
    }

    /// The calendar day as `yyyymmdd`, which compares and groups like a number.
    pub fn day_key(&self, at: Timestamp) -> i32 {
        self.civil(at)
            .map_or(0, |time| i32::from(time.year()) * 10_000 + i32::from(time.month()) * 100 + i32::from(time.day()))
    }

    /// `14:05`.
    pub fn hour_minute(&self, at: Timestamp) -> String {
        self.civil(at).map_or_else(String::new, |time| format!("{:02}:{:02}", time.hour(), time.minute()))
    }

    /// `02/12/2026 14:05`, for tooltips.
    pub fn full(&self, at: Timestamp) -> String {
        self.civil(at).map_or_else(String::new, |time| {
            format!("{:02}/{:02}/{} {:02}:{:02}", time.day(), time.month(), time.year(), time.hour(), time.minute())
        })
    }

    /// How many calendar days before `now` the moment `at` falls (negative if it is ahead).
    fn days_ago(&self, at: Timestamp, now: Timestamp) -> Option<i32> {
        let then: Date = self.civil(at)?.date();
        let today: Date = self.civil(now)?.date();
        Some(then.until(today).ok()?.get_days())
    }

    fn date_text(&self, at: Timestamp) -> String {
        self.civil(at).map_or_else(String::new, |time| format!("{:02}/{:02}/{}", time.day(), time.month(), time.year()))
    }

    fn weekday(&self, at: Timestamp) -> Option<usize> {
        let day = self.civil(at)?.date().weekday().to_monday_zero_offset();
        usize::try_from(day).ok().filter(|day| *day < 7)
    }

    /// The label of a day separator in a conversation: "Hoje", "Ontem", a weekday, or the date.
    pub fn day_label(&self, at: Timestamp, now: Timestamp) -> String {
        match self.days_ago(at, now) {
            None => String::new(),
            Some(days) if days <= 0 => "Hoje".to_owned(),
            Some(1) => "Ontem".to_owned(),
            Some(2..=6) => self.weekday(at).map_or_else(|| self.date_text(at), |day| WEEKDAYS[day].to_owned()),
            Some(_) => self.date_text(at),
        }
    }

    /// The time on the right of a chat in the list: the hour today, then "Ontem",
    /// a short weekday, and the date once it is older than a week.
    pub fn list_stamp(&self, at: Timestamp, now: Timestamp) -> String {
        if at == Timestamp::ZERO {
            return String::new();
        }
        match self.days_ago(at, now) {
            None => String::new(),
            Some(days) if days <= 0 => self.hour_minute(at),
            Some(1) => "Ontem".to_owned(),
            Some(2..=6) => self.weekday(at).map_or_else(|| self.date_text(at), |day| WEEKDAYS_SHORT[day].to_owned()),
            Some(_) => self.date_text(at),
        }
    }
}

// ---------------------------------------------------------------------------
// Names and numbers
// ---------------------------------------------------------------------------

/// `+55 11 91234-5678` for a Brazilian number, `+` and the digits for any
/// other, and `None` for an address that is not a phone number at all.
pub fn phone_text(jid: &Jid) -> Option<String> {
    if jid.server() != "s.whatsapp.net" {
        return None;
    }
    let digits = jid.user();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(pretty_digits(digits))
}

/// Formats a phone number given as digits, as the account tab shows its own.
pub fn pretty_digits(digits: &str) -> String {
    let brazilian = digits.len() >= 12 && digits.len() <= 13 && digits.starts_with("55");
    if brazilian {
        let (area, rest) = digits[2..].split_at(2);
        let (head, tail) = rest.split_at(rest.len() - 4);
        return format!("+55 {area} {head}-{tail}");
    }
    format!("+{digits}")
}

/// The phone number of the person a chat is with, when it is known: written in the
/// chat's address, or found for an address that hides it.
pub fn chat_phone(chat: &Chat) -> Option<String> {
    phone_text(&chat.jid).or_else(|| {
        let digits = chat.phone.as_deref().filter(|digits| !digits.is_empty())?;
        Some(pretty_digits(digits))
    })
}

/// What a chat is called: the name, or else the number, or a generic word. An address
/// that hides the number is never shown: its digits mean nothing to a person, so the
/// last of them only tell two such chats apart.
pub fn chat_title(chat: &Chat) -> String {
    let named = chat.name.as_deref().map(str::trim).filter(|name| !name.is_empty());
    match named {
        Some(name) => name.to_owned(),
        None if chat.is_group => "Grupo sem nome".to_owned(),
        None => chat_phone(chat).unwrap_or_else(|| {
            let user = chat.jid.user();
            let tail: String = user.chars().skip(user.chars().count().saturating_sub(4)).collect();
            format!("Contato sem nome (…{tail})")
        }),
    }
}

/// Up to two letters for an avatar. A number or an empty name gives "#".
pub fn initials(title: &str) -> String {
    let letters: String = title
        .split_whitespace()
        .filter_map(|word| word.chars().find(|ch| ch.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() || title.trim_start().starts_with('+') { "#".to_owned() } else { letters }
}

/// A stable pick among `count` choices for an address, so a contact keeps its
/// avatar colour for good.
pub fn tint_index(jid: &Jid, count: usize) -> usize {
    // FNV-1a: tiny, and the same on every run, unlike the standard hasher.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in jid.as_str().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    (hash % count.max(1) as u64) as usize
}

/// What a message that is not plain text is called, in a preview or a bubble.
pub fn kind_label(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Text => "",
        MessageKind::Image => "Foto",
        MessageKind::Video => "Vídeo",
        MessageKind::Audio => "Áudio",
        MessageKind::Voice => "Mensagem de voz",
        MessageKind::Document => "Documento",
        MessageKind::Sticker => "Figurinha",
        MessageKind::Location => "Localização",
        MessageKind::Contact => "Contato",
        MessageKind::Poll => "Enquete",
        MessageKind::System => "Aviso do sistema",
        MessageKind::Revoked => "Mensagem apagada",
        MessageKind::Unsupported => "Mensagem que este aplicativo ainda não exibe",
    }
}

/// A web address written in a text: where it is (in characters, as a text is laid out)
/// and what opens when it is clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub chars: std::ops::Range<usize>,
    /// The same span in bytes, to cut the text with.
    pub bytes: std::ops::Range<usize>,
    pub url: String,
}

/// The web addresses in `text`: what starts with `http://`, `https://` or `www.` at
/// the start of a word and has something after it. Punctuation that ends a sentence is
/// not part of an address. Nothing else is a link: no other scheme is ever opened.
pub fn links(text: &str) -> Vec<Link> {
    const OPENERS: &[char] = &['(', '[', '{', '<', '"', '\'', '«', '“'];
    const CLOSERS: &[char] = &['.', ',', ';', ':', '!', '?', ')', ']', '}', '>', '"', '\'', '»', '”', '…'];
    let mut found = Vec::new();
    let mut chars = 0;
    let mut at = 0;
    for word in text.split_inclusive(char::is_whitespace) {
        let opened = word.trim_start_matches(OPENERS);
        let lead = &word[..word.len() - opened.len()];
        let address = opened.trim_end_matches(char::is_whitespace).trim_end_matches(CLOSERS);
        let lower = address.to_ascii_lowercase();
        let bare = lower.starts_with("www.");
        // An address has something after its start, and a bare one has a dot in its host.
        let real = match ["https://", "http://", "www."].iter().find_map(|start| lower.strip_prefix(start)) {
            Some(rest) => !rest.is_empty() && (!bare || rest.contains('.')),
            None => false,
        };
        if real {
            let url = if bare { format!("https://{address}") } else { address.to_owned() };
            let from = chars + lead.chars().count();
            let start = at + lead.len();
            found.push(Link { chars: from..from + address.chars().count(), bytes: start..start + address.len(), url });
        }
        chars += word.chars().count();
        at += word.len();
    }
    found
}

/// A text with the names of the people it points at written in, and where they are.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pointed {
    /// The text with names in it, when any was written; `None`: as it came.
    pub text: Option<String>,
    /// Where each "@somebody" is, in bytes of the text as shown.
    pub spans: Vec<std::ops::Range<usize>>,
}

/// Writes the names of the people a text points at. WhatsApp sends "@" and the digits of
/// the person's address (a phone number, or the number that hides it) and leaves the
/// name to whoever shows the message; `name_of` gives it for those digits. Somebody
/// unknown stays as sent, and is still somebody pointed at.
pub fn name_mentions(text: &str, mut name_of: impl FnMut(&str) -> Option<String>) -> Pointed {
    let bytes = text.as_bytes();
    let mut named = String::new();
    let mut spans = Vec::new();
    let (mut kept, mut at) = (0, 0);
    while let Some(found) = text[at..].find('@') {
        let start = at + found;
        let digits = bytes[start + 1..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        let end = start + 1 + digits;
        at = end;
        // An address has that many digits; and it is a word of its own, not a piece of
        // an e-mail or of a name.
        let before = text[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = text[end..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '@');
        if !(5..=20).contains(&digits) || !before || !after {
            continue;
        }
        named.push_str(&text[kept..start]);
        kept = end;
        let from = named.len();
        match name_of(&text[start + 1..end]).filter(|name| !name.trim().is_empty()) {
            Some(name) => {
                named.push('@');
                named.push_str(name.trim());
            }
            None => named.push_str(&text[start..end]),
        }
        spans.push(from..named.len());
    }
    named.push_str(&text[kept..]);
    Pointed { text: (named != text).then_some(named), spans }
}

/// The "@" word being written just before the cursor (a place in bytes): where its "@"
/// is and what was written after it. It starts a word and stays on one line.
pub fn pointing_word(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = text.get(..cursor)?;
    let at = before.rfind('@')?;
    let word = &before[at + 1..];
    let starts = before[..at].chars().next_back().is_none_or(char::is_whitespace);
    let fits = !word.contains('\n') && word.chars().count() <= 24 && !word.starts_with(char::is_whitespace);
    (starts && fits).then_some((at, word))
}

/// The name on a contact card, from the text it is kept as, also after the list has put
/// its lines in one: the number is the last word, "+" and digits.
pub fn card_name(text: &str) -> &str {
    let text = text.trim();
    match text.rsplit_once(char::is_whitespace) {
        Some((name, phone))
            if phone.len() > 1 && phone.starts_with('+') && phone[1..].bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name.trim()
        }
        _ => text,
    }
}

/// The one line under a chat's name: "Você: …" for what the user wrote last.
pub fn chat_preview(chat: &Chat) -> String {
    let last = chat.last_text.as_deref().map(|text| match chat.last_kind {
        // Of a contact card, the name: the number is under it.
        MessageKind::Contact => card_name(text),
        _ => text,
    });
    let body = match (chat.last_kind, last.map(str::trim).filter(|text| !text.is_empty())) {
        (MessageKind::Text, Some(text)) => text.to_owned(),
        (MessageKind::Text | MessageKind::System, None) => String::new(),
        (kind, Some(text)) => format!("{}: {text}", kind_label(kind)),
        (kind, None) => kind_label(kind).to_owned(),
    };
    if chat.last_from_me && !body.is_empty() { format!("Você: {body}") } else { body }
}

/// What state an account is in, as a short phrase for the list header, the tooltip
/// of its tile and the account window.
pub fn status_label(state: &zapspace_model::LinkState) -> &'static str {
    use zapspace_model::{BlockReason, LinkState, PairingPrompt};
    match state {
        LinkState::NotLinked => "Não vinculada",
        LinkState::Pairing(PairingPrompt::Qr(_)) => "Aguardando a leitura do QR code",
        LinkState::Pairing(PairingPrompt::Code(_)) => "Aguardando o código no celular",
        LinkState::Connecting => "Conectando…",
        LinkState::Online => "Conectada",
        LinkState::Reconnecting { .. } => "Reconectando…",
        LinkState::LoggedOut => "Desvinculada pelo celular",
        LinkState::Blocked(BlockReason::TemporaryBan) => "Restringida pelo WhatsApp",
        LinkState::Blocked(BlockReason::ClientOutdated) => "Versão do ZapSpace antiga",
        LinkState::Blocked(BlockReason::Other(_)) => "Bloqueada",
        LinkState::Stopped => "Pausada",
    }
}

/// The first letter of a name, in capitals: what an account's tile shows.
pub fn first_letter(label: &str) -> String {
    label.chars().find(|ch| ch.is_alphanumeric()).map_or_else(|| "#".to_owned(), |ch| ch.to_uppercase().collect())
}

/// A keyboard shortcut the way the system writes it: "⌘F" and "⇧⌘Z" on the Mac,
/// "Ctrl+F" and "Ctrl+Shift+Z" elsewhere. egui's `Modifiers::COMMAND`, which every
/// shortcut of the window uses, is the Command key on the Mac and Ctrl elsewhere.
pub fn shortcut(shift: bool, key: &str) -> String {
    shortcut_for(cfg!(target_os = "macos"), shift, key)
}

fn shortcut_for(mac: bool, shift: bool, key: &str) -> String {
    match (mac, shift) {
        (true, false) => format!("⌘{key}"),
        (true, true) => format!("⇧⌘{key}"),
        (false, false) => format!("Ctrl+{key}"),
        (false, true) => format!("Ctrl+Shift+{key}"),
    }
}

/// How many unread chats a badge shows: "99+" past two digits.
pub fn badge_text(count: u32) -> String {
    if count > 99 { "99+".to_owned() } else { count.to_string() }
}

/// A size the way Finder says it: decimal units and a comma, "840 KB", "2,4 MB".
pub fn bytes_text(bytes: u64) -> String {
    let show = |value: f64, unit: &str| {
        // Whole numbers from ten up (and for KB), one decimal below that.
        let shown = if unit == "KB" || value >= 10.0 { value.round() } else { (value * 10.0).round() / 10.0 };
        (
            shown,
            if shown.fract() == 0.0 {
                format!("{shown:.0} {unit}")
            } else {
                format!("{shown:.1} {unit}").replace('.', ",")
            },
        )
    };
    if bytes < 1_000 {
        return format!("{bytes} bytes");
    }
    for (unit, scale) in [("KB", 1e3), ("MB", 1e6)] {
        let (shown, text) = show(bytes as f64 / scale, unit);
        if shown < 1_000.0 {
            return text;
        }
    }
    show(bytes as f64 / 1e9, "GB").1
}

/// How long an audio or a video lasts: "0:07", "12:30", "1:02:03".
pub fn duration_text(millis: u32) -> String {
    let seconds = millis.saturating_add(500) / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// What a document is, in a few letters, from its name or else its type: "PDF", "XLSX".
pub fn file_type(name: Option<&str>, mime: &str) -> String {
    let extension = name.and_then(|name| name.rsplit_once('.')).map(|(_, extension)| extension).filter(|extension| {
        (1..=5).contains(&extension.len()) && extension.chars().all(|ch| ch.is_ascii_alphanumeric())
    });
    if let Some(extension) = extension {
        return extension.to_ascii_uppercase();
    }
    match mime.split(';').next().unwrap_or_default().trim() {
        "application/pdf" => "PDF",
        "application/zip" => "ZIP",
        "text/plain" => "TXT",
        "text/csv" => "CSV",
        _ => "Arquivo",
    }
    .to_owned()
}

/// The line under a document's name: "PDF · 2,4 MB". The size is left out when the sender did not say.
pub fn file_detail(name: Option<&str>, mime: &str, size: u64) -> String {
    let kind = file_type(name, mime);
    if size == 0 { kind } else { format!("{kind} · {}", bytes_text(size)) }
}

/// What a delivery mark means, for a tooltip.
pub fn status_text(status: DeliveryStatus) -> &'static str {
    match status {
        DeliveryStatus::Pending => "Aguardando conexão para enviar",
        DeliveryStatus::Sent => "Enviada",
        DeliveryStatus::Delivered => "Entregue",
        DeliveryStatus::Read => "Lida",
        DeliveryStatus::Played => "Reproduzida",
        DeliveryStatus::Failed => "Não foi possível enviar",
    }
}

// ---------------------------------------------------------------------------
// Searching
// ---------------------------------------------------------------------------

/// Lower case with the accents of Portuguese (and a few neighbours) removed, so
/// "joao" finds "João". The engine's own search ignores accents the same way.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().flat_map(char::to_lowercase) {
        out.push(match ch {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        });
    }
    out
}

/// Whether every word of the folded `query` appears in the folded `text`.
pub fn contains_all_words(text: &str, query: &str) -> bool {
    query.split_whitespace().all(|word| text.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 24 * HOUR;

    #[test]
    fn a_shortcut_is_written_the_way_each_system_writes_it() {
        assert_eq!(shortcut_for(true, false, "F"), "⌘F");
        assert_eq!(shortcut_for(true, true, "Z"), "⇧⌘Z");
        assert_eq!(shortcut_for(false, false, "F"), "Ctrl+F");
        assert_eq!(shortcut_for(false, true, "Z"), "Ctrl+Shift+Z");
    }

    /// 2026-12-02 15:00 UTC, a Wednesday.
    fn now() -> Timestamp {
        Timestamp::from_millis(1_796_223_600_000)
    }

    fn chat(name: Option<&str>, jid: &str) -> Chat {
        Chat {
            jid: Jid::new(jid),
            name: name.map(str::to_owned),
            is_group: jid.ends_with("@g.us"),
            last_timestamp: now(),
            last_kind: MessageKind::Text,
            last_text: Some("oi".into()),
            last_from_me: false,
            unread: 0,
            pinned: false,
            archived: false,
            muted_until: None,
            phone: None,
        }
    }

    #[test]
    fn sizes_read_like_finder_says_them() {
        assert_eq!(bytes_text(0), "0 bytes");
        assert_eq!(bytes_text(999), "999 bytes");
        assert_eq!(bytes_text(1_000), "1 KB");
        assert_eq!(bytes_text(840_400), "840 KB");
        assert_eq!(bytes_text(999_999), "1 MB", "it does not say 1000 KB");
        assert_eq!(bytes_text(1_000_000), "1 MB");
        assert_eq!(bytes_text(2_400_000), "2,4 MB");
        assert_eq!(bytes_text(24_400_000), "24 MB");
        assert_eq!(bytes_text(1_250_000_000), "1,3 GB");
        assert_eq!(bytes_text(u64::MAX), "18446744074 GB");
    }

    #[test]
    fn durations_read_as_a_clock() {
        assert_eq!(duration_text(0), "0:00");
        assert_eq!(duration_text(7_400), "0:07");
        assert_eq!(duration_text(7_600), "0:08");
        assert_eq!(duration_text(65_000), "1:05");
        assert_eq!(duration_text(750_000), "12:30");
        assert_eq!(duration_text(3_723_000), "1:02:03");
        assert_eq!(duration_text(u32::MAX), "1193:02:47");
    }

    #[test]
    fn the_test_clock_is_the_day_we_think_it_is() {
        let clock = Clock::utc();
        assert_eq!(clock.day_key(now()), 2026 * 10_000 + 12 * 100 + 2);
        assert_eq!(clock.hour_minute(now()), "15:00");
        assert_eq!(clock.full(now()), "02/12/2026 15:00");
        assert_eq!(clock.weekday(now()), Some(2), "a Wednesday");
    }

    #[test]
    fn day_labels_follow_the_calendar_not_24_hour_blocks() {
        let clock = Clock::utc();
        let at = |millis: i64| Timestamp::from_millis(now().as_millis() + millis);
        assert_eq!(clock.day_label(now(), now()), "Hoje");
        // 00:30 today is 14.5 hours back and still "Hoje"; 23:30 yesterday is only 15.5 hours back and already "Ontem".
        assert_eq!(clock.day_label(at(-(14 * HOUR + HOUR / 2)), now()), "Hoje");
        assert_eq!(clock.day_label(at(-(15 * HOUR + HOUR / 2)), now()), "Ontem");
        assert_eq!(clock.day_label(at(-2 * DAY), now()), "Segunda-feira");
        assert_eq!(clock.day_label(at(-6 * DAY), now()), "Quinta-feira");
        assert_eq!(clock.day_label(at(-7 * DAY), now()), "25/11/2026");
        // A message stamped slightly in the future (clock skew) is today's.
        assert_eq!(clock.day_label(at(HOUR), now()), "Hoje");
    }

    #[test]
    fn the_list_stamp_is_short() {
        let clock = Clock::utc();
        let at = |millis: i64| Timestamp::from_millis(now().as_millis() + millis);
        assert_eq!(clock.list_stamp(at(-HOUR), now()), "14:00");
        assert_eq!(clock.list_stamp(at(-DAY), now()), "Ontem");
        assert_eq!(clock.list_stamp(at(-3 * DAY), now()), "Dom");
        assert_eq!(clock.list_stamp(at(-30 * DAY), now()), "02/11/2026");
        assert_eq!(clock.list_stamp(Timestamp::ZERO, now()), "");
    }

    #[test]
    fn day_keys_order_like_dates() {
        let clock = Clock::utc();
        let earlier = Timestamp::from_millis(now().as_millis() - 40 * DAY);
        assert!(clock.day_key(earlier) < clock.day_key(now()));
        assert_eq!(clock.day_key(Timestamp::from_millis(i64::MAX)), 0, "out of range does not panic");
    }

    #[test]
    fn brazilian_numbers_are_grouped_and_others_are_not() {
        assert_eq!(phone_text(&Jid::new("5511912345678@s.whatsapp.net")).as_deref(), Some("+55 11 91234-5678"));
        assert_eq!(phone_text(&Jid::new("551133334444@s.whatsapp.net")).as_deref(), Some("+55 11 3333-4444"));
        assert_eq!(phone_text(&Jid::new("14155550123@s.whatsapp.net")).as_deref(), Some("+14155550123"));
        assert_eq!(phone_text(&Jid::new("5511912345678:7@s.whatsapp.net")).as_deref(), Some("+55 11 91234-5678"));
        assert_eq!(phone_text(&Jid::new("120363025@g.us")), None);
        assert_eq!(phone_text(&Jid::new("99887766@lid")), None);
        assert_eq!(pretty_digits("5511900000001"), "+55 11 90000-0001");
    }

    #[test]
    fn a_chat_is_called_by_its_name_then_its_number() {
        assert_eq!(chat_title(&chat(Some("  Ana Souza "), "5511911110001@s.whatsapp.net")), "Ana Souza");
        assert_eq!(chat_title(&chat(None, "5511911110001@s.whatsapp.net")), "+55 11 91111-0001");
        assert_eq!(chat_title(&chat(Some(" "), "5511911110001@s.whatsapp.net")), "+55 11 91111-0001");
        assert_eq!(chat_title(&chat(None, "120363025@g.us")), "Grupo sem nome");
        // An address that hides the number is never shown as if it were one.
        let mut hidden = chat(None, "79595088924837@lid");
        assert_eq!(chat_title(&hidden), "Contato sem nome (…4837)");
        hidden.phone = Some("5511911110001".into());
        assert_eq!(chat_title(&hidden), "+55 11 91111-0001");
        assert_eq!(chat_phone(&hidden).as_deref(), Some("+55 11 91111-0001"));
        hidden.name = Some("Carla Obras".into());
        assert_eq!(chat_title(&hidden), "Carla Obras");
    }

    #[test]
    fn a_tile_shows_the_first_letter_of_the_name() {
        assert_eq!(first_letter("Empresa"), "E");
        assert_eq!(first_letter("  óbvio"), "Ó");
        assert_eq!(first_letter("2º celular"), "2");
        assert_eq!(first_letter("..."), "#");
        assert_eq!(first_letter(""), "#");
    }

    #[test]
    fn every_state_of_an_account_has_a_phrase() {
        use zapspace_model::{BlockReason, LinkState, PairingPrompt};
        assert_eq!(status_label(&LinkState::Online), "Conectada");
        assert_eq!(status_label(&LinkState::Stopped), "Pausada");
        assert_eq!(status_label(&LinkState::Reconnecting { attempt: 2 }), "Reconectando…");
        assert_eq!(
            status_label(&LinkState::Pairing(PairingPrompt::Code("ABCD-1234".into()))),
            "Aguardando o código no celular"
        );
        assert_eq!(status_label(&LinkState::Blocked(BlockReason::Other("x".into()))), "Bloqueada");
    }

    #[test]
    fn web_addresses_are_found_where_they_are_and_nothing_else_is_a_link() {
        let text = "Olá, veja https://exemplo.com/a?b=1, e também (www.site.com.br). Não: ftp://x.y file:///etc javascript:alert(1) www. http://";
        let found = links(text);
        let urls: Vec<&str> = found.iter().map(|link| link.url.as_str()).collect();
        assert_eq!(urls, ["https://exemplo.com/a?b=1", "https://www.site.com.br"]);
        assert_eq!(&text[found[0].bytes.clone()], "https://exemplo.com/a?b=1");
        assert_eq!(&text[found[1].bytes.clone()], "www.site.com.br");
        // Characters, not bytes: "Olá" has an accent before the first address.
        let cut: String = text.chars().skip(found[0].chars.start).take(found[0].chars.len()).collect();
        assert_eq!(cut, "https://exemplo.com/a?b=1");
        assert_eq!(links("HTTPS://Exemplo.com\nwww.a.b")[1].chars, 20..27);
        assert!(links("sem endereço aqui. nem aqui: a.b.c").is_empty());
    }

    #[test]
    fn initials_come_from_the_first_two_words() {
        assert_eq!(initials("Ana Souza"), "AS");
        assert_eq!(initials("ana"), "A");
        assert_eq!(initials("Maria da Silva"), "MD");
        assert_eq!(initials("  élcio  "), "É");
        assert_eq!(initials("+55 11 91111-0001"), "#");
        assert_eq!(initials(""), "#");
        assert_eq!(initials("😀 Time"), "T");
    }

    #[test]
    fn a_contact_keeps_its_colour() {
        let jid = Jid::new("5511911110001@s.whatsapp.net");
        assert_eq!(tint_index(&jid, 8), tint_index(&jid, 8));
        assert!(tint_index(&jid, 8) < 8);
        assert_eq!(tint_index(&jid, 0), 0, "no choices does not divide by zero");
        let spread: std::collections::HashSet<usize> =
            (0..40).map(|n| tint_index(&Jid::new(format!("55119111100{n:02}@s.whatsapp.net")), 8)).collect();
        assert!(spread.len() >= 5, "colours are spread out: {spread:?}");
    }

    #[test]
    fn previews_say_what_the_last_message_was() {
        let mut item = chat(Some("Ana"), "5511911110001@s.whatsapp.net");
        item.last_text = Some("Bom dia".into());
        assert_eq!(chat_preview(&item), "Bom dia");
        item.last_from_me = true;
        assert_eq!(chat_preview(&item), "Você: Bom dia");
        item.last_kind = MessageKind::Image;
        item.last_text = None;
        assert_eq!(chat_preview(&item), "Você: Foto");
        item.last_text = Some("a vista".into());
        assert_eq!(chat_preview(&item), "Você: Foto: a vista");
        item.last_kind = MessageKind::Text;
        item.last_text = None;
        assert_eq!(chat_preview(&item), "");
    }

    #[test]
    fn badges_stop_at_ninety_nine() {
        assert_eq!(badge_text(0), "0");
        assert_eq!(badge_text(99), "99");
        assert_eq!(badge_text(100), "99+");
    }

    #[test]
    fn folding_ignores_case_and_accents() {
        assert_eq!(fold("João Antônio da Conceição"), "joao antonio da conceicao");
        assert_eq!(fold("ÁÉÍÓÚ Ç Ñ"), "aeiou c n");
        assert!(contains_all_words(&fold("Reunião de planejamento"), &fold("REUNIAO plane")));
        assert!(!contains_all_words(&fold("Reunião de planejamento"), &fold("reuniao almoço")));
        assert!(contains_all_words("qualquer coisa", ""), "an empty query matches everything");
    }

    #[test]
    fn a_document_says_what_it_is_and_how_big() {
        assert_eq!(file_detail(Some("Contrato final.pdf"), "application/pdf", 2_400_000), "PDF · 2,4 MB");
        assert_eq!(file_detail(Some("planilha.XLSX"), "", 48_000), "XLSX · 48 KB");
        assert_eq!(file_detail(Some("sem extensão"), "application/pdf", 0), "PDF", "no size, no dot");
        assert_eq!(file_detail(None, "application/octet-stream", 900), "Arquivo · 900 bytes");
        assert_eq!(file_detail(Some(".bashrc"), "text/plain; charset=utf-8", 10), "TXT · 10 bytes");
        assert_eq!(file_detail(Some("backup.tar.gz"), "", 5_000), "GZ · 5 KB", "the last extension is the one");
        assert_eq!(file_detail(Some("arquivo."), "", 0), "Arquivo");
        assert_eq!(file_detail(Some("a.coisamuitolonga"), "", 0), "Arquivo", "not an extension");
    }

    #[test]
    fn the_word_after_an_at_sign_is_found_where_the_cursor_is() {
        assert_eq!(pointing_word("oi @car", 7), Some((3, "car")));
        assert_eq!(pointing_word("@", 1), Some((0, "")));
        assert_eq!(pointing_word("oi @Carla Di, tudo bem", 12), Some((3, "Carla Di")));
        // An address, a word on another line, a cursor before the sign.
        assert_eq!(pointing_word("ana@casa", 8), None);
        assert_eq!(pointing_word("@ana\ntudo", 9), None);
        assert_eq!(pointing_word("oi @car", 2), None);
        assert_eq!(pointing_word("@ ana", 5), None);
        // Not in the middle of a letter.
        assert_eq!(pointing_word("@é", 2), None);
    }

    #[test]
    fn people_pointed_at_are_written_by_name() {
        let name_of = |digits: &str| match digits {
            "196847041777902" => Some("Luciana Cunha".to_owned()),
            "5511988887777" => Some(" Bruno ".to_owned()),
            _ => None,
        };
        let named = |text: &str| name_mentions(text, name_of);
        let pointed = named("@196847041777902 está jogando, @5511988887777!");
        let text = pointed.text.unwrap();
        assert_eq!(text, "@Luciana Cunha está jogando, @Bruno!");
        let marked: Vec<&str> = pointed.spans.iter().map(|span| &text[span.clone()]).collect();
        assert_eq!(marked, ["@Luciana Cunha", "@Bruno"]);
        // Somebody unknown stays as sent, next to somebody known, and is marked too.
        let pointed = named("oi @5511900000000 e @5511988887777");
        assert_eq!(pointed.text.as_deref(), Some("oi @5511900000000 e @Bruno"));
        assert_eq!(pointed.spans, [3..17, 20..26]);
        assert_eq!(named("oi @5511900000000"), Pointed { text: None, spans: std::iter::once(3..17).collect() });
        // Nobody is pointed at: nothing to write and nothing to mark.
        assert_eq!(named("sem ninguém aqui @ nem @123"), Pointed::default());
        // An e-mail, a longer word and a number too long are not people.
        assert_eq!(named("ana@5511988887777 e @5511988887777abc"), Pointed::default());
        assert_eq!(name_mentions("@123456789012345678901", |_| Some("x".into())), Pointed::default());
        assert_eq!(named("é @5511988887777").text.as_deref(), Some("é @Bruno"));
    }
}
