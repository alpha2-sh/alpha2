use std::cell::OnceCell;

use alpha2_engine::EngineProject;
use alpha2_model::{Project, ValidProject};

use crate::error::HostPipelineError;

#[cfg(test)]
thread_local! {
    pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static INDEXED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone)]
pub struct RequestProject {
    document: ValidProject,
    snapshot: OnceCell<EngineProject>,
}

impl RequestProject {
    pub fn read(text: &str) -> Result<Self, HostPipelineError> {
        Self::read_at(text, None)
    }

    pub fn read_at(text: &str, size: Option<(u32, u32)>) -> Result<Self, HostPipelineError> {
        #[cfg(test)]
        READS.set(READS.get() + 1);
        ValidProject::from_json_with(text, |project| {
            if let Some((width, height)) = size {
                (project.settings.width, project.settings.height) = (width, height);
            }
        })
        .map(Self::from)
        .map_err(HostPipelineError::from_error)
    }

    pub fn document(&self) -> &Project {
        &self.document
    }

    pub fn at(&self, size: (u32, u32)) -> Result<Self, HostPipelineError> {
        let settings = &self.document.settings;
        if (settings.width, settings.height) == size {
            return Ok(self.clone());
        }
        let mut project = Project::clone(&self.document);
        (project.settings.width, project.settings.height) = size;
        ValidProject::try_from(project)
            .map(Self::from)
            .map_err(HostPipelineError::from_error)
    }

    pub fn snapshot(&self) -> Result<&EngineProject, HostPipelineError> {
        if let Some(snapshot) = self.snapshot.get() {
            return Ok(snapshot);
        }
        #[cfg(test)]
        INDEXED.set(INDEXED.get() + 1);
        let snapshot = EngineProject::of_valid(self.document.clone())
            .map_err(HostPipelineError::from_error)?;
        Ok(self.snapshot.get_or_init(|| snapshot))
    }

    pub fn into_parts(mut self) -> Result<(ValidProject, EngineProject), HostPipelineError> {
        self.snapshot()?;
        let snapshot = self.snapshot.take().expect("indexed above");
        Ok((self.document, snapshot))
    }
}

impl From<ValidProject> for RequestProject {
    fn from(document: ValidProject) -> Self {
        Self {
            document,
            snapshot: OnceCell::new(),
        }
    }
}
