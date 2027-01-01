use super::*;
use crate::api::NoResources;

fn corpus(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/extensions")
            .join(name),
    )
    .expect("corpus file")
}

fn moving() -> Value {
    serde_json::from_slice(&corpus("moving.json")).expect("moving.json")
}

/// Returns the frame's pixels, pixels composited, and layers allocated.
fn rasterize(
    document: &Value,
    fit: (u32, u32),
    index: usize,
    whole: bool,
) -> (Vec<u8>, u64, usize) {
    let mut source = LottieSource::open(
        &serde_json::to_vec(document).expect("json"),
        &ProviderSource::Lottie { animation: None },
        &NoResources,
    )
    .expect("open");
    let (width, height) = fitted(source.report.width, source.report.height, fit);
    let mut pixels = vec![0; width as usize * height as usize * 4];
    #[allow(clippy::cast_precision_loss)]
    let frame = source.composition.frames.start + index as f64;
    let (images, fades) = (&source.images, &source.fades);
    let mut sink = SkiaSink::new(&mut pixels, width, height, images, fades, frame).expect("sink");
    sink.whole = whole;
    let transform = Affine::scale_non_uniform(
        f64::from(width) / f64::from(source.report.width),
        f64::from(height) / f64::from(source.report.height),
    );
    source
        .renderer
        .append(&source.composition, frame, transform, 1.0, &mut sink);
    let (composited, allocated) = (sink.composited, sink.allocated);
    sink.finish();
    (pixels, composited, allocated)
}

fn fading(copies: u32) -> Value {
    let mut json = moving();
    let items = json["layers"][0]["shapes"][0]["it"]
        .as_array_mut()
        .expect("items");
    let transform = items.pop().expect("transform");
    items.push(serde_json::json!({
        "ty": "rp", "c": {"a": 0, "k": copies}, "o": {"a": 0, "k": 0}, "m": 1,
        "tr": {"ty": "tr", "p": {"a": 0, "k": [0.1, 0]}, "a": {"a": 0, "k": [0, 0]},
               "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0},
               "so": {"a": 0, "k": 100}, "eo": {"a": 0, "k": 50}}
    }));
    items.push(transform);
    json
}

fn layered() -> Vec<Value> {
    let mut json = moving();
    let mut layer = json["layers"][0].clone();
    layer["masksProperties"] = serde_json::json!([{
        "mode": "a", "inv": false, "o": {"a": 0, "k": 100}, "x": {"a": 0, "k": 0},
        "pt": {"a": 0, "k": {"c": true, "v": [[-5, -7], [9, -3], [6, 8], [-8, 5]],
               "i": [[0, 0], [2, 1], [0, 0], [0, 0]], "o": [[0, 0], [0, 0], [1, 3], [0, 0]]}}
    }]);
    layer["ks"]["o"] = serde_json::json!({"a": 0, "k": 63});
    layer["shapes"][0]["it"]
        .as_array_mut()
        .expect("items")
        .insert(
            1,
            serde_json::json!({
                "ty": "st", "c": {"a": 0, "k": [0, 1, 0, 1]}, "o": {"a": 0, "k": 100},
                "w": {"a": 0, "k": 3}, "lc": 2, "lj": 1, "ml": 10
            }),
        );
    let mut matte = layer.clone();
    matte["td"] = serde_json::json!(1);
    matte["ind"] = serde_json::json!(7);
    matte["ks"]["r"] = serde_json::json!({"a": 0, "k": 33});
    let mut matted = json["layers"][0].clone();
    matted["tt"] = serde_json::json!(2);
    matted["ks"]["s"] = serde_json::json!({"a": 0, "k": [170, 130, 100]});
    json["layers"] = serde_json::json!([layer, matte, matted]);
    let mut cases: Vec<Value> =
        serde_json::from_slice(&corpus("normalize-cases.json")).expect("cases");
    cases.retain(|case| case["outcome"] == "opens");
    let mut documents = cases
        .into_iter()
        .map(|case| case["animation"].clone())
        .collect::<Vec<_>>();
    documents.extend([
        moving(),
        serde_json::from_slice(&corpus("unsupported.json")).expect("unsupported.json"),
        json,
        fading(12),
    ]);
    documents
}

#[test]
fn bounded_compositing_draws_what_whole_compositing_draws() {
    for (number, document) in layered().iter().enumerate() {
        for fit in [(0, 0), (256, 256), (37, 29), (333, 251)] {
            for index in [0, 9] {
                let (bounded, ..) = rasterize(document, fit, index, false);
                let (whole, ..) = rasterize(document, fit, index, true);
                assert!(
                    bounded == whole,
                    "document {number} at {fit:?}, frame {index}"
                );
            }
        }
    }
}

#[test]
fn a_layer_costs_what_it_covers_not_the_frame() {
    let canvas = 640_u64 * 480;
    // The clip to the animation's own canvas, every frame, is no layer.
    let (_, composited, allocated) = rasterize(&moving(), (640, 480), 0, false);
    assert_eq!((composited, allocated), (0, 0));
    let (_, composited, allocated) = rasterize(&moving(), (640, 480), 0, true);
    assert_eq!((composited, allocated), (canvas, 1));
    // The 59 translucent copies are layers that each composite only their box and share one
    // allocation.
    let (_, composited, allocated) = rasterize(&fading(60), (640, 480), 0, false);
    assert!(composited < 59 * 170 * 170, "{composited}");
    assert_eq!(allocated, 1);
    let (_, composited, allocated) = rasterize(&fading(60), (640, 480), 0, true);
    assert_eq!((composited, allocated), (60 * canvas, 60));
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn a_covering_clip_rasterizes_to_full_coverage() {
    for (width, height, rect, transform) in [
        (64, 48, (0.0, 0.0, 64.0, 48.0), Transform::identity()),
        (
            37,
            29,
            (0.0, 0.0, 64.0, 48.0),
            Transform::from_scale(37.0 / 64.0, 29.0 / 48.0),
        ),
        (
            1920,
            1080,
            (0.0, 0.0, 512.0, 288.0),
            Transform::from_scale(3.75, 3.75),
        ),
        (
            333,
            251,
            (-10.0, -3.5, 400.0, 300.0),
            Transform::from_row(1.0, 0.0, 0.0, 1.0, 0.25, -0.75),
        ),
    ] {
        let path = PathBuilder::from_rect(
            tiny_skia::Rect::from_ltrb(rect.0, rect.1, rect.2, rect.3).expect("rect"),
        );
        let bounds = path.clone().transform(transform).expect("path").bounds();
        assert!(bounds.left() <= 0.0 && bounds.top() <= 0.0);
        assert!(bounds.right() >= width as f32 && bounds.bottom() >= height as f32);
        let mut mask = Mask::new(width, height).expect("mask");
        mask.fill_path(&path, FillRule::Winding, true, transform);
        assert!(
            mask.data().iter().all(|coverage| *coverage == 255),
            "{width}x{height}"
        );
    }
}

fn package_with_a_decoy_end_record(files: u32) -> Vec<u8> {
    const DECOY: usize = 56;
    let mut bytes = vec![0_u8; DECOY];
    bytes.extend_from_slice(b"PK\x03\x04");
    bytes.resize(DECOY + 30, 0);
    let directory = bytes.len();
    for index in 0..files {
        let name = format!("f{index:07}");
        bytes.extend_from_slice(b"PK\x01\x02");
        bytes.extend_from_slice(&20_u16.to_le_bytes());
        bytes.extend_from_slice(&20_u16.to_le_bytes());
        bytes.extend_from_slice(&[0; 20]);
        bytes.extend_from_slice(&u16::try_from(name.len()).expect("short").to_le_bytes());
        bytes.extend_from_slice(&[0; 16]);
        bytes.extend_from_slice(name.as_bytes());
    }
    let directory_size = (bytes.len() - directory) as u64;
    let end64 = |bytes: &mut Vec<u8>, files: u64, size: u64, offset: u64| {
        bytes.extend_from_slice(b"PK\x06\x06");
        bytes.extend_from_slice(&44_u64.to_le_bytes());
        bytes.extend_from_slice(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&files.to_le_bytes());
        bytes.extend_from_slice(&files.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
    };
    let decoy = bytes.len() as u64;
    end64(&mut bytes, 1, 54, 0);
    end64(
        &mut bytes,
        u64::from(files),
        directory_size,
        (directory - DECOY) as u64,
    );
    bytes.extend_from_slice(b"PK\x06\x07\0\0\0\0");
    bytes.extend_from_slice(&decoy.to_le_bytes());
    bytes.extend_from_slice(&1_u32.to_le_bytes());
    bytes.extend_from_slice(
        b"PK\x05\x06\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\0\0",
    );
    bytes
}

#[test]
fn the_directory_guard_counts_the_files_the_zip_reader_indexes() {
    let files = 20_000;
    let bytes = package_with_a_decoy_end_record(files);
    let indexed =
        zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice())).map(|archive| archive.len());
    let guard = check_directory(&bytes);
    let read = Package::read(&bytes).map(|_| ());
    assert!(
        matches!(guard, Err(ExtensionError::Budget(_))),
        "{} bytes: guard {guard:?}, the ZIP reader indexes {indexed:?}, then {read:?}",
        bytes.len()
    );
}

fn zip64_end(locator: u64, files: u16, size: u32, offset: u32) -> Vec<u8> {
    let mut bytes = b"PK\x06\x07\0\0\0\0".to_vec();
    bytes.extend_from_slice(&locator.to_le_bytes());
    bytes.extend_from_slice(&1_u32.to_le_bytes());
    bytes.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    bytes.extend_from_slice(&files.to_le_bytes());
    bytes.extend_from_slice(&files.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.extend_from_slice(&offset.to_le_bytes());
    bytes.extend_from_slice(&0_u16.to_le_bytes());
    bytes
}

fn zip64_record(files: u64, size: u64, offset: u64) -> Vec<u8> {
    let mut bytes = b"PK\x06\x06".to_vec();
    bytes.extend_from_slice(&44_u64.to_le_bytes());
    bytes.extend_from_slice(&[45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend_from_slice(&files.to_le_bytes());
    bytes.extend_from_slice(&files.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.extend_from_slice(&offset.to_le_bytes());
    bytes
}

#[test]
fn many_zip64_locators_are_checked_in_one_pass() {
    let checked = |locators: usize| {
        let mut bytes = vec![0_u8; 8 << 20];
        for _ in 0..locators {
            bytes.extend_from_slice(&zip64_end(0, u16::MAX, 0, 0));
        }
        let start = std::time::Instant::now();
        let result = check_directory(&bytes);
        (result, start.elapsed())
    };
    let (one, single) = checked(1);
    assert!(one.is_ok(), "{one:?}");
    let (many, all) = checked(1_500);
    assert!(many.is_ok(), "{many:?}");
    assert!(
        all < single * 10 + std::time::Duration::from_millis(50),
        "1,500 locators checked in {all:?} against {single:?} for one"
    );
}

#[test]
fn an_end_record_at_the_edge_of_the_search_window_is_checked() {
    let mut bytes = vec![0_u8; 1 << 16];
    bytes.extend_from_slice(b"PK\x05\x06\0\0\0\0\xd0\x07\xd0\x07\0\0\0\0\0\0\0\0\xff\xff");
    bytes.extend(std::iter::repeat_n(0, 65_550));
    assert_eq!(bytes.len() - (1 << 16), 65_572);
    assert!(
        matches!(check_directory(&bytes), Err(ExtensionError::Budget(message)) if message.contains("files")),
        "{:?}",
        check_directory(&bytes)
    );
}

#[test]
fn an_end_record_whose_directory_size_is_unknown_reads_its_zip64_record() {
    let mut bytes = vec![0_u8; 64];
    let record = bytes.len() as u64;
    bytes.extend_from_slice(&zip64_record(2_000, 100, 0));
    bytes.extend_from_slice(&zip64_end(record, 1, u32::MAX, 0));
    assert!(
        matches!(check_directory(&bytes), Err(ExtensionError::Budget(message)) if message.contains("files")),
        "{:?}",
        check_directory(&bytes)
    );
}

#[test]
fn a_package_with_a_zip64_end_record_opens() {
    use std::io::Write as _;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file("manifest.json", options).expect("entry");
    writer
        .write_all(br#"{"version":"2","animations":[{"id":"moving"}]}"#)
        .expect("write");
    writer.start_file("a/moving.json", options).expect("entry");
    writer.write_all(&corpus("moving.json")).expect("write");
    let mut bytes = writer.finish().expect("finish").into_inner();
    let end = bytes.len() - 22;
    assert!(bytes[end..].starts_with(b"PK\x05\x06"));
    let field = |at: usize, size: usize| {
        bytes[at..at + size]
            .iter()
            .rev()
            .fold(0_u64, |value, byte| value << 8 | u64::from(*byte))
    };
    let (files, size, offset) = (field(end + 10, 2), field(end + 12, 4), field(end + 16, 4));
    bytes.truncate(end);
    let record = bytes.len() as u64;
    bytes.extend_from_slice(&zip64_record(files, size, offset));
    bytes.extend_from_slice(&zip64_end(record, u16::MAX, u32::MAX, u32::MAX));
    check_directory(&bytes).expect("checked");
    let package = Package::read(&bytes).map(|_| ());
    assert!(package.is_ok(), "{:?}", package.err());
}
