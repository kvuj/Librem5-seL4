//! QEMU only: plays both cameras. The sensor sees four colors, each in a corner of the upright picture, and it gets brighter
//! from the top to the bottom.
#![no_std]
#![no_main]

use l5os::camera::{shared, Eye, Side, State, Studio};
use l5os::photo::{Light, Raw};
use l5os::rt::{delay_ms, notify};
use l5os::{pd, println};

const GUI: usize = 0;
const PLACE: usize = 0x9500_0000;

struct Played {
    side: Side,
    light: u32,
}

impl Eye for Played {
    fn most(&self) -> Light {
        Light { lines: 5000, gain: 256 }
    }
    fn light(&mut self, light: Light) {
        self.light = light.lines * light.gain;
    }
    fn lens(&mut self, to: u32) -> bool {
        println!("camera: lens at {to}");
        self.side == Side::Rear
    }
}

/// As the real ones.
fn size(side: Side) -> (usize, usize) {
    if side == Side::Rear { (2104, 1560) } else { (1632, 1224) }
}

fn see(eye: &Played, data: &mut [u8]) {
    let right = eye.side == Side::Rear;
    let (width, height) = size(eye.side);
    for (i, pixel) in data.iter_mut().enumerate() {
        let (x, y) = (i % width, i / width);
        let (across, along) = if right { (height - 1 - y, x) } else { (y, width - 1 - x) };
        let [r, g, b] = match (across < height / 2, along < width / 2) {
            (true, true) => [4, 1, 1],
            (false, true) => [1, 4, 1],
            (true, false) => [1, 1, 4],
            _ => [3, 3, 3],
        };
        let color = if y % 2 == 0 && x % 2 == 1 { r } else if y % 2 == 1 && x % 2 == 0 { b } else { g };
        let light = color * (width + along) as u32 * 5 / width as u32 * eye.light / 20_000;
        *pixel = (16 + light).min(255) as u8;
    }
}

fn notified(_: &mut (), _: usize) {
    while let Some(side) = shared().wanted() {
        let (width, height) = size(side);
        let data = unsafe { core::slice::from_raw_parts_mut(PLACE as *mut u8, width * height) };
        println!("camera: {side:?} is on");
        shared().set_state(State::Starting);
        let mut eye = Played { side, light: 0 };
        let mut studio = Studio::new(&mut eye);
        let mut light = 0;
        while shared().wanted() == Some(side) {
            if light != eye.light {
                light = eye.light;
                see(&eye, data);
            }
            studio.frame(&Raw { data, width, height, deep: false, red: (1, 0), right: side == Side::Rear }, side, &mut eye);
            notify(GUI);
            delay_ms(20);
        }
    }
    shared().set_state(State::Off);
    println!("camera: off");
}

pd!(|| (), notified);
