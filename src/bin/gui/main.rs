//! The GUI: a home screen and small apps. It has no access to hardware, only to
//! the framebuffer, the touch events, and the storage and clock programs if the
//! system has them. This file is what the apps do, `view.rs` how they look.
#![no_std]
#![no_main]

mod camera;
mod home;
mod keyboard;
mod lock;
mod map;
mod remote;
mod paint;
mod phone;
mod text;
mod view;

use core::mem::take;
use camera::Camera;
use keyboard::{Change, Field, Form, Key};
use home::Lifted;
use view::APPS;
use l5os::battery;
use l5os::date::Date;
use l5os::fs::{Part, FORBIDDEN, NAME};
use l5os::parts::{Edit, LEAST};
use l5os::gfx::{copy, draw_on, fill, Rect, SCREEN};
use l5os::input::{next as next_touch, Kind, Touch};
use l5os::store::{File, Kind as Storage, Name};
use l5os::theme::{self, THEMES};
use l5os::scan::Network;
use l5os::wifi::{Private, Target, MARK, NETWORKS};
use l5os::wpa::{self, Security};
use l5os::{control, log, modem, pd, println, rt, store, wifi};
use map::Map;
use lock::{Lock, Step, DIGITS};
use phone::Phone;
use paint::{CANVAS, DRAWING};
use text::{List, Text};

const TOUCH: usize = 0; // channels
const DISPLAY: usize = 6; // 1 for a picture, 0 for none
const CLOCK: usize = 2;
const WIFI: usize = 3;
const POWER_BUTTON: usize = 4;
const POWER_MENU: usize = 5; // a long press, and what was chosen
const MAPS: usize = 7;
const USB: usize = 9;
const GPS: usize = 10;
const CAMERA: usize = 11;
const MODEM: usize = 12;
const DAY: usize = 86_400; // seconds

// The lists, by their place in `Gui::lists`.
const CONTACTS: usize = 0; // first line name, second line number
const EVENTS: usize = 1; // each starts with its date, see `day_prefix`
const MESSAGES: usize = 2; // see `phone::Message`

// The folders. The last one is not on the disk: it shows the apps.
const FOLDERS: [&str; 6] = ["Documents", "Pictures", "Personal", "Archive", "Config", "Applications"];
const DOCUMENTS: u8 = 0;
const PICTURES: u8 = 1;
const PERSONAL: u8 = 2;
const CONFIG: u8 = 4;
const APPLICATIONS: u8 = 5;

// Files that belong to one app, in any folder. All others are drawings or notes.
const CONTACTS_FILE: &str = "Contacts";
const CALENDAR_FILE: &str = "Calendar";
const MESSAGES_FILE: &str = "Messages";
const SETTINGS_FILE: &str = "Settings";
const MAPS_FILE: &str = "Maps";

// 0 would be a black screen, from which it is hard to come back.
const DARKEST: u8 = 8;
const BRIGHTEST: u8 = 255;

const MENU: usize = 4; // the picture that is behind the menu

const NOTE_MAX: usize = 480;
const NUMBER_MAX: usize = 15;

/// The app that a file name belongs to.
fn owner(name: Name) -> Option<Screen> {
    let own = [(CONTACTS_FILE, Screen::List(CONTACTS)), (CALENDAR_FILE, Screen::Calendar), (MESSAGES_FILE, Screen::List(MESSAGES)), (SETTINGS_FILE, Screen::Settings), (MAPS_FILE, Screen::Map)];
    own.into_iter().find(|(own, _)| own.eq_ignore_ascii_case(name.as_str())).map(|(_, app)| app)
}

/// The app that opens a file.
fn app_for(file: &File) -> Screen {
    let other = if camera::is_photo(file.name.as_str()) { Screen::Photo } else if file.size as usize == DRAWING { Screen::Drawings } else { Screen::Notes };
    owner(file.name).unwrap_or(other)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Screen {
    Home,
    Clock,
    Notes,
    List(usize),
    Contact,
    Edit,
    Files,
    Folder(u8),
    File,
    MoveTo,
    Disk,
    Filesystem,
    Partitions,
    Part, // the one that was chosen
    PartSize, // for it, or for a new one
    Calendar,
    Phone,
    Message,
    Modem, // its settings
    Drawings,
    Draw,
    Map,
    Places, // that were found
    Camera,
    Photo,
    Settings,
    Wifi,
    Time,
    Usb,
    Brightness,
    Themes,
    Passcode, // its settings
    Battery,
    Network, // the one that was chosen
    WifiOptions,
    About,
    Locked,
    Code, // the passcode is asked for
}

#[derive(Clone, Copy)]
enum Action {
    Open(Screen),
    Item(usize),
    New,
    More,
    Edit,
    Key(Key),
    Save,
    Note(usize),
    File(usize),
    OpenFile,
    MoveTo(u8),
    Rename,
    Delete,
    Month(i32),
    Day(i32),
    Dial(u8),
    Erase,
    Call,
    Answer,
    HangUp,
    Tone(u8),
    Speaker,
    Write, // a message
    Modem,
    Ink(usize),
    Clear,
    Part(usize),
    Free(usize), // make a new one there
    Resize,
    Larger(i64), // by so many blocks
    Change(Edit),
    Wifi,
    Search,
    Usb,
    HalfDay,
    Adjust(i64),
    Theme(usize),
    Ask(Step),
    Digit(u8),
    EraseDigit,
    Limit(u8),
    Slow(bool),
    DeepSleep,
    Join(usize),
    Forget,
    Names([u8; 4]), // the server for names
    OwnNames,
    Private(Private),
    Zone(i8),
    SwitchOff(usize),
    CloseMenu,
    Zoom(bool), // in, or out
    Find,
    Locate,
    Place(usize),
    Take,
    Turn, // the other camera
    Photos,
    Leaf(i32), // to an older or newer photo
    Servers,
}

#[derive(Clone, Copy)]
struct Settings {
    wifi: bool,
    half_day: bool, // 1:05 PM instead of 13:05
    adjust: i64,    // seconds to add to the clock chip's time
    usb: bool,      // debugging
    brightness: u8,
    theme: u8,
    passcode: Option<[u8; DIGITS]>,
    limit: u8, // charge up to this many percent
    slow: bool, // with less current
    zone: Option<i8>, // local time is this many quarters of an hour later than UTC
    network: Option<Target>,
    names: [u8; 4], // the server for names, or zeros for the network's
    private: Private,
    mark: [u8; MARK], // see wifi.rs
    failed: u8, // suspends since the last one that woke
    modem: bool,
    order: [u8; APPS.len()], // of the tiles, see home.rs
}

impl Settings {
    const DEFAULT: Settings = Settings {
        wifi: false,
        half_day: false,
        adjust: 0,
        usb: false,
        brightness: 128,
        theme: 0,
        passcode: None,
        limit: 100,
        slow: false,
        zone: None,
        network: None,
        names: [0; 4],
        private: Private::Fixed,
        mark: [0; MARK],
        failed: 0,
        modem: false,
        order: [0; APPS.len()],
    };
    /// The bytes in the file: Wi-Fi, 12 hours, 8 of `adjust`, USB, brightness, theme, passcode on, passcode,
    /// charge limit, slowly, time zone (100 is UTC), network (see `Target`), its name and secret,
    /// server for names, which address (see `Private`), mark, failed suspends, modem, order of the apps.
    const SIZE: usize = Settings::FAILED + 2 + APPS.len();
    const FAILED: usize = Settings::NAMES + 5 + MARK;
    const NAMES: usize = 18 + DIGITS + 32 + wifi::SECRET;

    fn from_file(data: &[u8]) -> Settings {
        Settings {
            wifi: data[0] != 0,
            half_day: data[1] != 0,
            adjust: i64::from_le_bytes(core::array::from_fn(|i| data[2 + i])),
            usb: data[10] != 0,
            brightness: if data[11] == 0 { Settings::DEFAULT.brightness } else { data[11].max(DARKEST) },
            theme: data[12] % THEMES.len() as u8,
            passcode: (data[13] != 0).then(|| core::array::from_fn(|i| data[14 + i])),
            limit: if data[18] == 0 { Settings::DEFAULT.limit } else { data[18].clamp(50, 100) },
            slow: data[19] != 0,
            zone: (44..=156).contains(&data[20]).then(|| (data[20] as i32 - 100) as i8),
            network: Target::new(data[21], &data[22..Settings::NAMES]),
            names: core::array::from_fn(|i| data[Settings::NAMES + i]),
            private: Private::from(data[Settings::NAMES + 4]),
            mark: core::array::from_fn(|i| data[Settings::NAMES + 5 + i]),
            failed: data[Settings::FAILED],
            modem: data[Settings::FAILED + 1] != 0,
            order: core::array::from_fn(|i| data[Settings::FAILED + 2 + i]),
        }
    }

    fn to_file(self, data: &mut [u8]) {
        data[..2].copy_from_slice(&[self.wifi as u8, self.half_day as u8]);
        data[2..10].copy_from_slice(&self.adjust.to_le_bytes());
        data[10..14].copy_from_slice(&[self.usb as u8, self.brightness, self.theme, self.passcode.is_some() as u8]);
        data[14..18].copy_from_slice(&self.passcode.unwrap_or_default());
        data[18..20].copy_from_slice(&[self.limit, self.slow as u8]);
        data[20..Settings::SIZE].fill(0);
        data[20] = self.zone.map_or(0, |zone| (zone as i32 + 100) as u8);
        data[Settings::NAMES..Settings::NAMES + 4].copy_from_slice(&self.names);
        data[Settings::NAMES + 4] = self.private as u8;
        data[Settings::NAMES + 5..Settings::FAILED].copy_from_slice(&self.mark);
        data[Settings::FAILED..Settings::FAILED + 2].copy_from_slice(&[self.failed, self.modem as u8]);
        data[Settings::FAILED + 2..Settings::SIZE].copy_from_slice(&self.order);
        if let Some(network) = &self.network {
            data[21] = network.kind();
            data[22..54].copy_from_slice(&network.name);
            data[54..Settings::NAMES].copy_from_slice(&network.secret);
        }
    }
}

/// What the bar at the top shows: the percent and if there is a cable; a connection.
type Status = (Option<(u8, bool)>, bool);

/// What the open form is for.
#[derive(Clone, Copy, PartialEq)]
enum Subject {
    Note,
    Item,
    Rename,
    Password,
    Address, // to search for
    Servers, // for maps
    Names, // the server for names
    Message,
}

struct Gui {
    screen: Screen,
    message: &'static str,
    now: Option<usize>, // local time in seconds since 1970
    pressed: Option<(Rect, Action)>,
    lifted: Option<Lifted>, // a tile of the home screen
    lists: [List; 3],
    list: usize, // the list and item (None: a new one) being used
    item: Option<usize>,
    page: usize,
    file: Name, // being used; NONE for a new note or drawing
    form: Option<Form>,
    subject: Subject,
    back: Screen, // where to go after the form or drawing
    sure: bool,  // delete was tapped once
    month: Date, // its first day
    day: Date,
    number: Text,
    phone: Phone,
    ink: usize,
    pen: Option<(i32, i32)>,
    sliding: bool, // a finger moves the brightness
    drawn: bool, // the drawing is not saved yet
    settings: Settings,
    unsaved: bool, // settings
    status: Status, // as it was drawn last
    network: Option<Network>, // whose password is asked for
    networks: [Option<Network>; NETWORKS], // as they are listed: the driver's list changes by itself
    list_wanted: Option<u32>, // the user wants a new one: how many there were then
    synced: u32, // see `wifi::Shared::syncs`
    menu: bool, // over everything else: restart or switch off
    lock: Lock,
    map: Map,
    camera: Camera,
    part: Option<usize>, // None: a new one
    space: Part, // where it may be
    wanted: u32, // its blocks
}

/// The first line of a text as a file name, without what the disk does not allow.
fn file_name(text: &str) -> Name {
    let line = text.trim().split('\n').next().unwrap_or("");
    let mut clean = Text::EMPTY;
    for c in line.bytes().filter(|c| !b"\"*<>?|".contains(c)).take(NAME) {
        clean.push(if FORBIDDEN.contains(&c) { b'-' } else { c });
    }
    match clean.as_str().trim() {
        "" | "." | ".." => Name::new("Note"),
        name => Name::new(name),
    }
}

fn day_prefix(d: Date) -> Text {
    Text::new(format_args!("{:04}-{:02}-{:02} ", d.year, d.month, d.day))
}

impl Gui {
    /// Items of the current list that belong on the screen.
    fn items(&self) -> impl Iterator<Item = (usize, &Text)> {
        let day = if self.list == EVENTS { day_prefix(self.day) } else { Text::EMPTY };
        self.lists[self.list].items().iter().enumerate().filter(move |(_, t)| t.as_str().starts_with(day.as_str()))
    }

    fn today(&self) -> Option<Date> {
        self.now.map(|now| Date::from_days((now / DAY) as i32))
    }

    fn open(&mut self, screen: Screen) {
        self.save_settings();
        if self.screen == Screen::Map && screen != Screen::Map {
            self.close_map();
        }
        if screen != Screen::Camera {
            self.close_camera();
        }
        (self.form, self.page) = (None, 0);
        match screen {
            Screen::List(list) => {
                self.list = list;
                if list == MESSAGES {
                    self.phone.unread = 0;
                }
            }
            Screen::Phone => self.phone.missed = 0,
            // Coming back from a day keeps the month.
            Screen::Calendar if self.screen != Screen::List(EVENTS) => {
                self.month = self.today().unwrap_or(self.month).add_months(0);
            }
            Screen::Map => self.map.wish(),
            Screen::Camera => self.open_camera(),
            Screen::Wifi => {
                self.networks = [None; NETWORKS];
                self.list_networks();
            }
            Screen::Network => self.look(),
            _ => {}
        }
        self.screen = screen;
        self.draw_all();
    }

    fn edit(&mut self, subject: Subject, back: Screen, fields: [Field; 2]) {
        if self.screen == Screen::Map {
            self.close_map();
        }
        (self.subject, self.back, self.form) = (subject, back, Some(Form::new(fields)));
        self.screen = Screen::Edit;
        self.draw_all();
    }

    /// Edit a contact or an event.
    fn edit_item(&mut self, item: Option<usize>) {
        self.item = item;
        let text = item.map_or(Text::EMPTY, |i| self.lists[self.list].items()[i]);
        let fields = if self.list == CONTACTS {
            let (name, number) = text.as_str().split_once('\n').unwrap_or((text.as_str(), ""));
            [Field::new("Name", 1, 26, name), Field::new("Number", 1, 26, number).digits()]
        } else {
            let event = text.as_str().get(day_prefix(self.day).as_str().len()..).unwrap_or("");
            [Field::new("What is planned?", 5, NOTE_MAX, event), Field::NONE]
        };
        self.edit(Subject::Item, Screen::List(self.list), fields);
    }

    /// Edit the note `self.file`, or a new one.
    fn edit_note(&mut self, back: Screen) {
        let size = if self.file == Name::NONE { Some(0) } else { store::load(self.file.as_str()) };
        let text = match size {
            Some(size @ 0..=NOTE_MAX) => core::str::from_utf8(&store::buffer()[..size]).ok(),
            _ => None,
        };
        // Never open what could not be saved again as it was.
        let Some(text) = text else {
            self.message = "This file cannot be opened";
            return self.draw_all();
        };
        self.edit(Subject::Note, back, [Field::new("Text", 15, NOTE_MAX, text), Field::NONE]);
    }

    /// Open the drawing `self.file`, or an empty one.
    fn edit_drawing(&mut self, back: Screen) {
        (self.back, self.drawn) = (back, false);
        if self.file == Name::NONE {
            fill(CANVAS, 0);
        } else if !paint::load_drawing(self.file.as_str()) {
            self.message = "This file cannot be opened";
            return self.draw_all();
        }
        self.open(Screen::Draw);
    }

    fn save_drawing(&mut self) {
        if self.drawn {
            let name = if self.file == Name::NONE { self.free_name("Drawing") } else { self.file };
            self.drawn = !paint::save_drawing(name.as_str());
            self.report(!self.drawn);
        }
        if self.drawn { self.draw_all() } else { self.open(self.back) }
    }

    /// The file being used, if it is still there.
    fn current(&self) -> Option<&'static File> {
        store::find(self.file)
    }

    fn act(&mut self, action: Action) {
        let sure = take(&mut self.sure);
        self.message = "";
        match action {
            Action::Open(screen) => self.open(screen),
            Action::Item(i) if self.list == CONTACTS => {
                self.item = Some(i);
                self.open(Screen::Contact);
            }
            Action::Item(i) if self.list == MESSAGES => {
                self.item = Some(i);
                self.open(Screen::Message);
            }
            Action::Item(i) => self.edit_item(Some(i)),
            Action::Note(i) => {
                self.file = store::file(i).name;
                if self.screen == Screen::Notes { self.edit_note(Screen::Notes) } else { self.edit_drawing(Screen::Drawings) }
            }
            Action::New if self.screen == Screen::Drawings => {
                self.file = Name::NONE;
                self.edit_drawing(Screen::Drawings);
            }
            Action::New if self.screen == Screen::Notes => {
                self.file = Name::NONE;
                self.edit_note(Screen::Notes);
            }
            Action::New if self.list == MESSAGES => self.write_message("", "", Screen::List(MESSAGES)),
            Action::New => self.edit_item(None),
            Action::More => {
                self.page = if self.row_count() > (self.page + 1) * self.page_rows() { self.page + 1 } else { 0 };
                self.draw_all();
            }
            Action::Edit => self.edit_item(self.item),
            Action::Key(key) => {
                let Some(form) = &mut self.form else { return };
                match form.press(key) {
                    Change::Done => self.save_form(),
                    Change::Text if !sure => form.draw(),
                    _ => self.draw_all(),
                }
            }
            Action::Save if self.screen == Screen::Draw => self.save_drawing(),
            Action::Save => self.save_form(),
            Action::File(i) => {
                self.file = store::file(i).name;
                self.open(Screen::File);
            }
            Action::OpenFile => match self.current().map(app_for) {
                None | Some(Screen::Notes) => self.edit_note(self.folder()),
                Some(Screen::Drawings) => self.edit_drawing(self.folder()),
                Some(Screen::Photo) => self.open_photo(self.file, self.folder()),
                Some(app) => self.open(app),
            },
            Action::MoveTo(folder) => {
                self.report(store::move_to(self.file.as_str(), folder));
                self.open(Screen::File);
            }
            Action::Rename => {
                let name = self.file;
                self.edit(Subject::Rename, Screen::File, [Field::new("New name", 3, NAME, name.as_str()), Field::NONE]);
            }
            Action::Delete if sure => self.delete(),
            Action::Delete => {
                self.sure = true;
                self.draw_all();
            }
            Action::Month(n) => {
                self.month = self.month.add_months(n);
                self.draw_all();
            }
            Action::Day(day) => {
                self.day = Date { day, ..self.month };
                self.open(Screen::List(EVENTS));
            }
            Action::Dial(c) => {
                if self.number.as_str().len() < NUMBER_MAX {
                    self.number.push(c);
                }
                self.draw_number();
            }
            Action::Erase => {
                self.number.pop();
                self.draw_number();
            }
            Action::Call => {
                let item = self.item.and_then(|i| self.lists[self.list].items().get(i).copied()).unwrap_or(Text::EMPTY);
                match self.screen {
                    Screen::Contact => self.call(item.line(1)),
                    Screen::Message => self.call(phone::Message::new(&item).number),
                    _ => self.call_or_unlock(),
                }
            }
            Action::Answer => self.answer(),
            Action::HangUp => self.hang_up(),
            Action::Tone(digit) => self.tone(digit),
            Action::Speaker => self.speaker(!l5os::modem::shared().speaker()),
            Action::Write => {
                let Some(item) = self.item.and_then(|i| self.lists[self.list].items().get(i).copied()) else { return };
                if self.screen == Screen::Contact {
                    return self.write_message(item.line(1), "", Screen::Contact);
                }
                // One that was not sent is there again.
                let message = phone::Message::new(&item);
                self.write_message(message.number, if message.kind == b'x' { message.text } else { "" }, Screen::List(MESSAGES));
            }
            Action::Modem => {
                self.settings.modem = !self.settings.modem;
                self.change_settings();
            }
            Action::Ink(i) => {
                self.ink = i;
                self.draw_buttons();
            }
            Action::Clear => {
                fill(CANVAS, 0);
                self.drawn = self.file != Name::NONE;
                self.draw_buttons();
            }
            Action::Part(i) => {
                self.part = Some(i);
                self.open(Screen::Part);
            }
            Action::Free(i) => {
                let Some(free) = store::parts().and_then(|parts| parts.free().nth(i)) else { return };
                (self.part, self.space, self.wanted) = (None, free, free.blocks);
                self.open(Screen::PartSize);
            }
            Action::Resize => {
                let Some((now, room)) = self.part.and_then(|i| store::parts().and_then(|parts| parts.all[i].zip(parts.room(i)))) else { return };
                (self.space, self.wanted) = (room, now.blocks);
                self.open(Screen::PartSize);
            }
            Action::Larger(blocks) => {
                self.wanted = (self.wanted as i64 + blocks).clamp(LEAST as i64, self.space.blocks as i64) as u32;
                self.draw_all();
            }
            Action::Change(what) if sure || matches!(what, Edit::New(_)) => self.change_parts(what),
            Action::Change(_) => {
                self.sure = true;
                self.draw_all();
            }
            Action::Wifi => {
                self.settings.wifi = !self.settings.wifi;
                self.change_settings();
            }
            Action::Search => {
                self.list_wanted = Some(wifi::shared().lists());
                wifi::shared().search();
                rt::notify(WIFI);
            }
            Action::Usb => {
                self.settings.usb = !self.settings.usb;
                self.change_settings();
            }
            Action::HalfDay => {
                self.settings.half_day = !self.settings.half_day;
                self.change_settings();
            }
            Action::Theme(i) => {
                self.settings.theme = i as u8;
                theme::choose(i);
                self.change_settings();
            }
            Action::Ask(step) => self.ask(step),
            Action::Digit(digit) => self.digit(digit),
            Action::EraseDigit => self.erase_digit(),
            Action::Limit(limit) => {
                self.settings.limit = limit;
                self.change_settings();
            }
            Action::DeepSleep => {
                self.settings.failed = 0;
                self.change_settings();
            }
            Action::Slow(slow) => {
                self.settings.slow = slow;
                self.change_settings();
            }
            Action::Join(i) => self.choose_network(i),
            Action::Forget => {
                self.settings.network = None;
                self.change_settings();
                self.open(Screen::Wifi);
            }
            Action::Names(names) => {
                self.settings.names = names;
                self.change_settings();
            }
            Action::OwnNames => {
                let [a, b, c, d] = self.settings.names;
                let now = Text::new(format_args!("{a}.{b}.{c}.{d}"));
                let start = if self.has_own_names() { now.as_str() } else { "" };
                self.edit(Subject::Names, Screen::WifiOptions, [Field::new("DNS server, like 192.168.1.1", 1, 15, start).digits(), Field::NONE]);
            }
            Action::Private(private) => {
                self.settings.private = private;
                self.change_settings();
            }
            Action::SwitchOff(what) => self.switch_off(what),
            Action::CloseMenu => self.close_menu(),
            Action::Zoom(closer) => self.zoom(if closer { 2.0 } else { 0.5 }),
            Action::Locate => self.locate(),
            Action::Take => self.take_photo(),
            Action::Turn => self.turn_camera(),
            Action::Photos => self.open_photos(),
            Action::Leaf(step) => self.turn_page(step),
            Action::Find => self.edit(Subject::Address, Screen::Map, [Field::new("Address or place", 2, 80, ""), Field::NONE]),
            Action::Place(i) => self.go_to(i),
            Action::Servers => self.edit_servers(),
            Action::Zone(quarters) => {
                let zone = self.settings.zone.unwrap_or(0) + quarters;
                if (-48..=56).contains(&zone) {
                    self.settings.zone = Some(zone);
                    self.settings.adjust += quarters as i64 * 900;
                    self.now = self.time();
                    self.change_settings();
                }
            }
            Action::Adjust(seconds) => {
                // Another hour is another time zone, once we know the right time.
                if let (Some(zone), 3600 | -3600) = (self.settings.zone, seconds) {
                    let zone = zone + (seconds / 900) as i8;
                    if !(-48..=56).contains(&zone) {
                        return;
                    }
                    self.settings.zone = Some(zone);
                }
                self.settings.adjust += seconds;
                self.now = self.time();
                self.change_settings();
            }
        }
    }

    fn edit_servers(&mut self) {
        let [tiles, search] = self.map.servers;
        let field = |label, text: Text| Field::new(label, 3, 120, text.as_str()).exact();
        self.edit(Subject::Servers, Screen::Settings, [field("Server for the map", tiles), field("Server for the search", search)]);
    }

    /// The files may be others afterwards, with other settings.
    fn change_parts(&mut self, what: Edit) {
        self.save_settings();
        self.draw_working();
        let done = store::change_parts(what);
        self.load_data();
        self.open(Screen::Partitions);
        self.message = if done { "Done" } else { "Not possible: no room, or damaged" };
        self.draw_all();
    }

    /// The folder of the file being used.
    fn folder(&self) -> Screen {
        self.current().map_or(Screen::Files, |f| Screen::Folder(f.folder))
    }

    /// The list on the screen: it changes only when the user wants a new one, or if there is none.
    fn list_networks(&mut self) {
        let lists = wifi::shared().lists();
        if !self.settings.wifi {
            self.networks = [None; NETWORKS];
        } else if self.networks[0].is_none() || self.list_wanted.is_some_and(|before| before != lists) {
            self.networks = [None; NETWORKS];
            self.networks.iter_mut().zip(wifi::shared().networks()).for_each(|(to, network)| *to = Some(network));
            self.list_wanted = None;
            // A finger that is down there now would hit another one.
            if matches!(self.pressed, Some((_, Action::Join(_)))) {
                self.pressed = None;
            }
        }
    }

    /// The Wi-Fi program measures the connection, and then tells us.
    fn look(&self) {
        wifi::shared().look();
        rt::notify(WIFI);
    }

    /// The same screen again with something new on it, without anything that flashes.
    fn draw_again(&mut self) {
        draw_on(MENU); // free: there is no menu now
        self.draw_all();
        if let Some((rect, _)) = self.pressed {
            self.draw_button(rect, true);
        }
        draw_on(0);
        copy(MENU, 0);
    }

    /// A network in the list was tapped.
    fn choose_network(&mut self, i: usize) {
        let Some(network) = self.networks[i] else { return };
        if self.settings.network.is_some_and(|chosen| chosen.name == network.name) {
            return self.open(Screen::Network);
        }
        self.network = Some(network);
        match network.security {
            Security::Open => self.join(&[]),
            Security::Other => {
                self.message = "It has no WPA2: not possible";
                self.draw_all();
            }
            _ => {
                let field = Field::new("Password", 2, 63, "").exact();
                self.edit(Subject::Password, Screen::Wifi, [field, Field::NONE]);
            }
        }
    }

    fn join(&mut self, secret: &[u8]) {
        let Some(Network { name, security, .. }) = self.network else { return };
        let secret = core::array::from_fn(|i| *secret.get(i).unwrap_or(&0));
        self.settings.network = Some(Target { name, secret, security: security.to_save() });
        self.unsaved = true;
        self.switch_drivers();
        self.open(Screen::Wifi);
    }

    /// Store what is in the form. If that fails, it stays open.
    fn save_form(&mut self) {
        if self.subject == Subject::Password {
            let (Some(form), Some(network)) = (&self.form, self.network) else { return };
            let password = form.text(0).as_bytes();
            if password.len() < 8 {
                self.message = "It has at least 8 letters";
                return self.draw_all();
            }
            let mut secret = [0; wifi::SECRET];
            if network.security.to_save() == Security::Wpa3 {
                secret[..password.len()].copy_from_slice(password);
            } else {
                secret[..wpa::KEY].copy_from_slice(&wpa::key(password, wifi::letters(&network.name)));
            }
            return self.join(&secret);
        }
        if self.subject == Subject::Message {
            return self.send_message();
        }
        let Some(form) = &self.form else { return };
        if self.subject == Subject::Address {
            let question = Text::new(format_args!("{}", form.text(0).trim()));
            return if question.is_blank() { self.open(Screen::Map) } else { self.search_place(question.as_str()) };
        }
        if self.subject == Subject::Names {
            let mut parts = form.text(0).trim().split('.').map(|part| part.parse::<u8>().ok());
            let four = [parts.next(), parts.next(), parts.next(), parts.next()];
            let [Some(Some(a)), Some(Some(b)), Some(Some(c)), Some(Some(d)), None] = [four[0], four[1], four[2], four[3], parts.next()] else {
                self.message = "Four numbers from 0 to 255";
                return self.draw_all();
            };
            self.settings.names = [a, b, c, d];
            self.unsaved = true;
            self.switch_drivers();
            return self.open(self.back);
        }
        if self.subject == Subject::Servers {
            self.map.servers = [0, 1].map(|i| Text::new(format_args!("{}", form.text(i).trim())));
            let saved = self.save_map();
            self.load_map(); // an empty line is the usual server
            self.report(saved);
            return self.open(self.back);
        }
        let saved = match self.subject {
            _ if form.text(0).trim().is_empty() && form.text(1).trim().is_empty() => match self.subject {
                Subject::Rename => return,
                Subject::Note if self.file == Name::NONE => true,
                Subject::Item if self.item.is_none() => true,
                _ => return self.delete(), // nothing left of it
            },
            Subject::Note => {
                let text = form.text(0);
                let name = if self.file == Name::NONE { self.free_name(text) } else { self.file };
                store::buffer()[..text.len()].copy_from_slice(text.as_bytes());
                store::save(name.as_str(), DOCUMENTS, text.len())
            }
            Subject::Item if self.list == CONTACTS => {
                self.change_list(Some(Text::new(format_args!("{}\n{}", form.text(0).trim(), form.text(1).trim()))))
            }
            Subject::Item => {
                let day = day_prefix(self.day);
                self.change_list(Some(Text::new(format_args!("{}{}", day.as_str(), form.text(0)))))
            }
            Subject::Rename => {
                let new = file_name(form.text(0));
                let same = new.compare(&self.file).is_eq(); // it may get other capital letters
                if !same && self.is_taken(new) {
                    self.message = "There is a file with this name";
                    return self.draw_all();
                }
                let renamed = store::rename(self.file.as_str(), new);
                if renamed {
                    self.file = new;
                }
                renamed
            }
            Subject::Password | Subject::Address | Subject::Servers | Subject::Names | Subject::Message => return,
        };
        self.report(saved);
        if saved { self.open(self.back) } else { self.draw_all() }
    }

    /// Change, add or (None) remove the current item, on the disk first.
    fn change_list(&mut self, text: Option<Text>) -> bool {
        let mut list = self.lists[self.list];
        match (text, self.item) {
            (Some(text), item) => list.put(item, text),
            (None, Some(i)) => list.remove(i),
            (None, None) => {}
        }
        list.sort();
        let saved = list.save();
        if saved {
            self.lists[self.list] = list;
        }
        saved
    }

    /// Delete the contact, event or file being used.
    fn delete(&mut self) {
        let is_item = matches!(self.screen, Screen::Contact | Screen::Message) || self.screen == Screen::Edit && self.subject == Subject::Item;
        let next = match self.screen {
            Screen::Edit | Screen::Draw | Screen::Photo => self.back,
            Screen::Contact => Screen::List(CONTACTS),
            Screen::Message => Screen::List(MESSAGES),
            _ => self.folder(),
        };
        let deleted = if is_item { self.change_list(None) } else { store::delete(self.file.as_str()) };
        self.report(deleted);
        if deleted {
            self.load_data();
            self.open(next);
        } else {
            self.draw_all();
        }
    }

    fn is_taken(&self, name: Name) -> bool {
        owner(name).is_some() || store::find(name).is_some()
    }

    /// A name for a new note: its first words, with a number if there are more.
    fn free_name(&self, text: &str) -> Name {
        let first = file_name(text);
        let mut name = first;
        for n in 2.. {
            if !self.is_taken(name) {
                break;
            }
            let number = Text::new(format_args!(" {n}"));
            let start = first.as_str();
            let start = start[..start.len().min(NAME - number.as_str().len())].trim_end();
            name = Name::new(Text::new(format_args!("{start}{}", number.as_str())).as_str());
        }
        name
    }

    /// Read again what the apps keep in memory.
    fn load_data(&mut self) {
        self.lists = [CONTACTS_FILE, CALENDAR_FILE, MESSAGES_FILE].map(List::open);
        self.settings = match store::load(SETTINGS_FILE) {
            // Older versions wrote fewer bytes.
            Some(size @ 10..=Settings::SIZE) => {
                let data = &mut store::buffer()[..Settings::SIZE];
                data[size..].fill(0);
                Settings::from_file(data)
            }
            _ => Settings::DEFAULT,
        };
        theme::choose(self.settings.theme as usize);
        rt::call(TOUCH, [self.settings.brightness as usize, 0, 0]);
        self.now = self.time();
        self.switch_drivers();
        self.load_map();
    }

    fn change_settings(&mut self) {
        self.unsaved = true;
        self.switch_drivers();
        self.draw_all();
    }

    fn switch_drivers(&self) {
        battery::shared().want(self.settings.limit, self.settings.slow);
        let shared = wifi::shared();
        if self.settings.mark != [0; MARK] {
            shared.set_mark(&self.settings.mark);
        }
        if shared.names() != self.settings.names {
            shared.set_names(self.settings.names);
            rt::notify(WIFI);
        }
        let other_address = shared.private() != self.settings.private;
        shared.set_private(self.settings.private);
        if other_address || shared.target() != self.settings.network {
            wifi::shared().set_target(self.settings.network.as_ref());
            rt::notify(WIFI);
        }
        if wifi::shared().wanted() != self.settings.wifi {
            wifi::shared().set_wanted(self.settings.wifi);
            rt::notify(WIFI);
        }
        if modem::shared().set_wish(self.modem_wish()) {
            rt::notify(MODEM);
        }
        if log::shared().wanted() != self.settings.usb {
            log::shared().set_wanted(self.settings.usb);
            log::wake();
        }
    }

    /// Local time in seconds since 1970, if there is a clock.
    fn time(&self) -> Option<usize> {
        let chip = rt::call(CLOCK, [0; 3]).filter(|&time| time != 0)?;
        Some((chip as i64).saturating_add(self.settings.adjust).max(0) as usize)
    }

    /// The time came from the internet. The clock chip gets it, so that it stays without Wi-Fi; `adjust` is
    /// then only the time zone.
    fn sync(&mut self) {
        const SET: usize = 3;
        let mark = wifi::shared().mark();
        if self.settings.mark != mark {
            self.settings.mark = mark;
            self.unsaved = true;
            self.save_settings();
        }
        let count = wifi::shared().syncs();
        if count == self.synced {
            return;
        }
        self.synced = count;
        let chip = rt::call(CLOCK, [0; 3]).unwrap_or(0);
        let (utc, at) = wifi::shared().time();
        let utc = (utc + rt::now_us() / 1000 - at + 500) as i64 / 1000;
        // The first time: if the user has set the clock, that tells the time zone.
        let shown = chip as i64 + self.settings.adjust;
        let quarters = (shown - utc + 450).div_euclid(900);
        let guess = if self.settings.adjust != 0 && (-48..=56).contains(&quarters) { quarters as i8 } else { 0 };
        rt::call(CLOCK, [SET, utc as usize, 0]);
        let Some(chip) = rt::call(CLOCK, [0; 3]).filter(|&time| time != 0) else { return };
        let adjust = utc + self.settings.zone.unwrap_or(guess) as i64 * 900 - chip as i64;
        if self.settings.zone.is_none() || adjust.abs_diff(self.settings.adjust) > 1 {
            self.settings.zone = self.settings.zone.or(Some(guess));
            self.settings.adjust = adjust;
            self.unsaved = true;
            self.save_settings();
        }
    }

    /// The power button was held: ask what to do, over what is on the screen.
    fn open_menu(&mut self) {
        if self.lock.is_asleep() {
            self.power_button();
        }
        if !self.is_covered() {
            (self.pressed, self.pen, self.sliding) = (None, None, false);
            self.drop_tile();
            self.drop_lock();
            copy(0, MENU);
            self.menu = true;
            self.draw_menu();
        }
    }

    /// The menu or a call is over everything else.
    fn is_covered(&self) -> bool {
        self.menu || self.phone.shown
    }

    fn close_menu(&mut self) {
        if take(&mut self.menu) {
            copy(MENU, 0);
        }
    }

    fn switch_off(&mut self, what: usize) {
        self.save_settings();
        fill(SCREEN, 0);
        if what == rt::OFF {
            rt::call(TOUCH, [0; 3]);
        }
        println!("gui: {}", if what == rt::OFF { "switching off" } else { "restarting" });
        store::save_log();
        rt::call(POWER_MENU, [0, what, 0]);
        // Still here: that did not work.
        rt::call(TOUCH, [self.settings.brightness as usize, 0, 0]);
        self.close_menu();
    }

    /// Keep the settings when leaving their screen.
    fn save_settings(&mut self) {
        if take(&mut self.unsaved) {
            let saved = self.write_settings();
            self.report(saved);
        }
    }

    fn write_settings(&self) -> bool {
        self.settings.to_file(store::buffer());
        store::save(SETTINGS_FILE, CONFIG, Settings::SIZE)
    }

    fn report(&mut self, saved: bool) {
        self.message = match (saved, store::kind()) {
            (true, Storage::Memory) => "Kept only until power off",
            (true, _) => "",
            (false, Storage::None) => "Not saved: no storage",
            (false, _) => "Could not save",
        };
    }

    /// Paint a line from the last pen position to (x, y).
    fn paint(&mut self, x: i32, y: i32) {
        let (px, py) = self.pen.unwrap_or((x, y));
        let steps = ((x - px).abs().max((y - py).abs()) / 4).max(1);
        for i in 1..=steps {
            let (cx, cy) = (px + (x - px) * i / steps, py + (y - py) * i / steps);
            fill(Rect::new(cx - 6, cy - 6, 12, 12).clip(&CANVAS), view::INKS[self.ink]);
        }
        self.pen = Some((x, y));
        self.drawn = true;
    }

    /// The slider follows the finger, and the screen follows the slider.
    fn slide(&mut self, x: i32) {
        let range = (BRIGHTEST - DARKEST) as i32;
        let part = (x - view::SLIDER.x).clamp(0, view::SLIDER.w);
        let level = DARKEST + (part * range / view::SLIDER.w) as u8;
        if level != self.settings.brightness {
            self.settings.brightness = level;
            self.unsaved = true;
            rt::call(TOUCH, [level as usize, 0, 0]);
            self.draw_slider();
        }
    }

    /// Wait until the finger that is down here has stayed for a while. False if it went away.
    fn is_held(&mut self, x: i32, y: i32) -> bool {
        const HELD: u64 = 600_000; // microseconds
        const NEAR: i32 = 40; // a finger never lies quite still
        let end = rt::now_us() + HELD;
        while rt::now_us() < end {
            let Some(t) = next_touch() else { continue };
            if t.kind != Kind::Move || (t.x - x).abs().max((t.y - y).abs()) > NEAR {
                self.touch(t);
                return false;
            }
        }
        true
    }

    /// A key that deletes one letter deletes all of them when it is held.
    fn erase_all(&mut self, action: Action) {
        match action {
            Action::Erase => {
                self.number = Text::EMPTY;
                self.draw_number();
            }
            Action::EraseDigit => {
                self.lock.digits = 0;
                self.draw_code();
            }
            _ => {
                let Some(form) = &mut self.form else { return };
                if !form.erase() {
                    return;
                }
                form.draw();
            }
        }
        if let Some((rect, _)) = self.pressed.take() {
            self.draw_button(rect, false);
        }
    }

    fn touch(&mut self, t: Touch) {
        if self.screen == Screen::Map && !self.is_covered() && self.pressed.is_none() && (t.kind != Kind::Down || map::AREA.contains(t.x, t.y)) {
            return self.map_touch(t);
        }
        if self.screen == Screen::Photo && !self.is_covered() && self.pressed.is_none() && (t.kind != Kind::Down || camera::AREA.contains(t.x, t.y)) {
            return self.photo_touch(t.kind, t.x, t.y);
        }
        match t.kind {
            Kind::Down => {
                let mut hit = None;
                self.buttons(&mut |rect, _, action| {
                    if rect.contains(t.x, t.y) {
                        hit = Some((rect, action));
                    }
                });
                self.pressed = hit;
                if self.is_covered() && hit.is_none() {
                    return;
                }
                if let Some((rect, action)) = hit {
                    self.draw_button(rect, true);
                    if matches!(action, Action::Erase | Action::EraseDigit | Action::Key(Key::Delete)) {
                        if self.is_held(t.x, t.y) {
                            self.erase_all(action);
                        }
                    } else if let (Screen::Home, false, Action::Open(app)) = (self.screen, self.is_covered(), action) {
                        if self.is_held(t.x, t.y) {
                            self.lift(app, t.x, t.y);
                        }
                    }
                } else if self.screen == Screen::Draw && CANVAS.contains(t.x, t.y) {
                    if take(&mut self.sure) {
                        self.draw_buttons();
                    }
                    self.paint(t.x, t.y);
                } else if self.screen == Screen::Camera && camera::AREA.contains(t.x, t.y) {
                    l5os::camera::shared().focus();
                } else if self.screen == Screen::Locked {
                    self.hold(t.y);
                } else if self.screen == Screen::Brightness && view::SLIDER.contains(t.x, t.y) {
                    self.sliding = true;
                    self.slide(t.x);
                }
            }
            Kind::Move if self.screen == Screen::Locked && !self.is_covered() => self.push(t.y),
            Kind::Up if self.screen == Screen::Locked && !self.is_covered() => self.let_go(),
            Kind::Move if self.lifted.is_some() => self.move_tile(t.x, t.y),
            Kind::Up if self.lifted.is_some() => self.drop_tile(),
            Kind::Move if self.sliding => self.slide(t.x),
            Kind::Move if self.pen.is_some() => self.paint(t.x, t.y),
            Kind::Move => {}
            // Only the map needs two fingers. A line would jump between them.
            Kind::Second | Kind::SecondUp => self.pen = None,
            Kind::Up => {
                (self.pen, self.sliding) = (None, false);
                if let Some((rect, action)) = self.pressed.take() {
                    self.draw_button(rect, false);
                    if rect.contains(t.x, t.y) {
                        self.act(action);
                    }
                }
            }
        }
    }

    fn status(&self) -> Status {
        let connected = wifi::shared().link().0 == wifi::Link::Connected;
        (battery::shared().get().map(|b| (b.percent, b.plugged())), connected)
    }

    /// Once a second, if there is a clock.
    fn tick(&mut self) {
        let before = self.now;
        self.now = self.time();
        let status = self.status();
        let changed = status != core::mem::replace(&mut self.status, status);
        if changed && self.screen != Screen::Locked {
            self.draw_status();
        }
        let passed = |seconds| before.map(|t| t / seconds) != self.now.map(|t| t / seconds);
        match self.screen {
            Screen::Clock | Screen::Time => self.draw_time(),
            Screen::Home if passed(60) => self.draw_time(),
            Screen::Locked if (passed(60) || changed) && !self.lock.is_held() => self.show_lock(),
            Screen::Battery => self.draw_battery(),
            Screen::Code => self.wait_over(),
            Screen::Network => self.look(),
            Screen::Calendar if passed(DAY) => self.draw_all(),
            // It may try again now.
            Screen::Map => {
                self.map_news();
                self.follow_place();
                rt::notify(MAPS);
            }
            Screen::Camera => rt::notify(CAMERA), // it checks that pictures come
            _ => {}
        }
    }
}

fn init() -> Gui {
    let start = Date { year: 2026, month: 12, day: 1 }; // for a phone without a clock
    let mut gui = Gui {
        screen: Screen::Home,
        message: "",
        now: None,
        pressed: None,
        lifted: None,
        lists: [List::EMPTY; 3],
        list: CONTACTS,
        item: None,
        page: 0,
        file: Name::NONE,
        form: None,
        subject: Subject::Note,
        back: Screen::Home,
        sure: false,
        month: start,
        day: start,
        number: Text::EMPTY,
        phone: Phone::NEW,
        settings: Settings::DEFAULT,
        ink: 0,
        pen: None,
        sliding: false,
        drawn: false,
        unsaved: false,
        status: Status::default(),
        network: None,
        networks: [None; NETWORKS],
        list_wanted: None,
        synced: 0,
        menu: false,
        lock: Lock::NEW,
        map: Map::NEW,
        camera: Camera::NEW,
        part: None,
        space: Part::default(),
        wanted: 0,
    };
    gui.load_data();
    gui.show_lock();
    println!("gui: ready");
    gui
}

fn notified(gui: &mut Gui, ch: usize) {
    if ch == USB {
        if let Some((id, what)) = control::asked() {
            gui.command(id, what);
        }
        if log::shared().take_save() {
            store::save_log();
        }
    }
    if ch == WIFI {
        gui.sync();
    }
    if ch == MODEM {
        gui.phone_news();
    }
    if ch == POWER_BUTTON {
        gui.close_menu();
        gui.power_button();
    }
    if ch == POWER_MENU {
        gui.open_menu();
    }
    if gui.lock.is_asleep() {
        while next_touch().is_some() {} // too late
        if ch == CLOCK {
            gui.take_message(); // if it could not be saved before
            gui.wait_to_suspend();
        }
        return;
    }
    if ch == CLOCK {
        gui.take_message();
        if gui.phone.shown { gui.draw_call_time() } else if !gui.menu { gui.tick() }
    }
    if gui.is_covered() {
        // Nothing is drawn below it.
    } else if ch == WIFI && matches!(gui.screen, Screen::Wifi | Screen::Network | Screen::WifiOptions) {
        gui.list_networks();
        gui.draw_again();
    } else if ch == USB && gui.screen == Screen::Usb {
        gui.draw_all();
    } else if ch == MAPS {
        gui.map_news();
    } else if ch == CAMERA {
        gui.camera_news();
    }
    while let Some(t) = next_touch() {
        gui.touch(t);
    }
    gui.follow();
    gui.follow_map();
    gui.follow_tile();
}

pd!(init, notified);
