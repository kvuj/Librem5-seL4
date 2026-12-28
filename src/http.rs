//! Ask a web server for something (HTTP/1.1), over a private connection (tls.rs).
//! No hardware, so it is tested on a computer (tests/tls.rs). Source: RFC 9112.

use crate::squash::inflate;
use crate::tls::{Error, Stream, Tls};

/// The servers want to know which program asks. It says nothing about the user.
const PROGRAM: &str = "l5os-map/0.1";

pub struct Answer {
    pub status: u32, // 200 is good
    pub length: usize,
    /// The connection can be used again.
    pub stays: bool,
}

const STRANGE: Error = Error::Strange(20);

/// What has arrived so far, in `buffer`.
struct Input<'a, 'b, S> {
    tls: &'a mut Tls<'b, S>,
    buffer: &'a mut [u8],
    length: usize,
}

impl<S: Stream> Input<'_, '_, S> {
    fn more(&mut self) -> Result<(), Error> {
        let room = &mut self.buffer[self.length..];
        if room.is_empty() {
            return Err(STRANGE);
        }
        self.length += self.tls.read(room)?;
        Ok(())
    }

    /// Where the first `end` after `from` begins.
    fn until(&mut self, mut from: usize, end: &[u8]) -> Result<usize, Error> {
        loop {
            if let Some(i) = self.buffer[from..self.length].windows(end.len()).position(|part| part == end) {
                return Ok(from + i);
            }
            from = from.max((self.length + 1).saturating_sub(end.len()));
            self.more()?;
        }
    }

    fn at_least(&mut self, length: usize) -> Result<(), Error> {
        while self.length < length {
            self.more()?;
        }
        Ok(())
    }
}

/// A line of the head, if it has this name.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let (found, value) = line.split_once(':')?;
    found.eq_ignore_ascii_case(name).then(|| value.trim())
}

/// Get what the server has at `path` into `out`. `buffer` must have room for all that arrives.
pub fn get<S: Stream>(tls: &mut Tls<S>, host: &str, path: &str, buffer: &mut [u8], out: &mut [u8]) -> Result<Answer, Error> {
    let mut length = 0;
    for part in ["GET ", path, " HTTP/1.1\r\nHost: ", host, "\r\nUser-Agent: ", PROGRAM, "\r\nAccept-Encoding: gzip\r\n\r\n"] {
        buffer.get_mut(length..length + part.len()).ok_or(STRANGE)?.copy_from_slice(part.as_bytes());
        length += part.len();
    }
    tls.write(&buffer[..length])?;

    let mut input = Input { tls, buffer, length: 0 };
    let head = input.until(0, b"\r\n\r\n")?;
    let start = head + 4;
    let (mut status, mut length, mut in_parts, mut packed, mut stays) = (0, None, false, false, true);
    for (i, line) in core::str::from_utf8(&input.buffer[..head]).map_err(|_| STRANGE)?.split("\r\n").enumerate() {
        if i == 0 {
            stays = line.starts_with("HTTP/1.1 ");
            status = line.split(' ').nth(1).and_then(|status| status.parse().ok()).ok_or(STRANGE)?;
        } else if let Some(value) = field(line, "Content-Length") {
            length = Some(value.parse::<u32>().map_err(|_| STRANGE)? as usize);
        } else if let Some(value) = field(line, "Transfer-Encoding") {
            in_parts = value.eq_ignore_ascii_case("chunked");
        } else if let Some(value) = field(line, "Content-Encoding") {
            packed = value.eq_ignore_ascii_case("gzip");
        } else if let Some(value) = field(line, "Connection") {
            stays &= !value.eq_ignore_ascii_case("close");
        }
    }

    let (from, to) = if in_parts {
        // Each part has its length before it. Move them together.
        let (mut at, mut end) = (start, start);
        loop {
            let line = input.until(at, b"\r\n")?;
            let size = core::str::from_utf8(&input.buffer[at..line]).unwrap_or("").split(';').next().unwrap_or("");
            let size = u32::from_str_radix(size.trim(), 16).map_err(|_| STRANGE)? as usize;
            at = line + 2;
            if size == 0 {
                // Perhaps more lines, then an empty one.
                input.until(line, b"\r\n\r\n")?;
                break (start, end);
            }
            input.at_least(at + size + 2)?;
            input.buffer.copy_within(at..at + size, end);
            (at, end) = (at + size + 2, end + size);
        }
    } else if let Some(length) = length {
        input.at_least(start + length)?;
        (start, start + length)
    } else {
        stays = false;
        while input.more().is_ok() {}
        (start, input.length)
    };
    let data = &input.buffer[from..to];
    let length = if packed {
        // No names or the like: only the ten bytes that are always there, and a sum at the end.
        let data = data.strip_prefix(&[0x1f, 0x8b, 8, 0]).filter(|data| data.len() > 14).ok_or(STRANGE)?;
        let length = inflate(&data[6..data.len() - 8], out).ok_or(STRANGE)?;
        if data[data.len() - 4..] != (length as u32).to_le_bytes() {
            return Err(STRANGE);
        }
        length
    } else {
        out.get_mut(..data.len()).ok_or(STRANGE)?.copy_from_slice(data);
        data.len()
    };
    Ok(Answer { status, length, stays })
}
