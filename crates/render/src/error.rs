use std::fmt;
use std::sync::Arc;

/// Render input or output failure.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RenderError {
    /// Render targets must have non-zero dimensions.
    ZeroDimension,
    /// Render dimensions exceed the configured or physical device limit.
    DimensionTooLarge,
    /// Colors must be finite, in the unit interval, and premultiplied.
    InvalidColor,
    /// A layer transform is non-finite, has zero scale, or invalid opacity.
    InvalidVisual,
    /// An effect parameter is non-finite or outside its supported range.
    InvalidEffectParameter,
    /// No effect with the requested identity is registered.
    UnknownEffect,
    /// Supplied parameter names or types do not match the effect schema.
    InvalidEffectParams,
    /// An uploaded effect resource has an invalid identity, shape, or payload.
    InvalidEffectResource,
    /// An effect invocation omitted a required registered resource.
    MissingEffectResource,
    /// A resource identity resolves to a different representation than required.
    EffectResourceKindMismatch,
    /// A transition invocation omitted its second texture.
    MissingEffectInput,
    /// A frame needs a caption, text generator or layout its host did not prepare at this size.
    MissingText,
    /// RGBA input byte length does not match the declared image size.
    InvalidImageData,
    /// A rendered texture could not be read back to host memory, and where.
    TextureReadback(ReadbackFailure),
    /// An internally constructed render graph was structurally invalid.
    InvalidGraph,
    /// The frame's request was cancelled ([`crate::RenderGraph::set_stop`]) before the frame was
    /// drawn. Nothing of it was kept.
    Stopped,
    /// A native texture could not synchronize with the submission, with the platform's device
    /// status when available.
    ExternalTextureSync(Option<alpha2_media::GpuFault>),
    /// Caller NV12 planes are not R8 luma and RG8 chroma render attachments at full and half size.
    InvalidPlaneTarget,
    /// GPU work did not complete within the renderer's wait timeout.
    GpuTimeout,
    /// The device completed a submission without running it (a readback lacked its canary). The
    /// renderer refuses further work; only a new process gets a working device.
    GpuWorkDropped,
    /// The GPU rejected this frame's work (failed allocation or invalid use). Nothing ran, the
    /// device is fine, and the renderer kept nothing of the frame.
    Gpu {
        /// The class of error the GPU reported.
        kind: alpha2_gpu::GpuErrorKind,
    },
    /// The GPU refused to create a pipeline the frame draws with. After the same failure twice in
    /// a row the renderer answers with it again without asking the driver.
    PipelineCreation {
        /// The effect with its version, or the renderer's own pass.
        pipeline: Arc<str>,
        /// The class of error the GPU reported.
        kind: alpha2_gpu::GpuErrorKind,
        /// The driver's description.
        message: Arc<str>,
    },
    /// The device can no longer create the resources a frame needs; the renderer refuses further
    /// work.
    GpuDeviceLost,
    /// The device was lost after a recent submission kept the GPU busy for at least half the OS
    /// watchdog ([`alpha2_gpu::hung_threshold_ms`]), or submissions completed together did and
    /// ran more than [`alpha2_gpu::MARGIN`] times their predicted time. Rerunning the same work
    /// will hang again.
    GpuDeviceHung {
        /// The export frame the long submission rendered, when known; for several, the first's.
        frame: Option<u64>,
        /// That frame's timeline time, in ticks, when known.
        time_ticks: Option<i64>,
        /// How long the submission, or the submissions together, kept the GPU busy, in
        /// milliseconds.
        gpu_ms: u32,
        /// Submissions whose completions were seen together, so only their total is known; 1 for
        /// one submission.
        submissions: u32,
        /// Whether `gpu_ms` is measured; otherwise a completion was seen late and it is an upper
        /// bound.
        measured: bool,
        /// The watchdog it was measured against, in milliseconds.
        watchdog_ms: u32,
    },
    /// An HDR (PQ or HLG) source met [`crate::ColorPolicy::RejectHdr`].
    UnsupportedHdr,
    /// A source belongs to the other backend (CPU source on GPU renderer or vice versa).
    InvalidSource,
    /// A pack was asked for an output color it cannot write: an HDR transfer, or primaries
    /// other than BT.709 or BT.601. Packs follow the color's matrix and range only.
    UnsupportedOutputColor(alpha2_media::ColorMetadata),
    /// A pass wrote more uniform data than its frame reserved, a defect in the renderer. The
    /// frame fails; the renderer stays usable.
    UniformArenaOverrun,
    /// The textures one frame holds at once need more than the GPU memory budget the adapter
    /// reports, so the frame was not drawn. Freeing idle textures cannot make it fit.
    FrameExceedsGpuMemory {
        /// Bytes of textures the frame holds at its peak.
        needed: u64,
        /// The adapter's memory budget, in bytes.
        budget: u64,
    },
    /// Reading the frame back needs a larger buffer than the device allows, so the frame was not
    /// drawn. A smaller frame fits.
    ReadbackExceedsBufferLimit {
        /// Bytes of the buffer the frame is read through.
        needed: u64,
        /// The largest buffer the device allows, in bytes.
        limit: u64,
    },
}

const fn article(kind: alpha2_gpu::GpuErrorKind) -> &'static str {
    match kind {
        alpha2_gpu::GpuErrorKind::Validation => "a",
        _ => "an",
    }
}

impl fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroDimension => formatter.write_str("render dimensions must be non-zero"),
            Self::DimensionTooLarge => {
                formatter.write_str("render dimensions exceed the supported texture budget")
            }
            Self::InvalidColor => {
                formatter.write_str(
                    "color components must be finite values from zero to one, premultiplied: none above alpha",
                )
            }
            Self::InvalidVisual => formatter.write_str("layer presentation values are invalid"),
            Self::InvalidEffectParameter => formatter.write_str("effect parameter is invalid"),
            Self::UnknownEffect => formatter.write_str("effect is not registered"),
            Self::InvalidEffectParams => {
                formatter.write_str("effect parameters do not match schema")
            }
            Self::InvalidEffectResource => formatter.write_str("effect resource is invalid"),
            Self::MissingEffectResource => {
                formatter.write_str("effect resource is missing or not registered")
            }
            Self::MissingText => {
                formatter.write_str("text was not prepared for this frame and size")
            }
            Self::EffectResourceKindMismatch => {
                formatter.write_str("effect resource kind does not match schema")
            }
            Self::MissingEffectInput => formatter.write_str("effect input texture is missing"),
            Self::InvalidImageData => {
                formatter.write_str("RGBA byte length does not match the image size")
            }
            Self::TextureReadback(failure) => {
                write!(formatter, "GPU texture readback failed: {failure}")
            }
            Self::Stopped => formatter.write_str("the frame was cancelled before it was drawn"),
            Self::InvalidGraph => formatter.write_str("render graph is structurally invalid"),
            Self::ExternalTextureSync(None) => {
                formatter.write_str("external texture synchronization failed")
            }
            Self::ExternalTextureSync(Some(fault)) => write!(
                formatter,
                "external texture synchronization failed ({})",
                fault.as_str()
            ),
            Self::InvalidPlaneTarget => formatter.write_str(
                "NV12 plane targets must be an R8 luma and an RG8 chroma render attachment at the output size and half of it",
            ),
            Self::GpuTimeout => formatter.write_str(GPU_TIMEOUT_MESSAGE),
            Self::GpuWorkDropped => formatter.write_str(GPU_WORK_DROPPED_MESSAGE),
            Self::Gpu { kind } => write!(
                formatter,
                "the GPU rejected this frame's work with {} {} error",
                article(*kind),
                kind.as_str()
            ),
            Self::PipelineCreation {
                pipeline,
                kind,
                message,
            } => write!(
                formatter,
                "the GPU refused to create the pipeline of {pipeline} with {} {} error: \
                 {message}",
                article(*kind),
                kind.as_str()
            ),
            Self::GpuDeviceLost => formatter.write_str(GPU_DEVICE_LOST_MESSAGE),
            Self::GpuDeviceHung {
                frame,
                gpu_ms,
                submissions,
                measured,
                watchdog_ms,
                ..
            } => device_hung(
                formatter,
                *frame,
                (*gpu_ms, *submissions, *measured),
                *watchdog_ms,
            ),
            Self::UnsupportedHdr => {
                formatter.write_str("the color policy refuses HDR (PQ or HLG) sources")
            }
            Self::InvalidSource => {
                formatter.write_str("the source belongs to another renderer backend")
            }
            Self::UnsupportedOutputColor(color) => write!(
                formatter,
                "the output color ({:?} primaries, {:?} transfer) cannot be packed: packs write \
                 BT.709 or BT.601 primaries with an SDR transfer",
                color.primaries, color.transfer
            ),
            Self::UniformArenaOverrun => formatter.write_str(UNIFORM_ARENA_OVERRUN_MESSAGE),
            Self::FrameExceedsGpuMemory { needed, budget } => {
                frame_exceeds_memory(formatter, *needed, *budget)
            }
            Self::ReadbackExceedsBufferLimit { needed, limit } => {
                readback_exceeds_limit(formatter, *needed, *limit)
            }
        }
    }
}

impl std::error::Error for RenderError {}

/// Where a texture readback failed.
///
/// `wgpu`'s `BufferAsyncError` carries no cause, so [`Self::MapFailed`] only says mapping was
/// refused; device diagnostics (`alpha2_gpu::GpuDiagnosticLog`) may explain it. None of these
/// implies memory exhaustion.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ReadbackFailure {
    /// The rendered texture's format or size is not one the readback packs.
    UnsupportedTarget,
    /// A row, plane, or buffer size overflowed or could not be represented.
    Layout,
    /// Mapping was requested twice for one readback.
    DuplicateMapRequest,
    /// The GPU refused to map the staging buffer.
    MapFailed,
    /// The mapping callback was dropped without reporting.
    CallbackDropped,
    /// The staging buffer was read before its mapping succeeded.
    NotMapped,
    /// A caller-supplied plane destination is too small for the frame.
    DestinationTooSmall,
    /// The device was polled for a submission it did not recognise.
    SubmissionMismatch,
}

impl ReadbackFailure {
    /// Stable lowercase name for logs and protocols.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedTarget => "unsupported-target",
            Self::Layout => "layout",
            Self::DuplicateMapRequest => "duplicate-map-request",
            Self::MapFailed => "map-failed",
            Self::CallbackDropped => "callback-dropped",
            Self::NotMapped => "not-mapped",
            Self::DestinationTooSmall => "destination-too-small",
            Self::SubmissionMismatch => "submission-mismatch",
        }
    }
}

impl fmt::Display for ReadbackFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

fn device_hung(
    formatter: &mut fmt::Formatter<'_>,
    frame: Option<u64>,
    (gpu_ms, submissions, measured): (u32, u32, bool),
    watchdog_ms: u32,
) -> fmt::Result {
    formatter.write_str("GPU device hung: ")?;
    let ran = if measured { "ran" } else { "ran up to" };
    let within = if measured { "in" } else { "within" };
    match (frame, submissions) {
        (Some(frame), 0 | 1) => {
            write!(
                formatter,
                "frame {frame} {ran} {gpu_ms} ms in one submission"
            )?;
        }
        (None, 0 | 1) => write!(formatter, "a submission {ran} {gpu_ms} ms")?,
        (Some(frame), submissions) => write!(
            formatter,
            "{submissions} submissions from frame {frame} on completed together \
                 {within} {gpu_ms} ms"
        )?,
        (None, submissions) => write!(
            formatter,
            "{submissions} submissions completed together {within} {gpu_ms} ms"
        )?,
    }
    write!(
        formatter,
        " against a {watchdog_ms} ms watchdog; this work stops the GPU, so it is not \
             retried on the GPU"
    )
}

fn frame_exceeds_memory(
    formatter: &mut fmt::Formatter<'_>,
    needed: u64,
    budget: u64,
) -> fmt::Result {
    write!(
        formatter,
        "GPU out of memory: one frame needs {needed} bytes of textures, more than the \
         {budget}-byte GPU memory budget"
    )
}

fn readback_exceeds_limit(
    formatter: &mut fmt::Formatter<'_>,
    needed: u64,
    limit: u64,
) -> fmt::Result {
    write!(
        formatter,
        "reading one frame back needs a buffer of {needed} bytes, more than the {limit} bytes \
         this GPU device allows"
    )
}

const UNIFORM_ARENA_OVERRUN_MESSAGE: &str =
    "a pass wrote more uniform data than its frame reserved; this is a renderer defect";

/// Message every GPU wait timeout carries, so hosts can classify errors from text alone.
pub use alpha2_media::GPU_TIMEOUT_MESSAGE;

/// Message of [`RenderError::GpuWorkDropped`]; names a lost device, as hosts classify it.
pub const GPU_WORK_DROPPED_MESSAGE: &str = "GPU device lost: it completed submitted work without \
     running it (a readback lacked its canary), so this process can no longer render";

/// The message of [`RenderError::GpuDeviceLost`].
pub const GPU_DEVICE_LOST_MESSAGE: &str = "GPU device lost: it can no longer make the resources \
     a frame needs, so this process can no longer render";

/// Default native wait for GPU work before giving up.
pub const DEFAULT_GPU_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub(crate) const fn poll_error(error: alpha2_gpu::GpuPollError) -> RenderError {
    match error {
        alpha2_gpu::GpuPollError::Timeout => RenderError::GpuTimeout,
        alpha2_gpu::GpuPollError::DeviceLost => RenderError::GpuDeviceLost,
        _ => RenderError::TextureReadback(ReadbackFailure::SubmissionMismatch),
    }
}
