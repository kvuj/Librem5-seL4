//! A private connection to a server on the internet: TLS 1.3 or, for older servers, 1.2. Only one way
//! of each, which nearly all servers know: AES-128-GCM with SHA-256, P-256 for the keys; certificates: cert.rs.
//! No hardware, so it is tested on a computer against OpenSSL (tests/tls.rs).
//! Sources: RFC 8446; for 1.2 RFC 5246, 5288, 7627; NIST SP 800-38D (GCM).

use crate::cert;
use crate::sae::{key_pair, secret};
use crate::wpa::{hmac256, sha256, Aes};

/// What carries the bytes (tcp.rs).
pub trait Stream {
    fn write(&mut self, data: &[u8]) -> Option<()>;
    /// Wait until there is something. None or 0: there will be nothing more.
    fn read(&mut self, out: &mut [u8]) -> Option<usize>;
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Error {
    /// The connection broke.
    Lost,
    /// The server knows no way that we know, or says something wrong.
    Strange(u32),
    /// It could not prove who it is.
    NotTrusted,
}
use Error::*;

/// AES-GCM for one direction.
struct Seal {
    aes: Aes,
    start: [u8; 12],
    count: u64,
    table: [u128; 16], // the hash key times each 4-bit number
    old: bool, // TLS 1.2
}

impl Seal {
    fn new(secret: &[u8; 32]) -> Seal {
        let (mut key, mut start) = ([0; 16], [0; 12]);
        expand(secret, b"key", &[], &mut key);
        expand(secret, b"iv", &[], &mut start);
        Seal::with(&key, start, false)
    }

    fn with(key: &[u8; 16], start: [u8; 12], old: bool) -> Seal {
        let aes = Aes::new(key);
        let mut hash = [0; 16];
        aes.encrypt(&mut hash);
        let mut table = [0; 16];
        table[8] = u128::from_be_bytes(hash);
        for i in [4, 2, 1] {
            let v: u128 = table[i * 2];
            table[i] = v >> 1 ^ if v & 1 != 0 { 0xe1 << 120 } else { 0 };
        }
        for i in 1..16usize {
            table[i] = (0..4).filter(|bit| i >> bit & 1 != 0).fold(0, |sum, bit| sum ^ table[1 << bit]);
        }
        Seal { aes, start, count: 0, table, old }
    }

    fn mix(&self, sum: u128) -> u128 {
        const BACK: [u128; 16] = {
            let mut out = [0; 16];
            let mut i = 0;
            while i < 16 {
                let (mut v, mut n) = (i as u128, 0);
                while n < 4 {
                    v = v >> 1 ^ if v & 1 != 0 { 0xe1 << 120 } else { 0 };
                    n += 1;
                }
                out[i] = v;
                i += 1;
            }
            out
        };
        (0..32).fold(0, |z: u128, i| (z >> 4 ^ BACK[z as usize & 15]) ^ self.table[(sum >> (i * 4)) as usize & 15])
    }

    /// The check value of encrypted data and what belongs to it, at most 16 bytes.
    fn check(&self, head: &[u8], data: &[u8], place: &[u8; 16]) -> [u8; 16] {
        let block = |part: &[u8]| u128::from_be_bytes(core::array::from_fn(|i| *part.get(i).unwrap_or(&0)));
        let sum = data.chunks(16).fold(self.mix(block(head)), |sum, part| self.mix(sum ^ block(part)));
        let sum = self.mix(sum ^ ((head.len() as u128 * 8) << 64 | data.len() as u128 * 8));
        let mut mask = *place;
        self.aes.encrypt(&mut mask);
        (sum ^ u128::from_be_bytes(mask)).to_be_bytes()
    }

    /// Where the counter for the next message begins.
    fn place(&mut self) -> [u8; 16] {
        let mut place = [0; 16];
        place[..12].copy_from_slice(&self.start);
        place[4..12].iter_mut().zip(self.count.to_be_bytes()).for_each(|(byte, count)| *byte ^= count);
        place[15] = 1;
        self.count += 1;
        place
    }

    fn change(&self, place: &[u8; 16], data: &mut [u8]) {
        for (i, part) in data.chunks_mut(16).enumerate() {
            let mut mask = *place;
            mask[12..].copy_from_slice(&(i as u32 + 2).to_be_bytes());
            self.aes.encrypt(&mut mask);
            part.iter_mut().zip(mask).for_each(|(byte, mask)| *byte ^= mask);
        }
    }

    fn close(&mut self, head: &[u8; 5], data: &mut [u8]) -> [u8; 16] {
        let old = self.old_head(head, data.len());
        let place = self.place();
        self.change(&place, data);
        self.check(if self.old { &old } else { head }, data, &place)
    }

    /// In TLS 1.2 the count and the length without additions belong to the data.
    fn old_head(&self, head: &[u8; 5], length: usize) -> [u8; 13] {
        let mut out = [0; 13];
        out[..8].copy_from_slice(&self.count.to_be_bytes());
        out[8..11].copy_from_slice(&head[..3]);
        out[11..].copy_from_slice(&(length as u16).to_be_bytes());
        out
    }

    /// The last 16 bytes are the check value.
    fn open<'a>(&mut self, head: &[u8; 5], data: &'a mut [u8]) -> Option<&'a mut [u8]> {
        // In TLS 1.2 the other side says where its counter begins.
        let (own, data) = data.split_at_mut_checked(if self.old { 8 } else { 0 })?;
        let (data, check) = data.split_at_mut_checked(data.len().checked_sub(16)?)?;
        let old = self.old_head(head, data.len());
        let mut place = self.place();
        place[4..4 + own.len()].copy_from_slice(own);
        if self.check(if self.old { &old } else { head }, data, &place).iter().zip(check).fold(0, |all, (a, b)| all | (a ^ *b)) != 0 {
            return None;
        }
        self.change(&place, data);
        Some(data)
    }
}

/// HKDF-Expand-Label, for at most 32 bytes.
fn expand(secret: &[u8; 32], label: &[u8], context: &[u8], out: &mut [u8]) {
    let mut head = [0; 24];
    head[1] = out.len() as u8;
    head[2] = 6 + label.len() as u8;
    head[3..9].copy_from_slice(b"tls13 ");
    head[9..9 + label.len()].copy_from_slice(label);
    let head = &head[..9 + label.len()];
    let long = hmac256(secret, [head, &[context.len() as u8], context, &[1]]);
    out.copy_from_slice(&long[..out.len()]);
}

fn derive(secret: &[u8; 32], label: &[u8], context: &[u8; 32]) -> [u8; 32] {
    let mut out = [0; 32];
    expand(secret, label, context, &mut out);
    out
}

fn extract(salt: &[u8; 32], data: &[u8; 32]) -> [u8; 32] {
    hmac256(salt, [data, &[], &[], &[]])
}

/// The same purpose in TLS 1.2 ("PRF").
fn old_expand(secret: &[u8], label: &[u8], [a, b]: [&[u8]; 2], out: &mut [u8]) {
    let mut chain = hmac256(secret, [label, a, b, &[]]);
    for part in out.chunks_mut(32) {
        part.copy_from_slice(&hmac256(secret, [&chain, label, a, b])[..part.len()]);
        chain = hmac256(secret, [&chain, &[], &[], &[]]);
    }
}

const RECORD: usize = 16384 + 256;
const TALK: usize = 16384;

// Kinds of records.
const CHANGE: u8 = 20; // means nothing any more
const ALERT: u8 = 21;
const LOGIN: u8 = 22;
const DATA: u8 = 23;

/// The large buffers, to be kept in one place.
pub struct Memory {
    record: [u8; 5 + RECORD],
    talk: [u8; TALK], // all messages of the login
}

impl Memory {
    pub const NEW: Memory = Memory { record: [0; 5 + RECORD], talk: [0; TALK] };
}

pub struct Tls<'a, S> {
    pub stream: S,
    memory: &'a mut Memory,
    seals: Option<(Seal, Seal)>, // ours and the server's
    /// What has arrived and was not read yet, in `memory.record`.
    ready: (usize, usize),
}

/// Writes one after the other; for our first message.
struct Out<'a>(&'a mut [u8], usize);

impl Out<'_> {
    fn put(&mut self, data: &[u8]) {
        self.0[self.1..self.1 + data.len()].copy_from_slice(data);
        self.1 += data.len();
    }
    fn half(&mut self, number: usize) {
        self.put(&(number as u16).to_be_bytes());
    }
}

/// Reads one after the other.
struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (first, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(first)
    }
    /// A number with so many bytes.
    fn number(&mut self, bytes: usize) -> Option<usize> {
        Some(self.take(bytes)?.iter().fold(0, |sum, &byte| sum << 8 | byte as usize))
    }
    /// A part that has its length before it.
    fn part(&mut self, bytes: usize) -> Option<&'a [u8]> {
        let length = self.number(bytes)?;
        self.take(length)
    }
}

/// Our first message.
fn hello(out: &mut [u8], host: &str, random: &[u8; 64], point: &[u8; 64]) -> usize {
    let mut out = Out(out, 4);
    out.put(&[3, 3]);
    out.put(&random[..32]);
    out.put(&[32]);
    out.put(&random[32..]); // a session, only for old devices on the way
    out.put(&[0, 8, 0x13, 0x01, 0xc0, 0x2b, 0xc0, 0x2f, 0, 0xff, 1, 0]); // the last one: no second login later
    let start = out.1;
    out.half(0);
    out.half(0); // the server's name
    out.half(host.len() + 5);
    out.half(host.len() + 3);
    out.put(&[0]);
    out.half(host.len());
    out.put(host.as_bytes());
    out.put(&[0, 10, 0, 4, 0, 2, 0, 23]); // P-256
    out.put(&[0, 13, 0, 12, 0, 10]); // signatures
    [cert::EC_SHA256, cert::PSS_SHA256, cert::RSA_SHA256, cert::EC_SHA384, cert::RSA_SHA384].iter().for_each(|way| out.put(way));
    out.put(&[0, 16, 0, 11, 0, 9, 8]);
    out.put(b"http/1.1");
    out.put(&[0, 43, 0, 5, 4, 3, 4, 3, 3]); // TLS 1.3 or 1.2
    out.put(&[0, 23, 0, 0, 0, 11, 0, 2, 1, 0]); // for 1.2: keys depend on the whole login; how points are written
    out.put(&[0, 51, 0, 71, 0, 69, 0, 23, 0, 65, 4]);
    out.put(point);
    let length = out.1;
    out.0[start..start + 2].copy_from_slice(&((length - start - 2) as u16).to_be_bytes());
    out.0[..4].copy_from_slice(&[1, 0, ((length - 4) >> 8) as u8, (length - 4) as u8]);
    length
}

/// The server's choice, from its first message.
enum Choice<'a> {
    New(&'a [u8; 64]), // TLS 1.3, and its point
    Old,
}

fn choice(message: &[u8]) -> Option<Choice<'_>> {
    let mut message = In(message);
    if message.take(2)? != [3, 3] {
        return None;
    }
    let random = message.take(32)?;
    if random[..4] == [0xcf, 0x21, 0xad, 0x74] {
        return None; // it wants another kind of key
    }
    message.part(1)?;
    let old = match message.take(3)? {
        [0x13, 0x01, 0] => false,
        [0xc0, 0x2b | 0x2f, 0] => true,
        _ => return None,
    };
    // It could do better: somebody on the way has changed our first message.
    if old && random[24..31] == *b"DOWNGRD" {
        return None;
    }
    let mut extensions = In(message.part(2)?);
    let (mut point, mut new, mut whole) = (None, false, false);
    while !extensions.0.is_empty() {
        let kind = extensions.number(2)?;
        let content = extensions.part(2)?;
        match kind {
            23 => whole = true,
            43 => new = content == [3, 4],
            51 => point = content.strip_prefix(&[0, 23, 0, 65, 4])?.first_chunk(),
            _ => {}
        }
    }
    match (old, new) {
        (false, true) => point.map(Choice::New),
        (true, false) if whole => Some(Choice::Old),
        _ => None,
    }
}

/// A certificate message: the certificates one after the other.
fn certificates(message: &[u8], old: bool) -> Option<impl Iterator<Item = &[u8]>> {
    let mut message = In(message);
    if !old {
        message.part(1)?;
    }
    let mut list = In(message.part(3)?);
    Some(core::iter::from_fn(move || {
        let certificate = list.part(3)?;
        if !old {
            list.part(2)?;
        }
        Some(certificate)
    }))
}

impl<'a, S: Stream> Tls<'a, S> {
    /// Log in to `host`. `random` must be known to nobody and new each time; `now` is
    /// YYYYMMDDhhmmss in UTC, `roots` whom we trust, see cert.rs.
    pub fn connect(stream: S, memory: &'a mut Memory, host: &str, random: &[u8; 96], now: u64, roots: &[u8]) -> Result<Tls<'a, S>, Error> {
        let (seed, rest) = random.split_first_chunk().ok_or(Strange(0))?;
        let (number, point) = key_pair(seed).ok_or(Strange(0))?;
        let mut tls = Tls { stream, memory, seals: None, ready: (0, 0) };
        if host.len() > 200 {
            return Err(Strange(0));
        }
        let mut length = hello(&mut tls.memory.talk, host, rest.first_chunk().ok_or(Strange(0))?, &point);
        let mut head = [LOGIN, 3, 1, 0, 0];
        head[3..].copy_from_slice(&(length as u16).to_be_bytes());
        let mut first = [0; 600];
        first[..5].copy_from_slice(&head);
        first[5..5 + length].copy_from_slice(&tls.memory.talk[..length]);
        tls.stream.write(&first[..5 + length]).ok_or(Lost)?;

        let (from, to) = tls.message(&mut length, 2)?;
        let theirs = match choice(&tls.memory.talk[from..to]).ok_or(Strange(2))? {
            Choice::New(theirs) => theirs,
            Choice::Old => return tls.connect_old(length, host, (&number, &point), now, roots),
        };
        let shared = secret(&number, theirs).ok_or(Strange(2))?;
        let none = sha256(&[]);
        let early = extract(&[0; 32], &[0; 32]);
        let handshake = extract(&derive(&early, b"derived", &none), &shared);
        let so_far = sha256(&[&tls.memory.talk[..to]]);
        if to != length {
            return Err(Strange(3)); // more in the same message, but not encrypted
        }
        let (own, other) = (derive(&handshake, b"c hs traffic", &so_far), derive(&handshake, b"s hs traffic", &so_far));
        tls.seals = Some((Seal::new(&own), Seal::new(&other)));

        tls.message(&mut length, 8)?;
        let (from, to) = tls.message(&mut length, 11)?;
        let so_far = sha256(&[&tls.memory.talk[..to]]);
        let chain = (from, to);
        let (from, to) = tls.message(&mut length, 15)?;
        let talk = &tls.memory.talk;
        let list = certificates(&talk[chain.0..chain.1], false).ok_or(Strange(11))?;
        let key = cert::check(list, host, now, roots).ok_or(NotTrusted)?;
        let signed: [&[u8]; 3] = [&[b' '; 64], b"TLS 1.3, server CertificateVerify\0", &so_far];
        let (way, rest) = talk[from..to].split_first_chunk().ok_or(Strange(15))?;
        let signature = In(rest).part(2).filter(|_| key.fits(*way)).ok_or(Strange(15))?;
        if !key.signed(*way, &signed, signature) {
            return Err(NotTrusted);
        }

        let finished = |secret: &[u8; 32], so_far: &[u8; 32]| {
            let mut key = [0; 32];
            expand(secret, b"finished", &[], &mut key);
            hmac256(&key, [so_far, &[], &[], &[]])
        };
        let so_far = sha256(&[&talk[..to]]);
        let (from, to) = tls.message(&mut length, 20)?;
        if tls.memory.talk[from..to] != finished(&other, &so_far) || to != length {
            return Err(NotTrusted);
        }
        let so_far = sha256(&[&tls.memory.talk[..to]]);
        let main = extract(&derive(&handshake, b"derived", &none), &[0; 32]);
        let mut answer = [0; 36];
        answer[..4].copy_from_slice(&[20, 0, 0, 32]);
        answer[4..].copy_from_slice(&finished(&own, &so_far));
        tls.stream.write(&[CHANGE, 3, 3, 0, 1, 1]).ok_or(Lost)?;
        tls.send(LOGIN, &answer)?;
        tls.seals = Some((Seal::new(&derive(&main, b"c ap traffic", &so_far)), Seal::new(&derive(&main, b"s ap traffic", &so_far))));
        tls.ready = (0, 0);
        Ok(tls)
    }

    /// The rest of the login with TLS 1.2. The first two messages are in `talk`.
    fn connect_old(mut self, mut length: usize, host: &str, (number, point): (&[u8; 32], &[u8; 64]), now: u64, roots: &[u8]) -> Result<Tls<'a, S>, Error> {
        // Both messages have their random number at the same place. Ours has ended where the server's begins.
        let hello = 4 + ((self.memory.talk[2] as usize) << 8 | self.memory.talk[3] as usize);
        let random = |at: usize| -> [u8; 32] { core::array::from_fn(|i| self.memory.talk[at + 6 + i]) };
        let (ours, server) = (random(0), random(hello));

        let chain = self.message(&mut length, 11)?;
        let (from, to) = self.message(&mut length, 12)?;
        let (_, end) = self.message(&mut length, 14)?;
        let talk = &mut self.memory.talk;
        let list = certificates(&talk[chain.0..chain.1], true).ok_or(Strange(11))?;
        let key = cert::check(list, host, now, roots).ok_or(NotTrusted)?;
        let (offer, rest) = talk[from..to].split_at_checked(69).ok_or(Strange(12))?;
        let theirs = offer.strip_prefix(&[3, 0, 23, 65, 4]).and_then(|point| point.first_chunk()).ok_or(Strange(12))?;
        let (way, rest) = rest.split_first_chunk().ok_or(Strange(12))?;
        let signature = In(rest).part(2).ok_or(Strange(12))?;
        if !key.signed(*way, &[&ours, &server, offer], signature) {
            return Err(NotTrusted);
        }
        let shared = secret(number, theirs).ok_or(Strange(2))?;
        const POINT: usize = 70;
        const FINISHED: usize = 16;
        if end != length || end + POINT + FINISHED > TALK {
            return Err(Strange(3));
        }

        let mut first = [0; 5 + POINT];
        first[..10].copy_from_slice(&[LOGIN, 3, 3, 0, POINT as u8, 16, 0, 0, 66, 65]);
        first[10] = 4;
        first[11..].copy_from_slice(point);
        talk[length..length + POINT].copy_from_slice(&first[5..]);
        length += POINT;
        let (mut main, mut keys) = ([0; 48], [0; 40]);
        old_expand(&shared, b"extended master secret", [&sha256(&[&talk[..length]]), &[]], &mut main);
        old_expand(&main, b"key expansion", [&server, &ours], &mut keys);
        let seal = |key: usize, start: usize| {
            Seal::with(&core::array::from_fn(|i| keys[key + i]), core::array::from_fn(|i| if i < 4 { keys[start + i] } else { 0 }), true)
        };
        let finished = |label: &[u8], so_far: &[u8]| {
            let mut out = [20, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            old_expand(&main, label, [&sha256(&[so_far]), &[]], &mut out[4..]);
            out
        };
        let answer: [u8; FINISHED] = finished(b"client finished", &talk[..length]);
        talk[length..length + FINISHED].copy_from_slice(&answer);
        length += FINISHED;
        let wanted = finished(b"server finished", &talk[..length]);
        self.stream.write(&first).ok_or(Lost)?;
        self.stream.write(&[CHANGE, 3, 3, 0, 1, 1]).ok_or(Lost)?;
        self.seals = Some((seal(0, 32), seal(16, 36)));
        self.send(LOGIN, &answer)?;
        self.ready.0 = length;
        let (from, to) = self.message(&mut length, 20)?;
        if self.memory.talk[from..to] != wanted[4..] || to != length {
            return Err(NotTrusted);
        }
        self.ready = (0, 0);
        Ok(self)
    }

    /// The next message of the login, which must be of this kind: where its content is in `talk`.
    fn message(&mut self, length: &mut usize, kind: u8) -> Result<(usize, usize), Error> {
        // `ready.0` is where it begins, as long as the login goes on.
        let start = if self.ready.0 == 0 { *length } else { self.ready.0 };
        loop {
            let have = *length - start;
            if have >= 4 {
                let head = &self.memory.talk[start..start + 4];
                let end = start + 4 + ((head[1] as usize) << 16 | (head[2] as usize) << 8 | head[3] as usize);
                if head[0] != kind || end > TALK {
                    return Err(Strange(100 + head[0] as u32));
                }
                if end <= *length {
                    self.ready.0 = end;
                    return Ok((start + 4, end));
                }
            }
            let (LOGIN, from, to) = self.record()? else { return Err(Strange(1)) };
            let room = self.memory.talk.get_mut(*length..*length + to - from).ok_or(Strange(1))?;
            room.copy_from_slice(&self.memory.record[from..to]);
            *length += to - from;
        }
    }

    fn fill(&mut self, from: usize, to: usize) -> Result<(), Error> {
        let mut at = from;
        while at < to {
            match self.stream.read(&mut self.memory.record[at..to]) {
                Some(count) if count > 0 => at += count,
                _ => return Err(Lost),
            }
        }
        Ok(())
    }

    /// The next record: its kind, and where its content is in `record`.
    fn record(&mut self) -> Result<(u8, usize, usize), Error> {
        loop {
            self.fill(0, 5)?;
            let head: [u8; 5] = core::array::from_fn(|i| self.memory.record[i]);
            let length = (head[3] as usize) << 8 | head[4] as usize;
            if length > RECORD || head[1] != 3 {
                return Err(Strange(4));
            }
            self.fill(5, 5 + length)?;
            let data = &mut self.memory.record[5..5 + length];
            match (head[0], &mut self.seals) {
                (CHANGE, _) => continue,
                (kind, Some((_, seal))) if seal.old => {
                    let end = 13 + seal.open(&head, data).ok_or(Strange(5))?.len();
                    match kind {
                        ALERT => return Err(Lost),
                        DATA if end == 13 => continue,
                        _ => return Ok((kind, 13, end)),
                    }
                }
                (DATA, Some((_, seal))) => {
                    let data = seal.open(&head, data).ok_or(Strange(5))?;
                    // The kind is the last byte that is not 0.
                    let end = data.iter().rposition(|&byte| byte != 0).ok_or(Strange(6))?;
                    if data[end] == ALERT {
                        return Err(Lost);
                    }
                    return Ok((data[end], 5, 5 + end));
                }
                (ALERT, _) => return Err(Strange(1000 + *data.get(1).unwrap_or(&0) as u32)),
                (kind, None) => return Ok((kind, 5, 5 + length)),
                _ => return Err(Strange(7)),
            }
        }
    }

    fn send(&mut self, kind: u8, data: &[u8]) -> Result<(), Error> {
        let Some((seal, _)) = &mut self.seals else { return Err(Lost) };
        for part in data.chunks(1024) {
            if seal.old {
                let mut out = [0; 13 + 1024 + 16];
                let length = part.len() + 24;
                let head = [kind, 3, 3, (length >> 8) as u8, length as u8];
                out[..5].copy_from_slice(&head);
                out[5..13].copy_from_slice(&seal.count.to_be_bytes());
                let (data, end) = out[13..].split_at_mut(part.len());
                data.copy_from_slice(part);
                end[..16].copy_from_slice(&seal.close(&head, data));
                self.stream.write(&out[..5 + length]).ok_or(Lost)?;
                continue;
            }
            let mut out = [0; 5 + 1024 + 17];
            let length = part.len() + 17;
            let head = [DATA, 3, 3, (length >> 8) as u8, length as u8];
            out[..5].copy_from_slice(&head);
            out[5..5 + part.len()].copy_from_slice(part);
            out[5 + part.len()] = kind;
            let check = seal.close(&head, &mut out[5..6 + part.len()]);
            out[6 + part.len()..5 + length].copy_from_slice(&check);
            self.stream.write(&out[..5 + length]).ok_or(Lost)?;
        }
        Ok(())
    }

    pub fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        self.send(DATA, data)
    }

    /// Wait for data. It is never empty.
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        while self.ready.0 == self.ready.1 {
            let (kind, from, to) = self.record()?;
            match kind {
                DATA => self.ready = (from, to),
                // Tickets for the next time, which we do not use. New keys (24) are for much more data.
                LOGIN if self.memory.record[from] == 4 => {}
                _ => return Err(Strange(8)),
            }
        }
        let (from, to) = self.ready;
        let count = out.len().min(to - from);
        out[..count].copy_from_slice(&self.memory.record[from..from + count]);
        self.ready.0 += count;
        Ok(count)
    }
}
