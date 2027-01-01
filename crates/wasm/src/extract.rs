//! Drives the extraction session for the web, push style. The worker asks
//! [`WebExtractSession::next`] what to do, supplies frames and audio, hands each delivery to the
//! extractor and gives its emits back. Source frames arrive as `VideoFrame.copyTo` planes and are
//! presented on the CPU renderer as the native hosts present them, so deliveries match exactly.

use std::collections::HashMap;
use std::sync::Arc;

use alpha2_engine::extract::{
    AudioChannels, Delivery, Descriptor, Direction, Emit, ExtractRequest, ExtractSession,
    FrameFrom, Need, RunContext, SessionError, Step, SuppliedAudio, SuppliedFrame,
    TimelineAudioRead, client_context_json, emit_from_json, mono_downmix, present_for_extraction,
};
use alpha2_media::{
    ChromaLocation, ColorMetadata, DecodedVideoFrame, Orientation, PixelFormat, Plane, Rect,
    SampleAspectRatio, Speaker, SpeakerLayout,
};
use alpha2_model::{MediaFingerprint, Project};
use alpha2_render::CpuRenderer;
use alpha2_time::MediaTime;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

use crate::error::{BindingError, Code};
use crate::web::{chroma_siting_named, invalid_input, rotation_from_degrees, webcodecs_yuv_format};

pub(crate) fn refused(error: impl std::fmt::Display) -> JsValue {
    invalid_input(error.to_string())
}

fn refused_audio(error: SessionError) -> JsValue {
    match error {
        SessionError::OutputTooLarge { .. } => {
            BindingError::new(Code::RESOURCE_LIMIT, error.to_string()).into()
        }
        other => refused(other),
    }
}

pub(crate) trait StepSession {
    fn context(&self) -> RunContext;
    fn next_step(&mut self) -> Step;
    fn supply_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError>;
    fn supply_end(&mut self) -> Result<(), SessionError>;
    fn supply_audio(&mut self, block: SuppliedAudio) -> Result<(), SessionError>;
    fn progress_json(&self) -> Value;
}

impl StepSession for ExtractSession {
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
        alpha2_engine::extract::progress_json(self)
    }
}

pub(crate) struct WebSessionDriver<S> {
    session: Option<S>,
    renderer: CpuRenderer,
    delivered: Option<Delivery>,
    need: Option<Need>,
    canvas: (u32, u32),
    project_rate: u32,
    declared: HashMap<String, ColorMetadata>,
    timeline_audio: Option<TimelineAudioRead>,
    finished_message: &'static str,
}

fn speaker_layout(channels: usize, speakers: Option<&str>) -> Result<SpeakerLayout, JsValue> {
    let Some(json) = speakers else {
        return SpeakerLayout::default_for(channels)
            .ok_or_else(|| invalid_input("this channel count has no speakers"));
    };
    let names: Vec<String> = serde_json::from_str(json).map_err(refused)?;
    let parsed = names
        .iter()
        .map(|name| Speaker::from_name(name))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| invalid_input("unknown speaker name"))?;
    if parsed.len() != channels {
        return Err(invalid_input("the speakers do not match the channel count"));
    }
    SpeakerLayout::declared_or_default(&parsed)
        .map(|(layout, _)| layout)
        .ok_or_else(|| invalid_input("this channel count has no speakers"))
}

fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Forward => "forward",
        Direction::Backward => "backward",
    }
}

fn need_json(need: &Need, canvas: (u32, u32)) -> Value {
    match need {
        Need::SourceFrame {
            source,
            from,
            direction,
            size,
            ..
        } => {
            let (from, time) = match from {
                FrameFrom::Start(time) => ("start", time.ticks()),
                FrameFrom::After(pts) => ("after", pts.ticks()),
            };
            json!({ "need": "source_frame", "source": source.as_str(), "from": from, "time": time,
                    "direction": direction_name(*direction), "size": size })
        }
        Need::TimelineFrame { time, size, .. } => {
            let (width, height) = alpha2_engine::extract::delivered_size(canvas, *size);
            json!({ "need": "timeline_frame", "time": time.ticks(), "size": size,
                    "width": width, "height": height })
        }
        Need::SourceAudio {
            source,
            stream,
            start_sample,
            frames,
            rate,
            channels,
        } => {
            let mut need = json!({ "need": "source_audio", "source": source.as_str(),
                                   "startSample": start_sample, "frames": frames, "rate": rate,
                                   "channels": channels });
            if let Some(stream) = stream {
                need["stream"] = json!(stream);
            }
            need
        }
        Need::TimelineAudio {
            start_sample,
            frames,
            rate,
            channels,
            tap,
        } => json!({ "need": "timeline_audio", "startSample": start_sample, "frames": frames,
                     "rate": rate, "channels": channels, "tap": tap }),
    }
}

impl<S: StepSession> WebSessionDriver<S> {
    pub(crate) fn new(session: S, project: &Project, finished_message: &'static str) -> Self {
        Self {
            session: Some(session),
            renderer: CpuRenderer::new(1),
            delivered: None,
            need: None,
            canvas: (project.settings.width, project.settings.height),
            project_rate: project.settings.sample_rate,
            declared: project
                .sources
                .iter()
                .filter_map(|source| {
                    Some((
                        source.id.as_str().to_owned(),
                        source.declared_video_color()?,
                    ))
                })
                .collect(),
            timeline_audio: None,
            finished_message,
        }
    }

    pub(crate) fn session(&mut self) -> Result<&mut S, JsValue> {
        let message = self.finished_message;
        self.session.as_mut().ok_or_else(|| invalid_input(message))
    }

    pub(crate) fn take_session(&mut self) -> Result<S, JsValue> {
        let message = self.finished_message;
        self.session.take().ok_or_else(|| invalid_input(message))
    }

    pub(crate) fn context(&mut self) -> Result<String, JsValue> {
        let context = self.session()?.context();
        Ok(client_context_json(&context).to_string())
    }

    pub(crate) fn next(&mut self) -> Result<String, JsValue> {
        let step = self.session()?.next_step();
        self.delivered = None;
        self.need = None;
        let json = match step {
            Step::Need(need) => {
                if let Need::TimelineAudio {
                    start_sample,
                    frames,
                    rate,
                    channels,
                    ..
                } = &need
                {
                    let read = match &mut self.timeline_audio {
                        Some(read) => read,
                        empty => empty.insert(
                            TimelineAudioRead::new(self.project_rate, *rate).map_err(refused)?,
                        ),
                    };
                    read.begin(*start_sample, *frames, *channels);
                }
                let json = json!({ "step": "need", "need": need_json(&need, self.canvas) });
                self.need = Some(need);
                json
            }
            Step::PassBoundary { pass, direction } => {
                json!({ "step": "pass", "pass": pass, "direction": direction_name(direction) })
            }
            Step::Deliver(delivery) => {
                let json = match &delivery {
                    Delivery::Video(frame) => json!({ "step": "video", "time": frame.time.ticks(),
                        "width": frame.width, "height": frame.height, "format": frame.format }),
                    Delivery::Audio(block) => json!({ "step": "audio",
                        "start": block.start.ticks(), "startSample": block.start_sample,
                        "frames": block.frames, "rate": block.rate, "channels": block.channels }),
                };
                self.delivered = Some(delivery);
                json
            }
            Step::Done => json!({ "step": "done" }),
        };
        Ok(json.to_string())
    }

    pub(crate) fn video_bytes(&self) -> Vec<u8> {
        match &self.delivered {
            Some(Delivery::Video(frame)) => frame.bytes.clone(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn audio_samples(&self) -> Vec<f32> {
        match &self.delivered {
            Some(Delivery::Audio(block)) => block.samples.clone(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn source_color_metadata(&self, source_id: &str) -> Option<String> {
        self.declared
            .get(source_id)
            .and_then(|color| serde_json::to_string(color).ok())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors VideoFrame.copyTo plane metadata from wasm boundary"
    )]
    pub(crate) fn supply_yuv_frame(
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
        let size = self.wanted_size()?;
        let yuv = webcodecs_yuv_format(format)?;
        let color: ColorMetadata = serde_json::from_str(color)
            .map_err(|error| invalid_input(format!("invalid frame color metadata: {error}")))?;
        if layout.len() != yuv.plane_count() * 2 || visible.len() != 4 {
            return Err(invalid_input("YUV frame layout does not match its format"));
        }
        let (chroma_width, chroma_rows) = yuv.chroma_size(coded_width, coded_height);
        let colors = yuv.color_plane_count();
        let data = bytes::Bytes::from(data);
        let mut planes = Vec::with_capacity(yuv.plane_count());
        for index in 0..yuv.plane_count() {
            let luma = index == 0 || index == colors;
            let (width, rows) = if luma {
                (coded_width, coded_height)
            } else {
                (chroma_width, chroma_rows)
            };
            let offset = usize::try_from(layout[index * 2]).unwrap_or(usize::MAX);
            let stride = layout[index * 2 + 1];
            let end = usize::try_from(u64::from(stride) * u64::from(rows))
                .ok()
                .and_then(|length| offset.checked_add(length))
                .filter(|end| *end <= data.len())
                .ok_or_else(|| invalid_input("YUV plane runs past the frame data"))?;
            planes.push(Plane {
                bytes: data.slice(offset..end),
                stride,
                width,
                height: rows,
            });
        }
        let sample_aspect_ratio = SampleAspectRatio::of_display(
            (visible[2], visible[3]),
            (display_width, display_height),
        )
        .ok_or_else(|| invalid_input("the frame's display size does not fit its picture"))?;
        let frame = DecodedVideoFrame {
            pts: MediaTime(pts_ticks),
            dts: None,
            duration: None,
            visible_rect: Rect {
                x: visible[0],
                y: visible[1],
                width: visible[2],
                height: visible[3],
            },
            sample_aspect_ratio,
            orientation: Orientation {
                rotation: rotation_from_degrees(rotation_degrees)?,
                mirror,
            },
            pixel_format: PixelFormat::Yuv(yuv),
            chroma_location: chroma_siting_named(chroma_siting)?,
            color: Some(color),
            planes,
        };
        self.supply_decoded(frame, slack_ticks, size)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the drawn frame's metadata from wasm boundary"
    )]
    pub(crate) fn supply_source_rgba_frame(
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
        let size = self.wanted_size()?;
        if u64::try_from(rgba.len()).ok() != Some(u64::from(width) * u64::from(height) * 4) {
            return Err(invalid_input("RGBA pixels do not match their size"));
        }
        let frame = DecodedVideoFrame {
            pts: MediaTime(pts_ticks),
            dts: None,
            duration: None,
            visible_rect: Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            sample_aspect_ratio: SampleAspectRatio::of_display(
                (width, height),
                (display_width, display_height),
            )
            .ok_or_else(|| invalid_input("the frame's display size does not fit its picture"))?,
            orientation: Orientation {
                rotation: rotation_from_degrees(rotation_degrees)?,
                mirror,
            },
            pixel_format: PixelFormat::Rgba8,
            chroma_location: ChromaLocation::Unspecified,
            color: None,
            planes: vec![Plane {
                bytes: rgba.into(),
                stride: width * 4,
                width,
                height,
            }],
        };
        self.supply_decoded(frame, slack_ticks, size)
    }

    fn wanted_size(&self) -> Result<u32, JsValue> {
        match &self.need {
            Some(Need::SourceFrame { size, .. }) => Ok(*size),
            _ => Err(invalid_input("the session does not want a source frame")),
        }
    }

    fn supply_decoded(
        &mut self,
        frame: DecodedVideoFrame,
        slack_ticks: i64,
        size: u32,
    ) -> Result<(), JsValue> {
        let supplied = present_for_extraction(
            &self.renderer,
            Arc::new(frame),
            MediaTime(slack_ticks),
            size,
        )
        .map_err(invalid_input)?;
        self.session()?.supply_video(supplied).map_err(refused)
    }

    pub(crate) fn supply_rgba_frame(
        &mut self,
        pts_ticks: i64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<(), JsValue> {
        self.session()?
            .supply_video(SuppliedFrame {
                pts: MediaTime(pts_ticks),
                shown_from: MediaTime(pts_ticks),
                width,
                height,
                rgba,
            })
            .map_err(refused)
    }

    pub(crate) fn supply_end(&mut self) -> Result<(), JsValue> {
        self.session()?.supply_end().map_err(refused)
    }

    pub(crate) fn supply_audio(
        &mut self,
        channels: u32,
        samples: Vec<f32>,
        speakers: Option<&str>,
    ) -> Result<(), JsValue> {
        let mono = matches!(
            self.need,
            Some(Need::SourceAudio {
                channels: AudioChannels::Mono,
                ..
            })
        );
        let layout = speaker_layout(channels as usize, speakers)?;
        let supplied = if mono && channels > 1 {
            let frames = samples.len() / channels as usize;
            let planes = samples
                .chunks(frames.max(1))
                .map(<[f32]>::to_vec)
                .collect::<Vec<_>>();
            let mixed = mono_downmix(layout.speakers(), &planes)
                .ok_or_else(|| invalid_input("these channels have no mono mix"))?;
            SuppliedAudio {
                speakers: SpeakerLayout::MONO,
                samples: mixed,
            }
        } else {
            SuppliedAudio {
                speakers: layout,
                samples,
            }
        };
        self.session()?
            .supply_audio(supplied)
            .map_err(refused_audio)
    }

    pub(crate) fn timeline_mix_wanted(&self) -> String {
        let wanted = match (&self.need, &self.timeline_audio) {
            (Some(Need::TimelineAudio { .. }), Some(read)) => read.wanted(),
            _ => None,
        };
        wanted
            .map_or(
                Value::Null,
                |(start_sample, frames)| json!({ "startSample": start_sample, "frames": frames }),
            )
            .to_string()
    }

    pub(crate) fn supply_timeline_mix(
        &mut self,
        left: &[f32],
        right: &[f32],
    ) -> Result<(), JsValue> {
        match (&self.need, &mut self.timeline_audio) {
            (Some(Need::TimelineAudio { .. }), Some(read)) => {
                read.push(left, right).map_err(invalid_input)
            }
            _ => Err(invalid_input("the session does not want timeline audio")),
        }
    }

    pub(crate) fn supply_timeline_audio(&mut self) -> Result<(), JsValue> {
        let supplied = match (&self.need, &mut self.timeline_audio) {
            (Some(Need::TimelineAudio { .. }), Some(read)) => {
                read.finish().map_err(invalid_input)?
            }
            _ => return Err(invalid_input("the session does not want timeline audio")),
        };
        self.session()?
            .supply_audio(supplied)
            .map_err(refused_audio)
    }

    pub(crate) fn progress(&mut self) -> Result<String, JsValue> {
        Ok(self.session()?.progress_json().to_string())
    }
}

/// One extraction run.
#[wasm_bindgen(js_name = ExtractSession)]
pub struct WebExtractSession {
    driver: WebSessionDriver<ExtractSession>,
}

#[wasm_bindgen(js_class = ExtractSession)]
impl WebExtractSession {
    /// A run of the extractor `descriptor` describes over `project`, as `request` asks, all JSON.
    ///
    /// # Errors
    /// `INVALID_INPUT` for a project, descriptor or request that does not parse or is refused.
    #[wasm_bindgen(constructor)]
    pub fn new(
        project: &str,
        descriptor: &str,
        request: &str,
    ) -> Result<WebExtractSession, JsValue> {
        let project = Project::from_json(project).map_err(refused)?;
        let descriptor: Descriptor = serde_json::from_str(descriptor).map_err(refused)?;
        let request: ExtractRequest = serde_json::from_str(request).map_err(refused)?;
        let session = ExtractSession::new(&project, &descriptor, request).map_err(refused)?;
        Ok(Self {
            driver: WebSessionDriver::new(session, &project, "the extraction has finished"),
        })
    }

    /// What `begin` is told as JSON, with the range, passes, clock and delivered video or audio.
    ///
    /// # Errors
    /// After `finish`.
    pub fn context(&mut self) -> Result<String, JsValue> {
        self.driver.context()
    }

    /// The next thing to do, as JSON: `{ step: "need", need: { ... } }`, `{ step: "pass", pass,
    /// direction }`, `{ step: "video", time, width, height, format }` (bytes from
    /// [`Self::video_bytes`]), `{ step: "audio", start, startSample, frames, rate, channels }`
    /// (samples from [`Self::audio_samples`]) or `{ step: "done" }`. A `timeline_audio` need
    /// carries its `tap` (`{ node, tap }`, or `null` for the master output) and is answered
    /// through [`Self::timeline_mix_wanted`].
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

    /// Answers a source-frame need with a decoded frame's planes, as `VideoFrame.copyTo` writes
    /// them (the arguments of `uploadYuvFrame`), presented at the delivered size. `color` is the
    /// color the samples are in, with the declaration of [`Self::source_color_metadata`] applied.
    /// `slack_ticks` is the stream's `presentationSlackTicks`: the frame is shown from that long
    /// before `pts_ticks`.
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

    /// Answers a frame need with straight-alpha sRGB RGBA8 pixels already at the delivered size,
    /// such as a rendered timeline frame.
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

    /// Answers an audio need: `channels` planes of the asked frame count, channel after channel.
    /// For a mono need, several channels are mixed down by `speakers` (a JSON array of `FFmpeg`
    /// channel names, such as `["FL","FR"]`, or absent for `FFmpeg`'s default layout) as the
    /// native hosts mix them.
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

    /// The next block of the project's mix the outstanding timeline audio need reads, as JSON
    /// `{ startSample, frames }` at the project rate, for [`Self::supply_timeline_mix`]; `null`
    /// once [`Self::supply_timeline_audio`] can answer the need. The mix is stereo, under exact
    /// continuity and without an export's loudness normalization gain: the master output, or
    /// the need's `tap`.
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

    /// Answers a timeline audio need from the blocks of the mix supplied for it, at the need's
    /// rate and channels.
    ///
    /// # Errors
    /// `INVALID_INPUT` when no timeline audio is asked for or [`Self::timeline_mix_wanted`]
    /// still names a block.
    #[wasm_bindgen(js_name = supplyTimelineAudio)]
    pub fn supply_timeline_audio(&mut self) -> Result<(), JsValue> {
        self.driver.supply_timeline_audio()
    }

    /// Takes the extractor's emits for the last delivery or `end`, in the host protocol's JSON.
    ///
    /// # Errors
    /// `INVALID_EMIT` with `{ index, reason }` for the first emit the session refuses.
    pub fn emit(&mut self, emits: &str) -> Result<(), JsValue> {
        let values: Vec<Value> = serde_json::from_str(emits).map_err(|error| {
            invalid_emit(0, &format!("the emits are not a JSON array: {error}"))
        })?;
        let emits = values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                emit_from_json(value).map_err(|reason| invalid_emit(index, &reason))
            })
            .collect::<Result<Vec<Emit>, _>>()?;
        self.driver
            .session()?
            .emit(&emits)
            .map_err(|error| match error {
                SessionError::InvalidEmit { index, reason } => invalid_emit(index, &reason),
                other => invalid_emit(0, &other.to_string()),
            })
    }

    /// The run's progress as JSON: `{ stage, pass, completed, total, covered, span }`.
    ///
    /// # Errors
    /// After `finish`.
    pub fn progress(&mut self) -> Result<String, JsValue> {
        self.driver.progress()
    }

    /// The data sets, JSON; `made_from` (a fingerprint's JSON, or empty) is recorded on every
    /// source-anchored set. Ends the session.
    ///
    /// # Errors
    /// `INVALID_EMIT` when the run is not done or its result breaks a rule.
    pub fn finish(&mut self, made_from: Option<String>) -> Result<String, JsValue> {
        let made_from: Option<MediaFingerprint> = made_from
            .filter(|text| !text.is_empty())
            .map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|error| invalid_input(format!("invalid made_from: {error}")))?;
        let mut session = self.driver.take_session()?;
        let mut sets = session
            .finish()
            .map_err(|error| invalid_emit(0, &error.to_string()))?;
        for set in &mut sets {
            if set.anchor.source().is_some() {
                set.made_from.clone_from(&made_from);
            }
        }
        serde_json::to_string(&sets).map_err(refused)
    }
}

pub(crate) fn invalid_emit(index: usize, reason: &str) -> JsValue {
    let error: JsValue = BindingError::new(
        Code::InvalidEmit,
        format!("emit {index} is invalid: {reason}"),
    )
    .into();
    let details = web_sys::js_sys::Object::new();
    let _ = web_sys::js_sys::Reflect::set(
        &details,
        &"index".into(),
        &JsValue::from(u32::try_from(index).unwrap_or(u32::MAX)),
    );
    let _ = web_sys::js_sys::Reflect::set(&details, &"reason".into(), &JsValue::from_str(reason));
    let _ = web_sys::js_sys::Reflect::set(&error, &"details".into(), &details);
    error
}
