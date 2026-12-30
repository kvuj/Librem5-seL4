//! USB debugging: sends what all programs print to the computer at the other end
//! of the USB cable, does what that wants (control.rs), and takes a new system from it (update.rs).
//! Nothing is powered until the user wants it. It also says when the log has to be saved.
//! Sources: phy-fsl-imx8mq-usb.c, imx8mq.dtsi.
#![no_std]
#![no_main]

use core::arch::asm;
use l5os::control::{Saver, Session};
use l5os::imx::{clock_root, gate_off, gate_on};
use l5os::log::{shared, State};
use l5os::mmio::Regs;
use l5os::{pd, println};
use l5os::rt::{delay_us, firmware_call, irq_ack, notify, switch_off, RESTART};
use l5os::update;
use l5os::usb::{Bus, Usb, MEMORY, MOST, PACKET};

const CONTROLLER: Regs = Regs(0x3810_0000);
const PHY: Regs = Regs(0x381f_0040);
const DMA: Regs = Regs(MEMORY as usize); // not cached
const IRQ: usize = 0; // channels
const GUI: usize = 1;
const STORAGE: usize = 3;

struct Phone;

impl Bus for Phone {
    fn read(&mut self, register: usize) -> u32 {
        CONTROLLER.read(register)
    }
    fn write(&mut self, register: usize, value: u32) {
        unsafe { asm!("dsb sy") } // the memory first
        CONTROLLER.write(register, value);
    }
    fn get(&mut self, at: usize) -> u32 {
        DMA.read(at)
    }
    fn put(&mut self, at: usize, value: u32) {
        DMA.write(at, value);
    }
    fn wait_us(&mut self, us: u32) {
        delay_us(us as u64);
    }
}

/// The power domain, see `power_domain` in display.rs.
fn power_domain(on: bool) -> bool {
    firmware_call([0xc200_0000, 3, 2, on as usize]) == 0
}

/// As at the start of the phone: the PHY in reset, then no power and no clocks.
fn power_off() {
    PHY.set(4, 1 | 1 << 3);
    delay_us(1000);
    let done = power_domain(false);
    gate_off(79);
    gate_off(77);
    println!("usb: off{}", if done { "" } else { ", but its power stays on" });
}

fn power_on() -> Result<(), u32> {
    clock_root(0x8b80, 1, 1, 1); // bus: 500 MHz
    clock_root(0xb100, 1, 1, 1); // controller: 100 MHz
    clock_root(0xb180, 1, 1, 1); // PHY: 100 MHz
    gate_on(77);
    gate_on(79);
    if !power_domain(true) {
        return Err(4);
    }
    PHY.write(4, PHY.read(4) & !(1 << 19 | 1 << 20 | 1 << 1) | 1 | 1 << 3); // reset
    PHY.set(0, 1 << 2);
    PHY.set(8, 1 << 8);
    PHY.clear(4, 1 | 1 << 3);
    PHY.clear(0x18, 1 << 29);
    delay_us(1000);
    Ok(())
}

#[derive(Default)]
struct Debug {
    usb: Option<Usb<Phone>>,
    failed: u32, // why it did not start
    was_open: bool,
    session: Session,
    saver: Saver,
}

impl Debug {
    fn update(&mut self) {
        let wanted = shared().wanted();
        if !wanted {
            let failed = core::mem::take(&mut self.failed);
            let usb = self.usb.take();
            if usb.is_some() || failed != 0 {
                usb.into_iter().for_each(|mut usb| usb.stop());
                // Without its power domain even reading a register would stop the phone.
                if failed != 4 {
                    power_off();
                }
            }
        } else if self.usb.is_none() && self.failed == 0 {
            match power_on().and_then(|_| Usb::start(Phone).map_err(|error| error as u32)) {
                Ok(usb) => self.usb = Some(usb),
                Err(failed) => self.failed = failed,
            }
        }
        let new = update::shared();
        let mut told = true; // the computer knows everything
        let (state, details) = match &mut self.usb {
            None if self.failed != 0 => (State::Failed, 1000 + self.failed),
            None => (State::Off, 0),
            Some(usb) => {
                usb.poll();
                if usb.open() != self.was_open {
                    self.was_open = usb.open();
                    self.session = Session::new();
                    new.forget();
                }
                let mut data = [0; PACKET];
                if let Some(length) = usb.take(&mut data) {
                    self.session.take(new, update::memory(), &data[..length]);
                }
                told = !usb.open();
                if usb.ready() {
                    let mut out = [0; MOST];
                    let length = self.session.next(&mut out);
                    if length > 0 {
                        usb.send(&out[..length]);
                    }
                    told = length == 0;
                }
                let state = if usb.open() {
                    State::Open
                } else if usb.connected() {
                    State::Connected
                } else {
                    State::Waiting
                };
                (state, usb.seen)
            }
        };
        match new.state() {
            update::State::Announced | update::State::Arrived => notify(STORAGE),
            update::State::Installed if told => {
                switch_off(RESTART);
            }
            _ => {}
        }
        if shared().set_state(state, details) | self.saver.is_due() {
            notify(GUI);
        }
    }
}

fn notified(debug: &mut Debug, ch: usize) {
    debug.update();
    if ch == IRQ {
        irq_ack(IRQ);
    }
}

pd!(Debug::default, notified);
