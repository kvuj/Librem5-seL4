//! The phone's clock: an RV-4162 chip on I2C bus 1, which runs on while the phone is off.
//! A timer in the processor wakes the GUI every second. The GUI then asks for the time.
//! The USB-C chip is on the same bus, so the power program asks here what the cable allows.
#![no_std]
#![no_main]

use core::mem::replace;
use l5os::charger::{self, device_only, is_reversed, ROLES};
use l5os::imx::{clock_root, free_i2c1, gate_on, I2cError, I2C1};
use l5os::mmio::Regs;
use l5os::rt::{irq_ack, notify, now_us, wait_us};
use l5os::rtc::{self, Clock};
use l5os::{pd, println};

const CHIP: u8 = 0x68;
const FLAGS: u8 = 0x0f;
const LOST: u8 = 1 << 2; // the chip was without power

const TIMER: Regs = Regs(0x302d_0000); // GPT1
const RESET: u32 = 1 << 15;
const CONTROL: u32 = 4 << 6 | 1 << 3 | 1 << 1; // 32768 Hz, also while the processor waits, from 0
const GUI: usize = 0;
const IRQ: usize = 1;
const POWER: usize = 2;
const BUTTON: usize = 3;
const WIFI: usize = 4;

const SET: usize = 3;

struct State {
    port: usize, // what `port` said last
    again: bool, // see `keep_roles`
    clock: Clock,
    silent: bool, // the chip does not answer
    lost: u32, // seconds until the chip can be told that we know that it was without power
}

/// What the chip says. If it does not answer, another chip may hold the bus.
fn read() -> Result<Option<usize>, I2cError> {
    let mut r = [0; 8];
    I2C1.read(CHIP, 0, &mut r).or_else(|_| I2C1.read(CHIP, 0, &mut r)).or_else(|_| {
        free_i2c1();
        I2C1.read(CHIP, 0, &mut r)
    })?;
    Ok(rtc::decode(r))
}

impl State {
    /// Seconds since 1970, or 0 if nobody knows it. Without the chip the processor counts on.
    fn time(&mut self) -> usize {
        let chip = read();
        let silent = chip.is_err();
        if silent != replace(&mut self.silent, silent) {
            println!("clock: the chip {}", if silent { "does not answer, the time goes on without it" } else { "answers again" });
        }
        let stopped = matches!(chip, Ok(None));
        let time = self.clock.time(chip.unwrap_or(None), now_us());
        if stopped && time >= rtc::START {
            println!("clock: the chip had stopped");
            let _ = I2C1.write(CHIP, 0, &rtc::encode(time));
        }
        time
    }

    /// The right time is known, from the internet.
    fn set(&mut self, time: usize) {
        if time < rtc::START {
            return;
        }
        let before = self.time();
        self.clock.set(time, now_us());
        if before.abs_diff(time) > 1 {
            let done = I2C1.write(CHIP, 0, &rtc::encode(time)).is_ok();
            println!("clock: the chip was {} s wrong, {}", before as i64 - time as i64, if done { "set" } else { "and can not be set" });
        }
    }
}

const USB_C: u8 = 0x3f; // TPS65982; each answer starts with its length

/// How the USB-C chip is, for error reports: the first letter of its mode (A: it works; others: it has
/// not started its firmware), what it says of the power, and of the plug (1 when one is there). 0: no answer.
fn port() -> usize {
    let (mut mode, mut power, mut plug) = ([0; 2], [0; 2], [0; 2]);
    let read = I2C1.read(USB_C, 0x03, &mut mode).and_then(|_| I2C1.read(USB_C, 0x3f, &mut power));
    match read.and_then(|_| I2C1.read(USB_C, 0x1a, &mut plug)) {
        Ok(()) => (mode[1] as usize) << 16 | (power[1] as usize) << 8 | plug[1] as usize,
        Err(I2cError) => 0,
    }
}

/// Let the phone always be the side that is charged and the computer's device, see `device_only`. The
/// chip forgets this when it is without power. `again`: may it still connect again? Only once, so that
/// a chip that does not follow is not disconnected all the time. Source for the commands: TI SLVUAN1A, 4.4.1.
fn keep_roles(port: usize, again: &mut bool) -> Result<(), I2cError> {
    const COMMAND: u8 = 0x08;
    const DATA: u8 = 0x09;
    const WORKS: u8 = b'A';
    if (port >> 16) as u8 != WORKS {
        return Ok(());
    }
    let (mut roles, mut command) = ([0; ROLES], [0; 5]);
    I2C1.read(USB_C, 0x28, &mut roles)?;
    if let Some(new) = device_only(roles) {
        println!("clock: USB-C roles were {}, now only the device", roles[1] & 7);
        I2C1.write(USB_C, 0x28, &new)?;
    }
    I2C1.read(USB_C, COMMAND, &mut command)?;
    if *again && is_reversed(port as u8) && command[1..] == [0; 4] {
        println!("clock: USB-C roles are reversed, connecting again");
        *again = false;
        I2C1.write(USB_C, DATA, &[1, 1])?; // after a second
        I2C1.write(USB_C, COMMAND, b"\x04DISC")?;
    }
    Ok(())
}

/// How many mA the cable may give.
fn cable(State { port: last, again, .. }: &mut State) -> usize {
    let now = port();
    let _ = keep_roles(now, again); // if the chip does not answer, `port` says so
    if now != *last {
        println!("clock: USB-C chip {now:06x}");
        *last = now;
    }
    let (mut status, mut contract) = ([0; 3], [0; 5]);
    let read = I2C1.read(USB_C, 0x3f, &mut status).and_then(|_| I2C1.read(USB_C, 0x34, &mut contract));
    let [_, contract @ ..] = contract;
    if read.is_ok() { charger::cable(status[1], u32::from_le_bytes(contract)) } else { 500 }
}

/// Has the chip kept its time? If not, start it. After a short dip of its power the time may still be good.
fn start() -> Result<(bool, bool), I2cError> {
    let mut flags = [0];
    let time = read()?;
    I2C1.read(CHIP, FLAGS, &mut flags)?;
    if time.is_none() {
        I2C1.write(CHIP, 0, &rtc::encode(rtc::START))?; // this also lets it run
    }
    Ok((time.is_some(), flags[0] & LOST != 0))
}

fn init() -> State {
    clock_root(0xad00, 0, 1, 1); // I2C1: 25 MHz
    gate_on(23);
    gate_on(15); // GPIO5, for `free_i2c1`
    I2C1.init();
    println!("clock: supplies {}", if supplies().is_ok() { "of unused parts are off" } else { "stay as they are" });
    let mut state = State { port: !0, again: true, clock: Clock::default(), silent: false, lost: 0 };
    match start() {
        Ok((kept, dip)) => {
            state.lost = if dip { 5 } else { 0 };
            println!("clock: ready, time {}: {}", match (kept, dip) { (true, false) => "kept", (true, true) => "kept, after a dip", _ => "was lost" }, state.time());
        }
        Err(I2cError) => println!("clock: no chip found"), // the timer is needed anyway
    }

    clock_root(0xb580, 0, 1, 1); // GPT1: 25 MHz
    gate_on(16);
    TIMER.write(0x00, 0);
    TIMER.write(0x00, CONTROL | RESET);
    wait_us(10_000, || TIMER.read(0x00) & RESET == 0);
    TIMER.write(0x10, 32768 - 1); // start again after a second
    TIMER.write(0x0c, 1); // and interrupt
    TIMER.write(0x00, CONTROL | 1);
    state
}

/// The power chip, BD71837 (bd718x7-regulator.c in Linux). Nobody uses the graphics and video parts, and `display` has
/// already powered them down: no supply for them saves 75 mA. The processor starts with 1000 mV, but 900 are enough (Linux
/// gives it 850 at our speed), which saves 70 mA. A restart of the phone brings the chip's own values back.
fn supplies() -> Result<(), I2cError> {
    const POWER_CHIP: u8 = 0x4b;
    const OFF: (u8, u8) = (2, 3); // bit 1: bit 0 decides if it is on, not the chip's own order
    for (register, (value, mask)) in [(0x07, OFF), (0x08, OFF), (0x10, (20, 0x3f))] {
        let mut now = [0];
        I2C1.read(POWER_CHIP, register, &mut now)?;
        I2C1.write(POWER_CHIP, register, &[now[0] & !mask | value])?;
    }
    Ok(())
}

fn notified(state: &mut State, ch: usize) {
    if ch == IRQ {
        TIMER.write(0x08, 1);
        irq_ack(IRQ);
        // The chip only takes this when it has run for some seconds.
        if state.lost > 0 {
            state.lost -= 1;
            let mut flags = [0];
            if state.lost == 0 && I2C1.read(CHIP, FLAGS, &mut flags).is_ok() {
                let _ = I2C1.write(CHIP, FLAGS, &[flags[0] & !LOST]);
            }
        }
        notify(GUI);
        notify(POWER);
        notify(BUTTON);
        notify(WIFI);
    }
}

fn called(state: &mut State, [what, time, _]: [usize; 3]) -> usize {
    const CABLE: usize = 1;
    const PORT: usize = 2;
    match what {
        CABLE => cable(state),
        PORT => port(),
        SET => {
            state.set(time);
            1
        }
        _ => state.time(),
    }
}

pd!(init, notified, called);
