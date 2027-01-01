use alpha2_model::{Captions, Clip, Generator, Project, TextStroke, Track, TrackKind};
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

fn look(captions: &Value) -> Captions {
    let compiled = compile(
        &json!({"theme": captions["theme"], "body": {"type": "stack",
        "duration": 2, "children": [captions["node"]]}}),
    );
    let project = project(&compiled);
    let track = of_kind(&project, TrackKind::Caption)[0];
    track.captions.clone().expect("captions")
}

#[test]
fn the_band_around_caption_text_contrasts_with_it() {
    let shown = |theme: &str, style: &str, extra: Value| {
        let mut node = cues(&[(0.0, 2.0, "text")]);
        node["style"] = json!(style);
        for (key, value) in extra.as_object().expect("fields") {
            node[key] = value.clone();
        }
        look(&json!({"theme": theme, "node": node}))
    };
    let band = |value: f32, alpha: f32, width: f32| {
        vec![TextStroke::new(
            alpha2_model::Rgba::new(value, value, value, alpha),
            width,
        )]
    };
    for (theme, style, color, strokes) in [
        ("clean-light", "outline", None, band(1.0, 0.85, 0.12)),
        ("clean-light", "bold-center", None, band(1.0, 0.85, 0.16)),
        ("clean-light", "bold", None, band(0.0, 1.0, 0.12)),
        ("clean-dark", "outline", None, band(0.0, 0.85, 0.12)),
        ("clean-dark", "bold-center", None, band(0.0, 0.85, 0.16)),
        ("clean-dark", "bold", Some("#102040"), band(1.0, 1.0, 0.12)),
        (
            "clean-light",
            "outline",
            Some("#ffe000"),
            band(0.0, 0.85, 0.12),
        ),
    ] {
        let extra = color.map_or(json!({}), |color| json!({"color": color}));
        let found = shown(theme, style, extra);
        assert_eq!(found.style.strokes, strokes, "{theme} {style} {color:?}");
    }
    let spoken = shown(
        "clean-dark",
        "outline",
        json!({"speakers": {"A": {"color": "#101010"}, "B": {"color": "#ffe000"}}}),
    );
    assert_eq!(spoken.styles["A"].strokes, Some(band(1.0, 0.85, 0.12)));
    assert_eq!(spoken.styles["B"].strokes, None);
}

fn bar_of(project: &Project) -> Option<(f32, f32)> {
    let clips = of_kind(project, TrackKind::Video);
    let clips = clips.into_iter().flat_map(|track| &track.clips);
    let mut bars = clips.filter_map(|clip| {
        let alpha2_model::AnimatedPoint::Constant { value: at } = &clip.visual.position else {
            panic!("a moving bar");
        };
        let alpha2_model::Animated::Constant { value: scale } = &clip.visual.scale else {
            panic!("a growing bar");
        };
        (scale.y < 1.0).then_some((at.y - scale.y / 2.0, at.y + scale.y / 2.0))
    });
    bars.next()
}

#[test]
fn the_bar_behind_captions_holds_every_line() {
    let bar = |canvas: &str, given: &[(f64, f64, &str)]| {
        let mut node = cues(given);
        node["style"] = json!("bar-bottom");
        let spec = json!({"canvas": canvas, "body": {"type": "stack", "duration": 4,
            "children": [node]}});
        let measured = project(&compile_with_font(&spec).expect("compiles"));
        let unmeasured = project(&compile(&spec));
        (
            bar_of(&measured).expect("a bar"),
            bar_of(&unmeasured).expect("a bar"),
        )
    };
    let high = |(top, bottom): (f32, f32)| bottom - top;
    let (one, least) = bar("1080p", &[(0.0, 2.0, "AB")]);
    assert_eq!(one, least, "one line keeps its bar");
    let (four, least) = bar("vertical", &[(0.0, 2.0, "A\nB\nA\nB")]);
    assert!(high(four) > high(least) * 1.2, "{four:?} {least:?}");
    let middle = |(top, bottom): (f32, f32)| f32::midpoint(top, bottom);
    assert!((middle(four) - middle(least)).abs() < 1e-5);
    let (stacked, least) = bar("vertical", &[(0.0, 2.0, "A\nB"), (1.0, 3.0, "B\nA")]);
    assert!(stacked.0 < least.0 - 0.03, "{stacked:?} {least:?}");
    assert!((stacked.1 - least.1).abs() < 0.02, "{stacked:?} {least:?}");
}

#[test]
fn a_speaker_elsewhere_has_a_bar_there() {
    let compiled = |speakers: &[&str]| {
        let cues = speakers.iter().zip(0..).map(
            |(speaker, at)| json!({"start": at, "end": at + 1, "text": "AB", "speaker": speaker}),
        );
        project(&compile(
            &json!({"body": {"type": "stack", "duration": 3, "children": [
            {"type": "captions", "style": "bar-bottom", "cues": cues.collect::<Vec<_>>(),
             "speakers": {"A": {"position": {"x": 0.5, "y": 0.3}}, "B": {"color": "#ffe000"}}}]}}),
        ))
    };
    let alone = compiled(&["A", "A"]);
    assert_eq!(bar_of(&alone), None);
    let captions = of_kind(&alone, TrackKind::Caption)[0].captions.as_ref();
    let styles = &captions.expect("captions").styles;
    let own = styles["A"].background.clone().flatten().expect("a bar");
    assert!(own.bleed.left && own.bleed.right && own.min_size.y > 2.0);
    assert_eq!(styles["B"].background, None);
    assert!(bar_of(&compiled(&["A", "B"])).is_some());
}
