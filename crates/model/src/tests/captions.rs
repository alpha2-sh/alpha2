use super::*;

#[test]
fn a_caption_track_holds_as_many_cues_as_a_subtitle_file() {
    use crate::{CaptionCue, Captions, TextStyle};

    let cue = |start: i64, end: i64| CaptionCue {
        timeline_range: TimeRange::new(MediaTime(start), MediaTime(end)).expect("range"),
        text: "Hello".into(),
        speaker: None,
        style: None,
    };
    let with_cues = |cues| {
        let mut project = project();
        let mut track = Track::new(
            id(TrackId::new, "track-captions"),
            "Captions",
            TrackKind::Caption,
        );
        track.captions = Some(Captions {
            from_words: None,
            speaker_label: None,
            style: TextStyle::default(),
            styles: std::collections::BTreeMap::new(),
            cues,
        });
        project.timeline.tracks.push(track);
        project
    };
    let sequential = |count: usize| {
        (0..i64::try_from(count).expect("count"))
            .map(|index| cue(index * 10, index * 10 + 10))
            .collect::<Vec<_>>()
    };
    with_cues(sequential(crate::MAX_CAPTION_FILE_CUES))
        .validate()
        .expect("a full caption track");
    let error = with_cues(sequential(crate::MAX_CAPTION_FILE_CUES + 1))
        .validate()
        .expect_err("one cue too many");
    assert_eq!(
        error.to_string(),
        "track track-captions has 65537 caption cues; the maximum is 65536"
    );
}

#[test]
fn caption_tracks_hold_ordered_cues_and_nothing_else() {
    use crate::{CaptionCue, Captions, TextStyle};

    let cue = |start: i64, end: i64| CaptionCue {
        timeline_range: TimeRange::new(MediaTime(start), MediaTime(end)).expect("range"),
        text: "Hello".into(),
        speaker: None,
        style: None,
    };
    let with_captions = |captions: Option<Captions>, kind: TrackKind| {
        let mut project = project();
        let mut track = Track::new(id(TrackId::new, "track-captions"), "Captions", kind);
        track.captions = captions;
        project.timeline.tracks.push(track);
        project
    };
    let invalid = |project: &crate::Project| {
        matches!(
            project.validate(),
            Err(crate::ModelError::InvalidCaptions { .. })
        )
    };
    let captions = |cues| {
        Some(Captions {
            from_words: None,
            speaker_label: None,
            style: TextStyle::default(),
            styles: std::collections::BTreeMap::new(),
            cues,
        })
    };
    with_captions(
        captions(vec![cue(0, 100), cue(100, 200)]),
        TrackKind::Caption,
    )
    .validate()
    .expect("cues that meet");
    with_captions(
        captions(vec![cue(0, 150), cue(100, 200)]),
        TrackKind::Caption,
    )
    .validate()
    .expect("cues that overlap");
    let crowded = with_captions(
        captions(vec![cue(0, 150); crate::MAX_CUES_AT_ONCE + 1]),
        TrackKind::Caption,
    );
    assert_eq!(
        crowded.validate().expect_err("a cue too many").to_string(),
        "track track-captions shows more than 256 caption cues at tick 0"
    );
    assert!(invalid(&with_captions(
        captions(vec![cue(100, 200), cue(0, 50)]),
        TrackKind::Caption
    )));
    let mut empty = cue(0, 10);
    empty.text = crate::TextContent::default();
    assert!(invalid(&with_captions(
        captions(vec![empty]),
        TrackKind::Caption
    )));
    assert!(invalid(&with_captions(None, TrackKind::Caption)));
    assert!(invalid(&with_captions(
        captions(Vec::new()),
        TrackKind::Video
    )));
    let mut style = TextStyle {
        font_size: 0.6,
        ..TextStyle::default()
    };
    let mut project = with_captions(captions(Vec::new()), TrackKind::Caption);
    project.timeline.tracks[1]
        .captions
        .as_mut()
        .expect("captions")
        .style = style.clone();
    assert!(invalid(&project));
    style.font_size = 0.05;
    for family in [String::new(), "a".repeat(crate::MAX_FONT_FAMILY_BYTES + 1)] {
        style.font_family = Some(family);
        project.timeline.tracks[1]
            .captions
            .as_mut()
            .expect("captions")
            .style = style.clone();
        assert!(invalid(&project));
    }
    style.font_family = Some("Noto Sans KR".into());
    project.timeline.tracks[1]
        .captions
        .as_mut()
        .expect("captions")
        .style = style;
    assert!(!invalid(&project));
}

#[test]
fn a_caption_look_is_held_to_its_limits() {
    use crate::{CaptionCue, Captions, TextStyle};

    fn stroke(width: f32) -> crate::TextStroke {
        crate::TextStroke::new(crate::Rgba::new(0.0, 0.0, 0.0, 1.0), width)
    }
    fn shadow(offset: crate::Vec2, blur: f32) -> crate::TextShadow {
        crate::TextShadow::new(crate::Rgba::new(0.0, 0.0, 0.0, 1.0), offset, blur)
    }

    let mut project = project();
    let mut track = Track::new(
        id(TrackId::new, "track-captions"),
        "Captions",
        TrackKind::Caption,
    );
    track.captions = Some(Captions {
        from_words: None,
        speaker_label: None,
        style: TextStyle::default(),
        styles: std::collections::BTreeMap::new(),
        cues: vec![CaptionCue {
            timeline_range: TimeRange::new(MediaTime(0), MediaTime(100)).expect("range"),
            text: "Hello".into(),
            speaker: None,
            style: None,
        }],
    });
    project.timeline.tracks.push(track);
    let caption_track = project.timeline.tracks.len() - 1;
    let invalid = |project: &crate::Project| {
        matches!(
            project.validate(),
            Err(crate::ModelError::InvalidCaptions { .. })
        )
    };
    let style = TextStyle::default();
    let looks: [fn(&mut TextStyle); 9] = [
        |style| style.strokes = vec![stroke(0.0)],
        |style| style.strokes = vec![stroke(0.05); crate::MAX_TEXT_STROKES + 1],
        |style| style.strokes = vec![stroke(0.3), stroke(0.25)],
        |style| style.shadows = vec![shadow(crate::Vec2::default(), 0.1); 5],
        |style| style.shadows = vec![shadow(crate::Vec2::new(0.0, 1.5), 0.1)],
        |style| style.shadows = vec![shadow(crate::Vec2::default(), -0.1)],
        |style| style.embolden = -0.01,
        |style| style.embolden = 0.11,
        |style| style.embolden = f32::NAN,
    ];
    for look in looks {
        let mut invalid_style = style.clone();
        look(&mut invalid_style);
        project.timeline.tracks[caption_track]
            .captions
            .as_mut()
            .expect("captions")
            .style = invalid_style;
        assert!(invalid(&project));
    }
    let mut look = style.clone();
    look.strokes = vec![stroke(0.0625); crate::MAX_TEXT_STROKES];
    look.shadows = vec![shadow(crate::Vec2::new(-1.0, 1.0), 1.0); crate::MAX_TEXT_SHADOWS];
    look.embolden = 0.1;
    project.timeline.tracks[caption_track]
        .captions
        .as_mut()
        .expect("captions")
        .style = look;
    assert!(!invalid(&project));
}

/// A project with one caption track of `cues` (`(start, end, speaker, style)`) and `styles`,
/// and its validation result.
fn styled_captions(
    styles: &[(&str, crate::TextStylePatch)],
    cues: &[(i64, i64, Option<&str>, Option<&str>)],
) -> (Project, crate::Captions) {
    let captions = crate::Captions {
        from_words: None,
        speaker_label: None,
        style: crate::TextStyle::default(),
        styles: styles
            .iter()
            .map(|(name, patch)| ((*name).to_owned(), patch.clone()))
            .collect(),
        cues: cues
            .iter()
            .map(|&(start, end, speaker, style)| crate::CaptionCue {
                timeline_range: TimeRange::new(MediaTime(start), MediaTime(end)).expect("range"),
                text: "Hello".into(),
                speaker: speaker.map(Into::into),
                style: style.map(Into::into),
            })
            .collect(),
    };
    let mut project = project();
    let mut track = Track::new(id(TrackId::new, "subs"), "Subtitles", TrackKind::Caption);
    track.captions = Some(captions.clone());
    project.timeline.tracks.push(track);
    (project, captions)
}

fn red() -> crate::TextStylePatch {
    crate::TextStylePatch {
        fill: Some(
            crate::Paint::Solid {
                color: crate::Rgba::new(1.0, 0.0, 0.0, 1.0),
            }
            .into(),
        ),
        ..crate::TextStylePatch::default()
    }
}

#[test]
fn cue_style_resolves_by_name_then_speaker_then_base() {
    let ada = crate::TextStylePatch {
        position: Some(crate::Vec2::new(0.2, 0.9)),
        ..crate::TextStylePatch::default()
    };
    let (project, captions) = styled_captions(
        &[("red", red()), ("Ada", ada)],
        &[
            (0, 100, Some("Ada"), Some("red")),
            (100, 200, Some("Ada"), None),
            (200, 300, Some("Grace"), None),
            (300, 400, None, None),
        ],
    );
    project.validate().expect("valid");
    let style = |index: usize| captions.cue_style(&captions.cues[index]).into_owned();
    assert_eq!(style(0).fill, red().fill.expect("a fill"));
    assert_eq!(style(0).position, crate::TextStyle::default().position);
    assert_eq!(style(1).position, crate::Vec2::new(0.2, 0.9));
    assert_eq!(style(2), captions.style);
    assert_eq!(style(3), captions.style);
}

#[test]
fn a_patch_replaces_whole_lists() {
    let stroke = |width| crate::TextStroke::new(crate::Rgba::new(0.0, 0.0, 0.0, 1.0), width);
    let base = crate::TextStyle {
        strokes: vec![stroke(0.05), stroke(0.1)],
        ..crate::TextStyle::default()
    };
    let patched = crate::TextStylePatch {
        strokes: Some(vec![stroke(0.2)]),
        background: Some(None),
        ..crate::TextStylePatch::default()
    }
    .apply(&crate::TextStyle {
        background: Some(crate::TextBackground::padded(
            crate::Rgba::new(0.0, 0.0, 0.0, 0.5),
            0.2,
        )),
        ..base.clone()
    });
    assert_eq!(patched.strokes, vec![stroke(0.2)]);
    // `null` clears what the base has; a field left out keeps it.
    assert_eq!(patched.background, None);
    assert_eq!(patched.font_size, base.font_size);
    let read = |json: &str| serde_json::from_str::<crate::TextStylePatch>(json).expect("patch");
    assert_eq!(read("{}").font_family, None);
    assert_eq!(read(r#"{"font_family":null}"#).font_family, Some(None));
    assert_eq!(
        read(r#"{"font_family":"Inter"}"#).font_family,
        Some(Some("Inter".into()))
    );
    let written = serde_json::to_value(read(r#"{"font_family":null}"#)).expect("writes");
    assert_eq!(written, serde_json::json!({ "font_family": null }));
}

#[test]
fn an_embolden_is_written_only_when_set_and_a_patch_replaces_it() {
    let written = |style: &crate::TextStyle| {
        serde_json::to_value(style)
            .expect("writes")
            .get("embolden")
            .cloned()
    };
    let base = crate::TextStyle::default();
    assert_eq!(written(&base), None);
    let style: crate::TextStyle =
        serde_json::from_value(serde_json::json!({ "embolden": 0.0625 })).expect("reads");
    assert_eq!(written(&style), Some(serde_json::json!(0.0625)));
    let kept = crate::TextStylePatch::default().apply(&style);
    assert_eq!(kept.embolden.to_bits(), 0.0625_f32.to_bits());
    let cleared = crate::TextStylePatch {
        embolden: Some(0.0),
        ..crate::TextStylePatch::default()
    }
    .apply(&style);
    assert_eq!(written(&cleared), None);
}

#[test]
fn an_unknown_cue_style_is_refused() {
    let (project, _) = styled_captions(&[("red", red())], &[(0, 100, None, Some("blue"))]);
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::UnknownCaptionStyle { cue: 0, ref name, .. }) if name == "blue"
    ));
}

#[test]
fn a_merged_style_over_the_caption_limit_is_refused() {
    let huge = crate::TextStylePatch {
        font_size: Some(0.5),
        ..crate::TextStylePatch::default()
    };
    // An unused patch is not checked as a style; a cue taking it is refused by name.
    let (project, _) = styled_captions(&[("huge", huge.clone())], &[(0, 100, None, None)]);
    project.validate().expect("an unused patch");
    let (project, _) = styled_captions(&[("huge", huge)], &[(0, 100, Some("huge"), None)]);
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidCaptionCueStyle { cue: 0, .. })
    ));
}

#[test]
fn run_times_lie_in_their_cue() {
    let (mut project, mut captions) = styled_captions(&[], &[(1_000, 2_000, None, None)]);
    let run = |start: i64, end: i64| crate::TextRun {
        text: "Hi".into(),
        class: Vec::new(),
        time: Some(crate::RunTime {
            start: MediaTime(start),
            end: MediaTime(end),
        }),
        style: None,
        generated: false,
    };
    for (runs, valid) in [
        (vec![run(0, 500), run(500, 1_000)], true),
        (vec![run(0, 1_001)], false),
    ] {
        captions.cues[0].text = crate::TextContent::Runs(runs);
        let track = project
            .timeline
            .tracks
            .last_mut()
            .expect("the caption track");
        track.captions = Some(captions.clone());
        assert_eq!(project.validate().is_ok(), valid);
    }
}

#[cfg(feature = "schema")]
#[test]
fn style_patch_has_every_text_style_field() {
    // Guards that every text style field also exists on the patch.
    let properties = |schema: schemars::Schema| {
        let mut names = schema
            .get("properties")
            .and_then(|properties| properties.as_object())
            .expect("properties")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    assert_eq!(
        properties(schemars::schema_for!(crate::TextStylePatch)),
        properties(schemars::schema_for!(crate::TextStyle))
    );
}

fn spoken(start: i64, speaker: Option<&str>, text: crate::TextContent) -> crate::CaptionCue {
    crate::CaptionCue {
        speaker: speaker.map(Into::into),
        ..crate::CaptionCue::new(
            TimeRange::new(MediaTime(start), MediaTime(start + 1_000)).expect("range"),
            text,
        )
    }
}

fn labels(label: &crate::SpeakerLabel, cues: &mut [crate::CaptionCue]) -> Vec<Option<String>> {
    label.apply(cues);
    cues.iter()
        .map(|cue| {
            cue.text
                .runs()
                .first()
                .filter(|run| run.generated)
                .map(|run| run.text.clone())
        })
        .collect()
}

#[test]
fn a_speaker_label_names_each_cue_with_a_speaker_before_its_text() {
    let label: crate::SpeakerLabel = serde_json::from_str("{}").expect("defaults");
    let timed = crate::TextRun {
        text: "again".into(),
        time: Some(crate::RunTime {
            start: MediaTime(0),
            end: MediaTime(500),
        }),
        ..crate::TextRun::default()
    };
    let mut cues = [
        spoken(0, Some("Ada"), "Hello".into()),
        spoken(1_000, None, "Narration".into()),
        spoken(
            2_000,
            Some("Ada"),
            crate::TextContent::Runs(vec![timed.clone()]),
        ),
    ];
    assert_eq!(
        labels(&label, &mut cues),
        [Some("Ada: ".into()), None, Some("Ada: ".into())]
    );
    assert_eq!(cues[0].text.text(), "Ada: Hello");
    assert!(!cues[0].text.runs()[1].generated);
    assert_eq!(cues[1].text, crate::TextContent::from("Narration"));
    let runs = cues[2].text.runs();
    assert_eq!(runs[1], timed, "the cue's own runs follow unchanged");
    assert_eq!((runs[0].time, runs[0].class.len()), (None, 0));
    assert_eq!(runs[0].style, None, "a plain label adds no style");
}

#[test]
fn a_speaker_label_on_change_skips_a_repeated_speaker_and_can_take_its_own_line() {
    let label: crate::SpeakerLabel = serde_json::from_value(serde_json::json!({
        "placement": "line",
        "text": "[{speaker}] {speaker}",
        "style": { "font_weight": 700 },
        "when": "change",
    }))
    .expect("label");
    let mut cues = [
        spoken(0, Some("Ada"), "one".into()),
        spoken(1_000, Some("Ada"), "two".into()),
        spoken(2_000, Some("Grace"), "three".into()),
        spoken(3_000, None, "four".into()),
        spoken(4_000, Some("Grace"), "five".into()),
    ];
    assert_eq!(
        labels(&label, &mut cues),
        [
            Some("[Ada] Ada\n".into()),
            None,
            Some("[Grace] Grace\n".into()),
            None,
            Some("[Grace] Grace\n".into()),
        ]
    );
    assert_eq!(
        cues[0].text.runs()[0]
            .style
            .as_ref()
            .and_then(|style| style.font_weight),
        Some(700)
    );
}

#[test]
fn a_speaker_label_is_checked_and_its_generated_runs_are_never_written() {
    let valid = |label: serde_json::Value| {
        serde_json::from_value::<crate::SpeakerLabel>(label)
            .expect("label")
            .is_valid()
    };
    assert!(valid(
        serde_json::json!({ "text": "x".repeat(crate::MAX_SPEAKER_LABEL_BYTES) })
    ));
    for label in [
        serde_json::json!({ "text": "" }),
        serde_json::json!({ "text": "x".repeat(crate::MAX_SPEAKER_LABEL_BYTES + 1) }),
        serde_json::json!({ "text": "{speaker}\n" }),
        serde_json::json!({ "style": { "font_scale": { "mode": "constant", "value": 20 } } }),
    ] {
        assert!(!valid(label.clone()), "{label}");
    }
    let defaults: crate::SpeakerLabel = serde_json::from_str("{}").expect("defaults");
    assert_eq!(serde_json::to_string(&defaults).expect("json"), "{}");
    let mut cues = [spoken(0, Some("Ada"), "Hello".into())];
    defaults.apply(&mut cues);
    let written = serde_json::to_value(&cues[0].text).expect("json");
    assert_eq!(
        written,
        serde_json::json!([{ "text": "Ada: " }, { "text": "Hello" }])
    );
}

/// Words 10,000 ticks apart, each 8,000 long, with the cue texts and run texts they group to.
fn grouped(words: &[&str], max_chars: u32) -> Vec<(String, Vec<String>)> {
    let words = words
        .iter()
        .zip(0..)
        .map(|(text, index): (&&str, i64)| crate::DataWord {
            start: MediaTime(index * 10_000),
            end: MediaTime(index * 10_000 + 8_000),
            text: (*text).to_owned(),
            speaker: None,
        })
        .collect::<Vec<_>>();
    crate::group_words(&words, max_chars)
        .into_iter()
        .map(|cue| {
            let crate::TextContent::Runs(runs) = &cue.text else {
                panic!("cues from words have runs");
            };
            let runs = runs.iter().map(|run| run.text.clone()).collect::<Vec<_>>();
            (runs.concat(), runs)
        })
        .collect()
}

#[test]
fn japanese_words_are_joined_without_spaces() {
    let cues = grouped(&["今日", "は", "いい", "天気", "です", "ね"], 42);
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].0, "今日はいい天気ですね");
    assert_eq!(cues[0].1[0], "今日", "a run carries no separator");
}

#[test]
fn mixed_latin_and_japanese_words_are_spaced_only_between_latin_words() {
    let cues = grouped(&["Alpha2", "Studio", "で", "編集", "して", "OK"], 42);
    assert_eq!(cues[0].0, "Alpha2 Studio で編集して OK");
}

#[test]
fn thai_words_are_joined_without_spaces() {
    let cues = grouped(&["สวัสดี", "ครับ", "ทุก", "คน"], 42);
    assert_eq!(cues[0].0, "สวัสดีครับทุกคน");
}

#[test]
fn a_cue_of_unspaced_words_counts_no_separators() {
    // Ten two-character words fill 20 characters exactly; with spaces they would take 29.
    let words = ["日本"; 10];
    assert_eq!(grouped(&words, 20).len(), 1);
    assert_eq!(
        grouped(&["a1", "b2", "c3"], 7).len(),
        2,
        "Latin words still count a space"
    );
}

#[test]
fn fullwidth_terminators_end_a_sentence() {
    for end in ["！", "？", "．", "。"] {
        let first = format!("はい{end}");
        let cues = grouped(&[first.as_str(), "次", "です"], 42);
        assert_eq!(cues.len(), 2, "{end}");
        assert_eq!(cues[1].0, "次です");
    }
}

#[test]
fn latin_words_group_with_a_space_between_each_two() {
    let cues = grouped(&["Hello", "there.", "General", "Kenobi"], 42);
    assert_eq!(
        cues.iter().map(|cue| cue.0.as_str()).collect::<Vec<_>>(),
        ["Hello there.", "General Kenobi"]
    );
    assert_eq!(cues[1].1, ["General ", "Kenobi"]);
}

fn word(start: i64, end: i64, text: &str, speaker: Option<&str>) -> crate::DataWord {
    crate::DataWord {
        start: MediaTime(start),
        end: MediaTime(end),
        text: text.to_owned(),
        speaker: speaker.map(str::to_owned),
    }
}

/// `cues` as the explicit cues of a caption track, validated.
fn as_explicit_cues(cues: Vec<crate::CaptionCue>) -> Result<(), crate::ModelError> {
    let mut project = project();
    let mut track = Track::new(id(TrackId::new, "baked"), "Baked", TrackKind::Caption);
    track.captions = Some(crate::Captions {
        from_words: None,
        speaker_label: None,
        style: crate::TextStyle::default(),
        styles: std::collections::BTreeMap::new(),
        cues,
    });
    project.timeline.tracks.push(track);
    project.validate()
}

#[test]
fn derived_cues_end_before_the_text_limits() {
    // Speech without sentences and no character limit: the byte limit ends each cue.
    let long = (0..2_000_i64)
        .map(|at| word(at * 30_000, (at + 1) * 30_000, "abcdef", None))
        .collect::<Vec<_>>();
    // One-letter words: the run limit ends each cue first.
    let short = (0..2_000_i64)
        .map(|at| word(at * 30_000, (at + 1) * 30_000, "a", None))
        .collect::<Vec<_>>();
    for words in [long, short] {
        let cues = crate::group_words(&words, u32::MAX);
        assert!(cues.len() > 1);
        assert!(
            cues.iter()
                .all(|cue| cue.text.len() <= crate::MAX_TEXT_CONTENT_BYTES
                    && cue.text.runs().len() <= crate::MAX_TEXT_RUNS)
        );
        let words_kept = cues.iter().map(|cue| cue.text.runs().len()).sum::<usize>();
        assert_eq!(words_kept, words.len());
        as_explicit_cues(cues).expect("derived cues are valid explicit cues");
    }
}

#[test]
fn a_word_of_white_space_makes_no_run() {
    let words = [
        word(0, 30_000, "Hello.", None),
        word(30_000, 60_000, " ", None),
        word(60_000, 90_000, "Again", None),
    ];
    let cues = crate::group_words(&words, 42);
    assert_eq!(cues.len(), 2);
    assert!(cues.iter().all(|cue| {
        cue.text
            .runs()
            .iter()
            .all(|run| !run.text.trim().is_empty())
    }));
    as_explicit_cues(cues).expect("valid");
}

fn lines(words: &[crate::DataWord], max_chars: u32) -> Vec<(i64, i64, String)> {
    crate::group_words(words, max_chars)
        .iter()
        .map(|cue| {
            (
                cue.timeline_range.start().ticks(),
                cue.timeline_range.end().ticks(),
                cue.text.text().into_owned(),
            )
        })
        .collect()
}

#[test]
fn every_word_said_at_the_same_time_as_another_is_shown_for_half_its_time() {
    let (long, other) = ("a".repeat(25), "b".repeat(25));
    let cases = [
        vec![
            word(0, 40_000, "Hello", Some("A")),
            word(0, 40_000, "Goodbye", Some("B")),
        ],
        vec![
            word(0, 20_000, "Yes.", None),
            word(0, 40_000, "Right", None),
        ],
        vec![
            word(0, 8_000, "I", Some("A")),
            word(8_000, 12_000, "No", Some("B")),
            word(8_000, 20_000, "think", Some("A")),
            word(20_000, 30_000, "so", Some("A")),
        ],
        vec![word(0, 10_000, &long, None), word(0, 30_000, &other, None)],
    ];
    for words in cases {
        let cues = crate::group_words(&words, 40);
        for said in &words {
            let shown = cues
                .iter()
                .flat_map(|cue| cue.text.runs().iter().map(move |run| (cue, run)))
                .filter(|(_, run)| run.text.trim() == said.text)
                .filter_map(|(cue, run)| Some((cue.timeline_range.start().ticks(), run.time?)))
                .map(|(start, time)| (start + time.start.ticks(), start + time.end.ticks()))
                .collect::<Vec<_>>();
            let [(from, to)] = shown[..] else {
                panic!("{} is shown {} times", said.text, shown.len());
            };
            assert_eq!(from, said.start.ticks());
            assert!(2 * (to - from) >= said.end.ticks() - from, "{}", said.text);
        }
        as_explicit_cues(cues).expect("valid");
    }
}

#[test]
fn words_that_overlap_by_less_than_half_give_cues_one_after_another() {
    let words = [
        word(0, 30_000, "Hello.", None),
        word(27_600, 60_000, "There", None),
    ];
    assert_eq!(
        lines(&words, 42),
        [
            (0, 27_600, "Hello.".to_owned()),
            (27_600, 60_000, "There".to_owned())
        ]
    );
}

#[test]
fn a_cue_ends_at_the_first_start_after_the_middle_of_each_of_its_words() {
    let words = [
        word(0, 60_000, "first", Some("A")),
        word(20_000, 90_000, "second", Some("B")),
        word(40_000, 120_000, "third", Some("C")),
    ];
    assert_eq!(
        lines(&words, 42),
        [
            (0, 40_000, "first".to_owned()),
            (20_000, 90_000, "second".to_owned()),
            (40_000, 120_000, "third".to_owned())
        ]
    );
}

#[test]
fn words_group_in_time_linear_in_their_count() {
    let contiguous = |count: usize| {
        (0..i64::try_from(count).expect("count"))
            .map(|at| word(at * 10, at * 10 + 10, "a", None))
            .collect::<Vec<_>>()
    };
    alpha2_scaling_support::assert_linear_shared(
        "word grouping",
        200_000 / alpha2_scaling_support::GROWTH,
        contiguous,
        |words| crate::group_words(words, u32::MAX),
    );
}

#[test]
fn a_speaker_label_takes_shadows_and_a_box_as_any_run() {
    let label = |style: serde_json::Value| {
        serde_json::from_value::<crate::SpeakerLabel>(serde_json::json!({ "style": style }))
            .expect("label")
    };
    let lit = label(serde_json::json!({
        "shadows": [{ "color": "#000000", "blur": 0.2 }],
        "background": { "color": "#0000ff", "padding": 0.1 }
    }));
    assert!(lit.is_valid());
    for refused in [
        serde_json::json!({ "background": { "color": "#0000ff", "extent": "block" } }),
        serde_json::json!({ "background": { "color": "#0000ff", "follow": "units" } }),
        serde_json::json!({ "background": { "color": "#0000ff", "bleed": { "top": true } } }),
    ] {
        assert!(!label(refused.clone()).is_valid(), "{refused}");
    }
    let shadowed = |blur: f32| crate::TextRun {
        text: format!("{blur} "),
        style: Some(
            serde_json::from_value(serde_json::json!({
                "shadows": [{ "color": "#ff0000", "blur": blur }]
            }))
            .expect("style"),
        ),
        ..crate::TextRun::default()
    };
    let with_lists = |count: usize| {
        let mut project = project();
        let mut track = Track::new(id(TrackId::new, "said"), "Said", TrackKind::Caption);
        track.captions = Some(crate::Captions {
            from_words: None,
            speaker_label: Some(lit.clone()),
            style: crate::TextStyle::default(),
            styles: std::collections::BTreeMap::new(),
            cues: vec![spoken(
                0,
                Some("Ada"),
                crate::TextContent::Runs(
                    (1..=count)
                        .map(|step| shadowed(0.1 * f32::from(u8::try_from(step).expect("small"))))
                        .collect(),
                ),
            )],
        });
        project.timeline.tracks.push(track);
        project.validate()
    };
    with_lists(crate::MAX_TEXT_RUN_SHADOW_LISTS - 1).expect("the label's list fits");
    assert!(
        with_lists(crate::MAX_TEXT_RUN_SHADOW_LISTS).is_err(),
        "the label's shadows count with the cue's runs"
    );
}

#[test]
fn lint_reads_the_cues_a_track_builds_from_words() {
    let mut project = serde_json::to_value(project()).expect("serializes");
    project["data"] = serde_json::json!([{
        "id": "words", "anchor": { "type": "timeline" }, "kind": "words",
        "words": [
            { "start": 0, "end": 60_000, "text": "hello", "speaker": "Ana" },
            { "start": 60_000, "end": 120_000, "text": "there.", "speaker": "Ana" },
            { "start": 120_000, "end": 180_000, "text": "hi", "speaker": "Ben" },
            { "start": 180_000, "end": 240_000, "text": "back.", "speaker": "Ben" }
        ]
    }]);
    let keyed = serde_json::json!({ "mode": "keyframes", "keyframes": [
        { "time": 0, "value": 0, "interpolation": { "type": "linear" } },
        { "time": 40_000, "value": 1, "interpolation": { "type": "hold" } }
    ] });
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(serde_json::json!({
            "id": "said", "name": "Said", "kind": "caption",
            "captions": {
                "from_words": { "data": "words", "max_chars": 42 },
                "style": {
                    "highlight": { "color": "#ffff00" },
                    "animators": [{
                        "selector": { "type": "range" },
                        "properties": { "reveal": { "progress": keyed } }
                    }]
                },
                "styles": {
                    "Ana": { "fill": "#ff0000" },
                    "Ben": { "fill": "#0000ff", "highlight": { "color": "#00ff00" } }
                }
            }
        }));
    let project = Project::from_json(&project.to_string()).expect("valid");
    let issues = project
        .lint()
        .into_iter()
        .filter(|issue| {
            matches!(
                issue,
                crate::LintIssue::UnusedCaptionStyle { .. }
                    | crate::LintIssue::HighlightWithoutTimedRuns { .. }
                    | crate::LintIssue::UnreachedKeyframe { .. }
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(issues, [], "every style, highlight and keyframe draws");
}
