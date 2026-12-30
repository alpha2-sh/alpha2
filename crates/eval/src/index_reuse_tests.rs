use crate::{ActiveIndex, GeneratorPlan, StepOp, evaluate};
use alpha2_geometry::{CanvasSize, VectorScene};
use alpha2_model::ValidProject;
use alpha2_time::MediaTime;
use serde_json::{Value, json};
use std::sync::Arc;

const SHOWN: MediaTime = MediaTime(500);
const SIZE: CanvasSize = CanvasSize::new(64, 64);

fn valid(project: &Value) -> ValidProject {
    ValidProject::from_json(&project.to_string()).unwrap_or_else(|error| panic!("{error}"))
}

fn drawing(red: f64) -> Value {
    json!({ "type": "shapes", "items": [
        { "type": "rectangle",
          "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
          "size": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } } },
        { "type": "fill", "paint": { "mode": "constant", "value": {
            "type": "solid", "color": { "red": red, "green": 0, "blue": 0, "alpha": 1 } } } }
    ] })
}

fn panel() -> Value {
    json!({ "type": "layout",
        "root": { "children": [{ "image": { "input": "photo", "fit": "contain" } }] } })
}

fn clip(id: &str, source: &str, start: i64) -> Value {
    json!({ "id": id, "source_id": source,
        "timeline_range": { "start": start, "end": start + 1_000 },
        "source_range": { "start": 0, "end": 1_000 } })
}

fn project() -> Value {
    let mut composed = clip("composed", "camera", 0);
    composed["composition"] = json!({ "id": "outer" });
    json!({
        "schema_version": 1, "id": "p", "name": "p",
        "settings": { "width": 64, "height": 64, "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000 },
        "sources": [
            { "id": "camera", "locator": "file://camera", "kind": "video" },
            { "id": "drawing", "kind": "generated", "generator": drawing(1.0) }
        ],
        "compositions": [
            { "id": "outer", "output": "all", "nodes": [
                { "id": "all", "op": { "type": "merge", "layers": [
                    { "input": "first" }, { "input": "second" }, { "input": "media" },
                    { "input": "panel" }] } },
                { "id": "first", "op": { "type": "group", "composition": "inner" } },
                { "id": "second", "op": { "type": "group", "composition": "inner" } },
                { "id": "media", "op": { "type": "media", "source_id": "drawing" } },
                { "id": "photo", "op": { "type": "media", "source_id": "camera" } },
                { "id": "panel", "op": { "type": "generator", "generator": panel(),
                    "inputs": { "photo": "photo" } } }
            ] },
            { "id": "inner", "output": "shape", "nodes": [
                { "id": "shape", "op": { "type": "generator", "generator": drawing(0.5) } }] }
        ],
        "timeline": { "tracks": [
            { "id": "top", "name": "top", "kind": "video", "clips": [composed] },
            { "id": "bottom", "name": "bottom", "kind": "video",
              "clips": [clip("drawn", "drawing", 0)] }
        ] }
    })
}

#[derive(Debug)]
struct Loaded {
    project: ValidProject,
    index: ActiveIndex,
}

impl Loaded {
    fn fresh(project: &Value) -> Self {
        let project = valid(project);
        let index = ActiveIndex::of_valid(&project).expect("indexes");
        Self { project, index }
    }

    fn after(project: &Value, previous: &Self) -> Self {
        let project = valid(project);
        let index =
            ActiveIndex::of_valid_after(&project, Some((&previous.project, &previous.index)))
                .expect("indexes");
        Self { project, index }
    }

    fn clip_scene(&self) -> Arc<VectorScene> {
        let frame = evaluate(&self.project, &self.index, SHOWN).expect("evaluates");
        let shown = frame
            .visual
            .iter()
            .find(|clip| clip.clip_id.as_str() == "drawn")
            .expect("the drawing's clip is active");
        scene_of(shown.plan.expect("a drawing has a plan"))
    }

    fn step(&self, node: &str) -> GeneratorPlan {
        let plan = self.index.drawn_plans()[0];
        let step = plan
            .steps
            .iter()
            .find(|step| step.node.as_str() == node)
            .expect("the step is planned");
        let StepOp::Generator {
            plan: Some(plan), ..
        } = &step.op
        else {
            panic!("{node} draws a planned generator");
        };
        GeneratorPlan::clone(plan)
    }

    fn step_scene(&self, node: &str) -> Arc<VectorScene> {
        scene_of(&self.step(node))
    }
}

fn scene_of(plan: &GeneratorPlan) -> Arc<VectorScene> {
    plan.shapes()
        .expect("a shapes plan")
        .scene(MediaTime::ZERO, SIZE, &|| false)
        .expect("not stopped")
}

#[test]
fn an_edit_beside_a_still_drawing_keeps_its_scene() {
    let mut document = project();
    let before = Loaded::fresh(&document);
    let shown = before.clip_scene();
    let steps = ["first/shape", "second/shape", "media"].map(|node| before.step_scene(node));
    assert!(
        Arc::ptr_eq(&shown, &steps[2]),
        "one source is planned once for the clip and the node that show it"
    );
    assert!(!Arc::ptr_eq(&steps[0], &steps[1]));

    document["timeline"]["tracks"][0]["clips"][0]["timeline_range"]["end"] = json!(900);
    document["name"] = json!("renamed");
    let after = Loaded::after(&document, &before);
    assert!(Arc::ptr_eq(&shown, &after.clip_scene()));
    for (node, scene) in ["first/shape", "second/shape", "media"].iter().zip(&steps) {
        assert!(Arc::ptr_eq(scene, &after.step_scene(node)), "{node}");
    }
    let again = Loaded::after(&document, &after);
    drop((before, after));
    assert!(Arc::ptr_eq(&shown, &again.clip_scene()));
}

#[test]
fn a_changed_generator_is_planned_anew_and_the_others_are_kept() {
    let mut document = project();
    let before = Loaded::fresh(&document);
    let (source, node) = (before.clip_scene(), before.step_scene("first/shape"));

    document["sources"][1]["generator"] = drawing(0.25);
    let after = Loaded::after(&document, &before);
    assert_eq!(after.clip_scene(), Loaded::fresh(&document).clip_scene());
    assert_ne!(after.clip_scene(), source);
    assert!(Arc::ptr_eq(&node, &after.step_scene("first/shape")));

    let mut document = project();
    document["compositions"][1]["nodes"][0]["op"]["generator"] = drawing(0.25);
    let after = Loaded::after(&document, &before);
    assert_eq!(
        after.step_scene("first/shape"),
        Loaded::fresh(&document).step_scene("first/shape")
    );
    assert_ne!(after.step_scene("first/shape"), node);
    assert!(Arc::ptr_eq(&source, &after.clip_scene()));
}

#[test]
fn a_changed_canvas_side_plans_every_generator_anew() {
    let before = Loaded::fresh(&project());
    for side in ["width", "height"] {
        let mut document = project();
        document["settings"][side] = json!(32);
        let after = Loaded::after(&document, &before);
        assert!(!Arc::ptr_eq(&before.clip_scene(), &after.clip_scene()));
        assert_ne!(after.step("panel"), before.step("panel"), "{side}");
        assert_eq!(
            after.step("panel"),
            Loaded::fresh(&document).step("panel"),
            "{side}"
        );
    }
}

#[test]
fn a_layout_is_planned_anew_when_the_picture_its_image_box_shows_has_another_size() {
    let mut document = project();
    let before = Loaded::fresh(&document);
    document["sources"][0]["fingerprint"] =
        json!({ "byte_length": 1, "streams": { "video": { "width": 32, "height": 8 } } });
    let after = Loaded::after(&document, &before);
    assert_ne!(after.step("panel"), before.step("panel"));
    assert_eq!(after.step("panel"), Loaded::fresh(&document).step("panel"));
}

#[test]
fn a_generator_that_nothing_shows_is_not_held() {
    let mut document = project();
    let before = Loaded::fresh(&document);
    let shown = Arc::downgrade(&before.clip_scene());
    document["compositions"] = json!([]);
    document["timeline"]["tracks"] = json!([]);
    let after = Loaded::after(&document, &before);
    assert!(shown.upgrade().is_some());
    drop(before);
    assert!(shown.upgrade().is_none());
    assert!(after.index.is_empty());
}

fn with_data(values: &Value) -> Value {
    let mut document = project();
    document["data"] = json!([{ "id": "track", "kind": "scalars",
        "anchor": { "type": "timeline" }, "interpolation": "linear",
        "channels": ["x"], "times": [0, 100, 200], "values": values }]);
    document
}

fn known(loaded: &Loaded, set: usize) -> Option<Arc<[Vec<usize>]>> {
    loaded.index.data.known_samples_if_built(set)
}

fn read_through_a_lost_sample(loaded: &Loaded) -> f32 {
    let bound = serde_json::from_value(json!({ "mode": "data", "data": "track", "channel": "x" }))
        .expect("a bound value");
    let context = loaded.index.sample_context(&loaded.project);
    crate::sample_scalar(&bound, MediaTime(150), &context)
}

#[test]
fn an_equal_data_set_keeps_its_index_of_known_samples() {
    let document = with_data(&json!([1, null, 3]));
    let before = Loaded::fresh(&document);
    assert!(known(&before, 0).is_none());
    assert!(known(&Loaded::after(&document, &before), 0).is_none());

    assert_eq!(
        read_through_a_lost_sample(&before).to_bits(),
        1_f32.to_bits()
    );
    let built = known(&before, 0).expect("a lost sample was read");
    let after = Loaded::after(&document, &before);
    assert!(Arc::ptr_eq(&built, &known(&after, 0).expect("kept")));

    let changed = Loaded::after(&with_data(&json!([null, null, 3])), &before);
    assert!(known(&changed, 0).is_none());
    assert_eq!(
        read_through_a_lost_sample(&changed).to_bits(),
        3_f32.to_bits()
    );
}

#[test]
fn a_data_set_is_followed_by_its_id_when_its_place_in_the_list_changes() {
    let document = with_data(&json!([1, null, 3]));
    let before = Loaded::fresh(&document);
    read_through_a_lost_sample(&before);
    let built = known(&before, 0).expect("a lost sample was read");
    let mut other = document["data"][0].clone();
    other["id"] = json!("other");
    let mut moved = document.clone();
    moved["data"] = json!([other, document["data"][0]]);
    let after = Loaded::after(&moved, &before);
    assert!(known(&after, 0).is_none());
    assert!(Arc::ptr_eq(&built, &known(&after, 1).expect("kept")));
}
