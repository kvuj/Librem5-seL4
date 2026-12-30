//! Display driver for the Librem 5: framebuffer -> LCDIF -> MIPI DSI -> panel.
//! It sets everything up in `init` and then sleeps; the LCDIF keeps reading the framebuffer
//! by itself. The GUI calls it to switch the picture off and on again.
//!
//! LED: red while the 10 steps of `run_step` run. If a step fails, its number
//! blinks (1 to 5 in blue, 6 to 10 as 1 to 5 in green) and it is tried again. The first tries do not blink.
//! Green at the end = display on.
//! Register values follow the Linux drivers named at each section.
#![no_std]
#![no_main]

use l5os::gfx::{FB_ADDR, HEIGHT, WIDTH};
use l5os::imx::*;
use l5os::memory;
use l5os::mmio::Regs;
use l5os::rt::{delay_ms, delay_us, firmware_call, wait_us};
use l5os::{pd, println};

const LCDIF: Regs = Regs(0x3032_0000);
const GPR: Regs = Regs(0x3034_0000);
const ANATOP: Regs = Regs(0x3036_0000);
const SRC: Regs = Regs(0x3039_0000);
const DSI: Regs = Regs(0x30a0_0000);
const PHY: Regs = Regs(0x30a0_0300);

const DCS: u32 = 0x05; // a command for the panel without anything after it

/// Panel timing. Horizontal timing is the same for both panels.
struct Mode {
    clock_khz: u32,
    v_front: u32,
    v_sync: u32,
    v_back: u32,
}
const YS: Mode = Mode { clock_khz: 80_706, v_front: 175, v_sync: 8, v_back: 50 }; // r4
const MANTIX: Mode = Mode { clock_khz: 81_237, v_front: 130, v_sync: 8, v_back: 106 }; // r2, r3
const H_FRONT: u32 = 45;
const H_SYNC: u32 = 14;
const H_BACK: u32 = 25;
const W: u32 = WIDTH as u32;
const H: u32 = HEIGHT as u32;

/// Bit rate of each DSI lane in Mbit/s, about 25 MHz * 48 / 2. A picture line
/// is about 2,400 bytes with sync and blanking. At 487, the bare pixel rate, only
/// 2,412 fit, which gave static on the phone. At 600 there is room for 2,970.
const MBPS: u32 = 600;

/// Returned by a step that did not work.
struct Failed;

fn check(ok: bool) -> Result<(), Failed> {
    // `emulated` is for tests only: carry on although the hardware is missing.
    if ok || cfg!(feature = "emulated") { Ok(()) } else { Err(Failed) }
}

fn blink(led: fn(bool), count: u32) {
    for _ in 0..count {
        led(true);
        delay_ms(250);
        led(false);
        delay_ms(250);
    }
}

// ---- Clocks (clk-imx8mq.c, clk-frac-pll.c) ----

/// Video PLL at 8x the pixel clock. The DSI PHY gets 1/26 of it, about 25 MHz.
fn clocks(mode: &Mode) -> Result<(), Failed> {
    const BYPASS: u32 = 1 << 14;
    const NEWDIV: u32 = 1 << 12;
    const SETUP: u32 = 1 << 21 | 1 << 15 | 4 << 5;
    const UNIT: u64 = 20_000_000; // 25 MHz / 5 * 8 / 2
    let rate = mode.clock_khz as u64 * 8000;
    let fraction = ((rate % UNIT) << 24) / UNIT;
    // Same order as U-Boot's frac_pll_init(), which starts the CPU's PLL on this
    // phone. Do not wait for the "new divider" flag: that stopped here.
    ANATOP.set(0x10, BYPASS);
    ANATOP.write(0x14, (fraction as u32) << 7 | (rate / UNIT - 1) as u32);
    ANATOP.write(0x10, SETUP | BYPASS | NEWDIV);
    ANATOP.clear(0x10, BYPASS);
    check(wait_us(20_000, || ANATOP.read(0x10) >> 31 != 0))?;
    ANATOP.clear(0x10, NEWDIV);

    clock_root(0x8a00, 2, 2, 1); // display AXI: 400 MHz
    clock_root(0x8a80, 1, 1, 1); // display APB: 125 MHz
    clock_root(0x8b00, 1, 2, 1); // display memory path (RTRM): 400 MHz
    clock_root(0xa500, 1, 1, 8); // pixel: video PLL / 8
    clock_root(0xbb00, 1, 1, 1); // DSI core: 266 MHz
    clock_root(0xbb80, 7, 1, 26); // DSI PHY reference: video PLL / 26
    clock_root(0x9200, 2, 1, 1); // DSI receive escape: 80 MHz
    CCM.write(0x9280, CCM.read(0x9280) & !0x3f | 3); // DSI transmit escape: 20 MHz
    gate_on(63); // display fabric
    gate_on(93); // display
    Ok(())
}

/// Switch a part of the processor on or off. The power controller (GPC) crashes drivers
/// that access it from user mode, so the firmware does it (gpc.c in TF-A).
fn power_domain(number: usize, on: bool) -> Result<(), Failed> {
    const SIP_GPC: usize = 0xc200_0000;
    const PM_DOMAIN: usize = 3;
    check(firmware_call([SIP_GPC, PM_DOMAIN, number, on as usize]) == 0)
}
// Numbers from Linux's imx8mq-power.h.
const MIPI: usize = 0;
const GPU: usize = 5;
const VPU: usize = 6;

/// The processor: 1000 MHz from its own PLL, or 400 MHz, which costs 20 mA less in sleep.
fn processor(fast: bool) {
    clock_root(0x8000, 5, 1, 1); // system PLL 1, 400 MHz
    CCM.write(0x9880, (fast as u32) << 24);
}

// ---- MIPI DSI host and PHY (nwl-dsi.c, phy-fsl-imx8-mipi-dphy.c) ----

// Reset lines in SRC register 0x28. A cleared bit holds the block in reset.
const RESET: usize = 0x28;
const RESET_BYTE: u32 = 1 << 1;
const RESET_DPI: u32 = 1 << 3;
const RESET_ESC: u32 = 1 << 4;
const RESET_PCLK: u32 = 1 << 5;

fn dsi_reset() {
    GPR.clear(0x34, 1 << 2); // DSI input: LCDIF
    SRC.clear(RESET, RESET_BYTE | RESET_DPI | RESET_ESC | RESET_PCLK);
    delay_us(10);
    SRC.set(RESET, RESET_PCLK);
}

fn phy_setup() {
    let trail = (103 * MBPS + 10_000) / 10_000;
    for (reg, value) in [
        (0x1c, 1), // PLL off
        (0x00, 1), // PHY off
        (0x34, 0),
        (0x38, 1),
        (0x3c, 0),
        (0x40, 2),
        (0x44, 2),
        (0x20, 0x25),
        (0x04, 0),                              // data prepare
        (0x08, 0),                              // clock prepare
        (0x0c, (144 * MBPS - 47_500) / 10_000), // data zero
        (0x10, (34 * MBPS - 2_500) / 1_000),    // clock zero
        (0x14, trail),
        (0x18, trail),
        (0x48, 7),
        (0x28, 0xd0), // PLL: reference * 48 / 1 / 2, as encoded by CM(), CN(), CO()
        (0x24, 0x1f),
        (0x2c, 1),
    ] {
        PHY.write(reg, value);
    }
}

fn dsi_setup(mode: &Mode) {
    // Picoseconds to byte clock cycles, rounded up.
    let cycles = |ps: u32| (ps as u64 * MBPS as u64).div_ceil(8_000_000) as u32;
    for (reg, value) in [
        (0x00, 3), // 4 lanes
        (0x04, 0), // clock runs continuously
        (0x14, 0),
        (0x08, 1),
        (0x0c, cycles(350_000) + 1),
        (0x10, cycles(100_000)),
        (0x18, 1),
        (0x1c, 0),
        (0x20, 0),
        (0x24, 0),
        (0x28, 20_000), // wake-up: 1 ms at 20 MHz
        (0x208, 5),     // 24 bit input
        (0x20c, 3),     // 24 bit output
        (0x210, 1),     // syncs active high, as sent by the LCDIF
        (0x214, 1),
        (0x204, W),
        (0x21c, H_FRONT),
        (0x220, H_BACK),
        (0x224, H_SYNC),
        (0x228, 0),
        (0x234, 1),
        (0x238, 0),
        (0x240, 0),
        (0x200, W),
        (0x23c, H - 1),
        (0x22c, mode.v_back),
        (0x230, mode.v_front),
        (0x2a8, !(1 << 31 | 1 << 7 | 1 << 3 | 1 << 1)),
        (0x2ac, 7),
    ] {
        DSI.write(reg, value);
    }
}

fn dsi_start() -> Result<(), Failed> {
    PHY.write(0x1c, 0); // PLL on
    check(wait_us(5000, || PHY.read(0x30) != 0))?;
    PHY.write(0x00, 0); // PHY on
    SRC.set(RESET, RESET_ESC);
    SRC.set(RESET, RESET_BYTE);
    Ok(())
}

/// Send one command to the panel in low power mode.
fn command(kind: u32, data: &[u8]) -> Result<(), Failed> {
    // "Done" comes a little before the link is idle. A command that is sent in between gets stuck at times. Linux
    // is slower, because it waits for an interrupt.
    wait_us(5000, || DSI.read(0x28c) & 1 == 0);
    delay_us(200);
    let short = data.len() <= 2;
    let mut count = data.len() as u32;
    if short {
        count = data.iter().rev().fold(0, |v, b| v << 8 | *b as u32);
    } else {
        for chunk in data.chunks(4) {
            DSI.write(0x280, chunk.iter().rev().fold(0, |v, b| v << 8 | *b as u32));
        }
    }
    DSI.read(0x2a0); // clear old status
    DSI.write(0x284, kind << 18 | count);
    DSI.write(0x288, 1);
    // It goes out between two pictures, so within 17 ms.
    let mut status = 0;
    let done = wait_us(40_000, || {
        status |= DSI.read(0x2a0);
        status & 2 != 0
    });
    if !done && !cfg!(feature = "emulated") {
        let picture = (LCDIF.read(0), LCDIF.read(0x1b0));
        println!("display: command {:02x} is stuck, link {status:#x}, PLL {}, picture {:x} {:x}", data[0], PHY.read(0x30), picture.0, picture.1);
    }
    check(done)
}

// ---- LCDIF (mxsfb_kms.c) ----

/// DSI video modes, see `run_step`.
const SYNC_PULSES: u32 = 0;
const SYNC_EVENTS: u32 = 1;

/// Start the picture, or start it again in another mode.
fn video_start(mode: &Mode, dsi_mode: u32) -> Result<(), Failed> {
    SRC.clear(RESET, RESET_DPI);
    DSI.write(0x218, dsi_mode);
    lcdif_start(mode)?;
    SRC.set(RESET, RESET_DPI);
    Ok(())
}

/// Let the LCDIF finish its frame and stop, if it runs.
fn lcdif_stop() {
    LCDIF.write(8, 1 << 17);
    wait_us(50_000, || LCDIF.read(0) & 1 == 0);
}

fn lcdif_start(mode: &Mode) -> Result<(), Failed> {
    const SET: usize = 4;
    const CLR: usize = 8;
    lcdif_stop();
    for bit in [31, 30] {
        LCDIF.write(CLR, 1 << bit); // leave reset, then ungate the clock
        check(wait_us(10_000, || LCDIF.read(0) >> bit & 1 == 0))?;
    }
    LCDIF.write(0x10 + SET, 1 << 21); // clear the FIFO
    LCDIF.read(0x10);
    LCDIF.write(0x10 + CLR, 1 << 21);
    LCDIF.write(0x210, 0); // no overlay

    LCDIF.write(0x00, 1 << 19 | 3 << 10 | 3 << 8 | 1 << 5); // 24 bit bus and pixels
    LCDIF.write(0x10, 1 << 24 | 7 << 16); // recover from underflow; 32 bit words
    LCDIF.write(0x20, 4 << 21); // 16 outstanding reads
    LCDIF.write(0x30, H << 16 | W);
    LCDIF.write(0x40, FB_ADDR as u32);
    LCDIF.write(0x50, FB_ADDR as u32);
    // Syncs active high. Data enable is active low: the DSI host needs that.
    LCDIF.write(0x70, 1 << 28 | 1 << 27 | 1 << 26 | 1 << 21 | 1 << 20 | mode.v_sync);
    LCDIF.write(0x80, H + mode.v_front + mode.v_sync + mode.v_back);
    LCDIF.write(0x90, H_SYNC << 18 | (W + H_FRONT + H_SYNC + H_BACK));
    LCDIF.write(0xa0, (H_SYNC + H_BACK) << 16 | (mode.v_sync + mode.v_back));
    LCDIF.write(0xb0, 1 << 18 | W);
    LCDIF.write(SET, 1 << 17); // video mode
    LCDIF.write(SET, 1); // run
    Ok(())
}

// ---- Panel and backlight (panel-mantix-mlaf057we51.c, leds-lm3692x.c) ----

fn panel_power() {
    pin(0x3c, 0x2a4, 0, 0x83); // 1.8 V enable, also feeds the I2C3 pull-ups
    pin(0x78, 0x2e0, 5, 0x83); // bias supply enable
    pin(0x88, 0x2f0, 5, 0x83); // touch reset, active low
    pin(0x9c, 0x304, 5, 0x83); // panel reset, active low
    gpio_out(GPIO1, 24, false);
    gpio_out(GPIO1, 29, false);
    gpio_out(GPIO1, 5, true);
    delay_ms(10);
    gpio_out(GPIO1, 20, true);
    delay_ms(10);
    gpio_out(GPIO1, 24, true);
    delay_us(200);
    gpio_out(GPIO1, 29, true);
    delay_ms(50);
}

fn panel_on() -> Result<(), Failed> {
    const SHORT: u32 = 0x23;
    const LONG: u32 = 0x29;
    command(SHORT, &[0x41, 0x5a])?;
    command(SHORT, &[0x4c, 0x03])?;
    command(LONG, &[0x41, 0x5a, 0x03])?;
    command(LONG, &[0x80, 0xa9, 0x00])?;
    command(SHORT, &[0x90, 0xa5])?;
    command(LONG, &[0x41, 0x00, 0x2f])?;
    delay_ms(70);
    command(DCS, &[0x11])?; // leave sleep
    delay_ms(120);
    command(DCS, &[0x29])?; // display on
    delay_ms(12);
    Ok(())
}

fn backlight(level: u8) -> Result<(), Failed> {
    pin(0x12c, 0x394, 5, 0x83);
    gpio_out(GPIO3, 14, true);
    delay_ms(5);
    I2C3.init();
    light_on(level).map_err(|_| Failed)
}

/// Revision 4 and later have the YS panel.
fn panel_mode() -> &'static Mode {
    gate_on(34); // the fuses
    let revision = board_revision();
    let mode = if revision >= 4 { &YS } else { &MANTIX };
    println!("display: board revision {revision}, pixel clock {} kHz", mode.clock_khz);
    mode
}

fn run_step(step: u32, mode: &Mode) -> Result<(), Failed> {
    match step {
        1 => power_domain(MIPI, true)?,
        2 => clocks(mode)?,
        3 => dsi_reset(),
        4 => phy_setup(),
        5 => dsi_setup(mode),
        6 => dsi_start()?,
        7 => panel_power(),
        // On the phone, panel commands always got through with sync pulses but
        // only half the time with sync events. The picture is only clean with
        // sync events. So use one for the commands and then the other.
        8 => video_start(mode, SYNC_PULSES)?,
        9 => {
            panel_on()?;
            video_start(mode, SYNC_EVENTS)?;
        }
        _ => backlight(128)?,
    }
    Ok(())
}

/// Run these steps, and again from the DSI reset if one fails: a few times at once, because after a sleep the link often
/// needs a second try, and then slowly with a signal from the LED.
fn bring_up(mode: &Mode, first: u32, last: u32) {
    let mut test_failure = cfg!(feature = "emulated") && first == 1; // step 9 fails once in the tests
    let mut step = first;
    let mut quick = 5;
    while step <= last {
        let failed = run_step(step, mode).is_err() || step == 9 && core::mem::take(&mut test_failure);
        if !failed {
            step += 1;
            continue;
        }
        println!("display: FAILED at step {step}, trying again");
        if quick > 0 {
            quick -= 1;
        } else {
            led_red(false);
            if step <= 5 { blink(led_blue, step) } else { blink(led_green, step - 5) }
            delay_ms(500);
            led_red(true);
        }
        step = step.min(3); // from the DSI reset on, everything can be repeated
    }
    led_red(false);
}

/// Switch the panel, the touch chip and the link to them off (mantix_disable and mantix_unprepare).
/// Steps 3 to 9 bring them back.
fn sleep(mode: &Mode) {
    let done = video_start(mode, SYNC_PULSES) // for the commands, see step 8
        .and_then(|_| command(DCS, &[0x28])) // display off
        .and_then(|_| command(DCS, &[0x10])); // sleep
    delay_ms(150);
    lcdif_stop();
    PHY.write(0x1c, 1); // PLL off
    PHY.write(0x00, 1);
    SRC.clear(RESET, RESET_BYTE | RESET_DPI | RESET_ESC | RESET_PCLK);
    // Only the 1.8 V stay on, because the backlight's bus needs them.
    for line in [24, 29, 20] {
        gpio_out(GPIO1, line, false);
    }
    // Their clocks cost 45 mA. Nothing may touch the LCDIF until they are on again.
    gate_off(63);
    gate_off(93);
    println!("display: off{}", if done.is_err() { ", but the panel did not answer" } else { "" });
}

/// In sleep nothing needs much of the memory, and its speed costs power.
fn slow_down(slow: &mut bool) {
    if let Some((speed, number)) = memory::slow(firmware_call).filter(|_| !*slow) {
        println!("display: memory slows down to {speed} million transfers per second");
        *slow = memory::change(firmware_call, number);
    }
}

/// From the GUI: 1 for a picture, 0 for none, and in sleep 2 before a real suspend, 3 if the sleep goes on after it.
fn called((mode, slow): &mut State, [on, ..]: [usize; 3]) -> usize {
    if on == 1 {
        processor(true);
        gate_on(63);
        gate_on(93);
        if core::mem::take(slow) {
            println!("display: memory at full speed{}", if memory::change(firmware_call, 0) { "" } else { ": refused" });
        }
        bring_up(mode, 3, 9);
        println!("display: on");
    } else if on == 2 {
        // The firmware brings the memory back at full speed, so it has to leave with that.
        if core::mem::take(slow) && !memory::change(firmware_call, 0) {
            println!("display: the memory stays slow");
        }
    } else if on == 3 {
        slow_down(slow);
    } else {
        sleep(mode);
        processor(false);
        slow_down(slow);
    }
    0
}

/// No program uses the USB hub inside the phone, the GPS chip, and the graphics and video parts: no power for them,
/// as in Linux. The clock program then switches off the supplies of the last two.
fn switch_off_unused() {
    pin(0x060, 0x2c8, 0, 0x83);
    gpio_out(GPIO1, 14, false); // USB hub
    pin(0x124, 0x38c, 5, 0x83);
    gpio_out(GPIO3, 12, false); // GPS
    for part in [GPU, VPU] {
        if power_domain(part, false).is_err() {
            println!("display: part {part} can not be switched off");
        }
    }
}

/// The panel, and whether the memory is slow.
type State = (&'static Mode, bool);

/// For USB debugging: the clocks that are on, most of them since the first stage. There are 191.
fn print_clocks() {
    let mut words = [0u32; 6];
    for i in 0..191 {
        words[i / 32] |= ((CCM.read(0x4000 + 16 * i) & 3 != 0) as u32) << (i % 32);
    }
    println!("display: clocks {words:08x?}");
}

fn init() -> State {
    for gate in [11, 13, 15] {
        gate_on(gate); // GPIO1, GPIO3, GPIO5
    }
    clock_root(0xae00, 0, 1, 1); // I2C3: 25 MHz
    gate_on(25);
    led_red(true);
    led_green(false);
    led_blue(false);
    println!("display: starting");
    if cfg!(feature = "emulated") {
        // Standard call "is this CPU on?", to test that arguments and answers get through.
        let state = |cpu, level| firmware_call([0xc400_0004, cpu, level, 0]);
        println!("display: firmware says {} {} {}", state(0, 0), state(1, 0), state(1, 1));
    }

    let mode = panel_mode();
    bring_up(mode, 1, 10);
    led_green(true);
    println!("display: on");
    print_clocks();
    switch_off_unused();
    (mode, false)
}

pd!(init, |_, _| {}, called);
