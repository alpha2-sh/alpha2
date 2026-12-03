//! Fixed mixes with bit-identical native and wasm hashes.
//!
//! Input is generated with integer arithmetic. Mixing uses `libm` without fused multiply-add so
//! output does not depend on platform math libraries. `scripts/test-audio-determinism.mjs`
//! compares the native hashes with the wasm exports.

use alpha2_audio::TransportState;
use alpha2_engine::{AudioRenderer, AudioTap, EngineProject, TapPoint};
use alpha2_media::{AudioBlock, AudioBlockProvider, AudioSpan, PcmSampleFormat, SourceId};
use alpha2_model::{
    Animated, AudioBus, AudioEffect, AudioNodeRef, AudioSend, BusId, ChannelMap, ChannelTerm, Clip,
    ClipId, CubicBezier, Detector, DetectorFilter, EqBand, EqBandKind, Extrapolation, FadeShape,
    Interpolation, Keyframe, Limiter, LoopMode, MediaKind, MediaSource, Project, ProjectId,
    ProjectSettings, SendTap, StepPosition, Steps, TimeKeyframe, TimeMap, Timeline, Track, TrackId,
    TrackKind, ValueBezier,
};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};

const RATE: u32 = 48_000;
const BLOCK: usize = 1_024;
const SECONDS: i64 = 2;

/// Static gain applied to the fixed mix, as loudness normalization would set it.
pub const NORMALIZATION_GAIN_DB: f64 = -4.5;

/// `[start, end)` sample runs played in order: from the start, a seek forward, then a seek back.
pub const PLAYBACK: [(i64, i64); 3] = [(0, 38_400), (67_200, 96_000), (19_200, 57_600)];

/// FNV-1a over every output sample of the fixed project played as [`PLAYBACK`].
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn render_hash() -> u64 {
    mix_hash(project(), 2, &PLAYBACK, NORMALIZATION_GAIN_DB, &[BLOCK])
}

/// The second project rate the mix is pinned at.
pub const RATE_44K: u32 = 44_100;

/// [`PLAYBACK`] in samples at [`RATE_44K`].
pub const PLAYBACK_44K: [(i64, i64); 3] = [(0, 35_280), (61_740, 88_200), (17_640, 52_920)];

/// Block sizes used in turn so block edges fall at varied resampler and effect phases.
pub const UNEVEN_BLOCKS: [usize; 7] = [BLOCK, 1, 441, 64, 997, 300, 7];

/// [`render_hash`] at [`RATE_44K`] in [`UNEVEN_BLOCKS`], so every rate-derived coefficient changes.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn rate_and_blocks_hash() -> u64 {
    mix_hash(
        project_at(RATE_44K),
        2,
        &PLAYBACK_44K,
        NORMALIZATION_GAIN_DB,
        &UNEVEN_BLOCKS,
    )
}

/// [`render_hash`] for a mono render, folding every source to one channel.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn mono_hash() -> u64 {
    mix_hash(project(), 1, &PLAYBACK, NORMALIZATION_GAIN_DB, &[BLOCK])
}

/// Mix hash for reversed, looped and ping-pong clips, played straight through without
/// normalization.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn time_map_hash() -> u64 {
    mix_hash(
        time_map_project(),
        2,
        &[(0, SECONDS * i64::from(RATE))],
        0.0,
        &[BLOCK],
    )
}

/// Renders `playback` in block sizes taken from `blocks` in turn, but hashes in [`BLOCK`]-sample
/// pieces so the hash does not depend on the render block sizes.
fn mix_hash(
    project: Project,
    channels: usize,
    playback: &[(i64, i64)],
    gain_db: f64,
    blocks: &[usize],
) -> u64 {
    let mut hash = FNV_OFFSET;
    for run in played_runs(project, channels, playback, gain_db, blocks) {
        for piece in 0..run[0].len().div_ceil(BLOCK) {
            for plane in &run {
                let samples = &plane[piece * BLOCK..plane.len().min((piece + 1) * BLOCK)];
                for sample in samples {
                    hash = fnv(hash, &sample.to_bits().to_le_bytes());
                }
            }
        }
    }
    hash
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn played_runs(
    project: Project,
    channels: usize,
    playback: &[(i64, i64)],
    gain_db: f64,
    blocks: &[usize],
) -> Vec<Vec<Vec<f32>>> {
    let sources = Sources::at(project.settings.sample_rate);
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, channels, BLOCK).expect("renderer");
    renderer
        .set_normalization_gain_db(gain_db)
        .expect("normalization gain");
    let mut sizes = blocks.iter().cycle();
    let mut runs = Vec::with_capacity(playback.len());
    for &(mut start, end) in playback {
        let mut run = vec![Vec::new(); channels];
        while start < end {
            let size = *sizes.next().expect("at least one block size");
            assert!(size <= BLOCK, "the renderer takes blocks up to {BLOCK}");
            let frames = size.min(usize::try_from(end - start).expect("small"));
            let status = renderer
                .render(&snapshot, start, frames, &sources, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            for (channel, plane) in run.iter_mut().enumerate() {
                plane.extend_from_slice(&renderer.channel(channel)[..frames]);
            }
            start += i64::try_from(frames).expect("small");
        }
        runs.push(run);
    }
    runs
}

/// FNV-1a over the bytes of the fixed mix stored as 16-bit and as 24-bit PCM, as an integer WAVE
/// file holds it, followed by the same conversion of [`pcm_edge_samples`].
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn integer_pcm_hash() -> u64 {
    let mut runs = played_runs(project(), 2, &PLAYBACK, NORMALIZATION_GAIN_DB, &[BLOCK]);
    runs.push(pcm_edge_samples());
    let mut hash = FNV_OFFSET;
    let mut bytes = Vec::new();
    for format in [PcmSampleFormat::S16, PcmSampleFormat::S24] {
        for run in &runs {
            let planes = run.iter().map(Vec::as_slice).collect::<Vec<_>>();
            bytes.clear();
            format.interleave(&planes, &[0, 1], run[0].len(), &mut bytes);
            hash = fnv(hash, &bytes);
        }
    }
    hash
}

/// Two planes of samples at and around what an integer conversion rounds and clips: every half
/// step of 16 bits from past negative to past positive full scale, and half steps of 24 bits
/// near zero and near full scale.
#[must_use]
pub fn pcm_edge_samples() -> Vec<Vec<f32>> {
    #[expect(clippy::cast_precision_loss, reason = "every value is exact in f32")]
    let sixteen = (-70_000_i32..=70_000)
        .map(|half_step| half_step as f32 / 65_536.0)
        .collect::<Vec<_>>();
    #[expect(clippy::cast_precision_loss, reason = "every value is exact in f32")]
    let twenty_four = (-70_000_i32..=70_000)
        .map(|index| {
            let near_zero = (2 * (index % 4_000) + 1) as f32 / 16_777_216.0;
            match index.rem_euclid(3) {
                0 => near_zero,
                1 => 1.0 - near_zero,
                _ => near_zero - 1.0,
            }
        })
        .collect::<Vec<_>>();
    vec![sixteen, twenty_four]
}

/// Mix hash for two pitch-preserving stretched clips, played in [`UNEVEN_BLOCKS`] with seeks.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn stretch_hash() -> u64 {
    mix_hash(
        stretch_project(),
        2,
        &[(0, 48_000), (72_000, 96_000), (24_000, 60_000)],
        0.0,
        &UNEVEN_BLOCKS,
    )
}

/// Mix hash for clips that play their sources through channel maps and clips that shift their
/// pitch: the six channels of a surround source folded with the map's own weights, a row that
/// inverts polarity, terms that name one channel twice, a map under a pitch-preserving stretch,
/// a clip raised by 500 cents, a clip at speed 0.8 that keeps its pitch and is lowered by 300
/// cents, and a reversed, mapped clip at speed 1.5 raised by 200 cents, played in
/// [`UNEVEN_BLOCKS`] with seeks.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn mapped_and_pitched_mix_hash() -> u64 {
    mapped_playback_hash(mapped_and_pitched_project())
}

/// Mix hash for clips on time curves: a ramp up and a ramp down, a clip that rises, holds and
/// falls along a weighted curve, a curve that repeats through steps, a clip that keeps its
/// pitch over a rise and a fall, a clip raised by 300 cents and a clip that keeps its pitch
/// and is lowered by 200 cents, played in [`UNEVEN_BLOCKS`] with seeks.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn time_curve_hash() -> u64 {
    mapped_playback_hash(time_curve_project())
}

fn mapped_playback_hash(project: Project) -> u64 {
    mix_hash(
        project,
        2,
        &[(0, 48_000), (72_000, 96_000), (24_000, 60_000)],
        0.0,
        &UNEVEN_BLOCKS,
    )
}

/// Mix hash of the routed project: three soloed tracks into two buses and a reverb return, with
/// sends before and after the fader, keyed and animated effects and every effect kind, at
/// [`RATE_44K`] in [`UNEVEN_BLOCKS`] with two seeks.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn bus_mix_hash() -> u64 {
    mix_hash(
        bus_project(),
        2,
        &PLAYBACK_44K,
        NORMALIZATION_GAIN_DB,
        &UNEVEN_BLOCKS,
    )
}

/// Mix hash of [`bus_mix_hash`]'s project with curves on its faders: a clip gain on value
/// curves between equal keyframes, a bus pan that goes back and forth through a held keyframe,
/// a track gain that repeats in steps, a master gain that repeats from where it ended and a
/// send that repeats before its first keyframe, played as that mix is.
///
/// # Panics
/// Panics if the engine refuses the fixed project.
#[must_use]
pub fn curved_mix_hash() -> u64 {
    mix_hash(
        curved_project(),
        2,
        &PLAYBACK_44K,
        NORMALIZATION_GAIN_DB,
        &UNEVEN_BLOCKS,
    )
}

/// FNV-1a over a post-fader tap of the music bus of [`bus_mix_hash`]'s project and over the
/// levels of every node, block by block, played as that mix is.
///
/// # Panics
/// Panics if the engine refuses the fixed project or the tap.
#[must_use]
pub fn tapped_bus_hash() -> u64 {
    let sources = Sources::at(RATE_44K);
    let snapshot = EngineProject::new(bus_project()).expect("valid project");
    let tap = AudioTap {
        node: AudioNodeRef::Bus(id(BusId::new, "music")),
        point: TapPoint::PostFader,
    };
    let mut renderer = AudioRenderer::with_taps(&snapshot, 2, BLOCK, &[tap]).expect("renderer");
    renderer.set_levels(true);
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut take = |bits: u32| {
        for byte in bits.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for &(mut start, end) in &PLAYBACK_44K {
        while start < end {
            let frames = BLOCK.min(usize::try_from(end - start).expect("small"));
            let status = renderer
                .render(&snapshot, start, frames, &sources, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            for channel in 0..2 {
                for sample in &renderer.tap_channel(0, channel)[..frames] {
                    take(sample.to_bits());
                }
            }
            for levels in renderer.levels() {
                for value in levels.peak.into_iter().chain(levels.rms) {
                    take(value.to_bits());
                }
            }
            start += i64::try_from(frames).expect("small");
        }
    }
    hash
}

/// The fixture `scripts/test-wasm-browser.mjs` uses to replay [`bus_mix_hash`]'s mix in the
/// packaged engine (stored as `tests/golden/audio_bus_mix.json`).
///
/// # Panics
/// Panics if the fixed project does not serialize.
#[must_use]
pub fn browser_bus_fixture() -> serde_json::Value {
    serde_json::json!({
        "description": "The routed stereo mix of tests/audio_determinism, for the packaged engine. Generated by `cargo run -p alpha2-audio-determinism -- bus-fixture`; a test there keeps it equal to the native fixture.",
        "sampleRate": RATE_44K,
        "block": BLOCK,
        "sourceFrames": RATE_44K * 3,
        "sources": [
            { "id": "noise", "generator": "noise", "channels": 2 },
            { "id": "triangle", "generator": "triangle", "channels": 1 },
            { "id": "surround", "generator": "saw", "channels": 6 },
        ],
        "normalizationGainDb": NORMALIZATION_GAIN_DB,
        "playback": PLAYBACK_44K,
        "project": serde_json::to_value(bus_project()).expect("project serializes"),
        "expected": format!("{:016x}", bus_mix_hash()),
    })
}

/// The fixture `scripts/test-wasm-browser.mjs` uses to replay [`render_hash`]'s mix in the
/// packaged engine (stored as `tests/golden/audio_mix.json`).
///
/// # Panics
/// Panics if the fixed project does not serialize.
#[must_use]
pub fn browser_fixture() -> serde_json::Value {
    serde_json::json!({
        "description": "The fixed stereo mix of tests/audio_determinism, for the packaged engine. Generated by `cargo run -p alpha2-audio-determinism -- fixture`; a test there keeps it equal to the native fixture.",
        "sampleRate": RATE,
        "block": BLOCK,
        "sourceFrames": Sources::FRAMES,
        "sources": [
            { "id": "noise", "generator": "noise", "channels": 2 },
            { "id": "triangle", "generator": "triangle", "channels": 1 },
            { "id": "surround", "generator": "saw", "channels": 6 },
        ],
        "normalizationGainDb": NORMALIZATION_GAIN_DB,
        "playback": PLAYBACK,
        "project": serde_json::to_value(project()).expect("project serializes"),
        "expected": format!("{:016x}", render_hash()),
    })
}

/// FNV-1a over waveform summary buckets of the noise source, then of `signed_zeros`.
///
/// # Panics
/// Panics if the fixed summary shape is refused.
#[must_use]
pub fn waveform_hash() -> u64 {
    let sources = Sources::new();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for planes in [sources.noise.channels.clone(), signed_zeros()] {
        let mut summary = alpha2_audio::WaveformSummary::new(planes.len(), 100, 5).expect("shape");
        let frames = planes[0].len();
        let mut start = 0;
        while start < frames {
            let end = (start + BLOCK).min(frames);
            let block = planes
                .iter()
                .map(|plane| &plane[start..end])
                .collect::<Vec<_>>();
            summary.push(&block).expect("block");
            start = end;
        }
        for level in summary.finish().levels {
            for channel in level.channels {
                for bucket in channel {
                    for value in [bucket.min, bucket.max, bucket.rms] {
                        for byte in value.to_bits().to_le_bytes() {
                            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
                        }
                    }
                }
            }
        }
    }
    hash
}

/// Silence mixing +0 and -0, so a target whose min/max picks the other zero on ties hashes
/// differently.
fn signed_zeros() -> Vec<Vec<f32>> {
    let frames = 100 * 64;
    let left = (0..frames)
        .map(|index| match (index / 100) % 4 {
            0 => {
                if index % 2 == 0 {
                    0.0
                } else {
                    -0.0
                }
            }
            1 => {
                if index % 100 < 50 {
                    -0.0
                } else {
                    0.0
                }
            }
            2 if index % 100 == 37 => -0.25,
            3 if index % 100 == 61 => 0.25,
            2 => 0.0,
            _ => -0.0,
        })
        .collect::<Vec<_>>();
    let right = left.iter().map(|sample| -sample).collect();
    vec![left, right]
}

/// FNV-1a over the loudness reports of the fixed mix and of `stepped_program`.
///
/// The two-second mix is too short for a short-term window or loudness range, so the stepped
/// program covers those.
///
/// # Panics
/// Panics if the fixed project is refused or a report leaves a field out.
#[must_use]
pub fn loudness_hash() -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for (index, report) in loudness_reports().iter().enumerate() {
        for value in [
            report.integrated_lufs,
            report.loudness_range_lu,
            report.true_peak_dbtp,
            report.sample_peak_dbfs,
            report.momentary_max_lufs,
            report.short_term_max_lufs,
        ] {
            // The mix is too short for a short-term window or range.
            let value = value.or_else(|| {
                assert_eq!(
                    index, 0,
                    "the stepped program measures every value: {report:?}"
                );
                None
            });
            for byte in value.unwrap_or(f64::NAN).to_bits().to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    hash
}

/// The reports [`loudness_hash`] covers: the fixed mix, then `stepped_program`.
///
/// # Panics
/// Panics if the fixed project is refused.
#[must_use]
pub fn loudness_reports() -> [alpha2_audio::LoudnessReport; 2] {
    let snapshot = EngineProject::new(project()).expect("valid project");
    let sources = Sources::new();
    let mut renderer = AudioRenderer::new(&snapshot, 2, BLOCK).expect("renderer");
    renderer.set_loudness_metering(true).expect("meter");
    let total = usize::try_from(SECONDS).expect("small") * RATE as usize;
    let mut start = 0;
    while start < total {
        let frames = BLOCK.min(total - start);
        renderer
            .render(
                &snapshot,
                i64::try_from(start).expect("small"),
                frames,
                &sources,
                TransportState::Playing,
            )
            .expect("render");
        start += frames;
    }
    let mix = renderer.loudness_report().expect("metering");
    let program = stepped_program(&sources);
    let mut meter = alpha2_audio::LoudnessMeter::new(RATE, 2).expect("stereo meter");
    for start in (0..program[0].len()).step_by(BLOCK) {
        let end = (start + BLOCK).min(program[0].len());
        meter
            .push(&[&program[0][start..end], &program[1][start..end]])
            .expect("block");
    }
    [mix, meter.report()]
}

/// Twelve seconds of looped noise whose level steps every two seconds over 34 dB, so the
/// loudness range gating and percentiles both apply.
fn stepped_program(sources: &Sources) -> [Vec<f32>; 2] {
    const LEVELS: [f32; 6] = [0.5, 0.05, 0.2, 0.01, 0.35, 0.1];
    let frames = RATE as usize * 12;
    let plane = |channel: usize| {
        let noise = &sources.noise.channels[channel];
        (0..frames)
            .map(|index| noise[index % noise.len()] * LEVELS[index / (RATE as usize * 2)])
            .collect::<Vec<_>>()
    };
    [plane(0), plane(1)]
}

/// FNV-1a over the noise source resampled from 48 kHz to several rates in uneven pieces.
///
/// # Panics
/// Panics if a fixed rate is refused.
#[must_use]
pub fn resample_hash() -> u64 {
    let sources = Sources::new();
    let source = &sources.noise.channels[0];
    let length = i64::try_from(source.len()).expect("small");
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for target in [44_100, 96_000, 8_000, 47_999] {
        let resampler = alpha2_audio::Resampler::new(RATE, target).expect("rates");
        let end = resampler.target_at_or_after(length);
        let mut start = 0;
        let mut piece = 0;
        while start < end {
            let stop = (start + 113 + piece % 7 * 300).min(end);
            let span = resampler.source_span(start..stop);
            let first = span.start.clamp(0, length);
            let last = span.end.clamp(0, length);
            let mut output = vec![0.0; usize::try_from(stop - start).expect("small")];
            resampler.resample(
                &source
                    [usize::try_from(first).expect("index")..usize::try_from(last).expect("index")],
                first,
                start,
                &mut output,
            );
            for sample in output {
                for byte in sample.to_bits().to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
            start = stop;
            piece += 1;
        }
    }
    hash
}

/// The wasm entry point for [`stretch_hash`].
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_stretch_hash() -> u64 {
    stretch_hash()
}

/// The wasm entry point for [`integer_pcm_hash`].
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "exported by name to the wasm harness")]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_integer_pcm_hash() -> u64 {
    integer_pcm_hash()
}

/// The wasm entry point for [`mapped_and_pitched_mix_hash`].
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "exported by name to the wasm harness")]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_mapped_and_pitched_mix_hash() -> u64 {
    mapped_and_pitched_mix_hash()
}

/// The wasm entry point for [`time_curve_hash`].
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "exported by name to the wasm harness")]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_time_curve_hash() -> u64 {
    time_curve_hash()
}

/// The wasm entry point for [`tapped_bus_hash`].
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "exported by name to the wasm harness")]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_tapped_bus_hash() -> u64 {
    tapped_bus_hash()
}

/// The wasm entry point for [`curved_mix_hash`].
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "exported by name to the wasm harness")]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_curved_mix_hash() -> u64 {
    curved_mix_hash()
}

/// The wasm entry point for [`bus_mix_hash`].
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "exported by name to the wasm harness")]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_bus_mix_hash() -> u64 {
    bus_mix_hash()
}

/// The wasm entry point for [`resample_hash`].
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_resample_hash() -> u64 {
    resample_hash()
}

/// The wasm entry point for [`rate_and_blocks_hash`].
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_rate_and_blocks_hash() -> u64 {
    rate_and_blocks_hash()
}

/// The wasm entry point for [`mono_hash`].
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_mono_hash() -> u64 {
    mono_hash()
}

/// The wasm entry point for [`time_map_hash`].
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_time_map_hash() -> u64 {
    time_map_hash()
}

/// The wasm entry point for [`loudness_hash`].
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_loudness_hash() -> u64 {
    loudness_hash()
}

/// The wasm entry point for [`waveform_hash`].
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_waveform_hash() -> u64 {
    waveform_hash()
}

/// The wasm entry point for [`render_hash`], callable by a host without bindings.
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alpha2_audio_determinism_hash() -> u64 {
    render_hash()
}

/// Sources generated with integer arithmetic and single correctly rounded operations, so input
/// is identical on every platform. `scripts/test-wasm-browser.mjs` mirrors these generators.
struct Sources {
    noise: AudioBlock,
    triangle: AudioBlock,
    /// 5.1 in the default channel order, a sawtooth of a different period on each plane.
    surround: AudioBlock,
}

impl Sources {
    const FRAMES: usize = RATE as usize * 3;

    fn new() -> Self {
        Self::at(RATE)
    }

    /// Three seconds at `rate`; the engine expects sources already at the project rate.
    fn at(rate: u32) -> Self {
        let frames = rate as usize * 3;
        let mut state = 0x1234_5678_u32;
        let mut noise = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            #[allow(clippy::cast_precision_loss)]
            let unit = f32::from(u16::try_from(state >> 16).expect("16 bits")) / 65_535.0;
            unit - 0.5
        };
        let left = (0..frames).map(|_| noise()).collect::<Vec<_>>();
        let right = (0..frames).map(|_| noise()).collect::<Vec<_>>();
        let triangle = (0..frames)
            .map(|index| {
                let phase = u16::try_from(index % 200).expect("small");
                let rising = if phase < 100 { phase } else { 200 - phase };
                f32::from(rising) / 100.0 - 0.5
            })
            .collect::<Vec<_>>();
        let block = |channels: Vec<Vec<f32>>| AudioBlock {
            start_sample: 0,
            sample_rate: rate,
            speakers: alpha2_media::SpeakerLayout::default_for(channels.len()).expect("layout"),
            channels,
        };
        let surround = (0..6_usize)
            .map(|plane| {
                (0..frames)
                    .map(|index| {
                        let phase = u16::try_from(index * (2 * plane + 3) % 400).expect("small");
                        f32::from(phase) / 400.0 - 0.5
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        Self {
            noise: block(vec![left, right]),
            triangle: block(vec![triangle]),
            surround: block(surround),
        }
    }
}

impl AudioBlockProvider for Sources {
    fn block(
        &self,
        source: &SourceId,
        _stream: Option<u32>,
        _start_sample: i64,
        _frames: usize,
    ) -> Option<AudioSpan<'_>> {
        match source.as_str() {
            "noise" => Some(AudioSpan::whole(&self.noise)),
            "triangle" => Some(AudioSpan::whole(&self.triangle)),
            "surround" => Some(AudioSpan::whole(&self.surround)),
            _ => None,
        }
    }
}

fn ticks(seconds_times_ten: i64) -> MediaTime {
    MediaTime::from_ticks(seconds_times_ten * TICKS_PER_SECOND / 10)
}

fn range(from: i64, to: i64) -> TimeRange {
    TimeRange::new(ticks(from), ticks(to)).expect("range")
}

fn id<T>(make: fn(String) -> Result<T, alpha2_media::IdError>, value: &str) -> T {
    make(value.to_owned()).expect("ID")
}

fn project() -> Project {
    project_at(RATE)
}

fn project_at(rate: u32) -> Project {
    let mut project = Project::new(
        id(ProjectId::new, "determinism"),
        "determinism",
        ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), rate).expect("settings"),
    );
    project.sources = vec![
        MediaSource::new(
            id(SourceId::new, "noise"),
            "synthetic://noise",
            MediaKind::Audio,
        ),
        MediaSource::new(
            id(SourceId::new, "triangle"),
            "synthetic://triangle",
            MediaKind::Audio,
        ),
        MediaSource::new(
            id(SourceId::new, "surround"),
            "synthetic://surround",
            MediaKind::Audio,
        ),
    ];
    project.timeline = Timeline {
        tracks: vec![music(), voice(), surround()],
    };
    project.audio.gain = Animated::Constant { value: 0.9 };
    project.audio.effects = vec![
        AudioEffect::Reverb {
            room_size: 0.4,
            damping: 0.5,
            mix: 0.1.into(),
        },
        AudioEffect::Compressor {
            threshold_db: (-12.0).into(),
            ratio: 2.0.into(),
            knee_db: 0.0.into(),
            makeup_db: 0.0.into(),
            attack_ms: 10.0,
            release_ms: 120.0,
            lookahead_ms: 0.0,
            detector: alpha2_model::Detector::Peak,
            detector_filter: None,
            sidechain: None,
        },
    ];
    project.audio.limiter = Some(Limiter {
        threshold: 0.8,
        release_ms: 50.0,
    });
    project
}

fn bus_project() -> Project {
    let mut project = project_at(RATE_44K);
    let mut spare = Track::new(id(TrackId::new, "spare"), "Spare", TrackKind::Audio);
    spare.clips.push(Clip::new(
        id(ClipId::new, "unheard"),
        id(SourceId::new, "triangle"),
        range(0, 20),
        range(0, 20),
    ));
    project.timeline.tracks.push(spare);
    for track in &mut project.timeline.tracks[..3] {
        track.audio.solo = true;
    }
    let [music, voice, surround, _] = &mut project.timeline.tracks[..] else {
        unreachable!("four tracks");
    };
    music.audio.output = Some(id(BusId::new, "music"));
    music.audio.sends = vec![AudioSend {
        to: id(BusId::new, "room"),
        gain: constant(0.3),
        tap: SendTap::PreFader,
    }];
    surround.audio.output = Some(id(BusId::new, "music"));
    voice.audio.output = Some(id(BusId::new, "dialogue"));
    voice.audio.sends = vec![AudioSend {
        to: id(BusId::new, "room"),
        gain: Animated::keyed(vec![
            Keyframe {
                time: ticks(5),
                value: 0.2,
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: ticks(15),
                value: 0.8,
                interpolation: Interpolation::Hold,
            },
        ]),
        tap: SendTap::PostFader,
    }];

    project.audio.buses = vec![dialogue_bus(), music_bus(), room_bus()];
    project
}

fn curved_project() -> Project {
    let keyed = |keys: &[(i64, f32, Interpolation)], before, after| Animated::Keyframes {
        keyframes: keys
            .iter()
            .map(|(time, value, interpolation)| Keyframe {
                time: MediaTime(*time),
                value: *value,
                interpolation: interpolation.clone(),
            })
            .collect(),
        before,
        after,
    };
    let tenth = TICKS_PER_SECOND / 10;
    let mut project = bus_project();
    let [music, voice, ..] = &mut project.timeline.tracks[..] else {
        unreachable!("four tracks");
    };
    voice.clips[0].audio.gain = keyed(
        &[
            (
                5 * tenth,
                0.7,
                Interpolation::ValueBezier(ValueBezier::unweighted(0.6, -0.4)),
            ),
            (
                8 * tenth + 3,
                0.7,
                Interpolation::ValueBezier(ValueBezier::weighted(0.2, -0.3, 0.7, 0.5)),
            ),
            (11 * tenth, 0.7, Interpolation::Hold),
        ],
        Extrapolation::Hold,
        Extrapolation::Repeat,
    );
    voice.audio.sends[0].gain = keyed(
        &[
            (5 * tenth, 0.2, Interpolation::Linear),
            (7 * tenth, 0.8, Interpolation::Hold),
        ],
        Extrapolation::Repeat,
        Extrapolation::PingPong,
    );
    music.audio.gain = keyed(
        &[
            (
                0,
                0.4,
                Interpolation::Steps(Steps {
                    count: 6,
                    position: StepPosition::Both,
                }),
            ),
            (3_601, 1.0, Interpolation::Hold),
        ],
        Extrapolation::Hold,
        Extrapolation::Repeat,
    );
    project.audio.buses[1].pan = keyed(
        &[
            (tenth, -0.6, Interpolation::Linear),
            (2 * tenth + 7, 0.6, Interpolation::Hold),
            (3 * tenth, 0.2, Interpolation::Linear),
        ],
        Extrapolation::PingPong,
        Extrapolation::PingPong,
    );
    project.audio.gain = keyed(
        &[
            (2 * tenth, 0.5, Interpolation::Linear),
            (3 * tenth, 0.52, Interpolation::Linear),
        ],
        Extrapolation::RepeatOffset,
        Extrapolation::RepeatOffset,
    );
    project
}

fn constant(value: f32) -> Animated<f32> {
    Animated::Constant { value }
}

fn bus(name: &str) -> AudioBus {
    AudioBus::new(id(BusId::new, name))
}

fn dialogue_bus() -> AudioBus {
    let mut dialogue = bus("dialogue");
    dialogue.effects = vec![
        AudioEffect::Expander {
            threshold_db: constant(-30.0),
            ratio: constant(3.0),
            range_db: constant(40.0),
            attack_ms: 2.0,
            hold_ms: 20.0,
            release_ms: 60.0,
            lookahead_ms: 3.0,
            detector_filter: None,
            sidechain: None,
        },
        AudioEffect::Delay {
            time_ms: 120.0,
            feedback: constant(0.3),
            mix: constant(0.2),
        },
    ];
    dialogue
}

fn music_bus() -> AudioBus {
    let band = |kind: EqBandKind, frequency_hz: Animated<f32>| EqBand {
        kind,
        frequency_hz,
        q: constant(0.9),
        gain_db: constant(4.0),
    };
    let mut music_bus = bus("music");
    music_bus.gain = constant(0.8);
    music_bus.effects = vec![
        AudioEffect::Ducker {
            sidechain: AudioNodeRef::Bus(id(BusId::new, "dialogue")),
            threshold: constant(0.05),
            depth_db: constant(-9.0),
            attack_ms: 10.0,
            release_ms: 150.0,
        },
        AudioEffect::Eq {
            bands: vec![
                band(EqBandKind::LowShelf, constant(200.0)),
                band(EqBandKind::HighShelf, constant(6_000.0)),
                band(
                    EqBandKind::Notch,
                    Animated::keyed(vec![
                        Keyframe {
                            time: ticks(2),
                            value: 300.0,
                            interpolation: Interpolation::Linear,
                        },
                        Keyframe {
                            time: ticks(18),
                            value: 3_000.0,
                            interpolation: Interpolation::Hold,
                        },
                    ]),
                ),
                band(EqBandKind::BandPass, constant(1_500.0)),
                band(EqBandKind::AllPass, constant(800.0)),
            ],
        },
        AudioEffect::Matrix {
            left: [constant(1.0), constant(-0.25)],
            right: [constant(-0.25), constant(1.0)],
        },
    ];
    music_bus
}

fn room_bus() -> AudioBus {
    let mut room = bus("room");
    room.effects = vec![
        AudioEffect::Reverb {
            room_size: 0.6,
            damping: 0.4,
            mix: constant(1.0),
        },
        AudioEffect::Compressor {
            threshold_db: constant(-30.0),
            ratio: constant(3.0),
            knee_db: constant(6.0),
            makeup_db: constant(3.0),
            attack_ms: 5.0,
            release_ms: 80.0,
            lookahead_ms: 2.0,
            detector: Detector::Rms,
            detector_filter: Some(DetectorFilter {
                kind: EqBandKind::HighPass,
                frequency_hz: 1_000.0,
                q: 0.7,
            }),
            sidechain: Some(AudioNodeRef::Track(id(TrackId::new, "voice"))),
        },
    ];
    room
}

fn stretch_project() -> Project {
    let mut project = project();
    let clip = |name: &str, source: &str, timeline, source_range, time_map| {
        let mut clip = Clip::new(
            id(ClipId::new, name),
            id(SourceId::new, source),
            timeline,
            source_range,
        );
        clip.time_map = time_map;
        clip.audio.preserve_pitch = true;
        clip
    };
    let mut fast = Track::new(id(TrackId::new, "fast"), "Fast", TrackKind::Audio);
    fast.clips = vec![clip(
        "faster",
        "noise",
        range(0, 10),
        range(0, 15),
        TimeMap::Forward,
    )];
    let mut slow = Track::new(id(TrackId::new, "slow"), "Slow", TrackKind::Audio);
    slow.clips = vec![clip(
        "slower-reversed",
        "triangle",
        range(4, 20),
        range(0, 12),
        TimeMap::Reverse,
    )];
    project.timeline = Timeline {
        tracks: vec![fast, slow],
    };
    project
}

fn mapped_project() -> Project {
    let mut project = project();
    let rows = |left: &[(u32, f32)], right: &[(u32, f32)]| {
        let row = |terms: &[(u32, f32)]| {
            terms
                .iter()
                .map(|&(channel, gain)| ChannelTerm { channel, gain })
                .collect()
        };
        ChannelMap {
            left: row(left),
            right: row(right),
        }
    };
    let track = |name: &str, source: &str, timeline, source_range, map| {
        let mut clip = Clip::new(
            id(ClipId::new, name),
            id(SourceId::new, source),
            timeline,
            source_range,
        );
        clip.audio.channel_map = Some(map);
        let mut track = Track::new(id(TrackId::new, name), name, TrackKind::Audio);
        track.clips = vec![clip];
        track
    };
    let folded = track(
        "folded",
        "surround",
        range(0, 20),
        range(0, 20),
        rows(
            &[(0, 1.0), (2, 0.5), (4, 0.7), (3, 0.1)],
            &[(1, 1.0), (2, 0.5), (5, -0.7)],
        ),
    );
    let inverted = track(
        "inverted",
        "noise",
        range(2, 14),
        range(0, 12),
        rows(&[(0, 0.5), (1, -1.0), (0, 0.5)], &[(1, -0.25)]),
    );
    let mut stretched = track(
        "stretched",
        "surround",
        range(4, 14),
        range(0, 15),
        rows(&[(5, 1.5), (0, -0.5)], &[(4, -1.5)]),
    );
    stretched.clips[0].audio.preserve_pitch = true;
    project.timeline = Timeline {
        tracks: vec![folded, inverted, stretched],
    };
    project
}

fn mapped_and_pitched_project() -> Project {
    let mut project = mapped_project();
    let track = |name: &str, source: &str, timeline, source_range, cents| {
        let mut clip = Clip::new(
            id(ClipId::new, name),
            id(SourceId::new, source),
            timeline,
            source_range,
        );
        clip.audio.pitch_cents = cents;
        let mut track = Track::new(id(TrackId::new, name), name, TrackKind::Audio);
        track.clips = vec![clip];
        track
    };
    let raised = track("raised", "noise", range(1, 12), range(0, 11), 500.0);
    let mut lowered = track("lowered", "triangle", range(3, 18), range(0, 12), -300.0);
    lowered.clips[0].audio.preserve_pitch = true;
    let mut reversed = track("reversed", "surround", range(6, 16), range(2, 17), 200.0);
    reversed.clips[0].time_map = TimeMap::Reverse;
    reversed.clips[0].audio.channel_map = Some(ChannelMap {
        left: vec![ChannelTerm::new(3), ChannelTerm::new(1)],
        right: vec![ChannelTerm {
            channel: 2,
            gain: -0.75,
        }],
    });
    project.timeline.tracks.extend([raised, lowered, reversed]);
    project
}

fn time_key(time: i64, source_time: i64, interpolation: Interpolation) -> TimeKeyframe {
    TimeKeyframe {
        time: ticks(time),
        source_time: ticks(source_time),
        interpolation,
    }
}

fn time_curve(keyframes: Vec<TimeKeyframe>, after: Extrapolation) -> TimeMap {
    TimeMap::Curve {
        keyframes,
        before: Extrapolation::Hold,
        after,
    }
}

fn bend(leave: f32, arrive: f32) -> Interpolation {
    Interpolation::ValueBezier(ValueBezier::unweighted(leave, arrive))
}

fn curve_clip(
    name: &str,
    source: &str,
    timeline: TimeRange,
    source_range: TimeRange,
    time_map: TimeMap,
) -> Clip {
    let mut clip = Clip::new(
        id(ClipId::new, name),
        id(SourceId::new, source),
        timeline,
        source_range,
    );
    clip.time_map = time_map;
    clip
}

fn audio_track(name: &str, clips: Vec<Clip>) -> Track {
    let mut track = Track::new(id(TrackId::new, name), name, TrackKind::Audio);
    track.clips = clips;
    track
}

fn plain_curve_tracks() -> Vec<Track> {
    let ramps = audio_track(
        "ramps",
        vec![
            curve_clip(
                "up",
                "noise",
                range(0, 10),
                range(0, 12),
                time_curve(
                    vec![
                        time_key(0, 0, bend(20_000.0, -60_000.0)),
                        time_key(10, 10, Interpolation::Linear),
                    ],
                    Extrapolation::Hold,
                ),
            ),
            curve_clip(
                "down",
                "triangle",
                range(10, 20),
                range(0, 12),
                time_curve(
                    vec![
                        time_key(10, 0, bend(60_000.0, -20_000.0)),
                        time_key(20, 10, Interpolation::Linear),
                    ],
                    Extrapolation::Hold,
                ),
            ),
        ],
    );
    let turns = audio_track(
        "turns",
        vec![curve_clip(
            "turning",
            "triangle",
            range(0, 12),
            range(0, 10),
            time_curve(
                vec![
                    time_key(0, 3, Interpolation::Linear),
                    time_key(4, 9, Interpolation::Hold),
                    time_key(
                        6,
                        9,
                        Interpolation::ValueBezier(ValueBezier::weighted(
                            0.3, 4_000.0, 0.7, 9_000.0,
                        )),
                    ),
                    time_key(12, 1, Interpolation::Linear),
                ],
                Extrapolation::Hold,
            ),
        )],
    );
    let repeating = audio_track(
        "repeating",
        vec![curve_clip(
            "stepping",
            "noise",
            range(8, 20),
            range(0, 6),
            time_curve(
                vec![
                    time_key(
                        8,
                        0,
                        Interpolation::CubicBezier(CubicBezier {
                            x1: 0.42,
                            y1: 0.0,
                            x2: 0.58,
                            y2: 1.0,
                        }),
                    ),
                    time_key(
                        10,
                        3,
                        Interpolation::Steps(Steps {
                            count: 3,
                            position: StepPosition::End,
                        }),
                    ),
                    time_key(11, 5, Interpolation::Linear),
                ],
                Extrapolation::Repeat,
            ),
        )],
    );
    vec![ramps, turns, repeating]
}

fn pitched_curve_tracks() -> Vec<Track> {
    let mut kept = curve_clip(
        "kept",
        "triangle",
        range(2, 18),
        range(0, 12),
        time_curve(
            vec![
                time_key(2, 0, bend(8_000.0, -70_000.0)),
                time_key(10, 10, Interpolation::Linear),
                time_key(18, 2, Interpolation::Linear),
            ],
            Extrapolation::Hold,
        ),
    );
    kept.audio.preserve_pitch = true;
    let mut raised = curve_clip(
        "raised",
        "noise",
        range(0, 20),
        range(0, 25),
        time_curve(
            vec![
                time_key(0, 2, bend(30_000.0, -90_000.0)),
                time_key(12, 20, Interpolation::Linear),
                time_key(20, 8, Interpolation::Linear),
            ],
            Extrapolation::Hold,
        ),
    );
    raised.audio.pitch_cents = 300.0;
    let mut lowered = curve_clip(
        "lowered",
        "surround",
        range(4, 20),
        range(0, 20),
        time_curve(
            vec![
                time_key(4, 0, Interpolation::Linear),
                time_key(9, 8, bend(40_000.0, 20_000.0)),
                time_key(14, 12, Interpolation::Linear),
            ],
            Extrapolation::PingPong,
        ),
    );
    lowered.audio.preserve_pitch = true;
    lowered.audio.pitch_cents = -200.0;
    vec![
        audio_track("kept", vec![kept]),
        audio_track("raised", vec![raised]),
        audio_track("lowered", vec![lowered]),
    ]
}

fn time_curve_project() -> Project {
    let mut project = project();
    let mut tracks = plain_curve_tracks();
    tracks.extend(pitched_curve_tracks());
    project.timeline = Timeline { tracks };
    project
}

fn time_map_project() -> Project {
    let mut project = project();
    let mut track = Track::new(id(TrackId::new, "mapped"), "Mapped", TrackKind::Audio);
    let clip = |name: &str, source: &str, timeline: TimeRange, source_range, time_map| {
        let mut clip = Clip::new(
            id(ClipId::new, name),
            id(SourceId::new, source),
            timeline,
            source_range,
        );
        clip.time_map = time_map;
        clip
    };
    track.clips = vec![
        clip(
            "reversed",
            "triangle",
            range(0, 8),
            TimeRange::new(
                MediaTime::ZERO,
                MediaTime::from_ticks(TICKS_PER_SECOND * 6 / 10),
            )
            .expect("range"),
            TimeMap::Reverse,
        ),
        clip(
            "repeated",
            "noise",
            range(8, 20),
            range(0, 3),
            TimeMap::Loop {
                mode: LoopMode::Repeat,
            },
        ),
        clip(
            "ping-pong",
            "triangle",
            range(12, 20),
            TimeRange::new(MediaTime::ZERO, MediaTime::from_ticks(TICKS_PER_SECOND / 4))
                .expect("range"),
            TimeMap::Loop {
                mode: LoopMode::PingPong,
            },
        ),
    ];
    project.timeline = Timeline {
        tracks: vec![track],
    };
    project
}

fn music() -> Track {
    let mut music = Track::new(id(TrackId::new, "music"), "Music", TrackKind::Audio);
    let mut bed = Clip::new(
        id(ClipId::new, "bed"),
        id(SourceId::new, "noise"),
        range(0, 20),
        range(0, 20),
    );
    bed.audio.fade_in = ticks(2);
    bed.audio.fade_out = ticks(3);
    bed.audio.fade_in_shape = FadeShape::EqualPower;
    bed.audio.fade_out_shape = FadeShape::EqualPower;
    bed.audio.pan = Animated::keyed(vec![
        Keyframe {
            time: ticks(0),
            value: -1.0,
            interpolation: Interpolation::CubicBezier(CubicBezier::new(0.42, 0.0, 0.58, 1.0)),
        },
        Keyframe {
            time: ticks(20),
            value: 1.0,
            interpolation: Interpolation::Linear,
        },
    ]);
    bed.audio.effects = vec![AudioEffect::Eq {
        bands: [
            (EqBandKind::Peaking, 1_000.0, 3.0),
            (EqBandKind::LowPass, 8_000.0, 0.0),
            (EqBandKind::HighPass, 60.0, 0.0),
        ]
        .into_iter()
        .map(|(kind, frequency_hz, gain_db)| EqBand {
            kind,
            frequency_hz: frequency_hz.into(),
            q: 0.7.into(),
            gain_db: gain_db.into(),
        })
        .collect(),
    }];
    music.clips.push(bed);
    music.audio.effects = vec![AudioEffect::Compressor {
        threshold_db: (-20.0).into(),
        ratio: 4.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 5.0,
        release_ms: 80.0,
        lookahead_ms: 5.0,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain: None,
    }];
    music.audio.effects.push(AudioEffect::Ducker {
        sidechain: AudioNodeRef::Track(id(TrackId::new, "voice")),
        threshold: 0.1.into(),
        depth_db: (-12.0).into(),
        attack_ms: 10.0,
        release_ms: 200.0,
    });

    music
}

fn surround() -> Track {
    let mut track = Track::new(id(TrackId::new, "surround"), "Surround", TrackKind::Audio);
    let mut bed = Clip::new(
        id(ClipId::new, "room"),
        id(SourceId::new, "surround"),
        range(3, 17),
        range(0, 14),
    );
    bed.audio.fade_in = ticks(2);
    track.clips.push(bed);
    track.audio.gain = Animated::Constant { value: 0.5 };
    track
}

/// The ducking sidechain for the music track.
fn voice() -> Track {
    let mut voice = Track::new(id(TrackId::new, "voice"), "Voice", TrackKind::Audio);
    let mut line = Clip::new(
        id(ClipId::new, "line"),
        id(SourceId::new, "triangle"),
        range(5, 15),
        range(0, 5),
    );
    line.audio.fade_in = ticks(1);
    line.audio.fade_out = ticks(1);
    voice.clips.push(line);
    voice.audio.effects = vec![AudioEffect::Reverb {
        room_size: 0.7,
        damping: 0.3,
        mix: 0.3.into(),
    }];
    voice.audio.pan = Animated::Constant { value: 0.25 };
    voice.audio.gain = Animated::keyed(vec![
        Keyframe {
            time: ticks(5),
            value: 0.2,
            interpolation: Interpolation::CubicBezier(CubicBezier::new(0.34, 1.56, 0.64, 1.0)),
        },
        Keyframe {
            time: ticks(12),
            value: 1.0,
            interpolation: Interpolation::Hold,
        },
    ]);
    voice
}

/// A triangle clip whose gain and pan follow a scalar data set with `interpolation`, or (with
/// `keyframed`) the same curves written as keyframes, played straight through.
#[cfg(test)]
fn data_curves_render(interpolation: &str, keyframed: bool) -> Vec<Vec<f32>> {
    let times = [0_i64, 12_000, 30_000, 61_000, 90_000];
    let gain = [1.0, 0.25, 0.8, 0.1, 0.6];
    let pan = [-1.0, 0.5, 0.0, 1.0, -0.3];
    let curve = |channel: &str, values: &[f64; 5]| {
        if keyframed {
            let keys = times
                .iter()
                .zip(values)
                .map(|(time, value)| {
                    let interpolation = serde_json::json!({ "type": interpolation });
                    serde_json::json!({ "time": time, "value": value, "interpolation": interpolation })
                })
                .collect::<Vec<_>>();
            serde_json::json!({ "mode": "keyframes", "keyframes": keys })
        } else {
            serde_json::json!({ "mode": "data", "data": "levels", "channel": channel, "via": { "clip": "c" } })
        }
    };
    let values = gain
        .iter()
        .zip(pan)
        .flat_map(|(gain, pan)| [*gain, pan])
        .collect::<Vec<_>>();
    let project = Project::from_json(
        &serde_json::json!({
            "schema_version": 1, "id": "curves", "name": "curves",
            "settings": { "width": 16, "height": 16, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": RATE },
            "sources": [{ "id": "triangle", "kind": "audio", "locator": "synthetic://triangle" }],
            "data": [{
                "id": "levels", "anchor": { "type": "source", "source_id": "triangle" }, "kind": "scalars",
                "channels": ["gain", "pan"], "interpolation": interpolation, "times": times, "values": values
            }],
            "timeline": { "tracks": [{ "id": "a", "name": "A", "kind": "audio", "clips": [{
                "id": "c", "source_id": "triangle",
                "timeline_range": { "start": 0, "end": 120_000 }, "source_range": { "start": 0, "end": 120_000 },
                "audio": { "gain": curve("gain", &gain), "pan": curve("pan", &pan) }
            }] }] }
        })
        .to_string(),
    )
    .expect("project");
    let sources = Sources::at(RATE);
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, BLOCK).expect("renderer");
    let mut planes = vec![Vec::new(); 2];
    let mut start = 0;
    while start < i64::from(RATE) {
        let status = renderer
            .render(&snapshot, start, BLOCK, &sources, TransportState::Playing)
            .expect("render");
        assert!(status.is_complete(), "every source is supplied");
        for (channel, plane) in planes.iter_mut().enumerate() {
            plane.extend_from_slice(renderer.channel(channel));
        }
        start += i64::try_from(BLOCK).expect("small");
    }
    planes
}

#[cfg(test)]
mod tests {
    // Update these pins only with an intended change to audio output, never to make one
    // platform pass.
    const EXPECTED: u64 = 0x1550_6d42_6e7e_36e2;

    const EXPECTED_LOUDNESS: u64 = 0x078b_c676_bc76_f77c;

    const EXPECTED_STRETCH: u64 = 0xcd19_90c6_1b59_d71f;

    #[test]
    fn gain_and_pan_following_data_match_the_same_curves_as_keyframes() {
        for interpolation in ["hold", "linear"] {
            let bound = super::data_curves_render(interpolation, false);
            let keyframed = super::data_curves_render(interpolation, true);
            assert!(
                bound[0].iter().any(|sample| *sample != 0.0),
                "{interpolation}: audible"
            );
            for (channel, (bound, keyframed)) in bound.iter().zip(&keyframed).enumerate() {
                let first = bound
                    .iter()
                    .zip(keyframed)
                    .position(|(a, b)| a.to_bits() != b.to_bits());
                assert_eq!(
                    first, None,
                    "{interpolation}: channel {channel} differs first at that sample"
                );
            }
        }
    }

    #[test]
    fn the_stretched_mix_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::stretch_hash(),
            EXPECTED_STRETCH,
            "{:016x}",
            super::stretch_hash()
        );
    }

    const EXPECTED_TIME_MAPS: u64 = 0x0be4_6a89_9877_69ef;

    #[test]
    fn the_time_mapped_mix_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::time_map_hash(),
            EXPECTED_TIME_MAPS,
            "{:016x}",
            super::time_map_hash()
        );
    }

    #[test]
    fn the_loudness_pin_compares_a_loudness_range_and_a_short_term_maximum() {
        let [_, program] = super::loudness_reports();
        assert!(
            program.loudness_range_lu.is_some_and(|range| range > 1.0)
                && program.short_term_max_lufs.is_some(),
            "{program:?}"
        );
    }

    #[test]
    fn the_loudness_report_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::loudness_hash(),
            EXPECTED_LOUDNESS,
            "{:016x}",
            super::loudness_hash()
        );
    }

    const EXPECTED_WAVEFORM: u64 = 0x8213_35d4_9cce_921c;

    #[test]
    fn the_waveform_summary_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::waveform_hash(),
            EXPECTED_WAVEFORM,
            "{:016x}",
            super::waveform_hash()
        );
    }

    const EXPECTED_RESAMPLE: u64 = 0x7364_749d_ade4_cb96;

    #[test]
    fn the_resampled_source_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::resample_hash(),
            EXPECTED_RESAMPLE,
            "{:016x}",
            super::resample_hash()
        );
    }

    const EXPECTED_MONO: u64 = 0xdafb_39b8_0e1b_d675;

    #[test]
    fn the_mono_mix_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::mono_hash(),
            EXPECTED_MONO,
            "{:016x}",
            super::mono_hash()
        );
    }

    #[test]
    fn the_browser_fixture_is_the_native_fixed_mix() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../golden/audio_mix.json");
        let golden: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(path).expect("tests/golden/audio_mix.json"),
        )
        .expect("JSON");
        assert_eq!(
            golden,
            super::browser_fixture(),
            "regenerate with `cargo run -p alpha2-audio-determinism -- fixture > tests/golden/audio_mix.json`"
        );
        assert_eq!(golden["expected"], format!("{EXPECTED:016x}"));
        let project = alpha2_model::Project::from_json(&golden["project"].to_string())
            .expect("the fixture project loads");
        assert_eq!(project, super::project());
    }

    const EXPECTED_RATE_AND_BLOCKS: u64 = 0x3aec_1fd8_9672_9084;

    #[test]
    fn the_44_1_khz_mix_in_uneven_blocks_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::rate_and_blocks_hash(),
            EXPECTED_RATE_AND_BLOCKS,
            "{:016x}",
            super::rate_and_blocks_hash()
        );
    }

    #[test]
    fn uneven_blocks_mix_what_whole_blocks_do_at_either_rate() {
        use super::{BLOCK, NORMALIZATION_GAIN_DB, UNEVEN_BLOCKS, mix_hash, project_at};
        assert_eq!(
            super::rate_and_blocks_hash(),
            mix_hash(
                project_at(super::RATE_44K),
                2,
                &super::PLAYBACK_44K,
                NORMALIZATION_GAIN_DB,
                &[BLOCK],
            )
        );
        assert_eq!(
            super::render_hash(),
            mix_hash(
                project_at(super::RATE),
                2,
                &super::PLAYBACK,
                NORMALIZATION_GAIN_DB,
                &UNEVEN_BLOCKS,
            )
        );
    }

    #[test]
    fn the_fixed_mix_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::render_hash(),
            EXPECTED,
            "{:016x}",
            super::render_hash()
        );
    }

    const EXPECTED_BUS_MIX: u64 = 0x218c_687f_3413_18e9;

    #[test]
    fn the_bus_mix_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::bus_mix_hash(),
            EXPECTED_BUS_MIX,
            "{:016x}",
            super::bus_mix_hash()
        );
    }

    const EXPECTED_CURVED_MIX: u64 = 0x3a43_76d8_27ad_09cc;

    #[test]
    fn the_curved_mix_hashes_to_the_same_value_everywhere() {
        let project = super::curved_project();
        assert_eq!(project.validate(), Ok(()));
        assert_eq!(
            super::curved_mix_hash(),
            EXPECTED_CURVED_MIX,
            "{:016x}",
            super::curved_mix_hash()
        );
        let in_even_blocks = super::mix_hash(
            project,
            2,
            &super::PLAYBACK_44K,
            super::NORMALIZATION_GAIN_DB,
            &[super::BLOCK],
        );
        assert_eq!(
            in_even_blocks, EXPECTED_CURVED_MIX,
            "whatever the block schedule"
        );
    }

    const EXPECTED_MAPPED_MIX: u64 = 0x383c_6685_9c93_09ec;

    #[test]
    fn the_mapped_tracks_alone_hash_to_what_they_did_before_the_pitched_ones() {
        let hash = super::mapped_playback_hash(super::mapped_project());
        assert_eq!(hash, EXPECTED_MAPPED_MIX, "{hash:016x}");
    }

    const EXPECTED_MAPPED_AND_PITCHED_MIX: u64 = 0x017c_b8b4_4615_2941;

    #[test]
    fn the_mapped_and_pitched_mix_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::mapped_and_pitched_mix_hash(),
            EXPECTED_MAPPED_AND_PITCHED_MIX,
            "{:016x}",
            super::mapped_and_pitched_mix_hash()
        );
    }

    const EXPECTED_TIME_CURVES: u64 = 0x9244_377a_93c2_844c;

    #[test]
    fn the_time_curve_mix_hashes_to_the_same_value_everywhere() {
        assert_eq!(super::time_curve_project().validate(), Ok(()));
        assert_eq!(
            super::time_curve_hash(),
            EXPECTED_TIME_CURVES,
            "{:016x}",
            super::time_curve_hash()
        );
    }

    const EXPECTED_INTEGER_PCM: u64 = 0xbb2d_1edc_d441_debe;

    #[test]
    fn integer_pcm_bytes_hash_to_the_same_value_everywhere() {
        assert_eq!(
            super::integer_pcm_hash(),
            EXPECTED_INTEGER_PCM,
            "{:016x}",
            super::integer_pcm_hash()
        );
    }

    #[test]
    #[expect(clippy::float_cmp, reason = "a tie is exactly half a step")]
    fn the_pcm_edge_samples_round_ties_and_clip_at_both_widths() {
        let edges = super::pcm_edge_samples();
        let ties = |plane: &[f32], bits: u32| {
            let full_scale = f64::from(1_u32 << (bits - 1));
            plane
                .iter()
                .filter(|sample| (f64::from(**sample) * full_scale).fract().abs() == 0.5)
                .count()
        };
        assert!(ties(&edges[0], 16) > 60_000);
        assert!(ties(&edges[1], 24) > 40_000);
        for (plane, bits, limit) in [(&edges[0], 16, 32_767), (&edges[1], 24, 8_388_607)] {
            let stored = plane
                .iter()
                .map(|sample| alpha2_media::pcm_integer(*sample, bits))
                .collect::<Vec<_>>();
            assert_eq!(stored.iter().max(), Some(&limit));
            assert_eq!(stored.iter().min(), Some(&(-limit - 1)));
        }
        assert!(edges[0].iter().any(|sample| sample.abs() > 1.0));
    }

    const EXPECTED_TAPPED_BUS: u64 = 0xd127_2d05_546f_f71b;

    #[test]
    fn the_tapped_bus_hashes_to_the_same_value_everywhere() {
        assert_eq!(
            super::tapped_bus_hash(),
            EXPECTED_TAPPED_BUS,
            "{:016x}",
            super::tapped_bus_hash()
        );
    }

    #[test]
    fn the_bus_mix_hears_every_bus_and_none_of_the_unsoloed_track() {
        let mut project = super::bus_project();
        assert_eq!(project.validate(), Ok(()));
        let routed = super::mix_hash(
            project.clone(),
            2,
            &super::PLAYBACK_44K,
            super::NORMALIZATION_GAIN_DB,
            &[super::BLOCK],
        );
        assert_eq!(routed, super::bus_mix_hash(), "whatever the block schedule");
        project.timeline.tracks.pop();
        let without_the_spare = super::mix_hash(
            project.clone(),
            2,
            &super::PLAYBACK_44K,
            super::NORMALIZATION_GAIN_DB,
            &[super::BLOCK],
        );
        assert_eq!(without_the_spare, routed, "the unsoloed track is not heard");
        for bus in 0..3 {
            let mut muted = project.clone();
            muted.audio.buses[bus].muted = true;
            let hash = super::mix_hash(
                muted,
                2,
                &super::PLAYBACK_44K,
                super::NORMALIZATION_GAIN_DB,
                &[super::BLOCK],
            );
            assert_ne!(hash, routed, "bus {bus} is heard");
        }
    }

    #[test]
    fn the_browser_bus_fixture_is_the_native_bus_mix() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../golden/audio_bus_mix.json");
        let golden: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(path).expect("tests/golden/audio_bus_mix.json"),
        )
        .expect("JSON");
        assert_eq!(
            golden,
            super::browser_bus_fixture(),
            "regenerate with `cargo run -p alpha2-audio-determinism -- bus-fixture > tests/golden/audio_bus_mix.json`"
        );
        assert_eq!(golden["expected"], format!("{EXPECTED_BUS_MIX:016x}"));
        let project = alpha2_model::Project::from_json(&golden["project"].to_string())
            .expect("the fixture project loads");
        assert_eq!(project, super::bus_project());
    }
}
