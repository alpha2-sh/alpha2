use super::*;
use crate::diagnostic::Applicability;
use crate::fix;
use crate::read;
use crate::report::Options;
use crate::run::{self, Judged, Pack};
use crate::shape::{CheckOptions, check};

const SCHEMA: &str = r##"{
  "$defs": {
    "Clip": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "id": {"type": "string"},
        "source_id": {"type": "string"},
        "start": {"type": "integer", "format": "int64"},
        "visual": {"$ref": "#/$defs/Visual"}
      },
      "required": ["id", "source_id"]
    },
    "Visual": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "opacity": {"anyOf": [{"$ref": "#/$defs/Anim"}, {"type": "null"}]},
        "scale": {"type": "number", "minimum": 0, "maximum": 1},
        "blend": {"enum": ["normal", "multiply", "screen"]}
      }
    },
    "Anim": {
      "oneOf": [
        {"type": "object", "additionalProperties": false,
         "properties": {"mode": {"const": "constant", "type": "string"}, "value": {"type": "number"}},
         "required": ["mode", "value"]},
        {"type": "object", "additionalProperties": false,
         "properties": {"mode": {"const": "keyframes", "type": "string"}, "keys": {"type": "array"}},
         "required": ["mode", "keys"]},
        {"type": "object", "additionalProperties": false,
         "properties": {"mode": {"const": "steps", "type": "string"}, "count": {"type": "integer"}},
         "required": ["mode", "count"]}
      ]
    }
  },
  "type": "object",
  "additionalProperties": false,
  "properties": {"clips": {"type": "array", "items": {"$ref": "#/$defs/Clip"}}},
  "required": ["clips"]
}"##;

fn schema() -> Schema {
    Schema::compile(
        &read::json(SCHEMA, &Path::root("schema")).tree.unwrap(),
        "test",
    )
    .unwrap()
}

fn advised(text: &str) -> Vec<Diagnostic> {
    advised_with(text, &[])
}

fn advised_with(text: &str, advisors: &[&dyn Advisor]) -> Vec<Diagnostic> {
    let root = Path::root("doc");
    let schema = schema();
    let tree = read::json(text, &root).tree.unwrap();
    let findings = check(&schema, &tree, &root, &CheckOptions::default()).into_kept();
    run(findings, Some(&schema), &tree, advisors)
}

fn only(text: &str) -> Diagnostic {
    let mut found = advised(text);
    assert_eq!(found.len(), 1, "{text}: {found:?}");
    found.remove(0)
}

fn clip(fields: &str) -> String {
    format!(r#"{{"clips": [{{"id": "c", "source_id": "s"{fields}}}]}}"#)
}

#[test]
fn another_spelling_is_a_certain_rename() {
    let diagnostic = only(r#"{"clips": [{"id": "c", "sourceId": "s"}]}"#);
    assert_eq!(diagnostic.code, "shape.unknown_field");
    assert_eq!(diagnostic.fixes[0].applicability, Applicability::Certain);
    assert_eq!(diagnostic.help, ["the field is spelt \"source_id\""]);
}

#[test]
fn another_spelling_of_a_given_field_is_not_renamed() {
    let found = advised(&clip(r#", "sourceId": "t""#));
    assert_eq!(found[0].fixes, []);
}

#[test]
fn a_close_name_is_a_likely_rename() {
    let diagnostic = only(&clip(r#", "visual": {"opactiy": null}"#));
    assert_eq!(diagnostic.help, ["did you mean \"opacity\"?"]);
    assert_eq!(diagnostic.fixes[0].applicability, Applicability::Likely);
}

#[test]
fn far_names_get_the_list_of_fields() {
    let diagnostic = only(&clip(r#", "visual": {"zzz": 1}"#));
    assert_eq!(
        diagnostic.help,
        ["Visual has the fields \"opacity\", \"scale\", \"blend\""]
    );
}

#[test]
fn a_field_one_level_down_is_moved_into_its_object() {
    let diagnostic = only(&clip(r#", "scale": 0.5"#));
    assert_eq!(
        diagnostic.help,
        ["\"scale\" is a field of \"visual\", one level down"]
    );
    let edits = &diagnostic.fixes[0].edits;
    assert!(matches!(edits[0], Edit::Insert { .. }));
    assert!(matches!(edits[1], Edit::Move { .. }));
    let root = Path::root("doc");
    let tree = read::json(&clip(r#", "scale": 0.5"#), &root).tree.unwrap();
    let mut likely = diagnostic.fixes[0].clone();
    likely.applicability = Applicability::Certain;
    let applied = fix::apply(&tree, &[likely]);
    assert_eq!(applied.applied.len(), 1);
    assert_eq!(
        check(&schema(), &applied.tree, &root, &CheckOptions::default())
            .into_kept()
            .len(),
        0
    );
}

#[test]
fn a_field_one_level_up_is_moved_up() {
    let diagnostic = only(&clip(r#", "visual": {"start": 3}"#));
    assert_eq!(
        diagnostic.help,
        ["\"start\" is a field of the object above"]
    );
}

#[test]
fn a_bare_value_is_wrapped_in_its_tagged_form() {
    let diagnostic = only(&clip(r#", "visual": {"opacity": 0.5}"#));
    assert_eq!(diagnostic.code, "shape.wrong_type");
    assert_eq!(
        diagnostic.help,
        ["a bare value is written in its tagged form here: {\"mode\":\"constant\",\"value\":0.5}"]
    );
}

#[test]
fn a_bare_value_fitting_two_forms_takes_the_one_of_its_own_type() {
    let diagnostic = only(&clip(r#", "visual": {"opacity": 0.5}"#));
    assert_eq!(diagnostic.fixes.len(), 1);
    let diagnostic = only(&clip(r#", "visual": {"opacity": 2}"#));
    assert!(diagnostic.fixes.is_empty(), "{diagnostic:?}");
}

#[test]
fn a_misspelt_tag_field_is_a_likely_rename() {
    let diagnostic = only(&clip(
        r#", "visual": {"opacity": {"mdoe": "constant", "value": 1}}"#,
    ));
    assert_eq!(diagnostic.code, "shape.missing_tag");
    assert_eq!(diagnostic.fixes.len(), 1);
    assert_eq!(diagnostic.fixes[0].applicability, Applicability::Likely);
    assert_eq!(
        diagnostic.fixes[0].edits,
        [Edit::RenameKey {
            path: Path::root("doc")
                .key("clips")
                .index(0)
                .key("visual")
                .key("opacity")
                .key("mdoe"),
            to: "mode".to_owned(),
        }]
    );
}

#[test]
fn a_close_tag_or_value_is_suggested() {
    let diagnostic = only(&clip(
        r#", "visual": {"opacity": {"mode": "constnat", "value": 1}}"#,
    ));
    assert_eq!(diagnostic.help, ["did you mean \"constant\"?"]);
    let diagnostic = only(&clip(r#", "visual": {"blend": "screne"}"#));
    assert_eq!(diagnostic.help, ["did you mean \"screen\"?"]);
}

#[test]
fn a_missing_field_says_what_it_takes() {
    let diagnostic = only(r#"{"clips": [{"id": "c"}]}"#);
    assert_eq!(
        diagnostic.help,
        ["\"source_id\" takes a string", "its smallest form is \"\""]
    );
    let diagnostic = only("{}");
    assert_eq!(
        diagnostic.help,
        ["\"clips\" takes an array", "its smallest form is []"]
    );
}

#[test]
fn an_integer_spelt_with_a_fraction_is_a_certain_fix() {
    let diagnostic = only(&clip(r#", "start": 120000.0"#));
    assert_eq!(diagnostic.fixes[0].applicability, Applicability::Certain);
    let diagnostic = only(&clip(r#", "start": 1.5"#));
    assert_eq!(diagnostic.fixes, []);
    let diagnostic = only(&clip(r#", "start": 123456789012345678.0"#));
    assert_eq!(diagnostic.fixes[0].applicability, Applicability::Certain);
    assert_eq!(diagnostic.fixes[0].title, "write 123456789012345678");
}

#[test]
fn a_percentage_for_a_fraction_is_a_likely_fix() {
    let diagnostic = only(&clip(r#", "visual": {"scale": 50}"#));
    assert_eq!(
        diagnostic.help,
        ["the range is a fraction; if 50.0 is a percentage, write 0.5"]
    );
}

#[test]
fn a_misplacement_table_adds_its_help_first() {
    static TABLE: Misplacements = Misplacements(&[Misplacement {
        definition: "Clip",
        field: "effects",
        help: "effects are nodes of a composition",
    }]);
    let found = advised_with(&clip(r#", "effects": []"#), &[&TABLE]);
    assert_eq!(found[0].help, ["effects are nodes of a composition"]);
}

#[test]
fn two_certain_fixes_on_one_place_are_both_skipped() {
    let root = Path::root("doc");
    let tree = read::json(r#"{"a": 1}"#, &root).tree.unwrap();
    let rename = |to: &str| {
        Fix::certain(
            "x",
            vec![Edit::RenameKey {
                path: root.key("a"),
                to: to.into(),
            }],
        )
    };
    let applied = fix::apply(&tree, &[rename("b"), rename("c")]);
    assert_eq!(applied.applied.len(), 0);
    assert_eq!(applied.skipped.len(), 2);
}

#[test]
fn fixes_on_later_items_go_first() {
    let root = Path::root("doc");
    let tree = read::json("[1, 2, 3]", &root).tree.unwrap();
    let remove = |index| {
        Fix::certain(
            "x",
            vec![Edit::Remove {
                path: root.index(index),
            }],
        )
    };
    let applied = fix::apply(&tree, &[remove(0), remove(2)]);
    assert_eq!(applied.applied.len(), 2);
    assert_eq!(crate::write::json(&applied.tree, &root).0, "[2]");
}

struct Toy(Schema);

impl Pack for Toy {
    fn document(&self) -> &'static str {
        "doc"
    }

    fn schema(&self) -> Option<&Schema> {
        Some(&self.0)
    }

    fn judge(&self, judged: &Judged<'_>, _: &mut crate::Findings) -> bool {
        !judged
            .found
            .iter()
            .any(|finding| finding.diagnostic.is_error())
    }
}

#[test]
fn fix_applies_certain_fixes_and_keeps_the_layout() {
    let text =
        "```json\n{\"clips\": [\n  {\"id\": \"c\", \"sourceId\": \"s\", \"start\": 2.0},\n]}\n```";
    let options = Options {
        fix: true,
        text: true,
        ..Options::default()
    };
    let report = run::diagnose(&Toy(schema()), text, &options);
    assert!(report.valid, "{:?}", report.diagnostics);
    assert_eq!(
        report.fixed.as_deref(),
        Some("{\"clips\": [\n  {\"id\": \"c\", \"source_id\": \"s\", \"start\": 2}\n]}\n")
    );
    assert_eq!(report.applied.unwrap().len(), 4);
    assert!(
        report
            .text
            .unwrap()
            .starts_with("doc: valid, no problems; 4 fixes applied")
    );
}

#[test]
fn likely_fixes_are_never_applied() {
    let options = Options {
        fix: true,
        ..Options::default()
    };
    let report = run::diagnose(
        &Toy(schema()),
        &clip(r#", "visual": {"opactiy": null}"#),
        &options,
    );
    assert!(!report.valid);
    assert_eq!(report.applied, Some(vec![]));
    assert_eq!(report.diagnostics.len(), 1);
}

#[test]
fn a_report_without_fix_is_of_the_text_as_given() {
    let report = run::diagnose(&Toy(schema()), "{\"clips\": [],}", &Options::default());
    assert!(!report.valid);
    assert_eq!(report.diagnostics[0].code, "syntax.trailing_comma");
    assert_eq!(report.fixed, None);
}

#[test]
fn a_refusal_for_an_unknown_field_moves_to_the_key_and_gets_a_rename() {
    let tree = read::json(
        r#"{"shapes": [{"cornerRadius": 0.1, "shape": "rect"}]}"#,
        &Path::root("spec"),
    )
    .tree
    .unwrap();
    let refusal = Diagnostic::new(
        &crate::codes::SHAPE_NO_FORM,
        Path::parse("spec.shapes[0]").unwrap(),
        "unknown field `cornerRadius`, expected one of `center`, `corner_radius`, `shape`",
    );
    let moved = serde_refusal(refusal, &tree);
    assert_eq!(moved.path.to_string(), "spec.shapes[0].cornerRadius");
    assert!(moved.span.is_some());
    assert_eq!(moved.fixes.len(), 1);
    assert_eq!(moved.fixes[0].applicability, Applicability::Certain);
    let fixed = fix::apply(&tree, &moved.fixes).tree;
    assert!(
        fixed
            .at(&Path::parse("spec.shapes[0].corner_radius").unwrap())
            .is_some()
    );
}

#[test]
fn a_refusal_already_at_the_unknown_field_or_value_gets_its_fix() {
    let text = r#"{"box": {"flexGrow": 1, "display": "gird"}, "flexGrow": 2}"#;
    let tree = read::json(text, &Path::root("spec")).tree.unwrap();
    for (path, message, fixed) in [
        (
            "spec.box.flexGrow",
            "unknown field `flexGrow`, expected one of `flex_grow`, `display`",
            "spec.box.flex_grow",
        ),
        (
            "spec.box.display",
            "unknown variant `gird`, expected one of `flex`, `grid`",
            "spec.box.display",
        ),
    ] {
        let refusal = Diagnostic::new(
            &crate::codes::SHAPE_NO_FORM,
            Path::parse(path).unwrap(),
            message,
        );
        let kept = serde_refusal(refusal, &tree);
        assert_eq!(kept.path.to_string(), path);
        assert_eq!(kept.fixes.len(), 1);
        let repaired = fix::apply(&tree, &kept.fixes).tree;
        assert!(repaired.at(&Path::parse(fixed).unwrap()).is_some());
        assert!(
            repaired
                .at(&Path::parse("spec.flexGrow").unwrap())
                .is_some()
        );
    }
}

#[test]
fn a_refusal_for_a_key_written_twice_below_stays_where_it_was() {
    let tree = read::json(
        r#"{"a": {"colr": 1}, "b": {"colr": 2}}"#,
        &Path::root("spec"),
    )
    .tree
    .unwrap();
    let refusal = Diagnostic::new(
        &crate::codes::SHAPE_NO_FORM,
        Path::root("spec"),
        "unknown field `colr`, expected `color`",
    );
    let kept = serde_refusal(refusal, &tree);
    assert_eq!(kept.path.to_string(), "spec");
    assert_eq!(kept.fixes, []);
}

#[test]
fn a_misspelt_refused_field_gets_a_likely_rename() {
    let tree = read::json(r#"{"box": {"widht": 4}}"#, &Path::root("spec"))
        .tree
        .unwrap();
    let refusal = Diagnostic::new(
        &crate::codes::SHAPE_NO_FORM,
        Path::root("spec"),
        "a box field is invalid: unknown field `widht`, expected one of `width`, `height`",
    );
    let moved = serde_refusal(refusal, &tree);
    assert_eq!(moved.path.to_string(), "spec.box.widht");
    assert_eq!(moved.fixes[0].applicability, Applicability::Likely);
}

#[test]
fn a_refusal_for_an_unknown_value_moves_to_the_value_and_gets_a_replacement() {
    let tree = read::json(
        r#"{"box": {"flex_direction": "coulmn"}}"#,
        &Path::root("spec"),
    )
    .tree
    .unwrap();
    let refusal = Diagnostic::new(
        &crate::codes::SHAPE_NO_FORM,
        Path::root("spec"),
        "a box field is invalid: unknown variant `coulmn`, expected one of `row`, `column`",
    );
    let moved = serde_refusal(refusal, &tree);
    assert_eq!(moved.path.to_string(), "spec.box.flex_direction");
    assert_eq!(moved.fixes[0].applicability, Applicability::Likely);
    let mut chosen = moved.fixes[0].clone();
    chosen.applicability = Applicability::Certain;
    let fixed = fix::apply(&tree, &[chosen]).tree;
    assert_eq!(
        fixed
            .at(&Path::parse("spec.box.flex_direction").unwrap())
            .and_then(Node::as_str),
        Some("column")
    );
}

#[test]
fn a_refusal_that_quotes_a_value_moves_to_the_one_place_that_holds_it() {
    let place = |text: &str, message: &str| {
        let tree = read::json(text, &Path::root("spec")).tree.unwrap();
        let refusal = Diagnostic::new(&crate::codes::SHAPE_NO_FORM, Path::root("spec"), message);
        quoted_refusal(refusal, &tree).path.to_string()
    };
    let line = "invalid grid line \"up\": write a line number, \"span <n>\", or \"auto\"";
    assert_eq!(
        place(r#"{"box": {"row": " up ", "width": "auto"}}"#, line),
        "spec.box.row"
    );
    assert_eq!(
        place(r#"{"a": "up", "b": "up", "width": "auto"}"#, line),
        "spec"
    );
    assert_eq!(
        place(
            r#"{"row": {}, "column": "1 / 3"}"#,
            "invalid type: map, expected a grid line: a line number, \"1 / 3\", or \"auto\""
        ),
        "spec"
    );
}

struct Lenient(Schema);

impl Pack for Lenient {
    fn document(&self) -> &'static str {
        "doc"
    }

    fn schema(&self) -> Option<&Schema> {
        Some(&self.0)
    }

    fn refuse(&self, text: &str) -> Option<Diagnostic> {
        (text.len() > 1_000)
            .then(|| Diagnostic::new(&crate::codes::SYNTAX_COMMENT, Path::root("doc"), "too long"))
    }

    fn judge(&self, _: &Judged<'_>, _: &mut crate::Findings) -> bool {
        true
    }
}

#[test]
fn a_report_with_an_error_is_not_valid_whatever_the_judge_says() {
    let pack = Lenient(schema());
    for limit in [0, 200] {
        let options = Options {
            limit,
            ..Options::default()
        };
        let broken = run::diagnose(&pack, &clip(r#", "visual": {"opacity": []}"#), &options);
        assert_eq!(
            broken.diagnostics.len() + broken.omitted,
            1,
            "{:?}",
            broken.diagnostics
        );
        assert!(!broken.valid, "limit {limit}");
        assert!(run::diagnose(&pack, &clip(""), &options).valid);
    }
}

#[test]
fn applied_is_answered_exactly_when_a_fix_was_asked_for() {
    let pack = Lenient(schema());
    let one_fix = clip("").replace("source_id", "sourceId");
    for (text, fixes) in [
        (clip(""), 0),
        (clip(r#", "visual": {"opacity": []}"#), 0),
        (" ".repeat(2_000), 0),
        (one_fix, 1),
    ] {
        for fix in [false, true] {
            let options = Options {
                fix,
                text: true,
                ..Options::default()
            };
            let report = run::diagnose(&pack, &text, &options);
            let answer = serde_json::to_value(&report).unwrap();
            let count = answer
                .get("applied")
                .map(|list| list.as_array().unwrap().len());
            assert_eq!(count, fix.then_some(fixes), "{text:?}: {answer}");
            assert_eq!(answer.get("fixed").is_some(), fix);
            assert_eq!(
                answer["text"].as_str().unwrap().contains("applied"),
                fix && fixes > 0
            );
        }
    }
}
