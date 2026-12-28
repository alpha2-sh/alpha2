//! The errors every call returns, by the engine's error codes.

use alpha2_media::{DecodeError, EncodeError, EncoderRefusal};

/// One encoder that would not encode, and why.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct EncoderRefusalRecord {
    /// The encoder's name.
    pub encoder: String,
    /// Whether it runs on dedicated hardware.
    pub hardware_accelerated: bool,
    /// The failure class: `absent`, `busy`, `unsuitable` or `unknown`.
    pub kind: String,
    /// What it reported.
    pub reason: String,
}

impl From<&EncoderRefusal> for EncoderRefusalRecord {
    fn from(refusal: &EncoderRefusal) -> Self {
        Self {
            encoder: refusal.encoder.clone(),
            hardware_accelerated: refusal.hardware_accelerated,
            kind: refusal.kind.as_str().to_owned(),
            reason: refusal.reason.clone(),
        }
    }
}

/// Why a call failed, with a code; the package READMEs list the codes.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum Alpha2Error {
    /// The request or project is invalid (`INVALID_INPUT`).
    #[error("invalid input:\n{}", problems.join("\n"))]
    InvalidInput {
        /// One line per problem.
        problems: Vec<String>,
    },
    /// The project's media is not ready (`CONFORM_FAILED`).
    #[error("{reason}")]
    ConformFailed {
        /// What blocks the export.
        reason: String,
        /// The conform report, as JSON.
        report_json: String,
    },
    /// This device or build cannot do what was asked (`INVALID_INPUT`).
    #[error("{reason}")]
    Unsupported {
        /// What is missing.
        reason: String,
    },
    /// No encoder here would encode the requested codec (`ENCODER_BUSY` or `ENCODE_ERROR`).
    #[error("{reason}")]
    EncodersRefused {
        /// The summary.
        reason: String,
        /// Each encoder tried, in order.
        refusals: Vec<EncoderRefusalRecord>,
    },
    /// The GPU device could not be created (`GPU_INIT_FAILED`).
    #[error("{reason}")]
    GpuInitFailed {
        /// The cause.
        reason: String,
    },
    /// The output was encoded but could not be moved to its path (`OUTPUT_PUBLISH_FAILED`).
    #[error("{reason}")]
    OutputPublishFailed {
        /// The target, the step that failed and the operating system's error.
        reason: String,
        /// Where the finished file was kept beside the output, if it was; the caller owns it.
        kept_path: Option<String>,
    },
    /// An edit operation refused (`INVALID_INPUT`).
    #[error("{reason}")]
    EditRefused {
        /// Why, in snake case: `invalid_project`, `invalid_request`, `unknown_data`,
        /// `wrong_kind`, `unknown_target`, `empty_target`, `missing_anchor`, `invalid_range`,
        /// `nothing_to_bake`, `correction_not_bakeable`, `unbounded_parameter`, `no_single_reader`,
        /// `matte_source`, `read_through`, `in_transition`, `in_fade`, `too_many_clips`,
        /// `too_many_cues` or `result_too_large`.
        refusal: String,
        /// What went wrong.
        reason: String,
    },
    /// The call was cancelled (`CANCELLED`).
    #[error("alpha2 operation was cancelled")]
    Aborted,
    /// Any other failure, with its protocol code (`ENCODE_ERROR`, `IO_ERROR`, `ALPHA2_ERROR`, ...).
    #[error("{reason}")]
    Failed {
        /// The engine's error code.
        code: String,
        /// The cause.
        reason: String,
        /// What a caller reads besides the code, as a JSON object: for `PLUGIN_RESOURCE_INVALID`
        /// `{ "slot", "reason" }`; `None` when the failure has none.
        details: Option<String>,
    },
}

impl Alpha2Error {
    /// The engine's error code.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::InvalidInput { .. } | Self::EditRefused { .. } | Self::Unsupported { .. } => {
                "INVALID_INPUT"
            }
            Self::ConformFailed { .. } => "CONFORM_FAILED",
            Self::EncodersRefused { refusals, .. } => {
                if refusals.iter().any(|refusal| refusal.kind == "busy") {
                    "ENCODER_BUSY"
                } else {
                    "ENCODE_ERROR"
                }
            }
            Self::GpuInitFailed { .. } => "GPU_INIT_FAILED",
            Self::OutputPublishFailed { .. } => "OUTPUT_PUBLISH_FAILED",
            Self::Aborted => "CANCELLED",
            Self::Failed { code, .. } => code,
        }
    }

    pub(crate) fn invalid(problem: impl Into<String>) -> Self {
        Self::InvalidInput {
            problems: vec![problem.into()],
        }
    }
}

const fn gpu_fault_code(fault: alpha2_media::GpuFault) -> Option<&'static str> {
    match fault {
        alpha2_media::GpuFault::Timeout => Some("GPU_TIMEOUT"),
        alpha2_media::GpuFault::DeviceLost => Some("GPU_DEVICE_LOST"),
        alpha2_media::GpuFault::DeviceHung => Some("GPU_DEVICE_HUNG"),
        _ => None,
    }
}

impl From<DecodeError> for Alpha2Error {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::Cancelled => Self::Aborted,
            DecodeError::Unsupported(reason) => Self::Unsupported { reason },
            DecodeError::OutOfRange => Self::invalid(DecodeError::OutOfRange.to_string()),
            DecodeError::Damaged(reason) => Self::Failed {
                details: None,
                code: "MEDIA_DAMAGED".into(),
                reason,
            },
            DecodeError::Source(failure) => Self::Failed {
                details: None,
                code: failure.code.into(),
                reason: failure.message,
            },
            DecodeError::Gpu { fault, message } => Self::Failed {
                details: None,
                code: gpu_fault_code(fault).unwrap_or("ALPHA2_ERROR").into(),
                reason: message,
            },
            error => Self::Failed {
                details: None,
                code: "ALPHA2_ERROR".into(),
                reason: error.to_string(),
            },
        }
    }
}

impl From<EncodeError> for Alpha2Error {
    fn from(error: EncodeError) -> Self {
        match error {
            EncodeError::Cancelled => Self::Aborted,
            EncodeError::EncodersRefused { message, refusals } => Self::EncodersRefused {
                reason: message,
                refusals: refusals.iter().map(EncoderRefusalRecord::from).collect(),
            },
            EncodeError::Publish { message, kept } => Self::OutputPublishFailed {
                reason: message,
                kept_path: kept.map(|path| path.to_string_lossy().into_owned()),
            },
            EncodeError::OutputInUse(reason) => Self::Failed {
                details: None,
                code: "OUTPUT_IN_USE".into(),
                reason,
            },
            EncodeError::Output(reason) => Self::Failed {
                details: None,
                code: "IO_ERROR".into(),
                reason,
            },
            EncodeError::Gpu { fault, message } => Self::Failed {
                details: None,
                code: gpu_fault_code(fault).unwrap_or("ENCODE_ERROR").into(),
                reason: message,
            },
            error => Self::Failed {
                details: None,
                code: "ENCODE_ERROR".into(),
                reason: error.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    use std::path::Path;

    use alpha2_media::{GpuFault, OpenFailureKind, SourceFailure};
    use serde_json::Value;

    use super::*;

    fn allowed_codes() -> (BTreeSet<String>, BTreeSet<String>) {
        let table: Value =
            serde_json::from_str(include_str!("../../../tests/cases/failure-classes.json"))
                .expect("tests/cases/failure-classes.json");
        let protocol = table["protocol"]
            .as_object()
            .expect("protocol codes")
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        let node = table["node"].as_object().expect("node codes");
        assert!(
            node.contains_key("PROGRESS_CALLBACK_FAILED"),
            "PROGRESS_CALLBACK_FAILED must exist in failure-classes.json"
        );
        let mut allowed = protocol.clone();
        allowed.insert("PROGRESS_CALLBACK_FAILED".to_owned());
        (protocol, allowed)
    }

    fn assert_protocol_codes(samples: &[(Alpha2Error, &str)]) {
        let (protocol, _) = allowed_codes();
        for (error, expected) in samples {
            assert_eq!(error.code(), *expected, "{error:?}");
            assert!(
                protocol.contains(error.code()),
                "{} is not in failure-classes.json protocol codes",
                error.code()
            );
        }
    }

    #[test]
    fn every_alpha2_error_variant_uses_a_canonical_protocol_code() {
        assert_protocol_codes(&[
            (
                Alpha2Error::InvalidInput {
                    problems: vec!["bad".into()],
                },
                "INVALID_INPUT",
            ),
            (
                Alpha2Error::EditRefused {
                    refusal: "empty_target".into(),
                    reason: "empty".into(),
                },
                "INVALID_INPUT",
            ),
            (
                Alpha2Error::ConformFailed {
                    reason: "not ready".into(),
                    report_json: "{}".into(),
                },
                "CONFORM_FAILED",
            ),
            (
                Alpha2Error::Unsupported {
                    reason: "no decoder".into(),
                },
                "INVALID_INPUT",
            ),
            (
                Alpha2Error::EncodersRefused {
                    reason: "busy".into(),
                    refusals: vec![EncoderRefusalRecord {
                        encoder: "hw".into(),
                        hardware_accelerated: true,
                        kind: "busy".into(),
                        reason: "in use".into(),
                    }],
                },
                "ENCODER_BUSY",
            ),
            (
                Alpha2Error::EncodersRefused {
                    reason: "none".into(),
                    refusals: vec![EncoderRefusalRecord {
                        encoder: "sw".into(),
                        hardware_accelerated: false,
                        kind: "absent".into(),
                        reason: "missing".into(),
                    }],
                },
                "ENCODE_ERROR",
            ),
            (
                Alpha2Error::GpuInitFailed {
                    reason: "no adapter".into(),
                },
                "GPU_INIT_FAILED",
            ),
            (
                Alpha2Error::OutputPublishFailed {
                    reason: "rename failed".into(),
                    kept_path: None,
                },
                "OUTPUT_PUBLISH_FAILED",
            ),
            (Alpha2Error::Aborted, "CANCELLED"),
        ]);
    }

    #[test]
    fn decode_and_encode_conversions_use_canonical_protocol_codes() {
        assert_protocol_codes(&[
            (Alpha2Error::from(DecodeError::Cancelled), "CANCELLED"),
            (
                Alpha2Error::from(DecodeError::Unsupported("codec".into())),
                "INVALID_INPUT",
            ),
            (Alpha2Error::from(DecodeError::OutOfRange), "INVALID_INPUT"),
            (
                Alpha2Error::from(DecodeError::Adapter("corrupt".into())),
                "ALPHA2_ERROR",
            ),
            (
                Alpha2Error::from(DecodeError::Damaged("corrupt".into())),
                "MEDIA_DAMAGED",
            ),
            (
                Alpha2Error::from(DecodeError::Gpu {
                    fault: GpuFault::Timeout,
                    message: "timeout".into(),
                }),
                "GPU_TIMEOUT",
            ),
            (
                Alpha2Error::from(DecodeError::Gpu {
                    fault: GpuFault::DeviceLost,
                    message: "lost".into(),
                }),
                "GPU_DEVICE_LOST",
            ),
            (
                Alpha2Error::from(DecodeError::Source(SourceFailure {
                    code: "MEDIA_UNREACHABLE",
                    message: "offline".into(),
                    url: None,
                    status: None,
                    retry_after_ms: None,
                    policy: None,
                })),
                "MEDIA_UNREACHABLE",
            ),
            (Alpha2Error::from(EncodeError::Cancelled), "CANCELLED"),
            (
                Alpha2Error::from(EncodeError::Output("disk full".into())),
                "IO_ERROR",
            ),
            (
                Alpha2Error::from(EncodeError::OutputInUse("locked".into())),
                "OUTPUT_IN_USE",
            ),
            (
                Alpha2Error::from(EncodeError::Adapter("encoder".into())),
                "ENCODE_ERROR",
            ),
            (
                Alpha2Error::from(EncodeError::Gpu {
                    fault: GpuFault::DeviceHung,
                    message: "hung".into(),
                }),
                "GPU_DEVICE_HUNG",
            ),
            (
                Alpha2Error::from(EncodeError::EncodersRefused {
                    message: "busy".into(),
                    refusals: vec![EncoderRefusal {
                        encoder: "hw".into(),
                        hardware_accelerated: true,
                        kind: OpenFailureKind::Busy,
                        reason: "busy".into(),
                    }],
                }),
                "ENCODER_BUSY",
            ),
        ]);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn extract_quoted_after(line: &str, needle: &str) -> Option<String> {
        let rest = line.split_once(needle)?.1.trim_start();
        let rest = rest.strip_prefix('"')?;
        let end = rest.find('"')?;
        Some(rest[..end].to_owned())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn strip_trailing_mod_tests(text: &str) -> &str {
        let mut offset = 0;
        let mut prev_cfg_test = false;
        let mut cfg_offset = 0;
        for line in text.split_inclusive('\n') {
            let trimmed = line.trim();
            if line.starts_with("#[cfg(") && line.contains("test") {
                prev_cfg_test = true;
                cfg_offset = offset;
            } else if prev_cfg_test
                && !line.starts_with(char::is_whitespace)
                && (trimmed.starts_with("mod tests {")
                    || trimmed.starts_with("pub(crate) mod tests {")
                    || trimmed.starts_with("pub mod tests {"))
            {
                return &text[..cfg_offset];
            } else if !trimmed.starts_with("#[") {
                prev_cfg_test = false;
            }
            offset += line.len();
        }
        text
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn every_error_code_literal_in_mobile_source_exists_in_failure_classes() {
        let (_, allowed) = allowed_codes();
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = BTreeSet::new();
        for entry in std::fs::read_dir(&src_dir).expect("read crates/mobile/src") {
            let path = entry.expect("entry").path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if file_name.ends_with("_tests.rs") || file_name == "extract_cases.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read source");
            let code_body = strip_trailing_mod_tests(&text);
            let lines = code_body.lines().collect::<Vec<_>>();
            for (index, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                for needle in ["code: ", "failed(", "with_code("] {
                    if let Some(code) = extract_quoted_after(trimmed, needle)
                        && !code.is_empty()
                        && code
                            .chars()
                            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
                    {
                        found.insert((
                            path.file_name().unwrap().to_string_lossy().into_owned(),
                            index + 1,
                            code,
                        ));
                    }
                }
                if (trimmed.ends_with("failed(") || trimmed.ends_with("with_code("))
                    && let Some(next) = lines.get(index + 1)
                {
                    let next = next.trim();
                    if let Some(rest) = next.strip_prefix('"')
                        && let Some(end) = rest.find('"')
                    {
                        let code = &rest[..end];
                        if !code.is_empty()
                            && code.chars().all(|ch| {
                                ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'
                            })
                        {
                            found.insert((
                                path.file_name().unwrap().to_string_lossy().into_owned(),
                                index + 2,
                                code.to_owned(),
                            ));
                        }
                    }
                }
            }
        }
        assert!(!found.is_empty(), "expected error code literals in mobile");
        for (file, line, code) in found {
            assert!(
                allowed.contains(&code),
                "{file}:{line}: error code `{code}` is not in tests/cases/failure-classes.json"
            );
        }
    }
}
