//! The sticker library of the workspace, as the accounts reach it.
//!
//! It is one file for all the accounts, opened the first time someone asks for it.
//! The window reads it and puts in what the user makes or keeps; the accounts put in
//! the stickers each keeps as favourites on the phone.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use tracing::{debug, warn};
use zapspace_model::{SecretKey, Timestamp};
use zapspace_store::{Added, StickerData, StickerVault};
use zapspace_wa::FavoriteSticker;

use crate::error::CoreError;

pub(crate) struct Shelf {
    path: PathBuf,
    key: SecretKey,
    vault: Mutex<Option<Arc<StickerVault>>>,
}

impl Shelf {
    pub(crate) fn new(path: PathBuf, key: SecretKey) -> Self {
        Self { path, key, vault: Mutex::new(None) }
    }

    /// The library, opened if it was not. It touches the disk.
    pub(crate) fn open(&self) -> Result<Arc<StickerVault>, CoreError> {
        let mut slot = self.vault.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(vault) = slot.as_ref() {
            return Ok(vault.clone());
        }
        let vault = Arc::new(StickerVault::open(&self.path, &self.key)?);
        *slot = Some(vault.clone());
        Ok(vault)
    }

    /// Does to the library what the phone of `account` said of one of its favourite
    /// stickers: keeps the one that is a favourite, lets go of the one that stopped
    /// being one. Whether the library is not what it was. It touches the disk.
    pub(crate) fn told(&self, account: &str, told: FavoriteSticker) -> bool {
        let vault = match self.open() {
            Ok(vault) => vault,
            Err(error) => {
                warn!(%error, "the sticker library could not be opened for a favourite of the phone");
                return false;
            }
        };
        let done = match told.file {
            None => vault.unfavorite(account, &told.hash),
            Some(file) => {
                let made = match zapspace_media::sticker::import(&file) {
                    Ok(made) => made,
                    Err(error) => {
                        debug!(%error, "a favourite sticker of the phone is not one that can be kept");
                        return false;
                    }
                };
                let data = StickerData {
                    webp: made.webp,
                    preview: made.preview,
                    width: made.width,
                    height: made.height,
                    animated: made.animated,
                    sound: None,
                    sound_ms: 0,
                };
                vault.favorite(account, &told.hash, &data, Timestamp::now()).map(|added| match added {
                    Added::New(_) => true,
                    Added::Known(_) => false,
                    Added::Full => {
                        warn!("the sticker library is full: a favourite of the phone was not kept");
                        false
                    }
                })
            }
        };
        done.unwrap_or_else(|error| {
            warn!(%error, "a favourite sticker of the phone could not be written to the library");
            false
        })
    }
}

#[cfg(test)]
mod tests {
    use zapspace_media::image::{DynamicImage, Rgba, RgbaImage};

    use super::*;

    fn file(shade: u8) -> Vec<u8> {
        let picture = RgbaImage::from_pixel(512, 512, Rgba([shade, 90, 200, 255]));
        zapspace_media::sticker::make(&DynamicImage::ImageRgba8(picture)).unwrap().webp
    }

    fn favourite(hash: &str, file: Option<Vec<u8>>) -> FavoriteSticker {
        FavoriteSticker { hash: hash.to_owned(), file }
    }

    #[test]
    fn the_favourites_of_the_phone_come_into_the_library_and_leave_it() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = Shelf::new(dir.path().join("stickers.db"), SecretKey::from_bytes([3; 32]));
        let vault = shelf.open().unwrap();

        assert!(shelf.told("work", favourite("h1", Some(file(10)))));
        assert!(!shelf.told("work", favourite("h1", Some(file(10)))), "told again: nothing new");
        assert!(shelf.told("work", favourite("h2", Some(file(60)))));
        let kept = vault.list().unwrap();
        assert_eq!(kept.len(), 2);
        assert!(vault.preview(kept[0].id).unwrap().is_some_and(|png| !png.is_empty()));

        // What is not a sticker is left out, and nothing breaks.
        assert!(!shelf.told("work", favourite("h3", Some(b"not a picture".to_vec()))));
        assert!(!shelf.told("work", favourite("never", None)));

        assert!(shelf.told("work", favourite("h1", None)));
        assert_eq!(vault.count().unwrap(), 1);
    }
}
