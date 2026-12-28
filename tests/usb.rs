//! The USB serial port on a strict simulated controller (after Linux's dwc3 driver), and
//! with a computer that connects like Linux and macOS do:
//! rustc --edition 2021 --test -O tests/usb.rs -o build/usb-test && build/usb-test
#[path = "../src/usb.rs"]
#[allow(dead_code)]
mod usb;
use std::{cell::RefCell, collections::HashMap, rc::Rc};
use usb::{Bus, Error, Usb, MEMORY, MOST, PACKET};

const TRANSFERS_MAX: u32 = 0x7f;

#[derive(Default)]
struct Chip {
    registers: HashMap<usize, u32>,
    memory: Vec<u32>,
    events: usize, // where the next event goes
    waiting: u32,  // events, in bytes
    configured: HashMap<usize, (u32, u32)>, // endpoint -> kind, packet size
    resources: HashMap<usize, bool>,
    busy: HashMap<usize, (u32, u32)>, // endpoint -> place of the transfer, resource
    next_resource: u32,
    stalled: bool,
    cleared: Vec<usize>,
    unlocked: bool, // endpoints above 1 may be set up
    dead: Option<usize>,       // a register that never answers
    fail: Option<(usize, u32)>, // endpoint and command that fail
}

#[derive(Clone)]
struct Sim(Rc<RefCell<Chip>>);

impl Chip {
    fn reg(&self, r: usize) -> u32 { *self.registers.get(&r).unwrap_or(&0) }
    fn running(&self) -> bool { self.reg(0xc704) >> 31 == 1 }
    fn event(&mut self, event: u32) {
        assert!(self.running(), "event before the start");
        assert!(self.waiting < self.reg(0xc408), "too many events");
        let base = (self.reg(0xc400) - MEMORY) as usize;
        self.memory[(base + self.events) / 4] = event;
        self.events = (self.events + 4) % self.reg(0xc408) as usize;
        self.waiting += 4;
    }
    fn command(&mut self, endpoint: usize, command: u32) -> u32 {
        let value = |i: usize| self.reg(0xc800 + endpoint * 16 + 8 - i * 4);
        let (a, b) = (value(0), value(1));
        assert_eq!(self.reg(0xc200) & 0x140, 0, "command while the PHY may sleep");
        if self.fail == Some((endpoint, command & 15)) { return 1 << 12; }
        match command & 15 {
            9 => { assert_eq!(endpoint, 0); match command >> 16 { 0 => self.next_resource = 0, 2 => self.unlocked = true, n => panic!("start at {n}") } }
            1 => {
                assert!(endpoint < 2 || self.unlocked, "endpoint {endpoint} set up too early");
                assert_eq!((b >> 25) as usize, endpoint, "wrong endpoint number");
                assert_eq!(b >> 8 & 1, 1, "no event at the end of a transfer");
                let kind = a >> 1 & 3;
                assert_eq!(b >> 10 & 1 == 1, kind == 0, "not-ready events are for control only");
                assert_eq!((a >> 17 & 31) as usize, if endpoint & 1 == 1 { endpoint / 2 } else { 0 }, "wrong queue");
                assert!(!self.busy.contains_key(&endpoint), "set up while busy");
                self.configured.insert(endpoint, (kind, a >> 3 & 0x7ff));
            }
            2 => { assert_eq!(a, 1); assert!(self.configured.contains_key(&endpoint)); self.resources.insert(endpoint, true); }
            4 => { assert_eq!(endpoint, 0); self.stalled = true; }
            5 => { assert!(endpoint > 1 && !self.busy.contains_key(&endpoint), "restart of a busy endpoint"); self.cleared.push(endpoint); }
            6 => {
                assert!(self.resources.contains_key(&endpoint) && self.reg(0xc720) >> endpoint & 1 == 1, "endpoint {endpoint} is not ready");
                assert!(!self.busy.contains_key(&endpoint), "endpoint {endpoint} is busy");
                assert!(a == 0 && b >= MEMORY && b % 16 == 0);
                let t = self.transfer(b);
                assert_eq!(t[3] & 0xc03, 0xc03, "flags of the transfer: {:x}", t[3]);
                assert!(t[0] >= MEMORY && t[1] == 0 && t[0] + t[2] <= MEMORY + 0x1000, "outside of the memory");
                let packet = self.configured[&endpoint].1;
                if endpoint & 1 == 0 && t[3] >> 4 & 63 != 2 { assert_eq!(t[2] % packet, 0, "receives in whole packets only") }
                self.next_resource = self.next_resource % TRANSFERS_MAX + 1;
                self.busy.insert(endpoint, (b, self.next_resource));
                return self.next_resource << 16;
            }
            8 => {
                let (_, resource) = self.busy.remove(&endpoint).expect("ends a transfer that is not there");
                assert_eq!((command >> 16 & 0x7f, command >> 11 & 1), (resource, 1));
            }
            other => panic!("unknown command {other}"),
        }
        0
    }
    fn transfer(&self, place: u32) -> [u32; 4] {
        let at = (place - MEMORY) as usize / 4;
        core::array::from_fn(|i| self.memory[at + i])
    }
    fn write_bytes(&mut self, at: u32, data: &[u8]) {
        for (i, byte) in data.iter().enumerate() {
            let at = (at - MEMORY) as usize + i;
            let mut word = self.memory[at / 4].to_le_bytes();
            word[at % 4] = *byte;
            self.memory[at / 4] = u32::from_le_bytes(word);
        }
    }
    fn read_bytes(&self, at: u32, length: usize) -> Vec<u8> {
        (0..length).map(|i| { let at = (at - MEMORY) as usize + i; self.memory[at / 4].to_le_bytes()[at % 4] }).collect()
    }
    /// A transfer is over: `left` bytes of it were not used.
    fn finish(&mut self, endpoint: usize, left: u32, status: u32) {
        let (place, _) = self.busy.remove(&endpoint).unwrap();
        let at = (place - MEMORY) as usize / 4;
        self.memory[at + 2] = left | status << 28;
        self.memory[at + 3] &= !1;
        self.event((endpoint as u32) << 1 | 1 << 6);
    }
}

impl Bus for Sim {
    fn read(&mut self, r: usize) -> u32 {
        let c = self.0.borrow();
        match r {
            _ if c.dead == Some(r) => !0,
            0xc40c => c.waiting,
            0xc70c => if c.running() { 0 } else { 1 << 22 },
            _ => c.reg(r),
        }
    }
    fn write(&mut self, r: usize, value: u32) {
        let mut c = self.0.borrow_mut();
        match r {
            0xc40c => { assert!(value <= c.waiting && value % 4 == 0); c.waiting -= value; }
            0xc704 => {
                if value >> 30 & 1 == 1 {
                    assert_eq!(c.reg(0xc110) >> 12 & 3, 2, "reset before it is a device");
                    assert_eq!(c.reg(0xc110) >> 11 & 1, 0, "still in core reset");
                    c.configured.clear(); c.resources.clear(); c.busy.clear();
                    c.registers.insert(0xc720, 0);
                }
                if value >> 31 == 1 && !c.running() {
                    assert!(c.busy.contains_key(&0), "nobody waits for requests");
                    assert_eq!(c.reg(0xc708) & 7, 7);
                    assert_eq!(c.reg(0xc700) & 0x3ff, 0, "speed and address");
                }
                c.registers.insert(r, value & !(1 << 30));
            }
            0xc408 => { c.events = 0; c.registers.insert(r, value); }
            0xc800..=0xc9ff if r % 16 == 12 => {
                assert_eq!(value >> 10 & 1, 1);
                let answer = c.command((r - 0xc800) / 16, value);
                c.registers.insert(r, answer);
            }
            _ => { c.registers.insert(r, value); }
        }
    }
    fn get(&mut self, at: usize) -> u32 { assert_eq!(at % 4, 0); self.0.borrow().memory[at / 4] }
    fn put(&mut self, at: usize, value: u32) { assert_eq!(at % 4, 0); self.0.borrow_mut().memory[at / 4] = value; }
    fn wait_us(&mut self, _: u32) {}
}

/// The computer, with the phone at the other end.
struct Computer { sim: Sim, usb: Usb<Sim> }

#[derive(Debug, PartialEq)]
struct Refused;

impl Computer {
    fn new() -> Computer {
        let sim = Sim(Rc::new(RefCell::new(Chip { memory: vec![0xdead_beef; 0x400], ..Chip::default() })));
        sim.0.borrow_mut().registers.extend([(0xc110, 1 << 12), (0xc200, 0x140), (0xc2c0, 1 << 17), (0xc700, 0x40_0000 | 5 << 3 | 4)]);
        let usb = Usb::start(sim.clone()).unwrap();
        Computer { sim, usb }
    }
    fn chip(&self) -> std::cell::RefMut<'_, Chip> { self.sim.0.borrow_mut() }
    fn device_event(&mut self, number: u32) { self.chip().event(1 | number << 8); self.usb.poll(); }
    fn plug_in(&mut self) { self.device_event(1); self.device_event(2); }

    fn setup(&mut self, kind: u8, request: u8, value: u16, index: u16, length: u16) {
        let mut data = vec![kind, request];
        for word in [value, index, length] { data.extend(word.to_le_bytes()); }
        let mut c = self.chip();
        assert!(!c.stalled);
        let place = c.busy.get(&0).expect("does not wait for a request").0;
        let t = c.transfer(place);
        assert_eq!((t[3] >> 4 & 63, t[2]), (2, 8), "waits for something else than a request");
        c.write_bytes(t[0], &data);
        c.finish(0, 0, 0);
    }

    /// `out`: data to the phone.
    fn request(&mut self, kind: u8, request: u8, value: u16, index: u16, length: u16, out: &[u8]) -> Result<Vec<u8>, Refused> {
        self.setup(kind, request, value, index, length);
        let inward = kind & 0x80 != 0;
        let mut data = vec![];
        if length > 0 {
            // The controller often reports this before we have answered.
            self.chip().event((inward as u32) << 1 | 3 << 6 | 1 << 12);
            self.usb.poll();
            if std::mem::take(&mut self.chip().stalled) { return Err(Refused); }
            let mut c = self.chip();
            let place = c.busy.get(&(inward as usize)).expect("no data phase").0;
            let t = c.transfer(place);
            assert_eq!(t[3] >> 4 & 63, 5);
            if inward {
                assert!(t[2] <= length as u32, "more than wanted");
                assert!(t[2] == length as u32 || t[2] % 64 != 0, "the end can not be seen");
                data = c.read_bytes(t[0], t[2] as usize);
                c.finish(1, 0, 0);
            } else {
                c.write_bytes(t[0], out);
                c.finish(0, t[2] - out.len() as u32, 0);
            }
        }
        let status = if length > 0 && inward { 0 } else { 1 };
        self.chip().event((status as u32) << 1 | 3 << 6 | 2 << 12);
        self.usb.poll();
        if std::mem::take(&mut self.chip().stalled) { return Err(Refused); }
        let mut c = self.chip();
        let place = c.busy.get(&status).expect("no end of the request").0;
        let t = c.transfer(place);
        assert_eq!((t[3] >> 4 & 63, t[2]), (if length > 0 { 4 } else { 3 }, 0));
        c.finish(status, 0, 0);
        drop(c);
        self.usb.poll();
        Ok(data)
    }

    fn connect(&mut self) {
        self.plug_in();
        assert_eq!(self.request(0x80, 6, 0x100, 0, 64, &[]).unwrap().len(), 18);
        self.device_event(1); // computers do that once more
        self.device_event(2);
        self.request(0, 5, 23, 0, 0, &[]).unwrap();
        assert_eq!(self.chip().reg(0xc700) >> 3 & 0x7f, 23);
        self.request(0, 9, 1, 0, 0, &[]).unwrap();
    }
    fn open(&mut self, on: bool) { self.request(0x21, 0x22, if on { 3 } else { 0 }, 0, 0, &[]).unwrap(); }

    /// What the phone sent, if anything.
    fn receive(&mut self) -> Option<Vec<u8>> {
        let mut c = self.chip();
        let place = c.busy.get(&3)?.0;
        let t = c.transfer(place);
        assert!(t[2] % 512 != 0, "the computer would wait for more");
        let data = c.read_bytes(t[0], t[2] as usize);
        c.finish(3, 0, 0);
        drop(c);
        self.usb.poll();
        Some(data)
    }
}

#[test]
fn a_computer_finds_a_serial_port() {
    let mut pc = Computer::new();
    pc.connect();
    assert!(pc.usb.connected() && !pc.usb.open());
    let device = pc.request(0x80, 6, 0x100, 0, 18, &[]).unwrap();
    assert_eq!((device[0], device[1], device[4], device[7], device[17]), (18, 1, 2, 64, 1));
    // As computers do: first the head, then all of it.
    let head = pc.request(0x80, 6, 0x200, 0, 9, &[]).unwrap();
    let total = u16::from_le_bytes([head[2], head[3]]);
    let config = pc.request(0x80, 6, 0x200, 0, total, &[]).unwrap();
    assert_eq!(config.len(), total as usize);
    assert_eq!(pc.request(0x80, 6, 0x200, 0, 255, &[]).unwrap(), config);
    let (mut at, mut interfaces, mut endpoints) = (0, vec![], vec![]);
    while at < config.len() {
        let part = &config[at..at + config[at] as usize];
        match part[1] {
            4 => interfaces.push((part[2], part[4], part[5], part[6])),
            5 => endpoints.push((part[2], part[3], u16::from_le_bytes([part[4], part[5]]))),
            2 | 0x24 => {}
            other => panic!("part {other}"),
        }
        at += part.len();
    }
    assert_eq!(at, config.len());
    assert_eq!(interfaces, [(0, 1, 2, 2), (1, 2, 10, 0)]);
    assert_eq!(endpoints, [(0x82, 3, 16), (1, 2, 512), (0x81, 2, 512)]);
    // What it says is what the controller was told.
    for (number, kind, size) in endpoints {
        let endpoint = (number & 15) as usize * 2 + (number >> 7) as usize;
        assert_eq!(pc.chip().configured[&endpoint], (kind as u32, size as u32));
    }
    for (number, want) in [(1, "Librem 5 seL4 OS"), (2, "USB debugging"), (3, "L5OS")] {
        let text = pc.request(0x80, 6, 0x300 + number, 0x409, 255, &[]).unwrap();
        assert_eq!(text[0] as usize, text.len());
        assert_eq!(text[2..].chunks(2).map(|c| c[0] as char).collect::<String>(), want);
    }
    assert_eq!(pc.request(0x80, 6, 0x300, 0, 255, &[]).unwrap(), [4, 3, 9, 4]);
    assert_eq!(pc.request(0x80, 8, 0, 0, 1, &[]).unwrap(), [1]);
    assert_eq!(pc.request(0x80, 0, 0, 0, 2, &[]).unwrap(), [0, 0]);
    assert_eq!(pc.usb.seen, 15);
}

#[test]
fn text_arrives() {
    let mut pc = Computer::new();
    pc.connect();
    assert!(!pc.usb.ready(), "nobody reads yet");
    pc.request(0x21, 0x20, 0, 0, 7, &[0, 0xc2, 1, 0, 0, 0, 8]).unwrap();
    assert_eq!(pc.request(0xa1, 0x21, 0, 0, 7, &[]).unwrap(), [0, 0xc2, 1, 0, 0, 0, 8]);
    pc.open(true);
    for length in [1, 2, 3, 4, 5, 63, 64, 65, 510, MOST] {
        assert!(pc.usb.ready());
        let text: Vec<u8> = (0..length).map(|i| (i * 7 + length) as u8).collect();
        pc.usb.send(&text);
        assert!(!pc.usb.ready(), "one at a time");
        assert_eq!(pc.receive().unwrap(), text);
    }
    pc.open(false);
    assert!(!pc.usb.ready() && pc.usb.connected());
    assert_eq!(pc.usb.seen, 15);
}

#[test]
fn what_the_computer_sends_is_taken() {
    let mut pc = Computer::new();
    pc.connect();
    let mut got = [0; PACKET];
    assert_eq!(pc.usb.take(&mut got), None);
    for length in [512, 1, 2, 3, 5, 0, 511, 512] {
        let data: Vec<u8> = (0..length).map(|i| (i * 3 + length) as u8).collect();
        {
            let mut c = pc.chip();
            let place = c.busy[&2].0;
            let t = c.transfer(place);
            assert_eq!(t[2], 512);
            c.write_bytes(t[0], &data);
            c.finish(2, 512 - length as u32, 0);
        }
        pc.usb.poll();
        assert!(!pc.chip().busy.contains_key(&2), "the computer waits until we have it");
        assert_eq!((pc.usb.take(&mut got), &got[..length]), (Some(length), &data[..]));
        assert_eq!(pc.usb.take(&mut got), None);
        assert!(pc.chip().busy.contains_key(&2));
    }
    // What came before the cable was pulled is gone.
    pc.chip().finish(2, 0, 0);
    pc.usb.poll();
    pc.device_event(0);
    assert_eq!(pc.usb.take(&mut got), None);
    pc.connect();
    assert_eq!(pc.usb.take(&mut got), None);
    assert!(pc.chip().busy.contains_key(&2));
}

#[test]
fn unknown_requests_are_refused_and_it_goes_on() {
    let mut pc = Computer::new();
    pc.connect();
    for (kind, request, value, length) in [(0x80, 6, 0x600, 10), (0x80, 6, 0x309, 255), (0xc0, 1, 0, 8), (0x40, 1, 0, 0), (0x21, 0x20, 0, 9), (0, 9, 7, 0), (0, 3, 1, 0)] {
        assert_eq!(pc.request(kind, request, value, 0, length, &vec![0; length as usize]), Err(Refused), "{kind:x} {request}");
        assert_eq!(pc.request(0x80, 8, 0, 0, 1, &[]).unwrap(), [1]);
    }
}

#[test]
fn a_new_request_may_interrupt_another() {
    let mut pc = Computer::new();
    pc.connect();
    pc.setup(0x80, 6, 0x200, 0, 67);
    pc.usb.poll();
    pc.chip().finish(1, 67, 2); // as Linux describes it: "setup pending"
    pc.chip().event(3 << 6 | 2 << 12);
    pc.usb.poll();
    assert!(std::mem::take(&mut pc.chip().stalled));
    assert_eq!(pc.request(0x80, 8, 0, 0, 1, &[]).unwrap(), [1]);
}

#[test]
fn endpoints_can_be_started_afresh() {
    let mut pc = Computer::new();
    pc.connect();
    pc.open(true);
    pc.usb.send(b"lost");
    for index in [0x81, 1, 0x82] { pc.request(2, 1, 0, index, 0, &[]).unwrap(); }
    assert_eq!(pc.chip().cleared, [3, 2, 5]);
    assert!(pc.usb.ready() && pc.chip().busy.contains_key(&2));
    pc.usb.send(b"next");
    assert_eq!(pc.receive().unwrap(), b"next");
}

#[test]
fn the_cable_may_be_pulled_at_any_moment() {
    // After each step of a session: unplugged and plugged in, or only a bus reset.
    for steps in 0..9 {
        for unplugged in [true, false] {
            let mut pc = Computer::new();
            pc.plug_in();
            if steps > 0 { pc.setup(0x80, 6, 0x100, 0, 18); }
            if steps > 1 { pc.usb.poll(); }
            if steps > 2 { pc.chip().finish(1, 0, 0); pc.usb.poll(); }
            if steps > 3 { pc.chip().event(3 << 6 | 2 << 12); pc.usb.poll(); }
            if steps > 4 { pc.chip().finish(0, 0, 0); pc.usb.poll(); }
            if steps > 5 { pc.request(0, 5, 9, 0, 0, &[]).unwrap(); pc.request(0, 9, 1, 0, 0, &[]).unwrap(); }
            if steps > 6 { pc.open(true); }
            if steps > 7 { pc.usb.send(b"text"); }
            if unplugged { pc.device_event(0); assert!(!pc.usb.connected()); }
            pc.device_event(1);
            pc.chip().stalled = false;
            pc.device_event(2);
            assert!(!pc.usb.connected() && !pc.usb.open());
            assert_eq!(pc.chip().reg(0xc700) >> 3 & 0x7f, 0);
            pc.connect();
            pc.open(true);
            pc.usb.send(b"again");
            assert_eq!(pc.receive().unwrap(), b"again", "after step {steps}");
            assert_eq!(pc.usb.seen, 15);
        }
    }
}

#[test]
fn it_runs_for_a_long_time() {
    // The ring of events holds 256.
    let mut pc = Computer::new();
    pc.connect();
    pc.open(true);
    for i in 0..5000u32 {
        pc.usb.send(&i.to_le_bytes());
        assert_eq!(pc.receive().unwrap(), i.to_le_bytes());
    }
    assert_eq!(pc.usb.seen, 15);
}

#[test]
fn it_can_be_switched_off_and_on() {
    let mut pc = Computer::new();
    pc.connect();
    pc.open(true);
    pc.usb.send(b"text");
    pc.usb.stop();
    let mut c = pc.chip();
    assert!(!c.running() && c.busy.is_empty() && c.waiting == 0 && c.reg(0xc408) >> 31 == 1);
    c.events = 0; c.unlocked = false; c.stalled = false;
    drop(c);
    pc.usb = Usb::start(pc.sim.clone()).unwrap();
    pc.connect();
    assert!(pc.usb.connected());
}

#[test]
fn a_controller_that_does_not_answer_is_noticed() {
    for (dead, error) in [(0xc704, Error::Reset), (0xc80c, Error::Command), (0xc81c, Error::Command), (0xc70c, Error::Start)] {
        let sim = Sim(Rc::new(RefCell::new(Chip { memory: vec![0; 0x400], dead: Some(dead), ..Chip::default() })));
        assert_eq!(Usb::start(sim).err(), Some(error), "{dead:x}");
    }
    let sim = Sim(Rc::new(RefCell::new(Chip { memory: vec![0; 0x400], fail: Some((0, 6)), ..Chip::default() })));
    assert_eq!(Usb::start(sim).err(), Some(Error::Command));
    let mut pc = Computer::new();
    pc.connect();
    pc.open(true);
    pc.chip().fail = Some((3, 6));
    pc.usb.send(b"text");
    assert_eq!(pc.usb.seen, 31);
}
