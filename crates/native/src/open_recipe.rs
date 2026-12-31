//! What a video decoder's codec context is opened from.

use crate::convert::{adapter_error, reject_unused_decode_options, video_decoder_options};
use crate::video_frame::{HardwareDecodeFallback, HardwareOpenError};
use alpha2_media::DecodeError;
use rsmpeg::avcodec::{AVCodecContext, AVCodecParameters, AVCodecRef, AVPacket};
use rsmpeg::avutil::AVRational;
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
use {
    alpha2_host_media::parameter_sets::{ParameterSetCodec, leading_crop, packet_leading_crop},
    rsmpeg::{avutil::AVHWDeviceContext, ffi},
};

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
pub(crate) struct HardwareRecipe {
    pub device: AVHWDeviceContext,
    pub pixel_format: ffi::AVPixelFormat,
    pub backend: &'static str,
    pub keeps_leading_crop: bool,
    pub get_format: unsafe extern "C" fn(
        *mut ffi::AVCodecContext,
        *const ffi::AVPixelFormat,
    ) -> ffi::AVPixelFormat,
}

pub(crate) struct OpenRecipe {
    pub codec: AVCodecRef<'static>,
    pub parameters: AVCodecParameters,
    pub time_base: AVRational,
    pub threads: i64,
    pub has_later_entry: bool,
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    pub hardware: Option<HardwareRecipe>,
}

impl OpenRecipe {
    pub(crate) fn record(&self) -> Vec<u8> {
        alpha2_ffmpeg_bridge::codec_parameters_extradata(&self.parameters)
    }

    pub(crate) fn open_with(
        &mut self,
        record: &[u8],
    ) -> Result<AVCodecContext, (HardwareDecodeFallback, DecodeError)> {
        let previous = self.parameters.clone();
        let opened = self.set_record_and_open(record);
        if opened.is_ok() {
            self.has_later_entry = true;
        } else {
            self.parameters = previous;
        }
        opened
    }

    fn set_record_and_open(
        &mut self,
        record: &[u8],
    ) -> Result<AVCodecContext, (HardwareDecodeFallback, DecodeError)> {
        let failed = |error| (HardwareDecodeFallback::DecoderOpenFailed, error);
        alpha2_ffmpeg_bridge::set_codec_parameters_extradata(&mut self.parameters, record)
            .map_err(|error| failed(adapter_error(error)))?;
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        self.check_leading_crop()
            .map_err(|refused| (refused.reason, refused.source))?;
        self.open().map_err(|error| failed(refused_entry(&error)))
    }

    pub(crate) fn open(&self) -> Result<AVCodecContext, DecodeError> {
        let mut decoder = AVCodecContext::new(&self.codec);
        decoder
            .apply_codecpar(&self.parameters)
            .map_err(adapter_error)?;
        decoder.set_pkt_timebase(self.time_base);
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        if let Some(hardware) = &self.hardware {
            decoder.set_get_format(Some(hardware.get_format));
            decoder.set_hw_device_ctx(hardware.device.clone());
        }
        let unused = alpha2_ffmpeg_bridge::open_codec_context(
            &mut decoder,
            video_decoder_options(self.threads),
        )
        .map_err(adapter_error)?;
        reject_unused_decode_options(unused)?;
        Ok(decoder)
    }

    /// Refuses a stream whose SPS crops its left or top edge on a backend whose surfaces lose that
    /// crop ([`crate::video_frame::HardwareDecoderSpec::keeps_leading_crop`]). An unreadable SPS is
    /// not refused.
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    pub(crate) fn check_leading_crop(&self) -> Result<(), HardwareOpenError> {
        self.check_crop(|codec| leading_crop(codec, &self.record()))
    }

    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )),
        expect(
            clippy::unused_self,
            reason = "only hardware builds have a hardware recipe"
        )
    )]
    pub(crate) fn packet_refusal(&self, packet: &AVPacket) -> Option<HardwareOpenError> {
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        return self
            .check_crop(|codec| {
                let data = alpha2_ffmpeg_bridge::packet_bytes(packet);
                packet_leading_crop(codec, &self.record(), &data)
            })
            .err();
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )))]
        {
            let _ = packet;
            None
        }
    }

    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    fn check_crop(
        &self,
        leading_crop: impl FnOnce(ParameterSetCodec) -> Option<(u32, u32)>,
    ) -> Result<(), HardwareOpenError> {
        let Some(hardware) = &self.hardware else {
            return Ok(());
        };
        let codec = match self.parameters.codec_id {
            ffi::AV_CODEC_ID_H264 => ParameterSetCodec::H264,
            ffi::AV_CODEC_ID_HEVC => ParameterSetCodec::Hevc,
            _ => return Ok(()),
        };
        if hardware.keeps_leading_crop {
            return Ok(());
        }
        match leading_crop(codec) {
            Some((left, top)) if left > 0 || top > 0 => Err(HardwareOpenError::new(
                HardwareDecodeFallback::UnsupportedCrop,
                DecodeError::Unsupported(format!(
                    "{} decode does not show a picture cropped {left} columns from the left and {top} rows from the top",
                    hardware.backend
                )),
            )),
            _ => Ok(()),
        }
    }

    #[cfg_attr(
        not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        )),
        expect(
            clippy::unused_self,
            reason = "only hardware builds have a hardware recipe"
        )
    )]
    pub(crate) fn later_entry_awaits_hardware_format(&self, decoder: &AVCodecContext) -> bool {
        #[cfg(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            feature = "hwdecode"
        ))]
        if let Some(hardware) = &self.hardware {
            return self.has_later_entry && decoder.pix_fmt != hardware.pixel_format;
        }
        let _ = decoder;
        false
    }
}

pub(crate) fn refused_entry(error: &impl std::fmt::Display) -> DecodeError {
    DecodeError::Unsupported(format!(
        "the decoder does not take the settings the video changes to: {error}"
    ))
}
