//! Typed internal errors carried across host pipeline stages and worker threads.

use std::fmt;
use std::path::{Path, PathBuf};

use alpha2_media::GpuFault;
use serde_json::{Map, Value, json};

use crate::failure::ExportPhase;
use crate::memory::RefusalStage;
use crate::protocol::{HostError, PROTOCOL_CODES, RequestError};

/// Typed failure class evidence when no protocol code names the cause.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Evidence {
    OutOfMemory,
    AllocationFailed,
    ValidationFailed,
    HardwareStall,
    NoHardwareAdapter,
}

impl Evidence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OutOfMemory => "OUT_OF_MEMORY",
            Self::AllocationFailed => "ALLOCATION_FAILED",
            Self::ValidationFailed => "VALIDATION_FAILED",
            Self::HardwareStall => "HARDWARE_STALL",
            Self::NoHardwareAdapter => "NO_HARDWARE_ADAPTER",
        }
    }
}

/// Typed failure carried across host pipeline stages and worker threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPipelineError {
    pub code: Option<&'static str>,
    pub message: String,
    pub device_fault: Option<GpuFault>,
    pub phase: Option<(ExportPhase, Option<u64>)>,
    pub evidence: Option<Evidence>,
    pub encoder_rejected_frame: Option<u64>,
    pub details: Map<String, Value>,
    pub cancelled: bool,
    pub source_url: Option<Box<alpha2_media::SourceUrl>>,
}

const fn code_precedence(code: &str) -> u8 {
    match code.as_bytes() {
        b"INTERNAL" => 7,
        b"RESOURCE_LIMIT" => 6,
        b"COPY_INELIGIBLE" => 5,
        b"GPU_OUTPUT_UNAVAILABLE" => 4,
        b"DECODE_STALLED" => 3,
        b"ENCODE_STALLED" => 2,
        b"GPU_TIMEOUT" => 1,
        _ => 0,
    }
}

const fn device_fault_for_code(code: &str) -> Option<GpuFault> {
    match code.as_bytes() {
        b"GPU_TIMEOUT" => Some(GpuFault::Timeout),
        b"GPU_DEVICE_LOST" => Some(GpuFault::DeviceLost),
        b"GPU_DEVICE_HUNG" => Some(GpuFault::DeviceHung),
        _ => None,
    }
}

impl HostPipelineError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
            device_fault: None,
            phase: None,
            evidence: None,
            encoder_rejected_frame: None,
            details: Map::new(),
            cancelled: false,
            source_url: None,
        }
    }

    #[must_use]
    pub fn coded(code: &'static str, message: impl Into<String>) -> Self {
        debug_assert!(
            PROTOCOL_CODES.contains(&code),
            "{code} is not a protocol code"
        );
        Self::new(message).with_code(code)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::coded("INTERNAL", message)
    }

    #[must_use]
    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::coded("CANCELLED", message)
    }

    #[must_use]
    pub fn missing_input(message: impl Into<String>) -> Self {
        Self::coded("MISSING_INPUT", message)
    }

    #[must_use]
    pub fn gpu_timeout(message: impl Into<String>) -> Self {
        Self::coded("GPU_TIMEOUT", message)
    }

    #[must_use]
    pub fn decode_stalled(message: impl Into<String>) -> Self {
        Self::coded("DECODE_STALLED", message)
    }

    #[must_use]
    pub fn encode_stalled(message: impl Into<String>) -> Self {
        Self::coded("ENCODE_STALLED", message)
    }

    #[must_use]
    pub fn gpu_output_unavailable(message: impl Into<String>) -> Self {
        Self::coded("GPU_OUTPUT_UNAVAILABLE", message)
    }

    #[must_use]
    pub fn copy_ineligible(message: impl Into<String>) -> Self {
        Self::coded("COPY_INELIGIBLE", message)
    }

    #[must_use]
    pub fn resource_limit(message: impl Into<String>) -> Self {
        Self::coded("RESOURCE_LIMIT", message)
    }

    #[must_use]
    pub fn output_publish_failed(kept: Option<&Path>, message: impl Into<String>) -> Self {
        Self::new(message).with_kept_path(kept)
    }

    #[must_use]
    pub fn encoder_rejected(frame: u64, message: impl Into<String>) -> Self {
        Self::new(message).with_encoder_rejected(frame)
    }

    #[must_use]
    pub fn from_source_failure(failure: &alpha2_media::SourceFailure) -> Self {
        let mut error = Self::coded(failure.code, failure.message.clone());
        let answered = crate::media_policy::source_error(failure);
        if let Some(Value::Object(map)) = answered.details {
            error = error.with_details(map);
        }
        error.source_url = answered.source_url;
        error
    }

    #[must_use]
    pub fn from_engine_error(error: alpha2_engine::EngineError) -> Self {
        Self::from_error(error)
    }

    #[must_use]
    pub fn from_native_error(error: impl std::error::Error + 'static) -> Self {
        Self::from_error(error)
    }

    #[must_use]
    pub fn from_error(error: impl std::error::Error + 'static) -> Self {
        let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&error);
        while let Some(current) = cause {
            if let Some(alpha2_media::DecodeError::Source(failure)) =
                current.downcast_ref::<alpha2_media::DecodeError>()
            {
                return Self::from_source_failure(failure);
            }
            cause = current.source();
        }
        let fault = alpha2_native::native_gpu_fault_of(&error)
            .or_else(|| alpha2_engine::gpu_fault_of(&error));
        match fault {
            Some(GpuFault::Timeout) => {
                return Self::gpu_timeout(error.to_string()).with_device_fault(GpuFault::Timeout);
            }
            Some(GpuFault::DeviceLost) => {
                return Self::coded("GPU_DEVICE_LOST", error.to_string())
                    .with_device_fault(GpuFault::DeviceLost);
            }
            Some(GpuFault::DeviceHung) => {
                return Self::coded("GPU_DEVICE_HUNG", error.to_string())
                    .with_device_fault(GpuFault::DeviceHung);
            }
            Some(GpuFault::DeviceMemory) => {
                return Self::coded("ALPHA2_ERROR", error.to_string())
                    .with_device_fault(GpuFault::DeviceMemory)
                    .with_evidence(Evidence::OutOfMemory);
            }
            Some(GpuFault::HostMemory) => {
                return Self::coded("ALPHA2_ERROR", error.to_string())
                    .with_device_fault(GpuFault::HostMemory)
                    .with_evidence(Evidence::AllocationFailed);
            }
            Some(_) => return Self::coded("ALPHA2_ERROR", error.to_string()),
            None => {}
        }
        match alpha2_engine::gpu_error_of(&error) {
            Some(alpha2_gpu::GpuErrorKind::OutOfMemory) => {
                return Self::coded("ALPHA2_ERROR", error.to_string())
                    .with_evidence(Evidence::OutOfMemory);
            }
            Some(alpha2_gpu::GpuErrorKind::Validation) => {
                return Self::coded("ALPHA2_ERROR", error.to_string())
                    .with_evidence(Evidence::ValidationFailed);
            }
            Some(_) => return Self::coded("ALPHA2_ERROR", error.to_string()),
            None => {}
        }
        match (&error as &dyn std::error::Error).downcast_ref::<alpha2_media::EncodeError>() {
            Some(alpha2_media::EncodeError::Cancelled) => return Self::new(error.to_string()),
            Some(alpha2_media::EncodeError::Output(_)) => {
                return Self::coded("IO_ERROR", error.to_string());
            }
            Some(alpha2_media::EncodeError::OutputInUse(_)) => {
                return Self::coded("OUTPUT_IN_USE", error.to_string());
            }
            Some(alpha2_media::EncodeError::Publish { kept, .. }) => {
                return Self::output_publish_failed(kept.as_deref(), error.to_string());
            }
            Some(alpha2_media::EncodeError::EncoderRejected { frame, .. }) => {
                return Self::encoder_rejected(*frame, error.to_string());
            }
            _ => {}
        }
        match alpha2_engine::ErrorCode::of(&error) {
            Some(alpha2_engine::ErrorCode::Cancelled) | None => Self::new(error.to_string()),
            Some(code) => Self::coded(code.as_str(), error.to_string()),
        }
    }

    #[must_use]
    pub fn with_code(mut self, code: &'static str) -> Self {
        debug_assert!(
            PROTOCOL_CODES.contains(&code),
            "{code} is not a protocol code"
        );
        match self.code {
            None => self.code = Some(code),
            Some(existing) if code_precedence(code) > code_precedence(existing) => {
                self.code = Some(code);
            }
            Some(_) => {}
        }
        if code == "CANCELLED" {
            self.cancelled = true;
        }
        if self.device_fault.is_none() {
            self.device_fault = device_fault_for_code(code);
        }
        self
    }

    #[must_use]
    pub const fn with_device_fault(mut self, fault: GpuFault) -> Self {
        if self.device_fault.is_none() {
            self.device_fault = Some(fault);
        }
        self
    }

    #[must_use]
    pub const fn with_phase(mut self, phase: ExportPhase, frame: Option<u64>) -> Self {
        if self.phase.is_none() {
            self.phase = Some((phase, frame));
        }
        self
    }

    #[must_use]
    pub const fn with_evidence(mut self, evidence: Evidence) -> Self {
        if self.evidence.is_none() {
            self.evidence = Some(evidence);
        }
        self
    }

    #[must_use]
    pub const fn with_hardware_stall(self, hardware: bool) -> Self {
        if hardware {
            self.with_evidence(Evidence::HardwareStall)
        } else {
            self
        }
    }

    #[must_use]
    pub fn with_detail(mut self, key: impl Into<String>, value: Value) -> Self {
        self.details.entry(key.into()).or_insert(value);
        self
    }

    #[must_use]
    pub fn with_details(mut self, details: Map<String, Value>) -> Self {
        for (key, value) in details {
            self.details.entry(key).or_insert(value);
        }
        self
    }

    #[must_use]
    pub fn with_stage(self, stage: RefusalStage) -> Self {
        self.with_code("RESOURCE_LIMIT")
            .with_detail("stage", json!(stage.as_str()))
    }

    #[must_use]
    pub fn with_kept_path(self, kept: Option<&Path>) -> Self {
        let error = self.with_code("OUTPUT_PUBLISH_FAILED");
        match kept {
            Some(kept) => error.with_detail("keptPath", json!(crate::host::written_path(kept))),
            None => error,
        }
    }

    #[must_use]
    pub fn with_encoder_rejected(mut self, frame: u64) -> Self {
        if self.encoder_rejected_frame.is_none() {
            self.encoder_rejected_frame = Some(frame);
        }
        self.with_code("ENCODE_ERROR")
    }

    #[must_use]
    pub fn prefix(mut self, context: impl fmt::Display) -> Self {
        self.message = format!("{context}: {}", self.message);
        self
    }

    /// Names the outputs `published` before the failure, in the message and in
    /// `details.outputsInPlace`.
    #[must_use]
    pub fn already_in_place(mut self, published: &[PathBuf]) -> Self {
        self.message.push_str(&in_place(published));
        if published.is_empty() {
            return self;
        }
        self.with_detail(OUTPUTS_IN_PLACE, outputs_in_place(published))
    }

    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self.code {
            Some(code) => code,
            None => "ALPHA2_ERROR",
        }
    }

    #[must_use]
    pub const fn is_device_fault(&self) -> bool {
        if matches!(
            self.device_fault,
            Some(GpuFault::Timeout | GpuFault::DeviceLost | GpuFault::DeviceHung)
        ) {
            return true;
        }
        match self.code {
            Some(code) => matches!(
                code.as_bytes(),
                b"GPU_TIMEOUT" | b"GPU_DEVICE_LOST" | b"GPU_DEVICE_HUNG"
            ),
            None => false,
        }
    }

    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        if self.cancelled {
            return true;
        }
        match self.code {
            Some(code) => matches!(code.as_bytes(), b"CANCELLED"),
            None => false,
        }
    }

    #[must_use]
    pub const fn phase(&self) -> Option<(ExportPhase, Option<u64>)> {
        self.phase
    }

    #[cfg(feature = "hwencode")]
    pub const fn take_encoder_rejected(&mut self) -> Option<u64> {
        self.encoder_rejected_frame.take()
    }
}

impl fmt::Display for HostPipelineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for HostPipelineError {}

impl From<RequestError> for HostPipelineError {
    fn from(error: RequestError) -> Self {
        Self::coded(error.code, error.message)
    }
}

impl HostError {
    /// [`HostPipelineError::already_in_place`].
    #[must_use]
    pub fn already_in_place(mut self, published: &[PathBuf]) -> Self {
        self.message.push_str(&in_place(published));
        if published.is_empty() {
            return self;
        }
        let mut details = match self.details.take() {
            Some(Value::Object(details)) => details,
            _ => Map::new(),
        };
        details.insert(OUTPUTS_IN_PLACE.to_owned(), outputs_in_place(published));
        self.with_details(Value::Object(details))
    }

    /// The outputs the request had published before it failed.
    #[must_use]
    pub fn outputs_in_place(&self) -> Vec<&str> {
        self.details
            .as_ref()
            .and_then(|details| details.get(OUTPUTS_IN_PLACE))
            .and_then(Value::as_array)
            .map(|paths| paths.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// This error answered as `code` with `message`, still naming its outputs in place.
    #[must_use]
    pub fn restated(self, code: &'static str, message: &str) -> Self {
        let message = format!("{message}{}", listed(self.outputs_in_place()));
        Self {
            code,
            message,
            ..self
        }
    }
}

const OUTPUTS_IN_PLACE: &str = "outputsInPlace";

fn outputs_in_place(published: &[PathBuf]) -> Value {
    Value::Array(
        published
            .iter()
            .map(|path| json!(crate::host::written_path(path)))
            .collect(),
    )
}

fn in_place(published: &[PathBuf]) -> String {
    listed(published.iter().map(|path| path.display().to_string()))
}

fn listed<T: AsRef<str>>(paths: impl IntoIterator<Item = T>) -> String {
    let listed = paths
        .into_iter()
        .map(|path| path.as_ref().to_owned())
        .collect::<Vec<_>>();
    if listed.is_empty() {
        return String::new();
    }
    format!("; already in place: {}", listed.join(", "))
}

impl From<HostPipelineError> for HostError {
    fn from(error: HostPipelineError) -> Self {
        Self {
            code: error.code(),
            message: error.message,
            details: (!error.details.is_empty()).then_some(Value::Object(error.details)),
            failure: None,
            evidence: error.evidence,
            source_url: error.source_url,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_media_kept_and_stage_details_without_overwriting() {
        let failure = alpha2_media::SourceFailure {
            code: "MEDIA_UNREACHABLE",
            message: "remote read timed out".to_owned(),
            url: Some(alpha2_media::SourceUrl::new(
                "https://media.example/clip.mp4?signature=secret",
                "https://media.example/clip.mp4",
            )),
            status: Some(503),
            policy: None,
            retry_after_ms: Some(1_500),
        };
        let media_only = HostPipelineError::from_source_failure(&failure);
        let kept_path = Path::new("/tmp/kept-output.mp4");
        let expected_kept = crate::host::written_path(kept_path);

        let media_and_stage = HostError::from(
            media_only
                .clone()
                .with_stage(RefusalStage::MemoryLimitReached),
        );
        assert_eq!(media_and_stage.code, "RESOURCE_LIMIT");
        assert_eq!(media_and_stage.message, "remote read timed out");
        assert_eq!(
            media_and_stage.details,
            Some(json!({
                "url": "https://media.example/clip.mp4",
                "status": 503,
                "retryAfterMs": 1_500,
                "stage": "memory-limit-reached",
            }))
        );

        let all_three = HostError::from(
            media_only
                .with_kept_path(Some(kept_path))
                .with_stage(RefusalStage::MemoryLimitReached),
        );
        assert_eq!(all_three.code, "RESOURCE_LIMIT");
        assert_eq!(all_three.message, "remote read timed out");
        assert_eq!(
            all_three.details,
            Some(json!({
                "url": "https://media.example/clip.mp4",
                "status": 503,
                "retryAfterMs": 1_500,
                "keptPath": expected_kept,
                "stage": "memory-limit-reached",
            }))
        );

        let kept_and_stage = HostError::from(
            HostPipelineError::output_publish_failed(Some(kept_path), "publish failed")
                .with_stage(RefusalStage::MachineMemory),
        );
        assert_eq!(kept_and_stage.code, "RESOURCE_LIMIT");
        assert_eq!(kept_and_stage.message, "publish failed");
        assert_eq!(
            kept_and_stage.details,
            Some(json!({
                "keptPath": expected_kept,
                "stage": "machine-memory",
            }))
        );

        let none = HostError::from(HostPipelineError::new("plain failure"));
        assert_eq!(none.code, "ALPHA2_ERROR");
        assert_eq!(none.details, None);
    }

    #[test]
    fn code_precedence_pins_all_rules() {
        let standalone = [
            "INTERNAL",
            "RESOURCE_LIMIT",
            "COPY_INELIGIBLE",
            "GPU_OUTPUT_UNAVAILABLE",
            "DECODE_STALLED",
            "ENCODE_STALLED",
            "GPU_TIMEOUT",
        ];

        for (i, higher_code) in standalone.iter().enumerate() {
            for lower_code in &standalone[i + 1..] {
                for combined in [
                    HostPipelineError::coded(higher_code, "detail").with_code(lower_code),
                    HostPipelineError::coded(lower_code, "detail").with_code(higher_code),
                ] {
                    let error = HostError::from(combined);
                    assert_eq!(error.code, *higher_code);
                    assert_eq!(error.message, "detail");
                }
            }

            for combined in [
                HostPipelineError::coded("GPU_DEVICE_LOST", "detail").with_code(higher_code),
                HostPipelineError::coded(higher_code, "detail").with_code("GPU_DEVICE_LOST"),
            ] {
                let error = HostError::from(combined);
                assert_eq!(error.code, *higher_code);
                assert_eq!(error.message, "detail");
            }
        }

        let first_code_wins = HostError::from(
            HostPipelineError::coded("GPU_DEVICE_HUNG", "detail").with_code("IO_ERROR"),
        );
        assert_eq!(first_code_wins.code, "GPU_DEVICE_HUNG");
        assert_eq!(first_code_wins.message, "detail");

        for code in PROTOCOL_CODES {
            let error = HostError::from(HostPipelineError::coded(code, "detail"));
            assert_eq!(error.code, code);
            assert_eq!(error.message, "detail");
        }

        let with_phase_and_evidence = HostPipelineError::coded("GPU_DEVICE_HUNG", "hung")
            .with_phase(ExportPhase::Render, Some(7))
            .with_phase(ExportPhase::Mux, Some(9))
            .with_evidence(Evidence::OutOfMemory)
            .with_evidence(Evidence::AllocationFailed);
        assert_eq!(
            with_phase_and_evidence.phase(),
            Some((ExportPhase::Render, Some(7)))
        );
        let converted = HostError::from(with_phase_and_evidence);
        assert_eq!(converted.code, "GPU_DEVICE_HUNG");
        assert_eq!(converted.evidence, Some(Evidence::OutOfMemory));
        assert_eq!(converted.message, "hung");

        let untagged = HostError::from(HostPipelineError::new(
            "GPU_TIMEOUT GPU_DEVICE_LOST plain text",
        ));
        assert_eq!(untagged.code, "ALPHA2_ERROR");
        assert_eq!(untagged.message, "GPU_TIMEOUT GPU_DEVICE_LOST plain text");
    }

    #[test]
    fn is_device_fault_includes_timeout_lost_and_hung() {
        assert!(HostPipelineError::gpu_timeout("wait").is_device_fault());
        assert!(HostPipelineError::coded("GPU_DEVICE_LOST", "lost").is_device_fault());
        assert!(HostPipelineError::coded("GPU_DEVICE_HUNG", "hung").is_device_fault());
        assert!(!HostPipelineError::coded("ALPHA2_ERROR", "other").is_device_fault());
        assert!(!HostPipelineError::new("GPU_DEVICE_HUNG plain text").is_device_fault());
    }
}
