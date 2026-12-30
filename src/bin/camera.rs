//! Both cameras: their sensors, the lens of the rear one, and the receivers that write what the sensors send to memory. All
//! of it only has power while the GUI shows a camera. The sensors are on the buses of the touch and power programs, which
//! pass on what is for them.
//! Sources: hi846.c, dw9714.c, imx8mq-mipi-csi2.c and imx7-media-csi.c in Linux, s5k3l6xx.c in Purism's.
#![no_std]
#![no_main]

use core::arch::asm;
use l5os::camera::{shared, Eye, Side, State, Studio};
use l5os::imx::{clock_root, gate_off, gate_on, gpio_out, pin, Bridge, I2cResult, CCM, GPIO1, GPIO4, GPIO5};
use l5os::mmio::Regs;
use l5os::photo::{Light, Raw};
use l5os::rt::{delay_ms, delay_us, firmware_call, irq_ack, notify, wait_us};
use l5os::{log, pd, println};

const GUI: usize = 0;
const IRQS: [usize; 2] = [1, 2];
const FRONT: Bridge = Bridge { channel: 3, chip: 0x20 };
const REAR: Bridge = Bridge { channel: 4, chip: 0x2d };
const LENS: Bridge = Bridge { channel: 4, chip: 0x0c };

const RESETS: Regs = Regs(0x3039_0000);
const GPR: Regs = Regs(0x3034_0000);

/// Three places for what a sensor sees. Two belong to the receiver, one to us.
const PLACES: usize = 0x9500_0000;
const PLACE: usize = 0x40_0000;

/// Everything there is twice, for the front and the rear.
struct Parts {
    receiver: Regs,
    writer: Regs,
    settle: usize, // the register in GPR for the lines from the sensor
    resets: usize,
    clocks: usize,
    pixels: (u32, u32), // their clock, from system PLL 2 (1000 MHz), divided by both. Faster than the sensor sends them.
    gate: usize,
    domain: usize,
    reset: u32, // pin of GPIO 1
    width: usize,
    height: usize,
    deep: bool,
    red: (usize, usize),
    right: bool,
    /// How long the lines need to become calm before data, in periods of 15 ns.
    calm: u32,
}

const PARTS: [Parts; 2] = [
    Parts {
        receiver: Regs(0x30a7_0000),
        writer: Regs(0x30a9_0000),
        settle: 0x88,
        resets: 0x4c,
        clocks: 0xbd00,
        pixels: (5, 1), // 200 MHz
        gate: 101,
        domain: 8,
        reset: 25,
        width: 1632,
        height: 1224,
        deep: true,
        red: (0, 1),
        right: false,
        calm: 132 / 15 - 1,
    },
    Parts {
        receiver: Regs(0x30b6_0000),
        writer: Regs(0x30b8_0000),
        settle: 0xa4,
        resets: 0x50,
        clocks: 0xbe80,
        pixels: (1, 3), // 333 MHz: two lines of 1075 Mbit/s are 269 million pixels of 8 bits
        gate: 102,
        domain: 9,
        reset: 26,
        width: 2104,
        height: 1560,
        deep: false,
        red: (1, 0),
        right: true,
        calm: 119 / 15 - 1,
    },
];

// Registers of the writer ("CSI bridge").
const CONTROL1: usize = 0x00;
const CONTROL2: usize = 0x04;
const CONTROL3: usize = 0x08;
const COUNT: usize = 0x14;
const STATUS: usize = 0x18;
const TO: [usize; 2] = [0x28, 0x2c];
const STRIDE: usize = 0x30;
const SIZE: usize = 0x34;
const CONTROL18: usize = 0x48;

/// What this register has after a reset, as in Linux. It tells the bus that these are normal accesses to data. With zeros the first
/// pixels on their way to memory stop the whole phone.
const NORMAL: u32 = 0x2_d000;

const DONE: [u32; 2] = [1 << 19, 1 << 20];
const LOST: u32 = 1 << 24;
const BUS_ERROR: u32 = 1 << 7;
const PLACE_ERROR: u32 = 1 << 28;
const FIFO: u32 = 1 << 8;
const REFRESH: u32 = 1 << 14;
const MOVE: u32 = 1 << 12 | 1 << 7 | 2 << 4;
const RUN: u32 = 1 << 31;

/// A camera that is on.
struct Running {
    side: Side,
    studio: Studio,
    at: [usize; 2], // the places that the receiver has
    spare: usize,
    frames: u32,
    checked: u32, // how many there were a second ago
    lost: u32,
}

#[derive(Default)]
struct Camera(Option<Running>);

/// One of the sensors, for `Studio`.
struct Sensor(Side);

impl Eye for Sensor {
    fn most(&self) -> Light {
        Light { lines: if self.0 == Side::Front { 5000 } else { 6000 }, gain: 256 }
    }
    fn light(&mut self, Light { lines, gain }: Light) {
        // A picture takes at least so many lines, and some more than it collects light.
        let done = match self.0 {
            Side::Front => FRONT.write2(0x0006, (lines + 6).max(2526) as u16).and_then(|_| FRONT.write2(0x0074, lines as u16)).and_then(|_| FRONT.write1(0x0077, (gain - 16).min(240) as u8)),
            Side::Rear => REAR.write2(0x0340, (lines + 2).max(3300) as u16).and_then(|_| REAR.write2(0x0202, lines as u16)).and_then(|_| REAR.write2(0x0204, gain as u16 * 2)),
        };
        if done.is_err() {
            println!("camera: the sensor does not take its light");
        }
    }
    fn lens(&mut self, to: u32) -> bool {
        self.0 == Side::Rear && LENS.write_bare((to.min(1023) << 4) as u16).is_ok()
    }
}

fn domain(number: usize, on: bool) {
    if firmware_call([0xc200_0000, 3, number, on as usize]) != 0 {
        println!("camera: power domain {number} does not change");
    }
}

/// Power and a clock for the sensors. Only one leaves its reset.
fn power(side: Side) {
    const OUT: u32 = 0x83;
    for parts in &PARTS {
        gpio_out(GPIO1, parts.reset, false);
    }
    pin(0x08c, 0x2f4, 5, OUT);
    pin(0x090, 0x2f8, 5, OUT);
    pin(0x028, 0x290, 0, OUT);
    gpio_out(GPIO1, 0, true);
    clock_root(0xba80, 0, 1, 1); // 25 MHz on pin CLKO2
    pin(0x064, 0x2cc, 6, 0x1f);
    if side == Side::Front {
        pin(0x1ec, 0x454, 5, OUT);
        gpio_out(GPIO5, 4, true); // not shut down
    }
    delay_ms(5);
    let reset = PARTS[side as usize].reset;
    // Twice, as in Linux: that makes it more stable.
    for ms in [1, 10] {
        gpio_out(GPIO1, reset, false);
        delay_us(500);
        gpio_out(GPIO1, reset, true);
        delay_ms(ms);
    }
}

fn is_right(side: Side) -> bool {
    match side {
        Side::Front => (FRONT.read1(0x0f16), FRONT.read1(0x0f17)) == (Some(0x46), Some(0x08)),
        Side::Rear => (REAR.read1(0), REAR.read1(1)) == (Some(0x30), Some(0xc6)),
    }
}

fn send_settings(side: Side) -> I2cResult {
    match side {
        Side::Front => FRONT_SETTINGS.iter().try_for_each(|&(register, value)| FRONT.write2(register, value)),
        Side::Rear => {
            REAR_SETTINGS.iter().try_for_each(|&(register, value)| REAR.write2(register, value))?;
            REAR_BYTES.iter().try_for_each(|&(register, value)| REAR.write1(register, value))?;
            REAR.write2(0x0112, 0x0808)?; // 8 bits
            REAR.write1(0x0114, 1)?; // two lanes
            REAR.write2(0x030e, 0x56)
        }
    }
}

fn stream(side: Side, on: bool) -> I2cResult {
    match (side, on) {
        (Side::Front, _) => FRONT.write1(0x0a00, on as u8),
        (_, false) => REAR.write1(0x0100, 0),
        _ => REAR.write1(0x3c1e, 1).and_then(|_| REAR.write1(0x0100, 1)).and_then(|_| REAR.write1(0x3c1e, 0)),
    }
}

impl Parts {
    fn bytes(&self) -> usize {
        self.width * self.height * if self.deep { 2 } else { 1 }
    }

    /// The receiver, ready for the sensor to begin.
    fn listen(&self, at: [usize; 2]) {
        clock_root(self.clocks, 1, 1, 1); // 266 MHz
        clock_root(self.clocks + 0x80, 4, self.pixels.0, self.pixels.1);
        clock_root(self.clocks + 0x100, 3, 2, 6); // 66 MHz
        gate_on(self.gate);
        domain(self.domain, true);

        let writer = self.writer;
        writer.write(CONTROL18, NORMAL | 1 << 22 | if self.deep { 0x2b } else { 0x2a } << 25);
        writer.write(CONTROL1, 1 << 17 | 1 << 12 | 1 << 11 | 1 << 9 | FIFO | 1 << 1);
        writer.write(CONTROL2, 3 << 30);
        writer.write(CONTROL3, 1 << 15 | (self.deep as u32) << 3);
        writer.write(COUNT, (self.width * self.height / 4) as u32);
        writer.write(SIZE, (self.width << 16 | self.height) as u32);
        writer.write(STRIDE, 0);
        for (register, place) in TO.into_iter().zip(at) {
            writer.write(register, place as u32);
        }

        RESETS.set(self.resets, 7); // these end by themselves
        let receiver = self.receiver;
        receiver.write(0x100, 2 - 1); // lanes
        receiver.write(0x104, 0xf << 2 & 0xf); // and those that it has not
        receiver.write(0x110, 0x1ff); // no interrupts
        receiver.write(0x180, 1);
        receiver.write(0x188, 64);
        let rest = GPR.read(self.settle) & !0x3fff;
        GPR.write(self.settle, rest | 1 << 13 | 1 << 12 | 1 << 10 | 1 << 8 | self.calm << 2);
    }

    /// Now the pictures go to memory.
    fn receive(&self) {
        let writer = self.writer;
        self.refresh();
        delay_ms(2);
        writer.write(STATUS, writer.read(STATUS));
        writer.set(CONTROL1, DONE[0] | DONE[1] | LOST);
        writer.set(CONTROL3, MOVE);
        // Places change from the second picture on. Linux says so only after RUN; together the first one came sooner.
        writer.set(CONTROL18, RUN | 1 << 4 | 1 << 5 | 1 << 9 | 2 << 18);
    }

    fn refresh(&self) {
        let writer = self.writer;
        let rest = writer.read(CONTROL1) & !FIFO;
        writer.write(CONTROL1, rest);
        writer.write(CONTROL1, rest | 1 << 5);
        writer.write(CONTROL1, rest | FIFO);
        writer.set(CONTROL3, REFRESH);
    }

    fn stop(&self) {
        let writer = self.writer;
        // The sensor has just been told to stop after this picture. Not in the middle of it.
        writer.clear(CONTROL1, DONE[0] | DONE[1] | LOST);
        writer.write(STATUS, writer.read(STATUS));
        wait_us(200_000, || writer.read(STATUS) & (DONE[0] | DONE[1]) != 0);
        self.receiver.write(0x104, 0xf);
        delay_ms(1);
        writer.clear(CONTROL3, 1 << 12 | 1 << 7);
        writer.clear(CONTROL18, RUN);
    }

    fn off(&self) {
        GPR.clear(self.settle, 1 << 13);
        domain(self.domain, false);
        gate_off(self.gate);
        for clock in 0..3 {
            CCM.clear(self.clocks + clock * 0x80, 1 << 28);
        }
    }
}

/// The receiver does not use the cache: what the processor remembers of this memory is old.
fn forget(place: usize, bytes: usize) {
    unsafe {
        for line in (place..place + bytes).step_by(64) {
            asm!("dc civac, {}", in(reg) line);
        }
        asm!("dsb sy");
    }
}

impl Camera {
    fn start(&mut self, side: Side) -> Result<(), State> {
        const SWITCH: u32 = 1 << 1; // the user's, for cameras and microphone
        if !cfg!(feature = "emulated") && GPIO4.read(8) & SWITCH == 0 {
            return Err(State::SwitchedOff);
        }
        shared().set_state(State::Starting);
        power(side);
        let places: [usize; 3] = core::array::from_fn(|i| PLACES + i * PLACE);
        let parts = &PARTS[side as usize];
        places.iter().for_each(|&place| forget(place, parts.bytes()));
        if !is_right(side) || send_settings(side).is_err() {
            sensors_off();
            return Err(State::NoAnswer);
        }
        let studio = Studio::new(&mut Sensor(side));
        parts.listen([places[0], places[1]]);
        let begun = stream(side, true);
        parts.receive();
        println!("camera: {side:?} is on{}", if begun.is_err() { ", but does not begin" } else { "" });
        self.0 = Some(Running { side, studio, at: [places[0], places[1]], spare: places[2], frames: 0, checked: 0, lost: 0 });
        Ok(())
    }

    fn stop(&mut self) {
        let Some(running) = self.0.take() else { return };
        let parts = &PARTS[running.side as usize];
        let _ = stream(running.side, false);
        parts.stop();
        parts.off();
        sensors_off();
        println!("camera: off after {} pictures, {} times too late", running.frames, running.lost);
    }

    /// The GUI wants something else, or a second has passed.
    fn look(&mut self) {
        let wanted = shared().wanted();
        let now = self.0.as_ref().map(|running| running.side);
        if now != wanted {
            self.stop();
            let state = match wanted.map(|side| self.start(side)) {
                None => State::Off,
                Some(Ok(())) => State::Starting,
                Some(Err(state)) => state,
            };
            if shared().state() != state {
                println!("camera: {state:?}");
                shared().set_state(state);
                notify(GUI);
            }
            return;
        }
        let Some(running) = &mut self.0 else { return };
        if running.frames == running.checked {
            let parts = &PARTS[running.side as usize];
            let read = |offset| parts.receiver.read(offset);
            println!("camera: no pictures: writer {:#x}, receiver {:#x} {:#x}, lines {:#x} {:#x}", parts.writer.read(STATUS), read(0x10c), read(0x108), read(0x118), read(0x11c));
            shared().set_state(State::NoPicture);
            notify(GUI);
        }
        running.checked = running.frames;
    }

    /// The receiver has written a picture.
    fn picture(&mut self, side: usize) {
        // First: a receiver that is off has no clock, and reading from it stops the whole phone.
        let Some(running) = self.0.as_mut().filter(|running| running.side as usize == side) else { return };
        let parts = &PARTS[side];
        let status = parts.writer.read(STATUS);
        parts.writer.write(STATUS, status);
        if status & (LOST | BUS_ERROR | PLACE_ERROR) != 0 {
            running.lost += 1;
            if running.lost <= 3 {
                println!("camera: too late, {status:#x}");
            }
            parts.writer.clear(CONTROL18, RUN);
            parts.refresh();
            parts.writer.set(CONTROL18, RUN);
        }
        // Both: we were too slow, and it is not clear which one it writes now. The next one comes soon.
        let which = match DONE.map(|bit| status & bit != 0) {
            [true, false] => 0,
            [false, true] => 1,
            _ => return,
        };
        let place = core::mem::replace(&mut running.at[which], running.spare);
        parts.writer.write(TO[which], running.at[which] as u32);
        running.spare = place;
        running.frames += 1;
        if running.frames == 1 {
            println!("camera: the first picture");
        }
        forget(place, parts.bytes());
        let data = unsafe { core::slice::from_raw_parts(place as *const u8, parts.bytes()) };
        let raw = Raw { data, width: parts.width, height: parts.height, deep: parts.deep, red: parts.red, right: parts.right };
        running.studio.frame(&raw, running.side, &mut Sensor(running.side));
        parts.writer.write(STATUS, DONE[0] | DONE[1]); // those that came meanwhile, or the next one would not be clear
        notify(GUI);
    }
}

fn sensors_off() {
    for parts in &PARTS {
        gpio_out(GPIO1, parts.reset, false);
    }
    gpio_out(GPIO5, 4, false);
    CCM.clear(0xba80, 1 << 28);
    gpio_out(GPIO1, 0, false);
}

fn init() -> Camera {
    let mut camera = Camera::default();
    if cfg!(feature = "emulated") {
        // The test looks at what each of them got.
        for side in [Side::Rear, Side::Front] {
            camera.stop();
            if let Err(state) = camera.start(side) {
                println!("camera: {side:?} {state:?}");
            }
        }
        shared().want(Some(Side::Front));
    }
    camera
}

fn notified(camera: &mut Camera, ch: usize) {
    if ch == log::CHANNEL {
        return;
    }
    match IRQS.iter().position(|&irq| irq == ch) {
        Some(side) => {
            camera.picture(side);
            irq_ack(ch);
        }
        None => camera.look(),
    }
}

pd!(init, notified);

/// Register and value, for 1632 x 1224 pixels of 10 bits: four of the sensor's pixels together are one.
static FRONT_SETTINGS: [(u16, u16); 253] = [
    (0x0a00, 0x0000), (0x2000, 0x100a), (0x2002, 0x00ff), (0x2004, 0x0007), (0x2006, 0x3fff), (0x2008, 0x3fff), (0x200a, 0xc216), (0x200c, 0x1292),
    (0x200e, 0xc01a), (0x2010, 0x403d), (0x2012, 0x000e), (0x2014, 0x403e), (0x2016, 0x0b80), (0x2018, 0x403f), (0x201a, 0x82ae), (0x201c, 0x1292),
    (0x201e, 0xc00c), (0x2020, 0x4130), (0x2022, 0x43e2), (0x2024, 0x0180), (0x2026, 0x4130), (0x2028, 0x7400), (0x202a, 0x5000), (0x202c, 0x0253),
    (0x202e, 0x0ad1), (0x2030, 0x2360), (0x2032, 0x0009), (0x2034, 0x5020), (0x2036, 0x000b), (0x2038, 0x0002), (0x203a, 0x0044), (0x203c, 0x0016),
    (0x203e, 0x1792), (0x2040, 0x7002), (0x2042, 0x154f), (0x2044, 0x00d5), (0x2046, 0x000b), (0x2048, 0x0019), (0x204a, 0x1698), (0x204c, 0x000e),
    (0x204e, 0x099a), (0x2050, 0x0058), (0x2052, 0x7000), (0x2054, 0x1799), (0x2056, 0x0310), (0x2058, 0x03c3), (0x205a, 0x004c), (0x205c, 0x064a),
    (0x205e, 0x0001), (0x2060, 0x0007), (0x2062, 0x0bc7), (0x2064, 0x0055), (0x2066, 0x7000), (0x2068, 0x1550), (0x206a, 0x158a), (0x206c, 0x0004),
    (0x206e, 0x1488), (0x2070, 0x7010), (0x2072, 0x1508), (0x2074, 0x0004), (0x2076, 0x0016), (0x2078, 0x03d5), (0x207a, 0x0055), (0x207c, 0x08ca),
    (0x207e, 0x2019), (0x2080, 0x0007), (0x2082, 0x7057), (0x2084, 0x0fc7), (0x2086, 0x5041), (0x2088, 0x12c8), (0x208a, 0x5060), (0x208c, 0x5080),
    (0x208e, 0x2084), (0x2090, 0x12c8), (0x2092, 0x7800), (0x2094, 0x0802), (0x2096, 0x040f), (0x2098, 0x1007), (0x209a, 0x0803), (0x209c, 0x080b),
    (0x209e, 0x3803), (0x20a0, 0x0807), (0x20a2, 0x0404), (0x20a4, 0x0400), (0x20a6, 0xffff), (0x20a8, 0xf0b2), (0x20aa, 0xffef), (0x20ac, 0x0a84),
    (0x20ae, 0x1292), (0x20b0, 0xc02e), (0x20b2, 0x4130), (0x23fe, 0xc056), (0x3232, 0xfc0c), (0x3236, 0xfc22), (0x3248, 0xfca8), (0x326a, 0x8302),
    (0x326c, 0x830a), (0x326e, 0x0000), (0x32ca, 0xfc28), (0x32cc, 0xc3bc), (0x32ce, 0xc34c), (0x32d0, 0xc35a), (0x32d2, 0xc368), (0x32d4, 0xc376),
    (0x32d6, 0xc3c2), (0x32d8, 0xc3e6), (0x32da, 0x0003), (0x32dc, 0x0003), (0x32de, 0x00c7), (0x32e0, 0x0031), (0x32e2, 0x0031), (0x32e4, 0x0031),
    (0x32e6, 0xfc28), (0x32e8, 0xc3bc), (0x32ea, 0xc384), (0x32ec, 0xc392), (0x32ee, 0xc3a0), (0x32f0, 0xc3ae), (0x32f2, 0xc3c4), (0x32f4, 0xc3e6),
    (0x32f6, 0x0003), (0x32f8, 0x0003), (0x32fa, 0x00c7), (0x32fc, 0x0031), (0x32fe, 0x0031), (0x3300, 0x0031), (0x3302, 0x82ca), (0x3304, 0xc164),
    (0x3306, 0x82e6), (0x3308, 0xc19c), (0x330a, 0x001f), (0x330c, 0x001a), (0x330e, 0x0034), (0x3310, 0x0000), (0x3312, 0x0000), (0x3314, 0xfc94),
    (0x3316, 0xc3d8), (0x0a00, 0x0000), (0x0e04, 0x0012), (0x002e, 0x1111), (0x0032, 0x1111), (0x0022, 0x0008), (0x0026, 0x0040), (0x0028, 0x0017),
    (0x002c, 0x09cf), (0x005c, 0x2101), (0x0006, 0x09de), (0x0008, 0x0ed8), (0x000e, 0x0100), (0x000c, 0x0022), (0x0a22, 0x0000), (0x0a24, 0x0000),
    (0x0804, 0x0000), (0x0a12, 0x0cc0), (0x0a14, 0x0990), (0x0074, 0x09d8), (0x0077, 0x0000), (0x0046, 0x0000), (0x051e, 0x0000), (0x0200, 0x0400),
    (0x0a1a, 0x0c00), (0x0a0c, 0x0010), (0x0a1e, 0x0ccf), (0x0402, 0x0110), (0x0404, 0x00f4), (0x0408, 0x0000), (0x0410, 0x008d), (0x0412, 0x011a),
    (0x0414, 0x864c), (0x021c, 0x0003), (0x021e, 0x0235), (0x0c00, 0x9150), (0x0c06, 0x0021), (0x0c10, 0x0040), (0x0c12, 0x0040), (0x0c14, 0x0040),
    (0x0c16, 0x0040), (0x0a02, 0x0100), (0x0a04, 0x014a), (0x0418, 0x0000), (0x012a, 0x03b4), (0x0120, 0x0046), (0x0122, 0x0376), (0x0b02, 0xe04d),
    (0x0b10, 0x6821), (0x0b12, 0x0120), (0x0b14, 0x0001), (0x2008, 0x38fd), (0x326e, 0x0000), (0x0900, 0x0320), (0x0902, 0xc31a), (0x0914, 0xc109),
    (0x0916, 0x061a), (0x0918, 0x0306), (0x091a, 0x0b09), (0x091c, 0x0c07), (0x091e, 0x0a00), (0x090c, 0x042a), (0x090e, 0x006b), (0x0954, 0x0089),
    (0x0956, 0x0000), (0x0958, 0xca00), (0x095a, 0x9240), (0x0f08, 0x2f04), (0x0f30, 0x001f), (0x0f36, 0x001f), (0x0f04, 0x3a00), (0x0f32, 0x025a),
    (0x0f38, 0x025a), (0x0f2a, 0x0024), (0x006a, 0x0100), (0x004c, 0x0100), (0x0a00, 0x0000), (0x002e, 0x3311), (0x0032, 0x3311), (0x0026, 0x0040),
    (0x002c, 0x09cf), (0x005c, 0x4202), (0x0006, 0x09de), (0x0008, 0x0ed8), (0x000c, 0x0122), (0x0a22, 0x0100), (0x0a24, 0x0000), (0x0804, 0x0000),
    (0x0a12, 0x0660), (0x0a14, 0x04c8), (0x0074, 0x09d8), (0x021c, 0x0003), (0x021e, 0x0235), (0x0a04, 0x016a), (0x0418, 0x0000), (0x0b02, 0xe04d),
    (0x0b10, 0x6c21), (0x0b12, 0x0120), (0x0b14, 0x0005), (0x2008, 0x38fd), (0x326e, 0x0000), (0x0900, 0x0300), (0x0902, 0x4319), (0x0914, 0xc109),
    (0x0916, 0x061a), (0x0918, 0x0407), (0x091a, 0x0a0b), (0x091c, 0x0e08), (0x091e, 0x0a00), (0x090c, 0x0427), (0x090e, 0x0069), (0x0954, 0x0089),
    (0x0956, 0x0000), (0x0958, 0xca80), (0x095a, 0x9240), (0x0f2a, 0x4124), (0x004c, 0x0100),
];

/// The same for 2104 x 1560 pixels of 8 bits.
static REAR_SETTINGS: [(u16, u16); 47] = [
    (0x0342, 0x1320), (0x034c, 0x0838), (0x034e, 0x0618), (0x0346, 0x0008), (0x034a, 0x0c37), (0x0344, 0x0008), (0x0348, 0x1077), (0x3090, 0x8000), (0x314a, 0x5f02),
    (0x32b2, 0x0003), (0x32b4, 0x0003), (0x32b6, 0x0003), (0x32b8, 0x0003), (0x3238, 0x000b), (0x380c, 0x0049), (0x0136, 0x1900), (0x0300, 0x0005),
    (0x0304, 0x0004), (0x0306, 0x0060), (0x030c, 0x0004), (0x3002, 0x0e00), (0x3006, 0x1000), (0x300a, 0x0c00), (0x3018, 0xc500), (0x3024, 0x0016),
    (0x306a, 0x2f4c), (0x3070, 0x3d00), (0x3072, 0x0013), (0x3074, 0x0977), (0x3076, 0x9411), (0x307a, 0x0d20), (0x3084, 0x1314), (0x309c, 0x0640),
    (0x309e, 0x002d), (0x3266, 0x0001), (0x3452, 0x0000), (0x345a, 0x0000), (0x345c, 0x0000), (0x345e, 0x0000), (0x3460, 0x0000), (0x38da, 0x000a),
    (0x38dc, 0x000b), (0x38d6, 0x000a), (0x3932, 0x1000), (0x393e, 0x4000), (0x3c36, 0x2800), (0x3c38, 0x0028),
];
static REAR_BYTES: [(u16, u8); 5] = [
    (0x0900, 0x01), (0x0901, 0x22), (0x0387, 0x03), (0x38a1, 0x7e), (0x3403, 0x47),
];
