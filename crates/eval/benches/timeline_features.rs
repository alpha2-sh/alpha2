//! Standalone benchmark for timelines with effects, keyframes, curves and transitions.
//! Prints `ns_per_evaluation` and `ns_per_frame_needs` per case and never fails on time. An
//! argument names the one load to run; `--tracks=N` sets how many tracks hold a clip.

use std::{hint::black_box, time::Instant};

use alpha2_eval::{ActiveIndex, evaluate, frame_needs};
use alpha2_time::MediaTime;

#[path = "support/timeline.rs"]
#[allow(dead_code)]
mod timeline;

const TRACKS: usize = 32;
const ITERATIONS: usize = 20_000;

fn main() {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let only = arguments
        .iter()
        .find(|argument| !argument.starts_with("--"));
    let tracks = arguments
        .iter()
        .find_map(|argument| argument.strip_prefix("--tracks=")?.parse().ok())
        .unwrap_or(TRACKS);
    for load in timeline::Load::ALL {
        if only.is_some_and(|only| only != load.name()) {
            continue;
        }
        let project = timeline::project(tracks, load);
        let index = ActiveIndex::build(&project).expect("benchmark project is valid");
        let iterations = match load {
            timeline::Load::PathPosition => ITERATIONS / 40,
            _ => ITERATIONS,
        };
        let time = |iteration: usize| {
            MediaTime(i64::try_from(iteration).expect("small") * 7 % timeline::SPAN_TICKS)
        };
        let per_call = |started: Instant| {
            started.elapsed().as_nanos() / u128::try_from(iterations).expect("non-zero")
        };
        let started = Instant::now();
        for iteration in 0..iterations {
            let frame = evaluate(black_box(&project), black_box(&index), time(iteration));
            black_box(frame.expect("evaluation"));
        }
        let evaluation = per_call(started);
        let started = Instant::now();
        for iteration in 0..iterations {
            let needs = frame_needs(black_box(&project), black_box(&index), time(iteration));
            black_box(needs.expect("frame needs"));
        }
        let needs = per_call(started);
        println!(
            "timeline_features load={} tracks={tracks} iterations={iterations} \
             ns_per_evaluation={evaluation} ns_per_frame_needs={needs}",
            load.name()
        );
    }
}
