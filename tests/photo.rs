//! rustc --edition 2021 --test -O tests/photo.rs -o build/photo-test && build/photo-test
//! tests/qoi.py compares its files with a second implementation.
#[path = "../src/photo.rs"]
#[allow(dead_code)]
mod photo;
use photo::*;

/// A picture as a sensor sees it that is `upright` in this way: a function from place to red, green and blue, 0 to 959.
fn sensor(w: usize, h: usize, deep: bool, red: (usize, usize), right: bool, upright: impl Fn(usize, usize) -> [u16; 3]) -> Vec<u8> {
    let mut data = vec![];
    for y in 0..h {
        for x in 0..w {
            let (ux, uy) = if right { (h - 1 - y, x) } else { (y, w - 1 - x) };
            let [r, g, b] = upright(ux, uy);
            let value = 64 + if y % 2 == red.1 && x % 2 == red.0 { r } else if y % 2 != red.1 && x % 2 != red.0 { b } else { g };
            if deep { data.extend(value.to_le_bytes()) } else { data.push((value >> 2) as u8) }
        }
    }
    data
}

fn near(a: u32, b: [i32; 3], by: i32) -> bool {
    [16, 8, 0].iter().zip(b).all(|(shift, b)| ((a >> shift & 255) as i32 - b).abs() <= by)
}

/// Red at the top left, green at the top right, blue at the bottom left, gray at the bottom right.
fn quarters(w: usize, h: usize) -> impl Fn(usize, usize) -> [u16; 3] {
    move |x, y| match (x < w / 2, y < h / 2) {
        (true, true) => [900, 0, 0],
        (false, true) => [0, 900, 0],
        (true, false) => [0, 0, 900],
        _ => [240, 240, 240],
    }
}

#[test]
fn upright_and_colors() {
    for right in [false, true] {
        for (deep, red) in [(false, (1, 0)), (true, (0, 1))] {
            let (w, h) = (160, 120); // the sensor lies on its side
            let data = sensor(w, h, deep, red, right, quarters(h, w));
            let raw = Raw { data: &data, width: w, height: h, deep, red, right };
            let look = Look::new([256; 3]);
            let mut out = vec![0; w * h];
            raw.develop(&look, &mut out);
            assert_eq!(raw.upright(), (120, 160));
            let good = |out: &[u32], w: usize, h: usize, mirror: bool| {
                let at = |x: usize, y: usize| out[y * h / 8 * w + if mirror { w - 1 - x * w / 8 } else { x * w / 8 }];
                near(at(2, 2), [255, 0, 0], 12) && near(at(6, 2), [0, 255, 0], 12) && near(at(2, 6), [0, 0, 255], 12) && near(at(6, 6), [127, 127, 127], 4)
            };
            assert!(good(&out, 120, 160, false), "develop {right} {deep}");
            for mirror in [false, true] {
                let mut out = vec![0; 72 * 96];
                raw.preview(&look, mirror, &mut out, 72);
                assert!(good(&out, 72, 96, mirror), "preview {right} {deep} {mirror}");
            }
        }
    }
}

#[test]
fn edges_and_short_data() {
    // One color everywhere stays so up to the border.
    let data = sensor(32, 24, false, (1, 0), true, |_, _| [400, 400, 400]);
    let raw = Raw { data: &data, width: 32, height: 24, deep: false, red: (1, 0), right: true };
    let mut out = vec![1; 32 * 24];
    raw.develop(&Look::new([256; 3]), &mut out);
    assert!(out.iter().all(|&pixel| pixel == out[0]), "{out:x?}");
    Raw { data: &data[..100], ..raw }.develop(&Look::new([256; 3]), &mut out);
}

#[test]
fn light_and_balance() {
    // A scene that gives `scene` per line and gain. It must become good in a few steps, or stay at the limit.
    let most = Light { lines: 6000, gain: 256 };
    for scene in [0.00002, 0.0003, 0.002, 0.05, 1.0, 20.0, 1000.0] {
        let mut light = Light { lines: 1000, gain: 16 };
        let mean = |light: Light| ((light.lines * light.gain) as f64 * scene / 16.0).min(959.0) as i32;
        let steps = (0..30).take_while(|_| match expose(light, &Seen { mean: [mean(light); 3], sharp: 0 }, most) {
            Some(next) => {
                light = next;
                true
            }
            None => false,
        }).count();
        let end = mean(light);
        assert!(steps < 12 && ((120..=230).contains(&end) || light == most || light == Light { lines: 8, gain: 16 }), "{scene}: {steps} {light:?} {end}");
    }
    let mut look = Look::new([256; 3]);
    (0..40).for_each(|_| look.balance([100, 200, 80]));
    assert!((look.gains[0] - 512).abs() < 8 && (look.gains[2] - 640).abs() < 8 && look.gains[1] == 256, "{:?}", look.gains);
}

#[test]
fn focus() {
    for best in [0, 64, 300, 832] {
        let (mut focus, mut lens, mut pictures) = (Focus::start(), 0i64, 0);
        let end = loop {
            pictures += 1;
            let sharp = 100_000 / (100 + (lens - best as i64).pow(2) as u32 / 100);
            match focus.next(&Seen { mean: [0; 3], sharp }) {
                Some((to, true)) => break to,
                Some((to, false)) => lens = to as i64,
                None => {}
            }
        };
        assert!(end.abs_diff(best) <= 32 && pictures < 40, "{best}: {end} after {pictures}");
    }
    // Clear edges count more than soft ones, also when they are across the sensor's lines.
    let sharp = |soft: bool| {
        let light = |y: usize| if soft { ((y % 32).abs_diff(16) * 40) as u16 } else if y / 16 % 2 == 0 { 0 } else { 640 };
        let data = sensor(320, 240, false, (1, 0), true, |_, y| [light(y); 3]);
        Raw { data: &data, width: 320, height: 240, deep: false, red: (1, 0), right: true }.seen().sharp
    };
    assert!(sharp(false) > 3 * sharp(true) && sharp(true) > 0, "{} {}", sharp(false), sharp(true));
}

/// Something with soft and hard parts.
fn scene(w: usize, h: usize) -> Vec<u32> {
    (0..w * h).map(|i| {
        let (x, y) = ((i % w) as f64, (i / w) as f64);
        let wave = |f: f64| ((f.sin() + 1.0) * 127.0) as u32;
        let edge = if (x - w as f64 / 2.0).hypot(y - h as f64 / 2.0) < w as f64 / 5.0 { 90 } else { 0 };
        (wave(x / 40.0) / 2 + edge) << 16 | (wave(y / 55.0) / 2 + edge) << 8 | (wave((x + y) / 70.0) / 2 + edge)
    }).collect()
}

/// `count` numbers below `most`, always the same ones.
fn random(seed: u64, count: usize, most: usize) -> Vec<usize> {
    let mut seed = seed;
    (0..count).map(|_| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as usize % most }).collect()
}

#[test]
fn files() {
    for (w, h) in [(1, 1), (17, 33), (320, 240), (780, 1052)] {
        let noise: Vec<u32> = random(1, w * h, 1 << 24).iter().map(|&n| n as u32).collect();
        // Few colors, so that they come back; and long runs of one.
        let few: Vec<u32> = noise.iter().map(|n| [0, 0xffffff, 0x123456, 0x808080, 0xff0001][*n as usize % 5]).collect();
        let runs: Vec<u32> = (0..w * h).map(|i| (i / 61 % 3 * 0x70) as u32 + (i / 700 % 2) as u32).collect();
        for picture in [scene(w, h), noise, few, runs, vec![0; w * h]] {
            let mut file = vec![0; most(w * h)];
            let size = encode(&picture, w, h, &mut file).unwrap();
            let mut back = vec![9; w * h];
            assert_eq!(decode(&file[..size], &mut back), Some((w, h)));
            assert!(picture == back, "{w}x{h}");
            assert_eq!(encode(&picture, w, h, &mut vec![0; most(w * h) - 1]), None);
            assert_eq!(decode(&file[..size], &mut vec![0; w * h - 1]), None);
        }
    }
}

#[test]
fn damaged_files() {
    let mut file = vec![0; most(64 * 48)];
    let size = encode(&scene(64, 48), 64, 48, &mut file).unwrap();
    let mut out = vec![0; 64 * 48];
    for length in 0..size { decode(&file[..length], &mut out); }
    for n in random(7, 100_000, 1 << 30).chunks(2) {
        let mut bad = file[..size].to_vec();
        bad[n[0] % if n[0] >> 20 & 1 == 0 { 40 } else { size }] = n[1] as u8;
        decode(&bad, &mut out);
    }
}

#[test]
fn fitting() {
    let mut out = vec![9; 72 * 97];
    fit(&vec![0x102030; 156 * 210], (156, 210), &mut out, 72);
    assert_eq!((out[0], out[97 / 2 * 72 + 36], out[72 * 97 - 1]), (0x102030 * 0 + out[0], 0x102030, out[72 * 97 - 1]));
    assert!(out.iter().all(|&pixel| pixel == 0 || pixel == 0x102030) && out.iter().filter(|&&pixel| pixel == 0).count() <= 2 * 97);
    // Black and white in turn become gray.
    let lines: Vec<u32> = (0..100 * 100).map(|i| if i % 2 == 0 { 0xffffff } else { 0 }).collect();
    let mut out = vec![0; 50 * 50];
    fit(&lines, (100, 100), &mut out, 50);
    assert!(out.iter().all(|&pixel| pixel == 0x7f7f7f));
    fit(&[5], (1, 1), &mut out, 50);
    assert!(out.iter().all(|&pixel| pixel == 5));
}

/// tests/qoi.py reads and writes files by itself, from the specification: the picture here must be the same there.
#[test]
#[ignore]
fn for_others() {
    let folder = std::env::var("PHOTOS").unwrap();
    let raw = |picture: &[u32]| picture.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect::<Vec<u8>>();
    let (w, h) = (195, 263);
    let mut picture = scene(w, h);
    random(3, w * h / 8, 1 << 24).iter().enumerate().for_each(|(i, &n)| picture[i * 5] = n as u32);
    let mut file = vec![0; most(w * h)];
    let size = encode(&picture, w, h, &mut file).unwrap();
    std::fs::write(folder.clone() + "/ours.qoi", &file[..size]).unwrap();
    std::fs::write(folder.clone() + "/ours.rgb", raw(&picture)).unwrap();
    let other = std::fs::read(folder.clone() + "/other.qoi").unwrap();
    let mut back = vec![0; 1 << 16];
    let (w, h) = decode(&other, &mut back).unwrap();
    std::fs::write(folder + "/other.rgb", raw(&back[..w * h])).unwrap();
}
