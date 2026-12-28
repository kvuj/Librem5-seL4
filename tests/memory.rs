//! The speed of the memory, with a firmware that behaves like dram.c in TF-A.
#[path = "../src/memory.rs"]
mod memory;

use std::cell::RefCell;

fn firmware<'a>(speeds: &'a [usize], changes: &'a RefCell<Vec<usize>>) -> impl Fn([usize; 4]) -> usize + 'a {
    move |[service, what, number, _]| match (service, what) {
        (0xc200_0004, 0x10) => speeds.len(),
        (0xc200_0004, 0x11) => speeds.get(number).copied().unwrap_or(-3i32 as u32 as usize),
        (0xc200_0004, 0..=3) => {
            assert_eq!(number, 1); // it waits for ever for processors that are off
            changes.borrow_mut().push(what);
            0
        }
        _ => usize::MAX,
    }
}

#[test]
fn the_lowest_speed_that_is_enough() {
    let none = RefCell::new(vec![]);
    for (speeds, want) in [
        (&[3200, 400, 100][..], Some((400, 1))), // 800, 100 and 25 MHz, from the phone's device tree
        (&[3200, 667, 100], Some((667, 1))),
        (&[3200, 667, 400, 100], Some((400, 2))),
        (&[3200, 100], None),
        (&[3200, 3200], None),
        (&[3200], None),
        (&[], None),
    ] {
        assert_eq!(memory::slow(firmware(speeds, &none)), want);
    }
    for unknown in [usize::MAX, u32::MAX as usize, 5] {
        assert_eq!(memory::slow(|_| unknown), None);
    }
    assert!(none.borrow().is_empty()); // asking changes nothing
}

#[test]
fn there_and_back() {
    let changes = RefCell::new(vec![]);
    let firmware = firmware(&[3200, 400, 100], &changes);
    assert!(memory::change(&firmware, 1) && memory::change(&firmware, 0));
    assert_eq!(*changes.borrow(), [1, 0]);
    assert!(!memory::change(|_| usize::MAX, 1));
}
