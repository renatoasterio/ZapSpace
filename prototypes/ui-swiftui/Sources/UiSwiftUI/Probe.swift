// What the measurement script needs from inside the process. The same events,
// in the same format, as `ui-egui/src/probe.rs` and the monitor in its main.rs.

import AppKit
import Darwin
import Foundation

enum Scenario: String {
    /// Tabs and the chat list; no conversation open.
    case list
    /// A conversation of 5,000 messages open at its latest message.
    case chat
    /// As `chat`, then the whole conversation scrolls past once.
    case scroll
}

enum MessagesMode: String {
    /// `ScrollView` + `LazyVStack`: the usual way to write a chat in SwiftUI.
    case lazy
    /// SwiftUI's `List`, which is backed by AppKit's table view and recycles rows.
    case list
}

struct Options {
    var scenario: Scenario = .chat
    var messages: MessagesMode = .lazy
    var exitAfter: Double?
    var shot: String?
    /// Keeps the window above the others, so that it is never covered while it is measured.
    var float = false
    /// Closes the window at this second; the app keeps running, as SwiftUI apps do.
    var closeAt: Double?
    /// Where the window's top left corner goes, in points from the top left of the main display.
    var at: (x: Double, y: Double)?

    static func parse() -> Options {
        var options = Options()
        var words = CommandLine.arguments.dropFirst().makeIterator()
        while let word = words.next() {
            switch word {
            case "--scenario": options.scenario = Scenario(rawValue: words.next() ?? "") ?? .chat
            case "--messages": options.messages = MessagesMode(rawValue: words.next() ?? "") ?? .lazy
            case "--exit-after": options.exitAfter = words.next().flatMap(Double.init)
            case "--shot": options.shot = words.next()
            case "--float": options.float = true
            case "--close-at": options.closeAt = words.next().flatMap(Double.init)
            case "--at":
                let parts = (words.next() ?? "").split(separator: ",").compactMap { Double($0) }
                guard parts.count == 2 else { fatalError("--at wants X,Y") }
                options.at = (parts[0], parts[1])
            default: fatalError("unknown argument \(word)")
            }
        }
        return options
    }
}

let options = Options.parse()
/// Time zero of the scenario's timeline. Touched first thing in `App.init`.
let started = Date()

// The timeline every prototype follows, in seconds since the process started.
let scrollFrom = 2.0
let scrollTo = 8.0
let shotAt = 9.0

func log(_ json: String) {
    print(json)
    fflush(stdout)
}

enum Probe {
    /// Milliseconds since the kernel created this process.
    static func sinceProcessStart() -> Double {
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(getpid(), PROC_PIDTBSDINFO, 0, &info, size) == size else { return .nan }
        let begun = Double(info.pbi_start_tvsec) * 1e3 + Double(info.pbi_start_tvusec) / 1e3
        return Date().timeIntervalSince1970 * 1e3 - begun
    }

    /// User and system CPU time of the whole process so far, in microseconds.
    static func cpuMicros() -> (UInt64, UInt64) {
        var usage = rusage()
        getrusage(RUSAGE_SELF, &usage)
        func micros(_ time: timeval) -> UInt64 { UInt64(time.tv_sec) * 1_000_000 + UInt64(time.tv_usec) }
        return (micros(usage.ru_utime), micros(usage.ru_stime))
    }
}

enum Monitor {
    /// Prints the CPU time at fixed moments and ends the process on time, from a
    /// thread of its own so that neither depends on the window being redrawn.
    static func start() {
        Thread.detachNewThread {
            func wait(until seconds: Double) {
                let remaining = seconds - Date().timeIntervalSince(started)
                if remaining > 0 { Thread.sleep(forTimeInterval: remaining) }
            }
            for checkpoint in [2.0, 8.0, 10.0, 18.0] {
                wait(until: checkpoint)
                let (user, system) = Probe.cpuMicros()
                log(#"{"event":"cpu","t":\#(checkpoint),"user_us":\#(user),"sys_us":\#(system),"frames":-1}"#)
            }
            if let end = options.exitAfter {
                wait(until: end)
                log(#"{"event":"exit"}"#)
                exit(0)
            }
        }
        if let at = options.closeAt {
            let delay = max(0, at - Date().timeIntervalSince(started))
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { NSApp.windows.forEach { $0.close() } }
        }
        if let path = options.shot {
            let delay = max(0, shotAt - Date().timeIntervalSince(started))
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { snapshot(to: path) }
        }
    }

    /// Writes the window's contents as a PNG.
    static func snapshot(to path: String) {
        guard let view = NSApp.windows.first?.contentView,
            let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds)
        else { return }
        view.cacheDisplay(in: view.bounds, to: rep)
        if let data = rep.representation(using: .png, properties: [:]) {
            try? data.write(to: URL(fileURLWithPath: path))
        }
    }
}
