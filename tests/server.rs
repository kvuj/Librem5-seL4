// A router for tests: it gives addresses, knows names, and tells the time. Used by net.rs and brcm.rs.
pub const PHONE: [u8; 6] = [2, 3, 4, 5, 6, 7];
pub const ROUTER: [u8; 6] = [10, 11, 12, 13, 14, 15];
pub const US: [u8; 4] = [192, 168, 7, 23];
pub const GATE: [u8; 4] = [192, 168, 7, 1];
pub const CLOCK: [u8; 4] = [162, 159, 200, 123];
pub const UTC: u64 = 1_798_200_000; // 25 December 2026

pub struct Server {
    pub now: u64, // our clock, ms
    pub silent: bool,
    pub refuse: bool,
    pub option_42: bool,
    pub era: u64, // seconds to add
    pub log: Vec<&'static str>,
}

fn sum(data: &[u8]) -> u16 {
    let mut s: u32 = data.chunks(2).map(|w| u16::from_be_bytes([w[0], *w.get(1).unwrap_or(&0)]) as u32).sum();
    while s >> 16 != 0 { s = (s & 0xffff) + (s >> 16) }
    s as u16
}

pub fn udp(from: [u8; 4], to: [u8; 4], ports: (u16, u16), data: &[u8], mac: [u8; 6]) -> Vec<u8> {
    let mut ip = vec![0x45, 0];
    ip.extend((28 + data.len() as u16).to_be_bytes());
    ip.extend([1, 2, 0x40, 0, 55, 17, 0, 0]);
    ip.extend(from); ip.extend(to);
    let s = !sum(&ip); ip[10..12].copy_from_slice(&s.to_be_bytes());
    let mut u = vec![];
    u.extend(ports.0.to_be_bytes()); u.extend(ports.1.to_be_bytes());
    u.extend((8 + data.len() as u16).to_be_bytes()); u.extend([0, 0]); u.extend(data);
    let s = !sum(&[&from[..], &to, &[0, 17], &(8 + data.len() as u16).to_be_bytes(), &u].concat()); u[6..8].copy_from_slice(&s.to_be_bytes());
    let mut all = [&mac[..], &ROUTER, &[8, 0], &ip, &u].concat();
    if all.len() < 60 { all.resize(60, 0) } // the shortest packet on a cable
    all
}

impl Server {
    pub fn new() -> Server { Server { now: 0, silent: false, refuse: false, option_42: false, era: 0, log: vec![] } }

    /// Check a packet of the phone like a strict receiver, and answer it.
    pub fn answer(&mut self, p: &[u8]) -> Option<Vec<u8>> {
        assert_eq!(p[6..12], PHONE);
        if p[12..14] == [8, 6] {
            assert_eq!((p.len(), &p[14..28]), (42, &[&[0, 1, 8, 0, 6, 4, 0, p[21]][..], &PHONE].concat()[..]));
            assert_eq!(p[28..32], US);
            if p[21] == 2 { self.log.push("we are here"); return None }
            assert_eq!((&p[..6], &p[38..42]), (&[255; 6][..], &GATE[..]));
            self.log.push("who has the router");
            if self.silent { return None }
            return Some([&PHONE[..], &ROUTER, &[8, 6, 0, 1, 8, 0, 6, 4, 0, 2], &ROUTER, &GATE, &PHONE, &US].concat());
        }
        assert_eq!((&p[12..14], p[14], p[23]), (&[8, 0][..], 0x45, 17));
        let ip = &p[14..];
        assert_eq!(u16::from_be_bytes([ip[2], ip[3]]) as usize, ip.len());
        assert_eq!(sum(&ip[..20]), 0xffff);
        let (from, to): ([u8; 4], [u8; 4]) = (ip[12..16].try_into().unwrap(), ip[16..20].try_into().unwrap());
        assert_eq!(sum(&[&from[..], &to, &[0, 17], &ip[24..26], &ip[20..]].concat()), 0xffff);
        let port = |at: usize| u16::from_be_bytes([ip[at], ip[at + 1]]);
        let data = &ip[28..];
        let result = match port(22) {
            67 => {
                assert_eq!((&p[..6], to, port(20), data.len()), (&[255; 6][..], [255; 4], 68, 300));
                assert_eq!((&data[..4], &data[28..34], &data[236..243]), (&[1, 1, 6, 0][..], &PHONE[..], &[0x63, 0x82, 0x53, 0x63, 53, 1, data[242]][..]));
                let end = 240 + data[240..].iter().position(|b| *b == 255).unwrap();
                assert!(data[end + 1..].iter().all(|b| *b == 0));
                let asks = data[243..end].windows(6).any(|w| w == [50, 4, US[0], US[1], US[2], US[3]]);
                let kind = match (data[242], from, asks) {
                    (1, [0, 0, 0, 0], false) => { self.log.push("discover"); 2 }
                    (3, [0, 0, 0, 0], true) => { self.log.push("request"); if self.refuse { 6 } else { 5 } }
                    (3, US, false) if data[12..16] == US => { self.log.push("renew"); if self.refuse { 6 } else { 5 } }
                    other => panic!("{other:?}"),
                };
                let mut r = vec![0; 240];
                r[..4].copy_from_slice(&[2, 1, 6, 0]);
                r[4..8].copy_from_slice(&data[4..8]);
                if kind != 6 { r[16..20].copy_from_slice(&US); }
                r[28..34].copy_from_slice(&PHONE);
                r[236..].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
                r.extend([53, 1, kind, 0, 0, 54, 4]); r.extend(GATE);
                r.extend([1, 4, 255, 255, 255, 0, 51, 4, 0, 0, 14, 16, 3, 8]); r.extend(GATE); r.extend([1, 1, 1, 1]);
                r.extend([15, 3, b'l', b'a', b'n', 6, 4]); r.extend(GATE);
                if self.option_42 { r.extend([42, 4]); r.extend(CLOCK) }
                r.push(255);
                Some((GATE, r))
            }
            53 => {
                assert_eq!((&p[..6], from, to), (&ROUTER[..], US, GATE));
                assert_eq!(data[2..], [&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0][..], b"\x04pool\x03ntp\x03org\0\0\x01\0\x01"].concat());
                self.log.push("name");
                let mut r = data.to_vec();
                (r[2], r[3], r[7]) = (0x81, 0x80, 3);
                r.extend(b"\xc0\x0c\0\x05\0\x01\0\0\0\x09\0\x06\x03abc\xc0\x11"); // another name for it
                r.extend(b"\x03abc\xc0\x11\0\x1c\0\x01\0\0\0\x09\0\x10"); r.extend([7; 16]); // an IPv6 address
                r.extend(b"\x03abc\xc0\x11\0\x01\0\x01\0\0\0\x09\0\x04"); r.extend(CLOCK);
                Some((GATE, r))
            }
            123 => {
                assert_eq!((&p[..6], from, to, data.len(), data[0]), (&ROUTER[..], US, CLOCK, 48, 0x23));
                assert!(data[1..40].iter().all(|b| *b == 0));
                self.log.push("time");
                let mut r = vec![0; 48];
                (r[0], r[1]) = (0x24, 2);
                r[24..32].copy_from_slice(&data[40..48]);
                let ms = UTC * 1000 + self.now;
                r[40..44].copy_from_slice(&((ms / 1000 + self.era + 2_208_988_800) as u32).to_be_bytes());
                r[44..48].copy_from_slice(&(((ms % 1000) << 32) / 1000).to_be_bytes()[4..]);
                Some((CLOCK, r))
            }
            7 => { // sends back what it gets, for the packets of other programs
                assert_eq!((&p[..6], from), (&ROUTER[..], US));
                self.log.push("echo");
                Some((to, data.to_vec()))
            }
            other => panic!("port {other}"),
        };
        if self.silent { return None }
        result.map(|(who, data)| udp(who, US, (port(22), port(20)), &data, PHONE))
    }
}
