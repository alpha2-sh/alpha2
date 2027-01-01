//! Motion blur: marked clips and transform nodes averaged over the project's shutter.

use super::super::shutter::{FrameMotion, Motion, Placement};
use super::*;
use crate::EngineProject;
use alpha2_render::CpuRenderer;

const W: u32 = 96;
const H: u32 = 48;
const END: i64 = 240_000;
const AT: i64 = 120_000;

fn size() -> RenderSize {
    RenderSize::new(W, H).expect("size")
}

fn linear(from: &str, to: &str) -> String {
    format!(
        r#"{{ "mode": "keyframes", "keyframes": [
            {{ "time": 0, "value": {from}, "interpolation": {{ "type": "linear" }} }},
            {{ "time": {END}, "value": {to}, "interpolation": {{ "type": "linear" }} }} ] }}"#
    )
}

fn point(x: f32, y: f32) -> String {
    format!(r#"{{ "x": {x}, "y": {y} }}"#)
}

fn panning(travel: f32, canvas_width: u32) -> String {
    #[expect(clippy::cast_precision_loss, reason = "a canvas width far below 2^24")]
    let half = travel * 60.0 / canvas_width as f32;
    format!(
        r#""position": {}"#,
        linear(&point(0.5 - half, 0.5), &point(0.5 + half, 0.5))
    )
}

fn clip(id: &str, source: &str, extra: &str) -> String {
    format!(
        r#"{{ "id": "{id}", "source_id": "{source}", "timeline_range": {{ "start": 0, "end": {END} }},
            "source_range": {{ "start": 0, "end": {END} }} {extra} }}"#
    )
}

fn track(id: &str, clips: &[String], transitions: &str) -> String {
    format!(
        r#"{{ "id": "{id}", "name": "{id}", "kind": "video", "clips": [{}], "transitions": [{transitions}] }}"#,
        clips.join(", ")
    )
}

fn moving(visual: &str, extra: &str) -> String {
    clip(
        "card",
        "card",
        &format!(r#", "motion_blur": true, "visual": {{ {visual} }} {extra}"#),
    )
}

struct Document<'a> {
    canvas: (u32, u32),
    settings: &'a str,
    compositions: &'a str,
    tracks: &'a [String],
}

impl Default for Document<'_> {
    fn default() -> Self {
        Self {
            canvas: (W, H),
            settings: "",
            compositions: "",
            tracks: &[],
        }
    }
}

fn project(document: &Document<'_>) -> EngineProject {
    let (width, height) = document.canvas;
    let json = format!(
        r#"{{ "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": {width}, "height": {height}, "frame_rate": {{ "num": 30, "den": 1 }},
            "sample_rate": 48000 {settings} }},
          "sources": [
            {{ "id": "card", "kind": "generated", "generator": {{ "type": "shapes", "items": [
              {{ "type": "rectangle", "center": {{ "mode": "constant", "value": {{ "x": 0.5, "y": 0.5 }} }},
                "size": {{ "mode": "constant", "value": {{ "x": 0.25, "y": 0.5 }} }} }},
              {{ "type": "fill", "paint": {{ "mode": "constant", "value": {{ "type": "linear_gradient",
                "start": {{ "x": 0.375, "y": 0.25 }}, "end": {{ "x": 0.625, "y": 0.75 }}, "stops": [
                  {{ "offset": 0, "color": {{ "red": 0.95, "green": 0.85, "blue": 0.2, "alpha": 1 }} }},
                  {{ "offset": 0.45, "color": {{ "red": 0.9, "green": 0.3, "blue": 0.1, "alpha": 1 }} }},
                  {{ "offset": 0.55, "color": {{ "red": 0.05, "green": 0.1, "blue": 0.4, "alpha": 1 }} }},
                  {{ "offset": 1, "color": {{ "red": 0.2, "green": 0.6, "blue": 0.95, "alpha": 1 }} }} ] }} }} }} ] }} }},
            {{ "id": "stripes", "kind": "generated", "generator": {{ "type": "fill", "paint": {{
              "type": "linear_gradient", "start": {{ "x": 0, "y": 0 }}, "end": {{ "x": 1, "y": 0 }}, "stops": [
                {{ "offset": 0, "color": {{ "red": 0.1, "green": 0.2, "blue": 0.7, "alpha": 1 }} }},
                {{ "offset": 1, "color": {{ "red": 0.8, "green": 0.7, "blue": 0.3, "alpha": 1 }} }} ] }} }} }},
            {{ "id": "disc", "kind": "generated", "generator": {{ "type": "shapes", "items": [
              {{ "type": "ellipse", "center": {{ "mode": "constant", "value": {{ "x": 0.5, "y": 0.5 }} }},
                "size": {{ "mode": "constant", "value": {{ "x": 0.4, "y": 0.8 }} }} }},
              {{ "type": "fill", "paint": {{ "mode": "constant", "value": {{ "type": "solid",
                "color": {{ "red": 1, "green": 1, "blue": 1, "alpha": 1 }} }} }} }} ] }} }},
            {{ "id": "racing-board", "kind": "generated", "generator": {{ "type": "effect", "effect": {{
              "id": "alpha2.generator.checkerboard", "version": 1, "params": {{
                "size": {{ "mode": "constant", "value": {{ "type": "float", "value": 0.25 }} }},
                "offset": {{ "mode": "keyframes", "keyframes": [
                  {{ "time": 0, "value": {{ "type": "vec2", "value": [0, 0] }}, "interpolation": {{ "type": "linear" }} }},
                  {{ "time": {END}, "value": {{ "type": "vec2", "value": [30, 0] }}, "interpolation": {{ "type": "hold" }} }} ] }} }} }} }} }},
            {{ "id": "adjust", "kind": "adjustment" }},
            {{ "id": "video", "kind": "video", "locator": "video.mp4" }}
          ],
          "compositions": [ {compositions} ],
          "timeline": {{ "tracks": [ {tracks} ] }} }}"#,
        settings = document.settings,
        compositions = document.compositions,
        tracks = document.tracks.join(", "),
    );
    let project = alpha2_model::Project::from_json(&json).expect("a valid project");
    EngineProject::new(project).expect("indexed")
}

fn one_card(visual: &str, extra: &str) -> EngineProject {
    project(&Document {
        tracks: &[track("cards", &[moving(visual, extra)], "")],
        ..Document::default()
    })
}

fn project_with_shutter(shutter: &str, visual: &str) -> EngineProject {
    project(&Document {
        settings: &format!(r#", "shutter": {shutter}"#),
        tracks: &[track("cards", &[moving(visual, "")], "")],
        ..Document::default()
    })
}

fn gpu_renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("built-ins compile");
    renderer
}

fn draw(renderer: &Renderer, frame: &FrameDesc<'_>, size: RenderSize) -> Vec<u8> {
    let scope = gpu()
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let output = renderer
        .render_frame(size, frame, &MissingFrames)
        .expect("frame renders");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    read_rgba8(renderer, &output.texture.expect("a complete frame"))
}

fn draw_on_cpu(frame: &FrameDesc<'_>) -> Vec<u8> {
    CpuRenderer::new(2)
        .render_frame(size(), frame, &MissingFrames)
        .expect("frame renders")
        .texture
        .expect("a complete frame")
        .read_rgba8()
}

fn frame_at(project: &EngineProject, time: i64) -> FrameDesc<'_> {
    project.evaluate(MediaTime(time)).expect("evaluates")
}

fn over_transparency(project: &EngineProject, time: i64) -> FrameDesc<'_> {
    let mut frame = frame_at(project, time);
    frame.background = None;
    frame
}

fn placement(frame: &FrameDesc<'_>, clip: usize, size: RenderSize) -> Placement {
    let motion = FrameMotion::new(frame, size);
    let clip = &frame.visual[clip];
    motion.placement(
        clip.visual.expect("a visual clip"),
        clip.motion.map(|properties| Motion {
            properties,
            time: frame.time,
            aspect: motion.aspect(),
            context: &clip.data,
        }),
    )
}

fn samples(frame: &FrameDesc<'_>, clip: usize) -> Vec<EvaluatedVisual> {
    match placement(frame, clip, size()) {
        Placement::Averaged(samples) => samples,
        Placement::Plain(visual) => panic!("not averaged: {visual:?}"),
    }
}

fn decoded(code: f32) -> f32 {
    if code <= 0.040_45 {
        code / 12.92
    } else {
        libm::powf((code + 0.055) / 1.055, 2.4)
    }
}

fn encoded(light: f32) -> f32 {
    if light <= 0.003_130_8 {
        light * 12.92
    } else {
        1.055 * libm::powf(light, 1.0 / 2.4) - 0.055
    }
}

fn mean(pictures: &[Vec<u8>], linear_light: bool) -> Vec<u8> {
    #[expect(clippy::cast_precision_loss, reason = "a count of at most 64 pictures")]
    let share = 1.0 / pictures.len() as f32;
    let mut sums = vec![[0.0_f32; 4]; pictures[0].len() / 4];
    for picture in pictures {
        for (sum, pixel) in sums.iter_mut().zip(picture.as_chunks::<4>().0) {
            let alpha = f32::from(pixel[3]) / 255.0;
            for channel in 0..3 {
                let stored = f32::from(pixel[channel]) / 255.0;
                sum[channel] += share
                    * if linear_light && alpha > 0.0 {
                        decoded(stored / alpha) * alpha
                    } else {
                        stored
                    };
            }
            sum[3] += share * alpha;
        }
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a value clamped to 0..=255"
    )]
    let code = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    sums.iter()
        .flat_map(|sum| {
            let alpha = sum[3];
            let stored = |channel: usize| {
                if linear_light && alpha > 0.0 {
                    encoded(sum[channel] / alpha) * alpha
                } else {
                    sum[channel]
                }
            };
            [
                code(stored(0)),
                code(stored(1)),
                code(stored(2)),
                code(alpha),
            ]
        })
        .collect()
}

fn mean_of_placements(
    frame: &FrameDesc<'_>,
    clip: usize,
    samples: &[EvaluatedVisual],
    draw: impl Fn(&FrameDesc<'_>) -> Vec<u8>,
) -> Vec<u8> {
    let pictures = samples
        .iter()
        .map(|sample| {
            let mut fixed = frame.clone();
            fixed.visual[clip].visual = Some(*sample);
            fixed.visual[clip].motion = None;
            draw(&fixed)
        })
        .collect::<Vec<_>>();
    mean(
        &pictures,
        frame.blend_space == alpha2_model::BlendSpace::LinearLight,
    )
}

// An 8-bit render target rounds each placement drawn alone and the sum to a code.
fn close(renderer: &Renderer) -> u8 {
    if rgba8_intermediate(renderer) { 2 } else { 1 }
}

// A faint edge stored premultiplied in 8 bits loses colour before it meets a backdrop.
const EIGHT_BIT_OVER_A_BACKGROUND: u8 = 10;

fn worst_difference(actual: &[u8], expected: &[u8]) -> u8 {
    assert_eq!(actual.len(), expected.len());
    actual
        .iter()
        .zip(expected)
        .map(|(actual, expected)| actual.abs_diff(*expected))
        .max()
        .unwrap_or(0)
}

fn unmarked(project: &EngineProject) -> EngineProject {
    let mut document = project.project().clone();
    for track in &mut document.timeline.tracks {
        for clip in &mut track.clips {
            clip.motion_blur = false;
        }
    }
    EngineProject::new(document).expect("indexed")
}

#[test]
fn a_still_layer_marked_for_motion_blur_stores_the_frame_it_stores_unmarked() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let still = one_card(
        r#""position": { "mode": "constant", "value": { "x": 0.41, "y": 0.47 } },
           "rotation_degrees": { "mode": "constant", "value": 13 },
           "opacity": { "mode": "constant", "value": 0.7 }"#,
        "",
    );
    let plain = unmarked(&still);
    let marked = frame_at(&still, AT);
    assert!(marked.visual[0].motion.is_some());
    assert_eq!(
        placement(&marked, 0, size()),
        Placement::Plain(marked.visual[0].visual.expect("visual"))
    );
    assert_eq!(
        draw(&renderer, &marked, size()),
        draw(&renderer, &frame_at(&plain, AT), size())
    );
    assert_eq!(draw_on_cpu(&marked), draw_on_cpu(&frame_at(&plain, AT)));
}

#[test]
fn a_moving_layer_is_the_average_of_its_placements() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = one_card(&panning(6.0, W), "");
    let frame = over_transparency(&project, AT);
    let samples = samples(&frame, 0);
    assert_eq!(samples.len(), 8);
    let blurred = draw(&renderer, &frame, size());
    let reference = mean_of_placements(&frame, 0, &samples, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(
        worst <= close(&renderer),
        "{worst} codes from the mean of the placements"
    );
    let sharp = draw(
        &renderer,
        &over_transparency(&unmarked(&project), AT),
        size(),
    );
    assert!(worst_difference(&blurred, &sharp) > 60);
}

const GOLDEN_CANVAS: (u32, u32) = (192, 108);

fn card_that_moves_and_turns() -> EngineProject {
    project(&Document {
        canvas: GOLDEN_CANVAS,
        settings: r#", "background": { "red": 0.08, "green": 0.09, "blue": 0.12 }"#,
        tracks: &[track(
            "cards",
            &[moving(
                &format!(
                    r#""position": {}, "rotation_degrees": {}"#,
                    linear(&point(0.2, 0.4), &point(0.8, 0.6)),
                    linear("0", "720")
                ),
                "",
            )],
            "",
        )],
        ..Document::default()
    })
}

fn golden_size() -> RenderSize {
    RenderSize::new(GOLDEN_CANVAS.0, GOLDEN_CANVAS.1).expect("size")
}

#[test]
fn a_card_that_moves_and_turns_matches_its_golden() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = card_that_moves_and_turns();
    let frame = frame_at(&project, AT);
    assert_eq!(samples(&frame, 0).len(), 16);
    let tolerance = if rgba8_intermediate(&renderer) {
        EIGHT_BIT_OVER_A_BACKGROUND
    } else {
        2
    };
    assert_golden(
        "motion_blur",
        GOLDEN_CANVAS,
        &draw(&renderer, &frame, golden_size()),
        tolerance,
    );
}

#[test]
fn a_card_that_moves_and_turns_matches_its_golden_on_the_cpu() {
    let project = card_that_moves_and_turns();
    let drawn = CpuRenderer::new(2)
        .render_frame(golden_size(), &frame_at(&project, AT), &MissingFrames)
        .expect("frame renders")
        .texture
        .expect("a complete frame")
        .read_rgba8();
    assert_cpu_golden("motion_blur", GOLDEN_CANVAS, &drawn, 2);
}

#[test]
fn the_average_is_taken_in_the_projects_blend_space() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = project(&Document {
        settings: r#", "blend_space": "srgb_encoded""#,
        tracks: &[track("cards", &[moving(&panning(6.0, W), "")], "")],
        ..Document::default()
    });
    let frame = over_transparency(&project, AT);
    assert_eq!(frame.blend_space, alpha2_model::BlendSpace::SrgbEncoded);
    let samples = samples(&frame, 0);
    let blurred = draw(&renderer, &frame, size());
    let pictures = samples
        .iter()
        .map(|sample| {
            let mut fixed = frame.clone();
            fixed.visual[0].visual = Some(*sample);
            fixed.visual[0].motion = None;
            draw(&renderer, &fixed, size())
        })
        .collect::<Vec<_>>();
    let encoded_mean = worst_difference(&blurred, &mean(&pictures, false));
    assert!(
        encoded_mean <= close(&renderer),
        "{encoded_mean} codes from the encoded mean"
    );
    assert!(worst_difference(&blurred, &mean(&pictures, true)) > 4);
}

#[test]
fn rotation_and_scale_blur_as_translation_does() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = one_card(
        &format!(
            r#""rotation_degrees": {}, "scale": {}"#,
            linear("0", "1440"),
            linear(&point(0.5, 0.5), &point(1.7, 1.3))
        ),
        "",
    );
    let frame = over_transparency(&project, AT);
    let samples = samples(&frame, 0);
    assert_eq!(samples.len(), 16);
    assert!(samples.windows(2).all(|pair| {
        pair[0].rotation_degrees < pair[1].rotation_degrees && pair[0].scale.x < pair[1].scale.x
    }));
    let blurred = draw(&renderer, &frame, size());
    let reference = mean_of_placements(&frame, 0, &samples, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(
        worst <= close(&renderer) + 1,
        "{worst} codes from the mean of the placements"
    );
}

#[test]
fn opacity_is_averaged_with_the_placement() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = project_with_shutter(
        r#"{ "angle_degrees": 720, "phase_degrees": -360 }"#,
        &format!(r#"{}, "opacity": {}"#, panning(1.5, W), linear("0", "1")),
    );
    let frame = over_transparency(&project, 16_000);
    let samples = samples(&frame, 0);
    assert_eq!(samples.len(), 8);
    assert!(samples[0].opacity < 0.055 && samples[7].opacity > 0.078);
    let blurred = draw(&renderer, &frame, size());
    let reference = mean_of_placements(&frame, 0, &samples, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(worst <= 2, "{worst} codes from the mean of the placements");

    let fading_in = project_with_shutter(
        r#"{ "angle_degrees": 720, "phase_degrees": 0 }"#,
        &format!(r#""opacity": {}"#, linear("0", "1")),
    );
    let first = over_transparency(&fading_in, 0);
    assert_eq!(first.visual[0].visual.expect("visual").opacity, 0.0);
    let shown = draw(&renderer, &first, size());
    assert!(shown.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 2));
}

#[test]
fn a_layer_past_its_last_keyframe_or_on_a_value_curve_blurs_at_sub_frame_times() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let position = |after: &str| {
        format!(
            r#""position": {{ "mode": "keyframes", "keyframes": [
                {{ "time": 0, "value": {}, "interpolation": {{ "type": "linear" }} }},
                {{ "time": 60000, "value": {}, "interpolation": {{ "type": "hold" }} }} ] {after} }}"#,
            point(-1.0, 0.5),
            point(0.2, 0.5)
        )
    };
    let turning = r#""rotation_degrees": { "mode": "keyframes", "keyframes": [
        { "time": 0, "value": 0, "interpolation":
          { "type": "value_bezier", "x1": 0.4, "leave": 90, "x2": 0.8, "arrive": -45 } },
        { "time": 240000, "value": 720, "interpolation": { "type": "hold" } } ] }"#;
    let past_the_last_key = 76_000;

    let held = one_card(&position(""), "");
    let frame = frame_at(&held, past_the_last_key);
    assert!(matches!(placement(&frame, 0, size()), Placement::Plain(_)));

    let continued = one_card(&position(r#", "after": "linear""#), "");
    let frame = over_transparency(&continued, past_the_last_key);
    let straight = samples(&frame, 0);
    assert_eq!(straight.len(), 4);
    let shutter = frame.shutter.expect("a shutter");
    for (index, sample) in straight.iter().enumerate() {
        let time = shutter.sample_time(frame.time, u32::try_from(index).expect("few"), 4);
        #[expect(clippy::cast_precision_loss, reason = "tick counts far below 2^24")]
        let expected = 0.2 + 1.2 * (time.ticks() - 60_000) as f32 / 60_000.0;
        assert!((sample.position.x - expected).abs() < 1e-4, "{sample:?}");
    }
    let blurred = draw(&renderer, &frame, size());
    let reference =
        mean_of_placements(&frame, 0, &straight, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(
        worst <= close(&renderer),
        "{worst} codes from the mean of the placements"
    );

    let curved = one_card(turning, "");
    let frame = over_transparency(&curved, AT);
    let turned = samples(&frame, 0);
    assert!(turned.len() >= 4);
    assert!(
        turned
            .windows(2)
            .all(|pair| (pair[0].rotation_degrees - pair[1].rotation_degrees).abs() > 1e-3)
    );
    for (index, sample) in turned.iter().enumerate() {
        let count = u32::try_from(turned.len()).expect("few");
        let time = shutter.sample_time(frame.time, u32::try_from(index).expect("few"), count);
        let motion = frame.visual[0].motion.expect("marked");
        let at_sample = alpha2_eval::sample_visual(
            motion,
            time,
            f64::from(W) / f64::from(H),
            &frame.visual[0].data,
        );
        assert_eq!(*sample, at_sample);
    }
    let blurred = draw(&renderer, &frame, size());
    let reference = mean_of_placements(&frame, 0, &turned, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(
        worst <= close(&renderer) + 1,
        "{worst} codes from the mean of the placements"
    );
}

#[test]
fn a_layer_turning_along_its_path_and_a_stepped_one_are_sampled_between_frames() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let along_a_path = r#""position": { "mode": "path",
        "path": { "subpaths": [ { "closed": false, "vertices": [
            { "point": { "x": 0.23, "y": 0.27 }, "out_tangent": { "x": 0.3, "y": 0 } },
            { "point": { "x": 0.77, "y": 0.73 }, "in_tangent": { "x": 0, "y": -0.26 } } ] } ] },
        "distance": { "mode": "keyframes", "keyframes": [
            { "time": 0, "value": 0, "interpolation": { "type": "linear" } },
            { "time": 60000, "value": 1, "interpolation": { "type": "hold" } } ] } },
        "orient": "path""#;
    let oriented = one_card(along_a_path, "");
    let frame = over_transparency(&oriented, 30_000);
    let shutter = frame.shutter.expect("a shutter");
    let aspect = f64::from(W) / f64::from(H);
    let at_its_own_time = |frame: &FrameDesc<'_>, index: usize, count: usize| {
        let time = shutter.sample_time(
            frame.time,
            u32::try_from(index).expect("few"),
            u32::try_from(count).expect("few"),
        );
        let visual = alpha2_eval::sample_visual(
            frame.visual[0].motion.expect("marked"),
            time,
            aspect,
            &frame.visual[0].data,
        );
        (time, visual)
    };
    let turned = samples(&frame, 0);
    assert!(turned.len() >= 4);
    for (index, sample) in turned.iter().enumerate() {
        assert_eq!(*sample, at_its_own_time(&frame, index, turned.len()).1);
    }
    assert!(turned.windows(2).all(|pair| {
        (pair[0].rotation_degrees - pair[1].rotation_degrees).abs() > 0.05
            && pair[0].position != pair[1].position
    }));
    let blurred = draw(&renderer, &frame, size());
    let reference = mean_of_placements(&frame, 0, &turned, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(
        worst <= close(&renderer) + 1,
        "{worst} codes from the mean of the turned placements"
    );

    let stepped = one_card(
        &format!(
            r#""position": {{ "mode": "keyframes", "keyframes": [
                {{ "time": 0, "value": {}, "interpolation":
                  {{ "type": "steps", "count": 4, "position": "end" }} }},
                {{ "time": {END}, "value": {}, "interpolation": {{ "type": "hold" }} }} ] }}"#,
            point(0.3, 0.5),
            point(0.7, 0.5)
        ),
        "",
    );
    let jump = 120_000;
    let frame = over_transparency(&stepped, jump);
    let jumped = samples(&frame, 0);
    assert!(jumped.len() >= 2);
    let (before, after) = (jumped[0], jumped[jumped.len() - 1]);
    assert!(
        after.position.x - before.position.x > 0.09,
        "{before:?} {after:?}"
    );
    for (index, sample) in jumped.iter().enumerate() {
        let (time, visual) = at_its_own_time(&frame, index, jumped.len());
        assert_eq!(*sample, visual);
        assert_eq!(*sample, if time.ticks() < jump { before } else { after });
    }
    let blurred = draw(&renderer, &frame, size());
    let reference = mean_of_placements(&frame, 0, &jumped, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(
        worst <= close(&renderer),
        "{worst} codes from the mean of the two steps"
    );
}

struct TimedPictures<'a> {
    at_frame: &'a wgpu::TextureView,
    elsewhere: &'a wgpu::TextureView,
    frame_time: MediaTime,
    asked: std::cell::RefCell<Vec<MediaTime>>,
}

impl FrameProvider for TimedPictures<'_> {
    fn texture_for(&self, _: &SourceId, time: MediaTime) -> Option<SourceView<'_>> {
        self.asked.borrow_mut().push(time);
        Some(SourceView::from_wgpu(if time == self.frame_time {
            self.at_frame
        } else {
            self.elsewhere
        }))
    }
}

#[test]
fn the_picture_averaged_is_the_one_at_the_frame_time() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = project(&Document {
        tracks: &[track(
            "videos",
            &[clip(
                "moving",
                "video",
                &format!(
                    r#", "motion_blur": true, "visual": {{ {} }}"#,
                    panning(6.0, W)
                ),
            )],
            "",
        )],
        ..Document::default()
    });
    let frame = frame_at(&project, AT);
    assert_eq!(samples(&frame, 0).len(), 8);
    let green = rgba_texture(&renderer, [0, 200, 0, 255]);
    let red = rgba_texture(&renderer, [200, 0, 0, 255]);
    let pictures = TimedPictures {
        at_frame: &green.create_view(&wgpu::TextureViewDescriptor::default()),
        elsewhere: &red.create_view(&wgpu::TextureViewDescriptor::default()),
        frame_time: frame.visual[0].source_time,
        asked: std::cell::RefCell::default(),
    };
    let output = renderer
        .render_frame(size(), &frame, &pictures)
        .expect("frame renders");
    let pixels = read_rgba8(&renderer, &output.texture.expect("a complete frame"));
    assert!(!pictures.asked.borrow().is_empty());
    assert!(
        pictures
            .asked
            .borrow()
            .iter()
            .all(|time| *time == MediaTime(AT)),
        "{:?}",
        pictures.asked.borrow()
    );
    assert!(pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[0] == 0));
    assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[1] > 150));
}

#[test]
fn a_marked_clip_of_a_generator_effect_places_the_generators_picture_of_the_frame_time() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = project(&Document {
        tracks: &[track(
            "boards",
            &[clip(
                "board",
                "racing-board",
                &format!(
                    r#", "motion_blur": true, "visual": {{ {},
                        "scale": {{ "mode": "constant", "value": {{ "x": 0.5, "y": 0.5 }} }} }}"#,
                    panning(6.0, W)
                ),
            )],
            "",
        )],
        ..Document::default()
    });
    let frame = over_transparency(&project, AT);
    let samples = samples(&frame, 0);
    assert_eq!(samples.len(), 8);
    let blurred = draw(&renderer, &frame, size());
    let reference = mean_of_placements(&frame, 0, &samples, |fixed| draw(&renderer, fixed, size()));
    let worst = worst_difference(&blurred, &reference);
    assert!(
        worst <= close(&renderer),
        "{worst} codes from the mean of the placements of the board at the frame time"
    );
    assert_edges(&draw_on_cpu(&frame), &blurred);
}

fn counts(samples: u32, size: RenderSize) -> Vec<usize> {
    [0.5, 3.0, 20.0, 500.0]
        .into_iter()
        .map(|travel| {
            let project = project(&Document {
                canvas: (1000, 500),
                settings: &format!(r#", "shutter": {{ "samples": {samples} }}"#),
                tracks: &[track("cards", &[moving(&panning(travel, 1000), "")], "")],
                ..Document::default()
            });
            match placement(&frame_at(&project, AT), 0, size) {
                Placement::Averaged(samples) => samples.len(),
                Placement::Plain(_) => 1,
            }
        })
        .collect()
}

#[test]
fn slow_motion_uses_few_samples_and_fast_motion_at_most_the_shutters() {
    let canvas = RenderSize::new(1000, 500).expect("size");
    assert_eq!(counts(64, canvas), [2, 4, 32, 64]);
    assert_eq!(counts(16, canvas), [2, 4, 16, 16]);
    assert_eq!(counts(2, canvas), [2, 2, 2, 2]);
}

#[test]
fn the_sample_count_is_the_same_at_any_render_size() {
    for (width, height) in [(500, 250), (100, 50), (2000, 1000)] {
        let size = RenderSize::new(width, height).expect("size");
        assert_eq!(counts(64, size), [2, 4, 32, 64], "{width}x{height}");
    }
}

fn with_picture<'a>(
    frame: &FrameDesc<'a>,
    clip: usize,
    averaged: &'static SourceId,
) -> FrameDesc<'a> {
    let mut swapped = frame.clone();
    let shown = &mut swapped.visual[clip];
    shown.source_id = averaged;
    shown.generator = None;
    shown.plan = None;
    shown.motion = None;
    shown.visual = Some(visual(Vec2::new(1.0, 1.0), 1.0));
    swapped
}

fn against_its_blurred_picture(renderer: &Renderer, frame: &FrameDesc<'_>, clip: usize) -> u8 {
    assert!(matches!(
        placement(frame, clip, size()),
        Placement::Averaged(_)
    ));
    let mut alone = frame.clone();
    alone.background = None;
    alone.transitions.clear();
    alone.visual = vec![ActiveClip {
        blend_mode: ClipBlendMode::Normal,
        matte: None,
        is_matte: false,
        drawn: true,
        shown: true,
        covered: false,
        covers: false,
        ..frame.visual[clip]
    }];
    let averaged = draw(renderer, &alone, size());
    let texture = rgba_image_texture(renderer, size(), &averaged);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let id = leak(SourceId::new("averaged").expect("valid ID"));
    let swapped = with_picture(frame, clip, id);
    let scope = gpu()
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let expected = renderer
        .render_frame(
            size(),
            &swapped,
            &SingleFrame {
                source: id.clone(),
                texture: &view,
            },
        )
        .expect("frame renders");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    worst_difference(
        &draw(renderer, frame, size()),
        &read_rgba8(renderer, &expected.texture.expect("a complete frame")),
    )
}

#[test]
fn a_blurred_layer_keeps_its_blend_mode_its_transition_and_its_matte() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let backdrop = track("back", &[clip("stripes", "stripes", "")], "");

    let multiplied = project(&Document {
        tracks: &[
            backdrop.clone(),
            track(
                "cards",
                &[moving(&panning(6.0, W), r#", "blend_mode": "multiply""#)],
                "",
            ),
        ],
        ..Document::default()
    });
    let frame = frame_at(&multiplied, AT);
    assert_eq!(frame.visual[1].blend_mode, ClipBlendMode::Multiply);
    let worst = against_its_blurred_picture(&renderer, &frame, 1);
    assert!(worst <= 2, "blend mode: {worst} codes");

    let range = |start: i64, end: i64| {
        format!(
            r#""timeline_range": {{ "start": {start}, "end": {end} }},
               "source_range": {{ "start": {start}, "end": {end} }}"#
        )
    };
    let fading = project(&Document {
        tracks: &[track(
            "cards",
            &[
                format!(
                    r#"{{ "id": "stripes", "source_id": "stripes", {} }}"#,
                    range(0, 130_000)
                ),
                format!(
                    r#"{{ "id": "card", "source_id": "card", {}, "motion_blur": true,
                        "visual": {{ {} }} }}"#,
                    range(110_000, END),
                    panning(6.0, W)
                ),
            ],
            r#"{ "from_clip": "stripes", "to_clip": "card",
                "timeline_range": { "start": 110000, "end": 130000 }, "easing": { "type": "linear" },
                "effect": { "id": "alpha2.transition.fade", "version": 1 } }"#,
        )],
        ..Document::default()
    });
    let frame = frame_at(&fading, AT);
    assert_eq!(frame.transitions.len(), 1);
    let worst = against_its_blurred_picture(&renderer, &frame, 1);
    assert!(worst <= 2, "transition: {worst} codes");

    let matted = project(&Document {
        tracks: &[
            backdrop,
            track("mattes", &[clip("disc", "disc", "")], ""),
            track(
                "cards",
                &[moving(
                    &panning(6.0, W),
                    r#", "matte": { "source": "disc", "mode": "alpha" }"#,
                )],
                "",
            ),
        ],
        ..Document::default()
    });
    let frame = frame_at(&matted, AT);
    assert!(frame.visual[1].is_matte && frame.visual[2].matte.is_some());
    let worst = against_its_blurred_picture(&renderer, &frame, 2);
    assert!(worst <= 2, "matted: {worst} codes");
}

#[test]
fn a_marked_matte_clip_blurs_the_matte() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let backdrop = track("back", &[clip("stripes", "stripes", "")], "");
    let moving_matte = project(&Document {
        tracks: &[
            backdrop,
            track(
                "mattes",
                &[clip(
                    "disc",
                    "disc",
                    &format!(
                        r#", "motion_blur": true, "visual": {{ {},
                            "scale": {{ "mode": "constant", "value": {{ "x": 0.5, "y": 0.5 }} }} }}"#,
                        panning(6.0, W)
                    ),
                )],
                "",
            ),
            track(
                "cards",
                &[clip(
                    "card",
                    "card",
                    r#", "matte": { "source": "disc", "mode": "alpha" }"#,
                )],
                "",
            ),
        ],
        ..Document::default()
    });
    let frame = frame_at(&moving_matte, AT);
    let worst = against_its_blurred_picture(&renderer, &frame, 1);
    assert!(worst <= 2, "moving matte: {worst} codes");
    let sharp = draw(&renderer, &frame_at(&unmarked(&moving_matte), AT), size());
    assert!(worst_difference(&draw(&renderer, &frame, size()), &sharp) > 8);
}

const INVERT: &str = r#"{ "id": "invert", "output": "invert", "nodes": [
    { "id": "clip", "op": { "type": "clip" } },
    { "id": "invert", "op": { "type": "effect", "input": "clip",
      "effect": { "id": "alpha2.effect.invert", "version": 1, "params": {} } } } ] }"#;

#[test]
fn an_adjustment_clips_coverage_blurs_and_the_backdrop_does_not_move() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let backdrop = track("back", &[clip("stripes", "stripes", "")], "");
    let adjusted = project(&Document {
        compositions: INVERT,
        tracks: &[
            backdrop.clone(),
            track(
                "adjust",
                &[clip(
                    "adjust",
                    "adjust",
                    &format!(
                        r#", "motion_blur": true, "composition": {{ "id": "invert" }}, "visual": {{ {},
                            "scale": {{ "mode": "constant", "value": {{ "x": 0.25, "y": 0.5 }} }},
                            "opacity": {{ "mode": "constant", "value": 0.8 }} }}"#,
                        panning(6.0, W)
                    ),
                )],
                "",
            ),
        ],
        ..Document::default()
    });
    let frame = frame_at(&adjusted, AT);
    assert!(frame.visual[1].adjustment);
    let samples = samples(&frame, 1);
    assert_eq!(samples.len(), 8);
    let blurred = draw(&renderer, &frame, size());
    let pictures = samples
        .iter()
        .map(|sample| {
            let mut fixed = frame.clone();
            fixed.visual[1].visual = Some(*sample);
            fixed.visual[1].motion = None;
            draw(&renderer, &fixed, size())
        })
        .collect::<Vec<_>>();
    let worst = worst_difference(&blurred, &mean(&pictures, false));
    assert!(worst <= 2, "{worst} codes from the mean of the coverages");

    let plain = draw(
        &renderer,
        &frame_at(
            &project(&Document {
                tracks: &[backdrop],
                ..Document::default()
            }),
            AT,
        ),
        size(),
    );
    let row = |pixels: &[u8], x: u32| {
        let start = ((H / 2 * W + x) * 4) as usize;
        <[u8; 4]>::try_from(&pixels[start..start + 4]).expect("four bytes")
    };
    for x in [2, 20, 76, 93] {
        assert_eq!(row(&blurred, x), row(&plain, x), "column {x}");
    }
    let centre = row(&blurred, W / 2);
    assert!(centre[0].abs_diff(row(&plain, W / 2)[0]) > 20);
    let sharp = draw(&renderer, &frame_at(&unmarked(&adjusted), AT), size());
    assert!(worst_difference(&blurred, &sharp) > 8);
}

fn moved_in_a_composition(marked: bool) -> EngineProject {
    project(&Document {
        compositions: &format!(
            r#"{{ "id": "moved", "output": "placed", "nodes": [
                {{ "id": "clip", "op": {{ "type": "clip" }} }},
                {{ "id": "placed", "op": {{ "type": "transform", "input": "clip",
                  "motion_blur": {marked}, "transform": {{ {} }} }} }} ] }}"#,
            panning(6.0, W)
        ),
        tracks: &[track(
            "cards",
            &[clip(
                "card",
                "card",
                r#", "composition": { "id": "moved" }"#,
            )],
            "",
        )],
        ..Document::default()
    })
}

#[test]
fn a_transform_node_blurs_inside_a_composition() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let in_node = moved_in_a_composition(true);
    let on_clip = one_card(&panning(6.0, W), "");
    let node_frame = over_transparency(&in_node, AT);
    assert_eq!(node_frame.visual[0].motion, None);
    let blurred = draw(&renderer, &node_frame, size());
    let worst = worst_difference(
        &blurred,
        &draw(&renderer, &over_transparency(&on_clip, AT), size()),
    );
    assert!(worst <= 1, "{worst} codes from the same motion on the clip");
    let sharp = draw(
        &renderer,
        &over_transparency(&moved_in_a_composition(false), AT),
        size(),
    );
    assert!(worst_difference(&blurred, &sharp) > 60);
    let cpu = draw_on_cpu(&node_frame);
    assert_edges(&cpu, &blurred);
}

/// Mirrors the renderer's `Tolerance::Edges`.
fn assert_edges(actual: &[u8], expected: &[u8]) {
    assert_eq!(actual.len(), expected.len());
    let differences = actual
        .iter()
        .zip(expected)
        .map(|(actual, expected)| actual.abs_diff(*expected));
    let worst = differences.clone().max().unwrap_or(0);
    let over_four = differences.filter(|difference| *difference > 4).count();
    assert!(
        worst <= 8 && over_four <= 4,
        "worst {worst} codes, {over_four} samples over four"
    );
}

#[test]
fn the_cpu_renderer_averages_as_the_gpu_does() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    for visual in [
        panning(6.0, W),
        format!(
            r#""rotation_degrees": {}, "scale": {}, "opacity": {}"#,
            linear("0", "1440"),
            linear(&point(0.5, 0.5), &point(1.7, 1.3)),
            linear("0.2", "1")
        ),
    ] {
        let project = project(&Document {
            tracks: &[
                track("back", &[clip("stripes", "stripes", "")], ""),
                track(
                    "cards",
                    &[moving(&visual, r#", "blend_mode": "screen""#)],
                    "",
                ),
            ],
            ..Document::default()
        });
        let frame = frame_at(&project, AT);
        assert!(samples(&frame, 1).len() >= 8);
        assert_edges(&draw_on_cpu(&frame), &draw(&renderer, &frame, size()));
    }
}

#[test]
fn a_quality_profile_caps_the_samples_and_zero_turns_the_shutter_off() {
    use crate::QualityProfile;
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let project = project(&Document {
        settings: r#", "shutter": { "samples": 64 }"#,
        tracks: &[track("cards", &[moving(&panning(70.0, W), "")], "")],
        ..Document::default()
    });
    let capped = |samples: Option<u32>| {
        let mut frame = frame_at(&project, AT);
        QualityProfile::export()
            .with_shutter_samples(samples)
            .cap_shutter(&mut frame);
        frame
    };
    let count = |frame: &FrameDesc<'_>| match placement(frame, 0, size()) {
        Placement::Averaged(samples) => samples.len(),
        Placement::Plain(_) => 1,
    };
    assert_eq!(count(&capped(None)), 64);
    assert_eq!(count(&capped(Some(64))), 64);
    assert_eq!(count(&capped(Some(16))), 16);
    assert_eq!(count(&capped(Some(5))), 4);
    assert_eq!(count(&capped(Some(2))), 2);
    assert_eq!(count(&capped(Some(1))), 1);
    assert_eq!(count(&capped(Some(0))), 1);
    assert_eq!(QualityProfile::export().shutter_samples, None);
    assert_eq!(QualityProfile::preview().shutter_samples, Some(8));
    assert_eq!(
        QualityProfile::export()
            .with_shutter_samples(Some(65))
            .validate(),
        Err(crate::EngineError::InvalidQualityProfile)
    );
    assert_eq!(
        QualityProfile::export()
            .with_shutter_samples(Some(64))
            .validate(),
        Ok(())
    );

    let off = capped(Some(0));
    assert_eq!(off.shutter, None);
    let plain = unmarked(&project);
    let sharp = frame_at(&plain, AT);
    assert_eq!(
        draw(&renderer, &off, size()),
        draw(&renderer, &sharp, size())
    );
    assert_eq!(draw_on_cpu(&off), draw_on_cpu(&sharp));

    let mut player =
        crate::Player::new(QualityProfile::export().with_shutter_samples(Some(0))).expect("player");
    let scope = gpu()
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let shown = player
        .render_at(&project, &renderer, &MissingFrames, MediaTime(AT))
        .expect("renders");
    let presented = read_rgba8(&renderer, shown.texture.expect("a frame"));
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    assert_eq!(presented, draw(&renderer, &sharp, size()));
}

#[test]
fn an_eight_bit_intermediate_sums_every_sample_and_rounds_once() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    let mut eight = Renderer::new(gpu().with_rgba8_intermediate());
    eight.register_builtins().expect("built-ins compile");
    let half_float = !rgba8_intermediate(&renderer);

    for (scale, opacity, background) in [
        (1.0, 1.0, false),
        (0.4, 1.0, false),
        (1.0, 0.06, false),
        (1.0, 1.0, true),
        (0.4, 0.06, true),
    ] {
        let visual = format!(
            r#"{}, "scale": {{ "mode": "constant", "value": {{ "x": {scale}, "y": {scale} }} }},
               "opacity": {{ "mode": "constant", "value": {opacity} }}"#,
            panning(70.0, W)
        );
        let project = project(&Document {
            settings: r#", "shutter": { "samples": 64 }"#,
            tracks: &[track("cards", &[moving(&visual, "")], "")],
            ..Document::default()
        });
        let mut frame = frame_at(&project, AT);
        if !background {
            frame.background = None;
        }
        assert_eq!(samples(&frame, 0).len(), 64);
        let mut of_eight = frame.clone();
        of_eight.shutter = frame.shutter.and_then(|shutter| shutter.capped(8));
        let stored = draw(&eight, &frame, size());
        assert_ne!(stored, draw(&eight, &of_eight, size()));
        if half_float {
            let worst = worst_difference(&stored, &draw(&renderer, &frame, size()));
            assert!(
                worst
                    <= if background {
                        EIGHT_BIT_OVER_A_BACKGROUND
                    } else {
                        1
                    },
                "scale {scale}, opacity {opacity}, background {background}: {worst} codes from \
                 the half-float sum"
            );
        }
    }
}

fn looping(travel: f32) -> String {
    #[expect(clippy::cast_precision_loss, reason = "a canvas width far below 2^24")]
    let half = travel * 30.0 / W as f32;
    let (from, to) = (point(0.5 - half, 0.5), point(0.5 + half, 0.5));
    format!(
        r#""position": {{ "mode": "keyframes", "keyframes": [
            {{ "time": 0, "value": {from}, "interpolation": {{ "type": "linear" }} }},
            {{ "time": 119999, "value": {to}, "interpolation": {{ "type": "hold" }} }},
            {{ "time": 120000, "value": {from}, "interpolation": {{ "type": "linear" }} }},
            {{ "time": 239999, "value": {to}, "interpolation": {{ "type": "hold" }} }} ] }}"#
    )
}

#[test]
fn the_averaged_layer_is_found_again_when_motion_and_picture_repeat() {
    let _lock = gpu_test_lock();
    let renderer = gpu_renderer();
    renderer.set_result_cache_budget(1 << 22);
    let project = one_card(&looping(6.0), "");
    let first_pass = frame_at(&project, 40_000);
    let second_pass = frame_at(&project, 160_000);
    let first_samples = samples(&first_pass, 0);
    assert_eq!(first_samples.len(), 8);
    assert_eq!(first_samples, samples(&second_pass, 0));

    let first = draw(&renderer, &first_pass, size());
    let after_first = renderer.result_cache_stats();
    assert!(after_first.inserts > 0, "{after_first:?}");
    let drawn = renderer.diagnostics().graph_nodes;
    let second = draw(&renderer, &second_pass, size());
    let after_second = renderer.result_cache_stats();
    assert_eq!(second, first);
    assert!(after_second.hits > after_first.hits, "{after_second:?}");
    assert_eq!(after_second.inserts, after_first.inserts);
    assert_eq!(renderer.diagnostics().graph_nodes, drawn);

    let elsewhere = draw(&renderer, &frame_at(&project, 60_000), size());
    assert_ne!(elsewhere, first);
    assert!(renderer.result_cache_stats().inserts > after_second.inserts);
}

#[test]
fn a_trailing_shutter_over_a_still_window_draws_the_windows_placement() {
    let project = project_with_shutter(
        r#"{ "angle_degrees": 180, "phase_degrees": -180 }"#,
        &format!(
            r#""position": {{ "mode": "keyframes", "keyframes": [
                {{ "time": 0, "value": {}, "interpolation": {{ "type": "hold" }} }},
                {{ "time": {AT}, "value": {}, "interpolation": {{ "type": "hold" }} }} ] }}"#,
            point(0.3, 0.5),
            point(0.7, 0.5)
        ),
    );
    let frame = frame_at(&project, AT);
    let xs: Vec<f32> = match placement(&frame, 0, size()) {
        Placement::Plain(visual) => vec![visual.position.x],
        Placement::Averaged(samples) => samples.iter().map(|sample| sample.position.x).collect(),
    };
    assert!(
        xs.iter().all(|x| (x - 0.3).abs() < 1e-6),
        "the shutter closes before the frame time, over the held 0.3: {xs:?}"
    );
}
