use rustybuzz::ttf_parser::{Face, GlyphId};

use super::super::*;
use super::built_fonts::{
    Charstrings, Format, composite, contour, glyf_font, long, number, registered, words,
};
use crate::charstring::{MAX_GLYPH_STEPS, Version, glyph_steps};

const RETURN: u8 = 11;
const LOCAL: u8 = 10;
const GLOBAL: u8 = 29;
const END: u8 = 14;
const FORMATS: [Format; 3] = [Format::Cff, Format::CffByFontDict, Format::Cff2];

/// `10 hlineto`, one line segment.
const LINE: &[u8] = &[149, 6];

fn subroutine(number: usize) -> u8 {
    u8::try_from(number + 139 - 107).expect("few subroutines")
}

fn returning(format: Format, code: &[u8]) -> Vec<u8> {
    let end: &[u8] = if format == Format::Cff2 {
        &[]
    } else {
        &[RETURN]
    };
    [code, end].concat()
}

fn ending(format: Format, code: &[u8]) -> Vec<u8> {
    let end: &[u8] = if format == Format::Cff2 { &[] } else { &[END] };
    [code, end].concat()
}

fn nested(format: Format, call: u8, calls: usize, leaf: &[u8]) -> Vec<u8> {
    let below = |level: usize| [subroutine(level), call].repeat(calls);
    let mut subroutines = vec![returning(format, leaf)];
    subroutines.extend((1..10).map(|level| returning(format, &below(level - 1))));
    let glyph = [[239, 22].as_slice(), &below(9)].concat();
    let mut charstrings = Charstrings {
        glyphs: vec![ending(format, &[]), ending(format, &glyph)],
        ..Charstrings::default()
    };
    if call == LOCAL {
        charstrings.local = subroutines;
    } else {
        charstrings.global = subroutines;
    }
    charstrings.font(format)
}

fn refusal(bytes: &[u8]) -> String {
    check_font(bytes, 0).expect_err("refused").to_string()
}

fn callbacks(face: &Face<'_>, glyph: u16) -> u32 {
    struct Count(u32);
    impl ttf_parser::OutlineBuilder for Count {
        fn move_to(&mut self, _: f32, _: f32) {
            self.0 += 1;
        }
        fn line_to(&mut self, _: f32, _: f32) {
            self.0 += 1;
        }
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
            self.0 += 1;
        }
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
            self.0 += 1;
        }
        fn close(&mut self) {
            self.0 += 1;
        }
    }
    let mut count = Count(0);
    face.outline_glyph(GlyphId(glyph), &mut count);
    count.0
}

#[test]
fn a_cff_font_whose_glyph_expands_past_a_budget_is_refused_at_registration() {
    for format in FORMATS {
        for call in [LOCAL, GLOBAL] {
            for leaf in [LINE, &[139, 22]] {
                let refused = refusal(&nested(format, call, 100, leaf));
                assert!(refused.contains("65536 steps"), "{refused}");
            }
        }
        let blended = [141, 141, 140, 16, 6].as_slice();
        if format == Format::Cff2 {
            assert!(refusal(&nested(format, GLOBAL, 100, blended)).contains("65536 steps"));
        }
        registered(nested(format, LOCAL, 1, LINE));
    }
}

#[test]
fn a_glyph_at_the_budget_is_accepted_and_one_past_it_is_refused() {
    for format in FORMATS {
        let font = |steps: usize| {
            let end = usize::from(format != Format::Cff2);
            let lines = (steps - 2 - end) / 2;
            let mut glyph = [139, 22].to_vec();
            glyph.extend(LINE.repeat(lines));
            if (steps - 2 - end) % 2 == 1 {
                glyph.extend([1]);
            }
            Charstrings {
                glyphs: vec![ending(format, &[]), ending(format, &glyph)],
                ..Charstrings::default()
            }
            .font(format)
        };
        let budget = usize::try_from(MAX_GLYPH_STEPS).expect("fits");
        check_font(&font(budget), 0).expect("at the budget");
        assert!(refusal(&font(budget + 1)).contains("65536 steps"));
    }
}

/// `endchar` with four operands draws two more glyphs by their standard characters.
#[test]
fn a_glyph_nested_through_accents_is_refused() {
    let font = |calls: usize| {
        let accented = |character: u8| [&[139, 139], number(character.into()).as_slice()].concat();
        // Characters "A" to "L" are glyphs 34 to 45 of the predefined charset.
        let level = |level: u8| [subroutine(usize::from(level)), GLOBAL].repeat(calls);
        let mut glyphs = vec![vec![END]; 46];
        glyphs[1] = [level(8), vec![END]].concat();
        glyphs[34] = [[239, 22].as_slice(), &LINE.repeat(100), &[END]].concat();
        let global = (0..9)
            .map(|at: u8| {
                let accents = [accented(b'A'), number(b'A'.into()), vec![END]].concat();
                if at == 0 {
                    accents
                } else {
                    [level(at - 1), vec![RETURN]].concat()
                }
            })
            .collect();
        Charstrings {
            glyphs,
            global,
            local: Vec::new(),
        }
        .font(Format::Cff)
    };
    assert!(refusal(&font(8)).contains("65536 steps"));
    let one = font(1);
    check_font(&one, 0).expect("one accent");
    let face = Face::parse(&one, 0).expect("parses");
    assert!(callbacks(&face, 1) > 200, "both glyphs are drawn");
}

#[test]
fn a_font_the_parser_would_panic_on_or_that_varies_its_calls_is_refused() {
    let font = |glyph: &[u8]| {
        Charstrings {
            glyphs: vec![Vec::new(), glyph.to_vec()],
            global: vec![LINE.to_vec()],
            local: Vec::new(),
        }
        .font(Format::Cff2)
    };
    let empty = font(&[16]);
    assert!(refusal(&empty).contains("without operands"));
    let drawn = std::panic::catch_unwind(|| {
        callbacks(&Face::parse(&empty, 0).expect("parses"), 1);
    });
    assert!(drawn.is_err(), "the parser no longer panics");
    let varying = font(&[139, 22, 32, 140, 140, 16, GLOBAL]);
    assert!(refusal(&varying).contains("varies with the font's axes"));
    check_font(&font(&[139, 22, 32, GLOBAL]), 0).expect("a fixed call");
}

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % end as u64).expect("fits")
    }

    fn code(&mut self, format: Format) -> Vec<u8> {
        const DRAWN: [(u8, usize); 14] = [
            (21, 2),
            (22, 1),
            (4, 1),
            (5, 4),
            (6, 3),
            (7, 2),
            (8, 6),
            (24, 8),
            (25, 8),
            (26, 5),
            (27, 4),
            (30, 5),
            (31, 8),
            (1, 2),
        ];
        let mut code = vec![139, 22];
        for _ in 0..self.below(12) {
            match self.below(12) {
                0 => code.push(u8::try_from(self.below(256)).expect("a byte")),
                1 => code.extend([139, 139, 19, 0]),
                2 => code.extend([[139; 7].as_slice(), &[12, 34]].concat()),
                3 | 4 => code.extend([subroutine(self.below(4)), LOCAL]),
                5 | 6 => code.extend([subroutine(self.below(4)), GLOBAL]),
                7 if format == Format::Cff2 => code.extend([141, 142, 140, 16, 6]),
                _ => {
                    let (operator, operands) = DRAWN[self.below(DRAWN.len())];
                    for _ in 0..operands {
                        let value = i16::try_from(self.below(200)).expect("fits") - 100;
                        code.extend(number(value));
                    }
                    code.push(operator);
                }
            }
        }
        code
    }
}

#[test]
fn a_counted_glyph_never_draws_more_than_its_steps() {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let mut drawn = 0;
    for round in 0..1_000 {
        let format = FORMATS[round % 3];
        let codes = |random: &mut Random| {
            (0..4)
                .map(|_| returning(format, &random.code(format)))
                .collect::<Vec<_>>()
        };
        let charstrings = Charstrings {
            global: codes(&mut random),
            local: codes(&mut random),
            glyphs: vec![
                ending(format, &[]),
                ending(format, &random.code(format)),
                ending(format, &random.code(format)),
            ],
        };
        let font = charstrings.font(format);
        if check_font(&font, 0).is_err() {
            continue;
        }
        let table = charstrings.table(format);
        let version = if format == Format::Cff2 {
            Version::Two
        } else {
            Version::One
        };
        let face = Face::parse(&font, 0).expect("parses");
        for glyph in 0..3 {
            let steps = glyph_steps(&table, version, glyph).expect("counts");
            let callbacks = callbacks(&face, glyph);
            assert!(callbacks <= steps, "round {round}: {callbacks} > {steps}");
            drawn += u32::from(callbacks > 2);
        }
    }
    assert!(drawn > 300, "only {drawn} glyphs drew");
}

#[test]
fn a_composite_of_dense_glyphs_is_refused() {
    let dense = contour(&vec![(0, 0); 2_000]);
    let font = |uses: usize| {
        glyf_font(
            &[Vec::new(), composite(&vec![2; uses]), dense.clone()],
            800,
            Vec::new(),
        )
    };
    check_font(&font(65), 0).expect("130,066 points");
    assert!(refusal(&font(66)).contains("131072 points"));
}

#[test]
fn a_composite_chain_over_an_empty_glyph_is_refused() {
    let levels = 30;
    let mut glyphs = vec![Vec::new()];
    glyphs.extend((0..levels).map(|level| composite(&[level + 2; 2])));
    glyphs.push(Vec::new());
    assert!(refusal(&glyf_font(&glyphs, 800, Vec::new())).contains("131072 points"));
}

#[test]
fn components_in_the_place_of_matched_points_are_counted() {
    let chain = |levels: u16| {
        let mut glyphs = vec![Vec::new()];
        glyphs.extend((0..levels).map(|level| {
            let (more_with_word_points, last_with_offsets) = (0x0021, 0x0002);
            let mut glyph = words(&[u16::MAX, 0, 0, 1000, 1000]);
            glyph.extend(words(&[more_with_word_points, level + 2]));
            glyph.extend(words(&[last_with_offsets, level + 2, 0]));
            glyph
        }));
        glyphs.push(contour(&[(0, 0), (10, 0), (10, 10)]));
        glyf_font(&glyphs, 800, Vec::new())
    };
    let font = chain(3);
    let face = Face::parse(&font, 0).expect("parses");
    assert_eq!(callbacks(&face, 1), 8 * callbacks(&face, 4));
    check_font(&font, 0).expect("8 simple glyphs");
    assert!(refusal(&chain(30)).contains("1024 simple glyphs"));
}

#[test]
fn a_collection_counts_a_shared_table_once() {
    let glyph = [[139, 22].as_slice(), &LINE.repeat(32_000), &[END]].concat();
    let face = Charstrings {
        glyphs: vec![glyph; 1_500],
        ..Charstrings::default()
    }
    .font(Format::Cff);
    let header = 12 + 4 * 2_u32;
    let mut shifted = face.clone();
    let tables = usize::from(u16::from_be_bytes([face[4], face[5]]));
    for record in 0..tables {
        let at = 12 + 16 * record + 8;
        let offset = u32::from_be_bytes(face[at..at + 4].try_into().expect("four bytes"));
        shifted[at..at + 4].copy_from_slice(&(offset + header).to_be_bytes());
    }
    let collection: Arc<[u8]> = [
        b"ttcf\0\x01\0\0\0\0\0\x02".to_vec(),
        header.to_be_bytes().repeat(2),
        shifted,
    ]
    .concat()
    .into();
    crate::charstring::GLYPHS_COUNTED.set(0);
    let faces = check_font_file("Pair", &collection).expect("both faces");
    assert_eq!(faces.len(), 2);
    assert_eq!(crate::charstring::GLYPHS_COUNTED.get(), 1_500);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn a_large_table_that_passed_is_not_counted_again() {
    let glyph = [[139, 22].as_slice(), &LINE.repeat(1_000), &[END]].concat();
    let count = |glyphs: usize| {
        let font = Charstrings {
            glyphs: vec![glyph.clone(); glyphs],
            ..Charstrings::default()
        }
        .font(Format::Cff);
        crate::charstring::GLYPHS_COUNTED.set(0);
        check_font(&font, 0).expect("passes");
        crate::charstring::GLYPHS_COUNTED.get()
    };
    assert_eq!(
        (count(1_000), count(1_000), count(1_001)),
        (1_000, 0, 1_001)
    );
    assert_eq!((count(10), count(10)), (10, 10));
}

#[test]
fn a_cff2_font_of_many_dictionaries_is_refused_before_it_is_opened() {
    let table = Charstrings {
        glyphs: vec![Vec::new()],
        ..Charstrings::default()
    }
    .table(Format::Cff2);
    assert!(crate::charstring::check_dicts(&table).is_ok());
    let mut many = vec![2, 0, 5, 0, 7, 29];
    many.extend(long(12));
    many.extend([12, 36]);
    many[4] = 7;
    many.extend(long(300));
    many.push(1);
    many.extend([1; 301]);
    let refused = crate::charstring::check_dicts(&many).expect_err("300 dictionaries");
    assert!(refused.contains("256 font dictionaries"), "{refused}");
}

#[test]
fn a_table_directory_out_of_order_hides_no_glyph_from_the_checks() {
    let hostile = |name: &str| std::fs::read(format!("../../tests/fonts/{name}")).expect("reads");
    for (name, reason) in [
        ("Alpha2HostileComposite.ttf", "composite glyph"),
        ("Alpha2HostilePaint.ttf", "painting"),
        ("Alpha2HostileCharstring.otf", "65536 steps"),
    ] {
        let sorted = hostile(name);
        let tables = usize::from(u16::from_be_bytes([sorted[4], sorted[5]]));
        let directory = 12..12 + 16 * tables;
        for first in 0..tables {
            let mut font = sorted.clone();
            font[directory.clone()].rotate_left(16 * first);
            assert!(refusal(&font).contains(reason), "{name} from table {first}");
        }
    }
}

#[test]
fn of_two_tables_with_one_tag_the_parsers_is_checked() {
    let doubling = |levels: u16| {
        let mut glyphs = vec![Vec::new()];
        glyphs.extend((0..levels).map(|level| composite(&[level + 2; 2])));
        glyphs.push(Vec::new());
        glyphs
    };
    let deep = doubling(30).concat();
    let mut font = glyf_font(&doubling(30), 800, vec![(*b"glyg", vec![0; deep.len()])]);
    let record = |font: &[u8], tag: &[u8]| {
        (12..)
            .step_by(16)
            .find(|&at| &font[at..at + 4] == tag)
            .expect("a table")
    };
    let (real, other) = (record(&font, b"glyf"), record(&font, b"glyg"));
    font[other..other + 4].copy_from_slice(b"glyf");
    check_font(&font, 0).expect("the last one holds no composite");
    let (first, last) = font.split_at_mut(other);
    first[real..real + 16].swap_with_slice(&mut last[..16]);
    assert!(refusal(&font).contains("131072 points"));
}

/// Set `ALPHA2_FONT_DIRS` to folders separated by `:` to check others than the system's.
#[test]
#[ignore = "reads every installed font"]
fn every_installed_font_passes_the_registration_checks() {
    let folders = std::env::var("ALPHA2_FONT_DIRS").unwrap_or_else(|_| {
        if cfg!(target_os = "windows") {
            r"C:\Windows\Fonts".into()
        } else if cfg!(target_os = "macos") {
            "/System/Library/Fonts:/Library/Fonts".into()
        } else {
            "/usr/share/fonts".into()
        }
    });
    let mut open = std::env::split_paths(&folders).collect::<Vec<_>>();
    let mut slowest = (std::time::Duration::ZERO, String::new());
    let (mut passed, mut refused) = (0, Vec::new());
    while let Some(path) = open.pop() {
        if path.is_dir() {
            open.extend(
                std::fs::read_dir(&path)
                    .expect("a folder")
                    .map(|entry| entry.expect("an entry").path()),
            );
            continue;
        }
        let kind = path
            .extension()
            .map(|kind| kind.to_string_lossy().to_lowercase());
        if !matches!(kind.as_deref(), Some("ttf" | "otf" | "ttc" | "otc")) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let bytes: Arc<[u8]> = bytes.into();
        let started = std::time::Instant::now();
        match check_font_file("Installed", &bytes) {
            Ok(_) => passed += 1,
            Err((face, error)) => refused.push(format!("{} {face}: {error}", path.display())),
        }
        slowest = slowest.max((started.elapsed(), path.display().to_string()));
    }
    println!("{passed} passed, slowest {slowest:?}");
    assert!(refused.is_empty(), "{refused:#?}");
    assert!(passed > 0, "no fonts in {folders}");
}
