use alpha2_engine::EngineProject;
use alpha2_engine::frame_store::{FrameStore, WorkingSetOverBudget};
use alpha2_eval::FrameNeed;
use alpha2_model::MediaKind;
use alpha2_render::{RenderSize, SourcePresentation};
use alpha2_time::MediaTime;
use std::collections::HashSet;
use wasm_bindgen::prelude::*;

use crate::error::Code;
use crate::interop::set;
use crate::web::{coded_error, invalid_input, typed_error};

pub(crate) const GPU_WORKING_SET_BYTES: u64 = 4 << 30;
pub(crate) const CPU_WORKING_SET_BYTES: u64 = 2 << 30;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Fit {
    pub(crate) canvas: RenderSize,
    pub(crate) reduction: u32,
}

impl Fit {
    pub(crate) fn new(
        project: Option<&EngineProject>,
        source_id: &str,
        canvas: RenderSize,
        reduction: Option<u32>,
    ) -> Result<Self, JsValue> {
        let asked = reduction.unwrap_or(1);
        if !(asked.is_power_of_two() && asked <= 16) {
            return Err(invalid_input(format!(
                "a stored picture is reduced by 1, 2, 4, 8 or 16, not {asked}"
            )));
        }
        let allowed = project
            .filter(|_| asked > 1)
            .and_then(|project| {
                let source = alpha2_media::SourceId::new(source_id).ok()?;
                Some(project.source_reductions().of(&source))
            })
            .unwrap_or(asked);
        Ok(Self {
            canvas,
            reduction: asked.min(allowed),
        })
    }

    pub(crate) fn stored(self, shown: SourcePresentation) -> SourcePresentation {
        SourcePresentation {
            output_size: self.canvas,
            canvas: self.canvas,
            ..shown
        }
        .reduced(self.reduction)
    }
}

pub(crate) fn working_set_refusal(refusal: WorkingSetOverBudget) -> JsValue {
    let error = coded_error(
        Code::ResourceLimit,
        format!(
            "the frame shows {} source pictures that need at least {} bytes at once, over the \
             {}-byte limit for one frame; show fewer sources at once, draw them smaller or \
             lower the project's size",
            refusal.sources,
            refusal.needed(),
            refusal.limit,
        ),
    );
    let failure = web_sys::js_sys::Object::new();
    let _ = set(&failure, "code", &JsValue::from_str("RESOURCE_LIMIT"));
    let _ = set(&failure, "phase", &JsValue::from_str("upload"));
    let _ = set(
        &failure,
        "stage",
        &JsValue::from_str("working-set-over-budget"),
    );
    let _ = set(&failure, "resource", &JsValue::from_str("unknown"));
    #[expect(
        clippy::cast_precision_loss,
        reason = "Byte counts stay far below 2^53."
    )]
    let _ = set(
        &failure,
        "requestedBytes",
        &JsValue::from_f64(refusal.needed() as f64),
    );
    #[expect(
        clippy::cast_precision_loss,
        reason = "A frame shows far fewer pictures than 2^53."
    )]
    let _ = set(
        &failure,
        "sources",
        &JsValue::from_f64(refusal.sources as f64),
    );
    let _ = web_sys::js_sys::Reflect::set(&error, &JsValue::from_str("failure"), &failure);
    error
}

pub(crate) fn pin_frame<T>(
    frames: &mut FrameStore<T>,
    project: &EngineProject,
    time: MediaTime,
) -> Result<(), JsValue> {
    let needs = project
        .frame_needs(time)
        .map_err(|error| typed_error(&error))?;
    pin_needs(frames, &needs);
    Ok(())
}

fn pin_needs<T>(frames: &mut FrameStore<T>, needs: &[FrameNeed]) {
    frames.pin(
        needs
            .iter()
            .map(|need| (need.source_id.as_str().to_owned(), need.media_time.ticks())),
    );
}

pub(crate) fn hold_needs<T>(
    frames: &mut FrameStore<T>,
    project: &EngineProject,
    needs: &[FrameNeed],
    picture_bytes: impl Fn(RenderSize) -> u64,
) -> Result<(), WorkingSetOverBudget> {
    pin_needs(frames, needs);
    let stills: HashSet<_> = project
        .project()
        .sources
        .iter()
        .filter(|source| source.kind == MediaKind::Image)
        .map(|source| &source.id)
        .collect();
    let settings = &project.project().settings;
    let mut counted = HashSet::new();
    let requested = needs
        .iter()
        .filter(|need| {
            frames
                .get(need.source_id.as_str(), need.media_time.ticks())
                .is_none()
        })
        .filter(|need| {
            let time = (!stills.contains(&need.source_id)).then_some(need.media_time);
            counted.insert((&need.source_id, time))
        })
        .fold(0_u64, |total, need| {
            total.saturating_add(picture_bytes(RenderSize {
                width: settings.width.div_ceil(need.reduction),
                height: settings.height.div_ceil(need.reduction),
            }))
        });
    let (held, pictures) = frames.working_set();
    let refusal = WorkingSetOverBudget {
        held,
        requested,
        limit: frames.working_set_limit(),
        sources: pictures + counted.len(),
    };
    if refusal.sources > 1 && requested > 0 && refusal.needed() > refusal.limit {
        frames.unpin();
        return Err(refusal);
    }
    Ok(())
}
