//! Sleep, the lock screen that a finger pushes up, and the passcode. The passcode keeps
//! curious people out. It is no encryption: who opens the phone can read the storage.

use crate::text::Text;
use crate::{paint, Gui, Screen, Subject, CLOCK, DISPLAY, DOCUMENTS, MODEM, POWER_MENU, TOUCH, WIFI};
use core::mem::take;
use l5os::battery::{self, Battery};
use l5os::gfx::{copy, draw_on, fill, show, HEIGHT, SCREEN};
use l5os::rt::{call, notify, now_us, SUSPEND};
use l5os::store::Name;
use l5os::{modem, println, store, wifi};

// Pictures beside the screen, see `draw_on`.
const VISIBLE: usize = 0;
const APP: usize = 1; // what was open; a drawing that is not saved exists only there
const LOCK: usize = 2;
const PAD: usize = 3;

pub const DIGITS: usize = 4;
/// The answer of button.rs if the modem has ended the suspend.
const MODEM_WAKES: isize = 2;
const TRIES: u32 = 5; // then wait
const WAIT: u64 = 30_000_000; // microseconds

/// After so many suspends in a row that did not wake, the phone stays with its normal sleep.
pub const FAILURES: u8 = 3;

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
    waited: u32,   // seconds of sleep without a cable
    refused: bool, // the firmware does not suspend
    resumed: bool, // since the last second
    trials: u32,   // that are left, of `asked`; `woken` came back
    asked: u32,
    woken: u32,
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
        waited: 0,
        refused: false,
        resumed: false,
        trials: 0,
        asked: 0,
        woken: 0,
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
        self.hide_call(); // it comes back when the screen is on
        if take(&mut self.lock.asleep) {
            battery::shared().set_asleep(false);
            (self.lock.waited, self.lock.resumed, self.lock.trials) = (0, false, 0);
            println!("gui: awake");
            self.show_lock();
            call(DISPLAY, [1, 0, 0]);
            call(TOUCH, [self.settings.brightness as usize, 0, 0]);
            self.switch_drivers();
            if modem::shared().call() != modem::Call::None {
                self.show_call();
            }
        } else {
            self.lock.asleep = true;
            self.stop_gps();
            self.close_camera();
            call(TOUCH, [0; 3]);
            self.show_lock();
            fill(SCREEN, 0);
            call(DISPLAY, [0; 3]);
            battery::shared().set_asleep(true);
            println!("gui: asleep");
            store::save_log();
        }
    }

    /// The computer asks for a real suspend: sleep now, and try it again if it did not work before. With `trials`, suspend so
    /// many times for some seconds, also with a cable.
    pub fn ask_suspend(&mut self, trials: u32) {
        if !self.lock.asleep {
            self.power_button();
        }
        (self.lock.refused, self.settings.failed) = (false, 0);
        (self.lock.trials, self.lock.asked, self.lock.woken) = (trials, trials, 0);
    }

    /// Once a second in sleep: after a while without a cable the phone really suspends. With one, the power program has to
    /// watch the charging.
    pub fn wait_to_suspend(&mut self) {
        const WAIT: u32 = 30;
        if take(&mut self.lock.resumed) {
            call(DISPLAY, [3, 0, 0]);
        }
        if modem::shared().call() != modem::Call::None {
            self.lock.waited = 0;
            return;
        }
        let trial = self.lock.trials > 0;
        let battery = battery::shared().get().filter(|b| trial || !b.plugged());
        let Some(battery) = battery.filter(|_| !self.lock.refused && self.settings.failed < FAILURES) else {
            self.lock.waited = 0;
            return self.switch_drivers();
        };
        self.lock.waited += 1;
        if self.lock.waited < if trial { 3 } else { WAIT } {
            return;
        }
        // Wi-Fi leaves its network first. It comes back with a cable or when the phone wakes.
        if wifi::shared().state() != wifi::State::Off {
            if wifi::shared().wanted() {
                wifi::shared().set_wanted(false);
                notify(WIFI);
            }
            return;
        }
        // The modem goes on by itself, and USB gets no power.
        if !matches!(modem::shared().state(), modem::State::Off | modem::State::SwitchedOff | modem::State::Quiet) {
            if modem::shared().set_wish(modem::Wish::Quiet) {
                notify(MODEM);
            }
            return;
        }
        // After "not now" the power program has to look for a cable first, which it does every ten seconds.
        self.lock.waited = if self.suspend(battery) || trial { 0 } else { WAIT - 15 };
    }

    /// False if it was not the time for it.
    fn suspend(&mut self, battery: Battery) -> bool {
        const ALARM: usize = 4;
        if self.lock.trials > 0 && call(CLOCK, [ALARM, 5, 0]) != Some(1) {
            println!("gui: no trial, because the clock chip has no alarm");
            self.lock.trials = 0;
            return false;
        }
        call(DISPLAY, [2, 0, 0]);
        // If it does not wake, only what is in the storage stays.
        let copy = self.keep_unsaved();
        self.settings.failed += 1;
        self.write_settings();
        let start = self.time();
        println!("gui: suspends at {start:?}, battery {} %, {} mAh", battery.percent, battery.left);
        store::save_log();
        let answer = call(POWER_MENU, [0, SUSPEND, 0]).unwrap_or(!0) as isize;
        let seconds = start.zip(self.time()).map_or(0, |(start, end)| end.saturating_sub(start));
        battery::shared().add_suspended(seconds as u32);
        match answer {
            0 => println!("gui: awake after {seconds} s of suspend"),
            // The modem has a call or a message. There is time to look, until the next suspend.
            MODEM_WAKES => {
                println!("gui: awake after {seconds} s of suspend, because of the modem");
                modem::shared().set_wish(self.modem_wish());
                notify(MODEM);
            }
            1 => {}
            _ => println!("gui: the firmware does not suspend: {answer}"),
        }
        self.settings.failed = 0;
        self.write_settings();
        if copy != Name::NONE {
            store::delete(copy.as_str());
        }
        (self.lock.refused, self.lock.resumed) = (!matches!(answer, 0 | 1 | MODEM_WAKES), true);
        if self.lock.trials > 0 {
            call(CLOCK, [ALARM, 0, 0]);
            self.lock.trials -= 1;
            self.lock.woken += (answer == 0) as u32;
            println!("gui: trial {} of {}, {} woke", self.lock.asked - self.lock.trials, self.lock.asked, self.lock.woken);
        }
        answer != 1
    }

    /// A copy of the text or drawing that is open, as a file of its own.
    fn keep_unsaved(&self) -> Name {
        let name;
        if let (Some(form), Subject::Note | Subject::Item) = (&self.lock.form, self.subject) {
            name = self.free_name("Unsaved note");
            let text = Text::new(format_args!("{} {}", form.text(0), form.text(1)));
            let text = if self.subject == Subject::Note { form.text(0) } else { text.as_str() };
            store::buffer()[..text.len()].copy_from_slice(text.as_bytes());
            store::save(name.as_str(), DOCUMENTS, text.len());
        } else if self.drawn {
            name = self.free_name("Unsaved drawing");
            draw_on(APP);
            paint::save_drawing(name.as_str());
            draw_on(VISIBLE);
        } else {
            name = Name::NONE;
        }
        name
    }

    /// Lock, or draw the lock screen again.
    pub fn show_lock(&mut self) {
        (self.pressed, self.pen, self.sliding, self.sure) = (None, None, false, false);
        self.lifted = None;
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
        if self.screen == Screen::Camera {
            self.open_camera();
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
