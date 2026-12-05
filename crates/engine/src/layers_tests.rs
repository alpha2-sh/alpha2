use super::*;
use crate::{FrameProvider, FrameRenderer};
use alpha2_render::{CpuRenderer, RenderSize, SourceView};

struct NoFrames;

impl FrameProvider for NoFrames {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        None
    }
}

fn repository_file(path: &str) -> String {
    std::fs::read_to_string(format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR")))
        .expect("a repository file")
}

fn project(path: &str) -> EngineProject {
    EngineProject::new(alpha2_model::Project::from_json(&repository_file(path)).expect("a project"))
        .expect("a valid project")
}

fn fixture() -> EngineProject {
    project("tests/cases/evaluated-layers-project.json")
}

fn layer<'a>(layers: &'a [EvaluatedLayer<'_>], clip: &str) -> &'a EvaluatedLayer<'a> {
    layers
        .iter()
        .find(|layer| layer.clip.as_str() == clip)
        .expect("the clip is placed")
}

fn distance(from: [f64; 2], to: [f64; 2]) -> f64 {
    libm::hypot(to[0] - from[0], to[1] - from[1])
}

/// Set `ALPHA2_UPDATE_GOLDENS=1` to re-pin after an intended change.
#[test]
fn layers_answer_the_golden() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/evaluated_layers.json"
    );
    let mut golden: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("JSON");
    let update =
        std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1"));
    for case in golden["cases"].as_array_mut().expect("cases") {
        let answer = project(case["project"].as_str().expect("a project path"))
            .layers_json(MediaTime(case["time"].as_i64().expect("a time")))
            .expect("layers");
        if update {
            case["expected"] = Value::String(answer);
        } else {
            assert_eq!(
                case["expected"].as_str(),
                Some(answer.as_str()),
                "{}",
                case["name"]
            );
        }
    }
    if update {
        let mut text = serde_json::to_string_pretty(&golden).expect("JSON");
        text.push('\n');
        std::fs::write(path, text).expect("golden written");
    }
}

#[test]
fn a_layers_corners_are_where_the_compositor_draws_it() {
    let (width, height) = (160_u32, 90_u32);
    let document = format!(
        r#"{{ "schema_version": 1, "id": "placed", "name": "Placed",
            "settings": {{ "width": {width}, "height": {height},
                "frame_rate": {{ "num": 24, "den": 1 }}, "sample_rate": 48000,
                "background": {{ "red": 0, "green": 0, "blue": 0 }} }},
            "sources": [ {{ "id": "solid", "kind": "generated", "generator": {{ "type": "fill",
                "paint": {{ "type": "solid", "color": {{ "red": 1, "green": 1, "blue": 1, "alpha": 1 }} }} }} }} ],
            "timeline": {{ "tracks": [ {{ "id": "t", "name": "T", "kind": "video", "clips": [
                {{ "id": "c", "source_id": "solid", "timeline_range": {{ "start": 0, "end": 1000 }},
                   "source_range": {{ "start": 0, "end": 1000 }}, "visual": {{
                   "position": {{ "mode": "constant", "value": {{ "x": 0.62, "y": 0.41 }} }},
                   "anchor": {{ "x": 0.3, "y": 0.6 }},
                   "scale": {{ "mode": "constant", "value": {{ "x": 0.35, "y": 0.5 }} }},
                   "rotation_degrees": {{ "mode": "constant", "value": 27 }},
                   "opacity": {{ "mode": "constant", "value": 1 }} }} }} ] }} ] }} }}"#
    );
    let placed = EngineProject::new(alpha2_model::Project::from_json(&document).expect("project"))
        .expect("valid");
    let layers = placed.layers_at(MediaTime(0)).expect("layers");
    let corners = layers[0].corners;
    let frame = placed.evaluate(MediaTime(0)).expect("evaluates");
    let size = RenderSize::new(width, height).expect("size");
    let pixels = CpuRenderer::new(1)
        .render_frame(size, &frame, &NoFrames)
        .expect("renders")
        .texture
        .expect("a complete frame")
        .read_rgba8();
    let covered: Vec<(u32, u32)> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| pixels[((y * width + x) * 4) as usize] > 127)
        .collect();
    let drawn = |axis: fn(&(u32, u32)) -> u32| {
        let values = covered.iter().map(axis);
        (
            f64::from(values.clone().min().expect("covered pixels")),
            f64::from(values.max().expect("covered pixels")) + 1.0,
        )
    };
    let placed_bounds = |axis: usize| {
        let values = corners.iter().map(|corner| corner[axis]);
        (
            values.clone().fold(f64::INFINITY, f64::min),
            values.fold(f64::NEG_INFINITY, f64::max),
        )
    };
    for (drawn, placed) in [
        (drawn(|pixel| pixel.0), placed_bounds(0)),
        (drawn(|pixel| pixel.1), placed_bounds(1)),
    ] {
        assert!(
            (drawn.0 - placed.0).abs() <= 1.0 && (drawn.1 - placed.1).abs() <= 1.0,
            "drawn {drawn:?}, placed {placed:?}"
        );
    }
}

#[test]
fn the_picture_of_a_source_is_contained_in_its_layer() {
    let project = fixture();
    let layers = project.layers_at(MediaTime(12_000)).expect("layers");
    let canvas_aspect = 160.0 / 90.0;
    for (clip, wide) in [("wide-clip", true), ("tall-clip", false)] {
        let layer = layer(&layers, clip);
        let picture = layer.picture.expect("a picture of known size");
        let [top_left, top_right, bottom_left, _] = layer.corners;
        let [picture_top_left, picture_top_right, picture_bottom_left, _] = picture;
        let across = distance(picture_top_left, picture_top_right) / distance(top_left, top_right);
        let down =
            distance(picture_top_left, picture_bottom_left) / distance(top_left, bottom_left);
        let (full, part, share) = if wide {
            (across, down, canvas_aspect / 4.0)
        } else {
            (down, across, (90.0 / 160.0) / canvas_aspect)
        };
        assert!((full - 1.0).abs() < 1e-6, "{clip}: {full}");
        assert!((part - share).abs() < 1e-6, "{clip}: {part} for {share}");
        let centre = |corners: &Corners| {
            [0, 1].map(|axis| corners.iter().map(|corner| corner[axis]).sum::<f64>() / 4.0)
        };
        assert!(
            distance(centre(&picture), centre(&layer.corners)) < 1e-9,
            "{clip}"
        );
    }
}

#[test]
fn a_clip_that_does_not_draw_is_listed_as_such() {
    let project = fixture();
    let layers = project.layers_at(MediaTime(36_000)).expect("layers");
    let faded = layer(&layers, "faded-clip");
    assert!(!faded.draws);
    assert!(faded.picture.is_none());
    let disc = layer(&layers, "disc-clip");
    assert!(disc.matte && disc.draws);
    let solid = layer(&layers, "solid-clip");
    assert!(solid.draws && !solid.matte);
    let adjust = layer(&layers, "adjust-clip");
    assert!(adjust.adjustment && adjust.draws && adjust.picture.is_none());
    assert!(layer(&layers, "look-clip").picture.is_some());
    let later = project.layers_at(MediaTime(60_000)).expect("layers");
    assert!(layer(&later, "unknown-clip").picture.is_none());
}

#[test]
fn layers_are_in_composition_order() {
    let project = fixture();
    let clips: Vec<&str> = project
        .layers_at(MediaTime(36_000))
        .expect("layers")
        .iter()
        .map(|layer| layer.clip.as_str())
        .collect();
    assert_eq!(
        clips,
        [
            "wide-clip",
            "tall-clip",
            "disc-clip",
            "solid-clip",
            "faded-clip",
            "look-clip",
            "adjust-clip"
        ]
    );
}
