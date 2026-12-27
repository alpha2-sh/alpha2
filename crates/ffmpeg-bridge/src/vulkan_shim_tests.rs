//! The Vulkan shim's device setup and queue locks, without a GPU.
//!
//! `alpha2_vulkan_device_init` never calls through its handles, so dummy handles exercise all of
//! the shim's setup and free path. Only a Vulkan loader is required.

#![allow(clippy::cast_ptr_alignment)]

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use super::*;
use interop::Alpha2VulkanQueueFamily as QueueFamily;

unsafe extern "C" {
    fn alpha2_vulkan_device_queue_families(
        context: *const ffi::AVHWDeviceContext,
        output: *mut QueueFamily,
        capacity: u32,
    ) -> i32;
}

// Vulkan queue and codec-operation bits.
const GRAPHICS: u32 = 0x1 | 0x2 | 0x4;
const DECODE: u32 = 0x20;
const ENCODE: u32 = 0x40;
const DECODE_CAPS: u32 = 0x1;
const ENCODE_CAPS: u32 = 0x1_0000;

/// A shim device context over dummy handles: graphics on family 0, decode on `decode`, optional
/// encode on `encode`.
fn shim_device(decode: u32, encode: Option<u32>) -> AVHWDeviceContext {
    let (context, status) = shim_device_status(decode, encode, true);
    assert_eq!(status, 0, "the shim needs a Vulkan loader to resolve from");
    context
}

/// [`shim_device`] with timeline semaphores on or off, and the shim's status.
fn shim_device_status(
    decode: u32,
    encode: Option<u32>,
    timeline: bool,
) -> (AVHWDeviceContext, i32) {
    static RELEASED: AtomicU32 = AtomicU32::new(0);
    shim_device_owned(decode, encode, timeline, &RELEASED)
}

unsafe extern "C" fn count_release(released: *mut std::ffi::c_void) {
    // SAFETY: the tests pass a counter that outlives the context.
    unsafe { &*released.cast::<AtomicU32>() }.fetch_add(1, Ordering::Relaxed);
}

fn shim_device_owned(
    decode: u32,
    encode: Option<u32>,
    timeline: bool,
    released: &'static AtomicU32,
) -> (AVHWDeviceContext, i32) {
    let instance_extensions = [
        c"VK_KHR_get_physical_device_properties2",
        c"VK_EXT_debug_utils",
    ]
    .map(CStr::as_ptr);
    let device_extensions = [
        c"VK_KHR_video_queue",
        c"VK_KHR_video_decode_queue",
        c"VK_KHR_video_decode_h264",
    ]
    .map(CStr::as_ptr);
    let info = VulkanDeviceDescriptor {
        instance: 0x10,
        physical_device: 0x20,
        device: 0x30,
        graphics_queue_family: 0,
        graphics_queue_count: 1,
        decode_queue_family: decode,
        decode_queue_count: 1,
        decode_video_caps: DECODE_CAPS,
        encode_queue_family: encode.unwrap_or(0),
        encode_queue_count: u32::from(encode.is_some()),
        encode_video_caps: ENCODE_CAPS,
        timeline_semaphore: u32::from(timeline),
        instance_extensions: instance_extensions.as_ptr(),
        instance_extension_count: 2,
        device_extensions: device_extensions.as_ptr(),
        device_extension_count: 3,
        ..Default::default()
    };
    let context = alloc_hwdevice(ffi::AV_HWDEVICE_TYPE_VULKAN, "Vulkan").expect("a Vulkan context");
    // SAFETY: a freshly allocated, writable Vulkan device context. The shim copies the extension
    // names before it returns and stores the dummy handles without calling through them.
    let status = unsafe {
        alpha2_vulkan_device_init(
            context.data.cast::<ffi::AVHWDeviceContext>(),
            &raw const info,
            std::ptr::from_ref(released).cast_mut().cast(),
            count_release,
        )
    };
    (context, status)
}

#[test]
fn the_shim_refuses_a_family_it_has_no_lock_for_and_a_device_without_timelines() {
    // AVERROR(EINVAL) on Linux.
    let einval = -22;
    let lockable = usize::try_from(interop::ALPHA2_MAX_QUEUE_FAMILIES).expect("count") - 1;
    let lockable = u32::try_from(lockable).expect("index");
    assert_eq!(shim_device_status(lockable, None, true).1, 0);
    assert_eq!(shim_device_status(lockable + 1, None, true).1, einval);
    assert_eq!(shim_device_status(1, Some(lockable + 1), true).1, einval);
    assert_eq!(shim_device_status(1, None, false).1, einval);
}

#[test]
fn a_device_releases_its_owner_with_its_last_reference_and_a_failed_one_never() {
    static RELEASED: AtomicU32 = AtomicU32::new(0);
    static REFUSED: AtomicU32 = AtomicU32::new(0);
    let (device, status) = shim_device_owned(1, None, true, &RELEASED);
    assert_eq!(status, 0);
    let second = device.clone();
    drop(device);
    assert_eq!(RELEASED.load(Ordering::Relaxed), 0);
    drop(second);
    assert_eq!(RELEASED.load(Ordering::Relaxed), 1);

    let (device, status) = shim_device_owned(1, None, false, &REFUSED);
    assert!(status < 0);
    drop(device);
    assert_eq!(REFUSED.load(Ordering::Relaxed), 0);
}

/// (family, queues, flags, video caps) per entry.
fn families(context: &AVHWDeviceContext) -> Vec<(i32, i32, u32, u32)> {
    let mut table = [QueueFamily::default(); 8];
    // SAFETY: the context is live, and the shim writes at most `table.len()` entries.
    let count = unsafe {
        alpha2_vulkan_device_queue_families(
            context.data.cast::<ffi::AVHWDeviceContext>().cast_const(),
            table.as_mut_ptr(),
            8,
        )
    };
    let count = usize::try_from(count).expect("a context the shim set up");
    table[..count]
        .iter()
        .map(|family| (family.index, family.count, family.flags, family.video_caps))
        .collect()
}

/// Every topology gives `FFmpeg` one entry per family carrying all its roles, including a family
/// that both decodes and encodes.
#[test]
fn the_shim_gives_ffmpeg_one_queue_family_entry_per_family_the_device_has() {
    let graphics = (0, 1, GRAPHICS, 0);
    for (decode, encode, expected) in [
        (
            1,
            Some(2),
            vec![
                graphics,
                (1, 1, DECODE, DECODE_CAPS),
                (2, 1, ENCODE, ENCODE_CAPS),
            ],
        ),
        (
            1,
            Some(1),
            vec![graphics, (1, 1, DECODE | ENCODE, DECODE_CAPS | ENCODE_CAPS)],
        ),
        (1, None, vec![graphics, (1, 1, DECODE, DECODE_CAPS)]),
        (
            1,
            Some(0),
            vec![
                (0, 1, GRAPHICS | ENCODE, ENCODE_CAPS),
                (1, 1, DECODE, DECODE_CAPS),
            ],
        ),
        (0, None, vec![(0, 1, GRAPHICS | DECODE, DECODE_CAPS)]),
        (
            0,
            Some(0),
            vec![(0, 1, GRAPHICS | DECODE | ENCODE, DECODE_CAPS | ENCODE_CAPS)],
        ),
        (
            0,
            Some(2),
            vec![
                (0, 1, GRAPHICS | DECODE, DECODE_CAPS),
                (2, 1, ENCODE, ENCODE_CAPS),
            ],
        ),
    ] {
        let context = shim_device(decode, encode);
        assert_eq!(
            families(&context),
            expected,
            "decode on {decode}, encode on {encode:?}"
        );
    }
}

/// Queue locks exist only for shim-made devices and families it keeps locks for; another device
/// type's private data must never be read as locks.
#[test]
fn a_queue_lock_is_only_made_over_a_device_the_bridge_set_up() {
    let ffmpeg_own = alloc_hwdevice(ffi::AV_HWDEVICE_TYPE_VULKAN, "Vulkan").expect("a context");
    assert!(matches!(
        VulkanQueueLock::new(ffmpeg_own, 0),
        Err(BridgeError::InvalidInput(_))
    ));

    let device = shim_device(1, None);
    assert!(VulkanQueueLock::new(device.clone(), 0).is_ok());
    assert!(VulkanQueueLock::new(device.clone(), 7).is_ok());
    assert!(
        VulkanQueueLock::new(device.clone(), 8).is_err(),
        "a family the shim keeps no lock for"
    );

    // The pinned SDK has only Vulkan, so relabel this context, restoring it before the free.
    let raw = device.data.cast::<ffi::AVHWDeviceContext>();
    // SAFETY: `device` keeps the context alive, and nothing else reads it meanwhile.
    unsafe { (*raw).type_ = ffi::AV_HWDEVICE_TYPE_CUDA };
    let refused = VulkanQueueLock::new(device.clone(), 0);
    // SAFETY: as above.
    unsafe { (*raw).type_ = ffi::AV_HWDEVICE_TYPE_VULKAN };
    assert!(
        refused.is_err(),
        "a CUDA context's private data is not the shim's"
    );
}

/// The lock is recursive and excludes other threads until dropped.
#[test]
fn a_queue_lock_guard_holds_other_threads_off_until_it_drops() {
    let lock = Arc::new(VulkanQueueLock::new(shim_device(1, None), 0).expect("a queue lock"));
    let outer = lock.lock();
    let inner = lock.lock();
    let (waiting, entered) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let waiter = std::thread::spawn({
        let lock = Arc::clone(&lock);
        let (waiting, entered) = (Arc::clone(&waiting), Arc::clone(&entered));
        move || {
            waiting.store(true, Ordering::Release);
            let _guard = lock.lock();
            entered.store(true, Ordering::Release);
        }
    });
    let started = std::time::Instant::now();
    while !waiting.load(Ordering::Acquire) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the waiter never started"
        );
        std::thread::yield_now();
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(!entered.load(Ordering::Acquire), "held twice");
    drop(inner);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!entered.load(Ordering::Acquire), "still held once");
    drop(outer);
    waiter
        .join()
        .expect("the waiter takes the lock once it is free");
    assert!(entered.load(Ordering::Acquire));
}

/// Guards of the frame or queue mutex are not `Send` (each line is ambiguous, so fails to
/// compile, if its type is `Send`).
#[test]
fn what_holds_a_shim_mutex_stays_on_its_thread() {
    trait AmbiguousIfSend<A> {
        fn some_item() {}
    }
    impl<T: ?Sized> AmbiguousIfSend<()> for T {}
    impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}
    let _ = <VulkanEncodeFrameAccess<'static> as AmbiguousIfSend<_>>::some_item;
    let _ = <VulkanQueueGuard<'static> as AmbiguousIfSend<_>>::some_item;
    let _ = <VulkanFrameAccessGuard<'static> as AmbiguousIfSend<_>>::some_item;
}
