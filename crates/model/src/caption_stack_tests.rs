use super::*;
use alpha2_time::TimeRange;

fn cue(start: i64, end: i64) -> CaptionCue {
    CaptionCue::new(
        TimeRange::new(MediaTime(start), MediaTime(end)).expect("a range"),
        crate::TextContent::from("Hi"),
    )
}

fn rows_and_over(captions: &Captions) -> Vec<(usize, Vec<u32>)> {
    stack_cues(captions, &captions.cues)
        .into_iter()
        .map(|stacked| (stacked.row, stacked.over))
        .collect()
}

#[test]
fn a_cue_takes_the_first_free_row_and_meets_the_lower_cues_of_its_whole_time() {
    let captions = Captions {
        cues: vec![cue(0, 400), cue(100, 200), cue(300, 500), cue(450, 600)],
        ..Captions::default()
    };
    assert_eq!(
        rows_and_over(&captions),
        [
            (0, vec![]),
            (1, vec![0]),
            (1, vec![0, 3]),
            (0, Vec::<u32>::new())
        ]
    );
}

#[test]
fn cues_that_follow_each_other_stay_in_the_first_row() {
    let captions = Captions {
        cues: vec![cue(0, 100), cue(100, 200), cue(200, 300)],
        ..Captions::default()
    };
    assert_eq!(
        stack_cues(&captions, &captions.cues),
        [(); 3].map(|()| StackedCue::default())
    );
}

#[test]
fn a_cue_placed_elsewhere_by_its_style_has_rows_of_its_own() {
    let mut captions = Captions {
        cues: vec![cue(0, 400), cue(100, 300), cue(200, 400), cue(200, 400)],
        ..Captions::default()
    };
    let base = captions.style.position;
    for (name, position) in [("top", Vec2::new(0.5, 0.1)), ("same", base)] {
        captions.styles.insert(
            name.into(),
            crate::TextStylePatch {
                position: Some(position),
                ..crate::TextStylePatch::default()
            },
        );
    }
    captions.cues[1].speaker = Some("top".into());
    captions.cues[2].style = Some("top".into());
    captions.cues[3].style = Some("same".into());
    assert_eq!(
        rows_and_over(&captions),
        [(0, vec![]), (0, vec![]), (1, vec![1]), (1, vec![0])]
    );
}

#[test]
fn the_time_of_too_many_cues_is_the_start_of_the_first_past_the_limit() {
    let limit = i64::try_from(MAX_CUES_AT_ONCE).expect("a count");
    let mut cues = (0..limit).map(|at| cue(at, 1_000)).collect::<Vec<_>>();
    cues.push(cue(1_000, 1_010));
    assert_eq!(time_of_too_many_at_once(&cues), None);
    cues.insert(MAX_CUES_AT_ONCE, cue(999, 1_001));
    assert_eq!(time_of_too_many_at_once(&cues), Some(MediaTime(999)));
}

#[test]
fn stacking_takes_time_in_line_with_the_cues() {
    let captions = |count: usize| {
        let cues = (0..i64::try_from(count).expect("a count"))
            .map(|at| cue(at * 10, at * 10 + 25))
            .collect();
        Captions {
            cues,
            ..Captions::default()
        }
    };
    alpha2_scaling_support::assert_linear(
        "stacked cues",
        crate::MAX_CAPTION_FILE_CUES / alpha2_scaling_support::GROWTH,
        captions,
        |captions| {
            let _ = stack_cues(captions, &captions.cues);
        },
    );
}
