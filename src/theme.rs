//! The colors of the GUI, in five sets to choose from.

use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct Theme {
    pub name: &'static str,
    pub bg: u32,
    pub panel: u32,  // buttons
    pub field: u32,  // text fields
    pub accent: u32, // what is pressed or chosen
    pub second: u32, // today
    pub fg: u32,     // text
    pub dim: u32,    // less important text
    pub warning: u32,
}

#[rustfmt::skip]
pub static THEMES: [Theme; 5] = [
    Theme { name: "Night", bg: 0x10151C, panel: 0x1E2733, field: 0x18202B, accent: 0x3A7BD5, second: 0x1F6B50, fg: 0xF2F5F8, dim: 0x8FA0B3, warning: 0xF3C13A },
    Theme { name: "Day", bg: 0xF4F5F7, panel: 0xDDE2E8, field: 0xFFFFFF, accent: 0x5B9BE8, second: 0x74C49D, fg: 0x1A1F26, dim: 0x566273, warning: 0xA05A00 },
    Theme { name: "Forest", bg: 0x0E1A14, panel: 0x1B2E24, field: 0x15251C, accent: 0x2F8553, second: 0x7A5C1E, fg: 0xEEF6F0, dim: 0x93B09F, warning: 0xF2C14E },
    Theme { name: "Sunset", bg: 0x1E1320, panel: 0x36233A, field: 0x2A1A2D, accent: 0xC04A30, second: 0x7A3E78, fg: 0xFBF1EC, dim: 0xBFA0B5, warning: 0xFFC857 },
    Theme { name: "Amber", bg: 0x000000, panel: 0x241C0E, field: 0x14110A, accent: 0x875A00, second: 0x4A5A20, fg: 0xFFD98A, dim: 0xB08D4E, warning: 0xFF8A5B },
];

static CHOSEN: AtomicUsize = AtomicUsize::new(0);

pub fn choose(number: usize) {
    CHOSEN.store(number % THEMES.len(), Relaxed);
}

pub fn theme() -> &'static Theme {
    &THEMES[CHOSEN.load(Relaxed)]
}
