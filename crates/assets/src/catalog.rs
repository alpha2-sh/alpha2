//! The host's catalog of originals and proxies, and which one a purpose reads.

use alpha2_media::SourceId;
use alpha2_model::{ColorPipeline, HdrSources, MediaFingerprint};
use alpha2_time::FrameRate;
use serde::{Deserialize, Serialize};

use crate::evidence::{compare, duration_tolerance, rates_agree};

/// Every source's media as one host currently sees it. Runtime state, never stored in a project.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct AssetCatalog {
    /// One entry per source the host knows.
    #[serde(default)]
    pub assets: Vec<AssetEntry>,
}

impl AssetCatalog {
    /// A catalog of `assets`.
    #[must_use]
    pub const fn new(assets: Vec<AssetEntry>) -> Self {
        Self { assets }
    }

    /// The entry for `source`, if the host knows it.
    #[must_use]
    pub fn entry(&self, source: &SourceId) -> Option<&AssetEntry> {
        self.assets.iter().find(|entry| &entry.source_id == source)
    }

    /// Checks that every fingerprint is well formed ([`MediaFingerprint::malformed_part`]).
    ///
    /// A malformed fingerprint, such as an uppercase hash, would otherwise compare as different
    /// media. Hosts should validate catalogs they did not build.
    ///
    /// # Errors
    /// Returns the first malformed fingerprint, with its source and place.
    pub fn validate(&self) -> Result<(), CatalogError> {
        for entry in &self.assets {
            let error = |place: String, part: &'static str| CatalogError {
                source_id: entry.source_id.clone(),
                place,
                part,
            };
            if let OriginalState::Online { fingerprint } = &entry.original
                && let Some(part) = fingerprint.malformed_part()
            {
                return Err(error("the original's fingerprint".into(), part));
            }
            for proxy in &entry.proxies {
                if let Some(part) = proxy.made_from.malformed_part() {
                    return Err(error(format!("proxy {}'s made_from", proxy.id), part));
                }
            }
        }
        Ok(())
    }
}

/// A fingerprint in a catalog that is not well formed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct CatalogError {
    /// The source whose entry holds it.
    pub source_id: SourceId,
    /// Which fingerprint of the entry, in words.
    pub place: String,
    /// The malformed part, by its field name.
    pub part: &'static str,
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "source {}: {} has a malformed {}",
            self.source_id.as_str(),
            self.place,
            self.part
        )
    }
}

impl std::error::Error for CatalogError {}

/// One source's media.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct AssetEntry {
    /// The project source.
    pub source_id: SourceId,
    /// The host's revision of the source's media. Relinking bumps it and makes older proxies
    /// stale.
    pub revision: u64,
    /// The original media.
    pub original: OriginalState,
    /// Proxies made from the original, in the host's order of preference.
    #[serde(default)]
    pub proxies: Vec<ProxyVariant>,
    /// Whether the original's pictures have alpha that the host shows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alpha: bool,
    /// Why the host decodes the original's video without the alpha it carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_dropped: Option<String>,
    /// Every audio stream of the original in container order, which a clip's `audio.stream`
    /// counts over. Absent when the host did not list them; clips' stream and channel choices
    /// are then not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_streams: Option<Vec<AudioStreamFacts>>,
    /// The original ends before the media it declares, as a download or a recording that stopped
    /// does. Its fingerprint's duration is that of the media it holds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut_short: bool,
}

/// One audio stream of an original or a proxy, as the host probed it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct AudioStreamFacts {
    /// Channels the stream decodes to.
    pub channels: u32,
    /// Whether a clip without `audio.stream` plays this stream.
    #[serde(default)]
    pub default: bool,
    /// The codec, by the host's name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// The speaker of each channel as `FFmpeg` channel names, when the stream declares them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Vec<String>>,
    /// The stream's language tag, when tagged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The stream's title tag, when tagged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl AudioStreamFacts {
    /// A stream of `channels` channels, played by default when `default`.
    #[must_use]
    pub const fn new(channels: u32, default: bool) -> Self {
        Self {
            channels,
            default,
            codec: None,
            layout: None,
            language: None,
            title: None,
        }
    }
}

impl AssetEntry {
    /// An entry for `source_id` at `revision`.
    #[must_use]
    pub const fn new(source_id: SourceId, revision: u64, original: OriginalState) -> Self {
        Self {
            source_id,
            revision,
            original,
            proxies: Vec::new(),
            alpha: false,
            alpha_dropped: None,
            audio_streams: None,
            cut_short: false,
        }
    }
}

/// Whether the original media can be read.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum OriginalState {
    /// Readable; `fingerprint` is what the host found.
    Online {
        /// Evidence of the media found.
        fingerprint: MediaFingerprint,
    },
    /// Linked once, but its bytes cannot be reached now.
    Offline {
        /// The path looked up, when the host had one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Readable, but this host cannot decode it.
    Unsupported {
        /// Why, in words.
        reason: String,
    },
}

/// A lighter copy of a source's media.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyVariant {
    /// The host's identity for the proxy.
    pub id: String,
    /// The source revision it was made from.
    pub source_revision: u64,
    /// Evidence of the original it was made from.
    pub made_from: MediaFingerprint,
    /// Displayed width in pixels.
    pub width: u32,
    /// Displayed height in pixels.
    pub height: u32,
    /// Frame rate; must match the original for timestamps to map one to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<FrameRate>,
    /// Its duration in ticks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ticks: Option<i64>,
    /// Its audio sample rate, when it carries audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_sample_rate: Option<u32>,
    /// Whether its pictures have alpha that the host shows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alpha: bool,
    /// Every audio stream of the proxy in container order, which a clip's `audio.stream` counts
    /// over as in the original. Absent when it holds only the original's default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_streams: Option<Vec<AudioStreamFacts>>,
    /// The color pipeline baked in by tone mapping ([`color_pipeline_fingerprint`]); absent when
    /// the proxy carries the original signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_pipeline: Option<String>,
    /// Whether it is ready.
    pub state: ProxyState,
}

impl ProxyVariant {
    fn audio_stream_count(&self) -> usize {
        self.audio_streams
            .as_ref()
            .map_or(usize::from(self.audio_sample_rate.is_some()), Vec::len)
    }
}

/// A proxy's generation state.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum ProxyState {
    /// Made and readable.
    Ready,
    /// Readable, but made by another recipe than the host's maker follows now.
    Outdated,
    /// Being made.
    Generating,
    /// Making it failed.
    Failed {
        /// Why, in words.
        reason: String,
    },
}

/// What media is read for.
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MediaPurpose {
    /// Interactive playback: the original, else a proxy.
    Preview,
    /// Lighter interactive playback: a proxy, else the original.
    PreviewProxy,
    /// A small still: a proxy, else the original.
    Thumbnail,
    /// Editing away from the originals: a proxy, else the original.
    RemoteEdit,
    /// The delivered render: the original only.
    ExportOriginal,
    /// A render from proxies: a proxy, else the original.
    ExportProxy,
}

impl MediaPurpose {
    /// Whether the purpose is a render someone receives.
    #[must_use]
    pub const fn is_export(self) -> bool {
        matches!(self, Self::ExportOriginal | Self::ExportProxy)
    }
}

/// Which media a purpose reads for one source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "media", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Selection {
    /// The original.
    Original,
    /// A proxy.
    Proxy {
        /// The proxy's identity.
        id: String,
    },
    /// Nothing usable.
    Unavailable,
}

/// Why a proxy cannot stand in for its source.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProxyProblem {
    /// Made from an earlier revision.
    StaleRevision,
    /// A different color pipeline is baked in.
    StaleColorPipeline,
    /// Not made yet.
    Pending,
    /// Making it failed.
    Failed {
        /// Why, in words.
        reason: String,
    },
    /// Made by another recipe than the host's maker follows now. It is read only when nothing
    /// else can be.
    Outdated,
    /// It does not stand in for the original.
    Invalid {
        /// What differs.
        reasons: Vec<ProxyMismatch>,
    },
}

/// A way a proxy differs from its original.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProxyMismatch {
    /// It was made from other media.
    MadeFrom,
    /// Its frame rate differs, so timestamps do not map one to one.
    FrameRate,
    /// Its duration differs by more than [`duration_tolerance`].
    Duration,
    /// Its picture's shape differs, as a wrong rotation would make it.
    Aspect,
    /// It has no audio where the original has.
    AudioMissing,
    /// Its pictures are opaque, and the original's are not.
    Alpha,
    /// Its audio sample rate differs.
    AudioSampleRate,
    /// It does not have as many audio streams, and a clip names one by its number.
    AudioStreams,
}

/// A color pipeline's identity, as a proxy that bakes it in records it.
#[must_use]
pub fn color_pipeline_fingerprint(pipeline: &ColorPipeline) -> String {
    let hdr = match pipeline.hdr {
        HdrSources::Reject => "reject",
        HdrSources::ToneMap => "tone_map",
    };
    format!("hdr={hdr};peak={}", pipeline.hdr_peak_nits)
}

/// Why `proxy` cannot stand in for the source of `entry`, or `None` when it can.
///
/// `reference` is the best evidence of the recorded media: the found media unless it mismatches
/// the recording, otherwise the recording itself. `named_streams` are the audio streams of the
/// source that are read by their number (`audio.stream`).
#[must_use]
pub fn proxy_problem(
    entry: &AssetEntry,
    proxy: &ProxyVariant,
    reference: Option<&MediaFingerprint>,
    pipeline: &ColorPipeline,
    named_streams: &[u32],
) -> Option<ProxyProblem> {
    match &proxy.state {
        ProxyState::Generating => return Some(ProxyProblem::Pending),
        ProxyState::Failed { reason } => {
            return Some(ProxyProblem::Failed {
                reason: reason.clone(),
            });
        }
        ProxyState::Ready | ProxyState::Outdated => {}
    }
    if proxy.source_revision != entry.revision {
        return Some(ProxyProblem::StaleRevision);
    }
    if proxy
        .color_pipeline
        .as_ref()
        .is_some_and(|baked| *baked != color_pipeline_fingerprint(pipeline))
    {
        return Some(ProxyProblem::StaleColorPipeline);
    }
    let mut reasons = reference
        .map(|reference| proxy_mismatches(proxy, reference))
        .unwrap_or_default();
    if entry.alpha && !proxy.alpha {
        reasons.push(ProxyMismatch::Alpha);
    }
    if !named_streams.is_empty()
        && let Some(streams) = &entry.audio_streams
        && streams.len() != proxy.audio_stream_count()
    {
        reasons.push(ProxyMismatch::AudioStreams);
    }
    if !reasons.is_empty() {
        return Some(ProxyProblem::Invalid { reasons });
    }
    (proxy.state == ProxyState::Outdated).then_some(ProxyProblem::Outdated)
}

/// How `proxy` differs from `reference`, the evidence of its original: the part of
/// [`proxy_problem`] that needs no catalog.
#[must_use]
pub fn proxy_mismatches(proxy: &ProxyVariant, reference: &MediaFingerprint) -> Vec<ProxyMismatch> {
    let mut reasons = Vec::new();
    if !compare(reference, &proxy.made_from).is_acceptable() {
        reasons.push(ProxyMismatch::MadeFrom);
    }
    let streams = reference.streams.as_ref();
    let video = streams.and_then(|streams| streams.video.as_ref());
    if let (Some(original), Some(proxied)) =
        (video.and_then(|video| video.frame_rate), proxy.frame_rate)
        && !rates_agree(original, proxied)
    {
        reasons.push(ProxyMismatch::FrameRate);
    }
    // Fall back to the proxy's rates when the reference records none.
    let tolerance = duration_tolerance(
        &[video.and_then(|video| video.frame_rate), proxy.frame_rate],
        &[
            streams.and_then(|streams| Some(streams.audio.as_ref()?.sample_rate)),
            proxy.audio_sample_rate,
        ],
    );
    if let (Some(original), Some(duration)) = (
        reference.duration_ticks.map(alpha2_time::MediaTime::ticks),
        proxy.duration_ticks,
    ) && original.abs_diff(duration) > tolerance
    {
        reasons.push(ProxyMismatch::Duration);
    }
    if let Some(video) = video
        && !aspects_agree((video.width, video.height), (proxy.width, proxy.height))
    {
        reasons.push(ProxyMismatch::Aspect);
    }
    if let Some(audio) = streams.and_then(|streams| streams.audio.as_ref()) {
        match proxy.audio_sample_rate {
            None => reasons.push(ProxyMismatch::AudioMissing),
            Some(rate) if rate != audio.sample_rate => {
                reasons.push(ProxyMismatch::AudioSampleRate);
            }
            Some(_) => {}
        }
    }
    reasons
}

/// Whether two aspect ratios agree within 2 %, allowing for scaling rounded to even sizes.
fn aspects_agree(original: (u32, u32), proxy: (u32, u32)) -> bool {
    let aspect = |(width, height): (u32, u32)| f64::from(width) / f64::from(height.max(1));
    let (a, b) = (aspect(original), aspect(proxy));
    (a - b).abs() <= a.max(b) * 0.02
}

/// The media `purpose` reads for `entry`, with `reference` and `named_streams` as in
/// [`proxy_problem`].
///
/// Preview prefers the original and an original export requires it; other purposes prefer a
/// proxy. Stale or invalid proxies are never selected, and an outdated one only where a proxy is
/// allowed and there is nothing else to read.
#[must_use]
pub fn select(
    entry: &AssetEntry,
    purpose: MediaPurpose,
    reference: Option<&MediaFingerprint>,
    pipeline: &ColorPipeline,
    named_streams: &[u32],
) -> Selection {
    let original = matches!(entry.original, OriginalState::Online { .. });
    let proxy = |wanted: Option<&ProxyProblem>| {
        entry
            .proxies
            .iter()
            .find(|proxy| {
                proxy_problem(entry, proxy, reference, pipeline, named_streams).as_ref() == wanted
            })
            .map(|proxy| Selection::Proxy {
                id: proxy.id.clone(),
            })
    };
    let ready = || proxy(None);
    let original = || original.then_some(Selection::Original);
    let chosen = match purpose {
        MediaPurpose::Preview => original().or_else(ready),
        MediaPurpose::PreviewProxy
        | MediaPurpose::Thumbnail
        | MediaPurpose::RemoteEdit
        | MediaPurpose::ExportProxy => ready().or_else(original),
        MediaPurpose::ExportOriginal => return original().unwrap_or(Selection::Unavailable),
    };
    chosen
        .or_else(|| proxy(Some(&ProxyProblem::Outdated)))
        .unwrap_or(Selection::Unavailable)
}
