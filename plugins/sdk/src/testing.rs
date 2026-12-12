//! An in-process host for plugin tests. It drives a native plugin table as a loader would and
//! keeps what the plugin emitted, decoded.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;

use alpha2_plugin_abi::records::{Record, decode};
use alpha2_plugin_abi::{ABI_MAJOR, HOST_V1_BASE_BYTES, HostV1, PluginV1, status};

use crate::GpuHints;

/// What the plugin sent the host.
#[derive(Debug, Default)]
pub struct Received {
    /// Every record, in order.
    pub records: Vec<Record>,
    /// The last message passed to `fail`.
    pub failure: Option<String>,
    /// Every log call.
    pub logs: Vec<(u32, String)>,
    /// Calls to `emit` the host refused because their batch did not decode.
    pub refused: usize,
}

impl Received {
    /// Emitted [`Record::AudioBlock`] records in order.
    pub fn audio_blocks(&self) -> impl Iterator<Item = &Record> {
        self.records
            .iter()
            .filter(|record| matches!(record, Record::AudioBlock { .. }))
    }

    /// Emitted [`Record::MaskFrame`] records in order.
    pub fn mask_frames(&self) -> impl Iterator<Item = &Record> {
        self.records
            .iter()
            .filter(|record| matches!(record, Record::MaskFrame { .. }))
    }
}

/// What a test host offers a plugin.
#[derive(Debug, Default)]
pub struct Offered {
    /// Resource bytes by name.
    pub resources: HashMap<String, Vec<u8>>,
    /// Paths `resource_path` hands out, by name.
    pub paths: HashMap<String, PathBuf>,
    /// A host table as long as the first `/1`'s, without appended entries.
    pub base_table: bool,
}

struct State {
    received: Received,
    offered: Offered,
    /// Paths handed out, kept until the instance is destroyed.
    handed: Vec<String>,
    retired_resources: Vec<HashMap<String, Vec<u8>>>,
}

struct HostSlot {
    table: HostV1,
    state: RefCell<State>,
}

/// A plugin instance on a test host.
pub struct Instance {
    table: PluginV1,
    handle: *mut c_void,
    host: *mut HostSlot,
    /// Optional GPU hints injected into `begin` context JSON when set.
    pub gpu: Option<GpuHints>,
}

/// Borrows `len` bytes at `ptr`.
///
/// # Safety
/// As `std::slice::from_raw_parts`, except that a null or empty pointer gives an empty slice.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        // SAFETY: the plugin passes `len` bytes at `ptr` for the call.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

/// # Safety
/// `context` is the `RefCell<State>` this module put in the host table.
unsafe fn state<'a>(context: *mut c_void) -> &'a RefCell<State> {
    // SAFETY: as documented.
    unsafe { &*context.cast::<RefCell<State>>() }
}

unsafe extern "C" fn emit(context: *mut c_void, records: *const u8, len: usize) -> i32 {
    // SAFETY: the ABI's rules for the context and borrowed records.
    let (state, batch) = unsafe { (state(context), bytes(records, len)) };
    let mut state = state.borrow_mut();
    match decode(batch) {
        Ok(records) => {
            state.received.records.extend(records);
            status::OK
        }
        Err(error) => {
            state.received.refused += 1;
            state.received.failure = Some(error.to_string());
            status::FAILED
        }
    }
}

unsafe extern "C" fn resource(
    context: *mut c_void,
    name: *const u8,
    name_len: usize,
    len: *mut usize,
) -> *const u8 {
    // SAFETY: the ABI's rules for the context and the borrowed name.
    let (state, name) = unsafe { (state(context), bytes(name, name_len)) };
    let state = state.borrow();
    let found = std::str::from_utf8(name)
        .ok()
        .and_then(|name| state.offered.resources.get(name));
    match found {
        Some(bytes) => {
            // SAFETY: the plugin passes a writable length; the bytes live as long as the host.
            unsafe { len.write(bytes.len()) };
            bytes.as_ptr()
        }
        None => std::ptr::null(),
    }
}

unsafe extern "C" fn resource_path(
    context: *mut c_void,
    name: *const u8,
    name_len: usize,
    len: *mut usize,
) -> *const u8 {
    // SAFETY: the ABI's rules for the context and the borrowed name.
    let (state, name) = unsafe { (state(context), bytes(name, name_len)) };
    let mut state = state.borrow_mut();
    let found = std::str::from_utf8(name)
        .ok()
        .and_then(|name| state.offered.paths.get(name))
        .and_then(|path| path.to_str())
        .map(str::to_owned);
    match found {
        Some(path) => {
            state.handed.push(path);
            let kept = state.handed.last().expect("just pushed");
            // SAFETY: the plugin passes a writable length; the string lives as long as the host.
            unsafe { len.write(kept.len()) };
            kept.as_ptr()
        }
        None => std::ptr::null(),
    }
}

unsafe extern "C" fn fail(context: *mut c_void, message: *const u8, len: usize) {
    // SAFETY: the ABI's rules for the context and the borrowed message.
    let (state, message) = unsafe { (state(context), bytes(message, len)) };
    state.borrow_mut().received.failure = Some(String::from_utf8_lossy(message).into_owned());
}

unsafe extern "C" fn log(context: *mut c_void, level: u32, message: *const u8, len: usize) {
    // SAFETY: the ABI's rules for the context and the borrowed message.
    let (state, message) = unsafe { (state(context), bytes(message, len)) };
    let message = String::from_utf8_lossy(message).into_owned();
    state.borrow_mut().received.logs.push((level, message));
}

impl Instance {
    /// Creates an instance, offering `resources`, of the plugin whose entry returned `table`.
    ///
    /// # Safety
    /// `table` is what a plugin's `alpha2_plugin_v1` returned.
    ///
    /// # Panics
    /// When the table is null, of another ABI, or `create` returns null.
    #[must_use]
    pub unsafe fn new(table: *const PluginV1, resources: HashMap<String, Vec<u8>>) -> Self {
        // SAFETY: as the caller guarantees.
        unsafe {
            Self::offering(
                table,
                Offered {
                    resources,
                    ..Offered::default()
                },
            )
        }
    }

    /// Creates an instance of the plugin whose entry returned `table`, offering `offered`.
    ///
    /// # Safety
    /// `table` is what a plugin's `alpha2_plugin_v1` returned.
    ///
    /// # Panics
    /// When the table is null, of another ABI, or `create` returns null.
    #[must_use]
    pub unsafe fn offering(table: *const PluginV1, offered: Offered) -> Self {
        assert!(!table.is_null(), "null plugin table");
        // SAFETY: the caller passes the static table a plugin's entry returned.
        let table = unsafe { *table };
        assert_eq!(table.abi, ABI_MAJOR, "plugin table of another ABI");
        assert!(
            table.size as usize >= size_of::<PluginV1>(),
            "plugin table shorter than alpha2-plugin/1"
        );
        let size = if offered.base_table {
            HOST_V1_BASE_BYTES
        } else {
            size_of::<HostV1>()
        };
        let state = RefCell::new(State {
            received: Received::default(),
            offered,
            handed: Vec::new(),
            retired_resources: Vec::new(),
        });
        let host = Box::into_raw(Box::new(HostSlot {
            table: HostV1 {
                abi: ABI_MAJOR,
                size: u32::try_from(size).expect("a small table"),
                context: std::ptr::null_mut(),
                emit,
                resource,
                fail,
                log,
                resource_path,
            },
            state,
        }));
        // SAFETY: `host` is a newly allocated, live `HostSlot` with no active references.
        unsafe {
            (*host).table.context = (&raw mut (*host).state).cast();
        }
        // SAFETY: the host table outlives the instance, which `Drop` destroys first.
        let handle = unsafe { (table.create)(&raw const (*host).table) };
        if handle.is_null() {
            // SAFETY: `create` returned null, so no instance holds `host`.
            unsafe { drop(Box::from_raw(host)) };
            panic!("create returned null");
        }
        Self {
            table,
            handle,
            host,
            gpu: None,
        }
    }

    /// The descriptor `describe` returns.
    ///
    /// # Panics
    /// When it is not UTF-8.
    #[must_use]
    pub fn describe(&self) -> String {
        let mut len = 0;
        // SAFETY: `describe` returns static bytes of the length it writes.
        let descriptor = unsafe { bytes((self.table.describe)(&raw mut len), len) };
        String::from_utf8(descriptor.to_vec()).expect("descriptor is UTF-8")
    }

    fn context_with_gpu<'a>(&self, context: &'a str) -> Cow<'a, str> {
        let Some(gpu) = self.gpu else {
            return Cow::Borrowed(context);
        };
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(context) else {
            return Cow::Borrowed(context);
        };
        let Some(object) = value.as_object_mut() else {
            return Cow::Borrowed(context);
        };
        object.insert(
            "gpu".to_owned(),
            serde_json::to_value(gpu).expect("GpuHints serializes to JSON"),
        );
        Cow::Owned(value.to_string())
    }

    /// Sets optional GPU hints injected into `begin` context JSON.
    pub fn set_gpu(&mut self, gpu: Option<GpuHints>) {
        self.gpu = gpu;
    }

    /// `begin` with `context` as JSON.
    pub fn begin(&mut self, context: &str) -> i32 {
        let context = self.context_with_gpu(context);
        // SAFETY: a live instance; the context is borrowed for the call.
        unsafe { (self.table.begin)(self.handle, context.as_ptr(), context.len()) }
    }

    /// Replaces the resources exposed to `Host::resource`, simulating per-run lazy resolution.
    pub fn set_resources(&mut self, resources: HashMap<String, Vec<u8>>) {
        // SAFETY: `host` is live for `Self`'s lifetime and no host callback is running.
        let state = unsafe { &(*self.host).state };
        let mut state = state.borrow_mut();
        let previous = std::mem::replace(&mut state.offered.resources, resources);
        if !previous.is_empty() {
            state.retired_resources.push(previous);
        }
    }

    /// Replaces the resources exposed to `Host::resource` and calls `begin` with `context`.
    pub fn begin_with_resources(
        &mut self,
        context: &str,
        resources: HashMap<String, Vec<u8>>,
    ) -> i32 {
        self.set_resources(resources);
        self.begin(context)
    }

    /// `pass`.
    pub fn pass(&mut self, pass: u32, direction: u32) -> i32 {
        // SAFETY: a live instance.
        unsafe { (self.table.pass)(self.handle, pass, direction) }
    }

    /// `video`.
    pub fn video(&mut self, time: i64, width: u32, height: u32, format: u32, data: &[u8]) -> i32 {
        // SAFETY: a live instance; the pixels are borrowed for the call.
        unsafe {
            (self.table.video)(
                self.handle,
                time,
                width,
                height,
                format,
                data.as_ptr(),
                data.len(),
            )
        }
    }

    /// `audio`.
    pub fn audio(
        &mut self,
        start: i64,
        start_sample: i64,
        frames: u32,
        rate: u32,
        channels: u32,
        samples: &[f32],
    ) -> i32 {
        // SAFETY: a live instance; the samples are borrowed for the call.
        unsafe {
            (self.table.audio)(
                self.handle,
                start,
                start_sample,
                frames,
                rate,
                channels,
                samples.as_ptr(),
                samples.len(),
            )
        }
    }

    /// `end`.
    pub fn end(&mut self) -> i32 {
        // SAFETY: a live instance.
        unsafe { (self.table.end)(self.handle) }
    }

    /// What the plugin has sent so far, taken out of the host.
    pub fn take(&mut self) -> Received {
        // SAFETY: `host` is live for `Self`'s lifetime and no host callback is running.
        let state = unsafe { &(*self.host).state };
        std::mem::take(&mut state.borrow_mut().received)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the instance is live and destroyed once, before `host` is freed.
        unsafe { (self.table.destroy)(self.handle) };
        // SAFETY: `host` came from `Box::into_raw` and the plugin has been destroyed.
        unsafe { drop(Box::from_raw(self.host)) };
    }
}

/// RAII guard that injects a GPU failure on the current thread for fallback tests.
pub struct GpuFaultGuard {
    previous: Option<crate::gpu::GpuTestFault>,
}

impl Drop for GpuFaultGuard {
    fn drop(&mut self) {
        crate::gpu::set_test_fault(self.previous.take());
    }
}

/// Injects a GPU preparation error on the current thread until the returned guard drops.
#[must_use]
pub fn fail_gpu_prepare(message: impl Into<String>) -> GpuFaultGuard {
    let previous =
        crate::gpu::set_test_fault(Some(crate::gpu::GpuTestFault::Prepare(message.into())));
    GpuFaultGuard { previous }
}

/// Injects a first-inference GPU error on the current thread until the returned guard drops.
#[must_use]
pub fn fail_gpu_first_inference(message: impl Into<String>) -> GpuFaultGuard {
    let previous = crate::gpu::set_test_fault(Some(crate::gpu::GpuTestFault::FirstInference(
        message.into(),
    )));
    GpuFaultGuard { previous }
}
