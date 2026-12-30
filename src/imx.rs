//! i.MX8MQ basics shared by the phone's drivers: clocks, pins, GPIO, LED and I2C.

use crate::mmio::Regs;
use crate::rt::{call, delay_us, wait_us};

const IOMUXC: Regs = Regs(0x3033_0000);
const OCOTP: Regs = Regs(0x3035_0000);
pub const CCM: Regs = Regs(0x3038_0000);
pub const GPIO1: Regs = Regs(0x3020_0000);
pub const GPIO2: Regs = Regs(0x3021_0000);
pub const GPIO3: Regs = Regs(0x3022_0000);
pub const GPIO4: Regs = Regs(0x3023_0000);
pub const GPIO5: Regs = Regs(0x3024_0000);

/// Clock gates and roots, see clk-imx8mq.c in Linux.
pub fn gate_on(index: usize) {
    CCM.write(0x4000 + index * 16 + 4, 3);
}

pub fn gate_off(index: usize) {
    CCM.write(0x4000 + index * 16 + 8, 3);
}

pub fn clock_root(offset: usize, source: u32, pre: u32, post: u32) {
    CCM.write(offset, 1 << 28 | source << 24 | (pre - 1) << 16 | (post - 1));
}

/// Route a pin: `mux` and `pad` are the register offsets from the Linux
/// header imx8mq-pinfunc.h, `mode` the function, `conf` the electrical setup.
pub fn pin(mux: usize, pad: usize, mode: u32, conf: u32) {
    IOMUXC.write(mux, mode);
    IOMUXC.write(pad, conf);
}

/// Drive a GPIO pin.
pub fn gpio_out(bank: Regs, bit: u32, high: bool) {
    if high {
        bank.set(0, 1 << bit);
    } else {
        bank.clear(0, 1 << bit);
    }
    bank.set(4, 1 << bit); // direction: output
}

/// The phone's version, from its fuses: 4 is "Evergreen". The display program, which is the
/// first, has switched on their clock.
pub fn board_revision() -> u32 {
    OCOTP.read(0x640)
}

/// Status LED, used to show boot progress without a serial cable.
pub fn led_red(on: bool) {
    pin(0x1e8, 0x450, 5, 0x06);
    gpio_out(GPIO5, 3, on);
}
pub fn led_green(on: bool) {
    pin(0x1e4, 0x44c, 5, 0x06);
    gpio_out(GPIO5, 2, on);
}
pub fn led_blue(on: bool) {
    pin(0x05c, 0x2c4, 0, 0x06);
    gpio_out(GPIO1, 13, on);
}

/// The I2C buses, polled, about 195 kHz. Each needs its clock and a call of `init`.
pub struct I2c {
    base: usize,
    pins: [(usize, usize); 2],
}

/// Power chip (not touched by us) and clock chip.
pub const I2C1: I2c = I2c { base: 0x30a2_0000, pins: [(0x214, 0x47c), (0x218, 0x480)] };
/// Backlight and touchscreen. The display PD calls `init`.
pub const I2C3: I2c = I2c { base: 0x30a4_0000, pins: [(0x224, 0x48c), (0x228, 0x490)] };

/// Battery and charger.
pub const I2C4: I2c = I2c { base: 0x30a5_0000, pins: [(0x22c, 0x494), (0x230, 0x498)] };

const DIVIDER: usize = 0x4;
const CONTROL: usize = 0x8;
const STATUS: usize = 0xc;
const DATA: usize = 0x10;

const ENABLE: u8 = 0x80;
const MASTER: u8 = 0x20;
const TRANSMIT: u8 = 0x10;
const NO_ACK: u8 = 0x08;
const RESTART: u8 = 0x04;
const BUSY: u8 = 0x20;
const LOST: u8 = 0x10;
const DONE: u8 = 0x02;
const NACKED: u8 = 0x01;

#[derive(Debug)]
pub struct I2cError;
pub type I2cResult = Result<(), I2cError>;

/// Free the first bus from a chip that holds its data line, with the pins used as GPIO5_14 and 15.
/// They only ever pull a line low or let it go.
pub fn free_i2c1() -> bool {
    let bit = |data: bool| 1 << if data { 15 } else { 14 };
    for (data, (mux, pad)) in [false, true].into_iter().zip(I2C1.pins) {
        GPIO5.clear(4, bit(data)); // input
        GPIO5.clear(0, bit(data));
        pin(mux, pad, 0x15, 0x26);
    }
    let line = |data, high| {
        if high { GPIO5.clear(4, bit(data)) } else { GPIO5.set(4, bit(data)) }
        delay_us(5);
    };
    let free = crate::rtc::free_bus(line, || GPIO5.read(8) & bit(true) != 0);
    I2C1.init();
    free
}

impl I2c {
    fn get(&self, reg: usize) -> u8 {
        unsafe { ((self.base + reg) as *const u8).read_volatile() }
    }

    fn set(&self, reg: usize, value: u8) {
        unsafe { ((self.base + reg) as *mut u8).write_volatile(value) }
    }

    pub fn init(&self) {
        for (mux, pad) in self.pins {
            pin(mux, pad, 0x10, 0x26);
        }
        self.set(CONTROL, 0);
        self.set(DIVIDER, 0x2f); // 25 MHz / 128
        self.set(STATUS, 0);
        self.set(CONTROL, ENABLE);
        delay_us(100);
    }

    fn wait_done(&self) -> I2cResult {
        let done = wait_us(2000, || self.get(STATUS) & DONE != 0);
        let lost = self.get(STATUS) & LOST != 0;
        self.set(STATUS, 0);
        if done && !lost { Ok(()) } else { Err(I2cError) }
    }

    fn send(&self, byte: u8) -> I2cResult {
        self.set(STATUS, 0);
        self.set(DATA, byte);
        self.wait_done()?;
        if self.get(STATUS) & NACKED == 0 { Ok(()) } else { Err(I2cError) }
    }

    fn start(&self, addr: u8, reg: u8) -> I2cResult {
        if !wait_us(2000, || self.get(STATUS) & BUSY == 0) {
            return Err(I2cError);
        }
        self.set(STATUS, 0);
        self.set(CONTROL, ENABLE | MASTER);
        if !wait_us(2000, || self.get(STATUS) & BUSY != 0) {
            return Err(I2cError);
        }
        self.set(CONTROL, ENABLE | MASTER | TRANSMIT | NO_ACK);
        self.send(addr << 1)?;
        self.send(reg)
    }

    fn stop(&self) {
        self.set(CONTROL, ENABLE);
        wait_us(2000, || self.get(STATUS) & BUSY == 0);
    }

    /// Write to registers of a chip, from `reg` on.
    pub fn write(&self, addr: u8, reg: u8, bytes: &[u8]) -> I2cResult {
        let result = self.start(addr, reg).and_then(|_| bytes.iter().try_for_each(|byte| self.send(*byte)));
        self.stop();
        result
    }

    pub fn read(&self, addr: u8, reg: u8, buf: &mut [u8]) -> I2cResult {
        let result = self.start(addr, reg).and_then(|_| self.receive(addr, buf));
        self.stop();
        result
    }

    /// For the camera program, which has no bus of its own: the other side of `Bridge`. Only for these chips.
    pub fn serve(&self, chips: &[u8], [chip, bytes, what]: [usize; 3]) -> usize {
        let (chip, count) = (chip as u8, what & 7);
        let bytes = (bytes as u32).to_be_bytes();
        if !chips.contains(&chip) || !(2..=4).contains(&count) {
            return FAILED;
        }
        let bytes = &bytes[4 - count..];
        if what & READ == 0 {
            return self.write(chip, bytes[0], &bytes[1..]).map_or(FAILED, |_| 0);
        }
        let mut byte = [0];
        let done = self.start(chip, bytes[0]).and_then(|_| self.send(bytes[1])).and_then(|_| self.receive(chip, &mut byte));
        self.stop();
        done.map_or(FAILED, |_| byte[0] as usize)
    }

    fn receive(&self, addr: u8, buf: &mut [u8]) -> I2cResult {
        self.set(CONTROL, ENABLE | MASTER | TRANSMIT | NO_ACK | RESTART);
        self.send(addr << 1 | 1)?;
        let len = buf.len();
        // The last byte is not acknowledged; that must be set one byte early.
        self.set(CONTROL, ENABLE | MASTER | if len == 1 { NO_ACK } else { 0 });
        self.get(DATA); // starts receiving the first byte
        for (i, byte) in buf.iter_mut().enumerate() {
            self.wait_done()?;
            if i + 1 == len {
                self.set(CONTROL, ENABLE); // stop before reading, or another byte starts
            } else if i + 2 == len {
                self.set(CONTROL, ENABLE | MASTER | NO_ACK);
            }
            *byte = self.get(DATA);
        }
        Ok(())
    }
}

/// A chip on the bus of another program, which passes on what is for it. Its registers have numbers of two bytes.
pub struct Bridge {
    pub channel: usize,
    pub chip: u8,
}

/// In the first word of a call: it is for `I2c::serve`.
pub const FOR_CHIP: usize = 1 << 16;
const READ: usize = 1 << 3;
const FAILED: usize = usize::MAX;

impl Bridge {
    fn ask(&self, bytes: usize, what: usize) -> Option<usize> {
        call(self.channel, [FOR_CHIP | self.chip as usize, bytes, what]).filter(|&answer| answer != FAILED)
    }
    pub fn read1(&self, register: u16) -> Option<u8> {
        self.ask(register as usize, READ | 2).map(|byte| byte as u8)
    }
    pub fn write1(&self, register: u16, value: u8) -> I2cResult {
        self.ask((register as usize) << 8 | value as usize, 3).map(|_| ()).ok_or(I2cError)
    }
    pub fn write2(&self, register: u16, value: u16) -> I2cResult {
        self.ask((register as usize) << 16 | value as usize, 4).map(|_| ()).ok_or(I2cError)
    }
    /// For a chip without registers.
    pub fn write_bare(&self, value: u16) -> I2cResult {
        self.ask(value as usize, 2).map(|_| ()).ok_or(I2cError)
    }
}

/// The backlight chip, an LM36922 on I2C3.
pub const BACKLIGHT: u8 = 0x36;

/// Set the backlight chip up from any state, with a brightness from 1 to 255 (leds-lm3692x.c).
pub fn light_on(level: u8) -> I2cResult {
    // Errors that the chip has noticed go away when they are read, as in Linux twice.
    for _ in 0..2 {
        let _ = I2C3.read(BACKLIGHT, 0x1f, &mut [0]);
    }
    for (reg, value) in [
        (0x11, 0x00),
        (0x10, 0x01), // chip on, LEDs off
        (0x19, 0),
        (0x18, 0),
        (0x12, 0x81),
        (0x13, 0x6b), // 25 V limit
        (0x15, 0),
        (0x16, 0),
        (0x17, 0),
        (0x11, 0x11),
        (0x10, 0x07), // both LED strings on
        (0x19, level),
        (0x18, level >> 5),
    ] {
        I2C3.write(BACKLIGHT, reg, &[value])?;
    }
    Ok(())
}
