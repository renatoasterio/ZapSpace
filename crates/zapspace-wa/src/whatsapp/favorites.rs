//! The stickers the account keeps as favourites on the phone.
//!
//! WhatsApp tells every device of an account which stickers are its favourites (the
//! star in the sticker drawer), with what it takes to download each. Only those: the
//! packs installed on the phone and the ones used lately stay there. Each favourite is
//! downloaded here and handed to the app whole; one that stops being a favourite is
//! told by its name alone.
//!
//! A device linked before this was read is told nothing until a favourite changes, so
//! the list is asked for again, once.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::sleep;
use tracing::{info, warn};
use whatsapp_rust::download::{DownloadLimits, DownloadParams, MediaType};
use whatsapp_rust::types::events::FavoriteStickerUpdate;
use whatsapp_rust::{Client, WAPatchName};

use crate::{Event, FavoriteSticker};

/// A sticker is half a megabyte at most; whatever claims to be more is not one.
const LIMITS: DownloadLimits = DownloadLimits::new(2 * 1024 * 1024, 1024 * 1024);

/// How long after the connection is up the list is asked for again: what waited for
/// the account while it was away comes first.
const SETTLE: Duration = Duration::from_secs(20);

/// What the phone said of one sticker.
pub(super) struct Told {
    /// The name the service knows the sticker by.
    hash: String,
    /// Where it is, when it is a favourite; `None` when it stopped being one.
    source: Option<DownloadParams>,
}

/// Reads what the phone said. `None` for a favourite that cannot be kept here: one
/// that is not a WebP (a Lottie animation), or told without what downloads it.
pub(super) fn told(update: &FavoriteStickerUpdate) -> Option<Told> {
    let action = &update.action;
    let hash = update.filehash.clone();
    if action.is_favorite != Some(true) {
        return Some(Told { hash, source: None });
    }
    if action.is_lottie == Some(true) || action.mimetype.as_deref().is_some_and(|mime| mime != "image/webp") {
        return None;
    }
    let plain = base64(&update.filehash)?;
    let source = DownloadParams::encrypted(
        action.direct_path.as_deref()?,
        action.media_key.as_deref()?,
        &plain,
        action.file_enc_sha256.as_deref()?,
        action.file_length.unwrap_or(0),
        MediaType::Sticker,
    )
    .ok()?;
    Some(Told { hash, source: Some(source) })
}

/// Downloads the favourites as they are told, one at a time and in the order they
/// were told, and hands each to the app.
pub(super) async fn bring(client: Arc<Client>, events: mpsc::Sender<Event>, mut queue: mpsc::UnboundedReceiver<Told>) {
    while let Some(Told { hash, source }) = queue.recv().await {
        let file = match source {
            None => None,
            Some(source) => match client.download(&source, LIMITS).await {
                Ok(file) => Some(file),
                Err(error) => {
                    // The library's own wording of the failure names no address and no file.
                    warn!(%error, "a favourite sticker of the phone could not be downloaded");
                    continue;
                }
            },
        };
        if events.send(Event::FavoriteSticker(FavoriteSticker { hash, file })).await.is_err() {
            return;
        }
    }
}

/// Asks the phone's list of favourites again, for a device that was linked before
/// they were read here. Done once: `marker` is the file that says so.
pub(super) async fn ask_once(client: Arc<Client>, mut online: watch::Receiver<bool>, marker: PathBuf) {
    if marker.exists() {
        return;
    }
    if online.wait_for(|online| *online).await.is_err() {
        return;
    }
    sleep(SETTLE).await;
    match client.resync_app_state_collection(WAPatchName::RegularLow).await {
        Ok(_) => {
            info!("the favourite stickers of the phone were asked for");
            mark(&marker);
        }
        Err(error) => warn!(%error, "the favourite stickers of the phone could not be asked for"),
    }
}

/// Leaves the file that says the favourites need not be asked for.
pub(super) fn mark(marker: &std::path::Path) {
    if let Err(error) = std::fs::write(marker, b"") {
        warn!(%error, "could not note that the favourite stickers were asked for");
    }
}

/// Reads base64 as the service writes it: the usual alphabet, padded. `None` for
/// anything else.
fn base64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=').as_bytes();
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0u32);
    for &letter in text {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::wacore::download::Downloadable as _;
    use whatsapp_rust::waproto::whatsapp as wa;

    use super::*;

    const HASH: &str = "n4bQgYhMfWWaL+qgxVrQFaO/TxsrC4Is0V1sFbDwCgg=";

    fn update(
        favorite: Option<bool>,
        change: impl FnOnce(&mut wa::sync_action_value::StickerAction),
    ) -> FavoriteStickerUpdate {
        let mut action = wa::sync_action_value::StickerAction::default();
        action.direct_path = Some("/v/t62.15575-24/sticker.enc".into());
        action.media_key = Some(vec![7; 32]);
        action.file_enc_sha256 = Some(vec![9; 32]);
        action.mimetype = Some("image/webp".into());
        action.file_length = Some(4000);
        action.is_favorite = favorite;
        change(&mut action);
        FavoriteStickerUpdate::builder()
            .filehash(HASH.to_owned())
            .timestamp(whatsapp_rust::time::from_millis(1_700_000_000_000).unwrap())
            .action(Box::new(action))
            .from_full_sync(false)
            .build()
    }

    #[test]
    fn base64_is_read_as_the_service_writes_it() {
        assert_eq!(base64("").unwrap(), b"");
        assert_eq!(base64("Zg==").unwrap(), b"f");
        assert_eq!(base64("Zm8=").unwrap(), b"fo");
        assert_eq!(base64("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(base64("+/8=").unwrap(), [0xfb, 0xff]);
        assert_eq!(base64(HASH).unwrap().len(), 32);
        assert_eq!(base64("Zm9v*mFy"), None);
        assert_eq!(base64("Z"), None);
    }

    #[test]
    fn a_favourite_is_told_with_what_downloads_it_and_one_that_stopped_by_its_name() {
        let kept = told(&update(Some(true), |_| {})).unwrap();
        assert_eq!(kept.hash, HASH);
        let source = kept.source.unwrap();
        assert_eq!(source.direct_path(), Some("/v/t62.15575-24/sticker.enc"));
        assert_eq!(source.media_key(), Some(&[7u8; 32][..]));
        assert_eq!(source.file_sha256(), Some(&base64(HASH).unwrap()[..]));

        let gone = told(&update(Some(false), |action| action.direct_path = None)).unwrap();
        assert_eq!(gone.hash, HASH);
        assert!(gone.source.is_none());
    }

    #[test]
    fn a_favourite_that_cannot_be_kept_is_left_out() {
        assert!(told(&update(Some(true), |action| action.is_lottie = Some(true))).is_none());
        assert!(told(&update(Some(true), |action| action.mimetype = Some("application/was".into()))).is_none());
        assert!(told(&update(Some(true), |action| action.direct_path = None)).is_none());
        assert!(told(&update(Some(true), |action| action.media_key = Some(vec![7; 5]))).is_none());
        // No kind told: taken for the usual one.
        assert!(told(&update(Some(true), |action| action.mimetype = None)).is_some());
    }
}
