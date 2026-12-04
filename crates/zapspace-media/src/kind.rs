//! What a file is, judged by its name and, when the name says nothing, by its
//! first bytes.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// How a file is sent when the user does not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A photo: shrunk, stripped of its metadata and sent as a picture.
    Image,
    /// A video: converted to MP4 that WhatsApp plays everywhere.
    Video,
    /// A recording or a song, sent as an audio file (not as a voice note).
    Audio,
    /// Anything else, byte for byte.
    Document,
}

const IMAGES: &[&str] = &["jpg", "jpeg", "jpe", "png", "heic", "heif", "tif", "tiff", "bmp", "webp", "avif"];
const VIDEOS: &[&str] = &["mp4", "m4v", "mov", "3gp", "3g2", "gif"];
const AUDIOS: &[&str] = &["m4a", "aac", "mp3", "wav", "wave", "aif", "aiff", "aifc", "caf", "flac"];

/// Decides how to send `path`. A GIF counts as a video: that is what it becomes,
/// one that plays in a loop (see `gif.rs`).
pub fn classify(path: &Path) -> Class {
    match extension(path).as_deref() {
        Some(ext) if IMAGES.contains(&ext) => Class::Image,
        Some(ext) if VIDEOS.contains(&ext) => Class::Video,
        Some(ext) if AUDIOS.contains(&ext) => Class::Audio,
        Some(_) => Class::Document,
        // No extension (a file dragged out of a browser, say): look inside.
        None => sniff(path).unwrap_or(Class::Document),
    }
}

/// The lower-case extension, if the file has one.
pub(crate) fn extension(path: &Path) -> Option<String> {
    path.extension().map(|ext| ext.to_string_lossy().to_ascii_lowercase()).filter(|ext| !ext.is_empty())
}

fn sniff(path: &Path) -> Option<Class> {
    let mut head = [0u8; 16];
    let read = File::open(path).ok()?.read(&mut head).ok()?;
    sniff_bytes(&head[..read])
}

fn sniff_bytes(head: &[u8]) -> Option<Class> {
    let starts = |magic: &[u8]| head.starts_with(magic);
    if starts(b"\x89PNG\r\n\x1a\n")
        || starts(&[0xff, 0xd8, 0xff])
        || starts(b"BM")
        || starts(b"II*\0")
        || starts(b"MM\0*")
    {
        return Some(Class::Image);
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return Some(Class::Video);
    }
    if starts(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        return Some(Class::Image);
    }
    if starts(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
        return Some(Class::Audio);
    }
    if starts(b"ID3") || starts(b"fLaC") || starts(b"caff") || (starts(b"FORM") && head.get(8..11) == Some(b"AIF")) {
        return Some(Class::Audio);
    }
    // An ISO media file: the brand says whether it is a picture, a song or a movie.
    if head.get(4..8) == Some(b"ftyp") {
        return match head.get(8..12) {
            Some(b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1" | b"avif") => Some(Class::Image),
            Some(b"M4A " | b"M4B ") => Some(Class::Audio),
            _ => Some(Class::Video),
        };
    }
    None
}

/// The MIME type WhatsApp should be told, from the extension.
pub fn mime_for_extension(extension: Option<&str>) -> &'static str {
    match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("pdf") => "application/pdf",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("odt") => "application/vnd.oasis.opendocument.text",
        Some("ods") => "application/vnd.oasis.opendocument.spreadsheet",
        Some("odp") => "application/vnd.oasis.opendocument.presentation",
        Some("pages") => "application/vnd.apple.pages",
        Some("numbers") => "application/vnd.apple.numbers",
        Some("key") => "application/vnd.apple.keynote",
        Some("rtf") => "application/rtf",
        Some("txt" | "log") => "text/plain",
        Some("csv") => "text/csv",
        Some("md" | "markdown") => "text/markdown",
        Some("html" | "htm") => "text/html",
        Some("xml") => "application/xml",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("gz" | "tgz") => "application/gzip",
        Some("7z") => "application/x-7z-compressed",
        Some("rar") => "application/vnd.rar",
        Some("epub") => "application/epub+zip",
        Some("vcf") => "text/vcard",
        Some("ics") => "text/calendar",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("jpg" | "jpeg" | "jpe") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("m4a") => "audio/mp4",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg" | "oga" | "opus") => "audio/ogg",
        Some("flac") => "audio/flac",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class_of(name: &str) -> Class {
        classify(Path::new(name))
    }

    #[test]
    fn the_extension_decides_regardless_of_case() {
        assert_eq!(class_of("/x/Foto.JPG"), Class::Image);
        assert_eq!(class_of("a.HEIC"), Class::Image);
        assert_eq!(class_of("filme.Mov"), Class::Video);
        assert_eq!(class_of("musica.mp3"), Class::Audio);
        assert_eq!(class_of("contrato.pdf"), Class::Document);
        assert_eq!(class_of("planilha.xlsx"), Class::Document);
        assert_eq!(class_of("animacao.gif"), Class::Video, "a GIF goes as a video that loops");
        assert_eq!(class_of("dados.xyz"), Class::Document);
    }

    #[test]
    fn a_file_without_an_extension_is_recognised_by_its_first_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        assert_eq!(classify(&write("a", b"\x89PNG\r\n\x1a\n....")), Class::Image);
        assert_eq!(classify(&write("b", &[0xff, 0xd8, 0xff, 0xe0, 0, 0])), Class::Image);
        assert_eq!(classify(&write("c", b"\0\0\0\x20ftypheic\0\0")), Class::Image);
        assert_eq!(classify(&write("d", b"\0\0\0\x20ftypisom\0\0")), Class::Video);
        assert_eq!(classify(&write("e", b"\0\0\0\x20ftypM4A \0\0")), Class::Audio);
        assert_eq!(classify(&write("f", b"RIFF\x24\0\0\0WAVEfmt ")), Class::Audio);
        assert_eq!(classify(&write("g", b"just some text")), Class::Document);
        assert_eq!(classify(&write("h", b"")), Class::Document);
        assert_eq!(classify(&dir.path().join("missing")), Class::Document);
    }

    #[test]
    fn mime_types_come_from_the_extension() {
        assert_eq!(mime_for_extension(Some("PDF")), "application/pdf");
        assert_eq!(
            mime_for_extension(Some("docx")),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        assert_eq!(mime_for_extension(Some("gif")), "image/gif");
        assert_eq!(mime_for_extension(Some("nope")), "application/octet-stream");
        assert_eq!(mime_for_extension(None), "application/octet-stream");
    }
}
