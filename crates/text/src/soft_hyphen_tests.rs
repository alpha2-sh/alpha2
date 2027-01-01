use super::*;
use rustybuzz::ttf_parser;

const DONAU: &str = "Donau\u{ad}dampf\u{ad}schiff\u{ad}fahrt und Gesellschaft";

fn font(name: &str) -> TextFont {
    TextFont {
        family: name.into(),
        bytes: std::fs::read(format!("../../tests/fonts/{name}.ttf"))
            .expect("a fixture font")
            .into(),
        face_index: 0,
    }
}

fn fixture() -> TextRasterizer {
    TextRasterizer::new(vec![font("Alpha2Fixture")]).expect("a font")
}

fn request(text: &str, max_width: f32) -> TextRasterRequest {
    TextRasterRequest {
        text: text.into(),
        font_size: 24.0,
        max_width,
        line_height: 1.2,
        align: TextAlign::Start,
        fill: TextFill::Solid([255; 4]),
        emoji_policy: EmojiPolicy::Color,
        content_version: 1,
        strokes: Vec::new(),
        background: None,
        stroke_reach: 0.0,
        separate_characters: false,
        picture_pixels: 0,
        split_background: false,
        font_family: None,
        letter_spacing: 0.0,
        font_weight: 400,
        synthesize_bold: false,
        embolden: 0.0,
        clamp: None,
        spans: Vec::new(),
        advance_headroom: 1.0,
        animator_grouping: ClusterGrouping::Character,
        animator_pivot: [0.5, 0.5],
        highlight: None,
    }
}

fn width(rasterizer: &TextRasterizer, text: &str) -> f32 {
    rasterizer
        .layout(&request(text, 0.0))
        .expect("lays out")
        .lines[0]
        .width
}

fn shown(layout: &TextLayout, text: &str) -> Vec<String> {
    layout
        .lines
        .iter()
        .map(|line| {
            layout.clusters[line.clusters.clone()]
                .iter()
                .map(|cluster| {
                    let text = &text[cluster.bytes.clone()];
                    match text {
                        "\u{ad}" if cluster.advance > 0.0 => "-",
                        "\u{ad}" => "",
                        text => text,
                    }
                })
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

fn lines(rasterizer: &TextRasterizer, text: &str, max_width: f32) -> Vec<String> {
    shown(
        &rasterizer
            .layout(&request(text, max_width))
            .expect("lays out"),
        text,
    )
}

#[test]
fn a_line_that_ends_at_a_soft_hyphen_ends_with_a_hyphen() {
    let rasterizer = fixture();
    let of = |text: &str| width(&rasterizer, text) + 0.01;
    assert_eq!(
        lines(&rasterizer, DONAU, of("schifffahrt")),
        ["Donau-", "dampf-", "schifffahrt", "und", "Gesellsch", "aft"]
    );
    assert_eq!(
        lines(&rasterizer, DONAU, of("Donaudampf\u{2010}")),
        ["Donaudampf-", "schifffahrt", "und", "Gesellschaft"]
    );
    assert_eq!(
        lines(&rasterizer, DONAU, of("Donaudampf")),
        ["Donau-", "dampfschiff-", "fahrt und", "Gesellschaft"],
        "the hyphen of the second soft hyphen does not fit"
    );
}

#[test]
fn no_width_cuts_a_word_without_its_hyphen_or_overflows_with_it() {
    let rasterizer = fixture();
    let widest_piece = width(&rasterizer, "Gesellschaft").max(width(&rasterizer, "schiff\u{2010}"));
    let shaped = rasterizer.shape(&request(DONAU, 0.0)).expect("shapes");
    let mut max_width = widest_piece + 0.01;
    while max_width < width(&rasterizer, DONAU) + 20.0 {
        let layout = rasterizer
            .layout(&request(DONAU, max_width))
            .expect("lays out");
        let shown = shown(&layout, DONAU);
        for line in &layout.lines {
            assert!(line.width <= max_width, "{shown:?} at {max_width}");
        }
        assert_eq!(
            shown.join(" ").replace("- ", ""),
            "Donaudampfschifffahrt und Gesellschaft",
            "at {max_width}"
        );
        let widest = layout
            .lines
            .iter()
            .fold(0.0_f32, |widest, line| widest.max(line.width));
        let within = shaped.lines_within(max_width, None).lines;
        assert_eq!(within.line_count as usize, layout.lines.len());
        assert!((within.widest - widest).abs() < 1e-3, "at {max_width}");
        max_width += 3.0;
    }
}

#[test]
fn a_soft_hyphen_no_line_ends_at_draws_nothing() {
    let rasterizer = fixture();
    for text in ["Donau\u{ad}dampf", "Donau\u{ad}", "\u{ad}Donau"] {
        let plain = text.replace('\u{ad}', "");
        assert_eq!(lines(&rasterizer, text, 0.0), std::slice::from_ref(&plain));
        assert!((width(&rasterizer, text) - width(&rasterizer, &plain)).abs() < 1e-3);
    }
    let narrow = width(&rasterizer, "well-") + 0.01;
    assert_eq!(
        lines(&rasterizer, "well-known", narrow)[0],
        "well-",
        "a written hyphen stays one"
    );
    let min = rasterizer
        .shape(&request("Donau\u{ad}i", 0.0))
        .expect("shapes")
        .min_content_width();
    assert!((min - width(&rasterizer, "Donau\u{2010}")).abs() < 1e-3);
}

#[test]
fn a_word_cut_where_its_hyphen_does_not_fit_shows_no_hyphen() {
    let rasterizer = fixture();
    let max_width = width(&rasterizer, "Donau") + 0.01;
    for text in ["Donau\u{ad}dampf", "Donau\u{ad}Donau"] {
        let found = lines(&rasterizer, text, max_width);
        assert_eq!(found.concat().replace('-', ""), text.replace('\u{ad}', ""));
        assert_eq!(found[0], "Donau", "{found:?}");
        assert!(
            found.iter().all(|line| !line.is_empty() && line != "-"),
            "{found:?}"
        );
    }
}

#[test]
fn letter_spacing_stands_once_around_a_soft_hyphen() {
    let rasterizer = fixture();
    let spaced = |text: &str, max_width: f32| TextRasterRequest {
        letter_spacing: 6.0,
        ..request(text, max_width)
    };
    let of = |text: &str| {
        rasterizer
            .layout(&spaced(text, 0.0))
            .expect("lays out")
            .lines[0]
            .width
    };
    assert!((of("ab\u{ad}cd") - of("abcd")).abs() < 1e-3);
    let broken = rasterizer
        .layout(&spaced("ab\u{ad}cd", of("ab\u{2010}") + 0.01))
        .expect("lays out");
    assert_eq!(shown(&broken, "ab\u{ad}cd"), ["ab-", "cd"]);
    assert!((broken.lines[0].width - of("ab\u{2010}")).abs() < 1e-3);
}

#[test]
fn a_soft_hyphen_keeps_a_ligature_from_joining_over_it() {
    let rasterizer = fixture();
    let clusters = |text: &str| {
        rasterizer
            .layout(&request(text, 0.0))
            .expect("lays out")
            .clusters
            .len()
    };
    assert_eq!(clusters("fi"), 1);
    assert_eq!(clusters("f\u{ad}i"), 3);
    let narrow = width(&rasterizer, "Auf\u{2010}") + 0.01;
    assert_eq!(
        lines(&rasterizer, "Auf\u{ad}fahrt", narrow)[0],
        "Auf-",
        "the break lies inside what would be a ligature"
    );
}

#[test]
fn the_hyphen_of_right_to_left_text_lies_at_its_left() {
    let rasterizer = fixture();
    let arabic = "\u{628}\u{628}\u{ad}\u{628}\u{628}";
    let max_width = width(&rasterizer, "\u{628}\u{628}\u{2010}") + 0.01;
    let layout = rasterizer
        .layout(&request(arabic, max_width))
        .expect("lays out");
    assert_eq!(layout.lines.len(), 2);
    let [first, second, hyphen] = &layout.clusters[..3] else {
        panic!("three clusters on the first line");
    };
    assert!(hyphen.advance > 0.0);
    assert!(hyphen.x < second.x && second.x < first.x);

    let mixed = "\u{5e9}\u{5dc} ab\u{ad}cd";
    let max_width = width(&rasterizer, "\u{5e9}\u{5dc} ab\u{2010}") + 0.01;
    let layout = rasterizer
        .layout(&request(mixed, max_width))
        .expect("lays out");
    let at = |byte: usize| {
        layout
            .clusters
            .iter()
            .find(|cluster| cluster.bytes.start == byte)
            .expect("a cluster")
    };
    assert_eq!(layout.lines.len(), 2);
    let (b, hyphen, hebrew) = (at(6), at(7), at(0));
    assert!(hyphen.advance > 0.0);
    assert!(b.x < hyphen.x && hyphen.x < hebrew.x);
}

fn font_with_only(characters: &str) -> TextFont {
    let source = font("Alpha2Fixture");
    let face = ttf_parser::Face::parse(&source.bytes, 0).expect("a font");
    let mut groups = characters.chars().collect::<Vec<_>>();
    groups.sort_unstable();
    let length = u32::try_from(16 + 12 * groups.len()).expect("small");
    let mut table = Vec::new();
    for value in [0_u16, 1, 3, 10, 0, 12, 12, 0] {
        table.extend(value.to_be_bytes());
    }
    let count = u32::try_from(groups.len()).expect("small");
    for value in [length, 0, count] {
        table.extend(value.to_be_bytes());
    }
    for character in groups {
        let glyph = face.glyph_index(character).expect("a glyph").0;
        for value in [u32::from(character), u32::from(character), glyph.into()] {
            table.extend(value.to_be_bytes());
        }
    }
    let mut bytes = source.bytes.to_vec();
    let record = (12..)
        .step_by(16)
        .take(usize::from(u16::from_be_bytes([bytes[4], bytes[5]])))
        .find(|&at| &bytes[at..at + 4] == b"cmap")
        .expect("a cmap");
    let at = u32::try_from(bytes.len()).expect("small");
    bytes[record + 8..record + 12].copy_from_slice(&at.to_be_bytes());
    bytes[record + 12..record + 16]
        .copy_from_slice(&u32::try_from(table.len()).expect("small").to_be_bytes());
    bytes.extend(table);
    TextFont {
        bytes: bytes.into(),
        ..source
    }
}

#[test]
fn a_font_without_the_hyphen_character_draws_its_hyphen_minus_or_nothing() {
    let text = "ab\u{ad}ab";
    let hyphen = |fonts: Vec<TextFont>| {
        let rasterizer = TextRasterizer::new(fonts).expect("fonts");
        let max_width = width(&rasterizer, "aba") + 0.01;
        let layout = rasterizer
            .layout(&request(text, max_width))
            .expect("lays out");
        assert_eq!(layout.lines.len(), 2);
        layout.lines[0].width - width(&rasterizer, "ab")
    };
    let fixture = fixture();
    let (long, short) = (width(&fixture, "\u{2010}"), width(&fixture, "-"));
    assert!((hyphen(vec![font_with_only("ab\u{2010}-")]) - long).abs() < 1e-3);
    assert!((hyphen(vec![font_with_only("ab-")]) - short).abs() < 1e-3);
    assert!(hyphen(vec![font_with_only("ab")]).abs() < 1e-3);
    assert!(
        (hyphen(vec![font_with_only("ab"), font("Alpha2Fixture")]) - long).abs() < 1e-3,
        "another font's hyphen stands in"
    );
}

#[test]
fn a_line_cut_by_a_clamp_shows_its_ellipsis_and_no_hyphen() {
    let rasterizer = fixture();
    let max_width = width(&rasterizer, "Donau\u{2026}") + 0.01;
    let layout = rasterizer
        .layout(&TextRasterRequest {
            clamp: Some(TextClamp {
                max_lines: Some(1),
                max_height: 0.0,
                ellipsis: Some("\u{2026}".into()),
            }),
            ..request("Donau\u{ad}dampf", max_width)
        })
        .expect("lays out");
    assert!(layout.clusters.last().expect("clusters").ellipsis);
    assert!(
        layout
            .clusters
            .iter()
            .all(|cluster| cluster.bytes != (5..7) || cluster.advance == 0.0)
    );
}
