//! The YUV transcode: decoded pictures handed to the encoder unchanged.
//!
//! When a copy is impossible but every output frame is one source picture shown as it is, the
//! render graph's YUV-to-RGB-to-YUV round trip changes only the rounding. On the GPU-resident path
//! each decoded picture is copied plane for plane into the encoder's NV12 input instead.
//!
//! The project side is a copy's ([`alpha2_engine::passthrough_plan`]). The file side
//! ([`alpha2_native::check_yuv_transcode`]) allows any container, codec and frame grid, but keeps
//! everything the render would have changed: size, orientation, pixel shape, color, 8-bit 4:2:0
//! and chroma siting. Each picture is checked again as it arrives, since a stream may change
//! mid-way; a picture that no longer qualifies is rendered instead.

use alpha2_host_media::remote::SourceLocation;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::decode::DecodedFrameSet;
use alpha2_engine::PassthroughSegment;
use alpha2_media::YuvEncoding;
use alpha2_model::{MediaKind, Project};
use alpha2_native::NativeVideoFrame;
use alpha2_render::RenderSize;
use alpha2_time::TimeRange;

pub(crate) struct TranscodePlan {
    segments: Vec<PassthroughSegment>,
}

pub(crate) enum TranscodeFrame {
    Repack(Arc<NativeVideoFrame>),
    Render(Box<DecodedFrameSet>, String),
}

impl TranscodePlan {
    /// Takes the frame's picture out of the set when it is the `size` output frame encoded as
    /// `encoding` ([`crate::frames::check_repackable`]); otherwise hands the set back to render.
    /// A repacked picture is all the set keeps, so once it is dropped the decode-budget release
    /// is exact.
    ///
    /// # Errors
    /// When no clip covers the time or the set lacks the picture, which means the decode and the
    /// plan disagree.
    pub(crate) fn take(
        &self,
        mut decoded: DecodedFrameSet,
        size: RenderSize,
        encoding: YuvEncoding,
    ) -> Result<TranscodeFrame, String> {
        let time = decoded.time;
        let segment = self
            .segments
            .iter()
            .find(|segment| {
                segment.timeline_range.start() <= time && time < segment.timeline_range.end()
            })
            .ok_or_else(|| format!("no transcoded clip covers {time:?}"))?;
        let source_time = segment.source_time(time);
        let at = decoded
            .frames
            .iter()
            .position(|frame| {
                frame.kind == MediaKind::Video
                    && frame.source == segment.source_id
                    && frame.requested == source_time
            })
            .ok_or_else(|| {
                format!(
                    "the decoded frame set for {time:?} lacks clip {}'s picture at {source_time:?}",
                    segment.clip_id
                )
            })?;
        if let Err(reason) =
            crate::frames::check_repackable(&decoded.frames[at].frame.metadata(), size, encoding)
        {
            return Ok(TranscodeFrame::Render(Box::new(decoded), reason));
        }
        Ok(TranscodeFrame::Repack(decoded.frames.swap_remove(at).frame))
    }
}

/// # Errors
/// The first reason it cannot, naming the clip when a file refuses.
pub(crate) fn yuv_transcode_plan(
    project: &Project,
    assets: &HashMap<String, SourceLocation>,
    range: TimeRange,
    encoding: YuvEncoding,
) -> Result<TranscodePlan, String> {
    plan_with(project, assets, range, |source| {
        alpha2_native::check_yuv_transcode(
            source,
            project.settings.width,
            project.settings.height,
            encoding,
        )
    })
}

/// Everything the check reads belongs to the file, so each file is probed once.
fn plan_with(
    project: &Project,
    assets: &HashMap<String, SourceLocation>,
    range: TimeRange,
    mut check: impl FnMut(&SourceLocation) -> Result<(), String>,
) -> Result<TranscodePlan, String> {
    crate::config::configured_yuv_transcode()?;
    // The mix renders as always; only the pictures are in question.
    let plan = alpha2_engine::passthrough_plan(project, range, false)?;
    let mut qualified = HashSet::new();
    for segment in &plan.segments {
        let source = assets
            .get(segment.source_id.as_str())
            .ok_or_else(|| format!("source {} has no file", segment.source_id))?;
        if qualified.contains(source) {
            continue;
        }
        check(source).map_err(|reason| format!("clip {}: {reason}", segment.clip_id))?;
        qualified.insert(source.clone());
    }
    Ok(TranscodePlan {
        segments: plan.segments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    fn rough_cut() -> (Project, HashMap<String, PathBuf>) {
        let second = alpha2_time::TICKS_PER_SECOND;
        let clip = |id: &str, source: &str, start: i64, from: i64| {
            json!({
                "id": id, "source_id": source,
                "timeline_range": {"start": start, "end": start + second},
                "source_range": {"start": from, "end": from + second}
            })
        };
        let project = json!({
            "schema_version": 1, "id": "cut", "name": "Cut",
            "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
            "sources": [
                {"id": "camera", "locator": "fixture://camera", "kind": "video"},
                {"id": "phone", "locator": "fixture://phone", "kind": "video"}
            ],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                clip("a", "camera", 0, 0),
                clip("b", "camera", second, 3 * second),
                clip("c", "camera", 2 * second, second),
                clip("d", "phone", 3 * second, 0)
            ]}]}
        });
        let project = Project::from_json(&project.to_string()).expect("project");
        let assets = HashMap::from([
            ("camera".to_owned(), PathBuf::from("camera.mp4")),
            ("phone".to_owned(), PathBuf::from("phone.mp4")),
        ]);
        (project, assets)
    }

    #[test]
    fn a_file_many_clips_cut_from_is_checked_once() {
        let (project, assets) = rough_cut();
        let range = TimeRange::new(
            alpha2_time::MediaTime::ZERO,
            alpha2_time::MediaTime::from_ticks(4 * alpha2_time::TICKS_PER_SECOND),
        )
        .expect("range");
        let mut checked = Vec::new();
        let plan = plan_with(
            &project,
            &crate::tests::locations(&assets),
            range,
            |source| {
                checked.push(source.to_owned());
                Ok(())
            },
        )
        .expect("the cut qualifies");
        assert_eq!(plan.segments.len(), 4);
        assert_eq!(
            checked,
            [
                SourceLocation::from(PathBuf::from("camera.mp4")),
                SourceLocation::from(PathBuf::from("phone.mp4"))
            ]
        );
    }

    #[test]
    fn a_file_that_refuses_names_the_first_clip_cut_from_it() {
        let (project, assets) = rough_cut();
        let range = TimeRange::new(
            alpha2_time::MediaTime::ZERO,
            alpha2_time::MediaTime::from_ticks(4 * alpha2_time::TICKS_PER_SECOND),
        )
        .expect("range");
        let error = plan_with(
            &project,
            &crate::tests::locations(&assets),
            range,
            |source| {
                if source.path() == Some(Path::new("phone.mp4")) {
                    Err("the source's chroma sits Center".to_owned())
                } else {
                    Ok(())
                }
            },
        )
        .err()
        .expect("the phone clip refuses");
        assert_eq!(error, "clip d: the source's chroma sits Center");
    }
}
