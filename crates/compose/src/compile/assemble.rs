use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use alpha2_model::{
    AudioEffect, AudioNodeRef, Composition, ErrorSubject, MediaSource, ModelError, Project,
    ProjectId, Timeline, Track, TrackId, TrackKind,
};

use crate::lower::Prim;
use crate::spec::{Loudness, VideoSpec};
use crate::{Compiled, ComposeError, Facts, LoudnessTarget};

use super::{Context, Hold, Lane, Lanes, Length, Slot};

/// A generator's problem as text: where in its tree, and what.
pub(crate) fn issue_text(issue: &alpha2_model::GeneratorIssue) -> String {
    match issue {
        alpha2_model::GeneratorIssue::Layout(issue) => format!("{} {}", issue.at, issue.problem),
        alpha2_model::GeneratorIssue::Shape(issue) => format!("{} {}", issue.at, issue.problem),
        alpha2_model::GeneratorIssue::Invalid => "a field is out of range".to_owned(),
        alpha2_model::GeneratorIssue::TextRun { run } => {
            format!("text run {run} has a style out of range")
        }
        alpha2_model::GeneratorIssue::Effect { id, problem } => format!("effect {id} {problem}"),
    }
}

/// A model refusal of the compiled project, reported at the node that made the refused object.
pub(crate) fn model_refusal(error: &ModelError, made_by: &HashMap<String, String>) -> ComposeError {
    let path_of = |id: &str| made_by.get(id).map_or("spec", String::as_str);
    let path = error.subject().map_or("spec", |subject| match subject {
        ErrorSubject::Clip(id) => path_of(id.as_str()),
        ErrorSubject::Source(id) => path_of(id.as_str()),
        ErrorSubject::Track(id) => path_of(id.as_str()),
        ErrorSubject::Composition(id) => path_of(id.as_str()),
        ErrorSubject::DataSet(id) => path_of(id.as_str()),
        ErrorSubject::EffectResource(id) => path_of(id.as_str()),
        _ => "spec",
    });
    let message = match error {
        ModelError::OverlappingClips { first, .. } => format!(
            "the compiled project is not valid: {error}; the other clip is {}'s",
            path_of(first.as_str())
        ),
        _ => format!("the compiled project is not valid: {error}"),
    };
    ComposeError::new(path, message)
}

/// A project id from `name`: letters and digits, lowercased, words joined by `-`.
fn project_id(name: &str) -> ProjectId {
    let slug = name
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join("-");
    ProjectId::new(if slug.is_empty() {
        "video".to_owned()
    } else {
        slug
    })
    .expect("not empty")
}

#[allow(clippy::too_many_lines)]
pub(crate) fn compile(
    spec: &VideoSpec,
    facts: &Facts,
    fonts: &[Arc<[u8]>],
) -> Result<Compiled, ComposeError> {
    if spec.compose_version != crate::COMPOSE_VERSION {
        return Err(ComposeError::new(
            "spec.compose_version",
            format!(
                "this build reads compose version {}, not {}",
                crate::COMPOSE_VERSION,
                spec.compose_version
            ),
        ));
    }
    let mut context = Context::new(spec, facts, fonts)?;
    let body = context.lower(&spec.body, "spec.body")?;
    let overlays = spec
        .overlays
        .iter()
        .enumerate()
        .map(|(index, node)| context.lower(node, &format!("spec.overlays[{index}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let audio = spec
        .audio
        .iter()
        .enumerate()
        .map(|(index, node)| {
            let path = format!("spec.audio[{index}]");
            match node {
                crate::spec::Node::Audio(_) | crate::spec::Node::MusicBed(_) => {
                    context.lower(node, &path)
                }
                _ => Err(ComposeError::new(
                    &path,
                    "`audio` takes audio and music_bed nodes",
                )),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let total = match spec.duration {
        Some(seconds) => Context::time("spec", "duration", seconds)?,
        None => context.length(&body)?.resolve(),
    };
    if total <= 0 {
        return Err(ComposeError::new(
            "spec.body",
            "the video lasts no time: give the body a length, or the spec a duration",
        ));
    }
    let root = Slot {
        start: 0,
        len: total,
        rect: context.canvas_rect(),
        hold: Hold::None,
        ramp: None,
        owners: BTreeSet::from(["body".to_owned()]),
        motions: Vec::new(),
        pending: Vec::new(),
        delay: 0,
    };
    let mut lanes = Lanes::default();
    let mut body = body;
    body.head_mut().at = None;
    context.emit(&body, &root, &mut lanes)?;
    let mut raw_assets = BTreeMap::new();
    let mut raw_sources = Vec::new();
    let mut raw_compositions = Vec::new();
    for prim in overlays.iter().chain(&audio) {
        if let Prim::Raw(head, raw) = prim {
            let ids = raw
                .sources
                .iter()
                .map(|source| source.id.to_string())
                .chain(raw.tracks.iter().flat_map(|track| {
                    std::iter::once(track.id.to_string())
                        .chain(track.clips.iter().map(|clip| clip.id.to_string()))
                }))
                .chain(
                    raw.compositions
                        .iter()
                        .map(|composition| composition.id.to_string()),
                );
            for id in ids {
                context.made_by.insert(id, head.path.clone());
            }
            for track in &raw.tracks {
                let mut lane = Lane::new(track.kind, &BTreeSet::new(), &prim.head().path);
                lane.raw = Some(track.clone());
                if track.kind == TrackKind::Audio {
                    lanes.audio.push(lane);
                } else {
                    lanes.visual.push(lane);
                }
            }
            raw_sources.extend(raw.sources.iter().cloned());
            raw_compositions.extend(raw.compositions.iter().cloned());
            raw_assets.extend(raw.assets.clone());
            continue;
        }
        let at = prim.head().at.unwrap_or(0);
        if at >= total {
            context.warn(
                &crate::diagnose::LINT_STARTS_AFTER_END,
                &prim.head().path,
                "it starts after the video ends, so it is not shown",
            );
            continue;
        }
        let remaining = total - at;
        let len = match context.length(prim)? {
            Length::Fixed(ticks) => ticks.min(remaining),
            Length::Flexible(_) => remaining,
        };
        let slot = Slot {
            start: at,
            len,
            owners: BTreeSet::new(),
            ..root.clone()
        };
        let mut placed = Lanes::default();
        context.emit(prim, &slot, &mut placed)?;
        lanes.stack(placed);
    }
    if spec.duration.is_some() {
        context.fill_to(&mut lanes, total);
    }
    assemble(
        spec,
        context,
        lanes,
        raw_sources,
        raw_compositions,
        raw_assets,
    )
}

#[allow(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    clippy::too_many_lines
)]
fn assemble(
    spec: &VideoSpec,
    mut context: Context<'_>,
    lanes: Lanes,
    raw_sources: Vec<MediaSource>,
    raw_compositions: Vec<Composition>,
    raw_assets: BTreeMap<String, String>,
) -> Result<Compiled, ComposeError> {
    let mut next_track = 0;
    let mut counts = BTreeMap::<&str, u32>::new();
    let ordered = lanes
        .visual
        .into_iter()
        .chain(lanes.audio)
        .collect::<Vec<_>>();
    if let Some(lane) = ordered.get(alpha2_model::MAX_TRACKS) {
        return Err(ComposeError::new(
            &lane.path,
            format!(
                "the video needs {} tracks, and a project holds at most {}; each stacked child, \
                 grid cell and overlay takes its own",
                ordered.len(),
                alpha2_model::MAX_TRACKS
            ),
        ));
    }
    let ids = ordered
        .iter()
        .map(|lane| match &lane.raw {
            Some(track) => track.id.clone(),
            None => TrackId::new(Context::fresh(&context.reserved, &mut next_track, "t"))
                .expect("not empty"),
        })
        .collect::<Vec<_>>();
    for (lane, id) in ordered.iter().zip(&ids) {
        context
            .made_by
            .entry(id.to_string())
            .or_insert_with(|| lane.path.clone());
    }
    let mut tracks = Vec::with_capacity(ordered.len());
    for (index, lane) in ordered.iter().enumerate() {
        if let Some(track) = &lane.raw {
            tracks.push(track.clone());
            continue;
        }
        let name = match lane.kind {
            TrackKind::Audio => "audio",
            TrackKind::Caption => "captions",
            _ => "video",
        };
        let count = counts.entry(name).or_default();
        *count += 1;
        let mut track = Track::new(ids[index].clone(), format!("{name} {count}"), lane.kind);
        track.clips.clone_from(&lane.clips);
        track.transitions.clone_from(&lane.transitions);
        if lane.kind == TrackKind::Caption {
            track.captions.clone_from(&lane.captions);
        }
        if let Some((target, depth, path)) = &lane.duck {
            let audible = |other: &Lane| {
                other.clips.iter().any(|clip| {
                    !clip.audio.muted
                        && context
                            .sources
                            .get(&clip.source_id)
                            .is_some_and(MediaSource::is_audible)
                })
            };
            let found = ordered
                .iter()
                .enumerate()
                .filter(|&(other, candidate)| {
                    other != index && candidate.owners.contains(target) && audible(candidate)
                })
                .map(|(other, _)| other)
                .collect::<Vec<_>>();
            let sidechain = match found.as_slice() {
                [only] => ids[*only].clone(),
                [] => {
                    return Err(ComposeError::new(
                        &format!("{path}.duck_under"),
                        format!("nothing named \"{target}\" plays sound"),
                    ));
                }
                _ => {
                    return Err(ComposeError::new(
                        &format!("{path}.duck_under"),
                        format!(
                            "\"{target}\" plays sound on {} tracks, and ducking follows one: name one of its nodes",
                            found.len()
                        ),
                    ));
                }
            };
            track.audio.effects.push(AudioEffect::Ducker {
                sidechain: AudioNodeRef::Track(sidechain),
                threshold: 0.05.into(),
                depth_db: (*depth).into(),
                attack_ms: 20.0,
                release_ms: 300.0,
            });
        }
        tracks.push(track);
    }
    let name = spec.name.clone().unwrap_or_else(|| "video".to_owned());
    let settings = context.settings.clone();
    let mut sources = std::mem::take(&mut context.sources).into_vec();
    if let Some(adjustment) = &context.adjustment_source
        && !tracks
            .iter()
            .flat_map(|track| &track.clips)
            .any(|clip| &clip.source_id == adjustment)
    {
        sources.retain(|source| &source.id != adjustment);
    }
    sources.extend(raw_sources);
    let mut compositions = std::mem::take(&mut context.compositions).into_vec();
    compositions.extend(raw_compositions);
    let project = Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: project_id(&name),
        name,
        settings,
        sources,
        effect_resources: Vec::new(),
        compositions,
        timeline: Timeline { tracks },
        audio: alpha2_model::MasterAudio::default(),
    };
    project
        .validate()
        .map_err(|error| model_refusal(&error, &context.made_by))?;
    let mut assets = std::mem::take(&mut context.assets);
    assets.extend(raw_assets);
    let loudness = spec.loudness.map(|loudness| match loudness {
        Loudness::Lufs(target_lufs) => LoudnessTarget {
            target_lufs,
            true_peak_ceiling_dbtp: -1.0,
        },
        Loudness::Target(target) => target,
    });
    Ok(Compiled {
        project,
        assets,
        loudness,
        warnings: context.warnings,
    })
}
