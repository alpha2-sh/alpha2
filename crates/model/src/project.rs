use crate::diagnose::{PROJECT_ROOT, project_shape};
use crate::problems::{Full, Problems};
use crate::{
    Composition, EffectResource, EffectResourceId, Generator, MasterAudio, MediaKind, MediaSource,
    ModelError, ProjectId, ProjectLoadError, ProjectWriteError, Timeline, TrackKind,
};
use alpha2_diagnose::schema::{Schema, SchemaId};
use alpha2_diagnose::{Diagnostic, Path};
use alpha2_time::{FrameRate, MediaTime};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The newest project-document schema understood by this build.
pub const CURRENT_SCHEMA_VERSION: u32 = 1;
/// Largest project document accepted by [`Project::from_json`].
pub const MAX_PROJECT_JSON_BYTES: usize = 64 * 1024 * 1024;
/// Largest canvas edge accepted by the portable project model.
pub const MAX_CANVAS_DIMENSION: u32 = alpha2_media::MAX_FRAME_DIMENSION;
/// Largest total canvas area accepted before quality scaling.
pub const MAX_CANVAS_PIXELS: u64 = alpha2_media::MAX_FRAME_PIXELS;
/// Supported project audio sample-rate interval.
///
/// 96 kHz is the highest rate an export codec here takes (AAC-LC), and staying below the
/// 120 kHz tick rate keeps every sample on a distinct tick. Faster sources are resampled.
pub const SAMPLE_RATE_RANGE: std::ops::RangeInclusive<u32> = 8_000..=96_000;
/// Maximum number of tracks in one project.
pub const MAX_TRACKS: usize = 256;
/// Maximum number of clips across one project, and of sources in it.
pub const MAX_CLIPS: usize = 100_000;
/// Maximum number of clips on one track.
pub const MAX_CLIPS_PER_TRACK: usize = 4_096;
/// Maximum number of transitions on one track.
pub const MAX_TRANSITIONS_PER_TRACK: usize = 4_096;
/// Maximum number of effect resources in one project.
pub const MAX_EFFECT_RESOURCES: usize = 10_000;
/// The one transition a transition from or to an adjustment clip may run.
pub const ADJUSTMENT_TRANSITION_ID: &str = "alpha2.transition.fade";

/// A complete serializable project document.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Project {
    /// Version used to serialize this document.
    pub schema_version: u32,
    /// Stable identity of this project.
    pub id: ProjectId,
    /// Human-readable project name. It has no semantic meaning.
    pub name: String,
    /// Output-wide timeline settings.
    pub settings: ProjectSettings,
    /// Media resources referenced by clips.
    pub sources: Vec<MediaSource>,
    /// Non-media resources referenced by effect invocations.
    #[serde(default)]
    pub effect_resources: Vec<EffectResource>,
    /// Composition graphs that clips show.
    #[serde(default)]
    pub compositions: Vec<Composition>,
    /// Ordered visual and audio tracks.
    pub timeline: Timeline,
    /// Master bus applied to the summed track audio.
    #[serde(default)]
    pub audio: MasterAudio,
    /// Values derived from media that properties and caption tracks can follow.
    /// At most [`crate::MAX_DATA_SETS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data: Vec<crate::DataSet>,
}

/// The deserialized shape of a [`Project`] before its invariants are checked.
///
/// This is the wire contract the published JSON Schema is derived from; [`Project::validate`]
/// then decides whether a well-shaped document is valid.
#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "Project"))]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectWire {
    /// The schema the document follows (`https://alpha2.sh/schema/project.v1.json`), for editors
    /// and validators. The engine does not read or keep it.
    #[serde(rename = "$schema", default)]
    #[allow(dead_code)]
    pub(crate) schema_url: Option<String>,
    /// Document version. This build reads and writes only [`CURRENT_SCHEMA_VERSION`].
    #[cfg_attr(feature = "schema", schemars(extend("const" = CURRENT_SCHEMA_VERSION)))]
    pub(crate) schema_version: u32,
    /// Stable identity of this project.
    pub(crate) id: ProjectId,
    /// Human-readable project name. It has no semantic meaning.
    pub(crate) name: String,
    /// Output-wide timeline settings.
    pub(crate) settings: ProjectSettings,
    /// Media resources referenced by clips.
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_CLIPS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_CLIPS)))]
    pub(crate) sources: Vec<MediaSource>,
    /// Non-media resources referenced by effect invocations.
    #[serde(default)]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_EFFECT_RESOURCES }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_EFFECT_RESOURCES)))]
    pub(crate) effect_resources: Vec<EffectResource>,
    /// Composition graphs that clips show.
    #[serde(default)]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_COMPOSITIONS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_COMPOSITIONS)))]
    pub(crate) compositions: Vec<Composition>,
    /// Ordered visual and audio tracks.
    pub(crate) timeline: Timeline,
    /// Master bus applied to the summed track audio.
    #[serde(default)]
    pub(crate) audio: MasterAudio,
    /// Values derived from media that properties and caption tracks can follow. At most 1024.
    #[serde(default)]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_DATA_SETS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_DATA_SETS)))]
    pub(crate) data: Vec<crate::DataSet>,
}

impl TryFrom<ProjectWire> for Project {
    type Error = ModelError;

    fn try_from(wire: ProjectWire) -> Result<Self, Self::Error> {
        let project = Self::assemble(wire);
        project.validate()?;
        Ok(project)
    }
}

struct JsonSize(usize);

impl std::io::Write for JsonSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) struct WidestFloats;

impl WidestFloats {
    pub(crate) const TEXT: &[u8] = b"-1.7976931348623157e+308";
}

impl serde_json::ser::Formatter for WidestFloats {
    fn write_f32<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        _: f32,
    ) -> std::io::Result<()> {
        writer.write_all(Self::TEXT)
    }

    fn write_f64<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        _: f64,
    ) -> std::io::Result<()> {
        writer.write_all(Self::TEXT)
    }
}

#[derive(Default)]
struct Drawn<'a> {
    sources: HashSet<&'a alpha2_media::SourceId>,
    pictures: HashSet<&'a alpha2_media::SourceId>,
    generators: Vec<&'a crate::Generator>,
}

impl<'a> Drawn<'a> {
    fn add_picture(
        &mut self,
        id: &'a alpha2_media::SourceId,
        sources: &HashMap<&'a alpha2_media::SourceId, &'a MediaSource>,
    ) -> Option<&'a crate::CompositionId> {
        self.sources.insert(id);
        let source = *sources.get(id)?;
        if !self.pictures.insert(id) {
            return None;
        }
        self.generators.extend(&source.generator);
        source.composition.as_ref()
    }
}

impl Project {
    pub(crate) fn assemble(wire: ProjectWire) -> Self {
        Self {
            schema_version: wire.schema_version,
            id: wire.id,
            name: wire.name,
            settings: wire.settings,
            sources: wire.sources,
            effect_resources: wire.effect_resources,
            compositions: wire.compositions,
            timeline: wire.timeline,
            audio: wire.audio,
            data: wire.data,
        }
    }
}

pub(crate) fn check_form(
    json: &str,
    at: impl FnOnce(&Schema) -> SchemaId,
    path: &Path,
) -> Result<(), ProjectLoadError> {
    let Some(schema) = project_shape() else {
        return Ok(());
    };
    match alpha2_diagnose::forms::check(schema, at(schema), json, path) {
        Some(Diagnostic { path, message, .. }) => Err(ProjectLoadError::Form { path, message }),
        None => Ok(()),
    }
}

/// Reads the forms serde's derived readers take, which are more than the schema has;
/// [`Project::from_json`] is the reader of documents.
impl<'de> Deserialize<'de> for Project {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = ProjectWire::deserialize(deserializer)?;
        Self::try_from(wire).map_err(D::Error::custom)
    }
}

impl Project {
    /// Parses and validates a serialized project document. [`crate::ValidProject::from_json`]
    /// keeps the proof that it is valid.
    ///
    /// A document of another version reports [`ModelError::UnsupportedSchemaVersion`] rather than
    /// a shape error.
    ///
    /// # Errors
    /// [`ProjectLoadError`] for a malformed, unsupported, or structurally invalid document.
    pub fn from_json(json: &str) -> Result<Self, ProjectLoadError> {
        crate::ValidProject::from_json(json).map(crate::ValidProject::into_project)
    }

    pub(crate) fn from_json_unvalidated(json: &str) -> Result<Self, ProjectLoadError> {
        #[derive(Deserialize)]
        struct VersionProbe {
            schema_version: u32,
        }

        let unsupported = |found| {
            ProjectLoadError::InvalidProject(ModelError::UnsupportedSchemaVersion { found })
        };
        let wire =
            crate::tagged::from_json_else_as_derived::<ProjectWire>(json).map_err(|error| {
                match serde_json::from_str(json) {
                    Ok(VersionProbe { schema_version })
                        if schema_version != CURRENT_SCHEMA_VERSION =>
                    {
                        unsupported(schema_version)
                    }
                    _ => ProjectLoadError::Json(error),
                }
            })?;
        if wire.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(unsupported(wire.schema_version));
        }
        check_form(json, Schema::root, &Path::root(PROJECT_ROOT))?;
        Ok(Self::assemble(wire))
    }

    /// The document as compact JSON, refused once it passes [`MAX_PROJECT_JSON_BYTES`], so a
    /// writer never hands out text [`Project::from_json`] would refuse. Writing stops at the cap.
    ///
    /// # Errors
    /// [`ProjectWriteError::TooLarge`] past the cap.
    ///
    /// # Panics
    /// Never; `serde_json` writes UTF-8.
    pub fn to_json(&self) -> Result<String, ProjectWriteError> {
        struct Capped(Vec<u8>);

        impl std::io::Write for Capped {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.0.len() + bytes.len() > MAX_PROJECT_JSON_BYTES {
                    return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut out = Capped(Vec::with_capacity(4096));
        match serde_json::to_writer(&mut out, self) {
            Ok(()) => Ok(String::from_utf8(out.0).expect("serde_json writes UTF-8")),
            Err(error) if error.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge) => {
                Err(ProjectWriteError::TooLarge {
                    maximum: MAX_PROJECT_JSON_BYTES,
                })
            }
            Err(error) => Err(ProjectWriteError::Json(error)),
        }
    }

    /// Whether [`Self::to_json`] would write the document, without writing it.
    ///
    /// # Errors
    /// As [`Self::to_json`].
    pub fn check_json_size(&self) -> Result<(), ProjectWriteError> {
        let mut widest = serde_json::Serializer::with_formatter(JsonSize(0), WidestFloats);
        self.serialize(&mut widest)
            .map_err(ProjectWriteError::Json)?;
        if widest.into_inner().0 <= MAX_PROJECT_JSON_BYTES {
            return Ok(());
        }
        let mut size = JsonSize(0);
        serde_json::to_writer(&mut size, self).map_err(ProjectWriteError::Json)?;
        if size.0 > MAX_PROJECT_JSON_BYTES {
            return Err(ProjectWriteError::TooLarge {
                maximum: MAX_PROJECT_JSON_BYTES,
            });
        }
        Ok(())
    }

    /// The sources a render of this project can read, in source order: each clip's own, and
    /// those read by media nodes its compositions draw.
    ///
    /// From a composition's output the walk follows the inputs each node reads
    /// ([`crate::CompositionReads::needed_inputs`], as the renderer plans them), into group and
    /// composition-source compositions. A composition source counts only where the clip's own
    /// composition draws the clip ([`crate::CompositionReads::draws_clip`]). Unconnected nodes,
    /// unshown compositions, inputs a bypassed node skips and unread group ports read nothing.
    #[must_use]
    pub fn used_sources(&self) -> Vec<&MediaSource> {
        let used = self.drawn().sources;
        self.sources
            .iter()
            .filter(|source| used.contains(&source.id))
            .collect()
    }

    /// The font families the texts a render of this project draws ask for, sorted, as spelled:
    /// those of caption cues, text generators and layouts, runs included. A composition nothing
    /// draws ([`Self::used_sources`]) asks for none.
    #[must_use]
    pub fn font_families(&self) -> BTreeSet<String> {
        let mut families = BTreeSet::new();
        let mut found = |family: &str| {
            if !families.contains(family) {
                families.insert(family.to_owned());
            }
        };
        for generator in self.drawn().generators {
            generator.for_each_font_family(&mut found);
        }
        for captions in self
            .timeline
            .tracks
            .iter()
            .filter_map(|track| track.captions.as_ref())
        {
            let words = captions.from_words.as_ref().and_then(|from| {
                let set = self.data.iter().find(|set| set.id == from.data)?;
                match &set.values {
                    crate::DataValues::Words(words) => Some(words.as_slice()),
                    _ => None,
                }
            });
            captions.for_each_font_family(words, &mut found);
        }
        families
    }

    fn drawn(&self) -> Drawn<'_> {
        let sources = self
            .sources
            .iter()
            .map(|source| (&source.id, source))
            .collect::<HashMap<_, _>>();
        let compositions = self
            .compositions
            .iter()
            .map(|composition| (&composition.id, composition))
            .collect::<HashMap<_, _>>();
        let reads = crate::CompositionReads::new(&compositions);
        let mut drawn = Drawn::default();
        let mut walked = HashSet::new();
        let mut pending = Vec::new();
        for clip in self.timeline.tracks.iter().flat_map(|track| &track.clips) {
            // A composition source is the clip's picture, drawn only where the clip's own
            // composition draws the clip.
            if clip
                .composition
                .as_ref()
                .is_none_or(|reference| reads.draws_clip(&reference.id))
            {
                pending.extend(drawn.add_picture(&clip.source_id, &sources));
            } else {
                drawn.sources.insert(&clip.source_id);
            }
            pending.extend(clip.composition.as_ref().map(|reference| &reference.id));
        }
        // Validation rules out cycles. `walked` also keeps a composition that many clips or groups
        // draw from being walked again.
        while let Some(id) = pending.pop() {
            if !walked.insert(id) {
                continue;
            }
            let Some(composition) = compositions.get(id) else {
                continue;
            };
            let nodes = composition
                .nodes
                .iter()
                .map(|node| (&node.id, node))
                .collect::<HashMap<_, _>>();
            let mut reached = HashSet::new();
            let mut frontier = composition.output.iter().collect::<Vec<_>>();
            while let Some(node) = frontier.pop() {
                let Some(node) = nodes.get(node).filter(|_| reached.insert(node)) else {
                    continue;
                };
                match &node.op {
                    crate::NodeOp::Media { source_id, .. } => {
                        pending.extend(drawn.add_picture(source_id, &sources));
                    }
                    crate::NodeOp::Generator { generator, .. } if !node.bypass => {
                        drawn.generators.push(generator);
                    }
                    crate::NodeOp::Group { composition, .. } => pending.push(composition),
                    _ => {}
                }
                frontier.extend(
                    reads
                        .needed_inputs(node)
                        .into_iter()
                        .filter_map(crate::NodeInput::node),
                );
            }
        }
        drawn
    }

    /// Returns the declared color of the video source `id`, per
    /// [`MediaSource::declared_video_color`]; `None` for an unknown id.
    #[must_use]
    pub fn declared_video_color(
        &self,
        id: &alpha2_media::SourceId,
    ) -> Option<alpha2_media::ColorMetadata> {
        self.sources
            .iter()
            .find(|source| &source.id == id)
            .and_then(MediaSource::declared_video_color)
    }

    /// Returns the HDR sources (PQ, HLG or declared HDR, per
    /// [`alpha2_media::ColorMetadata::is_hdr`]), which the project tone-maps or refuses as its
    /// [`ColorPipeline`] says.
    #[must_use]
    pub fn hdr_sources(&self) -> Vec<&alpha2_media::SourceId> {
        self.sources
            .iter()
            .filter(|source| source.effective_color_metadata().is_hdr())
            .map(|source| &source.id)
            .collect()
    }

    /// Whether anything in the project may draw text: a caption track, or a text or layout
    /// generator in a source or composition. A project that draws none needs no fonts. Layouts
    /// count even without text because the text host resolves them.
    #[must_use]
    pub fn draws_text(&self) -> bool {
        let is_text = |generator: &crate::Generator| {
            matches!(
                generator,
                crate::Generator::Text { .. } | crate::Generator::Layout { .. }
            )
        };
        self.timeline
            .tracks
            .iter()
            .any(|track| track.captions.is_some())
            || self
                .sources
                .iter()
                .any(|source| source.generator.as_ref().is_some_and(is_text))
            || self.compositions.iter().any(|composition| {
                composition.nodes.iter().any(|node| {
                    matches!(&node.op, crate::NodeOp::Generator { generator, .. } if is_text(generator))
                })
            })
    }

    /// The smallest interval holding every clip, caption cue and timeline-anchored word a caption
    /// track shows. `None` for a project that shows nothing.
    #[must_use]
    pub fn extent(&self) -> Option<alpha2_time::TimeRange> {
        let words = self
            .timeline
            .tracks
            .iter()
            .filter_map(|track| track.captions.as_ref()?.from_words.as_ref())
            .filter_map(|from| self.data.iter().find(|set| set.id == from.data))
            .filter(|set| set.anchor == crate::DataAnchor::Timeline)
            .filter_map(|set| match &set.values {
                crate::DataValues::Words(words) => Some((
                    words.first()?.start,
                    words.iter().map(|word| word.end).max()?,
                )),
                _ => None,
            });
        let mut bounds = self
            .timeline
            .extent()
            .map(|range| (range.start(), range.end()));
        for (start, end) in words {
            bounds =
                Some(bounds.map_or((start, end), |(low, high)| (low.min(start), high.max(end))));
        }
        bounds.and_then(|(start, end)| alpha2_time::TimeRange::new(start, end).ok())
    }

    /// The range a whole-project export covers when none is asked for: from time 0, the origin
    /// keyframes, markers and caption times count from, to the end of the [`Self::extent`].
    /// `None` for a project that shows nothing or nothing after time 0.
    #[must_use]
    pub fn default_export_range(&self) -> Option<alpha2_time::TimeRange> {
        let end = self.extent()?.end();
        let range = alpha2_time::TimeRange::new(alpha2_time::MediaTime::ZERO, end).ok()?;
        (end > alpha2_time::MediaTime::ZERO).then_some(range)
    }

    /// Creates an empty project using the current schema version.
    #[must_use]
    pub fn new(id: ProjectId, name: impl Into<String>, settings: ProjectSettings) -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            id,
            name: name.into(),
            settings,
            sources: Vec::new(),
            effect_resources: Vec::new(),
            compositions: Vec::new(),
            timeline: Timeline { tracks: Vec::new() },
            audio: MasterAudio::default(),
            data: Vec::new(),
        }
    }

    /// Checks structural invariants without performing media I/O.
    ///
    /// # Errors
    /// Returns the first invalid document invariant encountered.
    pub fn validate(&self) -> Result<(), ModelError> {
        #[cfg(test)]
        crate::tests::VALIDATIONS.set(crate::tests::VALIDATIONS.get() + 1);
        self.problems(1).into_iter().next().map_or(Ok(()), Err)
    }

    pub(crate) fn problems(&self, capacity: usize) -> Vec<ModelError> {
        let mut problems = Problems::new(capacity);
        let _full = self.check(&mut problems);
        problems.into_errors()
    }

    fn check(&self, problems: &mut Problems) -> Result<(), Full> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return problems.report(ModelError::UnsupportedSchemaVersion {
                found: self.schema_version,
            });
        }
        let settings = problems.unit(self.settings.validate())?;
        problems.unit(ensure_id(self.id.as_str()))?;
        if !self.audio.validate() {
            problems.report(ModelError::InvalidMasterAudio)?;
        }
        if !settings {
            return Ok(());
        }
        if self.sources.len() > MAX_CLIPS {
            return problems.report(ModelError::TooManySources {
                found: self.sources.len(),
                maximum: MAX_CLIPS,
            });
        }
        if self.timeline.tracks.len() > MAX_TRACKS {
            return problems.report(ModelError::TooManyTracks {
                found: self.timeline.tracks.len(),
                maximum: MAX_TRACKS,
            });
        }

        let Some(effect_resource_ids) = self.check_effect_resources(problems)? else {
            return Ok(());
        };
        let sources = self.check_sources(&effect_resource_ids, problems)?;
        let compositions = crate::composition::check_compositions(
            &self.compositions,
            &self.sources,
            &sources.by_id,
            &effect_resource_ids,
            (self.settings.width, self.settings.height),
            problems,
        )?;
        let Some(compositions) = compositions else {
            return Ok(());
        };
        let index = DocumentIndex::new(
            sources.by_id,
            &self.compositions,
            compositions.inlined.is_some(),
        );

        let Some(TracksChecked {
            tracks_whole,
            clips_whole,
        }) = self.check_tracks(&index, &sources.broken, &effect_resource_ids, problems)?
        else {
            return Ok(());
        };
        if tracks_whole {
            problems.unit(self.validate_audio_graph())?;
        }
        if !(clips_whole && sources.whole && compositions.whole) {
            return Ok(());
        }
        problems.unit(self.ensure_audio_effects_fit())?;
        problems.unit(crate::data_places::validate_data(self, &index.sources))?;
        problems.unit(ensure_mattes_are_usable(&self.timeline, &index.sources))?;
        if let Some(inlined) = &compositions.inlined {
            problems.unit(ensure_frames_fit(&self.timeline, &index.sources, inlined))?;
        }
        problems.unit(crate::time_bound::ensure_times_are_writable(self))?;
        Ok(())
    }

    fn check_tracks(
        &self,
        index: &DocumentIndex<'_>,
        broken_sources: &HashSet<&alpha2_media::SourceId>,
        effect_resource_ids: &HashSet<&EffectResourceId>,
        problems: &mut Problems,
    ) -> Result<Option<TracksChecked>, Full> {
        let mut track_ids = HashSet::new();
        let mut clip_ids = HashSet::new();
        let mut clip_count = 0_usize;
        let mut tracks_whole = true;
        let mut clips_whole = true;
        for track in &self.timeline.tracks {
            let identity = (|| {
                ensure_id(track.id.as_str())?;
                if track_ids.insert(&track.id) {
                    Ok(())
                } else {
                    Err(ModelError::DuplicateTrackId(track.id.clone()))
                }
            })();
            tracks_whole &= problems.unit(identity)?;
            if track.clips.len() > MAX_CLIPS_PER_TRACK {
                problems.report(ModelError::TooManyClipsOnTrack {
                    track: track.id.clone(),
                    found: track.clips.len(),
                    maximum: MAX_CLIPS_PER_TRACK,
                })?;
                return Ok(None);
            }
            problems.unit(validate_captions(track))?;
            if track.transitions.len() > MAX_TRANSITIONS_PER_TRACK {
                problems.report(ModelError::TooManyTransitions {
                    track: track.id.clone(),
                    found: track.transitions.len(),
                    maximum: MAX_TRANSITIONS_PER_TRACK,
                })?;
                return Ok(None);
            }
            clip_count = clip_count.saturating_add(track.clips.len());
            if clip_count > MAX_CLIPS {
                problems.report(ModelError::TooManyClips {
                    found: clip_count,
                    maximum: MAX_CLIPS,
                })?;
                return Ok(None);
            }
            let mut track_clips_whole = true;
            for clip in &track.clips {
                let checkable = !broken_sources.contains(&clip.source_id)
                    && (clip.composition.is_none() || index.compositions_whole);
                track_clips_whole &=
                    checkable && problems.unit(validate_clip(index, track, clip, &mut clip_ids))?;
            }
            clips_whole &= track_clips_whole;
            for transition in &track.transitions {
                problems.unit(ensure_effect_resources_exist(
                    &transition.effect,
                    effect_resource_ids,
                    &transition.to_clip,
                ))?;
            }
            if track_clips_whole {
                problems.unit(ensure_transitions_are_supported(track, &index.sources))?;
            }
            problems.unit(ensure_transition_effects_match_builtins(track))?;
            if !track.audio.validate() {
                problems.report(ModelError::InvalidTrackAudio {
                    track: track.id.clone(),
                })?;
            }
            if track_clips_whole {
                problems.unit(ensure_overlaps_have_transitions(track))?;
            }
        }
        Ok(Some(TracksChecked {
            tracks_whole,
            clips_whole,
        }))
    }

    /// Checks each source, and returns them by ID.
    fn check_sources(
        &self,
        effect_resources: &HashSet<&EffectResourceId>,
        problems: &mut Problems,
    ) -> Result<SourceTable<'_>, Full> {
        let mut table = SourceTable {
            by_id: HashMap::with_capacity(self.sources.len()),
            broken: HashSet::new(),
            whole: true,
        };
        for source in &self.sources {
            let content = (|| {
                ensure_id(source.id.as_str())?;
                if source.kind == MediaKind::Adjustment {
                    if *source != MediaSource::adjustment(source.id.clone()) {
                        return Err(ModelError::InvalidAdjustmentSource {
                            source: source.id.clone(),
                        });
                    }
                } else {
                    validate_source_content(
                        source,
                        (self.settings.width, self.settings.height),
                        effect_resources,
                    )?;
                }
                Ok(())
            })();
            let sound = problems.unit(content)?;
            if !sound {
                table.broken.insert(&source.id);
                table.whole = false;
            }
            if table.by_id.contains_key(&source.id) {
                if sound {
                    table.whole = false;
                    problems.report(ModelError::DuplicateSourceId(source.id.clone()))?;
                }
            } else {
                table.by_id.insert(&source.id, source);
            }
        }
        Ok(table)
    }

    fn validate_audio_graph(&self) -> Result<(), ModelError> {
        let buses = &self.audio.buses;
        if buses.len() > crate::MAX_AUDIO_BUSES {
            return Err(ModelError::TooManyAudioBuses {
                found: buses.len(),
                maximum: crate::MAX_AUDIO_BUSES,
            });
        }
        for bus in buses {
            ensure_id(bus.id.as_str())?;
        }
        if let Some(bus) = buses.iter().find(|bus| !bus.validate()) {
            return Err(ModelError::InvalidAudioBus {
                bus: bus.id.clone(),
            });
        }
        let track_sends = self.timeline.tracks.iter().map(|track| {
            (
                crate::AudioNodeRef::Track(track.id.clone()),
                &track.audio.sends,
            )
        });
        let bus_sends = buses
            .iter()
            .map(|bus| (crate::AudioNodeRef::Bus(bus.id.clone()), &bus.sends));
        for (from, sends) in track_sends.chain(bus_sends) {
            if let Some(send) = sends.iter().find(|send| !send.is_valid()) {
                return Err(ModelError::InvalidAudioSend {
                    from,
                    to: send.to.clone(),
                });
            }
        }
        self.audio_routing().map(|_| ())
    }

    /// Bounds the audio effect state held at once (see [`Project::audio_effect_load`]) to
    /// [`crate::MAX_AUDIO_EFFECTS`] effects and [`crate::MAX_AUDIO_DELAY_MS`] of delay.
    fn ensure_audio_effects_fit(&self) -> Result<(), ModelError> {
        let load = self.audio_effect_load();
        if load.effects > crate::MAX_AUDIO_EFFECTS {
            return Err(ModelError::TooManyAudioEffects {
                found: load.effects,
                maximum: crate::MAX_AUDIO_EFFECTS,
                at_ticks: load.effects_at_ticks,
            });
        }
        if load.delay_ms() > u64::from(crate::MAX_AUDIO_DELAY_MS) {
            return Err(ModelError::TooMuchAudioDelay {
                found_ms: load.delay_ms(),
                maximum_ms: crate::MAX_AUDIO_DELAY_MS,
                at_ticks: load.delay_at_ticks,
            });
        }
        Ok(())
    }

    fn check_effect_resources(
        &self,
        problems: &mut Problems,
    ) -> Result<Option<HashSet<&EffectResourceId>>, Full> {
        if self.effect_resources.len() > MAX_EFFECT_RESOURCES {
            problems.report(ModelError::TooManyEffectResources {
                found: self.effect_resources.len(),
                maximum: MAX_EFFECT_RESOURCES,
            })?;
            return Ok(None);
        }
        let mut ids = HashSet::new();
        for resource in &self.effect_resources {
            let unit = (|| {
                ensure_id(resource.id.as_str())?;
                if resource.locator.is_empty() {
                    return Err(ModelError::EmptyEffectResourceLocator {
                        resource: resource.id.clone(),
                    });
                }
                if ids.contains(&resource.id) {
                    return Err(ModelError::DuplicateEffectResourceId(resource.id.clone()));
                }
                Ok(())
            })();
            ids.insert(&resource.id);
            problems.unit(unit)?;
        }
        Ok(Some(ids))
    }
}

struct TracksChecked {
    tracks_whole: bool,
    clips_whole: bool,
}

struct SourceTable<'a> {
    by_id: HashMap<&'a alpha2_media::SourceId, &'a MediaSource>,
    broken: HashSet<&'a alpha2_media::SourceId>,
    whole: bool,
}

fn ensure_effect_resources_exist(
    effect: &crate::ClipEffect,
    known: &HashSet<&EffectResourceId>,
    clip: &crate::ClipId,
) -> Result<(), ModelError> {
    for resource in effect.resources.values() {
        if !known.contains(resource) {
            return Err(ModelError::UnknownEffectResource {
                clip: clip.clone(),
                resource: resource.clone(),
            });
        }
    }
    Ok(())
}

/// Checks one clip's identity, ranges, source compatibility, and visual and audio settings.
fn validate_clip<'a>(
    index: &DocumentIndex<'a>,
    track: &'a crate::Track,
    clip: &'a crate::Clip,
    clip_ids: &mut HashSet<&'a crate::ClipId>,
) -> Result<(), ModelError> {
    ensure_id(clip.id.as_str())?;
    if clip.timeline_range.is_empty() || clip.source_range.is_empty() {
        return Err(ModelError::EmptyClipRange {
            clip: clip.id.clone(),
        });
    }
    if clip.timeline_range.start().ticks() < 0 || clip.source_range.start().ticks() < 0 {
        return Err(ModelError::NegativeClipRange {
            clip: clip.id.clone(),
        });
    }
    if !clip_ids.insert(&clip.id) {
        return Err(ModelError::DuplicateClipId(clip.id.clone()));
    }
    let Some(source) = index.sources.get(&clip.source_id) else {
        return Err(ModelError::UnknownClipSource {
            clip: clip.id.clone(),
            source: clip.source_id.clone(),
        });
    };
    if !track.kind.accepts(source.kind) {
        return Err(ModelError::IncompatibleClipSource {
            clip: clip.id.clone(),
            track: track.id.clone(),
            source: source.id.clone(),
        });
    }
    if !clip.visual.validate() {
        return Err(ModelError::InvalidVisualProperties {
            clip: clip.id.clone(),
        });
    }
    if let Some(composition) = &clip.composition {
        // Check the reference's own terms first since what follows computes with them. Composition
        // time grows with timeline time, so the clip's last instant has the largest value.
        let held = || {
            let last = MediaTime::from_ticks(clip.timeline_range.end().ticks().saturating_sub(1));
            composition
                .local_time(clip.timeline_range.start(), last)
                .is_some_and(|time| time.ticks() <= alpha2_time::MAX_SERIALIZED_TICKS)
        };
        if track.kind != TrackKind::Video || !composition.scale.is_valid() || !held() {
            return Err(ModelError::InvalidClipComposition {
                clip: clip.id.clone(),
            });
        }
        if !index.compositions.contains(&composition.id) {
            return Err(ModelError::UnknownComposition {
                clip: clip.id.clone(),
                composition: composition.id.clone(),
            });
        }
        crate::time_offset::ensure_clip_can_be_shifted(
            clip,
            source,
            &composition.id,
            &index.shifted_clip_reads,
        )?;
    }
    if !clip.audio.validate() {
        return Err(ModelError::InvalidAudioProperties {
            clip: clip.id.clone(),
        });
    }
    let visual = track.kind == TrackKind::Video;
    if clip.masks.len() > crate::MAX_CLIP_MASKS || (!visual && !clip.masks.is_empty()) {
        return Err(ModelError::InvalidClipMask {
            clip: clip.id.clone(),
        });
    }
    crate::mask::validate_masks(&clip.masks).map_err(|issue| ModelError::InvalidShape {
        owner: crate::ShapeOwner::Clip(clip.id.clone()),
        at: issue.at,
        problem: issue.problem,
    })?;
    ensure_picture_settings_have_a_picture(clip, visual, source.kind)?;
    if let Some(problem) = clip
        .time_map
        .problem(clip.timeline_range, clip.source_range)
    {
        return Err(ModelError::InvalidTimeMap {
            clip: clip.id.clone(),
            problem,
        });
    }
    if let crate::TimeMap::Loop { .. } = &clip.time_map {
        let length = |range: alpha2_time::TimeRange| range.duration().map_or(0, MediaTime::ticks);
        let found = crate::loop_passes(length(clip.timeline_range), length(clip.source_range));
        if found > crate::MAX_LOOP_PASSES {
            return Err(ModelError::TooManyLoopPasses {
                clip: clip.id.clone(),
                found,
                maximum: crate::MAX_LOOP_PASSES,
            });
        }
    }
    Ok(())
}

/// The document's sources and compositions by ID, so validation looks up each reference once.
struct DocumentIndex<'a> {
    sources: HashMap<&'a alpha2_media::SourceId, &'a MediaSource>,
    compositions: HashSet<&'a crate::CompositionId>,
    shifted_clip_reads: crate::time_offset::ShiftedClipReads<'a>,
    compositions_whole: bool,
}

impl<'a> DocumentIndex<'a> {
    fn new(
        sources: HashMap<&'a alpha2_media::SourceId, &'a MediaSource>,
        compositions: &'a [crate::Composition],
        compositions_whole: bool,
    ) -> Self {
        Self {
            sources,
            compositions: compositions
                .iter()
                .map(|composition| &composition.id)
                .collect(),
            shifted_clip_reads: if compositions_whole {
                crate::time_offset::shifted_clip_reads(compositions)
            } else {
                HashMap::new()
            },
            compositions_whole,
        }
    }
}

/// Rejects transitions on audio tracks, transitions not fully covered by both clips, a second
/// transition between two clips, and a transition from or to an adjustment clip that is not
/// [`ADJUSTMENT_TRANSITION_ID`].
fn ensure_transitions_are_supported(
    track: &crate::Track,
    sources: &HashMap<&alpha2_media::SourceId, &MediaSource>,
) -> Result<(), ModelError> {
    let clips = track
        .clips
        .iter()
        .map(|clip| (&clip.id, clip))
        .collect::<HashMap<_, _>>();
    let mut pairs = HashSet::with_capacity(track.transitions.len());
    for transition in &track.transitions {
        let covers = |id: &crate::ClipId| {
            clips.get(id).is_some_and(|clip| {
                clip.timeline_range.start() <= transition.timeline_range.start()
                    && clip.timeline_range.end() >= transition.timeline_range.end()
            })
        };
        let valid = track.kind == TrackKind::Video
            && transition.from_clip != transition.to_clip
            && !transition.timeline_range.is_empty()
            && transition.easing.is_valid()
            && transition.effect.is_valid()
            && covers(&transition.from_clip)
            && covers(&transition.to_clip);
        if !valid {
            return Err(ModelError::InvalidClipTransition {
                track: track.id.clone(),
            });
        }
        // The engine folds one transition over another: the same pair twice mixes twice, and both
        // directions hide both clips.
        let pair = if transition.from_clip < transition.to_clip {
            (&transition.from_clip, &transition.to_clip)
        } else {
            (&transition.to_clip, &transition.from_clip)
        };
        if !pairs.insert(pair) {
            return Err(ModelError::DuplicateTransition {
                track: track.id.clone(),
                first: transition.from_clip.clone(),
                second: transition.to_clip.clone(),
            });
        }
    }
    ensure_adjustments_only_fade(track, sources)
}

fn ensure_adjustments_only_fade(
    track: &crate::Track,
    sources: &HashMap<&alpha2_media::SourceId, &MediaSource>,
) -> Result<(), ModelError> {
    let adjustments = track
        .clips
        .iter()
        .filter(|clip| {
            sources
                .get(&clip.source_id)
                .is_some_and(|source| source.kind == MediaKind::Adjustment)
        })
        .map(|clip| &clip.id)
        .collect::<HashSet<_>>();
    if adjustments.is_empty() {
        return Ok(());
    }
    for transition in &track.transitions {
        if transition.effect.id == ADJUSTMENT_TRANSITION_ID {
            continue;
        }
        if let Some(clip) = [&transition.from_clip, &transition.to_clip]
            .into_iter()
            .find(|clip| adjustments.contains(clip))
        {
            return Err(ModelError::InvalidAdjustmentTransition {
                track: track.id.clone(),
                clip: clip.clone(),
            });
        }
    }
    Ok(())
}

/// Checks each transition's built-in effect against its definition.
fn ensure_transition_effects_match_builtins(track: &crate::Track) -> Result<(), ModelError> {
    for transition in &track.transitions {
        crate::effect_spec::check_builtin(&transition.effect, crate::EffectKind::Transition, None)
            .map_err(|problem| ModelError::InvalidEffect {
                owner: Box::new(crate::EffectOwner::Transition {
                    track: track.id.clone(),
                    from: transition.from_clip.clone(),
                    to: transition.to_clip.clone(),
                }),
                id: transition.effect.id.clone(),
                problem,
            })?;
    }
    Ok(())
}

/// Rejects a matte that names no visual clip, the clip itself, a clip with its own matte, an
/// adjustment clip, or a clip in a transition.
///
/// A chain of mattes would need an evaluation order the document does not give, and a clip
/// in a transition is drawn by the transition.
fn ensure_mattes_are_usable(
    timeline: &Timeline,
    sources: &HashMap<&alpha2_media::SourceId, &MediaSource>,
) -> Result<(), ModelError> {
    let visual = timeline
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video)
        .flat_map(|track| track.clips.iter().map(|clip| (&clip.id, clip)))
        .filter(|(_, clip)| {
            sources
                .get(&clip.source_id)
                .is_none_or(|source| source.kind != MediaKind::Adjustment)
        })
        .collect::<HashMap<_, _>>();
    let in_transition = timeline
        .tracks
        .iter()
        .flat_map(|track| &track.transitions)
        .flat_map(|transition| [&transition.from_clip, &transition.to_clip])
        .collect::<HashSet<_>>();
    // In document order, so the reported clip is the same on every platform.
    let clips = timeline
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video)
        .flat_map(|track| &track.clips);
    for clip in clips {
        let Some(matte) = &clip.matte else {
            continue;
        };
        let usable = matte.source != clip.id
            && visual
                .get(&matte.source)
                .is_some_and(|source| source.matte.is_none())
            && !in_transition.contains(&matte.source);
        if !usable {
            return Err(ModelError::InvalidMatte {
                clip: clip.id.clone(),
            });
        }
    }
    Ok(())
}

/// Checks that the clips at no instant draw more than [`crate::MAX_FRAME_INLINED_NODES`]
/// composition nodes together. A composition compiles once however many clips show it, but
/// each clip on screen draws all of it.
///
/// The clip reported is the first, in document order, starting at the first instant over the
/// bound; the count covers all clips there.
fn ensure_frames_fit(
    timeline: &Timeline,
    sources: &HashMap<&alpha2_media::SourceId, &MediaSource>,
    inlined: &crate::composition::InlinedNodes<'_>,
) -> Result<(), ModelError> {
    let nodes = |id: Option<&crate::CompositionId>| id.and_then(|id| inlined.get(id)).copied();
    // Each clip drawing a composition, with its node count, at its start (+) and end (-).
    let mut edges = Vec::new();
    for clip in timeline.tracks.iter().flat_map(|track| &track.clips) {
        let source = sources
            .get(&clip.source_id)
            .and_then(|source| source.composition.as_ref());
        let drawn = nodes(clip.composition.as_ref().map(|reference| &reference.id))
            .unwrap_or(0)
            .saturating_add(nodes(source).unwrap_or(0));
        if drawn > 0 {
            edges.push((clip.timeline_range.start(), true, drawn, &clip.id));
            edges.push((clip.timeline_range.end(), false, drawn, &clip.id));
        }
    }
    // By instant, ends before starts since ranges are half-open, and in document order since the
    // sort is stable.
    edges.sort_by_key(|&(time, starts, ..)| (time, starts));
    let mut drawn = 0_u64;
    let mut edges = edges.into_iter().peekable();
    while let Some((time, starts, nodes, clip)) = edges.next() {
        if !starts {
            drawn -= nodes;
            continue;
        }
        drawn = drawn.saturating_add(nodes);
        // Every clip starting at this instant, so the count is the frame's.
        while let Some((_, _, nodes, _)) =
            edges.next_if(|&(next, next_starts, ..)| next == time && next_starts)
        {
            drawn = drawn.saturating_add(nodes);
        }
        if drawn > crate::MAX_FRAME_INLINED_NODES as u64 {
            return Err(ModelError::FrameDrawsTooManyNodes {
                clip: clip.clone(),
                found: drawn,
                maximum: crate::MAX_FRAME_INLINED_NODES,
            });
        }
    }
    Ok(())
}

fn ensure_picture_settings_have_a_picture(
    clip: &crate::Clip,
    visual: bool,
    source: MediaKind,
) -> Result<(), ModelError> {
    if (!visual || source == MediaKind::Adjustment) && clip.matte.is_some() {
        return Err(ModelError::InvalidMatte {
            clip: clip.id.clone(),
        });
    }
    if !visual && !clip.frame_interpolation.is_hold() {
        return Err(ModelError::InvalidFrameInterpolation {
            clip: clip.id.clone(),
        });
    }
    Ok(())
}

/// Rejects visual overlaps that no transition covers.
///
/// Two overlapping visual clips have no defined composite without a transition. Audio tracks
/// may overlap freely because the mixer sums them.
pub(crate) fn ensure_overlaps_have_transitions(track: &crate::Track) -> Result<(), ModelError> {
    if track.kind != TrackKind::Video {
        return Ok(());
    }
    let transitions = track
        .transitions
        .iter()
        .flat_map(|transition| {
            [
                (
                    &transition.from_clip,
                    &transition.to_clip,
                    transition.timeline_range,
                ),
                (
                    &transition.to_clip,
                    &transition.from_clip,
                    transition.timeline_range,
                ),
            ]
        })
        .collect::<HashSet<_>>();
    let directed = track
        .transitions
        .iter()
        .map(|transition| (&transition.from_clip, &transition.to_clip))
        .collect::<HashSet<_>>();
    let mut ordered = track.clips.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|clip| (clip.timeline_range.start(), clip.timeline_range.end()));
    let mut active = Vec::new();
    for second in ordered {
        active.retain(|first: &&crate::Clip| {
            first.timeline_range.end() > second.timeline_range.start()
        });
        for first in &active {
            let Some(intersection) = first.timeline_range.intersection(second.timeline_range)
            else {
                continue;
            };
            if !transitions.contains(&(&first.id, &second.id, intersection)) {
                return Err(ModelError::OverlappingClips {
                    track: track.id.clone(),
                    first: first.id.clone(),
                    second: second.id.clone(),
                });
            }
        }
        active.push(second);
        // Every clip active here covers this instant, and so does the transition between each two.
        // The engine folds them clip to clip, which needs no cycle: a tournament is acyclic exactly
        // when its clips lead to 0, 1, ..., k - 1 others. A set only grows at a start, so starts
        // are the instants to check.
        if active.len() >= 3 {
            let mut leads = active
                .iter()
                .map(|from| {
                    active
                        .iter()
                        .filter(|to| directed.contains(&(&from.id, &to.id)))
                        .count()
                })
                .collect::<Vec<_>>();
            leads.sort_unstable();
            if leads.iter().enumerate().any(|(rank, lead)| rank != *lead) {
                return Err(ModelError::TransitionCycle {
                    track: track.id.clone(),
                    at: second.timeline_range.start(),
                });
            }
        }
    }
    Ok(())
}

/// Checks that a caption track holds only valid captions and that no other track holds any.
fn validate_captions(track: &crate::Track) -> Result<(), ModelError> {
    if let Some(captions) = &track.captions
        && captions.cues.len() > crate::MAX_CAPTION_FILE_CUES
    {
        return Err(ModelError::TooManyCaptionCues {
            track: track.id.clone(),
            found: captions.cues.len(),
            maximum: crate::MAX_CAPTION_FILE_CUES,
        });
    }
    let valid = match (&track.kind, &track.captions) {
        (TrackKind::Caption, Some(captions)) => {
            if !(track.clips.is_empty() && track.transitions.is_empty()) {
                return Err(ModelError::InvalidCaptions {
                    track: track.id.clone(),
                });
            }
            match captions.validate() {
                Ok(()) => true,
                Err(crate::caption::CaptionIssue::Invalid) => false,
                Err(crate::caption::CaptionIssue::TooManyAtOnce { at }) => {
                    return Err(ModelError::TooManyCuesAtOnce {
                        track: track.id.clone(),
                        at_ticks: at.ticks(),
                    });
                }
                Err(crate::caption::CaptionIssue::UnknownStyle { cue, name }) => {
                    return Err(ModelError::UnknownCaptionStyle {
                        track: track.id.clone(),
                        cue,
                        name,
                    });
                }
                Err(crate::caption::CaptionIssue::CueStyle { cue }) => {
                    return Err(ModelError::InvalidCaptionCueStyle {
                        track: track.id.clone(),
                        cue,
                    });
                }
            }
        }
        (TrackKind::Caption, None) => false,
        (_, captions) => captions.is_none(),
    };
    if valid {
        Ok(())
    } else {
        Err(ModelError::InvalidCaptions {
            track: track.id.clone(),
        })
    }
}

#[derive(Copy, Clone)]
pub(crate) enum GeneratorOwner<'a> {
    Source(&'a alpha2_media::SourceId),
    Node {
        composition: &'a crate::CompositionId,
        node: &'a crate::NodeId,
    },
}

impl GeneratorOwner<'_> {
    fn of_tree(self) -> crate::ShapeOwner {
        match self {
            Self::Source(source) => crate::ShapeOwner::Source(source.clone()),
            Self::Node { composition, node } => crate::ShapeOwner::Node {
                composition: composition.clone(),
                node: node.clone(),
            },
        }
    }

    fn of_effect(self) -> crate::EffectOwner {
        match self {
            Self::Source(source) => crate::EffectOwner::Source(source.clone()),
            Self::Node { composition, node } => crate::EffectOwner::Node {
                composition: composition.clone(),
                node: node.clone(),
            },
        }
    }
}

pub(crate) fn generator_error(
    owner: GeneratorOwner<'_>,
    issue: crate::GeneratorIssue,
) -> Option<ModelError> {
    Some(match issue {
        crate::GeneratorIssue::Invalid => return None,
        crate::GeneratorIssue::Shape(issue) => ModelError::InvalidShape {
            owner: owner.of_tree(),
            at: issue.at,
            problem: issue.problem,
        },
        crate::GeneratorIssue::Layout(issue) => ModelError::InvalidLayout {
            owner: owner.of_tree(),
            at: issue.at,
            problem: issue.problem,
        },
        crate::GeneratorIssue::TextRun { run } => ModelError::InvalidTextRunStyle {
            owner: owner.of_tree(),
            run,
        },
        crate::GeneratorIssue::Effect { id, problem } => ModelError::InvalidEffect {
            owner: Box::new(owner.of_effect()),
            id,
            problem,
        },
    })
}

/// Checks one source. A generated source has a valid generator and nothing a host would
/// supply; any other source has a locator and no generator, and an image has no audio. A
/// declared color is HDR exactly when its transfer is PQ or HLG. `canvas` is the project's,
/// which a layout's pixel lengths refer to.
fn validate_source_content(
    source: &MediaSource,
    canvas: (u32, u32),
    effect_resources: &HashSet<&EffectResourceId>,
) -> Result<(), ModelError> {
    if let Some(fingerprint) = &source.fingerprint
        && (source.kind == MediaKind::Generated || !fingerprint.is_valid())
    {
        return Err(ModelError::InvalidFingerprint {
            source: source.id.clone(),
        });
    }
    if let Some(made_by) = &source.made_by
        && (source.kind == MediaKind::Generated || !made_by.is_valid())
    {
        return Err(ModelError::InvalidSourceMadeBy {
            source: source.id.clone(),
        });
    }
    if source
        .color_metadata
        .is_some_and(|color| !color.is_consistent())
    {
        return Err(ModelError::ContradictoryColor {
            source: source.id.clone(),
        });
    }
    if let Some(provider) = &source.provider
        && (provider.kind() != source.kind || source.has_audio || !provider.is_valid())
    {
        return Err(ModelError::InvalidProvider {
            source: source.id.clone(),
        });
    }
    if source.kind == MediaKind::Composition {
        // Whether the composition exists is checked with the compositions.
        let valid = source.composition.is_some()
            && source.generator.is_none()
            && source.locator.is_empty()
            && source.color_metadata.is_none()
            && source.fingerprint.is_none()
            && source.provider.is_none()
            && source.made_by.is_none()
            && !source.has_audio;
        return if valid {
            Ok(())
        } else {
            Err(ModelError::InvalidCompositionSource {
                source: source.id.clone(),
            })
        };
    }
    if source.composition.is_some() {
        return Err(ModelError::InvalidCompositionSource {
            source: source.id.clone(),
        });
    }
    if source.kind == MediaKind::Generated {
        return validate_generated_source(source, canvas, effect_resources);
    }
    if source.generator.is_some() {
        return Err(ModelError::InvalidGenerator {
            source: source.id.clone(),
        });
    }
    if let Some(checked) = validate_fileless_source(source) {
        return checked;
    }
    if source.locator.is_empty() {
        return Err(ModelError::EmptyLocator {
            source: source.id.clone(),
        });
    }
    if source.kind == MediaKind::Image && source.has_audio {
        return Err(ModelError::AudioOnImage {
            source: source.id.clone(),
        });
    }
    Ok(())
}

/// Checks a source whose provider reads no file has no locator or fingerprint. `None` for any
/// source whose media is a file.
fn validate_fileless_source(source: &MediaSource) -> Option<Result<(), ModelError>> {
    let provider = source.provider.as_ref()?;
    (!provider.reads_file()).then(|| {
        if source.locator.is_empty() && source.fingerprint.is_none() {
            Ok(())
        } else {
            Err(ModelError::InvalidProvider {
                source: source.id.clone(),
            })
        }
    })
}

fn validate_generated_source(
    source: &MediaSource,
    canvas: (u32, u32),
    effect_resources: &HashSet<&EffectResourceId>,
) -> Result<(), ModelError> {
    if let Some(Err(issue)) = source.generator.as_ref().map(|generator| {
        generator
            .validate_on(canvas.0, canvas.1)
            .and_then(|()| generator.check_image_inputs(None))
    }) && let Some(error) = generator_error(GeneratorOwner::Source(&source.id), issue)
    {
        return Err(error);
    }
    let valid = source.generator.as_ref().is_some_and(Generator::is_valid)
        && source.locator.is_empty()
        && source.color_metadata.is_none()
        && !source.has_audio;
    if !valid {
        return Err(ModelError::InvalidGenerator {
            source: source.id.clone(),
        });
    }
    if let Some(Generator::Effect { effect }) = &source.generator
        && let Some(resource) = effect
            .resources
            .values()
            .find(|resource| !effect_resources.contains(resource))
    {
        return Err(ModelError::UnknownSourceResource {
            source: source.id.clone(),
            resource: resource.clone(),
        });
    }
    Ok(())
}

pub(crate) fn ensure_id(id: &str) -> Result<(), ModelError> {
    if id.is_empty() {
        Err(ModelError::EmptyIdentifier)
    } else if id.len() > crate::MAX_ID_BYTES {
        Err(ModelError::IdentifierTooLong)
    } else {
        Ok(())
    }
}

/// Output-wide settings independent of a renderer or encoder.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ProjectSettings {
    /// Canvas width in output pixels, at most [`MAX_CANVAS_DIMENSION`].
    pub width: u32,
    /// Canvas height in output pixels, at most [`MAX_CANVAS_DIMENSION`]. The canvas is at most
    /// [`MAX_CANVAS_PIXELS`] in area.
    pub height: u32,
    /// Timeline frame rate.
    pub frame_rate: FrameRate,
    /// Internal audio sample rate, within [`SAMPLE_RATE_RANGE`].
    pub sample_rate: u32,
    /// Opaque color under every layer, in preview and export alike, so empty canvas is never
    /// left to a host or encoder.
    #[serde(default)]
    pub background: Rgb,
    /// The space in which clips' blend modes are evaluated, in preview and export alike.
    #[serde(default)]
    pub blend_space: BlendSpace,
    /// How sources' colors come into the working space.
    #[serde(default)]
    pub color: ColorPipeline,
    /// The interval of each frame over which clips and transform nodes marked `motion_blur` are
    /// averaged.
    #[serde(default, skip_serializing_if = "crate::Shutter::is_default")]
    pub shutter: crate::Shutter,
}

/// How sources' colors come into the working space.
///
/// The working space is display-referred linear light with BT.709 primaries, `1.0` being SDR
/// white (100 nits); every export is SDR BT.709. SDR sources decode through the sRGB EOTF and
/// wide-gamut ones are converted to BT.709. An HDR (PQ or HLG) source is either refused or
/// linearized, converted to BT.709, and tone-mapped from [`Self::hdr_peak_nits`] to SDR white
/// by the ITU-R BT.2390 EETF on each pixel's largest component, preserving hue.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ColorPipeline {
    /// What an HDR source does.
    #[serde(default)]
    pub hdr: HdrSources,
    /// The luminance, in nits, HDR sources are taken to peak at: PQ above it is clipped, HLG is
    /// displayed at it, and the tone map brings it to SDR white. Within [`HDR_PEAK_NITS_RANGE`].
    #[serde(default = "default_hdr_peak")]
    pub hdr_peak_nits: u32,
}

/// Supported [`ColorPipeline::hdr_peak_nits`]: SDR white to PQ's ceiling.
pub const HDR_PEAK_NITS_RANGE: std::ops::RangeInclusive<u32> = 100..=10_000;

const fn default_hdr_peak() -> u32 {
    1_000
}

impl Default for ColorPipeline {
    fn default() -> Self {
        Self {
            hdr: HdrSources::default(),
            hdr_peak_nits: default_hdr_peak(),
        }
    }
}

/// What a project does with HDR sources.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum HdrSources {
    /// Tone-map them into the SDR working space.
    #[default]
    ToneMap,
    /// Refuse to render them.
    Reject,
}

/// The color space in which blend modes are evaluated.
///
/// Compositing is always premultiplied; this chooses what the blend formulas see. Contrast
/// modes such as overlay and soft-light match design tools only in
/// [`BlendSpace::SrgbEncoded`].
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BlendSpace {
    /// Linear light, where blending is physically meaningful.
    #[default]
    LinearLight,
    /// sRGB-encoded values, as design tools and CSS blend.
    SrgbEncoded,
}

/// An opaque color as a color picker shows it: straight, sRGB-encoded components in `0..=1`.
#[derive(Copy, Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Rgb {
    /// Red component.
    pub red: f32,
    /// Green component.
    pub green: f32,
    /// Blue component.
    pub blue: f32,
}

impl Rgb {
    /// Opaque black, the default background.
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0);

    /// Creates a color from sRGB-encoded components.
    #[must_use]
    pub const fn new(red: f32, green: f32, blue: f32) -> Self {
        Self { red, green, blue }
    }

    fn is_valid(self) -> bool {
        [self.red, self.green, self.blue]
            .into_iter()
            .all(|component| component.is_finite() && (0.0..=1.0).contains(&component))
    }
}

impl ProjectSettings {
    /// Creates validated output settings.
    ///
    /// # Errors
    /// Returns a model error when dimensions or sample rate exceed supported bounds.
    pub fn new(
        width: u32,
        height: u32,
        frame_rate: FrameRate,
        sample_rate: u32,
    ) -> Result<Self, ModelError> {
        let settings = Self {
            width,
            height,
            frame_rate,
            sample_rate,
            background: Rgb::BLACK,
            blend_space: BlendSpace::LinearLight,
            color: ColorPipeline::default(),
            shutter: crate::Shutter::default(),
        };
        settings.validate()?;
        Ok(settings)
    }

    /// Replaces the background color.
    ///
    /// # Errors
    /// Returns [`ModelError::InvalidBackground`] for a non-finite or out-of-range component.
    pub fn with_background(mut self, background: Rgb) -> Result<Self, ModelError> {
        self.background = background;
        self.validate()?;
        Ok(self)
    }

    /// Replaces the shutter.
    ///
    /// # Errors
    /// Returns [`ModelError::InvalidShutter`] for a field out of range.
    pub fn with_shutter(mut self, shutter: crate::Shutter) -> Result<Self, ModelError> {
        self.shutter = shutter;
        self.validate()?;
        Ok(self)
    }

    /// How far the shutter samples of an owner's frames reach around them, in ticks
    /// ([`crate::Shutter::reach`]); `(0, 0)` for an owner not marked `motion_blur`.
    #[must_use]
    pub fn shutter_reach(&self, motion_blur: bool) -> (i64, i64) {
        if motion_blur {
            self.shutter.reach(self.frame_rate)
        } else {
            (0, 0)
        }
    }

    fn validate(&self) -> Result<(), ModelError> {
        if !HDR_PEAK_NITS_RANGE.contains(&self.color.hdr_peak_nits) {
            return Err(ModelError::InvalidColorPipeline);
        }
        if self.width == 0 || self.height == 0 {
            return Err(ModelError::ZeroCanvasDimension);
        }
        if self.width > MAX_CANVAS_DIMENSION || self.height > MAX_CANVAS_DIMENSION {
            return Err(ModelError::CanvasDimensionTooLarge {
                width: self.width,
                height: self.height,
                maximum: MAX_CANVAS_DIMENSION,
            });
        }
        let pixels = u64::from(self.width) * u64::from(self.height);
        if pixels > MAX_CANVAS_PIXELS {
            return Err(ModelError::CanvasPixelBudgetExceeded {
                pixels,
                maximum: MAX_CANVAS_PIXELS,
            });
        }
        if !self.background.is_valid() {
            return Err(ModelError::InvalidBackground);
        }
        self.shutter
            .validate()
            .map_err(ModelError::InvalidShutter)?;
        if !SAMPLE_RATE_RANGE.contains(&self.sample_rate) {
            return Err(ModelError::UnsupportedSampleRate {
                found: self.sample_rate,
                minimum: *SAMPLE_RATE_RANGE.start(),
                maximum: *SAMPLE_RATE_RANGE.end(),
            });
        }
        Ok(())
    }
}
