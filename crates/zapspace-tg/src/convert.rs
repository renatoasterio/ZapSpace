//! Telegram's messages as the rest of the program knows a message.
//!
//! Everything here is a plain function of what the server said: no network, no
//! clock, nothing kept. What a message needs from elsewhere (the message it
//! answers) is told apart, for the session to fill in.

use grammers_client::tl;
use zapspace_model::{
    Button, ButtonAction, CallOutcome, CallRecord, DeliveryStatus, Extra, Jid, Keyboard, LinkPreview, MediaInfo,
    Message, MessageId, MessageKind, Reaction, Span, SpanStyle, Timestamp, card_text, markup,
};
use zapspace_wa::Sponsored;

use crate::media::{FileRef, Note, waveform};
use crate::peers::{Book, dialog_id};

/// A message, and what it points at that it does not carry.
pub struct Parsed {
    pub message: Message,
    /// The message it answers: in the same chat, unless `answers_in` says another.
    pub answers: Option<i32>,
    /// The chat the answered message is in, when it is not the one of the answer: a
    /// message of a group answered in private.
    pub answers_in: Option<Jid>,
    /// The part of the answered message that was picked, when one was.
    pub answered_text: Option<String>,
    pub reactions: Option<Vec<Reaction>>,
}

/// The id a message has in the archive: Telegram's number, in decimal.
pub fn id_of(number: i32) -> MessageId {
    MessageId::new(number.to_string())
}

/// The number behind an id of the archive, when it is one Telegram gave.
pub fn number_of(id: &MessageId) -> Option<i32> {
    id.as_str().parse().ok().filter(|number| *number > 0)
}

/// When a message was sent. Telegram counts in seconds; the last three digits of the
/// message's number keep the order of what was sent within one.
pub fn moment(date: i32, id: i32) -> Timestamp {
    Timestamp::from_millis(i64::from(date) * 1000 + i64::from(id.rem_euclid(1000)))
}

fn non_empty(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// Turns one message of the server into ours. `None` for what is no message to show:
/// an empty slot, a chat that is not known, a notice that says nothing.
pub fn message(raw: &tl::enums::Message, book: &Book<'_>) -> Option<Parsed> {
    match raw {
        tl::enums::Message::Empty(_) => None,
        tl::enums::Message::Message(message) => Some(plain(message, book)?),
        tl::enums::Message::Service(service) => notice(service, book),
    }
}

/// Who wrote a message: the address, the name when this answer tells it, and whether
/// it was the account itself.
fn author(from: Option<&tl::enums::Peer>, out: bool, chat: &Jid, book: &Book<'_>) -> (Jid, Option<String>, bool) {
    let me = tl::enums::Peer::User(tl::types::PeerUser { user_id: book.me });
    let from = match from {
        Some(from) => Some(from),
        // In a private chat nobody is named: it is one of the two.
        None if chat.is_person() && out => Some(&me),
        None => None,
    };
    match from {
        Some(from) => {
            let jid = book.jid(from).unwrap_or_else(|| chat.clone());
            let mine = out || matches!(from, tl::enums::Peer::User(user) if user.user_id == book.me);
            (jid, book.name(from), mine)
        }
        // A post of a channel, or a private message of the other side.
        None => (chat.clone(), None, out),
    }
}

fn plain(message: &tl::types::Message, book: &Book<'_>) -> Option<Parsed> {
    let chat = book.jid(&message.peer_id)?;
    let (sender, sender_name, from_me) = author(message.from_id.as_ref(), message.out, &chat, book);
    let caption = non_empty(&message.message);
    let mut link = None;
    let (kind, text, media, file) = match &message.media {
        None | Some(tl::enums::MessageMedia::Empty) => (MessageKind::Text, caption, None, None),
        // The page of an address is the service's: it comes with the words, and its
        // picture is brought from the service like any other file of the message.
        Some(tl::enums::MessageMedia::WebPage(media)) => {
            let (page, picture) = page(&media.webpage).unzip();
            link = page;
            (MessageKind::Text, caption, None, picture.flatten())
        }
        Some(media) => attachment(media, caption),
    };
    let answers_in = match &message.reply_to {
        Some(tl::enums::MessageReplyHeader::Header(header)) => {
            header.reply_to_peer_id.as_ref().and_then(|peer| book.jid(peer)).filter(|elsewhere| *elsewhere != chat)
        }
        _ => None,
    };
    let (answers, answered_text, topic) = match &message.reply_to {
        Some(tl::enums::MessageReplyHeader::Header(header)) => {
            let text = header.quote_text.as_deref().and_then(non_empty);
            match (header.forum_topic, header.reply_to_top_id, header.reply_to_msg_id) {
                // Under a topic, the topic is named where an answered message would be.
                (true, None, topic) => (None, None, topic),
                (true, Some(topic), answered) => (answered, text, Some(topic)),
                (false, _, answered) => (answered, text, None),
            }
        }
        _ => (None, None, None),
    };
    let chat = crate::peers::place(chat, topic, book);
    let (buttons, keyboard) = message.reply_markup.as_ref().map(markup).unwrap_or_default();
    let extra = Extra {
        spans: match (&text, &message.entities) {
            (Some(text), Some(entities)) if kind != MessageKind::Contact => spans(text, entities),
            _ => Vec::new(),
        },
        buttons,
        keyboard,
        views: message.views.and_then(|views| u32::try_from(views).ok()),
        topic: None,
        signature: message.post_author.as_deref().and_then(non_empty),
        link: link.map(Box::new),
        bare_link: false,
        once: None,
    };
    let note = Note { chat: dialog_id(&chat)?, message: message.id, file };
    Some(Parsed {
        message: Message {
            id: id_of(message.id),
            chat,
            sender,
            sender_name,
            from_me,
            timestamp: moment(message.date, message.id),
            kind,
            text,
            status: if from_me { DeliveryStatus::Sent } else { DeliveryStatus::Delivered },
            edited: message.edit_date.is_some() && !message.edit_hide,
            forwarded: message.fwd_from.is_some(),
            media,
            raw: Some(note.encode()),
            quote: None,
            extra: extra.or_none(),
        },
        answers,
        answers_in,
        answered_text,
        reactions: message.reactions.as_ref().map(reactions),
    })
}

type Attachment = (MessageKind, Option<String>, Option<MediaInfo>, Option<FileRef>);

/// What a message carries besides its words.
fn attachment(media: &tl::enums::MessageMedia, caption: Option<String>) -> Attachment {
    use tl::enums::MessageMedia as Media;
    // What cannot be shown still shows the words that came with it.
    let unknown = |caption: Option<String>| match caption {
        Some(caption) => (MessageKind::Text, Some(caption), None, None),
        None => (MessageKind::Unsupported, None, None, None),
    };
    match media {
        Media::Photo(photo) => match &photo.photo {
            Some(tl::enums::Photo::Photo(photo)) => match FileRef::of_photo(photo) {
                Some((file, width, height)) => {
                    let info = MediaInfo {
                        mime: "image/jpeg".to_owned(),
                        size: file.size,
                        width,
                        height,
                        thumbnail: cached_thumbnail(&photo.sizes),
                        ..MediaInfo::default()
                    };
                    (MessageKind::Image, caption, Some(info), Some(file))
                }
                None => unknown(caption),
            },
            // A photo that erased itself after it was seen.
            _ => unknown(caption),
        },
        Media::Document(document) => match &document.document {
            Some(tl::enums::Document::Document(file)) => of_document(file, caption),
            _ => unknown(caption),
        },
        Media::Contact(contact) => {
            let name = format!("{} {}", contact.first_name, contact.last_name);
            (MessageKind::Contact, Some(card_text(&name, &contact.phone_number)), None, None)
        }
        Media::Geo(_) | Media::GeoLive(_) => (MessageKind::Location, caption, None, None),
        Media::Venue(venue) => {
            (MessageKind::Location, non_empty(&venue.title).or_else(|| non_empty(&venue.address)), None, None)
        }
        Media::Poll(poll) => {
            let tl::enums::Poll::Poll(asked) = &poll.poll;
            let tl::enums::TextWithEntities::Entities(question) = &asked.question;
            (MessageKind::Poll, non_empty(&question.text), None, None)
        }
        Media::Dice(dice) => (MessageKind::Text, non_empty(&dice.emoticon), None, None),
        _ => unknown(caption),
    }
}

/// How wide and tall the picture of a page is asked for, at most.
const PAGE_PICTURE_SIDE: i32 = 320;

/// The page the service made of an address, and where its picture is when there is
/// one to bring. One the service is still making, or has nothing to say of, is none.
pub fn page(webpage: &tl::enums::WebPage) -> Option<(LinkPreview, Option<FileRef>)> {
    let tl::enums::WebPage::Page(page) = webpage else { return None };
    let said = |text: &Option<String>| text.as_deref().and_then(non_empty);
    let title = said(&page.title).or_else(|| said(&page.site_name)).or_else(|| non_empty(&page.display_url))?;
    let photo = match &page.photo {
        Some(tl::enums::Photo::Photo(photo)) => Some(photo),
        _ => None,
    };
    let within = photo.and_then(|photo| FileRef::of_photo_within(photo, PAGE_PICTURE_SIDE));
    // With nothing of that size to bring, the small one that came inside is all there is.
    let (thumbnail, size, file) = match within {
        Some((file, width, height)) => (None, Some((width, height)), Some(file)),
        None => (photo.and_then(|photo| cached_thumbnail(&photo.sizes)), None, None),
    };
    let preview =
        LinkPreview { url: page.url.clone(), title, description: said(&page.description), thumbnail, size }.kept()?;
    Some((preview, file))
}

/// A small preview that came whole inside the message, when one did.
fn cached_thumbnail(sizes: &[tl::enums::PhotoSize]) -> Option<Vec<u8>> {
    sizes.iter().find_map(|size| match size {
        tl::enums::PhotoSize::PhotoCachedSize(cached) if !cached.bytes.is_empty() => Some(cached.bytes.clone()),
        _ => None,
    })
}

fn of_document(document: &tl::types::Document, caption: Option<String>) -> Attachment {
    use tl::enums::DocumentAttribute as Attribute;
    let mut info = MediaInfo {
        mime: document.mime_type.clone(),
        size: u64::try_from(document.size).unwrap_or(0),
        thumbnail: document.thumbs.as_deref().and_then(cached_thumbnail),
        ..MediaInfo::default()
    };
    let (mut sticker, mut voice, mut audio, mut video) = (None, false, false, false);
    let pixels = |value: i32| u32::try_from(value).unwrap_or(0);
    for attribute in &document.attributes {
        match attribute {
            Attribute::ImageSize(size) => (info.width, info.height) = (pixels(size.w), pixels(size.h)),
            Attribute::Animated => info.animated = true,
            Attribute::Sticker(attribute) => sticker = Some(attribute.alt.clone()),
            Attribute::CustomEmoji(attribute) => sticker = Some(attribute.alt.clone()),
            Attribute::Video(attribute) => {
                video = true;
                (info.width, info.height) = (pixels(attribute.w), pixels(attribute.h));
                info.duration_ms = (attribute.duration.max(0.0) * 1000.0) as u32;
            }
            Attribute::Audio(attribute) => {
                audio = true;
                voice = attribute.voice;
                info.duration_ms = u32::try_from(attribute.duration).unwrap_or(0).saturating_mul(1000);
                info.waveform = attribute.waveform.as_deref().and_then(waveform);
            }
            Attribute::Filename(name) => info.file_name = non_empty(&name.file_name),
            Attribute::HasStickers => {}
        }
    }
    let file = Some(FileRef::of_document(document));
    if let Some(emoji) = sticker {
        // Only still stickers are pictures this program draws; the moving ones (TGS,
        // WebM) are told by the emoji they stand for.
        return if document.mime_type == "image/webp" {
            info.file_name = None;
            (MessageKind::Sticker, None, Some(info), file)
        } else {
            match non_empty(&emoji) {
                Some(emoji) => (MessageKind::Text, Some(emoji), None, None),
                None => (MessageKind::Unsupported, None, None, None),
            }
        };
    }
    let kind = if voice {
        MessageKind::Voice
    } else if audio {
        MessageKind::Audio
    } else if video {
        MessageKind::Video
    } else if document.mime_type == "image/jpeg" || document.mime_type == "image/png" {
        // A picture sent "as a file" keeps its name and is opened as a document.
        MessageKind::Document
    } else {
        MessageKind::Document
    };
    if kind != MessageKind::Document && kind != MessageKind::Audio {
        info.file_name = None;
    }
    (kind, caption, Some(info), file)
}

/// The formatting of a text. Telegram counts in UTF-16 units; ours are bytes of the
/// UTF-8 text.
pub fn spans(text: &str, entities: &[tl::enums::MessageEntity]) -> Vec<Span> {
    use tl::enums::MessageEntity as Entity;
    // Where each UTF-16 unit starts, in bytes.
    let mut starts = Vec::with_capacity(text.len() + 1);
    for (byte, letter) in text.char_indices() {
        starts.extend(std::iter::repeat_n(byte, letter.len_utf16()));
    }
    starts.push(text.len());
    let byte_at = |unit: i64| starts.get(usize::try_from(unit).unwrap_or(usize::MAX)).copied().unwrap_or(text.len());
    entities
        .iter()
        .filter_map(|entity| {
            let (offset, length, style) = match entity {
                Entity::Bold(e) => (e.offset, e.length, SpanStyle::Bold),
                Entity::Italic(e) => (e.offset, e.length, SpanStyle::Italic),
                Entity::Underline(e) => (e.offset, e.length, SpanStyle::Underline),
                Entity::Strike(e) => (e.offset, e.length, SpanStyle::Strike),
                Entity::Code(e) => (e.offset, e.length, SpanStyle::Code),
                Entity::Pre(e) => (e.offset, e.length, SpanStyle::Pre),
                Entity::Spoiler(e) => (e.offset, e.length, SpanStyle::Spoiler),
                Entity::Blockquote(e) => (e.offset, e.length, SpanStyle::Quote),
                Entity::TextUrl(e) => (e.offset, e.length, SpanStyle::Link(e.url.clone())),
                Entity::Mention(e) => (e.offset, e.length, SpanStyle::Mention),
                Entity::MentionName(e) => (e.offset, e.length, SpanStyle::Mention),
                Entity::BotCommand(e) => (e.offset, e.length, SpanStyle::Command),
                Entity::Url(e) => (e.offset, e.length, SpanStyle::Url),
                Entity::Email(e) => (e.offset, e.length, SpanStyle::Url),
                _ => return None,
            };
            let start = byte_at(i64::from(offset));
            let end = byte_at(i64::from(offset) + i64::from(length));
            (end > start).then(|| Span {
                start: u32::try_from(start).unwrap_or(u32::MAX),
                len: u32::try_from(end - start).unwrap_or(0),
                style,
            })
        })
        .collect()
}

/// The formatting of a text as the service takes it: the other way round of [`spans`].
/// What the service has no name for in a message that is sent (an address, a name
/// pointed at: it finds those itself) is left out.
pub fn entities(text: &str, spans: &[Span]) -> Vec<tl::enums::MessageEntity> {
    use tl::types as t;
    // How many UTF-16 units come before a byte of the text.
    let units = |byte: u32| {
        let mut byte = (byte as usize).min(text.len());
        while !text.is_char_boundary(byte) {
            byte -= 1;
        }
        i32::try_from(text[..byte].encode_utf16().count()).unwrap_or(i32::MAX)
    };
    spans
        .iter()
        .filter_map(|span| {
            let offset = units(span.start);
            let length = units(span.start.saturating_add(span.len)) - offset;
            if length <= 0 {
                return None;
            }
            Some(match span.style {
                SpanStyle::Bold => t::MessageEntityBold { offset, length }.into(),
                SpanStyle::Italic => t::MessageEntityItalic { offset, length }.into(),
                SpanStyle::Underline => t::MessageEntityUnderline { offset, length }.into(),
                SpanStyle::Strike => t::MessageEntityStrike { offset, length }.into(),
                SpanStyle::Code => t::MessageEntityCode { offset, length }.into(),
                SpanStyle::Pre => t::MessageEntityPre { offset, length, language: String::new() }.into(),
                SpanStyle::Spoiler => t::MessageEntitySpoiler { offset, length }.into(),
                SpanStyle::Quote => t::MessageEntityBlockquote { collapsed: false, offset, length }.into(),
                SpanStyle::Link(_) | SpanStyle::Mention | SpanStyle::Command | SpanStyle::Url => return None,
            })
        })
        .collect()
}

/// Words typed with the signs that dress them ("*bold*"), as the service takes them:
/// without the signs, with what they say beside the words. The lines of a list stay as
/// they were typed: the service has no lists. `None` when no sign counts, and the words
/// go as they are.
pub fn signed(text: &str) -> Option<(String, Vec<Span>, Vec<tl::enums::MessageEntity>)> {
    let marked = markup::read(text, markup::Lists::Kept)?;
    let entities = entities(&marked.text, &marked.spans);
    Some((marked.text, marked.spans, entities))
}

/// The buttons under a message and the keyboard it puts over the box, if any.
pub fn markup(markup: &tl::enums::ReplyMarkup) -> (Vec<Vec<Button>>, Option<Keyboard>) {
    use tl::enums::{ButtonType, InlineButtonType as Inline, ReplyMarkup as Markup};
    match markup {
        Markup::ReplyInlineMarkup(inline) => {
            let rows = inline
                .rows
                .iter()
                .map(|tl::enums::KeyboardInlineButtonRow::Row(row)| {
                    row.buttons
                        .iter()
                        .map(|tl::enums::KeyboardInlineButton::Button(button)| Button {
                            text: button.text.clone(),
                            action: match &button.r#type {
                                Inline::Callback(callback) if !callback.requires_password => {
                                    ButtonAction::Callback(callback.data.clone())
                                }
                                Inline::Url(link) => ButtonAction::Url(link.url.clone()),
                                // Signing in to a site with the account is the official app's to do;
                                // the address itself opens like any other.
                                Inline::UrlAuth(link) => ButtonAction::Url(link.url.clone()),
                                _ => ButtonAction::Unsupported,
                            },
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|row| !row.is_empty())
                .collect();
            (rows, None)
        }
        Markup::ReplyKeyboardMarkup(keys) => {
            let rows = keys
                .rows
                .iter()
                .map(|tl::enums::KeyboardButtonRow::Row(row)| {
                    row.buttons
                        .iter()
                        .map(|tl::enums::KeyboardButton::Button(button)| Button {
                            text: button.text.clone(),
                            action: match button.r#type {
                                ButtonType::Default => ButtonAction::Say,
                                _ => ButtonAction::Unsupported,
                            },
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|row| !row.is_empty())
                .collect();
            (Vec::new(), Some(Keyboard::Show { rows, once: keys.single_use }))
        }
        Markup::ReplyKeyboardHide(_) => (Vec::new(), Some(Keyboard::Hide)),
        Markup::ReplyKeyboardForceReply(_) => (Vec::new(), None),
    }
}

/// How many reacted with what, and with which the account did.
pub fn reactions(reactions: &tl::enums::MessageReactions) -> Vec<Reaction> {
    let tl::enums::MessageReactions::Reactions(reactions) = reactions;
    reactions
        .results
        .iter()
        .filter_map(|tl::enums::ReactionCount::Count(count)| {
            let emoji = match &count.reaction {
                tl::enums::Reaction::Emoji(emoji) => emoji.emoticon.clone(),
                tl::enums::Reaction::Paid => "⭐".to_owned(),
                // A custom emoji is a sticker of somebody's set: not a character to draw.
                _ => return None,
            };
            let count_of = u32::try_from(count.count).ok().filter(|count| *count > 0)?;
            Some(Reaction { emoji, count: count_of, mine: count.chosen_order.is_some() })
        })
        .collect()
}

/// A call of the account's history, from the line Telegram leaves of it in the chat.
/// `None` for any other message.
pub fn call_record(raw: &tl::enums::Message, book: &Book<'_>) -> Option<CallRecord> {
    use tl::enums::PhoneCallDiscardReason as Reason;
    let tl::enums::Message::Service(service) = raw else { return None };
    let tl::enums::MessageAction::PhoneCall(call) = &service.action else { return None };
    let chat = book.jid(&service.peer_id)?;
    let seconds = u32::try_from(call.duration.unwrap_or(0)).unwrap_or(0);
    let outgoing = service.out;
    let outcome = match &call.reason {
        _ if seconds > 0 => CallOutcome::Answered,
        Some(Reason::Missed) => CallOutcome::Missed,
        Some(Reason::Busy) => CallOutcome::Declined,
        // Hung up before it was answered: by who called, or by who was called.
        Some(Reason::Hangup) if outgoing => CallOutcome::Cancelled,
        Some(Reason::Hangup) => CallOutcome::Declined,
        _ => CallOutcome::Failed,
    };
    Some(CallRecord {
        id: call.call_id.to_string(),
        chat,
        outgoing,
        video: call.video,
        group: false,
        at: Timestamp::from_secs(i64::from(service.date)),
        seconds,
        outcome,
    })
}

/// What happened in a chat, told as a line of it.
fn notice(service: &tl::types::MessageService, book: &Book<'_>) -> Option<Parsed> {
    use tl::enums::MessageAction as Action;
    let chat = book.jid(&service.peer_id)?;
    let (sender, sender_name, from_me) = author(service.from_id.as_ref(), service.out, &chat, book);
    let who = if from_me { "Você".to_owned() } else { sender_name.clone().unwrap_or_else(|| "Alguém".to_owned()) };
    let name_of = |user: i64| {
        if user == book.me {
            "você".to_owned()
        } else {
            book.user(user).and_then(crate::peers::user_name).unwrap_or_else(|| "alguém".to_owned())
        }
    };
    let author_id = match &service.from_id {
        Some(tl::enums::Peer::User(user)) => Some(user.user_id),
        _ => None,
    };
    let text = match &service.action {
        // That somebody joined Telegram is not a line of any chat: it only fills the list.
        Action::Empty | Action::HistoryClear | Action::ContactSignUp => return None,
        Action::ChatCreate(created) => format!("{who} criou o grupo «{}»", created.title),
        Action::ChannelCreate(created) if chat.is_channel() => format!("Canal «{}» criado", created.title),
        Action::ChannelCreate(created) => format!("{who} criou o grupo «{}»", created.title),
        Action::ChatEditTitle(edited) => format!("{who} mudou o nome para «{}»", edited.title),
        Action::ChatEditPhoto(_) => format!("{who} mudou a foto"),
        Action::ChatDeletePhoto => format!("{who} removeu a foto"),
        Action::ChatAddUser(added) if added.users.len() == 1 && added.users.first().copied() == author_id => {
            format!("{who} entrou")
        }
        Action::ChatAddUser(added) => {
            let names: Vec<String> = added.users.iter().map(|user| name_of(*user)).collect();
            format!("{who} adicionou {}", names.join(", "))
        }
        Action::ChatDeleteUser(removed) if Some(removed.user_id) == author_id => format!("{who} saiu"),
        Action::ChatDeleteUser(removed) => format!("{who} removeu {}", name_of(removed.user_id)),
        Action::ChatJoinedByLink(_) => format!("{who} entrou pelo link de convite"),
        Action::ChatJoinedByRequest => format!("{who} entrou no grupo"),
        Action::PinMessage => format!("{who} fixou uma mensagem"),
        Action::ChatMigrateTo(_) | Action::ChannelMigrateFrom(_) => "O grupo passou a ser um supergrupo".to_owned(),
        Action::PhoneCall(call) if call.video => "Chamada de vídeo".to_owned(),
        Action::PhoneCall(_) => "Chamada de voz".to_owned(),
        Action::GroupCall(_) => "Chamada em grupo".to_owned(),
        Action::TopicCreate(topic) => format!("{who} criou o tópico «{}»", topic.title),
        Action::ScreenshotTaken => format!("{who} fez uma captura de tela"),
        Action::SetMessagesTtl(_) => format!("{who} mudou o tempo das mensagens temporárias"),
        // A notice this program has no words for: shown as one, without them.
        _ => String::new(),
    };
    let topic = match (&service.action, &service.reply_to) {
        (Action::TopicCreate(_), _) => Some(service.id),
        (_, Some(tl::enums::MessageReplyHeader::Header(header))) if header.forum_topic => {
            header.reply_to_top_id.or(header.reply_to_msg_id)
        }
        _ => None,
    };
    let chat = crate::peers::place(chat, topic, book);
    Some(Parsed {
        message: Message {
            id: id_of(service.id),
            chat: chat.clone(),
            sender,
            sender_name,
            from_me,
            timestamp: moment(service.date, service.id),
            kind: MessageKind::System,
            text: non_empty(&text),
            status: if from_me { DeliveryStatus::Sent } else { DeliveryStatus::Delivered },
            edited: false,
            forwarded: false,
            media: None,
            raw: Some(Note { chat: dialog_id(&chat)?, message: service.id, file: None }.encode()),
            quote: None,
            extra: None,
        },
        answers: None,
        answers_in: None,
        answered_text: None,
        reactions: None,
    })
}

/// A sponsored message of a channel, as the window is to show it.
pub fn sponsored(message: &tl::enums::SponsoredMessage) -> Sponsored {
    let tl::enums::SponsoredMessage::Message(message) = message;
    Sponsored {
        token: message.random_id.clone(),
        title: message.title.clone(),
        text: message.message.clone(),
        spans: message.entities.as_deref().map(|entities| spans(&message.message, entities)).unwrap_or_default(),
        url: message.url.clone(),
        button: message.button_text.clone(),
        recommended: message.recommended,
        sponsor: message.sponsor_info.as_deref().and_then(non_empty),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::peers::testing::Memory;

    const ME: i64 = 1;
    const ANA: i64 = 5;

    fn parse(raw: tl::enums::Message, users: &[tl::enums::User], chats: &[tl::enums::Chat]) -> Option<Parsed> {
        let memory = Memory::default();
        message(&raw, &Book::new(users, chats, &memory, ME))
    }

    fn people() -> Vec<tl::enums::User> {
        vec![fixtures::me(ME).into(), fixtures::user(ANA, "Ana").into()]
    }

    fn bold(offset: i32, length: i32) -> tl::enums::MessageEntity {
        tl::types::MessageEntityBold { offset, length }.into()
    }

    fn with_media(media: tl::enums::MessageMedia, caption: &str) -> Message {
        let raw = tl::types::Message { media: Some(media), ..fixtures::message(9, fixtures::peer_user(ANA), caption) };
        parse(raw.into(), &people(), &[]).unwrap().message
    }

    fn of_document(mime: &str, attributes: Vec<tl::enums::DocumentAttribute>) -> Message {
        let media = tl::types::MessageMediaDocument {
            nopremium: false,
            spoiler: false,
            video: false,
            round: false,
            voice: false,
            document: Some(fixtures::document(70, mime, attributes).into()),
            alt_documents: None,
            video_cover: None,
            video_timestamp: None,
            ttl_seconds: None,
        };
        with_media(media.into(), "")
    }

    #[test]
    fn a_private_message_is_of_one_of_the_two() {
        let theirs = parse(fixtures::message(10, fixtures::peer_user(ANA), "oi").into(), &people(), &[]).unwrap();
        let message = theirs.message;
        assert_eq!(
            (message.id.as_str(), message.chat.clone(), message.sender.clone()),
            ("10", Jid::tg_user(ANA), Jid::tg_user(ANA))
        );
        assert!(!message.from_me);
        assert_eq!(
            (message.kind, message.text.as_deref(), message.status),
            (MessageKind::Text, Some("oi"), DeliveryStatus::Delivered)
        );
        assert_eq!(message.timestamp, Timestamp::from_millis(1_700_000_010_010));
        assert_eq!(Note::decode(message.raw.as_deref().unwrap()), Some(Note { chat: ANA, message: 10, file: None }));
        assert!(message.extra.is_none() && message.quote.is_none() && !message.edited && !message.forwarded);

        let mine = tl::types::Message { out: true, ..fixtures::message(11, fixtures::peer_user(ANA), "olá") };
        let message = parse(mine.into(), &people(), &[]).unwrap().message;
        assert_eq!((message.sender, message.from_me, message.status), (Jid::tg_user(ME), true, DeliveryStatus::Sent));
    }

    #[test]
    fn signs_typed_around_words_become_what_the_service_calls_them_and_come_back() {
        // Emoji and accents: the service counts in UTF-16 units, the text is kept in UTF-8.
        let typed = "olá 👋 *você*, _veja_ ~isto~ e `x = 1`\n> ela disse\n```\nfn a() {}\n```";
        let (words, spans, entities) = signed(typed).unwrap();
        assert_eq!(words, "olá 👋 você, veja isto e x = 1\nela disse\nfn a() {}");
        let said: Vec<(&str, i32, i32)> = entities
            .iter()
            .map(|entity| match entity {
                tl::enums::MessageEntity::Bold(e) => ("bold", e.offset, e.length),
                tl::enums::MessageEntity::Italic(e) => ("italic", e.offset, e.length),
                tl::enums::MessageEntity::Strike(e) => ("strike", e.offset, e.length),
                tl::enums::MessageEntity::Code(e) => ("code", e.offset, e.length),
                tl::enums::MessageEntity::Blockquote(e) => ("quote", e.offset, e.length),
                tl::enums::MessageEntity::Pre(e) => ("pre", e.offset, e.length),
                _ => ("other", 0, 0),
            })
            .collect();
        // "olá 👋 " is seven units: the hand takes two.
        assert_eq!(
            said,
            [("bold", 7, 4), ("italic", 13, 4), ("strike", 18, 4), ("code", 25, 5), ("quote", 31, 9), ("pre", 41, 9)]
        );
        // Read back as the service would send them, they are the same stretches.
        assert_eq!(super::spans(&words, &entities), spans);
        let units: Vec<u16> = words.encode_utf16().collect();
        assert_eq!(String::from_utf16(&units[7..11]).unwrap(), "você");
        assert_eq!(String::from_utf16(&units[41..50]).unwrap(), "fn a() {}");

        // A list is plain words to the service, and words with no sign go as they are.
        let (words, _, entities) = signed("- leite\n- *pão*").unwrap();
        assert_eq!((words.as_str(), entities.len()), ("- leite\n- pão", 1));
        assert!(signed("- leite\n- pão").is_none() && signed("2*3*4 e nome_de_arquivo").is_none());
        // What the service finds by itself, and a stretch that is not there, are not told.
        let odd = [
            Span { start: 0, len: 3, style: SpanStyle::Url },
            Span { start: 0, len: 3, style: SpanStyle::Link("https://a.b".into()) },
            Span { start: 9, len: 3, style: SpanStyle::Bold },
            Span { start: 1, len: 0, style: SpanStyle::Bold },
        ];
        assert!(entities_of("abc", &odd).is_empty());
    }

    fn entities_of(text: &str, spans: &[Span]) -> Vec<tl::enums::MessageEntity> {
        super::entities(text, spans)
    }

    #[test]
    fn what_the_account_writes_to_itself_is_its_own() {
        // In the chat with oneself nothing is marked as sent: the author says it.
        let raw = tl::types::Message {
            from_id: Some(fixtures::peer_user(ME)),
            ..fixtures::message(12, fixtures::peer_user(ME), "lembrar")
        };
        let message = parse(raw.into(), &people(), &[]).unwrap().message;
        assert!(message.from_me);
        assert_eq!(message.chat, Jid::tg_user(ME));
    }

    #[test]
    fn a_message_of_a_group_names_who_wrote_it() {
        let raw = tl::types::Message {
            from_id: Some(fixtures::peer_user(ANA)),
            ..fixtures::message(13, fixtures::peer_chat(3), "bom dia")
        };
        let chats = [fixtures::group(3, "Família").into()];
        let message = parse(raw.into(), &people(), &chats).unwrap().message;
        assert_eq!(
            (message.chat, message.sender, message.sender_name.as_deref()),
            (Jid::tg_chat(3), Jid::tg_user(ANA), Some("Ana"))
        );
    }

    #[test]
    fn a_post_of_a_channel_is_of_the_channel_and_says_how_many_saw_it() {
        let raw = tl::types::Message {
            post: true,
            views: Some(1500),
            post_author: Some("Redação".to_owned()),
            edit_date: Some(5),
            fwd_from: None,
            ..fixtures::message(14, fixtures::peer_channel(10), "novidade")
        };
        let chats = [fixtures::channel(10, "Notícias", true).into()];
        let message = parse(raw.into(), &[], &chats).unwrap().message;
        assert_eq!((message.chat.clone(), message.sender.clone()), (Jid::tg_channel(10), Jid::tg_channel(10)));
        let extra = message.extra.unwrap();
        assert_eq!((extra.views, extra.signature.as_deref()), (Some(1500), Some("Redação")));
        assert!(message.edited && !message.from_me);
        let note = Note::decode(message.raw.as_deref().unwrap()).unwrap();
        assert_eq!((note.chat, note.message), (-1_000_000_000_010, 14));
        // A channel nothing was ever said of cannot be placed.
        assert!(parse(fixtures::message(1, fixtures::peer_channel(99), "x").into(), &[], &[]).is_none());
    }

    #[test]
    fn a_program_moving_its_buttons_is_not_an_edit() {
        let raw = tl::types::Message {
            edit_date: Some(5),
            edit_hide: true,
            ..fixtures::message(15, fixtures::peer_user(ANA), "menu")
        };
        assert!(!parse(raw.into(), &people(), &[]).unwrap().message.edited);
    }

    #[test]
    fn formatting_is_counted_in_bytes_of_the_text() {
        // "é" is one unit there and two bytes here; the emoji is two units and four bytes.
        let text = "olá 😀 mundo bold";
        let entities = [
            bold(13, 4),
            tl::types::MessageEntityTextUrl { offset: 4, length: 2, url: "https://example.org".to_owned() }.into(),
            tl::types::MessageEntityPre { offset: 0, length: 3, language: String::new() }.into(),
            // Runs past the end: cut there.
            tl::types::MessageEntityItalic { offset: 15, length: 50 }.into(),
            // Nothing left of it.
            bold(40, 3),
            tl::types::MessageEntityHashtag { offset: 0, length: 3 }.into(),
        ];
        let found = spans(text, &entities);
        let cut = |span: &Span| &text[span.start as usize..(span.start + span.len) as usize];
        assert_eq!(found.len(), 4);
        assert_eq!((cut(&found[0]), &found[0].style), ("bold", &SpanStyle::Bold));
        assert_eq!((cut(&found[1]), &found[1].style), ("😀", &SpanStyle::Link("https://example.org".to_owned())));
        assert_eq!((cut(&found[2]), &found[2].style), ("olá", &SpanStyle::Pre));
        assert_eq!((cut(&found[3]), &found[3].style), ("ld", &SpanStyle::Italic));

        let raw = tl::types::Message {
            entities: Some(vec![bold(0, 3)]),
            ..fixtures::message(16, fixtures::peer_user(ANA), "olá, tudo bem?")
        };
        let extra = parse(raw.into(), &people(), &[]).unwrap().message.extra.unwrap();
        assert_eq!(extra.spans, [Span { start: 0, len: 4, style: SpanStyle::Bold }]);
    }

    fn inline(text: &str, kind: tl::enums::InlineButtonType) -> tl::enums::KeyboardInlineButton {
        tl::types::KeyboardInlineButton { style: None, text: text.to_owned(), r#type: kind }.into()
    }

    fn key(text: &str, kind: tl::enums::ButtonType) -> tl::enums::KeyboardButton {
        tl::types::KeyboardButton { style: None, text: text.to_owned(), r#type: kind }.into()
    }

    #[test]
    fn the_buttons_of_a_program_keep_what_each_one_does() {
        use tl::enums::InlineButtonType as Kind;
        let rows = vec![
            tl::types::KeyboardInlineButtonRow {
                buttons: vec![
                    inline(
                        "Sim",
                        tl::types::InlineButtonTypeCallback { requires_password: false, data: vec![1, 2] }.into(),
                    ),
                    inline("Site", tl::types::InlineButtonTypeUrl { url: "https://example.org".to_owned() }.into()),
                ],
            }
            .into(),
            tl::types::KeyboardInlineButtonRow {
                buttons: vec![
                    inline("Pagar", Kind::Buy),
                    inline(
                        "Apagar tudo",
                        tl::types::InlineButtonTypeCallback { requires_password: true, data: vec![9] }.into(),
                    ),
                ],
            }
            .into(),
            tl::types::KeyboardInlineButtonRow { buttons: Vec::new() }.into(),
        ];
        let (buttons, keyboard) = markup(&tl::types::ReplyInlineMarkup { force_reply: false, rows }.into());
        assert!(keyboard.is_none());
        assert_eq!(buttons.len(), 2);
        // Buttons hold what a message says: they are compared, never printed.
        assert!(buttons[0][0] == Button { text: "Sim".to_owned(), action: ButtonAction::Callback(vec![1, 2]) });
        assert!(buttons[0][1].action == ButtonAction::Url("https://example.org".to_owned()));
        // What this program does not do is shown, and cannot be pressed.
        assert!(buttons[1].iter().all(|button| button.action == ButtonAction::Unsupported));
    }

    #[test]
    fn a_keyboard_of_ready_answers_is_shown_and_taken_away() {
        let rows = vec![
            tl::types::KeyboardButtonRow {
                buttons: vec![
                    key("Ajuda", tl::enums::ButtonType::Default),
                    key("Meu número", tl::enums::ButtonType::RequestPhone),
                ],
            }
            .into(),
        ];
        let shown = tl::types::ReplyKeyboardMarkup {
            resize: true,
            single_use: true,
            selective: false,
            persistent: false,
            force_reply: false,
            rows,
            placeholder: None,
        };
        let (buttons, keyboard) = markup(&shown.into());
        assert!(buttons.is_empty());
        let Some(Keyboard::Show { rows, once }) = keyboard else { panic!("a keyboard to show") };
        assert!(once);
        assert!(rows[0][0].action == ButtonAction::Say && rows[0][1].action == ButtonAction::Unsupported);
        let (_, keyboard) = markup(&tl::types::ReplyKeyboardHide { selective: false }.into());
        assert!(keyboard == Some(Keyboard::Hide));
    }

    #[test]
    fn a_text_keeps_the_page_of_its_address_and_where_the_picture_of_it_is() {
        let url = "https://exemplo.com.br/pao";
        let message = with_media(fixtures::web_page(url, "Pão caseiro", Some(50)), "veja https://exemplo.com.br/pao");
        assert_eq!(
            (message.kind, message.text.as_deref()),
            (MessageKind::Text, Some("veja https://exemplo.com.br/pao"))
        );
        assert!(message.media.is_none(), "the words are still a text, not a photo");
        let link = message.extra.unwrap().link.unwrap();
        assert_eq!((link.url.as_str(), link.title.as_str()), (url, "Pão caseiro"));
        assert_eq!(link.description.as_deref(), Some("Receita de pão, passo a passo."));
        // The picture is not in the message: its pixels are known, and where to ask for
        // it, in the size that fits a card and not the whole photo.
        assert_eq!((link.thumbnail, link.size), (None, Some((320, 213))));
        let file = Note::decode(message.raw.as_deref().unwrap()).unwrap().file.unwrap();
        assert_eq!((file.photo, file.id, file.thumb.as_str(), file.size), (true, 50, "m", 20_000));

        // A page with no title is called by its site; one with no photo has no picture.
        let plain = with_media(fixtures::web_page(url, "", None), url);
        let link = plain.extra.unwrap().link.unwrap();
        assert_eq!((link.title.as_str(), link.thumbnail, link.size), ("Exemplo", None, None));
        assert_eq!(Note::decode(plain.raw.as_deref().unwrap()).unwrap().file, None);

        // One the service is still making says nothing yet.
        let pending = tl::types::WebPagePending { id: 1, url: Some(url.to_owned()), date: 0 };
        let media = tl::types::MessageMediaWebPage {
            force_large_media: false,
            force_small_media: false,
            manual: false,
            safe: false,
            webpage: pending.into(),
        };
        let waiting = with_media(media.into(), url);
        assert_eq!((waiting.kind, waiting.extra), (MessageKind::Text, None));
    }

    #[test]
    fn a_photo_keeps_how_to_bring_its_biggest_size() {
        let media = tl::types::MessageMediaPhoto {
            spoiler: false,
            live_photo: false,
            photo: Some(fixtures::photo(50).into()),
            ttl_seconds: None,
            video: None,
        };
        let message = with_media(media.into(), "na praia");
        assert_eq!((message.kind, message.text.as_deref()), (MessageKind::Image, Some("na praia")));
        let info = message.media.unwrap();
        assert_eq!((info.width, info.height, info.size, info.mime.as_str()), (1280, 853, 180_000, "image/jpeg"));
        assert_eq!(info.thumbnail.as_deref(), Some(&[0xff, 0xd8, 0xff][..]));
        let file = Note::decode(message.raw.as_deref().unwrap()).unwrap().file.unwrap();
        assert!(file.photo);
        assert_eq!((file.id, file.thumb.as_str(), file.dc, file.reference), (50, "y", 2, vec![1, 2, 3]));
        // One that erased itself after being seen has nothing to bring.
        let gone = tl::types::MessageMediaPhoto {
            spoiler: false,
            live_photo: false,
            photo: None,
            ttl_seconds: Some(5),
            video: None,
        };
        assert_eq!(with_media(gone.into(), "").kind, MessageKind::Unsupported);
    }

    #[test]
    fn a_document_is_what_its_attributes_say() {
        use tl::types::{
            DocumentAttributeAudio as Audio, DocumentAttributeFilename as Filename, DocumentAttributeImageSize as Size,
            DocumentAttributeSticker as Sticker, DocumentAttributeVideo as Video,
        };
        let named = |name: &str| Filename { file_name: name.to_owned() }.into();
        let voice = of_document(
            "audio/ogg",
            vec![
                Audio { voice: true, duration: 7, title: None, performer: None, waveform: Some(vec![0xff; 10]) }.into(),
            ],
        );
        let info = voice.media.unwrap();
        assert_eq!(
            (voice.kind, info.duration_ms, info.waveform.map(|levels| levels.len())),
            (MessageKind::Voice, 7_000, Some(16))
        );

        let song = of_document(
            "audio/mpeg",
            vec![
                Audio { voice: false, duration: 200, title: None, performer: None, waveform: None }.into(),
                named("musica.mp3"),
            ],
        );
        assert_eq!((song.kind, song.media.unwrap().file_name.as_deref()), (MessageKind::Audio, Some("musica.mp3")));

        let video = Video {
            round_message: false,
            supports_streaming: true,
            nosound: false,
            duration: 12.5,
            w: 1280,
            h: 720,
            preload_prefix_size: None,
            video_start_ts: None,
            video_codec: None,
        };
        let clip = of_document("video/mp4", vec![video.clone().into(), named("video.mp4")]);
        let info = clip.media.unwrap();
        assert_eq!(
            (clip.kind, info.duration_ms, info.width, info.height, info.animated),
            (MessageKind::Video, 12_500, 1280, 720, false)
        );
        assert_eq!(info.file_name, None);
        let gif = of_document("video/mp4", vec![video.into(), tl::enums::DocumentAttribute::Animated]);
        assert!(gif.media.unwrap().animated);

        let file = of_document("application/pdf", vec![named("contrato.pdf")]);
        let info = file.media.unwrap();
        assert_eq!(
            (file.kind, info.file_name.as_deref(), info.size),
            (MessageKind::Document, Some("contrato.pdf"), 4_096)
        );
        let note = Note::decode(file.raw.as_deref().unwrap()).unwrap().file.unwrap();
        assert_eq!((note.photo, note.id, note.dc, note.size), (false, 70, 4, 4_096));

        let sticker = |mime: &str| {
            let attribute = Sticker {
                mask: false,
                alt: "😎".to_owned(),
                stickerset: tl::enums::InputStickerSet::Empty,
                mask_coords: None,
            };
            of_document(mime, vec![Size { w: 512, h: 512 }.into(), attribute.into(), named("sticker.webp")])
        };
        let still = sticker("image/webp");
        assert_eq!((still.kind, still.media.unwrap().width), (MessageKind::Sticker, 512));
        // One that moves is told by the emoji it stands for.
        let moving = sticker("application/x-tgsticker");
        assert_eq!(
            (moving.kind, moving.text.as_deref(), moving.raw.as_deref().and_then(Note::decode).unwrap().file),
            (MessageKind::Text, Some("😎"), None)
        );
    }

    #[test]
    fn a_contact_card_is_kept_as_the_other_services_keep_it() {
        let media = tl::types::MessageMediaContact {
            phone_number: "+55 11 98888-7777".to_owned(),
            first_name: "Ana".to_owned(),
            last_name: "Souza".to_owned(),
            vcard: String::new(),
            user_id: 0,
        };
        let message = with_media(media.into(), "");
        assert_eq!((message.kind, message.text.as_deref()), (MessageKind::Contact, Some("Ana Souza\n+5511988887777")));
    }

    #[test]
    fn what_cannot_be_shown_still_shows_its_words() {
        let with_words = with_media(tl::enums::MessageMedia::Unsupported, "veja isto");
        assert_eq!((with_words.kind, with_words.text.as_deref()), (MessageKind::Text, Some("veja isto")));
        assert_eq!(with_media(tl::enums::MessageMedia::Unsupported, "").kind, MessageKind::Unsupported);
    }

    #[test]
    fn an_answer_and_a_topic_are_told_apart() {
        let answer = tl::types::Message {
            reply_to: Some(
                tl::types::MessageReplyHeader { quote_text: Some("só isto".to_owned()), ..fixtures::answering(7) }
                    .into(),
            ),
            ..fixtures::message(20, fixtures::peer_user(ANA), "sim")
        };
        let parsed = parse(answer.into(), &people(), &[]).unwrap();
        assert_eq!((parsed.answers, parsed.answered_text.as_deref()), (Some(7), Some("só isto")));
        assert_eq!(parsed.answers_in, None);

        // An answer given in private to a message of a group says which group it is in.
        let groups = [fixtures::group(3, "Família").into()];
        let private = tl::types::Message {
            reply_to: Some(
                tl::types::MessageReplyHeader {
                    reply_to_peer_id: Some(fixtures::peer_chat(3)),
                    quote_text: Some("quem leva o bolo?".to_owned()),
                    ..fixtures::answering(7)
                }
                .into(),
            ),
            ..fixtures::message(23, fixtures::peer_user(ANA), "eu levo")
        };
        let parsed = parse(private.into(), &people(), &groups).unwrap();
        assert_eq!((parsed.answers, parsed.answers_in), (Some(7), Some(Jid::tg_chat(3))));
        assert_eq!(parsed.answered_text.as_deref(), Some("quem leva o bolo?"));

        let chats = [tl::types::Channel { forum: true, ..fixtures::channel(11, "Turma", false) }.into()];
        // Written under a topic: the topic stands where an answered message would.
        let under = tl::types::Message {
            reply_to: Some(tl::types::MessageReplyHeader { forum_topic: true, ..fixtures::answering(40) }.into()),
            ..fixtures::message(21, fixtures::peer_channel(11), "tópico")
        };
        let parsed = parse(under.into(), &[], &chats).unwrap();
        assert_eq!((parsed.answers, parsed.message.chat), (None, Jid::tg_topic(11, 40)));
        // An answer inside a topic names both.
        let inside = tl::types::Message {
            reply_to: Some(
                tl::types::MessageReplyHeader {
                    forum_topic: true,
                    reply_to_top_id: Some(40),
                    ..fixtures::answering(41)
                }
                .into(),
            ),
            ..fixtures::message(22, fixtures::peer_channel(11), "resposta")
        };
        let parsed = parse(inside.into(), &[], &chats).unwrap();
        assert_eq!((parsed.answers, parsed.message.chat), (Some(41), Jid::tg_topic(11, 40)));
    }

    #[test]
    fn a_message_of_a_group_with_topics_goes_to_its_topic() {
        let chats = [tl::types::Channel { forum: true, ..fixtures::channel(11, "Turma", false) }.into()];
        let under = tl::types::Message {
            reply_to: Some(tl::types::MessageReplyHeader { forum_topic: true, ..fixtures::answering(40) }.into()),
            ..fixtures::message(21, fixtures::peer_channel(11), "tópico")
        };
        assert_eq!(parse(under.into(), &[], &chats).unwrap().message.chat, Jid::tg_topic(11, 40));
        // Under no topic: in "General", even when it answers another message there.
        let loose = fixtures::message(22, fixtures::peer_channel(11), "solto");
        assert_eq!(parse(loose.into(), &[], &chats).unwrap().message.chat, Jid::tg_topic(11, 1));
        let answer = tl::types::Message {
            reply_to: Some(fixtures::answering(22).into()),
            ..fixtures::message(23, fixtures::peer_channel(11), "resposta")
        };
        let parsed = parse(answer.into(), &[], &chats).unwrap();
        assert_eq!((parsed.message.chat, parsed.answers), (Jid::tg_topic(11, 1), Some(22)));
        // A group without topics keeps its messages as they are.
        let plain = [fixtures::channel(12, "Sala", false).into()];
        let message = fixtures::message(24, fixtures::peer_channel(12), "oi");
        assert_eq!(parse(message.into(), &[], &plain).unwrap().message.chat, Jid::tg_super(12));
    }

    #[test]
    fn reactions_come_as_totals_with_the_account_s_own_marked() {
        let count = |emoji: &str, count: i32, chosen: Option<i32>| -> tl::enums::ReactionCount {
            tl::types::ReactionCount {
                chosen_order: chosen,
                reaction: tl::types::ReactionEmoji { emoticon: emoji.to_owned() }.into(),
                count,
            }
            .into()
        };
        let custom: tl::enums::ReactionCount = tl::types::ReactionCount {
            chosen_order: None,
            reaction: tl::types::ReactionCustomEmoji { document_id: 1 }.into(),
            count: 3,
        }
        .into();
        let all = tl::types::MessageReactions {
            min: false,
            can_see_list: false,
            reactions_as_tags: false,
            results: vec![count("👍", 4, Some(0)), count("❤", 1, None), custom, count("🔥", 0, None)],
            recent_reactions: None,
            top_reactors: None,
        };
        let raw =
            tl::types::Message { reactions: Some(all.into()), ..fixtures::message(23, fixtures::peer_user(ANA), "oi") };
        let found = parse(raw.into(), &people(), &[]).unwrap().reactions.unwrap();
        assert_eq!(
            found,
            [
                Reaction { emoji: "👍".to_owned(), count: 4, mine: true },
                Reaction { emoji: "❤".to_owned(), count: 1, mine: false }
            ]
        );
    }

    #[test]
    fn what_happens_in_a_group_is_told_as_a_line_of_it() {
        let chats = [fixtures::group(3, "Família").into()];
        let line = |action: tl::enums::MessageAction, from: i64| {
            let raw = tl::types::MessageService {
                from_id: Some(fixtures::peer_user(from)),
                ..fixtures::service(30, fixtures::peer_chat(3), action)
            };
            parse(raw.into(), &people(), &chats).map(|parsed| parsed.message)
        };
        let added = line(tl::types::MessageActionChatAddUser { users: vec![ME] }.into(), ANA).unwrap();
        assert_eq!((added.kind, added.text.as_deref()), (MessageKind::System, Some("Ana adicionou você")));
        let joined = line(tl::types::MessageActionChatAddUser { users: vec![ANA] }.into(), ANA).unwrap();
        assert_eq!(joined.text.as_deref(), Some("Ana entrou"));
        let renamed = line(tl::types::MessageActionChatEditTitle { title: "Casa".to_owned() }.into(), ME).unwrap();
        assert_eq!(renamed.text.as_deref(), Some("Você mudou o nome para «Casa»"));
        assert!(renamed.from_me);
        let left = line(tl::types::MessageActionChatDeleteUser { user_id: ANA }.into(), ANA).unwrap();
        assert_eq!(left.text.as_deref(), Some("Ana saiu"));
        let removed = line(tl::types::MessageActionChatDeleteUser { user_id: 77 }.into(), ANA).unwrap();
        assert_eq!(removed.text.as_deref(), Some("Ana removeu alguém"));
        let call = tl::types::MessageActionPhoneCall { video: true, call_id: 1, reason: None, duration: None };
        assert_eq!(line(call.into(), ANA).unwrap().text.as_deref(), Some("Chamada de vídeo"));
        // Nothing to show of a history that was cleared.
        assert!(line(tl::enums::MessageAction::HistoryClear, ANA).is_none());
        assert!(line(tl::enums::MessageAction::ContactSignUp, ANA).is_none(), "that somebody joined is no line");
        assert!(parse(tl::types::MessageEmpty { id: 1, peer_id: None }.into(), &people(), &chats).is_none());
    }

    #[test]
    fn a_new_topic_begins_with_the_message_that_made_it() {
        let chats = [tl::types::Channel { forum: true, ..fixtures::channel(11, "Turma", false) }.into()];
        let action = tl::types::MessageActionTopicCreate {
            title_missing: false,
            title: "Provas".to_owned(),
            icon_color: 0,
            icon_emoji_id: None,
        };
        let raw = tl::types::MessageService {
            from_id: Some(fixtures::peer_user(ANA)),
            ..fixtures::service(40, fixtures::peer_channel(11), action.into())
        };
        let parsed = parse(raw.into(), &people(), &chats).unwrap();
        assert_eq!(
            (parsed.message.chat, parsed.message.text.as_deref()),
            (Jid::tg_topic(11, 40), Some("Ana criou o tópico «Provas»"))
        );
    }

    #[test]
    fn an_id_of_the_archive_is_a_number_only_when_the_service_gave_it() {
        assert_eq!(number_of(&id_of(77)), Some(77));
        assert_eq!(number_of(&MessageId::new("3EB0AAAA")), None);
        assert_eq!(number_of(&MessageId::new("0")), None);
        assert_eq!(number_of(&MessageId::new("-5")), None);
    }

    #[test]
    fn a_sponsored_message_is_shown_as_the_service_wants_it() {
        let raw = tl::types::SponsoredMessage {
            recommended: true,
            can_report: true,
            random_id: vec![7, 7],
            url: "https://example.org".to_owned(),
            title: "Loja".to_owned(),
            message: "Tudo em oferta".to_owned(),
            entities: Some(vec![bold(0, 4)]),
            photo: None,
            media: None,
            color: None,
            button_text: "Abrir".to_owned(),
            sponsor_info: Some(" ".to_owned()),
            additional_info: None,
            min_display_duration: None,
            max_display_duration: None,
        };
        let shown = sponsored(&raw.into());
        assert_eq!(
            (shown.token, shown.title.as_str(), shown.button.as_str(), shown.recommended),
            (vec![7, 7], "Loja", "Abrir", true)
        );
        assert_eq!(shown.spans, [Span { start: 0, len: 4, style: SpanStyle::Bold }]);
        assert_eq!(shown.sponsor, None);
    }

    #[test]
    fn the_line_of_a_call_is_a_call_of_the_history() {
        use tl::enums::PhoneCallDiscardReason as Reason;
        let memory = Memory::default();
        let users = people();
        let book = Book::new(&users, &[], &memory, ME);
        let call = |out: bool, reason: Option<Reason>, duration: Option<i32>| {
            let action = tl::types::MessageActionPhoneCall { video: false, call_id: 77, reason, duration };
            let raw =
                tl::types::MessageService { out, ..fixtures::service(9, fixtures::peer_user(ANA), action.into()) };
            call_record(&raw.into(), &book).unwrap()
        };
        let talked = call(true, Some(Reason::Hangup), Some(61));
        assert_eq!((talked.id.as_str(), talked.outgoing, talked.seconds), ("77", true, 61));
        assert_eq!((talked.outcome, talked.at), (CallOutcome::Answered, Timestamp::from_secs(1_700_000_009)));
        assert_eq!(talked.chat, book.jid(&fixtures::peer_user(ANA)).unwrap());
        assert_eq!(call(false, Some(Reason::Missed), None).outcome, CallOutcome::Missed);
        assert_eq!(call(false, Some(Reason::Hangup), None).outcome, CallOutcome::Declined);
        assert_eq!(call(true, Some(Reason::Hangup), None).outcome, CallOutcome::Cancelled);
        assert_eq!(call(true, Some(Reason::Busy), None).outcome, CallOutcome::Declined);
        assert_eq!(call(true, Some(Reason::Disconnect), None).outcome, CallOutcome::Failed);
        // Any other line is not a call.
        let other = fixtures::service(10, fixtures::peer_user(ANA), tl::enums::MessageAction::ScreenshotTaken);
        assert!(call_record(&other.into(), &book).is_none());
    }
}
