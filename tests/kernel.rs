//! For tests/kernel.py: two programs that hold a value in every register while the phone suspends again and again.
//! `suspender` suspends whenever `worker` tells it to; the `worker` is interrupted anywhere, also by its time being over.
#![no_std]
#![no_main]

use core::arch::global_asm;
use l5os::rt::{firmware_call, name, notify, now_us};
use l5os::{pd, println};

const ROUNDS: usize = 1000;
const OTHER: usize = 1;

// how many registers have changed = hold(seed, system call, its x0 to x7). It does the call, or with 0 waits a moment.
global_asm!(
    ".global hold",
    "hold:",
    "stp x29, x30, [sp, #-176]!",
    "stp x19, x20, [sp, #16]",
    "stp x21, x22, [sp, #32]",
    "stp x23, x24, [sp, #48]",
    "stp x25, x26, [sp, #64]",
    "stp x27, x28, [sp, #80]",
    "stp d8, d9, [sp, #96]",
    "stp d10, d11, [sp, #112]",
    "stp d12, d13, [sp, #128]",
    "stp d14, d15, [sp, #144]",
    "str x0, [sp, #160]",
    "mov x9, x0",
    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31",
    "add x10, x9, #\\n",
    "dup v\\n\\().2d, x10",
    ".endr",
    ".irp n, 19,20,21,22,23,24,25,26,27,28,29",
    "add x\\n, x9, #\\n",
    ".endr",
    "msr tpidr_el0, x9",
    "mov x8, x1",
    "mov x9, x2",
    "cbz x8, 2f",
    "ldp x0, x1, [x9]",
    "ldp x2, x3, [x9, #16]",
    "ldp x4, x5, [x9, #32]",
    "ldp x6, x7, [x9, #48]",
    "svc #0",
    "b 3f",
    "2: mov x8, #20000",
    "4: subs x8, x8, #1",
    "b.ne 4b",
    "3: ldr x9, [sp, #160]",
    "mov x0, #0",
    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31",
    "add x10, x9, #\\n",
    "mov x11, v\\n\\().d[0]",
    "mov x12, v\\n\\().d[1]",
    "cmp x10, x11",
    "ccmp x10, x12, #0, eq",
    "cinc x0, x0, ne",
    ".endr",
    ".irp n, 19,20,21,22,23,24,25,26,27,28,29",
    "add x10, x9, #\\n",
    "cmp x10, x\\n",
    "cinc x0, x0, ne",
    ".endr",
    "mrs x10, tpidr_el0",
    "cmp x9, x10",
    "cinc x0, x0, ne",
    "ldp x19, x20, [sp, #16]",
    "ldp x21, x22, [sp, #32]",
    "ldp x23, x24, [sp, #48]",
    "ldp x25, x26, [sp, #64]",
    "ldp x27, x28, [sp, #80]",
    "ldp d8, d9, [sp, #96]",
    "ldp d10, d11, [sp, #112]",
    "ldp d12, d13, [sp, #128]",
    "ldp d14, d15, [sp, #144]",
    "ldp x29, x30, [sp], #176",
    "ret",
);

extern "C" {
    fn hold(seed: usize, call: usize, registers: &[usize; 8]) -> usize;
}

#[derive(Default)]
struct Suspender {
    rounds: usize,
    wrong: usize,
    time: u64,
}

fn start() -> Suspender {
    if name() == "worker" {
        work();
    }
    firmware_call([0xc200_0000, 2, 4, 1]);
    println!("suspender: ready");
    Suspender::default()
}

fn work() -> ! {
    let (mut wrong, mut round) = (0, 0);
    loop {
        round += 1;
        if round % 4 == 0 {
            notify(OTHER);
        }
        wrong += unsafe { hold(round << 8, 0, &[0; 8]) };
        if round % (ROUNDS * 4) == 0 {
            println!("worker: {} rounds, {wrong} registers changed", round);
        }
    }
}

fn suspend(state: &mut Suspender, _: usize) {
    state.rounds += 1;
    // As `firmware_call`.
    let call = [l5os::rt::SMC_CAP, l5os::rt::LABEL_SMC << 12 | 8, 0xc400_000e, 0x9100_3000, 0, 0, 0, l5os::rt::SYS_CALL as usize];
    state.wrong += unsafe { hold(state.rounds << 16, 1, &call) };
    let now = now_us();
    state.wrong += (now < state.time) as usize;
    state.time = now;
    if state.rounds % ROUNDS == 0 {
        println!("suspender: {} suspends, {} registers changed", state.rounds, state.wrong);
    }
}

pd!(start, suspend);
