//! The partition editor on a simulated chip that loses power at every possible write:
//! rustc --edition 2021 --test -O tests/parts.rs -o build/parts-test && build/parts-test
#[path = "../src/emmc.rs"]
#[allow(dead_code)]
mod emmc;
#[path = "../src/fs.rs"]
#[allow(dead_code)]
mod fs;
#[path = "../src/parts.rs"]
mod parts;
#[path = "../src/sdio.rs"]
#[allow(dead_code)]
mod sdio;
use fs::{format, Disk, Error, File, Fs, Part, Table, Window, BLOCK, FILES, SLOTS};
use parts::{edit, repair, Edit, Parts, LEAST};
use std::collections::{BTreeMap, HashMap};

const MB: u32 = 2048;
const SYSTEM: u32 = 65 * MB;
type Contents = BTreeMap<String, (u8, Vec<u8>)>;

/// Blocks that were never written are zeros. `left`: how many writes there are until the power goes.
#[derive(Clone)]
struct Chip { blocks: HashMap<u32, [u8; BLOCK]>, left: usize, written: Vec<(u32, u32)> }

impl Disk for Chip {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error> {
        for (b, n) in buf.chunks_mut(BLOCK).zip(block..) { b.copy_from_slice(self.blocks.get(&n).unwrap_or(&[0; BLOCK])); }
        Ok(())
    }
    fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error> {
        if self.left == 0 { return Err(Error::Io); }
        self.left -= 1;
        self.written.push((block, (data.len() / BLOCK) as u32));
        // The last one is only half done, but a single block is written or not.
        let count = if self.left == 0 && data.len() > BLOCK { data.len() / BLOCK / 2 } else { data.len() / BLOCK };
        for (b, n) in data.chunks(BLOCK).zip(block..).take(count) {
            if b == [0; BLOCK] { self.blocks.remove(&n); } else { self.blocks.insert(n, b.try_into().unwrap()); }
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Error> { Ok(()) }
}

struct Memory { count: u32, order: Vec<u32>, files: Vec<File> }
impl Memory {
    fn new() -> Memory { Memory { count: 0, order: vec![0; SLOTS], files: vec![File::NONE; SLOTS] } }
    fn table(&mut self) -> Table<'_> { Table { count: &mut self.count, order: &mut self.order, files: &mut self.files } }
}

/// As tools/sdimage.py makes it, with 1 GB or less for files.
fn chip(size: u32, files: u32) -> Chip {
    let mut chip = Chip { blocks: HashMap::new(), left: usize::MAX, written: vec![] };
    let mut first = [0; BLOCK];
    first[400..408].copy_from_slice(b"L5OSdisk");
    first[440..444].copy_from_slice(&0x5e1405u32.to_le_bytes());
    for (at, value) in [(408, 9000), (412, 3_000_000), (446 + 8, 4 * MB), (446 + 12, 61 * MB), (462 + 8, SYSTEM), (462 + 12, files)] {
        first[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
    }
    (first[446 + 4], first[462 + 4]) = (0x0e, 0x7f);
    first[510..].copy_from_slice(&[0x55, 0xaa]);
    chip.write(0, &first).unwrap();
    chip.write(9000, &[7; 100 * BLOCK]).unwrap();
    assert!(size > SYSTEM + files);
    format(&mut Window { disk: &mut chip, part: Part { first: SYSTEM, blocks: files } }, files, FILES).unwrap();
    chip
}

fn put(chip: &mut Chip, part: Part, files: &Contents) {
    let mut memory = Memory::new();
    let mut fs = Fs::mount(Window { disk: chip, part }, memory.table()).unwrap();
    for (name, (folder, data)) in files { fs.write(name, *folder, data).unwrap(); }
}

fn contents(chip: &mut Chip, part: Part) -> Contents {
    let mut memory = Memory::new();
    let mut fs = Fs::mount(Window { disk: chip, part }, memory.table()).expect("a good filesystem");
    let list: Vec<File> = fs.files().copied().collect();
    list.iter().map(|file| {
        let mut data = vec![0; file.size as usize];
        assert_eq!(fs.read(file.name.as_str(), 0, &mut data), Ok(data.len()));
        (file.name.as_str().to_string(), (file.folder, data))
    }).collect()
}

fn some_files() -> Contents {
    let data = |n: usize, seed: usize| (0..n).map(|i| (i * 7 + i / 300 + seed) as u8).collect();
    [("Settings", 4, 180), ("a drawing", 1, 363_600), ("empty", 0, 0), ("one block", 2, 512), ("Zebra", 3, 70_001), ("tea", 0, 5000)]
        .iter().enumerate().map(|(i, (name, folder, size))| (name.to_string(), (*folder, data(*size, i)))).collect()
}

fn run(chip: &mut Chip, size: u32, what: Edit) -> Result<(), Error> {
    edit(chip, size, &mut Memory::new().table(), what)
}

fn system_is_safe(chip: &mut Chip, before: &Chip, size: u32) {
    // Only the first block may change before the files, and in it only the table.
    for n in 1..SYSTEM { assert!(chip.blocks.get(&n) == before.blocks.get(&n), "block {n}"); }
    assert!(chip.blocks[&0][..462] == before.blocks[&0][..462] && chip.blocks[&0][510..] == [0x55, 0xaa]);
    assert!(chip.written.iter().all(|&(at, count)| at == 0 && count == 1 || at >= SYSTEM && at + count <= size));
}

#[test]
fn larger_and_smaller_with_all_files() {
    let (size, files) = (29_820 * MB, some_files());
    let mut c = chip(size, 1024 * MB);
    put(&mut c, Part { first: SYSTEM, blocks: 1024 * MB }, &files);
    let before = c.clone(); c.written.clear();
    for new in [size - SYSTEM, 1024 * MB, 100 * MB, 8192 * MB, LEAST, 2048 * MB] {
        run(&mut c, size, Edit::Resize(0, new)).unwrap();
        let part = Parts::read(&mut c, size).unwrap().unwrap().all[0].unwrap();
        assert_eq!(part, Part { first: SYSTEM, blocks: new });
        assert!(contents(&mut c, part) == files, "{new}");
        system_is_safe(&mut c, &before, size);
    }
    for bad in [0, LEAST - MB, size - SYSTEM + MB, u32::MAX] { assert_eq!(run(&mut c, size, Edit::Resize(0, bad)), Err(Error::NoSpace)); }
}

#[test]
fn nothing_is_lost_without_power() {
    let (size, files) = (600 * MB, some_files());
    let small = Part { first: SYSTEM, blocks: 100 * MB };
    let mut start = chip(size, 100 * MB);
    put(&mut start, small, &files);
    run(&mut start, size, Edit::New(Part { first: 400 * MB, blocks: 80 * MB })).unwrap();
    for what in [Edit::Resize(0, 300 * MB), Edit::Resize(0, 70 * MB), Edit::Copy(1), Edit::Delete(1), Edit::Erase(1), Edit::New(Part { first: 480 * MB, blocks: LEAST })] {
        let mut whole = start.clone(); whole.written.clear();
        run(&mut whole, size, what).unwrap();
        let writes = whole.written.len();
        // Every write near a change of the table, and samples of the many others.
        let tables: Vec<usize> = whole.written.iter().enumerate().filter(|(_, (at, _))| *at == 0).map(|(i, _)| i).collect();
        let near = |n: usize| tables.iter().any(|&t| n.abs_diff(t) < 6) || n < 4 || writes - n < 12;
        let mut stopped = 0;
        for left in (0..writes).filter(|&n| near(n) || n % 97 == 0) {
            let mut c = start.clone(); (c.left, c.written) = (left, vec![]);
            assert_eq!(run(&mut c, size, what).is_ok(), false, "{what:?} {left}");
            c.left = usize::MAX;
            system_is_safe(&mut c, &start, size);
            let part = Parts::read(&mut c, size).unwrap().expect("our disk").all[0].unwrap();
            assert!(contents(&mut c, part) == files, "{what:?} without power after {left} of {writes}");
            stopped += 1;
            // And then it can be done again.
            if left % 5 == 0 && matches!(what, Edit::Resize(..) | Edit::Copy(_)) {
                run(&mut c, size, what).unwrap();
                let part = Parts::read(&mut c, size).unwrap().unwrap().all[0].unwrap();
                assert!(contents(&mut c, part) == files);
                if let Edit::Resize(_, blocks) = what { assert_eq!(part, Part { first: SYSTEM, blocks }); }
            }
        }
        println!("{what:?}: {writes} writes, {stopped} times without power");
    }
}

#[test]
fn spare_parts() {
    let (size, files) = (2000 * MB, some_files());
    let mut c = chip(size, 100 * MB);
    put(&mut c, Part { first: SYSTEM, blocks: 100 * MB }, &files);
    let before = c.clone(); c.written.clear();
    let get = |c: &mut Chip| Parts::read(c, size).unwrap().unwrap();
    let free: Vec<Part> = get(&mut c).free().collect();
    assert_eq!(free, [Part { first: 165 * MB, blocks: 1835 * MB }]);
    run(&mut c, size, Edit::New(Part { first: 165 * MB, blocks: 200 * MB })).unwrap();
    run(&mut c, size, Edit::New(Part { first: 1000 * MB, blocks: 300 * MB })).unwrap();
    assert_eq!(run(&mut c, size, Edit::New(Part { first: 1500 * MB, blocks: 100 * MB })), Err(Error::NoSpace), "three are the most");
    assert_eq!(get(&mut c).free().collect::<Vec<_>>(), [Part { first: 365 * MB, blocks: 635 * MB }, Part { first: 1300 * MB, blocks: 700 * MB }]);
    // The files have no room now. The one behind them has, on its right side.
    assert_eq!(run(&mut c, size, Edit::Resize(0, 101 * MB)), Err(Error::NoSpace));
    assert_eq!(get(&mut c).room(1), Some(Part { first: 165 * MB, blocks: 835 * MB }));
    // A copy, then other files on each side.
    run(&mut c, size, Edit::Copy(1)).unwrap();
    let spare = get(&mut c).all[1].unwrap();
    assert!(contents(&mut c, spare) == files);
    let more: Contents = [("new".to_string(), (0, b"only here".to_vec()))].into();
    put(&mut c, Part { first: SYSTEM, blocks: 100 * MB }, &more);
    assert!(contents(&mut c, spare) == files);
    run(&mut c, size, Edit::Use(1)).unwrap();
    assert_eq!(get(&mut c).all[..2], [Some(spare), Some(Part { first: SYSTEM, blocks: 100 * MB })]);
    // Files in the middle of the chip can grow too, and the boot loader still finds the system.
    run(&mut c, size, Edit::Resize(0, 800 * MB)).unwrap();
    let part = get(&mut c).all[0].unwrap();
    assert!(part == Part { first: 165 * MB, blocks: 800 * MB } && contents(&mut c, part) == files);
    run(&mut c, size, Edit::Use(1)).unwrap();
    let part = get(&mut c).all[0].unwrap();
    assert_eq!(contents(&mut c, part).len(), files.len() + 1);
    run(&mut c, size, Edit::Erase(0)).unwrap();
    assert!(contents(&mut c, part).is_empty());
    run(&mut c, size, Edit::Delete(1)).unwrap();
    run(&mut c, size, Edit::Delete(2)).unwrap();
    for bad in [Edit::Delete(0), Edit::Delete(1), Edit::Delete(3), Edit::Use(0), Edit::Use(2), Edit::Copy(0), Edit::Erase(1), Edit::Erase(9)] {
        assert_eq!(run(&mut c, size, bad), Err(Error::NotFound), "{bad:?}");
    }
    for bad in [(SYSTEM - MB, 200 * MB), (0, 100 * MB), (SYSTEM, 100 * MB), (165 * MB, LEAST - 1), (165 * MB + 1, LEAST), (1900 * MB, 101 * MB), (u32::MAX - 5, 100 * MB)] {
        assert_eq!(run(&mut c, size, Edit::New(Part { first: bad.0, blocks: bad.1 })), Err(Error::NoSpace), "{bad:?}");
    }
    system_is_safe(&mut c, &before, size);
}

#[test]
fn passwords_do_not_stay_behind() {
    let size = 600 * MB;
    let secret = b"a very secret password";
    let mut c = chip(size, 100 * MB);
    let files: Contents = [("Settings".to_string(), (4, secret.to_vec()))].into();
    put(&mut c, Part { first: SYSTEM, blocks: 100 * MB }, &files);
    let found = |c: &Chip| c.blocks.values().filter(|b| b.windows(secret.len()).any(|w| w == secret)).count();
    run(&mut c, size, Edit::Resize(0, 300 * MB)).unwrap();
    assert_eq!(found(&c), 1);
    run(&mut c, size, Edit::New(Part { first: 400 * MB, blocks: LEAST })).unwrap();
    run(&mut c, size, Edit::Copy(1)).unwrap();
    assert_eq!(found(&c), 2);
    run(&mut c, size, Edit::Delete(1)).unwrap();
    assert_eq!(found(&c), 1);
    run(&mut c, size, Edit::Erase(0)).unwrap();
    assert_eq!(found(&c), 0);
}

#[test]
fn full_ones_are_refused_and_stay() {
    let size = 65 * MB + 120 * MB;
    let mut c = chip(size, 100 * MB);
    let part = Part { first: SYSTEM, blocks: 100 * MB };
    let files: Contents = (0..70).map(|i| (format!("file {i}"), (0, vec![i as u8; 1 << 20]))).collect();
    put(&mut c, part, &files);
    let before = c.blocks.clone();
    for blocks in [70 * MB, 110 * MB, 120 * MB] { assert_eq!(run(&mut c, size, Edit::Resize(0, blocks)), Err(Error::NoSpace)); }
    assert!(c.blocks == before);
}

#[test]
fn other_disks_are_left_alone() {
    let size = 600 * MB;
    let good = chip(size, 100 * MB);
    let mut spoiled = Vec::new();
    for (at, byte) in [(400, b'x'), (462 + 4, 0x83), (478 + 4, 0x83), (510, 0)] { let mut c = good.clone(); c.blocks.get_mut(&0).unwrap()[at] = byte; spoiled.push(c); }
    // A spare one that reaches into the files.
    let mut c = good.clone(); let b = c.blocks.get_mut(&0).unwrap(); b[478 + 4] = 7;
    b[478 + 8..478 + 12].copy_from_slice(&(164 * MB).to_le_bytes()); b[478 + 12..478 + 16].copy_from_slice(&(100 * MB).to_le_bytes()); spoiled.push(c);
    for mut c in spoiled {
        c.written.clear();
        for what in [Edit::Erase(0), Edit::Resize(0, 200 * MB), Edit::New(Part { first: 300 * MB, blocks: 100 * MB })] { assert!(run(&mut c, size, what).is_err()); }
        assert_eq!(repair(&mut c, size), Ok(None));
        assert!(c.written.is_empty());
    }
}

#[test]
fn installing_again_keeps_large_ones() {
    let (size, files) = (3000 * MB, some_files());
    let mut c = chip(size, 1024 * MB);
    put(&mut c, Part { first: SYSTEM, blocks: 1024 * MB }, &files);
    let table = c.blocks[&0];
    c.written.clear();
    repair(&mut c, size).unwrap();
    assert!(c.written.is_empty(), "nothing to do");
    run(&mut c, size, Edit::Resize(0, 2900 * MB)).unwrap();
    c.write(0, &table).unwrap(); // flash.sh
    let part = repair(&mut c, size).unwrap().unwrap().all[0].unwrap();
    assert_eq!(part, Part { first: SYSTEM, blocks: 2900 * MB });
    assert!(contents(&mut c, part) == files && Parts::read(&mut c, size).unwrap().unwrap().all[0] == Some(part));
    // A smaller one stays smaller than its part, which is no problem.
    run(&mut c, size, Edit::Resize(0, 200 * MB)).unwrap();
    c.write(0, &table).unwrap();
    let part = repair(&mut c, size).unwrap().unwrap().all[0].unwrap();
    assert!(part.blocks == 1024 * MB && contents(&mut c, part) == files);
}
