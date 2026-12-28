//! As much of the internet as the clock needs: get an address (DHCP), find the way to others (ARP),
//! look up a name (DNS), and ask for the time (NTP). One question at a time, repeated until it is
//! answered. No hardware, so it is tested on a computer (tests/net.rs).
//! Sources: RFC 791, 768, 826, 1035, 2131, 5905.

use crate::wpa::sha1;

pub type Address = [u8; 4];
const NONE: Address = [0; 4];
const ALL: Address = [255; 4];

/// Asked if the network does not name a time server itself.
const TIME_NAME: &[u8] = b"\x04pool\x03ntp\x03org\0";
const TIME_PORT: u16 = 123;
pub const NAME_PORT: u16 = 53;
/// Older times are wrong: 1 January 2026.
const EARLIEST: u64 = 1_767_225_600;

// Times in milliseconds.
const PATIENCE: u64 = 2_000;
const TRIES: u32 = 4;
const PAUSE: u64 = 60_000;
const SYNC: u64 = 6 * 3600 * 1000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Discover, // is there someone who gives addresses?
    Request,  // take the one that was offered
    Renew,    // may we keep it?
    Find,     // the time server's address
    Time,
    Rest,
}

pub struct Net {
    mac: [u8; 6],
    pub address: Address,
    pub mask: Address,
    pub router: Address,
    pub names: Address, // the server for names
    given: Address,     // the one that the network wants
    pub fixed: Address, // the one that the user wants, or NONE
    giver: Address,  // the server that gave the address
    clock: Address,  // the time server
    hop: Address,    // the neighbour that takes our packets
    hop_mac: Option<[u8; 6]>,
    pub step: Step,
    tries: u32,
    due: u64,
    asked: u64,
    renew: u64,
    sync: u64,
    seed: [u8; 20],
    id: u64, // a random number that the answer must repeat
    out: [u8; 400],
    /// The answer: milliseconds since 1970, and when that was on our own clock.
    pub time: Option<(u64, u64)>,
    /// The way of the other programs' packets: the neighbour, its address, when we asked for it.
    way: (Address, Option<[u8; 6]>, u64),
}

/// The other programs use these ports, we do not.
pub const PROGRAMS: core::ops::Range<u16> = 0x8000..0xc000;

pub const FRAME: usize = 14;
const PACKET: usize = FRAME + 20;
const DATA: usize = PACKET + 8;
const OPTIONS: usize = 240;

/// The sum that protects packets.
pub fn sum(parts: &[&[u8]]) -> u16 {
    let words = parts.iter().flat_map(|part| part.chunks(2));
    let mut sum: u32 = words.map(|w| (w[0] as u32) << 8 | *w.get(1).unwrap_or(&0) as u32).sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !sum as u16
}

pub fn half(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]))
}

pub fn address(data: &[u8]) -> Option<Address> {
    data.get(..4)?.try_into().ok()
}

/// The question for a name's address; `name` has the length before each part and a 0 at the end.
pub fn question(id: u16, name: &[u8], out: &mut [u8]) -> usize {
    out[..12].copy_from_slice([id, 0x0100, 1, 0, 0, 0].map(u16::to_be_bytes).as_flattened());
    out[12..12 + name.len()].copy_from_slice(name);
    out[12 + name.len()..][..4].copy_from_slice(&[0, 1, 0, 1]); // an address, internet
    16 + name.len()
}

/// The answer: the question again, then records that begin with a name.
pub fn named(data: &[u8], id: u16, name: &[u8]) -> Option<Address> {
    let (head, rest) = data.split_at_checked(12)?;
    if half(head, 0)? != id || head[2] & 0x80 == 0 || head[3] & 15 != 0 || half(head, 4)? != 1 {
        return None;
    }
    let mut rest = rest.strip_prefix(name)?.strip_prefix(&[0, 1, 0, 1])?;
    for _ in 0..half(head, 6)? {
        // The end of the name is a zero, or a hint to an earlier name.
        loop {
            let length = *rest.first()? as usize;
            rest = rest.get(if length >= 0xc0 { 2 } else { 1 + length }..)?;
            if length == 0 || length >= 0xc0 {
                break;
            }
        }
        let length = half(rest, 8)? as usize;
        let value = rest.get(10..10 + length)?;
        if rest[..4] == [0, 1, 0, 1] && length == 4 {
            return address(value);
        }
        rest = &rest[10 + length..];
    }
    None
}

impl Net {
    /// `secret` only makes the random numbers hard to guess.
    pub fn new(mac: [u8; 6], secret: &[u8], now: u64) -> Net {
        Net {
            mac,
            address: NONE,
            mask: NONE,
            router: NONE,
            names: NONE,
            given: NONE,
            fixed: NONE,
            giver: NONE,
            clock: NONE,
            hop: NONE,
            hop_mac: None,
            step: Step::Discover,
            tries: 0,
            due: now,
            asked: 0,
            renew: 0,
            sync: 0,
            seed: sha1(&[secret, &mac, &now.to_be_bytes()]),
            id: 0,
            out: [0; 400],
            time: None,
            way: (NONE, None, 0),
        }
    }

    fn go(&mut self, step: Step, now: u64) {
        (self.step, self.tries, self.due) = (step, 0, now);
    }

    /// The next packet to send, if it is time for one.
    pub fn next(&mut self, now: u64) -> Option<&[u8]> {
        if self.step == Step::Rest {
            if now >= self.renew {
                self.go(Step::Renew, now);
            } else if now >= self.sync {
                self.ask_time(now);
            } else {
                return None;
            }
        }
        if now < self.due {
            return None;
        }
        self.tries += 1;
        if self.tries > TRIES {
            match self.step {
                Step::Discover => {} // goes on, but slower
                Step::Request | Step::Renew => {
                    self.address = NONE;
                    self.go(Step::Discover, now);
                    self.tries = 1;
                }
                _ => {
                    // Later, and with another server or another way.
                    (self.clock, self.hop_mac) = (NONE, None);
                    self.sync = now + PAUSE;
                    self.go(Step::Rest, now);
                    return None;
                }
            }
        }
        self.due = now + if self.tries > TRIES { 5 * PATIENCE } else { PATIENCE };
        self.asked = now;
        self.seed = sha1(&[&self.seed, &now.to_be_bytes()]);
        if self.tries == 1 || self.step == Step::Time {
            self.id = u64::from_be_bytes(core::array::from_fn(|i| self.seed[i]));
        }
        let length = match self.step {
            Step::Discover | Step::Request | Step::Renew => self.ask_address(),
            Step::Find => {
                let length = question((self.id >> 48) as u16, TIME_NAME, &mut self.out[DATA..]);
                self.packet(self.names, self.port(), NAME_PORT, length)
            }
            _ => {
                self.out[DATA..DATA + 48].fill(0);
                self.out[DATA] = 4 << 3 | 3; // version 4, a client
                self.out[DATA + 40..DATA + 48].copy_from_slice(&self.id.to_be_bytes());
                self.packet(self.clock, self.port(), TIME_PORT, 48)
            }
        };
        Some(&self.out[..length])
    }

    fn port(&self) -> u16 {
        0xc000 | self.id as u16
    }

    fn ask_address(&mut self) -> usize {
        let start = DATA;
        self.out[start..start + 300].fill(0);
        self.out[start..start + 3].copy_from_slice(&[1, 1, 6]); // a question, Ethernet
        self.out[start + 4..start + 8].copy_from_slice(&(self.id as u32).to_be_bytes());
        if self.step == Step::Renew {
            self.out[start + 12..start + 16].copy_from_slice(&self.address);
        }
        self.out[start + 28..start + 34].copy_from_slice(&self.mac);
        self.out[start + 236..start + OPTIONS].copy_from_slice(&COOKIE);
        let [a, b, c, d] = self.address;
        let [e, f, g, h] = self.giver;
        let kind = if self.step == Step::Discover { 1 } else { 3 };
        // The kind, what we want to know, and the offer that we take.
        let options = [53, 1, kind, 55, 5, 1, 3, 6, 42, 51, 50, 4, a, b, c, d, 54, 4, e, f, g, h];
        let count = if self.step == Step::Request { options.len() } else { 10 };
        self.out[start + OPTIONS..][..count].copy_from_slice(&options[..count]);
        self.out[start + OPTIONS + count] = 255;
        let from = if self.step == Step::Renew { self.address } else { NONE };
        self.wrap(from, ALL, 68, 67, 300, [255; 6])
    }

    /// Who takes a packet to `to`: itself if it is in our network, or the router.
    fn next_hop(&self, to: Address) -> Address {
        let near = (0..4).all(|i| (to[i] ^ self.address[i]) & self.mask[i] == 0);
        if near { to } else { self.router }
    }

    /// Another program's packet: what comes before it on the way. Err: this must be sent instead, and the
    /// packet is lost; the program will send it again. None: nothing to do now.
    pub fn carry(&mut self, packet: &[u8], now: u64) -> Option<Result<[u8; FRAME], &[u8]>> {
        if !self.is_ready() || packet.len() < 20 || packet[12..16] != self.address {
            return None;
        }
        let hop = self.next_hop(address(&packet[16..])?);
        if hop != self.way.0 {
            self.way = (hop, None, 0);
        }
        if let Some(mac) = self.way.1 {
            let mut head = [0; FRAME];
            head[..6].copy_from_slice(&mac);
            head[6..12].copy_from_slice(&self.mac);
            head[12] = 8;
            return Some(Ok(head));
        }
        if self.way.2 != 0 && now < self.way.2 + 300 {
            return None;
        }
        self.way.2 = now.max(1);
        let length = self.neighbour(1, hop, [0; 6]);
        Some(Err(&self.out[..length]))
    }

    /// Is this for another program? Then its packet, without what was before it.
    pub fn is_for_program<'a>(&self, frame: &'a [u8]) -> Option<&'a [u8]> {
        let packet = frame.get(FRAME..).filter(|_| frame[12..FRAME] == [8, 0] && self.is_ready())?;
        let head = (packet.first()? & 15) as usize * 4;
        let mine = packet.get(16..20)? == self.address && matches!(packet[9], 6 | 17);
        (mine && PROGRAMS.contains(&half(packet, head + 2)?)).then_some(packet)
    }

    /// Send the data that is in `out` to `to`; or first ask who takes it.
    fn packet(&mut self, to: Address, from_port: u16, to_port: u16, length: usize) -> usize {
        let hop = self.next_hop(to);
        if hop != self.hop {
            (self.hop, self.hop_mac) = (hop, None);
        }
        match self.hop_mac {
            Some(mac) => self.wrap(self.address, to, from_port, to_port, length, mac),
            None => self.neighbour(1, hop, [0; 6]),
        }
    }

    /// Put the heads before the data.
    fn wrap(&mut self, from: Address, to: Address, from_port: u16, to_port: u16, length: usize, mac: [u8; 6]) -> usize {
        let udp = (length + 8) as u16;
        let out = &mut self.out;
        out[..6].copy_from_slice(&mac);
        out[6..12].copy_from_slice(&self.mac);
        out[12..FRAME].copy_from_slice(&[8, 0]);
        out[FRAME..PACKET].fill(0);
        out[FRAME] = 0x45;
        out[FRAME + 2..FRAME + 4].copy_from_slice(&(udp + 20).to_be_bytes());
        out[FRAME + 6] = 0x40; // in one piece
        (out[FRAME + 8], out[FRAME + 9]) = (64, 17);
        out[FRAME + 12..FRAME + 16].copy_from_slice(&from);
        out[FRAME + 16..FRAME + 20].copy_from_slice(&to);
        let check = sum(&[&out[FRAME..PACKET]]);
        out[FRAME + 10..FRAME + 12].copy_from_slice(&check.to_be_bytes());
        out[PACKET..DATA].copy_from_slice([from_port, to_port, udp, 0].map(u16::to_be_bytes).as_flattened());
        let check = sum(&[&from, &to, &[0, 17], &udp.to_be_bytes(), &out[PACKET..DATA + length]]);
        out[PACKET + 6..DATA].copy_from_slice(&(if check == 0 { 0xffff } else { check }).to_be_bytes());
        DATA + length
    }

    /// ARP. 1: who has this address? 2: we have ours.
    fn neighbour(&mut self, kind: u8, to: Address, mac: [u8; 6]) -> usize {
        let out = &mut self.out;
        out[..6].copy_from_slice(&if kind == 1 { [255; 6] } else { mac });
        out[6..12].copy_from_slice(&self.mac);
        out[12..22].copy_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, kind]);
        out[22..28].copy_from_slice(&self.mac);
        out[28..32].copy_from_slice(&self.address);
        out[32..38].copy_from_slice(&mac);
        out[38..42].copy_from_slice(&to);
        42
    }

    /// Something arrived. There may be an answer to send at once.
    pub fn receive(&mut self, frame: &[u8], now: u64) -> Option<&[u8]> {
        if frame.len() < FRAME || frame[..6] != self.mac && frame[..6] != [255; 6] {
            return None;
        }
        if frame[12..FRAME] == [8, 0] {
            self.message(frame, now);
            return None;
        }
        let about = frame.get(FRAME..FRAME + 28)?;
        if frame[12..FRAME] != [8, 6] || about[..7] != [0, 1, 8, 0, 6, 4, 0] || self.address == NONE {
            return None;
        }
        let (mac, from) = (about[8..14].try_into().ok()?, address(&about[14..])?);
        if about[7] == 2 && from == self.way.0 {
            self.way.1 = Some(mac);
        }
        match about[7] {
            1 if about[24..28] == self.address => {
                let length = self.neighbour(2, from, mac);
                Some(&self.out[..length])
            }
            2 if from == self.hop && self.hop_mac.is_none() => {
                (self.hop_mac, self.tries, self.due) = (Some(mac), 0, now); // now the real question
                None
            }
            _ => None,
        }
    }

    fn message(&mut self, frame: &[u8], now: u64) -> Option<()> {
        let packet = frame.get(FRAME..FRAME + half(frame, FRAME + 2)? as usize)?;
        let head = (packet.first()? & 15) as usize * 4;
        // Only UDP, and in one piece.
        if packet[0] >> 4 != 4 || head < 20 || sum(&[packet.get(..head)?]) != 0 || half(packet, 6)? & 0x3fff != 0 || packet[9] != 17 {
            return None;
        }
        let (from, to) = (address(&packet[12..])?, address(&packet[16..])?);
        let length = half(packet, head + 4)?;
        let udp = packet.get(head..head + length as usize).filter(|udp| udp.len() >= 8)?;
        if half(udp, 6)? != 0 && sum(&[&from, &to, &[0, 17], &length.to_be_bytes(), udp]) != 0 {
            return None;
        }
        let (ports, data) = ((half(udp, 0)?, half(udp, 2)?), &udp[8..]);
        match self.step {
            Step::Discover | Step::Request | Step::Renew if ports == (67, 68) => self.offer(data, now),
            Step::Find if (from, ports) == (self.names, (NAME_PORT, self.port())) => self.found(data, now),
            Step::Time if (from, ports) == (self.clock, (TIME_PORT, self.port())) => self.tell(data, now),
            _ => None,
        }
    }

    /// The server for addresses says something.
    fn offer(&mut self, data: &[u8], now: u64) -> Option<()> {
        let mut options = data.get(OPTIONS..)?;
        if data[0] != 2 || data[4..8] != (self.id as u32).to_be_bytes() || data[28..34] != self.mac || data[236..OPTIONS] != COOKIE {
            return None;
        }
        let (mut kind, mut lease) = (0, 3600);
        let (mut mask, mut router, mut names, mut giver, mut clock) = ([255, 255, 255, 0], NONE, NONE, NONE, NONE);
        loop {
            match options {
                [0, rest @ ..] => options = rest,
                [255, ..] | [] | [_] => break,
                [number, length, rest @ ..] => {
                    let value = rest.get(..*length as usize)?;
                    let first = address(value);
                    match (number, first) {
                        (1, Some(value)) => mask = value,
                        (3, Some(value)) => router = value,
                        (6, Some(value)) => names = value,
                        (42, Some(value)) => clock = value,
                        (51, Some(value)) => lease = u32::from_be_bytes(value),
                        (54, Some(value)) => giver = value,
                        (53, _) => kind = *value.first()?,
                        _ => {}
                    }
                    options = &rest[value.len()..];
                }
            }
        }
        let yours = address(&data[16..])?;
        match (kind, self.step) {
            (2, Step::Discover) if yours != NONE => {
                // It is ours only after we have asked for it; `address` tells the rest of the
                // system that we are connected, but until then `step` says that we are not.
                (self.address, self.giver) = (yours, giver);
                let id = self.id;
                self.go(Step::Request, now);
                self.id = id;
            }
            (5, Step::Request | Step::Renew) if yours != NONE => {
                self.address = yours;
                (self.mask, self.router, self.clock) = (mask, router, clock);
                self.given = if names == NONE { router } else { names };
                self.use_names(self.fixed);
                (self.hop, self.hop_mac, self.way) = (NONE, None, (NONE, None, 0));
                self.renew = now + (lease as u64).clamp(120, 7 * 86400) * 500; // after half of the time
                if self.step == Step::Renew { self.go(Step::Rest, now) } else { self.ask_time(now) }
            }
            (6, Step::Request | Step::Renew) => {
                self.address = NONE;
                self.go(Step::Discover, now);
            }
            _ => {}
        }
        Some(())
    }

    /// Ask this server for names, or with zeros the one of the network.
    pub fn use_names(&mut self, fixed: Address) {
        self.fixed = fixed;
        self.names = if fixed == NONE { self.given } else { fixed };
    }

    fn ask_time(&mut self, now: u64) {
        self.go(if self.clock == NONE { Step::Find } else { Step::Time }, now);
    }

    /// We have an address, and may use it.
    pub fn is_ready(&self) -> bool {
        !matches!(self.step, Step::Discover | Step::Request)
    }

    /// Waiting for the time: the answer must be read at once, or the time is wrong.
    pub fn is_urgent(&self, now: u64) -> bool {
        self.step == Step::Time && now < self.asked + 1000
    }

    fn found(&mut self, data: &[u8], now: u64) -> Option<()> {
        self.clock = named(data, (self.id >> 48) as u16, TIME_NAME)?;
        self.go(Step::Time, now);
        Some(())
    }

    fn tell(&mut self, data: &[u8], now: u64) -> Option<()> {
        let number = |at: usize| Some(u32::from_be_bytes(address(data.get(at..)?)?) as u64);
        // From a server whose own clock is right, and an answer to our question.
        if data.len() < 48 || data[0] & 7 != 4 || data[0] >> 6 == 3 || !(1..16).contains(&data[1]) || data[24..32] != self.id.to_be_bytes() {
            return None;
        }
        // Seconds since 1900. In 2036 they begin again at 0.
        let seconds = number(40)?;
        let seconds = (seconds + if seconds < 1 << 31 { 1 << 32 } else { 0 }).checked_sub(2_208_988_800)?;
        if seconds < EARLIEST {
            return None;
        }
        let part = number(44)? * 1000 >> 32;
        self.time = Some((seconds * 1000 + part + (now - self.asked) / 2, now)); // the way back took half
        self.sync = now + SYNC;
        self.go(Step::Rest, now);
        Some(())
    }
}

const COOKIE: [u8; 4] = [0x63, 0x82, 0x53, 0x63];
