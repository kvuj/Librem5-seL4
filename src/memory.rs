//! The speed of the phone's memory. Only the firmware can change it, because the memory stands still
//! meanwhile. Sources: imx8m-ddrc.c in Linux, dram.c in the phone's TF-A.

const SERVICE: usize = 0xc200_0004;
const HOW_MANY: usize = 0x10;
const HOW_FAST: usize = 0x11;
const ONLY_THIS_PROCESSOR: usize = 1; // the others are off

/// In million transfers per second. That is enough for Wi-Fi and USB; there is no picture in sleep.
const ENOUGH: usize = 400;

/// `call` asks the firmware. The lowest speed that is enough, and its number. Number 0 is the full speed.
pub fn slow(call: impl Fn([usize; 4]) -> usize) -> Option<(usize, usize)> {
    let count = call([SERVICE, HOW_MANY, 0, 0]);
    // A firmware that does not know this answers with a huge number.
    let speeds = (1..if count <= 4 { count } else { 0 }).map(|number| (call([SERVICE, HOW_FAST, number, 0]), number));
    speeds.filter(|&(speed, _)| (ENOUGH..call([SERVICE, HOW_FAST, 0, 0])).contains(&speed)).min()
}

/// Change to the speed with this number. It must not be the current one.
pub fn change(call: impl Fn([usize; 4]) -> usize, number: usize) -> bool {
    call([SERVICE, number, ONLY_THIS_PROCESSOR, 0]) == 0
}
