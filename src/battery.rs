//! What the power program tells the GUI about the battery, and what the user wants, through one
//! shared page. The GUI looks at it once a second.

use crate::charger::Charge;
use core::sync::atomic::{AtomicU32, Ordering::*};

const ADDR: usize = 0x9100_2000; // same address in both PDs

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    /// It gives power: there is no cable.
    Used,
    Charging,
    Full,
    /// The limit that the user has set is reached.
    Limit,
    /// Too warm, too cold, or something is wrong.
    Paused,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Battery {
    pub percent: u8,
    pub state: State,
    pub charge: Charge,
    pub millivolts: u32,
    pub milliamperes: i32, // negative: the battery gives
    pub celsius: i32,
    pub cable: u32, // the mA that it may give
    pub left: u32, // mAh
}

impl Battery {
    pub fn plugged(&self) -> bool {
        self.state != State::Used
    }
}

#[repr(C)]
pub struct Shared {
    known: AtomicU32,
    values: [AtomicU32; 8],
    limit: AtomicU32,
    slow: AtomicU32,
    asleep: AtomicU32,
    slept: AtomicU32,
    suspended: AtomicU32,
}

pub fn shared() -> &'static Shared {
    unsafe { &*(ADDR as *const Shared) }
}

impl Shared {
    /// None: the chips do not answer. The GUI runs before the power program, so it may see half
    /// of a change only for a second.
    pub fn set(&self, battery: Option<Battery>) {
        if let Some(b) = battery {
            let values = [b.percent as u32, b.state as u32, b.charge as u32, b.millivolts, b.milliamperes as u32, b.celsius as u32, b.cable, b.left];
            self.values.iter().zip(values).for_each(|(to, value)| to.store(value, Relaxed));
        }
        self.known.store(battery.is_some() as u32, Release);
    }

    pub fn get(&self) -> Option<Battery> {
        if self.known.load(Acquire) == 0 {
            return None;
        }
        use State::*;
        let [percent, state, charge, millivolts, milliamperes, celsius, cable, left] = self.values.each_ref().map(|v| v.load(Relaxed));
        Some(Battery {
            percent: percent.min(100) as u8,
            state: [Used, Charging, Full, Limit, Paused][state.min(4) as usize],
            charge: [Charge::Off, Charge::Gentle, Charge::Full][charge.min(2) as usize],
            millivolts,
            milliamperes: milliamperes as i32,
            celsius: celsius as i32,
            cable,
            left,
        })
    }

    /// Up to how many percent it is charged, and whether slowly.
    pub fn want(&self, limit: u8, slow: bool) {
        self.limit.store(limit as u32, Relaxed);
        self.slow.store(slow as u32, Relaxed);
    }
    pub fn wanted(&self) -> (u8, bool) {
        (self.limit.load(Relaxed) as u8, self.slow.load(Relaxed) != 0)
    }

    /// The GUI says when the phone sleeps.
    pub fn set_asleep(&self, asleep: bool) {
        self.asleep.store(asleep as u32, Relaxed);
    }
    pub fn is_asleep(&self) -> bool {
        self.asleep.load(Relaxed) != 0
    }

    /// Seconds in real suspend since the start: `now_us` stands still in it.
    pub fn add_suspended(&self, seconds: u32) {
        self.suspended.fetch_add(seconds, Relaxed);
    }
    pub fn suspended(&self) -> u32 {
        self.suspended.load(Relaxed)
    }

    /// The mean mA that the phone took from the battery in its last sleep without a cable, or 0.
    pub fn set_slept(&self, milliamperes: u32) {
        self.slept.store(milliamperes, Relaxed);
    }
    pub fn slept(&self) -> u32 {
        self.slept.load(Relaxed)
    }
}
