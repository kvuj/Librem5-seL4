//! QEMU only: a virtio console plays the part of USB debugging, so that tools/phone.py can control this
//! system too. Somebody always listens, and there are no updates.
#![no_std]
#![no_main]

use core::sync::atomic::{fence, Ordering::SeqCst};
use l5os::control::{Saver, Session};
use l5os::mmio::Regs;
use l5os::pd;
use l5os::rt::{irq_ack, notify};
use l5os::update::Header;

const DEV: Regs = Regs(0x0a00_2800);
const PAGE: usize = 0x9170_0000; // two queues, then two buffers
const QUEUE: usize = 0x400;
const BUFFERS: usize = PAGE + 0x800;
const SIZE: usize = 0x400;
const IRQ: usize = 0;
const GUI: usize = 1;
const FROM: usize = 0; // the computer
const TO: usize = 1;

unsafe fn put<T>(addr: usize, v: T) {
    (addr as *mut T).write_volatile(v)
}
unsafe fn get<T>(addr: usize) -> T {
    (addr as *const T).read_volatile()
}

struct Console {
    there: bool,
    given: [u16; 2],
    session: Session,
    saver: Saver,
}

impl Console {
    /// Give the device the only buffer of a queue, to fill or to send.
    fn give(&mut self, queue: usize, length: usize) {
        let at = PAGE + queue * QUEUE;
        unsafe {
            put(at, (BUFFERS + queue * SIZE) as u64);
            put(at + 8, length as u32);
            put(at + 12, if queue == FROM { 2u32 } else { 0 });
            put(at + 0x104 + self.given[queue] as usize % 4 * 2, 0u16);
            fence(SeqCst);
            self.given[queue] = self.given[queue].wrapping_add(1);
            put(at + 0x102, self.given[queue]);
        }
        fence(SeqCst);
        DEV.write(0x50, queue as u32);
    }
    fn is_back(&self, queue: usize) -> bool {
        fence(SeqCst);
        unsafe { get::<u16>(PAGE + queue * QUEUE + 0x202) == self.given[queue] }
    }
}

fn init() -> Console {
    let there = DEV.read(0) == 0x7472_6976 && DEV.read(8) == 3;
    let mut console = Console { there, given: [0; 2], session: Session::default(), saver: Saver::default() };
    if there {
        DEV.write(0x70, 0); // reset
        DEV.write(0x70, 3); // acknowledge, driver
        DEV.write(0x24, 1);
        DEV.write(0x20, 1); // feature: virtio 1.0
        DEV.write(0x70, 11); // features ok
        for queue in 0..2 {
            let at = (PAGE + queue * QUEUE) as u32;
            DEV.write(0x30, queue as u32);
            DEV.write(0x38, 4);
            for (register, address) in [(0x80, at), (0x90, at + 0x100), (0xa0, at + 0x200)] {
                DEV.write(register, address);
                DEV.write(register + 4, 0);
            }
            DEV.write(0x44, 1);
        }
        DEV.write(0x70, 15); // go
        console.give(FROM, SIZE);
    }
    console
}

fn notified(console: &mut Console, ch: usize) {
    if ch == IRQ {
        DEV.write(0x64, DEV.read(0x60));
        irq_ack(IRQ);
    }
    if console.saver.is_due() {
        notify(GUI);
    }
    if !console.there {
        return;
    }
    if console.is_back(FROM) {
        let last = console.given[FROM].wrapping_sub(1) as usize % 4;
        let length = unsafe { get::<u32>(PAGE + 0x208 + last * 8) } as usize;
        let mut data = [0; SIZE];
        unsafe { core::ptr::copy_nonoverlapping((BUFFERS + FROM * SIZE) as *const u8, data.as_mut_ptr(), length.min(SIZE)) };
        console.session.take(&Header::default(), &mut [], &data[..length.min(SIZE)]);
        console.give(FROM, SIZE);
    }
    if console.is_back(TO) {
        let mut out = [0; SIZE];
        let length = console.session.next(&mut out);
        if length > 0 {
            unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), (BUFFERS + TO * SIZE) as *mut u8, length) };
            console.give(TO, length);
        }
    }
}

pd!(init, notified);
