use std::ffi::CString;
use std::fmt;
use std::ptr;
use std::sync::{Mutex, MutexGuard};

use rsmpeg::{
    avutil::{AVBufferRef, AVFrame, AVHWDeviceContext},
    ffi,
};

use crate::error::BridgeError;
use crate::hw::{alloc_hwdevice, download_hardware_frame};
use crate::{DecodedFrame, interop};

/// Maximum number of Vulkan images described by an `FFmpeg` hardware frame.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub const MAX_VULKAN_PLANES: usize = interop::ALPHA2_MAX_VULKAN_PLANES as usize;

/// Raw shared-device description used to initialize `FFmpeg`'s Vulkan context.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[derive(Clone, Debug)]
pub struct VulkanDeviceInfo {
    /// Raw `VkInstance`.
    pub instance: u64,
    /// Raw `VkPhysicalDevice`.
    pub physical_device: u64,
    /// Raw `VkDevice`.
    pub device: u64,
    /// Queue family used by wgpu and native barriers.
    pub graphics_queue_family: u32,
    /// Enabled graphics queues in that family.
    pub graphics_queue_count: u32,
    /// Dedicated video decode queue family.
    pub decode_queue_family: u32,
    /// Enabled decode queues in that family.
    pub decode_queue_count: u32,
    /// Vulkan video codec-operation flags.
    pub decode_video_caps: u32,
    /// Dedicated video encode queue family. Ignored when the count is zero.
    pub encode_queue_family: u32,
    /// Enabled encode queues in that family, or zero when this device has none.
    pub encode_queue_count: u32,
    /// Vulkan video encode codec-operation flags.
    pub encode_video_caps: u32,
    /// Enabled core feature bits required by `FFmpeg`'s context contract.
    pub core_features: [u32; 4],
    /// Whether `timelineSemaphore` is enabled on the device; the context is refused without it.
    pub timeline_semaphore: u32,
    /// Whether `synchronization2` is enabled on the device.
    pub synchronization2: u32,
    /// Whether `samplerYcbcrConversion` is enabled on the device.
    pub sampler_ycbcr_conversion: u32,
    /// Whether `videoMaintenance1` is enabled on the device.
    pub video_maintenance1: u32,
    /// Whether `videoDecodeVP9` (`VK_KHR_video_decode_vp9`) is enabled on the device.
    pub video_decode_vp9: u32,
    /// Enabled instance extension names.
    pub instance_extensions: Vec<String>,
    /// Enabled device extension names.
    pub device_extensions: Vec<String>,
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub(crate) use interop::Alpha2VulkanDeviceInfo as VulkanDeviceDescriptor;

/// Serializes one shared Vulkan queue family across `FFmpeg` and the renderer.
///
/// Takes the same recursive lock `FFmpeg` takes around its submissions. Only contexts made by
/// [`create_vulkan_device_context`] have it.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub struct VulkanQueueLock {
    device: AVHWDeviceContext,
    queue_family: u32,
}

// SAFETY: after construction the context is only read to pass its pointer to the shim's lock and
// unlock, which synchronize on their own mutex. The single owner drops the reference once.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
unsafe impl Sync for VulkanQueueLock {}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl fmt::Debug for VulkanQueueLock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VulkanQueueLock")
            .field("queue_family", &self.queue_family)
            .finish_non_exhaustive()
    }
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl VulkanQueueLock {
    /// Locks submissions to `queue_family` on `device`.
    ///
    /// # Errors
    /// Returns an input error unless `device` came from [`create_vulkan_device_context`] and has a
    /// lock for `queue_family`.
    #[allow(clippy::cast_ptr_alignment)]
    pub fn new(device: AVHWDeviceContext, queue_family: u32) -> Result<Self, BridgeError> {
        // SAFETY: `device` keeps the context live; the shim reads only its type, free callback and
        // its own state.
        let lockable = unsafe {
            alpha2_vulkan_queue_lockable(
                device.data.cast::<ffi::AVHWDeviceContext>().cast_const(),
                queue_family,
            )
        };
        if lockable == 0 {
            return Err(BridgeError::InvalidInput(
                "Vulkan queue lock needs a family of a device the bridge initialized",
            ));
        }
        Ok(Self {
            device,
            queue_family,
        })
    }

    /// Holds the queue lock until the guard drops; the guard stays on this thread.
    #[must_use]
    pub fn lock(&self) -> VulkanQueueGuard<'_> {
        // SAFETY: the guard is neither Send nor Sync and releases this exactly once.
        unsafe { self.raw_lock() };
        VulkanQueueGuard {
            lock: self,
            _owning_thread: std::marker::PhantomData,
        }
    }

    /// Acquires the queue lock without a guard, for adapters with their own lock/unlock protocol.
    ///
    /// # Safety
    /// The calling thread must release it with exactly one [`Self::raw_unlock`], in reverse order
    /// of its other holds on this lock.
    #[allow(clippy::cast_ptr_alignment)]
    pub unsafe fn raw_lock(&self) {
        // SAFETY: `new` checked the shim set up this context with a lock for this family, and the
        // retained context keeps it alive.
        unsafe {
            alpha2_vulkan_queue_lock(
                self.device.data.cast::<ffi::AVHWDeviceContext>(),
                self.queue_family,
            );
        }
    }

    /// Releases a hold taken by [`Self::raw_lock`].
    ///
    /// # Safety
    /// The calling thread must hold the lock from an unreleased [`Self::raw_lock`], and this must
    /// be its most recent hold. An unbalanced release lets two submissions reach the queue at once.
    #[allow(clippy::cast_ptr_alignment)]
    pub unsafe fn raw_unlock(&self) {
        // SAFETY: the caller holds this lock on this thread, per the contract above.
        unsafe {
            alpha2_vulkan_queue_unlock(
                self.device.data.cast::<ffi::AVHWDeviceContext>(),
                self.queue_family,
            );
        }
    }
}

/// One hold of a [`VulkanQueueLock`], released on drop on the thread that took it.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[derive(Debug)]
pub struct VulkanQueueGuard<'a> {
    lock: &'a VulkanQueueLock,
    _owning_thread: std::marker::PhantomData<*const ()>,
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl Drop for VulkanQueueGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `lock` took this hold on this thread (the guard is not Send), and guards drop in
        // reverse order of creation.
        unsafe { self.lock.raw_unlock() };
    }
}

/// Keeps every `FFmpeg` submission that uses frames of one shared device out while it is held.
///
/// Only contexts made by [`create_vulkan_device_context`] have it. It is recursive, and it is taken
/// before any frame or queue lock.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[derive(Clone)]
struct VulkanFrameGate(AVBufferRef);

// SAFETY: the context is only read to pass its pointer to the shim, which locks its own mutex.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
unsafe impl Sync for VulkanFrameGate {}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl VulkanFrameGate {
    /// The gate of the device `frame` belongs to, or `None` for a device without one.
    #[allow(clippy::cast_ptr_alignment)]
    fn of(frame: &AVFrame) -> Option<Self> {
        if frame.hw_frames_ctx.is_null() {
            return None;
        }
        // SAFETY: the frame keeps its frames context live, which owns a reference to its device.
        let device = unsafe {
            let frames = (*frame.hw_frames_ctx).data.cast::<ffi::AVHWFramesContext>();
            ffi::av_buffer_ref((*frames).device_ref)
        };
        // SAFETY: the new reference is owned by this value alone.
        let device = unsafe { AVBufferRef::from_raw(ptr::NonNull::new(device)?) };
        // SAFETY: `device` keeps the context live; the shim reads only its type and free callback.
        let gated = unsafe {
            alpha2_vulkan_has_frame_gate(device.data.cast::<ffi::AVHWDeviceContext>().cast_const())
        };
        (gated != 0).then_some(Self(device))
    }

    #[allow(clippy::cast_ptr_alignment)]
    fn lock(&self) -> VulkanFrameGateGuard {
        // SAFETY: the retained context is live; the guard releases this hold once, on this thread.
        unsafe { alpha2_vulkan_frame_gate_lock(self.0.data.cast::<ffi::AVHWDeviceContext>()) };
        VulkanFrameGateGuard {
            gate: self.clone(),
            _owning_thread: std::marker::PhantomData,
        }
    }
}

/// One hold of a device's frame gate, released on drop on the thread that took it.
///
/// Waiting for the GPU under it can stop every decoder of the device.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[must_use]
pub struct VulkanFrameGateGuard {
    gate: VulkanFrameGate,
    _owning_thread: std::marker::PhantomData<*const ()>,
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl fmt::Debug for VulkanFrameGateGuard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VulkanFrameGateGuard")
            .finish_non_exhaustive()
    }
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl Drop for VulkanFrameGateGuard {
    #[allow(clippy::cast_ptr_alignment)]
    fn drop(&mut self) {
        // SAFETY: `lock` took this hold on this thread, and the gate keeps the context live.
        unsafe {
            alpha2_vulkan_frame_gate_unlock(self.gate.0.data.cast::<ffi::AVHWDeviceContext>());
        }
    }
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
unsafe extern "C" {
    fn alpha2_vulkan_has_frame_gate(context: *const ffi::AVHWDeviceContext) -> i32;
    fn alpha2_vulkan_frame_gate_lock(context: *mut ffi::AVHWDeviceContext);
    fn alpha2_vulkan_frame_gate_unlock(context: *mut ffi::AVHWDeviceContext);
    fn alpha2_vulkan_queue_lockable(
        context: *const ffi::AVHWDeviceContext,
        queue_family: u32,
    ) -> i32;
    fn alpha2_vulkan_queue_lock(context: *mut ffi::AVHWDeviceContext, queue_family: u32);
    fn alpha2_vulkan_queue_unlock(context: *mut ffi::AVHWDeviceContext, queue_family: u32);
    pub(crate) fn alpha2_vulkan_device_init(
        context: *mut ffi::AVHWDeviceContext,
        info: *const VulkanDeviceDescriptor,
        owner: *mut std::ffi::c_void,
        release_owner: unsafe extern "C" fn(*mut std::ffi::c_void),
    ) -> i32;
    fn alpha2_vulkan_decode_session(
        device: *const ffi::AVBufferRef,
        minimums: *const crate::interop::Alpha2DecodeMinimums,
    ) -> *mut ffi::AVBufferRef;
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
unsafe extern "C" fn release_vulkan_owner(owner: *mut std::ffi::c_void) {
    // SAFETY: `create_vulkan_device_context` leaked this box, and it is released once.
    drop(unsafe { Box::from_raw(owner.cast::<Box<dyn std::any::Any + Send + Sync>>()) });
}

/// Initializes an `FFmpeg` Vulkan device context over an application-owned device.
///
/// The context keeps `owner` until its last reference is gone, whether that is a decoder, an
/// encoder or a decoded picture, and drops it after its last use of the device. An `owner` that
/// holds a reference to the context itself is never dropped.
///
/// # Safety
/// The handles in `info` must be live, belong together, have been created with the queues,
/// features and extensions `info` names, and stay valid until `owner` drops.
///
/// # Errors
/// Returns an input error for invalid extension names or an `FFmpeg` error when the context cannot
/// be initialized.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[allow(clippy::cast_ptr_alignment)]
pub unsafe fn create_vulkan_device_context(
    info: &VulkanDeviceInfo,
    owner: Box<dyn std::any::Any + Send + Sync>,
) -> Result<AVHWDeviceContext, BridgeError> {
    let instance = info
        .instance_extensions
        .iter()
        .map(|s| CString::new(s.as_str()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| BridgeError::InvalidInput("Vulkan extension contains NUL"))?;
    let device = info
        .device_extensions
        .iter()
        .map(|s| CString::new(s.as_str()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| BridgeError::InvalidInput("Vulkan extension contains NUL"))?;
    let instance_ptrs = instance.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
    let device_ptrs = device.iter().map(|s| s.as_ptr()).collect::<Vec<_>>();
    let raw = VulkanDeviceDescriptor {
        instance: info.instance,
        physical_device: info.physical_device,
        device: info.device,
        graphics_queue_family: info.graphics_queue_family,
        graphics_queue_count: info.graphics_queue_count,
        decode_queue_family: info.decode_queue_family,
        decode_queue_count: info.decode_queue_count,
        decode_video_caps: info.decode_video_caps,
        encode_queue_family: info.encode_queue_family,
        encode_queue_count: info.encode_queue_count,
        encode_video_caps: info.encode_video_caps,
        shader_image_gather_extended: info.core_features[0],
        fragment_stores_and_atomics: info.core_features[1],
        shader_int64: info.core_features[2],
        vertex_pipeline_stores_and_atomics: info.core_features[3],
        timeline_semaphore: info.timeline_semaphore,
        synchronization2: info.synchronization2,
        sampler_ycbcr_conversion: info.sampler_ycbcr_conversion,
        video_maintenance1: info.video_maintenance1,
        video_decode_vp9: info.video_decode_vp9,
        instance_extensions: instance_ptrs.as_ptr(),
        instance_extension_count: u32::try_from(instance_ptrs.len())
            .map_err(|_| BridgeError::InvalidInput("too many Vulkan extensions"))?,
        device_extensions: device_ptrs.as_ptr(),
        device_extension_count: u32::try_from(device_ptrs.len())
            .map_err(|_| BridgeError::InvalidInput("too many Vulkan extensions"))?,
    };
    let mut context = alloc_hwdevice(ffi::AV_HWDEVICE_TYPE_VULKAN, "Vulkan")?;
    let device_context = context.data.cast::<ffi::AVHWDeviceContext>();
    let owner = Box::into_raw(Box::new(owner)).cast::<std::ffi::c_void>();
    // SAFETY: the context is freshly allocated and writable, the shim copies the extension names,
    // the caller guarantees the handles, and `owner` is what `release_vulkan_owner` takes.
    let result = unsafe {
        alpha2_vulkan_device_init(device_context, &raw const raw, owner, release_vulkan_owner)
    };
    if result < 0 {
        // SAFETY: a failed initialization does not take the owner.
        unsafe { release_vulkan_owner(owner) };
        return Err(BridgeError::FfmpegCode(result));
    }
    context.init().map_err(BridgeError::Ffmpeg)?;
    Ok(context)
}

/// A reference to the `FFmpeg` device context `device` for one decoder session, which
/// [`vulkan_get_format_callback`] refuses pictures below `minimums` and whose refusal
/// [`crate::refused_size`] tells.
///
/// # Errors
/// Returns an error when `FFmpeg` has no memory for it.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub fn vulkan_decode_session(
    device: &AVHWDeviceContext,
    minimums: crate::DecodeMinimums,
) -> Result<AVHWDeviceContext, BridgeError> {
    let minimums = minimums.descriptor();
    // SAFETY: `device` is a live reference; the shim takes its own and copies the minimums.
    let session = unsafe { alpha2_vulkan_decode_session(device.as_ptr(), &raw const minimums) };
    let session = std::ptr::NonNull::new(session)
        .ok_or(BridgeError::FfmpegCode(ffi::AVERROR(ffi::ENOMEM)))?;
    // SAFETY: `AVHWDeviceContext` is `repr(transparent)` over `AVBufferRef`, and `session` is a new
    // reference to a hardware device context, which this takes over.
    Ok(unsafe {
        std::mem::transmute::<rsmpeg::avutil::AVBufferRef, AVHWDeviceContext>(
            rsmpeg::avutil::AVBufferRef::from_raw(session),
        )
    })
}

/// Opaque Vulkan handles and synchronization state for one `FFmpeg` hardware frame.
///
/// The caller must not destroy the handles and must retain the source `AVFrame` while using them.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VulkanFrameInfo {
    /// `FFmpeg` hardware pixel format.
    pub hardware_format: i32,
    /// Software layout represented by the hardware frames context.
    pub software_format: i32,
    /// Visible frame width.
    pub width: i32,
    /// Visible frame height.
    pub height: i32,
    /// Allocated image width, padded to whole macroblocks.
    pub coded_width: i32,
    /// Allocated image height, padded to whole macroblocks.
    pub coded_height: i32,
    /// Number of non-null Vulkan images.
    pub plane_count: u32,
    /// Whether `FFmpeg` allocated the image with sampled-image usage.
    pub sampled: bool,
    /// `VkInstance` identity.
    pub instance: u64,
    /// `VkPhysicalDevice` identity.
    pub physical_device: u64,
    /// `VkDevice` identity.
    pub device: u64,
    /// Per-plane `VkImage` identities.
    pub images: [u64; MAX_VULKAN_PLANES],
    /// Per-plane Vulkan formats.
    pub formats: [u32; MAX_VULKAN_PLANES],
    /// Current per-plane image layouts.
    pub layouts: [u32; MAX_VULKAN_PLANES],
    /// Current per-plane access masks.
    pub access: [u32; MAX_VULKAN_PLANES],
    /// Per-plane timeline semaphore identities.
    pub semaphores: [u64; MAX_VULKAN_PLANES],
    /// Values that an importing submission must wait for.
    pub semaphore_values: [u64; MAX_VULKAN_PLANES],
    /// Current image queue-family ownership.
    pub queue_families: [u32; MAX_VULKAN_PLANES],
}

/// Vulkan image and synchronization state of one hardware frame, read under the frame lock.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub type VulkanFrameDescriptor = interop::Alpha2VulkanFrameInfo;

/// Locked `FFmpeg` Vulkan surface state passed to the native GPU boundary.
///
/// Editing a record changes no frame by itself. The record a guard writes back is reachable only
/// through the `unsafe` `access_mut`, since its values must describe work actually submitted.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[repr(transparent)]
#[derive(Default)]
pub struct VulkanFrameAccess(interop::Alpha2VulkanFrameAccess);

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl VulkanFrameAccess {
    /// The frame's images and their synchronization state.
    #[must_use]
    pub const fn frame(&self) -> &VulkanFrameDescriptor {
        &self.0.frame
    }

    /// Mutable frame state; see [`VulkanFrameAccessGuard::access_mut`] for what it must hold.
    pub const fn frame_mut(&mut self) -> &mut VulkanFrameDescriptor {
        &mut self.0.frame
    }

    /// The frames context's `VkAllocationCallbacks`, or zero.
    #[must_use]
    pub const fn allocator(&self) -> u64 {
        self.0.allocator
    }

    /// The queue family the frame's images are owned by.
    #[must_use]
    pub const fn queue_family(&self) -> u32 {
        self.0.queue_family
    }

    /// Array layers of each image.
    #[must_use]
    pub const fn layer_count(&self) -> u32 {
        self.0.layer_count
    }
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
unsafe extern "C" {
    fn alpha2_vulkan_get_format(
        context: *mut ffi::AVCodecContext,
        formats: *const ffi::AVPixelFormat,
    ) -> ffi::AVPixelFormat;
    fn alpha2_vulkan_frame_info(
        frame: *const ffi::AVFrame,
        output: *mut VulkanFrameDescriptor,
    ) -> i32;
    fn alpha2_vulkan_frames_configure(frames: *mut ffi::AVBufferRef, usage: u32) -> i32;
    fn alpha2_vulkan_frames_usage(frames: *const ffi::AVBufferRef) -> u32;
    fn alpha2_vulkan_frame_access_begin(
        frame: *mut ffi::AVFrame,
        output: *mut VulkanFrameAccess,
    ) -> i32;
    fn alpha2_vulkan_frame_access_end(
        begun: *const interop::Alpha2VulkanFrameAccess,
        updated: *const VulkanFrameAccess,
    );
}

/// Why the Vulkan shim refused a frame (its own codes, not `FFmpeg`'s).
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
const fn vulkan_frame_refusal(status: i32) -> BridgeError {
    BridgeError::InvalidInput(match status {
        -1 => "frame is not a Vulkan hardware frame",
        -2 => "Vulkan frame has no hardware frames or device context",
        -3 => "Vulkan frame has no images",
        -4 => "Vulkan frames context has no frame or queue locks, or no layers",
        -5 => "Vulkan device has no graphics or compute queue",
        _ => "Vulkan frame could not be read",
    })
}

/// Ref-counted ownership of an opaque `FFmpeg` Vulkan frame.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub struct VulkanFrameLease {
    pub(crate) frame: Mutex<AVFrame>,
    gate: Option<VulkanFrameGate>,
    download: Mutex<()>,
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl fmt::Debug for VulkanFrameLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VulkanFrameLease")
            .finish_non_exhaustive()
    }
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl VulkanFrameLease {
    /// Takes ownership of one decoded `AV_PIX_FMT_VULKAN` frame.
    #[must_use]
    pub fn new(frame: AVFrame) -> Self {
        Self {
            gate: VulkanFrameGate::of(&frame),
            frame: Mutex::new(frame),
            download: Mutex::new(()),
        }
    }

    /// Keeps every `FFmpeg` submission on this frame's device out until the guard drops, so that a
    /// submission of several frames is made as one. `None` on a device the bridge did not set up.
    pub fn lock_gate(&self) -> Option<VulkanFrameGateGuard> {
        self.gate.as_ref().map(VulkanFrameGate::lock)
    }

    fn lock_frame(&self) -> MutexGuard<'_, AVFrame> {
        self.frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Copies this frame's pixels to the CPU. Row padding is zeroed, so the planes can be shared.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when `FFmpeg` cannot transfer the frame.
    pub fn download(&self) -> Result<DecodedFrame, BridgeError> {
        let _one_at_a_time = self
            .download
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let frame = self.lock_frame().clone();
        download_hardware_frame(&frame).map(|frame| DecodedFrame {
            frame,
            written: true,
        })
    }

    /// Returns a locked snapshot of the frame's native image state.
    ///
    /// # Errors
    /// Returns [`BridgeError`] when the frame or its hardware context is invalid.
    pub fn info(&self) -> Result<VulkanFrameInfo, BridgeError> {
        let _gate = self.lock_gate();
        vulkan_frame_info(&self.lock_frame())
    }

    /// Locks the `FFmpeg` frame and queue for one native GPU handoff.
    ///
    /// # Errors
    /// Returns [`BridgeError`] if the frame has no usable sampled images or queue.
    pub fn lock_access(&self) -> Result<VulkanFrameAccessGuard<'_>, BridgeError> {
        let gate = self.lock_gate();
        let mut frame = self.lock_frame();
        let mut access = VulkanFrameAccess::default();
        // SAFETY: the mutex guard borrows the frame exclusively until the end call in Drop.
        let result =
            unsafe { alpha2_vulkan_frame_access_begin(frame.as_mut_ptr(), &raw mut access) };
        if result != 0 {
            return Err(vulkan_frame_refusal(result));
        }
        Ok(VulkanFrameAccessGuard {
            _frame: frame,
            _gate: gate,
            begun: access.0,
            access,
            committed: false,
        })
    }
}

/// Guard for one locked `FFmpeg` frame and queue handoff.
///
/// Safe code cannot change what is written back: an unsignaled timeline value hangs later users and
/// a wrong layout makes the contents undefined.
///
/// ```compile_fail,E0133
/// # fn forge(lease: &alpha2_ffmpeg_bridge::VulkanFrameLease) {
/// let mut guard = lease.lock_access().unwrap();
/// guard.access_mut().frame_mut().semaphore_values[0] += 1000;
/// guard.commit();
/// # }
/// ```
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub struct VulkanFrameAccessGuard<'a> {
    _frame: MutexGuard<'a, AVFrame>,
    _gate: Option<VulkanFrameGateGuard>,
    // What `begin` locked, which the end call releases and checks the write-back against.
    begun: interop::Alpha2VulkanFrameAccess,
    access: VulkanFrameAccess,
    committed: bool,
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl VulkanFrameAccessGuard<'_> {
    /// The frame's state while its `FFmpeg` locks are held.
    #[must_use]
    pub const fn access(&self) -> &VulkanFrameAccess {
        &self.access
    }

    /// The record written back on [`Self::commit`]. Planes whose image or semaphore changed and
    /// timeline values below the frame's are ignored.
    ///
    /// # Safety
    /// On commit, each layout and access mask must be what the submitted work leaves the image in,
    /// and each timeline value one that work submitted before the guard drops signals.
    #[must_use]
    pub const unsafe fn access_mut(&mut self) -> &mut VulkanFrameAccess {
        &mut self.access
    }

    /// Commits updated synchronization values when the guard is released.
    pub fn commit(&mut self) {
        self.committed = true;
    }
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl Drop for VulkanFrameAccessGuard<'_> {
    fn drop(&mut self) {
        let updated = if self.committed {
            &raw const self.access
        } else {
            ptr::null()
        };
        // SAFETY: `begun` is this frame's begin record on this thread (the guard is not Send), and
        // this is the unique end call. `access_mut`'s caller vouched for `access`.
        unsafe { alpha2_vulkan_frame_access_end(&raw const self.begun, updated) };
    }
}

/// One encoder-pool frame held open for a native GPU write.
///
/// Unlike a [`VulkanFrameLease`], an encoder-input frame has one owner, so it is borrowed directly.
/// The guard stays on the thread that began it, which holds the frame and queue mutexes.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub struct VulkanEncodeFrameAccess<'a> {
    frame: &'a mut AVFrame,
    // What `begin` locked, which the end call releases and checks the write-back against.
    begun: interop::Alpha2VulkanFrameAccess,
    access: VulkanFrameAccess,
    committed: bool,
    _owning_thread: std::marker::PhantomData<*const ()>,
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl<'a> VulkanEncodeFrameAccess<'a> {
    /// Retains the frame's buffers and hardware pool beyond this access guard.
    ///
    /// # Errors
    /// Returns an allocation error if `FFmpeg` cannot create the reference.
    pub fn retain_frame(&self) -> Result<AVFrame, BridgeError> {
        // SAFETY: the frame is live and locked; av_frame_clone makes an independent AVFrame.
        let raw = unsafe { ffi::av_frame_clone(self.frame.as_ptr()) };
        let raw = std::ptr::NonNull::new(raw)
            .ok_or(BridgeError::InvalidInput("cannot retain encode frame"))?;
        // SAFETY: the newly allocated frame is uniquely owned by this value.
        Ok(unsafe { AVFrame::from_raw(raw) })
    }

    /// Opens one handoff on an encoder-pool frame.
    ///
    /// # Errors
    /// Returns an error when the frame is not a usable Vulkan frame.
    pub fn begin(frame: &'a mut AVFrame) -> Result<Self, BridgeError> {
        let mut access = VulkanFrameAccess::default();
        // SAFETY: `frame` is borrowed until the guard drops, and Drop is the unique end call.
        let result =
            unsafe { alpha2_vulkan_frame_access_begin(frame.as_mut_ptr(), &raw mut access) };
        if result != 0 {
            return Err(vulkan_frame_refusal(result));
        }
        Ok(Self {
            frame,
            begun: access.0,
            access,
            committed: false,
            _owning_thread: std::marker::PhantomData,
        })
    }

    /// The frame's state while its `FFmpeg` locks are held.
    #[must_use]
    pub const fn access(&self) -> &VulkanFrameAccess {
        &self.access
    }

    /// The record written back on [`Self::commit`], checked as in
    /// [`VulkanFrameAccessGuard::access_mut`].
    ///
    /// # Safety
    /// As for [`VulkanFrameAccessGuard::access_mut`].
    #[must_use]
    pub const unsafe fn access_mut(&mut self) -> &mut VulkanFrameAccess {
        &mut self.access
    }

    /// Writes the updated layout and timeline values back when released.
    pub fn commit(&mut self) {
        self.committed = true;
    }
}

#[cfg(all(target_os = "linux", feature = "hwdevice"))]
impl Drop for VulkanEncodeFrameAccess<'_> {
    fn drop(&mut self) {
        let updated = if self.committed {
            &raw const self.access
        } else {
            ptr::null()
        };
        // SAFETY: `begun` is this frame's begin record on this thread (the guard is not Send), and
        // this is the unique end call. `access_mut`'s caller vouched for `access`.
        unsafe { alpha2_vulkan_frame_access_end(&raw const self.begun, updated) };
    }
}

/// Returns the callback used by a Vulkan hardware decoder to select its opaque format.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[must_use]
pub fn vulkan_get_format_callback()
-> unsafe extern "C" fn(*mut ffi::AVCodecContext, *const ffi::AVPixelFormat) -> ffi::AVPixelFormat {
    alpha2_vulkan_get_format
}

/// Reads Vulkan image and synchronization metadata from an opaque hardware frame.
///
/// The shim takes the frame lock while copying layouts and semaphore values.
///
/// # Errors
/// Returns an error if the frame is not a valid Vulkan hardware frame.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub fn vulkan_frame_info(frame: &AVFrame) -> Result<VulkanFrameInfo, BridgeError> {
    let mut raw = VulkanFrameDescriptor::default();
    // SAFETY: `frame` is live and `raw` is a writable result; the shim checks FFmpeg's pointers
    // before dereferencing them.
    let result = unsafe { alpha2_vulkan_frame_info(frame.as_ptr(), &raw mut raw) };
    if result != 0 {
        return Err(vulkan_frame_refusal(result));
    }
    Ok(VulkanFrameInfo {
        hardware_format: raw.hardware_format,
        software_format: raw.software_format,
        width: raw.width,
        height: raw.height,
        coded_width: raw.coded_width,
        coded_height: raw.coded_height,
        plane_count: raw.plane_count,
        sampled: raw.sampled != 0,
        instance: raw.instance,
        physical_device: raw.physical_device,
        device: raw.device,
        images: raw.images,
        formats: raw.formats,
        layouts: raw.layouts,
        access: raw.access,
        semaphores: raw.semaphores,
        semaphore_values: raw.semaphore_values,
        queue_families: raw.queue_families,
    })
}

/// `VkImageUsageFlags` an encoder-input pool needs beyond `FFmpeg`'s own.
///
/// `TRANSFER_DST` for the renderer's copy, `SAMPLED` for wgpu import, `TRANSFER_SRC` for readback
/// checks, `VIDEO_ENCODE_SRC` for the encoder.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub const VULKAN_ENCODE_INPUT_USAGE: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004 | 0x0000_4000;

/// Adds `usage` to a Vulkan frames context before it allocates its pool, and locks its frames by
/// the device's frame gate, as the bridge's decoder pools are.
///
/// Left at zero, `hwcontext_vulkan` picks a default that requires `STORAGE` support. A nonzero
/// usage is used exactly as given, so every flag must be supported by the format; encoder-input
/// pools ask for [`VULKAN_ENCODE_INPUT_USAGE`]. Call between `av_hwframe_ctx_alloc` and
/// `av_hwframe_ctx_init`.
///
/// # Errors
/// Returns an error when the context is not a Vulkan one.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
pub fn vulkan_frames_configure(
    frames: &mut rsmpeg::avutil::AVHWFramesContext,
    usage: u32,
) -> Result<(), BridgeError> {
    // SAFETY: `frames` is live; the shim checks the device type before it writes.
    let status = unsafe { alpha2_vulkan_frames_configure(frames.as_mut_ptr(), usage) };
    if status < 0 {
        return Err(BridgeError::FfmpegCode(status));
    }
    Ok(())
}

/// Usage the pool was created with, including the default `FFmpeg` picks for zero.
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
#[must_use]
pub fn vulkan_frames_usage(frames: &rsmpeg::avutil::AVHWFramesContext) -> u32 {
    // SAFETY: `frames` is live; the shim checks the device type before reading `hwctx`.
    unsafe { alpha2_vulkan_frames_usage(frames.as_ptr()) }
}
