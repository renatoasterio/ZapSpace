//! What a web address shows of itself: the title of its page, a line about it and a small
//! picture, to go with a text that carries the address.
//!
//! The page is fetched with the system's `curl` and never run: only its `<meta>` tags and
//! its `<title>` are read, as text. Everything about it comes from a stranger, so each
//! step is held to a size and a time, only `http` and `https` are followed, and the
//! picture is decoded under a small allocation. The address is asked from this computer:
//! the site sees that it was looked at, as it would from any program that shows previews.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::Duration;

use image::{DynamicImage, ImageReader, Limits};
use zapspace_model::LinkPreview;

use crate::error::MediaError;
use crate::outbox;
use crate::photo;
use crate::tools::{self, Cancel};

/// How long a page or its picture may take to come.
const FETCH_LIMIT: Duration = Duration::from_secs(12);
/// The most of a page that is read: what it says of itself is at its top.
const PAGE_BYTES: u64 = 768 * 1024;
/// The biggest picture that is brought.
const PICTURE_BYTES: &str = "6000000";
/// The longest side a picture may have to be opened at all.
const PICTURE_SIDE: u32 = 8192;
/// The most the decoder may allocate for it.
const PICTURE_ALLOC: u64 = 96 * 1024 * 1024;
/// The longest a title and a line about the page are kept.
const TITLE_CHARS: usize = 160;
const LINE_CHARS: usize = 300;

/// A browser like any other: nothing of who asks is told.
const AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

/// What a page says of itself.
#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub description: Option<String>,
    /// The address of its picture, made whole.
    pub picture: Option<String>,
}

/// Whether an address is one this module asks for: plain web, nothing else.
pub fn is_web(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Brings the page of `url` and makes its preview. `work` is a private folder for the
/// files on their way; nothing is left in it.
pub fn fetch_preview(url: &str, work: &Path, cancel: &Cancel) -> Result<LinkPreview, MediaError> {
    if !is_web(url) {
        return Err(MediaError::Unsupported("only web addresses have a preview"));
    }
    let scratch = outbox::scratch(work)?;
    let page_file = scratch.path().join("page");
    // A page that is cut short at the size limit still has its top, which is what is read.
    let fetched = bring(url, &page_file, "3000000", cancel);
    if matches!(fetched, Err(MediaError::Cancelled)) {
        return Err(MediaError::Cancelled);
    }
    let mut bytes = Vec::new();
    match File::open(&page_file) {
        Ok(file) => {
            file.take(PAGE_BYTES).read_to_end(&mut bytes)?;
        }
        Err(_) => fetched?,
    }
    let page = read_page(&String::from_utf8_lossy(&bytes), url)
        .ok_or(MediaError::Unsupported("the page says nothing of itself"))?;
    let thumbnail = page.picture.as_deref().filter(|picture| is_web(picture)).and_then(|picture| {
        let file = scratch.path().join("picture");
        bring(picture, &file, PICTURE_BYTES, cancel).ok()?;
        photo::thumbnail(&open_picture(&file).ok()?).ok()
    });
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }
    Ok(LinkPreview { url: url.to_owned(), title: page.title, description: page.description, thumbnail })
}

/// Downloads one address into `into`, following only web addresses.
fn bring(url: &str, into: &Path, most: &str, cancel: &Cancel) -> Result<(), MediaError> {
    let args: [&OsStr; 20] = [
        "--silent".as_ref(),
        "--show-error".as_ref(),
        "--location".as_ref(),
        "--proto".as_ref(),
        "=http,https".as_ref(),
        "--proto-redir".as_ref(),
        "=http,https".as_ref(),
        "--max-redirs".as_ref(),
        "5".as_ref(),
        "--max-time".as_ref(),
        "10".as_ref(),
        "--max-filesize".as_ref(),
        most.as_ref(),
        "--user-agent".as_ref(),
        AGENT.as_ref(),
        "--compressed".as_ref(),
        "--output".as_ref(),
        into.as_os_str(),
        // After this nothing is an option, whatever the address looks like.
        "--".as_ref(),
        url.as_ref(),
    ];
    tools::run("curl", &args, FETCH_LIMIT, cancel)
}

/// Opens a picture a stranger's server sent, held to a size.
fn open_picture(path: &Path) -> Result<DynamicImage, MediaError> {
    let picture = |failure: image::ImageError| MediaError::Picture(failure.to_string());
    let mut reader = ImageReader::new(BufReader::new(File::open(path)?)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(PICTURE_SIDE);
    limits.max_image_height = Some(PICTURE_SIDE);
    limits.max_alloc = Some(PICTURE_ALLOC);
    reader.limits(limits);
    reader.decode().map_err(picture)
}

/// Reads what a page says of itself from its HTML. `None` when it has no title at all.
pub fn read_page(html: &str, url: &str) -> Option<Page> {
    let mut title = None;
    let mut plain_title = None;
    let mut description = None;
    let mut plain_description = None;
    let mut picture = None;
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(found) = lower[at..].find('<') {
        let start = at + found;
        let rest = &lower[start..];
        if rest.starts_with("<meta") {
            let end = start + rest.find('>')?;
            let tag = &html[start..end];
            let named =
                attribute(tag, "property").or_else(|| attribute(tag, "name")).map(|name| name.to_ascii_lowercase());
            let content = attribute(tag, "content").map(|value| tidy(&value)).filter(|value| !value.is_empty());
            if let (Some(named), Some(content)) = (named, content) {
                match named.as_str() {
                    "og:title" => title = title.or(Some(content)),
                    "twitter:title" => plain_title = plain_title.or(Some(content)),
                    "og:description" => description = description.or(Some(content)),
                    "description" | "twitter:description" => plain_description = plain_description.or(Some(content)),
                    "og:image" | "og:image:url" | "og:image:secure_url" | "twitter:image" => {
                        picture = picture.or(Some(content));
                    }
                    _ => {}
                }
            }
            at = end;
        } else if rest.starts_with("<title") && plain_title.is_none() {
            let open = start + rest.find('>')? + 1;
            let close = open + lower[open..].find("</title")?;
            plain_title = Some(tidy(&html[open..close])).filter(|text| !text.is_empty());
            at = close;
        } else if rest.starts_with("<body") {
            // What a page says of itself is in its head.
            break;
        } else {
            at = start + 1;
        }
    }
    let title = clip(&title.or(plain_title)?, TITLE_CHARS);
    let description = description.or(plain_description).map(|line| clip(&line, LINE_CHARS));
    let picture = picture.and_then(|address| whole(&address, url));
    Some(Page { title, description, picture })
}

/// The value of an attribute of one tag, as written (quotes taken off).
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(name) {
        let start = from + found;
        from = start + name.len();
        // A whole name, not the end of another one (`name` in `tagname`).
        if !lower[..start].ends_with(|c: char| c.is_whitespace() || c == '"' || c == '\'') {
            continue;
        }
        let after = tag[from..].trim_start();
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        return Some(match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split(quote).next()?.to_owned(),
            _ => value.split(|c: char| c.is_whitespace() || c == '>').next()?.to_owned(),
        });
    }
    None
}

/// Text as a person reads it: the entities of HTML resolved, one space between words,
/// and nothing that is not to be shown.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let entity = tail[1..].find(';').filter(|end| *end <= 10).map(|end| &tail[1..=end]);
        let resolved = entity.and_then(|name| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (resolved, entity) {
            (Some(letter), Some(name)) => {
                out.push(letter);
                rest = &tail[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    let shown: String = out.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

/// The address of a picture as the page wrote it, made whole against the page's own.
fn whole(address: &str, page: &str) -> Option<String> {
    let address = address.trim();
    if is_web(address) {
        return Some(address.to_owned());
    }
    let (scheme, after) = page.split_once("://")?;
    let host = after.split(['/', '?', '#']).next()?;
    let made = if let Some(rest) = address.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if address.starts_with('/') {
        format!("{scheme}://{host}{address}")
    } else {
        return None;
    };
    is_web(&made).then_some(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_read_by_what_it_says_of_itself() {
        let html = r#"<!doctype html><html><head>
            <title>  Título   simples </title>
            <meta name="description" content="Linha simples">
            <META PROPERTY="og:title" CONTENT="Caf&eacute; &amp; P&#227;o &#x2014; &quot;novo&quot;">
            <meta content='Uma linha
                sobre a p&aacute;gina' property='og:description'>
            <meta property="og:image" content="/img/capa.jpg?a=1&amp;b=2">
            <meta property="og:image" content="https://outro.example/segunda.jpg">
            </head><body><meta property="og:title" content="do corpo não"></body></html>"#;
        let page = read_page(html, "https://exemplo.com.br/noticia/1?x=2").unwrap();
        // Entities with a name this module does not know stay as they were written.
        assert_eq!(page.title, "Caf&eacute; & Pão — \"novo\"");
        assert_eq!(page.description.as_deref(), Some("Uma linha sobre a p&aacute;gina"));
        assert_eq!(page.picture.as_deref(), Some("https://exemplo.com.br/img/capa.jpg?a=1&b=2"));
    }

    #[test]
    fn a_page_with_only_a_title_has_one_and_one_with_nothing_has_no_preview() {
        let page = read_page("<html><head><title>Só o título</title></head></html>", "http://a.example").unwrap();
        assert_eq!(page, Page { title: "Só o título".into(), description: None, picture: None });
        assert_eq!(read_page("<html><head></head><body>oi</body></html>", "http://a.example"), None);
        assert_eq!(read_page("", "http://a.example"), None);
        assert_eq!(read_page("<meta property=og:title content=Solto>", "http://a.example").unwrap().title, "Solto");
        // Broken off in the middle of a tag: nothing is made up.
        assert_eq!(read_page("<head><meta property=\"og:title\" content=\"cort", "http://a.example"), None);
    }

    #[test]
    fn long_words_are_cut_and_pictures_elsewhere_are_named_whole_or_dropped() {
        let long = "palavra ".repeat(100);
        let html = format!("<title>{long}</title><meta name=description content=\"{long}\">");
        let page = read_page(&html, "https://a.example/x").unwrap();
        assert!(page.title.chars().count() <= TITLE_CHARS + 1 && page.title.ends_with('…'));
        assert!(page.description.unwrap().chars().count() <= LINE_CHARS + 1);

        assert_eq!(whole("//cdn.example/a.png", "https://a.example/x").as_deref(), Some("https://cdn.example/a.png"));
        assert_eq!(whole("/a.png", "http://a.example:8080/x/y?z").as_deref(), Some("http://a.example:8080/a.png"));
        assert_eq!(whole("a.png", "https://a.example/x"), None);
        assert_eq!(whole("file:///etc/passwd", "https://a.example/x"), None);
        assert_eq!(whole("javascript:alert(1)", "https://a.example/x"), None);
    }

    #[test]
    fn only_the_web_is_asked_and_what_is_not_never_reaches_the_tool() {
        assert!(is_web("https://exemplo.com.br/a?b=1"));
        assert!(is_web("HTTP://exemplo.com.br"));
        for not in ["file:///etc/passwd", "ftp://a.example", "-o /tmp/x", "https://a.example/ b", "javascript:1", ""] {
            assert!(!is_web(not), "{not}");
        }
        let work = tempfile::tempdir().unwrap();
        let refused = fetch_preview("file:///etc/passwd", work.path(), &Cancel::new());
        assert!(matches!(refused, Err(MediaError::Unsupported(_))));
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_page_served_here_becomes_a_preview_with_its_picture() {
        use std::io::Write;
        use std::net::TcpListener;

        // A server of one page and one picture, on this computer only.
        let mut png = Vec::new();
        let picture = image::RgbImage::from_pixel(64, 48, image::Rgb([200, 60, 40]));
        DynamicImage::ImageRgb8(picture)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 2048];
                let read = stream.read(&mut request).unwrap();
                let asked = String::from_utf8_lossy(&request[..read]).into_owned();
                let (kind, body): (&str, Vec<u8>) = if asked.starts_with("GET /capa.png") {
                    ("image/png", png.clone())
                } else {
                    let html = "<html><head><meta property=\"og:title\" content=\"Página de teste\">\
                        <meta property=\"og:description\" content=\"Feita aqui\">\
                        <meta property=\"og:image\" content=\"/capa.png\"></head></html>";
                    ("text/html; charset=utf-8", html.as_bytes().to_vec())
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let work = tempfile::tempdir().unwrap();
        let url = format!("http://127.0.0.1:{port}/pagina");
        let preview = fetch_preview(&url, work.path(), &Cancel::new()).unwrap();
        server.join().unwrap();
        assert_eq!((preview.url.as_str(), preview.title.as_str()), (url.as_str(), "Página de teste"));
        assert_eq!(preview.description.as_deref(), Some("Feita aqui"));
        let thumbnail = preview.thumbnail.expect("the picture of the page");
        assert_eq!(&thumbnail[..3], &[0xff, 0xd8, 0xff]);
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0, "nothing is left behind");
    }
}
