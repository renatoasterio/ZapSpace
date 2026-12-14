//! The key of a call: Diffie-Hellman over the group the server hands out
//! (`messages.getDhConfig`), checked as https://core.telegram.org/api/end-to-end
//! asks, and the fingerprint both sides compare.

use num_bigint::BigUint;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Bytes of the prime, of every public value and of the key.
pub const SIZE: usize = 256;

pub type Key = Zeroizing<[u8; SIZE]>;

/// The group of the server: a 2048-bit safe prime and its generator.
pub struct Group {
    g: BigUint,
    p: BigUint,
    /// 2^(2048-64): how far from both ends a public value has to stay.
    margin: BigUint,
}

impl Group {
    pub fn new(g: i32, p: &[u8]) -> Result<Self, String> {
        if p.len() != SIZE || p[0] & 0x80 == 0 {
            return Err("the server's prime is not 2048 bits".into());
        }
        if !(2..=7).contains(&g) {
            return Err(format!("an unexpected generator: {g}"));
        }
        let g = BigUint::from(u32::try_from(g).expect("checked above"));
        Ok(Self { g, p: BigUint::from_bytes_be(p), margin: BigUint::from(1u8) << (2048 - 64) })
    }

    /// `g^secret mod p`, in the 256 bytes the server expects.
    pub fn public(&self, secret: &[u8; SIZE]) -> Result<[u8; SIZE], String> {
        let value = self.g.modpow(&BigUint::from_bytes_be(secret), &self.p);
        self.check_value(&value)?;
        Ok(padded(&value))
    }

    /// The other side's public value, refused when it is one of the values
    /// that would leak the key.
    fn check(&self, public: &[u8]) -> Result<BigUint, String> {
        if public.is_empty() || public.len() > SIZE {
            return Err("the other side's public value has the wrong size".into());
        }
        let value = BigUint::from_bytes_be(public);
        self.check_value(&value)?;
        Ok(value)
    }

    fn check_value(&self, value: &BigUint) -> Result<(), String> {
        let one = BigUint::from(1u8);
        if *value <= one || *value >= &self.p - &one {
            return Err("a public value outside the group".into());
        }
        if *value < self.margin || *value > &self.p - &self.margin {
            return Err("a public value too close to the ends of the group".into());
        }
        Ok(())
    }

    /// The key of the call: `their^secret mod p`.
    pub fn shared(&self, their: &[u8], secret: &[u8; SIZE]) -> Result<Key, String> {
        let their = self.check(their)?;
        let value = their.modpow(&BigUint::from_bytes_be(secret), &self.p);
        Ok(Zeroizing::new(padded(&value)))
    }
}

fn padded(value: &BigUint) -> [u8; SIZE] {
    let bytes = value.to_bytes_be();
    let mut out = [0u8; SIZE];
    out[SIZE - bytes.len()..].copy_from_slice(&bytes);
    out
}

/// What the calling side sends first in place of its public value.
pub fn commitment(public: &[u8]) -> [u8; 32] {
    Sha256::digest(public).into()
}

/// The low 64 bits of SHA-1 of the key, as both sides tell the server.
pub fn fingerprint(key: &[u8; SIZE]) -> i64 {
    let hash = Sha1::digest(key);
    i64::from_le_bytes(hash[12..20].try_into().expect("eight bytes"))
}

/// The secret exponent: the system's random bytes mixed with the server's, as
/// the documentation recommends, so that neither alone decides it.
pub fn secret(server_random: &[u8]) -> Result<Zeroizing<[u8; SIZE]>, String> {
    let mut secret = Zeroizing::new([0u8; SIZE]);
    getrandom::fill(secret.as_mut()).map_err(|error| format!("no random bytes: {error}"))?;
    for (byte, theirs) in secret.iter_mut().zip(server_random) {
        *byte ^= theirs;
    }
    Ok(secret)
}

#[cfg(test)]
/// The 2048-bit MODP prime of RFC 3526 (group 14). A safe prime whose top
/// bit is set, like the server's; generator 2.
const RFC3526: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DD\
                       EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
                       EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F\
                       83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B\
                       E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA0510\
                       15728E5A8AACAA68FFFFFFFFFFFFFFFF";

/// The prime of RFC 3526, in bytes: a group like the server's, for tests.
#[cfg(test)]
pub fn rfc3526() -> Vec<u8> {
    (0..RFC3526.len()).step_by(2).map(|at| u8::from_str_radix(&RFC3526[at..at + 2], 16).unwrap()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> Group {
        Group::new(2, &rfc3526()).unwrap()
    }

    #[test]
    fn both_sides_reach_the_same_key_and_fingerprint() {
        let group = group();
        let (a, b) = (secret(&[]).unwrap(), secret(&[7; SIZE]).unwrap());
        let (g_a, g_b) = (group.public(&a).unwrap(), group.public(&b).unwrap());
        let (one, other) = (group.shared(&g_b, &a).unwrap(), group.shared(&g_a, &b).unwrap());
        assert_eq!(*one, *other);
        assert_eq!(fingerprint(&one), fingerprint(&other));
        assert_ne!(*one, [0; SIZE]);
    }

    #[test]
    fn values_that_would_leak_the_key_are_refused() {
        let group = group();
        let a = secret(&[]).unwrap();
        assert!(group.shared(&[1], &a).is_err());
        assert!(group.shared(&[0xFF; SIZE], &a).is_err());
        let mut small = [0u8; SIZE];
        small[SIZE - 1] = 2;
        assert!(group.shared(&small, &a).is_err());
        assert!(group.shared(&[], &a).is_err());
    }

    #[test]
    fn a_group_that_is_not_2048_bits_is_refused() {
        assert!(Group::new(2, &[0xFF; 128]).is_err());
        assert!(Group::new(2, &[0x01; SIZE]).is_err());
        assert!(Group::new(11, &[0xFF; SIZE]).is_err());
    }

    #[test]
    fn the_fingerprint_is_the_tail_of_sha1_read_little_endian() {
        let key = [0u8; SIZE];
        let hash = Sha1::digest(key);
        let expected =
            i64::from_le_bytes([hash[12], hash[13], hash[14], hash[15], hash[16], hash[17], hash[18], hash[19]]);
        assert_eq!(fingerprint(&key), expected);
    }
}
