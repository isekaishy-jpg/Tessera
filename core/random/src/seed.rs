//! [`Seed`]: the persisted, versioned root of a session's keys, with its byte and text forms.

use crate::{ALGORITHM, Key, label, mix64};
use std::fmt;

/// Crockford Base32 symbols, by value.
const SYMBOLS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Crockford's extra check symbols for check values 32 to 36.
const CHECKS: &[u8; 5] = b"*~$=U";
/// Symbols in the text form, hyphens excluded: version, 13 value symbols, check.
const TEXT_SYMBOLS: usize = 15;
/// Value symbols: 13 symbols hold 65 bits, so the first is at most 15.
const VALUE_SYMBOLS: usize = 13;
/// Symbols per hyphen-separated group in the text form.
const GROUP: usize = 5;
/// The largest version the text form holds (one symbol).
const MAX_VERSION: u8 = 31;

/// Why a seed could not be decoded or used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeedError {
    /// The text holds this many symbols (hyphens excluded), not 15.
    Length(usize),
    /// A character that is not a symbol in its position.
    Symbol(char),
    /// The value symbols hold more than 64 bits.
    Overflow,
    /// The check symbol does not match: a symbol was mistyped.
    Check,
    /// A version this build cannot use: 0 or above 31 when decoding, anything but
    /// [`ALGORITHM`] for [`Seed::root`].
    Version(u8),
}

impl fmt::Display for SeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SeedError::Length(n) => write!(f, "a seed has 15 symbols, not {n}"),
            SeedError::Symbol(c) => write!(f, "`{c}` is not a seed symbol here"),
            SeedError::Overflow => f.write_str("the seed value does not fit 64 bits"),
            SeedError::Check => f.write_str("the seed check symbol does not match"),
            SeedError::Version(v) => write!(f, "seed version {v} is not supported"),
        }
    }
}

impl std::error::Error for SeedError {}

/// A root seed as a session stores and shares it: the algorithm version that gives its keys
/// meaning, and the 64-bit value. A seed of another version is refused, never reinterpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Seed {
    /// The [`ALGORITHM`] version the value was made for.
    version: u8,
    /// The root key's value.
    value: u64,
}

impl Seed {
    /// The seed of `value` at the current [`ALGORITHM`].
    pub const fn new(value: u64) -> Seed {
        Seed {
            version: ALGORITHM,
            value,
        }
    }

    /// The seed of a phrase (a date for a daily challenge, a player's word):
    /// `mix64(label(phrase))` at the current version. Case-sensitive and unnormalized; a game
    /// that wants `"Seed"` and `"seed"` equal normalizes first.
    pub const fn from_phrase(phrase: &str) -> Seed {
        Seed::new(mix64(label(phrase)))
    }

    /// The algorithm version.
    pub const fn version(self) -> u8 {
        self.version
    }

    /// The value.
    pub const fn value(self) -> u64 {
        self.value
    }

    /// The root key, when this build implements the seed's version.
    pub fn root(self) -> Result<Key, SeedError> {
        if self.version == ALGORITHM {
            Ok(Key::new(self.value))
        } else {
            Err(SeedError::Version(self.version))
        }
    }

    /// Nine bytes: the version, then the value little-endian.
    pub fn to_bytes(self) -> [u8; 9] {
        let mut bytes = [0; 9];
        bytes[0] = self.version;
        bytes[1..].copy_from_slice(&self.value.to_le_bytes());
        bytes
    }

    /// The seed of [`Seed::to_bytes`] output; versions 0 and above 31 are refused.
    pub fn from_bytes(bytes: [u8; 9]) -> Result<Seed, SeedError> {
        let mut value = [0; 8];
        value.copy_from_slice(&bytes[1..]);
        decoded(bytes[0], u64::from_le_bytes(value))
    }

    /// The shareable text: Crockford Base32, one version symbol, 13 value symbols and a mod-37
    /// check symbol in three groups of five, such as `1ABCD-EFGHJ-KMNPQ`.
    pub fn to_text(self) -> String {
        let mut symbols = Vec::with_capacity(TEXT_SYMBOLS);
        // A seed is built by `new` or a decoder, both of which keep the version in 1..=31.
        symbols.push(SYMBOLS[usize::from(self.version)]);
        for i in (0..VALUE_SYMBOLS).rev() {
            symbols.push(SYMBOLS[((self.value >> (5 * i)) & 31) as usize]);
        }
        let digit = check(self.version, self.value);
        symbols.push(match digit {
            0..32 => SYMBOLS[digit],
            _ => CHECKS[digit - 32],
        });
        let mut text = String::with_capacity(TEXT_SYMBOLS + TEXT_SYMBOLS / GROUP - 1);
        for (i, &s) in symbols.iter().enumerate() {
            if i > 0 && i % GROUP == 0 {
                text.push('-');
            }
            text.push(char::from(s));
        }
        text
    }

    /// The seed of a text form. Case is ignored, as are hyphens; `I` and `L` read as 1 and `O`
    /// as 0.
    pub fn parse(text: &str) -> Result<Seed, SeedError> {
        let chars: Vec<char> = text.chars().filter(|&c| c != '-').collect();
        if chars.len() != TEXT_SYMBOLS {
            return Err(SeedError::Length(chars.len()));
        }
        let version = symbol(chars[0])?;
        let mut value: u64 = 0;
        for (i, &c) in chars[1..=VALUE_SYMBOLS].iter().enumerate() {
            let digit = symbol(c)?;
            if i == 0 && digit > 15 {
                return Err(SeedError::Overflow);
            }
            value = (value << 5) | u64::from(digit);
        }
        let last = chars[TEXT_SYMBOLS - 1];
        let given = match symbol(last) {
            Ok(digit) => usize::from(digit),
            Err(_) => CHECKS
                .iter()
                .position(|&c| char::from(c) == last.to_ascii_uppercase())
                .map(|i| i + 32)
                .ok_or(SeedError::Symbol(last))?,
        };
        if given != check(version, value) {
            return Err(SeedError::Check);
        }
        decoded(version, value)
    }
}

/// A decoded seed, when its version is one the text form holds.
fn decoded(version: u8, value: u64) -> Result<Seed, SeedError> {
    if version == 0 || version > MAX_VERSION {
        return Err(SeedError::Version(version));
    }
    Ok(Seed { version, value })
}

/// The mod-37 check value of `version * 2^64 + value`.
fn check(version: u8, value: u64) -> usize {
    (((u128::from(version) << 64) | u128::from(value)) % 37) as usize
}

/// The value of a value symbol: Crockford Base32, case-insensitive, `I` and `L` as 1, `O` as 0.
fn symbol(c: char) -> Result<u8, SeedError> {
    let upper = match c.to_ascii_uppercase() {
        'I' | 'L' => '1',
        'O' => '0',
        other => other,
    };
    SYMBOLS
        .iter()
        .position(|&s| char::from(s) == upper)
        .map(|i| i as u8)
        .ok_or(SeedError::Symbol(c))
}
