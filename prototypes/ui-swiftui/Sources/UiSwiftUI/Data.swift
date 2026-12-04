// Pretend accounts, chats and messages.
//
// A line-by-line port of `ui-egui/src/data.rs`: same generator, same order of
// random numbers, so both programs show the same conversation. Both print a
// checksum of what they opened, and the measurement script refuses to compare
// two programs whose checksums differ.
//
// Text is cut and indexed by Unicode scalars (what Rust's `char` is), never by
// Swift's `Character`, which would group an emoji sequence into one.

import Foundation
import SwiftUI

struct Account {
    let label: String
    let phone: String
    let color: Color
    let unread: Int
}

let accounts: [Account] = [
    Account(label: "Empresa", phone: "+55 11 90000-0001", color: rgb(0x3B, 0x82, 0xF6), unread: 3),
    Account(label: "Cliente", phone: "+55 11 90000-0002", color: rgb(0x22, 0xC5, 0x5E), unread: 0),
    Account(label: "Pessoal", phone: "+55 11 90000-0003", color: rgb(0xF9, 0x73, 0x16), unread: 12),
]

let chatsPerAccount = 150
let messagesPerChat = 5_000

func rgb(_ r: Int, _ g: Int, _ b: Int) -> Color {
    Color(red: Double(r) / 255, green: Double(g) / 255, blue: Double(b) / 255)
}

private let avatars: [Color] = [
    rgb(0xEF, 0x44, 0x44), rgb(0xF5, 0x9E, 0x0B), rgb(0x10, 0xB9, 0x81), rgb(0x06, 0xB6, 0xD4),
    rgb(0x63, 0x66, 0xF1), rgb(0xA8, 0x55, 0xF7), rgb(0xEC, 0x48, 0x99), rgb(0x64, 0x74, 0x8B),
]

private let firstNames = [
    "Ana", "Bruno", "Carla", "Diego", "Elisa", "Fábio", "Giovana", "Henrique", "Isabela", "João", "Karina", "Lucas",
    "Marina", "Nelson", "Olívia", "Paulo",
]
private let lastNames = [
    "Souza", "Lima", "Dias", "Alves", "Costa", "Rocha", "Pinto", "Melo", "Nunes", "Freitas", "Barros", "Moraes", "Ramos",
    "Teixeira", "Cardoso", "Vieira",
]

private let words = [
    "olá", "bom", "dia", "tudo", "bem", "com", "você", "obrigado", "por", "favor", "reunião", "amanhã", "proposta",
    "contrato", "pagamento", "nota", "fiscal", "cliente", "projeto", "entrega", "prazo", "urgente", "confirmado",
    "combinado", "ótimo", "perfeito", "segue", "anexo", "documento", "valor", "orçamento", "semana", "hoje", "ontem",
    "tarde", "manhã", "horário", "enviar", "receber", "verificar", "ajuda", "problema", "solução", "sistema", "acesso",
    "senha", "conta", "atendimento", "retorno", "fechado", "aprovado", "ainda", "não", "sim", "talvez", "depois",
    "agora", "rápido", "calma", "coração", "ação", "emoção", "São Paulo",
]

private let emoji = ["😀", "❤️", "👍", "🙏", "😂", "🎉", "🇧🇷", "👨‍👩‍👧"]

/// xorshift32: tiny, and trivial to reproduce exactly.
struct Rng {
    private var state: UInt32

    init(seed: UInt32) {
        state = seed == 0 ? 0x9E37_79B9 : seed
    }

    mutating func next() -> UInt32 {
        var x = state
        x ^= x << 13
        x ^= x >> 17
        x ^= x << 5
        state = x
        return x
    }
}

struct Chat: Identifiable {
    let id: Int
    let name: String
    let initials: String
    let preview: String
    let time: String
    let unread: Int
    let color: Color
}

struct Message: Identifiable {
    let id: Int
    let text: String
    let mine: Bool
    let time: String
    /// Set on the first message of a pretend day.
    let day: Int?
}

private func capitalizeFirst(_ word: String) -> String {
    var scalars = word.unicodeScalars
    guard let first = scalars.first else { return word }
    scalars.removeFirst()
    return String(first).uppercased() + String(scalars)
}

/// A sentence of a few words, sometimes ending in an emoji.
private func sentence(_ rng: inout Rng) -> String {
    let kind = rng.next() % 100
    let low: UInt32
    let high: UInt32
    if kind < 70 {
        (low, high) = (3, 10)
    } else if kind < 95 {
        (low, high) = (11, 30)
    } else {
        (low, high) = (31, 90)
    }
    let count = low + rng.next() % (high - low + 1)
    var text = ""
    for index in 0..<count {
        let word = words[Int(rng.next() % UInt32(words.count))]
        if index == 0 {
            text += capitalizeFirst(word)
        } else {
            text += " " + word
        }
    }
    switch rng.next() % 10 {
    case 0...5: text += "."
    case 6: text += "?"
    default: break
    }
    if rng.next() % 100 < 3 {
        text += " " + emoji[Int(rng.next() % UInt32(emoji.count))]
    }
    return text
}

/// At most `max` scalars, with an ellipsis if anything was cut.
private func truncate(_ text: String, _ max: Int) -> String {
    let scalars = text.unicodeScalars
    if scalars.count <= max { return text }
    var cut = String.UnicodeScalarView()
    cut.append(contentsOf: scalars.prefix(max))
    return String(cut) + "…"
}

private func clock(_ minutes: Int) -> String {
    let wrapped = minutes % 1440
    return String(format: "%02d:%02d", wrapped / 60, wrapped % 60)
}

func makeChats(account: Int) -> [Chat] {
    (0..<chatsPerAccount).map { chat in
        let first = firstNames[(chat + account) % 16]
        let last = lastNames[(chat * 7 + account * 3) % 16]
        var rng = Rng(seed: 0xA5A5_1234 ^ UInt32(account * 31 + chat + 1))
        return Chat(
            id: chat,
            name: "\(first) \(last)",
            initials: String(first.unicodeScalars.first!) + String(last.unicodeScalars.first!),
            preview: truncate(sentence(&rng), 80),
            time: clock(chat * 11 + account * 5),
            unread: chat % 5 == 0 ? chat % 7 + 1 : 0,
            color: avatars[(chat + account) % avatars.count]
        )
    }
}

func makeConversation(account: Int, chat: Int, count: Int) -> [Message] {
    var rng = Rng(seed: 0x9E37_79B9 ^ UInt32((account + 1) * 7919 + chat * 104_729 + 1))
    var messages: [Message] = []
    messages.reserveCapacity(count)
    for index in 0..<count {
        let mine = rng.next() % 100 < 35
        let text = sentence(&rng)
        messages.append(
            Message(
                id: index,
                text: text,
                mine: mine,
                time: clock(480 + index * 7 + chat),
                day: index % 40 == 0 ? index / 40 + 1 : nil
            ))
    }
    return messages
}

/// FNV-1a over every message text and direction.
func checksum(_ messages: [Message]) -> UInt64 {
    var hash: UInt64 = 0xcbf2_9ce4_8422_2325
    let prime: UInt64 = 0x0000_0100_0000_01b3
    for message in messages {
        for byte in message.text.utf8 {
            hash ^= UInt64(byte)
            hash = hash &* prime
        }
        hash ^= message.mine ? 1 : 0
        hash = hash &* prime
    }
    return hash
}
