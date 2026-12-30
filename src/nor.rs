//! The phone's small flash chip (2 MB, SPI) that holds the Wi-Fi firmware. The
//! USB-C controller starts from its first part, so nothing here may be damaged:
//! this driver knows only one command, read. Sources: spi-imx.c, imx8mq-librem5.dtsi in Linux.

use crate::imx::{clock_root, gate_on, gpio_out, pin, GPIO5};
use crate::mmio::Regs;
use crate::rt::wait_us;
use crate::squash::{Error, Flash};

const SPI: Regs = Regs(0x3082_0000);
const RECEIVE: usize = 0x00;
const SEND: usize = 0x04;
const CONTROL: usize = 0x08;
const STATUS: usize = 0x18;
/// On, master, 25 MHz / 13 / 2: the chip is wired for up to 1 MHz.
const MODE: u32 = 1 | 1 << 4 | 12 << 12 | 1 << 8;
const READ: u32 = 0x03;
/// Where Linux's "firmware" partition starts; it reaches to the end.
const START: u32 = 0x3_0000;
const END: u32 = 0x20_0000;

pub struct Nor;

impl Nor {
    pub fn new() -> Nor {
        gate_on(7);
        clock_root(0xb280, 0, 1, 1); // the 25 MHz crystal
        for i in 0..3 {
            pin(0x1f4 + i * 4, 0x45c + i * 4, 0, 0x83); // clock, to the chip, from it
        }
        select(false);
        pin(0x200, 0x468, 5, 0x19);
        SPI.write(CONTROL, 0); // reset
        SPI.write(CONTROL, MODE);
        SPI.write(0x0c, 0); // clock is low when idle, data counts when it rises
        SPI.write(0x10, 0); // no interrupts
        SPI.write(0x14, 0); // no DMA
        SPI.write(0x1c, 0);
        Nor
    }
}

/// Let go of the wires: the USB-C chip reads its firmware over the same ones when it starts, and cannot
/// while we hold them. The phone's first stage leaves them held too. Clock, both data wires, select.
pub fn release() {
    GPIO5.clear(4, 0xf << 6); // inputs
    for i in 0..4 {
        pin(0x1f4 + i * 4, 0x45c + i * 4, 5, 0x82);
    }
}

impl Drop for Nor {
    fn drop(&mut self) {
        release();
    }
}

fn select(on: bool) {
    gpio_out(GPIO5, 9, !on);
}

/// Send words and receive as many. The queues hold 64.
fn exchange(words: &mut [u32]) -> Result<(), Error> {
    SPI.write(CONTROL, MODE | (words.len() as u32 * 32 - 1) << 20);
    words.iter().for_each(|&word| SPI.write(SEND, word));
    SPI.set(CONTROL, 1 << 2); // go
    for word in words {
        if !wait_us(100_000, || SPI.read(STATUS) & 1 << 3 != 0) {
            return Err(Error::Io);
        }
        *word = SPI.read(RECEIVE);
    }
    Ok(())
}

impl Flash for Nor {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> Result<(), Error> {
        let at = START + at;
        if at as usize + buf.len() > END as usize {
            return Err(Error::Damaged);
        }
        select(true);
        let mut result = exchange(&mut [READ << 24 | at]);
        for part in buf.chunks_mut(128) {
            let mut words = [0; 32];
            let words = &mut words[..part.len().div_ceil(4)];
            result = result.and_then(|_| exchange(words));
            for (bytes, word) in part.chunks_mut(4).zip(words) {
                bytes.copy_from_slice(&word.to_be_bytes()[..bytes.len()]);
            }
        }
        select(false);
        result
    }
}
