//! What a video decoder's codec context is opened from.

use crate::convert::{adapter_error, reject_unused_decode_options, video_decoder_options};
use alpha2_media::DecodeError;
use rsmpeg::avcodec::{AVCodecContext, AVCodecParameters, AVCodecRef};
use rsmpeg::avutil::AVRational;
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
use rsmpeg::{avutil::AVHWDeviceContext, ffi};

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
pub(crate) struct HardwareRecipe {
    pub device: AVHWDeviceContext,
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
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    pub hardware: Option<HardwareRecipe>,
}

impl OpenRecipe {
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
}
