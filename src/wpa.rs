//! The key of WPA2 from its password, and the handshake that proves to the access point that we have
//! the key, without telling it. WPA3 gets its key in another way (sae.rs) and then does the same
//! handshake with newer ciphers. No hardware, so it is tested on a computer (tests/wpa.rs).
//! Sources: IEEE 802.11 (12.7), RFC 2104, 3174, 3394, 4493 and 8018, FIPS 180 and 197.

pub const KEY: usize = 32;

/// Cut the parts, one after the other, into blocks as SHA-1 and SHA-256 want them.
fn blocks(parts: &[&[u8]], mut handle: impl FnMut(&[u8; 64])) {
    let (mut block, mut length) = ([0; 64], 0usize);
    let mut push = |byte: u8, length: usize| {
        block[length % 64] = byte;
        if length % 64 == 63 {
            handle(&block);
        }
    };
    for &byte in parts.iter().copied().flatten() {
        push(byte, length);
        length += 1;
    }
    let bits = (length as u64 * 8).to_be_bytes();
    push(0x80, length);
    length += 1;
    while length % 64 != 56 {
        push(0, length);
        length += 1;
    }
    for (i, byte) in bits.into_iter().enumerate() {
        push(byte, length + i);
    }
}

/// SHA-1 of the parts, one after the other.
pub fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut hash = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0u32];
    blocks(parts, |block| compress(&mut hash, block));
    let mut out = [0; 20];
    out.chunks_exact_mut(4).zip(hash).for_each(|(to, word)| to.copy_from_slice(&word.to_be_bytes()));
    out
}

/// The first 32 bits behind the point of the roots (`cube` false: square roots) of the first primes.
const fn roots<const N: usize>(cube: bool) -> [u32; N] {
    let (mut out, mut count, mut n) = ([0; N], 0, 2u128);
    while count < N {
        let mut by = 2;
        while by * by <= n && n % by != 0 {
            by += 1;
        }
        if by * by > n {
            // The largest number whose square or cube is at most n * 2^64 or n * 2^96.
            let (mut root, mut bit) = (0u128, 1 << 36);
            while bit > 0 {
                let next = root | bit;
                let fits = if cube { next * next <= (n << 96) / next } else { next * next <= n << 64 };
                if fits {
                    root = next;
                }
                bit >>= 1;
            }
            out[count] = root as u32;
            count += 1;
        }
        n += 1;
    }
    out
}

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    const ADD: [u32; 64] = roots(true);
    let mut hash: [u32; 8] = const { roots(false) };
    blocks(parts, |block| {
        let mut w: [u32; 16] = core::array::from_fn(|i| u32::from_be_bytes(core::array::from_fn(|k| block[i * 4 + k])));
        let mut s = hash;
        let mix = |x: u32, a, b, c| x.rotate_right(a) ^ x.rotate_right(b) ^ x.rotate_right(c);
        for i in 0..64 {
            if i >= 16 {
                let (a, b) = (w[(i + 1) % 16], w[(i + 14) % 16]);
                let a = a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3;
                let b = b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10;
                w[i % 16] = w[i % 16].wrapping_add(a).wrapping_add(w[(i + 9) % 16]).wrapping_add(b);
            }
            let [a, b, c, d, e, f, g, h] = s;
            let one = h.wrapping_add(mix(e, 6, 11, 25)).wrapping_add(e & f ^ !e & g).wrapping_add(ADD[i]).wrapping_add(w[i % 16]);
            let two = mix(a, 2, 13, 22).wrapping_add(a & b ^ a & c ^ b & c);
            s = [one.wrapping_add(two), a, b, c, d.wrapping_add(one), e, f, g];
        }
        hash.iter_mut().zip(s).for_each(|(sum, new)| *sum = sum.wrapping_add(new));
    });
    let mut out = [0; 32];
    out.chunks_exact_mut(4).zip(hash).for_each(|(to, word)| to.copy_from_slice(&word.to_be_bytes()));
    out
}

fn compress(hash: &mut [u32; 5], block: &[u8; 64]) {
    let mut w: [u32; 16] = core::array::from_fn(|i| u32::from_be_bytes(core::array::from_fn(|k| block[i * 4 + k])));
    let [mut a, mut b, mut c, mut d, mut e] = *hash;
    for i in 0..80 {
        if i >= 16 {
            w[i % 16] = (w[(i + 13) % 16] ^ w[(i + 8) % 16] ^ w[(i + 2) % 16] ^ w[i % 16]).rotate_left(1);
        }
        let (mix, add) = match i / 20 {
            0 => (b & c | !b & d, 0x5a827999),
            1 => (b ^ c ^ d, 0x6ed9eba1),
            2 => (b & c | b & d | c & d, 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6u32),
        };
        let next = a.rotate_left(5).wrapping_add(mix).wrapping_add(e).wrapping_add(add).wrapping_add(w[i % 16]);
        (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
    }
    for (sum, new) in hash.iter_mut().zip([a, b, c, d, e]) {
        *sum = sum.wrapping_add(new);
    }
}

/// HMAC-SHA1. The key has at most 64 bytes.
pub fn hmac(key: &[u8], parts: [&[u8]; 4]) -> [u8; 20] {
    let pad = |with: u8| -> [u8; 64] { core::array::from_fn(|i| key.get(i).unwrap_or(&0) ^ with) };
    let [a, b, c, d] = parts;
    let inner = sha1(&[&pad(0x36), a, b, c, d]);
    sha1(&[&pad(0x5c), &inner])
}

/// HMAC-SHA256, the same way.
pub fn hmac256(key: &[u8], parts: [&[u8]; 4]) -> [u8; 32] {
    let pad = |with: u8| -> [u8; 64] { core::array::from_fn(|i| key.get(i).unwrap_or(&0) ^ with) };
    let [a, b, c, d] = parts;
    let inner = sha256(&[&pad(0x36), a, b, c, d]);
    sha256(&[&pad(0x5c), &inner])
}

/// As many bytes as `out` has, from a key.
pub fn kdf256(key: &[u8], label: &[u8], context: &[u8], out: &mut [u8]) {
    let bits = (out.len() as u16 * 8).to_le_bytes();
    for (i, part) in out.chunks_mut(32).enumerate() {
        part.copy_from_slice(&hmac256(key, [&(i as u16 + 1).to_le_bytes(), label, context, &bits])[..part.len()]);
    }
}

/// The network's key, from its password (8 to 63 letters) and name. This is slow on purpose.
pub fn key(password: &[u8], name: &[u8]) -> [u8; KEY] {
    let mut out = [0; KEY];
    for (i, part) in out.chunks_mut(20).enumerate() {
        let mut last = hmac(password, [name, &(i as u32 + 1).to_be_bytes(), &[], &[]]);
        let mut sum = last;
        for _ in 1..4096 {
            last = hmac(password, [&last, &[], &[], &[]]);
            sum.iter_mut().zip(last).for_each(|(sum, byte)| *sum ^= byte);
        }
        part.copy_from_slice(&sum[..part.len()]);
    }
    out
}

fn times(a: u8, b: u8) -> u8 {
    (0..8).rev().fold(0, |sum: u8, bit| {
        let twice = sum << 1 ^ if sum & 0x80 != 0 { 0x1b } else { 0 };
        twice ^ if b >> bit & 1 != 0 { a } else { 0 }
    })
}

/// AES-128. The tables are made for each key.
pub struct Aes {
    keys: [[u8; 16]; 11],
    table: [u8; 256],
    back: [u8; 256],
}

impl Aes {
    pub fn new(key: &[u8]) -> Aes {
        let (mut table, mut back) = ([0u8; 256], [0; 256]);
        let (mut p, mut q) = (1u8, 1u8); // q is always 1 / p
        loop {
            p = times(p, 3);
            q = times(q, 0xf6);
            table[p as usize] = (1..5).fold(q, |sum, n| sum ^ q.rotate_left(n)) ^ 0x63;
            if p == 1 {
                break;
            }
        }
        table[0] = 0x63;
        (0..256).for_each(|i| back[table[i] as usize] = i as u8);
        let mut keys = [[0; 16]; 11];
        keys[0].copy_from_slice(key);
        let mut round = 1;
        for n in 1..11 {
            let old = keys[n - 1];
            for i in 0..16 {
                let left = if i >= 4 { keys[n][i - 4] } else { table[old[12 + (i + 1) % 4] as usize] };
                keys[n][i] = old[i] ^ left ^ if i == 0 { round } else { 0 };
            }
            round = times(round, 2);
        }
        Aes { keys, table, back }
    }

    pub fn encrypt(&self, block: &mut [u8; 16]) {
        for (n, key) in self.keys.iter().enumerate() {
            if n > 0 {
                let old = *block;
                (0..16).for_each(|i| block[i] = self.table[old[(i + i % 4 * 4) % 16] as usize]);
            }
            if (1..10).contains(&n) {
                for column in block.chunks_exact_mut(4) {
                    let c = [column[0], column[1], column[2], column[3]];
                    for i in 0..4 {
                        let mixed = c[i] ^ c[(i + 1) % 4];
                        let twice = mixed << 1 ^ (mixed >> 7) * 0x1b;
                        column[i] = twice ^ c[(i + 1) % 4] ^ c[(i + 2) % 4] ^ c[(i + 3) % 4];
                    }
                }
            }
            block.iter_mut().zip(key).for_each(|(byte, key)| *byte ^= key);
        }
    }

    pub fn decrypt(&self, block: &mut [u8; 16]) {
        for n in (0..11).rev() {
            if n < 10 {
                let old = *block;
                (0..16).for_each(|i| block[(i + i % 4 * 4) % 16] = self.back[old[i] as usize]);
            }
            block.iter_mut().zip(self.keys[n]).for_each(|(byte, key)| *byte ^= key);
            if (1..10).contains(&n) {
                for column in block.chunks_exact_mut(4) {
                    let c = [column[0], column[1], column[2], column[3]];
                    for i in 0..4 {
                        column[i] = times(c[i], 14) ^ times(c[(i + 1) % 4], 11) ^ times(c[(i + 2) % 4], 13) ^ times(c[(i + 3) % 4], 9);
                    }
                }
            }
        }
    }
}

/// AES-CMAC of the parts, one after the other: a check value.
pub fn cmac(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let aes = Aes::new(key);
    let length: usize = parts.iter().map(|part| part.len()).sum();
    let (mut sum, mut at) = ([0; 16], 0);
    for &byte in parts.iter().copied().flatten() {
        if at > 0 && at % 16 == 0 {
            aes.encrypt(&mut sum);
        }
        sum[at % 16] ^= byte;
        at += 1;
    }
    let whole = length > 0 && length % 16 == 0;
    if !whole {
        sum[length % 16] ^= 0x80;
    }
    let mut last = [0; 16];
    aes.encrypt(&mut last);
    for _ in 0..if whole { 1 } else { 2 } {
        let number = u128::from_be_bytes(last);
        last = (number << 1 ^ if number >> 127 != 0 { 0x87 } else { 0 }).to_be_bytes();
    }
    sum.iter_mut().zip(last).for_each(|(sum, byte)| *sum ^= byte);
    aes.encrypt(&mut sum);
    sum
}

/// AES key wrap, backwards. The first 8 bytes are a check; the rest is moved to the start.
pub fn unwrap<'a>(key: &[u8], data: &'a mut [u8]) -> Option<&'a mut [u8]> {
    if data.len() < 24 || data.len() % 8 != 0 {
        return None;
    }
    let (aes, count) = (Aes::new(key), data.len() / 8 - 1);
    for step in (1..=6 * count as u64).rev() {
        let at = ((step as usize - 1) % count + 1) * 8;
        let mut block: [u8; 16] = core::array::from_fn(|i| if i < 8 { data[i] ^ step.to_be_bytes()[i] } else { data[at + i - 8] });
        aes.decrypt(&mut block);
        data[..8].copy_from_slice(&block[..8]);
        data[at..at + 8].copy_from_slice(&block[8..]);
    }
    if data[..8] == [0xa6; 8] { Some(&mut data[8..]) } else { None }
}

/// How a network is protected, as far as we can join it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Security {
    Open,
    Wpa2,
    /// Old devices may join too: messages to everybody are protected less well.
    Wpa2Mixed,
    Wpa3,
    /// WPA2 or WPA3, as we like: WPA3, but see `to_join`.
    Both,
    /// WEP, the first WPA, or for companies.
    Other,
}

impl Security {
    /// How to join this network if `chosen` is saved. None: it is another one. A network without a
    /// password that has the same name as one with a password is: someone may want to lure us. The same
    /// for only WPA2 instead of WPA3. For WPA2 the password is not saved, so that can not become WPA3.
    pub fn to_join(self, chosen: Security) -> Option<Security> {
        use Security::*;
        match (self, chosen) {
            (Other, _) => None,
            (Both, Wpa2 | Wpa3) => Some(chosen),
            (Wpa2Mixed, Wpa2) => Some(self),
            _ => (self == chosen).then_some(self),
        }
    }
    /// What to save when the user chooses it. The two kinds of WPA2 take the same key.
    pub fn to_save(self) -> Security {
        match self {
            Security::Wpa2Mixed => Security::Wpa2,
            Security::Both => Security::Wpa3,
            _ => self,
        }
    }
}

const AES: [u8; 4] = [0, 0x0f, 0xac, 4];
const TKIP: [u8; 4] = [0, 0x0f, 0xac, 2];
const PASSWORD: [u8; 4] = [0, 0x0f, 0xac, 2];
const PASSWORD3: [u8; 4] = [0, 0x0f, 0xac, 8]; // for WPA3
const CMAC: [u8; 4] = [0, 0x0f, 0xac, 6]; // protects management messages

// Protected management messages ("PMF"): nobody else can throw us out of the network.
const PMF: u8 = 1 << 7;
const NEEDS_PMF: u8 = 1 << 6;

const ELEMENT: u8 = 0x30;

/// Find an element in a list of them: its number, its length, its content.
pub fn element(mut list: &[u8], number: u8) -> Option<&[u8]> {
    while let [found, length, rest @ ..] = list {
        let content = rest.get(..*length as usize)?;
        if *found == number {
            return Some(content);
        }
        list = &rest[content.len()..];
    }
    None
}

/// What the network says about its protection in these elements, and whether it has PMF.
pub fn security(elements: &[u8]) -> (Security, bool) {
    let read = || {
        let (head, rest) = element(elements, ELEMENT)?.split_at_checked(6)?;
        // Two lists of 4 bytes each: ciphers, and how to log in.
        let list = |at: &[u8]| -> Option<usize> { Some(2 + u16::from_le_bytes([*at.first()?, *at.get(1)?]) as usize * 4) };
        let has = |list: &[u8], what| list[2..].chunks_exact(4).any(|entry| entry == what);
        let (ciphers, rest) = rest.split_at_checked(list(rest)?)?;
        let (logins, rest) = rest.split_at_checked(list(rest)?)?;
        let flags = *rest.first().unwrap_or(&0);
        // After the flags: how many keys are known, 16 bytes each, and the cipher for PMF.
        let known = rest.get(2..4).map_or(0, |count| u16::from_le_bytes([count[0], count[1]]) as usize);
        let usual = rest.get(4 + known * 16..).and_then(|rest| rest.get(..4)).is_none_or(|cipher| cipher == CMAC);
        let pmf = flags & PMF != 0 && usual;
        if head[..2] != [1, 0] || !has(ciphers, AES) || flags & NEEDS_PMF != 0 && !pmf {
            return None;
        }
        match &head[2..] {
            cipher if has(logins, PASSWORD) && has(logins, PASSWORD3) && cipher == AES && pmf => Some((Security::Both, true)),
            cipher if has(logins, PASSWORD) && cipher == AES => Some((Security::Wpa2, pmf)),
            cipher if has(logins, PASSWORD) && cipher == TKIP => Some((Security::Wpa2Mixed, pmf)),
            cipher if has(logins, PASSWORD3) && cipher == AES && pmf => Some((Security::Wpa3, true)),
            _ => None,
        }
    };
    read().unwrap_or((Security::Other, false))
}

/// The element with what we choose.
pub fn choice(security: Security, pmf: bool) -> [u8; 22] {
    let mut out = [0; 22];
    out[..4].copy_from_slice(&[ELEMENT, 20, 1, 0]);
    out[4..8].copy_from_slice(if security == Security::Wpa2Mixed { &TKIP } else { &AES });
    out[8..14].copy_from_slice(&[1, 0, 0, 0x0f, 0xac, 4]);
    out[14..20].copy_from_slice(&[1, 0, 0, 0x0f, 0xac, 2]);
    if security == Security::Wpa3 {
        out[19] = PASSWORD3[3];
    }
    out[20] = match (pmf, security) {
        (false, _) => 0,
        (true, Security::Wpa3) => PMF | NEEDS_PMF,
        (true, _) => PMF,
    };
    out
}

/// A key for messages to everybody.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GroupKey {
    pub number: u8,
    pub key: [u8; 32],
    pub length: usize, // 16 for AES, 32 for TKIP
    pub count: [u8; 6], // of the last message that was sent with it
}

/// What to do after a message of the handshake: send the answer, then use the keys.
pub struct Step {
    pub answer: [u8; ANSWER],
    pub length: usize,
    pub own: Option<[u8; 16]>,
    pub group: Option<GroupKey>,
    pub pmf: Option<GroupKey>,
}

/// Longest answer: the fixed part, and our elements.
pub const ANSWER: usize = FIXED + ELEMENTS;
pub const ELEMENTS: usize = 300;

// Places in a message, which begins with a version, a kind and the length of the rest.
const INFO: usize = 5;
const COUNTER: usize = 9;
const NONCE: usize = 17;
const COUNT: usize = 65;
const CHECK: usize = 81;
const LENGTH: usize = 97;
const FIXED: usize = 99;

// Bits in its information.
const PAIR: u16 = 1 << 3;
const NEEDS_ANSWER: u16 = 1 << 7;
const CHECKED: u16 = 1 << 8;
const SECURE: u16 = 1 << 9;
const ENCRYPTED: u16 = 1 << 12;

pub struct Handshake {
    key: [u8; KEY],
    security: (Security, bool), // what the network said in the search
    own: [u8; 6],
    other: [u8; 6],
    our_nonce: [u8; 32],
    their_nonce: [u8; 32],
    keys: [u8; 60], // 16 to check with, 16 to decrypt with, 16 for the data; the rest is not used
    next: [u8; 60], // the same, while nobody has proved yet that the first message was real
    counter: Option<u64>, // of the last message whose check was right
    /// The password was right.
    pub done: bool,
    group: Option<GroupKey>,
    pmf: Option<GroupKey>,
}

impl Handshake {
    /// `own` and `other` are the addresses of the two sides.
    pub fn new(key: [u8; KEY], security: (Security, bool), own: [u8; 6], other: [u8; 6]) -> Handshake {
        let nonce = [0; 32];
        Handshake { key, security, own, other, our_nonce: nonce, their_nonce: nonce, keys: [0; 60], next: [0; 60], counter: None, done: false, group: None, pmf: None }
    }

    /// The number for the ciphers in the messages. 2: HMAC-SHA1 and AES. 0: those that belong to WPA3.
    fn version(&self) -> u16 {
        if self.security.0 == Security::Wpa3 { 0 } else { 2 }
    }

    /// Is this the first message, which begins everything anew?
    pub fn is_first(message: &[u8]) -> bool {
        message.len() >= FIXED && info(message) & (PAIR | NEEDS_ANSWER | CHECKED | SECURE | ENCRYPTED) == PAIR | NEEDS_ANSWER
    }

    /// Handle a message of the access point. `time` makes our random number different each time.
    /// `chosen` is the element that we joined with. None: ignore the message.
    pub fn receive(&mut self, message: &[u8], time: u64, chosen: &[u8]) -> Option<Step> {
        let end = 4 + u16::from_be_bytes([*message.get(2)?, *message.get(3)?]) as usize;
        let message = message.get(..end).filter(|m| m.len() >= FIXED && m[1] == 3 && m[4] == 2)?;
        let info = info(message);
        if info & 7 != self.version() || info & NEEDS_ANSWER == 0 {
            return None;
        }
        let counter = u64::from_be_bytes(message[COUNTER..COUNTER + 8].try_into().ok()?);
        if self.counter.is_some_and(|last| counter <= last) {
            return None; // an old one, sent again by someone
        }
        if Handshake::is_first(message) {
            self.their_nonce.copy_from_slice(&message[NONCE..NONCE + 32]);
            for (i, part) in self.our_nonce.chunks_mut(20).enumerate() {
                let random = hmac(&self.key, [&self.own, &time.to_be_bytes(), &self.their_nonce, &[i as u8]]);
                part.copy_from_slice(&random[..part.len()]);
            }
            self.make_keys();
            return Some(self.answer(message, PAIR | CHECKED, &self.our_nonce, chosen));
        }
        let pair = info & PAIR != 0;
        let keys = if pair { &self.next } else { &self.keys };
        if info & (CHECKED | SECURE | ENCRYPTED) != CHECKED | SECURE | ENCRYPTED || self.check(keys, message) != message[CHECK..CHECK + 16] {
            return None;
        }
        if pair && message[NONCE..NONCE + 32] != self.their_nonce || !pair && !self.done {
            return None;
        }
        // The group's key, and once more how the network is protected.
        let mut data = [0; 512];
        let sent = message.get(FIXED..FIXED + u16::from_be_bytes([message[LENGTH], message[LENGTH + 1]]) as usize)?;
        let data = data.get_mut(..sent.len())?;
        data.copy_from_slice(sent);
        let data = &*unwrap(&keys[16..32], data)?;
        let (kind, pmf) = security(data);
        if pair && (kind.to_join(self.security.0), pmf) != (Some(self.security.0), self.security.1) {
            return None; // someone changed what the network said when we searched
        }
        let (group, pmf) = group_keys(data, &message[COUNT..COUNT + 6]);
        if !pair && group.is_none() {
            return None;
        }
        self.counter = Some(counter);
        let new = pair && (!self.done || self.keys != self.next);
        if pair {
            (self.keys, self.done) = (self.next, true);
        }
        let mut step = self.answer(message, info & PAIR | CHECKED | SECURE, &[0; 32], &[]);
        // The answer may have got lost, and the message comes again. Using the same key anew
        // would start its counter again, which breaks the protection ("KRACK").
        if new {
            step.own = self.keys[32..48].try_into().ok();
        }
        let is_new = |old: Option<GroupKey>, new: &GroupKey| old.is_none_or(|old| (old.number, old.key) != (new.number, new.key));
        if let Some(new) = group.filter(|new| is_new(self.group, new)) {
            (self.group, step.group) = (Some(new), Some(new));
        }
        if let Some(new) = pmf.filter(|new| self.security.1 && is_new(self.pmf, new)) {
            (self.pmf, step.pmf) = (Some(new), Some(new));
        }
        Some(step)
    }

    fn make_keys(&mut self) {
        let (a, b) = (self.own.min(self.other), self.own.max(self.other));
        let (c, d) = (self.our_nonce.min(self.their_nonce), self.our_nonce.max(self.their_nonce));
        let mut seed = [0; 76];
        seed[..6].copy_from_slice(&a);
        seed[6..12].copy_from_slice(&b);
        seed[12..44].copy_from_slice(&c);
        seed[44..].copy_from_slice(&d);
        if self.security.0 == Security::Wpa3 {
            return kdf256(&self.key, b"Pairwise key expansion", &seed, &mut self.next[..48]);
        }
        for (i, part) in self.next.chunks_mut(20).enumerate() {
            part.copy_from_slice(&hmac(&self.key, [b"Pairwise key expansion\0", &seed, &[i as u8], &[]]));
        }
    }

    fn answer(&self, message: &[u8], info: u16, nonce: &[u8; 32], data: &[u8]) -> Step {
        let mut out = [0; ANSWER];
        let data = &data[..data.len().min(ANSWER - FIXED)];
        let length = FIXED + data.len();
        out[..2].copy_from_slice(&[1, 3]);
        out[2..4].copy_from_slice(&(length as u16 - 4).to_be_bytes());
        out[4] = 2;
        out[INFO..INFO + 2].copy_from_slice(&(info | self.version()).to_be_bytes());
        out[COUNTER..NONCE].copy_from_slice(&message[COUNTER..NONCE]);
        out[NONCE..NONCE + 32].copy_from_slice(nonce);
        out[LENGTH..FIXED].copy_from_slice(&(data.len() as u16).to_be_bytes());
        out[FIXED..length].copy_from_slice(data);
        let keys = if info & SECURE == 0 { &self.next } else { &self.keys };
        let sum = self.check(keys, &out[..length]);
        out[CHECK..CHECK + 16].copy_from_slice(&sum);
        Step { answer: out, length, own: None, group: None, pmf: None }
    }

    fn check(&self, keys: &[u8; 60], message: &[u8]) -> [u8; 16] {
        let parts = [&message[..CHECK], &[0; 16], &message[CHECK + 16..], &[]];
        if self.security.0 == Security::Wpa3 {
            return cmac(&keys[..16], &parts);
        }
        let sum = hmac(&keys[..16], parts);
        core::array::from_fn(|i| sum[i])
    }
}

fn info(message: &[u8]) -> u16 {
    u16::from_be_bytes([message[INFO], message[INFO + 1]])
}

/// The key for messages to everybody, and the one for PMF.
fn group_keys(mut data: &[u8], count: &[u8]) -> (Option<GroupKey>, Option<GroupKey>) {
    let make = |number, bytes: &[u8], count: &[u8]| {
        let mut key = [0; 32];
        key.get_mut(..bytes.len()).filter(|_| matches!(bytes.len(), 16 | 32))?.copy_from_slice(bytes);
        Some(GroupKey { number, key, length: bytes.len(), count: count.try_into().ok()? })
    };
    let (mut group, mut pmf) = (None, None);
    while let [kind, length, rest @ ..] = data {
        let Some(content) = rest.get(..*length as usize) else { break };
        match content {
            [0, 0x0f, 0xac, 1, number, _, bytes @ ..] if *kind == 0xdd => group = make(number & 3, bytes, count),
            [0, 0x0f, 0xac, 9, number @ (4 | 5), 0, rest @ ..] if *kind == 0xdd && rest.len() == 22 => pmf = make(*number, &rest[6..], &rest[..6]),
            _ => {}
        }
        data = &rest[content.len()..];
    }
    (group, pmf)
}
