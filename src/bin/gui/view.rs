//! How the screens look: their buttons and what is drawn around them.

use crate::paint::CANVAS;
use crate::text::Text;
use crate::{app_for, owner, Action, Gui, Screen, Subject};
use crate::{BRIGHTEST, DARKEST};
use crate::{APPLICATIONS, CONTACTS, DOCUMENTS, EVENTS, FOLDERS, MESSAGES, PICTURES};
use crate::phone::Message;
use crate::keyboard::Key;
use crate::lock::{Step, DIGITS, FAILURES};
use core::ops::Range;
use l5os::battery::{self, State as Power};
use l5os::charger::Charge;
use l5os::date::{Date, MONTHS, WEEKDAYS};
use l5os::fs::{Part, NAME};
use l5os::parts::{Edit, PARTS};
use l5os::maps;
use crate::map::map_state;
use l5os::gfx::{fill, text, text_centered, text_width, Rect, HEIGHT, SCREEN, WIDTH};
use crate::home::{order, tile};
use l5os::store::{self, Kind};
use l5os::{log, rt};
use l5os::wpa::Security;
use l5os::theme::{theme, THEMES};
use l5os::wifi::{self, letters, Link, Private, Stage, State};

pub const INKS: [u32; 4] = [0xF2F5F8, 0xE4572E, 0x3FB68B, 0xF3C13A];

/// New ones come last: the order that the user has made counts by place.
pub static APPS: [(&str, Screen); 12] = [
    ("Clock", Screen::Clock),
    ("Notes", Screen::Notes),
    ("Phone", Screen::Phone),
    ("Contacts", Screen::List(CONTACTS)),
    ("Calendar", Screen::Calendar),
    ("Files", Screen::Files),
    ("Disk", Screen::Disk),
    ("Draw", Screen::Drawings),
    ("Settings", Screen::Settings),
    ("Maps", Screen::Map),
    ("Camera", Screen::Camera),
    ("Messages", Screen::List(MESSAGES)),
];
/// The part of the brightness slider that takes touches.
pub const SLIDER: Rect = Rect::new(60, 380, 600, 140);

/// The menu of the power button.
const MENU: Rect = Rect::new(140, 470, 440, 500);

/// The start of a text, as far as `n` letters fit.
fn fit(s: &str, n: usize) -> &str {
    s.get(..n).unwrap_or(s)
}

/// The same with a sign that something is missing.
fn cut(s: &str, n: usize) -> Text {
    if s.len() <= n { Text::new(format_args!("{s}")) } else { Text::new(format_args!("{}..", fit(s, n - 2))) }
}

/// A file size for people, at most 6 letters.
fn size(bytes: u64) -> Text {
    match bytes {
        0..1000 => Text::new(format_args!("{bytes} B")),
        1000..1_000_000 => Text::new(format_args!("{} KB", bytes.div_ceil(1000))),
        1_000_000..10_000_000 => Text::new(format_args!("{}.{} MB", bytes / 1_000_000, bytes / 100_000 % 10)),
        10_000_000..10_000_000_000 => Text::new(format_args!("{} MB", bytes / 1_000_000)),
        _ => Text::new(format_args!("{} GB", bytes / 1_000_000_000)),
    }
}

/// The time without seconds, and AM or PM if the user wants that.
fn clock(seconds: usize, half_day: bool) -> (Text, &'static str) {
    let (hour, minute) = (seconds / 3600 % 24, seconds / 60 % 60);
    if half_day {
        let text = Text::new(format_args!("{}:{minute:02}", (hour + 11) % 12 + 1));
        return (text, if hour < 12 { "AM" } else { "PM" });
    }
    (Text::new(format_args!("{hour:02}:{minute:02}")), "")
}

fn network_row(i: usize) -> Rect {
    Rect::new(40, 396 + i as i32 * 86, 640, 78)
}

/// Letters that we can not draw become question marks.
fn network_name(name: &[u8; 32]) -> Text {
    let mut text = Text::EMPTY;
    letters(name).iter().for_each(|&c| text.push(c));
    text
}

/// Servers for names.
const NAMES: [(&str, [u8; 4]); 4] = [("From network", [0; 4]), ("Cloudflare", [1; 4]), ("Quad9", [9; 4]), ("Google", [8; 4])];

const PRIVATE: [(&str, Private); 3] = [("One for each network", Private::Fixed), ("A new one each time", Private::New), ("The phone's own", Private::Own)];

type Visit<'a> = &'a mut dyn FnMut(Rect, &str, Action);

impl Gui {
    /// The user has typed a server for names.
    pub fn has_own_names(&self) -> bool {
        NAMES.iter().all(|(_, names)| *names != self.settings.names)
    }

    /// Is the driver as far as listing networks? While it starts the card again, for another try, the list stays.
    fn listing(&self) -> Option<Stage> {
        let stage = wifi::shared().stage();
        match wifi::shared().state() {
            State::Found(_) if matches!(stage, Stage::Searching | Stage::Ready) => Some(stage),
            State::Searching if self.networks[0].is_some() => Some(Stage::Searching),
            _ => None,
        }
    }

    /// Go through the rows of a screen that is a list, but only call `f` for the ones that are
    /// shown: there may be very many. Returns how many there are.
    fn rows(&self, shown: Range<usize>, f: &mut dyn FnMut(&str, Action)) -> usize {
        let mut count = 0;
        let mut row = |label: &dyn Fn() -> Text, action: Action| {
            if shown.contains(&count) {
                f(label().as_str(), action);
            }
            count += 1;
        };
        let files = |folder| store::files().enumerate().filter(move |(_, file)| file.folder == folder);
        match self.screen {
            Screen::Notes | Screen::Drawings => files(if self.screen == Screen::Notes { DOCUMENTS } else { PICTURES })
                .filter(|(_, file)| app_for(file) == self.screen)
                .for_each(|(i, file)| row(&|| cut(file.name.as_str(), 20), Action::Note(i))),
            // The newest first.
            Screen::List(MESSAGES) => self.lists[MESSAGES].items().iter().enumerate().rev().for_each(|(i, item)| {
                let message = Message::new(item);
                let sign = match message.kind { b'<' => "", b'x' => "! ", _ => "> " };
                row(&|| cut(Text::new(format_args!("{sign}{}: {}", cut(self.who(message.number), 9).as_str(), message.text.split('\n').next().unwrap_or(""))).as_str(), 20), Action::Item(i));
            }),
            Screen::List(list) => {
                let skip = if list == EVENTS { 11 } else { 0 }; // the date
                self.items().for_each(|(i, item)| row(&|| cut(&item.line(0)[skip..], 20), Action::Item(i)));
            }
            Screen::Files => {
                for folder in [APPLICATIONS].into_iter().chain(0..APPLICATIONS) {
                    let count = if folder == APPLICATIONS { APPS.len() } else { files(folder).count() };
                    let label = || Text::new(format_args!("{:<14}{count:>6}", FOLDERS[folder as usize]));
                    row(&label, Action::Open(Screen::Folder(folder)));
                }
            }
            Screen::Folder(APPLICATIONS) => APPS.iter().for_each(|&(name, app)| row(&|| cut(name, 20), Action::Open(app))),
            Screen::Folder(folder) => files(folder).for_each(|(i, file)| {
                let label = || Text::new(format_args!("{:<13}{:>7}", cut(file.name.as_str(), 13).as_str(), size(file.size as u64).as_str()));
                row(&label, Action::File(i));
            }),
            Screen::Settings => {
                let wifi = if self.settings.wifi { "on" } else { "off" };
                let time = if self.settings.half_day { "12 h" } else { "24 h" };
                let usb = if self.settings.usb { "on" } else { "off" };
                let brightness = self.percent();
                let battery = match battery::shared().get() {
                    Some(battery) => Text::new(format_args!("{} %", battery.percent)),
                    None => Text::EMPTY,
                };
                for (name, value, screen) in [
                    ("Wi-Fi", wifi, Screen::Wifi),
                    ("Mobile network", if self.settings.modem { "on" } else { "off" }, Screen::Modem),
                    ("Date and time", time, Screen::Time),
                    ("Battery", battery.as_str(), Screen::Battery),
                    ("USB debugging", usb, Screen::Usb),
                    ("Brightness", brightness.as_str(), Screen::Brightness),
                    ("Theme", theme().name, Screen::Themes),
                    ("Passcode", if self.settings.passcode.is_some() { "on" } else { "off" }, Screen::Passcode),
                    ("About", "", Screen::About),
                ] {
                    row(&|| Text::new(format_args!("{name:<14}{value:>6}")), Action::Open(screen));
                }
                row(&|| Text::new(format_args!("Map servers")), Action::Servers);
            }
            Screen::MoveTo => {
                let now = self.current().map(|file| file.folder);
                for folder in (0..APPLICATIONS).filter(|&folder| Some(folder) != now) {
                    row(&|| cut(FOLDERS[folder as usize], 20), Action::MoveTo(folder));
                }
            }
            _ => {}
        }
        count
    }

    pub fn row_count(&self) -> usize {
        self.rows(0..0, &mut |_, _| {})
    }

    fn has_new(&self) -> bool {
        match self.screen {
            Screen::Notes | Screen::Drawings => true,
            Screen::List(MESSAGES) => true,
            Screen::List(list) => !self.lists[list].is_full(),
            _ => false,
        }
    }

    /// Rows on one page.
    pub fn page_rows(&self) -> usize {
        if self.has_new() { 9 } else { 10 }
    }

    /// Go through the buttons of the current screen.
    pub fn buttons(&self, f: Visit) {
        const LEFT: Rect = Rect::new(40, 1290, 310, 110);
        const RIGHT: Rect = Rect::new(370, 1290, 310, 110);
        const BOTTOM: Rect = Rect::new(40, 1290, 640, 110);
        if self.menu {
            for (i, (label, action)) in
                [("Reboot", Action::SwitchOff(rt::RESTART)), ("Shut down", Action::SwitchOff(rt::OFF)), ("Cancel", Action::CloseMenu)].into_iter().enumerate()
            {
                f(Rect::new(MENU.x + 30, MENU.y + 30 + i as i32 * 140, MENU.w - 60, 120), label, action);
            }
            return;
        }
        if self.phone.shown {
            return self.call_buttons(f);
        }
        let delete = if self.sure { "Sure?" } else { "Delete" };
        if let Some(form) = &self.form {
            form.keys(&mut |rect, label, key| f(rect, label, Action::Key(key)));
        }
        match self.screen {
            Screen::Home => {
                for (place, app) in order(&self.settings.order).into_iter().enumerate() {
                    f(tile(place), APPS[app].0, Action::Open(APPS[app].1));
                }
                return;
            }
            Screen::Notes
            | Screen::Drawings
            | Screen::List(_)
            | Screen::Files
            | Screen::Folder(_)
            | Screen::MoveTo
            | Screen::Settings => {
                if self.has_new() {
                    f(Rect::new(40, 140, 640, 100), "+ New", Action::New);
                }
                let top = if self.has_new() { 260 } else { 140 };
                let first = self.page * self.page_rows();
                let mut y = top;
                let count = self.rows(first..first + self.page_rows(), &mut |label, action| {
                    f(Rect::new(40, y, 640, 100), label, action);
                    y += 112;
                });
                let (label, back) = match self.screen {
                    Screen::List(EVENTS) => ("Back", Screen::Calendar),
                    Screen::Folder(_) => ("Back", Screen::Files),
                    Screen::MoveTo => ("Cancel", Screen::File),
                    _ => ("Home", Screen::Home),
                };
                let more = count > self.page_rows();
                f(if more { LEFT } else { BOTTOM }, label, Action::Open(back));
                if more {
                    f(RIGHT, "More", Action::More);
                }
                return;
            }
            Screen::File => {
                f(Rect::new(40, 500, 640, 150), "Open", Action::OpenFile);
                f(Rect::new(40, 680, 310, 130), "Move", Action::Open(Screen::MoveTo));
                // The apps find their own files by name.
                if owner(self.file).is_none() {
                    f(Rect::new(370, 680, 310, 130), "Rename", Action::Rename);
                }
                f(Rect::new(40, 840, 640, 130), delete, Action::Delete);
                let folder = self.current().map_or(Screen::Files, |file| Screen::Folder(file.folder));
                return f(BOTTOM, "Back", Action::Open(folder));
            }
            Screen::Contact => {
                f(Rect::new(40, 500, 310, 150), "Call", Action::Call);
                f(Rect::new(370, 500, 310, 150), "Message", Action::Write);
                f(Rect::new(40, 680, 310, 130), "Edit", Action::Edit);
                f(Rect::new(370, 680, 310, 130), delete, Action::Delete);
                return f(BOTTOM, "Back", Action::Open(Screen::List(CONTACTS)));
            }
            Screen::Map => {
                f(Rect::new(20, 1290, 140, 110), "Home", Action::Open(Screen::Home));
                f(Rect::new(175, 1290, 180, 110), "Search", Action::Find);
                f(Rect::new(370, 1290, 120, 110), "GPS", Action::Locate);
                f(Rect::new(505, 1290, 90, 110), "-", Action::Zoom(false));
                f(Rect::new(610, 1290, 90, 110), "+", Action::Zoom(true));
                return;
            }
            Screen::Camera => {
                f(Rect::new(40, 1110, 640, 160), "Take", Action::Take);
                f(Rect::new(40, 1290, 200, 110), "Home", Action::Open(Screen::Home));
                f(Rect::new(260, 1290, 200, 110), "Turn", Action::Turn);
                f(Rect::new(480, 1290, 200, 110), "Photos", Action::Photos);
                return;
            }
            Screen::Photo => {
                for (x, label, step) in [(40, "Older", -1), (370, "Newer", 1)] {
                    if self.has_other_photo(step) {
                        f(Rect::new(x, 1140, 310, 110), label, Action::Leaf(step));
                    }
                }
                f(LEFT, "Back", Action::Open(self.back));
                return f(RIGHT, delete, Action::Delete);
            }
            Screen::Places => {
                if let Some(Ok(places)) = maps::shared().places() {
                    for (i, place) in places.iter().enumerate() {
                        f(Rect::new(40, 140 + i as i32 * 140, 640, 128), place.name(), Action::Place(i));
                    }
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Map));
            }
            Screen::Edit | Screen::Draw => {
                if self.screen == Screen::Draw {
                    for i in 0..INKS.len() {
                        f(Rect::new(20 + i as i32 * 120, 130, 100, 100), "", Action::Ink(i));
                    }
                    f(Rect::new(500, 130, 200, 100), "Clear", Action::Clear);
                }
                let save = if self.screen == Screen::Edit && self.subject == Subject::Address { "Search" } else if self.form.is_some() && self.subject == Subject::Message { "Send" } else { "Save" };
                f(Rect::new(40, 1290, 200, 110), save, Action::Save);
                f(Rect::new(260, 1290, 200, 110), "Cancel", Action::Open(self.back));
                let is_new = match self.subject {
                    _ if self.screen == Screen::Draw => self.file == store::Name::NONE,
                    Subject::Note => self.file == store::Name::NONE,
                    Subject::Item => self.item.is_none(),
                    Subject::Rename | Subject::Password | Subject::Address | Subject::Servers | Subject::Names | Subject::Message => true, // not the place to delete
                };
                if !is_new {
                    f(Rect::new(480, 1290, 200, 110), delete, Action::Delete);
                }
                return;
            }
            Screen::Calendar => {
                f(Rect::new(40, 140, 100, 90), "<", Action::Month(-1));
                f(Rect::new(580, 140, 100, 90), ">", Action::Month(1));
                for day in 1..=self.month.days_in_month() {
                    let slot = self.month.weekday() as i32 + day - 1;
                    let rect = Rect::new(12 + slot % 7 * 100, 300 + slot / 7 * 160, 96, 150);
                    f(rect, Text::new(format_args!("{day}")).as_str(), Action::Day(day));
                }
            }
            Screen::Phone => {
                for (i, c) in "123456789*0#".char_indices() {
                    let rect = Rect::new(40 + i as i32 % 3 * 220, 290 + i as i32 / 3 * 190, 200, 170);
                    f(rect, c.encode_utf8(&mut [0; 4]), Action::Dial(c as u8));
                }
                f(Rect::new(40, 1060, 420, 170), if self.is_pin() { "Unlock" } else { "Call" }, Action::Call);
                f(Rect::new(480, 1060, 200, 170), "Del", Action::Erase);
            }
            Screen::Message => {
                let again = self.item.and_then(|i| self.lists[MESSAGES].items().get(i)).is_some_and(|item| Message::new(item).kind == b'x');
                f(Rect::new(40, 1140, 310, 120), if again { "Try again" } else { "Answer" }, Action::Write);
                f(Rect::new(370, 1140, 310, 120), "Call", Action::Call);
                f(LEFT, "Back", Action::Open(Screen::List(MESSAGES)));
                return f(RIGHT, delete, Action::Delete);
            }
            Screen::Modem => {
                f(Rect::new(40, 140, 640, 130), if self.settings.modem { "Turn off" } else { "Turn on" }, Action::Modem);
                return f(BOTTOM, "Back", Action::Open(Screen::Settings));
            }
            Screen::Disk => {
                f(Rect::new(40, 1170, 310, 100), "Filesystem", Action::Open(Screen::Filesystem));
                f(Rect::new(370, 1170, 310, 100), "Partitions", Action::Open(Screen::Partitions));
            }
            Screen::Partitions => {
                if let Some(parts) = store::parts() {
                    let mut row = 0;
                    let mut line = |name: &str, part: Part, action| {
                        let label = Text::new(format_args!("{name:<13}{:>7}", blocks(part.blocks).as_str()));
                        f(Rect::new(40, 470 + row * 112, 640, 100), label.as_str(), action);
                        row += 1;
                    };
                    parts.all.iter().enumerate().filter_map(|(i, part)| part.map(|part| (i, part))).for_each(|(i, part)| line(PART_NAMES[i], part, Action::Part(i)));
                    if parts.all.contains(&None) {
                        parts.free().enumerate().for_each(|(i, free)| line("Free", free, Action::Free(i)));
                    }
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Disk));
            }
            Screen::Part => {
                let Some(i) = self.part else { return };
                let spare = [("Use these files", Edit::Use(i)), ("Copy my files here", Edit::Copy(i)), ("Delete", Edit::Delete(i))];
                let mut row = |n: i32, label, action| f(Rect::new(40, 420 + n * 140, 640, 120), label, action);
                row(0, "Change the size", Action::Resize);
                row(1, "Erase all its files", Action::Change(Edit::Erase(i)));
                for (n, (label, what)) in spare.into_iter().enumerate().filter(|_| i > 0) {
                    row(2 + n as i32, label, Action::Change(what));
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Partitions));
            }
            Screen::PartSize => {
                let step = if self.space.blocks > 4096 * 2048 { 1024 * 2048 } else { 32 * 2048 };
                let new = Part { blocks: self.wanted, ..self.space };
                let what = self.part.map_or(Edit::New(new), |i| Edit::Resize(i, self.wanted));
                f(Rect::new(40, 480, 310, 130), "-", Action::Larger(-step));
                f(Rect::new(370, 480, 310, 130), "+", Action::Larger(step));
                f(Rect::new(40, 630, 310, 130), "Smallest", Action::Larger(-(self.space.blocks as i64)));
                f(Rect::new(370, 630, 310, 130), "Largest", Action::Larger(self.space.blocks as i64));
                f(Rect::new(40, 800, 640, 130), if self.part.is_some() { "Change the size" } else { "Make it" }, Action::Change(what));
                return f(BOTTOM, "Back", Action::Open(if self.part.is_some() { Screen::Part } else { Screen::Partitions }));
            }
            Screen::Filesystem => return f(BOTTOM, "Back", Action::Open(Screen::Disk)),
            Screen::Wifi => {
                let label = if self.settings.wifi { "Turn off" } else { "Turn on" };
                f(Rect::new(40, 140, 310, 130), label, Action::Wifi);
                f(Rect::new(370, 140, 310, 130), "Options", Action::Open(Screen::WifiOptions));
                if self.listing().is_some() {
                    f(Rect::new(400, 290, 280, 90), "Search again", Action::Search);
                    for i in 0..self.networks.iter().flatten().count() {
                        f(network_row(i), "", Action::Join(i));
                    }
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Settings));
            }
            Screen::Network => {
                f(Rect::new(40, 1150, 640, 120), "Forget this network", Action::Forget);
                return f(BOTTOM, "Back", Action::Open(Screen::Wifi));
            }
            Screen::WifiOptions => {
                for (i, (label, names)) in NAMES.into_iter().enumerate() {
                    f(Rect::new(40 + i as i32 % 2 * 330, 250 + i as i32 / 2 * 120, 310, 105), label, Action::Names(names));
                }
                let [a, b, c, d] = self.settings.names;
                let own = Text::new(format_args!("Other: {a}.{b}.{c}.{d}"));
                f(Rect::new(40, 490, 640, 105), if self.has_own_names() { own.as_str() } else { "Other" }, Action::OwnNames);
                for (i, (label, private)) in PRIVATE.into_iter().enumerate() {
                    f(Rect::new(40, 760 + i as i32 * 120, 640, 105), label, Action::Private(private));
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Wifi));
            }
            Screen::Usb => {
                let label = if self.settings.usb { "Turn off" } else { "Turn on" };
                f(Rect::new(40, 140, 640, 130), label, Action::Usb);
                return f(BOTTOM, "Back", Action::Open(Screen::Settings));
            }
            Screen::Time => {
                let label = if self.settings.half_day { "Use 24 hours" } else { "Use AM and PM" };
                f(Rect::new(40, 140, 640, 130), label, Action::HalfDay);
                if self.now.is_some() {
                    for (i, seconds) in [30 * 86400, 86400, 3600, 60].into_iter().enumerate() {
                        let y = 560 + i as i32 * 142;
                        f(Rect::new(340, y, 160, 120), "-", Action::Adjust(-seconds));
                        f(Rect::new(520, y, 160, 120), "+", Action::Adjust(seconds));
                    }
                    f(Rect::new(340, 1128, 160, 120), "-", Action::Zone(-1));
                    f(Rect::new(520, 1128, 160, 120), "+", Action::Zone(1));
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Settings));
            }
            Screen::Themes => {
                for (i, theme) in THEMES.iter().enumerate() {
                    f(Rect::new(40, 140 + i as i32 * 140, 640, 120), theme.name, Action::Theme(i));
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Settings));
            }
            Screen::Passcode => {
                if self.settings.passcode.is_some() {
                    f(Rect::new(40, 140, 640, 130), "Change", Action::Ask(Step::Change));
                    f(Rect::new(40, 290, 640, 130), "Turn off", Action::Ask(Step::TurnOff));
                } else {
                    f(Rect::new(40, 140, 640, 130), "Turn on", Action::Ask(Step::New));
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Settings));
            }
            Screen::Code => {
                for (i, c) in "123456789 0".char_indices().filter(|(_, c)| *c != ' ') {
                    let rect = Rect::new(40 + i as i32 % 3 * 220, 440 + i as i32 / 3 * 190, 200, 170);
                    f(rect, c.encode_utf8(&mut [0; 4]), Action::Digit(c as u8));
                }
                f(Rect::new(480, 1010, 200, 170), "Del", Action::EraseDigit);
                // Without the passcode there is no way on.
                if self.lock.step != Step::Unlock {
                    f(BOTTOM, "Cancel", Action::Open(Screen::Passcode));
                }
                return;
            }
            Screen::Locked => return,
            Screen::Battery => {
                for (i, limit) in [80, 90, 100].into_iter().enumerate() {
                    let label = Text::new(format_args!("{limit} %"));
                    f(Rect::new(40 + i as i32 * 220, 790, 200, 120), label.as_str(), Action::Limit(limit));
                }
                f(Rect::new(40, 1020, 310, 120), "Slow", Action::Slow(true));
                f(Rect::new(370, 1020, 310, 120), "Normal", Action::Slow(false));
                if self.settings.failed >= FAILURES {
                    f(Rect::new(40, 1232, 640, 50), "Deep sleep failed 3 times: try again", Action::DeepSleep);
                }
                return f(BOTTOM, "Back", Action::Open(Screen::Settings));
            }
            Screen::About | Screen::Brightness => return f(BOTTOM, "Back", Action::Open(Screen::Settings)),
            Screen::Clock => {}
        }
        f(BOTTOM, "Home", Action::Open(Screen::Home));
    }

    pub fn draw_buttons(&self) {
        self.buttons(&mut |rect, label, action| self.show_button(rect, label, action, false));
    }

    pub fn draw_button(&self, which: Rect, pressed: bool) {
        self.buttons(&mut |rect, label, action| {
            if rect == which {
                self.show_button(rect, label, action, pressed);
            }
        });
    }

    pub fn show_button(&self, r: Rect, label: &str, action: Action, pressed: bool) {
        let is_today = |day| self.today().is_some_and(|t| t.day == day && t.add_months(0) == self.month);
        let is_row = r.x == 40 && r.w == 640 && r.h == 100 && !matches!(action, Action::New);
        let color = match action {
            Action::Key(Key::Focus(_)) => return, // the form draws its fields
            Action::Ink(i) => INKS[i],
            Action::Theme(i) if !pressed => THEMES[i].panel,
            _ if pressed => theme().accent,
            Action::Day(day) if is_today(day) => theme().second,
            Action::Limit(limit) if limit == self.settings.limit => theme().second,
            Action::Slow(slow) if slow == self.settings.slow => theme().second,
            Action::Names(names) if names == self.settings.names => theme().second,
            Action::OwnNames if self.has_own_names() => theme().second,
            Action::Private(private) if private == self.settings.private => theme().second,
            Action::Key(Key::Shift) if self.form.as_ref().is_some_and(|form| form.is_shifted()) => theme().second,
            _ => theme().panel,
        };
        fill(r, color);
        match action {
            Action::Ink(i) if i == self.ink => fill(Rect::new(r.x + 35, r.y + 35, 30, 30), 0),
            Action::Theme(i) => {
                // Each in its own colors.
                let t = &THEMES[i];
                text(r.x + 30, r.y + 42, 5, if pressed { theme().fg } else { t.fg }, label);
                for (n, color) in [t.bg, t.accent, t.second, t.warning].into_iter().enumerate() {
                    fill(Rect::new(r.x + 340 + n as i32 * 70, r.y + 35, 50, 50), color);
                }
                if t.name == theme().name {
                    fill(Rect::new(r.x, r.y, 12, r.h), t.accent);
                }
            }
            Action::Join(_) => {} // `draw_networks` writes on it
            Action::Place(_) => {
                const LINE: usize = 33;
                for i in 0..label.len().div_ceil(LINE).min(4) {
                    text(r.x + 20, r.y + 10 + i as i32 * 29, 3, theme().fg, fit(&label[i * LINE..], LINE));
                }
            }
            _ if is_row => text(r.x + 20, r.y + 32, 5, theme().fg, label),
            _ => {
                let scale = (3..6).rev().find(|s| text_width(label, *s) <= r.w - 4).unwrap_or(2);
                text_centered(r, scale, theme().fg, label);
            }
        }
        if let Action::Part(i) = action {
            fill(Rect::new(r.x, r.y, 12, r.h), part_color(i));
        }
        if let Action::Day(day) = action {
            let date = crate::day_prefix(Date { day, ..self.month });
            if self.lists[EVENTS].items().iter().any(|e| e.as_str().starts_with(date.as_str())) {
                fill(Rect::new(r.x + 38, r.y + 115, 20, 12), theme().warning);
            }
        }
    }

    pub fn draw_all(&mut self) {
        if self.screen == Screen::Draw {
            // What is on the canvas exists only there until it is saved.
            fill(Rect::new(0, 0, WIDTH, CANVAS.y), theme().bg);
            fill(Rect::new(0, CANVAS.y + CANVAS.h, WIDTH, HEIGHT - CANVAS.y - CANVAS.h), theme().bg);
        } else {
            fill(SCREEN, theme().bg);
        }
        let day; // these two live as long as the title
        let name = cut(self.file.as_str(), 14);
        let title = match self.screen {
            Screen::Home => "Librem 5",
            Screen::List(EVENTS) => {
                day = Text::new(format_args!("{} {}", self.day.day, MONTHS[self.day.month as usize - 1]));
                day.as_str()
            }
            Screen::Edit => match self.subject {
                Subject::Note if self.file == store::Name::NONE => "New note",
                Subject::Note => name.as_str(),
                Subject::Item => ["Contact", "Event"][self.list],
                Subject::Rename => "Rename",
                Subject::Password => "Password",
                Subject::Address => "Search",
                Subject::Servers => "Map servers",
                Subject::Names => "DNS server",
                Subject::Message => "Message",
            },
            Screen::Folder(folder) => FOLDERS[folder as usize],
            Screen::Draw if self.file == store::Name::NONE => "New drawing",
            Screen::File | Screen::Draw | Screen::Photo => name.as_str(),
            Screen::Filesystem => "Filesystem",
            Screen::Partitions => "Partitions",
            Screen::Part => self.part.map_or("", |i| PART_NAMES[i]),
            Screen::PartSize => if self.part.is_some() { "Size" } else { "New" },
            Screen::MoveTo => "Move to",
            Screen::Wifi => "Wi-Fi",
            Screen::Network => "Network",
            Screen::WifiOptions => "Wi-Fi options",
            Screen::Usb => "USB debugging",
            Screen::Time => "Date and time",
            Screen::Brightness => "Brightness",
            Screen::About => "About",
            Screen::Themes => "Theme",
            Screen::Passcode => "Passcode",
            Screen::Battery => "Battery",
            Screen::Code => match self.lock.step {
                Step::Unlock => "Passcode",
                Step::TurnOff | Step::Change => "Old passcode",
                Step::New => "New passcode",
                Step::Again => "Once more",
            },
            Screen::Locked => "",
            Screen::Contact => "Contact",
            Screen::Message => "Message",
            Screen::Modem => "Mobile network",
            Screen::Places => "Places",
            screen => APPS.iter().find(|(_, s)| *s == screen).map_or("", |(name, _)| name),
        };
        text(40, 30, 8, theme().fg, title);
        text(40, 98, 3, theme().warning, self.message);
        self.draw_status();
        self.draw_buttons();
        if let Some(form) = &self.form {
            form.draw();
        }
        match self.screen {
            Screen::Time => {
                if self.now.is_some() {
                    let zone = self.settings.zone.unwrap_or(0);
                    let minutes = zone.unsigned_abs() as u32 * 15;
                    let sign = if zone < 0 { '-' } else { '+' };
                    let zone = Text::new(format_args!("UTC{sign}{}:{:02}", minutes / 60, minutes % 60));
                    for (i, name) in ["30 days", "Day", "Hour", "Minute", zone.as_str()].iter().enumerate() {
                        text(40, 600 + i as i32 * 142, if i < 4 { 6 } else { 5 }, theme().fg, name);
                    }
                }
                self.draw_time();
            }
            Screen::Wifi => self.draw_wifi(),
            Screen::Network => self.draw_network(),
            Screen::WifiOptions => {
                text(40, 150, 5, theme().fg, "DNS server");
                text(40, 205, 3, theme().dim, "It finds the addresses of names");
                text(40, 650, 5, theme().fg, "Address (MAC)");
                text(40, 705, 3, theme().dim, "Made up: harder to recognize you");
                text(40, 1140, 3, theme().dim, "A change connects again. Some");
                text(40, 1175, 3, theme().dim, "networks only let in known ones.");
            }
            Screen::Usb => self.draw_usb(),
            Screen::Brightness => self.draw_slider(),
            Screen::Code => self.draw_code(),
            Screen::Passcode => {
                let lines = ["Four digits, after the lock", "screen. The files are not", "encrypted. Forgotten? Only", "erasing all files helps."];
                for (i, line) in lines.iter().enumerate() {
                    text(40, 480 + i as i32 * 50, 4, theme().dim, line);
                }
            }
            Screen::Locked => {
                self.draw_time();
                self.draw_missed();
                text_centered(Rect::new(0, 1300, WIDTH, 40), 4, theme().dim, "Swipe up");
                self.show_handle(false);
            }
            Screen::Themes => {}
            Screen::Map => self.draw_map(),
            Screen::Camera => self.draw_camera(),
            Screen::Photo => self.draw_photo(),
            Screen::Places => {
                let words = match maps::shared().places() {
                    None => Text::new(format_args!("Searching")),
                    Some(Err(())) => map_state(maps::shared().state()),
                    Some(Ok([])) => Text::new(format_args!("Nothing found")),
                    Some(Ok(_)) => Text::EMPTY,
                };
                text(40, 290, 4, theme().dim, words.as_str());
                text(40, 1255, 3, theme().dim, "\x7f OpenStreetMap contributors");
            }
            Screen::Battery => {
                self.draw_battery();
                text(40, 740, 4, theme().fg, "Charge up to");
                text(40, 970, 4, theme().fg, "Speed of charging");
                text(40, 1165, 3, theme().dim, "Slow is up to 0.5 A and stays cooler,");
                text(40, 1200, 3, theme().dim, "normal is up to 1.5 A.");
            }
            Screen::Home | Screen::Clock => self.draw_time(),
            Screen::Phone => {
                self.draw_number();
                text(40, 1246, 3, theme().dim, self.network_words().as_str());
            }
            Screen::Message => self.draw_message(),
            Screen::Modem => self.draw_modem(),
            Screen::Notes | Screen::Drawings | Screen::List(_) | Screen::Folder(_) if self.row_count() == 0 => {
                text(40, 290, 5, theme().dim, "Nothing here yet");
            }
            Screen::Notes | Screen::Drawings | Screen::List(_) | Screen::Files | Screen::Folder(_) => {}
            Screen::Draw | Screen::MoveTo | Screen::Edit | Screen::Settings => {}
            Screen::File => {
                if let Some(file) = self.current() {
                    let app = APPS.iter().find(|(_, app)| *app == app_for(file)).map_or("", |(name, _)| name);
                    let lines = [("Folder", FOLDERS[file.folder.min(APPLICATIONS) as usize]), ("Size", size(file.size as u64).as_str()), ("App", app)]
                        .map(|(what, value)| Text::new(format_args!("{what:<8}{value}")));
                    for (i, line) in lines.iter().enumerate() {
                        text(40, 200 + i as i32 * 80, 5, theme().dim, line.as_str());
                    }
                    let name = file.name.as_str();
                    if name.len() > 14 {
                        for i in 0..name.len().div_ceil(26) {
                            text(40, 1020 + i as i32 * 45, 4, theme().fg, fit(&name[i * 26..], 26));
                        }
                    }
                }
            }
            Screen::Disk => self.draw_disk(),
            Screen::Filesystem => self.draw_filesystem(),
            Screen::Partitions => draw_partitions(),
            Screen::Part => self.draw_part(),
            Screen::PartSize => self.draw_part_size(),
            Screen::Contact => {
                if let Some(contact) = self.item.and_then(|i| self.lists[CONTACTS].items().get(i)) {
                    text(40, 200, 6, theme().fg, fit(contact.line(0), 18));
                    text(40, 300, 6, theme().dim, fit(contact.line(1), 18));
                }
            }
            Screen::Calendar => {
                let name = MONTHS[self.month.month as usize - 1];
                let title = Text::new(format_args!("{name} {}", self.month.year));
                text_centered(Rect::new(140, 140, 440, 90), 5, theme().fg, title.as_str());
                for (i, day) in WEEKDAYS.iter().enumerate() {
                    text_centered(Rect::new(12 + i as i32 * 100, 250, 96, 40), 4, theme().dim, &day[..2]);
                }
            }
            Screen::About => {
                let files = match store::kind() {
                    Kind::None => "Files    none",
                    Kind::Memory => "Files    in memory",
                    Kind::Disk => "Files    exFAT",
                };
                let lines = ["Kernel   seL4", "Drivers  Rust", "GUI      Rust", "Crates   0", files];
                for (i, line) in lines.iter().enumerate() {
                    text(40, 260 + i as i32 * 80, 5, theme().dim, line);
                }
            }
        }
    }

    /// The parts of a screen that change with time.
    pub fn draw_time(&self) {
        let date = self.today().map(|d| {
            let month = MONTHS[d.month as usize - 1];
            (WEEKDAYS[d.weekday()], Text::new(format_args!("{} {month} {}", d.day, d.year)))
        });
        match self.screen {
            Screen::Home => {
                let Some((now, (weekday, date))) = self.now.zip(date) else { return };
                fill(Rect::new(470, 30, 250, 60), theme().bg);
                let (time, half) = clock(now, self.settings.half_day);
                let time = Text::new(format_args!("{}{half}", time.as_str()));
                let scale = if half.is_empty() { 7 } else { 5 };
                text(700 - text_width(time.as_str(), scale), 34, scale, theme().fg, time.as_str());
                if self.message.is_empty() {
                    fill(Rect::new(0, 98, WIDTH, 30), theme().bg);
                    text(40, 98, 3, theme().dim, weekday);
                    text(40 + text_width(weekday, 3) + 18, 98, 3, theme().dim, date.as_str());
                }
            }
            Screen::Clock => {
                let Some((now, (weekday, date))) = self.now.zip(date) else {
                    return text_centered(Rect::new(0, 400, WIDTH, 160), 6, theme().dim, "No clock yet");
                };
                fill(Rect::new(0, 400, WIDTH, 560), theme().bg);
                let (time, half) = clock(now, self.settings.half_day);
                text_centered(Rect::new(0, 400, WIDTH, 160), 22, theme().fg, time.as_str());
                let seconds = Text::new(format_args!("{:02} {half}", now % 60));
                text_centered(Rect::new(0, 600, WIDTH, 80), 10, theme().dim, seconds.as_str().trim_end());
                text_centered(Rect::new(0, 780, WIDTH, 60), 7, theme().fg, weekday);
                text_centered(Rect::new(0, 880, WIDTH, 60), 6, theme().dim, date.as_str());
            }
            Screen::Locked => {
                let Some((now, (weekday, date))) = self.now.zip(date) else {
                    return text_centered(Rect::new(0, 300, WIDTH, 160), 10, theme().fg, "Librem 5");
                };
                let (time, half) = clock(now, self.settings.half_day);
                text_centered(Rect::new(0, 240, WIDTH, 160), 22, theme().fg, time.as_str());
                text_centered(Rect::new(0, 420, WIDTH, 60), 6, theme().dim, half);
                text_centered(Rect::new(0, 510, WIDTH, 60), 6, theme().fg, weekday);
                text_centered(Rect::new(0, 590, WIDTH, 60), 5, theme().dim, date.as_str());
            }
            Screen::Time => {
                let Some((now, (weekday, date))) = self.now.zip(date) else {
                    return text(40, 330, 5, theme().dim, "No clock yet");
                };
                fill(Rect::new(0, 320, WIDTH, 200), theme().bg);
                let (time, half) = clock(now, self.settings.half_day);
                let time = Text::new(format_args!("{}:{:02} {half}", time.as_str(), now % 60));
                text(40, 330, 8, theme().fg, time.as_str());
                text(40, 420, 4, theme().dim, weekday);
                text(40, 462, 4, theme().dim, date.as_str());
                if wifi::shared().syncs() > 0 {
                    text(40, 502, 3, theme().dim, "Set by the internet");
                }
            }
            _ => {}
        }
    }

    fn draw_wifi(&self) {
        let state = wifi::shared().state();
        if let Some(stage) = self.listing() {
            return self.draw_networks(stage);
        }
        let stage = wifi::shared().stage();
        let (id, about);
        let lines = match state {
            State::Off => ["Wi-Fi is off", "", ""],
            State::Searching => ["Looking for a card...", "", ""],
            State::SwitchedOff => ["No card found", "Is the Wi-Fi switch on the", "side of the phone on?"],
            State::NoAnswer => ["The card does not answer", "", ""],
            State::Trouble => ["The card answers, but it", "could not be identified", ""],
            State::Found(card) => {
                id = Text::new(format_args!("ID {:04x}:{:04x}", card.vendor, card.device));
                let chip = wifi::shared().chip();
                about = match stage {
                    Stage::Found | Stage::WakeFailed => Text::new(format_args!("")),
                    _ => Text::new(format_args!("Chip rev. {}, {} KB memory", chip.revision, chip.memory / 1024)),
                };
                [wifi::name(card), id.as_str(), about.as_str()]
            }
        };
        for (i, line) in lines.iter().enumerate() {
            text(40, 340 + i as i32 * 60, if i == 0 { 5 } else { 4 }, if i == 0 { theme().fg } else { theme().dim }, line);
        }
        if let State::Found(_) = state {
            let lines = match stage {
                Stage::Found => ["There is no driver for", "this card"],
                Stage::WakeFailed => ["Its chip does not wake up", ""],
                Stage::Awake => ["No firmware for it on the", "phone's flash chip"],
                Stage::LoadFailed => ["Its firmware does not start", ""],
                _ => ["Its firmware runs, but can", "not search for networks"],
            };
            text(40, 540, 4, theme().warning, lines[0]);
            text(40, 590, 4, theme().warning, lines[1]);
        }
        if !matches!(state, State::Off | State::Searching) {
            let details = Text::new(format_args!("Details {:04}", wifi::shared().details()));
            text(40, 660, 4, theme().dim, details.as_str());
        }
    }

    /// The network that the user has chosen, and how it goes.
    fn draw_network(&self) {
        let Some(chosen) = &self.settings.network else { return };
        let (link, address) = wifi::shared().link();
        let lines = match link {
            Link::Connected => ["Connected", ""],
            Link::Joining | Link::None if self.settings.wifi => ["Joining...", ""],
            Link::None | Link::Joining => ["Wi-Fi is off", ""],
            Link::NoAddress => ["Joined, but it gives us", "no address yet"],
            Link::NotFound => ["It is not near. It is joined", "again when it is"],
            Link::WrongPassword => ["Wrong password? Forget it", "and enter it once more"],
            Link::Refused => ["It did not let us in.", "Trying again later"],
        };
        text(40, 150, 6, theme().fg, fit(network_name(&chosen.name).as_str(), 18));
        for (i, line) in lines.iter().enumerate() {
            text(40, 220 + i as i32 * 45, 4, theme().dim, line);
        }
        let about = wifi::shared().about();
        let connected = link == Link::Connected;
        let protection = match chosen.security {
            Security::Open => "none",
            Security::Wpa3 => "WPA3",
            _ => "WPA2",
        };
        let ip = |[a, b, c, d]: [u8; 4]| Text::new(format_args!("{a}.{b}.{c}.{d}"));
        let mac = |[a, b, c, d, e, f]: [u8; 6]| Text::new(format_args!("{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}"));
        let good = match about.signal {
            -55..=0 => "very good",
            -65..-55 => "good",
            -75..-65 => "weak",
            _ => "very weak",
        };
        let speed = if about.rate == 0 { Text::new(format_args!("not known yet")) } else { Text::new(format_args!("{} Mbit/s", about.rate / 2)) };
        let rows = [
            ("Protected", Text::new(format_args!("{protection}{}", if connected && about.pmf { " with PMF" } else { "" }))),
            ("Signal", Text::new(format_args!("{} dBm {good}", about.signal))),
            ("Speed", speed),
            ("Channel", Text::new(format_args!("{}, {} GHz", about.channel, if about.channel > 14 { "5" } else { "2.4" }))),
            ("Address", ip(address)),
            ("Mask", ip(about.mask)),
            ("Router", ip(about.router)),
            ("DNS", ip(about.names)),
            ("Phone MAC", mac(about.own)),
            ("AP MAC", mac(about.other)),
        ];
        for (i, (name, value)) in rows.iter().take(if connected { rows.len() } else { 1 }).enumerate() {
            let y = 330 + i as i32 * 62;
            text(40, y, 4, theme().dim, name);
            text(280, y, 4, theme().fg, value.as_str());
        }
        let y = if connected { 980 } else { 420 };
        if connected && about.own[0] & 2 != 0 {
            text(40, y, 3, theme().dim, "The phone's MAC is made up (Options)");
        }
        if chosen.security == Security::Open {
            text(40, y + 50, 3, theme().warning, "Everybody near can read what is sent");
        }
    }

    /// The strongest first.
    fn draw_networks(&self, stage: Stage) {
        let mut count = 0;
        for (i, network) in self.networks.iter().flatten().enumerate() {
            let y = network_row(i).y + 21;
            let chosen = self.settings.network.is_some_and(|chosen| chosen.name == network.name);
            let note = match (network.security, wifi::shared().link().0) {
                (_, Link::Connected) if chosen => "joined",
                (_, Link::Joining | Link::NoAddress) if chosen => "...",
                (_, Link::WrongPassword | Link::Refused) if chosen => "failed",
                (Security::Open, _) => "open",
                (Security::Other, _) => "no WPA2",
                (Security::Wpa3 | Security::Both, _) => "WPA3",
                _ => "",
            };
            let color = if chosen { theme().warning } else { theme().dim };
            text(55, y, 5, theme().fg, fit(network_name(&network.name).as_str(), 14));
            text(610 - text_width(note, 3), y + 8, 3, color, note);
            let bars = 1 + [-75, -65, -55].iter().filter(|limit| network.signal > **limit).count() as i32;
            for bar in 0..4 {
                let height = 10 + bar * 9;
                fill(Rect::new(616 + bar * 15, y + 37 - height, 10, height), if bar < bars { theme().fg } else { theme().bg });
            }
            count += 1;
        }
        let title = match stage {
            Stage::Searching => "Searching...",
            _ if count == 0 => "No networks",
            _ => "Networks",
        };
        text(40, 318, 5, theme().dim, title);
    }

    /// The bar at the top of every screen: Wi-Fi and the battery.
    pub fn draw_status(&self) {
        fill(Rect::new(440, 4, 270, 22), theme().bg);
        let (battery, connected) = self.status();
        for i in (0..3).filter(|_| connected) {
            fill(Rect::new(500 + i * 9, 17 - i * 6, 6, 8 + i * 6), theme().fg);
        }
        let Some((percent, plugged)) = battery else { return };
        let color = if percent <= 15 && !plugged { theme().warning } else { theme().fg };
        fill(Rect::new(660, 5, 40, 20), color);
        fill(Rect::new(700, 10, 4, 10), color);
        fill(Rect::new(662, 7, 36, 16), theme().bg);
        fill(Rect::new(664, 9, percent as i32 * 32 / 100, 12), color);
        let label = Text::new(format_args!("{}{percent}%", if plugged { "+" } else { "" }));
        text(652 - text_width(label.as_str(), 3), 5, 3, color, label.as_str());
    }

    /// What changes in the battery's settings.
    pub fn draw_battery(&self) {
        fill(Rect::new(0, 140, WIDTH, 580), theme().bg);
        let Some(b) = battery::shared().get() else {
            return text(40, 200, 4, theme().dim, "The battery does not answer");
        };
        let state = match b.state {
            Power::Used => "No charger",
            Power::Charging if b.charge == Charge::Gentle => "Charging gently",
            Power::Charging => "Charging",
            Power::Full => "Full",
            Power::Limit => "Held at your limit",
            Power::Paused if b.celsius >= 45 => "Too warm to charge",
            Power::Paused if b.celsius <= 3 => "Too cold to charge",
            Power::Paused => "Not charging",
        };
        text(40, 160, 12, theme().fg, Text::new(format_args!("{} %", b.percent)).as_str());
        text(40, 275, 5, theme().dim, state);
        fill(Rect::new(40, 335, 640, 40), theme().panel);
        fill(Rect::new(40, 335, b.percent as i32 * 640 / 100, 40), theme().accent);
        let current = b.milliamperes.unsigned_abs();
        let watts = current as u64 * b.millivolts as u64 / 100_000; // tenths
        let flows = if b.milliamperes < 0 { "Uses" } else { "Speed" };
        let lines = [
            Text::new(format_args!("{flows:<9}{current} mA, {}.{} W", watts / 10, watts % 10)),
            Text::new(format_args!("Voltage  {}.{:02} V", b.millivolts / 1000, b.millivolts / 10 % 100)),
            Text::new(format_args!("Heat     {} C", b.celsius)),
            if b.plugged() { Text::new(format_args!("Cable    max {} mA", b.cable)) } else { Text::EMPTY },
            match battery::shared().slept() {
                0 => Text::EMPTY,
                slept => Text::new(format_args!("Asleep   {slept} mA")),
            },
        ];
        for (i, line) in lines.iter().enumerate() {
            text(40, 410 + i as i32 * 70, 5, theme().fg, line.as_str());
        }
    }

    pub fn draw_menu(&self) {
        fill(Rect::new(MENU.x - 4, MENU.y - 4, MENU.w + 8, MENU.h + 8), theme().accent);
        fill(MENU, theme().bg);
        if self.form.is_some() || self.drawn {
            text_centered(Rect::new(MENU.x, MENU.y + 450, MENU.w, 30), 3, theme().warning, "Not saved yet");
        }
        self.draw_buttons();
    }

    /// The bar at the lower edge of the lock screen.
    pub fn show_handle(&self, held: bool) {
        fill(Rect::new(210, 1390, 300, 14), if held { theme().accent } else { theme().fg });
    }

    /// How many digits of the passcode are there, not which.
    pub fn draw_code(&self) {
        fill(Rect::new(0, 98, WIDTH, 30), theme().bg);
        text(40, 98, 3, theme().warning, self.message);
        for i in 0..DIGITS {
            let color = if i < self.lock.digits { theme().accent } else { theme().panel };
            fill(Rect::new(190 + i as i32 * 95, 270, 55, 55), color);
        }
    }

    /// The brightness, from 1 to 100 %.
    fn percent(&self) -> Text {
        let part = (self.settings.brightness - DARKEST) as u32 * 99 / (BRIGHTEST - DARKEST) as u32;
        Text::new(format_args!("{} %", part + 1))
    }

    pub fn draw_slider(&self) {
        let knob = (self.settings.brightness - DARKEST) as i32 * SLIDER.w / (BRIGHTEST - DARKEST) as i32;
        let middle = SLIDER.y + SLIDER.h / 2;
        fill(Rect::new(0, 220, WIDTH, SLIDER.y + SLIDER.h - 220), theme().bg);
        text_centered(Rect::new(0, 220, WIDTH, 120), 10, theme().fg, self.percent().as_str());
        fill(Rect::new(SLIDER.x, middle - 12, SLIDER.w, 24), theme().panel);
        fill(Rect::new(SLIDER.x, middle - 12, knob, 24), theme().accent);
        fill(Rect::new(SLIDER.x + knob - 25, middle - 50, 50, 100), theme().fg);
    }

    fn draw_usb(&self) {
        let lines = match log::shared().state() {
            _ if !self.settings.usb => ["USB debugging is off", "It sends what the programs", "print to a computer"],
            log::State::Off => ["No USB driver here", "", ""],
            log::State::Failed => ["USB does not start", "", ""],
            log::State::Waiting => ["Waiting for a computer", "Connect the USB cable", ""],
            log::State::Connected => ["Connected", "No program on the computer", "reads yet"],
            log::State::Open => ["Connected", "The computer is reading", ""],
        };
        for (i, line) in lines.iter().enumerate() {
            text(40, 340 + i as i32 * 60, if i == 0 { 5 } else { 4 }, if i == 0 { theme().fg } else { theme().dim }, line);
        }
        if self.settings.usb {
            let details = Text::new(format_args!("Details {:04} {:06x}", log::shared().details(), rt::call(crate::CLOCK, [2, 0, 0]).unwrap_or(0)));
            text(40, 660, 4, theme().dim, details.as_str());
        }
    }

    fn draw_filesystem(&self) {
        let Some((place, (used, total))) = store::place().zip(store::usage()) else {
            return text(40, 200, 5, theme().dim, "No storage");
        };
        let disk = store::kind() == Kind::Disk;
        let lines = [
            Text::new(format_args!("Format  exFAT")),
            Text::new(format_args!("Kept    {}", if disk { "on the chip" } else { "in memory" })),
            Text::new(format_args!("Size    {}", size(place.size).as_str())),
            Text::new(format_args!("Used    {}", size(used).as_str())),
            Text::new(format_args!("Free    {}", size(total.saturating_sub(used)).as_str())),
            Text::new(format_args!("Tables  {}", size(place.size - total).as_str())),
            Text::new(format_args!("Block   {} KB", place.cluster / 1024)),
            Text::new(format_args!("Files   {}, most {}", store::files().len(), place.files)),
            Text::new(format_args!("Names   1-{NAME} letters")),
        ];
        for (i, line) in lines.iter().enumerate() {
            text(40, 200 + i as i32 * 80, 5, theme().dim, line.as_str());
        }
    }

    /// How full the storage is, and what fills it.
    fn draw_disk(&self) {
        let Some((used, total)) = store::usage() else {
            return text(40, 200, 5, theme().dim, "No storage");
        };
        let bar = |y, h, part: u64, whole: u64, color| {
            let w = (part * 640 / whole.max(1)).min(640) as i32;
            fill(Rect::new(40, y, 640, h), theme().panel);
            fill(Rect::new(40, y, if part > 0 { w.max(4) } else { 0 }, h), color);
        };
        let free = Text::new(format_args!("{} free", size(total.saturating_sub(used)).as_str()));
        text(40, 170, 7, theme().fg, free.as_str());
        bar(250, 60, used, total, theme().accent);
        let (used_text, total_text) = (size(used), size(total));
        let summary = Text::new(format_args!("{} of {} used", used_text.as_str(), total_text.as_str()));
        text(40, 335, 4, theme().dim, summary.as_str());
        let count = Text::new(format_args!("{} files", store::files().len()));
        text(40, 385, 4, theme().dim, count.as_str());
        if store::kind() == Kind::Memory {
            text(280, 385, 4, theme().warning, "Until power off");
        }
        let cluster = store::place().map_or(1, |place| place.cluster as u64);
        for folder in 0..APPLICATIONS {
            // As on the disk: every file fills whole clusters.
            let files = store::files().filter(|file| file.folder == folder);
            let bytes = files.map(|file| (file.size as u64).next_multiple_of(cluster)).sum();
            let y = 470 + folder as i32 * 150;
            let label = Text::new(format_args!("{:<14}{:>6}", FOLDERS[folder as usize], size(bytes).as_str()));
            text(40, y, 5, theme().fg, label.as_str());
            bar(y + 55, 24, bytes, used, theme().second);
        }
    }
}

/// The names of the parts.
const PART_NAMES: [&str; PARTS] = ["Files", "Spare 1", "Spare 2"];

fn blocks(n: u32) -> Text {
    size(n as u64 * 512)
}

/// The whole chip as a bar, and what is on the buttons below it.
fn draw_partitions() {
    let Some(parts) = store::parts() else {
        return text(40, 200, 5, theme().dim, "No partitions here");
    };
    text(40, 160, 5, theme().fg, Text::new(format_args!("Chip          {:>7}", blocks(parts.chip).as_str())).as_str());
    text(40, 215, 5, theme().dim, Text::new(format_args!("System        {:>7}", blocks(parts.system).as_str())).as_str());
    let at = |block: u32| 40 + (block as u64 * 640 / parts.chip.max(1) as u64) as i32;
    fill(Rect::new(40, 290, 640, 90), theme().panel);
    fill(Rect::new(40, 290, (at(parts.system) - 40).max(6), 90), theme().dim);
    for (i, part) in parts.all.iter().enumerate().filter_map(|(i, part)| part.map(|part| (i, part))) {
        let x = at(part.first).max(48);
        fill(Rect::new(x, 290, (at(part.end()) - x).max(8), 90), part_color(i));
    }
    text(40, 405, 3, theme().dim, "Tap one to change it.");
}

fn part_color(i: usize) -> u32 {
    [theme().accent, theme().second, theme().warning][i]
}

impl Gui {
    fn draw_part(&self) {
        let Some((i, part)) = self.part.and_then(|i| store::parts().and_then(|parts| parts.all[i]).map(|part| (i, part))) else { return };
        text(40, 170, 7, theme().fg, blocks(part.blocks).as_str());
        let about = if i == 0 { ["All that you save is here:", "notes, drawings, settings."] } else { ["Not in use. It can keep a", "copy of your files."] };
        about.iter().enumerate().for_each(|(n, line)| text(40, 255 + n as i32 * 45, 4, theme().dim, line));
        if self.sure {
            let warning = "Tap again: this can not be undone";
            text(40, 365, 4, theme().warning, warning);
        }
    }

    fn draw_part_size(&self) {
        text(40, 170, 9, theme().fg, blocks(self.wanted).as_str());
        let most = Text::new(format_args!("There is room for {}", blocks(self.space.blocks).as_str()));
        text(40, 275, 4, theme().dim, most.as_str());
        if self.part.is_some() {
            text(40, 325, 4, theme().dim, "All its files stay.");
        }
        if self.sure {
            text(40, 400, 4, theme().warning, "Tap again to begin");
        }
    }

    /// Storage answers when it is done, so nothing can be drawn meanwhile.
    pub fn draw_working(&self) {
        fill(SCREEN, theme().bg);
        text_centered(Rect::new(0, 500, WIDTH, 100), 7, theme().fg, "Working");
        text_centered(Rect::new(0, 640, WIDTH, 50), 4, theme().dim, "This can take some minutes");
    }
}
