//! Join a network and stay connected: tell the firmware which one, prove that we know the password
//! (wpa.rs, for WPA3 also sae.rs), and get an address and the time (net.rs). Like brcm.rs it can
//! be tested on a computer (tests/brcm.rs). Sources: brcmfmac in Linux, and bcmdhd in Android for WPA3:
//! there the firmware only passes the messages of the login on.

use crate::brcm::Wifi;
use crate::net::{Net, FRAME};
use crate::sae::{self, Next, Sae};
use crate::scan::{Network, Report, ANSWERED, BEGIN_LOGIN, BEGIN_LOGIN_NEW, LOGIN};
use crate::sdio::{Error, Host};
use crate::wpa::{sha256, choice, element, GroupKey, Handshake, Security, ELEMENTS, KEY};

// Commands.
const SET_KIND: u32 = 20; // of network: with an access point
const SET_NAME: u32 = 26;
const SET_SAVING: u32 = 86; // of power

// Events.
const JOINED: u32 = 0;
const LINK: u32 = 16;

const HANDSHAKE: [u8; 2] = [0x88, 0x8e]; // kind of packet
const TIMEOUT: u64 = 12_000; // milliseconds
const PASSWORD: usize = 64;

// What we can tell the firmware while it joins.
const GO_ON: [u16; 4] = [0, 8, 0, 0];
const WAIT_FOR_LOGIN: [u16; 4] = [0, 8, 0, 1];
const SEND_LOGIN: u16 = 3;

/// Why there is no connection.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum End {
    /// No access point with this name answers.
    NotFound,
    WrongPassword,
    /// The access point does not want us: the event, how it went, why.
    Refused(u32, u32, u32),
    /// It worked, but not any more.
    Lost,
    /// Our own card fails.
    Card(Error),
}

/// An address made of something else, instead of the card's own. Its first byte says that it is made up.
pub fn private_address(from: &[&[u8]]) -> [u8; 6] {
    let hash = sha256(from);
    core::array::from_fn(|i| if i == 0 { hash[0] & 0xfc | 2 } else { hash[i] })
}

/// How often it tries again at once when it is refused.
const QUICK: u32 = 3;

impl End {
    /// "Not now": after a restart the access point still thinks that we are connected. It first asks
    /// the phone that it knows, for about a second, and then lets us in.
    pub fn is_only_early(self) -> bool {
        matches!(self, End::Refused(ANSWERED, _, 30))
    }

    /// It is likely to work soon.
    pub fn is_quick(self, failures: u32) -> bool {
        self == End::Lost || matches!(self, End::Refused(..)) && failures <= QUICK
    }

    /// Milliseconds until the next try, after so many failures.
    pub fn wait(self, failures: u32) -> u64 {
        let before = if matches!(self, End::Refused(..)) { QUICK } else { 0 };
        if self.is_quick(failures) { 1000 } else { (30_000 * failures.saturating_sub(before) as u64).min(300_000) }
    }
}

impl From<Error> for End {
    fn from(error: Error) -> End {
        End::Card(error)
    }
}

pub struct Connection {
    pub own: [u8; 6],
    pub other: [u8; 6], // the access point
    key: [u8; KEY],
    security: Security,
    offered: bool, // PMF, by the network
    pub pmf: bool, // and we use it
    joined: bool,
    password: [u8; PASSWORD], // for WPA3, filled up with zeros
    sae: Option<Sae>,
    begun: u32, // the event that began the login
    /// How far the login of WPA3 got, for error reports: 1 begun, 2 their first message is good,
    /// 3 done.
    pub login: u32,
    /// The first events and the last one, also for error reports: how it went, why, and after how
    /// many milliseconds.
    pub heard: [Option<(u32, u32, u32, u64)>; 12],
    refused: Option<End>, // the first refusal: the last event does not say why
    begin: u64,
    handshake: Option<Handshake>,
    /// All is well, data can flow.
    pub up: bool,
    since: u64, // the beginning of this step
    pub net: Net,
    program: Option<(usize, usize)>, // where the packet is that has arrived for another program
}

impl<H: Host> Wifi<H> {
    /// Tell the firmware to join. `secret` is the key for WPA2 and the password for WPA3.
    /// `now` is always in milliseconds.
    pub fn join(&mut self, network: &Network, secret: &[u8], now: u64) -> Result<Connection, Error> {
        let security = network.security;
        let wpa3 = security == Security::Wpa3;
        // Not from the password: a server on the internet could then try passwords until one fits.
        let seed = self.random();
        self.step = 19;
        let own: [u8; 6] = core::array::from_fn({
            let answer = self.ask(b"cur_etheraddr\0")?;
            |i| *answer.get(i).unwrap_or(&0)
        });
        let pmf = network.pmf
            && match self.ask(b"mfp\0") {
                Ok(_) => true,
                Err(Error::Refused) => false,
                Err(error) => return Err(error),
            };
        self.step = 20;
        self.set_by_number(SET_KIND, &[&1u32.to_le_bytes()])?;
        // Not every firmware knows these, and it works without them.
        self.maybe(&[b"roam_off\0", &1u32.to_le_bytes()])?;
        let locked = security != Security::Open;
        let element = choice(security, pmf);
        self.maybe(&[b"wpaie\0", if locked { &element } else { &[] }])?;
        let ciphers = if security == Security::Wpa2Mixed { 4 | 2 } else { 4 };
        let (ciphers, login, kind) = match security {
            Security::Open => (0u32, 0u32, 0u32),
            Security::Wpa3 => (4, 0x40000, 3),
            _ => (ciphers, 0x80, 0),
        };
        self.step = 21;
        self.set(&[b"wpa_auth\0", &login.to_le_bytes()])?;
        self.set(&[b"auth\0", &kind.to_le_bytes()])?;
        self.set(&[b"wsec\0", &ciphers.to_le_bytes()])?;
        if pmf || wpa3 {
            self.set(&[b"mfp\0", &if wpa3 { [2, 0, 0, 0] } else { [1, 0, 0, 0] }])?; // needed or possible
            // Linux and Android say this again after "mfp".
            self.set(&[b"wpa_auth\0", &login.to_le_bytes()])?;
        }

        self.step = 22;
        let mut place = [0; 36];
        place[0] = network.name.iter().position(|&c| c == 0).unwrap_or(32) as u8;
        place[4..].copy_from_slice(&network.name);
        // As Linux: ask 16 times, listen for 320 ms (400 where asking is not allowed), and the usual time
        // on our own channel.
        let times = [16, 320, 400, u32::MAX].map(u32::to_le_bytes);
        // Only the one that was heard: others with this name may be protected in another way.
        // And only on its channel.
        let one = &network.address;
        let channel = network.spec.to_le_bytes();
        // Newer firmware wants the version twice. In the wrong form it finds no network.
        let version: &[u8] = if self.queue.new_join { &[1, 0, 0, 0] } else { &[] };
        match self.set(&[b"join\0", version, &place, &[0xff, 0, 0, 0], times.as_flattened(), version, one, &[0; 2], &[1, 0, 0, 0], &channel]) {
            Err(Error::Refused) if version.is_empty() => self.set_by_number(SET_NAME, &[&place])?,
            result => result?,
        }
        let byte = |i: usize| *secret.get(i).unwrap_or(&0);
        let (key, password) = (core::array::from_fn(byte), core::array::from_fn(byte));
        let net = Net::new(own, &seed, now);
        let offered = network.pmf;
        Ok(Connection { own, other: *one, heard: [None; 12], key, security, offered, pmf, joined: false, password, sae: None, begun: 0, login: 0, handshake: None, up: false, refused: None, begin: now, since: now, net, program: None })
    }

    fn maybe(&mut self, parts: &[&[u8]]) -> Result<(), Error> {
        match self.set(parts) {
            Err(Error::Refused) => Ok(()),
            result => result,
        }
    }

    /// Let the radio sleep between messages.
    fn save_power(&mut self) -> Result<(), Error> {
        match self.set_by_number(SET_SAVING, &[&2u32.to_le_bytes()]) {
            Err(Error::Refused) => Ok(()),
            result => result,
        }
    }

    fn guide(&mut self, what: [u16; 4]) -> Result<(), Error> {
        self.step = 23;
        self.set(&[b"assoc_mgr_cmd\0", what.map(u16::to_le_bytes).as_flattened()])
    }

    /// Send a message of the login: it travels before we are joined, in a frame of its own kind.
    fn send_login(&mut self, own: &[u8; 6], other: &[u8; 6], message: &[u8]) -> Result<(), Error> {
        self.step = 24;
        let head = [0, 24 + message.len() as u16, SEND_LOGIN].map(u16::to_le_bytes);
        let frame = [&[0xb0, 0, 0, 0], &other[..], own, other, &[0; 2], message, &[0; 2]];
        let [a, b, c, d, e, f, g] = frame;
        self.set(&[b"assoc_mgr_cmd\0", head.as_flattened(), a, b, c, d, e, f, g])
    }

    fn use_key(&mut self, own: &[u8; 16], other: &[u8; 6]) -> Result<(), Error> {
        let mut out = [0; 164];
        out[4] = 16;
        out[8..24].copy_from_slice(own);
        out[112] = 4; // AES
        out[156..162].copy_from_slice(other);
        self.set(&[b"wsec_key\0", &out])
    }

    fn use_group_key(&mut self, group: &GroupKey) -> Result<(), Error> {
        let mut out = [0; 164];
        (out[0], out[4]) = (group.number, group.length as u8);
        out[8..40].copy_from_slice(&group.key);
        out[112] = 4;
        if group.length == 32 {
            // TKIP. The two halves for checking are the other way around here.
            out[112] = 2;
            out[24..32].copy_from_slice(&group.key[24..]);
            out[32..40].copy_from_slice(&group.key[16..24]);
        }
        out[116] = 2; // for messages to everybody
        out[132] = 1; // the count is known
        out[140..144].copy_from_slice(&group.count[2..]);
        out[144..146].copy_from_slice(&group.count[..2]);
        self.set(&[b"wsec_key\0", &out])
    }
}

impl Connection {
    /// Handle one message, and send what is due. True: there may be more messages.
    /// What a search finds is given to `found`.
    pub fn work<H: Host>(&mut self, wifi: &mut Wifi<H>, now: u64, mut found: impl FnMut(Report)) -> Result<bool, End> {
        let report = wifi.search_report()?;
        let heard = match report {
            Report::Event(event, how, why, _) => Some((event, how, why, now - self.begin)),
            Report::Login(event, ..) => Some((event, 0, 0, now - self.begin)),
            _ => None,
        };
        if heard.is_some() {
            let last = self.heard.len() - 1;
            self.heard[self.heard.iter().position(|heard| heard.is_none()).unwrap_or(last)] = heard;
        }
        match report {
            Report::Event(event, how, why, link) => self.event(wifi, event, how, why, link, now)?,
            Report::Login(kind, from, to) => self.login(wifi, kind, from, to)?,
            Report::Frame(from, to) => self.frame(wifi, from, to, now)?,
            Report::Nothing => {}
            _ => found(report),
        }
        if self.up {
            // Sending overwrites what has arrived.
            if let Some(packet) = self.net.next(now).filter(|_| self.program.is_none()) {
                wifi.send_frame(&[packet])?;
            }
        } else if now > self.since + TIMEOUT {
            return Err(self.failed(if self.joined || self.login > 0 { End::Refused(0, self.login, 0) } else { End::NotFound }));
        }
        Ok(report != Report::Nothing)
    }

    /// Send another program's packet.
    pub fn send<H: Host>(&mut self, wifi: &mut Wifi<H>, packet: &[u8], now: u64) -> Result<(), End> {
        match self.net.carry(packet, now) {
            Some(Ok(head)) if self.up => wifi.send_frame(&[&head, packet])?,
            Some(Err(question)) if self.up => wifi.send_frame(&[question])?,
            _ => {}
        }
        Ok(())
    }

    /// The packet that `work` got for another program.
    pub fn arrived<'a, H: Host>(&mut self, wifi: &'a Wifi<H>) -> Option<&'a [u8]> {
        self.program.take().map(|(from, to)| wifi.part(from, to))
    }

    /// An access point does not say that the password is wrong. It just does not go on after
    /// our first answer.
    fn failed(&self, otherwise: End) -> End {
        if self.up {
            End::Lost
        } else if self.handshake.is_some() || self.login == 2 {
            End::WrongPassword
        } else {
            otherwise
        }
    }

    fn event<H: Host>(&mut self, wifi: &mut Wifi<H>, event: u32, how: u32, why: u32, link: bool, now: u64) -> Result<(), End> {
        const NO_NETWORKS: u32 = 3;
        if how != 0 && matches!(event, LOGIN | ANSWERED) {
            self.refused.get_or_insert(End::Refused(event, how, why));
        }
        match event {
            JOINED if how == 0 => self.joined(wifi, now),
            LINK if link => self.joined(wifi, now),
            JOINED if how == NO_NETWORKS && self.login == 0 => Err(End::NotFound),
            LINK if !self.joined => Ok(()), // still from before
            LOGIN | ANSWERED | BEGIN_LOGIN | BEGIN_LOGIN_NEW => Ok(()), // without data: nothing to do
            _ => Err(self.failed(self.refused.unwrap_or(End::Refused(event, how, why)))),
        }
    }

    /// The login of WPA3, before the firmware joins.
    fn login<H: Host>(&mut self, wifi: &mut Wifi<H>, kind: u32, from: usize, to: usize) -> Result<(), End> {
        let mut message = [0; sae::LONGEST + 64];
        let Some(message) = message.get_mut(..to - from) else { return Ok(()) };
        message.copy_from_slice(wifi.part(from, to));
        if self.security != Security::Wpa3 || self.up {
            return Ok(());
        }
        let mut answer = [0; sae::LONGEST];
        if kind != LOGIN {
            if self.sae.is_some() && kind != self.begun {
                return Ok(()); // the same news in the other form
            }
            self.begun = kind;
            // It has the address too, but not every firmware at the same place.
            let other = self.other;
            let length = self.password.iter().position(|&c| c == 0).unwrap_or(PASSWORD);
            let seed = wifi.random();
            let Some(sae) = Sae::new(&self.password[..length], self.own, other, &seed) else { return Err(End::WrongPassword) };
            let length = sae.first(&[], &mut answer);
            (self.sae, self.login, self.handshake) = (Some(sae), 1, None);
            wifi.guide(WAIT_FOR_LOGIN)?;
            return Ok(wifi.send_login(&self.own, &other, &answer[..length])?);
        }
        let Some(sae) = &mut self.sae else { return Ok(()) };
        match sae.receive(message, &mut answer) {
            Next::Nothing => {}
            Next::Send(length) => {
                if answer[2] == 2 {
                    self.login = 2;
                }
                wifi.send_login(&self.own, &self.other, &answer[..length])?;
            }
            Next::Done(key) => {
                (self.key, self.login) = (key, 3);
                wifi.guide(GO_ON)?;
            }
            Next::WrongPassword => return Err(End::WrongPassword),
            Next::Refused(why) => return Err(End::Refused(LOGIN, self.login, why as u32)),
        }
        Ok(())
    }

    fn joined<H: Host>(&mut self, wifi: &mut Wifi<H>, now: u64) -> Result<(), End> {
        if !core::mem::replace(&mut self.joined, true) {
            self.since = now;
            if self.security == Security::Open {
                self.start(wifi)?;
            }
        }
        Ok(())
    }

    fn start<H: Host>(&mut self, wifi: &mut Wifi<H>) -> Result<(), End> {
        self.up = true;
        Ok(wifi.save_power()?)
    }

    fn frame<H: Host>(&mut self, wifi: &mut Wifi<H>, from: usize, to: usize, now: u64) -> Result<(), End> {
        let frame = wifi.part(from, to);
        if frame.get(12..14) != Some(&HANDSHAKE) {
            if self.up && self.net.is_for_program(frame).is_some() {
                self.program = Some((from + FRAME, to));
            } else if self.up {
                if let Some(answer) = self.net.receive(frame, now) {
                    wifi.send_frame(&[answer])?;
                }
            }
            return Ok(());
        }
        if self.security == Security::Open || self.security == Security::Wpa3 && self.login != 3 {
            return Ok(());
        }
        // Asking the firmware something would overwrite the message.
        let mut message = [0; 768];
        let Some(message) = message.get_mut(..frame.len() - 14) else { return Ok(()) };
        message.copy_from_slice(&frame[14..]);
        let other: [u8; 6] = core::array::from_fn(|i| frame[6 + i]);
        self.joined(wifi, now)?;

        // The access point compares our choice with what it was told when we joined. The firmware
        // may have changed that a little.
        let mut chosen = [0; ELEMENTS];
        let mut length = 22;
        chosen[..length].copy_from_slice(&choice(self.security, self.pmf));
        if Handshake::is_first(message) {
            match wifi.ask(b"assoc_req_ies\0") {
                Ok(told) => {
                    if let Some(content) = element(told, chosen[0]).filter(|content| content.len() >= 20) {
                        chosen[1] = content.len() as u8;
                        length = 2 + content.len();
                        chosen[2..length].copy_from_slice(content);
                    }
                    // If it added this one, the access point wants to hear that too.
                    const MORE: u8 = 244;
                    if let Some(content) = element(told, MORE).filter(|content| content.len() <= 16) {
                        chosen[length..length + 2].copy_from_slice(&[MORE, content.len() as u8]);
                        chosen[length + 2..length + 2 + content.len()].copy_from_slice(content);
                        length += 2 + content.len();
                    }
                }
                Err(Error::Refused) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let handshake = self.handshake.get_or_insert_with(|| Handshake::new(self.key, (self.security, self.offered), self.own, other));
        let Some(step) = handshake.receive(message, now, &chosen[..length]) else { return Ok(()) };
        wifi.send_frame(&[&other, &self.own, &HANDSHAKE, &step.answer[..step.length]])?;
        if step.own.is_some() || step.group.is_some() || step.pmf.is_some() {
            wifi.host.wait_ms(20); // the answer must leave before the keys change
        }
        if let Some(key) = &step.own {
            wifi.use_key(key, &other)?;
        }
        if let Some(group) = &step.group {
            wifi.use_group_key(group)?;
        }
        if let Some(key) = step.pmf.as_ref().filter(|_| self.pmf) {
            wifi.use_group_key(key)?;
        }
        if handshake.done && !self.up {
            self.start(wifi)?;
        }
        Ok(())
    }
}
