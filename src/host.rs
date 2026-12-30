//! USB as the computer's side ("host"), for the modem: it is a set of serial ports behind a hub. This is the controller
//! (xHCI inside DWC3), the hub, and texts from and to one device. Nothing else: no other devices, one transfer at a
//! time each way. Clocks and power are in bin/modem.rs.
//! Sources: xHCI 1.1, USB 2.0 chapters 9 and 11, Linux drivers/usb/host/xhci.h, drivers/usb/dwc3/core.c, usb_wwan.c.

use crate::usb::Bus;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Error {
    Reset = 1,
    Command, // the controller did not do it
    Transfer,
    Empty, // nothing is connected
    NoModem,
    Gone,
}
type Result<T = ()> = core::result::Result<T, Error>;

/// Where the memory is that the controller also reads and writes, and what is in it.
pub const MEMORY: u32 = 0x910a_0000;
pub const MEMORY_SIZE: usize = 0x2_0000;
const DEVICES: usize = 0; // the address of each device's state
const EVENT_TABLE: usize = 0x800;
const SPARE_TABLE: usize = 0x900; // pages for the controller itself
const CONTROL: usize = 0xa00; // data of a request, up to 512 bytes
const INPUT: usize = 0x1000; // the state that we want
const COMMANDS: usize = 0x2000;
const EVENTS: usize = 0x2400;
const STATES: usize = 0x3000; // 0x800 for each device
const REQUESTS: usize = 0x7000; // a ring for each device
const TRANSFERS: usize = 0x8000; // rings, two for each port
const BUFFERS: usize = 0xa000; // the same, and 1 KB each
const SPARE: usize = 0x1_0000;
const SPARES: usize = 16;

const RING: usize = 16; // entries of 16 bytes, the last one leads back to the first
const EVENT_COUNT: usize = 64;
const SLOTS: usize = 8;
/// The most bytes per `send` and from `receive`.
pub const PACKET: usize = 512;
/// The modem has several ports with the same commands; news may come on any of them.
pub const PORTS: usize = 2;

// What an entry of a ring is.
const NORMAL: u32 = 1 << 10;
const SETUP: u32 = 2 << 10;
const DATA: u32 = 3 << 10;
const STATUS: u32 = 4 << 10;
const LINK: u32 = 6 << 10;
const ENABLE: u32 = 9 << 10;
const DISABLE: u32 = 10 << 10;
const ADDRESS: u32 = 11 << 10;
const CONFIGURE: u32 = 12 << 10;
const TELL: u32 = 1 << 5; // an event when it is done
const INPUT_DATA: u32 = 1 << 16;

#[derive(Clone, Copy, Default)]
struct Ring {
    at: usize,
    next: usize,
    turn: u32,
}

#[derive(Clone, Copy)]
struct Port {
    number: u32, // of its interface
    out: u32,    // endpoints
    into: u32,
}

/// Where a device is: the controller's port, the hub's port, and how fast it is (1 full, 2 low, 3 high speed).
#[derive(Clone, Copy, Default)]
struct Place {
    root: u32,
    route: u32,
    speed: u32,
}

pub struct Host<B> {
    pub bus: B,
    operation: usize, // where these registers begin
    runtime: usize,
    bells: usize,
    large: bool, // states of 64 bytes, not 32
    commands: Ring,
    events: Ring,
    requests: [Ring; SLOTS + 1],
    sending: [Ring; PORTS],
    receiving: [Ring; PORTS],
    slot: usize, // the modem
    ports: [Option<Port>; PORTS],
    busy: bool, // a `send` has not arrived
    arrived: [Option<usize>; PORTS],
    pub vendor: u32,
    pub product: u32,
    gone: bool,
}

impl<B: Bus> Host<B> {
    /// Start the controller and find the modem. It needs some seconds after it got power, `Empty` and `NoModem` say: not yet.
    pub fn start(bus: B) -> Result<Self> {
        let mut host = Host {
            bus, operation: 0, runtime: 0, bells: 0, large: false, commands: Ring::default(), events: Ring::default(),
            requests: [Ring::default(); SLOTS + 1], sending: [Ring::default(); PORTS], receiving: [Ring::default(); PORTS],
            slot: 0, ports: [None; PORTS], busy: false, arrived: [None; PORTS], vendor: 0, product: 0, gone: false,
        };
        host.reset()?;
        host.find()?;
        Ok(host)
    }

    fn reset(&mut self) -> Result {
        // The part of the controller that is the same as for a device, see usb.rs.
        const GCTL: usize = 0xc110;
        self.change(GCTL, 0, 1 << 11);
        self.bus.wait_us(1000);
        self.change(0xc200, 0, 1 << 31); // the PHY too
        self.change(0xc2c0, 0, 1 << 31);
        self.bus.wait_us(1000);
        self.change(0xc200, 1 << 31 | 1 << 6 | 1 << 8, 0); // and never suspended
        self.change(0xc2c0, 1 << 31 | 1 << 17, 0);
        self.bus.wait_us(1000);
        self.change(GCTL, 1 << 11 | 3 << 12 | 7 << 3, 1 << 12); // a host

        self.operation = self.bus.read(0) as usize & 0xff;
        self.runtime = self.bus.read(0x18) as usize & !0x1f;
        self.bells = self.bus.read(0x14) as usize & !3;
        self.large = self.bus.read(0x10) & 1 << 2 != 0;
        let command = self.operation;
        self.change(command, 1, 0);
        self.wait(command + 4, 1, 1)?;
        self.bus.write(command, 1 << 1);
        self.wait(command, 1 << 1, 0)?;
        self.wait(command + 4, 1 << 11, 0)?;

        (0..SPARE / 4).for_each(|i| self.bus.put(i * 4, 0));
        let slots = (self.bus.read(4) & 0xff).min(SLOTS as u32);
        self.bus.write(command + 0x38, slots);
        // Pages that the controller wants for itself.
        let wants = self.bus.read(8);
        let spares = (wants >> 27 | (wants >> 21 & 31) << 5) as usize;
        if spares > SPARES {
            return Err(Error::Reset);
        }
        (0..spares * 1024).for_each(|i| self.bus.put(SPARE + i * 4, 0));
        (0..spares).for_each(|i| self.bus.put(SPARE_TABLE + i * 8, MEMORY + (SPARE + i * 4096) as u32));
        if spares > 0 {
            self.bus.put(DEVICES, MEMORY + SPARE_TABLE as u32);
        }
        self.address(command + 0x30, DEVICES as u32);
        self.commands = self.ring(COMMANDS);
        self.address(command + 0x18, COMMANDS as u32 | 1);
        self.events = Ring { at: EVENTS, next: 0, turn: 1 };
        self.bus.put(EVENT_TABLE, MEMORY + EVENTS as u32);
        self.bus.put(EVENT_TABLE + 8, EVENT_COUNT as u32);
        let first = self.runtime + 0x20;
        self.bus.write(first + 8, 1);
        self.address(first + 0x18, EVENTS as u32);
        self.address(first + 0x10, EVENT_TABLE as u32);
        self.bus.write(first + 4, 4000); // an interrupt at most every millisecond
        self.bus.write(first, 3);
        self.change(command, 0, 1 | 1 << 2);
        self.wait(command + 4, 1, 0)
    }

    /// Stop before the power goes.
    pub fn stop(&mut self) {
        self.change(self.operation, 1 | 1 << 2, 0);
        let _ = self.wait(self.operation + 4, 1, 1);
    }

    fn find(&mut self) -> Result {
        let count = self.bus.read(4) >> 24;
        // Power, and time for what is there to be noticed.
        const POWER: u32 = 1 << 9;
        const CONNECTED: u32 = 1;
        const RESET: u32 = 1 << 4;
        const NEWS: u32 = 0x7f << 17; // written as 1 they are cleared
        let port = |host: &Self, i: u32| host.operation + 0x400 + i as usize * 16;
        for i in 0..count {
            let at = port(self, i);
            self.bus.write(at, POWER);
        }
        let mut found = None;
        for _ in 0..50 {
            found = (0..count).find(|&i| self.bus.read(port(self, i)) & CONNECTED != 0);
            if found.is_some() {
                break;
            }
            self.bus.wait_us(10_000);
        }
        let i = found.ok_or(Error::Empty)?;
        let at = port(self, i);
        self.bus.wait_us(100_000);
        self.bus.write(at, POWER | RESET);
        self.wait(at, RESET, 0)?;
        self.bus.write(at, POWER | NEWS & !(1 << 17 | 1 << 18));
        self.bus.wait_us(10_000);
        let speed = self.bus.read(at) >> 10 & 15;
        self.look(Place { root: i + 1, route: 0, speed })
    }

    /// See what is at this place. If it is a hub, look behind it.
    fn look(&mut self, place: Place) -> Result {
        let slot = (self.command(0, ENABLE)? >> 24) as usize;
        if slot == 0 || slot > SLOTS {
            return Err(Error::Command);
        }
        let state = STATES + (slot - 1) * 0x800;
        self.bus.put(DEVICES + slot * 8, MEMORY + state as u32);
        self.requests[slot] = self.ring(REQUESTS + (slot - 1) * RING * 16);
        let packet = if place.speed == 3 { 64 } else { 8 };
        self.input(3, place, 1, 0);
        self.endpoint(1, 4, packet, REQUESTS + (slot - 1) * RING * 16);
        self.command(MEMORY + INPUT as u32, ADDRESS | (slot as u32) << 24)?;
        self.bus.wait_us(10_000);

        self.request(slot, 0x0680, 1 << 8, 0, 18)?;
        let (class, names) = (self.byte(4), self.bus.get(CONTROL + 8));
        self.request(slot, 0x0680, 2 << 8, 0, 9)?;
        let length = (self.bus.get(CONTROL) >> 16).min(512);
        self.request(slot, 0x0680, 2 << 8, 0, length)?;
        if class == 9 {
            if place.route != 0 {
                return Err(Error::NoModem); // one hub is enough
            }
            return self.hub(slot, place);
        }
        (self.vendor, self.product) = (names & 0xffff, names >> 16);
        let is_ours = (self.vendor, self.product) == (0x2020, 0x2060) || cfg!(feature = "emulated");
        let opened = if is_ours { self.open(slot, place, length as usize) } else { Err(Error::NoModem) };
        if opened.is_err() {
            self.command(0, DISABLE | (slot as u32) << 24)?;
        }
        opened
    }

    fn hub(&mut self, slot: usize, place: Place) -> Result {
        let configuration = self.byte(5);
        self.request(slot, 0x0900, configuration, 0, 0)?;
        self.request(slot, 0x06a0, 0x29 << 8, 0, 8)?;
        let count = self.byte(2).min(8);
        // The controller has to know that it is a hub.
        self.input(1, place, 1, count);
        self.command(MEMORY + INPUT as u32, CONFIGURE | (slot as u32) << 24)?;
        const POWER: u32 = 8;
        const RESET: u32 = 4;
        for port in 1..=count {
            self.request(slot, 0x0323, POWER, port, 0)?;
        }
        self.bus.wait_us(200_000);
        for port in 1..=count {
            self.request(slot, 0x00a3, 0, port, 4)?;
            if self.bus.get(CONTROL) & 1 == 0 {
                continue;
            }
            self.request(slot, 0x0323, RESET, port, 0)?;
            for _ in 0..20 {
                self.bus.wait_us(10_000);
                self.request(slot, 0x00a3, 0, port, 4)?;
                if self.bus.get(CONTROL) & (1 << 4 | 1 << 1) == 1 << 1 {
                    break;
                }
            }
            let speed = match self.bus.get(CONTROL) >> 9 & 3 { 0 => 1, 1 => 2, _ => 3 };
            self.request(slot, 0x0123, 20, port, 0)?; // the reset is no news any more
            self.request(slot, 0x0123, 16, port, 0)?;
            self.bus.wait_us(10_000);
            match self.look(Place { route: port, speed, ..place }) {
                // The hub's own reader for memory cards, which we do not use.
                Err(Error::NoModem) => self.request(slot, 0x0123, 1, port, 0)?,
                other => return other,
            }
        }
        Err(Error::NoModem)
    }

    /// The modem: find its ports, and open those for commands.
    fn open(&mut self, slot: usize, place: Place, length: usize) -> Result {
        // Its interfaces are 0 for tests of the network, 1 to 3 for commands, and one for data that is not a serial port.
        let wanted = if self.vendor == 0x2020 { 1..=PORTS as u32 } else { 0..=0 };
        let configuration = self.byte(5);
        let (mut at, mut interface, mut count) = (0, None, 0);
        let mut last = 1;
        let mut found = [None; PORTS];
        while at + 2 <= length {
            let (size, kind) = (self.byte(at) as usize, self.byte(at + 1));
            if size < 2 {
                break;
            }
            match kind {
                4 => {
                    let (number, other) = (self.byte(at + 2), self.byte(at + 3));
                    interface = (other == 0 && wanted.contains(&number)).then_some(number);
                    if interface.is_some() {
                        found[count.min(PORTS - 1)] = Some(Port { number, out: 0, into: 0 });
                        count += 1;
                    }
                }
                5 if interface.is_some() && self.byte(at + 3) & 3 == 2 => {
                    let address = self.byte(at + 2);
                    if let Some(port) = &mut found[(count - 1).min(PORTS - 1)] {
                        let endpoint = (address & 15) * 2 + (address >> 7);
                        *(if address >> 7 != 0 { &mut port.into } else { &mut port.out }) = endpoint;
                        last = last.max(endpoint);
                    }
                }
                _ => {}
            }
            at += size;
        }
        self.ports = found.map(|port| port.filter(|port| port.out != 0 && port.into != 0));
        if self.ports[0].is_none() {
            return Err(Error::NoModem);
        }
        self.request(slot, 0x0900, configuration, 0, 0)?;
        let ports = self.ports.into_iter().enumerate().filter_map(|(i, port)| Some((i, port?)));
        let add = ports.clone().fold(1, |add, (_, port)| add | 1 << port.out | 1 << port.into);
        self.input(add, place, last, 0);
        let packet = if place.speed == 3 { 512 } else { 64 };
        for (i, port) in ports.clone() {
            self.sending[i] = self.ring(TRANSFERS + i * 0x200);
            self.receiving[i] = self.ring(TRANSFERS + i * 0x200 + 0x100);
            self.endpoint(port.out, 2, packet, self.sending[i].at);
            self.endpoint(port.into, 6, packet, self.receiving[i].at);
        }
        self.command(MEMORY + INPUT as u32, CONFIGURE | (slot as u32) << 24)?;
        self.slot = slot;
        for (i, port) in ports {
            if self.vendor == 0x2020 {
                self.request(slot, 0x2221, 3, port.number, 0)?; // somebody listens (DTR and RTS)
            }
            self.receive_more(i, port);
        }
        Ok(())
    }

    /// The last `send` has arrived.
    pub fn ready(&self) -> bool {
        !self.busy && !self.gone
    }

    pub fn send(&mut self, text: &[u8]) {
        let Some(port) = self.ports[0] else { return };
        let text = &text[..text.len().min(PACKET - 1)];
        let at = BUFFERS;
        for (i, part) in text.chunks(4).enumerate() {
            let mut word = [0; 4];
            word[..part.len()].copy_from_slice(part);
            self.bus.put(at + i * 4, u32::from_le_bytes(word));
        }
        self.busy = true;
        let mut ring = self.sending[0];
        self.add(&mut ring, [MEMORY + at as u32, 0, text.len() as u32, NORMAL | TELL]);
        self.sending[0] = ring;
        self.bus.write(self.bells + self.slot * 4, port.out);
    }

    fn buffer(i: usize) -> usize {
        BUFFERS + 0x400 + i * 0x400
    }

    fn receive_more(&mut self, i: usize, port: Port) {
        let mut ring = self.receiving[i];
        self.add(&mut ring, [MEMORY + Self::buffer(i) as u32, 0, PACKET as u32, NORMAL | TELL | 1 << 2]);
        self.receiving[i] = ring;
        self.bus.write(self.bells + self.slot * 4, port.into);
    }

    /// What the modem said, each part once. Call it until there is nothing, after each interrupt.
    pub fn receive(&mut self, to: &mut [u8; PACKET]) -> Option<(usize, usize)> {
        for i in 0..PORTS {
            let Some(length) = self.arrived[i].take() else { continue };
            let at = Self::buffer(i);
            for (n, part) in to[..length].chunks_mut(4).enumerate() {
                part.copy_from_slice(&self.bus.get(at + n * 4).to_le_bytes()[..part.len()]);
            }
            let port = self.ports[i]?;
            self.receive_more(i, port);
            return Some((i, length));
        }
        None
    }

    /// Handle all that has happened.
    pub fn poll(&mut self) -> Result {
        let status = self.operation + 4;
        let news = self.bus.read(status);
        self.bus.write(status, news & (1 << 3 | 1 << 4));
        let first = self.runtime + 0x20;
        self.bus.write(first, 3);
        while let Some([_, _, length, kind]) = self.event() {
            if kind >> 10 & 63 != 32 {
                continue;
            }
            let (code, endpoint) = (length >> 24, kind >> 16 & 31);
            let missing = length as usize & 0xff_ffff;
            for i in 0..PORTS {
                let Some(port) = self.ports[i].filter(|_| kind >> 24 == self.slot as u32) else { continue };
                match code {
                    1 | 13 if endpoint == port.into => self.arrived[i] = Some(PACKET - missing.min(PACKET)),
                    1 if endpoint == port.out => self.busy = false,
                    _ if endpoint == port.into || endpoint == port.out => self.gone = true,
                    _ => {}
                }
            }
        }
        // A bit that says that the controller has failed is as bad.
        if self.gone || news & (1 << 2 | 1 << 12) != 0 { Err(Error::Gone) } else { Ok(()) }
    }

    /// A request to a device, with an answer of `length` bytes in CONTROL. `what` is whom and what.
    fn request(&mut self, slot: usize, what: u32, value: u32, index: u32, length: u32) -> Result {
        let mut ring = self.requests[slot];
        let kind = if length > 0 { 3 << 16 } else { 0 };
        self.add(&mut ring, [what | value << 16, index | length << 16, 8, SETUP | 1 << 6 | kind]);
        if length > 0 {
            self.add(&mut ring, [MEMORY + CONTROL as u32, 0, length, DATA | INPUT_DATA]);
        }
        self.add(&mut ring, [0, 0, 0, STATUS | TELL | if length > 0 { 0 } else { INPUT_DATA }]);
        self.requests[slot] = ring;
        self.bus.write(self.bells + slot * 4, 1);
        let answer = self.answer(32, 1_000_000).unwrap_or_default();
        if answer[2] >> 24 == 1 {
            return Ok(());
        }
        crate::println!("modem: USB request {what:04x} ends with {}", answer[2] >> 24);
        Err(Error::Transfer)
    }

    /// A command to the controller; the answer says which device it is about.
    fn command(&mut self, address: u32, what: u32) -> Result<u32> {
        let mut ring = self.commands;
        self.add(&mut ring, [address, 0, 0, what]);
        self.commands = ring;
        self.bus.write(self.bells, 0);
        let answer = self.answer(33, 100_000).unwrap_or_default();
        if answer[2] >> 24 == 1 {
            return Ok(answer[3]);
        }
        crate::println!("modem: USB command {} ends with {}", what >> 10 & 63, answer[2] >> 24);
        Err(Error::Command)
    }

    /// Wait for an event of this kind. Only used before the ports are open, so no other one matters.
    fn answer(&mut self, kind: u32, mut us: u32) -> Option<[u32; 4]> {
        loop {
            match self.event() {
                Some(event) if event[3] >> 10 & 63 == kind => return Some(event),
                Some(_) => {}
                None if us == 0 => return None,
                None => {
                    self.bus.wait_us(50);
                    us -= 50;
                }
            }
        }
    }

    fn event(&mut self) -> Option<[u32; 4]> {
        let at = self.events.at + self.events.next * 16;
        if self.bus.get(at + 12) & 1 != self.events.turn {
            return None;
        }
        let event = core::array::from_fn(|i| self.bus.get(at + i * 4));
        self.events.next += 1;
        if self.events.next == EVENT_COUNT {
            (self.events.next, self.events.turn) = (0, self.events.turn ^ 1);
        }
        let next = (self.events.at + self.events.next * 16) as u32;
        self.address(self.runtime + 0x38, next | 1 << 3);
        Some(event)
    }

    fn ring(&mut self, at: usize) -> Ring {
        (0..RING * 4).for_each(|i| self.bus.put(at + i * 4, 0));
        self.bus.put(at + (RING - 1) * 16, MEMORY + at as u32);
        Ring { at, next: 0, turn: 1 }
    }

    fn add(&mut self, ring: &mut Ring, entry: [u32; 4]) {
        let at = ring.at + ring.next * 16;
        (0..3).for_each(|i| self.bus.put(at + i * 4, entry[i]));
        self.bus.put(at + 12, entry[3] | ring.turn); // the last word makes it valid
        ring.next += 1;
        if ring.next == RING - 1 {
            self.bus.put(ring.at + ring.next * 16 + 12, LINK | 1 << 1 | ring.turn);
            (ring.next, ring.turn) = (0, ring.turn ^ 1);
        }
    }

    /// What the controller has to know about a device; `add` says which parts are new.
    fn input(&mut self, add: u32, place: Place, last: u32, hub_ports: u32) {
        (0..0x840 / 4).for_each(|i| self.bus.put(INPUT + i * 4, 0));
        self.bus.put(INPUT + 4, add);
        let at = INPUT + self.state_size();
        let hub = (hub_ports > 0) as u32;
        self.bus.put(at, place.route | place.speed << 20 | hub << 26 | last << 27);
        self.bus.put(at + 4, place.root << 16 | hub_ports << 24);
    }

    fn endpoint(&mut self, number: u32, kind: u32, packet: u32, ring: usize) {
        let at = INPUT + (number as usize + 1) * self.state_size();
        self.bus.put(at + 4, 3 << 1 | kind << 3 | packet << 16);
        self.bus.put(at + 8, MEMORY + ring as u32 | 1);
        self.bus.put(at + 16, if number == 1 { 8 } else { PACKET as u32 });
    }

    fn state_size(&self) -> usize {
        if self.large { 64 } else { 32 }
    }

    fn byte(&mut self, i: usize) -> u32 {
        self.bus.get(CONTROL + i / 4 * 4) >> (i % 4 * 8) & 0xff
    }

    /// An address takes two registers.
    fn address(&mut self, register: usize, at: u32) {
        self.bus.write(register, MEMORY + at);
        self.bus.write(register + 4, 0);
    }

    fn change(&mut self, register: usize, clear: u32, set: u32) {
        let old = self.bus.read(register);
        self.bus.write(register, old & !clear | set);
    }

    fn wait(&mut self, register: usize, mask: u32, value: u32) -> Result {
        for _ in 0..10_000 {
            if self.bus.read(register) & mask == value {
                return Ok(());
            }
            self.bus.wait_us(50);
        }
        Err(Error::Reset)
    }
}
