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
        self.of_project(&compiled["project"], &assets.collect(), times)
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

struct Picture {
    pixels: Vec<u8>,
}

impl Picture {
    fn apart(&self, other: &Self) -> u8 {
        assert_eq!(self.pixels.len(), other.pixels.len());
        let pairs = self.pixels.iter().zip(&other.pixels);
        pairs.map(|(a, b)| a.abs_diff(*b)).max().expect("pixels")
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
