//! QEMU only: pretends to find a Wi-Fi card and networks, and to join them, to try the settings.
//! The password of all of them is "password", and the internet says that it is 12:07 UTC. If QEMU has a
//! network card (virtio), packets of the maps program really go there.
#![no_std]
#![no_main]

use l5os::brcm::{Chip, ID};
use l5os::mmio::Regs;
use l5os::net::{Net, FRAME};
use l5os::rt::{delay_ms, notify, now_us};
use l5os::tcp::PACKET;
use l5os::{packets, pd};
use core::sync::atomic::{fence, Ordering::SeqCst};
use l5os::scan::{insert, Network};
use l5os::wifi::{letters, shared, About, Link, Stage, State, NETWORKS, TEST_CARD};
use l5os::wpa::{key, Security};

const GUI: usize = 0;
const MAPS: usize = 2;
const UTC: u64 = 1_798_114_020_000; // 24 December 2026, 12:07

/// The network card: two queues with a buffer for each entry.
struct Card {
    regs: Regs,
    seen: [u16; 2],
    net: Net,
}

const DMA: usize = 0x9150_0000; // not cached
const ENTRIES: usize = 16;
const BUFFER: usize = 2048;
const HEAD: usize = 12; // before each packet

/// Queue 0 is for arriving packets, 1 for our own: its descriptors, both rings, and its buffers.
fn places(queue: usize) -> [usize; 4] {
    let page = DMA + queue * 0x1000;
    [page, page + 0x400, page + 0x800, DMA + 0x4000 + queue * ENTRIES * BUFFER]
}

unsafe fn put<T>(addr: usize, v: T) {
    (addr as *mut T).write_volatile(v)
}

impl Card {
    fn find() -> Option<Card> {
        let regs = (0..8).map(|i| Regs(0x0a00_3000 + i * 0x200)).find(|regs| regs.read(8) == 1)?;
        regs.write(0x70, 0);
        regs.write(0x70, 3);
        regs.write(0x24, 0);
        regs.write(0x20, 1 << 5); // it has an address
        regs.write(0x24, 1);
        regs.write(0x20, 1);
        regs.write(0x70, 11);
        for queue in 0..2 {
            let [table, avail, used, buffers] = places(queue);
            regs.write(0x30, queue as u32);
            regs.write(0x38, ENTRIES as u32);
            for (reg, addr) in [(0x80, table), (0x90, avail), (0xa0, used)] {
                regs.write(reg, addr as u32);
                regs.write(reg + 4, 0);
            }
            for i in 0..ENTRIES {
                unsafe {
                    put(table + i * 16, (buffers + i * BUFFER) as u64);
                    put(table + i * 16 + 8, BUFFER as u32);
                    put(table + i * 16 + 12, if queue == 0 { 2u32 } else { 0 });
                    put(avail + 4 + i * 2, i as u16);
                }
            }
            regs.write(0x44, 1);
        }
        unsafe { put(places(0)[1] + 2, ENTRIES as u16) };
        fence(SeqCst);
        regs.write(0x70, 15);
        regs.write(0x50, 0);
        let mac = core::array::from_fn(|i| unsafe { ((regs.0 + 0x100 + i) as *const u8).read_volatile() });
        Some(Card { regs, seen: [0; 2], net: Net::new(mac, b"", now_us() / 1000) })
    }

    fn send(&mut self, parts: [&[u8]; 2]) {
        let [table, avail, _, buffers] = places(1);
        let i = self.seen[1] as usize % ENTRIES;
        let mut length = HEAD;
        unsafe {
            for byte in 0..HEAD { put(buffers + i * BUFFER + byte, 0u8) }
            for part in parts {
                for &byte in part { put(buffers + i * BUFFER + length, byte); length += 1 }
            }
            put(table + i * 16 + 8, length as u32);
            fence(SeqCst);
            self.seen[1] = self.seen[1].wrapping_add(1);
            put(avail + 2, self.seen[1]);
        }
        fence(SeqCst);
        self.regs.write(0x50, 1);
        while unsafe { ((places(1)[2] + 2) as *const u16).read_volatile() } != self.seen[1] {}
    }

    /// Do what is due. Returns how many packets there were for the maps program, or None if nothing happened.
    fn work(&mut self) -> Option<u32> {
        let now = now_us() / 1000;
        let mut out = [0; 600];
        if let Some(packet) = self.net.next(now) {
            let length = packet.len();
            out[..length].copy_from_slice(packet);
            self.send([&out[..length], &[]]);
        }
        let mut packet = [0; PACKET];
        let length = packets::shared().out.pop(&mut packet);
        if length > 0 {
            match self.net.carry(&packet[..length], now) {
                Some(Ok(head)) => self.send([&head, &packet[..length]]),
                Some(Err(question)) => {
                    let length = question.len();
                    out[..length].copy_from_slice(question);
                    self.send([&out[..length], &[]]);
                }
                None => {}
            }
            return Some(0);
        }
        let [_, avail, used, buffers] = places(0);
        if unsafe { ((used + 2) as *const u16).read_volatile() } == self.seen[0] {
            return None;
        }
        fence(SeqCst);
        let slot = used + 4 + self.seen[0] as usize % ENTRIES * 8;
        let (id, length) = unsafe { ((slot as *const u32).read_volatile() as usize, ((slot + 4) as *const u32).read_volatile() as usize) };
        let mut frame = [0; PACKET + FRAME];
        let length = length.saturating_sub(HEAD).min(frame.len());
        for (i, byte) in frame[..length].iter_mut().enumerate() {
            *byte = unsafe { ((buffers + id * BUFFER + HEAD + i) as *const u8).read_volatile() };
        }
        self.seen[0] = self.seen[0].wrapping_add(1);
        unsafe {
            put(avail + 4 + (self.seen[0].wrapping_sub(1) as usize % ENTRIES) * 2, id as u16);
            fence(SeqCst);
            put(avail + 2, self.seen[0].wrapping_add(ENTRIES as u16));
        }
        fence(SeqCst);
        self.regs.write(0x50, 0);
        if let Some(packet) = self.net.is_for_program(&frame[..length]) {
            packets::shared().into.push(packet);
            return Some(1);
        }
        if let Some(answer) = self.net.receive(&frame[..length], now) {
            let length = answer.len();
            out[..length].copy_from_slice(answer);
            self.send([&out[..length], &[]]);
        }
        Some(0)
    }

    /// As the real driver does: look for packets for a while, then wake the maps program.
    fn serve(&mut self, wanted: impl Fn(&Card) -> bool, time: u64) {
        let end = now_us() + time * 1000;
        let mut passed = 0;
        while wanted(self) && now_us() < end {
            match self.work() {
                Some(count) => passed += count,
                None if passed > 0 => break,
                None => {}
            }
        }
    }
}

#[derive(Default)]
struct Done {
    searches: u32,
    joins: u32,
    card: Option<Card>,
}

fn notified(done: &mut Done, ch: usize) {
    if ch == MAPS {
        if let Some(card) = &mut done.card {
            // Send first, and wait only if it is asked for.
            while card.work().is_some() {}
            card.serve(|_| packets::shared().is_waiting(), 250);
        }
        if packets::shared().is_waiting() {
            packets::shared().set_waiting(false);
            notify(MAPS);
        }
        return;
    }
    if !shared().wanted() {
        shared().set_link(Link::None, [0; 4]);
        packets::shared().set_addresses([0; 4], [0; 4]);
        shared().set_networks(&[None; NETWORKS]);
        shared().set_state(State::Off);
        return notify(GUI);
    }
    if let (Link::Connected, address) = shared().link() {
        show(&mut done.card, address);
    }
    let started = shared().state() == State::Off;
    if started {
        shared().set_state(State::Searching);
        notify(GUI);
        delay_ms(500);
        shared().set_chip(Chip { id: ID, revision: 2, memory: 1 << 20 });
        shared().set_state(State::Found(TEST_CARD));
    }
    let (searches, joins) = (shared().searches(), shared().joins());
    if started || searches != done.searches {
        search(searches != done.searches);
    }
    if started || joins != done.joins {
        join(&mut done.card);
    }
    (done.searches, done.joins) = (searches, joins);
}

/// About the connection, and which server for names is used.
fn show(card: &mut Option<Card>, address: [u8; 4]) {
    let mut about = About { other: [2, 0, 0, 0, 0, 1], mask: [255, 255, 255, 0], router: [10, 0, 2, 2], names: [10, 0, 2, 3], channel: 48, signal: -50, pmf: true, rate: 1733, ..shared().about() };
    if let Some(card) = card {
        card.net.use_names(shared().names());
        (about.mask, about.router, about.names) = (card.net.mask, card.net.router, card.net.names);
        packets::shared().set_addresses(address, about.names);
    } else if shared().names() != [0; 4] {
        about.names = shared().names();
    }
    if about != shared().about() {
        shared().set_about(&about);
        notify(GUI);
    }
}

fn search(again: bool) {
    shared().set_stage(Stage::Searching);
    notify(GUI);
    delay_ms(500);
    let mut list = [None; NETWORKS];
    let mut hear = |text: &[u8], signal, security| {
        let mut name = [0; 32];
        name[..text.len()].copy_from_slice(text);
        insert(&mut list, Network { name, signal, channel: 6, spec: 0, security, pmf: matches!(security, Security::Wpa3 | Security::Both), address: [0; 6] });
    };
    hear(b"Cafe", -71, Security::Open);
    hear(b"Test network", -80, Security::Wpa2);
    hear(b"Test network", -50, Security::Wpa2);
    hear("A long name with \u{fc} in it: 32 B".as_bytes(), -62, Security::Other);
    hear(b"Safe one", -85, Security::Wpa3);
    if again {
        hear(b"New one", -40, Security::Wpa2Mixed);
        hear(b"Both kinds", -90, Security::Both);
    }
    shared().set_networks(&list);
    shared().set_stage(Stage::Ready);
    notify(GUI);
}

fn join(card: &mut Option<Card>) {
    let Some(target) = shared().target() else {
        shared().set_link(Link::None, [0; 4]);
        return notify(GUI);
    };
    shared().set_link(Link::Joining, [0; 4]);
    notify(GUI);
    delay_ms(500);
    let is_near = shared().networks().any(|network| network.name == target.name);
    let link = match is_near {
        false => Link::NotFound,
        true if match target.security {
            Security::Open => true,
            Security::Wpa3 => target.secret() == b"password",
            _ => target.secret() == key(b"password", letters(&target.name)),
        } => Link::Connected,
        true => Link::WrongPassword,
    };
    shared().set_link(link, if link == Link::Connected { [10, 0, 2, 15] } else { [0; 4] });
    if link == Link::Connected {
        shared().set_time(UTC, now_us() / 1000);
        packets::shared().set_time(UTC, now_us() / 1000);
        *card = card.take().or_else(Card::find);
        if let Some(card) = card {
            card.serve(|card| !card.net.is_ready(), 3000);
            packets::shared().set_addresses(card.net.address, card.net.names);
        }
        let mut random = [0; 32];
        random.as_chunks_mut().0.iter_mut().for_each(|part| *part = now_us().to_le_bytes());
        shared().set_about(&About { own: shared().address(Some(&target), random).unwrap_or([0, 1, 2, 3, 4, 5]), ..About::default() });
        show(card, shared().link().1);
    }
    notify(GUI);
}

pd!(Done::default, notified);
