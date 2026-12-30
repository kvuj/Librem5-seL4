//! Files for other programs. The GUI calls the storage PD and shares one buffer
//! with it; it never sees the disk. One request at a time. The list of all files is
//! in more shared memory, which only storage can write.

pub use crate::fs::{File, Name};
use core::fmt::Write;
use crate::fs::{format, search, Disk, Error, Fs, Part, Table, Window, BLOCK, NAME, SLOTS};
use crate::parts::{edit, repair, Edit, Parts};
use crate::control::{number, Answer, ANSWER};
use crate::rt::{call, has_channel, now_us};
use crate::{log, println};

const BUFFER: usize = 0xa300_0000; // same address in both PDs
const BUFFER_SIZE: usize = 0x100_0000 - 2 * NAME; // a photo needs up to 13 MB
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
const LOG: usize = 9;
const PARTS_NOW: usize = 10;
const EDIT: usize = 11;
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
pub fn files() -> impl ExactSizeIterator<Item = &'static File> + DoubleEndedIterator {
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

/// Keep a copy of the log, for the time without a cable and after a restart.
pub fn save_log() {
    request(LOG, "", 0, 0);
}

/// The logs of this start and of the one before.
const LOGS: [&str; 2] = ["System log", "System log before"];
const LOGS_FOLDER: u8 = 4;

/// Bytes used by files, and bytes there are for them.
pub fn usage() -> Option<(u64, u64)> {
    let answer = request(USAGE, "", 0, 0)? as u64;
    Some(((answer >> 32) * BLOCK as u64, (answer & 0xffff_ffff) * BLOCK as u64))
}

/// Where the filesystem is. All sizes are in bytes.
pub struct Place {
    pub size: u64,
    /// Every file fills whole clusters.
    pub cluster: u32,
    /// The most files there can be.
    pub files: u32,
}

fn word(i: usize) -> u32 {
    u32::from_le_bytes(core::array::from_fn(|n| buffer()[i * 4 + n]))
}

fn answer_words(words: impl IntoIterator<Item = u32>) {
    for (to, word) in buffer().chunks_mut(4).zip(words) {
        to.copy_from_slice(&word.to_le_bytes());
    }
}

pub fn place() -> Option<Place> {
    request(PLACE, "", 0, 0)?;
    Some(Place { size: word(0) as u64 * BLOCK as u64, cluster: word(1), files: word(2) })
}

/// The parts of the chip, if it is ours.
pub fn parts() -> Option<Parts> {
    request(PARTS_NOW, "", 0, 0)?;
    let part = |i: usize| Some(Part { first: word(2 + 2 * i), blocks: word(3 + 2 * i) }).filter(|part| part.blocks > 0);
    Some(Parts { chip: word(0), system: word(1), all: core::array::from_fn(part) })
}

/// Change the parts. This may take minutes. All files may be others afterwards.
pub fn change_parts(what: Edit) -> bool {
    let (verb, a, b) = match what {
        Edit::New(part) => (0, part.first, part.blocks),
        Edit::Delete(i) => (1, i as u32, 0),
        Edit::Erase(i) => (2, i as u32, 0),
        Edit::Use(i) => (3, i as u32, 0),
        Edit::Copy(i) => (4, i as u32, 0),
        Edit::Resize(i, blocks) => (5, i as u32, blocks),
    };
    answer_words([a, b]);
    request(EDIT, "", verb, 0).is_some()
}

/// The storage PD's side. Without a filesystem every request fails; it only makes one where the user wants that,
/// or in our own new partition.
pub struct Server<D: Disk + 'static> {
    fs: Option<Fs<'static, Window<D>>>,
    kind: Kind,
    chip: u32, // its blocks, 0 if there are no parts
    has_log: bool, // of this start
}

fn table() -> Table<'static> {
    unsafe {
        Table {
            count: &mut *(LIST as *mut u32),
            order: core::slice::from_raw_parts_mut(ORDER as *mut u32, SLOTS),
            files: core::slice::from_raw_parts_mut(FILES as *mut File, SLOTS),
        }
    }
}

impl<D: Disk> Server<D> {
    /// The files are in a part of the disk. `chip`: all blocks, or 0 if its parts can not be changed.
    pub fn start(disk: Result<(D, Part), Error>, kind: Kind, chip: u32) -> Self {
        let mut server = Server { fs: None, kind, chip, has_log: false };
        match disk.and_then(|(disk, part)| Fs::mount(Window { disk, part }, table())) {
            Ok(fs) => {
                println!("storage: ready, {} files", count());
                server.fs = Some(fs);
            }
            Err(e) => {
                unsafe { (LIST as *mut u32).write_volatile(0) };
                println!("storage: none ({e:?})");
            }
        }
        server
    }

    /// Our own disk: the part with the files gets a filesystem if it has none. A damaged one is left alone.
    pub fn open(mut disk: D, chip: u32) -> Self {
        let part = repair(&mut disk, chip).and_then(|parts| parts.and_then(|parts| parts.all[0]).ok_or(Error::NoFilesystem));
        let ready = part.and_then(|part| {
            let mut window = Window { disk: &mut disk, part };
            if !Fs::exists(&mut window)? {
                format(&mut window, part.blocks, crate::fs::FILES)?;
            }
            Ok(part)
        });
        Self::start(ready.map(|part| (disk, part)), Kind::Disk, chip)
    }

    /// Change the parts, and go on with the files that are the user's now.
    fn edit(&mut self, what: Edit) -> Result<(), Error> {
        let (mut window, mut table) = self.fs.take().ok_or(Error::NoFilesystem)?.unmount();
        println!("storage: {what:?}");
        let start = now_us();
        let done = edit(&mut window.disk, self.chip, &mut table, what);
        println!("storage: {done:?} after {} ms", (now_us() - start) / 1000);
        let log = self.has_log;
        *self = Server::open(window.disk, self.chip);
        self.has_log = log && !matches!(what, Edit::Use(_));
        done
    }

    pub fn answer(&mut self, msg: [usize; 3]) -> usize {
        self.handle(msg).unwrap_or_else(|e| {
            if self.fs.is_some() {
                println!("storage: request failed ({e:?})");
            }
            FAILED
        })
    }

    /// The one of the last start gets another name before the first one of this start.
    fn save_log(&mut self) -> Result<(), Error> {
        let Some(fs) = self.fs.as_mut().filter(|_| self.kind == Kind::Disk && has_channel(log::CHANNEL)) else { return Ok(()) };
        // The user may have a file with that name.
        if fs.files().any(|file| LOGS.contains(&file.name.as_str()) && file.folder != LOGS_FOLDER) {
            return Ok(());
        }
        if !self.has_log && fs.files().any(|file| file.name.as_str() == LOGS[0]) {
            match fs.delete(LOGS[1]) {
                Ok(()) | Err(Error::NotFound) => fs.rename(LOGS[0], LOGS[1])?,
                Err(error) => return Err(error),
            }
        }
        let mut from = log::shared().last(log::KEPT);
        let length = log::shared().read(&mut from, &mut buffer()[..log::KEPT]);
        self.has_log = true;
        fs.write(LOGS[0], LOGS_FOLDER, &buffer()[..length])
    }

    /// USB debugging wants a part of a saved log: 0 for this start, 1 for the one before, and where it begins.
    pub fn asked(&mut self, id: u32, what: &str) {
        let mut answer = Answer::to(id);
        let mut words = what.split(' ');
        let good = match (words.next(), number(words.next()), number(words.next())) {
            (Some("log"), Some(which @ 0..=1), Some(at)) => (0..ANSWER / BLOCK).try_for_each(|i| {
                let mut block = [0; BLOCK];
                let fs = self.fs.as_mut().ok_or(Error::NoFilesystem)?;
                let length = fs.read(LOGS[which], at + i * BLOCK, &mut block)?;
                answer.add(&block[..length]);
                Ok::<_, Error>(())
            }),
            _ => Err(Error::NotFound),
        };
        if let Err(error) = good {
            let _ = write!(answer, "{error:?}");
        }
        answer.done(good.is_ok());
    }

    fn handle(&mut self, [op, folder, len]: [usize; 3]) -> Result<usize, Error> {
        if op == LOG {
            return self.save_log().map(|_| 0);
        }
        if op == EDIT {
            let (a, b) = (word(0), word(1));
            let what = match folder {
                0 => Edit::New(Part { first: a, blocks: b }),
                1 => Edit::Delete(a as usize),
                2 => Edit::Erase(a as usize),
                3 => Edit::Use(a as usize),
                4 => Edit::Copy(a as usize),
                5 => Edit::Resize(a as usize, b),
                _ => return Err(Error::NotFound),
            };
            return self.edit(what).map(|_| 0);
        }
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
                answer_words([blocks, cluster, files as u32]);
            }
            PARTS_NOW => {
                let parts = Parts::read(&mut fs.disk().disk, self.chip)?.ok_or(Error::NotFound)?;
                let all = parts.all.iter().flat_map(|part| part.map_or([0; 2], |part| [part.first, part.blocks]));
                answer_words([parts.chip, parts.system].into_iter().chain(all));
            }
            MOVE => fs.move_to(name, folder)?,
            RENAME => fs.rename(name, new.as_str())?,
            DELETE => fs.delete(name)?,
            _ => return Err(Error::NotFound),
        }
        Ok(0)
    }
}
