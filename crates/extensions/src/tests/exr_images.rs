use super::*;

#[cfg(feature = "exr")]
fn linear(frame: &crate::VisualFrame) -> Vec<f32> {
    match &frame.pixels {
        FramePixels::LinearF16(pixels) => pixels
            .iter()
            .map(|bits| half::f16::from_bits(*bits).to_f32())
            .collect(),
        FramePixels::Rgba8(_) => panic!("an OpenEXR frame is linear half floats"),
    }
}

#[cfg(feature = "exr")]
fn exr_source(
    file: Arc<[u8]>,
    primaries: Option<alpha2_model::LinearPrimaries>,
) -> crate::ProbeReport {
    Registry::with_defaults()
        .open(
            &ProviderSource::Exr { primaries },
            Some(file),
            Arc::new(NoResources),
        )
        .expect("open")
        .report()
        .clone()
}

#[cfg(feature = "exr")]
fn exr_frame(file: Arc<[u8]>, primaries: Option<alpha2_model::LinearPrimaries>) -> Vec<f32> {
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Exr { primaries },
            Some(file),
            Arc::new(NoResources),
        )
        .expect("open");
    linear(&source.render(ms(0), (0, 0)).expect("frame"))
}

/// An attribute type starting with a null byte must not end the header walk early; otherwise
/// the extra channel list is left to the reader's hash order and the result varies.
#[cfg(feature = "exr")]
#[test]
fn an_exr_channel_list_behind_a_type_that_starts_with_a_null_is_refused_every_time() {
    use base64::Engine as _;
    let file = base64::engine::general_purpose::STANDARD
        .decode([
        "di8xAQIAAABjaGFubmVscwBjaGxpc3QANwAAAEIAAgAAAAAAAAABAAAAAQAAAEcAAgAAAAAAAAABAAAAAQAAAFIAAg",
        "AAAAAAAAABAAAAAQAAAABjb21pcmVzc2lvAAAAAAAAAGRpaGFufmV3AGJveDJpABAAAAAAAAAAAAAAAAEAMS92AAAA",
        "ZGlzcGxheVdpbmRvdwBib3gyaQAQAAAAAAAAAAAAAAABbgABAAAAAGRhdGFXaW5kb3cAYm94MmkAEAAAAAAAAAAAAA",
        "AAAQAAAAAAAABkaXNwbGF5V2luZG93AGJveDJpABAAAAAAAAAAAP////4AAAAAAAAAbGluZU9yZGVyAGxpbmVPcmRl",
        "cgABAAAAAHBpeGVsxEFzcGVjdFJhdGlvAGZsb2F0AAQAAAAAAAAAV2lubm5lbHMAY2hsaXN0ADcAAABCAAIAAAAAAA",
        "AAAgAAAAEAAABH9f///wAAAAAAAQAAAAEAAABSAAIAAAAAAAAAAQAAAAEAAAAAY29tcHJlc3Npb24AY29tcHJlc3Np",
        "b24AAQAAAABkYXRhV2luZG93AGJveDJpABAAAAAAAAAAAAAAAAEAAAAAAAAAZGloYW5uZWxzAGNobGlzdAA3AAAAQg",
        "AAAAAAAAAAAAABbgABAAcAAGRhdGFXaW5kb3cAYm94PwBBAQAAAAAAPwAAgH8AAAA/AADAfwAAAD8AAAAAAAAAZGEA",
        "AGNoYW4AAAAAAAAAAEEAAQAAAAAAAGxpbmVPcmRlcgBsaW5lT29uAGNvbXI=",
        ]
        .concat())
        .expect("base64");
    let refusals = (0..64)
        .map(|_| crate::VisualProvider::probe(&crate::ExrProvider, &file))
        .map(|probed| match probed {
            Some(Err(error)) => error.to_string(),
            other => panic!("{other:?}"),
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        refusals.into_iter().collect::<Vec<_>>(),
        ["malformed: a header holds a channel list besides `channels`: `Winnnels`"]
    );
}

/// An extra channel list is always refused as malformed, independent of the reader's hash order.
#[cfg(feature = "exr")]
#[test]
fn an_exr_header_with_a_second_channel_list_is_refused_the_same_way_every_time() {
    use base64::Engine as _;
    let file = base64::engine::general_purpose::STANDARD
        .decode([
        "di8xAQIAAABjaGFubmVscwBjaGxpc3QASQAAAEEAAgAAAAAAAAABAAAAAQAAAEIAAgAAAAAAAAABAAAAAQAAAEcAAg",
        "AAAAAAAAABAAAAAQAAAFIAAgAAAAAAAAABAAAAAQAAAABjb21wcmFubmVsc2xzAGNobGlzdABJAAAAQQACAAAAAAAA",
        "AAEAAAACAAAAQgACAAAAAAAAAAEAAAABAAAARwACAAAAAAAAAAEAAAABAAAAUgACAAAAAAAAAAEAAAABAAAAAGNvbX",
        "ByYW5uZWxzAGNobGlzdABJAAAAQQACAAAAAAAAAAEAAABCAAEAAAACAAAAAAAAAAEAAAABAAAARwACAAAAAAAAAAEA",
        "AAABAAAAUgACAAAAAAAAAAEAAAABAAAAAGNvbXByZXNzaW9uAGNvbXByZXNzaW9uAAEAAAAAZGF0YVdpbmRvdwBib3",
        "gyaQAQAAAAAAAAAAAAAAADAAAAAQAAAGRpc3BsYXlXaW4AY2hsaXN0AEkAAABBAAIAAAAAAAAAAQAAAAEAAABCAAIA",
        "AAAAAAAAAQAAAAEAAABHAAIAAAAAAAAAAQAAAAEAAABSAAIAAAAAAAAAAQAAAAEAAAAAY29tcHJlc3Npb24AY29tcH",
        "Jlc3Npb24AAQAAAABkYXRhV2luZG93AGJveDJpABAAAAAAAAAAAAAAAAMAAAABAAAAZGlzcGxheVdpbmRvdwBib3gy",
        "aQAQAAAAAAAAAAAAAAADAAAAAQAAAAAAAQAAAAAAAABsaW4AAEEAAgAAAAAAAAA/AABZ////ZGF0YVc=",
        ]
        .concat())
        .expect("base64");
    let refusals = (0..64)
        .map(|_| crate::VisualProvider::probe(&crate::ExrProvider, &file))
        .map(|probed| match probed {
            Some(Err(error)) => error.to_string(),
            other => panic!("{other:?}"),
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(
        refusals
            .iter()
            .all(|refusal| refusal.starts_with("malformed")),
        "{refusals:?}"
    );
}

#[cfg(feature = "exr")]
#[test]
fn exr_images_keep_values_beyond_one_negative_ones_and_alpha() {
    // One premultiplied image as 32-bit and half floats (tests/corpus/generate/extensions-exr.py).
    let pixels = [
        [2.0, 0.5, -0.25, 1.0],
        [0.0, 0.0, 0.0, 0.0],
        [0.5, 0.5, 0.5, 0.5],
        [4.0, 0.25, 0.125, 1.0],
    ];
    let expected = (0..2)
        .flat_map(|y| (0..4).flat_map(move |x| pixels[(x + y) % 4]))
        .collect::<Vec<f32>>();
    for (name, precision) in [("float.exr", true), ("half.exr", false)] {
        let (_, report) = Registry::with_defaults()
            .probe(&bytes(name))
            .expect("claimed")
            .expect("probe");
        assert_eq!(report.format, Format::Exr, "{name}");
        assert_eq!((report.width, report.height), (4, 2), "{name}");
        assert_eq!(report.timing, Timing::Static, "{name}");
        let color = report.color.expect("an OpenEXR image is linear");
        assert_eq!(color.primaries, Some(alpha2_model::LinearPrimaries::Bt709));
        assert_eq!(color.origin, crate::ColorOrigin::FormatDefault);
        assert_eq!(
            report.diagnostics,
            if precision {
                vec![Diagnostic::ReducedPrecision]
            } else {
                Vec::new()
            },
            "{name}"
        );
        assert_eq!(exr_frame(bytes(name), None), expected, "{name}");
    }
}

#[cfg(feature = "exr")]
#[test]
fn exr_data_windows_sit_in_their_display_window() {
    let report = exr_source(bytes("window.exr"), None);
    assert_eq!((report.width, report.height), (4, 3));
    let frame = exr_frame(bytes("window.exr"), None);
    let pixel =
        |x: usize, y: usize| <[f32; 4]>::try_from(&frame[(y * 4 + x) * 4..][..4]).expect("pixel");
    assert_eq!(pixel(1, 1), [1.0, 0.25, 0.0, 1.0]);
    assert_eq!(pixel(2, 1), [0.5, 0.5, 2.0, 1.0]);
    assert_eq!(pixel(1, 2), [0.0, 1.0, 0.5, 1.0]);
    assert_eq!(pixel(2, 2), [1.0, 0.0, 0.5, 1.0]);
    for (x, y) in [
        (0, 0),
        (3, 0),
        (0, 1),
        (3, 1),
        (0, 2),
        (3, 2),
        (1, 0),
        (2, 0),
    ] {
        assert_eq!(pixel(x, y), [0.0; 4], "({x}, {y})");
    }
}

#[cfg(feature = "exr")]
#[test]
fn exr_non_finite_samples_are_zeroed_and_reported() {
    let report = exr_source(bytes("nonfinite.exr"), None);
    assert!(
        report
            .diagnostics
            .contains(&Diagnostic::NonFiniteSamples { count: 3 })
    );
    assert_eq!(
        exr_frame(bytes("nonfinite.exr"), None),
        [0.0, 0.0, 0.0, 1.0, 0.5, 0.5, 0.5, 1.0]
    );
}

/// An RGB(A) OpenEXR file, half floats unless `float`.
#[cfg(feature = "exr")]
fn written_exr(
    width: usize,
    channels: &[(&str, Vec<f32>)],
    float: bool,
    setup: impl FnOnce(
        &mut exr::prelude::Image<
            exr::prelude::Layer<exr::prelude::AnyChannels<exr::prelude::FlatSamples>>,
        >,
    ),
) -> Arc<[u8]> {
    use exr::prelude::{AnyChannel, AnyChannels, FlatSamples, Image, WritableImage as _};
    let list = channels
        .iter()
        .map(|(name, values)| {
            let samples = if float {
                FlatSamples::F32(values.clone())
            } else {
                FlatSamples::F16(
                    values
                        .iter()
                        .map(|value| half::f16::from_f32(*value))
                        .collect(),
                )
            };
            AnyChannel::new(*name, samples)
        })
        .collect();
    let height = channels[0].1.len() / width;
    let mut image = Image::from_channels((width, height), AnyChannels::sort(list));
    setup(&mut image);
    let mut buffer = std::io::Cursor::new(Vec::new());
    image
        .write()
        .non_parallel()
        .to_buffered(&mut buffer)
        .expect("write");
    buffer.into_inner().into()
}

#[cfg(feature = "exr")]
#[test]
fn exr_compressions_and_tiles_read_the_same_pixels() {
    use exr::prelude::{Blocks, Compression, LineOrder, ReadChannels as _, ReadLayers as _, Vec2};
    // Sixteen distinct half floats per channel, over and under the SDR range.
    let ramp = |offset: f32| {
        (0..64)
            .map(|at| (at as f32).mul_add(0.125, offset))
            .collect::<Vec<_>>()
    };
    let channels = [
        ("R", ramp(-1.0)),
        ("G", ramp(0.0)),
        ("B", ramp(2.0)),
        ("A", vec![1.0; 64]),
    ];
    let reference = exr_frame(written_exr(8, &channels, false, |_| {}), None);
    assert_eq!(reference[..4], [-1.0, 0.0, 2.0, 1.0]);
    for compression in [
        Compression::RLE,
        Compression::ZIP1,
        Compression::ZIP16,
        Compression::PIZ,
        Compression::PXR24,
    ] {
        for blocks in [Blocks::ScanLines, Blocks::Tiles(Vec2(4, 4))] {
            let file = written_exr(8, &channels, false, |image| {
                image.layer_data.encoding.compression = compression;
                image.layer_data.encoding.blocks = blocks;
                if blocks == Blocks::ScanLines {
                    image.layer_data.encoding.line_order = LineOrder::Increasing;
                }
            });
            assert_eq!(
                exr_frame(file, None),
                reference,
                "{compression:?} {blocks:?}"
            );
        }
    }
    // Lossy compressions must still match what they decode to exactly.
    for compression in [
        Compression::B44,
        Compression::B44A,
        Compression::DWAA(None),
        Compression::DWAB(None),
    ] {
        let file = written_exr(8, &channels, false, |image| {
            image.layer_data.encoding.compression = compression;
            image.layer_data.encoding.line_order = LineOrder::Increasing;
        });
        let decoded = exr::prelude::read()
            .no_deep_data()
            .largest_resolution_level()
            .all_channels()
            .first_valid_layer()
            .all_attributes()
            .from_buffered(std::io::Cursor::new(file.as_ref()))
            .expect("the exr crate reads it");
        let frame = exr_frame(file, None);
        for (index, channel) in decoded.layer_data.channel_data.list.iter().enumerate() {
            let slot = ["R", "G", "B", "A"]
                .iter()
                .position(|name| channel.name.to_string() == *name)
                .expect("an RGBA channel");
            let values = channel.sample_data.values_as_f32().collect::<Vec<_>>();
            for (at, value) in values.iter().enumerate() {
                assert_eq!(
                    frame[at * 4 + slot],
                    *value,
                    "{compression:?} channel {index} sample {at}"
                );
            }
        }
    }
}

#[cfg(feature = "exr")]
#[test]
fn exr_primaries_come_from_the_file_or_the_project_and_become_bt709() {
    use alpha2_model::LinearPrimaries;
    use exr::meta::attribute::Chromaticities;
    use exr::prelude::Vec2;
    // ACEScg to linear BT.709 with Bradford adaptation, as published by the ACES project.
    let ap1 = crate::exr::matrix_to_bt709(LinearPrimaries::AcesAp1).expect("not BT.709");
    let published = [
        [1.7051, -0.6218, -0.0833],
        [-0.1303, 1.1408, -0.0105],
        [-0.0240, -0.1290, 1.1530],
    ];
    for (row, expected) in ap1.iter().zip(published) {
        for (value, expected) in row.iter().zip(expected) {
            assert!((value - expected).abs() < 2e-4, "{ap1:?}");
        }
    }
    assert!(crate::exr::matrix_to_bt709(LinearPrimaries::Bt709).is_none());
    // Each matrix keeps white white.
    for primaries in [
        LinearPrimaries::Bt2020,
        LinearPrimaries::P3D65,
        LinearPrimaries::AcesAp0,
        LinearPrimaries::AcesAp1,
    ] {
        let matrix = crate::exr::matrix_to_bt709(primaries).expect("matrix");
        for row in matrix {
            assert!(
                (row.iter().sum::<f32>() - 1.0).abs() < 1e-4,
                "{primaries:?}"
            );
        }
    }

    let channels = [("R", vec![1.0]), ("G", vec![0.0]), ("B", vec![0.0])];
    let declared = |image: &mut exr::prelude::Image<_>| {
        image.attributes.chromaticities = Some(Chromaticities {
            red: Vec2(0.713, 0.293),
            green: Vec2(0.165, 0.830),
            blue: Vec2(0.128, 0.044),
            white: Vec2(0.32168, 0.33767),
        });
    };
    let file = written_exr(1, &channels, true, declared);
    let color = exr_source(Arc::clone(&file), None).color.expect("color");
    assert_eq!(color.primaries, Some(LinearPrimaries::AcesAp1));
    assert_eq!(color.origin, crate::ColorOrigin::File);
    let red = exr_frame(Arc::clone(&file), None);
    for (value, expected) in red.iter().zip([1.7051, -0.1303, -0.0240, 1.0]) {
        assert!((value - expected).abs() < 2e-3, "{red:?}");
    }
    // The project's primaries override the file's.
    let color = exr_source(Arc::clone(&file), Some(LinearPrimaries::Bt709))
        .color
        .expect("color");
    assert_eq!(color.origin, crate::ColorOrigin::Project);
    assert_eq!(
        exr_frame(file, Some(LinearPrimaries::Bt709)),
        [1.0, 0.0, 0.0, 1.0]
    );
}

#[cfg(feature = "exr")]
#[test]
fn exr_float_samples_beyond_half_range_are_clamped_and_reported() {
    let channels = [
        ("R", vec![1.0e6, 1.0]),
        ("G", vec![-1.0e6, 1.0]),
        ("B", vec![0.5, 1.0]),
    ];
    let file = written_exr(2, &channels, true, |_| {});
    let report = exr_source(Arc::clone(&file), None);
    assert!(
        report
            .diagnostics
            .contains(&Diagnostic::OutOfHalfRange { count: 2 })
    );
    assert!(report.diagnostics.contains(&Diagnostic::ReducedPrecision));
    assert_eq!(exr_frame(file, None)[..4], [65504.0, -65504.0, 0.5, 1.0]);
}

#[cfg(feature = "exr")]
#[test]
fn exr_luminance_images_are_gray_and_other_channels_are_reported() {
    let channels = [("Y", vec![0.25, 3.0]), ("Z", vec![10.0, 20.0])];
    let file = written_exr(2, &channels, false, |_| {});
    let report = exr_source(Arc::clone(&file), None);
    assert!(report.diagnostics.iter().any(|diagnostic| matches!(
        diagnostic,
        Diagnostic::UnsupportedFeature { path, count: 1, .. } if path == "/channels/Z"
    )));
    assert_eq!(
        exr_frame(file, None),
        [0.25, 0.25, 0.25, 1.0, 3.0, 3.0, 3.0, 1.0]
    );
    // Neither RGB nor Y: nothing to show.
    let depth = written_exr(1, &[("Z", vec![1.0])], true, |_| {});
    assert!(matches!(
        Registry::with_defaults().probe(&depth),
        Some(Err(ExtensionError::Unsupported(_)))
    ));
}

#[cfg(all(feature = "exr", feature = "image-sequence"))]
#[test]
fn exr_sequences_play_their_frames_and_refuse_mixed_formats() {
    let files = Files {
        files: [
            "sequence_0001.exr",
            "sequence_0002.exr",
            "sequence_0007.png",
        ]
        .into_iter()
        .map(|name| (name.to_owned(), bytes(name)))
        .collect(),
        fonts: Vec::new(),
    };
    let registry = Registry::with_defaults();
    let exr = |frames: &[Option<&str>], missing, primaries| ProviderSource::ImageSequence {
        frames: frames
            .iter()
            .map(|frame| frame.map(str::to_owned))
            .collect(),
        frame_rate: FrameRate::new(10, 1).expect("rate"),
        start_number: 1,
        missing,
        primaries,
    };
    let mut source = registry
        .open(
            &exr(
                &[Some("sequence_0001.exr"), None, Some("sequence_0002.exr")],
                MissingFrames::Blank,
                None,
            ),
            None,
            Arc::new(files.clone()),
        )
        .expect("open");
    assert_eq!(source.report().format, Format::ExrSequence);
    assert!(source.report().color.is_some());
    let value = |source: &mut Box<dyn crate::VisualSource>, time| {
        linear(&source.render(ms(time), (0, 0)).expect("frame"))[..4].to_vec()
    };
    assert_eq!(value(&mut source, 0), [0.25, 0.25, 0.25, 1.0]);
    assert_eq!(value(&mut source, 100), [0.0; 4]);
    assert_eq!(value(&mut source, 200), [0.75, 0.75, 0.75, 1.0]);
    let mut mixed = registry
        .open(
            &exr(
                &[Some("sequence_0001.exr"), Some("sequence_0007.png")],
                MissingFrames::Reject,
                None,
            ),
            None,
            Arc::new(files.clone()),
        )
        .expect("open");
    assert!(matches!(
        mixed.render(ms(100), (0, 0)),
        Err(ExtensionError::Mismatch(_))
    ));
    // Primaries are for OpenEXR frames.
    assert!(matches!(
        registry.open(
            &exr(
                &[Some("sequence_0007.png")],
                MissingFrames::Reject,
                Some(alpha2_model::LinearPrimaries::Bt2020)
            ),
            None,
            Arc::new(files.clone())
        ),
        Err(ExtensionError::Mismatch(_))
    ));
}

#[cfg(feature = "exr")]
#[test]
fn exr_reads_only_the_part_it_shows() {
    use exr::prelude::{
        AnyChannel, AnyChannels, FlatSamples, Image, Layer, LayerAttributes, Vec2,
        WritableImage as _,
    };
    let layer = |name: &str, value: f32| {
        let samples = || FlatSamples::F16(vec![half::f16::from_f32(value); 64]);
        Layer::new(
            Vec2(8, 8),
            LayerAttributes::named(name),
            exr::prelude::Encoding::FAST_LOSSLESS,
            AnyChannels::sort(
                ["B", "G", "R"]
                    .into_iter()
                    .map(|channel| AnyChannel::new(channel, samples()))
                    .collect(),
            ),
        )
    };
    let image = Image::from_layers(
        exr::prelude::ImageAttributes::new(exr::prelude::IntegerBounds::from_dimensions((8, 8))),
        vec![layer("beauty", 0.5), layer("other", 2.0)],
    );
    let mut buffer = std::io::Cursor::new(Vec::new());
    image
        .write()
        .non_parallel()
        .to_buffered(&mut buffer)
        .expect("write");
    let mut file = buffer.into_inner();
    // Corrupt only the second part's chunk offsets; reading the first part must not notice.
    let meta =
        exr::meta::MetaData::read_from_buffered(std::io::Cursor::new(&file), false).expect("meta");
    let chunks = meta
        .headers
        .iter()
        .map(|header| header.chunk_count)
        .collect::<Vec<_>>();
    let total = chunks.iter().sum::<usize>();
    let offsets_at = {
        // The offset tables end where the lowest offset they hold begins.
        let read = |at: usize| u64::from_le_bytes(file[at..at + 8].try_into().expect("8 bytes"));
        let mut start = None;
        for at in 0..file.len() - total * 8 {
            let lowest = (0..total)
                .map(|index| read(at + index * 8))
                .min()
                .unwrap_or(0);
            if usize::try_from(lowest).ok() == Some(at + total * 8) {
                start = Some(at);
                break;
            }
        }
        start.expect("offset tables")
    };
    for index in chunks[0]..total {
        let at = offsets_at + index * 8;
        file[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    }
    let (_, report) = Registry::with_defaults()
        .probe(&file)
        .expect("claimed")
        .expect("the first part reads");
    assert!(
        report.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            Diagnostic::UnsupportedFeature { count: 1, .. }
        ))
    );
    let shown = exr_frame(file.into(), None);
    assert_eq!(shown[..4], [0.5, 0.5, 0.5, 1.0]);
}

#[cfg(feature = "exr")]
#[test]
fn exr_chromaticities_that_define_no_color_space_are_left_out_and_reported() {
    use alpha2_model::LinearPrimaries;
    use exr::meta::attribute::Chromaticities;
    use exr::prelude::Vec2;
    let channels = [
        ("R", vec![0.0, 1.0]),
        ("G", vec![0.0, 1.0]),
        ("B", vec![0.0, 1.0]),
    ];
    let d65 = Vec2(0.3127, 0.3290);
    for (what, red, green, blue, white) in [
        (
            "one point",
            Vec2(0.3, 0.3),
            Vec2(0.3, 0.3),
            Vec2(0.3, 0.3),
            Vec2(0.3, 0.3),
        ),
        (
            "one line",
            Vec2(0.2, 0.2),
            Vec2(0.4, 0.4),
            Vec2(0.3, 0.3),
            d65,
        ),
        (
            "all zero",
            Vec2(0.0, 0.0),
            Vec2(0.0, 0.0),
            Vec2(0.0, 0.0),
            Vec2(0.0, 0.0),
        ),
    ] {
        let file = written_exr(2, &channels, false, |image| {
            image.attributes.chromaticities = Some(Chromaticities {
                red,
                green,
                blue,
                white,
            });
        });
        let report = exr_source(Arc::clone(&file), None);
        // OpenEXR's default, as for a file that declares none.
        let color = report.color.expect("color");
        assert_eq!(color.primaries, Some(LinearPrimaries::Bt709), "{what}");
        assert_eq!(color.origin, crate::ColorOrigin::FormatDefault, "{what}");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| matches!(diagnostic, Diagnostic::UnsupportedFeature { path, .. } if path == "/chromaticities")),
            "{what}: {:?}",
            report.diagnostics
        );
        assert_eq!(
            exr_frame(file, None),
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            "{what}"
        );
    }
}

#[cfg(feature = "exr")]
fn exr_outcomes(file: &[u8]) -> (String, String) {
    let file: Arc<[u8]> = file.into();
    let probed = match Registry::with_defaults().probe(&file) {
        Some(Ok(_)) => "ok".to_owned(),
        Some(Err(error)) => error.to_string(),
        None => "not claimed".to_owned(),
    };
    let opened = Registry::with_defaults()
        .open(
            &ProviderSource::Exr { primaries: None },
            Some(file),
            Arc::new(NoResources),
        )
        .map_or_else(|error| error.to_string(), |_| "ok".to_owned());
    (probed, opened)
}

#[cfg(feature = "exr")]
fn exr_block_refused(file: &[u8], what: &str) {
    let (probed, opened) = exr_outcomes(file);
    for outcome in [probed, opened] {
        assert!(
            outcome.starts_with("too large: the shown part decodes blocks of")
                && outcome.contains("more than 268435456"),
            "{what}: {outcome}"
        );
    }
}

#[cfg(feature = "exr")]
#[test]
fn an_exr_part_whose_blocks_hold_too_many_channels_is_refused_before_a_chunk_is_read() {
    use super::hostile::{ExrChunks, ExrPart, exr_file};
    let tile = |width, height, extra, chunks| ExrPart {
        width,
        height,
        extra,
        tiled: true,
        chunks,
    };
    exr_block_refused(
        &exr_file(&[tile(3840, 2160, 400, ExrChunks::Empty)]),
        "400 channels",
    );
    exr_block_refused(
        &exr_file(&[tile(3840, 2160, 60_000, ExrChunks::Empty)]),
        "60000 channels",
    );
    exr_block_refused(
        &exr_file(&[tile(3840, 2160, 400, ExrChunks::Claim(2_000_000_000))]),
        "a chunk that claims 2 GB",
    );
    exr_block_refused(
        &exr_file(&[tile(1920, 1080, 40, ExrChunks::Zeros)]),
        "a valid tile of 40 extra channels",
    );
}

#[cfg(feature = "exr")]
#[test]
fn a_heavy_part_that_is_not_shown_does_not_refuse_the_file() {
    use super::hostile::{ExrChunks, ExrPart, exr_file};
    let shown = ExrPart {
        width: 64,
        height: 32,
        extra: 0,
        tiled: false,
        chunks: ExrChunks::Zeros,
    };
    let heavy = |extra, chunks| ExrPart {
        width: 3840,
        height: 2160,
        extra,
        tiled: true,
        chunks,
    };
    for data_part in [
        heavy(36, ExrChunks::Empty),
        heavy(400, ExrChunks::Claim(2_000_000_000)),
        ExrPart {
            tiled: false,
            ..heavy(36, ExrChunks::Empty)
        },
    ] {
        let report = exr_source(exr_file(&[shown, data_part]).into(), None);
        assert_eq!((report.width, report.height), (64, 32));
        assert!(matches!(
            &report.diagnostics[..],
            [Diagnostic::UnsupportedFeature { feature, count: 1, .. }]
                if feature == "more than one part"
        ));
    }

    for file in [
        exr_file(&[heavy(36, ExrChunks::Empty), shown]),
        exr_file(&[heavy(36, ExrChunks::Empty)]),
    ] {
        let (probed, opened) = exr_outcomes(&file);
        assert_eq!(probed, opened);
        assert!(
            opened.starts_with("too large: ")
                && opened.contains("39 channels")
                && opened.contains("3 are shown")
                && opened.contains("a part of their own"),
            "{opened}"
        );
    }
}

#[cfg(feature = "exr")]
#[test]
fn an_exr_scan_line_block_is_sized_by_its_lines_per_block() {
    use super::hostile::{ExrChunks, ExrPart, exr_file};
    // ZIP blocks are 16 lines: 3840 x 16 x (6 + 4 x 1000) bytes is just under 256 MiB.
    let lines = |extra| {
        exr_file(&[ExrPart {
            width: 3840,
            height: 32,
            extra,
            tiled: false,
            chunks: ExrChunks::Empty,
        }])
    };
    let (probed, opened) = exr_outcomes(&lines(1000));
    assert!(!probed.starts_with("too large") && !opened.starts_with("too large"));
    exr_block_refused(&lines(1100), "1100 channels in scan lines");
}

#[cfg(feature = "exr")]
#[test]
fn exr_scan_lines_with_many_extra_channels_open_with_the_same_pixels() {
    use exr::prelude::{AnyChannels, Compression, FlatSamples, Image, Layer};
    let ramp = |offset: f32| {
        (0..64)
            .map(|at| (at as f32).mul_add(0.125, offset))
            .collect::<Vec<_>>()
    };
    let color = [("R", ramp(-1.0)), ("G", ramp(0.0)), ("B", ramp(2.0))];
    let mut wide = color.to_vec();
    let names = (0..40).map(|at| format!("c{at:02}")).collect::<Vec<_>>();
    wide.extend(names.iter().map(|name| (name.as_str(), ramp(5.0))));
    let zip = |image: &mut Image<Layer<AnyChannels<FlatSamples>>>| {
        image.layer_data.encoding.compression = Compression::ZIP16;
    };
    let reference = exr_frame(written_exr(8, &color, true, zip), None);
    let file = written_exr(8, &wide, true, zip);
    assert!(
        exr_source(Arc::clone(&file), None)
            .diagnostics
            .iter()
            .any(|diagnostic| matches!(
                diagnostic,
                Diagnostic::UnsupportedFeature { count: 40, .. }
            ))
    );
    assert_eq!(exr_frame(file, None), reference);
}

#[test]
fn a_b44_block_whose_deltas_wrap_decodes_without_a_panic() {
    use crate::VisualProvider as _;
    let bytes: Arc<[u8]> = super::hostile::exr_wrapping_b44().into();
    let probed = crate::ExrProvider.probe(&bytes).expect("claimed");
    assert!(
        matches!(&probed, Ok(_) | Err(ExtensionError::Malformed(_))),
        "{:?}",
        probed.err()
    );
    let opened = crate::ExrProvider.open(
        Arc::clone(&bytes),
        &ProviderSource::Exr { primaries: None },
        &NoResources,
    );
    assert!(
        matches!(&opened, Ok(_) | Err(ExtensionError::Malformed(_))),
        "{:?}",
        opened.err()
    );
}

#[cfg(feature = "exr")]
#[derive(Clone)]
struct Stored {
    name: &'static str,
    values: Vec<f32>,
    float: bool,
}

#[cfg(feature = "exr")]
#[derive(Clone, Copy)]
struct Windows {
    layer: (i32, i32),
    display: (i32, i32, usize, usize),
}

#[cfg(feature = "exr")]
fn exr_with(
    width: usize,
    channels: &[Stored],
    windows: Windows,
    compression: exr::prelude::Compression,
    blocks: exr::prelude::Blocks,
) -> Arc<[u8]> {
    use exr::prelude::{
        AnyChannel, AnyChannels, Blocks, FlatSamples, Image, IntegerBounds, LineOrder, Vec2,
        WritableImage as _,
    };
    let list = channels
        .iter()
        .map(|channel| {
            let samples = if channel.float {
                FlatSamples::F32(channel.values.clone())
            } else {
                FlatSamples::F16(
                    channel
                        .values
                        .iter()
                        .map(|value| half::f16::from_f32(*value))
                        .collect(),
                )
            };
            AnyChannel::new(channel.name, samples)
        })
        .collect();
    let height = channels[0].values.len() / width;
    let mut image = Image::from_channels((width, height), AnyChannels::sort(list));
    image.layer_data.encoding.compression = compression;
    image.layer_data.encoding.blocks = blocks;
    if blocks == Blocks::ScanLines {
        image.layer_data.encoding.line_order = LineOrder::Increasing;
    }
    image.layer_data.attributes.layer_position = Vec2(windows.layer.0, windows.layer.1);
    image.attributes.display_window = IntegerBounds::new(
        Vec2(windows.display.0, windows.display.1),
        Vec2(windows.display.2, windows.display.3),
    );
    let mut buffer = std::io::Cursor::new(Vec::new());
    image
        .write()
        .non_parallel()
        .to_buffered(&mut buffer)
        .expect("write");
    buffer.into_inner().into()
}

#[cfg(feature = "exr")]
fn pixel_alone(
    samples: [Option<f32>; 4],
    matrix: Option<&[[f32; 3]; 3]>,
    replaced: &mut [usize; 2],
) -> [u16; 4] {
    let mut value = |slot: usize, missing: f32| {
        samples[slot].map_or(missing, |value| {
            if value.is_finite() {
                value
            } else {
                replaced[0] += 1;
                0.0
            }
        })
    };
    let alpha = value(3, 1.0).clamp(0.0, 1.0);
    let mut rgb = [value(0, 0.0), value(1, 0.0), value(2, 0.0)];
    if let Some(matrix) = matrix {
        rgb = matrix.map(|row| row[0] * rgb[0] + row[1] * rgb[1] + row[2] * rgb[2]);
    }
    [rgb[0], rgb[1], rgb[2], alpha].map(|value| {
        if value.is_nan() {
            replaced[0] += 1;
            return 0;
        }
        let half = half::f16::from_f32(value);
        if half.is_infinite() {
            replaced[1] += 1;
            return if value > 0.0 {
                half::f16::MAX
            } else {
                half::f16::MIN
            }
            .to_bits();
        }
        half.to_bits()
    })
}

#[cfg(feature = "exr")]
fn pixel_by_pixel(
    width: usize,
    channels: &[Stored],
    windows: Windows,
    matrix: Option<&[[f32; 3]; 3]>,
) -> (Vec<u16>, [usize; 2]) {
    let find = |name: &str| channels.iter().position(|channel| channel.name == name);
    let color = match (find("R"), find("G"), find("B"), find("Y")) {
        (Some(red), Some(green), Some(blue), _) => [red, green, blue],
        (_, _, _, Some(luma)) => [luma; 3],
        _ => panic!("no color channels"),
    };
    let shown = [Some(color[0]), Some(color[1]), Some(color[2]), find("A")];
    let height = channels[0].values.len() / width;
    let (left, top, display_width, display_height) = windows.display;
    let mut pixels = vec![0_u16; display_width * display_height * 4];
    let mut replaced = [0; 2];
    let shown_at = |layer: i32, origin: i32, at: usize, size: usize| {
        let position = i64::from(layer) - i64::from(origin) + i64::try_from(at).ok()?;
        usize::try_from(position).ok().filter(|at| *at < size)
    };
    for data_y in 0..height {
        for data_x in 0..width {
            let (Some(x), Some(y)) = (
                shown_at(windows.layer.0, left, data_x, display_width),
                shown_at(windows.layer.1, top, data_y, display_height),
            ) else {
                continue;
            };
            let samples = shown.map(|channel| {
                channel.map(|channel| {
                    let stored = &channels[channel];
                    let value = stored.values[data_y * width + data_x];
                    if stored.float {
                        value
                    } else {
                        half::f16::from_f32(value).to_f32()
                    }
                })
            });
            let at = (y * display_width + x) * 4;
            pixels[at..at + 4].copy_from_slice(&pixel_alone(samples, matrix, &mut replaced));
        }
    }
    (pixels, replaced)
}

#[cfg(feature = "exr")]
fn assert_decodes_pixel_by_pixel(
    what: &str,
    file: Arc<[u8]>,
    primaries: Option<alpha2_model::LinearPrimaries>,
    expected: &(Vec<u16>, [usize; 2]),
) {
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Exr { primaries },
            Some(file),
            Arc::new(NoResources),
        )
        .expect("open");
    let replaced = source
        .report()
        .diagnostics
        .iter()
        .fold([0; 2], |mut replaced, diagnostic| {
            match diagnostic {
                Diagnostic::NonFiniteSamples { count } => replaced[0] = *count,
                Diagnostic::OutOfHalfRange { count } => replaced[1] = *count,
                _ => {}
            }
            replaced
        });
    assert_eq!(replaced, expected.1, "{what}: samples replaced");
    let frame = source.render(ms(0), (0, 0)).expect("frame");
    let FramePixels::LinearF16(halves) = &frame.pixels else {
        panic!("{what}: an OpenEXR frame is linear half floats");
    };
    assert_eq!(halves.len(), expected.0.len(), "{what}");
    let differs = halves
        .iter()
        .zip(&expected.0)
        .position(|(decoded, expected)| decoded != expected);
    assert_eq!(
        differs.map(|at| (at / 4, at % 4, halves[at], expected.0[at])),
        None,
        "{what}: (pixel, channel, decoded, expected)"
    );
}

#[cfg(feature = "exr")]
struct Conversion {
    primaries: Option<alpha2_model::LinearPrimaries>,
    matrix: Option<[[f32; 3]; 3]>,
}

#[cfg(feature = "exr")]
fn exr_conversions() -> [Conversion; 2] {
    let ap1 = alpha2_model::LinearPrimaries::AcesAp1;
    [
        Conversion {
            primaries: None,
            matrix: None,
        },
        Conversion {
            primaries: Some(ap1),
            matrix: crate::exr::matrix_to_bt709(ap1),
        },
    ]
}

#[cfg(feature = "exr")]
#[test]
fn every_half_float_decodes_to_what_its_pixel_alone_becomes() {
    use exr::prelude::{Blocks, Compression};
    let whole = Windows {
        layer: (0, 0),
        display: (0, 0, 256, 256),
    };
    let halves = |name, step: u16, offset: u16| Stored {
        name,
        values: (0..=u16::MAX)
            .map(|at| half::f16::from_bits(at.wrapping_mul(step).wrapping_add(offset)).to_f32())
            .collect(),
        float: false,
    };
    let sets = [
        (
            "RGBA",
            vec![
                halves("R", 1, 0),
                halves("G", 3, 7),
                halves("B", 5, 11),
                halves("A", 40_503, 0),
            ],
        ),
        (
            "RGB",
            vec![halves("R", 1, 0), halves("G", 3, 7), halves("B", 5, 11)],
        ),
        ("Y", vec![halves("Y", 1, 0)]),
        ("YA", vec![halves("Y", 1, 0), halves("A", 40_503, 0)]),
    ];
    for (names, channels) in &sets {
        for Conversion { primaries, matrix } in exr_conversions() {
            assert_decodes_pixel_by_pixel(
                &format!("{names}, {primaries:?}"),
                exr_with(256, channels, whole, Compression::ZIP16, Blocks::ScanLines),
                primaries,
                &pixel_by_pixel(256, channels, whole, matrix.as_ref()),
            );
        }
    }
}

#[cfg(feature = "exr")]
fn exr_samples_at_the_edges_of_each_rule() -> Vec<(&'static str, Vec<Stored>)> {
    let edges = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        1.5,
        -0.25,
        1.0e-10,
        6.0e-5,
        65_504.0,
        65_519.0,
        65_520.0,
        -65_520.0,
        1.0e6,
        -1.0e6,
        f32::MAX,
        f32::MIN,
        f32::MIN_POSITIVE,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.333_333_34,
        2.718_281_7,
    ];
    let cycled = |name, phase: usize, float| Stored {
        name,
        values: (0..48)
            .map(|at| edges[(at * (phase * 2 + 1) + phase) % edges.len()])
            .collect(),
        float,
    };
    let color = |float| {
        vec![
            cycled("R", 0, float),
            cycled("G", 1, float),
            cycled("B", 2, float),
        ]
    };
    let with = |mut channels: Vec<Stored>, more: Stored| {
        channels.push(more);
        channels
    };
    vec![
        ("float RGBA", with(color(true), cycled("A", 3, true))),
        ("float RGB", color(true)),
        ("half RGB", color(false)),
        (
            "half RGB, float A",
            with(color(false), cycled("A", 3, true)),
        ),
        (
            "float Y, half A",
            vec![cycled("Y", 4, true), cycled("A", 3, false)],
        ),
        (
            "half RGBA beside a float channel",
            with(
                with(color(false), cycled("A", 3, false)),
                cycled("Z", 5, true),
            ),
        ),
    ]
}

#[cfg(feature = "exr")]
#[test]
fn exr_rows_in_any_window_and_layout_decode_to_what_each_pixel_alone_becomes() {
    use exr::prelude::{Blocks, Compression, Vec2};
    let windows = [
        ("the data window", (0, 0), (0, 0, 8, 6)),
        ("a display window inside the data", (0, 0), (2, 1, 5, 4)),
        ("a display window around the data", (0, 0), (-2, -3, 12, 10)),
        ("data across the left and top edges", (-3, -2), (0, 0, 8, 6)),
        (
            "data across the right and bottom edges",
            (5, 3),
            (0, 0, 8, 6),
        ),
        ("data outside the display window", (100, 100), (0, 0, 8, 6)),
    ];
    let layouts = [
        (Compression::Uncompressed, Blocks::ScanLines),
        (Compression::ZIP1, Blocks::ScanLines),
        (Compression::ZIP16, Blocks::ScanLines),
        (Compression::PIZ, Blocks::ScanLines),
        (Compression::ZIP16, Blocks::Tiles(Vec2(4, 4))),
        (Compression::PIZ, Blocks::Tiles(Vec2(3, 5))),
    ];
    for (names, channels) in &exr_samples_at_the_edges_of_each_rule() {
        for (place, layer, display) in windows {
            let windows = Windows { layer, display };
            for Conversion { primaries, matrix } in exr_conversions() {
                let expected = pixel_by_pixel(8, channels, windows, matrix.as_ref());
                for (compression, blocks) in layouts {
                    assert_decodes_pixel_by_pixel(
                        &format!("{names}, {place}, {primaries:?}, {compression:?} {blocks:?}"),
                        exr_with(8, channels, windows, compression, blocks),
                        primaries,
                        &expected,
                    );
                }
            }
        }
    }
}

#[cfg(feature = "exr")]
#[test]
fn an_exr_part_of_many_unshown_channels_is_refused_or_read_about_as_fast_as_its_colors() {
    use super::hostile::{ExrChunks, ExrPart, exr_file};
    let timed = |extra| {
        let file = exr_file(&[ExrPart {
            width: 1024,
            height: 1024,
            extra,
            tiled: false,
            chunks: ExrChunks::Zeros,
        }]);
        let start = std::time::Instant::now();
        let outcomes = exr_outcomes(&file);
        (outcomes, start.elapsed())
    };
    let ((probed, opened), colors) = timed(0);
    assert_eq!((probed.as_str(), opened.as_str()), ("ok", "ok"));
    let ((probed, opened), wide) = timed(300);
    if probed.starts_with("too large") && opened.starts_with("too large") {
        return;
    }
    assert!(
        wide < colors * 4,
        "300 float channels read in {wide:?} against {colors:?} for the colors alone \
         ({probed}, {opened})"
    );
}
