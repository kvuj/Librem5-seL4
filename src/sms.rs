//! Text messages as the modem gives and takes them ("PDU"): packed letters, in one part or several. No hardware, so it is
//! tested on a computer (tests/modem.rs). Our letters are ASCII: others become the nearest one.
//! Sources: 3GPP TS 23.040 (messages) and 23.038 (letters).

/// A short text of letters.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Letters<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Letters<N> {
    pub const EMPTY: Self = Letters { bytes: [0; N], len: 0 };

    pub fn new(text: &str) -> Self {
        let mut letters = Self::EMPTY;
        text.bytes().for_each(|c| letters.push(c));
        letters
    }
    /// What does not fit is dropped.
    pub fn push(&mut self, c: u8) {
        if self.len < N {
            self.bytes[self.len] = if c == b'\n' || (b' '..=b'~').contains(&c) { c } else { b'?' };
            self.len += 1;
        }
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

pub type Number = Letters<24>;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// The network says that there is a message with pictures (MMS).
    Pictures,
    /// Something for a program.
    Other,
}

#[derive(Clone, Copy)]
pub struct Sms {
    pub from: Number,
    /// As the sender's network counts: 2026-12-29 23:59.
    pub time: Letters<16>,
    pub text: Letters<160>,
    pub kind: Kind,
    /// Of a long text: which one, how many parts, and which part this is, from 1.
    pub part: (u16, u8, u8),
}

/// The usual letters by their numbers, as near as ASCII has them.
const USUAL: [u8; 128] = *b"@L$YeeuioC\nOo\rAa?_?????????\x1bAasE !\"#?%&'()*+,-./0123456789:;<=>?!ABCDEFGHIJKLMNOPQRSTUVWXYZAONUS?abcdefghijklmnopqrstuvwxyzaonua";
/// Those that need two, and the second.
const MORE: [(u8, u8); 9] = [(b'^', 0x14), (b'{', 0x28), (b'}', 0x29), (b'\\', 0x2f), (b'[', 0x3c), (b'~', 0x3d), (b']', 0x3e), (b'|', 0x40), (b'E', 0x65)];
/// Unicode from 0xc0 on.
const LATIN: [u8; 64] = *b"AAAAAAACEEEEIIIIDNOOOOOxOUUUUYTsaaaaaaaceeeeiiiidnooooo/ouuuuyty";

fn plain(c: u16) -> u8 {
    match c {
        0x0a | 0x20..=0x7e => c as u8,
        0x0d | 0xa0 | 0x202f => b' ',
        0xc0..=0xff => LATIN[c as usize - 0xc0],
        0x152 => b'O',
        0x153 => b'o',
        0x2013 | 0x2014 => b'-',
        0x2018 | 0x2019 => b'\'',
        0x201c | 0x201d | 0xab | 0xbb => b'"',
        0x2026 => b'.',
        0x20ac => b'E',
        _ => b'?',
    }
}

/// Letter `i` of those that are packed into 7 bits each.
fn unpack(data: &[u8], i: usize) -> Option<u8> {
    let (at, shift) = (i * 7 / 8, i * 7 % 8);
    let two = *data.get(at)? as u16 | (*data.get(at + 1).unwrap_or(&0) as u16) << 8;
    Some((two >> shift) as u8 & 0x7f)
}

/// Letters `from..to`.
fn usual<const N: usize>(data: &[u8], from: usize, to: usize) -> Letters<N> {
    let mut text = Letters::EMPTY;
    let mut second = false;
    for c in (from..to).map_while(|i| unpack(data, i)) {
        match c {
            0x1b => second = true,
            _ if second => {
                second = false;
                text.push(MORE.iter().find(|(_, code)| *code == c).map_or(b'?', |(letter, _)| *letter));
            }
            0x0d => {}
            _ => text.push(USUAL[c as usize]),
        }
    }
    text
}

/// `digits` of them, two in a byte.
fn number(kind: u8, digits: usize, data: &[u8]) -> Number {
    if kind >> 4 & 7 == 5 {
        return usual(data, 0, digits * 4 / 7); // a name
    }
    let mut number = Number::new(if kind >> 4 & 7 == 1 { "+" } else { "" });
    for i in 0..digits {
        let digit = data[i / 2] >> (i % 2 * 4) & 15;
        number.push(b"0123456789*#abc?"[digit as usize]);
    }
    number
}

/// Understand a message that has arrived, from the letters 0 to F.
pub fn read(hex: &str) -> Option<Sms> {
    let mut buffer = [0; 200];
    let length = hex.len() / 2;
    for (i, to) in buffer.get_mut(..length)?.iter_mut().enumerate() {
        *to = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    let data = &buffer[..length];
    let data = data.get(1 + *data.first()? as usize..)?; // without the message center
    let (first, digits, from) = (*data.first()?, *data.get(1)? as usize, *data.get(2)?);
    if first & 3 != 0 {
        return None; // not one that arrives
    }
    let end = 3 + digits.div_ceil(2);
    let from = number(from, digits, data.get(3..end)?);
    let head = data.get(end..end + 10)?;
    let mut time = Letters::EMPTY;
    "20".bytes().for_each(|c| time.push(c));
    for (i, &two) in head[2..7].iter().enumerate() {
        time.push(b'0' + (two & 15) % 10);
        time.push(b'0' + (two >> 4) % 10);
        if i < 4 {
            time.push(b"-- :"[i]);
        }
    }
    let alphabet = match head[1] >> 4 {
        0..=3 => head[1] >> 2 & 3,
        14 => 2,
        15 => head[1] >> 2 & 1,
        _ => 0,
    };
    let (count, content) = (head[9] as usize, data.get(end + 10..)?);

    // What is before the text: which part it is, or which program it is for.
    let (mut part, mut kind, mut before) = ((0, 1, 1), if alphabet == 1 { Kind::Other } else { Kind::Text }, 0);
    if first & 0x40 != 0 {
        before = 1 + *content.first()? as usize;
        let mut rest = content.get(1..before)?;
        while let [what, size, more @ ..] = rest {
            let value = more.get(..*size as usize)?;
            match (what, value) {
                (0, &[id, total, number]) => part = (id as u16, total, number),
                (8, &[high, low, total, number]) => part = ((high as u16) << 8 | low as u16, total, number),
                (5, &[0x0b, 0x84, ..]) => kind = Kind::Pictures,
                _ => {}
            }
            rest = &more[*size as usize..];
        }
    }
    let mut text = Letters::EMPTY;
    match alphabet {
        0 => text = usual(content, (before * 8).div_ceil(7), count),
        2 => {
            for two in content.get(before..count.min(content.len()))?.chunks_exact(2) {
                let c = u16::from_be_bytes([two[0], two[1]]);
                // A sign of two numbers is one sign.
                if !(0xdc00..0xe000).contains(&c) {
                    text.push(plain(c));
                }
            }
        }
        _ => {}
    }
    Some(Sms { from, time, text, kind, part })
}

/// The numbers for a letter: one, or two.
fn codes(c: u8) -> (Option<u8>, u8) {
    if let Some((_, code)) = MORE.iter().find(|(letter, _)| *letter == c && c != b'E') {
        return (Some(0x1b), *code);
    }
    // The first with this look may be another letter: these have their own number.
    let own = match c { b' '..=b'#' | b'%'..=b'?' | b'A'..=b'Z' | b'a'..=b'z' => Some(c), b'$' => Some(2), b'@' => Some(0), b'_' => Some(17), b'\n' => Some(10), b'`' => Some(b'\''), _ => None };
    (None, own.unwrap_or(b'?'))
}

const ALONE: usize = 160;
const TOGETHER: usize = 153; // letters in each of several parts

/// Letters from `start` that fit into one part, and how many numbers they are.
fn part_end(text: &[u8], start: usize, room: usize) -> (usize, usize) {
    let (mut at, mut used) = (start, 0);
    while let Some(&c) = text.get(at) {
        let size = 1 + codes(c).0.is_some() as usize;
        if used + size > room {
            break;
        }
        used += size;
        at += 1;
    }
    (at, used)
}

/// How many parts a text needs.
pub fn parts(text: &str) -> usize {
    let text = text.as_bytes();
    if part_end(text, 0, ALONE).0 == text.len() {
        return 1;
    }
    let (mut at, mut count) = (0, 0);
    while at < text.len() {
        at = part_end(text, at, TOGETHER).0;
        count += 1;
    }
    count
}

/// Only what is dialed.
pub fn dialed(number: &str) -> Number {
    let mut clean = Number::EMPTY;
    number.bytes().filter(|c| c.is_ascii_digit() || b"*#".contains(c) || *c == b'+' && clean_start(number)).for_each(|c| clean.push(c));
    clean
}

fn clean_start(number: &str) -> bool {
    number.trim_start().starts_with('+')
}

/// Part `part` (from 0) of a text, as letters 0 to F, and the length that the modem wants to know. `id` is the same for
/// all parts.
pub fn write(to: &str, text: &str, id: u8, part: usize) -> Option<(Letters<360>, usize)> {
    let to = dialed(to);
    let digits = to.as_str().trim_start_matches('+').as_bytes();
    if digits.is_empty() || digits.len() > 20 {
        return None;
    }
    let total = parts(text);
    let text = text.as_bytes();
    let room = if total == 1 { ALONE } else { TOGETHER };
    let start = (0..part).fold(0, |at, _| part_end(text, at, room).0);
    let (end, used) = part_end(text, start, room);

    let mut data = [0; 180];
    let mut length = 0;
    let mut add = |byte: u8| {
        data[length] = byte;
        length += 1;
    };
    let several = total > 1;
    [0, 1 | (several as u8) << 6, 0, digits.len() as u8, if to.as_str().starts_with('+') { 0x91 } else { 0x81 }].into_iter().for_each(&mut add);
    let code = |c: u8| match c { b'*' => 10, b'#' => 11, _ => c - b'0' };
    digits.chunks(2).for_each(|two| add(code(two[0]) | two.get(1).map_or(15, |&c| code(c)) << 4));
    add(0);
    add(0);
    // The six bytes before the text take the room of seven letters.
    let before = if several { 7 } else { 0 };
    add((before + used) as u8);
    let body = length;
    if several {
        data[body..body + 6].copy_from_slice(&[5, 0, 3, id, total as u8, part as u8 + 1]);
    }
    let mut i = before;
    let mut pack = |c: u8| {
        let (at, shift) = (body + i * 7 / 8, i * 7 % 8);
        let two = (c as u16) << shift;
        data[at] |= two as u8;
        data[at + 1] |= (two >> 8) as u8;
        i += 1;
    };
    for &c in &text[start..end] {
        let (first, code) = codes(c);
        first.into_iter().for_each(&mut pack);
        pack(code);
    }
    let length = body + ((before + used) * 7).div_ceil(8);
    let mut hex = Letters::EMPTY;
    for byte in &data[..length] {
        [byte >> 4, byte & 15].into_iter().for_each(|half| hex.push(b"0123456789ABCDEF"[half as usize]));
    }
    Some((hex, length - 1))
}
