use alpha2_audio::{CONTROL_INTERVAL, ControlLane, Controls};

use crate::ConfigEffect;
pub const SAMPLES: u16 = 256;

const INTERVALS: u8 = 8;
const _: () = assert!(INTERVALS as i64 * CONTROL_INTERVAL == SAMPLES as i64);
const POINTS: usize = INTERVALS as usize + 1;

fn progress(sample: i64) -> f32 {
    let along = u16::try_from(sample.max(0)).map_or(SAMPLES, |sample| sample.min(SAMPLES));
    f32::from(along) / f32::from(SAMPLES)
}

fn between(from: f32, to: f32, sample: i64) -> f32 {
    let progress = progress(sample);
    from * (1.0 - progress) + to * progress
}

#[derive(Clone, Copy, Debug)]
pub struct Glide {
    from: f32,
    to: f32,
    elapsed: i64,
}

impl Glide {
    pub const fn at_rest(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            elapsed: SAMPLES as i64,
        }
    }

    pub fn is_unity(&self) -> bool {
        self.elapsed >= i64::from(SAMPLES) && self.to.to_bits() == 1.0_f32.to_bits()
    }

    pub fn move_to(&mut self, value: f32) {
        if value.to_bits() == self.to.to_bits() {
            return;
        }
        *self = Self {
            from: between(self.from, self.to, self.elapsed),
            to: value,
            elapsed: 0,
        };
    }

    pub fn settle(&mut self) {
        *self = Self::at_rest(self.to);
    }

    pub fn apply(&self, samples: &mut [f32]) {
        let left = usize::try_from(i64::from(SAMPLES) - self.elapsed).unwrap_or(0);
        let (moving, steady) = samples.split_at_mut(left.min(samples.len()));
        for (sample, at) in moving.iter_mut().zip(self.elapsed..) {
            *sample *= between(self.from, self.to, at);
        }
        for sample in steady {
            *sample *= self.to;
        }
    }

    pub fn advance(&mut self, frames: usize) {
        self.elapsed = after(self.elapsed, frames);
    }
}

fn after(elapsed: i64, frames: usize) -> i64 {
    elapsed.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX))
}
#[derive(Debug)]
pub struct Motion {
    lanes: Vec<ControlLane>,
    values: Vec<f32>,
    elapsed: i64,
}

impl Motion {
    pub fn between(
        before: &[ConfigEffect],
        after: &[ConfigEffect],
        now: impl Fn(usize) -> Option<Vec<f32>>,
    ) -> Option<Self> {
        let mut motion = Self {
            lanes: Vec::new(),
            values: Vec::new(),
            elapsed: 0,
        };
        for (node, (before, after)) in before.iter().zip(after).enumerate() {
            if !before.moves_to(after) {
                continue;
            }
            let from = now(node).unwrap_or_else(|| before.control_values());
            let to = after.control_values();
            if from == to {
                continue;
            }
            motion.lanes.push(ControlLane {
                node,
                first_point: 0,
                points: POINTS,
                offset: motion.values.len(),
            });
            for point in (0_i64..).take(POINTS) {
                motion.values.extend(
                    from.iter()
                        .zip(&to)
                        .map(|(from, to)| between(*from, *to, point * CONTROL_INTERVAL)),
                );
            }
        }
        (!motion.lanes.is_empty()).then_some(motion)
    }

    fn lane_values(&self, lane: usize) -> core::ops::Range<usize> {
        let end = self
            .lanes
            .get(lane + 1)
            .map_or(self.values.len(), |next| next.offset);
        self.lanes[lane].offset..end
    }
    pub fn values(&self, node: usize, upstream: u32) -> Option<Vec<f32>> {
        let lane = self.lanes.iter().position(|lane| lane.node == node)?;
        let values = &self.values[self.lane_values(lane)];
        let params = values.len() / POINTS;
        Some(
            values[..params]
                .iter()
                .zip(&values[values.len() - params..])
                .map(|(from, to)| between(*from, *to, self.elapsed - i64::from(upstream)))
                .collect(),
        )
    }
    pub fn is_heard(&self, latency: u32) -> bool {
        self.elapsed <= i64::from(SAMPLES) + i64::from(latency)
    }

    pub const fn elapsed(&self) -> i64 {
        self.elapsed
    }

    pub fn controls(&self) -> Controls<'_> {
        Controls {
            lanes: &self.lanes,
            values: &self.values,
        }
    }

    pub fn advance(&mut self, frames: usize) {
        self.elapsed = after(self.elapsed, frames);
    }
    pub fn settle(&mut self) {
        for lane in 0..self.lanes.len() {
            let range = self.lane_values(lane);
            let params = range.len() / POINTS;
            let target = range.end - params..range.end;
            for start in range.step_by(params) {
                self.values.copy_within(target.clone(), start);
            }
        }
        self.elapsed = 0;
    }
}
