//! Text messages: known ones from the standard's examples and other programs, and ours back again.
//! rustc --edition 2021 --test -O tests/modem.rs -o build/modem-test && build/modem-test
#![allow(dead_code)]
#[path = "../src/sms.rs"]
mod sms;
use sms::*;

fn ours(to: &str, text: &str, part: usize) -> String {
    write(to, text, 7, part).unwrap().0.as_str().to_string()
}

#[test]
fn a_known_message() {
    // The usual example in many descriptions of PDUs.
    let sms = read("07917283010010F5040BC87238880900F10000993092516195800AE8329BFD4697D9EC37").unwrap();
    assert_eq!((sms.from.as_str(), sms.time.as_str(), sms.text.as_str(), sms.part), ("27838890001", "2099-03-29 15:16", "hellohello", (0, 1, 1)));
}

#[test]
fn we_send_the_known_one() {
    let (hex, length) = write("+46708251358", "hellohello", 0, 0).unwrap();
    assert_eq!((hex.as_str(), length), ("0001000B916407281553F800000AE8329BFD4697D9EC37", 22));
}

/// A message that we send, as it would arrive.
fn arrives(hex: &str) -> Sms {
    let digits = usize::from_str_radix(&hex[6..8], 16).unwrap();
    let end = 10 + digits.div_ceil(2) * 2;
    let first = if &hex[2..4] == "41" { "44" } else { "04" };
    read(&format!("00{first}{}{}62219232955104{}", &hex[6..end], &hex[end..end + 4], &hex[end + 4..])).unwrap()
}

#[test]
fn all_letters_come_back() {
    let all: String = (b' '..=b'~').map(|c| if c == b'`' { '\'' } else { c as char }).chain(['\n']).collect();
    let got = arrives(&ours("0612345678", &all, 0));
    assert_eq!((got.text.as_str(), got.from.as_str(), got.time.as_str()), (&all[..], "0612345678", "2026-12-29 23:59"));
}

#[test]
fn long_ones_have_parts() {
    for length in [160usize, 161, 306, 307, 480] {
        let text: String = (0..length).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        let count = parts(&text);
        assert_eq!(count, if length <= 160 { 1 } else { length.div_ceil(153) });
        let all: String = (0..count).map(|i| {
            let got = arrives(&ours("+33 6 12-34", &text, i));
            assert_eq!(got.part, if count == 1 { (0, 1, 1) } else { (7, count as u8, i as u8 + 1) });
            assert_eq!(got.from.as_str(), "+3361234");
            got.text.as_str().to_string()
        }).collect();
        assert_eq!(all, text);
    }
}

#[test]
fn letters_that_need_two_are_not_split() {
    let text = format!("{}[", "a".repeat(152)) + &"b".repeat(20);
    let (one, two) = (arrives(&ours("1", &text, 0)), arrives(&ours("1", &text, 1)));
    assert_eq!((one.text.as_str().len(), &two.text.as_str()[..2]), (152, "[b"));
}

#[test]
fn other_alphabets() {
    let hex: String = "Été à l’œuvre 😀!".encode_utf16().map(|c| format!("{c:04X}")).collect();
    let sms = read(&format!("00040A8160214365870008622192329551 04{:02X}{hex}", hex.len() / 2).replace(' ', "")).unwrap();
    assert_eq!(sms.text.as_str(), "Ete a l'ouvre ?!");
    // From a name instead of a number.
    let sms = read("0004 0BD0 CDFCB43D1F01 0000 62219232955104 02 E834".replace(' ', "").as_str());
    assert!(sms.is_some());
}

#[test]
fn pictures_are_announced() {
    let sms = read("0044 0A81 6021436587 0004 62219232955104 0A 06 05040B8423F0 010203".replace(' ', "").as_str()).unwrap();
    assert!(sms.kind == Kind::Pictures);
}

#[test]
fn nonsense_is_no_message() {
    let good = "07917283010010F5040BC87238880900F10000993092516195800AE8329BFD4697D9EC37";
    for end in 0..good.len() { let _ = read(&good[..end]); }
    for i in 0..good.len() {
        for c in ["F", "0", "8", "x"] { let mut bad = good.to_string(); bad.replace_range(i..i + 1, c); let _ = read(&bad); }
    }
    assert!(read("").is_none() && read("zz").is_none() && write("", "a", 0, 0).is_none());
}
