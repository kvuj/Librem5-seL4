//! USB debugging: what all programs print is also kept in memory that they share
//! with the `usb` program, which sends it to the computer. The newest 32 KB stay,
//! so that it can also show what happened before the cable was there.

use crate::rt::{has_channel, notify};
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering::*};

const ADDR: usize = 0x9108_0000; // same address in all PDs
const SIZE: usize = 0x8000;
/// Every program that takes part has this channel to `usb`.
const CHANNEL: usize = 9;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Off,
    Failed,
    Waiting,
    Connected,
    Open, // a program on the computer reads
}

#[repr(C)]
pub struct Shared {
    begun: AtomicU32, // letters written so far, and those before that are complete
    done: AtomicU32,
    wanted: AtomicU32,
    state: AtomicU32,
    details: AtomicU32,
    text: [AtomicU8; SIZE],
}

pub fn shared() -> &'static Shared {
    unsafe { &*(ADDR as *const Shared) }
}

pub fn write(text: &str) {
    if has_channel(CHANNEL) {
        shared().add(text);
    }
}

/// Wake the `usb` program, after a line or a change of `wanted`.
pub fn wake() {
    if has_channel(CHANNEL) {
        notify(CHANNEL);
    }
}

impl Shared {
    fn add(&self, text: &str) {
        let at = self.begun.fetch_add(text.len() as u32, AcqRel);
        for (i, letter) in text.bytes().enumerate() {
            self.text[(at as usize + i) % SIZE].store(letter, Relaxed);
        }
        self.done.fetch_add(text.len() as u32, AcqRel);
    }

    /// Copy what follows after `from`, or after the oldest that is still there.
    pub fn read(&self, from: &mut u32, buf: &mut [u8]) -> usize {
        let end = self.done.load(Acquire);
        if self.begun.load(Acquire) != end {
            return 0; // we interrupted a program that writes; it wakes us again
        }
        if end.wrapping_sub(*from) > SIZE as u32 {
            *from = end.wrapping_sub(SIZE as u32);
        }
        let length = buf.len().min(end.wrapping_sub(*from) as usize);
        for (i, letter) in buf[..length].iter_mut().enumerate() {
            *letter = self.text[(*from as usize + i) % SIZE].load(Relaxed);
        }
        *from = from.wrapping_add(length as u32);
        length
    }

    pub fn set_wanted(&self, on: bool) {
        self.wanted.store(on as u32, Release);
    }
    pub fn wanted(&self) -> bool {
        self.wanted.load(Acquire) != 0
    }
    /// True if that is a change.
    pub fn set_state(&self, state: State, details: u32) -> bool {
        let old = (self.state.swap(state as u32, AcqRel), self.details.swap(details, AcqRel));
        old != (state as u32, details)
    }
    pub fn state(&self) -> State {
        use State::*;
        [Off, Failed, Waiting, Connected, Open][self.state.load(Acquire).min(4) as usize]
    }
    pub fn details(&self) -> u32 {
        self.details.load(Relaxed)
    }
}
