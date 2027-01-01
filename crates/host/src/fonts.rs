use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use alpha2_extensions::ExtensionError;
use alpha2_host_pipeline::providers::{read_step, reader_code, reader_details};
use alpha2_layout::{FontFileError, FontFiles};
use sha2::{Digest, Sha256};

use crate::error::HostPipelineError;

const REMEMBERED_FONTS: usize = 4_096;

static READ_WHOLE: Mutex<Option<HashSet<[u8; 32]>>> = Mutex::new(None);

pub(crate) enum FontError {
    File(FontFileError),
    Reader(HostPipelineError),
}

impl From<FontError> for HostPipelineError {
    fn from(error: FontError) -> Self {
        let error = match error {
            FontError::Reader(error) => return error,
            FontError::File(error) => error,
        };
        match error {
            FontFileError::Read { .. } => Self::missing_input(error.to_string()),
            FontFileError::TooLarge { .. } | FontFileError::TooLargeTogether { .. } => {
                Self::resource_limit(error.to_string())
            }
            FontFileError::Stopped => cancelled(),
            FontFileError::Invalid { path, error, .. } => Self::coded(
                "INVALID_INPUT",
                format!(
                    "font {}: {}",
                    path.display(),
                    alpha2_engine::TextError::Raster(error)
                ),
            ),
            _ => Self::coded("INVALID_INPUT", error.to_string()),
        }
    }
}

fn cancelled() -> HostPipelineError {
    HostPipelineError::cancelled("the request was cancelled")
}

pub(crate) fn admitted_fonts(paths: &[PathBuf]) -> Result<FontFiles, FontError> {
    let _watched = crate::termination::watch_provider_calls();
    crate::heartbeat::request_step(crate::heartbeat::RequestSide::Input, "font files");
    let files = alpha2_layout::font_file_bytes(paths, read_step).map_err(FontError::File)?;
    #[cfg(test)]
    wait_for_test_gate();
    for (path, bytes) in paths.iter().zip(&files) {
        crate::heartbeat::request_step(crate::heartbeat::RequestSide::Compute, "fonts");
        admit(path, bytes).map_err(FontError::Reader)?;
    }
    alpha2_layout::fonts_from_bytes(paths, files).map_err(FontError::File)
}

fn admit(path: &Path, bytes: &Arc<[u8]>) -> Result<(), HostPipelineError> {
    if !crate::reader_policy::reads_elsewhere() {
        return Ok(());
    }
    let digest = <[u8; 32]>::from(Sha256::digest(bytes));
    let read_whole = || READ_WHOLE.lock().unwrap_or_else(PoisonError::into_inner);
    if read_whole()
        .as_ref()
        .is_some_and(|fonts| fonts.contains(&digest))
    {
        return Ok(());
    }
    crate::reader_policy::read_font(bytes).map_err(|error| {
        let message = format!("font {}: {error}", path.display());
        match error {
            ExtensionError::Cancelled => cancelled(),
            ExtensionError::Reader { end, .. } => {
                HostPipelineError::coded(reader_code(end), message)
                    .with_details(reader_details(end))
            }
            _ => HostPipelineError::coded("INVALID_INPUT", message),
        }
    })?;
    let mut read = read_whole();
    let fonts = read.get_or_insert_default();
    if fonts.len() == REMEMBERED_FONTS {
        fonts.clear();
    }
    fonts.insert(digest);
    Ok(())
}

#[cfg(test)]
pub static FONTS_WAIT_FOR: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(test)]
fn wait_for_test_gate() {
    let gate = FONTS_WAIT_FOR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(gate) = gate {
        std::fs::write(gate.with_extension("reached"), b"").expect("the gate's directory");
        while !gate.exists() {
            crate::heartbeat::beat_request();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader_policy::FONTS_READ;

    #[test]
    fn a_font_is_admitted_once() {
        let directory = alpha2_test_support::scratch_dir("fonts-admitted-once");
        let path = directory.join("font.ttf");
        let mut bytes = include_bytes!("../../../tests/fonts/Alpha2Fixture.ttf").to_vec();
        bytes.extend(b"a file no other test reads");
        std::fs::write(&path, bytes).expect("font");
        let paths = [path.clone(), path];
        let _request = crate::termination::terminations().begin_request("fonts-admitted-once");
        let elsewhere = usize::from(crate::reader_policy::reads_elsewhere());
        for _ in 0..2 {
            let fonts = admitted_fonts(&paths).unwrap_or_else(|error| match error {
                FontError::File(error) => panic!("{error}"),
                FontError::Reader(error) => panic!("{error}"),
            });
            assert_eq!(fonts.faces.len(), 2);
            assert_eq!(FONTS_READ.get(), elsewhere);
        }
    }

    #[test]
    fn a_cancelled_request_reads_no_font() {
        let id = "fonts-cancelled";
        let _request = crate::termination::terminations().begin_request(id);
        crate::termination::terminations().cancel_request(id);
        let font = alpha2_test_support::corpus("../fonts/Alpha2Fixture.ttf");
        let error = admitted_fonts(&[font])
            .map(|_| ())
            .map_err(HostPipelineError::from)
            .expect_err("cancelled");
        assert!(error.cancelled, "{error}");
    }
}
