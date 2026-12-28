use crate::{MAX_PROJECT_JSON_BYTES, ModelError, Project, ProjectLoadError};
use std::ops::Deref;
use std::sync::Arc;

/// A project that passed [`Project::validate`] and cannot change, so nothing that takes one
/// checks it again. Clones share the document.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidProject(Arc<Project>);

impl ValidProject {
    /// Parses and validates a serialized project document as [`Project::from_json`] does.
    ///
    /// # Errors
    /// [`ProjectLoadError`] for a malformed, unsupported, or structurally invalid document.
    pub fn from_json(json: &str) -> Result<Self, ProjectLoadError> {
        Self::from_json_with(json, |_| {})
    }

    /// Parses a document, applies `change`, and validates the result.
    ///
    /// # Errors
    /// As [`Self::from_json`]; an invalid part that `change` replaces is no error.
    pub fn from_json_with(
        json: &str,
        change: impl FnOnce(&mut Project),
    ) -> Result<Self, ProjectLoadError> {
        if json.len() > MAX_PROJECT_JSON_BYTES {
            return Err(ProjectLoadError::TooLarge {
                bytes: json.len(),
                maximum: MAX_PROJECT_JSON_BYTES,
            });
        }
        let mut project = Project::from_json_unvalidated(json)?;
        change(&mut project);
        project.try_into().map_err(ProjectLoadError::InvalidProject)
    }

    /// The document, for changing it. Copies it only while a clone still shares it.
    #[must_use]
    pub fn into_project(self) -> Project {
        Arc::unwrap_or_clone(self.0)
    }
}

impl TryFrom<Project> for ValidProject {
    type Error = ModelError;

    fn try_from(project: Project) -> Result<Self, ModelError> {
        project.validate()?;
        Ok(Self(Arc::new(project)))
    }
}

impl serde::Serialize for ValidProject {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

impl Deref for ValidProject {
    type Target = Project;

    fn deref(&self) -> &Project {
        &self.0
    }
}
