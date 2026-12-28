//! TCP and names, with a server that is simulated here, and a way there that loses, repeats and swaps packets.
#[path = "../src/net.rs"]
#[allow(dead_code)]
mod net;
#[path = "../src/tcp.rs"]
mod tcp;
#[path = "../src/wpa.rs"]
#[allow(dead_code)]
mod wpa;
mod tls {
    pub trait Stream {
        fn write(&mut self, data: &[u8]) -> Option<()>;
        fn read(&mut self, out: &mut [u8]) -> Option<usize>;
    }
}

use net::sum;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
use tcp::{look_up, Link, Memory, Tcp, PACKET};
use tls::Stream;

const OWN: [u8; 4] = [10, 0, 2, 15];
const SERVER: [u8; 4] = [93, 184, 215, 14];
const NAMES: [u8; 4] = [10, 0, 2, 3];

/// The server sends `data` after it has got `question`.
struct World {
    now: u64,
    way: VecDeque<(u64, Vec<u8>)>, // to us, and when it is there
    seed: u32,
    trouble: u32, // of 100 packets, so many get lost, and so many come late or twice
    data: Vec<u8>,
    question: Vec<u8>,
    heard: Vec<u8>,
    theirs: u32, // the number of the first byte of `data`
    ours: u32,   // the number of the next byte from us
    known: usize, // we have so many of `data`
    sent: usize,
    window: usize,
    resend: u64,
    broken: bool,
    over: usize, // data that went beyond the room that we had
}

#[derive(Clone)]
struct Net(Rc<RefCell<World>>);

fn world(data: Vec<u8>, trouble: u32, seed: u32) -> Net {
    let question = (0..2000).map(|i| i as u8).collect();
    Net(Rc::new(RefCell::new(World {
        now: 5, way: VecDeque::new(), seed, trouble, data, question, heard: vec![], theirs: 0xffff_f000, ours: 0,
        known: 0, sent: 0, window: 0, resend: 0, broken: false, over: 0,
    })))
}

fn packet(kind: u8, from: [u8; 4], mut content: Vec<u8>) -> Vec<u8> {
    let mut head = vec![0x45, 0, 0, 0, 0, 0, 0x40, 0, 60, kind, 0, 0];
    head.extend(from); head.extend(OWN);
    head[2..4].copy_from_slice(&(20 + content.len() as u16).to_be_bytes());
    let check = sum(&[&head]); head[10..12].copy_from_slice(&check.to_be_bytes());
    let at = if kind == 6 { 16 } else { 6 };
    let check = sum(&[&from, &OWN, &[0, kind], &(content.len() as u16).to_be_bytes(), &content]);
    content[at..at + 2].copy_from_slice(&check.to_be_bytes());
    head.extend(content); head
}

impl World {
    fn chance(&mut self) -> bool {
        self.seed = self.seed.wrapping_mul(1103515245).wrapping_add(12345);
        (self.seed >> 16) % 100 < self.trouble
    }
    fn arrive(&mut self, packet: Vec<u8>) {
        if self.chance() { return }
        let late = if self.chance() { 35 } else { 0 };
        if self.chance() { self.way.push_back((self.now + 60, packet.clone())) }
        self.way.push_back((self.now + 20 + late, packet));
    }
    fn send(&mut self, flags: u8, number: u32, data: &[u8]) {
        let mut out = vec![];
        for v in [443u16, 0x8000 + 77] { out.extend(v.to_be_bytes()) }
        out.extend(number.to_be_bytes()); out.extend(self.ours.to_be_bytes());
        out.extend([5 << 4, flags, 0xff, 0xff, 0, 0, 0, 0]); out.extend(data);
        let packet = packet(6, SERVER, out); self.arrive(packet);
    }
    fn go_on(&mut self) {
        if self.heard.len() < self.question.len() { return }
        if self.now > self.resend { self.sent = self.known; self.resend = self.now + 200 }
        while self.sent < self.data.len() && self.sent < self.known + self.window.min(30_000) {
            let end = (self.sent + 1360).min(self.data.len()).min(self.known + self.window);
            let part = self.data[self.sent..end].to_vec();
            self.send(16, self.theirs.wrapping_add(self.sent as u32), &part); self.sent = end;
        }
        if self.known == self.data.len() && self.sent == self.known && self.resend == self.now + 200 || self.sent == self.data.len() && self.known == self.sent {
            self.send(17, self.theirs.wrapping_add(self.sent as u32), &[]); self.resend = self.now + 200; self.sent += 0;
        }
    }
}

impl Link for Net {
    fn addresses(&self) -> ([u8; 4], [u8; 4]) { (OWN, NAMES) }
    fn now(&mut self) -> u64 { self.0.borrow_mut().now += 1; self.0.borrow().now }
    fn send(&mut self, packet: &[u8]) {
        let mut w = self.0.borrow_mut();
        assert_eq!((packet.len(), sum(&[&packet[..20]])), (u16::from_be_bytes([packet[2], packet[3]]) as usize, 0));
        let (content, kind) = (&packet[20..], packet[9]);
        assert_eq!(sum(&[&packet[12..20], &[0, kind], &(content.len() as u16).to_be_bytes(), content]), 0);
        if w.chance() { return }
        if kind == 17 {
            assert_eq!((&packet[16..20], &content[2..4]), (&NAMES[..], &[0, 53][..]));
            let mut answer = vec![0, 53, content[0], content[1], 0, 0, 0, 0];
            let mut data = content[8..].to_vec(); data[2] = 0x81; data[7] = 2;
            data.extend([0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 2, 0xc0, 12]); // another name for it
            data.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4]); data.extend(SERVER);
            answer.extend(data); let length = answer.len() as u16; answer[4..6].copy_from_slice(&length.to_be_bytes());
            let answer = self::packet(17, NAMES, answer); return w.arrive(answer);
        }
        let word = |at: usize| u32::from_be_bytes(content[at..at + 4].try_into().unwrap());
        let data = &content[(content[12] >> 4) as usize * 4..];
        w.window = u16::from_be_bytes([content[14], content[15]]) as usize;
        match content[13] {
            2 => { w.ours = word(4).wrapping_add(1); let n = w.theirs.wrapping_sub(1); w.send(18, n, &[]) }
            f if f & 4 != 0 => w.broken = true,
            _ => {
                let known = word(8).wrapping_sub(w.theirs) as usize;
                if known <= w.data.len() + 1 && known > w.known { w.known = known.min(w.data.len()); w.resend = w.now + 200; w.sent = w.sent.max(w.known) }
                if !data.is_empty() {
                    if word(4) == w.ours { w.ours = w.ours.wrapping_add(data.len() as u32); w.heard.extend(data) }
                    let n = w.theirs.wrapping_add(w.sent as u32); w.send(16, n, &[]);
                }
            }
        }
    }
    fn receive(&mut self, out: &mut [u8; PACKET]) -> usize {
        let mut w = self.0.borrow_mut();
        w.now += 1; w.go_on();
        let now = w.now;
        let Some(i) = w.way.iter().position(|(at, _)| *at <= now) else { w.now += 4; return 0 };
        let (_, packet) = w.way.remove(i).unwrap();
        out[..packet.len()].copy_from_slice(&packet); packet.len()
    }
}

#[test]
fn everything_arrives_in_order() {
    let data: Vec<u8> = (0..400_000u32).map(|i| (i * i >> 9) as u8).collect();
    for (trouble, seed) in [(0, 1)].into_iter().chain((1..40).map(|seed| (seed % 12, seed * 77))) {
        let net = world(data.clone(), trouble, seed);
        let mut memory = Box::new(Memory::NEW);
        let mut tcp = Tcp::connect(net.clone(), &mut memory, SERVER, 443, [77, 0xffff_fffe]).unwrap();
        let question = net.0.borrow().question.clone();
        tcp.write(&question).unwrap();
        let (mut all, mut part, mut step) = (vec![], vec![0; 9000], 0);
        while let Some(count) = tcp.read(&mut part[..1 + step * 331 % 9000]) {
            all.extend_from_slice(&part[..count]); step += 1;
            if step % 50 == 0 { net.0.borrow_mut().now += 100 } // we are busy with something else
        }
        assert!(all == data, "trouble {trouble}, seed {seed}: {} bytes", all.len());
        assert_eq!(net.0.borrow().heard, question);
        assert_eq!(net.0.borrow().over, 0);
        drop(tcp);
        assert!(trouble > 0 || net.0.borrow().broken); // the server knows that we have gone
    }
}

#[test]
fn a_server_that_is_not_there() {
    let net = world(vec![], 100, 1);
    assert!(Tcp::connect(net.clone(), &mut Box::new(Memory::NEW), SERVER, 443, [77, 5]).is_none());
    assert!(net.0.borrow().now < 20_000);
}

#[test]
fn names() {
    for seed in 1..20 {
        let mut net = world(vec![], 10, seed);
        assert_eq!(look_up(&mut net, &mut Box::new(Memory::NEW), "vector.example.org", 0x1234_5678), Some(SERVER));
    }
    let mut net = world(vec![], 0, 1);
    for name in ["", ".", "a..b", &"x".repeat(64), &"abc.".repeat(40)] {
        assert_eq!(look_up(&mut net, &mut Box::new(Memory::NEW), name, 7), None);
    }
}

#[test]
fn packets_of_others_are_ignored() {
    let net = world(vec![1, 2, 3], 0, 1);
    let mut memory = Box::new(Memory::NEW);
    let mut tcp = Tcp::connect(net.clone(), &mut memory, SERVER, 443, [77, 5]).unwrap();
    net.0.borrow_mut().question.clear();
    let mut wrong = packet(6, [1, 2, 3, 4], vec![0; 20]);
    for i in 0..wrong.len() { wrong[i] ^= 0x55; net.0.borrow_mut().way.push_front((0, wrong.clone())) }
    for length in 0..40 { net.0.borrow_mut().way.push_front((0, wrong[..length].to_vec())) }
    let mut out = [0; 9];
    assert_eq!((tcp.read(&mut out), &out[..3]), (Some(3), &[1, 2, 3][..]));
}
