use super::*;

#[test]
fn a_shifted_clip_read_is_the_picture_of_a_media_node_at_that_time() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("time-offset");
    let shift = 2 * alpha2_time::TICKS_PER_SECOND / 30;
    let end = 24 * alpha2_time::TICKS_PER_SECOND / 30;
    let assets = HashMap::from([("video-source".to_owned(), corpus("h264-long-gop.mp4"))]);
    let export = |name: &str, nodes: Value, shown: &str| {
        let mut project: Value = serde_json::from_str(include_str!(
            "../../../../tests/cases/host-video-export-project.json"
        ))
        .expect("video export project");
        project["settings"]["width"] = json!(128);
        project["settings"]["height"] = json!(96);
        project["compositions"] = json!([{ "id": "look", "nodes": nodes, "output": shown }]);
        let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
        clip["timeline_range"] = json!({ "start": 0, "end": end });
        clip["source_range"] = json!({ "start": shift, "end": end + shift });
        clip["composition"] = json!({ "id": "look" });
        let output = directory.join(format!("{name}.mp4"));
        let mut host = create_host(VideoDecodePolicy::Software).expect("host");
        host.export(
            crate::tests::request_project(&project),
            &crate::tests::locations(&assets),
            &HashMap::new(),
            Vec::new(),
            shift,
            end,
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
            &output,
            &mut |_| Ok(()),
        )
        .expect("export");
        output
    };
    let clip = json!({ "id": "clip", "op": { "type": "clip" } });
    let earlier = json!({ "id": "earlier", "op": { "type": "time_offset", "input": "clip", "offset": -shift } });
    let media = |id: &str, start: i64| json!({ "id": id, "op": { "type": "media", "source_id": "video-source", "start": start } });
    let both = |under: &str, over: &str| {
        json!({ "id": "both", "op": { "type": "merge", "layers": [
            { "input": under },
            { "input": over, "opacity": { "mode": "constant", "value": 0.5 } } ] } })
    };

    let shifted = export("shifted", json!([clip, earlier]), "earlier");
    let read = export("read", json!([media("earlier", 0)]), "earlier");
    assert_eq!(decoded_planes(&shifted).len(), 22);
    assert_eq!(decoded_planes(&shifted), decoded_planes(&read));
    assert_eq!(sha256_hex(&shifted), sha256_hex(&read));

    let echo = export(
        "echo",
        json!([clip, earlier, both("clip", "earlier")]),
        "both",
    );
    let reads = export(
        "reads",
        json!([
            media("clip", shift),
            media("earlier", 0),
            both("clip", "earlier")
        ]),
        "both",
    );
    assert_eq!(decoded_planes(&echo), decoded_planes(&reads));
    assert_eq!(sha256_hex(&echo), sha256_hex(&reads));
    assert_ne!(sha256_hex(&echo), sha256_hex(&shifted));
    std::fs::remove_dir_all(&directory).ok();
}
