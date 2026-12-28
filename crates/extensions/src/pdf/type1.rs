//! Finds the charstrings of a Type 1 font program by name, which read-fonts 0.46.0 keeps to itself.

use std::borrow::Cow;
use std::ops::ControlFlow;

use memchr::memmem;

// Adobe Type 1 Font Format, 7.1.
const EEXEC_KEY: u16 = 55665;
const CHARSTRING_KEY: u16 = 4330;

const MAX_PRIVATE_PARTS: usize = 4;

#[derive(Default)]
pub(super) struct Charstrings {
    parts: Vec<Part>,
}

struct Part {
    private: Vec<u8>,
    random_bytes_of_encrypted: Option<usize>,
}

pub(super) fn charstrings(font: &[u8]) -> Charstrings {
    let parts = private_parts(font).into_iter().map(|private| Part {
        random_bytes_of_encrypted: random_bytes(&private),
        private,
    });
    Charstrings {
        parts: parts.collect(),
    }
}

impl Charstrings {
    pub(super) fn bytes_searched(&self) -> u64 {
        let bytes = self.parts.iter().map(|part| part.private.len() as u64);
        bytes.sum()
    }

    pub(super) fn writes_notdef(&self) -> bool {
        let mut parts = self.parts.iter();
        parts.any(|part| memmem::find(&part.private, b"/.notdef").is_some())
    }

    pub(super) fn visit_what_reads_as(
        &self,
        name: &str,
        mut visit: impl FnMut(&[u8]) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        for name in spellings(name) {
            for part in &self.parts {
                for at in memmem::find_iter(&part.private, &name) {
                    if let Some(charstring) = charstring(&part.private[at + name.len()..]) {
                        visit(&part.decoded(charstring))?;
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }
}

impl Part {
    fn decoded<'p>(&self, charstring: &'p [u8]) -> Cow<'p, [u8]> {
        self.random_bytes_of_encrypted
            .map_or(Cow::Borrowed(charstring), |random| {
                decrypted(charstring.iter().copied(), CHARSTRING_KEY)
                    .skip(random)
                    .collect()
            })
    }
}

/// read-fonts 0.46.0 reads a name that is not UTF-8 as Latin-1.
fn spellings(name: &str) -> Vec<Vec<u8>> {
    let latin1 = name.chars().map(|char| u8::try_from(char).ok());
    let mut spellings = vec![name.as_bytes().to_vec()];
    spellings.extend(latin1.collect::<Option<Vec<u8>>>());
    spellings.dedup();
    for spelling in &mut spellings {
        spelling.insert(0, b'/');
    }
    spellings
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

fn charstring(after_name: &[u8]) -> Option<&[u8]> {
    after_name.first().filter(|byte| ends_a_token(**byte))?;
    let (length, rest) = number(after_name.trim_ascii_start())?;
    let rest = rest.trim_ascii_start();
    let end = rest.iter().position(u8::is_ascii_whitespace)?;
    rest.get(end + 1..)?.get(..length)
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
