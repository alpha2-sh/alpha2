//! Counts the tables hayro-font 0.5.0 builds anew for each font dictionary.

use hayro_svg::hayro_syntax::object::{Array, Dict, ObjectIdentifier};

/// hayro-cmap 0.1.1 holds up to this many bytes for each of a character map.
pub(super) const HELD_BYTES_A_STREAM_BYTE: u64 = 4;

const HELD_BYTES_A_WIDTH: u64 = 32;

const LEAST_BYTES_OF_A_NUMBER: u64 = 2;

fn descendant<'a>(font: &Dict<'a>) -> Option<Dict<'a>> {
    font.get::<Array<'_>>(b"DescendantFonts")?
        .iter::<Dict<'_>>()
        .next()
}

pub(super) fn streams_read_for(font: &Dict<'_>) -> impl Iterator<Item = ObjectIdentifier> {
    let descendant = descendant(font);
    let of_descendant = descendant.and_then(|font| font.get_ref(b"CIDToGIDMap"));
    [b"ToUnicode".as_slice(), b"Encoding"]
        .map(|key| font.get_ref(key))
        .into_iter()
        .chain([of_descendant])
        .flatten()
        .map(ObjectIdentifier::from)
}

/// The bytes the glyph metrics of a composite font take (PDF 32000-1:2008, 9.7.4.3).
pub(super) fn width_bytes(font: &Dict<'_>) -> u64 {
    let Some(font) = descendant(font) else {
        return 0;
    };
    let glyphs = |key: &[u8], is_vertical| {
        font.get::<Array<'_>>(key)
            .map_or(0, |metrics| glyphs_of(&metrics, is_vertical))
    };
    glyphs(b"W", false)
        .saturating_add(glyphs(b"W2", true))
        .saturating_mul(HELD_BYTES_A_WIDTH)
}

fn glyphs_of(metrics: &Array<'_>, is_vertical: bool) -> u64 {
    let mut total = 0_u64;
    let mut items = metrics.flex_iter();
    loop {
        let glyphs = if let Some((_, listed)) = items.next::<(u32, Array<'_>)>() {
            listed.data().len() as u64 / LEAST_BYTES_OF_A_NUMBER + 1
        } else {
            let range = if is_vertical {
                items
                    .next::<(u32, u32, f32, f32, f32)>()
                    .map(|range| (range.0, range.1))
            } else {
                items
                    .next::<(u32, u32, f32)>()
                    .map(|range| (range.0, range.1))
            };
            let Some((first, last)) = range else {
                return total;
            };
            u64::from(last.saturating_sub(first)) + 1
        };
        total = total.saturating_add(glyphs);
    }
}
