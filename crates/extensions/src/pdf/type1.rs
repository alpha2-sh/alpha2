//! Finds the charstrings of a Type 1 font program by name, which read-fonts 0.46.0 keeps to itself.

use std::collections::HashMap;

use memchr::{memchr_iter, memmem};

// Adobe Type 1 Font Format, 7.1.
const EEXEC_KEY: u16 = 55665;
const CHARSTRING_KEY: u16 = 4330;

const MAX_PRIVATE_PARTS: usize = 4;

#[derive(Default)]
pub(super) struct Charstrings {
    named: HashMap<Vec<u8>, Vec<Vec<u8>>>,
    writes_notdef: bool,
}

impl Charstrings {
    pub(super) fn of(&self, name: &str) -> Option<&[Vec<u8>]> {
        match self.named.get(name.as_bytes()) {
            Some(charstrings) => Some(charstrings),
            // read-fonts 0.46.0 makes up a missing `.notdef`.
            None if name == ".notdef" && !self.writes_notdef => Some(&[]),
            None => None,
        }
    }
}

pub(super) fn charstrings(font: &[u8]) -> Charstrings {
    let mut found = Charstrings::default();
    for part in private_parts(font) {
        found.add(&part);
    }
    found
}

impl Charstrings {
    fn add(&mut self, private: &[u8]) {
        self.writes_notdef |= memmem::find(private, b"/.notdef").is_some();
        let skipped = random_bytes(private);
        for at in memchr_iter(b'/', private) {
            let Some((name, charstring)) = named(&private[at + 1..]) else {
                continue;
            };
            let charstring = match skipped {
                Some(skipped) => decrypted(charstring.iter().copied(), CHARSTRING_KEY)
                    .skip(skipped)
                    .collect(),
                None => charstring.to_vec(),
            };
            let name = match std::str::from_utf8(name) {
                Ok(name) => name.to_owned(),
                Err(_) => name.iter().copied().map(char::from).collect(),
            };
            self.named
                .entry(name.into_bytes())
                .or_default()
                .push(charstring);
        }
    }
}

fn random_bytes(private: &[u8]) -> Option<usize> {
    const KEY: &[u8] = b"/lenIV";
    let Some(at) = memmem::find(private, KEY) else {
        return Some(4);
    };
    let value = private[at + KEY.len()..].trim_ascii_start();
    if value.starts_with(b"-") {
        return None;
    }
    Some(number(value).map_or(4, |(value, _)| value))
}

fn named(text: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = text.iter().position(|byte| ends_a_token(*byte))?;
    let (name, rest) = text.split_at(end);
    let (length, rest) = number(rest.trim_ascii_start())?;
    let rest = rest.trim_ascii_start();
    let end = rest.iter().position(u8::is_ascii_whitespace)?;
    let charstring = rest.get(end + 1..)?.get(..length)?;
    Some((name, charstring))
}

const fn ends_a_token(byte: u8) -> bool {
    byte <= b' '
        || matches!(
            byte,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

fn number(text: &[u8]) -> Option<(usize, &[u8])> {
    let digits = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    let (digits, rest) = text.split_at(digits);
    let value = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some((value, rest))
}

fn private_parts(font: &[u8]) -> Vec<Vec<u8>> {
    if let Some(binary) = binary_segments(font) {
        return vec![private(binary.into_iter())];
    }
    let starts: Vec<usize> = memmem::find_iter(font, b"eexec")
        .map(|at| at + b"eexec".len())
        .take(MAX_PRIVATE_PARTS + 1)
        .collect();
    if starts.len() > MAX_PRIVATE_PARTS {
        return Vec::new();
    }
    starts
        .into_iter()
        .map(|start| {
            let text = font[start..].trim_ascii_start();
            if text.len() > 3 && text[..4].iter().all(u8::is_ascii_hexdigit) {
                private(bytes_of_hex(text).into_iter())
            } else {
                private(text.iter().copied())
            }
        })
        .collect()
}

fn private(encrypted: impl Iterator<Item = u8>) -> Vec<u8> {
    decrypted(encrypted, EEXEC_KEY).skip(4).collect()
}

fn decrypted(bytes: impl Iterator<Item = u8>, key: u16) -> impl Iterator<Item = u8> {
    // Adobe Type 1 Font Format, 7.1.
    const C1: u16 = 52845;
    const C2: u16 = 22719;
    bytes.scan(key, |key, byte| {
        let plain = byte ^ (*key >> 8).to_le_bytes()[0];
        *key = key
            .wrapping_add(u16::from(byte))
            .wrapping_mul(C1)
            .wrapping_add(C2);
        Some(plain)
    })
}

fn bytes_of_hex(text: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = text
        .iter()
        .filter(|byte| !byte.is_ascii_whitespace() && **byte != 0)
        .map_while(|byte| char::from(*byte).to_digit(16))
        .filter_map(|digit| u8::try_from(digit).ok())
        .collect();
    digits
        .chunks(2)
        .map(|pair| (pair[0] << 4) | pair.get(1).copied().unwrap_or(0))
        .collect()
}

/// The binary segments behind the first text segment of a PFB file (Adobe Technical Note 5040).
fn binary_segments(font: &[u8]) -> Option<Vec<u8>> {
    const HEADER: usize = 6;
    let segment = |at: usize, kind: u8| {
        let header = font.get(at..)?.first_chunk::<HEADER>()?;
        let length = u32::from_le_bytes([header[2], header[3], header[4], header[5]]);
        (header[..2] == [0x80, kind]).then_some(length as usize)
    };
    let mut at = HEADER + segment(0, 1)?;
    let mut binary = Vec::new();
    while let Some(length) = segment(at, 2) {
        let Some(bytes) = font.get(at + HEADER..at + HEADER + length) else {
            break;
        };
        binary.extend_from_slice(bytes);
        at += HEADER + length;
    }
    Some(binary)
}
