//! Documents: the file as it is, under its own name.

use std::fs;
use std::path::Path;

use zapspace_model::{MediaInfo, MessageKind, OutgoingMedia};

use crate::error::MediaError;
use crate::kind::{extension, mime_for_extension};
use crate::outbox::{self, Fresh};
use crate::preview;
use crate::tools::Cancel;

/// The biggest document sent. WhatsApp itself takes more; the upload is only as
/// good as the connection under it, so it stays modest until it has been tried.
pub const MAX_BYTES: u64 = 100 * 1024 * 1024;

/// A name this long (in bytes) is cut, keeping the extension.
const NAME_BYTES: usize = 200;

/// The kinds of file whose first page or picture is worth showing as a preview.
const PREVIEWABLE: &[&str] =
    &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages", "numbers", "key", "rtf", "odt", "ods", "odp"];

pub fn prepare(source: &Path, outbox: &Path, cancel: &Cancel) -> Result<OutgoingMedia, MediaError> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() {
        return Err(MediaError::Unsupported("only files can be sent, not folders"));
    }
    if meta.len() == 0 {
        return Err(MediaError::Empty);
    }
    if meta.len() > MAX_BYTES {
        return Err(MediaError::TooBig { size: meta.len(), limit: MAX_BYTES });
    }

    let ext = extension(source);
    let fresh = Fresh::name(outbox, "")?;
    place(source, fresh.path())?;

    let thumbnail =
        ext.as_deref().filter(|ext| PREVIEWABLE.contains(ext)).and_then(|_| preview::quicklook(source, outbox, cancel));
    let info = MediaInfo {
        mime: mime_for_extension(ext.as_deref()).to_owned(),
        file_name: Some(display_name(source)),
        size: meta.len(),
        thumbnail,
        ..MediaInfo::default()
    };
    Ok(OutgoingMedia { kind: MessageKind::Document, caption: None, info, path: fresh.keep(), once: false })
}

/// Puts the file in the outbox without copying its bytes when the disk allows
/// (a hard link: the same data under a second name, which costs nothing and is
/// removed like any file). Falls back to a copy across disks.
fn place(source: &Path, to: &Path) -> Result<(), MediaError> {
    if fs::hard_link(source, to).is_ok() {
        // Not made private: it is the user's own file, and changing its
        // permissions would change the original too. The outbox folder is
        // private, which is what protects it.
        return Ok(());
    }
    fs::copy(source, to)?;
    outbox::make_private(to)?;
    Ok(())
}

/// The name the other side sees: the file's own, without any folder, and not
/// absurdly long.
fn display_name(source: &Path) -> String {
    let name = source.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "arquivo".into());
    if name.len() <= NAME_BYTES {
        return name;
    }
    let ext = extension(source).map(|ext| format!(".{ext}")).unwrap_or_default();
    let keep = NAME_BYTES.saturating_sub(ext.len());
    let stem_end = (0..=keep.min(name.len())).rev().find(|&at| name.is_char_boundary(at)).unwrap_or(0);
    format!("{}{ext}", &name[..stem_end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_document_keeps_its_bytes_name_and_type() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let source = write(dir.path(), "Contrato Final.xlsx", b"PK-fake-spreadsheet");

        let media = prepare(&source, outbox.path(), &Cancel::new()).unwrap();
        assert_eq!(media.kind, MessageKind::Document);
        assert_eq!(media.info.file_name.as_deref(), Some("Contrato Final.xlsx"));
        assert_eq!(media.info.mime, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");
        assert_eq!(media.info.size, 19);
        assert_eq!(fs::read(&media.path).unwrap(), b"PK-fake-spreadsheet");
        assert_eq!(media.path.parent(), Some(outbox.path()));
        assert!(!media.path.to_string_lossy().contains("Contrato"), "the name does not reach the outbox");
        assert!(media.info.thumbnail.is_none(), "a spreadsheet has no first page worth drawing here");
    }

    #[test]
    fn removing_the_prepared_file_leaves_the_original_alone() {
        // The engine deletes prepared files after sending. If it was made with a
        // hard link, that must only drop the link.
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        let source = write(dir.path(), "a.pdf.zip", b"original");
        let media = prepare(&source, outbox.path(), &Cancel::new()).unwrap();
        fs::remove_file(&media.path).unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"original");
    }

    #[test]
    fn nothing_but_a_real_file_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        assert!(matches!(prepare(dir.path(), outbox.path(), &Cancel::new()), Err(MediaError::Unsupported(_))));
        let empty = write(dir.path(), "vazio.txt", b"");
        assert!(matches!(prepare(&empty, outbox.path(), &Cancel::new()), Err(MediaError::Empty)));
        assert!(matches!(
            prepare(&dir.path().join("sumiu.txt"), outbox.path(), &Cancel::new()),
            Err(MediaError::Io(_))
        ));
        assert_eq!(fs::read_dir(outbox.path()).unwrap().count(), 0, "nothing was left behind");
    }

    #[test]
    fn a_very_long_name_is_cut_but_keeps_its_extension() {
        let long = format!("{}.pdf", "ç".repeat(300));
        let shown = display_name(Path::new(&long));
        assert!(shown.len() <= NAME_BYTES);
        assert!(shown.ends_with(".pdf"));
        assert!(shown.starts_with('ç'));
        assert_eq!(display_name(Path::new("/pasta/curto.txt")), "curto.txt");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_pdf_gets_a_first_page_preview_when_the_system_can_draw_one() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = tempfile::tempdir().unwrap();
        // A one-page PDF, as small as they come.
        let pdf =
            b"%PDF-1.1\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 280]>>endobj\n\
trailer<</Root 1 0 R/Size 4>>\n%%EOF\n";
        let source = write(dir.path(), "pagina.pdf", pdf);
        let media = prepare(&source, outbox.path(), &Cancel::new()).unwrap();
        assert_eq!(media.info.mime, "application/pdf");
        if let Some(thumb) = media.info.thumbnail {
            assert_eq!(&thumb[..3], &[0xff, 0xd8, 0xff]);
            assert!(thumb.len() < 20_000);
        } else {
            eprintln!("this machine drew no preview for the PDF; not a failure");
        }
    }
}
