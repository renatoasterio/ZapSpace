//! The messages the two ends of a call exchange through the server
//! (`phone.sendSignalingData` / `updatePhoneCallSignalingData`), in the form of
//! call version 10.0.0: each one numbered, acknowledged by the other side and
//! sent again until it is, and every packet encrypted with the key of the call.
//!
//! The layout is the one the official clients use, learnt from their
//! behaviour and rewritten here:
//!
//! - a packet is `msg_key (16) || AES-256-CTR(plain)`, where `msg_key` is
//!   bytes 8..24 of SHA-256(key[88+x .. 120+x] || plain), and `x` is 128 for
//!   signaling plus 8 for what the called side sends;
//! - `plain` is a list of entries, each starting with a 32-bit big-endian
//!   number: its counter plus two flags (bit 31 "the only entry", bit 30 "must
//!   be acknowledged");
//! - after the number comes the kind: 0xFE nothing (only first), 0xFF an
//!   acknowledgement of the entry with that number (never first), 0x7F a
//!   message: a 32-bit big-endian length and the bytes.

use std::time::{Duration, Instant};

use aes::Aes256;
use ctr::cipher::{KeyIvInit, StreamCipher};
use sha2::{Digest, Sha256};

use super::dh::{Key, SIZE};

type Ctr = ctr::Ctr128BE<Aes256>;

const ONLY_ENTRY: u32 = 1 << 31;
const NEEDS_ACK: u32 = 1 << 30;
const COUNTER: u32 = !(ONLY_ENTRY | NEEDS_ACK);

const EMPTY: u8 = 0xFE;
const ACK: u8 = 0xFF;
const MESSAGE: u8 = 0x7F;

/// The largest packet the other side reads on this channel.
const PACKET_LIMIT: usize = 16 * 1024;
/// A message is not sent again sooner than this after the last time.
const RESEND_AFTER: Duration = Duration::from_secs(3);
/// Counters of packets remembered, to drop the ones that come twice.
const REMEMBERED: u32 = 64;

struct Unacked {
    /// The entry as it goes in a packet: number, kind, length, bytes.
    entry: Vec<u8>,
    number: u32,
    sent: Option<Instant>,
}

pub struct Signaling {
    key: Key,
    outgoing: bool,
    counter: u32,
    unacked: Vec<Unacked>,
    acks: Vec<u32>,
    /// Counters of the packets received, sorted, the last `REMEMBERED` only.
    packets: Vec<u32>,
    /// Counters of the acknowledged messages received, sorted; pruned below
    /// the first one of each packet, as the sender always puts the oldest
    /// unacknowledged first.
    delivered: Vec<u32>,
}

impl Signaling {
    /// `outgoing` is true on the side that placed the call.
    pub fn new(key: Key, outgoing: bool) -> Self {
        Self {
            key,
            outgoing,
            counter: 0,
            unacked: Vec::new(),
            acks: Vec::new(),
            packets: Vec::new(),
            delivered: Vec::new(),
        }
    }

    fn next(&mut self) -> Result<u32, String> {
        if self.counter == COUNTER {
            return Err("contador de mensagens esgotado".into());
        }
        self.counter += 1;
        Ok(self.counter)
    }

    /// The packet that carries `message`, or several entries when older ones
    /// are still waiting to be acknowledged: they always go in order.
    pub fn send(&mut self, message: &[u8], now: Instant) -> Result<Vec<u8>, String> {
        let number = self.next()? | NEEDS_ACK;
        let mut entry = Vec::with_capacity(9 + message.len());
        entry.extend_from_slice(&number.to_be_bytes());
        entry.push(MESSAGE);
        entry.extend_from_slice(&u32::try_from(message.len()).map_err(|_| "mensagem grande demais")?.to_be_bytes());
        entry.extend_from_slice(message);
        if 16 + entry.len() > PACKET_LIMIT {
            return Err(format!("a message too big for the signaling: {} bytes", message.len()));
        }
        if self.unacked.is_empty() {
            let mut plain = entry.clone();
            self.append_acks(&mut plain);
            self.unacked.push(Unacked { entry, number, sent: Some(now) });
            return Ok(self.seal(&plain));
        }
        self.unacked.push(Unacked { entry, number, sent: None });
        for waiting in &mut self.unacked {
            waiting.sent = None;
        }
        Ok(self.service(now)?.expect("there is something to send"))
    }

    /// A packet with the acknowledgements owed and the messages due again, or
    /// nothing when there is neither. Called now and then by the owner.
    pub fn service(&mut self, now: Instant) -> Result<Option<Vec<u8>>, String> {
        let due = self.unacked.first().is_some_and(|first| first.sent.is_none_or(|at| at + RESEND_AFTER <= now));
        if self.acks.is_empty() && !due {
            return Ok(None);
        }
        let number = self.next()?;
        let mut plain = Vec::with_capacity(64);
        plain.extend_from_slice(&number.to_be_bytes());
        plain.push(EMPTY);
        self.append_acks(&mut plain);
        for waiting in &mut self.unacked {
            if waiting.sent.is_some_and(|at| at + RESEND_AFTER > now)
                || 16 + plain.len() + waiting.entry.len() > PACKET_LIMIT
            {
                break;
            }
            plain.extend_from_slice(&waiting.entry);
            waiting.sent = Some(now);
        }
        Ok(Some(self.seal(&plain)))
    }

    fn append_acks(&mut self, plain: &mut Vec<u8>) {
        let mut taken = 0;
        for number in &self.acks {
            if 16 + plain.len() + 5 > PACKET_LIMIT {
                break;
            }
            plain.extend_from_slice(&number.to_be_bytes());
            plain.push(ACK);
            taken += 1;
        }
        self.acks.drain(..taken);
    }

    /// How many sent messages the other side has not acknowledged yet.
    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        self.unacked.len()
    }

    /// The messages a packet brings that were not seen before. A packet that
    /// does not decrypt, or was seen, is an error the caller logs and drops.
    pub fn receive(&mut self, packet: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        let plain = self.open(packet)?;
        let mut at = 0;
        let read_u32 = |at: &mut usize| -> Result<u32, String> {
            let bytes = plain.get(*at..*at + 4).ok_or("pacote cortado")?;
            *at += 4;
            Ok(u32::from_be_bytes(bytes.try_into().expect("four bytes")))
        };
        let mut number = read_u32(&mut at)?;
        let packet_counter = number & COUNTER;
        if !remember(&mut self.packets, packet_counter) {
            return Err(format!("pacote repetido ou velho: {packet_counter}"));
        }
        let mut messages = Vec::new();
        let mut first = true;
        let mut first_needing_ack = true;
        loop {
            let only = number & ONLY_ENTRY != 0;
            if only && !first {
                return Err("a single entry that is not the first".into());
            }
            let kind = *plain.get(at).ok_or("pacote cortado")?;
            at += 1;
            match kind {
                EMPTY if first => {}
                ACK if !first => self.unacked.retain(|waiting| waiting.number != number),
                MESSAGE => {
                    let length = read_u32(&mut at)? as usize;
                    let body = plain.get(at..at + length).ok_or("mensagem cortada")?.to_vec();
                    at += length;
                    let counter = number & COUNTER;
                    let fresh = if number & NEEDS_ACK != 0 {
                        let fresh = deliver(&mut self.delivered, counter, first_needing_ack);
                        first_needing_ack = false;
                        if !self.acks.contains(&number) {
                            self.acks.push(number);
                        }
                        fresh
                    } else {
                        first || (counter <= packet_counter && remember(&mut self.packets, counter))
                    };
                    if fresh {
                        messages.push(body);
                    }
                }
                other => return Err(format!("entrada de tipo desconhecido: {other:#04x}")),
            }
            if at == plain.len() {
                break;
            }
            if only {
                return Err("a single entry that does not fill the packet".into());
            }
            number = read_u32(&mut at)?;
            first = false;
        }
        Ok(messages)
    }

    fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let x = 128 + if self.outgoing { 0 } else { 8 };
        let msg_key = msg_key(&self.key, x, plain);
        let mut out = Vec::with_capacity(16 + plain.len());
        out.extend_from_slice(&msg_key);
        out.extend_from_slice(plain);
        apply(&self.key, x, &msg_key, &mut out[16..]);
        out
    }

    fn open(&self, packet: &[u8]) -> Result<Vec<u8>, String> {
        if packet.len() < 21 || packet.len() > 128 * 1024 {
            return Err(format!("a packet of impossible size: {}", packet.len()));
        }
        let x = 128 + if self.outgoing { 8 } else { 0 };
        let msg_key: [u8; 16] = packet[..16].try_into().expect("sixteen bytes");
        let mut plain = packet[16..].to_vec();
        apply(&self.key, x, &msg_key, &mut plain);
        let expected = self::msg_key(&self.key, x, &plain);
        if !constant_time_eq(&expected, &msg_key) {
            return Err("a packet that does not match the call's key".into());
        }
        Ok(plain)
    }
}

/// Keeps `counter` among the last `REMEMBERED`; false when it was there or is
/// older than all of them.
fn remember(list: &mut Vec<u32>, counter: u32) -> bool {
    let largest = list.last().copied().unwrap_or(0);
    if counter + REMEMBERED <= largest {
        return false;
    }
    let Err(position) = list.binary_search(&counter) else { return false };
    list.insert(position, counter);
    let keep_from = list.partition_point(|&kept| kept + REMEMBERED <= counter.max(largest));
    list.drain(..keep_from);
    true
}

/// The rule of the acknowledged messages: the first one of a packet is the
/// oldest the sender still waits on, so everything before it can be forgotten.
fn deliver(list: &mut Vec<u32>, counter: u32, first_in_packet: bool) -> bool {
    let position = list.partition_point(|&kept| kept < counter);
    let already = list.get(position) == Some(&counter);
    if first_in_packet {
        list.drain(..position);
        if !already {
            list.insert(0, counter);
        }
    } else if !already {
        list.insert(position, counter);
    }
    !already
}

fn msg_key(key: &[u8; SIZE], x: usize, plain: &[u8]) -> [u8; 16] {
    let mut hash = Sha256::new();
    hash.update(&key[88 + x..120 + x]);
    hash.update(plain);
    hash.finalize()[8..24].try_into().expect("sixteen bytes")
}

/// AES-256-CTR with the key and counter both sides derive from the key of the
/// call and the `msg_key` of the packet.
fn apply(key: &[u8; SIZE], x: usize, msg_key: &[u8; 16], data: &mut [u8]) {
    let a: [u8; 32] = Sha256::new().chain_update(msg_key).chain_update(&key[x..x + 36]).finalize().into();
    let b: [u8; 32] = Sha256::new().chain_update(&key[40 + x..76 + x]).chain_update(msg_key).finalize().into();
    let mut aes_key = [0u8; 32];
    aes_key[..8].copy_from_slice(&a[..8]);
    aes_key[8..24].copy_from_slice(&b[8..24]);
    aes_key[24..].copy_from_slice(&a[24..]);
    let mut iv = [0u8; 16];
    iv[..4].copy_from_slice(&b[..4]);
    iv[4..12].copy_from_slice(&a[8..16]);
    iv[12..].copy_from_slice(&b[24..28]);
    Ctr::new(&aes_key.into(), &iv.into()).apply_keystream(data);
}

fn constant_time_eq(one: &[u8], other: &[u8]) -> bool {
    one.len() == other.len() && one.iter().zip(other).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;

    fn pair() -> (Signaling, Signaling) {
        let mut key = [0u8; SIZE];
        for (index, byte) in key.iter_mut().enumerate() {
            *byte = (index * 7 + 3) as u8;
        }
        (Signaling::new(Zeroizing::new(key), true), Signaling::new(Zeroizing::new(key), false))
    }

    #[test]
    fn a_message_crosses_and_its_acknowledgement_comes_back() {
        let (mut caller, mut called) = pair();
        let now = Instant::now();
        let packet = caller.send(b"{\"@type\":\"offer\"}", now).unwrap();
        assert_eq!(called.receive(&packet).unwrap(), vec![b"{\"@type\":\"offer\"}".to_vec()]);
        assert_eq!(caller.waiting(), 1);
        let acks = called.service(now).unwrap().expect("an acknowledgement is owed");
        assert!(called.service(now).unwrap().is_none(), "owed once");
        assert!(caller.receive(&acks).unwrap().is_empty());
        assert_eq!(caller.waiting(), 0);
    }

    #[test]
    fn each_side_reads_only_what_the_other_sealed() {
        let (mut caller, mut called) = pair();
        let packet = caller.send(b"x", Instant::now()).unwrap();
        assert!(caller.receive(&packet).is_err(), "the caller's own packet uses the other direction");
        let mut broken = packet.clone();
        broken[20] ^= 1;
        assert!(called.receive(&broken).is_err());
        assert!(called.receive(&packet).is_ok());
    }

    #[test]
    fn a_lost_message_goes_again_and_is_delivered_once() {
        let (mut caller, mut called) = pair();
        let start = Instant::now();
        let _lost = caller.send(b"one", start).unwrap();
        // The second goes with the first, in order, while the first waits.
        let both = caller.send(b"two", start).unwrap();
        assert_eq!(called.receive(&both).unwrap(), vec![b"one".to_vec(), b"two".to_vec()]);
        // The acknowledgement is lost too: both come again later, and are not
        // delivered twice.
        let _ = called.service(start).unwrap();
        assert!(caller.service(start + Duration::from_secs(1)).unwrap().is_none(), "too soon");
        let again = caller.service(start + RESEND_AFTER).unwrap().expect("due again");
        assert!(called.receive(&again).unwrap().is_empty());
        let acks = called.service(start + RESEND_AFTER).unwrap().unwrap();
        caller.receive(&acks).unwrap();
        assert_eq!(caller.waiting(), 0);
    }

    #[test]
    fn a_packet_that_comes_twice_is_dropped() {
        let (mut caller, mut called) = pair();
        let packet = caller.send(b"x", Instant::now()).unwrap();
        assert!(called.receive(&packet).is_ok());
        assert!(called.receive(&packet).is_err());
    }

    #[test]
    fn a_message_too_big_for_the_channel_is_refused() {
        let (mut caller, _) = pair();
        assert!(caller.send(&vec![b'a'; PACKET_LIMIT], Instant::now()).is_err());
    }

    #[test]
    fn the_layout_of_a_single_message_is_the_documented_one() {
        let (mut caller, called) = pair();
        let packet = caller.send(b"hi", Instant::now()).unwrap();
        let plain = called.open(&packet).unwrap();
        assert_eq!(plain, [&(1 | NEEDS_ACK).to_be_bytes()[..], &[MESSAGE], &2u32.to_be_bytes(), b"hi"].concat());
    }
}
