//! QEMU only: the time of day from the PL031 clock chip. It wakes the GUI every
//! second and answers its calls with the local time in seconds since 1970. It also plays the battery:
//! 85 % full, and charging unless the limit is lower. And the GPS: after three seconds it knows a place.
#![no_std]
#![no_main]

use l5os::battery::{shared, Battery, State};
use l5os::charger::Charge;
use l5os::gps::{self, Fix, News};
use l5os::mmio::Regs;
use l5os::pd;
use l5os::rt::{irq_ack, notify};

const RTC: Regs = Regs(0x0901_0000);
const MODEM: usize = 5;
const GUI: usize = 0;
const IRQ: usize = 1;

fn next_alarm() {
    RTC.write(0x1c, 1); // clear the old one
    RTC.write(0x04, RTC.read(0).wrapping_add(1));
}

fn init() {
    next_alarm();
    RTC.write(0x10, 1); // interrupt on
}

fn play_gps() {
    let count = gps::shared().get().0;
    if !gps::shared().wanted() {
        return gps::shared().forget();
    }
    // Where the test's coast is.
    let fix = Fix { north: 10.0, east: 0.0, meters: 12 };
    gps::shared().set(News { fix: (count >= 3).then_some(fix), heard: count + 1 });
}

fn notified(_: &mut (), ch: usize) {
    if ch == IRQ {
        play_gps();
        next_alarm();
        irq_ack(IRQ);
        let (limit, slow) = shared().wanted();
        let (state, milliamperes) = match (limit < 85, slow) {
            _ if shared().is_asleep() => (State::Used, -212), // nobody pulls a cable here
            (true, _) => (State::Limit, 0),
            (_, true) => (State::Charging, 480),
            _ => (State::Charging, 860),
        };
        let charge = if limit < 85 { Charge::Off } else { Charge::Full };
        shared().set(Some(Battery { percent: 85, state, charge, millivolts: 3980, milliamperes, celsius: 31, cable: 1500, left: 3825 }));
        if shared().is_asleep() {
            shared().set_slept(212);
        }
        notify(GUI);
        notify(MODEM);
    }
}

fn called(_: &mut (), [what, time, _]: [usize; 3]) -> usize {
    match what {
        0 => RTC.read(0) as usize,
        3 => {
            RTC.write(0x08, time as u32);
            next_alarm();
            1
        }
        _ => 0,
    }
}

pd!(init, notified, called);
