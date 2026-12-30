//! The GPS chip: text at 9600 baud on UART 2. It only has power while the GUI wants to know the place, and this program only
//! listens: it never sends anything to the chip. Source: imx.c in Linux.
#![no_std]
#![no_main]

use l5os::gps::{shared, Reader};
use l5os::imx::{clock_root, gate_on, gpio_out, pin, GPIO3};
use l5os::mmio::Regs;
use l5os::rt::{irq_ack, wait_us};
use l5os::{pd, println};

const UART: Regs = Regs(0x3089_0000);
const RECEIVED: usize = 0x00;
const CONTROL1: usize = 0x80;
const CONTROL2: usize = 0x84;
const STATUS2: usize = 0x98;
const IRQ: usize = 1;

struct State {
    on: bool,
    letters: u32, // since it is on
    known: bool,
    reader: Reader,
}

const OFF: State = State { on: false, letters: 0, known: false, reader: Reader::NEW };

fn init() -> State {
    let mut state = OFF;
    switch(&mut state, cfg!(feature = "emulated"));
    state
}

fn listen() {
    clock_root(0xaf80, 0, 1, 1); // UART2: 25 MHz
    gate_on(74);
    pin(0x23c, 0x4a4, 0, 0x49);
    Regs(0x3033_0000).write(0x4fc, 0); // the UART gets that pin
    UART.write(CONTROL1, 0);
    UART.write(CONTROL2, 0);
    wait_us(1000, || UART.read(CONTROL2) & 1 != 0);
    UART.write(0x88, 0x704);
    UART.write(0x8c, 1 << 15);
    UART.write(0x90, 2 << 10 | 5 << 7 | 16); // clock not divided, an interrupt after 16 letters: the last few come with the next second
    UART.write(0xa4, 96 - 1);
    UART.write(0xa8, 15625 - 1); // 25 MHz / 16 * 96 / 15625 = 9600
    UART.write(CONTROL2, 1 << 14 | 1 << 5 | 1 << 1 | 1); // 8 bits, receive
    UART.write(CONTROL1, 1 << 9 | 1);
}

fn switch(state: &mut State, on: bool) {
    if on == state.on {
        return;
    }
    *state = State { on, ..OFF };
    shared().forget();
    if on {
        listen();
    } else {
        UART.write(CONTROL1, 0);
    }
    gpio_out(GPIO3, 12, on);
    println!("gps: {}", if on { "on" } else { "off" });
}

fn notified(state: &mut State, ch: usize) {
    if ch != IRQ {
        return switch(state, shared().wanted());
    }
    UART.write(STATUS2, 1 << 1); // some were lost: their line has a wrong sum
    const THERE: u32 = 1 << 15;
    const BAD: u32 = 1 << 14;
    loop {
        let letter = UART.read(RECEIVED);
        if letter & THERE == 0 {
            break;
        }
        state.letters += 1;
        if state.letters == 1 {
            println!("gps: the chip talks");
        }
        let Some(news) = state.reader.letter(if letter & BAD == 0 { letter as u8 } else { 0 }) else { continue };
        shared().set(news);
        // Not where: the log is for others to read.
        if news.fix.is_some() != state.known {
            state.known = news.fix.is_some();
            println!("gps: the place is {}, {} satellites heard", if state.known { "known" } else { "not known any more" }, news.heard);
        }
    }
    irq_ack(IRQ);
}

pd!(init, notified);
