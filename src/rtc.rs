//! The clock chip's registers, a clock that goes on when the chip does not answer, and how to free its bus.

use crate::date::Date;

/// The time after the chip was without power. Nothing earlier can be right.
pub const START: usize = Date { year: 2026, month: 12, day: 24 }.to_days() as usize * DAY;
const DAY: usize = 86400;
const STOPPED: u8 = 1 << 7; // in the seconds

/// Hundredths, seconds, minutes, hours, weekday, day, month, year; two decimal digits each.
pub type Registers = [u8; 8];

pub fn encode(time: usize) -> Registers {
    let date = Date::from_days((time / DAY) as i32);
    let two = |n: usize| (n / 10 << 4 | n % 10) as u8;
    let [day, month, year] = [date.day, date.month, date.year % 100].map(|n| two(n as usize));
    [0, two(time % 60), two(time / 60 % 60), two(time / 3600 % 24), date.weekday() as u8 + 1, day, month, year]
}

/// Seconds since 1970. None if the chip stands still or this can not be the time.
pub fn decode(r: Registers) -> Option<usize> {
    let number = |byte: u8, most: usize| {
        let (tens, ones) = ((byte >> 4) as usize, (byte & 15) as usize);
        (tens < 10 && ones < 10 && tens * 10 + ones <= most).then_some(tens * 10 + ones)
    };
    if r[1] & STOPPED != 0 {
        return None;
    }
    let seconds = number(r[1], 59)? + 60 * number(r[2] & 0x7f, 59)? + 3600 * number(r[3] & 0x3f, 23)?;
    let (day, month, year) = (number(r[5] & 0x3f, 31)?, number(r[6] & 0x1f, 12)?, number(r[7], 99)?);
    if day == 0 || month == 0 {
        return None;
    }
    let date = Date { year: 2000 + year as i32, month: month as i32, day: day as i32 };
    Some(date.to_days() as usize * DAY + seconds).filter(|time| *time >= START)
}

/// The last time that was known, and when that was in microseconds. The processor counts on from there.
#[derive(Default)]
pub struct Clock {
    known: Option<(usize, u64)>,
}

impl Clock {
    pub fn set(&mut self, time: usize, now_us: u64) {
        self.known = Some((time, now_us));
    }

    /// `chip` is what the chip says, if it says something useful. 0 if there never was a time.
    pub fn time(&mut self, chip: Option<usize>, now_us: u64) -> usize {
        match (chip, self.known) {
            (Some(time), _) => {
                self.set(time, now_us);
                time
            }
            (None, Some((time, at))) => time + ((now_us - at) / 1_000_000) as usize,
            (None, None) => 0,
        }
    }
}

/// A chip that was interrupted while it was sending holds the data line low, until it has sent the rest of
/// its byte. `line(data, high)` pulls the clock or data line low or lets it go; `is_high` is the data line.
pub fn free_bus(mut line: impl FnMut(bool, bool), is_high: impl Fn() -> bool) -> bool {
    const CLOCK: bool = false;
    const DATA: bool = true;
    line(DATA, true);
    line(CLOCK, true);
    for _ in 0..9 {
        if is_high() {
            break;
        }
        line(CLOCK, false);
        line(CLOCK, true);
    }
    // Stop: the data line rises while the clock line is high.
    line(CLOCK, false);
    line(DATA, false);
    line(CLOCK, true);
    line(DATA, true);
    is_high()
}
