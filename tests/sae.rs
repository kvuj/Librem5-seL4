//! rustc --edition 2021 --test -O tests/sae.rs -o build/sae-test && build/sae-test
#[path = "../src/sae.rs"]
#[allow(dead_code)]
mod sae;
#[path = "../src/wpa.rs"]
#[allow(dead_code)]
mod wpa;
use sae::{Next, Sae, LONGEST};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap()).collect()
}
fn number(s: &str) -> [u64; 4] {
    std::array::from_fn(|i| u64::from_str_radix(&s[48 - i * 16..64 - i * 16], 16).unwrap())
}

/// IEEE 802.11-2020, annex J.10.
#[test]
fn the_example_in_the_standard() {
    let (a, b) = ([0x4d, 0x3f, 0x2f, 0xff, 0xe3, 0x87], [0xa5, 0xd8, 0xaa, 0x95, 0x8e, 0x3c]);
    let mut us = Sae::with(b"mekmitasdigoat", a, b, number("992465fd3daa3c60aa6565b7f62a2a7f2e12dd12f198faf4fbed89d7ff1ace94"), number("9507a90f777a044d6a0830b91ea3d5dd70bece44e1acffb86983b5e1bf9fb322")).unwrap();
    let mut out = [0; LONGEST];
    let length = us.first(&[], &mut out);
    assert_eq!(out[..6], [3, 0, 1, 0, 0, 0]);
    assert_eq!(out[6..length], hex("13002e2c0f0db52440ad146d967114ce005ce1eab0aa2c2e5c2871b774f6c2575c65d5ad9e00829707aa36ba8b859738fc961d08243505f47c035376d7ac4bc8d7b95083bf43827d0fc31ed778dd3671fd21a46d1091d64b6f9a1e1272621325dbe1"));
    let peer = hex("1300591b96f3397fb945100848e7b550543b6720d88337ee93fc49fd6df7e08b5223e71b9bb048d3873f20556953a96c91536fd8ee6ca9b4a68a148b056a909be03e83ae208f60f8ef5537858074db06687032399862999b511e0a1552a5fea317c2");
    assert_eq!(us.receive(&[&[3, 0, 1, 0, 0, 0], &peer[..]].concat(), &mut out), Next::Send(40));
    // Its answer, made with the key in the standard.
    let kck = hex("1e733f6d9bd53256287304338831b09a39406d121017073a5c30db36f36cb81a");
    let ours = hex("13002e2c0f0db52440ad146d967114ce005ce1eab0aa2c2e5c2871b774f6c2575c65d5ad9e00829707aa36ba8b859738fc961d08243505f47c035376d7ac4bc8d7b95083bf43827d0fc31ed778dd3671fd21a46d1091d64b6f9a1e1272621325dbe1");
    assert_eq!(out[..8], [3, 0, 2, 0, 0, 0, 1, 0]);
    assert_eq!(out[8..40], wpa::hmac256(&kck, [&[1, 0], &ours[2..], &peer[2..], &[]]));
    let confirm = wpa::hmac256(&kck, [&[7, 0], &peer[2..], &ours[2..], &[]]);
    let pmk = hex("4e4dfab1a2dd8ac1a91790f953faaa452ae5c6873ab75b63605ba663f8a7fe59");
    assert_eq!(us.receive(&[&[3, 0, 2, 0, 0, 0, 7, 0], &confirm[..]].concat(), &mut out), Next::Done(pmk.try_into().unwrap()));
}

const A: [u8; 6] = [2, 3, 4, 5, 6, 7];
const B: [u8; 6] = [10, 11, 12, 13, 14, 15];

/// Both sides, until they agree or one gives up.
fn talk(password: &[u8], other: &[u8], seed: u8) -> (Next, Next) {
    let (mut us, mut them) = (Sae::new(password, A, B, &[seed; 32]).unwrap(), Sae::new(other, B, A, &[seed ^ 0x80; 32]).unwrap());
    let (mut one, mut two) = ([0; LONGEST], [0; LONGEST]);
    let (n, m) = (us.first(&[], &mut one), them.first(&[], &mut two));
    let (from_us, from_them) = (one[..n].to_vec(), two[..m].to_vec());
    assert_eq!((us.receive(&from_them, &mut one), them.receive(&from_us, &mut two)), (Next::Send(40), Next::Send(40)));
    (us.receive(&two[..40], &mut one), them.receive(&one.clone()[..40], &mut two))
}

#[test]
fn both_sides_agree_only_with_the_same_password() {
    for seed in 0..60 {
        let password = [b"password ", &[seed][..]].concat();
        let (Next::Done(a), Next::Done(b)) = talk(&password, &password, seed) else { panic!("{seed}") };
        assert_eq!(a, b);
        assert_eq!(talk(&password, b"password", seed), (Next::WrongPassword, Next::WrongPassword));
    }
}

#[test]
fn a_busy_access_point_gets_its_token_back() {
    let mut us = Sae::new(b"password", A, B, &[1; 32]).unwrap();
    let mut out = [0; LONGEST];
    let length = us.first(&[], &mut out);
    let first = out[..length].to_vec();
    assert_eq!(us.receive(&[&[3, 0, 1, 0, 76, 0, 19, 0], &[9; 32][..]].concat(), &mut out), Next::Send(length + 32));
    assert_eq!(out[..length + 32], [&first[..8], &[9; 32], &first[8..]].concat());
    assert_eq!(us.receive(&[&[3, 0, 1, 0, 76, 0, 19, 0], &[9; 257][..]].concat(), &mut out), Next::Refused(76));
}

#[test]
fn bad_messages_are_refused() {
    let new = || Sae::new(b"password", A, B, &[1; 32]).unwrap();
    let them = Sae::new(b"password", B, A, &[2; 32]).unwrap();
    let (mut out, mut from_them) = ([0; LONGEST], [0; LONGEST]);
    let length = them.first(&[], &mut from_them);
    let good = &from_them[..length];
    let set = |at: usize, bytes: &[u8]| { let mut bad = good.to_vec(); bad[at..at + bytes.len()].copy_from_slice(bytes); bad };
    let order = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
    let one = { let mut one = [0; 32]; one[31] = 1; one };
    for bad in [set(6, &[20]), set(8, &[0; 32]), set(8, &one), set(8, &order), set(8, &[255; 32]), set(40, &[0; 64]), set(40, &[255; 64]), set(103, &[good[103] ^ 1]), good[..length - 1].to_vec()] {
        assert_eq!(new().receive(&bad, &mut out), Next::Refused(1));
    }
    // Our own message, sent back.
    let own = { let n = new().first(&[], &mut out); out[..n].to_vec() };
    assert_eq!(new().receive(&own, &mut out), Next::Refused(1));
    assert_eq!(new().receive(&set(4, &[77]), &mut out), Next::Refused(77));
    assert_eq!(new().receive(&[3, 0, 2, 0, 0, 0, 1, 0], &mut out), Next::Nothing); // too early
    let mut us = new();
    assert_eq!(us.receive(good, &mut out), Next::Send(40));
    assert_eq!(us.receive(good, &mut out), Next::Nothing);
    assert_eq!(us.receive(&[3, 0, 2, 0, 15, 0], &mut out), Next::WrongPassword);
    assert_eq!(us.receive(&[3, 0, 2, 0, 0, 0, 1, 0], &mut out), Next::Nothing); // too short
    // Nonsense must never stop the program.
    let mut seed = 1u64;
    for _ in 0..3000 {
        let mut next = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 56) as u8 };
        let mut data = good.to_vec();
        for _ in 0..3 { let at = next() as usize % data.len(); data[at] = next(); }
        data.truncate(data.len() - next() as usize % 105);
        new_from(&us).receive(&data, &mut out);
        us.receive(&data, &mut out);
    }
}
fn new_from(_: &Sae) -> Sae { Sae::with(b"password", A, B, [5, 6, 7, 8], [1, 2, 3, 4]).unwrap() }
