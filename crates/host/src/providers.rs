//! Request checks for the provider sources the shared provider media reads.

use std::collections::HashMap;

use alpha2_model::{Project, ProviderSource};

use crate::error::HostPipelineError;

/// # Errors
/// Returns an `INVALID_INPUT` error naming a source that is not an SVG or Lottie source of
/// `project`.
pub fn check_resources<T>(
    project: &Project,
    resources: &HashMap<String, HashMap<String, T>>,
) -> Result<(), HostPipelineError> {
    let mut named = resources.keys().collect::<Vec<_>>();
    named.sort();
    for id in named {
        let reads_resources = project.sources.iter().any(|source| {
            source.id.as_str() == id
                && matches!(
                    source.provider,
                    Some(ProviderSource::Svg | ProviderSource::Lottie { .. })
                )
        });
        if !reads_resources {
            return Err(HostPipelineError::coded(
                "INVALID_INPUT",
                format!(
                    "resources names {id}, which is not an SVG or Lottie source of the project: \
                     only those read files outside themselves"
                ),
            ));
        }
    }
    Ok(())
}

/// A provider failure as a typed [`HostPipelineError`].
#[allow(clippy::needless_pass_by_value)] // Taken by `map_err`.
pub fn provider_error(error: alpha2_host_pipeline::providers::ProviderError) -> HostPipelineError {
    let failure = match error.code {
        Some("CANCELLED") | None => HostPipelineError::new(error.message),
        Some(code) => HostPipelineError::coded(code, error.message),
    };
    failure.with_details(error.details.unwrap_or_default())
}
