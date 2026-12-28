//! python3 tests/wpa.py > build/wpa_messages.rs
//! rustc --edition 2021 --test -O tests/wpa.rs -o build/wpa-test && build/wpa-test
#[path = "../src/wpa.rs"]
#[allow(dead_code)]
mod wpa;
#[path = "../build/wpa_messages.rs"]
mod messages;
use messages::*;
use wpa::{choice, cmac, sha256, element, hmac, key, security, sha1, unwrap, Aes, Handshake, Security, Step};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap()).collect()
}

#[test]
fn published_values() {
    // FIPS 180, with every way to split it
    assert_eq!(sha1(&[b"abc"]).to_vec(), hex("a9993e364706816aba3e25717850c26c9cd0d89d"));
    assert_eq!(sha1(&[]).to_vec(), hex("da39a3ee5e6b4b0d3255bfef95601890afd80709"));
    let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    for at in 0..long.len() {
        assert_eq!(sha1(&[&long[..at], &long[at..]]).to_vec(), hex("84983e441c3bd26ebaae4aa1f95129e5e54670f1"));
    }
    assert_eq!(sha1(&[&[b'a'; 1_000_000]]).to_vec(), hex("34aa973cd4c4daa4f61eeb2bdbad27316534016f"));
    // RFC 2202
    assert_eq!(hmac(b"Jefe", [b"what do ya want ", b"for nothing?", b"", b""]).to_vec(), hex("effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"));
    // IEEE 802.11, J.4.2
    assert_eq!(key(b"password", b"IEEE").to_vec(), hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"));
    assert_eq!(key(b"ThisIsAPassword", b"ThisIsASSID").to_vec(), hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af"));
    // FIPS 197
    let mut block: [u8; 16] = hex("69c4e0d86a7b0430d8cdb78070b4c55a").try_into().unwrap();
    Aes::new(&hex("000102030405060708090a0b0c0d0e0f")).decrypt(&mut block);
    assert_eq!(block.to_vec(), hex("00112233445566778899aabbccddeeff"));
    // FIPS 180-4 and RFC 4231
    assert_eq!(sha256(&[b"abc"]).to_vec(), hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    for at in 0..long.len() {
        assert_eq!(sha256(&[&long[..at], &long[at..]]).to_vec(), hex("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"));
    }
    assert_eq!(wpa::hmac256(b"Jefe", [b"what do ya want ", b"for nothing?", b"", b""]).to_vec(), hex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"));
    // RFC 4493, then OpenSSL
    let rfc = hex("2b7e151628aed2a6abf7158809cf4f3c");
    let text = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411");
    assert_eq!(cmac(&rfc, &[]).to_vec(), hex("bb1d6929e95937287fa37d129b756746"));
    assert_eq!(cmac(&rfc, &[&text[..16]]).to_vec(), hex("070a16b46b4d4144f79bdd9dd04a287c"));
    assert_eq!(cmac(&rfc, &[&text[..7], &text[7..]]).to_vec(), hex("dfa66747de9ae63030ca32611497c827"));
    for (n, want) in CMAC.chunks(16).enumerate() {
        assert_eq!(cmac(&KEY3[..16], &[&(0..=n as u8).collect::<Vec<_>>()]), want);
    }
    // RFC 3394
    let mut data = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
    assert_eq!(unwrap(&hex("000102030405060708090a0b0c0d0e0f"), &mut data).unwrap().to_vec(), hex("00112233445566778899aabbccddeeff"));
    assert_eq!(unwrap(&[0; 16], &mut data), None);
}

fn new(own_key: &[u8]) -> Handshake {
    Handshake::new(own_key.try_into().unwrap(), (Security::Wpa2, false), [2, 3, 4, 5, 6, 7], [10, 11, 12, 13, 14, 15])
}
fn sent(step: &Step) -> &[u8] { &step.answer[..step.length] }

#[test]
fn the_whole_handshake() {
    assert_eq!(key(b"correct horse 42", b"Test network"), KEY);
    assert_eq!(choice(Security::Wpa2, false), CHOSEN);
    let mut us = new(KEY);
    assert!(Handshake::is_first(FIRST) && !Handshake::is_first(THIRD));
    let step = us.receive(FIRST, 123456789, CHOSEN).unwrap();
    assert_eq!((sent(&step), step.own, step.group, step.pmf, us.done), (SECOND, None, None, None, false));
    assert!(us.receive(GROUP, 0, CHOSEN).is_none()); // too early
    let step = us.receive(&[THIRD, &[0; 9]].concat(), 0, CHOSEN).unwrap(); // filled up to a longer packet
    let group = step.group.unwrap();
    assert_eq!((sent(&step), &step.own.unwrap()[..], us.done), (FOURTH, TK, true));
    assert_eq!((group.number, group.length, group.count), (1, 16, [9, 8, 7, 6, 5, 4]));
    assert_eq!(group.key[..16], std::array::from_fn::<u8, 16, _>(|i| i as u8));
    assert!(us.receive(THIRD, 0, CHOSEN).is_none()); // the same again: no new keys
    let step = us.receive(GROUP, 0, CHOSEN).unwrap();
    let group = step.group.unwrap();
    assert_eq!((sent(&step), step.own, group.number, group.length, group.count[0]), (GROUP_ANSWER, None, 2, 32, 1));
    assert_eq!(group.key, std::array::from_fn(|i| 100 + i as u8));
    assert!(us.receive(GROUP, 0, CHOSEN).is_none());
}

#[test]
fn the_handshake_of_wpa3() {
    let new = || Handshake::new(KEY3.try_into().unwrap(), (Security::Wpa3, true), [2, 3, 4, 5, 6, 7], [10, 11, 12, 13, 14, 15]);
    assert_eq!(choice(Security::Wpa3, true), CHOSEN3);
    let mut us = new();
    assert!(us.receive(FIRST, 123456789, CHOSEN3).is_none()); // for WPA2
    assert_eq!(sent(&us.receive(FIRST3, 123456789, CHOSEN3).unwrap()), SECOND3);
    for bit in 8..THIRD3.len() * 8 {
        let mut bad = THIRD3.to_vec();
        bad[bit / 8] ^= 1 << (bit % 8);
        assert!(us.receive(&bad, 0, CHOSEN3).is_none(), "bit {bit}");
    }
    let step = us.receive(THIRD3, 0, CHOSEN3).unwrap();
    assert_eq!((sent(&step), &step.own.unwrap()[..], step.group.unwrap().number, step.pmf.unwrap().number, us.done), (FOURTH3, TK3, 1, 4, true));
    let step = us.receive(GROUP3, 0, CHOSEN3).unwrap();
    assert_eq!((sent(&step), step.group.unwrap().number, step.pmf.unwrap().number), (GROUP_ANSWER3, 2, 5));
}

#[test]
fn protected_management_messages() {
    let make = |pmf| Handshake::new(KEY.try_into().unwrap(), (Security::Wpa2, pmf), [2, 3, 4, 5, 6, 7], [10, 11, 12, 13, 14, 15]);
    assert_eq!(choice(Security::Wpa2, true), CHOSEN_PMF);
    let mut us = make(true);
    assert_eq!(sent(&us.receive(FIRST, 123456789, CHOSEN_PMF).unwrap()), SECOND_PMF);
    let step = us.receive(THIRD_PMF, 0, CHOSEN_PMF).unwrap();
    let (group, pmf) = (step.group.unwrap(), step.pmf.unwrap());
    assert_eq!((sent(&step), &step.own.unwrap()[..], group.number, us.done), (FOURTH, TK, 1, true));
    assert_eq!((pmf.number, pmf.length, pmf.count), (4, 16, [1, 2, 3, 4, 5, 6]));
    assert_eq!(pmf.key[..16], std::array::from_fn::<u8, 16, _>(|i| 50 + i as u8));
    let step = us.receive(GROUP_PMF, 0, CHOSEN_PMF).unwrap();
    let (group, pmf) = (step.group.unwrap(), step.pmf.unwrap());
    assert_eq!((sent(&step), group.number, pmf.number, pmf.key[0], pmf.count), (GROUP_ANSWER, 2, 5, 70, [0; 6]));
    // Someone removed or added it in what we heard when we searched.
    for (pmf, third) in [(false, THIRD_PMF), (true, THIRD)] {
        let mut us = make(pmf);
        us.receive(FIRST, 123456789, CHOSEN_PMF).unwrap();
        assert!(us.receive(third, 0, CHOSEN_PMF).is_none() && !us.done);
    }
}

/// A network with WPA2 and WPA3 can be joined with both, but one with only WPA2 never with WPA3.
#[test]
fn networks_with_both_kinds() {
    let mut us = Handshake::new(KEY3.try_into().unwrap(), (Security::Wpa3, true), [2, 3, 4, 5, 6, 7], [10, 11, 12, 13, 14, 15]);
    us.receive(FIRST3, 123456789, CHOSEN3).unwrap();
    assert!(us.receive(THIRD3_WEAKER, 0, CHOSEN3).is_none() && !us.done);
    assert_eq!(sent(&us.receive(THIRD3_BOTH, 0, CHOSEN3).unwrap()), FOURTH3);
    let mut us = Handshake::new(KEY.try_into().unwrap(), (Security::Wpa2, true), [2, 3, 4, 5, 6, 7], [10, 11, 12, 13, 14, 15]);
    us.receive(FIRST, 123456789, CHOSEN_PMF).unwrap();
    assert_eq!(sent(&us.receive(THIRD_BOTH, 0, CHOSEN_PMF).unwrap()), FOURTH);
    use Security::*;
    assert_eq!([Open, Wpa2, Wpa2Mixed, Wpa3, Both].map(Security::to_save), [Open, Wpa2, Wpa2, Wpa3, Wpa3]);
}

/// Somebody else sends a first message while we are connected: the real keys go on working.
#[test]
fn a_false_first_message_changes_nothing() {
    let mut us = new(KEY);
    us.receive(FIRST, 123456789, CHOSEN).unwrap();
    us.receive(THIRD, 0, CHOSEN).unwrap();
    let mut wrong = FIRST.to_vec();
    (wrong[16], wrong[20]) = (99, 99); // counter and number
    assert!(us.receive(&wrong, 5, CHOSEN).is_some_and(|step| step.own.is_none()));
    assert!(us.receive(GROUP, 0, CHOSEN).is_some_and(|step| sent(&step) == GROUP_ANSWER && step.group.is_some()));
}

#[test]
fn wrong_passwords_and_changes_are_noticed() {
    let mut us = new(&key(b"wrong horse 42", b"Test network"));
    assert!(us.receive(FIRST, 123456789, CHOSEN).is_some_and(|step| sent(&step) != SECOND));
    assert!(us.receive(THIRD, 0, CHOSEN).is_none() && !us.done);
    // Any changed bit, and any shorter message.
    for message in [THIRD, WEAKER] {
        for bit in 0..message.len() * 8 {
            let mut us = new(KEY);
            us.receive(FIRST, 123456789, CHOSEN).unwrap();
            let mut bad = message.to_vec();
            bad[bit / 8] ^= 1 << (bit % 8);
            if bit >= 8 { assert!(us.receive(&bad, 0, CHOSEN).is_none(), "bit {bit}") } // the first byte is a version that nobody uses
            assert!(us.receive(&message[..bit / 8], 0, CHOSEN).is_none());
        }
    }
    let mut us = new(KEY);
    us.receive(FIRST, 123456789, CHOSEN).unwrap();
    assert!(us.receive(WEAKER, 0, CHOSEN).is_none() && !us.done);
}

#[test]
fn what_networks_say() {
    let of = |s: &str| security(&[&[0, 2, b'a', b'b'][..], &hex(s)].concat());
    use Security::*;
    for (elements, want) in [
        ("30140100000fac040100000fac040100000fac020000", (Wpa2, false)),
        ("30120100000fac040100000fac040100000fac02", (Wpa2, false)), // without flags
        ("30180100000fac020200000fac04000fac020100000fac020000", (Wpa2Mixed, false)),
        ("30180100000fac040100000fac040200000fac02000fac088000", (Both, true)),
        ("30180100000fac040100000fac040200000fac08000fac028000", (Both, true)),
        ("30180100000fac040100000fac040200000fac02000fac080000", (Wpa2, false)), // WPA3 is not allowed without PMF
        ("301c0100000fac020200000fac04000fac020200000fac02000fac088000", (Wpa2Mixed, true)), // nor with TKIP
        ("30140100000fac040100000fac040100000fac02c000", (Wpa2, true)), // needs PMF
        ("30140100000fac040100000fac040100000fac08c000", (Wpa3, true)),
        ("301a0100000fac040100000fac040100000fac08c0000000", (Other, false)), // damaged
        ("301a0100000fac040100000fac040100000fac08c0000000000fac06", (Wpa3, true)),
        ("302a0100000fac040100000fac040100000fac08c000010011111111111111111111111111111111000fac06", (Wpa3, true)), // one known key
        ("301a0100000fac040100000fac040100000fac08c0000000000fac0c", (Other, false)), // another cipher for PMF
        ("301a0100000fac040100000fac040100000fac0280000000000fac0c", (Wpa2, false)), // the same, but not needed
        ("30140100000fac040100000fac040100000fac080000", (Other, false)), // WPA3 without PMF is not allowed
        ("30140100000fac040100000fac040100000fac06c000", (Other, false)), // another WPA2
        ("30140100000fac040100000fac040100000fac010000", (Other, false)), // company
        ("30140100000fac020100000fac020100000fac020000", (Other, false)), // no AES
        ("", (Other, false)),
    ] {
        assert_eq!(of(elements), want, "{elements}");
    }
    // What may be joined when the user has chosen something: never less than that.
    for (found, chosen, want) in [
        (Open, Open, Some(Open)), (Wpa2, Wpa2, Some(Wpa2)), (Wpa2Mixed, Wpa2, Some(Wpa2Mixed)), (Wpa3, Wpa3, Some(Wpa3)), (Both, Wpa3, Some(Wpa3)), (Both, Wpa2, Some(Wpa2)),
        (Open, Wpa2, None), (Open, Wpa3, None), (Wpa2, Wpa3, None), (Wpa2Mixed, Wpa3, None), (Wpa2, Open, None), (Both, Open, None), (Wpa3, Wpa2, None), (Other, Wpa3, None), (Other, Other, None),
    ] {
        assert_eq!(found.to_join(chosen), want, "{found:?} for {chosen:?}");
    }
    assert_eq!(element(&[1, 0, 5, 1, 9], 5), Some(&[9][..]));
    // Nonsense must never stop the program.
    let mut seed = 1u64;
    let mut us = new(KEY);
    us.receive(FIRST, 123456789, CHOSEN).unwrap();
    for i in 0..300_000 {
        let mut next = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 56) as u8 };
        let mut data: Vec<u8> = if i % 2 == 0 { hex("30180100000fac040100000fac040200000fac02000fac088000") } else { FIRST.to_vec() };
        for _ in 0..3 { let at = next() as usize % data.len(); data[at] = next(); }
        data.truncate(data.len() - next() as usize % 20);
        security(&data);
        element(&data, next());
        us.receive(&data, 0, &data);
    }
}
