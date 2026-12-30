//! rustc --edition 2021 --test -O tests/sound.rs -o build/sound-test && build/sound-test
#![allow(dead_code)]
#[path = "../src/sound.rs"]
mod sound;
use sound::*;

/// Two clocks, one of them off by `parts` in a million, for a minute, 32 frames at a time.
fn minute(parts: i64) -> (Vec<u32>, usize) {
    let (mut pipe, mut out, mut given, mut taken) = (Pipe::NEW, Vec::new(), 0u32, 0);
    for step in 0..60 * RATE as i64 / 32 {
        for _ in 0..32 {
            given += 1;
            pipe.put(given);
        }
        while taken < step * 32 * (1_000_000 + parts) / 1_000_000 {
            taken += 1;
            out.push(pipe.get(taken as usize));
        }
    }
    (out, pipe.changed)
}

#[test]
fn clocks_that_differ() {
    for parts in [0, 100, -100, 500, -500] {
        let (out, changed) = minute(parts);
        let sound = &out[out.iter().position(|&frame| frame != 0).unwrap()..];
        assert!(sound.windows(2).all(|two| two[1] - two[0] <= 2), "{parts}: a gap");
        let differ = 60 * RATE * parts.unsigned_abs() as usize / 1_000_000;
        assert!(changed <= differ + 200, "{parts}: {changed} of {differ}");
        // The way is short: not later than 10 ms.
        assert!(60 * RATE as u32 - sound.last().unwrap() < 480, "{parts}");
    }
}

#[test]
fn starts_again_after_a_pause() {
    let mut pipe = Pipe::NEW;
    (0..200).for_each(|_| pipe.put(5));
    let got: Vec<u32> = (0..2000).map(|i| pipe.get(i)).collect();
    assert_eq!((got[0], got[1999]), (5, 0));
    (0..100).for_each(|_| pipe.put(6));
    assert_eq!(pipe.get(1), 0); // first a little store
    (0..100).for_each(|_| pipe.put(6));
    assert_eq!(pipe.get(2), 6);
}

#[test]
fn the_bell() {
    let sound: Vec<i16> = (0..2 * RATE).map(|i| bell(i) as i16).collect();
    assert_eq!(sound.iter().map(|s| s.unsigned_abs()).max(), Some(10000));
    let turns = sound[..RATE / 16].windows(2).filter(|two| two[0] < 0 && two[1] >= 0).count();
    assert!((54..=56).contains(&turns), "{turns}"); // 880 Hz
    assert!(sound[RATE..].iter().all(|&s| s == 0));
}

#[test]
fn the_chip_gives_the_right_clock() {
    for (divides, by) in [(0, 1), (1, 2), (2, 4)] {
        let (register, value) = bit_clock(divides << 1);
        let divider = [1, 0, 2, 3, 4, 0, 6, 8, 0, 12, 16, 24, 0, 32, 32, 32][value as usize & 15];
        assert_eq!((register, 24_576_000 / by / divider, value & 0x820), (8, RATE * 32, 0x820));
    }
}
