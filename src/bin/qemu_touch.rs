//! QEMU only: a virtio tablet plays the part of the touchscreen. Its right button is the
//! phone's power button, which is long if it was down for a second. While its middle button is down there
//! is a second finger, on the other side of the middle of the map.
#![no_std]
#![no_main]

use core::sync::atomic::{fence, Ordering::SeqCst};
use l5os::gfx::{HEIGHT, WIDTH};
use l5os::input::{ring, Kind, Touch};
use l5os::mmio::Regs;
use l5os::rt::{irq_ack, notify, now_us, switch_off};
use l5os::{pd, println};

const DEV: Regs = Regs(0x0a00_3e00);
const PAGE: usize = 0x9120_0000; // descriptors, rings and event buffers
const AVAIL: usize = PAGE + 0x400;
const USED: usize = PAGE + 0x600;
const EVENTS: usize = PAGE + 0xa00;
const N: usize = 64;
const GUI: usize = 0;
const IRQ: usize = 1;
const POWER_BUTTON: usize = 2;
const MENU: usize = 3;

unsafe fn put<T>(addr: usize, v: T) {
    (addr as *mut T).write_volatile(v)
}
unsafe fn get<T>(addr: usize) -> T {
    (addr as *const T).read_volatile()
}

#[derive(Default)]
struct Tablet {
    seen: u16,
    x: i32,
    y: i32,
    down: bool,
    was_down: bool,
    second: bool,
    was_second: bool,
    power: u64, // when the power button went down
}

fn init() -> Tablet {
    assert!(DEV.read(0) == 0x7472_6976 && DEV.read(8) == 18, "no virtio tablet");
    DEV.write(0x70, 0); // reset
    DEV.write(0x70, 3); // acknowledge, driver
    DEV.write(0x24, 1);
    DEV.write(0x20, 1); // feature: virtio 1.0
    DEV.write(0x70, 11); // features ok
    DEV.write(0x30, 0); // event queue
    DEV.write(0x38, N as u32);
    for (reg, addr) in [(0x80, PAGE), (0x90, AVAIL), (0xa0, USED)] {
        DEV.write(reg, addr as u32);
        DEV.write(reg + 4, 0);
    }
    for i in 0..N {
        unsafe {
            put(PAGE + i * 16, (EVENTS + i * 8) as u64);
            put(PAGE + i * 16 + 8, 8u32);
            put(PAGE + i * 16 + 12, 2u32); // device writes
            put(AVAIL + 4 + i * 2, i as u16);
        }
    }
    unsafe { put(AVAIL + 2, N as u16) };
    fence(SeqCst);
    DEV.write(0x44, 1);
    DEV.write(0x70, 15); // go
    println!("qemu_touch: ready");
    Tablet::default()
}

fn notified(t: &mut Tablet, ch: usize) {
    if ch != IRQ {
        return;
    }
    DEV.write(0x64, DEV.read(0x60));
    while t.seen != unsafe { get::<u16>(USED + 2) } {
        fence(SeqCst);
        let slot = t.seen as usize % N;
        let id = unsafe { get::<u32>(USED + 4 + slot * 8) } as usize;
        let ev: [u16; 4] = core::array::from_fn(|i| unsafe { get(EVENTS + id * 8 + i * 2) });
        let value = (ev[2] as u32 | (ev[3] as u32) << 16) as i32;
        match (ev[0], ev[1]) {
            (3, 0) => t.x = value * WIDTH / 32768,
            (3, 1) => t.y = value * HEIGHT / 32768,
            (1, 0x110) => t.down = value != 0,
            (1, 0x112) => t.second = value != 0,
            (1, 0x111) if value != 0 => t.power = now_us(),
            (1, 0x111) => notify(if now_us() - t.power < 1_000_000 { POWER_BUTTON } else { MENU }),
            (0, _) => {
                let kind = match (t.was_down, t.down) {
                    (false, true) => Some(Kind::Down),
                    (true, true) => Some(Kind::Move),
                    (true, false) => Some(Kind::Up),
                    _ => None,
                };
                t.was_down = t.down;
                if let Some(kind) = kind {
                    let second = t.second && t.down;
                    if t.was_second && !second {
                        ring().push(Touch { kind: Kind::SecondUp, x: t.x, y: t.y });
                    }
                    ring().push(Touch { kind, x: t.x, y: t.y });
                    if second {
                        ring().push(Touch { kind: Kind::Second, x: WIDTH - t.x, y: 1360 - t.y });
                    }
                    t.was_second = second;
                }
            }
            _ => {}
        }
        t.seen = t.seen.wrapping_add(1);
        unsafe {
            put(AVAIL + 4 + (t.seen.wrapping_sub(1) as usize % N) * 2, id as u16);
            fence(SeqCst);
            put(AVAIL + 2, t.seen.wrapping_add(N as u16));
        }
    }
    DEV.write(0x50, 0);
    irq_ack(IRQ);
    notify(GUI);
}

/// The brightness: there is no backlight here. Or what the button's program does, with other numbers.
fn called(_: &mut Tablet, [level, off, _]: [usize; 3]) -> usize {
    if off != 0 {
        return switch_off(off);
    }
    println!("qemu_touch: brightness {level}");
    0
}

pd!(init, notified, called);
