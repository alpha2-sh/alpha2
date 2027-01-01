//! Decode corruption policy and source-attributed recovery reports.
use alpha2_host_media::recovery::DecodeReport;
use alpha2_media::SourceId;
use alpha2_native::{DecodeDiagnostic, DecodePolicy};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[cfg(test)]
thread_local! {
    /// Overrides `ALPHA2_DECODE_POLICY` per thread, since parallel tests share the environment.
    pub static TEST_DECODE_POLICY: std::cell::Cell<Option<DecodePolicy>> =
        const { std::cell::Cell::new(None) };
}

#[derive(Debug, Default)]
pub struct ExportDecoding {
    policy: DecodePolicy,
    report: DecodeReport,
    /// Reported after the sources.
    short_of_sessions: Mutex<Option<Value>>,
}

impl ExportDecoding {
    /// Reads `ALPHA2_DECODE_POLICY` as an export starts.
    ///
    /// # Errors
    /// The variable is set to something other than `strict` or `tolerant`.
    pub fn from_env() -> Result<Self, String> {
        #[cfg(test)]
        if let Some(policy) = TEST_DECODE_POLICY.with(std::cell::Cell::get) {
            return Ok(Self::new(policy));
        }
        DecodePolicy::from_env().map(Self::new)
    }

    pub fn new(policy: DecodePolicy) -> Self {
        Self {
            policy,
            report: DecodeReport::default(),
            short_of_sessions: Mutex::default(),
        }
    }

    pub const fn policy(&self) -> DecodePolicy {
        self.policy
    }

    pub fn note_dropped_layer(&self, source: &SourceId, dropped: &alpha2_native::DroppedLayer) {
        self.report
            .note_dropped_layer(source, dropped.code, &dropped.reason);
    }

    /// Videos past the session count reopen a decoder (and decode from a keyframe) as they come
    /// round.
    pub fn note_decoder_sessions(&self, count: crate::config::DecoderSessionCount, reopens: u64) {
        if count.sessions >= count.peak {
            return;
        }
        let entry = json!({
            "type": "decoderSessionsShort",
            "peak": count.peak,
            "decoderSessions": count.sessions,
            "limit": count.limit.as_str(),
            "reopens": reopens,
            "message": format!(
                "{} videos are read at once but {} decoder sessions fit ({}); {reopens} decoders were reopened",
                count.peak,
                count.sessions,
                count.limit.as_str(),
            ),
        });
        if let Ok(mut noted) = self.short_of_sessions.lock() {
            *noted = Some(entry);
        }
    }

    /// The same policy with its own report, for a pass that decodes again what the export's
    /// decoders report on.
    pub fn unreported(&self) -> Self {
        Self::new(self.policy)
    }

    /// `[]` when none reported anything.
    pub fn diagnostics_json(&self) -> Value {
        let short_of_sessions = self
            .short_of_sessions
            .lock()
            .ok()
            .and_then(|noted| noted.clone());
        let mut entries = self.report.entries();
        entries.extend(short_of_sessions);
        Value::Array(entries)
    }
}

// Defines `pub fn $name(decoder, source, path, decoding)`, which applies the decode policy and
// counts and emits each diagnostic against `source`.
macro_rules! configure {
    ($name:ident, $ty:ty) => {
        pub fn $name(
            mut decoder: $ty,
            source: &SourceId,
            path: &alpha2_host_media::remote::SourceLocation,
            decoding: &Arc<ExportDecoding>,
        ) -> $ty {
            decoder.set_decode_policy(decoding.policy);
            let path = path.shown();
            let source = source.clone();
            let decoding = Arc::clone(decoding);
            decoder.set_decode_reporter(move |diagnostic| {
                decoding.report.record(&source, &diagnostic);
                let mut report = match diagnostic {
                    DecodeDiagnostic::Corruption(packet) => serde_json::json!({
                        "type": "decodeCorruption", "corruptPackets": 1,
                        "stage": packet.stage, "pts": packet.pts,
                        "timeBase": packet.time_base
                    }),
                    DecodeDiagnostic::VideoGap(gap) => serde_json::json!({
                        "type": "decodeVideoGap", "previousPts": gap.previous_pts,
                        "recoveredPts": gap.recovered_pts, "timeBase": gap.time_base
                    }),
                    DecodeDiagnostic::AudioGap(gap) => serde_json::json!({
                        "type": "decodeAudioConcealment", "reason": gap.reason,
                        "startSample": gap.start_sample, "endSample": gap.end_sample,
                        "samples": gap.end_sample - gap.start_sample, "sampleRate": gap.sample_rate
                    }),
                    DecodeDiagnostic::AudioOverlap(overlap) => serde_json::json!({
                        "type": "decodeAudioOverlap", "startSample": overlap.start_sample,
                        "endSample": overlap.end_sample,
                        "samples": overlap.end_sample - overlap.start_sample,
                        "sampleRate": overlap.sample_rate
                    }),
                };
                report["source"] = serde_json::json!(path);
                report["sourceId"] = serde_json::json!(source.as_str());
                alpha2_os::diagnostic!("{report}");
            });
            decoder
        }
    };
}
configure!(audio, alpha2_native::NativeAudioDecoder);
configure!(video, alpha2_native::NativeDecoder);
configure!(export, alpha2_native::NativeExportDecoder);
