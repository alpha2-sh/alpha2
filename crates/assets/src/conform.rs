//! Pre-render check that each source a project reads has usable media, reported as a list of
//! actionable issues instead of a mid-render failure.

use std::collections::HashMap;

use alpha2_media::{ColorMetadata, SourceId};
use alpha2_model::{
    Clip, ClipId, DataSetId, HdrSources, MediaFingerprint, MediaKind, MediaSource, Project,
};
use serde::Serialize;

use crate::catalog::{
    AssetCatalog, AssetEntry, AudioStreamFacts, MediaPurpose, OriginalState, ProxyProblem,
    Selection, proxy_problem, select,
};
use crate::evidence::{FingerprintField, FingerprintMatch, compare};

/// Whether a project's sources can be read for a purpose.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ConformReport {
    /// What the media is read for.
    pub purpose: MediaPurpose,
    /// Whether no issue blocks the purpose.
    pub ready: bool,
    /// Each host-supplied source a render reads, in project order.
    pub sources: Vec<SourceConform>,
    /// Data sets made from other media than their source's original now is, in data order. This
    /// never blocks, since the data still reads, but it may no longer describe the media.
    pub stale_data: Vec<StaleData>,
}

/// A data set whose `made_from` differs from its source's current original.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct StaleData {
    /// The data set.
    pub data: DataSetId,
    /// The source it is anchored to.
    pub source: SourceId,
    /// The parts of the fingerprint that differ.
    pub fields: Vec<FingerprintField>,
}

impl ConformReport {
    /// Every blocking issue, with its source.
    pub fn blocking(&self) -> impl Iterator<Item = (&SourceId, &ConformIssue)> {
        self.sources.iter().flat_map(|source| {
            source
                .issues
                .iter()
                .filter(|entry| entry.blocking)
                .map(move |entry| (&source.source_id, &entry.issue))
        })
    }
}

/// One source's media for the purpose.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[non_exhaustive]
pub struct SourceConform {
    /// The source.
    pub source_id: SourceId,
    /// The media read.
    pub selection: Selection,
    /// A proxy that could stand in for the source, whether or not the purpose reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usable_proxy: Option<String>,
    /// What is wrong or worth knowing, in a fixed order.
    pub issues: Vec<ConformEntry>,
}

/// An issue and whether it blocks the purpose.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ConformEntry {
    /// The issue.
    #[serde(flatten)]
    pub issue: ConformIssue,
    /// Whether the purpose cannot go ahead with it.
    pub blocking: bool,
}

/// Something about a source's media.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ConformIssue {
    /// The host has no media for the source.
    Missing,
    /// The original was linked, but cannot be reached now.
    Offline {
        /// The path looked up, when the host had one.
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// The host cannot decode the original.
    Unsupported {
        /// Why, in words.
        reason: String,
    },
    /// The original the host found differs from what the project recorded.
    FingerprintMismatch {
        /// What differs.
        fields: Vec<FingerprintField>,
    },
    /// The recorded fingerprint shares no comparable field with the found media.
    FingerprintUnverified,
    /// A proxy cannot stand in for the source.
    Proxy {
        /// The proxy.
        proxy: String,
        /// Why.
        problem: ProxyProblem,
    },
    /// The purpose reads a proxy, not the original.
    UsingProxy {
        /// The proxy.
        proxy: String,
    },
    /// The source is HDR and the project's color pipeline refuses HDR.
    HdrRejected,
    /// Neither the project nor the video declares its color, so it is read as
    /// [`ColorMetadata::UNDECLARED`] (BT.709 limited-range SDR).
    UndeclaredColor,
    /// The original carries alpha the host does not decode, so its pictures are drawn opaque.
    AlphaDropped {
        /// Why, in words.
        reason: String,
    },
    /// A clip plays an audio stream or channel the media read does not have
    /// (`audio.stream`, `audio.channel_map`).
    AudioSelection {
        /// The clip.
        clip: ClipId,
        /// What is missing, in words.
        reason: String,
    },
    /// The original lacks what its source's `kind` stands for: a picture for `video` and `image`,
    /// sound a host decodes for `audio`.
    MissingStream {
        /// What the original lacks.
        stream: MissingStreamKind,
        /// The codec of the first track of that kind, when the original has one no host decodes.
        #[serde(skip_serializing_if = "Option::is_none")]
        codec: Option<String>,
    },
    /// The original ends before the media it declares. What it holds reads; a clip that goes past
    /// its duration does not.
    CutShort,
}

/// What an original lacks ([`ConformIssue::MissingStream`]).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingStreamKind {
    /// Pictures.
    Video,
    /// Sound.
    Audio,
}

/// Checks every host-supplied source a render of `project` reads against `catalog`.
///
/// A source without media blocks every purpose, and so does an original that is read and has no
/// stream of its source's kind. An original export also blocks on an offline,
/// undecodable or mismatched original, even when a proxy exists; a preview only warns about a
/// mismatch. An HDR source in a project that rejects HDR always blocks. Undeclared color, dropped
/// alpha and an original cut short are reported without blocking.
#[must_use]
pub fn conform(project: &Project, catalog: &AssetCatalog, purpose: MediaPurpose) -> ConformReport {
    conform_sources(project, project.used_sources(), &[], catalog, purpose)
}

/// [`conform`] over `sources` instead of those a render reads, such as an extraction's source,
/// whose audio streams `read_streams` are read by their number besides those its clips name.
#[must_use]
pub fn conform_sources(
    project: &Project,
    sources: Vec<&MediaSource>,
    read_streams: &[u32],
    catalog: &AssetCatalog,
    purpose: MediaPurpose,
) -> ConformReport {
    // Index once to avoid quadratic lookups; the first entry per ID wins, as in
    // `AssetCatalog::entry`.
    let mut entries = HashMap::with_capacity(catalog.assets.len());
    for entry in &catalog.assets {
        entries.entry(&entry.source_id).or_insert(entry);
    }
    let mut audio_clips = HashMap::<&SourceId, Vec<&Clip>>::new();
    for clip in project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter(|clip| clip.audio.stream.is_some() || clip.audio.channel_map.is_some())
    {
        audio_clips.entry(&clip.source_id).or_default().push(clip);
    }
    let sources = sources
        .into_iter()
        .filter(|source| source.is_host_supplied())
        .map(|source| {
            let entry = entries.get(&source.id).copied();
            let clips = audio_clips.get(&source.id).map_or(&[][..], Vec::as_slice);
            conform_source(project, source, entry, clips, read_streams, purpose)
        })
        .collect::<Vec<_>>();
    let stale_data = project
        .data
        .iter()
        .filter_map(|set| {
            let source = set.anchor.source()?;
            let made_from = set.made_from.as_ref()?;
            let OriginalState::Online { fingerprint } = &entries.get(source)?.original else {
                return None;
            };
            match compare(made_from, fingerprint) {
                FingerprintMatch::Mismatch { fields } => Some(StaleData {
                    data: set.id.clone(),
                    source: source.clone(),
                    fields,
                }),
                _ => None,
            }
        })
        .collect();
    ConformReport {
        purpose,
        ready: sources
            .iter()
            .all(|source| source.issues.iter().all(|entry| !entry.blocking)),
        sources,
        stale_data,
    }
}

fn conform_source(
    project: &Project,
    source: &MediaSource,
    entry: Option<&AssetEntry>,
    audio_clips: &[&Clip],
    read_streams: &[u32],
    purpose: MediaPurpose,
) -> SourceConform {
    let pipeline = &project.settings.color;
    let mut issues = Vec::new();
    let Some(entry) = entry else {
        issues.push(ConformEntry {
            issue: ConformIssue::Missing,
            blocking: true,
        });
        return SourceConform {
            source_id: source.id.clone(),
            selection: Selection::Unavailable,
            usable_proxy: None,
            issues,
        };
    };
    let found = match &entry.original {
        OriginalState::Online { fingerprint } => Some(fingerprint),
        OriginalState::Offline { .. } | OriginalState::Unsupported { .. } => None,
    };
    let matched = source
        .fingerprint
        .as_ref()
        .zip(found)
        .map(|(recorded, found)| compare(recorded, found));
    // Proxies are checked against the found media unless it mismatches the recording.
    let reference = match matched {
        Some(FingerprintMatch::Mismatch { .. }) => source.fingerprint.as_ref(),
        _ => found.or(source.fingerprint.as_ref()),
    };
    let named_streams = audio_clips
        .iter()
        .filter_map(|clip| clip.audio.stream)
        .chain(read_streams.iter().copied())
        .collect::<Vec<_>>();
    let selection = select(entry, purpose, reference, pipeline, &named_streams);
    issues.extend(original_issues(
        &entry.original,
        matched,
        &selection,
        purpose,
    ));
    let mut usable_proxy = None;
    let mut outdated_proxy = None;
    for proxy in &entry.proxies {
        match proxy_problem(entry, proxy, reference, pipeline, &named_streams) {
            Some(problem) => {
                if problem == ProxyProblem::Outdated {
                    outdated_proxy.get_or_insert_with(|| proxy.id.clone());
                }
                issues.push(ConformEntry {
                    issue: ConformIssue::Proxy {
                        proxy: proxy.id.clone(),
                        problem,
                    },
                    blocking: false,
                });
            }
            None => {
                usable_proxy.get_or_insert_with(|| proxy.id.clone());
            }
        }
    }
    if !matches!(entry.original, OriginalState::Online { .. }) {
        usable_proxy = usable_proxy.or(outdated_proxy);
    }
    if let Selection::Proxy { id } = &selection {
        issues.push(ConformEntry {
            issue: ConformIssue::UsingProxy { proxy: id.clone() },
            blocking: false,
        });
    }
    if pipeline.hdr == HdrSources::Reject && is_hdr(source, [found, reference]) {
        issues.push(ConformEntry {
            issue: ConformIssue::HdrRejected,
            blocking: true,
        });
    }
    if undeclared_color(source, found) {
        issues.push(ConformEntry {
            issue: ConformIssue::UndeclaredColor,
            blocking: false,
        });
    }
    issues.extend(alpha_dropped(entry, &selection));
    if selection == Selection::Original {
        issues.extend(missing_stream(source, entry, found));
        issues.extend(cut_short(entry));
    }
    issues.extend(audio_selection(
        audio_clips,
        &ReadAudio::of(entry, &selection),
    ));
    SourceConform {
        source_id: source.id.clone(),
        selection,
        usable_proxy,
        issues,
    }
}

fn original_issues(
    original: &OriginalState,
    matched: Option<FingerprintMatch>,
    selection: &Selection,
    purpose: MediaPurpose,
) -> Vec<ConformEntry> {
    let mut issues = Vec::new();
    let unavailable = *selection == Selection::Unavailable;
    match original {
        OriginalState::Online { .. } => {}
        OriginalState::Offline { path } => issues.push(ConformEntry {
            issue: ConformIssue::Offline { path: path.clone() },
            blocking: unavailable,
        }),
        OriginalState::Unsupported { reason } => issues.push(ConformEntry {
            issue: ConformIssue::Unsupported {
                reason: reason.clone(),
            },
            blocking: unavailable,
        }),
    }
    if let Some(matched) = matched {
        match matched {
            FingerprintMatch::Mismatch { fields } => issues.push(ConformEntry {
                issue: ConformIssue::FingerprintMismatch { fields },
                blocking: purpose.is_export() && *selection == Selection::Original,
            }),
            FingerprintMatch::Unverified => issues.push(ConformEntry {
                issue: ConformIssue::FingerprintUnverified,
                blocking: false,
            }),
            _ => {}
        }
    }
    issues
}

enum ReadAudio<'a> {
    Listed(&'a [AudioStreamFacts]),
    OriginalsDefault,
    Unlisted,
}

impl<'a> ReadAudio<'a> {
    fn of(entry: &'a AssetEntry, selection: &Selection) -> Self {
        let original = entry.audio_streams.as_deref().map(Self::Listed);
        let Selection::Proxy { id } = selection else {
            return original.unwrap_or(Self::Unlisted);
        };
        entry
            .proxies
            .iter()
            .find(|proxy| proxy.id == *id)
            .and_then(|proxy| proxy.audio_streams.as_deref())
            .map(Self::Listed)
            .or(original)
            .unwrap_or(Self::OriginalsDefault)
    }

    fn stream(&self, named: Option<u32>) -> Result<Option<&AudioStreamFacts>, String> {
        match (self, named) {
            (Self::Listed(streams), Some(index)) => streams
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .map(Some)
                .ok_or_else(|| {
                    format!(
                        "audio stream {index} does not exist; the media has {} audio streams",
                        streams.len()
                    )
                }),
            (Self::Listed(streams), None) => streams
                .iter()
                .find(|stream| stream.default)
                .or_else(|| streams.first())
                .map(Some)
                .ok_or_else(|| "the media has no audio stream".to_owned()),
            (Self::OriginalsDefault, Some(index)) => Err(format!(
                "audio stream {index} may not be the one the proxy has, which is the original's \
                 default"
            )),
            (Self::OriginalsDefault, None) | (Self::Unlisted, _) => Ok(None),
        }
    }
}

fn audio_selection(clips: &[&Clip], audio: &ReadAudio<'_>) -> Vec<ConformEntry> {
    let mut issues = Vec::new();
    for clip in clips {
        let stream = audio.stream(clip.audio.stream);
        let missing = stream.and_then(|stream| {
            let Some(stream) = stream else {
                return Ok(());
            };
            let map = clip.audio.channel_map.as_ref();
            let named = map
                .into_iter()
                .flat_map(|map| map.left.iter().chain(&map.right))
                .map(|term| term.channel);
            match named
                .into_iter()
                .find(|&channel| channel >= stream.channels)
            {
                Some(channel) => Err(format!(
                    "channel {channel} does not exist; the audio stream has {} channels",
                    stream.channels
                )),
                None => Ok(()),
            }
        });
        if let Err(reason) = missing {
            issues.push(ConformEntry {
                issue: ConformIssue::AudioSelection {
                    clip: clip.id.clone(),
                    reason,
                },
                blocking: true,
            });
        }
    }
    issues
}

fn cut_short(entry: &AssetEntry) -> Option<ConformEntry> {
    entry.cut_short.then_some(ConformEntry {
        issue: ConformIssue::CutShort,
        blocking: false,
    })
}

fn missing_stream(
    source: &MediaSource,
    entry: &AssetEntry,
    found: Option<&MediaFingerprint>,
) -> Option<ConformEntry> {
    let streams = found?.streams.as_ref()?;
    let listed = entry.audio_streams.as_deref().unwrap_or_default();
    let (stream, codec) = match source.kind {
        MediaKind::Video | MediaKind::Image if streams.video.is_none() => {
            (MissingStreamKind::Video, None)
        }
        MediaKind::Audio
            if streams.audio.is_none() && !listed.iter().any(|stream| stream.default) =>
        {
            (
                MissingStreamKind::Audio,
                listed.first().and_then(|stream| stream.codec.clone()),
            )
        }
        _ => return None,
    };
    Some(ConformEntry {
        issue: ConformIssue::MissingStream { stream, codec },
        blocking: true,
    })
}

fn alpha_dropped(entry: &AssetEntry, selection: &Selection) -> Option<ConformEntry> {
    let reason = entry.alpha_dropped.as_ref()?;
    (*selection == Selection::Original).then(|| ConformEntry {
        issue: ConformIssue::AlphaDropped {
            reason: reason.clone(),
        },
        blocking: false,
    })
}

/// Whether the source or any evidence of the media a render reads is HDR, as
/// [`ColorMetadata::is_hdr`] decides.
fn is_hdr(source: &MediaSource, evidence: [Option<&MediaFingerprint>; 2]) -> bool {
    source.effective_color_metadata().is_hdr()
        || evidence
            .into_iter()
            .flatten()
            .filter_map(|fingerprint| fingerprint.color)
            .any(ColorMetadata::is_hdr)
}

/// Whether a video falls back to undeclared color. Stills and provider-drawn media are RGB, which
/// the fallback matrix and range do not affect, so they are never reported.
fn undeclared_color(source: &MediaSource, found: Option<&MediaFingerprint>) -> bool {
    source.kind == MediaKind::Video
        && source.provider.is_none()
        && source.color_metadata.is_none()
        && found.is_some_and(|fingerprint| fingerprint.color.is_none())
}
