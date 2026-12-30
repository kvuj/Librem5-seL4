//! The maps app: fingers move a picture that the maps program has drawn before, so it follows them at
//! once. When a part of it is missing or too coarse, that program draws a new one.

use crate::text::Text;
use crate::{Gui, Screen, CONFIG, GPS, MAPS, MAPS_FILE};
use core::mem::take;
use l5os::gfx::{fill, stretch, text, Rect};
use l5os::gps;
use l5os::input::{Kind, Touch};
use l5os::map::{root, View};
use l5os::maps::{self, shared, State, CLOSEST, FARTHEST, SEEN};
use l5os::places::place;
use l5os::rt::{notify, now_us};
use l5os::store;
use l5os::theme::theme;

pub const AREA: Rect = Rect::new(0, 120, SEEN.0 as i32, SEEN.1 as i32);
const NOTHING: u32 = 0xdedbd5; // where there is no picture yet
const HERE: u32 = 0x1a73e8;

/// The server for tiles. The one for addresses is the user's choice, see README.md.
const SERVERS: [&str; 2] = ["vector.openstreetmap.org", "photon.komoot.io"];

type Point = (f64, f64);

pub struct Map {
    view: View,
    fingers: [Option<Point>; 2],
    moved: bool, // and not shown yet
    shown: (u32, u64), // which picture, and when
    pin: Option<Point>,
    here: Option<Point>, // where the phone is
    waiting: bool, // go there as soon as it is known
    pub servers: [Text; 2],
    saved: Option<View>, // as it is in the file
}

impl Map {
    pub const NEW: Map = Map {
        // Europe.
        view: View { x: 0.52, y: 0.335, size: 9000.0 },
        fingers: [None; 2],
        moved: false,
        shown: (0, 0),
        pin: None,
        here: None,
        waiting: false,
        servers: [Text::EMPTY; 2],
        saved: None,
    };

    /// Keep the map on the screen.
    fn limit(&mut self) {
        let view = &mut self.view;
        view.size = view.size.clamp(FARTHEST, CLOSEST);
        let half = SEEN.1 as f64 / 2.0 / view.size;
        (view.x, view.y) = (view.x.clamp(0.0, 1.0), view.y.clamp(half, 1.0 - half));
    }

    /// What is at `from` on the screen goes to `to`, and becomes so much larger.
    fn change(&mut self, from: Point, to: Point, larger: f64) {
        let middle = (AREA.x as f64 + AREA.w as f64 / 2.0, AREA.y as f64 + AREA.h as f64 / 2.0);
        let view = &mut self.view;
        let size = (view.size * larger).clamp(FARTHEST, CLOSEST);
        view.x += (from.0 - middle.0) / view.size - (to.0 - middle.0) / size;
        view.y += (from.1 - middle.1) / view.size - (to.1 - middle.1) / size;
        view.size = size;
        self.moved = true;
        self.limit();
    }

    /// One of the fingers is somewhere else now.
    fn finger(&mut self, which: usize, to: Point) {
        let before = self.fingers;
        self.fingers[which] = Some(to);
        let Some(from) = before[which] else { return };
        match before[1 - which] {
            None => self.change(from, to, 1.0),
            Some(other) => {
                let middle = |a: Point| ((a.0 + other.0) / 2.0, (a.1 + other.1) / 2.0);
                let far = |a: Point| {
                    let (x, y) = ((a.0 - other.0) as f32, (a.1 - other.1) as f32);
                    root(x * x + y * y).max(40.0) as f64
                };
                self.change(middle(from), middle(to), far(to) / far(from));
            }
        }
    }

    /// Tell the maps program what should be on the screen.
    pub fn wish(&self) {
        shared().set_open(self.fingers[1].is_none());
        shared().wish(&self.view, self.pin);
        notify(MAPS);
    }

    /// The part of the last picture that belongs on the screen, and the phone's place on it.
    fn show(&mut self) {
        self.show_picture();
        let Some((x, y)) = self.here else { return };
        let (x, y) = ((x - self.view.x) * self.view.size + AREA.w as f64 / 2.0, (y - self.view.y) * self.view.size + AREA.h as f64 / 2.0);
        if (0.0..AREA.w as f64).contains(&x) && (0.0..AREA.h as f64).contains(&y) {
            for (radius, color) in [(16, 0xffffff), (11, HERE)] {
                for line in -radius..=radius {
                    let half = root((radius * radius - line * line) as f32) as i32;
                    fill(Rect::new(AREA.x + x as i32 - half, AREA.y + y as i32 + line, 2 * half + 1, 1).clip(&AREA), color);
                }
            }
        }
    }

    fn show_picture(&mut self) {
        self.shown.1 = now_us();
        let Some((picture, count, drawn)) = shared().picture() else { return fill(AREA, NOTHING) };
        self.shown.0 = count;
        let (w, h) = (maps::WIDTH, maps::HEIGHT);
        let step = drawn.size / self.view.size;
        let corner = |view: f64, drawn_at: f64, seen: usize, all: usize| {
            let at = (view - drawn_at) * drawn.size + all as f64 / 2.0 - seen as f64 / 2.0 * step;
            (at.clamp(-1e9, 1e9) * 65536.0) as i64
        };
        let mut from = (corner(self.view.x, drawn.x, SEEN.0, w), corner(self.view.y, drawn.y, SEEN.1, h));
        if step == 1.0 {
            // Whole pixels, or lines would tremble.
            from = (from.0 + 0x8000 & !0xffff, from.1 + 0x8000 & !0xffff);
        }
        stretch(AREA, picture, (w as i32, h as i32), from, ((step * 65536.0) as i64).max(1), NOTHING);
    }
}

impl Gui {
    pub fn map_touch(&mut self, t: Touch) {
        let to = (t.x as f64, t.y as f64);
        let map = &mut self.map;
        match t.kind {
            Kind::Down => map.fingers = [Some(to), None],
            Kind::Move if map.fingers[0].is_some() => map.finger(0, to),
            Kind::Second if map.fingers[0].is_some() => map.finger(1, to),
            // Go on with the finger that is left, wherever that is.
            Kind::SecondUp if map.fingers[1].is_some() => {
                map.fingers = [None, None];
                map.fingers[0] = Some(to);
                map.moved = true;
            }
            Kind::Up if take(&mut map.fingers[0]).is_some() => {
                map.fingers[1] = None;
                map.moved = true;
            }
            _ => {}
        }
    }

    /// After all touches that have come together: not more often than the screen can show it.
    pub fn follow_map(&mut self) {
        const FRAME: u64 = 14_000; // microseconds
        let map = &mut self.map;
        if map.moved && (map.fingers[0].is_none() || now_us() > map.shown.1 + FRAME) {
            map.moved = false;
            map.show();
            map.wish();
        }
    }

    /// The buttons for one hand: with a small animation, like the lock screen's.
    pub fn zoom(&mut self, larger: f64) {
        let middle = (AREA.x as f64 + AREA.w as f64 / 2.0, AREA.y as f64 + AREA.h as f64 / 2.0);
        const STEPS: usize = 8;
        // The eighth root of 2, or of 1/2.
        let step = if larger > 1.0 { 1.090_507_732_665_257_7 } else { 0.917_004_043_204_671_2 };
        for _ in 0..STEPS {
            let next = now_us() + 16_000;
            self.map.change(middle, middle, step);
            self.map.show();
            while now_us() < next {}
        }
        self.map.moved = false;
        self.map.wish();
    }

    /// Switch the GPS on, and go to the phone's place now or when it is known.
    pub fn locate(&mut self) {
        gps::shared().set_wanted(true);
        notify(GPS);
        self.map.waiting = true;
        self.follow_place();
        self.draw_map_state();
    }

    /// Once a second while the map is open.
    pub fn follow_place(&mut self) {
        let fix = gps::shared().get().1.fix.filter(|_| gps::shared().wanted());
        let here = fix.map(|fix| place(fix.north, fix.east));
        let map = &mut self.map;
        let moved = here != core::mem::replace(&mut map.here, here);
        if let (Some((x, y)), true) = (here, map.fingers[0].is_none() && map.waiting) {
            const STREETS: f64 = 2e7;
            map.waiting = false;
            map.view = View { x, y, size: map.view.size.max(STREETS) };
            map.limit();
            map.wish();
            map.show();
        } else if moved {
            map.show();
        }
    }

    /// When the map is left, or the phone sleeps.
    pub fn stop_gps(&mut self) {
        if gps::shared().wanted() {
            gps::shared().set_wanted(false);
            notify(GPS);
        }
        (self.map.here, self.map.waiting) = (None, false);
    }

    /// The whole screen is drawn again.
    pub fn draw_map(&mut self) {
        self.map.show();
        text(208, 1250, 3, theme().dim, "\x7f OpenStreetMap contributors");
        self.draw_map_state();
    }

    pub fn draw_map_state(&self) {
        let gps = gps::shared();
        let text_now = match (shared().state(), gps.get()) {
            (State::Ready, (0, _)) if gps.wanted() => Text::new(format_args!("The GPS starts")),
            (State::Ready, (_, news)) if gps.wanted() => match news.fix {
                Some(fix) => Text::new(format_args!("You are here, within {} m", fix.meters)),
                None => Text::new(format_args!("Looking for satellites: {} heard", news.heard)),
            },
            (state, _) => map_state(state),
        };
        fill(Rect::new(40, 94, 640, 26), theme().bg);
        text(40, 94, 3, theme().warning, text_now.as_str());
    }

    /// The maps program has something new: a picture, places, or trouble.
    pub fn map_news(&mut self) {
        match self.screen {
            Screen::Map => {
                if shared().picture().is_some_and(|picture| picture.1 != self.map.shown.0) {
                    self.map.show();
                }
                self.draw_map_state();
            }
            Screen::Places => self.draw_all(),
            _ => {}
        }
    }

    /// Look for an address.
    pub fn search_place(&mut self, question: &str) {
        shared().ask(question);
        notify(MAPS);
        self.open(Screen::Places);
    }

    /// One of the places that were found.
    pub fn go_to(&mut self, i: usize) {
        let Some(Ok(places)) = shared().places() else { return };
        let Some(place) = places.get(i) else { return };
        // All of it, but not closer than some streets.
        let size = (SEEN.0 as f64 * 0.8 / place.extent.max(1e-9)).min(6e7);
        self.map.view = View { x: place.x, y: place.y, size };
        self.map.pin = Some((place.x, place.y));
        self.map.limit();
        self.open(Screen::Map);
    }

    /// The file has a line for each server, then the view in whole numbers.
    pub fn load_map(&mut self) {
        let mut lines = Text::EMPTY;
        if let Some(size) = store::load(MAPS_FILE) {
            store::buffer()[..size].iter().for_each(|&c| lines.push(c));
        }
        let servers = [lines.line(0).trim(), lines.line(1).trim()];
        self.map.servers = core::array::from_fn(|i| Text::new(format_args!("{}", if servers[i].is_empty() { SERVERS[i] } else { servers[i] })));
        let mut numbers = lines.line(2).split(' ').map(|number| number.parse::<u64>().ok());
        if let (Some(Some(x)), Some(Some(y)), Some(Some(size))) = (numbers.next(), numbers.next(), numbers.next()) {
            self.map.view = View { x: x as f64 / SCALE, y: y as f64 / SCALE, size: size as f64 };
            self.map.limit();
        }
        self.map.saved = Some(self.map.view);
        self.set_map_servers();
    }

    fn set_map_servers(&self) {
        shared().set_servers([self.map.servers[0].as_str(), self.map.servers[1].as_str()]);
    }

    /// When the map is left.
    pub fn close_map(&mut self) {
        shared().set_open(false);
        self.stop_gps();
        if self.map.saved != Some(self.map.view) {
            self.save_map();
        }
    }

    pub fn save_map(&mut self) -> bool {
        let (view, [tiles, search]) = (self.map.view, &self.map.servers);
        let file = Text::new(format_args!(
            "{}\n{}\n{} {} {}\n",
            tiles.as_str(), search.as_str(), (view.x * SCALE) as u64, (view.y * SCALE) as u64, view.size as u64
        ));
        store::buffer()[..file.as_str().len()].copy_from_slice(file.as_str().as_bytes());
        self.map.saved = Some(view);
        self.set_map_servers();
        store::save(MAPS_FILE, CONFIG, file.as_str().len())
    }
}

const SCALE: f64 = 1e12;

pub fn map_state(state: State) -> Text {
    let text = match state {
        State::Ready => "",
        State::Loading => "Loading",
        State::NotConnected => "No Wi-Fi connection",
        State::NoTime => "Waiting for the time from the internet",
        State::NoAnswer => "The server does not answer",
        State::NotTrusted => "The server is not who it says it is",
        State::Refused(number) => return Text::new(format_args!("The server refuses: {number}")),
    };
    Text::new(format_args!("{text}"))
}
