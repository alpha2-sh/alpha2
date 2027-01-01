//! `alpha2.scenes`: shot-cut and black-stretch video extractor plugin.
//!
//! Detects cuts using 4x4 luma histogram earth mover's distance and black runs below `black_level`.
//! Params: `sensitivity`, `min_scene_ms`, `black_level`, `min_black_ms`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use alpha2_plugin_sdk::{
    Context, Direction, Emitter, Error, Extractor, Frame, Host, NumberParam, TICKS_PER_SECOND,
    VideoFormat,
};

#[expect(clippy::cast_precision_loss, reason = "120 is exact")]
const TICKS_PER_MS: f64 = (TICKS_PER_SECOND / 1_000) as f64;
const GRID: usize = 4;
const CELLS: usize = GRID * GRID;
const LEVELS: usize = 256;
const DISTANCE_FLOOR: f64 = 0.03;
const MEDIAN_RATIO: f64 = 3.0;
const MEDIAN_WINDOW: usize = 15;
const SPIKE_RATIO: f64 = 2.0;
const NEIGHBORS: usize = 3;

const PARAMS: [NumberParam; 4] = [
    NumberParam {
        key: "sensitivity",
        default: 0.5,
        min: 0.0,
        max: 1.0,
    },
    NumberParam {
        key: "min_scene_ms",
        default: 500.0,
        min: 0.0,
        max: 60_000.0,
    },
    NumberParam {
        key: "black_level",
        default: 0.06,
        min: 0.01,
        max: 0.5,
    },
    NumberParam {
        key: "min_black_ms",
        default: 500.0,
        min: 0.0,
        max: 60_000.0,
    },
];

#[expect(
    clippy::cast_possible_truncation,
    reason = "the params are bounded to a minute"
)]
fn ms_to_ticks(ms: f64) -> i64 {
    (ms * TICKS_PER_MS).round() as i64
}

struct Picture {
    at_or_below: Box<[[u32; LEVELS]; CELLS]>,
    pixels: [u32; CELLS],
    mean_luma: f64,
}

impl Picture {
    fn of(frame: &Frame<'_>) -> Result<Self, Error> {
        if frame.format != VideoFormat::Luma8 {
            return Err("the frame is not luma8".into());
        }
        let (Ok(width), Ok(height)) = (usize::try_from(frame.width), usize::try_from(frame.height))
        else {
            return Err("the frame is too large".into());
        };
        if width == 0 || height == 0 || width.checked_mul(height) != Some(frame.data.len()) {
            return Err(Error(format!(
                "a {width}x{height} luma8 frame of {} bytes",
                frame.data.len()
            )));
        }
        let mut at_or_below = Box::new([[0_u32; LEVELS]; CELLS]);
        let mut pixels = [0_u32; CELLS];
        let mut sum = 0_u64;
        let columns = (0..width).map(|x| x * GRID / width).collect::<Vec<_>>();
        for (y, row) in frame.data.chunks_exact(width).enumerate() {
            let band = y * GRID / height * GRID;
            for (&value, &column) in row.iter().zip(&columns) {
                at_or_below[band + column][usize::from(value)] += 1;
                pixels[band + column] += 1;
                sum += u64::from(value);
            }
        }
        for histogram in &mut *at_or_below {
            for level in 1..LEVELS {
                histogram[level] += histogram[level - 1];
            }
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "a frame has far fewer than 2^52 pixels"
        )]
        let mean_luma = sum as f64 / (frame.data.len() as f64 * 255.0);
        Ok(Self {
            at_or_below,
            pixels,
            mean_luma,
        })
    }

    fn distance(&self, other: &Self) -> f64 {
        let mut total = 0.0;
        let mut cells = 0_u32;
        for cell in 0..CELLS {
            let (own, theirs) = (
                u128::from(self.pixels[cell]),
                u128::from(other.pixels[cell]),
            );
            if own == 0 || theirs == 0 {
                continue;
            }
            let moved: u128 = self.at_or_below[cell][..LEVELS - 1]
                .iter()
                .zip(&other.at_or_below[cell][..LEVELS - 1])
                .map(|(&mine, &yours)| {
                    (u128::from(mine) * theirs).abs_diff(u128::from(yours) * own)
                })
                .sum();
            #[expect(
                clippy::cast_precision_loss,
                reason = "a ratio needs no more than 52 bits"
            )]
            let cell_distance = moved as f64 / ((own * theirs) as f64 * 255.0);
            total += cell_distance;
            cells += 1;
        }
        if cells == 0 {
            0.0
        } else {
            total / f64::from(cells)
        }
    }
}

struct Step {
    cut_at: i64,
    distance: f64,
}

struct BlackRun {
    start: i64,
    last_frame: i64,
    end: Option<i64>,
    darkness: f64,
    frames: u32,
}

struct FirstFrame {
    time: i64,
    pass_start: i64,
    before: Option<i64>,
    after: Option<i64>,
}

impl FirstFrame {
    fn end(&self, all: &[Self]) -> i64 {
        if let Some(after) = self.after {
            return after;
        }
        let length = self.before.map_or(0, |before| self.time - before);
        let estimate = (self.time + length).max(self.pass_start + 1);
        all.iter()
            .map(|other| other.time)
            .filter(|time| *time > self.time)
            .fold(estimate, i64::min)
    }
}

struct Found {
    start: i64,
    end: i64,
    score: f32,
}

struct PassState {
    direction: Direction,
    start: i64,
    previous: Option<(i64, Picture)>,
    steps: VecDeque<Step>,
    unjudged: usize,
    black: Option<BlackRun>,
}

impl PassState {
    fn new(direction: Direction, start: i64) -> Self {
        Self {
            direction,
            start,
            previous: None,
            steps: VecDeque::with_capacity(MEDIAN_WINDOW + NEIGHBORS + 2),
            unjudged: 0,
            black: None,
        }
    }
}

/// The extractor.
pub struct Scenes {
    strictness: f64,
    min_scene: i64,
    black_level: f64,
    min_black: i64,
    range: (i64, i64),
    pass_starts: Vec<i64>,
    state: PassState,
    cuts: BTreeSet<i64>,
    deferred_cuts: Vec<Found>,
    first_frames: Vec<FirstFrame>,
    black_by_start: BTreeMap<i64, BlackRun>,
}

impl Scenes {
    fn judge(&self, index: usize) -> Option<Found> {
        let steps = &self.state.steps;
        let step = &steps[index];
        let mut window = steps
            .range(index.saturating_sub(MEDIAN_WINDOW)..index)
            .map(|step| step.distance)
            .collect::<Vec<_>>();
        window.sort_by(f64::total_cmp);
        let median = window.get(window.len().saturating_sub(1) / 2).copied();
        let threshold = self.strictness * DISTANCE_FLOOR.max(MEDIAN_RATIO * median.unwrap_or(0.0));
        let nearest = steps
            .range(index.saturating_sub(NEIGHBORS)..index)
            .chain(steps.range(index + 1..(index + 1 + NEIGHBORS).min(steps.len())))
            .map(|step| step.distance)
            .fold(0.0, f64::max);
        let isolated = step.distance >= SPIKE_RATIO * nearest;
        let gap = self.min_scene.max(1);
        let spaced = self
            .cuts
            .range(step.cut_at - gap + 1..step.cut_at + gap)
            .next()
            .is_none();
        let inside = (self.range.0..self.range.1).contains(&step.cut_at);
        #[expect(clippy::cast_possible_truncation, reason = "a score from 0 to 1")]
        (step.distance > threshold && isolated && spaced && inside).then(|| Found {
            start: step.cut_at,
            end: step.cut_at,
            score: (1.0 - threshold / step.distance) as f32,
        })
    }

    fn judge_next(&mut self) -> Option<Found> {
        let index = self.state.steps.len() - self.state.unjudged;
        self.state.unjudged -= 1;
        let found = self.judge(index);
        if let Some(cut) = &found {
            self.cuts.insert(cut.start);
        }
        found
    }

    fn note_neighbors(&mut self, time: i64) {
        let Some(previous) = self.state.previous.as_ref().map(|(time, _)| *time) else {
            self.first_frames.push(FirstFrame {
                time,
                pass_start: self.state.start,
                before: None,
                after: None,
            });
            return;
        };
        let (earlier, later) = (previous.min(time), previous.max(time));
        for first in &mut self.first_frames {
            if first.time == earlier {
                first.after = Some(later);
            }
            if first.time == later {
                first.before = Some(earlier);
            }
        }
    }

    fn is_in_a_closed_run(&self, time: i64) -> bool {
        self.black_by_start
            .range(..=time)
            .next_back()
            .is_some_and(|(_, run)| time <= run.last_frame)
    }

    fn take_luma(&mut self, time: i64, mean_luma: f64) {
        let is_black = mean_luma < self.black_level;
        if !is_black || self.is_in_a_closed_run(time) {
            self.close_black(time);
            return;
        }
        let darkness = 1.0 - mean_luma / self.black_level;
        match &mut self.state.black {
            Some(run) => {
                run.start = run.start.min(time);
                run.last_frame = run.last_frame.max(time);
                run.darkness += darkness;
                run.frames += 1;
            }
            None => {
                self.state.black = Some(BlackRun {
                    start: time,
                    last_frame: time,
                    end: match self.state.direction {
                        Direction::Forward => None,
                        Direction::Backward => self.state.previous.as_ref().map(|(time, _)| *time),
                    },
                    darkness,
                    frames: 1,
                });
            }
        }
    }

    fn close_black(&mut self, next: i64) {
        if let Some(mut run) = self.state.black.take() {
            if self.state.direction == Direction::Forward {
                run.end = Some(next);
            }
            self.black_by_start.insert(run.start, run);
        }
    }

    fn whole_black_runs(&mut self) -> Vec<Found> {
        let mut joined: Vec<(BlackRun, i64)> = Vec::new();
        for run in std::mem::take(&mut self.black_by_start).into_values() {
            let end = run.end.unwrap_or_else(|| {
                self.first_frames
                    .iter()
                    .filter(|first| first.time == run.last_frame)
                    .map(|first| first.end(&self.first_frames))
                    .fold(run.last_frame, i64::max)
            });
            match joined.last_mut() {
                Some((before, before_end)) if *before_end >= run.start => {
                    before.darkness += run.darkness;
                    before.frames += run.frames;
                    *before_end = end.max(*before_end);
                }
                _ => joined.push((run, end)),
            }
        }
        joined
            .into_iter()
            .map(|(run, end)| {
                #[expect(clippy::cast_possible_truncation, reason = "a score from 0 to 1")]
                let score = (run.darkness / f64::from(run.frames)) as f32;
                Found {
                    start: run.start.max(self.range.0),
                    end: end.min(self.range.1),
                    score,
                }
            })
            .filter(|found| found.end - found.start >= self.min_black.max(1))
            .collect()
    }

    fn emit_cut(out: &mut Emitter, cut: &Found) {
        out.interval("cuts", cut.start, cut.end, None, Some(cut.score));
    }

    fn close_pass(&mut self) {
        while self.state.unjudged > 0 {
            if let Some(found) = self.judge_next() {
                self.deferred_cuts.push(found);
            }
        }
        self.close_black(self.range.1);
    }
}

impl Extractor for Scenes {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, _host: &Host) -> Result<Self, Error> {
        let [sensitivity, min_scene_ms, black_level, min_black_ms] =
            context.number_params("alpha2.scenes", &PARAMS)?;
        Ok(Self {
            strictness: (3.0 - 2.0 * sensitivity) / (1.0 + 2.0 * sensitivity),
            min_scene: ms_to_ticks(min_scene_ms),
            black_level,
            min_black: ms_to_ticks(min_black_ms),
            range: (context.range.start, context.range.end),
            pass_starts: context.passes.iter().map(|pass| pass.start).collect(),
            state: PassState::new(Direction::Forward, context.range.start),
            cuts: BTreeSet::new(),
            deferred_cuts: Vec::new(),
            first_frames: Vec::new(),
            black_by_start: BTreeMap::new(),
        })
    }

    fn pass(&mut self, pass: u32, direction: Direction) -> Result<(), Error> {
        self.close_pass();
        let start = usize::try_from(pass)
            .ok()
            .and_then(|pass| self.pass_starts.get(pass))
            .copied()
            .unwrap_or(self.range.0);
        self.state = PassState::new(direction, start);
        Ok(())
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        let picture = Picture::of(frame)?;
        let forward = self.state.direction == Direction::Forward;
        self.note_neighbors(frame.time);
        self.take_luma(frame.time, picture.mean_luma);

        if let Some((time, before)) = self.state.previous.take() {
            if self.state.steps.len() == MEDIAN_WINDOW + 1 + NEIGHBORS {
                self.state.steps.pop_front();
            }
            self.state.steps.push_back(Step {
                cut_at: if forward { frame.time } else { time },
                distance: before.distance(&picture),
            });
            self.state.unjudged += 1;
            if self.state.unjudged > NEIGHBORS
                && let Some(found) = self.judge_next()
            {
                Self::emit_cut(out, &found);
            }
        }
        self.state.previous = Some((frame.time, picture));
        Ok(())
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        self.close_pass();
        for found in std::mem::take(&mut self.deferred_cuts) {
            Self::emit_cut(out, &found);
        }
        for black in self.whole_black_runs() {
            out.interval("black", black.start, black.end, None, Some(black.score));
        }
        Ok(())
    }
}

alpha2_plugin_sdk::export_extractor!(Scenes);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_descriptor_declares_the_defaults_and_bounds_the_plugin_uses() {
        let descriptor: serde_json::Value =
            serde_json::from_str(<Scenes as Extractor>::DESCRIPTOR).expect("descriptor");
        for param in PARAMS {
            let schema = &descriptor["params_schema"]["properties"][param.key];
            assert_eq!(schema["default"].as_f64(), Some(param.default), "{param:?}");
            assert_eq!(schema["minimum"].as_f64(), Some(param.min), "{param:?}");
            assert_eq!(schema["maximum"].as_f64(), Some(param.max), "{param:?}");
        }
    }

    fn flat(level: u8) -> Picture {
        let data = vec![level; 16 * 9];
        Picture::of(&Frame {
            time: 0,
            width: 16,
            height: 9,
            format: VideoFormat::Luma8,
            data: &data,
        })
        .expect("picture")
    }

    #[test]
    fn the_distance_is_the_mean_luma_shift_of_flat_frames() {
        assert!((flat(0).distance(&flat(255)) - 1.0).abs() < 1e-12);
        assert!((flat(100).distance(&flat(151)) - 51.0 / 255.0).abs() < 1e-12);
        assert!(flat(80).distance(&flat(80)).abs() < 1e-12);
    }
}
