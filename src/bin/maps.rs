//! The maps program: it loads tiles from a server, keeps them in memory, draws them, and asks another
//! server for addresses. All that comes from the internet ends here: this program has no access to
//! files, passwords, the screen or any hardware, only to its pictures and to the queues for packets.
#![no_std]
#![no_main]

use core::cell::RefCell;
use l5os::date::Date;
use l5os::map::{self, Canvas, Lists, Tile, View};
use l5os::maps::{shared, text, State, HEIGHT, PLACES, SEEN, WIDTH};
use l5os::packets;
use l5os::places::{self, Place};
use l5os::rt::{delay_ms, notify, now_us, ticks, wait};
use l5os::tcp::{self, look_up, Link, Tcp, PACKET};
use l5os::tls::{self, Error, Tls};
use l5os::wpa::sha256;
use l5os::{http, pd, println};

const GUI: usize = 0;
const WIFI: usize = 1;

/// Who may say which server is the right one: Mozilla's list, see tools/roots.py.
static ROOTS: &[u8] = include_bytes!("../roots/mozilla.bin");

const SLOTS: usize = 16;
const LARGEST: usize = 2 << 20; // bytes of a tile

/// Zeros at the start. Too large for the program itself.
#[repr(C)]
struct Memory {
    tls: tls::Memory,
    tcp: tcp::Memory,
    raw: [u8; LARGEST],
    unpacked: [u8; LARGEST],
    lists: Lists,
    cover: [f32; (WIDTH + 2) * HEIGHT],
    tiles: [[u8; LARGEST]; SLOTS],
}
const MEMORY: *mut Memory = 0xb000_0000 as *mut Memory;

fn now() -> u64 {
    now_us() / 1000
}

#[derive(Clone, Copy)]
struct Slot {
    tile: Tile,
    length: usize, // 0: nothing
    used: u64,
}

/// Draws when it is time to, also while something is loading.
struct Painter {
    slots: [Slot; SLOTS],
    drawn: Option<(View, (f64, f64))>,
    changed: bool, // there is a new tile
}

impl Painter {
    fn data(&self, i: usize) -> &'static [u8] {
        // Only `keep` changes them, and nobody keeps this while it does.
        unsafe { &(&(*MEMORY).tiles)[i][..self.slots[i].length] }
    }

    fn has(&self, tile: Tile) -> Option<usize> {
        self.slots.iter().position(|slot| slot.length > 0 && slot.tile == tile)
    }

    fn keep(&mut self, tile: Tile, data: &[u8]) {
        let Some(i) = (0..SLOTS).min_by_key(|&i| self.slots[i].used) else { return };
        self.slots[i] = Slot { tile, length: data.len(), used: now() };
        unsafe { (&mut (*MEMORY).tiles)[i][..data.len()].copy_from_slice(data) };
        self.changed = true;
    }

    /// The tile that is missing nearest to the middle of the screen.
    fn missing(&self) -> Option<Tile> {
        let (view, _) = shared().wished().filter(|_| shared().is_open())?;
        let missing = view.tiles(SEEN.0, SEEN.1).filter(|&tile| self.has(tile).is_none());
        missing.min_by(|a, b| a.distance(&view).total_cmp(&b.distance(&view)))
    }

    /// Draw, if the last picture does not do any more.
    fn work(&mut self) {
        const SPARE: f64 = 60.0; // pixels between the borders of the screen and of the picture
        let Some((view, pin)) = shared().wished() else { return };
        let enough = self.drawn.is_some_and(|(drawn, old_pin)| {
            let far = |a: f64, b: f64, all: usize, seen: usize| (a - b).abs() * view.size > (all - seen) as f64 / 2.0 - SPARE;
            drawn.size == view.size && old_pin == pin && !far(drawn.x, view.x, WIDTH, SEEN.0) && !far(drawn.y, view.y, HEIGHT, SEEN.1)
        });
        if enough && !self.changed {
            return;
        }
        (self.drawn, self.changed) = (Some((view, pin)), false);
        let start = now_us();
        let (pixels, cover, lists) = unsafe {
            (core::slice::from_raw_parts_mut(shared().next() as *mut u32, WIDTH * HEIGHT), &mut (*MEMORY).cover, &mut (*MEMORY).lists)
        };
        let mut canvas = Canvas::new(pixels, cover, WIDTH, HEIGHT);
        map::draw(&mut canvas, lists, &view, |tile| {
            let i = self.has(tile)?;
            self.slots[i].used = now();
            Some(self.data(i))
        });
        if pin.0 >= 0.0 {
            let place = |at: f64, middle: f64, all: usize| ((at - middle) * view.size + all as f64 / 2.0) as f32;
            canvas.pin((place(pin.0, view.x, WIDTH), place(pin.1, view.y, HEIGHT)));
        }
        shared().set_ready(&view);
        println!("maps: drawn in {} ms", (now_us() - start) / 1000);
        notify(GUI);
    }
}

/// The way for packets, by the Wi-Fi program.
struct Radio(&'static RefCell<Painter>);

impl Link for Radio {
    fn send(&mut self, packet: &[u8]) {
        packets::shared().out.push(packet);
        notify(WIFI);
    }
    fn receive(&mut self, out: &mut [u8; PACKET]) -> usize {
        self.0.borrow_mut().work();
        let length = packets::shared().into.pop(out);
        if length > 0 {
            return length;
        }
        packets::shared().set_waiting(true);
        notify(WIFI);
        wait();
        packets::shared().into.pop(out)
    }
    fn now(&mut self) -> u64 {
        now()
    }
    fn addresses(&self) -> ([u8; 4], [u8; 4]) {
        packets::shared().addresses()
    }
}

/// A server as the user wrote it: "name:port/path". Without a path it is the usual one.
struct Server<'a> {
    host: &'a str, // with the port
    name: &'a str,
    port: u16,
    path: &'a str,
}

impl Server<'_> {
    fn read<'a>(text: &'a str, usual: &'a str) -> Server<'a> {
        let text = text.trim().trim_start_matches("https://");
        let (host, path) = text.split_at(text.find('/').unwrap_or(text.len()));
        let (name, port) = host.split_once(':').unwrap_or((host, "443"));
        Server { host, name, port: port.parse().unwrap_or(443), path: if path.len() > 1 { path } else { usual } }
    }
}

/// A path that is put together from pieces.
struct Path([u8; 512], usize);

impl Path {
    fn add(&mut self, piece: &str) {
        if let Some(room) = self.0.get_mut(self.1..self.1 + piece.len()) {
            room.copy_from_slice(piece.as_bytes());
            self.1 += piece.len();
        }
    }
    fn number(&mut self, n: u32) {
        if n > 9 {
            self.number(n / 10);
        }
        self.add(core::str::from_utf8(&[b'0' + (n % 10) as u8]).unwrap_or(""));
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0[..self.1]).unwrap_or("")
    }
}

/// A connection that stays open for the next tiles.
struct Line {
    tls: Tls<'static, Tcp<'static, Radio>>,
    host: ([u8; 128], usize),
    own: [u8; 4],
    used: u64,
}

struct Net {
    painter: &'static RefCell<Painter>,
    line: Option<Line>,
    random: [u8; 32],
    pause: u64, // nothing before this time
}

const PAUSE: u64 = 5000;
const LONG_PAUSE: u64 = 60_000; // the server has said no
const IDLE: u64 = 45_000; // servers do not wait much longer

impl Net {
    /// Numbers that nobody can know.
    fn random(&mut self) -> [u8; 32] {
        let seed = packets::shared().seed();
        self.random = sha256(&[b"next", &self.random, &seed, &ticks().to_le_bytes()]);
        sha256(&[b"use", &self.random])
    }

    fn connect(&mut self, server: &Server) -> Result<(), State> {
        self.line = None;
        let (utc, at) = packets::shared().time().ok_or(State::NoTime)?;
        let seconds = (utc + now().saturating_sub(at)) / 1000;
        let date = Date::from_days((seconds / 86400) as i32);
        let days = (date.year as u64 * 100 + date.month as u64) * 100 + date.day as u64;
        let time = ((days * 100 + seconds / 3600 % 24) * 100 + seconds / 60 % 60) * 100 + seconds % 60;

        let start = now();
        let random = self.random();
        let word = |i: usize| u32::from_le_bytes(core::array::from_fn(|n| random[i * 4 + n]));
        // The old line is gone, so nobody uses this memory now.
        let (tls_memory, tcp_memory) = unsafe { (&mut (*MEMORY).tls, &mut (*MEMORY).tcp) };
        let mut radio = Radio(self.painter);
        let address = look_up(&mut radio, tcp_memory, server.name, word(0)).ok_or(State::NoAnswer)?;
        let own = radio.addresses().0;
        let tcp = Tcp::connect(radio, tcp_memory, address, server.port, [word(1), word(2)]).ok_or(State::NoAnswer)?;
        let mut keys = [0; 96];
        keys.as_chunks_mut().0.iter_mut().for_each(|key| *key = self.random());
        let tls = Tls::connect(tcp, tls_memory, server.name, &keys, time, ROOTS).map_err(|error| {
            println!("maps: no connection: {error:?}");
            if error == Error::NotTrusted { State::NotTrusted } else { State::NoAnswer }
        })?;
        println!("maps: connected in {} ms", now() - start);
        let mut host = ([0; 128], server.host.len());
        host.0[..host.1].copy_from_slice(server.host.as_bytes());
        self.line = Some(Line { tls, host, own, used: now() });
        Ok(())
    }

    /// Ask a server. The answer is in `unpacked`.
    fn get(&mut self, server: &Server, path: &str) -> Result<&'static [u8], State> {
        if !packets::shared().is_connected() {
            self.line = None;
            return Err(State::NotConnected);
        }
        let own = packets::shared().addresses().0;
        let fits = |line: &Line| line.host.0[..line.host.1] == *server.host.as_bytes() && line.own == own && now() < line.used + IDLE;
        let mut old = self.line.as_ref().is_some_and(fits);
        loop {
            if !old {
                self.connect(server)?;
            }
            let Some(line) = &mut self.line else { return Err(State::NoAnswer) };
            let start = now();
            let (raw, unpacked) = unsafe { (&mut (*MEMORY).raw, &mut (*MEMORY).unpacked) };
            match http::get(&mut line.tls, server.host, path, raw, unpacked) {
                Ok(answer) => {
                    line.used = now();
                    println!("maps: answer {}, {} bytes in {} ms", answer.status, answer.length, now() - start);
                    if !answer.stays {
                        self.line = None;
                    }
                    return if answer.status == 200 { Ok(&unpacked[..answer.length]) } else { Err(State::Refused(answer.status)) };
                }
                // The server has hung up meanwhile. Once more.
                Err(Error::Lost) if old => old = false,
                Err(error) => {
                    println!("maps: no answer: {error:?}");
                    self.line = None;
                    return Err(State::NoAnswer);
                }
            }
        }
    }

    fn load(&mut self, tile: Tile) -> Result<(), State> {
        let server = shared().server(0);
        let server = Server::read(text(&server), "/shortbread_v1/{z}/{x}/{y}.mvt");
        let mut path = Path([0; 512], 0);
        for (i, piece) in server.path.split('{').enumerate() {
            let rest = match piece.split_once('}') {
                Some((name, rest)) if i > 0 => {
                    path.number(match name { "z" => tile.z, "x" => tile.x, _ => tile.y });
                    rest
                }
                _ => piece,
            };
            path.add(rest);
        }
        match self.get(&server, path.as_str()) {
            Ok(data) => {
                self.painter.borrow_mut().keep(tile, data);
                Ok(())
            }
            // There is nothing at this place.
            Err(State::Refused(204 | 404)) => {
                self.painter.borrow_mut().keep(tile, &[0]);
                Ok(())
            }
            Err(state) => Err(state),
        }
    }

    fn search(&mut self, question: &str) -> Result<([Place; PLACES], usize), State> {
        let server = shared().server(1);
        // `read` knows the answers of both kinds.
        let photon = text(&server).trim().trim_start_matches("https://").starts_with("photon.");
        let server = Server::read(text(&server), if photon { "/api/?limit=8&q=" } else { "/search?format=json&limit=8&q=" });
        let mut code = [0; 400];
        let length = places::encode(question, &mut code);
        let mut path = Path([0; 512], 0);
        path.add(server.path);
        path.add(core::str::from_utf8(&code[..length]).unwrap_or(""));
        let answer = self.get(&server, path.as_str())?;
        let mut found = [Place::NONE; PLACES];
        let count = core::str::from_utf8(answer).ok().and_then(|answer| places::read(answer, &mut found)).ok_or(State::NoAnswer)?;
        println!("maps: {count} places found");
        Ok((found, count))
    }
}

fn say(state: State) {
    if shared().state() != state {
        shared().set_state(state);
        notify(GUI);
    }
}

/// Never ends: it has to keep its connection.
fn init() {
    static mut PAINTER: RefCell<Painter> =
        RefCell::new(Painter { slots: [Slot { tile: Tile { z: 0, x: 0, y: 0 }, length: 0, used: 0 }; SLOTS], drawn: None, changed: false });
    let painter: &'static RefCell<Painter> = unsafe { &*(&raw const PAINTER) }; // only here
    let mut net = Net { painter, line: None, random: [0; 32], pause: 0 };
    let (mut answered, mut asked_at) = (0, 0u64);
    println!("maps: ready");
    loop {
        painter.borrow_mut().work();
        let (question, words) = shared().question();
        if question != answered {
            answered = question;
            // Not more than one question a second.
            delay_ms((asked_at + 1100).saturating_sub(now()).min(1100));
            let found = net.search(text(&words));
            asked_at = now();
            if let Err(state) = found {
                shared().set_state(state);
            }
            shared().answer(match &found {
                Ok((places, count)) => Ok(&places[..*count]),
                Err(state) => Err(*state),
            });
            notify(GUI);
            continue;
        }
        let missing = painter.borrow().missing();
        match missing {
            Some(tile) if now() >= net.pause => {
                say(State::Loading);
                if let Err(state) = net.load(tile) {
                    let refused = matches!(state, State::Refused(_));
                    // Without a connection it costs nothing to look again.
                    let pause = if refused { LONG_PAUSE } else if matches!(state, State::NotConnected | State::NoTime) { 500 } else { PAUSE };
                    net.pause = now() + pause;
                    say(state);
                }
            }
            Some(_) => _ = wait(),
            None => {
                if shared().is_open() {
                    say(State::Ready);
                }
                wait();
            }
        }
    }
}

pd!(init, |_, _| {});
