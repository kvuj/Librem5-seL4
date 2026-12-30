//! Carries the sound between the sound chip and the modem, both of which give the clock, and rings. It must never be
//! late: the devices have room for 1.3 ms. Asked by the modem program, which sets up the chip, see src/sound.rs.
//! Sources: fsl_sai.c, imx8mq.dtsi, clk-frac-pll.c, pwm-imx27.c.
#![no_std]
#![no_main]

use l5os::imx::{clock_root, gate_off, gate_on, gpio_out, pin, GPIO1};
use l5os::mmio::Regs;
use l5os::rt::{delay_us, irq_ack, wait_us};
use l5os::sound::{bell, both, Pipe, OFF, RATE, RING, SHAKE};
use l5os::{pd, println};

const ANATOP: Regs = Regs(0x3036_0000);
const PINS: Regs = Regs(0x3033_0000);
const PWM: Regs = Regs(0x3066_0000);
/// The serial sound ports of the chip (2) and the modem (6), with their clock and gate.
const CHIP: Port = Port(Regs(0x308b_0000));
const MODEM: Port = Port(Regs(0x3003_0000));
const CHIP_IRQ: usize = 1; // channels
const MODEM_IRQ: usize = 2;

const ON: u32 = 1 << 31;
const RESET: u32 = 1 << 24 | 1 << 25; // logic and the waiting words
const LATE: u32 = 1 << 18;
const HALF: usize = 32; // frames, half of what a port has room for

#[derive(Clone, Copy)]
struct Port(Regs);

// Registers of the way out, and 0x80 further those of the way in.
const CONTROL: usize = 0x08;
const DATA: usize = 0x20;
const PLACE: usize = 0x40;
const IN: usize = 0x80;

impl Port {
    /// `leader` is the way whose clock pins are used. The modem's frames begin with the other level.
    fn start(self, leader: usize, level: u32) {
        let port = self.0;
        self.stop();
        for way in [0, IN] {
            port.write(way + 0x0c, HALF as u32 * 2 - 1); // an interrupt when it is half full
            port.write(way + 0x10, 1 << 25 | if way == leader { 0 } else { 1 << 30 });
            port.write(way + 0x14, 1 << 16);
            port.write(way + 0x18, 1 << 28 | 1 << 16 | 15 << 8 | 1 << 4 | 1 << 3 | level << 1 | if way == IN { 0 } else { 1 << 5 });
            port.write(way + 0x1c, 15 << 24 | 15 << 16 | 15 << 8);
            port.write(way + 0x60, !3);
        }
        self.silence();
        port.write(IN + CONTROL, ON | 1 << 8);
        port.write(CONTROL, ON);
    }

    fn stop(self) {
        for way in [0, IN] {
            self.0.write(way + CONTROL, 0);
        }
        delay_us(50);
        for way in [0, IN] {
            self.0.write(way + CONTROL, RESET);
            self.0.write(way + CONTROL, 0);
        }
    }

    fn silence(self) {
        for _ in 0..HALF * 2 {
            self.0.write(DATA, 0);
        }
    }

    /// How many frames have arrived.
    fn waiting(self) -> usize {
        let place = self.0.read(IN + PLACE);
        ((place >> 16).wrapping_sub(place) & 0xff) as usize / 2
    }

    /// Take what has arrived and give as much, since both ways have the same clock. True if we were too late.
    fn turn(self, mut take: impl FnMut(u32), mut give: impl FnMut() -> u32) -> bool {
        let port = self.0;
        let late = (port.read(CONTROL) | port.read(IN + CONTROL)) & LATE != 0;
        if late {
            // Both start again.
            port.write(CONTROL, 0);
            port.write(IN + CONTROL, 0);
            delay_us(30);
            port.write(CONTROL, 1 << 25 | LATE);
            port.write(IN + CONTROL, 1 << 25 | LATE);
            self.silence();
            port.write(IN + CONTROL, ON | 1 << 8);
            port.write(CONTROL, ON);
            return true;
        }
        for _ in 0..self.waiting() {
            let left = port.read(IN + DATA) & 0xffff;
            take(left | port.read(IN + DATA) << 16);
            let frame = give();
            port.write(DATA, frame & 0xffff);
            port.write(DATA, frame >> 16);
        }
        false
    }
}

struct Sound {
    mode: usize,
    to_modem: Pipe,
    to_chip: Pipe,
    numbers: [usize; 2], // frames of the chip and the modem
    late: usize,
}

/// The clock for sound: 786.432 MHz, of which the ports and the chip get 24.576. As in display.rs.
fn clock(on: bool) -> bool {
    const BYPASS: u32 = 1 << 14;
    const NEWDIV: u32 = 1 << 12;
    const SETUP: u32 = 1 << 21 | 1 << 15 | 4 << 5;
    if !on {
        [52, 56].into_iter().for_each(gate_off);
        ANATOP.write(0, SETUP | BYPASS | 1 << 19);
        return true;
    }
    ANATOP.set(0, BYPASS);
    ANATOP.write(4, (((6_432_000u64 << 24) / 20_000_000) as u32) << 7 | 38);
    ANATOP.write(0, SETUP | BYPASS | NEWDIV);
    ANATOP.clear(0, BYPASS);
    let good = wait_us(20_000, || ANATOP.read(0) >> 31 != 0) || cfg!(feature = "emulated");
    ANATOP.clear(0, NEWDIV);
    clock_root(0xa600, 1, 4, 8);
    clock_root(0xa800, 1, 4, 8);
    [52, 56].into_iter().for_each(gate_on);
    good
}

fn init() -> Sound {
    Sound { mode: OFF, to_modem: Pipe::NEW, to_chip: Pipe::NEW, numbers: [0; 2], late: 0 }
}

/// 0 if it works.
fn called(s: &mut Sound, [what, on, _]: [usize; 3]) -> usize {
    if what == SHAKE {
        shake(on != 0);
        return 0;
    }
    if what == s.mode {
        return 0;
    }
    if s.mode != OFF {
        CHIP.stop();
        MODEM.stop();
        // Whether it worked, for the log: no sound from one side shows here.
        println!("sound: {} ms of the chip, loudest {}, {} ms of the modem, loudest {}, {} moments changed, {} times late",
            s.numbers[0] * 1000 / RATE, s.to_modem.loudest, s.numbers[1] * 1000 / RATE, s.to_chip.loudest, s.to_modem.changed + s.to_chip.changed, s.late);
    }
    let before = s.mode;
    *s = Sound { mode: what, ..init() };
    if what == OFF {
        clock(false);
        println!("sound: off");
        return 0;
    }
    if before == OFF {
        gpio_out(GPIO1, 4, true); // power of the chip. It stays on, as in Linux
        pin(0x038, 0x2a0, 0, 0x87);
        for (mux, pad) in [(0x1b8, 0x420), (0x1bc, 0x424), (0x1c0, 0x428), (0x1c4, 0x42c), (0x1c8, 0x430)] {
            pin(mux, pad, 0, 0xd6);
        }
        // The modem's: data in, frame, clock, data out, and which pins the port listens to.
        for (mux, pad, mode) in [(0x178, 0x3e0, 2), (0x17c, 0x3e4, 2), (0x19c, 0x404, 1), (0x1a0, 0x408, 2)] {
            pin(mux, pad, mode, 0xd6);
        }
        for (select, value) in [(0x510, 1), (0x514, 0), (0x518, 0)] {
            PINS.write(select, value);
        }
        if !clock(true) {
            println!("sound: no clock");
            clock(false);
            s.mode = OFF;
            return 1;
        }
    }
    CHIP.start(0, 1);
    if what != RING {
        MODEM.start(IN, 0);
    }
    println!("sound: {}", if what == RING { "rings" } else { "a call" });
    0
}

fn shake(on: bool) {
    if on {
        clock_root(0xb380, 0, 1, 1); // 25 MHz
        gate_on(40);
        pin(0x1f0, 0x458, 1, 0x83);
        PWM.write(0x10, 1000);
        PWM.write(0x0c, 2000); // longer than the period: always
        PWM.write(0, 2 << 16 | 1);
    } else {
        PWM.write(0, 0);
        gate_off(40);
    }
}

fn notified(s: &mut Sound, ch: usize) {
    let Sound { to_modem, to_chip, numbers, late, .. } = s;
    if ch == CHIP_IRQ && s.mode != OFF {
        let number = &mut numbers[0];
        *late += CHIP.turn(|frame| to_modem.put(both(frame)), || {
            *number += 1;
            if s.mode == RING { bell(*number) } else { to_chip.get(*number) }
        }) as usize;
    }
    if ch == MODEM_IRQ && s.mode != OFF {
        let number = &mut numbers[1];
        *late += MODEM.turn(|frame| to_chip.put(frame), || {
            *number += 1;
            to_modem.get(*number)
        }) as usize;
    }
    if ch == CHIP_IRQ || ch == MODEM_IRQ {
        irq_ack(ch);
    }
}

pd!(init, notified, called);
