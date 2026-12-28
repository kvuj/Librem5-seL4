//! Boot loader, in place of U-Boot, once the system is on the phone's own
//! storage. It is no PD: it runs alone, before seL4. The phone's first stage has
//! set up the memory and the power firmware, and starts this at 0x40200000.
//!
//! LED: blue while loading, red and blue when seL4 starts. Blinking red: 1 the
//! storage does not answer, 2 it has no system of ours, 3 the system is damaged.
#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use l5os::emmc::{crc32, layout, Emmc, BLOCK};
use l5os::imx::{gate_on, led_blue, led_green, led_red};
use l5os::rt::delay_ms;
use l5os::mmio::Regs;
use l5os::usdhc::Usdhc;

const SNVS: Regs = Regs(0x3037_0000);
const SYSTEM: usize = 0x4100_0000;
const SYSTEM_MAX: usize = 0x200_0000;

// Memory from 1 GB on is normal, everything below is devices. Without this, and
// so without caches, loading would be slow and unaligned access impossible.
global_asm!(
    ".section .text.first, \"ax\"",
    ".global _start",
    "_start:",
    "ldr x0, =0x40300000",
    "mov sp, x0",
    "ldr x0, =0xff00", // kinds of memory: 0 device, 1 normal
    "msr mair_el2, x0",
    "ldr x0, =0x80813520", // 4 GB, 4 KB pages, cached tables
    "msr tcr_el2, x0",
    "adr x0, tables",
    "msr ttbr0_el2, x0",
    "tlbi alle2",
    "dsb sy",
    "isb",
    "mrs x0, sctlr_el2",
    "ldr x1, =0x1005", // MMU and both caches
    "orr x0, x0, x1",
    "bic x0, x0, #2", // unaligned access is fine
    "msr sctlr_el2, x0",
    "isb",
    "b {main}",
    ".balign 64",
    "tables: .quad 0x0040000000000441, 0x40000745, 0x80000745, 0xc0000745",
    main = sym main,
);

extern "C" fn main() -> ! {
    gate_on(11); // GPIO1
    gate_on(15); // GPIO5
    led_green(false);
    led_red(false);
    led_blue(true);
    let failed = match load() {
        Ok(()) => {
            led_red(true);
            // Let normal programs use the power button, as init_snvs() in U-Boot does.
            gate_on(71);
            SNVS.set(0x04, 1 << 31);
            start()
        }
        Err(failed) => failed,
    };
    led_blue(false);
    loop {
        for _ in 0..failed {
            led_red(true);
            delay_ms(250);
            led_red(false);
            delay_ms(250);
        }
        delay_ms(1500);
    }
}

fn load() -> Result<(), u32> {
    let mut emmc = Usdhc::main_storage().and_then(Emmc::start).map_err(|_| 1u32)?;
    let mut first = [0; BLOCK];
    emmc.read(0, &mut first).map_err(|_| 1u32)?;
    let (block, size, sum) = layout(&first, emmc.blocks).ok_or(2u32)?.system;
    let memory = unsafe { core::slice::from_raw_parts_mut(SYSTEM as *mut u8, SYSTEM_MAX) };
    let blocks = memory.get_mut(..(size as usize).next_multiple_of(BLOCK)).ok_or(2u32)?;
    emmc.read(block, blocks).map_err(|_| 1u32)?;
    if crc32(0, &blocks[..size as usize]) == sum { Ok(()) } else { Err(3) }
}

/// Write the caches back to memory, switch them off, and go. From the first
/// line on nothing may use the stack, so this is one piece of assembler.
fn start() -> ! {
    unsafe {
        asm!(
            "2: dc civac, {at}",
            "add {at}, {at}, #64",
            "cmp {at}, {end}",
            "b.lo 2b",
            "dsb sy",
            "mrs {end}, sctlr_el2",
            "bic {end}, {end}, #1",
            "bic {end}, {end}, #4",
            "bic {end}, {end}, #0x1000",
            "msr sctlr_el2, {end}",
            "isb",
            "ic iallu",
            "tlbi alle2",
            "dsb sy",
            "isb",
            "br {system}",
            at = in(reg) 0x4020_0000usize,
            end = in(reg) SYSTEM + SYSTEM_MAX,
            system = in(reg) SYSTEM,
            options(noreturn)
        )
    }
}
