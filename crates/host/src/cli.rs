use std::collections::HashMap;
use std::path::PathBuf;

use crate::assets::{ProxyRequest, RequestMedia, resolve_media};
use crate::config::VideoDecodePolicy;
use crate::host::Host;
use crate::protocol::EffectRequest;
use crate::protocol::{
    AudioQualityRequest, ExportMedia, ExportRequest, HostError, LoudnessRequest, ProjectJson,
    RateRequest, Request, VideoQualityRequest,
};
use crate::{PROTOCOL_VERSION, create_host_that_encodes, write_stdout};
use alpha2_assets::MediaPurpose;
use alpha2_host_protocol::requests::StemRequest;
use alpha2_media::{Container, ExportAudioCodec, VideoCodec};
use serde_json::{Value, json};

pub fn usage() -> String {
    "usage: alpha2-host serve [--max-running <count>] [--max-memory-share <fraction>] [--max-memory-growth <bytes>] [--max-requests <count>] [--max-handles <count>] [--idle-timeout <ms>] [--extract-step-timeout <ms>] [--plugin-call-timeout <ms>] [--plugin-memory-limit <bytes>] [--plugins off|wasm|native] [--plugin-origins none|manifest|<https-origin>,...] [--plugin-root none|any|<dir>] [--plugin-isolation process|in-process] [--plugin-resource-root none|any|<dir>] [--plugin-private-addresses refuse|allow] [--plugin-gpu auto|off|force] [--plugin-warm-workers on|off] [--reader-isolation process|in-process] [--reader-memory-limit <bytes>] [--reader-call-timeout <ms>] [--media-origins none|<https-origin>,...] [--media-private-addresses refuse|allow] [--allow-every-decoder]\n       alpha2-host conform --project <project.json> [--asset <source-id>=<path|https-url>]... [--proxy <source-id>=<path>]... [--frames <source-id>=<path>,...]... [--video-decode software|auto|hardware-required] [--purpose preview|preview_proxy|thumbnail|remote_edit|export_original|export_proxy] [--remote-content-hash skip|verify] [--reader-isolation process|in-process] [--reader-memory-limit <bytes>] [--reader-call-timeout <ms>] [--media-origins none|<https-origin>,...] [--media-private-addresses refuse|allow] [--allow-every-decoder]\n       alpha2-host export --project <project.json> [--asset <source-id>=<path|https-url>]... [--proxy <source-id>=<path>]... [--frames <source-id>=<path>,...]... [--resource <source-id> <locator> <path|https-url>]... [--media original|proxies] [--effect-asset <resource-id>=<path>]... [--font <font-file>]... --out <output.mp4|.mov|.mkv|.webm|.wav|.m4a> [--overwrite] [--container mp4|mov|mkv|webm|wav] [--effects <effects.json>] [--start-ticks <ticks>] [--end-ticks <ticks>] [--frame-rate <num>/<den>] [--no-audio] [--no-video] [--stem track|bus:<id>[:pre]=<path>]... [--video-codec <id>] [--alpha] [--bit-depth 8|10] [--video-encoder <ffmpeg-name>] [--input-policy auto|gpu-required|cpu-readback] [--strategy render|prefer-copy|require-copy] [--video-quality very-low|low|medium|high|very-high|<bits-per-second>] [--video-quantizer <n>] [--audio-codec aac|opus|pcm-f32|pcm-s24|pcm-s16] [--audio-quality very-low|low|medium|high|very-high|<bits-per-second>] [--loudness-target <LUFS> [--true-peak-ceiling <dBTP>]] [--video-decode software|auto|hardware-required] [--renderer auto|gpu|cpu] [--render-cache <dir> [--render-cache-quota <bytes>] [--render-cache-backlog skip|wait]] [--remote-content-hash skip|verify] [--reader-isolation process|in-process] [--reader-memory-limit <bytes>] [--reader-call-timeout <ms>] [--media-origins none|<https-origin>,...] [--media-private-addresses refuse|allow] [--allow-every-decoder]\n       alpha2-host probe-gpu-encode [<width> [<height>]]".to_owned()
}

#[derive(Default)]
#[expect(clippy::struct_excessive_bools, reason = "one per flag")]
pub struct ExportCliOptions {
    pub project: Option<PathBuf>,
    pub assets: HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
    pub proxies: HashMap<String, Vec<ProxyRequest>>,
    pub frames: HashMap<String, Vec<Option<PathBuf>>>,
    pub resources: HashMap<String, HashMap<String, alpha2_host_protocol::requests::MediaLocation>>,
    pub media: ExportMedia,
    pub effect_assets: HashMap<String, PathBuf>,
    pub font_files: Vec<PathBuf>,
    pub effects: Option<PathBuf>,
    pub output: Option<PathBuf>,
    pub overwrite: bool,
    pub start_ticks: Option<i64>,
    pub end_ticks: Option<i64>,
    pub frame_rate: Option<RateRequest>,
    pub include_audio: bool,
    pub include_video: bool,
    pub stems: Vec<StemRequest>,
    pub container: Option<Container>,
    pub video_codec: Option<VideoCodec>,
    pub alpha: bool,
    pub bit_depth: Option<u8>,
    pub video_encoder: Option<String>,
    pub input_policy: crate::config::VideoInputPolicy,
    pub strategy: crate::config::ExportStrategy,
    pub video_quality: VideoQualityRequest,
    pub video_quantizer: Option<u32>,
    pub audio_codec: Option<ExportAudioCodec>,
    pub audio_quality: AudioQualityRequest,
    pub loudness_target: Option<f64>,
    pub true_peak_ceiling: Option<f64>,
    pub video_decode: Option<VideoDecodePolicy>,
    pub renderer: Option<crate::config::RendererPolicy>,
    pub render_cache: Option<PathBuf>,
    pub render_cache_quota: Option<u64>,
    pub render_cache_backlog: Option<crate::render_cache::Backlog>,
    pub remote_content_hash: alpha2_host_protocol::requests::RemoteContentHash,
}

/// Exits unsuccessfully when something blocks, so a script can check media before it exports.
pub fn conform_cli(args: Vec<String>) -> Result<(), HostError> {
    let (options, purpose) = parse_args(args, Command::Conform)?;
    let project_path = options
        .project
        .as_ref()
        .ok_or_else(|| HostError::invalid_input("--project is required"))?;
    let json = crate::text_file::read_user_text(project_path, "project file")?;
    let project = alpha2_model::Project::from_json(&json)
        .map_err(|error| HostError::new("INVALID_INPUT", error.to_string()))?;
    let remote = crate::remote_media::RemoteInputs::for_request(
        &options.assets,
        &HashMap::new(),
        alpha2_host_media::remote::DEFAULT_CACHE_BYTES,
        options.remote_content_hash,
    )?;
    let media = RequestMedia {
        originals: &options.assets,
        proxies: &options.proxies,
        frames: &options.frames,
        remote: remote.as_ref(),
    };
    let policy = match options.video_decode {
        Some(policy) => policy,
        None => VideoDecodePolicy::from_env().map_err(HostError::invalid_input)?,
    };
    let hardware = crate::host::conform_hardware(policy);
    let resolved = resolve_media(
        &project,
        &media,
        &media,
        purpose.unwrap_or(MediaPurpose::ExportOriginal),
        &hardware,
    )?;
    let ready = resolved.report.ready;
    write_stdout(&json!({
        "ok": ready,
        "result": { "catalog": resolved.catalog, "report": resolved.report },
    }))?;
    if ready {
        Ok(())
    } else {
        Err(HostError::new(
            "CONFORM_FAILED",
            crate::assets::blocking_summary(&resolved.report),
        ))
    }
}

/// The GPU host is left in `host` so that it is released after the outcome is reported, since a
/// release can hang ([`crate::teardown`]).
///
/// # Errors
/// Returns invalid flags as `INVALID_INPUT`, and any failure to start the host or to export.
pub fn export_cli(args: Vec<String>, host: &mut Option<Host>) -> Result<(), HostError> {
    let options = parse_export_args(args)?;
    let policy = match options.video_decode {
        Some(policy) => policy,
        None => VideoDecodePolicy::from_env().map_err(HostError::invalid_input)?,
    };
    let renderer = match options.renderer {
        Some(renderer) => renderer,
        None => crate::config::RendererPolicy::from_env().map_err(HostError::invalid_input)?,
    };
    let (request, output) = export_request(options)?;
    crate::install_termination();
    crate::termination::terminations().hold_busy();
    crate::heartbeat::supervise_requests(|_| {}, crate::request_stalled);
    let _watch = crate::heartbeat::watch_request(
        "cli-export",
        None,
        true,
        crate::heartbeat::RequestSide::Input,
        "prepare",
    );
    let result = match request {
        Request::Export(request) if !request.include_video => {
            crate::audio_export::handle(&request, policy, &mut report_progress)?
        }
        request => {
            let codecs = match &request {
                Request::Export(export) => vec![export.format()?.video],
                _ => Vec::new(),
            };
            host.insert(create_host_that_encodes(
                policy,
                renderer,
                &crate::adapter_choice::AdapterPolicy::from_env(),
                &codecs,
            )?)
            .handle(request, &mut report_progress)?
        }
    };
    write_stdout(&json!({
        "ok": true,
        "output": output,
        "result": result,
    }))
}

/// # Errors
/// Missing or invalid options as `INVALID_INPUT`, and a project file that cannot be read.
pub fn export_request(options: ExportCliOptions) -> Result<(Request, PathBuf), HostError> {
    let project_path = options
        .project
        .as_ref()
        .ok_or_else(|| HostError::invalid_input("--project is required"))?;
    let output = options
        .output
        .clone()
        .ok_or_else(|| HostError::invalid_input("--out is required"))?;
    let project_text = crate::text_file::read_user_text(project_path, "project file")?;
    let project_bytes = project_text.as_bytes();
    let project: Value = serde_json::from_str(&project_text)
        .map_err(|error| HostError::new("INVALID_INPUT", error.to_string()))?;
    let settings = project
        .get("settings")
        .ok_or_else(|| HostError::new("INVALID_INPUT", "project settings are missing"))?;
    let frame_rate = options
        .frame_rate
        .or_else(|| serde_json::from_value(settings.get("frame_rate")?.clone()).ok())
        .ok_or_else(|| HostError::invalid_input("a valid --frame-rate is required"))?;
    let start_ticks = options.start_ticks.unwrap_or(0);
    let end_ticks = end_ticks(options.end_ticks, project_bytes)?;
    let effects = match options.effects {
        Some(path) => serde_json::from_str::<Vec<EffectRequest>>(
            &crate::text_file::read_user_text(&path, "effects file")?,
        )
        .map_err(|error| HostError::invalid_input(format!("invalid effects file: {error}")))?,
        None => Vec::new(),
    };
    let request = ExportRequest {
        operation: serde::de::IgnoredAny,
        attachments: serde::de::IgnoredAny,
        protocol_version: PROTOCOL_VERSION,
        request_id: "cli-export".to_owned(),
        project: ProjectJson::from_value(&project).map_err(HostError::json)?,
        assets: options.assets,
        proxies: options.proxies,
        frames: options.frames,
        resources: options.resources,
        remote_content_hash: options.remote_content_hash,
        media: options.media,
        effect_assets: options.effect_assets,
        font_files: options.font_files,
        effects,
        start_ticks,
        end_ticks,
        frame_rate,
        include_audio: options.include_audio,
        include_video: options.include_video,
        stems: options.stems,
        container: options.container,
        video_codec: options.video_codec,
        alpha: options.alpha,
        bit_depth: options.bit_depth,
        video_encoder: options.video_encoder,
        input_policy: options.input_policy,
        strategy: options.strategy,
        video_quality: match (options.video_quality, options.video_quantizer) {
            (quality, None) => quality,
            (VideoQualityRequest::Explicit(rate), Some(quantizer)) => {
                VideoQualityRequest::Explicit(alpha2_media::VideoRateControl {
                    quantizer: Some(quantizer),
                    ..rate
                })
            }
            (VideoQualityRequest::Level(_), Some(_)) => {
                return Err(HostError::invalid_input(
                    "--video-quantizer needs --video-quality <bits-per-second> as its fallback",
                ));
            }
        },
        audio_codec: options.audio_codec,
        audio_quality: options.audio_quality,
        loudness: match (options.loudness_target, options.true_peak_ceiling) {
            (Some(target), ceiling) => Some(
                LoudnessRequest::new(
                    target,
                    ceiling.unwrap_or(alpha2_compose::DEFAULT_TRUE_PEAK_CEILING_DBTP),
                )
                .map_err(HostError::invalid_input)?,
            ),
            (None, Some(_)) => {
                return Err(HostError::invalid_input(
                    "--true-peak-ceiling applies to --loudness-target",
                ));
            }
            (None, None) => None,
        },
        render_cache: render_cache_request(
            options.render_cache,
            options.render_cache_quota,
            options.render_cache_backlog,
        )?,
        memory: crate::memory::MemoryRequest::default(),
        output: output.clone(),
        overwrite: options.overwrite,
    };
    request.check()?;
    Ok((Request::Export(Box::new(request)), output))
}

#[allow(clippy::unnecessary_wraps)] // The protocol's progress callback signature.
fn report_progress(progress: crate::protocol::Progress) -> Result<(), HostError> {
    alpha2_os::diagnostic!(
        "alpha2-host export: {} {}/{}{}",
        progress.phase.as_str(),
        progress.completed,
        progress.total,
        if progress.restarted {
            " (restarted on the readback path)"
        } else {
            ""
        }
    );
    Ok(())
}

fn render_cache_request(
    directory: Option<PathBuf>,
    quota: Option<u64>,
    backlog: Option<crate::render_cache::Backlog>,
) -> Result<Option<crate::render_cache::RenderCacheRequest>, HostError> {
    match (directory, quota, backlog) {
        (Some(directory), quota, backlog) => crate::render_cache::RenderCacheRequest::new(
            directory,
            quota.unwrap_or(alpha2_host_protocol::requests::DEFAULT_RENDER_CACHE_QUOTA_BYTES),
            backlog.unwrap_or_default(),
        )
        .map(Some)
        .map_err(HostError::invalid_input),
        (None, None, None) => Ok(None),
        (None, _, _) => Err(HostError::invalid_input(
            "--render-cache-quota and --render-cache-backlog apply to --render-cache",
        )),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Export,
    Conform,
}

impl Command {
    const fn name(self) -> &'static str {
        match self {
            Self::Export => "export",
            Self::Conform => "conform",
        }
    }

    fn takes(self, flag: &str) -> bool {
        const SHARED: [&str; 8] = [
            "--project",
            "--asset",
            "--proxy",
            "--frames",
            "--video-decode",
            "--remote-content-hash",
            "--help",
            "-h",
        ];
        const CONFORM_ONLY: [&str; 1] = ["--purpose"];
        match self {
            Self::Export => !CONFORM_ONLY.contains(&flag),
            Self::Conform => SHARED.contains(&flag) || CONFORM_ONLY.contains(&flag),
        }
    }
}

/// # Errors
/// Returns `INVALID_INPUT` for an unknown flag, a missing value, or a value that does not parse.
pub fn parse_export_args(args: Vec<String>) -> Result<ExportCliOptions, HostError> {
    parse_args(args, Command::Export).map(|(options, _)| options)
}

/// The options of `command` and, for `conform`, the media purpose (`None` for
/// `export_original`).
///
/// # Errors
/// Returns `INVALID_INPUT` for a flag `command` does not take, a missing value, or a value that
/// does not parse.
#[allow(clippy::too_many_lines)]
pub fn parse_args(
    args: Vec<String>,
    command: Command,
) -> Result<(ExportCliOptions, Option<MediaPurpose>), HostError> {
    let mut options = ExportCliOptions {
        include_audio: true,
        include_video: true,
        ..ExportCliOptions::default()
    };
    let mut purpose = None;
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        if !command.takes(&flag) {
            return Err(HostError::invalid_input(format!(
                "`{}` does not take `{flag}`\n{}",
                command.name(),
                usage()
            )));
        }
        let value = |args: &mut std::vec::IntoIter<String>| {
            args.next()
                .ok_or_else(|| HostError::invalid_input(format!("{flag} requires a value")))
        };
        match flag.as_str() {
            "--project" => options.project = Some(PathBuf::from(value(&mut args)?)),
            "--remote-content-hash" => {
                options.remote_content_hash = match value(&mut args)?.as_str() {
                    "skip" => alpha2_host_protocol::requests::RemoteContentHash::Skip,
                    "verify" => alpha2_host_protocol::requests::RemoteContentHash::Verify,
                    other => {
                        return Err(HostError::invalid_input(format!(
                            "--remote-content-hash takes skip or verify, got {other}"
                        )));
                    }
                };
            }
            "--asset" => {
                let mapping = value(&mut args)?;
                let (id, path) = mapping.split_once('=').ok_or_else(|| {
                    HostError::invalid_input("--asset must be <source-id>=<path>")
                })?;
                if id.is_empty() || path.is_empty() {
                    return Err(HostError::invalid_input(
                        "--asset must be <source-id>=<path>",
                    ));
                }
                let location = alpha2_host_protocol::requests::MediaLocation::parse(path)
                    .map_err(HostError::invalid_input)?;
                options.assets.insert(id.to_owned(), location);
            }
            "--proxy" => {
                let mapping = value(&mut args)?;
                let (id, path) = mapping
                    .split_once('=')
                    .filter(|(id, path)| !id.is_empty() && !path.is_empty())
                    .ok_or_else(|| {
                        HostError::invalid_input("--proxy must be <source-id>=<path>")
                    })?;
                options
                    .proxies
                    .entry(id.to_owned())
                    .or_default()
                    .push(ProxyRequest::at(PathBuf::from(path)));
            }
            // Three values, so neither a locator nor a path has a separator it may not contain.
            "--resource" => {
                let id = value(&mut args)?;
                let locator = value(&mut args)?;
                let path = value(&mut args)?;
                if id.is_empty() || locator.is_empty() || path.is_empty() {
                    return Err(HostError::invalid_input(
                        "--resource takes <source-id> <locator> <path>",
                    ));
                }
                options.resources.entry(id).or_default().insert(
                    locator,
                    alpha2_host_protocol::requests::MediaLocation::parse(&path)
                        .map_err(HostError::invalid_input)?,
                );
            }
            "--frames" => {
                let mapping = value(&mut args)?;
                let (id, list) = mapping
                    .split_once('=')
                    .filter(|(id, list)| !id.is_empty() && !list.is_empty())
                    .ok_or_else(|| {
                        HostError::invalid_input(
                            "--frames must be <source-id>=<path>[,<path>...], an empty path for a gap",
                        )
                    })?;
                options.frames.insert(
                    id.to_owned(),
                    list.split(',')
                        .map(|path| (!path.is_empty()).then(|| PathBuf::from(path)))
                        .collect(),
                );
            }
            "--media" => {
                options.media = serde_json::from_value(json!(value(&mut args)?))
                    .map_err(|_| HostError::invalid_input("--media must be original or proxies"))?;
            }
            "--purpose" => {
                purpose =
                    Some(serde_json::from_value(json!(value(&mut args)?)).map_err(|_| {
                        HostError::invalid_input(
                            "--purpose must be preview, preview_proxy, thumbnail, remote_edit, export_original, or export_proxy",
                        )
                    })?);
            }
            "--font" => {
                let path = value(&mut args)?;
                if path.is_empty() {
                    return Err(HostError::invalid_input("--font needs a font file"));
                }
                options.font_files.push(PathBuf::from(path));
            }
            "--effect-asset" => {
                let mapping = value(&mut args)?;
                let (id, path) = mapping.split_once('=').ok_or_else(|| {
                    HostError::invalid_input("--effect-asset must be <resource-id>=<path>")
                })?;
                if id.is_empty() || path.is_empty() {
                    return Err(HostError::invalid_input(
                        "--effect-asset must be <resource-id>=<path>",
                    ));
                }
                options
                    .effect_assets
                    .insert(id.to_owned(), PathBuf::from(path));
            }
            "--effects" => options.effects = Some(PathBuf::from(value(&mut args)?)),
            "--out" => options.output = Some(PathBuf::from(value(&mut args)?)),
            "--start-ticks" => options.start_ticks = Some(parse_arg(&flag, &value(&mut args)?)?),
            "--end-ticks" => options.end_ticks = Some(parse_arg(&flag, &value(&mut args)?)?),
            "--frame-rate" => {
                let rate = value(&mut args)?;
                let (num, den) = rate
                    .split_once('/')
                    .ok_or_else(|| HostError::invalid_input("--frame-rate must be <num>/<den>"))?;
                options.frame_rate = Some(RateRequest {
                    num: parse_arg("--frame-rate numerator", num)?,
                    den: parse_arg("--frame-rate denominator", den)?,
                });
            }
            "--overwrite" => options.overwrite = true,
            "--no-audio" => options.include_audio = false,
            "--include-audio" => options.include_audio = true,
            "--no-video" => options.include_video = false,
            "--stem" => options.stems.push(parse_stem(&value(&mut args)?)?),
            "--container" => {
                options.container =
                    Some(value(&mut args)?.parse().map_err(|error| {
                        HostError::invalid_input(format!("--container: {error}"))
                    })?);
            }
            "--video-codec" => {
                options.video_codec = Some(value(&mut args)?.parse().map_err(|error| {
                    HostError::invalid_input(format!("--video-codec: {error}"))
                })?);
            }
            "--alpha" => options.alpha = true,
            "--bit-depth" => {
                options.bit_depth = Some(value(&mut args)?.parse().map_err(|_| {
                    HostError::invalid_input("--bit-depth: expected 8 or 10".to_owned())
                })?);
            }
            "--video-encoder" => options.video_encoder = Some(value(&mut args)?),
            "--strategy" => {
                options.strategy = crate::config::ExportStrategy::parse(&value(&mut args)?)
                    .map_err(HostError::invalid_input)?;
            }
            "--input-policy" => {
                options.input_policy = crate::config::VideoInputPolicy::parse(&value(&mut args)?)
                    .map_err(HostError::invalid_input)?;
            }
            "--video-quality" => {
                options.video_quality = VideoQualityRequest::from_cli(&value(&mut args)?)
                    .map_err(HostError::invalid_input)?;
            }
            "--video-quantizer" => {
                let quantizer = parse_arg::<u32>(&flag, &value(&mut args)?)?;
                if quantizer > crate::protocol::MAX_QUANTIZER {
                    return Err(HostError::invalid_input(format!(
                        "--video-quantizer must be at most {}",
                        crate::protocol::MAX_QUANTIZER
                    )));
                }
                options.video_quantizer = Some(quantizer);
            }
            "--renderer" => {
                options.renderer = Some(
                    crate::config::RendererPolicy::parse(&value(&mut args)?)
                        .map_err(HostError::invalid_input)?,
                );
            }
            "--video-decode" => {
                options.video_decode = Some(
                    VideoDecodePolicy::parse(&value(&mut args)?)
                        .map_err(HostError::invalid_input)?,
                );
            }
            "--audio-quality" => {
                options.audio_quality = AudioQualityRequest::from_cli(&value(&mut args)?)
                    .map_err(HostError::invalid_input)?;
            }
            "--audio-codec" => {
                options.audio_codec = Some(value(&mut args)?.parse().map_err(|error| {
                    HostError::invalid_input(format!("--audio-codec: {error}"))
                })?);
            }
            "--loudness-target" => {
                options.loudness_target = Some(parse_arg(&flag, &value(&mut args)?)?);
            }
            "--true-peak-ceiling" => {
                options.true_peak_ceiling = Some(parse_arg(&flag, &value(&mut args)?)?);
            }
            "--render-cache" => options.render_cache = Some(PathBuf::from(value(&mut args)?)),
            "--render-cache-quota" => {
                let quota: u64 = parse_arg(&flag, &value(&mut args)?)?;
                if quota == 0 {
                    return Err(HostError::invalid_input(
                        "--render-cache-quota must be positive",
                    ));
                }
                options.render_cache_quota = Some(quota);
            }
            "--render-cache-backlog" => {
                let backlog = value(&mut args)?;
                options.render_cache_backlog = Some(
                    crate::render_cache::Backlog::parse(&backlog).ok_or_else(|| {
                        HostError::invalid_input("--render-cache-backlog must be skip or wait")
                    })?,
                );
            }
            "--help" | "-h" => return Err(HostError::invalid_input(usage())),
            _ => {
                return Err(HostError::invalid_input(format!(
                    "unknown export option {flag}\n{}",
                    usage()
                )));
            }
        }
    }
    Ok((options, purpose))
}

fn parse_stem(value: &str) -> Result<StemRequest, HostError> {
    let invalid = || HostError::invalid_input("--stem must be track|bus:<id>[:pre]=<path>");
    let (node, path) = value
        .split_once('=')
        .filter(|(node, path)| !node.is_empty() && !path.is_empty())
        .ok_or_else(invalid)?;
    let (kind, id) = node.split_once(':').ok_or_else(invalid)?;
    let (id, tap) = match id.strip_suffix(":pre") {
        Some(id) => (id, "pre_fader"),
        None => (id.strip_suffix(":post").unwrap_or(id), "post_fader"),
    };
    if !matches!(kind, "track" | "bus") || id.is_empty() {
        return Err(invalid());
    }
    serde_json::from_value(json!({ "node": { kind: id }, "tap": tap, "output": path }))
        .map_err(|error| HostError::invalid_input(format!("--stem {value}: {error}")))
}

/// # Errors
/// Returns `INVALID_INPUT` naming the flag and the value.
pub fn parse_arg<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, HostError> {
    value
        .parse()
        .map_err(|_| HostError::invalid_input(format!("{name} has an invalid value: {value}")))
}

fn end_ticks(requested: Option<i64>, project: &[u8]) -> Result<i64, HostError> {
    match requested {
        Some(end) => Ok(end),
        None => project_end_ticks(project)?.ok_or_else(|| {
            HostError::invalid_input("--end-ticks is required for a project that shows nothing")
        }),
    }
}

/// The end of the project's default export range (everything the timeline shows, caption cues
/// included); `None` when it shows nothing.
///
/// # Errors
/// Returns `INVALID_INPUT` for a document that is not a valid project.
pub fn project_end_ticks(project: &[u8]) -> Result<Option<i64>, HostError> {
    let text = std::str::from_utf8(project)
        .map_err(|error| HostError::invalid_input(format!("the project is not UTF-8: {error}")))?;
    let project = alpha2_model::Project::from_json(text)
        .map_err(|error| HostError::invalid_input(error.to_string()))?;
    Ok(project
        .default_export_range()
        .map(|range| range.end().ticks()))
}
