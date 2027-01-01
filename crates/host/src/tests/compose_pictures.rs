use super::*;

const SECOND: i64 = 120_000;

struct Stills {
    host: Host,
    directory: alpha2_test_support::ScratchDir,
    drawn: usize,
}

impl Stills {
    fn new(name: &str) -> Self {
        let renderer = crate::config::RendererPolicy::Cpu;
        Self {
            host: create_host_with(VideoDecodePolicy::Software, renderer).expect("host"),
            directory: scratch_directory(&format!("compose-{name}")),
            drawn: 0,
        }
    }

    fn of(&mut self, spec: &Value, times: &[i64]) -> Vec<Picture> {
        let (project, assets) = compiled(spec);
        self.of_project(&project, &assets, times)
    }

    fn of_project(
        &mut self,
        project: &Value,
        assets: &HashMap<String, PathBuf>,
        times: &[i64],
    ) -> Vec<Picture> {
        self.drawn += 1;
        let path = |index: usize| self.directory.join(format!("{}-{index}.png", self.drawn));
        let stills = times.iter().enumerate();
        let stills = stills.map(|(index, time)| json!({"time": time, "output": path(index)}));
        let request = json!({
            "protocolVersion": 2, "operation": "still", "requestId": "still",
            "project": project, "assets": assets, "fonts": [stills::font()],
            "stills": stills.collect::<Vec<_>>(),
        });
        let request = parse_request(&request.to_string()).expect("a still request");
        self.host.handle(request, &mut |_| Ok(())).expect("stills");
        (0..times.len())
            .map(|index| {
                let (_, pixels) = stills::read_png(&path(index));
                Picture { pixels }
            })
            .collect()
    }
}

fn compiled(spec: &Value) -> (Value, HashMap<String, PathBuf>) {
    let font = alpha2_text::TextFont {
        family: "Alpha2 Fixture".to_owned(),
        face_index: 0,
        bytes: std::fs::read(stills::font()).expect("the font").into(),
    };
    let compiled = alpha2_compose::compile_json(&spec.to_string(), &facts(), &[font])
        .unwrap_or_else(|error| panic!("{spec}: {error}"));
    let compiled: Value = serde_json::from_str(&compiled).expect("JSON");
    let assets = compiled["assets"].as_object().expect("assets");
    let assets = assets
        .iter()
        .map(|(id, path)| (id.clone(), corpus(path.as_str().expect("a path"))));
    (compiled["project"].clone(), assets.collect())
}

struct Picture {
    pixels: Vec<u8>,
}

impl Picture {
    fn apart(&self, other: &Self) -> u8 {
        assert_eq!(self.pixels.len(), other.pixels.len());
        let pairs = self.pixels.iter().zip(&other.pixels);
        pairs.map(|(a, b)| a.abs_diff(*b)).max().expect("pixels")
    }

    fn red_ends_of_the_middle_row(&self) -> Vec<usize> {
        let row = self.pixels.chunks(160 * 4).nth(45).expect("a middle row");
        let red = row
            .chunks(4)
            .map(|pixel| pixel[0] > pixel[2].saturating_add(60));
        let found = red.enumerate().filter_map(|(at, red)| red.then_some(at));
        let found = found.collect::<Vec<_>>();
        found
            .first()
            .into_iter()
            .chain(found.last())
            .copied()
            .collect()
    }

    fn lit(&self) -> usize {
        let pixels = self.pixels.chunks(4);
        pixels
            .filter(|pixel| pixel[..3].iter().any(|value| *value > 127))
            .count()
    }
}

fn facts() -> String {
    let video = |ticks: i64, num: u32| {
        json!({"width": 128, "height": 96, "duration_ticks": ticks, "has_audio": false,
            "frame_rate": {"num": num, "den": 1}})
    };
    json!({"media": {
        "h264-bt709-copy.mp4": video(2 * SECOND, 30),
        "cross_topology_parity.png": {"width": 64, "height": 64},
    }})
    .to_string()
}

fn canvas() -> Value {
    json!({"width": 160, "height": 90, "frame_rate": {"num": 30, "den": 1}})
}

#[test]
fn a_moving_text_is_blurred_in_a_group_as_in_a_stack() {
    let mut stills = Stills::new("blur");
    let spec = |kind: &str, blur: bool| {
        json!({"canvas": canvas(), "body": {"type": kind, "children": [{
            "type": "text", "text": "Still", "font_size": 30, "duration": 2, "motion_blur": blur,
            "enter": {"type": "slide", "direction": "right", "distance": 200, "duration": 1}}]}})
    };
    let times = [SECOND / 2, SECOND * 4 / 5, SECOND * 9 / 10, SECOND * 3 / 2];
    let stacked = stills.of(&spec("stack", true), &times);
    let grouped = stills.of(&spec("group", true), &times);
    let sharp = stills.of(&spec("group", false), &times);
    for (index, time) in times.iter().enumerate() {
        assert!(stacked[index].apart(&grouped[index]) <= 1, "at {time}");
    }
    assert!(sharp[2].apart(&grouped[2]) > 30);
    assert!(stacked[3].lit() > 20);
}

#[test]
fn a_stack_scales_as_a_group_of_the_same_children_does() {
    let mut stills = Stills::new("scale");
    let spec = |kind: &str| {
        json!({"canvas": canvas(), "body": {"type": kind, "duration": 3,
            "enter": {"type": "scale", "size": 0.3, "duration": 2, "fade": false, "easing": "linear"},
            "children": [
                {"type": "color", "color": "#203a5a", "inset": [12, 25, 12, 25]},
                {"type": "color", "color": "#ffb020", "inset": [12, 115, 12, 25]},
                {"type": "text", "text": "Still", "font_size": 20, "inset": [0, 25, 0, 50]}]}})
    };
    let times = [SECOND / 2, SECOND, SECOND * 5 / 2];
    let stacked = stills.of(&spec("stack"), &times);
    let grouped = stills.of(&spec("group"), &times);
    for (index, time) in times.iter().enumerate() {
        let (stacked, grouped) = (
            stacked[index].red_ends_of_the_middle_row(),
            grouped[index].red_ends_of_the_middle_row(),
        );
        assert_eq!(stacked.len(), 2, "at {time}: {stacked:?}");
        for (left, right) in stacked.iter().zip(&grouped) {
            assert!(
                left.abs_diff(*right) <= 1,
                "at {time}: {stacked:?}, not {grouped:?}"
            );
        }
    }
}

#[test]
fn a_circle_reveal_uncovers_every_pixel_of_its_area() {
    let mut stills = Stills::new("circle");
    for (width, height) in [(160, 90), (90, 160), (90, 90), (240, 60), (60, 240)] {
        let spec = json!({"canvas": {"width": width, "height": height},
            "body": {"type": "alpha2/circle-reveal",
                "with": {"content": {"type": "color", "color": "#ff8800", "duration": 2}}}});
        let shown = stills.of(&spec, &[SECOND / 4, SECOND]);
        let covered = |picture: &Picture| {
            let pixels = picture.pixels.chunks(4);
            pixels.filter(|pixel| pixel[0] < 254).count()
        };
        assert!(covered(&shown[0]) > 100, "{width} x {height}");
        assert_eq!(covered(&shown[1]), 0, "{width} x {height}");
    }
}

#[test]
fn a_side_drawn_for_a_join_is_the_picture_its_parts_make() {
    let mut stills = Stills::new("sides");
    let still = json!({"type": "media", "path": "cross_topology_parity.png", "duration": 2});
    let sequence = |children: Value| {
        json!({"canvas": canvas(), "body": {"type": "sequence", "children": children,
            "transition": {"type": "wipe-left", "duration": 1}}})
    };
    let video = |extra: Value| {
        let mut part = json!({"type": "media", "path": "h264-bt709-copy.mp4", "duration": 2});
        for (key, value) in extra.as_object().expect("fields") {
            part[key] = value.clone();
        }
        part
    };
    let red = json!({"type": "color", "color": "#ff0000", "inset": 10});
    let inner = |kind: &str, children: Value| {
        json!({"type": "sequence", "children": children,
            "transition": {"type": kind, "duration": 0.5}})
    };
    for part in [
        video(json!({"trim_end": 1.25})),
        video(json!({"trim_end": 1.25, "reverse": true})),
        video(json!({"trim_end": 1.25, "when_short": "blank"})),
        video(json!({"trim_start": 0.5, "trim_end": 2, "speed": 1.2, "fit": "cover"})),
        video(json!({"trim_end": 1.5, "zoom": {"from": 1, "to": 2}, "blur": 0.02})),
        video(
            json!({"trim_end": 1.25, "enter": {"type": "slide", "duration": 2},
            "motion_blur": true, "opacity": 0.5, "inset": 10}),
        ),
        json!({"type": "stack", "enter": {"type": "scale", "duration": 1.5}, "children": [
            video(json!({"opacity": 0.7})),
            {"type": "text", "text": "Side", "at": 0.5, "font_size": 24,
                "reveal": {"by": "character", "type": "rise", "duration": 0.5}}]}),
        json!({"type": "matte", "content": video(json!({})),
            "by": {"type": "shape", "shapes": [{"shape": "ellipse"}], "at": 0.5, "duration": 1}}),
        json!({"type": "matte", "invert": true, "content": video(json!({})),
            "by": {"type": "shape", "shapes": [{"shape": "ellipse"}], "duration": 0.9}}),
        json!({"type": "grid", "columns": 2, "children": [video(json!({"trim_end": 1.25})),
            {"type": "group", "children": [video(json!({})), red], "blend": "normal"}]}),
        inner(
            "crossfade",
            json!([red, video(json!({})),
            {"type": "color", "color": "#0000ff", "duration": 0.75}]),
        ),
        json!({"type": "stack", "children": [video(json!({})),
            inner("wipe-right", json!([{"type": "color", "duration": 1.25, "inset": 20}, red]))]}),
    ] {
        let alone_spec = sequence(json!([part]));
        let (joined, _) = compiled(&alone_spec);
        let length = alone_length(&joined);
        let (mut joined, assets) = compiled(&sequence(json!([part, still])));
        let track = &mut joined["timeline"]["tracks"][0];
        let transitions = track["transitions"].as_array_mut().expect("transitions");
        let last = transitions.pop().expect("a transition");
        assert_eq!(
            last["effect"]["id"], "alpha2.transition.wipe-left",
            "{part}"
        );
        let clips = track["clips"].as_array_mut().expect("clips");
        clips.pop();
        let side = clips.last().expect("a side").clone();
        assert_eq!(side["id"], last["from_clip"]);
        let sources = joined["sources"].as_array().expect("sources");
        let drawn = sources
            .iter()
            .find(|source| source["id"] == side["source_id"])
            .expect("a source");
        assert_eq!(drawn["kind"], "composition", "{part}");
        let times = (1..length / SIXTH)
            .map(|step| step * SIXTH)
            .collect::<Vec<_>>();
        let side = stills.of_project(&joined, &assets, &times);
        let alone = stills.of(&alone_spec, &times);
        for (index, time) in times.iter().enumerate() {
            let apart = side[index].apart(&alone[index]);
            assert!(apart <= 1, "{part} at {time}: {apart}");
        }
    }
}

const SIXTH: i64 = SECOND / 6;

fn alone_length(project: &Value) -> i64 {
    let tracks = project["timeline"]["tracks"].as_array().expect("tracks");
    let clips = tracks
        .iter()
        .flat_map(|track| track["clips"].as_array().into_iter().flatten());
    let ends = clips.map(|clip| clip["timeline_range"]["end"].as_i64().expect("ticks"));
    ends.max().expect("a clip")
}

#[test]
fn scenes_join_as_the_same_scenes_in_groups_do() {
    let mut stills = Stills::new("scenes");
    let scene = |kind: &str, color: &str, words: &str| {
        json!({"type": kind, "duration": 2, "children": [
            {"type": "media", "path": "cross_topology_parity.png"},
            {"type": "color", "color": color, "inset": [10, 90, 10, 10]},
            {"type": "text", "text": words, "font_size": 24}]})
    };
    let sequence = |scenes: &str, transition: &str| {
        json!({"type": "sequence", "transition": {"type": transition, "duration": 1,
                "easing": {"type": "steps", "count": 3, "position": "both"}},
            "children": [scene(scenes, "#ff0000", "one"), scene(scenes, "#0000ff", "two"),
                {"type": "media", "path": "cross_topology_parity.png", "duration": 2}]})
    };
    let times = (0..24).map(|step| step * SIXTH).collect::<Vec<_>>();
    for transition in ["crossfade", "cube"] {
        let body = sequence("stack", transition);
        let grouped = json!({"type": "group", "children": [body]});
        let wanted = stills.of(
            &json!({"canvas": canvas(), "body": sequence("group", transition)}),
            &times,
        );
        for body in [body, grouped] {
            let found = stills.of(&json!({"canvas": canvas(), "body": body}), &times);
            for (index, time) in times.iter().enumerate() {
                let apart = found[index].apart(&wanted[index]);
                assert!(apart <= 1, "{transition} at {time}: {apart}: {body}");
            }
        }
    }
}

#[test]
fn a_cue_drawn_as_a_text_is_the_cue() {
    let mut stills = Stills::new("cues");
    let words = |from: f64, words: &[&str]| {
        let words = words.iter().zip(0_i32..);
        words
            .map(|(word, index)| {
                let start = from + f64::from(index) * 0.5;
                json!({"text": word, "start": start, "end": start + 0.5})
            })
            .collect::<Vec<_>>()
    };
    let times = [1, 4, 8, 11].map(|step| step * SIXTH);
    for style in [
        "pop",
        "bar-bottom",
        "outline",
        "bold-center",
        "boxed",
        "karaoke",
        "bold",
    ] {
        for text in [
            json!({"words": words(0.0, &["one", "two", "three", "four"])}),
            json!({"cues": [{"start": 0, "end": 1.5, "text": "low"},
                {"start": 0.5, "end": 2, "text": "above\nit"}, {"start": 1, "end": 2, "text": "top"}]}),
        ] {
            let drawn = |distance: f64| {
                let mut captions = text.clone();
                captions["type"] = json!("captions");
                captions["style"] = json!(style);
                json!({"canvas": canvas(), "body": {"type": "stack", "duration": 2,
                    "enter": {"type": "slide", "duration": 2, "distance": distance},
                    "children": [{"type": "color", "color": "#406080"}, captions]}})
            };
            let (moved, _) = compiled(&drawn(0.001));
            let tracks = moved["timeline"]["tracks"].as_array().expect("tracks");
            assert!(tracks.iter().all(|track| track["kind"] == "video"));
            let (cues, texts) = (
                stills.of(&drawn(0.0), &times),
                stills.of(&drawn(0.001), &times),
            );
            for (index, time) in times.iter().enumerate() {
                let apart = cues[index].apart(&texts[index]);
                assert!(apart <= 1, "{style} at {time}: {apart}: {text}");
            }
        }
    }
}

#[test]
fn every_line_of_captions_on_a_bar_lies_on_it() {
    let mut stills = Stills::new("bar");
    let cases = [
        ("one line", json!({"text": "AB"}), 70..90),
        ("four lines", json!({"text": "AB\nBA\nAB\nBA"}), 55..90),
        (
            "a speaker above",
            json!({"text": "AB\nBA", "speaker": "A"}),
            10..45,
        ),
    ];
    for (name, mut cue, place) in cases {
        cue["start"] = json!(0);
        cue["end"] = json!(1);
        let spec = json!({"canvas": canvas(), "body": {"type": "stack", "duration": 1,
            "children": [{"type": "color", "color": "#ffffff"},
                {"type": "captions", "style": "bar-bottom", "color": "#ff0000", "cues": [cue],
                 "speakers": {"A": {"position": {"x": 0.5, "y": 0.3}}}}]}});
        let picture = &stills.of(&spec, &[SECOND / 2])[0];
        let rows = picture.pixels.chunks(160 * 4).zip(0_i32..);
        let mut lines = 0;
        for (row, y) in rows {
            let is_red = |pixel: &[u8]| pixel[0] > pixel[2].saturating_add(60);
            let (has_text, has_bar) = (row.chunks(4).any(is_red), row[1] < 200);
            assert!(has_bar || !has_text, "{name}: text off the bar at {y}");
            assert!(place.contains(&y) || !has_bar, "{name}: a bar at {y}");
            lines += i32::from(has_text);
        }
        assert!(lines > 3, "{name}: {lines} rows of text");
    }
}

#[test]
fn a_boxed_video_with_a_width_alone_is_drawn_in_its_shape() {
    let mut stills = Stills::new("shape");
    let mut drawn = |sides: Value| {
        let spec = json!({"canvas": canvas(), "duration": 1, "body": {
            "type": "box", "flex_direction": "column", "background": "#204060",
            "children": [{"box": sides,
                "node": {"type": "media", "path": "h264-bt709-copy.mp4", "fit": "fill"}}]}});
        stills.of(&spec, &[SECOND / 2]).remove(0)
    };
    let given = drawn(json!({"width": "80px", "height": "60px"}));
    let followed = drawn(json!({"width": "80px"}));
    assert_eq!(given.apart(&followed), 0);
    let background = drawn(json!({"width": "80px", "height": "1px"}));
    assert!(given.apart(&background) > 30);
}
