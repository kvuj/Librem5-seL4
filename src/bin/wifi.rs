//! Wi-Fi driver: power the card, find out which one it is, wake the Broadcom chip, load its
//! firmware from the phone's flash chip, list the networks nearby, join the one that the user has
//! chosen and stay connected. Source: imx8mq-librem5.dtsi.
#![no_std]
#![no_main]

use l5os::{battery, brcm};
use l5os::imx::{clock_root, gate_on, gpio_out, pin, GPIO2, GPIO3, GPIO4};
use l5os::nor::Nor;
use l5os::join::{Connection, End};
use l5os::rt::{delay_ms, notify, now_us};
use l5os::scan::{insert, Network, Report};
use l5os::tcp::PACKET;
use l5os::sdio::{identify, Card, Error};
use l5os::squash::{self, Squash};
use l5os::usdhc::Usdhc;
use l5os::packets;
use l5os::wifi::{shared, About, Link, Stage, State, Target, NETWORKS};
use l5os::{pd, println};

const USDHC2: usize = 0x30b5_0000;
const GUI: usize = 0;
const MAPS: usize = 2;

type Wifi = brcm::Wifi<Usdhc>;

/// What the user wants: Wi-Fi on, a server for names, and counters of searches, of changed networks, and of
/// looks at the connection.
#[derive(Clone, Copy, Default, PartialEq)]
struct Wish {
    on: bool,
    searches: u32,
    joins: u32,
    names: [u8; 4],
    looks: u32,
}

impl Wish {
    fn now() -> Wish {
        Wish { on: shared().wanted(), searches: shared().searches(), joins: shared().joins(), names: shared().names(), looks: shared().looks() }
    }
}

#[derive(Default)]
struct Driver {
    done: Wish,
    wifi: Option<Wifi>, // has power
    connection: Option<Connection>,
    ready: bool,   // it had an address
    proved: bool,  // the password was right once
    failures: u32, // since then
    looked: u64,   // when there was no card
    retry: Option<u64>, // when
    hurry: u64, // until then do not wait for the next second
    tried: [u8; 6], // the last access point
    avoid: [u8; 6], // it did not work there
    asked: Option<u64>, // since when the maps program waits for packets
    passed: u32, // how many it has got since
    about: About,
}

// Milliseconds.
const HURRY: u64 = 20_000;
const LONGEST_WAIT: u64 = 250; // for packets
const LOOK_AGAIN: u64 = 15_000; // for a card

fn now() -> u64 {
    now_us() / 1000
}

/// Memory for the firmware and for unpacking it.
const MEMORY: usize = 0xa000_0000;
const SIZE: usize = 0x20_0000;

#[cfg(feature = "emulated")]
#[path = "../../tests/sdcard.rs"]
mod sdcard;

/// Linux holds both of the card's enable pins (Wi-Fi and Bluetooth) high while
/// the power comes on, and then sets them to `run`.
fn power_on(run: bool) {
    gpio_out(GPIO3, 25, true); // Bluetooth
    gpio_out(GPIO4, 29, true); // Wi-Fi
    gpio_out(GPIO3, 10, true); // 3.3 V
    delay_ms(20);
    gpio_out(GPIO3, 25, run);
    gpio_out(GPIO4, 29, run);
    delay_ms(50);
}

fn power_off() {
    Usdhc::stop(USDHC2);
    gpio_out(GPIO3, 10, false);
    delay_ms(100);
}

fn setup() {
    for gate in [12, 13, 14, 82] {
        gate_on(gate); // GPIO2, GPIO3, GPIO4, USDHC2
    }
    clock_root(0xac80, 1, 1, 8); // USDHC2: 50 MHz
    pin(0x0d0, 0x338, 5, 0x80); // is there a card?
    GPIO2.clear(4, 1 << 12);
    pin(0x0d4, 0x33c, 0, 0x83); // clock
    for line in 0..5 {
        pin(0x0d8 + line * 4, 0x340 + line * 4, 0, 0xc3); // command, data 0 to 3
    }
    pin(0x0ec, 0x354, 0, 0xc1);
    pin(0x11c, 0x384, 5, 0x83);
    pin(0x158, 0x3c0, 5, 0x83);
    pin(0x1d0, 0x438, 5, 0x83);
}

/// Look for the card.
fn find(chip: &mut Option<Wifi>) -> State {
    setup();
    let present = GPIO2.read(0) & 1 << 12 == 0;
    println!("wifi: slot looks {}", if present { "used" } else { "empty" });
    let mut result: Result<(Usdhc, Card), Error> = Err(Error::NoAnswer);
    // First as Linux does; then the other way around, in case it matters.
    for run in [false, true] {
        power_on(run);
        result = Usdhc::start(USDHC2, false).and_then(|mut host| {
            let card = identify(&mut host)?;
            Ok((host, card))
        });
        let card = result.as_ref().map(|(_, card)| card);
        println!("wifi: enable pins {}: {card:x?}", run as u32);
        let error = result.as_ref().map_or_else(|e| *e as u32, |_| 0);
        shared().set_details(present as u32 * 100 + run as u32 * 10 + error);
        if !matches!(result, Err(Error::NoAnswer)) {
            break;
        }
        power_off();
    }
    match result {
        Ok((host, card)) => {
            *chip = start_chip(host, card);
            State::Found(card)
        }
        Err(Error::NoAnswer) if !present => State::SwitchedOff,
        Err(Error::NoAnswer) => State::NoAnswer,
        Err(_) => State::Trouble,
    }
}

/// Report a failure to the user, as a number, and to a computer that listens.
fn failed(stage: Stage, step: u32, error: u32) {
    println!("wifi: {stage:?}, step {step}, error {error}");
    shared().set_details(shared().details() + step * 1000 + error);
    shared().set_stage(stage);
}

fn start_chip(host: Usdhc, card: Card) -> Option<Wifi> {
    shared().set_stage(Stage::Found);
    if (card.vendor, card.device) != (0x02d0, brcm::ID) {
        return None;
    }
    let mut wifi = Wifi::new(host);
    let memory = unsafe { core::slice::from_raw_parts_mut(MEMORY as *mut u8, SIZE) };
    let result = wifi.wake().map_err(|error| (Stage::WakeFailed, wifi.step, error as u32)).and_then(|chip| {
        shared().set_chip(chip);
        let (code, settings, rules) = firmware(memory).map_err(|(step, error)| (Stage::Awake, step, error as u32))?;
        wifi.load(code, settings).map_err(|error| (Stage::LoadFailed, wifi.step, error as u32))?;
        println!("wifi: the firmware runs");
        wifi.prepare(rules, |random| shared().address(shared().target().as_ref(), random)).map_err(|error| (Stage::Silent, wifi.step, error as u32))?;
        match wifi.abilities() {
            Ok(text) => println!("wifi: the firmware can do: {text}"),
            Err(error) => println!("wifi: what the firmware can do is not known: {error:?}"),
        }
        println!("wifi: version {:?}", wifi.version);
        Ok(())
    });
    if let Err((stage, step, error)) = result {
        println!("wifi: refusal {}", wifi.refusal);
        failed(stage, step, error);
        return None;
    }
    shared().set_stage(Stage::Searching);
    Some(wifi)
}

/// Get the firmware, its settings and the radio rules from the phone's flash chip. An error comes
/// with the step: 10 the volume, 11 the firmware, 12 the settings.
fn firmware(memory: &mut [u8]) -> Result<(&[u8], &[u8], &[u8]), (u32, squash::Error)> {
    let (code, memory) = memory.split_at_mut(1 << 20);
    let (raw, memory) = memory.split_at_mut(1 << 18);
    let (piece, memory) = memory.split_at_mut(1 << 18);
    let (text, memory) = memory.split_at_mut(1 << 17);
    let (rules, settings) = memory.split_at_mut(1 << 17);
    let mut volume = Squash::open(Nor::new(), raw, piece).map_err(|error| (10, error))?;
    let length = volume.file("brcm/brcmfmac43752-sdio.bin", code).map_err(|error| (11, error))?;
    let text_length = volume.file("brcm/brcmfmac43752-sdio.txt", text).map_err(|error| (12, error))?;
    // Linux goes on without the rules too.
    let rules_length = volume.file("brcm/brcmfmac43752-sdio.clm_blob", rules).unwrap_or(0);
    println!("wifi: firmware has {length} bytes, settings {text_length}, rules {rules_length}");
    let used = brcm::settings(&text[..text_length], settings).ok_or((12, squash::Error::TooLarge))?;
    Ok((&code[..length], &settings[..used], &rules[..rules_length]))
}

impl Driver {
    /// Start the card, list the networks nearby, and join the one that the user has chosen.
    fn start(&mut self) {
        self.stop();
        shared().set_state(State::Searching);
        notify(GUI);
        shared().set_state(find(&mut self.wifi));
        if self.wifi.is_some() {
            self.search();
        } else {
            power_off();
            self.looked = now();
        }
    }

    /// Without a card, look for one now and then: nothing says when the switch at the side is on again. (The pin for that,
    /// see `find`, says "empty" with a card too.) Not in sleep, so also soon after waking.
    fn look_again(&mut self) {
        let none = self.wifi.is_none() && matches!(shared().state(), State::SwitchedOff | State::NoAnswer);
        if !none || now() < self.looked + LOOK_AGAIN || battery::shared().is_asleep() {
            return;
        }
        power_on(false);
        let found = Usdhc::start(USDHC2, false).and_then(|mut host| identify(&mut host)).is_ok();
        power_off();
        self.looked = now();
        if found {
            println!("wifi: there is a card now");
            (self.failures, self.avoid) = (0, [0; 6]);
            self.start();
        }
    }

    fn stop(&mut self) {
        if self.wifi.is_some() {
            power_off();
        }
        (self.wifi, self.connection, self.ready, self.retry) = (None, None, false, None);
        shared().set_link(Link::None, [0; 4]);
        packets::shared().set_addresses([0; 4], [0; 4]);
    }

    /// Wake the maps program: there are packets, or there will be none soon.
    fn answer(&mut self) {
        (self.asked, self.passed) = (None, 0);
        packets::shared().set_waiting(false);
        notify(MAPS);
    }

    /// Tell the user more about the connection.
    fn look(&mut self) {
        let (Some(wifi), Some(connection)) = (&mut self.wifi, &self.connection) else { return };
        // If it does not say it, what was known before stays.
        if let (true, Ok((signal, rate))) = (connection.up, wifi.quality()) {
            (self.about.signal, self.about.rate) = (signal, rate);
            shared().set_about(&self.about);
            notify(GUI);
        }
    }

    /// List the networks nearby. This takes a few seconds.
    fn search(&mut self) {
        let Some(wifi) = &mut self.wifi else { return };
        let target = shared().target();
        match search(wifi, &mut self.connection, target.as_ref(), &self.avoid) {
            Err(End::Card(error)) => {
                println!("wifi: refusal {}", wifi.refusal);
                failed(Stage::Silent, wifi.step, error as u32);
                self.lost(End::Card(error));
            }
            Err(end) => self.lost(end),
            Ok(_) if self.connection.is_some() => {}
            Ok(found) => match (target, found) {
                (Some(target), Some(network)) => {
                    println!("wifi: joining, channel {} ({:x}), signal {}, {:?}, PMF {}", network.channel, network.spec, network.signal, network.security, network.pmf);
                    self.tried = network.address;
                    shared().set_link(Link::Joining, [0; 4]);
                    notify(GUI);
                    match wifi.join(&network, target.secret(), now()) {
                        Ok(mut connection) => {
                            connection.net.use_names(shared().names());
                            let (own, other, pmf) = (connection.own, connection.other, connection.pmf);
                            self.about = About { own, other, pmf, channel: network.channel, signal: network.signal, ..About::default() };
                            println!("wifi: our address is {}", if own[0] & 2 != 0 { "made up" } else { "the card's own" });
                            (self.connection, self.hurry) = (Some(connection), now() + HURRY);
                        }
                        Err(error) => {
                            println!("wifi: step {}, refusal {}", wifi.step, wifi.refusal);
                            self.lost(End::Card(error));
                        }
                    }
                }
                (Some(_), None) => self.lost(End::NotFound),
                (None, _) => self.stop(), // nothing needs its radio
            },
        }
    }

    /// There is no connection. Try again later, without power until then.
    fn lost(&mut self, end: End) {
        if let Some(connection) = &self.connection {
            println!("wifi: after {} ms, login {}", now() + HURRY - self.hurry, connection.login);
            for (event, how, why, at) in connection.heard.iter().flatten() {
                println!("wifi: at {at} ms event {event}, status {how}, reason {why}");
            }
            if !end.is_only_early() {
                self.avoid = self.tried;
            }
        }
        println!("wifi: {end:?}");
        self.stop();
        self.failures += 1;
        let link = match end {
            End::NotFound => Link::NotFound,
            End::WrongPassword => Link::WrongPassword,
            _ if end.is_quick(self.failures) => Link::Joining,
            _ => Link::Refused,
        };
        shared().set_link(link, [0; 4]);
        // A weak signal looks like a wrong password. But do not bother the network for ever.
        if end != End::WrongPassword || self.proved || self.failures < 3 {
            self.retry = Some(now() + end.wait(self.failures));
        }
        notify(GUI);
    }

    /// Do what is due for the connection. Not longer than it needs: afterwards once a second is enough.
    fn work(&mut self) {
        while let (Some(wifi), Some(connection)) = (&mut self.wifi, &mut self.connection) {
            let more = match connection.work(wifi, now(), |_| {}) {
                Ok(more) => more,
                Err(end) => return self.lost(end),
            };
            if let Some(packet) = connection.arrived(wifi) {
                packets::shared().into.push(packet);
                self.passed += 1;
            }
            let mut packet = [0; PACKET];
            let length = packets::shared().out.pop(&mut packet);
            if length > 0 {
                if let Err(end) = connection.send(wifi, &packet[..length], now()) {
                    return self.lost(end);
                }
            }
            let more = more || length > 0;
            let ready = connection.up && connection.net.is_ready();
            let names = shared().names();
            if ready != self.ready || ready && names != connection.net.fixed {
                connection.net.use_names(names);
                self.ready = ready;
                let [a, b, c, d] = connection.net.address;
                println!("wifi: {} {a}.{b}.{c}.{d}", if ready { "connected as" } else { "no longer" });
                shared().set_link(if ready { Link::Connected } else { Link::NoAddress }, connection.net.address);
                let net = &connection.net;
                (self.about.mask, self.about.router, self.about.names) = (net.mask, net.router, net.names);
                shared().set_about(&self.about);
                packets::shared().set_seed(&wifi.random());
                packets::shared().set_addresses(if ready { connection.net.address } else { [0; 4] }, connection.net.names);
                notify(GUI);
            }
            if connection.up && !self.proved {
                println!("wifi: joined");
                (self.proved, self.failures) = (true, 0);
                if !ready {
                    shared().set_link(Link::NoAddress, [0; 4]);
                    notify(GUI);
                }
            }
            if let Some((utc, at)) = connection.net.time.take() {
                println!("wifi: time from the internet: {}", utc / 1000);
                shared().set_time(utc, at);
                packets::shared().set_time(utc, at);
                notify(GUI);
            }
            let hurries = !ready && now() < self.hurry || connection.up && connection.net.is_urgent(now());
            // The maps program gets several at once, but soon.
            if packets::shared().is_waiting() {
                let since = *self.asked.get_or_insert(now());
                if self.passed > 0 && (!more || self.passed >= 16) || now() >= since + LONGEST_WAIT {
                    self.answer();
                }
            }
            if !more && !hurries && self.asked.is_none() || Wish::now() != self.done {
                return;
            }
            if !more {
                delay_ms(1);
            }
        }
    }
}

/// Search, and find the network that the user has chosen.
fn search(wifi: &mut Wifi, connection: &mut Option<Connection>, target: Option<&Target>, avoid: &[u8; 6]) -> Result<Option<Network>, End> {
    shared().set_stage(Stage::Searching);
    notify(GUI);
    let mut list = [None; NETWORKS];
    let mut best: Option<Network> = None;
    let (mut heard, mut quiet, mut done) = (0, 0, false);
    wifi.search()?;
    while !done {
        let mut handle = |report| match report {
            Report::Done => done = true,
            Report::Found(network) => {
                heard += 1;
                insert(&mut list, network);
                let is_it = target.filter(|target| target.name == network.name);
                if let Some(security) = is_it.and_then(|target| network.security.to_join(target.security)) {
                    let network = Network { security, ..network };
                    println!("wifi: possible: channel {}, signal {}", network.channel, network.signal);
                    if best.is_none_or(|best| best.rank(avoid) < network.rank(avoid)) {
                        best = Some(network);
                    }
                }
            }
            _ => {}
        };
        let more = match connection {
            Some(connection) => connection.work(wifi, now(), handle)?,
            None => {
                let report = wifi.search_report()?;
                handle(report);
                report != Report::Nothing
            }
        };
        if !more {
            if !shared().wanted() {
                return Ok(None); // the GUI has switched it off meanwhile
            }
            quiet += 1;
            if quiet == 15_000 {
                return Err(End::Card(Error::NotReady));
            }
            delay_ms(1);
        }
    }
    println!("wifi: heard {heard} access points, {} networks to show", list.iter().flatten().count());
    shared().set_networks(&list);
    shared().set_stage(Stage::Ready);
    notify(GUI);
    Ok(best)
}

/// Something has changed, or a second has passed.
fn update(driver: &mut Driver) {
    loop {
        let (wish, before) = (Wish::now(), driver.done);
        driver.done = wish;
        if wish.joins != before.joins {
            (driver.failures, driver.proved) = (0, false);
        }
        if !wish.on {
            if before.on {
                driver.stop();
                shared().set_networks(&[None; NETWORKS]);
                shared().set_state(State::Off);
                notify(GUI);
            }
        } else if !before.on || wish.joins != before.joins || driver.retry.is_some_and(|at| now() >= at) {
            driver.start();
        } else if wish.searches != before.searches {
            if driver.wifi.is_some() { driver.search() } else { driver.start() }
        }
        if wish.on {
            driver.look_again();
        }
        if wish.looks != before.looks {
            driver.look();
        }
        driver.work();
        if packets::shared().is_waiting() {
            driver.answer(); // there is no connection
        }
        if Wish::now() == driver.done {
            return;
        }
    }
}

/// Nothing is powered until the user wants Wi-Fi.
fn init() -> Driver {
    let mut driver = Driver::default();
    if cfg!(feature = "emulated") {
        shared().set_wanted(true);
        update(&mut driver);
        #[cfg(feature = "emulated")]
        println!("wifi: memory card {:?}", Usdhc::start(USDHC2, false).and_then(|mut host| sdcard::test(&mut host)));
        #[cfg(feature = "emulated")]
        sdcard::flash(&mut Nor::new());
    }
    driver
}

pd!(init, |driver, _| update(driver));
