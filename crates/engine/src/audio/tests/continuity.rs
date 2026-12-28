//! Exact and preview renderers, continuing a render, and what restarts from fresh state.

use super::*;

fn fresh_block(
    snapshot: &EngineProject,
    provider: &dyn AudioBlockProvider,
    start: i64,
) -> Vec<f32> {
    render_steps(snapshot, provider, AudioContinuity::Exact, &[start], 512)
        .pop()
        .expect("one block")
        .0
}

#[test]
fn an_exact_renderer_mixes_any_step_as_a_fresh_renderer_does() {
    let rate = i64::from(RATE_LOW);
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let snapshot = settling_project();
    assert_eq!(
        AudioRenderer::new(&snapshot, 2, 512)
            .expect("renderer")
            .continuity(),
        AudioContinuity::Exact
    );
    let at = 12 * rate;
    for step in [1, -1, -512, 513] {
        let steps = render_steps(
            &snapshot,
            &whole,
            AudioContinuity::Exact,
            &[at - 512, at + step],
            512,
        );
        assert!(steps[1].1 > 1, "step {step} replays");
        let fresh = fresh_block(&snapshot, &whole, at + step);
        assert!(
            steps[1]
                .0
                .iter()
                .map(|value| value.to_bits())
                .eq(fresh.iter().map(|value| value.to_bits())),
            "step {step} mixes what a fresh renderer does"
        );
    }
}

#[test]
fn a_preview_renderer_continues_a_step_of_a_block_or_less_without_replaying() {
    let rate = i64::from(RATE_LOW);
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let snapshot = settling_project();
    let at = 12 * rate;
    let lookahead = i64::from(
        AudioRenderer::new(&snapshot, 2, 512)
            .expect("renderer")
            .required_lookahead_samples(),
    );
    for step in [1, -1, 512, -512] {
        let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        renderer.set_continuity(AudioContinuity::ContinueSmallGaps);
        renderer
            .render(&snapshot, at - 512, 512, &whole, TransportState::Playing)
            .expect("render");
        let needs = renderer
            .audio_needs(&snapshot, at + step, 512)
            .expect("needs");
        let earliest = needs
            .iter()
            .map(|need| need.source_range.start().ticks())
            .min()
            .expect("heard");
        assert!(
            earliest >= ticks_at(at + step - 1, RATE_LOW),
            "step {step} reads from tick {earliest}"
        );
        let latest = needs
            .iter()
            .map(|need| need.source_range.end().ticks())
            .max()
            .expect("heard");
        assert!(latest <= ticks_at(at + step + 512 + lookahead + 1, RATE_LOW));
        let (first, end) = needed_samples(&needs, RATE_LOW);
        let before = renderer.blocks_mixed;
        let status = renderer
            .render(
                &snapshot,
                at + step,
                512,
                &low_rate_window(&sources, first, end),
                TransportState::Playing,
            )
            .expect("render");
        assert!(status.is_complete(), "step {step}");
        assert_eq!(
            renderer.blocks_mixed - before,
            1,
            "step {step} replays nothing"
        );
        assert_ne!(
            renderer.channel(0)[..512].to_vec(),
            fresh_block(&snapshot, &whole, at + step),
            "step {step}"
        );
    }
    for step in [513, -513] {
        let steps = render_steps(
            &snapshot,
            &whole,
            AudioContinuity::ContinueSmallGaps,
            &[at - 512, at + step],
            512,
        );
        assert!(steps[1].1 > 1, "step {step} replays");
        assert_eq!(
            steps[1].0,
            fresh_block(&snapshot, &whole, at + step),
            "step {step}"
        );
    }
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    renderer.set_continuity(AudioContinuity::ContinueSmallGaps);
    renderer
        .render(&snapshot, at - 512, 512, &whole, TransportState::Playing)
        .expect("render");
    renderer.reset();
    renderer
        .render(&snapshot, at, 512, &whole, TransportState::Playing)
        .expect("render");
    assert_eq!(
        renderer.channel(0)[..512],
        fresh_block(&snapshot, &whole, at)[..]
    );
}

#[test]
fn a_clip_effect_carries_its_tail_across_a_small_step() {
    let seconds = MediaTime::from_seconds(1).ticks();
    let mut clip = audio_clip("c1", "tone", 0, seconds);
    clip.audio.effects = vec![alpha2_model::AudioEffect::Reverb {
        room_size: 0.8,
        damping: 0.2,
        mix: 1.0.into(),
    }];
    let snapshot = rate_project(RATE, vec![clip]);
    let impulse = impulse_at(0, RATE as usize);
    let uninterrupted = render_steps(
        &snapshot,
        &impulse,
        AudioContinuity::Exact,
        &[0, 512, 1_024, 1_536, 2_048, 2_560, 3_072],
        512,
    );
    for step in [1, -1, 300, -512] {
        let stepped = render_steps(
            &snapshot,
            &impulse,
            AudioContinuity::ContinueSmallGaps,
            &[0, 512, 1_024, 1_536, 2_048, 2_560 + step],
            512,
        );
        let tail = &stepped[5];
        assert_eq!(tail.1, 1, "step {step} replays nothing");
        assert!(
            tail.0.iter().any(|value| value.abs() > 1e-4),
            "step {step}: the tail plays on"
        );
        assert_eq!(tail.0, uninterrupted[5].0, "step {step}");
    }
    let sought = fresh_block(&snapshot, &impulse, 2_561);
    assert_ne!(sought, uninterrupted[5].0);
}

#[test]
fn a_preview_renderer_mixes_the_same_bits_for_the_same_calls() {
    let rate = i64::from(RATE_LOW);
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let snapshot = settling_project();
    let starts = [
        11 * rate,
        11 * rate + 512,
        11 * rate + 1_025,
        11 * rate + 1_400,
        11 * rate + 1_400,
        11 * rate + 1_911,
        12 * rate + 3,
    ];
    let first = render_steps(
        &snapshot,
        &whole,
        AudioContinuity::ContinueSmallGaps,
        &starts,
        512,
    );
    let second = render_steps(
        &snapshot,
        &whole,
        AudioContinuity::ContinueSmallGaps,
        &starts,
        512,
    );
    for ((a, a_blocks), (b, b_blocks)) in first.iter().zip(&second) {
        assert_eq!(a_blocks, b_blocks);
        assert!(
            a.iter()
                .map(|value| value.to_bits())
                .eq(b.iter().map(|value| value.to_bits()))
        );
    }
}

#[test]
fn choosing_another_continuity_resets_the_renderer() {
    let rate = i64::from(RATE_LOW);
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let snapshot = settling_project();
    let at = 12 * rate;
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    renderer.set_continuity(AudioContinuity::ContinueSmallGaps);
    renderer
        .render(&snapshot, at - 513, 512, &whole, TransportState::Playing)
        .expect("render");
    renderer
        .render(&snapshot, at - 512, 512, &whole, TransportState::Playing)
        .expect("continue");
    renderer.set_continuity(AudioContinuity::Exact);
    renderer
        .render(&snapshot, at, 512, &whole, TransportState::Playing)
        .expect("render");
    assert_eq!(
        renderer.channel(0)[..512],
        fresh_block(&snapshot, &whole, at)[..]
    );
    renderer.set_continuity(AudioContinuity::Exact);
    let before = renderer.blocks_mixed;
    renderer
        .render(&snapshot, at + 512, 512, &whole, TransportState::Playing)
        .expect("render");
    assert_eq!(renderer.blocks_mixed - before, 1);
}

#[test]
fn a_snapshot_in_another_order_still_mixes_by_track_and_clip_identity() {
    // Distinct pans, gains and a clip EQ, so a clip routed to the wrong bus or chain shows up.
    let seconds = MediaTime::from_seconds(1).ticks();
    let mut first = track("a1", vec![audio_clip("c1", "tone", 0, seconds)]);
    first.audio.pan = Animated::Constant { value: -0.7 };
    first.clips[0].audio.effects = vec![alpha2_model::AudioEffect::Eq {
        bands: vec![alpha2_model::EqBand {
            kind: alpha2_model::EqBandKind::LowPass,
            frequency_hz: 500.0.into(),
            q: 0.7.into(),
            gain_db: 0.0.into(),
        }],
    }];
    let mut second = track(
        "a2",
        vec![
            audio_clip("c2", "voice", 0, seconds / 2),
            audio_clip("c3", "tone", seconds / 4, seconds),
        ],
    );
    second.audio.gain = Animated::Constant { value: 0.4 };
    second.audio.pan = Animated::Constant { value: 0.9 };
    let built = project(vec![first, second], vec!["tone", "voice"]);
    let mut reordered = built.clone();
    reordered.timeline.tracks.reverse();
    reordered.timeline.tracks[0].clips.reverse();
    let fixture = Fixture::new(vec![("tone", 0.5, 2), ("voice", -0.25, 1)]);

    let snapshot = EngineProject::new(built).expect("valid project");
    let other = EngineProject::new(reordered).expect("valid project");
    let mut own = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let mut foreign = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    for start in (0..24_000).step_by(512) {
        own.render(&snapshot, start, 512, &fixture, TransportState::Playing)
            .expect("render");
        foreign
            .render(&other, start, 512, &fixture, TransportState::Playing)
            .expect("render");
        for channel in 0..2 {
            let bits = |renderer: &AudioRenderer| {
                renderer.channel(channel)[..512]
                    .iter()
                    .map(|sample| sample.to_bits())
                    .collect::<Vec<_>>()
            };
            assert_eq!(bits(&foreign), bits(&own), "block at {start}");
        }
    }
}

#[test]
fn no_sample_inside_a_clip_is_dropped_at_a_block_boundary() {
    for rate in [44_100, 48_000, 96_000] {
        let seconds = MediaTime::from_seconds(1).ticks();
        let snapshot = rate_project(rate, vec![audio_clip("c1", "tone", 0, seconds)]);
        let provider = Plane(AudioBlock {
            start_sample: 0,
            sample_rate: rate,
            speakers: alpha2_media::SpeakerLayout::STEREO,
            channels: vec![vec![0.5; rate as usize + 8]; 2],
        });
        for block in [4_096, 128, 37] {
            let output = render_all(&snapshot, &provider, rate as usize, block);
            let zeros = output.iter().filter(|sample| **sample == 0.0).count();
            assert_eq!(zeros, 0, "{rate} Hz in blocks of {block}");
        }
    }
}

#[test]
fn a_render_that_does_not_continue_the_last_starts_from_fresh_state() {
    let seconds = MediaTime::from_seconds(2).ticks();
    let mut project = project(
        vec![track("a1", vec![audio_clip("c1", "tone", 0, seconds)])],
        vec!["tone"],
    );
    project.audio.effects = vec![alpha2_model::AudioEffect::Reverb {
        room_size: 0.8,
        damping: 0.2,
        mix: 0.5.into(),
    }];
    let snapshot = EngineProject::new(project).expect("valid project");
    let fixture = Fixture::new(vec![("tone", 0.5, 2)]);
    let render = |renderer: &mut AudioRenderer, start: i64| {
        renderer
            .render(&snapshot, start, 512, &fixture, TransportState::Playing)
            .expect("render");
        (0..2)
            .flat_map(|channel| renderer.channel(channel).to_vec())
            .map(f32::to_bits)
            .collect::<Vec<_>>()
    };
    let mut fresh = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let expected = [render(&mut fresh, 0), render(&mut fresh, 512)];

    let mut previewed = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    for block in 0..40 {
        render(&mut previewed, 24_000 + block * 512);
    }
    assert_eq!(render(&mut previewed, 0), expected[0], "a jump back resets");
    assert_eq!(render(&mut previewed, 512), expected[1], "then continues");
}

fn edited(edit: impl FnOnce(&mut Project)) -> EngineProject {
    let mut project = settling_project().project().clone();
    edit(&mut project);
    EngineProject::new(project).expect("project")
}

fn bits(plane: &[f32]) -> Vec<u32> {
    plane.iter().map(|value| value.to_bits()).collect()
}

#[test]
fn a_followed_project_goes_on_from_the_mixed_state_without_replaying() {
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let snapshot = settling_project();
    let at = 12 * i64::from(RATE_LOW);
    let trimmed = edited(|project| {
        project.timeline.tracks[0].clips[0] =
            audio_clip("c1", "bursts", 0, MediaTime::from_seconds(13).ticks());
    });
    let mut kept = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let mut followed = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    for renderer in [&mut kept, &mut followed] {
        renderer
            .render(&snapshot, at - 512, 512, &whole, TransportState::Playing)
            .expect("render");
    }
    assert!(followed.follow(&trimmed));
    let before = followed.blocks_mixed;
    followed
        .render(&trimmed, at, 512, &whole, TransportState::Playing)
        .expect("render");
    assert_eq!(
        followed.blocks_mixed - before,
        1,
        "a follow replays nothing"
    );
    kept.render(&trimmed, at, 512, &whole, TransportState::Playing)
        .expect("render");
    assert_eq!(bits(followed.channel(0)), bits(kept.channel(0)));
    assert_eq!(bits(followed.channel(1)), bits(kept.channel(1)));
}

#[test]
fn a_followed_project_mixes_with_its_own_faders() {
    let clip = audio_clip("c", "tone", 0, MediaTime::from_seconds(2).ticks());
    let before = project(vec![track("a", vec![clip])], vec!["tone"]);
    let mut after = before.clone();
    after.timeline.tracks[0].audio.gain = 0.5.into();
    after.timeline.tracks[0].audio.pan = (-0.5).into();
    after.audio.gain = 0.8.into();
    let before = EngineProject::new(before).expect("project");
    let after = EngineProject::new(after).expect("project");
    let fixture = Fixture::new(vec![("tone", 0.25, 1)]);
    let mut followed = AudioRenderer::new(&before, 2, 512).expect("renderer");
    followed
        .render(&before, 0, 512, &fixture, TransportState::Playing)
        .expect("render");
    assert!(followed.follow(&after));
    followed
        .render(&after, 512, 512, &fixture, TransportState::Playing)
        .expect("render");
    let mut fresh = AudioRenderer::new(&after, 2, 512).expect("renderer");
    fresh
        .render(&after, 512, 512, &fixture, TransportState::Playing)
        .expect("render");
    assert_eq!(bits(followed.channel(0)), bits(fresh.channel(0)));
    assert_eq!(bits(followed.channel(1)), bits(fresh.channel(1)));
    assert_ne!(bits(followed.channel(0)), bits(followed.channel(1)));
}

#[test]
fn a_project_with_another_audio_graph_is_not_followed_and_the_mix_goes_on() {
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let snapshot = settling_project();
    let at = 12 * i64::from(RATE_LOW);
    let edits: [fn(&mut Project); 6] = [
        |project| project.timeline.tracks[0].audio.effects.clear(),
        |project| project.timeline.tracks[1].clips[0].audio.effects.clear(),
        |project| project.timeline.tracks[2].audio.muted = true,
        |project| project.audio.limiter = None,
        |project| project.settings.sample_rate = RATE,
        |project| {
            project.timeline.tracks[0].audio.gain =
                keyframed(&[0, TICKS_PER_SECOND], &[1.0, 0.5], &Interpolation::Linear);
        },
    ];
    let control = render_steps(
        &snapshot,
        &whole,
        AudioContinuity::Exact,
        &[at - 512, at],
        512,
    );
    for (index, edit) in edits.into_iter().enumerate() {
        let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        renderer
            .render(&snapshot, at - 512, 512, &whole, TransportState::Playing)
            .expect("render");
        assert!(!renderer.follow(&edited(edit)), "edit {index}");
        renderer
            .render(&snapshot, at, 512, &whole, TransportState::Playing)
            .expect("render");
        assert_eq!(
            bits(&renderer.channel(0)[..512]),
            bits(&control[1].0),
            "edit {index}"
        );
    }
}

fn settle_on_exact_windows(
    renderer: &mut AudioRenderer,
    snapshot: &EngineProject,
    sources: &[(&str, Vec<f32>)],
    target: i64,
) -> usize {
    let mut settling = renderer.begin_settling(snapshot, target).expect("begins");
    assert_eq!(settling.target(), target);
    let mut widest = 0;
    while !settling.is_done() {
        let position = settling.position();
        let needs = renderer.settling_needs(snapshot, &settling).expect("needs");
        let window = if needs.is_empty() {
            low_rate_window(sources, 0, 0)
        } else {
            let (first, end) = needed_samples(&needs, RATE_LOW);
            widest = widest.max(end - first);
            low_rate_window(sources, first, end)
        };
        let missing = renderer
            .step_settling(snapshot, &mut settling, &window, TransportState::Playing)
            .expect("steps");
        assert_eq!(missing, []);
        assert!(settling.position() > position);
        assert!(settling.position() <= target);
    }
    assert_eq!(
        renderer.settling_needs(snapshot, &settling).expect("needs"),
        []
    );
    widest
}

fn next_block(renderer: &mut AudioRenderer, snapshot: &EngineProject, start: i64) -> [Vec<u32>; 2] {
    let total = RATE_LOW as usize * 14;
    let whole = low_rate_window(&settling_sources(total), 0, total);
    renderer
        .render(snapshot, start, 512, &whole, TransportState::Playing)
        .expect("render");
    [bits(renderer.channel(0)), bits(renderer.channel(1))]
}

#[test]
fn a_replay_in_steps_settles_to_the_bits_of_a_replay_in_one_render() {
    let sources = settling_sources(RATE_LOW as usize * 14);
    let snapshot = settling_project();
    let rate = i64::from(RATE_LOW);
    for target in [0, 1, 700, 4 * rate + 111, 12 * rate] {
        let mut whole = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        let mut stepped = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        next_block(&mut stepped, &snapshot, 13 * rate);
        let lookahead = usize::try_from(stepped.required_lookahead_samples()).expect("small");
        let widest = settle_on_exact_windows(&mut stepped, &snapshot, &sources, target);
        assert!(
            widest <= 512 + 2 * lookahead,
            "a step read {widest} samples"
        );
        let before = stepped.blocks_mixed;
        for block in 0..4 {
            let start = target + block * 512;
            assert_eq!(
                next_block(&mut stepped, &snapshot, start),
                next_block(&mut whole, &snapshot, start),
                "target {target}, block {block}"
            );
        }
        assert_eq!(stepped.blocks_mixed - before, 4, "target {target} replays");
    }
}

#[test]
fn a_settled_renderer_needs_only_its_next_block() {
    let sources = settling_sources(RATE_LOW as usize * 14);
    let snapshot = settling_project();
    let target = 12 * i64::from(RATE_LOW);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    settle_on_exact_windows(&mut renderer, &snapshot, &sources, target);
    let needs = renderer.audio_needs(&snapshot, target, 512).expect("needs");
    let (first, _) = needed_samples(&needs, RATE_LOW);
    assert!(
        i64::try_from(first).expect("small") >= target - 2,
        "{first}"
    );
}

#[test]
fn a_graph_without_history_or_lookahead_is_settled_at_once() {
    let seconds = MediaTime::from_seconds(1).ticks();
    let snapshot = rate_project(RATE, vec![audio_clip("c1", "tone", 0, seconds)]);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let settling = renderer.begin_settling(&snapshot, 4_096).expect("begins");
    assert!(settling.is_done());
    assert_eq!(renderer.continues_at(4_096), Some(0));
    assert!(renderer.begin_settling(&snapshot, -1).is_err());
}

#[test]
fn a_replay_left_unfinished_settles_again_in_the_next_render() {
    let sources = settling_sources(RATE_LOW as usize * 14);
    let whole = low_rate_window(&sources, 0, RATE_LOW as usize * 14);
    let snapshot = settling_project();
    let target = 12 * i64::from(RATE_LOW);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let mut settling = renderer.begin_settling(&snapshot, target).expect("begins");
    for _ in 0..20 {
        renderer
            .step_settling(&snapshot, &mut settling, &whole, TransportState::Playing)
            .expect("steps");
    }
    let mut fresh = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    assert_eq!(
        next_block(&mut renderer, &snapshot, target),
        next_block(&mut fresh, &snapshot, target)
    );
    assert_eq!(
        renderer.step_settling(&snapshot, &mut settling, &whole, TransportState::Playing),
        Err(EngineError::InvalidAudioConfiguration)
    );
}

#[test]
fn a_replay_goes_on_with_the_faders_of_a_followed_project() {
    let sources = settling_sources(RATE_LOW as usize * 14);
    let whole = low_rate_window(&sources, 0, RATE_LOW as usize * 14);
    let snapshot = settling_project();
    let quieter = edited(|project| project.audio.gain = 0.25.into());
    let target = 6 * i64::from(RATE_LOW);
    let mut followed = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let mut settling = followed.begin_settling(&snapshot, target).expect("begins");
    assert!(followed.follow(&quieter));
    while !settling.is_done() {
        followed
            .step_settling(&quieter, &mut settling, &whole, TransportState::Playing)
            .expect("steps");
    }
    let mut fresh = AudioRenderer::new(&quieter, 2, 512).expect("renderer");
    assert_eq!(
        next_block(&mut followed, &quieter, target),
        next_block(&mut fresh, &quieter, target)
    );
}

fn plain_clip(id: &str, from: i64, to: i64) -> Clip {
    let ticks = |ms: i64| MediaTime(ms * TICKS_PER_SECOND / 1_000);
    let mut clip = audio_clip(id, "bursts", ticks(from).ticks(), ticks(to).ticks());
    clip.source_range = TimeRange::new(ticks(from), ticks(to)).expect("range");
    clip
}

#[test]
fn edits_of_clips_without_effects_are_followed() {
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let at = 12 * i64::from(RATE_LOW);
    let plain = settling_project();
    let longer = edited(|project| {
        project.timeline.tracks[0]
            .clips
            .push(plain_clip("c4", 12_500, 13_000));
    });
    let split = edited(|project| {
        project.timeline.tracks[0].clips = vec![
            plain_clip("c1", 0, 12_500),
            plain_clip("c1-second-half", 12_500, 26_000),
        ];
    });
    for (name, before, after) in [
        ("add", &plain, &longer),
        ("delete", &longer, &plain),
        ("split", &plain, &split),
        ("join", &split, &plain),
    ] {
        let mut followed = AudioRenderer::new(before, 2, 512).expect("renderer");
        let mut fresh = AudioRenderer::new(after, 2, 512).expect("renderer");
        for (renderer, snapshot) in [(&mut followed, before), (&mut fresh, after)] {
            renderer
                .render(snapshot, at - 512, 512, &whole, TransportState::Playing)
                .expect("render");
        }
        assert!(followed.follow(after), "{name}");
        let mixed = followed.blocks_mixed;
        for block in 0..24 {
            for renderer in [&mut followed, &mut fresh] {
                let start = at + block * 512;
                renderer
                    .render(after, start, 512, &whole, TransportState::Playing)
                    .expect("render");
            }
            for channel in 0..2 {
                assert_eq!(
                    bits(followed.channel(channel)),
                    bits(fresh.channel(channel)),
                    "{name}, block {block}"
                );
            }
        }
        assert_eq!(followed.blocks_mixed - mixed, 24, "{name}");
    }
}

fn with_effects(effects: Vec<alpha2_model::AudioEffect>) -> EngineProject {
    let seconds = MediaTime::from_seconds(44).ticks();
    let mut music = track("music", vec![audio_clip("c1", "bursts", 0, seconds)]);
    music.audio.effects = effects;
    let key = track("key", vec![audio_clip("c2", "bursts", 0, seconds)]);
    let mut project = project(vec![music, key], vec!["bursts"]);
    project.settings = ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), RATE_LOW)
        .expect("settings");
    project.audio.limiter = Some(Limiter {
        threshold: 0.3,
        release_ms: 50.0,
    });
    EngineProject::new(project).expect("project")
}

fn effects_with_a_history() -> Vec<(&'static str, Vec<alpha2_model::AudioEffect>)> {
    use alpha2_model::AudioEffect;

    let compressor = AudioEffect::Compressor {
        threshold_db: (-24.0).into(),
        ratio: 8.0.into(),
        knee_db: 6.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 10.0,
        release_ms: 500.0,
        lookahead_ms: 0.0,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain: None,
    };
    let expander = AudioEffect::Expander {
        threshold_db: (-20.0).into(),
        ratio: 4.0.into(),
        range_db: 40.0.into(),
        attack_ms: 5.0,
        hold_ms: 50.0,
        release_ms: 300.0,
        lookahead_ms: 0.0,
        detector_filter: None,
        sidechain: None,
    };
    let reverb = AudioEffect::Reverb {
        room_size: 0.7,
        damping: 0.2,
        mix: 0.5.into(),
    };
    let delay = AudioEffect::Delay {
        time_ms: 500.0,
        feedback: 0.5.into(),
        mix: 0.5.into(),
    };
    let equalizer = AudioEffect::Eq {
        bands: vec![alpha2_model::EqBand {
            kind: alpha2_model::EqBandKind::Peaking,
            frequency_hz: 100.0.into(),
            q: 8.0.into(),
            gain_db: 6.0.into(),
        }],
    };
    vec![
        ("the limiter alone", vec![]),
        ("a compressor", vec![compressor.clone()]),
        ("an expander", vec![expander]),
        ("a reverb", vec![reverb.clone()]),
        ("an echo", vec![delay]),
        ("an equalizer", vec![equalizer]),
        ("a ducker", vec![ducker("key", -12.0, 10.0, 400.0)]),
        ("a reverb into a compressor", vec![reverb, compressor]),
    ]
}

#[test]
fn a_live_seek_sounds_as_playing_on_does() {
    let total = RATE_LOW as usize * 44;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let at = 40 * i64::from(RATE_LOW) + 100;
    for (name, effects) in effects_with_a_history() {
        let snapshot = with_effects(effects);
        let live = || {
            let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
            renderer.set_settling_horizon(SettlingHorizon::Live);
            renderer
        };
        let (mut played, mut sought) = (live(), live());
        let block = |renderer: &mut AudioRenderer, start: i64, frames: usize| {
            renderer
                .render(&snapshot, start, frames, &whole, TransportState::Playing)
                .expect("render");
        };
        let mut start = 0;
        while start < at {
            let frames = usize::try_from((at - start).min(512)).expect("small");
            block(&mut played, start, frames);
            start += 512;
        }
        let mut furthest = 0.0_f32;
        for index in 0..32 {
            for renderer in [&mut played, &mut sought] {
                block(renderer, at + 512 * index, 512);
            }
            for (played, sought) in played.channel(0)[..512]
                .iter()
                .zip(&sought.channel(0)[..512])
            {
                furthest = furthest.max((played - sought).abs());
            }
        }
        assert!(furthest < 1e-6, "{name}: {furthest:e}");
    }
}

#[test]
fn a_live_horizon_reads_less_than_half_of_the_exact_history() {
    for (name, effects) in effects_with_a_history() {
        let snapshot = with_effects(effects);
        let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        assert_eq!(renderer.settling_horizon(), SettlingHorizon::Exact);
        let exact = renderer.required_history_samples();
        renderer.set_settling_horizon(SettlingHorizon::Live);
        let live = renderer.required_history_samples();
        assert!(live > 0 && live * 2 < exact, "{name}: {live} of {exact}");
        renderer.set_settling_horizon(SettlingHorizon::Exact);
        assert_eq!(renderer.required_history_samples(), exact, "{name}");
    }
}

#[test]
fn another_horizon_settles_again_and_stays_across_new_taps() {
    let total = RATE_LOW as usize * 14;
    let sources = settling_sources(total);
    let whole = low_rate_window(&sources, 0, total);
    let snapshot = settling_project();
    let at = 12 * i64::from(RATE_LOW);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let block = |renderer: &mut AudioRenderer| {
        renderer
            .render(&snapshot, at, 512, &whole, TransportState::Playing)
            .expect("render");
        bits(&renderer.channel(0)[..512])
    };
    let exact = block(&mut renderer);
    renderer.set_settling_horizon(SettlingHorizon::Live);
    let live = block(&mut renderer);
    renderer.set_taps(&snapshot, &[]).expect("taps");
    assert_eq!(renderer.settling_horizon(), SettlingHorizon::Live);
    assert_eq!(block(&mut renderer), live);
    renderer.set_settling_horizon(SettlingHorizon::Exact);
    assert_eq!(block(&mut renderer), exact);
}
