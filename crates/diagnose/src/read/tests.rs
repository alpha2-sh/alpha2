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
    assert_eq!(
        read.incomplete.as_ref().map(ToString::to_string).as_deref(),
        Some("doc.b")
    );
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

#[test]
fn recoveries_past_the_collector_capacity_are_not_kept() {
    let text = format!("[{}]", "1 ".repeat(200_000));
    let read = json(&text, &root());
    assert!(
        read.diagnostics.len() <= crate::Collector::DEFAULT_CAPACITY,
        "{} diagnostics kept",
        read.diagnostics.len()
    );
}

#[test]
fn recoveries_under_long_keys_do_not_copy_the_keys_each_time() {
    let key = "k".repeat(100_000);
    let mut text = "[1 1 1 1 1]".to_owned();
    for _ in 0..10 {
        text = format!("{{\"{key}\": {text}}}");
    }
    let read = json(&text, &root());
    let copied: usize = read
        .diagnostics
        .iter()
        .flat_map(|diagnostic| diagnostic.path.segments())
        .map(|segment| match segment {
            crate::Segment::Key(key) => key.len(),
            crate::Segment::Index(_) => 0,
        })
        .sum();
    assert!(
        copied <= text.len(),
        "{copied} key bytes copied for a {} byte text",
        text.len()
    );
}

fn read_seconds(entries: usize) -> f64 {
    let items: Vec<String> = (0..entries)
        .map(|index| format!("\"k{index:07}\":[1 1]"))
        .collect();
    let text = format!("{{\"m\":{{{}}}}}", items.join(","));
    (0..3)
        .map(|_| {
            let started = std::time::Instant::now();
            let read = json(&text, &root());
            assert_eq!(
                read.diagnostics.len(),
                entries.min(crate::Collector::DEFAULT_CAPACITY)
            );
            started.elapsed().as_secs_f64()
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn reading_recoveries_in_a_wide_object_scales_linearly() {
    let small = read_seconds(20_000);
    let large = read_seconds(40_000);
    assert!(
        large < 3.0 * small,
        "20000 entries {small:.3} s, 40000 entries {large:.3} s"
    );
}

fn fix_edits(read: &Read, code: &str) -> usize {
    read.diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == code)
        .flat_map(|diagnostic| &diagnostic.fixes)
        .map(|fix| fix.edits.len())
        .sum()
}

#[test]
fn escaping_a_long_string_keeps_a_bounded_number_of_edits() {
    let edit_bytes = std::mem::size_of::<crate::Edit>();
    let mut kept = Vec::new();
    for (text, code) in [
        (
            format!("{{\"a\":\"{}\"}}", "\t".repeat(100_000)),
            "syntax.control_character",
        ),
        (
            format!("{{\"a\":\"{}\"}}", "\\'".repeat(50_000)),
            "syntax.invalid_escape",
        ),
    ] {
        let read = json(&text, &root());
        let fixed = fixed_text(&text, &read);
        assert!(serde_json::from_str::<serde_json::Value>(&fixed).is_ok());
        let edits = fix_edits(&read, code);
        if edits > 16 {
            kept.push(format!(
                "{code}: {edits} edits of {edit_bytes} bytes each for a {} byte text",
                text.len()
            ));
        }
    }
    assert!(kept.is_empty(), "{kept:#?}");
}

#[test]
fn a_cut_under_long_keys_does_not_copy_the_keys_per_open_container() {
    let key = "k".repeat(10_000);
    let text = format!("{{\"{key}\":").repeat(20);
    let read = json(&text, &root());
    assert!(read.incomplete.is_some());
    let copied: usize = read
        .incomplete
        .iter()
        .flat_map(Path::segments)
        .map(|segment| match segment {
            crate::Segment::Key(key) => key.len(),
            crate::Segment::Index(_) => 0,
        })
        .sum();
    assert!(
        copied <= text.len(),
        "{copied} key bytes kept in incomplete for a {} byte text",
        text.len()
    );
}

fn wide_object_seconds(entries: usize, recovered: usize) -> f64 {
    let items: Vec<String> = (0..entries)
        .map(|index| {
            let list = if index < recovered { "[1 1]" } else { "[1,1]" };
            format!("\"k{index:07}\":{list}")
        })
        .collect();
    let text = format!("{{\"m\":{{{}}}}}", items.join(","));
    (0..3)
        .map(|_| {
            let started = std::time::Instant::now();
            let read = json(&text, &root());
            assert_eq!(read.diagnostics.len(), recovered);
            started.elapsed().as_secs_f64()
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn recoveries_at_the_front_of_a_wide_object_are_placed_without_a_scan_each() {
    let clean = wide_object_seconds(200_000, 0);
    let recovered = wide_object_seconds(200_000, crate::Collector::DEFAULT_CAPACITY);
    assert!(
        recovered < 3.0 * clean,
        "no recoveries {clean:.3} s, 1000 recoveries {recovered:.3} s"
    );
}

#[test]
fn recoveries_up_to_the_collector_capacity_are_all_kept() {
    let capacity = crate::Collector::DEFAULT_CAPACITY;
    for (recoveries, dropped) in [(capacity - 1, 0), (capacity, 0), (capacity + 1, 1)] {
        let text = format!("[{}1]", "1 ".repeat(recoveries));
        let read = json(&text, &root());
        assert_eq!(
            (read.diagnostics.len(), read.dropped),
            (recoveries - dropped, dropped)
        );
        assert!(read.recovered());
    }
}

#[test]
fn a_string_rewrite_is_certain_only_when_every_character_is_known() {
    for text in ["\"a\tb\\xc\"", "\"a\tb\\ud800c\"", "\"a\\'b\\qc\""] {
        let read = json(text, &root());
        assert!(
            fix::certain(&read.diagnostics).next().is_none(),
            "{text}: {:?}",
            read.diagnostics
        );
    }
    let text = "{\"a\":\"x\ty\\'z\"}";
    let read = json(text, &root());
    assert_eq!(
        codes(&read),
        ["syntax.control_character", "syntax.invalid_escape"]
    );
    assert_eq!(fix_edits(&read, "syntax.control_character"), 1);
    assert_eq!(fix_edits(&read, "syntax.invalid_escape"), 0);
    let fixed = fixed_text(text, &read);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&fixed).expect("fixed"),
        serde_json::json!({"a": "x\ty'z"})
    );
    let text = "{'a':'x\ty'}";
    let read = json(text, &root());
    assert_eq!(fix_edits(&read, "syntax.control_character"), 0);
    let fixed = fixed_text(text, &read);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&fixed).expect("fixed"),
        serde_json::json!({"a": "x\ty"})
    );
}

#[test]
fn many_lone_surrogates_give_one_diagnostic_and_no_edit() {
    let text = format!("\"{}\"", "\\ud800".repeat(100_000));
    let read = json(&text, &root());
    assert_eq!(codes(&read), ["syntax.lone_surrogate"]);
    assert_eq!(fix_edits(&read, "syntax.lone_surrogate"), 0);
    assert_eq!(
        read.tree
            .expect("tree")
            .as_str()
            .map(|text| text.chars().count()),
        Some(100_000)
    );
}
