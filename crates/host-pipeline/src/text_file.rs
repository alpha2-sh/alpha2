//! One decoding rule for user text files (project and effects JSON, `.cube` LUTs).

use std::path::Path;

/// Why the file at `path`, named `what`, is not text, for the offset [`decode_user_text`] gave.
#[must_use]
pub fn not_text(what: &str, path: &Path, offset: usize) -> String {
    format!(
        "{what} {} is not UTF-8 text (invalid byte at offset {offset}); save it as UTF-8",
        path.display()
    )
}

/// Decodes UTF-8 with an optional BOM, or UTF-16 with a little- or big-endian BOM (what Windows
/// `PowerShell` 5.1 writes). Legacy code pages are refused rather than guessed at.
///
/// # Errors
/// The offset of the first byte that is not such text.
pub fn decode_user_text(bytes: &[u8]) -> Result<String, usize> {
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return std::str::from_utf8(rest)
            .map(str::to_owned)
            .map_err(|error| 3 + error.valid_up_to());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return decode_utf16(rest, u16::from_le_bytes).map_err(|offset| 2 + offset);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        return decode_utf16(rest, u16::from_be_bytes).map_err(|offset| 2 + offset);
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|error| error.valid_up_to())
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Result<String, usize> {
    let (pairs, odd) = bytes.as_chunks::<2>();
    if !odd.is_empty() {
        return Err(bytes.len() - 1);
    }
    let mut text = String::with_capacity(pairs.len());
    let mut units = 0;
    for decoded in char::decode_utf16(pairs.iter().map(|pair| unit(*pair))) {
        let decoded = decoded.map_err(|_| units * 2)?;
        units += decoded.len_utf16();
        text.push(decoded);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_text_is_utf8_with_or_without_a_mark_or_utf16_behind_one() {
        let text = "{\"name\": \"\u{d55c}\"}";
        let utf16 = |little: bool| {
            text.encode_utf16()
                .flat_map(|unit| {
                    if little {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    }
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(decode_user_text(text.as_bytes()).as_deref(), Ok(text));
        let marked = [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat();
        assert_eq!(decode_user_text(&marked).as_deref(), Ok(text));
        let little = [b"\xff\xfe".as_slice(), &utf16(true)].concat();
        assert_eq!(decode_user_text(&little).as_deref(), Ok(text));
        let big = [b"\xfe\xff".as_slice(), &utf16(false)].concat();
        assert_eq!(decode_user_text(&big).as_deref(), Ok(text));
        assert_eq!(decode_user_text(b"{\"a\": \"\xc7\xd1\"}"), Err(7));
        assert_eq!(decode_user_text(b"\xff\xfe{\0\""), Err(4));
        assert_eq!(decode_user_text(b"\xff\xfe{\0\x00\xd8"), Err(4));
    }
}
