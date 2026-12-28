//! Create a disk image with an empty filesystem, using the driver's own code.
//! rustc --edition 2021 -O tools/mkexfat.rs -o build/mkexfat && build/mkexfat FILE MEGABYTES [NOTES]
//! With a number of notes it is not empty: for tests with many files.
#[allow(dead_code)]
#[path = "../src/fs.rs"]
mod fs;

use std::{fs::File, io::*};

struct Image(File);

impl fs::Disk for Image {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> std::result::Result<(), fs::Error> {
        let at = SeekFrom::Start(block as u64 * fs::BLOCK as u64);
        self.0.seek(at).and_then(|_| self.0.read_exact(buf)).map_err(|_| fs::Error::Io)
    }
    fn write(&mut self, block: u32, data: &[u8]) -> std::result::Result<(), fs::Error> {
        let at = SeekFrom::Start(block as u64 * fs::BLOCK as u64);
        self.0.seek(at).and_then(|_| self.0.write_all(data)).map_err(|_| fs::Error::Io)
    }
    fn flush(&mut self) -> std::result::Result<(), fs::Error> {
        Ok(()) // `main` does that once at the end
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (path, size): (_, u32) = (&args[1], args[2].parse().expect("size in megabytes"));
    // create_new: never overwrite a file, or a disk, that already exists.
    let file = File::options().read(true).write(true).create_new(true).open(path).expect("new file");
    file.set_len((size as u64) << 20).expect("disk space");
    let mut image = Image(file);
    fs::format(&mut image, size * 2048, fs::FILES).expect("format");
    let notes: usize = args.get(3).map_or(0, |n| n.parse().expect("number of notes"));
    let (mut count, mut order, mut files) = (0, vec![0; fs::SLOTS], vec![fs::File::NONE; fs::SLOTS]);
    let mut volume = fs::Fs::mount(image, fs::Table { count: &mut count, order: &mut order, files: &mut files }).expect("mount");
    for n in 0..notes {
        volume.write(&format!("Note {n:05}"), 0, b"").expect("write");
    }
    File::open(path).and_then(|file| file.sync_all()).expect("sync");
}
