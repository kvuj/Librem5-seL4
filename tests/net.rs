//! rustc --edition 2021 --test -O tests/net.rs -o build/net-test && build/net-test
//! The last test needs QEMU, whose own network stack answers, and the internet: run it with --ignored.
#[path = "../src/net.rs"]
#[allow(dead_code)]
mod net;
#[path = "server.rs"]
mod server;
#[path = "../src/wpa.rs"]
#[allow(dead_code)]
mod wpa;
use net::{Net, Step};
use server::*;

/// Let time pass, in steps of 10 ms; the way there and back takes 40 ms.
fn run(net: &mut Net, server: &mut Server, from: u64, to: u64) -> Option<(u64, u64)> {
    let mut way: Vec<(u64, Vec<u8>)> = vec![];
    let mut time = None;
    for now in (from..to).step_by(10) {
        server.now = now;
        if let Some(packet) = net.next(now) {
            server.now += 20;
            way.extend(server.answer(packet).map(|answer| (now + 40, answer)));
        }
        while way.first().is_some_and(|(at, _)| *at <= now) {
            assert!(net.receive(&way.remove(0).1, now).is_none());
        }
        time = net.time.take().or(time);
    }
    time
}

#[test]
fn address_and_time() {
    for option_42 in [false, true] {
        for era in [0, 1 << 29] { // also in 2043, when the seconds have begun again
            let mut server = Server { option_42, era, ..Server::new() };
            let mut net = Net::new(PHONE, b"secret", 5000);
            assert!(!net.is_ready());
            let (utc, at) = run(&mut net, &mut server, 5000, 6000).unwrap();
            assert!(utc.abs_diff((UTC + era) * 1000 + at) <= 1, "{utc} {at}");
            assert_eq!((net.address, net.is_ready(), net.step), (US, true, Step::Rest));
            let mut want = vec!["discover", "request", "who has the router", "name", "time"];
            if option_42 { want.remove(3); }
            assert_eq!(server.log, want);
            // The address again after half an hour, the time after 6 hours.
            server.log.clear();
            let hours = 6 * 3_600_000 + 10_000;
            assert!(run(&mut net, &mut server, 6000, hours).is_some());
            assert_eq!(server.log.iter().filter(|w| **w == "renew").count(), 12);
            assert_eq!(server.log.iter().filter(|w| **w == "time").count(), 1);
        }
    }
}

#[test]
fn silence_and_refusal() {
    let mut server = Server { silent: true, ..Server::new() };
    let mut net = Net::new(PHONE, b"", 0);
    assert_eq!(run(&mut net, &mut server, 0, 60_000), None);
    assert!((8..12).contains(&server.log.len()), "{}", server.log.len()); // it goes on, but not too often
    server.silent = false;
    assert!(run(&mut net, &mut server, 60_000, 75_000).is_some());
    // The server does not want to renew it: begin anew.
    server.refuse = true;
    run(&mut net, &mut server, 75_000, 1_900_000);
    assert!(!net.is_ready());
    server.refuse = false;
    assert!(run(&mut net, &mut server, 1_900_000, 1_920_000).is_some());
    // Nobody answers the renewal: the address is given back.
    server.silent = true;
    run(&mut net, &mut server, 1_920_000, 3_800_000);
    assert_eq!((net.is_ready(), net.address), (false, [0; 4]));
}

#[test]
fn neighbours_get_an_answer() {
    let mut server = Server::new();
    let mut net = Net::new(PHONE, b"", 0);
    let ask = |target: [u8; 4]| [&[255; 6][..], &ROUTER, &[8, 6, 0, 1, 8, 0, 6, 4, 0, 1], &ROUTER, &GATE, &[0; 6], &target, &[0; 18]].concat();
    assert!(net.receive(&ask([0; 4]), 0).is_none()); // no address yet
    run(&mut net, &mut server, 0, 1000);
    let answer = net.receive(&ask(US), 1000).unwrap().to_vec();
    assert_eq!((&answer[..6], server.answer(&answer)), (&ROUTER[..], None));
    assert_eq!(server.log.last(), Some(&"we are here"));
    assert!(net.receive(&ask(GATE), 1000).is_none());
}

/// The user's server for names is asked instead of the network's, also after a change.
#[test]
fn another_server_for_names() {
    let mut server = Server { option_42: false, ..Server::new() };
    let mut net = Net::new(PHONE, b"", 0);
    net.use_names([9, 9, 9, 9]);
    while !net.is_ready() {
        let packet = net.next(0).unwrap().to_vec();
        let answer = server.answer(&packet).unwrap();
        net.receive(&answer, 0);
    }
    let from_network = { net.use_names([0; 4]); net.names };
    assert!(from_network != [0; 4] && from_network != [9; 4]);
    net.use_names([9, 9, 9, 9]);
    let ask = net.next(0).unwrap().to_vec(); // who takes it?
    assert_eq!(ask[38..42], net.router);
    let answer = server.answer(&ask).unwrap();
    net.receive(&answer, 0);
    let packet = net.next(0).unwrap();
    assert_eq!((&packet[30..34], &packet[36..38]), (&[9; 4][..], &[0, 53][..]));
}

/// Changed, false and random packets: no wrong time, and it never stops working.
#[test]
fn bad_packets() {
    std::panic::set_hook(Box::new(|_| {}));
    let mut seed = 1u64;
    let mut next = move |n: usize| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as usize % n };
    for round in 0..3000 {
        let mut server = Server { option_42: round % 2 == 0, ..Server::new() };
        let mut net = Net::new(PHONE, &[round as u8], 0);
        for now in (0..12_000).step_by(100) {
            server.now = now;
            let Some(packet) = net.next(now).map(|p| p.to_vec()) else { continue };
            // Changed answers may lead it to other places than this strict server expects.
            let Ok(good) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| server.answer(&packet))) else { break };
            let Some(good) = good else { continue };
            for _ in 0..next(4) {
                let mut bad = good.clone();
                for _ in 0..1 + next(3) { let at = next(bad.len()); bad[at] = next(256) as u8; }
                bad.truncate(bad.len() - next(3) * next(30));
                if next(2) == 0 && bad.len() > 42 && bad[12..14] == [8, 0] { // with the right sums, as an attacker would
                    let (data, ports) = (bad[42..].to_vec(), (u16::from_be_bytes([good[34], good[35]]), u16::from_be_bytes([good[36], good[37]])));
                    bad = udp(good[26..30].try_into().unwrap(), good[30..34].try_into().unwrap(), ports, &data, PHONE);
                }
                net.receive(&bad, now);
            }
            if net.address != [0; 4] && net.address != US { break } // it was given another one: fine, but this server is strict
            if server.log.len() > 40 { break }
            if let Some((utc, _)) = net.time { assert!(utc >= 1_767_225_600_000); break }
            // An attacker who sees the packets can give wrong names and ways, which is why only the time is believed at all.
            if next(3) > 0 { break }
        }
    }
    let _ = std::panic::take_hook();
    // Another number than the one that was asked: not our answer.
    let mut server = Server { option_42: true, ..Server::new() };
    let mut net = Net::new(PHONE, b"", 0);
    while net.time.is_none() {
        let Some(packet) = net.next(0) else { panic!() };
        let Some(answer) = server.answer(packet) else { panic!() };
        if server.log.last() == Some(&"time") {
            for bit in 0..64 {
                let mut data = answer[42..90].to_vec();
                data[24 + bit / 8] ^= 1 << (bit % 8);
                net.receive(&udp(CLOCK, US, (123, u16::from_be_bytes([answer[36], answer[37]])), &data, PHONE), 0);
                assert!(net.time.is_none());
            }
            for (at, value) in [(0, 0x23), (0, 0xe4), (1, 0), (1, 16), (40, 0x80)] { // a client, no clock, no level, year 1968
                let mut data = answer[42..90].to_vec();
                data[at] = value;
                net.receive(&udp(CLOCK, US, (123, u16::from_be_bytes([answer[36], answer[37]])), &data, PHONE), 0);
                assert!(net.time.is_none(), "{at} {value}");
            }
        }
        net.receive(&answer, 0);
    }
    assert!(net.time.is_some());
}

/// QEMU's user network is a complete one, made by others: the real internet behind a small router.
#[test]
#[ignore]
fn the_real_internet() {
    use std::{net::UdpSocket, process::{Command, Stdio}, time::*};
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let ours = socket.local_addr().unwrap().port();
    let theirs = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut qemu = Command::new("qemu-system-aarch64")
        .args(["-M", "none", "-display", "none", "-monitor", "none", "-serial", "none", "-netdev", "user,id=u", "-netdev", "hubport,hubid=1,id=a,netdev=u"])
        .args(["-netdev", &format!("dgram,id=d,local.type=inet,local.host=127.0.0.1,local.port={theirs},remote.type=inet,remote.host=127.0.0.1,remote.port={ours}")])
        .args(["-netdev", "hubport,hubid=1,id=b,netdev=d"]).stdin(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(700));
    socket.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let (start, mut buffer) = (Instant::now(), [0; 2048]);
    let mut net = Net::new([0x52, 0x54, 0, 1, 2, 3], b"test", 0);
    let result = loop {
        let now = start.elapsed().as_millis() as u64;
        if let Some(packet) = net.next(now) { socket.send_to(packet, ("127.0.0.1", theirs)).unwrap(); }
        if let Ok(length) = socket.recv(&mut buffer) {
            if let Some(answer) = net.receive(&buffer[..length], start.elapsed().as_millis() as u64) { socket.send_to(answer, ("127.0.0.1", theirs)).unwrap(); }
        }
        if net.time.is_some() || now > 30_000 { break net.time }
    };
    qemu.kill().unwrap();
    qemu.wait().unwrap();
    println!("address {:?}, step {:?}", net.address, net.step);
    let (utc, at) = result.expect("no time");
    let computer = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64 - start.elapsed().as_millis() as i64;
    println!("difference to this computer: {} ms", utc as i64 - at as i64 - computer);
    assert!((utc as i64 - at as i64 - computer).abs() < 3000);
}
