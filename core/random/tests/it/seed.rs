//! Seeds: byte and text round trips, the documented text of fixed seeds, every decode error,
//! refused versions and phrase seeds.

use tessera_random::{ALGORITHM, Key, Seed, SeedError, label, mix64};

/// Values across the range, edges included.
fn values() -> Vec<u64> {
    let mut values = vec![0, 1, 31, 32, u64::MAX, u64::MAX - 1, 1 << 63, 1 << 60];
    let mut z = 11;
    values.extend((0..1000).map(|_| {
        z = mix64(z);
        z
    }));
    values
}

#[test]
fn bytes_and_text_round_trip() {
    for value in values() {
        let seed = Seed::new(value);
        assert_eq!(seed.version(), ALGORITHM);
        assert_eq!(seed.value(), value);
        assert_eq!(Seed::from_bytes(seed.to_bytes()), Ok(seed));
        let text = seed.to_text();
        assert_eq!(text.len(), 17);
        assert_eq!(Seed::parse(&text), Ok(seed), "{text}");
        assert_eq!(seed.root(), Ok(Key::new(value)));
    }
}

#[test]
fn fixed_seeds_have_their_documented_text() {
    // Check of 1 * 2^64 + 0: 2^64 mod 37 = 12, symbol C.
    assert_eq!(Seed::new(0).to_text(), "10000-00000-0000C");
    // Check of 2^64 + 2^64 - 1: 2 * 12 - 1 = 23, symbol Q.
    assert_eq!(Seed::new(u64::MAX).to_text(), "1FZZZ-ZZZZZ-ZZZZQ");
    assert_eq!(Seed::new(0).to_bytes(), [1, 0, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn parse_reads_case_aliases_and_hyphens_loosely() {
    let seed = Seed::new(0x0123_4567_89AB_CDEF);
    let text = seed.to_text();
    assert_eq!(Seed::parse(&text.to_lowercase()), Ok(seed));
    assert_eq!(Seed::parse(&text.replace('-', "")), Ok(seed));
    assert_eq!(
        Seed::parse("1-0-0-0-0-0-0-0-0-0-0-0-0-0-C"),
        Ok(Seed::new(0))
    );
    assert_eq!(Seed::parse("lOOOO-ooooo-oooOc"), Ok(Seed::new(0)));
    assert_eq!(Seed::parse("iOOOO-ooooo-oooOc"), Ok(Seed::new(0)));
}

/// The text of version `version` and `value`, with its check symbol.
fn text_of(version: u8, value: u64) -> String {
    let symbols = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ*~$=U";
    let mut text = String::from(char::from(symbols[usize::from(version)]));
    for i in (0..13).rev() {
        text.push(char::from(symbols[((value >> (5 * i)) & 31) as usize]));
    }
    let check = ((u128::from(version) << 64) | u128::from(value)) % 37;
    text.push(char::from(symbols[check as usize]));
    text
}

#[test]
fn every_decode_error_is_reported() {
    assert_eq!(Seed::parse(""), Err(SeedError::Length(0)));
    assert_eq!(Seed::parse("10000-00000-0000"), Err(SeedError::Length(14)));
    assert_eq!(
        Seed::parse("10000-00000-0000CC"),
        Err(SeedError::Length(16))
    );
    assert_eq!(
        Seed::parse("1U000-00000-0000C"),
        Err(SeedError::Symbol('U'))
    );
    assert_eq!(
        Seed::parse("10*00-00000-0000C"),
        Err(SeedError::Symbol('*'))
    );
    assert_eq!(
        Seed::parse("10000-00000-0000#"),
        Err(SeedError::Symbol('#'))
    );
    assert_eq!(Seed::parse("10000 00000 0000C"), Err(SeedError::Length(17)));
    assert_eq!(Seed::parse("1G000-00000-00000"), Err(SeedError::Overflow));
    assert_eq!(Seed::parse("10000-00000-0001C"), Err(SeedError::Check));
    assert_eq!(Seed::parse("10000-00000-0000D"), Err(SeedError::Check));
    assert_eq!(Seed::parse(&text_of(0, 5)), Err(SeedError::Version(0)));
    assert_eq!(Seed::from_bytes([0; 9]), Err(SeedError::Version(0)));
    assert_eq!(
        Seed::from_bytes([32, 0, 0, 0, 0, 0, 0, 0, 0]),
        Err(SeedError::Version(32))
    );
}

#[test]
fn check_symbols_above_31_are_accepted() {
    // Find values whose check value is each of 32..=36 and parse their text.
    for check in 32..37u128 {
        let value = (0..)
            .find(|&v: &u64| ((1u128 << 64) | u128::from(v)) % 37 == check)
            .expect("a value exists");
        let text = text_of(1, value);
        assert_eq!(Seed::parse(&text), Ok(Seed::new(value)), "{text}");
        assert_eq!(Seed::new(value).to_text().replace('-', ""), text);
    }
}

#[test]
fn another_version_is_refused_not_reinterpreted() {
    let later = Seed::parse(&text_of(2, 77)).expect("version 2 fits the text form");
    assert_eq!(later.version(), 2);
    assert_eq!(later.root(), Err(SeedError::Version(2)));
    assert_eq!(Seed::from_bytes(later.to_bytes()), Ok(later));
}

#[test]
fn phrase_seeds_hash_the_exact_phrase() {
    let daily = Seed::from_phrase("2026-12-03");
    assert_eq!(daily, Seed::new(mix64(label("2026-12-03"))));
    assert_eq!(daily, Seed::from_phrase("2026-12-03"));
    assert_ne!(Seed::from_phrase("Seed"), Seed::from_phrase("seed"));
}
