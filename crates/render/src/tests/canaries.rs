//! Canaries: the submissions that tell finished GPU work from a stalled one.

use super::*;

fn submit_tracked_canary(renderer: &Renderer) {
    let mut encoder = renderer.command_encoder("canary test encoder");
    let (buffer, canary) = renderer
        .canaries
        .encode_own(&renderer.gpu, &mut encoder)
        .expect("a canary");
    renderer.submit([encoder.finish()]).expect("submitted");
    renderer
        .submission_canaries
        .track(&renderer.gpu, buffer, canary);
}

#[test]
fn a_canary_that_reports_on_another_thread_is_waited_for_not_read_as_a_timeout() {
    // Map callbacks run on the polling thread, and on macOS the `VideoToolbox` worker polls this
    // device, so the last report may still be in transit when the wait returns.
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    let set_delay = |renderer: &Renderer, delay: Option<std::time::Duration>| {
        *renderer
            .submission_canaries
            .report_elsewhere_after
            .lock()
            .expect("hook") = delay;
    };
    set_delay(&renderer, Some(std::time::Duration::from_millis(200)));
    for _ in 0..2 {
        submit_tracked_canary(&renderer);
    }
    assert_eq!(renderer.confirm_gpu_work(), Ok(()));
    assert_eq!(renderer.submission_canaries.outstanding(), 0);
    assert_eq!(renderer.gpu_lost(), None);

    // A report not arriving within the timeout is a GPU timeout, and the wait ends on time.
    renderer.set_gpu_wait_timeout(std::time::Duration::from_millis(100));
    set_delay(&renderer, Some(std::time::Duration::from_secs(2)));
    submit_tracked_canary(&renderer);
    let started = std::time::Instant::now();
    assert_eq!(renderer.confirm_gpu_work(), Err(RenderError::GpuTimeout));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    renderer.set_gpu_wait_timeout(crate::DEFAULT_GPU_WAIT_TIMEOUT);
    assert_eq!(renderer.confirm_gpu_work(), Ok(()));
    set_delay(&renderer, None);

    // Another thread polls throughout, as the encode worker does.
    let stop = Arc::new(AtomicBool::new(false));
    let poller = {
        let gpu = renderer.gpu.clone();
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let _ = gpu.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(std::time::Duration::from_millis(10)),
                });
            }
        })
    };
    for _ in 0..50 {
        submit_tracked_canary(&renderer);
        assert_eq!(renderer.confirm_gpu_work(), Ok(()));
    }
    stop.store(true, Ordering::Release);
    poller.join().expect("the poller ends");
    assert_eq!(renderer.submission_canaries.outstanding(), 0);
    assert!(pollster::block_on(scope.pop()).is_none());
}

#[test]
fn a_lease_parked_on_another_thread_is_reclaimed_by_the_reclaim_that_waited_for_it() {
    // Leases are parked by a callback on whatever thread polled; a reclaim right after its own wait
    // could miss one parked late.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let scope = renderer
        .gpu
        .device()
        .push_error_scope(wgpu::ErrorFilter::Validation);
    *renderer
        .retired_leases
        .park_elsewhere_after
        .lock()
        .expect("hook") = Some(std::time::Duration::from_millis(200));
    let (y, uv) = nv12_test_planes(&renderer, 2, 2, &[16; 4], &[128, 128]);
    let y_view = y.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv.create_view(&wgpu::TextureViewDescriptor::default());
    let size = RenderSize::new(2, 2).expect("size");
    let submitted = Arc::new(AtomicBool::new(false));
    let lease = Arc::new(TestExternalLease::new(&submitted));
    let weak = Arc::downgrade(&lease);
    let (prepared, _) = renderer
        .prepare_gpu_yuv_presented(
            GpuVideoPlanes {
                y: &y_view,
                chroma: &uv_view,
                v: None,
                format: alpha2_media::YuvFormat::NV12,
                size,
                alpha: 1.0,
                color: Some(ColorMetadata::default()),
            },
            SourcePresentation::identity(size),
            ColorPolicy::RejectHdr,
            lease,
            None,
        )
        .expect("NV12 source prepares");
    let (_texture, pending) = prepared.into_parts();
    assert!(renderer.submit_pending_source(&pending.expect("conversion pending")));
    assert!(submitted.load(Ordering::Acquire));
    assert_eq!(renderer.reclaim_external_leases(), Ok(1));
    assert!(weak.upgrade().is_none(), "the lease outlived its reclaim");
    assert!(pollster::block_on(scope.pop()).is_none());
}

#[test]
fn work_that_reads_nothing_back_is_checked_by_its_own_canary() {
    // An NV12 pack has no readback, so only its own canary catches dropped work.
    let _lock = gpu_test_lock();
    let _watchdog = NothingHangs::here();
    let renderer = Renderer::new(gpu());
    for _ in 0..3 {
        let mut encoder = renderer.command_encoder("canary test encoder");
        let (buffer, canary) = renderer
            .canaries
            .encode_own(&renderer.gpu, &mut encoder)
            .expect("a canary");
        renderer.submit([encoder.finish()]).expect("submitted");
        renderer
            .submission_canaries
            .track(&renderer.gpu, buffer, canary);
    }
    renderer
        .confirm_gpu_work()
        .expect("the GPU ran what was submitted");
    assert_eq!(renderer.submission_canaries.outstanding(), 0);

    let size = RenderSize::new(8, 4).expect("even size");
    let target = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target");
    let luma = nv12_test_plane(&renderer.gpu, "luma", size, wgpu::TextureFormat::R8Unorm);
    let chroma = nv12_test_plane(
        &renderer.gpu,
        "chroma",
        RenderSize::new(4, 2).expect("chroma size"),
        wgpu::TextureFormat::Rg8Unorm,
    );
    let (luma, chroma) = (
        luma.create_view(&wgpu::TextureViewDescriptor::default()),
        chroma.create_view(&wgpu::TextureViewDescriptor::default()),
    );
    let planes = || crate::Nv12PlaneTargets {
        luma: &luma,
        chroma: &chroma,
    };
    let source = target
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());
    let mut graph = RenderGraph::new(size);
    let layer = GraphLayer {
        source: graph.add_source(SourceView::from_wgpu(&source)),
        visual: visual([1.0, 1.0], 1.0),
        blend_mode: BlendMode::Normal,
    };
    let output = graph.add_composite(vec![layer]).expect("composite");
    graph.set_output(output).expect("output");
    let issued = renderer.canaries.issued();
    renderer
        .render_graph_nv12_timed(
            &graph,
            &[],
            planes(),
            centred(ColorMetadata::default()),
            &mut crate::FrameSubmitTimings::default(),
        )
        .expect("the frame packs");
    assert_eq!(renderer.canaries.issued() - issued, 1);
    renderer.confirm_gpu_work().expect("the GPU ran the frame");

    // Encoded but never submitted, so its buffer maps with old contents, as behind an ignored
    // submission.
    let mut encoder = renderer
        .gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let (buffer, canary) = renderer
        .canaries
        .encode_own(&renderer.gpu, &mut encoder)
        .expect("a canary");
    drop(encoder);
    renderer
        .submission_canaries
        .track(&renderer.gpu, buffer, canary);
    assert_eq!(
        renderer.confirm_gpu_work(),
        Err(RenderError::GpuWorkDropped)
    );
    assert_eq!(renderer.gpu_lost(), Some(RenderError::GpuWorkDropped));
    // Every later frame that feeds an encoder is refused, not only readbacks.
    assert_eq!(
        renderer
            .render_graph_nv12_timed(
                &graph,
                &[],
                planes(),
                centred(ColorMetadata::default()),
                &mut crate::FrameSubmitTimings::default(),
            )
            .err(),
        Some(RenderError::GpuWorkDropped)
    );
}

#[test]
fn canary_buffers_are_pooled_and_never_shared_by_canaries_in_flight() {
    // Browser buffers live until GC, so canaries are pooled; two pending canaries must not share a
    // source, since `write_buffer` lands at the next submit.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("size");
    let target = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target");
    let expected = read_rgba8(&renderer, &target);
    let sources = || renderer.canaries.sources().created();
    assert_eq!(sources(), 1);

    // One readback at a time reuses the first source.
    for _ in 0..8 {
        assert_eq!(read_rgba8(&renderer, &target), expected);
        renderer
            .begin_yuv420p_readback(&target, centred(ColorMetadata::default()))
            .expect("readback submits")
            .wait()
            .expect("the GPU ran it");
    }
    assert_eq!(sources(), 1);

    // Concurrent readbacks each hold their own source.
    let in_flight = (0..4)
        .map(|_| renderer.begin_rgba8_readback(&target).expect("submits"))
        .collect::<Vec<_>>();
    assert_eq!(sources(), 4);
    for readback in in_flight {
        assert_eq!(readback.wait().expect("the GPU ran it"), expected);
    }
    assert_eq!(renderer.canaries.sources().idle(), 4);

    // Submitted afterwards in reverse: all writes land before any copy, and each copy reads its
    // own.
    let mut encoders = Vec::new();
    for _ in 0..6 {
        let mut encoder = renderer.command_encoder("canary test encoder");
        let (buffer, canary) = renderer
            .canaries
            .encode_own(&renderer.gpu, &mut encoder)
            .expect("a canary");
        encoders.push((encoder, buffer, canary));
    }
    assert_eq!(sources(), 6);
    for (encoder, buffer, canary) in encoders.into_iter().rev() {
        renderer.submit([encoder.finish()]).expect("submitted");
        renderer
            .submission_canaries
            .track(&renderer.gpu, buffer, canary);
    }
    renderer
        .confirm_gpu_work()
        .expect("the GPU ran what was submitted");
    let submission_buffers = renderer.canaries.submission_buffers().created();
    assert_eq!(submission_buffers, 6);

    for _ in 0..8 {
        submit_tracked_canary(&renderer);
        renderer.confirm_gpu_work().expect("the GPU ran it");
    }
    assert_eq!(
        renderer.canaries.submission_buffers().created(),
        submission_buffers
    );
    assert_eq!(sources(), 6);
    assert_eq!(renderer.gpu_lost(), None);

    assert!(renderer.release_idle_memory() >= 2 * crate::canary::CANARY_BYTES);
    assert_eq!(renderer.canaries.sources().idle(), 0);
    assert_eq!(renderer.canaries.submission_buffers().idle(), 0);
    assert_eq!(read_rgba8(&renderer, &target), expected);
    assert_eq!(sources(), 7);
}

#[test]
fn canary_buffers_made_before_a_reported_error_are_not_used_again() {
    // The browser reports rejections late; anything pooled before may be a failed allocation.
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let size = RenderSize::new(8, 4).expect("size");
    let target = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target");
    let expected = read_rgba8(&renderer, &target);
    assert_eq!(renderer.canaries.sources().created(), 1);
    renderer
        .gpu_error_reports()
        .report(alpha2_gpu::GpuErrorKind::OutOfMemory);
    let target = renderer
        .render_solid(size, Color::rgba(0.25, 0.5, 0.75, 1.0))
        .expect("solid target");
    assert_eq!(read_rgba8(&renderer, &target), expected);
    assert_eq!(renderer.canaries.sources().created(), 2);
    assert_eq!(read_rgba8(&renderer, &target), expected);
    assert_eq!(renderer.canaries.sources().created(), 2);
    assert_eq!(renderer.gpu_lost(), None);
}

/// A loss right after a submission that ran most of the watchdog is classified as hung and names
/// its frame. The clock is fed directly, since a test may not stop a GPU.
#[test]
fn classify_loss_marks_a_loss_after_a_submission_near_the_watchdog_as_hung() {
    let _lock = gpu_test_lock();
    let renderer = Renderer::new(gpu());
    let watchdog = alpha2_gpu::watchdog_ms();
    let start = web_time::Instant::now();
    renderer.mark_frame(Some(crate::FrameMark {
        time_ticks: 8_000,
        frame_index: Some(2),
    }));
    let long = renderer
        .submission_clock
        .record(start, None, Vec::new(), false)
        .sequence;
    let ended = start + std::time::Duration::from_millis(u64::from(watchdog) * 3 / 4);
    renderer.submission_clock.still_open(ended);
    renderer.submission_clock.complete(long, ended, false);
    renderer.mark_frame(None);
    for lost in [
        RenderError::GpuWorkDropped,
        RenderError::GpuDeviceLost,
        RenderError::GpuTimeout,
    ] {
        let RenderError::GpuDeviceHung {
            frame,
            time_ticks,
            gpu_ms,
            submissions,
            measured,
            watchdog_ms,
        } = renderer.classify_loss(lost.clone())
        else {
            panic!("{lost:?} after a long submission is not hung");
        };
        assert_eq!(frame, Some(2));
        assert_eq!(time_ticks, Some(8_000));
        assert!(gpu_ms >= watchdog / 2, "{gpu_ms}");
        assert_eq!(submissions, 1);
        assert!(!measured, "its completion was not seen as it happened");
        assert_eq!(watchdog_ms, watchdog);
    }
    assert_eq!(
        renderer.classify_loss(RenderError::InvalidGraph),
        RenderError::InvalidGraph
    );
    // A canary found missing now marks the renderer lost as hung.
    let canary = renderer.canaries.issue();
    assert!(matches!(
        canary.check(&[0; 16]),
        Err(RenderError::GpuDeviceHung { .. })
    ));
    assert!(matches!(
        renderer.gpu_lost(),
        Some(RenderError::GpuDeviceHung { .. })
    ));
    let rebuilt = Renderer::new(renderer.gpu.clone());
    assert_eq!(rebuilt.hung_submission(), None);
    assert_eq!(
        rebuilt.classify_loss(RenderError::GpuTimeout),
        RenderError::GpuTimeout
    );
}

#[test]
fn completions_that_come_long_after_the_loss_do_not_make_it_hung() {
    let _lock = gpu_test_lock();
    let reports = crate::GpuErrorReports::default();
    let renderer = Renderer::new(gpu()).with_gpu_error_reports(reports.clone());
    let start = web_time::Instant::now();
    let after = |ms| start + std::time::Duration::from_millis(ms);
    let threshold = u64::from(alpha2_gpu::hung_threshold_ms());
    let clock = &renderer.submission_clock;
    let sequence = clock.record(start, None, Vec::new(), false).sequence;
    reports.report_loss_at(after(threshold / 4));
    clock.still_open(after(threshold * 3));
    clock.complete(sequence, after(threshold * 3), false);
    assert_eq!(renderer.hung_submission(), None);
    let lost = RenderError::GpuDeviceLost;
    assert_eq!(renderer.classify_loss(lost.clone()), lost);
    assert_eq!(renderer.loss_classifier().classify(lost.clone()), lost);
    assert_eq!(
        renderer.canaries.issue().check(&[0; 16]),
        Err(RenderError::GpuWorkDropped)
    );
}

#[test]
fn classify_loss_keeps_a_loss_after_short_submissions_as_lost() {
    let _lock = gpu_test_lock();
    let _watchdog = NothingHangs::here();
    let renderer = Renderer::new(gpu());
    for _ in 0..3 {
        submit_tracked_canary(&renderer);
    }
    assert_eq!(renderer.confirm_gpu_work(), Ok(()));
    let longest = renderer.longest_submission().expect("timed submissions");
    assert!(
        longest.gpu_ms < f64::from(alpha2_gpu::hung_threshold_ms()),
        "{longest:?}"
    );
    for lost in [RenderError::GpuWorkDropped, RenderError::GpuDeviceLost] {
        assert_eq!(renderer.classify_loss(lost.clone()), lost);
    }
    let canary = renderer.canaries.issue();
    assert_eq!(canary.check(&[0; 16]), Err(RenderError::GpuWorkDropped));
}

const LONG_ENOUGH_ON_ANY_MACHINE: std::time::Duration = std::time::Duration::from_secs(20);

struct OtherExport {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<u32>>,
}

impl OtherExport {
    fn start(renderer: &Arc<Renderer>, submit: impl Fn(&Renderer) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (renderer, stop) = (Arc::clone(renderer), Arc::clone(&stop));
            move || {
                let mut submitted = 0;
                while !stop.load(Ordering::Acquire) {
                    submit(&renderer);
                    submitted += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                submitted
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        Self {
            stop,
            thread: Some(thread),
        }
    }

    fn finish(mut self) -> u32 {
        self.stop.store(true, Ordering::Release);
        self.thread
            .take()
            .expect("running")
            .join()
            .expect("the other export ends")
    }
}

#[test]
fn an_exports_last_check_does_not_wait_for_another_exports_later_frames() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.set_gpu_wait_timeout(LONG_ENOUGH_ON_ANY_MACHINE);
    *renderer
        .submission_canaries
        .report_elsewhere_after
        .lock()
        .expect("hook") = Some(std::time::Duration::from_millis(50));
    let renderer = Arc::new(renderer);
    let timed = |renderer: &Renderer| {
        submit_tracked_canary(renderer);
        let started = std::time::Instant::now();
        (renderer.confirm_gpu_work(), started.elapsed())
    };
    let alone = timed(&renderer);
    let other = OtherExport::start(&renderer, submit_tracked_canary);
    let beside = timed(&renderer);
    let submitted = other.finish();
    let after = timed(&renderer);
    eprintln!("alone {alone:?}\nbeside {beside:?} (the other made {submitted})\nafter {after:?}");
    assert_eq!(alone.0, Ok(()));
    assert_eq!(after.0, Ok(()));
    assert_eq!(
        beside.0,
        Ok(()),
        "every submission of this export was done after 50 ms"
    );
}

#[test]
fn a_reclaim_does_not_wait_for_leases_another_export_takes_later() {
    let _lock = gpu_test_lock();
    let mut renderer = Renderer::new(gpu());
    renderer.set_gpu_wait_timeout(LONG_ENOUGH_ON_ANY_MACHINE);
    *renderer
        .retired_leases
        .park_elsewhere_after
        .lock()
        .expect("hook") = Some(std::time::Duration::from_millis(50));
    let renderer = Arc::new(renderer);
    let lease_one = |renderer: &Renderer| {
        let (y, uv) = nv12_test_planes(renderer, 2, 2, &[16; 4], &[128, 128]);
        let y_view = y.create_view(&wgpu::TextureViewDescriptor::default());
        let uv_view = uv.create_view(&wgpu::TextureViewDescriptor::default());
        let size = RenderSize::new(2, 2).expect("size");
        let lease = Arc::new(TestExternalLease::new(&Arc::new(AtomicBool::new(false))));
        let (prepared, _) = renderer
            .prepare_gpu_yuv_presented(
                GpuVideoPlanes {
                    y: &y_view,
                    chroma: &uv_view,
                    v: None,
                    format: alpha2_media::YuvFormat::NV12,
                    size,
                    alpha: 1.0,
                    color: Some(ColorMetadata::default()),
                },
                SourcePresentation::identity(size),
                ColorPolicy::RejectHdr,
                lease,
                None,
            )
            .expect("NV12 source prepares");
        let (_texture, pending) = prepared.into_parts();
        assert!(renderer.submit_pending_source(&pending.expect("conversion pending")));
    };
    let timed = |renderer: &Renderer| {
        lease_one(renderer);
        let started = std::time::Instant::now();
        (renderer.reclaim_external_leases(), started.elapsed())
    };
    let alone = timed(&renderer);
    let other = OtherExport::start(&renderer, lease_one);
    let beside = timed(&renderer);
    let submitted = other.finish();
    eprintln!("alone {alone:?}\nbeside {beside:?} (the other made {submitted})");
    assert!(alone.0.is_ok(), "{alone:?}");
    assert!(
        beside.0.is_ok(),
        "this export's lease was free after 50 ms: {beside:?}"
    );
}

#[test]
fn a_loss_after_a_pause_without_polls_is_not_reported_hung() {
    const PAUSE: std::time::Duration = std::time::Duration::from_millis(1_300);
    let _lock = gpu_test_lock();
    let loss = |renderer: &Renderer| renderer.classify_loss(RenderError::GpuDeviceLost);
    let finish = |renderer: &Renderer| {
        renderer
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("a device");
    };
    let polled = Renderer::new(gpu());
    submit_tracked_canary(&polled);
    finish(&polled);
    polled.submission_clock.let_time_pass(PAUSE);
    finish(&polled);
    assert_eq!(loss(&polled), RenderError::GpuDeviceLost, "control");
    let idle = Renderer::new(gpu());
    submit_tracked_canary(&idle);
    idle.submission_clock.let_time_pass(PAUSE);
    assert_eq!(loss(&idle), RenderError::GpuDeviceLost, "before a poll");
    finish(&idle);
    assert_eq!(loss(&idle), RenderError::GpuDeviceLost, "after a poll");
    let canary = idle.canaries.issue();
    assert_eq!(canary.check(&[0; 16]), Err(RenderError::GpuWorkDropped));
}
