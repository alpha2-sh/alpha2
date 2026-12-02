//! Standalone benchmark for timelines with effects, keyframes, curves and transitions.
//! Prints `ns_per_evaluation` per case and never fails on time. An argument names the one load
//! to run.

use std::{hint::black_box, time::Instant};

use alpha2_eval::{ActiveIndex, evaluate};
use alpha2_time::MediaTime;

#[path = "support/timeline.rs"]
#[allow(dead_code)]
mod timeline;

const TRACKS: usize = 32;
const ITERATIONS: usize = 20_000;

fn main() {
    let only = std::env::args().skip(1).find(|arg| !arg.starts_with("--"));
    for load in timeline::Load::ALL {
        if only.as_deref().is_some_and(|only| only != load.name()) {
            continue;
        }
        let project = timeline::project(TRACKS, load);
        let index = ActiveIndex::build(&project).expect("benchmark project is valid");
        let iterations = match load {
            timeline::Load::PathPosition => ITERATIONS / 40,
            _ => ITERATIONS,
        };
        let started = Instant::now();
        for iteration in 0..iterations {
            let ticks = i64::try_from(iteration).expect("small") * 7 % timeline::SPAN_TICKS;
            let frame = evaluate(black_box(&project), black_box(&index), MediaTime(ticks));
            black_box(frame.expect("evaluation"));
        }
        let nanos = started.elapsed().as_nanos() / u128::try_from(iterations).expect("non-zero");
        println!(
            "timeline_features load={} tracks={TRACKS} iterations={iterations} \
             ns_per_evaluation={nanos}",
            load.name()
        );
    }
}
