//! What the GUI and the Wi-Fi program tell each other, through one shared page.
//! After a change they notify each other.

use crate::brcm::Chip;
use crate::join::private_address;
use crate::scan::Network;
use crate::sdio::Card;
use crate::wpa::{Security, KEY};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};

const ADDR: usize = 0x9100_1000; // same address in both PDs

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Off,
    Searching,
    /// No answer, and the slot looks empty: the phone's switch cuts the power.
    SwitchedOff,
    NoAnswer,
    /// Something answers, but it is not a card we can identify.
    Trouble,
    Found(Card),
}

/// How far the driver got with the card that it found.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stage {
    Found,
    WakeFailed,
    Awake, // but there is no firmware
    LoadFailed,
    Silent, // the firmware runs, but does not do what we say
    Searching,
    Ready, // with a list of networks
}

/// How far it is with the network that the user has chosen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Link {
    None,
    Joining,
    NotFound,
    WrongPassword,
    Refused,
    /// Joined, but nobody gives us an address yet.
    NoAddress,
    Connected,
}

/// The network that the user has chosen.
#[derive(Clone, Copy, PartialEq)]
pub struct Target {
    pub name: [u8; 32], // filled up with zeros
    pub secret: [u8; SECRET],
    pub security: Security, // Open, Wpa2 or Wpa3
}

pub const MARK: usize = 16;

/// Room for the longest password.
pub const SECRET: usize = 64;

impl Target {
    /// From a number for its kind of protection, its name and its secret, as in the Settings file.
    pub fn new(kind: u8, data: &[u8]) -> Option<Target> {
        let security = match kind {
            1 => Security::Wpa2,
            2 => Security::Open,
            3 => Security::Wpa3,
            _ => return None,
        };
        Some(Target { name: core::array::from_fn(|i| data[i]), secret: core::array::from_fn(|i| data[32 + i]), security })
    }
    pub fn kind(&self) -> u8 {
        match self.security {
            Security::Open => 2,
            Security::Wpa3 => 3,
            _ => 1,
        }
    }

    /// WPA2 needs only a key made from the password, see `wpa::key`. WPA3 needs the password itself.
    pub fn secret(&self) -> &[u8] {
        match self.security {
            Security::Wpa3 => &self.secret[..self.secret.iter().position(|&c| c == 0).unwrap_or(SECRET)],
            Security::Open => &[],
            _ => &self.secret[..KEY],
        }
    }
}

/// About the connection, for the user.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct About {
    pub own: [u8; 6],
    pub other: [u8; 6], // the access point
    pub mask: [u8; 4],
    pub router: [u8; 4],
    pub names: [u8; 4], // the server for names
    pub channel: u8,
    pub signal: i8,
    pub pmf: bool,
    pub rate: u32, // in 0.5 Mbit/s, 0 if it is not known
}

/// Which address the networks see.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Private {
    /// Always the same one in a network, but another one in each.
    Fixed,
    /// A new one each time.
    New,
    /// The one of the card.
    Own,
}

impl Private {
    pub fn from(number: u8) -> Private {
        [Private::Fixed, Private::New, Private::Own][number.min(2) as usize]
    }
}

/// As many as the screen has room for.
pub const NETWORKS: usize = 10;

#[repr(C)]
pub struct Shared {
    wanted: AtomicU32,
    state: AtomicU32,
    card: AtomicU32,
    details: AtomicU32,
    stage: AtomicU32,
    chip: AtomicU32,
    memory: AtomicU32,
    searches: AtomicU32,
    count: AtomicU32,
    networks: [[AtomicU32; 9]; NETWORKS],
    lists: AtomicU32, // counts them
    joins: AtomicU32, // counts changes of the target
    target: [AtomicU32; 25],
    link: AtomicU32,
    address: AtomicU32,
    about: [AtomicU32; 8],
    looks: AtomicU32,
    names: AtomicU32,
    private: AtomicU32,
    mark: [AtomicU32; 4],
    syncs: AtomicU32,
    time: [AtomicU64; 2],
}

pub fn shared() -> &'static Shared {
    unsafe { &*(ADDR as *const Shared) }
}

impl Shared {
    pub fn set_wanted(&self, on: bool) {
        self.wanted.store(on as u32, Release);
    }
    pub fn wanted(&self) -> bool {
        self.wanted.load(Acquire) != 0
    }
    /// A number for the user to report, there being no console on the phone:
    /// `brcm::Wifi::step` (1000), slot used (100), enable pins high (10), `sdio::Error`.
    pub fn set_details(&self, number: u32) {
        self.details.store(number, Relaxed);
    }
    pub fn details(&self) -> u32 {
        self.details.load(Relaxed)
    }
    pub fn set_stage(&self, stage: Stage) {
        self.stage.store(stage as u32, Relaxed);
    }
    pub fn stage(&self) -> Stage {
        use Stage::*;
        [Found, WakeFailed, Awake, LoadFailed, Silent, Searching, Ready][self.stage.load(Relaxed).min(6) as usize]
    }
    /// The user wants a new list.
    pub fn search(&self) {
        self.searches.store(self.searches().wrapping_add(1), Release);
    }
    pub fn searches(&self) -> u32 {
        self.searches.load(Acquire)
    }
    /// The GUI runs before the driver, so it never sees half of a change.
    pub fn set_networks(&self, list: &[Option<Network>; NETWORKS]) {
        self.count.store(0, Release);
        let mut count = 0;
        for (network, place) in list.iter().flatten().zip(&self.networks) {
            for (part, word) in network.name.chunks_exact(4).zip(place) {
                word.store(u32::from_le_bytes(part.try_into().unwrap()), Relaxed);
            }
            let about = [network.signal as u8, network.channel, network.security as u8, network.pmf as u8];
            place[8].store(u32::from_le_bytes(about), Relaxed);
            count += 1;
        }
        self.count.store(count, Release);
        self.lists.store(self.lists().wrapping_add(1), Release);
    }
    /// How often there was a new list.
    pub fn lists(&self) -> u32 {
        self.lists.load(Acquire)
    }
    pub fn networks(&self) -> impl Iterator<Item = Network> + '_ {
        let count = self.count.load(Acquire) as usize;
        self.networks.iter().take(count).map(|place| {
            let mut name = [0; 32];
            for (part, word) in name.chunks_exact_mut(4).zip(place) {
                part.copy_from_slice(&word.load(Relaxed).to_le_bytes());
            }
            use Security::*;
            let [signal, channel, security, pmf] = place[8].load(Relaxed).to_le_bytes();
            let security = [Open, Wpa2, Wpa2Mixed, Wpa3, Both, Other][security.min(5) as usize];
            Network { name, signal: signal as i8, channel, spec: 0, security, pmf: pmf != 0, address: [0; 6] }
        })
    }
    pub fn set_target(&self, target: Option<&Target>) {
        self.target[24].store(target.map_or(0, |t| t.kind() as u32), Relaxed);
        if let Some(t) = target {
            for (part, word) in t.name.chunks_exact(4).chain(t.secret.chunks_exact(4)).zip(&self.target) {
                word.store(u32::from_le_bytes(part.try_into().unwrap()), Relaxed);
            }
        }
        self.joins.store(self.joins().wrapping_add(1), Release);
    }
    pub fn joins(&self) -> u32 {
        self.joins.load(Acquire)
    }
    /// The GUI may change it meanwhile, but then `joins` changes too.
    pub fn target(&self) -> Option<Target> {
        let mut words = [[0; 4]; 24];
        words.iter_mut().zip(&self.target).for_each(|(to, word)| *to = word.load(Relaxed).to_le_bytes());
        Target::new(self.target[24].load(Relaxed) as u8, words.as_flattened())
    }
    pub fn set_link(&self, link: Link, address: [u8; 4]) {
        self.address.store(u32::from_le_bytes(address), Relaxed);
        self.link.store(link as u32, Release);
    }
    pub fn link(&self) -> (Link, [u8; 4]) {
        use Link::*;
        let link = self.link.load(Acquire).min(6) as usize;
        let link = [None, Joining, NotFound, WrongPassword, Refused, NoAddress, Connected][link];
        (link, self.address.load(Relaxed).to_le_bytes())
    }
    pub fn set_about(&self, about: &About) {
        let ([a, b, c, d, e, f], [g, h, i, j, k, l]) = (about.own, about.other);
        let more = [about.channel, about.signal as u8, about.pmf as u8, 0];
        let words = [[a, b, c, d], [e, f, g, h], [i, j, k, l], about.mask, about.router, about.names, more, about.rate.to_le_bytes()];
        self.about.iter().zip(words).for_each(|(to, word)| to.store(u32::from_le_bytes(word), Relaxed));
    }
    pub fn about(&self) -> About {
        let words: [[u8; 4]; 8] = core::array::from_fn(|i| self.about[i].load(Relaxed).to_le_bytes());
        let [[a, b, c, d], [e, f, g, h], [i, j, k, l], mask, router, names, [channel, signal, pmf, _], rate] = words;
        let (own, other) = ([a, b, c, d, e, f], [g, h, i, j, k, l]);
        About { own, other, mask, router, names, channel, signal: signal as i8, pmf: pmf != 0, rate: u32::from_le_bytes(rate) }
    }
    /// The user looks at the connection: measure it again.
    pub fn look(&self) {
        self.looks.store(self.looks().wrapping_add(1), Release);
    }
    pub fn looks(&self) -> u32 {
        self.looks.load(Acquire)
    }
    /// The server for names that the user wants, or zeros.
    pub fn set_names(&self, names: [u8; 4]) {
        self.names.store(u32::from_le_bytes(names), Release);
    }
    pub fn names(&self) -> [u8; 4] {
        self.names.load(Acquire).to_le_bytes()
    }
    /// It is used from the next join on.
    pub fn set_private(&self, private: Private) {
        self.private.store(private as u32, Release);
    }
    pub fn private(&self) -> Private {
        Private::from(self.private.load(Acquire) as u8)
    }
    /// A random number that made up addresses begin with, so that nobody can tell the card's from them. Zeros:
    /// there is none yet. The Wi-Fi program makes it, and the GUI keeps it.
    pub fn set_mark(&self, mark: &[u8; MARK]) {
        self.mark.iter().zip(mark.as_chunks().0).for_each(|(to, part)| to.store(u32::from_le_bytes(*part), Relaxed));
    }
    pub fn mark(&self) -> [u8; MARK] {
        core::array::from_fn(|i| self.mark[i / 4].load(Relaxed).to_le_bytes()[i % 4])
    }
    /// The address for a network, or None for the card's own.
    pub fn address(&self, target: Option<&Target>, random: [u8; 32]) -> Option<[u8; 6]> {
        if self.mark() == [0; MARK] {
            self.set_mark(random.first_chunk().unwrap());
        }
        match (self.private(), target) {
            (Private::Own, _) => None,
            (Private::Fixed, Some(target)) => Some(private_address(&[&self.mark(), &target.name])),
            _ => Some(private_address(&[&random[MARK..]])),
        }
    }
    /// The time from the internet: milliseconds since 1970, and what `now_us` / 1000 was then.
    pub fn set_time(&self, utc: u64, at: u64) {
        self.time[0].store(utc, Relaxed);
        self.time[1].store(at, Relaxed);
        self.syncs.store(self.syncs().wrapping_add(1), Release);
    }
    /// How often the time was set.
    pub fn syncs(&self) -> u32 {
        self.syncs.load(Acquire)
    }
    pub fn time(&self) -> (u64, u64) {
        (self.time[0].load(Relaxed), self.time[1].load(Relaxed))
    }
    pub fn set_chip(&self, chip: Chip) {
        self.chip.store((chip.revision as u32) << 16 | chip.id as u32, Relaxed);
        self.memory.store(chip.memory, Relaxed);
    }
    pub fn chip(&self) -> Chip {
        let chip = self.chip.load(Relaxed);
        Chip { id: chip as u16, revision: (chip >> 16) as u8, memory: self.memory.load(Relaxed) }
    }
    pub fn set_state(&self, state: State) {
        let number = match state {
            State::Off => 0,
            State::Searching => 1,
            State::SwitchedOff => 2,
            State::NoAnswer => 3,
            State::Trouble => 4,
            State::Found(card) => {
                self.card.store((card.vendor as u32) << 16 | card.device as u32, Relaxed);
                5
            }
        };
        self.state.store(number, Release);
    }
    pub fn state(&self) -> State {
        match self.state.load(Acquire) {
            0 => State::Off,
            1 => State::Searching,
            2 => State::SwitchedOff,
            3 => State::NoAnswer,
            5 => {
                let card = self.card.load(Relaxed);
                State::Found(Card { vendor: (card >> 16) as u16, device: card as u16 })
            }
            _ => State::Trouble,
        }
    }
}

/// A name without the zeros at its end.
pub fn letters(name: &[u8; 32]) -> &[u8] {
    &name[..name.iter().position(|&c| c == 0).unwrap_or(32)]
}

pub const TEST_CARD: Card = Card { vendor: 0xffff, device: 1 };

/// The cards that Purism built into this phone (IDs from Linux sdio_ids.h).
pub fn name(card: Card) -> &'static str {
    match (card.vendor, card.device) {
        (0x041b, 0x9116) => "Redpine RS9116",
        (0x02d0, 0xaae8) => "SparkLAN (BCM43752)",
        _ if card == TEST_CARD => "Test card (QEMU)",
        _ => "Unknown card",
    }
}
