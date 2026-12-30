use std::path::Path;

use alpha2_container::TrackInfo;
use alpha2_media::{AudioBlockProvider, DecodeEvent, Decoder};
use alpha2_model::Project;

use super::*;
use crate::audio_windows::{OpenAudio, WindowedAudioSources};
use alpha2_host_media::DecodedAudioSources;
use alpha2_host_media::audio_stream::{AudioBackends, AudioDecodeBackend, AudioStream, WithPcm};
use alpha2_host_media::recovery::DecodePolicy;
use alpha2_host_media::video_stream::BackendError;

#[path = "preview_audio_warmup_tests.rs"]
mod warmup;

const RATE: u32 = 48_000;
const HOUR_TICKS: i64 = 3_600 * alpha2_time::TICKS_PER_SECOND;

/// Reads nothing itself; PCM goes through `WithPcm`.
struct NoDecoders;

impl AudioBackends for NoDecoders {
    fn open(&self, _track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        Err(BackendError::Unsupported("PCM only".into()))
    }
}

/// `seconds` of a 16-bit mono 8 kHz WAV whose samples follow their index, so any two reads of
/// the same span agree and a misplaced one does not.
fn write_wav(path: &Path, seconds: u32) {
    write_wav_of(path, seconds, |index| {
        i16::try_from(i64::from(index * 37 % 20_000) - 10_000).expect("in range")
    });
}

fn write_wav_of(path: &Path, seconds: u32, sample: impl Fn(u32) -> i16) {
    let frames = 8_000 * seconds;
    let mut wav = Vec::with_capacity(44 + frames as usize * 2);
    wav.extend(b"RIFF");
    wav.extend((36 + frames * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]);
    wav.extend(8_000_u32.to_le_bytes());
    wav.extend(16_000_u32.to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((frames * 2).to_le_bytes());
    for index in 0..frames {
        wav.extend(sample(index).to_le_bytes());
    }
    std::fs::write(path, wav).expect("wav");
}

/// The audio project with its audio clip stretched over an hour of the source.
fn hour_project() -> EngineProject {
    project_reading_from(0)
}

fn project_reading_from(offset: i64) -> EngineProject {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let mut project: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    for track in project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        for clip in track["clips"].as_array_mut().expect("clips") {
            clip["timeline_range"]["end"] = HOUR_TICKS.into();
            clip["source_range"]["start"] = offset.into();
            clip["source_range"]["end"] = (offset + HOUR_TICKS).into();
        }
    }
    let project = Project::from_json(&project.to_string()).expect("loads");
    EngineProject::new(project).expect("snapshot")
}

/// Windowed sources that report the most bytes they held.
struct Peaked(WindowedAudioSources<AudioStream>, Arc<AtomicU64>);

impl alpha2_media::AudioBlockProvider for Peaked {
    fn block(
        &self,
        source: &alpha2_media::SourceId,
        stream: Option<u32>,
        start_sample: i64,
        frames: usize,
    ) -> Option<alpha2_media::AudioSpan<'_>> {
        self.0.block(source, stream, start_sample, frames)
    }
}

impl ProjectAudioSources for Peaked {
    fn prepare(
        &mut self,
        needs: &[alpha2_engine::AudioNeed],
        cancel: &CancelToken,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let prepared = self.0.prepare(needs, cancel);
        self.1.store(self.0.peak_bytes(), Ordering::Relaxed);
        prepared.map_err(Into::into)
    }
}

fn windowed(path: &Path, budget: u64) -> WindowedAudioSources<AudioStream> {
    WindowedAudioSources::new(RATE, budget, opener(path, &Arc::default()))
}

fn opener(path: &Path, opened: &Arc<AtomicU64>) -> OpenAudio<AudioStream> {
    let path = path.to_path_buf();
    let opened = Arc::clone(opened);
    Arc::new(move |_, stream| {
        opened.fetch_add(1, Ordering::Relaxed);
        AudioStream::open_file(
            &path,
            Arc::new(WithPcm(NoDecoders)),
            RATE,
            stream,
            DecodePolicy::default(),
        )
        .map_err(crate::audio_windows::AudioWindowError::Decode)
    })
}

fn decoded_whole(path: &Path) -> DecodedAudioSources {
    let mut stream = AudioStream::open_file(
        path,
        Arc::new(WithPcm(NoDecoders)),
        RATE,
        None,
        DecodePolicy::default(),
    )
    .expect("opens");
    let mut all: Option<AudioBlock> = None;
    loop {
        match stream
            .decode_next(&CancelToken::default())
            .expect("decodes")
        {
            DecodeEvent::Audio(block) => match all.as_mut() {
                None => all = Some(block),
                Some(all) => {
                    for (into, from) in all.channels.iter_mut().zip(block.channels) {
                        into.extend(from);
                    }
                }
            },
            DecodeEvent::EndOfStream => break,
            DecodeEvent::Retry | DecodeEvent::Video(_) => {}
        }
    }
    let mut sources = DecodedAudioSources::new();
    sources.insert(
        alpha2_media::SourceId::new("audio-source").expect("id"),
        all.expect("samples"),
    );
    sources
}

fn mix_range<S: ProjectAudioSources>(mixer: &mut Mixer<S>, start: i64, blocks: usize) -> Vec<f32> {
    (0..blocks)
        .flat_map(|index| {
            let at = start + i64::try_from(index * MIX_BLOCK).expect("small");
            let block = mixer
                .block(at, MIX_BLOCK, &CancelToken::default())
                .expect("mixes");
            block.channels[0].clone()
        })
        .collect()
}

#[test]
fn the_preview_mix_reads_an_hour_of_audio_in_windows_with_the_samples_of_the_whole_source_mix() {
    let dir = std::env::temp_dir();
    let hour = dir.join(format!("alpha2-preview-hour-{}.wav", std::process::id()));
    let start = dir.join(format!("alpha2-preview-start-{}.wav", std::process::id()));
    write_wav(&hour, 3_600);
    write_wav(&start, 11);
    let budget = 4 << 20;
    let peak = Arc::new(AtomicU64::new(0));
    let sources = Peaked(windowed(&hour, budget), Arc::clone(&peak));
    let mut windowed = Mixer::new(hour_project(), sources).expect("mix");
    let mut whole = Mixer::new(hour_project(), decoded_whole(&start)).expect("mix");
    let ten_seconds = 10 * RATE as usize / MIX_BLOCK;
    let from_windows = mix_range(&mut windowed, 0, ten_seconds);
    let from_whole = mix_range(&mut whole, 0, ten_seconds);
    assert!(
        from_whole.iter().any(|sample| sample.abs() > 0.01),
        "the mix is not silent"
    );
    assert_eq!(from_windows, from_whole);
    // A second of mix at points across the hour, as seeks while playing read it.
    for minute in [7, 23, 41, 58, 12] {
        let at = i64::from(minute) * 60 * i64::from(RATE);
        let block = mix_range(&mut windowed, at, RATE as usize / MIX_BLOCK);
        assert!(
            block.iter().any(|sample| sample.abs() > 0.01),
            "minute {minute}"
        );
    }
    let peak = peak.load(Ordering::Relaxed);
    assert!(peak <= budget, "{peak} bytes held, over {budget}");
    let _ = std::fs::remove_file(hour);
    let _ = std::fs::remove_file(start);
}

fn scratch_wav(name: &str, seconds: u32) -> std::path::PathBuf {
    let path =
        std::env::temp_dir().join(format!("alpha2-preview-{name}-{}.wav", std::process::id()));
    write_wav(&path, seconds);
    path
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn ring_left(ring: &Ring, frames: std::ops::Range<u64>) -> Vec<f32> {
    frames.map(|frame| ring.get(frame)[0]).collect()
}

const RING_BLOCKS: usize = RING_FRAMES / MIX_BLOCK;
fn frames(count: usize) -> i64 {
    i64::try_from(count).expect("small")
}
const SECOND_TICKS: i64 = alpha2_time::TICKS_PER_SECOND;

#[test]
fn a_rebind_keeps_the_windows_of_the_sources_named() {
    let wav = scratch_wav("rebind", 20);
    let source = alpha2_media::SourceId::new("audio-source").expect("id");
    let opened = Arc::new(AtomicU64::new(0));
    let sources = WindowedAudioSources::new(RATE, 4 << 20, opener(&wav, &opened));
    let mut mixer = Mixer::new(hour_project(), sources).expect("mix");
    mix_range(&mut mixer, 0, 1);
    assert_eq!(opened.load(Ordering::Relaxed), 1);
    let path = wav.clone();
    let reopened = Arc::clone(&opened);
    mixer
        .replace(hour_project(), move |sources| {
            sources.rebind(opener(&path, &reopened), |_| true);
        })
        .expect("replaced");
    assert!(mixer.sources.block(&source, None, 0, MIX_BLOCK).is_some());
    mix_range(&mut mixer, frames(MIX_BLOCK), 1);
    assert_eq!(
        opened.load(Ordering::Relaxed),
        1,
        "a kept source opened again"
    );
    let path = wav.clone();
    let reopened = Arc::clone(&opened);
    mixer
        .replace(hour_project(), move |sources| {
            sources.rebind(opener(&path, &reopened), |_| false);
        })
        .expect("replaced");
    assert!(mixer.sources.block(&source, None, 0, MIX_BLOCK).is_none());
    assert_eq!(mixer.sources.retained_bytes, 0);
    mix_range(&mut mixer, 2 * frames(MIX_BLOCK), 1);
    assert_eq!(
        opened.load(Ordering::Relaxed),
        2,
        "a dropped source did not open again"
    );
    let _ = std::fs::remove_file(wav);
}

struct Watched(WindowedAudioSources<AudioStream>, Vec<i64>);

impl alpha2_media::AudioBlockProvider for Watched {
    fn block(
        &self,
        source: &alpha2_media::SourceId,
        stream: Option<u32>,
        start_sample: i64,
        frames: usize,
    ) -> Option<alpha2_media::AudioSpan<'_>> {
        self.0.block(source, stream, start_sample, frames)
    }
}

impl ProjectAudioSources for Watched {
    fn prepare(
        &mut self,
        needs: &[alpha2_engine::AudioNeed],
        cancel: &CancelToken,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let Some(earliest) = needs
            .iter()
            .map(|need| need.source_range.start().ticks())
            .min()
        {
            self.1.push(earliest);
        }
        self.0.prepare(needs, cancel).map_err(Into::into)
    }
}

#[test]
fn a_replacement_with_the_same_audio_graph_mixes_on_without_replaying_its_history() {
    let wav = scratch_wav("followed", 20);
    let sources = Watched(windowed(&wav, 4 << 20), Vec::new());
    let mut mixer = Mixer::new(hour_project(), sources).expect("mix");
    let at = 4 * frames(RATE as usize);
    mix_range(&mut mixer, at, 2);
    let next = at + 2 * frames(MIX_BLOCK);
    let block_tick = next * SECOND_TICKS / i64::from(RATE);
    let path = wav.clone();
    mixer
        .replace(project_reading_from(0), move |sources| {
            sources.0.rebind(opener(&path, &Arc::default()), |_| true);
        })
        .expect("replaced");
    mix_range(&mut mixer, next, 1);
    let earliest = *mixer.sources.1.last().expect("prepared");
    assert!(
        block_tick - earliest < SECOND_TICKS / 100,
        "the block at tick {block_tick} reads from tick {earliest}"
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn a_replaced_mix_goes_on_from_the_same_sample() {
    let wav = scratch_wav("replaced", 20);
    let ring = Arc::new(Ring::new());
    let mix = MixThread::spawn(
        Arc::clone(&ring),
        Mixer::new(hour_project(), windowed(&wav, 4 << 20)).expect("mix"),
        0,
        None,
    )
    .expect("mix thread");
    let full = RING_FRAMES as u64;
    wait_for("the ring fills", || {
        ring.written.load(Ordering::Acquire) == full
    });
    let path = wav.clone();
    mix.replace(project_reading_from(SECOND_TICKS), move |sources| {
        sources.rebind(opener(&path, &Arc::default()), |_| true);
    });
    let before = ring_left(&ring, 0..full);
    ring.read.store(full, Ordering::Release);
    wait_for("the ring fills again", || {
        ring.written.load(Ordering::Acquire) == 2 * full
    });
    let after = ring_left(&ring, full..2 * full);
    drop(mix);
    let mut old = Mixer::new(hour_project(), windowed(&wav, 4 << 20)).expect("mix");
    let mut new =
        Mixer::new(project_reading_from(SECOND_TICKS), windowed(&wav, 4 << 20)).expect("mix");
    assert_eq!(before, mix_range(&mut old, 0, RING_BLOCKS));
    assert_eq!(after, mix_range(&mut new, frames(RING_FRAMES), RING_BLOCKS));
    assert_ne!(
        after,
        mix_range(&mut old, frames(RING_FRAMES), RING_BLOCKS),
        "the two projects mix alike"
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn a_replacement_while_paused_plays_the_new_project_on_the_next_play() {
    let wav = scratch_wav("paused", 20);
    let ring = Arc::new(Ring::new());
    let mix = MixThread::spawn(
        Arc::clone(&ring),
        Mixer::new(hour_project(), windowed(&wav, 4 << 20)).expect("mix"),
        0,
        None,
    )
    .expect("mix thread");
    let full = RING_FRAMES as u64;
    wait_for("the ring fills", || {
        ring.written.load(Ordering::Acquire) == full
    });
    mix.pause();
    let path = wav.clone();
    mix.replace(project_reading_from(SECOND_TICKS), move |sources| {
        sources.rebind(opener(&path, &Arc::default()), |_| true);
    });
    std::thread::sleep(Duration::from_millis(20));
    let origin = mix.reposition(i64::from(RATE));
    assert_eq!(origin, full);
    wait_for("the ring fills after the play", || {
        ring.written.load(Ordering::Acquire) == origin + full
    });
    let played = ring_left(&ring, origin..origin + full);
    drop(mix);
    let mut new =
        Mixer::new(project_reading_from(SECOND_TICKS), windowed(&wav, 4 << 20)).expect("mix");
    assert_eq!(played, mix_range(&mut new, i64::from(RATE), RING_BLOCKS));
    let _ = std::fs::remove_file(wav);
}

fn mix_span<S: ProjectAudioSources>(mixer: &mut Mixer<S>, start: i64, end: i64) -> Vec<f32> {
    let mut samples = Vec::new();
    let mut at = start;
    while at < end {
        let wanted = usize::try_from(end - at).expect("ahead").min(MIX_BLOCK);
        let block = mixer
            .block(at, wanted, &CancelToken::default())
            .expect("mixes");
        samples.extend_from_slice(&block.channels[0]);
        at += frames(block.channels[0].len());
    }
    samples
}

#[test]
fn a_looped_mix_is_the_range_repeated_sample_for_sample() {
    let wav = scratch_wav("looped", 20);
    let (start, end) = (i64::from(RATE) / 3, i64::from(RATE) / 3 + 2_500);
    let ring = Arc::new(Ring::new());
    let mix = MixThread::spawn(
        Arc::clone(&ring),
        Mixer::new(hour_project(), windowed(&wav, 4 << 20)).expect("mix"),
        0,
        None,
    )
    .expect("mix thread");
    mix.pause();
    mix.set_loop(Some((start, end)));
    let origin = mix.reposition(start);
    let length = u64::try_from(end - start).expect("length");
    wait_for("two rounds are mixed", || {
        ring.written.load(Ordering::Acquire) > origin + 2 * length
    });
    let played = ring_left(&ring, origin..origin + 2 * length + 1);
    drop(mix);
    let round = |mixer: &mut Mixer<WindowedAudioSources<AudioStream>>| mix_span(mixer, start, end);
    let mut once = Mixer::new(hour_project(), windowed(&wav, 4 << 20)).expect("mix");
    let mut again = Mixer::new(hour_project(), windowed(&wav, 4 << 20)).expect("mix");
    let first = round(&mut once);
    assert!(
        first.iter().any(|sample| sample.abs() > 0.01),
        "the range is silent"
    );
    let length = first.len();
    assert_eq!(played[..length], first[..]);
    assert_eq!(played[length..2 * length], round(&mut again)[..]);
    assert_eq!(
        played[2 * length],
        first[0],
        "the third round starts at the start"
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn the_heard_position_wraps_with_the_mix() {
    let looped = Some((1_000, 1_500));
    assert_eq!(looped_sample(999, looped), 999);
    assert_eq!(looped_sample(1_499, looped), 1_499);
    assert_eq!(looped_sample(1_500, looped), 1_000);
    assert_eq!(looped_sample(2_250, looped), 1_250);
    assert_eq!(looped_sample(2_250, None), 2_250);
    assert_eq!(looped_sample(2_250, Some((1_500, 1_500))), 2_250);
}

fn metered(
    name: &str,
    levels: bool,
) -> (
    std::path::PathBuf,
    Arc<Ring>,
    MixThread<WindowedAudioSources<AudioStream>>,
) {
    let wav = scratch_wav(name, 20);
    let ring = Arc::new(Ring::new());
    let mix = MixThread::spawn(
        Arc::clone(&ring),
        Mixer::new(hour_project(), windowed(&wav, 4 << 20)).expect("mix"),
        0,
        None,
    )
    .expect("mix thread");
    mix.pause();
    mix.set_levels(levels);
    (wav, ring, mix)
}

fn mixed(ring: &Ring, from: u64, blocks: u64) {
    wait_for("the blocks are mixed", || {
        ring.written.load(Ordering::Acquire) >= from + blocks * MIX_BLOCK as u64
    });
}

#[test]
fn levels_are_handed_out_when_the_heard_position_reaches_them() {
    let (wav, ring, mix) = metered("levels", true);
    let origin = mix.reposition(0);
    mixed(&ring, origin, 4);
    let first = mix.levels_before(origin);
    assert_eq!(first.len(), 1);
    assert_eq!((first[0].start_sample, first[0].frames), (0, MIX_BLOCK));
    let next = mix.levels_before(origin + 2 * MIX_BLOCK as u64);
    assert_eq!(
        next.iter()
            .map(|block| block.start_sample)
            .collect::<Vec<_>>(),
        [frames(MIX_BLOCK), frames(2 * MIX_BLOCK)]
    );
    assert_eq!(
        mix.levels_before(origin + 2 * MIX_BLOCK as u64),
        Vec::<BlockLevels>::new()
    );
    for (index, block) in first.iter().chain(&next).enumerate() {
        let master = block.nodes.last().expect("the master");
        assert_eq!(master.node, None);
        assert!(block.nodes.len() >= 2, "{:?}", block.nodes);
        let start = origin + (index * MIX_BLOCK) as u64;
        let peak = ring_left(&ring, start..start + MIX_BLOCK as u64)
            .into_iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.01, "block {index} is silent");
        assert_eq!(master.peak[0], peak, "block {index}");
    }
    drop(mix);
    let _ = std::fs::remove_file(wav);
}

#[test]
fn a_reposition_drops_the_levels_of_what_was_not_played() {
    let (wav, ring, mix) = metered("levels-reposition", true);
    let origin = mix.reposition(0);
    mixed(&ring, origin, 4);
    let moved = mix.reposition(frames(RATE as usize));
    assert_eq!(
        mix.levels_before(moved.saturating_sub(1)),
        Vec::<BlockLevels>::new()
    );
    mixed(&ring, moved, 1);
    let heard = mix.levels_before(moved);
    assert_eq!(
        heard
            .iter()
            .map(|block| block.start_sample)
            .collect::<Vec<_>>(),
        [i64::from(RATE)]
    );
    drop(mix);
    let _ = std::fs::remove_file(wav);
}

#[test]
fn levels_off_measures_nothing() {
    let (wav, ring, mix) = metered("levels-off", false);
    let origin = mix.reposition(0);
    mixed(&ring, origin, 4);
    assert_eq!(mix.levels_before(u64::MAX), Vec::<BlockLevels>::new());
    mix.set_levels(true);
    let origin = mix.reposition(0);
    mixed(&ring, origin, 2);
    mix.set_levels(false);
    assert_eq!(mix.levels_before(u64::MAX), Vec::<BlockLevels>::new());
    drop(mix);
    let _ = std::fs::remove_file(wav);
}

#[test]
fn the_heard_position_is_behind_what_the_output_took_by_its_delay() {
    let path = std::env::temp_dir().join(format!("alpha2-heard-behind-{}.wav", std::process::id()));
    write_wav_of(&path, 20, |_| 0);
    let started = PreviewAudio::start(hour_project(), windowed(&path, 1 << 20), 0, None, false);
    let mut preview = match started {
        Ok(preview) => preview,
        Err(error) => {
            alpha2_test_support::skip!(alpha2_test_support::Capability::AudioOutput, "{error}");
            return;
        }
    };
    wait_for("the output says its delay", || {
        preview.host.output_delay().is_some()
    });
    let behind = |preview: &PreviewAudio<_>| {
        let taken = preview.taken_run_sample();
        taken - preview.heard_run_sample()
    };
    let delay = preview.host.output_delay().expect("known");
    let wanted = samples_in(delay, RATE);
    assert!(wanted > 0);
    let measured = behind(&preview);
    assert!(
        (measured - wanted).abs() <= 2_400,
        "{measured}, not {wanted}"
    );
    preview.set_offset(100);
    let shifted = behind(&preview);
    assert!(
        (shifted - wanted - 4_800).abs() <= 2_400,
        "{shifted}, not {wanted} and 4800"
    );
    drop(preview);
    let _ = std::fs::remove_file(path);
}
