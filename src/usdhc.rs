//! The phone's SD controllers. The main storage is on USDHC1, the Wi-Fi card on
//! USDHC2. Everything is polled, and data goes through the processor.
//! Source: U-Boot's fsl_esdhc_imx.c.

use crate::imx::{clock_root, gate_on, pin};
use crate::mmio::Regs;
use crate::rt::{ticks, delay_ms, wait_us};
use crate::sdio::{Data, Error, Host, Reply};

const DATA: usize = 0x20;
const PRESENT: usize = 0x24;
const CLOCK: usize = 0x2c;
const EVENTS: usize = 0x30;
const OPTIONS: usize = 0x48;
const VENDOR: usize = 0xc0;
const CLOCK_ON: u32 = 1 << 14;

#[derive(Clone, Copy)]
pub struct Usdhc(Regs);

impl Usdhc {
    /// The controller of the main storage, with its clock and pins.
    pub fn main_storage() -> Result<Usdhc, Error> {
        // Both controllers lose data if their bus clock is not in step with IPG (NXP's erratum ERR011232), and after
        // a suspend two dividers of the same PLL may not be. So it uses the one that AHB and IPG have: 133 MHz.
        clock_root(0x8900, 4, 1, 1);
        gate_on(81);
        clock_root(0xac00, 1, 1, 8); // 50 MHz
        pin(0x0a0, 0x308, 0, 0x83); // clock
        for line in 0..5 {
            pin(0x0a4 + line * 4, 0x30c + line * 4, 0, 0xc3); // command, data 0 to 3
        }
        // QEMU can only put a chip on the third controller, which is the same kind.
        Usdhc::start(if cfg!(feature = "emulated") { 0x30b6_0000 } else { 0x30b4_0000 }, true)
    }

    /// Reset the controller; bus clock 390 kHz, one data line.
    /// `low`: the lines use 1.8 V instead of 3.3 V.
    pub fn start(address: usize, low: bool) -> Result<Usdhc, Error> {
        let usdhc = Usdhc(Regs(address));
        let regs = usdhc.0;
        regs.set(CLOCK, 1 << 24 | 1 << 28);
        if !wait_us(100_000, || regs.read(CLOCK) & (1 << 24 | 1 << 28) == 0) {
            return Err(Error::NotReady);
        }
        regs.write(0xc4, 0); // no boot mode
        regs.write(OPTIONS, 0);
        regs.write(0x68, 0); // no tuning
        regs.write(0x60, 0); // no delay line
        regs.write(VENDOR, 0x2000_7809 | (low as u32) << 1); // the default, clocks on
        usdhc.set_clock(4 << 8 | 15 << 4); // 50 MHz / 8 / 16
        regs.write(0x28, 0x20); // little endian
        regs.write(0x34, 0x007f_0003); // note: command and data done, errors
        regs.write(0x38, 0); // but no interrupts
        regs.set(VENDOR, 1 << 8); // the clock runs all the time, as in Linux
        delay_ms(2);
        Ok(usdhc)
    }

    pub fn stop(address: usize) {
        Regs(address).clear(VENDOR, CLOCK_ON | 1 << 8);
    }

    fn set_clock(self, divider: u32) {
        let regs = self.0;
        regs.clear(VENDOR, CLOCK_ON);
        let rest = regs.read(CLOCK) & !0xf_fff0;
        regs.write(CLOCK, rest | 14 << 16 | divider | 7); // and the longest timeout
        wait_us(1000, || regs.read(PRESENT) & 1 << 3 != 0); // stable
        regs.set(VENDOR, CLOCK_ON);
    }

    /// After an error: get the command and data lines ready again.
    fn recover(self) {
        let regs = self.0;
        regs.set(CLOCK, 3 << 25);
        wait_us(100_000, || regs.read(CLOCK) & 3 << 25 == 0);
    }

    /// Send a command. `data` is set if data follows or comes back.
    fn send(self, index: u32, arg: u32, reply: Reply, data: bool) -> Result<u32, Error> {
        let regs = self.0;
        if !wait_us(100_000, || regs.read(PRESENT) & 3 == 0) {
            return Err(Error::NotReady);
        }
        let kind = match reply {
            Reply::None => 0,
            Reply::Long => 1 << 16 | 1 << 19,
            Reply::Unchecked => 2 << 16,
            Reply::Checked => 2 << 16 | 1 << 19 | 1 << 20, // checksum and number
            Reply::Busy => 3 << 16 | 1 << 19 | 1 << 20,
        };
        regs.write(EVENTS, !0);
        regs.write(0x08, arg);
        regs.write(0x0c, index << 24 | kind | (data as u32) << 21);
        let done = wait_us(100_000, || regs.read(EVENTS) & 0x000f_0001 != 0);
        let events = regs.read(EVENTS);
        if !done || events & 0x000f_0000 != 0 {
            self.recover();
            return Err(if !done || events & 1 << 16 != 0 { Error::NoAnswer } else { Error::Damaged });
        }
        // While the card is busy it holds data line 0 low.
        if reply == Reply::Busy && !wait_us(500_000, || regs.read(PRESENT) & 1 << 24 != 0) {
            return Err(Error::NotReady);
        }
        Ok(regs.read(0x10))
    }

    /// Move the data of the current command, word by word.
    fn move_data(self, block: usize, data: Data) -> Result<(), Error> {
        let regs = self.0;
        let ready = |bit: u32| match wait_us(500_000, || {
            regs.read(PRESENT) & bit != 0 || regs.read(EVENTS) & 0x0070_0000 != 0
        }) {
            true if regs.read(EVENTS) & 0x0070_0000 == 0 => Ok(()),
            true => Err(Error::Damaged),
            false => Err(Error::NotReady),
        };
        match data {
            Data::Read(bytes) => {
                for part in bytes.chunks_mut(block) {
                    ready(1 << 11)?;
                    for i in 0..block / 4 {
                        let word = regs.read(DATA).to_le_bytes();
                        if let Some(to) = part.get_mut(i * 4..) {
                            let length = to.len().min(4);
                            to[..length].copy_from_slice(&word[..length]);
                        }
                    }
                }
            }
            Data::Write(bytes) => {
                for part in bytes.chunks(block) {
                    ready(1 << 10)?;
                    for i in 0..block / 4 {
                        let from = part.get(i * 4..).unwrap_or(&[]);
                        let mut word = [0; 4];
                        let length = from.len().min(4);
                        word[..length].copy_from_slice(&from[..length]);
                        regs.write(DATA, u32::from_le_bytes(word));
                    }
                }
            }
        }
        let done = wait_us(2_000_000, || regs.read(EVENTS) & 0x0070_0002 != 0);
        match regs.read(EVENTS) & 0x0070_0000 {
            0 if done => Ok(()),
            0 => Err(Error::NotReady),
            _ => Err(Error::Damaged),
        }
    }
}

impl Host for Usdhc {
    fn command(&mut self, index: u32, arg: u32, reply: Reply) -> Result<u32, Error> {
        self.send(index, arg, reply, false)
    }

    fn data(&mut self, index: u32, arg: u32, block: usize, data: Data) -> Result<u32, Error> {
        let (length, reading) = match &data {
            Data::Read(bytes) => (bytes.len(), 1 << 4),
            Data::Write(bytes) => (bytes.len(), 0),
        };
        let regs = self.0;
        let blocks = length.div_ceil(block) as u32;
        let words = block as u32 / 4;
        regs.write(0x04, blocks << 16 | block as u32);
        regs.write(0x44, words << 16 | words); // a block at a time
        regs.write(OPTIONS, reading | if blocks > 1 { 1 << 5 | 1 << 1 } else { 0 });
        let reply = self.send(index, arg, Reply::Checked, true).and_then(|reply| {
            self.move_data(block, data).inspect_err(|_| self.recover())?;
            Ok(reply)
        });
        regs.write(OPTIONS, 0);
        reply
    }

    fn fast(&mut self) {
        self.set_clock(1 << 4); // 50 MHz / 2
        self.0.write(0x28, 0x22); // four data lines
    }

    fn ticks(&mut self) -> u64 {
        ticks()
    }
    fn wait_ms(&mut self, ms: u32) {
        delay_ms(ms as u64);
    }
}
