//! The login of WPA3 ("SAE"): both sides prove that they know the password, and nobody who listens
//! or pretends to be the other side can try passwords later. It needs points on the curve P-256.
//! No hardware, so it is tested on a computer (tests/sae.rs).
//! Sources: IEEE 802.11 (12.4), FIPS 186-4; adding points: Renes, Costello, Batina 2015, algorithm 4.
//!
//! What depends on the password always takes the same steps, so that the time tells nothing.

use crate::wpa::{hmac256, kdf256, KEY};

/// 256 bits, the lowest first.
type Number = [u64; 4];

const P: Number = [0xffff_ffff_ffff_ffff, 0xffff_ffff, 0, 0xffff_ffff_0000_0001];
/// How many points there are.
const ORDER: Number = [0xf3b9_cac2_fc63_2551, 0xbce6_faad_a717_9e84, 0xffff_ffff_ffff_ffff, 0xffff_ffff_0000_0000];
const B: Number = [0x3bce_3c3e_27d2_604b, 0x651d_06b0_cc53_b0f6, 0xb3eb_bd55_7698_86bc, 0x5ac6_35d8_aa3a_93e7];
const ONE: Number = [1, 0, 0, 0];
/// 2^512 modulo P: `times` with this makes a `Field`.
const SQUARE: Number = [3, 0xffff_fffb_ffff_ffff, 0xffff_ffff_ffff_fffe, 0x4_ffff_fffd];

fn read(bytes: &[u8]) -> Number {
    core::array::from_fn(|i| u64::from_be_bytes(core::array::from_fn(|k| bytes[(3 - i) * 8 + k])))
}

fn bytes(number: Number) -> [u8; 32] {
    core::array::from_fn(|i| number[3 - i / 8].to_be_bytes()[i % 8])
}

/// `a` if `first`, or `b`.
fn choose(first: bool, a: Number, b: Number) -> Number {
    let mask = core::hint::black_box(0u64.wrapping_sub(first as u64));
    core::array::from_fn(|i| a[i] & mask | b[i] & !mask)
}

fn plus(a: Number, b: Number) -> (Number, bool) {
    let mut carry = false;
    let sum = core::array::from_fn(|i| {
        let (sum, one) = a[i].overflowing_add(b[i]);
        let (sum, two) = sum.overflowing_add(carry as u64);
        carry = one | two;
        sum
    });
    (sum, carry)
}

/// The second part says that `a` was smaller.
fn minus(a: Number, b: Number) -> (Number, bool) {
    let mut borrow = false;
    let rest = core::array::from_fn(|i| {
        let (rest, one) = a[i].overflowing_sub(b[i]);
        let (rest, two) = rest.overflowing_sub(borrow as u64);
        borrow = one | two;
        rest
    });
    (rest, borrow)
}

fn add(a: Number, b: Number, modulus: Number) -> Number {
    let (sum, carry) = plus(a, b);
    let (rest, smaller) = minus(sum, modulus);
    choose(smaller & !carry, sum, rest)
}

/// a * b / 2^256 modulo P ("Montgomery").
fn times(a: Number, b: Number) -> Number {
    let mut t = [0u64; 6];
    for b in b {
        let mut step = |by: u64, number: Number| {
            let mut carry = 0;
            for i in 0..4 {
                let sum = t[i] as u128 + by as u128 * number[i] as u128 + carry as u128;
                (t[i], carry) = (sum as u64, (sum >> 64) as u64);
            }
            let sum = t[4] as u128 + carry as u128;
            (t[4], t[5]) = (sum as u64, t[5] + (sum >> 64) as u64);
            t[0]
        };
        let low = step(b, a);
        step(low, P); // now the lowest part is zero
        t = [t[1], t[2], t[3], t[4], t[5], 0];
    }
    let sum = [t[0], t[1], t[2], t[3]];
    let (rest, smaller) = minus(sum, P);
    choose(smaller & (t[4] == 0), sum, rest)
}

/// A number modulo P, times 2^256.
#[derive(Clone, Copy, PartialEq)]
struct Field(Number);

impl core::ops::Add for Field {
    type Output = Field;
    fn add(self, other: Field) -> Field {
        Field(add(self.0, other.0, P))
    }
}
impl core::ops::Sub for Field {
    type Output = Field;
    fn sub(self, other: Field) -> Field {
        let (rest, smaller) = minus(self.0, other.0);
        Field(choose(smaller, plus(rest, P).0, rest))
    }
}
impl core::ops::Mul for Field {
    type Output = Field;
    fn mul(self, other: Field) -> Field {
        Field(times(self.0, other.0))
    }
}

impl Field {
    const ZERO: Field = Field([0; 4]);

    fn new(number: Number) -> Field {
        Field(times(number, SQUARE))
    }
    fn number(self) -> Number {
        times(self.0, ONE)
    }
    /// The exponent is no secret.
    fn power(self, exponent: Number) -> Field {
        (0..256).rev().fold(Field::new(ONE), |result, bit| {
            let result = result * result;
            if exponent[bit / 64] >> (bit % 64) & 1 != 0 { result * self } else { result }
        })
    }
    /// If there is none, the square of the result is something else.
    fn root(self) -> Field {
        self.power([0, 0x4000_0000, 0x4000_0000_0000_0000, 0x3fff_ffff_c000_0000]) // (P + 1) / 4
    }
    fn choose(first: bool, a: Field, b: Field) -> Field {
        Field(choose(first, a.0, b.0))
    }
}

/// y * y for this x: the curve.
fn curve(x: Field) -> Field {
    x * x * x - (x + x + x) + Field::new(B)
}

/// The point (x / z, y / z). With z = 0 it is the neutral one.
#[derive(Clone, Copy)]
struct Point {
    x: Field,
    y: Field,
    z: Field,
}

impl Point {
    /// Also right for twice the same point and for the neutral one.
    fn plus(self, other: Point) -> Point {
        let (a, b, d) = (self, other, Field::new(B));
        let (xx, yy, zz) = (a.x * b.x, a.y * b.y, a.z * b.z);
        let xy = (a.x + a.y) * (b.x + b.y) - xx - yy;
        let yz = (a.y + a.z) * (b.y + b.z) - yy - zz;
        let xz = (a.x + a.z) * (b.x + b.z) - xx - zz;
        let three = |f: Field| f + f + f;
        let (zz3, first) = (three(zz), three(xz - d * zz));
        let (low, high) = (yy - first, yy + first);
        let second = three(d * xz - zz3 - xx);
        let third = three(xx) - zz3;
        Point { x: xy * high - yz * second, y: high * low + third * second, z: yz * low + xy * third }
    }

    fn times(self, by: Number) -> Point {
        let none = Point { x: Field::ZERO, y: Field::new(ONE), z: Field::ZERO };
        (0..256).rev().fold(none, |sum, bit| {
            let sum = sum.plus(sum);
            let more = sum.plus(self);
            let odd = by[bit / 64] >> (bit % 64) & 1 != 0;
            Point { x: Field::choose(odd, more.x, sum.x), y: Field::choose(odd, more.y, sum.y), z: Field::choose(odd, more.z, sum.z) }
        })
    }

    /// x and y. None for the neutral point.
    fn place(self) -> Option<(Number, Number)> {
        let one = self.z.power([P[0] - 2, P[1], P[2], P[3]]); // 1 / z
        (self.z != Field::ZERO).then(|| ((self.x * one).number(), (self.y * one).number()))
    }

    fn read(place: &[u8]) -> Option<Point> {
        let (x, y) = (read(&place[..32]), read(&place[32..64]));
        let small = minus(x, P).1 && minus(y, P).1;
        let point = Point { x: Field::new(x), y: Field::new(y), z: Field::new(ONE) };
        (small && point.y * point.y == curve(point.x)).then_some(point)
    }
}

/// Agree on a secret with a server (ECDH), for tls.rs. Our secret number and the point to send. None if
/// the seed is one of very few that do not fit.
pub fn key_pair(seed: &[u8; 32]) -> Option<([u8; 32], [u8; 64])> {
    const START: (Number, Number) = (
        [0xf4a1_3945_d898_c296, 0x7703_7d81_2deb_33a0, 0xf8bc_e6e5_63a4_40f2, 0x6b17_d1f2_e12c_4247],
        [0xcbb6_4068_37bf_51f5, 0x2bce_3357_6b31_5ece, 0x8ee7_eb4a_7c0f_9e16, 0x4fe3_42e2_fe1a_7f9b],
    );
    let number = read(seed);
    if !minus(ONE, number).1 || !minus(number, ORDER).1 {
        return None;
    }
    let start = Point { x: Field::new(START.0), y: Field::new(START.1), z: Field::new(ONE) };
    let (x, y) = start.times(number).place()?;
    let mut place = [0; 64];
    place[..32].copy_from_slice(&bytes(x));
    place[32..].copy_from_slice(&bytes(y));
    Some((*seed, place))
}

/// The secret, from our number and the server's point.
pub fn secret(number: &[u8; 32], theirs: &[u8; 64]) -> Option<[u8; 32]> {
    Some(bytes(Point::read(theirs)?.times(read(number)).place()?.0))
}

/// The point that belongs to the password and the two addresses. Looking for it ("hunting and
/// pecking") goes on after it is found.
fn secret_point(password: &[u8], a: [u8; 6], b: [u8; 6]) -> Option<Point> {
    let mut key = [0; 12];
    key[..6].copy_from_slice(&a.max(b));
    key[6..].copy_from_slice(&a.min(b));
    let (mut found, mut result, mut odd) = (false, Field::ZERO, false);
    for count in 1..=40u8 {
        let seed = hmac256(&key, [password, &[count], &[], &[]]);
        let mut value = [0; 32];
        kdf256(&seed, b"SAE Hunting and Pecking", &bytes(P), &mut value);
        let x = read(&value);
        let (field, small) = (Field::new(x), minus(x, P).1);
        let square = curve(field);
        let root = square.root();
        let new = small & (root * root == square) & !found;
        result = Field::choose(new, field, result);
        odd = new & (seed[31] & 1 != 0) | !new & odd;
        found |= new;
    }
    // Two points have this x.
    let y = curve(result).root();
    let same = (y.number()[0] & 1 != 0) == odd;
    found.then_some(Point { x: result, y: Field::choose(same, y, Field::ZERO - y), z: Field::new(ONE) })
}

/// Longest message: with the token that a busy access point wants to have back.
pub const LONGEST: usize = 8 + TOKEN + COMMIT;
const TOKEN: usize = 256;
const COMMIT: usize = 96; // a number and a point

const ALGORITHM: u8 = 3;
const GROUP: [u8; 2] = [19, 0]; // P-256
const WANTS_TOKEN: u16 = 76;

/// What to do after a message.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Next {
    Nothing,
    /// Send so many bytes.
    Send(usize),
    /// The other side knows the password too: here is the key for the handshake (wpa.rs).
    Done([u8; KEY]),
    /// It does not, or says that we do not.
    WrongPassword,
    /// The access point's reason.
    Refused(u16),
}

pub struct Sae {
    random: Number,
    point: Point,
    ours: [u8; COMMIT],
    theirs: [u8; COMMIT],
    /// To check with, and the result.
    keys: Option<[u8; 64]>,
    done: bool,
}

impl Sae {
    /// `seed` must be known to nobody and new each time.
    pub fn new(password: &[u8], own: [u8; 6], other: [u8; 6], seed: &[u8; 32]) -> Option<Sae> {
        let mut count = 0u8;
        let mut random = || loop {
            count = count.checked_add(1)?;
            let number = read(&hmac256(seed, [b"SAE", &[count], &[], &[]]));
            if minus(ONE, number).1 && minus(number, ORDER).1 {
                return Some(number);
            }
        };
        Sae::with(password, own, other, random()?, random()?)
    }

    pub(crate) fn with(password: &[u8], own: [u8; 6], other: [u8; 6], random: Number, mask: Number) -> Option<Sae> {
        let point = secret_point(password, own, other)?;
        let sum = add(random, mask, ORDER);
        let (x, y) = point.times(mask).place()?;
        let mut ours = [0; COMMIT];
        ours[..32].copy_from_slice(&bytes(sum));
        ours[32..64].copy_from_slice(&bytes(x));
        ours[64..].copy_from_slice(&bytes(minus(P, y).0)); // the opposite point
        minus(ONE, sum).1.then_some(Sae { random, point, ours, theirs: [0; COMMIT], keys: None, done: false })
    }

    /// Our first message. It goes into `out`, like all others.
    pub fn first(&self, token: &[u8], out: &mut [u8; LONGEST]) -> usize {
        let (start, end) = (8 + token.len(), 8 + token.len() + COMMIT);
        out[..6].copy_from_slice(&[ALGORITHM, 0, 1, 0, 0, 0]);
        out[6..8].copy_from_slice(&GROUP);
        out[8..start].copy_from_slice(token);
        out[start..end].copy_from_slice(&self.ours);
        end
    }

    pub fn receive(&mut self, message: &[u8], out: &mut [u8; LONGEST]) -> Next {
        let Some(([ALGORITHM, 0, number, 0, low, high], rest)) = message.split_first_chunk() else { return Next::Nothing };
        match (number, u16::from_le_bytes([*low, *high])) {
            _ if self.done => Next::Nothing,
            (1, WANTS_TOKEN) if self.keys.is_none() => match rest.strip_prefix(&GROUP) {
                Some(token) if token.len() <= TOKEN => Next::Send(self.first(token, out)),
                _ => Next::Refused(WANTS_TOKEN),
            },
            (1, 0) if self.keys.is_none() => match self.agree(rest) {
                Some(keys) => {
                    self.keys = Some(keys);
                    out[..8].copy_from_slice(&[ALGORITHM, 0, 2, 0, 0, 0, 1, 0]);
                    out[8..40].copy_from_slice(&hmac256(&keys[..32], [&[1, 0], &self.ours, &self.theirs, &[]]));
                    Next::Send(40)
                }
                None => Next::Refused(1),
            },
            (1, 0) => Next::Nothing, // once more the same
            (2, 0) => match (&self.keys, rest.get(..34)) {
                (Some(keys), Some(rest)) => {
                    let want = hmac256(&keys[..32], [&rest[..2], &self.theirs, &self.ours, &[]]);
                    if want.iter().zip(&rest[2..]).fold(0, |all, (a, b)| all | (a ^ b)) != 0 {
                        return Next::WrongPassword;
                    }
                    self.done = true;
                    Next::Done(core::array::from_fn(|i| keys[32 + i]))
                }
                _ => Next::Nothing,
            },
            _ if self.keys.is_some() => Next::WrongPassword,
            (_, status) => Next::Refused(status),
        }
    }

    /// The keys, from the other side's number and point.
    fn agree(&mut self, message: &[u8]) -> Option<[u8; 64]> {
        let theirs: &[u8; COMMIT] = message.strip_prefix(&GROUP)?.first_chunk()?;
        let number = read(&theirs[..32]);
        let point = Point::read(&theirs[32..])?;
        // Our own message sent back would prove nothing.
        if !minus(ONE, number).1 || !minus(number, ORDER).1 || *theirs == self.ours {
            return None;
        }
        self.theirs = *theirs;
        let (x, _) = self.point.times(number).plus(point).times(self.random).place()?;
        let seed = hmac256(&[0; 32], [&bytes(x), &[], &[], &[]]);
        let mut keys = [0; 64];
        kdf256(&seed, b"SAE KCK and PMK", &bytes(add(number, read(&self.ours), ORDER)), &mut keys);
        Some(keys)
    }
}
