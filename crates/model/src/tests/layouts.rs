use super::*;
use crate::{
    Generator, GeneratorIssue, LayoutLength, LayoutNode, LayoutProblem, LayoutSize,
    MAX_LAYOUT_NODES, MAX_SHAPE_ITEMS, ModelError, ShapeProblem,
};

fn layout(json: &str) -> Generator {
    serde_json::from_str(&format!(r#"{{"type":"layout","root":{json}}}"#)).expect("layout JSON")
}

fn issue(issue: GeneratorIssue) -> (String, String) {
    match issue {
        GeneratorIssue::Layout(issue) => (issue.at, issue.problem.to_string()),
        GeneratorIssue::Shape(issue) => (issue.at, format!("shape: {}", issue.problem)),
        GeneratorIssue::Invalid
        | GeneratorIssue::TextRun { .. }
        | GeneratorIssue::Effect { .. } => (String::new(), "invalid".into()),
    }
}

fn problem(json: &str) -> Result<(), (String, String)> {
    layout(json).validate().map_err(issue)
}

fn constant(value: &str) -> String {
    format!(r#"{{"mode":"constant","value":{value}}}"#)
}

fn with_source(generator: Generator) -> Project {
    let mut project = project();
    project.sources[0].kind = MediaKind::Generated;
    project.sources[0].locator = String::new();
    project.sources[0].generator = Some(generator);
    project
}

fn refused(problem: LayoutProblem, at: &str) -> Result<(), (String, String)> {
    Err((at.into(), problem.to_string()))
}

#[test]
fn a_layout_reads_with_css_defaults_and_writes_back_only_what_was_written() {
    let json = format!(
        r#"{{"type":"layout","root":{{"justify_content":"space_between","children":[{{"text":{}}},{{"flex_wrap":"nowrap"}}]}}}}"#,
        constant(r#""Title""#)
    );
    let generator: Generator = serde_json::from_str(&json).expect("reads");
    let Generator::Layout { root } = &generator else {
        panic!("a layout");
    };
    assert_eq!(
        root.children[0].text,
        Some(crate::Animated::Constant {
            value: "Title".into()
        })
    );
    // CSS's `text-align: start`, unlike a text generator's centred default.
    assert_eq!(
        crate::LAYOUT_TEXT_DEFAULTS.text_align,
        crate::TextAlign::Start
    );
    assert_eq!(crate::LAYOUT_TEXT_DEFAULTS.line_height, 1.2);
    assert_eq!(crate::LAYOUT_TEXT_DEFAULTS.font_size, 0.05);
    assert_eq!(root.children[1].flex_wrap, Some(crate::FlexWrap::NoWrap));
    let written = serde_json::to_value(&generator).expect("writes");
    assert_eq!(
        written["root"]["children"][1],
        serde_json::json!({ "flex_wrap": "nowrap" })
    );
    assert!(written["root"].get("padding").is_none());
    let back: Generator = serde_json::from_value(written).expect("reads back");
    assert_eq!(back, generator);
}

#[test]
fn lengths_colors_and_style_read_as_css_writes_them_and_write_back_canonically() {
    let generator = layout(&format!(
        r##"{{"display":"grid","grid_template_columns":"1fr repeat(2, 120px)","gap":{},
            "padding":{},"font_family":"Inter","fill":"#f5f5f0","font_size":{},
            "background":{},
            "children":[{{"text":{},"grid_column":"1 / 3","width":{},"translate":{}}}]}}"##,
        constant(r#""24px""#),
        constant(r#""48px 64px""#),
        constant(r#""32px""#),
        constant(r##""#1e2230""##),
        constant(r#""Revenue""#),
        constant(r#""50%""#),
        constant(r#""10px 0.1""#),
    ));
    let Generator::Layout { root } = &generator else {
        panic!("a layout");
    };
    assert_eq!(
        root.gap,
        Some(crate::Animated::Constant {
            value: LayoutSize::Px(24.0)
        })
    );
    assert_eq!(
        root.children[0].width,
        Some(crate::Animated::Constant {
            value: LayoutLength::Percent(50.0)
        })
    );
    assert_eq!(
        root.background,
        Some(crate::Animated::Constant {
            value: crate::Paint::Solid {
                color: crate::Rgba::from_hex("#1e2230").expect("hex")
            }
        })
    );
    let written = serde_json::to_value(&generator).expect("writes");
    let root_json = &written["root"];
    assert_eq!(root_json["gap"]["value"], "24px");
    assert_eq!(
        root_json["padding"]["value"],
        serde_json::json!({ "top": "48px", "right": "64px", "bottom": "48px", "left": "64px" })
    );
    assert_eq!(root_json["background"]["value"]["type"], "solid");
    assert_eq!(root_json["fill"]["type"], "solid");
    assert_eq!(root_json["grid_template_columns"], "1fr repeat(2, 120px)");
    assert_eq!(root_json["children"][0]["grid_column"], "1 / 3");
    assert!(
        serde_json::to_string(&generator)
            .expect("text")
            .contains(r#""translate":{"mode":"constant","value":{"x":"10px","y":0.1}}"#)
    );
    let back: Generator = serde_json::from_value(written).expect("reads back");
    assert_eq!(back, generator);
    assert_eq!(generator.validate(), Ok(()));
}

#[test]
fn the_old_length_and_text_forms_are_refused() {
    for json in [
        r#"{"type":"layout","root":{"children":[{"width":{"mode":"constant","value":{"type":"length","value":0.5}}}]}}"#,
        r#"{"type":"layout","root":{"gap":{"mode":"constant","value":{"type":"percent","value":5}}}}"#,
        r#"{"type":"layout","root":{"children":[{"text":{"content":{"mode":"constant","value":"a"}}}]}}"#,
    ] {
        assert!(serde_json::from_str::<Generator>(json).is_err(), "{json}");
    }
}

#[test]
fn css_the_layout_does_not_take_is_refused_by_name() {
    for json in [
        r#"{"type":"layout","root":{"display":"block"}}"#,
        r#"{"type":"layout","root":{"justify_content":"flex-start"}}"#,
        r#"{"type":"layout","root":{"margin":{"mode":"constant","value":{"left":"auto"}}}}"#,
        r#"{"type":"layout","root":{"display":"grid","grid_template_areas":"a b"}}"#,
    ] {
        assert!(serde_json::from_str::<Generator>(json).is_err(), "{json}");
    }
    let error = serde_json::from_str::<Generator>(
        r#"{"type":"layout","root":{"display":"grid","grid_template_areas":"a"}}"#,
    )
    .expect_err("unknown");
    assert!(
        error
            .to_string()
            .contains("unknown field `grid_template_areas`"),
        "{error}"
    );
}

#[test]
fn structure_problems_name_the_node() {
    assert_eq!(
        problem(&format!(r#"{{"width":{}}}"#, constant("0.5"))),
        refused(LayoutProblem::RootItemField, "root")
    );
    assert_eq!(
        problem(r#"{"grid_row":2}"#),
        refused(LayoutProblem::RootItemField, "root")
    );
    assert_eq!(
        problem(&format!(
            r#"{{"children":[{{}},{{"text":{},"align_items":"center"}}]}}"#,
            constant(r#""a""#)
        )),
        refused(LayoutProblem::ContainerFieldOnLeaf, "root.children[1]")
    );
    assert_eq!(
        problem(&format!(
            r#"{{"children":[{{"text":{},"display":"flex"}}]}}"#,
            constant(r#""a""#)
        )),
        refused(LayoutProblem::DisplayOnLeaf, "root.children[0]")
    );
    assert_eq!(
        problem(r#"{"children":[{"shape":{"items":[]},"children":[{}]}]}"#),
        refused(LayoutProblem::MixedContent, "root.children[0]")
    );
    let many = vec!["{}"; MAX_LAYOUT_NODES].join(",");
    assert_eq!(
        problem(&format!(r#"{{"children":[{many}]}}"#)),
        refused(
            LayoutProblem::TooManyNodes,
            &format!("root.children[{}]", MAX_LAYOUT_NODES - 1)
        )
    );
    assert!(problem(r#"{"children":[{"position":"absolute"}]}"#).is_ok());
}

#[test]
fn a_field_that_does_not_apply_is_refused_naming_it_and_the_parents_display() {
    assert_eq!(
        problem(r#"{"grid_template_columns":"1fr 1fr"}"#),
        refused(
            LayoutProblem::GridFieldOnFlex("grid_template_columns"),
            "root"
        )
    );
    assert_eq!(
        problem(r#"{"display":"grid","flex_direction":"column"}"#),
        refused(LayoutProblem::FlexFieldOnGrid("flex_direction"), "root")
    );
    assert_eq!(
        problem(&format!(
            r#"{{"display":"grid","children":[{{"flex_grow":{}}}]}}"#,
            constant("1")
        )),
        refused(
            LayoutProblem::FlexItemFieldInGrid("flex_grow"),
            "root.children[0]"
        )
    );
    assert_eq!(
        problem(r#"{"children":[{"grid_column":"span 2"}]}"#),
        refused(
            LayoutProblem::GridItemFieldInFlex("grid_column"),
            "root.children[0]"
        )
    );
    assert_eq!(
        LayoutProblem::GridItemFieldInFlex("justify_self").to_string(),
        "sets justify_self, a grid item field, in a flex container"
    );
    assert!(
        problem(&format!(
            r#"{{"display":"grid","gap":{},"align_content":"center","justify_items":"end",
                "children":[{{"grid_row":"2 / span 2","justify_self":"center","align_self":"end"}}]}}"#,
            constant("0.01")
        ))
        .is_ok()
    );
    assert!(problem(r#"{"align_content":"space_between","flex_wrap":"wrap"}"#).is_ok());
}

#[test]
fn grid_tracks_and_lines_are_bounded() {
    let grid = |field: &str| format!(r#"{{"display":"grid",{field}}}"#);
    assert!(problem(&grid(r#""grid_template_columns":"repeat(64, 1fr)""#)).is_ok());
    assert_eq!(
        problem(&grid(
            r#""grid_template_columns":"repeat(32, 1fr 1fr) 1fr""#
        )),
        refused(LayoutProblem::TooManyTracks, "root.grid_template_columns")
    );
    assert_eq!(
        problem(&grid(r#""grid_template_rows":"repeat(0, 1fr)""#)),
        refused(LayoutProblem::RepeatCount, "root.grid_template_rows")
    );
    assert_eq!(
        problem(&grid(r#""grid_template_rows":"repeat(65, 1px)""#)),
        refused(LayoutProblem::RepeatCount, "root.grid_template_rows")
    );
    assert_eq!(
        problem(&grid(r#""grid_auto_rows":"repeat(2, 1fr)""#)),
        refused(LayoutProblem::RepeatInAutoTracks, "root.grid_auto_rows")
    );
    assert!(
        problem(&grid(
            r#""grid_template_columns":"repeat(auto-fill, minmax(160px, 1fr)) 20px""#
        ))
        .is_ok()
    );
    for tracks in [
        "repeat(auto-fill, 1fr)",
        "repeat(auto-fit, 10px) auto",
        "repeat(auto-fit, 10px) repeat(auto-fill, 10px)",
        "repeat(auto-fill, fit-content(10px))",
    ] {
        assert_eq!(
            problem(&grid(&format!(r#""grid_template_columns":"{tracks}""#))),
            refused(
                LayoutProblem::AutoRepeatNeedsFixedTracks,
                "root.grid_template_columns"
            ),
            "{tracks}"
        );
    }
    assert_eq!(
        problem(&grid(r#""grid_template_columns":"0fr""#)),
        refused(LayoutProblem::OutOfRange, "root.grid_template_columns")
    );
    assert_eq!(
        problem(&grid(r#""grid_template_columns":"-10px""#)),
        refused(LayoutProblem::OutOfRange, "root.grid_template_columns")
    );
    let item = |placement: &str| {
        problem(&format!(
            r#"{{"display":"grid","children":[{{"grid_column":{placement}}}]}}"#
        ))
    };
    assert!(item("65").is_ok() && item("-65").is_ok() && item(r#""span 64""#).is_ok());
    for placement in [
        "0",
        "66",
        "-32768",
        r#""1 / -66""#,
        r#""1 / -32768""#,
        r#""span 65""#,
        r#""span 0""#,
    ] {
        assert_eq!(
            item(placement),
            refused(
                LayoutProblem::GridLineOutOfRange,
                "root.children[0].grid_column"
            ),
            "{placement}"
        );
    }
}

#[test]
fn text_style_is_checked_where_it_is_written_and_pixels_against_the_canvas() {
    let text = constant(r#""a""#);
    assert_eq!(
        problem(&format!(
            r#"{{"line_height":4,"children":[{{"text":{text}}}]}}"#
        )),
        refused(LayoutProblem::OutOfRange, "root.line_height")
    );
    for embolden in ["-0.01", "0.11"] {
        assert_eq!(
            problem(&format!(r#"{{"embolden":{embolden}}}"#)),
            refused(LayoutProblem::OutOfRange, "root.embolden")
        );
    }
    assert_eq!(layout(r#"{"embolden":0.1}"#).validate(), Ok(()));
    assert_eq!(
        problem(&format!(
            r#"{{"children":[{{"font_family":"","children":[{{"text":{text}}}]}}]}}"#
        )),
        refused(LayoutProblem::OutOfRange, "root.children[0].font_family")
    );
    assert_eq!(
        problem(&format!(r#"{{"font_size":{}}}"#, constant("1.5"))),
        refused(LayoutProblem::OutOfRange, "root.font_size")
    );
    // 1200 canvas pixels exceed the project's 1080-pixel shorter side; unknown without a canvas.
    let big = layout(&format!(r#"{{"font_size":{}}}"#, constant(r#""1200px""#)));
    assert_eq!(big.validate(), Ok(()));
    assert_eq!(
        big.validate_on(1920, 1080).map_err(issue),
        refused(LayoutProblem::OutOfRange, "root.font_size")
    );
    assert_eq!(big.validate_on(1920, 1200), Ok(()));
    assert_eq!(
        with_source(big).validate(),
        Err(ModelError::InvalidLayout {
            owner: crate::ShapeOwner::Source(id(SourceId::new, "source-a")),
            at: "root.font_size".into(),
            problem: LayoutProblem::OutOfRange,
        })
    );
    assert_eq!(
        problem(
            r#"{"children":[{"text":{"mode":"keyframes","keyframes":[{"time":0,"value":"a","interpolation":{"type":"linear"}}]}}]}"#
        ),
        refused(
            LayoutProblem::TextKeyframesInterpolate,
            "root.children[0].text"
        )
    );
}

#[test]
fn pixels_and_fractions_are_one_kind_of_length_in_keyframes() {
    let keyed = |first: &str, second: &str| {
        problem(&format!(
            r#"{{"children":[{{"width":{{"mode":"keyframes","keyframes":[
                {{"time":0,"value":{first},"interpolation":{{"type":"linear"}}}},
                {{"time":10,"value":{second},"interpolation":{{"type":"linear"}}}}]}}}}]}}"#
        ))
    };
    assert!(keyed(r#""12px""#, "0.5").is_ok());
    assert_eq!(
        keyed(r#""12px""#, r#""50%""#),
        refused(
            LayoutProblem::LengthKeyframesDiffer,
            "root.children[0].width"
        )
    );
}

#[test]
fn a_plan_tree_holds_fractions_only() {
    let Generator::Layout { root } = layout(&format!(
        r#"{{"display":"grid","grid_template_columns":"108px 1fr","padding":{},
            "children":[{{"width":{}}}]}}"#,
        constant(r#""54px 0.1""#),
        constant(r#""216px""#),
    )) else {
        unreachable!()
    };
    let planned = root.without_px(1080.0);
    assert_eq!(
        planned
            .grid_template_columns
            .as_ref()
            .map(ToString::to_string),
        Some("0.1 1fr".into())
    );
    assert_eq!(
        planned.padding,
        Some(crate::Animated::Constant {
            value: crate::Insets::from_sides([
                LayoutSize::Fraction(0.05),
                LayoutSize::Fraction(0.1),
                LayoutSize::Fraction(0.05),
                LayoutSize::Fraction(0.1),
            ])
        })
    );
    assert_eq!(
        planned.children[0].width,
        Some(crate::Animated::Constant {
            value: LayoutLength::Fraction(0.2)
        })
    );
}

#[test]
fn shape_items_are_counted_over_every_shape_node_and_named_from_the_root() {
    let fill = r#"{"type":"fill","paint":{"mode":"constant","value":{"type":"solid","color":{"red":1,"green":0,"blue":0,"alpha":1}}}}"#;
    let half = vec![fill; MAX_SHAPE_ITEMS / 2].join(",");
    let node = format!(r#"{{"shape":{{"items":[{half}]}}}}"#);
    assert!(problem(&format!(r#"{{"children":[{node}]}}"#)).is_ok());
    assert_eq!(
        problem(&format!(r#"{{"children":[{node},{node},{node}]}}"#)),
        Err((
            "root.children[2].shape.items[0]".into(),
            format!("shape: {}", ShapeProblem::TooManyItems)
        ))
    );
    let negative = format!(
        r#"{{"children":[{{"shape":{{"items":[{{"type":"ellipse","center":{},"size":{}}}]}}}}]}}"#,
        constant(r#"{"x":0.5,"y":0.5}"#),
        constant(r#"{"x":-1,"y":1}"#)
    );
    let project = with_source(layout(&negative));
    assert_eq!(
        project.validate(),
        Err(ModelError::InvalidShape {
            owner: crate::ShapeOwner::Source(id(SourceId::new, "source-a")),
            at: "root.children[0].shape.items[0].size".into(),
            problem: ShapeProblem::OutOfRange,
        })
    );
}

#[test]
fn a_layout_problem_names_its_owner_in_the_project_error() {
    let project = with_source(layout(
        r#"{"children":[{"opacity":{"mode":"constant","value":2}}]}"#,
    ));
    let error = project.validate().expect_err("out of range");
    assert_eq!(
        error,
        ModelError::InvalidLayout {
            owner: crate::ShapeOwner::Source(id(SourceId::new, "source-a")),
            at: "root.children[0].opacity".into(),
            problem: LayoutProblem::OutOfRange,
        }
    );
    assert_eq!(
        error.to_string(),
        "source source-a has an invalid layout: root.children[0].opacity has a value out of range"
    );
}

#[test]
fn a_layout_draws_text_in_a_source_or_a_node_with_or_without_text() {
    let empty = layout("{}");
    assert!(with_source(empty.clone()).draws_text());
    let mut project = project();
    project.compositions = vec![crate::Composition {
        id: id(crate::CompositionId::new, "titles"),
        nodes: vec![crate::CompositionNode::new(
            id(crate::NodeId::new, "box"),
            crate::NodeOp::Generator {
                generator: empty,
                inputs: std::collections::BTreeMap::new(),
            },
        )],
        output: Some(id(crate::NodeId::new, "box")),
        inputs: Vec::new(),
        controls: Vec::new(),
    }];
    assert!(project.draws_text());
}

#[test]
fn a_layout_animates_when_any_value_or_shape_in_it_is_keyed() {
    let root = |json: &str| match layout(json) {
        Generator::Layout { root } => root,
        _ => unreachable!(),
    };
    assert!(!root(r#"{"children":[{"opacity":{"mode":"constant","value":0.5}}]}"#).is_animated());
    assert!(
        root(r#"{"children":[{"children":[{"gap":{"mode":"keyframes","keyframes":[{"time":0,"value":0,"interpolation":{"type":"hold"}}]}}]}]}"#)
            .is_animated()
    );
    assert!(
        root(r#"{"font_size":{"mode":"keyframes","keyframes":[{"time":0,"value":"10px","interpolation":{"type":"hold"}}]}}"#)
            .is_animated()
    );
    let isolated: LayoutNode = serde_json::from_str(r#"{"overflow":"hidden"}"#).expect("node");
    assert!(isolated.is_isolated() && !isolated.has_visual());
}

#[test]
fn a_layout_text_takes_every_selector_but_timing_and_class() {
    let text = constant(r#""Every unit""#);
    let animated = |selector: &str| {
        problem(&format!(
            r#"{{"children":[{{"text":{text},"text_animators":[{{"selector":{selector},
                "properties":{{"opacity":{}}}}}]}}]}}"#,
            constant("0.5")
        ))
    };
    for selector in [
        r#"{"type":"range"}"#,
        r#"{"type":"nth","step":2,"offset":1}"#,
        r#"{"type":"wave","based_on":"words","wavelength":3}"#,
        r#"{"type":"wiggly","wiggles_per_second":4,"seed":7}"#,
    ] {
        assert_eq!(animated(selector), Ok(()), "{selector}");
    }
    for selector in [
        r#"{"type":"timing","state":"active"}"#,
        r#"{"type":"class","class":"key"}"#,
    ] {
        assert_eq!(
            animated(selector),
            refused(LayoutProblem::OutOfRange, "root.children[0].text_animators"),
            "{selector}"
        );
    }
}

#[test]
fn keyed_run_paint_and_a_moving_wiggly_animate_a_layout_and_lint_their_keys() {
    let root = |json: &str| match layout(json) {
        Generator::Layout { root } => root,
        _ => unreachable!(),
    };
    let late = r##"{"mode":"keyframes","keyframes":[
        {"time":0,"value":"#ff0000","interpolation":{"type":"linear"}},
        {"time":480000,"value":"#0000ff","interpolation":{"type":"linear"}},
        {"time":720000,"value":"#00ff00","interpolation":{"type":"linear"}}]}"##;
    let runs = format!(
        r#"[{{"text":"red ","style":{{"fill":{late},
            "strokes":[{{"color":{late},"width":0.02}}],
            "shadows":[{{"color":{late},"blur":0.1}}],
            "background":{{"color":{late}}}}}}},{{"text":"plain"}}]"#
    );
    let keyed = format!(r#"{{"text":{}}}"#, constant(&runs));
    assert_eq!(problem(&keyed), Ok(()));
    assert!(root(&keyed).is_animated());
    let still_runs = r##"[{"text":"red ","style":{"fill":"#ff0000"}},{"text":"plain"}]"##;
    assert!(!root(&format!(r#"{{"text":{}}}"#, constant(still_runs))).is_animated());
    let wiggly = |rate: &str| {
        root(&format!(
            r#"{{"text":{},"text_animators":[{{"selector":{{"type":"wiggly","wiggles_per_second":{rate}}},
                "properties":{{"opacity":{}}}}}]}}"#,
            constant(r#""a""#),
            constant("0.5")
        ))
    };
    assert!(wiggly("3").is_animated());
    assert!(!wiggly("0").is_animated());

    let issues = with_source(layout(&keyed)).lint();
    let mut unreached: Vec<_> = issues
        .iter()
        .filter_map(|issue| match issue {
            crate::LintIssue::UnreachedKeyframe { property, .. } => Some(property.as_str()),
            _ => None,
        })
        .collect();
    unreached.sort_unstable();
    assert_eq!(
        unreached,
        [
            "root.text.value[0].style.background.color",
            "root.text.value[0].style.fill",
            "root.text.value[0].style.shadows[0].color",
            "root.text.value[0].style.strokes[0].color",
        ]
    );
}

#[test]
fn lint_reports_a_layout_shape_nodes_empty_subpaths() {
    let path = constant(r#"{"subpaths":[{"vertices":[]}]}"#);
    let generated = layout(&format!(
        r#"{{"children":[{{}},{{"shape":{{"items":[{{"type":"path","path":{path}}}]}}}}]}}"#
    ));
    let issues = with_source(generated).lint();
    let empty: Vec<_> = issues
        .iter()
        .filter_map(|issue| match issue {
            crate::LintIssue::EmptySubpath { at, .. } => Some(at.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(empty, ["root.children[1].shape.items[0].path.subpaths[0]"]);
}

fn composition_project(nodes: &str, sources: &str) -> Result<Project, ModelError> {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": 1280, "height": 720, "frame_rate": {{ "num": 30, "den": 1 }},
                         "sample_rate": 48000 }},
          "sources": [ {{ "id": "still", "kind": "image", "locator": "still.png" }} {sources} ],
          "compositions": [ {{ "id": "card", "output": "panel", "nodes": [ {nodes} ] }} ],
          "timeline": {{ "tracks": [] }}
        }}"#
    );
    Project::from_json(&json).map_err(|error| match error {
        crate::ProjectLoadError::InvalidProject(error) => error,
        other => panic!("{other}"),
    })
}

const IMAGE_PANEL: &str = r#"{ "type": "layout", "root": { "children": [
    { "width": { "mode": "constant", "value": 0.5 }, "image": { "input": "photo", "fit": "cover" } } ] } }"#;

#[test]
fn an_image_box_reads_its_input_fit_and_position_and_writes_back_what_was_written() {
    let generator = layout(
        r#"{"children":[{"image":{"input":"photo"}},
            {"image":{"input":"photo","fit":"scale_down","position":{"mode":"constant","value":{"x":0,"y":1}}}}]}"#,
    );
    assert_eq!(generator.validate(), Ok(()));
    let Generator::Layout { root } = &generator else {
        panic!("a layout");
    };
    let first = root.children[0].image.as_ref().expect("an image");
    assert_eq!(
        (first.input.as_str(), first.fit, &first.position),
        ("photo", None, &None)
    );
    assert_eq!(
        root.children[1].image.as_ref().and_then(|image| image.fit),
        Some(crate::ObjectFit::ScaleDown)
    );
    let written = serde_json::to_value(&generator).expect("writes");
    assert_eq!(
        written["root"]["children"][0]["image"],
        serde_json::json!({ "input": "photo" })
    );
    assert_eq!(
        serde_json::from_value::<Generator>(written).expect("reads back"),
        generator
    );
    assert_eq!(
        generator.image_inputs().into_iter().collect::<Vec<_>>(),
        ["photo"]
    );
    assert!(!root.children[0].is_isolated());
    assert!(!root.is_animated());
    assert!(
        root_of(&layout(
            r#"{"children":[{"image":{"input":"photo","position":{"mode":"keyframes","keyframes":[
                {"time":0,"value":{"x":0,"y":0},"interpolation":{"type":"linear"}},
                {"time":30000,"value":{"x":1,"y":1},"interpolation":{"type":"linear"}}]}}}]}"#,
        ))
        .is_animated()
    );
}

fn root_of(generator: &Generator) -> &LayoutNode {
    match generator {
        Generator::Layout { root } => root,
        _ => unreachable!(),
    }
}

#[test]
fn an_image_box_is_a_leaf_that_names_an_input() {
    assert_eq!(
        problem(r#"{"children":[{"image":{"input":"a"},"text":{"mode":"constant","value":"x"}}]}"#),
        refused(LayoutProblem::ImageWithOtherContent, "root.children[0]")
    );
    assert_eq!(
        problem(r#"{"children":[{"image":{"input":"a"},"children":[{}]}]}"#),
        refused(LayoutProblem::ImageWithOtherContent, "root.children[0]")
    );
    for field in [
        r#""display":"grid""#,
        r#""flex_direction":"column""#,
        r#""gap":{"mode":"constant","value":0.1}"#,
    ] {
        assert_eq!(
            problem(&format!(
                r#"{{"children":[{{"image":{{"input":"a"}},{field}}}]}}"#
            )),
            refused(LayoutProblem::ContainerFieldOnImage, "root.children[0]"),
            "{field}"
        );
    }
    assert_eq!(
        problem(r#"{"children":[{"image":{"input":"1st"}}]}"#),
        refused(LayoutProblem::OutOfRange, "root.children[0].image.input")
    );
    assert!(
        serde_json::from_str::<Generator>(
            r#"{"type":"layout","root":{"image":{"input":"a","fit":"stretch"}}}"#
        )
        .is_err()
    );
    assert_eq!(
        problem(
            r#"{"image":{"input":"a"},"padding":{"mode":"constant","value":0.1},"opacity":{"mode":"constant","value":0.5}}"#
        ),
        Ok(())
    );
}

#[test]
fn a_generated_source_refuses_an_image_box_with_the_reason() {
    let project = with_source(layout(r#"{"children":[{},{"image":{"input":"photo"}}]}"#));
    let error = project.validate().expect_err("a source has no inputs");
    assert_eq!(
        error,
        ModelError::InvalidLayout {
            owner: crate::ShapeOwner::Source(id(SourceId::new, "source-a")),
            at: "root.children[1].image".into(),
            problem: LayoutProblem::ImageWithoutInputs,
        }
    );
    assert_eq!(
        error.to_string(),
        "source source-a has an invalid layout: root.children[1].image shows an image, which a \
         generated source has no inputs to give"
    );
}

#[test]
fn a_generator_node_gives_its_image_boxes_the_inputs_they_name() {
    let panel = |inputs: &str| {
        format!(
            r#"{{ "id": "photo", "op": {{ "type": "media", "source_id": "still" }} }},
               {{ "id": "panel", "op": {{ "type": "generator", "generator": {IMAGE_PANEL} {inputs} }} }}"#
        )
    };
    let shown = composition_project(
        &panel(r#", "inputs": { "photo": "photo", "spare": null }"#),
        "",
    )
    .expect("valid");
    let node = &shown.compositions[0].nodes[1];
    assert_eq!(
        node.needed_inputs(),
        [crate::NodeInput::EffectInput(
            "photo",
            Some(&id(crate::NodeId::new, "photo"))
        )]
    );
    assert_eq!(node.op.inputs().len(), 2);
    let written = serde_json::to_value(&shown).expect("writes");
    assert_eq!(
        written["compositions"][0]["nodes"][1]["op"]["inputs"],
        serde_json::json!({ "photo": "photo", "spare": null })
    );
    let unnamed = serde_json::to_value(
        composition_project(
            r#"{ "id": "panel", "op": { "type": "generator", "generator": { "type": "fill",
                "paint": { "type": "solid", "color": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } } } } }"#,
            "",
        )
        .expect("valid"),
    )
    .expect("writes");
    assert!(
        unnamed["compositions"][0]["nodes"][0]["op"]
            .get("inputs")
            .is_none()
    );

    let missing = composition_project(&panel(""), "").expect_err("no input named photo");
    assert_eq!(
        missing.to_string(),
        "composition card node panel has an invalid layout: root.children[0].image.input \
         shows an input its generator node does not name"
    );
    assert!(matches!(
        composition_project(&panel(r#", "inputs": { "photo": "nowhere" }"#), ""),
        Err(ModelError::UnknownNodeInput { input, .. }) if input == "inputs.photo"
    ));
    assert!(matches!(
        composition_project(
            &panel(r#", "inputs": { "photo": "photo", "9lives": null }"#),
            ""
        ),
        Err(ModelError::InvalidNode { .. })
    ));
    let nine = (0..=crate::MAX_GENERATOR_INPUTS)
        .map(|index| format!(r#""i{index}": null"#))
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        serde_json::from_str::<crate::NodeOp>(&format!(
            r#"{{"type":"generator","generator":{IMAGE_PANEL},"inputs":{{{nine}}}}}"#
        ))
        .is_err()
    );
    let cycle = composition_project(
        &format!(
            r#"{{ "id": "panel", "op": {{ "type": "generator", "generator": {IMAGE_PANEL},
                  "inputs": {{ "photo": "blur" }} }} }},
               {{ "id": "blur", "op": {{ "type": "transform", "input": "panel" }} }}"#
        ),
        "",
    );
    assert!(
        matches!(cycle, Err(ModelError::CompositionCycle { .. })),
        "{cycle:?}"
    );
    let bypassed = composition_project(
        &panel(r#", "inputs": { "photo": "photo" } "#).replace(
            r#"{ "id": "panel", "op""#,
            r#"{ "id": "panel", "bypass": true, "op""#,
        ),
        "",
    );
    assert!(
        matches!(bypassed, Err(ModelError::InvalidNode { .. })),
        "{bypassed:?}"
    );
}

#[test]
fn layout_fill_refuses_mismatched_paint_keyframes_and_isolated_message_names_blend_and_clip() {
    let root: LayoutNode = serde_json::from_value(serde_json::json!({
        "fill": {
            "mode": "keyframes",
            "keyframes": [
                { "time": 0, "value": { "type": "solid", "color": "#ff0000" },
                  "interpolation": { "type": "linear" } },
                { "time": 24000, "value": {
                    "type": "linear_gradient",
                    "start": { "x": 0.0, "y": 0.0 },
                    "end": { "x": 1.0, "y": 0.0 },
                    "spread": "pad",
                    "stops": [
                        { "offset": 0.0, "color": "#ff0000" },
                        { "offset": 1.0, "color": "#0000ff" }
                    ]
                }, "interpolation": { "type": "linear" } }
            ]
        }
    }))
    .expect("parses");
    assert_eq!(
        Generator::Layout {
            root: Box::new(root)
        }
        .validate()
        .map_err(issue),
        refused(LayoutProblem::PaintKeyframesDiffer, "root.fill")
    );

    let children: Vec<serde_json::Value> = (0..=crate::MAX_LAYOUT_ISOLATED)
        .map(|_| serde_json::json!({ "blend_mode": "multiply" }))
        .collect();
    let isolated: LayoutNode =
        serde_json::from_value(serde_json::json!({ "children": children })).expect("parses");
    let (_, message) = Generator::Layout {
        root: Box::new(isolated),
    }
    .validate()
    .map_err(issue)
    .expect_err("too many isolated");
    assert_eq!(message, LayoutProblem::TooManyIsolated.to_string());
    assert!(message.contains("blend mode"), "{message}");
    assert!(message.contains("clip path"), "{message}");
}

fn nested_generator_project(levels: usize, shapes: bool) -> String {
    let (open, leaf, close) = if shapes {
        (
            r#"{"type":"group","items":["#,
            r#"{"type":"rectangle","center":{"mode":"constant","value":{"x":0.5,"y":0.5}},"size":{"mode":"constant","value":{"x":0.2,"y":0.2}}}"#,
            "]}",
        )
    } else {
        (r#"{"children":["#, "{}", "]}")
    };
    let tree = format!("{}{leaf}{}", open.repeat(levels), close.repeat(levels));
    let generator = if shapes {
        format!(r#"{{"type":"shapes","items":[{tree}]}}"#)
    } else {
        format!(r#"{{"type":"layout","root":{tree}}}"#)
    };
    format!(
        r#"{{"schema_version":1,"id":"p","name":"P",
        "settings":{{"width":64,"height":36,"frame_rate":{{"num":30,"den":1}},"sample_rate":48000}},
        "sources":[{{"id":"g","kind":"generated","generator":{generator}}}],
        "timeline":{{"tracks":[]}}}}"#
    )
}

fn parse_on_stack(text: String, stack: usize) -> Result<(), String> {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            crate::Project::from_json(&text)
                .map(drop)
                .map_err(|error| error.to_string())
        })
        .expect("parse thread")
        .join()
        .expect("parsing did not overflow its stack")
}

fn deepest_parsed(shapes: bool) -> usize {
    (1..200)
        .find(|&levels| {
            parse_on_stack(nested_generator_project(levels, shapes), 64 << 20)
                .is_err_and(|error| error.contains("recursion limit"))
        })
        .expect("a recursion limit")
        - 1
}

#[test]
fn the_deepest_parsed_generator_trees_fit_a_small_thread_stack() {
    for shapes in [false, true] {
        let levels = deepest_parsed(shapes);
        let result = parse_on_stack(nested_generator_project(levels, shapes), 512 * 1024);
        assert!(result.is_err(), "{levels} levels: {result:?}");
    }
}

#[test]
fn a_project_with_its_tags_last_loads_on_the_stack_its_parser_needs() {
    let leaf = r#"{"center":{"value":{"x":0.5,"y":0.5},"mode":"constant"},"size":{"value":{"x":0.2,"y":0.2},"mode":"constant"},"type":"rectangle"}"#;
    let levels = crate::MAX_SHAPE_DEPTH - 1;
    let item = format!(
        "{}{leaf}{}",
        r#"{"items":["#.repeat(levels),
        r#"],"type":"group"}"#.repeat(levels)
    );
    let text = nested_generator_project(0, true).replacen(
        r#"{"type":"shapes","items":["#,
        &format!(r#"{{"type":"shapes","items":[{item},"#),
        1,
    );
    parse_on_stack(text, 640 * 1024).expect("the project loads");
}

const SHAPE_GROUP: &str = r#"{"type":"group","items":["#;
const SHAPE_LEAF: &str = r#"{"type":"rectangle","center":{"mode":"constant","value":{"x":0.5,"y":0.5}},"size":{"mode":"constant","value":{"x":0.2,"y":0.2}}}"#;

fn layout_project(root: &str) -> String {
    format!(
        r#"{{"schema_version":1,"id":"p","name":"P",
        "settings":{{"width":64,"height":36,"frame_rate":{{"num":30,"den":1}},"sample_rate":48000}},
        "sources":[{{"id":"g","kind":"generated","generator":{{"type":"layout","root":{root}}}}}],
        "timeline":{{"tracks":[]}}}}"#
    )
}

fn nested_layout(levels: usize, leaf: &str) -> String {
    format!(
        "{}{leaf}{}",
        r#"{"children":["#.repeat(levels),
        "]}".repeat(levels)
    )
}

fn parse(text: &str) -> Result<crate::Project, String> {
    crate::Project::from_json(text).map_err(|error| error.to_string())
}

#[test]
fn trees_at_their_depth_limit_parse_and_one_level_more_is_refused_at_its_path() {
    for (levels, shapes) in [(15, false), (31, true)] {
        assert!(
            parse(&nested_generator_project(levels, shapes)).is_ok(),
            "{levels} levels"
        );
    }
    let layout = parse(&nested_generator_project(16, false)).expect_err("too deep");
    assert!(
        layout.ends_with(&format!(
            ": root{} nests nodes too deeply",
            ".children[0]".repeat(16)
        )),
        "{layout}"
    );
    let shapes = parse(&nested_generator_project(32, true)).expect_err("too deep");
    assert!(
        shapes.ends_with(&format!(
            ": items{}.items nests groups too deeply",
            "[0].items".repeat(31) + "[0]"
        )),
        "{shapes}"
    );
}

#[test]
fn a_deep_shape_inside_a_deep_layout_keeps_every_level() {
    let shape = format!("{}{SHAPE_LEAF}{}", SHAPE_GROUP.repeat(20), "]}".repeat(20));
    let leaf = format!(r#"{{"shape":{{"items":[{shape}]}}}}"#);
    let project = parse(&layout_project(&nested_layout(15, &leaf))).expect("parses");
    let Some(Generator::Layout { root }) = &project.sources[0].generator else {
        panic!("a layout");
    };
    let mut node: &LayoutNode = root;
    for _ in 0..15 {
        node = &node.children[0];
    }
    let mut items = &node.shape.as_ref().expect("shape").items;
    for _ in 0..20 {
        let crate::ShapeItem::Group { items: inner, .. } = &items[0] else {
            panic!("a group");
        };
        items = inner;
    }
    assert!(matches!(items[..], [crate::ShapeItem::Rectangle(_)]));
}

#[test]
fn a_child_list_past_the_depth_limit_still_has_its_length_limit() {
    let children = vec!["{}"; MAX_LAYOUT_NODES + 1].join(",");
    let leaf = format!(r#"{{"children":[{children}]}}"#);
    let error = parse(&layout_project(&nested_layout(15, &leaf))).expect_err("too long");
    assert!(
        error.contains(&format!("at most {MAX_LAYOUT_NODES} elements")),
        "{error}"
    );
}

#[test]
fn a_refused_deep_tree_leaves_the_next_parse_on_its_thread_unchanged() {
    let cut = format!("{}{{\"unknown\":1}}", r#"{"children":["#.repeat(20));
    for refused in [
        nested_generator_project(40, false),
        nested_generator_project(40, true),
        layout_project(&cut),
    ] {
        assert!(parse(&refused).is_err());
        for (levels, shapes) in [(15, false), (31, true)] {
            assert!(
                parse(&nested_generator_project(levels, shapes)).is_ok(),
                "{levels} levels after a refused tree"
            );
        }
    }
}
