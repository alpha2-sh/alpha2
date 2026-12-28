//! How deep a spec and its templates may nest, on the stack a thread of a browser has.

use alpha2_compose::{bind_json, compile_json, diagnose_json, lint_json};
use serde_json::{Value, json};

const MAX_LEVELS: usize = 127;

const STACK_BYTES: usize = if cfg!(debug_assertions) {
    8 << 20
} else {
    1 << 20
};

fn on_a_small_stack(run: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(run)
        .expect("a thread")
        .join()
        .expect("the checks hold");
}

fn wrapped(count: usize, (open, close): (&str, &str), inner: &str) -> String {
    format!("{}{inner}{}", open.repeat(count), close.repeat(count))
}

fn levels(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(levels).max().unwrap_or(0),
        Value::Object(object) => 1 + object.values().map(levels).max().unwrap_or(0),
        _ => 0,
    }
}

fn node_template(id: &str, params: &str, node: &str) -> String {
    format!(
        r#"{{"template":{{"id":"{id}","version":1,"kind":"node"}},"params":{params},"node":{node}}}"#
    )
}

fn options(templates: &[String]) -> String {
    format!(r#"{{"templates":[{}]}}"#, templates.join(","))
}

fn has_errors(diagnostics: &Value) -> bool {
    diagnostics
        .as_array()
        .expect("diagnostics")
        .iter()
        .any(|diagnostic| diagnostic["severity"] == "error")
}

fn accepted_by_all(node: &str, templates: &[String], label: &str) -> bool {
    let options = options(templates);
    let spec = format!(r#"{{"duration":1,"body":{node}}}"#);
    let compiled = bind_json(&spec, "null", &options)
        .and_then(|bound| compile_json(&bound, "{}", &[]))
        .is_ok();
    let report = diagnose_json("spec", &spec, &options).expect("a report");
    let report: Value = serde_json::from_str(&report).expect("a report");
    assert_eq!(
        report["valid"],
        json!(compiled),
        "{label}: diagnose\n{report}"
    );
    let template = node_template("acme/whole", "[]", node);
    let report = diagnose_json("template", &template, &options).expect("a report");
    let report: Value = serde_json::from_str(&report).expect("a report");
    let issues = lint_json(&template, "", &options)
        .map(|issues| serde_json::from_str::<Value>(&issues).expect("diagnostics"));
    let linted = issues.is_ok_and(|issues| !has_errors(&issues));
    assert_eq!(report["valid"], json!(linted), "{label}: lint\n{report}");
    compiled
}

const RED: &str = r#"{"type":"color","color":{"$theme":"accent"}}"#;

#[test]
fn templates_nested_through_with_are_refused_past_the_depth_a_reader_takes() {
    on_a_small_stack(|| {
        let twenty_stacks = node_template(
            "acme/deep",
            r#"[{"name":"c","type":"node"}]"#,
            &wrapped(
                20,
                (r#"{"type":"stack","children":["#, "]}"),
                r#"{"$param":"c"}"#,
            ),
        );
        let uses = |count| wrapped(count, (r#"{"type":"acme/deep","with":{"c":"#, "}}"), RED);
        let accepted = (0..=40)
            .filter(|&count| {
                accepted_by_all(
                    &uses(count),
                    std::slice::from_ref(&twenty_stacks),
                    &format!("{count} uses"),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(accepted, [0, 1, 2]);
    });
}

struct Route {
    name: &'static str,
    params: &'static str,
    node: &'static str,
    used: &'static str,
    deepest: usize,
}

const ROUTES: [Route; 6] = [
    Route {
        name: "with",
        params: r#"[{"name":"c","type":"node"}]"#,
        node: r#"{"type":"stack","children":[[[{"$param":"c"}]]]}"#,
        used: r#"{"type":"acme/holder","with":{"c":{"type":"x","v":LISTS}}}"#,
        deepest: MAX_LEVELS,
    },
    Route {
        name: "a default",
        params: r#"[{"name":"c","type":"node","default":{"type":"x","v":LISTS}}]"#,
        node: r#"{"type":"stack","children":[[[{"$param":"c"}]]]}"#,
        used: r#"{"type":"acme/holder"}"#,
        deepest: MAX_LEVELS,
    },
    Route {
        name: "a default of a list item",
        params: r#"[{"name":"l","type":"list","default":[{}],"item":[{"name":"c","type":"node","default":{"type":"x","v":LISTS}}]}]"#,
        node: r#"{"type":"stack","children":[[[{"$each":"l","as":"i","node":{"$param":"i.c"}}]]]}"#,
        used: r#"{"type":"acme/holder"}"#,
        deepest: MAX_LEVELS - 1,
    },
    Route {
        name: "an item of $each",
        params: r#"[{"name":"l","type":"list","item":[{"name":"c","type":"node"}]}]"#,
        node: r#"{"type":"stack","children":[[[{"$each":"l","as":"i","node":{"$param":"i"}}]]]}"#,
        used: r#"{"type":"acme/holder","with":{"l":[{"c":{"type":"x","v":LISTS}}]}}"#,
        deepest: MAX_LEVELS - 1,
    },
    Route {
        name: "a body",
        params: "[]",
        node: r#"{"type":"x","v":LISTS}"#,
        used: r#"{"type":"acme/holder"}"#,
        deepest: MAX_LEVELS,
    },
    Route {
        name: "a placement field",
        params: "[]",
        node: "{}",
        used: r#"{"type":"acme/outer"}"#,
        deepest: MAX_LEVELS,
    },
];

#[test]
fn whatever_binds_can_be_read_back() {
    for route in &ROUTES {
        let name = route.name;
        let mut deepest = 0;
        let refused = (60..).find_map(|count| {
            let lists = wrapped(count, ("[", "]"), "1");
            let written = |part: &str| part.replace("LISTS", &lists);
            let templates = [
                node_template("acme/holder", &written(route.params), &written(route.node)),
                node_template(
                    "acme/outer",
                    "[]",
                    &written(r#"{"type":"acme/holder","enter":LISTS}"#),
                ),
            ];
            let spec = format!(
                r#"{{"body":{{"type":"stack","children":[[[{}]]]}}}}"#,
                written(route.used)
            );
            let bound = match bind_json(&spec, "null", &options(&templates)) {
                Ok(bound) => bound,
                Err(refused) => return Some(refused),
            };
            deepest = levels(&serde_json::from_str(&bound).expect(name));
            None
        });
        let refused = refused.expect("a depth that is refused");
        assert!(
            refused.message.contains("deeper than 127 levels"),
            "{name}: {refused}"
        );
        assert_eq!(deepest, route.deepest, "{name}");
    }
}

#[test]
fn directives_in_nested_templates_count_as_levels() {
    on_a_small_stack(|| {
        let directives = [
            (r#"{"$if":"on","then":"#, "}"),
            (r#"{"$switch":"which","cases":{"a":"#, "}}"),
            (r#"{"$switch":"none","cases":{},"default":"#, "}"),
        ];
        let params = r#"[{"name":"on","type":"bool","default":true},{"name":"which","type":"enum","values":["a"],"default":"a"},{"name":"none","type":"enum","values":["a"],"default":"a"}]"#;
        for directive in directives {
            let templates = (0..15)
                .map(|index| {
                    let next = if index == 14 {
                        RED.to_owned()
                    } else {
                        format!(r#"{{"type":"acme/t{}"}}"#, index + 1)
                    };
                    node_template(
                        &format!("acme/t{index}"),
                        params,
                        &wrapped(50, directive, &next),
                    )
                })
                .collect::<Vec<_>>();
            let node = r#"{"type":"acme/t0"}"#;
            assert!(!accepted_by_all(node, &templates, directive.0));
            let one = node_template("acme/t0", params, &wrapped(50, directive, RED));
            assert!(accepted_by_all(node, &[one], directive.0));
        }
    });
}

#[test]
fn a_default_that_is_a_template_node_is_expanded_by_every_judge() {
    let holder = |node: &str| {
        node_template(
            "acme/holder",
            &format!(r#"[{{"name":"c","type":"node","default":{node}}}]"#),
            r#"{"type":"stack","children":[{"$param":"c"}]}"#,
        )
    };
    let used = r#"{"type":"acme/holder"}"#;
    let title = holder(r#"{"type":"title","text":"Hi"}"#);
    assert!(accepted_by_all(used, &[title], "a title"));
    let no_text = holder(r#"{"type":"title"}"#);
    assert!(!accepted_by_all(used, &[no_text], "a title without text"));
}

const CONTAINERS: [(&str, &str); 9] = [
    (r#"{"type":"sequence","children":["#, "]}"),
    (r#"{"type":"stack","children":["#, "]}"),
    (r#"{"type":"grid","columns":1,"children":["#, "]}"),
    (r#"{"type":"group","children":["#, "]}"),
    (
        r#"{"type":"mask","shapes":[{"shape":"rect"}],"content":"#,
        "}",
    ),
    (
        r#"{"type":"matte","by":{"type":"text","text":"x"},"content":"#,
        "}",
    ),
    (
        r#"{"type":"matte","content":{"type":"text","text":"x"},"by":"#,
        "}",
    ),
    (r#"{"type":"box","children":["#, "]}"),
    (
        r#"{"type":"group","children":[{"type":"text","text":"x"}],"effects":[{"effect":"displacement-map","map":"#,
        "}]}",
    ),
];

#[test]
fn every_container_compiles_or_is_refused_at_any_depth_a_reader_takes() {
    on_a_small_stack(|| {
        for container in CONTAINERS {
            let deepest_text = (MAX_LEVELS - 5) / container.0.matches(['{', '[']).count().min(2);
            for count in (0..=deepest_text).step_by(13).chain([64, 65, deepest_text]) {
                let node = wrapped(count, container, RED);
                accepted_by_all(&node, &[], &format!("{count} times {}", container.0));
            }
        }
    });
}

#[test]
fn nodes_nest_at_most_64_deep() {
    on_a_small_stack(|| {
        let mask = CONTAINERS[4];
        let compile = |count| {
            let node = wrapped(count, mask, r##"{"type":"color","color":"#ff0000"}"##);
            compile_json(&format!(r#"{{"duration":1,"body":{node}}}"#), "{}", &[])
        };
        assert!(compile(64).is_ok());
        let refused = compile(65).expect_err("a node in 65 others");
        assert_eq!(refused.message, "nodes nest at most 64 deep");
        assert_eq!(refused.path, format!("spec.body{}", ".content".repeat(65)));
    });
}
