//! Registration checks of what a font makes the text host do, read from the raw tables in time
//! linear in their size. The font crates bound depth, not the work a shared subgraph multiplies.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use rustybuzz::ttf_parser::{self, Tag};

use crate::charstring::{self, MAX_TABLE_STEPS, Version};

/// Most simple glyphs one glyph may expand to through its components.
const MAX_COMPOSITE_LEAVES: u64 = 1_024;

const MAX_COMPOSITE_POINTS: u64 = 1 << 17;

const CHARSTRING_STEPS_PER_FILE_BYTE: u64 = 8;

/// Most paints one COLR v1 base glyph may visit, counting shared paints once per use.
const MAX_PAINT_VISITS: u64 = 16_384;

/// Most faces one collection may hold.
const MAX_COLLECTION_FACES: u32 = 256;

#[derive(Eq, Hash, PartialEq)]
enum CheckedTable {
    Glyphs {
        glyf: Range<*const u8>,
        loca: Range<*const u8>,
        long: bool,
        count: u16,
    },
    Charstrings(Range<*const u8>, Version),
    Paints(Range<*const u8>),
}

pub(crate) struct FileCheck<'a> {
    bytes: &'a [u8],
    checked: HashSet<CheckedTable>,
    charstring_steps_left: u64,
}

impl<'a> FileCheck<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Result<Self, String> {
        if ttf_parser::fonts_in_collection(bytes).is_some_and(|faces| faces > MAX_COLLECTION_FACES)
        {
            return Err(format!(
                "the font collection holds more than {MAX_COLLECTION_FACES} faces"
            ));
        }
        let by_size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        Ok(Self {
            bytes,
            checked: HashSet::new(),
            charstring_steps_left: by_size
                .saturating_mul(CHARSTRING_STEPS_PER_FILE_BYTE)
                .max(MAX_TABLE_STEPS),
        })
    }

    pub(crate) fn face(&mut self, index: u32) -> Result<ttf_parser::Face<'a>, String> {
        let face = open_face(self.bytes, index)?;
        self.check_tables(&face)?;
        Ok(face)
    }

    fn first_time(&mut self, table: CheckedTable) -> bool {
        self.checked.insert(table)
    }

    fn check_tables(&mut self, face: &ttf_parser::Face<'_>) -> Result<(), String> {
        let raw = face.raw_face();
        let table = |tag: &[u8; 4]| table_the_parser_reads(raw, Tag::from_bytes(tag));
        if let (Some(glyf), Some(loca)) = (table(b"glyf"), table(b"loca")) {
            let long = matches!(
                face.tables().head.index_to_location_format,
                ttf_parser::head::IndexToLocationFormat::Long
            );
            let count = face.number_of_glyphs();
            if self.first_time(CheckedTable::Glyphs {
                glyf: glyf.as_ptr_range(),
                loca: loca.as_ptr_range(),
                long,
                count,
            }) {
                check_composites(glyf, loca, long, count)?;
            }
        }
        for (table, version) in [
            (
                table(b"CFF ").filter(|_| face.tables().cff.is_some()),
                Version::One,
            ),
            (
                table(b"CFF2").filter(|_| face.tables().cff2.is_some()),
                Version::Two,
            ),
        ] {
            if let Some(table) = table
                && self.first_time(CheckedTable::Charstrings(table.as_ptr_range(), version))
            {
                charstring::check(table, version, &mut self.charstring_steps_left)?;
            }
        }
        if let Some(colr) = table(b"COLR")
            && self.first_time(CheckedTable::Paints(colr.as_ptr_range()))
        {
            paint_visits(colr)?;
        }
        Ok(())
    }
}

/// `ttf_parser::Face::parse` walks the directory and keeps the last table of a tag, sorted or not,
/// while `ttf_parser::RawFace::table` finds one by binary search.
pub(crate) fn table_the_parser_reads<'a>(
    raw: &ttf_parser::RawFace<'a>,
    tag: Tag,
) -> Option<&'a [u8]> {
    raw.table_records
        .into_iter()
        .filter(|record| record.tag == tag)
        .filter_map(|record| {
            let start = usize::try_from(record.offset).ok()?;
            let end = start.checked_add(usize::try_from(record.length).ok()?)?;
            Some(raw.data.get(start..end))
        })
        .last()?
}

pub(crate) fn open_face(bytes: &[u8], index: u32) -> Result<ttf_parser::Face<'_>, String> {
    let raw = ttf_parser::RawFace::parse(bytes, index).map_err(|error| error.to_string())?;
    if let Some(table) = table_the_parser_reads(&raw, Tag::from_bytes(b"CFF2")) {
        charstring::check_dicts(table)?;
    }
    ttf_parser::Face::parse(bytes, index).map_err(|error| error.to_string())
}

pub(crate) fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

pub(crate) fn u24_at(data: &[u8], at: usize) -> Option<u32> {
    let [high, middle, low] = *data.get(at..)?.first_chunk()?;
    Some(u32::from_be_bytes([0, high, middle, low]))
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

/// Walks a graph from every root without recursion, summing each node's weight and its
/// children's totals, memoized. `children` lists a node's children; a node reached again while
/// it is being counted is a ring.
fn totals<N: Copy + Eq + std::hash::Hash>(
    roots: impl IntoIterator<Item = N>,
    weight: impl Fn(N) -> u64,
    children: impl Fn(N) -> Vec<N>,
    limit: u64,
    what: &str,
    unit: &str,
) -> Result<(), String> {
    // `None` while counting, the total once counted.
    let mut counted = HashMap::<N, Option<u64>>::new();
    for root in roots {
        if counted.contains_key(&root) {
            continue;
        }
        let mut stack = vec![(root, children(root), 0_usize, weight(root))];
        counted.insert(root, None);
        while let Some((node, below, next, total)) = stack.last_mut() {
            if let Some(&child) = below.get(*next) {
                *next += 1;
                match counted.get(&child) {
                    Some(Some(child_total)) => *total = total.saturating_add(*child_total),
                    Some(None) => return Err(format!("{what} refers to itself")),
                    None => {
                        counted.insert(child, None);
                        let entry = (child, children(child), 0, weight(child));
                        stack.push(entry);
                    }
                }
                continue;
            }
            let (node, total) = (*node, *total);
            if total > limit {
                return Err(format!("{what} expands to more than {limit} {unit}"));
            }
            counted.insert(node, Some(total));
            stack.pop();
            if let Some((_, _, _, parent)) = stack.last_mut() {
                *parent = parent.saturating_add(total);
            }
        }
    }
    Ok(())
}

fn check_composites(glyf: &[u8], loca: &[u8], long: bool, glyphs: u16) -> Result<(), String> {
    let range = |glyph: u16| -> Option<&[u8]> {
        let index = usize::from(glyph);
        let (start, end) = if long {
            (u32_at(loca, index * 4)?, u32_at(loca, index * 4 + 4)?)
        } else {
            (
                u32::from(u16_at(loca, index * 2)?) * 2,
                u32::from(u16_at(loca, index * 2 + 2)?) * 2,
            )
        };
        glyf.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
    };
    let components = |glyph: u16| -> Vec<u16> {
        let Some(data) = range(glyph) else {
            return Vec::new();
        };
        if u16_at(data, 0).is_none_or(|contours| contours & 0x8000 == 0) {
            return Vec::new();
        }
        let mut found = Vec::new();
        let mut at = 10;
        while let (Some(flags), Some(component)) = (u16_at(data, at), u16_at(data, at + 2)) {
            found.push(component);
            at += match flags & 0x0003 {
                0x0003 => 8,
                0x0002 => 6,
                _without_offsets_the_parser_reads_no_arguments => 4,
            };
            at += if flags & 0x0008 != 0 {
                2
            } else if flags & 0x0040 != 0 {
                4
            } else if flags & 0x0080 != 0 {
                8
            } else {
                0
            };
            if flags & 0x0020 == 0 {
                break;
            }
        }
        found
    };
    let simple_contours = |glyph: u16| -> Option<usize> {
        let contours = u16_at(range(glyph)?, 0)?;
        (contours & 0x8000 == 0).then_some(usize::from(contours))
    };
    let points = |glyph: u16| -> Option<u64> {
        let last = simple_contours(glyph)?.checked_sub(1)?;
        Some(u64::from(u16_at(range(glyph)?, 10 + 2 * last)?) + 1)
    };
    totals(
        0..glyphs,
        |glyph| u64::from(simple_contours(glyph).is_some()),
        components,
        MAX_COMPOSITE_LEAVES,
        "a composite glyph",
        "simple glyphs",
    )?;
    totals(
        0..glyphs,
        |glyph| 1 + points(glyph).unwrap_or(0),
        components,
        MAX_COMPOSITE_POINTS,
        "a composite glyph",
        "points",
    )
}

/// Checks the paints each COLR v1 base glyph visits.
fn paint_visits(colr: &[u8]) -> Result<(), String> {
    if u16_at(colr, 0) != Some(1) {
        return Ok(());
    }
    let offset = |at: usize| u32_at(colr, at).filter(|offset| *offset != 0);
    let Some(base_list) = offset(14).and_then(|at| usize::try_from(at).ok()) else {
        return Ok(());
    };
    let layer_list = offset(18).and_then(|at| usize::try_from(at).ok());
    let mut bases = HashMap::new();
    let mut previous = None;
    for record in 0..u32_at(colr, base_list).unwrap_or(0) {
        let at = base_list + 4 + 6 * usize::try_from(record).unwrap_or(usize::MAX);
        let (Some(glyph), Some(paint)) = (u16_at(colr, at), u32_at(colr, at + 2)) else {
            break;
        };
        if previous.is_some_and(|previous| glyph <= previous) {
            return Err("the color glyph list of the font is not sorted by glyph".into());
        }
        previous = Some(glyph);
        let paint = usize::try_from(paint).unwrap_or(usize::MAX);
        bases.insert(glyph, base_list.saturating_add(paint));
    }
    let child = |paint: usize, at: usize| -> Option<usize> {
        let relative = u24_at(colr, paint + at).filter(|offset| *offset != 0)?;
        paint.checked_add(usize::try_from(relative).ok()?)
    };
    let children = |paint: usize| -> Vec<usize> {
        match colr.get(paint) {
            Some(1) => {
                let (Some(count), Some(first), Some(list)) =
                    (colr.get(paint + 1), u32_at(colr, paint + 2), layer_list)
                else {
                    return Vec::new();
                };
                (0..u32::from(*count))
                    .filter_map(|layer| {
                        let index = usize::try_from(first.checked_add(layer)?).ok()?;
                        let at = index.checked_mul(4)?.checked_add(4)?.checked_add(list)?;
                        let relative = u32_at(colr, at)?;
                        list.checked_add(usize::try_from(relative).ok()?)
                    })
                    .collect()
            }
            Some(11) => u16_at(colr, paint + 1)
                .and_then(|glyph| bases.get(&glyph).copied())
                .into_iter()
                .collect(),
            Some(10 | 12..=31) => child(paint, 1).into_iter().collect(),
            Some(32) => [child(paint, 1), child(paint, 5)]
                .into_iter()
                .flatten()
                .collect(),
            _ => Vec::new(),
        }
    };
    totals(
        bases.values().copied().collect::<Vec<_>>(),
        |_| 1,
        children,
        MAX_PAINT_VISITS,
        "a color glyph's painting",
        "paints",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_count_shared_children_per_use_and_refuse_rings() {
        // Node n has two children n + 1 up to 10; leaves weigh one.
        let doubling = |node: u32| {
            if node < 10 {
                vec![node + 1, node + 1]
            } else {
                Vec::new()
            }
        };
        let leaf = |node: u32| u64::from(node == 10);
        assert!(totals([0_u32], leaf, doubling, 1_024, "x", "y").is_ok());
        assert!(totals([0_u32], leaf, doubling, 1_023, "x", "y").is_err());
        let ring = |node: u32| vec![(node + 1) % 3];
        let error = totals([0_u32], |_| 1, ring, u64::MAX, "x", "y").expect_err("a ring");
        assert!(error.contains("itself"), "{error}");
    }

    const DOUBLING_CHAIN: usize = 0;
    const SOLID: usize = 1;
    const OTHER_SOLID: usize = 2;

    fn colr_with_bases(depth: u32, bases: &[(u16, usize)]) -> Vec<u8> {
        let base_list = 34_u32;
        let layer_list = base_list + 4 + 6 * u32::try_from(bases.len()).expect("few bases");
        let first_paint = layer_list + 4 + 8 * depth;
        let level = |index: u32| first_paint + 6 * index;
        let solid = |index: u32| level(depth) + 5 * index;
        let paints = [level(0), solid(1), solid(2)];
        let mut table = Vec::new();
        table.extend_from_slice(&1_u16.to_be_bytes());
        table.extend_from_slice(&[0; 12]);
        for offset in [base_list, layer_list, 0, 0, 0] {
            table.extend_from_slice(&offset.to_be_bytes());
        }
        table.extend_from_slice(&u32::try_from(bases.len()).expect("few bases").to_be_bytes());
        for &(glyph, paint) in bases {
            table.extend_from_slice(&glyph.to_be_bytes());
            table.extend_from_slice(&(paints[paint] - base_list).to_be_bytes());
        }
        table.extend_from_slice(&(2 * depth).to_be_bytes());
        for index in 0..depth {
            for _ in 0..2 {
                table.extend_from_slice(&(level(index + 1) - layer_list).to_be_bytes());
            }
        }
        for index in 0..depth {
            table.extend_from_slice(&[1, 2]);
            table.extend_from_slice(&(2 * index).to_be_bytes());
        }
        for _ in 0..3 {
            table.extend_from_slice(&[2, 0, 0, 0x40, 0]);
        }
        table
    }

    fn with_table_replaced(font: &[u8], tag: [u8; 4], table: &[u8]) -> Vec<u8> {
        let mut bytes = font.to_vec();
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        let tables = usize::from(u16_at(font, 4).expect("table count"));
        let record = (0..tables)
            .map(|index| 12 + 16 * index)
            .find(|at| font[*at..*at + 4] == tag)
            .expect("the table is present");
        let offset = u32::try_from(bytes.len()).expect("small font");
        bytes[record + 8..record + 12].copy_from_slice(&offset.to_be_bytes());
        let length = u32::try_from(table.len()).expect("small table");
        bytes[record + 12..record + 16].copy_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(table);
        bytes
    }

    #[derive(Default)]
    struct CountingPainter {
        fills: u64,
    }

    impl ttf_parser::colr::Painter<'_> for CountingPainter {
        fn outline_glyph(&mut self, _: ttf_parser::GlyphId) {}
        fn paint(&mut self, _: ttf_parser::colr::Paint<'_>) {
            self.fills += 1;
        }
        fn push_clip(&mut self) {}
        fn push_clip_box(&mut self, _: ttf_parser::colr::ClipBox) {}
        fn pop_clip(&mut self) {}
        fn push_layer(&mut self, _: ttf_parser::colr::CompositeMode) {}
        fn pop_layer(&mut self) {}
        fn push_transform(&mut self, _: ttf_parser::Transform) {}
        fn pop_transform(&mut self) {}
    }

    #[test]
    fn the_paint_budget_counts_the_base_record_drawing_paints() {
        let fixture = std::fs::read("../../tests/fonts/Alpha2FixtureColor.ttf").expect("fixture");
        let glyph = |text: char| {
            ttf_parser::Face::parse(&fixture, 0)
                .expect("fixture face")
                .glyph_index(text)
                .expect("mapped")
                .0
        };
        let (first, second) = (glyph('\u{E001}'), glyph('\u{E002}'));
        assert!(first < second);
        let depth = 20;
        let sorted = colr_with_bases(depth, &[(first, DOUBLING_CHAIN), (second, SOLID)]);
        let error = paint_visits(&sorted).expect_err("the budget refuses the chain as a base");
        assert!(error.contains("painting"), "{error}");
        // ttf-parser looks a base glyph up by binary search: here it finds the first record.
        let unsorted = colr_with_bases(
            depth,
            &[
                (first, DOUBLING_CHAIN),
                (second, SOLID),
                (first, OTHER_SOLID),
            ],
        );
        let font = with_table_replaced(&fixture, *b"COLR", &unsorted);
        let checked = crate::check_font(&font, 0);
        let face = ttf_parser::Face::parse(&font, 0).expect("face");
        let mut painter = CountingPainter::default();
        face.paint_color_glyph(
            ttf_parser::GlyphId(first),
            0,
            ttf_parser::RgbaColor::new(0, 0, 0, 255),
            &mut painter,
        )
        .expect("paints");
        assert!(
            checked.is_err() || painter.fills <= MAX_PAINT_VISITS,
            "registration gives {checked:?} while drawing the glyph fills {} times",
            painter.fills
        );
    }
}
