//! Pretend accounts, chats and messages.
//!
//! Generated, not stored, and byte for byte the same as the SwiftUI prototype's
//! (`ui-swiftui/Sources/UiSwiftUI/Data.swift`): both print a checksum of the
//! open conversation at start-up, and the measurement script refuses to compare
//! two programs whose checksums differ.

pub struct Account {
    pub label: &'static str,
    pub phone: &'static str,
    pub color: [u8; 3],
    pub unread: u32,
}

pub const ACCOUNTS: [Account; 3] = [
    Account { label: "Empresa", phone: "+55 11 90000-0001", color: [0x3B, 0x82, 0xF6], unread: 3 },
    Account { label: "Cliente", phone: "+55 11 90000-0002", color: [0x22, 0xC5, 0x5E], unread: 0 },
    Account { label: "Pessoal", phone: "+55 11 90000-0003", color: [0xF9, 0x73, 0x16], unread: 12 },
];

pub const CHATS_PER_ACCOUNT: usize = 150;
pub const MESSAGES_PER_CHAT: usize = 5_000;

const AVATARS: [[u8; 3]; 8] = [
    [0xEF, 0x44, 0x44],
    [0xF5, 0x9E, 0x0B],
    [0x10, 0xB9, 0x81],
    [0x06, 0xB6, 0xD4],
    [0x63, 0x66, 0xF1],
    [0xA8, 0x55, 0xF7],
    [0xEC, 0x48, 0x99],
    [0x64, 0x74, 0x8B],
];

const FIRST: [&str; 16] = [
    "Ana", "Bruno", "Carla", "Diego", "Elisa", "Fábio", "Giovana", "Henrique", "Isabela", "João", "Karina", "Lucas",
    "Marina", "Nelson", "Olívia", "Paulo",
];
const LAST: [&str; 16] = [
    "Souza", "Lima", "Dias", "Alves", "Costa", "Rocha", "Pinto", "Melo", "Nunes", "Freitas", "Barros", "Moraes",
    "Ramos", "Teixeira", "Cardoso", "Vieira",
];

const WORDS: &[&str] = &[
    "olá",
    "bom",
    "dia",
    "tudo",
    "bem",
    "com",
    "você",
    "obrigado",
    "por",
    "favor",
    "reunião",
    "amanhã",
    "proposta",
    "contrato",
    "pagamento",
    "nota",
    "fiscal",
    "cliente",
    "projeto",
    "entrega",
    "prazo",
    "urgente",
    "confirmado",
    "combinado",
    "ótimo",
    "perfeito",
    "segue",
    "anexo",
    "documento",
    "valor",
    "orçamento",
    "semana",
    "hoje",
    "ontem",
    "tarde",
    "manhã",
    "horário",
    "enviar",
    "receber",
    "verificar",
    "ajuda",
    "problema",
    "solução",
    "sistema",
    "acesso",
    "senha",
    "conta",
    "atendimento",
    "retorno",
    "fechado",
    "aprovado",
    "ainda",
    "não",
    "sim",
    "talvez",
    "depois",
    "agora",
    "rápido",
    "calma",
    "coração",
    "ação",
    "emoção",
    "São Paulo",
];

const EMOJI: [&str; 8] = ["😀", "❤️", "👍", "🙏", "😂", "🎉", "🇧🇷", "👨‍👩‍👧"];

/// xorshift32: tiny, and trivial to reproduce exactly in Swift.
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    pub fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}

pub struct Chat {
    pub name: String,
    pub initials: String,
    pub preview: String,
    pub time: String,
    pub unread: u32,
    pub color: [u8; 3],
}

pub struct Message {
    pub text: String,
    pub mine: bool,
    pub time: String,
    /// Set on the first message of a pretend day.
    pub day: Option<usize>,
}

/// A sentence of a few words, sometimes ending in an emoji.
fn sentence(rng: &mut Rng) -> String {
    let kind = rng.next() % 100;
    let (low, high) = if kind < 70 {
        (3, 10)
    } else if kind < 95 {
        (11, 30)
    } else {
        (31, 90)
    };
    let count = low + rng.next() % (high - low + 1);
    let mut text = String::new();
    for index in 0..count {
        let word = WORDS[(rng.next() % WORDS.len() as u32) as usize];
        if index == 0 {
            let mut letters = word.chars();
            if let Some(first) = letters.next() {
                text.extend(first.to_uppercase());
                text.push_str(letters.as_str());
            }
        } else {
            text.push(' ');
            text.push_str(word);
        }
    }
    match rng.next() % 10 {
        0..=5 => text.push('.'),
        6 => text.push('?'),
        _ => {}
    }
    if rng.next() % 100 < 3 {
        text.push(' ');
        text.push_str(EMOJI[(rng.next() % EMOJI.len() as u32) as usize]);
    }
    text
}

/// At most `max` Unicode scalar values, with an ellipsis if anything was cut.
/// (Scalars, not grapheme clusters, so that Swift can match it exactly.)
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push('…');
    cut
}

fn clock(minutes: usize) -> String {
    let minutes = minutes % 1440;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

pub fn chats(account: usize) -> Vec<Chat> {
    (0..CHATS_PER_ACCOUNT)
        .map(|chat| {
            let first = FIRST[(chat + account) % 16];
            let last = LAST[(chat * 7 + account * 3) % 16];
            let mut rng = Rng::new(0xA5A5_1234 ^ (account as u32 * 31 + chat as u32 + 1));
            Chat {
                name: format!("{first} {last}"),
                initials: format!("{}{}", first.chars().next().unwrap_or('?'), last.chars().next().unwrap_or('?')),
                preview: truncate(&sentence(&mut rng), 80),
                time: clock(chat * 11 + account * 5),
                unread: if chat % 5 == 0 { (chat % 7 + 1) as u32 } else { 0 },
                color: AVATARS[(chat + account) % AVATARS.len()],
            }
        })
        .collect()
}

pub fn conversation(account: usize, chat: usize, count: usize) -> Vec<Message> {
    let mut rng = Rng::new(0x9E37_79B9 ^ (((account as u32) + 1) * 7919 + (chat as u32) * 104_729 + 1));
    (0..count)
        .map(|index| {
            let mine = rng.next() % 100 < 35;
            let text = sentence(&mut rng);
            Message {
                text,
                mine,
                time: clock(480 + index * 7 + chat),
                day: (index % 40 == 0).then_some(index / 40 + 1),
            }
        })
        .collect()
}

/// FNV-1a over every message text and direction: proves both programs show the
/// same conversation.
pub fn checksum(messages: &[Message]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for message in messages {
        for byte in message.text.bytes().chain(std::iter::once(message.mine as u8)) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}
