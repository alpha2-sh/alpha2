use crate::{Generator, MadeByPlugin, MediaFingerprint, ProviderSource};
use alpha2_media::{ColorMetadata, SourceId};
use alpha2_time::TimeRange;
use serde::{Deserialize, Serialize};

/// Which processor made a derived media source. Recorded for hosts; the engine never reads it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SourceMadeBy {
    /// The processor's reverse-DNS id, 1 to [`crate::MAX_DATA_LABEL_BYTES`] bytes.
    pub processor: String,
    /// The processor's output-contract version, at least 1.
    pub version: u32,
    /// The descriptor output name that produced this file (for example `audio` or `matte`),
    /// 1 to [`crate::MAX_DATA_ID_BYTES`] bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The parameters it ran with.
    #[serde(
        default,
        serialize_with = "crate::free_json::serialize",
        deserialize_with = "crate::free_json::deserialize"
    )]
    pub params: serde_json::Map<String, serde_json::Value>,
    /// The source that was processed, when derived from a project source; provenance only, not
    /// enforced as a live reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<SourceId>,
    /// The input clock range that was processed, in media ticks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TimeRange>,
    /// What the host found at the input source when this derived media was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_fingerprint: Option<MediaFingerprint>,
    /// The plugin that ran, when the processor was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<MadeByPlugin>,
}

impl SourceMadeBy {
    /// Whether every recorded provenance field is well formed.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.processor.is_empty()
            && self.processor.len() <= crate::MAX_DATA_LABEL_BYTES
            && self.version >= 1
            && self
                .output
                .as_deref()
                .is_none_or(|name| !name.is_empty() && name.len() <= crate::MAX_DATA_ID_BYTES)
            && self
                .source_id
                .as_ref()
                .is_none_or(|id| !id.as_str().is_empty())
            && self
                .range
                .is_none_or(|range| range.start().ticks() >= 0 && !range.is_empty())
            && self
                .input_fingerprint
                .as_ref()
                .is_none_or(MediaFingerprint::is_valid)
            && self.plugin.as_ref().is_none_or(MadeByPlugin::is_valid)
    }
}

/// A host-resolved media resource.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct MediaSource {
    /// Stable source identity.
    pub id: SourceId,
    /// Opaque URI or host locator; the engine does not open it. Required except for
    /// [`MediaKind::Generated`], [`MediaKind::Composition`] and [`MediaKind::Adjustment`] sources,
    /// which have none.
    #[serde(default)]
    pub locator: String,
    /// Media payload domain.
    pub kind: MediaKind,
    /// The color a [`MediaKind::Video`] source's pictures are in, overriding frame and stream
    /// tags on every host. Recorded at import or declared to correct missing or wrong tags;
    /// `None` leaves the tags in charge. A range the decoder already converted is not overridden.
    /// Stills are always read as sRGB code values.
    #[serde(default)]
    pub color_metadata: Option<ColorMetadata>,
    /// Whether the media has an audio stream. This is a fact of the file, recorded the same by
    /// every host whether or not it can decode the stream; a host that cannot plays the source
    /// silent.
    ///
    /// [`MediaKind::Audio`] always does. A [`MediaKind::Video`] source must declare it for its
    /// clips on a visual track to contribute to the mix.
    #[serde(default)]
    pub has_audio: bool,
    /// What a [`MediaKind::Generated`] source draws; present exactly for that kind.
    #[serde(default)]
    pub generator: Option<Generator>,
    /// The composition a [`MediaKind::Composition`] source shows; present exactly for that kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition: Option<crate::CompositionId>,
    /// What the host found at the locator when the project recorded it, so another host can tell
    /// whether media it finds is the same. Generated sources have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<MediaFingerprint>,
    /// The extension provider and settings that supply this source's media when the host's own
    /// decoders do not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderSource>,
    /// Which processor made this derived media source, when a processor produced it.
    /// Non-host-supplied sources have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_by: Option<SourceMadeBy>,
}

impl MediaSource {
    /// Creates a silent-by-default source without explicit color metadata.
    #[must_use]
    pub fn new(id: SourceId, locator: impl Into<String>, kind: MediaKind) -> Self {
        Self {
            id,
            locator: locator.into(),
            kind,
            color_metadata: None,
            has_audio: false,
            generator: None,
            composition: None,
            fingerprint: None,
            provider: None,
            made_by: None,
        }
    }

    /// Creates a source the engine draws itself.
    #[must_use]
    pub const fn generated(id: SourceId, generator: Generator) -> Self {
        Self {
            id,
            locator: String::new(),
            kind: MediaKind::Generated,
            color_metadata: None,
            has_audio: false,
            generator: Some(generator),
            composition: None,
            fingerprint: None,
            provider: None,
            made_by: None,
        }
    }

    /// Creates a source that shows composition `composition`.
    #[must_use]
    pub const fn composition(id: SourceId, composition: crate::CompositionId) -> Self {
        Self {
            id,
            locator: String::new(),
            kind: MediaKind::Composition,
            color_metadata: None,
            has_audio: false,
            generator: None,
            composition: Some(composition),
            fingerprint: None,
            provider: None,
            made_by: None,
        }
    }

    /// Creates an adjustment source: its clips have no picture of their own and apply their
    /// composition to what is composited beneath them.
    #[must_use]
    pub const fn adjustment(id: SourceId) -> Self {
        Self {
            id,
            locator: String::new(),
            kind: MediaKind::Adjustment,
            color_metadata: None,
            has_audio: false,
            generator: None,
            composition: None,
            fingerprint: None,
            provider: None,
            made_by: None,
        }
    }

    /// Returns whether a host supplies this source's media; the engine draws generated and
    /// composition sources itself, and an adjustment source has no media.
    #[must_use]
    pub const fn is_host_supplied(&self) -> bool {
        !matches!(
            self.kind,
            MediaKind::Generated | MediaKind::Composition | MediaKind::Adjustment
        )
    }

    /// Returns whether this source can contribute samples to the audio mix.
    #[must_use]
    pub const fn is_audible(&self) -> bool {
        matches!(self.kind, MediaKind::Audio) || self.has_audio
    }

    /// Returns declared color metadata or the SDR BT.709 limited-range fallback.
    #[must_use]
    pub fn effective_color_metadata(&self) -> ColorMetadata {
        self.color_metadata.unwrap_or_default()
    }

    /// Returns the declared color of a video source, which overrides frame and stream tags;
    /// `None` for an undeclared source and for every other kind.
    #[must_use]
    pub fn declared_video_color(&self) -> Option<ColorMetadata> {
        self.color_metadata
            .filter(|_| matches!(self.kind, MediaKind::Video))
    }
}

/// The payload domain of a source.
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    /// A video stream, potentially with an audio stream.
    Video,
    /// An audio stream.
    Audio,
    /// A still visual image.
    Image,
    /// A picture the engine draws from the source's [`Generator`]; the host supplies nothing.
    Generated,
    /// A composition of the project, drawn with the source time as its own time. The host
    /// supplies only the media its nodes read.
    Composition,
    /// No picture of its own: a clip of it on a video track applies its composition, masks,
    /// opacity and blend mode to everything composited beneath it, its `clip` nodes reading that
    /// backdrop. The source has only an ID and this kind.
    Adjustment,
}
