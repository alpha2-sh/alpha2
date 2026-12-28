//! Per-frame GPU error scopes and uncaptured-error reporting.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use alpha2_gpu::GpuErrorKind;

use crate::Shared;
use crate::retire::Retirement;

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

/// Runs `create` under scopes of every creation error class and returns the first error caught:
/// out-of-memory, then internal, then validation.
///
/// Lazily created pipelines keep only a success, so a failed creation fails its frame and the
/// next frame tries again. In a browser scopes answer only on the event loop, so this is `Ok`.
#[cfg_attr(target_arch = "wasm32", allow(clippy::unnecessary_wraps))]
pub(crate) fn create_checked<T>(
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] device: &wgpu::Device,
    create: impl FnOnce() -> T,
) -> Result<T, GpuErrorKind> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let CreationErrorScopes([internal, out_of_memory, validation]) =
            CreationErrorScopes::push(device);
        let created = create();
        let validation = resolved(validation.pop());
        let out_of_memory = resolved(out_of_memory.pop());
        let internal = resolved(internal.pop());
        match out_of_memory.or(internal).or(validation) {
            Some(error) => Err(GpuErrorKind::of(&error)),
            None => Ok(created),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(create())
    }
}

/// `cell`'s value, created under [`create_checked`] when empty; a failed creation stores nothing.
pub(crate) fn checked_cell<'a, T>(
    cell: &'a std::sync::OnceLock<T>,
    device: &wgpu::Device,
    create: impl FnOnce() -> T,
) -> Result<&'a T, crate::RenderError> {
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    let created =
        create_checked(device, create).map_err(|kind| crate::RenderError::Gpu { kind })?;
    Ok(cell.get_or_init(|| created))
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
}

impl GpuErrorReports {
    /// Records an error reported outside the renderer's scopes. Lock-free; callable from any
    /// thread.
    pub fn report(&self, kind: GpuErrorKind) {
        self.inner.last.store(kind_code(kind), Ordering::Release);
        self.inner.reported.fetch_add(1, Ordering::AcqRel);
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
}
