//! A busy encoder frees up when other exports end, so it is `ENCODER_BUSY` and retried. An output
//! outside every encoder's limits fails the same way each time, so it is `INVALID_INPUT`.

use alpha2_native::{EncoderRefusal, NativeVideoCodec, OpenFailureKind};

use crate::error::HostPipelineError;

/// The `videoEncoderFallbacks` entries for the encoders tried before the one that opened.
pub fn fallbacks_json(rejected: &[alpha2_native::NativeVideoEncoderFallback]) -> serde_json::Value {
    serde_json::Value::Array(
        rejected
            .iter()
            .map(|fallback| {
                serde_json::json!({
                    "encoder": fallback.encoder_name,
                    "hardwareAccelerated": fallback.hardware_accelerated,
                    "kind": fallback.kind.as_str(),
                    "reason": fallback.reason.as_str(),
                    "detail": fallback.detail,
                })
            })
            .collect(),
    )
}

/// About the time a short export holding a session takes to end.
pub const ENCODER_BUSY_RETRY_AFTER_MS: u64 = 2_000;

pub type GpuEncoderMinimum = (&'static str, (u32, u32));

/// Returns `None` when neither a busy device nor the size explains the refusals.
pub fn encoders_refused_error(
    codec: NativeVideoCodec,
    size: (u32, u32),
    refusals: &[EncoderRefusal],
    gpu_busy: Option<&EncoderRefusal>,
    gpu_minimum: Option<GpuEncoderMinimum>,
) -> Option<HostPipelineError> {
    if let Some(busy) = gpu_busy
        .into_iter()
        .chain(refusals)
        .find(|refusal| refusal.kind == OpenFailureKind::Busy)
    {
        return Some(HostPipelineError::coded(
            "ENCODER_BUSY",
            format!(
                "every hardware {} encoder here is busy ({}: {}); retry when another export \
                 finishes or run fewer exports at once",
                codec.as_str(),
                busy.encoder,
                busy.reason
            ),
        ));
    }
    let below = |minimum: (u32, u32)| size.0 < minimum.0 || size.1 < minimum.1;
    let pixels = u64::from(size.0) * u64::from(size.1);
    let most_exceeded = |refusal: &EncoderRefusal| {
        alpha2_native::encoder_maximum_pixels(&refusal.encoder).filter(|most| pixels > *most)
    };
    let limit_passed = |refusal: &EncoderRefusal| {
        let minimum = alpha2_native::encoder_minimum_dimensions(&refusal.encoder);
        if below(minimum) {
            return Some(format!("{}x{}", minimum.0, minimum.1));
        }
        most_exceeded(refusal).map(|most| format!("{most} pixels"))
    };
    let refusals_here = || {
        refusals
            .iter()
            .filter(|refusal| refusal.kind != OpenFailureKind::Absent)
    };
    if refusals_here().any(|refusal| refusal.kind != OpenFailureKind::Unsuitable) {
        return None;
    }
    let passed = refusals_here()
        .filter_map(|refusal| Some((refusal.encoder.clone(), limit_passed(refusal)?)))
        .collect::<Vec<_>>();
    if passed.is_empty() {
        return None;
    }
    let mut named = Vec::<String>::new();
    for (encoder, limit) in passed.into_iter().chain(
        gpu_minimum
            .filter(|(_, minimum)| below(*minimum))
            .map(|(encoder, minimum)| (encoder.to_owned(), format!("{}x{}", minimum.0, minimum.1))),
    ) {
        let limit = format!("{encoder} {limit}");
        if !named.contains(&limit) {
            named.push(limit);
        }
    }
    let list = named.join(", ");
    let (relation, allowed) = if refusals
        .iter()
        .any(|refusal| most_exceeded(refusal).is_some())
    {
        ("above the largest", "at most")
    } else {
        ("below the smallest", "at least")
    };
    let remedy = if codec == NativeVideoCodec::H264 {
        format!(
            "export {allowed} that size, or {}",
            alpha2_native::h264_encoder_remedy(Some(size))
        )
    } else {
        format!("export {allowed} that size or another codec")
    };
    Some(HostPipelineError::coded(
        "INVALID_INPUT",
        format!(
            "{}x{} is {relation} size every {} encoder here accepts ({list}); {remedy}",
            size.0,
            size.1,
            codec.as_str()
        ),
    ))
}
