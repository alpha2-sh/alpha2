//! `FFmpeg` error classification for the host-core decode recovery.
pub(crate) use alpha2_host_media::recovery::*;

use crate::convert::adapter_error;
use alpha2_media::DecodeError;
use rsmpeg::{error::RsmpegError, ffi};

/// `FFmpeg`'s timestamp, or `None` for `AV_NOPTS_VALUE`.
pub(crate) fn pts(raw: i64) -> Option<i64> {
    (raw != ffi::AV_NOPTS_VALUE).then_some(raw)
}

/// A time base as [`Recovery`] takes it.
pub(crate) fn time_base(base: rsmpeg::avutil::AVRational) -> (i32, i32) {
    (base.num, base.den)
}

const OUT_OF_MEMORY: i32 = ffi::AVERROR(ffi::ENOMEM);

/// [`Recovery`] fed `FFmpeg` errors.
pub(crate) trait FfmpegRecovery {
    /// Records `error` at `stage` as damage when it counts as damage, else returns it as fatal.
    fn error(
        &mut self,
        error: RsmpegError,
        stage: &'static str,
        pts: Option<i64>,
    ) -> Result<(), DecodeError>;

    /// [`Self::error`] for what the video decoder of `codec` answered.
    fn video_decoder_error(
        &mut self,
        codec: ffi::AVCodecID,
        error: RsmpegError,
        stage: &'static str,
        pts: Option<i64>,
    ) -> Result<(), DecodeError>;

    /// `error` as fatal unless it counts as damage, which it leaves for the caller to report.
    fn unless_damage(&self, error: RsmpegError) -> Result<(), DecodeError>;
}

impl FfmpegRecovery for Recovery {
    fn error(
        &mut self,
        error: RsmpegError,
        stage: &'static str,
        at: Option<i64>,
    ) -> Result<(), DecodeError> {
        self.unless_damage(error)?;
        self.corrupt(stage, at.and_then(pts))
    }

    fn video_decoder_error(
        &mut self,
        codec: ffi::AVCodecID,
        error: RsmpegError,
        stage: &'static str,
        at: Option<i64>,
    ) -> Result<(), DecodeError> {
        // libdav1d answers ENOMEM for some damaged pictures.
        let maybe_damaged =
            codec == ffi::AV_CODEC_ID_AV1 && error.raw_error() == Some(OUT_OF_MEMORY);
        if maybe_damaged && self.counts_as_damage(DecodeFailure::MaybeDamaged) {
            return self.corrupt(stage, at.and_then(pts));
        }
        self.error(error, stage, at)
    }

    fn unless_damage(&self, error: RsmpegError) -> Result<(), DecodeError> {
        let failure = match error.raw_error() {
            Some(ffi::AVERROR_INVALIDDATA) => DecodeFailure::InvalidData,
            // Hardware sessions report an undecodable picture with the hwaccel's error, never
            // INVALIDDATA (`VideoToolbox`: AVERROR_UNKNOWN; Vulkan, D3D12: AVERROR_EXTERNAL).
            Some(ffi::AVERROR_UNKNOWN | ffi::AVERROR_EXTERNAL) => DecodeFailure::HardwarePicture,
            _ => DecodeFailure::Other,
        };
        if self.counts_as_damage(failure) {
            Ok(())
        } else {
            Err(adapter_error(error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_errors_are_classified_before_recovery() {
        let base = (1, 30);
        for code in [ffi::AVERROR_UNKNOWN, ffi::AVERROR_EXTERNAL] {
            let mut tolerant = Recovery::hardware(base);
            tolerant.policy = DecodePolicy::Tolerant;
            assert!(
                tolerant
                    .error(RsmpegError::AVError(code), "video send", Some(3))
                    .is_ok()
            );
            assert_eq!(tolerant.diagnostics.corrupt_packets.len(), 1);
            assert!(
                Recovery::hardware(base)
                    .error(RsmpegError::AVError(code), "video send", None)
                    .is_err()
            );
        }
        let mut software = Recovery::new(base);
        software.policy = DecodePolicy::Tolerant;
        assert!(
            software
                .error(
                    RsmpegError::AVError(ffi::AVERROR_INVALIDDATA),
                    "send",
                    Some(ffi::AV_NOPTS_VALUE)
                )
                .is_ok()
        );
        assert_eq!(software.diagnostics.corrupt_packets[0].pts, None);
        assert!(
            software
                .error(RsmpegError::AVError(OUT_OF_MEMORY), "send", None)
                .is_err()
        );
    }

    #[test]
    fn an_av1_decoder_without_memory_counts_as_damage_when_tolerant() {
        let no_memory = || RsmpegError::AVError(OUT_OF_MEMORY);
        let recovery = |policy, hardware| {
            let mut recovery = Recovery::new((1, 30));
            recovery.policy = policy;
            recovery.set_hardware(hardware);
            recovery
        };
        let (av1, h264) = (ffi::AV_CODEC_ID_AV1, ffi::AV_CODEC_ID_H264);
        let mut tolerant = recovery(DecodePolicy::Tolerant, false);
        for _ in 0..32 {
            tolerant
                .video_decoder_error(av1, no_memory(), "video send", Some(3))
                .expect("recorded");
        }
        assert_eq!(tolerant.diagnostics.corrupt_packets.len(), 32);
        assert!(
            tolerant
                .video_decoder_error(av1, no_memory(), "video send", Some(3))
                .is_err(),
            "a machine without memory ends the decode"
        );
        for (codec, policy, hardware) in [
            (av1, DecodePolicy::Strict, false),
            (av1, DecodePolicy::Tolerant, true),
            (h264, DecodePolicy::Strict, false),
            (h264, DecodePolicy::Tolerant, false),
        ] {
            let mut recovery = recovery(policy, hardware);
            let error = recovery
                .video_decoder_error(codec, no_memory(), "video send", None)
                .expect_err("fatal");
            assert!(matches!(error, DecodeError::Adapter(_)), "{error:?}");
            assert_eq!(recovery.diagnostics.corrupt_packets.len(), 0);
        }
    }
}
