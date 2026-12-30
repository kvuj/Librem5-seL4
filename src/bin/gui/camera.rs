//! The camera app and the photos: the camera program makes the pictures, this shows and saves them.

use crate::text::Text;
use crate::{app_for, Gui, Screen, CAMERA, PICTURES};
use l5os::camera::{shared, Side, State, HEIGHT, PIXELS, WIDTH};
use l5os::fs::Name;
use l5os::gfx::{fill, lines, stretch, text, text_centered, Rect};
use l5os::photo::{decode, encode, fit};
use l5os::rt::notify;
use l5os::store;
use l5os::theme::theme;

/// Where the camera's picture is, and the photo.
pub const AREA: Rect = Rect::new(0, 130, WIDTH as i32, HEIGHT as i32);

/// The photo on the screen, only for us.
const VIEWER: usize = 0xa800_0000;
/// At the end of a photo's name, so that a computer knows what it is.
const ENDING: &str = ".qoi";

pub struct Camera {
    side: Side,
    photos: u32, // how many the camera program had made when the last one was saved
    size: (usize, usize), // of the photo on the screen, 0 if it can not be shown
    corner: Option<(i32, i32)>, // it is shown pixel by pixel from here on, or else all of it
    finger: Option<((i32, i32), bool)>, // where it was, and if it has moved
}

pub fn is_photo(name: &str) -> bool {
    name.len().checked_sub(ENDING.len()).and_then(|at| name.get(at..)).is_some_and(|end| end.eq_ignore_ascii_case(ENDING))
}

impl Camera {
    pub const NEW: Camera = Camera { side: Side::Rear, photos: 0, size: (0, 0), corner: None, finger: None };
}

impl Gui {
    pub fn open_camera(&mut self) {
        shared().want(Some(self.camera.side));
        self.camera.photos = shared().photo().0;
        notify(CAMERA);
    }

    pub fn close_camera(&self) {
        if shared().wanted().is_some() {
            shared().want(None);
            notify(CAMERA);
        }
    }

    pub fn turn_camera(&mut self) {
        self.camera.side = if self.camera.side == Side::Rear { Side::Front } else { Side::Rear };
        self.open_camera();
        self.draw_all();
    }

    pub fn take_photo(&mut self) {
        if matches!(shared().state(), State::Ready | State::Focusing) && !shared().is_taking() {
            shared().take();
        }
        self.draw_camera_state();
    }

    /// The camera program has something new: a picture, a photo or trouble.
    pub fn camera_news(&mut self) {
        if self.screen != Screen::Camera || shared().wanted().is_none() {
            return;
        }
        if shared().photo().0 != self.camera.photos && !shared().is_taking() {
            self.save_photo();
        }
        self.draw_camera();
    }

    fn save_photo(&mut self) {
        let (count, pixels, w, h) = shared().photo();
        self.camera.photos = count;
        self.message = "Saving";
        self.draw_camera_state();
        let time = self.now.map_or(Text::new(format_args!("Photo")), |now| {
            let date = crate::Date::from_days((now / crate::DAY) as i32);
            Text::new(format_args!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", date.year, date.month, date.day, now / 3600 % 24, now / 60 % 60, now % 60))
        });
        let mut name = Name::new(Text::new(format_args!("{}{ENDING}", time.as_str())).as_str());
        for n in 2.. {
            if store::find(name).is_none() {
                break;
            }
            name = Name::new(Text::new(format_args!("{} {n}{ENDING}", time.as_str())).as_str());
        }
        let saved = encode(pixels, w, h, store::buffer()).is_some_and(|size| store::save(name.as_str(), PICTURES, size));
        self.report(saved);
        if saved && self.message.is_empty() {
            self.message = "Saved";
        }
    }

    pub fn draw_camera(&self) {
        match shared().state() {
            State::Ready | State::Focusing => {
                let (picture, _) = shared().picture();
                stretch(AREA, picture, (AREA.w, AREA.h), (0, 0), 1 << 16, 0);
            }
            _ => fill(AREA, theme().panel),
        }
        self.draw_camera_state();
    }

    pub fn draw_camera_state(&self) {
        let words = match shared().state() {
            State::Off | State::Starting => "The camera starts",
            State::SwitchedOff => "Off: use the switch at the side",
            State::NoAnswer => "The camera does not answer",
            State::NoPicture => "The camera sends no pictures",
            _ if shared().is_taking() => "Hold still",
            _ if !self.message.is_empty() => self.message,
            State::Focusing => "Focusing",
            State::Ready => "",
        };
        fill(Rect::new(40, 94, 640, 30), theme().bg);
        text(40, 98, 3, theme().warning, words);
    }

    /// The photo before (-1) or after the one on the screen.
    fn other_photo(&self, step: i32) -> Option<Name> {
        let mut photos = store::files().filter(|file| app_for(file) == Screen::Photo).map(|file| file.name);
        if step > 0 {
            photos.find(|name| name.compare(&self.file).is_gt())
        } else {
            photos.rev().find(|name| name.compare(&self.file).is_lt())
        }
    }

    pub fn has_other_photo(&self, step: i32) -> bool {
        self.other_photo(step).is_some()
    }

    /// The newest photo.
    pub fn open_photos(&mut self) {
        let newest = store::files().rev().find(|file| app_for(file) == Screen::Photo);
        match newest {
            Some(file) => self.open_photo(file.name, Screen::Camera),
            None => {
                self.message = "No photos yet";
                self.draw_camera_state();
            }
        }
    }

    pub fn turn_page(&mut self, step: i32) {
        if let Some(name) = self.other_photo(step) {
            self.open_photo(name, self.back);
        }
    }

    pub fn open_photo(&mut self, name: Name, back: Screen) {
        self.close_camera(); // before the slow part
        (self.file, self.back) = (name, back);
        let size = store::load(name.as_str()).unwrap_or(0);
        self.camera.size = decode(&store::buffer()[..size], unsafe { core::slice::from_raw_parts_mut(VIEWER as *mut u32, PIXELS) }).unwrap_or((0, 0));
        (self.camera.corner, self.camera.finger) = (None, None);
        self.open(Screen::Photo);
    }

    pub fn draw_photo(&self) {
        let (w, h) = self.camera.size;
        match self.camera.corner {
            _ if w == 0 => {
                fill(AREA, theme().panel);
                text_centered(AREA, 4, theme().fg, "This photo cannot be shown");
            }
            Some((x, y)) => stretch(AREA, VIEWER, (w as i32, h as i32), ((x as i64) << 16, (y as i64) << 16), 1 << 16, 0),
            None => lines(AREA.y, AREA.h, |out| fit(unsafe { core::slice::from_raw_parts(VIEWER as *const u32, w * h) }, (w, h), out, WIDTH)),
        }
    }

    /// A tap shows the photo pixel by pixel around that place, and another one all of it again. Between them a finger moves it.
    pub fn photo_touch(&mut self, kind: l5os::input::Kind, x: i32, y: i32) {
        use l5os::input::Kind;
        let camera = &mut self.camera;
        let (w, h) = (camera.size.0 as i32, camera.size.1 as i32);
        let limit = |(x, y): (i32, i32)| {
            let one = |at: i32, all: i32, seen: i32| if all <= seen { (all - seen) / 2 } else { at.clamp(0, all - seen) };
            (one(x, w, AREA.w), one(y, h, AREA.h))
        };
        match (kind, camera.finger) {
            (Kind::Down, _) => camera.finger = Some(((x, y), false)),
            (Kind::Move, Some((from, moved))) => {
                const TREMBLE: i32 = 12;
                if !moved && (x - from.0).abs().max((y - from.1).abs()) < TREMBLE {
                    return;
                }
                camera.finger = Some(((x, y), true));
                if let Some(corner) = &mut camera.corner {
                    *corner = limit((corner.0 + from.0 - x, corner.1 + from.1 - y));
                    self.draw_photo();
                }
            }
            (Kind::Up, Some((_, moved))) => {
                camera.finger = None;
                if !moved && w > 0 {
                    // Where the tap was in the whole photo.
                    let step = (w * 1000 / AREA.w).max(h * 1000 / AREA.h);
                    let at = |to: i32, start: i32, seen: i32, all: i32| all / 2 + (to - start - seen / 2) * step / 1000 - seen / 2;
                    camera.corner = match camera.corner {
                        Some(_) => None,
                        None => Some(limit((at(x, AREA.x, AREA.w, w), at(y, AREA.y, AREA.h, h)))),
                    };
                    self.draw_photo();
                }
            }
            _ => {}
        }
    }
}
