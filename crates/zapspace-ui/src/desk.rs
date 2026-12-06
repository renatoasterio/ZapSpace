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
//!   here as the chat to open. Run from a build folder there is no such helper, and the
//!   banner is asked of the system through `osascript` instead, where it shows as coming
//!   from the script runner. Either way the text goes through a pipe, never on the
//!   command line, where any process of the machine could read it.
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
    /// The window, to make its taskbar button flash when a message arrives.
    #[cfg(windows)]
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
    }

    /// The Mac's other way: a banner of `osascript`, which shows as coming from the Script Editor.
    #[cfg(not(windows))]
    fn banners_elsewhere(&self, alerts: &[&Alert]) {
        for alert in alerts {
            banner(&banner_script(alert));
        }
    }

    /// Windows: one notification each, asked of the system in one go, and the taskbar
    /// button flashes until the window is looked at.
    #[cfg(windows)]
    fn banners_elsewhere(&self, alerts: &[&Alert]) {
        toast::show(alerts);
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
        #[cfg(windows)]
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
        use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem, NSStatusBar};
        use objc2_foundation::NSString;

        // AppKit is only touched from the thread that owns the window.
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let badge = (counts.chats > 0).then(|| NSString::from_str(&crate::format::badge_text(counts.chats)));
        NSApplication::sharedApplication(main).dockTile().setBadgeLabel(badge.as_deref());

        // A negative length is AppKit's "as wide as what it holds".
        let item = self.item.get_or_insert_with(|| NSStatusBar::systemStatusBar().statusItemWithLength(-1.0));
        if let Some(button) = item.button(main) {
            button.setTitle(&NSString::from_str(&bar_title(counts.chats)));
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
    /// The helper could not be started, or went away.
    gone: bool,
}

/// How many banners wait for the helper to come up.
const HELD_MOST: usize = 16;

/// The helper and the two ends it is talked to by.
struct Notifier {
    orders: Arc<Mutex<Orders>>,
    shared: Arc<NotifierShared>,
}

impl Notifier {
    /// The helper is a little application inside this one's bundle, beside `MacOS`.
    fn helper() -> Option<PathBuf> {
        let path = std::env::current_exe().ok()?.parent()?.parent()?.join("Helpers/ZapSpace.app");
        path.join("Contents/MacOS/zapspace-notify").is_file().then_some(path)
    }

    fn start() -> Option<Self> {
        // The helper, its pipes and `open` are macOS's; elsewhere banners are not there yet.
        if !cfg!(target_os = "macos") {
            return None;
        }
        let helper = Self::helper()?;
        let folder = pipes_folder()?;
        let (to, from) = (folder.join("in"), folder.join("out"));
        let made = Command::new("/usr/bin/mkfifo").arg("-m").arg("600").arg(&to).arg(&from).status();
        if !made.is_ok_and(|status| status.success()) {
            let _ = std::fs::remove_dir_all(&folder);
            return None;
        }
        // Started by the system, as an application: started as a plain child it is refused.
        let started = Command::new("/usr/bin/open")
            .args(["-n", "-g", "-a"])
            .arg(&helper)
            .arg("--stdin")
            .arg(&to)
            .arg("--stdout")
            .arg(&from)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !started.is_ok_and(|status| status.success()) {
            let _ = std::fs::remove_dir_all(&folder);
            return None;
        }
        let shared = Arc::new(NotifierShared::default());
        let orders = Arc::new(Mutex::new(Orders::default()));
        // Each end opens when the helper opens its own: waited for away from the window.
        let (heard, known, there) = (shared.clone(), orders.clone(), folder.clone());
        std::thread::spawn(move || {
            if let Ok(said) = std::fs::File::open(&from) {
                let _ = std::fs::remove_file(&from);
                let _ = std::fs::remove_dir(&there);
                for line in BufReader::new(said).lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    hear(&heard, &line);
                }
            }
            // It went away: banners go the other way from now on.
            lock(&heard.state).unavailable = true;
            lock(&known).gone = true;
        });
        let (known, there) = (orders.clone(), folder);
        std::thread::spawn(move || {
            let pipe = std::fs::OpenOptions::new().write(true).open(&to);
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::remove_dir(&there);
            let mut orders = lock(&known);
            match pipe {
                Ok(mut pipe) => {
                    let held = std::mem::take(&mut orders.held);
                    if held.iter().all(|line| pipe.write_all(line.as_bytes()).is_ok()) && pipe.flush().is_ok() {
                        orders.pipe = Some(pipe);
                    } else {
                        orders.gone = true;
                    }
                }
                Err(_) => orders.gone = true,
            }
        });
        Some(Self { orders, shared })
    }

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
        let line = banner_line(token, alert);
        let mut guard = lock(&self.orders);
        let orders = &mut *guard;
        if orders.gone {
            return Posted::Unavailable;
        }
        match orders.pipe.as_mut() {
            Some(pipe) => {
                if pipe.write_all(line.as_bytes()).and_then(|()| pipe.flush()).is_err() {
                    orders.pipe = None;
                    orders.gone = true;
                    return Posted::Unavailable;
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
    fn drop(&mut self) {
        // Closing its input is how the helper is told to go.
        let mut orders = lock(&self.orders);
        orders.pipe = None;
        orders.gone = true;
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
        "N\u{1f}{token}\u{1f}{}\u{1f}{}\u{1f}Nova mensagem\n",
        part(&alert.chat),
        part(&format!("ZapSpace · {}", alert.account))
    )
}

/// What the menu bar says: the name, and how many chats wait.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the Windows tray will say the same"))]
fn bar_title(chats: u32) -> String {
    match chats {
        0 => "ZapSpace".to_owned(),
        count => format!("ZapSpace {}", crate::format::badge_text(count)),
    }
}

/// The lines of the menu under the menu bar item.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "the Windows tray will say the same"))]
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
#[cfg_attr(windows, allow(dead_code, reason = "the Mac's banners; tested everywhere"))]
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

#[cfg_attr(windows, allow(dead_code, reason = "the Mac's banners; tested everywhere"))]
fn banner_script(alert: &Alert) -> String {
    format!(
        "display notification {} with title {} subtitle {}\n",
        quoted("Nova mensagem"),
        quoted(&alert.chat),
        quoted(&format!("ZapSpace · {}", alert.account)),
    )
}

/// Hands the script to the system's runner and does not wait for it.
#[cfg(not(windows))]
fn banner(script: &str) {
    if !cfg!(target_os = "macos") {
        return;
    }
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

/// Windows notifications ("toasts"), asked of the system's notification API through
/// PowerShell. Installed by the installer, ZapSpace has a Start menu shortcut that carries
/// the identity [`toast::APP_ID`], and the notifications show as coming from ZapSpace;
/// a copy that was only unpacked borrows PowerShell's identity, which every Windows has.
#[cfg_attr(not(windows), allow(dead_code, reason = "Windows only; tested everywhere"))]
mod toast {
    use super::{Alert, part};
    use crate::powershell;

    /// The identity the installer gives the Start menu shortcut (`AppUserModelID`).
    pub const APP_ID: &str = "ASOFT.ZapSpace";
    /// Windows PowerShell's own identity.
    const POWERSHELL_ID: &str = r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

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
    /// came to, and "Nova mensagem", as the Mac's banners say it.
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
                "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text><text>Nova mensagem</text></binding></visual><audio silent=\"true\"/></toast>",
                xml(&part(&alert.chat)),
                xml(&part(&format!("ZapSpace · {}", alert.account))),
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

    /// Shows the notifications and does not wait for them.
    #[cfg(windows)]
    pub fn show(alerts: &[&Alert]) {
        let id = if installed() { APP_ID } else { POWERSHELL_ID };
        let spawned = powershell::command(&script(alerts, id), false)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if let Ok(mut child) = spawned {
            // Reaped off the window's thread, so that nothing is left behind and nothing waits.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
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
        let alert = Alert { chat: "Ana \"a\\b\"\ndo shell script \"x\"".into(), account: "Empresa".into(), target };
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
        assert_eq!(bar_title(0), "ZapSpace");
        assert_eq!(bar_title(4), "ZapSpace 4");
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
    fn a_quiet_desk_shows_nothing() {
        let mut desk = Desk::new(true);
        desk.show(&Counts { chats: 2, accounts: vec![("Empresa".into(), 2)] });
        let target = (AccountId::new(), Jid::new("5511911110001@s.whatsapp.net"));
        desk.alert(&[Alert { chat: "Ana".into(), account: "Empresa".into(), target }]);
        assert_eq!(desk.shown, None);
    }
}
