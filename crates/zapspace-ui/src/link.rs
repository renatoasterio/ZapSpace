//! Links of WhatsApp and Telegram that the system hands to ZapSpace: a click on "Conversar"
//! on wa.me, on api.whatsapp.com or on t.me makes the browser open `whatsapp://send?phone=…`
//! or `tg://resolve?domain=…`, and the system gives it to the app that said it opens them.
//!
//! - The Mac sends it to the running app as an Apple Event (`GURL`), which egui does not pass
//!   on: [`listen`] answers it.
//! - Linux and Windows start the program with the link as an argument. When a copy is already
//!   running, the new one leaves the link in a file of the data folder and goes (see
//!   `only_copy` in `main.rs`); the running one picks it up from there ([`watch_drop`]).
//!
//! What arrives waits in [`take`] until the window asks for it.

#[cfg(any(windows, target_os = "linux"))]
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use eframe::egui;

/// What a link asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// A chat on WhatsApp with this number (digits, with the country code), with a message
    /// ready to be sent.
    WhatsApp { phone: String, text: Option<String> },
    /// A chat on Telegram with somebody: `@name` for the name they chose, digits for a
    /// phone number.
    Telegram { who: String, text: Option<String> },
    /// An invitation to a group or a channel of Telegram, which this window does not take.
    TelegramInvite,
}

impl Link {
    pub fn channel(&self) -> zapspace_model::Channel {
        match self {
            Self::WhatsApp { .. } => zapspace_model::Channel::WhatsApp,
            Self::Telegram { .. } | Self::TelegramInvite => zapspace_model::Channel::Telegram,
        }
    }
}

/// Reads a link of either service: `whatsapp://send?phone=…&text=…`, `tg://resolve?domain=…`,
/// `tg://resolve?phone=…`, `tg://msg?to=…&text=…`, `tg://join?invite=…`, and their web
/// forms (`https://wa.me/5511…?text=…`, `https://api.whatsapp.com/send?phone=…`,
/// `https://t.me/name`), which a link dropped on the program may be.
pub fn parse(url: &str) -> Option<Link> {
    let url = url.trim();
    let (scheme, rest) = url.split_once(':')?;
    let rest = rest.trim_start_matches('/');
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.trim_end_matches('/');
    let field = |name: &str| -> Option<String> {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key == name).then(|| decode(value)).filter(|value| !value.trim().is_empty())
        })
    };
    let digits = |text: &str| -> Option<String> {
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        (digits.len() >= 6 && digits.len() <= 15).then_some(digits)
    };
    match scheme.to_ascii_lowercase().as_str() {
        "whatsapp" if path.eq_ignore_ascii_case("send") => {
            Some(Link::WhatsApp { phone: digits(&field("phone")?)?, text: field("text") })
        }
        "tg" => match path.to_ascii_lowercase().as_str() {
            "resolve" => {
                let who = match (field("domain"), field("phone")) {
                    (Some(name), _) => handle(&name)?,
                    (None, Some(phone)) => digits(&phone)?,
                    (None, None) => return None,
                };
                Some(Link::Telegram { who, text: field("text") })
            }
            "msg" => {
                let to = field("to")?;
                let who = digits(&to).or_else(|| handle(&to))?;
                Some(Link::Telegram { who, text: field("text") })
            }
            "join" => Some(Link::TelegramInvite),
            _ => None,
        },
        "http" | "https" => {
            let (host, page) = path.split_once('/').unwrap_or((path, ""));
            let host = host.to_ascii_lowercase();
            let host = host.strip_prefix("www.").unwrap_or(&host);
            match host {
                "wa.me" => Some(Link::WhatsApp { phone: digits(page)?, text: field("text") }),
                "api.whatsapp.com" if page.eq_ignore_ascii_case("send") => {
                    Some(Link::WhatsApp { phone: digits(&field("phone")?)?, text: field("text") })
                }
                "t.me" | "telegram.me" => {
                    let first = page.split('/').next().unwrap_or("");
                    if first.starts_with('+') && digits(first).is_some() {
                        Some(Link::Telegram { who: digits(first)?, text: field("text") })
                    } else if first.starts_with('+') || first.eq_ignore_ascii_case("joinchat") {
                        Some(Link::TelegramInvite)
                    } else {
                        Some(Link::Telegram { who: handle(first)?, text: field("text") })
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// A name chosen on Telegram, as `@name`: 4 to 32 letters, digits and underscores.
fn handle(name: &str) -> Option<String> {
    let name = name.trim().trim_start_matches('@');
    let fine = (4..=32).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    fine.then(|| format!("@{name}"))
}

/// A value of a query, with its `%XX` and its `+` (a space) undone.
fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'+' => out.push(b' '),
            b'%' if at + 2 < bytes.len() => {
                match u8::from_str_radix(std::str::from_utf8(&bytes[at + 1..at + 3]).unwrap_or("zz"), 16) {
                    Ok(byte) => {
                        out.push(byte);
                        at += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            other => out.push(other),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The links that arrived and the window has not taken yet.
static WAITING: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The window, to wake when one arrives.
static WINDOW: OnceLock<egui::Context> = OnceLock::new();

/// Keeps a link that arrived, and wakes the window for it.
pub fn arrived(url: String) {
    tracing::info!("link from the system");
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).push(url);
    if let Some(window) = WINDOW.get() {
        window.request_repaint();
    }
}

/// The window, once it exists: what arrives from now on wakes it.
pub fn attach(ctx: &egui::Context) {
    if WINDOW.set(ctx.clone()).is_ok() && !WAITING.lock().unwrap_or_else(PoisonError::into_inner).is_empty() {
        ctx.request_repaint();
    }
}

/// Whether a link arrived that the window has not taken yet.
pub fn waiting() -> bool {
    !WAITING.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
}

/// The links that arrived since the last time, oldest first, read.
pub fn take() -> Vec<Link> {
    let urls = std::mem::take(&mut *WAITING.lock().unwrap_or_else(PoisonError::into_inner));
    urls.iter().filter_map(|url| parse(url)).collect()
}

/// Whether a word of the command line is a link to hand to the window.
pub fn is_link(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    lower.starts_with("whatsapp:") || lower.starts_with("tg:")
}

#[cfg(any(windows, target_os = "linux"))]
/// The file where a second copy of the program leaves the links it was started with.
pub fn drop_file(data: &Path) -> PathBuf {
    data.join("links-recebidos")
}

#[cfg(any(windows, target_os = "linux"))]
/// Leaves `links` for the copy that is running (a second copy, about to go).
pub fn leave(data: &Path, links: &[String]) {
    use std::io::Write as _;
    if links.is_empty() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(drop_file(data)) {
        for link in links {
            let _ = writeln!(file, "{link}");
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
/// Looks for links left by a second copy, every second, for as long as the program runs.
pub fn watch_drop(data: PathBuf) {
    let file = drop_file(&data);
    let _ = std::thread::Builder::new().name("links".into()).spawn(move || {
        loop {
            if let Ok(text) = std::fs::read_to_string(&file)
                && std::fs::remove_file(&file).is_ok()
            {
                for line in text.lines().filter(|line| is_link(line)) {
                    arrived(line.to_owned());
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

/// Answers the Apple Event the Mac sends with a link (`GURL`, from the internet suite). Made
/// once before the window opens, so that the link the app was started with is caught too,
/// and again when the window is up, in case the system put its own answer in its place
/// while the app was finishing starting.
#[cfg(target_os = "macos")]
pub fn listen() {
    mac::listen();
}

#[cfg(not(target_os = "macos"))]
pub fn listen() {}

// The one place of this program with `unsafe`: objc2 has no safe binding for answering an
// Apple Event. Each block says why it holds.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use std::sync::OnceLock;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{AllocAnyThread, define_class, msg_send, sel};
    use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};

    /// `'GURL'`: the class and the id of the event, four letters as one number.
    const GURL: u32 = u32::from_be_bytes(*b"GURL");
    /// `'----'`: the direct object of the event, the link.
    const DIRECT: u32 = u32::from_be_bytes(*b"----");

    define_class!(
        // SAFETY: a plain NSObject with no fields and no `dealloc` of its own.
        #[unsafe(super(NSObject))]
        #[name = "ZapSpaceLinkListener"]
        struct Listener;

        impl Listener {
            // SAFETY: the selector and the types are those NSAppleEventManager calls a handler with.
            #[unsafe(method(handleGetURLEvent:withReplyEvent:))]
            fn handle(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
                // SAFETY: `paramDescriptorForKeyword:` takes an AEKeyword (a 32-bit code) and
                // gives a descriptor or nil.
                let link: Option<Retained<NSAppleEventDescriptor>> =
                    unsafe { msg_send![event, paramDescriptorForKeyword: DIRECT] };
                if let Some(url) = link.and_then(|link| link.stringValue()) {
                    super::arrived(url.to_string());
                }
            }
        }
    );

    /// The one listener, kept for as long as the program runs (the manager does not keep it).
    struct Kept(Retained<Listener>);
    // SAFETY: the listener holds nothing and is never used but by the manager, which calls
    // it on the main thread.
    unsafe impl Send for Kept {}
    // SAFETY: as above.
    unsafe impl Sync for Kept {}
    static LISTENER: OnceLock<Kept> = OnceLock::new();

    pub fn listen() {
        let listener = LISTENER.get_or_init(|| {
            // SAFETY: `init` of NSObject, on an object just allocated.
            let made: Retained<Listener> = unsafe { msg_send![Listener::alloc(), init] };
            Kept(made)
        });
        let manager = NSAppleEventManager::sharedAppleEventManager();
        let handler: &AnyObject = &listener.0;
        // SAFETY: the handler lives for as long as the program; the selector is its own method,
        // of the shape the manager calls; the class and id are 32-bit codes.
        unsafe {
            let _: () = msg_send![
                &*manager,
                setEventHandler: handler,
                andSelector: sel!(handleGetURLEvent:withReplyEvent:),
                forEventClass: GURL,
                andEventID: GURL
            ];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whatsapp(phone: &str, text: Option<&str>) -> Option<Link> {
        Some(Link::WhatsApp { phone: phone.into(), text: text.map(Into::into) })
    }

    fn telegram(who: &str, text: Option<&str>) -> Option<Link> {
        Some(Link::Telegram { who: who.into(), text: text.map(Into::into) })
    }

    #[test]
    fn the_link_the_browser_opens_for_whatsapp_is_read() {
        assert_eq!(
            parse("whatsapp://send/?phone=%2B5511952932064&text&type=phone_number&app_absent=0"),
            whatsapp("5511952932064", None)
        );
        assert_eq!(
            parse("whatsapp://send?phone=5511952932064&text=Ol%C3%A1%2C+tudo+bem%3F"),
            whatsapp("5511952932064", Some("Olá, tudo bem?"))
        );
        assert_eq!(parse("https://wa.me/5511952932064?text=oi"), whatsapp("5511952932064", Some("oi")));
        assert_eq!(parse("https://api.whatsapp.com/send/?phone=%2B55988029895&text"), whatsapp("55988029895", None));
        assert_eq!(parse("whatsapp://send?text=sem+numero"), None);
        assert_eq!(parse("whatsapp://send?phone=12"), None);
    }

    #[test]
    fn the_links_of_telegram_are_read() {
        assert_eq!(parse("tg://resolve?domain=zapspace_bot"), telegram("@zapspace_bot", None));
        assert_eq!(parse("tg://resolve?domain=durov&start=abc"), telegram("@durov", None));
        assert_eq!(parse("tg://resolve?phone=5511952932064"), telegram("5511952932064", None));
        assert_eq!(parse("tg://msg?to=%2B5511952932064&text=oi"), telegram("5511952932064", Some("oi")));
        assert_eq!(parse("tg://join?invite=AbCdEf"), Some(Link::TelegramInvite));
        assert_eq!(parse("https://t.me/durov"), telegram("@durov", None));
        assert_eq!(parse("https://t.me/+5511952932064"), telegram("5511952932064", None));
        assert_eq!(parse("https://t.me/+AbCdEfGh"), Some(Link::TelegramInvite));
        assert_eq!(parse("tg://resolve?domain=a%20b"), None);
    }

    #[test]
    fn other_links_are_not_taken() {
        assert_eq!(parse("https://example.com/send?phone=5511952932064"), None);
        assert_eq!(parse("mailto:alguem@example.com"), None);
        assert!(is_link("WhatsApp://send?phone=1"));
        assert!(is_link("tg://resolve?domain=durov"));
        assert!(!is_link("--demo"));
    }

    #[test]
    fn a_broken_escape_is_kept_as_it_is() {
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz"), "%zz");
        assert_eq!(decode("a%2"), "a%2");
        assert_eq!(decode("%41"), "A");
    }
}
