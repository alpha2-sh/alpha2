//! Runs wasm plugins as core modules in wasmtime with only the `alpha2` imports. A module has one
//! capped 32-bit memory and one element bound for all its tables. Each call ends at its wall-clock
//! deadline or a cancel, checked at every epoch deadline, and NaNs are canonicalized so results do
//! not depend on the CPU.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use alpha2_engine::extract::{
    AudioInput, ExtractorError, MAX_MANIFEST_BYTES, MAX_TABLE_ELEMENTS, allowed_wasm_features,
    check_plugin_module,
};
use alpha2_media::CancelToken;
use alpha2_model::SuppliedFile;
use alpha2_plugin_abi::wasm as names;
use wasmtime::{
    Caller, Config, Engine, Instance, Linker, Memory, Module, ResourceLimiter, Store, Trap,
    TypedFunc, UpdateDeadline,
};

use super::module_cache::{ModuleFile, Storing};
use super::resources::ResourceReader;
use super::{
    Call, Collected, CompileLimits, Isolation, LogBudget, MAX_FAIL_BYTES, MAX_LOG_BYTES,
    MAX_MEMORY_BYTES, OutputCap, PluginError, Policy, Transport, WorkerCommand, bounded_text,
    codes,
};

/// How often the engine's epoch advances.
const EPOCH_TICK: Duration = Duration::from_millis(10);
/// Epoch ticks between two checks of a running call's deadline and cancel, 50 ms.
const CHECK_TICKS: u64 = 5;
const KEPT_MODULES: usize = 8;
const PARALLEL_COMPILE_MEMORY_BYTES: u64 = 1 << 30;
const CANCEL_POLL: Duration = Duration::from_millis(50);

struct RunningCalls {
    count: Mutex<usize>,
    begun: Condvar,
}

static RUNNING_CALLS: RunningCalls = RunningCalls {
    count: Mutex::new(0),
    begun: Condvar::new(),
};

impl RunningCalls {
    fn wait_for_one(&self) {
        drop(
            self.begun
                .wait_while(locked(&self.count), |count| *count == 0)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

#[must_use]
struct EpochTicks;

impl EpochTicks {
    fn while_running() -> Self {
        *locked(&RUNNING_CALLS.count) += 1;
        RUNNING_CALLS.begun.notify_one();
        Self
    }
}

impl Drop for EpochTicks {
    fn drop(&mut self) {
        *locked(&RUNNING_CALLS.count) -= 1;
    }
}

fn config() -> Config {
    let mut config = Config::new();
    let allowed = allowed_wasm_features();
    config
        .epoch_interruption(true)
        .cranelift_nan_canonicalization(true)
        .wasm_features(allowed, true)
        .wasm_features(!allowed, false);
    config
}

pub(super) fn machine_code(module: &[u8], memory_bytes: u64) -> Result<Vec<u8>, PluginError> {
    let failed = |why: String| PluginError::new(codes::LOAD_FAILED, format!("wasmtime: {why}"));
    let mut config = config();
    config.parallel_compilation(memory_bytes >= PARALLEL_COMPILE_MEMORY_BYTES);
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        Engine::new(&config).and_then(|engine| engine.precompile_module(module))
    }))
    .map_err(|_| panicked())?
    .map_err(|error| failed(error.to_string()))
}

fn panicked() -> PluginError {
    PluginError::new(
        codes::LOAD_FAILED,
        "wasmtime panicked while it compiled the module",
    )
}

pub(super) fn engine() -> Result<&'static Engine, PluginError> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let mut config = config();
            config.parallel_compilation(cfg!(not(any(target_os = "ios", target_os = "android"))));
            // Apps on iOS may not generate code at run time; the interpreter runs the module.
            #[cfg(target_os = "ios")]
            config
                .target("pulley64")
                .map_err(|error| error.to_string())?;
            let engine = Engine::new(&config).map_err(|error| error.to_string())?;
            let ticking = engine.weak();
            std::thread::Builder::new()
                .name("alpha2-plugin-epoch".to_owned())
                .spawn(move || {
                    loop {
                        RUNNING_CALLS.wait_for_one();
                        let Some(engine) = ticking.upgrade() else {
                            return;
                        };
                        engine.increment_epoch();
                        drop(engine);
                        #[cfg(test)]
                        test_hooks::ticked();
                        std::thread::sleep(EPOCH_TICK);
                    }
                })
                .map_err(|error| error.to_string())?;
            Ok(engine)
        })
        .as_ref()
        .map_err(|error| PluginError::new(codes::LOAD_FAILED, format!("wasmtime: {error}")))
}

/// # Errors
/// `PLUGIN_UNSUPPORTED_FEATURE` for a module that uses a refused feature or imports anything but
/// the `alpha2` host functions; `PLUGIN_LOAD_FAILED` for one that is not a valid module;
/// `PLUGIN_LIMIT` for tables that start past the element bound.
pub(super) fn check_module(module: &[u8]) -> Result<(), PluginError> {
    check_plugin_module(module).map_err(|error| PluginError::new(error.code(), error.message()))
}

type Compiled = Result<Module, PluginError>;

enum Compiler {
    InProcess,
    Worker(WorkerCommand, CompileLimits),
}

struct CompileSlot {
    outcome: Mutex<Option<Compiled>>,
    told: Condvar,
    abandoned: CancelToken,
    ends_when_abandoned: bool,
}

impl CompileSlot {
    fn new(compiler: &Compiler) -> Self {
        Self {
            outcome: Mutex::new(None),
            told: Condvar::new(),
            abandoned: CancelToken::default(),
            ends_when_abandoned: matches!(compiler, Compiler::Worker(..)),
        }
    }

    fn tell(&self, outcome: Compiled) {
        *locked(&self.outcome) = Some(outcome);
        self.told.notify_all();
    }

    fn wait(&self, cancel: &CancelToken) -> Compiled {
        let mut outcome = locked(&self.outcome);
        loop {
            if cancel.is_cancelled() {
                return Err(PluginError::new(
                    super::CANCELLED,
                    "the plugin load was cancelled",
                ));
            }
            if let Some(outcome) = &*outcome {
                return outcome.clone();
            }
            outcome = self
                .told
                .wait_timeout(outcome, CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

enum Kept {
    Running {
        slot: Arc<CompileSlot>,
        waiters: usize,
    },
    Ready(Module),
}

impl Kept {
    fn is_run(&self, run: &Arc<CompileSlot>) -> bool {
        matches!(self, Self::Running { slot, .. } if Arc::ptr_eq(slot, run))
    }
}

static MODULES: Mutex<Vec<(String, Kept)>> = Mutex::new(Vec::new());

struct Waiter(Arc<CompileSlot>);

impl Drop for Waiter {
    fn drop(&mut self) {
        let mut modules = locked(&MODULES);
        let Some(at) = modules.iter().position(|(_, kept)| kept.is_run(&self.0)) else {
            return;
        };
        if let Kept::Running { waiters, .. } = &mut modules[at].1 {
            *waiters -= 1;
            if *waiters == 0 && self.0.ends_when_abandoned {
                modules.remove(at);
                self.0.abandoned.cancel();
            }
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn compile(
    sha256: &str,
    bytes: &[u8],
    compiler: &Compiler,
    cancel: &CancelToken,
) -> Result<(Module, Option<Vec<u8>>), PluginError> {
    #[cfg(test)]
    test_hooks::compiling(sha256);
    #[cfg(not(test))]
    let _ = sha256;
    let failed =
        |error: wasmtime::Error| PluginError::new(codes::LOAD_FAILED, format!("wasmtime: {error}"));
    match compiler {
        Compiler::InProcess => {
            let module = Module::new(engine()?, bytes).map_err(failed)?;
            Ok((module, None))
        }
        Compiler::Worker(command, limits) => {
            let machine_code = super::compile::in_worker(command, bytes, *limits, cancel)?;
            let module =
                super::module_cache::deserialize(engine()?, &machine_code).map_err(failed)?;
            Ok((module, Some(machine_code)))
        }
    }
}

fn keep(sha256: &str, slot: &Arc<CompileSlot>, outcome: &Compiled) {
    let mut modules = locked(&MODULES);
    modules.retain(|(_, kept)| !kept.is_run(slot));
    if let Ok(module) = outcome
        && modules.iter().all(|(hash, _)| hash != sha256)
    {
        let ready = |kept: &(String, Kept)| matches!(kept.1, Kept::Ready(_));
        if modules.iter().filter(|kept| ready(kept)).count() >= KEPT_MODULES
            && let Some(oldest) = modules.iter().position(ready)
        {
            modules.remove(oldest);
        }
        modules.push((sha256.to_owned(), Kept::Ready(module.clone())));
    }
}

fn start_compile(
    sha256: &str,
    bytes: &[u8],
    cache: Option<&Path>,
    compiler: Compiler,
) -> Result<Arc<CompileSlot>, PluginError> {
    let file = match cache {
        Some(directory) => Some(ModuleFile::new(directory, engine()?, sha256)),
        None => None,
    };
    let slot = Arc::new(CompileSlot::new(&compiler));
    let (told, sha256, bytes) = (Arc::clone(&slot), sha256.to_owned(), bytes.to_vec());
    std::thread::Builder::new()
        .name("alpha2-plugin-compile".to_owned())
        .spawn(move || {
            let stored = file.as_ref().zip(engine().ok()).and_then(|(file, engine)| {
                std::panic::catch_unwind(AssertUnwindSafe(|| {
                    #[cfg(test)]
                    test_hooks::loading(&sha256);
                    file.load(engine)
                }))
                .unwrap_or_default()
            });
            let to_store = file.filter(|_| stored.is_none());
            let made = stored.map_or_else(
                || {
                    std::panic::catch_unwind(AssertUnwindSafe(|| {
                        compile(&sha256, &bytes, &compiler, &told.abandoned)
                    }))
                    .unwrap_or_else(|_| Err(panicked()))
                },
                |module| Ok((module, None)),
            );
            let outcome = made
                .as_ref()
                .map(|(module, _)| module.clone())
                .map_err(Clone::clone);
            keep(&sha256, &told, &outcome);
            let to_store = to_store.zip(made.ok());
            let _storing = to_store.as_ref().map(|_| Storing::begin());
            told.tell(outcome);
            if let Some((file, (module, machine_code))) = to_store {
                match machine_code {
                    Some(machine_code) => file.store_machine_code(&machine_code),
                    None => file.store(&module),
                }
            }
        })
        .map_err(|error| {
            PluginError::new(codes::LOAD_FAILED, format!("the compile thread: {error}"))
        })?;
    Ok(slot)
}

fn compiled(
    sha256: &str,
    bytes: &[u8],
    cache: Option<&Path>,
    compiler: Compiler,
    cancel: &CancelToken,
) -> Compiled {
    let waiter = {
        let mut modules = locked(&MODULES);
        if let Some(at) = modules.iter().position(|(hash, _)| hash == sha256) {
            let mut kept = modules.remove(at);
            let running = match &mut kept.1 {
                Kept::Running { slot, waiters } => {
                    *waiters += 1;
                    Ok(Waiter(Arc::clone(slot)))
                }
                Kept::Ready(module) => Err(module.clone()),
            };
            modules.push(kept);
            match running {
                Ok(waiter) => waiter,
                Err(module) => return Ok(module),
            }
        } else {
            let slot = start_compile(sha256, bytes, cache, compiler)?;
            let running = Kept::Running {
                slot: Arc::clone(&slot),
                waiters: 1,
            };
            modules.push((sha256.to_owned(), running));
            Waiter(slot)
        }
    };
    waiter.0.wait(cancel)
}

#[cfg(test)]
pub(super) mod test_hooks {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};

    static HELD: Mutex<Option<HashMap<String, Receiver<()>>>> = Mutex::new(None);
    static TICKS: AtomicU64 = AtomicU64::new(0);
    static COMPILES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static PANICS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static WORKERS: Mutex<Vec<(String, u32)>> = Mutex::new(Vec::new());

    pub(in super::super) fn compiling_in(module: &[u8], pid: Option<u32>) {
        let sha256 = super::super::sha256_hex(module);
        super::locked(&WORKERS).extend(pid.map(|pid| (sha256, pid)));
    }

    pub(in super::super) fn compile_workers(sha256: &str) -> Vec<u32> {
        super::locked(&WORKERS)
            .iter()
            .filter(|(hash, _)| hash == sha256)
            .map(|(_, pid)| *pid)
            .collect()
    }

    pub(in super::super) fn waiting(sha256: &str) -> usize {
        super::locked(&super::MODULES)
            .iter()
            .find(|(hash, _)| hash == sha256)
            .map_or(0, |(_, kept)| match kept {
                super::Kept::Running { waiters, .. } => *waiters,
                super::Kept::Ready(_) => 0,
            })
    }

    pub(in super::super) fn hold_next_compile_until_dropped(sha256: &str) -> Sender<()> {
        let (release, held) = channel();
        super::locked(&HELD)
            .get_or_insert_default()
            .insert(sha256.to_owned(), held);
        release
    }

    pub(super) fn ticked() {
        TICKS.fetch_add(1, Ordering::SeqCst);
    }

    pub(in super::super) fn ticks() -> u64 {
        TICKS.load(Ordering::SeqCst)
    }

    pub(in super::super) fn compiles(sha256: &str) -> usize {
        super::locked(&COMPILES)
            .iter()
            .filter(|hash| *hash == sha256)
            .count()
    }

    pub(in super::super) fn forget(sha256: &str) {
        super::locked(&super::MODULES).retain(|(hash, _)| hash != sha256);
    }

    pub(in super::super) fn panic_in_loads_of(sha256: &str) {
        super::locked(&PANICS).push(sha256.to_owned());
    }

    pub(super) fn loading(sha256: &str) {
        let panics = super::locked(&PANICS).iter().any(|hash| hash == sha256);
        assert!(!panics, "injected into the load");
    }

    pub(super) fn compiling(sha256: &str) {
        super::locked(&COMPILES).push(sha256.to_owned());
        let held = super::locked(&HELD)
            .as_mut()
            .and_then(|held| held.remove(sha256));
        if let Some(held) = held {
            let _ = held.recv();
        }
    }
}

/// Which limit refused a memory or table the module asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Memory,
    Tables,
}

struct Limiter {
    memory_bytes: usize,
    /// Elements of all the instance's tables.
    table_elements: usize,
    /// Set by a refusal during the current call.
    hit: Option<Hit>,
}

impl ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let fits = desired <= self.memory_bytes;
        if !fits {
            self.hit = Some(Hit::Memory);
        }
        Ok(fits)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let total =
            (self.table_elements - current.min(self.table_elements)).saturating_add(desired);
        let fits = u64::try_from(total).is_ok_and(|total| total <= MAX_TABLE_ELEMENTS);
        if fits {
            self.table_elements = total;
        } else {
            self.hit = Some(Hit::Tables);
        }
        Ok(fits)
    }

    fn instances(&self) -> usize {
        1
    }

    fn memories(&self) -> usize {
        1
    }
}

struct State {
    limiter: Limiter,
    collected: Collected,
    caps: Vec<OutputCap>,
    reader: ResourceReader,
    log: LogBudget,
    cancel: CancelToken,
    /// When the running call must have returned.
    ends: Instant,
    /// Set when the running call was interrupted by the cancel.
    cancelled: bool,
}

/// Interrupts a call once the cancel is set or its deadline passed, else checks again later.
fn check_call(state: &mut State) -> UpdateDeadline {
    if state.cancel.is_cancelled() {
        state.cancelled = true;
        UpdateDeadline::Interrupt
    } else if Instant::now() >= state.ends {
        UpdateDeadline::Interrupt
    } else {
        UpdateDeadline::Continue(CHECK_TICKS)
    }
}

fn memory(caller: &mut Caller<'_, State>) -> Option<Memory> {
    caller.get_export("memory")?.into_memory()
}

fn span(offset: i32, len: i32) -> Option<std::ops::Range<usize>> {
    let start = usize::try_from(offset).ok()?;
    start
        .checked_add(usize::try_from(len).ok()?)
        .map(|end| start..end)
}

fn read(caller: &mut Caller<'_, State>, offset: i32, len: i32) -> Option<Vec<u8>> {
    let memory = memory(caller)?;
    memory
        .data(&caller)
        .get(span(offset, len)?)
        .map(<[u8]>::to_vec)
}

fn linker() -> Result<Linker<State>, PluginError> {
    let failed = |error: wasmtime::Error| PluginError::new(codes::LOAD_FAILED, error.to_string());
    let mut linker = Linker::new(engine()?);
    linker
        .func_wrap(
            "alpha2",
            "emit",
            |mut caller: Caller<'_, State>, ptr: i32, len: i32| -> wasmtime::Result<i32> {
                if caller.data().collected.refusal.is_some() {
                    return Err(wasmtime::Error::msg(
                        "the plugin emitted after a refused emit",
                    ));
                }
                let Some(memory) = memory(&mut caller) else {
                    caller.data_mut().collected.refusal =
                        Some("the records lie outside the module's memory".to_owned());
                    return Ok(alpha2_plugin_abi::status::FAILED);
                };
                let (data, state) = memory.data_and_store_mut(&mut caller);
                Ok(
                    if let Some(batch) = span(ptr, len).and_then(|range| data.get(range)) {
                        state.collected.emit(batch, &state.caps)
                    } else {
                        state.collected.refusal =
                            Some("the records lie outside the module's memory".to_owned());
                        alpha2_plugin_abi::status::FAILED
                    },
                )
            },
        )
        .map_err(failed)?;
    linker
        .func_wrap(
            "alpha2",
            "resource_size",
            |mut caller: Caller<'_, State>, name: i32, len: i32| {
                let Some(memory) = memory(&mut caller) else {
                    return -1;
                };
                let (data, state) = memory.data_and_store_mut(&mut caller);
                span(name, len)
                    .and_then(|range| data.get(range))
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .and_then(|name| state.reader.size(name))
                    .and_then(|bytes| i64::try_from(bytes).ok())
                    .unwrap_or(-1)
            },
        )
        .map_err(failed)?;
    linker
        .func_wrap(
            "alpha2",
            "resource_read",
            |mut caller: Caller<'_, State>, name: i32, len: i32, dst: i32, dst_len: i32| {
                let max_name_len = caller.data().reader.max_name_len();
                if !usize::try_from(len).is_ok_and(|len| len <= max_name_len) {
                    return 1;
                }
                let Some(name) =
                    read(&mut caller, name, len).and_then(|name| String::from_utf8(name).ok())
                else {
                    return 1;
                };
                let Some(memory) = memory(&mut caller) else {
                    return 1;
                };
                let (data, state) = memory.data_and_store_mut(&mut caller);
                let read = span(dst, dst_len)
                    .and_then(|range| data.get_mut(range))
                    .is_some_and(|target| state.reader.read_into(&name, target));
                i32::from(!read)
            },
        )
        .map_err(failed)?;
    linker
        .func_wrap(
            "alpha2",
            "fail",
            |mut caller: Caller<'_, State>, ptr: i32, len: i32| {
                // One byte past the bound tells a cut message from one of exactly that length.
                let kept = len.min(i32::try_from(MAX_FAIL_BYTES + 1).unwrap_or(i32::MAX));
                if let Some(message) = read(&mut caller, ptr, kept) {
                    caller.data_mut().collected.failure =
                        Some(bounded_text(&message, MAX_FAIL_BYTES));
                }
            },
        )
        .map_err(failed)?;
    linker
        .func_wrap(
            "alpha2",
            "log",
            |mut caller: Caller<'_, State>, _level: i32, ptr: i32, len: i32| {
                let kept = len.min(i32::try_from(MAX_LOG_BYTES + 1).unwrap_or(i32::MAX));
                if let Some(message) = read(&mut caller, ptr, kept) {
                    caller.data_mut().log.log(&message);
                }
            },
        )
        .map_err(failed)?;
    Ok(linker)
}

/// `(start, start_sample, frames, rate, channels, ptr, count) -> status`.
type AudioCall = TypedFunc<(i64, i64, i32, i32, i32, i32, i32), i32>;

struct Exports {
    alloc: TypedFunc<(i32, i32), i32>,
    free: TypedFunc<(i32, i32, i32), ()>,
    describe: TypedFunc<(), i64>,
    begin: TypedFunc<(i32, i32), i32>,
    pass: TypedFunc<(i32, i32), i32>,
    video: TypedFunc<(i64, i32, i32, i32, i32, i32), i32>,
    audio: AudioCall,
    end: TypedFunc<(), i32>,
}

pub(super) struct WasmTransport {
    store: Store<State>,
    memory: Memory,
    exports: Exports,
    deadline: Duration,
    memory_cap: u64,
}

fn to_i32(value: impl TryInto<i32>) -> Result<i32, ExtractorError> {
    value.try_into().map_err(|_| {
        ExtractorError::with_code(
            codes::LIMIT,
            "an argument exceeds the module's 32-bit memory",
        )
    })
}

impl WasmTransport {
    pub(super) fn new(
        id: &str,
        bytes: &[u8],
        sha256: &str,
        reader: ResourceReader,
        caps: Vec<OutputCap>,
        policy: &Policy,
        cancel: CancelToken,
    ) -> Result<Self, PluginError> {
        check_module(bytes)?;
        let compiler = match &policy.isolation {
            Isolation::InProcess => Compiler::InProcess,
            Isolation::Child(command) => Compiler::Worker(command.clone(), policy.compile),
        };
        let module = compiled(
            sha256,
            bytes,
            policy.module_cache.as_deref(),
            compiler,
            &cancel,
        )?;
        let failed = |error: wasmtime::Error| {
            PluginError::new(
                codes::LOAD_FAILED,
                format!("{id} did not instantiate: {error}"),
            )
        };
        let memory_cap = policy.memory_bytes.min(MAX_MEMORY_BYTES);
        let mut store = Store::new(
            engine()?,
            State {
                limiter: Limiter {
                    memory_bytes: usize::try_from(memory_cap).unwrap_or(usize::MAX),
                    table_elements: 0,
                    hit: None,
                },
                collected: Collected::default(),
                caps,
                reader,
                log: LogBudget::default(),
                cancel,
                ends: deadline_from_now(policy.call_deadline),
                cancelled: false,
            },
        );
        store.limiter(|state| &mut state.limiter);
        store.epoch_deadline_callback(|mut state| Ok(check_call(state.data_mut())));
        store.set_epoch_deadline(CHECK_TICKS);
        let _ticks = EpochTicks::while_running();
        let instance: Instance = match linker()?.instantiate(&mut store, &module) {
            Ok(instance) => instance,
            Err(error) => {
                return Err(match store.data().limiter.hit {
                    Some(hit) => PluginError::new(codes::LIMIT, limit_message(hit, memory_cap)),
                    None => failed(error),
                });
            }
        };
        let memory = instance
            .get_memory(&mut store, names::MEMORY)
            .ok_or_else(|| PluginError::new(codes::LOAD_FAILED, "the module exports no memory"))?;
        let abi = instance
            .get_typed_func::<(), i32>(&mut store, names::ABI)
            .map_err(failed)?
            .call(&mut store, ())
            .map_err(failed)?;
        if u32::try_from(abi) != Ok(alpha2_plugin_abi::ABI_MAJOR) {
            return Err(PluginError::new(
                codes::ABI_UNSUPPORTED,
                format!("the module implements alpha2-plugin/{abi}"),
            ));
        }
        macro_rules! export {
            ($name:expr) => {
                instance.get_typed_func(&mut store, $name).map_err(failed)?
            };
        }
        let exports = Exports {
            alloc: export!(names::ALLOC),
            free: export!(names::FREE),
            describe: export!(names::DESCRIBE),
            begin: export!(names::BEGIN),
            pass: export!(names::PASS),
            video: export!(names::VIDEO),
            audio: export!(names::AUDIO),
            end: export!(names::END),
        };
        Ok(Self {
            store,
            memory,
            exports,
            deadline: policy.call_deadline,
            memory_cap,
        })
    }

    /// Why a call failed: a failed resource read, cancelled, a refused emit, past its memory cap
    /// or deadline, or trapped.
    fn failure(&mut self, error: &wasmtime::Error) -> ExtractorError {
        let state = self.store.data_mut();
        let interrupted = matches!(error.downcast_ref::<Trap>(), Some(Trap::Interrupt));
        if let Some(failure) = state.reader.take_failure() {
            state.collected = Collected::default();
            failure.into_call_error()
        } else if interrupted && std::mem::take(&mut state.cancelled) {
            ExtractorError::with_code(super::CANCELLED, "the extraction was cancelled")
        } else if let Some(reason) = std::mem::take(&mut state.collected).refusal {
            ExtractorError::with_code("INVALID_EMIT", reason)
        } else if let Some(hit) = state.limiter.hit.take() {
            ExtractorError::with_code(codes::LIMIT, limit_message(hit, self.memory_cap))
        } else if interrupted {
            ExtractorError::with_code(
                codes::LIMIT,
                format!(
                    "a plugin call ran longer than {} ms",
                    self.deadline.as_millis()
                ),
            )
        } else {
            ExtractorError::with_code(codes::TRAPPED, format!("the plugin trapped: {error:#}"))
        }
    }

    /// Starts a call: a fresh deadline, and no refusal left from an earlier call.
    fn start_call(&mut self) -> EpochTicks {
        self.store.set_epoch_deadline(CHECK_TICKS);
        let state = self.store.data_mut();
        state.ends = deadline_from_now(self.deadline);
        state.cancelled = false;
        state.limiter.hit = None;
        state.reader.start_call(Some((state.ends, self.deadline)));
        EpochTicks::while_running()
    }

    /// Runs `call` and turns its status into the call's outcome.
    fn run(&mut self, call: impl FnOnce(&mut Self) -> wasmtime::Result<i32>) -> Call {
        let _ticks = self.start_call();
        match call(self) {
            Ok(status) => {
                let state = self.store.data_mut();
                if let Some(failure) = state.reader.take_failure() {
                    state.collected = Collected::default();
                    return Err(failure.into_call_error());
                }
                state.collected.outcome(status)
            }
            Err(error) => Err(self.failure(&error)),
        }
    }

    /// Copies `bytes` into memory the module allocates, runs `call` with its offset and frees it.
    fn with_bytes(
        &mut self,
        bytes: &[u8],
        align: i32,
        call: impl FnOnce(&mut Self, i32) -> wasmtime::Result<i32>,
    ) -> Call {
        let len = to_i32(bytes.len())?;
        let _ticks = self.start_call();
        let alloc = self.exports.alloc.clone();
        let offset = match alloc.call(&mut self.store, (len, align)) {
            Ok(0) if len > 0 => {
                let error = wasmtime::Error::msg("the module could not allocate the call's input");
                return Err(self.failure(&error));
            }
            Ok(offset) => offset,
            Err(error) => return Err(self.failure(&error)),
        };
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if let Err(error) = self.memory.write(&mut self.store, start, bytes) {
            return Err(self.failure(&wasmtime::Error::msg(error.to_string())));
        }
        let outcome = self.run(|this| call(this, offset));
        let free = self.exports.free.clone();
        if outcome.is_ok()
            && let Err(error) = free.call(&mut self.store, (offset, len, align))
        {
            return Err(self.failure(&error));
        }
        outcome
    }
}

fn limit_message(hit: Hit, memory_cap: u64) -> String {
    match hit {
        Hit::Memory => format!("the plugin needed more than {memory_cap} bytes of memory"),
        Hit::Tables => {
            format!("the plugin needed more than {MAX_TABLE_ELEMENTS} table elements")
        }
    }
}

/// `deadline` from now; a deadline past what `Instant` holds is taken as about a century.
fn deadline_from_now(deadline: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(deadline)
        .or_else(|| now.checked_add(Duration::from_hours(100 * 365 * 24)))
        .unwrap_or(now)
}

impl Transport for WasmTransport {
    fn describe(&mut self) -> Result<String, PluginError> {
        let failed = |why: String| PluginError::new(codes::DESCRIPTOR_MISMATCH, why);
        let _ticks = self.start_call();
        let describe = self.exports.describe.clone();
        let packed = match describe.call(&mut self.store, ()) {
            Ok(packed) => packed.cast_unsigned(),
            Err(error) => {
                let failure = self.failure(&error);
                let refused = PluginError::new(
                    failure.code.unwrap_or(codes::TRAPPED),
                    format!("describe failed: {}", failure.message),
                );
                return Err(match failure.details {
                    Some(details) => refused.with_details(details),
                    None => refused,
                });
            }
        };
        let start = usize::try_from(packed & 0xffff_ffff).unwrap_or(usize::MAX);
        let len = usize::try_from(packed >> 32).unwrap_or(usize::MAX);
        if len > MAX_MANIFEST_BYTES {
            return Err(PluginError::new(
                codes::LOAD_FAILED,
                format!(
                    "the descriptor is {len} bytes; at most {MAX_MANIFEST_BYTES} bytes are allowed"
                ),
            ));
        }
        let bytes = start
            .checked_add(len)
            .and_then(|end| self.memory.data(&self.store).get(start..end))
            .ok_or_else(|| failed("the descriptor lies outside the module's memory".to_owned()))?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| failed("the descriptor is not UTF-8".to_owned()))
    }

    fn begin(&mut self, context: &[u8]) -> Call {
        let len = to_i32(context.len())?;
        self.with_bytes(context, 1, |this, offset| {
            let begin = this.exports.begin.clone();
            begin.call(&mut this.store, (offset, len))
        })
    }

    fn pass(&mut self, pass: u32, direction: u32) -> Call {
        let (pass, direction) = (pass.cast_signed(), direction.cast_signed());
        self.run(|this| {
            let call = this.exports.pass.clone();
            call.call(&mut this.store, (pass, direction))
        })
    }

    fn video(&mut self, time: i64, width: u32, height: u32, format: u32, data: &[u8]) -> Call {
        let len = to_i32(data.len())?;
        let (width, height, format) = (to_i32(width)?, to_i32(height)?, to_i32(format)?);
        self.with_bytes(data, 1, |this, offset| {
            let video = this.exports.video.clone();
            video.call(&mut this.store, (time, width, height, format, offset, len))
        })
    }

    fn audio(&mut self, block: &AudioInput) -> Call {
        let count = to_i32(block.samples.len())?;
        let (frames, rate, channels) = (
            to_i32(block.frames)?,
            to_i32(block.rate)?,
            to_i32(block.channels)?,
        );
        let bytes = block
            .samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect::<Vec<_>>();
        let (start, start_sample) = (block.start.ticks(), block.start_sample);
        self.with_bytes(&bytes, 4, |this, offset| {
            let audio = this.exports.audio.clone();
            audio.call(
                &mut this.store,
                (start, start_sample, frames, rate, channels, offset, count),
            )
        })
    }

    fn end(&mut self) -> Call {
        self.run(|this| {
            let end = this.exports.end.clone();
            end.call(&mut this.store, ())
        })
    }

    fn supplied(&self) -> Vec<SuppliedFile> {
        self.store.data().reader.supplied()
    }
}
