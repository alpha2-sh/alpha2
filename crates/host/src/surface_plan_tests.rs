use super::*;
use alpha2_model::ClipId;
use alpha2_time::TimeRange;

const LIMITS: SurfaceLimits = SurfaceLimits {
    surfaces: 32,
    bytes: 512 << 20,
};
const HD_PIXELS: u64 = 1920 * 1080;
const UHD_PIXELS: u64 = 3840 * 2160;

struct Layer {
    source: String,
    span: (i64, i64),
    pixels: u64,
    bytes: u64,
    pictures: usize,
    media_time: i64,
}

impl Layer {
    fn hd(source: impl Into<String>, span: (i64, i64)) -> Self {
        Self {
            source: source.into(),
            span,
            pixels: HD_PIXELS,
            bytes: HD_PIXELS * 3 / 2,
            pictures: 1,
            media_time: 0,
        }
    }
}

fn moved(layers: &[Layer]) -> Vec<(String, i64, u64)> {
    let ticks = MediaTime::from_ticks;
    let id = |layer: &Layer| SourceId::new(layer.source.clone()).expect("a source");
    let clip = |index: usize| ClipId::new(format!("c{index}")).expect("a clip");
    let reads = layers
        .iter()
        .enumerate()
        .map(|(index, layer)| SourceRead {
            source_id: id(layer),
            clip_id: clip(index),
            reader: None,
            span: TimeRange::new(ticks(layer.span.0), ticks(layer.span.1)).expect("a span"),
            pictures: layer.pictures,
        })
        .collect::<Vec<_>>();
    let hardware = layers
        .iter()
        .map(|layer| {
            let source = HardwareSource {
                pixels: layer.pixels,
                surface_bytes: layer.bytes,
            };
            (id(layer), source)
        })
        .collect();
    let end = layers.iter().map(|layer| layer.span.1).max().unwrap_or(0);
    let needs = |time: MediaTime| {
        layers
            .iter()
            .enumerate()
            .filter(|(_, layer)| (layer.span.0..layer.span.1).contains(&time.ticks()))
            .map(|(index, layer)| FrameNeed {
                clip_id: clip(index),
                reader: None,
                source_id: id(layer),
                media_time: ticks(layer.media_time),
                following: layer.pictures == 2,
                reduction: 1,
                covers: false,
            })
            .collect()
    };
    past_surface_budget(&reads, hardware, LIMITS, (0..end).map(ticks), needs)
        .into_iter()
        .map(|past| {
            (
                past.source.as_str().to_owned(),
                past.at.ticks(),
                past.surfaces,
            )
        })
        .collect()
}

fn hd_layers(count: usize) -> Vec<Layer> {
    (0..count)
        .map(|index| Layer::hd(format!("v{index:02}"), (0, 10)))
        .collect()
}

#[test]
fn a_frame_past_the_surface_count_moves_one_source() {
    assert_eq!(moved(&hd_layers(32)), []);
    assert_eq!(moved(&hd_layers(33)), [("v00".to_owned(), 0, 33)]);
}

#[test]
fn a_frame_past_the_surface_bytes_moves_one_source() {
    let ten_bit_uhd = |count: usize, holdings: u64| {
        let mut layers = hd_layers(count);
        for layer in &mut layers {
            layer.pixels = UHD_PIXELS;
            layer.bytes = UHD_PIXELS * 3 * holdings;
        }
        moved(&layers).len()
    };
    assert_eq!([21, 22].map(|count| ten_bit_uhd(count, 1)), [0, 1]);
    assert_eq!([10, 11].map(|count| ten_bit_uhd(count, 2)), [0, 1]);
}

#[test]
fn layers_that_follow_each_other_are_not_counted_together() {
    let layers = |second: i64| {
        (0..40)
            .map(|index| {
                let start = if index < 20 { 0 } else { second };
                Layer::hd(format!("v{index:02}"), (start, start + 10))
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(moved(&layers(10)), []);
    let overlapping = moved(&layers(9));
    assert_eq!(overlapping.len(), 8);
    assert!(overlapping.iter().all(|(_, at, _)| *at == 9));
}

#[test]
fn a_mixed_frame_holds_two_pictures() {
    let layers = |mixed: usize| {
        let mut layers = hd_layers(mixed + 1);
        for layer in &mut layers[1..] {
            layer.pictures = 2;
        }
        moved(&layers).len()
    };
    assert_eq!([15, 16].map(layers), [0, 1]);
}

#[test]
fn layers_that_show_one_picture_hold_one_surface() {
    let same = (0..40)
        .map(|_| Layer::hd("shared", (0, 10)))
        .collect::<Vec<_>>();
    assert_eq!(moved(&same), []);
    let mut apart = same;
    for (index, layer) in (0_i64..).zip(&mut apart) {
        layer.media_time = index;
    }
    assert_eq!(moved(&apart), [("shared".to_owned(), 0, 40)]);
}

#[test]
fn the_source_with_the_fewest_pixels_to_decode_moves() {
    let mut layers = hd_layers(33);
    layers[5].span = (0, 3);
    layers[7].pixels = 640 * 360;
    assert_eq!(moved(&layers), [("v07".to_owned(), 0, 33)]);
    layers[7].span = (0, 1_000);
    assert_eq!(moved(&layers), [("v05".to_owned(), 0, 33)]);
}
