//! Pictures: from what a camera's sensor sees to colors, upright, and QOI files in both directions.
//! No hardware, so it is tested on a computer (tests/photo.rs).

const BLACK: i32 = 64; // what a sensor says in the dark, of 1023

/// A picture from a sensor. Each pixel has one color: green, and red and blue in every second line.
pub struct Raw<'a> {
    pub data: &'a [u8],
    pub width: usize,
    pub height: usize,
    /// Ten bits in two bytes, or else eight in one.
    pub deep: bool,
    /// Where the first red pixel is, 0 or 1 each.
    pub red: (usize, usize),
    /// How to get it upright: a quarter to the right, or else to the left.
    pub right: bool,
}

/// What is needed for natural colors: factors for red, green and blue, in 1/256.
pub type Gains = [i32; 3];

/// What a picture is like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    /// Average of red, green and blue, 0 to 959.
    pub mean: [i32; 3],
    /// Large if there are clear edges in the middle.
    pub sharp: u32,
}

impl Raw<'_> {
    #[inline(always)] // the whole system is built to be small, but this is for each pixel
    fn at(&self, x: usize, y: usize) -> i32 {
        let i = y * self.width + x;
        let value = if self.deep {
            self.data.get(i * 2..i * 2 + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as i32 & 1023)
        } else {
            self.data.get(i).map_or(0, |&b| (b as i32) << 2)
        };
        (value - BLACK).max(0)
    }

    /// Red, green and blue of four pixels together.
    #[inline(always)]
    fn four(&self, x: usize, y: usize) -> [i32; 3] {
        let (x, y, (rx, ry)) = (x * 2, y * 2, self.red);
        [self.at(x + rx, y + ry), (self.at(x + 1 - rx, y + ry) + self.at(x + rx, y + 1 - ry)) / 2, self.at(x + 1 - rx, y + 1 - ry)]
    }

    pub fn seen(&self) -> Seen {
        let (w, h) = (self.width / 2, self.height / 2);
        let (mut sum, mut count) = ([0i64; 3], 0);
        for y in (0..h).step_by(12) {
            for x in (0..w).step_by(12) {
                self.four(x, y).iter().zip(&mut sum).for_each(|(value, sum)| *sum += *value as i64);
                count += 1;
            }
        }
        let mut sharp = 0u64;
        for y in (h * 3 / 8..h * 5 / 8).step_by(4) {
            for x in w * 3 / 8..w * 5 / 8 {
                sharp += (self.four(x, y)[1] - self.four(x + 1, y)[1]).unsigned_abs().pow(2) as u64;
            }
        }
        Seen { mean: sum.map(|sum| (sum / count.max(1)) as i32), sharp: (sharp / (w * h / 64).max(1) as u64) as u32 }
    }

    /// The size when it is upright.
    pub fn upright(&self) -> (usize, usize) {
        (self.height, self.width)
    }

    /// Fill `out`, `w` wide, with the middle of the picture as large as it fits, upright. `mirror`: as in a mirror.
    /// Four pixels of the screen get the same color: this has to be fast.
    pub fn preview(&self, look: &Look, mirror: bool, out: &mut [u32], w: usize) {
        let (columns, lines) = (w / 2, out.len() / w / 2);
        let (across, along) = (self.height / 2, self.width / 2);
        let step = ((across << 16) / columns).min((along << 16) / lines);
        let (left, top) = (((across << 16) - step * columns) / 2, ((along << 16) - step * lines) / 2);
        // In small squares, because lines there are columns here.
        const PART: usize = 16;
        for (part, pairs) in out.chunks_mut(w * 2 * PART).enumerate() {
            for from in (0..columns).step_by(PART) {
                for (i, pair) in pairs.chunks_exact_mut(w * 2).enumerate() {
                    let (upper, lower) = pair.split_at_mut(w);
                    let along_at = (top + (part * PART + i) * step) >> 16;
                    let sx = if self.right { along_at } else { along - 1 - along_at };
                    for x in from..columns.min(from + PART) {
                        let at = (left + x * step) >> 16;
                        let sy = if self.right != mirror { across - 1 - at } else { at };
                        let color = look.color(self.four(sx, sy));
                        upper[x * 2..x * 2 + 2].fill(color);
                        lower[x * 2..x * 2 + 2].fill(color);
                    }
                }
            }
        }
    }

    /// All pixels, upright. The two missing colors of each come from its neighbors.
    pub fn develop(&self, look: &Look, out: &mut [u32]) {
        let (w, h) = self.upright();
        const PART: usize = 16;
        for (part, lines) in out[..w * h].chunks_mut(w * PART).enumerate() {
            for from in (0..w).step_by(PART) {
                for (i, line) in lines.chunks_mut(w).enumerate() {
                    let y = part * PART + i;
                    let sx = if self.right { y } else { self.width - 1 - y };
                    for (i, pixel) in line[from..w.min(from + PART)].iter_mut().enumerate() {
                        let x = from + i;
                        *pixel = look.color(self.full(sx, if self.right { self.height - 1 - x } else { x }));
                    }
                }
            }
        }
    }

    fn full(&self, x: usize, y: usize) -> [i32; 3] {
        // At the border the neighbor on the other side has the same color.
        let (l, r) = (if x == 0 { 1 } else { x - 1 }, if x + 1 == self.width { x - 1 } else { x + 1 });
        let (u, d) = (if y == 0 { 1 } else { y - 1 }, if y + 1 == self.height { y - 1 } else { y + 1 });
        let own = self.at(x, y);
        let (sides, ends) = ((self.at(l, y) + self.at(r, y)) / 2, (self.at(x, u) + self.at(x, d)) / 2);
        let (red_column, red_line) = (x % 2 == self.red.0, y % 2 == self.red.1);
        match (red_column, red_line) {
            (false, true) => [sides, own, ends],
            (true, false) => [ends, own, sides],
            _ => {
                let corners = (self.at(l, u) + self.at(r, u) + self.at(l, d) + self.at(r, d)) / 4;
                let green = (sides + ends) / 2;
                if red_line { [own, green, corners] } else { [corners, green, own] }
            }
        }
    }
}

/// How light becomes color on a screen.
pub struct Look {
    pub gains: Gains,
    curve: [u8; 960],
}

impl Look {
    pub fn new(gains: Gains) -> Look {
        // A screen's brightness grows about with the square.
        let mut curve = [0; 960];
        let mut root = 0;
        for (light, value) in curve.iter_mut().enumerate() {
            while (root + 1) * (root + 1) * 959 <= light * 255 * 255 {
                root += 1;
            }
            *value = root as u8;
        }
        Look { gains, curve }
    }

    #[inline(always)]
    fn color(&self, light: [i32; 3]) -> u32 {
        let [r, g, b]: [i32; 3] = core::array::from_fn(|i| (light[i] * self.gains[i] >> 8).min(959));
        // The filters of a sensor let the other colors through as well.
        let gray = (r + 2 * g + b) / 4;
        let [r, g, b] = [r, g, b].map(|c| self.curve[(c + (c - gray) * 3 / 8).clamp(0, 959) as usize] as u32);
        r << 16 | g << 8 | b
    }

    /// A picture of the world is gray on average. Go there slowly.
    pub fn balance(&mut self, mean: [i32; 3]) {
        for i in [0, 2] {
            let gain = (mean[1] * 256 / mean[i].max(1)).clamp(160, 1000);
            self.gains[i] += (gain - self.gains[i]) / 4;
        }
    }
}

/// How much light the sensor takes: for so many lines, and then so many times stronger, in 1/16.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Light {
    pub lines: u32,
    pub gain: u32,
}

/// The next try. None: this is good.
pub fn expose(now: Light, seen: &Seen, most: Light) -> Option<Light> {
    const GOOD: u32 = 170; // of 959
    let mean = seen.mean.iter().max().map_or(1, |&mean| mean.max(1) as u32);
    if (GOOD * 3 / 4..GOOD * 4 / 3).contains(&mean) {
        return None;
    }
    let product = (now.lines * now.gain) as u64 * GOOD as u64 / mean as u64;
    let product = product.clamp((now.lines * now.gain) as u64 / 4, (now.lines * now.gain) as u64 * 4);
    let lines = ((product / 16) as u32).clamp(8, most.lines);
    let next = Light { lines, gain: ((product / lines as u64) as u32).clamp(16, most.gain) };
    (next != now).then_some(next)
}

/// Finds where the lens has to be: in steps through all places, then back to the best one.
#[derive(Clone, Copy, Default, Debug)]
pub struct Focus {
    at: u32,
    best: (u32, u32), // how sharp, and where
    wait: u32,
}

impl Focus {
    const STEP: u32 = 64;
    const LAST: u32 = 832;

    /// The lens goes to 0 first.
    pub fn start() -> Focus {
        Focus { wait: 3, ..Focus::default() }
    }
    /// After each picture. Where the lens goes now, and if that is the end.
    pub fn next(&mut self, seen: &Seen) -> Option<(u32, bool)> {
        if self.wait > 0 {
            self.wait -= 1;
            return None;
        }
        self.best = self.best.max((seen.sharp, self.at));
        if self.at >= Self::LAST {
            return Some((self.best.1, true));
        }
        (self.at, self.wait) = (self.at + Self::STEP, 1);
        Some((self.at, false))
    }
}

// ---- QOI, https://qoiformat.org/qoi-specification.pdf ----

const HEAD: usize = 14;
const END: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
const BLACK_PIXEL: u32 = 0xff00_0000; // with its opacity on top

/// The largest file for so many pixels.
pub const fn most(pixels: usize) -> usize {
    HEAD + pixels * 4 + END.len()
}

/// Where a color is remembered.
fn place(pixel: u32) -> usize {
    let [b, g, r, a] = pixel.to_le_bytes().map(|c| c as usize);
    (r * 3 + g * 5 + b * 7 + a * 11) % 64
}

/// Make a QOI file of `w` times `h` pixels. None if `out` has less than `most` bytes for them.
pub fn encode(pixels: &[u32], w: usize, h: usize, out: &mut [u8]) -> Option<usize> {
    let pixels = pixels.get(..w * h)?;
    let out = out.get_mut(..most(w * h))?;
    out[..4].copy_from_slice(b"qoif");
    out[4..8].copy_from_slice(&(w as u32).to_be_bytes());
    out[8..12].copy_from_slice(&(h as u32).to_be_bytes());
    out[12..HEAD].copy_from_slice(&[3, 0]);
    let mut at = HEAD;
    let mut put = |bytes: &[u8]| {
        out[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    };
    let (mut known, mut before, mut same) = ([0u32; 64], BLACK_PIXEL, 0u8);
    for pixel in pixels {
        let pixel = pixel | BLACK_PIXEL;
        if pixel == before {
            same += 1;
            if same == 62 {
                put(&[0xc0 | 61]);
                same = 0;
            }
            continue;
        }
        if same > 0 {
            put(&[0xc0 | (same - 1)]);
            same = 0;
        }
        let ([b, g, r, _], [old_b, old_g, old_r, _]) = (pixel.to_le_bytes(), before.to_le_bytes());
        // How it differs from the last one. For more: how green does, and red and blue differ from that.
        let (dr, dg, db) = (r.wrapping_sub(old_r), g.wrapping_sub(old_g), b.wrapping_sub(old_b));
        let small = [dr, dg, db].map(|d| d.wrapping_add(2));
        let green = dg.wrapping_add(32);
        let others = [dr, db].map(|d| d.wrapping_sub(dg).wrapping_add(8));
        if known[place(pixel)] == pixel {
            put(&[place(pixel) as u8]);
        } else if small.iter().all(|&d| d < 4) {
            put(&[0x40 | small[0] << 4 | small[1] << 2 | small[2]]);
        } else if green < 64 && others.iter().all(|&d| d < 16) {
            put(&[0x80 | green, others[0] << 4 | others[1]]);
        } else {
            put(&[0xfe, r, g, b]);
        }
        known[place(pixel)] = pixel;
        before = pixel;
    }
    if same > 0 {
        put(&[0xc0 | (same - 1)]);
    }
    put(&END);
    Some(at)
}

/// Unpack a QOI file: its width and height. None: it is damaged, or larger than `out`.
pub fn decode(file: &[u8], out: &mut [u32]) -> Option<(usize, usize)> {
    let number = |at: usize| Some(u32::from_be_bytes(*file.get(at..)?.first_chunk()?) as usize);
    let (w, h) = (number(4)?, number(8)?);
    if !file.starts_with(b"qoif") || w == 0 || h == 0 {
        return None;
    }
    let mut data = file.get(HEAD..)?.iter().copied();
    let (mut known, mut pixel, mut same) = ([0u32; 64], BLACK_PIXEL, 0);
    for out in out.get_mut(..w.checked_mul(h)?)? {
        if same > 0 {
            same -= 1;
        } else {
            let code = data.next()?;
            let [b, g, r, a] = pixel.to_le_bytes();
            pixel = match code {
                0xfe | 0xff => {
                    let [r, g, b] = [data.next()?, data.next()?, data.next()?];
                    u32::from_le_bytes([b, g, r, if code == 0xff { data.next()? } else { a }])
                }
                0x00..=0x3f => known[code as usize],
                0x40..=0x7f => {
                    let add = |c: u8, d: u8| c.wrapping_add(d & 3).wrapping_sub(2);
                    u32::from_le_bytes([add(b, code), add(g, code >> 2), add(r, code >> 4), a])
                }
                0x80..=0xbf => {
                    let (green, others) = ((code & 63).wrapping_sub(32), data.next()?);
                    let add = |c: u8, d: u8| c.wrapping_add(green).wrapping_add(d & 15).wrapping_sub(8);
                    u32::from_le_bytes([add(b, others), g.wrapping_add(green), add(r, others >> 4), a])
                }
                _ => {
                    same = code & 63;
                    pixel
                }
            };
            known[place(pixel)] = pixel;
        }
        *out = pixel & 0xff_ffff;
    }
    Some((w, h))
}

/// Fill `out`, `width` wide, with a picture as large as it fits, and black around it. Each pixel is the average of those it stands for.
pub fn fit(picture: &[u32], (w, h): (usize, usize), out: &mut [u32], width: usize) {
    let height = out.len() / width;
    out.fill(0);
    let (to_w, to_h) = if w * height > h * width { (width, h * width / w) } else { (w * height / h, height) };
    let (left, top) = ((width - to_w) / 2, (height - to_h) / 2);
    for y in 0..to_h {
        let (from_y, end_y) = (y * h / to_h, ((y + 1) * h / to_h).max(y * h / to_h + 1));
        for x in 0..to_w {
            let (from_x, end_x) = (x * w / to_w, ((x + 1) * w / to_w).max(x * w / to_w + 1));
            let mut sum = [0; 3];
            for line in from_y..end_y {
                for pixel in &picture[line * w + from_x..line * w + end_x] {
                    sum = [sum[0] + (pixel >> 16 & 255), sum[1] + (pixel >> 8 & 255), sum[2] + (pixel & 255)];
                }
            }
            let count = ((end_y - from_y) * (end_x - from_x)) as u32;
            out[(top + y) * width + left + x] = sum[0] / count << 16 | sum[1] / count << 8 | sum[2] / count;
        }
    }
}
