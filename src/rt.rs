//! Minimal seL4 Microkit runtime: system calls, event loop, console, delays.

use crate::control::{self, Buffer};
use crate::log::{self, Work};
use core::arch::asm;
use core::fmt;

// Capability slots that Microkit gives every PD (see microkit.h).
const INPUT_CAP: usize = 1;
const REPLY_CAP: usize = 4;
pub const SMC_CAP: usize = 7;
const NOTIFY_CAP: usize = 10;
const ENDPOINT_CAP: usize = 74;
const IRQ_CAP: usize = 138;

// System call numbers (see sel4/syscall.h).
pub const SYS_CALL: isize = -1;
const SYS_SEND: isize = -5;
const SYS_RECV: isize = -7;
const SYS_PUTCHAR: isize = -12;

// From invocations_all.json.
const LABEL_IRQ_ACK: usize = 31; // IRQAckIRQ
pub const LABEL_SMC: usize = 47; // ARMSMCCall

/// Symbols the Microkit tool fills in when it builds the system image.
#[allow(non_upper_case_globals)]
mod patched {
    #[no_mangle]
    #[link_section = ".data"]
    pub static mut microkit_name: [u8; 64] = [0; 64];
    #[no_mangle]
    #[link_section = ".data"]
    static mut microkit_passive: bool = false;
    #[no_mangle]
    #[link_section = ".data"]
    pub static mut microkit_irqs: u64 = 0;
    #[no_mangle]
    #[link_section = ".data"]
    pub static mut microkit_notifications: u64 = 0;
    #[no_mangle]
    #[link_section = ".data"]
    pub static mut microkit_pps: u64 = 0;
    #[no_mangle]
    #[link_section = ".data"]
    static mut microkit_ioports: u64 = 0;
}

/// This program's name in the system file.
pub fn name() -> &'static str {
    let name = unsafe { &*(&raw const patched::microkit_name) };
    core::str::from_utf8(name).unwrap_or("").trim_end_matches('\0')
}

/// Wake the PD on the other end of channel `ch`.
pub fn notify(ch: usize) {
    unsafe {
        asm!("svc #0", inout("x0") NOTIFY_CAP + ch => _, inout("x1") 0usize => _,
             in("x7") SYS_SEND);
    }
}

/// Does the system file give this PD a channel `ch` that it may notify?
pub fn has_channel(ch: usize) -> bool {
    unsafe { (&raw const patched::microkit_notifications).read_volatile() >> ch & 1 != 0 }
}

/// Tell the kernel that interrupt channel `ch` was handled.
pub fn irq_ack(ch: usize) {
    unsafe {
        asm!("svc #0", inout("x0") IRQ_CAP + ch => _, inout("x1") LABEL_IRQ_ACK << 12 => _,
             inout("x2") 0usize => _, inout("x3") 0usize => _,
             inout("x4") 0usize => _, inout("x5") 0usize => _,
             in("x6") 0usize, in("x7") SYS_CALL);
    }
}

/// Call the PD on the other end of channel `ch` and wait for its answer.
/// None if the system file gives this PD no such channel.
pub fn call(ch: usize, msg: [usize; 3]) -> Option<usize> {
    let channels = unsafe { (&raw const patched::microkit_pps).read_volatile() };
    if channels >> ch & 1 == 0 {
        return None;
    }
    let answer;
    unsafe {
        asm!("svc #0", inout("x0") ENDPOINT_CAP + ch => _, inout("x1") msg.len() => _,
             inout("x2") msg[0] => answer, inout("x3") msg[1] => _,
             inout("x4") msg[2] => _, inout("x5") 0usize => _,
             in("x6") 0usize, in("x7") SYS_CALL);
    }
    Some(answer)
}

/// Answer the PD whose call we received last.
fn reply(answer: usize) {
    unsafe {
        asm!("svc #0", inout("x0") REPLY_CAP => _, inout("x1") 1usize => _, in("x2") answer,
             in("x7") SYS_SEND);
    }
}

/// Call the phone's firmware (TF-A) and return its answer. Only for a PD with
/// smc="true" in the system file.
pub fn firmware_call(args: [usize; 4]) -> usize {
    let (info, answer): (usize, usize);
    unsafe {
        asm!("svc #0", inout("x0") SMC_CAP => _, inout("x1") LABEL_SMC << 12 | 8 => info,
             inout("x2") args[0] => answer, inout("x3") args[1] => _,
             inout("x4") args[2] => _, inout("x5") args[3] => _,
             in("x6") 0usize, in("x7") SYS_CALL);
    }
    assert!(info >> 12 == 0, "firmware call refused by seL4");
    answer
}

/// What the GUI asks the button's program for.
pub const OFF: usize = 1;
pub const RESTART: usize = 2;
pub const SUSPEND: usize = 3;

/// Switch the phone off or restart it, as Linux does: it returns only if that did not work. Or suspend it: 0 after
/// waking, or the error of the firmware (-1: it does not know this).
pub fn switch_off(what: usize) -> usize {
    match what {
        OFF => firmware_call([0x8400_0008, 0, 0, 0]),
        RESTART => firmware_call([0x8400_0009, 0, 0, 0]),
        // Our kernel puts in its own address (kernel/suspend.c). With seL4's own, the firmware refuses this one.
        SUSPEND => firmware_call([0xc400_000e, 0, 0, 0]),
        _ => 0,
    }
}

/// Sleep until something happens. Returns the badge and the message: for a call
/// bit 63 is set, otherwise there is one bit per channel.
fn recv() -> (usize, [usize; 3]) {
    let (badge, a, b, c);
    unsafe {
        asm!("svc #0", inout("x0") INPUT_CAP => badge, out("x1") _,
             out("x2") a, out("x3") b, out("x4") c, out("x5") _,
             in("x6") REPLY_CAP, in("x7") SYS_RECV);
    }
    (badge, [a, b, c])
}

/// `recv`, and the time until the next one is this program's work.
fn next() -> (usize, [usize; 3]) {
    static mut WORK: Option<Work> = None;
    let work = unsafe { &mut *(&raw mut WORK) }.get_or_insert_with(Work::new);
    loop {
        work.end();
        let (mut badge, msg) = recv();
        work.begin();
        // USB debugging asks something that every program can answer.
        if badge >> 63 == 0 && badge >> log::CHANNEL & 1 != 0 && control::serve() {
            badge &= !(1 << log::CHANNEL);
        }
        if badge != 0 {
            return (badge, msg);
        }
    }
}

/// The same for a program that does not use `run`: which channels it was.
pub fn wait() -> usize {
    next().0
}

/// Run a PD forever: build its state once, then handle each event and call.
pub fn run<S>(init: fn() -> S, notified: fn(&mut S, usize), called: fn(&mut S, [usize; 3]) -> usize) -> ! {
    let mut state = init();
    // Interrupts may have fired before we were ready (seL4 issue 1536).
    let irqs = unsafe { (&raw const patched::microkit_irqs).read_volatile() };
    (0..62).filter(|ch| irqs >> ch & 1 != 0).for_each(irq_ack);
    loop {
        let (badge, msg) = next();
        if badge >> 63 != 0 {
            reply(called(&mut state, msg));
            continue;
        }
        (0..62).filter(|ch| badge >> ch & 1 != 0).for_each(|ch| notified(&mut state, ch));
    }
}

/// Define the entry point of a PD: `pd!(init, notified);`, with a third function
/// if other PDs may call it.
#[macro_export]
macro_rules! pd {
    ($init:expr, $notified:expr) => {
        $crate::pd!($init, $notified, |_, _| 0);
    };
    ($init:expr, $notified:expr, $called:expr) => {
        #[no_mangle]
        extern "C" fn _start() -> ! {
            $crate::rt::run($init, $notified, $called)
        }
    };
}

/// Print a line with the seconds since power-on: by the (debug) kernel on the serial port, and in the log for
/// USB debugging. There it is always in one piece.
pub fn print(what: fmt::Arguments) {
    use fmt::Write;
    let mut line = Buffer::<500>::new();
    let ms = now_us() / 1000;
    let _ = write!(line, "[{:5}.{:03}] {what}", ms / 1000, ms % 1000);
    let _ = [line.as_str(), "\n"].map(|text| text.bytes().for_each(putchar));
    let mut whole = Buffer::<501>::new();
    let _ = writeln!(whole, "{}", line.as_str());
    log::write(whole.as_str());
    log::wake();
}

fn putchar(b: u8) {
    unsafe { asm!("svc #0", inout("x0") b as usize => _, in("x7") SYS_PUTCHAR) }
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { $crate::rt::print(format_args!($($arg)*)) };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("{info}");
    // An illegal instruction stops this PD only; the kernel reports it.
    unsafe { asm!("udf #0", options(noreturn)) }
}

/// The processor's clock, as fine as it is.
pub fn ticks() -> u64 {
    let ticks: u64;
    unsafe { asm!("isb", "mrs {}, cntpct_el0", out(reg) ticks) }
    ticks
}

pub fn ticks_to_us(ticks: u64) -> u64 {
    let hz: u64;
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) hz) }
    (ticks as u128 * 1_000_000 / hz as u128) as u64
}

/// Time since power-on in microseconds.
pub fn now_us() -> u64 {
    ticks_to_us(ticks())
}

pub fn delay_us(us: u64) {
    let end = now_us() + us;
    while now_us() < end {}
}

pub fn delay_ms(ms: u64) {
    delay_us(ms * 1000)
}

/// Poll `ready` until it is true. False means it timed out. If other programs run for longer than the
/// timeout, it still looks once more.
pub fn wait_us(timeout: u64, mut ready: impl FnMut() -> bool) -> bool {
    let end = now_us() + timeout;
    loop {
        let late = now_us() > end;
        if ready() {
            return true;
        }
        if late {
            return false;
        }
    }
}
