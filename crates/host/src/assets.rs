//! A request's media: each source's original and proxies, which one the purpose reads, and what
//! blocks it, before anything renders.
//!
//! The engine asks only for a source's media for a purpose; an [`AssetResolver`] answers for
//! originals and a [`DerivativeProvider`] for proxies.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use alpha2_assets::{
    AssetCatalog, AssetEntry, AudioStreamFacts, ConformIssue, ConformReport, MediaPurpose,
    MissingStreamKind, OriginalState, ProxyState, ProxyVariant, Selection, conform_sources,
};
use alpha2_extensions::{
    ExtensionError, FrameShare, NoResources, OpenSource, ProbeReport, ReaderEnd, Registry,
    SourceOpener,
};
use alpha2_media::{SourceId, StreamKind};
use alpha2_model::{
    AudioStreamShape, MediaFingerprint, MediaKind, Project, ProviderSource, StreamTopology,
    VideoStreamShape,
};
use alpha2_time::MediaTime;
use sha2::{Digest, Sha256};

use alpha2_host_media::remote::SourceLocation;
use alpha2_host_pipeline::providers::SourceReadError;
use alpha2_host_protocol::requests::MediaLocation;
pub use alpha2_host_protocol::requests::ProxyRequest;

use crate::protocol::HostError;
use crate::remote_media::{Located, RemoteInputs, with_source};

/// A stream only a hardware session decodes (AV1 without libdav1d) is reported `unsupported` by
/// conform on a software-decode host, rather than failing the export at its first frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HardwareVideoDecode {
    #[default]
    None,
    /// By `FFmpeg` decoder name.
    // Vulkan and VideoToolbox list their codecs; Windows hosts build it in tests alone.
    #[cfg_attr(
        not(all(any(target_os = "linux", target_os = "macos"), feature = "hwdecode")),
        allow(dead_code)
    )]
    Codecs(Vec<&'static str>),
    /// D3D12 says whether it decodes a stream only when a session opens, so streams are assumed
    /// decodable until then.
    PerStream,
}

impl HardwareVideoDecode {
    fn may_decode(&self, codec: &str) -> bool {
        match self {
            Self::None => false,
            Self::Codecs(codecs) => codecs.contains(&codec),
            Self::PerStream => true,
        }
    }

    pub fn may_give_surfaces(&self, video: &alpha2_media::StreamInfo) -> bool {
        use alpha2_media::{BitDepth, PixelLayout, SourceAlpha};
        let subsampled = |(width, height): (u32, u32)| {
            video.frame_bytes.is_none_or(|bytes| {
                [BitDepth::Eight, BitDepth::Ten].iter().any(|&bit_depth| {
                    let layout = PixelLayout {
                        bit_depth,
                        ..PixelLayout::YUV420P
                    };
                    layout.frame_bytes(width, height) == bytes
                })
            })
        };
        self.may_decode(&video.codec)
            && video.uncropped_dimensions().is_some_and(subsampled)
            && !matches!(
                video.alpha.carried(),
                Some(SourceAlpha::HevcAuxiliaryLayer | SourceAlpha::Planar)
            )
    }
}

pub trait AssetResolver {
    /// `None` when the host has no media for it.
    ///
    /// # Errors
    /// A remote original whose probe failed the request.
    fn original(&self, source: &SourceId) -> Option<Result<Located, HostError>>;

    fn prepare(&self, _sources: &[&SourceId]) {}

    /// Whether a remote original whose project records a hash is read whole and hashed.
    fn hashes_remote(&self) -> bool {
        false
    }

    /// Frame files in project order (`None` for a gap).
    fn sequence_frames(&self, _source: &SourceId) -> Option<&[Option<PathBuf>]> {
        None
    }
}

pub trait DerivativeProvider {
    /// In order of preference.
    fn proxies(&self, source: &SourceId) -> &[ProxyRequest];
}

pub struct RequestMedia<'a> {
    pub originals: &'a HashMap<String, MediaLocation>,
    pub proxies: &'a HashMap<String, Vec<ProxyRequest>>,
    pub frames: &'a HashMap<String, Vec<Option<PathBuf>>>,
    /// The request's remote sources, when it names a URL.
    pub remote: Option<&'a RemoteInputs>,
}

impl AssetResolver for RequestMedia<'_> {
    fn original(&self, source: &SourceId) -> Option<Result<Located, HostError>> {
        Some(match self.originals.get(source.as_str())? {
            MediaLocation::Path(path) => Ok(Located::Found(SourceLocation::File(path.clone()))),
            MediaLocation::Url(url) => match self.remote {
                Some(remote) => remote.locate(source.as_str(), url),
                None => Err(HostError::new(
                    "INTERNAL",
                    "a remote source was read without its request's session",
                )),
            },
        })
    }

    fn prepare(&self, sources: &[&SourceId]) {
        let url = |source: &&SourceId| self.originals.get(source.as_str())?.url();
        if let (Some(remote), Some(_)) = (self.remote, sources.first().and_then(url)) {
            remote.open_ahead(sources.iter().filter_map(url));
        }
    }

    fn hashes_remote(&self) -> bool {
        self.remote.is_some_and(RemoteInputs::verifies)
    }

    fn sequence_frames(&self, source: &SourceId) -> Option<&[Option<PathBuf>]> {
        self.frames.get(source.as_str()).map(Vec::as_slice)
    }
}

impl DerivativeProvider for RequestMedia<'_> {
    fn proxies(&self, source: &SourceId) -> &[ProxyRequest] {
        self.proxies.get(source.as_str()).map_or(&[], Vec::as_slice)
    }
}

pub struct ResolvedMedia {
    pub catalog: AssetCatalog,
    pub report: ConformReport,
    pub paths: HashMap<String, SourceLocation>,
    /// As the probe read them, so the export sizes a decode session without opening the file.
    pub video_frames: HashMap<String, VideoFrameSize>,
    pub opaque_sources: HashMap<SourceId, alpha2_eval::OpaqueSource>,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct VideoFrameSize {
    pub pixels: u64,
    /// `StreamInfo::frame_bytes`, or the 8-bit 4:2:0 size when the format is not known.
    pub bytes: u64,
    pub surfaces: bool,
}

impl VideoFrameSize {
    pub fn of(video: &alpha2_media::StreamInfo) -> Option<Self> {
        let (width, height) = video.uncropped_dimensions()?;
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        Some(Self {
            pixels,
            bytes: video
                .frame_bytes
                .unwrap_or_else(|| pixels.saturating_mul(3).div_ceil(2)),
            surfaces: false,
        })
    }

    pub fn decoded_by(
        video: &alpha2_media::StreamInfo,
        hardware: &HardwareVideoDecode,
    ) -> Option<Self> {
        Some(Self {
            surfaces: hardware.may_give_surfaces(video),
            ..Self::of(video)?
        })
    }
}

#[derive(Copy, Clone)]
struct StoredVideo {
    frame: VideoFrameSize,
    opaque: Option<alpha2_eval::OpaqueSource>,
}

impl StoredVideo {
    fn of(video: &alpha2_media::StreamInfo, hardware: &HardwareVideoDecode) -> Option<Self> {
        Some(Self {
            frame: VideoFrameSize::decoded_by(video, hardware)?,
            opaque: opaque_source(video),
        })
    }
}

fn opaque_source(video: &alpha2_media::StreamInfo) -> Option<alpha2_eval::OpaqueSource> {
    let opaque = video.alpha == alpha2_media::StreamAlpha::Opaque
        || alpha2_native::alpha_dropped_reason(video).is_some();
    Some(alpha2_host_pipeline::export::shown_shape(
        video.dimensions.filter(|_| opaque)?,
        video.orientation,
        video.sample_aspect_ratio,
    ))
}

/// An original is hashed only when the project recorded a hash to compare, since hashing is a full
/// read of the file; a remote one only when the request also asks to verify it.
///
/// # Errors
/// A remote source that fails the request: refused, changed, unreachable, or cancelled.
pub fn resolve_media(
    project: &Project,
    resolver: &dyn AssetResolver,
    derivatives: &dyn DerivativeProvider,
    purpose: MediaPurpose,
    hardware: &HardwareVideoDecode,
) -> Result<ResolvedMedia, HostError> {
    resolve_sources(
        project,
        project.used_sources(),
        &[],
        resolver,
        derivatives,
        purpose,
        hardware,
    )
}

/// [`resolve_media`] over `sources` instead of the ones a render reads, and with the audio streams
/// `read_streams` of them read by their number.
///
/// # Errors
/// As [`resolve_media`].
pub fn resolve_sources(
    project: &Project,
    sources: Vec<&alpha2_model::MediaSource>,
    read_streams: &[u32],
    resolver: &dyn AssetResolver,
    derivatives: &dyn DerivativeProvider,
    purpose: MediaPurpose,
    hardware: &HardwareVideoDecode,
) -> Result<ResolvedMedia, HostError> {
    let mut assets = Vec::new();
    let mut proxy_paths = HashMap::new();
    let mut originals = HashMap::<SourceId, SourceLocation>::new();
    let mut frames = HashMap::<SourceLocation, StoredVideo>::new();
    let mut hashes = ContentHashes::new();
    let wanted = sources
        .iter()
        .map(|source| source.id.clone())
        .collect::<HashSet<_>>();
    let sources = sources
        .into_iter()
        .filter(|source| source.is_host_supplied())
        .collect::<Vec<_>>();
    let ids = sources.iter().map(|source| &source.id).collect::<Vec<_>>();
    for (at, source) in sources.into_iter().enumerate() {
        stop_check()?;
        resolver.prepare(&ids[at..]);
        let hash_recorded = source
            .fingerprint
            .as_ref()
            .is_some_and(|fingerprint| fingerprint.content_sha256.is_some());
        let named = |error| with_source(error, source.id.as_str());
        let original = resolver.original(&source.id).transpose().map_err(named)?;
        if let Some(Located::Found(location)) = &original {
            originals.insert(source.id.clone(), location.clone());
        }
        if let Some(provider) = &source.provider {
            let hash = hash_recorded.then_some(&mut hashes);
            if let Some(original) =
                provider_original(provider, &source.id, original, resolver, hash, hardware)
                    .map_err(named)?
            {
                assets.push(AssetEntry::new(source.id.clone(), 0, original));
            }
            continue;
        }
        let proxies = derivatives.proxies(&source.id);
        if original.is_none() && proxies.is_empty() {
            continue;
        }
        let still = source.kind == MediaKind::Image;
        let mut probed = None;
        let state = match &original {
            None => OriginalState::Offline { path: None },
            Some(Located::Offline(shown)) => OriginalState::Offline {
                path: Some(shown.clone()),
            },
            Some(Located::Unsupported(reason)) => OriginalState::Unsupported {
                reason: reason.clone(),
            },
            Some(Located::Found(location)) => {
                let hash = (hash_recorded
                    && (location.path().is_some() || resolver.hashes_remote()))
                .then_some(&mut hashes);
                match original_media(location, hash, still, hardware).map_err(named)? {
                    Ok(media) => {
                        frames.extend(media.frames.map(|found| (location.clone(), found)));
                        let fingerprint = media.fingerprint.clone();
                        probed = Some(media);
                        OriginalState::Online { fingerprint }
                    }
                    Err(state) => state,
                }
            }
        };
        let mut entry = AssetEntry::new(source.id.clone(), 0, state);
        if let Some(media) = probed {
            entry.alpha = media.alpha;
            entry.alpha_dropped = media.alpha_dropped.map(str::to_owned);
            entry.audio_streams = Some(media.audio_streams);
            entry.cut_short = media.cut_short;
        }
        add_proxies(&mut entry, proxies, hardware, &mut frames, &mut proxy_paths);
        assets.push(entry);
    }
    stop_check()?;
    let catalog = AssetCatalog::new(assets);
    let report = conform_sources(
        project,
        project
            .sources
            .iter()
            .filter(|source| wanted.contains(&source.id))
            .collect(),
        read_streams,
        &catalog,
        purpose,
    );
    let paths = selected_paths(&report, &originals, &proxy_paths);
    Ok(ResolvedMedia {
        catalog,
        report,
        video_frames: selected_videos(&paths, &frames, |id, video| {
            Some((id.to_owned(), video.frame))
        }),
        opaque_sources: selected_videos(&paths, &frames, |id, video| {
            Some((SourceId::new(id).ok()?, video.opaque?))
        }),
        paths,
    })
}

fn stop_check() -> Result<(), HostError> {
    crate::heartbeat::beat_request();
    if crate::termination::request_stopped() {
        return Err(cancelled());
    }
    Ok(())
}

fn cancelled() -> HostError {
    HostError::new(
        "CANCELLED",
        "the request was cancelled while it read its media",
    )
}

fn selected_paths(
    report: &ConformReport,
    originals: &HashMap<SourceId, SourceLocation>,
    proxy_paths: &HashMap<String, SourceLocation>,
) -> HashMap<String, SourceLocation> {
    report
        .sources
        .iter()
        .filter_map(|source| {
            let path = match &source.selection {
                Selection::Original => originals.get(&source.source_id)?.clone(),
                Selection::Proxy { id } => proxy_paths.get(id)?.clone(),
                _ => return None,
            };
            Some((source.source_id.as_str().to_owned(), path))
        })
        .collect()
}

fn selected_videos<K: Eq + std::hash::Hash, V>(
    paths: &HashMap<String, SourceLocation>,
    videos: &HashMap<SourceLocation, StoredVideo>,
    read: impl Fn(&str, &StoredVideo) -> Option<(K, V)>,
) -> HashMap<K, V> {
    paths
        .iter()
        .filter_map(|(id, path)| read(id, videos.get(path)?))
        .collect()
}

fn add_proxies(
    entry: &mut AssetEntry,
    proxies: &[ProxyRequest],
    hardware: &HardwareVideoDecode,
    frames: &mut HashMap<SourceLocation, StoredVideo>,
    proxy_paths: &mut HashMap<String, SourceLocation>,
) {
    for (index, proxy) in proxies.iter().enumerate() {
        let id = format!("{}#proxy{index}", entry.source_id);
        let (variant, found) = proxy_variant(&id, proxy, hardware);
        entry.proxies.push(variant);
        let location = SourceLocation::File(proxy.path.clone());
        frames.extend(found.map(|found| (location.clone(), found)));
        proxy_paths.insert(id, location);
    }
}

fn offline(path: &Path) -> OriginalState {
    OriginalState::Offline {
        path: Some(path.display().to_string()),
    }
}

fn serialized_name(value: impl serde::Serialize) -> String {
    let value = serde_json::to_value(value).unwrap_or_default();
    let name = value.get("kind").unwrap_or(&value);
    name.as_str().unwrap_or_default().replace('_', " ")
}

/// One line per blocking issue, for a person: the parts of a fingerprint that differ, the path an
/// offline source was looked up at (with a same-name sibling in another Unicode normalization), and
/// why a source is unsupported.
pub fn blocking_summary(report: &ConformReport) -> String {
    let issues = report
        .blocking()
        .map(|(source, issue)| match issue {
            ConformIssue::Offline { path: Some(path) } => {
                let sibling = crate::paths::normalization_sibling(Path::new(path))
                    .and_then(|other| other.file_name().map(|name| name.display().to_string()))
                    .map(|name| {
                        format!(
                            " (a file named {name} exists: the names differ in Unicode normalization)"
                        )
                    })
                    .unwrap_or_default();
                format!("{source}: offline ({path} not found){sibling}")
            }
            ConformIssue::Unsupported { reason } => format!("{source}: unsupported ({reason})"),
            ConformIssue::AudioSelection { clip, reason } => {
                format!("{source}: clip {clip} plays missing audio ({reason})")
            }
            ConformIssue::FingerprintMismatch { fields, .. } => {
                let fields = fields.iter().map(serialized_name).collect::<Vec<_>>();
                format!("{source}: fingerprint mismatch ({})", fields.join(", "))
            }
            ConformIssue::MissingStream { stream, codec } => {
                let lacks = match stream {
                    MissingStreamKind::Video => "picture",
                    MissingStreamKind::Audio => "sound",
                };
                let codec = codec
                    .as_ref()
                    .map(|codec| format!(" (its codec is {codec})"))
                    .unwrap_or_default();
                format!("{source}: the file has no {lacks} alpha2 reads{codec}")
            }
            _ => format!("{source}: {}", serialized_name(issue)),
        })
        .collect::<Vec<_>>();
    format!("the project's media is not ready: {}", issues.join("; "))
}

/// `None` when the request supplies nothing for it.
fn provider_original(
    provider: &ProviderSource,
    source: &SourceId,
    original: Option<Located>,
    resolver: &dyn AssetResolver,
    hashes: Option<&mut ContentHashes>,
    hardware: &HardwareVideoDecode,
) -> Result<Option<OriginalState>, HostError> {
    let registry = Registry::with_defaults();
    if !registry.supports(provider) {
        return Ok(Some(OriginalState::Unsupported {
            reason: "this build has no provider for the source's format".into(),
        }));
    }
    if let ProviderSource::ImageSequence {
        frames, frame_rate, ..
    } = provider
    {
        return sequence_original(&registry, frames, *frame_rate, source, resolver, hardware);
    }
    if !provider.reads_file() {
        let _watched = crate::termination::watch_provider_calls();
        let opened = opened_report(&*crate::reader_policy::opener(), provider, None);
        return described(source, opened, |report| MediaFingerprint {
            streams: Some(StreamTopology {
                video: Some(VideoStreamShape::new(report.width, report.height, None)),
                audio: None,
            }),
            ..MediaFingerprint::default()
        })
        .map(Some);
    }
    let location = match original {
        None => return Ok(None),
        Some(Located::Offline(shown)) => {
            return Ok(Some(OriginalState::Offline { path: Some(shown) }));
        }
        Some(Located::Unsupported(reason)) => {
            return Ok(Some(OriginalState::Unsupported { reason }));
        }
        Some(Located::Found(location)) => location,
    };
    if let Some(path) = location.path()
        && !path.is_file()
    {
        return Ok(Some(offline(path)));
    }
    let _watched = crate::termination::watch_provider_calls();
    let bytes = match alpha2_host_pipeline::providers::read_source(&location, provider) {
        Ok(bytes) => bytes,
        Err(SourceReadError::Extension(ExtensionError::Cancelled)) => return Err(cancelled()),
        Err(SourceReadError::Remote(error)) => {
            let url = location
                .remote()
                .map_or_else(String::new, |object| object.shown_url().to_owned());
            return Err(crate::media_policy::media_error(
                source.as_str(),
                &url,
                &error,
            ));
        }
        Err(error) => {
            return Ok(Some(OriginalState::Unsupported {
                reason: error.to_string(),
            }));
        }
    };
    let opener = crate::reader_policy::opener();
    // A Lottie source shows the animation it names, or its package's first, and a PDF source the
    // page it names, so describe that one.
    let found = match provider {
        ProviderSource::Lottie { .. } | ProviderSource::Pdf { .. } => {
            opened_report(&*opener, provider, Some(bytes.clone()))
        }
        _ => match opener.probe(&bytes) {
            Some(found) => found,
            None => {
                return Ok(Some(OriginalState::Unsupported {
                    reason: "no provider reads the file".into(),
                }));
            }
        },
    };
    described(source, found, |report| MediaFingerprint {
        content_sha256: hashes.map(|hashes| {
            hashes
                .entry(location.clone())
                .or_insert_with(|| hex(&Sha256::digest(&bytes)))
                .clone()
        }),
        byte_length: Some(bytes.len() as u64),
        modified_ms: modified_ms(&location),
        streams: Some(StreamTopology {
            video: Some(VideoStreamShape::new(report.width, report.height, None)),
            audio: None,
        }),
        duration_ticks: report.timing.duration(),
        ..MediaFingerprint::default()
    })
    .map(Some)
}

fn opened_report(
    opener: &dyn SourceOpener,
    provider: &ProviderSource,
    bytes: Option<std::sync::Arc<[u8]>>,
) -> Result<ProbeReport, ExtensionError> {
    opener
        .open(OpenSource {
            source: provider,
            bytes,
            resolver: std::sync::Arc::new(NoResources),
            share: &FrameShare::default(),
            fit: None,
        })
        .map(|source| source.report().clone())
}

fn described(
    source: &SourceId,
    found: Result<ProbeReport, ExtensionError>,
    fingerprint: impl FnOnce(&ProbeReport) -> MediaFingerprint,
) -> Result<OriginalState, HostError> {
    match found {
        Ok(report) => Ok(OriginalState::Online {
            fingerprint: fingerprint(&report),
        }),
        Err(ExtensionError::Reader {
            end: end @ ReaderEnd::NotStarted,
            message,
        }) => Err(HostError::new(
            "INTERNAL",
            format!("extension source {}: {message}", source.as_str()),
        )
        .with_details(serde_json::Value::Object(
            alpha2_host_pipeline::providers::reader_details(end),
        ))),
        Err(ExtensionError::Cancelled) => Err(cancelled()),
        Err(error) => Ok(OriginalState::Unsupported {
            reason: error.to_string(),
        }),
    }
}

/// A file's modification time, or a remote object's `Last-Modified`, in Unix milliseconds.
fn modified_ms(location: &SourceLocation) -> Option<i64> {
    match location {
        SourceLocation::File(path) => std::fs::metadata(path)
            .ok()?
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_millis()).ok()),
        SourceLocation::Remote(object) => object.last_modified_ms(),
    }
}

/// Shape from the first frame; `None` when the request supplies no files.
fn sequence_original(
    registry: &Registry,
    locators: &[Option<String>],
    frame_rate: alpha2_time::FrameRate,
    source: &SourceId,
    resolver: &dyn AssetResolver,
    hardware: &HardwareVideoDecode,
) -> Result<Option<OriginalState>, HostError> {
    let Some(paths) = resolver.sequence_frames(source) else {
        return Ok(None);
    };
    if let Err(reason) = alpha2_host_pipeline::providers::frame_files(locators, paths) {
        return Ok(Some(OriginalState::Unsupported { reason }));
    }
    let frames = locators.len();
    if let Some(missing) = paths.iter().flatten().find(|path| !path.is_file()) {
        return Ok(Some(offline(missing)));
    }
    let Some(first) = paths.iter().flatten().next() else {
        return Ok(None);
    };
    let timing = alpha2_extensions::Timing::Rate {
        rate: frame_rate,
        frames,
    };
    let _watched = crate::termination::watch_provider_calls();
    let read = alpha2_host_pipeline::providers::read_resource(
        &SourceLocation::File(first.clone()),
        alpha2_extensions::MAX_RESOURCE_BYTES,
    );
    // OpenEXR frames are the provider's to read; PNG frames the image decoder's.
    let streams = match read {
        Ok(bytes) => match registry.probe(&bytes) {
            Some(Ok((_, report))) => Ok(Some(StreamTopology {
                video: Some(VideoStreamShape::new(report.width, report.height, None)),
                audio: None,
            })),
            Some(Err(error)) => Err(error.to_string()),
            None => fingerprint(first, false, true, hardware).map(|shape| shape.streams),
        },
        Err(SourceReadError::Extension(ExtensionError::Cancelled)) => return Err(cancelled()),
        Err(error) => Err(error.to_string()),
    };
    Ok(Some(match streams {
        Ok(streams) => OriginalState::Online {
            fingerprint: MediaFingerprint {
                streams,
                duration_ticks: timing.duration(),
                ..MediaFingerprint::default()
            },
        },
        Err(reason) => OriginalState::Unsupported { reason },
    }))
}

fn original_media(
    location: &SourceLocation,
    hashes: Option<&mut ContentHashes>,
    still: bool,
    hardware: &HardwareVideoDecode,
) -> Result<Result<ProbedMedia, OriginalState>, HostError> {
    if let Some(path) = location.path()
        && !path.is_file()
    {
        return Ok(Err(offline(path)));
    }
    match probe_media(location, hashes, still, hardware) {
        Ok(media) => Ok(Ok(media)),
        Err(ProbeFailure::Unsupported(reason)) => Ok(Err(OriginalState::Unsupported { reason })),
        Err(ProbeFailure::Request(error)) => Err(error),
    }
}

/// Why a probe found no media: the source is not usable, or the request failed (a remote source
/// that changed or could not be read, a cancel).
pub enum ProbeFailure {
    Unsupported(String),
    Request(HostError),
}

impl ProbeFailure {
    fn of(error: alpha2_media::DecodeError) -> Self {
        match error {
            alpha2_media::DecodeError::Cancelled => Self::Request(cancelled()),
            alpha2_media::DecodeError::Source(failure) => {
                Self::Request(crate::media_policy::source_error(&failure))
            }
            error => Self::Unsupported(error.to_string()),
        }
    }
}

fn audio_streams(probe: &alpha2_native::ProbeResult) -> Vec<AudioStreamFacts> {
    let default = probe.selected_audio_ordinal();
    probe
        .audio_streams()
        .zip(0_u32..)
        .map(|(stream, ordinal)| {
            let mut facts =
                AudioStreamFacts::new(stream.channels.unwrap_or(0), Some(ordinal) == default);
            facts.codec = Some(stream.codec.clone());
            facts.language.clone_from(&stream.language);
            facts.title.clone_from(&stream.title);
            facts
        })
        .collect()
}

fn proxy_variant(
    id: &str,
    proxy: &ProxyRequest,
    hardware: &HardwareVideoDecode,
) -> (ProxyVariant, Option<StoredVideo>) {
    let found = proxy
        .path
        .is_file()
        .then(|| {
            probe_media(&SourceLocation::from(&proxy.path), None, false, hardware).map_err(
                |failure| match failure {
                    ProbeFailure::Unsupported(reason) => reason,
                    ProbeFailure::Request(error) => error.message,
                },
            )
        })
        .ok_or_else(|| "the proxy file is missing".to_owned())
        .and_then(|result| result);
    let (state, media) = match found {
        Ok(media) => (ProxyState::Ready, Some(media)),
        Err(reason) => (ProxyState::Failed { reason }, None),
    };
    let alpha = media.as_ref().is_some_and(|media| media.alpha);
    let (shape, frames, audio_streams) = media.map_or((None, None, None), |media| {
        (
            Some(media.fingerprint),
            media.frames,
            Some(media.audio_streams),
        )
    });
    let streams = shape.as_ref().and_then(|shape| shape.streams.as_ref());
    let video = streams.and_then(|streams| streams.video.as_ref());
    let variant = ProxyVariant {
        id: id.to_owned(),
        source_revision: 0,
        made_from: proxy.made_from.clone().unwrap_or_default(),
        width: video.map_or(0, |video| video.width),
        height: video.map_or(0, |video| video.height),
        frame_rate: video.and_then(|video| video.frame_rate),
        duration_ticks: shape
            .as_ref()
            .and_then(|shape| shape.duration_ticks)
            .map(MediaTime::ticks),
        audio_sample_rate: streams
            .and_then(|streams| streams.audio.as_ref())
            .map(|audio| audio.sample_rate),
        alpha,
        audio_streams,
        color_pipeline: proxy.color_pipeline.clone(),
        state,
    };
    (variant, frames)
}

/// Evidence of the media at `path`: length, modification time, what the demuxer finds, and with
/// `hash` a SHA-256 of every byte.
///
/// Sizes are displayed sizes, as a browser demuxer reports them: stretched by the pixel aspect
/// ratio and turned by the orientation (Exif included). A `still` records no rate or duration,
/// since an image demuxer reports only its own defaults.
///
/// # Errors
/// Returns why the file cannot be read or demuxed, or why its video cannot be decoded here.
pub fn fingerprint(
    path: &Path,
    hash: bool,
    still: bool,
    hardware: &HardwareVideoDecode,
) -> Result<MediaFingerprint, String> {
    let mut hashes = ContentHashes::new();
    let hashes = hash.then_some(&mut hashes);
    probe_media(&SourceLocation::from(path), hashes, still, hardware)
        .map(|media| media.fingerprint)
        .map_err(|failure| match failure {
            ProbeFailure::Unsupported(reason) => reason,
            ProbeFailure::Request(error) => error.message,
        })
}

struct ProbedMedia {
    fingerprint: MediaFingerprint,
    frames: Option<StoredVideo>,
    alpha: bool,
    alpha_dropped: Option<&'static str>,
    audio_streams: Vec<AudioStreamFacts>,
    cut_short: bool,
}

type ContentHashes = HashMap<SourceLocation, String>;

fn probe_media(
    location: &SourceLocation,
    hashes: Option<&mut ContentHashes>,
    still: bool,
    hardware: &HardwareVideoDecode,
) -> Result<ProbedMedia, ProbeFailure> {
    crate::heartbeat::request_step(crate::heartbeat::RequestSide::Input, "conform");
    let cancel = crate::termination::export_cancel();
    let measure = || alpha2_native::file_facts(location, still, &cancel).map_err(ProbeFailure::of);
    let kept = location
        .path()
        .and_then(|path| crate::evidence::store().read(path, still, SystemTime::now()));
    let known = hashes
        .as_ref()
        .and_then(|hashes| hashes.get(location).cloned());
    let hash = hashes.is_some() && known.is_none();
    let (facts, digest) = if let Some(mut read) = kept {
        let facts = read.facts(measure)?;
        let digest = hash.then(|| read.sha256(|file| sha256(file))).transpose();
        read.keep();
        (facts, digest?)
    } else {
        let facts = std::sync::Arc::new(measure()?);
        let digest = hash.then(|| content_hash(location)).transpose()?;
        (facts, digest)
    };
    if let (Some(hashes), Some(digest)) = (hashes, &digest) {
        hashes.insert(location.clone(), digest.clone());
    }
    let content_sha256 = known.or(digest);
    let probe = &facts.probe;
    let stored_frames = probe
        .selected_video_stream()
        .and_then(|video| StoredVideo::of(video, hardware));
    let video = probe
        .selected_video_stream()
        .filter(|video| video.kind == StreamKind::Video);
    if let Some(video) = video
        && let Some(reason) = alpha2_native::software_decode_unsupported(video)
        && !hardware.may_decode(&video.codec)
    {
        return Err(ProbeFailure::Unsupported(reason));
    }
    let audio = probe
        .selected_audio_stream()
        .filter(|audio| audio.kind == StreamKind::Audio);
    let video_shape = video.and_then(|video| {
        let (width, height) = video.dimensions?;
        let (width, height) = video.sample_aspect_ratio.square_pixel_size(width, height);
        let (width, height) = video.orientation.displayed_size(width, height);
        Some(VideoStreamShape::new(width, height, facts.frame_rate))
    });
    let audio_shape =
        audio.and_then(|audio| Some(AudioStreamShape::new(audio.channels?, audio.sample_rate?)));
    let measured = video.is_some() == video_shape.is_some()
        && (video_shape.is_some() || audio.is_some() == audio_shape.is_some());
    let fingerprint = MediaFingerprint {
        content_sha256,
        byte_length: Some(facts.byte_length),
        modified_ms: modified_ms(location),
        streams: measured.then_some(StreamTopology {
            video: video_shape,
            audio: audio_shape,
        }),
        duration_ticks: facts.end,
        start_ticks: facts.start,
        color: video.and_then(|video| video.color),
    };
    let alpha_dropped = video.and_then(alpha2_native::alpha_dropped_reason);
    Ok(ProbedMedia {
        fingerprint,
        frames: stored_frames,
        alpha: alpha_dropped.is_none()
            && video.is_some_and(|video| video.alpha.carried().is_some()),
        alpha_dropped,
        audio_streams: audio_streams(probe),
        cut_short: facts.cut_short,
    })
}

/// Milliseconds each 1 MiB of hashing takes on top of its work, for a step whose length is known.
#[cfg(test)]
pub static INJECT_HASH_CHUNK_DELAY_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn unread(error: &std::io::Error) -> ProbeFailure {
    match alpha2_host_media::remote::decode_error(error) {
        Some(error) => ProbeFailure::of(error),
        None => ProbeFailure::Unsupported(error.to_string()),
    }
}

fn content_hash(location: &SourceLocation) -> Result<String, ProbeFailure> {
    match location {
        SourceLocation::File(path) => {
            sha256(&mut File::open(path).map_err(|error| unread(&error))?)
        }
        SourceLocation::Remote(object) => sha256(&mut object.stream()),
    }
}

pub fn sha256(file: &mut dyn Read) -> Result<String, ProbeFailure> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        stop_check().map_err(ProbeFailure::Request)?;
        #[cfg(test)]
        std::thread::sleep(std::time::Duration::from_millis(
            INJECT_HASH_CHUNK_DELAY_MS.load(std::sync::atomic::Ordering::Relaxed),
        ));
        let read = file.read(&mut buffer).map_err(|error| unread(&error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}
