//! The home screen: a finger that stays on a tile lifts it, and moves it to another place.

use crate::view::APPS;
use crate::{Action, Gui, Screen, MENU};
use l5os::gfx::{copy, draw_on, fill, Rect, HEIGHT, WIDTH};
use l5os::rt::now_us;
use l5os::theme::theme;

/// The tile that is in the air.
pub struct Lifted {
    place: usize, // that it would take now
    x: i32, // of the finger
    y: i32,
    moved: bool, // since it was drawn
    shown: u64, // when
}

/// Where the tile at this place is.
pub fn tile(place: usize) -> Rect {
    Rect::new(20 + place as i32 % 3 * 230, 160 + place as i32 / 3 * 310, 220, 290)
}

/// The apps in the order that the user wants. `saved` has their places in `APPS`, counted from 1. An app that is
/// not there, because it is new, comes last.
pub fn order(saved: &[u8]) -> [usize; APPS.len()] {
    let mut order = [0; APPS.len()];
    let mut count = 0;
    for app in saved.iter().map(|&n| (n as usize).wrapping_sub(1)).chain(0..APPS.len()) {
        if app < APPS.len() && !order[..count].contains(&app) {
            order[count] = app;
            count += 1;
        }
    }
    order
}

impl Gui {
    /// A finger has been on this tile for a while.
    pub fn lift(&mut self, screen: Screen, x: i32, y: i32) {
        let Some(place) = order(&self.settings.order).iter().position(|&app| APPS[app].1 == screen) else { return };
        self.pressed = None;
        self.lifted = Some(Lifted { place, x, y, moved: true, shown: 0 });
        self.follow_tile();
    }

    pub fn move_tile(&mut self, x: i32, y: i32) {
        let Some(lifted) = &mut self.lifted else { return };
        (lifted.x, lifted.y, lifted.moved) = (x, y, true);
        if let Some(to) = (0..APPS.len()).find(|&i| i != lifted.place && tile(i).contains(x, y)) {
            let mut order = order(&self.settings.order);
            // The ones between both places move up by one.
            if to > lifted.place { order[lifted.place..=to].rotate_left(1) } else { order[to..=lifted.place].rotate_right(1) }
            self.settings.order = order.map(|app| app as u8 + 1);
            self.unsaved = true;
            lifted.place = to;
        }
    }

    /// The finger is up, or something else covers the screen.
    pub fn drop_tile(&mut self) {
        if self.lifted.take().is_some() {
            self.save_settings();
            self.draw_again();
        }
    }

    /// After all touches that have come together: not more often than the screen can show it.
    pub fn follow_tile(&mut self) {
        const FRAME: u64 = 14_000; // microseconds
        let Some(lifted) = &mut self.lifted else { return };
        if !lifted.moved || now_us() < lifted.shown + FRAME {
            return;
        }
        (lifted.moved, lifted.shown) = (false, now_us());
        let home = tile(lifted.place);
        let at = Rect::new((lifted.x - home.w / 2).clamp(0, WIDTH - home.w), (lifted.y - home.h / 2).clamp(130, HEIGHT - home.h), home.w, home.h);
        let (label, screen) = APPS[order(&self.settings.order)[lifted.place]];
        draw_on(MENU); // free, as in `draw_again`
        self.draw_all();
        fill(home, theme().bg);
        self.show_button(at, label, Action::Open(screen), true);
        draw_on(0);
        copy(MENU, 0);
    }
}
