//! What the GUI and the maps program tell each other, through shared memory. The GUI says which part of
//! the world it wants, the maps program draws it in one of two pictures that are larger than the screen,
//! and the GUI shows a part of the last one. So moving the map never waits for anything.

use crate::map::View;
use crate::places::Place;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

const ADDR: usize = 0x9150_0000; // same address in both PDs

/// The two pictures, at the same address in both PDs.
pub const PICTURES: [usize; 2] = [0xa400_0000, 0xa480_0000];
pub const WIDTH: usize = 1080;
pub const HEIGHT: usize = 1680;

/// The part of the screen for the map: so much must be there soon.
pub const SEEN: (usize, usize) = (720, 1120);

/// The largest and the smallest world, in pixels.
pub const CLOSEST: f64 = (1u64 << 28) as f64;
pub const FARTHEST: f64 = 1120.0;

pub const PLACES: usize = 8;
const TEXT: usize = 128;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Ready,
    Loading,
    NotConnected,
    /// The certificates can not be checked without it.
    NoTime,
    NoAnswer,
    NotTrusted,
    /// The server says no: with this number, see HTTP.
    Refused(u32),
}

/// A short text. The writer counts its changes in another place.
#[repr(C)]
struct Text(UnsafeCell<[u8; TEXT]>);

impl Text {
    fn set(&self, text: &str) {
        let bytes = text.as_bytes();
        unsafe { *self.0.get() = core::array::from_fn(|i| *bytes.get(i).unwrap_or(&0)) }
    }
    fn get(&self) -> [u8; TEXT] {
        unsafe { *self.0.get() }
    }
}

/// A text from this memory, without the zeros at its end.
pub fn text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("").trim_end_matches('\0')
}

#[repr(C)]
pub struct Shared {
    // From the GUI:
    open: AtomicU32,
    wishes: AtomicU32,
    wish: [AtomicU64; 3],
    pin: [AtomicU64; 2],
    servers: [Text; 2],
    questions: AtomicU32,
    question: Text,
    // From the maps program:
    ready: AtomicU32,
    views: [[AtomicU64; 3]; 2],
    state: AtomicU32,
    answers: AtomicU32,
    count: AtomicU32,
    places: UnsafeCell<[Place; PLACES]>,
}

pub fn shared() -> &'static Shared {
    unsafe { &*(ADDR as *const Shared) }
}

fn put(to: &[AtomicU64], numbers: &[f64]) {
    to.iter().zip(numbers).for_each(|(to, number)| to.store(number.to_bits(), Relaxed));
}

fn get(from: &[AtomicU64; 3]) -> View {
    let [x, y, size] = core::array::from_fn(|i| f64::from_bits(from[i].load(Relaxed)));
    View { x, y, size }
}

impl Shared {
    /// Is the map on the screen? Tiles are only loaded then, and not while two fingers change the size.
    pub fn set_open(&self, open: bool) {
        self.open.store(open as u32, Relaxed);
    }
    pub fn is_open(&self) -> bool {
        self.open.load(Relaxed) != 0
    }

    /// The part that the user wants to see now, and a place to mark. The GUI goes first, so it never
    /// sees half of what the maps program writes. The other way around `wishes` tells.
    pub fn wish(&self, view: &View, pin: Option<(f64, f64)>) {
        put(&self.wish, &[view.x, view.y, view.size]);
        let (x, y) = pin.unwrap_or((-1.0, -1.0));
        put(&self.pin, &[x, y]);
        self.wishes.fetch_add(1, Release);
    }
    /// None if there was no wish yet.
    pub fn wished(&self) -> Option<(View, (f64, f64))> {
        loop {
            let count = self.wishes.load(Acquire);
            let view = get(&self.wish);
            let pin = (f64::from_bits(self.pin[0].load(Relaxed)), f64::from_bits(self.pin[1].load(Relaxed)));
            if count == self.wishes.load(Acquire) {
                return (count != 0).then_some((view, pin));
            }
        }
    }

    /// The servers for the map and for the search.
    pub fn set_servers(&self, servers: [&str; 2]) {
        self.servers.iter().zip(servers).for_each(|(to, server)| to.set(server));
    }
    pub fn server(&self, which: usize) -> [u8; TEXT] {
        self.servers[which].get()
    }

    pub fn ask(&self, question: &str) {
        self.question.set(question);
        self.questions.fetch_add(1, Release);
    }
    pub fn question(&self) -> (u32, [u8; TEXT]) {
        (self.questions.load(Acquire), self.question.get())
    }

    /// The picture that is ready, how often there was a new one, and what it shows.
    pub fn picture(&self) -> Option<(usize, u32, View)> {
        let count = self.ready.load(Acquire);
        let which = count as usize % 2;
        (count != 0).then(|| (PICTURES[which], count, get(&self.views[which])))
    }
    /// The one to draw next.
    pub fn next(&self) -> usize {
        PICTURES[self.ready.load(Relaxed).wrapping_add(1) as usize % 2]
    }
    pub fn set_ready(&self, view: &View) {
        let count = self.ready.load(Relaxed).wrapping_add(1);
        put(&self.views[count as usize % 2], &[view.x, view.y, view.size]);
        self.ready.store(count, Release);
    }

    pub fn set_state(&self, state: State) {
        let number = match state {
            State::Ready => 0,
            State::Loading => 1,
            State::NotConnected => 2,
            State::NoTime => 3,
            State::NoAnswer => 4,
            State::NotTrusted => 5,
            State::Refused(number) => 6 + number,
        };
        self.state.store(number, Release);
    }
    pub fn state(&self) -> State {
        use State::*;
        match self.state.load(Acquire) {
            number @ 6.. => Refused(number - 6),
            number => [Ready, Loading, NotConnected, NoTime, NoAnswer, NotTrusted][number as usize],
        }
    }

    /// The places that were found, or what went wrong.
    pub fn answer(&self, places: Result<&[Place], State>) {
        let found = places.unwrap_or(&[]);
        self.count.store(0, Relaxed);
        unsafe { (&mut *self.places.get())[..found.len()].copy_from_slice(found) };
        self.count.store(if places.is_ok() { found.len() as u32 } else { u32::MAX }, Relaxed);
        self.answers.store(self.questions.load(Relaxed), Release);
    }
    /// None while it searches. An error is in `state`.
    pub fn places(&self) -> Option<Result<&[Place], ()>> {
        if self.answers.load(Acquire) != self.questions.load(Relaxed) {
            return None;
        }
        let count = self.count.load(Relaxed) as usize;
        Some(unsafe { &*self.places.get() }.get(..count).ok_or(()))
    }
}
