//! The packed beats and silence plugins find in a timeline what they find in a file of its mix.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use alpha2_engine::EngineProject;
use alpha2_engine::extract::{
    ExtractRequest, ExtractSession, Need, SuppliedAudio, SuppliedFrame, Supplier, drive,
};
use alpha2_first_party_plugins::{MANIFEST_SHA256, Packed, packed};
use alpha2_host_media::audio_stream::{AudioStream, PcmOnly, WithPcm};
use alpha2_host_media::recovery::DecodePolicy;
use alpha2_host_pipeline::audio_windows::{AudioWindowError, ByteBudget, WindowedAudioSources};
use alpha2_host_pipeline::extract::AudioReader;
use alpha2_host_pipeline::timeline_audio::TimelineAudioSupplier;
use alpha2_host_pipeline::{ProjectAudioRequest, render_project_audio};
use alpha2_host_plugins::{LoadRequest, Policy, load, parse_manifest};
use alpha2_media::{AudioBlock, AudioBlockSink, CancelToken, EncodeError, SourceId};
use alpha2_model::{DataSet, DataValues, Project};
use serde_json::{Value, json};

const PROJECT_RATE: u32 = 48_000;
const SECOND: i64 = 120_000;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

fn write_wav(path: &Path, format: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) {
    let block_align = channels * bits / 8;
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend(b"RIFF");
    wav.extend((36 + u32::try_from(data.len()).expect("short")).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(format.to_le_bytes());
    wav.extend(channels.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * u32::from(block_align)).to_le_bytes());
    wav.extend(block_align.to_le_bytes());
    wav.extend(bits.to_le_bytes());
    wav.extend(b"data");
    wav.extend(u32::try_from(data.len()).expect("short").to_le_bytes());
    wav.extend(data);
    std::fs::write(path, wav).expect("wav");
}

fn pcm_at(path: &Path, rate: u32) -> AudioStream {
    AudioStream::open_file(path, &WithPcm(PcmOnly), rate, None, DecodePolicy::default())
        .expect("a PCM file")
}

fn windows_over(path: &Path) -> WindowedAudioSources<AudioStream> {
    let path = path.to_owned();
    WindowedAudioSources::new(
        PROJECT_RATE,
        ByteBudget::exact(64 << 20),
        std::sync::Arc::new(move |_, stream| {
            AudioStream::open_file(
                &path,
                &WithPcm(PcmOnly),
                PROJECT_RATE,
                stream,
                DecodePolicy::default(),
            )
            .map_err(AudioWindowError::Decode)
        }),
    )
}

struct Placed {
    source_second: i64,
    timeline_second: i64,
    seconds: i64,
}

fn source_a_in_two_clips_beside_source_mix(clips: &[Placed; 2]) -> Project {
    let clips: Vec<Value> = clips
        .iter()
        .enumerate()
        .map(|(index, clip)| {
            let range = |start: i64| {
                json!({ "start": start * SECOND, "end": (start + clip.seconds) * SECOND })
            };
            json!({
                "id": format!("clip-{index}"), "source_id": "a",
                "source_range": range(clip.source_second),
                "timeline_range": range(clip.timeline_second)
            })
        })
        .collect();
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 },
                          "sample_rate": PROJECT_RATE },
            "sources": [
                { "id": "a", "kind": "audio", "locator": "a.wav" },
                { "id": "mix", "kind": "audio", "locator": "mix.wav" }
            ],
            "timeline": { "tracks": [
                { "id": "t", "name": "T", "kind": "audio", "clips": clips }
            ] }
        })
        .to_string(),
    )
    .expect("project")
}

#[derive(Default)]
struct Interleaved(Vec<u8>);

impl AudioBlockSink for Interleaved {
    fn write_audio(
        &mut self,
        block: &AudioBlock,
        _cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        for (left, right) in block.channels[0].iter().zip(&block.channels[1]) {
            self.0.extend(left.to_le_bytes());
            self.0.extend(right.to_le_bytes());
        }
        Ok(())
    }
    fn finish_audio(&mut self, _cancel: &CancelToken) -> Result<(), EncodeError> {
        Ok(())
    }
    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        Ok(())
    }
}

enum Sound {
    Timeline(Box<TimelineAudioSupplier<WindowedAudioSources<AudioStream>>>),
    File(Box<AudioReader<AudioStream>>),
}

impl Supplier for Sound {
    fn frame(&mut self, _need: &Need) -> Result<Option<SuppliedFrame>, String> {
        Err("no video".to_owned())
    }

    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        match (self, need) {
            (Self::Timeline(mixer), Need::TimelineAudio { .. }) => {
                mixer.supply(need).map_err(|error| error.to_string())
            }
            (
                Self::File(reader),
                Need::SourceAudio {
                    start_sample,
                    frames,
                    channels,
                    ..
                },
            ) => reader
                .block(*start_sample, *frames, *channels)
                .map_err(|error| error.to_string()),
            _ => Err("a need this sound does not answer".to_owned()),
        }
    }
}

struct Run<'a> {
    plugin: &'static str,
    extractor: &'a str,
    outputs: Value,
    seconds: i64,
}

impl Run<'_> {
    fn over(
        &self,
        project: &Project,
        mut input: Value,
        sound_at_rate: impl FnOnce(u32) -> Sound,
    ) -> Vec<DataSet> {
        let manifest = parse_manifest(
            &std::fs::read_to_string(packed(self.plugin).join("manifest.json")).expect("manifest"),
        )
        .expect("manifest");
        let mut plugin = load(
            LoadRequest {
                manifest: &manifest,
                manifest_sha256: MANIFEST_SHA256,
                params: &serde_json::Map::new(),
                supplied: &BTreeMap::new(),
            },
            &Policy::default(),
            &mut Packed(self.plugin),
            &CancelToken::default(),
        )
        .expect("plugin loads");
        input["range"] = json!({ "start": 0, "end": self.seconds * SECOND });
        let request: ExtractRequest = serde_json::from_value(json!({
            "extractor": self.extractor, "version": 1, "input": input, "outputs": self.outputs
        }))
        .expect("request");
        let session = ExtractSession::new(project, &manifest.descriptor, request).expect("session");
        let (rate, _, _) = session.context().audio.expect("an audio extractor");
        drive(session, &mut plugin, &mut sound_at_rate(rate)).expect("run")
    }

    fn on_the_timeline_and_in_a_wav_of_its_mix(
        &self,
        project: &Project,
        source: &Path,
        scratch: &Path,
    ) -> (Vec<DataSet>, Vec<DataSet>) {
        let cancel = CancelToken::default();
        let snapshot = EngineProject::new(project.clone()).expect("snapshot");
        let frames = usize::try_from(self.seconds * i64::from(PROJECT_RATE)).expect("frames");
        let mut mix = Interleaved::default();
        render_project_audio(
            &snapshot,
            &ProjectAudioRequest {
                channels: 2,
                start_sample: 0,
                total_frames: frames,
                block_sizes: &[4_096],
                taps: &[],
            },
            &mut windows_over(source),
            &mut mix,
            &cancel,
        )
        .expect("the mix");
        let rendered = scratch.join(format!("{}-mix.wav", self.plugin));
        write_wav(
            &rendered,
            WAVE_FORMAT_IEEE_FLOAT,
            2,
            PROJECT_RATE,
            32,
            &mix.0,
        );

        let on_the_timeline = self.over(project, json!({ "from": "timeline" }), |rate| {
            Sound::Timeline(Box::new(
                TimelineAudioSupplier::new(
                    snapshot,
                    None,
                    rate,
                    windows_over(source),
                    cancel.clone(),
                )
                .expect("mixer"),
            ))
        });
        let in_the_wav = self.over(
            project,
            json!({ "from": "source", "source_id": "mix" }),
            |rate| {
                Sound::File(Box::new(AudioReader::new(
                    pcm_at(&rendered, rate),
                    SourceId::new("mix").expect("id"),
                    rate,
                    cancel.clone(),
                )))
            },
        );
        (on_the_timeline, in_the_wav)
    }
}

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("alpha2-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("scratch directory");
    path
}

fn values(sets: &[DataSet]) -> Vec<&DataValues> {
    sets.iter().map(|set| &set.values).collect()
}

#[test]
fn silence_finds_in_a_timeline_of_two_clips_what_it_finds_in_its_rendered_wav() {
    let speech = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/first-party/silence/tests/fixtures/speech.wav");
    let scratch = scratch("silence-timeline");
    let project = source_a_in_two_clips_beside_source_mix(&[
        Placed {
            source_second: 0,
            timeline_second: 0,
            seconds: 4,
        },
        Placed {
            source_second: 6,
            timeline_second: 5,
            seconds: 4,
        },
    ]);
    let run = Run {
        plugin: "silence",
        extractor: "alpha2.silence",
        outputs: json!({ "silence": "quiet" }),
        seconds: 9,
    };
    let (on_the_timeline, in_the_wav) =
        run.on_the_timeline_and_in_a_wav_of_its_mix(&project, &speech, &scratch);
    assert_eq!(values(&on_the_timeline), values(&in_the_wav));
    assert_eq!(
        on_the_timeline[0].anchor,
        alpha2_model::DataAnchor::Timeline
    );
    let DataValues::Intervals(silences) = &on_the_timeline[0].values else {
        panic!("intervals");
    };
    let between_the_clips = silences.iter().any(|silence| {
        silence.start.ticks() <= 4 * SECOND + SECOND / 4
            && silence.end.ticks() >= 5 * SECOND - SECOND / 4
    });
    assert!(between_the_clips, "{silences:?}");
    let _ = std::fs::remove_dir_all(scratch);
}

#[test]
fn beats_finds_in_a_timeline_of_two_clips_what_it_finds_in_its_rendered_wav() {
    const CLICK_RATE: u32 = 22_050;
    const TRACK_SECONDS: usize = 16;
    const CLICK_SAMPLES: usize = 441;
    let scratch = scratch("beats-timeline");
    let mut clicks = vec![0_i16; TRACK_SECONDS * CLICK_RATE as usize];
    for first in
        (CLICK_RATE as usize / 2..clicks.len() - CLICK_SAMPLES).step_by(CLICK_RATE as usize / 2)
    {
        for (offset, sample) in clicks[first..first + CLICK_SAMPLES].iter_mut().enumerate() {
            let fall = i16::try_from(CLICK_SAMPLES - offset).expect("short") * 40;
            *sample = if offset % 16 < 8 { fall } else { -fall };
        }
    }
    let track = scratch.join("clicks.wav");
    let bytes: Vec<u8> = clicks
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    write_wav(&track, WAVE_FORMAT_PCM, 1, CLICK_RATE, 16, &bytes);

    let project = source_a_in_two_clips_beside_source_mix(&[
        Placed {
            source_second: 0,
            timeline_second: 0,
            seconds: 8,
        },
        Placed {
            source_second: 8,
            timeline_second: 9,
            seconds: 8,
        },
    ]);
    let run = Run {
        plugin: "beats",
        extractor: "alpha2.beats",
        outputs: json!({ "beats": "beats", "onsets": "onsets", "envelope": "envelope" }),
        seconds: 17,
    };
    let (on_the_timeline, in_the_wav) =
        run.on_the_timeline_and_in_a_wav_of_its_mix(&project, &track, &scratch);
    assert_eq!(values(&on_the_timeline), values(&in_the_wav));
    let found = |kind: fn(&DataValues) -> usize| {
        on_the_timeline
            .iter()
            .map(|set| kind(&set.values))
            .max()
            .unwrap_or(0)
    };
    let onsets = found(|values| match values {
        DataValues::Intervals(instants) => instants.len(),
        _ => 0,
    });
    let envelope = found(|values| match values {
        DataValues::Scalars(samples) => samples.times.len(),
        _ => 0,
    });
    assert!(onsets >= 16, "{onsets} onsets");
    assert!(envelope > 100, "{envelope} envelope samples");
    let _ = std::fs::remove_dir_all(scratch);
}
