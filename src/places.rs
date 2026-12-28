//! The search for an address: the question for the server, and what it answers. The server speaks as
//! Photon does (github.com/komoot/photon) or as Nominatim (nominatim.org), both with JSON. No hardware, so it is tested on a computer (tests/map.rs).

/// Text that we can draw: accents are left out. None if there is a letter that we do not know.
pub fn plain(c: char) -> Option<u8> {
    const LATIN: &[u8; 192] = b"AAAAAAACEEEEIIIIDNOOOOOxOUUUUYTsaaaaaaaceeeeiiiidnooooo/ouuuuyty\
        AaAaAaCcCcCcCcDdDdEeEeEeEeEeGgGgGgGgHhHhIiIiIiIiIiIiJjKkkLlLlLlLlLlNnNnNnnNnOoOoOoOoRrRrRrSsSsSsSsTtTtTtUuUuUuUuUuUuWwYyYZzZzZzs";
    match c {
        ' '..='~' => Some(c as u8),
        '\u{c0}'..='\u{17f}' => Some(LATIN[c as usize - 0xc0]),
        '\u{2018}' | '\u{2019}' | '\u{2bc}' => Some(b'\''),
        '\u{2010}'..='\u{2014}' => Some(b'-'),
        '\u{218}' | '\u{219}' => Some(b"Ss"[c as usize & 1]),
        '\u{21a}' | '\u{21b}' => Some(b"Tt"[c as usize & 1]),
        '\u{a0}' => Some(b' '),
        _ => None,
    }
}

pub const NAME: usize = 104;

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(C)]
pub struct Place {
    pub name: [u8; NAME], // filled up with zeros
    /// Its middle: from 0 (west, north) to 1 of the world's map.
    pub x: f64,
    pub y: f64,
    /// The larger of its width and height there.
    pub extent: f64,
}

impl Place {
    pub const NONE: Place = Place { name: [0; NAME], x: 0.0, y: 0.0, extent: 0.0 };

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name).unwrap_or("").trim_end_matches('\0')
    }
}

/// The question as a part of a web address.
pub fn encode(text: &str, out: &mut [u8]) -> usize {
    let mut length = 0;
    for c in text.bytes() {
        let digit = |n: u8| b"0123456789ABCDEF"[n as usize & 15];
        let (code, count) = if c.is_ascii_alphanumeric() { ([c, 0, 0], 1) } else { ([b'%', digit(c >> 4), digit(c)], 3) };
        let Some(room) = out.get_mut(length..length + count) else { break };
        room.copy_from_slice(&code[..count]);
        length += count;
    }
    length
}

/// The place on the world's map ("Web Mercator") for degrees north and east.
pub fn place(north: f64, east: f64) -> (f64, f64) {
    use core::f64::consts::PI;
    let angle = north.clamp(-85.0, 85.0) * PI / 180.0;
    let (mut term, mut sine) = (angle, angle);
    for i in 1..10 {
        term *= -angle * angle / (2 * i * (2 * i + 1)) as f64;
        sine += term;
    }
    // ln((1 + sine) / (1 - sine)), first down to a number near 1.
    let (mut number, mut log) = ((1.0 + sine) / (1.0 - sine), 0.0);
    while number > 1.5 {
        (number, log) = (number / 2.0, log + core::f64::consts::LN_2);
    }
    while number < 0.7 {
        (number, log) = (number * 2.0, log - core::f64::consts::LN_2);
    }
    let t = (number - 1.0) / (number + 1.0);
    let mut power = t;
    for i in 0..14 {
        log += 2.0 * power / (2 * i + 1) as f64;
        power *= t * t;
    }
    ((east + 180.0) / 360.0, 0.5 - log / (4.0 * PI))
}

/// One piece of JSON: a sign, or the raw content of a text or number.
#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    Sign(u8),
    Text(&'a str),
    Other(&'a str),
}

fn next<'a>(data: &mut &'a str) -> Option<Token<'a>> {
    let rest = data.trim_start();
    let first = *rest.as_bytes().first()?;
    let (token, end) = match first {
        b'"' => {
            let mut bytes = rest.bytes().enumerate().skip(1);
            let end = loop {
                match bytes.next()? {
                    (_, b'\\') => _ = bytes.next()?,
                    (i, b'"') => break i,
                    _ => {}
                }
            };
            (Token::Text(&rest[1..end]), end + 1)
        }
        b'{' | b'}' | b'[' | b']' | b':' | b',' => (Token::Sign(first), 1),
        _ => {
            let end = rest.find([',', '}', ']', ':', '"', '{', '[']).filter(|&end| end > 0)?;
            (Token::Other(rest[..end].trim_end()), end)
        }
    };
    *data = &rest[end..];
    Some(token)
}

/// The letters of a text in JSON.
fn letters(text: &str) -> impl Iterator<Item = char> + '_ {
    let mut rest = text.chars();
    core::iter::from_fn(move || match rest.next()? {
        '\\' => match rest.next()? {
            'u' => char::from_u32((0..4).try_fold(0, |sum, _| Some(sum << 4 | rest.next()?.to_digit(16)?))?).or(Some('?')),
            'n' | 't' | 'r' | 'b' | 'f' => Some(' '),
            other => Some(other),
        },
        other => Some(other),
    })
}

/// The parts of a name, with something between them.
fn join<'a>(name: &mut [u8; NAME], parts: impl Iterator<Item = (&'a str, &'a str)>) {
    let mut at = 0;
    for (between, part) in parts.filter(|(_, part)| !part.is_empty()) {
        let between = if at == 0 { "" } else { between };
        for c in between.chars().chain(letters(part)) {
            let Some(to) = name.get_mut(at) else { return };
            (*to, at) = (plain(c).unwrap_or(b'?'), at + 1);
        }
    }
}

/// Photon's answer (GeoJSON): { "features": [ { "properties": { "name": .. }, "geometry": { "coordinates": [east, north] } } ] }
fn read_photon(data: &mut &str, places: &mut [Place]) -> Option<usize> {
    const NAMES: [&str; 5] = ["name", "housenumber", "street", "city", "country"];
    let (mut depth, mut count, mut key, mut number) = (0, 0, "", 0);
    let mut names = [""; 5];
    let (mut middle, mut borders) = ([None; 2], [None; 4]); // east, north; west, north, east, south
    let mut found = false;
    loop {
        let token = next(data)?;
        match token {
            Token::Sign(b'{' | b'[') => (depth, number) = (depth + 1, 0),
            Token::Sign(b'}' | b']') => {
                (depth, number, key) = (depth - 1, 0, "");
                // 1 is the answer, 2 the list, 3 a place.
                if depth == 2 {
                    let good = |at: Option<f64>| at.filter(|at| (-180.0..=180.0).contains(at));
                    if let (Some(east), Some(north)) = (good(middle[0]), good(middle[1])) {
                        let Some(to) = places.get_mut(count) else { return Some(count) };
                        let [name, house, street, city, country] = names;
                        let city = if city == name { "" } else { city };
                        let country = if country == name { "" } else { country };
                        *to = Place::NONE;
                        join(&mut to.name, [(", ", name), (", ", house), (if house.is_empty() { ", " } else { " " }, street), (", ", city), (", ", country)].into_iter());
                        (to.x, to.y) = place(north, east);
                        if let [Some(west), Some(north), Some(east), Some(south)] = borders.map(good) {
                            let (top_left, bottom_right) = (place(north, west), place(south, east));
                            to.extent = (bottom_right.0 - top_left.0).max(bottom_right.1 - top_left.1).clamp(0.0, 1.0);
                        }
                        count += 1;
                    }
                    (names, middle, borders) = ([""; 5], [None; 2], [None; 4]);
                }
                if depth == 0 {
                    return found.then_some(count);
                }
            }
            Token::Sign(b',') => number += 1,
            Token::Sign(_) => {}
            Token::Text(text) | Token::Other(text) => {
                // A name has a colon behind it.
                if data.trim_start().starts_with(':') {
                    (key, number) = (text, 0);
                    found |= depth == 1 && text == "features";
                } else if let Some(to) = NAMES.iter().position(|name| *name == key).filter(|_| depth == 4) {
                    names[to] = text;
                } else if let Some(to) = middle.get_mut(number).filter(|_| depth == 5 && key == "coordinates") {
                    *to = text.parse().ok();
                } else if let Some(to) = borders.get_mut(number).filter(|_| depth == 5 && key == "extent") {
                    *to = text.parse().ok();
                }
            }
        }
    }
}

/// Read the server's list of places. Returns how many there are.
pub fn read(mut data: &str, places: &mut [Place]) -> Option<usize> {
    let data = &mut data;
    if data.trim_start().starts_with('{') {
        return read_photon(data, places);
    }
    if next(data)? != Token::Sign(b'[') {
        return None;
    }
    let mut count = 0;
    loop {
        match next(data)? {
            Token::Sign(b',') => continue,
            Token::Sign(b'{') => {}
            Token::Sign(b']') => return Some(count),
            _ => return None,
        }
        let mut place_name = [0; NAME];
        let (mut north, mut east) = (None, None);
        let mut borders = [0.0; 4]; // south, north, west, east
        loop {
            let name = match next(data)? {
                Token::Text(name) => name,
                Token::Sign(b',') => continue,
                Token::Sign(b'}') => break,
                _ => return None,
            };
            if next(data)? != Token::Sign(b':') {
                return None;
            }
            let (mut depth, mut number) = (0, 0);
            loop {
                let token = next(data)?;
                match token {
                    Token::Sign(b'{' | b'[') => depth += 1,
                    Token::Sign(b'}' | b']') => depth -= 1,
                    Token::Text(text) | Token::Other(text) => match name {
                        "lat" => north = text.parse::<f64>().ok(),
                        "lon" => east = text.parse::<f64>().ok(),
                        "display_name" => {
                            let text = letters(text).map(|c| plain(c).unwrap_or(b'?'));
                            place_name.iter_mut().zip(text).for_each(|(to, c)| *to = c);
                        }
                        "boundingbox" if number < 4 => {
                            borders[number] = text.parse().ok()?;
                            number += 1;
                        }
                        _ => {}
                    },
                    _ => {}
                }
                if depth <= 0 {
                    break;
                }
            }
        }
        let good = |number: &f64| (-180.0..=180.0).contains(number);
        if let (Some(north), Some(east)) = (north.filter(good), east.filter(good)) {
            let Some(to) = places.get_mut(count) else { return Some(count) };
            let (x, y) = place(north, east);
            let (top_left, bottom_right) = (place(borders[1], borders[2]), place(borders[0], borders[3]));
            let extent = (bottom_right.0 - top_left.0).max(bottom_right.1 - top_left.1).clamp(0.0, 1.0);
            *to = Place { name: place_name, x, y, extent };
            count += 1;
        }
    }
}
