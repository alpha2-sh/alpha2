//! Applying fixes: text edits to the text, path edits to the tree.

use crate::diagnostic::{Applicability, Diagnostic, Edit, Fix};

/// Two edits that change one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    /// Byte offset where the edits meet.
    pub offset: usize,
}

/// `text` with the text edits applied; other edits are ignored.
///
/// # Errors
/// [`Overlap`] when two edits change overlapping bytes, or an edit lies outside the text or
/// splits a character.
pub fn apply_text<'e>(
    text: &str,
    edits: impl IntoIterator<Item = &'e Edit>,
) -> Result<String, Overlap> {
    let mut spans: Vec<(usize, usize, &str)> = edits
        .into_iter()
        .filter_map(|edit| match edit {
            Edit::Text {
                offset,
                length,
                replacement,
            } => Some((*offset, *length, replacement.as_str())),
            _ => None,
        })
        .collect();
    spans.sort_by_key(|&(offset, length, _)| (offset, length));
    for pair in spans.windows(2) {
        let (offset, length, _) = pair[0];
        if offset + length > pair[1].0 || (length == 0 && pair[1].1 == 0 && offset == pair[1].0) {
            return Err(Overlap { offset: pair[1].0 });
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (offset, length, replacement) in spans {
        let end = offset + length;
        if end > text.len() || !text.is_char_boundary(offset) || !text.is_char_boundary(end) {
            return Err(Overlap { offset });
        }
        out.push_str(&text[at..offset]);
        out.push_str(replacement);
        at = end;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

/// The certain fixes of `diagnostics`, in order.
pub fn certain(diagnostics: &[Diagnostic]) -> impl Iterator<Item = &Fix> {
    diagnostics
        .iter()
        .flat_map(|diagnostic| &diagnostic.fixes)
        .filter(|fix| fix.applicability == Applicability::Certain)
}
