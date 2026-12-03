//! Standalone benchmark for the timeline audio mixer. Prints one line per case; times are
//! recorded, never gated. An argument (`mix`, `remap`, `seek`, `routed`, `tapped`, `band`,
//! `nudge`, `hold`, or a full case name) filters the cases by substring.

use std::{hint::black_box, time::Instant};

use alpha2_audio::TransportState;
use alpha2_engine::{AudioContinuity, AudioRenderer, AudioTap, EngineProject, TapPoint};

#[path = "support/audio.rs"]
mod audio;

use alpha2_model::{AudioNodeRef, CubicBezier, Interpolation, ValueBezier};
use alpha2_time::TICKS_PER_SECOND;
use audio::{
    ROUTED_TRACKS, Remap, SECONDS, Sine, automated, banded, lengthened, project, remapped, retimed,
    routed, staggered,
};

fn main() {
    let only = std::env::args().skip(1).find(|arg| !arg.starts_with("--"));
    let runs = |name: &str| only.as_deref().is_none_or(|only| name.contains(only));
    if runs("audio_mix") {
        mix_cases();
    }
    if runs("audio_remap") {
        for remap in [
            Remap::Bent,
            Remap::Weighted,
            Remap::Looped,
            Remap::RepeatingLine,
            Remap::ForwardKept,
            Remap::BentKept,
        ] {
            for block in [4_096, 128] {
                run_remapped(remap, block);
            }
        }
    }
    if runs("audio_idle") {
        for effects in [false, true] {
            for block in [4_096, 128] {
                for tracks in [4, 64] {
                    idle(tracks, effects, block);
                }
            }
        }
    }
    if runs("audio_seek") {
        for (clips, effects, one_reverb) in [
            (16, false, false),
            (16, false, true),
            (16, true, false),
            (64, true, false),
        ] {
            seek(clips, effects, one_reverb);
        }
    }
    if runs("audio_routed") {
        for buses in [false, true] {
            routed_case(buses);
        }
    }
    if runs("audio_tapped") {
        for (taps, levels) in [(0, false), (8, false), (0, true), (8, true)] {
            tapped_case(taps, levels);
        }
    }
    if runs("audio_band") {
        for swept in [false, true] {
            band_case(swept);
        }
    }
    if runs("audio_nudge") {
        for clips in [16, 64] {
            for block in [4_096, 1_024] {
                for preview in [false, true] {
                    nudge(clips, block, preview);
                }
            }
        }
    }
    for clips in [16, 64] {
        for effects in [false, true] {
            for hold in [false, true] {
                let name = format!(
                    "audio_hold_{}_{clips}_{}",
                    if hold { "on" } else { "off" },
                    if effects { "fx" } else { "dry" }
                );
                if runs(&name) {
                    held(clips, effects, hold);
                }
            }
        }
    }
}

fn mix_cases() {
    for clips in [16, 64] {
        for rate in [48_000, 44_100] {
            for effects in [false, true] {
                for block in [4_096, 128] {
                    run(clips, rate, effects, block, None);
                }
            }
        }
    }
    for retime in [0, 1] {
        for block in [4_096, 128] {
            run(16, 48_000, false, block, Some(retime));
        }
    }
    for (name, curve, period) in [
        ("linear", Interpolation::Linear, None),
        (
            "bezier",
            Interpolation::CubicBezier(CubicBezier::new(0.25, 0.1, 0.25, 1.0)),
            None,
        ),
        (
            "value_curve",
            Interpolation::ValueBezier(ValueBezier::weighted(0.25, 0.075, 0.25, 0.0)),
            None,
        ),
        (
            "repeat",
            Interpolation::Linear,
            Some(TICKS_PER_SECOND / 100),
        ),
    ] {
        for block in [4_096, 128] {
            run_automated(16, block, name, &curve, period);
        }
    }
}

/// Repeated one-sample nudges, with uninterrupted playback timed as the baseline. `preview`
/// selects [`AudioContinuity::ContinueSmallGaps`].
fn nudge(clips: usize, block: usize, preview: bool) {
    const RATE: u32 = 48_000;
    const SECONDS_LONG: i64 = 40;
    const NUDGES: usize = 8;
    let project = lengthened(project(clips, RATE, true), SECONDS_LONG);
    let snapshot = EngineProject::new(project).expect("valid project");
    let provider = Sine::lasting(RATE, SECONDS_LONG + 1);
    let mut renderer = AudioRenderer::new(&snapshot, 2, block).expect("renderer");
    if preview {
        renderer.set_continuity(AudioContinuity::ContinueSmallGaps);
    }
    let frames = i64::try_from(block).expect("small");
    let mut start = 30 * i64::from(RATE);
    renderer
        .render(&snapshot, start, block, &provider, TransportState::Playing)
        .expect("render");
    let mut timed = |step: i64| {
        let started = Instant::now();
        for _ in 0..NUDGES {
            start += frames + step;
            let status = renderer
                .render(&snapshot, start, block, &provider, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            black_box(renderer.channel(0));
        }
        #[allow(clippy::cast_precision_loss)]
        let each = started.elapsed().as_secs_f64() / NUDGES as f64;
        each
    };
    let per_nudge = timed(1);
    let per_block = timed(0);
    #[allow(clippy::cast_precision_loss)]
    let history = renderer.required_history_samples() as f64 / f64::from(RATE);
    println!(
        "audio_nudge clips={clips} rate={RATE} effects=on block={block} policy={} \
         history_s={history:.2} ms_per_nudge={:.3} ms_per_block={:.3}",
        if preview {
            "continue-small-gaps"
        } else {
            "exact"
        },
        per_nudge * 1e3,
        per_block * 1e3,
    );
}

/// Playback and seeks with or without [`AudioRenderer::set_hold_incomplete_blocks`].
fn held(clips: usize, effects: bool, hold: bool) {
    const RATE: u32 = 48_000;
    const BLOCK: usize = 4_096;
    const SECONDS_LONG: i64 = 40;
    const SEEKS: usize = 8;
    let snapshot = EngineProject::new(lengthened(project(clips, RATE, effects), SECONDS_LONG))
        .expect("valid project");
    let provider = Sine::lasting(RATE, SECONDS_LONG + 1);
    let mut renderer = AudioRenderer::new(&snapshot, 2, BLOCK).expect("renderer");
    renderer.set_hold_incomplete_blocks(hold);
    let mut render = |start: i64| {
        let status = renderer
            .render(&snapshot, start, BLOCK, &provider, TransportState::Playing)
            .expect("render");
        assert!(status.is_complete(), "every source is supplied");
        black_box(renderer.channel(0));
    };
    let blocks = usize::try_from(SECONDS).expect("small") * RATE as usize / BLOCK;
    let frames = i64::try_from(BLOCK).expect("small");
    let mut per_block = 0.0;
    for _ in 0..2 {
        let started = Instant::now();
        for index in 0..blocks {
            render(i64::try_from(index).expect("small") * frames);
        }
        #[allow(clippy::cast_precision_loss)]
        let each = started.elapsed().as_secs_f64() / blocks as f64;
        per_block = each;
    }
    let rate = i64::from(RATE);
    let targets = [30 * rate, 35 * rate];
    render(targets[1]);
    let started = Instant::now();
    for index in 0..SEEKS {
        render(targets[index % 2]);
    }
    #[allow(clippy::cast_precision_loss)]
    let per_seek = started.elapsed().as_secs_f64() / SEEKS as f64;
    println!(
        "audio_hold clips={clips} rate={RATE} effects={} block={BLOCK} hold={} \
         us_per_block={:.2} ms_per_seek={:.2}",
        if effects { "on" } else { "off" },
        if hold { "on" } else { "off" },
        per_block * 1e6,
        per_seek * 1e3,
    );
}

fn routed_case(buses: bool) {
    const RATE: u32 = 48_000;
    const BLOCK: usize = 1_024;
    const SECONDS_LONG: i64 = 40;
    const SEEKS: usize = 8;
    let snapshot =
        EngineProject::new(lengthened(routed(RATE, buses), SECONDS_LONG)).expect("valid project");
    let provider = Sine::lasting(RATE, SECONDS_LONG + 1);
    let mut renderer = AudioRenderer::new(&snapshot, 2, BLOCK).expect("renderer");
    let mut render = |start: i64| {
        let status = renderer
            .render(&snapshot, start, BLOCK, &provider, TransportState::Playing)
            .expect("render");
        assert!(status.is_complete(), "every source is supplied");
        black_box(renderer.channel(0));
    };
    let blocks = usize::try_from(SECONDS).expect("small") * RATE as usize / BLOCK;
    let frames = i64::try_from(BLOCK).expect("small");
    let mut per_block = 0.0;
    for _ in 0..2 {
        let started = Instant::now();
        for index in 0..blocks {
            render(i64::try_from(index).expect("small") * frames);
        }
        #[expect(clippy::cast_precision_loss, reason = "a count of blocks")]
        let each = started.elapsed().as_secs_f64() / blocks as f64;
        per_block = each;
    }
    let rate = i64::from(RATE);
    let targets = [30 * rate, 35 * rate];
    render(targets[1]);
    let started = Instant::now();
    for index in 0..SEEKS {
        render(targets[index % 2]);
    }
    #[expect(clippy::cast_precision_loss, reason = "a count of seeks")]
    let per_seek = started.elapsed().as_secs_f64() / SEEKS as f64;
    #[expect(clippy::cast_precision_loss, reason = "a count of samples")]
    let history = renderer.required_history_samples() as f64 / f64::from(RATE);
    #[expect(clippy::cast_precision_loss, reason = "a block length")]
    let realtime = BLOCK as f64 / f64::from(RATE) / per_block;
    println!(
        "audio_routed tracks={ROUTED_TRACKS} buses={} rate={RATE} block={BLOCK} \
         history_s={history:.2} us_per_block={:.2} realtime_x={realtime:.1} ms_per_seek={:.2}",
        if buses { 8 } else { 0 },
        per_block * 1e6,
        per_seek * 1e3,
    );
}

/// Seeks that each replay the full settling history. With `one_reverb`, only the first track
/// carries a long reverb.
fn seek(clips: usize, effects: bool, one_reverb: bool) {
    const RATE: u32 = 48_000;
    const BLOCK: usize = 4_096;
    const SECONDS_LONG: i64 = 40;
    const SEEKS: usize = 8;
    let mut project = lengthened(project(clips, RATE, effects), SECONDS_LONG);
    if one_reverb {
        project.timeline.tracks[0]
            .audio
            .effects
            .push(alpha2_model::AudioEffect::Reverb {
                room_size: 0.8,
                damping: 0.3,
                mix: 0.3.into(),
            });
    }
    let snapshot = EngineProject::new(project).expect("valid project");
    let provider = Sine::lasting(RATE, SECONDS_LONG + 1);
    let mut renderer = AudioRenderer::new(&snapshot, 2, BLOCK).expect("renderer");
    let rate = i64::from(RATE);
    let targets = [30 * rate, 35 * rate];
    renderer
        .render(
            &snapshot,
            targets[1],
            BLOCK,
            &provider,
            TransportState::Playing,
        )
        .expect("render");
    let started = Instant::now();
    for index in 0..SEEKS {
        let status = renderer
            .render(
                &snapshot,
                targets[index % 2],
                BLOCK,
                &provider,
                TransportState::Playing,
            )
            .expect("render");
        assert!(status.is_complete(), "every source is supplied");
        black_box(renderer.channel(0));
    }
    #[allow(clippy::cast_precision_loss)]
    let per_seek = started.elapsed().as_secs_f64() / SEEKS as f64;
    #[allow(clippy::cast_precision_loss)]
    let history = renderer.required_history_samples() as f64 / f64::from(RATE);
    println!(
        "audio_seek clips={clips} rate={RATE} effects={} block={BLOCK} \
         history_s={history:.2} ms_per_seek={:.2}",
        match (effects, one_reverb) {
            (true, _) => "on",
            (false, true) => "one-reverb",
            (false, false) => "off",
        },
        per_seek * 1e3,
    );
}

/// With `retime`, every clip plays at 1.25 with that many ticks more of
/// source ([`retimed`]).
fn run(clips: usize, rate: u32, effects: bool, block: usize, retime: Option<i64>) {
    let mut project = project(clips, rate, effects);
    if let Some(extra_ticks) = retime {
        project = retimed(project, extra_ticks);
    }
    let snapshot = EngineProject::new(project).expect("valid project");
    let provider = Sine::new(rate);
    let mut renderer = AudioRenderer::new(&snapshot, 2, block).expect("renderer");
    let total = usize::try_from(SECONDS).expect("small") * rate as usize;
    let blocks = total / block;
    for pass in 0..2 {
        renderer.reset();
        let started = Instant::now();
        for index in 0..blocks {
            let start = i64::try_from(index * block).expect("small");
            let status = renderer
                .render(&snapshot, start, block, &provider, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            black_box(renderer.channel(0));
        }
        if pass == 1 {
            let elapsed = started.elapsed();
            #[allow(clippy::cast_precision_loss)]
            let per_block = elapsed.as_secs_f64() / blocks as f64;
            #[allow(clippy::cast_precision_loss)]
            let realtime = per_block / (block as f64 / f64::from(rate)) * 100.0;
            println!(
                "audio_mix clips={clips} rate={rate} effects={} block={block} speed={} \
                 us_per_block={:.2} realtime_pct={realtime:.3}",
                if effects { "on" } else { "off" },
                match retime {
                    None => "1",
                    Some(0) => "1.25",
                    Some(_) => "1.25+1tick",
                },
                per_block * 1e6,
            );
        }
    }
}

fn run_remapped(remap: Remap, block: usize) {
    let (clips, rate) = (16, 48_000);
    let snapshot =
        EngineProject::new(remapped(project(clips, rate, false), remap)).expect("valid project");
    let provider = Sine::lasting(rate, SECONDS * 2);
    let mut renderer = AudioRenderer::new(&snapshot, 2, block).expect("renderer");
    let total = usize::try_from(SECONDS).expect("small") * rate as usize;
    let blocks = total / block;
    for pass in 0..2 {
        renderer.reset();
        let started = Instant::now();
        for index in 0..blocks {
            let start = i64::try_from(index * block).expect("small");
            let status = renderer
                .render(&snapshot, start, block, &provider, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            black_box(renderer.channel(0));
        }
        if pass == 1 {
            #[allow(clippy::cast_precision_loss)]
            let per_block = started.elapsed().as_secs_f64() / blocks as f64;
            #[allow(clippy::cast_precision_loss)]
            let realtime = per_block / (block as f64 / f64::from(rate)) * 100.0;
            println!(
                "audio_remap clips={clips} rate={rate} block={block} remap={remap:?} \
                 us_per_block={:.2} realtime_pct={realtime:.3}",
                per_block * 1e6,
            );
        }
    }
}

fn tapped_case(taps: usize, levels: bool) {
    const RATE: u32 = 48_000;
    const BLOCK: usize = 1_024;
    let project = routed(RATE, true);
    let tapped: Vec<AudioTap> = project
        .audio
        .buses
        .iter()
        .map(|bus| AudioNodeRef::Bus(bus.id.clone()))
        .zip(
            [TapPoint::PostFader, TapPoint::PreFader]
                .into_iter()
                .cycle(),
        )
        .take(taps)
        .map(|(node, point)| AudioTap { node, point })
        .collect();
    assert_eq!(tapped.len(), taps, "the routed project has that many buses");
    let snapshot = EngineProject::new(project).expect("valid project");
    let provider = Sine::new(RATE);
    let mut renderer = AudioRenderer::with_taps(&snapshot, 2, BLOCK, &tapped).expect("renderer");
    renderer.set_levels(levels);
    let blocks = usize::try_from(SECONDS).expect("small") * RATE as usize / BLOCK;
    for pass in 0..2 {
        renderer.reset();
        let started = Instant::now();
        for index in 0..blocks {
            let start = i64::try_from(index * BLOCK).expect("small");
            let status = renderer
                .render(&snapshot, start, BLOCK, &provider, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            black_box(renderer.channel(0));
            black_box(renderer.levels());
        }
        if pass == 1 {
            #[expect(clippy::cast_precision_loss, reason = "a count of blocks")]
            let per_block = started.elapsed().as_secs_f64() / blocks as f64;
            println!(
                "audio_tapped tracks={ROUTED_TRACKS} buses=8 rate={RATE} block={BLOCK} taps={taps} \
                 levels={} us_per_block={:.2}",
                if levels { "on" } else { "off" },
                per_block * 1e6,
            );
        }
    }
}

fn band_case(swept: bool) {
    const CLIPS: usize = 16;
    const BLOCK: usize = 1_024;
    let rate = 48_000;
    let snapshot =
        EngineProject::new(banded(project(CLIPS, rate, false), swept)).expect("valid project");
    let provider = Sine::new(rate);
    let mut renderer = AudioRenderer::new(&snapshot, 2, BLOCK).expect("renderer");
    let total = usize::try_from(SECONDS).expect("small") * rate as usize;
    let blocks = total / BLOCK;
    for pass in 0..2 {
        renderer.reset();
        let started = Instant::now();
        for index in 0..blocks {
            let start = i64::try_from(index * BLOCK).expect("small");
            let status = renderer
                .render(&snapshot, start, BLOCK, &provider, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            black_box(renderer.channel(0));
        }
        if pass == 1 {
            #[expect(clippy::cast_precision_loss, reason = "a count of blocks")]
            let per_block = started.elapsed().as_secs_f64() / blocks as f64;
            println!(
                "audio_band clips={CLIPS} rate={rate} block={BLOCK} band={} us_per_block={:.2}",
                if swept { "swept" } else { "constant" },
                per_block * 1e6,
            );
        }
    }
}

fn run_automated(
    clips: usize,
    block: usize,
    name: &str,
    curve: &Interpolation,
    period: Option<i64>,
) {
    let rate = 48_000;
    let snapshot = EngineProject::new(automated(project(clips, rate, false), curve, period))
        .expect("valid project");
    let provider = Sine::new(rate);
    let mut renderer = AudioRenderer::new(&snapshot, 2, block).expect("renderer");
    let total = usize::try_from(SECONDS).expect("small") * rate as usize;
    let blocks = total / block;
    for pass in 0..2 {
        renderer.reset();
        let started = Instant::now();
        for index in 0..blocks {
            let start = i64::try_from(index * block).expect("small");
            let status = renderer
                .render(&snapshot, start, block, &provider, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            black_box(renderer.channel(0));
        }
        if pass == 1 {
            #[allow(clippy::cast_precision_loss)]
            let per_block = started.elapsed().as_secs_f64() / blocks as f64;
            #[allow(clippy::cast_precision_loss)]
            let realtime = per_block / (block as f64 / f64::from(rate)) * 100.0;
            println!(
                "audio_mix clips={clips} rate={rate} effects=off block={block} automation={name} \
                 us_per_block={:.2} realtime_pct={realtime:.3}",
                per_block * 1e6,
            );
        }
    }
}

/// Many tracks with only 4 sounding at a time ([`staggered`]); idle buses should cost almost
/// nothing.
fn idle(tracks: usize, effects: bool, block: usize) {
    const ACTIVE: usize = 4;
    let rate = 48_000;
    let snapshot = EngineProject::new(staggered(project(tracks, rate, effects), ACTIVE))
        .expect("valid project");
    let provider = Sine::new(rate);
    let mut renderer = AudioRenderer::new(&snapshot, 2, block).expect("renderer");
    let total = usize::try_from(SECONDS).expect("small") * rate as usize;
    let blocks = total / block;
    for pass in 0..2 {
        renderer.reset();
        let started = Instant::now();
        for index in 0..blocks {
            let start = i64::try_from(index * block).expect("small");
            let status = renderer
                .render(&snapshot, start, block, &provider, TransportState::Playing)
                .expect("render");
            assert!(status.is_complete(), "every source is supplied");
            black_box(renderer.channel(0));
        }
        if pass == 1 {
            #[allow(clippy::cast_precision_loss)]
            let per_block = started.elapsed().as_secs_f64() / blocks as f64;
            println!(
                "audio_idle tracks={tracks} active={ACTIVE} rate={rate} effects={} block={block} \
                 us_per_block={:.2}",
                if effects { "on" } else { "off" },
                per_block * 1e6,
            );
        }
    }
}
