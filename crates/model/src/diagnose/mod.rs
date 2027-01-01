//! Diagnostics of a project document: shape, engine and lint problems with their places.

mod catalog;
pub mod codes;
pub mod ids;
pub mod lint_help;
pub mod place;
mod references;
pub mod rules;
pub mod times;

use std::sync::OnceLock;

use alpha2_diagnose::advise::{self, Advisor};
use alpha2_diagnose::run::{self, Judged, Pack};
use alpha2_diagnose::schema::Schema;
use alpha2_diagnose::shape::Finding;
use alpha2_diagnose::{Collector, Diagnostic, Findings, Node, Path, read};

pub use alpha2_diagnose::{Options as DiagnoseOptions, Report};

use crate::{
    CURRENT_SCHEMA_VERSION, LintIssue, MAX_PROJECT_JSON_BYTES, ModelError, Project,
    ProjectLoadError,
};
use ids::IdIndex;
use place::{Locator, Locus};
use references::Searches;

/// The root name of a project document's paths.
pub const PROJECT_ROOT: &str = "project";

/// Diagnoses a project document given as text: syntax, shape, the engine's own checks and,
/// for a document the engine accepts, lint. `valid` is the engine's verdict on the document
/// (false when the text needed recovery).
#[must_use]
pub fn diagnose_project(text: &str, options: &DiagnoseOptions) -> Report {
    run::diagnose(&ProjectPack, text, options)
}

/// The project schema the walker checks documents against, compiled once.
#[must_use]
pub fn project_shape() -> Option<&'static Schema> {
    static SHAPE: OnceLock<Option<Schema>> = OnceLock::new();
    SHAPE
        .get_or_init(|| {
            let read = read::json(include_str!("../project-shape.json"), &Path::root("schema"));
            Schema::compile(read.tree.as_ref()?, PROJECT_ROOT).ok()
        })
        .as_ref()
}

const GENERIC_FAMILIES: [&str; 4] = ["Animated", "Keyframed", "Keyframe", "Styled"];

fn generic_family(diagnostic: &mut Diagnostic, _: &advise::Context<'_>) {
    let Some(reference) = diagnostic.reference.as_mut() else {
        return;
    };
    if let Some((family, _)) = reference.definition.split_once('_')
        && GENERIC_FAMILIES.contains(&family)
    {
        reference.definition = family.to_owned();
    }
}

/// The project document kind for [`run::diagnose`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjectPack;

impl Pack for ProjectPack {
    fn document(&self) -> &str {
        PROJECT_ROOT
    }

    fn schema(&self) -> Option<&Schema> {
        project_shape()
    }

    fn advisors(&self) -> Vec<&dyn Advisor> {
        vec![
            &generic_family,
            &times::ticks_for_seconds,
            &rules::MISPLACEMENTS,
        ]
    }

    fn refuse(&self, text: &str) -> Option<Diagnostic> {
        (text.len() > MAX_PROJECT_JSON_BYTES).then(|| too_large(text.len()))
    }

    fn refuse_tree(&self, tree: &Node, root: &Path) -> Option<Diagnostic> {
        let entry = tree.entry("schema_version")?;
        let number = entry.value.as_number()?;
        let found = number.as_i128()?;
        (found != i128::from(CURRENT_SCHEMA_VERSION)).then(|| {
            Diagnostic::new(
                &codes::LOAD_UNSUPPORTED_VERSION,
                root.key("schema_version"),
                format!(
                    "schema version {found} is not read by this build, which reads version \
                     {CURRENT_SCHEMA_VERSION}"
                ),
            )
            .at(entry.value.span)
            .data(Node::map([
                ("found", Node::number(number.clone())),
                (
                    "supported",
                    Node::integer(i64::from(CURRENT_SCHEMA_VERSION)),
                ),
            ]))
        })
    }

    fn judge(&self, judged: &Judged<'_>, out: &mut Findings) -> bool {
        match verdict(judged.written) {
            Verdict::Accepted(project) => {
                let index = IdIndex::build(judged.tree, judged.root);
                let locator = Locator::new(judged.tree, judged.root, &index);
                let (issues, dropped) = project.lint_within(Collector::DEFAULT_CAPACITY);
                out.add_dropped(dropped);
                for issue in &issues {
                    let locus = locator.lint(issue);
                    out.add(&locus.path, || {
                        Finding::bare(lint_at(&locator, issue, &locus))
                    });
                }
                true
            }
            Verdict::TooLarge { bytes } => {
                out.push_bare(too_large(bytes));
                false
            }
            Verdict::Json(error) => {
                let path = judged
                    .placement
                    .path_at_line_column(error.line(), error.column());
                if !judged.covered(&path) {
                    out.push_bare(refused(judged.tree, path, &error));
                }
                false
            }
            Verdict::Form { path, message } => {
                if !judged.covered(&path) {
                    let span = span_of(judged.tree, &path);
                    out.push_bare(Diagnostic::new(&codes::LOAD_REFUSED, path, message).at(span));
                }
                false
            }
            Verdict::Invalid(errors) => {
                let index = IdIndex::build(judged.tree, judged.root);
                let locator = Locator::new(judged.tree, judged.root, &index);
                let mut searches = Searches::default();
                for error in &errors {
                    let locus = locator.error(error);
                    if !judged.covered(&locus.path) {
                        out.add(&locus.path, || {
                            Finding::bare(model_error_at(&locator, error, &locus, &mut searches))
                        });
                    }
                }
                false
            }
        }
    }
}

enum Verdict {
    Accepted(Box<Project>),
    TooLarge { bytes: usize },
    Json(serde_json::Error),
    Form { path: Path, message: String },
    Invalid(Vec<ModelError>),
}

fn verdict(text: &str) -> Verdict {
    match Project::from_json_unvalidated(text) {
        Ok(project) => {
            let errors = project.problems(Collector::DEFAULT_CAPACITY);
            if errors.is_empty() {
                Verdict::Accepted(Box::new(project))
            } else {
                Verdict::Invalid(errors)
            }
        }
        Err(ProjectLoadError::TooLarge { bytes, .. }) => Verdict::TooLarge { bytes },
        Err(ProjectLoadError::Json(error)) => Verdict::Json(error),
        Err(ProjectLoadError::Form { path, message }) => Verdict::Form { path, message },
        Err(ProjectLoadError::InvalidProject(error)) => Verdict::Invalid(vec![error]),
    }
}

fn too_large(bytes: usize) -> Diagnostic {
    Diagnostic::new(
        &codes::LOAD_TOO_LARGE,
        Path::root(PROJECT_ROOT),
        format!("the document is {bytes} bytes; the engine reads at most {MAX_PROJECT_JSON_BYTES}"),
    )
    .data(Node::map([
        ("found", size(bytes)),
        ("maximum", size(MAX_PROJECT_JSON_BYTES)),
    ]))
}

fn size(bytes: usize) -> Node {
    Node::integer(i64::try_from(bytes).unwrap_or(i64::MAX))
}

fn span_of(tree: &Node, path: &Path) -> Option<alpha2_diagnose::Span> {
    tree.at(path).and_then(|node| node.span)
}

fn refused(tree: &Node, path: Path, error: &serde_json::Error) -> Diagnostic {
    let sentence = error.to_string();
    let suffix = format!(" at line {} column {}", error.line(), error.column());
    let message = sentence
        .strip_suffix(&suffix)
        .unwrap_or(&sentence)
        .to_owned();
    let span = span_of(tree, &path);
    let refusal = Diagnostic::new(&codes::LOAD_REFUSED, path, message).at(span);
    advise::quoted_refusal(advise::serde_refusal(refusal, tree), tree)
}

fn with_locus(mut diagnostic: Diagnostic, locator: &Locator<'_>, locus: &Locus) -> Diagnostic {
    diagnostic.span = span_of(locator.tree(), &diagnostic.path);
    diagnostic.subject.clone_from(&locus.subject);
    if let Some(related) = &locus.related {
        rules::merge_data(
            &mut diagnostic,
            vec![("related".to_owned(), Node::text(related.to_string()))],
        );
        diagnostic
            .help
            .push(format!("the other place is {related}"));
    }
    diagnostic
}

/// A model error as a diagnostic at its place.
#[must_use]
pub fn model_diagnostic(locator: &Locator<'_>, error: &ModelError) -> Diagnostic {
    let locus = locator.error(error);
    model_error_at(locator, error, &locus, &mut Searches::default())
}

fn model_error_at<'a>(
    locator: &'a Locator<'_>,
    error: &'a ModelError,
    locus: &Locus,
    searches: &mut Searches<'a>,
) -> Diagnostic {
    let diagnostic = Diagnostic::new(error.code(), locus.path.clone(), error.to_string());
    let mut diagnostic = with_locus(diagnostic, locator, locus);
    rules::advise(&mut diagnostic, error, locator, searches);
    diagnostic
}

/// A lint issue as a warning at its place, the issue's own fields in `data`.
#[must_use]
pub fn lint_diagnostic(locator: &Locator<'_>, issue: &LintIssue) -> Diagnostic {
    lint_at(locator, issue, &locator.lint(issue))
}

fn lint_at(locator: &Locator<'_>, issue: &LintIssue, locus: &Locus) -> Diagnostic {
    let data = serde_json::to_value(issue)
        .ok()
        .and_then(|value| serde_json::from_value::<Node>(value).ok());
    let mut diagnostic = Diagnostic::new(lint_code(issue), locus.path.clone(), lint_message(issue))
        .help(lint_help::help(issue));
    diagnostic.data = data;
    with_locus(diagnostic, locator, locus)
}

/// The code of a lint issue, `lint.` and its kind.
#[must_use]
pub const fn lint_code(issue: &LintIssue) -> &'static alpha2_diagnose::Code {
    codes::lint_issue_code(issue)
}

fn lint_message(issue: &LintIssue) -> String {
    use LintIssue as L;
    match issue {
        L::UnreachedKeyframe { property, time, .. } => format!(
            "the keyframe of {property} at tick {} is never reached",
            time.ticks()
        ),
        L::HiddenClip { clip, by } => format!("clip {clip} is wholly hidden by clip {by}"),
        L::ShortTransition {
            from_clip, to_clip, ..
        } => format!(
            "the transition from {from_clip} to {to_clip} is too short for any frame to show it"
        ),
        L::OffFrameBoundary { edge, time, .. } => {
            let edge = match edge {
                crate::LintEdge::Start => "start",
                crate::LintEdge::End => "end",
            };
            format!(
                "the {edge} at tick {} is not where a project frame starts",
                time.ticks()
            )
        }
        L::UnusedSource { source } => format!("source {source} is not read by any render"),
        L::HdrSource { source } => {
            format!("source {source} is high dynamic range and the color pipeline refuses HDR")
        }
        L::EmptySubpath { at, .. } => format!("{at} has a subpath without vertices"),
        L::PaintWithoutGeometry { at, .. } => {
            format!("{at} paints nothing: no geometry comes before it in its group")
        }
        L::UnusedCaptionStyle { style, .. } => {
            format!("caption style {style} is named by no cue and matches no speaker")
        }
        L::StaleData { data, source } => {
            format!("data set {data} was made from other media than source {source} holds")
        }
        L::ManyShiftedReads { source, count, .. } => {
            format!("source {source} is read at {count} other times, each with its own decoder")
        }
        L::EmptyTextAnimator { at, .. } => format!("the text animator {at} sets no property"),
        L::MotionBlurWithoutMotion { .. } => {
            "motion blur is set on something that does not move".to_owned()
        }
        L::SubFrameClip { clip } => {
            format!("clip {clip} is on the timeline for less than one project frame")
        }
        L::HighlightWithoutTimedRuns { at, .. } => {
            format!("the highlight {at} is over a text with no timed run")
        }
    }
}
