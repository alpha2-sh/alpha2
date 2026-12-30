use super::*;

#[cfg(feature = "lottie")]
#[test]
fn lottie_animations_are_evaluated_at_their_own_frames() {
    let registry = Registry::with_defaults();
    let file = bytes("moving.json");
    let (provider, report) = registry.probe(&file).expect("claimed").expect("probe");
    assert_eq!(provider, "lottie");
    assert_eq!(
        (report.format, report.width, report.height),
        (Format::Lottie, 64, 48)
    );
    assert_eq!(
        report.timing,
        Timing::Rate {
            rate: FrameRate::new(10, 1).expect("rate"),
            frames: 10
        }
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let mut source = registry
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(file),
            Arc::new(NoResources),
        )
        .expect("open");
    // Frame 0: the red box is centred at x = 16.
    let first = source.render(ms(0), (0, 0)).expect("frame");
    assert_eq!((first.width, first.height, first.index), (64, 48, 0));
    assert_eq!(pixel(&first, 16, 24), [255, 0, 0, 255]);
    assert_eq!(pixel(&first, 44, 24), [0, 0, 0, 0]);
    // 0.95 s is frame 9: the box has moved to x = 16 + 32 * 0.9 = 44.8.
    let late = source.render(ms(950), (0, 0)).expect("frame");
    assert_eq!((late.index, late.start, late.end), (9, ms(900), None));
    assert_eq!(pixel(&late, 44, 24), [255, 0, 0, 255]);
    assert_eq!(pixel(&late, 16, 24), [0, 0, 0, 0]);
    // Vector: rasterized to fit, keeping its 4:3 shape.
    let big = source.render(ms(0), (256, 256)).expect("frame");
    assert_eq!((big.width, big.height), (256, 192));
    assert_eq!(pixel(&big, 64, 96), [255, 0, 0, 255]);
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_source_reports_its_composition_as_held() {
    let file = bytes("moving.json");
    let source = Registry::with_defaults()
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(Arc::clone(&file)),
            Arc::new(NoResources),
        )
        .expect("open");
    let held = source.resident_bytes();
    assert!((2_000..10_000).contains(&held), "{held}");
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_reports_more_for_more_values() {
    let held = |vertices: usize| {
        Registry::with_defaults()
            .open(
                &ProviderSource::Lottie { animation: None },
                Some(Arc::from(super::hostile::lottie_dense_path(vertices, &[]))),
                Arc::new(NoResources),
            )
            .expect("opens")
            .resident_bytes()
    };
    assert!(held(1) < 10_000);
    assert_eq!(held(16_667) - held(1), 16_666 * 6 * 8);
}

#[cfg(feature = "lottie")]
#[test]
fn lottie_features_the_backend_leaves_out_are_reported_and_what_stops_it_refused() {
    let registry = Registry::with_defaults();
    let (_, report) = registry
        .probe(&bytes("unsupported.json"))
        .expect("claimed")
        .expect("probe");
    let features = report
        .diagnostics
        .iter()
        .map(|diagnostic| match diagnostic {
            Diagnostic::UnsupportedFeature {
                feature,
                path,
                count,
            } => (feature.as_str(), path.as_str(), *count),
            other => panic!("{other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        features,
        [
            ("layer effects", "/layers/1", 1),
            ("text layers", "/layers/0", 1)
        ]
    );
    let mut source = registry
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(bytes("unsupported.json")),
            Arc::new(NoResources),
        )
        .expect("open");
    assert_eq!(source.report().diagnostics, report.diagnostics);
    assert_eq!(
        pixel(&source.render(ms(0), (0, 0)).expect("frame"), 32, 24),
        [0, 0, 255, 255]
    );
    assert!(matches!(
        registry.probe(&bytes("split.json")),
        Some(Err(ExtensionError::Unsupported(message))) if message.contains("split positions")
    ));
}

#[cfg(feature = "lottie")]
#[test]
fn lottie_velato_cannot_read_safely_is_rewritten_or_refused_before_it_reads_it() {
    // Each would panic velato, recurse or expand without bound, or reject the whole document.
    let cases: Vec<serde_json::Value> =
        serde_json::from_slice(&bytes("normalize-cases.json")).expect("cases");
    let registry = Registry::with_defaults();
    for case in &cases {
        let name = case["name"].as_str().expect("name");
        let file: Arc<[u8]> = serde_json::to_vec(&case["animation"])
            .expect("animation")
            .into();
        let probed = registry.probe(&file).expect("claimed");
        let opened = registry.open(
            &ProviderSource::Lottie { animation: None },
            Some(file),
            Arc::new(NoResources),
        );
        let message = case["message"].as_str().unwrap_or_default();
        let refused = |error: &ExtensionError| match (case["outcome"].as_str(), error) {
            (Some("unsupported"), ExtensionError::Unsupported(text))
            | (Some("malformed"), ExtensionError::Malformed(text))
            | (Some("budget"), ExtensionError::Budget(text)) => text.contains(message),
            _ => false,
        };
        match (case["outcome"].as_str(), probed, opened) {
            (Some("opens"), Ok((_, report)), Ok(mut source)) => {
                let frame = source.render(ms(0), (0, 0)).expect(name);
                assert_eq!(pixel(&frame, 32, 24), [255, 0, 0, 255], "{name}");
                if let Some(expected) = case.get("diagnostics") {
                    let found = report
                        .diagnostics
                        .iter()
                        .map(|diagnostic| match diagnostic {
                            Diagnostic::UnsupportedFeature {
                                feature,
                                path,
                                count,
                            } => serde_json::json!([feature, path, count]),
                            other => panic!("{name}: {other:?}"),
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(&serde_json::Value::from(found), expected, "{name}");
                }
            }
            (_, Err(probe), Err(open)) => assert!(
                refused(&probe) && refused(&open),
                "{name}: probe {probe}, open {open}"
            ),
            (_, probe, open) => panic!("{name}: probe {:?}, open {:?}", probe.err(), open.err()),
        }
    }
}

#[cfg(feature = "lottie")]
/// A package whose animation is padded by `megabytes` MB, with `others` empty files and the
/// animation's uncompressed size rewritten to `declared`.
fn package_with_padding(megabytes: usize, others: usize, declared: Option<u32>) -> Vec<u8> {
    use std::io::Write as _;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(megabytes >= 4_096);
    writer.start_file("manifest.json", options).expect("entry");
    writer
        .write_all(br#"{"version":"2","animations":[{"id":"moving"}]}"#)
        .expect("write");
    writer.start_file("a/moving.json", options).expect("entry");
    writer.write_all(&bytes("moving.json")).expect("write");
    let spaces = vec![b' '; 1 << 20];
    for _ in 0..megabytes {
        writer.write_all(&spaces).expect("write");
    }
    for index in 0..others {
        writer
            .start_file(format!("i/other{index}.bin"), options)
            .expect("entry");
    }
    let mut package = writer.finish().expect("finish").into_inner();
    if let Some(declared) = declared {
        // Rewrite the size in both the local header and the central directory entry.
        let named = |package: &[u8], at: usize, length_at: usize, name_at: usize| {
            let length = usize::from(u16::from_le_bytes([
                package[at + length_at],
                package[at + length_at + 1],
            ]));
            &package[at + name_at..at + name_at + length] == b"a/moving.json"
        };
        let mut at = 0;
        while at + 4 <= package.len() {
            let (size_at, length_at, name_at) = match &package[at..at + 4] {
                b"PK\x03\x04" => (22, 26, 30),
                b"PK\x01\x02" => (24, 28, 46),
                _ => {
                    at += 1;
                    continue;
                }
            };
            if named(&package, at, length_at, name_at) {
                package[at + size_at..at + size_at + 4].copy_from_slice(&declared.to_le_bytes());
            }
            at += 4;
        }
    }
    package
}

#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_is_held_to_the_bytes_it_unpacks_not_the_sizes_it_declares() {
    let registry = Registry::with_defaults();
    let lottie = ProviderSource::Lottie { animation: None };
    let small: Arc<[u8]> = package_with_padding(1, 0, None).into();
    assert!(registry.probe(&small).expect("claimed").is_ok());
    // Refused before unpacking when the size is declared, and while unpacking otherwise.
    for megabytes in [17, 300] {
        let bomb: Arc<[u8]> = package_with_padding(megabytes, 0, None).into();
        assert!(bomb.len() < 1 << 20, "{}", bomb.len());
        assert!(
            matches!(
                registry.probe(&bomb),
                Some(Err(ExtensionError::Budget(message)))
                    if message.contains("a/moving.json")
            ),
            "{megabytes} MB"
        );
        assert!(matches!(
            registry.open(&lottie, Some(bomb), Arc::new(NoResources)),
            Err(ExtensionError::Budget(_))
        ));
        let lying: Arc<[u8]> = package_with_padding(megabytes, 0, Some(0)).into();
        assert!(
            matches!(
                registry.probe(&lying),
                Some(Err(ExtensionError::Malformed(message)))
                    if message.contains("declared uncompressed size")
            ),
            "{megabytes} MB, declared 0"
        );
        assert!(matches!(
            registry.open(&lottie, Some(lying), Arc::new(NoResources)),
            Err(ExtensionError::Malformed(_))
        ));
    }
    let one: Arc<[u8]> = package_with_padding(257, 0, Some(1)).into();
    assert!(matches!(
        registry.probe(&one),
        Some(Err(ExtensionError::Malformed(_)))
    ));
    let many: Arc<[u8]> = package_with_padding(0, 1_100, None).into();
    assert!(matches!(
        registry.probe(&many),
        Some(Err(ExtensionError::Budget(message))) if message.contains("files")
    ));
}

/// The file count comes from the end record before the directory is read; a trailing comment is
/// allowed.
#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_is_counted_from_its_end_record() {
    let registry = Registry::with_defaults();
    let mut package = package_of(&[("moving", "moving.json")]).to_vec();
    // The record ends with its comment's length, then the comment.
    let comment = b"written by a packager that leaves a note";
    let end = package.len() - 2;
    package[end..].copy_from_slice(&u16::try_from(comment.len()).expect("short").to_le_bytes());
    package.extend_from_slice(comment);
    let (_, report) = registry
        .probe(&package)
        .expect("claimed")
        .expect("a package with a comment opens");
    assert_eq!(report.item.as_deref(), Some("moving"));
    // The same record claiming 2,000 files.
    let at = package.len() - comment.len() - 22;
    package[at + 8..at + 12].copy_from_slice(&[0xd0, 0x07, 0xd0, 0x07]);
    assert!(matches!(
        registry.probe(&package),
        Some(Err(ExtensionError::Budget(message))) if message.contains("1024 files")
    ));
    // No record at all.
    package.truncate(at);
    assert!(matches!(
        registry.probe(&package),
        Some(Err(ExtensionError::Malformed(message))) if message.contains("end of central directory")
    ));
}

/// End records that describe no directory are refused after reading about twice the package,
/// whatever the ZIP reader's search strategy.
#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_of_end_records_that_describe_no_directory_is_refused_in_one_pass() {
    // 2,000 end records each pointing at a directory that is not there.
    let mut package = b"PK\x03\x04".to_vec();
    package.resize(30, 0);
    for _ in 0..2_000 {
        package.extend_from_slice(b"PK\x05\x06\0\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\0\0");
    }
    match crate::VisualProvider::probe(&crate::LottieProvider, &package) {
        Some(Err(ExtensionError::Malformed(message))) => {
            assert!(message.starts_with("dotLottie: "), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_is_held_to_what_it_unpacks_in_all() {
    use std::io::Write as _;
    let mut json: serde_json::Value =
        serde_json::from_slice(&image_animation(&halves_png(16, 16), 16, 16)).expect("json");
    json["assets"][0]["u"] = "/i/".into();
    json["assets"][0]["p"] = "halves.png".into();
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file("manifest.json", options).expect("entry");
    writer
        .write_all(br#"{"version":"2","animations":[{"id":"one"}]}"#)
        .expect("write");
    writer.start_file("a/one.json", options).expect("entry");
    writer
        .write_all(&serde_json::to_vec(&json).expect("json"))
        .expect("write");
    writer.start_file("i/halves.png", options).expect("entry");
    let zeros = vec![0; 1 << 20];
    for _ in 0..257 {
        writer.write_all(&zeros).expect("write");
    }
    let package: Arc<[u8]> = writer.finish().expect("finish").into_inner().into();
    let registry = Registry::with_defaults();
    // The probe reads the manifest and the animation only.
    assert!(registry.probe(&package).expect("claimed").is_ok());
    assert!(matches!(
        registry.open(
            &ProviderSource::Lottie { animation: None },
            Some(package),
            Arc::new(NoResources)
        ),
        Err(ExtensionError::Budget(message)) if message.contains("256 MB")
    ));
}

/// Documents parsed whole are refused past their format's limit before parsing, by probe and open
/// alike; unrelated bytes are still not claimed.
#[cfg(all(feature = "lottie", feature = "svg"))]
#[test]
fn a_document_format_file_past_its_limit_is_refused_before_it_is_parsed() {
    let registry = Registry::with_defaults();
    for (head, source, limit) in [
        (
            &b"PK\x03\x04"[..],
            ProviderSource::Lottie { animation: None },
            alpha2_model::MAX_PROVIDER_DOCUMENT_BYTES,
        ),
        (
            &b"{\"w\":1"[..],
            ProviderSource::Lottie { animation: None },
            alpha2_model::MAX_LOTTIE_DOCUMENT_BYTES,
        ),
        (
            &b"<svg xmlns=\"http://www.w3.org/2000/svg\">"[..],
            ProviderSource::Svg,
            alpha2_model::MAX_SVG_DOCUMENT_BYTES,
        ),
    ] {
        let what = String::from_utf8_lossy(head).into_owned();
        assert_eq!(
            crate::document_limit(&source, head).map(|(most, _)| most),
            Some(limit),
            "{what}"
        );
        let mut large = vec![b' '; limit + 1];
        large[..head.len()].copy_from_slice(head);
        assert!(
            matches!(
                registry.probe(&large),
                Some(Err(ExtensionError::Budget(message)))
                    if message.contains(&format!("more than the {limit}"))
            ),
            "{what}"
        );
        assert!(
            crate::check_document_size(&source, head, limit as u64 + 1).is_err()
                && crate::check_document_size(&source, head, limit as u64).is_ok(),
            "{what}"
        );
        let bytes: Arc<[u8]> = large.into();
        assert!(
            matches!(
                registry.open(&source, Some(bytes), Arc::new(NoResources)),
                Err(ExtensionError::Budget(_))
            ),
            "{what}"
        );
    }
    let mut large = vec![b' '; alpha2_model::MAX_PROVIDER_DOCUMENT_BYTES + 1];
    large[..5].copy_from_slice(b"hello");
    assert!(registry.probe(&large).is_none());
}

#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_unpacks_only_the_files_it_reads() {
    let registry = Registry::with_defaults();
    let lottie = ProviderSource::Lottie { animation: None };
    let mut package = package_of(&[("moving", "moving.json")]).to_vec();
    // Another file, past the whole budget once unpacked, is never read.
    let large: Vec<u8> = package_with_padding(300, 0, None);
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&large[..])).expect("zip");
    let mut writer =
        zip::ZipWriter::new_append(std::io::Cursor::new(&mut package)).expect("append");
    writer
        .raw_copy_file_rename(
            archive.by_name("a/moving.json").expect("entry"),
            "i/unused.bin",
        )
        .expect("copy");
    writer.finish().expect("finish");
    let package: Arc<[u8]> = package.into();
    let (_, report) = registry
        .probe(&package)
        .expect("claimed")
        .expect("the probe reads the manifest and the animation only");
    assert_eq!(report.item.as_deref(), Some("moving"));
    let mut source = registry
        .open(&lottie, Some(package), Arc::new(NoResources))
        .expect("the open reads them only");
    assert!(source.render(ms(0), (0, 0)).is_ok());
}

#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_lists_its_animations_and_opens_the_one_chosen() {
    let registry = Registry::with_defaults();
    let package = bytes("pair.lottie");
    let (provider, report) = registry.probe(&package).expect("claimed").expect("probe");
    assert_eq!((provider, report.format), ("lottie", Format::DotLottie));
    assert_eq!(report.items, ["moving", "still"]);
    let mut still = registry
        .open(
            &ProviderSource::Lottie {
                animation: Some("still".into()),
            },
            Some(Arc::clone(&package)),
            Arc::new(NoResources),
        )
        .expect("open");
    assert_eq!(
        pixel(&still.render(ms(500), (0, 0)).expect("frame"), 32, 24),
        [0, 0, 255, 255]
    );
    let mut first = registry
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(Arc::clone(&package)),
            Arc::new(NoResources),
        )
        .expect("open");
    assert_eq!(
        pixel(&first.render(ms(0), (0, 0)).expect("frame"), 16, 24),
        [255, 0, 0, 255]
    );
    assert!(matches!(
        registry.open(
            &ProviderSource::Lottie {
                animation: Some("gone".into())
            },
            Some(package),
            Arc::new(NoResources)
        ),
        Err(ExtensionError::Mismatch(_))
    ));
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_precomposition_layer_shows_its_asset_within_its_own_size() {
    let mut json: serde_json::Value =
        serde_json::from_slice(&bytes("moving.json")).expect("moving.json");
    let mut box_layer = json["layers"][0].clone();
    box_layer["ks"]["p"] = serde_json::json!({"a": 0, "k": [32, 24, 0]});
    json["assets"] = serde_json::json!([{"id": "inner", "layers": [box_layer]}]);
    // The box covers x 24 to 40; the precomposition is 30 wide.
    json["layers"] = serde_json::json!([{
        "ddd": 0, "ind": 1, "ty": 0, "nm": "inner", "refId": "inner", "sr": 1,
        "ks": {"o": {"a": 0, "k": 100}, "r": {"a": 0, "k": 0}, "p": {"a": 0, "k": [0, 0, 0]},
               "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [100, 100, 100]}},
        "w": 30, "h": 48, "ip": 0, "op": 10, "st": 0
    }]);
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(serde_json::to_vec(&json).expect("json").into()),
            Arc::new(NoResources),
        )
        .expect("open");
    assert!(
        source.report().diagnostics.is_empty(),
        "{:?}",
        source.report().diagnostics
    );
    let frame = source.render(ms(0), (0, 0)).expect("frame");
    assert_eq!(pixel(&frame, 28, 24), [255, 0, 0, 255]);
    assert_eq!(pixel(&frame, 34, 24), [0, 0, 0, 0], "clipped at x = 30");
}

#[cfg(feature = "lottie")]
fn box_styled(style: serde_json::Value) -> Arc<[u8]> {
    let mut json: serde_json::Value =
        serde_json::from_slice(&bytes("moving.json")).expect("moving.json");
    json["layers"][0]["shapes"][0]["it"][1] = style;
    serde_json::to_vec(&json).expect("json").into()
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_stroke_of_no_width_draws_nothing() {
    for width in [
        serde_json::json!({"a": 0, "k": 0}),
        serde_json::json!({"a": 1, "k": [{"t": 0, "s": [0], "i": {"x": [1], "y": [1]}, "o": {"x": [0], "y": [0]}}, {"t": 10, "s": [0]}]}),
        serde_json::json!({"a": 0, "k": -2}),
    ] {
        let file = box_styled(serde_json::json!({
            "ty": "st", "c": {"a": 0, "k": [1, 0, 0, 1]}, "o": {"a": 0, "k": 100},
            "w": width, "lc": 1, "lj": 1, "ml": 4
        }));
        let mut source = Registry::with_defaults()
            .open(
                &ProviderSource::Lottie { animation: None },
                Some(file),
                Arc::new(NoResources),
            )
            .expect("open");
        for fit in [(0, 0), (256, 256)] {
            let frame = source.render(ms(0), fit).expect("frame");
            let painted = frame
                .pixels
                .rgba8()
                .expect("rgba8")
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] != 0)
                .count();
            assert_eq!(painted, 0, "{width} at {fit:?}");
        }
    }
    // A stroke of some width still draws.
    let file = box_styled(serde_json::json!({
        "ty": "st", "c": {"a": 0, "k": [1, 0, 0, 1]}, "o": {"a": 0, "k": 100},
        "w": {"a": 0, "k": 2}, "lc": 1, "lj": 1, "ml": 4
    }));
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(file),
            Arc::new(NoResources),
        )
        .expect("open");
    assert_eq!(
        pixel(&source.render(ms(0), (0, 0)).expect("frame"), 8, 24),
        [255, 0, 0, 255]
    );
}

/// Renders frames at the animation's own size and two larger fits.
#[cfg(feature = "lottie")]
fn lottie_frames(json: &serde_json::Value) -> Vec<Vec<u8>> {
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(serde_json::to_vec(json).expect("json").into()),
            Arc::new(NoResources),
        )
        .expect("open");
    [0, 500, 950]
        .into_iter()
        .flat_map(|time| [(0, 0), (256, 256), (1920, 1080)].map(|fit| (time, fit)))
        .map(|(time, fit)| {
            let frame = source.render(ms(time), fit).expect("frame");
            frame.pixels.rgba8().expect("rgba8").to_vec()
        })
        .collect()
}

/// Shapes scaled far past the canvas (where tiny-skia would panic) draw the same as when scaled
/// just enough to cover it.
#[cfg(feature = "lottie")]
#[test]
fn a_lottie_shape_scaled_far_past_its_canvas_is_drawn_as_it_covers_it() {
    let moving: serde_json::Value =
        serde_json::from_slice(&bytes("moving.json")).expect("moving.json");
    let scaled = |style: Option<serde_json::Value>, size: f64, scale: [f64; 2]| {
        let mut json = moving.clone();
        let group = &mut json["layers"][0]["shapes"][0]["it"];
        group[0]["s"]["k"] = serde_json::json!([size, size]);
        if let Some(style) = style {
            group[1] = style;
        }
        group[2]["s"]["k"] = serde_json::json!(scale);
        json
    };
    let stroke = serde_json::json!({
        "ty": "st", "c": {"a": 0, "k": [0, 0, 1, 1]}, "o": {"a": 0, "k": 100},
        "w": {"a": 0, "k": 2}, "lc": 1, "lj": 1, "ml": 4
    });
    let picture = |scale: f64| {
        let mut json: serde_json::Value =
            serde_json::from_slice(&image_animation(&halves_png(16, 16), 16, 16)).expect("json");
        json["layers"][0]["ks"]["s"]["k"] = serde_json::json!([scale, scale, 100]);
        json
    };
    let cases = [
        // A 1000-unit square a hundred million percent tall.
        (
            "fill",
            scaled(None, 1_000.0, [100.0, 1e8]),
            scaled(None, 1_000.0, [100.0, 1_000.0]),
        ),
        // A 16-unit square's outline stretched wide: its top and bottom cross the canvas.
        (
            "stroke",
            scaled(Some(stroke.clone()), 16.0, [1e8, 100.0]),
            scaled(Some(stroke), 16.0, [10_000.0, 100.0]),
        ),
        ("picture", picture(1e9), picture(1e5)),
    ];
    for (what, far, near) in cases {
        let (far, near) = (lottie_frames(&far), lottie_frames(&near));
        for (index, (far, near)) in far.iter().zip(&near).enumerate() {
            let worst = far
                .iter()
                .zip(near)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(
                worst <= 2,
                "{what}, frame {index}: differs by up to {worst}"
            );
            assert!(
                far.iter().any(|value| *value != 0),
                "{what}: something is drawn"
            );
        }
    }
}

/// A PNG, red on the left half and blue on the right.
#[cfg(feature = "lottie")]
fn halves_png(width: u32, height: u32) -> Vec<u8> {
    let mut file = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        let pixels = (0..height)
            .flat_map(|_| {
                (0..width).flat_map(move |x| {
                    if x < width / 2 {
                        [255, 0, 0, 255]
                    } else {
                        [0, 0, 255, 255]
                    }
                })
            })
            .collect::<Vec<u8>>();
        writer.write_image_data(&pixels).expect("data");
    }
    file
}

/// One image layer at (16, 12) showing a `w` by `h` asset whose picture is `png`.
#[cfg(feature = "lottie")]
fn image_animation(png: &[u8], w: u32, h: u32) -> Arc<[u8]> {
    use base64::Engine as _;
    let mut json: serde_json::Value =
        serde_json::from_slice(&bytes("moving.json")).expect("moving.json");
    json["assets"] = serde_json::json!([{
        "id": "picture", "w": w, "h": h, "e": 1, "u": "",
        "p": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)),
    }]);
    json["layers"] = serde_json::json!([{
        "ddd": 0, "ind": 1, "ty": 2, "nm": "picture", "refId": "picture", "sr": 1,
        "ks": {"o": {"a": 0, "k": 100}, "r": {"a": 0, "k": 0}, "p": {"a": 0, "k": [16, 12, 0]},
               "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [100, 100, 100]}},
        "ip": 0, "op": 10, "st": 0
    }]);
    serde_json::to_vec(&json).expect("json").into()
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_image_asset_is_drawn_at_its_authored_size() {
    let render = |png: &[u8], w: u32, h: u32| {
        let mut source = Registry::with_defaults()
            .open(
                &ProviderSource::Lottie { animation: None },
                Some(image_animation(png, w, h)),
                Arc::new(NoResources),
            )
            .expect("open");
        assert_eq!(source.report().diagnostics, [] as [Diagnostic; 0]);
        source.render(ms(0), (0, 0)).expect("frame")
    };
    let (red, blue, clear) = ([255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 0, 0]);
    // The asset is 16x16 at (16, 12): its left half red, its right half blue, whatever the
    // picture's own size.
    for size in [16, 32, 8] {
        let frame = render(&halves_png(size, size), 16, 16);
        assert_eq!(pixel(&frame, 18, 20), red, "{size}x{size}");
        assert_eq!(pixel(&frame, 29, 20), blue, "{size}x{size}");
        assert_eq!(pixel(&frame, 34, 20), clear, "{size}x{size}");
    }
    // A picture of another shape fits inside, centered: 32x16 in 16x16 is 16x8, at y 16 to 24.
    let frame = render(&halves_png(32, 16), 16, 16);
    assert_eq!(pixel(&frame, 29, 14), clear);
    assert_eq!(pixel(&frame, 29, 20), blue);
    assert_eq!(pixel(&frame, 29, 26), clear);
}

#[cfg(feature = "lottie")]
fn package_of(animations: &[(&str, &str)]) -> Arc<[u8]> {
    use std::io::Write as _;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let ids = animations
        .iter()
        .map(|(id, _)| serde_json::json!({ "id": id }))
        .collect::<Vec<_>>();
    writer.start_file("manifest.json", options).expect("entry");
    writer
        .write_all(
            &serde_json::to_vec(&serde_json::json!({"version": "2", "animations": ids}))
                .expect("json"),
        )
        .expect("write");
    for (id, file) in animations {
        writer
            .start_file(format!("a/{id}.json"), options)
            .expect("entry");
        writer.write_all(&bytes(file)).expect("write");
    }
    writer.finish().expect("finish").into_inner().into()
}

#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_is_described_by_its_first_animation_that_opens() {
    let registry = Registry::with_defaults();
    // Its first animation is refused; its second opens.
    let package = package_of(&[("split", "split.json"), ("moving", "moving.json")]);
    let (_, report) = registry
        .probe(&package)
        .expect("claimed")
        .expect("a package with an animation that opens");
    assert_eq!(report.items, ["split", "moving"]);
    assert_eq!(report.item.as_deref(), Some("moving"));
    assert_eq!((report.width, report.height), (64, 48));
    assert!(
        matches!(&report.diagnostics[..], [Diagnostic::UnreadableItem { item, reason }] if item == "split" && reason.contains("split positions")),
        "{:?}",
        report.diagnostics
    );
    let mut source = registry
        .open(
            &ProviderSource::Lottie {
                animation: report.item.clone(),
            },
            Some(Arc::clone(&package)),
            Arc::new(NoResources),
        )
        .expect("open");
    assert_eq!(source.report().item.as_deref(), Some("moving"));
    assert_eq!(
        pixel(&source.render(ms(0), (0, 0)).expect("frame"), 16, 24),
        [255, 0, 0, 255]
    );
    // The source that names none shows the first, and says why it cannot.
    assert!(matches!(
        registry.open(
            &ProviderSource::Lottie { animation: None },
            Some(package),
            Arc::new(NoResources)
        ),
        Err(ExtensionError::Unsupported(_))
    ));
    // A package none of whose animations open is refused, for its first.
    let refused = package_of(&[("split", "split.json"), ("again", "split.json")]);
    assert!(matches!(
        registry.probe(&refused),
        Some(Err(ExtensionError::Unsupported(message))) if message.contains("split positions")
    ));
}

#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_package_of_either_version_draws_its_images() {
    // The image layer of image_animation, its picture a file of the package.
    let animation = |directory: &str| {
        let mut json: serde_json::Value =
            serde_json::from_slice(&image_animation(&halves_png(16, 16), 16, 16)).expect("json");
        json["assets"][0]["u"] = directory.into();
        json["assets"][0]["p"] = "halves.png".into();
        serde_json::to_vec(&json).expect("json")
    };
    let png = halves_png(16, 16);
    for (version, entries) in [
        (
            "1",
            vec![
                (
                    "manifest.json",
                    br#"{"version":"1","animations":[{"id":"one"}]}"#.to_vec(),
                ),
                ("animations/one.json", animation("/images/")),
                ("images/halves.png", png.clone()),
            ],
        ),
        (
            "2",
            vec![
                (
                    "manifest.json",
                    br#"{"version":"2","animations":[{"id":"one"}]}"#.to_vec(),
                ),
                ("a/one.json", animation("/i/")),
                ("i/halves.png", png.clone()),
            ],
        ),
        // An asset that names no directory is found in either.
        (
            "2, no directory",
            vec![
                (
                    "manifest.json",
                    br#"{"version":"2","animations":[{"id":"one"}]}"#.to_vec(),
                ),
                ("a/one.json", animation("")),
                ("i/halves.png", png.clone()),
            ],
        ),
    ] {
        let package: Arc<[u8]> = super::hostile::zip_of(&entries).into();
        let registry = Registry::with_defaults();
        let (_, report) = registry.probe(&package).expect("claimed").expect("probe");
        assert_eq!(report.items, ["one"], "{version}");
        let mut source = registry
            .open(
                &ProviderSource::Lottie { animation: None },
                Some(package),
                Arc::new(NoResources),
            )
            .expect("open");
        assert!(
            source.report().diagnostics.is_empty(),
            "{version}: {:?}",
            source.report().diagnostics
        );
        let frame = source.render(ms(0), (0, 0)).expect("frame");
        assert_eq!(pixel(&frame, 18, 20), [255, 0, 0, 255], "{version}");
        assert_eq!(pixel(&frame, 29, 20), [0, 0, 255, 255], "{version}");
    }
    // A picture the package lacks is reported and left out.
    let package = super::hostile::zip_of(&[
        (
            "manifest.json",
            br#"{"version":"2","animations":[{"id":"one"}]}"#.to_vec(),
        ),
        ("a/one.json", animation("/i/")),
    ]);
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(package.into()),
            Arc::new(NoResources),
        )
        .expect("open");
    assert_eq!(
        source.report().diagnostics,
        [Diagnostic::MissingImage {
            href: "/i/halves.png".into()
        }]
    );
    assert_eq!(
        pixel(&source.render(ms(0), (0, 0)).expect("frame"), 18, 20),
        [0, 0, 0, 0]
    );
}

#[cfg(feature = "lottie")]
fn lottie_opened(file: Vec<u8>) -> Result<Box<dyn crate::VisualSource>, ExtensionError> {
    Registry::with_defaults().open(
        &ProviderSource::Lottie { animation: None },
        Some(file.into()),
        Arc::new(NoResources),
    )
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_frame_is_charged_for_the_vertices_of_its_paths() {
    use super::hostile::lottie_dense_path;
    // One path of 100,000 vertices takes over a second a frame, 500,000 half a minute.
    lottie_opened(lottie_dense_path(10_000, &[]))
        .expect("opens")
        .render(ms(0), (0, 0))
        .expect("draws");
    for (vertices, repeaters) in [(100_000, &[][..]), (500_000, &[]), (10_000, &[1000, 49])] {
        let opened = lottie_opened(lottie_dense_path(vertices, repeaters));
        assert!(
            matches!(&opened, Err(ExtensionError::Budget(reason)) if reason.contains("paints more than")),
            "{vertices} x {repeaters:?}: {:?}",
            opened.err()
        );
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_frame_is_charged_for_the_clip_of_every_image_layer() {
    use super::hostile::lottie_image_layers;
    lottie_opened(lottie_image_layers(190, 10))
        .expect("opens")
        .render(ms(0), (0, 0))
        .expect("draws");
    let opened = lottie_opened(lottie_image_layers(190, 500));
    assert!(
        matches!(&opened, Err(ExtensionError::Budget(reason)) if reason.contains("paints more than")),
        "{:?}",
        opened.err()
    );
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_frame_is_held_to_its_offscreen_layers_at_the_size_drawn() {
    use super::hostile::lottie_nested_precompositions;
    // 32 clipped precompositions hold 64 offscreen layers of the output size.
    let mut source = lottie_opened(lottie_nested_precompositions(32)).expect("opens at 1080p");
    source.render(ms(0), (0, 0)).expect("draws at 1080p");
    let large = source.render(ms(0), (3840, 2160));
    assert!(
        matches!(&large, Err(ExtensionError::Budget(reason)) if reason.contains("nested offscreen layers")),
        "{:?}",
        large.err()
    );
}

#[cfg(feature = "lottie")]
fn lottie_timed(
    file: Vec<u8>,
    fit: (u32, u32),
) -> Option<(std::time::Duration, std::time::Duration)> {
    let start = std::time::Instant::now();
    let mut source = match lottie_opened(file) {
        Err(ExtensionError::Budget(_)) => return None,
        opened => opened.expect("opens"),
    };
    let opened = start.elapsed();
    let start = std::time::Instant::now();
    source.render(ms(0), fit).expect("draws");
    Some((opened, start.elapsed()))
}

#[cfg(feature = "lottie")]
#[test]
fn a_long_parent_chain_is_refused_or_drawn_about_as_fast_as_unparented_layers() {
    let (_, flat) = lottie_timed(lottie_null_layers(20_000, false), (100, 100))
        .expect("unparented layers open");
    if let Some((_, chained)) = lottie_timed(lottie_null_layers(20_000, true), (100, 100)) {
        assert!(
            chained < flat * 4,
            "20,000 chained layers drew in {chained:?} against {flat:?} unparented"
        );
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_gradient_of_many_stops_is_refused_or_drawn_about_as_fast_as_two_stops() {
    let (_, two) = lottie_timed(lottie_gradient_fill(2, 0), (0, 0)).expect("two stops open");
    if let Some((_, many)) = lottie_timed(lottie_gradient_fill(20_000, 0), (0, 0)) {
        assert!(
            many < two * 10,
            "20,000 stops drew in {many:?} against {two:?} for 2"
        );
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_gradient_opens_in_time_linear_in_its_stops_or_is_refused() {
    let opened = |stops: u32| {
        lottie_timed(lottie_gradient_fill(stops, 2 * stops), (16, 16)).map(|(opened, _)| opened)
    };
    let Some(half) = opened(12_500) else { return };
    if let Some(full) = opened(25_000) {
        assert!(
            full < half * 3,
            "25,000 stops opened in {full:?} against {half:?} for 12,500"
        );
    }
}

#[cfg(feature = "lottie")]
fn lottie_null_layers(count: usize, chained: bool) -> Vec<u8> {
    let layers: Vec<serde_json::Value> = (1..=count)
        .map(|index| {
            let mut layer = serde_json::json!({"ddd": 0, "ind": index, "ty": 3, "nm": "n", "sr": 1,
                                               "ks": super::hostile::lottie_transform(), "ip": 0, "op": 30, "st": 0});
            if chained && index > 1 {
                layer["parent"] = serde_json::json!(index - 1);
            }
            layer
        })
        .collect();
    super::hostile::lottie_root(&layers, &[])
}

#[cfg(feature = "lottie")]
fn lottie_gradient_fill(stops: u32, alphas: u32) -> Vec<u8> {
    let mut values = Vec::new();
    for at in 0..stops {
        let red = f64::from(at % 2);
        values.extend([f64::from(at) / f64::from(stops - 1), red, 0.0, 1.0 - red]);
    }
    for at in 0..alphas {
        values.extend([f64::from(at) / f64::from(alphas.max(2) - 1), 1.0]);
    }
    let shape = serde_json::json!({
        "ddd": 0, "ind": 1, "ty": 4, "nm": "s", "sr": 1, "ks": super::hostile::lottie_transform(), "ao": 0,
        "shapes": [{"ty": "gr", "nm": "g", "it": [
            {"ty": "rc", "d": 1, "p": {"a": 0, "k": [960, 540]}, "s": {"a": 0, "k": [1920, 1080]}, "r": {"a": 0, "k": 0}},
            {"ty": "gf", "o": {"a": 0, "k": 100}, "r": 1, "t": 1,
             "s": {"a": 0, "k": [0, 0]}, "e": {"a": 0, "k": [1920, 0]},
             "g": {"p": stops, "k": {"a": 0, "k": values}}},
            {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
        ]}],
        "ip": 0, "op": 30, "st": 0, "bm": 0,
    });
    super::hostile::lottie_root(&[shape], &[])
}

#[cfg(feature = "lottie")]
fn lottie_long_key(key_bytes: usize, items: usize) -> Vec<u8> {
    let mut json =
        serde_json::json!({"v": "5.7.4", "fr": 30, "ip": 0, "op": 1, "w": 1, "h": 1, "layers": []});
    json["k".repeat(key_bytes)] = serde_json::Value::Array(vec![serde_json::Value::from(0); items]);
    serde_json::to_vec(&json).expect("json")
}

#[cfg(feature = "lottie")]
#[test]
fn a_long_key_over_a_large_array_is_refused_or_probed_about_as_fast_as_a_short_one() {
    let probed = |file: Vec<u8>| {
        let start = std::time::Instant::now();
        let outcome = crate::VisualProvider::probe(&crate::LottieProvider, &file)
            .map(|probe| probe.map(drop));
        (outcome, start.elapsed())
    };
    let (short_outcome, short) = probed(lottie_long_key(1, 100_000));
    assert!(matches!(short_outcome, Some(Ok(()))), "{short_outcome:?}");
    let (long_outcome, long) = probed(lottie_long_key(256 * 1024, 100_000));
    if matches!(long_outcome, Some(Ok(()))) {
        assert!(
            long < short * 10,
            "a 256 KiB key over 100,000 items probed in {long:?} against {short:?} for a 1-byte key"
        );
    }
}

#[cfg(feature = "lottie")]
#[test]
fn layers_parented_into_a_loop_are_refused_or_drawn_about_as_fast_as_unparented_layers() {
    let (_, flat) =
        lottie_timed(lottie_null_layers(2_000, false), (100, 100)).expect("unparented layers open");
    let mut file: serde_json::Value =
        serde_json::from_slice(&lottie_null_layers(2_000, false)).expect("json");
    for (position, layer) in file["layers"]
        .as_array_mut()
        .expect("layers")
        .iter_mut()
        .enumerate()
    {
        layer["parent"] = serde_json::json!(if position == 0 { 2 } else { 1 });
    }
    if let Some((_, looped)) = lottie_timed(serde_json::to_vec(&file).expect("json"), (100, 100)) {
        assert!(
            looped < flat * 2,
            "2,000 layers parented into a loop drew in {looped:?} against {flat:?} unparented"
        );
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_chain_of_fifty_parented_layers_opens() {
    assert!(lottie_timed(lottie_null_layers(50, true), (100, 100)).is_some());
}

#[cfg(feature = "lottie")]
fn lottie_long_key_of_merges(key_bytes: usize, items: usize) -> Vec<u8> {
    let mut json =
        serde_json::json!({"v": "5.7.4", "fr": 30, "ip": 0, "op": 1, "w": 1, "h": 1, "layers": []});
    json["k".repeat(key_bytes)] =
        serde_json::Value::Array(vec![serde_json::json!({"ty": "mm"}); items]);
    serde_json::to_vec(&json).expect("json")
}

#[cfg(feature = "lottie")]
#[test]
fn unsupported_items_under_a_long_key_are_probed_about_as_fast_and_report_the_first_path() {
    let probed = |key_bytes: usize| {
        let file = lottie_long_key_of_merges(key_bytes, 100_000);
        let start = std::time::Instant::now();
        let report = crate::VisualProvider::probe(&crate::LottieProvider, &file)
            .expect("claimed")
            .expect("probes");
        (report, start.elapsed())
    };
    let (_, short) = probed(1);
    let (report, long) = probed(64 * 1024);
    assert!(
        long < short * 10,
        "a 64 KiB key over 100,000 items probed in {long:?} against {short:?} for a 1-byte key"
    );
    let expected = format!("/{}/0", "k".repeat(64 * 1024));
    assert!(
        report.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            Diagnostic::UnsupportedFeature { feature, path, count }
                if feature == "merge paths" && *path == expected && *count == 100_000
        )),
        "{:?}",
        report.diagnostics.len()
    );
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_gradient_of_eight_stops_on_a_hundred_keyframes_opens() {
    let mut file: serde_json::Value =
        serde_json::from_slice(&lottie_gradient_fill(8, 8)).expect("json");
    let colors = &mut file["layers"][0]["shapes"][0]["it"][1]["g"];
    let values = colors["k"]["k"].clone();
    colors["k"] = serde_json::json!({"a": 1, "k": (0..100)
        .map(|frame| serde_json::json!({"t": frame, "s": values,
            "i": {"x": [0.5], "y": [0.5]}, "o": {"x": [0.5], "y": [0.5]}}))
        .collect::<Vec<_>>()});
    assert!(lottie_timed(serde_json::to_vec(&file).expect("json"), (64, 64)).is_some());
}

#[cfg(feature = "lottie")]
fn lottie_masked(masks: &serde_json::Value) -> Arc<[u8]> {
    let rect = |left: f64, right: f64| {
        serde_json::json!({
            "mode": "a", "inv": false, "o": {"a": 0, "k": 100}, "x": {"a": 0, "k": 0},
            "pt": {"a": 0, "k": {"c": true,
                "v": [[left, 0], [right, 0], [right, 100], [left, 100]],
                "i": [[0, 0], [0, 0], [0, 0], [0, 0]], "o": [[0, 0], [0, 0], [0, 0], [0, 0]]}}
        })
    };
    let masks = masks
        .as_array()
        .expect("masks")
        .iter()
        .map(|mask| {
            let mut full = rect(
                mask["left"].as_f64().expect("left"),
                mask["right"].as_f64().expect("right"),
            );
            for key in ["o", "x"] {
                if let Some(value) = mask.get(key) {
                    full[key] = serde_json::json!({"a": 0, "k": value});
                }
            }
            full
        })
        .collect::<Vec<_>>();
    let json = serde_json::json!({
        "v": "5.7.4", "fr": 10, "ip": 0, "op": 10, "w": 100, "h": 100, "ddd": 0, "assets": [],
        "layers": [{
            "ddd": 0, "ind": 1, "ty": 4, "sr": 1, "ao": 0, "ip": 0, "op": 10, "st": 0, "bm": 0,
            "ks": {"o": {"a": 0, "k": 100}, "r": {"a": 0, "k": 0}, "p": {"a": 0, "k": [0, 0, 0]},
                   "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [100, 100, 100]}},
            "masksProperties": masks,
            "shapes": [{"ty": "gr", "it": [
                {"ty": "rc", "d": 1, "s": {"a": 0, "k": [100, 100]}, "p": {"a": 0, "k": [50, 50]}, "r": {"a": 0, "k": 0}},
                {"ty": "fl", "c": {"a": 0, "k": [1, 0, 0, 1]}, "o": {"a": 0, "k": 100}, "r": 1},
                {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
                 "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
            ]}]
        }]
    });
    serde_json::to_vec(&json).expect("json").into()
}

#[cfg(feature = "lottie")]
#[test]
fn lottie_masks_combine_by_mode_and_opacity_or_are_reported() {
    let registry = Registry::with_defaults();
    let cases = [
        (
            "two add masks",
            serde_json::json!([{"left": 0, "right": 40}, {"left": 60, "right": 100}]),
            vec![(20, 255u8), (80, 255), (50, 0)],
        ),
        (
            "a mask at opacity 50",
            serde_json::json!([{"left": 0, "right": 100, "o": 50}]),
            vec![(50, 128u8)],
        ),
        (
            "a mask expanded by 10",
            serde_json::json!([{"left": 30, "right": 70, "x": 10}]),
            vec![(25, 255u8), (75, 255), (50, 255)],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, masks, expected) in cases {
        let file = lottie_masked(&masks);
        let (_, report) = registry.probe(&file).expect("claimed").expect("probe");
        let reported = report
            .diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic, Diagnostic::UnsupportedFeature { .. }));
        let mut source = registry
            .open(
                &ProviderSource::Lottie { animation: None },
                Some(file),
                Arc::new(NoResources),
            )
            .expect("open");
        let frame = source.render(ms(0), (0, 0)).expect("frame");
        let alphas = expected
            .iter()
            .map(|&(x, _)| (x, pixel(&frame, x, 50)[3]))
            .collect::<Vec<_>>();
        let drawn = expected
            .iter()
            .zip(&alphas)
            .all(|(&(_, want), &(_, got)): (&(usize, u8), &(usize, u8))| want.abs_diff(got) <= 2);
        if !drawn && !reported {
            wrong.push(format!(
                "{name}: alpha at x {alphas:?}, expected {expected:?}, diagnostics {:?}",
                report.diagnostics
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[cfg(feature = "lottie")]
#[test]
fn one_full_add_mask_and_an_unmasked_precomposition_report_nothing() {
    let registry = Registry::with_defaults();
    let masked = lottie_masked(&serde_json::json!([{"left": 0, "right": 100, "o": 100, "x": 0}]));
    let (_, report) = registry.probe(&masked).expect("claimed").expect("probe");
    assert_eq!(report.diagnostics, Vec::new());

    let mut json: serde_json::Value = serde_json::from_slice(&masked).expect("json");
    let mut inner = json["layers"][0].clone();
    inner
        .as_object_mut()
        .expect("layer")
        .remove("masksProperties");
    json["assets"] = serde_json::json!([{"id": "inner", "layers": [inner]}]);
    json["layers"] = serde_json::json!([{
        "ddd": 0, "ind": 1, "ty": 0, "refId": "inner", "w": 100, "h": 100, "sr": 1, "ao": 0,
        "ip": 0, "op": 10, "st": 0, "bm": 0,
        "ks": {"o": {"a": 0, "k": 100}, "r": {"a": 0, "k": 0}, "p": {"a": 0, "k": [0, 0, 0]},
               "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [100, 100, 100]}}
    }]);
    let file: Arc<[u8]> = serde_json::to_vec(&json).expect("json").into();
    let (_, report) = registry.probe(&file).expect("claimed").expect("probe");
    assert_eq!(report.diagnostics, Vec::new());
}

#[cfg(feature = "lottie")]
fn lottie_refused_for(file: Vec<u8>, reason: &str) {
    match lottie_opened(file) {
        Err(ExtensionError::Budget(message)) => assert!(message.contains(reason), "{message}"),
        Err(error) => panic!("{error}"),
        Ok(_) => panic!("opens"),
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_gradient_is_charged_for_the_stops_every_copy_takes() {
    use super::hostile::lottie_tiny_gradient;
    lottie_timed(lottie_tiny_gradient(8, &[1000]), (0, 0)).expect("opens");
    for (stops, copies) in [(12_000, &[1000][..]), (10_000, &[1000, 49])] {
        lottie_refused_for(lottie_tiny_gradient(stops, copies), "copies more than");
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_mask_path_is_charged_like_a_fill() {
    use super::hostile::{lottie_dense_mask, lottie_dense_path};
    lottie_timed(lottie_dense_mask(1_000), (0, 0)).expect("opens");
    lottie_refused_for(lottie_dense_path(100_000, &[]), "paints more than");
    lottie_refused_for(lottie_dense_mask(100_000), "paints more than");
}

#[cfg(feature = "lottie")]
#[test]
fn a_trim_is_charged_for_every_copy_of_a_repeater() {
    use super::hostile::lottie_trimmed_path;
    lottie_timed(lottie_trimmed_path(1_000, &[100], 1), (0, 0)).expect("opens");
    lottie_refused_for(
        lottie_trimmed_path(1_000, &[1000, 10], 1),
        "copies more than",
    );
    lottie_refused_for(lottie_trimmed_path(2_000, &[], 1_000), "copies more than");
}

#[cfg(feature = "lottie")]
#[test]
fn a_trim_copies_the_paths_of_the_layer_before_its_list() {
    use super::hostile::{lottie_group, lottie_zigzag};
    let path = serde_json::json!({"ty": "sh", "ks": lottie_zigzag(10_000)});
    let trimmed = serde_json::json!({"ty": "gr", "it": [
        {"ty": "sh", "ks": lottie_zigzag(2)},
        {"ty": "tm", "s": {"a": 0, "k": 0}, "e": {"a": 0, "k": 50}, "o": {"a": 0, "k": 0}},
        {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
         "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
    ]});
    let group = |groups: usize| {
        let mut items = vec![path.clone()];
        items.extend(std::iter::repeat_n(trimmed.clone(), groups));
        lottie_group(items)
    };
    lottie_timed(group(100), (0, 0)).expect("opens");
    lottie_refused_for(group(500), "copies more than");
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_path_that_nothing_paints_is_charged_for_its_evaluation() {
    use super::hostile::lottie_unpainted_paths;
    lottie_timed(lottie_unpainted_paths(1_000, 500), (0, 0)).expect("opens");
    lottie_refused_for(lottie_unpainted_paths(10_000, 500), "copies more than");
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_ellipse_is_charged_for_the_curves_its_size_takes() {
    use super::hostile::lottie_huge_ellipse;
    lottie_timed(lottie_huge_ellipse(1e6), (0, 0)).expect("opens");
    lottie_refused_for(lottie_huge_ellipse(1e40), "copies more than");
}

#[cfg(feature = "lottie")]
#[test]
fn a_trim_of_an_unmeasurable_path_is_refused() {
    use super::hostile::lottie_group;
    let trimmed = |size: f64| {
        lottie_group(vec![
            serde_json::json!({"ty": "sh", "ks": {"a": 0, "k": {
                "c": false, "v": [[0, 0], [size, size]], "i": [[0, 0], [size, 0]],
                "o": [[size, 0], [0, 0]]}}}),
            serde_json::json!({"ty": "tm", "s": {"a": 0, "k": 0}, "e": {"a": 0, "k": 50},
                               "o": {"a": 0, "k": 0}}),
        ])
    };
    lottie_timed(trimmed(1e6), (0, 0)).expect("opens");
    lottie_refused_for(trimmed(1e15), "a Lottie trim measures a path larger than");
}

#[cfg(feature = "lottie")]
#[test]
fn layers_that_are_never_shown_together_do_not_add_up() {
    use super::hostile::{lottie_root, lottie_scenes, lottie_transform};
    let inside = |layers: &[serde_json::Value]| {
        let instance = serde_json::json!({"ddd": 0, "ind": 1, "ty": 0, "refId": "c", "sr": 1,
            "w": 1920, "h": 1080, "ks": lottie_transform(), "ip": 0, "op": 30, "st": 0});
        lottie_root(
            &[instance],
            &[serde_json::json!({"id": "c", "layers": layers})],
        )
    };
    let (spread, together) = (lottie_scenes(10, 30), lottie_scenes(1, 300));
    for file in [lottie_root(&spread, &[]), inside(&spread)] {
        lottie_opened(file).expect("opens");
    }
    for file in [lottie_root(&together, &[]), inside(&together)] {
        lottie_refused_for(file, "paints more than");
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_matte_is_charged_while_its_layer_is_shown() {
    use super::hostile::{lottie_root, lottie_solid};
    let pairs = |scenes: usize| {
        let length = 30 / scenes;
        let layers: Vec<_> = (0..scenes)
            .flat_map(|scene| {
                let (from, to) = (scene * length, (scene + 1) * length);
                let matte = lottie_solid(&serde_json::json!([0, 30, "td"]));
                let matted = lottie_solid(&serde_json::json!([from, to, "tt"]));
                std::iter::repeat_n([matte, matted], 150 / scenes)
            })
            .flatten()
            .collect();
        lottie_root(&layers, &[])
    };
    lottie_opened(pairs(10)).expect("opens");
    lottie_refused_for(pairs(1), "paints more than");
}

#[cfg(feature = "lottie")]
#[test]
fn the_layer_named_as_the_dearest_is_shown_at_the_worst_frame() {
    use super::hostile::{lottie_root, lottie_solid};
    let mut layers = vec![lottie_solid(&serde_json::json!([0, 10]))];
    layers.extend(std::iter::repeat_n(
        lottie_solid(&serde_json::json!([10, 30])),
        300,
    ));
    let Err(ExtensionError::Budget(message)) = lottie_opened(lottie_root(&layers, &[])) else {
        panic!("opens");
    };
    assert!(!message.contains("/layers/0)"), "{message}");
    layers.truncate(200);
    lottie_opened(lottie_root(&layers, &[])).expect("opens");
}

#[cfg(feature = "lottie")]
#[test]
fn a_dotlottie_that_lists_too_many_animations_is_refused() {
    let registry = Registry::with_defaults();
    let probed = |listed: usize| {
        registry
            .probe(&super::hostile::lottie_package_listing(listed))
            .expect("claimed")
    };
    let (_, report) = probed(1_024).expect("opens");
    assert_eq!(report.item.as_deref(), Some("0001023"));
    assert_eq!(report.diagnostics.len(), 1_023);
    assert!(
        matches!(probed(1_025), Err(ExtensionError::Budget(reason)) if reason.contains("lists more than 1024 animations"))
    );
}

#[cfg(feature = "lottie")]
#[test]
fn missing_lottie_images_are_reported_in_the_order_of_their_ids() {
    let mut expected: Vec<_> = (0..32)
        .map(|index| format!("images/image_{index}.png"))
        .collect();
    expected.sort();
    for _ in 0..32 {
        let source = lottie_opened(super::hostile::lottie_missing_images(32)).expect("opens");
        let reported: Vec<_> = source
            .report()
            .diagnostics
            .iter()
            .filter_map(|diagnostic| match diagnostic {
                Diagnostic::MissingImage { href } => Some(href.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(reported, expected);
    }
}

#[cfg(feature = "lottie")]
#[test]
fn a_trimmed_path_draws_at_the_frame_of_its_last_keyframe() {
    use super::hostile::{lottie_group, lottie_half_trim, lottie_red_fill};
    let square = |keyframes: serde_json::Value| {
        lottie_group(vec![
            serde_json::json!({"ty": "sh", "ks": {"a": 1, "k": keyframes}}),
            lottie_half_trim(),
            lottie_red_fill(),
        ])
    };
    let side = |side: u32| {
        let zero = [[0, 0]; 4];
        serde_json::json!([{"c": true, "v": [[0, 0], [side, 0], [side, side], [0, side]],
                            "i": zero, "o": zero}])
    };
    let half_of_a_square = |file: Vec<u8>| {
        let mut source = lottie_opened(file).expect("opens");
        let frame = source.render(ms(400), (0, 0)).expect("draws");
        assert_eq!(pixel(&frame, 300, 100), [255, 0, 0, 255]);
        assert_eq!(pixel(&frame, 100, 300), [0; 4]);
    };
    half_of_a_square(square(serde_json::json!([
        {"t": 0, "s": side(200)}, {"t": 12, "s": side(400)},
    ])));
    half_of_a_square(square(serde_json::json!([
        {"t": 0, "s": side(200)}, {"t": 12, "s": side(400)}, {"t": 12, "s": side(400)},
        {"t": 20, "s": side(200)},
    ])));
}

#[cfg(feature = "lottie")]
#[test]
fn a_trim_of_an_endless_line_is_refused() {
    use super::hostile::lottie_trimmed_line;
    lottie_timed(lottie_trimmed_line([-1e8, 1e8]), (0, 0)).expect("opens");
    lottie_refused_for(
        lottie_trimmed_line([-1e308, 1e308]),
        "a Lottie trim measures a path larger than",
    );
}

#[cfg(feature = "lottie")]
#[test]
fn a_trim_of_a_path_without_vertices_opens() {
    use super::hostile::{lottie_group, lottie_half_trim, lottie_red_fill};
    let empty = serde_json::json!({"c": false, "v": [], "i": [], "o": []});
    for path in [
        serde_json::json!({"a": 0, "k": empty}),
        serde_json::json!({"a": 1, "k": [{"t": 0, "s": [empty]}, {"t": 9, "s": [empty]}]}),
    ] {
        let path = serde_json::json!({"ty": "sh", "ks": path});
        let file = lottie_group(vec![path, lottie_half_trim(), lottie_red_fill()]);
        lottie_timed(file, (0, 0)).expect("opens");
    }
}
