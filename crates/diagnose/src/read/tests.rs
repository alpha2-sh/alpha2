use super::*;
use crate::fix;
use crate::write;

fn root() -> Path {
    Path::root("doc")
}

fn codes(read: &Read) -> Vec<&str> {
    read.diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect()
}

fn fixed_text(text: &str, read: &Read) -> String {
    let edits: Vec<_> = fix::certain(&read.diagnostics)
        .flat_map(|fix| &fix.edits)
        .collect();
    fix::apply_text(text, edits).expect("edits apply")
}

fn recovers(text: &str, expected: &[&str]) -> Node {
    let read = json(text, &root());
    assert_eq!(codes(&read), expected, "{text}");
    assert!(
        serde_json::from_str::<serde_json::Value>(text).is_err(),
        "serde_json accepts {text}"
    );
    let tree = read.tree.clone().expect("a tree");
    let fixed = fixed_text(text, &read);
    let again = json(&fixed, &root());
    assert!(
        again.diagnostics.is_empty(),
        "{fixed}: {:?}",
        again.diagnostics
    );
    assert!(
        serde_json::from_str::<serde_json::Value>(&fixed).is_ok(),
        "serde_json refuses the fixed {fixed}"
    );
    assert!(again.tree.unwrap().same_document(&tree), "{fixed}");
    tree
}

fn recovers_unfixed(text: &str, expected: &[&str]) -> Read {
    let read = json(text, &root());
    assert_eq!(codes(&read), expected, "{text}");
    assert!(serde_json::from_str::<serde_json::Value>(text).is_err());
    read
}

#[test]
fn valid_json_gives_no_diagnostic() {
    for text in [
        "{}",
        "[]",
        "0",
        "-0.5e-3",
        "\"a\\u00e9\\ud83d\\ude00\\n\"",
        "  {\"a\": [1, 2, {\"b\": null}], \"c\": true}  ",
        "{\"a\":1,\"a\":2}",
    ] {
        let read = json(text, &root());
        assert!(
            read.diagnostics.is_empty(),
            "{text}: {:?}",
            read.diagnostics
        );
        assert!(serde_json::from_str::<serde_json::Value>(text).is_ok());
    }
}

#[test]
fn spans_have_lines_and_character_columns() {
    let text = "{\n  \"\u{e9}\": [1,\n   true]\n}";
    let read = json(text, &root());
    let tree = read.tree.unwrap();
    let list = tree.get("\u{e9}").unwrap();
    let span = list.span.unwrap();
    assert_eq!((span.line, span.column), (2, 8));
    assert_eq!(&text[span.offset..span.end()], "[1,\n   true]");
    let item = &list.as_list().unwrap()[1];
    assert_eq!((item.span.unwrap().line, item.span.unwrap().column), (3, 4));
    let entry = tree.entry("\u{e9}").unwrap();
    assert_eq!(entry.key_span.unwrap().column, 3);
}

#[test]
fn byte_order_mark() {
    recovers("\u{feff}{\"a\": 1}", &["syntax.byte_order_mark"]);
}

#[test]
fn code_fence_and_prose() {
    let tree = recovers(
        "Here is the project:\n```json\n{\"a\": 1}\n```\nIt has one field.",
        &["syntax.code_fence"],
    );
    assert_eq!(tree.get("a").unwrap().as_number().unwrap().text(), "1");
    recovers("```\n[1, 2]\n```", &["syntax.code_fence"]);
    recovers("```json\n{\"a\": 1}", &["syntax.code_fence"]);
}

#[test]
fn surrounding_text() {
    recovers("The document: {\"a\": 1}", &["syntax.surrounding_text"]);
    recovers("{\"a\": 1} done.", &["syntax.surrounding_text"]);
    recovers("{\"a\": 1}}", &["syntax.surrounding_text"]);
}

#[test]
fn comments() {
    recovers(
        "{\n  // the width\n  \"a\": 1 /* px */\n}",
        &["syntax.comment", "syntax.comment"],
    );
}

#[test]
fn trailing_commas() {
    recovers(
        "{\"a\": [1, 2,], }",
        &["syntax.trailing_comma", "syntax.trailing_comma"],
    );
}

#[test]
fn missing_commas() {
    let tree = recovers(
        "{\"a\": 1\n \"b\": [1 2]}",
        &["syntax.missing_comma", "syntax.missing_comma"],
    );
    assert_eq!(tree.get("b").unwrap().as_list().unwrap().len(), 2);
}

#[test]
fn single_quotes_and_unquoted_keys() {
    let tree = recovers(
        "{'a': 'x \"y\"', b_2: 1}",
        &[
            "syntax.single_quotes",
            "syntax.single_quotes",
            "syntax.unquoted_key",
        ],
    );
    assert_eq!(tree.get("a").unwrap().as_str(), Some("x \"y\""));
    assert!(tree.get("b_2").is_some());
}

#[test]
fn foreign_literals() {
    let tree = recovers(
        "[True, False, None]",
        &[
            "syntax.foreign_literal",
            "syntax.foreign_literal",
            "syntax.foreign_literal",
        ],
    );
    assert_eq!(tree.as_list().unwrap()[2].kind_name(), "null");
    let read = recovers_unfixed("{\"a\": undefined}", &["syntax.foreign_literal"]);
    assert_eq!(read.diagnostics[0].fixes, []);
}

#[test]
fn not_finite_numbers() {
    let read = recovers_unfixed(
        "[NaN, -Infinity, Infinity]",
        &[
            "syntax.not_finite",
            "syntax.not_finite",
            "syntax.not_finite",
        ],
    );
    let tree = read.tree.unwrap();
    let (text, _) = write::json(&tree, &root());
    assert_eq!(text, "[null,null,null]");
}

#[test]
fn number_spellings() {
    let tree = recovers(
        "[+1, .5, 007, 1., -01.50e2]",
        &[
            "syntax.number_spelling",
            "syntax.number_spelling",
            "syntax.number_spelling",
            "syntax.number_spelling",
            "syntax.number_spelling",
        ],
    );
    let spelt: Vec<&str> = tree
        .as_list()
        .unwrap()
        .iter()
        .map(|node| node.as_number().unwrap().text())
        .collect();
    assert_eq!(spelt, ["1", "0.5", "7", "1.0", "-1.50e2"]);
}

#[test]
fn control_characters_and_escapes() {
    let tree = recovers(
        "{\"a\": \"line\nnext\tend\", \"b\": \"it\\'s\"}",
        &["syntax.control_character", "syntax.invalid_escape"],
    );
    assert_eq!(tree.get("a").unwrap().as_str(), Some("line\nnext\tend"));
    assert_eq!(tree.get("b").unwrap().as_str(), Some("it's"));
    let read = recovers_unfixed("\"a\\qb\"", &["syntax.invalid_escape"]);
    assert_eq!(read.diagnostics[0].fixes, []);
    let read = recovers_unfixed("\"a\\ud800b\"", &["syntax.lone_surrogate"]);
    assert_eq!(read.tree.unwrap().as_str(), Some("a\u{fffd}b"));
}

#[test]
fn cut_text_closes_what_is_open() {
    let text = "{\"a\": [1, 2], \"b\": {\"c\": \"hal";
    let read = recovers_unfixed(text, &["syntax.cut"]);
    let tree = read.tree.unwrap();
    assert_eq!(tree.get("a").unwrap().as_list().unwrap().len(), 2);
    assert_eq!(tree.get("b").unwrap().as_map().unwrap().len(), 0);
    assert_eq!(read.diagnostics[0].path.to_string(), "doc.b");
    assert!(read.diagnostics[0].message.contains("doc.b.c"));
    let open: Vec<String> = read.incomplete.iter().map(ToString::to_string).collect();
    assert_eq!(open, ["doc.b", "doc"]);
    let span = read.diagnostics[0].span.unwrap();
    assert_eq!(span.offset, text.len());

    let read = recovers_unfixed("{\"a\": 1, \"b\"", &["syntax.cut"]);
    assert_eq!(read.tree.unwrap().as_map().unwrap().len(), 1);
    let read = recovers_unfixed("[1, 2", &["syntax.cut"]);
    assert_eq!(read.tree.unwrap().as_list().unwrap().len(), 2);
    let read = recovers_unfixed("[1, tr", &["syntax.cut"]);
    assert_eq!(read.tree.unwrap().as_list().unwrap().len(), 1);
}

#[test]
fn unreadable_text_stops_with_one_diagnostic() {
    let read = recovers_unfixed("{\"a\": 1, \"b\": @}", &["syntax.unreadable"]);
    assert_eq!(read.tree.unwrap().as_map().unwrap().len(), 1);
    assert_eq!(read.diagnostics[0].path.to_string(), "doc");
    recovers_unfixed("{\"a\" 1}", &["syntax.unreadable"]);
    recovers_unfixed("{\"a\": 12px}", &["syntax.unreadable"]);
    recovers_unfixed("[1] [2]", &["syntax.surrounding_text"]);
    let read = recovers_unfixed("", &["syntax.unreadable"]);
    assert!(read.tree.is_none());
    let read = recovers_unfixed("no document here", &["syntax.unreadable"]);
    assert!(read.tree.is_none());
}

#[test]
fn nesting_past_the_limit_stops() {
    let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
    let read = json(&deep, &root());
    assert_eq!(codes(&read), ["syntax.too_deep"]);
    assert!(serde_json::from_str::<serde_json::Value>(&deep).is_err());
    let fits = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
    assert_eq!(json(&fits, &root()).diagnostics, []);
    assert!(serde_json::from_str::<serde_json::Value>(&fits).is_ok());
}

#[test]
fn two_recoveries_together() {
    recovers(
        "```json\n{\n  // note\n  'a': [1, 2,],\n  b: True,\n}\n```",
        &[
            "syntax.code_fence",
            "syntax.comment",
            "syntax.single_quotes",
            "syntax.trailing_comma",
            "syntax.unquoted_key",
            "syntax.foreign_literal",
            "syntax.trailing_comma",
        ],
    );
    let read = recovers_unfixed(
        "{'a': [1 2",
        &["syntax.single_quotes", "syntax.missing_comma", "syntax.cut"],
    );
    assert_eq!(
        read.tree
            .unwrap()
            .get("a")
            .unwrap()
            .as_list()
            .unwrap()
            .len(),
        2
    );
}

fn case_files() -> Vec<std::path::PathBuf> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases");
    let mut files: Vec<_> = std::fs::read_dir(directory)
        .expect("tests/cases")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    files
}

#[test]
fn every_case_file_reads_clean_and_round_trips() {
    let files = case_files();
    assert!(files.len() > 20);
    for path in files {
        let text = std::fs::read_to_string(&path).expect("case text");
        let read = json(&text, &root());
        assert!(
            read.diagnostics.is_empty(),
            "{}: {:?}",
            path.display(),
            read.diagnostics.first()
        );
        assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok());
        let tree = read.tree.expect("tree");
        let (written, _) = write::json(&tree, &root());
        let again = json(&written, &root()).tree.expect("tree again");
        assert!(again.same_document(&tree), "{}", path.display());
        let pretty = json(&write::json_pretty(&tree), &root())
            .tree
            .expect("pretty");
        assert!(pretty.same_document(&tree), "{}", path.display());
    }
}

#[test]
fn agrees_with_serde_json_on_invalid_text() {
    for text in [
        "{",
        "}",
        "[1,]",
        "{\"a\":1,}",
        "{a:1}",
        "{'a':1}",
        "[01]",
        "[.1]",
        "[1.]",
        "[+1]",
        "[1e]",
        "[NaN]",
        "\"\\x\"",
        "\"\\ud800\"",
        "\"a\nb\"",
        "[1 2]",
        "{\"a\":1 \"b\":2}",
        "// c\n{}",
        "{} x",
        "[true, True]",
        "\u{feff}{}",
        "\"abc",
        "[1, 2",
    ] {
        let read = json(text, &root());
        assert!(!read.diagnostics.is_empty(), "{text:?} gave no diagnostic");
        assert!(
            serde_json::from_str::<serde_json::Value>(text).is_err(),
            "serde_json accepts {text:?}"
        );
    }
}
