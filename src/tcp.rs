//! Connections to servers on the internet (TCP), one at a time and only from us, and the addresses that
//! belong to their names. No hardware, so it is tested on a computer (tests/tcp.rs).
//! Sources: RFC 9293, 1035.
//!
//! Every function waits until it is done.

use crate::net::{half, named, question, sum, Address, NAME_PORT, PROGRAMS};
use crate::tls::Stream;

/// What carries packets (IP, at most `PACKET` bytes). They may get lost.
pub trait Link {
    fn send(&mut self, packet: &[u8]);
    /// Wait a moment for a packet, not longer than about 250 ms. 0: there is none.
    fn receive(&mut self, out: &mut [u8; PACKET]) -> usize;
    /// Milliseconds.
    fn now(&mut self) -> u64;
    /// Our own address, and the server for names.
    fn addresses(&self) -> (Address, Address);
}

pub const PACKET: usize = 1500;
const HEAD: usize = 20;
const PIECE: usize = 1360; // so much data in a packet fits everywhere
const ROOM: usize = 65535;
const PATIENCE: u64 = 10_000; // milliseconds

const END: u8 = 1;
const BEGIN: u8 = 2;
const BREAK: u8 = 4;
const PUSH: u8 = 8;
const GOT: u8 = 16;

/// The large buffers, to be kept in one place.
pub struct Memory {
    data: [u8; ROOM],
    packet: [u8; PACKET],
}

impl Memory {
    pub const NEW: Memory = Memory { data: [0; ROOM], packet: [0; PACKET] };
}

/// Put the head before the data, of which `length` bytes are in `out` already.
fn wrap(out: &mut [u8], from: Address, to: Address, kind: u8, length: usize) -> usize {
    let total = HEAD + length;
    out[..HEAD].fill(0);
    out[0] = 0x45;
    out[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    (out[6], out[8], out[9]) = (0x40, 64, kind); // in one piece
    out[12..16].copy_from_slice(&from);
    out[16..20].copy_from_slice(&to);
    let check = sum(&[&out[..HEAD]]);
    out[10..12].copy_from_slice(&check.to_be_bytes());
    let at = HEAD + if kind == 6 { 16 } else { 6 };
    out[at..at + 2].fill(0);
    let check = sum(&[&from, &to, &[0, kind], &(length as u16).to_be_bytes(), &out[HEAD..total]]);
    out[at..at + 2].copy_from_slice(&(if check == 0 { 0xffff } else { check }).to_be_bytes());
    total
}

/// The content of a packet that is right and from `from` to us.
fn unwrap(packet: &[u8], from: Address, to: Address, kind: u8) -> Option<&[u8]> {
    let packet = packet.get(..half(packet, 2)? as usize)?;
    let head = (packet.first()? & 15) as usize * 4;
    let right = packet[0] >> 4 == 4 && head >= HEAD && sum(&[packet.get(..head)?]) == 0 && half(packet, 6)? & 0x3fff == 0;
    if !right || packet[9] != kind || packet[12..16] != from || packet[16..20] != to {
        return None;
    }
    let content = &packet[head..];
    let right = sum(&[&from, &to, &[0, kind], &(content.len() as u16).to_be_bytes(), content]) == 0;
    (right || kind == 17 && half(content, 6)? == 0).then_some(content)
}

/// A port of ours, from a random number.
fn port(random: u32) -> u16 {
    PROGRAMS.start + (random as u16) % PROGRAMS.len() as u16
}

/// The address of a server.
pub fn look_up<L: Link>(link: &mut L, memory: &mut Memory, name: &str, random: u32) -> Option<Address> {
    // Perhaps it is an address already.
    let mut numbers = name.split('.').map(|part| part.parse().ok());
    if let (Some(Some(a)), Some(Some(b)), Some(Some(c)), Some(Some(d)), None) = (numbers.next(), numbers.next(), numbers.next(), numbers.next(), numbers.next()) {
        return Some([a, b, c, d]);
    }
    let (own, server) = link.addresses();
    let mut parts = [0; 130];
    let mut length = 0;
    for part in name.split('.') {
        parts.get_mut(length + 1..length + 1 + part.len())?.copy_from_slice(part.as_bytes());
        parts[length] = u8::try_from(part.len()).ok().filter(|n| (1..64).contains(n))?;
        length += 1 + part.len();
    }
    let name = parts.get(..length + 1)?;
    let (id, from) = ((random >> 16) as u16, port(random));
    for _ in 0..5 {
        let length = 8 + question(id, name, &mut memory.packet[HEAD + 8..]);
        memory.packet[HEAD..HEAD + 8].copy_from_slice([from, NAME_PORT, length as u16, 0].map(u16::to_be_bytes).as_flattened());
        let length = wrap(&mut memory.packet, own, server, 17, length);
        link.send(&memory.packet[..length]);
        let end = link.now() + 1000;
        while link.now() < end {
            let length = link.receive(&mut memory.packet);
            let content = unwrap(&memory.packet[..length], server, own, 17);
            let answer = content.filter(|c| c.len() > 8 && half(c, 0) == Some(NAME_PORT) && half(c, 2) == Some(from));
            if let Some(answer) = answer {
                return named(&answer[8..], id, name);
            }
        }
    }
    None
}

pub struct Tcp<'a, L: Link> {
    link: L,
    memory: &'a mut Memory,
    own: Address,
    other: Address,
    ports: [u16; 2],
    sent: u32,  // the number of the next byte that we send
    known: u32, // the other side has all before this one
    got: u32,   // we have all of theirs before this one
    later: Option<(u32, u32)>, // and these, after a hole
    start: usize, // of what was not read yet, in `memory.data`, which is a ring
    length: usize,
    told: usize, // the room that we said we have
    open: bool,
    ended: bool,
    broken: bool,
}

impl<'a, L: Link> Tcp<'a, L> {
    pub fn connect(link: L, memory: &'a mut Memory, other: Address, to: u16, random: [u32; 2]) -> Option<Self> {
        let own = link.addresses().0;
        let ports = [port(random[0]), to];
        let mut tcp = Tcp {
            link, memory, own, other, ports,
            sent: random[1], known: random[1], got: 0, later: None,
            start: 0, length: 0, told: ROOM, open: false, ended: false, broken: false,
        };
        tcp.deliver(BEGIN, &[]).map(|_| tcp)
    }

    fn send(&mut self, flags: u8, number: u32, data: &[u8]) {
        const LARGEST: [u8; 4] = [2, 4, (PIECE >> 8) as u8, PIECE as u8];
        let options: &[u8] = if flags & BEGIN != 0 { &LARGEST } else { &[] };
        let mut out = [0; PACKET];
        let (head, rest) = out[HEAD..].split_at_mut(HEAD);
        head[..4].copy_from_slice(self.ports.map(u16::to_be_bytes).as_flattened());
        head[4..8].copy_from_slice(&number.to_be_bytes());
        if flags & GOT != 0 {
            head[8..12].copy_from_slice(&self.got.to_be_bytes());
        }
        (head[12], head[13]) = ((5 + options.len() as u8 / 4) << 4, flags);
        self.told = ROOM - self.length;
        head[14..16].copy_from_slice(&(self.told as u16).to_be_bytes());
        rest[..options.len()].copy_from_slice(options);
        rest[options.len()..][..data.len()].copy_from_slice(data);
        let length = wrap(&mut out, self.own, self.other, 6, HEAD + options.len() + data.len());
        self.link.send(&out[..length]);
    }

    /// Send something until the other side has it.
    fn deliver(&mut self, flags: u8, data: &[u8]) -> Option<()> {
        let number = self.sent;
        self.sent = self.sent.wrapping_add(data.len() as u32 + (flags & BEGIN != 0) as u32);
        for i in 0..5 {
            self.send(flags, number, data);
            let end = self.link.now() + (500 << i);
            while self.link.now() < end && !self.broken {
                if self.known == self.sent {
                    return Some(());
                }
                self.receive();
            }
        }
        self.broken = true;
        None
    }

    fn receive(&mut self) {
        let mut packet = [0; PACKET];
        let length = self.link.receive(&mut packet);
        if let Some(content) = unwrap(&packet[..length], self.other, self.own, 6) {
            self.handle(content);
        }
    }

    fn handle(&mut self, content: &[u8]) -> Option<()> {
        let word = |at: usize| Some(u32::from_be_bytes(content.get(at..at + 4)?.try_into().ok()?));
        let [ours, theirs] = self.ports;
        if half(content, 0)? != theirs || half(content, 2)? != ours {
            return None;
        }
        let (number, known, flags) = (word(4)?, word(8)?, *content.get(13)?);
        let mut data = content.get((content[12] >> 4) as usize * 4..).filter(|_| content[12] >= 0x50)?;
        let is_new = flags & GOT != 0 && known.wrapping_sub(self.known) <= self.sent.wrapping_sub(self.known);
        if !self.open {
            if is_new && known == self.sent && flags & BREAK != 0 {
                self.broken = true;
            } else if is_new && known == self.sent && flags & BEGIN != 0 {
                (self.got, self.known, self.open) = (number.wrapping_add(1), known, true);
                self.send(GOT, self.sent, &[]);
            }
            return None;
        }
        if flags & BREAK != 0 {
            self.broken |= number == self.got;
            return None;
        }
        if is_new {
            self.known = known;
        }
        let ends = flags & END != 0;
        if data.is_empty() && !ends {
            if number != self.got || flags & BEGIN != 0 {
                self.send(GOT, self.sent, &[]); // it asks if we are still here
            }
            return None;
        }
        let end = number.wrapping_add(data.len() as u32);
        let mut at = number.wrapping_sub(self.got) as i32;
        if at < 0 {
            data = data.get(-(at as i64) as usize..).unwrap_or(&[]);
            at = 0;
        }
        let at = at as usize;
        let room = ROOM - self.length;
        if at < room {
            let data = &data[..data.len().min(room - at)];
            let place = (self.start + self.length + at) % ROOM;
            let first = data.len().min(ROOM - place);
            self.memory.data[place..place + first].copy_from_slice(&data[..first]);
            self.memory.data[..data.len() - first].copy_from_slice(&data[first..]);
            let (from, to) = (self.got.wrapping_add(at as u32), self.got.wrapping_add((at + data.len()) as u32));
            let not_after = |a: u32, b: u32| b.wrapping_sub(a) as i32 >= 0;
            if at == 0 {
                self.advance(to);
                if let Some((_, to)) = self.later.filter(|(from, _)| not_after(*from, self.got)) {
                    self.later = None;
                    if not_after(self.got, to) {
                        self.advance(to);
                    }
                }
            } else if !data.is_empty() {
                self.later = match self.later {
                    None => Some((from, to)),
                    Some((a, b)) if not_after(from, b) && not_after(a, to) => {
                        Some((if not_after(a, from) { a } else { from }, if not_after(to, b) { b } else { to }))
                    }
                    other => other, // a second hole: they will send it again
                };
            }
        }
        if ends && end == self.got && !self.ended {
            self.ended = true;
            self.got = self.got.wrapping_add(1);
        }
        self.send(GOT, self.sent, &[]);
        None
    }

    fn advance(&mut self, to: u32) {
        self.length += to.wrapping_sub(self.got) as usize;
        self.got = to;
    }
}

impl<L: Link> Stream for Tcp<'_, L> {
    fn write(&mut self, data: &[u8]) -> Option<()> {
        data.chunks(PIECE).try_for_each(|piece| self.deliver(GOT | PUSH, piece))
    }

    fn read(&mut self, out: &mut [u8]) -> Option<usize> {
        let end = self.link.now() + PATIENCE;
        while self.length == 0 {
            if self.ended || self.broken || self.link.now() > end {
                return None;
            }
            self.receive();
        }
        let count = out.len().min(self.length).min(ROOM - self.start);
        out[..count].copy_from_slice(&self.memory.data[self.start..self.start + count]);
        self.start = (self.start + count) % ROOM;
        self.length -= count;
        if self.told < ROOM / 2 && self.length < ROOM / 4 && !self.ended {
            self.send(GOT, self.sent, &[]); // there is room again
        }
        Some(count)
    }
}

impl<L: Link> Drop for Tcp<'_, L> {
    fn drop(&mut self) {
        if self.open && !self.broken {
            self.send(BREAK | GOT, self.sent, &[]);
        }
    }
}
