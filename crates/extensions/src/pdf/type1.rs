//! Finds the charstrings of a Type 1 font program by name, which read-fonts 0.46.0 keeps to itself.

use std::borrow::Cow;
use std::ops::ControlFlow;

use memchr::memmem;

// Adobe Type 1 Font Format, 7.1.
const EEXEC_KEY: u16 = 55665;
const CHARSTRING_KEY: u16 = 4330;

const MAX_PRIVATE_PARTS: usize = 4;

const MAX_PRIVATE_BYTES: usize = 64 << 20;

const MAX_ENCRYPTIONS: usize = 8;

const MAX_COMMENT_BYTES: usize = 2048;

#[derive(Default)]
pub(super) struct Charstrings {
    parts: Vec<Part>,
}

struct Part {
    private: Vec<u8>,
    encryptions: Vec<Encryption>,
}

enum Entry<'p> {
    Charstring(&'p [u8]),
    Unread,
    Other,
}

#[derive(Clone, Copy, PartialEq)]
enum Encryption {
    None,
    After { random_bytes: usize },
}

pub(super) fn charstrings(font: &[u8]) -> Charstrings {
    let parts = private_parts(font).into_iter().map(|private| Part {
        encryptions: encryptions(&private),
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

    pub(super) fn lacks_notdef(&self) -> bool {
        let writes = |part: &Part| memmem::find(&part.private, b"/.notdef").is_some();
        !self.parts.is_empty() && !self.parts.iter().any(writes)
    }

    pub(super) fn visit_what_reads_as(
        &self,
        name: &str,
        mut visit: impl FnMut(Option<&[u8]>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        for name in spellings(name) {
            for part in &self.parts {
                for at in memmem::find_iter(&part.private, &name) {
                    match entry(&part.private[at + name.len()..]) {
                        Entry::Charstring(charstring) => {
                            for encryption in &part.encryptions {
                                visit(Some(&encryption.decoded(charstring)))?;
                            }
                        }
                        Entry::Unread => visit(None)?,
                        Entry::Other => {}
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }
}

impl Encryption {
    fn decoded(self, charstring: &[u8]) -> Cow<'_, [u8]> {
        match self {
            Self::None => Cow::Borrowed(charstring),
            Self::After { random_bytes } => decrypted(charstring.iter().copied(), CHARSTRING_KEY)
                .skip(random_bytes)
                .collect(),
        }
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

fn encryptions(private: &[u8]) -> Vec<Encryption> {
    const KEY: &[u8] = b"/lenIV";
    let mut found = vec![Encryption::After { random_bytes: 4 }];
    for at in memmem::find_iter(private, KEY) {
        let Some(value) = to_the_next_token(&private[at + KEY.len()..]) else {
            return Vec::new();
        };
        let Some((value, _)) = number(value) else {
            continue;
        };
        let encryption = usize::try_from(value).map_or(Encryption::None, |random_bytes| {
            Encryption::After { random_bytes }
        });
        if !found.contains(&encryption) {
            found.push(encryption);
        }
        if found.len() > MAX_ENCRYPTIONS {
            return Vec::new();
        }
    }
    found
}

fn entry(after_name: &[u8]) -> Entry<'_> {
    if !after_name.first().is_some_and(|byte| ends_a_token(*byte)) {
        return Entry::Other;
    }
    to_the_next_token(after_name).map_or(Entry::Unread, |length| {
        binary_token(length).map_or(Entry::Other, Entry::Charstring)
    })
}

/// read-fonts 0.46.0 knows a binary token by `RD` or `-|` after its length.
fn binary_token(length: &[u8]) -> Option<&[u8]> {
    let (length, rest) = number(length)?;
    let rest = without_whitespace(rest);
    let rest = rest
        .strip_prefix(b"RD")
        .or_else(|| rest.strip_prefix(b"-|"))?;
    rest.get(1..)?.get(..usize::try_from(length).ok()?)
}

fn to_the_next_token(mut text: &[u8]) -> Option<&[u8]> {
    loop {
        text = without_whitespace(text);
        text = match text {
            [b'%', comment @ ..] => {
                let start = &comment[..comment.len().min(MAX_COMMENT_BYTES)];
                let end = memchr::memchr2(b'\n', b'\r', start)?;
                &comment[end..]
            }
            [b'<', b'<', rest @ ..] | [b'>', b'>', rest @ ..] => rest,
            _ => return Some(text),
        };
    }
}

fn without_whitespace(text: &[u8]) -> &[u8] {
    let is_token = |byte: &u8| !matches!(byte, b' ' | b'\n' | b'\r' | b'\t' | b'\0' | 0x0c);
    &text[text.iter().position(is_token).unwrap_or(text.len())..]
}

const fn ends_a_token(byte: u8) -> bool {
    byte <= b' '
        || matches!(
            byte,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

fn number(text: &[u8]) -> Option<(i64, &[u8])> {
    let end = text.iter().position(|byte| ends_a_token(*byte))?;
    let (token, rest) = text.split_at(end);
    let token = std::str::from_utf8(token).ok()?;
    let value = match token.split_once('#') {
        Some((radix, digits)) => {
            let radix = radix
                .parse()
                .ok()
                .filter(|radix| (2..=36).contains(radix))?;
            i64::from_str_radix(digits, radix).ok()?
        }
        None => token.parse().ok()?,
    };
    Some((value, rest))
}

fn private_parts(font: &[u8]) -> Vec<Vec<u8>> {
    if let Some(binary) = binary_segments(font) {
        if binary.len() > MAX_PRIVATE_BYTES {
            return Vec::new();
        }
        return vec![private(binary.into_iter())];
    }
    let texts: Vec<&[u8]> = memmem::find_iter(font, b"eexec")
        .take(MAX_PRIVATE_PARTS + 1)
        .map(|at| encrypted_text(&font[at + b"eexec".len()..]))
        .collect();
    let bytes: usize = texts.iter().map(|text| text.len()).sum();
    if texts.len() > MAX_PRIVATE_PARTS || bytes > MAX_PRIVATE_BYTES {
        return Vec::new();
    }
    texts
        .into_iter()
        .map(|text| {
            if text.len() > 3 && text[..4].iter().all(u8::is_ascii_hexdigit) {
                private(bytes_of_hex(text).into_iter())
            } else {
                private(text.iter().copied())
            }
        })
        .collect()
}

/// read-fonts 0.46.0 stops at a carriage return that no line feed follows (`find_eexec_data`).
fn encrypted_text(after_eexec: &[u8]) -> &[u8] {
    let mut line_feed = None;
    let start = after_eexec
        .iter()
        .enumerate()
        .position(|(at, byte)| match byte {
            b' ' | b'\t' => false,
            b'\n' => {
                line_feed = Some(at);
                false
            }
            b'\r' => {
                let next = || memchr::memchr(b'\n', &after_eexec[at..]).map(|next| next + at);
                line_feed = line_feed.or_else(next);
                line_feed.is_none_or(|line_feed| line_feed < at)
            }
            _ => true,
        });
    &after_eexec[start.unwrap_or(after_eexec.len())..]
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
