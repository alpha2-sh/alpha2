use super::*;

mod built_fonts;
pub(crate) mod compose;
mod coverage;
mod large_outline;
mod nested_subroutines;
mod outline_bands;
mod painted_layers;
mod repeated_points;
mod variable_gradient;
mod work_budget;

/// An f32 is read through an f64, as `Math.fround` reads a JSON number: at an exact f32 midpoint
/// the f64 rounds to the midpoint and the f32 then to even.
#[test]
fn json_floats_parse_as_the_shipped_hosts_and_the_browser_parse_them() {
    assert_eq!(
        serde_json::from_str::<f32>("1.0000000596046448").expect("f32"),
        1.0
    );
}

#[test]
fn a_font_check_refuses_what_adding_the_font_refuses() {
    let fixture = std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture");
    assert!(check_font(&fixture, 0).is_ok());
    let mut woff2 = b"wOF2".to_vec();
    woff2.extend_from_slice(&fixture[4..]);
    let refused = check_font(&woff2, 0).expect_err("WOFF2 is no OpenType face");
    let added = TextRasterizer::empty()
        .add_font(TextFont {
            family: "Web".into(),
            bytes: woff2.into(),
            face_index: 0,
        })
        .expect_err("the rasterizer refuses it too");
    assert_eq!(refused.to_string(), added.to_string());
}

fn hostile(name: &str) -> Vec<u8> {
    std::fs::read(format!("../../tests/fonts/{name}")).expect("hostile fixture font")
}

#[test]
fn a_font_whose_glyphs_expand_past_a_budget_is_refused_at_registration() {
    for (name, reason) in [
        ("Alpha2HostileComposite.ttf", "composite glyph"),
        ("Alpha2HostilePaint.ttf", "painting"),
        ("Alpha2HostileCharstring.otf", "65536 steps"),
        ("Alpha2HostileCollection.ttc", "256 faces"),
    ] {
        let bytes = hostile(name);
        let started = std::time::Instant::now();
        let refused = check_font(&bytes, 0).expect_err(name);
        assert!(refused.to_string().contains(reason), "{name}: {refused}");
        let added = TextRasterizer::empty()
            .add_font(TextFont {
                family: "Hostile".into(),
                bytes: bytes.into(),
                face_index: 0,
            })
            .expect_err(name);
        assert_eq!(added.to_string(), refused.to_string());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "{name}"
        );
    }
}

#[test]
fn a_strike_past_the_pixel_budget_is_not_decoded() {
    let mut rasterizer = TextRasterizer::new(vec![TextFont {
        family: "Strike".into(),
        bytes: hostile("Alpha2HostileStrike.ttf").into(),
        face_index: 0,
    }])
    .expect("the strike font registers");
    let raster = rasterizer.rasterize(&request("A", 40.0)).expect("draws");
    assert!(raster.pixels.rgba8.iter().all(|byte| *byte == 0));
}

#[test]
fn an_outline_past_the_segment_budget_stops_recording() {
    let mut sink = OutlineSink::default();
    sink.move_to(0.0, 0.0);
    #[allow(clippy::cast_precision_loss)]
    for step in 0..MAX_GLYPH_SEGMENTS + 10 {
        sink.line_to(step as f32, 1.0);
    }
    sink.close();
    assert!(sink.overflow);
    assert_eq!(
        sink.outline.segments.len() + sink.outline.contours.len(),
        MAX_GLYPH_SEGMENTS
    );
}

#[test]
fn contours_without_segments_stop_recording() {
    let mut sink = OutlineSink::default();
    for _ in 0..MAX_GLYPH_SEGMENTS + 10 {
        sink.move_to(0.0, 0.0);
    }
    assert!(sink.overflow);
    assert_eq!(sink.outline.contours.len(), MAX_GLYPH_SEGMENTS);
}

#[cfg(target_os = "linux")]
pub(crate) fn run_alone(test: &str) {
    let child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            test,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{}\n{stdout}\n{}",
        child.status,
        String::from_utf8_lossy(&child.stderr)
    );
}

#[test]
fn every_fixture_font_passes_the_registration_checks() {
    for name in [
        "Alpha2Fixture.ttf",
        "Alpha2FixtureHangul.ttf",
        "Alpha2FixtureEmojiColr.ttf",
        "Alpha2FixtureEmojiBitmap.ttf",
        "Alpha2FixtureColor.ttf",
        "Alpha2FixtureVariable.ttf",
        "Alpha2FixturePair.ttc",
        "Alpha2FixtureStyles.ttf",
        "Alpha2FixtureStylesBold.ttf",
        "Alpha2FixtureStylesItalic.ttf",
        "Alpha2HostileStrike.ttf",
    ] {
        let bytes = hostile(name);
        for face in 0..face_count(&bytes) {
            check_font(&bytes, face).unwrap_or_else(|error| panic!("{name} {face}: {error}"));
        }
    }
}

/// Must match the hash in `scripts/test-wasm-parity.mjs` and `test-wasm-browser.mjs`.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Pinned rasters that `WasmTextRasterizer` must reproduce bit for bit. Re-pin with
/// `ALPHA2_UPDATE_GOLDENS=1`.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]
fn fixture_requests_match_the_pinned_rasters() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/text_raster.json"
    );
    let mut golden: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("JSON");
    let mut rasterizer = TextRasterizer::new(
        golden["fonts"]
            .as_array()
            .expect("fonts")
            .iter()
            .map(|font| TextFont {
                family: font["family"].as_str().expect("family").into(),
                bytes: std::fs::read(format!(
                    "{}/../../{}",
                    env!("CARGO_MANIFEST_DIR"),
                    font["path"].as_str().expect("path")
                ))
                .expect("golden font")
                .into(),
                face_index: 0,
            })
            .collect(),
    )
    .expect("golden fonts");
    let update =
        std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1"));
    // Results are cached by version, so cases must not share one.
    let mut versions = std::collections::HashSet::new();
    for case in golden["cases"].as_array().expect("cases") {
        assert!(
            versions.insert(case["contentVersion"].as_u64()),
            "{} reuses a content version",
            case["name"]
        );
    }
    for case in golden["cases"].as_array_mut().expect("cases") {
        let request = &case["request"];
        let number = |key: &str, default: f64| request[key].as_f64().unwrap_or(default) as f32;
        let rgba = |value: &serde_json::Value| -> [u8; 4] {
            let channels = value.as_array().expect("color");
            std::array::from_fn(|index| channels[index].as_u64().expect("u8") as u8)
        };
        let strokes = |value: &serde_json::Value| -> Vec<TextStroke> {
            value
                .as_array()
                .expect("strokes")
                .iter()
                .map(|stroke| TextStroke {
                    color: rgba(&stroke["color"]),
                    width: stroke["width"].as_f64().expect("width") as f32,
                })
                .collect()
        };
        let pinned = TextRasterRequest {
            text: request["text"].as_str().map_or_else(
                || {
                    request["runs"]
                        .as_array()
                        .expect("text or runs")
                        .iter()
                        .map(|run| {
                            run.as_str()
                                .unwrap_or_else(|| run["text"].as_str().expect("text"))
                        })
                        .collect()
                },
                Into::into,
            ),
            font_size: number("fontSize", 0.0),
            max_width: number("maxWidth", 0.0),
            line_height: number("lineHeight", 1.2),
            align: match request["align"].as_str().unwrap_or("start") {
                "center" => TextAlign::Center,
                "end" => TextAlign::End,
                _ => TextAlign::Start,
            },
            fill: fill(&request["fill"]),
            emoji_policy: match request["emojiPolicy"].as_str() {
                Some("replace") => EmojiPolicy::Replace,
                Some("monochrome") => EmojiPolicy::Monochrome,
                _ => EmojiPolicy::Color,
            },
            content_version: case["contentVersion"].as_u64().expect("version"),
            strokes: request.get("strokes").map_or_else(Vec::new, |strokes| {
                strokes
                    .as_array()
                    .expect("strokes")
                    .iter()
                    .map(|stroke| TextStroke {
                        color: rgba(&stroke["color"]),
                        width: stroke["width"].as_f64().expect("width") as f32,
                    })
                    .collect()
            }),
            stroke_reach: 0.0,
            separate_characters: false,
            picture_pixels: 0,
            split_background: request["splitBackground"].as_bool().unwrap_or(false),
            background: request.get("background").map(|background| {
                let float = |value: &serde_json::Value| value.as_f64().expect("number") as f32;
                let padding = &background["padding"];
                TextBackground {
                    color: rgba(&background["color"]),
                    padding: padding.as_array().map_or_else(
                        || [float(padding); 4],
                        |sides| std::array::from_fn(|side| float(&sides[side])),
                    ),
                    radius: background["radius"].as_f64().unwrap_or(0.0) as f32,
                    border: background.get("border").map(|border| TextBoxBorder {
                        width: float(&border["width"]),
                        color: rgba(&border["color"]),
                        dash: border.get("dash").map(|dash| TextBoxDash {
                            pattern: dash["pattern"]
                                .as_array()
                                .expect("pattern")
                                .iter()
                                .map(float)
                                .collect(),
                            offset: dash["offset"].as_f64().unwrap_or(0.0) as f32,
                        }),
                    }),
                    extent: match background["extent"].as_str() {
                        Some("revealed") => BoxExtent::Revealed,
                        Some("block") => BoxExtent::Block,
                        _ => BoxExtent::Line,
                    },
                    ..TextBackground::padded([0; 4], 0.0)
                }
            }),
            font_family: request["fontFamily"].as_str().map(Into::into),
            letter_spacing: request["letterSpacing"].as_f64().unwrap_or(0.0) as f32,
            font_weight: 400,
            synthesize_bold: false,
            embolden: number("embolden", 0.0),
            clamp: None,
            spans: Vec::new(),
            advance_headroom: request["advanceHeadroom"].as_f64().unwrap_or(1.0) as f32,
            animator_grouping: match request["animatorGrouping"].as_str() {
                Some("word") => ClusterGrouping::Word,
                Some("line") => ClusterGrouping::Line,
                Some("all") => ClusterGrouping::All,
                _ => ClusterGrouping::Character,
            },
            animator_pivot: request["animatorPivot"]
                .as_array()
                .map_or([0.5, 0.5], |pivot| {
                    [0, 1].map(|axis| pivot[axis].as_f64().expect("a fraction") as f32)
                }),
            highlight: None,
        };
        let mut start = 0;
        let mut spans = Vec::new();
        for run in request["runs"].as_array().into_iter().flatten() {
            let text = run
                .as_str()
                .unwrap_or_else(|| run["text"].as_str().expect("text"));
            let bytes = start..start + text.len();
            start = bytes.end;
            if run.is_string() {
                continue;
            }
            let size = run["fontSize"]
                .as_f64()
                .map_or(pinned.font_size, |size| size as f32);
            spans.push(TextSpan {
                bytes,
                font_family: run["fontFamily"]
                    .as_str()
                    .map(Into::into)
                    .or_else(|| pinned.font_family.clone()),
                font_weight: run["fontWeight"]
                    .as_u64()
                    .map_or(pinned.font_weight, |weight| weight as u16),
                synthesize_bold: false,
                font_style: match run["fontStyle"].as_str() {
                    Some("italic") => FontStyle::Italic,
                    Some("oblique") => FontStyle::Oblique,
                    _ => FontStyle::Normal,
                },
                font_size: size,
                letter_spacing: run["letterSpacing"]
                    .as_f64()
                    .map_or(pinned.letter_spacing, |spacing| spacing as f32),
                fill: run.get("fill").map_or_else(|| pinned.fill.clone(), fill),
                strokes: run
                    .get("strokes")
                    .map_or_else(|| pinned.strokes.clone(), strokes),
                background_color: run.get("backgroundColor").map(rgba),
                background: None,
                caster: 0,
                underline: run["underline"].as_bool().unwrap_or(false),
                line_through: run["lineThrough"].as_bool().unwrap_or(false),
            });
        }
        let pinned = TextRasterRequest { spans, ..pinned };
        let result = match (request.get("clusterState"), request.get("clusterStates")) {
            (Some(state), _) => {
                let clusters = rasterizer.layout(&pinned).expect("lays out").clusters.len();
                rasterizer.rasterize_animated(&pinned, &vec![cluster_state(state); clusters])
            }
            (None, Some(states)) => {
                let states = states
                    .as_array()
                    .expect("states")
                    .iter()
                    .map(cluster_state)
                    .collect::<Vec<_>>();
                rasterizer.rasterize_animated(&pinned, &states)
            }
            (None, None) => rasterizer.rasterize(&pinned),
        }
        .expect("fixture rasterizes");
        if let Ok(dir) = std::env::var("DUMPTMP") {
            std::fs::create_dir_all(&dir).unwrap();
            let t = &result.descriptor.texture;
            let mut out = format!(
                "P7\nWIDTH {}\nHEIGHT {}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n",
                t.width, t.height
            )
            .into_bytes();
            out.extend(result.pixels.rgba8.iter());
            std::fs::write(format!("{dir}/{}.pam", case["name"].as_str().unwrap()), out).unwrap();
        }
        let descriptor = &result.descriptor;
        let mut actual = serde_json::json!({
            "width": descriptor.texture.width,
            "height": descriptor.texture.height,
            "layoutX": descriptor.layout_x,
            "layoutY": descriptor.layout_y,
            "layoutWidth": descriptor.layout_width,
            "layoutHeight": descriptor.layout_height,
            "firstBaseline": descriptor.first_baseline,
            "ascent": descriptor.ascent,
            "descent": descriptor.descent,
            "lineCount": descriptor.line_count,
            "pixelsFnv1a": format!("{:016x}", fnv1a(&result.pixels.rgba8)),
        });
        if let Some(background) = &result.background {
            actual["backgroundFnv1a"] = format!("{:016x}", fnv1a(background)).into();
        }
        if update {
            case["expected"] = actual;
        } else {
            // The product's parser may read a pinned f32 one f64 step off, so both sides take it.
            let actual: serde_json::Value =
                serde_json::from_str(&actual.to_string()).expect("JSON");
            assert_eq!(case["expected"], actual, "{}", case["name"]);
        }
    }
    if update {
        let mut text = serde_json::to_string_pretty(&golden).expect("JSON");
        text.push('\n');
        std::fs::write(path, text).expect("golden written");
    }
}

fn fixture() -> TextRasterizer {
    let bytes =
        std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("checked-in fixture font");
    TextRasterizer::new(vec![TextFont {
        family: "Alpha2 Fixture".into(),
        bytes: bytes.into(),
        face_index: 0,
    }])
    .expect("valid fixture")
}

#[test]
fn lines_break_at_opportunities_and_inside_only_what_is_wider() {
    // One 10 px cluster per character; a space allows a break after it.
    let clusters = |text: &str| {
        let characters = text.chars().collect::<Vec<_>>();
        characters
            .iter()
            .enumerate()
            .map(|(index, &character)| Cluster {
                glyphs: index..index + 1,
                start: index,
                width: if character == 'W' { 25.0 } else { 10.0 },
                spacing: 0.0,
                hangs: character == ' ',
                break_before: index > 0 && characters[index - 1] == ' ',
                hyphen_advance: 0.0,
                size: 10.0,
                look: 0,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(break_lines(&clusters("aa bb cc"), 45.0), [0..3, 3..6, 6..8]);
    assert_eq!(break_lines(&clusters("aaaaaa"), 25.0), [0..2, 2..4, 4..6]);
    assert_eq!(break_lines(&clusters("a aaaa"), 25.0), [0..2, 2..4, 4..6]);
    assert_eq!(break_lines(&clusters("a aW"), 30.0), [0..2, 2..3, 3..4]);
    assert_eq!(break_lines(&clusters("aa     "), 25.0), vec![0..7_usize]);
    assert_eq!(break_lines(&clusters("aa bb cc"), 0.0), vec![0..8_usize]);
}

#[test]
fn lines_break_at_unicode_opportunities_not_only_at_spaces() {
    let lines = |text: &str, max_width: f32| {
        let glyphs = text
            .char_indices()
            .map(|(at, _)| shaping::ShapedGlyph {
                font: 0,
                glyph_index: 1,
                cluster: at,
                advance: 10.0,
                x_offset: 0.0,
                y_offset: 0.0,
                size: 10.0,
                shear: false,
                bold: false,
            })
            .collect::<Vec<_>>();
        let shaping = runs::Shaping::new(
            vec![runs::Look::of_request(&request(text, 10.0))],
            vec![vec![0]],
            Vec::new(),
        );
        let clusters = shaping::clusters(&glyphs, text, &shaping, |_| 0);
        break_lines(&clusters, max_width)
            .into_iter()
            .map(|range| {
                let start = clusters[range.start].start;
                let end = clusters
                    .get(range.end)
                    .map_or(text.len(), |next| next.start);
                text[start..end].trim_end_matches(' ').to_owned()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(lines("a 10\u{a0}km", 60.0), ["a", "10\u{a0}km"]);
    assert_eq!(
        lines("Hello \u{4e16}\u{754c}\u{4e16}\u{754c}", 80.0),
        ["Hello \u{4e16}\u{754c}", "\u{4e16}\u{754c}"]
    );
    assert_eq!(lines("aaaa well-known", 100.0), ["aaaa well-", "known"]);
    let measured = fixture()
        .measure(&request("ab\u{2028}cd", 40.0))
        .expect("measures");
    assert_eq!(measured.line_count, 2);
}

#[test]
fn metrics_pixels_cache_and_invalidation_are_stable() {
    let mut rasterizer = fixture();
    let request = TextRasterRequest {
        text: "Alpha2 wraps text".into(),
        font_size: 20.0,
        max_width: 80.0,
        line_height: 1.25,
        align: TextAlign::Center,
        fill: TextFill::Solid([255, 100, 50, 200]),
        emoji_policy: EmojiPolicy::Replace,
        content_version: 7,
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
    };
    let first = rasterizer.rasterize(&request).expect("rasterized");
    assert!(first.descriptor.is_valid());
    assert!(first.pixels.is_valid());
    assert!(first.descriptor.line_count >= 2);
    assert!(
        first
            .pixels
            .rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| { pixel[0] <= pixel[3] && pixel[1] <= pixel[3] && pixel[2] <= pixel[3] })
    );
    assert_eq!(rasterizer.rasterize(&request).expect("cached"), first);
    assert_eq!(rasterizer.cache_len(), 1);
    rasterizer.invalidate(7);
    assert_eq!(rasterizer.cache_len(), 0);
}

#[test]
fn a_cached_result_is_shared_not_copied() {
    let mut rasterizer = fixture();
    let first = rasterizer
        .rasterize(&request("Alpha2", 40.0))
        .expect("draws");
    let again = rasterizer
        .rasterize(&request("Alpha2", 40.0))
        .expect("cached");
    assert!(
        Arc::ptr_eq(&first, &again),
        "a hit hands out the cached pixels"
    );
    assert_eq!(
        rasterizer.cache_bytes(),
        first.pixels.rgba8.len() + CACHE_ENTRY_OVERHEAD
    );
}

#[test]
fn the_result_cache_keeps_its_byte_budget() {
    // About 12 MiB each.
    let mut rasterizer = fixture();
    let mut drawn = 0;
    let mut version = 0;
    while drawn <= 2 * DEFAULT_TEXT_CACHE_BYTES {
        version += 1;
        let raster = rasterizer
            .rasterize(&TextRasterRequest {
                content_version: version,
                ..request("Alpha2 Alpha2", 600.0)
            })
            .expect("draws");
        drawn += raster.pixels.rgba8.len();
        assert!(rasterizer.cache_bytes() <= DEFAULT_TEXT_CACHE_BYTES);
    }
    let kept = rasterizer.cache_len();
    assert!(kept > 0 && kept < usize::try_from(version).expect("small"));
    let newest = rasterizer.cache.get(version).expect("the newest is kept");
    assert_eq!(newest.descriptor.texture.content_version, version);
    assert!(rasterizer.cache.get(1).is_none(), "the oldest went first");
}

#[test]
fn the_least_recently_used_result_goes_first() {
    let mut rasterizer = fixture();
    let draw = |rasterizer: &mut TextRasterizer, version| {
        rasterizer
            .rasterize(&TextRasterRequest {
                content_version: version,
                ..request("Alpha2", 40.0)
            })
            .expect("draws")
    };
    let one = draw(&mut rasterizer, 1);
    draw(&mut rasterizer, 2);
    draw(&mut rasterizer, 3);
    let entry = rasterizer.cache_bytes() / 3;
    assert!(Arc::ptr_eq(&draw(&mut rasterizer, 1), &one));
    rasterizer.set_cache_budget(2 * entry);
    assert_eq!(rasterizer.cache_len(), 2);
    assert!(rasterizer.cache.get(2).is_none());
    assert!(Arc::ptr_eq(&draw(&mut rasterizer, 1), &one));
    rasterizer.set_cache_budget(entry - 1);
    assert_eq!((rasterizer.cache_len(), rasterizer.cache_bytes()), (0, 0));
    let four = draw(&mut rasterizer, 4);
    assert!(four.pixels.is_valid());
    assert_eq!(rasterizer.cache_len(), 0);
    rasterizer.set_cache_budget(0);
    draw(&mut rasterizer, 5);
    assert_eq!(rasterizer.cache_len(), 0);
    rasterizer.set_cache_budget(DEFAULT_TEXT_CACHE_BYTES);
    draw(&mut rasterizer, 6);
    draw(&mut rasterizer, 7);
    rasterizer.invalidate(6);
    assert_eq!(rasterizer.cache_bytes(), entry);
    rasterizer.clear();
    assert_eq!((rasterizer.cache_len(), rasterizer.cache_bytes()), (0, 0));
}

#[test]
fn a_requested_family_draws_first_and_the_stack_fills_in() {
    let fixture = std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture");
    let family = font_family(&fixture, 0).expect("the fixture names its family");
    assert_eq!(font_family(b"not a font", 0), None);
    let other = "Q".repeat(family.len());
    let renamed = rename_family(&fixture, &family, &other);
    assert_eq!(font_family(&renamed, 0), Some(other.clone()));
    let rasterizer = TextRasterizer::new(vec![
        TextFont {
            family: "first".into(),
            bytes: fixture.clone().into(),
            face_index: 0,
        },
        TextFont {
            family: "second".into(),
            bytes: renamed.into(),
            face_index: 0,
        },
    ])
    .expect("fonts");
    assert_eq!(rasterizer.font_order(None, FontStyle::Normal, 400), [0, 1]);
    assert_eq!(
        rasterizer.font_order(Some(&other.to_lowercase()), FontStyle::Normal, 400),
        [1, 0]
    );
    assert_eq!(
        rasterizer.font_order(Some(&family.to_uppercase()), FontStyle::Normal, 400),
        [0, 1]
    );
    assert_eq!(
        rasterizer.font_order(Some("Missing"), FontStyle::Normal, 400),
        [0, 1]
    );
    assert_eq!(
        runs(&rasterizer, "A\u{10ffff}", &[1, 0]),
        [(1, "A\u{10ffff}".into())],
        "a glyph no font has stays in the run before it"
    );
}

/// Adds a Windows family record (name ID 1) in `language` by appending a rebuilt name table and
/// repointing its directory entry.
fn with_family_record(bytes: &[u8], language: u16, name: &str) -> Vec<u8> {
    let be16 = |data: &[u8], at: usize| u16::from_be_bytes([data[at], data[at + 1]]);
    let be32 = |data: &[u8], at: usize| {
        u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
    };
    let tables = usize::from(be16(bytes, 4));
    let entry = (0..tables)
        .map(|index| 12 + 16 * index)
        .find(|&at| &bytes[at..at + 4] == b"name")
        .expect("a name table");
    let start = usize::try_from(be32(bytes, entry + 8)).expect("offset");
    let length = usize::try_from(be32(bytes, entry + 12)).expect("length");
    let table = &bytes[start..start + length];
    let count = usize::from(be16(table, 2));
    let storage = usize::from(be16(table, 4));
    let mut strings = table[storage..].to_vec();
    let added = name
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect::<Vec<_>>();
    let mut records = table[6..6 + 12 * count].to_vec();
    for field in [
        3,
        1,
        language,
        1,
        u16::try_from(added.len()).expect("short"),
    ] {
        records.extend_from_slice(&field.to_be_bytes());
    }
    records.extend_from_slice(&u16::try_from(strings.len()).expect("small").to_be_bytes());
    strings.extend_from_slice(&added);
    let mut rebuilt = Vec::new();
    rebuilt.extend_from_slice(&0_u16.to_be_bytes());
    rebuilt.extend_from_slice(&u16::try_from(count + 1).expect("few").to_be_bytes());
    rebuilt.extend_from_slice(
        &u16::try_from(6 + records.len())
            .expect("small")
            .to_be_bytes(),
    );
    rebuilt.extend_from_slice(&records);
    rebuilt.extend_from_slice(&strings);
    let mut out = bytes.to_vec();
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    let at = u32::try_from(out.len()).expect("small font");
    out.extend_from_slice(&rebuilt);
    out[entry + 8..entry + 12].copy_from_slice(&at.to_be_bytes());
    out[entry + 12..entry + 16]
        .copy_from_slice(&u32::try_from(rebuilt.len()).expect("small").to_be_bytes());
    out
}

/// Malgun Gothic's ko-KR family name.
const KOREAN_FAMILY: &str = "\u{B9D1}\u{C740} \u{ACE0}\u{B515}";
const KO_KR: u16 = 0x0412;

/// The fixture, then a copy renamed `QQ...` that also has a Korean family name.
fn localized_stack() -> (TextRasterizer, String) {
    let fixture = std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture");
    let family = font_family(&fixture, 0).expect("the fixture names its family");
    let other = "Q".repeat(family.len());
    let korean = with_family_record(
        &rename_family(&fixture, &family, &other),
        KO_KR,
        KOREAN_FAMILY,
    );
    let rasterizer = TextRasterizer::new(vec![
        TextFont {
            family: "first".into(),
            bytes: fixture.into(),
            face_index: 0,
        },
        TextFont {
            family: "second".into(),
            bytes: korean.into(),
            face_index: 0,
        },
    ])
    .expect("fonts");
    (rasterizer, other)
}

#[test]
fn a_family_is_found_by_its_localized_name() {
    let (rasterizer, other) = localized_stack();
    let names = font_family_names(&rasterizer.fonts[1].source.bytes, 0);
    assert!(names.contains(&other), "{names:?}");
    assert!(names.contains(&KOREAN_FAMILY.to_owned()), "{names:?}");
    assert_eq!(
        font_family(&rasterizer.fonts[1].source.bytes, 0),
        Some(other)
    );
    assert_eq!(
        rasterizer.font_order(Some(KOREAN_FAMILY), FontStyle::Normal, 400),
        [1, 0]
    );
}

#[test]
fn a_family_is_found_whatever_its_normalization_or_case() {
    use unicode_normalization::UnicodeNormalization;

    let (rasterizer, other) = localized_stack();
    let decomposed = KOREAN_FAMILY.nfd().collect::<String>();
    assert_ne!(decomposed, KOREAN_FAMILY);
    assert_eq!(
        rasterizer.font_order(Some(&decomposed), FontStyle::Normal, 400),
        [1, 0]
    );
    assert_eq!(
        rasterizer.font_order(
            Some(&format!("  {}  ", other.to_uppercase())),
            FontStyle::Normal,
            400
        ),
        [1, 0]
    );
    assert_eq!(fold_family("\u{C5}LPHA"), fold_family("A\u{30A}lpha"));
}

#[test]
fn an_unmatched_family_is_reported() {
    use unicode_normalization::UnicodeNormalization;

    let (rasterizer, other) = localized_stack();
    let decomposed = KOREAN_FAMILY.nfd().collect::<String>();
    let spelled_otherwise = format!("  {}  ", other.to_uppercase());
    for family in [KOREAN_FAMILY, &decomposed, &other, &spelled_otherwise] {
        rasterizer.note_family(family);
    }
    assert_eq!(rasterizer.unmatched_families(), Vec::<String>::new());
    for family in ["Missing Sans", "Missing Sans", "Absent"] {
        assert_eq!(
            rasterizer.font_order(Some(family), FontStyle::Normal, 400),
            [0, 1]
        );
        rasterizer.note_family(family);
    }
    assert_eq!(
        rasterizer.unmatched_families(),
        ["Absent".to_owned(), "Missing Sans".to_owned()]
    );
    let empty = TextRasterizer::empty();
    empty.note_family("Missing Sans");
    assert_eq!(empty.unmatched_families(), Vec::<String>::new());
}

fn runs(rasterizer: &TextRasterizer, text: &str, order: &[usize]) -> Vec<(usize, String)> {
    runs_under(rasterizer, text, order, EmojiPolicy::Color)
}

fn runs_under(
    rasterizer: &TextRasterizer,
    text: &str,
    order: &[usize],
    policy: EmojiPolicy,
) -> Vec<(usize, String)> {
    let faces = Faces::new(&rasterizer.fonts, 400).expect("faces");
    itemize(
        &faces,
        text,
        &ParagraphBidiInfo::new(text, None),
        &[ShapeSegment {
            range: 0..text.len(),
            look: 0,
        }],
        &[order.to_vec()],
        policy,
    )
    .into_iter()
    .map(|run| (run.font, text[run.range].to_owned()))
    .collect()
}

#[test]
fn a_paragraph_splits_into_runs_by_font_script_and_direction() {
    let rasterizer =
        TextRasterizer::new(vec![font("Alpha2Fixture.ttf", "Alpha2 Fixture"), hangul()])
            .expect("fonts");
    let owned = |runs: &[(usize, &str)]| {
        runs.iter()
            .map(|&(font, text)| (font, text.to_owned()))
            .collect::<Vec<_>>()
    };
    // This Hangul font has no space, so the space falls back but keeps the Hangul script.
    assert_eq!(
        runs(&rasterizer, "안녕 Hello", &[0, 1]),
        owned(&[(1, "안녕"), (0, " "), (0, "Hello")])
    );
    assert_eq!(
        runs(&rasterizer, "A안B", &[0, 1]),
        owned(&[(0, "A"), (1, "안"), (0, "B")])
    );
    assert_eq!(
        runs(&rasterizer, "안녕 Hello", &[1, 0]),
        owned(&[(1, "안녕"), (0, " "), (0, "Hello")])
    );
    assert_eq!(
        runs(&rasterizer, "Hi 123", &[1, 0]),
        owned(&[(0, "Hi 123")])
    );
    assert_eq!(
        runs(&rasterizer, "가\u{301}A", &[0, 1]),
        owned(&[(1, "가\u{301}"), (0, "A")])
    );
    let fixture = fixture();
    assert_eq!(
        runs(&fixture, "שלום 123 abc", &[0]),
        owned(&[(0, "שלום "), (0, "123"), (0, " "), (0, "abc")]),
        "a right-to-left paragraph: its numbers and Latin are left-to-right runs inside it"
    );
}

fn caption(text: &str, outline: Option<TextStroke>, version: u64) -> TextRasterRequest {
    TextRasterRequest {
        text: text.into(),
        font_size: 54.0,
        max_width: 1_728.0,
        line_height: 1.2,
        align: TextAlign::Center,
        fill: TextFill::Solid([255, 255, 255, 255]),
        emoji_policy: EmojiPolicy::Color,
        content_version: version,
        strokes: outline.into_iter().collect(),
        stroke_reach: 0.0,
        separate_characters: false,
        picture_pixels: 0,
        split_background: false,
        background: Some(TextBackground::padded([0, 0, 0, 160], 8.0)),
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

#[test]
fn a_last_line_with_glyphs_but_no_ink_keeps_its_place() {
    let mut rasterizer = fixture();
    let outline = TextStroke {
        color: [0, 0, 0, 255],
        width: 4.3,
    };
    for (text, lines) in [
        ("Hello\n ", 2),
        ("Hello\n\t", 2),
        ("Hello\n\u{a0}", 2),
        ("Hello\n\u{200b}", 2),
        ("Hello\n\u{200e}", 2),
        ("Hello\n\u{feff}", 2),
        ("Hello\r\n ", 2),
        ("Hello\n\u{301}", 2),
        ("two words\n \n", 2),
        ("A \nB\n  ", 3),
        ("\n ", 2),
        ("Hello\n", 1),
        ("Hello\n\n\n", 1),
        ("Hello\n \nWorld", 3),
        (" ", 1),
    ] {
        for (index, outline) in [None, Some(outline)].into_iter().enumerate() {
            let version = 1 + u64::try_from(index).expect("small");
            let result = rasterizer
                .rasterize(&caption(text, outline, version))
                .unwrap_or_else(|error| panic!("{text:?}: {error}"));
            assert_eq!(result.descriptor.line_count, lines, "{text:?}");
            rasterizer.clear();
        }
    }
}

#[test]
fn a_glyph_a_font_substitutes_but_does_not_have_draws_as_notdef() {
    let fixture = std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture");
    let face = rustybuzz::ttf_parser::Face::parse(&fixture, 0).expect("face");
    let glyphs = face.number_of_glyphs();
    let a = face.glyph_index('A').expect("the fixture draws A").0;
    // A `morx` table mapping A to a glyph past the font's last.
    let crafted = with_table(&fixture, *b"morx", &morx_substituting(a, 65_000));
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str("A");
    let substituted = rustybuzz::shape(
        &rustybuzz::Face::from_slice(&crafted, 0).expect("crafted face"),
        &[],
        buffer,
    );
    assert_eq!(
        substituted.glyph_infos()[0].glyph_id,
        65_000,
        "the shaper applies the substitution as the font says"
    );
    let mut rasterizer = TextRasterizer::new(vec![TextFont {
        family: "crafted".into(),
        bytes: crafted.into(),
        face_index: 0,
    }])
    .expect("the font loads");
    let faces = Faces::new(&rasterizer.fonts, 400).expect("faces");
    assert_eq!(
        shape_paragraph(
            &faces,
            "A",
            &ParagraphBidiInfo::new("A", None),
            &runs::Shaping::new(
                vec![runs::Look::of_request(&request("A", 54.0))],
                vec![vec![0]],
                Vec::new(),
            ),
            &[ShapeSegment {
                range: 0..1,
                look: 0,
            }],
            EmojiPolicy::Color,
        )
        .iter()
        .map(|glyph| glyph.glyph_index)
        .collect::<Vec<_>>(),
        [0],
        "a glyph past the font's {glyphs} draws as .notdef"
    );
    rasterizer
        .rasterize(&caption("Caption A", None, 1))
        .expect("draws");
}

/// One lookup of a single substitution whose coverage is the range `from..=to`.
fn gsub_covering(from: u16, to: u16) -> Vec<u8> {
    let lists = [1, 0, 10, 12, 14, 0, 0, 1, 4];
    let lookup = [1, 0, 1, 8];
    let substitution = [1, 6, 0];
    let coverage = [2, 1, from, to, 0];
    [&lists[..], &lookup, &substitution, &coverage]
        .concat()
        .iter()
        .flat_map(|value: &u16| value.to_be_bytes())
        .collect()
}

#[test]
fn a_font_covering_a_range_that_ends_before_it_starts_still_draws() {
    let fixture = std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture");
    for (from, to) in [(1, 600), (600, 1)] {
        let mut rasterizer = TextRasterizer::new(vec![TextFont {
            family: "covering".into(),
            bytes: with_table(&fixture, *b"GSUB", &gsub_covering(from, to)).into(),
            face_index: 0,
        }])
        .expect("the font loads");
        rasterizer
            .rasterize(&caption("Caption A", None, 1))
            .expect("draws");
    }
}

/// One chain with one noncontextual subtable (format 8 lookup) mapping `from` to `to`.
fn morx_substituting(from: u16, to: u16) -> Vec<u8> {
    let lookup = [8_u16, from, 1, to]
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect::<Vec<_>>();
    let subtable_length = 12 + lookup.len();
    let chain_length = 16 + subtable_length;
    let mut table = Vec::new();
    table.extend(2_u16.to_be_bytes()); // version
    table.extend(0_u16.to_be_bytes());
    table.extend(1_u32.to_be_bytes()); // chains
    table.extend(1_u32.to_be_bytes()); // default flags
    table.extend(u32::try_from(chain_length).expect("small").to_be_bytes());
    table.extend(0_u32.to_be_bytes()); // features
    table.extend(1_u32.to_be_bytes()); // subtables
    table.extend(u32::try_from(subtable_length).expect("small").to_be_bytes());
    table.push(0x20); // coverage: all directions
    table.extend(0_u16.to_be_bytes());
    table.push(4); // noncontextual
    table.extend(1_u32.to_be_bytes()); // feature flags
    table.extend(lookup);
    table
}

/// Appends a table to a single-face font by prepending a new directory.
fn with_table(bytes: &[u8], tag: [u8; 4], table: &[u8]) -> Vec<u8> {
    let read16 = |at: usize| usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]));
    let read32 = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    let count = read16(4);
    let directory = 12 + 16 * (count + 1);
    let shift = u32::try_from(directory).expect("small");
    let mut records = (0..count)
        .map(|index| {
            let at = 12 + 16 * index;
            let tag: [u8; 4] = bytes[at..at + 4].try_into().expect("tag");
            (tag, read32(at + 4), read32(at + 8) + shift, read32(at + 12))
        })
        .collect::<Vec<_>>();
    let end = directory + bytes.len().next_multiple_of(4);
    records.push((
        tag,
        0,
        u32::try_from(end).expect("small"),
        u32::try_from(table.len()).expect("small"),
    ));
    records.sort_by_key(|record| record.0);
    let mut out = bytes[..4].to_vec();
    out.extend(u16::try_from(count + 1).expect("small").to_be_bytes());
    out.extend([0; 6]); // search hints, which readers recompute
    for (tag, checksum, offset, length) in records {
        out.extend(tag);
        out.extend(checksum.to_be_bytes());
        out.extend(offset.to_be_bytes());
        out.extend(length.to_be_bytes());
    }
    out.extend(bytes);
    out.resize(end, 0);
    out.extend(table);
    out
}

#[test]
fn an_outline_costs_what_its_ink_does_not_what_its_texture_does() {
    // A wide texture with little ink: work must scale with the ink, not the texture.
    let mut rasterizer = fixture();
    let request = TextRasterRequest {
        font_size: 216.0,
        max_width: 3_456.0,
        ..caption(
            "Hi",
            Some(TextStroke {
                color: [0, 0, 0, 255],
                width: 64.0,
            }),
            1,
        )
    };
    let result = rasterizer.rasterize(&request).expect("draws");
    assert!(result.descriptor.texture.width > 3_456);
    alpha2_scaling_support::assert_growth_below(
        "an outlined cue as its texture widens",
        3_456 / alpha2_scaling_support::GROWTH,
        4,
        |width| {
            (
                fixture(),
                TextRasterRequest {
                    #[allow(clippy::cast_precision_loss)] // At most 3,456.
                    max_width: width as f32,
                    ..request.clone()
                },
            )
        },
        |(rasterizer, request)| {
            rasterizer.rasterize(request).expect("draws");
        },
    );
}

fn plain(
    rasterizer: &mut TextRasterizer,
    text: &str,
    size: f32,
    line_height: f32,
) -> Arc<TextRasterResult> {
    rasterizer.clear();
    rasterizer
        .rasterize(&TextRasterRequest {
            text: text.into(),
            font_size: size,
            max_width: 0.0,
            line_height,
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
        })
        .unwrap_or_else(|error| panic!("{text:?}: {error}"))
}

/// Coverage at layout-box position `(x, y)`, which may be negative inside the margin.
fn ink_at(result: &TextRasterResult, x: i64, y: i64) -> u8 {
    #[allow(clippy::cast_possible_truncation)]
    let (left, top) = (
        result.descriptor.layout_x as i64 + x,
        result.descriptor.layout_y as i64 + y,
    );
    let (width, height) = (
        i64::from(result.descriptor.texture.width),
        i64::from(result.descriptor.texture.height),
    );
    if left < 0 || top < 0 || left >= width || top >= height {
        return 0;
    }
    result.pixels.rgba8[usize::try_from((top * width + left) * 4 + 3).expect("index")]
}

fn total_ink(result: &TextRasterResult) -> u64 {
    result
        .pixels
        .rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| u64::from(pixel[3]))
        .sum()
}

fn ink_box(result: &TextRasterResult) -> (i64, i64, i64, i64) {
    let width = i64::from(result.descriptor.texture.width);
    #[allow(clippy::cast_possible_truncation)]
    let (dx, dy) = (
        result.descriptor.layout_x as i64,
        result.descriptor.layout_y as i64,
    );
    let mut bounds = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for (index, pixel) in result.pixels.rgba8.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] > 0 {
            let index = i64::try_from(index).expect("index");
            let (x, y) = (index % width - dx, index / width - dy);
            bounds = (
                bounds.0.min(x),
                bounds.1.min(y),
                bounds.2.max(x),
                bounds.3.max(y),
            );
        }
    }
    bounds
}

#[test]
fn accents_above_the_line_are_drawn_not_cut() {
    let mut rasterizer = fixture();
    for size in [36.0, 54.0, 108.0] {
        for (bare, accented) in [
            ("A", "Ä"),
            ("O", "Ö"),
            ("U", "Ü"),
            ("N", "Ñ"),
            ("E", "É"),
            ("ARGER", "ÄRGER"),
        ] {
            let bare = plain(&mut rasterizer, bare, size, 1.2);
            let marked = plain(&mut rasterizer, accented, size, 1.2);
            assert!(marked.descriptor.is_valid(), "{accented} at {size}");
            assert!(
                total_ink(&marked) > total_ink(&bare),
                "{accented} at {size} px draws no more than its letter"
            );
            // The mark reaches into the margin without moving the box or baseline.
            assert!(ink_box(&marked).1 < 0, "{accented} at {size}");
            assert_eq!(
                marked.descriptor.first_baseline.to_bits(),
                bare.descriptor.first_baseline.to_bits()
            );
            assert_eq!(
                marked.descriptor.layout_height.to_bits(),
                bare.descriptor.layout_height.to_bits()
            );
            assert!(marked.descriptor.ascent > size * 0.8);
        }
    }
}

#[test]
fn tight_lines_keep_every_baseline_and_descender() {
    let mut rasterizer = fixture();
    let loose = total_ink(&plain(&mut rasterizer, "gjpy", 54.0, 2.0));
    for line_height in [0.5, 0.8, 1.0] {
        let tight = plain(&mut rasterizer, "gjpy", 54.0, line_height);
        assert!(tight.descriptor.is_valid(), "line height {line_height}");
        assert_eq!(
            total_ink(&tight),
            loose,
            "line height {line_height} cuts ink"
        );
        let two = plain(&mut rasterizer, "Hg\nHg", 54.0, line_height);
        assert!(two.descriptor.is_valid(), "two lines at {line_height}");
        assert!(two.descriptor.first_baseline <= two.descriptor.layout_height);
    }
}

#[test]
fn loose_lines_centre_their_em_box() {
    let mut rasterizer = fixture();
    let flush = plain(&mut rasterizer, "Hg", 40.0, 1.0);
    let loose = plain(&mut rasterizer, "Hg", 40.0, 1.4);
    assert_eq!(
        loose.descriptor.first_baseline.to_bits(),
        40.0_f32.to_bits()
    );
    assert_eq!(
        flush.descriptor.first_baseline.to_bits(),
        32.0_f32.to_bits()
    );
    assert_eq!(loose.descriptor.layout_height.to_bits(), 56.0_f32.to_bits());
    #[allow(clippy::cast_possible_truncation)]
    let (left, top) = (
        -(flush.descriptor.layout_x as i64),
        -(flush.descriptor.layout_y as i64),
    );
    let (width, height) = (
        i64::from(flush.descriptor.texture.width),
        i64::from(flush.descriptor.texture.height),
    );
    for y in top..top + height {
        for x in left..left + width {
            assert_eq!(
                ink_at(&loose, x, y + 8),
                ink_at(&flush, x, y),
                "({x}, {y}) moved by other than 8 rows"
            );
        }
    }
    assert_eq!(total_ink(&loose), total_ink(&flush));
}

#[test]
fn baselines_are_measured_where_lines_are_drawn() {
    let rasterizer = fixture();
    for (text, line_height) in [("Hg", 1.4), ("Hg\nHg\nHg", 1.4), ("Hg\nHg", 0.8)] {
        let request = TextRasterRequest {
            line_height,
            ..request(text, 40.0)
        };
        let measure = rasterizer.measure(&request).expect("measures");
        let lines = rasterizer.shape(&request).expect("shapes").lines_at(0.0);
        let first = half_leading(40.0, line_height) + 32.0;
        #[allow(clippy::cast_precision_loss)]
        let last = (measure.line_count - 1) as f32 * 40.0 * line_height + first;
        assert!((measure.first_baseline - first).abs() < 1e-4, "{text:?}");
        assert!((measure.last_baseline - last).abs() < 1e-3, "{text:?}");
        assert_eq!(
            lines.first_baseline.to_bits(),
            measure.first_baseline.to_bits()
        );
        assert_eq!(
            lines.last_baseline.to_bits(),
            measure.last_baseline.to_bits()
        );
    }
    let mut rasterizer = rasterizer;
    let raster = rasterizer
        .rasterize(&TextRasterRequest {
            line_height: 1.4,
            ..request("Hg", 40.0)
        })
        .expect("draws");
    assert_eq!(
        raster.descriptor.first_baseline.to_bits(),
        40.0_f32.to_bits()
    );
}

#[test]
fn half_leading_is_zero_up_to_an_em() {
    for line_height in [0.5, 0.8, 1.0] {
        assert_eq!(half_leading(40.0, line_height).to_bits(), 0.0_f32.to_bits());
    }
    assert_eq!(half_leading(20.0, 1.25).to_bits(), 2.5_f32.to_bits());
}

#[test]
fn a_later_glyph_never_erases_an_earlier_one() {
    let mut rasterizer = fixture();
    // Kerning pulls the second glyph over the first.
    for (first, pair) in [("L", "LT"), ("A", "AV"), ("T", "TA"), ("f", "fj")] {
        let alone = plain(&mut rasterizer, first, 48.0, 1.2);
        let together = plain(&mut rasterizer, pair, 48.0, 1.2);
        let (left, top, right, bottom) = ink_box(&alone);
        for y in top..=bottom {
            for x in left..=right {
                assert!(
                    ink_at(&together, x, y) >= ink_at(&alone, x, y),
                    "{pair}: the second glyph erased its first at ({x}, {y})"
                );
            }
        }
    }
    let bet = plain(&mut rasterizer, "\u{5d1}", 48.0, 1.2);
    let with_dagesh = plain(&mut rasterizer, "\u{5d1}\u{5bc}", 48.0, 1.2);
    assert!(total_ink(&with_dagesh) > total_ink(&bet));
}

#[test]
fn marks_sit_where_the_shaper_anchors_them() {
    let mut rasterizer = fixture();
    let base = plain(&mut rasterizer, "X", 100.0, 1.2);
    let marked = plain(&mut rasterizer, "X\u{304}", 100.0, 1.2);
    let (left, top, right, _) = ink_box(&base);
    let mut mark = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for y in -60..160 {
        for x in -60..160 {
            if ink_at(&marked, x, y) > ink_at(&base, x, y) {
                mark = (mark.0.min(x), mark.1.min(y), mark.2.max(x), mark.3.max(y));
            }
        }
    }
    assert!(mark.0 <= mark.2, "the macron is drawn");
    assert!(
        mark.3 < top,
        "the macron rows {}..={} reach the capital's top row {top}",
        mark.1,
        mark.3
    );
    let offset = (mark.0 + mark.2) - (left + right);
    assert!(
        offset.abs() <= 4,
        "the macron is {offset} half-pixels off the capital's centre"
    );
}

fn font(path: &str, family: &str) -> TextFont {
    TextFont {
        family: family.into(),
        bytes: std::fs::read(format!("../../tests/fonts/{path}"))
            .expect("checked-in fixture font")
            .into(),
        face_index: 0,
    }
}

fn hangul() -> TextFont {
    font("Alpha2FixtureHangul.ttf", "Alpha2 Fixture Hangul")
}

fn wrapped(
    rasterizer: &mut TextRasterizer,
    text: &str,
    size: f32,
    max_width: f32,
    align: TextAlign,
) -> Arc<TextRasterResult> {
    rasterizer.clear();
    rasterizer
        .rasterize(&TextRasterRequest {
            max_width,
            align,
            ..request(text, size)
        })
        .unwrap_or_else(|error| panic!("{text:?}: {error}"))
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

/// Compares ink over a layout-box rectangle, reading `b` `down` rows higher.
fn assert_same_ink(
    a: &TextRasterResult,
    b: &TextRasterResult,
    columns: std::ops::Range<i64>,
    rows: std::ops::Range<i64>,
    down: i64,
    what: &str,
) {
    for y in rows {
        for x in columns.clone() {
            assert_eq!(
                ink_at(a, x, y),
                ink_at(b, x, y - down),
                "{what}: ink differs at ({x}, {y})"
            );
        }
    }
}

#[test]
fn registering_a_font_outlines_none_of_its_glyphs() {
    // Registering a large face must not outline every glyph up front.
    let read = || super::OUTLINES_READ.with(std::cell::Cell::get);
    let fixture = font("Alpha2Fixture.ttf", "Alpha2 Fixture");
    let before = read();
    let mut rasterizer = TextRasterizer::empty();
    for _ in 0..10 {
        rasterizer.add_font(fixture.clone()).expect("registers");
    }
    assert_eq!(read(), before, "registering read glyph outlines");
    assert_eq!(rasterizer.font_count(), 10);
    rasterizer.rasterize(&request("Hi", 40.0)).expect("draws");
    let drawn = read() - before;
    assert!(
        (1..=4).contains(&drawn),
        "drawing two letters read {drawn} outlines"
    );
}

#[test]
fn a_wrapped_right_to_left_paragraph_reads_its_lines_top_down() {
    let mut rasterizer = fixture();
    let both = wrapped(&mut rasterizer, "שלום עולם", 40.0, 93.5, TextAlign::Start);
    assert_eq!(both.descriptor.line_count, 2);
    let first = wrapped(&mut rasterizer, "שלום", 40.0, 93.5, TextAlign::Start);
    let second = wrapped(&mut rasterizer, "עולם", 40.0, 93.5, TextAlign::Start);
    assert_same_ink(&both, &first, -12..106, -12..46, 0, "the first line");
    assert_same_ink(&both, &second, -12..106, 46..100, 48, "the second line");
}

#[test]
fn numbers_in_a_right_to_left_line_keep_their_order() {
    let mut rasterizer = fixture();
    // Digits read left to right at the line's left.
    let mixed = plain(&mut rasterizer, "שלום 123", 40.0, 1.2);
    let digits = plain(&mut rasterizer, "123", 40.0, 1.2);
    #[allow(clippy::cast_possible_truncation)]
    let width = digits.descriptor.layout_width.ceil() as i64;
    assert_same_ink(&mixed, &digits, -12..width, -12..48, 0, "the digits");
}

#[test]
fn arabic_in_a_left_to_right_line_joins_as_it_does_alone() {
    let mut rasterizer = fixture();
    let word = "مرحبا";
    let alone = plain(&mut rasterizer, word, 40.0, 1.2);
    let latin = plain(&mut rasterizer, "Hi ", 40.0, 1.2);
    let width = alone
        .descriptor
        .layout_width
        .max(latin.descriptor.layout_width)
        + 2.0;
    let mixed = wrapped(&mut rasterizer, "Hi مرحبا", 40.0, width, TextAlign::Start);
    assert_eq!(mixed.descriptor.line_count, 2);
    #[allow(clippy::cast_possible_truncation)]
    let columns = -12..width as i64 + 12;
    assert_same_ink(&mixed, &alone, columns, 40..100, 48, "the Arabic word");
}

#[test]
fn start_and_end_follow_the_paragraph_direction() {
    let mut rasterizer = fixture();
    for (text, start_is_left) in [("Hello", true), ("שלום", false), ("مرحبا Hi", false)] {
        let start = wrapped(&mut rasterizer, text, 40.0, 400.0, TextAlign::Start);
        let end = wrapped(&mut rasterizer, text, 40.0, 400.0, TextAlign::End);
        let (start_left, _, _, _) = ink_box(&start);
        let (end_left, _, _, _) = ink_box(&end);
        assert_eq!(start_left < end_left, start_is_left, "{text:?}");
    }
}

#[test]
fn lines_break_where_unicode_allows_and_nowhere_else() {
    let mut rasterizer = fixture();
    let glued = plain(&mut rasterizer, "1\u{a0}2", 40.0, 1.2)
        .descriptor
        .layout_width;
    let lines = wrapped(
        &mut rasterizer,
        "a 1\u{a0}2",
        40.0,
        glued + 1.0,
        TextAlign::Start,
    );
    assert_eq!(lines.descriptor.line_count, 2);
    let digits = wrapped(
        &mut rasterizer,
        "1\u{a0}2",
        40.0,
        glued + 1.0,
        TextAlign::Start,
    );
    assert_same_ink(
        &lines,
        &digits,
        -12..80,
        46..100,
        48,
        "NBSP: the second line",
    );
    let word = plain(&mut rasterizer, "bbbbbb", 40.0, 1.2)
        .descriptor
        .layout_width;
    let lines = wrapped(
        &mut rasterizer,
        "aaaa\u{200b}bbbbbb",
        40.0,
        word + 5.0,
        TextAlign::Start,
    );
    assert_eq!(lines.descriptor.line_count, 2);
    let first = wrapped(&mut rasterizer, "aaaa", 40.0, word + 5.0, TextAlign::Start);
    #[allow(clippy::cast_possible_truncation)]
    let columns = -12..word as i64 + 12;
    assert_same_ink(&lines, &first, columns, -12..46, 0, "ZWSP: the first line");
}

#[test]
fn line_and_paragraph_separators_break_and_a_tab_is_a_space() {
    let mut rasterizer = fixture();
    for (text, as_text) in [
        ("a\tb", "a b"),
        ("a\rb", "a\nb"),
        ("ab\r\ncd", "ab\ncd"),
        ("a\u{85}b", "a\nb"),
        ("a\u{2028}b", "a\nb"),
        ("a\u{2029}b", "a\nb"),
        ("a\u{b}b", "a\nb"),
        ("a\u{c}b", "a\nb"),
    ] {
        let drawn = plain(&mut rasterizer, text, 40.0, 1.2);
        let expected = plain(&mut rasterizer, as_text, 40.0, 1.2);
        assert_eq!(drawn, expected, "{text:?} draws as {as_text:?}");
    }
}

#[test]
fn a_word_after_a_space_never_overflows_the_line() {
    let mut rasterizer = fixture();
    // "WW" does not fit after "I ", so it breaks between glyphs.
    let lines = wrapped(&mut rasterizer, "I WW", 100.0, 170.0, TextAlign::Start);
    let (left, _, right, _) = ink_box(&lines);
    assert!(left >= 0 && right < 170, "ink spans {left}..={right}");
    assert_eq!(lines.descriptor.line_count, 3);
}

#[test]
fn replace_takes_each_emoji_whole_and_nothing_else() {
    let mut rasterizer = fixture();
    let mut draw = |text: &str, emoji_policy| {
        rasterizer.clear();
        rasterizer
            .rasterize(&TextRasterRequest {
                emoji_policy,
                ..request(text, 40.0)
            })
            .expect("draws")
    };
    for text in ["\u{2713} Done", "\u{2794}", "\u{2776}"] {
        assert_eq!(
            draw(text, EmojiPolicy::Replace),
            draw(text, EmojiPolicy::Monochrome),
            "{text:?}"
        );
    }
    for (text, replaced) in [
        ("\u{2b50}", "\u{fffd}"),
        ("\u{231a}", "\u{fffd}"),
        ("\u{1f642}", "\u{fffd}"),
        ("\u{1f1f0}\u{1f1f7}", "\u{fffd}"),
        ("\u{1f44d}\u{1f3fd}", "\u{fffd}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", "\u{fffd}"),
        ("\u{2764}\u{fe0f}", "\u{fffd}"),
        ("A\u{1f642}B", "A\u{fffd}B"),
    ] {
        assert_eq!(
            draw(text, EmojiPolicy::Replace),
            draw(replaced, EmojiPolicy::Monochrome),
            "{text:?}"
        );
    }
}

/// Shared emoji corpus; `packages/js/alpha2/test/text-raster.test.mjs` checks the same graphemes.
#[test]
fn replace_follows_the_shared_emoji_corpus() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/cases/emoji-replace-corpus.json"
    );
    let corpus: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("corpus")).expect("JSON");
    for case in corpus["cases"].as_array().expect("cases") {
        let text = case["text"].as_str().expect("text");
        assert_eq!(
            normalize(text, EmojiPolicy::Replace),
            case["replaced"].as_str().expect("replaced"),
            "{}",
            case["name"]
        );
        assert_eq!(
            normalize(text, EmojiPolicy::Monochrome),
            text,
            "{}",
            case["name"]
        );
    }
}

type Change = fn(&mut TextRasterRequest);

fn outline(width: f32) -> TextStroke {
    TextStroke {
        color: [0; 4],
        width,
    }
}

fn background(padding: f32) -> TextBackground {
    TextBackground::padded([0; 4], padding)
}

#[test]
fn requests_outside_the_limits_are_refused() {
    let mut rasterizer = fixture();
    let mut outcome = |change: Change| {
        let mut request = request("a", 40.0);
        change(&mut request);
        rasterizer.clear();
        rasterizer.rasterize(&request).map(|_| ())
    };
    let refused: [(&str, Change); 20] = [
        ("font size NaN", |r| r.font_size = f32::NAN),
        ("font size 0", |r| r.font_size = 0.0),
        ("64 KiB + 1 of text", |r| r.text = "a".repeat(64 * 1024 + 1)),
        ("line height 0", |r| r.line_height = 0.0),
        ("line height 10.1", |r| r.line_height = 10.1),
        ("version 0", |r| r.content_version = 0),
        ("max width NaN", |r| r.max_width = f32::NAN),
        ("max width 16385", |r| r.max_width = 16_385.0),
        ("stroke 0", |r| r.strokes = vec![outline(0.0)]),
        ("stroke NaN", |r| r.strokes = vec![outline(f32::NAN)]),
        ("nine strokes", |r| r.strokes = vec![outline(1.0); 9]),
        ("a gradient with one stop", |r| {
            r.fill = TextFill::Gradient(linear_gradient(vec![stop(0.0, [1.0; 4])]));
        }),
        ("a gradient's stops out of order", |r| {
            r.fill = TextFill::Gradient(linear_gradient(vec![
                stop(0.6, [1.0; 4]),
                stop(0.4, [0.0; 4]),
            ]));
        }),
        ("a radial gradient of no radius", |r| {
            r.fill = TextFill::Gradient(TextGradient {
                kind: TextGradientKind::Radial {
                    center: [0.0, 0.0],
                    radius: 0.0,
                },
                ..linear_gradient(vec![stop(0.0, [1.0; 4]), stop(1.0, [0.0; 4])])
            });
        }),
        ("padding -1", |r| r.background = Some(background(-1.0))),
        ("padding NaN", |r| r.background = Some(background(f32::NAN))),
        ("headroom 0.5", |r| r.advance_headroom = 0.5),
        ("headroom 10.5", |r| r.advance_headroom = 10.5),
        ("headroom NaN", |r| r.advance_headroom = f32::NAN),
        ("pivot 1.5", |r| r.animator_pivot = [0.5, 1.5]),
    ];
    for (what, change) in refused {
        assert_eq!(
            outcome(change),
            Err(TextRasterError::InvalidRequest),
            "{what}"
        );
    }
    let accepted: [(&str, Change); 8] = [
        ("font size 5000", |r| r.font_size = 5_000.0),
        ("64 KiB of text", |r| {
            (r.text, r.font_size, r.max_width) = ("a".repeat(64 * 1024), 1.0, 16_000.0);
        }),
        ("line height 10", |r| r.line_height = 10.0),
        ("stroke 1000", |r| r.strokes = vec![outline(1_000.0)]),
        ("four strokes of 100", |r| {
            r.strokes = vec![outline(100.0); 4];
        }),
        ("a two-stop gradient", |r| {
            r.fill = TextFill::Gradient(linear_gradient(vec![
                stop(0.0, [1.0; 4]),
                stop(1.0, [0.0; 4]),
            ]));
        }),
        ("padding 1000", |r| r.background = Some(background(1_000.0))),
        ("headroom 10", |r| r.advance_headroom = 10.0),
    ];
    for (what, change) in accepted {
        assert_eq!(outcome(change), Ok(()), "{what}");
    }
}

#[test]
fn a_text_past_the_widest_raster_is_too_large() {
    let mut rasterizer = fixture();
    let oversized: [(&str, Change); 9] = [
        ("ten lines at 2048 px", |r| {
            (r.text, r.font_size) = ("a\n".repeat(10), 2_048.0);
        }),
        ("a line 20,000 px wide", |r| {
            (r.text, r.font_size) = ("W".repeat(200), 100.0);
        }),
        ("font size 17,000", |r| r.font_size = 17_000.0),
        ("the largest font size", |r| r.font_size = f32::MAX),
        ("stroke 9000", |r| r.strokes = vec![outline(9_000.0)]),
        ("the widest strokes", |r| {
            r.strokes = vec![outline(f32::MAX); 2];
        }),
        ("padding 9000", |r| r.background = Some(background(9_000.0))),
        ("the largest padding", |r| {
            r.background = Some(background(f32::MAX));
        }),
        ("a box moved 9000 px", |r| {
            r.background = Some(TextBackground {
                offset: [0.0, -9_000.0],
                ..background(4.0)
            });
        }),
    ];
    for (what, change) in oversized {
        let mut request = request("a", 40.0);
        change(&mut request);
        assert_eq!(
            rasterizer.rasterize(&request).err(),
            Some(TextRasterError::TooLarge),
            "{what}"
        );
        assert!(rasterizer.shape(&request).is_ok(), "{what}");
    }
}

#[test]
fn a_stack_without_fonts_or_with_a_broken_one_is_refused() {
    assert_eq!(
        TextRasterizer::new(Vec::new()).err(),
        Some(TextRasterError::NoFonts)
    );
    assert_eq!(
        TextRasterizer::empty().rasterize(&request("a", 40.0)),
        Err(TextRasterError::NoFonts)
    );
    let garbage = TextFont {
        family: "garbage".into(),
        bytes: b"not a font at all".as_slice().into(),
        face_index: 0,
    };
    let past_the_last_face = TextFont {
        face_index: 1,
        ..font("Alpha2Fixture.ttf", "Alpha2 Fixture")
    };
    for broken in [garbage, past_the_last_face] {
        let family = broken.family.clone();
        assert!(
            matches!(
                TextRasterizer::new(vec![broken.clone()]),
                Err(TextRasterError::InvalidFont(_))
            ),
            "{family}"
        );
        let mut rasterizer = fixture();
        assert!(matches!(
            rasterizer.add_font(broken),
            Err(TextRasterError::InvalidFont(_))
        ));
        assert_eq!(rasterizer.font_count(), 1, "a font that fails is not kept");
    }
}

#[test]
fn a_version_is_reused_until_a_font_or_clear_drops_it() {
    let mut rasterizer = fixture();
    let hello = TextRasterRequest {
        content_version: 9,
        ..request("Hello", 40.0)
    };
    let first = rasterizer.rasterize(&hello).expect("draws");
    let world = TextRasterRequest {
        text: "World".into(),
        ..hello.clone()
    };
    assert_eq!(rasterizer.rasterize(&world).expect("cached"), first);
    rasterizer.clear();
    assert_eq!(rasterizer.cache_len(), 0);
    let fresh = rasterizer.rasterize(&world).expect("draws");
    assert_ne!(fresh, first, "clear drops every raster");
    // Adding a font clears the cache, so Hangul is drawn once a font has it.
    let greeting = TextRasterRequest {
        content_version: 10,
        ..request("안녕", 40.0)
    };
    let boxes = rasterizer.rasterize(&greeting).expect("draws");
    rasterizer.add_font(hangul()).expect("registers");
    assert_eq!(rasterizer.cache_len(), 0, "a new font drops every raster");
    assert_ne!(rasterizer.rasterize(&greeting).expect("draws"), boxes);
    rasterizer.invalidate(10);
    assert_eq!(rasterizer.cache_len(), 0);
}

#[test]
fn a_line_of_two_scripts_draws_each_from_the_font_that_has_it() {
    let mut stack =
        TextRasterizer::new(vec![font("Alpha2Fixture.ttf", "Alpha2 Fixture"), hangul()])
            .expect("fonts");
    let mut korean = TextRasterizer::new(vec![hangul()]).expect("font");
    let mut latin = fixture();
    let mixed = plain(&mut stack, "안녕 Hello", 40.0, 1.2);
    let greeting = plain(&mut korean, "안녕", 40.0, 1.2);
    #[allow(clippy::cast_possible_truncation)]
    let width = greeting.descriptor.layout_width.floor() as i64;
    assert_same_ink(&mixed, &greeting, -12..width, -12..48, 0, "the Hangul");
    let boxes = plain(&mut latin, "안녕", 40.0, 1.2);
    assert_ne!(
        total_ink(&greeting),
        total_ink(&boxes),
        "the fixture alone draws .notdef"
    );
    stack.clear();
    let asked = stack
        .rasterize(&TextRasterRequest {
            font_family: Some("alpha2 fixture hangul".into()),
            ..request("안녕 Hello", 40.0)
        })
        .expect("draws");
    assert_eq!(asked, mixed, "neither font has what the other draws");
}

#[test]
fn background_boxes_cost_their_area_not_every_line_at_every_pixel() {
    let mut rasterizer = fixture();
    let request = TextRasterRequest {
        max_width: 400.0,
        background: Some(TextBackground::padded([0, 0, 0, 160], 2.0)),
        ..request(&vec!["a"; 500].join("\n"), 8.0)
    };
    let result = rasterizer.rasterize(&request).expect("draws");
    assert_eq!(result.descriptor.line_count, 500);
    alpha2_scaling_support::assert_linear(
        "background boxes",
        500 / alpha2_scaling_support::GROWTH,
        |lines| {
            (
                fixture(),
                TextRasterRequest {
                    text: vec!["a"; lines].join("\n"),
                    ..request.clone()
                },
            )
        },
        |(rasterizer, request)| {
            rasterizer.rasterize(request).expect("draws");
        },
    );
}

/// Reference per-box, per-pixel background that [`compose`] must match byte for byte.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn background_box_by_box(
    request: &TextRasterRequest,
    pixels: usize,
    width: u32,
    margin: [u32; 2],
    line_boxes: &[(f32, f32, f32, f32)],
) -> Vec<u8> {
    let background = request.background.clone().expect("a background");
    let [margin_x, margin_y] = margin.map(|margin| margin as f32);
    let padding = background.padding[0];
    let mut rgba8 = vec![0_u8; pixels * 4];
    for index in 0..pixels {
        let x = (index % width as usize) as f32;
        let y = (index / width as usize) as f32;
        let covered = line_boxes
            .iter()
            .map(|&(left, line_width, top, height)| {
                let (left, right, top, bottom) = (
                    margin_x + left - padding,
                    margin_x + left + line_width + padding,
                    margin_y + top - padding,
                    margin_y + top + height + padding,
                );
                let across = (right.min(x + 1.0) - left.max(x)).clamp(0.0, 1.0);
                let down = (bottom.min(y + 1.0) - top.max(y)).clamp(0.0, 1.0);
                across * down
            })
            .fold(0.0_f32, f32::max);
        let pixel = over(
            premultiplied([255; 4], 0),
            premultiplied(background.color, (covered * 255.0).round() as u8),
        );
        for (channel, value) in pixel.iter().enumerate() {
            rgba8[index * 4 + channel] = (*value).min(255) as u8;
        }
    }
    rgba8
}

#[test]
fn the_background_is_every_line_box_byte_for_byte() {
    // Boxes apart, touching and overlapping, at fractional edges.
    for (padding, line_height) in [(0.0, 1.2), (2.5, 1.2), (9.75, 1.05), (30.0, 1.0)] {
        let font_size = 21.3;
        let request = TextRasterRequest {
            background: Some(TextBackground::padded([10, 20, 30, 200], padding)),
            line_height,
            ..request("", font_size)
        };
        let advance = font_size * line_height;
        let lines = [
            (3.25, 40.5),
            (0.0, 77.75),
            (12.6, 0.0),
            (5.5, 20.0),
            (0.4, 61.1),
        ];
        let line_boxes = lines
            .iter()
            .enumerate()
            .filter(|(_, (_, width))| *width > 0.0)
            .map(|(line, &(left, width))| {
                #[allow(clippy::cast_precision_loss)]
                (left, width, line as f32 * advance, request.font_size)
            })
            .collect::<Vec<_>>();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let margin = padding.ceil() as u32;
        let width = 90 + 2 * margin;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height = (advance * 5.0).ceil() as u32 + 2 * margin;
        let pixels = (width * height) as usize;
        assert_eq!(
            compose(
                &request,
                &vec![0; pixels],
                None,
                width,
                [margin, margin],
                &line_boxes,
                (&[], &[], None),
                &[],
                &[],
                Vec::new(),
                &RequestLook::of(&request, [90.0, advance * 5.0]),
            )
            .0,
            background_box_by_box(&request, pixels, width, [margin, margin], &line_boxes),
            "padding {padding}, line height {line_height}"
        );
    }
}

/// Rewrites name records in place; `to` must be ASCII of the same length.
fn rename_family(bytes: &[u8], from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut out = bytes.to_vec();
    let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    for (needle, with) in [
        (from.as_bytes().to_vec(), to.as_bytes().to_vec()),
        (utf16(from), utf16(to)),
    ] {
        let mut at = 0;
        while let Some(found) = out[at..].windows(needle.len()).position(|w| w == needle) {
            out[at + found..at + found + needle.len()].copy_from_slice(&with);
            at += found + needle.len();
        }
    }
    out
}

/// The fixture, Noto's `COLRv1` and CBDT emoji, and the COLR test glyphs at U+E000.
fn color_stack() -> TextRasterizer {
    TextRasterizer::new(vec![
        font("Alpha2Fixture.ttf", "Alpha2 Fixture"),
        font("Alpha2FixtureEmojiColr.ttf", "Alpha2 Fixture Emoji Colr"),
        font(
            "Alpha2FixtureEmojiBitmap.ttf",
            "Alpha2 Fixture Emoji Bitmap",
        ),
        font("Alpha2FixtureColor.ttf", "Alpha2 Fixture Color"),
    ])
    .expect("color fixtures")
}

fn pixel_at(result: &TextRasterResult, x: i64, y: i64) -> [u8; 4] {
    #[allow(clippy::cast_possible_truncation)]
    let (left, top) = (
        result.descriptor.layout_x as i64 + x,
        result.descriptor.layout_y as i64 + y,
    );
    let width = i64::from(result.descriptor.texture.width);
    let index = usize::try_from((top * width + left) * 4).expect("inside the texture");
    result.pixels.rgba8[index..index + 4]
        .try_into()
        .expect("four channels")
}

#[test]
fn an_emoji_tries_the_color_fonts_first_and_a_text_request_the_others() {
    let rasterizer = color_stack();
    let order = [0, 1, 2, 3];
    let under = |text: &str, order: &[usize], policy| runs_under(&rasterizer, text, order, policy);
    // A heart is text by default, so stack order decides unless U+FE0E asks for text.
    let (heart, text_heart) = ("\u{2764}", "\u{2764}\u{fe0e}");
    assert_eq!(
        under(heart, &order, EmojiPolicy::Color),
        [(0, heart.into())]
    );
    assert_eq!(
        under(heart, &[1, 0, 2, 3], EmojiPolicy::Color),
        [(1, heart.into())]
    );
    assert_eq!(
        under(text_heart, &[1, 0, 2, 3], EmojiPolicy::Color),
        [(0, text_heart.into())]
    );
    assert_eq!(
        under("\u{2764}\u{fe0f}", &order, EmojiPolicy::Color),
        [(1, "\u{2764}\u{fe0f}".into())]
    );
    assert_eq!(
        under("\u{2764}\u{fe0f}", &order, EmojiPolicy::Monochrome),
        [(0, "\u{2764}\u{fe0f}".into())]
    );
    let emoji = "\u{1f441}\u{fe0f}\u{1f44d}\u{1f3fd}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{1f1f0}\u{1f1f7}1\u{fe0f}\u{20e3}";
    assert_eq!(
        under(&format!("A {emoji}"), &order, EmojiPolicy::Color),
        [(0, "A ".into()), (1, emoji.into())]
    );
    assert_eq!(
        under(emoji, &[2, 0, 1, 3], EmojiPolicy::Color),
        [(2, emoji.into())]
    );
}

#[test]
fn digits_and_spaces_around_an_emoji_come_from_the_first_font() {
    let rasterizer = color_stack();
    let order = [0, 1, 2, 3];
    let under = |text: &str| runs_under(&rasterizer, text, &order, EmojiPolicy::Color);
    let (thumb, keycap) = ("\u{1f44d}", "1\u{fe0f}\u{20e3}");
    assert_eq!(
        under(&format!("{thumb} 11% OFF")),
        [(1, thumb.into()), (0, " 11% OFF".into())]
    );
    assert_eq!(
        under(&format!("11% {thumb} 11 {keycap} 1")),
        [
            (0, "11% ".into()),
            (1, thumb.into()),
            (0, " 11 ".into()),
            (1, keycap.into()),
            (0, " 1".into()),
        ]
    );
    for joiner in ["\u{ad}", "\u{2060}", "\u{200e}"] {
        let joined = format!("{thumb}{joiner}{thumb}");
        assert_eq!(under(&joined), [(1, joined)]);
    }
}

#[test]
fn digits_between_letters_of_a_fallback_font_come_from_the_first_font() {
    let korean = || TextFont {
        family: "Korean".into(),
        bytes: built_fonts::squares_for(&[' ', '(', '1', '2', '\u{2605}', '년', '월']).into(),
        face_index: 0,
    };
    let rasterizer = TextRasterizer::new(vec![
        TextFont {
            family: "Latin".into(),
            bytes: built_fonts::squares_for(&[' ', '(', '1', '2', 'A']).into(),
            face_index: 0,
        },
        korean(),
    ])
    .expect("fonts");
    assert_eq!(
        runs(&rasterizer, "12년 1월 (2월", &[0, 1]),
        [
            (0, "12".into()),
            (1, "년".into()),
            (0, " 1".into()),
            (1, "월".into()),
            (0, " (2".into()),
            (1, "월".into()),
        ]
    );
    assert_eq!(
        runs(&rasterizer, "A\u{2605}A", &[0, 1]),
        [(0, "A".into()), (1, "\u{2605}".into()), (0, "A".into())],
        "a character the first font lacks"
    );
    assert_eq!(
        runs(&rasterizer, "년\u{ad}월\u{200d}년", &[0, 1]),
        [(1, "년\u{ad}월\u{200d}년".into())]
    );
    assert_eq!(
        runs(&rasterizer, "12년 1월", &[1, 0]),
        [(1, "12년 1월".into())]
    );
}

#[test]
fn a_stack_without_color_fonts_keeps_emoji_where_they_fell() {
    let rasterizer = fixture();
    for policy in [EmojiPolicy::Color, EmojiPolicy::Monochrome] {
        assert_eq!(
            runs_under(&rasterizer, "A\u{2764}\u{fe0f}", &[0], policy),
            [(0, "A\u{2764}\u{fe0f}".into())]
        );
    }
}

#[test]
fn a_color_glyph_keeps_its_colors_and_takes_the_text_color_where_asked() {
    let mut rasterizer = color_stack();
    // The test glyph: a red square over x 10..90, y 0..80, an octagon in the text color, and a
    // half-transparent blue bar across y 30..50.
    let mut draw = |color, emoji_policy| {
        rasterizer.clear();
        rasterizer
            .rasterize(&TextRasterRequest {
                fill: TextFill::Solid(color),
                emoji_policy,
                line_height: 1.0,
                ..request("\u{e000}", 100.0)
            })
            .expect("draws")
    };
    let blue = draw([0, 0, 255, 255], EmojiPolicy::Color);
    let green = draw([0, 255, 0, 255], EmojiPolicy::Color);
    let faded = draw([0, 0, 255, 128], EmojiPolicy::Color);
    let monochrome = draw([0, 0, 255, 255], EmojiPolicy::Monochrome);
    assert_eq!(pixel_at(&blue, 12, 2), [255, 0, 0, 255]);
    assert_eq!(pixel_at(&green, 12, 2), [255, 0, 0, 255]);
    assert_eq!(pixel_at(&blue, 50, 15), [0, 0, 255, 255]);
    assert_eq!(pixel_at(&green, 50, 15), [0, 255, 0, 255]);
    assert_eq!(pixel_at(&green, 50, 40), [0, 127, 128, 255]);
    assert_eq!(pixel_at(&faded, 12, 2), [128, 0, 0, 128]);
    assert_eq!(pixel_at(&faded, 50, 15), [0, 0, 128, 128]);
    assert_eq!(pixel_at(&monochrome, 12, 2), [0, 0, 255, 255]);
    assert_eq!(pixel_at(&monochrome, 50, 40), [0, 0, 255, 255]);
}

#[test]
fn an_outline_surrounds_a_color_glyph() {
    let mut rasterizer = color_stack();
    let em = TextRasterRequest {
        line_height: 1.0,
        ..request("\u{e000}", 100.0)
    };
    let plain = rasterizer.rasterize(&em).expect("draws");
    let outlined = rasterizer
        .rasterize(&TextRasterRequest {
            content_version: 2,
            strokes: vec![TextStroke {
                color: [0, 0, 0, 255],
                width: 4.0,
            }],
            ..em.clone()
        })
        .expect("draws");
    assert_eq!(pixel_at(&plain, 7, 40), [0, 0, 0, 0]);
    assert_eq!(pixel_at(&outlined, 7, 40), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&outlined, 12, 2), [255, 0, 0, 255]);
}

#[test]
fn a_small_color_glyph_in_an_8k_box_draws_still_and_animated() {
    let mut rasterizer = color_stack();
    let text = format!("\u{e004}{}.", "\n".repeat(88));
    let big = TextRasterRequest {
        max_width: 7680.0,
        align: TextAlign::Center,
        ..request(&text, 40.0)
    };
    let still = rasterizer.rasterize(&big).expect("draws");
    let texture = &still.descriptor.texture;
    assert!(
        texture.width >= 7680 && texture.height >= 4224,
        "{}x{}",
        texture.width,
        texture.height
    );
    let clusters = rasterizer.layout(&big).expect("lays out").clusters.len();
    let states = vec![
        ClusterState {
            offset: [3.0, 0.0],
            ..ClusterState::IDENTITY
        };
        clusters
    ];
    rasterizer
        .rasterize_animated(
            &TextRasterRequest {
                content_version: 2,
                ..big
            },
            &states,
        )
        .expect("draws animated");
}

#[test]
fn a_bitmap_glyph_fills_its_em_at_any_size() {
    let mut rasterizer = color_stack();
    for (version, size) in [(1, 20.0), (2, 109.0), (3, 300.0)] {
        let result = rasterizer
            .rasterize(&TextRasterRequest {
                content_version: version,
                font_family: Some("Alpha2 Fixture Emoji Bitmap".into()),
                ..request("\u{1f600}", size)
            })
            .expect("draws");
        let (left, top, right, bottom) = ink_box(&result);
        #[allow(clippy::cast_possible_truncation)]
        let em = size as i64;
        assert!(
            (left..=right).contains(&(em / 2)),
            "{size}: {left}..{right}"
        );
        assert!(
            right - left >= em * 3 / 4 && right - left <= em * 5 / 4,
            "{size}: {left}..{right}"
        );
        assert!(
            bottom - top >= em * 3 / 4 && bottom - top <= em * 5 / 4,
            "{size}: {top}..{bottom}"
        );
        let [red, green, blue, alpha] = pixel_at(
            &result,
            i64::midpoint(left, right),
            top + (bottom - top) / 4,
        );
        assert!(
            alpha == 255 && red > 200 && green > 150 && blue < 100,
            "{size}: {red} {green} {blue} {alpha}"
        );
    }
}

/// Asserts the measured ink covers every drawn pixel and is at most `slack` pixels loose.
#[allow(clippy::cast_precision_loss)]
fn assert_ink_fits(label: &str, measure: &TextMeasure, result: &TextRasterResult, slack: f32) {
    let [left, top, right, bottom] = measure.ink.expect("the text draws");
    let (x0, y0, x1, y1) = ink_box(result);
    let (x0, y0, x1, y1) = (x0 as f32, y0 as f32, x1 as f32 + 1.0, y1 as f32 + 1.0);
    assert!(
        left < x0 + 1.0 && top < y0 + 1.0 && right > x1 - 1.0 && bottom > y1 - 1.0,
        "{label}: {:?} misses ink {:?}",
        measure.ink,
        (x0, y0, x1, y1)
    );
    assert!(
        left >= x0 - slack && top >= y0 - slack && right <= x1 + slack && bottom <= y1 + slack,
        "{label}: {:?} is loose around ink {:?}",
        measure.ink,
        (x0, y0, x1, y1)
    );
}

#[test]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn a_measure_holds_the_ink_the_raster_draws_and_no_more() {
    let mut rasterizer = color_stack();
    rasterizer.add_font(hangul()).expect("hangul");
    let outline = Some(TextStroke {
        color: [0, 0, 0, 255],
        width: 6.0,
    });
    let cases = [
        ("round", request("Qgo&@ jy", 64.0)),
        (
            "wrapped",
            TextRasterRequest {
                max_width: 300.0,
                align: TextAlign::Center,
                ..request("Wrapped onto several lines of text", 48.0)
            },
        ),
        (
            "outlined",
            TextRasterRequest {
                strokes: outline.into_iter().collect(),
                stroke_reach: 0.0,
                separate_characters: false,
                picture_pixels: 0,
                split_background: false,
                ..request("Outlined Qg", 56.0)
            },
        ),
        (
            "captioned",
            caption("Boxed and outlined\nsecond line", outline, 1),
        ),
        ("accented", request("\u{c5}\u{e9}\u{1e9e} \u{f1}", 72.0)),
        (
            "right to left",
            TextRasterRequest {
                max_width: 400.0,
                align: TextAlign::End,
                ..request("\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc", 40.0)
            },
        ),
        ("hangul", request("\u{d55c}\u{ae00} text", 50.0)),
        ("colr emoji", request("a\u{2764}\u{fe0f}b", 60.0)),
        (
            "bitmap emoji",
            TextRasterRequest {
                font_family: Some("Alpha2 Fixture Emoji Bitmap".into()),
                ..request("\u{2764}\u{fe0f}", 60.0)
            },
        ),
    ];
    for (label, request) in cases {
        let measure = rasterizer.measure(&request).expect("measures");
        assert_eq!(
            rasterizer.cache_len(),
            0,
            "{label}: measuring caches nothing"
        );
        rasterizer.clear();
        let result = rasterizer.rasterize(&request).expect("draws");
        rasterizer.clear();
        let descriptor = &result.descriptor;
        assert_eq!(
            (measure.box_width, measure.box_height, measure.line_count),
            (
                descriptor.layout_width.ceil() as u32,
                descriptor.layout_height.ceil() as u32,
                descriptor.line_count
            ),
            "{label}"
        );
        assert_eq!(
            measure.decoration_margin,
            request.decoration_margin(),
            "{label}"
        );
        // COLR clip boxes and upscaled bitmaps can extend slightly past the drawn pixels.
        let slack = if label.ends_with("emoji") { 2.0 } else { 1.0 };
        assert_ink_fits(label, &measure, &result, slack);
        let [left, top, right, bottom] = measure.content;
        assert!(
            left <= right && top <= bottom,
            "{label}: {:?}",
            measure.content
        );
    }
}

#[test]
fn content_follows_the_advances_and_ink_the_glyphs() {
    let rasterizer = fixture();
    let short = rasterizer.measure(&request("ace", 64.0)).expect("measures");
    let tall = rasterizer.measure(&request("agj", 64.0)).expect("measures");
    assert_eq!(
        [short.content[1], short.content[3]],
        [tall.content[1], tall.content[3]]
    );
    assert_eq!(short.content[0], 0.0);
    let [_, short_top, _, short_bottom] = short.ink.expect("ink");
    let [_, tall_top, _, tall_bottom] = tall.ink.expect("ink");
    assert!(tall_bottom > short_bottom + 8.0 && tall_top < short_top);
    let centred = rasterizer
        .measure(&TextRasterRequest {
            max_width: 1_000.0,
            align: TextAlign::Center,
            ..request("ace", 64.0)
        })
        .expect("measures");
    let width = short.content[2] - short.content[0];
    assert_eq!(centred.box_width, 1_000);
    assert!((centred.content[0] - (1_000.0 - width) / 2.0).abs() < 1e-3);
    let blank = rasterizer.measure(&request("   ", 64.0)).expect("measures");
    assert_eq!(blank.ink, None);
    assert_eq!(blank.content[0], blank.content[2]);
}

#[test]
fn a_measure_refuses_what_a_raster_refuses() {
    assert_eq!(
        TextRasterizer::empty().measure(&request("a", 10.0)),
        Err(TextRasterError::NoFonts)
    );
    assert_eq!(
        fixture().measure(&request("a", f32::NAN)),
        Err(TextRasterError::InvalidRequest)
    );
}

#[test]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn shaped_lines_break_as_the_rasterizer_breaks_them() {
    let mut rasterizer = color_stack();
    rasterizer.add_font(hangul()).expect("hangul");
    let cases = [
        request("Qgo&@ jy", 64.0),
        TextRasterRequest {
            max_width: 300.0,
            align: TextAlign::Center,
            ..request("Wrapped onto several lines of text", 48.0)
        },
        TextRasterRequest {
            max_width: 400.0,
            ..request(
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc \u{5e9}\u{5dc}\u{5d5}\u{5dd}",
                40.0,
            )
        },
        TextRasterRequest {
            max_width: 120.0,
            ..request(
                "\u{d55c}\u{ae00} text \u{d55c}\u{ae00}\u{d55c}\u{ae00}",
                50.0,
            )
        },
        request("a\u{2764}\u{fe0f}b", 60.0),
        request("blank lines\n\nkept\n\n\n", 30.0),
        TextRasterRequest {
            line_height: 0.6,
            max_width: 90.0,
            ..request("tight lines wrap here", 30.0)
        },
        TextRasterRequest {
            max_width: 40.0,
            ..request("Supercalifragilistic", 30.0)
        },
    ];
    for request in cases {
        let measure = rasterizer.measure(&request).expect("measures");
        let lines = rasterizer
            .shape(&request)
            .expect("shapes")
            .lines_at(request.max_width);
        assert_eq!(lines.line_count, measure.line_count, "{:?}", request.text);
        assert_eq!(
            lines.height.max(1.0).ceil() as u32,
            measure.box_height,
            "{:?}",
            request.text
        );
    }
}

#[test]
fn min_content_is_the_widest_run_between_opportunities() {
    let clusters = |text: &str| {
        let characters = text.chars().collect::<Vec<_>>();
        characters
            .iter()
            .enumerate()
            .map(|(index, &character)| Cluster {
                glyphs: index..index + 1,
                start: index,
                width: if character == 'W' { 25.0 } else { 10.0 },
                spacing: 0.0,
                hangs: character == ' ',
                break_before: index > 0 && characters[index - 1] == ' ',
                hyphen_advance: 0.0,
                size: 10.0,
                look: 0,
            })
            .collect::<Vec<_>>()
    };
    let shaped = |paragraphs: &[&str]| ShapedText {
        paragraphs: paragraphs.iter().map(|text| clusters(text)).collect(),
        font_size: 10.0,
        line_height: 1.2,
    };
    let text = shaped(&["I WW  "]);
    assert_eq!(text.min_content_width(), 50.0);
    assert_eq!(text.max_content_width(), 70.0);
    assert_eq!(text.lines_at(0.0).line_count, 1);
    assert_eq!(text.lines_at(70.0).line_count, 1);
    assert_eq!(text.lines_at(50.0).line_count, 2);
    assert_eq!(text.lines_at(50.0).widest, 50.0);
    let text = shaped(&["aa", "aaaa a", ""]);
    assert_eq!(text.max_content_width(), 60.0);
    assert_eq!(text.min_content_width(), 40.0);
    let lines = text.lines_at(0.0);
    assert_eq!(lines.line_count, 2);
    assert_eq!(lines.height, 24.0);
}

#[test]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn text_at_its_max_content_width_never_wraps() {
    let rasterizer = fixture();
    for text in [
        "Ada Lovelace",
        "Wrote the first published algorithm for a machine, 1843",
        "a b",
        "two\nparagraphs here",
    ] {
        let request = request(text, 37.3);
        let shaped = rasterizer.shape(&request).expect("shapes");
        let unwrapped = shaped.lines_at(0.0);
        let at_max = shaped.lines_at(shaped.max_content_width() + 1.0 / 64.0);
        assert_eq!(at_max.line_count, unwrapped.line_count, "{text}");
        let measure = rasterizer.measure(&request).expect("measures");
        assert_eq!(
            shaped.max_content_width().max(1.0).ceil() as u32,
            measure.box_width,
            "{text}"
        );
        let at_min = shaped.lines_at(shaped.min_content_width() + 1.0 / 64.0);
        assert!(
            at_min.widest <= shaped.min_content_width() + 1.0 / 64.0,
            "{text}"
        );
    }
    assert_eq!(
        TextRasterizer::empty().shape(&request("a", 10.0)).err(),
        Some(TextRasterError::NoFonts)
    );
    assert_eq!(
        rasterizer.shape(&request("a", f32::NAN)).err(),
        Some(TextRasterError::InvalidRequest)
    );
}

fn spaced(text: &str, size: f32, letter_spacing: f32) -> TextRasterRequest {
    TextRasterRequest {
        letter_spacing,
        ..request(text, size)
    }
}

fn line_width(rasterizer: &TextRasterizer, request: &TextRasterRequest) -> f32 {
    let measure = rasterizer.measure(request).expect("measures");
    measure.content[2] - measure.content[0]
}

#[test]
fn letter_spacing_widens_a_line_between_its_clusters() {
    let rasterizer = fixture();
    let plain = line_width(&rasterizer, &spaced("abcd", 40.0, 0.0));
    let wide = line_width(&rasterizer, &spaced("abcd", 40.0, 5.0));
    let tight = line_width(&rasterizer, &spaced("abcd", 40.0, -4.0));
    assert!((wide - plain - 15.0).abs() < 1e-3, "{plain} -> {wide}");
    assert!((plain - tight - 12.0).abs() < 1e-3, "{plain} -> {tight}");
    let words = line_width(&rasterizer, &spaced("ab cd", 40.0, 5.0))
        - line_width(&rasterizer, &spaced("ab cd", 40.0, 0.0));
    assert!((words - 20.0).abs() < 1e-3, "{words}");
    let shaped = rasterizer
        .shape(&spaced("abcd", 40.0, 5.0))
        .expect("shapes");
    assert!((shaped.max_content_width() - wide).abs() < 1e-3);
    assert!((shaped.lines_at(0.0).widest - wide).abs() < 1e-3);
}

#[test]
fn letter_spacing_breaks_lines_earlier() {
    let rasterizer = fixture();
    let fits = line_width(&rasterizer, &spaced("aa aa", 40.0, 0.0)) + 0.5;
    let at = |letter_spacing: f32| {
        rasterizer
            .measure(&TextRasterRequest {
                max_width: fits,
                ..spaced("aa aa", 40.0, letter_spacing)
            })
            .expect("measures")
            .line_count
    };
    assert_eq!(at(0.0), 1);
    assert_eq!(at(2.0), 2);
    let spaced_width = line_width(&rasterizer, &spaced("aa aa", 40.0, 2.0));
    let exact = rasterizer
        .measure(&TextRasterRequest {
            max_width: spaced_width + 0.01,
            ..spaced("aa aa", 40.0, 2.0)
        })
        .expect("measures");
    assert_eq!(exact.line_count, 1);
}

fn glyph_count(rasterizer: &TextRasterizer, text: &str, letter_spacing: f32) -> usize {
    let faces = Faces::new(&rasterizer.fonts, 400).expect("faces");
    let bidi = ParagraphBidiInfo::new(text, None);
    shape_paragraph(
        &faces,
        text,
        &bidi,
        &runs::Shaping::new(
            vec![runs::Look::of_request(&TextRasterRequest {
                letter_spacing,
                ..request(text, 40.0)
            })],
            vec![vec![0]],
            Vec::new(),
        ),
        &[ShapeSegment {
            range: 0..text.len(),
            look: 0,
        }],
        EmojiPolicy::Color,
    )
    .len()
}

#[test]
fn letter_spacing_turns_optional_ligatures_off() {
    let rasterizer = fixture();
    assert_eq!(
        glyph_count(&rasterizer, "fi", 0.0),
        1,
        "the fixture joins fi into one ligature glyph"
    );
    assert_eq!(glyph_count(&rasterizer, "fi", 2.0), 2);
    assert_eq!(glyph_count(&rasterizer, "fi", -2.0), 2);
}

#[test]
fn rtl_letter_spacing_stays_between_clusters() {
    let rasterizer = fixture();
    let ink = |letter_spacing: f32| {
        rasterizer
            .measure(&TextRasterRequest {
                max_width: 400.0,
                ..spaced("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", 40.0, letter_spacing)
            })
            .expect("measures")
            .ink
            .expect("ink")
    };
    let (plain, wide) = (ink(0.0), ink(6.0));
    // Start is the right side of an RTL line, so the gaps open to the left.
    assert!((wide[2] - plain[2]).abs() < 1e-3, "{plain:?} {wide:?}");
    assert!(
        (plain[0] - wide[0] - 18.0).abs() < 1e-3,
        "{plain:?} {wide:?}"
    );
}

#[test]
fn cursive_scripts_take_no_letter_spacing() {
    let rasterizer = fixture();
    // As browsers do, Arabic letters get no letter spacing; spaces between them do.
    let arabic = "\u{633}\u{644}\u{627}\u{645}";
    assert_eq!(
        line_width(&rasterizer, &spaced(arabic, 40.0, 8.0)).to_bits(),
        line_width(&rasterizer, &spaced(arabic, 40.0, 0.0)).to_bits()
    );
    let apart = "\u{633} \u{644} \u{627} \u{645}";
    let grown = line_width(&rasterizer, &spaced(apart, 40.0, 8.0))
        - line_width(&rasterizer, &spaced(apart, 40.0, 0.0));
    assert!((grown - 24.0).abs() < 1e-3, "{grown}");
}

#[test]
fn letter_spacing_is_held_to_its_range_of_font_sizes() {
    let mut rasterizer = fixture();
    for letter_spacing in [-20.0, 0.0, 40.0] {
        assert!(
            rasterizer
                .rasterize(&spaced("a", 40.0, letter_spacing))
                .is_ok()
        );
    }
    for letter_spacing in [-20.5, 40.5, f32::NAN, f32::INFINITY] {
        assert_eq!(
            rasterizer
                .measure(&spaced("a", 40.0, letter_spacing))
                .expect_err("out of range"),
            TextRasterError::InvalidRequest
        );
    }
}

#[test]
fn css_weight_order() {
    let faces = [(300, 300), (400, 400), (700, 700)];
    let order = |desired| {
        weight_order(&faces, desired)
            .into_iter()
            .map(|index| faces[index].0)
            .collect::<Vec<_>>()
    };
    assert_eq!(order(100), [300, 400, 700]);
    assert_eq!(order(300), [300, 400, 700]);
    assert_eq!(order(350), [300, 400, 700]);
    assert_eq!(order(400), [400, 300, 700]);
    assert_eq!(order(450), [400, 300, 700]);
    assert_eq!(order(500), [400, 300, 700]);
    assert_eq!(order(600), [700, 400, 300]);
    assert_eq!(order(900), [700, 400, 300]);
    assert_eq!(weight_order(&[(400, 400), (700, 700)], 600), [1, 0]);
    assert_eq!(weight_order(&[(300, 300)], 400), [0]);
    assert_eq!(
        weight_order(&[(450, 450), (480, 480), (520, 520)], 420),
        [0, 1, 2]
    );
    assert_eq!(weight_order(&[(400, 400), (100, 900)], 650), [1, 0]);
    assert_eq!(weight_order(&[(700, 700), (700, 700)], 700), [0, 1]);
}

fn weight_fixture(file: &str, faces: &[u32]) -> TextRasterizer {
    let bytes: Arc<[u8]> = std::fs::read(format!("../../tests/fonts/{file}"))
        .expect("weight fixture")
        .into();
    TextRasterizer::new(
        faces
            .iter()
            .map(|&face_index| TextFont {
                family: file.into(),
                bytes: Arc::clone(&bytes),
                face_index,
            })
            .collect(),
    )
    .expect("fonts")
}

fn weighted(
    rasterizer: &mut TextRasterizer,
    text: &str,
    font_weight: u16,
) -> Arc<TextRasterResult> {
    rasterizer.clear();
    rasterizer
        .rasterize(&TextRasterRequest {
            font_weight,
            ..request(text, 50.0)
        })
        .expect("draws")
}

#[test]
fn a_variable_face_draws_at_the_weight_held_to_its_axis() {
    let mut rasterizer = weight_fixture("Alpha2FixtureVariable.ttf", &[0]);
    let regular = weighted(&mut rasterizer, "HI", 400);
    let bold = weighted(&mut rasterizer, "HI", 700);
    let light = weighted(&mut rasterizer, "HI", 200);
    assert!(total_ink(&bold) > total_ink(&regular));
    assert!(total_ink(&light) < total_ink(&regular));
    let heaviest = weighted(&mut rasterizer, "HI", 900);
    assert_eq!(
        weighted(&mut rasterizer, "HI", 1000).pixels,
        heaviest.pixels
    );
    assert_eq!(
        weighted(&mut rasterizer, "HI", 1).pixels,
        weighted(&mut rasterizer, "HI", 100).pixels
    );
    // At 50 px a 1000-unit em is 20 units a pixel, so an "I" stem is 5 px at 400 and 13 at 900.
    let stem = |result: &TextRasterResult| {
        let (left, top, right, bottom) = ink_box(result);
        let row = i64::midpoint(top, bottom);
        let coverage: u32 = (left..=right)
            .map(|x| u32::from(ink_at(result, x, row)))
            .sum();
        f64::from(coverage) / 255.0
    };
    let regular = stem(&weighted(&mut rasterizer, "I", 400));
    let heaviest = stem(&weighted(&mut rasterizer, "I", 900));
    assert!((regular - 5.0).abs() < 0.1, "{regular}");
    assert!((heaviest - 13.0).abs() < 0.1, "{heaviest}");
}

#[test]
fn a_weight_picks_its_face_of_a_family() {
    let mut pair = weight_fixture("Alpha2FixturePair.ttc", &[0, 1]);
    let mut bold_only = weight_fixture("Alpha2FixturePair.ttc", &[1]);
    let mut regular_only = weight_fixture("Alpha2FixturePair.ttc", &[0]);
    assert_eq!(
        weighted(&mut pair, "HI", 700).pixels,
        weighted(&mut bold_only, "HI", 700).pixels
    );
    assert_eq!(
        weighted(&mut pair, "HI", 400).pixels,
        weighted(&mut regular_only, "HI", 400).pixels
    );
    assert_eq!(
        weighted(&mut pair, "HI", 600).pixels,
        weighted(&mut bold_only, "HI", 600).pixels
    );
    assert_eq!(
        weighted(&mut pair, "HI", 300).pixels,
        weighted(&mut regular_only, "HI", 300).pixels
    );
    assert_eq!(
        weighted(&mut pair, "HI", 1000).pixels,
        weighted(&mut bold_only, "HI", 700).pixels
    );
    let mut reversed = weight_fixture("Alpha2FixturePair.ttc", &[1, 0]);
    assert_eq!(
        weighted(&mut reversed, "HI", 400).pixels,
        weighted(&mut regular_only, "HI", 400).pixels
    );
    assert_eq!(
        face_count(&std::fs::read("../../tests/fonts/Alpha2FixturePair.ttc").expect("pair")),
        2
    );
    assert_eq!(
        face_count(&std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture")),
        1
    );
}

#[test]
fn a_weight_outside_one_to_a_thousand_is_refused() {
    let rasterizer = fixture();
    for font_weight in [0, 1001] {
        assert_eq!(
            rasterizer
                .measure(&TextRasterRequest {
                    font_weight,
                    ..request("a", 20.0)
                })
                .expect_err("out of range"),
            TextRasterError::InvalidRequest
        );
    }
}

fn linear_gradient(stops: Vec<TextGradientStop>) -> TextGradient {
    TextGradient {
        kind: TextGradientKind::Linear {
            start: [0.0, 0.0],
            end: [1.0, 0.0],
        },
        stops,
        spread: TextSpread::Pad,
    }
}

fn stop(offset: f32, color: [f32; 4]) -> TextGradientStop {
    TextGradientStop { offset, color }
}

/// Parses a pinned `fill` (byte color or gradient object) as `WasmTextRasterizer` does.
#[allow(clippy::cast_possible_truncation)]
fn fill(value: &serde_json::Value) -> TextFill {
    let point = |value: &serde_json::Value| -> [f32; 2] {
        let pair = value.as_array().expect("point");
        [0, 1].map(|index| pair[index].as_f64().expect("coordinate") as f32)
    };
    if let Some(channels) = value.as_array() {
        return TextFill::Solid(std::array::from_fn(|index| {
            u8::try_from(channels[index].as_u64().expect("u8")).expect("u8")
        }));
    }
    let kind = match value["type"].as_str().expect("gradient type") {
        "linear" => TextGradientKind::Linear {
            start: point(&value["start"]),
            end: point(&value["end"]),
        },
        "radial" => TextGradientKind::Radial {
            center: point(&value["center"]),
            radius: value["radius"].as_f64().expect("radius") as f32,
        },
        _ => TextGradientKind::Conic {
            center: point(&value["center"]),
            angle: value["angle"].as_f64().unwrap_or(0.0) as f32,
        },
    };
    TextFill::Gradient(TextGradient {
        kind,
        stops: value["stops"]
            .as_array()
            .expect("stops")
            .iter()
            .map(|stop| TextGradientStop {
                offset: stop["offset"].as_f64().expect("offset") as f32,
                color: {
                    let channels = stop["color"].as_array().expect("color");
                    std::array::from_fn(|index| channels[index].as_f64().expect("component") as f32)
                },
            })
            .collect(),
        spread: match value["spread"].as_str() {
            Some("repeat") => TextSpread::Repeat,
            Some("reflect") => TextSpread::Reflect,
            _ => TextSpread::Pad,
        },
    })
}

#[test]
fn strokes_stack_outward_in_list_order() {
    let mut rasterizer = fixture();
    let (inner, outer) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    let result = rasterizer
        .rasterize(&TextRasterRequest {
            strokes: vec![
                TextStroke {
                    color: inner,
                    width: 3.0,
                },
                TextStroke {
                    color: outer,
                    width: 3.0,
                },
            ],
            line_height: 1.0,
            ..request("I", 60.0)
        })
        .expect("draws");
    let y = 30;
    let stem = (0..60)
        .find(|&x| pixel_at(&result, x, y) == [255, 255, 255, 255])
        .expect("the stem");
    assert_eq!(pixel_at(&result, stem - 2, y), inner);
    assert_eq!(pixel_at(&result, stem - 5, y), outer);
    assert_eq!(pixel_at(&result, stem - 8, y), [0, 0, 0, 0]);
}

#[test]
fn stroke_widths_accumulate() {
    let mut rasterizer = fixture();
    let ink = |rasterizer: &mut TextRasterizer, strokes: Vec<TextStroke>| {
        rasterizer.clear();
        let measure = rasterizer
            .measure(&TextRasterRequest {
                strokes,
                ..request("Ink", 40.0)
            })
            .expect("measures");
        measure.ink.expect("ink")
    };
    let band = |width| TextStroke {
        color: [0, 0, 0, 255],
        width,
    };
    let bare = ink(&mut rasterizer, Vec::new());
    let two = ink(&mut rasterizer, vec![band(2.0), band(3.5)]);
    let one = ink(&mut rasterizer, vec![band(5.5)]);
    assert_eq!(two, one);
    assert!((bare[0] - two[0] - 6.5).abs() < 1e-4, "{bare:?} {two:?}");
}

#[test]
fn one_stroke_of_the_whole_extent_is_the_outline_band() {
    let mut rasterizer = fixture();
    let black = [0, 0, 0, 255];
    let draw = |rasterizer: &mut TextRasterizer, strokes: Vec<TextStroke>, version| {
        rasterizer
            .rasterize(&TextRasterRequest {
                strokes,
                content_version: version,
                ..request("Band", 36.0)
            })
            .expect("draws")
    };
    let band = |width| TextStroke {
        color: black,
        width,
    };
    let four = draw(&mut rasterizer, vec![band(4.0); 4], 1);
    let one = draw(&mut rasterizer, vec![band(16.0)], 2);
    assert_eq!(four.pixels.rgba8, one.pixels.rgba8);
}

#[test]
fn a_linear_fill_meets_its_stops_at_the_box_edges() {
    let mut rasterizer = fixture();
    let width = 300.0;
    let result = rasterizer
        .rasterize(&TextRasterRequest {
            fill: TextFill::Gradient(TextGradient {
                kind: TextGradientKind::Linear {
                    start: [0.0, 0.0],
                    end: [1.0, 0.0],
                },
                stops: vec![
                    stop(0.0, [1.0, 0.0, 0.0, 1.0]),
                    stop(1.0, [0.0, 0.0, 1.0, 1.0]),
                ],
                spread: TextSpread::Pad,
            }),
            max_width: width,
            line_height: 1.0,
            ..request("IIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII", 60.0)
        })
        .expect("draws");
    let row = 30;
    let opaque = (0..300)
        .filter(|&x| pixel_at(&result, x, row)[3] == 255)
        .collect::<Vec<_>>();
    let (first, last) = (opaque[0], opaque[opaque.len() - 1]);
    let left = pixel_at(&result, first, row);
    let right = pixel_at(&result, last, row);
    assert!(left[0] > 230 && left[2] < 100, "{left:?} at {first}");
    assert!(right[2] > 230 && right[0] < 100, "{right:?} at {last}");
    let (mut red, mut blue) = (256, 0);
    for &x in &opaque {
        let [r, _, b, _] = pixel_at(&result, x, row);
        assert!(u16::from(r) <= red && u16::from(b) >= blue, "at {x}");
        (red, blue) = (u16::from(r), u16::from(b));
    }
    let middle = opaque[opaque.len() / 2];
    let mid = pixel_at(&result, middle, row);
    assert!(mid[0] > 100 && mid[2] > 100, "{mid:?} at {middle}");
}

#[test]
fn a_radial_fill_is_centred_on_the_box() {
    let mut rasterizer = fixture();
    let size = 120.0;
    let result = rasterizer
        .rasterize(&TextRasterRequest {
            fill: TextFill::Gradient(TextGradient {
                kind: TextGradientKind::Radial {
                    center: [0.5, 0.5],
                    radius: 0.5,
                },
                stops: vec![
                    stop(0.0, [1.0, 1.0, 1.0, 1.0]),
                    stop(1.0, [0.0, 0.0, 0.0, 1.0]),
                ],
                spread: TextSpread::Pad,
            }),
            max_width: size,
            line_height: 1.0,
            align: TextAlign::Center,
            ..request("I", size)
        })
        .expect("draws");
    let column = (0..120)
        .find(|&x| pixel_at(&result, x, 60)[3] == 255)
        .expect("the stem")
        + 2;
    let centre = pixel_at(&result, column, 60)[0];
    let upper = pixel_at(&result, column, 29)[0];
    let lower = pixel_at(&result, column, 90)[0];
    assert!(centre > upper && centre > lower, "{centre} {upper} {lower}");
    assert!(upper.abs_diff(lower) <= 1, "{upper} {lower}");
}

#[test]
fn a_split_background_and_glyph_plane_over_each_other_equal_the_joined_raster() {
    let mut rasterizer = fixture();
    let looked = TextRasterRequest {
        background: Some(TextBackground::padded([20, 40, 60, 180], 5.0)),
        strokes: vec![TextStroke {
            color: [0, 0, 0, 255],
            width: 2.0,
        }],
        fill: TextFill::Solid([250, 240, 200, 230]),
        ..request("Boxed\ntext", 30.0)
    };
    let joined = rasterizer.rasterize(&looked).expect("draws");
    assert!(joined.background.is_none());
    let split = rasterizer
        .rasterize(&TextRasterRequest {
            split_background: true,
            content_version: 2,
            ..looked.clone()
        })
        .expect("draws");
    let background = split.background.as_ref().expect("a background plane");
    assert_eq!(background.len(), joined.pixels.rgba8.len());
    // Recombined planes may differ from the joined raster by one code from rounding.
    for ((glyph, boxed), whole) in split
        .pixels
        .rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .zip(background.as_chunks::<4>().0)
        .zip(joined.pixels.rgba8.as_chunks::<4>().0)
    {
        let over = over(glyph.map(u32::from), boxed.map(u32::from));
        for channel in 0..4 {
            assert!(
                over[channel].abs_diff(u32::from(whole[channel])) <= 1,
                "{glyph:?} over {boxed:?} is {over:?}, joined {whole:?}"
            );
        }
    }
    let bare = rasterizer
        .rasterize(&TextRasterRequest {
            background: None,
            split_background: true,
            content_version: 3,
            ..looked
        })
        .expect("draws");
    assert!(bare.background.is_none());
}

fn identity_states(rasterizer: &TextRasterizer, request: &TextRasterRequest) -> Vec<ClusterState> {
    let layout = rasterizer.layout(request).expect("lays out");
    vec![ClusterState::IDENTITY; layout.clusters.len()]
}

fn ink_span(result: &TextRasterResult, y: i64) -> Option<(i64, i64)> {
    #[allow(clippy::cast_possible_truncation)]
    let left = -(result.descriptor.layout_x as i64);
    let width = i64::from(result.descriptor.texture.width);
    let inked = (left..left + width)
        .filter(|&x| pixel_at(result, x, y)[3] > 0)
        .collect::<Vec<_>>();
    Some((*inked.first()?, *inked.last()?))
}

#[test]
fn a_layout_names_each_cluster_its_word_and_line() {
    let rasterizer = fixture();
    let layout = rasterizer
        .layout(&TextRasterRequest {
            max_width: 140.0,
            ..request("one two, three\nfour", 20.0)
        })
        .expect("lays out");
    let text = "one two, three\nfour";
    let cluster = |byte: usize| {
        layout
            .clusters
            .iter()
            .find(|cluster| cluster.bytes.start == byte)
            .expect("a cluster")
    };
    assert_eq!(&text[cluster(4).bytes.clone()], "t");
    assert_eq!(cluster(0).word, Some(0));
    assert_eq!(cluster(4).word, Some(1));
    assert_eq!(cluster(7).word, None);
    assert!(cluster(3).is_space && !cluster(4).is_space);
    assert_eq!(cluster(9).word, Some(2));
    assert_eq!(cluster(15).word, Some(3));
    assert_eq!(
        cluster(15).line,
        u32::try_from(layout.lines.len() - 1).expect("lines")
    );
    assert!(layout.lines.len() >= 2);
    assert!(cluster(1).x > cluster(0).x && cluster(1).advance > 0.0);
}

#[test]
fn identity_states_raster_the_static_bytes() {
    let mut rasterizer = fixture();
    let looked = TextRasterRequest {
        strokes: vec![
            TextStroke {
                color: [0, 0, 0, 255],
                width: 2.0,
            },
            TextStroke {
                color: [200, 40, 40, 255],
                width: 1.5,
            },
        ],
        background: Some(TextBackground::padded([20, 40, 60, 160], 4.0)),
        ..request("Static\nbytes", 28.0)
    };
    let plain = rasterizer.rasterize(&looked).expect("draws");
    rasterizer.clear();
    let states = identity_states(&rasterizer, &looked);
    let animated = rasterizer
        .rasterize_animated(&looked, &states)
        .expect("draws");
    assert_eq!(animated.pixels.rgba8, plain.pixels.rgba8);
    assert_eq!(animated.descriptor, plain.descriptor);
    assert_eq!(
        rasterizer.rasterize_animated(&looked, &states[1..]),
        Err(TextRasterError::InvalidRequest)
    );
}

#[test]
fn a_tile_reused_from_the_cache_draws_what_a_fresh_tile_draws() {
    let turned = |rasterizer: &TextRasterizer, request: &TextRasterRequest, dx: f32| {
        let mut states = identity_states(rasterizer, request);
        for state in &mut states {
            state.rotation = 0.3;
            state.scale = [1.7, 1.7];
            state.offset = [dx, 0.0];
        }
        states
    };
    let first = request("Cache", 40.0);
    let moved = TextRasterRequest {
        content_version: 2,
        ..first.clone()
    };
    let mut warm = fixture();
    let states = turned(&warm, &first, 0.0);
    warm.rasterize_animated(&first, &states).expect("draws");
    let states = turned(&warm, &moved, 3.0);
    let reused = warm.rasterize_animated(&moved, &states).expect("draws");
    let mut cold = fixture();
    let fresh = cold.rasterize_animated(&moved, &states).expect("draws");
    assert_eq!(reused.pixels.rgba8, fresh.pixels.rgba8);
    assert_eq!(reused.descriptor, fresh.descriptor);
}

#[test]
fn animated_letters_past_the_memory_of_their_picture_are_refused() {
    let mut rasterizer = fixture();
    let caption = TextRasterRequest {
        strokes: vec![TextStroke {
            color: [0, 0, 0, 255],
            width: 2.0,
        }],
        ..request("Twenty char caption.", 300.0)
    };
    let mut states = identity_states(&rasterizer, &caption);
    for state in &mut states {
        state.scale = [10.0, 10.0];
    }
    assert!(matches!(
        rasterizer.rasterize_animated(&caption, &states).map(drop),
        Err(TextRasterError::LettersTooLarge { .. })
    ));
}

#[test]
fn a_cluster_scaled_past_the_limit_is_an_invalid_request() {
    let mut rasterizer = fixture();
    let caption = request("Scaled", 20.0);
    for scale in [[11.0, 1.0], [1.0, 1.0e8], [-1.0, 1.0], [f32::NAN, 1.0]] {
        let mut states = identity_states(&rasterizer, &caption);
        states[0].scale = scale;
        assert_eq!(
            rasterizer.rasterize_animated(&caption, &states).map(drop),
            Err(TextRasterError::InvalidRequest),
            "{scale:?}"
        );
    }
    let mut states = identity_states(&rasterizer, &caption);
    states[0].scale = [MAX_CLUSTER_SCALE, MAX_CLUSTER_SCALE];
    assert!(rasterizer.rasterize_animated(&caption, &states).is_ok());
}

#[test]
fn tracking_shifts_later_clusters_without_rewrapping() {
    let mut rasterizer = fixture();
    let start = request("IIII", 40.0);
    let mut states = identity_states(&rasterizer, &start);
    let plain = rasterizer.rasterize(&start).expect("draws");
    for state in &mut states {
        state.tracking = 10.0;
    }
    let tracked = rasterizer
        .rasterize_animated(
            &TextRasterRequest {
                content_version: 2,
                ..start.clone()
            },
            &states,
        )
        .expect("draws");
    let (plain_left, plain_right) = ink_span(&plain, 20).expect("ink");
    let (left, right) = ink_span(&tracked, 20).expect("ink");
    assert_eq!(left, plain_left);
    assert_eq!(right, plain_right + 30);
    assert_eq!(tracked.descriptor.line_count, 1);
    assert_eq!(
        tracked.descriptor.layout_width,
        plain.descriptor.layout_width
    );
}

#[test]
fn a_centred_line_recentres_as_it_tracks() {
    let mut rasterizer = fixture();
    let centred = TextRasterRequest {
        max_width: 300.0,
        align: TextAlign::Center,
        ..request("IIII", 40.0)
    };
    let mut states = identity_states(&rasterizer, &centred);
    let plain = rasterizer.rasterize(&centred).expect("draws");
    for state in &mut states {
        state.tracking = 10.0;
    }
    let tracked = rasterizer
        .rasterize_animated(
            &TextRasterRequest {
                content_version: 2,
                ..centred.clone()
            },
            &states,
        )
        .expect("draws");
    let (plain_left, plain_right) = ink_span(&plain, 20).expect("ink");
    let (left, right) = ink_span(&tracked, 20).expect("ink");
    assert_eq!(left, plain_left - 15);
    assert_eq!(right, plain_right + 15);
}

#[test]
fn a_scaled_cluster_grows_about_its_pivot() {
    let mut rasterizer = fixture();
    let one = TextRasterRequest {
        line_height: 1.0,
        ..request("I", 60.0)
    };
    let plain = rasterizer.rasterize(&one).expect("draws");
    let mut states = identity_states(&rasterizer, &one);
    states[0].scale = [2.0, 2.0];
    let scaled = rasterizer
        .rasterize_animated(
            &TextRasterRequest {
                content_version: 2,
                ..one.clone()
            },
            &states,
        )
        .expect("draws");
    let (plain_left, plain_right) = ink_span(&plain, 30).expect("ink");
    let (left, right) = ink_span(&scaled, 30).expect("ink");
    let (plain_width, width) = (plain_right - plain_left, right - left);
    assert!(
        (width - 2 * plain_width).abs() <= 2,
        "{plain_width} -> {width}"
    );
    let plain_centre = plain_left + plain_right;
    let centre = left + right;
    assert!(
        (centre - plain_centre).abs() <= 2,
        "{plain_centre} -> {centre}"
    );
    assert!(scaled.descriptor.texture.height > plain.descriptor.texture.height);
    assert_eq!(
        scaled.descriptor.layout_width,
        plain.descriptor.layout_width
    );
}

#[test]
fn rotation_is_clockwise() {
    let mut rasterizer = fixture();
    let one = TextRasterRequest {
        line_height: 1.0,
        ..request("I", 80.0)
    };
    let mut states = identity_states(&rasterizer, &one);
    states[0].rotation = std::f32::consts::FRAC_PI_8;
    let turned = rasterizer.rasterize_animated(&one, &states).expect("draws");
    #[allow(clippy::cast_possible_truncation)]
    let top_row = -(turned.descriptor.layout_y as i64);
    let rows = (top_row..top_row + i64::from(turned.descriptor.texture.height))
        .filter_map(|y| ink_span(&turned, y).map(|span| (y, span)))
        .collect::<Vec<_>>();
    let (top, bottom) = (rows.first().expect("ink"), rows.last().expect("ink"));
    assert!(
        top.1.0 + top.1.1 > bottom.1.0 + bottom.1.1 + 10,
        "top {top:?}, bottom {bottom:?}"
    );
}

#[test]
fn opacity_scales_a_cluster_and_its_strokes() {
    let mut rasterizer = fixture();
    let stroked = TextRasterRequest {
        strokes: vec![TextStroke {
            color: [0, 0, 255, 255],
            width: 3.0,
        }],
        line_height: 1.0,
        ..request("II", 60.0)
    };
    let mut states = identity_states(&rasterizer, &stroked);
    let plain = rasterizer.rasterize(&stroked).expect("draws");
    states[1].opacity = 0.5;
    let faded = rasterizer
        .rasterize_animated(
            &TextRasterRequest {
                content_version: 2,
                ..stroked.clone()
            },
            &states,
        )
        .expect("draws");
    // A faded cluster's band must not show through its fill.
    let row = 30;
    let stems = (0..120)
        .filter(|&x| pixel_at(&plain, x, row) == [255, 255, 255, 255])
        .collect::<Vec<_>>();
    let (first, second) = (stems[0], stems[stems.len() - 1]);
    assert_eq!(pixel_at(&faded, first, row), [255, 255, 255, 255]);
    let half = pixel_at(&faded, second, row);
    assert!(half[3].abs_diff(128) <= 1 && half[0] == half[2], "{half:?}");
    let band = (second - 6..second)
        .find(|&x| pixel_at(&plain, x, row) == [0, 0, 255, 255])
        .expect("the band");
    assert!(pixel_at(&faded, band, row)[3].abs_diff(128) <= 1);
}

#[test]
fn overlapping_clusters_take_the_larger_coverage() {
    let mut rasterizer = fixture();
    let two = TextRasterRequest {
        line_height: 1.0,
        ..request("II", 60.0)
    };
    let mut states = identity_states(&rasterizer, &two);
    let layout = rasterizer.layout(&two).expect("lays out");
    // Overlapping clusters: the later one wins ties and coverage is not summed.
    states[1].offset = [layout.clusters[0].x - layout.clusters[1].x, 0.0];
    states[1].fill = Some(ColorMix {
        keep: 0.0,
        add: [1.0, 0.0, 0.0, 1.0],
    });
    let merged = rasterizer.rasterize_animated(&two, &states).expect("draws");
    let stems = (0..120)
        .filter(|&x| pixel_at(&merged, x, 30)[3] == 255)
        .collect::<Vec<_>>();
    assert_ne!(stems, Vec::<i64>::new());
    for x in stems {
        assert_eq!(pixel_at(&merged, x, 30), [255, 0, 0, 255], "at {x}");
    }
}

#[test]
fn words_follow_uax29_in_hangul_and_cjk() {
    let rasterizer = fixture();
    let text = "漢字 한국어 문장 ok";
    let layout = rasterizer.layout(&request(text, 20.0)).expect("lays out");
    let word_at = |needle: &str| {
        let byte = text.find(needle).expect("in the text");
        layout
            .clusters
            .iter()
            .find(|cluster| cluster.bytes.start == byte)
            .expect("a cluster")
            .word
    };
    assert_eq!(word_at("漢"), Some(0));
    assert_eq!(word_at("字"), Some(1));
    assert_eq!(word_at("한"), Some(2));
    assert_eq!(word_at("어"), Some(2));
    assert_eq!(word_at("문"), Some(3));
    assert_eq!(word_at("ok"), Some(4));
    assert_eq!(word_at(" 한"), None);
}

/// Parses a pinned `clusterState`; missing fields are identity.
#[allow(clippy::cast_possible_truncation)]
fn cluster_state(value: &serde_json::Value) -> ClusterState {
    let number = |key: &str, default: f32| value[key].as_f64().map_or(default, |v| v as f32);
    let pair = |key: &str, default: [f32; 2]| {
        value[key].as_array().map_or(default, |pair| {
            [0, 1].map(|index| pair[index].as_f64().expect("number") as f32)
        })
    };
    let mix = |key: &str| {
        value.get(key).map(|mix| ColorMix {
            keep: mix["keep"].as_f64().expect("keep") as f32,
            add: std::array::from_fn(|index| mix["add"][index].as_f64().expect("add") as f32),
        })
    };
    ClusterState {
        offset: pair("offset", [0.0, 0.0]),
        scale: pair("scale", [1.0, 1.0]),
        rotation: number("rotation", 0.0),
        opacity: number("opacity", 1.0),
        fill: mix("fill"),
        stroke: mix("stroke"),
        stroke_width: value.get("strokeWidth").map(|mix| StrokeWidthMix {
            keep: mix["keep"].as_f64().expect("keep") as f32,
            add: mix["add"].as_f64().expect("add") as f32,
        }),
        tracking: number("tracking", 0.0),
        advance_scale: number("advanceScale", 1.0),
        reveals: std::array::from_fn(|index| {
            value["reveals"].get(index).map(|edge| RevealEdge {
                direction: [0, 1].map(|axis| edge["direction"][axis].as_f64().expect("x") as f32),
                progress: edge["progress"].as_f64().expect("progress") as f32,
                feather: edge["feather"].as_f64().unwrap_or(0.0) as f32,
            })
        }),
    }
}

#[test]
fn rasters_over_the_frame_area_are_refused_before_they_allocate() {
    let mut rasterizer = fixture();
    // About 13,000 by 15,000 pixels: within the side limit, three times the largest frame.
    let huge = request(&"WWWWWWW\n".repeat(6), 2_048.0);
    let started = std::time::Instant::now();
    assert_eq!(
        rasterizer.rasterize(&huge).map(|_| ()),
        Err(TextRasterError::TooLarge)
    );
    let states = identity_states(&rasterizer, &huge);
    assert_eq!(
        rasterizer.rasterize_animated(&huge, &states).map(|_| ()),
        Err(TextRasterError::TooLarge)
    );
    println!("refused in {:?}", started.elapsed());
    // A wide paragraph with two strokes and a background, about 3800 by 1700.
    let paragraph = TextRasterRequest {
        max_width: 3_800.0,
        strokes: vec![
            TextStroke {
                color: [0, 0, 0, 255],
                width: 3.0,
            },
            TextStroke {
                color: [255, 255, 255, 255],
                width: 2.0,
            },
        ],
        background: Some(TextBackground::padded([0, 0, 0, 128], 8.0)),
        ..request(
            &"The quick brown fox jumps over the lazy dog. ".repeat(60),
            96.0,
        )
    };
    let drawn = rasterizer.rasterize(&paragraph).expect("draws");
    let texture = &drawn.descriptor.texture;
    println!("paragraph {}x{}", texture.width, texture.height);
    assert!(texture.width >= 3_700 && texture.height >= 1_200);
    let states = identity_states(&rasterizer, &paragraph);
    rasterizer
        .rasterize_animated(&paragraph, &states)
        .expect("draws");
}

/// `request` drawn with `change` applied to its identity states, at a version of its own.
fn animated_with(
    rasterizer: &mut TextRasterizer,
    request: &TextRasterRequest,
    change: impl Fn(&mut [ClusterState]),
) -> Arc<TextRasterResult> {
    static VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 40);
    let mut states = identity_states(rasterizer, request);
    change(&mut states);
    rasterizer
        .rasterize_animated(
            &TextRasterRequest {
                content_version: VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                ..request.clone()
            },
            &states,
        )
        .expect("draws")
}

fn advance_of(rasterizer: &TextRasterizer, request: &TextRasterRequest, cluster: usize) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let advance = rasterizer.layout(request).expect("lays out").clusters[cluster]
        .advance
        .round() as i64;
    advance
}

fn pushing(state: &mut ClusterState, scale: f32) {
    state.scale = [scale, scale];
    state.advance_scale = scale;
}

#[test]
fn advance_following_scale_pushes_later_clusters_without_rewrapping() {
    let mut rasterizer = fixture();
    let start = TextRasterRequest {
        line_height: 1.0,
        ..request("IIII", 40.0)
    };
    let plain = rasterizer.rasterize(&start).expect("draws");
    let pushed = animated_with(&mut rasterizer, &start, |states| {
        pushing(&mut states[1], 2.0);
    });
    let advance = advance_of(&rasterizer, &start, 1);
    let (plain_left, plain_right) = ink_span(&plain, 20).expect("ink");
    let (left, right) = ink_span(&pushed, 20).expect("ink");
    assert_eq!(left, plain_left);
    assert!(
        (right - (plain_right + advance)).abs() <= 1,
        "{plain_right} + {advance} -> {right}"
    );
    assert_eq!(pushed.descriptor.line_count, 1);
    assert_eq!(
        pushed.descriptor.layout_width,
        plain.descriptor.layout_width
    );
}

#[test]
fn a_pushed_centred_line_recentres() {
    let mut rasterizer = fixture();
    let centred = TextRasterRequest {
        max_width: 300.0,
        align: TextAlign::Center,
        line_height: 1.0,
        ..request("IIII", 40.0)
    };
    let plain = rasterizer.rasterize(&centred).expect("draws");
    let pushed = animated_with(&mut rasterizer, &centred, |states| {
        pushing(&mut states[1], 2.0);
    });
    let half = advance_of(&rasterizer, &centred, 1) / 2;
    let (plain_left, plain_right) = ink_span(&plain, 20).expect("ink");
    let (left, right) = ink_span(&pushed, 20).expect("ink");
    assert!(
        (left - (plain_left - half)).abs() <= 1,
        "{plain_left} -> {left}"
    );
    assert!(
        (right - (plain_right + half)).abs() <= 1,
        "{plain_right} -> {right}"
    );
}

#[test]
fn a_shrinking_cluster_pulls_later_clusters_in() {
    let mut rasterizer = fixture();
    let start = TextRasterRequest {
        line_height: 1.0,
        ..request("IIII", 40.0)
    };
    let plain = rasterizer.rasterize(&start).expect("draws");
    let pulled = animated_with(&mut rasterizer, &start, |states| {
        pushing(&mut states[1], 0.5);
    });
    let half = advance_of(&rasterizer, &start, 1) / 2;
    let (plain_left, plain_right) = ink_span(&plain, 20).expect("ink");
    let (left, right) = ink_span(&pulled, 20).expect("ink");
    assert_eq!(left, plain_left);
    assert!(
        (right - (plain_right - half)).abs() <= 1,
        "{plain_right} -> {right}"
    );
}

#[test]
fn push_and_tracking_add_up() {
    let mut rasterizer = fixture();
    let start = TextRasterRequest {
        line_height: 1.0,
        ..request("IIII", 40.0)
    };
    let plain = rasterizer.rasterize(&start).expect("draws");
    let both = animated_with(&mut rasterizer, &start, |states| {
        for state in states.iter_mut() {
            state.tracking = 10.0;
        }
        pushing(&mut states[1], 2.0);
    });
    let advance = advance_of(&rasterizer, &start, 1);
    let (_, plain_right) = ink_span(&plain, 20).expect("ink");
    let (_, right) = ink_span(&both, 20).expect("ink");
    assert!(
        (right - (plain_right + 30 + advance)).abs() <= 1,
        "{plain_right} -> {right}"
    );
}

#[test]
fn only_the_pushing_animators_scale_the_advance() {
    let mut rasterizer = fixture();
    let start = TextRasterRequest {
        line_height: 1.0,
        ..request("IIII", 40.0)
    };
    let plain = rasterizer.rasterize(&start).expect("draws");
    let (_, plain_right) = ink_span(&plain, 20).expect("ink");
    let scaled = animated_with(&mut rasterizer, &start, |states| {
        states[1].scale = [2.0, 2.0];
    });
    assert_eq!(
        ink_span(&scaled, 20).expect("ink").1,
        plain_right,
        "scale alone overlaps"
    );
    let advanced = animated_with(&mut rasterizer, &start, |states| {
        states[1].advance_scale = 2.0;
    });
    let advance = advance_of(&rasterizer, &start, 1);
    let (_, right) = ink_span(&advanced, 20).expect("ink");
    assert!(
        (right - (plain_right + advance)).abs() <= 1,
        "{plain_right} -> {right}"
    );
}

#[test]
fn rtl_push_moves_clusters_in_visual_order() {
    let mut rasterizer = fixture();
    let hebrew = TextRasterRequest {
        max_width: 300.0,
        line_height: 1.0,
        ..request("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", 40.0)
    };
    let plain = rasterizer.rasterize(&hebrew).expect("draws");
    let pushed = animated_with(&mut rasterizer, &hebrew, |states| {
        states[0].advance_scale = 2.0;
    });
    let advance = advance_of(&rasterizer, &hebrew, 0);
    let (plain_left, plain_right) = ink_span(&plain, 20).expect("ink");
    let (left, right) = ink_span(&pushed, 20).expect("ink");
    assert!(
        (right - (plain_right - advance / 2)).abs() <= 1,
        "the first letter, rightmost, is centred in its widened advance at the line's start"
    );
    assert!(
        (left - (plain_left - advance)).abs() <= 1,
        "{plain_left} -> {left}"
    );
}

#[test]
fn a_word_grouped_cluster_scales_about_its_word_pivot() {
    let mut rasterizer = fixture();
    let word = TextRasterRequest {
        line_height: 1.0,
        ..request("IIIII", 40.0)
    };
    let plain = rasterizer.rasterize(&word).expect("draws");
    let alone = animated_with(&mut rasterizer, &word, |states| {
        states[0].scale = [2.0, 2.0];
    });
    let grouped = TextRasterRequest {
        animator_grouping: ClusterGrouping::Word,
        content_version: 5,
        ..word.clone()
    };
    let in_word = animated_with(&mut rasterizer, &grouped, |states| {
        states[0].scale = [2.0, 2.0];
    });
    let layout = rasterizer.layout(&word).expect("lays out");
    let (start, end) = (
        layout.clusters[0].x,
        layout.clusters[4].x + layout.clusters[4].advance,
    );
    let centre = f32::midpoint(start, end);
    let (plain_left, _) = ink_span(&plain, 20).expect("ink");
    let (alone_left, _) = ink_span(&alone, 20).expect("ink");
    let (left, _) = ink_span(&in_word, 20).expect("ink");
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let expected = (centre - (centre - plain_left as f32) * 2.0).round() as i64;
    assert!(
        left < alone_left - 20,
        "the letter moves away from the word's centre"
    );
    assert!((left - expected).abs() <= 4, "{left} near {expected}");
}

#[test]
fn a_uniform_word_pushes_alike_under_character_and_word_grouping() {
    let mut rasterizer = fixture();
    let line = TextRasterRequest {
        line_height: 1.0,
        ..request("II II II", 40.0)
    };
    let pop = |states: &mut [ClusterState]| {
        for state in &mut states[3..5] {
            pushing(state, 1.5);
        }
    };
    let by_character = animated_with(&mut rasterizer, &line, pop);
    let by_word = animated_with(
        &mut rasterizer,
        &TextRasterRequest {
            animator_grouping: ClusterGrouping::Word,
            content_version: 9,
            ..line.clone()
        },
        pop,
    );
    for y in [5, 20, 35] {
        let (a, b) = (
            ink_span(&by_character, y).expect("ink"),
            ink_span(&by_word, y).expect("ink"),
        );
        assert!(
            (a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1,
            "{a:?} vs {b:?}"
        );
    }
    assert_eq!(
        by_character.descriptor.layout_width,
        by_word.descriptor.layout_width
    );
}

#[test]
fn a_baseline_pivot_keeps_the_baseline_in_place() {
    let mut rasterizer = fixture();
    let one = TextRasterRequest {
        line_height: 1.0,
        animator_pivot: [0.5, 0.8],
        ..request("I", 40.0)
    };
    let plain = rasterizer.rasterize(&one).expect("draws");
    let grown = animated_with(&mut rasterizer, &one, |states| states[0].scale = [2.0, 2.0]);
    let (_, plain_top, _, plain_bottom) = ink_box(&plain);
    let (_, top, _, bottom) = ink_box(&grown);
    assert!(
        (bottom - plain_bottom).abs() <= 1,
        "{plain_bottom} -> {bottom}"
    );
    let height = plain_bottom - plain_top;
    assert!(
        (top - (plain_bottom - 2 * height)).abs() <= 2,
        "{plain_top} -> {top}"
    );
}

#[test]
fn line_and_all_groups_scale_about_one_pivot() {
    let mut rasterizer = fixture();
    let two = TextRasterRequest {
        line_height: 1.0,
        ..request("IIII\nIIII", 40.0)
    };
    let plain = rasterizer.rasterize(&two).expect("draws");
    let shrink = |states: &mut [ClusterState]| {
        for state in states.iter_mut() {
            state.scale = [0.5, 0.5];
        }
    };
    let grouped = |grouping, version| TextRasterRequest {
        animator_grouping: grouping,
        content_version: version,
        ..two.clone()
    };
    let all = animated_with(&mut rasterizer, &grouped(ClusterGrouping::All, 20), shrink);
    let lines = animated_with(&mut rasterizer, &grouped(ClusterGrouping::Line, 30), shrink);
    let (plain_left, plain_top, plain_right, plain_bottom) = ink_box(&plain);
    let (left, top, right, bottom) = ink_box(&all);
    let layout = rasterizer.layout(&two).expect("lays out");
    let last = layout.clusters.last().expect("clusters");
    let pivot = [
        f32::midpoint(layout.clusters[0].x, last.x + last.advance),
        f32::midpoint(layout.lines[0].baseline - 32.0, last.baseline + 8.0),
    ];
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let halved =
        |plain: i64, axis: usize| (pivot[axis] + (plain as f32 - pivot[axis]) * 0.5).round() as i64;
    for (drawn, expected) in [
        (left, halved(plain_left, 0)),
        (right, halved(plain_right, 0)),
        (top, halved(plain_top, 1)),
        (bottom, halved(plain_bottom, 1)),
    ] {
        assert!((drawn - expected).abs() <= 2, "{drawn} near {expected}");
    }
    let (_, line_top, _, line_bottom) = ink_box(&lines);
    assert!(
        line_bottom - line_top > bottom - top + 10,
        "each line shrinks about its own centre, so the lines stay apart"
    );
}

#[test]
fn the_default_grouping_and_pivot_draw_todays_bytes() {
    let mut rasterizer = fixture();
    let caption = TextRasterRequest {
        max_width: 200.0,
        align: TextAlign::Center,
        ..request("Scaled and turned text", 32.0)
    };
    let turn = |states: &mut [ClusterState]| {
        for (index, state) in states.iter_mut().enumerate() {
            state.scale = [1.3, 1.1];
            #[allow(clippy::cast_precision_loss)]
            let index = index as f32;
            state.rotation = 0.05 * index;
            state.tracking = 2.0;
        }
    };
    let default = animated_with(&mut rasterizer, &caption, turn);
    let singles = TextRasterRequest {
        text: "a b c d e".into(),
        ..caption.clone()
    };
    let by_character = animated_with(&mut rasterizer, &singles, turn);
    let by_word = animated_with(
        &mut rasterizer,
        &TextRasterRequest {
            animator_grouping: ClusterGrouping::Word,
            content_version: 40,
            ..singles
        },
        turn,
    );
    assert_eq!(by_character.pixels.rgba8, by_word.pixels.rgba8);
    assert!(total_ink(&default) > 0);
}

#[test]
fn a_stroke_width_mix_rescales_the_strokes_reach() {
    let mut rasterizer = fixture();
    let stroked = TextRasterRequest {
        strokes: vec![
            TextStroke {
                color: [255, 0, 0, 255],
                width: 2.0,
            },
            TextStroke {
                color: [0, 0, 255, 255],
                width: 2.0,
            },
        ],
        ..request("HI", 40.0)
    };
    let reach = |keep: f32, add: f32| StrokeWidthMix { keep, add };
    let base = animated_with(&mut rasterizer, &stroked, |states| {
        states[0].offset = [0.25, 0.0];
    });
    let kept = animated_with(&mut rasterizer, &stroked, |states| {
        states[0].offset = [0.25, 0.0];
        for state in states.iter_mut() {
            state.stroke_width = Some(reach(1.0, 0.0));
        }
    });
    assert_eq!(base.pixels.rgba8, kept.pixels.rgba8);
    assert_eq!(base.descriptor.layout_x, kept.descriptor.layout_x);
    assert_eq!(base.descriptor.texture.width, kept.descriptor.texture.width);
    let wider = animated_with(&mut rasterizer, &stroked, |states| {
        for state in states.iter_mut() {
            state.stroke_width = Some(reach(0.0, 10.0));
        }
    });
    let stripped = animated_with(&mut rasterizer, &stroked, |states| {
        for state in states.iter_mut() {
            state.stroke_width = Some(reach(0.0, 0.0));
        }
    });
    let unstroked = animated_with(&mut rasterizer, &request("HI", 40.0), |states| {
        for state in states.iter_mut() {
            state.stroke_width = Some(reach(1.0, 0.0));
        }
    });
    assert!(total_ink(&wider) > total_ink(&base));
    assert!(total_ink(&stripped) < total_ink(&base));
    assert_eq!(total_ink(&stripped), total_ink(&unstroked));
    assert!(wider.descriptor.texture.width > base.descriptor.texture.width);
}

#[test]
fn a_stroke_width_mix_out_of_range_is_refused() {
    let mut rasterizer = fixture();
    let text = request("HI", 40.0);
    let mut states = identity_states(&rasterizer, &text);
    for (keep, add) in [(1.5, 0.0), (-0.1, 0.0), (1.0, -1.0), (1.0, f32::NAN)] {
        states[0].stroke_width = Some(StrokeWidthMix { keep, add });
        assert_eq!(
            rasterizer.rasterize_animated(&text, &states).map(drop),
            Err(TextRasterError::InvalidRequest),
        );
    }
}

fn edge(degrees: f32, progress: f32, feather: f32) -> RevealEdge {
    let angle = degrees.to_radians();
    RevealEdge {
        direction: [libm::cosf(angle), libm::sinf(angle)],
        progress,
        feather,
    }
}

fn revealing(states: &mut [ClusterState], degrees: f32, progress: f32) {
    for state in states {
        state.reveals[0] = Some(edge(degrees, progress, 0.0));
    }
}

fn row_inked(result: &TextRasterResult, y: i64) -> bool {
    ink_span(result, y).is_some()
}

#[test]
fn a_reveal_at_progress_zero_hides_its_unit() {
    let mut rasterizer = fixture();
    let text = request("IIII", 40.0);
    let hidden = animated_with(&mut rasterizer, &text, |states| {
        states[1].reveals[0] = Some(edge(0.0, 0.0, 0.0));
    });
    let faded = animated_with(&mut rasterizer, &text, |states| states[1].opacity = 0.0);
    assert_eq!(hidden.pixels.rgba8, faded.pixels.rgba8);
    assert!(total_ink(&hidden) < total_ink(&rasterizer.rasterize(&text).expect("draws")));
}

#[test]
fn a_reveal_at_progress_one_draws_the_static_bytes() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        strokes: vec![TextStroke {
            color: [0, 0, 0, 255],
            width: 2.0,
        }],
        ..request("Revealed", 40.0)
    };
    let plain = rasterizer.rasterize(&text).expect("draws");
    let whole = animated_with(&mut rasterizer, &text, |states| {
        revealing(states, 30.0, 1.0);
    });
    assert_eq!(whole.pixels.rgba8, plain.pixels.rgba8);
    assert_eq!(
        whole.descriptor.texture.width,
        plain.descriptor.texture.width
    );
    assert_eq!(whole.descriptor.layout_x, plain.descriptor.layout_x);
}

#[test]
fn a_rightward_reveal_keeps_the_left_of_each_cluster() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        line_height: 1.0,
        ..request("HHH", 40.0)
    };
    let half = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.5));
    let layout = rasterizer.layout(&text).expect("lays out");
    for cluster in &layout.clusters {
        #[allow(clippy::cast_possible_truncation)]
        let (left, middle, right) = (
            cluster.x.ceil() as i64,
            (cluster.x + cluster.advance / 2.0) as i64,
            (cluster.x + cluster.advance).floor() as i64,
        );
        let inked = |x: i64| (5..35).any(|y| pixel_at(&half, x, y)[3] > 0);
        assert!((left..middle - 1).any(inked), "the left half shows");
        assert!(!(middle + 2..right).any(inked), "the right half is cut");
    }
}

#[test]
fn reveal_edges_cross_a_line_at_one_height() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        line_height: 1.0,
        ..request("Hold gaze", 40.0)
    };
    let plain = rasterizer.rasterize(&text).expect("draws");
    let half = animated_with(&mut rasterizer, &text, |states| {
        revealing(states, 90.0, 0.5);
    });
    assert!(row_inked(&plain, 30));
    assert!(row_inked(&half, 19));
    assert!(!row_inked(&half, 21) && !row_inked(&half, 30));
}

#[test]
fn a_reveal_cuts_strokes_and_color_glyphs_with_the_fill() {
    let mut rasterizer = color_stack();
    let text = TextRasterRequest {
        line_height: 1.0,
        strokes: vec![TextStroke {
            color: [255, 0, 0, 255],
            width: 4.0,
        }],
        ..request("H\u{e000}", 60.0)
    };
    let half = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.5));
    let layout = rasterizer.layout(&text).expect("lays out");
    for cluster in &layout.clusters {
        #[allow(clippy::cast_possible_truncation)]
        let (middle, right) = (
            (cluster.x + cluster.advance / 2.0) as i64,
            (cluster.x + cluster.advance) as i64 - 5,
        );
        let cut = (middle + 2..right).all(|x| (-4..64).all(|y| pixel_at(&half, x, y)[3] == 0));
        assert!(cut, "nothing of {:?} past its edge", cluster.bytes);
    }
    assert!(total_ink(&half) > 0);
}

#[test]
fn a_reveal_scales_and_turns_with_its_cluster() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        line_height: 1.0,
        ..request("H", 40.0)
    };
    let plain = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.5));
    let turned = animated_with(&mut rasterizer, &text, |states| {
        revealing(states, 0.0, 0.5);
        states[0].rotation = std::f32::consts::PI;
    });
    let (plain_left, plain_right) = ink_span(&plain, 20).expect("ink");
    let (left, right) = ink_span(&turned, 20).expect("ink");
    let centre = plain_left + plain_right;
    assert!(
        (left + right - centre).abs() > 10,
        "turned half a turn about the cluster's centre, the kept half lies on the other side"
    );
    let grown = animated_with(&mut rasterizer, &text, |states| {
        revealing(states, 0.0, 0.5);
        states[0].scale = [2.0, 2.0];
    });
    let (grown_left, grown_right) = ink_span(&grown, 20).expect("ink");
    assert!(
        ((grown_right - grown_left) - 2 * (plain_right - plain_left)).abs() <= 3,
        "the kept half doubles with the cluster"
    );
}

#[test]
fn two_reveals_intersect_in_any_order() {
    let mut rasterizer = fixture();
    let text = request("Both edges", 40.0);
    let one = animated_with(&mut rasterizer, &text, |states| {
        for state in states.iter_mut() {
            state.reveals[0] = Some(edge(0.0, 0.7, 3.0));
            state.reveals[1] = Some(edge(90.0, 0.6, 0.0));
        }
    });
    let other = animated_with(&mut rasterizer, &text, |states| {
        for state in states.iter_mut() {
            state.reveals[0] = Some(edge(90.0, 0.6, 0.0));
            state.reveals[1] = Some(edge(0.0, 0.7, 3.0));
        }
    });
    assert_eq!(one.pixels.rgba8, other.pixels.rgba8);
    let across = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.7));
    assert!(total_ink(&one) < total_ink(&across));
}

#[test]
fn a_feathered_edge_ramps_over_its_width() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        line_height: 1.0,
        fill: TextFill::Solid([255, 255, 255, 255]),
        ..request("\u{2588}", 40.0)
    };
    let full = rasterizer.layout(&text).expect("lays out").clusters[0].clone();
    let soft = animated_with(&mut rasterizer, &text, |states| {
        states[0].reveals[0] = Some(edge(0.0, 0.5, 16.0));
    });
    #[allow(clippy::cast_possible_truncation)]
    let middle = (full.x + full.advance / 2.0) as i64;
    let alpha = |x: i64| pixel_at(&soft, x, 20)[3];
    let ramp = (middle - 6..=middle + 6).map(alpha).collect::<Vec<_>>();
    assert!(ramp.windows(2).all(|pair| pair[0] >= pair[1]), "{ramp:?}");
    assert!(ramp[0] > 200 && ramp[12] < 60, "{ramp:?}");
    assert!(
        ramp.iter()
            .filter(|&&value| value > 20 && value < 235)
            .count()
            >= 8,
        "{ramp:?}"
    );
}

#[test]
fn a_hidden_part_never_takes_a_pixel_from_a_neighbour() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        letter_spacing: -12.0,
        ..request("WW", 40.0)
    };
    let both = animated_with(&mut rasterizer, &text, |_| {});
    let second_hidden = animated_with(&mut rasterizer, &text, |states| {
        states[1].reveals[0] = Some(edge(0.0, 0.0, 0.0));
    });
    let first_alone = rasterizer
        .rasterize(&TextRasterRequest {
            content_version: 77,
            ..request("W", 40.0)
        })
        .expect("draws");
    assert!(total_ink(&both) > total_ink(&second_hidden));
    assert_eq!(total_ink(&second_hidden), total_ink(&first_alone));
}

#[test]
fn a_word_grouped_reveal_wipes_each_word_across_its_box() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        line_height: 1.0,
        animator_grouping: ClusterGrouping::Word,
        ..request("HHHH HHHH", 40.0)
    };
    let half = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.5));
    let layout = rasterizer.layout(&text).expect("lays out");
    let inked = |cluster: &ClusterInfo| {
        #[allow(clippy::cast_possible_truncation)]
        let (left, right) = (cluster.x as i64, (cluster.x + cluster.advance) as i64);
        (left..right).any(|x| (5..35).any(|y| pixel_at(&half, x, y)[3] > 0))
    };
    let shown = layout.clusters.iter().map(inked).collect::<Vec<_>>();
    assert_eq!(
        shown,
        [true, true, false, false, false, true, true, false, false],
        "each word's first half shows"
    );
}

#[test]
fn a_revealing_cluster_draws_from_its_cached_tile() {
    let mut rasterizer = fixture();
    let text = request("Cached", 40.0);
    let warm_up = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.2));
    let warm = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.6));
    let mut cold_rasterizer = fixture();
    let cold = animated_with(&mut cold_rasterizer, &text, |states| {
        revealing(states, 0.0, 0.6);
    });
    assert_eq!(warm.pixels.rgba8, cold.pixels.rgba8);
    assert!(total_ink(&warm_up) < total_ink(&warm));
    assert_eq!(
        rasterizer.tiles.bytes(),
        cold_rasterizer.tiles.bytes(),
        "a reveal adds no tiles"
    );
}

#[test]
fn a_reveal_leaves_the_background_boxes_whole() {
    let mut rasterizer = fixture();
    let text = TextRasterRequest {
        background: Some(TextBackground::padded([0, 0, 255, 255], 4.0)),
        ..request("Boxed", 40.0)
    };
    let hidden = animated_with(&mut rasterizer, &text, |states| revealing(states, 0.0, 0.0));
    let boxed_only = rasterizer
        .rasterize(&TextRasterRequest {
            fill: TextFill::Solid([0, 0, 0, 0]),
            content_version: 91,
            ..text.clone()
        })
        .expect("draws");
    assert_eq!(hidden.pixels.rgba8, boxed_only.pixels.rgba8);
}

#[test]
fn paragraphs_end_at_hard_breaks_and_crlf_counts_once() {
    assert_eq!(
        paragraphs("a\r\nb\rc\u{2028}d\u{2029}e\u{85}f\tg"),
        ["a", "b", "c", "d", "e", "f g"]
    );
    assert_eq!(paragraphs(""), [""]);
    assert_eq!(paragraphs("a\n"), ["a", ""]);
}

#[test]
fn break_opportunities_follow_uax14_with_korean_between_words() {
    let at = |text: &str| break_opportunities(text).collect::<Vec<_>>();
    assert_eq!(at("ab cd"), [3]);
    assert_eq!(at("10\u{a0}km"), Vec::<usize>::new());
    assert_eq!(at("\u{4e16}\u{754c}"), [3]);
    assert_eq!(at("well-known"), [5]);
    assert_eq!(at("\u{d55c}\u{ad6d} \u{c5b4}"), [7]);
    assert_eq!(at(""), Vec::<usize>::new());
}

#[test]
fn exactly_the_white_space_other_than_no_break_spaces_hangs() {
    let hanging = [
        0x9_u32, 0xa, 0xb, 0xc, 0xd, 0x20, 0x85, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005,
        0x2006, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x205f, 0x3000,
    ];
    let found = (0..=0x10_ffff_u32)
        .filter_map(char::from_u32)
        .filter(|&character| hangs(character))
        .map(u32::from)
        .collect::<Vec<_>>();
    assert_eq!(found, hanging);
}

#[test]
fn a_cluster_offset_the_model_accepts_still_draws() {
    let mut rasterizer = fixture();
    for (version, size, offset) in [(1, 48.0, [-9_600.0, 0.0]), (2, 200.0, [-4_600.0, -2_600.0])] {
        let text = TextRasterRequest {
            content_version: version,
            ..request("Hello", size)
        };
        let mut states = identity_states(&rasterizer, &text);
        states[0].offset = offset;
        assert!(
            offset.iter().all(|value| value.abs() / size <= 1_024.0),
            "within the animator offset bound"
        );
        let drawn = rasterizer.rasterize_animated(&text, &states);
        assert!(drawn.is_ok(), "size {size} offset {offset:?}: {drawn:?}");
    }
}

#[test]
fn a_hanging_space_of_a_right_to_left_line_sits_at_its_left_end() {
    let rasterizer = fixture();
    let word = "\u{5e9}\u{5dc}\u{5d5}\u{5dd}";
    let one = rasterizer.layout(&request(word, 40.0)).expect("lays out");
    let wrapped = TextRasterRequest {
        max_width: one.lines[0].width * 1.5,
        ..request(&format!("{word} {word}"), 40.0)
    };
    let layout = rasterizer.layout(&wrapped).expect("lays out");
    assert_eq!(layout.lines.len(), 2, "{layout:?}");
    let line = &layout.lines[0];
    let space = layout.clusters[line.clusters.clone()]
        .iter()
        .find(|cluster| cluster.is_space)
        .expect("the hanging space");
    assert_eq!(space.advance, 0.0);
    assert!(
        (space.x - line.left).abs() < 1e-3,
        "space at {}, line from {} to {}",
        space.x,
        line.left,
        line.left + line.width
    );
}

#[test]
fn a_cluster_moved_past_the_largest_raster_on_one_side_is_too_large() {
    let mut rasterizer = fixture();
    let text = request("Hello", 48.0);
    let mut states = identity_states(&rasterizer, &text);
    states[0].offset = [-1_000.0 * 48.0, 0.0];
    assert_eq!(
        rasterizer.rasterize_animated(&text, &states),
        Err(TextRasterError::TooLarge)
    );
    states[0].offset = [-300.0 * 48.0, 0.0];
    let drawn = rasterizer
        .rasterize_animated(&text, &states)
        .expect("a raster under the side limit");
    assert!(drawn.margins[0] > 300 * 48 - 100, "{:?}", drawn.margins);
    assert!(drawn.margins[2] < 100, "{:?}", drawn.margins);
}

#[test]
fn a_hanging_space_of_a_left_to_right_line_sits_at_its_right_end() {
    let rasterizer = fixture();
    let one = rasterizer
        .layout(&request("Hello", 40.0))
        .expect("lays out");
    let wrapped = TextRasterRequest {
        max_width: one.lines[0].width * 1.5,
        ..request("Hello Hello", 40.0)
    };
    let layout = rasterizer.layout(&wrapped).expect("lays out");
    assert_eq!(layout.lines.len(), 2, "{layout:?}");
    let line = &layout.lines[0];
    let space = layout.clusters[line.clusters.clone()]
        .iter()
        .find(|cluster| cluster.is_space)
        .expect("the hanging space");
    assert_eq!(space.advance, 0.0);
    assert!(
        (space.x - (line.left + line.width)).abs() < 1e-3,
        "space at {}, line from {} to {}",
        space.x,
        line.left,
        line.left + line.width
    );
}

fn strokes(count: usize, width: f32) -> Vec<TextStroke> {
    vec![
        TextStroke {
            color: [0, 0, 0, 255],
            width,
        };
        count
    ]
}

#[test]
fn a_stroked_text_past_the_work_budget_is_refused_and_a_smaller_one_draws() {
    let mut rasterizer = fixture();
    let stroked = |size, content_version| TextRasterRequest {
        content_version,
        strokes: strokes(8, 8.0),
        ..request("HelloHelloHello", size)
    };
    assert!(matches!(
        rasterizer.rasterize(&stroked(1_400.0, 1)),
        Err(TextRasterError::TooManySteps { .. })
    ));
    assert!(rasterizer.rasterize(&stroked(200.0, 2)).is_ok());
}

#[test]
fn animated_stroked_tiles_past_the_work_budget_are_refused_and_smaller_ones_draw() {
    let mut rasterizer = fixture();
    let word = TextRasterRequest {
        content_version: 3,
        strokes: strokes(8, 8.0),
        ..request("Hamburg", 300.0)
    };
    let mut scaled = |scale: f32| {
        let mut states = identity_states(&rasterizer, &word);
        for state in &mut states {
            state.scale = [scale; 2];
        }
        rasterizer.rasterize_animated(&word, &states).map(drop)
    };
    assert!(matches!(
        scaled(9.0),
        Err(TextRasterError::TooManySteps { .. })
    ));
    assert_eq!(scaled(1.5), Ok(()));
}
