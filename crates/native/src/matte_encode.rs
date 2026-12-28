//! Transactional full-range `luma8` matte MP4 encode sink.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use alpha2_ffmpeg_bridge::{EncoderContext, OutputFile, Yuv420pFrameBuffer};
use alpha2_media::{
    BitrateMode, CancelToken, ColorMatrix, ColorMetadata, ColorPrimaries, ColorRange, Container,
    DynamicRange, EncodeError, PixelLayout, TransferFunction, VideoRateControl,
};
use alpha2_time::{FrameRate, MediaTime};
use rsmpeg::avcodec::{AVCodec, AVCodecContext};
use rsmpeg::avutil::{AVRational, av_rescale_q, ra};
use rsmpeg::error::RsmpegError;
use rsmpeg::ffi;
use sha2::{Digest, Sha256};

use crate::capabilities::{NativeVideoCodec, VideoEncoderOpenRequest, open_video_encoder};
use crate::convert::{
    codec_thread_budget, color_options, encode_adapter_error, encode_adapter_error_at,
    muxer_header_options, reject_unused_encode_options, set_encoder_option, tick_base,
    vp9_tile_columns_log2,
};
use crate::encode::{EncodeStageTimings, beat_encode_call, timed};
use crate::partial::{OutputTarget, PartialOutput, PublishReport, SeekNeed};
use crate::video_backend::{TaggedVideoEncoder, VideoEncoderBackend, VideoReceiveError};
use crate::video_encode::{VideoDisplay, VideoEncodeConfig, describe_output_stream};

/// Color metadata for full-range grayscale matte videos (BT.709, full range `0..=255`).
pub const MATTE_COLOR: ColorMetadata = ColorMetadata {
    primaries: ColorPrimaries::Bt709,
    transfer: TransferFunction::Bt709,
    matrix: ColorMatrix::Bt709,
    range: ColorRange::Full,
    dynamic_range: DynamicRange::Sdr,
};

const MATTE_GOP_SIZE: i32 = 15;
const MATTE_VP9_CRF: &str = "10";
const MATTE_FALLBACK_QUANTIZER: u32 = 12;
const MATTE_FALLBACK_BITRATE: u64 = 4_000_000;
const HASH_CHUNK_BYTES: usize = 1 << 20;

/// Configuration for encoding a full-range `luma8` matte MP4 video.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MatteEncodeConfig {
    /// Encoded frame width in pixels; must be non-zero and even for 4:2:0 storage.
    pub width: u32,
    /// Encoded frame height in pixels; must be non-zero and even for 4:2:0 storage.
    pub height: u32,
    /// Nominal frame rate recorded in the stream header.
    pub frame_rate: FrameRate,
}

/// Byte length, SHA-256 digest, and frame count of a sealed partial file before publish.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SealedFileReport {
    /// Final file length in bytes.
    pub bytes: u64,
    /// Lowercase hex SHA-256 of the finalized file.
    pub sha256: String,
    /// Video frames or audio sample frames written.
    pub frames: u64,
}

/// Metadata reported when a transactional media sink finishes and publishes its output file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedFileReport {
    /// Final file length in bytes.
    pub bytes: u64,
    /// Lowercase hex SHA-256 of the finalized file.
    pub sha256: String,
    /// Video frames or audio sample frames written.
    pub frames: u64,
    /// How the finished file was published.
    pub publish: PublishReport,
}

/// Transactional full-range `luma8` matte MP4 video sink.
///
/// Writes `luma8` (`0..=255`) frames into full-range `YUV420P` (`Y = luma8`, `U = 128`, `V = 128`)
/// tagged with `AVCOL_RANGE_JPEG` and BT.709 color metadata into a sibling partial file, removing
/// the partial output on cancellation, error, or drop.
pub struct NativeMatteEncodeSink {
    output: Option<OutputFile>,
    partial: PartialOutput,
    published: Option<PublishReport>,
    encoder: TaggedVideoEncoder,
    encoder_name: String,
    codec_name: &'static str,
    stream_index: i32,
    encoder_time_base: AVRational,
    frame_units: i64,
    stream_time_base: AVRational,
    frame_buffer: Yuv420pFrameBuffer,
    width: usize,
    height: usize,
    last_pts: Option<i64>,
    frames_written: u64,
    complete: bool,
    stages: EncodeStageTimings,
}

fn matte_size(config: MatteEncodeConfig) -> Result<(i32, i32), EncodeError> {
    if config.width == 0
        || config.height == 0
        || !config.width.is_multiple_of(2)
        || !config.height.is_multiple_of(2)
    {
        return Err(EncodeError::Adapter(format!(
            "a {}x{} matte output is refused: 4:2:0 video needs an even, non-zero width and height",
            config.width, config.height
        )));
    }
    if !alpha2_media::frame_size_supported(config.width, config.height) {
        return Err(EncodeError::Adapter(format!(
            "a {}x{} matte output exceeds the maximum supported frame size",
            config.width, config.height
        )));
    }
    let width = i32::try_from(config.width)
        .map_err(|_| EncodeError::Adapter("matte width is out of range".into()))?;
    let height = i32::try_from(config.height)
        .map_err(|_| EncodeError::Adapter("matte height is out of range".into()))?;
    Ok((width, height))
}

impl NativeMatteEncodeSink {
    /// Opens a transactional full-range matte MP4 sink targeting `path`.
    ///
    /// # Errors
    /// Returns an error for odd or unsupported dimensions, unavailable encoders, or I/O failures.
    pub fn create(
        path: impl Into<OutputTarget>,
        config: MatteEncodeConfig,
    ) -> Result<Self, EncodeError> {
        matte_size(config)?;
        let partial = PartialOutput::claim(&path.into(), SeekNeed::Required)?;
        Self::create_claimed(partial, config)
    }

    /// [`Self::create`] into a partial output the caller claimed with [`SeekNeed::Required`]; a
    /// refused size drops the claim, which removes its partial file.
    ///
    /// # Errors
    /// As [`Self::create`], without the claim's.
    pub fn create_claimed(
        partial: PartialOutput,
        config: MatteEncodeConfig,
    ) -> Result<Self, EncodeError> {
        let (width_i32, height_i32) = matte_size(config)?;
        let mut output = crate::partial::open_muxer(&partial, Container::Mp4)?;
        let global_header =
            output.oformat().flags & i32::try_from(ffi::AVFMT_GLOBALHEADER).unwrap_or(0) != 0;

        let (encoder, encoder_name, codec_name) =
            open_matte_encoder(config, width_i32, height_i32, global_header)?;
        let encoder_time_base = encoder.time_base();
        let stream_index;
        {
            let mut stream = output.new_stream();
            stream.set_time_base(encoder_time_base);
            stream.set_codecpar(encoder.codec_parameters());
            describe_output_stream(
                &mut stream,
                encoder.codec_id(),
                VideoDisplay::default(),
                Container::Mp4,
            )?;
            stream_index = stream.index;
        }
        output
            .write_header(&mut muxer_header_options(Container::Mp4))
            .map_err(encode_adapter_error)?;
        let stream_time_base =
            output.streams()[usize::try_from(stream_index).unwrap_or(0)].time_base;
        let frame_buffer =
            Yuv420pFrameBuffer::new(width_i32, height_i32).map_err(encode_adapter_error)?;

        Ok(Self {
            output: Some(output),
            partial,
            published: None,
            encoder,
            encoder_name,
            codec_name,
            stream_index,
            encoder_time_base,
            frame_units: crate::mux::frame_units(config.frame_rate, encoder_time_base),
            stream_time_base,
            frame_buffer,
            width: config.width as usize,
            height: config.height as usize,
            last_pts: None,
            frames_written: 0,
            complete: false,
            stages: EncodeStageTimings::default(),
        })
    }

    /// Concrete encoder name opened for this sink.
    #[must_use]
    pub fn encoder_name(&self) -> &str {
        &self.encoder_name
    }

    /// Canonical codec name (`"vp9"`, `"h264"`, or `"av1"`) opened for this sink.
    #[must_use]
    pub const fn codec_name(&self) -> &'static str {
        self.codec_name
    }

    /// Matte frames written so far.
    #[must_use]
    pub const fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// How the finished file was published; `None` until [`Self::finish`] succeeds.
    #[must_use]
    pub fn publish_report(&self) -> Option<PublishReport> {
        self.published
    }

    /// Encodes one full-range `luma8` frame at presentation timestamp `pts`.
    ///
    /// # Errors
    /// Returns an error on cancellation, mismatched byte count, non-monotonic timestamp, or codec
    /// failure.
    pub fn write_luma8(
        &mut self,
        pts: MediaTime,
        luma: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        if cancel.is_cancelled() {
            return Err(crate::partial::cancelled_after_discard(self.abort()));
        }
        let expected = self
            .width
            .checked_mul(self.height)
            .ok_or_else(|| EncodeError::Adapter("matte dimensions overflow".into()))?;
        if luma.len() != expected {
            return Err(EncodeError::Adapter(format!(
                "matte frame has {} bytes, expected {expected}",
                luma.len()
            )));
        }
        let pts_tb = av_rescale_q(pts.ticks(), tick_base(), self.encoder_time_base);
        if self.last_pts.is_some_and(|previous| pts_tb <= previous) {
            return Err(EncodeError::InvalidTimestamp);
        }
        {
            let planes = self
                .frame_buffer
                .begin_write()
                .map_err(encode_adapter_error)?;
            for row in 0..self.height {
                let src = &luma[row * self.width..(row + 1) * self.width];
                let dst = &mut planes.y[row * planes.y_stride..row * planes.y_stride + self.width];
                dst.copy_from_slice(src);
            }
            planes.u.fill(128);
            planes.v.fill(128);
        }
        self.frame_buffer
            .set_presentation(pts_tb, self.encoder_time_base);
        timed(&mut self.stages.video_send_frame, || {
            self.encoder.send_frame(Some(self.frame_buffer.frame()))
        })
        .map_err(|error| {
            self.partial.explain(encode_adapter_error_at(
                "matte encoder rejected a frame",
                error,
            ))
        })?;
        self.last_pts = Some(pts_tb);
        self.frames_written = self.frames_written.saturating_add(1);
        self.drain_packets(None)
            .map_err(|error| self.partial.explain(error))
    }

    /// Flushes the encoder, closes and hashes the partial MP4 file without publishing it.
    ///
    /// # Errors
    /// Returns an error on cancellation, empty stream, codec/muxer failure, or hashing failure.
    pub fn seal_report(&mut self, cancel: &CancelToken) -> Result<SealedFileReport, EncodeError> {
        if cancel.is_cancelled() {
            return Err(crate::partial::cancelled_after_discard(self.abort()));
        }
        if self.frames_written == 0 {
            let _ = self.abort();
            return Err(EncodeError::Adapter(
                "matte video sink received no frames".into(),
            ));
        }
        match self.close_output(cancel) {
            Err(EncodeError::Cancelled) => {
                return Err(crate::partial::cancelled_after_discard(self.abort()));
            }
            closed => closed.map_err(|error| self.partial.explain(error))?,
        }
        let (bytes, sha256) = hash_file_sha256(self.partial.write_path())
            .map_err(|error| self.partial.explain(error))?;
        if cancel.is_cancelled() {
            return Err(crate::partial::cancelled_after_discard(self.abort()));
        }
        Ok(SealedFileReport {
            bytes,
            sha256,
            frames: self.frames_written,
        })
    }

    /// Moves the sealed MP4 file into place.
    ///
    /// # Errors
    /// Returns an error on cancellation or publish failure.
    pub fn publish(&mut self, cancel: &CancelToken) -> Result<PublishReport, EncodeError> {
        let publish = self.partial.finish(cancel)?;
        self.published = Some(publish);
        self.complete = true;
        Ok(publish)
    }

    /// Flushes the encoder, closes and hashes the MP4 file, and atomically publishes it.
    ///
    /// # Errors
    /// Returns an error on cancellation, empty stream, codec/muxer failure, or publish failure.
    pub fn finish(&mut self, cancel: &CancelToken) -> Result<EncodedFileReport, EncodeError> {
        let sealed = self.seal_report(cancel)?;
        let publish = self.publish(cancel)?;
        Ok(EncodedFileReport {
            bytes: sealed.bytes,
            sha256: sealed.sha256,
            frames: sealed.frames,
            publish,
        })
    }

    /// Closes the muxer and deletes the partial output file.
    ///
    /// # Errors
    /// Returns an error if removing the partial file fails.
    pub fn abort(&mut self) -> Result<(), EncodeError> {
        drop(self.output.take());
        self.partial.discard()
    }

    fn close_output(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        timed(&mut self.stages.video_send_frame, || {
            self.encoder.send_frame(None)
        })
        .map_err(encode_adapter_error)?;
        self.drain_packets(Some(cancel))?;
        beat_encode_call();
        self.output
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("muxer is already closed".into()))?
            .write_trailer()
            .map_err(encode_adapter_error)?;
        if let Some(output) = self.output.take() {
            beat_encode_call();
            output
                .close()
                .map_err(|error| encode_adapter_error_at("closing matte output", error))?;
        }
        Ok(())
    }

    fn drain_packets(&mut self, flush: Option<&CancelToken>) -> Result<(), EncodeError> {
        loop {
            crate::encode::refuse_cancelled(flush)?;
            let received = timed(&mut self.stages.video_receive_packet, || {
                self.encoder.receive_packet()
            });
            match received {
                Ok(mut packet) => {
                    packet.set_stream_index(self.stream_index);
                    crate::mux::fill_frame_duration(&mut packet, self.frame_units);
                    packet.rescale_ts(self.encoder_time_base, self.stream_time_base);
                    let output = self
                        .output
                        .as_mut()
                        .ok_or_else(|| EncodeError::Adapter("muxer is already closed".into()))?;
                    let bytes = u64::try_from(packet.size).unwrap_or(0);
                    timed(&mut self.stages.video_mux_write, || {
                        output
                            .interleaved_write_frame(&mut packet)
                            .map_err(|error| {
                                encode_adapter_error_at("packet write failed", error)
                            })?;
                        self.partial.wrote(bytes)
                    })?;
                }
                Err(VideoReceiveError::Codec(RsmpegError::EncoderDrainError))
                    if flush.is_none() =>
                {
                    return Ok(());
                }
                Err(VideoReceiveError::Codec(
                    RsmpegError::EncoderFlushedError | RsmpegError::EncoderDrainError,
                )) if flush.is_some() => {
                    return Ok(());
                }
                Err(VideoReceiveError::Codec(error)) => {
                    return Err(encode_adapter_error_at(
                        "matte video encoder packet drain failed",
                        error,
                    ));
                }
                Err(VideoReceiveError::Filter(error)) => return Err(error),
            }
        }
    }
}

impl Drop for NativeMatteEncodeSink {
    fn drop(&mut self) {
        if !self.complete {
            drop(self.output.take());
            let _ = self.partial.discard();
        }
    }
}

fn open_matte_encoder(
    config: MatteEncodeConfig,
    width: i32,
    height: i32,
    global_header: bool,
) -> Result<(TaggedVideoEncoder, String, &'static str), EncodeError> {
    if let Some(vp9) = AVCodec::find_encoder_by_name(c"libvpx-vp9") {
        let mut encoder = EncoderContext::from(AVCodecContext::new(&vp9));
        encoder.set_width(width);
        encoder.set_height(height);
        encoder.set_pix_fmt(ffi::AV_PIX_FMT_YUV420P);
        encoder.set_time_base(tick_base());
        encoder.set_framerate(ra(
            i32::try_from(config.frame_rate.numerator()).unwrap_or(30),
            i32::try_from(config.frame_rate.denominator()).unwrap_or(1),
        ));
        encoder.set_bit_rate(0);
        encoder.set_gop_size(MATTE_GOP_SIZE);
        encoder.set_max_b_frames(0);
        if global_header {
            let flags =
                encoder.flags | i32::try_from(ffi::AV_CODEC_FLAG_GLOBAL_HEADER).unwrap_or(0);
            encoder.set_flags(flags);
        }
        let mut options = color_options(MATTE_COLOR);
        options = set_encoder_option(options, c"crf", MATTE_VP9_CRF);
        options = set_encoder_option(options, c"deadline", "good");
        options = set_encoder_option(options, c"cpu-used", "4");
        options = set_encoder_option(options, c"row-mt", "1");
        options = set_encoder_option(
            options,
            c"tile-columns",
            &vp9_tile_columns_log2(config.width).to_string(),
        );
        options = set_encoder_option(options, c"lag-in-frames", "0");
        options = set_encoder_option(options, c"auto-alt-ref", "0");
        options = options.set_int(c"threads", codec_thread_budget(), 0);
        let unused = alpha2_ffmpeg_bridge::open_codec_context(&mut encoder, options)
            .map_err(encode_adapter_error)?;
        reject_unused_encode_options(unused)?;
        let tagged = TaggedVideoEncoder::new(VideoEncoderBackend::Ffmpeg(encoder), MATTE_COLOR)?;
        return Ok((tagged, "libvpx-vp9".to_owned(), "vp9"));
    }

    let mut last_error = None;
    for (codec, codec_name) in [
        (NativeVideoCodec::H264, "h264"),
        (NativeVideoCodec::Av1, "av1"),
    ] {
        let video_config = VideoEncodeConfig {
            width: config.width,
            height: config.height,
            frame_rate: config.frame_rate,
            color: MATTE_COLOR,
            rate_control: VideoRateControl {
                mode: BitrateMode::Variable,
                bitrate: MATTE_FALLBACK_BITRATE,
                quantizer: Some(MATTE_FALLBACK_QUANTIZER),
            },
            codec,
            display: VideoDisplay::default(),
            container: Container::Mp4,
            pixels: PixelLayout::YUV420P,
        };
        let threads = |_: Option<usize>| codec_thread_budget();
        match open_video_encoder(&VideoEncoderOpenRequest {
            config: &video_config,
            requested_name: None,
            threads: crate::capabilities::SoftwareEncoderThreads::new(&threads),
            global_header,
            width,
            height,
        }) {
            Ok((encoder, selection)) => {
                return Ok((encoder, selection.encoder_name, codec_name));
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        EncodeError::Adapter("no video encoder is available for full-range matte MP4".into())
    }))
}

pub(crate) fn hash_file_sha256(path: &Path) -> Result<(u64, String), EncodeError> {
    let mut file = File::open(path).map_err(encode_adapter_error)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; HASH_CHUNK_BYTES];
    let mut total = 0_u64;
    loop {
        let read = file.read(&mut buffer).map_err(encode_adapter_error)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total = total.saturating_add(read as u64);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok((total, hex))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alpha2_media::{DecodeEvent, Decoder};

    #[test]
    fn matte_sink_round_trips_full_range_black_white_and_mid_gray() {
        crate::require_pinned_ffmpeg_for_tests();
        let dir = std::env::temp_dir().join(format!(
            "alpha2-matte-sink-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("matte.mp4");

        let config = MatteEncodeConfig {
            width: 256,
            height: 256,
            frame_rate: FrameRate::new(30, 1).expect("fps"),
        };
        let cancel = CancelToken::default();
        let mut sink = NativeMatteEncodeSink::create(&path, config).expect("create sink");
        assert_eq!(sink.encoder_name(), "libvpx-vp9");
        assert_eq!(sink.codec_name(), "vp9");

        let mut luma = vec![0_u8; 256 * 256];
        for y in 64..160 {
            for x in 64..192 {
                luma[y * 256 + x] = 255;
            }
        }
        for y in 160..192 {
            for x in 64..192 {
                luma[y * 256 + x] = 128;
            }
        }
        for index in 0..3_i64 {
            sink.write_luma8(MediaTime(index * 4000), &luma, &cancel)
                .expect("write frame");
        }
        let report = sink.finish(&cancel).expect("finish");
        assert_eq!(report.frames, 3);
        assert!(report.bytes > 0);
        assert_eq!(report.sha256.len(), 64);

        let mut decoder = crate::NativeDecoder::open(&path).expect("open decoded matte");
        let mut decoded_count = 0_u32;
        loop {
            match decoder.decode_next(&cancel).expect("decode") {
                DecodeEvent::Video(frame) => {
                    let color = frame.color.expect("color metadata");
                    assert_eq!(color.range, ColorRange::Full);
                    let y_plane = &frame.planes[0];
                    let stride = y_plane.stride as usize;
                    let sample = |x: usize, y: usize| y_plane.bytes[y * stride + x];
                    assert_eq!(sample(16, 16), 0);
                    assert_eq!(sample(128, 112), 255);
                    let gray = sample(128, 176);
                    assert!(
                        gray.abs_diff(128) <= 3,
                        "mid-gray decoded to {gray}, expected 128 +/- 3"
                    );
                    decoded_count += 1;
                }
                DecodeEvent::EndOfStream => break,
                DecodeEvent::Audio(_) | DecodeEvent::Retry => {}
            }
        }
        assert_eq!(decoded_count, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matte_sink_discards_partial_file_on_abort_or_drop() {
        crate::require_pinned_ffmpeg_for_tests();
        let dir = std::env::temp_dir().join(format!(
            "alpha2-matte-abort-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("aborted.mp4");
        let config = MatteEncodeConfig {
            width: 64,
            height: 64,
            frame_rate: FrameRate::new(30, 1).expect("fps"),
        };
        let cancel = CancelToken::default();
        let mut sink = NativeMatteEncodeSink::create(&path, config).expect("create sink");
        sink.write_luma8(MediaTime(0), &vec![255; 64 * 64], &cancel)
            .expect("write");
        drop(sink);
        assert!(!path.exists());
        let leftover: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .collect();
        assert!(leftover.is_empty(), "leftover files: {leftover:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
