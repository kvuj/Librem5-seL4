//! python3 tests/wpa.py > build/wpa_messages.rs
//! rustc --edition 2021 --test -O tests/brcm.rs -o build/brcm-test && build/brcm-test
#[path = "../src/brcm.rs"]
#[allow(dead_code)]
mod brcm;
#[path = "../src/sdio.rs"]
#[allow(dead_code)]
mod sdio;
#[path = "../src/scan.rs"]
#[allow(dead_code)]
mod scan;
#[path = "../src/sae.rs"]
#[allow(dead_code)]
mod sae;
#[path = "../src/wpa.rs"]
#[allow(dead_code)]
mod wpa;
#[path = "../src/net.rs"]
#[allow(dead_code)]
mod net;
#[path = "../src/join.rs"]
#[allow(dead_code)]
mod join;
#[path = "../build/wpa_messages.rs"]
#[allow(dead_code)]
mod messages;
#[path = "server.rs"]
#[allow(dead_code)]
mod server;
use brcm::{settings, Chip, Wifi, ID};
use join::End;
use server::Server;
use wpa::Security;
use sdio::{Data, Error, Host, Reply};
use scan::{insert, Network, Report, LONGEST};
use std::collections::{HashMap, VecDeque};

const SETTINGS_MAX: usize = 8192;
const RAM: u32 = 0x17_0000;
const SIZE: u32 = 3 * 8192 * 8 + 2 * 1024; // three banks of 64 KB, two of 1 KB
const EROM: u32 = 0x1810_9000;
const CPU: (u32, u32) = (0x1800_2000, 0x1810_2000); // registers, wrapper
const BUS: u32 = 0x1800_4000;
const RADIOS: [u32; 2] = [0x1810_1000, 0x1810_8000];
const POWER: u32 = 0x1801_2000;

/// The chip as the Linux driver describes it, and strict: a wrong order panics.
struct FakeChip {
    common: HashMap<u32, u8>, // function 0
    clocks: u8,
    window: [u8; 3],
    words: HashMap<u32, u32>,
    ram: Vec<u8>,
    start: [u8; 4], // memory at address 0
    fast: bool,
    commands: u32,
    fail_at: Option<u32>,
    flip_at: Option<u32>, // damage this write, if it goes to the memory
    flipped: bool,
    waited: u32,
    firmware: Firmware,
}

fn part(number: u32, revision: u32, masters: u32, slaves: u32) -> [u32; 2] {
    [0x4bf << 20 | number << 8 | 1, revision << 24 | slaves << 19 | masters << 14 | 1]
}

fn chip() -> FakeChip {
    let mut list = vec![];
    list.extend(part(0x800, 65, 0, 1)); // the common part: only a slave wrapper
    list.extend([0x1800_0000 | 5, 0x1810_0000 | 2 << 6 | 5]);
    list.extend(part(0x812, 80, 1, 0)); // radio 1
    list.extend([0x103, 0x1800_1000 | 5, RADIOS[0] | 3 << 6 | 5]);
    list.extend(part(0x83e, 14, 1, 0)); // processor: also a memory area with a separate size
    list.extend([0x203, 0x0000_0000 | 3 << 4 | 5, 0x0020_0000, CPU.0 | 5, 2 << 6 | 0x1777_7000 | 5, CPU.1 | 3 << 6 | 5]);
    list.extend(part(0x829, 28, 1, 0)); // bus; a 64 bit address with a 64 bit size first
    list.extend([0x303, 0x2000_0000 | 3 << 4 | 13, 1, 0x1000_0000 | 8, 0x0666_6005, BUS | 1 << 4 | 5, 0x1810_4000 | 3 << 6 | 5]);
    list.extend(part(0x812, 80, 1, 0)); // radio 2
    list.extend([0x403, 0x1800_8000 | 5, RADIOS[1] | 3 << 6 | 5]);
    list.extend(part(0x135, 0, 0, 0)); // no wrapper: skipped
    list.extend([0x1111_1000 | 5]);
    list.extend(part(0x827, 40, 0, 0)); // power control, has no wrapper either
    list.extend([POWER | 5]);
    list.push(15);
    let mut words: HashMap<u32, u32> = list.iter().enumerate().map(|(i, w)| (EROM + i as u32 * 4, *w)).collect();
    words.insert(0x1800_0000, 1 << 28 | 2 << 16 | ID as u32);
    words.insert(0x1800_00fc, EROM);
    words.insert(0x1800_00ac, 0x40);
    words.insert(POWER + 0x600, 0x101);
    words.insert(CPU.0 + 4, 2 << 4 | 3);
    words.insert(CPU.1 + 0x408, 1); // the processor is running
    for radio in RADIOS { words.insert(radio + 0x408, 1); }
    FakeChip {
        common: HashMap::from([(2, 0), (7, 0x40)]), clocks: 0, window: [0; 3], words, ram: vec![0xaa; SIZE as usize],
        start: [0; 4], fast: false, commands: 0, fail_at: None, flip_at: None, flipped: false, waited: 0, firmware: Firmware::default(),
    }
}

impl FakeChip {
    fn count(&mut self) -> Result<(), Error> {
        self.commands += 1;
        if self.fail_at.is_some_and(|at| self.commands >= at) { Err(Error::Damaged) } else { Ok(()) }
    }
    fn word(&self, at: u32) -> u32 { *self.words.get(&at).unwrap_or(&0) }
    fn halted(&self) -> bool { self.word(CPU.1 + 0x408) & 0x21 == 0x21 && self.word(CPU.1 + 0x800) & 1 == 0 }
    /// Would the firmware start? The first bytes say how long firmware and settings are.
    fn running(&self) -> bool {
        let length = u32::from_le_bytes(self.ram[4..8].try_into().unwrap()) as usize;
        let sum = u32::from_le_bytes(self.ram[8..12].try_into().unwrap());
        if length > self.ram.len() || length < 12 { return false }
        let end = u32::from_le_bytes(self.ram[self.ram.len() - 4..].try_into().unwrap());
        let words = (end & 0xffff) as usize;
        self.word(CPU.1 + 0x800) & 1 == 0 && self.word(CPU.1 + 0x408) == 1
            && self.start == self.ram[..4]
            && self.ram[12..length].iter().map(|b| *b as u32).sum::<u32>() == sum
            && end >> 16 == !end & 0xffff
            && self.ram[self.ram.len() - 4 - words * 4..].starts_with(b"boardtype=0x1\0")
            && self.word(BUS + 0x48) == 4 << 16
            && self.clocks & 2 != 0
    }
    fn get(&self, at: u32) -> u8 {
        assert!(self.clocks & 0x1b != 0, "no clock is on");
        if at < 4 { return self.start[at as usize] }
        if (RAM..RAM + SIZE).contains(&at) {
            assert!(self.halted(), "memory while the processor runs");
            return self.ram[(at - RAM) as usize];
        }
        let mut word = self.word(at & !3);
        if at & !3 == BUS + 0x20 { word = self.firmware.status }
        if at & !3 == BUS + 0x4c { word = self.firmware.mail }
        if at & !3 == CPU.0 + 0x44 {
            assert!(self.halted());
            word = if self.word(CPU.0 + 0x40) < 3 { 0x7_0007 } else { 0x200 };
        }
        word.to_le_bytes()[at as usize & 3]
    }
    fn set(&mut self, at: u32, value: u32) {
        match at {
            0 => { assert!(self.halted()); self.start = value.to_le_bytes() }
            _ if (RAM..RAM + SIZE).contains(&at) => {
                assert!(self.halted(), "memory while the processor runs");
                self.ram[(at - RAM) as usize..][..4].copy_from_slice(&value.to_le_bytes());
            }
            _ if at == BUS + 0x20 => self.firmware.status &= !value,
            _ if at == BUS + 0x40 => { assert_eq!(value, 2); self.firmware.mail = 0 }
            _ => {
                assert!(at >= 0x1800_0000, "write to {at:#x}");
                self.words.insert(at, value);
            }
        }
    }
}

impl Host for FakeChip {
    fn command(&mut self, index: u32, arg: u32, reply: Reply) -> Result<u32, Error> {
        self.count()?;
        assert_eq!((index, reply), (52, Reply::Checked));
        assert_eq!(arg & (1 << 27 | 1 << 8), 0);
        let (writing, function, at, value) = (arg >> 31 == 1, arg >> 28 & 7, arg >> 9 & 0x1_ffff, arg as u8);
        if function == 1 { assert_eq!(self.common[&2] & 2, 2, "function 1 is off") }
        let old = match (function, at) {
            (0, 3) => self.common[&2] & if self.running() { 0xff } else { !4 },
            (0, _) => *self.common.get(&at).unwrap_or(&0),
            (1, 0x1_000e) => self.clocks | if self.clocks & 9 != 0 { 0x40 } else { 0 } | if self.clocks & 0x12 != 0 { 0xc0 } else { 0 },
            _ => 0,
        };
        if writing {
            match (function, at) {
                (0, 3) => panic!("read only"),
                (0, _) => { self.common.insert(at, value); }
                (1, 0x1_000e) => self.clocks = value,
                (1, 0x1_000a..=0x1_000c) => self.window[at as usize - 0x1_000a] = value,
                (1, 0x1_000f | 0x1_001f) => {}
                (1, 0x1_0008 | 0x1_0009 | 0x1_001d) => { self.words.insert(at, value as u32); }
                _ => panic!("write to {function}:{at:#x}"),
            }
        }
        Ok(0x1000 | old as u32)
    }

    fn data(&mut self, index: u32, arg: u32, block: usize, data: Data) -> Result<u32, Error> {
        self.count()?;
        if arg >> 28 & 7 == 2 { return self.queue(index, arg, block, data) }
        assert_eq!((index, arg >> 28 & 7, arg >> 26 & 1), (53, 1, 1));
        assert!(self.fast && self.common[&7] & 3 == 2, "both sides must use four data lines");
        let count = (arg & 0x1ff) as usize;
        let size = if arg >> 27 & 1 == 1 {
            assert_eq!((block, self.common[&0x110], self.common[&0x111]), (64, 64, 0));
            count * 64
        } else {
            assert_eq!(block, count);
            count
        };
        let at = arg >> 9 & 0x1_ffff;
        assert_eq!(at & 0x8000, 0x8000, "32 bit access");
        let offset = at & 0x7fff;
        assert!(count > 0 && size % 4 == 0 && at % 4 == 0 && at < 1 << 16 && offset as usize + size <= 0x8000);
        let address = (self.window[0] as u32) << 8 | (self.window[1] as u32) << 16 | (self.window[2] as u32) << 24;
        let address = address + offset;
        let reading = matches!(data, Data::Read(_));
        assert_eq!(arg >> 31 == 0, reading);
        match data {
            Data::Read(bytes) => {
                assert_eq!(bytes.len().next_multiple_of(4), size);
                for (i, byte) in bytes.iter_mut().enumerate() { *byte = self.get(address + i as u32) }
            }
            Data::Write(bytes) => {
                assert_eq!(bytes.len().next_multiple_of(4), size);
                for (i, part) in bytes.chunks(4).enumerate() {
                    let mut word = [0; 4];
                    word[..part.len()].copy_from_slice(part);
                    if self.flip_at == Some(self.commands) && address < 0x1800_0000 {
                        word[0] ^= 1;
                        self.flipped = true;
                    }
                    self.set(address + i as u32 * 4, u32::from_le_bytes(word));
                }
            }
        }
        Ok(0x1000)
    }
    fn fast(&mut self) { self.fast = true }
    fn wait_ms(&mut self, ms: u32) {
        self.waited += ms;
        self.firmware.arrive();
    }
}

impl Host for &mut FakeChip {
    fn command(&mut self, index: u32, arg: u32, reply: Reply) -> Result<u32, Error> { (**self).command(index, arg, reply) }
    fn data(&mut self, index: u32, arg: u32, block: usize, data: Data) -> Result<u32, Error> { (**self).data(index, arg, block, data) }
    fn fast(&mut self) { (**self).fast() }
    fn wait_ms(&mut self, ms: u32) { (**self).wait_ms(ms) }
}

/// The running firmware, at the other end of function 2.
#[derive(Default)]
struct Firmware {
    status: u32,
    mail: u32,
    out: VecDeque<Vec<u8>>,   // messages that can be read
    later: VecDeque<Vec<u8>>, // and that come while the driver waits
    reading: Vec<u8>,         // the rest of the current one
    next: u8,                 // number of the driver's next message
    sent: u8,
    rules: Vec<u8>,
    rules_done: bool,
    listens: bool,
    up: bool,
    searches: u32,
    commands: u32,
    // How it behaves.
    new_kind: bool,
    silent: bool,
    refuses: Option<&'static str>,
    events: Vec<Vec<u8>>, // what a search brings
    late: bool,
    address: Option<[u8; 6]>, // instead of its own
    point: Point,
}

/// The access point and the router behind it.
#[derive(Default)]
struct Point {
    settings: HashMap<String, Vec<u8>>,
    last: String,
    saving: bool,
    keys: Vec<Vec<u8>>,
    done: Vec<&'static str>,
    router: Option<Server>,
    // How it behaves.
    open: bool,
    absent: bool,
    deaf: bool, // to our first answer, as with a wrong password
    old_command: bool, // "join" is not known
    version: (u16, u16, Option<u16>), // of the firmware, and of "join"
    quick: bool, // login messages come before the answer to a command
    pmf: bool,
    wpa3: bool,
    both: bool, // it says that it has WPA2 too
    begins: u32,     // the event that wants us to begin
    busy: bool,      // it first wants a token back
    no_reason: bool, // a wrong password only ends in silence
    sae: Option<sae::Sae>,
    early: bool, // it still knows us from before
    guided: Vec<u16>, // what the firmware was told while it joins
    key3: [u8; 32],   // from the login
    keys3: Vec<u8>,   // for the handshake
}

impl Firmware {
    fn put(&mut self, message: Vec<u8>) {
        self.out.push_back(message);
        self.status |= 0x40;
    }
    fn arrive(&mut self) {
        if let Some(mut message) = self.later.pop_front() {
            message[9] = self.next.wrapping_add(4); // how much room there is now
            self.put(message);
        }
    }
    /// A message with its head; the room for data in the head differs.
    fn message(&mut self, kind: u8, data: &[u8]) -> Vec<u8> {
        let start = 12 + self.sent as usize % 3 * 2;
        let length = (start + data.len()) as u16;
        let mut all = vec![];
        all.extend(length.to_le_bytes());
        all.extend((!length).to_le_bytes());
        all.extend([self.sent, kind | 0x40, 9, start as u8, 0, self.next.wrapping_add(4), 0, 0]);
        self.sent = self.sent.wrapping_add(1);
        all.resize(start, 0xee);
        all.extend(data);
        all
    }
    fn receive(&mut self, all: &[u8]) {
        let half = |at: usize| u16::from_le_bytes([all[at], all[at + 1]]);
        let word = |at: usize| u32::from_le_bytes(all[at..at + 4].try_into().unwrap());
        let length = half(0) as usize;
        assert_eq!(half(0) ^ half(2), 0xffff);
        assert!(length <= all.len() && all.len() - length < 256, "{length} of {}", all.len());
        assert!(all[length..].iter().all(|b| *b == 0));
        assert_eq!((all[4], all[6], all[7]), (self.next, 0, 12), "head");
        self.next = self.next.wrapping_add(1);
        if all[5] == 2 {
            assert_eq!(all[8..16], [0, 0, 0, 0, 0x20, 0, 0, 0]);
            return self.packet(&all[16..length]);
        }
        assert_eq!(all[5], 0);
        self.commands += 1;
        assert_eq!(word(8), 0);
        let (command, size, flags) = (word(12), word(16) as usize, word(20));
        assert_eq!((size, flags & 0xfffd, word(24)), (length - 28, 0, 0));
        assert_eq!(flags >> 16, self.commands & 0xffff);
        let data = &all[28..length];
        let set = flags & 2 != 0;
        let numbers = [(2, "up"), (20, "kind"), (26, "name"), (86, "saving"), (12, "rate"), (127, "signal")];
        let (name, value) = if let Some((_, name)) = numbers.iter().find(|n| n.0 == command) { (*name, data) } else {
            assert_eq!(command, if set { 263 } else { 262 });
            let end = data.iter().position(|b| *b == 0).unwrap();
            (std::str::from_utf8(&data[..end]).unwrap(), &data[end + 1..])
        };
        if self.silent { return }
        let (mut joins, mut goes_on, mut login) = (false, false, None);
        let mut status = if self.refuses == Some(name) { -23i32 } else { 0 };
        match name {
            _ if status != 0 => {}
            "bus:txglom" => assert_eq!((set, value), (true, &[0; 4][..])),
            "clmload" => {
                assert!(set && !self.rules_done);
                let first = if self.rules.is_empty() { 2 } else { 0 };
                let part = &value[12..];
                assert!(part.len() == 1400 || value[0] & 4 != 0);
                assert_eq!((value[0] & !4, value[1], value[2], value[3]), (first, 0x10, 2, 0));
                assert_eq!(value[4..12], [(part.len() as u32).to_le_bytes(), [0; 4]].concat());
                self.rules.extend(part);
                self.rules_done = value[0] & 4 != 0;
            }
            "event_msgs" => {
                assert!(set && value.len() == 16);
                let on: Vec<usize> = (0..128).filter(|i| value[i / 8] >> (i % 8) & 1 == 1).collect();
                assert_eq!(on, [0, 3, 5, 6, 7, 11, 12, 16, 36, 69]);
                self.listens = true;
            }
            "up" => { assert_eq!((set, value), (true, &[0; 4][..])); self.up = true }
            "scan_ver" => { assert_eq!((set, value.len()), (false, 4)); if !self.new_kind { status = -23 } }
            "wlc_ver" => assert!(!set),
            "join_ver" => { assert!(!set); if self.point.version.2.is_none() { status = -23 } }
            "escan" => {
                assert!(set && self.up && self.listens);
                let mut want = vec![];
                want.extend(if self.new_kind { 2u32 } else { 1 }.to_le_bytes());
                want.extend([1, 0, 0x34, 0x12]);
                if self.new_kind { want.extend([2, 0, 72, 0]) }
                want.extend([0; 36]);
                want.extend([0xff; 6]);
                want.extend([2, 0]);
                if self.new_kind { want.extend([0; 4]) }
                want.extend([0xff; 16]);
                want.extend([0; 4]);
                assert_eq!(want.len(), 8 + if self.new_kind { 72 } else { 64 });
                assert_eq!(value, want);
                self.searches += 1;
            }
            "cap" => assert_eq!((set, value.len()), (false, 1024)),
            "event_msgs_ext" => assert_eq!((set, value), (true, &[&[1, 1, 25, 0][..], &[0; 24], &[4]].concat()[..])),
            "assoc_mgr_cmd" => {
                assert!(set && self.point.wpa3 && value[..2] == [0; 2]);
                let half = |at: usize| u16::from_le_bytes([value[at], value[at + 1]]);
                match half(4) {
                    0 => {
                        assert_eq!((value.len(), half(2)), (8, 8));
                        self.point.guided.push(half(6));
                        goes_on = half(6) == 0;
                    }
                    3 => {
                        let frame = &value[6..6 + half(2) as usize];
                        assert_eq!(value.len(), 6 + frame.len() + 2);
                        assert_eq!(frame[..24], [&[0xb0, 0, 0, 0][..], &server::ROUTER, &server::PHONE, &server::ROUTER, &[0; 2]].concat());
                        login = Some(frame[24..].to_vec());
                    }
                    other => panic!("{other}"),
                }
            }
            "mfp" if !set => assert_eq!(value.len(), 512),
            "cur_etheraddr" if set => { assert!(!self.up && value.len() == 6); self.address = Some(value.try_into().unwrap()) }
            "rate" => assert_eq!((set, value), (false, &[0; 4][..])),
            "signal" => assert_eq!((set, value), (false, &[0; 12][..])),
            "cur_etheraddr" | "assoc_req_ies" => { assert_eq!((set, value.len()), (false, 512)) }
            "roam_off" | "wpaie" | "wpa_auth" | "auth" | "wsec" | "mfp" | "kind" => {
                assert!(set && self.up && self.point.keys.is_empty());
                self.point.settings.insert(name.into(), value.to_vec());
                self.point.last = name.into();
            }
            "saving" => { assert_eq!((set, value), (true, &[2, 0, 0, 0][..])); self.point.saving = true }
            "join" if self.point.old_command => status = -23,
            "join" | "name" => {
                let mut place = [0; 36];
                place[0] = 12; place[4..16].copy_from_slice(b"Test network");
                // The list in Linux and in bcmdhd, unless "join_ver" is known.
                let new = self.point.version.2.map_or([(14, 2), (14, 4), (16, 1), (16, 2), (17, 0), (18, 3)].contains(&(self.point.version.0, self.point.version.1)), |join| join == 1);
                let version = if new { &[1, 0, 0, 0][..] } else { &[] };
                assert!(set);
                assert_eq!(value, if name == "join" { [version, &place, &[0xff, 0, 0, 0, 16, 0, 0, 0, 0x40, 1, 0, 0, 0x90, 1, 0, 0], &[0xff; 4], version, &server::ROUTER, &[0, 0, 1, 0, 0, 0, 42, 0xd0]].concat() } else { place.to_vec() });
                let has = |name: &str, want: &[u8]| assert_eq!(self.point.settings[name], want, "{name}");
                let locked = !self.point.open;
                let (wpa3, pmf) = (self.point.wpa3, self.point.pmf && self.refuses != Some("mfp"));
                has("wpaie", if !locked { &[] } else if wpa3 { messages::CHOSEN3 } else if pmf { messages::CHOSEN_PMF } else { messages::CHOSEN });
                has("wpa_auth", &[if locked && !wpa3 { 0x80 } else { 0 }, 0, if wpa3 { 4 } else { 0 }, 0]);
                let mfp = if wpa3 { Some(2) } else { pmf.then_some(1) };
                assert_eq!(self.point.settings.get("mfp"), mfp.map(|mfp| vec![mfp, 0, 0, 0]).as_ref());
                if mfp.is_some() { assert_eq!(self.point.last, "wpa_auth") }
                has("wsec", &[if locked { 4 } else { 0 }, 0, 0, 0]);
                has("kind", &[1, 0, 0, 0]);
                has("auth", &[if wpa3 { 3 } else { 0 }, 0, 0, 0]);
                joins = true;
            }
            "wsec_key" => {
                assert_eq!((set, value.len()), (true, 164));
                self.point.done.push("key");
                self.point.keys.push(value.to_vec());
            }
            other => panic!("unknown command {other}"),
        }
        let mut answer = vec![];
        answer.extend(command.to_le_bytes());
        answer.extend((size as u32).to_le_bytes());
        answer.extend((flags | (status != 0) as u32).to_le_bytes());
        answer.extend(status.to_le_bytes());
        match name {
            "rate" => answer.extend(1733u32.to_le_bytes()),
            "signal" => answer.extend([&(-46i32).to_le_bytes()[..], &[0; 8]].concat()),
            "cur_etheraddr" => answer.extend([&self.address.unwrap_or(server::PHONE)[..], &[0; 506]].concat()),
            // As sent when it joined: the name, and then what we chose.
            "assoc_req_ies" => answer.extend([&b"\0\x0cTest network"[..], if self.point.settings["wpaie"].len() > 0 { &self.point.settings["wpaie"] } else { messages::CHOSEN }, &[0; 476]].concat()),
            "wlc_ver" => answer.extend([[1u16, 16, 0, 0, 0, 0, self.point.version.0, self.point.version.1].map(u16::to_le_bytes).as_flattened(), &[0; 496]].concat()),
            "join_ver" => answer.extend([[1u16, 8, self.point.version.2.unwrap_or(0), 0].map(u16::to_le_bytes).as_flattened(), &[0; 504]].concat()),
            "cap" => answer.extend([if self.point.wpa3 { &b"ap sta wme 802.11h sae extsae "[..] } else { &b"ap sta sae extsaex "[..] }, &[0; 500]].concat()),
            _ => if self.commands % 2 == 0 { answer.extend(data) },
        }
        if self.point.quick {
            for answer in login.take().map_or(vec![], |login| self.point.login(&login)) {
                let answer = self.message(1, &event(3, answer[4] as u32, &answer));
                self.put(answer);
            }
        }
        let old = { let mut old = answer.clone(); old[10] ^= 0x55; old }; // of another command
        let (old, answer) = (self.message(0, &old), self.message(0, &answer));
        self.put(old);
        if self.late { self.later.push_back(answer) } else { self.put(answer) }
        if joins {
            let mut come = vec![];
            if self.point.absent { come.push(self.message(1, &event(0, 3, &[]))) } else if self.point.wpa3 {
                let mut data = [&[1, 0, 52, 0, 12, 0, 0, 0][..], b"Test network", &[0; 20], &server::ROUTER, &[0; 2], &[0, 0x0f, 0xac, 8]].concat();
                data.resize(52, 0);
                // Both kinds may come. The older one also comes when there is nothing to do.
                if self.point.begins != 194 { come.push(self.message(1, &event(36, 0, &[]))) }
                if self.point.begins != 194 { come.push(self.message(1, &event(36, 0, &data))) }
                if self.point.begins != 36 { come.push(self.message(1, &event(194, 0, &data))) }
            } else {
                let mut link = event(16, 0, &[]);
                let at = link.len() - 48 + 3;
                come.push(self.message(1, &link)); // the end of an earlier connection
                come.push(self.message(1, &event(7, 0, &[1, 2])));
                link[at] = 1;
                come.push(self.message(1, &link));
                come.push(self.message(1, &event(0, 0, &[])));
                if !self.point.open { come.push(self.from_point(messages::FIRST)) }
            }
            self.later.extend(come);
        }
        if let Some(login) = login {
            // First only that it was sent. Then the answer.
            let sent = self.message(1, &event(3, 0, &[]));
            self.later.push_back(sent);
            for answer in self.point.login(&login) {
                let status = answer[4] as u32;
                let answer = self.message(1, &event(3, status, &answer));
                self.later.push_back(answer);
            }
        }
        if goes_on && status == 0 {
            assert_eq!(self.point.guided, [1, 0]);
            if self.point.early {
                // As on the phone, 2026-12-24. The reason is the word after the status.
                let mut refusal = event(7, 1, &[]);
                refusal[4 + 12 + 12 + 4 + 8 + 3] = 30;
                let messages = [self.message(1, &refusal), self.message(1, &event(0, 1, &[]))];
                self.later.extend(messages);
                return;
            }
            let joined = self.message(1, &event(0, 0, &[]));
            let first = self.from_point(messages::FIRST3);
            self.later.extend([joined, first]);
        }
        if name == "escan" && status == 0 {
            for event in self.events.clone() {
                let message = self.message(1, &event);
                if self.late { self.later.push_back(message) } else { self.put(message) }
            }
        }
    }
}

/// The access point's side of WPA3, with the parts that tests/sae.rs and tests/wpa.rs check.
impl Point {
    fn login(&mut self, message: &[u8]) -> Vec<Vec<u8>> {
        let mut out = [0; sae::LONGEST];
        if std::mem::take(&mut self.busy) {
            return vec![[&[3, 0, 1, 0, 76, 0, 19, 0], &[7; 32][..]].concat()];
        }
        let mut answers = vec![];
        let mut message = message.to_vec();
        if message[2] == 1 {
            if message.len() == 136 {
                assert_eq!(message[8..40], [7; 32]);
                message.drain(8..40);
            }
            let sae = sae::Sae::new(b"correct horse 42", server::ROUTER, server::PHONE, &[42; 32]).unwrap();
            let length = sae.first(&[], &mut out);
            answers.push(out[..length].to_vec());
            self.sae = Some(sae);
        }
        match self.sae.as_mut().unwrap().receive(&message, &mut out) {
            sae::Next::Send(length) => self.key3[..length.min(32)].copy_from_slice(&out[8..length]), // sent after ours, see below
            sae::Next::Done(key) => {
                answers.push([&[3, 0, 2, 0, 0, 0, 1, 0], &self.key3[..]].concat());
                self.key3 = key;
            }
            sae::Next::WrongPassword if self.no_reason => {}
            sae::Next::WrongPassword => answers.push(vec![3, 0, 2, 0, 15, 0]),
            other => panic!("{other:?}"),
        }
        answers
    }

    fn seal(&self, message: &[u8], data: &[u8]) -> Vec<u8> {
        // RFC 3394
        let aes = wpa::Aes::new(&self.keys3[16..32]);
        let mut data = data.to_vec();
        if data.len() % 8 != 0 { data.push(0xdd); data.resize(data.len().next_multiple_of(8), 0) }
        let count = data.len() / 8;
        let mut sealed = [&[0xa6; 8][..], &data].concat();
        for step in 1..=6 * count {
            let at = ((step - 1) % count + 1) * 8;
            let mut block: [u8; 16] = [&sealed[..8], &sealed[at..at + 8]].concat().try_into().unwrap();
            aes.encrypt(&mut block);
            block[7] ^= step as u8;
            sealed[..8].copy_from_slice(&block[..8]);
            sealed[at..at + 8].copy_from_slice(&block[8..]);
        }
        let mut whole = message[..99].to_vec();
        whole[97..].copy_from_slice(&(sealed.len() as u16).to_be_bytes());
        whole.extend(sealed);
        let length = whole.len() as u16 - 4;
        whole[2..4].copy_from_slice(&length.to_be_bytes());
        whole[81..97].fill(0);
        let sum = wpa::cmac(&self.keys3[..16], &[&whole]);
        whole[81..97].copy_from_slice(&sum);
        whole
    }

    fn keys(number: u8) -> Vec<u8> {
        [&[0xdd, 22, 0, 0x0f, 0xac, 1, number, 0][..], &[number; 16], &[0xdd, 28, 0, 0x0f, 0xac, 9, number + 3, 0], &[0; 6], &[number + 3; 16]].concat()
    }

    /// A message of the handshake from the phone.
    fn handshake(&mut self, message: &[u8]) -> (&'static str, Option<Vec<u8>>) {
        if message[5..7] == [1, 8] {
            let (ours, theirs): (&[u8], &[u8]) = (&messages::FIRST3[17..49], &message[17..49]);
            let (a, b) = (server::PHONE.min(server::ROUTER), server::PHONE.max(server::ROUTER));
            self.keys3 = vec![0; 48];
            wpa::kdf256(&self.key3, b"Pairwise key expansion", &[&a, &b, ours.min(theirs), ours.max(theirs)].concat(), &mut self.keys3);
            assert_eq!(message[99..], *messages::CHOSEN3);
        }
        let mut copy = message.to_vec();
        copy[81..97].fill(0);
        assert_eq!(message[81..97], wpa::cmac(&self.keys3[..16], &[&copy]), "check value");
        match message[5..7] {
            [1, 8] => ("second", Some(self.seal(messages::THIRD3, &[&hex(if self.both { "301e0100000fac040100000fac040200000fac02000fac0880000000000fac06" } else { "301a0100000fac040100000fac040100000fac08c0000000000fac06" })[..], &Point::keys(1)].concat()))),
            [3, 8] => ("fourth", None),
            [3, 0] => ("group", None),
            _ => panic!("{:?}", &message[5..7]),
        }
    }
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap()).collect()
}

impl Firmware {
    /// A packet from the network, which has a head of its own.
    fn packet_message(&mut self, packet: &[u8]) -> Vec<u8> {
        let skip = packet.len() % 3;
        let head = [&[0x20, 0, 0, skip as u8][..], &vec![0xcc; skip * 4]].concat();
        self.message(2, &[&head, packet].concat())
    }
    fn from_point(&mut self, message: &[u8]) -> Vec<u8> {
        self.packet_message(&[&server::PHONE[..], &server::ROUTER, &[0x88, 0x8e], message].concat())
    }
    fn packet(&mut self, packet: &[u8]) {
        if packet[12..14] == [0x88, 0x8e] {
            assert_eq!(packet[..12], [server::ROUTER, server::PHONE].concat());
            assert!(!self.point.open);
            let message = &packet[14..];
            if self.point.wpa3 {
                let (what, answer) = self.point.handshake(message);
                self.point.done.push(what);
                if let Some(answer) = answer { let answer = self.from_point(&answer); self.later.push_back(answer) }
                return;
            }
            let (what, answer) = match message {
                messages::SECOND if !self.point.pmf => ("second", Some(messages::THIRD)),
                messages::SECOND_PMF if self.point.pmf => ("second", Some(messages::THIRD_PMF)),
                messages::SECOND if self.refuses == Some("mfp") => ("second", Some(messages::THIRD_PMF)),
                messages::FOURTH => ("fourth", None),
                messages::GROUP_ANSWER => ("group", None),
                _ => ("wrong", None),
            };
            self.point.done.push(what);
            if self.point.deaf || what == "wrong" { return }
            if let Some(answer) = answer { let answer = self.from_point(answer); self.later.push_back(answer) }
            return;
        }
        assert!(self.point.open || self.point.keys.len() >= 2, "data before the keys");
        if let Some(answer) = self.point.router.as_mut().unwrap().answer(packet) {
            let answer = self.packet_message(&answer);
            self.later.push_back(answer);
        }
    }
}

impl FakeChip {
    fn queue(&mut self, index: u32, arg: u32, block: usize, data: Data) -> Result<u32, Error> {
        let reading = matches!(data, Data::Read(_));
        assert_eq!((index, arg >> 31 == 0, arg >> 26 & 1 == 0, arg >> 9 & 0x1_ffff), (53, reading, reading, 0x8000));
        assert!(self.running() && self.common[&2] & 4 == 4 && self.fast);
        assert_eq!(self.window, [0, 0, 0x18]);
        assert_eq!((self.word(0x1_0008), self.word(0x1_0009), self.word(0x1_001d)), (0x40, 0x10, 0xc0));
        assert_eq!(self.word(BUS + 0x24), 0x2000_00f0);
        let count = (arg & 0x1ff) as usize;
        assert!(count > 0);
        let size = if arg >> 27 & 1 == 1 {
            assert_eq!((block, self.common[&0x210], self.common[&0x211]), (256, 0, 1));
            count * 256
        } else {
            assert!(block == count && count % 4 == 0 && count <= 256);
            count
        };
        match data {
            Data::Read(bytes) => {
                assert_eq!(bytes.len(), size);
                let firmware = &mut self.firmware;
                if firmware.reading.is_empty() {
                    assert_eq!(size, 64);
                    firmware.reading = firmware.out.pop_front().unwrap_or(vec![0]);
                    if !firmware.late { firmware.arrive() }
                } else {
                    assert!(size >= firmware.reading.len() && size - firmware.reading.len() < 256);
                }
                let length = size.min(firmware.reading.len());
                bytes.fill(0);
                bytes[..length].copy_from_slice(&firmware.reading[..length]);
                firmware.reading.drain(..length);
            }
            Data::Write(bytes) => {
                assert_eq!(bytes.len(), size);
                assert!(self.firmware.reading.is_empty());
                self.firmware.receive(bytes);
            }
        }
        Ok(0x1000)
    }
}

fn firmware(length: usize) -> Vec<u8> {
    let mut data: Vec<u8> = (0..length).map(|i| (i * 31 + i / 251) as u8).collect();
    let sum: u32 = data[12..].iter().map(|b| *b as u32).sum();
    data[4..8].copy_from_slice(&(length as u32).to_le_bytes());
    data[8..12].copy_from_slice(&sum.to_le_bytes());
    data
}

const TEXT: &[u8] = b"# comment = no\r\nboardtype=0x1\r\n\r\n  name=a b \nRAW1=80\nnonsense\nboardrev=0x12\nx=";

fn prepared(text: &[u8]) -> Vec<u8> {
    let mut out = [0; SETTINGS_MAX];
    let length = settings(text, &mut out).unwrap();
    out[..length].to_vec()
}

#[test]
fn settings_are_what_linux_makes_of_them() {
    let mut want = b"boardtype=0x1\0name=a b\0boardrev=0x12\0x=\0".to_vec(); // 42 bytes
    want.resize(44, 0);
    want.extend([11, 0, 0xf4, 0xff]);
    assert_eq!(prepared(TEXT), want);
    assert!(prepared(b"a=1").starts_with(b"a=1\0boardrev=0xff\0\0"));
    let long = b"name=value\n".repeat(1000);
    assert_eq!(settings(&long, &mut [0; SETTINGS_MAX]), None);
    for length in 0..40 { // always a zero at the end, whatever the length
        let made = prepared(&[&b"k="[..], &vec![b'v'; length]].concat());
        assert_eq!((made.len() % 4, made[made.len() - 5]), (0, 0));
    }
}

#[test]
fn wakes_loads_and_starts() {
    for length in [12, 63, 64, 1000, 1024, 32768, 100_001, SIZE as usize - 48] {
        let mut fake = chip();
        let mut wifi = Wifi::new(&mut fake);
        assert_eq!(wifi.wake(), Ok(Chip { id: ID, revision: 2, memory: SIZE }));
        assert_eq!(wifi.load(&firmware(length), &prepared(TEXT)), Ok(()), "length {length}");
        assert_eq!(wifi.step, 9);
        assert!(fake.running());
        assert_eq!(&fake.ram[..length], firmware(length));
        assert_eq!(fake.common[&2], 6);
        // Settings so long that they begin in the 32 KB window before the last one.
        let long = [TEXT, b"\n", &b"long=setting\n".repeat(300)].concat();
        let mut other = chip();
        let mut wifi = Wifi::new(&mut other);
        wifi.wake().unwrap();
        if length < 150_000 { assert_eq!(wifi.load(&firmware(length), &prepared(&long)), Ok(())) }
        assert_eq!(fake.common[&0xf1], 2);
        assert_eq!(fake.word(POWER + 0x600), 0x101 | 2 << 13);
        for radio in RADIOS { assert_eq!((fake.word(radio + 0x800), fake.word(radio + 0x408)), (1, 7)) }
    }
}

#[test]
fn stops_when_something_is_wrong() {
    let mut other = chip();
    other.words.insert(0x1800_0000, 1 << 28 | 4345);
    let mut wifi = Wifi::new(&mut other);
    assert_eq!((wifi.wake(), wifi.step), (Err(Error::Unknown), 3));

    let mut endless = chip(); // a list of parts without an end
    for i in 0..2048 { endless.words.insert(EROM + i * 4, 0); }
    assert_eq!(Wifi::new(&mut endless).wake(), Err(Error::Unknown));

    let mut fake = chip();
    let mut wifi = Wifi::new(&mut fake);
    wifi.wake().unwrap();
    assert_eq!(wifi.load(&firmware(SIZE as usize), &prepared(TEXT)), Err(Error::TooLarge));
    assert_eq!(wifi.load(&[1, 2], &prepared(TEXT)), Err(Error::TooLarge));

    // Firmware that does not start: the wait ends.
    let mut bad = firmware(5000);
    bad[4000] ^= 1;
    let mut fake = chip();
    let mut wifi = Wifi::new(&mut fake);
    wifi.wake().unwrap();
    assert_eq!((wifi.load(&bad, &prepared(TEXT)), wifi.step), (Err(Error::NotReady), 9));
    assert!(fake.waited < 5000);
}

#[test]
fn errors_at_any_moment_are_reported() {
    let (code, text) = (firmware(3000), prepared(TEXT));
    let start = |fake: &mut FakeChip| {
        let mut wifi = Wifi::new(fake);
        wifi.wake().and_then(|_| wifi.load(&code, &text))
    };
    let mut good = chip();
    start(&mut good).unwrap();
    for at in 1..=good.commands {
        let mut bad = FakeChip { fail_at: Some(at), ..chip() };
        assert_eq!(start(&mut bad), Err(Error::Damaged), "at command {at}");
    }
    // One wrong bit while writing to the memory is noticed, wherever it is.
    let mut found = 0;
    for at in 1..=good.commands {
        let mut bad = FakeChip { flip_at: Some(at), ..chip() };
        let result = start(&mut bad);
        found += bad.flipped as u32;
        assert_eq!(result, if bad.flipped { Err(Error::Damaged) } else { Ok(()) }, "at command {at}");
    }
    assert!(found > 3000 / 1024, "only {found} writes to the memory");
}

fn event(kind: u32, status: u32, data: &[u8]) -> Vec<u8> {
    let skip = data.len() % 3; // words between the two heads
    let mut all = vec![0x20, 0, 0, skip as u8];
    all.resize(4 + skip * 4, 0xdd);
    all.extend([[1; 6], [2; 6]].concat());
    all.extend([0x88, 0x6c, 0x80, 1, 0, 0, 0, 0, 0x10, 0x18, 0, 1]);
    all.extend([0, 2, 0, 0]);
    for word in [kind, status, 0, 0, data.len() as u32] { all.extend(word.to_be_bytes()) }
    all.extend([0; 24]);
    all.extend(data);
    all
}

/// `more`: length of what follows the record; the network's elements are at its end.
fn found(name: &[u8], signal: i16, channel: u8, locked: bool, more: usize) -> Vec<u8> {
    let mut record = vec![0; 128 + more];
    record[..4].copy_from_slice(&109u32.to_le_bytes());
    record[4..8].copy_from_slice(&(128 + more as u32).to_le_bytes());
    record[8..14].copy_from_slice(&[7; 6]);
    record[16] = 1 | (locked as u8) << 4;
    record[18] = name.len() as u8;
    record[19..19 + name.len()].copy_from_slice(name);
    record[72..74].copy_from_slice(&[42, 0xd0]);
    record[78..80].copy_from_slice(&signal.to_le_bytes());
    record[88] = channel;
    if locked && more >= 22 {
        let at = record.len() - 22;
        record[at..].copy_from_slice(messages::CHOSEN);
        record[116..118].copy_from_slice(&(at as u16).to_le_bytes());
        record[120] = 22;
    }
    let mut data = vec![];
    data.extend((12 + record.len() as u32).to_le_bytes());
    data.extend([109, 0, 0, 0, 0x34, 0x12, 1, 0]);
    data.extend(record);
    event(69, 8, &data)
}

fn network(name: &[u8], signal: i8, channel: u8, security: Security) -> Network {
    let mut full = [0; 32];
    full[..name.len()].copy_from_slice(name);
    Network { name: full, signal, channel, spec: 0xd02a, security, pmf: security == Security::Wpa3, address: [7; 6] }
}

fn started(chip: &mut FakeChip) -> Wifi<&mut FakeChip> {
    let mut wifi = Wifi::new(chip);
    wifi.wake().unwrap();
    wifi.load(&firmware(3000), &prepared(TEXT)).unwrap();
    wifi
}

fn search<H: Host>(wifi: &mut Wifi<H>, wait: impl Fn(&mut H)) -> Result<Vec<Network>, Error> {
    let mut list = vec![];
    wifi.search()?;
    for _ in 0..10_000 {
        match wifi.search_report()? {
            Report::Nothing | Report::Event(..) | Report::Login(..) | Report::Frame(..) => wait(&mut wifi.host),
            Report::Found(network) => list.push(network),
            Report::Done => return Ok(list),
        }
    }
    Err(Error::NotReady)
}

#[test]
fn networks_are_found() {
    let rules: Vec<u8> = (0..29_225).map(|i| (i * 7 + i / 300) as u8).collect();
    for (new_kind, late) in [(false, false), (false, true), (true, false), (true, true)] {
        for size in [0, 1, 2800, 1400, 29_225] {
            let mut fake = chip();
            fake.firmware = Firmware { new_kind, late, ..Firmware::default() };
            fake.firmware.events = vec![
                found(b"Home", -40, 6, true, 60),
                found(b"Old", -45, 6, true, 0),
                found(b"", -30, 1, true, 200), // hidden
                found(&[0; 8], -30, 1, true, 200), // hidden in another way
                event(54, 0, &[0; 5]),
                event(69, 8, &[0; 60]), // too short
                found(&[b'x'; 32], -300, 0, false, 700), // no channel here: in another place
                found(b"Cafe", 5, 149, false, 1800),
                event(69, 0, &[]),
            ];
            let mut wifi = started(&mut fake);
            (wifi.host.firmware.mail, wifi.host.firmware.status) = (8, 0x80); // it is ready
            assert_eq!(wifi.prepare(&rules[..size], |_| None), Ok(()));
            let want = vec![network(b"Home", -40, 6, Security::Wpa2), network(b"Old", -45, 6, Security::Other), network(&[b'x'; 32], -128, 42, Security::Open), network(b"Cafe", 0, 149, Security::Open)];
            for _ in 0..if size == 0 { 300 } else { 2 } { // the numbers of messages start again at 256
                assert_eq!(search(&mut wifi, |host| host.wait_ms(1)).as_ref(), Ok(&want));
            }
            for _ in 0..3 { assert_eq!(wifi.search_report(), Ok(Report::Nothing)) }
            assert_eq!((&fake.firmware.rules[..], fake.firmware.rules_done), (&rules[..size], size > 0));
            assert_eq!((fake.firmware.mail, fake.firmware.out.len(), fake.firmware.status), (0, 0, 0));
        }
    }
}

#[test]
fn messages_of_any_length_arrive() {
    let mut fake = chip();
    let longest = LONGEST - 16 - 12 - 72 - 12 - 128;
    let mut sizes: Vec<usize> = (0..600).collect();
    sizes.extend(longest - 300..=longest);
    fake.firmware.events = sizes.iter().map(|size| found(b"a", -(*size as i16 % 100), 1, true, *size)).collect();
    fake.firmware.events.push(event(69, 0, &[]));
    let mut wifi = started(&mut fake);
    wifi.prepare(&[], |_| None).unwrap();
    let list = search(&mut wifi, |_| {}).unwrap();
    assert_eq!(list.iter().map(|n| -(n.signal as i32) as usize).collect::<Vec<_>>(), sizes.iter().map(|s| s % 100).collect::<Vec<_>>());
}

#[test]
fn refusals_have_a_number() {
    for (name, step) in [("bus:txglom", 0), ("clmload", 14), ("event_msgs", 15), ("up", 16), ("scan_ver", 0), ("escan", 18)] {
        let mut fake = chip();
        fake.firmware = Firmware { refuses: Some(name), new_kind: true, ..Firmware::default() };
        fake.firmware.events = vec![event(69, 0, &[])];
        if name == "scan_ver" { fake.firmware.new_kind = false }
        let mut wifi = started(&mut fake);
        let result = wifi.prepare(&[1; 3000], |_| None).and_then(|_| search(&mut wifi, |_| {}));
        if step == 0 { assert_eq!(result, Ok(vec![])) } else { assert_eq!((result, wifi.step, wifi.refusal), (Err(Error::Refused), step, -23)) }
    }
    let mut fake = chip(); // the search itself fails
    fake.firmware.events = vec![found(b"a", -1, 1, true, 0), event(69, 4, &[])];
    let mut wifi = started(&mut fake);
    wifi.prepare(&[], |_| None).unwrap();
    assert_eq!((search(&mut wifi, |_| {}), wifi.refusal), (Err(Error::Refused), 4));
}

#[test]
fn waits_until_the_firmware_has_room() {
    for room_comes in [true, false] {
        let mut fake = chip();
        let mut wifi = started(&mut fake);
        wifi.prepare(&[], |_| None).unwrap();
        let firmware = &mut wifi.host.firmware;
        let mut full = firmware.message(1, &event(54, 0, &[]));
        full[9] = firmware.next; // no room
        firmware.put(full);
        if room_comes { let room = firmware.message(1, &event(54, 0, &[])); firmware.later = vec![room].into() }
        firmware.events = vec![event(69, 0, &[])];
        let before = firmware.commands;
        firmware.late = true; // nothing comes before the driver waits
        assert!(matches!(wifi.search_report(), Ok(Report::Event(54, 0, 0, false))));
        assert_eq!(search(&mut wifi, |host| host.wait_ms(1)), if room_comes { Ok(vec![]) } else { Err(Error::NotReady) });
        assert_eq!(fake.firmware.commands - before, room_comes as u32);
    }
}

#[test]
fn bad_messages_are_noticed() {
    let start = |firmware: Firmware| {
        let mut fake = chip();
        let mut wifi = started(&mut fake);
        wifi.host.firmware = firmware;
        let result = wifi.prepare(&[1; 3000], |_| None);
        (result, fake.waited)
    };
    let (result, waited) = start(Firmware { silent: true, ..Firmware::default() });
    assert_eq!(result, Err(Error::NotReady));
    assert!(waited < 10_000);
    assert_eq!(start(Firmware { status: 0x80, mail: 0x10, ..Firmware::default() }).0, Err(Error::Crashed));
    let with = |change: fn(&mut Vec<u8>)| {
        let mut firmware = Firmware::default();
        let mut message = firmware.message(1, &[0; 100]);
        change(&mut message);
        firmware.put(message);
        start(firmware).0
    };
    assert_eq!(with(|_| {}), Ok(()));
    assert_eq!(with(|m| m[5] = 2), Ok(())); // from a network
    assert_eq!(with(|m| m[2] ^= 4), Err(Error::Damaged));
    assert_eq!(with(|m| (m[5], m[15]) = (2, 200)), Ok(())); // and nothing in it
    assert_eq!(with(|m| m[7] = 11), Err(Error::Damaged));
    assert_eq!(with(|m| m[7] = 200), Err(Error::Damaged));
    assert_eq!(with(|m| m[5] = 3), Err(Error::Unknown));
    assert_eq!(with(|m| (m[1], m[3]) = (9, !9)), Err(Error::TooLarge));
    assert_eq!(with(|m| { m.truncate(20); (m[0], m[2], m[5]) = (20, !20, 0) }), Err(Error::Damaged)); // half an answer
}

#[test]
fn errors_while_searching_are_reported() {
    let run = |fake: &mut FakeChip| {
        let mut wifi = Wifi::new(fake);
        wifi.wake()?;
        wifi.load(&firmware(12), &prepared(TEXT))?;
        wifi.prepare(&[1; 1500], |_| None)?;
        search(&mut wifi, |_| {})
    };
    let new = || {
        let mut fake = chip();
        fake.firmware.events = vec![found(b"a", -1, 1, true, 500), event(69, 0, &[])];
        fake
    };
    let mut good = new();
    assert_eq!(run(&mut good).unwrap().len(), 1);
    for at in 1..=good.commands {
        let mut bad = FakeChip { fail_at: Some(at), ..new() };
        assert_eq!(run(&mut bad), Err(Error::Damaged), "at command {at}");
    }
}

#[test]
fn the_list_has_the_strongest_networks_once() {
    let mut random = 1u32;
    let mut next = |n: u32| { random = random.wrapping_mul(1664525).wrapping_add(1013904223); (random >> 16) % n };
    for _ in 0..20_000 {
        let all: Vec<Network> = (0..next(12)).map(|i| network(&[b'a' + next(6) as u8], -(next(9) as i8), i as u8, Security::Wpa2)).collect();
        let mut list = [None; 4];
        for network in &all { insert(&mut list, *network) }
        let mut want: Vec<(u8, i8)> = vec![];
        for name in b'a'..b'g' {
            if let Some(best) = all.iter().filter(|n| n.name[0] == name).map(|n| n.signal).max() { want.push((name, best)) }
        }
        let mut signals: Vec<i8> = want.iter().map(|w| w.1).collect();
        signals.sort_by(|a, b| b.cmp(a));
        signals.truncate(4);
        let got: Vec<Network> = list.iter().flatten().copied().collect();
        assert_eq!(got.iter().map(|n| n.signal).collect::<Vec<_>>(), signals, "{all:?}");
        assert!(got.iter().all(|n| want.contains(&(n.name[0], n.signal))));
        assert!((1..got.len()).all(|i| got[..i].iter().all(|n| n.name != got[i].name)));
    }
}

/// 5 GHz if it is not much weaker, and another access point than the one that did not want us.
#[test]
fn the_best_access_point_is_chosen() {
    let at = |signal, channel, last| Network { address: [last; 6], ..network(b"Home", signal, channel, Security::Wpa3) };
    let best = |all: &[Network], avoid: u8| all.iter().max_by_key(|network| network.rank(&[avoid; 6])).unwrap().address[0];
    let (near, fast, far) = (at(-44, 11, 1), at(-55, 36, 2), at(-75, 149, 3));
    assert_eq!(best(&[near, fast, far], 0), 2);
    assert_eq!(best(&[near, far], 0), 1);
    assert_eq!(best(&[near, fast, far], 2), 1);
    assert_eq!(best(&[near, far], 1), 3);
    assert_eq!(best(&[near], 1), 1);
}

const START: u64 = 123456789; // the time in tests/wpa.py

/// Join, and go on for some seconds.
fn join(fake: &mut FakeChip, password: &[u8], seconds: u64) -> (Result<bool, End>, Option<(u64, u64)>) {
    let Point { open, wpa3, pmf, .. } = fake.firmware.point;
    let security = if open { Security::Open } else if wpa3 { Security::Wpa3 } else { Security::Wpa2 };
    let network = Network { pmf: pmf || wpa3, address: server::ROUTER, ..network(b"Test network", -50, 6, security) };
    fake.firmware.point.router = Some(Server::new());
    let mut wifi = started(fake);
    wifi.prepare(&[], |_| None).unwrap();
    wifi.abilities().unwrap();
    let key = wpa::key(password, b"Test network");
    let mut connection = match wifi.join(&network, if wpa3 { password } else { &key }, START) {
        Ok(connection) => connection,
        Err(error) => return (Err(End::Card(error)), None),
    };
    let mut now = START;
    let mut time = None;
    while now < START + seconds * 1000 {
        match connection.work(&mut wifi, now, |_| panic!()) {
            Ok(true) => {}
            Ok(false) => {
                wifi.host.wait_ms(1);
                // The first message must come at the time that was used in tests/wpa.py.
                if connection.up || wifi.host.firmware.later.is_empty() { now += 1 }
            }
            Err(end) => return (Err(end), time),
        }
        wifi.host.firmware.point.router.as_mut().unwrap().now = now;
        time = connection.net.time.take().or(time);
    }
    if connection.up && connection.net.is_ready() {
        // Packets of another program: the first one is lost, because the router's address is asked for instead.
        for length in [18, 100, 1400, 1472] {
            let data: Vec<u8> = (0..length).map(|i| i as u8).collect();
            let packet = server::udp(server::US, server::CLOCK, (0x8001, 7), &data, server::ROUTER);
            let mut got = vec![];
            for _ in 0..2 {
                if let Err(end) = connection.send(&mut wifi, &packet[14..], now) { return (Err(end), time) }
                for _ in 0..50 {
                    if let Err(end) = connection.work(&mut wifi, now, |_| panic!()) { return (Err(end), time) }
                    if let Some(packet) = connection.arrived(&wifi) { got.push(packet.to_vec()) }
                    wifi.host.wait_ms(1);
                    now += 1;
                    wifi.host.firmware.point.router.as_mut().unwrap().now = now;
                }
            }
            assert_eq!(got.len(), if length == 18 { 1 } else { 2 }, "{length}");
            let want = server::udp(server::CLOCK, server::US, (7, 0x8001), &data, server::PHONE);
            assert!(got.iter().all(|packet| *packet == want[14..]), "{length}");
        }
    }
    if connection.up && !open {
        // A new key for everybody, as every hour.
        let new = if wpa3 { wifi.host.firmware.point.seal(messages::GROUP3, &Point::keys(2)) } else { vec![] };
        let message = wifi.host.firmware.from_point(if wpa3 { &new } else if pmf { messages::GROUP_PMF } else { messages::GROUP });
        wifi.host.firmware.put(message);
        while connection.work(&mut wifi, now, |_| panic!()).unwrap() {}
        let message = wifi.host.firmware.message(1, &event(12, 0, &[]));
        wifi.host.firmware.put(message);
        assert_eq!(connection.work(&mut wifi, now, |_| panic!()), Err(End::Lost));
    }
    (Ok(connection.up), time)
}

#[test]
fn joins_a_network_with_a_password() {
    for old_command in [false, true] {
        let mut fake = chip();
        fake.firmware.point.old_command = old_command;
        let (result, time) = join(&mut fake, b"correct horse 42", 5);
        assert_eq!(result, Ok(true));
        let (utc, at) = time.unwrap();
        assert!(utc.abs_diff(server::UTC * 1000 + at) <= 2);
        let point = &fake.firmware.point;
        assert_eq!(point.done, ["second", "fourth", "key", "key", "group", "key"]);
        assert!(point.saving);
        // The keys: number, length, key, kind, for everybody?, count, address.
        let read = |key: &[u8]| (key[0], key[4], key[112], key[116], key[132], key[156..162].to_vec());
        assert_eq!(read(&point.keys[0]), (0, 16, 4, 0, 0, server::ROUTER.to_vec()));
        assert_eq!(point.keys[0][8..24], *messages::TK);
        assert_eq!(read(&point.keys[1]), (1, 16, 4, 2, 1, vec![0; 6]));
        assert_eq!(point.keys[1][8..24], std::array::from_fn::<u8, 16, _>(|i| i as u8));
        assert_eq!((&point.keys[1][140..144], &point.keys[1][144..146]), (&[7, 6, 5, 4][..], &[9, 8][..]));
        // The third one is for TKIP, with its last two parts exchanged.
        assert_eq!(read(&point.keys[2]), (2, 32, 2, 2, 1, vec![0; 6]));
        let key: Vec<u8> = (100..116).chain(124..132).chain(116..124).collect();
        assert_eq!(point.keys[2][8..40], key);
    }
}

#[test]
fn joins_with_protected_management_messages() {
    let mut fake = chip();
    fake.firmware.point.pmf = true;
    assert_eq!(join(&mut fake, b"correct horse 42", 5).0, Ok(true));
    let point = &fake.firmware.point;
    assert_eq!(point.done, ["second", "fourth", "key", "key", "key", "group", "key", "key"]);
    // Number, length, first byte, kind, flags, for everybody?, count.
    let read = |key: &[u8]| (key[0], key[4], key[8], key[112], key[116], key[132], [&key[144..146], &key[140..144]].concat());
    assert_eq!(read(&point.keys[2]), (4, 16, 50, 4, 2, 1, vec![1, 2, 3, 4, 5, 6]));
    assert_eq!((read(&point.keys[3]).0, read(&point.keys[4])), (2, (5, 16, 70, 4, 2, 1, vec![0; 6])));
    // Firmware that can not do it joins without.
    let mut fake = chip();
    fake.firmware.point.pmf = true;
    fake.firmware.refuses = Some("mfp");
    assert_eq!(join(&mut fake, b"correct horse 42", 5).0, Ok(true));
    assert_eq!(fake.firmware.point.keys.iter().map(|key| key[0]).collect::<Vec<_>>(), [0, 1, 2]);
}

#[test]
fn joins_with_wpa3() {
    for (begins, busy, quick) in [36, 194, 0].into_iter().flat_map(|begins| [(begins, false, false), (begins, true, false), (begins, false, true), (begins, true, true)]) {
        let mut fake = chip();
        fake.firmware.point.begins = begins;
        (fake.firmware.point.wpa3, fake.firmware.point.busy, fake.firmware.point.quick) = (true, busy, quick);
        fake.firmware.point.both = busy;
        let (result, time) = join(&mut fake, b"correct horse 42", 5);
        assert_eq!((result, time.is_some(), fake.firmware.point.saving), (Ok(true), true, true));
        let point = &fake.firmware.point;
        assert_eq!(point.done, ["second", "fourth", "key", "key", "key", "group", "key", "key"]);
        assert_eq!(point.keys[0][8..24], point.keys3[32..]);
        assert_eq!(point.keys.iter().map(|key| (key[0], key[4])).collect::<Vec<_>>(), [(0, 16), (1, 16), (4, 16), (2, 16), (5, 16)]);
    }
    for no_reason in [false, true] {
        let mut fake = chip();
        (fake.firmware.point.wpa3, fake.firmware.point.no_reason) = (true, no_reason);
        assert_eq!(join(&mut fake, b"wrong horse 42", 60).0, Err(End::WrongPassword));
        assert_eq!(fake.firmware.point.guided, [1]); // it was never told to go on
    }
    let mut fake = chip();
    (fake.firmware.point.wpa3, fake.firmware.point.absent) = (true, true);
    assert_eq!(join(&mut fake, b"correct horse 42", 60).0, Err(End::NotFound));
    for name in ["mfp", "assoc_mgr_cmd", "wpa_auth", "wsec_key"] {
        let mut fake = chip();
        fake.firmware.point.wpa3 = true;
        fake.firmware.refuses = Some(name);
        assert_eq!(join(&mut fake, b"correct horse 42", 5).0, Err(End::Card(Error::Refused)), "{name}");
    }
}

/// The command to join has two forms. The simulated firmware wants the right one for its version.
#[test]
fn joins_with_old_and_new_firmware() {
    let listed = [(13, 5), (14, 1), (14, 2), (14, 3), (14, 4), (15, 9), (16, 0), (16, 1), (17, 0), (18, 3)].map(|(a, b)| (a, b, None));
    for version in listed.into_iter().chain([(0, 0, Some(1)), (18, 0, Some(0))]) {
        for wpa3 in [false, true] {
            let mut fake = chip();
            (fake.firmware.point.version, fake.firmware.point.wpa3) = (version, wpa3);
            assert_eq!(join(&mut fake, b"correct horse 42", 5).0, Ok(true), "{version:?}");
        }
    }
}

/// Before the radio is on. If the firmware does not want that, it keeps its own.
#[test]
fn takes_another_address() {
    for refuses in [None, Some("cur_etheraddr")] {
        let mut fake = chip();
        fake.firmware.refuses = refuses;
        fake.firmware.point.open = true;
        let mut wifi = started(&mut fake);
        let made_up = join::private_address(&[&[7; 16], b"Test network"]);
        assert_eq!(wifi.prepare(&[], |random| { assert_ne!(random, [0; 32]); Some(made_up) }), Ok(()));
        if refuses.is_none() {
            wifi.abilities().unwrap();
            let network = Network { address: server::ROUTER, ..network(b"Test network", -50, 6, Security::Open) };
            assert_eq!(wifi.join(&network, &[], START).unwrap().own, made_up);
            assert_eq!(wifi.quality(), Ok((-46, 1733)));
        }
    }
    // For one device (not a group), and made up; other names give others.
    let all: std::collections::HashSet<_> = (0..200u8).map(|i| join::private_address(&[&[7; 16], &[i]])).collect();
    assert!(all.len() == 200 && all.iter().all(|address| address[0] & 3 == 2));
}

/// After a restart the access point may still think that we are connected.
#[test]
fn comes_back_soon_when_it_is_only_early() {
    let mut fake = chip();
    (fake.firmware.point.wpa3, fake.firmware.point.early) = (true, true);
    let end = join(&mut fake, b"correct horse 42", 5).0.unwrap_err();
    assert_eq!(end, End::Refused(7, 1, 30));
    assert!(end.is_only_early() && !End::Refused(3, 1, 37).is_only_early());
    let waits = |end: End| [1, 2, 3, 4, 5, 6, 100].map(|failures| end.wait(failures) / 1000);
    assert_eq!(waits(end), [1, 1, 1, 30, 60, 90, 300]);
    assert_eq!(waits(End::NotFound), [30, 60, 90, 120, 150, 180, 300]);
    assert_eq!(waits(End::Lost), [1; 7]);
}

/// WPA3 needs a firmware that says that it knows it. Without that, networks with both have WPA2.
#[test]
fn wpa3_needs_the_right_firmware() {
    let only = "30140100000fac040100000fac040100000fac08c000";
    let both = "30180100000fac040100000fac040200000fac02000fac088000";
    for (able, element, want) in [(false, only, Security::Other), (true, only, Security::Wpa3), (false, both, Security::Wpa2), (true, both, Security::Both)] {
        let mut fake = chip();
        fake.firmware.point.wpa3 = able;
        let element = hex(element);
        let mut home = found(b"Home", -40, 6, true, element.len());
        // The event has its own head, then a head of the list (12), then the network.
        let at = home.len() - element.len();
        home[at..].copy_from_slice(&element);
        let record = at - 128;
        home[record + 116..record + 118].copy_from_slice(&128u16.to_le_bytes());
        home[record + 120] = element.len() as u8;
        fake.firmware.events = vec![home, event(69, 0, &[])];
        let mut wifi = started(&mut fake);
        wifi.prepare(&[], |_| None).unwrap();
        assert_eq!(wifi.abilities(), Ok(if able { "ap sta wme 802.11h sae extsae " } else { "ap sta sae extsaex " }));
        assert_eq!(search(&mut wifi, |host| host.wait_ms(1)).unwrap()[0].security, want);
    }
}

#[test]
fn joins_an_open_network() {
    let mut fake = chip();
    fake.firmware.point.open = true;
    let (result, time) = join(&mut fake, b"", 5);
    assert_eq!((result, time.is_some()), (Ok(true), true));
    assert!(fake.firmware.point.keys.is_empty() && fake.firmware.point.done.is_empty());
}

#[test]
fn says_why_it_does_not_join() {
    let mut fake = chip();
    assert_eq!(join(&mut fake, b"wrong horse 42", 60).0, Err(End::WrongPassword));
    assert_eq!((&fake.firmware.point.done[..], fake.firmware.point.keys.len()), (&["wrong"][..], 0));
    let mut fake = chip();
    fake.firmware.point.deaf = true;
    assert_eq!(join(&mut fake, b"correct horse 42", 60).0, Err(End::WrongPassword));
    let mut fake = chip();
    fake.firmware.point.absent = true;
    assert_eq!(join(&mut fake, b"correct horse 42", 60).0, Err(End::NotFound));
    // Without these it works as well.
    for name in ["roam_off", "saving", "assoc_req_ies"] {
        let mut fake = chip();
        fake.firmware.refuses = Some(name);
        assert_eq!(join(&mut fake, b"correct horse 42", 5).0, Ok(true), "{name}");
    }
    for name in ["cur_etheraddr", "kind", "wpa_auth", "wsec", "wsec_key"] {
        let mut fake = chip();
        fake.firmware.refuses = Some(name);
        assert_eq!(join(&mut fake, b"correct horse 42", 5).0, Err(End::Card(Error::Refused)), "{name}");
    }
}

#[test]
fn errors_while_joining_are_reported() {
    let mut good = chip();
    assert_eq!(join(&mut good, b"correct horse 42", 1).0, Ok(true));
    let mut before = chip();
    started(&mut before).prepare(&[], |_| None).unwrap();
    let before = before.commands;
    for at in (before + 1..good.commands).step_by(7) {
        let mut bad = FakeChip { fail_at: Some(at), ..chip() };
        // Reading the last messages after the test is not part of it.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| join(&mut bad, b"correct horse 42", 1).0));
        if let Ok(result) = result { assert_eq!(result, Err(End::Card(Error::Damaged)), "at command {at}") }
    }
}
