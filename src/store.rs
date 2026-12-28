//! Files for other programs. The GUI calls the storage PD and shares one buffer
//! with it; it never sees the disk. One request at a time. The list of all files is
//! in more shared memory, which only storage can write.

pub use crate::fs::{File, Name};
use crate::fs::{search, Disk, Error, Fs, Table, BLOCK, NAME, SLOTS};
use crate::println;
use crate::rt::call;

const BUFFER: usize = 0x9101_0000; // same address in both PDs
const BUFFER_SIZE: usize = 0x6_0000 - 2 * NAME;
const NAMES: usize = BUFFER + BUFFER_SIZE; // the name a request is about, and a new one
const LIST: usize = 0xa200_0000; // count, order, files; the same address in both PDs
const CHANNEL: usize = 1; // in the PD that uses files

const KIND: usize = 0;
const LOAD: usize = 1;
const SAVE: usize = 2;
const USAGE: usize = 4;
const MOVE: usize = 5;
const RENAME: usize = 6;
const DELETE: usize = 7;
const PLACE: usize = 8;
const FAILED: usize = usize::MAX;

const ORDER: usize = LIST + 4;
const FILES: usize = ORDER + 4 * SLOTS;

fn count() -> usize {
    unsafe { (LIST as *const u32).read_volatile() as usize }
}

fn list() -> (&'static [u32], &'static [File]) {
    unsafe { (core::slice::from_raw_parts(ORDER as *const u32, count()), core::slice::from_raw_parts(FILES as *const File, SLOTS)) }
}

/// All files, sorted by name.
pub fn files() -> impl ExactSizeIterator<Item = &'static File> {
    let (order, files) = list();
    order.iter().map(|&slot| &files[slot as usize])
}

/// The file at this place of `files`.
pub fn file(i: usize) -> &'static File {
    let (order, files) = list();
    &files[order[i] as usize]
}

pub fn find(name: Name) -> Option<&'static File> {
    let (order, files) = list();
    search(order, files, &name).ok().map(file)
}

/// The shared buffer: what `load` read, or what `save` shall write.
pub fn buffer() -> &'static mut [u8] {
    // The two PDs take turns: the caller waits while storage works.
    unsafe { core::slice::from_raw_parts_mut(BUFFER as *mut u8, BUFFER_SIZE) }
}

/// Two names behind the buffer.
fn names() -> &'static mut [Name; 2] {
    unsafe { &mut *(NAMES as *mut [Name; 2]) }
}

fn request(op: usize, name: &str, folder: u8, len: usize) -> Option<usize> {
    if name.len() > NAME {
        return None;
    }
    names()[0] = Name::new(name);
    call(CHANNEL, [op, folder as usize, len]).filter(|&answer| answer != FAILED)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    None,
    /// Everything is lost when the phone is switched off.
    Memory,
    Disk,
}

pub fn kind() -> Kind {
    match request(KIND, "", 0, 0) {
        None => Kind::None,
        Some(0) => Kind::Memory,
        Some(_) => Kind::Disk,
    }
}

/// Read a file into the buffer and return its size, 0 if there is no such file.
/// None means that it could not be read.
pub fn load(name: &str) -> Option<usize> {
    request(LOAD, name, 0, 0)
}

/// Replace a file with the first `len` bytes of the buffer. A new file goes to
/// `folder`, an old one stays where it is.
pub fn save(name: &str, folder: u8, len: usize) -> bool {
    request(SAVE, name, folder, len).is_some()
}

pub fn move_to(name: &str, folder: u8) -> bool {
    request(MOVE, name, folder, 0).is_some()
}

pub fn rename(name: &str, new: Name) -> bool {
    names()[1] = new;
    request(RENAME, name, 0, 0).is_some()
}

pub fn delete(name: &str) -> bool {
    request(DELETE, name, 0, 0).is_some()
}

/// Bytes used by files, and bytes there are for them.
pub fn usage() -> Option<(u64, u64)> {
    let answer = request(USAGE, "", 0, 0)? as u64;
    Some(((answer >> 32) * BLOCK as u64, (answer & 0xffff_ffff) * BLOCK as u64))
}

/// Where the filesystem is. All sizes are in bytes.
pub struct Place {
    /// The whole chip, 0 if the files are in memory.
    pub chip: u64,
    /// What is before the filesystem.
    pub before: u64,
    pub size: u64,
    /// Every file fills whole clusters.
    pub cluster: u32,
    /// The most files there can be.
    pub files: u32,
}

pub fn place() -> Option<Place> {
    request(PLACE, "", 0, 0)?;
    let word = |i: usize| u32::from_le_bytes(core::array::from_fn(|n| buffer()[i * 4 + n]));
    let bytes = |i| word(i) as u64 * BLOCK as u64;
    Some(Place { chip: bytes(0), before: bytes(1), size: bytes(2), cluster: word(3), files: word(4) })
}

/// The storage PD's side. Without a filesystem every request fails; it never
/// formats a disk by itself.
pub struct Server<D> {
    fs: Option<Fs<'static, D>>,
    kind: Kind,
    /// Blocks of the whole chip, and the first one of the filesystem.
    chip: (u32, u32),
}

impl<D: Disk> Server<D> {
    pub fn start(disk: Result<D, Error>, kind: Kind, chip: (u32, u32)) -> Self {
        let table = unsafe {
            Table {
                count: &mut *(LIST as *mut u32),
                order: core::slice::from_raw_parts_mut(ORDER as *mut u32, SLOTS),
                files: core::slice::from_raw_parts_mut(FILES as *mut File, SLOTS),
            }
        };
        match disk.and_then(|disk| Fs::mount(disk, table)) {
            Ok(fs) => {
                println!("storage: ready, {} files", count());
                Server { fs: Some(fs), kind, chip }
            }
            Err(e) => {
                unsafe { (LIST as *mut u32).write_volatile(0) };
                println!("storage: none ({e:?})");
                Server { fs: None, kind, chip }
            }
        }
    }

    pub fn answer(&mut self, msg: [usize; 3]) -> usize {
        self.handle(msg).unwrap_or_else(|e| {
            if self.fs.is_some() {
                println!("storage: request failed ({e:?})");
            }
            FAILED
        })
    }

    fn handle(&mut self, [op, folder, len]: [usize; 3]) -> Result<usize, Error> {
        let fs = self.fs.as_mut().ok_or(Error::NoFilesystem)?;
        let [name, new] = *names();
        let (name, folder) = (name.as_str(), folder as u8);
        match op {
            KIND => return Ok((self.kind == Kind::Disk) as usize),
            LOAD => {
                return match fs.read(name, 0, buffer()) {
                    Err(Error::NotFound) => Ok(0),
                    result => result,
                }
            }
            SAVE => fs.write(name, folder, buffer().get(..len).ok_or(Error::NoSpace)?)?,
            USAGE => {
                let (used, total) = fs.usage();
                return Ok((used as usize) << 32 | total as usize);
            }
            PLACE => {
                let (blocks, cluster, files) = fs.limits();
                for (to, word) in buffer().chunks_mut(4).zip([self.chip.0, self.chip.1, blocks, cluster, files as u32]) {
                    to.copy_from_slice(&word.to_le_bytes());
                }
            }
            MOVE => fs.move_to(name, folder)?,
            RENAME => fs.rename(name, new.as_str())?,
            DELETE => fs.delete(name)?,
            _ => return Err(Error::NotFound),
        }
        Ok(0)
    }
}
