//! rustc --edition 2021 --test -O tests/touch.rs -o build/touch-test && build/touch-test
#[path = "../src/input.rs"]
#[allow(dead_code)]
mod input;
use input::{Fingers, Kind::*, Touch};

/// What the chip says about up to two fingers: number, x, y.
fn chip(fingers: &[(u8, i32, i32)]) -> [u8; 13] {
    let mut r = [0xff; 13];
    r[2] = fingers.len() as u8;
    for (i, &(id, x, y)) in fingers.iter().enumerate() {
        r[3 + i * 6..][..4].copy_from_slice(&[0x80 | (x >> 8) as u8, x as u8, id << 4 | (y >> 8) as u8, y as u8]);
    }
    r
}

#[test]
fn the_first_finger_may_go_first() {
    let mut fingers = Fingers::default();
    let mut say = |now: &[(u8, i32, i32)]| fingers.read(&chip(now)).into_iter().flatten().map(|Touch { kind, x, y }| (kind, x, y)).collect::<Vec<_>>();
    assert_eq!(say(&[]), []);
    assert_eq!(say(&[(0, 100, 200)]), [(Down, 100, 200)]);
    assert_eq!(say(&[(0, 101, 200), (1, 600, 1300)]), [(Move, 101, 200), (Second, 600, 1300)]);
    assert_eq!(say(&[(1, 590, 1300), (0, 110, 210)]), [(Move, 110, 210), (Second, 590, 1300)]); // the other way around
    // The map goes on from the place in SecondUp: it must be where the finger is that is left.
    assert_eq!(say(&[(1, 580, 1290)]), [(SecondUp, 580, 1290), (Move, 580, 1290)]);
    assert_eq!(say(&[(1, 570, 1280)]), [(Move, 570, 1280)]);
    // The number is free again.
    assert_eq!(say(&[(0, 50, 60), (1, 570, 1280)]), [(Move, 570, 1280), (Second, 50, 60)]);
    assert_eq!(say(&[(1, 571, 1281)]), [(SecondUp, 571, 1281), (Move, 571, 1281)]);
    assert_eq!(say(&[]), [(Up, 571, 1281)]);
    assert_eq!(say(&[]), []);
}

#[test]
fn a_finger_that_is_lifted_does_not_count() {
    let mut fingers = Fingers::default();
    fingers.read(&chip(&[(0, 100, 200), (1, 600, 1300)]));
    let mut r = chip(&[(0, 100, 200), (1, 610, 1310)]);
    r[3] = 0x40; // lifted
    assert_eq!(fingers.read(&r), [Some(Touch { kind: SecondUp, x: 610, y: 1310 }), Some(Touch { kind: Move, x: 610, y: 1310 }), None]);
}
