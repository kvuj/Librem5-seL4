//! rustc --edition 2021 --test -O tests/rtc.rs -o build/rtc-test && build/rtc-test
#[path = "../src/date.rs"]
#[allow(dead_code)]
mod date;
#[path = "../src/rtc.rs"]
mod rtc;
use rtc::*;
use std::cell::RefCell;

#[test]
fn registers() {
    assert_eq!(encode(START), [0, 0, 0, 0, 4, 0x24, 0x12, 0x26]);
    assert_eq!(encode(START + 7 * 86400 + 23 * 3600 + 59 * 60 + 48), [0, 0x48, 0x59, 0x23, 4, 0x31, 0x12, 0x26]);
    for time in (START..START + 60 * 365 * 86400).step_by(86400 * 3 + 4567) {
        assert_eq!(decode(encode(time)), Some(time));
    }
}

#[test]
fn nonsense_is_no_time() {
    let good = encode(START + 12345);
    for (at, value) in [(1, 0x80), (1, 0x60), (2, 0x7a), (3, 0x24), (5, 0), (5, 0x32), (6, 0), (6, 0x13), (7, 0xff), (7, 0x25)] {
        let mut bad = good;
        bad[at] = value;
        assert_eq!(decode(bad), None, "{at} {value:x}");
    }
    assert_eq!((decode([0; 8]), decode([0xff; 8])), (None, None));
}

#[test]
fn goes_on_without_the_chip() {
    let mut clock = Clock::default();
    assert_eq!(clock.time(None, 5), 0);
    assert_eq!(clock.time(Some(START), 1_000_000), START);
    assert_eq!(clock.time(None, 1_999_999), START);
    assert_eq!(clock.time(None, 3_601_000_000), START + 3600);
    assert_eq!(clock.time(None, 7_201_000_000), START + 7200); // still from the last time that was known
    assert_eq!(clock.time(Some(START + 7199), 7_202_000_000), START + 7199); // the chip is right
    clock.set(START + 9, 0);
    assert_eq!(clock.time(None, 2_000_000), START + 11);
}

/// A chip that was interrupted with `left` bits of its byte to send, all 0. Then it waits for an answer, gets none, and stops.
#[test]
fn the_bus_is_freed() {
    for left in 0..=8 {
        let chip = RefCell::new((left, true, true, 0)); // bits, clock line, our side of the data line, stops
        let free = free_bus(
            |data, high| {
                let mut c = chip.borrow_mut();
                if data {
                    if c.1 && c.0 == 0 && high && !c.2 { c.3 += 1 }
                    c.2 = high;
                } else {
                    if c.1 && !high { c.0 = c.0.max(1) - 1 }
                    c.1 = high;
                }
            },
            || chip.borrow().0 == 0 && chip.borrow().2,
        );
        assert_eq!((free, chip.into_inner()), (true, (0, true, true, 1)), "{left}");
    }
    assert!(!free_bus(|_, _| {}, || false)); // a line that stays low
}
