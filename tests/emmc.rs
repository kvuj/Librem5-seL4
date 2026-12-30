//! The eMMC driver on a strict simulated chip, and which disks count as ours:
//! rustc --edition 2021 --test -O tests/emmc.rs -o build/emmc-test && build/emmc-test
#[path = "../src/emmc.rs"]
#[allow(dead_code)]
mod emmc;
#[path = "../src/sdio.rs"]
#[allow(dead_code)]
mod sdio;
use emmc::{crc32, free_place, layout, replace, Emmc, Layout, BLOCK};
use sdio::{Data, Error, Host, Reply};
use std::{cell::RefCell, process::Command, rc::Rc};

const BLOCKS: u32 = 4096;

#[derive(Default)]
struct Chip {
    disk: Vec<u8>,
    state: u32, // as in the status: 0 idle, 1 ready, 2 ident, 3 standby, 4 transfer, 7 programming
    asked: u32,
    wide: bool,
    fast: bool,
    count: u32,
    busy: u32,
    calls: u32,
    fail_at: u32,
    fail_with: Option<Result<u32, Error>>,
    small: bool,
    never_ready: bool,
    loses: Option<usize>, // this word of each block written does not reach the controller's buffer
    buffer: Vec<u8>,
}

#[derive(Clone)]
struct Sim(Rc<RefCell<Chip>>);

impl Chip {
    /// A planned fault, instead of doing what was asked.
    fn fault(&mut self) -> Option<Result<u32, Error>> {
        self.calls += 1;
        if self.calls == self.fail_at { self.fail_with } else { None }
    }
    /// As on the phone after suspends: where a word is lost, the buffer still has the one of the block before.
    fn receive(&mut self, at: usize, data: &[u8]) {
        self.buffer.resize(BLOCK, 0);
        for (i, block) in data.chunks(BLOCK).enumerate() {
            for (n, word) in block.chunks(4).enumerate().filter(|(n, _)| self.loses != Some(*n)) {
                self.buffer[n * 4..][..4].copy_from_slice(word);
            }
            self.disk[at + i * BLOCK..][..BLOCK].copy_from_slice(&self.buffer);
        }
    }
    fn status(&self) -> u32 {
        self.state << 9 | ((self.state == 4) as u32) << 8
    }
}

impl Host for Sim {
    fn command(&mut self, index: u32, arg: u32, reply: Reply) -> Result<u32, Error> {
        let mut c = self.0.borrow_mut();
        if let Some(fault) = c.fault() { return fault; }
        let status = c.status();
        match (index, reply) {
            (0, Reply::None) => { let disk = std::mem::take(&mut c.disk); *c = Chip { disk, calls: c.calls, fail_at: c.fail_at, fail_with: c.fail_with, small: c.small, never_ready: c.never_ready, loses: c.loses, buffer: std::mem::take(&mut c.buffer), ..Chip::default() }; Ok(0) }
            (1, Reply::Unchecked) => {
                assert!(c.state == 0 && arg == 0x40ff_8080);
                c.asked += 1;
                if c.asked < 4 || c.never_ready { return Ok(0x00ff_8080); }
                c.state = 1;
                Ok(if c.small { 0x80ff_8080 } else { 0xc0ff_8080 })
            }
            (2, Reply::Long) => { assert_eq!(c.state, 1); c.state = 2; Ok(0) }
            (3, Reply::Checked) => { assert!(c.state == 2 && arg == 1 << 16); c.state = 3; Ok(status) }
            (7, Reply::Busy) => { assert!(c.state == 3 && arg == 1 << 16); c.state = 4; Ok(status) }
            (6, Reply::Busy) => { assert!(c.state == 4 && arg == 0x03b7_0100); c.wide = true; c.state = 7; c.busy = 2; Ok(status) }
            (13, Reply::Checked) => {
                assert_eq!(arg, 1 << 16);
                if c.state == 7 { if c.busy == 0 { c.state = 4 } else { c.busy -= 1 } }
                Ok(c.status())
            }
            (23, Reply::Checked) => { assert!(c.state == 4 && arg > 0 && arg < 65536); c.count = arg; Ok(status) }
            other => panic!("not expected: {other:?}"),
        }
    }
    fn data(&mut self, index: u32, arg: u32, block: usize, data: Data) -> Result<u32, Error> {
        let mut c = self.0.borrow_mut();
        if let Some(fault) = c.fault() {
            // The power is gone in the middle: one block is written or not, of several only some.
            if let (25, Data::Write(buf)) = (index, data) {
                let half = buf.len() / BLOCK / 2 * BLOCK;
                c.disk[arg as usize * BLOCK..][..half].copy_from_slice(&buf[..half]);
            }
            return fault;
        }
        assert!(c.state == 4 && c.wide && c.fast && block == BLOCK, "data in state {}", c.state);
        let status = c.status();
        let at = arg as usize * BLOCK;
        match (index, data) {
            (8, Data::Read(buf)) => { buf.fill(0); buf[212..216].copy_from_slice(&((c.disk.len() / BLOCK) as u32).to_le_bytes()); }
            (18, Data::Read(buf)) => { assert_eq!(c.count as usize * BLOCK, buf.len()); buf.copy_from_slice(&c.disk[at..at + buf.len()]); c.count = 0; }
            (25, Data::Write(buf)) => { assert_eq!(c.count as usize * BLOCK, buf.len()); c.receive(at, buf); c.count = 0; c.state = 7; c.busy = 3; }
            _ => panic!("not expected: data command {index}"),
        }
        Ok(status)
    }
    fn fast(&mut self) { let mut c = self.0.borrow_mut(); assert!(c.wide && c.state == 4); c.fast = true; }
    fn wait_ms(&mut self, _: u32) {}
}

fn chip() -> Sim {
    let disk = (0..BLOCKS as usize * BLOCK).map(|i| (i * 7 + i / 512) as u8).collect();
    Sim(Rc::new(RefCell::new(Chip { disk, ..Chip::default() })))
}

#[test]
fn reads_and_writes_the_right_blocks() {
    let sim = chip();
    let mut want = sim.0.borrow().disk.clone();
    let mut emmc = Emmc::start(sim.clone()).unwrap();
    assert_eq!(emmc.blocks, BLOCKS);
    for (n, (block, count)) in [(0, 1), (5, 127), (300, 128), (1000, 129), (2000, 700), (4095, 1), (3396, 700)].into_iter().enumerate() {
        let range = block * BLOCK..(block + count) * BLOCK;
        let mut buf = vec![0; count * BLOCK];
        emmc.read(block as u32, &mut buf).unwrap();
        assert!(buf == want[range.clone()]);
        buf.iter_mut().enumerate().for_each(|(i, b)| *b = (i / 3 + n) as u8);
        emmc.write(block as u32, &buf).unwrap();
        want[range].copy_from_slice(&buf);
        assert!(sim.0.borrow().disk == want);
    }
}

#[test]
fn nothing_beyond_the_end() {
    let sim = chip();
    let before = sim.0.borrow().disk.clone();
    let mut emmc = Emmc::start(sim.clone()).unwrap();
    for (block, length) in [(BLOCKS, 512), (BLOCKS - 1, 1024), (u32::MAX, 512), (0, 100)] {
        assert_eq!(emmc.write(block, &vec![1; length]), Err(Error::Refused));
        assert_eq!(emmc.read(block, &mut vec![1; length]), Err(Error::Refused));
    }
    assert!(sim.0.borrow().disk == before);
}

#[test]
fn a_fault_at_any_moment_is_reported() {
    let work = |sim: &Sim| -> Result<Vec<u8>, Error> {
        let mut emmc = Emmc::start(sim.clone())?;
        emmc.write(10, &[9; 300 * BLOCK])?;
        let mut buf = vec![0; 300 * BLOCK];
        emmc.read(10, &mut buf)?;
        Ok(buf)
    };
    let sim = chip();
    work(&sim).unwrap();
    let calls = sim.0.borrow().calls;
    for fail_at in 1..=calls {
        for fault in [Err(Error::NoAnswer), Err(Error::Damaged), Ok(1 << 31), Ok(1 << 19 | 1 << 15)] {
            let sim = chip();
            { let mut c = sim.0.borrow_mut(); c.fail_at = fail_at; c.fail_with = Some(fault); }
            // CMD0 and CMD2 have no status, and CMD1 answers in its own way.
            if fault.is_ok() && fail_at <= 6 { continue; }
            assert!(work(&sim).is_err(), "call {fail_at} of {calls}: {fault:?} was not noticed");
        }
    }
}

#[test]
fn a_lost_word_is_noticed() {
    for count in [1, 31, 33, 128, 129, 300] {
        for word in [0, 63, 127] {
            let sim = chip();
            let mut emmc = Emmc::start(sim.clone()).unwrap();
            sim.0.borrow_mut().loses = Some(word);
            let data: Vec<u8> = (0..count * BLOCK).map(|i| (i / 4 % 251) as u8 + 1).collect();
            assert_eq!(emmc.write(10, &data), Err(Error::Damaged), "{count} blocks without word {word}");
            sim.0.borrow_mut().loses = None;
            assert_eq!(emmc.write(10, &data), Ok(()));
        }
    }
}

#[test]
fn an_update_with_lost_words_is_not_used() {
    let (system, sum) = filled(150_000, 1);
    let (sim, old) = installed(300_000);
    sim.0.borrow_mut().loses = Some(77);
    let mut emmc = Emmc::start(sim.clone()).unwrap();
    assert!(replace(&mut emmc, &system, 150_000, sum).is_err());
    assert!(started(&sim).1 == old);
}

#[test]
fn unsuitable_chips_are_refused() {
    let sim = chip();
    sim.0.borrow_mut().small = true;
    assert_eq!(Emmc::start(sim).err(), Some(Error::Unknown));
    let sim = chip();
    sim.0.borrow_mut().never_ready = true;
    assert_eq!(Emmc::start(sim).err(), Some(Error::NotReady));
}

#[test]
fn only_our_own_disks_are_ours() {
    const LARGE: u32 = 61_071_360; // the phone's 32 GB
    let dir = std::env::temp_dir().join(format!("l5os-emmc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("system"), vec![7; 3_000_001]).unwrap();
    let run = Command::new("python3").arg("tools/sdimage.py").args([dir.join("image"), dir.join("system")]).arg("boot.cmd").status();
    assert!(run.unwrap().success());
    let image = std::fs::read(dir.join("image")).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let first: [u8; BLOCK] = image[..BLOCK].try_into().unwrap();
    let found = layout(&first, LARGE).expect("our own image");
    let Layout { system: (block, size, _), files, end } = found;
    assert_eq!(end, files.0);
    assert_eq!((size, files), (3_000_001, (65 * 2048, 1024 * 2048)));
    let at = block as usize * BLOCK;
    assert!(image[at..at + size as usize] == vec![7; 3_000_001]);
    assert_eq!(image.len(), files.0 as usize * BLOCK, "the files start where the image ends");

    assert_eq!(layout(&first, files.0 + files.1 - 1), None, "a chip that is too small");
    assert!(layout(&first, files.0 + files.1).is_some());
    for other in [[0; BLOCK], [0xff; BLOCK]] { assert_eq!(layout(&other, LARGE), None); }
    // One wrong bit in any mark means: not ours.
    for at in (400..408).chain(440..444).chain([466, 510, 511]) {
        for bit in 0..8 {
            let mut bad = first;
            bad[at] ^= 1 << bit;
            assert_eq!(layout(&bad, LARGE), None, "byte {at}");
        }
    }
    // Files over the system, or of no size, or reaching around the end of the numbers.
    for (start, count) in [(3000u32, 2_097_152u32), (0, 100), (133_120, 0), (u32::MAX, u32::MAX)] {
        let mut bad = first;
        bad[470..474].copy_from_slice(&start.to_le_bytes());
        bad[474..478].copy_from_slice(&count.to_le_bytes());
        assert_eq!(layout(&bad, LARGE), None, "files at {start}, {count}");
    }
}

/// A disk as from tools/sdimage.py with 100 blocks of files, and the system that is on it.
fn installed(size: usize) -> (Sim, Vec<u8>) {
    let system: Vec<u8> = (0..size).map(|i| (i / 5) as u8).collect();
    let mut disk = vec![0xee; (65 * 2048 + 100) * BLOCK];
    let first = &mut disk[..BLOCK];
    first.fill(0);
    first[400..408].copy_from_slice(b"L5OSdisk");
    for (at, word) in [(408, 9000), (412, size as u32), (416, crc32(0, &system)), (440, 0x5e_1405), (454, 8192), (458, 65 * 2048 - 8192), (470, 65 * 2048), (474, 100)] { first[at..at + 4].copy_from_slice(&u32::to_le_bytes(word)); }
    (first[466], first[510], first[511]) = (0x7f, 0x55, 0xaa);
    disk[9000 * BLOCK..][..size].copy_from_slice(&system);
    (Sim(Rc::new(RefCell::new(Chip { disk, ..Chip::default() }))), system)
}

/// What the boot loader would start.
fn started(sim: &Sim) -> (u32, Vec<u8>) {
    let disk = &sim.0.borrow().disk;
    let (block, size, sum) = layout(disk[..BLOCK].try_into().unwrap(), (disk.len() / BLOCK) as u32).expect("no system").system;
    let system = disk[block as usize * BLOCK..][..size as usize].to_vec();
    assert_eq!(crc32(0, &system), sum, "the system is damaged");
    (block, system)
}

fn filled(size: usize, seed: usize) -> (Vec<u8>, u32) {
    let mut system: Vec<u8> = (0..size).map(|i| (i * 3 + i / 700 + seed) as u8).collect();
    let sum = crc32(0, &system);
    system.resize(size.next_multiple_of(BLOCK), 0);
    (system, sum)
}

#[test]
fn a_new_system_takes_the_place_that_is_free() {
    assert_eq!(crc32(0, b"123456789"), 0xcbf4_3926); // the usual example
    assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xcbf4_3926);
    let (sim, old) = installed(300_000);
    let mut places = vec![];
    for round in 0..5 {
        let size = 200_001 + round * 50_000;
        let (system, sum) = filled(size, round);
        let mut emmc = Emmc::start(sim.clone()).unwrap();
        replace(&mut emmc, &system, size as u32, sum).unwrap();
        let (place, now) = started(&sim);
        assert!(now == system[..size]);
        places.push(place);
    }
    assert_eq!(places, [33 * 2048, 49 * 2048, 33 * 2048, 49 * 2048, 33 * 2048]);
    let disk = &sim.0.borrow().disk;
    assert!(disk[9000 * BLOCK..][..old.len()] == old, "the first system stays");
    assert!(disk[65 * 2048 * BLOCK..].iter().all(|byte| *byte == 0xee), "the files stay");
    assert!(disk[BLOCK..9000 * BLOCK].iter().all(|byte| *byte == 0xee));
}

#[test]
fn an_update_may_stop_at_any_moment() {
    let (system, sum) = filled(150_000, 1);
    let work = |sim: &Sim| Emmc::start(sim.clone()).map_err(|_| "").and_then(|mut emmc| replace(&mut emmc, &system, 150_000, sum));
    let (sim, _) = installed(300_000);
    work(&sim).unwrap();
    let calls = sim.0.borrow().calls;
    let (mut old_ones, mut new_ones) = (0, 0);
    for fail_at in 1..=calls {
        let (sim, old) = installed(300_000);
        { let mut c = sim.0.borrow_mut(); c.fail_at = fail_at; c.fail_with = Some(Err(Error::NoAnswer)); }
        assert!(work(&sim).is_err());
        let (_, now) = started(&sim);
        if now == old { old_ones += 1 } else { assert!(now == system[..150_000]); new_ones += 1 }
        // The next try works.
        work(&sim).unwrap();
        assert!(started(&sim).1 == system[..150_000]);
    }
    assert!(old_ones > 20 && new_ones < 10, "{old_ones} {new_ones}"); // only while the chip finishes the last block, and it is read back
}

#[test]
fn a_bad_update_changes_nothing() {
    let (sim, _) = installed(300_000);
    let before = sim.0.borrow().disk.clone();
    let mut emmc = Emmc::start(sim.clone()).unwrap();
    let (system, sum) = filled(100_000, 0);
    let mut bad = system.clone();
    bad[50_000] ^= 1;
    for (system, size, sum) in [(&bad[..], 100_000, sum), (&system, 100_000, !sum), (&system, 99_999, sum), (&system[..512], 100_000, sum), (&[], 0, 0)] {
        assert!(replace(&mut emmc, system, size, sum).is_err());
    }
    let (large, sum) = filled(16 * 1024 * 1024 + 1, 0);
    assert_eq!(replace(&mut emmc, &large, large.len() as u32 - 511, sum), Err("it is too large"));
    assert!(sim.0.borrow().disk == before);
    sim.0.borrow_mut().disk[405] = 0; // a disk of somebody else
    let before = sim.0.borrow().disk.clone();
    let (system, sum) = filled(100_000, 0);
    assert_eq!(replace(&mut emmc, &system, 100_000, sum), Err("the storage has no system of ours"));
    assert!(sim.0.borrow().disk == before);
}

#[test]
fn places_never_overlap() {
    for start in [1, 9000, 60_000, 67_583, 67_584, 90_000, 100_352, 120_000] {
        for size in [512u32, 3_000_000, 16 << 20, 30 << 20] {
            let now = Layout { system: (start, size, 0), files: (200_000, 100), end: 133_120 };
            for new in [1, 5_000_000, 16 << 20] {
                let Some(place) = free_place(&now, new) else { continue };
                let (end, now_end) = (place as u64 * 512 + new as u64, start as u64 * 512 + size as u64);
                assert!(end <= 133_120 * 512 && (end <= start as u64 * 512 || place as u64 * 512 >= now_end));
            }
            // Across both places nothing is free. No image of ours is like that.
            assert!(size > 16 << 20 || start == 90_000 || free_place(&now, 5_000_000).is_some());
        }
    }
    assert_eq!(free_place(&Layout { system: (1, 1, 0), files: (3000, 100), end: 3000 }, 100), None);
}
