//! The folder where opened attachments live while the app runs.
//!
//! The archive is encrypted and keeps only small previews. The sharp photo, the
//! audio that plays and the video the system's viewer shows have to be plain
//! files for a while, so they get one private folder per account, which is
//! emptied whenever the account starts or stops and kept under a size.
//!
//! Everything here is plain file work, with nothing of the engine in it.

use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use zapspace_model::{Jid, MediaInfo, MediaPart, MessageId, MessageKind};

/// How much the folder may hold before the files opened longest ago are let go.
pub(crate) const BUDGET: u64 = 512 * 1024 * 1024;

/// What marks a download that has not finished.
pub(crate) const PARTIAL: &str = "part";

/// How the names of the files of a message start, whatever part and kind they are.
pub(crate) fn file_stem(chat: &Jid, id: &MessageId) -> String {
    let mut hasher = std::hash::DefaultHasher::new();
    (chat.as_str(), id.as_str()).hash(&mut hasher);
    format!("{:016x}-", hasher.finish())
}

/// The name the file of a message has in the folder. It says nothing about the
/// chat or the message, and is the same every time, which is how a file that was
/// already brought is found again.
pub(crate) fn file_name(chat: &Jid, id: &MessageId, part: MediaPart, kind: MessageKind, info: &MediaInfo) -> String {
    let mut hasher = std::hash::DefaultHasher::new();
    (chat.as_str(), id.as_str()).hash(&mut hasher);
    let part_name = match part {
        MediaPart::Main => "a",
        MediaPart::StickerSound => "s",
    };
    format!("{:016x}-{part_name}.{}", hasher.finish(), extension(part, kind, info))
}

/// The extension the system's players and viewers go by.
fn extension(part: MediaPart, kind: MessageKind, info: &MediaInfo) -> String {
    if part == MediaPart::StickerSound {
        return "m4a".to_owned();
    }
    // A document keeps its own, when it is a plain one.
    let own = info
        .file_name
        .as_deref()
        .and_then(|name| Path::new(name).extension())
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            (1..=8).contains(&extension.len()) && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .map(str::to_ascii_lowercase);
    if let Some(own) = own {
        return own;
    }
    let mime = info.mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let known = match mime.as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/heic" => "heic",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/3gpp" => "3gp",
        "audio/ogg" => "ogg",
        "audio/mp4" | "audio/aac" | "audio/x-m4a" => "m4a",
        "audio/mpeg" => "mp3",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/pdf" => "pdf",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    match kind {
        MessageKind::Image => "jpg",
        MessageKind::Video => "mp4",
        MessageKind::Voice => "ogg",
        MessageKind::Audio => "m4a",
        MessageKind::Sticker => "webp",
        _ => "bin",
    }
    .to_owned()
}

/// Removes everything in the folder (the folder itself stays).
pub(crate) fn empty(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        remove(&entry.path());
    }
}

fn remove(path: &Path) {
    // Looked at without following a link: a link is removed, never what it points to.
    let is_folder = path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    let _ = if is_folder { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
}

/// Lets go of the files opened longest ago until `incoming` more bytes fit in
/// `budget`. Downloads in progress are left alone.
pub(crate) fn make_room(folder: &Path, incoming: u64, budget: u64) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            let path = entry.path();
            let partial = path.extension().is_some_and(|extension| extension == PARTIAL);
            (!partial).then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), path))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    for (_, size, path) in files {
        if total.saturating_add(incoming) <= budget {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= size;
        }
    }
}

/// Moves a file into the folder under `name`, replacing what is there. Only a
/// rename: both are folders of the same account, on the same disk.
pub(crate) fn adopt(file: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    let to = folder.join(name);
    std::fs::rename(file, &to)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;

    fn info(mime: &str, file_name: Option<&str>) -> MediaInfo {
        MediaInfo { mime: mime.into(), file_name: file_name.map(Into::into), ..MediaInfo::default() }
    }

    #[test]
    fn the_name_is_stable_tells_nothing_and_ends_the_way_players_expect() {
        let (chat, id) = (Jid::new("5511988887777@s.whatsapp.net"), MessageId::new("3EB0ABCDEF"));
        let photo = file_name(&chat, &id, MediaPart::Main, MessageKind::Image, &info("image/jpeg", None));
        assert_eq!(photo, file_name(&chat, &id, MediaPart::Main, MessageKind::Image, &info("image/jpeg", None)));
        assert!(photo.ends_with("-a.jpg"), "{photo}");
        assert!(!photo.contains("5511") && !photo.contains("3EB0"), "{photo}");
        let other =
            file_name(&chat, &MessageId::new("3EB0000000"), MediaPart::Main, MessageKind::Image, &info("", None));
        assert_ne!(photo[..16], other[..16]);
        assert!(other.ends_with(".jpg"), "the kind decides when the sender said nothing");

        let name =
            |kind, mime: &str, file: Option<&str>| file_name(&chat, &id, MediaPart::Main, kind, &info(mime, file));
        assert!(name(MessageKind::Voice, "audio/ogg; codecs=opus", None).ends_with(".ogg"));
        assert!(name(MessageKind::Document, "application/zip", Some("Contrato Final.DOCX")).ends_with(".docx"));
        assert!(name(MessageKind::Document, "application/x-thing", Some("sem-extensao")).ends_with(".bin"));
        assert!(name(MessageKind::Document, "application/pdf", Some("a.b/../../x")).ends_with(".pdf"));
        let sound = file_name(&chat, &id, MediaPart::StickerSound, MessageKind::Sticker, &info("image/webp", None));
        assert!(sound.ends_with("-s.m4a"), "{sound}");
    }

    #[test]
    fn room_is_made_by_letting_go_of_what_was_opened_longest_ago() {
        let dir = tempfile::tempdir().unwrap();
        for (name, age) in [("old.jpg", 300), ("mid.jpg", 200), ("new.jpg", 100)] {
            let path = dir.path().join(name);
            fs::write(&path, vec![0u8; 1000]).unwrap();
            let when = SystemTime::now() - Duration::from_secs(age);
            fs::File::options().write(true).open(&path).unwrap().set_modified(when).unwrap();
        }
        fs::write(dir.path().join("coming.part"), vec![0u8; 5000]).unwrap();

        make_room(dir.path(), 500, 3500);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4, "everything fits: nothing goes");
        make_room(dir.path(), 1500, 3500);
        assert!(!dir.path().join("old.jpg").exists());
        assert!(dir.path().join("mid.jpg").exists() && dir.path().join("new.jpg").exists());
        make_room(dir.path(), 10_000, 3500);
        assert!(!dir.path().join("mid.jpg").exists() && !dir.path().join("new.jpg").exists());
        assert!(dir.path().join("coming.part").exists(), "a download in progress is not touched");
    }

    #[test]
    fn emptying_takes_files_and_folders_and_leaves_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.jpg"), b"x").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/b.jpg"), b"x").unwrap();
        empty(dir.path());
        assert!(dir.path().is_dir());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        empty(&dir.path().join("not-there"));
    }
}
