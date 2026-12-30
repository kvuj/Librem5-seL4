//! Touchscreen driver: FocalTech FT5x06 family on I2C3, two fingers. It also sets the
//! brightness and passes on what is for the front camera: those chips are on the same bus,
//! which only one program may use at a time.
//! It has a lower priority than the display PD, so it starts after the display
//! PD has powered the panel and set up I2C3.
#![no_std]
#![no_main]

use l5os::imx::{board_revision, led_blue, led_green, light_on, pin, I2cResult, BACKLIGHT, FOR_CHIP, GPIO1, I2C3};
use l5os::input::{ring, Fingers};
use l5os::rt::{delay_ms, irq_ack, notify};
use l5os::{pd, println, sound};

const FT5X06: u8 = 0x38;
const FRONT_CAMERA: u8 = 0x20;
const INT: u32 = 1 << 27; // GPIO1_27
const GUI: usize = 0;
const IRQ: usize = 1;

#[derive(Default)]
struct State {
    found: bool,
    asleep: bool,
    fingers: Fingers,
}

fn init() -> State {
    led_blue(true); // stays on if the touchscreen is found
    let mut id = [0];
    // The controller needs up to about 300 ms after reset.
    let found = (0..50).any(|_| {
        delay_ms(20);
        I2C3.read(FT5X06, 0xa3, &mut id).is_ok()
    });
    if !found {
        led_blue(false);
        println!("touch: no controller found");
        return State::default();
    }

    pin(0x94, 0x2fc, 5, 0x80);
    GPIO1.clear(0x04, INT); // input
    GPIO1.clear(0x1c, INT);
    GPIO1.set(0x10, 3 << 22); // falling edge
    GPIO1.write(0x18, INT); // clear old event
    GPIO1.write(0x14, INT); // only this interrupt on
    println!("touch: ready, chip {:#x}", id[0]);
    let mut state = State { found: true, ..State::default() };
    read_touch(&mut state); // releases the interrupt line if it is already low
    state
}

fn notified(s: &mut State, ch: usize) {
    if ch == IRQ {
        read_touch(s);
        irq_ack(IRQ);
    }
}

fn read_touch(s: &mut State) {
    GPIO1.write(0x18, INT); // clear first, so a new event is not lost
    let mut r = [0u8; 13];
    if I2C3.read(FT5X06, 0, &mut r).is_ok() {
        let events = s.fingers.read(&r);
        events.iter().flatten().for_each(|touch| ring().push(*touch));
        if events.iter().any(|event| event.is_some()) {
            notify(GUI);
        }
    }
}

/// For USB debugging: what the backlight chip has, its errors last.
fn report(what: &str, done: I2cResult) {
    let mut state = [0; 3];
    let read = [0x10, 0x19, 0x1f].iter().zip(&mut state).try_for_each(|(reg, byte)| {
        I2C3.read(BACKLIGHT, *reg, core::slice::from_mut(byte))
    });
    let trouble = if done.and(read).is_err() { ", the backlight does not answer" } else { "" };
    println!("touch: {what}, backlight {state:02x?}{trouble}");
}

/// The GUI asks for a brightness from 1 to 255, or 0 to sleep: no light and no touches.
fn called(s: &mut State, message: [usize; 3]) -> usize {
    let level = message[0];
    if level & FOR_CHIP != 0 {
        return I2C3.serve(&[FRONT_CAMERA, sound::CHIP], message);
    }
    if level == 0 {
        (s.asleep, s.fingers) = (true, Fingers::default());
        led_green(false);
        led_blue(false);
        GPIO1.write(0x14, 0);
        report("asleep", I2C3.write(BACKLIGHT, 0x10, &[0])); // the whole chip off
        return 0;
    }
    // 25 mA for the LEDs of revision 4, and 20 mA before (lm3692x_max_brightness in Linux).
    let most = if board_revision() >= 4 { 255 } else { 204 };
    let level = level.clamp(1, most) as u8;
    if core::mem::take(&mut s.asleep) {
        // As at the start, whatever state the chip is in. Once more if it was busy.
        report("awake", light_on(level).or_else(|_| light_on(level)));
        led_green(true);
        led_blue(s.found);
        if s.found {
            read_touch(s); // releases the interrupt line
            GPIO1.write(0x14, INT);
        }
    } else {
        let set = I2C3.write(BACKLIGHT, 0x19, &[level]).and_then(|_| I2C3.write(BACKLIGHT, 0x18, &[level >> 5]));
        if set.is_err() {
            println!("touch: the backlight does not answer");
        }
    }
    0
}

pd!(init, notified, called);
