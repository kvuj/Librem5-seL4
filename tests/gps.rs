//! rustc --edition 2021 --test -O tests/gps.rs -o build/gps-test && build/gps-test
#[path = "../src/gps.rs"]
#[allow(dead_code)]
mod gps;
use gps::*;

fn line(text: &str) -> String {
    format!("${text}*{:02X}\r\n", text.bytes().fold(0, |sum, c| sum ^ c))
}

fn read(text: &str) -> Vec<News> {
    let mut reader = Reader::NEW;
    text.bytes().filter_map(|letter| reader.letter(letter)).collect()
}

#[test]
fn places() {
    // The usual example of NMEA descriptions.
    let news = read("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n");
    let fix = news[0].fix.unwrap();
    assert!((fix.north - 48.1173).abs() < 1e-9 && (fix.east - 11.516666666666667).abs() < 1e-9 && fix.meters == 5);
    let fix = read(&line("GNGGA,1,3351.5000,S,15112.6000,W,2,12,2.0,1,M,1,M,,"))[0].fix.unwrap();
    assert!((fix.north + 33.858333333333334).abs() < 1e-9 && (fix.east + 151.21).abs() < 1e-9 && fix.meters == 10);
}

#[test]
fn satellites() {
    let text = line("GPGSV,2,1,05,01,40,083,46,02,17,308,,12,07,344,39,14,22,228,45") + &line("GPGSV,2,2,05,15,10,100,20") + &line("GLGSV,1,1,01,65,10,100,30");
    let none = "GPGGA,123519,,,,,0,00,99.9,,,,,,";
    assert_eq!(read(&(text + &line(none) + &line(none))), [News { fix: None, heard: 5 }, News { fix: None, heard: 0 }]);
}

#[test]
fn nonsense() {
    let good = "GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,";
    assert_eq!(read(&line(good).replace("4807", "4817")), []); // wrong sum
    for bad in [good.replace("4807", "9907"), good.replace(",N,", ",Q,"), good.replace("4807.038", "7"), good.replace("4807.038", ""), good.replace("01131", "19131")] {
        assert_eq!(read(&line(&bad)), [News { fix: None, heard: 0 }], "{bad}");
    }
    // Too long, not ended, no text, or in the middle: never a panic, and the next line is good.
    for bad in ["A".repeat(500), "$".into(), "$*".into(), "$*00\r\n".into(), "$GP*17\r\n".into(), "\u{e9}\u{e9}*00\n".into(), good.into(), "$G,A,B*\n".into()] {
        assert!(read(&(bad.clone() + &line(good))).last().unwrap().fix.is_some(), "{bad}");
    }
    // Any single wrong letter.
    let all = line(good);
    for at in 0..all.len() {
        for letter in 0..=255u8 {
            let mut bytes = all.clone().into_bytes();
            bytes[at] = letter;
            let mut reader = Reader::NEW;
            bytes.into_iter().for_each(|letter| _ = reader.letter(letter));
        }
    }
}
