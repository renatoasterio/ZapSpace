//! Bringing the file of a message back from WhatsApp's servers.
//!
//! The keys to an attachment travel inside the message, so the protobuf the
//! backend left next to it ([`zapspace_model::Message::raw`]) is all it takes.
//! The file is decrypted as it arrives, straight into the destination: memory
//! stays at a few tens of KiB however big the video is.

use std::path::Path;
use std::time::Duration;

use tokio::time::timeout;
use tracing::{info, warn};
use whatsapp_rust::download::{ClientDownloadError, DownloadLimits, DownloadParams};
use whatsapp_rust::prelude::MessageExt as _;
use whatsapp_rust::wacore::download::Downloadable;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{Client, MediaRetryResult, MediaReuploadRequest};
use zapspace_model::{FetchError, MediaPart};

use super::convert;
use crate::FetchOf;

/// How long the phone has to send a file up again. It has to be reachable, find the
/// file and upload it.
const REUPLOAD_WAIT: Duration = Duration::from_secs(90);

/// The file `part` of the message in `raw`, written to `into`. On failure
/// nothing is left there.
///
/// The servers keep a file for a while only. When they no longer have it, the phone
/// that has the message is asked to send the file up again, which it does when it
/// is reachable and still has it.
pub async fn fetch(client: &Client, raw: &[u8], part: MediaPart, into: &Path, of: &FetchOf) -> Result<(), FetchError> {
    let message = whatsapp_rust::waproto::codec::message_decode(raw).map_err(|_| {
        warn!("the stored record of a message could not be read back");
        FetchError::NotMedia
    })?;
    let Some(downloadable) = pick(&message, part) else {
        warn!(?part, "the stored message names no file to download");
        return Err(FetchError::NotMedia);
    };
    let Err(reason) = download(client, downloadable, into, part).await else {
        return Ok(());
    };
    // A sticker's sound is not what the phone sends again: only the file a message is about.
    if reason != FetchError::Gone || part != MediaPart::Main || !of.ask_phone {
        return Err(reason);
    }
    again(client, downloadable, into, of).await
}

async fn download(
    client: &Client,
    downloadable: &dyn Downloadable,
    into: &Path,
    part: MediaPart,
) -> Result<(), FetchError> {
    let file = private_file(into).map_err(|failure| {
        warn!(%failure, "the file for an attachment could not be created");
        FetchError::Failed
    })?;
    client.download_to_writer(downloadable, file, DownloadLimits::default()).await.map(drop).map_err(|error| {
        let _ = std::fs::remove_file(into);
        let reason = classify(&error);
        // The library's own wording of the failure names no address and no file.
        warn!(?reason, ?part, %error, "an attachment could not be downloaded");
        reason
    })
}

/// Asks the phone to send the file of a message up again, and brings it from where
/// it says. Whatever goes wrong, the file is still gone.
async fn again(client: &Client, downloadable: &dyn Downloadable, into: &Path, of: &FetchOf) -> Result<(), FetchError> {
    let gone = FetchError::Gone;
    let key: &[u8; 32] = downloadable.media_key().and_then(|key| key.try_into().ok()).ok_or(gone)?;
    let (Some(plain_hash), Some(length)) = (downloadable.file_sha256(), downloadable.file_length()) else {
        return Err(gone);
    };
    let chat = convert::wa_jid(&of.chat).ok_or(gone)?;
    let sender = convert::wa_jid(&of.sender);
    let id = whatsapp_rust::MessageId::new(of.id.as_str()).map_err(|_| gone)?;
    let author = if of.from_me { None } else { sender.as_ref() };
    let target = whatsapp_rust::MessageRef::new(&chat, id, author, of.from_me).map_err(|_| gone)?;
    let request = MediaReuploadRequest { target, media_key: key };

    info!("asking the phone to send a file again");
    let direct_path = match timeout(REUPLOAD_WAIT, client.media_reupload().request(&request)).await {
        Ok(Ok(MediaRetryResult::Success { direct_path, .. })) => direct_path,
        Ok(Ok(_)) => {
            warn!("the phone does not have the file either");
            return Err(gone);
        }
        Ok(Err(error)) => {
            warn!(%error, "the phone could not be asked for the file");
            return Err(gone);
        }
        Err(_) => {
            warn!("the phone did not answer about the file");
            return Err(gone);
        }
    };
    let params =
        DownloadParams::reupload(direct_path, key, plain_hash, length, downloadable.app_info()).map_err(|_| gone)?;
    download(client, &params, into, MediaPart::Main).await
}

/// The part of the protobuf that says where a file is and how to open it.
fn pick(message: &wa::Message, part: MediaPart) -> Option<&dyn Downloadable> {
    let base = message.get_base_message();
    match part {
        MediaPart::StickerSound => match &base.sticker_message.as_option()?.audio {
            Some(wa::message::sticker_message::Audio::AudioMessage(audio)) => {
                let audio: &wa::message::AudioMessage = audio;
                Some(audio)
            }
            _ => None,
        },
        MediaPart::Main => {
            if let Some(image) = base.image_message.as_option() {
                Some(image)
            } else if let Some(video) = base.video_message.as_option() {
                Some(video)
            } else if let Some(video_note) = base.ptv_message.as_option() {
                Some(video_note)
            } else if let Some(audio) = base.audio_message.as_option() {
                Some(audio)
            } else if let Some(document) = base.document_message.as_option() {
                Some(document)
            } else if let Some(sticker) = base.sticker_message.as_option() {
                Some(sticker)
            } else {
                None
            }
        }
    }
}

fn classify(error: &ClientDownloadError) -> FetchError {
    match error {
        // The server knows the reference and will not serve it: the file expired.
        ClientDownloadError::ReferenceRejected(_) | ClientDownloadError::NoHostsAfterRefresh(_) => FetchError::Gone,
        ClientDownloadError::Preparation(_) => FetchError::NotMedia,
        _ => FetchError::Failed,
    }
}

#[cfg(unix)]
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(path)
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::waproto::protobuf::MessageField;

    use super::*;

    fn has(message: &wa::Message, part: MediaPart) -> bool {
        pick(message, part).is_some()
    }

    #[test]
    fn each_kind_of_attachment_is_found_and_a_text_has_none() {
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some(wa::message::ImageMessage::default());
        assert!(has(&photo, MediaPart::Main) && !has(&photo, MediaPart::StickerSound));

        let mut voice = wa::Message::default();
        voice.audio_message = MessageField::some(wa::message::AudioMessage::default());
        assert!(has(&voice, MediaPart::Main));
        let mut file = wa::Message::default();
        file.document_message = MessageField::some(wa::message::DocumentMessage::default());
        assert!(has(&file, MediaPart::Main));
        let mut clip = wa::Message::default();
        clip.video_message = MessageField::some(wa::message::VideoMessage::default());
        assert!(has(&clip, MediaPart::Main));

        let mut text = wa::Message::default();
        text.conversation = Some("oi".into());
        assert!(!has(&text, MediaPart::Main) && !has(&text, MediaPart::StickerSound));
    }

    #[test]
    fn a_sticker_has_its_sound_only_when_it_carries_one() {
        let mut silent = wa::Message::default();
        silent.sticker_message = MessageField::some(wa::message::StickerMessage::default());
        assert!(has(&silent, MediaPart::Main) && !has(&silent, MediaPart::StickerSound));

        let mut sticker = wa::message::StickerMessage::default();
        sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::default()));
        let mut loud = wa::Message::default();
        loud.sticker_message = MessageField::some(sticker);
        assert!(has(&loud, MediaPart::Main) && has(&loud, MediaPart::StickerSound));
    }
}
