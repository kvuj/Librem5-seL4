//! The phone's main storage, an eMMC chip. Like sdio.rs it does not depend on
//! the controller. Source: JEDEC's eMMC commands as used in Linux (mmc.c). Also how our disk is
//! divided, and how a new system gets on it.

use crate::sdio::{Data, Error, Host, Reply};

pub const BLOCK: usize = 512;
const ADDRESS: u32 = 1 << 16; // we choose it
const FAILED: u32 = 0xfdf9_8080; // error bits in a reply
const MOST: usize = 128; // blocks per command

pub struct Emmc<H> {
    host: H,
    pub blocks: u32,
}

impl<H: Host> Emmc<H> {
    pub fn start(mut host: H) -> Result<Self, Error> {
        host.command(0, 0, Reply::None)?;
        host.wait_ms(2);
        let mut tries = 0;
        let kind = loop {
            // 2.7 to 3.6 V and 1.8 V, addresses in blocks
            let answer = host.command(1, 0x40ff_8080, Reply::Unchecked)?;
            if answer >> 31 == 1 {
                break answer >> 29 & 3;
            }
            tries += 1;
            if tries == 100 {
                return Err(Error::NotReady);
            }
            host.wait_ms(10);
        };
        if kind != 2 {
            return Err(Error::Unknown); // smaller than 2 GB
        }
        host.command(2, 0, Reply::Long)?;
        let mut emmc = Emmc { host, blocks: 0 };
        emmc.checked(3, ADDRESS, Reply::Checked)?;
        emmc.checked(7, ADDRESS, Reply::Busy)?;
        emmc.checked(6, 3 << 24 | 183 << 16 | 1 << 8, Reply::Busy)?; // four data lines
        emmc.settle()?;
        emmc.host.fast();
        let mut about = [0; BLOCK];
        let reply = emmc.host.data(8, 0, BLOCK, Data::Read(&mut about))?;
        accepted(reply)?;
        emmc.blocks = u32::from_le_bytes([about[212], about[213], about[214], about[215]]);
        Ok(emmc)
    }

    /// `buf` is a multiple of `BLOCK` long.
    pub fn read(&mut self, mut block: u32, buf: &mut [u8]) -> Result<(), Error> {
        for part in buf.chunks_mut(MOST * BLOCK) {
            let count = self.announce(block, part.len())?;
            accepted(self.host.data(18, block, BLOCK, Data::Read(part))?)?;
            self.settle()?;
            block += count;
        }
        Ok(())
    }

    /// Returns once the chip has stored the data: its cache is off after a reset. The data is read back, because
    /// the controller can lose some on the way without an error.
    pub fn write(&mut self, mut block: u32, data: &[u8]) -> Result<(), Error> {
        let mut copy = [0; 32 * BLOCK];
        for part in data.chunks(MOST * BLOCK) {
            let count = self.announce(block, part.len())?;
            accepted(self.host.data(25, block, BLOCK, Data::Write(part))?)?;
            self.settle()?;
            for (i, piece) in part.chunks(copy.len()).enumerate() {
                let copy = &mut copy[..piece.len()];
                self.read(block + i as u32 * 32, copy)?;
                if copy != piece {
                    return Err(Error::Damaged);
                }
            }
            block += count;
        }
        Ok(())
    }

    /// Say how many blocks follow, so that the transfer ends by itself.
    fn announce(&mut self, block: u32, length: usize) -> Result<u32, Error> {
        let count = (length / BLOCK) as u32;
        if length % BLOCK != 0 || block.checked_add(count).is_none_or(|end| end > self.blocks) {
            return Err(Error::Refused);
        }
        self.checked(23, count, Reply::Checked)?;
        Ok(count)
    }

    /// Wait until the chip is done, and see if the last command worked.
    fn settle(&mut self) -> Result<(), Error> {
        for _ in 0..5000 {
            let status = self.checked(13, ADDRESS, Reply::Checked)?;
            if status >> 8 & 0x1f == 4 << 1 | 1 {
                return Ok(()); // idle and ready for data
            }
            self.host.wait_ms(1);
        }
        Err(Error::NotReady)
    }

    fn checked(&mut self, index: u32, arg: u32, reply: Reply) -> Result<u32, Error> {
        accepted(self.host.command(index, arg, reply)?)
    }
}

fn accepted(reply: u32) -> Result<u32, Error> {
    if reply & FAILED != 0 { Err(Error::Refused) } else { Ok(reply) }
}

/// What the first block of a disk made by tools/sdimage.py says.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Layout {
    /// The system image: first block, bytes and checksum. For the boot loader.
    pub system: (u32, u32, u32),
    /// The user's files: first block, and number of blocks.
    pub files: (u32, u32),
    /// Where the system's part ends, with its room for updates.
    pub end: u32,
}

/// None if this is not a disk of ours. Nothing may be written to it then.
pub fn layout(first: &[u8; BLOCK], blocks: u32) -> Option<Layout> {
    let word = |at: usize| u32::from_le_bytes([first[at], first[at + 1], first[at + 2], first[at + 3]]);
    let ours = &first[400..408] == b"L5OSdisk" && word(440) == 0x5e_1405 && first[510..] == [0x55, 0xaa];
    let (system, files) = ((word(408), word(412), word(416)), (word(462 + 8), word(462 + 12)));
    let system_end = system.0 as u64 + (system.1 as u64).div_ceil(BLOCK as u64);
    let end = word(446 + 8).saturating_add(word(446 + 12));
    let inside = files.0 as u64 + files.1 as u64 <= blocks as u64 && system_end <= end as u64 && end <= files.0;
    let valid = ours && inside && first[462 + 4] == 0x7f && files.1 > 0 && system.0 > 0;
    valid.then_some(Layout { system, files, end })
}

/// Goes on from the checksum of what came before, 0 at first.
pub fn crc32(before: u32, data: &[u8]) -> u32 {
    let table: [u32; 256] =
        core::array::from_fn(|i| (0..8).fold(i as u32, |c, _| if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }));
    !data.iter().fold(!before, |sum, &byte| table[(sum as u8 ^ byte) as usize] ^ sum >> 8)
}

const PLACE: u32 = 0x8000; // blocks: 16 MB

/// Where a new system of this size may go: one of two places at the end of the system's part, not the one
/// that is in use. The original system before them stays.
pub fn free_place(now: &Layout, size: u32) -> Option<u32> {
    let (start, end) = (now.system.0, now.system.0 as u64 + (now.system.1 as u64).div_ceil(BLOCK as u64));
    let fits = size > 0 && size <= PLACE * BLOCK as u32;
    let mut places = [2, 1].into_iter().filter_map(|n| now.end.checked_sub(n * PLACE));
    places.find(|&place| fits && place > 0 && (place as u64 >= end || place + PLACE <= start))
}

/// Replace the system that the boot loader starts. `system` is filled up to whole blocks. The old one
/// is in use until the last step, which writes a single block, so it may be interrupted at any time.
pub fn replace<H: Host>(emmc: &mut Emmc<H>, system: &[u8], size: u32, sum: u32) -> Result<(), &'static str> {
    const STORAGE: &str = "the storage does not work";
    if system.len() != (size as usize).next_multiple_of(BLOCK) || crc32(0, &system[..size as usize]) != sum {
        return Err("it was damaged on the way");
    }
    let mut first = [0; BLOCK];
    emmc.read(0, &mut first).map_err(|_| STORAGE)?;
    let old = layout(&first, emmc.blocks).ok_or("the storage has no system of ours")?;
    let place = free_place(&old, size).ok_or("it is too large")?;
    emmc.write(place, system).map_err(|_| STORAGE)?;
    for (at, word) in [(408, place), (412, size), (416, sum)] {
        first[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    let new = Layout { system: (place, size, sum), ..old };
    if layout(&first, emmc.blocks) != Some(new) {
        return Err("the storage has no room");
    }
    emmc.write(0, &first).map_err(|_| STORAGE)
}
