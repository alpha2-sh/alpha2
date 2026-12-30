//! Per-frame GPU error scopes and uncaptured-error reporting.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use alpha2_gpu::GpuErrorKind;

use crate::retire::Retirement;
use crate::{RenderError, Shared};

/// Internal, out-of-memory and validation scopes of one renderer encoder, open until submission.
///
/// Scopes are per thread and close in reverse order, so this is neither `Send` nor `Sync`, and
/// a nested encoder must be submitted or dropped first.
#[derive(Debug)]
pub(crate) struct FrameErrorScope {
    scopes: Option<[wgpu::ErrorScopeGuard; 3]>,
    /// Told when an encoder is dropped unsubmitted with an error, since it may have pooled an
    /// invalid resource.
    retirement: Shared<Retirement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameErrorsTo {
    Submission,
    Readback,
}

impl FrameErrorScope {
    pub(crate) fn open(
        device: &wgpu::Device,
        retirement: Shared<Retirement>,
        to: FrameErrorsTo,
    ) -> Self {
        let scoped = cfg!(not(target_arch = "wasm32")) || to == FrameErrorsTo::Readback;
        Self {
            scopes: scoped.then(|| {
                [
                    device.push_error_scope(wgpu::ErrorFilter::Internal),
                    device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
                    device.push_error_scope(wgpu::ErrorFilter::Validation),
                ]
            }),
            retirement,
        }
    }

    /// Closes the scopes and returns the error: out-of-memory first because a failed allocation
    /// also causes validation errors downstream, then internal, then validation.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn close(mut self) -> Option<GpuErrorKind> {
        self.pop()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn pop(&mut self) -> Option<GpuErrorKind> {
        let [internal, out_of_memory, validation] = self.scopes.take()?;
        let validation = resolved(validation.pop());
        let out_of_memory = resolved(out_of_memory.pop());
        let internal = resolved(internal.pop());
        out_of_memory
            .or(internal)
            .or(validation)
            .map(|error| GpuErrorKind::of(&error))
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn close(mut self) -> Option<ScopeErrors> {
        let [internal, out_of_memory, validation] = self.scopes.take()?;
        let validation = validation.pop();
        let out_of_memory = out_of_memory.pop();
        let internal = internal.pop();
        Some(Box::pin(async move {
            [validation.await, internal.await, out_of_memory.await]
                .into_iter()
                .flatten()
                .collect()
        }))
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub(crate) struct PendingErrors(pub(crate) Vec<ScopeErrors>);

#[cfg(target_arch = "wasm32")]
impl PendingErrors {
    pub(crate) async fn answered(self) -> Vec<wgpu::Error> {
        let mut errors = Vec::new();
        for scope in self.0 {
            errors.extend(scope.await);
        }
        errors
    }
}

#[cfg(target_arch = "wasm32")]
impl std::fmt::Debug for PendingErrors {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("PendingErrors")
            .field(&self.0.len())
            .finish()
    }
}

impl Drop for FrameErrorScope {
    fn drop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        let doubtful = self.pop().is_some();
        #[cfg(target_arch = "wasm32")]
        let doubtful = self.scopes.take().is_some();
        if doubtful {
            self.retirement.doubt();
        }
    }
}

/// Runs `create` under out-of-memory and validation scopes, returning what they caught as
/// [`FrameErrorScope::close`] does.
///
/// For resources made outside a frame, whose failure must fail the call. A no-op in a browser,
/// where the uncaptured-error report covers it.
pub(crate) fn capture_creation<T>(
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] device: &wgpu::Device,
    create: impl FnOnce() -> T,
) -> (T, Option<GpuErrorKind>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let out_of_memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let created = create();
        let validation = resolved(validation.pop());
        let out_of_memory = resolved(out_of_memory.pop());
        (
            created,
            out_of_memory
                .or(validation)
                .map(|error| GpuErrorKind::of(&error)),
        )
    }
    #[cfg(target_arch = "wasm32")]
    {
        (create(), None)
    }
}

/// Scopes for every error class shader-module or pipeline creation can raise.
///
/// `wgpu` routes an error only to a scope of its class. A backend compiler rejecting code
/// generated from valid WGSL reports an internal error, and OOM its own class; uncaught, either
/// leaves an invalid pipeline that invalidates every submission drawing it.
pub(crate) struct CreationErrorScopes([wgpu::ErrorScopeGuard; 3]);

impl CreationErrorScopes {
    pub(crate) fn push(device: &wgpu::Device) -> Self {
        Self([
            device.push_error_scope(wgpu::ErrorFilter::Internal),
            device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
            device.push_error_scope(wgpu::ErrorFilter::Validation),
        ])
    }

    /// Pops the scopes in reverse push order and returns what they caught.
    pub(crate) fn pop(self) -> ScopeErrors {
        let [internal, out_of_memory, validation] = self.0;
        let validation = validation.pop();
        let out_of_memory = out_of_memory.pop();
        let internal = internal.pop();
        Box::pin(async move {
            [validation.await, out_of_memory.await, internal.await]
                .into_iter()
                .flatten()
                .collect()
        })
    }
}

/// Not `Send` in a browser, where the device answers on its own event loop.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Answer<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;
#[cfg(target_arch = "wasm32")]
pub(crate) type Answer<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T>>>;

pub(crate) type ScopeErrors = Answer<Vec<wgpu::Error>>;

#[derive(Debug)]
pub(crate) struct CreationFailure {
    kind: GpuErrorKind,
    message: Arc<str>,
    may_pass: bool,
}

impl CreationFailure {
    #[cfg(not(target_arch = "wasm32"))]
    fn by_device(kind: GpuErrorKind, message: impl Into<Arc<str>>) -> Self {
        Self {
            kind,
            message: message.into(),
            may_pass: kind == GpuErrorKind::OutOfMemory,
        }
    }

    pub(crate) fn without_a_thread(refusal: &std::io::Error) -> Self {
        Self {
            kind: GpuErrorKind::Internal,
            message: refusal.to_string().into(),
            may_pass: true,
        }
    }
}

#[cfg_attr(target_arch = "wasm32", allow(clippy::unnecessary_wraps))]
pub(crate) fn create_checked<T>(
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] device: &wgpu::Device,
    create: impl FnOnce() -> T,
) -> Result<T, CreationFailure> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let CreationErrorScopes([internal, out_of_memory, validation]) =
            CreationErrorScopes::push(device);
        let created = create();
        let validation = resolved(validation.pop());
        let out_of_memory = resolved(out_of_memory.pop());
        let internal = resolved(internal.pop());
        match out_of_memory.or(internal).or(validation) {
            Some(error) => Err(CreationFailure::by_device(
                GpuErrorKind::of(&error),
                error.to_string().trim(),
            )),
            None => Ok(created),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(create())
    }
}

#[derive(Debug)]
pub(crate) struct PipelineSlot<T> {
    ready: OnceLock<T>,
    refusal: Mutex<Option<Refusal>>,
}

#[derive(Debug)]
struct Refusal {
    error: RenderError,
    repeated: bool,
}

impl<T> Default for PipelineSlot<T> {
    fn default() -> Self {
        Self {
            ready: OnceLock::new(),
            refusal: Mutex::default(),
        }
    }
}

impl<T> From<T> for PipelineSlot<T> {
    fn from(value: T) -> Self {
        Self {
            ready: OnceLock::from(value),
            refusal: Mutex::default(),
        }
    }
}

impl<T> PipelineSlot<T> {
    pub(crate) fn get(&self) -> Option<&T> {
        self.ready.get()
    }

    pub(crate) fn keep(&self, value: T) {
        let _ = self.ready.set(value);
    }

    pub(crate) fn get_or_create(
        &self,
        pipeline: &str,
        create: impl FnOnce() -> Result<T, CreationFailure>,
    ) -> Result<&T, RenderError> {
        if let Some(value) = self.ready.get() {
            return Ok(value);
        }
        if let Some(refusal) = self.refusal().as_ref().filter(|last| last.repeated) {
            return Err(refusal.error.clone());
        }
        let CreationFailure {
            kind,
            message,
            may_pass,
        } = match create() {
            Ok(value) => return Ok(self.ready.get_or_init(|| value)),
            Err(failure) => failure,
        };
        let error = RenderError::PipelineCreation {
            pipeline: pipeline.into(),
            kind,
            message,
        };
        let mut refusal = self.refusal();
        *refusal = (!may_pass).then(|| Refusal {
            error: error.clone(),
            repeated: refusal.as_ref().is_some_and(|last| last.error == error),
        });
        Err(error)
    }

    fn refusal(&self) -> MutexGuard<'_, Option<Refusal>> {
        self.refusal.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A native scope's result, ready when popped on `wgpu-core`.
#[cfg(not(target_arch = "wasm32"))]
fn resolved<T>(future: impl std::future::Future<Output = Option<T>>) -> Option<T> {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(result) => result,
        std::task::Poll::Pending => None,
    }
}

/// GPU errors the embedding saw outside the renderer's scopes (in a browser, all of them).
///
/// Clones share one record, so the embedding keeps one in its error handler. The renderer acts
/// on reports at its next encoder.
#[derive(Clone, Debug, Default)]
pub struct GpuErrorReports {
    inner: Arc<ReportState>,
}

#[derive(Debug, Default)]
struct ReportState {
    /// Errors reported so far.
    reported: AtomicU64,
    /// How many reports the renderer has dropped its kept state for.
    handled: AtomicU64,
    /// The last kind, encoded by [`kind_code`].
    last: AtomicU8,
    lost_at: OnceLock<web_time::Instant>,
}

impl GpuErrorReports {
    /// Records an error reported outside the renderer's scopes. Lock-free; callable from any
    /// thread.
    pub fn report(&self, kind: GpuErrorKind) {
        self.inner.last.store(kind_code(kind), Ordering::Release);
        self.inner.reported.fetch_add(1, Ordering::AcqRel);
    }

    /// Records that the device is lost, as of now; only the first call counts. A submission is not
    /// charged for time after it.
    pub fn report_loss(&self) {
        self.report_loss_at(web_time::Instant::now());
    }

    pub(crate) fn report_loss_at(&self, at: web_time::Instant) {
        self.inner.lost_at.get_or_init(|| at);
    }

    pub(crate) fn lost_at(&self) -> Option<web_time::Instant> {
        self.inner.lost_at.get().copied()
    }

    /// How many errors have been reported.
    pub(crate) fn count(&self) -> u64 {
        self.inner.reported.load(Ordering::Acquire)
    }

    pub(crate) fn last_kind(&self) -> Option<GpuErrorKind> {
        match self.inner.last.load(Ordering::Acquire) {
            1 => Some(GpuErrorKind::OutOfMemory),
            2 => Some(GpuErrorKind::Validation),
            3 => Some(GpuErrorKind::Internal),
            _ => None,
        }
    }

    /// Whether errors were reported since the last call, marking them handled.
    pub(crate) fn take_unhandled(&self) -> bool {
        let reported = self.count();
        self.inner.handled.swap(reported, Ordering::AcqRel) != reported
    }
}

const fn kind_code(kind: GpuErrorKind) -> u8 {
    match kind {
        GpuErrorKind::OutOfMemory => 1,
        GpuErrorKind::Validation => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_are_counted_and_handled_once() {
        let reports = GpuErrorReports::default();
        assert!(!reports.take_unhandled());
        assert_eq!(reports.last_kind(), None);
        let handler = reports.clone();
        handler.report(GpuErrorKind::OutOfMemory);
        handler.report(GpuErrorKind::Validation);
        assert_eq!(reports.count(), 2);
        assert_eq!(reports.last_kind(), Some(GpuErrorKind::Validation));
        assert!(reports.take_unhandled());
        assert!(!reports.take_unhandled());
        handler.report(GpuErrorKind::Internal);
        assert_eq!(reports.last_kind(), Some(GpuErrorKind::Internal));
        assert!(reports.take_unhandled());
    }

    fn failing(
        slot: &PipelineSlot<u8>,
        kind: GpuErrorKind,
        message: &str,
        tries: &mut u32,
    ) -> RenderError {
        slot.get_or_create("a pass", || {
            *tries += 1;
            Err(CreationFailure::by_device(kind, message))
        })
        .expect_err("refused")
    }

    #[test]
    fn a_refusal_is_kept_after_the_same_failure_twice_in_a_row() {
        let slot = PipelineSlot::default();
        let mut tries = 0;
        for message in ["one", "another", "one", "one", "one", "one"] {
            failing(&slot, GpuErrorKind::Internal, message, &mut tries);
        }
        assert_eq!(tries, 4);
        assert!(slot.get_or_create("a pass", || Ok(1)).is_err());
    }

    #[test]
    fn a_pipeline_that_ran_out_of_memory_is_tried_every_time() {
        let slot = PipelineSlot::default();
        let mut tries = 0;
        for _ in 0..5 {
            failing(&slot, GpuErrorKind::OutOfMemory, "full", &mut tries);
        }
        assert_eq!(tries, 5);
        assert_eq!(slot.get_or_create("a pass", || Ok(1)), Ok(&1));
    }

    #[test]
    fn a_pipeline_that_got_no_thread_is_tried_every_time() {
        let slot = PipelineSlot::<u8>::default();
        let refused = std::io::Error::from(std::io::ErrorKind::WouldBlock);
        for _ in 0..3 {
            let error = slot
                .get_or_create("a pass", || {
                    Err(CreationFailure::without_a_thread(&refused))
                })
                .expect_err("refused");
            assert!(matches!(
                error,
                RenderError::PipelineCreation {
                    kind: GpuErrorKind::Internal,
                    ..
                }
            ));
        }
        assert_eq!(slot.get_or_create("a pass", || Ok(1)), Ok(&1));
    }
}
