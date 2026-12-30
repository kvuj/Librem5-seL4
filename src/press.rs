//! Which interrupts of the power button are presses, and which of those are long. Its contact may bounce, and then the
//! button may be set again just after it was cleared.

#[derive(Default)]
pub struct Presses {
    pub last: u64, // the time of the last interrupt, in microseconds
    /// Interrupts since the last press that were none, for USB debugging.
    pub ignored: u32,
    /// It could not be cleared, so the interrupt stays off until `tick`.
    pub stuck: bool,
    held: bool, // since a long press
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Press {
    None,
    Short,
    Long,
}

const LONG: u64 = 1_000_000;
const BOUNCE: u64 = 20_000;

impl Presses {
    /// Is this interrupt a press? This waits until the button is up again, or a second has passed.
    /// `cleared`: the button could be cleared. `is_down`: is it pressed at this moment?
    pub fn interrupt(&mut self, now: impl Fn() -> u64, cleared: bool, is_down: impl Fn() -> bool) -> Press {
        self.stuck = !cleared;
        let start = now();
        let mut press = if start - self.last > 300_000 { Press::Short } else { Press::None };
        let mut down = start; // the last time it was down
        while press == Press::Short && now() - down < BOUNCE {
            if is_down() {
                down = now();
            }
            if down - start >= LONG {
                press = Press::Long;
            }
        }
        // The contact may also bounce when it is let go after a long press.
        if self.held && press == Press::Short && down - start < BOUNCE {
            press = Press::None;
        }
        self.held = press == Press::Long;
        self.ignored = if press == Press::None { self.ignored + 1 } else { 0 };
        self.last = now();
        press
    }

    /// Once a second: true if the interrupt can be switched on again.
    pub fn tick(&mut self, clear: impl FnOnce() -> bool) -> bool {
        let on = self.stuck && clear();
        self.stuck &= !on;
        on
    }
}
