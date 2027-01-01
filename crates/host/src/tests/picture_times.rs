use super::*;

#[derive(Clone, Copy)]
struct IndexLuma {
    base: i64,
    step: i64,
}

impl IndexLuma {
    fn index(self, luma: &[u8]) -> i64 {
        let middle = i64::from(luma[64 * 24 + 32]);
        (middle - self.base + self.step / 2).div_euclid(self.step)
    }
}

fn one_clip(rate: (u32, u32), source: (i64, i64)) -> Value {
    json!({
        "schema_version": 1, "id": "pictures", "name": "Pictures",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": rate.0, "den": rate.1}, "sample_rate": 48000},
        "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
            "id": "clip", "source_id": "video",
            "timeline_range": {"start": 0, "end": source.1 - source.0},
            "source_range": {"start": source.0, "end": source.1}
        }]}]}
    })
}

fn exported_indices(
    host: &mut Host,
    input: &Path,
    rate: (u32, u32),
    source: (i64, i64),
    luma: IndexLuma,
) -> Vec<i64> {
    let directory = scratch_directory("picture-times");
    let output = directory.join("out.mp4");
    let request = json!({
        "protocolVersion": 2, "requestId": "pictures", "operation": "export",
        "project": one_clip(rate, source),
        "assets": {"video": input},
        "startTicks": 0, "endTicks": source.1 - source.0,
        "frameRate": {"num": rate.0, "den": rate.1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "output": output
    });
    host.handle(
        parse_request(&request.to_string()).expect("request"),
        &mut |_| Ok(()),
    )
    .unwrap_or_else(|error| panic!("{}: {error:?}", input.display()));
    decoded_luma(&output)
        .iter()
        .map(|picture| luma.index(picture))
        .collect()
}

const B_FRAMES_LUMA: IndexLuma = IndexLuma { base: 16, step: 14 };

#[test]
fn an_avi_with_b_frames_exports_to_its_end() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    for name in [
        "mpeg4-b-frames.avi",
        "mpeg2video-b-frames.avi",
        "h264-b-frames.avi",
    ] {
        assert_eq!(
            exported_indices(
                &mut host,
                &corpus(name),
                (30, 1),
                (0, 60_000),
                B_FRAMES_LUMA
            ),
            (0..15).collect::<Vec<_>>(),
            "{name}"
        );
    }
}

fn shown_from(rate: (u32, u32), start: i64, frames: i64) -> Vec<i64> {
    let source = alpha2_time::FrameRate::new(rate.0, rate.1).expect("rate");
    (0..frames)
        .map(|frame| {
            let time = MediaTime::from_ticks(start + frame * 4_000 + 1);
            source.frame_at_or_before(time).expect("a frame")
        })
        .collect()
}

const ROUNDED_LUMA: IndexLuma = IndexLuma { base: 16, step: 3 };

#[test]
fn a_clip_of_rounded_times_neither_doubles_nor_drops_a_picture() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    for (name, rate) in [
        ("frame-rounding-30-gop32.mkv", (30, 1)),
        ("frame-rounding-2997.mkv", (30_000, 1_001)),
        ("frame-rounding-2997-remux.mp4", (30_000, 1_001)),
    ] {
        for start in [0, 1, 60, 120, 20_060, 39_960, 40_000] {
            let shown = exported_indices(
                &mut host,
                &corpus(name),
                (30, 1),
                (start, start + 45 * 4_000),
                ROUNDED_LUMA,
            );
            assert_eq!(shown, shown_from(rate, start, 45), "{name} from {start}");
        }
    }
}

#[test]
fn a_still_at_the_start_of_an_edit_shows_the_picture_on_screen_there() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("edit-stills");
    let mut still = |name: &str, time: i64| {
        let output = directory.join(format!("{name}-{time}.png"));
        let request = json!({
            "protocolVersion": 2, "requestId": "still", "operation": "still",
            "project": one_clip((30, 1), (0, 120_000)),
            "assets": {"video": corpus(name)},
            "stills": [{"time": time, "output": output}]
        });
        host.handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        super::stills::read_png(&output).1
    };
    for (time, picture) in [(0, 15), (4_000, 16), (8_000, 17)] {
        assert!(
            still("h264-edit-mid-picture.mp4", time)
                == still("h264-bt709-copy.mp4", picture * 4_000),
            "{time} does not show picture {picture}"
        );
    }
}

fn with_sound(rate: (u32, u32), end: i64) -> Value {
    let mut project = one_clip(rate, (0, end));
    project["sources"]
        .as_array_mut()
        .expect("sources")
        .push(json!({"id": "tone", "locator": "fixture://tone", "kind": "audio"}));
    let span = json!({"start": 0, "end": end});
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(json!({"id": "a", "name": "A", "kind": "audio", "clips": [{
            "id": "sound", "source_id": "tone", "timeline_range": span, "source_range": span
        }]}));
    project
}

#[test]
fn an_export_with_sound_is_as_long_as_its_pictures() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("export-lengths");
    let input = corpus("h264-bt709-copy.mp4");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    for (file, rate, frames, length) in [
        ("ntsc.mp4", (30_000, 1_001), 8, 32_032),
        ("whole.mkv", (30, 1), 37, 148_000),
        ("ntsc.mkv", (30_000, 1_001), 37, 148_148),
        ("whole.webm", (30, 1), 37, 148_000),
    ] {
        let output = directory.join(file);
        let webm = file.ends_with("webm");
        let request = json!({
            "protocolVersion": 2, "requestId": "length", "operation": "export",
            "project": with_sound(rate, length),
            "assets": {"video": input, "tone": input},
            "startTicks": 0, "endTicks": length,
            "frameRate": {"num": rate.0, "den": rate.1},
            "videoCodec": if webm { "vp9" } else { "mpeg4-part2" },
            "audioCodec": if webm { "opus" } else { "aac" },
            "output": output
        });
        host.handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .unwrap_or_else(|error| panic!("{file}: {error:?}"));
        assert_eq!(decoded_luma(&output).len(), frames, "{file}");
        let facts =
            alpha2_native::file_facts(&output, false, &CancelToken::default()).expect("facts");
        let length = MediaTime::from_ticks(length);
        assert_eq!(facts.end, Some(length), "{file}");
        assert_eq!(facts.video_end, Some(length), "{file}");
        let phone = alpha2_host_media::probe::probe_file(&output, false, &CancelToken::default())
            .expect("probed");
        assert_eq!(phone.fingerprint.duration_ticks, Some(length), "{file}");
    }
}
