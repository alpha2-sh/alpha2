//! The loaded project's audio: its mixer, the uploaded source audio, and what the last mix
//! missed. Both browser renderers (GPU and CPU) answer audio calls through it, so mixing never
//! needs a GPU.

use alpha2_audio::{SettlingHorizon, TransportState};
use alpha2_engine::{AudioContinuity, AudioRenderer, AudioTap, EngineProject};
use alpha2_media::{Speaker, SpeakerLayout};
use alpha2_time::MediaTime;
use wasm_bindgen::prelude::*;

use crate::audio_store::{AudioStore, UploadRefusal, UploadSamples};
use crate::error::Code;
use crate::interop::audio_span;
use crate::web::{coded_error, internal_error, invalid_input, invalid_state, typed_error};

/// The speakers an upload's `layout` names: an array of `FFmpeg` channel names, or a channel
/// count for its default layout.
fn speaker_layout(layout: &JsValue) -> Option<SpeakerLayout> {
    if let Some(count) = layout.as_f64() {
        if count.fract() != 0.0 || !(1.0..=64.0).contains(&count) {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return SpeakerLayout::default_for(count as usize);
    }
    if !web_sys::js_sys::Array::is_array(layout) {
        return None;
    }
    let speakers = web_sys::js_sys::Array::from(layout)
        .iter()
        .map(|name| name.as_string().and_then(|name| Speaker::from_name(&name)))
        .collect::<Option<Vec<_>>>()?;
    SpeakerLayout::new(&speakers)
}

fn follow_policy(audio: &mut AudioRenderer, continuity: AudioContinuity) {
    audio.set_continuity(continuity);
    audio.set_settling_horizon(match continuity {
        AudioContinuity::Exact => SettlingHorizon::Exact,
        AudioContinuity::ContinueSmallGaps => SettlingHorizon::Live,
    });
}

pub(crate) struct ProjectAudio {
    audio: Option<AudioRenderer>,
    /// What `renderAudio` does with a small step outside an export; an export is always exact.
    continuity: AudioContinuity,
    sources: AudioStore,
    missing: Vec<String>,
    taps: Vec<AudioTap>,
    levels: bool,
    loudness_configured: bool,
    mixed_frames: usize,
}

impl Default for ProjectAudio {
    fn default() -> Self {
        Self {
            audio: None,
            continuity: AudioContinuity::Exact,
            sources: AudioStore::default(),
            missing: Vec::new(),
            taps: Vec::new(),
            levels: false,
            loudness_configured: false,
            mixed_frames: 0,
        }
    }
}

impl ProjectAudio {
    pub(crate) fn prepare_for(
        &mut self,
        snapshot: &EngineProject,
        exporting: bool,
    ) -> Result<Option<AudioRenderer>, JsValue> {
        let live = !exporting
            && self.continuity == AudioContinuity::ContinueSmallGaps
            && !self.loudness_configured;
        if live
            && self
                .audio
                .as_mut()
                .is_some_and(|audio| audio.follow(snapshot))
        {
            return Ok(None);
        }
        self.mixer_for(snapshot).map(Some)
    }

    fn mixer_for(&self, snapshot: &EngineProject) -> Result<AudioRenderer, JsValue> {
        let mut audio = AudioRenderer::with_taps(snapshot, 2, crate::AUDIO_BLOCK, &self.taps)
            .or_else(|_| AudioRenderer::new(snapshot, 2, crate::AUDIO_BLOCK))
            .map_err(|error| typed_error(&error))?;
        // Loading ends any export, so the renderer mixes for preview.
        follow_policy(&mut audio, self.continuity);
        audio.set_levels(self.levels);
        Ok(audio)
    }

    /// Installs what [`Self::prepare_for`] readied for `snapshot`, replacing `previous`.
    /// Uploaded audio is kept for sources whose identity is unchanged and dropped for the rest,
    /// or for all when the project sample rate changes.
    pub(crate) fn install(
        &mut self,
        previous: Option<&EngineProject>,
        snapshot: &EngineProject,
        rebuilt: Option<AudioRenderer>,
    ) {
        let sample_rate = snapshot.project().settings.sample_rate;
        match previous {
            Some(previous) if self.sources.sample_rate() == sample_rate => {
                let stale =
                    crate::project_cache::stale_sources(previous.project(), snapshot.project());
                self.sources
                    .retain_sources(|source| !stale.contains(source));
            }
            _ => self.sources = AudioStore::new(sample_rate),
        }
        self.mixed_frames = 0;
        if let Some(audio) = rebuilt {
            if audio.taps() != self.taps.len() {
                self.taps.clear();
            }
            self.loudness_configured = false;
            self.audio = Some(audio);
        }
    }

    /// `uploadAudioBlock`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload_block(
        &mut self,
        source_id: &str,
        start_sample: i64,
        sample_rate: u32,
        layout: &JsValue,
        samples: &web_sys::js_sys::Float32Array,
        ends_source: Option<bool>,
        stream: Option<u32>,
    ) -> Result<(), JsValue> {
        let speakers = speaker_layout(layout).ok_or_else(|| {
            invalid_input(format!(
                "invalid audio upload for source {source_id}: its layout must be 1 to 24 FFmpeg \
                 channel names, or a channel count from 1 to 24"
            ))
        })?;
        let length = samples.length() as usize;
        let refused = |refusal| match refusal {
            UploadRefusal::WrongRate { expected } => invalid_input(format!(
                "invalid audio upload for source {source_id}: it is at {sample_rate} Hz, and \
                 audio is uploaded at the project's rate, {expected} Hz"
            )),
            UploadRefusal::Planes => invalid_input(format!(
                "invalid audio upload for source {source_id}: its {length} samples are not a \
                 full plane of one length for each of its {} speakers",
                speakers.channels()
            )),
            // Not fatal: the store keeps what it held, and a smaller upload fits.
            UploadRefusal::TooLarge => coded_error(
                Code::RESOURCE_LIMIT,
                format!(
                    "audio upload of {length} samples for source {source_id} is more than one \
                     window holds: at most 600 s, and at most the {} MiB every source shares",
                    crate::audio_store::MAX_RETAINED_BYTES >> 20,
                ),
            ),
        };
        // Checked by length before copying, since wasm memory never shrinks.
        self.sources
            .admits(sample_rate, speakers.channels(), length)
            .map_err(refused)?;
        self.sources
            .upload_from(
                source_id,
                stream,
                start_sample,
                sample_rate,
                speakers,
                &JsSamples(samples),
                ends_source.unwrap_or(false),
            )
            .map_err(refused)
    }

    pub(crate) fn release_source(&mut self, source_id: &str) -> bool {
        self.sources.release(source_id)
    }

    pub(crate) fn clear_sources(&mut self) {
        self.sources.clear();
    }

    pub(crate) fn retained_frames(&self) -> u32 {
        u32::try_from(self.sources.retained_frames()).unwrap_or(u32::MAX)
    }

    pub(crate) fn retained_bytes(&self) -> u32 {
        u32::try_from(self.sources.retained_bytes()).unwrap_or(u32::MAX)
    }

    /// `audioRetainedWindows`.
    pub(crate) fn retained_windows(
        &self,
        source_id: &str,
        stream: Option<u32>,
    ) -> Result<String, JsValue> {
        let windows: Vec<_> = self
            .sources
            .windows(source_id, stream)
            .into_iter()
            .map(|(start, end)| serde_json::json!({ "startSample": start, "endSample": end }))
            .collect();
        serde_json::to_string(&windows).map_err(|error| internal_error(error.to_string()))
    }

    pub(crate) fn trim_before(&mut self, source_id: &str, ticks: i64) {
        self.sources.trim_before(source_id, MediaTime(ticks));
    }

    /// `setAudioContinuity`; an `exporting` renderer stays exact until its export ends.
    pub(crate) fn set_continuity(&mut self, policy: &str, exporting: bool) -> Result<(), JsValue> {
        let continuity = match policy {
            "exact" => AudioContinuity::Exact,
            "continue-small-gaps" => AudioContinuity::ContinueSmallGaps,
            _ => {
                return Err(invalid_input(format!(
                    "audio continuity is \"exact\" or \"continue-small-gaps\", not {policy:?}"
                )));
            }
        };
        self.continuity = continuity;
        if !exporting && let Some(audio) = self.audio.as_mut() {
            follow_policy(audio, continuity);
        }
        Ok(())
    }

    pub(crate) fn reset(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            audio.reset();
        }
    }

    /// `audioNeeds`, or `audioNeedsAhead`.
    pub(crate) fn needs(
        &self,
        project: Option<&EngineProject>,
        start_sample: i64,
        frames: u32,
        ahead: bool,
    ) -> Result<String, JsValue> {
        let project = project.ok_or_else(|| invalid_state("no project is loaded"))?;
        let audio = self.renderer()?;
        audio_span(audio.sample_rate(), start_sample, frames)?;
        let needs = if ahead {
            audio.audio_needs_ahead(project, start_sample, frames as usize)
        } else {
            audio.audio_needs(project, start_sample, frames as usize)
        }
        .map_err(|error| typed_error(&error))?;
        let needs: Vec<_> = needs
            .iter()
            .map(|need| {
                let mut entry = serde_json::json!({
                    "sourceId": need.source_id.as_str(),
                    "startTicks": need.source_range.start().ticks().to_string(),
                    "endTicks": need.source_range.end().ticks().to_string(),
                });
                if let Some(stream) = need.stream {
                    entry["stream"] = stream.into();
                }
                entry
            })
            .collect();
        serde_json::to_string(&needs).map_err(|error| internal_error(error.to_string()))
    }

    /// `renderAudio`.
    pub(crate) fn render(
        &mut self,
        project: Option<&EngineProject>,
        start_sample: i64,
        frames: u32,
        playing: bool,
    ) -> Result<Vec<f32>, JsValue> {
        if usize::try_from(frames).map_or(true, |frames| frames > crate::AUDIO_BLOCK) {
            return Err(invalid_input(format!(
                "renderAudio mixes at most {} samples per channel a call (audioMaxBlock), not {frames}",
                crate::AUDIO_BLOCK
            )));
        }
        let project = project.ok_or_else(|| invalid_state("no project is loaded"))?;
        let audio = self
            .audio
            .as_mut()
            .ok_or_else(|| invalid_state("this project has no audio renderer"))?;
        let transport = if playing {
            TransportState::Playing
        } else {
            TransportState::Stopped
        };
        let status = audio
            .render(
                project,
                start_sample,
                frames as usize,
                &self.sources,
                transport,
            )
            .map_err(|error| typed_error(&error))?;
        self.missing = status
            .missing_sources
            .iter()
            .map(ToString::to_string)
            .collect();
        self.mixed_frames = status.frames;
        let channels = audio.channels();
        let mut output = Vec::with_capacity(channels * status.frames);
        for channel in 0..channels {
            output.extend_from_slice(&audio.channel(channel)[..status.frames]);
        }
        Ok(output)
    }

    pub(crate) fn set_taps(
        &mut self,
        project: Option<&EngineProject>,
        taps: &str,
    ) -> Result<(), JsValue> {
        let taps: Vec<AudioTap> = serde_json::from_str(taps).map_err(|error| {
            invalid_input(format!(
                "audio taps are a JSON array of {{ node: {{ track }} or {{ bus }}, tap }}: {error}"
            ))
        })?;
        let project = project.ok_or_else(|| invalid_state("no project is loaded"))?;
        self.renderer_mut()?.set_taps(project, &taps).map_err(|_| {
            invalid_input(format!(
                "an audio tap names a track or bus of the project, and there are at most {} taps",
                alpha2_engine::MAX_AUDIO_TAPS
            ))
        })?;
        self.taps = taps;
        self.mixed_frames = 0;
        Ok(())
    }

    pub(crate) fn tap_channel(&self, index: u32, channel: u32) -> Vec<f32> {
        self.audio.as_ref().map_or_else(Vec::new, |audio| {
            let plane = audio.tap_channel(index as usize, channel as usize);
            plane[..self.mixed_frames.min(plane.len())].to_vec()
        })
    }

    pub(crate) fn set_levels(&mut self, enabled: bool) {
        self.levels = enabled;
        if let Some(audio) = self.audio.as_mut() {
            audio.set_levels(enabled);
        }
    }

    pub(crate) fn levels(&self) -> Result<String, JsValue> {
        let levels = self.audio.as_ref().map_or(&[][..], AudioRenderer::levels);
        serde_json::to_string(levels).map_err(|error| internal_error(error.to_string()))
    }

    pub(crate) fn set_loudness_metering(&mut self, enabled: bool) -> Result<(), JsValue> {
        self.loudness_configured = true;
        self.renderer_mut()?
            .set_loudness_metering(enabled)
            .map_err(|error| typed_error(&error))
    }

    pub(crate) fn loudness_report(&self) -> String {
        self.audio.as_ref().map_or_else(
            || "null".to_owned(),
            |renderer| {
                renderer.loudness_report().map_or_else(
                    || "null".to_owned(),
                    |report| {
                        alpha2_engine::loudness::mix_report_json(
                            &report,
                            renderer.limiter_threshold(),
                        )
                    },
                )
            },
        )
    }

    pub(crate) fn set_output_loudness_metering(&mut self, enabled: bool) -> Result<(), JsValue> {
        self.loudness_configured = true;
        self.renderer_mut()?
            .set_output_loudness_metering(enabled)
            .map_err(|error| typed_error(&error))
    }

    pub(crate) fn output_loudness_report(&self) -> String {
        self.audio
            .as_ref()
            .and_then(AudioRenderer::output_loudness_report)
            .map_or_else(
                || "null".to_owned(),
                |report| alpha2_engine::loudness::report_json(&report),
            )
    }

    pub(crate) fn set_normalization_gain_db(&mut self, gain_db: f64) -> Result<(), JsValue> {
        self.loudness_configured = true;
        self.renderer_mut()?
            .set_normalization_gain_db(gain_db)
            .map_err(|error| typed_error(&error))
    }

    pub(crate) fn missing_sources(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.missing).map_err(|error| internal_error(error.to_string()))
    }

    pub(crate) fn channels(&self) -> u32 {
        self.audio.as_ref().map_or(0, |audio| {
            u32::try_from(audio.channels()).unwrap_or(u32::MAX)
        })
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.audio.as_ref().map_or(0, AudioRenderer::sample_rate)
    }

    /// Readies the mixer for an export: fresh DSP state, exact continuity, and blocks held back
    /// until every source they read has arrived.
    pub(crate) fn begin_export(&mut self) {
        // The renderer resets on any jump itself; this covers an export starting exactly where
        // preview stopped.
        if let Some(audio) = self.audio.as_mut() {
            follow_policy(audio, AudioContinuity::Exact);
            audio.reset();
            audio.set_hold_incomplete_blocks(true);
        }
    }

    pub(crate) fn end_export(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            audio.set_hold_incomplete_blocks(false);
            follow_policy(audio, self.continuity);
            let removed = audio.set_normalization_gain_db(0.0);
            debug_assert!(removed.is_ok(), "zero is a gain");
        }
    }

    fn renderer(&self) -> Result<&AudioRenderer, JsValue> {
        self.audio
            .as_ref()
            .ok_or_else(|| invalid_state("this project has no audio renderer"))
    }

    fn renderer_mut(&mut self) -> Result<&mut AudioRenderer, JsValue> {
        self.audio
            .as_mut()
            .ok_or_else(|| invalid_state("this project has no audio renderer"))
    }
}

/// An upload's JS buffer, copied plane by plane straight into its window instead of into wasm
/// memory first.
struct JsSamples<'a>(&'a web_sys::js_sys::Float32Array);

impl UploadSamples for JsSamples<'_> {
    fn values(&self) -> usize {
        self.0.length() as usize
    }

    fn append(&self, range: std::ops::Range<usize>, plane: &mut Vec<f32>) {
        let from = plane.len();
        plane.resize(from + range.len(), 0.0);
        let index = |at: usize| u32::try_from(at).unwrap_or(u32::MAX);
        self.0
            .subarray(index(range.start), index(range.end))
            .copy_to(&mut plane[from..]);
    }
}
