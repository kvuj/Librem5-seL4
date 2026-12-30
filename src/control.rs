//! USB debugging: the computer controls the phone (tools/phone.py). It sends lines like
//! `7 down 360 700`: a number for the answer, then what to do. Most of it is done by another program,
//! which gets the rest of the line: `8 ask gui state`. Answers go out between the letters of the log, in pieces
//! that start with the byte 1, see `Session::piece`.
//!
//! The computer can do what fingers can, so a passcode still protects the phone. It never gets
//! files, and of the memory only registers of devices.

use crate::gfx::{HEIGHT, WIDTH};
use crate::input::{remote, Kind, Touch};
use crate::log::{self, shared, CHANNEL};
use crate::rt::{has_channel, name, notify, now_us, ticks_to_us};
use crate::update::{Header, Receiver};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU32, Ordering::*};

pub const LINE: usize = 256;
pub const ANSWER: usize = 0x4000;

/// One request to a program, and its answer. `state` says whose turn it is.
#[repr(C)]
pub struct Control {
    state: AtomicU32,
    number: AtomicU32,
    length: AtomicU32, // of the request
    answered: AtomicU32, // letters of the answer
    failed: AtomicU32,
    request: UnsafeCell<[u8; LINE]>, // the program, a space, what it shall do
    answer: UnsafeCell<[u8; ANSWER]>,
}

const NONE: u32 = 0;
const ASKED: u32 = 1;
const ANSWERED: u32 = 2;

/// The programs that can be asked, with their channel in `usb`.
const PROGRAMS: [(&str, usize); 13] =
    [("gui", 1), ("touch", 2), ("storage", 3), ("wifi", 4), ("display", 5), ("clock", 6), ("power", 7), ("button", 8), ("maps", 9), ("gps", 11), ("camera", 12), ("modem", 13), ("sound", 14)];

// ---- The side of the programs ----

/// What this program is asked, if it is its turn, with the number for `Answer`.
pub fn asked() -> Option<(u32, &'static str)> {
    let control = &shared().control;
    if !has_channel(CHANNEL) || control.state.load(Acquire) != ASKED {
        return None;
    }
    let request = unsafe { &(&*control.request.get())[..control.length.load(Relaxed) as usize] };
    let (program, what) = core::str::from_utf8(request).ok()?.split_once(' ')?;
    (program == name()).then_some((control.number.load(Relaxed), what))
}

/// An answer. It may come later than the next request; then it goes nowhere.
pub struct Answer(u32);

impl Answer {
    pub fn to(number: u32) -> Answer {
        shared().control.answered.store(0, Relaxed);
        Answer(number)
    }
    fn is_wanted(&self) -> bool {
        let control = &shared().control;
        control.state.load(Acquire) == ASKED && control.number.load(Relaxed) == self.0
    }
    pub fn add(&mut self, bytes: &[u8]) {
        let control = &shared().control;
        let at = control.answered.load(Relaxed) as usize;
        if self.is_wanted() && at + bytes.len() <= ANSWER {
            unsafe { (&mut *control.answer.get())[at..at + bytes.len()].copy_from_slice(bytes) };
            control.answered.store((at + bytes.len()) as u32, Relaxed);
        }
    }
    pub fn done(self, good: bool) {
        if self.is_wanted() {
            shared().control.failed.store(!good as u32, Relaxed);
            shared().control.state.store(ANSWERED, Release);
            log::wake();
        }
    }
}

impl Write for Answer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.add(s.as_bytes());
        Ok(())
    }
}

/// A number, also like 0x30380000.
pub fn number(word: Option<&str>) -> Option<usize> {
    let word = word?;
    match word.strip_prefix("0x") {
        Some(hex) => usize::from_str_radix(hex, 16).ok(),
        None => word.parse().ok(),
    }
}

/// What every program can do with the devices that it has: read and write registers, and read from chips
/// on its bus. A wrong address stops the program, so the computer looks in the system file first.
/// False if the program itself has to look.
pub fn serve() -> bool {
    const REGISTERS: core::ops::Range<usize> = 0x3000_0000..0x4000_0000;
    let Some((id, what)) = asked() else { return false };
    let mut words = what.split(' ');
    let verb = words.next();
    let numbers: [Option<usize>; 4] = core::array::from_fn(|_| number(words.next()));
    let mut answer = Answer::to(id);
    let good = match (verb, numbers) {
        (Some("peek"), [Some(at), count, ..]) if at % 4 == 0 && REGISTERS.contains(&at) => {
            for at in (at..REGISTERS.end).step_by(4).take(count.unwrap_or(1).min(1024)) {
                let _ = write!(answer, "{:08x} ", unsafe { (at as *const u32).read_volatile() });
            }
            true
        }
        (Some("poke"), [Some(at), Some(value), ..]) if at % 4 == 0 && REGISTERS.contains(&at) => {
            crate::println!("{}: USB debugging writes {value:#x} to {at:#x}", name());
            unsafe { (at as *mut u32).write_volatile(value as u32) };
            let _ = write!(answer, "{:08x}", unsafe { (at as *const u32).read_volatile() });
            true
        }
        (Some("i2c"), [Some(chip), Some(register), Some(count), _]) => {
            use crate::imx::{I2C1, I2C3, I2C4};
            let bus = [("clock", I2C1), ("touch", I2C3), ("power", I2C4)].into_iter().find(|(program, _)| *program == name());
            let mut bytes = [0; 64];
            let bytes = &mut bytes[..count.clamp(1, 64)];
            let read = bus.is_some_and(|(_, bus)| bus.read(chip as u8, register as u8, bytes).is_ok());
            bytes.iter().for_each(|byte| _ = write!(answer, "{byte:02x} "));
            read
        }
        (Some("peek" | "poke" | "i2c"), _) => false,
        _ => return false,
    };
    answer.done(good);
    true
}

// ---- The side of `usb` ----

#[derive(Default)]
enum Job {
    #[default]
    None,
    /// Another program works on it, then its answer is sent from here on.
    Asked(usize),
    /// The picture on the screen, from this pixel on.
    Screen(usize),
    /// The log, from here to there.
    Log(u32, u32),
    Work(usize),
    Done(&'static str, bool),
}

/// The computer at the other end.
#[derive(Default)]
pub struct Session {
    sent: u32, // position in the log
    receiver: Receiver,
    id: u8,
    job: Job,
    number: u32,
}

const PICTURE: usize = 0x9000_0000; // the visible one
const PIXELS: usize = (WIDTH * HEIGHT) as usize;
const HEAD: usize = 5;
const MORE: u8 = 0;
const LAST: u8 = 1;
const FAILED: u8 = 2;

impl Session {
    pub fn new() -> Session {
        Session { sent: shared().last(0x8000), ..Session::default() }
    }

    /// Handle what the computer sent.
    pub fn take(&mut self, header: &Header, memory: &mut [u8], data: &[u8]) {
        let mut receiver = core::mem::take(&mut self.receiver);
        receiver.take(header, memory, data, |line| self.command(line));
        self.receiver = receiver;
    }

    /// Do what the computer wants. It waits for the answer before it asks again.
    fn command(&mut self, line: &str) {
        let mut words = line.split(' ');
        let Some(id) = words.next().and_then(|id| id.parse().ok()) else { return };
        self.id = id;
        shared().control.state.store(NONE, Release); // nobody waits for an older answer
        let verb = words.next().unwrap_or("");
        let kind = match verb {
            "down" => Some(Kind::Down),
            "move" => Some(Kind::Move),
            "up" => Some(Kind::Up),
            "second" => Some(Kind::Second),
            "seconds" => Some(Kind::SecondUp),
            _ => None,
        };
        self.job = match (verb, kind) {
            ("screen", _) => Job::Screen(0),
            ("log", _) => Job::Log(shared().last(log::SIZE), shared().length()),
            ("work", _) => Job::Work(0),
            ("ask", _) => match line.split_once(" ask ") {
                Some((_, request)) if self.ask(request) => Job::Asked(0),
                _ => Job::Done("no such program", false),
            },
            (_, Some(kind)) => match (number(words.next()), number(words.next())) {
                (Some(x), Some(y)) if x < WIDTH as usize && y < HEIGHT as usize => {
                    remote().push(Touch { kind, x: x as i32, y: y as i32 });
                    notify(PROGRAMS[0].1);
                    Job::Done("", true)
                }
                _ => Job::Done("not on the screen", false),
            },
            _ => Job::Done("unknown", false),
        };
    }

    fn ask(&mut self, request: &str) -> bool {
        let Some((_, channel)) = PROGRAMS.into_iter().find(|(name, _)| request.split(' ').next() == Some(name)) else { return false };
        if request.len() > LINE || !has_channel(channel) {
            return false;
        }
        let control = &shared().control;
        unsafe { (&mut *control.request.get())[..request.len()].copy_from_slice(request.as_bytes()) };
        control.length.store(request.len() as u32, Relaxed);
        control.answered.store(0, Relaxed);
        self.number = self.number.wrapping_add(1);
        control.number.store(self.number, Relaxed);
        control.state.store(ASKED, Release);
        notify(channel);
        true
    }

    /// The next bytes for the computer, 0 if there is nothing to say.
    pub fn next(&mut self, out: &mut [u8]) -> usize {
        match self.piece(&mut out[HEAD..]) {
            Some((length, kind)) => {
                out[0] = 1;
                out[1..3].copy_from_slice(&(length as u16).to_le_bytes());
                (out[3], out[4]) = (self.id, kind);
                if kind != MORE {
                    self.job = Job::None;
                }
                HEAD + length
            }
            None => shared().read(&mut self.sent, out),
        }
    }

    /// A piece of the answer, its length, and if it is the last.
    fn piece(&mut self, out: &mut [u8]) -> Option<(usize, u8)> {
        let control = &shared().control;
        let last = |is_last, length| Some((length, if is_last { LAST } else { MORE }));
        match &mut self.job {
            Job::None => None,
            Job::Done(why, good) => {
                out[..why.len()].copy_from_slice(why.as_bytes());
                Some((why.len(), if *good { LAST } else { FAILED }))
            }
            Job::Asked(at) => {
                if control.state.load(Acquire) != ANSWERED {
                    return None;
                }
                let answer = unsafe { &(&*control.answer.get())[*at..control.answered.load(Relaxed) as usize] };
                let length = answer.len().min(out.len());
                out[..length].copy_from_slice(&answer[..length]);
                *at += length;
                match length == answer.len() {
                    true if control.failed.load(Relaxed) != 0 => Some((length, FAILED)),
                    is_last => last(is_last, length),
                }
            }
            Job::Log(from, end) => {
                let left = end.saturating_sub(*from) as usize;
                let most = left.min(out.len());
                let length = shared().read(from, &mut out[..most]);
                last(*from >= *end || length == 0, length)
            }
            // How often the same color follows, minus one, and the color.
            Job::Screen(at) => {
                let pixels = unsafe { core::slice::from_raw_parts(PICTURE as *const u32, PIXELS) };
                let mut length = 0;
                while *at < PIXELS && length + 4 <= out.len() {
                    let color = pixels[*at] & 0xff_ffff;
                    let count = pixels[*at..].iter().take(256).take_while(|&&pixel| pixel & 0xff_ffff == color).count();
                    out[length] = count.wrapping_sub(1) as u8;
                    out[length + 1..length + 4].copy_from_slice(&color.to_be_bytes()[1..]);
                    length += 4;
                    *at += count.max(1);
                }
                last(*at >= PIXELS, length)
            }
            // The time since the start, then a line for each program: microseconds, wakes.
            Job::Work(i) => {
                let mut line = Buffer::<96>::new();
                match *i {
                    0 => _ = writeln!(line, "time {} 0", now_us()),
                    n => {
                        let Some((name, busy, wakes)) = shared().programs().nth(n - 1) else { return last(true, 0) };
                        let name = core::str::from_utf8(&name).unwrap_or("?").trim_end_matches('\0');
                        let _ = writeln!(line, "{name} {} {wakes}", ticks_to_us(busy));
                    }
                }
                *i += 1;
                let text = line.as_str().as_bytes();
                out[..text.len()].copy_from_slice(text);
                last(false, text.len())
            }
        }
    }
}

/// When is there enough that is new in the log to save it? `usb` wakes for each line, so it asks then.
#[derive(Default)]
pub struct Saver {
    saved: u32, // how long the log was then
    time: u64,
}

impl Saver {
    pub fn is_due(&mut self) -> bool {
        const MUCH: u32 = 0x8000;
        const LONG: u64 = 600_000_000; // ten minutes
        let new = shared().length().wrapping_sub(self.saved);
        let due = new > MUCH || new > 0 && now_us() - self.time > LONG;
        if due {
            (self.saved, self.time) = (shared().length(), now_us());
            shared().ask_to_save();
        }
        due
    }
}

/// Text of a limited length. What does not fit is cut off.
pub struct Buffer<const N: usize> {
    text: [u8; N],
    length: usize,
}

impl<const N: usize> Buffer<N> {
    pub const fn new() -> Self {
        Buffer { text: [0; N], length: 0 }
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.text[..self.length]).unwrap_or("?")
    }
}

impl<const N: usize> Write for Buffer<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut room = s.len().min(N - self.length);
        while !s.is_char_boundary(room) {
            room -= 1;
        }
        self.text[self.length..self.length + room].copy_from_slice(&s.as_bytes()[..room]);
        self.length += room;
        Ok(())
    }
}
