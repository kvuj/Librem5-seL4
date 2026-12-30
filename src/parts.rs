//! The parts of our disk: the system's, which nobody may change, the one with the user's files, and up to two
//! spare ones. They are in the table that all computers know, in the first block.
//!
//! Every change becomes valid with the one block that has the table. A new size means that the files are
//! copied, first to free space at the end and then to their place, so that one complete copy
//! is always where the table says: the power may go at any time.

use crate::emmc::layout;
use crate::fs::{format, Disk, Error, Fs, Part, Table, Window, BLOCK, FILES};

pub const PARTS: usize = 3;
/// The smallest part. The table of files alone needs 17 MB.
pub const LEAST: u32 = 64 * 2048;
const STEP: u32 = 2048; // parts start and end at whole megabytes
const ENTRIES: usize = 446 + 16; // the first one is the system's
const FILES_KIND: u8 = 0x7f;
const SPARE_KIND: u8 = 0x07; // exFAT

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Parts {
    pub chip: u32, // its blocks
    pub system: u32, // the end of the system's part
    /// The user's files, and the spare ones.
    pub all: [Option<Part>; PARTS],
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Edit {
    /// A new spare part.
    New(Part),
    /// Remove a spare part.
    Delete(usize),
    /// Erase all files in it.
    Erase(usize),
    /// The files there become the user's files, and those from now spare.
    Use(usize),
    /// Replace what is there with a copy of the user's files.
    Copy(usize),
    /// Another size, with all files in it. It then starts as early as possible.
    Resize(usize, u32),
}

impl Parts {
    /// None if the disk is not ours, or has something that we did not make.
    pub fn read(disk: &mut impl Disk, chip: u32) -> Result<Option<Parts>, Error> {
        let mut first = [0; BLOCK];
        disk.read(0, &mut first)?;
        let Some(found) = layout(&first, chip) else { return Ok(None) };
        let all = core::array::from_fn(|i| {
            let entry = &first[ENTRIES + i * 16..];
            let word = |at: usize| u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]);
            (entry[4] != 0).then(|| (entry[4], Part { first: word(8), blocks: word(12) }))
        });
        let known = all.iter().flatten().skip(1).all(|(kind, _)| *kind == SPARE_KIND);
        let parts = Parts { chip, system: found.end, all: all.map(|entry| entry.map(|(_, part)| part)) };
        Ok((known && parts.is_valid()).then_some(parts))
    }

    fn is_valid(&self) -> bool {
        let good = |i: usize, part: &Part| {
            let inside = part.first >= self.system && part.first as u64 + part.blocks as u64 <= self.chip as u64;
            inside && part.blocks > 0 && self.all[i + 1..].iter().flatten().all(|other| !part.touches(other))
        };
        self.all[0].is_some() && self.all.iter().enumerate().all(|(i, part)| part.is_none_or(|part| good(i, &part)))
    }

    /// The one block that makes a change valid. All else in it stays.
    fn write(&self, disk: &mut impl Disk) -> Result<(), Error> {
        if !self.is_valid() {
            return Err(Error::NoSpace);
        }
        let mut first = [0; BLOCK];
        disk.read(0, &mut first)?;
        for (i, part) in self.all.iter().enumerate() {
            let entry = &mut first[ENTRIES + i * 16..][..16];
            entry.fill(0);
            if let Some(part) = part {
                let kind = if i == 0 { FILES_KIND } else { SPARE_KIND };
                entry[..8].copy_from_slice(&[0, 0xfe, 0xff, 0xff, kind, 0xfe, 0xff, 0xff]);
                entry[8..12].copy_from_slice(&part.first.to_le_bytes());
                entry[12..].copy_from_slice(&part.blocks.to_le_bytes());
            }
        }
        // The boot loader must still find the system.
        if layout(&first, self.chip).is_none() {
            return Err(Error::NoSpace);
        }
        disk.flush()?;
        disk.write(0, &first)?;
        disk.flush()
    }

    /// From this block to the next part or the end of the chip.
    fn until(&self, from: u32) -> Part {
        let next = self.all.iter().flatten().map(|part| part.first).filter(|&first| first >= from).min();
        let end = next.unwrap_or(self.chip / STEP * STEP);
        Part { first: from, blocks: end.saturating_sub(from) }
    }

    /// Where nothing is, large enough for a part.
    pub fn free(&self) -> impl Iterator<Item = Part> + '_ {
        let starts = [Some(self.system)].into_iter().chain(self.all.iter().map(|part| part.map(|part| part.end())));
        let gaps = starts.flatten().map(|from| self.until(from.next_multiple_of(STEP)));
        gaps.filter(|gap| gap.blocks >= LEAST)
    }

    /// The part and the free space around it.
    pub fn room(&self, i: usize) -> Option<Part> {
        self.all[i]?;
        let mut others = *self;
        others.all[i] = None;
        let before = others.all.iter().flatten().map(|part| part.end()).filter(|&end| end <= self.all[i].unwrap().first);
        Some(others.until(before.max().unwrap_or(self.system).next_multiple_of(STEP)))
    }
}

fn mount<'a, D: Disk>(disk: &'a mut D, part: Part, table: &'a mut Table) -> Result<Fs<'a, Window<&'a mut D>>, Error> {
    let Table { count, order, files } = table;
    Fs::mount(Window { disk, part }, Table { count, order, files })
}

/// Copy the files to `to`, and make that the part number `i`. What was there before is then free.
fn move_part<D: Disk>(disk: &mut D, table: &mut Table, parts: &mut Parts, i: usize, to: Part) -> Result<(), Error> {
    let mut fs = mount(disk, parts.all[i].ok_or(Error::NotFound)?, table)?;
    fs.copy_to(to)?;
    let mut new = *parts;
    new.all[i] = Some(to);
    new.write(&mut fs.disk().disk)?;
    *parts = new;
    fs.wipe()
}

/// The smallest place for a copy of these files.
fn least(fs: &Fs<impl Disk>) -> Result<u32, Error> {
    let mut blocks = LEAST;
    loop {
        let needs = fs.needs(blocks)?.next_multiple_of(STEP);
        if needs <= blocks {
            return Ok(blocks);
        }
        blocks = needs;
    }
}

fn resize<D: Disk>(disk: &mut D, table: &mut Table, parts: &mut Parts, i: usize, blocks: u32) -> Result<(), Error> {
    let old = parts.all[i].ok_or(Error::NotFound)?;
    let room = parts.room(i).ok_or(Error::NotFound)?;
    let new = Part { first: room.first, blocks: blocks / STEP * STEP };
    if new == old {
        return Ok(());
    }
    if new.blocks < LEAST || new.blocks > room.blocks {
        return Err(Error::NoSpace);
    }
    let fs = mount(disk, old, table)?;
    let filled = Part { first: new.first, blocks: fs.needs(new.blocks)? };
    let used = Part { first: old.first, blocks: fs.end() };
    let small = least(&fs)?;
    if filled.blocks > new.blocks {
        return Err(Error::NoSpace);
    }
    if filled.touches(&used) {
        let between = Part { first: room.end().saturating_sub(small) / STEP * STEP, blocks: small };
        if between.touches(&used) || between.touches(&filled) || between.first < room.first {
            return Err(Error::NoSpace);
        }
        move_part(disk, table, parts, i, between)?;
    }
    move_part(disk, table, parts, i, new)
}

/// Change the parts. The filesystem must not be mounted; afterwards the user's files may be in another place.
pub fn edit(disk: &mut impl Disk, chip: u32, table: &mut Table, what: Edit) -> Result<(), Error> {
    let mut parts = Parts::read(disk, chip)?.ok_or(Error::NoFilesystem)?;
    let spare = |i: usize| parts.all.get(i).copied().flatten().filter(|_| i > 0).ok_or(Error::NotFound);
    match what {
        Edit::New(part) => {
            let inside = parts.free().any(|free| part.first >= free.first && part.end() <= free.end());
            let place = parts.all.iter().position(|part| part.is_none()).ok_or(Error::NoSpace)?;
            if !inside || part.blocks < LEAST || part.first % STEP != 0 {
                return Err(Error::NoSpace);
            }
            format(&mut Window { disk: &mut *disk, part }, part.blocks, FILES)?;
            parts.all[place] = Some(part);
            parts.write(disk)
        }
        Edit::Delete(i) => {
            let old = spare(i)?;
            parts.all[i] = None;
            parts.write(disk)?;
            // If it is damaged there is nothing that could be found.
            mount(disk, old, table).and_then(|mut fs| fs.wipe()).or(Ok(()))
        }
        Edit::Erase(i) => {
            let part = parts.all.get(i).copied().flatten().ok_or(Error::NotFound)?;
            let _ = mount(disk, part, table).and_then(|mut fs| fs.wipe());
            format(&mut Window { disk, part }, part.blocks, FILES)
        }
        Edit::Use(i) => {
            mount(disk, spare(i)?, table)?;
            parts.all.swap(0, i);
            parts.write(disk)
        }
        Edit::Copy(i) => {
            let to = spare(i)?;
            let _ = mount(disk, to, table).and_then(|mut fs| fs.wipe());
            mount(disk, parts.all[0].ok_or(Error::NotFound)?, table)?.copy_to(to)
        }
        Edit::Resize(i, blocks) => resize(disk, table, &mut parts, i, blocks),
    }
}

/// Installing with flash.sh writes the usual table. If the files had more room before, give it back to them.
pub fn repair(disk: &mut impl Disk, chip: u32) -> Result<Option<Parts>, Error> {
    let Some(mut parts) = Parts::read(disk, chip)? else { return Ok(None) };
    let Some(part) = parts.all[0] else { return Ok(None) };
    let mut first = [0; BLOCK];
    disk.read(part.first, &mut first)?;
    let blocks = u32::from_le_bytes([first[72], first[73], first[74], first[75]]);
    let room = parts.until(part.end()).blocks as u64 + part.blocks as u64;
    if &first[3..11] == b"EXFAT   " && blocks > part.blocks && blocks as u64 <= room {
        parts.all[0] = Some(Part { blocks, ..part });
        parts.write(disk)?;
    }
    Ok(Some(parts))
}
