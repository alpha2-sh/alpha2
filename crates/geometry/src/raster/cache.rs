//! Coverage cached between frames so unchanged paths are not rasterized again.

use super::TileCoverage;
use crate::{IRect, StableHash};
use alpha2_model::FillRule;
use kurbo::BezPath;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// The key of `path`'s coverage under `rule` in `clip`, hashed from exact bits.
#[must_use]
pub fn coverage_key(path: &BezPath, rule: FillRule, clip: IRect) -> u128 {
    let mut hash = StableHash::new();
    hash.bytes(b"coverage");
    hash.path(path);
    hash.u32(match rule {
        FillRule::Nonzero => 0,
        FillRule::Evenodd => 1,
    });
    for edge in [clip.x0, clip.y0, clip.x1, clip.y1] {
        hash.u32(edge.cast_unsigned());
    }
    hash.finish()
}

/// An LRU coverage cache with a byte budget.
#[derive(Debug)]
pub struct CoverageCache {
    budget: usize,
    bytes: usize,
    clock: u64,
    entries: HashMap<u128, (Arc<TileCoverage>, u64)>,
    by_use: BTreeMap<u64, u128>,
    hits: u64,
    misses: u64,
}

/// The default budget: 64 MiB of tiles.
pub const DEFAULT_COVERAGE_BUDGET: usize = 64 * 1024 * 1024;

impl Default for CoverageCache {
    fn default() -> Self {
        Self::new(DEFAULT_COVERAGE_BUDGET)
    }
}

impl CoverageCache {
    /// An empty cache holding at most `budget` bytes.
    #[must_use]
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            bytes: 0,
            clock: 0,
            entries: HashMap::new(),
            by_use: BTreeMap::new(),
            hits: 0,
            misses: 0,
        }
    }

    /// The coverage kept under `key`, now the most recently used.
    pub fn get(&mut self, key: u128) -> Option<Arc<TileCoverage>> {
        self.clock += 1;
        let clock = self.clock;
        if let Some((coverage, used)) = self.entries.get_mut(&key) {
            self.by_use.remove(used);
            self.by_use.insert(clock, key);
            *used = clock;
            self.hits += 1;
            Some(Arc::clone(coverage))
        } else {
            self.misses += 1;
            None
        }
    }

    /// Stores `coverage` under `key`, evicting least recently used entries until it fits.
    /// Coverage larger than the whole budget is not stored.
    pub fn insert(&mut self, key: u128, coverage: Arc<TileCoverage>) {
        let size = coverage.heap_bytes() + size_of::<TileCoverage>();
        if size > self.budget {
            return;
        }
        self.clock += 1;
        self.by_use.insert(self.clock, key);
        if let Some((old, used)) = self.entries.insert(key, (coverage, self.clock)) {
            self.by_use.remove(&used);
            self.bytes -= old.heap_bytes() + size_of::<TileCoverage>();
        }
        self.bytes += size;
        while self.bytes > self.budget {
            let Some((_, oldest)) = self.by_use.pop_first() else {
                break;
            };
            if let Some((evicted, _)) = self.entries.remove(&oldest) {
                self.bytes -= evicted.heap_bytes() + size_of::<TileCoverage>();
            }
        }
    }

    /// Drops everything kept.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.by_use.clear();
        self.bytes = 0;
    }

    /// Bytes kept.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    /// Entries kept.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is kept.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Hit and miss counts.
    #[must_use]
    pub const fn hit_counts(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{RasterScratch, rasterize};
    use kurbo::{Circle, Shape as _};

    #[test]
    fn the_least_recently_used_shapes_leave_first() {
        let clip = IRect {
            x0: 0,
            y0: 0,
            x1: 64,
            y1: 64,
        };
        let shapes = (0..5_u8)
            .map(|step| {
                let path = Circle::new((32.0, 32.0), 6.0 + 5.0 * f64::from(step)).to_path(0.1);
                let coverage = rasterize(
                    &path,
                    FillRule::Nonzero,
                    clip,
                    &mut RasterScratch::default(),
                );
                Arc::new(coverage)
            })
            .collect::<Vec<_>>();
        let size = |shape: usize| shapes[shape].heap_bytes() + size_of::<TileCoverage>();
        let budget = 8 * size(2);
        let mut cache = CoverageCache::new(budget);
        let mut oldest_first: Vec<(u128, usize)> = Vec::new();
        let mut state = 7_u32;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) % below
        };
        let (mut evicted, mut replaced) = (0, 0);
        for _ in 0..2_000 {
            let key = u128::from(random(24));
            let held = oldest_first.iter().position(|(kept, _)| *kept == key);
            if random(3) == 0 {
                assert_eq!(cache.get(key).is_some(), held.is_some());
                if let Some(index) = held {
                    let entry = oldest_first.remove(index);
                    oldest_first.push(entry);
                }
            } else {
                let shape = random(5) as usize;
                cache.insert(key, Arc::clone(&shapes[shape]));
                if let Some(index) = held {
                    oldest_first.remove(index);
                    replaced += 1;
                }
                oldest_first.push((key, shape));
                while oldest_first
                    .iter()
                    .map(|(_, shape)| size(*shape))
                    .sum::<usize>()
                    > budget
                {
                    oldest_first.remove(0);
                    evicted += 1;
                }
            }
            let kept = cache.by_use.values().copied().collect::<Vec<_>>();
            assert_eq!(
                kept,
                oldest_first.iter().map(|(key, _)| *key).collect::<Vec<_>>()
            );
            assert_eq!(cache.len(), oldest_first.len());
            assert_eq!(
                cache.bytes(),
                oldest_first
                    .iter()
                    .map(|(_, shape)| size(*shape))
                    .sum::<usize>()
            );
        }
        assert!(evicted > 100 && replaced > 100, "{evicted} {replaced}");
        cache.clear();
        assert!(cache.is_empty() && cache.by_use.is_empty());
    }
}
