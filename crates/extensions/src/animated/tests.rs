use super::*;

fn corpus(name: &str) -> Arc<[u8]> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/extensions")
            .join(name),
    )
    .expect("corpus file")
    .into()
}

#[test]
fn a_restarted_decoder_reads_the_sources_file_without_copying_it() {
    for name in ["animation.gif", "animation.png", "animation.webp"] {
        let mut source = AnimatedSource::open(corpus(name), FrameShare::new(0)).expect("open");
        source.frame(2).expect("frame 2");
        source.frame(1).expect("frame 1, a restart");
        assert_eq!(
            Arc::strong_count(&source.shared.bytes),
            2,
            "{name}: the decoder shares the source's file"
        );
        let canvas = 48 * 32 * 4;
        assert_eq!(
            source.resident_bytes(),
            source.shared.bytes.len() + canvas + canvas,
            "{name}"
        );
    }
}

/// A GIF of 4x4 frames, each a distinct color, 100 ms each.
fn numbered_gif(frames: u8) -> Arc<[u8]> {
    let mut file = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut file, 4, 4, &[]).expect("encoder");
        encoder.set_repeat(gif::Repeat::Infinite).expect("repeat");
        for index in 0..frames {
            let mut pixels = [index, 255 - index, index / 2, 255].repeat(16);
            let mut frame = gif::Frame::from_rgba_speed(4, 4, &mut pixels, 30);
            frame.delay = 10;
            encoder.write_frame(&frame).expect("frame");
        }
    }
    file.into()
}

#[test]
fn kept_frames_are_the_ones_used_last_and_counted_once() {
    let file = numbered_gif(40);
    let frame_bytes = 4 * 4 * 4;
    let expected = {
        let mut all =
            AnimatedSource::open(Arc::clone(&file), FrameShare::new(usize::MAX)).expect("open");
        (0..40)
            .map(|index| all.frame(index).expect("frame"))
            .collect::<Vec<_>>()
    };
    let decodes = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counter = std::rc::Rc::clone(&decodes);
    let _watch = crate::progress::watch_progress(move || counter.set(counter.get() + 1));
    let mut source = AnimatedSource::open(
        Arc::clone(&file),
        FrameShare::new(file.len() + 4 * frame_bytes),
    )
    .expect("open");
    let mut play = |name: &str, order: &mut dyn Iterator<Item = usize>| {
        decodes.set(0);
        for index in order {
            let frame = source.frame(index).expect("frame");
            assert_eq!(frame, expected[index], "{name}: frame {index}");
            let kept = source.shared.kept().expect("kept");
            assert_eq!(
                kept.by_use.len(),
                kept.frames.len(),
                "{name}: after frame {index}, every frame kept is ordered by use once"
            );
            assert!(kept.bytes() <= 4 * frame_bytes, "{name}");
        }
        decodes.get()
    };
    assert!(play("forward", &mut (0..40)) <= 40);
    // Backward playback restarts once per four requests, not every request.
    let backward = play("backward", &mut (0..40).rev());
    assert!(backward <= 40 * 40 / 4 + 40, "backward decoded {backward}");
    let interleaved = play(
        "two clips",
        &mut (0..30).flat_map(|index| [index + 10, index]),
    );
    assert!(
        interleaved <= 2 * 40 * 40 / 4 + 80,
        "two clips decoded {interleaved}"
    );
}

#[test]
fn readers_share_what_opening_decoded_and_keep_their_own_decoders() {
    let file = numbered_gif(40);
    let frame_bytes = 4 * 4 * 4;
    let expected = {
        let mut all =
            AnimatedSource::open(Arc::clone(&file), FrameShare::new(usize::MAX)).expect("open");
        (0..40)
            .map(|index| all.frame(index).expect("frame"))
            .collect::<Vec<_>>()
    };
    let decodes = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counter = std::rc::Rc::clone(&decodes);
    let _watch = crate::progress::watch_progress(move || counter.set(counter.get() + 1));
    let first = AnimatedSource::open(
        Arc::clone(&file),
        FrameShare::new(file.len() + 8 * frame_bytes),
    )
    .expect("open");
    assert_eq!(decodes.get(), 40, "opening checks every frame once");
    decodes.set(0);
    let mut readers = (0..4)
        .map(|_| first.reader().expect("a reader"))
        .collect::<Vec<_>>();
    assert_eq!(decodes.get(), 0, "a reader decodes nothing to open");
    assert_eq!(Arc::strong_count(&first.shared), 5, "one animation shared");
    assert_eq!(
        Arc::strong_count(&first.shared.bytes),
        2,
        "the test's file and the one copy"
    );
    let time = |index: usize| {
        MediaTime::from_ticks(i64::try_from(index).expect("index") * TICKS_PER_SECOND / 10)
    };
    // Readers playing forward ten frames apart never restart each other.
    for step in 0..10 {
        for (reader, source) in readers.iter_mut().enumerate() {
            let index = reader * 10 + step;
            let frame = source.render(time(index), (4, 4)).expect("frame");
            let FramePixels::Rgba8(pixels) = frame.pixels else {
                panic!("RGBA8 frames");
            };
            assert_eq!(pixels, expected[index], "reader {reader} at frame {index}");
        }
    }
    assert!(
        decodes.get() <= 10 + 20 + 30 + 40,
        "four readers decoded {}",
        decodes.get()
    );
    let shared = first.shared_bytes();
    assert_eq!(
        shared,
        file.len() + 8 * frame_bytes,
        "one budget of kept frames"
    );
    for source in &readers {
        assert_eq!(source.shared_bytes(), shared);
        assert_eq!(
            source.resident_bytes(),
            shared + frame_bytes,
            "and its own decoder"
        );
    }
    assert_eq!(
        first.resident_bytes(),
        shared,
        "the first never decoded again"
    );
}

#[test]
fn a_reader_decoding_does_not_hold_up_another() {
    let file = numbered_gif(40);
    let share = FrameShare::new(file.len() + 8 * 4 * 4 * 4);
    let first = AnimatedSource::open(file, share).expect("open");
    let mut decoding = first.reader().expect("a reader");
    let mut other = first.reader().expect("a reader");
    let (entered, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let hold = std::cell::RefCell::new(Some((entered, released)));
        let _watch = crate::progress::watch_progress(move || {
            if let Some((entered, released)) = hold.borrow_mut().take() {
                entered.send(()).ok();
                released.recv().ok();
            }
        });
        // Not kept: decoded from the file's start.
        decoding
            .render(MediaTime::from_ticks(30 * TICKS_PER_SECOND / 10), (4, 4))
            .map(|frame| frame.index)
    });
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the reader started decoding");
    let (done, done_rx) = std::sync::mpsc::channel();
    let kept = std::thread::spawn(move || {
        done.send(
            other
                .render(MediaTime::ZERO, (4, 4))
                .map(|frame| frame.index),
        )
        .ok();
    });
    let answered = done_rx.recv_timeout(std::time::Duration::from_secs(10));
    release.send(()).ok();
    assert_eq!(thread.join().expect("decoding").expect("frame 30"), 30);
    kept.join().expect("kept");
    assert_eq!(
        answered
            .expect("a kept frame while another reader decodes")
            .expect("frame 0"),
        0
    );
}

#[test]
fn sources_of_one_share_give_up_frames_when_it_shrinks() {
    let file = numbered_gif(40);
    let frame_bytes = 4 * 4 * 4;
    let share = FrameShare::new(file.len() + 40 * frame_bytes);
    let mut sources =
        [(); 2].map(|()| AnimatedSource::open(Arc::clone(&file), share.clone()).expect("open"));
    for source in &mut sources {
        source.frame(0).expect("frame 0");
        assert_eq!(source.resident_bytes(), file.len() + 40 * frame_bytes);
    }
    share.set(file.len() + 5 * frame_bytes);
    for source in &mut sources {
        source.frame(1).expect("a kept frame");
        assert_eq!(source.resident_bytes(), file.len() + 5 * frame_bytes);
    }
    share.set(file.len() + 9 * frame_bytes);
    for source in &mut sources {
        for index in 0..40 {
            source.frame(index).expect("frame");
        }
        assert_eq!(source.shared_bytes(), file.len() + 9 * frame_bytes);
    }
}

#[test]
fn a_share_smaller_than_a_frame_decodes_each_frame_once_forward() {
    let file = numbered_gif(40);
    let decodes = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counter = std::rc::Rc::clone(&decodes);
    let _watch = crate::progress::watch_progress(move || counter.set(counter.get() + 1));
    let first = AnimatedSource::open(Arc::clone(&file), FrameShare::new(1)).expect("open");
    let mut readers = [(); 2].map(|()| first.reader().expect("a reader"));
    decodes.set(0);
    for index in 0..40 {
        for source in &mut readers {
            let time = MediaTime::from_ticks(index * TICKS_PER_SECOND / 10);
            for _ in 0..3 {
                source.render(time, (4, 4)).expect("frame");
            }
        }
    }
    assert_eq!(decodes.get(), 2 * 40);
    assert_eq!(first.resident_bytes(), file.len());
    let decoder_and_shown_frame = 2 * 4 * 4 * 4;
    for source in &readers {
        assert_eq!(
            source.resident_bytes(),
            file.len() + decoder_and_shown_frame
        );
    }
}

#[test]
fn a_cancelled_frame_leaves_the_reader_in_step() {
    let file = numbered_gif(40);
    let shared_nothing = FrameShare::new(0);
    let expected = AnimatedSource::open(Arc::clone(&file), shared_nothing.clone())
        .expect("open")
        .frame(20)
        .expect("frame");
    let mut source = AnimatedSource::open(file, shared_nothing).expect("open");
    for stops_after in [0, 7, 20] {
        source.cursor = None;
        source.shown = None;
        let steps = std::sync::atomic::AtomicUsize::new(0);
        let watch = crate::watch_cancel(Arc::new(move || {
            steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= stops_after
        }));
        assert_eq!(source.frame(20), Err(ExtensionError::Cancelled));
        drop(watch);
        assert_eq!(source.frame(20).as_ref(), Ok(&expected), "{stops_after}");
    }
}

#[test]
fn a_cancelled_open_ends_at_the_next_frame() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let _watch = crate::watch_cancel(Arc::new(move || {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 2
    }));
    let opened = AnimatedSource::open(numbered_gif(40), FrameShare::default());
    assert_eq!(opened.err(), Some(ExtensionError::Cancelled));
    assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 3);
}

fn decodes_of(work: impl FnOnce()) -> usize {
    let decodes = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counter = std::rc::Rc::clone(&decodes);
    let _watch = crate::progress::watch_progress(move || counter.set(counter.get() + 1));
    work();
    decodes.get()
}

#[test]
fn a_late_frame_starts_at_a_resume_point() {
    let frame_bytes = 4 * 4 * 4;
    let file = numbered_gif(255);
    let share = FrameShare::new(file.len() + 30 * frame_bytes);
    let mut source = AnimatedSource::open(file, share).expect("open");
    let first = decodes_of(|| {
        source.frame(0).expect("frame 0");
    });
    assert_eq!(first, 0);
    let late = decodes_of(|| {
        source.frame(250).expect("frame 250");
    });
    assert!(late <= 255 / 8, "{late} frames composited for the 251st");
}

fn mixed_gif(frames: u16) -> Arc<[u8]> {
    let mut file = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut file, 16, 16, &[]).expect("encoder");
        for index in 0..frames {
            let mut frame = gif::Frame::from_rgba_speed(8, 8, &mut mixed_picture(index), 30);
            (frame.left, frame.top) = (index % 9, index * 5 % 9);
            frame.delay = 10;
            frame.dispose = [
                gif::DisposalMethod::Keep,
                gif::DisposalMethod::Previous,
                gif::DisposalMethod::Background,
                gif::DisposalMethod::Previous,
            ][usize::from(index % 4)];
            encoder.write_frame(&frame).expect("frame");
        }
    }
    file.into()
}

fn mixed_picture(index: u16) -> Vec<u8> {
    let shade = u8::try_from(index * 3 % 256).expect("a byte");
    (0..64_u16)
        .flat_map(|pixel| {
            let opaque = (pixel + index).is_multiple_of(2);
            [shade, 255 - shade, 7, if opaque { 255 } else { 0 }]
        })
        .collect()
}

fn mixed_apng(frames: u16, default_is_a_frame: bool) -> Arc<[u8]> {
    let mut file = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut file, 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .set_animated(u32::from(frames), 0)
            .expect("animated");
        encoder.set_frame_delay(1, 10).expect("delay");
        encoder
            .set_sep_def_img(!default_is_a_frame)
            .expect("default image");
        let mut writer = encoder.write_header().expect("header");
        let whole = [90, 60, 30, 255].repeat(256);
        writer.write_image_data(&whole).expect("the first image");
        for index in u16::from(default_is_a_frame)..frames {
            if index == 0 {
                writer.write_image_data(&whole).expect("the first frame");
                continue;
            }
            writer.set_frame_dimension(8, 8).expect("size");
            writer
                .set_frame_position(u32::from(index % 9), u32::from(index * 5 % 9))
                .expect("position");
            writer
                .set_blend_op(if index % 3 == 0 {
                    png::BlendOp::Source
                } else {
                    png::BlendOp::Over
                })
                .expect("blend");
            writer
                .set_dispose_op(
                    [
                        png::DisposeOp::None,
                        png::DisposeOp::Previous,
                        png::DisposeOp::Background,
                        png::DisposeOp::Previous,
                    ][usize::from(index % 4)],
                )
                .expect("disposal");
            writer
                .write_image_data(&mixed_picture(index))
                .expect("frame");
        }
        writer.finish().expect("finish");
    }
    file.into()
}

fn mixed_webp(frames: usize) -> Arc<[u8]> {
    let file = corpus("lossy.webp");
    let chunks = riff_chunks(&file, 12, file.len()).collect::<Vec<_>>();
    let pictures = chunks
        .iter()
        .filter(|(kind, _)| kind == b"ANMF")
        .map(|(_, range)| range.clone())
        .collect::<Vec<_>>();
    let start = pictures.first().expect("a frame").start - 8;
    let mut out = file[..start].to_vec();
    for index in 0..frames {
        let mut chunk = file[pictures[index % pictures.len()].clone()].to_vec();
        chunk[15] = [0, 1, 2, 3, 0][index % 5];
        out.extend_from_slice(b"ANMF");
        out.extend_from_slice(&u32::try_from(chunk.len()).expect("small").to_le_bytes());
        out.extend_from_slice(&chunk);
        if chunk.len() % 2 == 1 {
            out.push(0);
        }
    }
    out.into()
}

#[test]
fn frames_in_any_order_equal_those_in_order() {
    const FRAMES: usize = 61;
    for (name, file) in [
        ("GIF", mixed_gif(61)),
        ("APNG", mixed_apng(61, true)),
        (
            "APNG with a default image of its own",
            mixed_apng(61, false),
        ),
        ("WebP", mixed_webp(61)),
    ] {
        let mut whole =
            AnimatedSource::open(Arc::clone(&file), FrameShare::new(usize::MAX)).expect("open");
        let expected = (0..FRAMES)
            .map(|index| whole.frame(index).expect("frame"))
            .collect::<Vec<_>>();
        let frame_bytes = expected[0].len();
        let share = FrameShare::new(file.len() + 8 * frame_bytes);
        let mut source = AnimatedSource::open(file, share).expect("open");
        assert!(!source.shared.kept().expect("kept").resume.is_empty());
        let composited = decodes_of(|| {
            for step in 0..FRAMES {
                let index = step * 37 % FRAMES;
                assert!(
                    source.frame(index).expect("frame") == expected[index],
                    "{name}: frame {index}"
                );
                assert!(source.shared_bytes() <= source.shared.bytes.len() + 8 * frame_bytes);
            }
        });
        assert!(
            composited <= FRAMES * FRAMES.div_ceil(5),
            "{name}: {composited} frames composited"
        );
    }
}
