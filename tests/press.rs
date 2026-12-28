//! rustc --edition 2021 --test -O tests/press.rs -o build/press-test && build/press-test
#[path = "../src/press.rs"]
mod press;
use press::{Press, Presses};
use std::cell::Cell;

/// Presses with a start and an end, in microseconds. The contact bounces for 12 ms at both.
fn kinds(presses: &[(u64, u64)]) -> Vec<Press> {
    let time = Cell::new(0);
    let down = |at: u64| presses.iter().any(|&(from, to)| (from..to + 12_000).contains(&at) && ((from + 12_000..to).contains(&at) || at / 1000 % 3 == 0));
    let mut logic = Presses::default();
    let (mut found, mut was_down) = (vec![], false);
    time.set(500_000);
    while time.get() < 20_000_000 {
        let is_down = down(time.get());
        if is_down && !was_down {
            let now = || { time.set(time.get() + 100); time.get() };
            let press = logic.interrupt(now, true, || down(time.get()));
            if press != Press::None { found.push(press) }
        }
        was_down = down(time.get());
        time.set(time.get() + 100);
    }
    found
}

#[test]
fn a_second_makes_it_a_long_press() {
    use Press::*;
    let at = |start: u64, length: u64| (start * 1000, (start + length) * 1000);
    assert_eq!(kinds(&[at(1000, 80), at(3000, 900), at(6000, 1100), at(9000, 3000), at(14000, 60)]), [Short, Short, Long, Long, Short]);
    assert_eq!(kinds(&[at(1000, 1500), at(2900, 100)]), [Long, Short]);
}

/// The button's bit and its interrupt, in steps of 1 ms. Every press bounces for a while, and with
/// `unlucky` the bit is set again between clearing and reading it.
fn count(presses: &[u64], unlucky: bool, gives_up: bool) -> Vec<u64> {
    let (mut set, mut on, mut found) = (false, true, vec![]);
    let mut logic = Presses::default();
    let mut free = 0; // waiting for the button takes time
    for ms in 1000..30_000u64 {
        let bouncing = presses.iter().any(|&p| (p..p + 12).contains(&ms) && (ms - p) % 3 == 0);
        set |= bouncing;
        if set && on && ms >= free {
            set = unlucky && bouncing;
            if gives_up && set {
                on = false; // what the program did before: off for good, and no press
                continue;
            }
            // As if the phone could not tell whether the button is still down.
            let time = Cell::new(ms * 1000);
            let now = || { time.set(time.get() + 1); time.get() };
            if logic.interrupt(now, !set, || false) == Press::Short { found.push(ms); }
            free = time.get() / 1000 + 1;
            on = !logic.stuck;
        }
        if ms % 1000 == 999 && logic.tick(|| { set = false; true }) { on = true; }
    }
    found
}

#[test]
fn every_press_counts_once() {
    let presses: Vec<u64> = (0..12).map(|i| 1100 + i * 2137).collect();
    for unlucky in [false, true] {
        assert_eq!(count(&presses, unlucky, false), presses);
    }
    assert!(count(&presses, true, true).len() < presses.len()); // the test does notice the old fault
    assert_eq!(count(&[2000, 2400, 2800], false, false), [2000, 2400, 2800]);
}

#[test]
fn a_bit_that_never_clears_does_not_hog_the_processor() {
    let mut logic = Presses::default();
    let time = Cell::new(1_000_000);
    assert_eq!(logic.interrupt(|| { time.set(time.get() + 1); time.get() }, false, || false), Press::Short);
    assert!((0..100).all(|_| !logic.tick(|| false)));
    assert!(logic.tick(|| true) && !logic.tick(|| true));
}
