use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::capture::FrameCapture;
use crate::error::HostPipelineError;
use crate::render_cache::BakedFrame;
use crate::trace::VideoFrameTrace;
use alpha2_media::AudioBlock;
use alpha2_native::Yuv420pFrameBuffer;
use alpha2_render::{PlaneTarget, ReadbackFailure, RenderError, Yuv420pReadback, Yuv420pTargets};
use alpha2_time::MediaTime;

/// One output in export order, waiting to be handed to the encoders.
pub enum PendingMedia {
    /// A rendered frame whose readback may still be mapping.
    Video {
        index: u64,
        time: MediaTime,
        readback: PendingVideoReadback,
        /// Boxed because the row is the largest part of this variant.
        trace: Box<VideoFrameTrace>,
        /// `None` when the frame is not baked; the flag says whether it is pinned.
        bake: Option<(String, bool)>,
    },
    /// A frame an earlier export baked, taken instead of rendered.
    Baked {
        index: u64,
        time: MediaTime,
        frame: Box<BakedFrame>,
        trace: Box<VideoFrameTrace>,
    },
    /// A frame the CPU renderer drew straight into its encoder frame.
    Rendered {
        index: u64,
        time: MediaTime,
        frame: crate::encode::PooledFrame,
        trace: Box<VideoFrameTrace>,
    },
    Audio(AudioBlock),
}

pub struct PendingVideoReadback {
    pub readback: Box<Yuv420pReadback>,
    pub mapping: Receiver<(Result<(), RenderError>, Duration)>,
    /// Kept once received so repeated polls see the same outcome.
    pub mapping_ready: Option<(Result<(), RenderError>, Duration)>,
}

fn mapping_error(result: Result<(), RenderError>) -> Result<(), HostPipelineError> {
    result.map_err(HostPipelineError::from_error)
}

const DROPPED: RenderError = RenderError::TextureReadback(ReadbackFailure::CallbackDropped);

impl PendingVideoReadback {
    pub fn new(readback: Yuv420pReadback) -> Self {
        let (sender, mapping) = mpsc::channel();
        let mapping_started = Instant::now();
        readback.map_async(move |mapped| {
            let _ = sender.send((mapped, mapping_started.elapsed()));
        });
        Self {
            readback: Box::new(readback),
            mapping,
            mapping_ready: None,
        }
    }

    pub fn staging_bytes(&self) -> u64 {
        self.readback.staging_bytes()
    }

    /// # Errors
    /// Returns the mapping failure, or a dropped-callback failure when the mapping channel
    /// closed without an answer.
    pub fn try_ready(&mut self) -> Result<bool, HostPipelineError> {
        if let Some((mapped, _)) = &self.mapping_ready {
            return mapping_error(mapped.clone()).map(|()| true);
        }
        self.readback
            .poll()
            .map_err(HostPipelineError::from_error)?;
        match self.mapping.try_recv() {
            Ok(mapping) => {
                let mapped = mapping.0.clone();
                self.mapping_ready = Some(mapping);
                mapping_error(mapped).map(|()| true)
            }
            Err(TryRecvError::Empty) => Ok(false),
            Err(TryRecvError::Disconnected) => mapping_error(Err(DROPPED)).map(|()| false),
        }
    }

    pub fn wait_ready(&mut self) -> Result<(), HostPipelineError> {
        if self.try_ready()? {
            return Ok(());
        }
        self.readback
            .wait_for_submission()
            .map_err(HostPipelineError::from_error)?;
        let mapping = match self.readback.wait_for_mapped(&self.mapping) {
            Ok(mapping) => mapping,
            Err(DROPPED) => (Err(DROPPED), Duration::ZERO),
            Err(error) => return Err(HostPipelineError::from_error(error)),
        };
        let mapped = mapping.0.clone();
        self.mapping_ready = Some(mapping);
        mapping_error(mapped)
    }

    /// Packs straight into the encoder frame, so the encode worker makes no per-frame allocation
    /// or copy (see [`crate::encode::FramePool`]).
    pub fn finish_into(
        self,
        frame: &mut Yuv420pFrameBuffer,
        capture: Option<&mut FrameCapture>,
        bake: Option<&mut BakedFrame>,
    ) -> Result<(), HostPipelineError> {
        if self.readback.pixel_layout().is_some() {
            let mut planes = frame
                .begin_write_planes()
                .map_err(HostPipelineError::from_error)?;
            let mut targets: Vec<PlaneTarget<'_>> = planes
                .iter_mut()
                .map(|(bytes, stride)| PlaneTarget::new(bytes, *stride))
                .collect();
            return self
                .readback
                .finish_into_planes(&mut targets)
                .map_err(HostPipelineError::from_error);
        }
        let (width, height) = frame.dimensions();
        let planes = frame.begin_write().map_err(HostPipelineError::from_error)?;
        let (y_stride, chroma_stride) = (planes.y_stride, planes.chroma_stride);
        let mut targets = Yuv420pTargets {
            y: PlaneTarget::new(planes.y, y_stride),
            u: PlaneTarget::new(planes.u, chroma_stride),
            v: PlaneTarget::new(planes.v, chroma_stride),
        };
        self.readback
            .finish_into(&mut targets)
            .map_err(HostPipelineError::from_error)?;
        if let Some(capture) = capture {
            capture.write(
                (targets.y.bytes(), y_stride),
                (targets.u.bytes(), chroma_stride),
                (targets.v.bytes(), chroma_stride),
            )?;
        }
        if let Some(bake) = bake {
            let chroma = (width.div_ceil(2), height.div_ceil(2));
            bake.y = pack_rows(targets.y.bytes(), y_stride, (width, height));
            bake.u = pack_rows(targets.u.bytes(), chroma_stride, chroma);
            bake.v = pack_rows(targets.v.bytes(), chroma_stride, chroma);
        }
        Ok(())
    }

    /// Zero until the mapping is received.
    pub fn mapping_latency(&self) -> Duration {
        self.mapping_ready
            .as_ref()
            .map_or(Duration::ZERO, |(_, latency)| *latency)
    }
}

pub fn finish_drawn(
    frame: &mut Yuv420pFrameBuffer,
    capture: Option<&mut FrameCapture>,
    bake: Option<&mut BakedFrame>,
) -> Result<(), HostPipelineError> {
    if capture.is_none() && bake.is_none() {
        return Ok(());
    }
    let (width, height) = frame.dimensions();
    let planes = frame.begin_write().map_err(HostPipelineError::from_error)?;
    let (y_stride, chroma_stride) = (planes.y_stride, planes.chroma_stride);
    if let Some(capture) = capture {
        capture.write(
            (&*planes.y, y_stride),
            (&*planes.u, chroma_stride),
            (&*planes.v, chroma_stride),
        )?;
    }
    if let Some(bake) = bake {
        let chroma = (width.div_ceil(2), height.div_ceil(2));
        bake.y = pack_rows(planes.y, y_stride, (width, height));
        bake.u = pack_rows(planes.u, chroma_stride, chroma);
        bake.v = pack_rows(planes.v, chroma_stride, chroma);
    }
    Ok(())
}

pub fn unpack_baked(
    baked: &BakedFrame,
    frame: &mut Yuv420pFrameBuffer,
    capture: Option<&mut FrameCapture>,
) -> Result<(), HostPipelineError> {
    let (width, height) = frame.dimensions();
    let chroma = (width.div_ceil(2), height.div_ceil(2));
    let planes = frame.begin_write().map_err(HostPipelineError::from_error)?;
    let (y_stride, chroma_stride) = (planes.y_stride, planes.chroma_stride);
    unpack_rows(&baked.y, planes.y, y_stride, (width, height));
    unpack_rows(&baked.u, planes.u, chroma_stride, chroma);
    unpack_rows(&baked.v, planes.v, chroma_stride, chroma);
    if let Some(capture) = capture {
        capture.write(
            (&baked.y, width),
            (&baked.u, chroma.0),
            (&baked.v, chroma.0),
        )?;
    }
    Ok(())
}

/// Allocated once and filled a row at a time: this runs on the coordinator for every baked frame,
/// where collecting byte by byte cost about 5.5 ms per 4K frame against 0.3 ms.
fn pack_rows(plane: &[u8], stride: usize, (width, height): (usize, usize)) -> Vec<u8> {
    let mut packed = Vec::with_capacity(width * height);
    if stride == width {
        packed.extend_from_slice(&plane[..width * height]);
        return packed;
    }
    for row in 0..height {
        packed.extend_from_slice(&plane[row * stride..row * stride + width]);
    }
    packed
}

fn unpack_rows(packed: &[u8], plane: &mut [u8], stride: usize, (width, height): (usize, usize)) {
    for row in 0..height {
        plane[row * stride..row * stride + width]
            .copy_from_slice(&packed[row * width..(row + 1) * width]);
    }
}

/// `Some(false)` for audio, `Some(true)` for a frame ready to hand off, `None` when the queue is
/// empty or the front frame is still mapping.
///
/// # Errors
/// Returns the front frame's mapping failure, tagged with the readback phase and its index.
pub fn ready_pending_media(
    pending: &mut VecDeque<PendingMedia>,
) -> Result<Option<bool>, HostPipelineError> {
    match pending.front_mut() {
        Some(PendingMedia::Audio(_)) => Ok(Some(false)),
        Some(PendingMedia::Baked { .. } | PendingMedia::Rendered { .. }) => Ok(Some(true)),
        Some(PendingMedia::Video {
            readback, index, ..
        }) => readback
            .try_ready()
            .map(|ready| ready.then_some(true))
            .map_err(|error| error.with_phase(crate::failure::ExportPhase::Readback, Some(*index))),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plane_is_packed_into_one_allocation_of_its_visible_rows() {
        let (width, height, stride) = (100, 7, 128);
        let plane: Vec<u8> = (0..stride * height)
            .map(|index| u8::try_from(index % 251).expect("fits"))
            .collect();
        let packed = pack_rows(&plane, stride, (width, height));
        assert_eq!(packed.len(), width * height);
        assert_eq!(packed.capacity(), width * height);
        for row in 0..height {
            assert_eq!(
                packed[row * width..(row + 1) * width],
                plane[row * stride..row * stride + width]
            );
        }
        let unpadded = pack_rows(&plane, width, (width, height));
        assert_eq!(unpadded, plane[..width * height]);
        assert_eq!(unpadded.capacity(), width * height);
        let mut round_trip = vec![0; stride * height];
        unpack_rows(&packed, &mut round_trip, stride, (width, height));
        assert_eq!(pack_rows(&round_trip, stride, (width, height)), packed);
    }
}
