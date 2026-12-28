//! Pure translation between whatsapp-rust's types and ours.
//!
//! No I/O and nothing async in here: every function depends on its arguments
//! only, so all of it is tested without a connection. The rules that matter:
//!
//! * A chat is keyed by the JID WhatsApp gives, without the device suffix.
//!   (Unifying a person's phone-number and LID chats is on the roadmap.)
//! * Protocol traffic that is not a chat message (key distribution,
//!   reactions…) produces no message. Edits and revokes become changes to the
//!   message they name ([`live_change`]). Anything else we cannot show becomes an
//!   `Unsupported` message, because a visible placeholder beats a message the
//!   user never learns about.
//! * Debug output of the converted values never contains message text; the
//!   model types already guarantee that.

use whatsapp_rust::proto_helpers::MessageExt as _;
use whatsapp_rust::types::events::{
    ArchiveUpdate, ConnectFailureReason, ContactUpdate, InboundMessage, MarkChatAsReadUpdate, MuteUpdate, PinUpdate,
    Receipt,
};
use whatsapp_rust::types::presence::ReceiptType;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::web_message_info::Status as WaStatus;
use zapspace_model::{
    BlockReason, CallOutcome, CallRecord, Change, ChatMeta, ContactInfo, DeliveryStatus, Extra, Jid, LinkPreview,
    LinkState, MediaInfo, Message, MessageChange, MessageId, MessageKind, Once, Quote, Timestamp,
};

/// Year 9999: what "muted forever" is stored as.
pub(super) const FOREVER_SECS: i64 = 253_402_300_799;

// -- identifiers -------------------------------------------------------------

/// Our key for a JID of the library: `user@server`, without device or agent.
pub fn jid(jid: &whatsapp_rust::Jid) -> Jid {
    Jid::new(jid.to_non_ad_string())
}

/// The library's JID for one of ours. `None` when the text is not a JID, which
/// is the caller's cue to refuse the command rather than send somewhere odd.
pub fn wa_jid(jid: &Jid) -> Option<whatsapp_rust::Jid> {
    jid.as_str().parse().ok()
}

fn timestamp(value: whatsapp_rust::Timestamp) -> Timestamp {
    Timestamp::from_millis(value.as_millis())
}

fn seconds(value: Option<u64>) -> Timestamp {
    let secs = i64::try_from(value.unwrap_or(0)).unwrap_or(i64::MAX).min(FOREVER_SECS);
    Timestamp::from_secs(secs)
}

/// The digits of the first phone number in a contact card: the one WhatsApp knows the
/// person by ("waid"), else what the line of the telephone says.
fn card_phone(vcard: &str) -> Option<String> {
    let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
    let line = vcard.lines().find(|line| {
        let field = line.split(':').next().unwrap_or_default().to_ascii_uppercase();
        field.split(';').next().is_some_and(|name| name == "TEL" || name.ends_with(".TEL"))
    })?;
    let (field, value) = line.split_once(':')?;
    let known = field.split(';').find_map(|part| {
        let (key, value) = part.split_once('=')?;
        key.eq_ignore_ascii_case("waid").then(|| digits(value))
    });
    known.or_else(|| Some(digits(value))).filter(|found| (5..=20).contains(&found.len()))
}

/// What a contact card is kept as (see `zapspace_model::card_text`).
fn card(name: Option<String>, phone: Option<String>) -> Option<String> {
    match (name, phone) {
        (Some(name), Some(phone)) => Some(zapspace_model::card_text(&name, &phone)),
        (None, Some(phone)) => Some(zapspace_model::card_text(&format!("+{phone}"), &phone)),
        (name, None) => name,
    }
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

// -- message content ---------------------------------------------------------

/// What a protobuf message shows, or `None` when it is protocol traffic and not
/// a message at all.
pub fn describe(message: &wa::Message) -> Option<(MessageKind, Option<String>)> {
    let base = message.get_base_message();

    if let Some(text) = base.conversation.as_deref() {
        return Some((MessageKind::Text, Some(text.to_owned())));
    }
    if let Some(extended) = base.extended_text_message.as_option() {
        return Some((MessageKind::Text, extended.text.clone()));
    }
    if let Some(image) = base.image_message.as_option() {
        return Some((MessageKind::Image, non_empty(image.caption.as_deref())));
    }
    if let Some(video) = base.video_message.as_option() {
        return Some((MessageKind::Video, non_empty(video.caption.as_deref())));
    }
    if let Some(video_note) = base.ptv_message.as_option() {
        return Some((MessageKind::Video, non_empty(video_note.caption.as_deref())));
    }
    if let Some(audio) = base.audio_message.as_option() {
        let kind = if audio.ptt == Some(true) { MessageKind::Voice } else { MessageKind::Audio };
        return Some((kind, None));
    }
    if let Some(document) = base.document_message.as_option() {
        // The file name is what people search a document by when it has no caption.
        let text = non_empty(document.caption.as_deref())
            .or_else(|| non_empty(document.file_name.as_deref()))
            .or_else(|| non_empty(document.title.as_deref()));
        return Some((MessageKind::Document, text));
    }
    if base.sticker_message.is_set() {
        return Some((MessageKind::Sticker, None));
    }
    if let Some(location) = base.location_message.as_option() {
        let text = non_empty(location.name.as_deref()).or_else(|| non_empty(location.address.as_deref()));
        return Some((MessageKind::Location, text));
    }
    if let Some(live) = base.live_location_message.as_option() {
        return Some((MessageKind::Location, non_empty(live.caption.as_deref())));
    }
    if let Some(contact) = base.contact_message.as_option() {
        let name = non_empty(contact.display_name.as_deref());
        let phone = contact.vcard.as_deref().and_then(card_phone);
        return Some((MessageKind::Contact, card(name, phone)));
    }
    if let Some(contacts) = base.contacts_array_message.as_option() {
        return Some((MessageKind::Contact, non_empty(contacts.display_name.as_deref())));
    }
    for poll in [&base.poll_creation_message, &base.poll_creation_message_v2, &base.poll_creation_message_v3] {
        if let Some(poll) = poll.as_option() {
            return Some((MessageKind::Poll, non_empty(poll.name.as_deref())));
        }
    }

    // What companies send: order updates, receipts, codes. A template, a message
    // with buttons, a list. What the person reads is its words; the buttons that
    // open a link keep the link, the others are only shortcuts for a reply.
    if let Some(text) = business_text(base) {
        return Some((MessageKind::Text, Some(text)));
    }
    // A choice a person made on one of those: what the button said.
    let replies = [
        base.buttons_response_message.as_option().and_then(|reply| match reply.response.as_ref()? {
            wa::message::buttons_response_message::Response::SelectedDisplayText(text) => non_empty(Some(text)),
            #[allow(unreachable_patterns)]
            _ => None,
        }),
        base.template_button_reply_message
            .as_option()
            .and_then(|reply| non_empty(reply.selected_display_text.as_deref())),
        base.list_response_message.as_option().and_then(|reply| non_empty(reply.title.as_deref())),
        base.interactive_response_message
            .as_option()
            .and_then(|reply| reply.body.as_option())
            .and_then(|body| non_empty(body.text.as_deref())),
    ];
    if let Some(text) = replies.into_iter().flatten().next() {
        return Some((MessageKind::Text, Some(text)));
    }

    // Something a company sells, sent from its catalog: its words, and the address of the
    // product, whose page goes with them as a card (see `link_of`).
    if let Some(product) = base.product_message.as_option() {
        let snapshot = product.product.as_option();
        let named = snapshot.and_then(product_line);
        let lines = [
            non_empty(product.body.as_deref()),
            product_address(product).or(named),
            non_empty(product.footer.as_deref()),
        ];
        let text = lines.into_iter().flatten().collect::<Vec<_>>().join("\n");
        return Some((MessageKind::Text, Some(if text.is_empty() { "Produto".to_owned() } else { text })));
    }
    // What somebody picked from a catalog and sent to the company: an order.
    if let Some(order) = base.order_message.as_option() {
        let mut about = vec![non_empty(order.order_title.as_deref()).unwrap_or_else(|| "Pedido".to_owned())];
        match order.item_count {
            Some(1) => about.push("1 item".to_owned()),
            Some(count) if count > 1 => about.push(format!("{count} itens")),
            _ => {}
        }
        if let Some(total) = order.total_amount1000.filter(|total| *total > 0) {
            about.push(zapspace_model::price_text(total, order.total_currency_code.as_deref()));
        }
        let lines = [Some(format!("Pedido: {}", about.join(" · "))), non_empty(order.message.as_deref())];
        return Some((MessageKind::Text, Some(lines.into_iter().flatten().collect::<Vec<_>>().join("\n"))));
    }

    // Traffic that rides on the message channel but is not a chat message.
    // (Edits and revokes are protocol messages too: see `live_change`.)
    let protocol_only = base.protocol_message.is_set()
        || base.sender_key_distribution_message.is_set()
        || base.fast_ratchet_key_sender_key_distribution_message.is_set()
        || base.reaction_message.is_set()
        || base.enc_reaction_message.is_set()
        || base.poll_update_message.is_set()
        || base.pin_in_chat_message.is_set()
        || base.keep_in_chat_message.is_set()
        || base.secret_encrypted_message.is_set()
        || base.placeholder_message.is_set()
        // Only says how many photos and videos come next, each in a message of its own.
        || base.album_message.is_set();
    if protocol_only {
        return None;
    }

    // Something we do not render yet (a business template, a list, a button…).
    // Showing "unsupported" is better than hiding a customer's message, unless
    // there was nothing in it but bookkeeping.
    //
    // "Something in it" is judged by what would go on the wire: a field that is
    // present but empty (a `ButtonsMessage` with nothing set) is content, which
    // comparing with an empty message would not tell.
    let mut bare = base.clone();
    bare.message_context_info = Default::default();
    let has_content = !whatsapp_rust::waproto::codec::message_to_vec(&bare).is_empty();
    has_content.then_some((MessageKind::Unsupported, None))
}

/// The parts of a message a company wrote, one paragraph each, in the order they
/// are read: title, body, footer, then the links behind its buttons. `None` when
/// none of them has words.
fn paragraphs(parts: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// A button that opens a page, as its label and the link: the link is what the
/// person needs from it (to follow an order, say).
fn link_button(label: Option<&str>, url: Option<&str>) -> Option<String> {
    let url = non_empty(url)?;
    Some(match non_empty(label) {
        Some(label) if label != url => format!("{label}: {url}"),
        _ => url,
    })
}

fn hydrated_template_text(template: &wa::message::template_message::HydratedFourRowTemplate) -> Option<String> {
    use wa::hydrated_template_button::HydratedButton;
    use wa::message::template_message::hydrated_four_row_template::Title;
    let title = match &template.title {
        Some(Title::HydratedTitleText(text)) => non_empty(Some(text)),
        Some(Title::DocumentMessage(document)) => {
            non_empty(document.caption.as_deref()).or_else(|| non_empty(document.file_name.as_deref()))
        }
        Some(Title::ImageMessage(image)) => non_empty(image.caption.as_deref()),
        Some(Title::VideoMessage(video)) => non_empty(video.caption.as_deref()),
        Some(Title::LocationMessage(place)) => {
            non_empty(place.name.as_deref()).or_else(|| non_empty(place.address.as_deref()))
        }
        _ => None,
    };
    let links = template.hydrated_buttons.iter().filter_map(|button| match button.hydrated_button.as_ref()? {
        HydratedButton::UrlButton(button) => link_button(button.display_text.as_deref(), button.url.as_deref()),
        _ => None,
    });
    paragraphs(
        [
            title,
            non_empty(template.hydrated_content_text.as_deref()),
            non_empty(template.hydrated_footer_text.as_deref()),
        ]
        .into_iter()
        .chain(links.map(Some)),
    )
}

fn structured_text(message: &wa::message::HighlyStructuredMessage) -> Option<String> {
    message.hydrated_hsm.as_option().and_then(template_text)
}

fn four_row_template_text(template: &wa::message::template_message::FourRowTemplate) -> Option<String> {
    use wa::message::template_message::four_row_template::Title;
    let title = match &template.title {
        Some(Title::HighlyStructuredMessage(title)) => structured_text(title),
        Some(Title::DocumentMessage(document)) => non_empty(document.caption.as_deref()),
        Some(Title::ImageMessage(image)) => non_empty(image.caption.as_deref()),
        Some(Title::VideoMessage(video)) => non_empty(video.caption.as_deref()),
        _ => None,
    };
    let content = template.content.as_option().and_then(structured_text);
    let footer = template.footer.as_option().and_then(structured_text);
    paragraphs([title, content, footer])
}

fn template_text(template: &wa::message::TemplateMessage) -> Option<String> {
    use wa::message::template_message::Format;
    let by_format = match &template.format {
        Some(Format::HydratedFourRowTemplate(hydrated)) => hydrated_template_text(hydrated),
        Some(Format::InteractiveMessageTemplate(interactive)) => interactive_text(interactive),
        Some(Format::FourRowTemplate(four_rows)) => four_row_template_text(four_rows),
        _ => None,
    };
    by_format.or_else(|| template.hydrated_template.as_option().and_then(hydrated_template_text))
}

/// The address a native-flow button opens, read from its parameters without a JSON
/// parser: `"url":"…"`, with the escaped slashes JSON allows.
fn flow_button_link(params: &str) -> Option<String> {
    let field = |key: &str| -> Option<String> {
        let start = params.find(&format!("\"{key}\""))?;
        let rest = params[start + key.len() + 2..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
        let end = rest.find('"')?;
        Some(rest[..end].replace("\\/", "/"))
    };
    link_button(field("display_text").as_deref(), field("url").as_deref())
}

fn interactive_text(message: &wa::message::InteractiveMessage) -> Option<String> {
    use wa::message::interactive_message::InteractiveMessage as Kind;
    use wa::message::interactive_message::header::Media;
    let header = message.header.as_option();
    let title = header.and_then(|header| non_empty(header.title.as_deref()));
    let caption = header.and_then(|header| match header.media.as_ref()? {
        Media::ImageMessage(image) => non_empty(image.caption.as_deref()),
        Media::VideoMessage(video) => non_empty(video.caption.as_deref()),
        Media::DocumentMessage(document) => non_empty(document.caption.as_deref()),
        _ => None,
    });
    let body = message.body.as_option().and_then(|body| non_empty(body.text.as_deref()));
    let footer = message.footer.as_option().and_then(|footer| non_empty(footer.text.as_deref()));
    let mut links = Vec::new();
    match &message.interactive_message {
        Some(Kind::NativeFlowMessage(flow)) => {
            links.extend(
                flow.buttons.iter().filter_map(|button| flow_button_link(button.button_params_json.as_deref()?)),
            );
        }
        Some(Kind::CarouselMessage(carousel)) => {
            links.extend(carousel.cards.iter().filter_map(interactive_text));
        }
        _ => {}
    }
    paragraphs([title, caption, body, footer].into_iter().chain(links.into_iter().map(Some)))
}

/// The words of what a company sent: a template, a message with buttons, a list.
fn business_text(base: &wa::Message) -> Option<String> {
    if let Some(template) = base.template_message.as_option()
        && let Some(text) = template_text(template)
    {
        return Some(text);
    }
    if let Some(interactive) = base.interactive_message.as_option()
        && let Some(text) = interactive_text(interactive)
    {
        return Some(text);
    }
    if let Some(buttons) = base.buttons_message.as_option() {
        use wa::message::buttons_message::Header;
        let header = match &buttons.header {
            Some(Header::Text(text)) => non_empty(Some(text)),
            Some(Header::ImageMessage(image)) => non_empty(image.caption.as_deref()),
            Some(Header::VideoMessage(video)) => non_empty(video.caption.as_deref()),
            Some(Header::DocumentMessage(document)) => non_empty(document.caption.as_deref()),
            _ => None,
        };
        let text =
            paragraphs([header, non_empty(buttons.content_text.as_deref()), non_empty(buttons.footer_text.as_deref())]);
        if text.is_some() {
            return text;
        }
    }
    if let Some(list) = base.list_message.as_option() {
        let text = paragraphs([
            non_empty(list.title.as_deref()),
            non_empty(list.description.as_deref()),
            non_empty(list.footer_text.as_deref()),
        ]);
        if text.is_some() {
            return text;
        }
    }
    base.highly_structured_message.as_option().and_then(structured_text)
}

fn mime(declared: Option<&str>, fallback: &str) -> String {
    non_empty(declared).unwrap_or_else(|| fallback.to_owned())
}

fn bytes(value: Option<&[u8]>) -> Option<Vec<u8>> {
    value.filter(|bytes| !bytes.is_empty()).map(<[u8]>::to_vec)
}

/// What the sender declared about an attachment: its type, size, pixels, length
/// and the small preview picture that travels with the message. The window can
/// lay a bubble out from this before any byte is downloaded.
pub fn media_info(message: &wa::Message) -> Option<MediaInfo> {
    let base = message.get_base_message();

    if let Some(image) = base.image_message.as_option() {
        return Some(MediaInfo {
            mime: mime(image.mimetype.as_deref(), "image/jpeg"),
            size: image.file_length.unwrap_or(0),
            width: image.width.unwrap_or(0),
            height: image.height.unwrap_or(0),
            thumbnail: bytes(image.jpeg_thumbnail.as_deref()),
            ..MediaInfo::default()
        });
    }
    for video in [&base.video_message, &base.ptv_message] {
        if let Some(video) = video.as_option() {
            return Some(MediaInfo {
                mime: mime(video.mimetype.as_deref(), "video/mp4"),
                size: video.file_length.unwrap_or(0),
                width: video.width.unwrap_or(0),
                height: video.height.unwrap_or(0),
                duration_ms: video.seconds.unwrap_or(0).saturating_mul(1000),
                animated: video.gif_playback == Some(true),
                thumbnail: bytes(video.jpeg_thumbnail.as_deref()),
                ..MediaInfo::default()
            });
        }
    }
    if let Some(audio) = base.audio_message.as_option() {
        return Some(MediaInfo {
            mime: mime(audio.mimetype.as_deref(), "audio/ogg; codecs=opus"),
            size: audio.file_length.unwrap_or(0),
            duration_ms: audio.seconds.unwrap_or(0).saturating_mul(1000),
            waveform: bytes(audio.waveform.as_deref()),
            ..MediaInfo::default()
        });
    }
    if let Some(document) = base.document_message.as_option() {
        return Some(MediaInfo {
            mime: mime(document.mimetype.as_deref(), "application/octet-stream"),
            file_name: non_empty(document.file_name.as_deref()).or_else(|| non_empty(document.title.as_deref())),
            size: document.file_length.unwrap_or(0),
            thumbnail: bytes(document.jpeg_thumbnail.as_deref()),
            ..MediaInfo::default()
        });
    }
    if let Some(sticker) = base.sticker_message.as_option() {
        // A sticker that makes a sound says how long the sound is.
        let sound_ms = match &sticker.audio {
            Some(wa::message::sticker_message::Audio::AudioMessage(audio)) => {
                audio.seconds.unwrap_or(0).saturating_mul(1000).max(1)
            }
            _ => 0,
        };
        return Some(MediaInfo {
            duration_ms: sound_ms,
            mime: mime(sticker.mimetype.as_deref(), "image/webp"),
            size: sticker.file_length.unwrap_or(0),
            width: sticker.width.unwrap_or(0),
            height: sticker.height.unwrap_or(0),
            animated: sticker.is_animated == Some(true),
            thumbnail: bytes(sticker.png_thumbnail.as_deref()),
            ..MediaInfo::default()
        });
    }
    None
}

/// The protobuf to keep next to a message, if it is worth the space. A bare
/// text is fully described by the message itself; everything else (media keys,
/// quoted replies, polls, unsupported kinds) is not.
fn raw_to_keep(message: &wa::Message, kind: MessageKind) -> Option<Vec<u8>> {
    let bare_text = kind == MessageKind::Text && message.get_base_message().conversation.is_some();
    (!bare_text).then(|| whatsapp_rust::waproto::codec::message_to_vec(message))
}

/// Something of a catalog as the app shows it, with the picture brought for it.
pub fn catalog_item(product: &whatsapp_rust::features::Product, picture: Option<Vec<u8>>) -> crate::CatalogItem {
    use whatsapp_rust::features::ProductAvailability;
    let price = product.price.as_ref().filter(|price| price.amount_1000 > 0);
    crate::CatalogItem {
        id: product.id.clone(),
        name: non_empty(product.name.as_deref()).unwrap_or_else(|| "Produto sem nome".to_owned()),
        description: non_empty(product.description.as_deref()),
        price: price.map(|price| zapspace_model::price_text(price.amount_1000, price.currency.as_deref())),
        url: non_empty(product.url.as_deref()).filter(|url| url.starts_with("https://")),
        picture,
        hidden: product.is_hidden == Some(true),
        sold_out: product.availability == Some(ProductAvailability::OutOfStock),
    }
}

/// Where a product of a catalog is seen: the address WhatsApp itself gives a product.
fn product_address(product: &wa::message::ProductMessage) -> Option<String> {
    let id = non_empty(product.product.as_option()?.product_id.as_deref())?;
    let owner: String =
        product.business_owner_jid.as_deref()?.split(['@', ':']).next()?.chars().filter(char::is_ascii_digit).collect();
    (!owner.is_empty() && id.chars().all(|letter| letter.is_ascii_alphanumeric()))
        .then(|| format!("https://wa.me/p/{id}/{owner}"))
}

/// What a product costs, as it is read; what it cost before a sale is left out.
fn product_price(snapshot: &wa::message::product_message::ProductSnapshot) -> Option<String> {
    let price = snapshot.sale_price_amount1000.filter(|price| *price > 0).or(snapshot.price_amount1000)?;
    (price > 0).then(|| zapspace_model::price_text(price, snapshot.currency_code.as_deref()))
}

/// A product in one line, for where it cannot be a card: its name and what it costs.
fn product_line(snapshot: &wa::message::product_message::ProductSnapshot) -> Option<String> {
    let parts = [non_empty(snapshot.title.as_deref()), product_price(snapshot)];
    let line = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    (!line.is_empty()).then(|| format!("Produto: {line}"))
}

/// The card of a product sent from a catalog: its name, what it costs and what is said
/// of it, with its picture. `None` when it has no name or no address to open.
fn product_card(message: &wa::Message) -> Option<LinkPreview> {
    let product = message.get_base_message().product_message.as_option()?;
    let snapshot = product.product.as_option()?;
    let about = [product_price(snapshot), non_empty(snapshot.description.as_deref())];
    let about = about.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let picture = snapshot.product_image.as_option().and_then(|image| image.jpeg_thumbnail.clone());
    let card = LinkPreview {
        url: product_address(product)?,
        title: non_empty(snapshot.title.as_deref())?,
        description: Some(about).filter(|about| !about.is_empty()),
        thumbnail: picture.filter(|picture| !picture.is_empty()),
        size: None,
    };
    card.kept()
}

/// The page of the web address in a text, as whoever sent it made it: the card that
/// comes with the words. Nothing is asked of the site here, now or later: what is shown
/// is what came. `None` when there is none, when it has no title, or when the address it
/// is of is not in the words (a card for somewhere the words do not say).
pub fn link_of(message: &wa::Message) -> Option<LinkPreview> {
    if message.get_base_message().product_message.is_set() {
        return product_card(message);
    }
    let extended = message.get_base_message().extended_text_message.as_option()?;
    let url = non_empty(extended.matched_text.as_deref())?;
    if !extended.text.as_deref().is_some_and(|text| text.contains(url.as_str())) {
        return None;
    }
    let description = non_empty(extended.description.as_deref());
    let page = LinkPreview {
        // A page that says only what it is about is called by that.
        title: non_empty(extended.title.as_deref()).or_else(|| description.clone())?,
        description: description.filter(|_| non_empty(extended.title.as_deref()).is_some()),
        thumbnail: extended.jpeg_thumbnail.clone().filter(|picture| !picture.is_empty()),
        size: None,
        url,
    };
    page.kept()
}

/// What is kept of a message beyond its words: the page of its address, and that its
/// attachment is to be seen a single time.
fn extra_of(message: &wa::Message) -> Option<Extra> {
    let once = message.is_view_once().then_some(Once::Sealed);
    Extra { link: link_of(message).map(Box::new), once, ..Extra::default() }.or_none()
}

/// What is to be seen a single time shows nothing before it is opened, and one of our
/// own is never opened here: the keys to it are not kept.
fn sealed(mut message: Message) -> Message {
    if message.once().is_none() {
        return message;
    }
    if !message.kind.has_media() {
        // Only an attachment is seen once: words marked so are shown as words.
        message.extra = message.extra.take().and_then(|extra| Extra { once: None, ..extra }.or_none());
        return message;
    }
    if let Some(info) = message.media.as_mut() {
        info.thumbnail = None;
    }
    // Its words are part of what is seen once: they are not kept to be read or searched.
    message.text = None;
    if message.from_me {
        message.raw = None;
    }
    message
}

/// What stands for a message to be seen a single time that the service did not hand to
/// this device: only the phone has it. Nothing is known of it but that it came.
pub fn unavailable_once(lost: &whatsapp_rust::types::events::UndecryptableMessage) -> Option<Message> {
    use whatsapp_rust::types::events::UnavailableType;

    if !lost.is_unavailable || lost.unavailable_type != UnavailableType::ViewOnce {
        return None;
    }
    let info = &lost.info;
    let source = &info.source;
    let from_me = source.is_from_me;
    Some(Message {
        id: MessageId::new(info.id.as_str()),
        chat: jid(&source.chat),
        sender: jid(&source.sender),
        sender_name: if from_me { None } else { live_sender_name(info) },
        from_me,
        timestamp: timestamp(info.timestamp),
        kind: MessageKind::Unsupported,
        text: None,
        status: if from_me { DeliveryStatus::Sent } else { DeliveryStatus::Delivered },
        edited: false,
        forwarded: false,
        media: None,
        raw: None,
        quote: None,
        extra: Some(Extra { once: Some(Once::Elsewhere), ..Extra::default() }),
    })
}

// -- live messages -------------------------------------------------------------

/// The message this one answers, from what it carries of it. `chat` stands for the
/// author when none is named: in a chat of two, an answer need not say whose it was.
pub fn quote_of(message: &wa::Message, chat: &Jid) -> Option<Quote> {
    let base = message.get_base_message();
    macro_rules! context_of {
        ($($part:ident),*) => {
            None$(.or_else(|| base.$part.as_option().and_then(|part| part.context_info.as_option())))*
        };
    }
    let context = context_of!(
        extended_text_message,
        image_message,
        video_message,
        ptv_message,
        audio_message,
        document_message,
        sticker_message,
        location_message,
        contact_message
    )?;
    let id = non_empty(context.stanza_id.as_deref())?;
    let (kind, text) = context.quoted_message.as_option().and_then(describe).unwrap_or((MessageKind::Text, None));
    // An answer given in private to a message of a group says which group it is in.
    let origin =
        non_empty(context.remote_jid.as_deref()).map(Jid::new).filter(|origin| origin.is_group() && origin != chat);
    Some(Quote {
        id: MessageId::new(id),
        sender: non_empty(context.participant.as_deref()).map(Jid::from).unwrap_or_else(|| chat.clone()),
        kind,
        text: text.unwrap_or_default().chars().take(Quote::LONGEST).collect(),
        origin,
    })
}

/// Whether a message was sent on from another conversation, by what it carries.
pub fn is_forwarded(message: &wa::Message) -> bool {
    let base = message.get_base_message();
    macro_rules! context_of {
        ($($part:ident),*) => {
            None$(.or_else(|| base.$part.as_option().and_then(|part| part.context_info.as_option())))*
        };
    }
    let context = context_of!(
        extended_text_message,
        image_message,
        video_message,
        ptv_message,
        audio_message,
        document_message,
        sticker_message,
        location_message,
        contact_message
    );
    context.is_some_and(|context| context.is_forwarded == Some(true))
}

/// Whether the record kept with a message ([`Message::raw`]) is of one that was sent on
/// from another conversation.
pub fn raw_is_forwarded(raw: &[u8]) -> bool {
    whatsapp_rust::waproto::codec::message_decode(raw).is_ok_and(|message| is_forwarded(&message))
}

/// What the author of an arriving message is called: a company by the name its
/// certificate says (what WhatsApp shows next to the check mark), anyone else by
/// the name they gave themselves.
fn live_sender_name(info: &whatsapp_rust::types::message::MessageInfo) -> Option<String> {
    let verified = info.verified_name.as_ref().and_then(|verified| non_empty(verified.name.as_deref()));
    verified.or_else(|| non_empty(Some(info.push_name.as_str())))
}

/// The words of a message kept as one this app could not show, when it now can.
pub fn raw_words(raw: &[u8]) -> Option<String> {
    let message = whatsapp_rust::waproto::codec::message_decode(raw).ok()?;
    match describe(&message)? {
        (MessageKind::Text, Some(text)) => Some(text),
        _ => None,
    }
}

/// Whether what was kept as a message this app could not show was no message at all: the
/// line that goes before photos sent together and only says how many they are.
pub fn raw_is_nothing(raw: &[u8]) -> bool {
    whatsapp_rust::waproto::codec::message_decode(raw)
        .is_ok_and(|message| message.get_base_message().album_message.is_set() && describe(&message).is_none())
}

/// The message a photo or a video is the sharp copy of. Sent in high definition, it goes
/// out twice: a lighter copy first, so it arrives soon, then the sharp one as a message
/// of its own that names the first. They are one message, and the first is the one
/// answers, reactions and receipts name.
fn sharper_of(message: &wa::Message) -> Option<&str> {
    use wa::message_association::AssociationType;
    [message, message.get_base_message()].into_iter().find_map(|message| {
        let association = message.message_context_info.as_option()?.message_association.as_option()?;
        matches!(
            association.association_type?,
            AssociationType::HD_IMAGE_DUAL_UPLOAD | AssociationType::HD_VIDEO_DUAL_UPLOAD
        )
        .then_some(())?;
        association.parent_message_key.as_option()?.id.as_deref().filter(|id| !id.is_empty())
    })
}

/// A sharp copy takes the place of the message it is a copy of: it is kept under that
/// message's id, and says so to the archive.
fn as_sharper(mut message: Message, inner: &wa::Message) -> Message {
    if let Some(first) = sharper_of(inner)
        && let Some(info) = message.media.as_mut()
    {
        message.id = MessageId::new(first);
        info.sharper = true;
    }
    message
}

/// The id of the message that the record kept with another ([`Message::raw`]) is the
/// sharp copy of, when it is one.
pub fn raw_sharper_of(raw: &[u8]) -> Option<String> {
    let message = whatsapp_rust::waproto::codec::message_decode(raw).ok()?;
    sharper_of(&message).map(str::to_owned)
}

/// A message that arrived over the open connection (or from the offline queue).
pub fn live_message(inbound: &InboundMessage) -> Option<Message> {
    live_whole(inbound).map(|message| as_sharper(message, &inbound.message))
}

fn live_whole(inbound: &InboundMessage) -> Option<Message> {
    let info = &inbound.info;
    let source = &info.source;
    let (kind, text) = describe(&inbound.message)?;
    let from_me = source.is_from_me;
    Some(sealed(Message {
        id: MessageId::new(info.id.as_str()),
        chat: jid(&source.chat),
        sender: jid(&source.sender),
        sender_name: if from_me { None } else { live_sender_name(info) },
        from_me,
        timestamp: timestamp(info.timestamp),
        kind,
        text,
        // Echoes of what we sent from the phone have already left it.
        status: if from_me { DeliveryStatus::Sent } else { DeliveryStatus::Delivered },
        edited: false,
        forwarded: is_forwarded(&inbound.message),
        media: media_info(&inbound.message),
        raw: raw_to_keep(&inbound.message, kind),
        quote: quote_of(&inbound.message, &jid(&source.chat)),
        extra: extra_of(&inbound.message),
    }))
}

/// What an arriving protocol message does to a message that already exists:
/// its author changed the words, or took it back. `None` for everything else.
///
/// Who asked is the sender of *this* stanza, never what is written inside it:
/// the archive compares that with the author it knows.
pub fn live_change(inbound: &InboundMessage) -> Option<MessageChange> {
    use wa::message::protocol_message::Type;

    let source = &inbound.info.source;
    let base = inbound.message.get_base_message();
    // An emoji in answer to a message: anybody's to give, and an empty one takes it back.
    if let Some(reaction) = base.reaction_message.as_option() {
        let id = reaction.key.as_option()?.id.as_deref().filter(|id| !id.is_empty())?;
        return Some(MessageChange {
            chat: jid(&source.chat),
            id: MessageId::new(id),
            by: jid(&source.sender),
            by_me: source.is_from_me,
            change: Change::Reacted(non_empty(reaction.text.as_deref())),
        });
    }
    let protocol = base.protocol_message.as_option()?;
    let id = protocol.key.as_option()?.id.as_deref().filter(|id| !id.is_empty())?;
    let change = match protocol.r#type? {
        Type::REVOKE => Change::Revoked,
        Type::MESSAGE_EDIT => {
            let (_, text) = describe(protocol.edited_message.as_option()?)?;
            Change::Edited(text.unwrap_or_default())
        }
        _ => return None,
    };
    Some(MessageChange {
        chat: jid(&source.chat),
        id: MessageId::new(id),
        by: jid(&source.sender),
        by_me: source.is_from_me,
        change,
    })
}

// -- history -------------------------------------------------------------------

fn history_status(status: Option<WaStatus>) -> DeliveryStatus {
    match status {
        Some(WaStatus::ERROR) => DeliveryStatus::Failed,
        Some(WaStatus::DELIVERY_ACK) => DeliveryStatus::Delivered,
        Some(WaStatus::READ) => DeliveryStatus::Read,
        Some(WaStatus::PLAYED) => DeliveryStatus::Played,
        // Pending, acknowledged by the server, unknown, or something added later:
        // in every case the message left the phone.
        _ => DeliveryStatus::Sent,
    }
}

/// The old messages of one conversation of a history sync. `me` is the
/// account's own JID, needed because the phone leaves it out of its own
/// messages.
pub fn history_messages(conversation: &wa::Conversation, me: Option<&Jid>) -> Vec<Message> {
    let chat = Jid::new(&conversation.id);
    let mut out = Vec::with_capacity(conversation.messages.len());
    for entry in &conversation.messages {
        let Some(web) = entry.message.as_option() else { continue };
        let (Some(inner), Some(key)) = (web.message.as_option(), web.key.as_option()) else {
            // Group events and the like have no body: nothing to show yet.
            continue;
        };
        let Some(id) = key.id.as_deref().filter(|id| !id.is_empty()) else { continue };
        let Some((kind, text)) = describe(inner) else { continue };

        let from_me = key.from_me == Some(true);
        let sender = if from_me {
            me.cloned().unwrap_or_else(|| chat.clone())
        } else {
            non_empty(key.participant.as_deref().or(web.participant.as_deref()))
                .map(Jid::from)
                .unwrap_or_else(|| chat.clone())
        };
        let whole = sealed(Message {
            id: MessageId::new(id),
            chat: chat.clone(),
            sender,
            // A company's verified name is the one WhatsApp shows, and the one it
            // signs: a name it chose for itself may be anything, or nothing.
            sender_name: if from_me {
                None
            } else {
                non_empty(web.verified_biz_name.as_deref()).or_else(|| non_empty(web.push_name.as_deref()))
            },
            from_me,
            timestamp: seconds(web.message_timestamp),
            kind,
            text,
            status: if from_me { history_status(web.status) } else { DeliveryStatus::Delivered },
            edited: false,
            forwarded: is_forwarded(inner),
            media: media_info(inner),
            raw: raw_to_keep(inner, kind),
            quote: quote_of(inner, &chat),
            extra: extra_of(inner),
        });
        out.push(as_sharper(whole, inner));
    }
    out
}

/// Name, pin, archive, mute and unread count of one conversation of a history
/// sync. People the phone has no name for stay nameless here; the push name
/// they chose travels with their messages.
pub fn conversation_meta(conversation: &wa::Conversation) -> ChatMeta {
    let mut meta = ChatMeta::new(Jid::new(&conversation.id));
    meta.name = non_empty(conversation.name.as_deref()).or_else(|| non_empty(conversation.display_name.as_deref()));
    meta.pinned = Some(conversation.pinned.is_some_and(|order| order > 0));
    meta.archived = Some(conversation.archived == Some(true));
    meta.muted_until = Some(match conversation.mute_end_time {
        None | Some(0) => None,
        end => Some(seconds(end)),
    });
    let unread = conversation.unread_count.unwrap_or(0);
    meta.unread = Some(if conversation.marked_as_unread == Some(true) { unread.max(1) } else { unread });
    meta
}

// -- who people are ------------------------------------------------------------------

/// The digits of a phone-number address. `None` for any other kind.
fn phone_of(jid: &Jid) -> Option<String> {
    let user = jid.user();
    (jid.server() == "s.whatsapp.net" && !user.is_empty() && user.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| user.to_owned())
}

/// Two addresses of one person, in either order: the phone number behind the one
/// that hides it. `None` when they are not such a pair.
pub fn hidden_number(one: &Jid, other: &Jid) -> Option<ContactInfo> {
    let (hidden, open) = if one.server() == "lid" { (one, other) } else { (other, one) };
    if hidden.server() != "lid" {
        return None;
    }
    let phone = phone_of(open)?;
    Some(ContactInfo { phone: Some(phone), ..ContactInfo::new(hidden.clone()) })
}

/// A name the address book has, told under every address of the person, since a
/// chat may be kept under any of them.
fn named(addresses: &[Option<Jid>], name: Option<String>) -> Vec<ContactInfo> {
    let phone = addresses.iter().flatten().find_map(phone_of);
    let mut seen: Vec<&Jid> = Vec::new();
    let mut contacts = Vec::new();
    for jid in addresses.iter().flatten() {
        if !jid.is_person() || seen.contains(&jid) {
            continue;
        }
        seen.push(jid);
        let phone = if jid.server() == "lid" { phone.clone() } else { None };
        let contact = ContactInfo { name: name.clone(), phone, ..ContactInfo::new(jid.clone()) };
        if !contact.says_nothing() {
            contacts.push(contact);
        }
    }
    contacts
}

fn text_jid(text: Option<&str>) -> Option<Jid> {
    non_empty(text).map(Jid::new)
}

/// An entry of the phone's address book that was added or changed.
pub fn contact_update(update: &ContactUpdate) -> Vec<ContactInfo> {
    let action = &update.action;
    let name = non_empty(action.full_name.as_deref()).or_else(|| non_empty(action.first_name.as_deref()));
    let addresses = [Some(jid(&update.jid)), text_jid(action.lid_jid.as_deref()), text_jid(action.pn_jid.as_deref())];
    named(&addresses, name)
}

/// What an arriving message says about addresses: the phone number of whoever
/// wrote from an address that hides it, or of the person we wrote to.
pub fn live_contact(inbound: &InboundMessage) -> Option<ContactInfo> {
    let source = &inbound.info.source;
    if source.is_from_me {
        if source.is_group {
            return None;
        }
        return hidden_number(&jid(&source.chat), &jid(source.recipient_alt.as_ref()?));
    }
    hidden_number(&jid(&source.sender), &jid(source.sender_alt.as_ref()?))
}

/// What the server says of a person asked about, when it is a company with a verified
/// name: that name, as the name it calls itself.
pub fn business_name(asked: &whatsapp_rust::Jid, info: &whatsapp_rust::UserInfo) -> Option<ContactInfo> {
    let name = non_empty(info.verified_name.as_ref()?.name.as_deref())?;
    Some(ContactInfo { push_name: Some(name), ..ContactInfo::new(jid(asked)) })
}

/// The two addresses of the person a conversation of the history is with.
pub fn conversation_contact(conversation: &wa::Conversation) -> Option<ContactInfo> {
    let id = Jid::new(&conversation.id);
    [conversation.pn_jid.as_deref(), conversation.lid_jid.as_deref()]
        .into_iter()
        .filter_map(text_jid)
        .find_map(|other| hidden_number(&id, &other))
}

/// What a chunk of history says besides its conversations: the names people gave
/// themselves, address pairs, and address book entries.
pub fn history_contacts(rest: &wa::HistorySync) -> Vec<ContactInfo> {
    let mut contacts = Vec::new();
    for entry in &rest.pushnames {
        // "-" is what the phone writes for a person who has no name.
        let push_name = non_empty(entry.pushname.as_deref()).filter(|name| name != "-");
        if let (Some(jid), Some(push_name)) = (text_jid(entry.id.as_deref()), push_name)
            && jid.is_person()
        {
            contacts.push(ContactInfo { push_name: Some(push_name), ..ContactInfo::new(jid) });
        }
    }
    for pair in &rest.phone_number_to_lid_mappings {
        if let (Some(pn), Some(lid)) = (text_jid(pair.pn_jid.as_deref()), text_jid(pair.lid_jid.as_deref())) {
            contacts.extend(hidden_number(&lid, &pn));
        }
    }
    for entry in &rest.inline_contacts {
        let name = non_empty(entry.full_name.as_deref()).or_else(|| non_empty(entry.first_name.as_deref()));
        contacts.extend(named(&[text_jid(entry.lid_jid.as_deref()), text_jid(entry.pn_jid.as_deref())], name));
    }
    contacts
}

// -- chat settings that change on the phone ------------------------------------------

pub fn pin_meta(update: &PinUpdate) -> ChatMeta {
    let mut meta = ChatMeta::new(jid(&update.jid));
    meta.pinned = Some(update.action.pinned == Some(true));
    meta
}

pub fn archive_meta(update: &ArchiveUpdate) -> ChatMeta {
    let mut meta = ChatMeta::new(jid(&update.jid));
    meta.archived = Some(update.action.archived == Some(true));
    meta
}

pub fn mute_meta(update: &MuteUpdate) -> ChatMeta {
    let mut meta = ChatMeta::new(jid(&update.jid));
    let action = &update.action;
    meta.muted_until = Some(if action.muted == Some(true) {
        // Milliseconds; zero or negative means "until I turn it back on".
        match action.mute_end_timestamp {
            Some(end) if end > 0 => Some(Timestamp::from_millis(end.min(FOREVER_SECS * 1000))),
            _ => Some(Timestamp::from_secs(FOREVER_SECS)),
        }
    } else {
        None
    });
    meta
}

pub fn read_meta(update: &MarkChatAsReadUpdate) -> ChatMeta {
    let mut meta = ChatMeta::new(jid(&update.jid));
    if update.action.read == Some(false) {
        // "Marked as unread" has no count; one is enough for the badge.
        meta.unread = Some(1);
    } else if let Some(at) = update.action_timestamp {
        // Marked as read at that moment: an old mark, told again when the phone sends
        // everything anew, does not read what came after it.
        meta.read_until = Some(timestamp(at));
    } else {
        meta.unread = Some(0);
    }
    meta
}

// -- receipts ---------------------------------------------------------------------

/// What a receipt says about messages we sent, or `None` for receipts that are
/// about something else (our own reads on another device, retries…).
pub fn receipt(receipt: &Receipt) -> Option<(Jid, Vec<MessageId>, DeliveryStatus)> {
    if receipt.source.is_from_me {
        return None;
    }
    let status = match receipt.r#type {
        ReceiptType::Delivered => DeliveryStatus::Delivered,
        ReceiptType::Sent => DeliveryStatus::Sent,
        ReceiptType::Read => DeliveryStatus::Read,
        ReceiptType::Played => DeliveryStatus::Played,
        _ => return None,
    };
    if receipt.message_ids.is_empty() {
        return None;
    }
    let ids = receipt.message_ids.iter().map(|id| MessageId::new(id.as_str())).collect();
    Some((jid(&receipt.source.chat), ids, status))
}

/// Whose receipt it is, and when it was given. Nobody, when the receipt names only the chat
/// of a group.
pub fn receipt_by(receipt: &Receipt) -> (Option<Jid>, Timestamp) {
    let by = jid(&receipt.source.sender);
    ((!by.is_group() && !by.is_status()).then_some(by), timestamp(receipt.timestamp))
}

/// A receipt that says the account read a chat on another of its devices (the phone):
/// what came until then is not unread here either.
pub fn read_elsewhere(receipt: &Receipt) -> Option<ChatMeta> {
    let ours = matches!(receipt.r#type, ReceiptType::ReadSelf)
        || (receipt.source.is_from_me && matches!(receipt.r#type, ReceiptType::Read | ReceiptType::Played));
    let chat = jid(&receipt.source.chat);
    if !ours || chat.is_status() {
        return None;
    }
    let mut meta = ChatMeta::new(chat);
    // The moment and not a plain zero: after a time away this receipt gets here before
    // the messages it is about, which the library hands over in batches.
    meta.read_until = Some(timestamp(receipt.timestamp));
    Some(meta)
}

/// What a refused connection means for the account, or `None` for the two codes
/// that are only the server being busy, which the library retries by itself.
///
/// The library reports a revoked device as a logout of its own as well; the
/// answer is the same either way, so seeing both is harmless.
pub fn refusal(reason: ConnectFailureReason) -> Option<LinkState> {
    if reason.is_logged_out() {
        Some(LinkState::LoggedOut)
    } else if reason == ConnectFailureReason::TempBanned {
        Some(LinkState::Blocked(BlockReason::TemporaryBan))
    } else if reason == ConnectFailureReason::ClientOutdated {
        Some(LinkState::Blocked(BlockReason::ClientOutdated))
    } else if reason.should_reconnect() {
        None
    } else {
        Some(LinkState::Blocked(BlockReason::Other(format!("connection refused ({reason:?})"))))
    }
}

// -- calls ------------------------------------------------------------------

/// The longest a call is taken to have lasted, in seconds: a day. What is beyond is a
/// record that cannot be right.
const LONGEST_CALL: i64 = 24 * 3600;

/// A call of the phone's history, as the history of this app keeps it. `from_me` is
/// whether the account placed it, as the library worked it out (the record's own
/// `is_incoming` cannot be trusted, see `CallLogSync`); `creator` who placed it; `me`
/// the account, to be told from the others of the call. `None` when the record does
/// not say enough: no id, no time, nobody on the other side.
pub fn call_record(
    record: &wa::CallLogRecord,
    creator: Option<&whatsapp_rust::Jid>,
    from_me: Option<bool>,
    me: Option<&Jid>,
) -> Option<CallRecord> {
    use wa::call_log_record::CallResult;
    let id = non_empty(record.call_id.as_deref())?;
    let start = record.start_time.filter(|secs| *secs > 0 && *secs < FOREVER_SECS)?;
    let parse = |text: &str| text.parse::<whatsapp_rust::Jid>().ok().map(|parsed| jid(&parsed));
    let creator =
        creator.map(jid).or_else(|| non_empty(record.call_creator_jid.as_deref()).and_then(|text| parse(&text)));
    let outgoing = match (from_me, &creator, me) {
        (Some(from_me), _, _) => from_me,
        (None, Some(creator), Some(me)) => creator == me,
        _ => !record.is_incoming.unwrap_or(true),
    };
    let group = non_empty(record.group_jid.as_deref()).and_then(|text| parse(&text)).filter(Jid::is_group);
    let chat = match (&group, outgoing) {
        (Some(group), _) => group.clone(),
        (None, false) => creator.filter(|creator| Some(creator) != me)?,
        (None, true) => record
            .participants
            .iter()
            .filter_map(|person| non_empty(person.user_jid.as_deref()).and_then(|text| parse(&text)))
            .find(|person| Some(person) != me && Some(person) != creator.as_ref())?,
    };
    let seconds = record.duration.unwrap_or(0).clamp(0, LONGEST_CALL) as u32;
    let outcome = match record.call_result {
        _ if seconds > 0 => CallOutcome::Answered,
        Some(CallResult::CONNECTED | CallResult::ACCEPTEDELSEWHERE | CallResult::ONGOING) => CallOutcome::Answered,
        Some(CallResult::REJECTED) => CallOutcome::Declined,
        Some(CallResult::MISSED) => CallOutcome::Missed,
        Some(CallResult::CANCELLED | CallResult::ABANDONED) if outgoing => CallOutcome::Cancelled,
        Some(CallResult::CANCELLED | CallResult::ABANDONED) => CallOutcome::Missed,
        // A call set for later has not happened.
        Some(CallResult::UPCOMING) => return None,
        _ => CallOutcome::Failed,
    };
    Some(CallRecord {
        id,
        chat,
        outgoing,
        video: record.is_video.unwrap_or(false),
        group: group.is_some() || record.participants.len() > 2,
        at: Timestamp::from_secs(start),
        seconds,
        outcome,
    })
}

#[cfg(test)]
// The library's protocol types are `#[non_exhaustive]`, so a test cannot build
// them with a struct literal (not even with `..Default::default()`): it makes a
// default value and sets the fields it cares about.
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use std::sync::Arc;

    use whatsapp_rust::protobuf::MessageField;
    use whatsapp_rust::types::message::{MessageInfo, MessageSource};

    use super::*;

    #[test]
    fn refused_connections_are_told_apart() {
        // A revoked or locked device must be linkable again, so it is a logout.
        for reason in [ConnectFailureReason::LoggedOut, ConnectFailureReason::AccountLocked] {
            assert_eq!(refusal(reason), Some(LinkState::LoggedOut));
        }
        assert_eq!(refusal(ConnectFailureReason::TempBanned), Some(LinkState::Blocked(BlockReason::TemporaryBan)));
        assert_eq!(
            refusal(ConnectFailureReason::ClientOutdated),
            Some(LinkState::Blocked(BlockReason::ClientOutdated))
        );
        // The server being busy is not the account's problem.
        assert_eq!(refusal(ConnectFailureReason::ServiceUnavailable), None);
        assert_eq!(refusal(ConnectFailureReason::InternalServerError), None);
        assert!(matches!(refusal(ConnectFailureReason::BadUserAgent), Some(LinkState::Blocked(BlockReason::Other(_)))));
    }

    const ALICE: &str = "5511911112222@s.whatsapp.net";
    const BOB: &str = "5511933334444@s.whatsapp.net";
    const GROUP: &str = "120363025246125486@g.us";
    const HIDDEN: &str = "79595088924837@lid";

    #[test]
    fn the_number_behind_a_hidden_address_comes_from_a_pair_in_either_order() {
        let (hidden, alice, group) = (Jid::new(HIDDEN), Jid::new(ALICE), Jid::new(GROUP));
        for found in [hidden_number(&hidden, &alice), hidden_number(&alice, &hidden)] {
            let found = found.unwrap();
            assert_eq!((found.jid.as_str(), found.phone.as_deref()), (HIDDEN, Some("5511911112222")));
            assert_eq!((found.name, found.push_name), (None, None));
        }
        assert_eq!(hidden_number(&alice, &Jid::new(BOB)), None);
        assert_eq!(hidden_number(&hidden, &group), None);
        assert_eq!(hidden_number(&hidden, &hidden), None);
    }

    #[test]
    fn a_history_chunk_says_who_people_are() {
        let mut rest = wa::HistorySync::default();
        let mut pushname = wa::Pushname::default();
        pushname.id = Some(ALICE.into());
        pushname.pushname = Some("ali".into());
        let mut nameless = wa::Pushname::default();
        nameless.id = Some(BOB.into());
        nameless.pushname = Some("-".into());
        rest.pushnames = vec![pushname, nameless];
        let mut pair = wa::PhoneNumberToLIDMapping::default();
        pair.pn_jid = Some(BOB.into());
        pair.lid_jid = Some(HIDDEN.into());
        rest.phone_number_to_lid_mappings = vec![pair];
        let mut saved = wa::InlineContact::default();
        saved.pn_jid = Some(BOB.into());
        saved.lid_jid = Some(HIDDEN.into());
        saved.full_name = Some("Bob Eletricista".into());
        rest.inline_contacts = vec![saved];

        let told = history_contacts(&rest);
        let about = |jid: &str| -> Vec<&ContactInfo> { told.iter().filter(|c| c.jid.as_str() == jid).collect() };
        assert_eq!(about(ALICE).len(), 1);
        assert_eq!(about(ALICE)[0].push_name.as_deref(), Some("ali"));
        // The pair, and the saved name under both addresses of the person.
        assert_eq!(about(HIDDEN).len(), 2);
        assert!(about(HIDDEN).iter().all(|c| c.phone.as_deref() == Some("5511933334444")));
        assert!(about(HIDDEN).iter().any(|c| c.name.as_deref() == Some("Bob Eletricista")));
        assert_eq!(about(BOB).len(), 1, "a person without a name is not given a dash for one");
        assert_eq!(about(BOB)[0].name.as_deref(), Some("Bob Eletricista"));

        let mut conversation = wa::Conversation::default();
        conversation.id = HIDDEN.into();
        conversation.pn_jid = Some(ALICE.into());
        assert_eq!(conversation_contact(&conversation).unwrap().phone.as_deref(), Some("5511911112222"));
        conversation.id = GROUP.into();
        assert_eq!(conversation_contact(&conversation), None);
    }

    fn about(id: &str, kind: wa::message::protocol_message::Type) -> wa::message::ProtocolMessage {
        let mut key = wa::MessageKey::default();
        key.id = Some(id.into());
        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.key = MessageField::some(key);
        protocol.r#type = Some(kind);
        protocol
    }

    #[test]
    fn an_edit_and_a_revoke_name_the_message_and_who_asked() {
        use wa::message::protocol_message::Type;

        let mut edit = about("3EB0ALVO", Type::MESSAGE_EDIT);
        edit.edited_message = MessageField::some(text("agora certo"));
        let mut message = wa::Message::default();
        message.protocol_message = MessageField::some(edit);
        let change = live_change(&inbound(message, dm_from(ALICE), "3EB0OUTRO", 5)).unwrap();
        assert_eq!((change.chat.as_str(), change.id.as_str(), change.by.as_str()), (ALICE, "3EB0ALVO", ALICE));
        assert!(!change.by_me);
        assert_eq!(change.change, Change::Edited("agora certo".into()));
        assert!(!format!("{change:?}").contains("agora certo"), "the words stay out of the logs");

        // From the phone of this account, in a group.
        let mut source = MessageSource::default();
        source.chat = wa_jid_of(GROUP);
        source.sender = wa_jid_of(BOB);
        source.is_from_me = true;
        let mut message = wa::Message::default();
        message.protocol_message = MessageField::some(about("3EB0MEU", Type::REVOKE));
        let change = live_change(&inbound(message, source, "3EB0X", 6)).unwrap();
        assert_eq!((change.chat.as_str(), change.id.as_str(), change.by_me), (GROUP, "3EB0MEU", true));
        assert_eq!(change.change, Change::Revoked);

        // Other protocol traffic, an edit without its new content and ordinary messages change nothing.
        let mut message = wa::Message::default();
        message.protocol_message = MessageField::some(wa::message::ProtocolMessage::default());
        assert!(live_change(&inbound(message, dm_from(ALICE), "3EB0Y", 7)).is_none());
        let mut message = wa::Message::default();
        message.protocol_message = MessageField::some(about("3EB0ALVO", Type::MESSAGE_EDIT));
        assert!(live_change(&inbound(message, dm_from(ALICE), "3EB0Z", 8)).is_none());
        assert!(live_change(&inbound(text("oi"), dm_from(ALICE), "3EB0W", 9)).is_none());
    }

    fn wa_jid_of(text: &str) -> whatsapp_rust::Jid {
        text.parse().unwrap()
    }

    fn text(body: &str) -> wa::Message {
        let mut message = wa::Message::default();
        message.conversation = Some(body.to_owned());
        message
    }

    fn inbound(message: wa::Message, source: MessageSource, id: &str, secs: i64) -> InboundMessage {
        let mut info = MessageInfo::default();
        info.id = id.into();
        info.source = source;
        info.timestamp = whatsapp_rust::Timestamp::from_secs(secs).unwrap();
        InboundMessage::builder().message(Arc::new(message)).info(Arc::new(info)).build()
    }

    fn dm_from(who: &str) -> MessageSource {
        let mut source = MessageSource::default();
        source.chat = wa_jid_of(who);
        source.sender = wa_jid_of(who);
        source
    }

    // -- describe --------------------------------------------------------------

    #[test]
    fn text_in_every_shape_is_text() {
        assert_eq!(describe(&text("oi")), Some((MessageKind::Text, Some("oi".into()))));

        let mut extended = wa::message::ExtendedTextMessage::default();
        extended.text = Some("com link https://x.y".into());
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some(extended);
        assert_eq!(describe(&message), Some((MessageKind::Text, Some("com link https://x.y".into()))));
    }

    #[test]
    fn wrappers_are_looked_through() {
        let mut ephemeral = wa::message::FutureProofMessage::default();
        ephemeral.message = MessageField::some(text("some sozinha"));
        let mut message = wa::Message::default();
        message.ephemeral_message = MessageField::some(ephemeral);
        assert_eq!(describe(&message), Some((MessageKind::Text, Some("some sozinha".into()))));
    }

    #[test]
    fn media_keeps_its_caption_and_voice_notes_are_told_apart() {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("  o recibo  ".into());
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        assert_eq!(describe(&message), Some((MessageKind::Image, Some("o recibo".into()))));

        let mut no_caption = wa::message::ImageMessage::default();
        no_caption.caption = Some("   ".into());
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(no_caption);
        assert_eq!(describe(&message), Some((MessageKind::Image, None)));

        let mut voice = wa::message::AudioMessage::default();
        voice.ptt = Some(true);
        let mut message = wa::Message::default();
        message.audio_message = MessageField::some(voice);
        assert_eq!(describe(&message), Some((MessageKind::Voice, None)));

        let mut song = wa::message::AudioMessage::default();
        song.ptt = Some(false);
        let mut message = wa::Message::default();
        message.audio_message = MessageField::some(song);
        assert_eq!(describe(&message), Some((MessageKind::Audio, None)));
    }

    #[test]
    fn a_document_is_found_by_its_file_name_when_it_has_no_caption() {
        let mut document = wa::message::DocumentMessage::default();
        document.file_name = Some("contrato-2026.pdf".into());
        let mut message = wa::Message::default();
        message.document_message = MessageField::some(document);
        assert_eq!(describe(&message), Some((MessageKind::Document, Some("contrato-2026.pdf".into()))));
    }

    #[test]
    fn places_contacts_and_polls_have_their_own_kinds() {
        let mut place = wa::message::LocationMessage::default();
        place.name = Some("Escritório".into());
        let mut message = wa::Message::default();
        message.location_message = MessageField::some(place);
        assert_eq!(describe(&message), Some((MessageKind::Location, Some("Escritório".into()))));

        let mut card = wa::message::ContactMessage::default();
        card.display_name = Some("Maria".into());
        let mut message = wa::Message::default();
        message.contact_message = MessageField::some(card);
        assert_eq!(describe(&message), Some((MessageKind::Contact, Some("Maria".into()))));
        // With a number in the card, it is kept under the name.
        let sent = super::super::outgoing::contact("Maria; Souza", "+55 11 98888-7777");
        assert_eq!(describe(&sent), Some((MessageKind::Contact, Some("Maria Souza\n+5511988887777".into()))));
        assert_eq!(
            card_phone("BEGIN:VCARD\nTEL;type=CELL:+55 11 3333-4444\nEND:VCARD").as_deref(),
            Some("551133334444")
        );
        assert_eq!(card_phone("BEGIN:VCARD\nFN:Sem número\nEND:VCARD"), None);

        let mut poll = wa::message::PollCreationMessage::default();
        poll.name = Some("Almoço?".into());
        let mut message = wa::Message::default();
        message.poll_creation_message = MessageField::some(poll);
        assert_eq!(describe(&message), Some((MessageKind::Poll, Some("Almoço?".into()))));

        let mut message = wa::Message::default();
        message.sticker_message = MessageField::some(wa::message::StickerMessage::default());
        assert_eq!(describe(&message), Some((MessageKind::Sticker, None)));
    }

    #[test]
    fn protocol_traffic_is_not_a_message() {
        let mut message = wa::Message::default();
        message.protocol_message = MessageField::some(wa::message::ProtocolMessage::default());
        assert_eq!(describe(&message), None);

        let mut message = wa::Message::default();
        message.reaction_message = MessageField::some(wa::message::ReactionMessage::default());
        assert_eq!(describe(&message), None);

        let mut message = wa::Message::default();
        message.sender_key_distribution_message =
            MessageField::some(wa::message::SenderKeyDistributionMessage::default());
        assert_eq!(describe(&message), None);
    }

    #[test]
    fn nothing_at_all_is_not_a_message_but_something_unknown_is_shown() {
        assert_eq!(describe(&wa::Message::default()), None);

        // Only bookkeeping: still nothing.
        let mut message = wa::Message::default();
        message.message_context_info = MessageField::some(wa::MessageContextInfo::default());
        assert_eq!(describe(&message), None);

        // What goes before several photos sent together: the photos say it themselves.
        let mut message = wa::Message::default();
        let mut album = wa::message::AlbumMessage::default();
        album.expected_image_count = Some(22);
        message.album_message = MessageField::some(album);
        assert_eq!(describe(&message), None);
        // And the ones kept before that was known are told from the rest.
        let raw = |message: &wa::Message| whatsapp_rust::waproto::codec::message_to_vec(message);
        assert!(raw_is_nothing(&raw(&message)));
        assert!(!raw_is_nothing(&raw(&text("oi"))) && !raw_is_nothing(&[]) && !raw_is_nothing(&[0xff, 0x01]));

        // A kind we do not render: visible as unsupported, never silently dropped.
        let mut message = wa::Message::default();
        message.buttons_message = MessageField::some(wa::message::ButtonsMessage::default());
        assert_eq!(describe(&message), Some((MessageKind::Unsupported, None)));
    }

    fn url_button(label: &str, url: &str) -> wa::HydratedTemplateButton {
        use wa::hydrated_template_button::{HydratedButton, HydratedURLButton};
        let mut link = HydratedURLButton::default();
        link.display_text = Some(label.into());
        link.url = Some(url.into());
        let mut button = wa::HydratedTemplateButton::default();
        button.hydrated_button = Some(HydratedButton::UrlButton(Box::new(link)));
        button
    }

    #[test]
    fn what_a_company_sends_is_read_as_text_with_the_links_of_its_buttons() {
        use wa::message::template_message::{Format, HydratedFourRowTemplate, hydrated_four_row_template::Title};
        let mut hydrated = HydratedFourRowTemplate::default();
        hydrated.title = Some(Title::HydratedTitleText("Pedido enviado".into()));
        hydrated.hydrated_content_text = Some("Olá! Recebemos seu pedido 702-6130124.".into());
        hydrated.hydrated_footer_text = Some("Amazon.com.br".into());
        hydrated.hydrated_buttons = vec![url_button("Ver pedido", "https://www.amazon.com.br/pedido")];
        let mut template = wa::message::TemplateMessage::default();
        template.format = Some(Format::HydratedFourRowTemplate(Box::new(hydrated.clone())));
        let mut message = wa::Message::default();
        message.template_message = MessageField::some(template);
        let expected = "Pedido enviado\n\nOlá! Recebemos seu pedido 702-6130124.\n\nAmazon.com.br\n\n\
                        Ver pedido: https://www.amazon.com.br/pedido";
        assert_eq!(describe(&message), Some((MessageKind::Text, Some(expected.to_owned()))));

        // The same template kept outside the oneof, as older senders do.
        let mut template = wa::message::TemplateMessage::default();
        template.hydrated_template = MessageField::some(hydrated);
        let mut message = wa::Message::default();
        message.template_message = MessageField::some(template);
        assert_eq!(describe(&message).unwrap().1.as_deref(), Some(expected));

        // And what was kept as unsupported reads the same now.
        let raw = whatsapp_rust::waproto::codec::message_to_vec(&message);
        assert_eq!(raw_words(&raw).as_deref(), Some(expected));
        assert_eq!(raw_words(&whatsapp_rust::waproto::codec::message_to_vec(&text("oi"))).as_deref(), Some("oi"));
    }

    #[test]
    fn interactive_messages_buttons_and_lists_are_read_by_their_words() {
        use wa::message::interactive_message::{Body, Footer, Header, InteractiveMessage as Kind, NativeFlowMessage};
        let mut flow = NativeFlowMessage::default();
        let mut button = wa::message::interactive_message::native_flow_message::NativeFlowButton::default();
        button.name = Some("cta_url".into());
        button.button_params_json = Some(
            r#"{"display_text":"Rastrear","url":"https:\/\/www.amazon.com.br\/rastreio","merchant_url":""}"#.into(),
        );
        flow.buttons = vec![button];
        let mut interactive = wa::message::InteractiveMessage::default();
        let mut header = Header::default();
        header.title = Some("Seu pedido saiu".into());
        interactive.header = MessageField::some(header);
        let mut body = Body::default();
        body.text = Some("Chega amanhã.".into());
        interactive.body = MessageField::some(body);
        let mut footer = Footer::default();
        footer.text = Some(" ".into());
        interactive.footer = MessageField::some(footer);
        interactive.interactive_message = Some(Kind::NativeFlowMessage(Box::new(flow)));
        let mut message = wa::Message::default();
        message.interactive_message = MessageField::some(interactive);
        assert_eq!(
            describe(&message).unwrap(),
            (
                MessageKind::Text,
                Some("Seu pedido saiu\n\nChega amanhã.\n\nRastrear: https://www.amazon.com.br/rastreio".into())
            )
        );

        let mut buttons = wa::message::ButtonsMessage::default();
        buttons.content_text = Some("Confirma a entrega?".into());
        let mut message = wa::Message::default();
        message.buttons_message = MessageField::some(buttons);
        assert_eq!(describe(&message).unwrap(), (MessageKind::Text, Some("Confirma a entrega?".into())));

        let mut list = wa::message::ListMessage::default();
        list.title = Some("Escolha".into());
        list.description = Some("Como prefere receber?".into());
        let mut message = wa::Message::default();
        message.list_message = MessageField::some(list);
        assert_eq!(describe(&message).unwrap().1.as_deref(), Some("Escolha\n\nComo prefere receber?"));

        let mut reply = wa::message::TemplateButtonReplyMessage::default();
        reply.selected_display_text = Some("Sim".into());
        let mut message = wa::Message::default();
        message.template_button_reply_message = MessageField::some(reply);
        assert_eq!(describe(&message).unwrap(), (MessageKind::Text, Some("Sim".into())));
    }

    // -- live messages -----------------------------------------------------------

    #[test]
    fn an_incoming_text_becomes_a_delivered_message_with_the_senders_name() {
        let mut info_source = dm_from(ALICE);
        info_source.chat = wa_jid_of("5511911112222:7@s.whatsapp.net"); // a device suffix
        let mut inbound = inbound(text("bom dia"), info_source, "3EB0AAAA", 1_700_000_000);
        let mut info = (*inbound.info).clone();
        info.push_name = "Alice".into();
        inbound.info = Arc::new(info);

        let message = live_message(&inbound).unwrap();
        assert_eq!(message.id.as_str(), "3EB0AAAA");
        assert_eq!(message.chat.as_str(), ALICE, "the device suffix is dropped");
        assert_eq!(message.sender.as_str(), ALICE);
        assert_eq!(message.sender_name.as_deref(), Some("Alice"));
        assert!(!message.from_me);
        assert_eq!(message.timestamp, Timestamp::from_secs(1_700_000_000));
        assert_eq!(message.kind, MessageKind::Text);
        assert_eq!(message.text.as_deref(), Some("bom dia"));
        assert_eq!(message.status, DeliveryStatus::Delivered);
        assert_eq!(message.raw, None, "a bare text is not stored twice");
    }

    fn linked(words: &str, address: &str, title: Option<&str>, about: Option<&str>) -> wa::Message {
        let mut extended = wa::message::ExtendedTextMessage::default();
        extended.text = Some(words.to_owned());
        extended.matched_text = Some(address.to_owned());
        extended.title = title.map(str::to_owned);
        extended.description = about.map(str::to_owned);
        extended.jpeg_thumbnail = Some(vec![0xff, 0xd8, 0xff, 9]);
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some(extended);
        message
    }

    #[test]
    fn a_product_of_a_catalog_is_a_card_and_an_order_is_read_by_its_words() {
        use wa::message::product_message::ProductSnapshot;
        let mut image = wa::message::ImageMessage::default();
        image.jpeg_thumbnail = Some(vec![0xff, 0xd8, 0xff, 7]);
        let mut snapshot = ProductSnapshot::default();
        snapshot.product_image = MessageField::some(image);
        snapshot.product_id = Some("7654321098765432".into());
        snapshot.title = Some("Bolo de cenoura".into());
        snapshot.description = Some("Com cobertura de chocolate.".into());
        snapshot.currency_code = Some("BRL".into());
        snapshot.price_amount1000 = Some(49_900);
        let mut product = wa::message::ProductMessage::default();
        product.product = MessageField::some(snapshot.clone());
        product.business_owner_jid = Some("5511940000001@s.whatsapp.net".into());
        let mut message = wa::Message::default();
        message.product_message = MessageField::some(product.clone());

        let address = "https://wa.me/p/7654321098765432/5511940000001";
        assert_eq!(describe(&message), Some((MessageKind::Text, Some(address.to_owned()))));
        let card = link_of(&message).expect("the card of the product");
        assert_eq!((card.url.as_str(), card.title.as_str()), (address, "Bolo de cenoura"));
        assert_eq!(card.description.as_deref(), Some("R$ 49,90 · Com cobertura de chocolate."));
        assert_eq!(card.thumbnail.as_deref(), Some(&[0xff, 0xd8, 0xff, 7][..]));

        // Without the address of whose it is there is nothing to open: it is told in words.
        product.business_owner_jid = None;
        let mut message = wa::Message::default();
        message.product_message = MessageField::some(product);
        assert_eq!(describe(&message).unwrap().1.as_deref(), Some("Produto: Bolo de cenoura · R$ 49,90"));
        assert_eq!(link_of(&message), None);

        let mut order = wa::message::OrderMessage::default();
        order.item_count = Some(3);
        order.total_amount1000 = Some(120_000);
        order.total_currency_code = Some("BRL".into());
        order.message = Some("Entrega amanhã cedo, por favor.".into());
        let mut message = wa::Message::default();
        message.order_message = MessageField::some(order);
        let expected = "Pedido: Pedido · 3 itens · R$ 120,00\nEntrega amanhã cedo, por favor.";
        assert_eq!(describe(&message).unwrap().1.as_deref(), Some(expected));
    }

    #[test]
    fn a_text_that_comes_with_the_page_of_its_address_keeps_it() {
        let words = "olha: https://exemplo.com.br/pao";
        let message = linked(words, "https://exemplo.com.br/pao", Some("Pão caseiro"), Some("Passo a passo."));
        let stored = live_message(&inbound(message, dm_from(ALICE), "3EB0LINK", 1_700_000_000)).unwrap();
        assert_eq!((stored.kind, stored.text.as_deref()), (MessageKind::Text, Some(words)));
        let link = stored.extra.and_then(|extra| extra.link).expect("the page that came with it");
        assert_eq!((link.url.as_str(), link.title.as_str()), ("https://exemplo.com.br/pao", "Pão caseiro"));
        assert_eq!(link.description.as_deref(), Some("Passo a passo."));
        assert_eq!(link.thumbnail.as_deref(), Some(&[0xff, 0xd8, 0xff, 9][..]));

        // Only a line about the page: it is what the card is called.
        let untitled = linked(words, "https://exemplo.com.br/pao", None, Some("Passo a passo."));
        let link = link_of(&untitled).unwrap();
        assert_eq!((link.title.as_str(), link.description), ("Passo a passo.", None));
        // A card for an address the words do not say, or with nothing to say, is not shown.
        assert_eq!(link_of(&linked("clique aqui", "https://outro.example/", Some("Banco"), None)), None);
        assert_eq!(link_of(&linked(words, "https://exemplo.com.br/pao", None, None)), None);
        assert_eq!(link_of(&linked(words, "  ", Some("Pão"), None)), None);
        // Words and nothing else have no page, and are kept as lightly as before.
        let plain = live_message(&inbound(text("https://exemplo.com.br/pao"), dm_from(ALICE), "3EB0P", 1)).unwrap();
        assert_eq!(plain.extra, None);
    }

    #[test]
    fn a_company_is_called_by_its_verified_name() {
        let mut inbound = inbound(text("pedido enviado"), dm_from(ALICE), "3EB0BBBB", 1_700_000_000);
        let mut info = (*inbound.info).clone();
        info.push_name = "".into();
        info.verified_name = Some(Box::new(whatsapp_rust::VerifiedName {
            name: Some("Amazon Brasil".into()),
            serial: None,
            issuer: None,
            certificate: None,
        }));
        inbound.info = Arc::new(info);
        assert_eq!(live_message(&inbound).unwrap().sender_name.as_deref(), Some("Amazon Brasil"));

        let mut info = (*inbound.info).clone();
        info.push_name = "amz".into();
        inbound.info = Arc::new(info);
        assert_eq!(live_message(&inbound).unwrap().sender_name.as_deref(), Some("Amazon Brasil"), "over its push name");
    }

    #[test]
    fn what_we_sent_from_the_phone_is_ours_and_has_no_sender_name() {
        let mut source = dm_from(BOB);
        source.is_from_me = true;
        source.sender = wa_jid_of(ALICE);
        let mut inbound = inbound(text("feito"), source, "3EB0BBBB", 5);
        let mut info = (*inbound.info).clone();
        info.push_name = "Eu".into();
        inbound.info = Arc::new(info);

        let message = live_message(&inbound).unwrap();
        assert!(message.from_me);
        assert_eq!(message.chat.as_str(), BOB);
        assert_eq!(message.sender_name, None);
        assert_eq!(message.status, DeliveryStatus::Sent);
    }

    #[test]
    fn a_group_message_keeps_the_group_as_chat_and_the_author_as_sender() {
        let mut source = MessageSource::default();
        source.chat = wa_jid_of(GROUP);
        source.sender = wa_jid_of("5511911112222:3@s.whatsapp.net");
        source.is_group = true;
        let message = live_message(&inbound(text("alguém aí?"), source, "3EB0CCCC", 9)).unwrap();
        assert_eq!(message.chat.as_str(), GROUP);
        assert_eq!(message.sender.as_str(), ALICE);
    }

    #[test]
    fn media_keeps_its_protobuf_for_the_download_keys() {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("foto".into());
        image.media_key = Some(vec![1, 2, 3, 4]);
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        let stored = live_message(&inbound(message, dm_from(ALICE), "3EB0DDDD", 1)).unwrap();
        let raw = stored.raw.expect("the keys to download it live in there");
        assert!(!raw.is_empty());
        assert!(raw.windows(4).any(|window| window == [1, 2, 3, 4]));
    }

    fn once_photo() -> wa::Message {
        let mut image = wa::message::ImageMessage::default();
        image.media_key = Some(vec![1, 2, 3, 4]);
        image.jpeg_thumbnail = Some(vec![0xff, 0xd8, 0xff]);
        image.view_once = Some(true);
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        message
    }

    #[test]
    fn what_is_to_be_seen_once_arrives_sealed_with_its_keys_and_no_preview() {
        let stored = live_message(&inbound(once_photo(), dm_from(ALICE), "3EB0AAAA", 1)).unwrap();
        assert_eq!((stored.kind, stored.once()), (MessageKind::Image, Some(Once::Sealed)));
        assert!(stored.can_open_once());
        assert!(stored.raw.is_some(), "the keys open it, the one time");
        assert_eq!(stored.media.unwrap().thumbnail, None);

        // The older shape: the photo inside a wrapper that says it.
        let mut plain = wa::message::ImageMessage::default();
        plain.media_key = Some(vec![9; 4]);
        let mut inner = wa::Message::default();
        inner.image_message = MessageField::some(plain);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut wrapped = wa::Message::default();
        wrapped.view_once_message_v2 = MessageField::some(wrapper);
        let stored = live_message(&inbound(wrapped, dm_from(ALICE), "3EB0AAAB", 1)).unwrap();
        assert_eq!((stored.kind, stored.once()), (MessageKind::Image, Some(Once::Sealed)));

        // A photo like any other is not.
        let mut usual = wa::Message::default();
        usual.image_message = MessageField::some(wa::message::ImageMessage::default());
        assert_eq!(live_message(&inbound(usual, dm_from(ALICE), "3EB0AAAC", 1)).unwrap().once(), None);
    }

    #[test]
    fn one_of_ours_to_be_seen_once_keeps_no_keys() {
        let mut source = dm_from(ALICE);
        source.is_from_me = true;
        let stored = live_message(&inbound(once_photo(), source, "3EB0AAAD", 1)).unwrap();
        assert_eq!(stored.once(), Some(Once::Sealed));
        assert!(!stored.can_open_once());
        assert_eq!(stored.raw, None);
    }

    #[test]
    fn a_message_sent_on_from_another_conversation_says_so() {
        let mut audio = wa::message::AudioMessage::default();
        audio.ptt = Some(true);
        let mut message = wa::Message::default();
        message.audio_message = MessageField::some(audio.clone());
        let plain = live_message(&inbound(message, dm_from(ALICE), "3EB0EEE1", 1)).unwrap();
        assert!(!plain.forwarded);

        let mut context = wa::ContextInfo::default();
        context.is_forwarded = Some(true);
        audio.context_info = MessageField::some(context);
        let mut message = wa::Message::default();
        message.audio_message = MessageField::some(audio);
        let sent_on = live_message(&inbound(message, dm_from(ALICE), "3EB0EEE2", 2)).unwrap();
        assert!(sent_on.forwarded);
        // The record kept with it says so too: what was here before is told from it.
        assert!(raw_is_forwarded(&sent_on.raw.unwrap()));
        assert!(!raw_is_forwarded(&plain.raw.unwrap()));
        assert!(!raw_is_forwarded(b"not a record at all"));
    }

    #[test]
    fn protocol_traffic_produces_no_message() {
        let mut message = wa::Message::default();
        message.protocol_message = MessageField::some(wa::message::ProtocolMessage::default());
        assert!(live_message(&inbound(message, dm_from(ALICE), "3EB0EEEE", 1)).is_none());
    }

    // -- history -----------------------------------------------------------------

    /// A photo as it goes out in high definition: `first` is the id of the lighter copy.
    fn photo(pixels: u32, first: Option<&str>) -> wa::Message {
        photo_tied(pixels, first, wa::message_association::AssociationType::HD_IMAGE_DUAL_UPLOAD)
    }

    fn photo_tied(pixels: u32, first: Option<&str>, tie: wa::message_association::AssociationType) -> wa::Message {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("a placa".into());
        image.width = Some(pixels);
        image.height = Some(pixels);
        image.media_key = Some(vec![pixels as u8; 4]);
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        if let Some(first) = first {
            let mut key = wa::MessageKey::default();
            key.id = Some(first.to_owned());
            let mut association = wa::MessageAssociation::default();
            association.association_type = Some(tie);
            association.parent_message_key = MessageField::some(key);
            let mut context = wa::MessageContextInfo::default();
            context.message_association = MessageField::some(association);
            message.message_context_info = MessageField::some(context);
        }
        message
    }

    #[test]
    fn the_sharp_copy_of_a_photo_is_the_message_of_its_lighter_copy() {
        let light = live_message(&inbound(photo(100, None), dm_from(ALICE), "3EB0LEVE", 1)).unwrap();
        assert_eq!(light.id.as_str(), "3EB0LEVE");
        assert!(!light.media.as_ref().unwrap().sharper);

        let sharp = live_message(&inbound(photo(200, Some("3EB0LEVE")), dm_from(ALICE), "3EB0NITIDA", 2)).unwrap();
        assert_eq!(sharp.id.as_str(), "3EB0LEVE", "one message, under the id of the first copy");
        let info = sharp.media.as_ref().unwrap();
        assert!(info.sharper);
        assert_eq!(info.width, 200);
        assert_eq!(raw_sharper_of(sharp.raw.as_deref().unwrap()).as_deref(), Some("3EB0LEVE"));
        assert_eq!(raw_sharper_of(light.raw.as_deref().unwrap()), None);
        assert_eq!(raw_sharper_of(&[0xff, 0x01]), None);

        // Photos sent together name the line that goes before them: each is its own message.
        let in_album = photo_tied(100, Some("3EB0ALBUM"), wa::message_association::AssociationType::MEDIA_ALBUM);
        let one = live_message(&inbound(in_album, dm_from(ALICE), "3EB0UMA", 3)).unwrap();
        assert_eq!(one.id.as_str(), "3EB0UMA");
        assert!(!one.media.unwrap().sharper);

        // What the phone tells of the past has both copies too.
        let mut conversation = wa::Conversation::default();
        conversation.id = ALICE.to_owned();
        conversation.messages = vec![
            history_entry("3EB0NITIDA", false, None, 101, None, Some(photo(200, Some("3EB0LEVE")))),
            history_entry("3EB0LEVE", false, None, 100, None, Some(photo(100, None))),
        ];
        let old = history_messages(&conversation, None);
        assert_eq!(old.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["3EB0LEVE", "3EB0LEVE"]);
        assert_eq!(old.iter().map(|m| m.media.as_ref().unwrap().sharper).collect::<Vec<_>>(), [true, false]);
    }

    fn history_entry(
        id: &str,
        from_me: bool,
        participant: Option<&str>,
        secs: u64,
        status: Option<WaStatus>,
        body: Option<wa::Message>,
    ) -> wa::HistorySyncMsg {
        let mut key = wa::MessageKey::default();
        key.id = Some(id.to_owned());
        key.from_me = Some(from_me);
        key.participant = participant.map(str::to_owned);
        let mut web = wa::WebMessageInfo::default();
        web.key = MessageField::some(key);
        web.message_timestamp = Some(secs);
        web.status = status;
        web.message = body.map(MessageField::some).unwrap_or_default();
        let mut entry = wa::HistorySyncMsg::default();
        entry.message = MessageField::some(web);
        entry
    }

    #[test]
    fn history_messages_know_who_wrote_them_and_how_far_they_got() {
        let mut conversation = wa::Conversation::default();
        conversation.id = GROUP.to_owned();
        conversation.messages = vec![
            history_entry("A1", false, Some(ALICE), 100, None, Some(text("da alice"))),
            history_entry("B1", true, None, 200, Some(WaStatus::READ), Some(text("minha"))),
            history_entry("C1", true, None, 300, Some(WaStatus::SERVER_ACK), Some(text("a caminho"))),
            history_entry("D1", false, Some(BOB), 400, None, None), // a group event: no body
            history_entry("", false, Some(BOB), 500, None, Some(text("sem id"))),
        ];
        let me = Jid::new(BOB);
        let messages = history_messages(&conversation, Some(&me));
        let summary: Vec<_> = messages
            .iter()
            .map(|m| (m.id.as_str().to_owned(), m.sender.as_str().to_owned(), m.from_me, m.timestamp, m.status))
            .collect();
        assert_eq!(
            summary,
            [
                ("A1".to_owned(), ALICE.to_owned(), false, Timestamp::from_secs(100), DeliveryStatus::Delivered),
                ("B1".to_owned(), BOB.to_owned(), true, Timestamp::from_secs(200), DeliveryStatus::Read),
                ("C1".to_owned(), BOB.to_owned(), true, Timestamp::from_secs(300), DeliveryStatus::Sent),
            ]
        );
        assert!(messages.iter().all(|m| m.chat.as_str() == GROUP));
    }

    #[test]
    fn history_in_a_direct_chat_uses_the_chat_as_the_other_side() {
        let mut conversation = wa::Conversation::default();
        conversation.id = ALICE.to_owned();
        conversation.messages = vec![history_entry("A1", false, None, 100, None, Some(text("oi")))];
        let messages = history_messages(&conversation, None);
        assert_eq!(messages[0].sender.as_str(), ALICE);
    }

    #[test]
    fn a_conversation_becomes_chat_settings() {
        let mut conversation = wa::Conversation::default();
        conversation.id = ALICE.to_owned();
        conversation.name = Some("Alice Silva".into());
        conversation.pinned = Some(3);
        conversation.archived = Some(false);
        conversation.mute_end_time = Some(2_000_000_000);
        conversation.unread_count = Some(4);
        let meta = conversation_meta(&conversation);
        assert_eq!(meta.jid.as_str(), ALICE);
        assert_eq!(meta.name.as_deref(), Some("Alice Silva"));
        assert_eq!(meta.pinned, Some(true));
        assert_eq!(meta.archived, Some(false));
        assert_eq!(meta.muted_until, Some(Some(Timestamp::from_secs(2_000_000_000))));
        assert_eq!(meta.unread, Some(4));
    }

    #[test]
    fn a_conversation_without_settings_is_unpinned_unmuted_and_read() {
        let mut conversation = wa::Conversation::default();
        conversation.id = BOB.to_owned();
        let meta = conversation_meta(&conversation);
        assert_eq!(meta.pinned, Some(false));
        assert_eq!(meta.archived, Some(false));
        assert_eq!(meta.muted_until, Some(None));
        assert_eq!(meta.unread, Some(0));
        assert_eq!(meta.name, None);
    }

    #[test]
    fn a_chat_marked_unread_counts_at_least_one_and_the_display_name_is_a_fallback() {
        let mut conversation = wa::Conversation::default();
        conversation.id = ALICE.to_owned();
        conversation.marked_as_unread = Some(true);
        conversation.display_name = Some("Alice do Financeiro".into());
        let meta = conversation_meta(&conversation);
        assert_eq!(meta.unread, Some(1));
        assert_eq!(meta.name.as_deref(), Some("Alice do Financeiro"));

        // A name the phone knows wins over the display name.
        conversation.name = Some("Alice Silva".into());
        assert_eq!(conversation_meta(&conversation).name.as_deref(), Some("Alice Silva"));

        // Already unread counts are not lowered by the flag.
        conversation.unread_count = Some(5);
        assert_eq!(conversation_meta(&conversation).unread, Some(5));
    }

    // -- settings changed on the phone --------------------------------------------------

    fn mute_update(muted: bool, end: Option<i64>) -> MuteUpdate {
        let mut action = wa::sync_action_value::MuteAction::default();
        action.muted = Some(muted);
        action.mute_end_timestamp = end;
        MuteUpdate::builder()
            .jid(wa_jid_of(ALICE))
            .timestamp(whatsapp_rust::Timestamp::from_secs(1).unwrap())
            .action(Box::new(action))
            .from_full_sync(false)
            .build()
    }

    #[test]
    fn muting_for_a_while_forever_and_unmuting() {
        let until = mute_meta(&mute_update(true, Some(1_900_000_000_000)));
        assert_eq!(until.muted_until, Some(Some(Timestamp::from_millis(1_900_000_000_000))));

        let forever = mute_meta(&mute_update(true, Some(-1)));
        assert_eq!(forever.muted_until, Some(Some(Timestamp::from_secs(FOREVER_SECS))));
        let forever_without_end = mute_meta(&mute_update(true, None));
        assert_eq!(forever_without_end.muted_until, Some(Some(Timestamp::from_secs(FOREVER_SECS))));

        let unmuted = mute_meta(&mute_update(false, None));
        assert_eq!(unmuted.muted_until, Some(None));
        assert_eq!(unmuted.jid.as_str(), ALICE);
    }

    #[test]
    fn pin_archive_and_read_state_follow_the_phone() {
        let mut pin = wa::sync_action_value::PinAction::default();
        pin.pinned = Some(true);
        let update = PinUpdate::builder()
            .jid(wa_jid_of(ALICE))
            .timestamp(whatsapp_rust::Timestamp::from_secs(1).unwrap())
            .action(Box::new(pin))
            .from_full_sync(true)
            .build();
        assert_eq!(pin_meta(&update).pinned, Some(true));

        let mut archive = wa::sync_action_value::ArchiveChatAction::default();
        archive.archived = Some(true);
        let update = ArchiveUpdate::builder()
            .jid(wa_jid_of(ALICE))
            .timestamp(whatsapp_rust::Timestamp::from_secs(1).unwrap())
            .action(Box::new(archive))
            .from_full_sync(true)
            .build();
        assert_eq!(archive_meta(&update).archived, Some(true));

        let read_update = |read: bool, at: Option<i64>| {
            let mut action = wa::sync_action_value::MarkChatAsReadAction::default();
            action.read = Some(read);
            MarkChatAsReadUpdate::builder()
                .jid(wa_jid_of(ALICE))
                .timestamp(whatsapp_rust::Timestamp::from_secs(1).unwrap())
                .maybe_action_timestamp(at.map(|at| whatsapp_rust::Timestamp::from_secs(at).unwrap()))
                .action(Box::new(action))
                .from_full_sync(false)
                .build()
        };
        // Read at a moment that is known: only what came until then.
        let read = read_meta(&read_update(true, Some(90)));
        assert_eq!((read.unread, read.read_until), (None, Some(Timestamp::from_secs(90))));
        assert_eq!(read_meta(&read_update(true, None)).unread, Some(0));
        let unread = read_meta(&read_update(false, Some(90)));
        assert_eq!((unread.unread, unread.read_until), (Some(1), None));
    }

    // -- receipts ------------------------------------------------------------------------

    fn receipt_of(kind: ReceiptType, ids: &[&str], from_me: bool) -> Receipt {
        let mut source = dm_from(ALICE);
        source.is_from_me = from_me;
        Receipt::builder()
            .source(source)
            .message_ids(ids.iter().map(|id| (*id).into()).collect())
            .timestamp(whatsapp_rust::Timestamp::from_secs(1).unwrap())
            .r#type(kind)
            .offline(false)
            .build()
    }

    #[test]
    fn receipts_map_to_how_far_a_message_got() {
        let check = |kind, expected| {
            let (chat, ids, status) = receipt(&receipt_of(kind, &["X", "Y"], false)).unwrap();
            assert_eq!(chat.as_str(), ALICE);
            assert_eq!(ids.iter().map(MessageId::as_str).collect::<Vec<_>>(), ["X", "Y"]);
            assert_eq!(status, expected);
        };
        check(ReceiptType::Delivered, DeliveryStatus::Delivered);
        check(ReceiptType::Read, DeliveryStatus::Read);
        check(ReceiptType::Played, DeliveryStatus::Played);
        check(ReceiptType::Sent, DeliveryStatus::Sent);
    }

    #[test]
    fn receipts_about_something_else_are_ignored() {
        assert!(receipt(&receipt_of(ReceiptType::Retry, &["X"], false)).is_none());
        assert!(receipt(&receipt_of(ReceiptType::ReadSelf, &["X"], false)).is_none());
        // Read on the phone: the chat is read here too, until the moment of the receipt.
        // Somebody else's reading is not that.
        let until = Some(Timestamp::from_secs(1));
        let read = read_elsewhere(&receipt_of(ReceiptType::ReadSelf, &["X"], false)).unwrap();
        assert_eq!((read.unread, read.read_until), (None, until));
        assert_eq!(
            read_elsewhere(&receipt_of(ReceiptType::Read, &["X"], true)).and_then(|meta| meta.read_until),
            until
        );
        assert!(read_elsewhere(&receipt_of(ReceiptType::Read, &["X"], false)).is_none());
        assert!(read_elsewhere(&receipt_of(ReceiptType::Delivered, &["X"], true)).is_none());
        assert!(receipt(&receipt_of(ReceiptType::Read, &["X"], true)).is_none(), "our own receipt");
        assert!(receipt(&receipt_of(ReceiptType::Read, &[], false)).is_none());
    }

    // -- identifiers -----------------------------------------------------------------------

    #[test]
    fn jids_round_trip_and_garbage_is_refused() {
        let ours = Jid::new("5511911112222@s.whatsapp.net");
        let theirs = wa_jid(&ours).unwrap();
        assert_eq!(jid(&theirs), ours);
        assert_eq!(jid(&wa_jid_of("5511911112222:9@s.whatsapp.net")), ours);
        assert_eq!(jid(&wa_jid_of(GROUP)).as_str(), GROUP);
        assert!(wa_jid(&Jid::new("")).is_none());
    }

    #[test]
    fn muting_forever_cannot_overflow_a_timestamp() {
        let mut conversation = wa::Conversation::default();
        conversation.id = ALICE.to_owned();
        conversation.mute_end_time = Some(u64::MAX);
        let meta = conversation_meta(&conversation);
        assert_eq!(meta.muted_until, Some(Some(Timestamp::from_secs(FOREVER_SECS))));
    }

    #[test]
    fn a_call_of_the_phone_s_history_is_kept_with_the_other_side() {
        use wa::call_log_record::{CallResult, ParticipantInfo};
        let me = Jid::new("5511900000000@s.whatsapp.net");
        let ana: whatsapp_rust::Jid = "5511911112222@s.whatsapp.net".parse().unwrap();
        let mut record = wa::CallLogRecord::default();
        record.call_id = Some("C1".into());
        record.start_time = Some(1_700_000_000);
        record.duration = Some(95);
        record.is_video = Some(true);
        record.call_result = Some(CallResult::CONNECTED);
        // Received: the other side is who placed it.
        let got = call_record(&record, Some(&ana), Some(false), Some(&me)).unwrap();
        assert_eq!(got.chat, Jid::new("5511911112222@s.whatsapp.net"));
        assert!(!got.outgoing && got.video && !got.group);
        assert_eq!(
            (got.seconds, got.outcome, got.at),
            (95, CallOutcome::Answered, Timestamp::from_secs(1_700_000_000))
        );

        // Placed: the other side is among who was in it.
        let mut other = ParticipantInfo::default();
        other.user_jid = Some("5511933334444@s.whatsapp.net".into());
        record.participants = vec![other];
        record.duration = None;
        record.call_result = Some(CallResult::CANCELLED);
        let me_wa: whatsapp_rust::Jid = me.as_str().parse().unwrap();
        let placed = call_record(&record, Some(&me_wa), Some(true), Some(&me)).unwrap();
        assert_eq!(placed.chat, Jid::new("5511933334444@s.whatsapp.net"));
        assert_eq!((placed.outgoing, placed.outcome), (true, CallOutcome::Cancelled));

        // Of a group: kept under the group.
        record.group_jid = Some("120363000@g.us".into());
        record.call_result = Some(CallResult::MISSED);
        let grouped = call_record(&record, Some(&ana), Some(false), Some(&me)).unwrap();
        assert_eq!(
            (grouped.chat.as_str(), grouped.group, grouped.outcome),
            ("120363000@g.us", true, CallOutcome::Missed)
        );

        // Without an id, a time or someone on the other side, there is nothing to keep.
        let mut nameless = record.clone();
        nameless.call_id = None;
        assert!(call_record(&nameless, Some(&ana), None, None).is_none());
        let mut timeless = record.clone();
        timeless.start_time = None;
        assert!(call_record(&timeless, Some(&ana), None, None).is_none());
        record.group_jid = None;
        record.participants.clear();
        assert!(call_record(&record, Some(&me_wa), Some(true), Some(&me)).is_none());
    }
}
