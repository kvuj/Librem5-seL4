//! The power button. A press goes to the GUI, which sleeps or wakes, or shows a menu if it was a
//! long one. This program also switches the phone off or restarts it. After five seconds the phone
//! switches off by itself, without us. Source: snvs_pwrkey.c.
//! This is a program of its own because these registers refuse normal programs until our boot
//! loader has allowed it. Without that, only the button is missing.
#![no_std]
#![no_main]

use l5os::imx::gate_on;
use l5os::mmio::Regs;
use l5os::press::{Press, Presses};
use l5os::rt::{irq_ack, notify, now_us, switch_off, wait_us};
use l5os::{pd, println};

const SNVS: Regs = Regs(0x3037_0000);
const STATUS: usize = 0x4c;
const PRESSED: u32 = 1 << 18;
const GUI: usize = 0;
const IRQ: usize = 1;
const CLOCK: usize = 2; // once a second
const MENU: usize = 3; // the GUI too: long presses, and what the user chose

fn clear() -> bool {
    wait_us(2000, || {
        SNVS.write(STATUS, PRESSED);
        SNVS.read(STATUS) & PRESSED == 0
    })
}

fn init() -> Presses {
    gate_on(71);
    SNVS.set(0x38, 1 << 5);
    clear();
    println!("button: ready");
    Presses::default()
}

fn notified(presses: &mut Presses, ch: usize) {
    if ch == IRQ {
        let ignored = presses.ignored;
        const DOWN: u32 = 1 << 6;
        let press = presses.interrupt(now_us, clear(), || SNVS.read(0x14) & DOWN != 0);
        if press != Press::None {
            notify(if press == Press::Long { MENU } else { GUI });
            println!("button: pressed, {press:?}{}, {ignored} ignored before", if presses.stuck { " and still set" } else { "" });
        }
        if !presses.stuck {
            irq_ack(IRQ);
        }
    } else if ch == CLOCK && presses.tick(clear) {
        irq_ack(IRQ);
    }
}

pd!(init, notified, |_, [_, what, _]| switch_off(what));
