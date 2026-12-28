//! Run by tests/tls.sh, which makes the certificates.
#[path = "../src/cert.rs"]
mod cert;
#[path = "../src/ecdsa.rs"]
mod ecdsa;
#[path = "../src/sha384.rs"]
mod sha384;
#[path = "../src/sae.rs"]
#[allow(dead_code)]
mod sae;
#[path = "../src/tls.rs"]
mod tls;
#[path = "../src/wpa.rs"]
#[allow(dead_code)]
mod wpa;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering::SeqCst};
use std::time::Duration;
use tls::{Error, Memory, Stream, Tls};

/// `harm`: change this byte of what arrives. `small`: it arrives in small pieces.
struct Tcp {
    socket: TcpStream,
    harm: Option<usize>,
    small: bool,
    count: usize,
}

impl Stream for Tcp {
    fn write(&mut self, data: &[u8]) -> Option<()> {
        self.socket.write_all(data).ok()
    }
    fn read(&mut self, out: &mut [u8]) -> Option<usize> {
        let most = if self.small { out.len().min(7) } else { out.len() };
        let count = self.socket.read(&mut out[..most]).ok()?;
        if let Some(at) = self.harm.filter(|at| (self.count..self.count + count).contains(at)) {
            out[at - self.count] ^= 1;
        }
        self.count += count;
        Some(count)
    }
}

struct Server(Child, u16);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = (self.0.kill(), self.0.wait());
    }
}

fn dir() -> String {
    std::env::var("TLS_DIR").expect("run tests/tls.sh")
}

static PORT: AtomicU16 = AtomicU16::new(0);

/// A server that answers "GET /name" with the file.
fn server(certificate: &str, chain: &str, more: &[&str]) -> Server {
    let port = 20000 + std::process::id() as u16 % 20000 + PORT.fetch_add(1, SeqCst);
    let file = |name: &str| format!("{}/{name}", std::fs::canonicalize(dir()).unwrap().display());
    let child = Command::new("openssl")
        .args(["s_server", "-quiet", "-WWW", "-accept", &format!("127.0.0.1:{port}")])
        .args(["-cert", &file(&format!("{certificate}.pem")), "-key", &file(&format!("{certificate}.key")), "-cert_chain", &file(chain)])
        .args(more).current_dir(dir()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let server = Server(child, port);
    for _ in 0..200 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() { return server }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("no server");
}

fn tcp(host: &str, port: u16) -> Tcp {
    let socket = TcpStream::connect((host, port)).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    Tcp { socket, harm: None, small: false, count: 0 }
}

fn random() -> [u8; 96] {
    let mut out = [0; 96];
    std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut out).unwrap();
    out
}

fn now() -> u64 {
    let out = Command::new("date").args(["-u", "+%Y%m%d%H%M%S"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().parse().unwrap()
}

fn root() -> Vec<u8> {
    std::fs::read(dir() + "/root.roots").unwrap()
}

fn get(stream: Tcp, host: &str, path: &str, now: u64, root: &[u8]) -> Result<Vec<u8>, Error> {
    let mut memory = Box::new(Memory::NEW);
    let mut tls = Tls::connect(stream, &mut memory, host, &random(), now, root)?;
    tls.write(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: l5os-test/0.1\r\nConnection: close\r\n\r\n").as_bytes())?;
    let (mut all, mut part) = (vec![], [0; 1000]);
    while let Ok(count) = tls.read(&mut part) { all.extend_from_slice(&part[..count]) }
    Ok(all)
}

fn try_it(certificate: &str, chain: &str, host: &str, more: &[&str]) -> Result<(), Error> {
    let server = server(certificate, chain, more);
    get(tcp("127.0.0.1", server.1), host, "/root.pem", now(), &root()).map(|_| ())
}

/// The same for a server that only knows TLS 1.2.
const OLD: [&[&str]; 3] = [&["-tls1_2"], &["-tls1_2", "-sigalgs", "RSA+SHA256"], &["-tls1_2", "-cipher", "ECDHE-RSA-AES128-GCM-SHA256", "-num_tickets", "0"]];

#[test]
fn a_large_file_arrives_as_it_was() {
    let data: Vec<u8> = (0..300_000u32).map(|i| (i * i >> 7) as u8).collect();
    std::fs::write(dir() + "/large", &data).unwrap();
    for more in [&[][..], OLD[0], OLD[1], OLD[2]] {
        let server = server("good", "middle.pem", more);
        for small in [false, true] {
            let answer = get(Tcp { small, ..tcp("127.0.0.1", server.1) }, "maps.test", "/large", now(), &root()).unwrap();
            assert!(answer.ends_with(&data), "{} bytes", answer.len());
        }
    }
}

#[test]
fn only_the_right_server_is_trusted() {
    assert_eq!(try_it("plain", "middle.pem", "maps.test", &[]), Ok(()));
    assert_eq!(try_it("good", "middle.pem", "MAPS.test", &[]), Ok(()));
    assert_eq!(try_it("good", "middle.pem", "a.wild.test", &[]), Ok(()));
    for (certificate, chain, host) in [
        ("good", "middle.pem", "other.test"),
        ("good", "middle.pem", "wild.test"),
        ("good", "middle.pem", "a.b.wild.test"),
        ("good", "root.pem", "maps.test"),           // the one between is missing
        ("old", "middle.pem", "maps.test"),          // over
        ("unknown", "middle.pem", "maps.test"),      // with something critical that we do not know
        ("foreign", "other.pem", "maps.test"),       // a root with the same name, but another key
        ("forged", "forged-chain.pem", "maps.test"), // signed by one that may not sign
    ] {
        assert_eq!(try_it(certificate, chain, host, &[]), Err(Error::NotTrusted), "{certificate} {host}");
        assert_eq!(try_it(certificate, chain, host, OLD[0]), Err(Error::NotTrusted), "{certificate} {host}, TLS 1.2");
    }
    for (roots, good) in [("both", true), ("ended", false)] {
        let server = server("good", "middle.pem", &[]);
        let roots = std::fs::read(format!("{}/{roots}.roots", dir())).unwrap();
        assert_eq!(get(tcp("127.0.0.1", server.1), "maps.test", "/root.pem", now(), &roots).is_ok(), good);
        assert!(get(tcp("127.0.0.1", server.1), "maps.test", "/root.pem", now(), &roots[..roots.len() - 1]).is_err());
    }
    let server = server("good", "middle.pem", &[]);
    for wrong_time in [20200101000000, now() + 1_00_00_00_00_00] {
        assert_eq!(get(tcp("127.0.0.1", server.1), "maps.test", "/", wrong_time, &root()), Err(Error::NotTrusted));
    }
}

#[test]
fn servers_that_know_other_ways_only() {
    for more in [&["-tls1_2", "-cipher", "ECDHE-RSA-AES256-GCM-SHA384"][..], &["-tls1_2", "-cipher", "AES128-GCM-SHA256"], &["-tls1_2", "-no_ems"], &["-tls1_1"], &["-ciphersuites", "TLS_AES_256_GCM_SHA384"], &["-groups", "X25519"], &["-sigalgs", "rsa_pss_rsae_sha512"]] {
        assert!(matches!(try_it("good", "middle.pem", "maps.test", more), Err(Error::Strange(_))), "{more:?}");
    }
}

#[test]
fn certificates_on_curves() {
    let read = |name: &str| std::fs::read(format!("{}/{name}.roots", dir())).unwrap();
    let ask = |certificate: &str, chain: &str, more: &[&str], roots: &[u8], host: &str| {
        let server = server(certificate, chain, more);
        get(tcp("127.0.0.1", server.1), host, "/root.pem", now(), roots).map(|_| ())
    };
    let roots = read("ec");
    for (certificate, chain, old) in [
        ("ecleaf", "ecmiddle.pem", true),
        ("ecleaf384", "ecmiddle.pem", false), // in TLS 1.2 it needs a curve that we do not offer
        ("ecdirect", "ecdirect.pem", true),
        ("ecrsa", "ecmiddle.pem", true),
        ("rsa384", "rsa384.pem", true),
        ("rsaec", "rsaec.pem", true),
    ] {
        assert_eq!(ask(certificate, chain, &[], &roots, "maps.test"), Ok(()), "{certificate}");
        assert_eq!(ask(certificate, chain, OLD[0], &roots, "maps.test").is_ok(), old, "{certificate}, TLS 1.2");
        assert_eq!(ask(certificate, chain, &[], &roots, "other.test"), Err(Error::NotTrusted), "{certificate}");
    }
    assert_eq!(ask("ecleaf", "ecmiddle.pem", &[], &read("ec1"), "maps.test"), Err(Error::NotTrusted));
    assert_eq!(ask("ecleaf", "ecleaf.pem", &[], &roots, "maps.test"), Err(Error::NotTrusted));
    assert!(ask("ec521", "ecmiddle.pem", &[], &roots, "maps.test").is_err());
}

/// A server that can do TLS 1.3 says so in 1.2. Then somebody has changed our first message.
#[test]
fn nobody_can_force_the_older_way() {
    for (mark, seen) in [(b"DOWNGRD\x01", true), (b"DOWNGRD\x00", true), (b"nothing.", false)] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut socket = listener.accept().unwrap().0;
            let _ = socket.read(&mut [0; 600]);
            let hello = [&[2, 0, 0, 44, 3, 3][..], &[7; 24], mark, &[0, 0xc0, 0x2f, 0, 0, 4, 0, 23, 0, 0]].concat();
            let _ = socket.write_all(&[&[22, 3, 3, 0, 48][..], &hello].concat());
        });
        let result = get(tcp("127.0.0.1", port), "maps.test", "/", now(), &root());
        assert_eq!(result, Err(if seen { Error::Strange(2) } else { Error::Lost }));
    }
}

/// Whatever is changed on the way: it is noticed, and never leads to wrong data.
#[test]
fn nothing_can_be_changed_on_the_way() {
    for more in [&[][..], OLD[0]] {
        harmed(server("good", "middle.pem", more));
        harmed(server("ecleaf", "ecmiddle.pem", more));
    }
}

fn harmed(server: Server) {
    let roots = std::fs::read(dir() + "/ec.roots").unwrap();
    let right = get(tcp("127.0.0.1", server.1), "maps.test", "/root.pem", now(), &roots).unwrap();
    for harm in (0..6500).step_by(97) {
        let stream = Tcp { harm: Some(harm), ..tcp("127.0.0.1", server.1) };
        stream.socket.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        if let Ok(answer) = get(stream, "maps.test", "/root.pem", now(), &roots) {
            assert!(right.starts_with(&answer), "byte {harm}");
        }
    }
}

#[test]
#[ignore]
fn the_real_servers() {
    let root = include_bytes!("../src/roots/mozilla.bin");
    // This one has a certificate on a curve. Only its first page.
    let answer = get(tcp("tileserver.gnome.org", 443), "tileserver.gnome.org", "/", now(), root).unwrap();
    println!("tileserver.gnome.org: {} bytes: {}", answer.len(), String::from_utf8_lossy(&answer[..15]));
    let start = std::time::Instant::now();
    let answer = get(tcp("vector.openstreetmap.org", 443), "vector.openstreetmap.org", "/shortbread_v1/14/8508/5974.mvt", now(), root).unwrap();
    println!("{} bytes in {:?}: {}", answer.len(), start.elapsed(), String::from_utf8_lossy(&answer[..15]));
    assert!(answer.starts_with(b"HTTP/1.1 200"));
}
