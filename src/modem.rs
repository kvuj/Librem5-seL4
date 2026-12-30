//! The modem: what to ask it and what its answers mean ("AT commands"), and what the GUI and the modem program tell each
//! other through shared memory. How the letters travel is in bin/modem.rs, so this is tested without a modem.
//! Sources: 3GPP TS 27.007 (network, calls), 27.005 (messages).

use crate::println;
use crate::sms::{self, Kind, Letters, Number, Sms};
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering::*};

const ADDR: usize = 0x9100_6000; // same address in both PDs

/// The most letters of a message, and of one that arrives in one piece. Longer ones become several.
pub const TEXT: usize = 480;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Off,
    /// By the switch at the side of the phone.
    SwitchedOff,
    Starting,
    /// It works by itself, without a connection to us, until we wake up.
    Quiet,
    NoSim,
    /// The card wants its number.
    Pin,
    /// After three wrong ones: only another phone and the letter from the operator help.
    Blocked,
    Searching,
    Ready,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Call {
    None,
    Dialing,
    /// At the other end.
    Ringing,
    Active,
    Incoming,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ask {
    Nothing,
    Dial,
    Answer,
    HangUp,
    Tone,
    Pin,
    Send,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sent {
    Nothing,
    Busy,
    Done,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wish {
    Off,
    Quiet,
    On,
}

/// Letters in shared memory, 0 at the end. They count once something else says that they are complete.
#[repr(C)]
struct Field<const N: usize>([AtomicU8; N]);

impl<const N: usize> Field<N> {
    fn set(&self, text: &str) {
        let letters = text.bytes().chain(core::iter::repeat(0));
        self.0.iter().zip(letters).for_each(|(to, letter)| to.store(letter, Relaxed));
    }
    fn get(&self) -> Letters<N> {
        let mut text = Letters::EMPTY;
        self.0.iter().map(|letter| letter.load(Relaxed)).take_while(|&letter| letter != 0).for_each(|letter| text.push(letter));
        text
    }
}

#[repr(C)]
pub struct Shared {
    // From the GUI:
    wish: AtomicU32,
    ask: AtomicU32,
    number: Field<24>,
    text: Field<TEXT>,
    speaker: AtomicU32, // the loudspeaker, not the one at the ear
    // From the modem program:
    state: AtomicU32,
    bars: AtomicU32,
    call: AtomicU32,
    sent: AtomicU32,
    caller: Field<24>,
    operator: Field<24>,
    // A message, until the GUI has saved it:
    arrived: AtomicU32,
    from: Field<24>,
    time: Field<16>,
    body: Field<TEXT>,
}

pub fn shared() -> &'static Shared {
    const { assert!(size_of::<Shared>() <= 4096) }
    unsafe { &*(ADDR as *const Shared) }
}

impl Shared {
    pub fn set_wish(&self, wish: Wish) -> bool {
        self.wish.swap(wish as u32, AcqRel) != wish as u32
    }
    pub fn wish(&self) -> Wish {
        [Wish::Off, Wish::Quiet, Wish::On][self.wish.load(Acquire).min(2) as usize]
    }
    /// False if the last one was not taken yet.
    pub fn ask(&self, ask: Ask, number: &str, text: &str) -> bool {
        if self.ask.load(Acquire) != 0 {
            return false;
        }
        self.number.set(number);
        self.text.set(text);
        if ask == Ask::Send {
            self.sent.store(Sent::Busy as u32, Release);
        }
        self.ask.store(ask as u32, Release);
        true
    }
    fn asked(&self) -> Option<(Ask, Number, Letters<TEXT>)> {
        use Ask::*;
        let ask = [Nothing, Dial, Answer, HangUp, Tone, Pin, Send][self.ask.load(Acquire).min(6) as usize];
        if ask == Nothing {
            return None;
        }
        let all = (ask, self.number.get(), self.text.get());
        self.number.set(""); // a card's number does not stay here
        self.ask.store(0, Release);
        Some(all)
    }

    pub fn set_state(&self, state: State) -> bool {
        self.state.swap(state as u32, AcqRel) != state as u32
    }
    pub fn state(&self) -> State {
        use State::*;
        [Off, SwitchedOff, Starting, Quiet, NoSim, Pin, Blocked, Searching, Ready][self.state.load(Acquire).min(8) as usize]
    }
    /// How good the connection is, 0 to 4.
    pub fn bars(&self) -> u32 {
        self.bars.load(Relaxed)
    }
    pub fn call(&self) -> Call {
        use Call::*;
        [None, Dialing, Ringing, Active, Incoming][self.call.load(Acquire).min(4) as usize]
    }
    pub fn set_speaker(&self, on: bool) {
        self.speaker.store(on as u32, Release);
    }
    pub fn speaker(&self) -> bool {
        self.speaker.load(Acquire) != 0
    }
    pub fn caller(&self) -> Number {
        self.caller.get()
    }
    pub fn operator(&self) -> Letters<24> {
        self.operator.get()
    }
    /// What became of the last message. The GUI is told once.
    pub fn sent(&self) -> Sent {
        use Sent::*;
        let sent = [Nothing, Busy, Done, Failed][self.sent.load(Acquire).min(3) as usize];
        if matches!(sent, Done | Failed) {
            self.sent.store(0, Release);
        }
        sent
    }
    /// A message that has arrived: from whom, when, what. It is there until `saved`.
    pub fn arrived(&self) -> Option<(Number, Letters<16>, Letters<TEXT>)> {
        (self.arrived.load(Acquire) != 0).then(|| (self.from.get(), self.time.get(), self.body.get()))
    }
    pub fn saved(&self) {
        self.arrived.store(0, Release);
    }
}

/// Our questions, the most urgent first.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u32)]
enum Question {
    HangUp,
    Answer,
    Dial,
    Tone,
    Calls,
    Quiet, // no echo of what we send
    Errors,
    Unlock,
    Card,
    Callers,
    Format,
    News,
    Names,
    Send,
    Remove,
    List,
    Network,
    Network4g,
    Operator,
    Signal,
}
use Question::*;

const ALL: [Question; 20] = [HangUp, Answer, Dial, Tone, Calls, Quiet, Errors, Unlock, Card, Callers, Format, News, Names, Send, Remove, List, Network, Network4g, Operator, Signal];
const KEPT: usize = 12; // parts of messages that we look at together

type Line = Letters<400>;

pub struct Modem {
    lines: [Line; crate::host::PORTS],
    wanted: u32, // questions, a bit for each
    asked: Option<(Question, u32)>, // and the seconds that are left for the answer
    seconds: u32,
    body: bool, // the modem waits for the message itself
    ready: bool, // the card is open
    network: [bool; 2],
    found: bool, // a call, in the current list
    missing: u32, // how often the list had none
    number: Number, // to dial, or for the message
    text: Letters<TEXT>,
    part: usize,
    id: u8,
    place: Option<u32>, // of the message whose letters are the next line
    kept: [Option<(u32, Sms)>; KEPT],
    remove: [Option<u32>; KEPT], // when the GUI has saved them
    rest: Option<(Number, u16)>, // the long message of which the GUI has the beginning
    pin: Letters<8>,
    pub news: bool, // the GUI should look
}

impl Modem {
    pub const NEW: Modem = Modem {
        lines: [Line::EMPTY; crate::host::PORTS],
        wanted: 1 << Quiet as u32 | 1 << Errors as u32 | 1 << Card as u32,
        asked: None,
        seconds: 0,
        body: false,
        ready: false,
        network: [false; 2],
        found: false,
        missing: 0,
        number: Number::EMPTY,
        text: Letters::EMPTY,
        part: 0,
        id: 0,
        place: None,
        kept: [None; KEPT],
        remove: [None; KEPT],
        rest: None,
        pin: Letters::EMPTY,
        news: false,
    };

    fn want(&mut self, question: Question) {
        self.wanted |= 1 << question as u32;
    }

    fn set_state(&mut self, state: State) {
        if shared().set_state(state) {
            println!("modem: {state:?}");
            self.news = true;
        }
    }

    fn set_call(&mut self, call: Call) {
        if shared().call.swap(call as u32, AcqRel) != call as u32 {
            println!("modem: call {call:?}"); // not with whom: the log is for others to read
            self.news = true;
        }
    }

    fn set_sent(&mut self, sent: Sent) {
        println!("modem: message {sent:?}");
        shared().sent.store(sent as u32, Release);
        self.news = true;
    }

    /// The connection to the modem is gone, so nothing that it said counts any more.
    pub fn forget(&mut self) {
        self.set_call(Call::None);
        if shared().sent.load(Acquire) == Sent::Busy as u32 {
            self.set_sent(Sent::Failed);
        }
        *self = Modem { news: self.news, id: self.id, ..Modem::NEW };
    }

    /// Once a second.
    pub fn tick(&mut self) {
        self.seconds += 1;
        if let Some((question, left)) = &mut self.asked {
            *left = left.saturating_sub(1);
            if *left == 0 {
                let question = *question;
                println!("modem: no answer to {question:?}");
                self.finish(question, false);
            }
        }
        if !self.ready {
            // The card needs some seconds after the start.
            if self.seconds % 3 == 0 {
                self.want(Card);
            }
            return;
        }
        if shared().call() != Call::None {
            self.want(Calls);
        }
        if self.seconds % 10 == 0 {
            [Network, Network4g, Operator, Signal].into_iter().for_each(|question| self.want(question));
        }
        // In case that its news got lost.
        if self.seconds % 60 == 0 {
            [Calls, List].into_iter().for_each(|question| self.want(question));
        }
    }

    /// What the GUI wants.
    pub fn look(&mut self) {
        if shared().arrived.load(Acquire) == 0 && self.remove.iter().any(Option::is_some) {
            self.want(Remove);
        }
        let sending = shared().sent.load(Acquire) == Sent::Busy as u32;
        let Some((ask, number, text)) = shared().asked() else { return };
        match ask {
            Ask::Dial => {
                self.number = sms::dialed(number.as_str());
                shared().caller.set(self.number.as_str());
                self.missing = 0;
                self.set_call(Call::Dialing);
                self.want(Dial);
            }
            Ask::Answer => self.want(Answer),
            Ask::HangUp => {
                self.wanted &= !(1 << Dial as u32 | 1 << Answer as u32);
                self.want(HangUp);
            }
            Ask::Tone => {
                self.pin = Letters::new(number.as_str());
                self.want(Tone);
            }
            Ask::Pin => {
                self.pin = Letters::new(number.as_str());
                self.want(Unlock);
            }
            Ask::Send if sending => {
                (self.number, self.text, self.part) = (number, text, 0);
                self.id = self.id.wrapping_add(1);
                if self.ready { self.want(Send) } else { self.set_sent(Sent::Failed) }
            }
            _ => {}
        }
    }

    /// What to send to the modem now, if it is not busy with an answer.
    pub fn next(&mut self) -> Option<Letters<400>> {
        if self.body {
            self.body = false;
            let (hex, _) = sms::write(self.number.as_str(), self.text.as_str(), self.id, self.part)?;
            return Some(Letters::new(hex.as_str()));
        }
        if self.asked.is_some() {
            return None;
        }
        let question = ALL.into_iter().find(|&question| self.wanted & 1 << question as u32 != 0)?;
        self.wanted &= !(1 << question as u32);
        let mut out = Letters::<400>::EMPTY;
        let done = match question {
            HangUp => write!(out, "AT+CHUP"),
            Answer => write!(out, "ATA"),
            Dial => write!(out, "ATD{};", self.number.as_str()),
            Tone => write!(out, "AT+VTS={}", self.pin.as_str()),
            Calls => {
                self.found = false;
                write!(out, "AT+CLCC")
            }
            Quiet => write!(out, "ATE0"),
            Errors => write!(out, "AT+CMEE=1"),
            Unlock => write!(out, "AT+CPIN=\"{}\"", self.pin.as_str()),
            Card => write!(out, "AT+CPIN?"),
            Callers => write!(out, "AT+CLIP=1"),
            Format => write!(out, "AT+CMGF=0"),
            News => write!(out, "AT+CNMI=2,1,0,0,0"),
            Names => write!(out, "AT+COPS=3,0"),
            Send => match sms::write(self.number.as_str(), self.text.as_str(), self.id, self.part) {
                Some((_, length)) => write!(out, "AT+CMGS={length}"),
                None => {
                    self.set_sent(Sent::Failed);
                    return None;
                }
            },
            Remove => {
                let place = self.remove.iter_mut().find_map(Option::take)?;
                write!(out, "AT+CMGD={place}")
            }
            List => {
                // One after the other: first the GUI saves what we have.
                if shared().arrived.load(Acquire) != 0 || self.remove.iter().any(Option::is_some) {
                    return None;
                }
                self.kept = [None; KEPT];
                write!(out, "AT+CMGL=4")
            }
            Network => write!(out, "AT+CREG?"),
            Network4g => write!(out, "AT+CEREG?"),
            Operator => write!(out, "AT+COPS?"),
            Signal => write!(out, "AT+CSQ"),
        };
        done.ok()?;
        if matches!(question, Unlock | Tone) {
            self.pin = Letters::EMPTY;
        }
        self.asked = Some((question, if matches!(question, Send | Dial | Answer) { 60 } else { 10 }));
        let _ = out.write_char('\n'); // as the end of a line, see bin/modem.rs
        Some(out)
    }

    /// A letter from one of the modem's ports.
    pub fn letter(&mut self, port: usize, letter: u8) {
        match letter {
            b'\r' | b'\n' => {
                let line = core::mem::replace(&mut self.lines[port], Line::EMPTY);
                if !line.is_empty() {
                    self.line(line.as_str());
                }
            }
            _ => {
                self.lines[port].push(letter);
                if self.lines[port].as_str() == "> " && matches!(self.asked, Some((Send, _))) {
                    (self.lines[port], self.body) = (Line::EMPTY, true);
                }
            }
        }
    }

    fn line(&mut self, line: &str) {
        if let Some(place) = self.place.take() {
            match (sms::read(line), self.kept.iter_mut().find(|kept| kept.is_none())) {
                (Some(message), Some(kept)) => *kept = Some((place, message)),
                (None, _) => println!("modem: a message that is not understood"),
                _ => {}
            }
            return;
        }
        let (name, rest) = line.split_once(": ").unwrap_or((line, ""));
        let field = |i: usize| rest.split(',').nth(i).unwrap_or("").trim_matches('"');
        let value = |i: usize| field(i).parse::<u32>().ok();
        match name {
            "OK" => {
                if let Some((question, _)) = self.asked {
                    self.finish(question, true);
                }
            }
            "ERROR" | "+CME ERROR" | "+CMS ERROR" => {
                let Some((question, _)) = self.asked else { return };
                if question != Network4g {
                    println!("modem: {question:?} is refused, {line}");
                }
                if question == Card {
                    // 10: no card. 14: it is not ready yet.
                    match value(0) {
                        Some(10 | 13 | 15) => self.set_state(State::NoSim),
                        _ => {}
                    }
                }
                self.finish(question, false);
            }
            "+CPIN" => match rest {
                "READY" => {
                    if !self.ready {
                        self.ready = true;
                        [Callers, Format, News, Names, Calls, List, Network, Network4g, Operator, Signal].into_iter().for_each(|question| self.want(question));
                        self.set_state(State::Searching);
                    }
                }
                "SIM PIN" => self.set_state(State::Pin),
                _ => self.set_state(State::Blocked),
            },
            "+CREG" | "+CEREG" => {
                // At home, or as a guest.
                self.network[(name == "+CEREG") as usize] = matches!(value(1).or(value(0)), Some(1 | 5));
                if self.ready {
                    let on = self.network[0] || self.network[1];
                    self.set_state(if on { State::Ready } else { State::Searching });
                }
            }
            "+COPS" => {
                let before = shared().operator();
                shared().operator.set(field(2));
                self.news |= before != shared().operator();
            }
            "+CSQ" => {
                let bars = match value(0) { Some(20..=31) => 4, Some(15..=19) => 3, Some(10..=14) => 2, Some(2..=9) => 1, _ => 0 };
                self.news |= shared().bars.swap(bars, Relaxed) != bars;
            }
            "RING" | "+CRING" => {
                if shared().call() == Call::None {
                    shared().caller.set("");
                    self.set_call(Call::Incoming);
                }
                self.missing = 0;
                self.want(Calls);
            }
            "+CLIP" if shared().call() == Call::Incoming => {
                shared().caller.set(field(0));
                self.news = true;
            }
            "NO CARRIER" | "BUSY" | "NO ANSWER" | "NO DIALTONE" => {
                self.missing = 1;
                self.want(Calls);
                if let Some((question @ (Dial | Answer), _)) = self.asked {
                    self.finish(question, false);
                }
            }
            // Only voice, and only the first one.
            "+CLCC" if value(3) == Some(0) && !self.found => {
                (self.found, self.missing) = (true, 0);
                if !field(5).is_empty() {
                    let before = shared().caller();
                    shared().caller.set(field(5));
                    self.news |= before != shared().caller();
                }
                match value(2) {
                    Some(0 | 1) => self.set_call(Call::Active),
                    Some(2) => self.set_call(Call::Dialing),
                    Some(3) => self.set_call(Call::Ringing),
                    Some(4) => self.set_call(Call::Incoming),
                    _ => {}
                }
            }
            "+CMTI" => self.want(List),
            "+CMGL" => self.place = value(0).filter(|_| matches!(value(1), Some(0 | 1))).or(Some(u32::MAX)),
            _ => {}
        }
    }

    fn finish(&mut self, question: Question, good: bool) {
        self.asked = None;
        self.body = false;
        match question {
            Unlock => {
                self.want(Card);
                if !good {
                    self.news = true;
                }
            }
            Dial if !good => self.set_call(Call::None),
            Answer | HangUp | Dial => self.want(Calls),
            Calls if good && !self.found => {
                // Right after dialing the list may not have it yet.
                self.missing += 1;
                if shared().call() != Call::Dialing || self.missing >= 3 {
                    self.set_call(Call::None);
                }
            }
            Send if good => {
                self.part += 1;
                if self.part < sms::parts(self.text.as_str()) { self.want(Send) } else { self.set_sent(Sent::Done) }
            }
            Send => self.set_sent(Sent::Failed),
            Remove if self.remove.iter().any(Option::is_some) => self.want(Remove),
            Remove => self.want(List),
            List if good => self.deliver(),
            _ => {}
        }
    }

    /// Give the GUI the first message that is complete. The next one follows when it has saved it.
    fn deliver(&mut self) {
        self.kept.iter_mut().for_each(|kept| *kept = kept.filter(|(place, _)| *place != u32::MAX));
        let full = self.kept.iter().all(Option::is_some);
        for (_, first) in self.kept.into_iter().flatten() {
            let (id, total, _) = first.part;
            let part = |number: u8| self.kept.iter().flatten().find(|(_, sms)| sms.part == (id, total, number) && sms.from == first.from);
            // A part that never comes must not keep all others out.
            let more = self.rest.is_some_and(|rest| rest == (first.from, id));
            if !full && !more && !(1..=total).all(|number| part(number).is_some()) {
                continue;
            }
            let mut text = Letters::<TEXT>::EMPTY;
            let mut remove = [None; KEPT];
            if total <= 1 {
                remove[0] = self.kept.iter().flatten().find(|(_, sms)| sms.part == first.part && sms.from == first.from && sms.time == first.time && sms.text == first.text).map(|(place, _)| *place);
                match first.kind {
                    Kind::Text => first.text.as_str().bytes().for_each(|c| text.push(c)),
                    Kind::Pictures => { let _ = text.write_str("(A message with pictures: this phone cannot load it yet)"); }
                    Kind::Other => { let _ = text.write_str("(Data for a program)"); }
                }
            } else {
                // Three parts have room; more follow as the next message.
                let there = (1..=total).filter_map(|number| part(number));
                self.rest = (there.clone().count() > 3).then_some((first.from, id));
                for (i, (place, sms)) in there.take(3).enumerate() {
                    remove[i] = Some(*place);
                    sms.text.as_str().bytes().for_each(|c| text.push(c));
                }
            }
            self.remove = remove;
            shared().from.set(first.from.as_str());
            shared().time.set(first.time.as_str());
            shared().body.set(text.as_str());
            shared().arrived.store(1, Release);
            println!("modem: a message has arrived");
            self.news = true;
            return;
        }
    }
}

impl<const N: usize> Write for Letters<N> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        text.bytes().for_each(|c| self.push(c));
        Ok(())
    }
}
