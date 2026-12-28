//! rustc --edition 2021 --test -O tests/date.rs -o build/date-test && build/date-test
#[path = "../src/date.rs"]
#[allow(dead_code)]
mod date;
use date::Date;

/// Walk through every day from 1970 to 2399 with a plain day by day calendar.
#[test]
fn every_day() {
    let (mut y, mut m, mut d) = (1970, 1, 1);
    for n in 0..157_000 {
        let date = Date { year: y, month: m, day: d };
        assert_eq!(Date::from_days(n), date);
        assert_eq!(date.to_days(), n);
        assert_eq!(date.weekday(), (n as usize + 3) % 7); // 1 January 1970 was a Thursday
        let leap = y % 4 == 0 && y % 100 != 0 || y % 400 == 0;
        let length = [31, 28 + leap as i32, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][m as usize - 1];
        assert_eq!(date.days_in_month(), length);
        d += 1;
        if d > length { (d, m) = (1, m + 1) }
        if m > 12 { (m, y) = (1, y + 1) }
    }
}

#[test]
fn months() {
    let d = Date { year: 2026, month: 12, day: 24 };
    assert_eq!(d.weekday(), 3); // Thursday
    assert_eq!(d.add_months(1), Date { year: 2027, month: 1, day: 1 });
    assert_eq!(d.add_months(-12), Date { year: 2025, month: 12, day: 1 });
}
