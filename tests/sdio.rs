//! rustc --edition 2021 --test -O tests/sdio.rs -o build/sdio-test && build/sdio-test
#[path = "../src/sdio.rs"]
#[allow(dead_code)]
mod sdio;
use sdio::{identify, Card, Data, Error, Host, Reply};

/// A card that is as strict as the SDIO specification.
struct FakeCard {
    asleep: u32,   // tries before it answers
    starting: u32, // tries before it is ready
    ocr: u32,
    memory: Vec<u8>, // function 0
    state: u32, // 0 idle, 1 ready, 2 has an address, 3 selected
    waited: u32,
    commands: u32,
    fail_at: Option<(u32, Error)>,
}

const ADDRESS: u32 = 0x1234_0000;
const CIS: usize = 0x1000;

fn card(tuples: &[u8]) -> FakeCard {
    let mut memory = vec![0; 1 << 17];
    memory[9..12].copy_from_slice(&[0x00, 0x10, 0x00]); // the pointer: 0x1000
    memory[CIS..CIS + tuples.len()].copy_from_slice(tuples);
    FakeCard { asleep: 3, starting: 5, ocr: 0x20ff_8000, memory, state: 0, waited: 0, commands: 0, fail_at: None }
}

impl Host for FakeCard {
    fn command(&mut self, index: u32, arg: u32, reply: Reply) -> Result<u32, Error> {
        self.commands += 1;
        if let Some((at, error)) = self.fail_at {
            if self.commands >= at { return Err(error) }
        }
        match (index, self.state) {
            (0, _) => { assert_eq!(reply, Reply::None); Ok(0) }
            (5, 0 | 1) => {
                assert_eq!(reply, Reply::Unchecked); // this reply has no checksum
                if self.asleep > 0 { self.asleep -= 1; return Err(Error::NoAnswer) }
                if arg == 0 { return Ok(self.ocr) }
                assert_eq!(arg & !self.ocr, 0, "a voltage the card does not have");
                if self.starting > 0 { self.starting -= 1; return Ok(self.ocr) }
                self.state = 1;
                Ok(self.ocr | 1 << 31)
            }
            (3, 1) => { assert_eq!(reply, Reply::Checked); self.state = 2; Ok(ADDRESS) }
            (7, 2) => { assert_eq!((arg, reply), (ADDRESS, Reply::Busy)); self.state = 3; Ok(0) }
            (52, 3) => {
                assert_eq!(reply, Reply::Checked);
                assert_eq!(arg & (0xf << 28 | 1 << 27 | 0x1ff), 0, "must only read, and only function 0");
                Ok(0x1000 | self.memory[arg as usize >> 9] as u32)
            }
            other => panic!("command and state do not fit: {other:?}"),
        }
    }
    fn data(&mut self, _: u32, _: u32, _: usize, _: Data) -> Result<u32, Error> { panic!("not needed to identify") }
    fn fast(&mut self) { panic!("not before the card is known") }
    fn wait_ms(&mut self, ms: u32) { self.waited += ms }
}

#[test]
fn finds_both_cards_of_the_phone() {
    // As on real cards: other records before it, fillers, a longer record.
    let redpine = [0x21, 2, 0x0c, 0, 0x00, 0x00, 0x20, 4, 0x1b, 0x04, 0x16, 0x91, 0xff];
    assert_eq!(identify(&mut card(&redpine)), Ok(Card { vendor: 0x041b, device: 0x9116 }));
    let broadcom = [0x15, 3, 1, 1, 0, 0x20, 6, 0xd0, 0x02, 0xe8, 0xaa, 9, 9, 0xff];
    assert_eq!(identify(&mut card(&broadcom)), Ok(Card { vendor: 0x02d0, device: 0xaae8 }));
}

#[test]
fn gives_up_in_time() {
    let mut none = FakeCard { asleep: u32::MAX, ..card(&[]) };
    assert_eq!(identify(&mut none), Err(Error::NoAnswer));
    assert!(none.waited <= 1000);
    let mut slow = FakeCard { starting: u32::MAX, ..card(&[]) };
    assert_eq!(identify(&mut slow), Err(Error::NotReady));
    assert!(slow.waited <= 2000);
    let mut memory_card = FakeCard { ocr: 0x00ff_8000, ..card(&[]) };
    assert_eq!(identify(&mut memory_card), Err(Error::NotSdio));
}

#[test]
fn damaged_descriptions_end() {
    assert_eq!(identify(&mut card(&[0xff])), Err(Error::NoName));
    assert_eq!(identify(&mut card(&[0x20, 2, 1, 1, 0xff])), Err(Error::NoName)); // too short
    assert_eq!(identify(&mut card(&[0x15, 0xff])), Err(Error::NoName));
    assert_eq!(identify(&mut card(&[])), Err(Error::NoName)); // fillers for ever
    let mut wild = card(&[]);
    wild.memory[9..12].copy_from_slice(&[0xff, 0xff, 0xff]);
    assert_eq!(identify(&mut wild), Err(Error::NoName));
    let mut end = card(&[]);
    end.memory[9..12].copy_from_slice(&[0xfe, 0xff, 0x01]);
    end.memory[0x1fffe..].copy_from_slice(&[0x20, 9]);
    assert_eq!(identify(&mut end), Err(Error::NoName));
}

#[test]
fn an_error_at_any_moment_is_reported() {
    let good = [0x20, 4, 0x1b, 0x04, 0x16, 0x91, 0xff];
    let mut all = card(&good);
    identify(&mut all).unwrap();
    for at in 1..=all.commands {
        let mut bad = FakeCard { fail_at: Some((at, Error::Damaged)), ..card(&good) };
        assert_eq!(identify(&mut bad), Err(Error::Damaged), "at command {at}");
    }
}
