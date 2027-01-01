//! Cues of one caption track shown at once.

use super::captions_and_text::text_project;
use super::*;

const SIZE: (u32, u32) = (320, 180);
const STEP: i64 = 15_000;
const ROW_BYTES: usize = 320 * 4;
const COLORS: [(&str, [bool; 3]); 4] = [
    ("#ff0000", [true, false, false]),
    ("#00ff00", [false, true, false]),
    ("#0000ff", [false, false, true]),
    ("#ffff00", [true, true, false]),
];

fn fixture_texts() -> crate::TextTextures {
    let mut texts = crate::TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    texts
}

/// Cues of `(start, end, text)` in steps on track `id`, each in a color of its own.
fn track(id: &str, style: &str, cues: &[(i64, i64, &str)]) -> String {
    let styles = COLORS
        .iter()
        .enumerate()
        .map(|(at, (fill, _))| format!(r#""c{at}": {{ "fill": "{fill}" }}"#))
        .collect::<Vec<_>>()
        .join(",");
    let cues = cues
        .iter()
        .enumerate()
        .map(|(at, (start, end, text))| {
            format!(
                r#"{{ "timeline_range": {{ "start": {}, "end": {} }}, "text": {text:?}, "style": "c{at}" }}"#,
                start * STEP,
                end * STEP
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#", {{ "id": "{id}", "name": "{id}", "kind": "caption", "captions": {{
            "style": {{ "font_size": 0.1 {style} }}, "styles": {{ {styles} }}, "cues": [ {cues} ] }} }}"#
    )
}

const CUES: [(i64, i64, &str); 4] = [
    (0, 8, "First"),
    (2, 4, "Second\nof two"),
    (6, 10, "Third"),
    (9, 12, "Fourth"),
];

fn cpu_frame(
    texts: &mut crate::TextTextures,
    project: &crate::EngineProject,
    time: MediaTime,
) -> Vec<u8> {
    let size = RenderSize::new(SIZE.0, SIZE.1).expect("size");
    let renderer = alpha2_render::CpuRenderer::new(2);
    let frame = project.evaluate(time).expect("frame");
    texts.prepare(&renderer, &frame, size).expect("text");
    renderer
        .render_frame(size, &frame, &CaptionFrames(texts))
        .expect("frame renders")
        .texture
        .expect("complete")
        .read_rgba8()
}

/// The first and last row with pixels of each cue's color.
fn rows_of_cues(pixels: &[u8]) -> [Option<(usize, usize)>; 4] {
    COLORS.map(|(_, lit)| {
        let rows = pixels
            .as_chunks::<ROW_BYTES>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                row.as_chunks::<4>().0.iter().any(|pixel| {
                    lit.iter()
                        .zip(pixel)
                        .all(|(lit, value)| if *lit { *value > 128 } else { *value < 64 })
                })
            })
            .map(|(row, _)| row)
            .collect::<Vec<_>>();
        rows.first().copied().zip(rows.last().copied())
    })
}

#[test]
fn cues_shown_at_once_stand_above_each_other_and_keep_their_place() {
    let project = text_project("", "", &track("s", "", &CUES));
    let mut texts = fixture_texts();
    let mut at = |ticks| rows_of_cues(&cpu_frame(&mut texts, &project, MediaTime(ticks)));
    let [first, ..] = at(STEP);
    let first = first.expect("the first cue");
    let [with_second, second, ..] = at(3 * STEP);
    let second = second.expect("the second cue");
    assert_eq!(with_second, Some(first));
    assert!(second.1 < first.0, "{second:?} over {first:?}");
    let [with_third, _, third, _] = at(7 * STEP);
    let third = third.expect("the third cue");
    assert_eq!(with_third, Some(first));
    assert!(third.1 < first.0 && third.0 > second.0, "{third:?}");
    let [_, _, alone, _] = at(8 * STEP);
    assert_eq!(alone, Some(third), "it stays when the first ends");
    let [_, _, with_fourth, fourth] = at(9 * STEP);
    assert_eq!(with_fourth, Some(third));
    assert!(fourth.expect("the fourth cue").0 > third.1);
}

#[test]
fn cues_placed_by_their_top_stand_below_each_other() {
    let style = r#", "position": { "x": 0.5, "y": 0.1 }, "anchor": { "x": 0.5, "y": 0 }"#;
    let project = text_project("", "", &track("s", style, &CUES));
    let [first, second, ..] = rows_of_cues(&cpu_frame(
        &mut fixture_texts(),
        &project,
        MediaTime(3 * STEP),
    ));
    assert!(second.expect("the second cue").0 > first.expect("the first cue").1);
}

#[test]
fn background_boxes_of_stacked_cues_touch_at_every_anchor() {
    for anchor in [1.0, 0.75, 0.5, 0.25, 0.0] {
        let y = if anchor < 0.5 { 0.2 } else { 0.8 };
        let style = format!(
            r##", "line_height": 1, "position": {{ "x": 0.5, "y": {y} }}, "anchor": {{ "x": 0.5, "y": {anchor} }},
                "background": {{ "color": "#ffffff80", "padding": "0.5 2", "extent": "block" }}"##
        );
        let project = text_project(
            "",
            "",
            &track("s", &style, &[(0, 8, "i"), (1, 8, "i\ni"), (2, 8, "i")]),
        );
        let bare = cpu_frame(
            &mut fixture_texts(),
            &text_project("", "", ""),
            MediaTime(4 * STEP),
        );
        let pixels = cpu_frame(&mut fixture_texts(), &project, MediaTime(4 * STEP));
        let rows = |pixels: &[u8]| {
            let at = SIZE.0 as usize / 2 + 20;
            pixels
                .as_chunks::<ROW_BYTES>()
                .0
                .iter()
                .map(|row| row[at * 4])
                .collect::<Vec<_>>()
        };
        let changed = rows(&pixels)
            .iter()
            .zip(rows(&bare))
            .map(|(row, bare)| row.saturating_sub(bare))
            .collect::<Vec<_>>();
        let top = changed.iter().position(|row| *row > 0).expect("a box");
        let bottom = changed.iter().rposition(|row| *row > 0).expect("a box");
        let most = *changed.iter().max().expect("rows");
        assert!(
            changed[top + 1..bottom].iter().all(|row| *row == most),
            "{anchor}: {changed:?}"
        );
        assert_eq!(bottom + 1 - top, 36 + 54 + 36, "{anchor}");
    }
}

#[test]
fn stacked_cues_draw_the_same_on_the_gpu() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    let project = text_project("", "", &track("s", "", &CUES));
    let size = RenderSize::new(SIZE.0, SIZE.1).expect("size");
    let mut texts = fixture_texts();
    let frame = project.evaluate(MediaTime(3 * STEP)).expect("frame");
    texts.prepare(&renderer, &frame, size).expect("text");
    let output = renderer
        .render_frame(size, &frame, &CaptionFrames(&texts))
        .expect("frame renders");
    let gpu = read_rgba8(&renderer, &output.texture.expect("complete"));
    assert_rgba8_near(
        &gpu,
        &cpu_frame(&mut fixture_texts(), &project, MediaTime(3 * STEP)),
        2,
    );
}

#[test]
fn cues_of_two_tracks_do_not_stack() {
    let project = text_project(
        "",
        "",
        &format!(
            "{}{}",
            track("s", "", &[(0, 8, "First")]),
            track("t", "", &[(0, 8, "iiii")])
        ),
    );
    let alone = text_project("", "", &track("t", "", &[(0, 8, "iiii")]));
    let rows = |project| {
        rows_of_cues(&cpu_frame(&mut fixture_texts(), project, MediaTime(STEP)))[0].expect("a cue")
    };
    let (both, alone) = (rows(&project), rows(&alone));
    assert!(
        both.0.abs_diff(alone.0) < 2 && both.1.abs_diff(alone.1) < 2,
        "{both:?}"
    );
}

fn cue_over(count: i64) -> crate::EngineProject {
    let mut cues = vec![
        serde_json::json!({ "timeline_range": { "start": 0, "end": STEP }, "text": "first" }),
        serde_json::json!({
            "timeline_range": { "start": 1, "end": (count + 1) * STEP }, "text": "over"
        }),
    ];
    cues.extend((1..=count).map(|at| {
        serde_json::json!({
            "timeline_range": { "start": at * STEP, "end": (at + 1) * STEP },
            "text": format!("cue {at}"),
        })
    }));
    text_project(
        "",
        "",
        &format!(
            r#", {{ "id": "s", "name": "s", "kind": "caption", "captions": {{ "cues": {} }} }}"#,
            serde_json::Value::from(cues)
        ),
    )
}

#[test]
fn a_cue_over_many_others_is_placed_in_time_linear_in_them_and_faster_after_an_edit() {
    let size = RenderSize::new(SIZE.0, SIZE.1).expect("size");
    let renderer = alpha2_render::CpuRenderer::new(2);
    let prepare = |texts: &mut crate::TextTextures, project: &crate::EngineProject| {
        let frame = project.evaluate(MediaTime(STEP)).expect("frame");
        let started = std::time::Instant::now();
        texts.prepare(&renderer, &frame, size).expect("text");
        started.elapsed()
    };
    alpha2_scaling_support::assert_linear(
        "the cues under one",
        1_250,
        |count| cue_over(i64::try_from(count).expect("a count")),
        |project| {
            prepare(&mut fixture_texts(), project);
        },
    );
    let (mut texts, project) = (fixture_texts(), cue_over(10_000));
    let first = prepare(&mut texts, &project);
    let edited = crate::EngineProject::new(project.project().clone()).expect("indexed");
    let again = prepare(&mut texts, &edited);
    assert!(again < first / 4, "{again:?} after {first:?}");
}
