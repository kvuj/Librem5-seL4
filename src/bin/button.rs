//! The power button. A press goes to the GUI, which sleeps or wakes, or shows a menu if it was a
//! long one. This program also switches the phone off or restarts it. After five seconds the phone
//! switches off by itself, without us. Source: snvs_pwrkey.c.
//! This is a program of its own because these registers refuse normal programs until our boot
//! loader has allowed it. Without that, only the button is missing.
#![no_std]
#![no_main]

use l5os::imx::{gate_on, pin, GPIO1, GPIO3};
use l5os::mmio::Regs;
use l5os::press::{Press, Presses};
use l5os::rt::{firmware_call, irq_ack, notify, now_us, switch_off, wait_us, SUSPEND};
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
    gate_on(11); // GPIO1
    gate_on(13); // GPIO3
    pin(0x04c, 0x2b4, 0, 0x80); // the clock chip's alarm
    pin(0x100, 0x368, 5, 0x80); // the charger's news
    pin(0x130, 0x398, 5, 0x80); // the modem has a call or a message
    GPIO3.clear(0x0c, 3 << 30); // while it is low
    GPIO1.clear(0x0c, 3 << 18); // while it is low
    GPIO3.set(0x0c, 3 << 6); // when it goes low, for a moment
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

/// Real suspend: the processor goes off and the memory keeps itself, until this button is pressed, the charger has power
/// from a cable (or lost it), the clock chip has an alarm, or the modem news. 0: it did. 1: not now, because one of the first two
/// was just before. 2: the modem has news, whether it did or not.
/// Sources: imx8mq_psci.c, gpc.c and imx_sip.h in the phone's TF-A (1fd3ff86).
fn suspend(presses: &Presses) -> usize {
    const ISR: usize = 0x18; // keeps what was, until it is written
    const IMR: usize = 0x14;
    const ALARM: u32 = 1 << 9;
    const CHARGER: u32 = 1 << 3;
    const MODEM: u32 = 1 << 15;
    const POWER: u32 = 1 << 18; // of the modem: without it the line means nothing
    const LINES: usize = 8;
    // Interrupts as the firmware counts them, seL4's minus 32: the button, and lines 0 to 15 of GPIO1 and GPIO3.
    let wakes = |on: usize| [4, 64, 68].map(|interrupt| firmware_call([0xc200_0000, 2, interrupt, on]));
    let pressed = presses.last != 0 && now_us() - presses.last < 1_000_000;
    let charger = GPIO3.read(ISR) & CHARGER != 0;
    if pressed || charger {
        println!("button: no suspend now, because of the {}", if pressed { "button" } else { "charger" });
        GPIO3.write(ISR, CHARGER);
        return 1;
    }
    let listens = GPIO3.read(0) & POWER != 0;
    if listens && GPIO3.read(LINES) & MODEM == 0 {
        println!("button: no suspend now, because of the modem");
        return 2;
    }
    GPIO1.write(ISR, ALARM);
    GPIO1.set(IMR, ALARM);
    GPIO3.write(ISR, MODEM);
    GPIO3.set(IMR, CHARGER | if listens { MODEM } else { 0 });
    wakes(1);
    let answer = switch_off(SUSPEND);
    wakes(0);
    let modem = listens && GPIO3.read(ISR) & MODEM != 0;
    let [alarm, charger] = [GPIO1.read(ISR) & ALARM, GPIO3.read(ISR) & CHARGER].map(|news| news != 0);
    GPIO1.clear(IMR, ALARM);
    GPIO3.clear(IMR, CHARGER | MODEM);
    println!("button: suspend ended by the {}", if modem { "modem" } else if alarm { "alarm" } else if charger { "charger" } else { "button" });
    if answer == 0 && modem { 2 } else { answer }
}

pd!(init, notified, |presses, [_, what, _]| if what == SUSPEND { suspend(presses) } else { switch_off(what) });
