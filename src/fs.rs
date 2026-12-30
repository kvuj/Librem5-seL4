//! exFAT, the format of large memory cards, as far as this system needs it.
//!
//! Layout in 512 byte blocks: boot region and its copy, FAT, then clusters: the
//! bitmap of used clusters, the table for capital letters, the directory, data.
//! Each file is one contiguous run, so reading it is one disk transfer, and the
//! FAT only describes the three system areas.
//!
//! There is one directory. A folder is only a number, in the entry that exFAT has
//! for such additions. Each file has a slot of 256 bytes, enough for a name of 64
//! letters, so a slot never crosses a block. Computers can read such a volume, but
//! must not write to it: they put entries elsewhere, and then we refuse it.
//!
//! Safe against power loss without a journal: new contents go to free space first,
//! then writing the one block with the slot makes them the current ones. After a
//! crash a file is therefore entirely old or entirely new. Starting corrects the
//! bitmap, which may still have clusters that no file uses.

use core::cmp::Ordering;

pub const BLOCK: usize = 512;
pub const NAME: usize = 64;
/// How many files a volume of normal size takes, at least.
pub const FILES: usize = 65536;
/// Places in the table: whole clusters of slots, of which the first is no file.
pub const SLOTS: usize = FILES + 16;

const SLOT: usize = 256;
const ENTRY: usize = 32;
const FAT: u32 = 24; // first block, behind the boot region and its copy
const MOST_CLUSTERS: usize = 1 << 18;
const SMALLEST: u32 = 3; // a cluster is 8 blocks, or more on large volumes
const PIECE: usize = 32 * BLOCK; // read or written at once
const END: u32 = u32::MAX; // of a chain in the FAT

// Kinds of entries. Without the highest bit they are unused, and 0 ends the directory.
const LABEL: u8 = 0x83;
const BITMAP: u8 = 0x81;
const CAPITALS: u8 = 0x82;
const FILE: u8 = 0x85;
const STREAM: u8 = 0xc0;
const LETTERS: u8 = 0xc1;
const EXTENSION: u8 = 0xe0;
const IN_USE: u8 = 0x80;

const OURS: [u8; 16] = *b"L5OS folder no. "; // whose extension it is
const DATE: u32 = 1 << 21 | 1 << 16; // 1980-01-01: storage has no clock

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Io,
    NoFilesystem,
    Corrupt,
    NotFound,
    BadName,
    NameTaken,
    BadOffset,
    NoSpace,
}

/// A disk. Buffers are always a multiple of `BLOCK` long.
pub trait Disk {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error>;
    fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error>;
    /// Return once everything written so far would survive power loss.
    fn flush(&mut self) -> Result<(), Error>;
}

impl<D: Disk> Disk for &mut D {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error> {
        (**self).read(block, buf)
    }
    fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error> {
        (**self).write(block, data)
    }
    fn flush(&mut self) -> Result<(), Error> {
        (**self).flush()
    }
}

/// Some blocks of a disk that follow each other.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Part {
    pub first: u32,
    pub blocks: u32,
}

impl Part {
    /// The block behind it. No chip has more than fit into 32 bits.
    pub fn end(&self) -> u32 {
        self.first.saturating_add(self.blocks)
    }
    pub fn touches(&self, other: &Part) -> bool {
        self.first < other.end() && other.first < self.end()
    }
}

/// A part of a disk as a disk of its own. Nothing outside of it can be reached.
pub struct Window<D> {
    pub disk: D,
    pub part: Part,
}

impl<D> Window<D> {
    fn place(&self, block: u32, len: usize) -> Result<u32, Error> {
        let end = block as u64 + len.div_ceil(BLOCK) as u64;
        if end <= self.part.blocks as u64 { Ok(self.part.first + block) } else { Err(Error::Io) }
    }
}

impl<D: Disk> Disk for Window<D> {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error> {
        self.disk.read(self.place(block, buf.len())?, buf)
    }
    fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error> {
        self.disk.write(self.place(block, data.len())?, data)
    }
    fn flush(&mut self) -> Result<(), Error> {
        self.disk.flush()
    }
}

/// A file name; unused bytes are 0.
#[derive(Clone, Copy, PartialEq)]
pub struct Name(pub [u8; NAME]);

impl Name {
    pub const NONE: Name = Name([0; NAME]);

    /// What does not fit is cut off.
    pub fn new(s: &str) -> Name {
        let mut name = Name::NONE;
        name.0.iter_mut().zip(s.bytes()).for_each(|(to, from)| *to = from);
        name
    }
    pub fn as_str(&self) -> &str {
        let end = self.0.iter().position(|&c| c == 0).unwrap_or(NAME);
        core::str::from_utf8(&self.0[..end]).unwrap_or("?")
    }
    /// As the format wants it: "tea" and "Tea" are the same name.
    pub fn compare(&self, other: &Name) -> Ordering {
        let small = |name: &Name| name.0.map(|c| c.to_ascii_lowercase());
        small(self).cmp(&small(other))
    }
    fn is_valid(&self) -> bool {
        let s = self.as_str();
        !matches!(s, "" | "." | "..") && s.bytes().all(|c| (b' '..=b'~').contains(&c) && !FORBIDDEN.contains(&c))
    }
}

/// Letters that the format does not allow in names.
pub const FORBIDDEN: &[u8] = b"\"*/:<>?\\|";

#[derive(Clone, Copy)]
#[repr(C)]
pub struct File {
    pub name: Name, // none: the slot is free
    pub size: u32,
    cluster: u32, // the first one, 0 if the file is empty
    pub folder: u8,
}

impl File {
    pub const NONE: File = File { name: Name::NONE, size: 0, cluster: 0, folder: 0 };
}

/// Memory for what the directory says. Other programs may read it too.
pub struct Table<'a> {
    pub count: &'a mut u32,
    pub order: &'a mut [u32], // slots, sorted by name
    pub files: &'a mut [File], // by slot
}

/// The place of a name in the order, or where it would be.
pub fn search(order: &[u32], files: &[File], name: &Name) -> Result<usize, usize> {
    order.binary_search_by(|&slot| files[slot as usize].name.compare(name))
}

pub struct Fs<'a, D> {
    disk: D,
    table: Table<'a>,
    blocks: u32,
    shift: u32, // blocks in a cluster, as a power of two
    heap: u32,  // block of the first cluster, which has the number 2
    clusters: u32,
    system: u32,    // clusters for bitmap, capital letters and directory
    directory: u32, // its first block
    slots: usize,
    end: usize, // behind the last slot that was ever used
    used: [u8; MOST_CLUSTERS / 8],
}

fn get(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn put(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn sum32(sum: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(sum, |sum, &b| sum.rotate_right(1).wrapping_add(b as u32))
}

/// Of a file's entries, without the place of the sum itself.
fn sum16(set: &[u8]) -> u16 {
    let counts = |(i, _): &(usize, &u8)| *i != 2 && *i != 3;
    set.iter().enumerate().filter(counts).fold(0u16, |sum, (_, &b)| sum.rotate_right(1).wrapping_add(b as u16))
}

/// The entries of a file: the file, where its data is, its name, its folder.
fn new_set(file: &File) -> [u8; SLOT] {
    let mut set = [0; SLOT];
    let name = file.name.as_str().as_bytes();
    let folder = 2 * ENTRY + name.len().div_ceil(15) * ENTRY;
    let end = folder + ENTRY;
    set[0] = FILE;
    set[1] = (end / ENTRY - 1) as u8;
    set[4] = 0x20; // "archive", as every normal file
    [8, 12, 16].iter().for_each(|&at| put(&mut set, at, DATE));
    set[ENTRY] = STREAM;
    set[ENTRY + 1] = if file.size == 0 { 1 } else { 3 }; // contiguous, not in the FAT
    set[ENTRY + 3] = name.len() as u8;
    let capitals = name.iter().flat_map(|c| [c.to_ascii_uppercase(), 0]);
    let hash = capitals.fold(0u16, |sum, b| sum.rotate_right(1).wrapping_add(b as u16));
    set[ENTRY + 4..ENTRY + 6].copy_from_slice(&hash.to_le_bytes());
    put(&mut set, ENTRY + 8, file.size);
    put(&mut set, ENTRY + 20, file.cluster);
    put(&mut set, ENTRY + 24, file.size);
    for (i, &c) in name.iter().enumerate() {
        set[(2 + i / 15) * ENTRY] = LETTERS;
        set[(2 + i / 15) * ENTRY + 2 + i % 15 * 2] = c;
    }
    set[folder] = EXTENSION;
    set[folder + 2..folder + 18].copy_from_slice(&OURS);
    set[folder + 18] = file.folder;
    (end..SLOT).step_by(ENTRY).for_each(|at| set[at] = LETTERS & !IN_USE);
    let sum = sum16(&set[..end]);
    set[2..4].copy_from_slice(&sum.to_le_bytes());
    set
}

fn read_set(set: &[u8]) -> Option<File> {
    let end = (set[1] as usize + 1) * ENTRY;
    let length = set[ENTRY + 3] as usize;
    let folder = 2 * ENTRY + length.div_ceil(15) * ENTRY;
    let whole = set[0] == FILE && set[ENTRY] == STREAM && length <= NAME && end == folder + ENTRY && set[folder] == EXTENSION;
    if !whole || sum16(&set[..end]) != u16::from_le_bytes([set[2], set[3]]) || get(set, ENTRY + 28) != 0 {
        return None;
    }
    let mut name = Name::NONE;
    for (i, c) in name.0[..length].iter_mut().enumerate() {
        *c = set[(2 + i / 15) * ENTRY + 2 + i % 15 * 2];
    }
    let file = File { name, size: get(set, ENTRY + 24), cluster: get(set, ENTRY + 20), folder: set[folder + 18] };
    (name.is_valid() && name.as_str().len() == length && (file.size == 0) == (file.cluster == 0)).then_some(file)
}

/// Where things are in a new filesystem.
struct Shape {
    shift: u32,
    fat: u32, // blocks
    heap: u32,
    clusters: u32,
    system: u32,
    directory: u32, // cluster
}

fn shape(blocks: u32, files: usize) -> Result<Shape, Error> {
    let mut shift = SMALLEST;
    while blocks >> shift > MOST_CLUSTERS as u32 {
        shift += 1;
    }
    let cluster = BLOCK << shift; // in bytes
    let fat = ((blocks as usize >> shift) + 2).div_ceil(BLOCK / 4) as u32;
    let heap = (FAT + fat).next_multiple_of(1 << shift);
    let clusters = blocks.saturating_sub(heap) >> shift;
    let bitmap = (clusters as usize).div_ceil(8 * cluster) as u32;
    let directory = 2 + bitmap + 1;
    let system = bitmap + 1 + ((files + 1) * SLOT).div_ceil(cluster) as u32;
    if files >= SLOTS || system >= clusters {
        return Err(Error::NoSpace);
    }
    Ok(Shape { shift, fat, heap, clusters, system, directory })
}

/// Create an empty filesystem of `blocks` blocks for at least so many files.
/// Erases what was there.
pub fn format(disk: &mut impl Disk, blocks: u32, files: usize) -> Result<(), Error> {
    let Shape { shift, fat, heap, clusters, system, directory } = shape(blocks, files)?;
    let block_of = |cluster: u32| heap + ((cluster - 2) << shift);

    // The first block comes last: until then there is no valid filesystem.
    disk.write(0, &[0; BLOCK])?;
    disk.flush()?;
    let zeros = [0; PIECE];
    let end = block_of(2 + system);
    for block in (1..end).step_by(PIECE / BLOCK) {
        disk.write(block, &zeros[..((end - block) as usize * BLOCK).min(PIECE)])?;
    }
    for block in 0..(2 + system).div_ceil(128) {
        let mut b = [0; BLOCK];
        for n in (block * 128..2 + system).take(128) {
            let last = n == directory - 2 || n == directory - 1 || n == 1 + system;
            put(&mut b, n as usize % 128 * 4, if n == 0 { 0xffff_fff8 } else if n == 1 || last { END } else { n + 1 });
        }
        disk.write(FAT + block, &b)?;
    }
    for block in 0..system.div_ceil(8 * BLOCK as u32) {
        let mut b = [0u8; BLOCK];
        (block * 4096..system).take(4096).for_each(|n| b[n as usize % 4096 / 8] |= 1 << (n % 8));
        disk.write(heap + block, &b)?;
    }
    // Capital letters: the first 128, then "all others stay as they are".
    const TABLE: usize = 260;
    let mut b = [0; BLOCK];
    (0..128).for_each(|c| b[c * 2] = (c as u8).to_ascii_uppercase());
    b[256..TABLE].copy_from_slice(&[0xff, 0xff, 0x80, 0xff]);
    disk.write(block_of(directory - 1), &b)?;
    let sum = sum32(0, &b[..TABLE]);

    let mut b = [0; BLOCK];
    (0..SLOT).step_by(ENTRY).for_each(|at| b[at] = LABEL & !IN_USE);
    b[0] = LABEL;
    b[1] = 7;
    b"Librem5".iter().enumerate().for_each(|(i, &c)| b[2 + i * 2] = c);
    b[ENTRY] = BITMAP;
    put(&mut b, ENTRY + 20, 2);
    put(&mut b, ENTRY + 24, clusters.div_ceil(8));
    b[2 * ENTRY] = CAPITALS;
    put(&mut b, 2 * ENTRY + 4, sum);
    put(&mut b, 2 * ENTRY + 20, directory - 1);
    put(&mut b, 2 * ENTRY + 24, TABLE as u32);
    disk.write(block_of(directory), &b)?;

    // The boot region: 12 blocks, twice. The last block is the sum of the others.
    let mut first = [0; BLOCK];
    first[..11].copy_from_slice(b"\xeb\x76\x90EXFAT   ");
    for (at, value) in [(72, blocks), (80, FAT), (84, fat), (88, heap), (92, clusters), (96, directory), (100, 0x5e14)] {
        put(&mut first, at, value);
    }
    // Version 1.0, block and cluster size, one FAT, "do not know how full".
    first[104..113].copy_from_slice(&[0, 1, 0, 0, 9, shift as u8, 1, 0x80, 0xff]);
    first[120..510].fill(0xf4); // no program to start
    first[510..].copy_from_slice(&[0x55, 0xaa]);
    let mut sum = sum32(sum32(sum32(0, &first[..106]), &first[108..112]), &first[113..]);
    for i in 1..12 {
        let mut b = [0; BLOCK];
        match i {
            1..9 => b[510..].copy_from_slice(&[0x55, 0xaa]),
            11 => b.chunks_mut(4).for_each(|word| word.copy_from_slice(&sum.to_le_bytes())),
            _ => {}
        }
        sum = sum32(sum, &b);
        disk.write(i, &b)?;
        disk.write(12 + i, &b)?;
    }
    disk.write(12, &first)?;
    disk.flush()?;
    disk.write(0, &first)?;
    disk.flush()
}

impl<'a, D: Disk> Fs<'a, D> {
    /// Is there one, even if it is damaged?
    pub fn exists(disk: &mut D) -> Result<bool, Error> {
        let mut first = [0; BLOCK];
        disk.read(0, &mut first)?;
        Ok(&first[3..11] == b"EXFAT   ")
    }

    pub fn mount(mut disk: D, table: Table<'a>) -> Result<Self, Error> {
        if !Self::exists(&mut disk)? {
            return Err(Error::NoFilesystem);
        }
        let mut b = [0; BLOCK];
        disk.read(0, &mut b)?;
        let [blocks, fat, heap, clusters, directory] = [72, 80, 88, 92, 96].map(|at| get(&b, at));
        let shift = b[109] as u32;
        let good = b[108] == 9 && (SMALLEST..16).contains(&shift) && fat == FAT && heap > FAT && clusters as usize <= MOST_CLUSTERS;
        if !good || heap as u64 + ((clusters as u64) << shift) > blocks as u64 || !(4..clusters + 2).contains(&directory) {
            return Err(Error::Corrupt);
        }
        // The directory is contiguous too, but only its chain says how long it is.
        let mut last = directory;
        disk.read(FAT + last / 128, &mut b)?;
        while get(&b, last as usize % 128 * 4) != END {
            if get(&b, last as usize % 128 * 4) != last + 1 || last + 1 >= clusters + 2 {
                return Err(Error::Corrupt);
            }
            last += 1;
            if last % 128 == 0 {
                disk.read(FAT + last / 128, &mut b)?;
            }
        }
        let slots = ((last + 1 - directory) as usize * 2) << shift;
        let slots = slots.min(table.files.len()).min(table.order.len() + 1);
        let block = heap + ((directory - 2) << shift);
        let mut fs =
            Fs { disk, table, blocks, shift, heap, clusters, system: last - 1, directory: block, slots, end: 1, used: [0; MOST_CLUSTERS / 8] };
        fs.take(2, fs.system)?;
        fs.read_directory()?;

        // What the power loss left behind.
        for i in 0..(fs.clusters as usize).div_ceil(8 * BLOCK) {
            fs.disk.read(fs.heap + i as u32, &mut b)?;
            if b != fs.used[i * BLOCK..(i + 1) * BLOCK] {
                fs.disk.write(fs.heap + i as u32, &fs.used[i * BLOCK..(i + 1) * BLOCK])?;
            }
        }
        fs.disk.flush()?;
        Ok(fs)
    }

    fn read_directory(&mut self) -> Result<(), Error> {
        *self.table.count = 0;
        let mut piece = [0; PIECE];
        for slot in 0..self.slots {
            let at = slot * SLOT % PIECE;
            if at == 0 {
                let rest = ((self.slots - slot) * SLOT).next_multiple_of(BLOCK).min(PIECE);
                self.disk.read(self.directory + (slot / 2) as u32, &mut piece[..rest])?;
            }
            let set = &piece[at..at + SLOT];
            match set[0] {
                LABEL if slot == 0 => continue,
                0 if slot > 0 => break,
                kind if slot > 0 && kind & IN_USE == 0 => self.table.files[slot] = File::NONE,
                _ => {
                    let file = read_set(set).filter(|_| slot > 0).ok_or(Error::Corrupt)?;
                    self.take(file.cluster, self.clusters_for(file.size as usize))?;
                    self.table.files[slot] = file;
                    self.table.order[*self.table.count as usize] = slot as u32;
                    *self.table.count += 1;
                }
            }
            self.end = slot + 1;
        }
        let Table { count, order, files } = &mut self.table;
        let order = &mut order[..**count as usize];
        order.sort_unstable_by(|&a, &b| files[a as usize].name.compare(&files[b as usize].name));
        let twice = |pair: &[u32]| files[pair[0] as usize].name.compare(&files[pair[1] as usize].name).is_eq();
        if order.windows(2).any(twice) { Err(Error::Corrupt) } else { Ok(()) }
    }

    /// All files, sorted by name.
    pub fn files(&self) -> impl Iterator<Item = &File> {
        self.order().iter().map(|&slot| &self.table.files[slot as usize])
    }

    /// Give back what `mount` got.
    pub fn unmount(self) -> (D, Table<'a>) {
        (self.disk, self.table)
    }

    pub fn disk(&mut self) -> &mut D {
        &mut self.disk
    }

    /// The block behind the last one that is used.
    pub fn end(&self) -> u32 {
        let last = (0..self.clusters).rev().find(|&i| self.is_used(i as usize)).unwrap_or(0);
        self.block(last + 3)
    }

    /// How many blocks, from its start, a new filesystem of this size would fill with these files.
    pub fn needs(&self, blocks: u32) -> Result<u32, Error> {
        let new = shape(blocks, FILES)?;
        let data: u64 = self.files().map(|file| (file.size as u64).div_ceil((BLOCK as u64) << new.shift)).sum();
        u32::try_from(new.heap as u64 + ((new.system as u64 + data) << new.shift)).map_err(|_| Error::NoSpace)
    }

    /// Overwrite the contents of small files: the settings can have a password in them. Only for a
    /// filesystem that is not needed any more.
    pub fn wipe(&mut self) -> Result<(), Error> {
        for i in 0..self.order().len() {
            let file = self.table.files[self.order()[i] as usize];
            if (1..=8 * BLOCK as u32).contains(&file.size) {
                self.disk.write(self.block(file.cluster), &[0; 8 * BLOCK][..(file.size as usize).next_multiple_of(BLOCK)])?;
            }
        }
        self.disk.flush()
    }

    /// All blocks, bytes in a cluster, and how many files there can be.
    pub fn limits(&self) -> (u32, u32, usize) {
        (self.blocks, (BLOCK as u32) << self.shift, self.slots - 1)
    }

    /// Blocks used by files, and blocks there are for them.
    pub fn usage(&self) -> (u32, u32) {
        let used: u32 = self.used.iter().map(|b| b.count_ones()).sum();
        ((used - self.system) << self.shift, (self.clusters - self.system) << self.shift)
    }

    /// Read from byte `offset`, which must be a multiple of `BLOCK`.
    /// Returns the number of bytes read, 0 at the end of the file.
    pub fn read(&mut self, name: &str, offset: usize, buf: &mut [u8]) -> Result<usize, Error> {
        let file = self.find(name)?.1;
        if offset % BLOCK != 0 {
            return Err(Error::BadOffset);
        }
        let len = (file.size as usize).saturating_sub(offset).min(buf.len());
        let (whole, tail) = buf[..len].split_at_mut(len / BLOCK * BLOCK);
        if len == 0 {
            return Ok(0);
        }
        let block = self.block(file.cluster) + (offset / BLOCK) as u32;
        if !whole.is_empty() {
            self.disk.read(block, whole)?;
        }
        if !tail.is_empty() {
            let mut last = [0; BLOCK];
            self.disk.read(block + (whole.len() / BLOCK) as u32, &mut last)?;
            tail.copy_from_slice(&last[..tail.len()]);
        }
        Ok(len)
    }

    /// Create a file in `folder`, or replace the contents of the one that has
    /// this name, wherever it is. All or nothing.
    pub fn write(&mut self, name: &str, folder: u8, data: &[u8]) -> Result<(), Error> {
        let (name, place) = self.look_up(name)?;
        let slot = match place {
            Ok(i) => self.order()[i] as usize,
            Err(_) => (1..self.slots).find(|&s| s >= self.end || self.table.files[s].name == Name::NONE).ok_or(Error::NoSpace)?,
        };
        let size = u32::try_from(data.len()).map_err(|_| Error::NoSpace)?;
        let cluster = self.allocate(self.clusters_for(data.len()))?;
        if size > 0 {
            let (whole, tail) = data.split_at(data.len() / BLOCK * BLOCK);
            if !whole.is_empty() {
                self.disk.write(self.block(cluster), whole)?;
            }
            if !tail.is_empty() {
                let mut last = [0; BLOCK];
                last[..tail.len()].copy_from_slice(tail);
                self.disk.write(self.block(cluster) + (whole.len() / BLOCK) as u32, &last)?;
            }
            self.mark(cluster, self.clusters_for(data.len()), true)?;
            self.disk.flush()?;
        }
        let old = self.table.files[slot];
        match place {
            Ok(_) => {
                self.set(slot, &File { size, cluster, ..old })?;
                self.release(&old)
            }
            Err(i) => {
                self.set(slot, &File { name, size, cluster, folder })?;
                self.insert(i, slot);
                Ok(())
            }
        }
    }

    /// Put a file into another folder.
    pub fn move_to(&mut self, name: &str, folder: u8) -> Result<(), Error> {
        let (i, file) = self.find(name)?;
        self.set(self.order()[i] as usize, &File { folder, ..file })
    }

    pub fn rename(&mut self, name: &str, new: &str) -> Result<(), Error> {
        let (i, file) = self.find(name)?;
        let (name, place) = self.look_up(new)?;
        if place.is_ok_and(|other| other != i) {
            return Err(Error::NameTaken);
        }
        let slot = self.order()[i] as usize;
        self.set(slot, &File { name, ..file })?;
        self.remove(i);
        let (Ok(i) | Err(i)) = search(self.order(), self.table.files, &name);
        self.insert(i, slot);
        Ok(())
    }

    pub fn delete(&mut self, name: &str) -> Result<(), Error> {
        let (i, file) = self.find(name)?;
        self.set(self.order()[i] as usize, &File::NONE)?;
        self.remove(i);
        self.release(&file)
    }

    // ---- Directory ----

    fn order(&self) -> &[u32] {
        &self.table.order[..*self.table.count as usize]
    }

    fn insert(&mut self, i: usize, slot: usize) {
        let count = *self.table.count as usize;
        self.table.order.copy_within(i..count, i + 1);
        self.table.order[i] = slot as u32;
        *self.table.count += 1;
    }

    fn remove(&mut self, i: usize) {
        self.table.order.copy_within(i + 1..*self.table.count as usize, i);
        *self.table.count -= 1;
    }

    fn look_up(&self, name: &str) -> Result<(Name, Result<usize, usize>), Error> {
        let new = Name::new(name);
        if new.as_str() != name || !new.is_valid() {
            return Err(Error::BadName);
        }
        Ok((new, search(self.order(), self.table.files, &new)))
    }

    /// A file and its place in the order.
    fn find(&self, name: &str) -> Result<(usize, File), Error> {
        let i = self.look_up(name)?.1.map_err(|_| Error::NotFound)?;
        Ok((i, self.table.files[self.order()[i] as usize]))
    }

    /// Change a slot, on the disk first. This one block is what makes a change valid.
    fn set(&mut self, slot: usize, file: &File) -> Result<(), Error> {
        let block = self.directory + (slot / 2) as u32;
        let mut b = [0; BLOCK];
        self.disk.read(block, &mut b)?;
        let set = &mut b[slot % 2 * SLOT..][..SLOT];
        match file.name {
            Name::NONE => (0..SLOT).step_by(ENTRY).for_each(|at| set[at] &= !IN_USE),
            _ => set.copy_from_slice(&new_set(file)),
        }
        self.disk.write(block, &b)?;
        self.disk.flush()?;
        self.table.files[slot] = *file;
        self.end = self.end.max(slot + 1);
        Ok(())
    }

    // ---- Clusters ----

    fn block(&self, cluster: u32) -> u32 {
        self.heap + ((cluster - 2) << self.shift)
    }

    fn clusters_for(&self, bytes: usize) -> u32 {
        bytes.div_ceil(BLOCK << self.shift) as u32
    }

    fn is_used(&self, i: usize) -> bool {
        self.used[i / 8] & 1 << (i % 8) != 0
    }

    /// Mark clusters that must exist and be free, only in memory.
    fn take(&mut self, first: u32, count: u32) -> Result<(), Error> {
        if count > 0 && (first < 2 || first as u64 + count as u64 > self.clusters as u64 + 2) {
            return Err(Error::Corrupt);
        }
        for i in (0..count).map(|n| (first - 2 + n) as usize) {
            if self.is_used(i) {
                return Err(Error::Corrupt);
            }
            self.used[i / 8] |= 1 << (i % 8);
        }
        Ok(())
    }

    /// First gap of `count` clusters. 0 for an empty file.
    fn allocate(&self, count: u32) -> Result<u32, Error> {
        let mut free = 0;
        for i in 0..self.clusters {
            if free == count {
                return Ok(if count == 0 { 0 } else { i + 2 - count });
            }
            free = if self.is_used(i as usize) { 0 } else { free + 1 };
        }
        if free == count { Ok(self.clusters + 2 - count) } else { Err(Error::NoSpace) }
    }

    /// Mark clusters as used or free, in memory and in the bitmap.
    fn mark(&mut self, first: u32, count: u32, used: bool) -> Result<(), Error> {
        let range = (first - 2) as usize..(first - 2 + count) as usize;
        for i in range.clone() {
            let bit = 1 << (i % 8);
            self.used[i / 8] = if used { self.used[i / 8] | bit } else { self.used[i / 8] & !bit };
        }
        let blocks = range.start / (8 * BLOCK)..range.end.div_ceil(8 * BLOCK);
        self.disk.write(self.heap + blocks.start as u32, &self.used[blocks.start * BLOCK..blocks.end * BLOCK])
    }

    /// Give back the clusters of a file that is no longer there.
    fn release(&mut self, old: &File) -> Result<(), Error> {
        if old.size == 0 {
            return Ok(());
        }
        // The settings can have a password in them, so nothing of a small file stays behind.
        if old.size as usize <= 8 * BLOCK {
            let bytes = (old.size as usize).next_multiple_of(BLOCK);
            self.disk.write(self.block(old.cluster), &[0; 8 * BLOCK][..bytes])?;
        }
        self.mark(old.cluster, self.clusters_for(old.size as usize), false)
    }
}

impl<D: Disk> Fs<'_, Window<D>> {
    /// Make a new filesystem somewhere else on the disk, with all files of this one. What is read back is
    /// compared. Until the end there is no valid filesystem at the new place, and this one stays as it is.
    pub fn copy_to(&mut self, to: Part) -> Result<(), Error> {
        let from = self.disk.part;
        let done = self.copy_all(from, to);
        self.disk.part = from;
        done
    }

    fn copy_all(&mut self, from: Part, to: Part) -> Result<(), Error> {
        let new = shape(to.blocks, FILES)?;
        if self.needs(to.blocks)? > to.blocks {
            return Err(Error::NoSpace);
        }
        self.disk.part = to;
        format(&mut self.disk, to.blocks, FILES)?;
        let mut first = [0; BLOCK];
        self.disk.read(0, &mut first)?;
        self.disk.write(0, &[0; BLOCK])?;
        self.disk.flush()?;

        let block_of = |cluster: u32| new.heap + ((cluster - 2) << new.shift);
        let (mut slot, mut cluster) = (1, 2 + new.system);
        let mut b = [0; BLOCK]; // of the directory
        self.disk.read(block_of(new.directory), &mut b)?;
        for i in 0..self.order().len() {
            let file = self.table.files[self.order()[i] as usize];
            let mut copy = [[0; PIECE]; 2];
            let blocks = file.size.div_ceil(BLOCK as u32);
            for at in (0..blocks).step_by(PIECE / BLOCK) {
                let length = ((blocks - at) as usize * BLOCK).min(PIECE);
                let [data, check] = copy.each_mut().map(|c| &mut c[..length]);
                let old = self.block(file.cluster) + at;
                self.disk.part = from;
                self.disk.read(old, data)?;
                self.disk.part = to;
                self.disk.write(block_of(cluster) + at, data)?;
                self.disk.read(block_of(cluster) + at, check)?;
                if data != check {
                    return Err(Error::Io);
                }
            }
            if slot % 2 == 0 {
                b = [0; BLOCK];
            }
            let size = file.size.div_ceil((BLOCK as u32) << new.shift);
            let copy = File { cluster: if file.size > 0 { cluster } else { 0 }, ..file };
            b[slot % 2 * SLOT..][..SLOT].copy_from_slice(&new_set(&copy));
            self.disk.write(block_of(new.directory) + (slot / 2) as u32, &b)?;
            (slot, cluster) = (slot + 1, cluster + size);
        }
        for block in 0..(cluster - 2).div_ceil(8 * BLOCK as u32) {
            let mut b = [0u8; BLOCK];
            (block * 4096..cluster - 2).take(4096).for_each(|n| b[n as usize % 4096 / 8] |= 1 << (n % 8));
            self.disk.write(new.heap + block, &b)?;
        }
        self.disk.flush()?;
        self.disk.write(0, &first)?;
        self.disk.flush()
    }
}
