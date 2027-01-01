use alpha2_model::{Clip, Generator, Project, Track, TrackKind};
use serde_json::{Value, json};

use super::{SECOND, compile, compile_error, compile_with_font, project};

fn cues(given: &[(f64, f64, &str)]) -> Value {
    let cues = given
        .iter()
        .map(|(start, end, text)| json!({"start": start, "end": end, "text": text}));
    json!({"type": "captions", "cues": cues.collect::<Vec<_>>()})
}

fn of_kind(project: &Project, kind: TrackKind) -> Vec<&Track> {
    let tracks = project.timeline.tracks.iter();
    tracks.filter(|track| track.kind == kind).collect()
}

fn cues_left(project: &Project) -> Vec<String> {
    of_kind(project, TrackKind::Caption)
        .into_iter()
        .filter_map(|track| track.captions.as_ref())
        .flat_map(|captions| &captions.cues)
        .map(|cue| cue.text.text().into_owned())
        .collect()
}

fn texts(project: &Project) -> Vec<(&Clip, String)> {
    let clips = of_kind(project, TrackKind::Video);
    let clips = clips.into_iter().flat_map(|track| &track.clips);
    clips
        .filter_map(|clip| {
            let mut sources = project.sources.iter();
            let source = sources.find(|source| source.id == clip.source_id)?;
            match source.generator.as_ref()? {
                Generator::Text { text, .. } => Some((clip, text.text().into_owned())),
                _ => None,
            }
        })
        .collect()
}

#[test]
fn captions_move_with_the_node_they_are_in() {
    for motion in [
        json!({"enter": {"type": "slide", "direction": "left", "duration": 2, "distance": 800}}),
        json!({"enter": {"type": "scale", "duration": 2}}),
        json!({"enter": {"type": "fade", "duration": 2}, "exit": {"type": "fade", "duration": 1}}),
    ] {
        let mut stack = json!({"type": "stack", "duration": 8, "children": [
            cues(&[(0.0, 1.5, "one"), (1.5, 3.0, "two"), (3.0, 6.0, "three"), (6.5, 8.0, "four")]),
            {"type": "text", "text": "beside", "duration": 1.5}]});
        for (key, value) in motion.as_object().expect("fields") {
            stack[key] = value.clone();
        }
        let project = project(&compile(&json!({"body": stack})));
        let leaves = motion.get("exit").is_some();
        let (stay, go) = if leaves {
            (vec!["three"], vec!["one", "two", "four", "beside"])
        } else {
            (vec!["three", "four"], vec!["one", "two", "beside"])
        };
        assert_eq!(cues_left(&project), stay, "{motion}");
        let texts = texts(&project);
        let words = texts.iter().map(|(_, text)| text).collect::<Vec<_>>();
        assert_eq!(words, go, "{motion}");
        let (first, beside) = (texts[0].0, texts[texts.len() - 1].0);
        assert_eq!(first.visual, beside.visual, "{motion}");
        assert_eq!(first.timeline_range, beside.timeline_range);
        assert_eq!(texts[1].0.timeline_range.start().ticks(), 3 * SECOND / 2);
        assert_eq!(texts[1].0.timeline_range.end().ticks(), 3 * SECOND);
    }
}

#[test]
fn captions_without_motion_stay_on_one_caption_track() {
    let compiled = compile(&json!({"body": {"type": "stack", "duration": 4,
        "children": [cues(&[(0.0, 1.5, "one"), (1.5, 3.0, "two")])]}}));
    let project = project(&compiled);
    assert_eq!(of_kind(&project, TrackKind::Caption).len(), 1);
    assert_eq!(cues_left(&project), ["one", "two"]);
    assert_eq!(texts(&project), []);
}

#[test]
fn a_cue_at_a_join_goes_into_it_and_the_others_stay_cues() {
    let scene = |name: &str| {
        let words = ["a", "b", "c"].map(|cue| format!("{name}{cue}"));
        json!({"type": "stack", "duration": 6, "children": [
            {"type": "media", "path": "slides/01.jpg"},
            cues(&[(0.0, 2.0, &words[0]), (2.0, 4.0, &words[1]), (4.0, 6.0, &words[2])])]})
    };
    let joined = project(&compile(&json!({"body": {"type": "sequence",
        "transition": {"type": "wipe-left", "duration": 1},
        "children": [scene("1"), scene("2"), scene("3")]}})));
    assert_eq!(cues_left(&joined), ["1a", "1b", "2b", "3b", "3c"]);
    let found = texts(&joined);
    let words = found.iter().map(|(_, text)| text).collect::<Vec<_>>();
    assert_eq!(words, ["1c", "2a", "2c", "3a"]);
    assert_eq!(joined.timeline.tracks[0].transitions.len(), 2);
    let over = |clip: &Clip| {
        let range = clip.timeline_range;
        (range.start().ticks(), range.end().ticks())
    };
    assert_eq!(over(found[0].0), (4 * SECOND, 5 * SECOND));
    assert_eq!(over(found[1].0), (6 * SECOND, 7 * SECOND));
}

#[test]
fn a_cue_shown_with_a_moving_one_goes_with_it_where_it_can_be_measured() {
    let spec = json!({"body": {"type": "stack", "duration": 6,
        "enter": {"type": "fade", "duration": 1},
        "children": [cues(&[(0.0, 2.0, "under"), (1.5, 3.0, "over"), (4.0, 5.0, "later")])]}});
    let unmeasured = project(&compile(&spec));
    assert_eq!(cues_left(&unmeasured), ["under", "over", "later"]);
    let measured = project(&compile_with_font(&spec).expect("compiles"));
    assert_eq!(cues_left(&measured), ["later"]);
    let found = texts(&measured);
    let words = found.iter().map(|(_, text)| text).collect::<Vec<_>>();
    assert_eq!(words, ["under", "over"]);
    let top = |clip: &Clip| match &clip.visual.position {
        alpha2_model::AnimatedPoint::Constant { value } => value.y,
        moving => panic!("{moving:?}"),
    };
    assert!(top(found[1].0) < top(found[0].0) - 0.02);
}

#[test]
fn a_wipe_over_captions_shown_together_asks_for_the_fonts() {
    let scene = json!({"type": "stack", "duration": 4,
        "children": [cues(&[(0.0, 4.0, "under"), (0.5, 4.0, "over")])]});
    let spec = |kind: &str| {
        json!({"body": {"type": "sequence", "children": [scene, scene],
            "transition": {"type": kind, "duration": 1}}})
    };
    let refused = compile_error(&spec("wipe-left"));
    assert!(refused.contains("pass the fonts"), "{refused}");
    compile(&spec("crossfade"));
    let drawn = project(&compile_with_font(&spec("wipe-left")).expect("compiles"));
    assert_eq!(drawn.timeline.tracks[0].transitions.len(), 1);
}
