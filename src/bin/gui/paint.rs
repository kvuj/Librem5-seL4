//! The drawing app's canvas and its files: two pixels per byte.

use crate::view::INKS;
use crate::PICTURES;
use l5os::gfx::{fill, pixel, Rect, WIDTH};
use l5os::store;

pub const CANVAS: Rect = Rect::new(0, 250, WIDTH, 1010);
/// Every drawing has this size, and no other file of ours does.
pub const DRAWING: usize = (CANVAS.w * CANVAS.h / 2) as usize;

/// Color number of a canvas pixel: 0 is empty, then the inks.
pub fn save_drawing(name: &str) -> bool {
    for (i, byte) in store::buffer()[..DRAWING].iter_mut().enumerate() {
        let (x, y) = (i as i32 * 2 % WIDTH, i as i32 * 2 / WIDTH + CANVAS.y);
        let number = |x| INKS.iter().position(|&ink| ink == pixel(x, y)).map_or(0, |i| i as u8 + 1);
        *byte = number(x) << 4 | number(x + 1);
    }
    store::save(name, PICTURES, DRAWING)
}

pub fn load_drawing(name: &str) -> bool {
    if store::load(name) != Some(DRAWING) {
        return false;
    }
    fill(CANVAS, 0);
    let data = &store::buffer()[..DRAWING];
    let number = |x: i32, y: i32| data[((y * WIDTH + x) / 2) as usize] >> (4 - x % 2 * 4) & 15;
    for y in 0..CANVAS.h {
        let mut x = 0;
        while x < WIDTH {
            // One fill for each run of equal pixels.
            let (start, n) = (x, number(x, y));
            while x < WIDTH && number(x, y) == n {
                x += 1;
            }
            if let Some(&ink) = (n as usize).checked_sub(1).and_then(|i| INKS.get(i)) {
                fill(Rect::new(start, CANVAS.y + y, x - start, 1), ink);
            }
        }
    }
    true
}
