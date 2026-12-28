//! Read a file from a squashfs volume, the format of the phone's flash chip.
//! Only zlib compression, which is mksquashfs's default and what Purism uses.
//! Source: Documentation/filesystems/squashfs.rst and squashfs_fs.h in Linux.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Error {
    Io = 1,
    NotSquashfs,
    Unsupported,
    Damaged,
    NotFound,
    TooLarge,
}

pub trait Flash {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> Result<(), Error>;
}

const META: usize = 8192;
const NO_FRAGMENT: u32 = !0;

/// A place in the metadata: address of a block, and position in its contents.
#[derive(Clone, Copy)]
struct Place {
    block: u32,
    at: usize,
}

pub struct Squash<'a, F> {
    flash: F,
    raw: &'a mut [u8],
    piece: &'a mut [u8],
    meta: [u8; META], // the contents of the metadata block `block`
    block: u32,
    length: usize,
    next: u32,
    block_size: usize,
    root: u64,
    inodes: u32,
    directories: u32,
    fragments: u32,
}

fn u16_at(bytes: &[u8], at: usize) -> usize {
    u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl<'a, F: Flash> Squash<'a, F> {
    /// `raw` and `piece` are for work; each must hold a block (usually 128 KB).
    pub fn open(mut flash: F, raw: &'a mut [u8], piece: &'a mut [u8]) -> Result<Self, Error> {
        let mut sb = [0; 96];
        flash.read(0, &mut sb)?;
        if u32_at(&sb, 0) != 0x7371_7368 {
            return Err(Error::NotSquashfs);
        }
        let block_size = u32_at(&sb, 12) as usize;
        let room = raw.len().min(piece.len());
        if u16_at(&sb, 20) != 1 || u16_at(&sb, 28) != 4 || block_size < 4096 || block_size > room || room < META {
            return Err(Error::Unsupported);
        }
        let root = u32_at(&sb, 32) as u64 | (u32_at(&sb, 36) as u64) << 32;
        let (inodes, directories, fragments) = (u32_at(&sb, 64), u32_at(&sb, 72), u32_at(&sb, 80));
        let (meta, block, length, next) = ([0; META], !0, 0, 0);
        Ok(Squash { flash, raw, piece, meta, block, length, next, block_size, root, inodes, directories, fragments })
    }

    /// Read a whole file, such as "brcm/name.bin". Returns its length.
    pub fn file(&mut self, path: &str, out: &mut [u8]) -> Result<usize, Error> {
        let mut inode = self.inode(self.root);
        for name in path.split('/') {
            let reference = self.find(inode, name)?;
            inode = self.inode(reference);
        }
        let mut head = [0; 56];
        let kind = self.head(&mut inode, &mut head)?;
        let (mut from, size, fragment, offset, used) = match kind {
            2 => (u32_at(&head, 16), u32_at(&head, 28), u32_at(&head, 20), u32_at(&head, 24), 32),
            9 => (u32_at(&head, 16), u32_at(&head, 24), u32_at(&head, 44), u32_at(&head, 48), 56),
            _ => return Err(Error::NotFound),
        };
        let size = size as usize;
        let out = out.get_mut(..size).ok_or(Error::TooLarge)?;
        self.metadata(&mut inode, &mut head[..used])?; // now at the list of block sizes
        let whole = if fragment == NO_FRAGMENT { size } else { size - size % self.block_size };
        let (blocks, tail) = out.split_at_mut(whole);
        for part in blocks.chunks_mut(self.block_size) {
            let mut word = [0; 4];
            self.metadata(&mut inode, &mut word)?;
            let stored = u32_at(&word, 0);
            if stored == 0 {
                part.fill(0);
                continue;
            }
            let length = Self::unpack(&mut self.flash, self.raw, from, stored, part)?;
            if length != part.len() {
                return Err(Error::Damaged);
            }
            from = from.wrapping_add(stored & 0xff_ffff);
        }
        if !tail.is_empty() {
            // The ends of several files share one block.
            let mut entry = [0; 8];
            let table = self.fragments.wrapping_add(fragment / 512 * 8);
            self.flash.read(table, &mut entry)?;
            let mut place = Place { block: u32_at(&entry, 0), at: (fragment % 512 * 16) as usize };
            let mut entry = [0; 16];
            self.metadata(&mut place, &mut entry)?;
            let (from, stored) = (u32_at(&entry, 0), u32_at(&entry, 8));
            let length = Self::unpack(&mut self.flash, self.raw, from, stored, self.piece)?;
            let (start, piece) = (offset as usize, &self.piece[..length]);
            let end = start.checked_add(tail.len()).ok_or(Error::Damaged)?;
            tail.copy_from_slice(piece.get(start..end).ok_or(Error::Damaged)?);
        }
        Ok(size)
    }

    /// The place of an inode from its number: block in the table, position in it.
    fn inode(&self, reference: u64) -> Place {
        let block = self.inodes.wrapping_add((reference >> 16) as u32);
        Place { block, at: (reference & 0xffff) as usize }
    }

    /// Read the start of an inode without moving on. Returns its kind.
    fn head(&mut self, inode: &mut Place, head: &mut [u8; 56]) -> Result<usize, Error> {
        let mut place = *inode;
        self.metadata(&mut place, &mut head[..32])?;
        let kind = u16_at(head, 0);
        if kind >= 8 {
            let rest = if kind == 9 { 56 } else { 40 };
            self.metadata(&mut place, &mut head[32..rest])?;
        }
        Ok(kind)
    }

    fn find(&mut self, mut directory: Place, wanted: &str) -> Result<u64, Error> {
        let mut head = [0; 56];
        let (block, size, at) = match self.head(&mut directory, &mut head)? {
            1 => (u32_at(&head, 16), u16_at(&head, 24), u16_at(&head, 26)),
            8 => (u32_at(&head, 24), u32_at(&head, 20) as usize, u16_at(&head, 34)),
            _ => return Err(Error::NotFound),
        };
        let mut place = Place { block: self.directories.wrapping_add(block), at };
        let mut left = size.saturating_sub(3); // the size counts "." and ".."
        while left > 0 {
            let mut group = [0; 12];
            self.metadata(&mut place, &mut group)?;
            left = left.saturating_sub(12);
            for _ in 0..=u32_at(&group, 0).min(255) {
                let mut entry = [0; 8];
                self.metadata(&mut place, &mut entry)?;
                let length = u16_at(&entry, 6) + 1;
                let mut name = [0; 256];
                let name = name.get_mut(..length).ok_or(Error::Damaged)?;
                self.metadata(&mut place, name)?;
                if name == wanted.as_bytes() {
                    return Ok((u32_at(&group, 4) as u64) << 16 | u16_at(&entry, 0) as u64);
                }
                left = left.saturating_sub(8 + length);
            }
        }
        Err(Error::NotFound)
    }

    /// Read metadata and move on. It is one stream, cut into packed blocks.
    fn metadata(&mut self, place: &mut Place, buf: &mut [u8]) -> Result<(), Error> {
        for byte in buf {
            if self.block != place.block {
                self.load(place.block)?;
            }
            if place.at >= self.length {
                if self.length != META || place.at != META {
                    return Err(Error::Damaged);
                }
                *place = Place { block: self.next, at: 0 };
                self.load(place.block)?;
            }
            *byte = *self.meta.get(place.at).ok_or(Error::Damaged)?;
            place.at += 1;
        }
        Ok(())
    }

    fn load(&mut self, block: u32) -> Result<(), Error> {
        let mut head = [0; 2];
        self.flash.read(block, &mut head)?;
        let head = u16_at(&head, 0) as u32;
        let size = head & 0x7fff;
        if size as usize > META {
            return Err(Error::Damaged);
        }
        self.block = !0;
        // The same as for data, but the "not packed" bit is elsewhere.
        let stored = size | (head >> 15) << 24;
        self.length = Self::unpack(&mut self.flash, self.raw, block.wrapping_add(2), stored, &mut self.meta)?;
        self.next = block.wrapping_add(2 + size);
        self.block = block;
        if self.length == 0 { Err(Error::Damaged) } else { Ok(()) }
    }

    /// Read `stored` bytes and unpack them; bit 24 says that they are not packed.
    fn unpack(flash: &mut F, raw: &mut [u8], from: u32, stored: u32, out: &mut [u8]) -> Result<usize, Error> {
        let size = (stored & 0xff_ffff) as usize;
        if stored & 1 << 24 != 0 {
            flash.read(from, out.get_mut(..size).ok_or(Error::Damaged)?)?;
            return Ok(size);
        }
        let raw = raw.get_mut(..size).ok_or(Error::Damaged)?;
        flash.read(from, raw)?;
        unzip(raw, out).ok_or(Error::Damaged)
    }
}

/// The bits of packed data, lowest first.
struct Bits<'a> {
    data: &'a [u8],
    at: usize, // in bits
}

impl Bits<'_> {
    fn take(&mut self, count: usize) -> Option<usize> {
        let mut value = 0;
        for i in 0..count {
            value |= (*self.data.get(self.at / 8)? as usize >> (self.at % 8) & 1) << i;
            self.at += 1;
        }
        Some(value)
    }
}

/// A code where frequent symbols are short: how many symbols have each length,
/// and the symbols in order.
struct Code {
    counts: [u16; 16],
    symbols: [u16; 288],
}

impl Code {
    fn new(lengths: &[u8]) -> Code {
        let mut code = Code { counts: [0; 16], symbols: [0; 288] };
        lengths.iter().for_each(|&length| code.counts[length as usize] += 1);
        code.counts[0] = 0;
        let mut next = [0; 16];
        for i in 1..16 {
            next[i] = next[i - 1] + code.counts[i - 1] as usize;
        }
        for (symbol, &length) in lengths.iter().enumerate().filter(|(_, &length)| length > 0) {
            code.symbols[next[length as usize]] = symbol as u16;
            next[length as usize] += 1;
        }
        code
    }

    fn read(&self, bits: &mut Bits) -> Option<usize> {
        let (mut value, mut first, mut index) = (0, 0, 0);
        for &count in &self.counts[1..] {
            value |= bits.take(1)?;
            let count = count as usize;
            if value < first + count {
                return Some(*self.symbols.get(index + value - first)? as usize);
            }
            index += count;
            first = (first + count) << 1;
            value <<= 1;
        }
        None
    }
}

/// Unpack zlib data (RFC 1950 and 1951). None if it is damaged or does not fit.
pub fn unzip(data: &[u8], out: &mut [u8]) -> Option<usize> {
    if data.len() < 6 || data[0] & 15 != 8 || u16::from_be_bytes([data[0], data[1]]) % 31 != 0 || data[1] & 0x20 != 0 {
        return None;
    }
    let (data, sum) = data[2..].split_at(data.len() - 6);
    let length = inflate(data, out)?;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &out[..length] {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (sum == (b << 16 | a).to_be_bytes()).then_some(length)
}

/// Unpack the data alone (RFC 1951).
pub fn inflate(data: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut bits = Bits { data, at: 0 };
    let mut length = 0;
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                let start = bits.at.div_ceil(8);
                let head = data.get(start..start + 4)?;
                let count = u16_at(head, 0);
                if count ^ u16_at(head, 2) != 0xffff {
                    return None;
                }
                out.get_mut(length..length + count)?.copy_from_slice(data.get(start + 4..start + 4 + count)?);
                length += count;
                bits.at = (start + 4 + count) * 8;
            }
            1 => {
                let mut lengths = [8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                block(&mut bits, &Code::new(&lengths), &Code::new(&[5; 30]), out, &mut length)?;
            }
            2 => {
                let (literals, distances) = (bits.take(5)? + 257, bits.take(5)? + 1);
                let count = bits.take(4)? + 4;
                let mut lengths = [0; 19];
                for place in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15].into_iter().take(count) {
                    lengths[place] = bits.take(3)? as u8;
                }
                let code = Code::new(&lengths);
                let mut lengths = [0; 320];
                let mut at = 0;
                while at < literals + distances {
                    let (value, repeat) = match code.read(&mut bits)? {
                        16 => (*lengths.get(at.checked_sub(1)?)?, bits.take(2)? + 3),
                        17 => (0, bits.take(3)? + 3),
                        18 => (0, bits.take(7)? + 11),
                        value => (value as u8, 1),
                    };
                    lengths.get_mut(at..at + repeat)?.fill(value);
                    at += repeat;
                }
                if literals > 286 || distances > 30 || at != literals + distances {
                    return None;
                }
                let (literal, distance) = (Code::new(&lengths[..literals]), Code::new(&lengths[literals..at]));
                block(&mut bits, &literal, &distance, out, &mut length)?;
            }
            _ => return None,
        }
        if last {
            return Some(length);
        }
    }
}

/// Single bytes, and copies of earlier output given by length and distance.
fn block(bits: &mut Bits, literal: &Code, distance: &Code, out: &mut [u8], length: &mut usize) -> Option<()> {
    loop {
        match literal.read(bits)? {
            symbol @ 0..=255 => {
                *out.get_mut(*length)? = symbol as u8;
                *length += 1;
            }
            256 => return Some(()),
            symbol => {
                let step = symbol - 257;
                let count = match step {
                    0..=7 => step + 3,
                    28 => 258,
                    8..=27 => {
                        let extra = step / 4 - 1;
                        ((4 + step % 4) << extra) + 3 + bits.take(extra)?
                    }
                    _ => return None,
                };
                let step = distance.read(bits)?;
                let back = match step {
                    0..=3 => step + 1,
                    4..=29 => {
                        let extra = step / 2 - 1;
                        ((2 + step % 2) << extra) + 1 + bits.take(extra)?
                    }
                    _ => return None,
                };
                let from = length.checked_sub(back)?;
                out.get(*length..*length + count)?;
                for i in 0..count {
                    out[*length + i] = out[from + i];
                }
                *length += count;
            }
        }
    }
}
