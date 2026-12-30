//! The cameras: what the GUI and the camera program tell each other through shared memory, and what that program does with
//! each picture. The camera program draws a small one for the screen in one of two places, and a large one when the user wants
//! a photo. The GUI saves it.

use crate::photo::{expose, Focus, Light, Look, Raw};
use core::sync::atomic::{AtomicU32, Ordering::*};

const ADDR: usize = 0x9100_5000; // same address in both PDs

/// The two pictures for the screen, and the photo: at the same addresses in both PDs.
const PICTURES: [usize; 2] = [0xa600_0000, 0xa630_0000];
const PHOTO: usize = 0xa660_0000;
/// The size on the screen.
pub const WIDTH: usize = 720;
pub const HEIGHT: usize = 960;
/// The most pixels of a photo.
pub const PIXELS: usize = 2104 * 1560;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    Front,
    Rear,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Off,
    Starting,
    Ready,
    Focusing,
    /// By the switch at the side of the phone.
    SwitchedOff,
    /// The sensor does not answer.
    NoAnswer,
    /// It answers, but no pictures come.
    NoPicture,
}

#[repr(C)]
pub struct Shared {
    // From the GUI:
    wanted: AtomicU32, // 0 for none
    takes: AtomicU32,
    focuses: AtomicU32,
    // From the camera program:
    state: AtomicU32,
    ready: AtomicU32,
    photos: AtomicU32,
    size: AtomicU32, // of the photo: width and height
}

pub fn shared() -> &'static Shared {
    unsafe { &*(ADDR as *const Shared) }
}

impl Shared {
    pub fn want(&self, side: Option<Side>) {
        self.wanted.store(side.map_or(0, |side| side as u32 + 1), Release);
    }
    pub fn wanted(&self) -> Option<Side> {
        [None, Some(Side::Front), Some(Side::Rear)][self.wanted.load(Acquire).min(2) as usize]
    }
    pub fn take(&self) {
        self.takes.fetch_add(1, Release);
    }
    /// The user asked for a photo that is not there yet.
    pub fn is_taking(&self) -> bool {
        self.takes.load(Acquire) != self.photos.load(Acquire)
    }
    pub fn focus(&self) {
        self.focuses.fetch_add(1, Release);
    }

    pub fn set_state(&self, state: State) {
        self.state.store(state as u32, Release);
    }
    pub fn state(&self) -> State {
        use State::*;
        [Off, Starting, Ready, Focusing, SwitchedOff, NoAnswer, NoPicture][self.state.load(Acquire).min(6) as usize]
    }

    /// The last picture for the screen, and how many there were.
    pub fn picture(&self) -> (usize, u32) {
        let count = self.ready.load(Acquire);
        (PICTURES[count as usize % 2], count)
    }
    /// How many photos there were, and the pixels, width and height of the last one. It stays until the next `take`.
    pub fn photo(&self) -> (u32, &'static [u32], usize, usize) {
        let (count, size) = (self.photos.load(Acquire), self.size.load(Relaxed) as usize);
        let (w, h) = (size >> 16, size & 0xffff);
        let pixels = unsafe { core::slice::from_raw_parts(PHOTO as *const u32, PIXELS) };
        (count, &pixels[..(w * h).min(PIXELS)], w, h)
    }
}

/// A sensor, as far as its pictures need to change it.
pub trait Eye {
    /// The longest time and the largest gain that it can.
    fn most(&self) -> Light;
    fn light(&mut self, light: Light);
    /// Move the lens to a place from 0 to 1023. False if it has none that moves.
    fn lens(&mut self, to: u32) -> bool;
}

/// From pictures of a sensor to those for people.
pub struct Studio {
    look: Look,
    light: Light,
    settle: u32, // so many pictures come before a change shows
    frames: u32,
    good: bool, // enough light, or it can not be better
    focus: Option<Focus>,
    focuses: u32,
}

impl Studio {
    /// The camera was just switched on. A photo that was wanted before is forgotten.
    pub fn new(eye: &mut impl Eye) -> Studio {
        let light = Light { lines: 1000, gain: 32 };
        eye.light(light);
        shared().photos.store(shared().takes.load(Acquire), Release);
        Studio { look: Look::new([400, 256, 400]), light, settle: 3, frames: 0, good: false, focus: None, focuses: shared().focuses.load(Relaxed).wrapping_sub(1) }
    }

    /// One picture from the sensor.
    pub fn frame(&mut self, raw: &Raw, side: Side, eye: &mut impl Eye) {
        let shared = shared();
        let seen = raw.seen();
        self.frames += 1;
        self.look.balance(seen.mean);
        if self.settle > 0 {
            self.settle -= 1;
        } else if self.focus.is_none() {
            match expose(self.light, &seen, eye.most()) {
                Some(light) => {
                    eye.light(light);
                    (self.light, self.settle) = (light, 2);
                }
                None => self.good = true,
            }
        }
        const LONG: u32 = 20; // it may flicker
        let good = self.good || self.frames > LONG;
        if let Some(focus) = &mut self.focus {
            if let Some((to, is_last)) = focus.next(&seen) {
                eye.lens(to);
                if is_last {
                    (self.focus, self.settle) = (None, 2);
                }
            }
        } else if good && self.focuses != shared.focuses.load(Acquire) {
            self.focuses = shared.focuses.load(Acquire);
            self.focus = eye.lens(0).then(Focus::start);
        } else if good && self.settle == 0 && shared.is_taking() {
            let (w, h) = raw.upright();
            if w * h <= PIXELS {
                raw.develop(&self.look, unsafe { core::slice::from_raw_parts_mut(PHOTO as *mut u32, w * h) });
                shared.size.store((w << 16 | h) as u32, Relaxed);
                shared.photos.store(shared.takes.load(Acquire), Release);
            }
        }
        let next = shared.ready.load(Relaxed).wrapping_add(1);
        let out = unsafe { core::slice::from_raw_parts_mut(PICTURES[next as usize % 2] as *mut u32, WIDTH * HEIGHT) };
        raw.preview(&self.look, side == Side::Front, out, WIDTH);
        shared.ready.store(next, Release);
        shared.set_state(if self.focus.is_some() { State::Focusing } else { State::Ready });
    }
}
