use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use alpha2_model::{
    AudioEffect, AudioNodeRef, Composition, ErrorSubject, MediaSource, ModelError, NodeOp, Project,
    ProjectId, Timeline, Track, TrackId, TrackKind,
};

use crate::lower::Prim;
use crate::spec::{Loudness, VideoSpec};
use crate::{Compiled, ComposeError, Facts, LoudnessTarget};

use super::{Context, Lane, Lanes, Slot, seconds, track_extent};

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
    let slug = slug[..slug.floor_char_boundary(alpha2_model::MAX_ID_BYTES)].trim_end_matches('-');
    ProjectId::new(if slug.is_empty() { "video" } else { slug }).expect("not empty")
}

#[allow(clippy::too_many_lines)]
pub(crate) fn compile(
    spec: &VideoSpec,
    facts: &Facts,
    fonts: &[crate::TextFont],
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
        None => context.end_in_parent(&body)?.resolve(),
    };
    if total <= 0 {
        return Err(ComposeError::new(
            "spec.body",
            "the video lasts no time: give the body a length, or the spec a duration",
        ));
    }
    let body_owner = BTreeSet::from(["body".to_owned()]);
    let root = Slot::whole(total, context.canvas_rect(), body_owner);
    let mut lanes = Lanes::default();
    if let Some(mut placed) = context.place(&body, &root, "the video")? {
        if body.head().duration.is_none() {
            placed.len = total - placed.start;
            placed.own = placed.len;
        }
        context.emit(&body, &placed, &mut lanes)?;
    }
    let unnamed = Slot {
        owners: BTreeSet::new(),
        ..root
    };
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
            let end = raw
                .tracks
                .iter()
                .filter_map(track_extent)
                .map(|(_, end)| end)
                .max();
            if let Some(end) = end.filter(|end| *end > total) {
                context.warn(
                    &crate::diagnose::LINT_LASTS_PAST_END,
                    &head.path,
                    format!(
                        "it lasts to {} s, past the video's end at {} s, so the video is longer \
                         than its length",
                        seconds(end),
                        seconds(total)
                    ),
                );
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
        let Some(slot) = context.place(prim, &unnamed, "the video")? else {
            continue;
        };
        let mut placed = Lanes::default();
        context.emit(prim, &slot, &mut placed)?;
        lanes.stack(placed);
    }
    let length_path = if spec.duration.is_some() {
        "spec.duration"
    } else {
        "spec.body"
    };
    context.fill_to(&mut lanes, total, length_path);
    assemble(
        spec,
        context,
        lanes,
        raw_sources,
        raw_compositions,
        raw_assets,
    )
}

fn drop_unused(
    sources: &mut Vec<MediaSource>,
    compositions: &mut Vec<Composition>,
    tracks: &[Track],
) {
    let drawn_by = sources
        .iter()
        .filter_map(|source| Some((source.id.clone(), source.composition.clone()?)))
        .collect::<HashMap<_, _>>();
    let held = compositions
        .iter()
        .map(|composition| (&composition.id, composition))
        .collect::<HashMap<_, _>>();
    let mut used_sources = HashSet::new();
    let mut used_compositions = HashSet::new();
    let mut open = Vec::new();
    for clip in tracks.iter().flat_map(|track| &track.clips) {
        open.extend(clip.composition.as_ref().map(|used| used.id.clone()));
        open.extend(drawn_by.get(&clip.source_id).cloned());
        used_sources.insert(clip.source_id.clone());
    }
    while let Some(id) = open.pop() {
        for node in held
            .get(&id)
            .iter()
            .flat_map(|composition| &composition.nodes)
        {
            match &node.op {
                NodeOp::Group { composition, .. } if !used_compositions.contains(composition) => {
                    open.push(composition.clone());
                }
                NodeOp::Media { source_id, .. } if used_sources.insert(source_id.clone()) => {
                    open.extend(drawn_by.get(source_id).cloned());
                }
                _ => {}
            }
        }
        used_compositions.insert(id);
    }
    sources.retain(|source| used_sources.contains(&source.id));
    compositions.retain(|composition| used_compositions.contains(&composition.id));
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
                 grid cell and overlay takes its own, and so does each layer of a crossfade with \
                 an adjustment or a blend mode in it",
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
            let audible = |other: &Lane| other.clips.iter().any(|clip| context.sounds(clip));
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
    let mut compositions = std::mem::take(&mut context.compositions).into_vec();
    drop_unused(&mut sources, &mut compositions, &tracks);
    sources.extend(raw_sources);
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
    let kept = project.sources.iter().map(|source| source.id.as_str());
    let kept = kept.collect::<HashSet<_>>();
    assets.retain(|id, _| kept.contains(id.as_str()));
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
