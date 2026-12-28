use super::*;

fn export_indices(
    project: &Value,
    renderer: Option<crate::config::RendererPolicy>,
    output: &Path,
) -> Vec<Vec<u8>> {
    let assets = HashMap::from([("video-source".to_owned(), corpus("frame-index-90fps.mov"))]);
    let mut host = match renderer {
        None => create_host(VideoDecodePolicy::Software),
        Some(renderer) => create_host_with(VideoDecodePolicy::Software, renderer),
    }
    .expect("host");
    host.export(
        crate::tests::request_project(&project),
        &crate::tests::locations(&assets),
        &HashMap::new(),
        Vec::new(),
        0,
        alpha2_time::TICKS_PER_SECOND,
        RateRequest { num: 30, den: 1 },
        false,
        crate::protocol::ResolvedFormat {
            container: alpha2_media::Container::Mp4,
            video: NativeVideoCodec::Mpeg4Part2,
            audio: NativeAudioCodec::Aac,
            pixels: alpha2_media::PixelLayout::YUV420P,
        },
        None,
        VideoQualityRequest::Level(QualityLevel::VeryHigh),
        AudioQualityRequest::Level(QualityLevel::High),
        None,
        output,
        &mut |_| Ok(()),
    )
    .expect("export");
    decoded_luma(output)
}

fn index_of(luma: &[u8], width: usize, columns: std::ops::Range<usize>) -> u64 {
    let picked = luma
        .chunks(width)
        .flat_map(|row| &row[columns.clone()])
        .map(|&value| u64::from(value))
        .collect::<Vec<_>>();
    let pixels = u64::try_from(picked.len()).expect("pixels");
    (picked.iter().sum::<u64>() + 3 * pixels).saturating_sub(16 * pixels) / (6 * pixels)
}

fn project_with(clip_time_map: Option<&Value>, composition: Option<Value>) -> Value {
    let mut project: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
    clip["source_range"]["end"] = json!(40_000);
    if let Some(map) = clip_time_map {
        clip["time_map"] = map.clone();
    }
    if let Some(composition) = composition {
        clip["composition"] = json!({ "id": "panes" });
        project["compositions"] = json!([composition]);
    }
    project
}

fn key(time: i64, source_time: i64, interpolation: &str) -> Value {
    json!({ "time": time, "source_time": source_time, "interpolation": { "type": interpolation } })
}

#[test]
fn two_panes_on_their_own_time_maps_show_what_two_clips_on_those_curves_show() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("media-time-map");
    let falling = json!({ "keyframes": [key(0, 39_999, "linear"), key(120_000, 0, "linear")] });
    let looping = json!({
        "keyframes": [key(0, 4_000, "linear"), key(30_000, 34_000, "linear")],
        "after": "repeat"
    });
    let pane = |id: &str, map: &Value, x: f32| {
        [
            json!({ "id": format!("{id}-read"), "op": {
                "type": "media", "source_id": "video-source", "time_map": map } }),
            json!({ "id": id, "op": { "type": "transform", "input": format!("{id}-read"),
                "transform": {
                    "position": { "mode": "constant", "value": { "x": x, "y": 0.5 } },
                    "scale": { "mode": "constant", "value": { "x": 0.5, "y": 1.0 } } } } }),
        ]
    };
    let [left_read, left] = pane("left", &falling, 0.25);
    let [right_read, right] = pane("right", &looping, 0.75);
    let panes = project_with(
        None,
        Some(json!({ "id": "panes", "nodes": [
            left_read, left, right_read, right,
            { "id": "both", "op": { "type": "merge",
                "layers": [ { "input": "left" }, { "input": "right" } ] } }
        ], "output": "both" })),
    );
    let as_clip = |map: &Value| {
        let mut curve = map.clone();
        curve["type"] = json!("curve");
        project_with(Some(&curve), None)
    };
    for (name, renderer) in [
        ("configured", None),
        ("cpu", Some(crate::config::RendererPolicy::Cpu)),
    ] {
        let shown = export_indices(&panes, renderer, &directory.join(format!("{name}.mp4")));
        let halves = |columns: std::ops::Range<usize>| {
            shown
                .iter()
                .map(|luma| index_of(luma, 64, columns.clone()))
                .collect::<Vec<_>>()
        };
        let whole = |map: &Value, file: &str| {
            export_indices(&as_clip(map), renderer, &directory.join(file))
                .iter()
                .map(|luma| index_of(luma, 64, 0..64))
                .collect::<Vec<_>>()
        };
        let (falls, loops) = (halves(4..28), halves(36..60));
        assert_eq!(falls.len(), 30, "{name}");
        assert_eq!(
            falls,
            whole(&falling, &format!("{name}-falling.mp4")),
            "{name}"
        );
        assert_eq!(
            loops,
            whole(&looping, &format!("{name}-looping.mp4")),
            "{name}"
        );
        assert_ne!(falls, loops, "{name}");
    }
    std::fs::remove_dir_all(&directory).ok();
}
