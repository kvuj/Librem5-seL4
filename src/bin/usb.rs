//! USB debugging: sends what all programs print to the computer at the other end
//! of the USB cable, and takes a new system from it (update.rs). Nothing is powered until the user
//! wants it.
//! Sources: phy-fsl-imx8mq-usb.c, imx8mq.dtsi.
#![no_std]
#![no_main]

use core::arch::asm;
use l5os::imx::{clock_root, gate_on};
use l5os::log::{shared, State};
use l5os::mmio::Regs;
use l5os::pd;
use l5os::rt::{delay_us, firmware_call, irq_ack, notify, switch_off, RESTART};
use l5os::update::{self, Receiver};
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

fn power_on() -> Result<(), u32> {
    clock_root(0x8b80, 1, 1, 1); // bus: 500 MHz
    clock_root(0xb100, 1, 1, 1); // controller: 100 MHz
    clock_root(0xb180, 1, 1, 1); // PHY: 100 MHz
    gate_on(77);
    gate_on(79);
    // The power domain, see `power_domain` in display.rs.
    if firmware_call([0xc200_0000, 3, 2, 1]) != 0 {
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
    sent: u32, // position in the log
    receiver: Receiver,
}

impl Debug {
    fn update(&mut self) {
        let wanted = shared().wanted();
        if !wanted {
            self.failed = 0;
            if let Some(mut usb) = self.usb.take() {
                usb.stop();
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
                    self.sent = 0; // whoever opens the port gets all that is there
                    self.receiver = Receiver::default();
                    new.forget();
                }
                let mut data = [0; PACKET];
                if let Some(length) = usb.take(&mut data) {
                    self.receiver.take(new, update::memory(), &data[..length]);
                }
                told = !usb.open();
                if usb.ready() {
                    let mut text = [0; MOST];
                    let length = shared().read(&mut self.sent, &mut text);
                    if length > 0 {
                        usb.send(&text[..length]);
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
        if shared().set_state(state, details) {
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
