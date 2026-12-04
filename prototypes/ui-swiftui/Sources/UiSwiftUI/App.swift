// A throwaway SwiftUI window with ZapSpace's minimal screen, built only to be
// measured. See ../../../README.md for the screen, the scenarios and how the
// numbers are taken.

import AppKit
import SwiftUI

@main
struct ProtoApp: App {
    @NSApplicationDelegateAdaptor(Delegate.self) private var delegate

    init() {
        _ = started
        log(#"{"event":"start","toolkit":"swiftui","scenario":"\#(options.scenario.rawValue)","pid":\#(getpid())}"#)
    }

    var body: some Scene {
        WindowGroup("ZapSpace: protótipo SwiftUI") {
            RootView()
        }
        .defaultSize(width: 1100, height: 720)
    }
}

final class Delegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
        Monitor.start()
    }

    /// A chat app keeps running after its window is closed, to go on receiving messages.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
}

struct RootView: View {
    @State private var account = 0
    @State private var chats = makeChats(account: 0)
    @State private var selected: Int?
    @State private var messages: [Message] = []
    @State private var search = ""
    @State private var composer = ""

    var body: some View {
        VStack(spacing: 0) {
            TabsBar(selected: account) { switchTo($0) }
                .frame(height: 54)
            Divider()
            HStack(spacing: 0) {
                VStack(spacing: 0) {
                    TextField("Pesquisar ou começar uma nova conversa", text: $search)
                        .textFieldStyle(.roundedBorder)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 8)
                    List(chats, selection: $selected) { chat in
                        ChatRow(chat: chat)
                            .listRowInsets(EdgeInsets())
                    }
                    .listStyle(.plain)
                }
                .frame(width: 340)
                Divider()
                ConversationPane(chat: selected.map { chats[$0] }, messages: messages, composer: $composer)
            }
        }
        .frame(minWidth: 900, minHeight: 560)
        .onAppear {
            log(#"{"event":"first_frame","ms":\#(String(format: "%.1f", Probe.sinceProcessStart()))}"#)
            if options.scenario != .list { selected = 0 }
            if options.float || options.at != nil {
                DispatchQueue.main.async {
                    for window in NSApp.windows {
                        if options.float {
                            window.level = .floating
                            window.orderFrontRegardless()
                        }
                        if let at = options.at, let main = NSScreen.screens.first {
                            // AppKit counts y upwards from the bottom of the main display.
                            window.setFrameTopLeftPoint(NSPoint(x: at.x, y: main.frame.maxY - at.y))
                        }
                    }
                }
            }
        }
        .onChange(of: selected) { _, chat in open(chat) }
    }

    private func switchTo(_ index: Int) {
        guard index != account else { return }
        account = index
        chats = makeChats(account: index)
        selected = nil
        messages = []
    }

    private func open(_ chat: Int?) {
        guard let chat else {
            messages = []
            return
        }
        messages = makeConversation(account: account, chat: chat, count: messagesPerChat)
        log(#"{"event":"opened","messages":\#(messages.count),"checksum":"\#(String(format: "%016llx", checksum(messages)))"}"#)
    }
}

struct TabsBar: View {
    let selected: Int
    let onSelect: (Int) -> Void

    var body: some View {
        HStack(spacing: 8) {
            ForEach(accounts.indices, id: \.self) { index in
                let account = accounts[index]
                HStack(spacing: 8) {
                    Circle().fill(account.color).frame(width: 12, height: 12)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(account.label).font(.system(size: 14, weight: .semibold))
                        Text(account.phone).font(.system(size: 11)).foregroundStyle(.secondary)
                    }
                    Spacer(minLength: 0)
                    if account.unread > 0 {
                        Badge(count: account.unread)
                    }
                }
                .padding(.horizontal, 12)
                .frame(width: 220, height: 42)
                .background(
                    RoundedRectangle(cornerRadius: 8)
                        .fill(selected == index ? Color.accentColor.opacity(0.28) : Color.clear)
                )
                .contentShape(Rectangle())
                .onTapGesture { onSelect(index) }
            }
            Spacer()
        }
        .padding(.horizontal, 8)
    }
}

struct Badge: View {
    let count: Int

    var body: some View {
        Text("\(count)")
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(.black)
            .frame(minWidth: 20, minHeight: 20)
            .background(Circle().fill(rgb(0x25, 0xD3, 0x66)))
    }
}

struct Avatar: View {
    let initials: String
    let color: Color
    let size: CGFloat

    var body: some View {
        ZStack {
            Circle().fill(color)
            Text(initials).font(.system(size: size * 0.35, weight: .semibold)).foregroundStyle(.white)
        }
        .frame(width: size, height: size)
    }
}

struct ChatRow: View {
    let chat: Chat

    var body: some View {
        HStack(spacing: 12) {
            Avatar(initials: chat.initials, color: chat.color, size: 40)
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(chat.name).font(.system(size: 15, weight: .semibold)).lineLimit(1)
                    Spacer(minLength: 4)
                    Text(chat.time).font(.system(size: 11)).foregroundStyle(.secondary)
                }
                HStack {
                    Text(chat.preview).font(.system(size: 13)).foregroundStyle(.secondary).lineLimit(1)
                    Spacer(minLength: 4)
                    if chat.unread > 0 {
                        Badge(count: chat.unread)
                    }
                }
            }
        }
        .padding(.horizontal, 12)
        .frame(height: 64)
    }
}

struct ConversationPane: View {
    let chat: Chat?
    let messages: [Message]
    @Binding var composer: String

    var body: some View {
        if let chat {
            VStack(spacing: 0) {
                HStack(spacing: 10) {
                    Avatar(initials: chat.initials, color: chat.color, size: 36)
                    VStack(alignment: .leading, spacing: 0) {
                        Text(chat.name).font(.headline)
                        Text("online").font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer()
                }
                .padding(10)
                Divider()
                MessagesView(messages: messages)
                Divider()
                HStack {
                    TextField("Digite uma mensagem", text: $composer).textFieldStyle(.roundedBorder)
                    Button("Enviar") { composer = "" }
                }
                .padding(10)
                .frame(height: 52)
            }
        } else {
            Text("Selecione uma conversa")
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

struct MessagesView: View {
    let messages: [Message]

    var body: some View {
        GeometryReader { geometry in
            let bubbleMax = min(max(geometry.size.width * 0.62, 220), 640)
            ScrollViewReader { proxy in
                Group {
                    switch options.messages {
                    case .lazy:
                        ScrollView {
                            LazyVStack(spacing: 0) {
                                ForEach(messages) { message in
                                    MessageRow(message: message, bubbleMax: bubbleMax).id(message.id)
                                }
                            }
                            .padding(.vertical, 8)
                        }
                        .defaultScrollAnchor(.bottom)
                    case .list:
                        List(messages) { message in
                            MessageRow(message: message, bubbleMax: bubbleMax)
                                .listRowInsets(EdgeInsets())
                                .listRowSeparator(.hidden)
                        }
                        .listStyle(.plain)
                    }
                }
                .task(id: messages.count) { await drive(proxy) }
            }
        }
    }

    /// The scenario's own scrolling: the whole conversation passes by once.
    @MainActor
    private func drive(_ proxy: ScrollViewProxy) async {
        guard let last = messages.last else { return }
        if options.messages == .list { proxy.scrollTo(last.id, anchor: .bottom) }
        guard options.scenario == .scroll else { return }
        let wait = scrollFrom - Date().timeIntervalSince(started)
        if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
        let began = Date()
        while true {
            let progress = min(1, Date().timeIntervalSince(began) / (scrollTo - scrollFrom))
            proxy.scrollTo(messages[Int(progress * Double(messages.count - 1))].id, anchor: .top)
            if progress >= 1 { break }
            try? await Task.sleep(for: .milliseconds(16))
        }
        proxy.scrollTo(last.id, anchor: .bottom)
    }
}

struct MessageRow: View {
    let message: Message
    let bubbleMax: CGFloat
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(spacing: 0) {
            if let day = message.day {
                Text("Dia \(day)")
                    .font(.system(size: 10.5))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                    .background(Capsule().fill(.quaternary))
                    .frame(maxWidth: .infinity)
                    .frame(height: 30)
            }
            HStack(spacing: 0) {
                if message.mine { Spacer(minLength: 0) }
                VStack(alignment: .trailing, spacing: 2) {
                    Text(message.text).font(.system(size: 14)).frame(maxWidth: .infinity, alignment: .leading)
                    Text(message.mine ? "\(message.time)  ✓✓" : message.time)
                        .font(.system(size: 10.5))
                        .foregroundStyle(.secondary)
                }
                .padding(.horizontal, 12)
                .padding(.top, 8)
                .padding(.bottom, 6)
                .background(RoundedRectangle(cornerRadius: 10).fill(fill))
                .frame(maxWidth: bubbleMax, alignment: message.mine ? .trailing : .leading)
                if !message.mine { Spacer(minLength: 0) }
            }
            .padding(.horizontal, 12)
            .padding(.bottom, 6)
        }
    }

    private var fill: Color {
        switch (scheme, message.mine) {
        case (.dark, true): return rgb(0x00, 0x5C, 0x4B)
        case (.dark, false): return rgb(0x2A, 0x39, 0x42)
        case (_, true): return rgb(0xD9, 0xFD, 0xD3)
        case (_, false): return .white
        }
    }
}
