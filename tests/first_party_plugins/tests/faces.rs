//! The packed faces plugin follows the faces of a panned photograph, and traces their outlines,
//! alike as wasm and native.

use std::collections::BTreeMap;
use std::path::Path;

use alpha2_engine::extract::{
    Direction, ExtractSession, FrameFrom, Need, SuppliedAudio, SuppliedFrame, Supplier, drive,
};
use alpha2_first_party_plugins::{MANIFEST_SHA256, Packed, packed};
use alpha2_host_core::decode_still;
use alpha2_host_core::plugins::{LoadRequest, Policy, load, parse_manifest};
use alpha2_media::CancelToken;
use alpha2_model::{DataSet, DataValues, Project};
use alpha2_time::MediaTime;
use serde_json::json;

const WIDTH: u32 = 480;
const HEIGHT: u32 = 360;
const FRAMES: i64 = 8;
const FRAME_TICKS: i64 = 12_000;
const PAN_PIXELS_PER_FRAME: i64 = 4;
const SLOTS: usize = 8;
const OUTLINE_POINTS: usize = 36;
/// The plugin's last decimal: tract's wasm and native kernels may round a sum differently.
const ROUNDING: f32 = 1e-4 + 1e-6;

struct Panned {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Panned {
    fn open() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/fixtures/photos/four-faces.jpg");
        let still = decode_still(&std::fs::read(path).expect("photo")).expect("decodes");
        Self {
            width: still.info.width as usize,
            height: still.info.height as usize,
            rgba: still.rgba,
        }
    }

    fn picture(&self, index: i64) -> Vec<u8> {
        let left = index * PAN_PIXELS_PER_FRAME;
        let mut rgba = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
        for y in 0..HEIGHT as usize {
            for x in 0..WIDTH as usize {
                let source = usize::try_from(left).expect("panned right") + x;
                if source < self.width && y < self.height {
                    let at = (y * self.width + source) * 4;
                    rgba.extend_from_slice(&self.rgba[at..at + 4]);
                } else {
                    rgba.extend_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
        rgba
    }
}

impl Supplier for Panned {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        let index = match need {
            Need::SourceFrame {
                from: FrameFrom::Start(time),
                ..
            } => time.ticks() / FRAME_TICKS,
            Need::SourceFrame {
                from: FrameFrom::After(at),
                direction: Direction::Forward,
                ..
            } => at.ticks() / FRAME_TICKS + 1,
            _ => return Err("not a forward source frame".to_owned()),
        };
        Ok((0..FRAMES).contains(&index).then(|| SuppliedFrame {
            pts: MediaTime(index * FRAME_TICKS),
            width: WIDTH,
            height: HEIGHT,
            rgba: self.picture(index),
        }))
    }

    fn audio(&mut self, _need: &Need) -> Result<SuppliedAudio, String> {
        Err("no audio".to_owned())
    }
}

fn project() -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("project")
}

fn outputs(contours: bool) -> serde_json::Value {
    let mut outputs = json!({ "faces": "faces", "presence": "faces-presence" });
    if contours {
        for slot in 0..SLOTS {
            outputs[format!("oval{slot}")] = json!(format!("faces-oval-{slot}"));
        }
    } else {
        outputs["oval0"] = json!("faces-oval-0");
    }
    outputs
}

fn faces(policy: &Policy, contours: bool) -> Vec<DataSet> {
    let manifest = parse_manifest(
        &std::fs::read_to_string(packed("faces").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest");
    let params = json!({ "contours": contours });
    let mut plugin = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: params.as_object().expect("params"),
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut Packed("faces"),
        &CancelToken::default(),
    )
    .expect("plugin loads");
    let request = serde_json::from_value(json!({
        "extractor": "alpha2.faces", "version": 1, "params": params,
        "input": {
            "from": "source", "source_id": "v", "size": WIDTH,
            "range": { "start": 0, "end": FRAMES * FRAME_TICKS },
            "passes": [{ "start": 0, "direction": "forward" }]
        },
        "outputs": outputs(contours)
    }))
    .expect("request");
    let session = ExtractSession::new(&project(), &manifest.descriptor, request).expect("session");
    let mut sets = drive(session, &mut plugin, &mut Panned::open()).expect("run");
    sets.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    sets
}

fn set<'a>(sets: &'a [DataSet], id: &str) -> &'a DataSet {
    sets.iter()
        .find(|set| set.id.as_str() == id)
        .unwrap_or_else(|| panic!("no data set {id}"))
}

fn encloses(outline: &[f32], point: [f32; 2]) -> bool {
    let corners: Vec<[f32; 2]> = outline.chunks(2).map(|p| [p[0], p[1]]).collect();
    let mut inside = false;
    for (index, a) in corners.iter().enumerate() {
        let b = corners[(index + 1) % corners.len()];
        if (a[1] > point[1]) != (b[1] > point[1])
            && point[0] < a[0] + (point[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
        {
            inside = !inside;
        }
    }
    inside
}

fn samples(set: &DataSet) -> (Vec<i64>, Vec<f32>) {
    let (DataValues::Points(samples) | DataValues::Scalars(samples)) = &set.values else {
        panic!("sampled data");
    };
    (
        samples.times.iter().map(|time| time.ticks()).collect(),
        samples
            .values
            .iter()
            .map(|value| value.expect("no value is lost"))
            .collect(),
    )
}

#[test]
fn the_faces_plugin_follows_and_traces_the_same_faces_alike_as_wasm_and_native() {
    let [wasm, native] = [
        Policy::default(),
        Policy {
            allow_native: true,
            ..Policy::default()
        },
    ]
    .map(|policy| faces(&policy, true));
    assert_eq!(wasm.len(), 2 + SLOTS);
    for (from_wasm, from_native) in wasm.iter().zip(&native) {
        assert_eq!(from_wasm.id, from_native.id);
        let (times, values) = samples(from_wasm);
        let (native_times, native_values) = samples(from_native);
        assert_eq!(times, native_times);
        assert_eq!(values.len(), native_values.len());
        for (index, (a, b)) in values.iter().zip(&native_values).enumerate() {
            assert!(
                (a - b).abs() <= ROUNDING,
                "{} value {index}: wasm {a}, native {b}",
                from_wasm.id.as_str()
            );
        }
    }
    let (times, presence) = samples(set(&wasm, "faces-presence"));
    assert_eq!(
        times,
        (0..FRAMES)
            .map(|index| index * FRAME_TICKS)
            .collect::<Vec<_>>()
    );
    let held = |sample: &[f32]| -> Vec<usize> {
        (0..SLOTS).filter(|&slot| sample[slot * 3] > 0.5).collect()
    };
    let first = held(&presence[..SLOTS * 3]);
    assert_eq!(first.len(), 3, "{presence:?}");
    for sample in presence.chunks(SLOTS * 3) {
        assert_eq!(held(sample), first);
    }
    let (_, points) = samples(set(&wasm, "faces"));
    for &slot in &first {
        let (outline_times, outlines) = samples(set(&wasm, &format!("faces-oval-{slot}")));
        assert_eq!(outline_times, times);
        for (frame, outline) in outlines.chunks(OUTLINE_POINTS * 2).enumerate() {
            let at = (frame * SLOTS + slot) * 7 * 2;
            let center = [points[at], points[at + 1]];
            assert!(encloses(outline, center), "slot {slot} at frame {frame}");
        }
    }
}

#[test]
fn without_contours_the_outline_sets_are_empty_and_the_faces_are_the_same() {
    let traced = faces(&Policy::default(), true);
    let plain = faces(&Policy::default(), false);
    assert_eq!(plain.len(), 3);
    for id in ["faces", "faces-presence"] {
        assert_eq!(set(&plain, id).values, set(&traced, id).values, "{id}");
    }
    let (times, values) = samples(set(&plain, "faces-oval-0"));
    assert!(times.is_empty() && values.is_empty());
}
