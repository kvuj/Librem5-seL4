//! rustc --edition 2021 --test -O tests/charger.rs -o build/charger-test && build/charger-test
#[path = "../src/charger.rs"]
mod charger;
use charger::{cable, choose, device_only, enough, gauge, is_reversed, usb_c_needs, wanted, Charge, Charge::*, COUNT, ORDER, ROLES};

/// The limits, read from the registers as the chip's data sheet says.
fn limits(r: [u8; COUNT]) -> (bool, u32, u32, u32) {
    let bits = |at: usize, low: u32, count: u32| r[at] as u32 >> low & ((1 << count) - 1);
    (bits(3, 4, 1) == 1, bits(4, 0, 7) * 64, 3840 + bits(6, 2, 6) * 16, 100 + bits(0, 0, 6) * 50)
}

/// Whatever is in the registers, also what the owner's phone had after 40 seconds.
#[test]
fn never_above_the_limits() {
    let phone = [0x5c, 0x05, 0x20, 0x3e, 0x20, 0x13, 0x5e, 0x9d, 0x03];
    let mut seed = 1u64;
    for i in 0..200_000 {
        let now = if i == 0 { phone } else {
            core::array::from_fn(|_| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 56) as u8 })
        };
        for (charge, current, voltage) in [(Off, 512, 4096), (Gentle, 512, 4096), (Full, 1472, 4192)] {
            let allowed = [0, 500, 900, 1500, 3000, 99999][i % 6];
            let new = wanted(now, charge, false, allowed);
            let (on, milliamperes, millivolts, from_cable) = limits(new);
            assert_eq!((on, milliamperes, millivolts), (charge != Off, current, voltage));
            assert_eq!(from_cable as usize, allowed.clamp(100, 1500));
            assert_eq!(new[0] >> 7, 0); // the cable is used
            assert_eq!(new[2] & 0x1f, 0); // no 9 or 12 V, no search for more current on the wires
            assert_eq!(new[3] & 0xa0, 0); // no load on the battery, and no power for others
            assert_eq!(new[4] >> 7, 0); // no pulses that ask for more voltage
            assert_eq!(new[7] & 0xb8, 0x88); // ends, has a time limit, no timer that undoes this
            assert_eq!(new[8], 0); // slows down at 60 C, no extra voltage
            assert_eq!(new[1], now[1]);
            assert_eq!(wanted(new, charge, false, allowed), new);
        }
    }
    let changed: Vec<usize> = (0..COUNT).filter(|&i| i != 1).collect();
    let mut order = ORDER.to_vec();
    assert_eq!((order[0], order[7]), (7, 3));
    order.sort();
    assert_eq!(order, changed);
}

#[test]
fn what_the_cable_allows() {
    assert_eq!([0, 1, 5, 9].map(|status| cable(status, 0)), [500, 500, 1500, 3000]);
    assert_eq!(cable(4, 0), 500); // not connected
    assert_eq!(cable(13, 100 << 10 | 90), 900); // agreed: 5 V, 0.9 A
    assert_eq!(cable(13, 2 << 30 | 300), 3000);
    assert_eq!(cable(13, 1 << 30 | 300), 500); // in watts: not used, so be careful
}

#[test]
fn temperature() {
    for was in [Off, Gentle, Full] {
        for celsius in -40..120 {
            let now = choose(was, celsius, 3900);
            let most = if (10..45).contains(&celsius) { Full } else if (1..50).contains(&celsius) { Gentle } else { Off };
            assert!(now <= most, "{was:?} {celsius} {now:?}");
            assert_eq!(choose(now, celsius, 3900), now); // it stays
        }
        for millivolts in [0, 2499, 4300, 5000] {
            assert_eq!(choose(was, 25, millivolts), Off);
        }
        assert_eq!(choose(was, 25, 3900), Full);
    }
    let steps = |start: Charge, list: &[i32]| list.iter().fold((start, vec![]), |(was, mut all), &c| {
        let now = choose(was, c, 3900);
        all.push(now);
        (now, all)
    }).1;
    assert_eq!(steps(Full, &[44, 45, 44, 42, 41, 44]), [Full, Gentle, Gentle, Gentle, Full, Full]);
    assert_eq!(steps(Gentle, &[49, 50, 49, 47, 46, 41]), [Gentle, Off, Off, Off, Gentle, Full]);
    assert_eq!(steps(Full, &[9, 0, 1, 3, 4, 12, 13]), [Gentle, Off, Off, Off, Gentle, Gentle, Full]);
    assert_eq!(choose(Off, 43, 3900), Gentle); // a warm phone that was just switched on
}

#[test]
fn slow_is_only_less_current() {
    for charge in [Off, Gentle, Full] {
        let (normal, slow) = (wanted([0; COUNT], charge, false, 1500), wanted([0; COUNT], charge, true, 1500));
        assert_eq!(limits(slow), (limits(normal).0, 512, limits(normal).2, 1500));
    }
}

/// Only the three bits for the parts change, and only if the chip answers as its manual says.
#[test]
fn the_phone_is_always_the_device() {
    for parts in 0..8u8 {
        let mut now: [u8; ROLES] = std::array::from_fn(|i| 0xa8 ^ i as u8 * 37);
        (now[0], now[1]) = (17, 0xe8 | parts);
        let mut want = now;
        want[1] = 0xe8;
        assert_eq!(device_only(now), (parts != 0).then_some(want));
        for count in (0..=255).filter(|&count| count != 17) { now[0] = count; assert_eq!(device_only(now), None) }
    }
    // Seen on the phone: charging and connected to a Mac, and with the wrong part.
    assert_eq!([0x0d, 0x6d].map(is_reversed), [false, true]);
    assert_eq!([0x00, 0x08, 0x20, 0x1d, 0x4d, 0x7d].map(is_reversed), [false, false, false, false, false, true]);
}

#[test]
fn the_usb_c_chip_keeps_running() {
    // Seen on the phone: 1d after a start from the cable's power.
    assert_eq!(usb_c_needs(b'A', 0x1d), Some(b"DBfg"));
    assert_eq!(usb_c_needs(b'A', 0x19), None);
    assert_eq!([0x00, 0x1d, 0xff].map(|flags| usb_c_needs(b'B', flags)), [Some(b"GAID"); 3]);
    // No answer, or one of the other modes (DISC, PTCH): leave it alone.
    assert!([0, b'D', b'P', 0xff].iter().all(|&mode| usb_c_needs(mode, 0xff).is_none()));
}

#[test]
fn stops_at_the_limit_and_goes_on_3_percent_below() {
    let mut off = false;
    let seen: Vec<bool> = [78, 79, 80, 79, 81, 78, 77, 78, 79, 80].iter().map(|&p| { off = enough(off, p, 80); off }).collect();
    assert_eq!(seen, [false, false, true, true, true, true, false, false, false, true]);
    assert!((0..=100).all(|p| !enough(false, p, 100) && !enough(true, p, 100))); // then the charger decides
    assert!((0..=100).all(|p| !enough(false, p, 0))); // the GUI has said nothing yet
}

/// Against the numbers of the chip's guide: 5 microvolt hours and 1.5625 microvolts per step.
#[test]
fn the_gauge_knows_the_battery() {
    for (microohms, size) in [(1667, 4500), (5000, 3600)] {
        let [design, step, full, power, start] = gauge(microohms, size);
        assert!((design.1 as f64 * 5000.0 / microohms as f64 - size as f64).abs() < 5.0);
        assert!((full.1 as f64 * 1562.5 / microohms as f64 - 128.0).abs() < 1.0);
        assert_eq!([design.0, step.0, full.0, power.0, start.0], [0x18, 0x45, 0x1e, 0x46, 0xdb]);
        assert_eq!((step.1, start.1), (design.1 / 32, 0x8000));
        assert!((power.1 as i32 - 44138 / 32).abs() < 45);
    }
}
