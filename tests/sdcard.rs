//! Tests only: QEMU has no SDIO card, but it has memory cards. They use the same
//! kind of block transfers, so this tests the controller part of the driver.
use l5os::sdio::{Data, Error, Host, Reply};

pub fn test(host: &mut impl Host) -> Result<&'static str, Error> {
    host.command(0, 0, Reply::None)?;
    host.command(8, 0x1aa, Reply::Checked)?;
    let mut tries = 0;
    loop {
        host.command(55, 0, Reply::Checked)?;
        if host.command(41, 0x00ff_8000, Reply::Unchecked)? >> 31 == 1 {
            break;
        }
        tries += 1;
        if tries == 100 {
            return Err(Error::NotReady);
        }
        host.wait_ms(10);
    }
    host.command(2, 0, Reply::Unchecked)?;
    let address = host.command(3, 0, Reply::Checked)? & 0xffff_0000;
    host.command(7, address, Reply::Busy)?;
    host.command(55, address, Reply::Checked)?;
    host.command(6, 2, Reply::Checked)?;
    host.fast();

    let pattern: [u8; 1536] = core::array::from_fn(|i| (i * 7 + i / 256) as u8);
    host.data(25, 512, 512, Data::Write(&pattern))?;
    host.command(12, 0, Reply::Busy)?;
    host.data(24, 4096, 512, Data::Write(&pattern[..509]))?; // filled up with zeros
    let mut back = [0; 1536];
    host.data(18, 512, 512, Data::Read(&mut back))?;
    host.command(12, 0, Reply::Busy)?;
    if back != pattern {
        return Ok("differs");
    }
    // The sizes the Wi-Fi chip uses: blocks of 64 bytes, and single words.
    host.command(16, 64, Reply::Checked)?;
    host.data(18, 512, 64, Data::Read(&mut back[..1024]))?;
    host.command(12, 0, Reply::Busy)?;
    host.command(16, 4, Reply::Checked)?;
    let mut word = [0; 3];
    host.data(17, 516, 4, Data::Read(&mut word))?;
    Ok(if back[..1024] == pattern[..1024] && word == pattern[4..7] { "works" } else { "small blocks differ" })
}

/// 64 KB of the flash chip in one go. QEMU does not see when a command ends
/// (that pin is not connected there), so only the first one works.
pub fn flash(chip: &mut impl l5os::squash::Flash) {
    let mut sum = 0u64;
    let memory = unsafe { core::slice::from_raw_parts_mut(super::MEMORY as *mut u8, 0x1_0001) };
    let result = chip.read(5, memory);
    memory.iter().for_each(|&byte| sum = sum.wrapping_mul(31).wrapping_add(byte as u64));
    l5os::println!("wifi: flash {result:?} {sum:x}");
}
