//! QEMU only: point the `ramfb` device at the framebuffer.
#![no_std]
#![no_main]

use l5os::gfx::{FB_ADDR, HEIGHT, WIDTH};
use l5os::{pd, println};

const FW_CFG: usize = 0x0902_0000;
const DMA_PAGE: usize = 0x9110_0000;
const FILE_DIR: u16 = 0x19;

fn read<const N: usize>() -> [u8; N] {
    core::array::from_fn(|_| unsafe { (FW_CFG as *const u8).read_volatile() })
}

fn init() {
    unsafe { ((FW_CFG + 8) as *mut u16).write_volatile(FILE_DIR.to_be()) };
    let files = u32::from_be_bytes(read());
    for _ in 0..files {
        let entry: [u8; 64] = read();
        if !entry[8..].starts_with(b"etc/ramfb\0") {
            continue;
        }
        let select = u16::from_be_bytes([entry[4], entry[5]]) as u32;
        let dma = DMA_PAGE as *mut u32;
        let words = [
            // DMA command: select the file and write 28 bytes to it.
            select << 16 | 0x08 | 0x10, 28, 0, DMA_PAGE as u32 + 16,
            // Screen: address, format XR24, flags, width, height, stride.
            0, FB_ADDR as u32, 0x3432_5258, 0, WIDTH as u32, HEIGHT as u32, WIDTH as u32 * 4,
        ];
        for (i, w) in words.iter().enumerate() {
            unsafe { dma.add(i).write_volatile(w.to_be()) };
        }
        unsafe {
            core::arch::asm!("dsb sy");
            ((FW_CFG + 0x14) as *mut u32).write_volatile((DMA_PAGE as u32).to_be());
        }
        println!("qemu_display: ramfb on");
        return;
    }
    println!("qemu_display: no ramfb device");
}

pd!(init, |_, _| {}, |_, _| 0);
