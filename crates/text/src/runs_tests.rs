#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "pixel indices from layout positions"
)]

use super::*;

fn font(path: &str) -> TextFont {
    TextFont {
        family: path.into(),
        bytes: std::fs::read(format!("../../tests/fonts/{path}"))
            .expect("checked-in fixture font")
            .into(),
        face_index: 0,
    }
}

fn rasterizer(paths: &[&str]) -> TextRasterizer {
    TextRasterizer::new(paths.iter().map(|path| font(path)).collect()).expect("fixture fonts")
}

const STYLES: &str = "Alpha2 Fixture Styles";

fn styles() -> TextRasterizer {
    rasterizer(&[
        "Alpha2FixtureStyles.ttf",
        "Alpha2FixtureStylesBold.ttf",
        "Alpha2FixtureStylesItalic.ttf",
        "Alpha2FixtureHangul.ttf",
        "Alpha2Fixture.ttf",
    ])
}

fn request(text: &str, size: f32) -> TextRasterRequest {
    TextRasterRequest {
        text: text.into(),
        font_size: size,
        max_width: 0.0,
        line_height: 1.2,
        align: TextAlign::Start,
        fill: TextFill::Solid([255, 255, 255, 255]),
        emoji_policy: EmojiPolicy::Color,
        content_version: 1,
        strokes: Vec::new(),
        stroke_reach: 0.0,
        separate_characters: false,
        picture_pixels: 0,
        split_background: false,
        background: None,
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

/// A span of `bytes` with `request`'s own values.
fn span(request: &TextRasterRequest, bytes: Range<usize>) -> TextSpan {
    TextSpan {
        bytes,
        font_family: request.font_family.clone(),
        font_weight: request.font_weight,
        synthesize_bold: false,
        font_style: FontStyle::Normal,
        font_size: request.font_size,
        letter_spacing: request.letter_spacing,
        fill: request.fill.clone(),
        strokes: request.strokes.clone(),
        background_color: None,
        background: None,
        caster: 0,
        underline: false,
        line_through: false,
    }
}

fn sized(request: &TextRasterRequest, bytes: Range<usize>, size: f32) -> TextSpan {
    TextSpan {
        font_size: size,
        ..span(request, bytes)
    }
}

fn with(request: &TextRasterRequest, spans: Vec<TextSpan>) -> TextRasterRequest {
    TextRasterRequest {
        spans,
        content_version: request.content_version + 1,
        ..request.clone()
    }
}

#[test]
fn spans_with_the_base_values_draw_the_plain_bytes() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf", "Alpha2FixtureHangul.ttf"]);
    let plain = TextRasterRequest {
        max_width: 120.0,
        background: Some(TextBackground::padded([0, 0, 0, 128], 4.0)),
        strokes: vec![TextStroke {
            color: [0, 0, 0, 255],
            width: 2.0,
        }],
        ..request("Alpha2 draws 안녕 text", 24.0)
    };
    let spanned = with(&plain, vec![span(&plain, 0..6), span(&plain, 13..19)]);
    let expected = rasterizer.rasterize(&plain).expect("plain");
    let drawn = rasterizer.rasterize(&spanned).expect("spanned");
    assert_eq!(
        drawn.descriptor,
        TextTexture {
            texture: HostTexture {
                content_version: spanned.content_version,
                ..expected.descriptor.texture.clone()
            },
            ..expected.descriptor.clone()
        }
    );
    assert_eq!(drawn.pixels.rgba8, expected.pixels.rgba8);
    assert_eq!(
        rasterizer.measure(&spanned).expect("measures"),
        rasterizer.measure(&plain).expect("measures")
    );
}

#[test]
fn a_larger_run_rewraps_the_line() {
    let rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let plain = TextRasterRequest {
        max_width: 300.0,
        ..request("one two three", 20.0)
    };
    let fits = rasterizer.measure(&plain).expect("measures");
    assert_eq!(fits.line_count, 1);
    let larger = with(&plain, vec![sized(&plain, 4..7, 150.0)]);
    let layout = rasterizer.layout(&larger).expect("lays out");
    assert_eq!(
        layout.lines.len(),
        3,
        "the large word takes a line of its own"
    );
    assert_eq!(layout.clusters[4].line, 1);
    assert_eq!(rasterizer.measure(&larger).expect("measures").line_count, 3);
    let shaped = rasterizer.shape(&larger).expect("shapes");
    assert_eq!(shaped.lines_at(300.0).line_count, 3);
    assert!(
        shaped.max_content_width()
            > rasterizer
                .shape(&plain)
                .expect("shapes")
                .max_content_width()
    );
}

#[test]
fn a_line_takes_the_inline_box_of_its_largest_run() {
    let rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let base = TextRasterRequest {
        line_height: 1.5,
        ..request("small\nBIG small", 20.0)
    };
    let mixed = with(&base, vec![sized(&base, 6..9, 40.0)]);
    let measured = rasterizer.measure(&mixed).expect("measures");
    let (strut, large) = (20.0_f32, 40.0_f32);
    let first = half_leading(strut, 1.5) + 0.8 * strut;
    let second_top = strut * 1.5;
    let second = second_top + half_leading(large, 1.5) + 0.8 * large;
    assert_eq!(measured.first_baseline, first);
    assert_eq!(measured.last_baseline, second);
    let layout = rasterizer.layout(&mixed).expect("lays out");
    assert_eq!(layout.lines[1].baseline, second);
    assert!(
        layout
            .clusters
            .iter()
            .all(|cluster| cluster.line != 1 || cluster.baseline.to_bits() == second.to_bits()),
        "every cluster of a line shares its baseline"
    );
    let height = strut * 1.5 + (large * 1.5).max(large);
    assert_eq!(f64::from(measured.box_height), f64::from(height.ceil()));
    let shaped = rasterizer.shape(&mixed).expect("shapes").lines_at(0.0);
    assert_eq!(
        (shaped.first_baseline, shaped.last_baseline),
        (first, second)
    );
    assert_eq!(shaped.height, height);
}

#[test]
fn a_line_of_smaller_runs_keeps_the_strut() {
    let rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let plain = request("tiny words\nhere", 30.0);
    let smaller = with(&plain, vec![sized(&plain, 0..10, 10.0)]);
    let (small, base) = (
        rasterizer.measure(&smaller).expect("measures"),
        rasterizer.measure(&plain).expect("measures"),
    );
    assert_eq!(
        (small.first_baseline, small.last_baseline, small.box_height),
        (base.first_baseline, base.last_baseline, base.box_height)
    );
    let layout = rasterizer.layout(&smaller).expect("lays out");
    assert_eq!(layout.clusters[0].font_size, 10.0);
    assert_eq!(layout.lines[0].baseline, base.first_baseline);
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn one_size_lines_keep_the_nominal_formula() {
    for (size, line_height) in [(20.0_f32, 1.2_f32), (37.5, 0.8), (13.0, 2.75)] {
        let boxes = LineBoxes::of(&[size; 4], size, line_height);
        let advance = size * line_height;
        for (index, top) in boxes.tops.iter().enumerate() {
            assert_eq!(
                *top,
                index as f32 * advance + half_leading(size, line_height)
            );
            assert_eq!(boxes.ascents[index], size * 0.8);
        }
        assert_eq!(boxes.height, 3.0 * advance + advance.max(size));
        assert_eq!(
            mixed_line_limit(&[size; 9], line_height, None, boxes.height),
            line_limit(size, line_height, None, boxes.height).map(|limit| limit.min(9))
        );
    }
}

#[test]
fn a_color_only_span_keeps_a_ligature() {
    let rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let plain = request("fit", 40.0);
    assert_eq!(
        rasterizer.layout(&plain).expect("lays out").clusters.len(),
        2
    );
    let colored = with(
        &plain,
        vec![TextSpan {
            fill: TextFill::Solid([255, 0, 0, 255]),
            ..span(&plain, 1..2)
        }],
    );
    let layout = rasterizer.layout(&colored).expect("lays out");
    assert_eq!(layout.clusters.len(), 2, "fi stays one ligature cluster");
    assert_eq!(layout.clusters[0].bytes, 0..2);
    let resized = with(&plain, vec![sized(&plain, 1..2, 44.0)]);
    assert_eq!(
        rasterizer
            .layout(&resized)
            .expect("lays out")
            .clusters
            .len(),
        3,
        "a size change shapes the i apart"
    );
}

fn glyphs(rasterizer: &TextRasterizer, request: &TextRasterRequest) -> Vec<(u16, bool, f32)> {
    let (faces, shaping) = rasterizer.prepare(request).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, request).expect("lays out");
    layout
        .lines
        .iter()
        .flat_map(|line| line.glyphs.iter())
        .map(|glyph| (glyph.glyph_index, glyph.shear, glyph.size))
        .collect()
}

#[test]
fn arabic_joins_across_a_size_change() {
    let rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let plain = request("بيت", 30.0);
    let resized = with(&plain, vec![sized(&plain, 2..6, 36.0)]);
    let ids =
        |glyphs: Vec<(u16, bool, f32)>| glyphs.into_iter().map(|(id, ..)| id).collect::<Vec<_>>();
    let (joined, split) = (
        ids(glyphs(&rasterizer, &plain)),
        ids(glyphs(&rasterizer, &resized)),
    );
    assert_eq!(joined.len(), 3);
    assert_eq!(
        split, joined,
        "each letter keeps the contextual form it has unsplit"
    );
    let isolated = ids(glyphs(&rasterizer, &request("ي", 30.0)));
    assert!(
        !joined.contains(&isolated[0]),
        "the medial yeh is not its isolated form"
    );
}

#[test]
fn italic_narrows_by_style_before_weight() {
    let rasterizer = styles();
    let family = Some(STYLES);
    assert_eq!(rasterizer.font_order(family, FontStyle::Italic, 700)[0], 2);
    assert_eq!(rasterizer.font_order(family, FontStyle::Oblique, 700)[0], 2);
    assert_eq!(
        rasterizer.font_order(family, FontStyle::Normal, 700)[..3],
        [1, 0, 2]
    );
    assert_eq!(
        rasterizer.font_order(family, FontStyle::Normal, 400)[..3],
        [0, 1, 2]
    );
    assert_eq!(
        rasterizer.font_order(family, FontStyle::Italic, 400)[..3],
        [2, 0, 1]
    );
    let base = TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request("HI", 40.0)
    };
    let italic = with(
        &base,
        vec![TextSpan {
            font_style: FontStyle::Italic,
            font_weight: 700,
            ..span(&base, 0..2)
        }],
    );
    let layout = rasterizer.layout(&italic).expect("lays out");
    assert_eq!(
        layout.clusters[0].advance,
        40.0 * 0.56,
        "the italic face's advance"
    );
    assert!(
        glyphs(&rasterizer, &italic)
            .iter()
            .all(|(_, shear, _)| !shear)
    );
}

#[test]
fn a_face_without_italic_is_sheared_and_keeps_its_advances() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let plain = request("Il", 60.0);
    let italic = with(
        &plain,
        vec![TextSpan {
            font_style: FontStyle::Italic,
            ..span(&plain, 0..2)
        }],
    );
    let (upright, leaning) = (
        rasterizer.layout(&plain).expect("lays out"),
        rasterizer.layout(&italic).expect("lays out"),
    );
    assert_eq!(
        upright, leaning,
        "advances, lines and positions are unchanged"
    );
    assert!(
        glyphs(&rasterizer, &italic)
            .iter()
            .all(|(_, shear, _)| *shear)
    );
    let (straight, sheared) = (
        rasterizer
            .measure(&plain)
            .expect("measures")
            .ink
            .expect("ink"),
        rasterizer
            .measure(&italic)
            .expect("measures")
            .ink
            .expect("ink"),
    );
    assert!(
        sheared[2] > straight[2] + 60.0 * 0.7 * 0.2,
        "the ink leans right at the top"
    );
    assert_eq!([sheared[1], sheared[3]], [straight[1], straight[3]]);
    let drawn = rasterizer.rasterize(&italic).expect("draws");
    assert_ne!(
        drawn.pixels.rgba8,
        rasterizer.rasterize(&plain).expect("draws").pixels.rgba8
    );
}

#[test]
fn a_hangul_fallback_glyph_leans_beside_a_real_italic() {
    let rasterizer = styles();
    let base = TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request("HI 안녕", 40.0)
    };
    let italic = with(
        &base,
        vec![TextSpan {
            font_style: FontStyle::Italic,
            ..span(&base, 0..base.text.len())
        }],
    );
    let (faces, shaping) = rasterizer.prepare(&italic).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, &italic).expect("lays out");
    let drawn = layout.lines[0]
        .glyphs
        .iter()
        .map(|glyph| (faces.of[glyph.font].0, glyph.shear))
        .collect::<Vec<_>>();
    assert_eq!(
        drawn[..2],
        [(2, false), (2, false)],
        "Latin draws the real italic"
    );
    assert_eq!(
        drawn[drawn.len() - 2..],
        [(3, true), (3, true)],
        "Hangul from a face without italics leans"
    );
}

#[test]
fn bitmap_glyphs_are_not_sheared() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf", "Alpha2FixtureEmojiBitmap.ttf"]);
    let plain = request("\u{2764}\u{fe0f}", 48.0);
    let italic = with(
        &plain,
        vec![TextSpan {
            font_style: FontStyle::Italic,
            ..span(&plain, 0..plain.text.len())
        }],
    );
    let upright = rasterizer.rasterize(&plain).expect("draws");
    let leaning = rasterizer.rasterize(&italic).expect("draws");
    assert!(upright.pixels.rgba8.iter().any(|byte| *byte > 0));
    assert_eq!(leaning.pixels.rgba8, upright.pixels.rgba8);
}

#[test]
fn span_ranges_off_character_boundaries_are_invalid() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let base = request("é and more", 20.0);
    for spans in [
        vec![span(&base, 0..1)],
        vec![span(&base, 0..5), span(&base, 4..8)],
        vec![span(&base, 6..8), span(&base, 0..2)],
        vec![span(&base, 3..3)],
        vec![span(&base, 8..40)],
        vec![sized(&base, 0..2, 0.0)],
        vec![TextSpan {
            letter_spacing: 30.0,
            ..span(&base, 0..2)
        }],
        vec![span(&base, 0..2); MAX_TEXT_SPANS + 1],
    ] {
        let spanned = with(&base, spans);
        assert_eq!(
            rasterizer.rasterize(&spanned),
            Err(TextRasterError::InvalidRequest)
        );
        assert_eq!(
            rasterizer.shape(&spanned).err(),
            Some(TextRasterError::InvalidRequest)
        );
    }
    rasterizer
        .rasterize(&with(&base, vec![span(&base, 0..2), span(&base, 2..6)]))
        .expect("adjacent spans on boundaries");
}

#[test]
fn a_span_draws_a_variable_face_at_its_own_weight() {
    let mut rasterizer = rasterizer(&["Alpha2FixtureVariable.ttf"]);
    let plain = request("I", 100.0);
    let heavy = with(
        &plain,
        vec![TextSpan {
            font_weight: 900,
            ..span(&plain, 0..1)
        }],
    );
    let ink = |result: &TextRasterResult| -> u64 {
        result
            .pixels
            .rgba8
            .chunks(4)
            .map(|pixel| u64::from(pixel[3]))
            .sum()
    };
    let regular = ink(&rasterizer.rasterize(&plain).expect("draws"));
    let bold = ink(&rasterizer.rasterize(&heavy).expect("draws"));
    assert!(
        bold > regular * 2,
        "a 260-unit stem against a 100-unit one: {bold} {regular}"
    );
    let (faces, shaping) = rasterizer.prepare(&heavy).expect("prepares");
    assert_eq!(faces.of[shaping.orders[1][0]], (0, 900, false));
}

fn decorated(request: &TextRasterRequest, bytes: Range<usize>) -> TextSpan {
    TextSpan {
        underline: true,
        line_through: true,
        ..span(request, bytes)
    }
}

fn styled_base(text: &str, size: f32) -> TextRasterRequest {
    TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request(text, size)
    }
}

#[test]
fn underline_and_line_through_take_the_primary_face_metrics() {
    let mut rasterizer = styles();
    let base = styled_base("HI", 100.0);
    let underlined = with(&base, vec![decorated(&base, 0..2)]);
    let (faces, shaping) = rasterizer.prepare(&underlined).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, &underlined).expect("lays out");
    let paint = layout.paint(&faces, &shaping, underlined.align);
    let baseline = layout.baseline(0);
    let rects = paint
        .decorations
        .iter()
        .map(|decoration| decoration.rect)
        .collect::<Vec<_>>();
    let width = 2.0 * 60.0;
    assert_eq!(
        rects,
        [
            [0.0, baseline + 12.0, width, baseline + 17.0],
            [0.0, baseline - 32.0, width, baseline - 27.0]
        ],
        "post underline -120/50 and OS/2 strikeout 320/50 at 100 px"
    );
    let ink = rasterizer
        .measure(&underlined)
        .expect("measures")
        .ink
        .expect("ink");
    assert_eq!(ink[3], baseline + 17.0, "the underline is the lowest ink");
    let drawn = rasterizer.rasterize(&underlined).expect("draws");
    let row = (drawn.descriptor.layout_y + baseline + 14.0) as usize;
    let at =
        |x: usize| drawn.pixels.rgba8[(row * drawn.descriptor.texture.width as usize + x) * 4 + 3];
    let left = drawn.descriptor.layout_x as usize;
    assert!(
        (left + 2..left + 118).all(|x| at(x) == 255),
        "a solid underline row"
    );
    let bold = with(
        &base,
        vec![TextSpan {
            font_weight: 700,
            ..decorated(&base, 0..2)
        }],
    );
    let (faces, shaping) = rasterizer.prepare(&bold).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, &bold).expect("lays out");
    let rect = layout.paint(&faces, &shaping, bold.align).decorations[0].rect;
    assert_eq!(
        (rect[1] - baseline, rect[3] - rect[1]),
        (13.0, 8.0),
        "the bold face's own values"
    );
}

fn with_underline(bytes: &[u8], position: i16, thickness: i16) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    let record = (0..count)
        .map(|index| 12 + 16 * index)
        .find(|&at| &bytes[at..at + 4] == b"post")
        .expect("a post table");
    let offset = u32::from_be_bytes(bytes[record + 8..record + 12].try_into().expect("offset"));
    let at = usize::try_from(offset).expect("small");
    out[at + 8..at + 10].copy_from_slice(&position.to_be_bytes());
    out[at + 10..at + 12].copy_from_slice(&thickness.to_be_bytes());
    out
}

#[test]
fn decoration_metrics_fall_back_when_out_of_range() {
    let bytes = std::fs::read("../../tests/fonts/Alpha2FixtureStyles.ttf").expect("fixture");
    let metrics =
        |bytes: &[u8]| paint::decoration_metrics(&ttf_parser::Face::parse(bytes, 0).expect("face"));
    let own = metrics(&bytes);
    assert_eq!((own[0].top, own[0].thickness), (120.0, 50.0));
    assert_eq!((own[1].top, own[1].thickness), (-320.0, 50.0));
    for (position, thickness) in [(-100, 0), (-100, -20), (-100, 251), (-1001, 50), (1200, 50)] {
        let patched = metrics(&with_underline(&bytes, position, thickness));
        assert_eq!(
            (patched[0].top, patched[0].thickness),
            (100.0, 50.0),
            "{position}/{thickness}: 0.1 em below, 0.05 em thick"
        );
        assert_eq!(patched[1], own[1], "the strikeout keeps its own values");
    }
    let edge = metrics(&with_underline(&bytes, -1000, 250));
    assert_eq!((edge[0].top, edge[0].thickness), (1000.0, 250.0));
}

#[test]
fn a_decoration_has_no_seam_between_still_clusters() {
    let mut rasterizer = styles();
    let base = styled_base("HHHHH", 37.0);
    let underlined = with(
        &base,
        vec![TextSpan {
            underline: true,
            ..span(&base, 0..5)
        }],
    );
    let (faces, shaping) = rasterizer.prepare(&underlined).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, &underlined).expect("lays out");
    assert_eq!(
        layout
            .paint(&faces, &shaping, underlined.align)
            .decorations
            .len(),
        1
    );
    let drawn = rasterizer.rasterize(&underlined).expect("draws");
    let texture = &drawn.descriptor;
    let row = (texture.layout_y + layout.baseline(0) + 37.0 * 0.145) as usize;
    let width = texture.texture.width as usize;
    let left = texture.layout_x as usize;
    let advance = 37.0 * 0.6 * 5.0;
    for x in left + 1..left + advance as usize - 1 {
        assert_eq!(
            drawn.pixels.rgba8[(row * width + x) * 4 + 3],
            255,
            "column {x}"
        );
    }
    let mut moving = rasterizer.layout(&underlined).expect("lays out");
    let states = vec![
        ClusterState {
            offset: [0.3, 0.0],
            ..ClusterState::IDENTITY
        };
        std::mem::take(&mut moving.clusters).len()
    ];
    let shifted = rasterizer
        .rasterize_animated(&with(&underlined, underlined.spans.clone()), &states)
        .expect("draws");
    let moved = &shifted.descriptor;
    let (row, width, left) = (
        (moved.layout_y + layout.baseline(0) + 37.0 * 0.145) as usize,
        moved.texture.width as usize,
        moved.layout_x as usize,
    );
    for x in left + 2..left + advance as usize - 1 {
        assert_eq!(
            shifted.pixels.rgba8[(row * width + x) * 4 + 3],
            255,
            "moved column {x}"
        );
    }
}

#[test]
fn a_run_background_covers_its_em_box_per_line() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let base = TextRasterRequest {
        max_width: 130.0,
        ..request("aa bbb ccc", 30.0)
    };
    let boxed = with(
        &base,
        vec![TextSpan {
            background_color: Some([0, 0, 255, 255]),
            ..span(&base, 3..10)
        }],
    );
    let (faces, shaping) = rasterizer.prepare(&boxed).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, &boxed).expect("lays out");
    assert_eq!(layout.lines.len(), 2);
    let paint = layout.paint(&faces, &shaping, boxed.align);
    assert_eq!(paint.boxes.len(), 2, "one box per line fragment");
    let info = rasterizer.layout(&boxed).expect("lays out");
    for (line, run) in paint.boxes.iter().enumerate() {
        let baseline = layout.baseline(line);
        assert_eq!((run.top, run.bottom), (baseline - 24.0, baseline + 6.0));
        let clusters = info
            .clusters
            .iter()
            .filter(|cluster| cluster.line == u32::try_from(line).expect("small"))
            .filter(|cluster| cluster.bytes.start >= 3 && cluster.advance > 0.0)
            .collect::<Vec<_>>();
        let last = clusters.last().expect("clusters");
        assert_eq!(
            (run.left, run.right),
            (clusters[0].x, last.x + last.advance)
        );
    }
    let drawn = rasterizer.rasterize(&boxed).expect("draws");
    let texture = &drawn.descriptor;
    let pixel = |x: f32, y: f32| {
        let at = ((texture.layout_y + y) as usize * texture.texture.width as usize
            + (texture.layout_x + x) as usize)
            * 4;
        drawn.pixels.rgba8[at..at + 4].to_vec()
    };
    let first = paint.boxes[0];
    assert_eq!(pixel(first.left + 2.0, first.top + 1.0), [0, 0, 255, 255]);
    assert_eq!(pixel(first.left + 2.0, first.top - 2.0), [0, 0, 0, 0]);
    assert_eq!(
        pixel(1.0, first.top + 1.0),
        [0, 0, 0, 0],
        "the unspanned word has none"
    );
}

#[test]
fn eight_strokes_stack_and_a_ninth_is_refused() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let band = |width: f32, shade: u8| TextStroke {
        color: [shade, shade, shade, 255],
        width,
    };
    let eight = TextRasterRequest {
        strokes: (0..8).map(|index| band(8.0, index * 30)).collect(),
        ..request("I", 40.0)
    };
    let drawn = rasterizer
        .rasterize(&eight)
        .expect("eight bands reaching 64 pixels");
    let plain = rasterizer
        .measure(&TextRasterRequest {
            strokes: Vec::new(),
            ..eight.clone()
        })
        .expect("measures")
        .ink
        .expect("ink");
    let outlined = rasterizer
        .measure(&eight)
        .expect("measures")
        .ink
        .expect("ink");
    assert_eq!(
        outlined[2] - plain[2],
        65.0,
        "the outermost band reaches 64 pixels and a rim"
    );
    assert!(drawn.descriptor.layout_x >= 64.0);
    let nine = TextRasterRequest {
        strokes: vec![band(1.0, 0); 9],
        content_version: 2,
        ..eight.clone()
    };
    assert_eq!(
        rasterizer.rasterize(&nine),
        Err(TextRasterError::InvalidRequest)
    );
    let span = TextRasterRequest {
        spans: vec![TextSpan {
            strokes: eight.strokes.clone(),
            ..span(&request("I", 40.0), 0..1)
        }],
        content_version: 3,
        ..request("I", 40.0)
    };
    assert_eq!(
        rasterizer
            .measure(&span)
            .expect("a span with eight bands")
            .ink,
        rasterizer.measure(&eight).expect("measures").ink
    );
}

#[test]
fn a_run_box_pads_its_run_and_moves_nothing() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let base = TextRasterRequest {
        max_width: 130.0,
        ..request("aa bbb ccc", 30.0)
    };
    let look = TextBackground {
        radius: 4.0,
        border: Some(TextBoxBorder {
            width: 2.0,
            color: [255, 255, 0, 255],
            dash: None,
        }),
        ..TextBackground::padded([0, 0, 255, 255], 6.0)
    };
    let boxed = with(
        &base,
        vec![TextSpan {
            background: Some(look),
            ..span(&base, 3..10)
        }],
    );
    let plain = TextRasterRequest {
        content_version: 10,
        ..with(&base, vec![span(&base, 3..10)])
    };
    let (laid, unboxed) = (
        rasterizer.layout(&boxed).expect("lays out"),
        rasterizer.layout(&plain).expect("lays out"),
    );
    assert_eq!(laid.clusters, unboxed.clusters, "the box moves no cluster");
    let (faces, shaping) = rasterizer.prepare(&boxed).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, &boxed).expect("lays out");
    let paint = layout.paint(&faces, &shaping, boxed.align);
    assert_eq!(paint.fragments.len(), 2, "one box per line fragment");
    let drawn = rasterizer.rasterize(&boxed).expect("draws");
    let unboxed = rasterizer.rasterize(&plain).expect("draws");
    let texture = &drawn.descriptor;
    assert_eq!(
        (texture.layout_width, texture.layout_height),
        (
            unboxed.descriptor.layout_width,
            unboxed.descriptor.layout_height
        )
    );
    let pixel = |x: f32, y: f32| {
        let at = ((texture.layout_y + y) as usize * texture.texture.width as usize
            + (texture.layout_x + x) as usize)
            * 4;
        drawn.pixels.rgba8[at..at + 4].to_vec()
    };
    let [left, right, top, _] = paint.fragments[0].rect;
    assert_eq!(
        pixel(f32::midpoint(left, right), top - 4.0),
        [0, 0, 255, 255],
        "the padding is painted"
    );
    assert_eq!(
        pixel(f32::midpoint(left, right), top - 5.5),
        [255, 255, 0, 255],
        "the border lies inside the padded edge"
    );
    assert_eq!(pixel(left - 8.0, top + 10.0), [0, 0, 0, 0]);
    assert_eq!(drawn.casters.len(), 0);
    let split = rasterizer
        .rasterize(&TextRasterRequest {
            split_background: true,
            content_version: 20,
            ..boxed.clone()
        })
        .expect("draws");
    assert!(
        split
            .background
            .as_ref()
            .is_some_and(|plane| plane.chunks(4).any(|pixel| pixel == [0, 0, 255, 255])),
        "a split background takes the run box"
    );
}

#[test]
fn caster_planes_hold_their_spans_glyphs_and_leave_the_pixels() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf"]);
    let base = TextRasterRequest {
        strokes: vec![TextStroke {
            color: [0, 0, 0, 255],
            width: 2.0,
        }],
        background: Some(TextBackground::padded([0, 0, 0, 128], 4.0)),
        ..request("aa bbb ccc", 30.0)
    };
    let plain = with(&base, vec![span(&base, 3..6)]);
    let cast = TextRasterRequest {
        content_version: 30,
        ..with(
            &base,
            vec![TextSpan {
                caster: 2,
                ..span(&base, 3..6)
            }],
        )
    };
    let expected = rasterizer.rasterize(&plain).expect("draws");
    let drawn = rasterizer.rasterize(&cast).expect("draws");
    assert_eq!(drawn.pixels.rgba8, expected.pixels.rgba8);
    assert_eq!(
        drawn.casters.len(),
        3,
        "a plane per caster up to the largest"
    );
    let texture = &drawn.descriptor;
    let width = texture.texture.width as usize;
    let info = rasterizer.layout(&cast).expect("lays out");
    let spanned = info
        .clusters
        .iter()
        .filter(|cluster| (3..6).contains(&cluster.bytes.start))
        .fold((f32::MAX, f32::MIN), |(left, right), cluster| {
            (left.min(cluster.x), right.max(cluster.x + cluster.advance))
        });
    let inked_columns = |plane: &[u8]| {
        plane
            .chunks(4)
            .enumerate()
            .filter(|(_, pixel)| pixel[3] > 0)
            .map(|(index, _)| (index % width) as f32 - texture.layout_x)
            .fold((f32::MAX, f32::MIN), |(low, high), x| {
                (low.min(x), high.max(x))
            })
    };
    let (low, high) = inked_columns(&drawn.casters[2]);
    assert!(
        low >= spanned.0 - 4.0 && high <= spanned.1 + 4.0,
        "only the span's ink, strokes included: {low}..{high} in {spanned:?}"
    );
    assert!(drawn.casters[1].iter().all(|byte| *byte == 0));
    let (low, high) = inked_columns(&drawn.casters[0]);
    assert!(low < spanned.0 && high > spanned.1, "the rest of the text");
    let boxes = drawn.casters[0]
        .chunks(4)
        .zip(drawn.casters[2].chunks(4))
        .zip(drawn.pixels.rgba8.chunks(4))
        .filter(|((first, last), _)| first[3] == 0 && last[3] == 0)
        .all(|(_, pixel)| pixel[..3] == [0, 0, 0] && pixel[3] <= 128);
    assert!(boxes, "the planes hold no boxes");
    let refused = TextRasterRequest {
        content_version: 31,
        ..with(
            &base,
            vec![TextSpan {
                caster: MAX_TEXT_CASTER + 1,
                ..span(&base, 3..6)
            }],
        )
    };
    assert_eq!(
        rasterizer.rasterize(&refused).map(|_| ()),
        Err(TextRasterError::InvalidRequest)
    );
}

fn bolded(request: &TextRasterRequest, weight: u16, synthesize_bold: bool) -> TextRasterRequest {
    TextRasterRequest {
        font_weight: weight,
        synthesize_bold,
        content_version: request.content_version
            + u64::from(weight) * 2
            + u64::from(synthesize_bold),
        ..request.clone()
    }
}

fn alpha_sum(result: &TextRasterResult) -> u64 {
    result
        .pixels
        .rgba8
        .chunks(4)
        .map(|pixel| u64::from(pixel[3]))
        .sum()
}

#[test]
fn synthetic_bold_widens_a_light_faces_ink_and_keeps_its_layout() {
    let mut rasterizer = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let size = 96.0;
    let text = TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request("HI TEL", size)
    };
    let regular = rasterizer
        .rasterize(&bolded(&text, 400, true))
        .expect("draws");
    let unsynthesized = rasterizer
        .rasterize(&bolded(&text, 700, false))
        .expect("draws");
    let synthesized = rasterizer
        .rasterize(&bolded(&text, 700, true))
        .expect("draws");
    assert_eq!(unsynthesized.pixels.rgba8, regular.pixels.rgba8);
    assert!(alpha_sum(&synthesized) > alpha_sum(&regular) * 11 / 10);
    let plain = rasterizer
        .layout(&bolded(&text, 700, false))
        .expect("lays out");
    let bold = rasterizer
        .layout(&bolded(&text, 700, true))
        .expect("lays out");
    assert_eq!(bold, plain);
    let inked = |synthesize| {
        rasterizer
            .layout_with_ink(&bolded(&text, 700, synthesize))
            .expect("lays out")
            .clusters[1]
            .ink
            .expect("inked")
    };
    let (thin, thick) = (inked(false), inked(true));
    let reach = size * SYNTHETIC_BOLD_OFFSET;
    for (edge, grown) in [thin, thick].map(|ink| ink[0]).iter().zip([0.0, -reach]) {
        assert!((edge - thin[0] - grown).abs() < 1e-3, "{thin:?} {thick:?}");
    }
    assert!(
        (thick[2] - thin[2] - reach).abs() < 1e-3,
        "{thin:?} {thick:?}"
    );
    assert!(
        (thick[3] - thin[3] - reach).abs() < 1e-3,
        "{thin:?} {thick:?}"
    );
}

#[test]
fn synthetic_bold_waits_for_600_and_a_face_that_cannot_reach_it() {
    let text = TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request("HI TEL", 64.0)
    };
    let mut light = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let at = |rasterizer: &mut TextRasterizer, request: &TextRasterRequest, weight, synthesize| {
        rasterizer
            .rasterize(&bolded(request, weight, synthesize))
            .expect("draws")
            .pixels
            .rgba8
            .clone()
    };
    assert_eq!(
        at(&mut light, &text, 599, true),
        at(&mut light, &text, 599, false)
    );
    assert_ne!(
        at(&mut light, &text, 600, true),
        at(&mut light, &text, 600, false)
    );
    let mut paired = styles();
    assert_eq!(
        at(&mut paired, &text, 700, true),
        at(&mut paired, &text, 700, false),
        "a bold face is drawn as it is"
    );
    let mut variable = rasterizer(&["Alpha2FixtureVariable.ttf"]);
    let stems = request("HI", 64.0);
    assert_eq!(
        at(&mut variable, &stems, 700, true),
        at(&mut variable, &stems, 700, false),
        "a wght axis reaching the weight draws it"
    );
}

#[test]
fn synthetic_bold_leaves_color_and_bitmap_glyphs_alone() {
    for face in ["Alpha2FixtureEmojiBitmap.ttf", "Alpha2FixtureEmojiColr.ttf"] {
        let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf", face]);
        let emoji = request("\u{2764}\u{fe0f}", 48.0);
        let plain = rasterizer
            .rasterize(&bolded(&emoji, 700, false))
            .expect("draws");
        let bold = rasterizer
            .rasterize(&bolded(&emoji, 700, true))
            .expect("draws");
        assert!(alpha_sum(&plain) > 0, "{face}");
        assert_eq!(bold.pixels.rgba8, plain.pixels.rgba8, "{face}");
    }
}

fn emboldened(request: &TextRasterRequest, embolden: f32) -> TextRasterRequest {
    TextRasterRequest {
        embolden,
        content_version: request.content_version + 1 + u64::from(embolden.to_bits()),
        ..request.clone()
    }
}

#[test]
fn embolden_grows_ink_by_its_reach_and_keeps_advances_and_lines() {
    let mut rasterizer = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let size = 96.0;
    let text = TextRasterRequest {
        font_family: Some(STYLES.into()),
        max_width: 260.0,
        ..request("HI TEL HI TEL", size)
    };
    let thick = emboldened(&text, 0.03);
    let plain = rasterizer.rasterize(&text).expect("draws");
    let grown = rasterizer.rasterize(&thick).expect("draws");
    assert!(alpha_sum(&grown) > alpha_sum(&plain) * 11 / 10);
    let layout = rasterizer.layout(&text).expect("lays out");
    assert!(layout.lines.len() > 1);
    assert_eq!(rasterizer.layout(&thick).expect("lays out"), layout);
    let ink = |request: &TextRasterRequest| {
        rasterizer
            .layout_with_ink(request)
            .expect("lays out")
            .clusters[1]
            .ink
            .expect("inked")
    };
    let (before, after) = (ink(&text), ink(&thick));
    let reach = size * 0.03;
    for (edge, moved) in [-reach, -reach, reach, reach].into_iter().enumerate() {
        assert!(
            (after[edge] - before[edge] - moved).abs() < 1e-3,
            "{before:?} {after:?}"
        );
    }
}

#[test]
fn embolden_adds_to_synthetic_bold() {
    let rasterizer = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let size = 96.0;
    let text = TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request("I", size)
    };
    let width = |request: &TextRasterRequest| {
        let layout = rasterizer.layout_with_ink(request).expect("lays out");
        let ink = layout.clusters[0].ink.expect("inked");
        ink[2] - ink[0]
    };
    let plain = width(&text);
    let both = width(&emboldened(&bolded(&text, 700, true), 0.03));
    let reach = size * (SYNTHETIC_BOLD_OFFSET + 0.03);
    assert!((both - plain - 2.0 * reach).abs() < 1e-3, "{plain} {both}");
}

#[test]
fn a_negative_zero_embolden_draws_and_keys_as_zero() {
    let mut rasterizer = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let text = TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request("HI", 64.0)
    };
    let negative = emboldened(&text, -0.0);
    let key = |request: &TextRasterRequest| {
        let (faces, shaping) = rasterizer.prepare(request).expect("shapes");
        let layout = TextRasterizer::lay_out(&faces, &shaping, request).expect("lays out");
        layout
            .lines
            .iter()
            .flat_map(|line| &line.glyphs)
            .map(|glyph| drawing_key(&shaping, glyph))
            .collect::<Vec<_>>()
    };
    assert_eq!(key(&negative), key(&text));
    assert_ne!(key(&emboldened(&text, 0.01)), key(&text));
    assert_eq!(
        rasterizer.rasterize(&negative).expect("draws").pixels.rgba8,
        rasterizer.rasterize(&text).expect("draws").pixels.rgba8
    );
}

#[test]
fn embolden_out_of_range_is_refused() {
    let mut rasterizer = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let text = request("HI", 32.0);
    for embolden in [-0.01, 0.11, f32::NAN, f32::INFINITY] {
        let refused = emboldened(&text, embolden);
        assert_eq!(
            rasterizer.rasterize(&refused).map(|_| ()),
            Err(TextRasterError::InvalidRequest),
            "{embolden}"
        );
        assert_eq!(
            rasterizer.shape(&refused).map(|_| ()),
            Err(TextRasterError::InvalidRequest),
            "{embolden}"
        );
    }
    for embolden in [0.0, MAX_EMBOLDEN] {
        rasterizer
            .rasterize(&emboldened(&text, embolden))
            .expect("in range");
    }
}

#[test]
fn embolden_reaches_every_span_and_leaves_color_glyphs_alone() {
    let mut rasterizer = rasterizer(&["Alpha2Fixture.ttf", "Alpha2FixtureEmojiColr.ttf"]);
    let text = request("HI HI", 64.0);
    let spanned = with(&text, vec![sized(&text, 3..5, 32.0)]);
    let width = |request: &TextRasterRequest, cluster: usize| {
        let layout = rasterizer.layout_with_ink(request).expect("lays out");
        let ink = layout.clusters[cluster].ink.expect("inked");
        ink[2] - ink[0]
    };
    let thick = emboldened(&spanned, 0.05);
    for (cluster, size) in [(0, 64.0), (3, 32.0)] {
        let grown = width(&thick, cluster) - width(&spanned, cluster);
        assert!((grown - 0.1 * size).abs() < 1e-3, "{cluster}: {grown}");
    }
    let emoji = request("\u{2764}\u{fe0f}", 48.0);
    let plain = rasterizer.rasterize(&emoji).expect("draws");
    let grown = rasterizer
        .rasterize(&emboldened(&emoji, 0.1))
        .expect("draws");
    assert!(alpha_sum(&plain) > 0);
    assert_eq!(grown.pixels.rgba8, plain.pixels.rgba8);
}

#[test]
fn animated_texts_differing_only_in_embolden_do_not_share_tiles() {
    let text = TextRasterRequest {
        font_family: Some(STYLES.into()),
        ..request("HI", 64.0)
    };
    let states = vec![
        ClusterState {
            scale: [1.2, 1.2],
            ..ClusterState::IDENTITY
        };
        2
    ];
    let mut shared = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let plain = shared.rasterize_animated(&text, &states).expect("draws");
    let thick = emboldened(&text, 0.05);
    let grown = shared.rasterize_animated(&thick, &states).expect("draws");
    assert!(alpha_sum(&grown) > alpha_sum(&plain) * 11 / 10);
    let fresh = rasterizer(&["Alpha2FixtureStyles.ttf"])
        .rasterize_animated(&thick, &states)
        .expect("draws");
    assert_eq!(grown.pixels.rgba8, fresh.pixels.rgba8);
}

#[test]
fn a_span_synthesizes_bold_on_its_own() {
    let rasterizer = rasterizer(&["Alpha2FixtureStyles.ttf"]);
    let text = TextRasterRequest {
        font_family: Some(STYLES.into()),
        font_weight: 700,
        ..request("HI HI", 64.0)
    };
    let spanned = with(
        &text,
        vec![TextSpan {
            synthesize_bold: true,
            ..span(&text, 3..5)
        }],
    );
    let plain = rasterizer.layout_with_ink(&text).expect("lays out");
    let mixed = rasterizer.layout_with_ink(&spanned).expect("lays out");
    let width = |ink: Option<[f32; 4]>| ink.map_or(0.0, |ink| ink[2] - ink[0]);
    assert_eq!(width(mixed.clusters[0].ink), width(plain.clusters[0].ink));
    assert!(width(mixed.clusters[3].ink) > width(plain.clusters[3].ink));
    assert_eq!(
        mixed
            .clusters
            .iter()
            .map(|cluster| cluster.x)
            .collect::<Vec<_>>(),
        plain
            .clusters
            .iter()
            .map(|cluster| cluster.x)
            .collect::<Vec<_>>()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_decoration_across_tracked_clusters_is_refused_before_its_tile_is_allocated() {
    crate::tests::run_alone("runs_tests::decoration_across_tracked_clusters_peak_memory");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run alone in a child process by a_decoration_across_tracked_clusters_is_refused_before_its_tile_is_allocated"]
fn decoration_across_tracked_clusters_peak_memory() {
    let peak_kib = || {
        std::fs::read_to_string("/proc/self/status")
            .expect("status")
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|value| {
                value
                    .trim()
                    .trim_end_matches("kB")
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .expect("peak")
    };
    let mut rasterizer = styles();
    let text = format!("a{}", "\u{200b}".repeat(2000));
    let base = styled_base(&text, 256.0);
    let underlined = with(
        &base,
        vec![TextSpan {
            underline: true,
            ..span(&base, 0..text.len())
        }],
    );
    let clusters = rasterizer
        .layout(&underlined)
        .expect("lays out")
        .clusters
        .len();
    assert_eq!(
        clusters, 2001,
        "each zero width space is a cluster of its own"
    );
    let states = vec![
        ClusterState {
            tracking: 4096.0,
            ..ClusterState::IDENTITY
        };
        clusters
    ];
    std::fs::write("/proc/self/clear_refs", "5").expect("peak reset");
    let before = peak_kib();
    let drawn = rasterizer.rasterize_animated(&underlined, &states);
    let grown = peak_kib().saturating_sub(before);
    assert!(
        matches!(drawn, Err(TextRasterError::TooLarge)) && grown < 64 << 10,
        "{:?} after the peak grew by {grown} KiB",
        drawn.map(|result| (
            result.descriptor.texture.width,
            result.descriptor.texture.height
        ))
    );
}

#[test]
fn an_underline_across_tracked_clusters_draws_inside_the_frame_and_into_the_margin() {
    let mut rasterizer = styles();
    let base = styled_base("HHHHH", 37.0);
    let underlined = with(
        &base,
        vec![TextSpan {
            underline: true,
            ..span(&base, 0..5)
        }],
    );
    let (faces, shaping) = rasterizer.prepare(&underlined).expect("prepares");
    let layout = TextRasterizer::lay_out(&faces, &shaping, &underlined).expect("lays out");
    let clusters = rasterizer
        .layout(&underlined)
        .expect("lays out")
        .clusters
        .len();
    let mut drawn = |offset: f32| {
        let states = vec![
            ClusterState {
                tracking: 6.0,
                offset: [offset, 0.0],
                ..ClusterState::IDENTITY
            };
            clusters
        ];
        let request = TextRasterRequest {
            content_version: underlined.content_version + 1 + offset.abs() as u64,
            ..underlined.clone()
        };
        rasterizer
            .rasterize_animated(&request, &states)
            .expect("draws")
    };
    let inside = drawn(0.0);
    let into_margin = drawn(-60.0);
    assert!(
        into_margin.descriptor.layout_x > inside.descriptor.layout_x,
        "{} against {}",
        into_margin.descriptor.layout_x,
        inside.descriptor.layout_x
    );
    for (result, shift) in [(&inside, 0.0), (&into_margin, -60.0)] {
        let texture = &result.descriptor;
        let row = (texture.layout_y + layout.baseline(0) + 37.0 * 0.145) as usize;
        let width = texture.texture.width as usize;
        let left = (texture.layout_x + shift) as usize;
        let span = 37.0 * 0.6 * 5.0 + 6.0 * 4.0;
        for x in left + 2..left + span as usize - 2 {
            assert_eq!(
                result.pixels.rgba8[(row * width + x) * 4 + 3],
                255,
                "offset {shift}, column {x}"
            );
        }
    }
}

fn face_of(typographic_family: &str, family: &str, weight: u16, width_class: u16) -> TextFont {
    renamed(
        "Alpha2FixtureStyles.ttf",
        typographic_family,
        family,
        weight,
        width_class,
    )
}

fn renamed(
    path: &str,
    typographic_family: &str,
    family: &str,
    weight: u16,
    width_class: u16,
) -> TextFont {
    let source = font(path);
    let mut bytes = source.bytes.to_vec();
    let record = |tag: &[u8]| {
        (12..)
            .step_by(16)
            .take(usize::from(u16::from_be_bytes([bytes[4], bytes[5]])))
            .find(|&at| &bytes[at..at + 4] == tag)
            .expect("a table")
    };
    let (name, os2) = (record(b"name"), record(b"OS/2"));
    let os2 = u32::from_be_bytes(bytes[os2 + 8..os2 + 12].try_into().expect("four bytes")) as usize;
    bytes[os2 + 4..os2 + 6].copy_from_slice(&weight.to_be_bytes());
    bytes[os2 + 6..os2 + 8].copy_from_slice(&width_class.to_be_bytes());
    let mut table = Vec::new();
    let mut text = Vec::new();
    for value in [0, 2, 6 + 2 * 12] {
        table.extend(u16::to_be_bytes(value));
    }
    for (id, value) in [(1_u16, family), (16, typographic_family)] {
        let value: Vec<u8> = value.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for field in [3, 1, 0x409, id, value.len() as u16, text.len() as u16] {
            table.extend(field.to_be_bytes());
        }
        text.extend(value);
    }
    table.extend(text);
    let at = bytes.len() as u32;
    bytes[name + 8..name + 12].copy_from_slice(&at.to_be_bytes());
    bytes[name + 12..name + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
    bytes.extend(table);
    TextFont {
        family: family.into(),
        bytes: bytes.into(),
        ..source
    }
}

#[test]
fn a_condensed_face_is_drawn_for_its_own_name_and_the_normal_one_for_the_family() {
    const CONDENSED: &str = "Alpha2 Fixture Styles Condensed";
    let mut wrong = Vec::new();
    for condensed_family in [STYLES, CONDENSED] {
        for condensed_first in [false, true] {
            let mut faces = vec![
                face_of(STYLES, STYLES, 400, 5),
                face_of(condensed_family, CONDENSED, 400, 3),
            ];
            if condensed_first {
                faces.reverse();
            }
            let rasterizer = TextRasterizer::new(faces).expect("fonts");
            for (asked, condensed) in [(STYLES, false), (CONDENSED, true)] {
                let drawn = rasterizer.font_order(Some(asked), FontStyle::Normal, 400)[0];
                let is_condensed = (drawn == 0) == condensed_first;
                if is_condensed != condensed {
                    wrong.push((condensed_family, condensed_first, asked));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_face_asked_for_by_its_own_family_name_is_drawn_beside_the_regular_one() {
    const BLACK: &str = "Alpha2 Fixture Styles Black";
    let black = || face_of(STYLES, BLACK, 900, 5);
    let regular = || face_of(STYLES, STYLES, 400, 5);
    for (what, faces, wanted) in [
        ("alone", vec![black()], 0),
        ("before the regular face", vec![black(), regular()], 0),
        ("after the regular face", vec![regular(), black()], 1),
    ] {
        let rasterizer = TextRasterizer::new(faces).expect("fonts");
        let order = rasterizer.font_order(Some(BLACK), FontStyle::Normal, 400);
        assert_eq!(order[0], wanted, "{what}: {order:?}");
    }
}

#[test]
fn a_family_without_a_normal_width_draws_its_nearest_one_in_any_order() {
    let faces = [(400, 1), (400, 3), (400, 7), (700, 3)];
    let nearest_first = [1, 3, 2, 0];
    for reversed in [false, true] {
        let mut fonts = faces.map(|(weight, width)| face_of(STYLES, STYLES, weight, width));
        if reversed {
            fonts.reverse();
        }
        let rasterizer = TextRasterizer::new(fonts.into()).expect("fonts");
        let wanted = nearest_first.map(|index| if reversed { 3 - index } else { index });
        assert_eq!(
            rasterizer.font_order(Some(STYLES), FontStyle::Normal, 400),
            wanted,
            "reversed {reversed}"
        );
    }
}

#[test]
fn without_its_family_asked_for_a_group_of_faces_keeps_the_width_of_its_first() {
    const OTHER: &str = "Alpha2 Fixture Other";
    let condensed = || face_of(STYLES, "Alpha2 Fixture Styles Condensed", 400, 3);
    let normal = || face_of(STYLES, STYLES, 400, 5);
    let other = || face_of(OTHER, OTHER, 400, 5);
    for (what, faces, asked, wanted) in [
        ("condensed first", vec![condensed(), normal()], None, 0),
        (
            "no such family",
            vec![condensed(), normal()],
            Some("Nowhere"),
            0,
        ),
        (
            "another family between",
            vec![condensed(), other(), normal()],
            None,
            0,
        ),
        (
            "another family asked for",
            vec![other(), condensed(), normal()],
            Some(OTHER),
            0,
        ),
        ("condensed alone", vec![condensed()], None, 0),
        ("normal first", vec![normal(), condensed()], None, 0),
        ("the family", vec![condensed(), normal()], Some(STYLES), 1),
        (
            "the condensed face",
            vec![condensed(), normal()],
            Some("Alpha2 Fixture Styles Condensed"),
            0,
        ),
    ] {
        let rasterizer = TextRasterizer::new(faces).expect("fonts");
        let order = rasterizer.font_order(asked, FontStyle::Normal, 400);
        assert_eq!(order[0], wanted, "{what}: {order:?}");
    }
    let fallback = TextRasterizer::new(vec![other(), condensed(), normal()]).expect("fonts");
    assert_eq!(
        fallback.font_order(Some(OTHER), FontStyle::Normal, 400),
        [0, 1, 2]
    );
    let heavier_first = TextRasterizer::new(vec![
        face_of(STYLES, STYLES, 700, 3),
        face_of(STYLES, STYLES, 400, 5),
        face_of(STYLES, STYLES, 400, 3),
    ])
    .expect("fonts");
    assert_eq!(
        heavier_first.font_order(None, FontStyle::Normal, 400),
        [2, 0, 1]
    );
}

#[test]
fn width_narrows_before_style_and_weight() {
    let condensed_italic = renamed("Alpha2FixtureStylesItalic.ttf", STYLES, STYLES, 700, 3);
    let rasterizer = TextRasterizer::new(vec![condensed_italic, face_of(STYLES, STYLES, 400, 5)])
        .expect("fonts");
    assert_eq!(
        rasterizer.font_order(Some(STYLES), FontStyle::Italic, 700),
        [1, 0]
    );
}
