//! Calls and messages. A call is a picture over everything else, also over the lock screen, and it wakes the phone.
//! Messages are in one file, the oldest first. What the modem does is in src/modem.rs.

use crate::keyboard::Field;
use crate::text::Text;
use crate::{Action, Gui, Screen, Subject, CONTACTS, MENU, MESSAGES, MODEM};
use core::mem::{replace, take};
use l5os::date::Date;
use l5os::gfx::{copy, fill, text, text_centered, Rect, SCREEN, WIDTH};
use l5os::modem::{shared, Ask, Call, Sent, State, Wish, TEXT};
use l5os::theme::theme;
use l5os::{println, rt};

pub struct Phone {
    pub shown: bool, // the call is over everything else
    call: Call,
    start: Option<usize>, // since when we talk
    declined: bool,
    woken: bool,       // the call has woken the phone
    pub missed: u32,   // calls, since the last look
    pub unread: u32,   // messages, too
    sending: Option<Text>, // as it is in the file
}

impl Phone {
    pub const NEW: Phone = Phone { shown: false, call: Call::None, start: None, declined: false, woken: false, missed: 0, unread: 0, sending: None };
}

/// A phone number without spaces and the like.
fn digits(s: &str) -> impl DoubleEndedIterator<Item = u8> + Clone + '_ {
    s.bytes().filter(|c| c.is_ascii_digit())
}

/// The same phone: at home a number begins with 0, and from abroad with the country.
fn is_same(a: &str, b: &str) -> bool {
    const END: usize = 9;
    let (long, equal) = (digits(a).count() >= END && digits(b).count() >= END, digits(a).eq(digits(b)));
    equal && digits(a).next().is_some() || long && digits(a).rev().take(END).eq(digits(b).rev().take(END))
}

/// A message in the file: its time, `<` for one that arrived, `>` for ours and `x` for one that was not sent, and the
/// number. The text follows in the next lines.
pub struct Message<'a> {
    pub time: &'a str,
    pub kind: u8,
    pub number: &'a str,
    pub text: &'a str,
}

impl Message<'_> {
    pub fn new(item: &Text) -> Message<'_> {
        let (head, text) = item.as_str().split_once('\n').unwrap_or((item.as_str(), ""));
        let kind = head.as_bytes().get(17).copied().unwrap_or(b'<');
        Message { time: head.get(..16).unwrap_or(""), kind, number: head.get(19..).unwrap_or(""), text }
    }
}

impl Gui {
    /// The name of a contact, or the number again.
    pub fn who<'a>(&'a self, number: &'a str) -> &'a str {
        let contact = self.lists[CONTACTS].items().iter().find(|contact| is_same(contact.line(1), number));
        contact.map(|contact| contact.line(0)).filter(|name| !name.is_empty()).unwrap_or(number)
    }

    /// The state of the modem in some words.
    pub fn network_words(&self) -> Text {
        let words = match shared().state() {
            State::Off => "Off, see Settings",
            State::SwitchedOff => "Off by its switch",
            State::Starting | State::Quiet => "Starting",
            State::NoSim => "No SIM card",
            State::Pin => "The SIM card has a PIN",
            State::Blocked => "The SIM card wants a PUK",
            State::Searching => "No network yet",
            State::Ready => return Text::new(format_args!("{}, signal {} of 4", shared().operator().as_str(), shared().bars())),
        };
        Text::new(format_args!("{words}"))
    }

    /// What was typed is the card's number. Those have at least four digits, so emergency numbers can still be called.
    pub fn is_pin(&self) -> bool {
        shared().state() == State::Pin && self.number.as_str().len() >= 4
    }

    fn ask_modem(&mut self, ask: Ask, number: &str, text: &str) -> bool {
        let taken = shared().ask(ask, number, text);
        rt::notify(MODEM);
        taken
    }

    /// The large button of the phone app.
    pub fn call_or_unlock(&mut self) {
        let number = self.number;
        if self.is_pin() {
            self.number = Text::EMPTY;
            self.ask_modem(Ask::Pin, number.as_str(), "");
            self.message = "Trying";
            return self.draw_all();
        }
        self.call(number.as_str());
    }

    pub fn call(&mut self, number: &str) {
        if l5os::sms::dialed(number).is_empty() {
            return;
        }
        let possible = !matches!(shared().state(), State::Off | State::SwitchedOff | State::Starting | State::Quiet);
        if !possible || !self.ask_modem(Ask::Dial, number, "") {
            self.message = "Not possible: see below";
            self.number = Text::new(format_args!("{number}"));
            self.open(Screen::Phone);
            self.message = "";
        }
    }

    pub fn answer(&mut self) {
        self.ask_modem(Ask::Answer, "", "");
    }

    pub fn hang_up(&mut self) {
        self.phone.declined = true;
        if !self.ask_modem(Ask::HangUp, "", "") {
            self.phone.declined = false; // tap again
        }
    }

    pub fn tone(&mut self, digit: u8) {
        self.ask_modem(Ask::Tone, core::str::from_utf8(&[digit]).unwrap_or(""), "");
    }

    /// The loudspeaker, or the one at the ear.
    pub fn speaker(&mut self, on: bool) {
        shared().set_speaker(on);
        rt::notify(MODEM);
        if self.phone.shown {
            self.draw_call();
        }
    }

    /// The modem program has news.
    pub fn phone_news(&mut self) {
        self.take_message();
        match shared().sent() {
            Sent::Done => self.phone.sending = None,
            Sent::Failed => self.not_sent(),
            _ => {}
        }
        let call = shared().call();
        let before = replace(&mut self.phone.call, call);
        if call == Call::Active && before != call {
            self.phone.start = self.time();
        }
        if call == Call::Incoming && before == Call::None {
            self.phone.declined = false;
            if self.lock.is_asleep() {
                self.phone.woken = true;
                self.power_button();
            }
        }
        if call == Call::None {
            let missed = before == Call::Incoming && !self.phone.declined;
            self.phone.missed += missed as u32;
            self.hide_call();
            // Nobody was there: sleep again.
            if take(&mut self.phone.woken) && before == Call::Incoming && self.is_locked() && !self.lock.is_asleep() {
                self.power_button();
            }
            if missed && self.screen == Screen::Locked && !self.lock.is_asleep() {
                self.show_lock();
            }
        } else if !self.lock.is_asleep() {
            self.show_call();
        }
        let shown = matches!(self.screen, Screen::Phone | Screen::Modem) || self.screen == Screen::List(MESSAGES);
        if shown && !self.is_covered() && !self.lock.is_asleep() {
            self.draw_again();
        }
    }

    pub fn show_call(&mut self) {
        if !replace(&mut self.phone.shown, true) {
            self.close_menu();
            (self.pressed, self.pen, self.sliding) = (None, None, false);
            self.drop_tile();
            shared().set_speaker(false);
            self.drop_lock();
            copy(0, MENU);
        }
        self.draw_call();
    }

    pub fn hide_call(&mut self) {
        if take(&mut self.phone.shown) {
            self.pressed = None;
            copy(MENU, 0);
        }
    }

    pub fn call_buttons(&self, f: &mut dyn FnMut(Rect, &str, Action)) {
        match self.phone.call {
            Call::Incoming => {
                f(Rect::new(40, 1100, 310, 200), "Decline", Action::HangUp);
                f(Rect::new(370, 1100, 310, 200), "Answer", Action::Answer);
            }
            call => {
                if call == Call::Active {
                    for (i, c) in "123456789*0#".char_indices() {
                        let rect = Rect::new(40 + i as i32 % 3 * 220, 520 + i as i32 / 3 * 150, 200, 130);
                        f(rect, c.encode_utf8(&mut [0; 4]), Action::Tone(c as u8));
                    }
                }
                f(Rect::new(40, 1190, 210, 170), if shared().speaker() { "Ear" } else { "Loud" }, Action::Speaker);
                f(Rect::new(270, 1190, 410, 170), "Hang up", Action::HangUp);
            }
        }
    }

    fn draw_call(&self) {
        fill(SCREEN, theme().bg);
        let caller = shared().caller();
        let number = if caller.is_empty() { "Unknown number" } else { caller.as_str() };
        let name = self.who(number);
        text_centered(Rect::new(0, 170, WIDTH, 80), if name.len() > 14 { 5 } else { 8 }, theme().fg, name.get(..22).unwrap_or(name));
        if name != number {
            text_centered(Rect::new(0, 270, WIDTH, 60), 5, theme().dim, number);
        }
        self.draw_buttons();
        self.draw_call_time();
    }

    pub fn draw_call_time(&self) {
        let area = Rect::new(0, 380, WIDTH, 70);
        fill(area, theme().bg);
        let words = match self.phone.call {
            Call::None => Text::EMPTY,
            Call::Dialing => Text::new(format_args!("Calling")),
            Call::Ringing => Text::new(format_args!("It rings there")),
            Call::Incoming => Text::new(format_args!("Calls you")),
            Call::Active => {
                let seconds = self.time().zip(self.phone.start).map_or(0, |(now, start)| now.saturating_sub(start));
                Text::new(format_args!("{:02}:{:02}", seconds / 60, seconds % 60))
            }
        };
        text_centered(area, 6, theme().dim, words.as_str());
    }

    pub fn draw_number(&self) {
        let area = Rect::new(0, 140, WIDTH, 130);
        fill(area, theme().bg);
        if self.is_pin() {
            let stars = "**************";
            return text_centered(area, 8, theme().fg, &stars[..self.number.as_str().len().min(stars.len())]);
        }
        text_centered(area, 8, theme().fg, self.number.as_str());
    }

    /// What happened while nobody looked, for the lock screen.
    pub fn draw_missed(&self) {
        let plural = |n: u32| if n == 1 { "" } else { "s" };
        let Phone { missed, unread, .. } = self.phone;
        if missed > 0 {
            text_centered(Rect::new(0, 760, WIDTH, 50), 5, theme().warning, Text::new(format_args!("{missed} missed call{}", plural(missed))).as_str());
        }
        if unread > 0 {
            text_centered(Rect::new(0, 830, WIDTH, 50), 5, theme().warning, Text::new(format_args!("{unread} new message{}", plural(unread))).as_str());
        }
    }

    /// Now in the form of the file.
    fn stamp(&self) -> Text {
        let now = self.time().unwrap_or(0);
        let day = Date::from_days((now / crate::DAY) as i32);
        Text::new(format_args!("{:04}-{:02}-{:02} {:02}:{:02}", day.year, day.month, day.day, now / 3600 % 24, now / 60 % 60))
    }

    /// Put a message into the file. With 100 of them the oldest one goes.
    fn keep(&mut self, message: Text) -> bool {
        let mut list = self.lists[MESSAGES];
        if list.is_full() {
            list.remove(0);
        }
        list.put(None, message);
        list.sort();
        let saved = list.save();
        if saved {
            self.lists[MESSAGES] = list;
        }
        saved
    }

    /// The modem keeps a message until we have saved it.
    pub fn take_message(&mut self) {
        let Some((from, time, body)) = shared().arrived() else { return };
        let message = Text::new(format_args!("{} < {}\n{}", time.as_str(), from.as_str(), body.as_str()));
        if !self.keep(message) {
            return;
        }
        shared().saved();
        rt::notify(MODEM);
        println!("gui: a message is saved");
        self.phone.unread += 1;
        if self.screen == Screen::Locked && !self.lock.is_asleep() && !self.is_covered() && !self.lock.is_held() {
            self.show_lock();
        }
    }

    /// Write to somebody, or answer.
    pub fn write_message(&mut self, to: &str, text: &str, back: Screen) {
        let fields = [Field::new("To", 1, 23, to).digits(), Field::new("Message", 8, TEXT - 20, text)];
        self.edit(Subject::Message, back, fields);
        if let Some(form) = self.form.as_mut().filter(|_| !to.is_empty()) {
            form.focus(1);
            self.draw_all();
        }
    }

    /// The form is complete. If it can not be sent now, it stays open.
    pub fn send_message(&mut self) {
        let Some(form) = &self.form else { return };
        let (to, words) = (Text::new(format_args!("{}", form.text(0).trim())), Text::new(format_args!("{}", form.text(1).trim_end())));
        self.message = if l5os::sms::dialed(to.as_str()).is_empty() {
            "To whom?"
        } else if words.is_blank() {
            "There is no text"
        } else if shared().state() != State::Ready {
            "No network now"
        } else if self.phone.sending.is_some() {
            "Still sending the last one"
        } else {
            ""
        };
        if !self.message.is_empty() {
            return self.draw_all();
        }
        let message = Text::new(format_args!("{} > {}\n{}", self.stamp().as_str(), to.as_str(), words.as_str()));
        if self.keep(message) && self.ask_modem(Ask::Send, to.as_str(), words.as_str()) {
            self.phone.sending = Some(message);
            self.open(Screen::List(MESSAGES));
        } else {
            self.message = "Not sent";
            self.draw_all();
        }
    }

    fn not_sent(&mut self) {
        let Some(message) = self.phone.sending.take() else { return };
        let mut list = self.lists[MESSAGES];
        if let Some(i) = list.items().iter().position(|item| *item == message) {
            let Message { time, number, text, .. } = Message::new(&message);
            list.put(Some(i), Text::new(format_args!("{time} x {number}\n{text}")));
            list.sort();
            if list.save() {
                self.lists[MESSAGES] = list;
            }
        }
        if self.screen == Screen::List(MESSAGES) {
            self.message = "A message was not sent";
        }
    }

    pub fn draw_message(&self) {
        let Some(item) = self.item.and_then(|i| self.lists[MESSAGES].items().get(i)) else { return };
        let message = Message::new(item);
        let what = match message.kind { b'<' => "From", b'x' => "Not sent to", _ => "To" };
        text(40, 140, 4, theme().dim, Text::new(format_args!("{what} {}", message.number)).as_str());
        text(40, 185, 4, theme().dim, message.time);
        // Lines of as many letters as fit, broken at spaces.
        const LINE: usize = 26;
        let mut y = 260;
        for mut line in message.text.split('\n') {
            loop {
                let end = match line.get(..=LINE) {
                    Some(start) => start.rfind(' ').filter(|&end| end > 0).unwrap_or(LINE),
                    None => line.len(),
                };
                if y < 1120 {
                    text(40, y, 4, theme().fg, &line[..end]);
                }
                y += 42;
                line = line[end..].trim_start();
                if line.is_empty() {
                    break;
                }
            }
        }
    }

    pub fn draw_modem(&self) {
        let words = self.network_words();
        text(40, 310, 4, theme().fg, words.as_str().trim_end_matches(", see Settings"));
        let lines = ["Calls and messages. The", "modem needs power also in", "sleep: only so can a call", "wake the phone."];
        for (i, line) in lines.iter().enumerate() {
            text(40, 420 + i as i32 * 45, 4, theme().dim, line);
        }
    }

    pub fn modem_wish(&self) -> Wish {
        if self.settings.modem { Wish::On } else { Wish::Off }
    }
}
