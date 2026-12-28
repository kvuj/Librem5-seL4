//! The way to the internet for the maps program: it never touches the Wi-Fi card, and the Wi-Fi
//! program never sees more than packets. They share this memory and nothing else.

use crate::tcp::PACKET;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

const ADDR: usize = 0x9140_0000; // same address in both PDs
const SLOTS: usize = 64;

/// One writer, one reader. If the reader falls behind, new packets are dropped.
#[repr(C)]
pub struct Queue {
    head: AtomicU32,
    tail: AtomicU32,
    lengths: [AtomicU32; SLOTS],
    data: [UnsafeCell<[u8; PACKET]>; SLOTS],
}

impl Queue {
    pub fn push(&self, packet: &[u8]) {
        let head = self.head.load(Relaxed);
        if packet.len() <= PACKET && head.wrapping_sub(self.tail.load(Acquire)) < SLOTS as u32 {
            let slot = head as usize % SLOTS;
            unsafe { (&mut *self.data[slot].get())[..packet.len()].copy_from_slice(packet) };
            self.lengths[slot].store(packet.len() as u32, Relaxed);
            self.head.store(head.wrapping_add(1), Release);
        }
    }

    /// The length of the next packet, or 0.
    pub fn pop(&self, out: &mut [u8; PACKET]) -> usize {
        let tail = self.tail.load(Relaxed);
        if tail == self.head.load(Acquire) {
            return 0;
        }
        let slot = tail as usize % SLOTS;
        let length = (self.lengths[slot].load(Relaxed) as usize).min(PACKET);
        unsafe { out[..length].copy_from_slice(&(&*self.data[slot].get())[..length]) };
        self.tail.store(tail.wrapping_add(1), Release);
        length
    }
}

#[repr(C)]
pub struct Shared {
    addresses: [AtomicU32; 2],
    waiting: AtomicU32,
    seed: [AtomicU32; 8],
    time: [AtomicU64; 2],
    pub out: Queue,
    pub into: Queue,
}

pub fn shared() -> &'static Shared {
    unsafe { &*(ADDR as *const Shared) }
}

impl Shared {
    /// There is a connection: our address, and the server for names. All zeros: not any more.
    pub fn set_addresses(&self, own: [u8; 4], names: [u8; 4]) {
        self.addresses[1].store(u32::from_le_bytes(names), Relaxed);
        self.addresses[0].store(u32::from_le_bytes(own), Release);
    }
    pub fn addresses(&self) -> ([u8; 4], [u8; 4]) {
        (self.addresses[0].load(Acquire).to_le_bytes(), self.addresses[1].load(Relaxed).to_le_bytes())
    }
    pub fn is_connected(&self) -> bool {
        self.addresses[0].load(Acquire) != 0
    }

    /// The maps program waits for packets. The Wi-Fi program looks for them as fast as it can, but not
    /// for long, and then wakes it.
    pub fn set_waiting(&self, on: bool) {
        self.waiting.store(on as u32, Release);
    }
    pub fn is_waiting(&self) -> bool {
        self.waiting.load(Acquire) != 0
    }

    /// Something that nobody else knows, for the keys.
    pub fn set_seed(&self, seed: &[u8; 32]) {
        for (word, part) in self.seed.iter().zip(seed.as_chunks().0) {
            word.store(u32::from_le_bytes(*part), Relaxed);
        }
    }
    pub fn seed(&self) -> [u8; 32] {
        let mut out = [0; 32];
        out.as_chunks_mut().0.iter_mut().zip(&self.seed).for_each(|(to, word)| *to = word.load(Relaxed).to_le_bytes());
        out
    }

    /// The time from the internet: milliseconds since 1970, and what `now_us` / 1000 was then.
    pub fn set_time(&self, utc: u64, at: u64) {
        self.time[1].store(at, Relaxed);
        self.time[0].store(utc, Release);
    }
    /// None as long as it is not known.
    pub fn time(&self) -> Option<(u64, u64)> {
        Some((self.time[0].load(Acquire), self.time[1].load(Relaxed))).filter(|time| time.0 != 0)
    }
}
