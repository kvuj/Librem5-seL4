//! Against volumes made by the real mksquashfs (brew install squashfs):
//! rustc --edition 2021 --test -O tests/squash.rs -o build/squash-test && build/squash-test
#[path = "../src/squash.rs"]
#[allow(dead_code)]
mod squash;
use squash::{Error, Flash, Squash};
use std::{collections::BTreeMap, fs, path::PathBuf, process::Command};

struct File<'a>(&'a [u8]);
impl Flash for File<'_> {
    fn read(&mut self, at: u32, buf: &mut [u8]) -> Result<(), Error> {
        let at = at as usize;
        buf.copy_from_slice(self.0.get(at..at + buf.len()).ok_or(Error::Damaged)?);
        Ok(())
    }
}

/// Not random, not regular: about as packable as firmware.
fn content(length: usize, seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    (0..length).map(|i| {
        state = state.wrapping_mul(1103515245).wrapping_add(12345);
        if i / 700 % 3 == 0 { (state >> 16) as u8 } else { (state >> 28) as u8 ^ (i / 64) as u8 }
    }).collect()
}

/// Like Purism's: three cards' files, among them ours with their real sizes.
fn files() -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    files.insert("brcm/brcmfmac43752-sdio.bin".into(), content(778_905, 1));
    files.insert("brcm/brcmfmac43752-sdio.clm_blob".into(), content(29_225, 2));
    files.insert("brcm/brcmfmac43752-sdio.txt".into(), b"# text\nboardtype=0x1\n".repeat(398));
    files.insert("brcm/BCM4362A2.hcd".into(), content(70_000, 3));
    files.insert("jail_version".into(), b"0.3\n".to_vec());
    files.insert("rsi/rs9116_wlan.rps".into(), content(262_144, 4)); // no tail
    files.insert("empty".into(), vec![]);
    files.insert("zeros".into(), vec![0; 400_000]);
    files.insert("random".into(), { let mut s = 7u64; (0..200_000).map(|_| { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s as u8 }).collect() });
    for i in 0..700 { files.insert(format!("many/a file with number {i:04}"), content(i * 13, i as u32)); }
    files
}

fn volume(name: &str, options: &[&str]) -> Vec<u8> {
    let dir: PathBuf = std::env::temp_dir().join(format!("l5os-squash-{}-{name}", std::process::id()));
    for (path, data) in files() {
        let path = dir.join("in").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    let out = dir.join("out");
    let run = Command::new("mksquashfs").arg(dir.join("in")).arg(&out).args(["-quiet", "-no-progress"]).args(options).output();
    let run = run.expect("mksquashfs is needed: brew install squashfs");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let data = fs::read(out).unwrap();
    fs::remove_dir_all(dir).unwrap();
    data
}

fn read(volume: &[u8], path: &str) -> Result<Vec<u8>, Error> {
    let (mut raw, mut piece, mut out) = (vec![0; 1 << 18], vec![0; 1 << 18], vec![0; 1 << 20]);
    let length = Squash::open(File(volume), &mut raw, &mut piece)?.file(path, &mut out)?;
    out.truncate(length);
    Ok(out)
}

fn all(name: &str, options: &[&str]) {
    let volume = volume(name, options);
    for (path, data) in files() {
        assert!(read(&volume, &path) == Ok(data), "{name}: {path}");
    }
}

#[test] fn as_purism_makes_it() { all("default", &[]) }
#[test] fn small_blocks() { all("small", &["-b", "4K"]) }
#[test] fn large_blocks() { all("large", &["-b", "256K"]) }
#[test] fn nothing_packed() { all("plain", &["-noI", "-noD", "-noF"]) }
#[test] fn no_shared_ends() { all("no-fragments", &["-no-fragments"]) }
#[test] fn weak_packing() { all("weak", &["-Xcompression-level", "1"]) }
#[test] fn other_strategies() { all("strategies", &["-Xstrategy", "huffman_only,fixed,run_length_encoded"]) }

#[test]
fn says_what_is_wrong() {
    let volume = volume("errors", &[]);
    assert_eq!(read(&volume, "brcm/other"), Err(Error::NotFound));
    assert_eq!(read(&volume, "other/file"), Err(Error::NotFound));
    assert_eq!(read(&volume, "brcm"), Err(Error::NotFound));
    assert_eq!(read(&volume, "jail_version/x"), Err(Error::NotFound));
    assert_eq!(read(&[0xff; 4096], "x"), Err(Error::NotSquashfs));
    let (mut raw, mut piece) = (vec![0; 1 << 17], vec![0; 1 << 17]);
    let mut squash = Squash::open(File(&volume), &mut raw, &mut piece).unwrap();
    assert_eq!(squash.file("jail_version", &mut [0; 3]), Err(Error::TooLarge));
}

#[test]
fn other_packing_is_refused() {
    assert_eq!(read(&volume("xz", &["-comp", "xz"]), "jail_version"), Err(Error::Unsupported));
}

#[test]
fn damage_never_gives_wrong_firmware() {
    let good = volume("damage", &[]);
    let (path, want) = ("brcm/brcmfmac43752-sdio.txt", files().remove("brcm/brcmfmac43752-sdio.txt").unwrap());
    let mut noticed = 0;
    let mut state = 99u32;
    for i in 0..6000 {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        // The superblock, then the metadata at the end, then anywhere.
        let at = match i % 3 { 0 => state as usize % 96, 1 => good.len() - 1 - (state >> 4) as usize % 24_000, _ => (state >> 3) as usize % good.len() };
        let mut bad = good.clone();
        bad[at] ^= 1 << (state >> 29);
        match read(&bad, path) {
            Ok(data) if data == want => {}
            Ok(_) => panic!("wrong contents, damage at {at}"),
            Err(_) => noticed += 1,
        }
    }
    assert!(noticed > 500, "only {noticed} damages mattered");
}
