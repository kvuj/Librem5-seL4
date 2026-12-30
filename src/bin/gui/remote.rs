//! USB debugging: what the computer may ask the GUI. Everything else it does with touches.

use crate::keyboard::Key;
use crate::{Action, Gui, Screen};
use core::fmt::Write;
use l5os::control::Answer;
use l5os::rt::RESTART;
use l5os::{battery, modem, rt, wifi};

impl Gui {
    pub fn command(&mut self, id: u32, what: &str) {
        let mut answer = Answer::to(id);
        let (verb, rest) = what.split_once(' ').unwrap_or((what, ""));
        let good = match (verb, rest) {
            ("state", _) => {
                self.describe(&mut answer);
                true
            }
            ("button", "short") => {
                self.close_menu();
                self.power_button();
                true
            }
            ("button", "long") => {
                self.open_menu();
                true
            }
            ("type", text) if !self.lock.is_asleep() && !self.is_covered() => {
                text.bytes().all(|letter| self.type_letter(letter))
            }
            ("suspend", trials) => {
                self.close_menu();
                self.ask_suspend(trials.parse().unwrap_or(0));
                true
            }
            ("restart", _) => {
                answer.done(true);
                return self.switch_off(RESTART); // this saves what is not saved
            }
            _ => false,
        };
        answer.done(good);
    }

    /// As if its key was tapped. `|` is the enter key, and `~` deletes.
    fn type_letter(&mut self, letter: u8) -> bool {
        let key = match letter {
            b'|' => Key::Enter,
            b'~' => Key::Delete,
            letter => Key::Char(letter),
        };
        let action = match self.screen {
            Screen::Edit if self.form.is_some() => Action::Key(key),
            Screen::Code if letter.is_ascii_digit() => Action::Digit(letter - b'0'),
            Screen::Phone if letter.is_ascii_digit() => Action::Dial(letter),
            _ => return false,
        };
        self.act(action);
        true
    }

    /// The state, one thing in each line, and then every button that can be tapped: its middle and its name.
    /// Files, contacts and networks have a place, but no name.
    fn describe(&self, to: &mut Answer) {
        let _ = writeln!(to, "up {} s", rt::now_us() / 1_000_000);
        let _ = writeln!(to, "screen {:?}{}", self.screen, if self.menu { " under the menu" } else if self.phone.shown { " under a call" } else { "" });
        let _ = writeln!(to, "asleep {}", self.lock.is_asleep());
        let _ = writeln!(to, "locked {}", self.is_locked());
        let (percent, plugged) = battery::shared().get().map_or((0, false), |b| (b.percent, b.plugged()));
        let _ = writeln!(to, "battery {percent} %, cable {plugged}");
        let _ = writeln!(to, "wifi {:?}", wifi::shared().link().0);
        let _ = writeln!(to, "modem {:?}, call {:?}", modem::shared().state(), modem::shared().call());
        if !self.message.is_empty() {
            let _ = writeln!(to, "message {}", self.message);
        }
        if self.lock.is_asleep() {
            return;
        }
        self.buttons(&mut |rect, label, action| {
            let private = matches!(action, Action::Item(_) | Action::Note(_) | Action::File(_) | Action::Join(_) | Action::Place(_));
            if !matches!(action, Action::Key(_)) {
                let _ = writeln!(to, "button {} {} {}", rect.x + rect.w / 2, rect.y + rect.h / 2, if private { "" } else { label });
            }
        });
    }
}
