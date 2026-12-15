//! What is kept beside a message so that it can be reached again: where it is and,
//! when it has a file, how to ask Telegram for it.
//!
//! The note is a line of text of our own, with a version in front. The library's
//! types are not kept: they change with every release of it and with every layer of
//! the schema.

use grammers_client::tl;

use crate::wire::Remote;

const VERSION: &str = "tg1";

/// The note of one message: `Message::raw`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// The chat, by the id it has in a list of dialogs.
    pub chat: i64,
    pub message: i32,
    pub file: Option<FileRef>,
}

/// A file on Telegram's servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    pub photo: bool,
    pub id: i64,
    pub access_hash: i64,
    /// Proof that the file was seen in a message. It expires; the message gives a new one.
    pub reference: Vec<u8>,
    /// Which size of a photo; empty for the whole of a document.
    pub thumb: String,
    pub dc: i32,
    pub size: u64,
}

impl Note {
    pub fn encode(&self) -> Vec<u8> {
        let mut text = format!("{VERSION}|{}|{}", self.chat, self.message);
        if let Some(file) = &self.file {
            let reference: String = file.reference.iter().map(|byte| format!("{byte:02x}")).collect();
            text.push_str(&format!(
                "|{}|{}|{}|{reference}|{}|{}|{}",
                if file.photo { 'p' } else { 'd' },
                file.id,
                file.access_hash,
                file.thumb,
                file.dc,
                file.size
            ));
        }
        text.into_bytes()
    }

    pub fn decode(raw: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(raw).ok()?;
        let fields: Vec<&str> = text.split('|').collect();
        let (head, file) = fields.split_at_checked(3)?;
        let [version, chat, message] = head else { return None };
        if *version != VERSION {
            return None;
        }
        let file = match file {
            [] => None,
            [kind, id, access_hash, reference, thumb, dc, size] => {
                if reference.len() % 2 != 0 || !matches!(*kind, "p" | "d") {
                    return None;
                }
                let reference = (0..reference.len())
                    .step_by(2)
                    .map(|at| u8::from_str_radix(reference.get(at..at + 2)?, 16).ok())
                    .collect::<Option<Vec<u8>>>()?;
                Some(FileRef {
                    photo: *kind == "p",
                    id: id.parse().ok()?,
                    access_hash: access_hash.parse().ok()?,
                    reference,
                    thumb: (*thumb).to_owned(),
                    dc: dc.parse().ok()?,
                    size: size.parse().ok()?,
                })
            }
            _ => return None,
        };
        Some(Self { chat: chat.parse().ok()?, message: message.parse().ok()?, file })
    }
}

impl FileRef {
    /// The biggest size of a photo, with its pixels.
    pub fn of_photo(photo: &tl::types::Photo) -> Option<(Self, u32, u32)> {
        let (kind, width, height, size) = photo
            .sizes
            .iter()
            .filter_map(|size| match size {
                tl::enums::PhotoSize::Size(size) => Some((&size.r#type, size.w, size.h, size.size)),
                tl::enums::PhotoSize::Progressive(size) => {
                    Some((&size.r#type, size.w, size.h, size.sizes.iter().copied().max().unwrap_or(0)))
                }
                _ => None,
            })
            .max_by_key(|(_, width, height, _)| i64::from(*width) * i64::from(*height))?;
        let file = Self {
            photo: true,
            id: photo.id,
            access_hash: photo.access_hash,
            reference: photo.file_reference.clone(),
            thumb: kind.clone(),
            dc: photo.dc_id,
            size: u64::try_from(size).unwrap_or(0),
        };
        Some((file, u32::try_from(width).unwrap_or(0), u32::try_from(height).unwrap_or(0)))
    }

    /// The biggest size of a photo that is no wider or taller than `side`, with its
    /// pixels: what a small picture is made of, without bringing the whole photo.
    pub fn of_photo_within(photo: &tl::types::Photo, side: i32) -> Option<(Self, u32, u32)> {
        let (kind, width, height, size) = photo
            .sizes
            .iter()
            .filter_map(|size| match size {
                tl::enums::PhotoSize::Size(size) => Some((&size.r#type, size.w, size.h, size.size)),
                _ => None,
            })
            .filter(|(_, width, height, _)| *width <= side && *height <= side)
            .max_by_key(|(_, width, height, _)| i64::from(*width) * i64::from(*height))?;
        let file = Self {
            photo: true,
            id: photo.id,
            access_hash: photo.access_hash,
            reference: photo.file_reference.clone(),
            thumb: kind.clone(),
            dc: photo.dc_id,
            size: u64::try_from(size).unwrap_or(0),
        };
        Some((file, u32::try_from(width).unwrap_or(0), u32::try_from(height).unwrap_or(0)))
    }

    pub fn of_document(document: &tl::types::Document) -> Self {
        Self {
            photo: false,
            id: document.id,
            access_hash: document.access_hash,
            reference: document.file_reference.clone(),
            thumb: String::new(),
            dc: document.dc_id,
            size: u64::try_from(document.size).unwrap_or(0),
        }
    }
}

impl FileRef {
    /// Where the file is, as a request for it says.
    pub fn remote(&self) -> Remote {
        let location = if self.photo {
            tl::types::InputPhotoFileLocation {
                id: self.id,
                access_hash: self.access_hash,
                file_reference: self.reference.clone(),
                thumb_size: self.thumb.clone(),
            }
            .into()
        } else {
            tl::types::InputDocumentFileLocation {
                id: self.id,
                access_hash: self.access_hash,
                file_reference: self.reference.clone(),
                thumb_size: self.thumb.clone(),
            }
            .into()
        };
        Remote { location, dc: self.dc, size: usize::try_from(self.size).ok().filter(|size| *size > 0) }
    }
}

/// The picture of a person, a group or a channel, in its small size.
pub fn picture(peer: tl::enums::InputPeer, photo_id: i64, dc: i32) -> Remote {
    Remote { location: tl::types::InputPeerPhotoFileLocation { big: false, peer, photo_id }.into(), dc, size: None }
}

/// The loudness of a voice note as Telegram packs it (five bits a sample), as about
/// 64 levels from 0 to 100.
pub fn waveform(packed: &[u8]) -> Option<Vec<u8>> {
    let samples = packed.len() * 8 / 5;
    if samples == 0 {
        return None;
    }
    let level = |index: usize| {
        let bit = index * 5;
        let low = u16::from(packed[bit / 8]);
        let high = u16::from(packed.get(bit / 8 + 1).copied().unwrap_or(0));
        (((high << 8 | low) >> (bit % 8)) & 0x1f) as u32
    };
    const WANTED: usize = 64;
    let count = samples.min(WANTED);
    Some(
        (0..count)
            .map(|slot| {
                let (from, to) =
                    (slot * samples / count, ((slot + 1) * samples / count).max(slot * samples / count + 1));
                let loudest = (from..to.min(samples)).map(level).max().unwrap_or(0);
                (loudest * 100 / 31) as u8
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(photo: bool) -> FileRef {
        FileRef {
            photo,
            id: -5_000_000_000_000_001,
            access_hash: i64::MIN,
            reference: vec![0, 1, 0xfe, 0xff],
            thumb: if photo { "y".to_owned() } else { String::new() },
            dc: 4,
            size: 123_456,
        }
    }

    #[test]
    fn a_note_comes_back_as_it_went() {
        for file in [None, Some(file(true)), Some(file(false))] {
            let note = Note { chat: -1_001_234_567_890, message: 77, file };
            assert_eq!(Note::decode(&note.encode()), Some(note));
        }
        assert_eq!(std::str::from_utf8(&Note { chat: 5, message: 9, file: None }.encode()).unwrap(), "tg1|5|9");
    }

    #[test]
    fn what_is_not_a_note_of_this_version_is_refused() {
        for bad in ["", "tg1", "tg2|5|9", "tg1|5|x", "tg1|5|9|p|1|2|abc|y|4|10", "tg1|5|9|q|1|2|ab|y|4|10", "tg1|5|9|p"]
        {
            assert_eq!(Note::decode(bad.as_bytes()), None, "{bad}");
        }
        assert_eq!(Note::decode(&[0xff, 0xfe]), None);
    }

    #[test]
    fn a_file_is_asked_for_as_the_kind_it_is() {
        assert!(matches!(
            file(true).remote().location,
            tl::enums::InputFileLocation::InputPhotoFileLocation(location) if location.thumb_size == "y"
        ));
        let whole = file(false).remote();
        assert!(matches!(
            &whole.location,
            tl::enums::InputFileLocation::InputDocumentFileLocation(location) if location.id == file(false).id
        ));
        assert_eq!((whole.size, whole.dc), (Some(123_456), 4));
    }

    #[test]
    fn a_voice_note_s_loudness_is_unpacked_into_levels() {
        // Four samples of five bits: 31, 0, 31, 0.
        let packed = [0b0001_1111, 0b0111_1100, 0b0000_0000];
        assert_eq!(waveform(&packed).unwrap(), [100, 0, 100, 0]);
        assert_eq!(waveform(&[]), None);
        let long = vec![0xff; 100];
        let levels = waveform(&long).unwrap();
        assert_eq!(levels.len(), 64);
        assert!(levels.iter().all(|level| *level == 100));
    }
}
