use std::sync::Arc;
use std::time::Duration;

use web_time::Instant;

use crate::diagnostic::DiagnosticHook;
use crate::{
    Capabilities, CapabilityTier, GpuDiagnostic, GpuDiagnosticHandler, GpuError, GpuPollError,
    IntermediateFormat, LossFlag, PluginGpuInfo,
};

/// A GPU device and queue owned by one render host.
///
/// Clones are cheap and share the same device and diagnostic handler
/// ([`GpuContext::set_diagnostic_handler`]).
///
/// # The queue (`wgpu` interop)
///
/// Every `wgpu` call that can reach the native queue is a method here and takes the shared-queue
/// lock when there is one: `submit`, [`Self::on_submitted_work_done`] and `map_async` (both may
/// flush pending writes), and `present`. Dropping the last clone also drops the queue under the
/// lock, because `wgpu` waits for the native queue to idle there. `queue` hands out the handle
/// for everything else, and each crate's clippy configuration forbids queue-reaching calls on it.
#[derive(Clone, Debug)]
pub struct GpuContext {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: Arc<LockedQueue>,
    // Shared so clones (one per readback) copy no strings.
    capabilities: Arc<Capabilities>,
    diagnostics: Arc<DiagnosticHook>,
    rate: Arc<crate::rate::GpuRate>,
}

/// The queue and its shared lock.
#[derive(Debug)]
struct LockedQueue {
    // Declared before `lock` so it drops while `Drop` holds the lock.
    queue: wgpu::Queue,
    lock: QueueLockSlot,
}

/// The shared-queue lock, released on drop if [`LockedQueue`]'s `Drop` took it.
#[derive(Debug)]
struct QueueLockSlot {
    lock: Option<Arc<dyn ExternalQueueLock>>,
    held: bool,
}

impl LockedQueue {
    // On wasm32 the handles are not Send or Sync, so this Arc acts as an Rc; one type keeps every
    // target the same.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn shared(queue: wgpu::Queue, lock: Option<Arc<dyn ExternalQueueLock>>) -> Arc<Self> {
        Arc::new(Self {
            queue,
            lock: QueueLockSlot { lock, held: false },
        })
    }

    /// Runs `call` holding the shared-queue lock, when there is one.
    fn locked<T>(&self, call: impl FnOnce(&wgpu::Queue) -> T) -> T {
        let guard = self.lock.lock.as_ref().map(|lock| {
            lock.lock();
            QueueGuard(lock.as_ref())
        });
        let result = call(&self.queue);
        drop(guard);
        result
    }
}

impl Drop for LockedQueue {
    fn drop(&mut self) {
        // Dropping the last handle waits for the native queue to idle, a queue access that needs
        // the lock.
        if let Some(lock) = &self.lock.lock {
            lock.lock();
            self.lock.held = true;
        }
    }
}

impl Drop for QueueLockSlot {
    fn drop(&mut self) {
        if self.held
            && let Some(lock) = &self.lock
        {
            lock.unlock();
        }
    }
}

/// Serializes queue access with another API that shares the same queue.
///
/// A native decoder sharing the renderer's queue must take the same lock. [`GpuContext`] takes
/// it around every call that can reach the native queue. Implementations must be re-entrant,
/// because a queue-completion callback may submit while the lock is held.
pub trait ExternalQueueLock: std::fmt::Debug + Send + Sync + 'static {
    /// Acquires exclusive access to the shared queue.
    fn lock(&self);
    /// Releases access taken by [`ExternalQueueLock::lock`].
    fn unlock(&self);
}

/// Where one [`GpuContext::submit_timed`] call spent its time.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct SubmitTimings {
    /// Blocked acquiring the queue lock shared with another API.
    pub queue_lock_wait: Duration,
    /// Inside `wgpu`'s own submission, with the lock already held.
    pub queue_submit: Duration,
}

/// What [`GpuContext::submit_last`] made.
#[derive(Debug)]
#[non_exhaustive]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct Submitted {
    /// The submission's index.
    pub index: wgpu::SubmissionIndex,
    /// Whether the driver took it. Always `true` in a browser, which does not say.
    pub accepted: bool,
    /// Where the call spent its time, zero unless asked for.
    pub timings: SubmitTimings,
}

/// A device made outside [`wgpu::Adapter::request_device`], as [`GpuContext`] adopts it.
#[derive(Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct OpenedDevice {
    /// The logical device.
    pub device: wgpu::Device,
    /// Its queue.
    pub queue: wgpu::Queue,
    /// The lock of a queue shared with another API
    /// ([`GpuContext::from_parts_with_queue_lock`]).
    pub queue_lock: Option<Arc<dyn ExternalQueueLock>>,
}

struct QueueGuard<'a>(&'a dyn ExternalQueueLock);

impl Drop for QueueGuard<'_> {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

impl GpuContext {
    /// Adopts an already-created adapter, device, and queue.
    ///
    /// Used by native interop backends that create one device for both wgpu and a platform
    /// decoder.
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn from_parts(adapter: wgpu::Adapter, device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self::from_parts_with_queue_lock(adapter, device, queue, None)
    }

    /// Adopts existing handles whose queue is shared with another API.
    ///
    /// Every call that can reach the native queue takes `queue_lock` first; see [`GpuContext`].
    /// Such a context has no surface, since presenting would bypass the lock.
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn from_parts_with_queue_lock(
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        queue_lock: Option<Arc<dyn ExternalQueueLock>>,
    ) -> Self {
        let capabilities = Arc::new(Capabilities::from_device(&adapter, &device));
        #[cfg(feature = "validation-log")]
        crate::validation_log::watch_device(&device, &capabilities.summary());
        let diagnostics = Arc::new(DiagnosticHook::new());
        install_device_callbacks(&device, &diagnostics);
        Self {
            adapter,
            device,
            queue: LockedQueue::shared(queue, queue_lock),
            capabilities,
            diagnostics,
            rate: Arc::default(),
        }
    }

    /// The logical device.
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub const fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// The queue, for calls that never reach the native queue (writes, timestamp periods,
    /// backend interop). Submit, present, wait and map through this context instead.
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue.queue
    }

    /// Calls `callback` once submitted work completes, holding the shared-queue lock.
    ///
    /// `wgpu` flushes pending writes here, which is a native submission.
    pub fn on_submitted_work_done(&self, callback: impl FnOnce() + Send + 'static) {
        #[expect(clippy::disallowed_methods, reason = "this is the locked wrapper")]
        self.queue
            .locked(|queue| queue.on_submitted_work_done(callback));
    }

    /// Maps `slice` for `mode`, holding the shared-queue lock, since `wgpu` may first submit
    /// pending writes.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn map_async(
        &self,
        slice: &wgpu::BufferSlice<'_>,
        mode: wgpu::MapMode,
        callback: impl FnOnce(Result<(), wgpu::BufferAsyncError>) + wgpu::WasmNotSend + 'static,
    ) {
        #[expect(clippy::disallowed_methods, reason = "this is the locked wrapper")]
        self.queue.locked(|_| slice.map_async(mode, callback));
    }

    /// Polls the device, or waits as `poll` asks, and runs the callbacks of finished work.
    ///
    /// `wgpu` panics when the driver reports a lost device in its poll, so every poll goes through
    /// here.
    ///
    /// # Errors
    /// [`GpuPollError::DeviceLost`] once the device is lost; callbacks that have not run by then may
    /// run only when the last [`GpuContext`] drops.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn poll(&self, poll: wgpu::PollType) -> Result<wgpu::PollStatus, GpuPollError> {
        if self.is_lost() {
            return Err(GpuPollError::DeviceLost);
        }
        let polled = self.poll_device(poll);
        if self.is_lost() {
            return Err(GpuPollError::DeviceLost);
        }
        match polled {
            Ok(Ok(status)) => Ok(status),
            Ok(Err(wgpu::PollError::Timeout)) => Err(GpuPollError::Timeout),
            Ok(Err(wgpu::PollError::WrongSubmissionIndex(..))) => {
                Err(GpuPollError::SubmissionMismatch)
            }
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    fn poll_device(
        &self,
        poll: wgpu::PollType,
    ) -> std::thread::Result<Result<wgpu::PollStatus, wgpu::PollError>> {
        #[expect(clippy::disallowed_methods, reason = "this is the guarded wrapper")]
        let call = || self.device.poll(poll);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(call))
    }

    /// Whether the device is lost and runs no more work. Always `false` in a browser, where the
    /// page watches the device.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.diagnostics.loss_flag().is_lost()
    }

    /// [`Self::is_lost`] for callbacks the device owns, which must not hold the context.
    #[must_use]
    pub fn loss_flag(&self) -> LossFlag {
        self.diagnostics.loss_flag().clone()
    }

    /// Presents `texture`, holding the shared-queue lock when one is set.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn present(&self, texture: wgpu::SurfaceTexture) {
        #[expect(clippy::disallowed_methods, reason = "this is the locked wrapper")]
        self.queue.locked(|queue| queue.present(texture));
    }

    /// Submits command buffers, holding the shared-queue lock. Never submit through the queue
    /// directly.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn submit<I>(&self, command_buffers: I) -> wgpu::SubmissionIndex
    where
        I: IntoIterator<Item = wgpu::CommandBuffer>,
    {
        self.submit_measured(command_buffers, false, || (), None::<fn()>)
            .index
    }

    /// Submits command buffers and reports where the call spent its time.
    ///
    /// Lock wait reflects a native decoder using the queue; submit time is `wgpu`'s own
    /// validation cost. Plain [`GpuContext::submit`] reads no clock.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn submit_timed<I>(&self, command_buffers: I) -> (wgpu::SubmissionIndex, SubmitTimings)
    where
        I: IntoIterator<Item = wgpu::CommandBuffer>,
    {
        let submitted = self.submit_measured(command_buffers, true, || (), None::<fn()>);
        (submitted.index, submitted.timings)
    }

    /// Submits command buffers that carry native work of another API.
    ///
    /// `stage` puts that work on the native queue, and `refused` takes it back when the driver did
    /// not take the submission. Both run in the submission's own hold of the queue lock, so no
    /// other submission carries the work.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn submit_last<I>(
        &self,
        command_buffers: I,
        measure: bool,
        stage: impl FnOnce(),
        refused: impl FnOnce(),
    ) -> Submitted
    where
        I: IntoIterator<Item = wgpu::CommandBuffer>,
    {
        self.submit_measured(command_buffers, measure, stage, Some(refused))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn took(&self, index: &wgpu::SubmissionIndex) -> bool {
        let looked = self.poll_device(wgpu::PollType::Wait {
            submission_index: Some(index.clone()),
            timeout: Some(Duration::ZERO),
        });
        match looked {
            Ok(Err(wgpu::PollError::WrongSubmissionIndex(..))) => false,
            Ok(_) => true,
            Err(_) if self.is_lost() => true,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[cfg(target_arch = "wasm32")]
    #[expect(clippy::unused_self, reason = "the native twin asks the device")]
    const fn took(&self, _index: &wgpu::SubmissionIndex) -> bool {
        true
    }

    fn submit_measured<I>(
        &self,
        command_buffers: I,
        measure: bool,
        stage: impl FnOnce(),
        refused: Option<impl FnOnce()>,
    ) -> Submitted
    where
        I: IntoIterator<Item = wgpu::CommandBuffer>,
    {
        let mut timings = SubmitTimings::default();
        let started = measure.then(Instant::now);
        let (index, accepted) = self.queue.locked(|queue| {
            let acquired = started.map(|started| {
                let now = Instant::now();
                timings.queue_lock_wait = now.duration_since(started);
                now
            });
            stage();
            #[expect(clippy::disallowed_methods, reason = "this is the locked wrapper")]
            let index = queue.submit(command_buffers);
            if let Some(acquired) = acquired {
                timings.queue_submit = acquired.elapsed();
            }
            let accepted = refused.is_none_or(|refused| {
                let took = self.took(&index);
                if !took {
                    refused();
                }
                took
            });
            (index, accepted)
        });
        Submitted {
            index,
            accepted,
            timings,
        }
    }

    /// Requests a surface-independent device.
    ///
    /// # Errors
    /// Returns [`GpuError`] when adapter or device acquisition fails.
    pub async fn request() -> Result<Self, GpuError> {
        let _turn = crate::serialize_acquisition();
        let instance = crate::new_instance(wgpu::Backends::all());
        Self::request_compatible(&instance, None).await
    }

    /// Requests the product device with the default request ([`Self::request_product_with`]).
    ///
    /// # Errors
    /// Returns [`GpuError`] when no adapter opens a device.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn request_product() -> Result<Self, GpuError> {
        Self::request_product_with(&ProductRequest::default()).await
    }

    /// Requests the product device on [`product_backends`]: the adapter the request's policy
    /// (else `ALPHA2_GPU_ADAPTER`) pins, else the first in high-performance order that opens a
    /// device.
    ///
    /// A DX12 group that lists no adapter is a failed instance, since WARP is always listed.
    /// GL adapters older than GL 4.3 or GLES 3.1 are refused. `WGPU_POWER_PREF` is ignored.
    ///
    /// # Errors
    /// Returns [`GpuError`] for an unmatched pin, a failed DX12 instance, no hardware adapter
    /// under [`SoftwareAdapters::Refuse`], or the first device error.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn request_product_with(request: &ProductRequest) -> Result<Self, GpuError> {
        Self::request_product_opened(request, refuse_every_adapter)
            .await
            .map(|opened| opened.context)
    }

    /// [`Self::request_product_with`], asking `open` for each adapter's device first.
    ///
    /// `open` makes the device of the adapter from the descriptor a plain request would use, with
    /// what a platform import needs besides. An adapter it refuses opens as in a plain request;
    /// the result then has no `accepted` value and holds the reason in `refusals`.
    ///
    /// # Errors
    /// As [`Self::request_product_with`].
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub async fn request_product_opened<T, E>(
        request: &ProductRequest,
        mut open: impl FnMut(
            &wgpu::Adapter,
            &wgpu::DeviceDescriptor<'_>,
        ) -> Result<(OpenedDevice, T), E>,
    ) -> Result<AcceptedDevice<T, E>, GpuError> {
        let _turn = crate::serialize_acquisition();
        let (candidates, seen) = product_candidates(request).await?;
        let mut tried = ProductAttempt::seeing(seen);
        let mut refusals = AdapterRefusals(Vec::new());
        for candidate in candidates {
            match Self::open_device_by(
                candidate.adapter,
                request.withheld,
                &mut refusals,
                &mut open,
            )
            .await
            {
                Ok((context, accepted)) => {
                    return Ok(AcceptedDevice {
                        context,
                        accepted,
                        refusals,
                    });
                }
                Err(error) => tried.refused(candidate.record, candidate.name, error),
            }
        }
        Err(tried.into_error(request))
    }

    /// Requests the product device that `accept` takes, in [`Self::request_product_with`] order.
    ///
    /// A shared-device hardware decoder may open on only some adapters (D3D12VA needs a D3D12
    /// video device). Each hardware adapter is tried until `accept` takes one; a CPU adapter
    /// only when pinned. If none is taken, the result holds the first device.
    ///
    /// # Errors
    /// Returns [`GpuError`] when no adapter opens a device.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub async fn request_product_accepted<T, E>(
        mut accept: impl FnMut(&Self) -> Result<T, E>,
    ) -> Result<AcceptedDevice<T, E>, GpuError> {
        let _turn = crate::serialize_acquisition();
        let request = ProductRequest::default();
        let (candidates, seen) = product_candidates(&request).await?;
        let mut tried = ProductAttempt::seeing(seen);
        let mut refusals = AdapterRefusals(Vec::new());
        let mut first: Option<Self> = None;
        for candidate in candidates {
            if first.is_some() && candidate.cpu && !candidate.pinned {
                continue;
            }
            let context = match Self::open_device(candidate.adapter, request.withheld).await {
                Ok(context) => context,
                Err(error) => {
                    tried.refused(candidate.record, candidate.name, error);
                    continue;
                }
            };
            match accept(&context) {
                Ok(value) => {
                    return Ok(AcceptedDevice {
                        context,
                        accepted: Some(value),
                        refusals,
                    });
                }
                Err(error) => {
                    refusals.0.push((candidate.name, error));
                    first.get_or_insert(context);
                }
            }
        }
        match first {
            Some(context) => Ok(AcceptedDevice {
                context,
                accepted: None,
                refusals,
            }),
            None => Err(tried.into_error(&request)),
        }
    }

    /// Every adapter on `backends` in product-request order, each with its enumeration index.
    /// Open them with [`Self::open_adapter`].
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub async fn adapters_by_preference_on(
        backends: wgpu::Backends,
    ) -> Vec<(usize, wgpu::Adapter)> {
        let _turn = crate::serialize_acquisition();
        let instance = crate::new_instance(backends);
        let mut adapters: Vec<Option<wgpu::Adapter>> = instance
            .enumerate_adapters(wgpu::Backends::all())
            .await
            .into_iter()
            .map(Some)
            .collect();
        let kinds: Vec<(usize, wgpu::DeviceType)> = adapters
            .iter()
            .enumerate()
            .map(|(index, adapter)| {
                let kind = adapter.as_ref().map_or(wgpu::DeviceType::Other, |adapter| {
                    adapter.get_info().device_type
                });
                (index, kind)
            })
            .collect();
        crate::adapter_pin::product_order(&kinds)
            .into_iter()
            .filter_map(|index| adapters[index].take().map(|adapter| (index, adapter)))
            .collect()
    }

    /// Opens a device on `adapter` with the standard features and limits.
    ///
    /// # Errors
    /// Returns [`GpuError`] when the adapter cannot create a device.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub async fn open_adapter(adapter: wgpu::Adapter) -> Result<Self, GpuError> {
        Self::open_adapter_without(adapter, wgpu::Features::empty()).await
    }

    /// Like [`Self::open_adapter`] but without the optional features in `withheld`, for tests.
    ///
    /// # Errors
    /// Returns [`GpuError`] when the adapter cannot create the device.
    #[cfg(not(target_arch = "wasm32"))]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub async fn open_adapter_without(
        adapter: wgpu::Adapter,
        withheld: wgpu::Features,
    ) -> Result<Self, GpuError> {
        let _turn = crate::serialize_acquisition();
        Self::open_device(adapter, withheld).await
    }

    /// The adapter this device was opened on.
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub const fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    /// Requests a device compatible with an optional presentation surface.
    ///
    /// WebGL2 requires a compatible surface during adapter selection, while
    /// browser WebGPU and native headless callers may pass `None`.
    ///
    /// # Errors
    /// Returns [`GpuError`] when adapter or device acquisition fails.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub async fn request_compatible(
        instance: &wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self, GpuError> {
        Self::request_compatible_opened(instance, compatible_surface, refuse_every_adapter)
            .await
            .map(|opened| opened.context)
    }

    /// [`Self::request_compatible`], asking `open` for each adapter's device first, as
    /// [`Self::request_product_opened`] does.
    ///
    /// # Errors
    /// Returns [`GpuError`] when adapter or device acquisition fails.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub async fn request_compatible_opened<T, E>(
        instance: &wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
        open: impl FnMut(&wgpu::Adapter, &wgpu::DeviceDescriptor<'_>) -> Result<(OpenedDevice, T), E>,
    ) -> Result<AcceptedDevice<T, E>, GpuError> {
        let preference = wgpu::PowerPreference::from_env().unwrap_or_default();
        Self::request_compatible_with_preference(
            instance,
            compatible_surface,
            preference,
            wgpu::Features::empty(),
            open,
        )
        .await
    }

    /// Opens a device on the adapter `wgpu` prefers, falling back to the next adapter that can.
    ///
    /// A listed adapter can still fail every device request (such as a GL driver beside a
    /// lavapipe-only Vulkan loader). On failure of all, the preferred adapter's error is returned.
    async fn request_compatible_with_preference<T, E>(
        instance: &wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
        power_preference: wgpu::PowerPreference,
        withheld: wgpu::Features,
        mut open: impl FnMut(
            &wgpu::Adapter,
            &wgpu::DeviceDescriptor<'_>,
        ) -> Result<(OpenedDevice, T), E>,
    ) -> Result<AcceptedDevice<T, E>, GpuError> {
        let _turn = crate::serialize_acquisition();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface,
                power_preference,
                ..Default::default()
            })
            .await
            .map_err(GpuError::adapter)?;
        #[cfg(not(target_arch = "wasm32"))]
        let preferred = adapter.get_info();
        let mut refusals = AdapterRefusals(Vec::new());
        let error = match Self::open_device_by(adapter, withheld, &mut refusals, &mut open).await {
            Ok((context, accepted)) => {
                return Ok(AcceptedDevice {
                    context,
                    accepted,
                    refusals,
                });
            }
            Err(error) => error,
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut others: Vec<wgpu::Adapter> = instance
                .enumerate_adapters(wgpu::Backends::all())
                .await
                .into_iter()
                .filter(|other| other.get_info() != preferred)
                .filter(|other| {
                    compatible_surface.is_none_or(|surface| other.is_surface_supported(surface))
                })
                .collect();
            others
                .sort_by_key(|other| fallback_rank(other.get_info().device_type, power_preference));
            for other in others {
                if let Ok((context, accepted)) =
                    Self::open_device_by(other, withheld, &mut refusals, &mut open).await
                {
                    return Ok(AcceptedDevice {
                        context,
                        accepted,
                        refusals,
                    });
                }
            }
        }
        Err(error)
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn open_device(
        adapter: wgpu::Adapter,
        withheld: wgpu::Features,
    ) -> Result<Self, GpuError> {
        Self::open_described(&device_descriptor(&adapter, withheld), adapter).await
    }

    async fn open_described(
        descriptor: &wgpu::DeviceDescriptor<'_>,
        adapter: wgpu::Adapter,
    ) -> Result<Self, GpuError> {
        let (device, queue) = adapter
            .request_device(descriptor)
            .await
            .map_err(GpuError::device)?;
        Ok(Self::from_parts(adapter, device, queue))
    }

    async fn open_device_by<T, E>(
        adapter: wgpu::Adapter,
        withheld: wgpu::Features,
        refusals: &mut AdapterRefusals<E>,
        mut open: impl FnMut(
            &wgpu::Adapter,
            &wgpu::DeviceDescriptor<'_>,
        ) -> Result<(OpenedDevice, T), E>,
    ) -> Result<(Self, Option<T>), GpuError> {
        let descriptor = device_descriptor(&adapter, withheld);
        match open(&adapter, &descriptor) {
            Ok((opened, value)) => {
                let context = Self::from_parts_with_queue_lock(
                    adapter,
                    opened.device,
                    opened.queue,
                    opened.queue_lock,
                );
                Ok((context, Some(value)))
            }
            Err(refusal) => {
                refusals.0.push((adapter.get_info().name, refusal));
                let context = Self::open_described(&descriptor, adapter).await?;
                Ok((context, None))
            }
        }
    }

    /// Routes uncaptured errors and device-loss notifications to `handler`.
    ///
    /// Without a handler, uncaptured errors are dropped in release and panic in debug or under
    /// `ALPHA2_GPU_STRICT=1`; device loss is dropped. The handler may run on any thread and must
    /// not block. It replaces any previous handler and is never invoked on `wasm32`.
    pub fn set_diagnostic_handler(&self, handler: impl Fn(GpuDiagnostic) + Send + Sync + 'static) {
        let handler: GpuDiagnosticHandler = Arc::new(handler);
        self.diagnostics.set(Some(handler));
    }

    /// Drops the installed diagnostic handler, if any.
    pub fn clear_diagnostic_handler(&self) {
        self.diagnostics.set(None);
    }

    /// Returns immutable capability decisions.
    #[must_use]
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// This device's throughput rate.
    #[must_use]
    pub fn rate(&self) -> &Arc<crate::rate::GpuRate> {
        &self.rate
    }

    /// This device with an `Rgba8Unorm` intermediate format, so the 8-bit fallback can be tested
    /// on any device. Shares the device, queue and handler with `self`.
    #[must_use]
    pub fn with_rgba8_intermediate(&self) -> Self {
        let mut capabilities = Capabilities::clone(&self.capabilities);
        capabilities.intermediate_format = IntermediateFormat::Rgba8Unorm;
        Self {
            capabilities: Arc::new(capabilities),
            ..self.clone()
        }
    }

    /// This device reported as `tier`, so downlevel policy can be tested on any device. Shares
    /// the device, queue and handler with `self`.
    #[must_use]
    pub fn with_tier(&self, tier: CapabilityTier) -> Self {
        let mut capabilities = Capabilities::clone(&self.capabilities);
        capabilities.tier = tier;
        Self {
            capabilities: Arc::new(capabilities),
            ..self.clone()
        }
    }

    /// Chooses a surface configuration with a non-sRGB format where available.
    ///
    /// Presented frames are already sRGB-encoded, so an sRGB format would encode them twice
    /// (wgpu defaults WebGL2 canvases to `Rgba8UnormSrgb`).
    #[must_use]
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub fn surface_config(
        &self,
        surface: &wgpu::Surface<'_>,
        width: u32,
        height: u32,
    ) -> Option<wgpu::SurfaceConfiguration> {
        let mut config = surface.get_default_config(&self.adapter, width, height)?;
        if let Some(format) = surface
            .get_capabilities(&self.adapter)
            .formats
            .into_iter()
            .find(|format| !format.is_srgb())
        {
            config.format = format;
        }
        Some(config)
    }
}

const fn refuse_every_adapter(
    _: &wgpu::Adapter,
    _: &wgpu::DeviceDescriptor<'_>,
) -> Result<(OpenedDevice, std::convert::Infallible), ()> {
    Err(())
}

/// The result of [`GpuContext::request_product_accepted`] or
/// [`GpuContext::request_product_opened`].
#[derive(Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct AcceptedDevice<T, E> {
    /// The device the callback took or made, or the preferred adapter's when there is none.
    pub context: GpuContext,
    /// What the callback returned with `context`; `None` when it took no device.
    pub accepted: Option<T>,
    /// Each adapter the callback refused before, in the order they were tried.
    pub refusals: AdapterRefusals<E>,
}

/// Refused adapters by name with reasons, in the order tried.
#[derive(Debug)]
#[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
pub struct AdapterRefusals<E>(pub Vec<(String, E)>);

impl<E: std::fmt::Display> std::fmt::Display for AdapterRefusals<E> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, (adapter, error)) in self.0.iter().enumerate() {
            if index > 0 {
                formatter.write_str("; ")?;
            }
            write!(formatter, "{adapter}: {error}")?;
        }
        Ok(())
    }
}

impl<E: std::fmt::Display + std::fmt::Debug> std::error::Error for AdapterRefusals<E> {}

/// Whether a product request may open a device on a software adapter
/// (lavapipe, llvmpipe, WARP, `SwiftShader`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SoftwareAdapters {
    /// A software adapter is tried after every hardware one.
    #[default]
    Allow,
    /// Software adapters open only when `ALPHA2_GPU_ADAPTER` pins them.
    Refuse,
}

/// What a product request may open.
#[derive(Clone, Debug, Default)]
pub struct ProductRequest {
    /// Whether software adapters are acceptable.
    pub software: SoftwareAdapters,
    /// How the adapter is chosen; `None` reads `ALPHA2_GPU_ADAPTER`.
    pub adapter: Option<crate::AdapterPolicy>,
    /// Optional features to withhold, for tests.
    #[cfg_attr(not(feature = "wgpu-interop"), doc(hidden))]
    pub withheld: wgpu::Features,
}

/// Product backend groups in order: DX12 on Windows, Metal on macOS, Vulkan then GL elsewhere,
/// any in the browser. `WGPU_BACKEND` replaces them when set.
#[must_use]
pub fn product_backends() -> Vec<wgpu::Backends> {
    if let Some(backends) = wgpu::Backends::from_env() {
        return vec![backends];
    }
    if cfg!(target_arch = "wasm32") {
        vec![wgpu::Backends::all()]
    } else if cfg!(target_os = "windows") {
        vec![wgpu::Backends::DX12]
    } else if cfg!(any(target_os = "macos", target_os = "ios")) {
        vec![wgpu::Backends::METAL]
    } else {
        vec![wgpu::Backends::VULKAN, wgpu::Backends::GL]
    }
}

/// Probes enumerated product adapters without opening a device, honoring `policy` or
/// `ALPHA2_GPU_ADAPTER`.
pub async fn probe_plugin_gpu(policy: Option<&crate::AdapterPolicy>) -> PluginGpuInfo {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = policy;
        PluginGpuInfo::default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        const PLUGIN_BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN
            .union(wgpu::Backends::METAL)
            .union(wgpu::Backends::DX12);
        let _turn = crate::serialize_acquisition();
        let pin = policy
            .cloned()
            .unwrap_or_else(crate::AdapterPolicy::from_env);
        let mut infos = Vec::new();
        for group in product_backends() {
            let group = group & PLUGIN_BACKENDS;
            if group.is_empty() {
                continue;
            }
            let instance = crate::new_instance(group);
            let adapters = instance.enumerate_adapters(group).await;
            for (index, adapter) in adapters.into_iter().enumerate() {
                let info = adapter.get_info();
                if pin.is_pin() && !pin.names(index, &info.name) {
                    continue;
                }
                infos.push(info);
            }
        }
        crate::classify_plugin_gpu_from_adapters(&infos)
    }
}

/// An adapter a product request will try.
#[cfg(not(target_arch = "wasm32"))]
struct Candidate<A = wgpu::Adapter> {
    adapter: A,
    name: String,
    cpu: bool,
    pinned: bool,
    record: usize,
}

/// What a product request tried and why each failed.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct ProductAttempt {
    refusals: Vec<(String, String)>,
    first: Option<GpuError>,
    seen: Vec<crate::AdapterRecord>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ProductAttempt {
    fn seeing(seen: Vec<crate::AdapterRecord>) -> Self {
        Self {
            seen,
            ..Self::default()
        }
    }

    fn refused(&mut self, record: usize, adapter: String, error: GpuError) {
        let reason = error.to_string();
        if let Some(record) = self.seen.get_mut(record) {
            record.renders = Err(reason.clone());
        }
        self.refusals.push((adapter, reason));
        self.first.get_or_insert(error);
    }

    fn into_error(self, request: &ProductRequest) -> GpuError {
        match (request.software, self.first) {
            (SoftwareAdapters::Allow, Some(first)) => first.tried(self.refusals),
            _ => GpuError::no_hardware(Vec::new(), self.refusals, self.seen),
        }
    }
}

/// The adapters a product request tries, in order ([`order_product_candidates`]), and a record of
/// every adapter it listed.
#[cfg(not(target_arch = "wasm32"))]
async fn product_candidates(
    request: &ProductRequest,
) -> Result<(Vec<Candidate>, Vec<crate::AdapterRecord>), GpuError> {
    let mut groups = Vec::new();
    for group in product_backends() {
        let instance = crate::new_instance(group);
        let adapters = instance.enumerate_adapters(group).await;
        if group == wgpu::Backends::DX12 && adapters.is_empty() {
            return Err(GpuError::no_dx12_adapter());
        }
        groups.push(
            adapters
                .into_iter()
                .map(|adapter| {
                    let info = adapter.get_info();
                    (adapter, info)
                })
                .collect(),
        );
    }
    let pin = request
        .adapter
        .clone()
        .unwrap_or_else(crate::AdapterPolicy::from_env);
    order_product_candidates(groups, request, &pin)
}

/// Orders the adapters of each backend group (in group order, each group in enumeration order):
/// the hardware adapters of every group, then the software adapters of every group. The records
/// are of every adapter listed, whether tried or not.
///
/// Under a pin the first group with a pinned adapter is the only one tried, since an index pin
/// names a position in one group's enumeration.
#[cfg(not(target_arch = "wasm32"))]
fn order_product_candidates<A>(
    groups: Vec<Vec<(A, wgpu::AdapterInfo)>>,
    request: &ProductRequest,
    pin: &crate::AdapterPolicy,
) -> Result<(Vec<Candidate<A>>, Vec<crate::AdapterRecord>), GpuError> {
    let mut listed = Vec::new();
    let mut seen = Vec::new();
    let mut software = Vec::new();
    let mut refusals = Vec::new();
    let (mut hardware_candidates, mut software_candidates) = (Vec::new(), Vec::new());
    for group in groups {
        let kinds: Vec<(usize, wgpu::DeviceType)> = group
            .iter()
            .enumerate()
            .map(|(index, (_, info))| (index, info.device_type))
            .collect();
        let mut adapters: Vec<Option<(A, wgpu::AdapterInfo)>> =
            group.into_iter().map(Some).collect();
        let mut candidates = Vec::new();
        for index in crate::adapter_pin::product_order(&kinds) {
            let Some((adapter, info)) = adapters[index].take() else {
                continue;
            };
            listed.push(format!("[{index}] {} ({:?})", info.name, info.backend));
            let pinned = pin.names(index, &info.name);
            if pin.is_pin() && !pinned {
                continue;
            }
            let cpu = crate::software_adapter(&info);
            let mut record =
                crate::AdapterRecord::unasked(index, info.name.clone(), info.backend.to_str(), cpu);
            if cpu && request.software == SoftwareAdapters::Refuse && !pinned {
                record.renders = Err(SOFTWARE_ADAPTER_UNPINNED.to_owned());
                seen.push(record);
                software.push(info.name);
                continue;
            }
            if info.backend == wgpu::Backend::Gl
                && let Err(reason) = crate::adapter_pin::gl_version_supported(&info.driver_info)
            {
                record.renders = Err(reason.clone());
                seen.push(record);
                refusals.push((info.name.clone(), reason));
                continue;
            }
            seen.push(record);
            candidates.push(Candidate {
                adapter,
                name: info.name,
                cpu,
                pinned,
                record: seen.len() - 1,
            });
        }
        if pin.is_pin() && !candidates.is_empty() {
            return Ok((candidates, seen));
        }
        let (cpu, gpu): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|each| each.cpu);
        hardware_candidates.extend(gpu);
        software_candidates.extend(cpu);
    }
    hardware_candidates.extend(software_candidates);
    if !hardware_candidates.is_empty() {
        return Ok((hardware_candidates, seen));
    }
    if pin.is_pin() && !seen.is_empty() {
        return Err(GpuError::pin(format!(
            "{} names {}, which does not render",
            pin.setting(),
            seen.iter()
                .map(crate::AdapterRecord::summary)
                .collect::<Vec<_>>()
                .join("; ")
        )));
    }
    if pin.is_pin() {
        return Err(GpuError::pin(format!(
            "{} names no adapter; the adapters are {}",
            pin.setting(),
            if listed.is_empty() {
                "none".to_owned()
            } else {
                listed.join(", ")
            }
        )));
    }
    Err(GpuError::no_hardware(software, refusals, seen))
}

#[cfg(not(target_arch = "wasm32"))]
const SOFTWARE_ADAPTER_UNPINNED: &str =
    "a software adapter, opened only when ALPHA2_GPU_ADAPTER pins it";

/// Fallback rank for `preference`: requested GPU kinds first, CPU last.
#[cfg(not(target_arch = "wasm32"))]
fn fallback_rank(device_type: wgpu::DeviceType, preference: wgpu::PowerPreference) -> u8 {
    use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other, VirtualGpu};
    let order: &[wgpu::DeviceType] = match preference {
        wgpu::PowerPreference::HighPerformance => {
            &[DiscreteGpu, IntegratedGpu, VirtualGpu, Other, Cpu]
        }
        wgpu::PowerPreference::LowPower => &[IntegratedGpu, DiscreteGpu, VirtualGpu, Other, Cpu],
        wgpu::PowerPreference::None => return 0,
    };
    order
        .iter()
        .position(|kind| *kind == device_type)
        .and_then(|rank| u8::try_from(rank).ok())
        .unwrap_or(u8::MAX)
}

/// The limits a device is opened with on an adapter that offers `adapter`: the browser's least,
/// with the adapter's picture and buffer sizes.
#[must_use]
pub fn required_limits(adapter: wgpu::Limits) -> wgpu::Limits {
    wgpu::Limits {
        max_buffer_size: adapter.max_buffer_size,
        ..wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter)
    }
}

pub(crate) fn device_descriptor(
    adapter: &wgpu::Adapter,
    withheld: wgpu::Features,
) -> wgpu::DeviceDescriptor<'static> {
    // 16-bit norm formats hold CoreVideo's 10-bit planes as R16/RG16 textures; NV12/P010 are
    // only needed for bi-planar decoder resources.
    let optional_features = wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        | if cfg!(target_os = "windows") {
            wgpu::Features::TEXTURE_FORMAT_NV12 | wgpu::Features::TEXTURE_FORMAT_P010
        } else {
            wgpu::Features::empty()
        };
    wgpu::DeviceDescriptor {
        required_features: adapter.features() & optional_features & !withheld,
        required_limits: required_limits(adapter.limits()),
        ..wgpu::DeviceDescriptor::default()
    }
}

// A library must not write to stderr, so device events go through the opt-in hook.
#[cfg(not(target_arch = "wasm32"))]
fn install_device_callbacks(device: &wgpu::Device, diagnostics: &Arc<DiagnosticHook>) {
    let uncaptured = Arc::clone(diagnostics);
    device.on_uncaptured_error(Arc::new(move |error| {
        uncaptured.emit(GpuDiagnostic::uncaptured(&error));
    }));
    let lost = Arc::clone(diagnostics);
    device.set_device_lost_callback(move |reason, message| {
        lost.emit(GpuDiagnostic::DeviceLost {
            reason: format!("{reason:?}"),
            message,
        });
    });
}

#[cfg(target_arch = "wasm32")]
fn install_device_callbacks(_device: &wgpu::Device, _diagnostics: &Arc<DiagnosticHook>) {}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::fallback_rank;
    use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other, VirtualGpu};
    use wgpu::PowerPreference;

    #[test]
    fn fallback_adapters_follow_the_preference_and_a_cpu_comes_last() {
        let ordered = |preference| {
            let mut kinds = vec![Cpu, Other, VirtualGpu, IntegratedGpu, DiscreteGpu];
            kinds.sort_by_key(|kind| fallback_rank(*kind, preference));
            kinds
        };
        assert_eq!(
            ordered(PowerPreference::HighPerformance),
            [DiscreteGpu, IntegratedGpu, VirtualGpu, Other, Cpu]
        );
        assert_eq!(
            ordered(PowerPreference::LowPower),
            [IntegratedGpu, DiscreteGpu, VirtualGpu, Other, Cpu]
        );
        assert_eq!(
            ordered(PowerPreference::None),
            [Cpu, Other, VirtualGpu, IntegratedGpu, DiscreteGpu]
        );
    }

    fn info(
        name: &str,
        device_type: wgpu::DeviceType,
        backend: wgpu::Backend,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.to_owned(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: if backend == wgpu::Backend::Gl {
                "4.6 (Core Profile) Mesa 24.0".to_owned()
            } else {
                String::new()
            },
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    fn order(
        groups: &[&[(&'static str, wgpu::DeviceType)]],
        software: super::SoftwareAdapters,
        pin: &crate::AdapterPolicy,
    ) -> Result<Vec<&'static str>, String> {
        let backends = [wgpu::Backend::Vulkan, wgpu::Backend::Gl];
        let groups = groups
            .iter()
            .zip(backends)
            .map(|(group, backend)| {
                group
                    .iter()
                    .map(|(name, kind)| (*name, info(name, *kind, backend)))
                    .collect()
            })
            .collect();
        let request = super::ProductRequest {
            software,
            ..super::ProductRequest::default()
        };
        super::order_product_candidates(groups, &request, pin)
            .map(|(candidates, _)| candidates.into_iter().map(|each| each.adapter).collect())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn hardware_adapters_of_every_backend_group_come_before_any_software_one() {
        use super::SoftwareAdapters::{Allow, Refuse};
        let auto = crate::AdapterPolicy::Auto;
        let lavapipe = ("llvmpipe (LLVM 15.0.7, 256 bits)", Cpu);
        assert_eq!(
            order(
                &[&[lavapipe], &[("AMD Radeon", IntegratedGpu)]],
                Allow,
                &auto
            ),
            Ok(vec!["AMD Radeon", lavapipe.0])
        );
        assert_eq!(
            order(
                &[&[("GPU", DiscreteGpu)], &[("AMD Radeon", IntegratedGpu)]],
                Allow,
                &auto
            ),
            Ok(vec!["GPU", "AMD Radeon"]),
            "a Vulkan adapter that fails to open is followed by the GL one"
        );
        assert_eq!(
            order(
                &[&[lavapipe], &[("AMD Radeon", IntegratedGpu), lavapipe]],
                Refuse,
                &auto
            ),
            Ok(vec!["AMD Radeon"])
        );
        let refused =
            order(&[&[lavapipe], &[lavapipe]], Refuse, &auto).expect_err("only software adapters");
        assert!(refused.contains("no hardware GPU"), "{refused}");
        assert_eq!(
            order(
                &[&[("GPU", DiscreteGpu)], &[("AMD Radeon", IntegratedGpu)]],
                Allow,
                &crate::AdapterPolicy::Index(0)
            ),
            Ok(vec!["GPU"]),
            "a pin stays in the first group that has the pinned adapter"
        );
    }

    #[test]
    fn a_pinned_gl_adapter_refused_for_its_version_names_the_reason() {
        let request = super::ProductRequest::default();
        let pinned = |driver_info: &str, pin: crate::AdapterPolicy| {
            let mut adapter = info("AMD Radeon", IntegratedGpu, wgpu::Backend::Gl);
            adapter.driver_info = driver_info.to_owned();
            super::order_product_candidates(vec![vec![((), adapter)]], &request, &pin)
                .map(|(candidates, _)| candidates.len())
                .map_err(|error| error.to_string())
        };
        let refused = pinned("3.1 Mesa 24.0", crate::AdapterPolicy::Index(0))
            .expect_err("a GL version below the minimum");
        let reason = crate::adapter_pin::gl_version_supported("3.1 Mesa 24.0")
            .expect_err("below the minimum");
        assert!(
            refused.contains("names [0] AMD Radeon: does not render (")
                && refused.contains(&reason)
                && refused.ends_with(", which does not render"),
            "{refused}"
        );
        assert_eq!(
            pinned(
                "4.6 (Core Profile) Mesa 24.0",
                crate::AdapterPolicy::Index(0)
            ),
            Ok(1)
        );
        let unnamed = pinned("3.1 Mesa 24.0", crate::AdapterPolicy::Index(3))
            .expect_err("a pin that names no adapter");
        assert!(
            unnamed.contains("names no adapter; the adapters are [0] AMD Radeon"),
            "{unnamed}"
        );
    }

    #[test]
    fn refuse_takes_a_software_adapter_only_when_a_pin_names_it() {
        use super::SoftwareAdapters::Refuse;
        let lavapipe = ("llvmpipe (LLVM 15.0.7, 256 bits)", Cpu);
        let warp = ("Microsoft Basic Render Driver", Other);
        let refused = order(
            &[&[lavapipe], &[lavapipe]],
            Refuse,
            &crate::AdapterPolicy::Auto,
        )
        .expect_err("no pin, only software adapters");
        assert!(refused.contains("only software adapters"), "{refused}");
        assert_eq!(
            order(
                &[&[lavapipe], &[("AMD Radeon", IntegratedGpu)]],
                Refuse,
                &crate::AdapterPolicy::Name("llvmpipe".to_owned())
            ),
            Ok(vec![lavapipe.0]),
            "a name pin opens the software adapter it names"
        );
        assert_eq!(
            order(
                &[&[("AMD Radeon", IntegratedGpu), warp]],
                Refuse,
                &crate::AdapterPolicy::Index(1)
            ),
            Ok(vec![warp.0]),
            "an index pin opens the software adapter at that position"
        );
        assert_eq!(
            order(
                &[&[warp, ("AMD Radeon", IntegratedGpu)]],
                Refuse,
                &crate::AdapterPolicy::Performance
            ),
            Ok(vec!["AMD Radeon"]),
            "a policy that is not a pin passes over the software adapter"
        );
    }

    #[test]
    fn a_refused_request_records_every_adapter_it_listed() {
        let request = super::ProductRequest {
            software: super::SoftwareAdapters::Refuse,
            ..super::ProductRequest::default()
        };
        let groups = vec![
            vec![(
                (),
                info(
                    "llvmpipe (LLVM 15.0.7, 256 bits)",
                    Cpu,
                    wgpu::Backend::Vulkan,
                ),
            )],
            vec![(
                (),
                info("llvmpipe (LLVM 15.0.7, 256 bits)", Cpu, wgpu::Backend::Gl),
            )],
        ];
        let error = super::order_product_candidates(groups, &request, &crate::AdapterPolicy::Auto)
            .err()
            .expect("only software adapters");
        assert_eq!(error.step(), crate::GpuAcquisitionStep::NoHardwareAdapter);
        let seen = error.adapters_seen();
        assert_eq!(
            seen.iter()
                .map(|record| (record.backend, record.software, record.renders.is_ok()))
                .collect::<Vec<_>>(),
            [("vulkan", true, false), ("gl", true, false)]
        );
        assert!(
            seen.iter()
                .all(|record| record.name.starts_with("llvmpipe"))
        );

        let mut attempt = super::ProductAttempt::seeing(vec![crate::AdapterRecord::unasked(
            0,
            "GPU".to_owned(),
            "vulkan",
            false,
        )]);
        attempt.refused(
            0,
            "GPU".to_owned(),
            crate::GpuError::pin("device lost".to_owned()),
        );
        let error = attempt.into_error(&request);
        assert_eq!(
            error.adapters_seen()[0].renders,
            Err("device lost".to_owned())
        );
    }

    #[test]
    fn a_request_that_fails_on_every_adapter_names_each_attempt() {
        let mut attempt = super::ProductAttempt::default();
        attempt.refused(
            0,
            "GPU".to_owned(),
            crate::GpuError::pin("device lost".to_owned()),
        );
        attempt.refused(
            1,
            "AMD Radeon".to_owned(),
            crate::GpuError::pin("out of memory".to_owned()),
        );
        let error = attempt
            .into_error(&super::ProductRequest::default())
            .to_string();
        assert!(
            error.starts_with("device lost")
                && error.contains("tried GPU: device lost")
                && error.contains("tried AMD Radeon: out of memory"),
            "{error}"
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_opener_is_asked_for_each_adapter() {
        let backends = super::product_backends()[0];
        let adapters = pollster::block_on(super::GpuContext::adapters_by_preference_on(backends));
        assert!(!adapters.is_empty(), "a GPU adapter");
        let names: Vec<_> = adapters
            .iter()
            .map(|(_, adapter)| adapter.get_info().name)
            .collect();
        let mut refusals = super::AdapterRefusals(Vec::new());
        for (index, adapter) in adapters {
            let _turn = crate::serialize_acquisition();
            let opened = pollster::block_on(super::GpuContext::open_device_by(
                adapter,
                wgpu::Features::empty(),
                &mut refusals,
                |_, _| Err::<(super::OpenedDevice, ()), _>(index),
            ));
            assert!(opened.is_ok_and(|(_, accepted)| accepted.is_none()));
        }
        assert_eq!(
            refusals
                .0
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            names
        );
    }
}
