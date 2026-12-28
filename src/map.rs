//! Draws maps from vector tiles. No hardware, so it is tested on a computer (tests/map.rs).
//! Sources: Mapbox Vector Tile 2.1, and the Shortbread schema 1.0 for what the layers are called.
//!
//! A tile is a square part of the world's map: tile 0/0/0 is all of it, and each next level has four
//! times as many. Tiles stop at level 14; closer, those are drawn larger.

use crate::gfx::glyph;
use crate::places::plain;
use core::arch::asm;

/// Which part of the world to show: the middle, from 0 (west, north) to 1, and the width of the whole
/// world in pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub x: f64,
    pub y: f64,
    pub size: f64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tile {
    pub z: u32,
    pub x: u32,
    pub y: u32,
}

pub const CLOSEST: u32 = 14;
const LARGEST: f64 = 1448.0; // pixels of a tile; the smallest is half of it

impl View {
    fn level(&self) -> u32 {
        (0..CLOSEST).find(|&z| self.size / ((1u32 << z) as f64) < LARGEST).unwrap_or(CLOSEST)
    }

    /// The tiles for `w` x `h` pixels around the middle.
    pub fn tiles(&self, w: usize, h: usize) -> impl Iterator<Item = Tile> {
        let z = self.level();
        let count = (1u32 << z) as f64;
        let range = |middle: f64, pixels: usize| {
            let half = pixels as f64 / self.size / 2.0;
            let last = ((middle + half) * count).clamp(0.0, count - 1.0) as u32;
            (((middle - half) * count).clamp(0.0, count - 1.0) as u32, last)
        };
        let ((left, right), (top, bottom)) = (range(self.x, w), range(self.y, h));
        (top..=bottom).flat_map(move |y| (left..=right).map(move |x| Tile { z, x, y }))
    }
}

impl Tile {
    /// How far its middle is from the middle of the view, in tiles.
    pub fn distance(&self, view: &View) -> f64 {
        let count = (1u32 << self.z) as f64;
        (view.x * count - self.x as f64 - 0.5).abs() + (view.y * count - self.y as f64 - 0.5).abs()
    }
}

pub fn root(x: f32) -> f32 {
    let out;
    unsafe { asm!("fsqrt {:s}, {:s}", out(vreg) out, in(vreg) x, options(pure, nomem, nostack)) }
    out
}

// Reading a tile (protocol buffers).

enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

fn number(data: &mut &[u8]) -> Option<u64> {
    let mut out = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        out |= ((byte & 0x7f) as u64) << shift;
        if byte < 0x80 {
            return Some(out);
        }
    }
    None
}

/// The parts of a message: which field, and its content. Ends at the first mistake.
fn parts(mut data: &[u8]) -> impl Iterator<Item = (u64, Value<'_>)> {
    core::iter::from_fn(move || {
        let head = number(&mut data)?;
        let length = match head & 7 {
            0 => return Some((head >> 3, Value::Number(number(&mut data)?))),
            1 => 8,
            2 => number(&mut data)? as usize,
            5 => 4,
            _ => return None,
        };
        let (content, rest) = data.split_at_checked(length)?;
        data = rest;
        Some((head >> 3, Value::Bytes(content)))
    })
}

/// A list of small numbers.
fn numbers(mut data: &[u8]) -> impl Iterator<Item = u32> + '_ {
    core::iter::from_fn(move || number(&mut data).map(|number| number as u32))
}

fn layer<'a>(tile: &'a [u8], name: &str) -> Option<&'a [u8]> {
    parts(tile).find_map(|part| match part {
        (3, Value::Bytes(layer)) => {
            let mut names = parts(layer).filter_map(|part| if let (1, Value::Bytes(name)) = part { Some(name) } else { None });
            (names.next() == Some(name.as_bytes())).then_some(layer)
        }
        _ => None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Move,
    Line,
    Close,
}

/// Go along the lines of a feature.
fn walk(geometry: &[u8], mut f: impl FnMut(Step, i32, i32)) {
    let mut list = numbers(geometry);
    let (mut x, mut y) = (0i32, 0i32);
    while let Some(command) = list.next() {
        let step = match command & 7 {
            1 => Step::Move,
            2 => Step::Line,
            _ => {
                f(Step::Close, x, y);
                continue;
            }
        };
        for _ in 0..command >> 3 {
            let (Some(dx), Some(dy)) = (list.next(), list.next()) else { return };
            let signed = |n: u32| (n >> 1) as i32 ^ -((n & 1) as i32);
            (x, y) = (x.wrapping_add(signed(dx)), y.wrapping_add(signed(dy)));
            f(step, x, y);
        }
    }
}

// What we want to know about a feature.
const KIND: u8 = 1;
const NAME: u8 = 2;
const ENGLISH: u8 = 3;
const PEOPLE: u8 = 4;
const LEVEL: u8 = 5;
const TUNNEL: u8 = 6;
const REF: u8 = 7;
const HOUSE: u8 = 8;
const AREA: u8 = 9;
const AT_SEA: u8 = 10;
const KEYS: [(&str, u8); 10] = [
    ("kind", KIND), ("name", NAME), ("name_en", ENGLISH), ("population", PEOPLE), ("admin_level", LEVEL),
    ("tunnel", TUNNEL), ("ref", REF), ("housenumber", HOUSE), ("way_area", AREA), ("maritime", AT_SEA),
];

const VALUES: usize = 1 << 16;
const FEATURES: usize = 1 << 16;
const POINTS: usize = 256;
const LABELS: usize = 4096;
const SHOWN: usize = 256;

/// Something with a name.
#[derive(Clone, Copy)]
struct Label {
    order: u64, // the lowest first
    piece: u8,
    style: u8,
    scale: f32, // of its layer
    feature: Part,
    name: Part,
}

/// A part of a tile: where it begins, and its length.
type Part = (u32, u32);

fn part<'a>(tile: &'a [u8], (at, length): Part) -> &'a [u8] {
    tile.get(at as usize..).and_then(|rest| rest.get(..length as usize)).unwrap_or(&[])
}

fn part_of(tile: &[u8], part: &[u8]) -> Part {
    ((part.as_ptr() as usize - tile.as_ptr() as usize) as u32, part.len() as u32)
}

/// Where a label is: no other may be there.
#[derive(Clone, Copy)]
struct Taken {
    area: [f32; 4],
    name: u32,
}

/// Large lists, to be kept in one place.
pub struct Lists {
    values: [Part; VALUES], // of a layer: its text, or a number and NUMBER
    kinds: [u8; VALUES],          // which of the wanted kinds it is
    features: [(Part, u8); FEATURES],
    labels: [Label; LABELS],
    taken: [Taken; SHOWN],
}

const NUMBER: u32 = !0; // instead of a length; the number is there as f32, which can be compared like this

/// A layer whose keys and values were looked up in `Lists`.
struct Layer<'a> {
    data: &'a [u8],
    scale: f32, // from its units to parts of the tile
    keys: [u8; 512],
    values: usize, // how many
}

impl Lists {
    fn open<'a>(&mut self, tile: &'a [u8], name: &str, kinds: &[&str]) -> Option<Layer<'a>> {
        let data = layer(tile, name)?;
        let mut out = Layer { data, scale: 1.0 / 4096.0, keys: [0; 512], values: 0 };
        let mut key_count = 0;
        for part in parts(data) {
            match part {
                (3, Value::Bytes(key)) => {
                    if let Some(place) = out.keys.get_mut(key_count) {
                        *place = KEYS.iter().find(|(name, _)| name.as_bytes() == key).map_or(0, |(_, code)| *code);
                    }
                    key_count += 1;
                }
                (4, Value::Bytes(value)) => {
                    let Some(place) = self.values.get_mut(out.values) else { continue };
                    self.kinds[out.values] = 0;
                    *place = match parts(value).next() {
                        Some((1, Value::Bytes(text))) => {
                            let kind = kinds.iter().position(|kind| kind.as_bytes() == text);
                            self.kinds[out.values] = kind.map_or(0, |kind| kind as u8 + 1);
                            part_of(tile, text)
                        }
                        Some((_, Value::Number(number))) => ((number as f32).to_bits(), NUMBER),
                        Some((2, Value::Bytes(&[a, b, c, d]))) => (u32::from_le_bytes([a, b, c, d]) & !(1 << 31), NUMBER),
                        Some((3, Value::Bytes(&[a, b, c, d, e, f, g, h]))) => ((f64::from_le_bytes([a, b, c, d, e, f, g, h]) as f32).abs().to_bits(), NUMBER),
                        _ => (0, NUMBER),
                    };
                    out.values += 1;
                }
                (5, Value::Number(extent)) if extent > 0 => out.scale = 1.0 / extent as f32,
                _ => {}
            }
        }
        Some(out)
    }
}

struct Feature<'a> {
    kind: u32, // 1 point, 2 line, 3 area
    tags: &'a [u8],
    geometry: &'a [u8],
}

impl<'a> Feature<'a> {
    fn read(data: &'a [u8]) -> Feature<'a> {
        let mut out = Feature { kind: 0, tags: &[], geometry: &[] };
        for part in parts(data) {
            match part {
                (2, Value::Bytes(tags)) => out.tags = tags,
                (3, Value::Number(kind)) => out.kind = kind as u32,
                (4, Value::Bytes(geometry)) => out.geometry = geometry,
                _ => {}
            }
        }
        out
    }
}

impl<'a> Layer<'a> {
    fn features(&self) -> impl Iterator<Item = &'a [u8]> {
        parts(self.data).filter_map(|part| if let (2, Value::Bytes(feature)) = part { Some(feature) } else { None })
    }

    /// What we know about a feature: call `f` with the key and the place of the value in the list.
    fn tags(&self, tags: &[u8], mut f: impl FnMut(u8, usize)) {
        let mut list = numbers(tags);
        while let (Some(key), Some(value)) = (list.next(), list.next()) {
            let key = *self.keys.get(key as usize).unwrap_or(&0);
            if key != 0 && (value as usize) < self.values {
                f(key, value as usize);
            }
        }
    }

    fn kind(&self, lists: &Lists, feature: &Feature) -> u8 {
        let mut kind = 0;
        self.tags(feature.tags, |key, value| if key == KIND { kind = lists.kinds[value] });
        kind
    }
}

// Drawing.

/// Shapes are first added up in `cover`: how much each pixel's coverage differs from the one to its
/// left. That gives smooth borders, and only the pixels at the borders cost time.
pub struct Canvas<'a> {
    pub pixels: &'a mut [u32],
    cover: &'a mut [f32], // two more per line than there are pixels
    w: usize,
    h: usize,
    /// Left, top, right, bottom: nothing is drawn outside.
    clip: [usize; 4],
    rows: [usize; 2], // touched so far
    spans: [(u16, u16); TALLEST],
}

pub const TALLEST: usize = 1700;

type Point = (f32, f32);

impl<'a> Canvas<'a> {
    /// `cover` must be full of zeros.
    pub fn new(pixels: &'a mut [u32], cover: &'a mut [f32], w: usize, h: usize) -> Canvas<'a> {
        assert!(h <= TALLEST && pixels.len() >= w * h && cover.len() >= (w + 2) * h);
        Canvas { pixels, cover, w, h, clip: [0, 0, w, h], rows: [TALLEST, 0], spans: [(u16::MAX, 0); TALLEST] }
    }

    fn edge(&mut self, a: Point, b: Point) {
        let (sign, a, b) = if a.1 < b.1 { (1.0, a, b) } else { (-1.0, b, a) };
        let [left, top, right, bottom] = self.clip;
        let (first, last) = (top as f32, bottom as f32);
        if !(a.1 < last && b.1 > first && a.1 < b.1) || a.0 >= right as f32 && b.0 >= right as f32 {
            return;
        }
        let slope = (b.0 - a.0) / (b.1 - a.1);
        let start = a.1.max(first);
        let mut x = a.0 + (start - a.1) * slope;
        let (from, to) = (start as usize, bottom.min(b.1 as usize + 1));
        self.rows = [self.rows[0].min(from), self.rows[1].max(to)];
        for y in from..to {
            let high = b.1.min((y + 1) as f32) - start.max(y as f32);
            if high <= 0.0 {
                break;
            }
            let next = x + slope * high;
            let d = high * sign;
            let limit = |x: f32| x.clamp(left as f32, right as f32);
            let (x0, x1) = if x < next { (limit(x), limit(next)) } else { (limit(next), limit(x)) };
            x = next;
            let row = y * (self.w + 2);
            let i = x0 as usize;
            let x0i = i as f32;
            let end = x1 as usize + (x1 > x1 as usize as f32) as usize;
            let line = &mut self.cover[row..row + self.w + 2];
            if end <= i + 1 {
                let middle = 0.5 * (x0 + x1) - x0i;
                line[i] += d - d * middle;
                line[i + 1] += d * middle;
            } else {
                let s = 1.0 / (x1 - x0);
                let x0f = x0 - x0i;
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = x1 - end as f32 + 1.0;
                let am = 0.5 * s * x1f * x1f;
                line[i] += d * a0;
                if end == i + 2 {
                    line[i + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - x0f);
                    line[i + 1] += d * (a1 - a0);
                    line[i + 2..end - 1].iter_mut().for_each(|value| *value += d * s);
                    let a2 = a1 + (end - i - 3) as f32 * s;
                    line[end - 1] += d * (1.0 - a2 - am);
                }
                line[end] += d * am;
            }
            let span = &mut self.spans[y];
            *span = (span.0.min(i as u16), span.1.max(end.max(i + 1) as u16 + 1));
        }
    }

    /// Fill the shape that the edges make, and begin a new one.
    fn fill(&mut self, color: u32) {
        let [top, bottom] = core::mem::replace(&mut self.rows, [TALLEST, 0]);
        for y in top..bottom {
            let (from, to) = core::mem::replace(&mut self.spans[y], (u16::MAX, 0));
            if from >= to {
                continue;
            }
            let row = y * (self.w + 2);
            let cover = &mut self.cover[row + from as usize..row + to as usize];
            let row = y * self.w;
            let pixels = &mut self.pixels[row + from as usize..row + self.clip[2].max(from as usize)];
            let (mut sum, mut i) = (0.0f32, 0);
            while i < cover.len() {
                sum += cover[i];
                cover[i] = 0.0;
                // As long as nothing changes, all pixels are alike.
                let mut end = i + 1;
                while end < cover.len() && cover[end].to_bits() == 0 {
                    end += 1;
                }
                // Edges beyond the right side were left out: go on to there.
                let last = if end == cover.len() { pixels.len() } else { end.min(pixels.len()) };
                let run = i.min(last)..last;
                let part = (sum.abs() * 256.0) as u32;
                if part >= 250 {
                    pixels[run].fill(color);
                } else if part > 2 {
                    let mix = |under: u32| {
                        let both = |mask: u32| ((under & mask) * (256 - part) + (color & mask) * part) >> 8 & mask;
                        both(0xff00ff) | both(0x00ff00)
                    };
                    pixels[run].iter_mut().for_each(|pixel| *pixel = mix(*pixel));
                }
                i = end;
            }
        }
    }

    fn shape(&mut self, points: &[Point]) {
        for (i, a) in points.iter().enumerate() {
            self.edge(*a, points[(i + 1) % points.len()]);
        }
    }

    fn circle(&mut self, (x, y): Point, r: f32) {
        const C: f32 = 0.924;
        const S: f32 = 0.383;
        self.shape(&[(C, S), (S, C), (-S, C), (-C, S), (-C, -S), (-S, -C), (S, -C), (C, -S)].map(|(a, b)| (x + a * r, y + b * r)));
    }

    /// One straight part of a line. All turn the same way round, so they may lie over each other.
    fn stroke(&mut self, a: Point, b: Point, half: f32) {
        let [left, top, right, bottom] = self.clip.map(|side| side as f32);
        let outside = a.0.max(b.0) + half < left || a.0.min(b.0) - half > right || a.1.max(b.1) + half < top || a.1.min(b.1) - half > bottom;
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = root(dx * dx + dy * dy);
        if outside || length < 0.01 {
            return;
        }
        let (nx, ny) = (-dy / length * half, dx / length * half);
        self.shape(&[(b.0 + nx, b.1 + ny), (a.0 + nx, a.1 + ny), (a.0 - nx, a.1 - ny), (b.0 - nx, b.1 - ny)]);
        if half > 1.5 {
            self.circle(b, half);
        }
    }

    fn paint_all(&mut self, color: u32) {
        let [left, top, right, bottom] = self.clip;
        for y in top..bottom {
            self.pixels[y * self.w + left..y * self.w + right].fill(color);
        }
    }

    /// Text with its middle at `at`, along the direction (dx, dy). `dot` is the size of a dot.
    fn text(&mut self, text: &str, at: Point, (dx, dy): Point, dot: f32, color: u32) {
        let count = text.len() as f32 * 6.0 - 1.0;
        for (grow, color) in [(0.75, 0xffffff), (0.05, color)] {
            for (i, c) in text.bytes().enumerate() {
                for (column, &bits) in glyph(c).iter().enumerate() {
                    // Dots below each other in one piece.
                    let mut row = 0;
                    while row < 8 {
                        let run = (bits >> row).trailing_ones();
                        if run > 0 {
                            let left = (i as f32 * 6.0 + column as f32 - count / 2.0 - grow) * dot;
                            let right = left + (1.0 + 2.0 * grow) * dot;
                            let top = (row as f32 - 3.5 - grow) * dot;
                            let bottom = top + (run as f32 + 2.0 * grow) * dot;
                            let turn = |(x, y): Point| (at.0 + x * dx - y * dy, at.1 + x * dy + y * dx);
                            self.shape(&[(left, top), (right, top), (right, bottom), (left, bottom)].map(turn));
                        }
                        row += run.max(1);
                    }
                }
            }
            self.fill(color);
        }
    }

    /// The place that was searched for.
    pub fn pin(&mut self, (x, y): Point) {
        self.clip = [0, 0, self.w, self.h];
        for (grow, color) in [(4.0, 0xffffff), (0.0, 0xd0342c)] {
            self.shape(&[(x, y + grow), (x - 20.0 - grow, y - 40.0), (x + 20.0 + grow, y - 40.0)]);
            self.fill(color);
            self.circle((x, y - 48.0), 23.0 + grow);
            self.fill(color);
        }
        self.circle((x, y - 48.0), 9.0);
        self.fill(0xffffff);
    }
}

/// A tile, or a part of a larger one, and where it goes.
#[derive(Clone, Copy)]
pub struct Piece<'a> {
    pub data: &'a [u8],
    left: f32,
    top: f32,
    side: f32,
    clip: [usize; 4],
}

const LAND: u32 = 0xf4f1ea;
const WATER: u32 = 0xa6cfe6;
const BORDER: u32 = 0xa07fb0;
const HOUSES: u32 = 0xdcd2c6;

/// Colors of areas, in the order in which they are drawn.
static AREAS: [(&str, &[(&str, u32)]); 5] = [
    ("ocean", &[("", WATER)]),
    ("land", &[
        ("residential", 0xe9e5de), ("industrial", 0xe5dfe6), ("railway", 0xe5dfe6), ("commercial", 0xf0e2dc), ("retail", 0xf2dcd6),
        ("farmland", 0xf0ebd3), ("farmyard", 0xe9dfc4), ("garages", 0xe0dcd5), ("brownfield", 0xdad5c2), ("landfill", 0xdad5c2),
        ("quarry", 0xd5d1cb), ("bare_rock", 0xdedad4), ("scree", 0xe5e0d8), ("sand", 0xf3e7c3), ("beach", 0xf6e9b8), ("glacier", 0xe6f2f7),
        ("grass", 0xd2e8bd), ("grassland", 0xd2e8bd), ("meadow", 0xd2e8bd), ("village_green", 0xd2e8bd), ("greenfield", 0xe3ead0), ("heath", 0xd9dfae),
        ("orchard", 0xc6dfa8), ("vineyard", 0xcfdfa6), ("plant_nursery", 0xc6dfa8), ("allotments", 0xd0e2c2), ("recreation_ground", 0xd2e8bd),
        ("golf_course", 0xc4e5b2), ("forest", 0xb9dab0), ("scrub", 0xc6dcb2), ("park", 0xc5e6bb), ("garden", 0xcbe6c0), ("cemetery", 0xc3d8bf),
        ("grave_yard", 0xc3d8bf), ("playground", 0xd9efca), ("miniature_golf", 0xc4e5b2),
        ("swamp", 0xc9dfcc), ("marsh", 0xc9dfcc), ("bog", 0xc9dfcc), ("wet_meadow", 0xc9dfcc),
    ]),
    ("sites", &[
        ("university", 0xf0ead6), ("college", 0xf0ead6), ("school", 0xf0ead6), ("hospital", 0xf6e0de), ("prison", 0xe2dcd8), ("parking", 0xeceae6),
        ("sports_center", 0xcfe8d0), ("construction", 0xe2dccb), ("danger_area", 0xf0d8d4),
    ]),
    ("water_polygons", &[("water", WATER), ("river", WATER), ("basin", WATER), ("reservoir", WATER), ("dock", WATER), ("canal", WATER), ("swimming_pool", 0xb5dcf0), ("glacier", 0xe6f2f7)]),
    ("pier_polygons", &[("pier", LAND), ("breakwater", 0xd5d1cb), ("groyne", 0xd5d1cb)]),
];

/// A kind of street: its width in meters, at least so many pixels, and its color. The last is on top.
type Street = (&'static str, f32, f32, u32);
static STREETS: [Street; 29] = [
    ("taxiway", 15.0, 1.0, 0xd4cfd8), ("runway", 45.0, 2.0, 0xd4cfd8),
    ("path", 1.5, 1.3, 0xc9a98c), ("track", 2.5, 1.3, 0xc9a98c), ("footway", 1.5, 1.3, 0xd7b9a5), ("steps", 1.5, 1.3, 0xd98f7d), ("cycleway", 1.5, 1.3, 0x86a5d2),
    ("bridleway", 1.5, 1.3, 0xb8c79c), ("subway", 1.5, 1.2, 0xb3afbb), ("light_rail", 1.5, 1.5, 0x9692a0), ("tram", 1.0, 1.5, 0x9692a0), ("narrow_gauge", 1.5, 1.5, 0x8a8693),
    ("funicular", 1.5, 1.5, 0x8a8693), ("monorail", 1.5, 1.5, 0x8a8693), ("rail", 2.0, 1.8, 0x8a8693),
    ("service", 4.0, 1.2, 0xfdfdfd), ("pedestrian", 6.0, 1.6, 0xf0eef2), ("living_street", 6.0, 1.6, 0xf6f5f6), ("residential", 7.0, 1.6, 0xfdfdfd), ("unclassified", 7.0, 1.6, 0xfdfdfd), ("busway", 6.0, 1.6, 0xfdfdfd),
    ("tertiary", 9.0, 2.0, 0xfdfdfd), ("secondary", 11.0, 2.4, 0xfaf0a6), ("primary", 13.0, 2.8, 0xf9d488), ("trunk", 15.0, 3.2, 0xf4b183), ("motorway", 18.0, 3.6, 0xe98f7e),
    ("raceway", 10.0, 2.0, 0xf2c4c4), ("ferry", 1.0, 1.5, 0x7fa9c9), ("", 1.0, 1.0, 0),
];
const FIRST_ROAD: usize = 15; // from here on they have borders

// Styles of labels: size of a dot and color.
static STYLES: [(f32, u32); 10] = [
    (3.3, 0x5c4a66), (4.2, 0x222222), (3.7, 0x222222), (3.3, 0x333333), (3.0, 0x444444), (2.7, 0x555555), (2.6, 0x3a6f94), (2.5, 0x4a4038), (2.0, 0x8a7d70), (2.5, 0x3a5fa0),
];
const COUNTRY: u8 = 0;
const LAKE: u8 = 6;
const STREET: u8 = 7;
const NUMBERS: u8 = 8;
const STATION: u8 = 9;

/// Kinds of places from important to not so important, with their style, and how large a tile of
/// level 14 must be at least for them, in pixels.
static PLACES: [(&str, u8, f64); 14] = [
    ("capital", 1, 0.0), ("state_capital", 2, 0.0), ("city", 2, 0.0), ("town", 3, 20.0), ("borough", 3, 60.0), ("suburb", 4, 60.0), ("village", 4, 60.0), ("quarter", 5, 250.0), ("neighbourhood", 5, 350.0),
    ("hamlet", 5, 250.0), ("island", 5, 60.0), ("islet", 5, 700.0), ("locality", 5, 700.0), ("isolated_dwelling", 5, 700.0),
];

impl Canvas<'_> {
    fn areas(&mut self, lists: &mut Lists, piece: &Piece) {
        self.clip = piece.clip;
        self.paint_all(LAND);
        for (name, kinds) in &AREAS {
            let mut names = [""; 64];
            names.iter_mut().zip(*kinds).for_each(|(to, (name, _))| *to = name);
            let Some(layer) = lists.open(piece.data, name, &names[..kinds.len()]) else { continue };
            for data in layer.features() {
                let feature = Feature::read(data);
                let kind = if kinds.len() == 1 { 1 } else { layer.kind(lists, &feature) };
                if let Some((_, color)) = (kind as usize).checked_sub(1).and_then(|kind| kinds.get(kind)) {
                    self.area(piece, layer.scale, &feature, *color);
                }
            }
        }
    }

    fn area(&mut self, piece: &Piece, scale: f32, feature: &Feature, color: u32) {
        if feature.kind != 3 {
            return;
        }
        let scale = scale * piece.side;
        let (mut start, mut last) = ((0.0, 0.0), (0.0, 0.0));
        walk(feature.geometry, |step, x, y| {
            let point = (piece.left + x as f32 * scale, piece.top + y as f32 * scale);
            match step {
                Step::Move => (start, last) = (point, point),
                Step::Line => {
                    self.edge(last, point);
                    last = point;
                }
                Step::Close => self.edge(last, start),
            }
        });
        self.fill(color);
    }

    fn line(&mut self, piece: &Piece, scale: f32, feature: &Feature, width: f32, color: u32) {
        if feature.kind != 2 {
            return;
        }
        let scale = scale * piece.side;
        let mut last = (0.0, 0.0);
        walk(feature.geometry, |step, x, y| {
            let point = (piece.left + x as f32 * scale, piece.top + y as f32 * scale);
            match step {
                Step::Move if width > 3.0 => self.circle(point, width / 2.0),
                Step::Line => self.stroke(last, point, width / 2.0),
                _ => {}
            }
            last = point;
        });
        self.fill(color);
    }

    /// `meter` is its length in pixels.
    fn lines(&mut self, lists: &mut Lists, piece: &Piece, meter: f32) {
        self.clip = piece.clip;
        if let Some(layer) = lists.open(piece.data, "water_lines", &["river", "canal", "stream", "ditch"]) {
            for data in layer.features() {
                let feature = Feature::read(data);
                let width = [0.0, 12.0, 10.0, 3.0, 2.0][layer.kind(lists, &feature) as usize];
                if width > 0.0 {
                    self.line(piece, layer.scale, &feature, (width * meter).max(1.2), WATER);
                }
            }
        }
        if let Some(layer) = lists.open(piece.data, "street_polygons", &[]) {
            for data in layer.features() {
                self.area(piece, layer.scale, &Feature::read(data), 0xf0eef2);
            }
        }
        if let Some(layer) = lists.open(piece.data, "buildings", &[]) {
            for data in layer.features() {
                self.area(piece, layer.scale, &Feature::read(data), HOUSES);
            }
        }

        let names = STREETS.map(|street| street.0);
        for name in ["ferries", "streets"] {
            let Some(layer) = lists.open(piece.data, name, &names) else { continue };
            let mut count = 0;
            for data in layer.features() {
                let feature = Feature::read(data);
                let (mut kind, mut tunnel) = (0, false);
                layer.tags(feature.tags, |key, value| match key {
                    KIND => kind = lists.kinds[value],
                    TUNNEL => tunnel = lists.values[value] != (0, NUMBER),
                    _ => {}
                });
                if kind > 0 && count < FEATURES {
                    lists.features[count] = (part_of(piece.data, data), kind - 1 | (tunnel as u8) << 7);
                    count += 1;
                }
            }
            // All borders first, so that crossings are open.
            for border in [true, false] {
                for (kind, &(_, wide, least, color)) in STREETS.iter().enumerate() {
                    let width = (wide * meter).max(least * (0.45 + meter * 4.0).min(1.0));
                    let edge = (width * 0.25).clamp(1.5, 4.0);
                    if border && (kind < FIRST_ROAD || width < 3.0) {
                        continue;
                    }
                    for &(at, what) in lists.features[..count].iter().filter(|feature| feature.1 & 0x7f == kind as u8) {
                        let feature = Feature::read(part(piece.data, at));
                        let mix = |a: u32, b: u32| (a & 0xfefefe) / 2 + (b & 0xfefefe) / 2;
                        let color = if border { mix(color, 0x8c7a68) } else { color };
                        let color = if what & 0x80 != 0 { mix(color, LAND) } else { color };
                        self.line(piece, layer.scale, &feature, if border { width + edge } else { width }, color);
                    }
                }
            }
        }

        if let Some(layer) = lists.open(piece.data, "boundaries", &[]) {
            for data in layer.features() {
                let feature = Feature::read(data);
                let (mut level, mut at_sea) = (0.0, false);
                layer.tags(feature.tags, |key, value| match key {
                    LEVEL => level = f32::from_bits(lists.values[value].0),
                    AT_SEA => at_sea = lists.values[value] != (0, NUMBER),
                    _ => {}
                });
                if !at_sea {
                    self.line(piece, layer.scale, &feature, if level <= 2.0 { 3.0 } else { 1.5 }, BORDER);
                }
            }
        }
    }
}

impl Lists {
    /// Collect what has a name in one piece.
    fn collect(&mut self, count: &mut usize, piece: &Piece, number: usize, view: &View) {
        let close = view.size / (1 << CLOSEST) as f64;
        let kinds = PLACES.map(|place| place.0);
        let streets = STREETS.map(|street| street.0);
        const STOPS: [&str; 3] = ["station", "halt", "aerodrome"];
        let layers: [(&str, &[&str]); 6] = [
            ("boundary_labels", &[]), ("place_labels", &kinds), ("water_polygons_labels", &[]),
            ("public_transport", &STOPS), ("street_labels", &streets), ("addresses", &[]),
        ];
        for (nth, (name, kinds)) in layers.into_iter().enumerate() {
            if nth == 2 && close < 60.0 || nth == 3 && close < 600.0 || nth == 5 && close < 5000.0 {
                continue;
            }
            let Some(layer) = self.open(piece.data, name, kinds) else { continue };
            for data in layer.features() {
                let feature = Feature::read(data);
                let (mut kind, mut people, mut level, mut area) = (0, 0, 0, 0);
                let mut names = [None; 4]; // local, English, the number of a road, of a house
                layer.tags(feature.tags, |key, value| match key {
                    KIND => kind = self.kinds[value] as usize,
                    PEOPLE => people = self.values[value].0,
                    LEVEL => level = self.values[value].0,
                    AREA => area = self.values[value].0,
                    NAME => names[0] = Some(self.values[value]),
                    ENGLISH => names[1] = Some(self.values[value]),
                    REF => names[2] = Some(self.values[value]),
                    HOUSE => names[3] = Some(self.values[value]),
                    _ => {}
                });
                let (style, order) = match nth {
                    0 if f32::from_bits(level) == 2.0 => (COUNTRY, (u32::MAX - area) as u64),
                    1 if kind > 0 && close >= PLACES[kind - 1].2 => {
                        let (_, style, _) = PLACES[kind - 1];
                        // Large towns are as important as cities.
                        let class = if f32::from_bits(people) > 300_000.0 { 2 } else { kind.max(3) } as u64;
                        (if kind == 4 && f32::from_bits(people) > 100_000.0 { 2 } else { style }, class << 40 | (u32::MAX - people) as u64)
                    }
                    2 if f32::from_bits(area) as f64 * close * close > 4e10 => (LAKE, 20 << 40 | (u32::MAX - area) as u64),
                    3 if kind > 0 => (STATION, 19 << 40),
                    4 if kind > FIRST_ROAD && close > 500.0 => (STREET, (60 - kind as u64) << 40),
                    5 => (NUMBERS, 99 << 40),
                    _ => continue,
                };
                let names = match nth {
                    5 => [names[3], None],
                    4 => [names[0], names[2]],
                    _ => [names[0], names[1]],
                };
                // The first one that we can draw completely.
                let good = |&name: &Part| {
                    let text = core::str::from_utf8(part(piece.data, name)).unwrap_or("");
                    (1..=60).contains(&text.len()) && text.chars().all(|c| plain(c).is_some())
                };
                let Some(name) = names.into_iter().flatten().find(good) else { continue };
                if *count < LABELS {
                    let feature = part_of(piece.data, data);
                    self.labels[*count] = Label { order, piece: number as u8, style, scale: layer.scale, feature, name };
                    *count += 1;
                }
            }
        }
    }
}

impl Canvas<'_> {
    fn labels(&mut self, lists: &mut Lists, pieces: &[Piece], view: &View) {
        self.clip = [0, 0, self.w, self.h];
        let mut count = 0;
        for (i, piece) in pieces.iter().enumerate() {
            lists.collect(&mut count, piece, i, view);
        }
        lists.labels[..count].sort_unstable_by_key(|label| label.order);
        let mut shown = 0;
        for label in &lists.labels[..count] {
            if shown == SHOWN {
                break;
            }
            let piece = &pieces[label.piece as usize];
            let mut text = [0; 60];
            let mut length = 0;
            let name = core::str::from_utf8(part(piece.data, label.name)).unwrap_or("");
            for c in name.chars().filter_map(plain) {
                text[length] = c;
                length += 1;
            }
            let Ok(text) = core::str::from_utf8(&text[..length]) else { continue };
            let (dot, color) = STYLES[label.style as usize];
            let width = length as f32 * 6.0 * dot;
            let feature = Feature::read(part(piece.data, label.feature));
            let scale = label.scale * piece.side;

            let mut points = [(0.0, 0.0); POINTS];
            let mut size = 0;
            walk(feature.geometry, |step, x, y| {
                if size < POINTS && (size == 0 || step == Step::Line) {
                    points[size] = (piece.left + x as f32 * scale, piece.top + y as f32 * scale);
                    size += 1;
                }
            });
            let points = &points[..size];
            let Some((at, direction)) = (match feature.kind {
                1 => points.first().map(|&point| (point, (1.0, 0.0))),
                2 => along(points, width),
                _ => None,
            }) else {
                continue;
            };
            let [left, top, right, bottom] = piece.clip.map(|side| side as f32);
            if !(left..right).contains(&at.0) || !(top..bottom).contains(&at.1) {
                continue; // it belongs to the neighbour
            }
            let high = 9.0 * dot;
            let (w, h) = (width * direction.0.abs() + high * direction.1.abs(), width * direction.1.abs() + high * direction.0.abs());
            let area = [at.0 - w / 2.0, at.1 - h / 2.0, at.0 + w / 2.0, at.1 + h / 2.0];
            let hash = text.bytes().fold(5381u32, |hash, c| hash.wrapping_mul(33) ^ c as u32);
            let hits = |other: &Taken| {
                // The same street again only far away.
                let more = if other.name == hash && label.style != NUMBERS { 450.0 } else { 6.0 };
                area[0] < other.area[2] + more && area[2] > other.area[0] - more && area[1] < other.area[3] + more && area[3] > other.area[1] - more
            };
            if area[0] < 0.0 || area[1] < 0.0 || area[2] > self.w as f32 || area[3] > self.h as f32 || lists.taken[..shown].iter().any(hits) {
                continue;
            }
            lists.taken[shown] = Taken { area, name: hash };
            shown += 1;
            self.text(text, at, direction, dot, color);
        }
    }
}

/// The middle of a line, and its direction there, if it is long and straight enough for a text.
fn along(points: &[Point], width: f32) -> Option<(Point, Point)> {
    let length = |a: Point, b: Point| root((b.0 - a.0) * (b.0 - a.0) + (b.1 - a.1) * (b.1 - a.1));
    let all: f32 = points.windows(2).map(|pair| length(pair[0], pair[1])).sum();
    if all < width || points.len() < 2 {
        return None;
    }
    let find = |mut far: f32| {
        for pair in points.windows(2) {
            let part = length(pair[0], pair[1]);
            if far <= part && part > 0.0 {
                let t = far / part;
                return (pair[0].0 + (pair[1].0 - pair[0].0) * t, pair[0].1 + (pair[1].1 - pair[0].1) * t);
            }
            far -= part;
        }
        points[points.len() - 1]
    };
    let (a, b) = (find((all - width) / 2.0), find((all + width) / 2.0));
    let straight = length(a, b);
    if straight < width * 0.95 {
        return None;
    }
    let sign = if b.0 < a.0 { -1.0 } else { 1.0 };
    Some((((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), ((b.0 - a.0) / straight * sign, (b.1 - a.1) / straight * sign)))
}

/// Draw the view with the tiles that `find` has. Instead of a missing one it takes parts of a larger
/// one, or smaller ones.
pub fn draw<'a>(canvas: &mut Canvas, lists: &mut Lists, view: &View, mut find: impl FnMut(Tile) -> Option<&'a [u8]>) {
    const PIECES: usize = 64;
    let mut pieces = [Piece { data: &[], left: 0.0, top: 0.0, side: 0.0, clip: [0; 4] }; PIECES];
    let mut count = 0;
    let (w, h) = (canvas.w, canvas.h);
    canvas.clip = [0, 0, w, h];
    canvas.paint_all(0xdedbd5); // nothing known
    // Where a tile is on the canvas.
    let place = |tile: Tile| {
        let side = view.size / (1u32 << tile.z) as f64;
        let left = tile.x as f64 * side - view.x * view.size + w as f64 / 2.0;
        let top = tile.y as f64 * side - view.y * view.size + h as f64 / 2.0;
        (left, top, side)
    };
    let mut add = |tile: Tile, within: Tile, data: &'a [u8]| {
        let (left, top, side) = place(within);
        let limit = |at: f64, most: usize| (at + 0.5).clamp(0.0, most as f64) as usize;
        let clip = [limit(left, w), limit(top, h), limit(left + side, w), limit(top + side, h)];
        if count < PIECES && clip[0] < clip[2] && clip[1] < clip[3] {
            let (left, top, side) = place(tile);
            pieces[count] = Piece { data, left: left as f32, top: top as f32, side: side as f32, clip };
            count += 1;
        }
    };
    for tile in view.tiles(w, h) {
        let larger = (0..=tile.z).find_map(|up| {
            let larger = Tile { z: tile.z - up, x: tile.x >> up, y: tile.y >> up };
            find(larger).map(|data| (larger, data))
        });
        // A much larger one has few details.
        match larger {
            Some((larger, data)) if larger.z + 1 >= tile.z || tile.z == CLOSEST => add(larger, tile, data),
            _ => {
                if let Some((larger, data)) = larger {
                    add(larger, tile, data);
                }
                for i in 0..4 {
                    let smaller = Tile { z: tile.z + 1, x: tile.x * 2 + i % 2, y: tile.y * 2 + i / 2 };
                    if let Some(data) = find(smaller) {
                        add(smaller, smaller, data);
                    }
                }
            }
        }
    }
    let pieces = &pieces[..count];

    // The length of a meter depends on how far north it is: 1 / cosh(pi (1 - 2 y)).
    let angle = core::f64::consts::PI * (1.0 - 2.0 * view.y);
    let (mut term, mut cosh) = (1.0, 1.0);
    for i in 1..12 {
        term *= angle * angle / ((2 * i - 1) * 2 * i) as f64;
        cosh += term;
    }
    let meter = (view.size * cosh / 40_075_017.0) as f32;
    for piece in pieces {
        canvas.areas(lists, piece);
        canvas.lines(lists, piece, meter);
    }
    canvas.labels(lists, pieces, view);
}
