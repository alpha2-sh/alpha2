use super::*;
use crate::{ModelError, Shutter, ShutterProblem};

fn rate(num: u32, den: u32) -> FrameRate {
    FrameRate::new(num, den).expect("valid rate")
}

#[test]
fn a_default_shutter_and_an_unset_flag_are_not_written() {
    let project = project();
    let json = serde_json::to_string(&project).expect("serializes");
    assert!(!json.contains("shutter"), "{json}");
    assert!(!json.contains("motion_blur"), "{json}");
    let parsed = Project::from_json(&json).expect("round trip");
    assert_eq!(parsed.settings.shutter, Shutter::default());
    assert!(!parsed.timeline.tracks[0].clips[0].motion_blur);
    assert_eq!(serde_json::to_string(&parsed).expect("serializes"), json);

    let mut marked = project;
    marked.settings.shutter.samples = 32;
    marked.timeline.tracks[0].clips[0].motion_blur = true;
    marked.compositions.push(crate::Composition {
        nodes: vec![crate::CompositionNode::new(
            id(crate::NodeId::new, "placed"),
            crate::NodeOp::Transform {
                input: None,
                transform: crate::VisualProperties::default(),
                motion_blur: true,
            },
        )],
        ..crate::Composition::new(id(crate::CompositionId::new, "graph"))
    });
    let json = serde_json::to_value(&marked).expect("serializes");
    assert_eq!(
        json["settings"]["shutter"],
        serde_json::json!({ "angle_degrees": 180.0, "phase_degrees": -90.0, "samples": 32 })
    );
    assert_eq!(
        json["timeline"]["tracks"][0]["clips"][0]["motion_blur"],
        true
    );
    assert_eq!(
        json["compositions"][0]["nodes"][0]["op"]["motion_blur"],
        true
    );
    assert_eq!(
        Project::from_json(&json.to_string()).expect("round trip"),
        marked
    );

    let partial = serde_json::from_str::<Shutter>(r#"{"angle_degrees":360}"#).expect("defaults");
    assert_eq!(
        partial,
        Shutter {
            angle_degrees: 360.0,
            ..Shutter::default()
        }
    );
}

#[test]
fn shutter_values_are_checked() {
    let default = Shutter::default();
    assert_eq!(
        (
            default.angle_degrees,
            default.phase_degrees,
            default.samples
        ),
        (180.0, -90.0, 16)
    );
    let with = |change: fn(&mut Shutter)| {
        let mut project = project();
        change(&mut project.settings.shutter);
        project.validate()
    };
    let refused = |problem| Err(ModelError::InvalidShutter(problem));
    for angle in [
        (|shutter| shutter.angle_degrees = 0.0) as fn(&mut Shutter),
        |shutter| shutter.angle_degrees = -1.0,
        |shutter| shutter.angle_degrees = 720.5,
        |shutter| shutter.angle_degrees = f32::NAN,
        |shutter| shutter.angle_degrees = f32::INFINITY,
    ] {
        assert_eq!(with(angle), refused(ShutterProblem::Angle));
    }
    for phase in [
        (|shutter| shutter.phase_degrees = -360.5) as fn(&mut Shutter),
        |shutter| shutter.phase_degrees = 360.5,
        |shutter| shutter.phase_degrees = f32::NAN,
        |shutter| shutter.phase_degrees = f32::NEG_INFINITY,
    ] {
        assert_eq!(with(phase), refused(ShutterProblem::Phase));
    }
    for samples in [
        (|shutter| shutter.samples = 0) as fn(&mut Shutter),
        |shutter| shutter.samples = 1,
        |shutter| shutter.samples = 3,
        |shutter| shutter.samples = 128,
    ] {
        assert_eq!(with(samples), refused(ShutterProblem::Samples));
    }
    for valid in [
        (|shutter| shutter.angle_degrees = 720.0) as fn(&mut Shutter),
        |shutter| shutter.angle_degrees = 0.001,
        |shutter| shutter.phase_degrees = -360.0,
        |shutter| shutter.phase_degrees = 360.0,
        |shutter| shutter.samples = 2,
        |shutter| shutter.samples = 64,
    ] {
        assert_eq!(with(valid), Ok(()));
    }
    assert_eq!(
        project().settings.with_shutter(Shutter {
            samples: 3,
            ..Shutter::default()
        }),
        Err(ModelError::InvalidShutter(ShutterProblem::Samples))
    );
    assert_eq!(
        ModelError::InvalidShutter(ShutterProblem::Angle).to_string(),
        "the shutter angle must be above 0 and at most 720 degrees"
    );
    assert_eq!(
        ModelError::InvalidShutter(ShutterProblem::Phase).to_string(),
        "the shutter phase must be within -360..=360 degrees"
    );
    assert_eq!(
        ModelError::InvalidShutter(ShutterProblem::Samples).to_string(),
        "the shutter samples must be a power of two from 2 to 64"
    );
}

#[test]
fn sample_times_are_midpoints_of_the_open_interval() {
    let shutter = Shutter::default();
    let frame = MediaTime(1_200_000);
    let shifts = |shutter: Shutter, rate: FrameRate, count: u32| {
        (0..count)
            .map(|index| shutter.sample_time(frame, rate, index, count).ticks() - frame.ticks())
            .collect::<Vec<_>>()
    };

    assert_eq!(shifts(shutter, rate(24, 1), 2), [-625, 625]);
    assert_eq!(shifts(shutter, rate(30, 1), 2), [-500, 500]);
    assert_eq!(shifts(shutter, rate(30_000, 1_001), 2), [-500, 501]);
    assert_eq!(shifts(shutter, rate(60, 1), 2), [-250, 250]);

    assert_eq!(
        shifts(shutter, rate(24, 1), 16),
        [
            -1172, -1016, -859, -703, -547, -391, -234, -78, 78, 234, 391, 547, 703, 859, 1016,
            1172
        ]
    );
    assert_eq!(
        shifts(shutter, rate(30, 1), 16),
        [
            -937, -812, -687, -562, -437, -312, -187, -62, 63, 188, 313, 438, 563, 688, 813, 938
        ]
    );
    assert_eq!(
        shifts(shutter, rate(30_000, 1_001), 16),
        [
            -938, -813, -688, -563, -438, -313, -188, -63, 63, 188, 313, 438, 563, 688, 813, 938
        ]
    );
    assert_eq!(
        shifts(shutter, rate(60, 1), 16),
        [
            -469, -406, -344, -281, -219, -156, -94, -31, 31, 94, 156, 219, 281, 344, 406, 469
        ]
    );

    for (rate, first, last) in [
        (rate(24, 1), -1230, 1230),
        (rate(30, 1), -984, 984),
        (rate(30_000, 1_001), -985, 985),
        (rate(60, 1), -492, 492),
    ] {
        let fine = shifts(shutter, rate, 64);
        assert_eq!((fine[0], fine[63]), (first, last), "{rate}");
        assert!(fine.windows(2).all(|pair| pair[0] < pair[1]), "{rate}");
        let centre = fine.iter().sum::<i64>();
        assert!(centre.abs() <= 32, "{rate}: {centre}");
    }

    let whole = Shutter {
        angle_degrees: 360.0,
        phase_degrees: 0.0,
        samples: 2,
    };
    assert_eq!(shifts(whole, rate(30, 1), 2), [1000, 3000]);
    let trailing = Shutter {
        angle_degrees: 720.0,
        phase_degrees: -360.0,
        samples: 2,
    };
    assert_eq!(shifts(trailing, rate(30, 1), 4), [-3000, -1000, 1000, 3000]);
    assert_eq!(
        shutter.sample_time(MediaTime(i64::MAX), rate(24, 1), 15, 16),
        MediaTime(i64::MAX)
    );
}

#[test]
fn the_reach_holds_the_frame_time_and_every_sample_time() {
    let frame = MediaTime(1_200_000);
    let shutter = |phase_degrees: f32, angle_degrees: f32| Shutter {
        angle_degrees,
        phase_degrees,
        samples: 64,
    };
    assert_eq!(shutter(-90.0, 180.0).reach(rate(30, 1)), (-1000, 1000));
    assert_eq!(shutter(180.0, 180.0).reach(rate(30, 1)), (0, 4000));
    assert_eq!(shutter(-360.0, 180.0).reach(rate(30, 1)), (-4000, 0));
    assert_eq!(shutter(-360.0, 720.0).reach(rate(30, 1)), (-4000, 4000));
    for shutter in [
        shutter(-90.0, 180.0),
        shutter(180.0, 180.0),
        shutter(-360.0, 180.0),
        shutter(-360.0, 720.0),
        shutter(37.0, 11.0),
    ] {
        for rate in [rate(24, 1), rate(30_000, 1_001), rate(60, 1), rate(120, 1)] {
            let (before, after) = shutter.reach(rate);
            assert!(before <= 0 && after >= 0, "{shutter:?} {rate}");
            for count in [2, 16, 64] {
                for index in 0..count {
                    let shift =
                        shutter.sample_time(frame, rate, index, count).ticks() - frame.ticks();
                    assert!(
                        (before..=after).contains(&shift),
                        "{shutter:?} {rate} {shift}"
                    );
                }
            }
        }
    }
}

#[test]
fn motion_blur_on_a_transform_that_never_changes_is_reported() {
    use crate::{LintIssue, LintOwner};
    let mut project = project();
    let clip = project.timeline.tracks[0].clips[0].id.clone();
    let on_clip = LintIssue::MotionBlurWithoutMotion {
        owner: LintOwner::Clip { clip },
    };
    assert!(!project.lint().contains(&on_clip));
    project.timeline.tracks[0].clips[0].motion_blur = true;
    assert!(project.lint().contains(&on_clip));

    let node = |motion_blur| {
        crate::CompositionNode::new(
            id(crate::NodeId::new, "placed"),
            crate::NodeOp::Transform {
                input: None,
                transform: crate::VisualProperties::default(),
                motion_blur,
            },
        )
    };
    let on_node = LintIssue::MotionBlurWithoutMotion {
        owner: LintOwner::CompositionNode {
            composition: id(crate::CompositionId::new, "graph"),
            node: id(crate::NodeId::new, "placed"),
        },
    };
    project.compositions.push(crate::Composition {
        nodes: vec![node(false)],
        ..crate::Composition::new(id(crate::CompositionId::new, "graph"))
    });
    assert!(!project.lint().contains(&on_node));
    project.compositions[0].nodes = vec![node(true)];
    assert!(project.lint().contains(&on_node));
    assert_eq!(
        serde_json::to_value(&on_node).expect("serializes"),
        serde_json::json!({ "kind": "motion_blur_without_motion", "owner": {
            "type": "composition_node", "composition": "graph", "node": "placed" } })
    );
}
