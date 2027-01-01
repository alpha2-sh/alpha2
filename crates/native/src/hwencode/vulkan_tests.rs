use alpha2_media::{BitrateMode, VideoRateControl};
use alpha2_native_gpu::SharedVulkanContext;
use alpha2_test_support::scratch_dir;
use alpha2_time::{FrameRate, TICKS_PER_SECOND};

use super::super::{
    FAILING_SEND, FailingSend, HardwareEncodeDevice, HardwareEncodeInput, HardwareEncodeSession,
};
use super::*;
use crate::OutputTarget;

fn clear_planes(
    gpu: &alpha2_gpu::GpuContext,
    (luma, chroma): (&wgpu::TextureView, &wgpu::TextureView),
) {
    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    for view in [luma, chroma] {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pack"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.5,
                        g: 0.5,
                        b: 0.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    gpu.submit([encoder.finish()]);
}

type Encoding = (
    std::sync::MutexGuard<'static, ()>,
    SharedVulkanContext,
    HardwareEncodeDevice,
    HardwareEncodeCapability,
);

fn encoding_device() -> Option<Encoding> {
    let lock = crate::tests::vulkan_device_lock();
    let made = SharedVulkanContext::create()
        .map_err(|error| error.to_string())
        .and_then(|shared| match shared.video_session_hazard() {
            Some(hazard) => Err(hazard),
            None => Ok(shared),
        })
        .and_then(|shared| {
            let device = HardwareEncodeDevice::vulkan(shared.clone());
            let capability = device.capability(NativeVideoCodec::H264)?;
            Ok((shared, device, capability))
        });
    let (shared, device, capability) = alpha2_test_support::available!(
        alpha2_test_support::Capability::VulkanVideoEncode,
        made.map_err(|error| format!("no Vulkan Video encode ({error})"))
    )?;
    Some((lock, shared, device, capability))
}

fn open(
    device: &HardwareEncodeDevice,
    codec: NativeVideoCodec,
    output: &std::path::Path,
    key_frames: Option<crate::KeyFrames>,
) -> (HardwareEncodeSession, HardwareEncodeInput) {
    device
        .open(&HardwareEncodeRequest {
            width: 256,
            height: 256,
            codec,
            frame_rate: FrameRate::new(30, 1).expect("rate"),
            rate_control: VideoRateControl::bitrate(4_000_000, BitrateMode::Variable)
                .expect("rate"),
            color: ColorMetadata::EXPORT,
            output: &OutputTarget::from(output),
            container: alpha2_media::Container::Mp4,
            audio: None,
            key_frames,
        })
        .unwrap_or_else(|error| panic!("the session opens: {error}"))
}

fn encode_frames(
    shared: &SharedVulkanContext,
    session: &mut HardwareEncodeSession,
    input: &mut HardwareEncodeInput,
) -> Result<(), EncodeError> {
    for index in 0..4 {
        let mut surface = input.acquire_surface()?;
        let frame = input.begin_frame(&surface)?;
        clear_planes(&shared.gpu(), input.planes(&frame));
        input.submit(frame, &mut surface)?;
        input.set_time(
            &mut surface,
            MediaTime::from_ticks(index * TICKS_PER_SECOND / 30),
        );
        session.encode(&surface)?;
    }
    session.finish(&alpha2_media::CancelToken::default())
}

#[test]
fn the_gpu_path_counts_its_muxer_writes() {
    let Some((_lock, shared, device, capability)) = encoding_device() else {
        return;
    };
    let directory = scratch_dir("vulkan-encode-mux-time");
    let (mut session, mut input) =
        open(&device, capability.codec, &directory.join("out.mp4"), None);
    encode_frames(&shared, &mut session, &mut input).expect("the frames are encoded");
    assert!(session.stage_timings().video_mux_write > std::time::Duration::ZERO);
    input.finish().expect("the input finishes");
}

#[test]
fn a_refused_frame_on_a_working_device_is_a_rejection() {
    let Some((_lock, shared, device, capability)) = encoding_device() else {
        return;
    };
    let directory = scratch_dir("vulkan-encode-refusal");
    for (refused, call, last_sent) in [
        (FailingSend::Frame(2), "send_frame", 2),
        (FailingSend::Flush, "the flush", 3),
    ] {
        let output = directory.join("out.mp4");
        let (mut session, mut input) = open(&device, capability.codec, &output, None);
        FAILING_SEND.set(Some(refused));
        let refusal = encode_frames(&shared, &mut session, &mut input);
        FAILING_SEND.set(None);
        let Err(EncodeError::EncoderRejected {
            encoder,
            frame,
            message,
        }) = refusal
        else {
            panic!("a working device's refusal is a rejection: {refusal:?}");
        };
        assert_eq!((encoder.as_str(), frame), (capability.encoder, last_sent));
        assert!(message.contains(&format!("at {call}: ")), "{message}");
        session.abort();
        drop(session);
        input.finish().expect("the input finishes");
        assert!(!output.exists());
    }
}

#[test]
fn the_frames_a_request_names_are_key_frames() {
    let Some((_lock, shared, device, capability)) = encoding_device() else {
        return;
    };
    let directory = scratch_dir("vulkan-encode-key-frames");
    let output = directory.join("out.mp4");
    let key_frames = crate::KeyFrames {
        interval: 60,
        times: [0, 1, 3]
            .map(|index| MediaTime::from_ticks(index * TICKS_PER_SECOND / 30))
            .into(),
    };
    let (mut session, mut input) = open(&device, capability.codec, &output, Some(key_frames));
    encode_frames(&shared, &mut session, &mut input).expect("the frames are encoded");
    input.finish().expect("the input finishes");
    assert_eq!(crate::tests::key_frame_indices(&output, 30), [0, 1, 3]);
}
