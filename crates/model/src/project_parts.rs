//! Loads a project from a document that leaves out large elements, and those elements by key.

use crate::diagnose::PROJECT_ROOT;
use crate::{
    Clip, Composition, CompositionNode, DataSet, EffectResource, Generator, MAX_CLIPS,
    MAX_CLIPS_PER_TRACK, MAX_COMPOSITION_NODES, MAX_COMPOSITIONS, MAX_DATA_SETS,
    MAX_EFFECT_RESOURCES, MAX_PROJECT_JSON_BYTES, MAX_SHAPE_DEPTH, MAX_SHAPE_ITEMS, MediaSource,
    NodeOp, Project, ProjectLoadError, ShapeItem, ValidProject,
};
use alpha2_diagnose::Path;
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::str::FromStr;

/// The deepest nesting `serde_json` reads.
const MAX_JSON_DEPTH: usize = 127;

/// Where a document or part leaves out one element of a list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LeftOut {
    /// The list, as a JSON pointer from the text that leaves the element out: `/sources`,
    /// `/effect_resources`, `/compositions`, `/data` or `/timeline/tracks/<n>/clips` in a
    /// project, `/nodes` in a composition, `/generator/items` in a source, `/op/generator/items`
    /// in a composition node, and `/items` in a shape group.
    pub place: String,
    /// The element's index in the complete list.
    pub index: usize,
    /// The key of the part that is the element.
    pub key: u64,
}

/// One element left out of a project, by the key its [`LeftOut`] names.
#[derive(Clone, Copy, Debug)]
pub struct ProjectPart<'a> {
    /// Stands for this content until a load does without it.
    pub key: u64,
    /// The element's JSON, without what it leaves out itself.
    pub json: &'a str,
    /// The parts this one leaves out, with `place` counted from `json`.
    pub left_out: &'a [LeftOut],
}

/// A project loaded from parts, and which part each of its elements is, so the next load need
/// not repeat the parts it shares with this one.
#[derive(Clone, Debug)]
pub struct ProjectParts {
    project: ValidProject,
    held: HashMap<u64, Held>,
}

/// Why [`ProjectParts::load`] refused a project.
#[derive(Debug)]
#[non_exhaustive]
pub enum ProjectPartsError {
    /// A key that no sent part and no part of the previous project has.
    UnknownPart {
        /// The key.
        key: u64,
    },
    /// An element left out of a list that has no such place, that cannot hold the part, or whose
    /// indices do not ascend.
    InvalidPlace {
        /// The list.
        place: String,
        /// The element's index.
        index: usize,
    },
    /// The complete project does not load.
    Load(ProjectLoadError),
}

impl fmt::Display for ProjectPartsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPart { key } => write!(formatter, "the project part {key} is not known"),
            Self::InvalidPlace { place, index } => {
                write!(formatter, "no project part fits at {place}/{index}")
            }
            Self::Load(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for ProjectPartsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Load(error) => Some(error),
            Self::UnknownPart { .. } | Self::InvalidPlace { .. } => None,
        }
    }
}

impl From<ProjectLoadError> for ProjectPartsError {
    fn from(error: ProjectLoadError) -> Self {
        Self::Load(error)
    }
}

impl ProjectParts {
    /// Loads the project `json` describes once every element in `left_out` is put back, as
    /// [`ValidProject::from_json`] loads the complete text. An element comes from the entry of
    /// `parts` with its key, else from `previous`. The result holds exactly the parts it uses.
    ///
    /// # Errors
    /// [`ProjectPartsError`] for a part that is unknown or does not fit, and for a complete
    /// project that does not load; [`crate::MAX_PROJECT_JSON_BYTES`] counts the complete text.
    pub fn load(
        previous: Option<&Self>,
        json: &str,
        left_out: &[LeftOut],
        parts: &[ProjectPart<'_>],
    ) -> Result<Self, ProjectPartsError> {
        let mut assembly = Assembly {
            previous,
            sent: parts.iter().map(|part| (part.key, part)).collect(),
            held: HashMap::new(),
            bytes: 0,
        };
        assembly.count(json.len())?;
        let mut project = Project::from_json_unvalidated(json)?;
        assembly.fill(&mut project, &gaps(left_out)?, &At::Project, 0)?;
        Ok(Self {
            project: project
                .try_into()
                .map_err(ProjectLoadError::InvalidProject)?,
            held: assembly.held,
        })
    }

    /// The complete project.
    #[must_use]
    pub const fn project(&self) -> &ValidProject {
        &self.project
    }

    /// Whether the next load may name `key` without sending the part.
    #[must_use]
    pub fn holds(&self, key: u64) -> bool {
        self.held.contains_key(&key)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Place {
    Sources,
    EffectResources,
    Compositions,
    Data,
    Clips { track: usize },
    Nodes,
    SourceItems,
    NodeItems,
    GroupItems,
}

impl Place {
    const fn containers_around(self) -> usize {
        match self {
            Self::Clips { .. } => 5,
            Self::NodeItems => 4,
            Self::SourceItems => 3,
            Self::Sources
            | Self::EffectResources
            | Self::Compositions
            | Self::Data
            | Self::Nodes
            | Self::GroupItems => 2,
        }
    }

    fn refused(self, index: usize) -> ProjectPartsError {
        ProjectPartsError::InvalidPlace {
            place: self.to_string(),
            index,
        }
    }
}

impl FromStr for Place {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        Ok(match text {
            "/sources" => Self::Sources,
            "/effect_resources" => Self::EffectResources,
            "/compositions" => Self::Compositions,
            "/data" => Self::Data,
            "/nodes" => Self::Nodes,
            "/generator/items" => Self::SourceItems,
            "/op/generator/items" => Self::NodeItems,
            "/items" => Self::GroupItems,
            _ => Self::Clips {
                track: text
                    .strip_prefix("/timeline/tracks/")
                    .and_then(|rest| rest.strip_suffix("/clips"))
                    .and_then(|track| track.parse().ok())
                    .ok_or(())?,
            },
        })
    }
}

impl fmt::Display for Place {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sources => formatter.write_str("/sources"),
            Self::EffectResources => formatter.write_str("/effect_resources"),
            Self::Compositions => formatter.write_str("/compositions"),
            Self::Data => formatter.write_str("/data"),
            Self::Clips { track } => write!(formatter, "/timeline/tracks/{track}/clips"),
            Self::Nodes => formatter.write_str("/nodes"),
            Self::SourceItems => formatter.write_str("/generator/items"),
            Self::NodeItems => formatter.write_str("/op/generator/items"),
            Self::GroupItems => formatter.write_str("/items"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Gap {
    index: usize,
    key: u64,
}

type Gaps = BTreeMap<Place, Vec<Gap>>;

fn gaps(left_out: &[LeftOut]) -> Result<Gaps, ProjectPartsError> {
    let mut gaps = Gaps::new();
    for LeftOut { place, index, key } in left_out {
        let list = place
            .parse()
            .map_err(|()| ProjectPartsError::InvalidPlace {
                place: place.clone(),
                index: *index,
            })?;
        gaps.entry(list).or_default().push(Gap {
            index: *index,
            key: *key,
        });
    }
    Ok(gaps)
}

#[derive(Clone, Debug)]
enum At {
    Project,
    Source(usize),
    EffectResource(usize),
    Composition(usize),
    Data(usize),
    Clip { track: usize, clip: usize },
    Node { composition: usize, node: usize },
    Item { of: ItemsOf, path: Vec<usize> },
}

#[derive(Clone, Copy, Debug)]
enum ItemsOf {
    Source(usize),
    Node { composition: usize, node: usize },
}

impl At {
    fn path(&self) -> Path {
        let project = Path::root(PROJECT_ROOT);
        let source = |index| project.key("sources").index(index);
        let composition = |index| project.key("compositions").index(index);
        match self {
            Self::Project => project,
            &Self::Source(index) => source(index),
            &Self::EffectResource(index) => project.key("effect_resources").index(index),
            &Self::Composition(index) => composition(index),
            &Self::Data(index) => project.key("data").index(index),
            &Self::Clip { track, clip } => project
                .key("timeline")
                .key("tracks")
                .index(track)
                .key("clips")
                .index(clip),
            &Self::Node {
                composition: of,
                node,
            } => composition(of).key("nodes").index(node),
            Self::Item { of, path } => {
                let generator = match *of {
                    ItemsOf::Source(index) => source(index),
                    ItemsOf::Node {
                        composition: of,
                        node,
                    } => composition(of).key("nodes").index(node).key("op"),
                }
                .key("generator");
                path.iter()
                    .fold(generator, |group, index| group.key("items").index(*index))
            }
        }
    }

    fn element(&self, place: Place, index: usize) -> Option<Self> {
        let item = |of| Self::Item {
            of,
            path: vec![index],
        };
        Some(match (self, place) {
            (Self::Project, Place::Sources) => Self::Source(index),
            (Self::Project, Place::EffectResources) => Self::EffectResource(index),
            (Self::Project, Place::Compositions) => Self::Composition(index),
            (Self::Project, Place::Data) => Self::Data(index),
            (Self::Project, Place::Clips { track }) => Self::Clip { track, clip: index },
            (&Self::Composition(composition), Place::Nodes) => Self::Node {
                composition,
                node: index,
            },
            (&Self::Source(source), Place::SourceItems) => item(ItemsOf::Source(source)),
            (&Self::Node { composition, node }, Place::NodeItems) => {
                item(ItemsOf::Node { composition, node })
            }
            (Self::Item { of, path }, Place::GroupItems) if path.len() < MAX_SHAPE_DEPTH => {
                Self::Item {
                    of: *of,
                    path: path.iter().copied().chain([index]).collect(),
                }
            }
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
struct Held {
    at: At,
    own_depth: usize,
    complete_bytes: usize,
    gaps: Gaps,
}

struct Assembly<'a> {
    previous: Option<&'a ProjectParts>,
    sent: HashMap<u64, &'a ProjectPart<'a>>,
    held: HashMap<u64, Held>,
    bytes: usize,
}

impl Assembly<'_> {
    fn count(&mut self, bytes: usize) -> Result<(), ProjectPartsError> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > MAX_PROJECT_JSON_BYTES {
            return Err(ProjectLoadError::TooLarge {
                bytes: self.bytes,
                maximum: MAX_PROJECT_JSON_BYTES,
            }
            .into());
        }
        Ok(())
    }

    fn fill<T: LeavesOut>(
        &mut self,
        into: &mut T,
        gaps: &Gaps,
        at: &At,
        level: usize,
    ) -> Result<(), ProjectPartsError> {
        gaps.iter().try_for_each(|(&place, gaps)| {
            into.fill(
                &mut List {
                    place,
                    gaps,
                    of: at,
                    level: level + place.containers_around(),
                },
                self,
            )
        })
    }

    fn part<T: Part>(
        &mut self,
        key: u64,
        at: At,
        level: usize,
        list: Place,
        index: usize,
    ) -> Result<T, ProjectPartsError> {
        let Some(sent) = self.sent.get(&key).copied() else {
            let previous = self
                .previous
                .ok_or(ProjectPartsError::UnknownPart { key })?;
            let held = previous
                .held
                .get(&key)
                .ok_or(ProjectPartsError::UnknownPart { key })?;
            let kept = T::find(&previous.project, &held.at).ok_or_else(|| list.refused(index))?;
            self.count(held.complete_bytes)?;
            self.keep(previous, key, at, level)?;
            return Ok(kept.clone());
        };
        let before = self.bytes;
        self.count(sent.json.len())?;
        let own_depth = nesting(sent.json);
        ensure_depth(level + own_depth)?;
        #[cfg(test)]
        crate::tests::PARSED_PARTS.set(crate::tests::PARSED_PARTS.get() + 1);
        let mut part: T =
            crate::tagged::from_json_else_as_derived(sent.json).map_err(ProjectLoadError::Json)?;
        crate::project::check_form(
            sent.json,
            |schema| {
                schema
                    .definition(T::DEFINITION)
                    .expect("the project schema defines every part")
            },
            &at.path(),
        )?;
        let gaps = gaps(sent.left_out)?;
        self.fill(&mut part, &gaps, &at, level)?;
        self.held.insert(
            key,
            Held {
                at,
                own_depth,
                complete_bytes: self.bytes - before,
                gaps,
            },
        );
        Ok(part)
    }

    fn keep(
        &mut self,
        previous: &ProjectParts,
        key: u64,
        at: At,
        level: usize,
    ) -> Result<(), ProjectPartsError> {
        let held = previous
            .held
            .get(&key)
            .ok_or(ProjectPartsError::UnknownPart { key })?;
        ensure_depth(level + held.own_depth)?;
        for (&place, gaps) in &held.gaps {
            for gap in gaps {
                let inner = at
                    .element(place, gap.index)
                    .ok_or_else(|| place.refused(gap.index))?;
                self.keep(previous, gap.key, inner, level + place.containers_around())?;
            }
        }
        self.held.insert(key, Held { at, ..held.clone() });
        Ok(())
    }
}

struct List<'a> {
    place: Place,
    gaps: &'a [Gap],
    of: &'a At,
    level: usize,
}

impl List<'_> {
    fn fill<T: Part, const MAX: usize>(
        &self,
        list: &mut Vec<T>,
        assembly: &mut Assembly<'_>,
    ) -> Result<(), ProjectPartsError> {
        let total = list.len() + self.gaps.len();
        if total > MAX {
            return Err(json_error(format!(
                "invalid length {total}, expected a sequence of at most {MAX} elements"
            )));
        }
        let commas = self.gaps.len() - usize::from(list.is_empty());
        assembly.count(commas)?;
        let mut inline = std::mem::take(list).into_iter();
        list.reserve_exact(total);
        for &Gap { index, key } in self.gaps {
            list.extend(inline.by_ref().take(index.saturating_sub(list.len())));
            let at = self
                .of
                .element(self.place, index)
                .filter(|_| list.len() == index)
                .ok_or_else(|| self.place.refused(index))?;
            list.push(assembly.part(key, at, self.level, self.place, index)?);
        }
        list.extend(inline);
        Ok(())
    }

    fn refused(&self) -> ProjectPartsError {
        self.place.refused(self.gaps[0].index)
    }
}

trait LeavesOut {
    fn fill(&mut self, list: &mut List<'_>, _: &mut Assembly<'_>) -> Result<(), ProjectPartsError> {
        Err(list.refused())
    }
}

trait Part: LeavesOut + DeserializeOwned + Clone {
    const DEFINITION: &'static str;

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self>;
}

impl LeavesOut for Project {
    fn fill(
        &mut self,
        list: &mut List<'_>,
        assembly: &mut Assembly<'_>,
    ) -> Result<(), ProjectPartsError> {
        match list.place {
            Place::Sources => list.fill::<_, MAX_CLIPS>(&mut self.sources, assembly),
            Place::EffectResources => {
                list.fill::<_, MAX_EFFECT_RESOURCES>(&mut self.effect_resources, assembly)
            }
            Place::Compositions => {
                list.fill::<_, MAX_COMPOSITIONS>(&mut self.compositions, assembly)
            }
            Place::Data => list.fill::<_, MAX_DATA_SETS>(&mut self.data, assembly),
            Place::Clips { track } => {
                let track = self
                    .timeline
                    .tracks
                    .get_mut(track)
                    .ok_or_else(|| list.refused())?;
                list.fill::<_, MAX_CLIPS_PER_TRACK>(&mut track.clips, assembly)
            }
            _ => Err(list.refused()),
        }
    }
}

impl LeavesOut for EffectResource {}

impl Part for EffectResource {
    const DEFINITION: &'static str = "EffectResource";

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self> {
        match *at {
            At::EffectResource(resource) => project.effect_resources.get(resource),
            _ => None,
        }
    }
}

impl LeavesOut for DataSet {}

impl Part for DataSet {
    const DEFINITION: &'static str = "DataSet";

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self> {
        match *at {
            At::Data(set) => project.data.get(set),
            _ => None,
        }
    }
}

impl LeavesOut for Clip {}

impl Part for Clip {
    const DEFINITION: &'static str = "Clip";

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self> {
        match *at {
            At::Clip { track, clip } => project.timeline.tracks.get(track)?.clips.get(clip),
            _ => None,
        }
    }
}

const fn shape_items(generator: &Generator) -> Option<&Vec<ShapeItem>> {
    match generator {
        Generator::Shapes { items } => Some(items),
        _ => None,
    }
}

const fn shape_items_mut(generator: &mut Generator) -> Option<&mut Vec<ShapeItem>> {
    match generator {
        Generator::Shapes { items } => Some(items),
        _ => None,
    }
}

impl LeavesOut for MediaSource {
    fn fill(
        &mut self,
        list: &mut List<'_>,
        assembly: &mut Assembly<'_>,
    ) -> Result<(), ProjectPartsError> {
        let items = self.generator.as_mut().and_then(shape_items_mut);
        match (list.place, items) {
            (Place::SourceItems, Some(items)) => list.fill::<_, MAX_SHAPE_ITEMS>(items, assembly),
            _ => Err(list.refused()),
        }
    }
}

impl Part for MediaSource {
    const DEFINITION: &'static str = "MediaSource";

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self> {
        match *at {
            At::Source(source) => project.sources.get(source),
            _ => None,
        }
    }
}

impl LeavesOut for Composition {
    fn fill(
        &mut self,
        list: &mut List<'_>,
        assembly: &mut Assembly<'_>,
    ) -> Result<(), ProjectPartsError> {
        match list.place {
            Place::Nodes => list.fill::<_, MAX_COMPOSITION_NODES>(&mut self.nodes, assembly),
            _ => Err(list.refused()),
        }
    }
}

impl Part for Composition {
    const DEFINITION: &'static str = "Composition";

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self> {
        match *at {
            At::Composition(composition) => project.compositions.get(composition),
            _ => None,
        }
    }
}

impl LeavesOut for CompositionNode {
    fn fill(
        &mut self,
        list: &mut List<'_>,
        assembly: &mut Assembly<'_>,
    ) -> Result<(), ProjectPartsError> {
        let items = match &mut self.op {
            NodeOp::Generator { generator, .. } => shape_items_mut(generator),
            _ => None,
        };
        match (list.place, items) {
            (Place::NodeItems, Some(items)) => list.fill::<_, MAX_SHAPE_ITEMS>(items, assembly),
            _ => Err(list.refused()),
        }
    }
}

impl Part for CompositionNode {
    const DEFINITION: &'static str = "CompositionNode";

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self> {
        match *at {
            At::Node { composition, node } => {
                project.compositions.get(composition)?.nodes.get(node)
            }
            _ => None,
        }
    }
}

impl LeavesOut for ShapeItem {
    fn fill(
        &mut self,
        list: &mut List<'_>,
        assembly: &mut Assembly<'_>,
    ) -> Result<(), ProjectPartsError> {
        match (list.place, self) {
            (Place::GroupItems, Self::Group { items, .. }) => {
                list.fill::<_, MAX_SHAPE_ITEMS>(items, assembly)
            }
            _ => Err(list.refused()),
        }
    }
}

impl Part for ShapeItem {
    const DEFINITION: &'static str = "ShapeItem";

    fn find<'p>(project: &'p Project, at: &At) -> Option<&'p Self> {
        let At::Item { of, path } = at else {
            return None;
        };
        let items = match *of {
            ItemsOf::Source(source) => {
                shape_items(project.sources.get(source)?.generator.as_ref()?)?
            }
            ItemsOf::Node { composition, node } => {
                match &project.compositions.get(composition)?.nodes.get(node)?.op {
                    NodeOp::Generator { generator, .. } => shape_items(generator)?,
                    _ => return None,
                }
            }
        };
        let (first, inner) = path.split_first()?;
        inner.iter().try_fold(items.get(*first)?, |item, index| {
            let Self::Group { items, .. } = item else {
                return None;
            };
            items.get(*index)
        })
    }
}

fn json_error(message: impl fmt::Display) -> ProjectPartsError {
    ProjectLoadError::Json(serde_json::Error::custom(message)).into()
}

fn ensure_depth(depth: usize) -> Result<(), ProjectPartsError> {
    if depth > MAX_JSON_DEPTH {
        return Err(json_error("recursion limit exceeded"));
    }
    Ok(())
}

fn nesting(json: &str) -> usize {
    let mut depth = 0_usize;
    let mut deepest = 0;
    let mut bytes = json.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                while let Some(byte) = bytes.next() {
                    match byte {
                        b'"' => break,
                        b'\\' => {
                            bytes.next();
                        }
                        _ => {}
                    }
                }
            }
            b'[' | b'{' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}
