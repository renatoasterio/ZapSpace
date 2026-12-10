// The banners of ZapSpace, shown by the system under ZapSpace's own name.
//
// The window starts this helper and keeps it for as long as it runs. The system only takes
// banners from an application, never from a tool that sits loose in another's bundle (it
// answers "not allowed"), so the helper is a small application of its own, with ZapSpace's
// name and icon and no Dock icon, kept in `ZapSpace.app/Contents/Helpers/ZapSpace.app`.
// A click on a banner brings ZapSpace to the front and tells the window which banner it was.
// Clicked after ZapSpace was closed, the system starts the helper alone: it opens ZapSpace
// and goes away.
//
// In, one line each, parts separated by the unit separator (U+001F):
//     N <token> <title> <subtitle> <body>
// Out, one line each:
//     U <why>      banners cannot be posted from here (not an application)
//     R            ready (the user allows banners)
//     D            the user does not allow banners
//     C <token>    the banner with this token was clicked
//
// A banner says who wrote and to which number, never what was written.

import AppKit
import Foundation
import UserNotifications

let outLock = NSLock()

/// The two pipes the window talks through, when it is the window that started this helper
/// (and not the system, for a click): `--pipes <heard from the window> <said to the window>`.
/// They come as plain arguments and are opened here. As the standard input and output that
/// `open --stdin --stdout` gives, it would be the system that opens them, and an open of a
/// pipe waits for the other end: some versions of macOS then stop starting applications.
let pipes: (heard: String, said: String)? = {
    let args = CommandLine.arguments
    guard let at = args.firstIndex(of: "--pipes"), at + 2 < args.count else {
        return nil
    }
    return (args[at + 1], args[at + 2])
}()

/// Started by the window (which talks through a pipe), not by the system for a click.
let piped = pipes != nil

/// Where the window is told things, once it is open; what was said before waits in `unsaid`.
var out: FileHandle?
var unsaid: [String] = []

func say(_ line: String) {
    outLock.lock()
    defer { outLock.unlock() }
    guard let out = out else {
        if piped && unsaid.count < 64 {
            unsaid.append(line)
        }
        return
    }
    out.write((line + "\n").data(using: .utf8)!)
}

/// Opens the pipe the window listens to, which waits for the window to open its end, and
/// says what was held until then. Never on the main thread.
func connect() {
    guard let pipes = pipes, let handle = FileHandle(forWritingAtPath: pipes.said) else {
        exit(0)
    }
    outLock.lock()
    out = handle
    for line in unsaid {
        handle.write((line + "\n").data(using: .utf8)!)
    }
    unsaid.removeAll()
    outLock.unlock()
}

guard Bundle.main.bundleIdentifier != nil else {
    if piped {
        connect()
        say("U no-bundle")
    }
    exit(0)
}

/// Brings ZapSpace itself, three folders up, to the front (and opens it when it is closed).
func front() {
    let outer = Bundle.main.bundleURL.deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent()
    guard outer.pathExtension == "app" else {
        return
    }
    NSWorkspace.shared.openApplication(at: outer, configuration: NSWorkspace.OpenConfiguration(), completionHandler: nil)
}

final class Clicks: NSObject, UNUserNotificationCenterDelegate {
    func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler done: @escaping () -> Void
    ) {
        if response.actionIdentifier == UNNotificationDefaultActionIdentifier {
            clicked(response.notification.request.content.userInfo["token"] as? String)
        }
        done()
    }

    // Shown even while ZapSpace is in front: the window decides what deserves a banner.
    func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        if #available(macOS 11.0, *) {
            done([.banner, .list])
        } else {
            done([.alert])
        }
    }
}

/// The same, for the older way of posting banners (see `Way`).
final class OldClicks: NSObject, NSUserNotificationCenterDelegate {
    func userNotificationCenter(_ center: NSUserNotificationCenter, didActivate notification: NSUserNotification) {
        clicked(notification.userInfo?["token"] as? String)
        center.removeDeliveredNotification(notification)
    }

    func userNotificationCenter(_ center: NSUserNotificationCenter, shouldPresent notification: NSUserNotification) -> Bool {
        true
    }
}

/// A banner was clicked: the window is told which, and ZapSpace comes to the front.
func clicked(_ token: String?) {
    if let token = token {
        say("C " + token)
    }
    front()
    if !piped {
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { exit(0) }
    }
}

struct Banner {
    let token: String
    let title: String
    let subtitle: String
    let body: String
}

/// How banners are posted. The system's current way refuses an application that is not
/// signed by a registered developer ("not allowed", which is what a ZapSpace built at home
/// gets); the older way takes it, and is used then.
enum Way {
    case current
    case older
}

let center = UNUserNotificationCenter.current()
let clicks = Clicks()
center.delegate = clicks
let oldClicks = OldClicks()
NSUserNotificationCenter.default.delegate = oldClicks

/// Banners asked for before it was known how, and whether, they can be posted.
let waiting = DispatchQueue(label: "zapspace.notify")
var way: Way?
var allowed: Bool?
var held: [Banner] = []

func show(_ banner: Banner) {
    switch way {
    case .some(.current):
        let content = UNMutableNotificationContent()
        content.title = banner.title
        content.subtitle = banner.subtitle
        content.body = banner.body
        content.userInfo = ["token": banner.token]
        let request = UNNotificationRequest(identifier: "zapspace-" + banner.token, content: content, trigger: nil)
        center.add(request, withCompletionHandler: nil)
    case .some(.older):
        DispatchQueue.main.async {
            let old = NSUserNotification()
            old.identifier = "zapspace-" + banner.token
            old.title = banner.title
            old.subtitle = banner.subtitle
            old.informativeText = banner.body
            old.userInfo = ["token": banner.token]
            NSUserNotificationCenter.default.deliver(old)
        }
    case .none:
        break
    }
}

center.requestAuthorization(options: [.alert]) { granted, error in
    waiting.async {
        if error != nil {
            // Refused by the system, not by the user: the older way has no question to ask.
            way = .older
            allowed = true
        } else {
            way = .current
            allowed = granted
        }
        say(allowed == true ? "R" : "D")
        if allowed == true {
            held.forEach(show)
        }
        held.removeAll()
    }
}

func post(_ parts: [Substring]) {
    guard parts.count == 5, parts[0] == "N" else {
        return
    }
    let banner = Banner(
        token: String(parts[1]), title: String(parts[2]), subtitle: String(parts[3]), body: String(parts[4]))
    waiting.async {
        switch allowed {
        case .some(true): show(banner)
        case .some(false): break
        case .none: if held.count < 16 { held.append(banner) }
        }
    }
}

if piped {
    Thread.detachNewThread {
        // What is said first, then what is heard: the window opens its ends in this order.
        connect()
        guard freopen(pipes!.heard, "r", stdin) != nil else {
            exit(0)
        }
        while let line = readLine(strippingNewline: true) {
            post(line.split(separator: "\u{1f}", omittingEmptySubsequences: false))
        }
        // The window went away.
        exit(0)
    }
} else {
    // Started by the system for a click on a banner, after ZapSpace was closed: open it.
    front()
    DispatchQueue.main.asyncAfter(deadline: .now() + 3) { exit(0) }
}

// An application the system knows of, so that a click comes to this very process.
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.run()
