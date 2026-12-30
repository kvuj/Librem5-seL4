//! QEMU only: a virtio disk plays the part of the phone's storage. It may be divided like that one, or
//! have only the files.
#![no_std]
#![no_main]

use core::sync::atomic::{fence, Ordering::SeqCst};
use l5os::fs::{Disk, Error, Part, BLOCK};
use l5os::parts::Parts;
use l5os::mmio::Regs;
use l5os::{control, pd};
use l5os::rt::wait_us;
use l5os::store::{Kind, Server};

const DEV: Regs = Regs(0x0a00_3c00);
const PAGE: usize = 0x9130_0000; // descriptors, rings, request header, status
const AVAIL: usize = PAGE + 0x100;
const USED: usize = PAGE + 0x200;
const HEADER: usize = PAGE + 0x300;
const STATUS: usize = PAGE + 0x310;
const DATA: usize = PAGE + 0x1000;
const DATA_SIZE: usize = 0x1_0000;

unsafe fn put<T>(addr: usize, v: T) {
    (addr as *mut T).write_volatile(v)
}
unsafe fn get<T>(addr: usize) -> T {
    (addr as *const T).read_volatile()
}

struct Virtio {
    sent: u16,
}

impl Virtio {
    fn new() -> Result<Self, Error> {
        if DEV.read(0) != 0x7472_6976 || DEV.read(8) != 2 {
            return Err(Error::Io);
        }
        DEV.write(0x70, 0); // reset
        DEV.write(0x70, 3); // acknowledge, driver
        DEV.write(0x24, 0);
        DEV.write(0x20, 1 << 9); // feature: flush
        DEV.write(0x24, 1);
        DEV.write(0x20, 1); // feature: virtio 1.0
        DEV.write(0x70, 11); // features ok
        if DEV.read(0x70) & 8 == 0 {
            return Err(Error::Io);
        }
        DEV.write(0x30, 0);
        DEV.write(0x38, 4);
        for (reg, addr) in [(0x80, PAGE), (0x90, AVAIL), (0xa0, USED)] {
            DEV.write(reg, addr as u32);
            DEV.write(reg + 4, 0);
        }
        DEV.write(0x44, 1);
        DEV.write(0x70, 15); // go
        Ok(Virtio { sent: 0 })
    }

    /// One request: 0 reads, 1 writes, 4 flushes.
    fn request(&mut self, kind: u32, block: u32, len: usize) -> Result<(), Error> {
        const NEXT: u16 = 1;
        const DEVICE_WRITES: u16 = 2;
        let data = NEXT | if kind == 0 { DEVICE_WRITES } else { 0 };
        let after_header = if len == 0 { 2 } else { 1 };
        let chain = [(HEADER, 16, NEXT, after_header), (DATA, len, data, 2), (STATUS, 1, DEVICE_WRITES, 0u16)];
        unsafe {
            for (i, (addr, len, flags, next)) in chain.into_iter().enumerate() {
                put(PAGE + i * 16, addr as u64);
                put(PAGE + i * 16 + 8, len as u32);
                put(PAGE + i * 16 + 12, flags);
                put(PAGE + i * 16 + 14, next);
            }
            put(HEADER, kind as u64);
            put(HEADER + 8, block as u64);
            put(STATUS, 0xffu8);
            put(AVAIL + 4 + self.sent as usize % 4 * 2, 0u16);
            fence(SeqCst);
            self.sent = self.sent.wrapping_add(1);
            put(AVAIL + 2, self.sent);
            fence(SeqCst);
            DEV.write(0x50, 0);
            let done = wait_us(5_000_000, || get::<u16>(USED + 2) == self.sent);
            fence(SeqCst);
            DEV.write(0x64, DEV.read(0x60));
            if done && get::<u8>(STATUS) == 0 { Ok(()) } else { Err(Error::Io) }
        }
    }
}

impl Disk for Virtio {
    fn read(&mut self, mut block: u32, buf: &mut [u8]) -> Result<(), Error> {
        for part in buf.chunks_mut(DATA_SIZE) {
            self.request(0, block, part.len())?;
            unsafe { core::ptr::copy_nonoverlapping(DATA as *const u8, part.as_mut_ptr(), part.len()) };
            block += (part.len() / BLOCK) as u32;
        }
        Ok(())
    }

    fn write(&mut self, mut block: u32, data: &[u8]) -> Result<(), Error> {
        for part in data.chunks(DATA_SIZE) {
            unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), DATA as *mut u8, part.len()) };
            self.request(1, block, part.len())?;
            block += (part.len() / BLOCK) as u32;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.request(4, 0, 0)
    }
}

fn notified(server: &mut Server<Virtio>, _: usize) {
    if let Some((id, what)) = control::asked() {
        server.asked(id, what);
    }
}

fn init() -> Server<Virtio> {
    let blocks = DEV.read(0x100);
    let mut disk = match Virtio::new() {
        Ok(disk) => disk,
        Err(error) => return Server::start(Err(error), Kind::Disk, 0),
    };
    match Parts::read(&mut disk, blocks) {
        Ok(Some(_)) => Server::open(disk, blocks),
        _ => Server::start(Ok((disk, Part { first: 0, blocks })), Kind::Disk, 0),
    }
}

pd!(init, notified, Server::answer);
