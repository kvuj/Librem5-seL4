//! Sound of calls: the sound chip's settings, and the way of the sound between it and the modem. The hardware is in
//! bin/sound.rs (what flows) and bin/modem.rs (the chip, over I2C). Sources: wm8962.c, the Librem 5's device tree and
//! its settings in alsa-ucm-conf.

/// What the modem program asks the sound program for.
pub const OFF: usize = 0;
pub const RING: usize = 1;
pub const VOICE: usize = 2;
/// The vibrator: this and 1 for on.
pub const SHAKE: usize = 3;

pub const CHIP: u8 = 0x1a;
/// The first byte of what the chip says that it is, in register 15.
pub const WHO: (u16, u8) = (15, 0x62);
pub const RATE: usize = 48000;

/// Until the chip gives the clock: it makes 48 kHz from 24.576 MHz, two words of 16 bits.
pub const START: [(u16, u16); 25] = [
    (0x0f, 0x6243), // reset
    (0x7f, 0),
    (0x08, 0x09c4), // clock off, registers can be written without it
    (0x81, 0),      // no clocks of its own
    (0x7c, 0x0029), // pins 2 and 3 are free for the microphone
    (0x201, 0x0001),
    (0x202, 0x0013), // the microphone's clock
    (0x204, 0x8014), // and its data
    (0x07, 0x0142),  // I2S, the chip gives the clocks, microphone on the left
    (0x1b, 0x0010),  // 48 kHz
    (0x38, 0x050a),  // from 512 times as much
    (0x0e, 32),
    (0x0a, 0x01c0), // digital volumes: unchanged
    (0x0b, 0x01c0),
    (0x15, 0x01c0),
    (0x16, 0x01c0),
    (0x39, 0x0200), // both sides together
    (0x1c, 0x0018), // start slowly, without a click
    (0x19, 0x01c0),
    (WAIT, 100),
    (0x19, 0x00c0),
    (0x17, 0x0161),
    (0x300, 0x1c01),
    (0x08, 0x09e4), // clock on
    (WAIT, 1),
];
/// Not a register: wait for so many milliseconds.
pub const WAIT: u16 = 0xffff;

/// The bits' clock, when the chip has said (first byte of register 4) how it divides its own.
pub const fn bit_clock(divides: u8) -> (u16, u16) {
    // 1.536 MHz from 24.576, 12.288 or 6.144 MHz: by 16, 8 or 4.
    (0x08, 0x09e0 | match divides >> 1 & 3 { 0 => 10, 1 => 7, _ => 4 })
}

/// The loudspeaker, or the one at the ear.
pub const fn way(speaker: bool, microphone: bool) -> [(u16, u16); 8] {
    // 121 is as loud as it comes, one less is 1 dB less.
    let (swap, boost, volume, on) = if speaker { (0, 6, 118, 0x41) } else { (0x20, 2, 115, 0x82) };
    [
        (0x31, 0x13), // quiet
        (0x07, 0x0142 | swap),
        (0x33, boost),
        (0x19, if microphone { 0x04cc } else { 0x00c0 }),
        (0x1a, 0x0180 | if speaker { 0x10 } else { 0x08 }),
        (if speaker { 0x28 } else { 0x29 }, 0x0100 | volume),
        (0x05, 0x0010),
        (0x31, on),
    ]
}

pub const STOP: [(u16, u16); 3] = [(0x31, 0x13), (0x0f, 0x6243), (0x08, 0x09c4)];

/// One moment of sound: left in the low half, right in the high half.
pub type Frame = u32;

const LENGTH: usize = 1024;
const MIDDLE: usize = 144; // 3 ms

/// Between two devices whose clocks are not quite the same: when it gets too full a moment is left out, and when it
/// gets empty one is repeated.
pub struct Pipe {
    frames: [Frame; LENGTH],
    first: usize,
    count: usize,
    last: Frame,
    filling: bool,
    pub passed: usize,
    pub changed: usize, // left out or repeated
    pub loudest: u16,
}

impl Pipe {
    pub const NEW: Pipe = Pipe { frames: [0; LENGTH], first: 0, count: 0, last: 0, filling: true, passed: 0, changed: 0, loudest: 0 };

    pub fn put(&mut self, frame: Frame) {
        self.passed += 1;
        self.loudest = self.loudest.max((frame as i16).unsigned_abs());
        // One at a time, so that nobody hears it.
        if self.count == LENGTH || self.count > 2 * MIDDLE && self.passed % 64 == 0 {
            self.changed += 1;
            return;
        }
        self.frames[(self.first + self.count) % LENGTH] = frame;
        self.count += 1;
        self.filling &= self.count < MIDDLE;
    }

    pub fn get(&mut self, number: usize) -> Frame {
        if self.filling {
            return 0;
        }
        if self.count == 0 {
            self.filling = true;
            self.changed += 1;
            return 0;
        }
        if self.count < MIDDLE / 2 && number % 64 == 0 {
            self.changed += 1;
            return self.last;
        }
        self.last = self.frames[self.first];
        (self.first, self.count) = ((self.first + 1) % LENGTH, self.count - 1);
        self.last
    }
}

/// The left side on both.
pub fn both(frame: Frame) -> Frame {
    frame & 0xffff | frame << 16
}

/// The bell: two tones in turn for a second, then a second of silence.
pub fn bell(number: usize) -> Frame {
    if number / RATE % 2 == 1 {
        return 0;
    }
    let tone = if number / (RATE / 16) % 2 == 0 { 880 } else { 1109 };
    let place = (number * tone % RATE * 40000 / RATE) as i32; // a triangle
    let height = (if place < 20000 { place } else { 40000 - place }) - 10000;
    both(height as i16 as u16 as Frame)
}
