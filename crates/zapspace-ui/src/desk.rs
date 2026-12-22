//! What ZapSpace shows outside its window: a banner when a message deserves
//! one, the count on the Dock icon, and an item in the menu bar.
//!
//! * The Dock count and the menu bar item are plain AppKit calls, all of them
//!   safe functions of `objc2-app-kit`, made from the window's thread. The menu
//!   only tells (how much is unread, per number): an entry that *does*
//!   something needs a selector and a target, which is `unsafe` AppKit, and
//!   this crate has none.
//! * The banner is posted by a small helper (`helper/notify.swift`). macOS takes banners
//!   only from an application the system itself started, so the helper is a little
//!   application with ZapSpace's name and icon, kept inside the bundle
//!   (`Contents/Helpers/ZapSpace.app`) and started through `open`, which is talked to by
//!   two named pipes in a folder only this user can read. A click on a banner comes back
//!   here as the chat to open. A helper that goes away while the window is open is started
//!   again, and what is asked for meanwhile waits for it. Run from a build folder there is no such helper, and the
//!   banner is asked of the system through `osascript` instead, where it shows as coming
//!   from the script runner. Either way the text goes through a pipe, never on the
//!   command line, where any process of the machine could read it.
//! * On Linux the banner is the desktop's own notification, asked over D-Bus (the
//!   `org.freedesktop.Notifications` service every desktop has), and a click on it comes
//!   back the same way. The count goes to the Ubuntu Dock (and the docks that read the
//!   same `LauncherEntry` signal) beside the icon, and the window asks for attention.
//! * A banner says who wrote and to which number, never what was written: it
//!   appears on a locked screen too.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use zapspace_model::{AccountId, Jid};

/// One message that deserves a banner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    /// The chat it arrived in.
    pub chat: String,
    /// The label of the number it arrived at.
    pub account: String,
    /// What arrived: "Nova mensagem", "Ligação de voz".
    pub what: String,
    /// Where a click on the banner leads: the number and the chat.
    pub target: (AccountId, Jid),
}

/// How much is unread, in all and per number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Chats with something unread.
    pub chats: u32,
    /// The same, for each number that has any: its label and its count.
    pub accounts: Vec<(String, u32)>,
}

/// The longest run of banners in one go: a flood becomes a few banners, not a wall.
const BANNERS_AT_ONCE: usize = 3;

/// What is outside the window, and what it shows now.
pub struct Desk {
    /// Nothing leaves the window: a scripted run must not pop banners.
    quiet: bool,
    shown: Option<Counts>,
    /// The helper that posts banners under ZapSpace's name, when there is one.
    notifier: Option<Notifier>,
    /// Where the last banners lead, by the token each was posted with.
    targets: VecDeque<(u64, (AccountId, Jid))>,
    next_token: u64,
    #[cfg(target_os = "macos")]
    item: Option<objc2::rc::Retained<objc2_app_kit::NSStatusItem>>,
    /// The thread that shows the notifications of Windows.
    #[cfg(windows)]
    toasts: toast::Line,
    /// The window, to make its taskbar button flash when a message arrives.
    #[cfg(not(target_os = "macos"))]
    window: OnceLock<eframe::egui::Context>,
}

impl Desk {
    pub fn new(quiet: bool) -> Self {
        Self {
            quiet,
            shown: None,
            notifier: if quiet { None } else { Notifier::start() },
            targets: VecDeque::new(),
            next_token: 1,
            #[cfg(target_os = "macos")]
            item: None,
            #[cfg(windows)]
            toasts: toast::Line::start(toast::show),
            #[cfg(not(target_os = "macos"))]
            window: OnceLock::new(),
        }
    }

    /// Brings the Dock icon and the menu bar item up to date. Cheap when nothing changed.
    pub fn show(&mut self, counts: &Counts) {
        if self.quiet || self.shown.as_ref() == Some(counts) {
            return;
        }
        self.shown = Some(counts.clone());
        #[cfg(target_os = "macos")]
        self.show_mac(counts);
        #[cfg(target_os = "linux")]
        if let Some(notifier) = &self.notifier {
            notifier.count(counts.chats);
        }
    }

    /// Asks the system for a banner for each message, a few at most.
    pub fn alert(&mut self, alerts: &[Alert]) {
        if self.quiet {
            return;
        }
        // What no helper posts goes the system's other way, all at once.
        let mut elsewhere: Vec<&Alert> = Vec::new();
        for alert in alerts.iter().take(BANNERS_AT_ONCE) {
            let token = self.next_token;
            let posted = self.notifier.as_ref().map(|notifier| notifier.post(token, alert));
            match posted {
                Some(Posted::Sent) => {
                    self.next_token += 1;
                    self.targets.push_back((token, alert.target.clone()));
                    while self.targets.len() > TARGETS_KEPT {
                        self.targets.pop_front();
                    }
                }
                // The user said no to banners: none is shown another way either.
                Some(Posted::Refused) => {}
                Some(Posted::Unavailable) | None => elsewhere.push(alert),
            }
        }
        if !elsewhere.is_empty() {
            self.banners_elsewhere(&elsewhere);
        }
        // Linux: the window's button in the dock or the panel asks to be looked at too.
        #[cfg(target_os = "linux")]
        if !alerts.is_empty() {
            self.ask_attention();
        }
    }

    /// The Mac's other way: a banner of `osascript`, which shows as coming from the Script Editor.
    #[cfg(target_os = "macos")]
    fn banners_elsewhere(&self, alerts: &[&Alert]) {
        for alert in alerts {
            banner(&banner_script(alert));
        }
    }

    /// Windows: one notification each, asked of the system in one go, and the taskbar
    /// button flashes until the window is looked at.
    #[cfg(windows)]
    fn banners_elsewhere(&self, alerts: &[&Alert]) {
        self.toasts.post(alerts.iter().map(|alert| (*alert).clone()).collect());
        self.ask_attention();
    }

    /// Linux with no notification service: only the window asks for attention, which
    /// [`Self::alert`] does anyway.
    #[cfg(target_os = "linux")]
    fn banners_elsewhere(&self, _alerts: &[&Alert]) {}

    /// The window's taskbar or dock button flashes until the window is looked at.
    #[cfg(not(target_os = "macos"))]
    fn ask_attention(&self) {
        if let Some(window) = self.window.get() {
            window.send_viewport_cmd(eframe::egui::ViewportCommand::RequestUserAttention(
                eframe::egui::UserAttentionType::Informational,
            ));
        }
    }

    /// Lets the helper wake the window when a banner is clicked.
    pub fn attach(&self, ctx: &eframe::egui::Context) {
        if let Some(notifier) = &self.notifier {
            let _ = notifier.shared.wake.set(ctx.clone());
        }
        #[cfg(not(target_os = "macos"))]
        let _ = self.window.set(ctx.clone());
    }

    /// A banner was clicked since the last look: `Some(None)` when it is not known any
    /// more where it leads (only the window comes to the front), else the chat to open.
    pub fn take_clicked(&mut self) -> Option<Option<(AccountId, Jid)>> {
        let token = lock(&self.notifier.as_ref()?.shared.state).clicked.take()?;
        Some(self.targets.iter().find(|(known, _)| *known == token).map(|(_, target)| target.clone()))
    }

    #[cfg(target_os = "macos")]
    fn show_mac(&mut self, counts: &Counts) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSCellImagePosition, NSImage, NSMenu, NSMenuItem, NSStatusBar};
        use objc2_foundation::NSString;

        // AppKit is only touched from the thread that owns the window.
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let badge = (counts.chats > 0).then(|| NSString::from_str(&crate::format::badge_text(counts.chats)));
        NSApplication::sharedApplication(main).dockTile().setBadgeLabel(badge.as_deref());

        // A negative length is AppKit's "as wide as what it holds".
        let fresh = self.item.is_none();
        let item = self.item.get_or_insert_with(|| NSStatusBar::systemStatusBar().statusItemWithLength(-1.0));
        if let Some(button) = item.button(main) {
            // A picture in place of the name, which took the room of several items: the
            // system's own speech balloon with three dots, drawn in the menu bar's colour.
            let drawn = if fresh {
                let picture = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(BAR_SYMBOL),
                    Some(&NSString::from_str("ZapSpace")),
                );
                if let Some(picture) = &picture {
                    picture.setTemplate(true);
                    button.setImage(Some(picture));
                }
                picture.is_some()
            } else {
                button.image().is_some()
            };
            let title = bar_title(counts.chats, drawn);
            button.setImagePosition(match (drawn, title.is_empty()) {
                (false, _) => NSCellImagePosition::NoImage,
                (true, true) => NSCellImagePosition::ImageOnly,
                (true, false) => NSCellImagePosition::ImageLeading,
            });
            button.setTitle(&NSString::from_str(&title));
        }
        let menu = NSMenu::new(main);
        menu.setAutoenablesItems(false);
        for line in menu_lines(counts) {
            let entry = NSMenuItem::new(main);
            entry.setTitle(&NSString::from_str(&line));
            entry.setEnabled(false);
            menu.addItem(&entry);
        }
        item.setMenu(Some(&menu));
        tracing::debug!(
            chats = counts.chats,
            dock = NSApplication::sharedApplication(main).dockTile().badgeLabel().is_some(),
            bar = item.button(main).is_some(),
            lines = menu.numberOfItems(),
            "the Dock and the menu bar were brought up to date"
        );
    }
}

/// How many banners are remembered where they lead.
const TARGETS_KEPT: usize = 64;

fn lock<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What became of a banner handed to the helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Posted {
    Sent,
    /// The user does not allow ZapSpace banners.
    Refused,
    /// The helper cannot post (it is not inside a bundle, or it went away).
    Unavailable,
}

#[derive(Default)]
struct NotifierState {
    /// What the helper said of itself: `Some(true)` it posts, `Some(false)` the user said no.
    allowed: Option<bool>,
    unavailable: bool,
    /// The token of the banner clicked last, until the window takes it.
    clicked: Option<u64>,
}

#[derive(Default)]
struct NotifierShared {
    state: Mutex<NotifierState>,
    wake: OnceLock<eframe::egui::Context>,
}

/// The way to the helper: the pipe once it is there, and what was asked before that.
#[derive(Default)]
struct Orders {
    pipe: Option<std::fs::File>,
    held: Vec<String>,
    /// The helper cannot post, or went away more often than it is started again.
    gone: bool,
    /// The window is closing: the helper is let go, and not started again.
    closed: bool,
}

/// How often a helper that went away is started again.
#[derive(Default)]
struct Tries {
    /// How many times in a row it went away soon after being started.
    soon: u32,
}

impl Tries {
    /// A helper that stayed this long was working: its going away starts the count afresh.
    const WORKED: std::time::Duration = std::time::Duration::from_secs(30);
    /// How long to wait before each new start in a row.
    const WAITS: [std::time::Duration; 3] =
        [std::time::Duration::from_secs(1), std::time::Duration::from_secs(5), std::time::Duration::from_secs(30)];

    /// The helper went away after `lived`: how long to wait before starting it again, or
    /// `None` when it has gone away too many times in a row for another start to help.
    fn after(&mut self, lived: std::time::Duration) -> Option<std::time::Duration> {
        if lived >= Self::WORKED {
            self.soon = 0;
        }
        let wait = Self::WAITS.get(self.soon as usize).copied();
        self.soon += 1;
        wait
    }
}

/// How many banners wait for the helper to come up.
const HELD_MOST: usize = 16;

/// The helper and the two ends it is talked to by (on Linux, the thread that talks to the
/// desktop's notification service).
struct Notifier {
    way: Way,
    shared: Arc<NotifierShared>,
}

/// How banners reach whoever shows them.
enum Way {
    /// The Mac's helper, through its pipe.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the Mac's helper"))]
    Pipe(Arc<Mutex<Orders>>),
    /// The thread that holds the D-Bus connection.
    #[cfg(target_os = "linux")]
    Bus(std::sync::mpsc::Sender<bus::Order>),
}

impl Notifier {
    /// The helper is a little application inside this one's bundle, beside `MacOS`.
    fn helper() -> Option<PathBuf> {
        let path = std::env::current_exe().ok()?.parent()?.parent()?.join("Helpers/ZapSpace.app");
        path.join("Contents/MacOS/zapspace-notify").is_file().then_some(path)
    }

    /// Linux: the thread that talks to the desktop's notification service.
    #[cfg(target_os = "linux")]
    fn start_bus() -> Option<Self> {
        let shared = Arc::new(NotifierShared::default());
        let orders = bus::start(shared.clone())?;
        Some(Self { way: Way::Bus(orders), shared })
    }

    #[cfg(not(target_os = "linux"))]
    fn start_bus() -> Option<Self> {
        None
    }

    fn start() -> Option<Self> {
        if cfg!(target_os = "linux") {
            return Self::start_bus();
        }
        // The helper, its pipes and `open` are macOS's; Windows shows its toasts another way.
        if !cfg!(target_os = "macos") {
            return None;
        }
        let helper = Self::helper()?;
        let shared = Arc::new(NotifierShared::default());
        let orders = Arc::new(Mutex::new(Orders::default()));
        // Everything that can wait is done away from the window: starting the helper, and
        // opening each end of the pipes, which waits for the helper to open its own.
        let (heard, known) = (shared.clone(), orders.clone());
        std::thread::spawn(move || {
            let mut tries = Tries::default();
            loop {
                let begun = std::time::Instant::now();
                Self::keep(&helper, &heard, &known);
                // The window is closing, or the helper said it cannot post from where it is.
                if lock(&known).closed || lock(&heard.state).unavailable {
                    break;
                }
                // It could not be started, or went away while the window is still here: it is
                // started again, and what is asked for meanwhile waits for it. Banners going
                // the other way would show as the script runner's for the rest of the run.
                let Some(wait) = tries.after(begun.elapsed()) else {
                    tracing::warn!("the helper that posts banners keeps going away: banners go the other way");
                    break;
                };
                tracing::warn!(?wait, "the helper that posts banners went away: it is started again");
                lock(&heard.state).allowed = None;
                std::thread::sleep(wait);
            }
            lock(&heard.state).unavailable = true;
            let mut orders = lock(&known);
            orders.pipe = None;
            orders.held.clear();
            orders.gone = true;
        });
        Some(Self { way: Way::Pipe(orders), shared })
    }

    /// Starts the helper and stays with it, hearing what it says, until it goes away (or
    /// cannot be started at all).
    fn keep(helper: &std::path::Path, heard: &NotifierShared, known: &Mutex<Orders>) {
        let Some(folder) = pipes_folder() else {
            return;
        };
        let (to, from) = (folder.join("in"), folder.join("out"));
        let made = Command::new("/usr/bin/mkfifo").arg("-m").arg("600").arg(&to).arg(&from).status();
        if !made.is_ok_and(|status| status.success()) {
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        // Started by the system, as an application: started as a plain child it is refused.
        // The pipes go as plain arguments and the helper opens them itself. Handed to the
        // system as the helper's input and output (`open --stdin`), it is the system that
        // opens them, and on some versions of macOS it does so before anybody is at the
        // other end: it then waits for ever, and with it every application the user
        // tries to open, until the machine is restarted.
        let started = Command::new("/usr/bin/open")
            .args(["-n", "-g", "-a"])
            .arg(helper)
            .arg("--args")
            .arg("--pipes")
            .arg(&to)
            .arg(&from)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // The helper opens what it says first, then what it hears: the same order here.
        let said = started.is_ok_and(|status| status.success()).then(|| std::fs::File::open(&from).ok()).flatten();
        let pipe = said.as_ref().and_then(|_| std::fs::OpenOptions::new().write(true).open(&to).ok());
        let _ = std::fs::remove_dir_all(&folder);
        let (Some(said), Some(mut pipe)) = (said, pipe) else {
            return;
        };
        {
            let mut orders = lock(known);
            if orders.closed {
                return;
            }
            let held = std::mem::take(&mut orders.held);
            if !held.iter().all(|line| pipe.write_all(line.as_bytes()).is_ok()) || pipe.flush().is_err() {
                return;
            }
            orders.pipe = Some(pipe);
        }
        for line in BufReader::new(said).lines() {
            let Ok(line) = line else {
                break;
            };
            hear(heard, &line);
        }
        lock(known).pipe = None;
    }

    /// Tells the dock how many chats wait.
    #[cfg(target_os = "linux")]
    fn count(&self, chats: u32) {
        if let Way::Bus(orders) = &self.way {
            let _ = orders.send(bus::Order::Count(chats));
        }
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::infallible_destructuring_match, reason = "only Linux has a second way")
    )]
    fn post(&self, token: u64, alert: &Alert) -> Posted {
        {
            let state = lock(&self.shared.state);
            if state.unavailable {
                return Posted::Unavailable;
            }
            if state.allowed == Some(false) {
                return Posted::Refused;
            }
        }
        let orders = match &self.way {
            Way::Pipe(orders) => orders,
            #[cfg(target_os = "linux")]
            Way::Bus(orders) => {
                return if orders.send(bus::Order::Banner(token, alert.clone())).is_ok() {
                    Posted::Sent
                } else {
                    Posted::Unavailable
                };
            }
        };
        let line = banner_line(token, alert);
        let mut guard = lock(orders);
        let orders = &mut *guard;
        if orders.gone {
            return Posted::Unavailable;
        }
        match orders.pipe.as_mut() {
            Some(pipe) => {
                if pipe.write_all(line.as_bytes()).and_then(|()| pipe.flush()).is_err() {
                    // The helper went away: this banner waits for the one started in its place.
                    orders.pipe = None;
                    orders.held.push(line);
                }
            }
            // The helper is still coming up: it gets the banner when it is there.
            None if orders.held.len() < HELD_MOST => orders.held.push(line),
            None => {}
        }
        Posted::Sent
    }
}

impl Drop for Notifier {
    #[cfg_attr(not(target_os = "linux"), allow(irrefutable_let_patterns, reason = "only Linux has a second way"))]
    fn drop(&mut self) {
        // Closing its input is how the helper is told to go. The D-Bus thread goes once
        // the last sender of its orders is dropped.
        if let Way::Pipe(orders) = &self.way {
            let mut orders = lock(orders);
            orders.pipe = None;
            orders.gone = true;
            orders.closed = true;
        }
    }
}

/// A new folder for the two pipes, which only this user can enter.
#[cfg(unix)]
fn pipes_folder() -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt as _;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let folder: PathBuf = std::env::temp_dir().join(format!("zapspace-avisos-{}-{stamp}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&folder).ok()?;
    Some(folder)
}

#[cfg(not(unix))]
fn pipes_folder() -> Option<PathBuf> {
    None
}

/// One line the helper said.
fn hear(shared: &NotifierShared, line: &str) {
    let mut state = lock(&shared.state);
    match line.split_once(' ') {
        Some(("C", token)) => {
            if let Ok(token) = token.trim().parse() {
                state.clicked = Some(token);
                drop(state);
                if let Some(ctx) = shared.wake.get() {
                    ctx.request_repaint();
                }
            }
        }
        _ => match line.trim() {
            "R" => state.allowed = Some(true),
            "D" => state.allowed = Some(false),
            "U" => state.unavailable = true,
            said if said.starts_with("U ") => state.unavailable = true,
            _ => {}
        },
    }
}

/// A part of a line for the helper: nothing in it can end the part or the line.
fn part(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).take(120).collect()
}

/// The line that asks the helper for a banner.
fn banner_line(token: u64, alert: &Alert) -> String {
    format!(
        "N\u{1f}{token}\u{1f}{}\u{1f}{}\u{1f}{}\n",
        part(&alert.chat),
        part(&format!("ZapSpace · {}", alert.account)),
        part(&alert.what)
    )
}

/// The picture of ZapSpace in the menu bar, by its name among the system's symbols.
#[cfg(target_os = "macos")]
const BAR_SYMBOL: &str = "ellipsis.bubble.fill";

/// What the menu bar says beside the picture: how many chats wait, and nothing when none
/// does. Without the picture (`drawn` is false) the name stands for it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "a tray icon would say the same"))]
fn bar_title(chats: u32, drawn: bool) -> String {
    match (chats, drawn) {
        (0, true) => String::new(),
        (0, false) => "ZapSpace".to_owned(),
        (count, true) => crate::format::badge_text(count),
        (count, false) => format!("ZapSpace {}", crate::format::badge_text(count)),
    }
}

/// The lines of the menu under the menu bar item.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "a tray icon would say the same"))]
fn menu_lines(counts: &Counts) -> Vec<String> {
    if counts.accounts.is_empty() {
        return vec!["Nenhuma conversa não lida".to_owned()];
    }
    counts
        .accounts
        .iter()
        .map(|(label, chats)| match chats {
            1 => format!("{label}: 1 conversa não lida"),
            more => format!("{label}: {more} conversas não lidas"),
        })
        .collect()
}

/// A string as AppleScript wants it written. What could end the string or
/// start a new line is taken out, so that a contact's name is only ever text.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the Mac's banners; tested everywhere"))]
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars().filter(|ch| !ch.is_control()).take(120) {
        if matches!(ch, '"' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the Mac's banners; tested everywhere"))]
fn banner_script(alert: &Alert) -> String {
    format!(
        "display notification {} with title {} subtitle {}\n",
        quoted(&alert.what),
        quoted(&alert.chat),
        quoted(&format!("ZapSpace · {}", alert.account)),
    )
}

/// Hands the script to the system's runner and does not wait for it.
#[cfg(target_os = "macos")]
fn banner(script: &str) {
    let spawned = Command::new("/usr/bin/osascript")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(script.as_bytes());
    }
    // Reaped off the window's thread, so that nothing is left behind and nothing waits.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

/// Linux notifications, over the session's D-Bus: one thread holds the connection, posts
/// what the window asks for and hears which notification was clicked.
#[cfg(target_os = "linux")]
mod bus {
    use std::collections::VecDeque;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use dbus::Message;
    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::blocking::Connection;
    use dbus::channel::Sender as _;
    use dbus::message::MatchRule;

    use super::{Alert, NotifierShared, TARGETS_KEPT, hear, lock};

    /// The name of the `.desktop` file the package installs, which gives the
    /// notifications and the dock their icon and name.
    pub const DESKTOP_ID: &str = "zapspace";

    const SERVICE: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";

    pub enum Order {
        Banner(u64, Alert),
        Count(u32),
    }

    pub fn start(shared: Arc<NotifierShared>) -> Option<Sender<Order>> {
        let (orders, taken) = channel();
        std::thread::Builder::new().name("zapspace-avisos".into()).spawn(move || run(&taken, &shared)).ok()?;
        Some(orders)
    }

    fn run(orders: &Receiver<Order>, shared: &NotifierShared) {
        let Ok(bus) = Connection::new_session() else {
            hear(shared, "U");
            return;
        };
        let clicked: Arc<Mutex<Vec<u32>>> = Arc::default();
        let heard = clicked.clone();
        let rule = MatchRule::new_signal(SERVICE, "ActionInvoked");
        // Without it clicks are not heard, and banners are still shown.
        let _ = bus.add_match(rule, move |(id, action): (u32, String), _: &Connection, _: &Message| {
            if action == "default" {
                lock(&heard).push(id);
            }
            true
        });
        // The notifications posted, by the server's number for each, with the token of each.
        let mut posted: VecDeque<(u32, u64)> = VecDeque::new();
        loop {
            // Nothing can be clicked before anything is posted: until then, only wait for orders.
            let order = if posted.is_empty() {
                orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                orders.recv_timeout(Duration::from_millis(500))
            };
            match order {
                Ok(Order::Banner(token, alert)) => match notify(&bus, &alert) {
                    Ok(id) => {
                        posted.push_back((id, token));
                        while posted.len() > TARGETS_KEPT {
                            posted.pop_front();
                        }
                    }
                    Err(error) => {
                        tracing::warn!("the desktop showed no notification: {error}");
                        hear(shared, "U");
                    }
                },
                Ok(Order::Count(chats)) => {
                    if let Some(signal) = launcher(chats) {
                        let _ = bus.send(signal);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let _ = bus.process(Duration::ZERO);
            let ids = std::mem::take(&mut *lock(&clicked));
            for id in ids {
                if let Some((_, token)) = posted.iter().find(|(known, _)| *known == id) {
                    hear(shared, &format!("C {token}"));
                }
            }
        }
    }

    fn variant<T: RefArg + 'static>(value: T) -> Variant<Box<dyn RefArg>> {
        Variant(Box::new(value))
    }

    /// Posts one notification: the chat as its title, and that a message came to which
    /// number. A click on it ("default") brings the chat up.
    fn notify(bus: &Connection, alert: &Alert) -> Result<u32, dbus::Error> {
        let mut hints = PropMap::new();
        hints.insert("desktop-entry".into(), variant(DESKTOP_ID.to_owned()));
        hints.insert("category".into(), variant("im.received".to_owned()));
        let proxy = bus.with_proxy(SERVICE, PATH, Duration::from_secs(5));
        let (id,): (u32,) = proxy.method_call(
            SERVICE,
            "Notify",
            ("ZapSpace", 0_u32, DESKTOP_ID, summary(alert), body(alert), vec!["default", "Abrir"], hints, -1_i32),
        )?;
        Ok(id)
    }

    /// The signal the Ubuntu Dock reads the count beside the icon from.
    fn launcher(chats: u32) -> Option<Message> {
        let mut props = PropMap::new();
        props.insert("count".into(), variant(i64::from(chats)));
        props.insert("count-visible".into(), variant(chats > 0));
        let signal =
            Message::new_signal("/org/zapspace/ZapSpace", "com.canonical.Unity.LauncherEntry", "Update").ok()?;
        Some(signal.append2(format!("application://{DESKTOP_ID}.desktop"), props))
    }

    pub use super::linux_text::{body, summary};
}

/// What a Linux notification says. A notification server may read the body as markup,
/// so what could start a tag or an entity is written as one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only; tested everywhere"))]
mod linux_text {
    use super::{Alert, part};

    pub fn summary(alert: &Alert) -> String {
        part(&alert.chat)
    }

    pub fn body(alert: &Alert) -> String {
        let mut out = String::new();
        for ch in format!("{} · {}", part(&alert.what), part(&alert.account)).chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                other => out.push(other),
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use zapspace_model::{AccountId, Jid};

        use super::*;

        #[test]
        fn a_name_is_only_ever_text_in_the_notification() {
            let alert = Alert {
                chat: "Ana <b>\nx".into(),
                account: "Empresa & <i>Cia</i>\n".into(),
                what: "Nova mensagem".into(),
                target: (AccountId::new(), Jid::new("5511911110001@s.whatsapp.net")),
            };
            assert_eq!(summary(&alert), "Ana <b>x");
            assert_eq!(body(&alert), "Nova mensagem · Empresa &amp; &lt;i&gt;Cia&lt;/i&gt;");
        }
    }
}

/// Windows notifications ("toasts"), asked of the system's notification API through
/// PowerShell. Installed by the installer, ZapSpace has a Start menu shortcut that carries
/// the identity [`toast::APP_ID`], and the notifications show as coming from ZapSpace;
/// a copy that was only unpacked borrows PowerShell's identity, which every Windows has.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
mod toast {
    use std::sync::mpsc::{self, Receiver, Sender};

    use super::{Alert, BANNERS_AT_ONCE, part};
    use crate::powershell;

    /// The identity the installer gives the Start menu shortcut (`AppUserModelID`).
    pub const APP_ID: &str = "ASOFT.ZapSpace";
    /// Windows PowerShell's own identity.
    const POWERSHELL_ID: &str = r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

    /// How long one PowerShell may take to show its notifications.
    #[cfg(windows)]
    const LONGEST: std::time::Duration = std::time::Duration::from_secs(20);

    /// A text inside XML: what could end it or start a tag is written as an entity.
    fn xml(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                other => out.push(other),
            }
        }
        out
    }

    /// The script that shows one notification for each alert: the chat, the number it
    /// came to, and what arrived, as the Mac's banners say it.
    pub fn script(alerts: &[&Alert], app_id: &str) -> String {
        let mut out = String::from(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null\n\
             [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null\n",
        );
        out.push_str(&format!(
            "$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier({})\n",
            powershell::quoted(app_id)
        ));
        for alert in alerts {
            let body = format!(
                "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text><text>{}</text></binding></visual><audio silent=\"true\"/></toast>",
                xml(&part(&alert.chat)),
                xml(&part(&format!("ZapSpace · {}", alert.account))),
                xml(&part(&alert.what)),
            );
            out.push_str(&format!(
                "$xml = New-Object Windows.Data.Xml.Dom.XmlDocument\n\
                 $xml.LoadXml({})\n\
                 $notifier.Show([Windows.UI.Notifications.ToastNotification]::new($xml))\n",
                powershell::quoted(&body)
            ));
        }
        out
    }

    /// Whether the installer put ZapSpace's shortcut, with its identity, in the Start menu.
    #[cfg(windows)]
    fn installed() -> bool {
        std::env::var_os("APPDATA")
            .map(|folder| std::path::PathBuf::from(folder).join(r"Microsoft\Windows\Start Menu\Programs\ZapSpace.lnk"))
            .is_some_and(|shortcut| shortcut.is_file())
    }

    /// The line of notifications to show, and the thread that shows them.
    ///
    /// Each time is a PowerShell of its own, which takes a second or more of the processor
    /// and some hundred megabytes to start. Started by the window as messages arrived, it
    /// held the window until the system (and the antivirus) let it start, and a busy morning
    /// had dozens of them starting side by side, with the whole machine waiting. Here there
    /// is one at a time, away from the window; what arrives meanwhile goes together in the
    /// next, the newest few of it.
    pub struct Line(Option<Sender<Vec<Alert>>>);

    impl Line {
        /// `show` shows some notifications, and returns when that is done.
        pub fn start(show: impl Fn(&[&Alert]) + Send + 'static) -> Self {
            let (line, asked) = mpsc::channel();
            let started = std::thread::Builder::new().name("zapspace-toasts".into()).spawn(move || {
                while let Some(alerts) = next(&asked) {
                    show(&alerts.iter().collect::<Vec<_>>());
                }
            });
            Self(started.is_ok().then_some(line))
        }

        /// Asks for these, and waits for nothing.
        pub fn post(&self, alerts: Vec<Alert>) {
            if let Some(line) = &self.0 {
                let _ = line.send(alerts);
            }
        }
    }

    /// Everything asked for since the last time, the newest few of it. Waits for the first;
    /// `None` when the window is gone.
    fn next(asked: &Receiver<Vec<Alert>>) -> Option<Vec<Alert>> {
        let mut alerts = asked.recv().ok()?;
        alerts.extend(asked.try_iter().flatten());
        let old = alerts.len().saturating_sub(BANNERS_AT_ONCE);
        Some(alerts.split_off(old))
    }

    /// Shows the notifications, and waits for that: at most [`LONGEST`].
    #[cfg(windows)]
    pub fn show(alerts: &[&Alert]) {
        let id = if installed() { APP_ID } else { POWERSHELL_ID };
        let spawned = powershell::command_behind(&script(alerts, id))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = spawned else {
            tracing::warn!("PowerShell could not be started: a notification was not shown");
            return;
        };
        let started = std::time::Instant::now();
        while matches!(child.try_wait(), Ok(None)) {
            if started.elapsed() > LONGEST {
                tracing::warn!("a notification took too long to be shown: it was let go");
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[cfg(test)]
    mod tests {
        use zapspace_model::{AccountId, Jid};

        use super::*;

        fn alert(chat: &str, account: &str) -> Alert {
            Alert {
                chat: chat.into(),
                account: account.into(),
                what: "Nova mensagem".into(),
                target: (AccountId::new(), Jid::new("5511911110001@s.whatsapp.net")),
            }
        }

        #[test]
        fn a_name_is_only_ever_text_in_the_notification() {
            let tricky = alert("Ana's <b>\"grupo\"</b> & cia", "Empresa\n$(rm)");
            let one = script(&[&tricky], APP_ID);
            assert!(one.contains("CreateToastNotifier('ASOFT.ZapSpace')"));
            // The XML entities first, then the quote doubled for PowerShell.
            assert!(one.contains("<text>Ana&apos;s &lt;b&gt;&quot;grupo&quot;&lt;/b&gt; &amp; cia</text>"), "{one}");
            assert!(one.contains("<text>ZapSpace · Empresa$(rm)</text>"), "the line break is gone: {one}");
            assert_eq!(one.matches("$notifier.Show(").count(), 1);
            // The window plays the number's own sound: the system's would be a second one.
            assert!(one.contains("<audio silent=\"true\"/>"), "{one}");
            let two = script(&[&alert("A", "X"), &alert("B", "Y")], APP_ID);
            assert_eq!(two.matches("$notifier.Show(").count(), 2, "one call, two notifications");
        }

        #[test]
        fn a_flood_is_shown_one_at_a_time_and_the_window_waits_for_none() {
            let (showing, shown) = mpsc::channel();
            let (go, wait) = mpsc::channel::<()>();
            let line = Line::start(move |alerts: &[&Alert]| {
                showing.send(alerts.iter().map(|alert| alert.chat.clone()).collect::<Vec<_>>()).unwrap();
                // A PowerShell that takes its time.
                let _ = wait.recv();
            });
            let soon = std::time::Duration::from_secs(5);
            line.post(vec![alert("0", "X")]);
            assert_eq!(shown.recv_timeout(soon).unwrap(), ["0"]);
            // Asked for while the first is being shown: none is started beside it.
            for name in 1..=40 {
                line.post(vec![alert(&name.to_string(), "X")]);
            }
            assert!(shown.try_recv().is_err());
            go.send(()).unwrap();
            assert_eq!(shown.recv_timeout(soon).unwrap(), ["38", "39", "40"], "the newest, together");
            go.send(()).unwrap();
            // Nothing is left behind of the others, and the thread goes with the window.
            drop(line);
            assert!(shown.recv_timeout(soon).is_err());
        }

        #[cfg(windows)]
        #[test]
        fn the_script_parses() {
            let tricky = alert("Ana's <b>\"grupo\"</b> & cia", "Empresa");
            crate::powershell::assert_parses(&script(&[&tricky, &alert("B", "Y")], APP_ID));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_write_script() {
        let target = (AccountId::new(), Jid::new("5511911110001@s.whatsapp.net"));
        let alert = Alert {
            chat: "Ana \"a\\b\"\ndo shell script \"x\"".into(),
            account: "Empresa".into(),
            what: "Nova mensagem".into(),
            target,
        };
        let line = banner_line(7, &alert);
        assert_eq!((line.lines().count(), line.matches('\u{1f}').count()), (1, 4), "one banner, five parts");
        assert!(line.starts_with("N\u{1f}7\u{1f}Ana "));
        let script = banner_script(&alert);
        assert_eq!(script.lines().count(), 1, "one statement, whatever the name holds");
        assert!(script.contains(r#"with title "Ana \"a\\b\"do shell script \"x\"""#));
        assert!(script.contains(r#"subtitle "ZapSpace · Empresa""#));
        assert!(script.starts_with(r#"display notification "Nova mensagem""#));
        // Every quote inside a string is escaped: the script has exactly three strings.
        let bare = script.replace("\\\\", "").replace("\\\"", "");
        assert_eq!(bare.matches('"').count(), 6);
    }

    #[test]
    fn the_menu_bar_tells_how_much_waits_and_where() {
        assert_eq!(bar_title(0, true), "");
        assert_eq!(bar_title(4, true), "4");
        // Without the picture, the name is what says whose number it is.
        assert_eq!(bar_title(0, false), "ZapSpace");
        assert_eq!(bar_title(4, false), "ZapSpace 4");
        assert_eq!(menu_lines(&Counts::default()), vec!["Nenhuma conversa não lida"]);
        let counts = Counts { chats: 4, accounts: vec![("Empresa".into(), 1), ("Pessoal".into(), 3)] };
        assert_eq!(menu_lines(&counts), vec!["Empresa: 1 conversa não lida", "Pessoal: 3 conversas não lidas"]);
    }

    #[test]
    fn what_the_helper_says_is_heard() {
        let shared = NotifierShared::default();
        hear(&shared, "R");
        assert_eq!(lock(&shared.state).allowed, Some(true));
        hear(&shared, "C 12");
        hear(&shared, "C not-a-token");
        hear(&shared, "something else");
        assert_eq!(lock(&shared.state).clicked, Some(12));
        hear(&shared, "D");
        assert_eq!(lock(&shared.state).allowed, Some(false));
        hear(&shared, "U");
        assert!(lock(&shared.state).unavailable);
    }

    #[test]
    fn a_helper_that_goes_away_is_started_again_a_few_times() {
        use std::time::Duration;
        let soon = Duration::from_secs(2);
        let mut tries = Tries::default();
        assert_eq!(tries.after(soon), Some(Duration::from_secs(1)));
        assert_eq!(tries.after(soon), Some(Duration::from_secs(5)));
        assert_eq!(tries.after(soon), Some(Duration::from_secs(30)));
        // Three times in a row, each soon after its start: another start would not help.
        assert_eq!(tries.after(soon), None);

        // One that worked for a while and then went away is started again at once, every time.
        let mut tries = Tries::default();
        assert_eq!(tries.after(soon), Some(Duration::from_secs(1)));
        assert_eq!(tries.after(soon), Some(Duration::from_secs(5)));
        for _ in 0..10 {
            assert_eq!(tries.after(Duration::from_secs(3600)), Some(Duration::from_secs(1)));
        }
    }

    #[test]
    fn banners_wait_for_the_helper_and_do_not_go_the_other_way() {
        let orders = Arc::new(Mutex::new(Orders::default()));
        let notifier = Notifier { way: Way::Pipe(orders.clone()), shared: Arc::new(NotifierShared::default()) };
        let target = (AccountId::new(), Jid::new("5511911110001@s.whatsapp.net"));
        let alert = Alert { chat: "Ana".into(), account: "Empresa".into(), what: "Nova mensagem".into(), target };
        // The helper is still coming up: the banner is kept for it.
        assert_eq!(notifier.post(1, &alert), Posted::Sent);
        assert_eq!(lock(&orders).held.len(), 1);

        // The helper went away, and the pipe to it no longer takes anything (here, a file
        // that is not open for writing): the banner is kept for the one started in its place.
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("pipe");
        std::fs::write(&path, "").expect("a file");
        lock(&orders).pipe = Some(std::fs::File::open(&path).expect("read only"));
        assert_eq!(notifier.post(2, &alert), Posted::Sent);
        {
            let orders = lock(&orders);
            assert!(orders.pipe.is_none() && !orders.gone);
            assert_eq!(orders.held.len(), 2);
            assert!(orders.held[1].starts_with("N\u{1f}2\u{1f}Ana"));
        }

        // Only once starting it again was given up do banners go the other way.
        lock(&orders).gone = true;
        assert_eq!(notifier.post(3, &alert), Posted::Unavailable);
    }

    #[test]
    fn a_quiet_desk_shows_nothing() {
        let mut desk = Desk::new(true);
        desk.show(&Counts { chats: 2, accounts: vec![("Empresa".into(), 2)] });
        let target = (AccountId::new(), Jid::new("5511911110001@s.whatsapp.net"));
        desk.alert(&[Alert { chat: "Ana".into(), account: "Empresa".into(), what: "Nova mensagem".into(), target }]);
        assert_eq!(desk.shown, None);
    }
}
