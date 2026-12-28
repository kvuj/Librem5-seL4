//! The phone as a USB serial port, for debugging. Computers have a driver for
//! that (CDC ACM). This is the protocol and the controller (DWC3); clocks and
//! power are in bin/usb.rs. USB 2 only, and one transfer at a time each way.
//! Sources: Linux drivers/usb/dwc3 (core.c, gadget.c, ep0.c), USB CDC 1.2.

/// The controller's registers, and memory that it reads and writes by itself.
pub trait Bus {
    fn read(&mut self, register: usize) -> u32;
    fn write(&mut self, register: usize, value: u32);
    fn get(&mut self, at: usize) -> u32; // a word of the memory
    fn put(&mut self, at: usize, value: u32);
    fn wait_us(&mut self, us: u32);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Error {
    Reset = 1,
    Command,
    Start,
}
type Result<T = ()> = core::result::Result<T, Error>;

/// Where the memory is, and what is in it.
pub const MEMORY: u32 = 0x9109_0000;
const EVENTS: usize = 0; // a ring
const EVENTS_SIZE: usize = 0x400;
const TRANSFERS: usize = 0x400; // one description of 16 bytes per endpoint
const SETUP: usize = 0x500;
const CONTROL: usize = 0x600;
const OUTGOING: usize = 0x800;
const INCOMING: usize = 0xa00;

// Registers.
const GCTL: usize = 0xc110;
const USB2_PHY: usize = 0xc200;
const USB3_PHY: usize = 0xc2c0;
const EVENT_ADDRESS: usize = 0xc400;
const EVENT_SIZE: usize = 0xc408;
const EVENT_COUNT: usize = 0xc40c;
const DCFG: usize = 0xc700;
const DCTL: usize = 0xc704;
const EVENTS_ON: usize = 0xc708;
const DSTS: usize = 0xc70c;
const ENDPOINTS_ON: usize = 0xc720;
const COMMAND: usize = 0xc800;

const RUN: u32 = 1 << 31;
const ADDRESS: u32 = 0x7f << 3;

// Commands to an endpoint.
const CONFIGURE: u32 = 1;
const RESOURCE: u32 = 2;
const STALL: u32 = 4;
const CLEAR_STALL: u32 = 5;
const START: u32 = 6;
const END: u32 = 8 | 1 << 11;
const NEW_CONFIG: u32 = 9;

// Endpoints as the controller counts them: number * 2, + 1 if to the computer.
const RECEIVE: usize = 2;
const SEND: usize = 3;
const NOTICE: usize = 5; // serial ports have it; never used
/// The most bytes per `send`. One less than a packet, so that every transfer
/// ends with a short packet and the computer passes it on at once.
pub const MOST: usize = 511;
pub const PACKET: usize = 512;

static DEVICE: [u8; 18] = [
    18, 1, 0, 2, 2, 0, 0, 64, 0x09, 0x12, 1, 0, 0, 1, 1, 2, 3, 1, // 1209:0001 is for tests, pid.codes
];
#[rustfmt::skip]
static CONFIG: [u8; 67] = [
    9, 2, 67, 0, 2, 1, 0, 0x80, 250,
    9, 4, 0, 0, 1, 2, 2, 1, 0, // interface 0: control of a serial port
    5, 0x24, 0, 0x10, 1,
    5, 0x24, 1, 0, 1,
    4, 0x24, 2, 2,
    5, 0x24, 6, 0, 1,
    7, 5, 0x82, 3, 16, 0, 9,
    9, 4, 1, 0, 2, 10, 0, 0, 0, // interface 1: its data
    7, 5, 0x01, 2, 0, 2, 0,
    7, 5, 0x81, 2, 0, 2, 0,
];
static TEXTS: [&str; 3] = ["Librem 5 seL4 OS", "USB debugging", "L5OS"];

/// Where the current request of the computer (a control transfer) is.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    Setup,
    Data,
    BeforeStatus,
    Status,
}

pub struct Usb<B> {
    pub bus: B,
    next_event: usize,
    step: Step,
    has_data: bool,
    interrupted: bool, // by a new request
    active: [bool; 6],
    resource: [u32; 6],
    line: [u32; 2], // speed and format of the serial port, which mean nothing here
    configured: bool,
    open: bool,
    arrived: Option<usize>, // bytes from the computer, for `take`
    /// What happened so far, for the screen: 1 bus reset, 2 connected, 4 request,
    /// 8 configured, 16 a command failed.
    pub seen: u32,
}

impl<B: Bus> Usb<B> {
    /// Reset the controller and connect to the computer.
    pub fn start(bus: B) -> Result<Self> {
        let mut usb = Usb {
            bus,
            next_event: 0,
            step: Step::Setup,
            has_data: false,
            interrupted: false,
            active: [false; 6],
            resource: [0; 6],
            line: [115_200, 8 << 16],
            configured: false,
            open: false,
            arrived: None,
            seen: 0,
        };
        // U-Boot may have used it as a host.
        usb.change(GCTL, 0, 1 << 11);
        usb.bus.wait_us(100_000);
        usb.change(GCTL, 1 << 11 | 3 << 12 | 7 << 3, 2 << 12); // a device
        usb.change(USB2_PHY, 1 << 6 | 1 << 8, 0); // never suspended
        usb.change(USB3_PHY, 1 << 17, 0);
        usb.bus.write(DCTL, 1 << 30);
        usb.wait(DCTL, 1 << 30, Error::Reset)?;

        usb.bus.write(EVENT_ADDRESS, MEMORY + EVENTS as u32);
        usb.bus.write(EVENT_ADDRESS + 4, 0);
        usb.bus.write(EVENT_SIZE, EVENTS_SIZE as u32);
        let old = usb.bus.read(EVENT_COUNT);
        usb.bus.write(EVENT_COUNT, old);
        usb.change(DCFG, 7 | ADDRESS | 1 << 22, 0); // high speed

        usb.command(0, NEW_CONFIG, [0; 3])?;
        usb.endpoint(0, 0, 64)?;
        usb.endpoint(1, 0, 64)?;
        usb.next_request()?;
        usb.bus.write(EVENTS_ON, 7); // disconnected, bus reset, connected
        usb.bus.write(DCTL, RUN);
        usb.wait(DSTS, 1 << 22, Error::Start)?;
        Ok(usb)
    }

    pub fn stop(&mut self) {
        (0..6).for_each(|endpoint| self.end(endpoint));
        self.bus.write(DCTL, 0);
        self.bus.write(EVENTS_ON, 0);
        self.bus.write(EVENT_SIZE, 1 << 31); // no interrupts
        let old = self.bus.read(EVENT_COUNT);
        self.bus.write(EVENT_COUNT, old);
    }

    /// The computer knows what we are.
    pub fn connected(&self) -> bool {
        self.configured
    }

    /// A program on the computer has the port open.
    pub fn open(&self) -> bool {
        self.configured && self.open
    }

    /// The port is open and the last `send` has arrived.
    pub fn ready(&self) -> bool {
        self.open() && !self.active[SEND]
    }

    pub fn send(&mut self, text: &[u8]) {
        let text = &text[..text.len().min(MOST)];
        self.fill(OUTGOING, text);
        let sent = self.transfer(SEND, 1, OUTGOING, text.len());
        self.note(sent);
    }

    /// What the computer sent, once. It can only send more after this.
    pub fn take(&mut self, to: &mut [u8; PACKET]) -> Option<usize> {
        let length = self.arrived.take().filter(|_| self.configured)?;
        for (i, part) in to[..length].chunks_mut(4).enumerate() {
            part.copy_from_slice(&self.bus.get(INCOMING + i * 4).to_le_bytes()[..part.len()]);
        }
        let more = self.receive();
        self.note(more);
        Some(length)
    }

    /// Handle everything that has happened. Call it after each interrupt.
    pub fn poll(&mut self) {
        for _ in 0..(self.bus.read(EVENT_COUNT) & 0xfffc) / 4 {
            let event = self.bus.get(EVENTS + self.next_event);
            self.next_event = (self.next_event + 4) % EVENTS_SIZE;
            self.bus.write(EVENT_COUNT, 4);
            let handled = if event & 1 != 0 { self.device_event(event) } else { self.endpoint_event(event) };
            self.note(handled);
        }
    }

    fn note(&mut self, result: Result) {
        if result.is_err() {
            self.seen |= 16;
        }
    }

    fn device_event(&mut self, event: u32) -> Result {
        match event >> 8 & 15 {
            0 => {
                self.configured = false;
                self.open = false;
            }
            1 => {
                self.seen |= 1;
                self.configure(false)?;
                self.change(DCFG, ADDRESS, 0);
                if self.step != Step::Setup {
                    self.end(0);
                    self.end(1);
                    self.refuse()?;
                }
            }
            2 => self.seen |= 2,
            _ => {}
        }
        Ok(())
    }

    fn endpoint_event(&mut self, event: u32) -> Result {
        let endpoint = (event >> 1 & 31) as usize;
        match event >> 6 & 15 {
            1 => {
                *self.active.get_mut(endpoint).ok_or(Error::Command)? = false;
                match endpoint {
                    0 | 1 => self.control_done(endpoint),
                    RECEIVE => {
                        let missing = self.bus.get(TRANSFERS + RECEIVE * 16 + 8) as usize & 0xff_ffff;
                        self.arrived = Some(PACKET - missing.min(PACKET));
                        Ok(())
                    }
                    _ => Ok(()),
                }
            }
            // The computer asks for the end of its request.
            3 if endpoint < 2 && event >> 12 & 3 == 2 && self.step == Step::BeforeStatus => {
                if self.interrupted {
                    return self.refuse();
                }
                self.step = Step::Status;
                self.transfer(endpoint, if self.has_data { 4 } else { 3 }, SETUP, 0)
            }
            _ => Ok(()),
        }
    }

    fn control_done(&mut self, endpoint: usize) -> Result {
        match self.step {
            Step::Setup => self.request(),
            Step::Data => {
                self.step = Step::BeforeStatus;
                self.interrupted = self.bus.get(TRANSFERS + endpoint * 16 + 8) >> 28 == 2;
                if endpoint == 0 && !self.interrupted {
                    self.line = [self.bus.get(CONTROL), self.bus.get(CONTROL + 4)];
                }
                Ok(())
            }
            _ => self.next_request(),
        }
    }

    fn request(&mut self) -> Result {
        self.seen |= 4;
        let (first, second) = (self.bus.get(SETUP), self.bus.get(SETUP + 4));
        let (value, index, length) = (first >> 16, second & 0xffff, (second >> 16) as usize);
        self.has_data = length > 0;
        self.interrupted = false;
        let mut text = [0; 64];
        // The two bytes are: from whom to whom and what about; which request.
        match (first as u8, (first >> 8) as u8) {
            (0x80, 6) => match (value >> 8, value & 0xff) {
                (1, _) => self.answer(&DEVICE, length),
                (2, _) => self.answer(&CONFIG, length),
                (3, 0) => self.answer(&[4, 3, 9, 4], length), // texts are in English
                (3, number @ 1..=3) => {
                    let size = 2 + TEXTS[number as usize - 1].len() * 2;
                    text[..2].copy_from_slice(&[size as u8, 3]);
                    let letters = TEXTS[number as usize - 1].bytes();
                    letters.enumerate().for_each(|(i, letter)| text[2 + i * 2] = letter);
                    self.answer(&text[..size], length)
                }
                _ => self.refuse(),
            },
            (0x80..=0x82, 0) => self.answer(&[0, 0], length), // status
            (0x80, 8) => self.answer(&[self.configured as u8], length),
            (0x81, 10) => self.answer(&[0], length),
            (0xa1, 0x21) => {
                let line = self.line;
                text[..4].copy_from_slice(&line[0].to_le_bytes());
                text[4..8].copy_from_slice(&line[1].to_le_bytes());
                self.answer(&text[..7], length)
            }
            (0x21, 0x20) if length == 7 => {
                self.step = Step::Data;
                self.transfer(0, 5, CONTROL, 64)
            }
            _ if length > 0 => self.refuse(),
            (0, 5) => {
                self.change(DCFG, ADDRESS, value << 3 & ADDRESS);
                self.accept()
            }
            (0, 9) if value < 2 => {
                self.configure(value == 1)?;
                self.accept()
            }
            (1, 11) | (0x21, 0x23) => self.accept(),
            (2, 1) => {
                // The computer starts an endpoint afresh.
                let endpoint = (index & 15) as usize * 2 + (index >> 7 & 1) as usize;
                if endpoint >= 2 && endpoint < 6 && self.configured {
                    self.end(endpoint);
                    self.command(endpoint, CLEAR_STALL, [0; 3])?;
                    if endpoint == RECEIVE {
                        self.receive()?;
                    }
                }
                self.accept()
            }
            (0x21, 0x22) => {
                self.open = value & 1 != 0;
                self.accept()
            }
            _ => self.refuse(),
        }
    }

    fn next_request(&mut self) -> Result {
        self.step = Step::Setup;
        self.transfer(0, 2, SETUP, 8)
    }

    fn accept(&mut self) -> Result {
        self.step = Step::BeforeStatus;
        Ok(())
    }

    fn refuse(&mut self) -> Result {
        self.command(0, STALL, [0; 3])?;
        self.next_request()
    }

    fn answer(&mut self, data: &[u8], length: usize) -> Result {
        if length == 0 {
            return self.accept();
        }
        let data = &data[..data.len().min(length)];
        self.fill(CONTROL, data);
        self.step = Step::Data;
        self.transfer(1, 5, CONTROL, data.len())
    }

    fn configure(&mut self, on: bool) -> Result {
        (2..6).for_each(|endpoint| self.end(endpoint));
        self.configured = false;
        self.open = false;
        self.arrived = None;
        if on {
            self.command(0, NEW_CONFIG | 2 << 16, [0; 3])?;
            self.endpoint(RECEIVE, 2, 512)?;
            self.endpoint(SEND, 2, 512)?;
            self.endpoint(NOTICE, 3, 16)?;
            self.receive()?;
            self.configured = true;
            self.seen |= 8;
        }
        Ok(())
    }

    /// Let the computer send.
    fn receive(&mut self) -> Result {
        self.arrived = None;
        self.transfer(RECEIVE, 1, INCOMING, PACKET)
    }

    /// Set up an endpoint. `kind`: 0 control, 2 bulk, 3 interrupt.
    fn endpoint(&mut self, endpoint: usize, kind: u32, packet: u32) -> Result {
        let queue = if endpoint & 1 == 1 { (endpoint as u32 >> 1) << 17 } else { 0 };
        let not_ready = if kind == 0 { 1 << 10 } else { 0 };
        let interval = if kind == 3 { 8 << 16 } else { 0 };
        let events = (endpoint as u32) << 25 | interval | not_ready | 1 << 8;
        self.command(endpoint, CONFIGURE, [queue | packet << 3 | kind << 1, events, 0])?;
        self.command(endpoint, RESOURCE, [1, 0, 0])?;
        self.change(ENDPOINTS_ON, 0, 1 << endpoint);
        Ok(())
    }

    /// Start a transfer. `kind`: 1 normal, 2 setup, 3 and 4 status, 5 control data.
    fn transfer(&mut self, endpoint: usize, kind: u32, at: usize, length: usize) -> Result {
        let place = TRANSFERS + endpoint * 16;
        self.bus.put(place, MEMORY + at as u32);
        self.bus.put(place + 4, 0);
        self.bus.put(place + 8, length as u32);
        self.bus.put(place + 12, kind << 4 | 1 << 11 | 1 << 10 | 1 << 1 | 1);
        let answer = self.command(endpoint, START, [0, MEMORY + place as u32, 0])?;
        self.resource[endpoint] = answer >> 16 & 0x7f;
        self.active[endpoint] = true;
        Ok(())
    }

    fn end(&mut self, endpoint: usize) {
        if self.active[endpoint] {
            self.active[endpoint] = false;
            self.bus.write(COMMAND + endpoint * 16 + 12, END | 1 << 10 | self.resource[endpoint] << 16);
            self.bus.wait_us(1000);
        }
    }

    fn command(&mut self, endpoint: usize, command: u32, values: [u32; 3]) -> Result<u32> {
        let place = COMMAND + endpoint * 16;
        for (i, value) in values.into_iter().enumerate() {
            self.bus.write(place + 8 - i * 4, value);
        }
        self.bus.write(place + 12, command | 1 << 10);
        self.wait(place + 12, 1 << 10, Error::Command)?;
        let answer = self.bus.read(place + 12);
        if answer >> 12 & 15 == 0 { Ok(answer) } else { Err(Error::Command) }
    }

    /// Wait until these bits are 0.
    fn wait(&mut self, register: usize, bits: u32, error: Error) -> Result {
        for _ in 0..5000 {
            if self.bus.read(register) & bits == 0 {
                return Ok(());
            }
            self.bus.wait_us(10);
        }
        Err(error)
    }

    fn change(&mut self, register: usize, clear: u32, set: u32) {
        let old = self.bus.read(register);
        self.bus.write(register, old & !clear | set);
    }

    fn fill(&mut self, at: usize, data: &[u8]) {
        for (i, part) in data.chunks(4).enumerate() {
            let mut word = [0; 4];
            word[..part.len()].copy_from_slice(part);
            self.bus.put(at + i * 4, u32::from_le_bytes(word));
        }
    }
}
