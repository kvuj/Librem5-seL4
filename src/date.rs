//! Calendar dates. Days are counted from 1 January 1970.

pub const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
    "November", "December",
];
pub const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Date {
    pub year: i32,
    pub month: i32, // 1 to 12
    pub day: i32,
}

impl Date {
    /// Count years from 1 March, so that the leap day comes last.
    pub fn from_days(days: i32) -> Date {
        let days = days + 719_468; // from 1 March of year 0
        let era = days.div_euclid(146_097); // 400 years
        let n = days.rem_euclid(146_097);
        let year = (n - n / 1460 + n / 36_524 - n / 146_096) / 365;
        let n = n - (365 * year + year / 4 - year / 100);
        let m = (5 * n + 2) / 153;
        let month = if m < 10 { m + 3 } else { m - 9 };
        Date { year: era * 400 + year + (month <= 2) as i32, month, day: n - (153 * m + 2) / 5 + 1 }
    }

    pub const fn to_days(self) -> i32 {
        let year = self.year - (self.month <= 2) as i32;
        let (era, year) = (year.div_euclid(400), year.rem_euclid(400));
        let n = (153 * ((self.month + 9) % 12) + 2) / 5 + self.day - 1;
        era * 146_097 + year * 365 + year / 4 - year / 100 + n - 719_468
    }

    /// 0 is Monday.
    pub fn weekday(self) -> usize {
        (self.to_days() + 3).rem_euclid(7) as usize
    }

    /// The first day of the month `n` months later.
    pub fn add_months(self, n: i32) -> Date {
        let months = self.year * 12 + self.month - 1 + n;
        Date { year: months.div_euclid(12), month: months.rem_euclid(12) + 1, day: 1 }
    }

    pub fn days_in_month(self) -> i32 {
        self.add_months(1).to_days() - self.add_months(0).to_days()
    }
}
