use super::*;

fn tree(text: &str) -> Node {
    read::json(text, &Path::root("spec")).tree.expect("tree")
}

#[test]
fn a_refusal_is_placed_at_the_deepest_node_the_spec_holds() {
    let tree = tree(r#"{"body": {"children": [{"type": "text"}]}}"#);
    let root = Path::root("spec");
    let (path, cut) = located(&tree, "spec.body.children[0].type", &root);
    assert_eq!(
        (path.to_string(), cut),
        ("spec.body.children[0].type".to_owned(), None)
    );
    let (path, cut) = located(&tree, "spec.body.children[0].text.size", &root);
    assert_eq!(path.to_string(), "spec.body.children[0]");
    assert_eq!(cut.as_deref(), Some("spec.body.children[0].text.size"));
    let (path, cut) = located(&tree, "facts.media", &root);
    assert_eq!(
        (path.to_string(), cut.as_deref()),
        ("spec".to_owned(), Some("facts.media"))
    );
}

#[test]
fn every_code_is_listed_once() {
    let mut names: Vec<&str> = CODES.iter().map(|code| code.name).collect();
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), count);
    assert!(CODES.iter().all(|code| code.summary.ends_with('.')));
}

#[test]
fn a_compile_warning_keeps_its_written_form() {
    let warning = crate::Warning {
        code: &LINT_STARTS_AFTER_END,
        path: "spec.overlays[0]".to_owned(),
        message: "it starts after the video ends, so it is not shown".to_owned(),
    };
    assert_eq!(
        serde_json::to_value(&warning).expect("serializes"),
        Value::String(
            "spec.overlays[0]: it starts after the video ends, so it is not shown".into()
        )
    );
}
