use std::ffi::CString;
use std::sync::mpsc::{channel, sync_channel};
use std::time::Duration;

use alpha2_ffmpeg_bridge::{vulkan_frames_usage, vulkan_get_format_callback};
use alpha2_test_support::{Capability, skip};
use rsmpeg::avcodec::{AVCodec, AVCodecContext};
use rsmpeg::avformat::AVFormatContextInput;
use rsmpeg::avutil::AVFrame;
use rsmpeg::ffi;

use super::failure_tests::{run_child_of, shared_context};
use super::*;

type GetFormat =
    unsafe extern "C" fn(*mut ffi::AVCodecContext, *const ffi::AVPixelFormat) -> ffi::AVPixelFormat;

fn decoding_context() -> Option<SharedVulkanContext> {
    let context = shared_context()?;
    if let Some(hazard) = context.video_session_hazard() {
        skip!(
            Capability::VulkanVideo,
            "no Vulkan video session ({hazard})"
        );
        return None;
    }
    Some(context)
}

fn run_child(test: &str) {
    run_child_of("gate_tests", test);
}

struct Decoder {
    input: AVFormatContextInput,
    codec: AVCodecContext,
    drained: bool,
}

impl Decoder {
    fn open(context: &SharedVulkanContext, get_format: GetFormat) -> Self {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/corpus/h264-open-gop.mp4"
        );
        let input =
            AVFormatContextInput::open(&CString::new(file).expect("path")).expect("the file opens");
        let mut codec =
            AVCodecContext::new(&AVCodec::find_decoder(ffi::AV_CODEC_ID_H264).expect("H.264"));
        codec
            .apply_codecpar(&input.streams()[0].codecpar())
            .expect("parameters");
        codec.set_get_format(Some(get_format));
        codec.set_hw_device_ctx(context.ffmpeg_device());
        codec.open(None).expect("the decoder opens");
        Self {
            input,
            codec,
            drained: false,
        }
    }

    fn next(&mut self) -> Option<AVFrame> {
        loop {
            if let Ok(frame) = self.codec.receive_frame() {
                assert_eq!(frame.format, ffi::AV_PIX_FMT_VULKAN);
                return Some(frame);
            }
            if self.drained {
                return None;
            }
            let packet = self.input.read_packet().expect("a packet");
            self.drained = packet.is_none();
            if packet
                .as_ref()
                .is_none_or(|packet| packet.stream_index == 0)
            {
                self.codec
                    .send_packet(packet.as_ref())
                    .expect("the packet decodes");
            }
        }
    }
}

fn import(context: &SharedVulkanContext, frame: &Arc<VulkanFrameLease>) -> ImportedVulkanFrame {
    context
        .import_surface(Arc::clone(frame))
        .expect("the frame imports")
}

#[test]
fn two_pictures_of_one_decoder_in_one_render_do_not_deadlock() {
    run_child("two_pictures_child");
}

#[test]
#[ignore = "run by two_pictures_of_one_decoder_in_one_render_do_not_deadlock"]
fn two_pictures_child() {
    let Some(context) = decoding_context() else {
        return;
    };
    let gpu = context.gpu();
    let mut decoder = Decoder::open(&context, vulkan_get_format_callback());
    let (sender, receiver) = sync_channel(1);
    let decoding = std::thread::spawn(move || {
        while let Some(frame) = decoder.next() {
            if sender.send(Arc::new(VulkanFrameLease::new(frame))).is_err() {
                break;
            }
        }
    });
    inject::after_each_acquire(|| std::thread::sleep(Duration::from_millis(2)));
    let mut previous = receiver.recv().expect("a first picture");
    let mut renders = 0;
    for picture in receiver {
        let sources = [import(&context, &picture), import(&context, &previous)];
        for source in &sources {
            source.lease.prepare_submission();
        }
        let gate = sources[0]
            .lease
            .flush_submission()
            .expect("both pictures acquire");
        gpu.submit_last(
            [],
            false,
            || {
                for source in &sources {
                    source.lease.release_with_next_submission();
                }
            },
            || (),
        );
        drop(gate);
        for source in &sources {
            source.lease.submitted().expect("released");
        }
        previous = picture;
        renders += 1;
    }
    decoding.join().expect("the decoder");
    assert_eq!(renders, 59, "every picture was decoded");
}

#[test]
fn a_decoder_submits_nothing_while_a_render_holds_the_gate() {
    run_child("held_gate_child");
}

#[test]
#[ignore = "run by a_decoder_submits_nothing_while_a_render_holds_the_gate"]
fn held_gate_child() {
    let Some(context) = decoding_context() else {
        return;
    };
    let mut decoder = Decoder::open(&context, vulkan_get_format_callback());
    let picture = VulkanFrameLease::new(decoder.next().expect("a picture"));
    let gate = picture.lock_gate().expect("the shared device has a gate");
    let (sender, finished) = channel();
    let decoding = std::thread::spawn(move || {
        while decoder.next().is_some() {}
        let _ = sender.send(());
    });
    assert!(
        finished.recv_timeout(Duration::from_millis(500)).is_err(),
        "the decoder went on under the gate"
    );
    drop(gate);
    finished
        .recv_timeout(Duration::from_secs(20))
        .expect("the decoder goes on");
    decoding.join().expect("the decoder");
}

unsafe extern "C" fn vulkan_without_a_pool(
    _context: *mut ffi::AVCodecContext,
    _formats: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    ffi::AV_PIX_FMT_VULKAN
}

#[test]
fn the_decoder_pool_is_the_one_ffmpeg_would_make() {
    run_child("decoder_pool_child");
}

#[test]
#[ignore = "run by the_decoder_pool_is_the_one_ffmpeg_would_make"]
fn decoder_pool_child() {
    let Some(context) = decoding_context() else {
        return;
    };
    let [ours, ffmpegs] = [vulkan_get_format_callback(), vulkan_without_a_pool].map(|get_format| {
        let mut decoder = Decoder::open(&context, get_format);
        let picture = decoder.next().expect("a picture");
        let info = alpha2_ffmpeg_bridge::vulkan_frame_info(&picture).expect("frame info");
        let mut frames = decoder.codec.hw_frames_ctx_mut().expect("a pool");
        let usage = vulkan_frames_usage(&frames);
        let pool = frames.data();
        (
            (pool.width, pool.height, pool.sw_format, pool.format),
            pool.initial_pool_size,
            usage,
            (info.plane_count, info.formats, info.sampled),
        )
    });
    assert_eq!(ours, ffmpegs);
}

#[test]
fn a_download_of_a_picture_a_render_is_about_to_sample_ends() {
    run_child("download_child");
}

#[test]
#[ignore = "run by a_download_of_a_picture_a_render_is_about_to_sample_ends"]
fn download_child() {
    let Some(context) = decoding_context() else {
        return;
    };
    let mut decoder = Decoder::open(&context, vulkan_get_format_callback());
    let picture = Arc::new(VulkanFrameLease::new(decoder.next().expect("a picture")));
    let source = import(&context, &picture);
    source.lease.prepare_submission();
    let gate = source
        .lease
        .flush_submission()
        .expect("the picture acquires");
    let (sender, downloaded) = channel();
    let download = std::thread::spawn({
        let picture = Arc::clone(&picture);
        move || {
            let _ = sender.send(picture.download().map(drop));
        }
    });
    std::thread::sleep(Duration::from_millis(200));
    context.gpu().submit_last(
        [],
        false,
        || source.lease.release_with_next_submission(),
        || (),
    );
    drop(gate);
    source.lease.submitted().expect("released");
    let ended = downloaded.recv_timeout(Duration::from_secs(10));
    if ended.is_err() {
        eprintln!("the download waits for the render, which is behind it in the queue");
        std::process::exit(1);
    }
    ended.expect("the download").expect("the pixels");
    download.join().expect("the download");
}
