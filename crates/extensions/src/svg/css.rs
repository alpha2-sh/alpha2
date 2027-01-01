//! The structure of CSS text, where simplecss 0.2 passes over what it cannot read.

use std::ops::Range;

pub(super) enum Statement {
    At(Range<usize>),
    Rule {
        selectors: Range<usize>,
        block: Range<usize>,
    },
}

pub(super) struct Declaration {
    pub(super) name: Range<usize>,
    pub(super) value: Range<usize>,
}

pub(super) fn statements(text: &str) -> impl Iterator<Item = Statement> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = skip_blank(text, at, text.len());
        if start >= text.len() {
            return None;
        }
        let at_rule = text.as_bytes()[start] == b'@';
        let stops: &[u8] = if at_rule { b";{" } else { b"{" };
        let head = until(text, start..text.len(), stops);
        let opens = text.as_bytes().get(head) == Some(&b'{');
        let block = if opens {
            head + 1..until(text, head + 1..text.len(), b"}")
        } else {
            head..head
        };
        at = (block.end + 1).min(text.len());
        let prelude = trim(text, start..head);
        Some(if at_rule {
            Statement::At(prelude)
        } else {
            Statement::Rule {
                selectors: prelude,
                block,
            }
        })
    })
}

pub(super) fn declarations(
    text: &str,
    block: Range<usize>,
) -> impl Iterator<Item = Declaration> + '_ {
    whole_declarations(text, block).map(|(_, declaration)| declaration)
}

pub(super) fn whole_declarations(
    text: &str,
    block: Range<usize>,
) -> impl Iterator<Item = (Range<usize>, Declaration)> + '_ {
    let block_end = block.end;
    split(text, block, b';').filter_map(move |whole| {
        let colon = until(text, whole.clone(), b":");
        if colon == whole.end {
            return None;
        }
        let value = colon + 1..whole.end;
        let value = value.start..until(text, value, b"!");
        let after = until(text, whole.end..block_end, b";");
        let declaration = Declaration {
            name: trim(text, whole.start..colon),
            value: trim(text, value),
        };
        Some((whole.start..(after + 1).min(block_end), declaration))
    })
}

pub(super) fn split(
    text: &str,
    range: Range<usize>,
    separator: u8,
) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut at = range.start;
    std::iter::from_fn(move || {
        if at >= range.end {
            return None;
        }
        let end = until(text, at..range.end, &[separator]);
        let part = trim(text, at..end);
        at = end + 1;
        Some(part)
    })
    .filter(|part| !part.is_empty())
}

pub(super) fn until(text: &str, range: Range<usize>, stops: &[u8]) -> usize {
    let bytes = &text.as_bytes()[..range.end];
    let (mut at, mut depth) = (range.start, 0_usize);
    while at < range.end {
        let byte = bytes[at];
        if depth == 0 && stops.contains(&byte) {
            return at;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'"' | b'\'' => at = string_end(bytes, at),
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = comment_end(bytes, at);
                continue;
            }
            b'\\' => at += 1,
            _ => {}
        }
        at += 1;
    }
    range.end
}

pub(super) fn string_end(bytes: &[u8], open: usize) -> usize {
    let mut at = open + 1;
    while at < bytes.len() && bytes[at] != bytes[open] {
        at += if bytes[at] == b'\\' { 2 } else { 1 };
    }
    at
}

fn comment_end(bytes: &[u8], open: usize) -> usize {
    bytes[open + 2..]
        .windows(2)
        .position(|pair| pair == b"*/")
        .map_or(bytes.len(), |at| open + 2 + at + 2)
}

fn skip_blank(text: &str, mut at: usize, end: usize) -> usize {
    let bytes = &text.as_bytes()[..end];
    while at < end {
        if bytes[at].is_ascii_whitespace() {
            at += 1;
        } else if bytes[at..].starts_with(b"/*") {
            at = comment_end(bytes, at);
        } else {
            break;
        }
    }
    at
}

fn trim(text: &str, range: Range<usize>) -> Range<usize> {
    let start = skip_blank(text, range.start, range.end);
    start..start + text[start..range.end].trim_end().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_is_cut_where_css_cuts_it() {
        let text = r#"/* a{} */ @import "x;{"; .a, b:not(.c, d) { fill: red; --k: {;} ; stroke: url("a;b") ! important;; x } @media print { .b { fill: blue } } c{d:e"#;
        let mut read = Vec::new();
        for statement in statements(text) {
            match statement {
                Statement::At(prelude) => read.push(text[prelude].to_owned()),
                Statement::Rule { selectors, block } => {
                    read.extend(split(text, selectors, b',').map(|one| text[one].to_owned()));
                    read.extend(
                        declarations(text, block)
                            .map(|one| format!("{}={}", &text[one.name], &text[one.value])),
                    );
                }
            }
        }
        assert_eq!(
            read,
            [
                r#"@import "x;{""#,
                ".a",
                "b:not(.c, d)",
                "fill=red",
                "--k={;}",
                r#"stroke=url("a;b")"#,
                "@media print",
                "c",
                "d=e",
            ]
        );
    }

    #[test]
    fn broken_css_ends_with_its_text() {
        for text in [
            "",
            "@",
            "{",
            "}",
            "a",
            "a{",
            "a{b",
            "a{b:",
            "a{b:'",
            "/*",
            "a{b:\\",
            "'",
            "a{b:/*",
            "\u{e9}{\u{e9}:\u{e9}",
            "a{b:(}",
            "\\",
        ] {
            for statement in statements(text) {
                if let Statement::Rule { block, .. } = statement {
                    for one in declarations(text, block) {
                        let _ = (&text[one.name], &text[one.value]);
                    }
                }
            }
        }
    }
}
