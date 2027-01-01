//! Generated sources, captions, and text generators.

use super::*;

#[test]
fn generated_sources_render_without_host_frames() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    // The clip transform applies to a generated picture as to any source.
    let project = alpha2_model::Project::from_json(
        r#"{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": { "width": 64, "height": 32, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
          "sources": [
            { "id": "backdrop", "kind": "generated", "generator": { "type": "fill", "paint": {
                "type": "linear_gradient", "start": { "x": 0, "y": 0.5 }, "end": { "x": 1, "y": 0.5 },
                "stops": [
                  { "offset": 0, "color": { "red": 0, "green": 0, "blue": 0, "alpha": 1 } },
                  { "offset": 1, "color": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } }
                ] } } },
            { "id": "badge", "kind": "generated", "generator": { "type": "shapes", "items": [
                { "type": "ellipse", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                  "size": { "mode": "constant", "value": { "x": 0.5, "y": 1 } } },
                { "type": "fill", "paint": { "mode": "constant", "value": { "type": "solid", "color": { "red": 1, "green": 0, "blue": 0, "alpha": 1 } } } } ] } }
          ],
          "timeline": { "tracks": [
            { "id": "t1", "name": "Back", "kind": "video", "clips": [
              { "id": "c1", "source_id": "backdrop", "timeline_range": { "start": 0, "end": 120000 },
                "source_range": { "start": 0, "end": 120000 } } ], "transitions": [] },
            { "id": "t2", "name": "Front", "kind": "video", "clips": [
              { "id": "c2", "source_id": "badge", "timeline_range": { "start": 0, "end": 120000 },
                "source_range": { "start": 0, "end": 120000 },
                "visual": {
                  "position": { "mode": "constant", "value": { "x": 0.75, "y": 0.5 } },
                  "anchor": { "x": 0.5, "y": 0.5 },
                  "scale": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
                  "rotation_degrees": { "mode": "constant", "value": 0 },
                  "opacity": { "mode": "constant", "value": 1 } } } ], "transitions": [] }
          ] }
        }"#,
    )
    .expect("a valid project");
    let project = crate::EngineProject::new(project).expect("indexed");
    let time = MediaTime::from_ticks(60_000);
    assert_eq!(project.frame_needs(time).expect("needs"), Vec::new());
    let frame = project.evaluate(time).expect("evaluated");
    let size = RenderSize::new(64, 32).expect("size");
    let output = renderer
        .render_frame(size, &frame, &MissingFrames)
        .expect("frame renders");
    assert!(output.report.is_complete());
    let pixels = read_rgba8(&renderer, &output.texture.expect("complete frame"));
    let at = |x: usize, y: usize| pixels[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4].to_vec();
    // The ellipse is a quarter of the width and half the height, centred at x = 48.
    assert_eq!(at(48, 16), [255, 0, 0, 255]);
    let above = at(48, 4);
    assert!(
        above[0] == above[1] && above[1] == above[2] && above[3] == 255,
        "above the ellipse, the backdrop: {above:?}"
    );
    let (left, right) = (at(8, 16), at(30, 16));
    assert!(
        left[0] < right[0] && left[0] == left[1] && left[1] == left[2],
        "{left:?} {right:?}"
    );
}

#[test]
fn captions_show_their_cue_between_the_tracks_around_them() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    let project = caption_project();
    let mut captions = crate::TextTextures::new();
    captions
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    let size = RenderSize::new(160, 90).expect("size");
    let render = |captions: &mut crate::TextTextures, ticks: i64| {
        let frame = project
            .evaluate(MediaTime::from_ticks(ticks))
            .expect("frame");
        captions.prepare(&renderer, &frame, size).expect("captions");
        let output = renderer
            .render_frame(size, &frame, &CaptionFrames(captions))
            .expect("frame renders");
        read_rgba8(&renderer, &output.texture.expect("complete"))
    };
    let (first, second) = (
        render(&mut captions, 116_000),
        render(&mut captions, 120_000),
    );
    let at = |pixels: &[u8], x: usize, y: usize| {
        pixels[(y * 160 + x) * 4..(y * 160 + x) * 4 + 4].to_vec()
    };
    // Inside the caption's box, below its text.
    let grey = at(&render(&mut captions, 250_000), 56, 80);
    assert_ne!(first, second, "each cue draws its own text");
    assert_ne!(
        at(&first, 56, 80),
        grey,
        "the caption's box covers the backdrop"
    );
    assert_eq!(at(&first, 80, 81), [255, 0, 0, 255]);
    let after = render(&mut captions, 250_000);
    assert_eq!(at(&after, 56, 80), grey);
    let frame = project
        .evaluate(MediaTime::from_ticks(60_000))
        .expect("frame");
    let other = RenderSize::new(320, 180).expect("size");
    assert_eq!(
        renderer
            .render_frame(other, &frame, &CaptionFrames(&captions))
            .err(),
        Some(RenderError::MissingText)
    );
    let golden = RenderSize::new(320, 90).expect("size");
    let rows = (0..90)
        .flat_map(|row| {
            [&first, &second]
                .into_iter()
                .flat_map(move |pixels| pixels[row * 640..(row + 1) * 640].iter().copied())
        })
        .collect::<Vec<_>>();
    assert_golden("caption_cues", (golden.width, golden.height), &rows, 2);
}

/// Includes a stroke and a box so decoration placement is compared too.
const TEXT_STYLE: &str = r#"{ "font_size": 0.2, "position": { "x": 0.5, "y": 0.6 },
    "strokes": [{ "color": { "red": 0, "green": 0, "blue": 0, "alpha": 1 }, "width": 0.1 }],
    "background": { "color": { "red": 0, "green": 0, "blue": 0.4, "alpha": 0.6 }, "padding": 0.2 } }"#;

/// A 160x90, two-second project: a grey backdrop with `tracks`, `sources` and `compositions`.
pub(super) fn text_project(
    sources: &str,
    compositions: &str,
    tracks: &str,
) -> crate::EngineProject {
    let document = r#"{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": { "width": 160, "height": 90, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
          "sources": [ SOURCES
            { "id": "grey", "kind": "generated", "generator": { "type": "fill", "paint": {
                "type": "solid", "color": { "red": 0.3, "green": 0.3, "blue": 0.3, "alpha": 1 } } } }
          ],
          "compositions": [ COMPOSITIONS ],
          "timeline": { "tracks": [
            { "id": "back", "name": "Back", "kind": "video", "clips": [
              { "id": "backdrop", "source_id": "grey", "timeline_range": { "start": 0, "end": 240000 },
                "source_range": { "start": 0, "end": 240000 } COMPOSITION } ] } TRACKS
          ] }
        }"#
    .replace("SOURCES", sources)
    .replace("COMPOSITIONS", compositions)
    .replace(
        "COMPOSITION",
        if compositions.is_empty() {
            ""
        } else {
            r#", "composition": { "id": "titled" }"#
        },
    )
    .replace("TRACKS", tracks);
    let project = alpha2_model::Project::from_json(&document).expect("a valid project");
    crate::EngineProject::new(project).expect("indexed")
}

fn text_pixels(renderer: &Renderer, project: &crate::EngineProject) -> Vec<u8> {
    let mut texts = crate::TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    let size = RenderSize::new(160, 90).expect("size");
    texts
        .prepare_at(renderer, project, MediaTime::from_ticks(120_000), size)
        .expect("text");
    let frame = project
        .evaluate(MediaTime::from_ticks(120_000))
        .expect("frame");
    let output = renderer
        .render_frame(size, &frame, &CaptionFrames(&texts))
        .expect("frame renders");
    read_rgba8(renderer, &output.texture.expect("complete"))
}

/// Compares two 160-wide images within one code, reporting a summary instead of every byte.
/// Compositing a text generator over transparency first rounds edge pixels one code apart.
fn assert_same_pixels(actual: &[u8], expected: &[u8], what: &str) {
    let differing = actual
        .chunks(4)
        .zip(expected.chunks(4))
        .enumerate()
        .filter(|(_, (a, b))| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 1))
        .collect::<Vec<_>>();
    let largest = actual
        .iter()
        .zip(expected)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        differing.is_empty(),
        "{what}: {} pixels differ, by up to {largest}; the first at {:?}: {:?} for {:?}",
        differing.len(),
        differing
            .first()
            .map(|(index, _)| (index % 160, index / 160)),
        differing.first().map(|(_, (a, _))| a),
        differing.first().map(|(_, (_, b))| b),
    );
}

#[test]
fn a_text_generator_draws_its_text_as_a_caption_in_its_style_would() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    let caption = text_project(
        "",
        "",
        &format!(
            r#", {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
                "style": {TEXT_STYLE},
                "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": "Title" }} ] }} }}"#
        ),
    );
    let text_source = format!(
        r#"{{ "id": "title", "kind": "generated", "generator": {{ "type": "text", "text": "Title",
            "style": {TEXT_STYLE} }} }},"#
    );
    let title_track = |visual: &str| {
        format!(
            r#", {{ "id": "titles", "name": "Titles", "kind": "video", "clips": [
                {{ "id": "t", "source_id": "title", "timeline_range": {{ "start": 0, "end": 240000 }},
                  "source_range": {{ "start": 0, "end": 240000 }} {visual} }} ] }}"#
        )
    };
    let clip = text_project(&text_source, "", &title_track(""));
    let expected = text_pixels(&renderer, &caption);
    assert_ne!(
        expected,
        text_pixels(&renderer, &text_project("", "", "")),
        "the caption draws"
    );
    assert_same_pixels(&text_pixels(&renderer, &clip), &expected, "a text clip");
    let moved = text_project(
        &text_source,
        "",
        &title_track(
            r#", "visual": { "position": { "mode": "constant", "value": { "x": 0.3, "y": 0.5 } },
                "anchor": { "x": 0.5, "y": 0.5 },
                "scale": { "mode": "constant", "value": { "x": 1, "y": 1 } },
                "rotation_degrees": { "mode": "constant", "value": 0 },
                "opacity": { "mode": "constant", "value": 1 } }"#,
        ),
    );
    let moved = text_pixels(&renderer, &moved);
    assert_ne!(moved, expected);
    let at = |pixels: &[u8], x: usize, y: usize| pixels[(y * 160 + x) * 4..][..4].to_vec();
    // The box is bottom-centred at (80, 54); moved left by 32 pixels, that column is backdrop.
    let grey = at(&text_pixels(&renderer, &text_project("", "", "")), 0, 0);
    let right = (80..160)
        .rev()
        .find(|&x| at(&expected, x, 48) != grey)
        .expect("the box");
    assert_eq!(at(&moved, right, 48), grey);
    assert_ne!(at(&moved, right - 32, 48), grey);
    let composition = format!(
        r#"{{ "id": "titled", "output": "merge", "nodes": [
            {{ "id": "clip", "op": {{ "type": "clip" }} }},
            {{ "id": "text", "op": {{ "type": "generator", "generator": {{ "type": "text", "text": "Title",
                "style": {TEXT_STYLE} }} }} }},
            {{ "id": "merge", "op": {{ "type": "merge", "layers": [ {{ "input": "clip" }}, {{ "input": "text" }} ] }} }}
        ] }}"#
    );
    assert_same_pixels(
        &text_pixels(&renderer, &text_project("", &composition, "")),
        &expected,
        "a text node",
    );
}

#[test]
fn a_text_generator_needs_fonts_and_its_text_prepared() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    let project = text_project(
        r#"{ "id": "title", "kind": "generated", "generator": { "type": "text", "text": "Title" } },"#,
        "",
        r#", { "id": "titles", "name": "Titles", "kind": "video", "clips": [
            { "id": "t", "source_id": "title", "timeline_range": { "start": 0, "end": 240000 },
              "source_range": { "start": 0, "end": 240000 } } ] }"#,
    );
    assert!(project.draws_text());
    assert!(!text_project("", "", "").draws_text());
    let size = RenderSize::new(160, 90).expect("size");
    let time = MediaTime::from_ticks(120_000);
    let error = crate::TextTextures::new()
        .prepare_at(&renderer, &project, time, size)
        .expect_err("no fonts");
    assert_eq!(
        error.to_string(),
        "the project shows text, but no fonts were registered"
    );
    // Unprepared text fails rather than drawing without it.
    let frame = project.evaluate(time).expect("frame");
    assert_eq!(
        renderer
            .render_frame(size, &frame, &CaptionFrames(&crate::TextTextures::new()))
            .err(),
        Some(RenderError::MissingText)
    );
}

/// [`caption_project`] with a full-frame matte over a small green dot, with the two tracks at
/// several positions. Each case gives its name, project and whether the dot is drawn during the
/// first cue.
fn matte_caption_projects() -> [(&'static str, crate::EngineProject, bool); 5] {
    let sources = r#"
        { "id": "white", "kind": "generated", "generator": { "type": "fill", "paint": {
            "type": "solid", "color": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } } } },
        { "id": "dot", "kind": "generated", "generator": { "type": "shapes", "items": [
                { "type": "rectangle", "center": { "mode": "constant", "value": { "x": 0.05, "y": 0.05 } },
                  "size": { "mode": "constant", "value": { "x": 0.05, "y": 0.05 } } },
                { "type": "fill", "paint": { "mode": "constant", "value": { "type": "solid", "color": { "red": 0, "green": 1, "blue": 0, "alpha": 1 } } } } ] } },"#;
    let matte_track = r#"
        { "id": "mattes", "name": "Mattes", "kind": "video", "clips": [
          { "id": "m", "source_id": "white", "timeline_range": { "start": 0, "end": 360000 },
            "source_range": { "start": 0, "end": 360000 } } ] },"#;
    let user_track = |start: i64| {
        format!(
            r#"
        {{ "id": "users", "name": "Users", "kind": "video", "clips": [
          {{ "id": "x", "source_id": "dot", "timeline_range": {{ "start": {start}, "end": 360000 }},
            "source_range": {{ "start": 0, "end": {span} }},
            "matte": {{ "source": "m", "mode": "alpha" }} }} ] }},"#,
            span = 360_000 - start
        )
    };
    let late = user_track(300_000);
    let early = user_track(0);
    let last = |track: &str| format!(",{}", track.trim_end().trim_end_matches(','));
    [
        (
            "unused matte under the captions, its user on top",
            CaptionExtraTracks {
                under_captions: matte_track,
                top: &last(&late),
                ..CaptionExtraTracks::default()
            },
            false,
        ),
        (
            "unused matte under the captions, its user at the bottom",
            CaptionExtraTracks {
                bottom: &late,
                under_captions: matte_track,
                ..CaptionExtraTracks::default()
            },
            false,
        ),
        (
            "unused matte over the captions",
            CaptionExtraTracks {
                over_captions: matte_track,
                top: &last(&late),
                ..CaptionExtraTracks::default()
            },
            false,
        ),
        (
            "unused matte at the bottom",
            CaptionExtraTracks {
                bottom: matte_track,
                top: &last(&late),
                ..CaptionExtraTracks::default()
            },
            false,
        ),
        (
            "drawn matte under the captions",
            CaptionExtraTracks {
                under_captions: matte_track,
                top: &last(&early),
                ..CaptionExtraTracks::default()
            },
            true,
        ),
    ]
    .map(|(case, tracks, drawn)| (case, caption_project_with(sources, tracks), drawn))
}

/// An unreferenced matte is not drawn, and a caption keeps its track-order place regardless.
#[test]
fn a_caption_stays_under_the_track_after_it_over_a_matte_no_clip_uses() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    pollster::block_on(renderer.register_effect(alpha2_render::track_matte_definition()))
        .expect("the matte compiles");
    let mut captions = crate::TextTextures::new();
    captions
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    let size = RenderSize::new(160, 90).expect("size");
    let mut render = |project: &crate::EngineProject, ticks: i64| {
        let frame = project
            .evaluate(MediaTime::from_ticks(ticks))
            .expect("frame");
        captions.prepare(&renderer, &frame, size).expect("captions");
        let output = renderer
            .render_frame(size, &frame, &CaptionFrames(&captions))
            .expect("frame renders");
        read_rgba8(&renderer, &output.texture.expect("complete"))
    };
    let ticks = 60_000;
    let baseline = render(&caption_project(), ticks);
    let at = |pixels: &[u8], x: usize, y: usize| {
        pixels[(y * 160 + x) * 4..(y * 160 + x) * 4 + 4].to_vec()
    };
    assert_eq!(at(&baseline, 80, 81), [255, 0, 0, 255], "the square");
    let mut wrong = Vec::new();
    for (case, project, drawn) in matte_caption_projects() {
        let frame = render(&project, ticks);
        let right = if drawn {
            at(&frame, 8, 4) == [0, 255, 0, 255]
                && at(&frame, 80, 81) == at(&baseline, 80, 81)
                && at(&frame, 56, 80) == at(&baseline, 56, 80)
        } else {
            frame == baseline
        };
        if !right {
            wrong.push(format!(
                "{case}: the square's pixel is {:?}",
                at(&frame, 80, 81)
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The frame at one second: a grey backdrop under a text generator drawing `text` in an
/// optional JSON style, prepared in `texts`.
fn titled_frame(
    renderer: &Renderer,
    texts: &mut crate::TextTextures,
    size: RenderSize,
    text: Option<(&str, &str)>,
) -> Vec<u8> {
    let (width, height) = (size.width, size.height);
    let source = text.map_or_else(String::new, |(text, style)| {
        format!(
            r#"{{ "id": "title", "kind": "generated", "generator": {{ "type": "text",
                "text": {text:?}, "style": {style} }} }},"#
        )
    });
    let track = if text.is_some() {
        r#", { "id": "titles", "name": "Titles", "kind": "video", "clips": [
            { "id": "t", "source_id": "title", "timeline_range": { "start": 0, "end": 240000 },
              "source_range": { "start": 0, "end": 240000 } } ] }"#
    } else {
        ""
    };
    let project = crate::EngineProject::new(
        alpha2_model::Project::from_json(&format!(
            r#"{{ "schema_version": 1, "id": "p", "name": "P",
              "settings": {{ "width": {width}, "height": {height}, "frame_rate": {{ "num": 30, "den": 1 }},
                "sample_rate": 48000 }},
              "sources": [ {source}
                {{ "id": "grey", "kind": "generated", "generator": {{ "type": "fill", "paint": {{
                  "type": "solid", "color": {{ "red": 0.3, "green": 0.3, "blue": 0.3, "alpha": 1 }} }} }} }} ],
              "timeline": {{ "tracks": [
                {{ "id": "back", "name": "Back", "kind": "video", "clips": [
                  {{ "id": "backdrop", "source_id": "grey", "timeline_range": {{ "start": 0, "end": 240000 }},
                    "source_range": {{ "start": 0, "end": 240000 }} }} ] }} {track} ] }} }}"#
        ))
        .expect("a valid project"),
    )
    .expect("indexed");
    let time = MediaTime::from_ticks(120_000);
    texts
        .prepare_at(renderer, &project, time, size)
        .expect("text");
    let frame = project.evaluate(time).expect("frame");
    let output = renderer
        .render_frame(size, &frame, &CaptionFrames(texts))
        .expect("frame renders");
    read_rgba8(renderer, &output.texture.expect("complete"))
}

#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss
)]
fn a_text_measure_bounds_the_pixels_a_frame_draws_of_it() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    let (width, height) = (320_u32, 180_u32);
    let size = RenderSize::new(width, height).expect("size");
    let mut texts = crate::TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    let red = r#""fill": { "red": 1, "green": 0, "blue": 0, "alpha": 1 }"#;
    let grey = titled_frame(&renderer, &mut texts, size, None);
    let cases = [
        ("default", "Qgjy Title", format!("{{ {red} }}")),
        (
            "outlined top left",
            "Outlined",
            format!(
                r#"{{ {red}, "font_size": 0.12, "align": "start", "position": {{ "x": 0.1, "y": 0.1 }},
                    "anchor": {{ "x": 0, "y": 0 }},
                    "strokes": [{{ "color": {{ "red": 0, "green": 0, "blue": 0, "alpha": 1 }}, "width": 0.1 }}] }}"#
            ),
        ),
        (
            "boxed right",
            "One\nlonger line",
            format!(
                r#"{{ {red}, "font_size": 0.1, "align": "end", "max_width": 0.5,
                    "position": {{ "x": 0.9, "y": 0.5 }}, "anchor": {{ "x": 1, "y": 0.5 }},
                    "background": {{ "color": {{ "red": 0, "green": 0, "blue": 0.4, "alpha": 0.6 }}, "padding": 0.3 }} }}"#
            ),
        ),
        (
            "wrapped tight",
            "a paragraph wrapped onto lines",
            format!(
                r#"{{ {red}, "font_size": 0.09, "max_width": 0.4, "line_height": 0.9,
                    "position": {{ "x": 0.37, "y": 0.43 }}, "anchor": {{ "x": 0.3, "y": 0.6 }} }}"#
            ),
        ),
    ];
    for (label, text, style_json) in cases {
        let style: alpha2_model::TextStyle = serde_json::from_str(&style_json).expect("style");
        let at = alpha2_layout::TextAt::from(text);
        let bounds = texts.measure(&at, &style, size).expect("measures");
        // The layout box's anchor lies at the position.
        let layout = bounds.layout;
        let anchored = [
            layout.left + style.anchor.x * (layout.right - layout.left),
            layout.top + style.anchor.y * (layout.bottom - layout.top),
        ];
        assert!(
            (anchored[0] - style.position.x).abs() < 1e-4
                && (anchored[1] - style.position.y).abs() < 1e-4,
            "{label}: {layout:?} anchors at {anchored:?}"
        );
        let pixels = titled_frame(&renderer, &mut texts, size, Some((text, &style_json)));
        let mut drawn = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for (index, (pixel, backdrop)) in pixels.chunks(4).zip(grey.chunks(4)).enumerate() {
            if pixel != backdrop {
                let (x, y) = (
                    (index % width as usize) as i64,
                    (index / width as usize) as i64,
                );
                drawn = (
                    drawn.0.min(x),
                    drawn.1.min(y),
                    drawn.2.max(x + 1),
                    drawn.3.max(y + 1),
                );
            }
        }
        let ink = bounds.ink.expect("the text draws");
        let ink = [
            ink.left * width as f32,
            ink.top * height as f32,
            ink.right * width as f32,
            ink.bottom * height as f32,
        ];
        let drawn = [drawn.0, drawn.1, drawn.2, drawn.3].map(|edge| edge as f32);
        // Sampled between pixels, the texture's edge spreads a pixel into each neighbour.
        for side in 0..4 {
            let inward = if side < 2 { 1.0 } else { -1.0 };
            let past = (drawn[side] - ink[side]) * inward;
            assert!(
                (-2.0..=2.0).contains(&past),
                "{label}: ink {ink:?} against the drawn {drawn:?}"
            );
        }
        let content = bounds.content;
        assert!(
            content.left >= layout.left - 1e-4
                && content.right <= layout.right + 1e-4
                && content.top >= layout.top - 1e-4
                && content.bottom <= layout.bottom + 1e-4,
            "{label}: {content:?} outside {layout:?}"
        );
    }
}

/// A text slide's frame is fully keyed, so its result can be reused.
#[test]
fn a_frame_of_text_and_captions_has_a_complete_cache_key() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    let project = text_project(
        &format!(
            r#"{{ "id": "title", "kind": "generated", "generator": {{ "type": "text", "text": "Title",
                "style": {TEXT_STYLE} }} }},"#
        ),
        "",
        &format!(
            r#", {{ "id": "titles", "name": "Titles", "kind": "video", "clips": [
                {{ "id": "t", "source_id": "title", "timeline_range": {{ "start": 0, "end": 240000 }},
                  "source_range": {{ "start": 0, "end": 240000 }} }} ] }},
              {{ "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {{
                "style": {TEXT_STYLE},
                "cues": [ {{ "timeline_range": {{ "start": 0, "end": 240000 }}, "text": "Caption" }} ] }} }}"#
        ),
    );
    let mut texts = crate::TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    let size = RenderSize::new(160, 90).expect("size");
    let time = MediaTime::from_ticks(120_000);
    texts
        .prepare_at(&renderer, &project, time, size)
        .expect("text");
    let frame = project.evaluate(time).expect("frame");
    let frames = CaptionFrames(&texts);
    let built = renderer
        .build_frame_graph(size, &frame, &frames)
        .expect("a graph");
    let graph = built.graph.expect("complete");
    let output = graph.output().expect("an output");
    assert_eq!(
        graph.cache_eligibility(output),
        Ok(alpha2_render::CacheEligibility::Eligible)
    );
}

/// The caption golden drawn by the CPU renderer.
#[test]
fn captions_draw_the_same_cues_on_the_cpu() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let project = caption_project();
    let mut captions = crate::TextTextures::new();
    captions
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    let size = RenderSize::new(160, 90).expect("size");
    let mut render = |ticks: i64| {
        let frame = project
            .evaluate(MediaTime::from_ticks(ticks))
            .expect("frame");
        captions.prepare(&renderer, &frame, size).expect("captions");
        renderer
            .render_frame(size, &frame, &CaptionFrames(&captions))
            .expect("frame renders")
            .texture
            .expect("complete")
            .read_rgba8()
    };
    let (first, second) = (render(116_000), render(120_000));
    let rows = (0..90)
        .flat_map(|row| {
            [&first, &second]
                .into_iter()
                .flat_map(move |pixels| pixels[row * 640..(row + 1) * 640].iter().copied())
        })
        .collect::<Vec<_>>();
    assert_cpu_golden("caption_cues", (320, 90), &rows, 2);
}

fn whole(id: &str, source: &str) -> serde_json::Value {
    serde_json::json!({ "id": id, "source_id": source,
        "timeline_range": { "start": 0, "end": 240_000 },
        "source_range": { "start": 0, "end": 240_000 } })
}

fn run_in(text: &str, family: impl Into<serde_json::Value>) -> serde_json::Value {
    let family = family.into();
    serde_json::json!({ "text": text, "style": { "font_family": family } })
}

fn text_in(family: &str, text: impl Into<serde_json::Value>) -> serde_json::Value {
    let text = text.into();
    serde_json::json!({ "type": "text", "text": text, "style": { "font_family": family } })
}

fn lettered_sources() -> Vec<serde_json::Value> {
    let titles = [
        text_in(
            "Title",
            serde_json::json!([run_in("A", "Run"), run_in("B", serde_json::Value::Null)]),
        ),
        serde_json::json!({ "type": "layout", "root": { "font_family": "Inherited", "children": [
            { "text": { "mode": "constant", "value": "A" } },
            { "font_family": "Node", "children": [ { "text": { "mode": "keyframes", "keyframes": [
                { "time": 0, "value": "A", "interpolation": { "type": "hold" } },
                { "time": 120_000, "value": [run_in("B", "Later")], "interpolation": { "type": "hold" } }
            ] } } ] },
            { "font_family": "Textless" } ] } }),
        text_in("dejavu SANS", "A"),
    ];
    let mut sources = titles
        .iter()
        .enumerate()
        .map(|(at, generator)| {
            serde_json::json!({ "id": format!("s{at}"), "kind": "generated", "generator": generator })
        })
        .collect::<Vec<_>>();
    sources.push(serde_json::json!({ "id": "unused", "kind": "generated",
        "generator": text_in("Unused", "A") }));
    sources
}

fn lettered_project() -> alpha2_model::Project {
    let mut shown = whole("shown", "s0");
    shown["composition"] = serde_json::json!({ "id": "drawn" });
    alpha2_model::Project::from_json(
        &serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 160, "height": 90, "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48_000 },
            "sources": lettered_sources(),
            "compositions": [
                { "id": "drawn", "output": "merge", "nodes": [
                    { "id": "clip", "op": { "type": "clip" } },
                    { "id": "text", "op": { "type": "generator",
                        "generator": text_in("Generator", "A") } },
                    { "id": "loose", "op": { "type": "generator",
                        "generator": text_in("Loose", "A") } },
                    { "id": "merge", "op": { "type": "merge",
                        "layers": [ { "input": "clip" }, { "input": "text" } ] } } ] },
                { "id": "undrawn", "output": "text", "nodes": [
                    { "id": "text", "op": { "type": "generator",
                        "generator": text_in("Undrawn", "A") } } ] } ],
            "data": [ { "id": "speech", "anchor": { "type": "timeline" }, "kind": "words", "words": [
                { "start": 0, "end": 60_000, "text": "A", "speaker": "Ann" },
                { "start": 120_000, "end": 200_000, "text": "B", "speaker": "Bob" } ] } ],
            "timeline": { "tracks": [
                { "id": "t0", "name": "T", "kind": "video", "clips": [ shown ] },
                { "id": "t1", "name": "T", "kind": "video", "clips": [ whole("c1", "s1") ] },
                { "id": "t2", "name": "T", "kind": "video", "clips": [ whole("c2", "s2") ] },
                { "id": "t3", "name": "T", "kind": "caption", "captions": {
                    "style": { "font_family": "Cues" },
                    "styles": { "loud": { "font_family": "Loud" }, "idle": { "font_family": "Idle" },
                        "Cid": { "font_family": "Cid" } },
                    "cues": [
                        { "timeline_range": { "start": 0, "end": 60_000 }, "text": "A" },
                        { "timeline_range": { "start": 60_000, "end": 120_000 }, "text": "A", "style": "loud" },
                        { "timeline_range": { "start": 120_000, "end": 180_000 }, "text": [run_in("A", "Cue run")],
                          "speaker": "Cid" } ] } },
                { "id": "t4", "name": "T", "kind": "caption", "captions": {
                    "from_words": { "data": "speech", "max_chars": 40 },
                    "style": { "font_family": "Spoken" },
                    "styles": { "Bob": { "font_family": "Bob" } },
                    "speaker_label": { "style": { "font_family": "Label" } } } } ] }
        })
        .to_string(),
    )
    .expect("a valid project")
}

#[test]
fn the_families_a_project_asks_for_are_those_its_drawn_frames_ask_for() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    pollster::block_on(renderer.register_effect(alpha2_render::generator_definition()))
        .expect("the generator compiles");
    let project = lettered_project();
    let asked = project.font_families();
    let engine = crate::EngineProject::new(project).expect("indexed");
    let mut texts = crate::TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    let size = RenderSize::new(160, 90).expect("size");
    for frame in 0..60 {
        texts
            .prepare_at(
                &renderer,
                &engine,
                MediaTime::from_ticks(frame * 4_000),
                size,
            )
            .expect("text");
    }
    let drawn = texts.unmatched_font_families();
    assert_eq!(
        drawn,
        [
            "Bob",
            "Cid",
            "Cue run",
            "Cues",
            "Generator",
            "Inherited",
            "Label",
            "Later",
            "Loud",
            "Node",
            "Run",
            "Spoken",
            "Title"
        ]
    );
    assert_eq!(
        asked
            .into_iter()
            .filter(|family| family != "dejavu SANS")
            .collect::<Vec<_>>(),
        drawn
    );
}
