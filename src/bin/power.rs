//! Battery and charger: keeps charging within safe limits, slower or not at all when it is too
//! warm or cold, and tells the GUI how full the battery is. Once a minute it prints what flows, for
//! USB debugging.
//! Sources: max17042_battery.c, bq25890_charger.c.
#![no_std]
#![no_main]

use l5os::battery::{shared, Battery, State};
use l5os::charger::{self, choose, enough, wanted, Charge, COUNT, ORDER};
use l5os::imx::{board_revision, clock_root, gate_on, I2cError, I2C4};
use l5os::rt::{call, delay_ms};
use l5os::{log, pd, println};

const CLOCK: usize = 0; // its program also has the bus with the USB-C chip
const CABLE: usize = 1;

const GAUGE: u8 = 0x36; // MAX17055
const CHARGER: u8 = 0x6a; // BQ25895

#[derive(Default)]
struct Power {
    seconds: u32,
    charge: Charge,
    trouble: bool,
    limited: bool, // charging has stopped at the user's limit
    user: (u8, bool), // what the user wanted at the last check
    own: i32,         // see `measure`
    rest: u32,        // when to do that again
    slept: (u32, u32), // the sum of the mA in this sleep, and how many values that is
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
        shared().set(Some(Battery { percent, state, charge, millivolts, milliamperes, celsius, cable }));
        if changed || self.seconds % 60 == 0 {
            println!("power: battery {percent} %, {millivolts} mV, {milliamperes} mA, {celsius} C, {state:?}, allowed {charge:?}, cable {cable} mA, {r:02x?}");
        }
        Ok(())
    }
}

impl Power {
    /// For USB debugging: what the phone itself uses. With a cable only the charger knows that, so
    /// let the battery do the work for 8 seconds, every ten minutes.
    fn measure(&mut self) -> Result<(), I2cError> {
        const NO_CABLE: u8 = 1 << 7;
        let mut input = [0];
        I2C4.read(CHARGER, 0, &mut input)?;
        match self.seconds % 60 {
            11 if self.seconds >= self.rest && log::shared().wanted() && shared().get().is_some_and(|b| b.plugged() && b.percent >= 20) => {
                (self.own, self.rest) = (0, self.seconds + 590);
                I2C4.write(CHARGER, 0, &[input[0] | NO_CABLE])?;
            }
            13..=18 if input[0] & NO_CABLE != 0 => self.own -= gauge(10)? as i32,
            // Otherwise `check` was faster. It always allows the cable again.
            19 if input[0] & NO_CABLE != 0 => {
                I2C4.write(CHARGER, 0, &[input[0] & !NO_CABLE])?;
                let milliamperes = self.own * 3125 / 12 / microohms() as i32;
                let milliwatts = milliamperes * (gauge(9)? as u16 as i32 * 5 / 64) / 1000;
                println!("power: the phone itself uses {milliamperes} mA, {milliwatts} mW");
            }
            _ => {}
        }
        Ok(())
    }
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
fn notified(power: &mut Power, _: usize) {
    if power.seconds % 10 == 0 || shared().wanted() != power.user {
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
    } else if !power.trouble && power.seconds % 60 < 20 && power.measure().is_err() {
        power.seconds += 10 - power.seconds % 10 - 1; // check at the next call
    }
    power.seconds += 1;
}

pd!(init, notified);
