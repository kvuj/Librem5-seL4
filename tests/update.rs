//! Receiving a new system, as tools/update.py sends it:
//! rustc --edition 2021 --test -O tests/update.rs -o build/update-test && build/update-test
#[path = "../src/update.rs"]
#[allow(dead_code)]
mod update;
use std::process::Command;
use std::sync::atomic::Ordering::Relaxed;
use update::{Header, Receiver, State};

fn system() -> Vec<u8> { (0..100_001u32).map(|i| (i * 7 + i / 300) as u8).collect() }

/// What the script sends first.
fn announcement() -> Vec<u8> {
    let program = "import sys; sys.path.insert(0, 'tools'); import update\n\
                   sys.stdout.buffer.write(update.announcement(bytes((i * 7 + i // 300) & 255 for i in range(100001))))";
    let output = Command::new("python3").args(["-c", program]).output().unwrap();
    assert!(output.status.success());
    output.stdout
}

#[test]
fn it_arrives_in_pieces_of_any_size() {
    let (system, head) = (system(), announcement());
    for size in [1, 2, 3, 23, 24, 25, 511, 512, 16384] {
        let (header, mut receiver, mut memory) = (Header::default(), Receiver::default(), vec![0; 120_000]);
        // A terminal may send text back that came from the phone, and half an announcement.
        let noise = [b"storage: ready\r\n\0L5OS new sys", &head[..10], &head[..]].concat();
        for part in noise.chunks(size) { receiver.take(&header, &mut memory, part, |_| {}); }
        assert_eq!((header.state(), header.size.load(Relaxed)), (State::Announced, 100_001));
        receiver.take(&header, &mut memory, b"too early", |_| {});
        header.change(State::Announced, State::Coming);
        for part in system.chunks(size) { receiver.take(&header, &mut memory, part, |_| {}); }
        receiver.take(&header, &mut memory, b"too late", |_| {});
        assert_eq!(header.state(), State::Arrived);
        assert!(memory[..system.len()] == system && memory[system.len()..].iter().all(|byte| *byte == 0));
        // After an error the next one works.
        header.change(State::Arrived, State::Nothing);
        for part in head.chunks(size) { receiver.take(&header, &mut memory, part, |_| {}); }
        assert_eq!(header.state(), State::Announced);
    }
}

#[test]
fn a_lost_connection_is_forgotten() {
    let (system, head) = (system(), announcement());
    let (header, mut receiver, mut memory) = (Header::default(), Receiver::default(), vec![0; 120_000]);
    for keep in [0, 100, 99_999] {
        receiver.take(&header, &mut memory, &head, |_| {});
        if keep > 0 { header.change(State::Announced, State::Coming); }
        receiver.take(&header, &mut memory, &system[..keep], |_| {});
        header.forget();
        receiver = Receiver::default();
        assert_eq!(header.state(), State::Nothing);
    }
    receiver.take(&header, &mut memory, &head, |_| {});
    header.change(State::Announced, State::Coming);
    receiver.take(&header, &mut memory, &system, |_| {});
    assert!(header.state() == State::Arrived && memory[..system.len()] == system);
    header.forget(); // `storage` works on it, so nothing changes
    assert_eq!(header.state(), State::Arrived);
}

#[test]
fn a_wrong_size_does_no_harm() {
    // `storage` refuses these, but this program must not trust that.
    for size in [0, 200_000, u32::MAX] {
        let mut head = announcement();
        head[16..20].copy_from_slice(&size.to_le_bytes());
        let (header, mut receiver, mut memory) = (Header::default(), Receiver::default(), vec![0; 1000]);
        receiver.take(&header, &mut memory, &head, |_| {});
        header.change(State::Announced, State::Coming);
        receiver.take(&header, &mut memory, &[1; 5000], |_| {});
        assert_eq!(header.state(), State::Arrived);
    }
}

#[test]
fn lines_are_commands_and_systems_still_arrive() {
    let (system, head) = (system(), announcement());
    for size in [1, 7, 64, 16384] {
        let (header, mut receiver, mut memory) = (Header::default(), Receiver::default(), vec![0; 120_000]);
        let mut lines: Vec<String> = vec![];
        let long = "x".repeat(5000);
        let all = [format!("1 state\n\n2 ask gui type a b\n{long}\n3 log\n").as_bytes(), &head[..]].concat();
        for part in all.chunks(size) { receiver.take(&header, &mut memory, part, |line| lines.push(line.to_string())); }
        for wanted in ["1 state", "2 ask gui type a b", "3 log"] { assert_eq!(lines.iter().filter(|line| line.trim() == wanted).count(), 1, "{wanted} {size}"); }
        assert!(lines.iter().all(|line| line.len() < 1000));
        assert_eq!(header.state(), State::Announced);
        header.change(State::Announced, State::Coming);
        let before = lines.len();
        for part in system.chunks(size) { receiver.take(&header, &mut memory, part, |line| lines.push(line.to_string())); }
        assert_eq!((header.state(), lines.len()), (State::Arrived, before), "a system has no commands in it");
        assert!(memory[..system.len()] == system);
    }
}
