//! The packed faces plugin follows the faces of a panned photograph alike as wasm and native.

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

fn faces(policy: &Policy) -> (DataSet, DataSet) {
    let manifest = parse_manifest(
        &std::fs::read_to_string(packed("faces").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest");
    let params = json!({});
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
        "outputs": { "faces": "faces", "presence": "faces-presence" }
    }))
    .expect("request");
    let session = ExtractSession::new(&project(), &manifest.descriptor, request).expect("session");
    let mut sets = drive(session, &mut plugin, &mut Panned::open()).expect("run");
    let presence = sets.pop().expect("presence");
    let points = sets.pop().expect("faces");
    (points, presence)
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
fn the_faces_plugin_follows_the_same_faces_alike_as_wasm_and_native() {
    let [wasm, native] = [
        Policy::default(),
        Policy {
            allow_native: true,
            ..Policy::default()
        },
    ]
    .map(|policy| faces(&policy));
    for (from_wasm, from_native) in [(&wasm.0, &native.0), (&wasm.1, &native.1)] {
        let (times, values) = samples(from_wasm);
        let (native_times, native_values) = samples(from_native);
        assert_eq!(times, native_times);
        assert_eq!(values.len(), native_values.len());
        for (index, (a, b)) in values.iter().zip(&native_values).enumerate() {
            assert!(
                (a - b).abs() <= ROUNDING,
                "value {index}: wasm {a}, native {b}"
            );
        }
    }
    let (times, presence) = samples(&wasm.1);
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
}
