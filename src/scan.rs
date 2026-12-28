//! Talk to the firmware that runs on the Broadcom chip, and let it search for
//! networks. Commands and answers go through function 2 of the card, a queue, and
//! so do events: what the firmware reports by itself. Like brcm.rs this can be tested on
//! a computer (tests/brcm.rs). Source: brcmfmac in Linux.

use crate::brcm::{Wifi, COMMON};
use crate::sdio::{transfer, write, Data, Error, Host};
use crate::wpa::{security, sha256, Security};

/// The queue moves whole blocks of this size, or less than one.
pub const QUEUE_BLOCK: usize = 256;
/// Every message starts with this many bytes, or is shorter and filled up.
const FIRST: usize = 64;
pub const LONGEST: usize = FIRST + 2048;
const HEAD: usize = 12;
const COMMAND: usize = 16;

// Commands.
const UP: u32 = 2;
const GET: u32 = 262; // by name
pub(crate) const SET: u32 = 263;

const SEARCH_EVENT: u32 = 69;
/// WPA3: a login message came, and the firmware wants us to begin. For that there are two events, and
/// a firmware uses one of them. The first comes without data if there is nothing for us to do.
pub(crate) const LOGIN: u32 = 3;
pub(crate) const BEGIN_LOGIN: u32 = 36;
pub(crate) const BEGIN_LOGIN_NEW: u32 = 194;
/// What the access point answered when we wanted to join, after the login. Only for error reports.
pub(crate) const ANSWERED: u32 = 7;
/// Events about the network that we join: joined or not (0), login, thrown out (5, 6, 11, 12), link (16).
const EVENTS: [u32; 10] = [0, LOGIN, 5, 6, ANSWERED, 11, 12, 16, BEGIN_LOGIN, SEARCH_EVENT];
const RULES_PIECE: usize = 1400;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Network {
    pub name: [u8; 32], // filled up with zeros
    pub signal: i8,     // dBm: -30 is very near, -90 far away
    pub channel: u8,
    pub spec: u16, // the channel and its width, in the words of the firmware; the GUI does not get it
    pub security: Security,
    pub pmf: bool, // see wpa.rs
    pub address: [u8; 6], // of the access point; the GUI does not get it
}

impl Network {
    /// The higher, the better, if a network has several access points. Many of them push us from 2.4 to
    /// 5 GHz if both are there. The one that did not want us (`avoid`) comes last.
    pub fn rank(&self, avoid: &[u8; 6]) -> (bool, i16) {
        (self.address != *avoid, self.signal as i16 + if self.channel > 14 { 15 } else { 0 })
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Report {
    Nothing,
    Found(Network),
    Done,
    /// Its number, how it went (0 is good), why, and whether there is a link.
    Event(u32, u32, u32, bool),
    /// `LOGIN` or one of the other two, and the place of its data.
    Login(u32, usize, usize),
    /// Something from the network: its place in the buffer, see `frame`.
    Frame(usize, usize),
}

/// The parts of a message that arrived, as places in the buffer.
enum Message {
    Answer(usize, usize),
    Event(usize, usize),
    Frame(usize, usize),
}

/// What there is to remember between two messages.
pub struct Queue {
    buffer: [u8; LONGEST],
    sent: u8,      // number of the next message
    allowed: u8,   // the first number that we may not send yet
    waiting: bool, // there may be more to read
    command: u16,  // number of the last command
    new_kind: bool, // of search command
    pub(crate) new_join: bool, // the same for joining
    wpa3: bool,     // the firmware lets us do it
    noise: [u8; 32],
    kept: ([u8; 512], usize, u32), // a login message that came while we waited for something else, and its kind
}

impl Queue {
    pub const fn new() -> Queue {
        Queue { buffer: [0; LONGEST], sent: 0, allowed: 1, waiting: false, command: 0, new_kind: false, new_join: false, wpa3: false, noise: [0; 32], kept: ([0; 512], 0, 0) }
    }
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn half(data: &[u8], at: usize) -> usize {
    data[at] as usize | (data[at + 1] as usize) << 8
}

impl<H: Host> Wifi<H> {
    /// After the start of the firmware: get it ready for searches. `rules` say
    /// which channels each country allows; without them it knows only a few. `address` gets a random number,
    /// and may tell which address to use instead of the card's own: that must be before the radio is on.
    pub fn prepare(&mut self, rules: &[u8], address: impl FnOnce([u8; 32]) -> Option<[u8; 6]>) -> Result<(), Error> {
        self.step = 13; // one message at a time, not several together
        match self.set(&[b"bus:txglom\0", &[0; 4]]) {
            Ok(()) | Err(Error::Refused) => {}
            Err(error) => return Err(error),
        }

        self.step = 14;
        let count = rules.len().div_ceil(RULES_PIECE);
        for (i, piece) in rules.chunks(RULES_PIECE).enumerate() {
            let flags = 1 << 12 | ((i == 0) as u32) << 1 | ((i + 1 == count) as u32) << 2;
            let head = [flags | 2 << 16, piece.len() as u32, 0].map(u32::to_le_bytes);
            self.set(&[b"clmload\0", head.as_flattened(), piece])?;
        }

        self.step = 15; // what we want to hear of
        let mut events = [0; 16];
        EVENTS.iter().for_each(|event| events[*event as usize / 8] |= 1 << (event % 8));
        self.set(&[b"event_msgs\0", &events])?;

        self.step = 16; // radio on
        let random = self.random();
        if let Some(address) = address(random) {
            match self.set(&[b"cur_etheraddr\0", &address]) {
                Ok(()) | Err(Error::Refused) => {} // `join` asks which one it has
                Err(error) => return Err(error),
            }
        }
        self.send(UP, true, &[&[0; 4]])?;
        self.answer()?;

        self.step = 17; // newer firmware has a newer search command
        self.send(GET, false, &[b"scan_ver\0", &[0; 4]])?;
        self.queue.new_kind = match self.answer() {
            Ok(_) => true,
            Err(Error::Refused) => false,
            Err(error) => return Err(error),
        };
        // And to join. Some say so. For the others Linux and Android have a list of versions.
        let mut number = |name: &[u8], at: usize| match self.ask(name) {
            Ok(answer) => Ok(answer.get(at..at + 2).map(|two| u16::from_le_bytes([two[0], two[1]]))),
            Err(Error::Refused) => Ok(None),
            Err(error) => Err(error),
        };
        let version = (number(b"wlc_ver\0", 12)?.unwrap_or(0), number(b"wlc_ver\0", 14)?.unwrap_or(0));
        let join = number(b"join_ver\0", 4)?;
        self.queue.new_join = join.map_or(matches!(version, (14, 2 | 4) | (16, 1..) | (17.., _)), |join| join == 1);
        self.version = (version.0, version.1, join);
        Ok(())
    }

    /// What the firmware says that it can do: words with spaces between them. "extsae": WPA3, if we do
    /// the login.
    pub fn abilities(&mut self) -> Result<&str, Error> {
        self.step = 17;
        self.send(GET, false, &[b"cap\0", &[0; 1024]])?;
        let (from, to) = self.answer()?;
        let text = self.queue.buffer[from + COMMAND..to].split(|&c| c == 0).next();
        let text = core::str::from_utf8(text.unwrap_or(&[])).unwrap_or("");
        let wpa3 = text.split(' ').any(|word| word == "extsae");
        let end = from + COMMAND + text.len();
        if wpa3 {
            // This event has too high a number for the usual command.
            let mut more = [0; 4 + BEGIN_LOGIN_NEW as usize / 8 + 1];
            (more[0], more[1], more[2]) = (1, 1, more.len() as u8 - 4); // version, add these, bytes
            more[4 + BEGIN_LOGIN_NEW as usize / 8] = 1 << (BEGIN_LOGIN_NEW % 8);
            // The answer is short, and what is behind it in the buffer stays.
            let mut copy = [0; 1024];
            let copy = &mut copy[..end - from - COMMAND];
            copy.copy_from_slice(&self.queue.buffer[from + COMMAND..end]);
            self.queue.wpa3 = match self.set(&[b"event_msgs_ext\0", &more]) {
                Ok(()) => true,
                Err(Error::Refused) => false,
                Err(error) => return Err(error),
            };
            self.queue.buffer[from + COMMAND..end].copy_from_slice(copy);
        }
        Ok(core::str::from_utf8(&self.queue.buffer[from + COMMAND..end]).unwrap_or(""))
    }

    /// Search on all channels. Then call `search_report` until it is done.
    pub fn search(&mut self) -> Result<(), Error> {
        self.step = 18;
        const START: u32 = 1 | 0x1234 << 16; // and a number for this search
        const LENGTH: u32 = 72;
        let any = [0xff; 6]; // any access point, with any name
        let usual = [0xff; 16]; // the usual times
        let all = [0; 4]; // channels
        if self.queue.new_kind {
            let head = [2, START, 2 | LENGTH << 16].map(u32::to_le_bytes);
            self.send(SET, true, &[b"escan\0", head.as_flattened(), &[0; 36], &any, &[2, 0], &[0; 4], &usual, &all])
        } else {
            let head = [1, START].map(u32::to_le_bytes);
            self.send(SET, true, &[b"escan\0", head.as_flattened(), &[0; 36], &any, &[2, 0], &usual, &all])
        }
    }

    pub fn search_report(&mut self) -> Result<Report, Error> {
        let kept = core::mem::take(&mut self.queue.kept.1);
        if kept > 0 {
            self.queue.buffer[..kept].copy_from_slice(&self.queue.kept.0[..kept]);
            return Ok(Report::Login(self.queue.kept.2, 0, kept));
        }
        match self.receive()? {
            Some(Message::Answer(from, to)) => self.check(from, to).map(|_| Report::Nothing),
            Some(Message::Event(from, to)) => match report(&self.queue.buffer[from..to]) {
                Ok(Report::Found(network)) if network.security == Security::Wpa3 && !self.queue.wpa3 => {
                    Ok(Report::Found(Network { security: Security::Other, ..network }))
                }
                Ok(Report::Found(network)) if network.security == Security::Both && !self.queue.wpa3 => {
                    Ok(Report::Found(Network { security: Security::Wpa2, ..network }))
                }
                Ok(event @ Report::Event(LOGIN | BEGIN_LOGIN | BEGIN_LOGIN_NEW, ..)) => Ok(self.login(event, from, to)),
                Ok(report) => Ok(report),
                Err(reason) => {
                    self.refusal = reason;
                    Err(Error::Refused)
                }
            },
            Some(Message::Frame(from, to)) => Ok(Report::Frame(from, to)),
            None => Ok(Report::Nothing),
        }
    }

    /// The place of the data. Without data it only says what became of our own message.
    fn login(&self, event: Report, from: usize, to: usize) -> Report {
        let Report::Event(kind, ..) = event else { return event };
        let start = from + 4 + self.queue.buffer[from + 3] as usize * 4 + EVENT;
        let length = u32::from_be_bytes(self.queue.buffer[start - 28..start - 24].try_into().unwrap()) as usize;
        if length > 0 { Report::Login(kind, start, to.min(start.saturating_add(length))) } else { event }
    }

    /// A random number, from what came from the radio since the start and exactly when. Nobody else can
    /// know that. The phone has a generator of its own, which needs a driver.
    /// Numbers that nobody can know: they come from the times at which the card answers.
    pub fn random(&mut self) -> [u8; 32] {
        let ticks = self.host.ticks().to_le_bytes();
        self.queue.noise = sha256(&[b"next", &self.queue.noise, &ticks]);
        sha256(&[b"use", &self.queue.noise])
    }

    /// How the connection is: the signal in dBm, and how fast the last packet was sent, in 0.5 Mbit/s.
    pub fn quality(&mut self) -> Result<(i8, u32), Error> {
        const GET_RATE: u32 = 12;
        const GET_SIGNAL: u32 = 127;
        self.step = 25;
        let mut get = |command, room: &[u8]| {
            self.send(command, false, &[room])?;
            let (from, to) = self.answer()?;
            let answer = self.part(from + COMMAND, to);
            if answer.len() < 4 { Err(Error::Damaged) } else { Ok(word(answer, 0)) }
        };
        Ok((get(GET_SIGNAL, &[0; 12])? as i8, get(GET_RATE, &[0; 4])?))
    }

    pub(crate) fn part(&self, from: usize, to: usize) -> &[u8] {
        &self.queue.buffer[from..to]
    }

    pub(crate) fn set(&mut self, parts: &[&[u8]]) -> Result<(), Error> {
        self.set_by_number(SET, parts)
    }

    pub(crate) fn set_by_number(&mut self, command: u32, parts: &[&[u8]]) -> Result<(), Error> {
        self.send(command, true, parts)?;
        self.answer().map(|_| ())
    }

    /// Ask for something by its name, which ends with a zero. The answer has 512 bytes.
    pub(crate) fn ask(&mut self, name: &[u8]) -> Result<&[u8], Error> {
        self.send(GET, false, &[name, &[0; 512]])?;
        let (from, to) = self.answer()?;
        Ok(self.part(from + COMMAND, to))
    }

    /// Wait for the answer to the last command, up to 3 seconds. Whatever else comes is lost, but not a
    /// message of the login: nobody would send it again.
    fn answer(&mut self) -> Result<(usize, usize), Error> {
        for _ in 0..3000 {
            match self.receive()? {
                Some(Message::Answer(from, to)) if self.check(from, to)? => return Ok((from, to)),
                // An answer from the network counts more than another wish that we begin.
                Some(Message::Event(from, to)) if self.queue.kept.1 == 0 || self.queue.kept.2 != LOGIN => {
                    if let Ok(event @ Report::Event(LOGIN | BEGIN_LOGIN | BEGIN_LOGIN_NEW, ..)) = report(&self.queue.buffer[from..to]) {
                        if let Report::Login(kind, from, to) = self.login(event, from, to) {
                            let length = (to - from).min(self.queue.kept.0.len());
                            self.queue.kept.0[..length].copy_from_slice(&self.queue.buffer[from..from + length]);
                            (self.queue.kept.1, self.queue.kept.2) = (length, kind);
                        }
                    }
                }
                Some(_) => {}
                None => self.host.wait_ms(1),
            }
        }
        Err(Error::NotReady)
    }

    /// Is this the answer to the last command, and did that work?
    fn check(&mut self, from: usize, to: usize) -> Result<bool, Error> {
        let answer = &self.queue.buffer[from..to];
        if answer.len() < COMMAND {
            return Err(Error::Damaged);
        }
        let flags = word(answer, 8);
        if flags >> 16 != self.queue.command as u32 {
            return Ok(false);
        }
        self.refusal = word(answer, 12) as i32;
        if flags & 1 != 0 { Err(Error::Refused) } else { Ok(true) }
    }

    fn send(&mut self, command: u32, set: bool, parts: &[&[u8]]) -> Result<(), Error> {
        self.queue.command = self.queue.command.wrapping_add(1);
        let length = parts.iter().map(|part| part.len() as u32).sum();
        let head = [command, length, (self.queue.command as u32) << 16 | (set as u32) << 1, 0].map(u32::to_le_bytes);
        self.push(0, head.as_flattened(), parts)
    }

    /// Send something to the network.
    pub(crate) fn send_frame(&mut self, parts: &[&[u8]]) -> Result<(), Error> {
        self.push(2, &[2 << 4, 0, 0, 0], parts)
    }

    fn push(&mut self, kind: u32, head: &[u8], parts: &[&[u8]]) -> Result<(), Error> {
        // The firmware says how many messages it has room for.
        let mut tries = 0;
        while !(1..0x80).contains(&self.queue.allowed.wrapping_sub(self.queue.sent)) {
            tries += 1;
            if tries == 3000 {
                return Err(Error::NotReady);
            }
            if self.receive()?.is_none() {
                self.host.wait_ms(1);
            }
        }
        let queue = &mut self.queue;
        let mut end = HEAD;
        for part in [head].iter().chain(parts) {
            queue.buffer.get_mut(end..end + part.len()).ok_or(Error::TooLarge)?.copy_from_slice(part);
            end += part.len();
        }
        let head = [
            end as u32 | !(end as u32) << 16,
            queue.sent as u32 | kind << 8 | (HEAD as u32) << 24,
            0,
        ];
        queue.buffer[..HEAD].copy_from_slice(head.map(u32::to_le_bytes).as_flattened());
        queue.sent = queue.sent.wrapping_add(1);
        let whole = filled(end);
        queue.buffer[end..whole].fill(0);
        self.window(COMMON)?;
        transfer(&mut self.host, 2, 0x8000, QUEUE_BLOCK, Data::Write(&self.queue.buffer[..whole]))
    }

    /// The next message, if there is one.
    fn receive(&mut self) -> Result<Option<Message>, Error> {
        if !self.queue.waiting {
            let news = self.get(self.bus.base + 0x20)? & 0xf0;
            if news == 0 {
                return Ok(None);
            }
            self.set_register(self.bus.base + 0x20, news)?; // seen
            if news & 0x80 != 0 {
                let mail = self.get(self.bus.base + 0x4c)?;
                self.set_register(self.bus.base + 0x40, 2)?; // read
                if mail & 0x10 != 0 {
                    return Err(Error::Crashed);
                }
            }
            self.queue.waiting = news & 0x40 != 0;
            if !self.queue.waiting {
                return Ok(None);
            }
        }
        self.window(COMMON)?;
        transfer(&mut self.host, 2, 0x8000, QUEUE_BLOCK, Data::Read(&mut self.queue.buffer[..FIRST]))?;
        let head = &self.queue.buffer;
        let (length, check) = (half(head, 0), half(head, 2));
        if length | check == 0 {
            self.queue.waiting = false; // that was all
            return Ok(None);
        }
        let (kind, start) = (head[5] & 15, head[7] as usize);
        if length ^ check != 0xffff || start < HEAD || start > length {
            return Err(Error::Damaged);
        }
        if length > LONGEST {
            return Err(Error::TooLarge);
        }
        self.queue.allowed = head[9];
        let ticks = self.host.ticks().to_le_bytes();
        self.queue.noise = sha256(&[&self.queue.noise, &ticks, &self.queue.buffer[..FIRST]]);
        if length > FIRST {
            let rest = &mut self.queue.buffer[FIRST..FIRST + filled(length - FIRST)];
            transfer(&mut self.host, 2, 0x8000, QUEUE_BLOCK, Data::Read(rest))?;
        }
        match kind {
            0 => Ok(Some(Message::Answer(start, length))),
            1 => Ok(Some(Message::Event(start, length))),
            2 => {
                // Another small head, whose last byte says how many words follow it.
                let skip = self.queue.buffer[start + 3] as usize * 4 + 4;
                Ok((start + skip <= length).then_some(Message::Frame(start + skip, length)))
            }
            3 => Err(Error::Unknown), // several together, although we said no
            _ => Ok(None),
        }
    }

    /// Let function 2 work as in Linux: when it is busy, and what it reports.
    pub(crate) fn prepare_queue(&mut self) -> Result<(), Error> {
        self.set_register(self.bus.base + 0x24, 0x2000_00f0)?;
        write(&mut self.host, 1, 0x1_0008, 0x40)?;
        let control = crate::sdio::read(&mut self.host, 1, 0x1_0009)?;
        write(&mut self.host, 1, 0x1_0009, control | 0x10)?;
        write(&mut self.host, 1, 0x1_001d, 0xc0)
    }
}

/// Whole blocks, or whole words if it is less than a block.
fn filled(length: usize) -> usize {
    length.next_multiple_of(if length > QUEUE_BLOCK { QUEUE_BLOCK } else { 4 })
}

/// Where the data of an event begins in its frame.
const EVENT: usize = 72;

/// What an event says. An error is the firmware's reason for giving up a search.
fn report(event: &[u8]) -> Result<Report, i32> {
    // A small header says where the Ethernet frame begins that the event is in.
    let Some(frame) = event.get(3).and_then(|skip| event.get(4 + *skip as usize * 4..)) else {
        return Ok(Report::Nothing);
    };
    let big = |at: usize| u32::from_be_bytes(frame[at..at + 4].try_into().unwrap());
    if frame.len() < EVENT || frame[12..14] != [0x88, 0x6c] || frame[19..24] != [0, 0x10, 0x18, 0, 1] {
        return Ok(Report::Nothing);
    }
    if big(28) != SEARCH_EVENT {
        return Ok(Report::Event(big(28), big(32), big(36), frame[27] & 1 != 0));
    }
    match (big(32), frame[EVENT..].get(12..)) {
        (8, Some(record)) => Ok(network(record).map_or(Report::Nothing, Report::Found)),
        (8, None) => Ok(Report::Nothing),
        (0, _) => Ok(Report::Done),
        (reason, _) => Err(reason as i32),
    }
}

/// Some networks hide their name; those are left out.
fn network(record: &[u8]) -> Option<Network> {
    if record.len() < 128 {
        return None;
    }
    let mut name = [0; 32];
    let length = record[18] as usize;
    name.get_mut(..length)?.copy_from_slice(&record[19..19 + length]);
    if name == [0; 32] {
        return None;
    }
    let signal = half(record, 78) as i16;
    let channel = if record[88] != 0 { record[88] } else { record[72] };
    let at = half(record, 116);
    let elements = record.get(at..at + half(record, 120)).unwrap_or(&[]);
    let (security, pmf) = if record[16] & 0x10 == 0 { (Security::Open, false) } else { security(elements) };
    Some(Network { name, signal: signal.clamp(-128, 0) as i8, channel, spec: half(record, 72) as u16, security, pmf, address: record[8..14].try_into().ok()? })
}

/// Keep the strongest ones, sorted, every name once: large networks have many access points.
pub fn insert(list: &mut [Option<Network>], new: Network) {
    let mut new = Some(new);
    let mut i = 0;
    while let (Some(slot), Some(network)) = (list.get_mut(i), new) {
        let same = slot.is_some_and(|old| old.name == network.name);
        let stronger = slot.is_none_or(|old| old.signal < network.signal);
        if stronger {
            let name = network.name;
            new = slot.replace(network);
            if same {
                return;
            }
            // The rest moves down, up to where the same name was.
            for slot in &mut list[i + 1..] {
                core::mem::swap(slot, &mut new);
                if new.is_none_or(|old| old.name == name) {
                    return;
                }
            }
            return;
        }
        if same {
            return;
        }
        i += 1;
    }
}
