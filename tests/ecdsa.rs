//! python3 tests/ecdsa.py > build/ecdsa_vectors.rs
//! rustc --edition 2021 --test -O tests/ecdsa.rs -o build/ecdsa-test && build/ecdsa-test
#[path = "../src/ecdsa.rs"]
mod ecdsa;
#[path = "../src/sha384.rs"]
mod sha384;

mod vectors {
    use super::ecdsa::*;
    include!("../build/ecdsa_vectors.rs");
}

#[test]
fn right_and_wrong_signatures() {
    let good = vectors::VECTORS.iter().filter(|v| v.5).count();
    assert!(good > 200 && vectors::VECTORS.len() > 5 * good, "{good}");
    let start = std::time::Instant::now();
    for (i, (curve, key, hash, r, s, right)) in vectors::VECTORS.iter().enumerate() {
        assert_eq!(curve.signed(key, hash, r, s), *right, "{i}");
    }
    println!("{} signatures in {:?}", vectors::VECTORS.len(), start.elapsed());
}

#[test]
fn hashes_of_all_lengths() {
    for (length, hash) in vectors::HASHES {
        let data: Vec<u8> = (0..*length).map(|i| (i * 7) as u8).collect();
        assert_eq!(sha384::sha384(&[&data]), *hash, "{length}");
        let (a, b) = data.split_at(length / 3);
        assert_eq!(sha384::sha384(&[a, &[], b]), *hash);
    }
}

#[test]
fn numbers_of_any_length() {
    let (curve, key, hash, r, s, _) = vectors::VECTORS[0];
    assert!(curve.signed(key, hash, &[&[0; 100], r].concat(), s));
    assert!(!curve.signed(key, hash, &[&[1; 100], r].concat(), s));
    assert!(!curve.signed(key, hash, &[], s) && !curve.signed(&key[1..], hash, r, s) && !curve.signed(&[], hash, r, s));
}
