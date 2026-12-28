//! The Broadcom BCM43752 on the SparkLAN card: wake it, find its parts, load
//! its firmware. Like sdio.rs it does not depend on the controller, so it can be
//! tested on a computer (tests/brcm.rs). Source: brcmfmac in Linux.

use crate::scan::{Queue, QUEUE_BLOCK};
use crate::sdio::{read, write, Data, Error, Host};

pub const ID: u16 = 43752;

const MEMORY: u32 = 0x17_0000;
pub(crate) const COMMON: u32 = 0x1800_0000;
const BLOCK: usize = 64;

// Registers in function 1.
const WINDOW: u32 = 0x1_000a;
const CLOCKS: u32 = 0x1_000e;
const PULL_UPS: u32 = 0x1_000f;
const SLEEP: u32 = 0x1_001f;

// Registers in the wrapper that every part of the chip has.
const CONTROL: u32 = 0x408;
const RESET: u32 = 0x800;
const CLOCK: u32 = 1;
const FORCE_CLOCK: u32 = 2;
const HALT: u32 = 0x20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Chip {
    pub id: u16,
    pub revision: u8,
    pub memory: u32, // bytes
}

/// A part of the chip: its registers, and the wrapper that switches it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Part {
    pub(crate) base: u32,
    wrapper: u32,
    revision: u32,
}

pub struct Wifi<H: Host> {
    pub(crate) host: H,
    window: u32,
    /// How far it got, for error reports.
    pub step: u32,
    /// The firmware's own number for why it refused a command.
    pub refusal: i32,
    /// Of the firmware, and of its command to join if it says that. For error reports.
    pub version: (u16, u16, Option<u16>),
    chip: Chip,
    processor: Part,
    pub(crate) bus: Part,
    pub(crate) queue: Queue,
}

impl<H: Host> Wifi<H> {
    pub fn new(host: H) -> Self {
        let chip = Chip { id: 0, revision: 0, memory: 0 };
        let (processor, bus) = (Part::default(), Part::default());
        Wifi { host, window: !0, step: 0, refusal: 0, version: (0, 0, None), chip, processor, bus, queue: Queue::new() }
    }

    /// The card is identified and selected. Leaves the chip's processor halted.
    pub fn wake(&mut self) -> Result<Chip, Error> {
        self.step = 1; // four data lines, 25 MHz, function 1 on
        let width = read(&mut self.host, 0, 7)?;
        write(&mut self.host, 0, 7, width & !3 | 0x82)?;
        self.host.fast();
        write(&mut self.host, 0, 0x110, BLOCK as u8)?;
        write(&mut self.host, 0, 0x111, 0)?;
        self.function_on(1)?;

        self.step = 2; // the slow clock, without the fast one
        write(&mut self.host, 1, CLOCKS, 0x28)?;
        self.wait_clock(0xc0)?;
        write(&mut self.host, 1, CLOCKS, 0x21)?;
        self.host.wait_ms(1);
        write(&mut self.host, 1, PULL_UPS, 0)?;

        self.step = 3;
        let id = self.get(COMMON)?;
        self.chip.id = id as u16;
        self.chip.revision = (id >> 16 & 15) as u8;
        if self.chip.id != ID || id >> 28 != 1 {
            return Err(Error::Unknown);
        }

        self.step = 4;
        let power = self.find_parts()?;

        self.step = 5; // stay awake; reset everything when the card is reset
        if self.bus.revision >= 12 {
            let sleep = read(&mut self.host, 1, SLEEP)?;
            write(&mut self.host, 1, SLEEP, sleep | 1)?;
        }
        let control = read(&mut self.host, 0, 0xf1)?;
        write(&mut self.host, 0, 0xf1, control | 2)?;
        let control = self.get(power + 0x600)?;
        self.set_register(power + 0x600, control | 2 << 13)?;

        self.step = 6;
        let banks = self.get(self.processor.base + 4)?;
        for bank in 0..(banks & 15) + (banks >> 4 & 15) {
            self.set_register(self.processor.base + 0x40, bank)?;
            let info = self.get(self.processor.base + 0x44)?;
            let unit = if info & 0x200 != 0 { 1024 } else { 8192 };
            self.chip.memory += ((info & 0x7f) + 1) * unit;
        }
        if self.chip.memory == 0 || self.chip.memory > 4 << 20 {
            return Err(Error::Unknown);
        }
        Ok(self.chip)
    }

    /// Copy the firmware and its settings into the chip and start it.
    pub fn load(&mut self, firmware: &[u8], settings: &[u8]) -> Result<(), Error> {
        self.step = 7;
        let size = self.chip.memory as usize;
        if firmware.len() < 4 || settings.len() % 4 != 0 || firmware.len() + settings.len() > size {
            return Err(Error::TooLarge);
        }
        write(&mut self.host, 1, CLOCKS, 8)?;
        self.wait_clock(0xc0)?;
        self.copy(MEMORY, firmware)?;
        self.copy(MEMORY + (size - settings.len()) as u32, settings)?;

        self.step = 8; // the firmware's first word goes to address 0: where to start
        self.set_register(self.bus.base + 0x20, !0)?;
        self.copy(0, &firmware[..4])?;
        self.reset(self.processor, HALT, 0, 0)?;

        self.step = 9; // the running firmware switches on function 2
        write(&mut self.host, 1, CLOCKS, 0x10)?;
        self.wait_clock(0x80)?;
        write(&mut self.host, 1, CLOCKS, 0x12)?;
        self.set_register(self.bus.base + 0x48, 4 << 16)?; // protocol version
        write(&mut self.host, 0, 0x210, QUEUE_BLOCK as u8)?;
        write(&mut self.host, 0, 0x211, (QUEUE_BLOCK >> 8) as u8)?;
        self.function_on(2)?;
        self.prepare_queue()
    }

    fn function_on(&mut self, number: u32) -> Result<(), Error> {
        let on = read(&mut self.host, 0, 2)?;
        write(&mut self.host, 0, 2, on | 1 << number)?;
        self.wait(0, 3, 1 << number)
    }

    fn wait_clock(&mut self, any: u8) -> Result<(), Error> {
        self.wait(1, CLOCKS, any)
    }

    /// Up to 3 seconds, until one of the bits is set.
    fn wait(&mut self, function: u32, address: u32, any: u8) -> Result<(), Error> {
        for _ in 0..600 {
            if read(&mut self.host, function, address)? & any != 0 {
                return Ok(());
            }
            self.host.wait_ms(5);
        }
        Err(Error::NotReady)
    }

    /// Read the chip's list of its parts, and halt what could run.
    fn find_parts(&mut self) -> Result<u32, Error> {
        let mut at = self.get(COMMON + 0xfc)?;
        let end = at.wrapping_add(4096);
        let mut power = COMMON;
        while at != end {
            let first = self.next(&mut at)?;
            if first & 15 == 15 {
                break;
            }
            if first & 15 != 1 {
                continue;
            }
            let second = self.next(&mut at)?;
            let number = first >> 8 & 0xfff;
            let wrappers = second >> 14 & 0x3ff;
            if wrappers == 0 && number != 0x827 {
                continue;
            }
            let part = Part { revision: second >> 24, ..self.addresses(&mut at, end)? };
            match number {
                0x827 if part.base != 0 && self.get(COMMON + 0xac)? & 0x40 != 0 => power = part.base,
                0x829 => self.bus = part,
                0x83e => self.processor = part,
                0x812 => self.stop(part, 0xc, 4)?, // the radio
                _ => {}
            }
        }
        if self.bus.base == 0 || self.processor.base == 0 || self.processor.wrapper == 0 {
            return Err(Error::Unknown);
        }
        let halted = self.get(self.processor.wrapper + CONTROL)? & HALT;
        self.reset(self.processor, halted, HALT, HALT)?;
        Ok(power)
    }

    fn next(&mut self, at: &mut u32) -> Result<u32, Error> {
        let word = self.get(*at)?;
        *at += 4;
        Ok(word)
    }

    /// The first 4 or 8 KB area of registers, and the first wrapper.
    fn addresses(&mut self, at: &mut u32, end: u32) -> Result<Part, Error> {
        let mut part = Part::default();
        let mut wrapper_kind = 2;
        if self.get(*at)? & 15 == 3 {
            wrapper_kind = 3;
            *at += 4;
        }
        while (part.base == 0 || part.wrapper == 0) && *at != end {
            let word = self.next(at)?;
            match word & 15 {
                1 | 15 => {
                    *at -= 4; // the next part, or the end
                    break;
                }
                5 | 13 => {}
                _ => continue,
            }
            if word & 8 != 0 {
                self.next(at)?; // upper half of the address
            }
            let size = word >> 4 & 3;
            if size == 3 && self.next(at)? & 8 != 0 {
                self.next(at)?;
            }
            if size > 1 {
                continue;
            }
            let kind = word >> 6 & 3;
            if kind == 0 && part.base == 0 {
                part.base = word & !0xfff;
            }
            if kind == wrapper_kind && part.wrapper == 0 {
                part.wrapper = word & !0xfff;
            }
        }
        Ok(part)
    }

    fn stop(&mut self, part: Part, before: u32, during: u32) -> Result<(), Error> {
        let (control, reset) = (part.wrapper + CONTROL, part.wrapper + RESET);
        if self.get(reset)? & 1 == 0 {
            self.set_register(control, before | FORCE_CLOCK | CLOCK)?;
            self.get(control)?;
            self.set_register(reset, 1)?;
            self.host.wait_ms(1);
        }
        self.set_register(control, during | FORCE_CLOCK | CLOCK)?;
        self.get(control)?;
        Ok(())
    }

    fn reset(&mut self, part: Part, before: u32, during: u32, after: u32) -> Result<(), Error> {
        self.stop(part, before, during)?;
        let mut tries = 0;
        while self.get(part.wrapper + RESET)? & 1 != 0 {
            if tries == 50 {
                return Err(Error::NotReady);
            }
            tries += 1;
            self.set_register(part.wrapper + RESET, 0)?;
            self.host.wait_ms(1);
        }
        self.set_register(part.wrapper + CONTROL, after | CLOCK)?;
        self.get(part.wrapper + CONTROL)?;
        Ok(())
    }

    pub(crate) fn get(&mut self, address: u32) -> Result<u32, Error> {
        let mut word = [0; 4];
        self.transfer(address, Data::Read(&mut word))?;
        Ok(u32::from_le_bytes(word))
    }

    pub(crate) fn set_register(&mut self, address: u32, value: u32) -> Result<(), Error> {
        self.transfer(address, Data::Write(&value.to_le_bytes()))
    }

    /// Write to the chip's memory, then read it back to be sure.
    fn copy(&mut self, mut to: u32, mut data: &[u8]) -> Result<(), Error> {
        let mut back = [0; 1024];
        while !data.is_empty() {
            // Up to the next 1 KB border, so never across a window. Whole
            // blocks and what is left over are separate transfers.
            let mut length = data.len().min(1024 - to as usize % 1024);
            if length > BLOCK {
                length -= length % BLOCK;
            }
            let (piece, rest) = data.split_at(length);
            let back = &mut back[..length];
            self.transfer(to, Data::Write(piece))?;
            self.transfer(to, Data::Read(back))?;
            if back != piece {
                return Err(Error::Damaged);
            }
            to += length as u32;
            data = rest;
        }
        Ok(())
    }

    /// The chip's addresses are seen through a window of 32 KB.
    fn transfer(&mut self, address: u32, data: Data) -> Result<(), Error> {
        self.window(address)?;
        crate::sdio::transfer(&mut self.host, 1, address & 0x7fff | 0x8000, BLOCK, data)
    }

    pub(crate) fn window(&mut self, address: u32) -> Result<(), Error> {
        let window = address & !0x7fff;
        if window != self.window {
            self.window = !0;
            for i in 0..3 {
                write(&mut self.host, 1, WINDOW + i, (window >> (8 + 8 * i)) as u8)?;
            }
            self.window = window;
        }
        Ok(())
    }
}

/// Turn the settings text (name=value lines) into what the firmware reads:
/// lines that end with a zero, then the length and its complement.
pub fn settings(text: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut length = 0;
    let mut revision = false;
    let lines = text.split(|&c| c == b'\n').map(|line| line.trim_ascii());
    for line in lines.chain([&b"boardrev=0xff"[..]]) {
        let named = line.starts_with(b"boardrev=");
        if line.starts_with(b"#") || line.starts_with(b"RAW1") || !line.contains(&b'=') || named && revision {
            continue;
        }
        revision |= named;
        out.get_mut(length..length + line.len() + 1)?[..line.len()].copy_from_slice(line);
        length += line.len();
        out[length] = 0;
        length += 1;
    }
    let end = (length + 1).next_multiple_of(4);
    out.get_mut(length..end)?.fill(0);
    let words = end as u32 / 4;
    out.get_mut(end..end + 4)?.copy_from_slice(&(!words << 16 | words & 0xffff).to_le_bytes());
    Some(end + 4)
}
