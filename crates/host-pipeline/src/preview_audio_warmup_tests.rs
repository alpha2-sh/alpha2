use std::sync::atomic::AtomicBool;

use alpha2_media::{DecodeError, DecodeRequest, DecodeResult, SpeakerLayout, StreamInfo};
use alpha2_model::{AudioEffect, Detector, Limiter};
use alpha2_time::MediaTime;

use super::super::warmup::{Place, SecondMix};
use super::*;
use crate::audio_windows::{AudioWindowError, WindowedAudioDecoder};

const FADE: usize = 240;

#[derive(Default)]
struct Probe {
    opened: AtomicU64,
    closed: AtomicU64,
    decoded: AtomicU64,
    stops_at: Mutex<Option<u64>>,
}

impl Probe {
    fn open_now(&self) -> u64 {
        self.opened.load(Ordering::SeqCst) - self.closed.load(Ordering::SeqCst)
    }

    fn decoded(&self) -> u64 {
        self.decoded.load(Ordering::SeqCst)
    }

    fn is_stopped(&self) -> bool {
        lock(&self.stops_at).is_some_and(|stop| self.decoded() >= stop)
    }
}

struct SlowStream {
    stream: AudioStream,
    per_second: Duration,
    probe: Arc<Probe>,
}

impl SlowStream {
    fn wait_for(&self, event: &DecodeEvent, cancel: &CancelToken) {
        if let DecodeEvent::Audio(block) = event {
            let frames = u32::try_from(block.channels[0].len()).expect("small");
            self.probe
                .decoded
                .fetch_add(u64::from(frames), Ordering::SeqCst);
            std::thread::sleep(self.per_second * frames / RATE);
            while self.probe.is_stopped() && !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

impl Drop for SlowStream {
    fn drop(&mut self) {
        self.probe.closed.fetch_add(1, Ordering::SeqCst);
    }
}

impl Decoder for SlowStream {
    fn streams(&self) -> &[StreamInfo] {
        Decoder::streams(&self.stream)
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        Decoder::flush(&mut self.stream)
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        let result = Decoder::seek(&mut self.stream, request, cancel)?;
        self.wait_for(&result.event, cancel);
        Ok(result)
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        let event = Decoder::decode_next(&mut self.stream, cancel)?;
        self.wait_for(&event, cancel);
        Ok(event)
    }
}

impl WindowedAudioDecoder for SlowStream {
    fn channels(&self) -> usize {
        self.stream.channels()
    }

    fn speakers(&self) -> SpeakerLayout {
        self.stream.speakers()
    }
}

type SlowSources = WindowedAudioSources<SlowStream>;

fn slow_opener(path: &Path, ms_per_second: u64, probe: &Arc<Probe>) -> OpenAudio<SlowStream> {
    let open = opener(path, &Arc::default());
    let probe = Arc::clone(probe);
    Arc::new(move |source, stream| {
        let stream = open(source, stream)?;
        probe.opened.fetch_add(1, Ordering::SeqCst);
        Ok(SlowStream {
            stream,
            per_second: Duration::from_millis(ms_per_second),
            probe: Arc::clone(&probe),
        })
    })
}

const LESS_THAN_THE_SETTLING_HISTORY: u64 = 512 << 10;

struct Preview {
    wav: std::path::PathBuf,
    ring: Arc<Ring>,
    mix: MixThread<SlowSources>,
    probe: Arc<Probe>,
}

impl Preview {
    fn start(name: &str, at: i64, looped: Option<(i64, i64)>, ms_per_second: u64) -> Self {
        Self::of(hour_project(), name, at, looped, ms_per_second)
    }

    fn of(
        project: EngineProject,
        name: &str,
        at: i64,
        looped: Option<(i64, i64)>,
        ms_per_second: u64,
    ) -> Self {
        let wav = scratch_tone(name, 14, 220.0);
        let ring = Arc::new(Ring::new());
        let probe = Arc::default();
        let sources = WindowedAudioSources::new(
            RATE,
            LESS_THAN_THE_SETTLING_HISTORY,
            slow_opener(&wav, ms_per_second, &probe),
        );
        let mixer = Mixer::new(project, sources).expect("mix");
        let mix = MixThread::spawn(Arc::clone(&ring), mixer, at, looped).expect("mix thread");
        wait_for("the ring fills", || {
            assert_eq!(*lock(&mix.failure), None);
            ring.free() < MIX_BLOCK as u64
        });
        Self {
            wav,
            ring,
            mix,
            probe,
        }
    }

    fn replace(&self, project: EngineProject, ms_per_second: u64) -> Arc<Probe> {
        let probe = Arc::default();
        let open = slow_opener(&self.wav, ms_per_second, &probe);
        self.mix.replace(project, move |sources| {
            sources.rebind(Arc::clone(&open), |_| true);
        });
        probe
    }

    fn old_mix_closes(&self) {
        wait_for("the old mix closes", || self.probe.open_now() == 0);
    }

    fn plays_on(&self, frames: usize) {
        let until = self.ring.read.load(Ordering::Acquire) + frames as u64;
        wait_for("the output plays on", || {
            self.ring.read.load(Ordering::Acquire) >= until
        });
    }

    fn short(&self) -> u64 {
        self.ring.short.load(Ordering::Relaxed)
    }

    fn failure(&self) -> Option<MixFailure> {
        lock(&self.mix.failure).clone()
    }

    fn replacement_error(&self) -> String {
        let mut error = None;
        wait_for("the replacement's failure is reported", || {
            error = lock(&self.mix.control.0).take_replacement_error();
            error.is_some()
        });
        assert_eq!(self.failure(), None);
        error.expect("reported")
    }

    fn replace_unreadable(&self, project: EngineProject) -> Arc<AtomicU64> {
        let refused = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&refused);
        let open: OpenAudio<SlowStream> = Arc::new(move |source, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Err(AudioWindowError::MissingInput(format!(
                "{source} has no file"
            )))
        });
        self.mix.replace(project, move |sources| {
            sources.rebind(Arc::clone(&open), |_| true);
        });
        refused
    }

    fn reference(&self, project: EngineProject, start: i64, frames: usize) -> Vec<f32> {
        let mut mixer = Mixer::new(project, windowed(&self.wav, 4 << 20)).expect("mix");
        let mut samples = mix_range(&mut mixer, start, frames.div_ceil(MIX_BLOCK));
        samples.truncate(frames);
        samples
    }

    fn end(self) {
        let Self { wav, mix, .. } = self;
        drop(mix);
        let _ = std::fs::remove_file(wav);
    }
}

struct Listener {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Vec<f32>>,
}

impl Listener {
    fn start(ring: &Arc<Ring>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let mut source = RingSource(Arc::clone(ring));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let context = ProcessCtx {
                position: MediaTime::ZERO,
                sample_position: 0,
                sample_rate: RATE,
                transport: TransportState::Playing,
            };
            let mut heard = Vec::new();
            let mut block = vec![0.0; RATE as usize / 100];
            let mut right = block.clone();
            while !stopped.load(Ordering::Acquire) {
                source.render(&context, [&mut block, &mut right]);
                heard.extend_from_slice(&block);
                std::thread::sleep(Duration::from_millis(10));
            }
            heard
        });
        Self { stop, thread }
    }

    fn stop(self) -> Vec<f32> {
        self.stop.store(true, Ordering::Release);
        self.thread.join().expect("listener")
    }
}

fn scratch_tone(name: &str, seconds: u32, hertz: f32) -> std::path::PathBuf {
    #[expect(clippy::cast_possible_truncation, reason = "a 16-bit sample")]
    let tone = |index: u32| {
        let turns = f64::from(index) * f64::from(hertz) / 8_000.0;
        ((turns * std::f64::consts::TAU).sin() * 8_000.0) as i16
    };
    let path =
        std::env::temp_dir().join(format!("alpha2-warmup-{name}-{}.wav", std::process::id()));
    write_wav_of(&path, seconds, tone);
    path
}

fn edited(edit: impl FnOnce(&mut Project)) -> EngineProject {
    let mut project = hour_project().project().clone();
    edit(&mut project);
    EngineProject::new(project).expect("snapshot")
}

fn reverberant(mix: f32) -> EngineProject {
    edited(|project| {
        project.timeline.tracks[1].audio.effects = vec![AudioEffect::Reverb {
            room_size: 0.9,
            damping: 0.1,
            mix: mix.into(),
        }];
    })
}

fn processed() -> EngineProject {
    let mut project = reverberant(0.5).project().clone();
    project.audio.effects = vec![AudioEffect::Compressor {
        threshold_db: (-20.0).into(),
        ratio: 3.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 5.0,
        release_ms: 100.0,
        lookahead_ms: 5.0,
        detector: Detector::Peak,
        detector_filter: None,
        sidechain: None,
    }];
    project.audio.limiter = Some(Limiter {
        threshold: 0.5,
        release_ms: 50.0,
    });
    EngineProject::new(project).expect("snapshot")
}

fn first_difference(heard: &[f32], from: &[f32]) -> usize {
    heard
        .iter()
        .zip(from)
        .position(|(heard, from)| heard.to_bits() != from.to_bits())
        .expect("the new mix is heard")
}

fn widest_gap(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .fold(0.0, |widest, (a, b)| widest.max((a - b).abs()))
}

fn widest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .fold(0.0, |widest, pair| widest.max((pair[1] - pair[0]).abs()))
}

#[test]
fn a_mix_with_another_audio_graph_fades_in_settled_without_a_shortfall() {
    let start = 8 * i64::from(RATE);
    let preview = Preview::start("fades-in", start, None, 50);
    let listener = Listener::start(&preview.ring);
    let opened = preview.replace(processed(), 50);
    preview.old_mix_closes();
    preview.plays_on(RING_FRAMES + 6 * MIX_BLOCK);
    let heard = listener.stop();
    assert_eq!(preview.short(), 0);
    assert_eq!(preview.failure(), None);
    assert_eq!(opened.open_now(), 1);

    let old = preview.reference(hour_project(), start, heard.len());
    let new = preview.reference(processed(), start, heard.len());
    let swap = first_difference(&heard, &old) / MIX_BLOCK * MIX_BLOCK;
    assert!(heard.len() > swap + 4 * MIX_BLOCK, "swapped at {swap}");
    let settled = swap + FADE..heard.len();
    let gap = widest_gap(&heard[settled.clone()], &new[settled]);
    assert!(gap < 1e-5, "{gap} off a mix that played from the start");
    let fading = swap - 1..swap + FADE + 1;
    let gentlest = widest_step(&old).max(widest_step(&new));
    #[expect(clippy::cast_precision_loss, reason = "a block length")]
    let fade_step = widest_gap(&old[fading.clone()], &new[fading.clone()])
        * std::f32::consts::FRAC_PI_2
        / FADE as f32;
    let step = widest_step(&heard[fading]);
    assert!(
        step <= gentlest + fade_step + 1e-6,
        "a step of {step} where the mixes step by {gentlest} at most"
    );
    preview.end();
}

#[test]
fn rapid_replacements_with_other_audio_graphs_end_in_the_last_one_without_a_shortfall() {
    let start = 8 * i64::from(RATE);
    let preview = Preview::start("rapid", start, None, 50);
    preview.mix.set_levels(true);
    let listener = Listener::start(&preview.ring);
    let mix_of = |index: u16| 0.2 + f32::from(index) * 0.03;
    let mut opened = Vec::new();
    for index in 0..20 {
        opened.push(preview.replace(reverberant(mix_of(index)), 50));
        std::thread::sleep(Duration::from_millis(10));
    }
    preview.old_mix_closes();
    preview.plays_on(RING_FRAMES + 6 * MIX_BLOCK);
    let heard = listener.stop();
    assert_eq!(preview.short(), 0);
    assert_eq!(preview.failure(), None);
    let last = opened.pop().expect("replaced");
    assert_eq!(last.open_now(), 1);
    assert!(opened.iter().all(|probe| probe.open_now() == 0));
    let new = preview.reference(reverberant(mix_of(19)), start, heard.len());
    let tail = heard.len() - 4 * MIX_BLOCK..heard.len();
    let gap = widest_gap(&heard[tail.clone()], &new[tail]);
    assert!(gap < 1e-5, "{gap} off a mix that played from the start");
    let blocks = preview.mix.levels_before(u64::MAX);
    assert!(blocks.len() > 8, "{} blocks measured", blocks.len());
    for pair in blocks.windows(2) {
        assert_eq!(
            pair[1].start_sample,
            pair[0].start_sample + frames(pair[0].frames)
        );
    }
    preview.end();
}

#[test]
fn a_reposition_during_a_warmup_plays_the_new_project_at_once() {
    let preview = Preview::start("reposition", 8 * i64::from(RATE), None, 0);
    let opened = preview.replace(reverberant(0.5), 1_000);
    wait_for("the warmup decodes", || opened.decoded() > 0);
    let target = i64::from(RATE) / 10;
    let asked = Instant::now();
    let origin = preview.mix.reposition(target);
    mixed(&preview.ring, origin, 4);
    assert!(asked.elapsed() < Duration::from_secs(4));
    let played = ring_left(&preview.ring, origin..origin + 4 * MIX_BLOCK as u64);
    assert_eq!(
        played,
        preview.reference(reverberant(0.5), target, 4 * MIX_BLOCK)
    );
    assert_eq!(preview.failure(), None);
    preview.end();
}

#[test]
fn a_pause_during_a_warmup_stops_it_and_the_next_play_plays_the_new_project() {
    let preview = Preview::start("pause", 8 * i64::from(RATE), None, 0);
    let opened = preview.replace(reverberant(0.5), 200);
    wait_for("the warmup decodes", || opened.decoded() > 0);
    preview.mix.pause();
    wait_for("the warmup closes", || opened.open_now() == 0);
    let decoded = opened.decoded();
    assert!(decoded < 8 * u64::from(RATE), "it settled before the pause");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(opened.decoded(), decoded);
    let target = i64::from(RATE) / 10;
    let origin = preview.mix.reposition(target);
    mixed(&preview.ring, origin, 2);
    assert_eq!(
        ring_left(&preview.ring, origin..origin + 2 * MIX_BLOCK as u64),
        preview.reference(reverberant(0.5), target, 2 * MIX_BLOCK)
    );
    preview.end();
}

#[test]
fn dropping_the_mix_during_a_warmup_ends_both_threads_and_closes_every_decoder() {
    let preview = Preview::start("drop", 8 * i64::from(RATE), None, 0);
    let opened = preview.replace(reverberant(0.5), 1_000);
    wait_for("the warmup decodes", || opened.decoded() > 0);
    let Preview {
        wav,
        ring,
        mix,
        probe,
    } = preview;
    let control = Arc::downgrade(&mix.control);
    let dropping = Instant::now();
    drop(mix);
    assert!(dropping.elapsed() < Duration::from_secs(2));
    assert_eq!((probe.open_now(), opened.open_now()), (0, 0));
    assert_eq!(control.strong_count(), 0);
    assert_eq!(Arc::strong_count(&ring), 1);
    let _ = std::fs::remove_file(wav);
}

#[test]
fn a_replacement_that_cannot_mix_is_reported_and_the_old_mix_plays_on() {
    let start = i64::from(RATE);
    let preview = Preview::start("missing", start, None, 0);
    let listener = Listener::start(&preview.ring);
    preview.replace_unreadable(reverberant(0.5));
    let error = preview.replacement_error();
    assert!(error.contains("audio-source has no file"), "{error}");
    preview.plays_on(RATE as usize / 4);
    preview.replace(reverberant(0.25), 0);
    preview.old_mix_closes();
    preview.plays_on(RING_FRAMES + 6 * MIX_BLOCK);
    let heard = listener.stop();
    assert_eq!(preview.short(), 0);
    let old = preview.reference(hour_project(), start, heard.len());
    assert!(first_difference(&heard, &old) > RATE as usize / 4);
    let new = preview.reference(reverberant(0.25), start, heard.len());
    let tail = heard.len() - 4 * MIX_BLOCK..heard.len();
    assert_eq!(heard[tail.clone()], new[tail]);
    preview.end();
}

#[test]
fn a_mix_slower_than_it_plays_is_given_up_and_the_old_mix_plays_on() {
    let preview = Preview::start("too-slow", 0, None, 0);
    let listener = Listener::start(&preview.ring);
    let opened = preview.replace(reverberant(0.5), 1_500);
    let error = preview.replacement_error();
    assert!(error.contains("slower than it plays"), "{error}");
    wait_for("the warmup closes", || opened.open_now() == 0);
    let heard = listener.stop();
    assert_eq!(preview.short(), 0);
    assert_eq!(heard, preview.reference(hour_project(), 0, heard.len()));
    preview.end();
}

#[test]
fn a_looped_mix_takes_another_audio_graph_across_its_wrap_without_a_shortfall() {
    let (start, end) = (i64::from(RATE) / 8, i64::from(RATE) / 8 + 30_500);
    let preview = Preview::start("loop", start, Some((start, end)), 50);
    let listener = Listener::start(&preview.ring);
    preview.replace(reverberant(0.5), 50);
    preview.old_mix_closes();
    let round = usize::try_from(end - start).expect("small");
    preview.plays_on(RING_FRAMES + 3 * round);
    let heard = listener.stop();
    assert_eq!(preview.short(), 0);
    let mut mixer = Mixer::new(reverberant(0.5), windowed(&preview.wav, 4 << 20)).expect("mix");
    let new = mix_span(&mut mixer, start, end);
    let rounds = heard.len() / round;
    assert_eq!(heard[(rounds - 1) * round..rounds * round], new[..]);
    preview.end();
}

#[test]
fn a_mix_slower_than_it_plays_is_taken_over_at_the_start_of_a_loop() {
    let start = i64::from(RATE) / 20;
    let preview = Preview::start("slow-loop", start, Some((start, start + 2_500)), 0);
    let listener = Listener::start(&preview.ring);
    preview.replace(reverberant(0.5), 1_500);
    preview.old_mix_closes();
    listener.stop();
    assert_eq!(preview.failure(), None);
    preview.end();
}

#[test]
fn a_new_mix_past_the_end_of_its_source_plays_the_tail() {
    let source_end = 14 * i64::from(RATE);
    let start = source_end - frames(4 * MIX_BLOCK);
    let preview = Preview::start("source-end", start, None, 0);
    preview.replace(reverberant(0.5), 0);
    wait_for("the new mix waits for its place", || {
        matches!(lock(&preview.mix.control.0).second, SecondMix::Ready(_))
    });
    let taken_over = preview.ring.written.load(Ordering::Acquire);
    preview.ring.read.store(taken_over, Ordering::Release);
    preview.old_mix_closes();
    let tail = taken_over + 2 * MIX_BLOCK as u64;
    mixed(&preview.ring, tail, 4);
    let heard = ring_left(&preview.ring, tail..tail + 4 * MIX_BLOCK as u64);
    assert_eq!(preview.failure(), None);
    let before = usize::try_from(tail).expect("small");
    assert!(start + frames(before) > source_end);
    let new = preview.reference(reverberant(0.5), start, before + heard.len());
    assert!(new[before..].iter().any(|sample| sample.abs() > 1e-4));
    let gap = widest_gap(&heard, &new[before..]);
    assert!(gap < 1e-5, "{gap}");
    preview.end();
}

#[test]
fn a_relink_that_came_with_a_skipped_project_is_kept_by_the_next_one() {
    let start = i64::from(RATE);
    let preview = Preview::start("relink", start, None, 0);
    let relinked = scratch_tone("relinked", 14, 330.0);
    let slow = Arc::default();
    let open = slow_opener(&relinked, 1_000, &slow);
    preview.mix.replace(reverberant(0.5), move |sources| {
        sources.rebind(Arc::clone(&open), |_| false);
    });
    wait_for("the warmup decodes", || slow.decoded() > 0);
    let listener = Listener::start(&preview.ring);
    let open = slow_opener(&relinked, 0, &Arc::default());
    preview.mix.replace(hour_project(), move |sources| {
        sources.rebind(Arc::clone(&open), |_| true);
    });
    preview.old_mix_closes();
    preview.plays_on(RING_FRAMES + 6 * MIX_BLOCK);
    let heard = listener.stop();
    assert_eq!(preview.short(), 0);
    let mut mixer = Mixer::new(hour_project(), windowed(&relinked, 4 << 20)).expect("mix");
    let new = mix_range(&mut mixer, start, heard.len() / MIX_BLOCK);
    let tail = new.len() - 4 * MIX_BLOCK..new.len();
    assert_eq!(heard[tail.clone()], new[tail]);
    preview.end();
    let _ = std::fs::remove_file(relinked);
}

#[test]
fn places_follow_the_blocks_of_a_loop() {
    let looped = Some((1_000, 3_500));
    let at = Place {
        ring_frame: 10_000,
        sample: 2_024,
        looped,
    };
    assert_eq!(at.block_frames(), MIX_BLOCK);
    let (next, wrapped) = at.after(MIX_BLOCK);
    assert_eq!(
        (next.ring_frame, next.sample, wrapped),
        (11_024, 3_048, false)
    );
    assert_eq!(next.block_frames(), 452);
    let (first, wrapped) = next.after(452);
    assert_eq!(
        (first.ring_frame, first.sample, wrapped),
        (11_476, 1_000, true)
    );
    assert_eq!(at.next_loop_start(), first);
    let live = Place {
        ring_frame: 11_476 + 2 * 2_500 + 1_024,
        sample: 2_024,
        looped,
    };
    assert_eq!(first.in_the_round_of(live).ring_frame, 11_476 + 2 * 2_500);
}

fn quieter(project: &EngineProject, step: u16) -> EngineProject {
    let mut project = project.project().clone();
    project.timeline.tracks[1].audio.gain = (0.9 - f32::from(step % 8) * 0.05).into();
    EngineProject::new(project).expect("snapshot")
}

fn update_until_taken_over(preview: &Preview, probe: &Probe, update: impl Fn(u16)) -> u16 {
    let taken_over = || preview.probe.open_now() == 0;
    *lock(&probe.stops_at) = Some(1);
    update(0);
    for step in 1..200 {
        wait_for("the second mix goes on", || {
            taken_over()
                || probe.is_stopped()
                || matches!(lock(&preview.mix.control.0).second, SecondMix::Ready(_))
        });
        if taken_over() {
            *lock(&probe.stops_at) = None;
            return step - 1;
        }
        update(step);
        *lock(&probe.stops_at) = Some(probe.decoded() + 4 * MIX_BLOCK as u64);
        preview
            .ring
            .read
            .fetch_add(MIX_BLOCK as u64, Ordering::AcqRel);
        wait_for("a block is mixed", || {
            taken_over() || preview.ring.free() < MIX_BLOCK as u64
        });
    }
    panic!("no takeover after 200 updates");
}

fn latest_blocks(preview: &Preview) -> (i64, Vec<f32>) {
    let mut from = 0;
    for _ in 0..2 {
        from = preview.ring.written.load(Ordering::Acquire);
        preview.ring.read.store(from, Ordering::Release);
        mixed(&preview.ring, from, RING_BLOCKS as u64);
    }
    let samples = ring_left(&preview.ring, from..from + RING_FRAMES as u64);
    (i64::try_from(from).expect("small"), samples)
}

#[test]
fn updates_with_the_waiting_audio_graph_do_not_hold_up_its_takeover() {
    let start = 8 * i64::from(RATE);
    let preview = Preview::start("stream", start, None, 0);
    let probe = Arc::new(Probe::default());
    let last = update_until_taken_over(&preview, &probe, |step| {
        let open = slow_opener(&preview.wav, 0, &probe);
        preview
            .mix
            .replace(quieter(&reverberant(0.5), step), move |sources| {
                sources.rebind(Arc::clone(&open), |_| true);
            });
    });
    assert_eq!(probe.opened.load(Ordering::SeqCst), 1, "it started over");
    let (from, heard) = latest_blocks(&preview);
    let project = quieter(&reverberant(0.5), last);
    let new = preview.reference(
        project,
        start,
        usize::try_from(from).expect("ahead") + RING_FRAMES,
    );
    let gap = widest_gap(&heard, &new[new.len() - RING_FRAMES..]);
    assert!(gap < 1e-5, "{gap} off a mix that played from the start");
    assert_eq!(preview.failure(), None);
    preview.end();
}

#[test]
fn a_relink_among_updates_with_the_waiting_audio_graph_is_heard_after_the_takeover() {
    const RELINKED_AT: u16 = 12;
    let start = 8 * i64::from(RATE);
    let preview = Preview::start("stream-relink", start, None, 0);
    let relinked = scratch_tone("stream-relinked", 14, 330.0);
    let probe = Arc::new(Probe::default());
    let last = update_until_taken_over(&preview, &probe, |step| {
        let path = if step < RELINKED_AT {
            &preview.wav
        } else {
            &relinked
        };
        let open = slow_opener(path, 0, &probe);
        preview
            .mix
            .replace(quieter(&reverberant(0.0), step), move |sources| {
                sources.rebind(Arc::clone(&open), |_| step != RELINKED_AT);
            });
    });
    assert!(last > RELINKED_AT, "taken over before the relink");
    let (from, heard) = latest_blocks(&preview);
    let project = quieter(&reverberant(0.0), last);
    let mut mixer = Mixer::new(project, windowed(&relinked, 4 << 20)).expect("mix");
    let new = mix_range(&mut mixer, start + from, RING_BLOCKS);
    let gap = widest_gap(&heard, &new);
    assert!(gap < 1e-5, "{gap} off the relinked source");
    preview.end();
    let _ = std::fs::remove_file(relinked);
}

#[test]
fn a_replacement_that_keeps_failing_alike_is_reported_once() {
    let preview = Preview::start("failing-alike", i64::from(RATE), None, 0);
    preview.replace_unreadable(quieter(&reverberant(0.5), 0));
    preview.replacement_error();
    let error = || lock(&preview.mix.control.0).take_replacement_error();
    for step in 1..4 {
        let refused = preview.replace_unreadable(quieter(&reverberant(0.5), step));
        wait_for("the update fails too", || {
            refused.load(Ordering::SeqCst) > 0
                && matches!(lock(&preview.mix.control.0).second, SecondMix::Absent)
        });
        assert_eq!(error(), None);
    }
    preview.replace_unreadable(reverberant(0.25));
    preview.replacement_error();
    preview.end();
}

#[test]
fn an_unread_failure_is_not_reported_once_a_newer_project_plays() {
    let preview = Preview::start("unread-failure", 8 * i64::from(RATE), None, 0);
    let unread = || {
        lock(&preview.mix.control.0)
            .replacement_error
            .as_ref()
            .is_some_and(|error| !error.taken)
    };
    preview.replace_unreadable(reverberant(0.5));
    wait_for("the replacement fails", unread);
    preview.replace(hour_project(), 0);
    wait_for("a followed project clears it", || !unread());
    preview.replace_unreadable(reverberant(0.5));
    wait_for("the replacement fails again", unread);
    preview.mix.pause();
    preview.replace(reverberant(0.5), 0);
    let origin = preview.mix.reposition(i64::from(RATE));
    mixed(&preview.ring, origin, 2);
    assert!(!unread());
    assert_eq!(preview.failure(), None);
    preview.end();
}

#[test]
fn an_update_the_playing_mix_can_follow_is_heard_after_a_replacement_failed() {
    let start = 8 * i64::from(RATE);
    let preview = Preview::start("back-again", start, None, 0);
    let relinked = scratch_tone("back-again-relinked", 14, 330.0);
    preview.mix.replace(reverberant(0.5), |sources| {
        let open: OpenAudio<SlowStream> =
            Arc::new(|source, _| Err(AudioWindowError::MissingInput(source.to_string())));
        sources.rebind(open, |_| false);
    });
    preview.replacement_error();
    assert_eq!(preview.probe.closed.load(Ordering::SeqCst), 0);
    let probe = Arc::new(Probe::default());
    let open = slow_opener(&relinked, 0, &probe);
    let project = quieter(&hour_project(), 3);
    preview.mix.replace(project.clone(), move |sources| {
        sources.rebind(Arc::clone(&open), |_| true);
    });
    preview.old_mix_closes();
    let (from, heard) = latest_blocks(&preview);
    let mut mixer = Mixer::new(project, windowed(&relinked, 4 << 20)).expect("mix");
    let new = mix_range(&mut mixer, start + from, RING_BLOCKS);
    let gap = widest_gap(&heard, &new);
    assert!(gap < 1e-5, "{gap} off the relinked source");
    assert_eq!(probe.opened.load(Ordering::SeqCst), 1);
    preview.end();
    let _ = std::fs::remove_file(relinked);
}

fn plays_or_fails(preview: &Preview, blocks: u64) -> Option<MixFailure> {
    let until = preview.ring.written.load(Ordering::Acquire) + blocks * MIX_BLOCK as u64;
    wait_for("the mix goes on or stops", || {
        preview.failure().is_some_and(|failure| failure.stopped)
            || preview.ring.written.load(Ordering::Acquire) >= until
    });
    preview.failure()
}

#[test]
fn a_seek_mixes_whatever_a_replacement_could_settle() {
    let rate = i64::from(RATE);
    let preview = Preview::start("settle-then-seek", 8 * rate, None, 0);
    let listener = Listener::start(&preview.ring);
    preview.replace(reverberant(0.5), 0);
    preview.old_mix_closes();
    preview.plays_on(RING_FRAMES);
    assert_eq!(preview.failure(), None);
    preview.mix.reposition(10 * rate);
    let failure = plays_or_fails(&preview, 4);
    listener.stop();
    preview.end();
    assert_eq!(failure, None);
}

fn stereo_layers(count: usize) -> EngineProject {
    let second = alpha2_time::TICKS_PER_SECOND;
    let source = |index: usize| serde_json::json!({"id": format!("s{index}"), "locator": "s.wav", "kind": "audio"});
    let track = |index: usize| {
        serde_json::json!({"id": format!("t{index}"), "name": "t", "kind": "audio", "clips": [{
            "id": format!("c{index}"), "source_id": format!("s{index}"),
            "timeline_range": {"start": 0, "end": 60 * second},
            "source_range": {"start": 0, "end": 60 * second}}]})
    };
    let project = serde_json::json!({
        "schema_version": 1, "id": "layers", "name": "layers",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": RATE},
        "sources": (0..count).map(source).collect::<Vec<_>>(),
        "timeline": {"tracks": (0..count).map(track).collect::<Vec<_>>()}
    });
    let mut project = Project::from_json(&project.to_string()).expect("loads");
    project.audio.effects = vec![AudioEffect::Compressor {
        threshold_db: (-20.0).into(),
        ratio: 3.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 5.0,
        release_ms: 1_000.0,
        lookahead_ms: 5.0,
        detector: Detector::Peak,
        detector_filter: None,
        sidechain: None,
    }];
    EngineProject::new(project).expect("snapshot")
}

fn write_stereo(path: &Path) {
    let frames = RATE * 60;
    let mut wav = Vec::with_capacity(44 + frames as usize * 4);
    wav.extend(b"RIFF");
    wav.extend((36 + frames * 4).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1, 0, 2, 0]);
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 4).to_le_bytes());
    wav.extend([4, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((frames * 4).to_le_bytes());
    for index in 0..frames {
        let value = i16::try_from(index % 2_000).expect("small") - 1_000;
        wav.extend(value.to_le_bytes());
        wav.extend(value.to_le_bytes());
    }
    std::fs::write(path, wav).expect("wav");
}

fn start_of_layers(count: usize, at: i64) -> Option<String> {
    let wav =
        std::env::temp_dir().join(format!("alpha2-layers-{count}-{}.wav", std::process::id()));
    write_stereo(&wav);
    let sources = windowed(&wav, 64 << 20);
    let mut mixer = Mixer::new(stereo_layers(count), sources).expect("mix");
    let error = mixer.block(at, MIX_BLOCK, &CancelToken::default()).err();
    let _ = std::fs::remove_file(wav);
    error
}

#[test]
fn six_stereo_tracks_play_from_40_seconds_within_the_budget() {
    let at = 40 * i64::from(RATE);
    assert_eq!(start_of_layers(1, at), None);
    assert_eq!(start_of_layers(6, at), None);
}

#[test]
fn a_reposition_during_the_replay_stops_it() {
    let far = 12 * u64::from(RATE);
    let preview = Preview::of(reverberant(0.5), "replay", 0, None, 200);
    let before = preview.probe.decoded();
    preview.mix.reposition(i64::try_from(far).expect("small"));
    wait_for("the replay decodes", || {
        preview.probe.decoded() > before + u64::from(RATE)
    });
    let target = i64::from(RATE) / 10;
    let origin = preview.mix.reposition(target);
    mixed(&preview.ring, origin, 2);
    assert!(preview.probe.decoded() - before < far, "the replay went on");
    assert_eq!(
        ring_left(&preview.ring, origin..origin + 2 * MIX_BLOCK as u64),
        preview.reference(reverberant(0.5), target, 2 * MIX_BLOCK)
    );
    assert_eq!(preview.failure(), None);
    preview.end();
}

const ROUND: usize = 2 * RATE as usize;

const LITTLE_MORE_THAN_A_ROUND: u64 = ROUND as u64 * 5 / 4;

fn frames_decoded_in_the_next_round(preview: &Preview) -> u64 {
    let before = preview.probe.decoded();
    let ring = &preview.ring;
    let until = ring.written.load(Ordering::Acquire) + ROUND as u64;
    while ring.written.load(Ordering::Acquire) < until {
        ring.read
            .store(ring.written.load(Ordering::Acquire), Ordering::Release);
        mixed(ring, ring.written.load(Ordering::Acquire), 1);
    }
    assert_eq!(preview.failure(), None);
    preview.probe.decoded() - before
}

fn loop_later_in_the_timeline(name: &str, project: EngineProject, entered: i64) -> Preview {
    let start = 10 * i64::from(RATE);
    let looped = Some((start, start + frames(ROUND)));
    Preview::of(project, name, start + entered, looped, 0)
}

#[test]
fn a_loop_with_only_the_default_limiter_decodes_its_range_once_a_round() {
    let preview = loop_later_in_the_timeline("loop-limiter", hour_project(), 0);
    let decoded = [(); 3].map(|()| frames_decoded_in_the_next_round(&preview));
    preview.end();
    assert!(
        decoded
            .iter()
            .all(|&frames| frames < LITTLE_MORE_THAN_A_ROUND),
        "{decoded:?}"
    );
}

#[test]
fn a_loop_with_a_long_reverb_decodes_its_range_once_a_round() {
    let preview = loop_later_in_the_timeline("loop-reverb", reverberant(0.5), 0);
    let decoded = [(); 3].map(|()| frames_decoded_in_the_next_round(&preview));
    preview.end();
    assert!(
        decoded
            .iter()
            .all(|&frames| frames < LITTLE_MORE_THAN_A_ROUND),
        "{decoded:?}"
    );
}

#[test]
fn a_loop_entered_in_its_middle_gets_its_settled_start_from_the_second_thread() {
    let entered = frames(ROUND / 2);
    let preview = loop_later_in_the_timeline("loop-middle", reverberant(0.5), entered);
    wait_for("the start of the loop is settled", || {
        lock(&preview.mix.control.0).loop_start.is_some()
    });
    let decoded = [(); 3].map(|()| frames_decoded_in_the_next_round(&preview));
    preview.end();
    assert!(
        decoded
            .iter()
            .all(|&frames| frames < LITTLE_MORE_THAN_A_ROUND),
        "{decoded:?}"
    );
}

#[test]
fn an_update_during_a_loop_wraps_with_the_start_kept_before_it() {
    let start = 10 * i64::from(RATE);
    let end = start + frames(4 * MIX_BLOCK);
    let wav = scratch_tone("loop-update", 14, 220.0);
    let probe = Arc::default();
    let sources = WindowedAudioSources::new(RATE, 4 << 20, slow_opener(&wav, 0, &probe));
    let mut mixer = Mixer::new(reverberant(0.5), sources).expect("mix");
    mixer.set_loop_start(Some(start));
    let whole = mix_span(&mut mixer, start, end);
    assert_eq!(mixer.loop_start_to_settle(), None);
    assert!(
        mix_span(&mut mixer, start, end) == whole,
        "the second round"
    );
    let update = Replacement {
        snapshot: Arc::new(quieter(&reverberant(0.5), 1)),
        rebinds: Vec::new(),
    };
    assert!(mixer.follow(&update));
    assert_eq!(mixer.loop_start_to_settle(), Some(start));
    let before = probe.decoded();
    let updated = mix_span(&mut mixer, start, end);
    let decoded = probe.decoded() - before;
    let _ = std::fs::remove_file(wav);
    assert!(updated != whole, "the update is heard");
    assert!(decoded < 3 * u64::from(RATE) / 2, "{decoded}");
}
