//! Sleep, the lock screen that a finger pushes up, and the passcode. The passcode keeps
//! curious people out. It is no encryption: who opens the phone can read the storage.

use crate::{Gui, Screen, DISPLAY, TOUCH};
use core::mem::take;
use l5os::battery;
use l5os::gfx::{copy, draw_on, fill, show, HEIGHT, SCREEN};
use l5os::rt::{call, now_us};
use l5os::{println, store};

// Pictures beside the screen, see `draw_on`.
const VISIBLE: usize = 0;
const APP: usize = 1; // what was open; a drawing that is not saved exists only there
const LOCK: usize = 2;
const PAD: usize = 3;

pub const DIGITS: usize = 4;
const TRIES: u32 = 5; // then wait
const WAIT: u64 = 30_000_000; // microseconds

/// What the passcode is asked for.
#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Unlock,
    TurnOff,
    Change,
    New,
    Again,
}

pub struct Lock {
    asleep: bool,
    app: Screen, // what is behind
    form: Option<crate::keyboard::Form>,
    finger: Option<(i32, u64)>, // where and when it touched the lock screen
    up: i32,    // how far it has pushed
    shown: i32, // and how much of that is visible
    pub step: Step,
    code: [u8; DIGITS],
    pub digits: usize, // entered so far
    first: [u8; DIGITS], // the new passcode, to compare
    wrong: u32,
    wait: u64, // no tries before this time
}

impl Lock {
    pub const NEW: Lock = Lock {
        asleep: false,
        app: Screen::Home,
        form: None,
        finger: None,
        up: 0,
        shown: 0,
        step: Step::Unlock,
        code: [0; DIGITS],
        digits: 0,
        first: [0; DIGITS],
        wrong: 0,
        wait: 0,
    };

    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    pub fn is_held(&self) -> bool {
        self.finger.is_some()
    }
}

/// Push picture `over` up or let it fall, fast at first. `under` is behind it.
fn slide(over: usize, under: usize, mut up: i32, end: i32) {
    while up != end {
        let next = now_us() + 16_000;
        up += (end - up) / 3 + (end - up).signum();
        show(over, under, up);
        while now_us() < next {}
    }
}

impl Gui {
    pub fn is_locked(&self) -> bool {
        self.screen == Screen::Locked || self.screen == Screen::Code && self.lock.step == Step::Unlock
    }

    /// The power button.
    pub fn power_button(&mut self) {
        if take(&mut self.lock.asleep) {
            battery::shared().set_asleep(false);
            println!("gui: awake");
            self.show_lock();
            call(DISPLAY, [1, 0, 0]);
            call(TOUCH, [self.settings.brightness as usize, 0, 0]);
        } else {
            self.lock.asleep = true;
            call(TOUCH, [0; 3]);
            self.show_lock();
            fill(SCREEN, 0);
            call(DISPLAY, [0; 3]);
            battery::shared().set_asleep(true);
            println!("gui: asleep");
            store::save_log();
        }
    }

    /// Lock, or draw the lock screen again.
    pub fn show_lock(&mut self) {
        (self.pressed, self.pen, self.sliding, self.sure) = (None, None, false, false);
        (self.lock.finger, self.lock.up, self.lock.shown, self.lock.digits) = (None, 0, 0, 0);
        if !self.is_locked() {
            if self.screen == Screen::Code {
                self.screen = Screen::Passcode; // half a new passcode is none
            }
            self.save_settings();
            copy(VISIBLE, APP);
            (self.lock.app, self.lock.form) = (self.screen, self.form.take());
        }
        self.message = "";
        self.now = self.time();
        if self.settings.passcode.is_some() {
            (self.screen, self.lock.step) = (Screen::Code, Step::Unlock);
            draw_on(PAD);
            self.draw_all();
        } else {
            self.draw_app();
        }
        self.screen = Screen::Locked;
        draw_on(LOCK);
        self.draw_all();
        draw_on(VISIBLE);
        copy(LOCK, VISIBLE);
    }

    /// Draw the app that is behind the lock screen, as it is now.
    fn draw_app(&mut self) {
        let screen = core::mem::replace(&mut self.screen, self.lock.app);
        self.form = self.lock.form.take();
        draw_on(APP);
        self.draw_all();
        draw_on(VISIBLE);
        self.lock.form = self.form.take();
        self.screen = screen;
    }

    fn unlock(&mut self) {
        (self.screen, self.form) = (self.lock.app, self.lock.form.take());
        // These may have changed since they were drawn.
        if matches!(self.screen, Screen::Wifi | Screen::Network | Screen::Usb) {
            self.draw_all();
        }
    }

    /// Something else comes over the lock screen while a finger pushes it.
    pub fn drop_lock(&mut self) {
        if self.lock.finger.take().is_some() {
            self.show_lock();
        }
    }

    /// A finger comes down on the lock screen. It starts in the lower half.
    pub fn hold(&mut self, y: i32) {
        if y >= HEIGHT / 2 {
            self.lock.finger = Some((y, now_us()));
            self.draw_handle(true);
        }
    }

    pub fn push(&mut self, y: i32) {
        if let Some((start, _)) = self.lock.finger {
            self.lock.up = (start - y).clamp(0, HEIGHT);
        }
    }

    /// Follow the finger, once for all its movements so far.
    pub fn follow(&mut self) {
        if self.lock.finger.is_some() && self.lock.up != self.lock.shown {
            self.lock.shown = self.lock.up;
            show(LOCK, self.under(), self.lock.up);
        }
    }

    fn under(&self) -> usize {
        if self.settings.passcode.is_some() { PAD } else { APP }
    }

    /// The finger is lifted: far enough, or fast, opens.
    pub fn let_go(&mut self) {
        let Some((_, start)) = self.lock.finger.take() else { return };
        let up = take(&mut self.lock.up);
        self.lock.shown = 0;
        let open = up > HEIGHT / 4 || up > 80 && now_us() - start < 300_000;
        slide(LOCK, self.under(), up, if open { HEIGHT } else { 0 });
        if !open {
            self.draw_handle(false);
        } else if self.settings.passcode.is_some() {
            self.screen = Screen::Code;
        } else {
            self.unlock();
        }
    }

    fn draw_handle(&self, held: bool) {
        for picture in [LOCK, VISIBLE] {
            draw_on(picture);
            self.show_handle(held);
        }
    }

    /// Ask for a passcode in the settings.
    pub fn ask(&mut self, step: Step) {
        (self.lock.step, self.lock.digits) = (step, 0);
        self.screen = Screen::Code;
        self.draw_all();
    }

    pub fn digit(&mut self, digit: u8) {
        if now_us() < self.lock.wait {
            return;
        }
        self.lock.code[self.lock.digits] = digit;
        self.lock.digits += 1;
        self.draw_code();
        if self.lock.digits < DIGITS {
            return;
        }
        self.lock.digits = 0;
        let code = self.lock.code;
        let step = self.lock.step;
        if matches!(step, Step::Unlock | Step::TurnOff | Step::Change) {
            if self.settings.passcode != Some(code) {
                self.lock.wrong += 1;
                self.message = "Wrong passcode";
                if self.lock.wrong % TRIES == 0 {
                    self.lock.wait = now_us() + WAIT;
                    self.message = "Wrong. Wait 30 seconds";
                }
                return self.draw_code();
            }
            self.lock.wrong = 0;
        }
        match step {
            Step::Unlock => {
                copy(VISIBLE, PAD);
                self.draw_app();
                slide(PAD, APP, 0, HEIGHT);
                self.unlock();
            }
            Step::Change => self.ask(Step::New),
            Step::New => {
                self.lock.first = code;
                self.ask(Step::Again);
            }
            Step::Again if code != self.lock.first => {
                self.message = "That was not the same";
                self.ask(Step::New);
            }
            Step::Again | Step::TurnOff => {
                self.settings.passcode = (step == Step::Again).then_some(code);
                self.unsaved = true;
                self.open(Screen::Passcode);
            }
        }
    }

    pub fn erase_digit(&mut self) {
        self.lock.digits = self.lock.digits.saturating_sub(1);
        self.draw_code();
    }

    /// Once a second: the wait may be over.
    pub fn wait_over(&mut self) {
        if self.lock.wait != 0 && now_us() >= self.lock.wait {
            self.lock.wait = 0;
            self.message = "";
            self.draw_code();
        }
    }
}
