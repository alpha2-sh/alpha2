use super::*;
use crate::{
    Animated, AnimatedPoint, Interpolation, Keyframe, MAX_MOTION_PATH_VERTICES, Orient,
    TimelineValue, VisualProperties,
};

const QUARTER: &str = r#"{"mode":"path","path":{"subpaths":[{"closed":false,"vertices":[{"point":{"x":0.25,"y":0.75},"in_tangent":{"x":0.0,"y":0.0},"out_tangent":{"x":0.0,"y":-0.25}},{"point":{"x":0.75,"y":0.25},"in_tangent":{"x":-0.25,"y":0.0},"out_tangent":{"x":0.0,"y":0.0}}]}]},"distance":{"mode":"keyframes","keyframes":[{"time":0,"value":0.0,"interpolation":{"type":"linear"}},{"time":100,"value":1.0,"interpolation":{"type":"linear"}}]}}"#;

fn visual(project: &mut crate::Project) -> &mut VisualProperties {
    &mut project.timeline.tracks[0].clips[0].visual
}

fn vertices(count: usize) -> String {
    (0..count)
        .map(|index| format!(r#"{{"point":{{"x":{index},"y":0}}}}"#))
        .collect::<Vec<_>>()
        .join(",")
}

fn on_path(subpaths: &str) -> String {
    format!(
        r#"{{"mode":"path","path":{{"subpaths":[{subpaths}]}},"distance":{{"mode":"constant","value":0.5}}}}"#
    )
}

#[test]
fn a_path_position_reads_and_writes_its_path_and_distance() {
    let position: AnimatedPoint = serde_json::from_str(QUARTER).expect("a path position");
    assert!(matches!(position, AnimatedPoint::Path(_)));
    assert!(position.is_animated() && position.is_valid());
    assert_eq!(serde_json::to_string(&position).expect("JSON"), QUARTER);
    let mut project = project();
    visual(&mut project).position = position;
    visual(&mut project).orient = Orient::Path;
    project.validate().expect("a path position that orients");
    let text = project.to_json().expect("JSON");
    assert!(text.contains(r#""orient":"path""#));
    assert_eq!(crate::Project::from_json(&text).expect("reloads"), project);
    visual(&mut project).orient = Orient::None;
    assert!(!project.to_json().expect("JSON").contains("orient"));
    assert!(
        serde_json::from_str::<VisualProperties>(r#"{"orient":"tangent"}"#).is_err(),
        "an unknown word"
    );
}

#[test]
fn a_path_is_refused_with_two_subpaths_or_too_many_vertices() {
    let one = |count: usize| format!(r#"{{"vertices":[{}]}}"#, vertices(count));
    for (subpaths, problem) in [
        (String::new(), "1 subpath, not 0"),
        (format!("{},{}", one(2), one(2)), "1 subpath, not 2"),
        (one(1), "2 to 256 vertices, not 1"),
        (
            one(MAX_MOTION_PATH_VERTICES + 1),
            "2 to 256 vertices, not 257",
        ),
    ] {
        let error = serde_json::from_str::<AnimatedPoint>(&on_path(&subpaths))
            .expect_err("a path a position cannot follow")
            .to_string();
        assert!(error.contains(problem), "{error}");
    }
    for count in [2, MAX_MOTION_PATH_VERTICES] {
        let position: AnimatedPoint =
            serde_json::from_str(&on_path(&one(count))).expect("a path position");
        assert!(position.is_valid(), "{count} vertices");
    }
    let extra = QUARTER.replace(r#""distance":"#, r#""speed":1,"distance":"#);
    assert!(serde_json::from_str::<AnimatedPoint>(&extra).is_err());
    let unsorted = QUARTER.replace(r#""time":100"#, r#""time":0"#);
    let position: AnimatedPoint = serde_json::from_str(&unsorted).expect("reads");
    assert!(!position.is_valid(), "the distance's keyframes must ascend");
    let mut project = project();
    visual(&mut project).position = position;
    assert!(project.validate().is_err());
}

#[test]
fn a_moved_or_cut_clip_takes_the_distance_keys_along() {
    let mut position: AnimatedPoint = serde_json::from_str(QUARTER).expect("a path position");
    let times = |position: &AnimatedPoint| match position {
        AnimatedPoint::Path(motion) => match &motion.distance {
            Animated::Keyframes { keyframes, .. } => keyframes
                .iter()
                .map(|keyframe| keyframe.time.ticks())
                .collect::<Vec<_>>(),
            other => panic!("keys: {other:?}"),
        },
        other => panic!("a path position: {other:?}"),
    };
    position.shift(40);
    assert_eq!(times(&position), [40, 140]);
    if let AnimatedPoint::Path(motion) = &mut position {
        motion.distance = Animated::keyed(
            [0, 50, 100, 150, 200]
                .into_iter()
                .map(|time| Keyframe {
                    time: MediaTime(time),
                    value: 0.5,
                    interpolation: Interpolation::Linear,
                })
                .collect(),
        );
    }
    position.keep_window((60, 90));
    assert_eq!(times(&position), [50, 100]);
}

#[test]
fn the_lint_names_the_distance_of_an_unreached_key() {
    use crate::LintIssue;

    let mut project = project();
    let late = QUARTER.replace(
        r#"{"time":100,"value":1.0,"interpolation":{"type":"linear"}}"#,
        r#"{"time":200000,"value":1.0,"interpolation":{"type":"linear"}},{"time":300000,"value":0.5,"interpolation":{"type":"linear"}}"#,
    );
    visual(&mut project).position = serde_json::from_str(&late).expect("a path position");
    project.validate().expect("valid");
    let unreached: Vec<(String, i64)> = project
        .lint()
        .into_iter()
        .filter_map(|issue| match issue {
            LintIssue::UnreachedKeyframe { property, time, .. } => Some((property, time.ticks())),
            _ => None,
        })
        .collect();
    assert_eq!(
        unreached,
        [("visual.position.distance".to_owned(), 300_000)]
    );
}

#[cfg(feature = "schema")]
#[test]
fn the_schema_bounds_the_path_of_a_position() {
    let schema = crate::project_json_schema();
    let modes = schema["$defs"]["AnimatedPoint"]["oneOf"]
        .as_array()
        .expect("a tagged union");
    let motion = modes
        .iter()
        .find(|mode| mode["properties"]["mode"]["const"] == "path")
        .expect("the path mode");
    let subpaths = &motion["properties"]["path"]["properties"]["subpaths"];
    assert_eq!(subpaths["minItems"], 1);
    assert_eq!(subpaths["maxItems"], 1);
    let vertices = &subpaths["items"]["properties"]["vertices"];
    assert_eq!(vertices["minItems"], 2);
    assert_eq!(vertices["maxItems"], MAX_MOTION_PATH_VERTICES);
    assert_eq!(
        crate::project_limits_json()["MAX_MOTION_PATH_VERTICES"],
        MAX_MOTION_PATH_VERTICES
    );
}
