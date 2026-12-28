use std::collections::{HashMap, HashSet};
use std::fmt;

use alpha2_eval::{FrameNeed, SourceRead};
use alpha2_media::SourceId;
use alpha2_time::MediaTime;

use crate::assets::VideoFrameSize;

pub const SURFACE_HOLDINGS: u64 = if cfg!(target_os = "windows") { 2 } else { 1 };

#[derive(Clone, Copy, Debug)]
pub struct SurfaceLimits {
    pub surfaces: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct HardwareSource {
    pub pixels: u64,
    pub surface_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Held {
    surfaces: u64,
    bytes: u64,
}

impl Held {
    const fn fits(self, limits: SurfaceLimits) -> bool {
        self.surfaces <= limits.surfaces && self.bytes <= limits.bytes
    }

    fn add(&mut self, pictures: u64, source: HardwareSource) {
        self.surfaces = self.surfaces.saturating_add(pictures);
        self.bytes = self
            .bytes
            .saturating_add(source.surface_bytes.saturating_mul(pictures));
    }
}

impl HardwareSource {
    pub const fn of(frame: VideoFrameSize) -> Self {
        Self {
            pixels: frame.pixels,
            surface_bytes: frame.bytes.saturating_mul(SURFACE_HOLDINGS),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PastBudget {
    pub source: SourceId,
    pub at: MediaTime,
    pub surfaces: u64,
    pub bytes: u64,
}

impl fmt::Display for PastBudget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the frame at {} ticks reads {} hardware pictures ({} bytes)",
            self.at.ticks(),
            self.surfaces,
            self.bytes
        )
    }
}

pub fn past_surface_budget(
    reads: &[SourceRead],
    mut hardware: HashMap<SourceId, HardwareSource>,
    limits: SurfaceLimits,
    times: impl Iterator<Item = MediaTime>,
    mut needs: impl FnMut(MediaTime) -> Vec<FrameNeed>,
) -> Vec<PastBudget> {
    let mut moved = Vec::new();
    let mut most = Held::default();
    for read in reads {
        if let Some(source) = hardware.get(&read.source_id) {
            most.add(read.pictures as u64, *source);
        }
    }
    if most.fits(limits) {
        return moved;
    }
    let cost = software_pixels(reads, &hardware);
    let mut starting = reads.iter().collect::<Vec<_>>();
    starting.sort_by_key(|read| std::cmp::Reverse(read.span.start()));
    let mut active = Vec::<&SourceRead>::new();
    for time in times {
        while starting
            .last()
            .is_some_and(|read| read.span.start() <= time)
        {
            active.extend(starting.pop());
        }
        active.retain(|read| read.span.end() > time);
        let mut most = Held::default();
        for read in &active {
            if let Some(source) = hardware.get(&read.source_id) {
                most.add(read.pictures as u64, *source);
            }
        }
        if most.fits(limits) {
            continue;
        }
        let pictures = pictures_by_source(&needs(time));
        loop {
            let mut held = Held::default();
            for (source, count) in &pictures {
                if let Some(size) = hardware.get(source) {
                    held.add(*count, *size);
                }
            }
            if held.fits(limits) {
                break;
            }
            let Some(source) = pictures
                .keys()
                .filter(|source| hardware.contains_key(source))
                .min_by_key(|source| (cost.get(source).copied(), source.as_str().to_owned()))
                .cloned()
            else {
                break;
            };
            hardware.remove(&source);
            moved.push(PastBudget {
                source,
                at: time,
                surfaces: held.surfaces,
                bytes: held.bytes,
            });
        }
    }
    moved
}

fn software_pixels(
    reads: &[SourceRead],
    hardware: &HashMap<SourceId, HardwareSource>,
) -> HashMap<SourceId, u128> {
    let mut cost = HashMap::<SourceId, u128>::new();
    for read in reads {
        if let Some(source) = hardware.get(&read.source_id) {
            let ticks = read.span.end().ticks() - read.span.start().ticks();
            *cost.entry(read.source_id.clone()).or_default() +=
                u128::from(source.pixels) * u128::try_from(ticks).unwrap_or(0);
        }
    }
    cost
}

fn pictures_by_source(needs: &[FrameNeed]) -> HashMap<SourceId, u64> {
    let mut seen = HashSet::new();
    let mut pictures = HashMap::<SourceId, u64>::new();
    for need in needs {
        for following in [false, true] {
            if (following && !need.following)
                || !seen.insert((&need.source_id, need.media_time, following))
            {
                continue;
            }
            *pictures.entry(need.source_id.clone()).or_default() += 1;
        }
    }
    pictures
}

#[cfg(test)]
#[path = "surface_plan_tests.rs"]
mod tests;
