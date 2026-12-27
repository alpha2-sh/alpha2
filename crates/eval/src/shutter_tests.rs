use alpha2_model::{Project, Shutter};
use alpha2_time::{FrameRate, MediaTime};
use serde_json::{Value, json};

use crate::{ActiveIndex, FrameShutter, StepOp, evaluate, sample_shutter, sample_visual};

fn project(edit: impl FnOnce(&mut Value)) -> Project {
    let range = json!({ "start": 0, "end": 240_000 });
    let mut document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 1920, "height": 1080, "frame_rate": { "num": 24, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v1", "kind": "video", "locator": "v1.mp4" },
            { "id": "a1", "kind": "audio", "locator": "a1.m4a" }
        ],
        "compositions": [
            { "id": "graph", "output": "placed", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "placed", "op": { "type": "transform", "input": "clip", "motion_blur": true } } ] }
        ],
        "timeline": { "tracks": [
            { "id": "t1", "name": "T1", "kind": "video", "clips": [
                { "id": "marked", "source_id": "v1", "timeline_range": range, "source_range": range,
                  "motion_blur": true, "composition": { "id": "graph" } } ] },
            { "id": "t2", "name": "T2", "kind": "video", "clips": [
                { "id": "plain", "source_id": "v1", "timeline_range": range, "source_range": range } ] },
            { "id": "t3", "name": "T3", "kind": "audio", "clips": [
                { "id": "sound", "source_id": "a1", "timeline_range": range, "source_range": range,
                  "motion_blur": true } ] }
        ] }
    });
    edit(&mut document);
    Project::from_json(&document.to_string()).expect("valid project")
}

#[test]
fn a_marked_clip_on_a_video_track_reports_its_motion() {
    let project = project(|document| {
        document["settings"]["shutter"] = json!({ "angle_degrees": 90, "samples": 32 });
    });
    let index = ActiveIndex::build(&project).expect("index");
    let frame = evaluate(&project, &index, MediaTime(60_000)).expect("frame");

    let [marked, unmarked] = frame.visual.as_slice() else {
        panic!("two visual clips: {:?}", frame.visual);
    };
    assert_eq!(
        marked.motion,
        Some(&project.timeline.tracks[0].clips[0].visual)
    );
    assert_eq!(unmarked.motion, None);
    assert_eq!(frame.audio.len(), 1);
    assert_eq!(frame.audio[0].motion, None);

    let shutter = Shutter {
        angle_degrees: 90.0,
        samples: 32,
        ..Shutter::default()
    };
    let rate = FrameRate::new(24, 1).expect("rate");
    assert_eq!(frame.shutter, Some(FrameShutter::new(shutter, rate)));
    assert_eq!(frame.shutter.expect("a shutter").max_samples, 32);

    let plan = marked.composition.expect("a composition").plan();
    assert!(matches!(
        plan.steps[plan.output].op,
        StepOp::Transform {
            motion_blur: true,
            ..
        }
    ));
}

#[test]
fn a_runtime_cap_rounds_down_to_a_power_of_two_and_below_two_turns_the_shutter_off() {
    let shutter = FrameShutter::new(Shutter::default(), FrameRate::new(30, 1).expect("rate"));
    let capped = |samples| shutter.capped(samples).map(|capped| capped.max_samples);
    assert_eq!(capped(0), None);
    assert_eq!(capped(1), None);
    assert_eq!(capped(2), Some(2));
    assert_eq!(capped(3), Some(2));
    assert_eq!(capped(8), Some(8));
    assert_eq!(capped(15), Some(8));
    assert_eq!(capped(16), Some(16));
    assert_eq!(capped(64), Some(16));
    assert_eq!(capped(u32::MAX), Some(16));
    let uneven = FrameShutter {
        max_samples: 6,
        ..shutter
    };
    assert_eq!(uneven.capped(64).map(|capped| capped.max_samples), Some(4));
    assert_eq!(
        shutter
            .capped(8)
            .and_then(|capped| capped.capped(4))
            .and_then(|capped| capped.capped(32))
            .map(|capped| capped.max_samples),
        Some(4)
    );
}

#[test]
fn shutter_samples_read_keyframes_and_data_at_their_own_times() {
    let linear = |from: Value, to: Value| {
        json!({ "mode": "keyframes", "keyframes": [
            { "time": 0, "value": from, "interpolation": { "type": "linear" } },
            { "time": 240_000, "value": to, "interpolation": { "type": "linear" } } ] })
    };
    let moving = project(|document| {
        document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
            "position": linear(json!({ "x": 0.0, "y": 0.5 }), json!({ "x": 1.0, "y": 0.5 })),
            "rotation_degrees": linear(json!(0.0), json!(360.0)),
            "opacity": linear(json!(0.0), json!(1.0)) });
    });
    let index = ActiveIndex::build(&moving).expect("index");
    let frame = evaluate(&moving, &index, MediaTime(120_000)).expect("frame");
    let shutter = frame.shutter.expect("a shutter");
    let clip = &frame.visual[0];
    let motion = clip.motion.expect("marked");
    let aspect = 1920.0 / 1080.0;
    let mut samples = Vec::new();
    sample_shutter(
        motion,
        &shutter,
        frame.time,
        4,
        aspect,
        &clip.data,
        &mut samples,
    );
    assert_eq!(samples.len(), 4);
    for (index, (sample, ticks)) in samples
        .iter()
        .zip([119_063_i64, 119_688, 120_313, 120_938])
        .enumerate()
    {
        let index = u32::try_from(index).expect("few samples");
        assert_eq!(shutter.sample_time(frame.time, index, 4), MediaTime(ticks));
        assert_eq!(
            *sample,
            sample_visual(motion, MediaTime(ticks), aspect, &clip.data)
        );
        #[expect(clippy::cast_precision_loss, reason = "a short span of ticks")]
        let along = ticks as f32 / 240_000.0;
        assert!((sample.position.x - along).abs() < 1e-6, "{sample:?}");
        assert!((sample.rotation_degrees - 360.0 * along).abs() < 1e-3);
        assert!((sample.opacity - along).abs() < 1e-6);
        assert_eq!(sample.position.y, 0.5);
        assert_eq!(sample.anchor, clip.visual.expect("visual").anchor);
    }
    assert!(samples.windows(2).all(|pair| pair[0] != pair[1]));

    sample_shutter(
        motion,
        &shutter,
        frame.time,
        2,
        aspect,
        &clip.data,
        &mut samples,
    );
    assert_eq!(samples.len(), 2);

    let frame_numbers = |interpolation: &str| {
        let times = (0..48).map(|frame| frame * 5_000).collect::<Vec<i64>>();
        let values = (0..48_u8).map(f32::from).collect::<Vec<f32>>();
        project(|document| {
            document["data"] = json!([{ "id": "frames", "anchor": { "type": "source", "source_id": "v1" },
                "kind": "scalars", "interpolation": interpolation, "channels": ["n"],
                "times": times, "values": values }]);
            document["settings"]["shutter"] = json!({ "phase_degrees": 0, "angle_degrees": 180 });
            document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
                "rotation_degrees": { "mode": "data", "data": "frames", "channel": "n", "via": { "clip": "marked" } } });
        })
    };
    let rotations = |project: &Project| {
        let index = ActiveIndex::build(project).expect("index");
        let frame = evaluate(project, &index, MediaTime(50_000)).expect("frame");
        let clip = &frame.visual[0];
        let mut samples = Vec::new();
        sample_shutter(
            clip.motion.expect("marked"),
            &frame.shutter.expect("a shutter"),
            frame.time,
            8,
            aspect,
            &clip.data,
            &mut samples,
        );
        samples
            .iter()
            .map(|sample| sample.rotation_degrees)
            .collect::<Vec<_>>()
    };
    assert_eq!(rotations(&frame_numbers("hold")), [10.0; 8]);
    let followed = rotations(&frame_numbers("linear"));
    assert!(
        followed.windows(2).all(|pair| pair[0] < pair[1]),
        "{followed:?}"
    );
    assert!(followed[0] > 10.0 && followed[7] < 10.5, "{followed:?}");
}

fn on_a_zigzag(document: &mut Value) {
    let vertices: Vec<Value> = (0..=255_u8)
        .map(|index| {
            let side = if index % 2 == 0 { 0.4 } else { 0.6 };
            json!({ "point": { "x": f64::from(index) / 255.0, "y": side },
                    "in_tangent": { "x": -0.001, "y": 0.0 }, "out_tangent": { "x": 0.001, "y": 0.0 } })
        })
        .collect();
    document["settings"]["shutter"] = json!({ "angle_degrees": 180, "samples": 64 });
    document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
        "orient": "path",
        "position": { "mode": "path",
            "path": { "subpaths": [{ "closed": false, "vertices": vertices }] },
            "distance": { "mode": "keyframes", "keyframes": [
                { "time": 0, "value": 0.0, "interpolation": { "type": "linear" } },
                { "time": 240_000, "value": 1.0, "interpolation": { "type": "linear" } }] } } });
}

fn measures_made(action: impl FnOnce()) -> usize {
    let count = || crate::path_measures::MEASURED.with(std::cell::Cell::get);
    let before = count();
    action();
    count() - before
}

#[test]
fn a_shutter_measures_a_path_once() {
    let project = project(on_a_zigzag);
    let visual = &project.timeline.tracks[0].clips[0].visual;
    let shutter = FrameShutter::new(project.settings.shutter, project.settings.frame_rate);
    let time = MediaTime(60_000);
    let aspect = 16.0 / 9.0;
    let context = crate::SampleContext::NONE;
    let mut samples = Vec::new();
    let made = measures_made(|| {
        sample_shutter(visual, &shutter, time, 64, aspect, &context, &mut samples);
    });
    assert_eq!((samples.len(), made), (64, 1));
    for (index, sample) in (0..).zip(&samples) {
        let at = shutter.sample_time(time, index, 64);
        assert_eq!(sample, &sample_visual(visual, at, aspect, &context));
    }
}

#[test]
fn an_index_measures_a_path_once_for_all_its_frames() {
    let project = project(on_a_zigzag);
    let index = ActiveIndex::build(&project).expect("index");
    let mut shown = Vec::new();
    let made = measures_made(|| {
        for frame in 0..10 {
            let frame = evaluate(&project, &index, MediaTime(frame * 5_000)).expect("frame");
            shown.push(frame.visual[0].visual.expect("a visual"));
        }
    });
    assert_eq!(made, 1);
    let visual = &project.timeline.tracks[0].clips[0].visual;
    for (frame, shown) in (0..).zip(&shown) {
        let context = crate::SampleContext::NONE;
        let alone = sample_visual(visual, MediaTime(frame * 5_000), 1920.0 / 1080.0, &context);
        assert_eq!(shown, &alone);
    }
}

#[test]
fn a_changed_path_at_the_same_place_is_measured_again() {
    let mut project = project(on_a_zigzag);
    let index = crate::DataIndex::new(&project);
    let read = |project: &Project| {
        let visual = &project.timeline.tracks[0].clips[0].visual;
        let sample = |context| sample_visual(visual, MediaTime(60_000), 1.0, &context);
        let kept = sample(crate::SampleContext::timeline(project, &index));
        assert_eq!(kept, sample(crate::SampleContext::NONE));
        kept
    };
    let before = read(&project);
    let visual = &mut project.timeline.tracks[0].clips[0].visual;
    let alpha2_model::AnimatedPoint::Path(motion) = &mut visual.position else {
        panic!("a path");
    };
    motion.path.subpaths[0].vertices.truncate(9);
    assert_ne!(read(&project), before);
}
