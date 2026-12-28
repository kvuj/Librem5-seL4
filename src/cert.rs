//! Is a server the one that it says it is? Certificates (X.509) with signatures of RSA or on the curves P-256 and P-384
//! (ecdsa.rs), up to one of the roots that are part of this system (tools/roots.py). No hardware, so it is tested on a computer (tests/tls.rs).
//! Sources: RFC 5280, 5480, 8017 (RSA), 6125 (names).

use crate::ecdsa::{inverse, square, times, Curve, P256, P384};
use crate::sha384::sha384;
use crate::wpa::sha256;

const LIMBS: usize = 64; // 4096 bits
type Large = [u64; LIMBS]; // the lowest first

/// How something is signed, with the numbers of TLS.
pub type Way = [u8; 2];
pub const PSS_SHA256: Way = [8, 4];
pub const RSA_SHA256: Way = [4, 1];
pub const RSA_SHA384: Way = [5, 1];
pub const EC_SHA256: Way = [4, 3];
pub const EC_SHA384: Way = [5, 3];

/// A public key.
#[derive(Clone, Copy)]
pub enum Key<'a> {
    Rsa(&'a [u8]), // its exponent is always 65537
    Ec(&'static Curve, &'a [u8]), // x and y
}
use Key::*;

impl<'a> Key<'a> {
    /// A key as our list of roots has it: the lengths tell the kind.
    fn from_list(key: &'a [u8]) -> Option<Key<'a>> {
        Key::point(key).or((key.len() >= 256).then_some(Rsa(key)))
    }

    /// 4, x, y
    fn point(key: &'a [u8]) -> Option<Key<'a>> {
        let place = key.strip_prefix(&[4])?;
        [&P256, &P384].into_iter().find(|curve| place.len() == curve.size() * 2).map(|curve| Ec(curve, place))
    }

    /// Did the owner of this key sign the parts, one after the other, in this way?
    pub fn signed(&self, way: Way, parts: &[&[u8]], signature: &[u8]) -> bool {
        match (*self, way) {
            (Rsa(key), PSS_SHA256) => signed_pss(key, &sha256(parts), signature),
            (Rsa(key), RSA_SHA256) => signed_rsa(key, 1, &sha256(parts), signature),
            (Rsa(key), RSA_SHA384) => signed_rsa(key, 2, &sha384(parts), signature),
            (Ec(curve, key), EC_SHA256 | EC_SHA384) => {
                let mut signature = signature;
                let Some(mut numbers) = want(&mut signature, LIST) else { return false };
                let (Some(r), Some(s)) = (want(&mut numbers, NUMBER), want(&mut numbers, NUMBER)) else { return false };
                let whole = signature.is_empty() && numbers.is_empty();
                let good = |number: &[u8]| number.first().is_some_and(|&first| first < 0x80); // not negative
                let (short, long);
                let hash: &[u8] = if way == EC_SHA256 { short = sha256(parts); &short } else { long = sha384(parts); &long };
                whole && good(r) && good(s) && curve.signed(key, hash, r, s)
            }
            _ => false,
        }
    }

    /// In TLS 1.3 each way has its own curve.
    pub fn fits(&self, way: Way) -> bool {
        match self {
            Rsa(_) => way == PSS_SHA256,
            Ec(curve, _) => way == if curve.size() == 32 { EC_SHA256 } else { EC_SHA384 },
        }
    }
}

/// The number that was signed with RSA, with as many bytes as the key.
fn open<'b>(key: &[u8], signature: &[u8], out: &'b mut [u8; LIMBS * 8]) -> Option<&'b [u8]> {
    let length = key.len();
    if signature.len() != length {
        return None;
    }
    let read = |bytes: &[u8]| -> Large {
        let mut out = [0; LIMBS];
        bytes.rchunks_exact(8).zip(&mut out).for_each(|(b, out)| *out = u64::from_be_bytes(core::array::from_fn(|i| b[i])));
        out
    };
    let (modulus, signature) = (read(key), read(signature));
    let m = &modulus[..length / 8];
    if signature[..m.len()].iter().rev().ge(m.iter().rev()) {
        return None;
    }
    let (inverse, square) = (inverse(m), square(m));
    let mut power = times(&signature, &square, m, inverse);
    for _ in 0..16 {
        power = times(&power, &power, m, inverse);
    }
    let result = times(&power, &signature, m, inverse);
    let out = &mut out[..length];
    out.rchunks_exact_mut(8).zip(result).for_each(|(to, part)| to.copy_from_slice(&part.to_be_bytes()));
    Some(out)
}

/// Signatures in certificates (PKCS #1 v1.5). `kind`: 1 for SHA-256, 2 for SHA-384.
fn signed_rsa(key: &[u8], kind: u8, hash: &[u8], signature: &[u8]) -> bool {
    let size = hash.len() as u8;
    let head = [0, 0x30, size + 17, 0x30, 0x0d, 6, 9, 0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, kind, 5, 0, 4, size];
    let mut buffer = [0; LIMBS * 8];
    let Some(opened) = open(key, signature, &mut buffer) else { return false };
    let (fill, end) = opened.split_at(opened.len() - 20 - hash.len());
    fill[..2] == [0, 1] && fill[2..].iter().all(|&b| b == 0xff) && end[..20] == head && end[20..] == *hash
}

/// Signatures during the login (PSS, with 32 bytes of salt).
fn signed_pss(key: &[u8], hash: &[u8; 32], signature: &[u8]) -> bool {
    let mut buffer = [0; LIMBS * 8];
    let Some(opened) = open(key, signature, &mut buffer) else { return false };
    let mut opened: [u8; LIMBS * 8] = core::array::from_fn(|i| *opened.get(i).unwrap_or(&0));
    let opened = &mut opened[..key.len()];
    let (data, end) = opened.split_at_mut(key.len() - 33);
    let (seed, last) = end.split_at(32);
    if last != [0xbc] || data[0] & 0x80 != 0 {
        return false;
    }
    for (i, part) in data.chunks_mut(32).enumerate() {
        part.iter_mut().zip(sha256(&[seed, &(i as u32).to_be_bytes()])).for_each(|(byte, mask)| *byte ^= mask);
    }
    data[0] &= 0x7f;
    let (fill, salt) = data.split_at(data.len() - 32);
    let (one, zeros) = (fill[fill.len() - 1], &fill[..fill.len() - 1]);
    one == 1 && zeros.iter().all(|&b| b == 0) && sha256(&[&[0; 8], hash, salt]) == *seed
}

/// Take the first element (DER): its kind, its content, and all of it.
fn take<'a>(data: &mut &'a [u8]) -> Option<(u8, &'a [u8], &'a [u8])> {
    let (kind, first) = (*data.first()?, *data.get(1)? as usize);
    let (head, length) = match first {
        0..=0x7f => (2, first),
        0x81 => (3, *data.get(2)? as usize),
        0x82 => (4, (*data.get(2)? as usize) << 8 | *data.get(3)? as usize),
        _ => return None,
    };
    let (all, rest) = data.split_at_checked(head + length)?;
    *data = rest;
    Some((kind, &all[head..], all))
}

/// The same, but it must be of this kind.
fn want<'a>(data: &mut &'a [u8], kind: u8) -> Option<&'a [u8]> {
    take(data).filter(|found| found.0 == kind).map(|found| found.1)
}

const LIST: u8 = 0x30;
const NUMBER: u8 = 2;
const BITS: u8 = 3;
const BYTES: u8 = 4;
const NAME: u8 = 6; // of an algorithm and the like
/// The names of the ways in certificates.
const WAYS: [(&[u8], Way); 4] = [
    (&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11], RSA_SHA256),
    (&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 12], RSA_SHA384),
    (&[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2], EC_SHA256),
    (&[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 3], EC_SHA384),
];
const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
const EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
const EC256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
const EC384: &[u8] = &[0x2b, 0x81, 4, 0, 34];

pub struct Certificate<'a> {
    signed: &'a [u8], // the part that is signed
    signature: &'a [u8],
    way: Way,
    issuer: &'a [u8],
    subject: &'a [u8],
    times: [u64; 2], // from and until, as YYYYMMDDhhmmss
    pub key: Key<'a>,
    names: &'a [u8],
    may_sign: bool,
}

/// "261224130500Z", or with four digits for the year.
fn time(data: &mut &[u8]) -> Option<u64> {
    let (kind, text, _) = take(data)?;
    let digits = text.strip_suffix(b"Z").filter(|text| text.iter().all(u8::is_ascii_digit))?;
    let number = digits.iter().take(14).fold(0, |sum, c| sum * 10 + (c - b'0') as u64);
    match (kind, digits.len()) {
        (0x17, 12) => Some(number + if number / 10_000_000_000 < 50 { 20 } else { 19 } * 1_000_000_000_000),
        (0x18, 14) => Some(number),
        _ => None,
    }
}

impl<'a> Certificate<'a> {
    pub fn read(mut data: &'a [u8]) -> Option<Certificate<'a>> {
        let mut parts = want(&mut data, LIST)?;
        let (_, mut inner, signed) = take(&mut parts).filter(|part| part.0 == LIST)?;
        let mut algorithm = want(&mut parts, LIST)?;
        let algorithm = want(&mut algorithm, NAME)?;
        let way = WAYS.iter().find(|way| way.0 == algorithm)?.1;
        let signature = want(&mut parts, BITS)?.strip_prefix(&[0])?;
        want(&mut inner, 0xa0)?; // version
        want(&mut inner, NUMBER)?;
        want(&mut inner, LIST)?; // the algorithm once more
        let issuer = want(&mut inner, LIST)?;
        let mut valid = want(&mut inner, LIST)?;
        let times = [time(&mut valid)?, time(&mut valid)?];
        let subject = want(&mut inner, LIST)?;
        let mut key = want(&mut inner, LIST)?;
        let mut algorithm = want(&mut key, LIST)?;
        let kind = want(&mut algorithm, NAME)?;
        let key = want(&mut key, BITS)?.strip_prefix(&[0])?;
        let key = if kind == EC {
            let size = match want(&mut algorithm, NAME)? {
                EC256 => 32,
                EC384 => 48,
                _ => return None,
            };
            Key::point(key).filter(|_| key.len() == 1 + 2 * size)?
        } else {
            let mut key = key;
            let mut key = want(&mut key, LIST)?;
            let modulus = want(&mut key, NUMBER)?.strip_prefix(&[0])?;
            let good = matches!(modulus.len(), 256 | 384 | 512) && modulus[0] & 0x80 != 0 && modulus[modulus.len() - 1] & 1 != 0;
            if kind != RSA || want(&mut key, NUMBER)? != [1, 0, 1] || !good {
                return None;
            }
            Rsa(modulus)
        };

        let (mut names, mut may_sign) = (&[][..], false);
        while let Some((kind, mut content, _)) = take(&mut inner) {
            if kind != 0xa3 {
                continue;
            }
            let mut list = want(&mut content, LIST)?;
            while !list.is_empty() {
                let mut extension = want(&mut list, LIST)?;
                let name = want(&mut extension, NAME)?;
                let (mut kind, mut value, _) = take(&mut extension)?;
                let critical = kind == 1 && value == [0xff];
                if kind == 1 {
                    (kind, value, _) = take(&mut extension)?;
                }
                if kind != BYTES {
                    return None;
                }
                match name {
                    [0x55, 0x1d, 17] => names = want(&mut value, LIST)?,
                    [0x55, 0x1d, 19] => may_sign = take(&mut want(&mut value, LIST)?).is_some_and(|first| (first.0, first.1) == (1, &[0xff])),
                    [0x55, 0x1d, 15 | 32 | 37] => {} // what the key is for, rules
                    _ if critical => return None, // something that we must understand but do not
                    _ => {}
                }
            }
        }
        Some(Certificate { signed, signature, way, issuer, subject, times, key, names, may_sign })
    }

    fn is_for(&self, host: &str) -> bool {
        let mut names = self.names;
        while let Some((kind, name, _)) = take(&mut names) {
            let same = |a: &[u8], b: &str| a.eq_ignore_ascii_case(b.as_bytes());
            let fits = match name.strip_prefix(b"*.") {
                Some(rest) => host.split_once('.').is_some_and(|(_, host)| same(rest, host)),
                None => same(name, host),
            };
            if kind == 0x82 && fits {
                return true;
            }
        }
        false
    }

    fn is_signed_by(&self, other: &Certificate) -> bool {
        self.issuer == other.subject && other.may_sign && other.key.signed(self.way, &[self.signed], self.signature)
    }

    /// The roots are one after the other: lengths of name and key, until when, name, key.
    fn is_signed_by_root(&self, mut roots: &[u8], now: u64) -> bool {
        while let Some((head, rest)) = roots.split_first_chunk::<12>() {
            let half = |at: usize| (head[at] as usize) << 8 | head[at + 1] as usize;
            let until = head[4..].iter().fold(0, |sum, &byte| sum << 8 | byte as u64);
            let Some((name, rest)) = rest.split_at_checked(half(0)) else { return false };
            let Some((key, rest)) = rest.split_at_checked(half(2)) else { return false };
            if name == self.issuer && now <= until && Key::from_list(key).is_some_and(|key| key.signed(self.way, &[self.signed], self.signature)) {
                return true;
            }
            roots = rest;
        }
        false
    }

    fn is_valid(&self, now: u64) -> bool {
        (self.times[0]..=self.times[1]).contains(&now)
    }
}

/// Check the server's certificates: the first is its own, each next one belongs to who signed the one
/// before, until one was signed by one of our roots. `now` is YYYYMMDDhhmmss in UTC. Returns the server's key.
pub fn check<'a>(certificates: impl Iterator<Item = &'a [u8]>, host: &str, now: u64, roots: &[u8]) -> Option<Key<'a>> {
    let mut last: Option<Certificate> = None;
    let mut key = None;
    for data in certificates.take(5) {
        let certificate = Certificate::read(data)?;
        let good = match &last {
            None => certificate.is_for(host),
            Some(last) => last.is_signed_by(&certificate),
        };
        if !good || !certificate.is_valid(now) {
            return None;
        }
        key = key.or(Some(certificate.key));
        if certificate.is_signed_by_root(roots, now) {
            return key;
        }
        last = Some(certificate);
    }
    None
}
