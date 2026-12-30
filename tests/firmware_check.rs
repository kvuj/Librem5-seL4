//! Runs on tests/firmware.rs in place of seL4: suspends, and says over the serial port what is left afterwards.
#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::fmt::{self, Write};

const MARK: u64 = 0x1234_5678_9abc_d000;
const KEPT: *mut u64 = 0x5000_0000 as *mut u64;

global_asm!(
    ".section .text.first, \"ax\"",
    ".global _start",
    "_start:",
    "ldr x9, =0x48000000",
    "mov sp, x9",
    "mov x9, #0x33ff",
    "msr cptr_el2, x9",
    "b {main}",
    "awake:",
    "ldr x9, =0x50000100", // all as it was at the first instruction
    "stp x0, x19, [x9]",
    "mrs x0, currentel",
    "mrs x1, sctlr_el2",
    "stp x0, x1, [x9, #16]",
    "mrs x0, cptr_el2",
    "str x0, [x9, #32]",
    "ldr x9, =0x48000000",
    "mov sp, x9",
    "mov x9, #0x33ff",
    "msr cptr_el2, x9",
    "isb",
    "b {after}",
    main = sym main,
    after = sym after,
);

extern "C" {
    fn awake();
}

struct Serial;
impl Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let port = 0x3089_0000 as *mut u32;
        unsafe {
            port.add(0x20).write_volatile(1); // on
            port.add(0x21).write_volatile(1 << 2 | 1 << 14 | 1); // it may send
            text.bytes().for_each(|letter| port.add(0x10).write_volatile(letter as u32));
        }
        Ok(())
    }
}

fn firmware(what: usize, a: usize, b: usize, c: usize) -> isize {
    let mut answer = what;
    unsafe {
        asm!("smc #0", inout("x0") answer, inout("x1") a => _, inout("x2") b => _, inout("x3") c => _,
             out("x4") _, out("x5") _, out("x6") _, out("x7") _, out("x8") _, out("x9") _, out("x10") _, out("x11") _,
             out("x12") _, out("x13") _, out("x14") _, out("x15") _, out("x16") _, out("x17") _);
    }
    answer as isize
}

/// The registers that a kernel at this level needs, except those that would stop this program.
macro_rules! each {
    ($do:ident) => {
        $do!("ttbr0_el2", "tcr_el2", "mair_el2", "vbar_el2", "tpidr_el2", "vttbr_el2", "vmpidr_el2", "cntvoff_el2", "elr_el2",
             "ttbr0_el1", "ttbr1_el1", "mair_el1", "vbar_el1", "tpidr_el1", "sp_el1", "sp_el0", "tpidr_el0", "tpidrro_el0", "cntv_cval_el0")
    };
}
macro_rules! set {
    ($($name:literal),*) => { $(unsafe { asm!(concat!("msr ", $name, ", {}"), in(reg) MARK) })* };
}
macro_rules! left {
    ($($name:literal),*) => { $({
        let value: u64;
        unsafe { asm!(concat!("mrs {}, ", $name), out(reg) value) };
        if value == MARK {
            let _ = write!(Serial, " {}", $name);
        }
    })* };
}

extern "C" fn main() -> ! {
    let _ = writeln!(Serial, "started");
    let on = |cpu, level| firmware(0xc400_0004, cpu, level, 0);
    let _ = writeln!(Serial, "processors {} {} {}", on(0, 0), on(1, 0), on(1, 1));
    let _ = writeln!(Serial, "unknown call {}, wrong address {}", firmware(0xc200_0004, 0x10, 0, 0), firmware(0xc400_000e, 0x1000, 0, 0));
    each!(set);
    unsafe {
        KEPT.write_volatile(MARK);
        firmware(0xc200_0000, 2, 5, 1);
        firmware(0xc200_0000, 2, 4, 1);
        firmware(0xc200_0000, 2, 5, 0);
        asm!("dup v8.2d, {0}", "mov x20, {0}", in(reg) MARK, out("x20") _, out("v8") _);
    }
    let _ = writeln!(Serial, "not suspended: {}", firmware(0xc400_000e, awake as *const () as usize, 0x77, 0));
    loop {}
}

extern "C" fn after() -> ! {
    let double: u64;
    unsafe { asm!("mov {}, v8.d[0]", out(reg) double) };
    let [value, x19, level, mmu, float] = core::array::from_fn(|i| unsafe { KEPT.add(32 + i).read_volatile() });
    let _ = writeln!(Serial, "awake: value {value:#x}, level {}, MMU {}, floating point {}", level >> 2 & 3, mmu & 1, if float >> 10 & 1 != 0 { "off" } else { "on" });
    let _ = writeln!(Serial, "memory {}", if unsafe { KEPT.read_volatile() } == MARK { "kept" } else { "lost" });
    let _ = write!(Serial, "still there:");
    each!(left);
    let _ = writeln!(Serial, "{}{}.", if x19 == 0xdeadbeef000000 { "" } else { " x19" }, if double == MARK { " v8" } else { "" });
    firmware(0x8400_0009, 0, 0, 0);
    let _ = writeln!(Serial, "not restarted");
    loop {}
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
