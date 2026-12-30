//! Battery and charger: keeps charging within safe limits, slower or not at all when it is too
//! warm or cold, and tells the GUI how full the battery is. Once a minute it prints what flows, for
//! USB debugging.
//! Sources: max17042_battery.c, bq25890_charger.c.
#![no_std]
#![no_main]

use l5os::battery::{shared, Battery, State};
use l5os::charger::{self, choose, enough, wanted, Charge, COUNT, ORDER};
use l5os::imx::{board_revision, clock_root, gate_on, I2cError, I2C4};
use l5os::control::{self, number, Answer};
use l5os::rt::{call, delay_ms, now_us, ticks_to_us};
use l5os::{log, pd, println};
use core::fmt::Write;

const CLOCK: usize = 0; // its program also has the bus with the USB-C chip
const CABLE: usize = 1;

const GAUGE: u8 = 0x36; // MAX17055
const CHARGER: u8 = 0x6a; // BQ25895

#[derive(Default)]
struct Power {
    seconds: u32,
    charge: Charge,
    trouble: bool,
    fault: u8, // what the charger complained about last
    limited: bool, // charging has stopped at the user's limit
    user: (u8, bool), // what the user wanted at the last check
    own: Measuring,
    rest: u32,        // when to measure again by itself
    asleep: Option<Sleep>,
    slept: (u32, u32), // the sum of the mA in this sleep, and how many values that is
}

/// See `measure`.
#[derive(Default, Clone, Copy)]
struct Measuring {
    left: u32, // seconds, 0 when it is over
    most: u32,
    sum: i32,
    count: i32,
    asked: Option<u32>, // the number of the request
}

/// How it was when the phone fell asleep.
struct Sleep {
    suspended: u32,
    time: u64,
    seconds: u32,
    percent: i16,
    charge: i16,
    work: [u64; 12],
}

/// Temperature, voltage or current: registers 8 to 10.
fn gauge(register: u8) -> Result<i16, I2cError> {
    let mut bytes = [0; 2];
    I2C4.read(GAUGE, register, &mut bytes)?;
    Ok(i16::from_le_bytes(bytes))
}

/// Give the charger its settings, if it has others, and check that it took them.
fn set(charge: Charge, slow: bool, cable: usize) -> Result<(), I2cError> {
    let mut now = [0; COUNT];
    I2C4.read(CHARGER, 0, &mut now)?;
    let new = wanted(now, charge, slow, cable);
    if now == new {
        return Ok(());
    }
    for register in ORDER.into_iter().filter(|&register| now[register] != new[register]) {
        I2C4.write(CHARGER, register as u8, &[new[register]])?;
    }
    println!("power: charger had {now:02x?}, gets {new:02x?}");
    I2C4.read(CHARGER, 0, &mut now)?;
    if now == wanted(now, charge, slow, cable) { Ok(()) } else { Err(I2cError) }
}

impl Power {
    fn check(&mut self) -> Result<(), I2cError> {
        let (celsius, millivolts) = (gauge(8)? as i32 >> 8, gauge(9)? as u16 as u32 * 5 / 64);
        let percent = (gauge(6)? >> 8).clamp(0, 100) as u8;
        self.user = shared().wanted();
        let (limit, slow) = self.user;
        let allowed = choose(self.charge, celsius, millivolts);
        let limited = enough(self.limited, percent, limit);
        let changed = allowed != self.charge || limited != self.limited;
        (self.charge, self.limited) = (allowed, limited);
        let charge = if limited { Charge::Off } else { allowed };
        let cable = call(CLOCK, [CABLE, 0, 0]).unwrap_or(500);
        set(charge, slow, cable)?;
        // It is measured as a voltage of 1.5625 microvolts over a resistor.
        let milliamperes = gauge(10)? as i32 * 3125 / 2 / microohms() as i32; // negative: the battery gives
        let mut r = [0; 20];
        I2C4.read(CHARGER, 0, &mut r)?;
        // Its own red light blinks once a second then.
        if r[12] != core::mem::replace(&mut self.fault, r[12]) {
            println!("power: charger fault {:#04x}{}{}{}{}", r[12], if r[12] >> 6 & 1 != 0 { ", boost" } else { "" },
                ["", ", input", ", too hot", ", charged for too long"][(r[12] >> 4 & 3) as usize],
                if r[12] >> 3 & 1 != 0 { ", battery voltage" } else { "" }, ["", ", battery cold", ", battery hot", "", "", ", battery cold", ", battery hot", ""][(r[12] & 7) as usize]);
        }
        let state = match (r[11] >> 3 & 3, allowed) {
            _ if r[11] & 1 << 2 == 0 => State::Used, // no power from the cable
            _ if limited => State::Limit,
            (1 | 2, _) => State::Charging,
            (3, _) => State::Full,
            _ => State::Paused,
        };
        if !shared().is_asleep() {
            if self.slept.1 > 0 {
                println!("power: the last sleep used {} mA, {} values", shared().slept(), self.slept.1);
            }
            self.slept = (0, 0);
        } else if state == State::Used && milliamperes < 0 {
            self.slept = (self.slept.0 + milliamperes.unsigned_abs(), self.slept.1 + 1);
            shared().set_slept(self.slept.0 / self.slept.1);
        }
        let cable = cable as u32;
        let left = gauge(5)? as u16 as u32 * 5000 / microohms();
        shared().set(Some(Battery { percent, state, charge, millivolts, milliamperes, celsius, cable, left }));
        if changed || self.seconds % 60 == 0 {
            println!("power: battery {percent} %, {left} mAh, {millivolts} mV, {milliamperes} mA, {celsius} C, {state:?}, allowed {charge:?}, cable {cable} mA, {r:02x?}");
        }
        Ok(())
    }
}

impl Power {
    /// For USB debugging: what the phone itself uses. With a cable only the charger knows that, so
    /// let the battery do the work for some seconds: every ten minutes, or when the computer asks.
    fn measure(&mut self) -> Result<(), I2cError> {
        const NO_CABLE: u8 = 1 << 7;
        const SETTLE: u32 = 2; // seconds
        if self.own.left == 0 {
            let good = shared().get().is_some_and(|b| b.plugged() && b.percent >= 20);
            if self.seconds % 60 != 11 || self.seconds < self.rest || !log::shared().wanted() || !good {
                return Ok(());
            }
            self.own = Measuring { left: 8, most: 8, ..Measuring::default() };
        }
        let mut own = self.own;
        let mut input = [0];
        I2C4.read(CHARGER, 0, &mut input)?;
        if own.left == own.most {
            self.rest = self.seconds + 590;
            I2C4.write(CHARGER, 0, &[input[0] | NO_CABLE])?;
        } else if own.most - own.left >= SETTLE {
            (own.sum, own.count) = (own.sum - gauge(10)? as i32, own.count + 1);
        }
        own.left -= 1;
        self.own = own;
        if own.left == 0 {
            I2C4.write(CHARGER, 0, &[input[0] & !NO_CABLE])?;
            let milliamperes = (own.sum as i64 * 3125 / 2 / own.count.max(1) as i64 / microohms() as i64) as i32;
            let milliwatts = milliamperes * (gauge(9)? as u16 as i32 * 5 / 64) / 1000;
            println!("power: the phone itself uses {milliamperes} mA, {milliwatts} mW, {} values", own.count);
            if let Some(id) = own.asked {
                let mut answer = Answer::to(id);
                let _ = write!(answer, "{milliamperes} mA, {milliwatts} mW, {} values", own.count);
                answer.done(true);
            }
        }
        Ok(())
    }

    /// The computer asks: `measure` and for how many seconds. Not if the battery is low: then the cable has to stay.
    fn asked(&mut self, id: u32, what: &str) {
        let mut words = what.split(' ');
        match (words.next(), number(words.next())) {
            (Some("measure"), Some(seconds @ 4..=300)) if shared().get().is_some_and(|b| b.percent >= 20) => {
                let seconds = seconds as u32;
                self.own = Measuring { left: seconds, most: seconds, asked: Some(id), ..Measuring::default() };
            }
            _ => Answer::to(id).done(false),
        }
    }

    /// What a sleep has cost, and which programs did not sleep: at its end, and every ten minutes.
    fn sleep(&mut self) -> Result<(), I2cError> {
        let work = || {
            let mut work = [0; 12];
            work.iter_mut().zip(log::shared().programs()).for_each(|(to, (_, busy, _))| *to = busy);
            work
        };
        let now_asleep = shared().is_asleep();
        let Some(start) = &self.asleep else {
            if now_asleep {
                self.asleep = Some(Sleep { time: time(), suspended: shared().suspended(), seconds: self.seconds, percent: gauge(6)? >> 8, charge: gauge(5)?, work: work() });
            }
            return Ok(());
        };
        if now_asleep && (self.seconds == start.seconds || (self.seconds - start.seconds) % 600 != 0) {
            return Ok(());
        }
        let time = (time() - start.time).max(1);
        // The gauge counts in 5 microvolt hours over the resistor.
        let used = (start.charge as i32 - gauge(5)? as i32) * 5000 / microohms() as i32;
        let mut line = control::Buffer::<300>::new();
        let _ = write!(line, "{} {} s, battery {} to {} %, {used} mAh, processor busy", if now_asleep { "asleep for" } else { "slept" }, time / 1_000_000, start.percent, gauge(6)? >> 8);
        for ((name, _, _), (now, before)) in log::shared().programs().zip(work().into_iter().zip(start.work)) {
            let part = ticks_to_us(now - before) * 100_000 / time; // thousandths of a percent
            if part > 0 {
                let name = core::str::from_utf8(&name).unwrap_or("?").trim_end_matches('\0');
                let _ = write!(line, " {name} {}.{:03} %", part / 1000, part % 1000);
            }
        }
        println!("power: {}", line.as_str());
        if !now_asleep {
            // Nobody measures the current in suspend. The charge tells it, if it was long enough.
            if shared().suspended() != start.suspended && time > 600_000_000 && used > 0 {
                shared().set_slept((used as u64 * 3_600_000_000 / time) as u32);
            }
            self.asleep = None;
        }
        Ok(())
    }
}

/// Microseconds, with those in suspend.
fn time() -> u64 {
    now_us() + shared().suspended() as u64 * 1_000_000
}

/// The resistor for measuring the current.
fn microohms() -> u32 {
    if board_revision() >= 4 { 1667 } else { 5000 }
}

/// After the battery was out, its gauge knows nothing about it.
fn start_gauge() -> Result<(), I2cError> {
    const FORGOT: i16 = 1 << 1;
    let write = |register, value: u16| I2C4.write(GAUGE, register, &value.to_le_bytes());
    let status = gauge(0)?;
    if status & FORGOT == 0 {
        return Ok(());
    }
    let wait = |register, bit: i16| (0..200).any(|_| {
        delay_ms(10);
        gauge(register).is_ok_and(|value| value & bit == 0)
    });
    let mut ready = wait(0x3d, 1); // its first measurements
    let sleep = gauge(0xba)?;
    write(0x60, 0x90)?; // wake up
    write(0xba, 0)?;
    write(0x60, 0)?;
    for (register, value) in charger::gauge(microohms(), if board_revision() >= 4 { 4500 } else { 3600 }) {
        write(register, value)?;
    }
    ready &= wait(0xdb, i16::MIN);
    write(0xba, sleep as u16)?;
    println!("power: the gauge had forgotten the battery, {}", if ready { "set up again" } else { "and does not get ready" });
    if ready { write(0, (gauge(0)? & !FORGOT) as u16) } else { Ok(()) }
}

fn init() -> Power {
    clock_root(0xae80, 0, 1, 1); // I2C4: 25 MHz
    gate_on(26);
    I2C4.init();
    let _ = start_gauge();
    Power::default()
}

/// The clock program calls this every second.
fn notified(power: &mut Power, ch: usize) {
    if ch == log::CHANNEL {
        if let Some((id, what)) = control::asked() {
            power.asked(id, what);
        }
        return;
    }
    let _ = power.sleep(); // `check` says if the chip does not answer
    // While it is measured nothing is charged, so the check can wait.
    let measuring = power.own.left > 0;
    if !measuring && power.seconds % 10 == 0 || shared().wanted() != power.user {
        power.own.left = 0;
        let failed = power.check().is_err();
        if failed {
            // Never charge without knowing the temperature.
            power.charge = Charge::Off;
            shared().set(None);
            let stopped = set(Charge::Off, false, 500).is_ok();
            if !power.trouble {
                println!("power: a chip does not answer, charging is {}", if stopped { "off" } else { "not under control" });
            }
        }
        power.trouble = failed;
    } else if !power.trouble && power.measure().is_err() {
        power.own.left = 0;
        power.seconds += 10 - power.seconds % 10 - 1; // check at the next call
    }
    power.seconds += 1;
}

/// The camera program has something for its sensor and its lens, on the same bus.
fn called(_: &mut Power, message: [usize; 3]) -> usize {
    I2C4.serve(&[0x2d, 0x0c], message)
}

pd!(init, notified, called);
