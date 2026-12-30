//! For QEMU: the modem is a program on the computer (tests/network.py) at the second serial port. Without it: no modem.
//! Source: Arm PL011 manual.
#![no_std]
#![no_main]

use l5os::mmio::Regs;
use l5os::modem::{shared, Modem, State, Wish};
use l5os::rt::{irq_ack, notify, wait_us};
use l5os::{pd, println};

const UART: Regs = Regs(0x0904_0000);
const GUI: usize = 0;
const IRQ: usize = 1;
const CLOCK: usize = 2;

fn init() -> Modem {
    UART.write(0x30, 1 | 1 << 8 | 1 << 9);
    UART.write(0x38, 1 << 4 | 1 << 6);
    Modem::NEW
}

fn notified(modem: &mut Modem, ch: usize) {
    let on = shared().wish() == Wish::On;
    let state = match shared().wish() {
        Wish::Off => Some(State::Off),
        Wish::Quiet => Some(State::Quiet),
        Wish::On => matches!(shared().state(), State::Off | State::Quiet).then_some(State::Starting),
    };
    if state.is_some_and(|state| shared().set_state(state)) {
        println!("modem: {:?}", shared().state());
        modem.forget();
        modem.news = true;
    }
    UART.write(0x44, 1 << 4 | 1 << 6);
    while UART.read(0x18) & 1 << 4 == 0 {
        let letter = UART.read(0) as u8;
        if on {
            modem.letter(0, letter);
        }
    }
    if on {
        if ch == CLOCK {
            modem.tick();
        }
        modem.look();
        while let Some(text) = modem.next() {
            let (text, end) = text.as_str().strip_suffix('\n').map_or((text.as_str(), 0x1a), |text| (text, b'\r'));
            for letter in text.bytes().chain([end]) {
                wait_us(10_000, || UART.read(0x18) & 1 << 5 == 0);
                UART.write(0, letter as u32);
            }
        }
    }
    if ch == IRQ {
        irq_ack(IRQ);
    }
    if core::mem::take(&mut modem.news) {
        notify(GUI);
    }
}

pd!(init, notified);
