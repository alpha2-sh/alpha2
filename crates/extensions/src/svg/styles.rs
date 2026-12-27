//! What simplecss 0.2 and usvg spend on the text of style sheets and `style` attributes.

/// Bytes per step of the text before a term simplecss cannot read. It works out the row and the
/// column of each, about 0.25 ns a byte from the start of the text and 0.8 ns a byte from the start
/// of the line, and drops them: every declaration ends in such a term.
const ROW_BYTES_PER_STEP: u64 = 16;
const COLUMN_BYTES_PER_STEP: u64 = 8;

/// Bytes of rules for one byte of their text, at most: a selector of one letter and a space is
/// a component of 48 bytes in a vector that grows by doubling.
const PARSED_BYTES: u64 = 48;

const DECLARATION_BYTES: u64 = std::mem::size_of::<simplecss::Declaration>() as u64;

pub(super) fn reading_steps(text: &str) -> u64 {
    let mut steps = text.len() as u64;
    let mut line = 0;
    let mut previous = b' ';
    let mut before_space = b' ';
    for (at, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            line = at;
        }
        let ends_number = matches!(previous, b'0'..=b'9' | b'.' | b'+' | b'-')
            && !byte.is_ascii_alphanumeric()
            && !matches!(byte, b'.' | b'%');
        let separates = byte.is_ascii_punctuation()
            && !matches!(
                byte,
                b',' | b':'
                    | b'{'
                    | b'('
                    | b')'
                    | b'"'
                    | b'\''
                    | b'%'
                    | b'/'
                    | b'*'
                    | b'-'
                    | b'_'
                    | b'.'
                    | b'+'
            );
        let ends_nothing = matches!(byte, b';' | b'}') && before_space == b':';
        let failures = u64::from(ends_number) + u64::from(separates) + u64::from(ends_nothing);
        let position = at as u64 / ROW_BYTES_PER_STEP + (at - line) as u64 / COLUMN_BYTES_PER_STEP;
        steps = steps.saturating_add(failures.saturating_mul(position));
        previous = byte;
        if !byte.is_ascii_whitespace() {
            before_space = byte;
        }
    }
    steps
}

/// The most bytes the rules of the style sheet `text` take: simplecss copies the declarations of a
/// block for each selector listed before it.
pub(super) fn rule_bytes(text: &str) -> u64 {
    let (mut lists, mut declarations) = (0_u64, 0_u64);
    for byte in text.bytes() {
        lists += u64::from(byte == b',');
        declarations += u64::from(byte == b':');
    }
    lists
        .saturating_mul(declarations)
        .saturating_mul(DECLARATION_BYTES)
        .saturating_add((text.len() as u64).saturating_mul(PARSED_BYTES))
}
