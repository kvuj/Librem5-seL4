//! A firmware for QEMU that can suspend like the phone's. QEMU's own does not know SYSTEM_SUSPEND. Used by
//! tests/firmware.py and tests/imx.py; it never gets onto the phone. Sources: the phone's TF-A (1fd3ff86),
//! psci_suspend.c, imx8mq_psci.c and gpc.c.
//!
//! In suspend the phone's processor has no power. QEMU cannot do that, so this overwrites every register that it would
//! lose, most of them with nonsense: what the kernel forgets to restore then shows. Unlike on the phone the time
//! goes on, and nothing happens to the caches.
#![no_std]
#![no_main]

use core::arch::{asm, global_asm};

const SYSTEM: usize = 0x4020_0000; // where the phone's firmware starts U-Boot, or our boot loader
const DISTRIBUTOR: usize = 0x3880_0000; // of interrupts
const REDISTRIBUTOR: usize = 0x3888_0000;
const WATCHDOG: usize = 0x3028_0000;
/// For the tests: how often it was suspended, how often it woke, and the reason if this firmware failed.
const NEWS: *mut u32 = 0x91_f000 as *mut u32;
/// The interrupts that wake it, as the phone's `gpc_wake_irqs`.
const WAKING: *mut u32 = 0x91_f010 as *mut u32;

global_asm!(
    ".section .text.first, \"ax\"",
    ".global _start",
    "_start:",
    "ldr x0, =0x91f000",
    "mov sp, x0",
    "adr x0, vectors",
    "msr vbar_el3, x0",
    "msr cptr_el3, xzr",
    "msr mdcr_el3, xzr",
    "mov x0, #0x531", // the lower levels: not secure, 64 bits, may call
    "msr scr_el3, x0",
    "mov x0, #0xf",
    "msr S3_6_C12_C12_5, x0", // ICC_SRE_EL3: the interrupt controller by registers
    "isb",
    "b {main}",

    ".balign 2048",
    "vectors:",
    ".rept 8",
    "b broken",
    ".balign 128",
    ".endr",
    // A call from the kernel or the boot loader. It may only change x0 to x17.
    "stp x29, x30, [sp, #-16]!",
    "stp x18, x19, [sp, #-16]!",
    "mrs x9, esr_el3",
    "lsr x9, x9, #26",
    "cmp x9, #0x17", // smc
    "b.ne broken",
    "bl {called}",
    "ldp x18, x19, [sp], #16",
    "ldp x29, x30, [sp], #16",
    "eret",
    ".balign 128",
    ".rept 7",
    "b broken",
    ".balign 128",
    ".endr",
    "broken: mrs x0, esr_el3",
    "ldr x1, =0x91f000",
    "str w0, [x1, #8]",
    "1: b 1b",

    // enter(where, value): all registers as after a loss of power, then to the kernel's level, without MMU.
    ".macro wipe value, registers:vararg",
    "ldr x2, =\\value",
    ".irp register, \\registers",
    "msr \\register, x2",
    ".endr",
    ".endm",
    "wiped:",
    "msr elr_el3, x0",
    "mov x0, #0x3c9", // EL2, no interrupts
    "msr spsr_el3, x0",
    "wipe 0x30c50830, sctlr_el2",
    "wipe 0x30d00800, sctlr_el1",
    // Off, or as TF-A leaves them.
    "wipe 0, hcr_el2, hstr_el2, cnthctl_el2, cnthp_ctl_el2, cntkctl_el1, cntv_ctl_el0, cntp_ctl_el0, cpacr_el1, mdscr_el1, pmuserenr_el0, osdlr_el1",
    "wipe 0, dbgbcr0_el1, dbgbcr1_el1, dbgbcr2_el1, dbgbcr3_el1, dbgbcr4_el1, dbgbcr5_el1, dbgwcr0_el1, dbgwcr1_el1, dbgwcr2_el1, dbgwcr3_el1",
    "wipe 0, S3_4_C12_C11_0, S3_4_C12_C11_7, S3_4_C12_C9_0", // ICH_HCR, ICH_VMCR, ICH_AP1R0
    "wipe 0, S3_4_C12_C12_0, S3_4_C12_C12_1, S3_4_C12_C12_2, S3_4_C12_C12_3", // ICH_LR0 to 3
    "wipe 0, S3_0_C4_C6_0, S3_0_C12_C12_3, S3_0_C12_C12_4, S3_0_C12_C12_7, S3_0_C12_C9_0", // ICC_PMR, _BPR1, _CTLR, _IGRPEN1, _AP1R0
    "wipe 0xf, S3_4_C12_C9_5", // ICC_SRE_EL2
    "wipe 7, S3_0_C12_C12_5",  // ICC_SRE_EL1
    "wipe 0x37ff, cptr_el2",   // floating point is refused
    "wipe 0xf00, mdcr_el2",
    "wipe 1, oslar_el1",
    "wipe 5, csselr_el1",
    // Nonsense.
    "wipe 0x00deadbeef000000, ttbr0_el2, tcr_el2, mair_el2, vbar_el2, tpidr_el2, vttbr_el2, vtcr_el2, vmpidr_el2, vpidr_el2, cntvoff_el2, cnthp_cval_el2",
    "wipe 0x00deadbeef000000, elr_el2, esr_el2, far_el2, hpfar_el2, afsr0_el2, afsr1_el2, amair_el2, sp_el2",
    "wipe 0x00deadbeef000000, ttbr0_el1, ttbr1_el1, tcr_el1, mair_el1, amair_el1, vbar_el1, tpidr_el1, contextidr_el1, elr_el1, esr_el1, far_el1, afsr0_el1, afsr1_el1, par_el1, sp_el1",
    "wipe 0x00deadbeef000000, sp_el0, tpidr_el0, tpidrro_el0, cntv_cval_el0, cntp_cval_el0",
    "wipe 0x00deadbeef000000, dbgbvr0_el1, dbgbvr1_el1, dbgbvr2_el1, dbgbvr3_el1, dbgbvr4_el1, dbgbvr5_el1, dbgwvr0_el1, dbgwvr1_el1, dbgwvr2_el1, dbgwvr3_el1",
    "wipe 0x3c5, spsr_el2, spsr_el1",
    "ldr x2, =0x00deadbeef000000",
    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31",
    "dup v\\n\\().2d, x2",
    ".endr",
    "wipe 0x03000000, fpcr",
    "wipe 0x1f, fpsr",
    "wiped_end:",
    "tlbi alle2",
    "tlbi alle1",
    "ic iallu",
    "dsb sy",
    "isb",
    "ldr x3, =0x91f000", // the next call starts with an empty stack
    "mov sp, x3",
    "mov x0, x1",
    ".irp n, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30",
    "ldr x\\n, =0x00deadbeef000000",
    ".endr",
    "eret",
    main = sym main,
    called = sym called,
);

extern "C" {
    #[link_name = "wiped"]
    fn enter(entry: usize, value: usize) -> !;
}

fn read(at: usize) -> u32 {
    unsafe { (at as *const u32).read_volatile() }
}
fn write(at: usize, value: u32) {
    unsafe { (at as *mut u32).write_volatile(value) }
}
fn count(news: usize) {
    unsafe { NEWS.add(news).write_volatile(NEWS.add(news).read_volatile() + 1) }
}

extern "C" fn main() -> ! {
    (0..4).for_each(|i| unsafe { WAKING.add(i).write_volatile(0) });
    // All interrupts belong to the system.
    write(DISTRIBUTOR, 1 << 5 | 1 << 4 | 1 << 1);
    (1..5).for_each(|i| write(DISTRIBUTOR + 0x80 + 4 * i, !0));
    write(REDISTRIBUTOR + 0x14, 0); // awake
    write(REDISTRIBUTOR + 0x1_0080, !0);
    unsafe { enter(SYSTEM, 0) }
}

const NOT_SUPPORTED: isize = -1;
const INVALID_ADDRESS: isize = -9;

extern "C" fn called(what: usize, a: usize, b: usize, c: usize) -> isize {
    match (what, a) {
        // Is it on? Only processor 0 is, and with it their group.
        (0x8400_0004 | 0xc400_0004, _) => (b == 0 && a & 0xff != 0) as isize,
        (0x8400_0009, _) => {
            unsafe { (WATCHDOG as *mut u16).write_volatile(1 << 2) };
            loop {}
        }
        (0xc400_000e, 0x4000_0000..) => suspend(a, b),
        (0xc400_000e, _) => INVALID_ADDRESS,
        // An interrupt may wake it, or not.
        (0xc200_0000, 2) if b < 128 => unsafe {
            let word = WAKING.add(b / 32);
            let bit = 1 << (b % 32);
            word.write_volatile(if c != 0 { word.read_volatile() | bit } else { word.read_volatile() & !bit });
            0
        },
        (0xc200_0000, 0..=5) => 0, // power for parts that QEMU does not have
        _ => NOT_SUPPORTED,
    }
}

/// Until one of the chosen interrupts is there, whether or not the kernel lets it through.
fn suspend(entry: usize, value: usize) -> ! {
    count(0);
    let wakes = |i| read(DISTRIBUTOR + 0x200 + 4 * (i + 1)) & unsafe { WAKING.add(i).read_volatile() } != 0;
    while !(0..4).any(wakes) {
        unsafe { asm!("yield") }
    }
    count(1);
    unsafe { enter(entry, value) }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    write(NEWS as usize + 8, 0xbad);
    loop {}
}
