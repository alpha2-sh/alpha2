//! Shared interop conformance checks for platform GPU backends.

use std::fmt;
use std::sync::{Arc, Weak};

use alpha2_media::GpuFault;

#[derive(Debug)]
pub(crate) struct ImportFailure {
    pub(crate) native: Option<(&'static str, i32, Option<GpuFault>)>,
    pub(crate) message: String,
}

impl fmt::Display for ImportFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[cfg(feature = "hwdevice")]
impl From<alpha2_ffmpeg_bridge::BridgeError> for ImportFailure {
    fn from(error: alpha2_ffmpeg_bridge::BridgeError) -> Self {
        let native = match &error {
            alpha2_ffmpeg_bridge::BridgeError::NativeGpu(failure) => {
                Some((failure.backend.as_str(), failure.status, failure.fault))
            }
            _ => None,
        };
        Self {
            native,
            message: error.to_string(),
        }
    }
}

/// One backend's import, as the suite drives it.
pub(crate) trait Backend {
    /// The shared device the decoder and the renderer use.
    type Context;
    /// A decoder surface as the decoder hands it to an import.
    type Surface;
    /// The backend whose failures the errors must name.
    const BACKEND: &'static str;
    /// Statuses the import's failing call can return, each with the fault it names.
    const STATUSES: &'static [(i32, Option<GpuFault>)];

    /// The shared device, or `None` where this machine cannot make one.
    fn context() -> Option<Self::Context>;
    /// A fresh decoder surface of `context`.
    fn surface(context: &Self::Context) -> Arc<Self::Surface>;
    /// Makes the next import on this thread fail with `status`, at the call that would first
    /// submit GPU work for it.
    fn fail_next_import(status: i32);
    /// Imports `surface`, runs a sampling submission to its end, and releases the import.
    fn import(context: &Self::Context, surface: Arc<Self::Surface>) -> Result<(), ImportFailure>;
    /// Helper objects this process has leaked rather than freed.
    fn leaked() -> u64;
}

/// Imports a fresh surface and returns the result with a probe for whether anything still
/// holds the surface.
fn import<B: Backend>(context: &B::Context) -> (Result<(), ImportFailure>, Weak<B::Surface>) {
    let surface = B::surface(context);
    let probe = Arc::downgrade(&surface);
    (B::import(context, surface), probe)
}

/// Runs the suite on `B`, or skips it where there is no device.
pub(crate) fn check<B: Backend>() {
    let Some(context) = B::context() else {
        return;
    };
    let backend = B::BACKEND;
    let leaked = B::leaked();
    let (imported, probe) = import::<B>(&context);
    imported.unwrap_or_else(|error| panic!("{backend}: a healthy import fails: {error}"));
    assert!(
        probe.upgrade().is_none(),
        "{backend}: a finished import keeps its surface"
    );
    for &(status, fault) in B::STATUSES {
        B::fail_next_import(status);
        let (imported, probe) = import::<B>(&context);
        let error = imported.expect_err("the injected failure fails the import");
        let Some((named, failed_with, named_fault)) = error.native else {
            panic!("{backend} status {status}: not a native GPU failure: {error}");
        };
        assert_eq!(named, B::BACKEND, "{error}");
        assert_eq!(failed_with, status, "{error}");
        assert_eq!(
            named_fault, fault,
            "{backend} status {status} names the wrong fault: {error}"
        );
        assert!(
            probe.upgrade().is_none(),
            "{backend} status {status}: an import that submitted nothing keeps its surface"
        );
        assert_eq!(
            B::leaked(),
            leaked,
            "{backend} status {status}: an import that submitted nothing leaks"
        );
        let (imported, probe) = import::<B>(&context);
        imported.unwrap_or_else(|error| {
            panic!("{backend} status {status}: the next import fails: {error}")
        });
        assert!(
            probe.upgrade().is_none(),
            "{backend} status {status}: the next import keeps its surface"
        );
    }
    assert_eq!(B::leaked(), leaked, "{backend}: the suite leaks");
}
