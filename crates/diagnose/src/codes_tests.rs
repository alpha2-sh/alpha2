use std::collections::BTreeSet;

use super::*;
use crate::schema::Schema;
use crate::shape::{CheckOptions, check};
use crate::tree::Node;
use crate::{Path, read};

const SCHEMA: &str = r##"{
  "$defs": {
    "List": {"type": "array", "items": {"$ref": "#/$defs/List"}},
    "Anim": {
      "oneOf": [
        {"type": "object", "additionalProperties": false,
         "properties": {"mode": {"const": "constant", "type": "string"}, "value": {"type": "number"}},
         "required": ["mode", "value"]},
        {"type": "object", "additionalProperties": false,
         "properties": {"mode": {"const": "keys", "type": "string"}, "keys": {"type": "array"}},
         "required": ["mode", "keys"]}
      ]
    },
    "Either": {
      "anyOf": [
        {"type": "object", "additionalProperties": false, "properties": {"a": {"type": "number"}}, "required": ["a"]},
        {"type": "object", "additionalProperties": false, "properties": {"b": {"type": "number"}}, "required": ["b"]}
      ]
    }
  },
  "type": "object",
  "additionalProperties": false,
  "required": ["id"],
  "properties": {
    "id": {"type": "string", "minLength": 1, "maxLength": 4},
    "count": {"type": "integer", "format": "uint16", "maximum": 10},
    "blend": {"enum": ["normal", "multiply"]},
    "anim": {"$ref": "#/$defs/Anim"},
    "either": {"$ref": "#/$defs/Either"},
    "tags": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 2},
    "deep": {"$ref": "#/$defs/List"}
  }
}"##;

const SYNTAX_INPUTS: &[&str] = &[
    "```\n{\"a\": 1}\n```",
    "The document: {\"a\": 1}",
    "\u{feff}{\"a\": 1}",
    "{\"a\": 1 // px\n}",
    "{\"a\": 1,}",
    "{\"a\": 1 \"b\": 2}",
    "{'a': 1}",
    "{a: 1}",
    "[True]",
    "[NaN]",
    "[.5]",
    "[\"a\nb\"]",
    "[\"a\\qb\"]",
    "[\"a\\ud800b\"]",
    "[1, 2",
    "{\"a\": @}",
];

const SHAPE_INPUTS: &[&str] = &[
    r#"{"id": "a", "nmae": 1}"#,
    "{}",
    r#"{"id": "a", "id": "b"}"#,
    r#"{"id": 1}"#,
    r#"{"id": "a", "count": 1.5}"#,
    r#"{"id": "a", "count": 11}"#,
    r#"{"id": "a", "blend": "screen"}"#,
    r#"{"id": "a", "anim": {"mode": "linear"}}"#,
    r#"{"id": "a", "anim": {"value": 1}}"#,
    r#"{"id": "a", "either": {"c": 1}}"#,
    r#"{"id": "a", "tags": ["x", "y", "z"]}"#,
    r#"{"id": "a", "tags": []}"#,
    r#"{"id": ""}"#,
    r#"{"id": "abcde"}"#,
];

fn nested(depth: usize) -> Node {
    (0..depth).fold(Node::list(Vec::new()), |inner, _| Node::list(vec![inner]))
}

fn emitted() -> BTreeSet<String> {
    let root = Path::root("doc");
    let mut codes = BTreeSet::new();
    let mut texts: Vec<String> = SYNTAX_INPUTS
        .iter()
        .map(|text| (*text).to_owned())
        .collect();
    texts.push(format!(
        "{}{}",
        "[".repeat(read::MAX_DEPTH + 1),
        "]".repeat(read::MAX_DEPTH + 1)
    ));
    for text in &texts {
        codes.extend(
            read::json(text, &root)
                .diagnostics
                .into_iter()
                .map(|d| d.code),
        );
    }
    let schema_tree = read::json(SCHEMA, &Path::root("schema"))
        .tree
        .expect("schema");
    let schema = Schema::compile(&schema_tree, "test").expect("schema compiles");
    let mut trees: Vec<Node> = SHAPE_INPUTS
        .iter()
        .map(|text| read::json(text, &root).tree.expect("tree"))
        .collect();
    trees.push(Node::map([
        ("id", Node::text("a")),
        ("deep", nested(read::MAX_DEPTH + 1)),
    ]));
    for tree in &trees {
        codes.extend(
            check(&schema, tree, &root, &CheckOptions::default())
                .into_kept()
                .into_iter()
                .map(|finding| finding.diagnostic.code),
        );
    }
    codes
}

#[test]
fn every_listed_code_is_emitted_and_every_emitted_code_is_listed() {
    let listed: BTreeSet<String> = SYNTAX
        .iter()
        .chain(SHAPE)
        .map(|code| code.name.to_owned())
        .collect();
    assert_eq!(emitted(), listed);
}

#[test]
fn the_generic_tables_make_a_catalog() {
    let codes = catalog(&[SYNTAX, SHAPE]).expect("catalog");
    assert_eq!(codes.len(), SYNTAX.len() + SHAPE.len());
    assert!(codes.windows(2).all(|pair| pair[0].name < pair[1].name));
}

#[test]
fn a_catalog_refuses_what_a_code_file_cannot_hold() {
    static BAD_NAME: Code = Code {
        name: "Shape.x",
        severity: Severity::Error,
        level: 1,
        summary: "A.",
    };
    static NO_STOP: Code = Code {
        name: "a.b",
        severity: Severity::Error,
        level: 1,
        summary: "A",
    };
    static LEVEL: Code = Code {
        name: "a.c",
        severity: Severity::Error,
        level: 4,
        summary: "A.",
    };
    assert_eq!(
        catalog(&[SYNTAX, &[&SYNTAX_CUT]]),
        Err(CatalogError::Repeated("syntax.cut"))
    );
    assert_eq!(
        catalog(&[&[&BAD_NAME]]),
        Err(CatalogError::Malformed("Shape.x"))
    );
    assert_eq!(catalog(&[&[&NO_STOP]]), Err(CatalogError::Summary("a.b")));
    assert_eq!(catalog(&[&[&LEVEL]]), Err(CatalogError::Level("a.c")));
}
