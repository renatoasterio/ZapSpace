//! The profile pictures of people and groups, as textures.
//!
//! A picture is read from the account's archive the first time its row is drawn. When
//! the archive has none, or has not looked for a week, the account is told the picture
//! is wanted: it asks the server for a few at a time and says when the answer is kept
//! (see `AccountHandle::want_avatar`). Only rows that are drawn ask, so a long chat
//! list does not turn into hundreds of lookups.

use std::collections::HashMap;

use eframe::egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use zapspace_core::AccountHandle;
use zapspace_media::decode_preview;
use zapspace_model::{AccountId, Jid, Timestamp};

/// Most pictures read from the archive in one frame, so that a list scrolled fast stays smooth.
const OPENED_PER_FRAME: usize = 4;
/// Most pictures that stay in memory. Each is 96 pixels on its side, 36 KiB as a texture.
const KEPT: usize = 160;
/// The archive's answer is good for this long; the account looks again afterwards.
const FRESH_MS: i64 = 7 * 24 * 3600 * 1000;

#[derive(Default)]
pub struct Faces {
    slots: HashMap<(AccountId, Jid), Face>,
    tick: u64,
    budget: usize,
}

struct Face {
    /// `None` when there is no picture, or what is kept cannot be shown.
    texture: Option<TextureHandle>,
    last_used: u64,
}

impl Faces {
    /// Called at the start of a frame.
    pub fn begin_frame(&mut self) {
        self.budget = OPENED_PER_FRAME;
    }

    /// Forgets what is known of a picture: the archive has another answer.
    pub fn forget(&mut self, account: AccountId, jid: &Jid) {
        self.slots.remove(&(account, jid.clone()));
    }

    /// The picture of `jid`, if there is one and it is ready. Otherwise the caller draws initials.
    pub fn get(&mut self, ctx: &Context, handle: &AccountHandle, jid: &Jid) -> Option<TextureId> {
        if !(jid.is_person() || jid.is_group()) {
            return None;
        }
        self.tick += 1;
        let key = (handle.id(), jid.clone());
        if let Some(face) = self.slots.get_mut(&key) {
            face.last_used = self.tick;
            return face.texture.as_ref().map(TextureHandle::id);
        }
        if self.budget == 0 {
            ctx.request_repaint();
            return None;
        }
        self.budget -= 1;
        let kept = handle.archive().avatar(jid).ok().flatten();
        let due = Timestamp::now().as_millis() - FRESH_MS;
        if kept.as_ref().is_none_or(|(_, checked)| checked.as_millis() < due) {
            handle.want_avatar(jid);
        }
        let texture = kept.and_then(|(picture, _)| picture).and_then(|bytes| open(ctx, &bytes));
        let shown = texture.as_ref().map(TextureHandle::id);
        self.slots.insert(key, Face { texture, last_used: self.tick });
        if self.slots.len() > KEPT
            && let Some(oldest) = self.slots.iter().min_by_key(|(_, face)| face.last_used).map(|(key, _)| key.clone())
        {
            self.slots.remove(&oldest);
        }
        shown
    }
}

/// Opens a kept picture as a texture. The bytes came from a server, so the decoder refuses
/// what is too big (see `decode_preview`).
fn open(ctx: &Context, bytes: &[u8]) -> Option<TextureHandle> {
    let picture = decode_preview(bytes).ok()?;
    let size = [picture.width() as usize, picture.height() as usize];
    let image = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
    Some(ctx.load_texture("face", image, TextureOptions::LINEAR))
}
