//! Small fonts written table by table, for shapes no font tool writes.

use super::super::*;

pub(super) fn words(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_be_bytes()).collect()
}

pub(super) fn long(value: usize) -> [u8; 4] {
    u32::try_from(value).expect("fits").to_be_bytes()
}

fn cmap(characters: &[char]) -> Vec<u8> {
    let mut table = words(&[0, 1, 3, 10, 0, 12, 12, 0]);
    table.extend(long(16 + 12 * characters.len()));
    table.extend(long(0));
    table.extend(long(characters.len()));
    for (index, &character) in characters.iter().enumerate() {
        let code = u32::from(character).to_be_bytes();
        table.extend([code, code, long(index + 1)].concat());
    }
    table
}

fn face(
    magic: [u8; 4],
    glyphs: usize,
    advance: u16,
    characters: &[char],
    outlines: Vec<([u8; 4], Vec<u8>)>,
) -> Vec<u8> {
    let count = u16::try_from(glyphs).expect("few glyphs");
    let mut head = vec![0; 54];
    head[1] = 1;
    head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
    head[51] = 1;
    let mut hhea = vec![0; 36];
    hhea[1] = 1;
    hhea[4..6].copy_from_slice(&800_i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200_i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&count.to_be_bytes());
    let mut maxp = vec![0, 1, 0, 0];
    maxp.extend(count.to_be_bytes());
    maxp.resize(32, 0);
    let mut tables = vec![
        (*b"cmap", cmap(characters)),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", words(&[advance, 0]).repeat(glyphs)),
        (*b"maxp", maxp),
    ];
    tables.extend(outlines);
    tables.sort();
    let mut font = magic.to_vec();
    font.extend(words(&[
        u16::try_from(tables.len()).expect("few tables"),
        0,
        0,
        0,
    ]));
    let mut at = 12 + 16 * tables.len();
    for (tag, table) in &tables {
        font.extend(tag);
        font.extend([0; 4]);
        font.extend(long(at));
        font.extend(long(table.len()));
        at += table.len().next_multiple_of(4);
    }
    for (_, table) in tables {
        font.extend(&table);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    font
}

pub(super) fn squares_for(characters: &[char]) -> Vec<u8> {
    let square = contour(&[(0, 0), (500, 0), (0, 500), (-500, 0)]);
    let glyphs = vec![square; characters.len() + 1];
    glyf_font_for(characters, &glyphs, 600, Vec::new())
}

pub(super) fn glyf_font(
    glyphs: &[Vec<u8>],
    advance: u16,
    extra: Vec<([u8; 4], Vec<u8>)>,
) -> Vec<u8> {
    glyf_font_for(&['A'], glyphs, advance, extra)
}

fn glyf_font_for(
    characters: &[char],
    glyphs: &[Vec<u8>],
    advance: u16,
    extra: Vec<([u8; 4], Vec<u8>)>,
) -> Vec<u8> {
    let mut at = 0;
    let mut loca = long(0).to_vec();
    for glyph in glyphs {
        at += glyph.len();
        loca.extend(long(at));
    }
    let mut outlines = vec![(*b"glyf", glyphs.concat()), (*b"loca", loca)];
    outlines.extend(extra);
    face([0, 1, 0, 0], glyphs.len(), advance, characters, outlines)
}

pub(super) fn contour(steps: &[(i16, i16)]) -> Vec<u8> {
    let last = u16::try_from(steps.len() - 1).expect("few points");
    let mut data = words(&[1, 0, 0, 1000, 1000, last, 0]);
    data.extend(vec![1; steps.len()]);
    data.extend(steps.iter().flat_map(|(x, _)| x.to_be_bytes()));
    data.extend(steps.iter().flat_map(|(_, y)| y.to_be_bytes()));
    data.resize(data.len().next_multiple_of(4), 0);
    data
}

pub(super) fn composite(components: &[u16]) -> Vec<u8> {
    let mut data = words(&[u16::MAX, 0, 0, 1000, 1000]);
    for (index, component) in components.iter().enumerate() {
        let more = u16::from(index + 1 < components.len()) << 5;
        let offsets = 0x0002;
        data.extend(words(&[more | offsets, *component, 0]));
    }
    data.resize(data.len().next_multiple_of(4), 0);
    data
}

pub(super) fn number(value: i16) -> Vec<u8> {
    [vec![28], value.to_be_bytes().to_vec()].concat()
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Format {
    Cff,
    CffByFontDict,
    Cff2,
}

#[derive(Default)]
pub(super) struct Charstrings {
    pub(super) glyphs: Vec<Vec<u8>>,
    pub(super) global: Vec<Vec<u8>>,
    pub(super) local: Vec<Vec<u8>>,
}

impl Charstrings {
    pub(super) fn table(&self, format: Format) -> Vec<u8> {
        let mut offsets = Offsets::default();
        for _ in 0..2 {
            let (table, found) = match format {
                Format::Cff | Format::CffByFontDict => self.one(format, offsets),
                Format::Cff2 => self.two(offsets),
            };
            if found == offsets {
                return table;
            }
            offsets = found;
        }
        match format {
            Format::Cff | Format::CffByFontDict => self.one(format, offsets).0,
            Format::Cff2 => self.two(offsets).0,
        }
    }

    pub(super) fn font(&self, format: Format) -> Vec<u8> {
        let tag = if format == Format::Cff2 {
            *b"CFF2"
        } else {
            *b"CFF "
        };
        face(
            *b"OTTO",
            self.glyphs.len(),
            800,
            &['A'],
            vec![(tag, self.table(format))],
        )
    }

    fn one(&self, format: Format, at: Offsets) -> (Vec<u8>, Offsets) {
        let private = entry(&[PRIVATE_BYTES, at.private], &[18]);
        let mut top = Vec::new();
        if format == Format::CffByFontDict {
            top.extend(entry(&[0, 0, 0], &[12, 30]));
            top.extend(entry(&[at.charset], &[15]));
            top.extend(entry(&[at.font_dicts], &[12, 36]));
            top.extend(entry(&[at.select], &[12, 37]));
        } else {
            top.extend(&private);
        }
        top.extend(entry(&[at.glyphs], &[17]));
        let mut table = vec![1, 0, 4, 4];
        table.extend(index(&[b"Built".to_vec()], format));
        table.extend(index(&[top], format));
        table.extend(index(&[], format));
        table.extend(index(&self.global, format));
        let mut found = Offsets {
            glyphs: table.len(),
            ..Offsets::default()
        };
        table.extend(index(&self.glyphs, format));
        if format == Format::CffByFontDict {
            let count = u16::try_from(self.glyphs.len()).expect("few glyphs");
            found.charset = table.len();
            table.push(0);
            table.extend((1..count).flat_map(|glyph| words(&[glyph])));
            found.font_dicts = table.len();
            let font_dict_without_subroutines = Vec::new();
            table.extend(index(&[font_dict_without_subroutines, private], format));
            found.select = table.len();
            table.push(3);
            table.extend(words(&[2, 0]));
            table.push(0);
            table.extend(words(&[1]));
            table.push(1);
            table.extend(words(&[count]));
        }
        found.private = table.len();
        table.extend(entry(&[PRIVATE_BYTES], &[19]));
        table.extend(index(&self.local, format));
        (table, found)
    }

    fn two(&self, at: Offsets) -> (Vec<u8>, Offsets) {
        let format = Format::Cff2;
        let top = [
            entry(&[at.glyphs], &[17]),
            entry(&[at.font_dicts], &[12, 36]),
            entry(&[at.variations], &[24]),
        ]
        .concat();
        let mut table = vec![2, 0, 5];
        table.extend(words(&[u16::try_from(top.len()).expect("a short DICT")]));
        table.extend(top);
        table.extend(index(&self.global, format));
        let mut found = Offsets {
            glyphs: table.len(),
            ..Offsets::default()
        };
        table.extend(index(&self.glyphs, format));
        found.font_dicts = table.len();
        table.extend(index(&[entry(&[PRIVATE_BYTES, at.private], &[18])], format));
        found.private = table.len();
        table.extend(entry(&[PRIVATE_BYTES], &[19]));
        table.extend(index(&self.local, format));
        found.variations = table.len();
        table.extend(words(&[30, 1, 0, 12, 1, 0, 22]));
        table.extend(words(&[1, 1, 0, 0x4000, 0x4000]));
        table.extend(words(&[0, 0, 1, 0]));
        (table, found)
    }
}

const PRIVATE_BYTES: usize = 6;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Offsets {
    glyphs: usize,
    charset: usize,
    font_dicts: usize,
    select: usize,
    private: usize,
    variations: usize,
}

fn entry(operands: &[usize], operator: &[u8]) -> Vec<u8> {
    let mut entry = Vec::new();
    for operand in operands {
        entry.push(29);
        entry.extend(long(*operand));
    }
    entry.extend(operator);
    entry
}

fn index(items: &[Vec<u8>], format: Format) -> Vec<u8> {
    let count = long(items.len());
    let mut data = if format == Format::Cff2 {
        count.to_vec()
    } else {
        count[2..].to_vec()
    };
    if items.is_empty() {
        return data;
    }
    data.push(4);
    let mut at = 1;
    data.extend(long(at));
    for item in items {
        at += item.len();
        data.extend(long(at));
    }
    data.extend(items.concat());
    data
}

pub(super) fn registered(bytes: Vec<u8>) -> TextRasterizer {
    TextRasterizer::new(vec![TextFont {
        family: "Built".into(),
        bytes: bytes.into(),
        face_index: 0,
    }])
    .expect("registers")
}
