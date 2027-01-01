//! Lowers every spec node, components included, to the few primitives the emitter places
//! ([`Prim`]), with theme defaults filled in, times in ticks, and caption files parsed.

mod anim;
mod media;
mod prim;
mod visual;

pub(crate) use alpha2_model::clip_runs;
pub(crate) use prim::*;
pub(crate) use visual::effect_id;

use std::collections::BTreeMap;

use alpha2_time::MAX_SERIALIZED_TICKS;

use crate::ComposeError;
use crate::compile::Context;
use crate::spec::{Align, Fit, Inset, MatteUse, Media, Motion, Node, Transition, TransitionChoice};

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub(crate) fn ticks_scaled(ticks: i64, factor: f64) -> i64 {
    (ticks as f64 * factor).round() as i64
}

const CLIP_END_KEYFRAMES: usize = 2;
const MAX_NODES_AROUND_ONE: usize = alpha2_model::MAX_COMPOSITION_DEPTH;
const MAX_SPEED_POINTS: usize = alpha2_model::MAX_KEYFRAMES - CLIP_END_KEYFRAMES;

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub(crate) fn seconds_to_ticks(seconds: f64) -> i64 {
    (seconds * alpha2_time::TICKS_PER_SECOND as f64).round() as i64
}

/// The latest time a project holds, for messages.
pub(crate) fn latest_time() -> String {
    format!(
        "the latest time a project holds ({MAX_SERIALIZED_TICKS} ticks, {} s)",
        MAX_SERIALIZED_TICKS / alpha2_time::TICKS_PER_SECOND
    )
}

/// `a + b` ticks, refused at `path` past the latest time a project holds.
pub(crate) fn add_ticks(a: i64, b: i64, path: &str) -> Result<i64, ComposeError> {
    a.checked_add(b)
        .filter(|sum| *sum <= MAX_SERIALIZED_TICKS)
        .ok_or_else(|| ComposeError::new(path, format!("it ends past {}", latest_time())))
}

/// The most units of a revealed text changing at once, which keeps the range selector's
/// offset inside the indices a project allows.
const REVEAL_MAX_OVERLAP: i64 = 1024;

/// The largest magnitude a counter counts to; past it a 64-bit float loses whole digits.
const COUNTER_MAX: f64 = 1e15;

/// A node's `enter`, `exit` and `stagger`, for the nodes that take them.
fn motion_fields(node: &Node) -> (Option<&Motion>, Option<&Motion>, Option<f64>) {
    match node {
        Node::Sequence(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Stack(node) => (node.enter.as_ref(), node.exit.as_ref(), node.stagger),
        Node::Grid(node) => (node.enter.as_ref(), node.exit.as_ref(), node.stagger),
        Node::Media(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Text(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Color(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Generator(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Layout(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Counter(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Group(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Shape(node) => (node.enter.as_ref(), node.exit.as_ref(), None),
        Node::Matte(_)
        | Node::Mask(_)
        | Node::Adjustment(_)
        | Node::Box(_)
        | Node::Captions(_)
        | Node::Audio(_)
        | Node::Raw(_)
        | Node::Slideshow(_)
        | Node::CaptionedVideo(_)
        | Node::MusicBed(_) => (None, None, None),
    }
}

fn draws_no_picture(node: &Node) -> Option<&'static str> {
    let children = match node {
        Node::Audio(_) | Node::MusicBed(_) => return Some("a sound"),
        Node::Adjustment(_) => return Some("an adjustment"),
        Node::Sequence(node) => &node.children,
        Node::Stack(node) => &node.children,
        Node::Grid(node) => &node.children,
        Node::Group(node) => &node.children,
        Node::Mask(node) => return draws_no_picture(&node.content),
        Node::Matte(node) => return draws_no_picture(&node.content),
        _ => return None,
    };
    let mut without_a_picture = children.iter().map(draws_no_picture);
    let first = without_a_picture.next()??;
    without_a_picture
        .all(|drawn| drawn.is_some())
        .then_some(first)
}

fn has_staggered_motion(node: &Node) -> bool {
    let children = match node {
        Node::Stack(node) => &node.children,
        Node::Grid(node) => &node.children,
        _ => return false,
    };
    let (enter, exit, _) = motion_fields(node);
    let enters = |child| motion_fields(child).0.is_some();
    enter.is_some() || exit.is_some() || children.iter().any(enters)
}

const ALIGNS: [(Align, f32, f32); 9] = [
    (Align::Center, 0.5, 0.5),
    (Align::Top, 0.5, 0.0),
    (Align::Bottom, 0.5, 1.0),
    (Align::Left, 0.0, 0.5),
    (Align::Right, 1.0, 0.5),
    (Align::TopLeft, 0.0, 0.0),
    (Align::TopRight, 1.0, 0.0),
    (Align::BottomLeft, 0.0, 1.0),
    (Align::BottomRight, 1.0, 1.0),
];

/// Where `align` lies in a unit square.
pub(crate) fn align_point(align: Align) -> (f32, f32) {
    ALIGNS
        .iter()
        .find(|(candidate, _, _)| *candidate == align)
        .map_or((0.5, 0.5), |&(_, x, y)| (x, y))
}

fn inset_sides(inset: Option<Inset>) -> [f32; 4] {
    match inset {
        None => [0.0; 4],
        Some(Inset::Uniform(value)) => [value; 4],
        Some(Inset::Sides(sides)) => sides,
    }
}

impl Context<'_> {
    fn error(path: &str, message: impl Into<String>) -> ComposeError {
        ComposeError::new(path, message)
    }

    /// Seconds a field holds as ticks: finite, not negative, and no later than a project holds.
    pub(crate) fn time(path: &str, field: &str, seconds: f64) -> Result<i64, ComposeError> {
        if !(seconds.is_finite() && seconds >= 0.0) {
            return Err(Self::error(
                &format!("{path}.{field}"),
                format!("{seconds} is not a time: seconds are finite and not negative"),
            ));
        }
        let ticks = seconds_to_ticks(seconds);
        if ticks > MAX_SERIALIZED_TICKS {
            return Err(Self::error(
                &format!("{path}.{field}"),
                format!("{seconds} s is past {}", latest_time()),
            ));
        }
        Ok(ticks)
    }

    pub(crate) fn facts_duration(
        &self,
        file: &str,
        field: &str,
        instead: &str,
    ) -> Result<i64, ComposeError> {
        let facts = self.facts.media.get(file).ok_or_else(|| {
            Self::error(
                field,
                format!(
                    "no duration for \"{file}\" in the facts; gather them for every file \
                     `requirements` lists"
                ),
            )
        })?;
        let ticks = facts.duration_ticks.ok_or_else(|| {
            Self::error(
                field,
                format!("\"{file}\" has no length that can be measured; give {instead}"),
            )
        })?;
        if !(0..=MAX_SERIALIZED_TICKS).contains(&ticks) {
            return Err(Self::error(
                field,
                format!(
                    "the facts give \"{file}\" a duration of {ticks} ticks; a duration is 0 to {}",
                    latest_time()
                ),
            ));
        }
        Ok(ticks)
    }

    pub(crate) fn facts_start(&self, file: &str, field: &str) -> Result<i64, ComposeError> {
        let Some(facts) = self.facts.media.get(file) else {
            return Ok(0);
        };
        let start = facts.start_ticks.unwrap_or(0);
        let end = facts.duration_ticks.unwrap_or(MAX_SERIALIZED_TICKS);
        if start != 0 && !(0..end).contains(&start) {
            return Err(Self::error(
                field,
                format!(
                    "the facts give \"{file}\" a start of {start} ticks; a start is 0 or later, and \
                     before the file's end"
                ),
            ));
        }
        Ok(start)
    }

    fn speed_points(path: &str, media: &Media) -> Result<Vec<(i64, f64)>, ComposeError> {
        let field = format!("{path}.speed_points");
        if media.speed_points.is_empty() {
            return Ok(Vec::new());
        }
        #[expect(clippy::float_cmp, reason = "1 is the speed a node without one has")]
        let sped = media.speed.is_some_and(|speed| speed != 1.0);
        if sped {
            return Err(Self::error(
                &field,
                "a video takes speed or speed_points, not both",
            ));
        }
        if media.when_short == Some(crate::spec::WhenShort::Stretch)
            || media.when_long == Some(crate::spec::WhenLong::Stretch)
        {
            return Err(Self::error(
                &field,
                "a video with speed_points does not stretch (when_short or when_long stretch)",
            ));
        }
        if media.speed_points.len() > MAX_SPEED_POINTS {
            return Err(Self::error(
                &field,
                format!(
                    "{} speed points are more than the {MAX_SPEED_POINTS} a video takes",
                    media.speed_points.len()
                ),
            ));
        }
        let mut points: Vec<(i64, f64)> = Vec::with_capacity(media.speed_points.len());
        for (index, point) in media.speed_points.iter().enumerate() {
            let at = Self::time(&format!("{field}[{index}]"), "at", point.at)?;
            if points.last().is_some_and(|(before, _)| at < *before) {
                return Err(Self::error(
                    &format!("{field}[{index}].at"),
                    format!("{} s is before the point it follows", point.at),
                ));
            }
            if !(point.speed.is_finite() && point.speed >= 0.0) {
                return Err(Self::error(
                    &format!("{field}[{index}].speed"),
                    format!("{} is not a speed here: it is 0 or more", point.speed),
                ));
            }
            points.push((at, point.speed));
        }
        Ok(points)
    }

    fn optional_time(
        path: &str,
        field: &str,
        seconds: Option<f64>,
    ) -> Result<Option<i64>, ComposeError> {
        seconds
            .map(|seconds| Self::time(path, field, seconds))
            .transpose()
    }

    fn head(
        path: &str,
        id: Option<&String>,
        at: Option<f64>,
        duration: Option<f64>,
    ) -> Result<Head, ComposeError> {
        let duration = Self::optional_time(path, "duration", duration)?;
        if duration == Some(0) {
            return Err(Self::error(
                &format!("{path}.duration"),
                "a node lasts longer than zero",
            ));
        }
        Ok(Head {
            path: path.to_owned(),
            id: id.cloned(),
            at: Self::optional_time(path, "at", at)?,
            duration,
            motion: None,
            stagger: 0,
        })
    }

    fn unit(
        path: &str,
        field: &str,
        value: Option<f32>,
        default: f32,
    ) -> Result<f32, ComposeError> {
        match value {
            None => Ok(default),
            Some(value) if value.is_finite() && (0.0..=1.0).contains(&value) => Ok(value),
            Some(value) => Err(Self::error(
                &format!("{path}.{field}"),
                format!("{value} is outside 0..=1"),
            )),
        }
    }

    /// Refuses `text` longer than one text holds, at `path`.
    fn text_length(text: &str, path: &str) -> Result<(), ComposeError> {
        if text.len() > alpha2_model::MAX_TEXT_CONTENT_BYTES {
            return Err(Self::error(
                path,
                format!(
                    "the text is {} bytes, and a text holds at most {}",
                    text.len(),
                    alpha2_model::MAX_TEXT_CONTENT_BYTES
                ),
            ));
        }
        Ok(())
    }

    /// The theme size `fraction` in pixels.
    pub(crate) fn theme_px(&self, fraction: f32) -> f32 {
        fraction * self.short_side()
    }

    /// The transition `choice` asks for, if any.
    fn transition(
        &self,
        path: &str,
        choice: Option<&TransitionChoice>,
        default: Option<&Transition>,
    ) -> Result<Option<Transition>, ComposeError> {
        let transition = match choice {
            None => default.cloned(),
            Some(TransitionChoice::Named(name)) => match name.as_str() {
                "none" | "cut" => None,
                "theme" => Some(self.theme.transition.clone()),
                kind => Some(Transition {
                    kind: kind.to_owned(),
                    duration: self.theme.transition.duration,
                    easing: self.theme.transition.easing.clone(),
                    params: BTreeMap::new(),
                    version: None,
                }),
            },
            Some(TransitionChoice::Given(transition)) => Some(transition.clone()),
        };
        if let Some(transition) = &transition {
            let effect = alpha2_model::ClipEffect {
                id: crate::compile::transition_effect_id(&transition.kind),
                version: transition.version.unwrap_or(1),
                params: transition.params.clone(),
                resources: BTreeMap::new(),
            };
            alpha2_model::check_builtin_effect(&effect, alpha2_model::EffectKind::Transition)
                .map_err(|problem| {
                    Self::error(
                        &format!("{path}.transition"),
                        format!(
                            "the transition \"{}\" ({}) {problem}; schema/effects.v1.json lists \
                             the transitions",
                            transition.kind, effect.id
                        ),
                    )
                })?;
            let ticks = Self::time(
                &format!("{path}.transition"),
                "duration",
                transition.duration,
            )?;
            if ticks == 0 {
                return Err(Self::error(
                    &format!("{path}.transition.duration"),
                    "a transition lasts longer than zero",
                ));
            }
        }
        Ok(transition)
    }

    /// Lowers `node` and adds its entrance, exit and stagger.
    pub(crate) fn lower(&mut self, node: &Node, path: &str) -> Result<Prim, ComposeError> {
        if self.open_nodes > MAX_NODES_AROUND_ONE {
            return Err(Self::error(
                path,
                format!("nodes nest at most {MAX_NODES_AROUND_ONE} deep"),
            ));
        }
        self.open_nodes += 1;
        let mut prim = self.lower_node(node, path)?;
        self.open_nodes -= 1;
        if let Prim::Audio(audio) = &prim {
            self.duck_targets.extend(audio.duck_under.clone());
        }
        let (enter, exit, stagger) = motion_fields(node);
        let preset = |field: &str, motion: Option<&Motion>| {
            motion
                .map(|motion| self.preset(path, field, motion))
                .transpose()
                .map(Option::flatten)
        };
        let (enter, exit) = (preset("enter", enter)?, preset("exit", exit)?);
        if enter.is_some() || exit.is_some() {
            prim.head_mut().motion = Some(Box::new(NodeMotion { enter, exit }));
        }
        if let Some(stagger) = stagger {
            let stagger = Self::time(path, "stagger", stagger)?;
            if stagger > 0 && !has_staggered_motion(node) {
                return Err(Self::error(
                    &format!("{path}.stagger"),
                    "nothing enters: give the node or its children an `enter`",
                ));
            }
            prim.head_mut().stagger = stagger;
        }
        Ok(prim)
    }

    fn lower_picture(&mut self, node: &Node, path: &str, role: &str) -> Result<Prim, ComposeError> {
        if let Some(drawn) = draws_no_picture(node) {
            return Err(Self::error(
                path,
                format!("{drawn} draws no picture of its own, so it cannot be {role}"),
            ));
        }
        self.lower(node, path)
    }

    #[allow(clippy::too_many_lines)]
    fn lower_node(&mut self, node: &Node, path: &str) -> Result<Prim, ComposeError> {
        match node {
            Node::Sequence(sequence) => {
                let children =
                    self.lower_children(&sequence.children, &format!("{path}.children"))?;
                Ok(Prim::Sequence(SequencePrim {
                    head: Self::head(path, sequence.id.as_ref(), sequence.at, sequence.duration)?,
                    children,
                    transition: self.transition(path, sequence.transition.as_ref(), None)?,
                }))
            }
            Node::Stack(stack) => Ok(Prim::Stack(StackPrim {
                head: Self::head(path, stack.id.as_ref(), stack.at, stack.duration)?,
                children: self.lower_children(&stack.children, &format!("{path}.children"))?,
                inset: inset_sides(stack.inset),
                grid: None,
            })),
            Node::Grid(grid) => {
                let children = self.lower_children(&grid.children, &format!("{path}.children"))?;
                Ok(Prim::Stack(StackPrim {
                    head: Self::head(path, grid.id.as_ref(), grid.at, grid.duration)?,
                    inset: inset_sides(grid.inset),
                    grid: Some(GridLayout {
                        columns: Self::columns(path, grid.columns, children.len())?,
                        gap: Self::pixels(path, "gap", grid.gap)?,
                        length: grid.length,
                    }),
                    children,
                }))
            }
            Node::Media(media) => self.lower_media(media, path),
            Node::Group(group) => self.lower_group(group, path),
            Node::Adjustment(adjustment) => Ok(Prim::Adjustment(Box::new(AdjustmentPrim {
                head: Self::head(
                    path,
                    adjustment.id.as_ref(),
                    adjustment.at,
                    adjustment.duration,
                )?,
                opacity: adjustment
                    .opacity
                    .as_ref()
                    .map(|opacity| {
                        Self::anim(&format!("{path}.opacity"), opacity, |value| {
                            (0.0..=1.0).contains(value)
                        })
                    })
                    .transpose()?
                    .unwrap_or(AnimPrim::Value(1.0)),
                blend: adjustment.blend.unwrap_or_default(),
                effects: adjustment
                    .effects
                    .iter()
                    .enumerate()
                    .map(|(index, effect)| {
                        self.lower_effect(effect, &format!("{path}.effects[{index}]"))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            }))),
            Node::Shape(shape) => self.lower_shape(shape, path),
            Node::Box(node) => Ok(Prim::Box(Box::new(BoxPrim {
                head: Self::head(path, node.id.as_ref(), node.at, node.duration)?,
                inset: inset_sides(node.inset),
                tree: self.box_tree(node, path)?,
            }))),
            Node::Matte(matte) => Ok(Prim::Coverage(Box::new(CoveragePrim {
                number: self.coverage_number(),
                head: Self::head(path, matte.id.as_ref(), matte.at, matte.duration)?,
                inset: inset_sides(matte.inset),
                content: self.lower(&matte.content, &format!("{path}.content"))?,
                by: Coverage::Matte {
                    by: self.lower_picture(&matte.by, &format!("{path}.by"), "a matte")?,
                    mode: match (matte.uses.unwrap_or_default(), matte.invert) {
                        (MatteUse::Alpha, false) => alpha2_model::MatteMode::Alpha,
                        (MatteUse::Alpha, true) => alpha2_model::MatteMode::AlphaInverted,
                        (MatteUse::Luma, false) => alpha2_model::MatteMode::Luma,
                        (MatteUse::Luma, true) => alpha2_model::MatteMode::LumaInverted,
                    },
                },
            }))),
            Node::Mask(mask) => {
                if mask.shapes.is_empty() || mask.shapes.len() > alpha2_model::MAX_CLIP_MASKS {
                    return Err(Self::error(
                        &format!("{path}.shapes"),
                        format!("a mask has 1 to {} outlines", alpha2_model::MAX_CLIP_MASKS),
                    ));
                }
                let shapes = mask
                    .shapes
                    .iter()
                    .enumerate()
                    .map(|(index, shape)| {
                        let at = format!("{path}.shapes[{index}]");
                        Ok(MaskShapePrim {
                            geometry: Self::geometry(&shape.geometry, &at)?,
                            mode: shape.mode.unwrap_or_default(),
                            feather: match &shape.feather {
                                Some(feather) => {
                                    Self::anim(&format!("{at}.feather"), feather, |value| {
                                        value.is_finite() && *value >= 0.0
                                    })?
                                }
                                None => AnimPrim::Value(0.0),
                            },
                            invert: shape.invert,
                        })
                    })
                    .collect::<Result<Vec<_>, ComposeError>>()?;
                Ok(Prim::Coverage(Box::new(CoveragePrim {
                    number: self.coverage_number(),
                    head: Self::head(path, mask.id.as_ref(), mask.at, mask.duration)?,
                    inset: inset_sides(mask.inset),
                    content: self.lower(&mask.content, &format!("{path}.content"))?,
                    by: Coverage::Mask(shapes),
                })))
            }
            Node::Text(text) => self.lower_text(text, path),
            Node::Color(color) => Ok(Prim::Visual(Box::new(Visual {
                head: Self::head(path, color.id.as_ref(), color.at, color.duration)?,
                inset: inset_sides(color.inset),
                fit: Fit::Fill,
                align: Align::Center,
                opacity: 1.0,
                fade_in: 0,
                fade_out: 0,
                zoom: None,
                motion_blur: false,
                content: Content::Color(
                    color
                        .color
                        .as_ref()
                        .map_or(self.theme.surface, |color| self.solid(color)),
                ),
            }))),
            Node::Generator(node) => Ok(Prim::Visual(Box::new(Visual {
                head: Self::head(path, node.id.as_ref(), node.at, node.duration)?,
                inset: inset_sides(node.inset),
                fit: Fit::Fill,
                align: Align::Center,
                opacity: 1.0,
                fade_in: 0,
                fade_out: 0,
                zoom: None,
                motion_blur: false,
                content: Content::Generator(Box::new(Self::lower_generator(
                    &node.generator,
                    &format!("{path}.generator"),
                )?)),
            }))),
            Node::Captions(captions) => self.lower_captions(captions, path),
            Node::Layout(layout) => {
                let (width, height) = self.canvas();
                let tree = alpha2_model::Generator::Layout {
                    root: layout.root.clone(),
                };
                tree.validate_on(width, height).map_err(|issue| {
                    Self::error(&format!("{path}.root"), crate::compile::issue_text(&issue))
                })?;
                let inputs = self.layout_inputs(layout, &tree, path)?;
                Ok(Prim::Visual(Box::new(Visual {
                    head: Self::head(path, layout.id.as_ref(), layout.at, layout.duration)?,
                    inset: inset_sides(layout.inset),
                    fit: Fit::Contain,
                    align: layout.align.unwrap_or_default(),
                    opacity: 1.0,
                    fade_in: 0,
                    fade_out: 0,
                    zoom: None,
                    motion_blur: false,
                    content: Content::Layout(layout.root.clone(), inputs),
                })))
            }
            Node::Audio(audio) => self.lower_audio(audio, path),
            Node::Raw(raw) => Ok(Prim::Raw(
                Head {
                    path: path.to_owned(),
                    ..Head::default()
                },
                Box::new(raw.clone()),
            )),
            Node::Slideshow(slideshow) => self.lower_slideshow(slideshow, path),
            Node::CaptionedVideo(captioned) => {
                let mut video = Self::item_media(&captioned.video, &format!("{path}.video"))?;
                video.fit = Some(video.fit.or(captioned.fit).unwrap_or(Fit::Cover));
                let video = self.lower(&Node::Media(video), &format!("{path}.video"))?;
                let captions =
                    self.lower_captions(&captioned.captions, &format!("{path}.captions"))?;
                let mut head = Self::head(path, captioned.id.as_ref(), captioned.at, None)?;
                if let Prim::Visual(visual) = &video {
                    let played = match &visual.content {
                        Content::Video(video) if !video.looped => Some(video.natural()),
                        _ => None,
                    };
                    head.duration = visual
                        .head
                        .duration
                        .or(played)
                        .map(|length| {
                            add_ticks(visual.head.at.unwrap_or(0), length, &visual.head.path)
                        })
                        .transpose()?;
                }
                Ok(Prim::Stack(StackPrim {
                    head,
                    children: vec![video, captions],
                    inset: [0.0; 4],
                    grid: None,
                }))
            }
            Node::MusicBed(music) => self.lower_music_bed(music, path),
            Node::Counter(counter) => self.lower_counter(counter, path),
        }
    }

    fn lower_children(&mut self, children: &[Node], path: &str) -> Result<Vec<Prim>, ComposeError> {
        children
            .iter()
            .enumerate()
            .map(|(index, child)| self.lower(child, &format!("{path}[{index}]")))
            .collect()
    }

    fn pixels(path: &str, field: &str, value: f32) -> Result<f32, ComposeError> {
        if value.is_finite() && value >= 0.0 {
            Ok(value)
        } else {
            Err(Self::error(
                &format!("{path}.{field}"),
                format!("{value} is not a length: pixels are finite and not negative"),
            ))
        }
    }

    /// The grid's columns: as given, or the fewest that make it no taller than wide.
    fn columns(path: &str, columns: Option<u32>, cells: usize) -> Result<u32, ComposeError> {
        match columns {
            Some(0) => Err(Self::error(
                &format!("{path}.columns"),
                "a grid has at least one column",
            )),
            Some(columns) => Ok(columns),
            None => {
                let cells = u32::try_from(cells.max(1)).unwrap_or(u32::MAX);
                let mut columns = 1;
                while columns * columns < cells {
                    columns += 1;
                }
                Ok(columns)
            }
        }
    }
}
