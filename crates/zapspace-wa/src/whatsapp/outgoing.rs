//! Turns an uploaded attachment into the protobuf message to send.
//!
//! Pure: no I/O and nothing async, so all of it is tested without a connection.
//!
//! `whatsapp-rust` has builders of its own, but they take its `UploadResponse`,
//! which cannot be built outside the library (so they cannot be tested here),
//! and they leave out the pixel size every client uses to lay a bubble out
//! before the picture is downloaded. These do both.

use whatsapp_rust::waproto::whatsapp as wa;
use zapspace_model::{LinkPreview, MessageKind, OutgoingMedia};

/// What the CDN answered when the encrypted file went up: where it is and the
/// keys to open it. The same fields as `whatsapp_rust::upload::UploadResponse`.
#[derive(Clone)]
pub struct Uploaded {
    pub url: String,
    pub direct_path: String,
    pub media_key: [u8; 32],
    pub file_enc_sha256: [u8; 32],
    pub file_sha256: [u8; 32],
    pub file_length: u64,
    pub media_key_timestamp: i64,
    /// Per-64-KiB checks that let a video or a voice note play before it has
    /// finished downloading. Audio and video only.
    pub streaming_sidecar: Option<Vec<u8>>,
}

impl From<&whatsapp_rust::upload::UploadResponse> for Uploaded {
    fn from(upload: &whatsapp_rust::upload::UploadResponse) -> Self {
        Self {
            url: upload.url.clone(),
            direct_path: upload.direct_path.clone(),
            media_key: upload.media_key,
            file_enc_sha256: upload.file_enc_sha256,
            file_sha256: upload.file_sha256,
            file_length: upload.file_length,
            media_key_timestamp: upload.media_key_timestamp,
            streaming_sidecar: upload.streaming_sidecar.clone(),
        }
    }
}

/// Whole seconds, rounded up, and never zero for something that has a length:
/// WhatsApp shows "0:00" for a voice note of 400 ms otherwise.
fn seconds(duration_ms: u32) -> Option<u32> {
    (duration_ms > 0).then(|| duration_ms.div_ceil(1000))
}

fn nonzero(value: u32) -> Option<u32> {
    (value > 0).then_some(value)
}

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The MIME type of the sound a sticker carries (what `zapspace-media` makes).
const STICKER_SOUND_MIME: &str = "audio/mp4";

/// Somebody's contact card: a name and a phone number, as the card other WhatsApp apps
/// open a chat from.
pub fn contact(name: &str, phone: &str) -> wa::Message {
    use whatsapp_rust::waproto::protobuf::MessageField;

    // A card is lines: nothing of the name may start one, or end a field.
    let name: String = name.chars().map(|c| if c.is_control() || c == ';' { ' ' } else { c }).collect();
    let name = name.trim();
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    let vcard =
        format!("BEGIN:VCARD\nVERSION:3.0\nN:;{name};;;\nFN:{name}\nTEL;type=CELL;waid={digits}:+{digits}\nEND:VCARD");
    let mut card = wa::message::ContactMessage::default();
    card.display_name = Some(name.to_owned());
    card.vcard = Some(vcard);
    let mut message = wa::Message::default();
    message.contact_message = MessageField::some(card);
    message
}

/// The message of a text. Words and nothing else go as they are; with `context` (the
/// message they answer, the people they point at) or with the page of their address
/// (`link`) they go as an extended text. The page is the card the other side draws: the
/// address as it is written in the words, the title, a line about it and a small JPEG.
pub fn text(words: String, context: Option<wa::ContextInfo>, link: Option<&LinkPreview>) -> wa::Message {
    use whatsapp_rust::waproto::protobuf::MessageField;

    // A page whose address is not in the words would be a card for something else.
    let link = link.filter(|link| !link.url.is_empty() && words.contains(link.url.as_str()));
    if context.is_none() && link.is_none() {
        let mut message = wa::Message::default();
        message.conversation = Some(words);
        return message;
    }
    let mut extended = wa::message::ExtendedTextMessage::default();
    extended.text = Some(words);
    if let Some(context) = context {
        extended.context_info = MessageField::some(context);
    }
    if let Some(link) = link {
        extended.matched_text = Some(link.url.clone());
        extended.title = Some(link.title.clone());
        extended.description = link.description.clone();
        extended.jpeg_thumbnail = link.thumbnail.clone();
        extended.preview_type = Some(wa::message::extended_text_message::PreviewType::NONE);
    }
    let mut message = wa::Message::default();
    message.extended_text_message = MessageField::some(extended);
    message
}

/// Says who the caption of an attachment points at, so that their phones tell them.
pub fn point_at(message: &mut wa::Message, pointed: &[String]) {
    use whatsapp_rust::waproto::protobuf::MessageField;

    if pointed.is_empty() {
        return;
    }
    let mut context = wa::ContextInfo::default();
    context.mentioned_jid = pointed.to_vec();
    if let Some(image) = message.image_message.as_option_mut() {
        image.context_info = MessageField::some(context);
    } else if let Some(video) = message.video_message.as_option_mut() {
        video.context_info = MessageField::some(context);
    } else if let Some(document) = message.document_message.as_option_mut() {
        document.context_info = MessageField::some(context);
    }
}

/// The message to send for an uploaded attachment, or `None` for a kind that is
/// not an attachment (a text, a place, a contact).
///
/// `sound` is for a sticker that makes one: the upload of its audio file, which
/// goes inside the sticker itself. It is ignored for anything that is not a sticker.
pub fn message(upload: Uploaded, sound: Option<Uploaded>, media: &OutgoingMedia) -> Option<wa::Message> {
    use whatsapp_rust::waproto::protobuf::MessageField;

    let info = &media.info;
    let thumbnail = info.thumbnail.clone();
    let mut message = wa::Message::default();
    match media.kind {
        MessageKind::Image => {
            let mut image = wa::message::ImageMessage::default();
            image.url = Some(upload.url);
            image.direct_path = Some(upload.direct_path);
            image.media_key = Some(upload.media_key.to_vec());
            image.file_sha256 = Some(upload.file_sha256.to_vec());
            image.file_enc_sha256 = Some(upload.file_enc_sha256.to_vec());
            image.file_length = Some(upload.file_length);
            image.media_key_timestamp = Some(upload.media_key_timestamp);
            image.mimetype = Some(info.mime.clone());
            image.caption = media.caption.clone();
            image.jpeg_thumbnail = thumbnail;
            image.width = nonzero(info.width);
            image.height = nonzero(info.height);
            image.view_once = media.once.then_some(true);
            if media.once {
                // Nothing of it is to be seen before it is opened.
                image.jpeg_thumbnail = None;
            }
            message.image_message = MessageField::some(image);
        }
        MessageKind::Video => {
            let mut video = wa::message::VideoMessage::default();
            video.url = Some(upload.url);
            video.direct_path = Some(upload.direct_path);
            video.media_key = Some(upload.media_key.to_vec());
            video.file_sha256 = Some(upload.file_sha256.to_vec());
            video.file_enc_sha256 = Some(upload.file_enc_sha256.to_vec());
            video.file_length = Some(upload.file_length);
            video.media_key_timestamp = Some(upload.media_key_timestamp);
            video.streaming_sidecar = upload.streaming_sidecar;
            video.mimetype = Some(info.mime.clone());
            video.caption = media.caption.clone();
            video.jpeg_thumbnail = thumbnail;
            video.seconds = seconds(info.duration_ms);
            video.gif_playback = info.animated.then_some(true);
            video.width = nonzero(info.width);
            video.height = nonzero(info.height);
            // A clip that loops is never one to be seen a single time.
            let once = media.once && !info.animated;
            video.view_once = once.then_some(true);
            if once {
                video.jpeg_thumbnail = None;
            }
            message.video_message = MessageField::some(video);
        }
        MessageKind::Audio | MessageKind::Voice => {
            let mut audio = wa::message::AudioMessage::default();
            audio.url = Some(upload.url);
            audio.direct_path = Some(upload.direct_path);
            audio.media_key = Some(upload.media_key.to_vec());
            audio.file_sha256 = Some(upload.file_sha256.to_vec());
            audio.file_enc_sha256 = Some(upload.file_enc_sha256.to_vec());
            audio.file_length = Some(upload.file_length);
            audio.media_key_timestamp = Some(upload.media_key_timestamp);
            audio.streaming_sidecar = upload.streaming_sidecar;
            audio.mimetype = Some(info.mime.clone());
            audio.seconds = seconds(info.duration_ms);
            audio.ptt = Some(media.kind == MessageKind::Voice);
            audio.waveform = info.waveform.clone();
            audio.view_once = media.once.then_some(true);
            message.audio_message = MessageField::some(audio);
        }
        MessageKind::Document => {
            let mut document = wa::message::DocumentMessage::default();
            document.url = Some(upload.url);
            document.direct_path = Some(upload.direct_path);
            document.media_key = Some(upload.media_key.to_vec());
            document.file_sha256 = Some(upload.file_sha256.to_vec());
            document.file_enc_sha256 = Some(upload.file_enc_sha256.to_vec());
            document.file_length = Some(upload.file_length);
            document.media_key_timestamp = Some(upload.media_key_timestamp);
            document.mimetype = Some(info.mime.clone());
            document.file_name = info.file_name.clone();
            document.title = info.file_name.clone();
            document.caption = media.caption.clone();
            document.jpeg_thumbnail = thumbnail;
            message.document_message = MessageField::some(document);
        }
        MessageKind::Sticker => {
            let mut sticker = wa::message::StickerMessage::default();
            sticker.url = Some(upload.url);
            sticker.direct_path = Some(upload.direct_path);
            sticker.media_key = Some(upload.media_key.to_vec());
            sticker.file_sha256 = Some(upload.file_sha256.to_vec());
            sticker.file_enc_sha256 = Some(upload.file_enc_sha256.to_vec());
            sticker.file_length = Some(upload.file_length);
            sticker.media_key_timestamp = Some(upload.media_key_timestamp);
            sticker.mimetype = Some(info.mime.clone());
            sticker.width = nonzero(info.width);
            sticker.height = nonzero(info.height);
            sticker.is_animated = info.animated.then_some(true);
            // Stickers carry a PNG preview, unlike every other attachment.
            sticker.png_thumbnail = thumbnail.filter(|bytes| bytes.starts_with(PNG_MAGIC));
            if let Some(sound) = sound {
                let mut audio = wa::message::AudioMessage::default();
                audio.url = Some(sound.url);
                audio.direct_path = Some(sound.direct_path);
                audio.media_key = Some(sound.media_key.to_vec());
                audio.file_sha256 = Some(sound.file_sha256.to_vec());
                audio.file_enc_sha256 = Some(sound.file_enc_sha256.to_vec());
                audio.file_length = Some(sound.file_length);
                audio.media_key_timestamp = Some(sound.media_key_timestamp);
                audio.streaming_sidecar = sound.streaming_sidecar;
                audio.mimetype = Some(STICKER_SOUND_MIME.to_owned());
                audio.seconds = seconds(info.duration_ms);
                audio.ptt = Some(false);
                sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(audio)));
            }
            message.sticker_message = MessageField::some(sticker);
        }
        MessageKind::Text
        | MessageKind::Location
        | MessageKind::Contact
        | MessageKind::Poll
        | MessageKind::System
        | MessageKind::Revoked
        | MessageKind::Unsupported => return None,
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use zapspace_model::MediaInfo;

    use super::super::convert::{describe, link_of, media_info};
    use super::*;

    fn page() -> LinkPreview {
        LinkPreview {
            url: "https://exemplo.com.br/pao".into(),
            title: "Pão caseiro".into(),
            description: Some("Receita de pão, passo a passo.".into()),
            thumbnail: Some(vec![0xff, 0xd8, 0xff, 1, 2, 3]),
            size: None,
        }
    }

    #[test]
    fn a_text_takes_the_page_of_its_address_along_and_it_is_read_back_on_the_other_side() {
        let words = "olha que bom: https://exemplo.com.br/pao";
        let message = text(words.to_owned(), None, Some(&page()));
        let extended = message.extended_text_message.as_option().expect("an extended text");
        assert_eq!(extended.text.as_deref(), Some(words));
        assert_eq!(extended.matched_text.as_deref(), Some("https://exemplo.com.br/pao"));
        assert_eq!(extended.title.as_deref(), Some("Pão caseiro"));
        assert_eq!(extended.description.as_deref(), Some("Receita de pão, passo a passo."));
        assert_eq!(extended.jpeg_thumbnail.as_deref(), Some(&[0xff, 0xd8, 0xff, 1, 2, 3][..]));
        assert!(message.conversation.is_none());
        // What goes out is what this program shows when it comes in.
        assert_eq!(describe(&message).unwrap(), (MessageKind::Text, Some(words.to_owned())));
        assert_eq!(link_of(&message), Some(page()));
    }

    #[test]
    fn a_text_without_a_page_goes_as_plain_words_and_a_page_of_another_address_is_left_out() {
        let plain = text("oi".to_owned(), None, None);
        assert_eq!(plain.conversation.as_deref(), Some("oi"));
        assert!(plain.extended_text_message.as_option().is_none());
        // The address was edited out of the words after the page was made.
        let other = text("mudei de ideia".to_owned(), None, Some(&page()));
        assert_eq!(other.conversation.as_deref(), Some("mudei de ideia"));
        // An answer keeps what it answers, with the page or without it.
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("ABC".into());
        let answer = text("veja https://exemplo.com.br/pao".to_owned(), Some(context), Some(&page()));
        let extended = answer.extended_text_message.as_option().unwrap();
        assert_eq!(extended.context_info.as_option().and_then(|context| context.stanza_id.as_deref()), Some("ABC"));
        assert_eq!(extended.title.as_deref(), Some("Pão caseiro"));
    }

    fn uploaded() -> Uploaded {
        Uploaded {
            url: "https://mmg.example/o1/v/t62/abc".into(),
            direct_path: "/o1/v/t62/abc".into(),
            media_key: [3; 32],
            file_enc_sha256: [4; 32],
            file_sha256: [5; 32],
            file_length: 2048,
            media_key_timestamp: 1_700_000_000,
            streaming_sidecar: Some(vec![9; 10]),
        }
    }

    fn media(kind: MessageKind, info: MediaInfo) -> OutgoingMedia {
        OutgoingMedia { kind, caption: None, info, path: "/outbox/x".into(), once: false }
    }

    #[test]
    fn a_photo_carries_its_keys_pixels_caption_and_preview() {
        let mut photo = media(
            MessageKind::Image,
            MediaInfo {
                mime: "image/jpeg".into(),
                size: 2048,
                width: 1600,
                height: 900,
                thumbnail: Some(vec![0xFF, 0xD8, 1, 0xFF, 0xD9]),
                ..MediaInfo::default()
            },
        );
        photo.caption = Some("o recibo".into());
        let message = message(uploaded(), None, &photo).unwrap();

        let image = message.image_message.as_option().unwrap();
        assert_eq!(image.url.as_deref(), Some("https://mmg.example/o1/v/t62/abc"));
        assert_eq!(image.media_key.as_deref(), Some(&[3u8; 32][..]));
        assert_eq!(image.file_enc_sha256.as_deref(), Some(&[4u8; 32][..]));
        assert_eq!(image.file_sha256.as_deref(), Some(&[5u8; 32][..]));
        assert_eq!(image.file_length, Some(2048));
        assert_eq!((image.width, image.height), (Some(1600), Some(900)));
        assert_eq!(image.jpeg_thumbnail.as_deref(), Some(&[0xFF, 0xD8, 1, 0xFF, 0xD9][..]));

        // What we send reads back as what the user chose.
        assert_eq!(describe(&message), Some((MessageKind::Image, Some("o recibo".into()))));
        let back = media_info(&message).unwrap();
        assert_eq!((back.mime.as_str(), back.width, back.height, back.size), ("image/jpeg", 1600, 900, 2048));
        assert_eq!(back.thumbnail.as_deref(), Some(&[0xFF, 0xD8, 1, 0xFF, 0xD9][..]));
    }

    #[test]
    fn a_video_has_its_length_in_whole_seconds_and_a_looping_clip_is_marked() {
        let clip = media(
            MessageKind::Video,
            MediaInfo {
                mime: "video/mp4".into(),
                width: 640,
                height: 360,
                duration_ms: 3_200,
                animated: true,
                ..Default::default()
            },
        );
        let message = message(uploaded(), None, &clip).unwrap();
        let video = message.video_message.as_option().unwrap();
        assert_eq!(video.seconds, Some(4), "rounded up");
        assert_eq!(video.gif_playback, Some(true));
        assert_eq!(video.streaming_sidecar.as_deref(), Some(&[9u8; 10][..]));
        assert_eq!(describe(&message), Some((MessageKind::Video, None)));
        assert_eq!(media_info(&message).unwrap().duration_ms, 4_000);

        let plain =
            media(MessageKind::Video, MediaInfo { mime: "video/mp4".into(), duration_ms: 1, ..Default::default() });
        let message = self::message(uploaded(), None, &plain).unwrap();
        let video = message.video_message.as_option().unwrap();
        assert_eq!(video.seconds, Some(1), "a clip is never 0:00");
        assert_eq!(video.gif_playback, None);
        assert_eq!((video.width, video.height), (None, None), "unknown pixels are left out, not zero");
    }

    #[test]
    fn a_voice_note_is_told_apart_from_a_song_and_keeps_its_waveform() {
        let info = MediaInfo {
            mime: "audio/ogg; codecs=opus".into(),
            duration_ms: 7_400,
            waveform: Some(vec![10, 40, 90, 40]),
            ..MediaInfo::default()
        };
        let voice = message(uploaded(), None, &media(MessageKind::Voice, info.clone())).unwrap();
        let audio = voice.audio_message.as_option().unwrap();
        assert_eq!(audio.ptt, Some(true));
        assert_eq!(audio.seconds, Some(8));
        assert_eq!(audio.waveform.as_deref(), Some(&[10u8, 40, 90, 40][..]));
        assert_eq!(describe(&voice), Some((MessageKind::Voice, None)));
        assert_eq!(media_info(&voice).unwrap().waveform.as_deref(), Some(&[10u8, 40, 90, 40][..]));

        let song = message(uploaded(), None, &media(MessageKind::Audio, info)).unwrap();
        assert_eq!(song.audio_message.as_option().unwrap().ptt, Some(false));
        assert_eq!(describe(&song), Some((MessageKind::Audio, None)));
    }

    #[test]
    fn what_is_to_be_seen_once_says_so_and_takes_no_preview_along() {
        use whatsapp_rust::prelude::MessageExt as _;

        let info = MediaInfo { mime: "image/jpeg".into(), thumbnail: Some(vec![0xff, 0xd8]), ..MediaInfo::default() };
        let mut photo = media(MessageKind::Image, info.clone());
        assert!(!message(uploaded(), None, &photo).unwrap().is_view_once());
        photo.once = true;
        let built = message(uploaded(), None, &photo).unwrap();
        assert!(built.is_view_once());
        let image = built.image_message.as_option().unwrap();
        assert_eq!((image.view_once, image.jpeg_thumbnail.as_ref()), (Some(true), None));
        // The server is told too: without it the phones show it as any photo.
        assert!(whatsapp_rust::wacore::send::message_meta_from_message(&built).is_some());

        for kind in [MessageKind::Video, MessageKind::Voice, MessageKind::Audio] {
            let mut media = media(kind, info.clone());
            media.once = true;
            assert!(message(uploaded(), None, &media).unwrap().is_view_once(), "{kind:?}");
        }
        // A document and a sticker are never seen once.
        for kind in [MessageKind::Document, MessageKind::Sticker] {
            let mut media = media(kind, info.clone());
            media.once = true;
            assert!(!message(uploaded(), None, &media).unwrap().is_view_once(), "{kind:?}");
        }
    }

    #[test]
    fn a_document_keeps_its_name_in_both_places_clients_read_it_from() {
        let mut pdf = media(
            MessageKind::Document,
            MediaInfo {
                mime: "application/pdf".into(),
                file_name: Some("proposta.pdf".into()),
                size: 2048,
                ..MediaInfo::default()
            },
        );
        pdf.caption = None;
        let message = message(uploaded(), None, &pdf).unwrap();
        let document = message.document_message.as_option().unwrap();
        assert_eq!(document.file_name.as_deref(), Some("proposta.pdf"));
        assert_eq!(document.title.as_deref(), Some("proposta.pdf"));
        assert_eq!(describe(&message), Some((MessageKind::Document, Some("proposta.pdf".into()))));
        assert_eq!(media_info(&message).unwrap().file_name.as_deref(), Some("proposta.pdf"));
    }

    #[test]
    fn a_sticker_is_webp_with_its_pixels_and_only_a_png_preview() {
        let png = [PNG_MAGIC, &[1, 2, 3][..]].concat();
        let info = MediaInfo {
            mime: "image/webp".into(),
            width: 512,
            height: 512,
            animated: true,
            thumbnail: Some(png.clone()),
            ..MediaInfo::default()
        };
        let message = message(uploaded(), None, &media(MessageKind::Sticker, info.clone())).unwrap();
        let sticker = message.sticker_message.as_option().unwrap();
        assert_eq!(sticker.mimetype.as_deref(), Some("image/webp"));
        assert_eq!((sticker.width, sticker.height), (Some(512), Some(512)));
        assert_eq!(sticker.is_animated, Some(true));
        assert_eq!(sticker.png_thumbnail.as_deref(), Some(&png[..]));
        assert_eq!(describe(&message), Some((MessageKind::Sticker, None)));

        let jpeg_preview = MediaInfo { thumbnail: Some(vec![0xFF, 0xD8, 0xFF]), ..info };
        let message = self::message(uploaded(), None, &media(MessageKind::Sticker, jpeg_preview)).unwrap();
        assert_eq!(message.sticker_message.as_option().unwrap().png_thumbnail, None, "only PNG goes in that field");
    }

    #[test]
    fn the_sound_of_a_sticker_goes_inside_it_and_comes_back_as_its_length() {
        use wa::message::sticker_message::Audio;

        let info =
            MediaInfo { mime: "image/webp".into(), width: 512, height: 512, duration_ms: 2400, ..MediaInfo::default() };
        let media = media(MessageKind::Sticker, info);
        let sound = Uploaded { url: "https://mmg.example/sound".into(), file_length: 777, ..uploaded() };

        let silent = message(uploaded(), None, &media).unwrap();
        assert_eq!(silent.sticker_message.as_option().unwrap().audio, None);

        let loud = message(uploaded(), Some(sound), &media).unwrap();
        let Some(Audio::AudioMessage(audio)) = &loud.sticker_message.as_option().unwrap().audio else {
            panic!("the sticker has no sound");
        };
        assert_eq!(audio.url.as_deref(), Some("https://mmg.example/sound"));
        assert_eq!(audio.file_length, Some(777));
        assert_eq!(audio.seconds, Some(3));
        assert_eq!(audio.ptt, Some(false));
        assert_eq!(audio.mimetype.as_deref(), Some("audio/mp4"));
        assert_eq!(loud.audio_message.as_option(), None, "it is one message, a sticker");
        // Read back, the sticker says how long its sound is.
        assert_eq!(media_info(&loud).unwrap().duration_ms, 3000);
        assert_eq!(media_info(&silent).unwrap().duration_ms, 0);

        // A photo never takes a sound along.
        let photo = self::media(MessageKind::Image, MediaInfo { mime: "image/jpeg".into(), ..MediaInfo::default() });
        let sound = Uploaded { url: "https://mmg.example/sound".into(), ..uploaded() };
        assert!(message(uploaded(), Some(sound), &photo).unwrap().audio_message.as_option().is_none());
    }

    #[test]
    fn what_is_not_an_attachment_is_not_built() {
        for kind in [MessageKind::Text, MessageKind::Location, MessageKind::Contact, MessageKind::Poll] {
            assert!(message(uploaded(), None, &media(kind, MediaInfo::default())).is_none(), "{kind:?}");
        }
    }
}
