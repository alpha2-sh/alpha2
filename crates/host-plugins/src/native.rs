//! Runs native plugins, C-ABI libraries loaded by the platform loader, through their
//! `alpha2_plugin_v1` table and the host table they call back through. A library runs with the
//! process's rights, as allowed by the caller. Each library is loaded once per process, keyed by
//! its artifact's SHA-256, and never unloaded, since threads it started may still run its code.

#![allow(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock};

use alpha2_engine::extract::AudioInput;
use alpha2_plugin_abi::{ABI_MAJOR, HostV1, NATIVE_ENTRY, PluginV1};

use alpha2_model::SuppliedFile;

use super::resources::ResourceReader;
use super::{
    Call, Collected, LogBudget, MAX_FAIL_BYTES, MAX_LOG_BYTES, OutputCap, PluginError, Transport,
    bounded_text, codes,
};

/// Where an instance's taken emits, refusals and logs go when another process checks them again.
pub(super) trait Forward: Send {
    /// A batch the instance took.
    fn records(&mut self, batch: &[u8]);
    /// Why the instance refused an emit of the running call.
    fn refused(&mut self, reason: &str);
    /// A diagnostic, cut to its bound.
    fn log(&mut self, level: u32, message: &[u8]);
}

pub(super) struct State {
    pub(super) collected: Collected,
    caps: Vec<OutputCap>,
    pub(super) reader: ResourceReader,
    log: LogBudget,
    forward: Option<Box<dyn Forward>>,
}

/// Runs a callback's body, answering `failed` instead of letting a panic cross the C boundary.
fn guarded<T>(failed: T, body: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or(failed)
}

/// A live instance of a native plugin and the host table it calls back through.
pub(super) struct NativeInstance {
    table: PluginV1,
    instance: *mut c_void,
    // Boxed so the context pointer in the host table stays put; dropped after the instance.
    host: Box<(HostV1, Mutex<State>)>,
}

/// Runs a native plugin in this process.
pub(super) struct NativeTransport(NativeInstance);

/// Registry of statically linked native plugins keyed by `(id, target)`.
#[derive(Debug, Default)]
pub struct StaticPluginRegistry {
    entries: RwLock<BTreeMap<(String, String), PluginV1>>,
}

impl StaticPluginRegistry {
    /// An empty registry.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: RwLock::new(BTreeMap::new()),
        }
    }

    /// The process-wide registry consulted when loading `staticlib` artifacts.
    #[must_use]
    pub fn global() -> &'static Self {
        static REGISTRY: OnceLock<StaticPluginRegistry> = OnceLock::new();
        REGISTRY.get_or_init(Self::init_global)
    }

    fn init_global() -> Self {
        #[cfg(feature = "linked-plugins")]
        {
            let registry = Self::new();
            for &(id, table) in super::linked_plugins() {
                registry.register_current_target(id, *table());
            }
            registry
        }
        #[cfg(not(feature = "linked-plugins"))]
        {
            Self::new()
        }
    }

    /// Registers `table` for plugin `id` and Rust target triple `target`.
    pub fn register(&self, id: impl Into<String>, target: impl Into<String>, table: PluginV1) {
        self.entries
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((id.into(), target.into()), table);
    }

    /// Registers `table` for plugin `id` on [`super::TARGET`].
    pub fn register_current_target(&self, id: impl Into<String>, table: PluginV1) {
        self.register(id, super::TARGET, table);
    }

    /// Removes and returns the table registered for `(id, target)`, if any.
    pub fn unregister(&self, id: &str, target: &str) -> Option<PluginV1> {
        self.entries
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(id.to_owned(), target.to_owned()))
    }

    /// The table registered for `(id, target)`, if any.
    #[must_use]
    pub fn get(&self, id: &str, target: &str) -> Option<PluginV1> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(id.to_owned(), target.to_owned()))
            .copied()
    }

    /// Whether a table is registered for `(id, target)`.
    #[must_use]
    pub fn contains(&self, id: &str, target: &str) -> bool {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&(id.to_owned(), target.to_owned()))
    }
}

/// Libraries this process loaded, by artifact SHA-256.
static LOADED: Mutex<Option<HashMap<String, &'static libloading::Library>>> = Mutex::new(None);

pub(super) fn is_loaded(sha256: &str) -> bool {
    LOADED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|loaded| loaded.contains_key(sha256))
}

/// The library of the artifact pinned by `sha256`, loaded from the absolute form of the path
/// `prepare` gives on the first use in this process. The lock is held across the load, so two runs
/// never load one artifact twice.
fn library(
    sha256: &str,
    prepare: impl FnOnce() -> Result<PathBuf, PluginError>,
) -> Result<&'static libloading::Library, PluginError> {
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    let loaded = loaded.get_or_insert_with(HashMap::new);
    if let Some(library) = loaded.get(sha256) {
        return Ok(library);
    }
    let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
    // A bare name would go through the loader's search path instead of naming the checked file.
    let path = std::path::absolute(prepare()?)
        .map_err(|error| failed(format!("the library path: {error}")))?;
    // SAFETY: loading runs the library's initializers with the process's rights, which the
    // caller allowed for this plugin.
    let library = unsafe { libloading::Library::new(&path) }.map_err(|error| {
        failed(load_failure(
            &path,
            &error,
            alpha2_os::library_validation_enforced(),
        ))
    })?;
    let library: &'static libloading::Library = Box::leak(Box::new(library));
    loaded.insert(sha256.to_owned(), library);
    Ok(library)
}

fn load_failure(path: &Path, error: &dyn std::fmt::Display, library_validation: bool) -> String {
    let mut message = format!("{}: {error}", path.display());
    if library_validation {
        message.push_str(
            "; this host is signed with library validation, which refuses ad-hoc signed native \
             plugins; sign it with release/macos/disable-library-validation.entitlements",
        );
    }
    message
}

/// Borrows `len` items at `ptr`; empty for a null or zero-length pointer.
///
/// # Safety
/// A non-null `ptr` points to `len` initialized items that outlive the borrow.
unsafe fn borrowed<'a, T>(ptr: *const T, len: usize) -> &'a [T] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        // SAFETY: as the caller guarantees.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

#[derive(Clone, Copy)]
pub(super) struct AudioBlock {
    pub(super) start: i64,
    pub(super) start_sample: i64,
    pub(super) frames: u32,
    pub(super) rate: u32,
    pub(super) channels: u32,
}

/// # Safety
/// `context` is the `Mutex<State>` [`NativeInstance::create`] put in the host table.
unsafe fn state<'a>(context: *mut c_void) -> &'a Mutex<State> {
    // SAFETY: as documented; the box outlives every call.
    unsafe { &*context.cast::<Mutex<State>>() }
}

unsafe extern "C" fn emit(context: *mut c_void, records: *const u8, len: usize) -> i32 {
    // SAFETY: the ABI's rules for the context and the records, borrowed for the call.
    let (state, batch) = unsafe { (state(context), borrowed(records, len)) };
    guarded(alpha2_plugin_abi::status::FAILED, || {
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        let State {
            collected,
            caps,
            forward,
            ..
        } = &mut *state;
        let refused_before = collected.refusal.is_some();
        let status = collected.emit(batch, caps);
        if let Some(forward) = forward {
            if status == alpha2_plugin_abi::status::OK {
                forward.records(batch);
                collected.records.clear();
            } else if let Some(reason) = collected.refusal.as_deref().filter(|_| !refused_before) {
                forward.refused(reason);
            }
        }
        status
    })
}

unsafe extern "C" fn resource(
    context: *mut c_void,
    name: *const u8,
    name_len: usize,
    len: *mut usize,
) -> *const u8 {
    // SAFETY: the ABI's rules for the context and the name, borrowed for the call.
    let (state, name) = unsafe { (state(context), borrowed(name, name_len)) };
    guarded(std::ptr::null(), || {
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        match std::str::from_utf8(name)
            .ok()
            .and_then(|name| state.reader.bytes(name))
        {
            Some(bytes) if !len.is_null() => {
                // SAFETY: the plugin passes a writable length; the reader keeps the bytes until
                // the instance is destroyed.
                unsafe { len.write(bytes.len()) };
                bytes.as_ptr()
            }
            _ => std::ptr::null(),
        }
    })
}

unsafe extern "C" fn resource_path(
    context: *mut c_void,
    name: *const u8,
    name_len: usize,
    len: *mut usize,
) -> *const u8 {
    // SAFETY: the ABI's rules for the context and the name, borrowed for the call.
    let (state, name) = unsafe { (state(context), borrowed(name, name_len)) };
    guarded(std::ptr::null(), || {
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        match std::str::from_utf8(name)
            .ok()
            .and_then(|name| state.reader.path(name))
        {
            Some(path) if !len.is_null() => {
                // SAFETY: the plugin passes a writable length; the reader keeps the path until
                // the instance is destroyed.
                unsafe { len.write(path.len()) };
                path.as_ptr()
            }
            _ => std::ptr::null(),
        }
    })
}

unsafe extern "C" fn fail(context: *mut c_void, message: *const u8, len: usize) {
    // SAFETY: the ABI's rules for the context and the message, borrowed for the call; only the
    // kept prefix is read.
    let (state, message) = unsafe {
        (
            state(context),
            borrowed(message, len.min(MAX_FAIL_BYTES + 1)),
        )
    };
    guarded((), || {
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .collected
            .failure = Some(bounded_text(message, MAX_FAIL_BYTES));
    });
}

unsafe extern "C" fn log(context: *mut c_void, level: u32, message: *const u8, len: usize) {
    // SAFETY: the ABI's rules for the context and the message, borrowed for the call; only the
    // kept prefix is read.
    let (state, message) = unsafe {
        (
            state(context),
            borrowed(message, len.min(MAX_LOG_BYTES + 1)),
        )
    };
    guarded((), || {
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        let State { log, forward, .. } = &mut *state;
        match forward {
            Some(forward) => forward.log(level, &message[..message.len().min(MAX_LOG_BYTES)]),
            None => log.log(message),
        }
    });
}

// Both tables are a few pointers long.
#[allow(clippy::cast_possible_truncation)]
const HOST_BYTES: u32 = size_of::<HostV1>() as u32;
#[allow(clippy::cast_possible_truncation)]
const PLUGIN_BYTES: u32 = size_of::<PluginV1>() as u32;

/// Entries in `PluginV1`, the pointers after `abi` and `size`.
const ENTRIES: usize =
    (size_of::<PluginV1>() - offset_of!(PluginV1, describe)) / size_of::<*const c_void>();

/// A copy of the plugin's table, after its `abi` and `size` are read and every entry is checked.
///
/// # Safety
/// A non-null `table` is valid for reads of the `size` bytes it states, at least its header.
pub(super) unsafe fn checked(table: *const PluginV1) -> Result<PluginV1, PluginError> {
    let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
    if table.is_null() {
        return Err(failed("alpha2_plugin_v1 returned null".to_owned()));
    }
    // SAFETY: every `/1` table starts with `abi` and `size`.
    let (abi, size) = unsafe {
        (
            (&raw const (*table).abi).read(),
            (&raw const (*table).size).read(),
        )
    };
    if abi != ABI_MAJOR {
        return Err(PluginError::new(
            codes::ABI_UNSUPPORTED,
            format!("the library implements alpha2-plugin/{abi}"),
        ));
    }
    if size < PLUGIN_BYTES {
        return Err(failed(format!(
            "the plugin table is {size} bytes; alpha2-plugin/1 needs {PLUGIN_BYTES}"
        )));
    }
    // SAFETY: the table holds at least this build's `PluginV1`, whose entries are pointers from
    // `describe` on.
    let entries = unsafe {
        std::slice::from_raw_parts(
            (&raw const (*table).describe).cast::<*const c_void>(),
            ENTRIES,
        )
    };
    if entries.iter().any(|entry| entry.is_null()) {
        return Err(failed("the plugin table has a null entry".to_owned()));
    }
    // SAFETY: the bytes are a `PluginV1` with every entry set.
    Ok(unsafe { table.read() })
}

impl NativeInstance {
    /// An instance of the artifact pinned by `sha256`; `prepare` gives the file to load when this
    /// process has not loaded it yet. With `forward`, taken emits and logs go there too.
    pub(super) fn new(
        sha256: &str,
        prepare: impl FnOnce() -> Result<PathBuf, PluginError>,
        reader: ResourceReader,
        caps: Vec<OutputCap>,
        forward: Option<Box<dyn Forward>>,
    ) -> Result<Self, PluginError> {
        let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
        let library = library(sha256, prepare)?;
        // SAFETY: the ABI types the entry as `extern "C" fn() -> *const PluginV1`; a null symbol
        // reads as `None`.
        let entry = unsafe {
            library.get::<Option<unsafe extern "C" fn() -> *const PluginV1>>(NATIVE_ENTRY)
        }
        .map_err(|error| failed(format!("the library exports no alpha2_plugin_v1: {error}")))?;
        let entry = (*entry).ok_or_else(|| failed("alpha2_plugin_v1 is null".to_owned()))?;
        // SAFETY: the entry takes nothing and returns a static table or null.
        let table = unsafe { entry() };
        // SAFETY: a non-null table is static, and the library is never unloaded.
        let table = unsafe { checked(table) }?;
        Self::create(table, reader, caps, forward)
    }

    pub(super) fn from_table(
        table: PluginV1,
        reader: ResourceReader,
        caps: Vec<OutputCap>,
        forward: Option<Box<dyn Forward>>,
    ) -> Result<Self, PluginError> {
        // SAFETY: `table` is a complete `PluginV1` value on the stack, valid for reads.
        let table = unsafe { checked(&raw const table) }?;
        Self::create(table, reader, caps, forward)
    }

    fn create(
        table: PluginV1,
        reader: ResourceReader,
        caps: Vec<OutputCap>,
        forward: Option<Box<dyn Forward>>,
    ) -> Result<Self, PluginError> {
        let mut host = Box::new((
            HostV1 {
                abi: ABI_MAJOR,
                size: HOST_BYTES,
                context: std::ptr::null_mut(),
                emit,
                resource,
                fail,
                log,
                resource_path,
            },
            Mutex::new(State {
                collected: Collected::default(),
                caps,
                reader,
                log: LogBudget::default(),
                forward,
            }),
        ));
        host.0.context = (&raw const host.1).cast_mut().cast();
        // SAFETY: the host table outlives the instance, which `Drop` destroys first.
        let instance = unsafe { (table.create)(&raw const host.0) };
        if instance.is_null() {
            return Err(PluginError::new(
                codes::LOAD_FAILED,
                "the plugin could not create an instance",
            ));
        }
        Ok(Self {
            table,
            instance,
            host,
        })
    }

    pub(super) fn state(&self) -> &Mutex<State> {
        &self.host.1
    }

    #[cfg(test)]
    pub(super) fn host_table(&self) -> &HostV1 {
        &self.host.0
    }

    fn start_call(&self) {
        let mut state = self.host.1.lock().unwrap_or_else(PoisonError::into_inner);
        state.reader.start_call(None);
        state.collected = Collected::default();
    }

    pub(super) fn describe(&self) -> Vec<u8> {
        let mut len = 0;
        // SAFETY: `describe` returns static bytes of the length it writes.
        unsafe { borrowed((self.table.describe)(&raw mut len), len) }.to_vec()
    }

    pub(super) fn begin(&mut self, context: &[u8]) -> i32 {
        self.start_call();
        // SAFETY: a live instance; the context is borrowed for the call.
        unsafe { (self.table.begin)(self.instance, context.as_ptr(), context.len()) }
    }

    pub(super) fn pass(&mut self, pass: u32, direction: u32) -> i32 {
        self.start_call();
        // SAFETY: a live instance.
        unsafe { (self.table.pass)(self.instance, pass, direction) }
    }

    pub(super) fn video(
        &mut self,
        time: i64,
        (width, height, format): (u32, u32, u32),
        data: &[u8],
    ) -> i32 {
        self.start_call();
        // SAFETY: a live instance; the pixels are borrowed for the call.
        unsafe {
            (self.table.video)(
                self.instance,
                time,
                width,
                height,
                format,
                data.as_ptr(),
                data.len(),
            )
        }
    }

    pub(super) fn audio(&mut self, block: &AudioBlock, samples: &[f32]) -> i32 {
        let AudioBlock {
            start,
            start_sample,
            frames,
            rate,
            channels,
        } = *block;
        self.start_call();
        // SAFETY: a live instance; the samples are borrowed for the call.
        unsafe {
            (self.table.audio)(
                self.instance,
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

    pub(super) fn end(&mut self) -> i32 {
        self.start_call();
        // SAFETY: a live instance.
        unsafe { (self.table.end)(self.instance) }
    }
}

impl NativeTransport {
    pub(super) const fn new(instance: NativeInstance) -> Self {
        Self(instance)
    }

    fn outcome(&self, status: i32) -> Call {
        let mut state = self
            .0
            .state()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(failure) = state.reader.take_failure() {
            state.collected = Collected::default();
            return Err(failure.into_call_error());
        }
        state.collected.outcome(status)
    }
}

impl Transport for NativeTransport {
    fn describe(&mut self) -> Result<String, PluginError> {
        String::from_utf8(self.0.describe()).map_err(|_| {
            PluginError::new(codes::DESCRIPTOR_MISMATCH, "the descriptor is not UTF-8")
        })
    }

    fn begin(&mut self, context: &[u8]) -> Call {
        let status = self.0.begin(context);
        self.outcome(status)
    }

    fn pass(&mut self, pass: u32, direction: u32) -> Call {
        let status = self.0.pass(pass, direction);
        self.outcome(status)
    }

    fn video(&mut self, time: i64, width: u32, height: u32, format: u32, data: &[u8]) -> Call {
        let status = self.0.video(time, (width, height, format), data);
        self.outcome(status)
    }

    fn audio(&mut self, block: &AudioInput) -> Call {
        let status = self.0.audio(
            &AudioBlock {
                start: block.start.ticks(),
                start_sample: block.start_sample,
                frames: block.frames,
                rate: block.rate,
                channels: block.channels,
            },
            &block.samples,
        );
        self.outcome(status)
    }

    fn end(&mut self) -> Call {
        let status = self.0.end();
        self.outcome(status)
    }

    fn supplied(&self) -> Vec<SuppliedFile> {
        self.0
            .state()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reader
            .supplied()
    }
}

impl Drop for NativeInstance {
    fn drop(&mut self) {
        // SAFETY: the instance is live and destroyed once; the library stays loaded.
        unsafe { (self.table.destroy)(self.instance) };
    }
}

#[cfg(test)]
mod load_tests {
    use super::load_failure;
    use std::path::Path;

    #[test]
    fn a_load_failure_under_library_validation_names_the_entitlements_and_keeps_the_error() {
        let path = Path::new("/cache/native/plugin.dylib");
        let error = "code signature not valid for use in process";
        assert_eq!(
            load_failure(path, &error, false),
            "/cache/native/plugin.dylib: code signature not valid for use in process"
        );
        let validated = load_failure(path, &error, true);
        assert!(
            validated.starts_with(
                "/cache/native/plugin.dylib: code signature not valid for use in process; "
            ),
            "{validated}"
        );
        assert!(
            validated.contains("release/macos/disable-library-validation.entitlements"),
            "{validated}"
        );
    }

    #[test]
    fn a_test_process_is_not_library_validated() {
        assert!(!alpha2_os::library_validation_enforced());
    }
}
