//! Export refusal for frames imported through the browser's own conversion.

use alpha2_engine::EngineProject;
use alpha2_engine::frame_store::FrameStore;
use alpha2_time::MediaTime;

use crate::error::{BindingError, Code};

/// The sources whose drawn frame at `time` is degraded, in ID order: the frame a need shows and,
/// for a mixing need, the frame after it.
pub(crate) fn degraded_at<T>(
    frames: &FrameStore<T>,
    project: &EngineProject,
    time: MediaTime,
    is_degraded: impl Fn(&T) -> bool,
) -> Result<Vec<String>, BindingError> {
    if !frames.any_value(&is_degraded) {
        return Ok(Vec::new());
    }
    let mut sources: Vec<String> = project
        .frame_needs(time)
        .map_err(|error| BindingError::typed(&error))?
        .into_iter()
        .filter(|need| {
            let source = need.source_id.as_str();
            let ticks = need.media_time.ticks();
            frames.get(source, ticks).is_some_and(&is_degraded)
                || (need.following
                    && frames
                        .following_value(source, ticks)
                        .is_some_and(&is_degraded))
        })
        .map(|need| need.source_id.as_str().to_owned())
        .collect();
    sources.sort_unstable();
    sources.dedup();
    Ok(sources)
}

/// Refuses an export frame at `time` that draws a degraded frame, so a browser export never
/// contains the browser's conversion of a source.
pub(crate) fn refuse_degraded<T>(
    frames: &FrameStore<T>,
    project: &EngineProject,
    time: MediaTime,
    is_degraded: impl Fn(&T) -> bool,
) -> Result<(), BindingError> {
    let sources = degraded_at(frames, project, time, is_degraded)?;
    if sources.is_empty() {
        return Ok(());
    }
    Err(BindingError::new(
        Code::PlanarDecodeUnavailable,
        format!(
            "this browser gives {} only as frames the engine cannot convert, shown in previews \
             through the browser's own conversion: a browser export cannot render them; export \
             with the native host",
            sources.join(", ")
        ),
    ))
}

#[cfg(test)]
#[path = "degraded_tests.rs"]
mod tests;
