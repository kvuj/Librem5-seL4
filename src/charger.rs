//! The limits for charging, for the BQ25895 charger. Without a program that tells it otherwise,
//! that chip charges with up to 2 A, and slows down only when it is at 120 C itself.
//! Source: PureOS, imx8mq-librem5.dtsi. Where Purism's boot loader is more careful, we take that.

/// The registers that matter are the first ones.
pub const COUNT: usize = 9;

/// The order to write them. First 7, with the timer that would undo everything after 40 seconds,
/// and last 3, which starts charging.
pub const ORDER: [usize; 8] = [7, 4, 5, 6, 8, 0, 2, 3];

#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub enum Charge {
    #[default]
    Off,
    /// Less current and voltage, for a battery that is warm or cold.
    Gentle,
    Full,
}

/// How many mA the cable's other end allows, as the USB-C chip has agreed with it.
/// `status`: its register 0x3f, `contract`: its register 0x34. Source: tps65982_get_max_current in U-Boot.
pub fn cable(status: u8, contract: u32) -> usize {
    match (status & 1, status >> 2 & 3, contract >> 30) {
        (1, 1, _) => 1500,
        (1, 2, _) => 3000,
        (1, 3, 0 | 2) => (contract as usize & 1023) * 10,
        _ => 500, // a simple USB port, or nothing is known
    }
}

/// The USB-C chip's register 0x28: how many bytes it has, then those.
pub const ROLES: usize = 18;

/// The phone and a laptop can both give power and be the computer. Who does what is decided when they
/// are connected, and at times the phone gets the wrong part: no charging, no USB debugging. This is
/// the chip's configuration with only the right part, or None if there is nothing to change.
/// Source: TI SLVUAN1A, table 3-6, PortInfo.
pub fn device_only(now: [u8; ROLES]) -> Option<[u8; ROLES]> {
    let mut new = now;
    new[1] &= !7;
    (now[0] as usize == ROLES - 1 && new != now).then_some(new)
}

/// What the USB-C chip has to be told, from the first letter of its mode and its start flags (0x2d). It can start from the
/// cable's power, and then loses it with the cable, unless it is told to take the phone's. If it did not get
/// its firmware when it started, it notices no cable at all: then it has to start again.
/// Sources: tipd/core.c in Linux (`DBfg`, `GAID`), TI SLVUAN1A.
pub fn usb_c_needs(mode: u8, flags: u8) -> Option<&'static [u8; 4]> {
    const FROM_CABLE: u8 = 1 << 2;
    match mode {
        b'B' => Some(b"GAID"),
        b'A' if flags & FROM_CABLE != 0 => Some(b"DBfg"),
        _ => None,
    }
}

/// Has the phone the wrong part? `status`: the chip's register 0x1a.
pub fn is_reversed(status: u8) -> bool {
    const PLUG: u8 = 1;
    const GIVES_POWER: u8 = 1 << 5;
    status & (PLUG | GIVES_POWER) == PLUG | GIVES_POWER
}

/// What the registers should be, from what they are. `slow`: the user wants less current.
/// `cable`: the mA that it may give.
pub fn wanted(now: [u8; COUNT], charge: Charge, slow: bool, cable: usize) -> [u8; COUNT] {
    // 64 mA each; 16 mV each, above 3840 mV
    let (current, voltage) = if charge == Charge::Full { (23, 22) } else { (8, 16) };
    let current = if slow { 8 } else { current };
    let mut new = now;
    new[0] = now[0] & 0x40 | ((cable.clamp(100, 1500) - 100) / 50) as u8; // 50 mA each, from 100 mA
    new[2] = now[2] & 0xa0 | 0x40; // measure; do not look for more current or voltage on the USB wires
    new[3] = now[3] & 1 | 7 << 1 | ((charge != Charge::Off) as u8) << 4; // 3.7 V for the phone
    new[4] = current; // 1472 or 512 mA into the battery
    new[5] = 1 << 4 | 1; // 128 mA if it is very empty; it is full when less than 128 mA flows
    new[6] = now[6] & 3 | voltage << 2; // 4192 or 4096 mV
    new[7] = now[7] & 7 | 1 << 7 | 1 << 3; // stop when full, or after hours; no timer that undoes this
    new[8] = 0; // the charger slows down when it is at 60 C itself
    new
}

/// How to charge at this temperature. After a change for the worse it must get 3 degrees better
/// before it goes back, so that it does not switch all the time.
pub fn choose(was: Charge, celsius: i32, millivolts: u32) -> Charge {
    let level = |celsius| match celsius {
        10..45 => Charge::Full,
        1..50 => Charge::Gentle,
        _ => Charge::Off,
    };
    let least = |a, b| if a < b { a } else { b };
    if !(2500..4300).contains(&millivolts) {
        return Charge::Off; // not a healthy battery
    }
    let now = level(celsius);
    if now <= was {
        return now;
    }
    let sure = least(level(celsius + 3), level(celsius - 3));
    if sure > was { sure } else { was }
}

/// Is the limit reached that the user has set? Then it stays off until 3 % are used.
pub fn enough(was: bool, percent: u8, limit: u8) -> bool {
    (1..100).contains(&limit) && if was { percent + 3 > limit } else { percent >= limit }
}

/// What the MAX17055 must know to count percents, after it was without power: the battery's size
/// and when it is full. Registers and values, from its "software implementation guide".
/// `microohms`: the resistor that it measures the current with.
pub fn gauge(microohms: u32, milliampere_hours: u32) -> [(u8, u16); 5] {
    let size = milliampere_hours * microohms / 5000; // it counts in 5 microvolt hours
    let step = size / 32;
    [
        (0x18, size as u16),
        (0x45, step as u16),
        (0x1e, (128 * microohms * 2 / 3125) as u16), // full below 128 mA, as in `wanted`
        (0x46, (step * 44138 / size) as u16),
        (0xdb, 1 << 15), // work it out for a usual battery of 4.2 V
    ]
}
