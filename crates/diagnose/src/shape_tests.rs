use super::*;
use crate::read;

const SCHEMA: &str = r##"{
  "$defs": {
    "Size": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "width": {"type": "integer", "format": "uint16", "minimum": 1},
        "height": {"type": "integer", "format": "uint16"}
      },
      "required": ["width", "height"]
    },
    "Anim": {
      "oneOf": [
        {"type": "object", "additionalProperties": false,
         "properties": {"mode": {"const": "constant", "type": "string"}, "value": {"type": "number", "format": "float"}},
         "required": ["mode", "value"]},
        {"type": "object", "additionalProperties": false,
         "properties": {"mode": {"const": "keyframes", "type": "string"}, "keys": {"type": "array", "items": {"type": "number"}, "minItems": 1}},
         "required": ["mode", "keys"]}
      ]
    },
    "Paint": {
      "oneOf": [
        {"type": "string"},
        {"type": "object", "additionalProperties": false, "properties": {"r": {"type": "number"}}, "required": ["r"]},
        {"type": "object", "additionalProperties": false,
         "properties": {"type": {"const": "linear", "type": "string"}, "stops": {"type": "array", "maxItems": 2}},
         "required": ["type"]},
        {"type": "object", "additionalProperties": false,
         "properties": {"type": {"const": "radial", "type": "string"}},
         "required": ["type"]}
      ]
    },
    "Either": {
      "anyOf": [
        {"type": "object", "additionalProperties": false, "properties": {"a": {"type": "number"}, "b": {"type": "number"}}, "required": ["a", "b"]},
        {"type": "object", "additionalProperties": false, "properties": {"c": {"type": "number"}, "d": {"type": "number"}}, "required": ["c", "d"]}
      ]
    }
  },
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "name": {"type": "string", "minLength": 1, "maxLength": 4},
    "size": {"$ref": "#/$defs/Size"},
    "opacity": {"anyOf": [{"$ref": "#/$defs/Anim"}, {"type": "null"}]},
    "blend": {"enum": ["normal", "multiply"]},
    "version": {"const": 1},
    "paint": {"$ref": "#/$defs/Paint"},
    "fill": {"anyOf": [{"$ref": "#/$defs/Paint"}, {"$ref": "#/$defs/Anim"}]},
    "either": {"$ref": "#/$defs/Either"},
    "pair": {"type": "array", "prefixItems": [{"type": "number"}, {"type": "string"}], "items": false},
    "tags": {"type": "array", "items": {"type": "string"}, "maxItems": 2},
    "level": {"type": "number", "format": "float", "minimum": 0, "maximum": 1},
    "inputs": {"type": "object", "additionalProperties": {"type": "string"}, "maxProperties": 1}
  }
}"##;

fn schema() -> Schema {
    let read = read::json(SCHEMA, &Path::root("schema"));
    assert_eq!(read.diagnostics, []);
    Schema::compile(&read.tree.unwrap(), "test").unwrap()
}

fn problems(text: &str) -> Vec<(String, String)> {
    let root = Path::root("doc");
    let read = read::json(text, &root);
    let tree = read.tree.unwrap();
    let options = CheckOptions {
        incomplete: read.incomplete.as_ref(),
        ..CheckOptions::default()
    };
    check(&schema(), &tree, &root, &options)
        .into_kept()
        .into_iter()
        .map(|finding| (finding.diagnostic.code, finding.diagnostic.path.to_string()))
        .collect()
}

fn one(text: &str, code: &str, path: &str) {
    assert_eq!(
        problems(text),
        [(code.to_owned(), path.to_owned())],
        "{text}"
    );
}

#[test]
fn a_valid_document_has_no_problem() {
    let text = r#"{"name": "ab", "size": {"width": 2, "height": 0},
        "opacity": {"mode": "keyframes", "keys": [1, 2.5]}, "blend": "multiply", "version": 1,
        "paint": {"type": "linear", "stops": []}, "either": {"c": 1, "d": 2}, "pair": [1, "x"],
        "tags": ["a"], "level": 1.00000001, "inputs": {"x": "y"}}"#;
    assert_eq!(problems(text), []);
    assert_eq!(problems(r#"{"opacity": null, "paint": "red"}"#), []);
    assert_eq!(problems(r#"{"paint": {"r": 1}}"#), []);
}

#[test]
fn fields() {
    one(r#"{"nmae": "a"}"#, "shape.unknown_field", "doc.nmae");
    one(
        r#"{"size": {"width": 1}}"#,
        "shape.missing_field",
        "doc.size",
    );
    one(
        r#"{"name": "a", "name": "b"}"#,
        "shape.repeated_field",
        "doc.name",
    );
}

#[test]
fn a_repeated_field_is_walked_where_its_path_leads() {
    let text = r#"{"size": {"widht": 1}, "size": {"width": 1, "heigth": 2}}"#;
    let found = problems(text);
    let tree = read::json(text, &Path::root("doc")).tree.unwrap();
    for (_, path) in &found {
        assert!(tree.at(&Path::parse(path).unwrap()).is_some(), "{path}");
    }
    assert!(found.contains(&("shape.repeated_field".to_owned(), "doc.size".to_owned())));
    assert!(found.contains(&(
        "shape.unknown_field".to_owned(),
        "doc.size.heigth".to_owned()
    )));
}

#[test]
fn an_unknown_field_is_placed_at_its_key() {
    let root = Path::root("doc");
    let text = "{\n  \"nmae\": 1}";
    let tree = read::json(text, &root).tree.unwrap();
    let found = check(&schema(), &tree, &root, &CheckOptions::default()).into_kept();
    let span = found[0].diagnostic.span.unwrap();
    assert_eq!((span.line, span.column, span.length), (2, 3, 6));
    assert_eq!(
        found[0].diagnostic.message,
        "This object has no field \"nmae\"."
    );
    let found = check(
        &schema(),
        &read::json(r#"{"size": {"w": 1, "width": 1, "height": 1}}"#, &root)
            .tree
            .unwrap(),
        &root,
        &CheckOptions::default(),
    )
    .into_kept();
    assert_eq!(found[0].diagnostic.message, "Size has no field \"w\".");
    let reference = found[0].diagnostic.reference.as_ref().unwrap();
    assert_eq!(
        (reference.topic.as_str(), reference.definition.as_str()),
        ("test", "Size")
    );
}

#[test]
fn types_and_numbers() {
    one(r#"{"name": 3}"#, "shape.wrong_type", "doc.name");
    one(
        r#"{"size": {"width": 1920.0, "height": 1}}"#,
        "shape.not_integer",
        "doc.size.width",
    );
    one(
        r#"{"size": {"width": 1.5, "height": 1}}"#,
        "shape.not_integer",
        "doc.size.width",
    );
    one(
        r#"{"size": {"width": 0, "height": 1}}"#,
        "shape.out_of_range",
        "doc.size.width",
    );
    one(
        r#"{"size": {"width": 70000, "height": 1}}"#,
        "shape.out_of_range",
        "doc.size.width",
    );
    one(
        r#"{"size": {"width": 1, "height": -1}}"#,
        "shape.out_of_range",
        "doc.size.height",
    );
    one(r#"{"level": 1.5}"#, "shape.out_of_range", "doc.level");
    one(r#"{"level": -0.1}"#, "shape.out_of_range", "doc.level");
}

#[test]
fn a_whole_fraction_says_its_integer() {
    let root = Path::root("doc");
    let tree = read::json(r#"{"size": {"width": 1920.0, "height": 1}}"#, &root)
        .tree
        .unwrap();
    let found = check(&schema(), &tree, &root, &CheckOptions::default()).into_kept();
    assert_eq!(
        found[0].diagnostic.datum("whole"),
        Some(&Node::text("1920"))
    );
}

#[test]
fn constants_and_choices() {
    one(r#"{"blend": "screen"}"#, "shape.not_one_of", "doc.blend");
    one(r#"{"version": 2}"#, "shape.not_one_of", "doc.version");
}

#[test]
fn tagged_unions_pick_their_form_by_the_tag() {
    one(
        r#"{"opacity": {"mode": "constant", "value": "x"}}"#,
        "shape.wrong_type",
        "doc.opacity.value",
    );
    one(
        r#"{"opacity": {"mode": "constnat", "value": 1}}"#,
        "shape.unknown_tag",
        "doc.opacity.mode",
    );
    one(
        r#"{"opacity": {"value": 1}}"#,
        "shape.missing_tag",
        "doc.opacity",
    );
    one(r#"{"opacity": 0.5}"#, "shape.wrong_type", "doc.opacity");
    one(
        r#"{"opacity": {"mode": "keyframes", "keys": []}}"#,
        "shape.too_few",
        "doc.opacity.keys",
    );
}

#[test]
fn a_partly_tagged_union_uses_the_tag_where_it_is_given() {
    one(
        r#"{"paint": {"type": "linear", "stops": [1, 2, 3]}}"#,
        "shape.too_many",
        "doc.paint.stops",
    );
    one(
        r#"{"paint": {"type": "conic"}}"#,
        "shape.unknown_tag",
        "doc.paint.type",
    );
    one(
        r#"{"paint": {"r": "x"}}"#,
        "shape.wrong_type",
        "doc.paint.r",
    );
    one(r#"{"paint": 3}"#, "shape.wrong_type", "doc.paint");
}

#[test]
fn an_untagged_union_follows_the_tag_that_is_written() {
    let unknown = |path: &str| ("shape.unknown_field".to_owned(), path.to_owned());
    assert_eq!(
        problems(r#"{"fill": {"type": "linear", "stop": 1, "ends": 2}}"#),
        [unknown("doc.fill.stop"), unknown("doc.fill.ends")]
    );
    assert_eq!(
        problems(r#"{"fill": {"mode": "constant", "valeu": 1}}"#)[0],
        unknown("doc.fill.valeu")
    );
}

#[test]
fn an_untagged_union_reports_its_closest_form_or_none() {
    one(
        r#"{"either": {"a": 1, "b": "x"}}"#,
        "shape.wrong_type",
        "doc.either.b",
    );
    one(
        r#"{"either": {"a": 1, "d": 2}}"#,
        "shape.no_form",
        "doc.either",
    );
}

#[test]
fn lists_and_maps() {
    one(r#"{"tags": ["a", "b", "c"]}"#, "shape.too_many", "doc.tags");
    one(r#"{"tags": ["a", 2]}"#, "shape.wrong_type", "doc.tags[1]");
    one(r#"{"pair": [1, "x", 3]}"#, "shape.too_many", "doc.pair[2]");
    one(r#"{"pair": ["x"]}"#, "shape.wrong_type", "doc.pair[0]");
    one(
        r#"{"inputs": {"a": "x", "b": "y"}}"#,
        "shape.too_many",
        "doc.inputs",
    );
    one(
        r#"{"inputs": {"a": 1}}"#,
        "shape.wrong_type",
        "doc.inputs.a",
    );
}

#[test]
fn strings() {
    one(r#"{"name": ""}"#, "shape.too_short", "doc.name");
    one(r#"{"name": "abcde"}"#, "shape.too_long", "doc.name");
    assert_eq!(problems("{\"name\": \"\\u00e9\\u00e9\\u00e9\\u00e9\"}"), []);
}

#[test]
fn every_problem_is_reported_in_one_walk() {
    let found = problems(r#"{"nmae": 1, "blend": 2, "size": {"height": 1.5}, "tags": [1, 2]}"#);
    let codes: Vec<&str> = found.iter().map(|(code, _)| code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "shape.unknown_field",
            "shape.not_one_of",
            "shape.not_integer",
            "shape.missing_field",
            "shape.wrong_type",
            "shape.wrong_type"
        ]
    );
}

#[test]
fn what_a_cut_object_lacks_is_not_reported() {
    assert_eq!(problems(r#"{"size": {"width": 1"#), []);
    assert_eq!(problems(r#"{"opacity": {"#), []);
}

#[test]
fn nested_untagged_unions_stay_linear() {
    let mut definitions = Vec::new();
    for form in ["a", "b", "c"] {
        definitions.push(format!(
            r##"{{"type": "object", "additionalProperties": false, "properties": {{"{form}": {{"$ref": "#/$defs/U"}}, "x{form}": {{"type": "number"}}}}, "required": ["x{form}"]}}"##
        ));
    }
    let schema_text = format!(
        r##"{{"$defs": {{"U": {{"anyOf": [{}, {{"type": "null"}}]}}}}, "$ref": "#/$defs/U"}}"##,
        definitions.join(", ")
    );
    let schema = Schema::compile(
        &read::json(&schema_text, &Path::root("schema"))
            .tree
            .unwrap(),
        "test",
    )
    .unwrap();
    let depth = 100;
    let mut document = String::new();
    for _ in 0..depth {
        document.push_str("{\"a\": ");
    }
    document.push_str("{\"q\": 1}");
    for _ in 0..depth {
        document.push('}');
    }
    let root = Path::root("doc");
    let tree = read::json(&document, &root).tree.unwrap();
    let started = std::time::Instant::now();
    let found = check(&schema, &tree, &root, &CheckOptions::default()).into_kept();
    assert!(!found.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn a_closed_form_keeps_its_findings_beside_an_open_form_with_a_pattern() {
    let schema = r#"{"oneOf": [
        {"type": "object", "additionalProperties": false,
         "properties": {"effect": {"const": "blur", "type": "string"}, "r": {"type": "number"}},
         "required": ["effect"]},
        {"type": "object", "additionalProperties": true,
         "properties": {"effect": {"type": "string", "pattern": "^[^.]+\\..+$"}},
         "required": ["effect"]}
    ]}"#;
    let read = read::json(schema, &Path::root("schema"));
    let schema = Schema::compile(&read.tree.unwrap(), "test").unwrap();
    let root = Path::root("doc");
    let found = |text: &str| {
        let read = read::json(text, &root);
        check(
            &schema,
            &read.tree.unwrap(),
            &root,
            &CheckOptions::default(),
        )
        .into_kept()
        .into_iter()
        .map(|finding| (finding.diagnostic.code, finding.diagnostic.path.to_string()))
        .collect::<Vec<_>>()
    };
    assert_eq!(
        found(r#"{"effect": "blur", "r": "x"}"#),
        [("shape.wrong_type".to_owned(), "doc.r".to_owned())]
    );
    assert_eq!(
        found(r#"{"effect": "blur", "rr": 1}"#),
        [("shape.unknown_field".to_owned(), "doc.rr".to_owned())]
    );
    assert_eq!(found(r#"{"effect": "blur", "r": 1}"#), []);
    assert_eq!(found(r#"{"effect": "x.y", "anything": 1}"#), []);
}

#[test]
fn a_repeated_map_key_reports_a_path_that_leads_to_the_reported_value() {
    let text = r#"{"inputs": {"a": 1, "a": "x"}}"#;
    let tree = read::json(text, &Path::root("doc")).tree.unwrap();
    for (code, path) in problems(text) {
        let node = tree.at(&Path::parse(&path).unwrap());
        assert!(
            code != "shape.wrong_type" || node.is_some_and(|node| node.as_str().is_none()),
            "{code} at {path} leads to {node:?}, which is a string"
        );
    }
}

fn map_of(value: &str) -> Schema {
    let schema = format!(r#"{{"type": "object", "additionalProperties": {value}}}"#);
    let read = read::json(&schema, &Path::root("schema"));
    Schema::compile(&read.tree.unwrap(), "test").unwrap()
}

#[test]
fn a_repeated_map_key_reports_a_path_that_names_a_value() {
    let schema = map_of(
        r#"{"type": "object", "additionalProperties": false, "properties": {"n": {"type": "integer"}}}"#,
    );
    let root = Path::root("doc");
    let tree = read::json(r#"{"a": {"n": 1.5}, "a": {}}"#, &root)
        .tree
        .unwrap();
    for finding in check(&schema, &tree, &root, &CheckOptions::default()).into_kept() {
        let path = &finding.diagnostic.path;
        assert!(
            tree.at(path).is_some(),
            "{} at {path} names no value",
            finding.diagnostic.code
        );
    }
}
