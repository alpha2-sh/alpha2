use super::*;

fn promo() -> Value {
    json!({
        "compose_version": 1,
        "template": {"id": "acme/promo", "version": 2, "kind": "video", "title": "Promo"},
        "params": [
            {"name": "headline", "type": "text", "max_chars": 20},
            {"name": "price", "type": "number", "min": 0, "required": false},
            {"name": "photo", "type": "media", "accept": ["image"]},
            {"name": "show_badge", "type": "bool", "default": false},
            {"name": "layout", "type": "enum", "values": ["wide", "tall"], "default": "wide"},
            {"name": "tags", "type": "list", "max_items": 3, "item": [{"name": "label", "type": "text"}]},
        ],
        "canvas": {"$switch": "layout", "cases": {"wide": "1080p", "tall": "story"}},
        "duration": 3,
        "body": {
            "type": "stack",
            "children": [
                {"type": "media", "path": {"$param": "photo"}, "fit": "cover"},
                {"type": "text", "text": "{{headline}} only {{price}}"},
                {"$if": "show_badge", "then": {"type": "shape", "shapes": [{"shape": "ellipse"}]}},
                {"$each": "tags", "as": "tag", "node": {"type": "text", "text": "#{{tag.label}}"}},
            ],
        },
    })
}

#[test]
fn a_video_template_binds_its_data_into_a_plain_spec() {
    let data = json!({
        "headline": "Summer",
        "price": 30,
        "photo": "shot.jpg",
        "show_badge": true,
        "layout": "tall",
        "tags": [{"label": "new"}, {"label": "sale"}],
    });
    let spec = bind(&promo(), &data, &BindOptions::default()).expect("binds");
    assert!(!spec.to_string().contains('$'));
    assert_eq!(spec["canvas"], "story");
    let children = spec["body"]["children"].as_array().expect("children");
    assert_eq!(children[0]["path"], "shot.jpg");
    assert_eq!(children[1]["text"], "Summer only 30");
    assert_eq!(children[2]["type"], "shape");
    assert_eq!(children[3]["text"], "#new");
    assert_eq!(children[4]["text"], "#sale");
    assert!(crate::parse_spec(&spec.to_string()).is_ok());
}

#[test]
fn defaults_fill_in_and_absent_optional_values_drop_out() {
    let data = json!({"headline": "Hi", "photo": "a.jpg", "tags": []});
    let spec = bind(&promo(), &data, &BindOptions::default()).expect("binds");
    let children = spec["body"]["children"].as_array().expect("children");
    // No badge, no tags, and the missing price is empty text.
    assert_eq!(children.len(), 2);
    assert_eq!(children[1]["text"], "Hi only ");
    assert_eq!(spec["canvas"], "1080p");
}

#[test]
fn data_is_checked_against_the_parameters() {
    let refuse = |data: Value| {
        bind(&promo(), &data, &BindOptions::default())
            .expect_err("refused")
            .to_string()
    };
    assert!(refuse(json!({"photo": "a.jpg", "tags": []})).contains("headline is required"));
    assert!(
        refuse(json!({"headline": "x".repeat(21), "photo": "a.jpg", "tags": []}))
            .contains("at most 20")
    );
    assert!(
        refuse(json!({"headline": "Hi", "photo": "a.jpg", "tags": [], "colour": "red"}))
            .contains("not a parameter")
    );
    assert!(
        refuse(json!({"headline": "Hi", "photo": "a.jpg", "tags": [], "layout": "square"}))
            .contains("wide, tall")
    );
    assert!(
        refuse(json!({"headline": "Hi", "photo": "a.jpg", "tags": [{}, {}, {}, {}]}))
            .contains("items")
    );
    assert!(
        refuse(json!({"headline": "Hi", "photo": "a.jpg", "tags": [{"label": 3}]}))
            .contains("text")
    );
}

#[test]
fn a_node_template_is_a_node_with_its_placement_and_theme_overrides_a_video_templates() {
    let card = json!({
        "template": {"id": "acme/card", "version": 1, "kind": "node"},
        "params": [{"name": "title", "type": "text"}],
        "node": {"type": "text", "text": {"$param": "title"}},
    });
    let spec = json!({
        "duration": 2,
        "body": {"type": "acme/card", "with": {"title": "Hello"}, "at": 0.5, "inset": 10},
    });
    let options = BindOptions {
        theme: Some(json!("clean-light")),
        templates: vec![card],
    };
    let bound = bind(&spec, &Value::Null, &options).expect("expands");
    assert_eq!(bound["theme"], "clean-light");
    assert_eq!(bound["body"]["type"], "stack");
    assert_eq!(bound["body"]["at"], 0.5);
    assert_eq!(bound["body"]["children"][0]["text"], "Hello");
    let missing = bind(&spec, &Value::Null, &BindOptions::default()).expect_err("no template");
    assert!(missing.message.contains("no template"));
}

#[test]
fn if_takes_then_for_a_true_bool_or_a_value_that_is_given_and_not_empty() {
    let template = json!({
        "template": {"id": "acme/t", "version": 1, "kind": "node"},
        "params": [{"name": "subtitle", "type": "text", "required": false}],
        "node": {"type": "stack", "children": [
            {"$if": "subtitle", "then": {"type": "text", "text": "{{subtitle}}"}},
        ]},
    });
    let children = |data: Value| {
        bind(&template, &data, &BindOptions::default()).expect("binds")["children"]
            .as_array()
            .expect("children")
            .len()
    };
    assert_eq!(children(json!({"subtitle": "Hi"})), 1);
    assert_eq!(children(json!({"subtitle": ""})), 0);
    assert_eq!(children(json!({})), 0);
    assert!(
        lint(&template, None, &[])
            .iter()
            .all(|issue| issue.code != "template.param_type")
    );
}

#[test]
fn a_template_cannot_name_itself() {
    let looping = json!({
        "template": {"id": "acme/loop", "version": 1, "kind": "node"},
        "node": {"type": "acme/loop"},
    });
    let spec = json!({"duration": 1, "body": {"type": "acme/loop"}});
    let options = BindOptions {
        theme: None,
        templates: vec![looping],
    };
    assert!(
        bind(&spec, &Value::Null, &options)
            .expect_err("a cycle")
            .message
            .contains("names itself")
    );
}

#[test]
fn the_built_in_reveals_wrap_any_node() {
    let spec = json!({
        "duration": 2,
        "body": {"type": "alpha2/wipe-reveal", "with": {
            "content": {"type": "color", "color": "#ff0000"},
            "from": "top",
        }},
    });
    let bound = bind(&spec, &Value::Null, &BindOptions::default()).expect("binds");
    let mask = &bound["body"]["children"][0];
    assert_eq!(mask["type"], "mask");
    assert_eq!(mask["shapes"][0]["center"]["from"], json!([0.5, 0]));
    assert!(crate::parse_spec(&bound.to_string()).is_ok());
    for template in crate::library::TEMPLATES.iter() {
        let issues = lint(template, None, &[]);
        assert!(
            issues
                .iter()
                .all(|issue| issue.severity == alpha2_diagnose::Severity::Warning),
            "{issues:?}"
        );
    }
}

#[test]
fn the_data_schema_says_what_each_parameter_takes() {
    let schema = data_schema(&promo()).expect("a schema");
    assert_eq!(schema["title"], "Promo");
    assert_eq!(schema["properties"]["headline"]["maxLength"], 20);
    assert_eq!(
        schema["properties"]["layout"]["enum"],
        json!(["wide", "tall"])
    );
    assert_eq!(
        schema["properties"]["photo"]["x-alpha2-media"]["accept"],
        json!(["image"])
    );
    assert_eq!(
        schema["properties"]["tags"]["items"]["properties"]["label"]["type"],
        "string"
    );
    let required = schema["required"].as_array().expect("required");
    assert!(required.contains(&json!("headline")) && !required.contains(&json!("price")));
    assert_eq!(schema["additionalProperties"], false);
}

#[test]
fn lint_finds_unknown_names_unused_parameters_and_literal_content() {
    let template = json!({
        "template": {"id": "acme/bad", "version": 1, "kind": "node"},
        "params": [
            {"name": "title", "type": "text"},
            {"name": "unused", "type": "bool", "default": true},
            {"name": "flag", "type": "text"},
        ],
        "node": {"type": "stack", "children": [
            {"type": "text", "text": "{{title}} {{subtitle}}"},
            {"type": "text", "text": "Buy now"},
            {"type": "media", "path": "logo.png"},
            {"type": "color", "color": "#ff3366"},
            {"type": "color", "color": "#000000"},
            {"$switch": "flag", "cases": {"a": {"type": "color"}}},
        ]},
    });
    let issues = lint(&template, None, &[]);
    let codes = issues
        .iter()
        .map(|issue| issue.code.as_str())
        .collect::<Vec<_>>();
    assert!(codes.contains(&"template.unknown_param"), "{issues:?}");
    assert!(codes.contains(&"template.unused_param"), "{issues:?}");
    assert!(codes.contains(&"template.literal_text"), "{issues:?}");
    assert!(codes.contains(&"template.literal_media"), "{issues:?}");
    assert!(codes.contains(&"template.param_type"), "{issues:?}");
    assert_eq!(
        codes
            .iter()
            .filter(|code| **code == "template.literal_color")
            .count(),
        1,
        "{issues:?}"
    );
}

fn holds_template_node(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(holds_template_node),
        Value::Object(object) => {
            object
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.contains('/') || bare_template(kind).is_some())
                || object.values().any(holds_template_node)
        }
        _ => false,
    }
}

#[test]
fn a_spec_without_template_nodes_binds_to_itself() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/old-specs.golden.json");
    let golden: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("JSON");
    let mut plain = 0;
    for spec in golden["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .map(|case| &case["spec"])
    {
        if !holds_template_node(spec) {
            assert_eq!(
                &bind(spec, &Value::Null, &BindOptions::default()).expect("binds"),
                spec
            );
            plain += 1;
        }
    }
    assert!(plain > 0);
}

fn rows_template() -> Value {
    json!({
        "compose_version": 1,
        "template": {"id": "acme/rows", "version": 1, "kind": "video"},
        "params": [{"name": "rows", "type": "list", "item": [{"name": "label", "type": "text"}]}],
        "duration": 1,
        "body": {"type": "stack", "children": [
            {"$each": "rows", "as": "row", "node": {"type": "text", "text": "{{row.$index}} {{row.label}}"}},
        ]},
    })
}

fn rows(count: usize) -> Value {
    json!({"rows": (0..count).map(|index| json!({"label": format!("row {index}")})).collect::<Vec<_>>()})
}

#[test]
fn binding_stops_at_its_value_budget() {
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/cube", "version": 1, "kind": "video"},
        "params": [{"name": "items", "type": "list", "item": [{"name": "label", "type": "text"}]}],
        "duration": 1,
        "body": {"type": "stack", "children": [
            {"$each": "items", "as": "a", "node": {"type": "stack", "children": [
                {"$each": "items", "as": "b", "node": {"type": "stack", "children": [
                    {"$each": "items", "as": "c", "node": {"type": "color"}},
                ]}},
            ]}},
        ]},
    });
    let data = json!({"items": vec![json!({"label": "x"}); 200]});
    let error = bind(&template, &data, &BindOptions::default()).expect_err("over the budget");
    assert!(error.message.contains("more than 100000 values"), "{error}");
    assert!(
        error.path.starts_with("template.body.children[0].node"),
        "{error}"
    );

    // A long string counts one value per 64 bytes, so the budget bounds bytes too.
    let long = json!({"rows": [{"label": "x".repeat(64 * MAX_BOUND_VALUES)}]});
    let error = bind(&rows_template(), &long, &BindOptions::default()).expect_err("too long");
    assert!(error.message.contains("more than 100000 values"), "{error}");

    let bound = bind(&rows_template(), &rows(3), &BindOptions::default()).expect("binds");
    assert_eq!(bound["body"]["children"][2]["text"], "2 row 2");
}

#[test]
fn binding_grows_with_its_rows() {
    alpha2_scaling_support::assert_linear("binding rows", 1_000, rows, |data| {
        bind(&rows_template(), data, &BindOptions::default()).expect("binds");
    });
}

#[test]
fn lint_answers_at_once_for_minimums_no_binding_meets() {
    let template = |item: Value| {
        json!({
            "compose_version": 1,
            "template": {"id": "acme/many", "version": 1, "kind": "video"},
            "params": [{"name": "items", "type": "list", "min_items": 1_000, "item": [item]}],
            "duration": 1,
            "body": {"type": "stack", "children": [
                {"$each": "items", "as": "item", "node": {"type": "color"}},
            ]},
        })
    };
    let huge = json!({
        "compose_version": 1,
        "template": {"id": "acme/huge", "version": 1, "kind": "video"},
        "params": [{"name": "items", "type": "list", "min_items": 1_000_000_000_u64,
                    "item": [{"name": "label", "type": "text"}]}],
        "duration": 1,
        "body": {"type": "color"},
    });
    let issues = lint(&huge, None, &[]);
    assert!(
        issues
            .iter()
            .any(|issue| issue.path.to_string() == "template.params[0].min_items"),
        "{issues:?}"
    );
    // Each level is allowed alone; nested they ask for 10^9 values.
    let nested = template(json!({"name": "inner", "type": "list", "min_items": 1_000,
        "item": [{"name": "deepest", "type": "list", "min_items": 1_000,
                  "item": [{"name": "label", "type": "text"}]}]}));
    let issues = lint(&nested, None, &[]);
    assert!(
        issues
            .iter()
            .any(|issue| issue.code == "template.bind" && issue.message.contains("100000 values")),
        "{issues:?}"
    );
    // A minimum within the budget is sampled as declared.
    let text = template(json!({"name": "label", "type": "text", "min_chars": 100}));
    let issues = lint(&text, None, &[]);
    assert!(issues.iter().all(|issue| !issue.is_error()), "{issues:?}");
}

fn peak_resident_bytes() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let kib = line.split_whitespace().nth(1)?.parse::<usize>().ok()?;
    Some(kib * 1024)
}

#[test]
fn interpolation_is_refused_before_it_builds_a_string_past_the_value_budget() {
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/repeat", "version": 1, "kind": "video"},
        "params": [{"name": "p", "type": "text"}],
        "duration": 1,
        "body": {"type": "text", "text": "{{p}}".repeat(1_000)},
    });
    let data = json!({"p": "x".repeat(400_000)});
    let before = peak_resident_bytes();
    let error = bind(&template, &data, &BindOptions::default()).expect_err("over the budget");
    assert!(error.message.contains("more than 100000 values"), "{error}");
    if let (Some(before), Some(after)) = (before, peak_resident_bytes()) {
        let grown = after.saturating_sub(before);
        assert!(
            grown < 100_000_000,
            "peak resident memory grew by {grown} bytes for a 400 MB result"
        );
    }
}

#[test]
fn lint_reports_an_unknown_name_once_under_nested_loops() {
    let mut node = json!({"type": "text", "text": {"$param": "missing"}});
    for _ in 0..10 {
        node = json!({"type": "stack", "children": [{"$each": "rows", "as": "r", "node": node}]});
    }
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/nested", "version": 1, "kind": "video"},
        "params": [{"name": "rows", "type": "list", "item": [{"name": "label", "type": "text"}]}],
        "duration": 1,
        "body": node,
    });
    let unknown = lint(&template, None, &[])
        .into_iter()
        .filter(|issue| issue.code == "template.unknown_param" && issue.message.contains("missing"))
        .count();
    assert_eq!(unknown, 1);
}

fn repeated_text(repeats: usize, value_bytes: usize) -> Result<Value, ComposeError> {
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/repeat", "version": 1, "kind": "video"},
        "params": [{"name": "p", "type": "text"}],
        "duration": 1,
        "body": {"type": "text", "text": "{{p}}".repeat(repeats)},
    });
    bind(
        &template,
        &json!({"p": "x".repeat(value_bytes)}),
        &BindOptions::default(),
    )
}

#[test]
fn interpolation_binds_up_to_the_value_budget_and_refuses_one_byte_more() {
    let (mut bound, mut refused) = (0, MAX_BOUND_VALUES * STRING_BYTES_PER_VALUE);
    while refused - bound > 1 {
        let middle = usize::midpoint(bound, refused);
        if repeated_text(1, middle).is_ok() {
            bound = middle;
        } else {
            refused = middle;
        }
    }
    assert_eq!(bound % STRING_BYTES_PER_VALUE, STRING_BYTES_PER_VALUE - 1);
    assert!(bound > (MAX_BOUND_VALUES - 100) * STRING_BYTES_PER_VALUE);
    let error = repeated_text(1, refused).expect_err("one byte past the budget");
    assert!(error.message.contains("more than 100000 values"), "{error}");
}

#[test]
fn lint_reports_a_typo_in_an_aliased_loop_node_once() {
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/loop", "version": 1, "kind": "video"},
        "params": [{"name": "rows", "type": "list", "item": [{"name": "label", "type": "text"}]}],
        "duration": 1,
        "body": {"type": "stack", "children": [
            {"$each": "rows", "as": "r", "node": {"type": "text", "text": {"$param": "lable"}}}
        ]},
    });
    let issues = lint(&template, None, &[]);
    let typo = issues
        .iter()
        .filter(|issue| issue.code == "template.unknown_param" && issue.message.contains("lable"))
        .count();
    assert_eq!(typo, 1, "{issues:?}");
}

#[test]
fn a_list_default_takes_its_item_defaults_as_given_data_does() {
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/rows", "version": 1, "kind": "video", "title": "Rows"},
        "params": [{"name": "rows", "type": "list", "default": [{"label": "A"}], "item": [
            {"name": "label", "type": "text"},
            {"name": "tint", "type": "color", "default": "#ff0000"},
        ]}],
        "duration": 1,
        "body": {"type": "stack", "children": [{"$each": "rows", "as": "row",
            "node": {"type": "text", "text": "{{row.label}}", "color": {"$param": "row.tint"}}}]},
    });
    let defaulted = bind(&template, &json!({}), &BindOptions::default()).expect("binds");
    let given = bind(
        &template,
        &json!({"rows": [{"label": "A"}]}),
        &BindOptions::default(),
    )
    .expect("binds");
    assert_eq!(defaulted["body"], given["body"]);
}

#[test]
fn a_list_default_binds_the_item_defaults_of_a_nested_list() {
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/rows", "version": 1, "kind": "video", "title": "Rows"},
        "params": [{"name": "rows", "type": "list", "default": [{"cells": [{}]}], "item": [
            {"name": "cells", "type": "list", "item": [
                {"name": "tint", "type": "color", "default": "#00ff00"},
            ]},
        ]}],
        "duration": 1,
        "body": {"type": "stack", "children": [{"$each": "rows", "as": "row", "node":
            {"type": "stack", "children": [{"$each": "row.cells", "as": "cell",
                "node": {"type": "color", "color": {"$param": "cell.tint"}}}]}}]},
    });
    let defaulted = bind(&template, &json!({}), &BindOptions::default()).expect("binds");
    assert_eq!(
        defaulted["body"]["children"][0]["children"][0]["color"],
        "#00ff00"
    );
}

#[test]
fn a_list_default_without_item_defaults_binds_as_written() {
    let template = json!({
        "compose_version": 1,
        "template": {"id": "acme/rows", "version": 1, "kind": "video", "title": "Rows"},
        "params": [{"name": "rows", "type": "list", "default": [{"label": "A"}, {"label": "B"}],
            "item": [{"name": "label", "type": "text"}]}],
        "duration": 1,
        "body": {"type": "stack", "children": [{"$each": "rows", "as": "row",
            "node": {"type": "text", "text": "{{row.label}}"}}]},
    });
    let defaulted = bind(&template, &json!({}), &BindOptions::default()).expect("binds");
    assert_eq!(defaulted["body"]["children"][0]["text"], "A");
    assert_eq!(defaulted["body"]["children"][1]["text"], "B");
}

#[test]
fn nested_lists_bind_in_time_linear_in_their_depth() {
    fn params(depth: usize) -> Value {
        if depth == 0 {
            json!([{"name": "a", "type": "text"}])
        } else {
            json!([{"name": "a", "type": "list", "item": params(depth - 1)}])
        }
    }
    let data = |depth: usize| (0..depth).fold(json!({"a": "x"}), |data, _| json!({"a": [data]}));
    let template = |depth: usize| {
        json!({"compose_version": 1, "template": {"id": "acme/deep", "version": 1, "kind": "node"},
               "params": params(depth), "node": {"type": "color"}})
    };
    alpha2_scaling_support::assert_linear_shared(
        "binding nested lists",
        2,
        |depth| (template(depth), data(depth)),
        |(template, data)| bind(template, data, &BindOptions::default()).expect("binds"),
    );
    alpha2_scaling_support::assert_linear_shared("linting nested lists", 2, template, |template| {
        let issues = lint(template, None, &[]);
        assert!(issues.iter().all(|issue| !issue.is_error()), "{issues:?}");
    });
}

#[test]
fn long_keys_count_against_the_binding_budget() {
    let template = |node: Value| {
        json!({"compose_version": 1, "template": {"id": "acme/keys", "version": 1, "kind": "node"},
            "params": [{"name": "rows", "type": "list",
                        "item": [{"name": "x", "type": "text", "required": false}]}],
            "node": {"type": "stack", "children": [{"$each": "rows", "as": "a", "node":
                {"$each": "rows", "as": "b", "node": node}}]}})
    };
    let bytes = |node: Value| {
        bind(
            &template(node),
            &json!({"rows": vec![json!({}); 220]}),
            &BindOptions::default(),
        )
        .map(|bound| bound.to_string().len())
        .map_err(|error| error.message)
    };
    let long = "k".repeat(1024);
    let refused = bytes(json!({"k": long})).expect_err("control: 48,400 strings of 1 KB");
    assert!(refused.contains("more than 100000 values"), "{refused}");
    let made = bytes(json!({long: 1}));
    assert!(made.is_err(), "48,400 keys of 1 KB bind to {made:?} bytes");
}

#[test]
fn copied_defaults_count_against_the_binding_budget() {
    let numbers = (0..1000).map(|n| json!({"n": n})).collect::<Vec<_>>();
    let template = json!({"compose_version": 1,
        "template": {"id": "acme/defaults", "version": 1, "kind": "node"},
        "params": [{"name": "rows", "type": "list", "item": [
            {"name": "numbers", "type": "list", "default": numbers,
             "item": [{"name": "n", "type": "number"}]}]}],
        "node": {"type": "color"}});
    let bound = |rows: usize| {
        bind(
            &template,
            &json!({"rows": vec![json!({}); rows]}),
            &BindOptions::default(),
        )
        .map_err(|error| error.message)
    };
    bound(10).expect("control: 10 items bind");
    let refused = bound(1000).expect_err("a million numbers");
    assert!(refused.contains("more than 100000 values"), "{refused}");
}

#[test]
fn defaults_a_default_multiplies_count_against_the_binding_budget() {
    let empty = |count: usize| vec![json!({}); count];
    let template = |outer: usize| {
        json!({"compose_version": 1,
        "template": {"id": "acme/defaults", "version": 1, "kind": "node"},
        "params": [{"name": "rows", "type": "list", "default": empty(outer), "item": [
            {"name": "cells", "type": "list", "default": empty(1000), "item": [
                {"name": "n", "type": "number", "default": 1}]}]}],
        "node": {"type": "color"}})
    };
    let bound = |outer: usize| {
        bind(&template(outer), &json!({}), &BindOptions::default()).map_err(|error| error.message)
    };
    bound(10).expect("control: 10 items bind");
    let refused = bound(1000).expect_err("a million numbers");
    assert!(refused.contains("more than 100000 values"), "{refused}");
}

#[test]
fn a_plain_spec_with_a_long_key_binds_in_linear_time() {
    let spec = |key: bool, size: usize| {
        let (long, zeros) = ("K".repeat(size), vec![0; size / 2]);
        if key {
            json!({long: zeros})
        } else {
            json!({"x": long, "y": zeros})
        }
    };
    for (what, key) in [
        ("control: a long value beside an array", false),
        ("a long key over an array", true),
    ] {
        alpha2_scaling_support::assert_linear(
            what,
            8_000,
            |size| spec(key, size),
            |spec| {
                bind(spec, &Value::Null, &BindOptions::default()).expect("binds");
            },
        );
    }
}

#[test]
fn linting_a_template_with_a_long_key_is_linear() {
    let template = |key: bool, size: usize| {
        let (long, texts) = ("K".repeat(size), vec![json!({"text": "Hello"}); size / 4]);
        let mut template = json!({
            "template": {"id": "test/long", "version": 1, "kind": "node"},
            "params": [],
            "node": {"type": "stack"},
        });
        if key {
            template["node"][long] = json!(texts);
        } else {
            template["node"]["x"] = json!(long);
            template["node"]["y"] = json!(texts);
        }
        template
    };
    for (what, key) in [
        ("control: literal texts beside a long value", false),
        ("literal texts below a long key", true),
    ] {
        alpha2_scaling_support::assert_linear(
            what,
            8_000,
            |size| template(key, size),
            |template| assert!(lint(template, None, &[]).len() > 1),
        );
    }
}

fn card() -> Value {
    json!({
        "template": {"id": "acme/card", "version": 1, "kind": "node"},
        "params": [{"name": "label", "type": "text"}],
        "node": {"type": "text", "text": "{{label}}"},
    })
}

fn wrap(params: &Value) -> Value {
    json!({
        "template": {"id": "acme/wrap", "version": 1, "kind": "node"},
        "params": params,
        "node": {"type": "stack", "children": [{"$param": "content"}]},
    })
}

fn bind_with_card(template: &Value, data: &Value) -> Result<Value, ComposeError> {
    let options = BindOptions {
        theme: None,
        templates: vec![card(), template.clone()],
    };
    bind(template, data, &options)
}

#[test]
fn template_nodes_inside_the_data_expand() {
    let node = json!({"type": "acme/card", "with": {"label": "hi"}});
    let expanded = json!({"type": "stack", "children": [{"type": "text", "text": "hi"}]});
    let content = json!([{"name": "content", "type": "node"}]);
    let given = bind_with_card(&wrap(&content), &json!({"content": node}));
    assert_eq!(given.expect("binds")["children"][0], expanded);

    let defaulted = json!([{"name": "content", "type": "node", "default": node}]);
    let bound = bind_with_card(&wrap(&defaulted), &json!({}));
    assert_eq!(bound.expect("binds")["children"][0], expanded);
    let spec = json!({"body": {"type": "acme/wrap"}});
    let options = BindOptions {
        theme: None,
        templates: vec![self::card(), wrap(&defaulted)],
    };
    let bound = bind(&spec, &Value::Null, &options).expect("binds");
    assert_eq!(bound["body"]["children"][0]["children"][0], expanded);

    let rows = json!({
        "template": {"id": "acme/rows", "version": 1, "kind": "node"},
        "params": [{"name": "rows", "type": "list", "item": [{"name": "content", "type": "node"}]}],
        "node": {"type": "stack", "children": [
            {"$each": "rows", "as": "row", "node": {"$param": "row.content"}}]},
    });
    let bound = bind_with_card(&rows, &json!({"rows": [{"content": node}]}));
    assert_eq!(bound.expect("binds")["children"][0], expanded);

    let twice = json!({"content": {"type": "acme/wrap", "with": {"content": node}}});
    let bound = bind_with_card(&wrap(&content), &twice).expect("binds");
    assert_eq!(bound["children"][0]["children"][0]["children"][0], expanded);
}

#[test]
fn a_default_cannot_name_its_own_template_and_data_has_no_directives() {
    let own = json!([{"name": "content", "type": "node", "default": {"type": "acme/wrap"}}]);
    let problem = bind_with_card(&wrap(&own), &json!({})).expect_err("a cycle");
    assert!(problem.message.contains("names itself"), "{problem}");

    let content = json!([{"name": "content", "type": "node"}]);
    let written = json!({"type": "stack", "children": [{"$param": "content"}]});
    let bound = bind_with_card(&wrap(&content), &json!({"content": written}));
    assert_eq!(bound.expect("binds")["children"][0], written);
}

#[test]
fn a_parameter_with_an_unknown_or_ill_typed_field_is_refused() {
    let refused = |param: Value| {
        let template = json!({
            "template": {"id": "acme/t", "version": 1, "kind": "node"},
            "params": [param],
            "node": {"type": "color"},
        });
        let problem = bind(&template, &json!({}), &BindOptions::default()).expect_err("refused");
        let found = lint(&template, None, &[]);
        assert_eq!(found[0].code, "template.params", "{found:?}");
        assert_eq!(found[0].path.to_string(), problem.path);
        problem.path
    };
    let text = |field: &str, value: Value| {
        let mut param = json!({"name": "x", "type": "text", "required": false});
        param[field] = value;
        refused(param)
    };
    assert_eq!(text("max_char", json!(3)), "template.params[0].max_char");
    assert_eq!(text("max", json!(3)), "template.params[0].max");
    assert_eq!(
        text("max_chars", json!("3")),
        "template.params[0].max_chars"
    );
    assert_eq!(text("min_chars", json!(-1)), "template.params[0].min_chars");
    assert_eq!(text("multiline", json!(1)), "template.params[0].multiline");
    assert_eq!(text("required", json!("no")), "template.params[0].required");
    assert_eq!(text("title", json!(1)), "template.params[0].title");
    for (param, field) in [
        (json!({"type": "number", "max": "5"}), "max"),
        (json!({"type": "number", "min": 2, "max": 1}), "min"),
        (
            json!({"type": "text", "min_chars": 2, "max_chars": 1}),
            "min_chars",
        ),
        (json!({"type": "media", "accept": ["pdf"]}), "accept"),
        (json!({"type": "media", "min_width": "wide"}), "min_width"),
        (
            json!({"type": "audio", "min_duration": 3, "max_duration": 1}),
            "min_duration",
        ),
        (
            json!({"type": "enum", "values": [{"value": "a", "name": "A"}]}),
            "values",
        ),
        (
            json!({"type": "list", "item": [], "min_items": 2, "max_items": 1}),
            "min_items",
        ),
        (json!({"type": "list", "item": [], "of": []}), "of"),
    ] {
        let mut param = param;
        param["name"] = json!("x");
        assert_eq!(refused(param), format!("template.params[0].{field}"));
    }
}

#[test]
fn a_directive_with_an_unknown_field_is_refused_in_a_branch_not_taken_too() {
    for (directive, path) in [
        (
            json!({"$if": "on", "than": {"type": "color"}}),
            "children[0].than",
        ),
        (json!({"$switch": "pick", "case": {}}), "children[0].case"),
        (json!({"$switch": "pick", "cases": []}), "children[0].cases"),
        (
            json!({"$each": "rows", "as": "row", "nodes": {}}),
            "children[0].nodes",
        ),
        (json!({"$each": "rows", "node": {}}), "children[0]"),
        (json!({"$param": "on", "else": 1}), "children[0]"),
    ] {
        for hidden in [false, true] {
            let mut node = json!({"type": "stack", "children": [directive]});
            let mut at = "template.node".to_owned();
            if hidden {
                node = json!({"$if": "on", "then": node, "else": {"type": "color"}});
                at += ".then";
            }
            let template = json!({
                "template": {"id": "acme/t", "version": 1, "kind": "node"},
                "params": [
                    {"name": "on", "type": "bool", "default": false},
                    {"name": "pick", "type": "enum", "values": ["a"], "default": "a"},
                    {"name": "rows", "type": "list", "item": [], "default": []},
                ],
                "node": node,
            });
            let problem =
                bind(&template, &json!({}), &BindOptions::default()).expect_err("refused");
            assert_eq!(problem.path, format!("{at}.{path}"));
            let found = lint(&template, None, &[]);
            let found = found.iter().find(|issue| issue.code == "template.bind");
            assert_eq!(found.expect("found").path.to_string(), problem.path);
        }
    }
}

#[test]
fn the_data_schema_refuses_line_breaks_and_empty_files_where_binding_does() {
    let template = json!({
        "template": {"id": "acme/t", "version": 1, "kind": "node"},
        "params": [
            {"name": "line", "type": "text"},
            {"name": "lines", "type": "text", "multiline": true},
            {"name": "photo", "type": "media"},
            {"name": "sound", "type": "audio"},
            {"name": "family", "type": "font"},
        ],
        "node": {"type": "color"},
    });
    let schema = data_schema(&template).expect("a schema");
    let properties = &schema["properties"];
    assert_eq!(properties["line"]["pattern"], r"^[^\n]*$");
    assert_eq!(properties["lines"].get("pattern"), None);
    for file in ["photo", "sound", "family"] {
        assert_eq!(properties[file]["minLength"], 1, "{file}");
    }
}

#[test]
fn lint_takes_a_template_node_whose_type_is_a_parameter() {
    let template = json!({
        "template": {"id": "acme/t", "version": 1, "kind": "node"},
        "params": [{"name": "kind", "type": "enum", "values": ["title", "logo"]}],
        "node": {"type": {"$param": "kind"}, "text": "{{kind}}"},
    });
    let found = lint(&template, None, &[]);
    assert!(
        found
            .iter()
            .all(|issue| issue.severity == Severity::Warning),
        "{found:?}"
    );
}
