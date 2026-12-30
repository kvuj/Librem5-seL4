//! Touch events, passed from the touch PD to the GUI through one shared page.

use core::sync::atomic::{AtomicU32, Ordering::*};

const RING_ADDR: usize = 0x9100_0000; // same address in both PDs
const SIZE: u32 = 256;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Down,
    Move,
    Up,
    /// A second finger is here now, or not any more. The first one may be another one then.
    Second,
    SecondUp,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Touch {
    pub kind: Kind,
    pub x: i32,
    pub y: i32,
}

/// What the touch chip said last.
#[derive(Default)]
pub struct Fingers {
    first: Option<(u8, i32, i32)>, // its number, and where it is
    second: bool,
}

impl Fingers {
    /// What has happened, from the chip's first registers. [2] is the number of fingers, then there are
    /// six bytes for each; bits 7-6 of its first: 1 = lifted, 3 = invalid.
    pub fn read(&mut self, r: &[u8; 13]) -> [Option<Touch>; 3] {
        let finger = |i: usize| {
            let count = r[2] as usize & 0xf;
            let r = &r[3 + i * 6..];
            let x = ((r[0] as i32 & 0xf) << 8 | r[1] as i32).min(719);
            let y = ((r[2] as i32 & 0xf) << 8 | r[3] as i32).min(1439);
            (count > i && r[0] >> 6 & 1 == 0).then_some((r[2] >> 4, x, y))
        };
        let before = self.first;
        // The first finger stays the first as long as it is there.
        let (first, second) = match (finger(0), finger(1), before) {
            (Some(a), Some(b), Some(old)) if b.0 == old.0 => (Some(b), Some(a)),
            (None, b, _) => (b, None),
            (a, b, _) => (a, b),
        };
        let other = first.zip(before).is_some_and(|(first, before)| first.0 != before.0);
        let gone = self.second && (second.is_none() || other);
        (self.first, self.second) = (first, second.is_some());
        let kind = match (before, first) {
            (None, Some(_)) => Kind::Down,
            (Some(_), Some(_)) => Kind::Move,
            (Some(_), None) => Kind::Up,
            (None, None) => return [None; 3],
        };
        let Some((_, x, y)) = first.or(before) else { return [None; 3] };
        [
            // With the place of the finger that is left: it may be the other one.
            gone.then_some(Touch { kind: Kind::SecondUp, x, y }),
            Some(Touch { kind, x, y }),
            second.map(|(_, x, y)| Touch { kind: Kind::Second, x, y }),
        ]
    }
}

/// One writer, one reader. If the reader falls behind, new events are dropped.
#[repr(C)]
pub struct Ring {
    head: AtomicU32,
    tail: AtomicU32,
    slots: [AtomicU32; SIZE as usize],
}

pub fn ring() -> &'static Ring {
    unsafe { &*(RING_ADDR as *const Ring) }
}

/// A second one for touches that come over USB debugging.
pub fn remote() -> &'static Ring {
    unsafe { &*((RING_ADDR + 0x800) as *const Ring) }
}

/// The next touch, for the GUI.
pub fn next() -> Option<Touch> {
    ring().pop().or_else(|| remote().pop())
}

impl Ring {
    pub fn push(&self, t: Touch) {
        let head = self.head.load(Relaxed);
        if head.wrapping_sub(self.tail.load(Acquire)) < SIZE {
            let word = (t.kind as u32) << 24 | (t.x as u32 & 0xfff) << 12 | (t.y as u32 & 0xfff);
            self.slots[(head % SIZE) as usize].store(word, Relaxed);
            self.head.store(head.wrapping_add(1), Release);
        }
    }

    pub fn pop(&self) -> Option<Touch> {
        let tail = self.tail.load(Relaxed);
        if tail == self.head.load(Acquire) {
            return None;
        }
        let word = self.slots[(tail % SIZE) as usize].load(Relaxed);
        self.tail.store(tail.wrapping_add(1), Release);
        let kind = [Kind::Down, Kind::Move, Kind::Up, Kind::Second, Kind::SecondUp][(word >> 24) as usize % 5];
        Some(Touch { kind, x: (word >> 12 & 0xfff) as i32, y: (word & 0xfff) as i32 })
    }
}
