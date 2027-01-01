//! Placing primitives on the timeline: lengths, areas, lanes, and the
//! project they become.
//!
//! A project limit the compiler can count is checked where the node is in hand, with its path;
//! anything else the model refuses is reported at the node that made the refused object.

mod assemble;
mod captions;
mod group;
mod join;
mod layout;
mod motion;
mod sequence;
mod table;
mod timeline;
mod visual;
mod written;

#[cfg(test)]
pub(crate) use assemble::model_refusal;
pub(crate) use assemble::{compile, issue_text};
pub(crate) use motion::last_key;
pub(crate) use timeline::transition_effect_id;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use alpha2_media::SourceId;
use alpha2_model::{
    Animated, CaptionCue, Captions, Clip, ClipEffect, ClipId, ClipTransition, Composition,
    CompositionId, CompositionNode, EffectValue, Generator, MediaKind as ModelKind, MediaSource,
    NodeId, NodeOp, ProjectSettings, Rgb, Track, TrackKind, Vec2,
};
use alpha2_text::{TextFont, TextRasterizer};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};

use crate::lower::NodeMotion;
use crate::spec::{Canvas, CustomCanvas, FrameRateChoice, VideoSpec};
use crate::theme::Resolved;
use crate::{ComposeError, Facts};

use motion::Ramp;
use table::Table;

#[allow(clippy::cast_precision_loss)]
pub(crate) fn seconds(ticks: i64) -> f64 {
    ticks as f64 / TICKS_PER_SECOND as f64
}

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime::from_ticks(start), MediaTime::from_ticks(end))
        .expect("the compiler orders every range it makes")
}

/// A cue over `start..end`.
pub(crate) fn cue(start: i64, end: i64, text: String) -> CaptionCue {
    CaptionCue {
        timeline_range: range(start, end),
        text: text.into(),
        speaker: None,
        style: None,
    }
}

const fn constant<T>(value: T) -> Animated<T> {
    Animated::Constant { value }
}

/// A canvas area in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Rect {
    fn inset(
        self,
        inset @ [top, right, bottom, left]: [f32; 4],
        path: &str,
    ) -> Result<Self, ComposeError> {
        if inset.iter().all(|side| *side == 0.0) {
            return Ok(self);
        }
        let inside = Self {
            x: self.x + left,
            y: self.y + top,
            width: self.width - left - right,
            height: self.height - top - bottom,
        };
        if inside.width < 1.0 || inside.height < 1.0 {
            return Err(ComposeError::new(
                &format!("{path}.inset"),
                format!(
                    "it leaves less than a pixel of the {} x {} px area",
                    self.width, self.height
                ),
            ));
        }
        Ok(inside)
    }

    fn center(self, (width, height): (f32, f32)) -> Vec2 {
        Vec2::new(
            (self.x + self.width / 2.0) / width,
            (self.y + self.height / 2.0) / height,
        )
    }

    fn margins(self, (width, height): (f32, f32), path: &str) -> Result<[f32; 4], ComposeError> {
        let top_right_bottom_left = [
            self.y,
            width - self.x - self.width,
            height - self.y - self.height,
            self.x,
        ];
        let least = top_right_bottom_left.into_iter().fold(0.0, f32::min);
        if least < -ROUNDED_PAST_CANVAS_PX {
            return Err(ComposeError::new(
                &format!("{path}.inset"),
                format!(
                    "its area reaches {} px past the canvas, and a layout is drawn inside it",
                    -least
                ),
            ));
        }
        Ok(top_right_bottom_left.map(|side| side.max(0.0)))
    }
}

const ROUNDED_PAST_CANVAS_PX: f32 = 0.5;

/// How a clip shorter than the time it is given fills the rest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Hold {
    None,
    Freeze,
    Loop,
}

/// Where and when a primitive is placed.
#[derive(Clone, Debug)]
struct Slot {
    start: i64,
    /// The time it may take. A node with its own length plays that, trimmed to it; one
    /// without fills it.
    len: i64,
    own: i64,
    rect: Rect,
    hold: Hold,
    owners: BTreeSet<String>,
    /// Entrances and exits of the node and its ancestors, at timeline times.
    motions: Vec<Ramp>,
    /// A staggered parent's motion, resolved over this node's own span.
    pending: Vec<NodeMotion>,
    /// Ticks this node's entrances wait after its start.
    delay: i64,
}

impl Slot {
    const fn whole(len: i64, rect: Rect, owners: BTreeSet<String>) -> Self {
        Self {
            start: 0,
            len,
            own: len,
            rect,
            hold: Hold::None,
            owners,
            motions: Vec::new(),
            pending: Vec::new(),
            delay: 0,
        }
    }
}

/// A node's own length, or the one it takes when nothing gives it one.
#[derive(Clone, Copy, Debug)]
enum Length {
    Fixed(i64),
    Flexible(i64),
}

impl Length {
    const fn resolve(self) -> i64 {
        match self {
            Self::Fixed(ticks) | Self::Flexible(ticks) => ticks,
        }
    }
}

/// One track's worth of placed content.
#[derive(Clone, Debug)]
struct Lane {
    kind: TrackKind,
    clips: Vec<Clip>,
    transitions: Vec<ClipTransition>,
    captions: Option<Captions>,
    /// The ids of the nodes whose content it holds.
    owners: BTreeSet<String>,
    sounds: bool,
    /// A ducked audio lane's sidechain: the node it ducks under, the depth, and the request's
    /// path.
    duck: Option<(String, f32, String)>,
    /// A raw fragment's track, kept as written.
    raw: Option<Track>,
    /// The spec path of the node that made it.
    path: String,
}

impl Lane {
    fn new(kind: TrackKind, owners: &BTreeSet<String>, path: &str) -> Self {
        Self {
            kind,
            clips: Vec::new(),
            transitions: Vec::new(),
            captions: None,
            owners: owners.clone(),
            sounds: false,
            duck: None,
            raw: None,
            path: path.to_owned(),
        }
    }

    fn extent(&self) -> Option<(i64, i64)> {
        extent(&self.clips, self.captions.as_ref())
    }

    fn keys_the_same_duckers(&self, other: &Self) -> bool {
        !self.sounds || !other.sounds || self.owners == other.owners
    }

    /// Whether `other` can join this lane: same kind and style, starting after everything here.
    fn takes(&self, other: &Self) -> bool {
        let style = |lane: &Self| {
            lane.captions
                .as_ref()
                .map(|captions| (captions.style.clone(), captions.styles.clone()))
        };
        self.kind == other.kind
            && self.raw.is_none()
            && other.raw.is_none()
            && self.duck.is_none()
            && other.duck.is_none()
            && self.keys_the_same_duckers(other)
            && style(self) == style(other)
            && match (self.extent(), other.extent()) {
                (Some((_, end)), Some((start, _))) => end <= start,
                _ => true,
            }
    }

    fn absorb(&mut self, other: Self) {
        self.clips.extend(other.clips);
        self.transitions.extend(other.transitions);
        if let Some(captions) = other.captions {
            match &mut self.captions {
                Some(own) => own.cues.extend(captions.cues),
                None => self.captions = Some(captions),
            }
        }
        self.owners.extend(other.owners);
        self.sounds |= other.sounds;
    }
}

fn extent(clips: &[Clip], captions: Option<&Captions>) -> Option<(i64, i64)> {
    let cues = captions.iter().flat_map(|captions| &captions.cues);
    clips
        .iter()
        .map(|clip| clip.timeline_range)
        .chain(cues.map(|cue| cue.timeline_range))
        .map(|range| (range.start().ticks(), range.end().ticks()))
        .reduce(|(low, high), (start, end)| (low.min(start), high.max(end)))
}

fn track_extent(track: &Track) -> Option<(i64, i64)> {
    extent(&track.clips, track.captions.as_ref())
}

/// Placed content, as tracks to be.
#[derive(Clone, Debug, Default)]
struct Lanes {
    /// Video and caption lanes, back to front.
    visual: Vec<Lane>,
    audio: Vec<Lane>,
}

impl Lanes {
    /// `other`'s lanes over these.
    fn stack(&mut self, other: Self) {
        self.visual.extend(other.visual);
        self.audio.extend(other.audio);
    }

    /// Moves `other`'s lanes into lanes here they can share (starting after what those hold)
    /// or into new ones. Returns where each of its visual lanes went.
    fn share(&mut self, other: Self) -> Vec<usize> {
        self.share_from(0, other)
    }

    fn share_over(&mut self, base: usize, other: Self) {
        self.share_from(base + 1, other);
    }

    fn share_from(&mut self, lowest: usize, other: Self) -> Vec<usize> {
        fn share_into(into: &mut Vec<Lane>, lanes: Vec<Lane>, mut cursor: usize) -> Vec<usize> {
            let mut placed = Vec::with_capacity(lanes.len());
            for lane in lanes {
                let found = (cursor..into.len()).find(|&index| into[index].takes(&lane));
                let index = if let Some(index) = found {
                    into[index].absorb(lane);
                    index
                } else {
                    into.insert(cursor, lane);
                    for index in &mut placed {
                        if *index >= cursor {
                            *index += 1;
                        }
                    }
                    cursor
                };
                placed.push(index);
                cursor = index + 1;
            }
            placed
        }
        share_into(&mut self.audio, other.audio, 0);
        share_into(&mut self.visual, other.visual, lowest)
    }
}

/// Everything compiling one spec builds up.
pub(crate) struct Context<'a> {
    pub(crate) facts: &'a Facts,
    pub(crate) theme: Resolved,
    width: u32,
    height: u32,
    pub(crate) rate: FrameRate,
    settings: ProjectSettings,
    measurer: Option<TextRasterizer>,
    sources: Table<SourceId, MediaSource>,
    media_sources: BTreeMap<(String, &'static str), SourceId>,
    assets: BTreeMap<String, String>,
    compositions: Table<CompositionId, Composition>,
    blur_compositions: BTreeMap<u32, CompositionId>,
    adjustment_source: Option<SourceId>,
    reserved: HashSet<String>,
    next_source: u32,
    next_clip: u32,
    next_composition: u32,
    warnings: Vec<crate::Warning>,
    pub(crate) open_nodes: usize,
    /// The paths of the nodes being emitted, innermost last.
    here: Vec<String>,
    /// The path of the node that made each generated or raw id.
    made_by: HashMap<String, String>,
    made: Vec<Made>,
    pub(crate) duck_targets: BTreeSet<String>,
    next_coverage: u32,
    apart: HashSet<(u32, Side)>,
}

#[derive(Clone, Debug)]
enum Made {
    Id(String),
    MediaSource(String, &'static str),
    Blur(u32),
    AdjustmentSource,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Side {
    Content,
    By,
}

#[derive(Debug)]
struct Mark {
    sources: usize,
    compositions: usize,
    made: usize,
    warnings: usize,
    next_source: u32,
    next_clip: u32,
    next_composition: u32,
}

/// Frames a counter may count over, each a keyframe at most.
const MAX_COUNTER_FRAMES: i64 = 100_000;

/// A canvas preset: width, height.
fn preset(name: &str) -> Option<(u32, u32)> {
    Some(match name {
        "1080p" => (1920, 1080),
        "4k" => (3840, 2160),
        "720p" => (1280, 720),
        "vertical" => (1080, 1920),
        "square" => (1080, 1080),
        "portrait" => (1080, 1350),
        _ => return None,
    })
}

const PRESETS: &str = "1080p, 4k, 720p, vertical, square, portrait";

fn frame_rate(choice: FrameRateChoice) -> Result<FrameRate, String> {
    let exact = |num, den| FrameRate::new(num, den).map_err(|error| error.to_string());
    match choice {
        FrameRateChoice::Exact(rate) => Ok(rate),
        FrameRateChoice::Number(rate) => {
            for (approximate, num) in [(23.976, 24_000), (29.97, 30_000), (59.94, 60_000)] {
                if (rate - approximate).abs() < 0.001 {
                    return exact(num, 1001);
                }
            }
            if rate.fract() == 0.0 && (1.0..=1000.0).contains(&rate) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                return exact(rate as u32, 1);
            }
            Err(format!(
                "{rate} fps is not a rate: give an integer, 23.976, 29.97, 59.94, or {{\"num\", \"den\"}}"
            ))
        }
    }
}

fn project_settings(
    (width, height): (u32, u32),
    rate: FrameRate,
    background: Rgb,
    shutter: Option<alpha2_model::Shutter>,
) -> Result<ProjectSettings, ComposeError> {
    let settings = ProjectSettings::new(width, height, rate, 48_000)
        .and_then(|settings| settings.with_background(background))
        .map_err(|error| ComposeError::new("spec.canvas", error.to_string()))?;
    match shutter {
        Some(shutter) => settings
            .with_shutter(shutter)
            .map_err(|error| ComposeError::new("spec.shutter", error.to_string())),
        None => Ok(settings),
    }
}

impl<'a> Context<'a> {
    fn new(spec: &VideoSpec, facts: &'a Facts, fonts: &[TextFont]) -> Result<Self, ComposeError> {
        let theme = crate::theme::resolve(&spec.theme)
            .map_err(|error| ComposeError::new("spec.theme", error))?;
        let custom = match &spec.canvas {
            Canvas::Preset(name) => CustomCanvas {
                preset: Some(name.clone()),
                ..CustomCanvas::default()
            },
            Canvas::Custom(custom) => custom.clone(),
        };
        let name = custom.preset.as_deref().unwrap_or("1080p");
        let (width, height) = preset(name).ok_or_else(|| {
            ComposeError::new(
                "spec.canvas",
                format!("unknown canvas preset \"{name}\"; the presets are {PRESETS}"),
            )
        })?;
        let (width, height) = (
            custom.width.unwrap_or(width),
            custom.height.unwrap_or(height),
        );
        let rate = custom
            .frame_rate
            .map_or(
                FrameRate::new(30, 1).map_err(|error| error.to_string()),
                frame_rate,
            )
            .map_err(|error| ComposeError::new("spec.canvas.frame_rate", error))?;
        let background = custom.background.unwrap_or(theme.background);
        let background = Rgb::new(background.red, background.green, background.blue);
        let settings = project_settings((width, height), rate, background, spec.shutter)?;
        let measurer = if fonts.is_empty() {
            None
        } else {
            Some(
                TextRasterizer::new(fonts.to_vec())
                    .map_err(|error| ComposeError::new("fonts", error.to_string()))?,
            )
        };
        let reserved = spec
            .overlays
            .iter()
            .filter_map(|node| match node {
                crate::spec::Node::Raw(raw) => Some(raw),
                _ => None,
            })
            .flat_map(|raw| {
                let sources = raw.sources.iter().map(|source| source.id.to_string());
                let tracks = raw.tracks.iter().flat_map(|track| {
                    std::iter::once(track.id.to_string())
                        .chain(track.clips.iter().map(|clip| clip.id.to_string()))
                });
                let compositions = raw
                    .compositions
                    .iter()
                    .map(|composition| composition.id.to_string());
                sources
                    .chain(tracks)
                    .chain(compositions)
                    .collect::<Vec<_>>()
            })
            .collect();
        Ok(Self {
            facts,
            theme,
            width,
            height,
            rate,
            settings,
            measurer,
            sources: Table::default(),
            media_sources: BTreeMap::new(),
            assets: BTreeMap::new(),
            compositions: Table::default(),
            blur_compositions: BTreeMap::new(),
            adjustment_source: None,
            reserved,
            next_source: 0,
            next_clip: 0,
            next_composition: 0,
            warnings: Vec::new(),
            open_nodes: 0,
            here: Vec::new(),
            made_by: HashMap::new(),
            made: Vec::new(),
            duck_targets: BTreeSet::new(),
            next_coverage: 0,
            apart: HashSet::new(),
        })
    }

    pub(crate) const fn coverage_number(&mut self) -> u32 {
        self.next_coverage += 1;
        self.next_coverage
    }

    fn mark(&self) -> Mark {
        Mark {
            sources: self.sources.len(),
            compositions: self.compositions.len(),
            made: self.made.len(),
            warnings: self.warnings.len(),
            next_source: self.next_source,
            next_clip: self.next_clip,
            next_composition: self.next_composition,
        }
    }

    fn rewind(&mut self, mark: &Mark) {
        self.sources.truncate(mark.sources);
        self.compositions.truncate(mark.compositions);
        self.warnings.truncate(mark.warnings);
        self.next_source = mark.next_source;
        self.next_clip = mark.next_clip;
        self.next_composition = mark.next_composition;
        for made in self.made.drain(mark.made..) {
            match made {
                Made::Id(id) => {
                    self.made_by.remove(&id);
                }
                Made::MediaSource(path, kind) => {
                    if let Some(id) = self.media_sources.remove(&(path, kind)) {
                        self.assets.remove(id.as_str());
                    }
                }
                Made::Blur(radius) => {
                    self.blur_compositions.remove(&radius);
                }
                Made::AdjustmentSource => self.adjustment_source = None,
            }
        }
    }

    #[allow(clippy::cast_precision_loss)]
    pub(crate) const fn canvas_px(&self) -> (f32, f32) {
        (self.width as f32, self.height as f32)
    }

    pub(crate) const fn canvas(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn short_side(&self) -> f32 {
        let (width, height) = self.canvas_px();
        width.min(height)
    }

    pub(crate) const fn vertical(&self) -> bool {
        self.height > self.width
    }

    pub(crate) fn warn(
        &mut self,
        code: &'static alpha2_diagnose::Code,
        path: &str,
        message: impl Into<String>,
    ) {
        self.warnings.push(crate::Warning {
            code,
            path: path.to_owned(),
            message: message.into(),
        });
    }

    fn canvas_rect(&self) -> Rect {
        let (width, height) = self.canvas_px();
        Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        }
    }

    fn last_frame_start(&self, start: i64, len: i64) -> i64 {
        self.rate
            .frame_at_or_before(MediaTime::from_ticks(start + len - 1))
            .and_then(|frame| self.rate.frame_start(frame))
            .map_or(0, |time| (time.ticks() - start).max(0))
    }

    /// The next id of the form `{prefix}{n}` that nothing else uses.
    fn fresh(reserved: &HashSet<String>, counter: &mut u32, prefix: &str) -> String {
        loop {
            *counter += 1;
            let id = format!("{prefix}{counter}");
            if !reserved.contains(&id) {
                return id;
            }
        }
    }

    /// The path of the node being emitted.
    fn here(&self) -> &str {
        self.here.last().map_or("spec", String::as_str)
    }

    /// Records the node being emitted as the maker of `id`.
    fn made(&mut self, id: String) -> String {
        if !self.made_by.contains_key(&id) {
            self.made_by.insert(id.clone(), self.here().to_owned());
            self.made.push(Made::Id(id.clone()));
        }
        id
    }

    fn clip_id(&mut self) -> ClipId {
        let id = Self::fresh(&self.reserved, &mut self.next_clip, "c");
        ClipId::new(self.made(id)).expect("a generated id is not empty")
    }

    fn source_id(&mut self) -> SourceId {
        let id = Self::fresh(&self.reserved, &mut self.next_source, "s");
        SourceId::new(self.made(id)).expect("a generated id is not empty")
    }

    /// A fresh composition id `{prefix}{n}`.
    fn composition_id(&mut self, prefix: &str) -> CompositionId {
        let id = Self::fresh(&self.reserved, &mut self.next_composition, prefix);
        CompositionId::new(self.made(id)).expect("a generated id is not empty")
    }

    /// The source of the file at `path`, read as `kind`.
    fn media_source(&mut self, path: &str, kind: ModelKind, has_audio: bool) -> SourceId {
        let name = match kind {
            ModelKind::Image => "image",
            ModelKind::Audio => "audio",
            _ => "video",
        };
        if let Some(id) = self.media_sources.get(&(path.to_owned(), name)) {
            return id.clone();
        }
        let id = self.source_id();
        let mut source = MediaSource::new(id.clone(), path, kind);
        source.has_audio = has_audio && kind == ModelKind::Video;
        self.add_source(source);
        self.media_sources
            .insert((path.to_owned(), name), id.clone());
        self.assets.insert(id.to_string(), path.to_owned());
        self.made.push(Made::MediaSource(path.to_owned(), name));
        id
    }

    fn sounds(&self, clip: &Clip) -> bool {
        !clip.audio.muted
            && self
                .sources
                .get(&clip.source_id)
                .is_some_and(MediaSource::is_audible)
    }

    fn mark_sound_owners(&self, lane: &mut Lane) {
        lane.sounds = lane.clips.iter().any(|clip| self.sounds(clip));
        if lane.sounds {
            lane.owners
                .retain(|owner| self.duck_targets.contains(owner));
        } else {
            lane.owners.clear();
        }
    }

    fn add_source(&mut self, source: MediaSource) {
        self.sources.push(source.id.clone(), source);
    }

    fn add_composition(&mut self, composition: Composition) {
        self.compositions.push(composition.id.clone(), composition);
    }

    fn generated_source(&mut self, generator: Generator) -> SourceId {
        let id = self.source_id();
        self.add_source(MediaSource::generated(id.clone(), generator));
        id
    }

    fn adjustment_source(&mut self) -> SourceId {
        if let Some(id) = &self.adjustment_source {
            return id.clone();
        }
        let id = self.source_id();
        self.add_source(MediaSource::adjustment(id.clone()));
        self.adjustment_source = Some(id.clone());
        self.made.push(Made::AdjustmentSource);
        id
    }

    /// The composition that blurs a clip's picture by `radius`.
    fn blur_composition(&mut self, radius: f32) -> CompositionId {
        if let Some(id) = self.blur_compositions.get(&radius.to_bits()) {
            return id.clone();
        }
        let id = self.composition_id("blur");
        let clip = NodeId::new("clip").expect("a literal id");
        let blur = NodeId::new("blur").expect("a literal id");
        let mut composition = Composition::new(id.clone());
        composition.nodes = vec![
            CompositionNode::new(clip.clone(), NodeOp::Clip {}),
            CompositionNode::new(
                blur.clone(),
                NodeOp::Effect {
                    input: Some(clip),
                    inputs: BTreeMap::new(),
                    effect: ClipEffect {
                        id: "alpha2.effect.gaussian-blur".to_owned(),
                        version: 1,
                        params: BTreeMap::from([(
                            "radius".to_owned(),
                            constant(EffectValue::Float(radius)),
                        )]),
                        resources: BTreeMap::new(),
                    },
                },
            ),
        ];
        composition.output = Some(blur);
        self.add_composition(composition);
        self.blur_compositions.insert(radius.to_bits(), id.clone());
        self.made.push(Made::Blur(radius.to_bits()));
        id
    }
}

#[cfg(test)]
mod rewind_tests;
