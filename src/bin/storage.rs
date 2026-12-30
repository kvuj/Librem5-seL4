//! The user's files on the phone. On a disk that our own image made they are in a partition of their own (parts.rs),
//! and nothing before it is ever written, except for a new system that comes over USB debugging, and the table when
//! the user changes the partitions. Otherwise
//! (the phone still has another system) they are in memory until power off.
#![no_std]
#![no_main]

use l5os::emmc::{free_place, layout, replace, Emmc, BLOCK};
use l5os::fs::{format, Disk, Error, Part};
use l5os::sdio;
use l5os::store::{Kind, Server};
use l5os::usdhc::Usdhc;
use l5os::update::{self, State};
use l5os::{control, log, pd, println};
use core::sync::atomic::Ordering::Relaxed;

const MEMORY: usize = 0xa000_0000;
const SIZE: usize = 0x40_0000;
const FEW: usize = 1000; // files in memory

enum Files {
    Memory,
    Chip(Emmc<Usdhc>),
}

fn memory(block: u32, len: usize) -> Result<&'static mut [u8], Error> {
    let memory = unsafe { core::slice::from_raw_parts_mut(MEMORY as *mut u8, SIZE) };
    memory.get_mut(block as usize * BLOCK..).and_then(|m| m.get_mut(..len)).ok_or(Error::Io)
}

fn failed(error: sdio::Error) -> Error {
    println!("storage: chip error {error:?}");
    Error::Io
}

impl Disk for Files {
    fn read(&mut self, block: u32, buf: &mut [u8]) -> Result<(), Error> {
        match self {
            Files::Memory => Ok(buf.copy_from_slice(memory(block, buf.len())?)),
            Files::Chip(emmc) => emmc.read(block, buf).map_err(failed),
        }
    }
    fn write(&mut self, block: u32, data: &[u8]) -> Result<(), Error> {
        match self {
            Files::Memory => Ok(memory(block, data.len())?.copy_from_slice(data)),
            Files::Chip(emmc) => emmc.write(block, data).map_err(failed),
        }
    }
    fn flush(&mut self) -> Result<(), Error> {
        Ok(()) // `Emmc::write` already waits for that
    }
}

/// The chip, if it is ours.
fn chip() -> Result<Option<Emmc<Usdhc>>, sdio::Error> {
    let mut emmc = Emmc::start(Usdhc::main_storage()?)?;
    let mut first = [0; BLOCK];
    emmc.read(0, &mut first)?;
    let found = layout(&first, emmc.blocks);
    match found {
        Some(l) => println!("storage: chip with {} MB, ours, system {:08x}", emmc.blocks >> 11, l.system.2),
        None => println!("storage: chip with {} MB, not ours", emmc.blocks >> 11),
    }
    Ok(found.map(|_| emmc))
}

fn init() -> Server<Files> {
    let found = chip().unwrap_or_else(|error| {
        failed(error);
        None
    });
    match found {
        Some(emmc) => {
            let blocks = emmc.blocks;
            Server::open(Files::Chip(emmc), blocks)
        }
        None => {
            let all = Part { first: 0, blocks: (SIZE / BLOCK) as u32 };
            let formatted = format(&mut Files::Memory, all.blocks, FEW);
            Server::start(formatted.map(|_| (Files::Memory, all)), Kind::Memory, 0)
        }
    }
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

fn notified(server: &mut Server<Files>, _: usize) {
    if let Some((id, what)) = control::asked() {
        server.asked(id, what);
    }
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
