//! Filesystem tests on this computer: rustc --test -O tests/fs.rs -o build/fs-test
//! A simulated disk loses power at every possible moment. Like real flash, it
//! may keep any subset of the blocks written since the last flush.
#[allow(dead_code)]
#[path = "../src/fs.rs"]
mod fs;

use fs::{format, Disk, Error, File, Fs, Table, BLOCK, SLOTS};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn data(&mut self, max: usize) -> Vec<u8> {
        let len = [0, 1, 511, 512, 513, max][self.below(6)].min(self.below(max + 1).max(513));
        (0..len).map(|_| self.below(256) as u8).collect()
    }
}

/// `safe` survives power loss, `now` is what reads return.
struct Ram { safe: Vec<u8>, now: Vec<u8>, pending: Vec<usize>, left: usize }

#[derive(Clone)]
struct RamDisk(Rc<RefCell<Ram>>);

impl RamDisk {
    fn new(image: Vec<u8>) -> Self {
        RamDisk(Rc::new(RefCell::new(Ram { safe: image.clone(), now: image, pending: vec![], left: usize::MAX })))
    }
    fn image(&self) -> Vec<u8> {
        self.0.borrow().now.clone()
    }
    fn after_power_loss(&self, rng: &mut Rng) -> Vec<u8> {
        let r = self.0.borrow();
        let mut image = r.safe.clone();
        for &b in r.pending.iter().filter(|_| rng.below(2) == 0) {
            image[b * BLOCK..][..BLOCK].copy_from_slice(&r.now[b * BLOCK..][..BLOCK]);
        }
        image
    }
}

impl Disk for RamDisk {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error> {
        assert!(buf.len() % BLOCK == 0 && !buf.is_empty());
        let at = block as usize * BLOCK;
        buf.copy_from_slice(self.0.borrow().now.get(at..at + buf.len()).ok_or(Error::Io)?);
        Ok(())
    }
    fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error> {
        assert!(data.len() % BLOCK == 0 && !data.is_empty());
        let mut r = self.0.borrow_mut();
        for (i, chunk) in data.chunks(BLOCK).enumerate() {
            if r.left == 0 {
                return Err(Error::Io);
            }
            r.left -= 1;
            let b = block as usize + i;
            r.now.get_mut(b * BLOCK..(b + 1) * BLOCK).ok_or(Error::Io)?.copy_from_slice(chunk);
            r.pending.push(b);
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Error> {
        let mut r = self.0.borrow_mut();
        if r.left == 0 {
            return Err(Error::Io);
        }
        let Ram { safe, now, pending, .. } = &mut *r;
        for at in pending.drain(..).map(|b| b * BLOCK) {
            safe[at..at + BLOCK].copy_from_slice(&now[at..at + BLOCK]);
        }
        Ok(())
    }
}

type Model = BTreeMap<String, (u8, Vec<u8>)>; // folder and contents

fn mount(disk: &RamDisk) -> Result<Fs<'static, RamDisk>, Error> {
    // Small tables, and only as long as a test runs.
    let slots = if disk.0.borrow().now.len() > 16 << 20 { SLOTS } else { 2048 };
    let table = Table { count: Box::leak(Box::new(9)), order: vec![7; slots].leak(), files: vec![File::NONE; slots].leak() };
    Fs::mount(disk.clone(), table)
}

/// Read all files with the rules of Microsoft's exFAT specification, written
/// separately from src/fs.rs. `leaks`: clusters may be marked that nothing uses.
fn view(img: &[u8], leaks: bool) -> Model {
    let u16_ = |at: usize| u16::from_le_bytes(img[at..at + 2].try_into().unwrap());
    let u = |at: usize| u32::from_le_bytes(img[at..at + 4].try_into().unwrap()) as usize;
    let u64_ = |at: usize| u64::from_le_bytes(img[at..at + 8].try_into().unwrap()) as usize;
    assert_eq!(&img[..11], b"\xeb\x76\x90EXFAT   ");
    assert!(img[11..64].iter().all(|&b| b == 0) && img[510..512] == [0x55, 0xaa]);
    assert_eq!((u64_(72) * 512, u16_(104), img[108], img[110]), (img.len(), 0x100, 9, 1));
    let sum = |bytes: &mut dyn Iterator<Item = u8>| bytes.fold(0u32, |s, b| (s << 31 | s >> 1).wrapping_add(b as u32));
    for copy in [&img[..12 * 512], &img[12 * 512..24 * 512]] {
        let skip = [106, 107, 112];
        let want = sum(&mut (0..11 * 512).filter(|i| !skip.contains(i)).map(|i| copy[i]));
        assert!(copy[11 * 512..].chunks(4).all(|w| w == want.to_le_bytes()), "sum of the boot region");
        assert!((1..9).all(|i| copy[i * 512 + 508..(i + 1) * 512] == [0, 0, 0x55, 0xaa]));
    }
    let (fat, fat_length, heap, count, size) = (u(80), u(84), u(88), u(92), 512usize << img[109]);
    assert!(fat >= 24 && fat + fat_length <= heap && fat_length * 128 >= count + 2);
    assert_eq!(count, (img.len() - heap * 512) / size);
    let at = |cluster: usize| { assert!((2..count + 2).contains(&cluster)); heap * 512 + (cluster - 2) * size };
    let chain = |first: usize| std::iter::successors(Some(first), |&c| Some(u(fat * 512 + c * 4)).filter(|&n| n != 0xffff_ffff));
    assert_eq!((u(fat * 512), u(fat * 512 + 4)), (0xffff_fff8, 0xffff_ffff));

    let mut used = vec![false; count];
    let mut take = |c: usize| assert!(!std::mem::replace(&mut used[c - 2], true), "cluster {c} is used twice");
    let entries: Vec<usize> = chain(u(96)).inspect(|&c| take(c)).flat_map(|c| (at(c)..at(c) + size).step_by(32)).collect();
    assert!(entries.iter().skip_while(|&&e| img[e] != 0).all(|&e| img[e] == 0), "something behind the end");
    let (mut files, mut bitmap, mut capitals, mut i) = (Model::new(), None, None, 0);
    while i < entries.len() && img[entries[i]] != 0 {
        let e = entries[i];
        i += 1;
        match img[e] {
            0..=0x7f => {}
            0x83 => assert!(img[e + 1] <= 11),
            kind @ (0x81 | 0x82) => {
                let (first, length) = (u(e + 20), u64_(e + 24));
                let clusters: Vec<_> = chain(first).inspect(|&c| take(c)).collect();
                assert_eq!(clusters.len(), length.div_ceil(size));
                let bytes: Vec<u8> = clusters.iter().flat_map(|&c| &img[at(c)..at(c) + size]).copied().take(length).collect();
                if kind == 0x81 {
                    assert_eq!(length, count.div_ceil(8));
                    bitmap = Some(bytes);
                } else {
                    assert_eq!(sum(&mut bytes.iter().copied()) as usize, u(e + 4));
                    let (mut table, mut words) = (vec![], bytes.chunks(2).map(|w| w[0] as u16 | (w[1] as u16) << 8));
                    while let Some(w) = words.next() {
                        if w == 0xffff { (0..words.next().unwrap()).for_each(|_| table.push(table.len() as u16)) } else { table.push(w) }
                    }
                    assert_eq!(table.len(), 65536);
                    capitals = Some(table);
                }
            }
            0x85 => {
                let more = img[e + 1] as usize;
                let set: Vec<u8> = entries[i - 1..=i - 1 + more].iter().flat_map(|&e| &img[e..e + 32]).copied().collect();
                i += more;
                let want = set.iter().enumerate().filter(|(n, _)| *n != 2 && *n != 3).fold(0u16, |s, (_, &b)| (s << 15 | s >> 1).wrapping_add(b as u16));
                assert_eq!(u16_(e + 2), want, "sum of a file's entries");
                let word = |at: usize| u32::from_le_bytes(set[at..at + 4].try_into().unwrap()) as usize;
                let (letters, first, length) = (set[35] as usize, word(52), word(56));
                assert_eq!((set[32], word(40), word(44), word(60)), (0xc0, length, 0, 0));
                assert_eq!(set[33], if length == 0 { 1 } else { 3 });
                assert_eq!(more, 1 + letters.div_ceil(15) + 1);
                let name: Vec<u16> = (0..letters).map(|n| 64 + n / 15 * 32 + 2 + n % 15 * 2).map(|n| set[n] as u16 | (set[n + 1] as u16) << 8).collect();
                assert!((0..letters.div_ceil(15)).all(|n| set[64 + n * 32] == 0xc1));
                let big = name.iter().map(|&c| capitals.as_ref().unwrap()[c as usize]);
                let hash = big.flat_map(u16::to_le_bytes).fold(0u16, |h, b| (h << 15 | h >> 1).wrapping_add(b as u16));
                assert_eq!(hash, u16::from_le_bytes([set[36], set[37]]));
                let extension = &set[more * 32..];
                assert_eq!((extension[0], extension[1]), (0xe0, 0));
                let mut data = vec![];
                for c in first..first + length.div_ceil(size) {
                    take(c);
                    data.extend_from_slice(&img[at(c)..at(c) + size]);
                }
                data.truncate(length);
                assert!(files.insert(String::from_utf16(&name).unwrap(), (extension[18], data)).is_none(), "name twice");
            }
            kind => panic!("entry {kind:#x}"),
        }
    }
    let bitmap = bitmap.unwrap();
    for (n, &used) in used.iter().enumerate() {
        let marked = bitmap[n / 8] >> (n % 8) & 1 != 0;
        assert!(marked == used || marked && leaks, "cluster {} is used: {used}, marked: {marked}", n + 2);
    }
    files
}

fn our_view(fs: &mut Fs<RamDisk>) -> Model {
    let list: Vec<_> = fs.files().map(|f| (f.name.as_str().to_string(), f.size as usize, f.folder)).collect();
    assert!(list.is_sorted_by_key(|f| f.0.to_ascii_lowercase()));
    list.into_iter().map(|(name, size, folder)| {
        let mut buf = vec![0; size + 700];
        assert_eq!(fs.read(&name, 0, &mut buf), Ok(size));
        buf.truncate(size);
        (name, (folder, buf))
    }).collect()
}

fn blank(blocks: u32, files: usize) -> Vec<u8> {
    let mut disk = RamDisk::new(vec![0xAA; blocks as usize * BLOCK]);
    format(&mut disk, blocks, files).unwrap();
    disk.image()
}

/// Names of all lengths, up to the longest.
fn name(n: usize) -> String {
    format!("file-{n}-{}", "abcdefgh ".repeat(8))[..[6, 15, 16, 30, 31, 64][n % 6]].trim_end().to_string()
}

/// One random change, applied to both the filesystem and the model.
fn step(rng: &mut Rng, fs: &mut Fs<RamDisk>, model: &mut Model) -> Result<(), Error> {
    let name = name(rng.below(12));
    let folder = rng.below(5) as u8;
    let change = rng.below(8);
    if change == 0 {
        let new = self::name(rng.below(12));
        match fs.rename(&name, &new) {
            Err(Error::NotFound) => assert!(!model.contains_key(&name)),
            Err(Error::NameTaken) => assert!(name != new && model.contains_key(&new)),
            r => { r?; let file = model.remove(&name).unwrap(); model.insert(new, file); }
        }
    } else if change == 1 {
        match fs.move_to(&name, folder) {
            Err(Error::NotFound) => assert!(!model.contains_key(&name)),
            r => { r?; model.get_mut(&name).unwrap().0 = folder; }
        }
    } else if change < 4 {
        match fs.delete(&name) {
            Err(Error::NotFound) => assert!(!model.contains_key(&name)),
            r => { r?; assert!(model.remove(&name).is_some()) }
        }
    } else {
        let data = rng.data(9000);
        match fs.write(&name, folder, &data) {
            Err(Error::NoSpace) => {}
            // A file that exists stays in its folder.
            r => { r?; model.entry(name).or_insert((folder, vec![])).1 = data; }
        }
    }
    Ok(())
}

#[test]
fn random_changes_match_a_model() {
    let mut rng = Rng(0x5E14);
    for (blocks, files) in [(400, 16), (160, 8), (3000, 500)] {
        let disk = RamDisk::new(blank(blocks, files));
        let mut fs = mount(&disk).unwrap();
        let mut model = Model::new();
        for n in 0..4000 {
            step(&mut rng, &mut fs, &mut model).unwrap();
            if n % 20 == 0 {
                assert_eq!(our_view(&mut fs), model);
                assert_eq!(view(&disk.image(), false), model);
                let used: usize = model.values().map(|f| f.1.len().div_ceil(4096) * 8).sum();
                assert_eq!(fs.usage().0 as usize, used);
                fs = mount(&disk).unwrap();
            }
        }
    }
}

#[test]
fn power_loss_leaves_old_or_new() {
    let mut rng = Rng(0xDEAD);
    let (mut image, mut before) = (blank(200, 16), Model::new());
    let mut cuts = 0;
    for _ in 0..800 {
        let seed = rng.0;
        for left in 0.. {
            // The same change again, with the power failing one block later.
            let disk = RamDisk::new(image.clone());
            let mut fs = mount(&disk).unwrap();
            disk.0.borrow_mut().left = left;
            let mut after = before.clone();
            let mut same = Rng(seed);
            let result = step(&mut same, &mut fs, &mut after);
            if disk.0.borrow().left > 0 {
                result.unwrap();
                (image, before, rng) = (disk.image(), after, same);
                break;
            }
            // Learn what the finished change would be.
            let full = RamDisk::new(image.clone());
            let mut wanted = before.clone();
            step(&mut Rng(seed), &mut mount(&full).unwrap(), &mut wanted).unwrap();
            for _ in 0..4 {
                let crashed = RamDisk::new(disk.after_power_loss(&mut rng));
                let raw = view(&crashed.image(), true);
                let found = our_view(&mut mount(&crashed).expect("mounts after power loss"));
                assert!(found == before || found == wanted, "half-written change");
                assert_eq!((&raw, &view(&crashed.image(), false)), (&found, &found));
                cuts += 1;
            }
        }
    }
    println!("{cuts} power cuts survived");
    assert!(cuts > 5000);
}

#[test]
fn a_small_file_leaves_nothing_behind() {
    let disk = RamDisk::new(blank(200, 15));
    let mut fs = mount(&disk).unwrap();
    let is_there = |text: &[u8]| disk.image().windows(text.len()).any(|part| part == text);
    fs.write("other", 0, b"stays").unwrap();
    fs.write("Settings", 0, b"a secret").unwrap();
    assert!(is_there(b"a secret"));
    fs.write("Settings", 0, b"nothing").unwrap();
    assert!(!is_there(b"a secret") && is_there(b"nothing") && is_there(b"stays"));
    fs.delete("Settings").unwrap();
    assert!(!is_there(b"nothing") && is_there(b"stays"));
}

#[test]
fn full_disk_keeps_old_contents() {
    let mut fs = mount(&RamDisk::new(blank(200, 15))).unwrap();
    fs.write("a", 0, &[1; 5000]).unwrap();
    assert_eq!(fs.write("a", 0, &[2; 90_000]), Err(Error::NoSpace));
    assert_eq!(our_view(&mut fs)["a"].1, vec![1; 5000]);
    // One cluster has 16 slots: one for the volume itself, one for "a".
    for n in 0..14 { fs.write(&format!("n{n}"), 0, b"").unwrap(); }
    assert_eq!(fs.write("one-too-many", 0, b""), Err(Error::NoSpace));
}

#[test]
fn takes_65536_files() {
    let disk = RamDisk::new(blank(40 * 2048, fs::FILES));
    let mut fs = mount(&disk).unwrap();
    let most = fs.limits().2;
    assert!(most >= 65536);
    let name = |i: usize| format!("{:05} {}", i * 40503 % 65551, "x".repeat(58)); // 64 letters
    for i in 0..most {
        fs.write(&name(i), (i % 5) as u8, if i % 100 == 0 { b"x" } else { b"" }).unwrap();
    }
    assert_eq!(fs.write("more", 0, b"x"), Err(Error::NoSpace));
    fs.delete(&name(777)).unwrap();
    fs.write("more", 0, b"x").unwrap();
    let mut fs = mount(&disk).unwrap();
    assert_eq!(fs.files().count(), most);
    assert_eq!(fs.read(&name(500), 0, &mut [0; 512]), Ok(1));
    assert_eq!(view(&disk.image(), false).len(), most);
}

/// The phone's partition, and one as large as its whole chip.
#[test]
fn large_volumes() {
    struct Sparse(BTreeMap<u32, [u8; BLOCK]>);
    impl Disk for Sparse {
        fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error> {
            buf.chunks_mut(BLOCK).zip(block..).for_each(|(b, n)| b.copy_from_slice(self.0.get(&n).unwrap_or(&[0; BLOCK])));
            Ok(())
        }
        fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error> {
            data.chunks(BLOCK).zip(block..).for_each(|(b, n)| _ = self.0.insert(n, b.try_into().unwrap()));
            Ok(())
        }
        fn flush(&mut self) -> Result<(), Error> {
            Ok(())
        }
    }
    for blocks in [1024 * 2048, 29_000 * 2048] {
        let mut disk = Sparse(BTreeMap::new());
        format(&mut disk, blocks, fs::FILES).unwrap();
        let table = Table { count: &mut 0, order: &mut vec![0; SLOTS], files: &mut vec![File::NONE; SLOTS] };
        let mut fs = Fs::mount(disk, table).unwrap();
        let data: Vec<u8> = (0..400_000).map(|i| (i % 251) as u8).collect();
        fs.write("a drawing", 1, &data).unwrap();
        let mut back = vec![0; 400_000];
        assert_eq!((fs.read("a drawing", 0, &mut back), back == data), (Ok(400_000), true));
        assert!(fs.usage().1 as u64 > blocks as u64 * 97 / 100 && fs.limits().2 >= 65536);
    }
}

#[test]
fn names_and_offsets() {
    let mut fs = mount(&RamDisk::new(blank(200, 15))).unwrap();
    for bad in ["", ".", "..", "a/b", "a\0b", "a?", "\u{e4}", &"65 letters".repeat(7)[..65]] {
        assert_eq!(fs.write(bad, 0, b"x"), Err(Error::BadName), "{bad:?}");
        fs.write("good", 0, b"").unwrap();
        assert_eq!(fs.rename("good", bad), Err(Error::BadName), "{bad:?}");
    }
    let data: Vec<u8> = (0..1500).map(|i| (i % 251) as u8).collect();
    fs.write(&"64 letters".repeat(7)[..64], 0, &data).unwrap();
    let mut buf = [0; 600];
    assert_eq!(fs.read(&"64 letters".repeat(7)[..64], 1024, &mut buf), Ok(476));
    assert_eq!(buf[..476], data[1024..]);
    assert_eq!(fs.read(&"64 letters".repeat(7)[..64], 1536, &mut buf), Ok(0));
    assert_eq!(fs.read(&"64 letters".repeat(7)[..64], 5, &mut buf), Err(Error::BadOffset));
    assert_eq!(fs.read("nothing", 0, &mut buf), Err(Error::NotFound));
    // Capital letters make no other name, but can be changed.
    assert_eq!(fs.read("GOOD", 0, &mut buf), Ok(0));
    fs.write("other", 0, b"").unwrap();
    assert_eq!(fs.rename("other", "Good"), Err(Error::NameTaken));
    fs.rename("good", "Good").unwrap();
    assert!(our_view(&mut fs).contains_key("Good"));
}

#[test]
fn damaged_disks_never_crash_the_driver() {
    let mut rng = Rng(77);
    let disk = RamDisk::new(blank(300, 40));
    let mut fs = mount(&disk).unwrap();
    for n in 0..8 { fs.write(&format!("f{n}"), 0, &rng.data(3000)).unwrap(); }
    let mut mounted = 0;
    for _ in 0..30_000 {
        let mut img = disk.image();
        for _ in 0..1 + rng.below(4) {
            // The first block, the FAT, the bitmap or the directory.
            let (block, most) = [(0, 120), (24, 32), (32, 512), (48, 512), (49, 512)][rng.below(5)];
            img[block * BLOCK + rng.below(most)] = rng.below(256) as u8;
        }
        if let Ok(mut fs) = mount(&RamDisk::new(img)) {
            mounted += 1;
            let names: Vec<String> = fs.files().map(|f| f.name.as_str().to_string()).collect();
            for name in names { let _ = fs.read(&name, 0, &mut [0; 4000]); }
            let _ = (fs.usage(), fs.write("new", 0, &[7; 900]), fs.rename("f1", "f9"), fs.move_to("f2", 3));
            let _ = fs.delete("f3");
        }
    }
    assert!(mounted > 1000);
}
