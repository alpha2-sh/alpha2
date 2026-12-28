//! Generator effects drawn end to end, as a clip's source and as a composition node.

use super::*;
use crate::EngineProject;
use alpha2_render::CpuRenderer;

const W: u32 = 64;
const H: u32 = 32;
const SECOND: i64 = 120_000;

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("the built-ins compile");
    renderer
}

fn size() -> RenderSize {
    RenderSize::new(W, H).expect("size")
}

fn constant(kind: &str, value: &str) -> String {
    format!(r#"{{ "mode": "constant", "value": {{ "type": "{kind}", "value": {value} }} }}"#)
}

fn generator(id: &str, version: u32, params: &str) -> String {
    format!(
        r#"{{ "type": "effect", "effect": {{ "id": "{id}", "version": {version}, "params": {{ {params} }} }} }}"#
    )
}

fn board(offset: &str) -> String {
    generator(
        "alpha2.generator.checkerboard",
        1,
        &format!(
            r#""size": {size}, "color_a": {red}, "color_b": {blue}, "offset": {offset}"#,
            size = constant("float", "0.25"),
            red = constant("color", "[1, 0, 0, 1]"),
            blue = constant("color", "[0, 0, 1, 1]"),
        ),
    )
}

fn still_board() -> String {
    board(&constant("vec2", "[0, 0]"))
}

fn board_moving_one_square_right_in_a_second() -> String {
    board(
        r#"{ "mode": "keyframes", "keyframes": [
            { "time": 0, "value": { "type": "vec2", "value": [0, 0] },
              "interpolation": { "type": "linear" } },
            { "time": 120000, "value": { "type": "vec2", "value": [0.25, 0] },
              "interpolation": { "type": "hold" } } ] }"#,
    )
}

fn project(sources: &str, compositions: &str, clip: &str) -> EngineProject {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": {W}, "height": {H}, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [ {sources} ],
          "compositions": [ {compositions} ],
          "timeline": {{ "tracks": [
            {{ "id": "t1", "name": "V", "kind": "video", "clips": [ {clip} ] }}
          ] }}
        }}"#
    );
    let project = alpha2_model::Project::from_json(&json).expect("a valid project");
    EngineProject::new(project).expect("indexed")
}

fn generated(id: &str, generator: &str) -> String {
    format!(r#"{{ "id": "{id}", "kind": "generated", "generator": {generator} }}"#)
}

fn clip(source: &str, extra: &str) -> String {
    format!(
        r#"{{ "id": "c", "source_id": "{source}", "timeline_range": {{ "start": 60000, "end": 180000 }},
              "source_range": {{ "start": 0, "end": 120000 }} {extra} }}"#
    )
}

fn drawn(renderer: &Renderer, project: &EngineProject, time: i64) -> Vec<u8> {
    let frame = project.evaluate(MediaTime(time)).expect("evaluates");
    let gpu = gpu();
    let scope = gpu.device().push_error_scope(wgpu::ErrorFilter::Validation);
    let output = renderer
        .render_frame(size(), &frame, &MissingFrames)
        .expect("frame renders");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    assert!(output.report.is_complete(), "{:?}", output.report);
    read_rgba8(renderer, &output.texture.expect("a complete frame"))
}

fn drawn_on_cpu(project: &EngineProject, time: i64) -> Result<Vec<u8>, RenderError> {
    let frame = project.evaluate(MediaTime(time)).expect("evaluates");
    let output = CpuRenderer::new(2).render_frame(size(), &frame, &MissingFrames)?;
    assert!(output.report.is_complete(), "{:?}", output.report);
    Ok(output.texture.expect("a complete frame").read_rgba8())
}

fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let start = ((y * W + x) * 4) as usize;
    pixels[start..start + 4].try_into().expect("four bytes")
}

fn generator_whose_red_is_its_time_in_seconds() -> EffectDef {
    EffectDef {
        id: "test.clock".into(),
        version: 1,
        kind: EffectKind::Generator,
        inputs: Vec::new(),
        params: Vec::new(),
        resources: Vec::new(),
        wgsl_body: "fn generate(uv: vec2f) -> vec4f { \
                    return vec4f(f32(time_ticks().x) / 120000.0, 0.0, 0.0, 1.0); }"
            .into(),
        time_scale: None,
        tier_min: CapabilityTier::TierB,
        license: Some("MIT".into()),
        description: None,
    }
}

#[test]
fn a_generator_effect_source_draws_without_a_host_frame() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let project = project(&generated("board", &still_board()), "", &clip("board", ""));
    for pixels in [
        drawn(&renderer, &project, 90_000),
        drawn_on_cpu(&project, 90_000).expect("the CPU renderer draws built-in generators"),
    ] {
        assert_eq!(at(&pixels, 35, 19), RED);
        assert_eq!(at(&pixels, 28, 19), BLUE);
        assert_eq!(at(&pixels, 28, 12), RED);
        assert_eq!(at(&pixels, 43, 19), BLUE);
    }
    let node = format!(
        r#"{{ "id": "look", "nodes": [ {{ "id": "made", "op": {{ "type": "generator", "generator": {} }} }} ],
              "output": "made" }}"#,
        still_board()
    );
    let white = generated(
        "white",
        r#"{ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } }"#,
    );
    let as_node = self::project(
        &white,
        &node,
        &clip("white", r#", "composition": { "id": "look" }"#),
    );
    for pixels in [
        drawn(&renderer, &as_node, 90_000),
        drawn_on_cpu(&as_node, 90_000).expect("the CPU renderer draws built-in generators"),
    ] {
        assert_eq!(at(&pixels, 35, 19), RED);
        assert_eq!(at(&pixels, 28, 19), BLUE);
    }
}

#[test]
fn a_generator_node_feeds_an_effects_named_input() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let ramp = generated(
        "ramp",
        r#"{ "type": "fill", "paint": { "type": "linear_gradient",
            "start": { "x": 0, "y": 0.5 }, "end": { "x": 1, "y": 0.5 },
            "stops": [ { "offset": 0, "color": { "red": 0, "green": 0, "blue": 0, "alpha": 1 } },
                       { "offset": 1, "color": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } } ] } }"#,
    );
    let squares_pushing_four_pixels_right_or_left = generator(
        "alpha2.generator.checkerboard",
        1,
        &format!(
            r#""size": {size}, "color_a": {right}, "color_b": {left}"#,
            size = constant("float", "0.5"),
            right = constant("color", "[1, 0.5, 0.5, 1]"),
            left = constant("color", "[0, 0.5, 0.5, 1]"),
        ),
    );
    let displaced = format!(
        r#"{{ "id": "look", "nodes": [
            {{ "id": "clip", "op": {{ "type": "clip" }} }},
            {{ "id": "map", "op": {{ "type": "generator", "generator": {map} }} }},
            {{ "id": "moved", "op": {{ "type": "effect", "input": "clip", "inputs": {{ "map": "map" }},
                "effect": {{ "id": "alpha2.effect.displacement-map", "version": 1,
                             "params": {{ "amount_x": {amount}, "amount_y": {none} }} }} }} }} ],
            "output": "moved" }}"#,
        map = squares_pushing_four_pixels_right_or_left,
        amount = constant("float", "0.125"),
        none = constant("float", "0"),
    );
    let plain = project(&ramp, "", &clip("ramp", ""));
    let moved = project(
        &ramp,
        &displaced,
        &clip("ramp", r#", "composition": { "id": "look" }"#),
    );
    for (plain, moved) in [
        (
            drawn(&renderer, &plain, 90_000),
            drawn(&renderer, &moved, 90_000),
        ),
        (
            drawn_on_cpu(&plain, 90_000).expect("cpu"),
            drawn_on_cpu(&moved, 90_000).expect("cpu"),
        ),
    ] {
        for (x, y, from) in [(36, 20, 40), (24, 20, 20), (20, 8, 24), (40, 8, 36)] {
            assert_rgba8_near(&at(&moved, x, y), &at(&plain, from, y), 1);
            assert_ne!(at(&moved, x, y), at(&plain, x, y), "({x}, {y}) moved");
        }
    }
}

#[test]
fn generator_parameters_animate_in_picture_time_through_the_time_map() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let shown = |extra: &str| {
        project(
            &generated("board", &board_moving_one_square_right_in_a_second()),
            "",
            &clip("board", extra),
        )
    };
    let forward = shown("");
    let first = drawn(&renderer, &forward, 60_000);
    assert_eq!(
        at(&first, 35, 19),
        RED,
        "picture time 0 at the clip's start"
    );
    assert_eq!(at(&first, 28, 19), BLUE);
    let half = drawn(&renderer, &forward, 60_000 + SECOND / 2);
    assert_eq!(at(&half, 38, 19), RED, "half a square to the right");
    assert_eq!(at(&half, 33, 19), BLUE);
    let last = drawn(&renderer, &forward, 60_000 + SECOND - 4_000);
    assert_eq!(at(&last, 37, 19), BLUE, "nearly a whole square");

    let reversed = shown(r#", "time_map": { "type": "reverse" }"#);
    assert_eq!(
        drawn(&renderer, &reversed, 60_000 + SECOND - 4_000),
        first,
        "a reversed clip ends on picture time 0"
    );
    assert_eq!(at(&drawn(&renderer, &reversed, 60_000), 37, 19), BLUE);

    let frozen = shown(r#", "time_map": { "type": "freeze", "source_time": 60000 }"#);
    for time in [60_000, 100_000, 60_000 + SECOND - 4_000] {
        assert_eq!(drawn(&renderer, &frozen, time), half, "frozen at {time}");
    }
    assert_eq!(
        drawn_on_cpu(&forward, 60_000 + SECOND / 2).expect("cpu"),
        half
    );
}

#[test]
fn a_still_generator_is_found_again_in_the_result_cache() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    renderer.set_result_cache_budget(1 << 20);
    let frames = |project: &EngineProject, times: [i64; 2]| {
        times.map(|time| {
            let nodes = renderer.diagnostics().graph_nodes;
            let pixels = drawn(&renderer, project, time);
            (pixels, renderer.diagnostics().graph_nodes - nodes)
        })
    };
    let still = project(&generated("board", &still_board()), "", &clip("board", ""));
    let [(first, drawn_first), (later, drawn_later)] = frames(&still, [60_000, 100_000]);
    assert!(drawn_first > 0);
    assert_eq!(
        (later, drawn_later),
        (first, 0),
        "a generator that cannot read the time is one picture at every time"
    );
    assert!(renderer.result_cache_stats().hits > 0);

    let moving = project(
        &generated("board", &board_moving_one_square_right_in_a_second()),
        "",
        &clip("board", ""),
    );
    let [(first, _), (later, drawn_later)] = frames(&moving, [60_000, 100_000]);
    assert_ne!(later, first);
    assert!(drawn_later > 0, "a keyframed parameter draws anew");
}

#[test]
fn a_host_generator_reads_the_time_it_is_drawn_at() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    pollster::block_on(renderer.register_effect(generator_whose_red_is_its_time_in_seconds()))
        .expect("the generator compiles");
    let clock = generated("clock", &generator("test.clock", 1, ""));
    let red_at = |project: &EngineProject, time: i64| at(&drawn(&renderer, project, time), 8, 8)[0];
    let picture_time_32000 = 68;
    let as_source = project(&clock, "", &clip("clock", ""));
    assert_eq!(red_at(&as_source, 92_000), picture_time_32000);
    let reversed = project(
        &clock,
        "",
        &clip("clock", r#", "time_map": { "type": "reverse" }"#),
    );
    assert_eq!(red_at(&reversed, 144_000), picture_time_32000);

    let white = generated(
        "white",
        r#"{ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } }"#,
    );
    let composition = |op: &str| {
        format!(
            r#"{{ "id": "look", "nodes": [ {{ "id": "made", "op": {op} }} ], "output": "made" }}"#
        )
    };
    let shown = clip("white", r#", "composition": { "id": "look" }"#);
    let as_node = project(
        &white,
        &composition(&format!(
            r#"{{ "type": "generator", "generator": {} }}"#,
            generator("test.clock", 1, "")
        )),
        &shown,
    );
    assert_eq!(red_at(&as_node, 92_000), picture_time_32000);
    let media_from_16000 = project(
        &format!("{white}, {clock}"),
        &composition(r#"{ "type": "media", "source_id": "clock", "start": 16000 }"#),
        &shown,
    );
    let picture_time_48000 = 102;
    assert_eq!(red_at(&media_from_16000, 92_000), picture_time_48000);
}

#[test]
fn a_host_generator_is_refused_on_the_cpu_renderer_only_when_drawn() {
    let white = generated(
        "white",
        r#"{ "type": "fill", "paint": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } }"#,
    );
    let clock = generated("clock", &generator("test.clock", 1, ""));
    let sources = format!("{white}, {clock}");
    let cpu = CpuRenderer::new(1);

    let unused = project(&sources, "", &clip("white", ""));
    assert_eq!(unused.effects(), [] as [(&str, u32); 0]);
    let frame = unused.evaluate(MediaTime(90_000)).expect("evaluates");
    crate::check_frame_effects(&cpu, &frame).expect("nothing the CPU renderer lacks is drawn");
    drawn_on_cpu(&unused, 90_000).expect("an unused host generator stops nothing");

    let hidden = project(
        &sources,
        r#"{ "id": "look", "nodes": [ { "id": "made", "op": { "type": "media", "source_id": "white" } } ],
             "output": "made" }"#,
        &clip("clock", r#", "composition": { "id": "look" }"#),
    );
    assert_eq!(hidden.effects(), [] as [(&str, u32); 0]);
    drawn_on_cpu(&hidden, 90_000).expect("a clip whose composition leaves its picture out");

    let used = project(&sources, "", &clip("clock", ""));
    assert_eq!(used.effects(), [("test.clock", 1)]);
    let frame = used.evaluate(MediaTime(90_000)).expect("evaluates");
    let refusal = crate::check_frame_effects(&cpu, &frame).expect_err("a host generator");
    assert!(
        matches!(&refusal, crate::EngineError::UnregisteredEffect { effect, version: 1 }
            if effect == "test.clock"),
        "{refusal:?}"
    );
    assert_eq!(refusal.code(), crate::ErrorCode::EffectError);
    assert_eq!(drawn_on_cpu(&used, 90_000), Err(RenderError::UnknownEffect));
}

#[test]
fn an_effect_named_as_a_generator_is_refused_when_drawn() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    pollster::block_on(renderer.register_effect(runtime_tint_effect(
        "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * params.tint; }",
    )))
    .expect("the effect compiles");
    let project = project(
        &generated("tint", &generator("test.tint", 1, "")),
        "",
        &clip("tint", ""),
    );
    let frame = project.evaluate(MediaTime(90_000)).expect("evaluates");
    assert!(
        renderer
            .render_frame(size(), &frame, &MissingFrames)
            .is_err()
    );
}

#[test]
fn the_cpu_renderer_draws_a_builtin_generator_source_as_the_gpu_does() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let noise = generator(
        "alpha2.generator.fractal-noise",
        1,
        &format!(
            r#""scale": {scale}, "rotation": {rotation}, "complexity": {complexity},
               "evolution": {{ "mode": "keyframes", "keyframes": [
                 {{ "time": 0, "value": {{ "type": "float", "value": 0 }},
                    "interpolation": {{ "type": "linear" }} }},
                 {{ "time": 120000, "value": {{ "type": "float", "value": 360 }},
                    "interpolation": {{ "type": "hold" }} }} ] }}"#,
            scale = constant("float", "3"),
            rotation = constant("float", "20"),
            complexity = constant("float", "3.5"),
        ),
    );
    let cells = generator(
        "alpha2.generator.cellular-noise",
        1,
        &format!(
            r#""kind": {kind}, "scale": {scale}"#,
            kind = constant("enum", "1"),
            scale = constant("float", "4"),
        ),
    );
    for source in [noise, cells] {
        let project = project(&generated("made", &source), "", &clip("made", ""));
        for time in [60_000, 104_000] {
            let gpu = drawn(&renderer, &project, time);
            let cpu = drawn_on_cpu(&project, time).expect("cpu");
            assert_rgba8_near(&cpu, &gpu, 2);
        }
        assert_eq!(
            drawn_on_cpu(&project, 60_000).expect("cpu")
                != drawn_on_cpu(&project, 104_000).expect("cpu"),
            source.contains("keyframes"),
            "only a keyframed generator changes"
        );
    }
}
