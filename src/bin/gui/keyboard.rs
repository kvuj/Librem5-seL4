//! The keyboard and its text fields, for any app:
//!     self.form = Some(Form::new([Field::new("Name", 1, 14, ""), Field::NONE]));
//! While a form is open it draws itself and takes the keys, on every screen.
//! When the app is done it reads `form.text(0)` and sets the form to None.

use crate::text::Text;
use l5os::gfx::{fill, text, Rect, WIDTH};
use l5os::theme::theme;

const COLUMNS: i32 = 27;
const LINE: i32 = 40; // height
const TOP: i32 = 135;

static LETTERS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
static SYMBOLS: [&str; 3] = ["1234567890", "-/:;()&@\"", "+*#=!?'"];
static MORE: [&str; 3] = ["[]{}<>\\|~`", "^_$%", ""];

#[derive(Clone, Copy)]
pub enum Key {
    Char(u8),
    Enter,
    Delete,
    Shift,
    Symbols,
    Focus(usize),
}

/// What changed because of a key.
pub enum Change {
    Text,
    Layout,
    Done, // enter in the last field
}

pub struct Field {
    label: &'static str,
    lines: i32, // how many are visible; enter starts a new one if there are many
    max: usize,
    digits: bool,
    exact: bool, // no capital letter by itself
    text: Text,
    area: Rect,
}

impl Field {
    pub const NONE: Field =
        Field { label: "", lines: 0, max: 0, digits: false, exact: false, text: Text::EMPTY, area: Rect::new(0, 0, 0, 0) };

    pub fn new(label: &'static str, lines: i32, max: usize, start: &str) -> Field {
        Field { label, lines, max, text: Text::new(format_args!("{start}")), ..Field::NONE }
    }

    /// Start with the number keys.
    pub fn digits(self) -> Field {
        Field { digits: true, ..self }
    }

    /// For passwords.
    pub fn exact(self) -> Field {
        Field { exact: true, ..self }
    }

    fn draw(&self, focus: bool) {
        let s = self.text.as_str();
        // Call `f` with each letter's place, and return the place after the last.
        let layout = |f: &mut dyn FnMut(i32, i32, &str)| {
            let (mut column, mut line) = (0, 0);
            for i in 0..s.len() {
                if &s[i..=i] == "\n" {
                    (column, line) = (0, line + 1);
                    continue;
                }
                if column == COLUMNS {
                    (column, line) = (0, line + 1);
                }
                f(column, line, &s[i..=i]);
                column += 1;
            }
            (column, line)
        };
        let r = self.area;
        text(r.x, r.y - 30, 3, if focus { theme().accent } else { theme().dim }, self.label);
        fill(r, theme().field);
        let (column, line) = layout(&mut |_, _, _| {});
        let top = (line - self.lines + 1).max(0); // the end is always visible
        let place = |column: i32, line: i32| (r.x + 14 + column * 24, r.y + 15 + (line - top) * LINE);
        layout(&mut |column, line, letter| {
            if line >= top {
                let (x, y) = place(column, line);
                text(x, y, 4, theme().fg, letter);
            }
        });
        if focus {
            let (x, y) = place(column, line);
            fill(Rect::new(x, y - 2, 4, 32), theme().accent);
        }
    }
}

pub struct Form {
    fields: [Field; 2],
    focus: usize,
    shift: bool,
    symbols: bool,
}

impl Form {
    pub fn new(mut fields: [Field; 2]) -> Form {
        let mut y = TOP;
        for field in &mut fields {
            field.area = Rect::new(20, y + 30, WIDTH - 40, field.lines * LINE + 30);
            y += field.area.h + 50;
        }
        let mut form = Form { fields, focus: 0, shift: false, symbols: false };
        form.focus(0);
        form
    }

    pub fn text(&self, i: usize) -> &str {
        self.fields[i].text.as_str()
    }

    fn count(&self) -> usize {
        self.fields.iter().filter(|f| f.lines > 0).count()
    }

    pub fn focus(&mut self, i: usize) {
        self.focus = i;
        self.symbols = self.fields[i].digits;
        self.shift = !self.symbols && !self.fields[i].exact && self.text(i).is_empty();
    }

    pub fn press(&mut self, key: Key) -> Change {
        let before = (self.focus, self.shift, self.symbols);
        let count = self.count();
        let field = &mut self.fields[self.focus];
        let full = field.text.as_str().len() >= field.max;
        match key {
            Key::Char(c) if !full => {
                field.text.push(if self.shift { c.to_ascii_uppercase() } else { c });
                self.shift &= self.symbols; // there it means: more symbols
            }
            Key::Char(_) => {}
            Key::Enter if field.lines > 3 => {
                if !full {
                    field.text.push(b'\n');
                    (self.shift, self.symbols) = (true, false);
                }
            }
            Key::Enter if self.focus + 1 < count => self.focus(self.focus + 1),
            Key::Enter => return Change::Done,
            Key::Delete => field.text.pop(),
            Key::Shift => self.shift = !self.shift,
            Key::Symbols => (self.symbols, self.shift) = (!self.symbols, false),
            Key::Focus(i) => self.focus(i),
        }
        if before == (self.focus, self.shift, self.symbols) { Change::Text } else { Change::Layout }
    }

    /// Delete was held: erase all, but not a long text. True if it did.
    pub fn erase(&mut self) -> bool {
        let field = &mut self.fields[self.focus];
        let short = field.lines <= 3;
        if short {
            field.text = Text::EMPTY;
        }
        short
    }

    pub fn is_shifted(&self) -> bool {
        self.shift
    }

    /// Everything that can be tapped: the fields and the keys.
    pub fn keys(&self, f: &mut dyn FnMut(Rect, &str, Key)) {
        for (i, field) in self.fields[..self.count()].iter().enumerate() {
            f(field.area, "", Key::Focus(i));
        }
        let row = |n: i32, x: i32, w: i32| Rect::new(x, 860 + n * 105, w, 95);
        let sets = match (self.symbols, self.shift) {
            (false, _) => &LETTERS,
            (true, false) => &SYMBOLS,
            (true, true) => &MORE,
        };
        for (n, keys) in sets.iter().enumerate() {
            let left = (WIDTH - keys.len() as i32 * 72) / 2 + 3;
            for (i, c) in keys.char_indices() {
                let shown = if self.shift { c.to_ascii_uppercase() } else { c };
                f(row(n as i32, left + i as i32 * 72, 66), shown.encode_utf8(&mut [0; 4]), Key::Char(c as u8));
            }
        }
        f(row(2, 3, 99), if self.symbols { "more" } else { "shift" }, Key::Shift);
        f(row(2, 618, 99), "del", Key::Delete);
        f(row(3, 3, 138), if self.symbols { "abc" } else { "123" }, Key::Symbols);
        f(row(3, 147, 66), ",", Key::Char(b','));
        f(row(3, 219, 282), "space", Key::Char(b' '));
        f(row(3, 507, 66), ".", Key::Char(b'.'));
        f(row(3, 579, 138), "enter", Key::Enter);
    }

    pub fn draw(&self) {
        for (i, field) in self.fields[..self.count()].iter().enumerate() {
            field.draw(i == self.focus);
        }
    }
}
