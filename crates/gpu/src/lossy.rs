//! Vulkan test devices that answer as the driver of a lost device does, on request.
//!
//! Only the function table `wgpu` uses is replaced, so the GPU, other devices of the process and
//! native code sharing the device keep working.

use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use ash::vk;
use wgpu_hal::Adapter as _;

use crate::{GpuContext, OpenedDevice};

const NEVER: u64 = u64::MAX;

struct Driver {
    submit: vk::PFN_vkQueueSubmit,
    queue_idle: vk::PFN_vkQueueWaitIdle,
    wait_fences: vk::PFN_vkWaitForFences,
    fence_status: vk::PFN_vkGetFenceStatus,
    get_queue: vk::PFN_vkGetDeviceQueue,
    wait_semaphores: vk::PFN_vkWaitSemaphores,
    semaphore_value: vk::PFN_vkGetSemaphoreCounterValue,
}

struct LossState {
    driver: Driver,
    submissions: AtomicU64,
    lost_from: AtomicU64,
    refusal: AtomicI32,
}

impl LossState {
    fn lost(&self) -> bool {
        self.submissions.load(Ordering::Acquire) >= self.lost_from.load(Ordering::Acquire)
    }

    fn answer(&self, call: impl FnOnce(&Driver) -> vk::Result) -> vk::Result {
        if self.lost() {
            return vk::Result::ERROR_DEVICE_LOST;
        }
        let result = call(&self.driver);
        if self.lost() {
            return vk::Result::ERROR_DEVICE_LOST;
        }
        result
    }
}

type States<K> = LazyLock<Mutex<HashMap<K, Arc<LossState>>>>;

static DEVICES: States<vk::Device> = LazyLock::new(Mutex::default);
static QUEUES: States<vk::Queue> = LazyLock::new(Mutex::default);

fn state_of<K: Eq + std::hash::Hash>(states: &States<K>, handle: &K) -> Option<Arc<LossState>> {
    states
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(handle)
        .cloned()
}

unsafe extern "system" fn queue_submit(
    queue: vk::Queue,
    count: u32,
    submits: *const vk::SubmitInfo<'_>,
    fence: vk::Fence,
) -> vk::Result {
    let Some(state) = state_of(&QUEUES, &queue) else {
        return vk::Result::ERROR_UNKNOWN;
    };
    let refusal = vk::Result::from_raw(state.refusal.swap(0, Ordering::AcqRel));
    if refusal != vk::Result::SUCCESS {
        return refusal;
    }
    if state.lost() {
        return vk::Result::ERROR_DEVICE_LOST;
    }
    // SAFETY: the caller's arguments go to the driver function of the same device unchanged.
    let result = unsafe { (state.driver.submit)(queue, count, submits, fence) };
    if result == vk::Result::SUCCESS {
        state.submissions.fetch_add(1, Ordering::AcqRel);
    }
    result
}

unsafe extern "system" fn queue_wait_idle(queue: vk::Queue) -> vk::Result {
    let Some(state) = state_of(&QUEUES, &queue) else {
        return vk::Result::ERROR_UNKNOWN;
    };
    // SAFETY: the caller's arguments go to the driver function of the same device unchanged.
    let result = unsafe { (state.driver.queue_idle)(queue) };
    state.answer(|_| result)
}

unsafe extern "system" fn wait_for_fences(
    device: vk::Device,
    count: u32,
    fences: *const vk::Fence,
    all: vk::Bool32,
    timeout: u64,
) -> vk::Result {
    let Some(state) = state_of(&DEVICES, &device) else {
        return vk::Result::ERROR_UNKNOWN;
    };
    // SAFETY: the caller's arguments go to the driver function of the same device unchanged.
    state.answer(|driver| unsafe { (driver.wait_fences)(device, count, fences, all, timeout) })
}

unsafe extern "system" fn get_fence_status(device: vk::Device, fence: vk::Fence) -> vk::Result {
    let Some(state) = state_of(&DEVICES, &device) else {
        return vk::Result::ERROR_UNKNOWN;
    };
    // SAFETY: the caller's arguments go to the driver function of the same device unchanged.
    state.answer(|driver| unsafe { (driver.fence_status)(device, fence) })
}

unsafe extern "system" fn wait_semaphores(
    device: vk::Device,
    info: *const vk::SemaphoreWaitInfo<'_>,
    timeout: u64,
) -> vk::Result {
    let Some(state) = state_of(&DEVICES, &device) else {
        return vk::Result::ERROR_UNKNOWN;
    };
    // SAFETY: the caller's arguments go to the driver function of the same device unchanged.
    state.answer(|driver| unsafe { (driver.wait_semaphores)(device, info, timeout) })
}

unsafe extern "system" fn get_semaphore_counter_value(
    device: vk::Device,
    semaphore: vk::Semaphore,
    value: *mut u64,
) -> vk::Result {
    let Some(state) = state_of(&DEVICES, &device) else {
        return vk::Result::ERROR_UNKNOWN;
    };
    // SAFETY: the caller's arguments go to the driver function of the same device unchanged.
    state.answer(|driver| unsafe { (driver.semaphore_value)(device, semaphore, value) })
}

unsafe extern "system" fn get_device_queue(
    device: vk::Device,
    family: u32,
    index: u32,
    queue: *mut vk::Queue,
) {
    let Some(state) = state_of(&DEVICES, &device) else {
        return;
    };
    // SAFETY: the caller's arguments go unchanged to the device's own driver, which writes `queue`.
    let handle = unsafe {
        (state.driver.get_queue)(device, family, index, queue);
        *queue
    };
    QUEUES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(handle, state);
}

/// Decides when the device it came with is lost.
#[derive(Clone)]
pub struct LossSwitch(Arc<LossState>);

impl std::fmt::Debug for LossSwitch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LossSwitch")
            .field("lost", &self.0.lost())
            .finish_non_exhaustive()
    }
}

impl LossSwitch {
    /// Loses the device now.
    pub fn lose_now(&self) {
        self.0.lost_from.store(0, Ordering::Release);
    }

    /// Loses the device once its queue has taken `count` more submissions.
    pub fn lose_after_submissions(&self, count: u64) {
        self.0
            .lost_from
            .store(self.submissions().saturating_add(count), Ordering::Release);
    }

    /// Answers the next submission with `status`, a `VkResult`, without making it.
    pub fn refuse_next_submission(&self, status: i32) {
        self.0.refusal.store(status, Ordering::Release);
    }

    /// Submissions the driver has taken from `wgpu`.
    #[must_use]
    pub fn submissions(&self) -> u64 {
        self.0.submissions.load(Ordering::Acquire)
    }
}

/// `open` with a function table whose device the returned switch loses, on the same `VkDevice`.
///
/// # Errors
/// The error of wgpu-hal adopting the device a second time.
///
/// # Safety
/// `open` must come from `adapter` with these features and limits, and use queue 0 of family 0.
pub unsafe fn make_lossy(
    adapter: &wgpu_hal::vulkan::Adapter,
    open: wgpu_hal::OpenDevice<wgpu_hal::api::Vulkan>,
    features: wgpu::Features,
    limits: &wgpu::Limits,
) -> Result<(wgpu_hal::OpenDevice<wgpu_hal::api::Vulkan>, LossSwitch), wgpu_hal::DeviceError> {
    let real = open.device.raw_device();
    let (core, promoted) = (real.fp_v1_0(), real.fp_v1_2());
    let handle = real.handle();
    let state = Arc::new(LossState {
        driver: Driver {
            submit: core.queue_submit,
            queue_idle: core.queue_wait_idle,
            wait_fences: core.wait_for_fences,
            fence_status: core.get_fence_status,
            get_queue: core.get_device_queue,
            wait_semaphores: promoted.wait_semaphores,
            semaphore_value: promoted.get_semaphore_counter_value,
        },
        submissions: AtomicU64::new(0),
        lost_from: AtomicU64::new(NEVER),
        refusal: AtomicI32::new(0),
    });
    DEVICES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(handle, Arc::clone(&state));
    let instance = adapter.shared_instance().raw_instance();
    let load = |name: &CStr| -> *const c_void {
        match name.to_bytes() {
            b"vkQueueSubmit" => queue_submit as *const c_void,
            b"vkQueueWaitIdle" => queue_wait_idle as *const c_void,
            b"vkWaitForFences" => wait_for_fences as *const c_void,
            b"vkGetFenceStatus" => get_fence_status as *const c_void,
            b"vkGetDeviceQueue" => get_device_queue as *const c_void,
            b"vkWaitSemaphores" => wait_semaphores as *const c_void,
            b"vkGetSemaphoreCounterValue" => get_semaphore_counter_value as *const c_void,
            // SAFETY: `handle` is a live device of `instance`, and `name` is a C string.
            _ => unsafe { instance.get_device_proc_addr(handle, name.as_ptr()) }
                .map_or(std::ptr::null(), |function| function as *const c_void),
        }
    };
    // SAFETY: every replacement has the signature of the function it is loaded for.
    let table = unsafe { ash::Device::load_with(load, handle) };
    let extensions = open.device.enabled_device_extensions().to_vec();
    // SAFETY: `adapter` opened the device with these arguments, and the callback keeps its owner.
    let lossy = unsafe {
        adapter.device_from_raw(
            table,
            Some(Box::new(move || drop(open))),
            &extensions,
            features,
            limits,
            &wgpu::MemoryHints::default(),
            0,
            0,
        )
    }?;
    Ok((lossy, LossSwitch(state)))
}

/// Opens the device `descriptor` asks for on `adapter` and the switch that loses it. `None` when
/// `adapter` is not a Vulkan 1.2 adapter that opens one.
#[must_use]
pub fn open_lossy(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Option<(OpenedDevice, LossSwitch)> {
    let (features, limits) = (descriptor.required_features, &descriptor.required_limits);
    let (open, switch) = {
        // SAFETY: the guard is only read, and dropped before the adapter is used again.
        let hal = unsafe { adapter.as_hal::<wgpu_hal::api::Vulkan>() }?;
        let version = hal.physical_device_capabilities().properties().api_version;
        if version < vk::API_VERSION_1_2 {
            return None;
        }
        // SAFETY: `features` and `limits` are what this adapter offers.
        let open = unsafe { hal.open(features, limits, &descriptor.memory_hints) }.ok()?;
        // SAFETY: `open` came from `hal` with these features and limits, on wgpu-hal's own queue.
        unsafe { make_lossy(&hal, open, features, limits) }.ok()?
    };
    // SAFETY: `open` was made from this adapter with exactly the descriptor's features.
    let (device, queue) = unsafe { adapter.create_device_from_hal(open, descriptor) }.ok()?;
    let opened = OpenedDevice {
        device,
        queue,
        queue_lock: None,
    };
    Some((opened, switch))
}

/// [`open_lossy`] with the standard features.
#[must_use]
pub fn lossy_vulkan(adapter: wgpu::Adapter) -> Option<(GpuContext, LossSwitch)> {
    let _turn = crate::serialize_acquisition();
    let descriptor = crate::context::device_descriptor(&adapter, wgpu::Features::empty());
    let (opened, switch) = open_lossy(&adapter, &descriptor)?;
    let context = GpuContext::from_parts(adapter, opened.device, opened.queue);
    Some((context, switch))
}

#[cfg(test)]
mod tests {
    use alpha2_test_support::{Capability, available};

    use super::{LossSwitch, lossy_vulkan, open_lossy};
    use crate::{GpuContext, GpuPollError, ProductRequest};

    fn devices() -> Option<((GpuContext, LossSwitch), GpuContext)> {
        let adapters = pollster::block_on(GpuContext::adapters_by_preference_on(
            wgpu::Backends::VULKAN,
        ));
        let opened = adapters.into_iter().find_map(|(_, adapter)| {
            let lossy = lossy_vulkan(adapter.clone())?;
            let healthy = pollster::block_on(GpuContext::open_adapter(adapter)).ok()?;
            Some((lossy, healthy))
        });
        available!(Capability::Vulkan, opened.ok_or("no Vulkan 1.2 device"))
    }

    fn submit(gpu: &GpuContext) {
        let encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        gpu.submit([encoder.finish()]);
    }

    fn wait(gpu: &GpuContext) -> std::thread::Result<Result<wgpu::PollStatus, wgpu::PollError>> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[expect(clippy::disallowed_methods, reason = "its panic is what the test pins")]
            gpu.device().poll(wgpu::PollType::wait_indefinitely())
        }))
    }

    #[test]
    fn a_lost_test_device_fails_and_another_device_works() {
        let _turn = crate::serialize_acquisition();
        let Some(((gpu, switch), healthy)) = devices() else {
            return;
        };
        submit(&gpu);
        assert!(matches!(wait(&gpu), Ok(Ok(_))), "nothing is lost yet");
        assert_eq!(switch.submissions(), 1);
        switch.lose_now();
        submit(&gpu);
        assert!(wait(&gpu).is_err(), "wgpu panics on a lost device");
        assert_eq!(switch.submissions(), 1);
        submit(&healthy);
        assert!(matches!(wait(&healthy), Ok(Ok(_))), "another device works");
    }

    #[test]
    fn a_poll_of_a_lost_device_is_an_error_and_not_a_panic() {
        let _turn = crate::serialize_acquisition();
        let Some(((gpu, switch), healthy)) = devices() else {
            return;
        };
        submit(&gpu);
        let poll = wgpu::PollType::wait_indefinitely;
        assert!(gpu.poll(poll()).is_ok());
        assert!(!gpu.is_lost());
        assert_eq!(gpu.loss_flag().lost_at(), None);
        let started = web_time::Instant::now();
        switch.lose_now();
        for _ in 0..3 {
            assert_eq!(gpu.poll(poll()), Err(GpuPollError::DeviceLost));
            assert_eq!(
                gpu.poll(wgpu::PollType::Poll),
                Err(GpuPollError::DeviceLost)
            );
        }
        assert!(gpu.is_lost() && gpu.loss_flag().is_lost());
        let lost_at = gpu.loss_flag().lost_at();
        assert!(lost_at.is_some_and(|at| at >= started));
        submit(&gpu);
        assert_eq!(gpu.poll(poll()), Err(GpuPollError::DeviceLost));
        assert_eq!(gpu.loss_flag().lost_at(), lost_at);
        submit(&healthy);
        assert!(healthy.poll(poll()).is_ok());
        assert!(!healthy.is_lost());
    }

    #[test]
    fn a_test_device_is_lost_after_the_submissions_asked_for() {
        let _turn = crate::serialize_acquisition();
        let Some(((gpu, switch), _healthy)) = devices() else {
            return;
        };
        switch.lose_after_submissions(2);
        submit(&gpu);
        assert!(matches!(wait(&gpu), Ok(Ok(_))), "one submission is left");
        submit(&gpu);
        assert!(wait(&gpu).is_err(), "the second one loses the device");
        assert_eq!(switch.submissions(), 2);
    }

    #[test]
    fn a_refused_submission_never_reaches_the_driver() {
        let _turn = crate::serialize_acquisition();
        let Some(((gpu, switch), _healthy)) = devices() else {
            return;
        };
        switch.refuse_next_submission(ash::vk::Result::ERROR_OUT_OF_DEVICE_MEMORY.as_raw());
        gpu.set_diagnostic_handler(|_| ());
        submit(&gpu);
        assert_eq!(switch.submissions(), 0);
    }
    #[test]
    fn a_requested_context_is_on_the_device_its_opener_made() {
        let _turn = crate::serialize_acquisition();
        let mut asked = 0;
        let opened = pollster::block_on(GpuContext::request_product_opened(
            &ProductRequest::default(),
            |adapter, descriptor| {
                asked += 1;
                open_lossy(adapter, descriptor).ok_or("no Vulkan 1.2 device")
            },
        ))
        .expect("a GPU device");
        let Some(switch) = available!(
            Capability::Vulkan,
            opened.accepted.ok_or(opened.refusals.to_string())
        ) else {
            return;
        };
        assert_eq!((asked, opened.refusals.0.len()), (1, 0));
        submit(&opened.context);
        assert_eq!(switch.submissions(), 1);
        assert_eq!(
            opened.context.device().features(),
            pollster::block_on(GpuContext::open_adapter(opened.context.adapter().clone()))
                .expect("the plain device")
                .device()
                .features()
        );
    }
}
