//! Short texts, and lists of them that are kept in a file.

use crate::PERSONAL;
use core::fmt;
use l5os::store;

const LENGTH: usize = 500;
pub const ITEMS: usize = 100;

/// ASCII text with a fixed maximum length; what does not fit is dropped.
/// Unused bytes are always 0, so texts sort alphabetically.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Text {
    bytes: [u8; LENGTH],
    len: usize,
}

impl Text {
    pub const EMPTY: Text = Text { bytes: [0; LENGTH], len: 0 };

    pub fn new(args: fmt::Arguments) -> Text {
        let mut text = Text::EMPTY;
        let _ = fmt::write(&mut text, args);
        text
    }
    pub fn push(&mut self, c: u8) {
        if self.len < LENGTH {
            self.bytes[self.len] = if c == b'\n' || (b' '..=b'~').contains(&c) { c } else { b'?' };
            self.len += 1;
        }
    }
    pub fn pop(&mut self) {
        if self.len > 0 {
            self.len -= 1;
            self.bytes[self.len] = 0;
        }
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
    pub fn line(&self, n: usize) -> &str {
        self.as_str().split('\n').nth(n).unwrap_or("")
    }
    pub fn is_blank(&self) -> bool {
        self.as_str().trim().is_empty()
    }
}

impl fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        s.bytes().for_each(|c| self.push(c));
        Ok(())
    }
}

/// Texts in memory and in one file, where a 0 byte ends each text.
#[derive(Clone, Copy)]
pub struct List {
    file: &'static str,
    items: [Text; ITEMS],
    count: usize,
    readable: bool,
}

impl List {
    pub const EMPTY: List = List { file: "", items: [Text::EMPTY; ITEMS], count: 0, readable: false };

    pub fn open(file: &'static str) -> List {
        let mut list = List { file, ..List::EMPTY };
        if let Some(size) = store::load(file) {
            list.readable = true;
            for item in store::buffer()[..size].split_inclusive(|&c| c == 0).take(ITEMS) {
                item.iter().filter(|&&c| c != 0).for_each(|&c| list.items[list.count].push(c));
                list.count += 1;
            }
        }
        list
    }
    pub fn items(&self) -> &[Text] {
        &self.items[..self.count]
    }
    pub fn is_full(&self) -> bool {
        self.count == ITEMS
    }
    pub fn sort(&mut self) {
        self.items[..self.count].sort_unstable();
    }
    /// Replace an item, or add one at the end.
    pub fn put(&mut self, index: Option<usize>, text: Text) {
        let index = index.unwrap_or(self.count);
        if index < ITEMS {
            self.items[index] = text;
            self.count = self.count.max(index + 1);
        }
    }
    pub fn remove(&mut self, index: usize) {
        self.items.copy_within(index + 1..self.count, index);
        self.count -= 1;
        self.items[self.count] = Text::EMPTY;
    }
    /// Never replaces a file that could not be read, so nothing in it gets lost.
    pub fn save(&self) -> bool {
        if !self.readable {
            return false;
        }
        let mut size = 0;
        for text in self.items() {
            let end = size + text.len + 1;
            store::buffer()[size..end - 1].copy_from_slice(&text.bytes[..text.len]);
            store::buffer()[end - 1] = 0;
            size = end;
        }
        store::save(self.file, PERSONAL, size)
    }
}
