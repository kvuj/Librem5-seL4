//! SDIO: find out which card is on the bus. Independent of the controller, so
//! that it can be tested on a computer (tests/sdio.rs).

/// What kind of reply a command has.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Reply {
    None,
    Unchecked, // without a checksum: CMD5
    Long,      // 128 bits, of which nobody needs any
    Checked,
    Busy, // checked, and the card may hold the bus for a while
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Error {
    NoAnswer = 1,
    Damaged, // wrong checksum
    Refused, // the card reports an error
    NotReady,
    NotSdio,
    NoName,
    Unknown,  // not the chip we know
    TooLarge, // the firmware, or a message
    Crashed,  // the firmware
}

pub enum Data<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

pub trait Host {
    fn command(&mut self, index: u32, arg: u32, reply: Reply) -> Result<u32, Error>;
    /// A command that moves data, in blocks of `block` bytes. The last word is
    /// filled up with zeros.
    fn data(&mut self, index: u32, arg: u32, block: usize, data: Data) -> Result<u32, Error>;
    /// Four data lines and 25 MHz from now on.
    fn fast(&mut self);
    fn wait_ms(&mut self, ms: u32);
    /// A fine clock, to make random numbers from.
    fn ticks(&mut self) -> u64 {
        0
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Card {
    pub vendor: u16,
    pub device: u16,
}

const VOLTAGE: u32 = 3 << 20; // 3.2 to 3.4 V
const READY: u32 = 1 << 31;

/// Start the card after power on and read who made it.
pub fn identify(host: &mut impl Host) -> Result<Card, Error> {
    host.command(0, 0, Reply::None)?;
    // The card may need a while after power on before it answers at all.
    let mut answer = host.command(5, 0, Reply::Unchecked);
    for _ in 0..20 {
        if answer.is_ok() {
            break;
        }
        host.wait_ms(25);
        answer = host.command(5, 0, Reply::Unchecked);
    }
    let answer = answer?;
    if answer >> 28 & 7 == 0 || answer & VOLTAGE == 0 {
        return Err(Error::NotSdio);
    }
    let mut tries = 0;
    while host.command(5, answer & VOLTAGE, Reply::Unchecked)? & READY == 0 {
        tries += 1;
        if tries == 100 {
            return Err(Error::NotReady);
        }
        host.wait_ms(10);
    }
    let address = host.command(3, 0, Reply::Checked)? & 0xffff_0000;
    host.command(7, address, Reply::Busy)?;

    // The card describes itself in a chain of records: type, length, data.
    let mut at = 0;
    for i in 0..3 {
        at |= (read(host, 0, 0x9 + i)? as u32) << (8 * i);
    }
    for _ in 0..64 {
        match read(host, 0, at)? {
            0x00 => at += 1, // filler
            0xff => break,
            kind => {
                let length = read(host, 0, at + 1)?;
                if kind == 0x20 && length >= 4 {
                    let mut word = |i| Ok(u16::from_le_bytes([read(host, 0, at + i)?, read(host, 0, at + i + 1)?]));
                    return Ok(Card { vendor: word(2)?, device: word(4)? });
                }
                if length == 0xff {
                    break;
                }
                at += 2 + length as u32;
            }
        }
    }
    Err(Error::NoName)
}

/// Read one byte. Function 0 is the part that all cards have.
pub fn read(host: &mut impl Host, function: u32, address: u32) -> Result<u8, Error> {
    if address >= 1 << 17 {
        return Err(Error::NoName);
    }
    accepted(host.command(52, function << 28 | address << 9, Reply::Checked)?)
}

pub fn write(host: &mut impl Host, function: u32, address: u32, value: u8) -> Result<(), Error> {
    let arg = 1 << 31 | function << 28 | address << 9 | value as u32;
    accepted(host.command(52, arg, Reply::Checked)?).map(|_| ())
}

/// Move whole blocks, or less than one block. `block` is what the card was told.
/// Function 2 is a queue: it is read from the same address all the time.
pub fn transfer(host: &mut impl Host, function: u32, address: u32, block: usize, data: Data) -> Result<(), Error> {
    let (length, direction) = match &data {
        Data::Read(bytes) => (bytes.len(), 0),
        Data::Write(bytes) => (bytes.len(), 1 << 31),
    };
    let (mode, count, block) = if length < block {
        let bytes = length.next_multiple_of(4);
        (0, bytes, bytes)
    } else {
        (1 << 27, length / block, block)
    };
    let next = if function == 2 && direction == 0 { 0 } else { 1 << 26 };
    let arg = direction | function << 28 | mode | next | address << 9 | count as u32;
    accepted(host.data(53, arg, block, data)?).map(|_| ())
}

fn accepted(reply: u32) -> Result<u8, Error> {
    if reply & 0xcb00 != 0 { Err(Error::Refused) } else { Ok(reply as u8) }
}
