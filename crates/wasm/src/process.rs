//! Drives the processor session for the web, validating emit metadata without copying payloads.

use alpha2_engine::extract::{
    Descriptor, MaskFormat, RunContext, SessionError, Step, SuppliedAudio, SuppliedFrame,
};
use alpha2_engine::process::{
    OutputSummary, ProcessEmitMeta, ProcessRequest, ProcessSession, range_start_sample,
};
use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

use crate::error::{BindingError, Code};
use crate::extract::{StepSession, WebSessionDriver, invalid_emit, refused};

impl StepSession for ProcessSession {
    fn context(&self) -> RunContext {
        Self::context(self)
    }

    fn next_step(&mut self) -> Step {
        self.next()
    }

    fn supply_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError> {
        Self::supply_video(self, frame)
    }

    fn supply_end(&mut self) -> Result<(), SessionError> {
        Self::supply_end(self)
    }

    fn supply_audio(&mut self, block: SuppliedAudio) -> Result<(), SessionError> {
        Self::supply_audio(self, block)
    }

    fn progress_json(&self) -> Value {
        alpha2_engine::process::progress_json(self)
    }
}

fn session_error(error: SessionError) -> JsValue {
    match error {
        SessionError::InvalidEmit { index, reason } => invalid_emit(index, &reason),
        SessionError::OutputTooLarge { .. } => {
            BindingError::new(Code::RESOURCE_LIMIT, error.to_string()).into()
        }
        SessionError::EmptyOutput(_) => {
            BindingError::new(Code::ExtractorFailed, error.to_string()).into()
        }
        other => invalid_emit(0, &other.to_string()),
    }
}

fn output_summary_json(summary: OutputSummary) -> Value {
    match summary {
        OutputSummary::Audio {
            sample_rate,
            channels,
            frames,
            range_start_sample,
        } => json!({
            "kind": "audio",
            "sampleRate": sample_rate,
            "channels": channels,
            "frames": frames,
            "rangeStartSample": range_start_sample,
        }),
        OutputSummary::VideoMatte {
            width,
            height,
            frames,
        } => json!({
            "kind": "video_matte",
            "width": width,
            "height": height,
            "frames": frames,
        }),
    }
}

/// One media processor run.
#[wasm_bindgen(js_name = ProcessSession)]
pub struct WebProcessSession {
    driver: WebSessionDriver<ProcessSession>,
}

#[wasm_bindgen(js_class = ProcessSession)]
impl WebProcessSession {
    /// A run of the processor `descriptor` describes over `project`, as `request` asks, all JSON.
    ///
    /// # Errors
    /// `INVALID_INPUT` for a project, descriptor or request that does not parse or is refused.
    #[wasm_bindgen(constructor)]
    pub fn new(
        project: &str,
        descriptor: &str,
        request: &str,
    ) -> Result<WebProcessSession, JsValue> {
        let project = Project::from_json(project).map_err(refused)?;
        let descriptor: Descriptor = serde_json::from_str(descriptor).map_err(refused)?;
        let request: ProcessRequest = serde_json::from_str(request).map_err(refused)?;
        let session = ProcessSession::new(&project, &descriptor, request).map_err(refused)?;
        Ok(Self {
            driver: WebSessionDriver::new(session, &project, "the processor run has finished"),
        })
    }

    /// What `begin` is told as JSON, with the range, passes, clock and delivered video or audio.
    ///
    /// # Errors
    /// After `finish`.
    pub fn context(&mut self) -> Result<String, JsValue> {
        self.driver.context()
    }

    /// The next thing to do, as JSON, mirroring `ExtractSession::next`.
    ///
    /// # Errors
    /// After `finish`; `INVALID_INPUT` for a timeline audio rate the mix cannot be converted to.
    pub fn next(&mut self) -> Result<String, JsValue> {
        self.driver.next()
    }

    /// The pixels of the video delivery `next` handed out.
    #[wasm_bindgen(js_name = videoBytes)]
    #[must_use]
    pub fn video_bytes(&self) -> Vec<u8> {
        self.driver.video_bytes()
    }

    /// The planar samples of the audio delivery `next` handed out.
    #[wasm_bindgen(js_name = audioSamples)]
    #[must_use]
    pub fn audio_samples(&self) -> Vec<f32> {
        self.driver.audio_samples()
    }

    /// The color metadata the project declares for `source_id`, as JSON, or `undefined`.
    #[wasm_bindgen(js_name = sourceColorMetadata)]
    #[must_use]
    pub fn source_color_metadata(&self, source_id: &str) -> Option<String> {
        self.driver.source_color_metadata(source_id)
    }

    /// Answers a source-frame need with a decoded frame's planes, presented at the delivered size.
    /// `color` is the color the samples are in, with the declaration of
    /// [`Self::source_color_metadata`] applied.
    ///
    /// # Errors
    /// `INVALID_INPUT` for planes that do not fit their format, or an unasked supply.
    #[wasm_bindgen(js_name = supplyYuvFrame)]
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors VideoFrame.copyTo plane metadata from wasm boundary"
    )]
    pub fn supply_yuv_frame(
        &mut self,
        pts_ticks: i64,
        slack_ticks: i64,
        format: &str,
        coded_width: u32,
        coded_height: u32,
        data: Vec<u8>,
        layout: &[u32],
        visible: &[u32],
        display_width: u32,
        display_height: u32,
        color: &str,
        chroma_siting: &str,
        rotation_degrees: u32,
        mirror: bool,
    ) -> Result<(), JsValue> {
        self.driver.supply_yuv_frame(
            pts_ticks,
            slack_ticks,
            format,
            coded_width,
            coded_height,
            data,
            layout,
            visible,
            display_width,
            display_height,
            color,
            chroma_siting,
            rotation_degrees,
            mirror,
        )
    }

    /// Answers a source-frame need with straight-alpha sRGB RGBA8 pixels the browser converted, for
    /// an SDR frame that has no planes to copy. The arguments mean what they do in
    /// [`Self::supply_yuv_frame`], and the engine presents the frame the same way.
    ///
    /// # Errors
    /// `INVALID_INPUT` for pixels that do not match their size, or an unasked supply.
    #[wasm_bindgen(js_name = supplySourceRgbaFrame)]
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the drawn frame's metadata from wasm boundary"
    )]
    pub fn supply_source_rgba_frame(
        &mut self,
        pts_ticks: i64,
        slack_ticks: i64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        display_width: u32,
        display_height: u32,
        rotation_degrees: u32,
        mirror: bool,
    ) -> Result<(), JsValue> {
        self.driver.supply_source_rgba_frame(
            pts_ticks,
            slack_ticks,
            width,
            height,
            rgba,
            display_width,
            display_height,
            rotation_degrees,
            mirror,
        )
    }

    /// Answers a frame need with straight-alpha sRGB RGBA8 pixels already at the delivered size.
    ///
    /// # Errors
    /// `INVALID_INPUT` for a supply the session did not ask for or of the wrong size.
    #[wasm_bindgen(js_name = supplyRgbaFrame)]
    pub fn supply_rgba_frame(
        &mut self,
        pts_ticks: i64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<(), JsValue> {
        self.driver
            .supply_rgba_frame(pts_ticks, width, height, rgba)
    }

    /// Answers a source-frame need when the source has no such frame.
    ///
    /// # Errors
    /// `INVALID_INPUT` when the session did not ask for a source frame.
    #[wasm_bindgen(js_name = supplyEnd)]
    pub fn supply_end(&mut self) -> Result<(), JsValue> {
        self.driver.supply_end()
    }

    /// Answers an audio need with planar samples, downmixing to mono by `speakers` (or `FFmpeg`'s
    /// default layout when absent) when asked.
    ///
    /// # Errors
    /// `INVALID_INPUT` for a supply the session did not ask for or of the wrong length, or
    /// channels that cannot be mixed down.
    #[wasm_bindgen(js_name = supplyAudio)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "wasm_bindgen requires owned Option<String> across the JS boundary"
    )]
    pub fn supply_audio(
        &mut self,
        channels: u32,
        samples: Vec<f32>,
        speakers: Option<String>,
    ) -> Result<(), JsValue> {
        self.driver
            .supply_audio(channels, samples, speakers.as_deref())
    }

    /// The next block of the project's mix the outstanding timeline audio need reads, as JSON.
    #[wasm_bindgen(js_name = timelineMixWanted)]
    #[must_use]
    pub fn timeline_mix_wanted(&self) -> String {
        self.driver.timeline_mix_wanted()
    }

    /// Takes the block [`Self::timeline_mix_wanted`] named: its left and right planes.
    ///
    /// # Errors
    /// `INVALID_INPUT` when no block is wanted or the planes are not its length.
    #[wasm_bindgen(js_name = supplyTimelineMix)]
    pub fn supply_timeline_mix(&mut self, left: &[f32], right: &[f32]) -> Result<(), JsValue> {
        self.driver.supply_timeline_mix(left, right)
    }

    /// Answers a timeline audio need from the supplied mix blocks at the need's rate and channels.
    ///
    /// # Errors
    /// `INVALID_INPUT` when no timeline audio is asked for or [`Self::timeline_mix_wanted`]
    /// still names a block.
    #[wasm_bindgen(js_name = supplyTimelineAudio)]
    pub fn supply_timeline_audio(&mut self) -> Result<(), JsValue> {
        self.driver.supply_timeline_audio()
    }

    /// The run's progress as JSON: `{ stage, pass, completed, total, covered, span }`.
    ///
    /// # Errors
    /// After `finish`.
    pub fn progress(&mut self) -> Result<String, JsValue> {
        self.driver.progress()
    }

    /// How a WAV file of `channels` channels of the audio output `output` names its speakers, as
    /// JSON: `{ channelMask, planeOrder }`. `channelMask` is 0 for speakers a mask cannot name,
    /// and `planeOrder` lists the planes in the order a frame holds them.
    ///
    /// # Errors
    /// After `finish`.
    #[wasm_bindgen(js_name = outputWave)]
    pub fn output_wave(&mut self, output: &str, channels: u32) -> Result<String, JsValue> {
        let speakers = self.driver.session()?.output_speakers(output, channels);
        let (mask, order) = alpha2_container::derived_wave_layout(&speakers);
        Ok(json!({ "channelMask": mask, "planeOrder": order }).to_string())
    }

    /// The request range start in samples at `rate` (the WAV origin for an audio output at `rate`).
    ///
    /// # Errors
    /// After `finish`.
    #[wasm_bindgen(js_name = rangeStartSample)]
    pub fn range_start_sample(&mut self, rate: u32) -> Result<i64, JsValue> {
        Ok(self.driver.session()?.range_start_sample(rate))
    }

    /// The request range exclusive end in samples at `rate`.
    ///
    /// # Errors
    /// After `finish`.
    #[wasm_bindgen(js_name = rangeEndSample)]
    pub fn range_end_sample(&mut self, rate: u32) -> Result<i64, JsValue> {
        let end = self.driver.session()?.context().range.end();
        Ok(range_start_sample(end, rate))
    }

    /// Validates one emitted `audio` block's metadata without copying its samples into wasm
    /// memory. Returns `true` when `output` is requested and should be written to a sink.
    ///
    /// # Errors
    /// `INVALID_EMIT` with `{ index, reason }` when the block breaks a validation rule, or
    /// `INVALID_INPUT` after `finish`.
    #[wasm_bindgen(js_name = checkAudioBlock)]
    #[expect(
        clippy::too_many_arguments,
        reason = "wasm metadata check avoids copying audio payloads into linear memory"
    )]
    pub fn check_audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        frames: u32,
        rate: u32,
        channels: u32,
        sample_count: usize,
        all_finite: bool,
    ) -> Result<bool, JsValue> {
        let meta = ProcessEmitMeta::AudioBlock {
            output,
            start_sample,
            frames,
            rate,
            channels,
            sample_count,
            all_finite,
        };
        self.driver
            .session()?
            .check_emit(meta)
            .map_err(session_error)
    }

    /// Validates one emitted `video_matte` frame's metadata without copying its pixels into wasm
    /// memory. Returns `true` when `output` is requested and should be written to a sink.
    ///
    /// # Errors
    /// `INVALID_EMIT` with `{ index, reason }` when the frame breaks a validation rule, or
    /// `INVALID_INPUT` after `finish`.
    #[wasm_bindgen(js_name = checkMaskFrame)]
    pub fn check_mask_frame(
        &mut self,
        output: &str,
        time_ticks: i64,
        width: u32,
        height: u32,
        format: u32,
        byte_len: usize,
    ) -> Result<bool, JsValue> {
        let format = match format {
            0 => MaskFormat::Luma8,
            other => {
                return Err(invalid_emit(
                    0,
                    &format!("output {output}: unknown mask frame format {other}"),
                ));
            }
        };
        let meta = ProcessEmitMeta::MaskFrame {
            output,
            time: MediaTime(time_ticks),
            width,
            height,
            format,
            byte_len,
        };
        self.driver
            .session()?
            .check_emit(meta)
            .map_err(session_error)
    }

    /// Finalizes the session after `done` and returns per-output summaries as a JSON object.
    ///
    /// # Errors
    /// `EXTRACTOR_FAILED` when a requested output received no frames or audio samples,
    /// `INVALID_EMIT` when called before `done`, or `INVALID_INPUT` after `finish`.
    pub fn finish(&mut self) -> Result<String, JsValue> {
        let mut session = self.driver.take_session()?;
        let summaries = session.finish().map_err(session_error)?;
        let entries: serde_json::Map<String, Value> = summaries
            .into_iter()
            .map(|(name, summary)| (name, output_summary_json(summary)))
            .collect();
        Ok(Value::Object(entries).to_string())
    }
}
