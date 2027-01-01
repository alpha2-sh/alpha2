use super::tests::load;
use super::*;
use crate::{ActiveIndex, FrameDesc, evaluate};
use alpha2_model::{Clip, DataAnchor, LoopMode, TimeMap};
use alpha2_time::{FrameRate, TimeRange};
use serde_json::{Value, json};

const SOURCE_TICKS: i64 = 3;
const MIRRORED_FRAME_TICKS: i64 = 2;
const FASTEST: i64 = 2;
const PING_PONG: TimeMap = TimeMap::Loop {
    mode: LoopMode::PingPong,
};

struct Random(u64);

impl Random {
    fn below(&mut self, end: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i64::try_from(self.0 >> 33).expect("31 bits") % end.max(1)
    }

    fn within(&mut self, start: i64, end: i64) -> i64 {
        start + self.below(end - start)
    }

    fn one_of<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[usize::try_from(self.below(i64::try_from(choices.len()).expect("few")))
            .expect("an index")]
    }

    #[expect(clippy::cast_precision_loss, reason = "at most a thousand")]
    fn part(&mut self) -> f64 {
        self.below(1_000) as f64 / 1_000.0
    }

    fn interpolation(&mut self) -> Value {
        match self.below(5) {
            0 => json!({ "type": "hold" }),
            1 => json!({ "type": "linear" }),
            2 => json!({ "type": "steps", "count": 3, "position": "end" }),
            3 => {
                json!({ "type": "points", "points": [{ "x": 0.3, "y": self.part() }, { "x": 0.6, "y": 0.2 }] })
            }
            _ => {
                json!({ "type": "cubic_bezier", "x1": self.part(), "y1": 1.5 * self.part() - 0.25, "x2": self.part(), "y2": 1.0 })
            }
        }
    }

    fn key_times(&mut self, (start, end): (i64, i64)) -> Vec<i64> {
        let reach = (end - start) / 4;
        let mut times = (0..self.within(2, 6))
            .map(|_| self.within(start - reach, end + reach).max(0))
            .chain([end + reach + 1])
            .collect::<Vec<_>>();
        times.sort_unstable();
        times.dedup();
        times
    }

    fn keyed(&mut self, span: (i64, i64), mut value: impl FnMut(&mut Self) -> Value) -> Value {
        let keyframes = self
            .key_times(span)
            .into_iter()
            .map(|time| json!({ "time": time, "value": value(self), "interpolation": self.interpolation() }))
            .collect::<Vec<_>>();
        json!({ "mode": "keyframes", "keyframes": keyframes, "before": self.end(), "after": self.end() })
    }

    fn end(&mut self) -> &'static str {
        self.one_of(&["hold", "hold", "repeat", "ping_pong"])
    }

    fn visual(&mut self, span: (i64, i64)) -> Value {
        let mut position = self.keyed(
            span,
            |random| json!({ "x": random.part().round(), "y": random.part() }),
        );
        for key in position["keyframes"].as_array_mut().expect("keys") {
            if self.below(2) == 0 {
                key["out_tangent"] = json!({ "x": self.part() - 0.5, "y": self.part() - 0.5 });
            }
        }
        json!({
            "position": position,
            "orient": self.one_of(&["path", "none"]),
            "rotation_degrees": self.keyed(span, |random| json!(360.0 * random.part())),
            "opacity": { "mode": "data", "data": "level", "channel": "level" },
        })
    }

    fn time_map(&mut self, span: (i64, i64), source: (i64, i64)) -> Value {
        match self.below(7) {
            0 => json!({ "type": "forward" }),
            1 | 2 => json!({ "type": "reverse" }),
            3 => json!({ "type": "freeze", "source_time": self.within(source.0, source.1) }),
            4 => json!({ "type": "loop", "mode": "repeat" }),
            5 => json!({ "type": "loop", "mode": "ping_pong" }),
            _ => {
                let keyframes = self
                    .key_times(span)
                    .into_iter()
                    .map(|time| json!({ "time": time, "source_time": self.within(source.0, source.1), "interpolation": self.interpolation() }))
                    .collect::<Vec<_>>();
                json!({ "type": "curve", "keyframes": keyframes, "before": self.end(), "after": self.end() })
            }
        }
    }

    fn clip(&mut self, id: &str, source: &str, rate: FrameRate) -> Value {
        let start_of = |frame| rate.frame_start(frame).expect("a frame").ticks();
        let edge = |random: &mut Self, frame| start_of(frame) + random.one_of(&[0, 0, 1, 333, 700]);
        let (first, last) = (self.within(0, 6), self.within(24, 40));
        let span = (edge(self, first), edge(self, last));
        let length = span.1 - span.0;
        let from = self.below(50_000);
        let (num, den) = self.one_of(&[(1, 1), (1, 1), (2, 1), (1, 2), (1, 3), (17, 10)]);
        let mut source_range = (from, from + length * num / den);
        let time_map = self.time_map(span, source_range);
        if time_map["type"] == "loop" {
            source_range.1 = from + self.within(length / 6, length / 2);
        }
        json!({ "id": id, "source_id": source, "time_map": time_map,
                "timeline_range": { "start": span.0, "end": span.1 },
                "source_range": { "start": source_range.0, "end": source_range.1 } })
    }

    fn document(&mut self, rate: FrameRate) -> Value {
        let mut picture = self.clip("picture", "v", rate);
        let range = &picture["timeline_range"];
        let span = (
            range["start"].as_i64().expect("ticks"),
            range["end"].as_i64().expect("ticks"),
        );
        picture["visual"] = self.visual(span);
        if picture["time_map"]["type"] != "loop" {
            picture["composition"] = json!({ "id": "echo" });
        }
        let offset = self.within(-12_000, 12_000);
        let words = (0..40)
            .map(|index| json!({ "start": index * 9_000, "end": index * 9_000 + 7_000, "text": format!("w{index}") }))
            .collect::<Vec<_>>();
        let levels = (0..40).map(|_| self.part()).collect::<Vec<_>>();
        json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "sample_rate": 48_000,
                          "frame_rate": { "num": rate.numerator(), "den": rate.denominator() } },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" },
                        { "id": "a", "kind": "audio", "locator": "a.m4a" }],
            "compositions": [{ "id": "echo", "output": "both", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "shifted", "op": { "type": "time_offset", "input": "clip", "offset": offset } },
                { "id": "both", "op": { "type": "merge", "layers": [{ "input": "clip" }, { "input": "shifted" }] } } ] }],
            "timeline": { "tracks": [
                { "id": "pictures", "name": "P", "kind": "video", "clips": [picture] },
                { "id": "sound", "name": "S", "kind": "audio", "clips": [self.clip("voice", "a", rate)] },
                { "id": "subtitles", "name": "C", "kind": "caption",
                  "captions": { "from_words": { "data": "speech", "track": "sound", "max_chars": 20 } } } ] },
            "data": [
                { "id": "speech", "anchor": { "type": "source", "source_id": "a" }, "kind": "words", "words": words },
                { "id": "level", "anchor": { "type": "timeline" }, "kind": "scalars", "interpolation": "linear",
                  "channels": ["level"], "times": (0..40).map(|index| index * 7_000).collect::<Vec<i64>>(), "values": levels } ]
        })
    }
}

#[derive(Debug)]
struct Moment {
    shown: Vec<String>,
    sources: Vec<i64>,
    cues: Vec<String>,
}

fn moment(frame: &FrameDesc<'_>) -> Moment {
    let mut moment = Moment {
        shown: Vec::new(),
        sources: Vec::new(),
        cues: Vec::new(),
    };
    for clip in &frame.visual {
        moment
            .shown
            .push(format!("{} {:?}", clip.source_id, clip.visual));
        moment.sources.push(clip.source_time.ticks());
        for (step, source, time, _) in clip
            .composition
            .iter()
            .flat_map(crate::ActiveComposition::media)
        {
            moment.shown.push(format!("{step} {source}"));
            moment.sources.push(time.ticks());
        }
    }
    for clip in &frame.audio {
        moment.shown.push(clip.source_id.to_string());
        moment.sources.push(clip.source_time.ticks());
    }
    for caption in &frame.captions {
        moment.cues.push(caption.text.text().into_owned());
    }
    moment
}

fn end_of_a_backward_pass(clip: &Clip, frame: i64) -> TimeRange {
    let (start, end) = (
        clip.timeline_range.start().ticks(),
        clip.timeline_range.end().ticks(),
    );
    let pass = (end - 1 - start) / clip.source_range.duration().expect("a span").ticks();
    let held = if clip.time_map == PING_PONG && pass % 2 == 1 {
        frame
    } else {
        0
    };
    TimeRange::new(MediaTime(end - held), MediaTime(end)).expect("an ordered range")
}

#[test]
fn a_split_changes_nothing_that_a_frame_shows() {
    let rates = [
        (30, 1),
        (24, 1),
        (30_000, 1_001),
        (48_000, 1_001),
        (90, 1),
        (144, 1),
    ];
    let mut split = 0;
    for seed in 0..400_u64 {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let (num, den) = random.one_of(&rates);
        let rate = FrameRate::new(num, den).expect("a rate");
        let whole = load(&random.document(rate));
        let end = whole.extent().expect("clips").end().ticks();
        let times = Times::List(TimeList {
            list: (0..random.within(1, 5))
                .map(|_| MediaTime(random.below(end)))
                .collect(),
            anchor: Some(DataAnchor::Timeline),
        });
        let clips = ["picture", "voice"].map(|id| ClipId::new(id).expect("an id"));
        let (cut, report) = apply(
            &whole,
            &EditRequest::SplitAt {
                times,
                target: Target::Clips(clips.to_vec()),
            },
        )
        .expect("a split");
        assert_eq!(report.skipped.len(), 0);
        split += report.created.len();
        let (before, after) = (
            ActiveIndex::build(&whole).expect("an index"),
            ActiveIndex::build(&cut).expect("an index"),
        );
        let spoken_backward = whole.timeline.tracks[1].clips[0].time_map == PING_PONG;
        let whole_ticks = 120_000 * i64::from(den) % i64::from(num) == 0;
        let rounded = if whole_ticks {
            SOURCE_TICKS
        } else {
            SOURCE_TICKS + MIRRORED_FRAME_TICKS * FASTEST
        };
        let longest_frame = rate.frame_start(1).expect("a frame").ticks() + 1;
        let held = [0, 1].map(|track| {
            end_of_a_backward_pass(&whole.timeline.tracks[track].clips[0], longest_frame)
        });
        let frames = (0..).map_while(|frame| {
            let start = rate.frame_start(frame)?.ticks();
            (start < end).then_some([
                start,
                i64::midpoint(start, rate.frame_start(frame + 1)?.ticks()),
            ])
        });
        for time in frames.flatten().map(MediaTime) {
            let was = moment(&evaluate(&whole, &before, time).expect("a frame"));
            let is = moment(&evaluate(&cut, &after, time).expect("a frame"));
            let room = if held.iter().any(|held| held.contains(time)) {
                longest_frame
            } else {
                rounded
            };
            assert!(
                was.shown == is.shown
                    && (was.cues == is.cues || spoken_backward)
                    && was.sources.len() == is.sources.len()
                    && was
                        .sources
                        .iter()
                        .zip(&is.sources)
                        .all(|(was, is)| (was - is).abs() <= room),
                "seed {seed} at {num}/{den}, {}: {was:#?} became {is:#?} in {:?}",
                time.ticks(),
                whole.timeline.tracks[0].clips[0],
            );
        }
    }
    assert!(split > 400, "{split}");
}
