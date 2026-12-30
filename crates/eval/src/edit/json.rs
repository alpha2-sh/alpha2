//! The operations over JSON text, which every binding calls, so each answers the same bytes.

use alpha2_model::{Project, ProjectWriteError, ValidProject};
use serde::de::DeserializeOwned;

use super::{BakeTarget, EditError, EditRequest, apply, bake_and_read};

/// An operation's result as canonical JSON text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditedJson {
    /// The edited project document.
    pub project: String,
    /// The [`super::EditReport`].
    pub report: String,
}

/// Why [`apply_json`] gave no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditFailure {
    /// `INVALID_INPUT`, or `INTERNAL` for an edited project that breaks a rule other than a limit.
    pub code: &'static str,
    /// The reason in snake case, `invalid_project`, `invalid_request`, `result_too_large` or an
    /// [`EditError::kind`].
    pub refusal: &'static str,
    /// What went wrong.
    pub message: String,
}

impl std::fmt::Display for EditFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for EditFailure {}

impl From<EditError> for EditFailure {
    fn from(error: EditError) -> Self {
        Self {
            code: if matches!(error, EditError::InvalidResult(_)) {
                "INTERNAL"
            } else {
                "INVALID_INPUT"
            },
            refusal: error.kind(),
            message: error.to_string(),
        }
    }
}

/// Applies the request `request_json` to the project `project_json`.
///
/// # Errors
/// [`EditFailure`] for an invalid project or request, for every [`EditError`], and for an edited
/// project longer than a project document may be (`result_too_large`).
pub fn apply_json(project_json: &str, request_json: &str) -> Result<EditedJson, EditFailure> {
    let project = Project::from_json(project_json).map_err(|error| EditFailure {
        code: "INVALID_INPUT",
        refusal: "invalid_project",
        message: format!("invalid project: {error}"),
    })?;
    let request: EditRequest = request(request_json)?;
    let (edited, report) = apply(&project, &request)?;
    Ok(EditedJson {
        project: edited.to_json().map_err(not_written)?,
        report: serde_json::to_string(&report).map_err(unwritable)?,
    })
}

/// What [`EditRequest::Bake`] of `targets_json`, a JSON array of [`super::BakeTarget`], would
/// write into `project`, without the rest of the document: a JSON array of the value each target
/// then holds, in their order. A split value is whole, a `shape.path` is its path, and a track's
/// `captions` are its cues.
///
/// # Errors
/// [`EditFailure`] as [`apply_json`] answers that request.
pub fn baked_values_json(
    project: &ValidProject,
    targets_json: &str,
) -> Result<String, EditFailure> {
    let targets: Vec<BakeTarget> = request(targets_json)?;
    let (edited, values) = bake_and_read(project, &targets)?;
    edited.check_json_size().map_err(not_written)?;
    let values = values
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(unwritable)?;
    Ok(format!("[{}]", values.join(",")))
}

fn request<T: DeserializeOwned>(json: &str) -> Result<T, EditFailure> {
    serde_json::from_str(json).map_err(|error| EditFailure {
        code: "INVALID_INPUT",
        refusal: "invalid_request",
        message: format!("invalid edit request: {error}"),
    })
}

fn not_written(error: ProjectWriteError) -> EditFailure {
    match error {
        ProjectWriteError::TooLarge { .. } => EditFailure {
            code: "INVALID_INPUT",
            refusal: "result_too_large",
            message: format!("the edit is refused: {error}"),
        },
        error => unwritable(error),
    }
}

fn unwritable(error: impl std::fmt::Display) -> EditFailure {
    EditFailure {
        code: "INTERNAL",
        refusal: "invalid_result",
        message: error.to_string(),
    }
}
