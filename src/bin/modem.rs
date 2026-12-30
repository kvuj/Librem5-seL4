//! The modem, a card of its own behind the phone's second USB controller: its power, and the letters from and to it.
//! What they mean is in src/modem.rs. While the phone sleeps the modem stays on by itself, and USB is off.
//! Sources: the Librem 5's device tree, phy-fsl-imx8mq-usb.c, imx8mq.dtsi.
#![no_std]
#![no_main]

use core::arch::asm;
use l5os::host::{Error, Host, MEMORY, PACKET};
use l5os::imx::{Bridge, clock_root, gate_off, gate_on, gpio_out, pin, GPIO1, GPIO3, GPIO4};
use l5os::mmio::Regs;
use l5os::modem::{shared, Call, Modem, State, Wish};
use l5os::rt::{call, delay_ms, delay_us, firmware_call, irq_ack, notify};
use l5os::usb::Bus;
use l5os::sound::{self, OFF, RING, SHAKE, VOICE};
use l5os::{pd, println};

const CONTROLLER: Regs = Regs(0x3820_0000);
const PHY: Regs = Regs(0x382f_0040);
const DMA: Regs = Regs(MEMORY as usize); // not cached
const GUI: usize = 0; // channels
const IRQ: usize = 1;
const CLOCK: usize = 2;
const SOUND: usize = 3;
const CHIP: Bridge = Bridge { channel: 4, chip: sound::CHIP };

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

/// The controller's power domain, see `power_domain` in display.rs.
fn power_domain(on: bool) -> bool {
    cfg!(feature = "emulated") || firmware_call([0xc200_0000, 3, 3, on as usize]) == 0
}

struct Driver {
    powered: bool, // the modem
    usb: bool,     // the controller has power and clocks
    host: Option<Host<Phone>>,
    wait: u32, // seconds until the next try
    tries: u32,
    modem: Modem,
    sound: (usize, bool), // what is on, and whether on the loudspeaker
    shakes: bool,
}

impl Driver {
    fn power(&mut self, on: bool) {
        if on == self.powered {
            return;
        }
        self.powered = on;
        if on {
            pin(0x134, 0x39c, 5, 0x83); // GPIO3 16: not silent
            gpio_out(GPIO3, 16, false);
            pin(0x128, 0x390, 5, 0x83); // GPIO3 13: GPS of the modem, not used
            gpio_out(GPIO3, 13, false);
        }
        pin(0x0f8, 0x360, 5, 0x83);
        gpio_out(GPIO3, 1, on); // out of reset
        pin(0x13c, 0x3a4, 5, 0x87);
        gpio_out(GPIO3, 18, on);
        println!("modem: power {}", if on { "on" } else { "off" });
        (self.wait, self.tries) = (2, 0);
    }

    fn usb_on(&mut self) -> bool {
        clock_root(0x8b80, 1, 1, 1); // as for USB debugging, see usb.rs
        clock_root(0xb100, 1, 1, 1);
        clock_root(0xb180, 1, 1, 1);
        gate_on(78);
        gate_on(80);
        if !power_domain(true) {
            println!("modem: no power for USB");
            return false;
        }
        self.usb = true;
        if !cfg!(feature = "emulated") {
            PHY.write(4, PHY.read(4) & !(1 << 19 | 1 << 20 | 1 << 1) | 1 | 1 << 3); // reset
            PHY.set(0, 1 << 2);
            PHY.set(8, 1 << 8);
            PHY.clear(4, 1 | 1 << 3);
            PHY.clear(0x18, 1 << 29);
        }
        gpio_out(GPIO1, 14, true); // the hub
        delay_us(1000);
        true
    }

    fn usb_off(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.stop();
            self.modem.forget();
        }
        if core::mem::take(&mut self.usb) {
            gpio_out(GPIO1, 14, false);
            if !cfg!(feature = "emulated") {
                PHY.set(4, 1 | 1 << 3);
            }
            delay_us(1000);
            if !power_domain(false) {
                println!("modem: the power of USB stays on");
            }
            gate_off(80);
            gate_off(78);
        }
    }

    fn connect(&mut self) {
        if self.wait > 0 {
            return;
        }
        if !self.usb && !self.usb_on() {
            self.wait = 60;
            return;
        }
        match Host::start(Phone) {
            Ok(host) => {
                println!("modem: {:04x}:{:04x} is there", host.vendor, host.product);
                self.host = Some(host);
                self.tries = 0;
            }
            Err(error) => {
                self.tries += 1;
                // It starts by itself, which takes some seconds.
                if self.tries % 10 == 1 || !matches!(error, Error::Empty | Error::NoModem) {
                    println!("modem: not there, {error:?}, try {}", self.tries);
                }
                self.usb_off();
                self.wait = if self.tries < 20 { 2 } else { 60 };
            }
        }
    }

    fn update(&mut self) {
        let wish = shared().wish();
        let there = GPIO4.read(8) & 1 != 0 || cfg!(feature = "emulated"); // the switch
        let on = wish != Wish::Off && there;
        if !on || wish == Wish::Quiet {
            self.usb_off();
        }
        self.power(on);
        if on && wish == Wish::On && self.host.is_none() {
            self.connect();
        }
        let state = match wish {
            Wish::Off => Some(State::Off),
            _ if !there => Some(State::SwitchedOff),
            Wish::Quiet => Some(State::Quiet),
            Wish::On if self.host.is_none() => Some(State::Starting),
            // The first answers tell more.
            Wish::On => None,
        };
        if state.is_some_and(|state| shared().set_state(state)) {
            println!("modem: {:?}", shared().state());
            self.modem.news = true;
        }
    }

    fn talk(&mut self) {
        let Some(host) = &mut self.host else { return };
        if let Err(error) = host.poll() {
            println!("modem: lost, {error:?}");
            self.usb_off();
            self.wait = 2;
            return;
        }
        let mut data = [0; PACKET];
        while let Some((port, length)) = host.receive(&mut data) {
            // The chip that plays the modem in QEMU puts two bytes before each packet of 64.
            let from = if host.vendor == 0x0403 { 2 } else { 0 };
            data[..length].chunks(64).flat_map(|packet| packet.iter().skip(from)).for_each(|&letter| self.modem.letter(port, letter));
        }
        self.modem.look();
        if host.ready() {
            if let Some(text) = self.modem.next() {
                let (text, end) = text.as_str().strip_suffix('\n').map_or((text.as_str(), 0x1a), |text| (text, b'\r'));
                let length = text.len().min(PACKET - 2);
                data[..length].copy_from_slice(&text.as_bytes()[..length]);
                data[length] = end;
                host.send(&data[..=length]);
            }
        }
    }
}

/// Settings of the sound chip.
fn set(registers: &[(u16, u16)]) -> bool {
    registers.iter().all(|&(register, value)| {
        if register == sound::WAIT {
            delay_ms(value as u64);
            return true;
        }
        CHIP.write2(register, value).is_ok()
    })
}

impl Driver {
    /// Ring, or carry the voices, or be quiet.
    fn sounds(&mut self) {
        let wanted = match shared().call() {
            Call::None => (OFF, false),
            Call::Incoming => (RING, true),
            _ => (VOICE, shared().speaker()),
        };
        let before = core::mem::replace(&mut self.sound, wanted);
        if wanted == before {
            return;
        }
        if wanted.0 == OFF {
            set(&sound::STOP); // while it still has its clock
        }
        if call(SOUND, [wanted.0, 0, 0]) != Some(0) || wanted.0 == OFF {
            return;
        }
        let good = if before.0 == OFF {
            let who = CHIP.read1(sound::WHO.0);
            who == Some(sound::WHO.1) && set(&sound::START) && CHIP.read1(4).is_some_and(|divides| set(&[sound::bit_clock(divides)]))
        } else {
            true
        };
        if !good || !set(&sound::way(wanted.1, wanted.0 == VOICE)) {
            println!("modem: the sound chip does not answer");
        }
    }

    /// The vibrator: every other second, also if there is no sound.
    fn shake(&mut self, second: bool) {
        let shakes = shared().call() == Call::Incoming && if second { !self.shakes } else { self.shakes };
        if core::mem::replace(&mut self.shakes, shakes) != shakes {
            call(SOUND, [SHAKE, shakes as usize, 0]);
        }
    }
}

fn init() -> Driver {
    gate_on(11); // GPIO1
    gate_on(13); // GPIO3
    gate_on(14); // GPIO4
    pin(0x15c, 0x3c4, 5, 0x80); // GPIO4 0, the switch for the modem
    GPIO4.clear(4, 1);
    if cfg!(feature = "emulated") {
        shared().set_wish(Wish::On);
    }
    Driver { powered: false, usb: false, host: None, wait: 0, tries: 0, modem: Modem::NEW, sound: (OFF, false), shakes: false }
}

fn notified(driver: &mut Driver, ch: usize) {
    if ch == CLOCK {
        driver.wait = driver.wait.saturating_sub(1);
        if driver.host.is_some() {
            driver.modem.tick();
        }
    }
    if ch != IRQ {
        driver.update();
    }
    driver.talk();
    if ch == IRQ {
        irq_ack(IRQ);
    }
    if core::mem::take(&mut driver.modem.news) {
        notify(GUI);
    }
    driver.shake(ch == CLOCK);
    driver.sounds();
}

pd!(init, notified);
