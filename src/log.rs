//! USB debugging: what all programs print is also kept in memory that they share
//! with the `usb` program, which sends it to the computer. The newest 256 KB stay, so that it can also
//! show what happened before the cable was there, and storage keeps a copy (`store::save_log`).
//! Here is also how long each program has worked, to see what keeps the phone awake.

use crate::control::Control;
use crate::rt::{has_channel, name, notify, ticks};
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering::*};

const ADDR: usize = 0x9160_0000; // same address in all PDs
const TEXT: usize = ADDR + 0x8000;
pub const SIZE: usize = 0x4_0000;
/// Every program that takes part has this channel to `usb`.
pub const CHANNEL: usize = 9;
/// How much of the log is kept on the storage.
pub const KEPT: usize = 0x2_0000;
const PROGRAMS: usize = 16;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Off,
    Failed,
    Waiting,
    Connected,
    Open, // a program on the computer reads
}

/// One program's work.
#[repr(C)]
pub struct Program {
    name: [AtomicU8; 8],
    busy: AtomicU64, // ticks, without what other programs did meanwhile
    wakes: AtomicU32,
}

#[repr(C)]
pub struct Shared {
    begun: AtomicU32, // letters written so far, and those before that are complete
    done: AtomicU32,
    wanted: AtomicU32,
    state: AtomicU32,
    details: AtomicU32,
    save: AtomicU32,
    count: AtomicU32,
    busy: AtomicU64, // of all programs
    programs: [Program; PROGRAMS],
    pub control: Control,
}

pub fn shared() -> &'static Shared {
    const { assert!(size_of::<Shared>() <= TEXT - ADDR) }
    unsafe { &*(ADDR as *const Shared) }
}

fn text() -> &'static [AtomicU8; SIZE] {
    unsafe { &*(TEXT as *const [AtomicU8; SIZE]) }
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
    fn add(&self, new: &str) {
        let at = self.begun.fetch_add(new.len() as u32, AcqRel);
        for (i, letter) in new.bytes().enumerate() {
            text()[(at as usize + i) % SIZE].store(letter, Relaxed);
        }
        self.done.fetch_add(new.len() as u32, AcqRel);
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
            *letter = text()[(*from as usize + i) % SIZE].load(Relaxed);
        }
        *from = from.wrapping_add(length as u32);
        length
    }

    /// The place in the log from which there are `most` letters or fewer.
    pub fn last(&self, most: usize) -> u32 {
        let end = self.done.load(Acquire);
        end.saturating_sub(most as u32)
    }
    pub fn length(&self) -> u32 {
        self.done.load(Acquire)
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

    /// `usb` asks the GUI, the only one that talks to storage, to keep a copy.
    pub fn ask_to_save(&self) {
        self.save.store(1, Release);
    }
    pub fn take_save(&self) -> bool {
        self.save.swap(0, AcqRel) != 0
    }

    /// Name, busy ticks and wakes of each program.
    pub fn programs(&self) -> impl Iterator<Item = ([u8; 8], u64, u32)> + '_ {
        let count = self.count.load(Acquire) as usize;
        self.programs.iter().take(count).map(|p| (p.name.each_ref().map(|c| c.load(Relaxed)), p.busy.load(Relaxed), p.wakes.load(Relaxed)))
    }
}

/// Measures the work of the program that it belongs to. A program is only interrupted by others that
/// then work until they are done, so what they add to the sum meanwhile is not ours.
pub struct Work {
    program: Option<&'static Program>,
    start: (u64, u64), // the time, and the work of all, when we began
}

impl Work {
    pub fn new() -> Work {
        let mut work = Work { program: None, start: (0, 0) };
        if has_channel(CHANNEL) {
            work.program = shared().programs.get(shared().count.fetch_add(1, AcqRel) as usize);
            if let Some(program) = work.program {
                program.name.iter().zip(name().bytes()).for_each(|(to, from)| to.store(from, Relaxed));
            }
            work.begin();
        }
        work
    }
    pub fn begin(&mut self) {
        if let Some(program) = self.program {
            program.wakes.fetch_add(1, Relaxed);
            self.start = (ticks(), shared().busy.load(Relaxed));
        }
    }
    pub fn end(&mut self) {
        if let Some(program) = self.program {
            let others = shared().busy.load(Relaxed) - self.start.1;
            let own = (ticks() - self.start.0).saturating_sub(others);
            program.busy.fetch_add(own, Relaxed);
            shared().busy.fetch_add(own, Relaxed);
        }
    }
}
