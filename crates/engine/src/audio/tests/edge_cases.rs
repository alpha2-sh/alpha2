//! Extreme positions, unsupported layouts, and fades at the end of the document's time range.

use super::*;

#[test]
fn extreme_positions_return_errors_instead_of_overflowing() {
    // Any i64 can arrive from the JavaScript binding; overflow must not panic. A clip ends at
    // the latest time a document holds.
    let end = alpha2_time::MAX_SERIALIZED_TICKS;
    let late = end - MediaTime::from_seconds(1).ticks();
    for rate in [8_000, RATE, 96_000] {
        let mut project = project(
            vec![track(
                "a1",
                vec![
                    audio_clip("c1", "tone", 0, 1_000),
                    audio_clip("c2", "tone", late, end),
                ],
            )],
            vec!["tone"],
        );
        project.settings = ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), rate)
            .expect("settings");
        let snapshot = EngineProject::new(project).expect("valid project");
        let mut renderer = AudioRenderer::new(&snapshot, 2, 64).expect("renderer");
        let fixture = Fixture::new(vec![("tone", 0.5, 2)]);
        let last_sample = sample_floor(end, rate);
        for start in [
            4_000_000_000_000_000_000,
            last_sample - 64,
            last_sample - 32,
            last_sample,
            i64::MAX - 64,
            i64::MAX,
        ] {
            let _ = renderer.render(&snapshot, start, 64, &fixture, TransportState::Playing);
        }
    }
    let project = project(vec![track("a1", Vec::new())], Vec::new());
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 64).expect("renderer");
    assert_eq!(
        renderer
            .render(
                &snapshot,
                4_000_000_000_000_000_000,
                64,
                &Fixture::new(Vec::new()),
                TransportState::Playing
            )
            .err(),
        Some(EngineError::InvalidAudioConfiguration),
        "a start whose timeline position does not fit in ticks"
    );
}

#[test]
fn renderer_rejects_unsupported_layouts_and_blocks() {
    let seconds = MediaTime::from_seconds(1).ticks();
    let project = project(
        vec![track("a1", vec![audio_clip("c1", "tone", 0, seconds)])],
        vec!["tone"],
    );
    let snapshot = EngineProject::new(project).expect("valid project");
    assert_eq!(
        AudioRenderer::new(&snapshot, 3, 512).err(),
        Some(EngineError::InvalidAudioConfiguration)
    );
    assert_eq!(
        AudioRenderer::new(&snapshot, 2, MAX_AUDIO_BLOCK + 1).err(),
        Some(EngineError::InvalidAudioConfiguration)
    );
    let mut renderer = AudioRenderer::new(&snapshot, 2, 128).expect("renderer");
    let fixture = Fixture::new(vec![("tone", 1.0, 2)]);
    assert_eq!(
        renderer
            .render(&snapshot, -1, 64, &fixture, TransportState::Playing)
            .err(),
        Some(EngineError::InvalidAudioConfiguration)
    );
    assert_eq!(
        renderer
            .render(&snapshot, 0, 129, &fixture, TransportState::Playing)
            .err(),
        Some(EngineError::InvalidAudioConfiguration)
    );
}

#[test]
fn a_fade_near_the_end_of_the_time_range_does_not_overflow() {
    // Pre-roll can read before a latent clip's start; fade arithmetic must not overflow.
    let latest = alpha2_time::MAX_SERIALIZED_TICKS;
    let mut clip = audio_clip("c1", "tone", 0, latest);
    clip.source_range = TimeRange::new(MediaTime(0), MediaTime(120_000)).expect("range");
    clip.audio.fade_in = MediaTime(120_000);
    clip.audio.effects = vec![lookahead()];
    let mut faded_out = audio_clip("c2", "tone", 0, latest - 600);
    faded_out.source_range = TimeRange::new(MediaTime(0), MediaTime(120_000)).expect("range");
    faded_out.audio.fade_in = MediaTime(120_000);
    faded_out.audio.fade_out = MediaTime(120_000);
    faded_out.audio.effects = vec![lookahead()];
    let project = project(
        vec![track("a1", vec![clip]), track("a2", vec![faded_out])],
        vec!["tone"],
    );
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 4_096).expect("renderer");
    let fixture = Fixture::new(vec![("tone", 0.5, 2)]);
    let status = renderer
        .render(&snapshot, 0, 4_096, &fixture, TransportState::Playing)
        .expect("render");
    assert!(status.is_complete());
}

#[test]
fn one_broken_sample_does_not_duck_the_mix() {
    let rate = RATE as usize;
    let level = |samples: &[f32]| {
        let energy: f64 = samples.iter().map(|value| f64::from(value * value)).sum();
        #[allow(clippy::cast_precision_loss)]
        let mean = energy / samples.len() as f64;
        10.0 * libm::log10(mean + 1e-12)
    };
    for (speed, preserve_pitch) in [(2, false), (3, false), (3, true)] {
        let mut clip = mapped_clip(
            &TimeMap::Forward,
            2 * TICKS_PER_SECOND,
            speed * TICKS_PER_SECOND,
        );
        clip.audio.preserve_pitch = preserve_pitch;
        let mut base = project(vec![track("a1", vec![clip])], vec!["tone"]);
        base.audio.limiter = Some(Limiter {
            threshold: 0.9,
            release_ms: 200.0,
        });
        let snapshot = EngineProject::new(base).expect("valid project");
        let render = |broken: Option<f32>| {
            let mut source = Sine::new(0.25, 4);
            if let Some(broken) = broken {
                for plane in &mut source.0[0].1.channels {
                    plane[rate / 2] = broken;
                }
            }
            render_all(&snapshot, &source, 2 * rate, 512)
        };
        let clean = render(None);
        for broken in [1e30, -2_000.0, f32::NAN, f32::INFINITY] {
            let output = render(Some(broken));
            let peak = output
                .iter()
                .fold(0.0_f32, |peak, value| peak.max(value.abs()));
            assert!(peak < 0.5, "{speed}/2, {broken}: {peak}");
            let after = rate / 2 + rate / 100..2 * rate - rate / 10;
            let lost = level(&clean[after.clone()]) - level(&output[after]);
            assert!(lost.abs() < 1.0, "{speed}/2, {broken}: {lost} dB lower");
        }
        let output = render(Some(999.0));
        let peak = output
            .iter()
            .fold(0.0_f32, |peak, value| peak.max(value.abs()));
        assert!(peak > 0.7, "a loud sample is sound: {peak}");
    }
}
