//! Text files the operator names (project and effects JSON).

use std::path::Path;

use alpha2_host_pipeline::text_file::{decode_user_text, not_text};

use crate::protocol::HostError;

/// The text [`decode_user_text`] finds in the file at `path`.
///
/// # Errors
/// `IO_ERROR` when the file cannot be read, `INVALID_INPUT` naming the first offending byte.
pub fn read_user_text(path: &Path, what: &str) -> Result<String, HostError> {
    let bytes = std::fs::read(path).map_err(|error| {
        HostError::new(
            "IO_ERROR",
            format!("cannot read the {what} {}: {error}", path.display()),
        )
    })?;
    decode_user_text(&bytes)
        .map_err(|offset| HostError::invalid_input(not_text(what, path, offset)))
}
