//! What a web address shows of itself: the title of its page, a line about it and a small
//! picture, to go with a text that carries the address.
//!
//! The page is fetched with the system's `curl` and never run: only its `<meta>` tags and
//! its `<title>` are read, as text. Everything about it comes from a stranger, so each
//! step is held to a size and a time, only `http` and `https` are followed, and the
//! picture is decoded under a small allocation. The address is asked from this computer:
//! the site sees that it was looked at, as it would from any program that shows previews.
//!
//! What is asked is only what is out on the internet. An address of this computer, of the
//! network it is on or of a name that only means something inside one (`localhost`,
//! `.local`, `10.x`, `192.168.x`, link-local and the like) is refused before anything is
//! sent, and so is each place a page sends on to: a link somebody pasted must not make
//! this program knock on the router or on a service that listens on the machine. The name
//! is looked up here and `curl` is told to use that very answer, so that a name cannot
//! mean one thing when it is checked and another when it is asked. No cookie is sent or
//! kept, and the user's own `curl` settings are not read.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, Read};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::Path;
use std::sync::mpsc;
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
const TITLE_CHARS: usize = LinkPreview::TITLE_CHARS;
const LINE_CHARS: usize = LinkPreview::LINE_CHARS;
/// How many times a page may send on to another before it is given up on.
const HOPS: usize = 5;
/// How long the name of a site may take to be looked up.
const LOOKUP_LIMIT: Duration = Duration::from_secs(5);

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
/// files on their way; nothing is left in it. Only what is out on the internet is asked.
pub fn fetch_preview(url: &str, work: &Path, cancel: &Cancel) -> Result<LinkPreview, MediaError> {
    fetch(url, work, cancel, is_public)
}

/// [`fetch_preview`], asking only the addresses `allowed` lets through.
fn fetch(url: &str, work: &Path, cancel: &Cancel, allowed: fn(IpAddr) -> bool) -> Result<LinkPreview, MediaError> {
    if !is_web(url) {
        return Err(MediaError::Unsupported("only web addresses have a preview"));
    }
    let scratch = outbox::scratch(work)?;
    let page_file = scratch.path().join("page");
    // A page that is cut short at the size limit still has its top, which is what is read.
    let fetched = bring(url, &page_file, "3000000", cancel, allowed);
    let mut bytes = Vec::new();
    let from = match (fetched, File::open(&page_file)) {
        (Err(MediaError::Cancelled), _) => return Err(MediaError::Cancelled),
        // Refused, by this program or by the site: there is no page to read.
        (Err(MediaError::Unsupported(why)), _) => return Err(MediaError::Unsupported(why)),
        (fetched, Ok(file)) => {
            file.take(PAGE_BYTES).read_to_end(&mut bytes)?;
            fetched.ok()
        }
        (fetched, Err(_)) => Some(fetched?),
    };
    // What the page names beside itself is named from where it really is.
    let from = from.as_deref().unwrap_or(url);
    let page = read_page(&String::from_utf8_lossy(&bytes), from)
        .ok_or(MediaError::Unsupported("the page says nothing of itself"))?;
    let thumbnail = page.picture.as_deref().filter(|picture| is_web(picture)).and_then(|picture| {
        let file = scratch.path().join("picture");
        bring(picture, &file, PICTURE_BYTES, cancel, allowed).ok()?;
        photo::card_picture(&open_picture(&file).ok()?).ok()
    });
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }
    Ok(LinkPreview { url: url.to_owned(), title: page.title, description: page.description, thumbnail, size: None })
}

/// Downloads one address into `into`, going on to where it sends (a few times at most)
/// and asking each place only if `allowed` lets its address through. Returns the
/// address the file came from in the end.
fn bring(
    url: &str,
    into: &Path,
    most: &str,
    cancel: &Cancel,
    allowed: fn(IpAddr) -> bool,
) -> Result<String, MediaError> {
    let mut at = url.to_owned();
    for _ in 0..=HOPS {
        let place = place(&at).ok_or(MediaError::Unsupported("not an address that can be asked"))?;
        let pin = place.pin(allowed).ok_or(MediaError::Unsupported("not an address out on the internet"))?;
        let mut args: Vec<&OsStr> = vec![
            // First of all: the user's own settings of the tool are not read (they could
            // add cookies, a proxy, another address).
            "--disable".as_ref(),
            "--silent".as_ref(),
            "--show-error".as_ref(),
            "--proto".as_ref(),
            "=http,https".as_ref(),
            "--max-time".as_ref(),
            "10".as_ref(),
            "--max-filesize".as_ref(),
            most.as_ref(),
            "--user-agent".as_ref(),
            AGENT.as_ref(),
            "--compressed".as_ref(),
            // Where the page sends on to is told, not followed: it is checked first.
            "--write-out".as_ref(),
            "%{http_code} %{redirect_url}".as_ref(),
            "--output".as_ref(),
            into.as_os_str(),
        ];
        if let Some(pin) = &pin {
            args.push("--resolve".as_ref());
            args.push(pin.as_ref());
        }
        // After this nothing is an option, whatever the address looks like.
        args.push("--".as_ref());
        args.push(at.as_ref());
        let told = tools::capture("curl", &args, FETCH_LIMIT, cancel)?;
        let (code, next) = told.trim().split_once(' ').unwrap_or((told.trim(), ""));
        if code.starts_with(['4', '5']) {
            // What a site says when it has no such page is not a page to show.
            let _ = std::fs::remove_file(into);
            return Err(MediaError::Unsupported("the site has no such page"));
        }
        if !code.starts_with('3') || next.is_empty() {
            return Ok(at);
        }
        if !is_web(next) {
            return Err(MediaError::Unsupported("the page sends on to what is not the web"));
        }
        let _ = std::fs::remove_file(into);
        at = next.to_owned();
    }
    Err(MediaError::Unsupported("the page sends on too many times"))
}

/// Where an address is asked: the name or the number of the machine, and the door.
#[derive(Debug, PartialEq, Eq)]
struct Place {
    host: String,
    port: u16,
}

/// Reads where a web address is asked. `None` for one that names who asks
/// (`user:password@`), that has no machine, or whose door is not a number.
fn place(url: &str) -> Option<Place> {
    // A backward slash means one thing to a browser and another to the tool.
    if url.contains('\\') {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let door = match scheme.to_ascii_lowercase().as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.strip_prefix('[') {
        // A number of the newer kind, between brackets.
        Some(bracketed) => {
            let (host, after) = bracketed.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    let port = match port {
        Some(port) if !port.is_empty() => port.parse().ok()?,
        _ => door,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty() && port != 0).then_some(Place { host, port })
}

impl Place {
    /// Looks the place up and says how the tool is to be held to that answer
    /// (`name:door:number`, for its `--resolve`). The outer `None`: the place is not
    /// to be asked. The inner one: it is a number already, and needs no holding.
    fn pin(&self, allowed: fn(IpAddr) -> bool) -> Option<Option<String>> {
        if let Ok(number) = self.host.parse::<IpAddr>() {
            return allowed(number).then_some(None);
        }
        // A number written some other way (`2130706433`, `127.1`, `0x7f.0.0.1`) is taken
        // for a number by the tool: what ends like one is not a name.
        let last = self.host.rsplit('.').next().unwrap_or_default();
        let hex = last.strip_prefix("0x").is_some_and(|digits| digits.chars().all(|c| c.is_ascii_hexdigit()));
        let numbered = last.chars().all(|c| c.is_ascii_digit()) || hex;
        if numbered || inside_name(&self.host) {
            return None;
        }
        let numbers = lookup(self.host.clone(), self.port)?;
        // One number of the inside among them is enough to leave the name alone.
        if numbers.is_empty() || !numbers.iter().all(|number| allowed(*number)) {
            return None;
        }
        let first = match numbers[0] {
            IpAddr::V4(number) => number.to_string(),
            IpAddr::V6(number) => format!("[{number}]"),
        };
        Some(Some(format!("{}:{}:{first}", self.host, self.port)))
    }
}

/// Whether a name only means something inside a network, or on this very machine.
fn inside_name(host: &str) -> bool {
    const INSIDE: &[&str] =
        &["localhost", "local", "localdomain", "internal", "intranet", "lan", "home", "corp", "home.arpa", "test"];
    // A name with no dot in it is one the network around gives.
    !host.contains('.') || INSIDE.iter().any(|end| host == *end || host.ends_with(&format!(".{end}")))
}

/// The numbers a name stands for, as the system knows them. On a thread of its own:
/// the system takes as long as it wants, and nobody waits more than a moment for it.
fn lookup(host: String, port: u16) -> Option<Vec<IpAddr>> {
    let (tell, told) = mpsc::channel();
    std::thread::Builder::new()
        .name("zapspace-lookup".into())
        .spawn(move || {
            let found = (host.as_str(), port).to_socket_addrs().map(|found| found.map(|at| at.ip()).collect());
            let _ = tell.send(found.unwrap_or_else(|_| Vec::new()));
        })
        .ok()?;
    told.recv_timeout(LOOKUP_LIMIT).ok()
}

/// Whether a number is of a machine out on the internet: not this one, not one of the
/// network it is on, not one of the ranges kept for something else.
pub fn is_public(number: IpAddr) -> bool {
    let v4 = |number: Ipv4Addr| {
        let [a, b, c, _] = number.octets();
        !(number.is_private()
            || number.is_loopback()
            || number.is_link_local()
            || number.is_unspecified()
            || number.is_broadcast()
            || number.is_multicast()
            || number.is_documentation()
            // "This network", the addresses shared by a provider's customers, the ones
            // kept for protocols and for measuring, and the ones never given out.
            || a == 0
            || (a == 100 && (64..128).contains(&b))
            || (a == 192 && b == 0 && c == 0)
            || (a == 198 && (18..20).contains(&b))
            || a >= 240)
    };
    match number {
        IpAddr::V4(number) => v4(number),
        IpAddr::V6(number) => {
            let parts = number.segments();
            // An older number written as a newer one is judged as what it is.
            let pair = |high: u16, low: u16| Ipv4Addr::new((high >> 8) as u8, high as u8, (low >> 8) as u8, low as u8);
            let inner = number.to_ipv4_mapped().or_else(|| {
                let wrapped = parts[..6] == [0, 0, 0, 0, 0, 0] || parts[..6] == [0x64, 0xff9b, 0, 0, 0, 0];
                match (wrapped, parts[0]) {
                    (true, _) => Some(pair(parts[6], parts[7])),
                    (false, 0x2002) => Some(pair(parts[1], parts[2])),
                    _ => None,
                }
            });
            match inner {
                Some(inner) => v4(inner),
                None => {
                    !(number.is_loopback()
                        || number.is_unspecified()
                        || number.is_multicast()
                        // The addresses of one network (fc00::/7) and of one link (fe80::/10),
                        // and the ones kept for the manuals (2001:db8::/32).
                        || parts[0] & 0xfe00 == 0xfc00
                        || parts[0] & 0xffc0 == 0xfe80
                        || (parts[0] == 0x2001 && parts[1] == 0x0db8))
                }
            }
        }
    }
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
        // The page is on this computer: only a test asks it, by letting every address through.
        let preview = fetch(&url, work.path(), &Cancel::new(), |_| true).unwrap();
        server.join().unwrap();
        assert_eq!((preview.url.as_str(), preview.title.as_str()), (url.as_str(), "Página de teste"));
        assert_eq!(preview.description.as_deref(), Some("Feita aqui"));
        let thumbnail = preview.thumbnail.expect("the picture of the page");
        assert_eq!(&thumbnail[..3], &[0xff, 0xd8, 0xff]);
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0, "nothing is left behind");
    }

    /// A server on this computer that answers each request, in order, with one of `answers`
    /// (a status line and what follows it), and tells how many requests reached it.
    fn serve(answers: Vec<String>) -> (u16, std::thread::JoinHandle<usize>) {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut served = 0;
            let started = std::time::Instant::now();
            // Until every answer was given, or nobody asked for a while.
            while served < answers.len() && started.elapsed() < Duration::from_secs(3) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut request = [0u8; 2048];
                        let _ = stream.read(&mut request);
                        stream.write_all(answers[served].as_bytes()).unwrap();
                        served += 1;
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            served
        });
        (port, server)
    }

    fn page_answer(title: &str) -> String {
        let html = format!("<html><head><title>{title}</title></head></html>");
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len())
    }

    #[test]
    fn where_an_address_is_asked_is_read_from_it() {
        let at = |url: &str| place(url).map(|place| (place.host, place.port));
        assert_eq!(at("https://Exemplo.com.br/a?b=1"), Some(("exemplo.com.br".into(), 443)));
        assert_eq!(at("http://exemplo.com.br:8080"), Some(("exemplo.com.br".into(), 8080)));
        assert_eq!(at("http://exemplo.com.br.?x"), Some(("exemplo.com.br".into(), 80)));
        assert_eq!(at("http://[2001:db8::1]:81/x"), Some(("2001:db8::1".into(), 81)));
        assert_eq!(at("https://[::1]/"), Some(("::1".into(), 443)));
        // Who asks is never named in the address, and an address has a machine and a door.
        for not in [
            "https://usuario:senha@exemplo.com.br/",
            "https://exemplo.com.br@10.0.0.1/",
            "https:///caminho",
            "https://exemplo.com.br:porta/",
            "https://exemplo.com.br:0/",
            "https://exemplo.com.br\\@10.0.0.1/",
            "ftp://exemplo.com.br/",
        ] {
            assert_eq!(at(not), None, "{not}");
        }
    }

    #[test]
    fn only_numbers_out_on_the_internet_are_public() {
        let public = |number: &str| is_public(number.parse().unwrap());
        for inside in [
            "127.0.0.1",
            "127.8.9.10",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "0.1.2.3",
            "192.0.0.8",
            "198.18.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "::ffff:192.168.0.1",
            "::ffff:127.0.0.1",
            "::10.0.0.1",
            "64:ff9b::a00:1",
            "2002:c0a8:101::1",
            "2001:db8::1",
        ] {
            assert!(!public(inside), "{inside}");
        }
        for outside in ["8.8.8.8", "200.160.2.3", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(public(outside), "{outside}");
        }
    }

    #[test]
    fn names_and_numbers_of_the_inside_are_refused_without_being_looked_up() {
        for inside in ["localhost", "impressora", "nas.local", "a.b.localhost", "servidor.internal", "wiki.corp"] {
            assert!(inside_name(inside), "{inside}");
        }
        assert!(!inside_name("exemplo.com.br") && !inside_name("localhost.exemplo.com.br"));
        let pin = |host: &str| Place { host: host.into(), port: 80 }.pin(is_public);
        // A number is judged as it is, and needs no holding to an answer.
        assert_eq!(pin("8.8.8.8"), Some(None));
        for refused in [
            "127.0.0.1",
            "192.168.0.1",
            "::1",
            "localhost",
            "roteador",
            "nas.local",
            // Numbers written so that they do not look like one.
            "2130706433",
            "127.1",
            "0x7f.0.0.1",
            "0177.0.0.01",
            "exemplo.0x7f000001",
        ] {
            assert_eq!(pin(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_page_on_this_computer_is_never_asked() {
        let (port, server) = serve(vec![page_answer("Painel do roteador")]);
        let work = tempfile::tempdir().unwrap();
        for url in [format!("http://127.0.0.1:{port}/"), format!("http://localhost:{port}/")] {
            let refused = fetch_preview(&url, work.path(), &Cancel::new());
            assert!(matches!(refused, Err(MediaError::Unsupported(_))), "{url}");
        }
        assert_eq!(server.join().unwrap(), 0, "nothing reached the server");
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_page_that_sends_on_is_followed_only_to_where_it_may_go() {
        // To another page of the same place: followed.
        let (port, server) = serve(vec![
            "HTTP/1.1 302 Found\r\nLocation: /nova\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
            page_answer("Página nova"),
        ]);
        let work = tempfile::tempdir().unwrap();
        let url = format!("http://127.0.0.1:{port}/velha");
        let preview = fetch(&url, work.path(), &Cancel::new(), |_| true).unwrap();
        assert_eq!((preview.url.as_str(), preview.title.as_str()), (url.as_str(), "Página nova"));
        assert_eq!(server.join().unwrap(), 2);

        // To an address that may not be asked: the first answer is all that is heard.
        let (port, server) = serve(vec![
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.2:9/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned(),
            page_answer("Não devia chegar aqui"),
        ]);
        let only_here = |number: IpAddr| number == IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        let refused = fetch(&format!("http://127.0.0.1:{port}/"), work.path(), &Cancel::new(), only_here);
        assert!(matches!(refused, Err(MediaError::Unsupported(_))));
        assert_eq!(server.join().unwrap(), 1);

        // To what is not the web at all.
        let (port, server) = serve(vec![
            "HTTP/1.1 302 Found\r\nLocation: file:///etc/passwd\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned(),
        ]);
        let refused = fetch(&format!("http://127.0.0.1:{port}/"), work.path(), &Cancel::new(), |_| true);
        assert!(matches!(refused, Err(MediaError::Unsupported(_))));
        assert_eq!(server.join().unwrap(), 1);
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_site_with_no_such_page_or_with_nothing_to_say_has_no_preview() {
        let gone = "<html><head><title>404 Not Found</title></head></html>";
        let (port, server) = serve(vec![format!(
            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{gone}",
            gone.len()
        )]);
        let work = tempfile::tempdir().unwrap();
        let refused = fetch(&format!("http://127.0.0.1:{port}/sumiu"), work.path(), &Cancel::new(), |_| true);
        assert!(matches!(refused, Err(MediaError::Unsupported(_))));
        server.join().unwrap();

        let (port, server) =
            serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<html></html>".to_owned()]);
        let refused = fetch(&format!("http://127.0.0.1:{port}/"), work.path(), &Cancel::new(), |_| true);
        assert!(matches!(refused, Err(MediaError::Unsupported(_))));
        server.join().unwrap();

        // Nobody answers at all: an error, and nothing more.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(fetch(&format!("http://127.0.0.1:{port}/"), work.path(), &Cancel::new(), |_| true).is_err());
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
    }
}
