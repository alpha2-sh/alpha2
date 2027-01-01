//! `alpha2.transcribe`: native speech-to-text extractor plugin backed by `whisper.cpp`.
//!
//! Consumes 16 kHz mono audio in overlapping 30 s windows using the caller-supplied `model`
//! resource slot. Params: `language` (`auto` or ISO 639-1), `device` (`auto` or `cpu`).

mod model;
mod pieces;
mod seam;
#[cfg(all(
    target_arch = "x86_64",
    any(target_os = "linux", target_os = "windows")
))]
mod vulkan;
#[cfg(all(
    target_arch = "x86_64",
    any(target_os = "linux", target_os = "windows")
))]
mod vulkan_loader;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_void};
use std::io::Write;
use std::path::PathBuf;

use alpha2_plugin_sdk::{
    Audio, Context, Direction, Emitter, Error, Extractor, Host, MAX_DATA_WORDS, SlotShape,
    TICKS_PER_SECOND, log_level,
};
use pieces::{Token, pieces};
use seam::Word;
use whisper_rs::whisper_rs_sys::{
    ggml_log_level, ggml_log_level_GGML_LOG_LEVEL_CONT, ggml_log_level_GGML_LOG_LEVEL_ERROR,
    whisper_context, whisper_full_get_segment_t1_from_state, whisper_full_n_segments_from_state,
    whisper_state,
};
use whisper_rs::{
    DtwParameters, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
    WhisperState,
};

/// whisper's rate.
const RATE: i64 = 16_000;
/// whisper reads 30 s at a time.
const WINDOW: i64 = 30 * RATE;
const OVERLAP: i64 = 5 * RATE;
const STEP: i64 = WINDOW - OVERLAP;
/// whisper.cpp's timestamps count centiseconds.
const SAMPLES_PER_TIMESTAMP: i64 = RATE / 100;
const MIDDLE_OF_OVERLAP: i64 = (WINDOW - OVERLAP / 2) / SAMPLES_PER_TIMESTAMP;
const VOICE_FRAME: usize = 320;
const VOICE_FLOOR_DB: f32 = -30.0;
const SILENT_RMS: f32 = 1e-4;
const SOUND_NEARBY: i64 = RATE / 2;
const SHORTEST_WORD_TICKS: i64 = TICKS_PER_SECOND / 50;
const MAX_THREADS: usize = 8;
const MODEL: &str = "model";
const OUTPUT: &str = "words";
const AUTO: &str = "auto";
const DEVICE_CPU: &str = "cpu";

/// The ISO 639-1 codes whisper transcribes, sorted.
const LANGUAGES: [&str; 98] = [
    "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "bo", "br", "bs", "ca", "cs", "cy", "da",
    "de", "el", "en", "es", "et", "eu", "fa", "fi", "fo", "fr", "gl", "gu", "ha", "he", "hi", "hr",
    "ht", "hu", "hy", "id", "is", "it", "ja", "jv", "ka", "kk", "km", "kn", "ko", "la", "lb", "ln",
    "lo", "lt", "lv", "mg", "mi", "mk", "ml", "mn", "mr", "ms", "mt", "my", "ne", "nl", "nn", "no",
    "oc", "pa", "pl", "ps", "pt", "ro", "ru", "sa", "sd", "si", "sk", "sl", "sn", "so", "sq", "sr",
    "su", "sv", "sw", "ta", "te", "tg", "th", "tk", "tl", "tr", "tt", "uk", "ur", "uz", "vi", "yi",
    "yo", "zh",
];

/// whisper's name for an ISO 639-1 code: it calls Javanese `jw`.
fn whisper_language(code: &str) -> &str {
    if code == "jv" { "jw" } else { code }
}

fn known_params(context: &Context) -> Result<(), Error> {
    match context
        .params
        .keys()
        .find(|key| !["language", "device"].contains(&key.as_str()))
    {
        Some(key) => Err(Error(format!(
            "params.{key} is not a param of alpha2.transcribe"
        ))),
        None => Ok(()),
    }
}

fn gpu_allowed(context: &Context) -> Result<bool, Error> {
    let host_allows = context.gpu.is_none_or(|gpu| gpu.allowed);
    match context.params.get("device") {
        None => Ok(host_allows),
        Some(value) if value.as_str() == Some(AUTO) => Ok(host_allows),
        Some(value) if value.as_str() == Some(DEVICE_CPU) => Ok(false),
        Some(value) => Err(Error(format!(
            "params.device must be auto or cpu, not {value}"
        ))),
    }
}

fn language(context: &Context) -> Result<Option<&'static str>, Error> {
    match context.params.get("language") {
        None => Ok(None),
        Some(value) if value.as_str() == Some(AUTO) => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(|code| LANGUAGES.iter().find(|known| **known == code))
            .map(|code| Some(whisper_language(code)))
            .ok_or_else(|| {
                Error(format!(
                    "params.language must be auto or an ISO 639-1 code whisper knows, not {value}"
                ))
            }),
    }
}

/// What ggml's build enables on x86-64 with `GGML_NATIVE` off, and whether this CPU has each.
#[cfg(target_arch = "x86_64")]
fn ggml_instructions() -> Vec<(&'static str, bool)> {
    vec![
        ("SSE4.2", is_x86_feature_detected!("sse4.2")),
        ("AVX", is_x86_feature_detected!("avx")),
        ("AVX2", is_x86_feature_detected!("avx2")),
        ("BMI2", is_x86_feature_detected!("bmi2")),
        ("FMA", is_x86_feature_detected!("fma")),
        ("F16C", is_x86_feature_detected!("f16c")),
    ]
}

#[cfg(not(target_arch = "x86_64"))]
fn ggml_instructions() -> Vec<(&'static str, bool)> {
    Vec::new()
}

fn check_cpu(instructions: &[(&str, bool)]) -> Result<(), Error> {
    let named = |missing_only: bool| {
        instructions
            .iter()
            .filter(|(_, present)| !(missing_only && *present))
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let missing = named(true);
    if missing.is_empty() {
        return Ok(());
    }
    Err(Error(format!(
        "alpha2.transcribe needs a CPU with {}; this one lacks {missing}",
        named(false)
    )))
}

fn to_sample_ceil(ticks: i64) -> i64 {
    (ticks * RATE).div_euclid(TICKS_PER_SECOND)
        + i64::from((ticks * RATE).rem_euclid(TICKS_PER_SECOND) != 0)
}

fn to_ticks(sample: i64) -> i64 {
    (sample * TICKS_PER_SECOND).div_euclid(RATE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Grid {
    first: i64,
    last: i64,
}

impl Grid {
    fn count(self) -> usize {
        if self.last <= self.first {
            return 0;
        }
        let beyond = (self.last - self.first - WINDOW).max(0);
        usize::try_from(1 + (beyond + STEP - 1) / STEP).unwrap_or(usize::MAX)
    }

    fn bounds(self, index: usize) -> (i64, i64) {
        let start = self.first + i64::try_from(index).unwrap_or(i64::MAX) * STEP;
        (start, (start + WINDOW).min(self.last))
    }

    fn touched(self, start: i64, end: i64) -> std::ops::Range<usize> {
        let count = self.count();
        if end <= start || count == 0 {
            return 0..0;
        }
        let low = (start - self.first - WINDOW).div_euclid(STEP) + 1;
        let high = (end - 1 - self.first).div_euclid(STEP) + 1;
        let low = usize::try_from(low.max(0)).unwrap_or(0).min(count);
        let high = usize::try_from(high.max(0)).unwrap_or(0).min(count);
        low..high.max(low)
    }
}

#[derive(Default)]
struct Window {
    samples: Vec<f32>,
    done: bool,
}

#[derive(Debug, Default)]
struct Received(Vec<(i64, i64)>);

impl Received {
    fn add(&mut self, start: i64, end: i64) {
        if end <= start {
            return;
        }
        let first = self.0.partition_point(|span| span.1 < start);
        let past = first + self.0[first..].partition_point(|span| span.0 <= end);
        let merged = self.0[first..past]
            .iter()
            .fold((start, end), |(low, high), span| {
                (low.min(span.0), high.max(span.1))
            });
        self.0.splice(first..past, [merged]);
    }

    fn containing(&self, sample: i64) -> Option<(i64, i64)> {
        let at = self.0.partition_point(|span| span.1 < sample);
        self.0.get(at).copied().filter(|span| span.0 <= sample)
    }

    fn covers(&self, start: i64, end: i64) -> bool {
        self.containing(start).is_some_and(|span| span.1 >= end)
    }

    fn overlaps(&self, start: i64, end: i64) -> bool {
        let at = self.0.partition_point(|span| span.1 <= start);
        self.0.get(at).is_some_and(|span| span.0 < end)
    }

    fn delivered_part(&self, word: &Word) -> Option<(i64, i64)> {
        let (low, high) = self.containing(word.start + (word.end - word.start) / 2)?;
        let start = word.start.clamp(low, high);
        Some((start, word.end.clamp(start, high)))
    }
}

/// The extractor.
pub struct Transcribe {
    state: WhisperState,
    cpu_fallback: Option<Model>,
    end_of_text: i32,
    threads: i32,
    language: Option<&'static str>,
    detect_language: bool,
    grid: Grid,
    windows: Vec<Window>,
    received: Received,
    heard_until: BTreeMap<usize, i64>,
    unjoined: BTreeMap<usize, Vec<Word>>,
    next_to_join: usize,
    replaceable: Vec<Word>,
    unemitted: Vec<Word>,
    forward: bool,
    range: (i64, i64),
    emitted: usize,
    emitted_end: i64,
}

thread_local! {
    // ggml logs the rest of a line at GGML_LOG_LEVEL_CONT, not at the line's own level.
    static ERROR_LINE: Cell<bool> = const { Cell::new(false) };
    // whisper.cpp logs an error line when the encoder callback stops it.
    static STOPPED_BY_US: Cell<bool> = const { Cell::new(false) };
}

fn error_line(level: ggml_log_level) -> bool {
    if level != ggml_log_level_GGML_LOG_LEVEL_CONT {
        let error = level == ggml_log_level_GGML_LOG_LEVEL_ERROR && !STOPPED_BY_US.take();
        ERROR_LINE.set(error);
    }
    ERROR_LINE.get()
}

unsafe extern "C" fn errors_only(level: ggml_log_level, text: *const c_char, _: *mut c_void) {
    if !error_line(level) || text.is_null() {
        return;
    }
    // SAFETY: whisper.cpp passes a NUL-terminated string that outlives the call.
    let text = unsafe { CStr::from_ptr(text) };
    let _ = std::io::stderr().write_all(text.to_bytes());
}

struct EncoderRuns {
    any: bool,
    next_window_hears: bool,
    left_from: Option<i64>,
}

fn leaves_the_rest(first_run: bool, heard_until: i64, next_window_hears: bool) -> bool {
    !first_run && next_window_hears && heard_until >= MIDDLE_OF_OVERLAP
}

unsafe extern "C" fn before_encoder(
    _: *mut whisper_context,
    state: *mut whisper_state,
    runs: *mut c_void,
) -> bool {
    // SAFETY: `transcribe` passes its own `EncoderRuns`, which outlives the run.
    let runs = unsafe { &mut *runs.cast::<EncoderRuns>() };
    // SAFETY: whisper.cpp passes its live state.
    let segments = unsafe { whisper_full_n_segments_from_state(state) };
    let heard_until = if segments > 0 {
        // SAFETY: the state is live and has the segment.
        unsafe { whisper_full_get_segment_t1_from_state(state, segments - 1) }
    } else {
        0
    };
    if leaves_the_rest(!runs.any, heard_until, runs.next_window_hears) {
        runs.left_from = Some(heard_until);
        STOPPED_BY_US.set(true);
        return false;
    }
    #[cfg(test)]
    tests::count_encoder_run(!runs.any, heard_until);
    runs.any = true;
    true
}

struct Model {
    path: PathBuf,
    header: model::Header,
    #[cfg(all(
        target_arch = "x86_64",
        any(target_os = "linux", target_os = "windows")
    ))]
    gpu_bytes: u64,
}

fn supplied_model(context: &Context, host: &Host, language: Option<&str>) -> Result<Model, Error> {
    let slot = context
        .supplied
        .get(MODEL)
        .ok_or("the model slot is empty; fill it with a whisper.cpp ggml model (ggml-*.bin)")?;
    if slot.shape != SlotShape::File {
        return Err("the model slot takes one file, a whisper.cpp ggml model".into());
    }
    let path = host.resource_path(MODEL).ok_or(
        "the host gives no path to the model; alpha2.transcribe needs a native host with resource_path",
    )?;
    let header = model::check(&path).map_err(|reason| {
        Error(format!(
            "the file in the model slot is not a whole whisper.cpp ggml model: {reason}"
        ))
    })?;
    if let Some(code) = language.filter(|code| *code != "en" && !header.multilingual()) {
        return Err(Error(format!(
            "params.language is {code}, but the model in the slot transcribes English only"
        )));
    }
    Ok(Model {
        #[cfg(all(
            target_arch = "x86_64",
            any(target_os = "linux", target_os = "windows")
        ))]
        gpu_bytes: std::fs::metadata(&path)
            .map_or(0, |file| file.len())
            .saturating_add(header.working_bytes()),
        path,
        header,
    })
}

fn load(model: &Model, gpu: Option<i32>) -> Result<(WhisperContext, WhisperState), Error> {
    // SAFETY: `errors_only` neither unwinds nor keeps what it is given.
    unsafe { whisper_rs::set_log_callback(Some(errors_only), std::ptr::null_mut()) };
    let mut parameters = WhisperContextParameters::default();
    parameters
        .use_gpu(gpu.is_some())
        .gpu_device(gpu.unwrap_or(0))
        // whisper.cpp turns DTW token timestamps off under flash attention.
        .flash_attn(false)
        .dtw_parameters(DtwParameters {
            mode: model.header.alignment(),
            ..DtwParameters::default()
        });
    let whisper = WhisperContext::new_with_params(&model.path, parameters)
        .map_err(|error| Error(format!("whisper.cpp could not load the model: {error}")))?;
    let state = whisper
        .create_state()
        .map_err(|error| Error(format!("whisper.cpp has no state: {error}")))?;
    Ok((whisper, state))
}

struct Loaded {
    whisper: WhisperContext,
    state: WhisperState,
    cpu_fallback: Option<Model>,
}

fn load_for_cpu(model: &Model) -> Result<Loaded, Error> {
    let (whisper, state) = load(model, None)?;
    Ok(Loaded {
        whisper,
        state,
        cpu_fallback: None,
    })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn load_for_gpu(model: Model, _: &Context, _: &Host) -> Result<Loaded, Error> {
    let (whisper, state) = load(&model, Some(0))?;
    Ok(Loaded {
        whisper,
        state,
        cpu_fallback: None,
    })
}

#[cfg(all(
    target_arch = "x86_64",
    any(target_os = "linux", target_os = "windows")
))]
fn load_for_gpu(model: Model, context: &Context, host: &Host) -> Result<Loaded, Error> {
    if !context.isolated {
        // A driver's crash and ggml's `exit` end the process, which here is the host.
        host.log(
            log_level::INFO,
            "running on the CPU: the GPU is used only in a plugin worker process",
        );
        return load_for_cpu(&model);
    }
    let gpu = match vulkan::choose(model.gpu_bytes, errors_only) {
        Ok(gpu) => gpu,
        Err(reason) => {
            host.log(log_level::INFO, &format!("running on the CPU: {reason}"));
            return load_for_cpu(&model);
        }
    };
    match load(&model, Some(gpu.index)) {
        Ok((whisper, state)) => {
            host.log(log_level::INFO, &format!("running on {}", gpu.name));
            Ok(Loaded {
                whisper,
                state,
                cpu_fallback: Some(model),
            })
        }
        Err(Error(reason)) => {
            host.log(
                log_level::WARN,
                &format!("running on the CPU: {} failed: {reason}", gpu.name),
            );
            load_for_cpu(&model)
        }
    }
}

#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(
        target_arch = "x86_64",
        any(target_os = "linux", target_os = "windows")
    )
)))]
fn load_for_gpu(model: Model, _: &Context, _: &Host) -> Result<Loaded, Error> {
    load_for_cpu(&model)
}

fn loudness(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(VOICE_FRAME)
        .map(|frame| {
            #[expect(clippy::cast_precision_loss, reason = "a frame holds 320 samples")]
            let count = frame.len() as f32;
            (frame.iter().map(|value| value * value).sum::<f32>() / count).sqrt()
        })
        .collect()
}

fn voiced(loudness: &[f32]) -> Vec<bool> {
    let mut sorted = loudness.to_vec();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted.get(sorted.len() * 19 / 20).copied().unwrap_or(0.0);
    let floor = (loud * 10_f32.powf(VOICE_FLOOR_DB / 20.0)).max(SILENT_RMS);
    loudness.iter().map(|&value| value >= floor).collect()
}

fn trimmed(start: i64, end: i64, window_start: i64, voiced: &[bool]) -> (i64, i64) {
    let frame = i64::try_from(VOICE_FRAME).unwrap_or(1);
    let first = usize::try_from((start - window_start) / frame).unwrap_or(0);
    let last = usize::try_from((end - window_start + frame - 1) / frame)
        .unwrap_or(0)
        .min(voiced.len());
    let Some(on) = (first..last).find(|&at| voiced[at]) else {
        return (start, end);
    };
    let off = (first..last).rev().find(|&at| voiced[at]).unwrap_or(on);
    let sample = |at: usize| window_start + i64::try_from(at).unwrap_or(0) * frame;
    let start = start.max(sample(on));
    (start, end.min(sample(off + 1)).max(start))
}

fn near_sound(start: i64, end: i64, window_start: i64, loudness: &[f32]) -> bool {
    let frame = i64::try_from(VOICE_FRAME).unwrap_or(1);
    let at = |sample: i64| {
        usize::try_from(sample.max(0))
            .unwrap_or(usize::MAX)
            .min(loudness.len())
    };
    let first = at((start - SOUND_NEARBY - window_start).div_euclid(frame));
    let last = at((end + SOUND_NEARBY - window_start + frame - 1).div_euclid(frame));
    loudness[first..last.max(first)]
        .iter()
        .any(|&value| value >= SILENT_RMS)
}

impl Transcribe {
    fn run(&mut self, samples: &[f32], next_window_hears: bool) -> Result<EncoderRuns, Error> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 5 });
        params.set_n_threads(self.threads);
        params.set_language(Some(self.language.unwrap_or(AUTO)));
        params.set_no_context(true);
        params.set_token_timestamps(true);
        params.set_max_len(1);
        params.set_split_on_word(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        let mut runs = EncoderRuns {
            any: false,
            next_window_hears,
            left_from: None,
        };
        // SAFETY: `before_encoder` does not unwind, and `runs` outlives the call to `full`.
        unsafe {
            params.set_start_encoder_callback(Some(before_encoder));
            params.set_start_encoder_callback_user_data((&raw mut runs).cast());
        }
        let run = self.state.full(params, samples);
        STOPPED_BY_US.set(false);
        run.map_err(|error| Error(format!("whisper.cpp failed: {error}")))?;
        Ok(runs)
    }

    fn run_or_fall_back(
        &mut self,
        samples: &[f32],
        next_window_hears: bool,
        out: &mut Emitter,
    ) -> Result<EncoderRuns, Error> {
        let fallback = self.cpu_fallback.take();
        match (self.run(samples, next_window_hears), fallback) {
            (Err(Error(reason)), Some(model)) => {
                out.log(
                    log_level::WARN,
                    &format!("running on the CPU: the first window failed on the GPU: {reason}"),
                );
                let (_, state) = load(&model, None)?;
                // ggml waits for the GPU while it frees a state, which a failed driver may not end.
                std::mem::forget(std::mem::replace(&mut self.state, state));
                self.run(samples, next_window_hears)
            }
            (run, _) => run,
        }
    }

    fn transcribe(&mut self, index: usize, out: &mut Emitter) -> Result<(), Error> {
        let (start, end) = self.grid.bounds(index);
        let window = &mut self.windows[index];
        window.done = true;
        let mut samples = std::mem::take(&mut window.samples);
        samples.resize(usize::try_from(end - start).unwrap_or(0), 0.0);
        let loudness = loudness(&samples);
        let voiced = voiced(&loudness);
        if !voiced.contains(&true) {
            self.unjoined.insert(index, Vec::new());
            return Ok(());
        }
        let next_window_hears = index + 1 < self.windows.len() && {
            let (next_start, next_end) = self.grid.bounds(index + 1);
            self.received.overlaps(next_start, next_end)
        };
        let runs = self.run_or_fall_back(&samples, next_window_hears, out)?;
        let at = |timestamp: i64| {
            (start + timestamp.saturating_mul(SAMPLES_PER_TIMESTAMP)).clamp(start, end)
        };
        if let Some(left_from) = runs.left_from {
            self.heard_until.insert(index, at(left_from));
        }
        let mut words = Vec::new();
        let mut spoken_until = start;
        for segment in self.state.as_iter() {
            let mut tokens = Vec::new();
            for token in (0..segment.n_tokens()).filter_map(|index| segment.get_token(index)) {
                if token.token_id() >= self.end_of_text {
                    continue;
                }
                let data = token.token_data();
                tokens.push(Token {
                    text: token
                        .to_bytes()
                        .map_err(|error| Error(format!("whisper.cpp gave no text: {error}")))?
                        .to_vec(),
                    end: at(if data.t_dtw >= 0 { data.t_dtw } else { data.t1 }),
                });
            }
            for piece in pieces(&tokens, spoken_until) {
                let word_start = spoken_until;
                spoken_until = spoken_until.max(piece.end);
                let (word_start, word_end) = trimmed(word_start, spoken_until, start, &voiced);
                if near_sound(word_start, word_end, start, &loudness) {
                    words.push(Word {
                        start: word_start,
                        end: word_end,
                        text: piece.text,
                    });
                }
            }
        }
        if self.detect_language && self.language.is_none() && !words.is_empty() {
            self.language = whisper_rs::get_lang_str(self.state.full_lang_id_from_state());
        }
        self.unjoined.insert(index, words);
        Ok(())
    }

    fn join(&mut self) {
        let count = self.windows.len();
        while let Some(words) = self.unjoined.remove(&self.next_to_join) {
            if self.next_to_join == 0 {
                self.replaceable = words;
            } else {
                let earlier = self.next_to_join - 1;
                let heard_until = self.heard_until.get(&earlier).copied();
                let overlap = (
                    self.grid.bounds(self.next_to_join).0,
                    heard_until.unwrap_or(self.grid.bounds(earlier).1),
                );
                let (keep, from) = seam::join(&self.replaceable, &words, overlap);
                self.unemitted.extend(self.replaceable.drain(..keep));
                self.replaceable = words.into_iter().skip(from).collect();
            }
            self.next_to_join += 1;
            if self.next_to_join == count {
                self.unemitted.append(&mut self.replaceable);
            }
        }
    }

    fn emit(&mut self, out: &mut Emitter) -> Result<(), Error> {
        let (range_start, range_end) = self.range;
        for word in std::mem::take(&mut self.unemitted) {
            if self.emitted == MAX_DATA_WORDS {
                return Err(Error(format!(
                    "the range holds more than {MAX_DATA_WORDS} words, the most one data set holds"
                )));
            }
            let Some((word_start, word_end)) = self.received.delivered_part(&word) else {
                continue;
            };
            let start = to_ticks(word_start).max(range_start).max(self.emitted_end);
            let end = to_ticks(word_end)
                .max(start + SHORTEST_WORD_TICKS)
                .min(range_end);
            if end <= start {
                continue;
            }
            out.word(OUTPUT, start, end, &word.text, None);
            self.emitted += 1;
            self.emitted_end = end;
        }
        Ok(())
    }
}

impl Extractor for Transcribe {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        check_cpu(&ggml_instructions())?;
        known_params(context)?;
        let language = language(context)?;
        let gpu_allowed = gpu_allowed(context)?;
        let model = supplied_model(context, host, language)?;
        let Loaded {
            whisper,
            state,
            cpu_fallback,
        } = if gpu_allowed {
            load_for_gpu(model, context, host)?
        } else {
            load_for_cpu(&model)?
        };
        let detect = language.is_none() && whisper.is_multilingual();
        let language = language.or_else(|| (!detect).then_some("en"));
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(MAX_THREADS);
        let grid = Grid {
            first: to_sample_ceil(context.range.start),
            last: to_sample_ceil(context.range.end),
        };
        Ok(Self {
            end_of_text: whisper.token_eot(),
            state,
            cpu_fallback,
            threads: i32::try_from(threads).unwrap_or(1),
            language,
            detect_language: detect,
            grid,
            windows: (0..grid.count()).map(|_| Window::default()).collect(),
            received: Received::default(),
            heard_until: BTreeMap::new(),
            unjoined: BTreeMap::new(),
            next_to_join: 0,
            replaceable: Vec::new(),
            unemitted: Vec::new(),
            forward: true,
            range: (context.range.start, context.range.end),
            emitted: 0,
            emitted_end: context.range.start,
        })
    }

    fn pass(&mut self, _pass: u32, direction: Direction) -> Result<(), Error> {
        self.forward = direction == Direction::Forward;
        Ok(())
    }

    fn audio(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        if i64::from(block.rate) != RATE || block.channels != 1 {
            return Err(Error(format!(
                "audio of {} Hz in {} channels, not 16000 Hz mono",
                block.rate, block.channels
            )));
        }
        let frames = usize::try_from(block.frames)
            .unwrap_or(0)
            .min(block.samples.len());
        let samples = &block.samples[..frames];
        let start = block.start_sample;
        let end = start + i64::try_from(frames).unwrap_or(0);
        let last = self.windows.len().saturating_sub(1);
        let at = |sample: i64| usize::try_from(sample).unwrap_or(0);
        self.received.add(start, end);
        for index in self.grid.touched(start, end) {
            let (window_start, window_end) = self.grid.bounds(index);
            let window = &mut self.windows[index];
            if window.done {
                continue;
            }
            let (from, to) = (start.max(window_start), end.min(window_end));
            if window.samples.is_empty() {
                window.samples = vec![0.0; at(window_end - window_start)];
            }
            window.samples[at(from - window_start)..at(to - window_start)]
                .copy_from_slice(&samples[at(from - start)..at(to - start)]);
            if index != last && self.received.covers(window_start, window_end) {
                self.transcribe(index, out)?;
            }
        }
        self.join();
        if self.forward {
            self.emit(out)?;
        }
        Ok(())
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        for index in 0..self.windows.len() {
            if self.windows[index].done {
                continue;
            }
            let (start, end) = self.grid.bounds(index);
            if self.received.overlaps(start, end) {
                self.transcribe(index, out)?;
            } else {
                self.windows[index].done = true;
                self.unjoined.insert(index, Vec::new());
            }
        }
        self.join();
        self.emit(out)
    }
}

alpha2_plugin_sdk::export_extractor!(Transcribe);

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    use alpha2_plugin_abi::{direction, status};
    use alpha2_plugin_sdk::testing::{Instance, Offered};
    use serde_json::json;

    use super::*;

    thread_local! {
        static HEARD_BEFORE_EACH_RUN: RefCell<Vec<Vec<i64>>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn count_encoder_run(first_of_window: bool, heard_until: i64) {
        HEARD_BEFORE_EACH_RUN.with_borrow_mut(|windows| {
            if first_of_window {
                windows.push(Vec::new());
            }
            windows.last_mut().expect("a window").push(heard_until);
        });
    }

    fn encoder_runs(samples: &[f32]) -> Option<Vec<Vec<i64>>> {
        let Some(model) = std::env::var_os("ALPHA2_TEST_WHISPER_MODEL").map(PathBuf::from) else {
            assert!(std::env::var_os("ALPHA2_TEST_WHISPER_REQUIRED").is_none());
            eprintln!("ALPHA2_TEST_WHISPER_MODEL is not set; skipped");
            return None;
        };
        let length = i64::try_from(samples.len()).expect("a test's length");
        let context = json!({
            "range": { "start": 0, "end": to_ticks(length) },
            "passes": [{ "start": 0, "direction": "forward" }],
            "from": "source", "video": null,
            "audio": { "rate": RATE, "channels": "mono", "block_frames": RATE },
            "frame_rate": null, "params": {},
            "supplied": { "model": { "shape": "file", "files": [{ "name": "model", "bytes": 1 }] } }
        });
        HEARD_BEFORE_EACH_RUN.take();
        // SAFETY: the plugin's own entry returns its static table.
        let mut plugin = unsafe {
            Instance::offering(
                alpha2_plugin_v1(),
                Offered {
                    paths: [("model".to_owned(), model)].into(),
                    ..Offered::default()
                },
            )
        };
        let check = |plugin: &mut Instance, answer: i32| {
            assert_eq!(answer, status::OK, "{:?}", plugin.take().failure);
        };
        let answer = plugin.begin(&context.to_string());
        check(&mut plugin, answer);
        let answer = plugin.pass(0, direction::FORWARD);
        check(&mut plugin, answer);
        for (block, start) in samples.chunks(16_000).zip((0..).step_by(16_000)) {
            let frames = u32::try_from(block.len()).expect("a block");
            let answer = plugin.audio(to_ticks(start), start, frames, 16_000, 1, block);
            check(&mut plugin, answer);
        }
        let answer = plugin.end();
        check(&mut plugin, answer);
        Some(HEARD_BEFORE_EACH_RUN.take())
    }

    #[test]
    fn a_window_whose_rest_the_next_one_hears_is_encoded_once() {
        let speech = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../silence/tests/fixtures/speech.wav"),
        )
        .expect("speech.wav");
        let mut samples: Vec<f32> = Vec::new();
        for _ in 0..8 {
            samples.extend(
                speech[44..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0),
            );
            samples.resize(samples.len() + 8_000, 0.0);
        }
        let Some(windows) = encoder_runs(&samples) else {
            return;
        };
        eprintln!("heard before each run: {windows:?}");
        let (_, but_the_last) = windows.split_last().expect("windows");
        assert!(but_the_last.len() >= 3, "{windows:?}");
        for runs in but_the_last {
            assert!(
                runs[1..].iter().all(|heard| *heard < MIDDLE_OF_OVERLAP),
                "{windows:?}"
            );
        }
    }

    #[test]
    fn a_silent_window_is_not_encoded() {
        let quiet: Vec<f32> = (0..40 * RATE)
            .map(|sample| if sample % 2 == 0 { 1e-5 } else { -1e-5 })
            .collect();
        let Some(windows) = encoder_runs(&quiet) else {
            return;
        };
        assert_eq!(windows, [[]; 0] as [[i64; 0]; 0]);
    }

    #[test]
    fn only_a_later_run_in_the_shared_part_is_left() {
        let middle = 2_750;
        for (first_run, heard_until, next_window_hears, left) in [
            (false, middle, true, true),
            (false, 3_000, true, true),
            (false, middle - 1, true, false),
            (true, middle, true, false),
            (false, middle, false, false),
            (true, 0, false, false),
        ] {
            assert_eq!(
                leaves_the_rest(first_run, heard_until, next_window_hears),
                left,
                "{first_run} {heard_until} {next_window_hears}"
            );
        }
    }

    #[test]
    fn a_word_far_from_any_sound_is_dropped_and_one_beside_it_is_kept() {
        let mut loudness = vec![SILENT_RMS / 2.0; 500];
        loudness[100] = SILENT_RMS;
        let window = 7 * RATE;
        let second = |at: f64| {
            #[expect(clippy::cast_possible_truncation, reason = "times of a few seconds")]
            let samples = (at * 16_000.0) as i64;
            window + samples
        };
        let near = |from, to| near_sound(second(from), second(to), window, &loudness);
        assert!(near(1.9, 2.1), "over the sound at 2 s");
        assert!(near(2.4, 3.0), "after it");
        assert!(near(1.0, 1.6), "before it");
        assert!(!near(2.6, 3.0), "over half a second after it");
        assert!(!near(1.0, 1.45), "over half a second before it");
        assert!(!near(9.9, 10.0), "at the window's end");
    }

    #[test]
    fn only_error_lines_of_the_whisper_log_are_kept() {
        use whisper_rs::whisper_rs_sys::{
            ggml_log_level_GGML_LOG_LEVEL_INFO, ggml_log_level_GGML_LOG_LEVEL_WARN,
        };
        assert!(!error_line(ggml_log_level_GGML_LOG_LEVEL_INFO));
        assert!(!error_line(ggml_log_level_GGML_LOG_LEVEL_CONT));
        assert!(error_line(ggml_log_level_GGML_LOG_LEVEL_ERROR));
        assert!(error_line(ggml_log_level_GGML_LOG_LEVEL_CONT));
        assert!(!error_line(ggml_log_level_GGML_LOG_LEVEL_WARN));
        assert!(!error_line(ggml_log_level_GGML_LOG_LEVEL_CONT));
    }

    #[test]
    fn the_line_whisper_logs_for_a_run_left_out_is_not_an_error() {
        const ERROR: ggml_log_level = ggml_log_level_GGML_LOG_LEVEL_ERROR;
        const CONTINUED: ggml_log_level = ggml_log_level_GGML_LOG_LEVEL_CONT;
        STOPPED_BY_US.set(true);
        assert!(!error_line(ERROR) && !error_line(CONTINUED));
        assert!(error_line(ERROR) && error_line(CONTINUED));
    }

    #[test]
    fn the_descriptor_offers_auto_and_every_language_the_plugin_takes() {
        let descriptor: serde_json::Value =
            serde_json::from_str(<Transcribe as Extractor>::DESCRIPTOR).expect("descriptor");
        let schema = &descriptor["params_schema"]["properties"]["language"];
        assert_eq!(schema["default"], AUTO);
        let offered: Vec<&str> = schema["enum"]
            .as_array()
            .expect("enum")
            .iter()
            .map(|code| code.as_str().expect("a code"))
            .collect();
        assert_eq!(offered[0], AUTO);
        assert_eq!(offered[1..], LANGUAGES);
        let device = &descriptor["params_schema"]["properties"]["device"];
        assert_eq!(device["enum"], serde_json::json!([AUTO, DEVICE_CPU]));
        assert_eq!(device["default"], AUTO);
    }

    #[test]
    fn whisper_knows_every_language_the_plugin_takes() {
        for code in LANGUAGES {
            assert!(
                whisper_rs::get_lang_id(whisper_language(code)).is_some(),
                "{code}"
            );
        }
        assert!(LANGUAGES.is_sorted());
    }

    #[test]
    fn windows_overlap_and_the_last_reaches_the_end_of_the_range() {
        let grid = Grid {
            first: 3,
            last: 3 + 70 * RATE,
        };
        assert_eq!(grid.count(), 3);
        assert_eq!(grid.bounds(0), (3, 3 + WINDOW));
        assert_eq!(grid.bounds(1), (3 + STEP, 3 + STEP + WINDOW));
        assert_eq!(grid.bounds(2), (3 + 2 * STEP, 3 + 70 * RATE));
        assert_eq!(Grid { first: 0, last: 1 }.count(), 1);
        assert_eq!(
            Grid {
                first: 0,
                last: WINDOW
            }
            .count(),
            1
        );
        assert_eq!(
            Grid {
                first: 0,
                last: WINDOW + 1
            }
            .count(),
            2
        );
        assert_eq!(Grid { first: 5, last: 5 }.count(), 0);
    }

    #[test]
    fn a_block_touches_the_windows_that_hold_its_samples() {
        let grid = Grid {
            first: 0,
            last: 100 * RATE,
        };
        assert_eq!(grid.touched(0, RATE), 0..1);
        assert_eq!(grid.touched(STEP - 1, STEP), 0..1);
        assert_eq!(grid.touched(STEP, STEP + 1), 0..2);
        assert_eq!(grid.touched(WINDOW - 1, WINDOW), 0..2);
        assert_eq!(grid.touched(WINDOW, WINDOW + 1), 1..2);
        assert_eq!(grid.touched(99 * RATE, 100 * RATE), 3..4);
        assert_eq!(grid.touched(STEP - 10, WINDOW + 10), 0..2);
    }

    fn received(spans: &[(i64, i64)]) -> Received {
        let mut received = Received::default();
        for &(start, end) in spans {
            received.add(start, end);
        }
        received
    }

    #[test]
    fn delivered_spans_merge_when_they_touch_or_overlap() {
        assert_eq!(
            received(&[(10, 20), (30, 40), (20, 25), (35, 50), (0, 5)]).0,
            [(0, 5), (10, 25), (30, 50)]
        );
        assert_eq!(received(&[(10, 20), (30, 40), (5, 45)]).0, [(5, 45)]);
        assert_eq!(received(&[(10, 20), (12, 18), (20, 20)]).0, [(10, 20)]);
    }

    #[test]
    fn a_pass_from_inside_the_range_leaves_the_windows_before_it_unheard() {
        let grid = Grid {
            first: 0,
            last: 60 * RATE,
        };
        let heard = received(&[(40 * RATE, 60 * RATE)]);
        let chosen: Vec<bool> = (0..grid.count())
            .map(|index| {
                let (start, end) = grid.bounds(index);
                heard.overlaps(start, end)
            })
            .collect();
        assert_eq!(chosen, [false, true, true]);
        assert!(!heard.covers(grid.bounds(1).0, grid.bounds(1).1));
        assert!(heard.covers(grid.bounds(2).0, grid.bounds(2).1));
    }

    #[test]
    fn overlapping_passes_cover_a_window_only_once_the_gap_is_delivered() {
        let (start, end) = (0, WINDOW);
        let mut heard = received(&[(0, 20 * RATE), (5 * RATE, 25 * RATE)]);
        assert!(!heard.covers(start, end));
        heard.add(10 * RATE, 28 * RATE);
        assert!(!heard.covers(start, end));
        heard.add(28 * RATE, WINDOW);
        assert!(heard.covers(start, end));
    }

    #[test]
    fn a_word_is_kept_inside_the_delivered_span_holding_its_midpoint() {
        let pass_start = 40 * RATE + 7;
        let heard = received(&[(pass_start, 60 * RATE)]);
        let word = |start: i64, end: i64| Word {
            start,
            end,
            text: "word".to_owned(),
        };
        assert_eq!(
            heard.delivered_part(&word(40 * RATE, 40 * RATE + RATE / 2)),
            Some((pass_start, 40 * RATE + RATE / 2))
        );
        assert_eq!(
            heard.delivered_part(&word(39 * RATE, pass_start + 10)),
            None
        );
        assert_eq!(
            heard.delivered_part(&word(59 * RATE, 61 * RATE)),
            Some((59 * RATE, 60 * RATE))
        );
        assert_eq!(
            heard.delivered_part(&word(45 * RATE, 46 * RATE)),
            Some((45 * RATE, 46 * RATE))
        );
    }

    #[test]
    fn a_cpu_without_an_instruction_set_ggml_uses_is_refused_naming_it() {
        assert_eq!(check_cpu(&[("AVX", true), ("FMA", true)]), Ok(()));
        assert_eq!(check_cpu(&[]), Ok(()));
        let refused = check_cpu(&[("AVX", true), ("AVX2", false), ("FMA", false)])
            .expect_err("refused")
            .0;
        assert!(
            refused.ends_with("needs a CPU with AVX, AVX2, FMA; this one lacks AVX2, FMA"),
            "{refused}"
        );
    }

    #[test]
    fn gpu_allowed_honors_host_gpu_policy_under_auto() {
        use alpha2_plugin_sdk::{AdapterClass, GpuBackend, GpuHints, GpuPreference};
        use serde_json::json;

        let make_ctx = |params: serde_json::Value, gpu: Option<GpuHints>| -> Context {
            let mut ctx: Context = serde_json::from_value(json!({
                "range": { "start": 0, "end": 120_000 },
                "passes": [{ "start": 0, "direction": "forward" }],
                "from": "source",
                "params": params,
            }))
            .expect("valid context");
            ctx.gpu = gpu;
            ctx
        };

        let allowed = GpuHints {
            allowed: true,
            preference: GpuPreference::Auto,
            adapter_class: AdapterClass::AppleUnified,
            backend: GpuBackend::Metal,
        };
        let denied = GpuHints {
            allowed: false,
            preference: GpuPreference::Cpu,
            adapter_class: AdapterClass::AppleUnified,
            backend: GpuBackend::Metal,
        };

        assert_eq!(gpu_allowed(&make_ctx(json!({}), None)), Ok(true));
        assert_eq!(
            gpu_allowed(&make_ctx(json!({ "device": "auto" }), None)),
            Ok(true)
        );
        assert_eq!(
            gpu_allowed(&make_ctx(json!({ "device": "cpu" }), None)),
            Ok(false)
        );

        assert_eq!(gpu_allowed(&make_ctx(json!({}), Some(allowed))), Ok(true));
        assert_eq!(
            gpu_allowed(&make_ctx(json!({ "device": "auto" }), Some(allowed))),
            Ok(true)
        );
        assert_eq!(
            gpu_allowed(&make_ctx(json!({ "device": "cpu" }), Some(allowed))),
            Ok(false)
        );

        assert_eq!(gpu_allowed(&make_ctx(json!({}), Some(denied))), Ok(false));
        assert_eq!(
            gpu_allowed(&make_ctx(json!({ "device": "auto" }), Some(denied))),
            Ok(false)
        );
        assert_eq!(
            gpu_allowed(&make_ctx(json!({ "device": "cpu" }), Some(denied))),
            Ok(false)
        );
        assert!(gpu_allowed(&make_ctx(json!({ "device": "gpu" }), Some(allowed))).is_err());
    }
}
