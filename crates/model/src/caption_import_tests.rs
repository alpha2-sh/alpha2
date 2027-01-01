use super::*;
use crate::TextRunStyle;

fn run(text: &str, class: &[&str]) -> TextRun {
    TextRun {
        text: text.into(),
        class: class.iter().map(|&name| name.into()).collect(),
        time: None,
        style: None,
        generated: false,
    }
}

fn styled(text: &str, class: &[&str], style: TextRunStyle) -> TextRun {
    TextRun {
        style: Some(style),
        ..run(text, class)
    }
}

fn italic() -> TextRunStyle {
    TextRunStyle {
        font_style: Some(crate::FontStyle::Italic),
        ..TextRunStyle::default()
    }
}

fn bold() -> TextRunStyle {
    TextRunStyle {
        font_weight: Some(700),
        ..TextRunStyle::default()
    }
}

fn range(start_ms: i64, end_ms: i64) -> TimeRange {
    TimeRange::new(
        MediaTime::from_ticks(start_ms * 120),
        MediaTime::from_ticks(end_ms * 120),
    )
    .expect("range")
}

#[test]
fn srt_reads_multiline_cues_strips_markup_and_skips_bad_blocks() {
    let text = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\nHello <i>there</i>\r\n{\\an8}General Kenobi\r\n\r\n\
                    2\n00:00:03,000 --> 00:00:02,000\nEnds before it starts\n\n\
                    not a cue at all\n\n\
                    3\n01:02:03.004 --> 01:02:04.000\n<font color=\"red\">Late</font>\n\n\
                    4\n00:00:05,000 --> 00:00:06,000\n\n";
    let imported = parse_srt(text).expect("an SRT file");
    assert_eq!(
        imported.cues,
        [
            CaptionCue {
                timeline_range: range(1_000, 2_500),
                text: TextContent::Runs(vec![
                    run("Hello ", &[]),
                    styled("there", &["i"], italic()),
                    run("\nGeneral Kenobi", &[]),
                ]),
                speaker: None,
                style: None,
            },
            CaptionCue {
                timeline_range: range(3_723_004, 3_724_000),
                text: "Late".into(),
                speaker: None,
                style: None,
            },
        ]
    );
    assert_eq!(imported.skipped, 2);
}

#[test]
fn webvtt_reads_cues_with_settings_references_and_identifiers() {
    let text = "WEBVTT - a title\n\nNOTE a comment\nspanning lines\n\nSTYLE\n::cue { color: red }\n\n\
                    intro\n00:01.000 --> 00:02.000 align:start line:0\n<v Roger>Fish &amp; chips</v>\n\n\
                    00:00:03.500 --> 00:00:04.000\n<c.loud>A &lt;b&gt; tag</c> &#x41;&#66; &bogus;\n\n\
                    00:05.000 -> 00:06.000\nbroken arrow\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    assert_eq!(
        imported.cues,
        [
            CaptionCue {
                timeline_range: range(1_000, 2_000),
                text: TextContent::Runs(vec![run("Fish & chips", &["voice"])]),
                speaker: Some("Roger".into()),
                style: None,
            },
            CaptionCue {
                timeline_range: range(3_500, 4_000),
                text: TextContent::Runs(
                    vec![run("A <b> tag", &["loud"]), run(" AB &bogus;", &[]),]
                ),
                speaker: None,
                style: None,
            },
        ]
    );
    assert_eq!(imported.skipped, 1);
    assert_eq!(
        parse_webvtt("1\n00:01.000 --> 00:02.000\nno header\n"),
        Err(CaptionImportError::MissingWebVttHeader)
    );
    assert!(parse_webvtt("WEBVTTX\n").is_err());
}

/// A cue past `MAX_SERIALIZED_TICKS` is skipped and counted, and the remaining cues load.
#[test]
fn a_cue_later_than_a_project_holds_is_skipped() {
    // The last millisecond a document holds is 20849998:16:29.508.
    let last = alpha2_time::MAX_SERIALIZED_TICKS / TICKS_PER_MILLISECOND;
    assert_eq!(last, 75_059_993_789_508);
    let srt = "1\n00:00:01,000 --> 00:00:02,000\nfine\n\n\
                   2\n20849998:16:29,507 --> 20849998:16:29,508\nlast\n\n\
                   3\n20849998:16:29,508 --> 20849998:16:29,509\none past\n\n\
                   4\n99999999:00:00,000 --> 99999999:00:01,000\nfar\n";
    let webvtt = "WEBVTT\n\n00:01.000 --> 00:02.000\nfine\n\n\
                      20849998:16:29.507 --> 20849998:16:29.508\nlast\n\n\
                      20849998:16:29.508 --> 20849998:16:29.509\none past\n\n\
                      99999999:00:00.000 --> 99999999:00:01.000\nfar\n";
    for (format, imported) in [
        ("srt", parse_srt(srt).expect("an SRT file")),
        ("webvtt", parse_webvtt(webvtt).expect("a WebVTT file")),
    ] {
        assert_eq!(
            imported.cues,
            [
                CaptionCue {
                    timeline_range: range(1_000, 2_000),
                    text: "fine".into(),
                    speaker: None,
                    style: None,
                },
                CaptionCue {
                    timeline_range: range(last - 1, last),
                    text: "last".into(),
                    speaker: None,
                    style: None,
                },
            ],
            "{format}"
        );
        assert_eq!(imported.skipped, 2, "{format}");
        let mut project = crate::tests::project();
        for (index, row) in caption_rows(&imported.cues)
            .expect("rows")
            .into_iter()
            .enumerate()
        {
            let mut track = crate::Track::new(
                crate::TrackId::new(format!("captions-{index}")).expect("an id"),
                "Captions",
                crate::TrackKind::Caption,
            );
            track.captions = Some(crate::Captions {
                from_words: None,
                speaker_label: None,
                style: crate::TextStyle::default(),
                styles: std::collections::BTreeMap::new(),
                cues: row,
            });
            project.timeline.tracks.push(track);
        }
        let json = serde_json::to_string(&project).expect("JSON");
        assert!(
            crate::Project::from_json(&json).is_ok(),
            "{format}: {:?}",
            crate::Project::from_json(&json)
        );
    }
}

#[test]
fn a_webvtt_cue_right_under_the_header_is_read() {
    let texts = |text: &str| {
        let imported = parse_webvtt(text).expect("a WebVTT file");
        let texts: Vec<String> = imported
            .cues
            .into_iter()
            .map(|cue| cue.text.text().into_owned())
            .collect();
        (texts, imported.skipped)
    };
    assert_eq!(
        texts("WEBVTT\n00:00.000 --> 00:01.000\nFirst\n\n00:01.000 --> 00:02.000\nSecond\n"),
        (vec!["First".to_owned(), "Second".to_owned()], 0)
    );
    assert_eq!(
        texts("WEBVTT\r\nKind: captions\r\nLanguage: en\r\n00:00.000 --> 00:01.000\r\nFirst\r\n"),
        (vec!["First".to_owned()], 0)
    );
}

#[test]
fn every_line_terminator_ends_a_line() {
    let cues = |text: &str| {
        let imported = parse_webvtt(text).expect("a WebVTT file");
        let texts: Vec<String> = imported
            .cues
            .into_iter()
            .map(|cue| cue.text.text().into_owned())
            .collect();
        (texts, imported.skipped)
    };
    let lines = [
        "WEBVTT",
        "",
        "00:00.000 --> 00:01.000",
        "Hello",
        "World",
        "",
        "NOTE\ta comment",
        "",
        "STYLE\t",
        "::cue { color: red }",
        "",
        "00:01.000 --> 00:02.000",
        "Again",
    ];
    let expected = (vec!["Hello\nWorld".to_owned(), "Again".to_owned()], 0);
    // LF, CRLF, a lone CR, and the CRCRLF of a file converted twice.
    for terminator in ["\n", "\r\n", "\r", "\r\r\n"] {
        assert_eq!(cues(&lines.join(terminator)), expected, "{terminator:?}");
    }
    let srt = ["1", "00:00:01,000 --> 00:00:02,000", "Hello", "", "2"];
    let srt = [&srt[..], &["00:00:03,000 --> 00:00:04,000", "Again", ""]].concat();
    for terminator in ["\n", "\r\n", "\r", "\r\r\n"] {
        let imported = parse_srt(&srt.join(terminator)).expect("an SRT file");
        let texts: Vec<String> = imported
            .cues
            .into_iter()
            .map(|cue| cue.text.text().into_owned())
            .collect();
        assert_eq!(
            (texts, imported.skipped),
            (vec!["Hello".to_owned(), "Again".to_owned()], 0),
            "{terminator:?}"
        );
    }
}

#[test]
fn srt_keeps_a_less_than_sign_that_opens_no_tag() {
    let text = |line: &str| {
        let imported =
            parse_srt(&format!("1\n00:00:01,000 --> 00:00:02,000\n{line}\n")).expect("an SRT file");
        imported
            .cues
            .into_iter()
            .map(|cue| cue.text)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        text("I <3 you, x < y and more"),
        ["I <3 you, x < y and more"]
    );
    assert_eq!(text("<< Previously >>"), ["<< Previously >>"]);
    assert_eq!(text("<"), ["<"]);
    assert_eq!(text("a <i unclosed"), ["a <i unclosed"]);
    assert_eq!(text("x <a <b>bold</b>"), ["x <a bold"]);
    assert_eq!(text("<i>it</i> <font color=\"red\">red</font>"), ["it red"]);
}

#[test]
fn overlapping_cues_spread_over_rows() {
    let cue = |start, end| CaptionCue {
        timeline_range: range(start, end),
        text: "x".into(),
        speaker: None,
        style: None,
    };
    let rows = caption_rows(&[cue(0, 1_000), cue(500, 1_500), cue(1_000, 2_000)]);
    assert_eq!(
        rows,
        Ok(vec![
            vec![cue(0, 1_000), cue(1_000, 2_000)],
            vec![cue(500, 1_500)]
        ])
    );
}

#[test]
fn a_row_holds_no_more_cues_than_a_caption_track() {
    let cue = |index: i64| CaptionCue {
        timeline_range: range(index * 2_000, index * 2_000 + 1_500),
        text: format!("cue {index}").into(),
        speaker: None,
        style: None,
    };
    let count = 2 * MAX_CLIPS_PER_TRACK + 10;
    let cues: Vec<_> = (0..i64::try_from(count).unwrap()).map(cue).collect();
    let rows = caption_rows(&cues).unwrap();
    assert_eq!(
        rows.iter().map(Vec::len).collect::<Vec<_>>(),
        [MAX_CLIPS_PER_TRACK, MAX_CLIPS_PER_TRACK, 10]
    );
    assert_eq!(rows.concat(), cues);
    for (index, row) in rows.into_iter().enumerate() {
        let mut project = crate::tests::project();
        let mut track = crate::Track::new(
            crate::TrackId::new(format!("captions-{index}")).unwrap(),
            "Captions",
            crate::TrackKind::Caption,
        );
        track.captions = Some(crate::Captions {
            from_words: None,
            speaker_label: None,
            style: crate::TextStyle::default(),
            styles: std::collections::BTreeMap::new(),
            cues: row,
        });
        project.timeline.tracks.push(track);
        assert_eq!(project.validate(), Ok(()), "row {index}");
    }
}

#[test]
fn cues_that_need_more_tracks_than_a_project_holds_are_refused() {
    let cue = CaptionCue {
        timeline_range: range(0, 1_000),
        text: "all at once".into(),
        speaker: None,
        style: None,
    };
    assert_eq!(
        caption_rows(&vec![cue.clone(); MAX_TRACKS]).map(|rows| rows.len()),
        Ok(MAX_TRACKS)
    );
    let error = caption_rows(&vec![cue; MAX_TRACKS + 1]).unwrap_err();
    assert_eq!(
        error,
        CaptionImportError::TooManyRows {
            rows: MAX_TRACKS + 1,
            maximum: MAX_TRACKS
        }
    );
    assert_eq!(
        error.to_string(),
        "the captions need 257 caption tracks; a project holds at most 256 tracks"
    );
}

/// An SRT file of `count` cues, each `spacing` ms after the last and `length` ms long.
fn srt(count: usize, spacing: i64, length: i64) -> String {
    use std::fmt::Write as _;
    let stamp = |ms: i64| {
        format!(
            "{:02}:{:02}:{:02},{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1_000 % 60,
            ms % 1_000
        )
    };
    let mut file = String::new();
    for index in 0..count {
        let start = i64::try_from(index).expect("small") * spacing;
        let (number, from, to) = (index + 1, stamp(start), stamp(start + length));
        writeln!(file, "{number}\n{from} --> {to}\nCue {number}\n").expect("a string takes it");
    }
    file
}

#[test]
fn a_line_of_ampersands_is_read_in_time_linear_in_its_length() {
    // Up to a megabyte of `&` with no reference, and with a `;` that closes none of them.
    let lines: [fn(usize) -> String; 3] = [
        |bytes| "&".repeat(bytes),
        |bytes| format!("{};", "&".repeat(bytes)),
        |bytes| format!("{};", "&x".repeat(bytes / 2)),
    ];
    for (shape, line) in lines.into_iter().enumerate() {
        let file = |bytes| format!("WEBVTT\n\n00:01.000 --> 00:02.000\n{}\n", line(bytes));
        let imported = parse_webvtt(&file(1 << 20)).expect("a WebVTT file");
        assert_eq!((imported.cues.len(), imported.skipped), (0, 1));
        alpha2_scaling_support::assert_linear_shared(
            &format!("a line of ampersands, shape {shape}"),
            (1 << 20) / alpha2_scaling_support::GROWTH,
            file,
            |file| parse_webvtt(file).expect("a WebVTT file"),
        );
    }
    for (written, read) in [
        ("&amp;&lt;&gt;&nbsp;&lrm;&rlm;", "&<>\u{a0}\u{200e}\u{200f}"),
        ("&#65;&#x42;&#X43;&#+68;&#x+45;&#0070;", "ABCDEF"),
        ("&amp;amp; &&amp; &amp&lt;", "&amp; && &amp<"),
        (
            "&; &#; &#x; &bogus; & amp; &am p;",
            "&; &#; &#x; &bogus; & amp; &am p;",
        ),
        (
            "&#1114112; &#xD800; &#99999999999;",
            "\u{fffd} \u{fffd} \u{fffd}",
        ),
        ("tail &", "tail &"),
        ("&ä; &amp", "&ä; &amp"),
    ] {
        assert_eq!(decode_references(written), read, "{written:?}");
    }
}

#[test]
fn a_file_past_the_import_limits_is_refused() {
    let large = format!("WEBVTT\n{}", " ".repeat(MAX_CAPTION_FILE_BYTES));
    let refused = CaptionImportError::FileTooLarge {
        bytes: large.len(),
        maximum: MAX_CAPTION_FILE_BYTES,
    };
    assert_eq!(parse_webvtt(&large), Err(refused));
    assert_eq!(parse_srt(&large), Err(refused));
    assert_eq!(
        refused.to_string(),
        format!(
            "the subtitle file is {} bytes; at most 67108864 are read",
            large.len()
        )
    );
    let most = srt(MAX_CAPTION_FILE_CUES, 1_000, 900);
    assert_eq!(
        parse_srt(&most).map(|imported| imported.cues.len()),
        Ok(MAX_CAPTION_FILE_CUES)
    );
    let refused = CaptionImportError::TooManyCues {
        maximum: MAX_CAPTION_FILE_CUES,
    };
    assert_eq!(
        parse_srt(&srt(MAX_CAPTION_FILE_CUES + 1, 1_000, 900)),
        Err(refused)
    );
    assert_eq!(
        parse_webvtt(&format!(
            "WEBVTT\n\n{}",
            srt(MAX_CAPTION_FILE_CUES + 1, 1_000, 900).replace(',', ".")
        )),
        Err(refused)
    );
    assert_eq!(
        refused.to_string(),
        "the subtitle file holds more than 65536 cues"
    );
}

#[test]
fn cues_go_to_the_first_row_with_room_in_time_n_log_n() {
    // Every cue at once: a row each, found without scanning the rows before it.
    let all_at_once = vec![
        CaptionCue {
            timeline_range: range(0, 1_000),
            text: "x".into(),
            speaker: None,
            style: None,
        };
        MAX_CAPTION_FILE_CUES
    ];
    assert_eq!(
        caption_rows(&all_at_once),
        Err(CaptionImportError::TooManyRows {
            rows: MAX_CAPTION_FILE_CUES,
            maximum: MAX_TRACKS
        })
    );
    // Measured an eighth of the way up; near the limit rows outgrow a core's cache and skew the
    // ratio.
    alpha2_scaling_support::assert_linear(
        "caption rows for cues all at once",
        MAX_CAPTION_FILE_CUES / alpha2_scaling_support::GROWTH.pow(2),
        |count| all_at_once[..count].to_vec(),
        |cues| {
            let _ = caption_rows(cues);
        },
    );
    let first_fit = |cues: &[CaptionCue]| {
        let mut sorted = cues.to_vec();
        sorted.sort_by_key(|cue| cue.timeline_range.start());
        let mut rows: Vec<Vec<CaptionCue>> = Vec::new();
        for cue in sorted {
            let start = cue.timeline_range.start();
            match rows.iter_mut().find(|row| {
                row.len() < MAX_CLIPS_PER_TRACK
                    && row
                        .last()
                        .is_none_or(|last| last.timeline_range.end() <= start)
            }) {
                Some(row) => row.push(cue),
                None => rows.push(vec![cue]),
            }
        }
        rows
    };
    let mut seed = 0x9e37_79b9_u32;
    let mut next = move |below: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        i64::from(seed % below)
    };
    for (count, span, longest) in [(50, 100, 30), (400, 2_000, 400), (9_000, 40_000, 9)] {
        let cues = (0..count)
            .map(|index| {
                let start = next(span);
                CaptionCue {
                    timeline_range: range(start, start + 1 + next(longest)),
                    text: format!("{index}").into(),
                    speaker: None,
                    style: None,
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(caption_rows(&cues), Ok(first_fit(&cues)), "{count} cues");
    }
}

#[test]
fn webvtt_voices_become_speakers() {
    let text = "WEBVTT\n\n00:01.000 --> 00:02.000\n<v.loud Ann>Hi</v> <v Bob>there</v>\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    let cue = &imported.cues[0];
    assert_eq!(cue.speaker.as_deref(), Some("Ann"));
    assert_eq!(
        cue.text,
        TextContent::Runs(vec![
            run("Hi", &["voice", "loud"]),
            run(" ", &[]),
            run("there", &["voice"]),
        ])
    );
    assert_eq!(imported.notes.extra_voices, 1);
}

#[test]
fn webvtt_classes_and_bold_become_run_classes() {
    let text = "WEBVTT\n\n00:01.000 --> 00:02.000\n<c.a.b>one <b>two</b></c> <i>three</i> <c.bad!name.ok>four</c>\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    assert_eq!(
        imported.cues[0].text,
        TextContent::Runs(vec![
            run("one ", &["a", "b"]),
            styled("two", &["a", "b"], bold()),
            run(" ", &[]),
            styled("three", &["i"], italic()),
            run(" ", &[]),
            run("four", &["ok"]),
        ])
    );
    assert_eq!(imported.notes.dropped_classes, 1);
}

#[test]
fn webvtt_inline_timestamps_become_timed_runs() {
    let text = "WEBVTT\n\n00:01.000 --> 00:04.000\nOne <00:00:02.000>two <00:00:03.000>three\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    let ms = |ms: i64| MediaTime::from_ticks(ms * 120);
    let timed = |text: &str, start: i64, end: i64| TextRun {
        text: text.into(),
        class: Vec::new(),
        time: Some(RunTime {
            start: ms(start),
            end: ms(end),
        }),
        style: None,
        generated: false,
    };
    assert_eq!(
        imported.cues[0].text,
        TextContent::Runs(vec![
            timed("One ", 0, 1_000),
            timed("two ", 1_000, 2_000),
            timed("three", 2_000, 3_000),
        ])
    );
}

#[test]
fn out_of_order_timestamps_are_dropped_and_counted() {
    let text =
        "WEBVTT\n\n00:01.000 --> 00:04.000\nA <00:00:03.000>b <00:00:02.000>c <00:00:09.000>d\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    assert_eq!(imported.notes.dropped_timestamps, 2);
    let runs = imported.cues[0].text.runs();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].text, "b c d");
}

#[test]
fn plain_cues_stay_plain() {
    let imported =
        parse_webvtt("WEBVTT\n\n00:01.000 --> 00:02.000\n<ruby>漢<rt>kan</rt></ruby> &amp; text\n")
            .expect("a WebVTT file");
    assert_eq!(
        imported.cues[0].text,
        TextContent::Plain("漢kan & text".into())
    );
    assert_eq!(imported.cues[0].speaker, None);
    assert_eq!(imported.notes, ImportNotes::default());
}

/// `count` tags of distinct classes, each followed by `after`.
fn tags(count: usize, after: &str) -> String {
    use std::fmt::Write as _;
    let mut body = String::new();
    for at in 0..count {
        write!(body, "<c.k{at}>{after}").expect("a string takes it");
    }
    body
}

/// Cue bodies whose markup grows with `count`: empty tags, nested distinct classes, a letter
/// after each such tag, and lines of bold opened and closed.
fn markup_shapes() -> [fn(usize) -> String; 4] {
    [
        |count| "<c>".repeat(count),
        |count| tags(count, ""),
        |count| tags(count, "a"),
        |count| "<b>\n</b>\n".repeat(count / 2),
    ]
}

/// A file builder by size, its name, and whether it is WebVTT.
type Shape<'a> = (&'a str, &'a dyn Fn(usize) -> String, bool);

#[test]
fn markup_is_read_in_time_linear_in_its_length() {
    for (shape, body) in markup_shapes().into_iter().enumerate() {
        // One block over the block limit, and blocks under it, in both formats.
        let one_vtt = |count| format!("WEBVTT\n\n00:01.000 --> 00:02.000\nx{}\n", body(count));
        let one_srt = |count| format!("1\n00:00:01,000 --> 00:00:02,000\nx{}\n", body(count));
        let many_vtt = |count: usize| {
            let block = format!("00:01.000 --> 00:02.000\nx{}\n\n", body(64));
            format!("WEBVTT\n\n{}", block.repeat(count / 64))
        };
        let many_srt = |count: usize| {
            let block = format!("1\n00:00:01,000 --> 00:00:02,000\nx{}\n\n", body(64));
            block.repeat(count / 64)
        };
        let files: [Shape<'_>; 4] = [
            ("one WebVTT block", &one_vtt, true),
            ("one SRT block", &one_srt, false),
            ("WebVTT blocks", &many_vtt, true),
            ("SRT blocks", &many_srt, false),
        ];
        for (what, file, vtt) in files {
            let parse = |text: &String| {
                if vtt {
                    parse_webvtt(text)
                } else {
                    parse_srt(text)
                }
                .expect("a subtitle file")
            };
            alpha2_scaling_support::assert_linear_shared(
                &format!("{what} of markup shape {shape}"),
                16_384,
                file,
                parse,
            );
        }
    }
}

#[test]
fn a_block_over_the_block_limit_is_skipped() {
    let long = "a".repeat(MAX_CUE_BLOCK_BYTES);
    let lines = "a\n".repeat(MAX_CUE_BLOCK_LINES);
    for body in [long, lines] {
        let text =
            format!("WEBVTT\n\n00:01.000 --> 00:02.000\n{body}\n\n00:03.000 --> 00:04.000\nnext\n");
        let imported = parse_webvtt(&text).expect("a WebVTT file");
        assert_eq!(imported.skipped, 1);
        assert_eq!(imported.cues.len(), 1);
        assert_eq!(imported.cues[0].text, "next");
    }
}

#[test]
fn a_tag_left_open_at_the_end_ends_the_cue_text() {
    let text = "WEBVTT\n\n00:00.000 --> 00:05.000\n<00:01.000><c\nhello\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    assert_eq!((imported.cues.len(), imported.skipped), (0, 1));
    let text = "WEBVTT\n\n00:00.000 --> 00:05.000\nkept <c.k\nhello\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    assert_eq!(imported.cues[0].text, "kept ");
}

#[test]
fn a_cue_with_more_tags_open_than_tracked_is_plain_text() {
    let nested = |count: usize| {
        format!(
            "WEBVTT\n\n00:01.000 --> 00:02.000\n{}deep\n",
            "<c.k0>".repeat(count)
        )
    };
    let tracked = parse_webvtt(&nested(MAX_OPEN_TAGS)).expect("a WebVTT file");
    assert!(matches!(tracked.cues[0].text, TextContent::Runs(_)));
    assert_eq!(tracked.notes.flattened, 0);
    let flattened = parse_webvtt(&nested(MAX_OPEN_TAGS + 1)).expect("a WebVTT file");
    assert_eq!(flattened.cues[0].text, TextContent::Plain("deep".into()));
    assert_eq!(flattened.notes.flattened, 1);
    let classes = format!(
        "WEBVTT\n\n00:01.000 --> 00:02.000\n<c.{}>many\n",
        (0..=MAX_HELD_CLASSES)
            .map(|at| format!("k{at}"))
            .collect::<Vec<_>>()
            .join(".")
    );
    let imported = parse_webvtt(&classes).expect("a WebVTT file");
    assert_eq!(imported.cues[0].text, TextContent::Plain("many".into()));
    assert_eq!(imported.notes.flattened, 1);
}

#[test]
fn every_hostile_caption_input_imports_valid_cues() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/hostile/caption_import");
    let mut seen = 0;
    for entry in std::fs::read_dir(root).expect("hostile inputs") {
        let bytes = std::fs::read(entry.expect("entry").path()).expect("input");
        let Some((&format, text)) = bytes.split_first() else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(text) else {
            continue;
        };
        let parsed = if format & 1 == 1 {
            parse_webvtt(text)
        } else {
            parse_srt(text)
        };
        for cue in parsed.map(|imported| imported.cues).unwrap_or_default() {
            let text = cue.text.text();
            assert!(!text.trim().is_empty() && text.len() <= MAX_TEXT_CONTENT_BYTES);
            assert!(cue.text.runs().len() <= MAX_TEXT_RUNS);
        }
        seen += 1;
    }
    assert!(seen > 0);
}

#[test]
fn webvtt_bold_italic_underline_become_styles_and_keep_classes() {
    let text = "WEBVTT\n\n00:01.000 --> 00:02.000\n<b>a <i>b <u>c</u></i></b> d\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    let all = TextRunStyle {
        underline: Some(true),
        font_style: Some(crate::FontStyle::Italic),
        ..bold()
    };
    assert_eq!(
        imported.cues[0].text,
        TextContent::Runs(vec![
            styled("a ", &["b"], bold()),
            styled(
                "b ",
                &["b", "i"],
                TextRunStyle {
                    font_style: Some(crate::FontStyle::Italic),
                    ..bold()
                }
            ),
            styled("c", &["b", "i", "u"], all),
            run(" d", &[]),
        ])
    );
}

#[test]
fn srt_bold_italic_underline_become_styles_and_keep_classes() {
    let text = "1\n00:00:01,000 --> 00:00:02,000\n<B>loud</B> <u>under</u>\n\n";
    let imported = parse_srt(text).expect("an SRT file");
    assert_eq!(
        imported.cues[0].text,
        TextContent::Runs(vec![
            styled("loud", &["b"], bold()),
            run(" ", &[]),
            styled(
                "under",
                &["u"],
                TextRunStyle {
                    underline: Some(true),
                    ..TextRunStyle::default()
                }
            ),
        ])
    );
}

#[test]
fn a_cue_ends_at_the_times_of_the_next_cue() {
    type Cues = (Vec<(i64, i64, String)>, usize);
    let cues = |imported: ImportedCaptions| -> Cues {
        let cues = imported
            .cues
            .iter()
            .map(|cue| {
                let range = cue.timeline_range;
                (
                    range.start().ticks() / 120,
                    range.end().ticks() / 120,
                    cue.text.text().into_owned(),
                )
            })
            .collect();
        (cues, imported.skipped)
    };
    let expected = |cues: &[(i64, i64, &str)]| -> Cues {
        let cues = cues
            .iter()
            .map(|&(start, end, text)| (start, end, text.to_owned()));
        (cues.collect(), 0)
    };
    let three = [
        (1000, 2000, "First"),
        (2000, 3000, "Second"),
        (3000, 4000, "Third"),
    ];
    let srt = |text: &str| cues(parse_srt(text).expect("an SRT file"));
    let vtt = |text: &str| cues(parse_webvtt(text).expect("a WebVTT file"));
    let cases = [
        (
            "control: SRT with its blank lines",
            srt(
                "1\n00:00:01,000 --> 00:00:02,000\nFirst\n\n2\n00:00:02,000 --> 00:00:03,000\nSecond\n\n3\n00:00:03,000 --> 00:00:04,000\nThird\n",
            ),
            expected(&three),
        ),
        (
            "control: an arrow in the words of an SRT cue",
            srt("1\n00:00:01,000 --> 00:00:02,000\nA --> B\n"),
            expected(&[(1000, 2000, "A --> B")]),
        ),
        (
            "control: WebVTT with its blank lines",
            vtt("WEBVTT\n\n00:01.000 --> 00:02.000\nFirst\n\n00:02.000 --> 00:03.000\nSecond\n"),
            expected(&three[..2]),
        ),
        (
            "SRT, one blank line missing",
            srt(
                "1\n00:00:01,000 --> 00:00:02,000\nFirst\n2\n00:00:02,000 --> 00:00:03,000\nSecond\n\n3\n00:00:03,000 --> 00:00:04,000\nThird\n",
            ),
            expected(&three),
        ),
        (
            "WebVTT, one blank line missing",
            vtt("WEBVTT\n\n00:01.000 --> 00:02.000\nFirst\n00:02.000 --> 00:03.000\nSecond\n"),
            expected(&three[..2]),
        ),
        (
            "SRT without numbers, a cue that ends in a digit",
            srt("00:00:01,000 --> 00:00:02,000\nFirst\n3\n00:00:02,000 --> 00:00:03,000\nSecond\n"),
            expected(&[(1000, 2000, "First\n3"), (2000, 3000, "Second")]),
        ),
        (
            "WebVTT, a line of digits above a time that ends a cue",
            vtt(
                "WEBVTT\n\n1\n00:01.000 --> 00:02.000\nFirst\n2\n00:02.000 --> 00:03.000\nSecond\n",
            ),
            expected(&[(1000, 2000, "First\n2"), (2000, 3000, "Second")]),
        ),
        (
            "WebVTT, a STYLE block of three lines right above a time",
            vtt(
                "WEBVTT\n\nSTYLE\n::cue {\n}\n00:01.000 --> 00:02.000\nFirst\n\nNOTE two\nlines\n00:02.000 --> 00:03.000\nSecond\n",
            ),
            expected(&three[..2]),
        ),
        (
            "WebVTT, a NOTE with an arrow that is no time",
            vtt("WEBVTT\n\nNOTE from\na --> b\n\n00:01.000 --> 00:02.000\nFirst\n"),
            expected(&three[..1]),
        ),
        (
            "WebVTT, a NOTE line right above a time",
            vtt(
                "WEBVTT\n\nNOTE by Ann\n00:01.000 --> 00:02.000\nFirst\n\n00:02.000 --> 00:03.000\nSecond\n",
            ),
            expected(&three[..2]),
        ),
    ];
    for (name, got, expected) in &cases {
        assert_eq!(got, expected, "{name}");
    }
}

#[test]
fn a_cue_keeps_its_text_after_a_blank_line() {
    let read = |parsed: Result<ImportedCaptions, CaptionImportError>| {
        let imported = parsed.expect("a subtitle file");
        let texts = imported
            .cues
            .iter()
            .map(|cue| cue.text.text().into_owned())
            .collect::<Vec<_>>();
        (texts, imported.skipped)
    };
    let first = "00:00:01,000 --> 00:00:02,000";
    let next = "00:00:03,000 --> 00:00:04,000";
    for (name, text, texts, skipped) in [
        (
            "a blank first line",
            format!("1\n{first}\n\nHello\n\n2\n{next}\nBye\n"),
            vec!["Hello", "Bye"],
            0,
        ),
        (
            "a blank line inside",
            format!("1\n{first}\nHello\n \n\nthere\n\n2\n{next}\nBye\n"),
            vec!["Hello\n\n\nthere", "Bye"],
            0,
        ),
        (
            "no numbers",
            format!("{first}\nHello\n\nthere\n\n{next}\nBye"),
            vec!["Hello\n\nthere", "Bye"],
            0,
        ),
        (
            "a first cue without a number",
            format!("{first}\nHello\n\n2\n{next}\nBye"),
            vec!["Hello", "Bye"],
            0,
        ),
        (
            "a text that is a number",
            format!("1\n{first}\n42\n\n2\n{next}\n7\n"),
            vec!["42", "7"],
            0,
        ),
        (
            "a cue without text",
            format!("1\n{first}\n\n\n2\n{next}\nBye\n"),
            vec!["Bye"],
            1,
        ),
        (
            "a block before the first time",
            format!("some words\n\n1\n{first}\nHello\n"),
            vec!["Hello"],
            1,
        ),
        (
            "many blank lines between cues",
            format!(
                "1\n{first}\nHello\n{}2\n{next}\nBye\n",
                "\n".repeat(2 * MAX_CUE_BLOCK_LINES)
            ),
            vec!["Hello", "Bye"],
            0,
        ),
        (
            "more blank lines inside than a cue has lines",
            format!(
                "1\n{first}\nHello\n{}there\n\n2\n{next}\nBye\n",
                "\n".repeat(2 * MAX_CUE_BLOCK_LINES)
            ),
            vec!["Bye"],
            1,
        ),
    ] {
        for (ending, text) in [
            ("LF", text.clone()),
            ("CR", text.replace('\n', "\r")),
            ("CRLF", text.replace('\n', "\r\n")),
        ] {
            let expected = (
                texts.iter().map(|text| (*text).to_owned()).collect(),
                skipped,
            );
            assert_eq!(read(parse_srt(&text)), expected, "{name}, {ending}");
        }
    }
    let note = "WEBVTT\n\nNOTE words\n \nmore words\n\n00:01.000 --> 00:02.000\nHello\n\nlost\n";
    assert_eq!(read(parse_webvtt(note)), (vec!["Hello".to_owned()], 1));
}

#[test]
fn a_webvtt_line_of_spaces_ends_no_cue() {
    let text = "WEBVTT\nKind: captions\nLanguage: en\n\n\
        00:00:00.320 --> 00:00:02.389 align:start position:0%\n \nhi<00:00:00.560><c> everyone</c><00:00:00.880><c> welcome</c>\n\n\
        00:00:02.389 --> 00:00:02.399 align:start position:0%\nhi everyone welcome\n \n\n\
        00:00:02.399 --> 00:00:04.150 align:start position:0%\nhi everyone welcome\nto<00:00:02.560><c> the</c><00:00:02.720><c> show</c>\n\n\
        00:00:04.150 --> 00:00:04.160 align:start position:0%\nto the show\n \n\n\
        00:00:09.000 --> 00:00:10.500 align:start position:0%\n \nafter<00:00:09.300><c> a</c><00:00:09.600><c> pause</c>\n";
    let imported = parse_webvtt(text).expect("a WebVTT file");
    let texts = imported
        .cues
        .iter()
        .map(|cue| cue.text.text().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "hi everyone welcome",
            "hi everyone welcome",
            "hi everyone welcome\nto the show",
            "to the show",
            "after a pause",
        ]
    );
    assert_eq!(imported.skipped, 0);
    for (cue, first, starts) in [(0, "hi", [0, 240, 560]), (4, "after", [0, 300, 600])] {
        let runs = imported.cues[cue].text.runs();
        assert_eq!(runs[0].text, first);
        let times = runs
            .iter()
            .map(|run| run.time.expect("a word time").start.ticks() / 120)
            .collect::<Vec<_>>();
        assert_eq!(times, starts);
    }
}

#[test]
fn a_time_after_a_block_that_is_no_cue_starts_a_cue() {
    let read = |text: &str| {
        let imported = parse_srt(text).expect("an SRT file");
        let texts = imported
            .cues
            .iter()
            .map(|cue| cue.text.text().into_owned())
            .collect::<Vec<_>>();
        (texts, imported.skipped)
    };
    let cue = |number: usize, start: usize, end: usize, text: &str| {
        format!("{number}\n00:00:{start:02},000 --> 00:00:{end:02},000\n{text}\n")
    };
    let backwards = cue(1, 1, 2, "First") + &cue(2, 3, 2, "Back") + &cue(3, 3, 4, "Third");
    assert_eq!(
        read(&backwards),
        (vec!["First".to_owned(), "Third".to_owned()], 1)
    );
    let long = "x".repeat(MAX_CUE_BLOCK_BYTES);
    let after_long = cue(1, 1, 2, &long) + &cue(2, 2, 3, "Second") + &cue(3, 3, 4, "Third");
    assert_eq!(
        read(&after_long),
        (vec!["Second".to_owned(), "Third".to_owned()], 1)
    );
    let after_words = format!(
        "some\nwords\n{}{}",
        cue(1, 1, 2, "First"),
        cue(2, 2, 3, "Second")
    );
    assert_eq!(
        read(&after_words),
        (vec!["First".to_owned(), "Second".to_owned()], 1)
    );
}

#[test]
fn a_file_without_a_blank_line_is_read_whole() {
    let text = srt(1_000, 1_000, 1_000).replace("\n\n", "\n");
    let imported = parse_srt(&text).unwrap();
    assert_eq!((imported.cues.len(), imported.skipped), (1_000, 0));
}

#[test]
fn webvtt_decodes_html_character_references_in_text_and_in_a_name() {
    let cues = [
        (
            "control",
            "<v Tom>&#34;yes&#x22; &amp; &lt;left&gt;</v>",
            "Tom",
            "\"yes\" & <left>",
        ),
        (
            "text",
            "<v Tom>She said &quot;yes&quot; &amp; left</v>",
            "Tom",
            "She said \"yes\" & left",
        ),
        (
            "name",
            "<v Tom &amp; Jerry>Hello</v>",
            "Tom & Jerry",
            "Hello",
        ),
        (
            "names and numbers",
            "<v Ann>&copy; &eacute;&Eacute; &frac12; &apos;a&#146; &#0;&#xD800;&#x110000; &bogus;</v>",
            "Ann",
            "\u{a9} \u{e9}\u{c9} \u{bd} 'a\u{2019} \u{fffd}\u{fffd}\u{fffd} &bogus;",
        ),
        (
            "a name over the length limit only as it is written",
            "<v &eacute;&eacute;&eacute;&eacute;&eacute;&eacute;&eacute;&eacute;&eacute;>Hello</v>",
            "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
            "Hello",
        ),
    ];
    for (name, body, speaker, text) in cues {
        let imported = parse_webvtt(&format!("WEBVTT\n\n00:01.000 --> 00:02.000\n{body}\n"))
            .expect("a WebVTT file");
        let cue = &imported.cues[0];
        assert_eq!(cue.speaker.as_deref(), Some(speaker), "{name}");
        assert_eq!(cue.text.text(), text, "{name}");
    }
}
