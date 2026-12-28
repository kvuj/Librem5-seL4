//! Signatures on the curves P-256 and P-384, for certificates (cert.rs). It only checks them. Nothing here is
//! secret, so it may take a different time for each number. (The secret work on P-256 is in sae.rs.)
//! No hardware, so it is tested on a computer (tests/ecdsa.rs).
//! Sources: FIPS 186-4; adding points: Renes, Costello, Batina 2015, algorithm 4.

/// a - b if that is not negative.
fn reduce(a: &mut [u64], carry: bool, b: &[u64]) {
    if !carry && a.iter().rev().lt(b.iter().rev()) {
        return;
    }
    let mut borrow = false;
    for (a, b) in a.iter_mut().zip(b) {
        let (rest, one) = a.overflowing_sub(*b);
        let (rest, two) = rest.overflowing_sub(borrow as u64);
        (*a, borrow) = (rest, one | two);
    }
}

/// a + b, and what does not fit.
fn plus(a: &mut [u64], b: &[u64]) -> bool {
    a.iter_mut().zip(b).fold(false, |carry, (a, b)| {
        let sum = *a as u128 + *b as u128 + carry as u128;
        *a = sum as u64;
        sum >> 64 != 0
    })
}

/// -1 / m modulo 2^64, for `times`.
pub fn inverse(m: &[u64]) -> u64 {
    (0..6).fold(1u64, |x, _| x.wrapping_mul(2u64.wrapping_sub(m[0].wrapping_mul(x)))).wrapping_neg()
}

/// a * b / 2^(64 n) modulo m ("Montgomery"), where m has n parts, at most N.
pub fn times<const N: usize>(a: &[u64; N], b: &[u64; N], m: &[u64], inverse: u64) -> [u64; N] {
    let n = m.len();
    let (mut t, mut above) = ([0u64; N], 0u128);
    for i in 0..n {
        let mut add = |by: u64, number: &[u64]| {
            let mut carry = 0;
            for (t, number) in t.iter_mut().zip(number) {
                let sum = *t as u128 + by as u128 * *number as u128 + carry as u128;
                (*t, carry) = (sum as u64, (sum >> 64) as u64);
            }
            above += carry as u128;
            t[0]
        };
        let low = add(b[i], &a[..n]);
        add(low.wrapping_mul(inverse), m);
        t.copy_within(1..n, 0);
        t[n - 1] = above as u64;
        above >>= 64;
    }
    reduce(&mut t[..n], above != 0, m);
    t
}

/// 2^(128 n) modulo m, by doubling: `times` with this multiplies by 2^(64 n).
pub fn square<const N: usize>(m: &[u64]) -> [u64; N] {
    let mut out = [0; N];
    out[0] = 1;
    for _ in 0..m.len() * 128 {
        let copy = out;
        let carry = plus(&mut out[..m.len()], &copy);
        reduce(&mut out[..m.len()], carry, m);
    }
    out
}

type Number = [u64; 6]; // the lowest first; P-256 uses four of them

/// y * y = x * x * x - 3 * x + b
pub struct Curve {
    field: &'static [u64],
    order: &'static [u64], // how many points there are
    b: Number,
    start: [Number; 2],
}

pub static P256: Curve = Curve {
    field: &[0xffffffffffffffff, 0xffffffff, 0x0, 0xffffffff00000001],
    order: &[0xf3b9cac2fc632551, 0xbce6faada7179e84, 0xffffffffffffffff, 0xffffffff00000000],
    b: [0x3bce3c3e27d2604b, 0x651d06b0cc53b0f6, 0xb3ebbd55769886bc, 0x5ac635d8aa3a93e7, 0x0, 0x0],
    start: [[0xf4a13945d898c296, 0x77037d812deb33a0, 0xf8bce6e563a440f2, 0x6b17d1f2e12c4247, 0x0, 0x0], [0xcbb6406837bf51f5, 0x2bce33576b315ece, 0x8ee7eb4a7c0f9e16, 0x4fe342e2fe1a7f9b, 0x0, 0x0]],
};
pub static P384: Curve = Curve {
    field: &[0xffffffff, 0xffffffff00000000, 0xfffffffffffffffe, 0xffffffffffffffff, 0xffffffffffffffff, 0xffffffffffffffff],
    order: &[0xecec196accc52973, 0x581a0db248b0a77a, 0xc7634d81f4372ddf, 0xffffffffffffffff, 0xffffffffffffffff, 0xffffffffffffffff],
    b: [0x2a85c8edd3ec2aef, 0xc656398d8a2ed19d, 0x314088f5013875a, 0x181d9c6efe814112, 0x988e056be3f82d19, 0xb3312fa7e23ee7e4],
    start: [[0x3a545e3872760ab7, 0x5502f25dbf55296c, 0x59f741e082542a38, 0x6e1d3b628ba79b98, 0x8eb1c71ef320ad74, 0xaa87ca22be8b0537], [0x7a431d7c90ea0e5f, 0xa60b1ce1d7e819d, 0xe9da3113b5f0b8c0, 0xf8f41dbd289a147c, 0x5d9e98bf9292dc29, 0x3617de4a96262c6f]],
};

/// Counting modulo m. All numbers are kept times 2^(64 n).
struct Field {
    m: &'static [u64],
    inverse: u64,
    square: Number,
}

impl Field {
    fn new(m: &'static [u64]) -> Field {
        Field { m, inverse: inverse(m), square: square(m) }
    }
    fn times(&self, a: Number, b: Number) -> Number {
        times(&a, &b, self.m, self.inverse)
    }
    fn plus(&self, mut a: Number, b: Number) -> Number {
        let n = self.m.len();
        let carry = plus(&mut a[..n], &b);
        reduce(&mut a[..n], carry, self.m);
        a
    }
    fn minus(&self, a: Number, b: Number) -> Number {
        let mut negative = [0; 6];
        negative[..self.m.len()].copy_from_slice(self.m);
        reduce(&mut negative, true, &b); // m - b, at most m
        self.plus(a, negative)
    }
    fn enter(&self, a: Number) -> Number {
        self.times(a, self.square)
    }
    fn leave(&self, a: Number) -> Number {
        self.times(a, [1, 0, 0, 0, 0, 0])
    }
    /// 1 / a, which is a^(m - 2).
    fn invert(&self, a: Number) -> Number {
        let one = self.enter([1, 0, 0, 0, 0, 0]);
        (0..self.m.len() * 64).rev().fold(one, |result, i| {
            let result = self.times(result, result);
            // Only the lowest part changes: it is larger than 1 for all four numbers.
            let part = self.m[i / 64] - if i < 64 { 2 } else { 0 };
            if part >> (i % 64) & 1 != 0 { self.times(result, a) } else { result }
        })
    }
}

/// The point (x / z, y / z). With z = 0 it is the neutral one.
type Point = [Number; 3];

/// Also right for twice the same point and for the neutral one.
fn add(f: &Field, d: Number, [ax, ay, az]: Point, [bx, by, bz]: Point) -> Point {
    let (xx, yy, zz) = (f.times(ax, bx), f.times(ay, by), f.times(az, bz));
    let cross = |a, b, c, d, e, g| f.minus(f.minus(f.times(f.plus(a, b), f.plus(c, d)), e), g);
    let (xy, yz, xz) = (cross(ax, ay, bx, by, xx, yy), cross(ay, az, by, bz, yy, zz), cross(ax, az, bx, bz, xx, zz));
    let three = |a| f.plus(f.plus(a, a), a);
    let (zz3, first) = (three(zz), three(f.minus(xz, f.times(d, zz))));
    let (low, high) = (f.minus(yy, first), f.plus(yy, first));
    let second = three(f.minus(f.minus(f.times(d, xz), zz3), xx));
    let third = f.minus(three(xx), zz3);
    [
        f.minus(f.times(xy, high), f.times(yz, second)),
        f.plus(f.times(high, low), f.times(third, second)),
        f.plus(f.times(yz, low), f.times(xy, third)),
    ]
}

/// A number with the highest byte first, if it is less than m.
fn read(bytes: &[u8], m: &[u64]) -> Option<Number> {
    let zeros = bytes.iter().take_while(|&&byte| byte == 0).count();
    let bytes = &bytes[zeros..];
    if bytes.len() > m.len() * 8 {
        return None;
    }
    let mut out = [0; 6];
    bytes.iter().rev().enumerate().for_each(|(i, &byte)| out[i / 8] |= (byte as u64) << (i % 8 * 8));
    out[..m.len()].iter().rev().lt(m.iter().rev()).then_some(out)
}

impl Curve {
    /// Bytes in a number.
    pub fn size(&self) -> usize {
        self.field.len() * 8
    }

    /// Did the owner of the key (x and y) sign this hash with the numbers r and s?
    pub fn signed(&self, key: &[u8], hash: &[u8], r: &[u8], s: &[u8]) -> bool {
        self.check(key, hash, r, s).unwrap_or(false)
    }

    fn check(&self, key: &[u8], hash: &[u8], r: &[u8], s: &[u8]) -> Option<bool> {
        let (r, s) = (read(r, self.order)?, read(s, self.order)?);
        if r == [0; 6] || s == [0; 6] || key.len() != self.size() * 2 {
            return None;
        }
        let f = Field::new(self.field);
        let (x, y) = key.split_at(self.size());
        let (x, y) = (f.enter(read(x, self.field)?), f.enter(read(y, self.field)?));
        let (b, one) = (f.enter(self.b), f.enter([1, 0, 0, 0, 0, 0]));
        let right = f.plus(f.minus(f.times(f.times(x, x), x), f.plus(f.plus(x, x), x)), b);
        if f.times(y, y) != right {
            return None; // not on the curve
        }

        // The first bytes of the hash, as a number. It may be larger than the order, but not twice.
        let hash = &hash[..hash.len().min(self.size())];
        let mut number = [0; 6];
        hash.iter().rev().enumerate().for_each(|(i, &byte)| number[i / 8] |= (byte as u64) << (i % 8 * 8));
        reduce(&mut number[..self.order.len()], false, self.order);

        let n = Field::new(self.order);
        let by = n.invert(n.enter(s));
        // `by` is still times 2^(64 n), so these are not any more.
        let (first, second) = (n.times(number, by), n.times(r, by));
        let start = [f.enter(self.start[0]), f.enter(self.start[1]), one];
        let own = [x, y, one];
        let both = add(&f, b, start, own);
        let [x, _, z] = (0..self.size() * 8).rev().fold([[0; 6], one, [0; 6]], |sum, i| {
            let sum = add(&f, b, sum, sum);
            let bit = |number: &Number| number[i / 64] >> (i % 64) & 1 != 0;
            match (bit(&first), bit(&second)) {
                (true, true) => add(&f, b, sum, both),
                (true, false) => add(&f, b, sum, start),
                (false, true) => add(&f, b, sum, own),
                _ => sum,
            }
        });
        if z == [0; 6] {
            return None;
        }
        let mut x = f.leave(f.times(x, f.invert(z)));
        reduce(&mut x[..self.order.len()], false, self.order);
        Some(x == r)
    }
}
