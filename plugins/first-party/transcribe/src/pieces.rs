//! Divides a segment of text written without spaces between words into timed pieces.

use std::collections::BTreeSet;
use std::ops::Range;

use alpha2_plugin_sdk::MAX_DATA_LABEL_BYTES;
use unicode_segmentation::UnicodeSegmentation;

/// A model's token: its bytes, which may hold part of a character, and when its sound ends.
#[derive(Clone, Debug)]
pub struct Token {
    pub text: Vec<u8>,
    pub end: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub end: i64,
}

struct Group {
    until: usize,
    spoken_end: Option<i64>,
}

struct Part {
    span: Range<usize>,
    spoken_end: Option<i64>,
}

fn push_group(text: &mut String, groups: &mut Vec<Group>, characters: &str, end: i64) {
    text.push_str(characters);
    groups.push(Group {
        until: text.len(),
        spoken_end: characters.chars().any(char::is_alphanumeric).then_some(end),
    });
}

fn whole_characters(tokens: &[Token]) -> (String, Vec<Group>) {
    let mut text = String::new();
    let mut groups = Vec::new();
    let mut pending = Vec::new();
    let mut last_end = 0;
    for token in tokens {
        pending.extend_from_slice(&token.text);
        last_end = token.end;
        while let Err(error) = std::str::from_utf8(&pending) {
            let Some(invalid) = error.error_len() else {
                break;
            };
            let from = error.valid_up_to();
            pending.splice(
                from..from + invalid,
                char::REPLACEMENT_CHARACTER.to_string().into_bytes(),
            );
        }
        if let Ok(characters) = std::str::from_utf8(&pending)
            && !characters.is_empty()
        {
            push_group(&mut text, &mut groups, characters, token.end);
            pending.clear();
        }
    }
    if !pending.is_empty() {
        let characters = String::from_utf8_lossy(&pending);
        push_group(&mut text, &mut groups, &characters, last_end);
    }
    (text, groups)
}

fn unspaced(character: char) -> bool {
    !character.is_whitespace()
        && matches!(
            u32::from(character),
            0x0E00..=0x0EFF
                | 0x1000..=0x109F
                | 0x1780..=0x17FF
                | 0x19E0..=0x19FF
                | 0x2E80..=0x2FDF
                | 0x3000..=0x303F
                | 0x3040..=0x30FF
                | 0x3100..=0x312F
                | 0x31F0..=0x31FF
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xA9E0..=0xA9FF
                | 0xAA60..=0xAA7F
                | 0xF900..=0xFAFF
                | 0xFF00..=0xFFEF
                | 0x20000..=0x3FFFF
        )
}

/// Thai, Lao, Khmer and Burmese, which UAX #14 leaves to a dictionary.
fn breaks_by_dictionary(character: char) -> bool {
    matches!(
        u32::from(character),
        0x0E00..=0x0EFF
            | 0x1000..=0x109F
            | 0x1780..=0x17FF
            | 0x19E0..=0x19FF
            | 0xA9E0..=0xA9FF
            | 0xAA60..=0xAA7F
    )
}

struct Divisions {
    opportunities: BTreeSet<usize>,
    clusters: BTreeSet<usize>,
}

impl Divisions {
    fn of(text: &str) -> Self {
        Self {
            opportunities: unicode_linebreak::linebreaks(text)
                .map(|(at, _)| at)
                .collect(),
            clusters: text.grapheme_indices(true).map(|(at, _)| at).collect(),
        }
    }

    fn allow(&self, text: &str, at: usize) -> bool {
        let (Some(last), Some(next)) = (text[..at].chars().next_back(), text[at..].chars().next())
        else {
            return false;
        };
        if !unspaced(last) || !unspaced(next) {
            return false;
        }
        self.opportunities.contains(&at)
            || (breaks_by_dictionary(last) || breaks_by_dictionary(next))
                && self.clusters.contains(&at)
    }
}

fn divided(text: &str, groups: &[Group]) -> Vec<Part> {
    let divisions = Divisions::of(text);
    let mut parts = Vec::new();
    let mut part = Part {
        span: 0..0,
        spoken_end: None,
    };
    for group in groups {
        if divisions.allow(text, part.span.end) {
            let next = part.span.end..part.span.end;
            parts.push(std::mem::replace(
                &mut part,
                Part {
                    span: next,
                    spoken_end: None,
                },
            ));
        }
        part.span.end = group.until;
        part.spoken_end = group.spoken_end.or(part.spoken_end);
    }
    parts.push(part);
    parts
}

fn timed(parts: Vec<Part>, from: i64) -> Vec<(Range<usize>, i64)> {
    let mut timed: Vec<(Range<usize>, i64)> = Vec::new();
    let mut leading: Option<Part> = None;
    for part in parts {
        let known = timed.last().map_or(from, |(_, end)| *end);
        if let Some(end) = part.spoken_end.filter(|end| *end > known) {
            let start = leading
                .take()
                .map_or(part.span.start, |held| held.span.start);
            timed.push((start..part.span.end, end));
        } else if let Some((span, _)) = timed.last_mut() {
            span.end = part.span.end;
        } else if let Some(leading) = &mut leading {
            leading.span.end = part.span.end;
            leading.spoken_end = part.spoken_end.or(leading.spoken_end);
        } else {
            leading = Some(part);
        }
    }
    if let Some(Part {
        span,
        spoken_end: Some(end),
    }) = leading
    {
        timed.push((span, end));
    }
    timed
}

fn trimmed(text: &str, span: Range<usize>) -> Range<usize> {
    let held = &text[span.clone()];
    let start = span.start + (held.len() - held.trim_start().len());
    start..start + held.trim().len()
}

fn within_the_label_limit(text: &str, groups: &[Group], span: Range<usize>) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start = span.start;
    while span.end - start > MAX_DATA_LABEL_BYTES {
        let limit = start + MAX_DATA_LABEL_BYTES;
        let end = groups
            .iter()
            .map(|group| group.until)
            .take_while(|until| *until <= limit)
            .last()
            .filter(|until| *until > start)
            .unwrap_or_else(|| text.floor_char_boundary(limit));
        parts.push(start..end);
        start = end;
    }
    parts.push(start..span.end);
    parts
}

/// The pieces of one segment, whose sound starts at `from`: one piece for text with spaces between
/// words, else one about every character. Empty when no token is spoken.
#[must_use]
pub fn pieces(tokens: &[Token], from: i64) -> Vec<Piece> {
    let (text, groups) = whole_characters(tokens);
    let mut pieces = Vec::new();
    let mut start = from;
    for (span, end) in timed(divided(&text, &groups), from) {
        let parts = within_the_label_limit(&text, &groups, trimmed(&text, span));
        let count = i64::try_from(parts.len()).unwrap_or(i64::MAX);
        for (part, share) in parts.into_iter().zip(1..) {
            pieces.push(Piece {
                text: text[part].to_owned(),
                end: start + (end - start) * share / count,
            });
        }
        start = end;
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(list: &[(&str, i64)]) -> Vec<Token> {
        list.iter()
            .map(|&(text, end)| Token {
                text: text.as_bytes().to_vec(),
                end,
            })
            .collect()
    }

    fn divided_into(list: &[(&str, i64)]) -> Vec<(String, i64)> {
        let whole: String = list.iter().map(|(text, _)| *text).collect();
        let found: Vec<(String, i64)> = pieces(&tokens(list), 0)
            .into_iter()
            .map(|piece| (piece.text, piece.end))
            .collect();
        let joined: String = found.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(joined, whole.trim());
        found
    }

    fn expected(list: &[(&str, i64)]) -> Vec<(String, i64)> {
        list.iter()
            .map(|&(text, end)| (text.to_owned(), end))
            .collect()
    }

    #[test]
    fn japanese_is_divided_and_a_full_stop_stays_with_its_character() {
        assert_eq!(
            divided_into(&[
                ("\u{6625}", 10),
                ("\u{306e}", 20),
                ("\u{65e5}\u{66ae}", 30),
                ("\u{3067}\u{3059}", 40),
                ("\u{3002}", 45),
            ]),
            expected(&[
                ("\u{6625}", 10),
                ("\u{306e}", 20),
                ("\u{65e5}\u{66ae}", 30),
                ("\u{3067}\u{3059}\u{3002}", 40),
            ])
        );
    }

    #[test]
    fn small_kana_stay_with_the_kana_before_them() {
        assert_eq!(
            divided_into(&[
                ("\u{304d}", 10),
                ("\u{3083}", 20),
                ("\u{304f}", 30),
                ("\u{3063}", 40),
                ("\u{305f}", 50),
            ])
            .first(),
            Some(&("\u{304d}\u{3083}".to_owned(), 20))
        );
    }

    #[test]
    fn a_long_vowel_mark_stays_with_the_kana_before_it() {
        assert_eq!(
            divided_into(&[("\u{30ab}", 10), ("\u{30fc}", 20), ("\u{30c9}", 30)]),
            expected(&[("\u{30ab}\u{30fc}", 20), ("\u{30c9}", 30)])
        );
    }

    #[test]
    fn chinese_is_divided_and_a_comma_stays_with_its_character() {
        assert_eq!(
            divided_into(&[
                ("\u{4f60}\u{597d}", 10),
                ("\u{ff0c}", 12),
                ("\u{4e16}", 20),
                ("\u{754c}", 30),
            ]),
            expected(&[
                ("\u{4f60}\u{597d}\u{ff0c}", 10),
                ("\u{4e16}", 20),
                ("\u{754c}", 30),
            ])
        );
    }

    #[test]
    fn thai_is_divided_between_clusters_only() {
        assert_eq!(
            divided_into(&[
                ("\u{0e17}", 10),
                ("\u{0e35}\u{0e48}", 20),
                ("\u{0e19}", 30),
                ("\u{0e35}\u{0e48}", 40),
            ]),
            expected(&[
                ("\u{0e17}\u{0e35}\u{0e48}", 20),
                ("\u{0e19}\u{0e35}\u{0e48}", 40),
            ])
        );
    }

    #[test]
    fn a_latin_word_inside_japanese_stays_whole() {
        assert_eq!(
            divided_into(&[
                ("\u{79c1}", 10),
                ("\u{306e}", 20),
                ("Sm", 30),
                ("art", 40),
                ("\u{3092}", 50),
                ("\u{898b}", 60),
            ]),
            expected(&[
                ("\u{79c1}", 10),
                ("\u{306e}Smart\u{3092}", 50),
                ("\u{898b}", 60),
            ])
        );
    }

    #[test]
    fn digits_stay_with_the_counter_after_them() {
        assert_eq!(
            divided_into(&[("19", 10), ("20", 20), ("\u{5e74}", 30), ("\u{306b}", 40)]),
            expected(&[("1920\u{5e74}", 30), ("\u{306b}", 40)])
        );
    }

    #[test]
    fn text_with_word_spaces_is_one_piece() {
        assert_eq!(
            divided_into(&[(" recap", 10), ("ture", 20), (",", 25)]),
            expected(&[("recapture,", 20)])
        );
        assert_eq!(
            divided_into(&[(" \u{c548}\u{b155}", 10), ("\u{d558}\u{c138}\u{c694}", 20)]),
            expected(&[("\u{c548}\u{b155}\u{d558}\u{c138}\u{c694}", 20)])
        );
    }

    #[test]
    fn a_space_between_ideographs_stays_inside_a_piece() {
        assert_eq!(
            divided_into(&[
                ("\u{6625}", 10),
                ("\u{590f}\u{3000}", 20),
                ("\u{79cb}", 30),
                ("\u{51ac}", 40),
            ]),
            expected(&[
                ("\u{6625}", 10),
                ("\u{590f}\u{3000}\u{79cb}", 30),
                ("\u{51ac}", 40),
            ])
        );
    }

    #[test]
    fn a_character_spread_over_tokens_ends_with_the_last_of_them() {
        let bytes = "\u{6d1b}".as_bytes();
        let split = [
            Token {
                text: "\u{5510}".into(),
                end: 10,
            },
            Token {
                text: bytes[..2].to_vec(),
                end: 20,
            },
            Token {
                text: bytes[2..].to_vec(),
                end: 30,
            },
        ];
        let piece = |text: &str, end| Piece {
            text: text.to_owned(),
            end,
        };
        assert_eq!(
            pieces(&split, 0),
            [piece("\u{5510}", 10), piece("\u{6d1b}", 30)]
        );
        assert_eq!(pieces(&split[..2], 0), [piece("\u{5510}\u{fffd}", 10)]);
    }

    #[test]
    fn bytes_that_are_no_character_are_replaced_and_keep_what_follows() {
        let broken = [
            Token {
                text: vec![0xff, b'a'],
                end: 10,
            },
            Token {
                text: vec![0xe6],
                end: 20,
            },
            Token {
                text: b"b".to_vec(),
                end: 30,
            },
        ];
        assert_eq!(
            pieces(&broken, 0),
            [Piece {
                text: "\u{fffd}a\u{fffd}b".to_owned(),
                end: 30
            }]
        );
    }

    #[test]
    fn tokens_that_end_together_are_one_piece() {
        assert_eq!(
            divided_into(&[
                ("\u{4e00}", 0),
                ("\u{4e8c}", 10),
                ("\u{4e09}", 10),
                ("\u{56db}", 9),
                ("\u{4e94}", 20),
            ]),
            expected(&[("\u{4e00}\u{4e8c}\u{4e09}\u{56db}", 10), ("\u{4e94}", 20)])
        );
    }

    #[test]
    fn a_segment_without_a_letter_or_digit_has_no_piece() {
        assert_eq!(pieces(&tokens(&[(" -", 10), ("\u{3002}", 20)]), 0), []);
        assert_eq!(pieces(&[], 0), []);
    }

    #[test]
    fn a_leading_bracket_joins_the_character_after_it() {
        assert_eq!(
            divided_into(&[("\u{300c}", 5), ("\u{6625}", 10), ("\u{300d}", 15)]),
            expected(&[("\u{300c}\u{6625}\u{300d}", 10)])
        );
    }

    #[test]
    fn a_text_too_long_for_a_label_comes_back_whole_in_parts() {
        let long = "\u{e9}".repeat(300);
        let found = divided_into(&[(&long, 60)]);
        let ends: Vec<i64> = found.iter().map(|(_, end)| *end).collect();
        assert_eq!(ends, [20, 40, 60]);
        assert!(
            found
                .iter()
                .all(|(text, _)| text.len() <= MAX_DATA_LABEL_BYTES)
        );
        let odd = format!("a{long}");
        assert_eq!(divided_into(&[(&odd, 60)])[0].0.len(), 255);
        let word = "abc".repeat(40);
        let found = divided_into(&[(&word, 10), (&word, 20), (&word, 30)]);
        assert_eq!(
            found.iter().map(|(text, _)| text.len()).collect::<Vec<_>>(),
            [240, 120]
        );
    }
}
