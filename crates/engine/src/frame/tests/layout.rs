//! Layout generators rendered end to end from project JSON.

use super::*;
use crate::{EngineProject, FramesWithText, Player, QualityProfile, TextTextures};

pub(super) const W: u32 = 320;
pub(super) const H: u32 = 180;

pub(super) fn renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("the built-ins compile");
    renderer
}

pub(super) fn texts() -> TextTextures {
    let mut texts = TextTextures::new();
    texts
        .add_font(
            "Alpha2 Fixture",
            std::fs::read("../../tests/fonts/Alpha2Fixture.ttf").expect("fixture font"),
            0,
        )
        .expect("font");
    texts
}

pub(super) fn c(value: &str) -> String {
    format!(r#"{{ "mode": "constant", "value": {value} }}"#)
}

pub(super) fn len(value: f32) -> String {
    c(&value.to_string())
}

pub(super) fn solid(red: f32, green: f32, blue: f32, alpha: f32) -> String {
    c(&format!(
        r#"{{ "type": "solid", "color": {{ "red": {red}, "green": {green}, "blue": {blue}, "alpha": {alpha} }} }}"#
    ))
}

pub(super) fn text(content: &str, size: f32, extra: &str) -> String {
    format!(
        r#"{{ "text": {content}, "font_size": {size} {extra} }}"#,
        content = c(&format!("{content:?}")),
        size = c(&size.to_string()),
    )
}

/// A `W` by `H` project showing `generator` for two seconds on a mid-grey backdrop.
pub(super) fn project(generator: &str, compositions: &str, clip_extra: &str) -> EngineProject {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": {W}, "height": {H}, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "grey", "kind": "generated", "generator": {{ "type": "fill", "paint": {{ "type": "solid",
               "color": {{ "red": 0.4, "green": 0.4, "blue": 0.4, "alpha": 1 }} }} }} }},
            {{ "id": "layout", "kind": "generated", "generator": {generator} }}
          ],
          "compositions": [ {compositions} ],
          "timeline": {{ "tracks": [
            {{ "id": "t0", "name": "Back", "kind": "video", "clips": [
              {{ "id": "back", "source_id": "grey", "timeline_range": {{ "start": 0, "end": 240000 }},
                 "source_range": {{ "start": 0, "end": 240000 }} }} ] }},
            {{ "id": "t1", "name": "Front", "kind": "video", "clips": [
              {{ "id": "front", "source_id": "layout", "timeline_range": {{ "start": 0, "end": 240000 }},
                 "source_range": {{ "start": 0, "end": 240000 }} {clip_extra} }} ] }}
          ] }}
        }}"#
    );
    let project = alpha2_model::Project::from_json(&json).expect("a valid project");
    assert!(project.draws_text());
    let saved = serde_json::to_string(&project).expect("serializes");
    assert_eq!(
        alpha2_model::Project::from_json(&saved).expect("reloads"),
        project
    );
    EngineProject::new(project).expect("indexed")
}

pub(super) fn layout(root: &str) -> String {
    format!(r#"{{ "type": "layout", "root": {root} }}"#)
}

fn render(
    renderer: &Renderer,
    texts: &mut TextTextures,
    project: &EngineProject,
    ticks: i64,
) -> Vec<u8> {
    let size = RenderSize::new(W, H).expect("size");
    let frame = project.evaluate(MediaTime(ticks)).expect("evaluates");
    texts.prepare(renderer, &frame, size).expect("prepared");
    let gpu = gpu();
    let scope = gpu.device().push_error_scope(wgpu::ErrorFilter::Validation);
    let output = renderer
        .render_frame(size, &frame, &FramesWithText::new(&MissingFrames, texts))
        .expect("frame renders");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    read_rgba8(renderer, &output.texture.expect("a complete frame"))
}

pub(super) fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let index = ((y * W + x) * 4) as usize;
    pixels[index..index + 4].try_into().expect("a pixel")
}

fn side_by_side(images: &[&[u8]]) -> Vec<u8> {
    let row = (W * 4) as usize;
    (0..H as usize)
        .flat_map(|y| {
            images
                .iter()
                .flat_map(move |image| image[y * row..(y + 1) * row].iter().copied())
        })
        .collect()
}

fn title_card() -> String {
    layout(&format!(
        r#"{{
          "justify_content": "center", "align_items": "center",
          "background": {{ "mode": "constant", "value": {{ "type": "linear_gradient",
            "start": {{ "x": 0, "y": 0 }}, "end": {{ "x": 1, "y": 1 }},
            "stops": [ {{ "offset": 0, "color": {{ "red": 0.05, "green": 0.1, "blue": 0.3, "alpha": 1 }} }},
                       {{ "offset": 1, "color": {{ "red": 0.3, "green": 0.05, "blue": 0.2, "alpha": 1 }} }} ] }} }},
          "children": [ {{
            "flex_direction": "column", "align_items": "center", "gap": {gap},
            "padding": {padding},
            "background": {card},
            "border": {{ "width": {border_width}, "paint": {border} }},
            "border_radius": {radius},
            "children": [
              {{ "flex_direction": "row", "align_items": "center", "gap": {gap}, "children": [
                {{ "width": {icon}, "height": {icon}, "shape": {{ "items": [
                  {{ "type": "ellipse", "center": {centre}, "size": {whole} }},
                  {{ "type": "fill", "paint": {{ "mode": "constant", "value": {{ "type": "radial_gradient",
                    "center": {{ "x": 0.5, "y": 0.5 }}, "radius": 0.5,
                    "stops": [ {{ "offset": 0, "color": {{ "red": 1, "green": 0.9, "blue": 0.2, "alpha": 1 }} }},
                               {{ "offset": 1, "color": {{ "red": 1, "green": 0.4, "blue": 0, "alpha": 1 }} }} ] }} }} }} ] }} }},
                {title}
              ] }},
              {subtitle}
            ]
          }} ]
        }}"#,
        gap = c("0.03"),
        padding = c(r#"{ "top": 0.05, "right": 0.08, "bottom": 0.05, "left": 0.08 }"#),
        card = solid(0.95, 0.95, 0.92, 1.0),
        border_width = c("0.012"),
        border = solid(0.9, 0.5, 0.1, 1.0),
        radius = c("0.06"),
        icon = len(0.12),
        centre = c(r#"{ "x": 0.5, "y": 0.5 }"#),
        whole = c(r#"{ "x": 1, "y": 1 }"#),
        title = text(
            "Title",
            0.14,
            r#", "fill": { "red": 0.1, "green": 0.1, "blue": 0.15, "alpha": 1 }"#
        ),
        subtitle = text(
            "a centred subtitle",
            0.07,
            r#", "fill": { "red": 0.3, "green": 0.3, "blue": 0.35, "alpha": 1 }"#
        ),
    ))
}

/// A lower-third card that fades and rises in over 0.3 s.
fn lower_third() -> String {
    let ease = r#"{ "type": "cubic_bezier", "x1": 0.2, "y1": 0.0, "x2": 0.0, "y2": 1.0 }"#;
    layout(&format!(
        r#"{{
          "flex_direction": "column", "justify_content": "end", "align_items": "start",
          "padding": {padding},
          "children": [ {{
            "flex_direction": "row", "gap": {gap},
            "padding": {card_padding},
            "background": {card},
            "border_radius": {radius},
            "max_width": {{ "mode": "constant", "value": "60%" }},
            "opacity": {{ "mode": "keyframes", "keyframes": [
              {{ "time": 0, "value": 0, "interpolation": {ease} }},
              {{ "time": 36000, "value": 1, "interpolation": {{ "type": "hold" }} }} ] }},
            "translate": {{ "mode": "keyframes", "keyframes": [
              {{ "time": 0, "value": {{ "x": 0, "y": 0.03 }}, "interpolation": {ease} }},
              {{ "time": 36000, "value": {{ "x": 0, "y": 0 }}, "interpolation": {{ "type": "hold" }} }} ] }},
            "children": [
              {{ "width": {bar}, "flex_shrink": {{ "mode": "constant", "value": 0 }}, "background": {accent},
                 "border_radius": {bar_radius} }},
              {{ "flex_direction": "column", "gap": {inner_gap}, "children": [
                {name},
                {role}
              ] }}
            ]
          }} ]
        }}"#,
        padding = c(r#"{ "top": 0.06, "right": 0.06, "bottom": 0.08, "left": 0.06 }"#),
        gap = c("0.016"),
        card_padding = c(r#"{ "top": 0.022, "right": 0.03, "bottom": 0.022, "left": 0.022 }"#),
        card = solid(0.06, 0.07, 0.09, 0.92),
        radius = c("0.012"),
        bar = len(0.005),
        accent = solid(1.0, 0.62, 0.1, 1.0),
        bar_radius = c("0.0025"),
        inner_gap = c("0.006"),
        name = text("Ada Lovelace", 0.07, ""),
        role = text(
            "Wrote the first published algorithm for a machine, 1843",
            0.045,
            r#", "fill": { "red": 0.8, "green": 0.82, "blue": 0.86, "alpha": 1 }"#
        ),
    ))
}

/// A panel with an end-aligned wrapped paragraph, a clipping box and a rotated absolute badge.
fn text_panel() -> String {
    layout(&format!(
        r#"{{
          "flex_direction": "row", "gap": {gap}, "padding": {padding}, "align_items": "start",
          "children": [
            {{ "width": {column}, "padding": {inner}, "background": {paper}, "border_radius": {radius},
               "children": [ {paragraph} ] }},
            {{ "width": {clip}, "height": {clip}, "overflow": "hidden", "border_radius": {radius},
               "background": {blue}, "border": {{ "width": {thin}, "paint": {white} }},
               "children": [ {{ "width": {big}, "height": {big}, "flex_shrink": {zero}, "background": {red},
                                "margin": {offset} }} ] }},
            {{ "position": "absolute",
               "inset": {{ "right": {edge}, "bottom": {edge} }},
               "padding": {badge_padding}, "background": {green}, "border_radius": {pill},
               "rotation_degrees": {tilt},
               "children": [ {badge} ] }}
          ]
        }}"#,
        gap = c("0.04"),
        padding = c(r#"{ "top": 0.05, "right": 0.05, "bottom": 0.05, "left": 0.05 }"#),
        column = len(0.9),
        inner = c(r#"{ "top": 0.03, "right": 0.03, "bottom": 0.03, "left": 0.03 }"#),
        paper = solid(1.0, 1.0, 1.0, 0.9),
        radius = c("0.03"),
        paragraph = text(
            "Layout resolves where text is drawn, so a paragraph wraps the same in preview and export.",
            0.06,
            r#", "fill": { "red": 0, "green": 0, "blue": 0, "alpha": 1 }, "text_align": "end", "line_height": 1.1"#
        ),
        clip = len(0.4),
        blue = solid(0.1, 0.3, 0.8, 1.0),
        thin = c("0.01"),
        white = solid(1.0, 1.0, 1.0, 1.0),
        big = len(0.6),
        zero = c("0"),
        red = solid(0.9, 0.1, 0.1, 1.0),
        offset = c(r#"{ "left": 0.1, "top": 0.1 }"#),
        edge = len(0.05),
        badge_padding = c(r#"{ "top": 0.01, "right": 0.03, "bottom": 0.01, "left": 0.03 }"#),
        green = solid(0.1, 0.6, 0.3, 1.0),
        pill = c("0.5"),
        tilt = c("-8"),
        badge = text("NEW", 0.06, ""),
    ))
}

fn render_cpu(
    renderer: &alpha2_render::CpuRenderer,
    texts: &mut TextTextures,
    project: &EngineProject,
    ticks: i64,
) -> Vec<u8> {
    let size = RenderSize::new(W, H).expect("size");
    let frame = project.evaluate(MediaTime(ticks)).expect("evaluates");
    texts.prepare(renderer, &frame, size).expect("prepared");
    renderer
        .render_frame(size, &frame, &FramesWithText::new(&MissingFrames, texts))
        .expect("frame renders")
        .texture
        .expect("a complete frame")
        .read_rgba8()
}

/// The same goldens drawn by the CPU renderer.
#[test]
fn layout_goldens_on_the_cpu() {
    let renderer = alpha2_render::CpuRenderer::new(3);
    let mut texts = texts();
    let title = render_cpu(&renderer, &mut texts, &project(&title_card(), "", ""), 0);
    assert_cpu_golden("layout_title_card", (W, H), &title, 2);
    let third = project(&lower_third(), "", "");
    let mid = render_cpu(&renderer, &mut texts, &third, 15_000);
    let end = render_cpu(&renderer, &mut texts, &third, 60_000);
    assert_cpu_golden(
        "layout_lower_third",
        (W * 2, H),
        &side_by_side(&[&mid, &end]),
        2,
    );
    let panel = render_cpu(&renderer, &mut texts, &project(&text_panel(), "", ""), 0);
    assert_cpu_golden("layout_text_panel", (W, H), &panel, 2);
    let grid = render_cpu(
        &renderer,
        &mut texts,
        &project(&grid_dashboard(), "", ""),
        0,
    );
    assert_cpu_golden("layout_grid", (W, H), &grid, 2);
}

#[test]
fn layout_goldens() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let title = render(&renderer, &mut texts, &project(&title_card(), "", ""), 0);
    assert_golden_or_rgba8(
        "layout_title_card",
        "layout_title_card_rgba8",
        (W, H),
        &title,
        2,
    );
    let third = project(&lower_third(), "", "");
    let mid = render(&renderer, &mut texts, &third, 15_000);
    let end = render(&renderer, &mut texts, &third, 60_000);
    assert_golden_or_rgba8(
        "layout_lower_third",
        "layout_lower_third_rgba8",
        (W * 2, H),
        &side_by_side(&[&mid, &end]),
        2,
    );
    let panel = render(&renderer, &mut texts, &project(&text_panel(), "", ""), 0);
    assert_golden_or_rgba8(
        "layout_text_panel",
        "layout_text_panel_rgba8",
        (W, H),
        &panel,
        2,
    );
}

/// A grid dashboard using authoring forms: pixel lengths, hex colors, shorthands, inherited text
/// style, `fr` and `minmax` tracks, spanning and aligned items.
fn grid_dashboard() -> String {
    layout(&format!(
        r##"{{
          "display": "grid", "grid_template_columns": "1fr 2fr 60px",
          "grid_template_rows": "minmax(40px, auto) 1fr", "gap": {gap}, "padding": {padding},
          "background": {back}, "font_size": {font}, "fill": "#f5f5f0", "line_height": 1.1,
          "children": [
            {{ "text": {revenue}, "background": {card}, "padding": {inner}, "border_radius": {radius} }},
            {{ "text": {margin}, "background": {card}, "padding": {inner}, "border_radius": {radius},
               "fill": "#ffb020", "text_align": "end" }},
            {{ "grid_row": "1 / 3", "grid_column": 3, "background": {bar}, "border_radius": {radius} }},
            {{ "grid_column": "1 / span 2", "background": {card}, "border_radius": {radius},
               "display": "grid", "grid_template_columns": "repeat(4, 1fr)", "align_items": "end",
               "padding": {inner}, "column_gap": {inner_gap},
               "children": [
                 {{ "height": {h1}, "background": {blue} }},
                 {{ "height": {h2}, "background": {blue} }},
                 {{ "height": {h3}, "background": {blue} }},
                 {{ "height": {h4}, "justify_self": "center", "width": {half}, "background": {pink} }}
               ] }}
          ]
        }}"##,
        gap = c(r#""8px""#),
        padding = c(r#""12px 16px""#),
        back = c(r##""#101418""##),
        font = c(r#""14px""#),
        revenue = c(r#""Revenue 4.2M""#),
        card = c(r##""#1e2230""##),
        inner = c(r#""6px 8px""#),
        radius = c(r#""6px""#),
        margin = c(r#""Margin up four points""#),
        bar = c(r##""#2b5c3a""##),
        inner_gap = c(r#""6px""#),
        h1 = c(r#""30%""#),
        h2 = c(r#""60%""#),
        h3 = c(r#""45%""#),
        h4 = c(r#""80%""#),
        half = c(r#""50%""#),
        blue = c(r##""#4c8dff""##),
        pink = c(r##""#ff5c7a""##),
    ))
}

#[test]
fn layout_grid_golden() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let grid = render(
        &renderer,
        &mut texts,
        &project(&grid_dashboard(), "", ""),
        0,
    );
    assert_golden_or_rgba8("layout_grid", "layout_grid_rgba8", (W, H), &grid, 2);
}

/// Two overlapping half-white squares; `group` puts the opacity on the box instead of each square.
fn overlapping(group: bool) -> String {
    let half = c("0.5");
    let square = |left: f32| {
        format!(
            r#"{{ "position": "absolute", "inset": {{ "left": {left}, "top": {top} }}, "width": {side},
                 "height": {side}, "background": {white} {opacity} }}"#,
            left = len(left),
            top = len(0.2),
            side = len(0.4),
            white = solid(1.0, 1.0, 1.0, 1.0),
            opacity = if group {
                String::new()
            } else {
                format!(r#", "opacity": {half}"#)
            },
        )
    };
    layout(&format!(
        r#"{{ "children": [ {{ "width": {all}, "height": {all} {opacity},
              "children": [ {a}, {b} ] }} ] }}"#,
        all = c(r#""100%""#),
        opacity = if group {
            format!(r#", "opacity": {half}"#)
        } else {
            String::new()
        },
        a = square(0.2),
        b = square(0.4),
    ))
}

#[test]
fn group_opacity_differs_from_fading_each_layer_where_they_overlap() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let group = render(
        &renderer,
        &mut texts,
        &project(&overlapping(true), "", ""),
        0,
    );
    let each = render(
        &renderer,
        &mut texts,
        &project(&overlapping(false), "", ""),
        0,
    );
    // Where only one square lies (x 40..72 at y 90), both are the same half-white over grey.
    assert_rgba8_near(&at(&group, 50, 90), &at(&each, 50, 90), 1);
    // Where both lie (x 72..112), the group is still half white; the layers fade one over another.
    let (one, two) = (at(&group, 90, 90), at(&each, 90, 90));
    assert_rgba8_near(&one, &at(&group, 50, 90), 1);
    assert!(two[0] > one[0] + 10, "{one:?} {two:?}");
}

#[test]
fn a_collapsed_group_matches_one_that_is_not() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    // Without a clip the card collapses into one vector layer; with a clip it stays a group.
    let card = |overflow: &str| {
        layout(&format!(
            r#"{{ "justify_content": "center", "align_items": "center", "children": [ {{
                 "width": {w}, "height": {h}, "padding": {pad}, "background": {blue},
                 "opacity": {half}, "translate": {shift}, "scale": {grow}, "rotation_degrees": {turn}
                 {overflow},
                 "children": [ {{ "flex_grow": {one}, "background": {red} }} ] }} ] }}"#,
            w = len(0.8),
            h = len(0.5),
            pad = c(r#"{ "top": 0.1, "right": 0.1, "bottom": 0.1, "left": 0.1 }"#),
            blue = solid(0.1, 0.3, 0.8, 1.0),
            half = c("0.6"),
            shift = c(r#"{ "x": 0.1, "y": -0.05 }"#),
            grow = c(r#"{ "x": 1.2, "y": 0.9 }"#),
            turn = c("10"),
            one = c("1"),
            red = solid(0.9, 0.1, 0.1, 1.0),
        ))
    };
    let collapsed = render(&renderer, &mut texts, &project(&card(""), "", ""), 0);
    let grouped = render(
        &renderer,
        &mut texts,
        &project(&card(r#", "overflow": "hidden""#), "", ""),
        0,
    );
    assert_rgba8_near(&collapsed, &grouped, 3);
    assert_ne!(at(&collapsed, 160, 90), at(&collapsed, 5, 5));
}

#[test]
fn hidden_overflow_clips_children_and_text() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let panel = |overflow: &str| {
        layout(&format!(
            r#"{{ "align_items": "start", "padding": {pad}, "children": [ {{
                 "width": {side}, "height": {side}, "flex_direction": "column" {overflow},
                 "children": [
                   {{ "width": {wide}, "height": {half}, "flex_shrink": {zero}, "background": {red} }},
                   {{ "width": {wide}, "flex_shrink": {zero}, "children": [ {word} ] }} ] }} ] }}"#,
            pad = c(r#"{ "top": 0.1, "left": 0.1 }"#),
            side = len(0.4),
            wide = len(1.2),
            half = len(0.2),
            zero = c("0"),
            red = solid(0.9, 0.1, 0.1, 1.0),
            word = text("Overflowing words run on", 0.12, ""),
        ))
    };
    let shown = render(&renderer, &mut texts, &project(&panel(""), "", ""), 0);
    let clipped = render(
        &renderer,
        &mut texts,
        &project(&panel(r#", "overflow": "hidden""#), "", ""),
        0,
    );
    let grey = at(&shown, 2, 2);
    // The box spans 18..90 on both axes.
    assert_eq!(at(&shown, 50, 30), at(&clipped, 50, 30));
    assert!(at(&shown, 150, 30)[0] > 180, "the red box runs past");
    assert_eq!(at(&clipped, 150, 30), grey);
    let past = |pixels: &[u8]| {
        (95..W)
            .flat_map(|x| (54..90).map(move |y| (x, y)))
            .filter(|&(x, y)| at(pixels, x, y) != grey)
            .count()
    };
    assert!(past(&shown) > 100, "the text runs past the box");
    assert_eq!(past(&clipped), 0);
}

#[test]
fn a_batched_fill_matches_one_drawn_alone() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    // The later background joins the first's scene unless opacity makes it a separate layer.
    let scene = |alone: &str| {
        layout(&format!(
            r#"{{ "flex_direction": "column", "align_items": "start", "background": {navy}, "children": [
                 {word},
                 {{ "width": {side}, "height": {side}, "background": {red}, "border_radius": {round} {alone} }} ] }}"#,
            navy = solid(0.05, 0.1, 0.3, 0.8),
            word = text("Text", 0.15, ""),
            side = len(0.3),
            red = solid(0.9, 0.1, 0.1, 0.7),
            round = c("0.05"),
        ))
    };
    let batched = render(&renderer, &mut texts, &project(&scene(""), "", ""), 0);
    let alone = render(
        &renderer,
        &mut texts,
        &project(
            &scene(r#", "opacity": { "mode": "constant", "value": 1 }"#),
            "",
            "",
        ),
        0,
    );
    assert_rgba8_near(&batched, &alone, 2);
}

#[test]
fn a_layout_draws_as_a_generator_node_and_through_a_media_node() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let direct = project(&lower_third(), "", "");
    let node = |op: &str| {
        format!(r#"{{ "id": "g", "nodes": [ {{ "id": "n", "op": {op} }} ], "output": "n" }}"#)
    };
    let generator = project(
        &lower_third(),
        &node(&format!(
            r#"{{ "type": "generator", "generator": {} }}"#,
            lower_third()
        )),
        r#", "composition": { "id": "g" }"#,
    );
    let media = project(
        &lower_third(),
        &node(r#"{ "type": "media", "source_id": "layout", "start": 12000 }"#),
        r#", "composition": { "id": "g" }"#,
    );
    for ticks in [0, 12_000, 60_000] {
        let expected = render(&renderer, &mut texts, &direct, ticks);
        assert_rgba8_near(
            &render(&renderer, &mut texts, &generator, ticks),
            &expected,
            1,
        );
    }
    assert_rgba8_near(
        &render(&renderer, &mut texts, &media, 0),
        &render(&renderer, &mut texts, &direct, 12_000),
        1,
    );
    assert_ne!(
        render(&renderer, &mut texts, &media, 0),
        render(&renderer, &mut texts, &direct, 0)
    );
}

#[test]
fn a_static_layout_resolves_once_and_an_animated_one_each_change() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let still = project(&title_card(), "", "");
    for frame in 0..10 {
        render(&renderer, &mut texts, &still, frame * 4_000);
    }
    assert_eq!(texts.layout_resolves(), 1);
    let moving = project(&lower_third(), "", "");
    for frame in 0..10 {
        render(&renderer, &mut texts, &moving, frame * 4_000);
    }
    // Ten frames 1/30 s apart: nine inside the 0.3 s fade, then the held end.
    assert_eq!(texts.layout_resolves(), 1 + 10);
    render(&renderer, &mut texts, &moving, 120_000);
    assert_eq!(texts.layout_resolves(), 1 + 10);
}

#[test]
fn the_unchanged_frame_skip_holds_for_a_static_layout_only() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let size = RenderSize::new(W, H).expect("size");
    let mut unchanged = |project: &EngineProject, ticks: &[i64]| {
        let mut player = Player::new(QualityProfile::export()).expect("quality");
        ticks
            .iter()
            .map(|&ticks| {
                texts
                    .prepare_at(&renderer, project, MediaTime(ticks), size)
                    .expect("prepared");
                player
                    .render_at(
                        project,
                        &renderer,
                        &FramesWithText::new(&MissingFrames, &texts),
                        MediaTime(ticks),
                    )
                    .expect("a frame")
                    .unchanged
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        unchanged(&project(&title_card(), "", ""), &[0, 4_000, 8_000]),
        [false, true, true]
    );
    assert_eq!(
        unchanged(&project(&lower_third(), "", ""), &[0, 4_000, 8_000]),
        [false, false, false]
    );
}

#[test]
fn a_layout_its_host_did_not_prepare_is_missing_text() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let texts = texts();
    let project = project(&title_card(), "", "");
    let frame = project.evaluate(MediaTime::ZERO).expect("evaluates");
    assert_eq!(
        renderer
            .render_frame(
                RenderSize::new(W, H).expect("size"),
                &frame,
                &FramesWithText::new(&MissingFrames, &texts),
            )
            .err(),
        Some(RenderError::MissingText)
    );
}

fn faded_boxes(count: usize) -> String {
    let boxes = (0..count)
        .map(|index| {
            let (column, row) = (index % 8, index / 8);
            format!(
                r#"{{ "position": "absolute", "inset": {{ "left": {left}, "top": {top} }},
                     "width": {side}, "height": {side}, "background": {paint}, "opacity": {fade} }}"#,
                left = c(&format!("{}", 0.02 + 0.21 * f64::from(u32::try_from(column).expect("small")))),
                top = c(&format!("{}", 0.02 + 0.12 * f64::from(u32::try_from(row).expect("small")))),
                side = len(0.1),
                paint = solid(0.9, 0.3, 0.1, 1.0),
                fade = c("0.8"),
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    layout(&format!(r#"{{ "children": [ {boxes} ] }}"#))
}

#[test]
fn isolated_boxes_hold_their_bounds_not_the_canvas() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let project = project(&faded_boxes(alpha2_model::MAX_LAYOUT_ISOLATED), "", "");
    let size = RenderSize::new(1280, 720).expect("size");
    let frame = project.evaluate(MediaTime(0)).expect("evaluates");
    texts.prepare(&renderer, &frame, size).expect("prepared");
    let output = renderer
        .render_frame(size, &frame, &FramesWithText::new(&MissingFrames, &texts))
        .expect("frame renders");
    assert!(output.texture.is_some());
    drop(output);
    let texel = match renderer.intermediate_format() {
        wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    };
    let canvas = u64::from(size.width) * u64::from(size.height) * texel;
    let held = renderer.texture_pool_stats().high_water_bytes;
    assert!(held <= 5 * canvas, "{held} bytes, {canvas} a canvas");
}

fn fading_texts(word: &str) -> String {
    let texts = (0..alpha2_model::MAX_LAYOUT_NODES - 1)
        .map(|index| text(&format!("{word} {index}"), 0.02, ""))
        .collect::<Vec<_>>()
        .join(",");
    layout(&format!(
        r#"{{ "flex_wrap": "wrap", "background": {{ "mode": "keyframes", "keyframes": [
              {{ "time": 0, "value": {start}, "interpolation": {{ "type": "linear" }} }},
              {{ "time": 240000, "value": {end}, "interpolation": {{ "type": "hold" }} }} ] }},
              "children": [ {texts} ] }}"#,
        start = r#"{ "red": 0, "green": 0, "blue": 0, "alpha": 0.2 }"#,
        end = r#"{ "red": 0, "green": 0, "blue": 0, "alpha": 0.8 }"#,
    ))
}

#[test]
fn two_animated_layouts_of_the_most_texts_shape_each_text_once() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let first = project(&fading_texts("first"), "", "");
    let second = project(&fading_texts("second"), "", "");
    for frame in 0..4 {
        render(&renderer, &mut texts, &first, frame * 4_000);
        render(&renderer, &mut texts, &second, frame * 4_000);
    }
    assert_eq!(texts.layout_resolves(), 8);
    let shaped = u64::try_from(2 * (alpha2_model::MAX_LAYOUT_NODES - 1)).expect("small");
    assert_eq!(texts.layout_shapings(), shaped);
}

pub(super) fn square(left: f32, top: f32, paint: &str, extra: &str) -> String {
    format!(
        r#"{{ "position": "absolute", "inset": {{ "left": {left}, "top": {top} }},
             "width": {side}, "height": {side}, "background": {paint} {extra} }}"#,
        left = len(left),
        top = len(top),
        side = len(0.5),
    )
}

#[test]
fn a_multiplied_box_blends_as_a_multiplied_merge_layer_within_the_layout() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let cpu = alpha2_render::CpuRenderer::new(3);
    let mut texts = texts();
    let under = square(0.2, 0.2, &solid(0.9, 0.6, 0.2, 1.0), "");
    let over = |extra: &str| square(0.5, 0.35, &solid(0.3, 0.7, 0.9, 0.8), extra);
    let boxes = |children: &str| layout(&format!(r#"{{ "children": [ {children} ] }}"#));
    let blended = boxes(&format!(
        "{under}, {}",
        over(r#", "blend_mode": "multiply""#)
    ));
    let merge = format!(
        r#"{{ "id": "look", "nodes": [
             {{ "id": "under", "op": {{ "type": "generator", "generator": {under} }} }},
             {{ "id": "over", "op": {{ "type": "generator", "generator": {over} }} }},
             {{ "id": "merge", "op": {{ "type": "merge", "layers": [
               {{ "input": "under" }}, {{ "input": "over", "blend_mode": "multiply" }} ] }} }} ],
           "output": "merge" }}"#,
        under = boxes(&under),
        over = boxes(&over("")),
    );
    let one = project(&blended, "", "");
    let merged = project(&blended, &merge, r#", "composition": { "id": "look" }"#);
    let normal = project(&boxes(&format!("{under}, {}", over(""))), "", "");
    let drawn = render(&renderer, &mut texts, &one, 0);
    assert_rgba8_near(&drawn, &render(&renderer, &mut texts, &merged, 0), 1);
    assert_rgba8_near(
        &render_cpu(&cpu, &mut texts, &one, 0),
        &render_cpu(&cpu, &mut texts, &merged, 0),
        1,
    );
    let plain = render(&renderer, &mut texts, &normal, 0);
    let (overlap, over_alone, under_alone) = ((108, 95), (160, 120), (50, 50));
    let differs = |(x, y)| at(&drawn, x, y) != at(&plain, x, y);
    assert!(differs(overlap));
    assert!(!differs(over_alone), "nothing under the layout is blended");
    assert!(!differs(under_alone));
}

fn clipped_box(clip_path: &str, extra: &str, children: &str) -> String {
    layout(&format!(
        r#"{{ "children": [ {{ "position": "absolute", "inset": {{ "left": {left}, "top": {top} }},
             "width": {side}, "height": {side}, "background": {red},
             "clip_path": {clip_path} {extra}, "children": [ {children} ] }} ] }}"#,
        left = len(0.2),
        top = len(0.1),
        side = len(0.8),
        red = solid(0.9, 0.1, 0.1, 1.0),
    ))
}

fn is_red(pixel: [u8; 4]) -> bool {
    pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60
}

#[test]
fn a_clip_path_keeps_a_triangle_of_the_box() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let cpu = alpha2_render::CpuRenderer::new(3);
    let mut texts = texts();
    let triangle = format!(
        r#"{{ "shape": {{ "type": "polystar", "kind": "polygon", "center": {centre},
             "points": {three}, "outer_radius": {half} }} }}"#,
        centre = c(r#"{ "x": 0.5, "y": 0.5 }"#),
        three = c("3"),
        half = c("0.5"),
    );
    let project = project(&clipped_box(&triangle, "", ""), "", "");
    let drawn = render(&renderer, &mut texts, &project, 0);
    let tolerance = if rgba8_intermediate(&renderer) { 2 } else { 1 };
    assert_rgba8_near(
        &drawn,
        &render_cpu(&cpu, &mut texts, &project, 0),
        tolerance,
    );
    let grey = at(&drawn, 2, 2);
    let (inside, above_a_side, below_the_base) = ((108, 100), (45, 30), (108, 150));
    assert!(is_red(at(&drawn, inside.0, inside.1)));
    assert_eq!(at(&drawn, above_a_side.0, above_a_side.1), grey);
    assert_eq!(at(&drawn, below_the_base.0, below_the_base.1), grey);
}

#[test]
fn an_animated_clip_path_redraws_the_layout() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let growing = format!(
        r#"{{ "shape": {{ "type": "ellipse", "center": {centre}, "size": {{ "mode": "keyframes",
             "keyframes": [
               {{ "time": 0, "value": {{ "x": 0.2, "y": 0.2 }}, "interpolation": {{ "type": "linear" }} }},
               {{ "time": 60000, "value": {{ "x": 1, "y": 1 }}, "interpolation": {{ "type": "hold" }} }} ] }} }} }}"#,
        centre = c(r#"{ "x": 0.5, "y": 0.5 }"#),
    );
    let project = project(&clipped_box(&growing, "", ""), "", "");
    let (centre, off_centre) = ((108, 90), (70, 60));
    let first = render(&renderer, &mut texts, &project, 0);
    let grey = at(&first, 2, 2);
    assert!(is_red(at(&first, centre.0, centre.1)));
    assert_eq!(at(&first, off_centre.0, off_centre.1), grey);
    let grown = render(&renderer, &mut texts, &project, 60_000);
    assert!(is_red(at(&grown, off_centre.0, off_centre.1)));
    assert_eq!(texts.layout_resolves(), 2);
}

#[test]
fn a_clip_path_and_hidden_overflow_both_cut_the_content() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let left_part = format!(
        r#"{{ "shape": {{ "type": "rectangle", "center": {centre}, "size": {size} }} }}"#,
        centre = c(r#"{ "x": 0, "y": 0.5 }"#),
        size = c(r#"{ "x": 1.6, "y": 2 }"#),
    );
    let sticking_out = format!(
        r#"{{ "position": "absolute", "inset": {{ "left": {left}, "top": {top} }},
             "width": {wide}, "height": {high}, "background": {blue} }}"#,
        left = len(-0.2),
        top = len(0.1),
        wide = len(0.4),
        high = len(0.2),
        blue = solid(0.1, 0.2, 0.9, 1.0),
    );
    let shown = render(
        &renderer,
        &mut texts,
        &project(&clipped_box(&left_part, "", &sticking_out), "", ""),
        0,
    );
    let hidden = render(
        &renderer,
        &mut texts,
        &project(
            &clipped_box(&left_part, r#", "overflow": "hidden""#, &sticking_out),
            "",
            "",
        ),
        0,
    );
    let grey = at(&shown, 2, 2);
    let is_blue = |pixel: [u8; 4]| pixel[2] > 200 && pixel[0] < 60;
    let (past_the_path, in_the_box, child_outside, child_inside) =
        ((170, 100), (120, 100), (20, 50), (50, 50));
    for pixels in [&shown, &hidden] {
        assert_eq!(at(pixels, past_the_path.0, past_the_path.1), grey);
        assert!(is_red(at(pixels, in_the_box.0, in_the_box.1)));
        assert!(is_blue(at(pixels, child_inside.0, child_inside.1)));
    }
    assert!(is_blue(at(&shown, child_outside.0, child_outside.1)));
    assert_eq!(at(&hidden, child_outside.0, child_outside.1), grey);
}

pub(super) struct Both {
    gpu: Renderer,
    cpu: alpha2_render::CpuRenderer,
    gpu_texts: TextTextures,
    cpu_texts: TextTextures,
}

impl Both {
    pub(super) fn new() -> Self {
        Self {
            gpu: renderer(),
            cpu: alpha2_render::CpuRenderer::new(2),
            gpu_texts: texts(),
            cpu_texts: texts(),
        }
    }

    pub(super) fn draw(&mut self, project: &EngineProject) -> [(&'static str, Vec<u8>); 2] {
        [
            ("gpu", render(&self.gpu, &mut self.gpu_texts, project, 0)),
            (
                "cpu",
                render_cpu(&self.cpu, &mut self.cpu_texts, project, 0),
            ),
        ]
    }
}

fn centred(word: &str) -> EngineProject {
    project(
        &layout(&format!(
            r#"{{ "justify_content": "center", "align_items": "center", "children": [ {word} ] }}"#
        )),
        "",
        "",
    )
}

fn inside_red(pixels: &[u8]) -> Vec<(u32, u32)> {
    let red = |x: u32, y: u32| at(pixels, x, y)[..3] == [255, 0, 0];
    let inside: Vec<(u32, u32)> = (1..W - 1)
        .flat_map(|x| (1..H - 1).map(move |y| (x, y)))
        .filter(|&(x, y)| (x - 1..=x + 1).all(|x| (y - 1..=y + 1).all(|y| red(x, y))))
        .collect();
    assert!(inside.len() > 500, "{} pixels inside glyphs", inside.len());
    inside
}

#[test]
fn a_faded_box_keeps_its_run_background_hidden_under_its_glyphs() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    let scene = |runs: &str, extra: &str| {
        project(
            &layout(&format!(
                r#"{{ "justify_content": "center", "align_items": "center", "background": {}, "children": [
                     {{ "text": {{ "mode": "constant", "value": [ {runs} ] }}, "font_size": {} {extra} }} ] }}"#,
                solid(0.0, 0.0, 0.0, 1.0),
                c("0.5"),
            )),
            "",
            "",
        )
    };
    let boxed =
        r##"{ "text": "HH", "style": { "background": { "color": "#ff0000", "padding": 0.1 } } }"##;
    let shadow = r##", "shadows": [ { "color": "#0000ff", "offset": { "x": 0.06, "y": 0.06 }, "blur": 0 } ]"##;
    let fade = r#", "opacity": { "mode": "constant", "value": 0.5 }"#;
    let kept = format!(r#", "background": {}"#, solid(0.0, 0.0, 0.0, 0.0));
    let mask = both.draw(&scene(
        r##"{ "text": "HH", "style": { "fill": "#ff0000" } }"##,
        "",
    ));
    let shadowed = both.draw(&scene(boxed, &format!("{shadow}{fade}")));
    let shadowed_kept = both.draw(&scene(boxed, &format!("{shadow}{fade}{kept}")));
    let mut wrong = Vec::new();
    for index in 0..2 {
        let name = mask[index].0;
        let inside = inside_red(&mask[index].1);
        let range = |pixels: &[u8]| {
            [0, 1, 2].map(|channel| {
                let values = inside.iter().map(|&(x, y)| at(pixels, x, y)[channel]);
                (
                    values.clone().min().expect("some"),
                    values.max().expect("some"),
                )
            })
        };
        let (shadowed, kept) = (range(&shadowed[index].1), range(&shadowed_kept[index].1));
        if (0..3).any(|channel| shadowed[channel].1.abs_diff(kept[channel].1) > 2) {
            wrong.push(format!("{name}: {shadowed:?} instead of {kept:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_faded_box_keeps_its_shadow_hidden_under_its_glyphs() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    let fade = r#", "opacity": { "mode": "constant", "value": 0.5 }"#;
    let kept = format!(r#", "background": {}"#, solid(0.0, 0.0, 0.0, 0.0));
    let (sharp, soft) = ([0.06, 0.0], [0.0, 0.1]);
    let scene = |backdrop: f32, fill: &str, extra: &str| {
        project(
            &layout(&format!(
                r#"{{ "justify_content": "center", "align_items": "center", "background": {}, "children": [ {} ] }}"#,
                solid(backdrop, backdrop, backdrop, 1.0),
                text("HH", 0.5, &format!(r#", "fill": "{fill}" {extra}"#)),
            )),
            "",
            "",
        )
    };
    let mask = both.draw(&scene(0.0, "#ff0000", ""));
    let mut wrong = Vec::new();
    for (backdrop, fill, cast, [offset, blur]) in [
        (0.4, "#ffffff", "#000000", sharp),
        (1.0, "#ffffff", "#000000", sharp),
        (0.0, "#000000", "#ffffff", sharp),
        (0.0, "#000000", "#ffffff", soft),
        (1.0, "#ffffff", "#000000", soft),
    ] {
        let shadow = format!(
            r#", "shadows": [ {{ "color": "{cast}", "offset": {{ "x": {offset}, "y": {offset} }}, "blur": {blur} }} ]"#
        );
        let mut drawn = |extra: &str| both.draw(&scene(backdrop, fill, extra));
        let plain = drawn(fade);
        for (arm, limit, pictures) in [
            ("no shadow, kept group", 1, drawn(&format!("{fade}{kept}"))),
            ("shadow", 2, drawn(&format!("{shadow}{fade}"))),
            (
                "shadow, kept group",
                2,
                drawn(&format!("{shadow}{fade}{kept}")),
            ),
        ] {
            for ((name, pixels), ((_, plain), (_, mask))) in
                pictures.iter().zip(plain.iter().zip(&mask))
            {
                let off = inside_red(mask)
                    .into_iter()
                    .map(|(x, y)| at(pixels, x, y)[0].abs_diff(at(plain, x, y)[0]))
                    .max()
                    .expect("glyph pixels");
                if off > limit {
                    wrong.push(format!(
                        "{fill} over {backdrop}, {cast} {arm}, {name}: off by {off}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn extent(pixels: &[u8], matches: impl Fn([u8; 4]) -> bool) -> [i64; 4] {
    let mut out = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for y in 0..H {
        for x in 0..W {
            if matches(at(pixels, x, y)) {
                let (x, y) = (i64::from(x), i64::from(y));
                out = [out[0].min(x), out[1].min(y), out[2].max(x), out[3].max(y)];
            }
        }
    }
    assert!(out[0] <= out[2], "nothing matches");
    out
}

#[test]
fn a_scaled_or_turned_box_takes_its_shadow_along() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    let shadow =
        r##", "shadows": [ { "color": "#0000ff", "offset": { "x": 1, "y": 0 }, "blur": 0 } ]"##;
    let kept = format!(r#", "background": {}"#, solid(0.0, 0.0, 0.0, 0.0));
    let blue = |pixel: [u8; 4]| pixel[2] > 180 && pixel[0] < 60;
    let white = |pixel: [u8; 4]| pixel[0] > 200 && pixel[2] > 200;
    let mut wrong = Vec::new();
    for (what, transform, expected) in [
        ("as is", "", [27, 0]),
        (
            "scale 2",
            r#", "scale": { "mode": "constant", "value": { "x": 2, "y": 2 } }"#,
            [54, 0],
        ),
        (
            "turned 90 degrees",
            r#", "rotation_degrees": { "mode": "constant", "value": 90 }"#,
            [0, 27],
        ),
    ] {
        for (arm, extra) in [("collapsed", ""), ("kept group", kept.as_str())] {
            let word = text("H", 0.15, &format!("{shadow}{transform}{extra}"));
            for (name, pixels) in both.draw(&centred(&word)) {
                let (glyph, cast) = (extent(&pixels, white), extent(&pixels, blue));
                let offset = [cast[2] - glyph[2], cast[3] - glyph[3]];
                if (0..2).any(|axis| offset[axis].abs_diff(expected[axis]) > 1) {
                    wrong.push(format!(
                        "{what}, {arm}, {name}: {offset:?} not {expected:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_later_box_covers_an_earlier_texts_shadow() {
    let _lock = gpu_test_lock();
    let gpu_renderer = renderer();
    let cpu_renderer = alpha2_render::CpuRenderer::new(2);
    let (mut gpu_texts, mut cpu_texts) = (texts(), texts());
    let scene = |gap: f32, card: &str, shadow: &str, red_box: &str| {
        project(
            &layout(&format!(
                r#"{{ "flex_direction": "column", "align_items": "start", "gap": {gap} {card}, "children": [
                     {word}, {{ "width": {side}, "height": {side}, "background": {red} {red_box} }} ] }}"#,
                gap = c(&gap.to_string()),
                word = text("HHH", 0.15, shadow),
                side = len(0.4),
                red = solid(1.0, 0.0, 0.0, 1.0),
            )),
            "",
            "",
        )
    };
    let card = format!(r#", "background": {}"#, solid(0.05, 0.1, 0.3, 1.0));
    let sharp =
        r##", "shadows": [ { "color": "#00ff00", "offset": { "x": 0, "y": 1 }, "blur": 0 } ]"##;
    let glow =
        r##", "shadows": [ { "color": "#00ff00", "offset": { "x": 0, "y": 0.2 }, "blur": 0.6 } ]"##;
    let alone = r#", "opacity": { "mode": "constant", "value": 1 }"#;
    let mut draw = |project: &EngineProject| {
        [
            ("gpu", render(&gpu_renderer, &mut gpu_texts, project, 0)),
            ("cpu", render_cpu(&cpu_renderer, &mut cpu_texts, project, 0)),
        ]
    };
    let red = |pixel: [u8; 4]| pixel[..3] == [255, 0, 0];
    let mut wrong = Vec::new();
    for gap in [0.0, 0.02, 0.05] {
        let plain = draw(&scene(gap, &card, "", ""));
        for (what, card, shadow, red_box) in [
            ("card, sharp shadow", card.as_str(), sharp, ""),
            ("card, glow", card.as_str(), glow, ""),
            ("control: no card", "", sharp, ""),
            (
                "control: the box has opacity 1",
                card.as_str(),
                sharp,
                alone,
            ),
        ] {
            let drawn = draw(&scene(gap, card, shadow, red_box));
            for ((name, pixels), (_, plain)) in drawn.iter().zip(&plain) {
                let inside: Vec<(u32, u32)> = (0..W)
                    .flat_map(|x| (0..H).map(move |y| (x, y)))
                    .filter(|&(x, y)| red(at(plain, x, y)))
                    .collect();
                assert!(inside.len() > 3_000, "{} red pixels", inside.len());
                let covered = inside
                    .iter()
                    .filter(|&&(x, y)| !red(at(pixels, x, y)))
                    .count();
                let green = inside
                    .iter()
                    .map(|&(x, y)| at(pixels, x, y)[1])
                    .max()
                    .expect("some");
                if covered > 0 {
                    wrong.push(format!(
                        "gap {gap}, {what}, {name}: {covered} pixels, green {green}"
                    ));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "the shadow lies over the later box: {wrong:#?}"
    );
}

pub(super) fn graph_nodes(
    renderer: &Renderer,
    texts: &mut TextTextures,
    project: &EngineProject,
    ticks: i64,
) -> usize {
    let size = RenderSize::new(W, H).expect("size");
    let frame = project.evaluate(MediaTime(ticks)).expect("evaluates");
    texts.prepare(renderer, &frame, size).expect("prepared");
    renderer
        .build_frame_graph(size, &frame, &FramesWithText::new(&MissingFrames, texts))
        .expect("a graph")
        .graph
        .expect("complete")
        .node_count()
}

#[test]
fn the_graph_keeps_its_shape_while_a_shadow_fades_in() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let shadow = r##", "shadows": [ { "offset": { "x": 0.1, "y": 0.1 }, "color": { "mode": "keyframes", "keyframes": [
        { "time": 0, "value": "#00000000", "interpolation": { "type": "linear" } },
        { "time": 60000, "value": "#000000", "interpolation": { "type": "hold" } } ] } } ]"##;
    let run_shadow = r##"{ "text": { "mode": "constant", "value": [
        { "text": "AB" }, { "text": "C", "style": { "shadows": [
            { "offset": { "x": 0, "y": 0.1 }, "color": { "mode": "keyframes", "keyframes": [
                { "time": 0, "value": "#00000000", "interpolation": { "type": "linear" } },
                { "time": 60000, "value": "#000000", "interpolation": { "type": "hold" } } ] } } ] } } ] },
        "font_size": 0.3, "opacity": { "mode": "constant", "value": 0.5 } }"##;
    let faded = r#", "opacity": { "mode": "constant", "value": 0.5 }"#;
    for word in [
        text("ABC", 0.3, &format!("{shadow}{faded}")),
        run_shadow.replace(
            r#""font_size": 0.3"#,
            &format!(r#""font_size": {}"#, c("0.3")),
        ),
    ] {
        let project = centred(&word);
        let nodes =
            [0, 4_000, 60_000].map(|ticks| graph_nodes(&renderer, &mut texts, &project, ticks));
        assert_eq!(nodes, [nodes[0]; 3]);
    }
}

#[test]
fn a_faded_text_without_shadows_needs_no_group() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let mut texts = texts();
    let faded = r#", "opacity": { "mode": "constant", "value": 0.5 }"#;
    let shadow = r##", "shadows": [ { "color": "#000000" } ]"##;
    let mut nodes =
        |extra: &str| graph_nodes(&renderer, &mut texts, &centred(&text("AB", 0.3, extra)), 0);
    assert_eq!(nodes(faded), nodes(""));
    assert!(nodes(&format!("{shadow}{faded}")) > nodes(shadow));
}
