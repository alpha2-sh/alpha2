//! Asset checks as JSON text, the same on every surface.

use alpha2_model::{ColorPipeline, MediaFingerprint, Project};

use crate::{
    AssetCatalog, MediaPurpose, ProxyVariant, color_pipeline_fingerprint, compare, conform,
    proxy_mismatches,
};

fn to_text(value: &impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

/// A recorded and a found JSON `MediaFingerprint` compared, as a JSON `FingerprintMatch`.
///
/// # Errors
/// Refuses JSON that is not a fingerprint, or one with a malformed part (such as an uppercase
/// hash).
pub fn compare_fingerprints_json(recorded: &str, found: &str) -> Result<String, String> {
    let recorded: MediaFingerprint =
        serde_json::from_str(recorded).map_err(|error| error.to_string())?;
    let found: MediaFingerprint = serde_json::from_str(found).map_err(|error| error.to_string())?;
    for (which, fingerprint) in [("recorded", &recorded), ("found", &found)] {
        if let Some(part) = fingerprint.malformed_part() {
            return Err(format!("the {which} fingerprint has a malformed {part}"));
        }
    }
    to_text(&compare(&recorded, &found))
}

/// How a JSON `ProxyVariant` differs from the JSON `MediaFingerprint` of its original, as a JSON
/// array of `ProxyMismatch`; an engine reads the proxy in its place only when that is empty.
///
/// # Errors
/// Refuses JSON that is not a proxy or a fingerprint.
pub fn proxy_mismatches_json(proxy: &str, original: &str) -> Result<String, String> {
    let proxy: ProxyVariant = serde_json::from_str(proxy).map_err(|error| error.to_string())?;
    let original: MediaFingerprint =
        serde_json::from_str(original).map_err(|error| error.to_string())?;
    to_text(&proxy_mismatches(&proxy, &original))
}

/// Whether `project`'s media, as `catalog_json` (a JSON `AssetCatalog`) describes it, is ready
/// for `purpose` (`preview`, `preview_proxy`, `thumbnail`, `remote_edit`, `export_original`, or
/// `export_proxy`), as a JSON `ConformReport`.
///
/// # Errors
/// Refuses an invalid catalog (including malformed fingerprints) or purpose.
pub fn conform_json(
    project: &Project,
    catalog_json: &str,
    purpose: &str,
) -> Result<String, String> {
    let catalog: AssetCatalog =
        serde_json::from_str(catalog_json).map_err(|error| error.to_string())?;
    catalog.validate().map_err(|error| error.to_string())?;
    let purpose = match purpose {
        "preview" => MediaPurpose::Preview,
        "preview_proxy" => MediaPurpose::PreviewProxy,
        "thumbnail" => MediaPurpose::Thumbnail,
        "remote_edit" => MediaPurpose::RemoteEdit,
        "export_original" => MediaPurpose::ExportOriginal,
        "export_proxy" => MediaPurpose::ExportProxy,
        other => return Err(format!("unknown media purpose {other}")),
    };
    to_text(&conform(project, &catalog, purpose))
}

/// A color pipeline's identity (JSON `ColorPipeline`) as a proxy that bakes it in records it.
///
/// # Errors
/// Refuses JSON that is not a color pipeline.
pub fn color_pipeline_fingerprint_json(pipeline_json: &str) -> Result<String, String> {
    let pipeline: ColorPipeline =
        serde_json::from_str(pipeline_json).map_err(|error| error.to_string())?;
    Ok(color_pipeline_fingerprint(&pipeline))
}
