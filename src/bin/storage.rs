//! The user's files on the phone. On a disk that our own image made they are in
//! its second partition, and nothing outside of it is ever written, except for a new
//! system that comes over USB debugging. Otherwise
//! (the phone still has another system) they are in memory until power off.
#![no_std]
#![no_main]

use l5os::emmc::{free_place, layout, replace, Emmc, BLOCK};
use l5os::fs::{format, Disk, Error, Fs, FILES};
use l5os::sdio;
use l5os::store::{Kind, Server};
use l5os::usdhc::Usdhc;
use l5os::update::{self, State};
use l5os::{log, pd, println};
use core::sync::atomic::Ordering::Relaxed;

const MEMORY: usize = 0xa000_0000;
const SIZE: usize = 0x40_0000;
const FEW: usize = 1000; // files in memory

enum Files {
    Memory,
    Chip { emmc: Emmc<Usdhc>, first: u32, blocks: u32 },
}

fn memory(block: u32, len: usize) -> Result<&'static mut [u8], Error> {
    let memory = unsafe { core::slice::from_raw_parts_mut(MEMORY as *mut u8, SIZE) };
    memory.get_mut(block as usize * BLOCK..).and_then(|m| m.get_mut(..len)).ok_or(Error::Io)
}

/// The place on the chip, if it is inside our partition.
fn place(first: u32, blocks: u32, block: u32, len: usize) -> Result<u32, Error> {
    let end = block as u64 + len.div_ceil(BLOCK) as u64;
    if end <= blocks as u64 { Ok(first + block) } else { Err(Error::Io) }
}

fn failed(error: sdio::Error) -> Error {
    println!("storage: chip error {error:?}");
    Error::Io
}

impl Disk for Files {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error> {
        match self {
            Files::Memory => Ok(buf.copy_from_slice(memory(block, buf.len())?)),
            Files::Chip { emmc, first, blocks } => {
                emmc.read(place(*first, *blocks, block, buf.len())?, buf).map_err(failed)
            }
        }
    }
    fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error> {
        match self {
            Files::Memory => Ok(memory(block, data.len())?.copy_from_slice(data)),
            Files::Chip { emmc, first, blocks } => {
                emmc.write(place(*first, *blocks, block, data.len())?, data).map_err(failed)
            }
        }
    }
    fn flush(&mut self) -> Result<(), Error> {
        Ok(()) // `Emmc::write` already waits for that
    }
}

/// Our partition on the chip, if there is one.
fn chip() -> Result<Option<Files>, sdio::Error> {
    let mut emmc = Emmc::start(Usdhc::main_storage()?)?;
    let mut first = [0; BLOCK];
    emmc.read(0, &mut first)?;
    let found = layout(&first, emmc.blocks);
    match found {
        Some(l) => println!("storage: chip with {} MB, ours, system {:08x}", emmc.blocks >> 11, l.system.2),
        None => println!("storage: chip with {} MB, not ours", emmc.blocks >> 11),
    }
    Ok(found.map(|l| Files::Chip { emmc, first: l.files.0, blocks: l.files.1 }))
}

fn init() -> Server<Files> {
    let found = chip().unwrap_or_else(|error| {
        failed(error);
        None
    });
    let Some(mut disk) = found else {
        let formatted = format(&mut Files::Memory, (SIZE / BLOCK) as u32, FEW);
        return Server::start(formatted.map(|_| Files::Memory), Kind::Memory, (0, 0));
    };
    // Only a partition without this kind of filesystem is made new, also one with the kind
    // that the first versions had. A damaged one is left alone, and so are files from before
    // an update.
    let Files::Chip { blocks, first, ref emmc } = disk else { unreachable!() };
    let chip = (emmc.blocks, first);
    let ready = Fs::exists(&mut disk).and_then(|exists| if exists { Ok(()) } else { format(&mut disk, blocks, FILES) });
    Server::start(ready.map(|_| disk), Kind::Disk, chip)
}

/// A new system over USB debugging. It starts the chip once more, because the files may be damaged or
/// in memory; that changes nothing for them.
fn update(size: u32, sum: u32, arrived: bool) -> Result<(), &'static str> {
    const NOT: &str = "the storage does not answer";
    let mut emmc = Usdhc::main_storage().and_then(Emmc::start).map_err(|_| NOT)?;
    if arrived {
        let system = update::memory().get(..(size as usize).next_multiple_of(BLOCK)).ok_or("it is too large")?;
        return replace(&mut emmc, system, size, sum);
    }
    let mut first = [0; BLOCK];
    emmc.read(0, &mut first).map_err(|_| NOT)?;
    let now = layout(&first, emmc.blocks).ok_or("the storage has no system of ours")?;
    let fits = size as usize <= update::MOST && free_place(&now, size).is_some();
    if fits { Ok(()) } else { Err("it is too large") }
}

fn notified(_: &mut Server<Files>, _: usize) {
    let new = update::shared();
    let (state, size, sum) = (new.state(), new.size.load(Relaxed), new.sum.load(Relaxed));
    let next = match state {
        State::Announced => State::Coming,
        State::Arrived => State::Installed,
        _ => return,
    };
    match update(size, sum, state == State::Arrived) {
        Ok(()) if state == State::Announced => {
            new.change(state, next);
            println!("storage: new system {sum:08x}: send it");
        }
        Ok(()) => {
            println!("storage: new system {sum:08x}: installed");
            new.change(state, next); // `usb` restarts the phone, but not before that line
            log::wake();
        }
        Err(why) => {
            new.change(state, State::Nothing);
            println!("storage: new system {sum:08x}: no, {why}");
        }
    }
}

pd!(init, notified, Server::answer);
