//! Where the phone is: what the GPS chip says (NMEA 0183, lines of text), and what the GUI and the GPS program tell
//! each other through shared memory. The reading has no hardware, so it is tested on a computer (tests/gps.rs).

use core::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering::*};

const ADDR: usize = 0x9100_4000; // same address in both PDs

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fix {
    pub north: f64, // degrees
    pub east: f64,
    pub meters: u32, // about so exact
}

/// Collects the letters of the chip and understands the lines that matter.
pub struct Reader {
    line: [u8; 100],
    length: usize,
    heard: u32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct News {
    pub fix: Option<Fix>,
    /// Satellites with a signal.
    pub heard: u32,
}

impl Reader {
    pub const NEW: Reader = Reader { line: [0; 100], length: 0, heard: 0 };

    /// The next letter. Once a second there is news.
    pub fn letter(&mut self, letter: u8) -> Option<News> {
        match letter {
            b'$' => self.length = 0,
            b'\n' | b'\r' => {
                let length = core::mem::replace(&mut self.length, 0);
                let line = self.line;
                return self.understand(checked(line.get(..length)?)?);
            }
            _ => {
                // What is too long is not a line. It fails at its end.
                if let Some(to) = self.line.get_mut(self.length) {
                    *to = letter;
                }
                self.length += 1;
            }
        }
        None
    }

    fn understand(&mut self, line: &str) -> Option<News> {
        // Two letters say which satellites, three what it is.
        let kind = line.get(2..5)?;
        let field = |i| line.split(',').nth(i).unwrap_or("");
        match kind {
            // Up to four satellites in each line, the last number of each is its signal.
            "GSV" => self.heard += (0..4).filter(|i| field(7 + i * 4).parse::<u32>().is_ok_and(|signal| signal > 0)).count() as u32,
            "GGA" => {
                let known = matches!(field(6).parse::<u32>(), Ok(1..=5));
                let fix = known.then(|| {
                    let (north, east) = (degrees(field(2), field(3), 90.0)?, degrees(field(4), field(5), 180.0)?);
                    // How the satellites stand makes the usual error of some meters larger.
                    let spread = field(8).parse::<f64>().unwrap_or(10.0).clamp(1.0, 100.0);
                    Some(Fix { north, east, meters: (spread * 5.0) as u32 })
                });
                return Some(News { fix: fix.flatten(), heard: core::mem::take(&mut self.heard) });
            }
            _ => {}
        }
        None
    }
}

/// The line without its checksum, if that is right.
fn checked(line: &[u8]) -> Option<&str> {
    let line = core::str::from_utf8(line).ok()?;
    let (text, sum) = line.split_once('*')?;
    (u8::from_str_radix(sum, 16) == Ok(text.bytes().fold(0, |sum, letter| sum ^ letter))).then_some(text)
}

/// "4807.038" and "S" are 48 degrees and 7.038 minutes to the south.
fn degrees(number: &str, side: &str, most: f64) -> Option<f64> {
    let whole = number.find('.').unwrap_or(number.len()).checked_sub(2)?;
    let value = number.get(..whole)?.parse::<f64>().ok()? + number.get(whole..)?.parse::<f64>().ok()? / 60.0;
    let value = match side {
        "N" | "E" => value,
        "S" | "W" => -value,
        _ => return None,
    };
    (value.abs() <= most).then_some(value)
}

#[repr(C)]
pub struct Shared {
    wanted: AtomicU32, // from the GUI; the rest is from the GPS program
    count: AtomicU32,
    known: AtomicU32,
    north: AtomicU64,
    east: AtomicU64,
    meters: AtomicU32,
    heard: AtomicU32,
}

pub fn shared() -> &'static Shared {
    unsafe { &*(ADDR as *const Shared) }
}

impl Shared {
    pub fn set_wanted(&self, wanted: bool) {
        self.wanted.store(wanted as u32, Release);
    }
    pub fn wanted(&self) -> bool {
        self.wanted.load(Acquire) != 0
    }

    /// The GUI has a lower priority, so it could see half of this. `count` tells.
    pub fn set(&self, news: News) {
        if let Some(fix) = news.fix {
            self.north.store(fix.north.to_bits(), Relaxed);
            self.east.store(fix.east.to_bits(), Relaxed);
            self.meters.store(fix.meters, Relaxed);
        }
        self.heard.store(news.heard, Relaxed);
        self.known.store(news.fix.is_some() as u32, Relaxed);
        self.count.fetch_add(1, Release);
    }
    /// 0 for the count: nothing was heard since it was switched on.
    pub fn get(&self) -> (u32, News) {
        loop {
            let count = self.count.load(Acquire);
            let place = |number: &AtomicU64| f64::from_bits(number.load(Relaxed));
            let fix = Fix { north: place(&self.north), east: place(&self.east), meters: self.meters.load(Relaxed) };
            let news = News { fix: (self.known.load(Relaxed) != 0).then_some(fix), heard: self.heard.load(Relaxed) };
            fence(Acquire);
            if count == self.count.load(Relaxed) {
                return (count, news);
            }
        }
    }
    pub fn forget(&self) {
        self.known.store(0, Relaxed);
        self.heard.store(0, Relaxed);
        self.count.store(0, Release);
    }
}
