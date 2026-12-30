//! A new system over USB debugging: tools/update.py on the computer sends it, the `usb` program
//! puts it into memory that it shares with `storage`, and that one checks and writes it (`replace`
//! in emmc.rs). The answers to the computer are normal lines of text from `storage`.

use core::sync::atomic::{AtomicU32, Ordering::*};

/// What comes before a new system, then its size and its checksum (CRC-32).
const MAGIC: [u8; 16] = *b"\0L5OS new system";
const ADDR: usize = 0x9400_0000; // same address in both programs
const DATA: usize = 0x1000;
/// The largest system.
pub const MOST: usize = 0x100_0000 - DATA;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Nothing,
    Announced, // `storage` looks if that is possible
    Coming,
    Arrived, // `storage` writes it
    Installed,
}

#[repr(C)]
#[derive(Default)]
pub struct Header {
    state: AtomicU32,
    pub size: AtomicU32,
    pub sum: AtomicU32,
}

pub fn shared() -> &'static Header {
    unsafe { &*(ADDR as *const Header) }
}

/// Only for `usb` while it is `Coming`, and for `storage` once it has `Arrived`.
pub fn memory() -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut((ADDR + DATA) as *mut u8, MOST) }
}

impl Header {
    pub fn state(&self) -> State {
        use State::*;
        [Nothing, Announced, Coming, Arrived, Installed][self.state.load(Acquire).min(4) as usize]
    }
    /// Nothing happens if it is not in the state `from` any more.
    pub fn change(&self, from: State, to: State) {
        let _ = self.state.compare_exchange(from as u32, to as u32, AcqRel, Relaxed);
    }
    /// The computer is gone.
    pub fn forget(&self) {
        self.change(State::Announced, State::Nothing);
        self.change(State::Coming, State::Nothing);
    }
}

/// The side of `usb`.
#[derive(Default)]
pub struct Receiver {
    head: [u8; 24], // the last that came
    count: usize,
    line: Line,
}

/// A line of text from the computer, for control.rs.
struct Line([u8; 300], usize);

impl Default for Line {
    fn default() -> Line {
        Line([0; 300], 0)
    }
}

impl Line {
    /// True at its end. What is no text starts it anew.
    fn push(&mut self, byte: u8) -> bool {
        match byte {
            b'\n' => return true,
            b' '..=b'~' if self.1 < self.0.len() => {
                self.0[self.1] = byte;
                self.1 += 1;
            }
            _ => self.1 = 0,
        }
        false
    }
}

impl Receiver {
    /// Handle what the computer sent, in pieces of any size: a new system, or lines of text for `command`.
    pub fn take(&mut self, header: &Header, memory: &mut [u8], mut data: &[u8], mut command: impl FnMut(&str)) {
        while let Some(&byte) = data.first() {
            match header.state() {
                State::Nothing => {
                    self.head.rotate_left(1);
                    self.head[23] = byte;
                    data = &data[1..];
                    if self.line.push(byte) {
                        let Line(line, length) = core::mem::take(&mut self.line);
                        command(core::str::from_utf8(&line[..length]).unwrap_or(""));
                    }
                    if self.head[..16] == MAGIC {
                        let word = |at: usize| u32::from_le_bytes(core::array::from_fn(|i| self.head[at + i]));
                        header.size.store(word(16), Relaxed);
                        header.sum.store(word(20), Relaxed);
                        *self = Receiver::default();
                        header.change(State::Nothing, State::Announced);
                    }
                }
                State::Coming => {
                    let size = memory.len().min(header.size.load(Relaxed) as usize);
                    let length = data.len().min(size.saturating_sub(self.count));
                    memory[self.count..self.count + length].copy_from_slice(&data[..length]);
                    self.count += length;
                    data = &data[length..];
                    if self.count >= size {
                        *self = Receiver::default();
                        header.change(State::Coming, State::Arrived);
                    }
                }
                _ => return, // too early or too late
            }
        }
    }
}
