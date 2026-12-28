use alpha2_audio::Resampler;
use alpha2_engine::TapPoint;
use alpha2_media::{AudioBlock, AudioBlockSink, EncodeError, SourceId, SpeakerLayout};
use alpha2_model::{AudioNodeRef, BusId, Project, TrackId};

use super::*;
use crate::project_audio::{
    ProjectAudioRequest, render_project_audio, render_project_audio_with_taps,
};
use alpha2_host_media::DecodedAudioSources;

const RATE: u32 = 48_000;
const LAST_CLIP_END: i64 = 72_000;

fn voice_and_a_bed_through_a_keyed_bus_under_a_limiter() -> EngineProject {
    let constant = |value: f64| serde_json::json!({ "mode": "constant", "value": value });
    let project = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 16, "height": 16, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": RATE },
        "sources": [
            { "id": "tone", "kind": "audio", "locator": "tone.wav" },
            { "id": "bed", "kind": "audio", "locator": "bed.wav" }
        ],
        "audio": {
            "gain": constant(0.9),
            "limiter": { "threshold": 0.6, "release_ms": 50.0 },
            "buses": [{
                "id": "music", "gain": constant(0.7),
                "effects": [{
                    "type": "compressor", "threshold_db": constant(-24.0), "ratio": constant(4.0),
                    "attack_ms": 5.0, "release_ms": 80.0, "lookahead_ms": 5.0,
                    "sidechain": { "track": "voice" }
                }]
            }]
        },
        "timeline": { "tracks": [
            { "id": "voice", "name": "Voice", "kind": "audio", "clips": [
                { "id": "v1", "source_id": "tone",
                  "timeline_range": { "start": 0, "end": 60_000 },
                  "source_range": { "start": 12_000, "end": 72_000 },
                  "audio": { "gain": constant(0.8), "fade_in": 6_000 } },
                { "id": "v2", "source_id": "tone",
                  "timeline_range": { "start": 90_000, "end": 180_000 },
                  "source_range": { "start": 0, "end": 90_000 },
                  "audio": { "pan": constant(-0.5), "fade_out": 12_000 } }
            ] },
            { "id": "bed", "name": "Bed", "kind": "audio", "audio": { "output": "music" },
              "clips": [
                { "id": "m", "source_id": "bed",
                  "timeline_range": { "start": 0, "end": 180_000 },
                  "source_range": { "start": 0, "end": 180_000 },
                  "audio": { "gain": constant(0.5) } }
            ] }
        ] }
    });
    EngineProject::new(Project::from_json(&project.to_string()).expect("project"))
        .expect("snapshot")
}

fn wave(frames: usize, step: f32, level: f32) -> Vec<f32> {
    (0..frames)
        .map(|index| {
            let index = f32::from(u16::try_from(index % 60_000).expect("short"));
            (index * step).sin() * level
        })
        .collect()
}

fn sources() -> DecodedAudioSources {
    let mut sources = DecodedAudioSources::new();
    let mut insert = |name: &str, left: Vec<f32>, right: Vec<f32>| {
        sources.insert(
            SourceId::new(name.to_owned()).expect("id"),
            AudioBlock {
                start_sample: 0,
                sample_rate: RATE,
                speakers: SpeakerLayout::STEREO,
                channels: vec![left, right],
            },
        );
    };
    insert("tone", wave(48_000, 0.011, 0.8), wave(48_000, 0.017, 0.7));
    insert("bed", wave(96_000, 0.003, 0.6), wave(96_000, 0.005, 0.5));
    sources
}

#[derive(Default)]
struct Stereo {
    left: Vec<f32>,
    right: Vec<f32>,
}

impl AudioBlockSink for Stereo {
    fn write_audio(
        &mut self,
        block: &AudioBlock,
        _cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        self.left.extend_from_slice(&block.channels[0]);
        self.right.extend_from_slice(&block.channels[1]);
        Ok(())
    }
    fn finish_audio(&mut self, _cancel: &CancelToken) -> Result<(), EncodeError> {
        Ok(())
    }
    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        Ok(())
    }
}

fn export_mix_and_taps_from_zero(
    snapshot: &EngineProject,
    frames: usize,
    taps: &[AudioTap],
) -> (Stereo, Vec<Stereo>) {
    let mut mix = Stereo::default();
    let mut tapped: Vec<Stereo> = taps.iter().map(|_| Stereo::default()).collect();
    let mut tap_sinks: Vec<&mut dyn AudioBlockSink> = tapped
        .iter_mut()
        .map(|sink| sink as &mut dyn AudioBlockSink)
        .collect();
    render_project_audio_with_taps(
        snapshot,
        &ProjectAudioRequest {
            channels: 2,
            start_sample: 0,
            total_frames: frames,
            block_sizes: &[4_096],
            taps,
        },
        &mut sources(),
        &mut mix,
        &mut tap_sinks,
        &CancelToken::default(),
    )
    .expect("export mix");
    (mix, tapped)
}

fn supplier(
    snapshot: &EngineProject,
    tap: Option<&AudioTap>,
    rate: u32,
) -> TimelineAudioSupplier<DecodedAudioSources> {
    TimelineAudioSupplier::new(
        snapshot.clone(),
        tap,
        rate,
        sources(),
        CancelToken::default(),
    )
    .expect("supplier")
}

fn frames(count: usize) -> u32 {
    u32::try_from(count).expect("frames")
}

fn slice(plane: &[f32], start: i64, count: usize) -> &[f32] {
    let start = usize::try_from(start).expect("start");
    &plane[start..start + count]
}

fn assert_block_is_bits_of(block: &SuppliedAudio, mix: &Stereo, start: i64, count: usize) {
    assert_eq!(block.channels(), 2);
    let bits = |plane: &[f32]| {
        plane
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        bits(&block.samples[..count]),
        bits(slice(&mix.left, start, count)),
        "left at {start}"
    );
    assert_eq!(
        bits(&block.samples[count..]),
        bits(slice(&mix.right, start, count)),
        "right at {start}"
    );
}

#[test]
fn the_supplied_timeline_audio_is_the_export_mix() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let total = usize::try_from(LAST_CLIP_END).expect("end");
    let (mix, _) = export_mix_and_taps_from_zero(&snapshot, total, &[]);
    assert!(mix.left.iter().any(|sample| *sample != 0.0));
    assert_ne!(mix.left, mix.right);
    let mut supplier = supplier(&snapshot, None, RATE);
    let mut start = 0;
    while start < total {
        let count = 1_024.min(total - start);
        let at = i64::try_from(start).expect("start");
        let block = supplier
            .block(at, frames(count), AudioChannels::Source)
            .expect("block");
        assert_block_is_bits_of(&block, &mix, at, count);
        start += count;
    }
}

#[test]
fn blocks_asked_in_any_order_are_the_same_samples() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let total = usize::try_from(LAST_CLIP_END).expect("end");
    let (mix, _) = export_mix_and_taps_from_zero(&snapshot, total, &[]);
    let mut supplier = supplier(&snapshot, None, RATE);
    let mut check = |start: i64, count: usize| {
        let block = supplier
            .block(start, frames(count), AudioChannels::Source)
            .expect("block");
        assert_block_is_bits_of(&block, &mix, start, count);
    };
    for start in [0, 1_024, 2_048] {
        check(start, 1_024);
    }
    check(1_024, 1_024);
    check(40_000, 4_800);
    check(40_000, 4_800);
    let mut end = LAST_CLIP_END;
    while end > 0 {
        let start = (end - 3_000).max(0);
        check(start, usize::try_from(end - start).expect("count"));
        end = start;
    }
    check(0, 512);
    check(60_000, 9_000);
}

#[test]
fn another_rate_is_the_engine_resampler_of_the_mix() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let total = usize::try_from(LAST_CLIP_END).expect("end");
    let (mix, _) = export_mix_and_taps_from_zero(&snapshot, total + 4_096, &[]);
    for rate in [16_000, 44_100, 96_000] {
        let resampler = Resampler::new(RATE, rate).expect("resampler");
        let produced =
            usize::try_from(resampler.target_known_before(LAST_CLIP_END)).expect("produced");
        let mut left = vec![0.0; produced];
        let mut right = vec![0.0; produced];
        resampler.resample(&mix.left, 0, 0, &mut left);
        resampler.resample(&mix.right, 0, 0, &mut right);
        let expected = Stereo { left, right };
        let mut supplier = supplier(&snapshot, None, rate);
        let mut start = 0;
        while start < produced {
            let count = 1_000.min(produced - start);
            let at = i64::try_from(start).expect("start");
            let block = supplier
                .block(at, frames(count), AudioChannels::Source)
                .expect("block");
            assert_block_is_bits_of(&block, &expected, at, count);
            start += count;
        }
    }
}

#[test]
fn a_mono_extractor_gets_the_average_of_left_and_right() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let (mix, _) = export_mix_and_taps_from_zero(&snapshot, 8_192, &[]);
    let block = supplier(&snapshot, None, RATE)
        .block(2_000, 4_000, AudioChannels::Mono)
        .expect("block");
    assert_eq!(block.channels(), 1);
    let mean: Vec<u32> = slice(&mix.left, 2_000, 4_000)
        .iter()
        .zip(slice(&mix.right, 2_000, 4_000))
        .map(|(left, right)| f32::midpoint(*left, *right).to_bits())
        .collect();
    let supplied: Vec<u32> = block
        .samples
        .iter()
        .map(|sample| sample.to_bits())
        .collect();
    assert_eq!(supplied, mean);
}

#[test]
fn before_zero_and_past_the_end_is_silence() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let (mix, _) = export_mix_and_taps_from_zero(&snapshot, 4_096, &[]);
    let mut supplier = supplier(&snapshot, None, RATE);
    let early = supplier
        .block(-500, 1_500, AudioChannels::Source)
        .expect("block");
    assert_eq!(early.samples[..500], [0.0; 500]);
    assert_eq!(early.samples[1_500..2_000], [0.0; 500]);
    assert_eq!(early.samples[500..1_500], mix.left[..1_000]);
    assert_eq!(early.samples[2_000..], mix.right[..1_000]);

    let a_second_past_the_end = LAST_CLIP_END + i64::from(RATE);
    let late = supplier
        .block(a_second_past_the_end, 2_048, AudioChannels::Source)
        .expect("block");
    assert_eq!(late.samples, vec![0.0; 4_096]);
    let across = supplier
        .block(LAST_CLIP_END - 1_024, 2_048, AudioChannels::Mono)
        .expect("block");
    assert!(across.samples[..1_024].iter().any(|sample| *sample != 0.0));
}

#[test]
fn a_tap_supplies_that_node() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let total = usize::try_from(LAST_CLIP_END).expect("end");
    let taps = [
        AudioTap {
            node: AudioNodeRef::Bus(BusId::new("music").expect("id")),
            point: TapPoint::PostFader,
        },
        AudioTap {
            node: AudioNodeRef::Track(TrackId::new("voice").expect("id")),
            point: TapPoint::PreFader,
        },
    ];
    let (mix, tapped) = export_mix_and_taps_from_zero(&snapshot, total, &taps);
    for (tap, expected) in taps.iter().zip(&tapped) {
        assert_ne!(expected.left, mix.left, "{} is not the mix", tap.node);
        assert!(expected.left.iter().any(|sample| *sample != 0.0));
        let mut supplier = supplier(&snapshot, Some(tap), RATE);
        for start in [0, 1_024, 30_000, 2_048, 70_000] {
            let block = supplier
                .block(start, 1_024, AudioChannels::Source)
                .expect("block");
            assert_block_is_bits_of(&block, expected, start, 1_024);
        }
    }
    let absent = AudioTap {
        node: AudioNodeRef::Bus(BusId::new("absent").expect("id")),
        point: TapPoint::PostFader,
    };
    assert!(matches!(
        TimelineAudioSupplier::new(
            snapshot,
            Some(&absent),
            RATE,
            sources(),
            CancelToken::default()
        ),
        Err(ProjectAudioError::Engine(_))
    ));
}

#[test]
fn the_normalization_gain_of_an_export_is_not_applied() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let mut normalized = AudioRenderer::new(&snapshot, 2, 4_096).expect("renderer");
    normalized
        .set_normalization_gain_db(-6.0)
        .expect("normalization gain");
    normalized
        .render(&snapshot, 0, 4_096, &sources(), TransportState::Playing)
        .expect("render");
    let mut plain = Stereo::default();
    render_project_audio(
        &snapshot,
        &ProjectAudioRequest {
            channels: 2,
            start_sample: 0,
            total_frames: 4_096,
            block_sizes: &[4_096],
            taps: &[],
        },
        &mut sources(),
        &mut plain,
        &CancelToken::default(),
    )
    .expect("export mix");
    assert_ne!(normalized.channel(0)[..4_096], plain.left[..]);
    let block = supplier(&snapshot, None, RATE)
        .block(0, 4_096, AudioChannels::Source)
        .expect("block");
    assert_block_is_bits_of(&block, &plain, 0, 4_096);
}

#[test]
fn a_clip_without_decoded_audio_fails_the_block() {
    let snapshot = voice_and_a_bed_through_a_keyed_bus_under_a_limiter();
    let mut supplier = TimelineAudioSupplier::new(
        snapshot,
        None,
        RATE,
        DecodedAudioSources::new(),
        CancelToken::default(),
    )
    .expect("supplier");
    assert!(matches!(
        supplier.block(0, 1_024, AudioChannels::Mono),
        Err(ProjectAudioError::MissingSources(missing)) if !missing.is_empty()
    ));
}

fn a_pitched_voice_over_a_bed() -> EngineProject {
    let constant = |value: f64| serde_json::json!({ "mode": "constant", "value": value });
    let project = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 16, "height": 16, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": RATE },
        "sources": [
            { "id": "tone", "kind": "audio", "locator": "tone.wav" },
            { "id": "bed", "kind": "audio", "locator": "bed.wav" }
        ],
        "audio": { "gain": constant(0.9), "limiter": { "threshold": 0.6, "release_ms": 50.0 } },
        "timeline": { "tracks": [
            { "id": "voice", "name": "Voice", "kind": "audio", "audio": { "gain": constant(0.8) },
              "clips": [
                { "id": "raised", "source_id": "tone",
                  "timeline_range": { "start": 0, "end": 60_000 },
                  "source_range": { "start": 12_000, "end": 72_000 },
                  "audio": { "pitch_cents": 500, "fade_in": 6_000 } },
                { "id": "lowered", "source_id": "tone",
                  "timeline_range": { "start": 72_000, "end": 144_000 },
                  "source_range": { "start": 0, "end": 90_000 },
                  "time_map": { "type": "reverse" },
                  "audio": { "pitch_cents": -300, "preserve_pitch": true,
                             "pan": constant(-0.5) } }
            ] },
            { "id": "bed", "name": "Bed", "kind": "audio", "clips": [
                { "id": "m", "source_id": "bed",
                  "timeline_range": { "start": 0, "end": 180_000 },
                  "source_range": { "start": 0, "end": 180_000 },
                  "audio": { "gain": constant(0.5) } }
            ] }
        ] }
    });
    EngineProject::new(Project::from_json(&project.to_string()).expect("project"))
        .expect("snapshot")
}

#[test]
fn a_pitched_clip_is_supplied_as_the_export_mixes_it() {
    let snapshot = a_pitched_voice_over_a_bed();
    let total = usize::try_from(LAST_CLIP_END).expect("end");
    let voice = AudioTap {
        node: AudioNodeRef::Track(TrackId::new("voice").expect("id")),
        point: TapPoint::PostFader,
    };
    let (mix, tapped) =
        export_mix_and_taps_from_zero(&snapshot, total, std::slice::from_ref(&voice));
    let unpitched = {
        let mut project = snapshot.project().clone();
        for clip in &mut project.timeline.tracks[0].clips {
            clip.audio.pitch_cents = 0.0;
        }
        let snapshot = EngineProject::new(project).expect("snapshot");
        export_mix_and_taps_from_zero(&snapshot, total, &[]).0
    };
    assert_ne!(mix.left, unpitched.left, "the shift is heard in the mix");
    assert_ne!(tapped[0].left, mix.left, "the voice is not the mix");
    for (tap, expected) in [(None, &mix), (Some(&voice), &tapped[0])] {
        let mut supplier = supplier(&snapshot, tap, RATE);
        let mut start = 0;
        while start < total {
            let count = 1_024.min(total - start);
            let at = i64::try_from(start).expect("start");
            let block = supplier
                .block(at, frames(count), AudioChannels::Source)
                .expect("block");
            assert_block_is_bits_of(&block, expected, at, count);
            start += count;
        }
        for (start, count) in [
            (40_000, 4_800),
            (1_000, 3_000),
            (60_000, 9_000),
            (28_000, 2_048),
        ] {
            let block = supplier
                .block(start, frames(count), AudioChannels::Source)
                .expect("block");
            assert_block_is_bits_of(&block, expected, start, count);
        }
    }
}
