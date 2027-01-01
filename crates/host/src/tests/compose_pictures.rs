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
    for extra in [
        json!({"trim_end": 1.25}),
        json!({"trim_end": 1.25, "reverse": true}),
        json!({"trim_end": 1.25, "when_short": "blank"}),
        json!({"trim_start": 0.5, "trim_end": 2, "speed": 1.2, "fit": "cover"}),
        json!({"trim_end": 1.5, "zoom": {"from": 1, "to": 2}, "blur": 0.02}),
        json!({"trim_end": 1.25, "enter": {"type": "slide", "duration": 2},
            "motion_blur": true, "opacity": 0.5, "inset": 10}),
    ] {
        let mut part = json!({"type": "media", "path": "h264-bt709-copy.mp4", "duration": 2});
        for (key, value) in extra.as_object().expect("fields") {
            part[key] = value.clone();
        }
        let (mut joined, assets) = compiled(&sequence(json!([part, still])));
        let track = &mut joined["timeline"]["tracks"][0];
        assert_eq!(track["transitions"].as_array().map(Vec::len), Some(1));
        track["transitions"] = json!([]);
        let clips = track["clips"].as_array_mut().expect("clips");
        clips.pop();
        let composed = |clip: &&Value| clip["timeline_range"]["start"] == SECOND;
        assert!(clips.iter().any(|clip| composed(&clip)), "{extra}");
        let times = (4..8).map(|step| step * SECOND / 4).collect::<Vec<_>>();
        let side = stills.of_project(&joined, &assets, &times);
        let alone = stills.of(&sequence(json!([part])), &times);
        for (index, time) in times.iter().enumerate() {
            assert!(side[index].apart(&alone[index]) <= 1, "{extra} at {time}");
        }
    }
}
