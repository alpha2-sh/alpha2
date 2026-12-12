use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::mem::offset_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use alpha2_plugin_abi::records::{Record, decode};
use alpha2_plugin_abi::{
    ABI_MAJOR, HOST_V1_BASE_BYTES, HostV1, PluginV1, direction, log_level, status, video_format,
};
use serde_json::{Map, Value, json};

use crate::emitter::Emitter;
use crate::native::{host_table, table};
use crate::{
    AdapterClass, Audio, AudioContext, Context, DeviceChoice, Direction, Error, Extractor, Frame,
    GpuBackend, GpuHints, GpuPreference, GpuWorkload, Host, NumberParam, PassSpec, Range, Rate,
    SlotShape, SuppliedFile, SuppliedSlot, VideoContext, VideoFormat,
};

const FIVE_OUTPUTS_DESCRIPTOR: &str = r#"{
    "id": "alpha2.test.sdk",
    "version": 1,
    "outputs": [
        { "name": "points_out", "kind": "points" },
        { "name": "scalars_out", "kind": "scalars" },
        { "name": "similarity_out", "kind": "similarity" },
        { "name": "words_out", "kind": "words" },
        { "name": "intervals_out", "kind": "intervals" }
    ]
}"#;

const MINIMAL_CONTEXT: &str = r#"{
    "range": { "start": 0, "end": 120000 },
    "passes": [{ "start": 0, "direction": "forward" }],
    "from": "source"
}"#;

#[derive(Default)]
struct MockHostState {
    batches: Vec<Vec<u8>>,
    emit_status: i32,
    failures: Vec<String>,
    logs: Vec<(u32, String)>,
    resources: HashMap<String, Vec<u8>>,
    resource_paths: HashMap<String, Vec<u8>>,
}

struct MockHostSlot {
    table: HostV1,
    state: RefCell<MockHostState>,
}

struct MockHost {
    slot: *mut MockHostSlot,
}

unsafe fn raw_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        // SAFETY: caller provides `len` initialized bytes at `ptr` for the duration of the call.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

unsafe fn mock_state<'a>(context: *mut c_void) -> &'a RefCell<MockHostState> {
    // SAFETY: `context` points to the `RefCell<MockHostState>` owned by `MockHost`.
    unsafe { &*context.cast::<RefCell<MockHostState>>() }
}

unsafe extern "C" fn mock_emit(context: *mut c_void, records: *const u8, len: usize) -> i32 {
    // SAFETY: `context` and `(records, len)` follow the `HostV1::emit` contract.
    let (state, bytes) = unsafe { (mock_state(context), raw_bytes(records, len)) };
    let mut state = state.borrow_mut();
    state.batches.push(bytes.to_vec());
    state.emit_status
}

unsafe extern "C" fn mock_resource(
    context: *mut c_void,
    name: *const u8,
    name_len: usize,
    len: *mut usize,
) -> *const u8 {
    // SAFETY: `context` and `(name, name_len)` follow the `HostV1::resource` contract.
    let (state, name) = unsafe { (mock_state(context), raw_bytes(name, name_len)) };
    let state = state.borrow();
    let Some(bytes) = std::str::from_utf8(name)
        .ok()
        .and_then(|key| state.resources.get(key))
    else {
        return std::ptr::null();
    };
    // SAFETY: `len` is a writable pointer provided by the plugin SDK.
    unsafe { len.write(bytes.len()) };
    bytes.as_ptr()
}

unsafe extern "C" fn mock_resource_path(
    context: *mut c_void,
    name: *const u8,
    name_len: usize,
    len: *mut usize,
) -> *const u8 {
    // SAFETY: `context` and `(name, name_len)` follow the `HostV1::resource_path` contract.
    let (state, name) = unsafe { (mock_state(context), raw_bytes(name, name_len)) };
    let state = state.borrow();
    let Some(bytes) = std::str::from_utf8(name)
        .ok()
        .and_then(|key| state.resource_paths.get(key))
    else {
        return std::ptr::null();
    };
    // SAFETY: `len` is a writable pointer provided by the plugin SDK.
    unsafe { len.write(bytes.len()) };
    bytes.as_ptr()
}

unsafe extern "C" fn mock_fail(context: *mut c_void, message: *const u8, len: usize) {
    // SAFETY: `context` and `(message, len)` follow the `HostV1::fail` contract.
    let (state, message) = unsafe { (mock_state(context), raw_bytes(message, len)) };
    state
        .borrow_mut()
        .failures
        .push(String::from_utf8_lossy(message).into_owned());
}

unsafe extern "C" fn mock_log(context: *mut c_void, level: u32, message: *const u8, len: usize) {
    // SAFETY: `context` and `(message, len)` follow the `HostV1::log` contract.
    let (state, message) = unsafe { (mock_state(context), raw_bytes(message, len)) };
    state
        .borrow_mut()
        .logs
        .push((level, String::from_utf8_lossy(message).into_owned()));
}

impl MockHost {
    fn new(size: u32) -> Self {
        let slot = Box::into_raw(Box::new(MockHostSlot {
            table: HostV1 {
                abi: ABI_MAJOR,
                size,
                context: std::ptr::null_mut(),
                emit: mock_emit,
                resource: mock_resource,
                fail: mock_fail,
                log: mock_log,
                resource_path: mock_resource_path,
            },
            state: RefCell::new(MockHostState {
                emit_status: status::OK,
                ..MockHostState::default()
            }),
        }));
        // SAFETY: `slot` is a newly allocated `MockHostSlot` with no active references.
        unsafe {
            (*slot).table.context = (&raw mut (*slot).state).cast();
        }
        Self { slot }
    }

    fn full() -> Self {
        Self::new(u32::try_from(size_of::<HostV1>()).expect("HostV1 size fits u32"))
    }

    fn ptr(&self) -> *const HostV1 {
        // SAFETY: `slot` stays live for `Self`'s lifetime.
        unsafe { &raw const (*self.slot).table }
    }

    fn context_ptr(&self) -> *mut c_void {
        // SAFETY: `slot` stays live for `Self`'s lifetime.
        unsafe { (*self.slot).table.context }
    }

    fn state(&self) -> std::cell::Ref<'_, MockHostState> {
        // SAFETY: `slot` stays live for `Self`'s lifetime.
        unsafe { &(*self.slot).state }.borrow()
    }

    fn state_mut(&self) -> std::cell::RefMut<'_, MockHostState> {
        // SAFETY: `slot` stays live for `Self`'s lifetime.
        unsafe { &(*self.slot).state }.borrow_mut()
    }
}

impl Drop for MockHost {
    fn drop(&mut self) {
        // SAFETY: `slot` came from `Box::into_raw` and outlives every test instance.
        unsafe { drop(Box::from_raw(self.slot)) };
    }
}

struct DefaultExtractor;

impl Extractor for DefaultExtractor {
    const DESCRIPTOR: &'static str = FIVE_OUTPUTS_DESCRIPTOR;

    fn begin(_context: &Context, _host: &Host) -> Result<Self, Error> {
        Ok(Self)
    }
}

struct BadDescriptorExtractor;

impl Extractor for BadDescriptorExtractor {
    const DESCRIPTOR: &'static str = "{not json";

    fn begin(_context: &Context, _host: &Host) -> Result<Self, Error> {
        Ok(Self)
    }
}

struct ProbeExtractor {
    mode: String,
    video_calls: usize,
    audio_calls: usize,
    passes: Vec<(u32, Direction)>,
    drop_panic: bool,
}

static DROPS: AtomicUsize = AtomicUsize::new(0);

impl Drop for ProbeExtractor {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Ordering::Relaxed);
        assert!(!self.drop_panic, "drop panic");
    }
}

impl Extractor for ProbeExtractor {
    const DESCRIPTOR: &'static str = FIVE_OUTPUTS_DESCRIPTOR;

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        let mode = context
            .params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_owned();
        if mode == "fail_begin" {
            return Err("begin refused".into());
        }
        assert!(mode != "panic_begin", "begin panic");
        host.log(log_level::DEBUG, "begin-debug");
        host.log(log_level::INFO, "begin-info");
        if let Some(name) = context.params.get("read_resource").and_then(Value::as_str) {
            let text = host.resource(name).map_or_else(
                || "missing".to_owned(),
                |b| String::from_utf8_lossy(&b).into_owned(),
            );
            host.log(log_level::WARN, &format!("res:{text}"));
        }
        if let Some(names) = context.params.get("read_paths").and_then(Value::as_array) {
            for name in names.iter().filter_map(Value::as_str) {
                let text = host
                    .resource_path(name)
                    .map_or_else(|| "none".to_owned(), |p| p.display().to_string());
                host.log(log_level::INFO, &format!("path:{name}={text}"));
            }
        }
        Ok(Self {
            drop_panic: mode == "panic_drop",
            mode,
            video_calls: 0,
            audio_calls: 0,
            passes: Vec::new(),
        })
    }

    fn pass(&mut self, pass: u32, direction: Direction) -> Result<(), Error> {
        assert!(self.mode != "panic_pass", "pass panic");
        if self.mode == "fail_pass" {
            return Err("pass refused".into());
        }
        self.passes.push((pass, direction));
        Ok(())
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        self.video_calls += 1;
        assert!(self.mode != "panic_video", "video panic");
        if self.mode == "fail_after_emit" {
            out.sample("points_out", frame.time, &[Some(1.0)]);
            return Err("video refused".into());
        }
        if self.mode == "unknown_then_ok" && self.video_calls == 1 {
            out.sample("points_out", frame.time, &[Some(1.0)]);
            out.sample("no_such_output", frame.time, &[Some(2.0)]);
            out.sample("also_missing", frame.time, &[Some(3.0)]);
            return Ok(());
        }
        if self.mode == "silent" {
            return Ok(());
        }
        let format_tag = match frame.format {
            VideoFormat::Rgba8 => 0.0,
            VideoFormat::Luma8 => 1.0,
        };
        #[expect(
            clippy::cast_precision_loss,
            reason = "small test frame dimensions fit f32"
        )]
        let len = frame.data.len() as f32;
        out.sample(
            "points_out",
            frame.time,
            &[Some(format_tag), None, Some(len)],
        );
        out.sample("scalars_out", frame.time, &[Some(0.5)]);
        out.sample(
            "similarity_out",
            frame.time,
            &[Some(1.0), Some(-1.0), Some(0.0), Some(1.0)],
        );
        Ok(())
    }

    fn audio(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        self.audio_calls += 1;
        assert!(self.mode != "panic_audio", "audio panic");
        let first = block.samples.first().copied();
        out.sample(
            "scalars_out",
            block.start,
            &[
                first,
                Some(f32::from(u16::try_from(block.frames).unwrap_or(0))),
            ],
        );
        Ok(())
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        assert!(self.mode != "panic_end", "end panic");
        if self.mode == "silent" {
            return Ok(());
        }
        out.word("words_out", 0, 100, "hello", Some("alice"));
        out.word("words_out", 100, 200, "world", None);
        out.interval("intervals_out", 0, 500, Some("speech"), Some(0.9));
        out.interval("intervals_out", 500, 900, None, None);
        Ok(())
    }
}

fn context_with_params(params: &Value) -> String {
    json!({
        "range": { "start": 0, "end": 120_000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "source",
        "params": params,
    })
    .to_string()
}

#[test]
fn error_conversions_and_display() {
    let from_str = Error::from("bad input");
    let from_string = Error::from(String::from("bad input"));
    assert_eq!(from_str, from_string);
    assert_eq!(from_str.to_string(), "bad input");
}

#[test]
fn number_param_defaults_bounds_and_rejections() {
    let param = NumberParam {
        key: "threshold",
        default: 0.5,
        min: 0.0,
        max: 1.0,
    };
    assert_eq!(param.value(None), Ok(0.5));
    assert_eq!(param.value(Some(&json!(0.0))), Ok(0.0));
    assert_eq!(param.value(Some(&json!(1.0))), Ok(1.0));
    assert_eq!(param.value(Some(&json!(0.25))), Ok(0.25));
    for bad in [
        json!(-0.01),
        json!(1.01),
        json!("0.5"),
        json!(true),
        json!(null),
    ] {
        assert_eq!(
            param.value(Some(&bad)),
            Err(Error::from("params.threshold must be a number from 0 to 1"))
        );
    }
}

#[test]
fn context_number_params_parses_known_and_rejects_unknown() {
    let spec = [
        NumberParam {
            key: "a",
            default: 1.0,
            min: 0.0,
            max: 10.0,
        },
        NumberParam {
            key: "b",
            default: -2.0,
            min: -5.0,
            max: 5.0,
        },
    ];
    let mut ctx: Context = serde_json::from_str(MINIMAL_CONTEXT).expect("valid context");
    assert_eq!(ctx.number_params("demo", &spec), Ok([1.0, -2.0]));

    ctx.params.insert("a".to_owned(), json!(7.5));
    assert_eq!(ctx.number_params("demo", &spec), Ok([7.5, -2.0]));

    ctx.params.insert("b".to_owned(), json!(9.0));
    assert_eq!(
        ctx.number_params("demo", &spec),
        Err(Error::from("params.b must be a number from -5 to 5"))
    );

    ctx.params.insert("b".to_owned(), json!(3.0));
    ctx.params.insert("extra".to_owned(), json!(1));
    assert_eq!(
        ctx.number_params("demo", &spec),
        Err(Error::from("params.extra is not a param of demo"))
    );
}

#[test]
fn context_deserializes_full_and_minimal_json() {
    let minimal: Context = serde_json::from_str(MINIMAL_CONTEXT).expect("minimal");
    assert_eq!(
        minimal.range,
        Range {
            start: 0,
            end: 120_000
        }
    );
    assert_eq!(
        minimal.passes,
        vec![PassSpec {
            start: 0,
            direction: Direction::Forward,
        }]
    );
    assert_eq!(minimal.from, "source");
    assert_eq!(minimal.video, None);
    assert_eq!(minimal.audio, None);
    assert_eq!(minimal.frame_rate, None);
    assert_eq!(minimal.params, Map::new());
    assert_eq!(minimal.supplied, BTreeMap::new());
    assert_eq!(minimal.gpu, None);

    let full_json = json!({
        "range": { "start": 10, "end": 200 },
        "passes": [
            { "start": 10, "direction": "forward" },
            { "start": 199, "direction": "backward" }
        ],
        "from": "timeline",
        "video": { "size": 640, "format": "rgba8" },
        "audio": { "rate": 48_000, "channels": "mono", "block_frames": 1024 },
        "frame_rate": { "num": 30_000, "den": 1001 },
        "params": { "k": 1 },
        "supplied": {
            "weights": {
                "shape": "file",
                "files": [{ "name": "weights", "bytes": 128 }]
            },
            "bundle": {
                "shape": "directory",
                "files": [
                    { "name": "bundle/a.bin", "bytes": 10 },
                    { "name": "bundle/b.bin", "bytes": 20 }
                ]
            }
        }
    });
    let full: Context = serde_json::from_value(full_json).expect("full");
    assert_eq!(full.passes[1].direction, Direction::Backward);
    assert_eq!(
        full.video,
        Some(VideoContext {
            size: 640,
            format: "rgba8".to_owned(),
        })
    );
    assert_eq!(
        full.audio,
        Some(AudioContext {
            rate: 48_000,
            channels: "mono".to_owned(),
            block_frames: 1024,
        })
    );
    assert_eq!(
        full.frame_rate,
        Some(Rate {
            num: 30_000,
            den: 1001
        })
    );
    assert_eq!(
        full.supplied.get("weights"),
        Some(&SuppliedSlot {
            shape: SlotShape::File,
            files: vec![SuppliedFile {
                name: "weights".to_owned(),
                bytes: 128,
            }],
        })
    );
    assert_eq!(
        full.supplied
            .get("bundle")
            .map(|slot| (slot.shape, slot.files.len())),
        Some((SlotShape::Directory, 2))
    );
    assert_eq!(full.gpu, None);
}

#[test]
fn context_deserializes_gpu_absent_null_and_present() {
    let absent: Context = serde_json::from_str(MINIMAL_CONTEXT).expect("absent");
    assert_eq!(absent.gpu, None);

    let null_json = json!({
        "range": { "start": 0, "end": 120_000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "source",
        "gpu": null
    });
    let with_null: Context = serde_json::from_value(null_json).expect("null");
    assert_eq!(with_null.gpu, None);

    let present_json = json!({
        "range": { "start": 0, "end": 120_000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "source",
        "gpu": {
            "allowed": true,
            "preference": "auto",
            "adapter_class": "apple_unified",
            "backend": "metal"
        }
    });
    let with_gpu: Context = serde_json::from_value(present_json).expect("present");
    assert_eq!(
        with_gpu.gpu,
        Some(GpuHints {
            allowed: true,
            preference: GpuPreference::Auto,
            adapter_class: AdapterClass::AppleUnified,
            backend: GpuBackend::Metal,
        })
    );
}

#[test]
fn gpu_hint_defaults_and_serde_round_trip() {
    assert_eq!(GpuPreference::default(), GpuPreference::Auto);
    assert_eq!(AdapterClass::default(), AdapterClass::None);
    assert_eq!(GpuBackend::default(), GpuBackend::None);
    assert_eq!(
        GpuHints::default(),
        GpuHints {
            allowed: false,
            preference: GpuPreference::Cpu,
            adapter_class: AdapterClass::None,
            backend: GpuBackend::None,
        }
    );

    for (pref, wire) in [
        (GpuPreference::Auto, "auto"),
        (GpuPreference::Gpu, "gpu"),
        (GpuPreference::Cpu, "cpu"),
    ] {
        assert_eq!(serde_json::to_value(pref).expect("serialize"), json!(wire));
        assert_eq!(
            serde_json::from_value::<GpuPreference>(json!(wire)).expect("deserialize"),
            pref
        );
    }
    for (class, wire) in [
        (AdapterClass::Discrete, "discrete"),
        (AdapterClass::AppleUnified, "apple_unified"),
        (AdapterClass::Integrated, "integrated"),
        (AdapterClass::Mobile, "mobile"),
        (AdapterClass::None, "none"),
    ] {
        assert_eq!(serde_json::to_value(class).expect("serialize"), json!(wire));
        assert_eq!(
            serde_json::from_value::<AdapterClass>(json!(wire)).expect("deserialize"),
            class
        );
    }
    for (backend, wire) in [
        (GpuBackend::Vulkan, "vulkan"),
        (GpuBackend::Metal, "metal"),
        (GpuBackend::Dx12, "dx12"),
        (GpuBackend::None, "none"),
    ] {
        assert_eq!(
            serde_json::to_value(backend).expect("serialize"),
            json!(wire)
        );
        assert_eq!(
            serde_json::from_value::<GpuBackend>(json!(wire)).expect("deserialize"),
            backend
        );
    }
}

#[test]
fn context_device_param_handles_missing_string_and_non_string() {
    let mut ctx: Context = serde_json::from_str(MINIMAL_CONTEXT).expect("valid context");
    assert_eq!(ctx.device_param(), Ok(None));

    ctx.params.insert("device".to_owned(), json!("auto"));
    assert_eq!(ctx.device_param(), Ok(Some("auto")));

    ctx.params.insert("device".to_owned(), json!("gpu"));
    assert_eq!(ctx.device_param(), Ok(Some("gpu")));

    for bad in [json!(42), json!(true), json!(null), json!(["gpu"])] {
        ctx.params.insert("device".to_owned(), bad.clone());
        assert_eq!(
            ctx.device_param(),
            Err(Error::new(format!(
                "params.device must be auto, cpu, or gpu, not {bad}"
            )))
        );
    }
}

#[test]
fn device_choice_resolve_handles_missing_and_disallowed_hints() {
    let workloads = [
        GpuWorkload::CpuPreferred,
        GpuWorkload::CompactVision,
        GpuWorkload::Heavy,
    ];
    let preferences = [GpuPreference::Cpu, GpuPreference::Auto, GpuPreference::Gpu];
    let classes = [
        AdapterClass::Discrete,
        AdapterClass::AppleUnified,
        AdapterClass::Integrated,
        AdapterClass::Mobile,
        AdapterClass::None,
    ];
    let disallowed_err =
        Error::new("params.device is \"gpu\", but GPU execution is not allowed by the host");
    let invalid_err = Error::new("params.device must be auto, cpu, or gpu, not \"cuda\"");

    for workload in workloads {
        assert_eq!(
            DeviceChoice::resolve(None, None, workload),
            Ok(DeviceChoice::Cpu)
        );
        assert_eq!(
            DeviceChoice::resolve(Some("auto"), None, workload),
            Ok(DeviceChoice::Cpu)
        );
        assert_eq!(
            DeviceChoice::resolve(Some("cpu"), None, workload),
            Ok(DeviceChoice::Cpu)
        );
        assert_eq!(
            DeviceChoice::resolve(Some("gpu"), None, workload),
            Err(disallowed_err.clone())
        );
        assert_eq!(
            DeviceChoice::resolve(Some("cuda"), None, workload),
            Err(invalid_err.clone())
        );

        for preference in preferences {
            for adapter_class in classes {
                let disallowed = GpuHints {
                    allowed: false,
                    preference,
                    adapter_class,
                    backend: GpuBackend::Vulkan,
                };
                assert_eq!(
                    DeviceChoice::resolve(None, Some(&disallowed), workload),
                    Ok(DeviceChoice::Cpu)
                );
                assert_eq!(
                    DeviceChoice::resolve(Some("auto"), Some(&disallowed), workload),
                    Ok(DeviceChoice::Cpu)
                );
                assert_eq!(
                    DeviceChoice::resolve(Some("cpu"), Some(&disallowed), workload),
                    Ok(DeviceChoice::Cpu)
                );
                assert_eq!(
                    DeviceChoice::resolve(Some("gpu"), Some(&disallowed), workload),
                    Err(disallowed_err.clone())
                );
                assert_eq!(
                    DeviceChoice::resolve(Some("cuda"), Some(&disallowed), workload),
                    Err(invalid_err.clone())
                );
            }
        }
    }
}

#[test]
fn device_choice_resolve_handles_allowed_policy_matrix() {
    let workloads = [
        GpuWorkload::CpuPreferred,
        GpuWorkload::CompactVision,
        GpuWorkload::Heavy,
    ];
    let preferences = [GpuPreference::Cpu, GpuPreference::Auto, GpuPreference::Gpu];
    let classes = [
        AdapterClass::Discrete,
        AdapterClass::AppleUnified,
        AdapterClass::Integrated,
        AdapterClass::Mobile,
        AdapterClass::None,
    ];
    let invalid_err = Error::new("params.device must be auto, cpu, or gpu, not \"cuda\"");

    for workload in workloads {
        for preference in preferences {
            for adapter_class in classes {
                let allowed = GpuHints {
                    allowed: true,
                    preference,
                    adapter_class,
                    backend: GpuBackend::Vulkan,
                };
                assert_eq!(
                    DeviceChoice::resolve(Some("cpu"), Some(&allowed), workload),
                    Ok(DeviceChoice::Cpu)
                );
                assert_eq!(
                    DeviceChoice::resolve(Some("gpu"), Some(&allowed), workload),
                    Ok(DeviceChoice::Gpu)
                );
                assert_eq!(
                    DeviceChoice::resolve(Some("cuda"), Some(&allowed), workload),
                    Err(invalid_err.clone())
                );

                let expected_auto = match (preference, workload, adapter_class) {
                    (GpuPreference::Gpu, GpuWorkload::CompactVision | GpuWorkload::Heavy, _)
                    | (
                        GpuPreference::Auto,
                        GpuWorkload::CompactVision,
                        AdapterClass::Discrete | AdapterClass::AppleUnified,
                    )
                    | (
                        GpuPreference::Auto,
                        GpuWorkload::Heavy,
                        AdapterClass::Discrete
                        | AdapterClass::AppleUnified
                        | AdapterClass::Integrated
                        | AdapterClass::Mobile,
                    ) => DeviceChoice::Gpu,
                    (GpuPreference::Cpu, _, _)
                    | (_, GpuWorkload::CpuPreferred, _)
                    | (GpuPreference::Auto, GpuWorkload::CompactVision | GpuWorkload::Heavy, _) => {
                        DeviceChoice::Cpu
                    }
                };
                assert_eq!(
                    DeviceChoice::resolve(None, Some(&allowed), workload),
                    Ok(expected_auto)
                );
                assert_eq!(
                    DeviceChoice::resolve(Some("auto"), Some(&allowed), workload),
                    Ok(expected_auto)
                );
            }
        }
    }
}

#[test]
fn emitter_encodes_all_five_output_kinds_into_one_batch() {
    let mut emitter = Emitter::new(vec![
        "points_out".to_owned(),
        "scalars_out".to_owned(),
        "similarity_out".to_owned(),
        "words_out".to_owned(),
        "intervals_out".to_owned(),
    ]);
    let wide: Vec<Option<f32>> = (0..40)
        .map(|i| (i % 5 != 0).then_some(f32::from(u8::try_from(i).unwrap_or(0))))
        .collect();
    emitter.sample("points_out", -10, &[Some(0.25), None, Some(-0.75)]);
    emitter.sample("scalars_out", 0, &[]);
    emitter.sample("scalars_out", 100, &wide);
    emitter.sample(
        "similarity_out",
        200,
        &[Some(1.0), Some(2.0), Some(30.0), Some(1.5)],
    );
    emitter.word("words_out", 10, 20, "caf\u{e9}", Some("spk-1"));
    emitter.word("words_out", 20, 30, "", None);
    emitter.interval("intervals_out", 0, 100, Some("a"), Some(0.5));
    emitter.interval("intervals_out", 100, 200, Some(""), None);
    emitter.interval("intervals_out", 200, 300, None, Some(1.0));
    emitter.interval("intervals_out", 300, 400, None, None);

    assert_eq!(emitter.unknown, None);
    let decoded = decode(&emitter.records).expect("valid batch");
    assert_eq!(
        decoded,
        vec![
            Record::Sample {
                output: 0,
                time: -10,
                values: vec![Some(0.25), None, Some(-0.75)],
            },
            Record::Sample {
                output: 1,
                time: 0,
                values: vec![],
            },
            Record::Sample {
                output: 1,
                time: 100,
                values: wide,
            },
            Record::Sample {
                output: 2,
                time: 200,
                values: vec![Some(1.0), Some(2.0), Some(30.0), Some(1.5)],
            },
            Record::Word {
                output: 3,
                start: 10,
                end: 20,
                text: "caf\u{e9}".to_owned(),
                speaker: Some("spk-1".to_owned()),
            },
            Record::Word {
                output: 3,
                start: 20,
                end: 30,
                text: String::new(),
                speaker: None,
            },
            Record::Interval {
                output: 4,
                start: 0,
                end: 100,
                label: Some("a".to_owned()),
                score: Some(0.5),
            },
            Record::Interval {
                output: 4,
                start: 100,
                end: 200,
                label: Some(String::new()),
                score: None,
            },
            Record::Interval {
                output: 4,
                start: 200,
                end: 300,
                label: None,
                score: Some(1.0),
            },
            Record::Interval {
                output: 4,
                start: 300,
                end: 400,
                label: None,
                score: None,
            },
        ]
    );
}

#[test]
fn emitter_keeps_first_unknown_output_and_clear_resets() {
    let mut emitter = Emitter::new(vec!["known".to_owned()]);
    emitter.sample("known", 0, &[Some(1.0)]);
    emitter.word("first_missing", 0, 1, "x", None);
    emitter.interval("second_missing", 0, 1, None, None);
    assert_eq!(emitter.unknown.as_deref(), Some("first_missing"));
    assert_eq!(decode(&emitter.records).expect("valid").len(), 1);

    emitter.clear();
    assert_eq!(emitter.records, Vec::<u8>::new());
    assert_eq!(emitter.unknown, None);
}

#[test]
fn native_table_metadata_and_describe_handles_non_null_and_null_len() {
    let plugin = table::<ProbeExtractor>();
    assert_eq!(plugin.abi, ABI_MAJOR);
    assert_eq!(plugin.size as usize, size_of::<PluginV1>());

    let mut len = 0;
    // SAFETY: `describe` returns a static UTF-8 slice and writes its byte length to `len`.
    let ptr = unsafe { (plugin.describe)(&raw mut len) };
    // SAFETY: `ptr` points to `FIVE_OUTPUTS_DESCRIPTOR` of length `len`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    assert_eq!(bytes, FIVE_OUTPUTS_DESCRIPTOR.as_bytes());

    // SAFETY: `describe` accepts a null length pointer without dereferencing it.
    let ptr_null_len = unsafe { (plugin.describe)(std::ptr::null_mut()) };
    assert_eq!(ptr_null_len, ptr);
}

#[test]
fn native_host_table_refuses_null_wrong_abi_and_short_tables() {
    #[repr(C)]
    struct HeaderOnly {
        abi: u32,
        size: u32,
        _align: [*const u8; 0],
    }

    let plugin = table::<ProbeExtractor>();
    // SAFETY: null is explicitly handled by `host_table` and `create`.
    assert!(unsafe { host_table(std::ptr::null()) }.is_none());
    // SAFETY: null is explicitly handled by `create`.
    assert!(unsafe { (plugin.create)(std::ptr::null()) }.is_null());

    let full = u32::try_from(size_of::<HostV1>()).expect("fits");
    let base = u32::try_from(HOST_V1_BASE_BYTES).expect("fits");
    let invalid_headers = [
        HeaderOnly {
            abi: 0,
            size: full,
            _align: [],
        },
        HeaderOnly {
            abi: ABI_MAJOR + 1,
            size: full,
            _align: [],
        },
        HeaderOnly {
            abi: ABI_MAJOR,
            size: 0,
            _align: [],
        },
        HeaderOnly {
            abi: ABI_MAJOR,
            size: base - 1,
            _align: [],
        },
    ];
    for header in invalid_headers {
        let host_ptr = (&raw const header).cast::<HostV1>();
        // SAFETY: `host_table` reads only `abi` and `size` before rejecting these headers.
        assert!(unsafe { host_table(host_ptr) }.is_none());
        // SAFETY: `create` rejects the same headers without reading past them.
        assert!(unsafe { (plugin.create)(host_ptr) }.is_null());
    }
}

#[test]
fn native_host_table_reads_base_partial_and_full_tables_via_offsets() {
    #[repr(C)]
    struct BaseHostV1 {
        abi: u32,
        size: u32,
        context: *mut c_void,
        emit: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32,
        resource: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut usize) -> *const u8,
        fail: unsafe extern "C" fn(*mut c_void, *const u8, usize),
        log: unsafe extern "C" fn(*mut c_void, u32, *const u8, usize),
    }

    assert_eq!(size_of::<BaseHostV1>(), HOST_V1_BASE_BYTES);
    assert_eq!(offset_of!(HostV1, resource_path), HOST_V1_BASE_BYTES);

    let mock = MockHost::full();
    mock.state_mut()
        .resource_paths
        .insert("model".to_owned(), b"/models/m.onnx".to_vec());

    let base_table = BaseHostV1 {
        abi: ABI_MAJOR,
        size: u32::try_from(HOST_V1_BASE_BYTES).expect("fits"),
        context: mock.context_ptr(),
        emit: mock_emit,
        resource: mock_resource,
        fail: mock_fail,
        log: mock_log,
    };
    // SAFETY: `base_table` holds all `HOST_V1_BASE_BYTES` fields; `size` stops before `resource_path`.
    let parsed_base = unsafe { host_table((&raw const base_table).cast::<HostV1>()) }
        .expect("base table accepted");
    assert_eq!(Host { table: parsed_base }.resource_path("model"), None);

    let partial = MockHost::new(u32::try_from(HOST_V1_BASE_BYTES + 1).expect("fits"));
    partial
        .state_mut()
        .resource_paths
        .insert("model".to_owned(), b"/models/m.onnx".to_vec());
    // SAFETY: `partial` owns a full `HostV1` allocation while advertising a partial appended slot.
    let parsed_partial = unsafe { host_table(partial.ptr()) }.expect("partial accepted");
    assert_eq!(
        Host {
            table: parsed_partial
        }
        .resource_path("model"),
        None
    );

    // SAFETY: `mock` owns a full `HostV1` allocation.
    let parsed_full = unsafe { host_table(mock.ptr()) }.expect("full accepted");
    assert_eq!(
        Host { table: parsed_full }.resource_path("model"),
        Some(PathBuf::from("/models/m.onnx"))
    );

    let extended = MockHost::new(u32::try_from(size_of::<HostV1>() + 16).expect("fits"));
    extended
        .state_mut()
        .resource_paths
        .insert("model".to_owned(), b"/models/ext.onnx".to_vec());
    // SAFETY: `host_table` only reads fields defined in `HostV1`, all present in `extended`.
    let parsed_ext = unsafe { host_table(extended.ptr()) }.expect("extended accepted");
    assert_eq!(
        Host { table: parsed_ext }.resource_path("model"),
        Some(PathBuf::from("/models/ext.onnx"))
    );
}

#[test]
fn native_host_callbacks_handle_null_empty_and_invalid_utf8_returns() {
    let mock = MockHost::full();
    {
        let mut state = mock.state_mut();
        state.resources.insert("empty".to_owned(), Vec::new());
        state.resources.insert("blob".to_owned(), vec![1, 2, 3]);
        state
            .resource_paths
            .insert("good".to_owned(), b"/tmp/model.bin".to_vec());
        state
            .resource_paths
            .insert("bad_utf8".to_owned(), vec![0xff, 0xfe]);
    }
    // SAFETY: `mock` owns a full `HostV1` that outlives `host`.
    let host = Host {
        table: unsafe { host_table(mock.ptr()) }.expect("valid host"),
    };
    assert_eq!(host.resource("missing"), None);
    assert_eq!(host.resource("empty"), Some(Vec::new()));
    assert_eq!(host.resource("blob"), Some(vec![1, 2, 3]));
    assert_eq!(host.resource_path("missing"), None);
    assert_eq!(host.resource_path("bad_utf8"), None);
    assert_eq!(
        host.resource_path("good"),
        Some(PathBuf::from("/tmp/model.bin"))
    );
}

#[test]
fn native_destroy_null_is_a_noop() {
    let plugin = table::<ProbeExtractor>();
    // SAFETY: `destroy` accepts null as a no-op.
    unsafe { (plugin.destroy)(std::ptr::null_mut()) };
}

#[test]
fn native_dispatch_lifecycle_covers_every_entry_point() {
    let plugin = table::<ProbeExtractor>();
    let mock = MockHost::full();
    {
        let mut state = mock.state_mut();
        state.resources.insert("cfg".to_owned(), b"alpha".to_vec());
        state
            .resource_paths
            .insert("m1".to_owned(), b"/a/b".to_vec());
    }
    let before_drops = DROPS.load(Ordering::Relaxed);
    // SAFETY: `mock` outlives the created instance.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    assert!(!instance.is_null());

    let ctx = context_with_params(&json!({
        "read_resource": "cfg",
        "read_paths": ["m1", "missing"]
    }));
    let rgba = [10_u8, 20, 30, 255];
    let samples = [0.25_f32, -0.5];
    // SAFETY: `instance` is live and all borrowed buffers outlive each FFI call.
    unsafe {
        assert_eq!(
            (plugin.begin)(instance, ctx.as_ptr(), ctx.len()),
            status::OK
        );
        assert_eq!((plugin.pass)(instance, 0, direction::FORWARD), status::OK);
        assert_eq!((plugin.pass)(instance, 1, direction::BACKWARD), status::OK);
        assert_eq!(
            (plugin.video)(
                instance,
                1000,
                1,
                1,
                video_format::RGBA8,
                rgba.as_ptr(),
                rgba.len()
            ),
            status::OK
        );
        assert_eq!(
            (plugin.audio)(
                instance,
                3000,
                0,
                2,
                48_000,
                1,
                samples.as_ptr(),
                samples.len()
            ),
            status::OK
        );
        assert_eq!((plugin.end)(instance), status::OK);
        (plugin.destroy)(instance);
    }

    assert!(DROPS.load(Ordering::Relaxed) > before_drops);
    let state = mock.state();
    assert_eq!(state.failures, Vec::<String>::new());
    assert_eq!(
        state.logs,
        vec![
            (log_level::DEBUG, "begin-debug".to_owned()),
            (log_level::INFO, "begin-info".to_owned()),
            (log_level::WARN, "res:alpha".to_owned()),
            (log_level::INFO, "path:m1=/a/b".to_owned()),
            (log_level::INFO, "path:missing=none".to_owned()),
        ]
    );
    assert_eq!(state.batches.len(), 3);
    let all_records: Vec<Record> = state
        .batches
        .iter()
        .flat_map(|batch| decode(batch).expect("valid batch"))
        .collect();
    assert_eq!(all_records.len(), 8);
    assert_eq!(
        all_records[0],
        Record::Sample {
            output: 0,
            time: 1000,
            values: vec![Some(0.0), None, Some(4.0)],
        }
    );
    assert_eq!(
        all_records[3],
        Record::Sample {
            output: 1,
            time: 3000,
            values: vec![Some(0.25), Some(2.0)],
        }
    );
}

#[test]
fn native_borrowed_null_and_zero_len_yield_empty_slices() {
    let plugin = table::<ProbeExtractor>();
    let mock = MockHost::full();
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    // SAFETY: `instance` is live; null with zero length yields an empty slice.
    unsafe {
        assert_eq!(
            (plugin.begin)(instance, MINIMAL_CONTEXT.as_ptr(), MINIMAL_CONTEXT.len()),
            status::OK
        );
        assert_eq!(
            (plugin.video)(
                instance,
                2000,
                0,
                0,
                video_format::LUMA8,
                std::ptr::null(),
                0
            ),
            status::OK
        );
        assert_eq!(
            (plugin.audio)(instance, 4000, 2, 0, 48_000, 1, std::ptr::null(), 0),
            status::OK
        );
        (plugin.destroy)(instance);
    }
    let all_records: Vec<Record> = mock
        .state()
        .batches
        .iter()
        .flat_map(|batch| decode(batch).expect("valid batch"))
        .collect();
    assert_eq!(
        all_records[0],
        Record::Sample {
            output: 0,
            time: 2000,
            values: vec![Some(1.0), None, Some(0.0)],
        }
    );
    assert_eq!(
        all_records[3],
        Record::Sample {
            output: 1,
            time: 4000,
            values: vec![None, Some(0.0)],
        }
    );
}

#[test]
fn default_extractor_trait_methods_succeed() {
    let plugin = table::<DefaultExtractor>();
    let mock = MockHost::full();
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    assert!(!instance.is_null());
    // SAFETY: `instance` is live and `MINIMAL_CONTEXT` is borrowed for the call.
    assert_eq!(
        unsafe { (plugin.begin)(instance, MINIMAL_CONTEXT.as_ptr(), MINIMAL_CONTEXT.len()) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.pass)(instance, 0, direction::FORWARD) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.video)(instance, 0, 1, 1, video_format::LUMA8, [0_u8].as_ptr(), 1) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.audio)(instance, 0, 0, 1, 48_000, 1, [0.0_f32].as_ptr(), 1) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(unsafe { (plugin.end)(instance) }, status::OK);
    // SAFETY: `instance` is destroyed once.
    unsafe { (plugin.destroy)(instance) };
    assert_eq!(mock.state().batches, Vec::<Vec<u8>>::new());
    assert_eq!(mock.state().failures, Vec::<String>::new());
}

#[test]
fn native_catches_panics_across_every_ffi_boundary() {
    let plugin = table::<ProbeExtractor>();

    let run_mode = |mode: &str, call: fn(&PluginV1, *mut c_void) -> i32| -> i32 {
        let mock = MockHost::full();
        // SAFETY: `mock` outlives `instance`.
        let instance = unsafe { (plugin.create)(mock.ptr()) };
        assert!(!instance.is_null());
        let ctx = context_with_params(&json!({ "mode": mode }));
        let result = if mode == "panic_begin" {
            // SAFETY: `instance` is live and `ctx` is borrowed.
            unsafe { (plugin.begin)(instance, ctx.as_ptr(), ctx.len()) }
        } else {
            // SAFETY: `instance` is live and `ctx` is borrowed.
            assert_eq!(
                unsafe { (plugin.begin)(instance, ctx.as_ptr(), ctx.len()) },
                status::OK
            );
            call(&plugin, instance)
        };
        // SAFETY: `instance` is destroyed once.
        unsafe { (plugin.destroy)(instance) };
        result
    };

    assert_eq!(run_mode("panic_begin", |_, _| status::OK), status::TRAPPED);
    assert_eq!(
        run_mode("panic_pass", |p, i| {
            // SAFETY: `i` is a live instance.
            unsafe { (p.pass)(i, 0, direction::FORWARD) }
        }),
        status::TRAPPED
    );
    assert_eq!(
        run_mode("panic_video", |p, i| {
            // SAFETY: `i` is a live instance.
            unsafe { (p.video)(i, 0, 1, 1, video_format::LUMA8, [0_u8].as_ptr(), 1) }
        }),
        status::TRAPPED
    );
    assert_eq!(
        run_mode("panic_audio", |p, i| {
            // SAFETY: `i` is a live instance.
            unsafe { (p.audio)(i, 0, 0, 1, 48_000, 1, [0.0_f32].as_ptr(), 1) }
        }),
        status::TRAPPED
    );
    assert_eq!(
        run_mode("panic_end", |p, i| {
            // SAFETY: `i` is a live instance.
            unsafe { (p.end)(i) }
        }),
        status::TRAPPED
    );
    assert_eq!(run_mode("panic_drop", |_, _| status::OK), status::OK);
}

#[test]
fn runtime_rejects_bad_descriptor_bad_context_and_invalid_call_order() {
    let bad = table::<BadDescriptorExtractor>();
    let mock = MockHost::full();
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (bad.create)(mock.ptr()) };
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (bad.begin)(instance, MINIMAL_CONTEXT.as_ptr(), MINIMAL_CONTEXT.len()) },
        status::FAILED
    );
    assert!(
        mock.state()
            .failures
            .last()
            .is_some_and(|msg| msg.starts_with("the plugin's descriptor does not parse:"))
    );
    // SAFETY: `instance` is destroyed once.
    unsafe { (bad.destroy)(instance) };

    let plugin = table::<ProbeExtractor>();
    let mock = MockHost::full();
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.pass)(instance, 0, direction::FORWARD) },
        status::FAILED
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.video)(instance, 0, 1, 1, video_format::LUMA8, std::ptr::null(), 0) },
        status::FAILED
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.audio)(instance, 0, 0, 0, 48_000, 1, std::ptr::null(), 0) },
        status::FAILED
    );
    // SAFETY: `instance` is live.
    assert_eq!(unsafe { (plugin.end)(instance) }, status::FAILED);
    assert_eq!(mock.state().failures, vec!["the run has not begun"; 4]);

    let broken = b"{";
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, broken.as_ptr(), broken.len()) },
        status::FAILED
    );
    assert!(
        mock.state()
            .failures
            .last()
            .is_some_and(|msg| msg.starts_with("the context does not parse:"))
    );

    let fail_ctx = context_with_params(&json!({ "mode": "fail_begin" }));
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, fail_ctx.as_ptr(), fail_ctx.len()) },
        status::FAILED
    );
    assert_eq!(
        mock.state().failures.last().map(String::as_str),
        Some("begin refused")
    );

    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, MINIMAL_CONTEXT.as_ptr(), MINIMAL_CONTEXT.len()) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, MINIMAL_CONTEXT.as_ptr(), MINIMAL_CONTEXT.len()) },
        status::FAILED
    );
    assert_eq!(
        mock.state().failures.last().map(String::as_str),
        Some("the run has begun already")
    );
    // SAFETY: `instance` is live.
    assert_eq!(unsafe { (plugin.pass)(instance, 0, 99) }, status::FAILED);
    assert_eq!(
        mock.state().failures.last().map(String::as_str),
        Some("unknown pass direction")
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.video)(instance, 0, 1, 1, 99, std::ptr::null(), 0) },
        status::FAILED
    );
    assert_eq!(
        mock.state().failures.last().map(String::as_str),
        Some("unknown video format")
    );
    // SAFETY: `instance` is destroyed once.
    unsafe { (plugin.destroy)(instance) };
}

#[test]
fn runtime_handles_step_errors_unknown_outputs_silent_steps_and_host_refusal() {
    let plugin = table::<ProbeExtractor>();

    let mock = MockHost::full();
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    let ctx = context_with_params(&json!({ "mode": "fail_after_emit" }));
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, ctx.as_ptr(), ctx.len()) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.video)(instance, 0, 1, 1, video_format::LUMA8, [0_u8].as_ptr(), 1) },
        status::FAILED
    );
    assert_eq!(mock.state().batches, Vec::<Vec<u8>>::new());
    assert_eq!(mock.state().failures, vec!["video refused"]);
    // SAFETY: `instance` is destroyed once.
    unsafe { (plugin.destroy)(instance) };

    let mock = MockHost::full();
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    let ctx = context_with_params(&json!({ "mode": "unknown_then_ok" }));
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, ctx.as_ptr(), ctx.len()) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.video)(instance, 0, 1, 1, video_format::LUMA8, [0_u8].as_ptr(), 1) },
        status::FAILED
    );
    assert_eq!(mock.state().batches, Vec::<Vec<u8>>::new());
    assert_eq!(
        mock.state().failures,
        vec!["the descriptor has no output named no_such_output"]
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.video)(instance, 10, 1, 1, video_format::LUMA8, [0_u8].as_ptr(), 1) },
        status::OK
    );
    assert_eq!(mock.state().batches.len(), 1);
    // SAFETY: `instance` is destroyed once.
    unsafe { (plugin.destroy)(instance) };

    let mock = MockHost::full();
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    let ctx = context_with_params(&json!({ "mode": "silent" }));
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, ctx.as_ptr(), ctx.len()) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.video)(instance, 0, 1, 1, video_format::LUMA8, [0_u8].as_ptr(), 1) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(unsafe { (plugin.end)(instance) }, status::OK);
    assert_eq!(mock.state().batches, Vec::<Vec<u8>>::new());
    // SAFETY: `instance` is destroyed once.
    unsafe { (plugin.destroy)(instance) };

    let mock = MockHost::full();
    mock.state_mut().emit_status = status::FAILED;
    // SAFETY: `mock` outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    // SAFETY: `instance` is live.
    assert_eq!(
        unsafe { (plugin.begin)(instance, MINIMAL_CONTEXT.as_ptr(), MINIMAL_CONTEXT.len()) },
        status::OK
    );
    // SAFETY: `instance` is live.
    assert_eq!(unsafe { (plugin.end)(instance) }, status::FAILED);
    assert_eq!(mock.state().batches.len(), 1);
    assert_eq!(mock.state().failures, Vec::<String>::new());
    // SAFETY: `instance` is destroyed once.
    unsafe { (plugin.destroy)(instance) };
}

#[cfg(feature = "testing")]
mod testing_harness {
    use super::*;
    use crate::testing::{Instance, Offered};

    static PROBE_TABLE: PluginV1 = table::<ProbeExtractor>();

    #[test]
    fn testing_instance_drives_full_lifecycle_and_take_drains_received() {
        let offered = Offered {
            resources: HashMap::from([("cfg".to_owned(), b"value".to_vec())]),
            paths: HashMap::from([
                ("a".to_owned(), PathBuf::from("/p/a")),
                ("b".to_owned(), PathBuf::from("/p/b")),
                ("c".to_owned(), PathBuf::from("/p/c")),
                ("d".to_owned(), PathBuf::from("/p/d")),
            ]),
            base_table: false,
        };
        // SAFETY: `PROBE_TABLE` is a static `PluginV1` table from `native::table`.
        let mut instance = unsafe { Instance::offering(&raw const PROBE_TABLE, offered) };
        assert_eq!(instance.describe(), FIVE_OUTPUTS_DESCRIPTOR);
        let ctx = context_with_params(&json!({
            "read_resource": "cfg",
            "read_paths": ["a", "b", "c", "d", "missing"]
        }));
        assert_eq!(instance.begin(&ctx), status::OK);
        assert_eq!(instance.pass(0, direction::FORWARD), status::OK);
        assert_eq!(
            instance.video(100, 1, 1, video_format::RGBA8, &[1, 2, 3, 4]),
            status::OK
        );
        assert_eq!(
            instance.audio(200, 0, 2, 48_000, 1, &[0.5, -0.5]),
            status::OK
        );
        assert_eq!(instance.end(), status::OK);

        let received = instance.take();
        assert_eq!(received.failure, None);
        assert_eq!(received.refused, 0);
        assert_eq!(received.records.len(), 8);
        assert_eq!(
            received.logs,
            vec![
                (log_level::DEBUG, "begin-debug".to_owned()),
                (log_level::INFO, "begin-info".to_owned()),
                (log_level::WARN, "res:value".to_owned()),
                (log_level::INFO, "path:a=/p/a".to_owned()),
                (log_level::INFO, "path:b=/p/b".to_owned()),
                (log_level::INFO, "path:c=/p/c".to_owned()),
                (log_level::INFO, "path:d=/p/d".to_owned()),
                (log_level::INFO, "path:missing=none".to_owned()),
            ]
        );

        let drained = instance.take();
        assert_eq!(drained.records, Vec::<Record>::new());
        assert_eq!(drained.logs, Vec::<(u32, String)>::new());
        assert_eq!(drained.failure, None);
        assert_eq!(drained.refused, 0);
    }

    #[test]
    fn testing_instance_base_table_hides_resource_path_and_new_offers_resources() {
        let offered = Offered {
            resources: HashMap::new(),
            paths: HashMap::from([("model".to_owned(), PathBuf::from("/p/model"))]),
            base_table: true,
        };
        // SAFETY: `PROBE_TABLE` is a static `PluginV1` table.
        let mut base = unsafe { Instance::offering(&raw const PROBE_TABLE, offered) };
        let ctx = context_with_params(&json!({ "read_paths": ["model"] }));
        assert_eq!(base.begin(&ctx), status::OK);
        assert!(
            base.take()
                .logs
                .contains(&(log_level::INFO, "path:model=none".to_owned()))
        );

        // SAFETY: `PROBE_TABLE` is a static `PluginV1` table.
        let mut simple = unsafe {
            Instance::new(
                &raw const PROBE_TABLE,
                HashMap::from([("k".to_owned(), b"ok".to_vec())]),
            )
        };
        let ctx = context_with_params(&json!({
            "read_resource": "k",
            "read_paths": ["k"]
        }));
        assert_eq!(simple.begin(&ctx), status::OK);
        let logs = simple.take().logs;
        assert!(logs.contains(&(log_level::WARN, "res:ok".to_owned())));
        assert!(logs.contains(&(log_level::INFO, "path:k=none".to_owned())));
    }

    #[test]
    fn testing_host_counts_refused_malformed_batch() {
        struct RawBadEmitHost {
            context: *mut c_void,
            emit: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32,
        }

        unsafe extern "C" fn describe(len: *mut usize) -> *const u8 {
            if !len.is_null() {
                // SAFETY: caller provides a writable length pointer.
                unsafe { len.write(2) };
            }
            b"{}".as_ptr()
        }
        unsafe extern "C" fn create(host: *const HostV1) -> *mut c_void {
            // SAFETY: test host provides a full valid `HostV1`.
            let host = unsafe { *host };
            Box::into_raw(Box::new(RawBadEmitHost {
                context: host.context,
                emit: host.emit,
            }))
            .cast()
        }
        unsafe extern "C" fn destroy(instance: *mut c_void) {
            if !instance.is_null() {
                // SAFETY: `instance` was created by `create` above.
                let _ = unsafe { Box::from_raw(instance.cast::<RawBadEmitHost>()) };
            }
        }
        unsafe extern "C" fn noop_begin(_: *mut c_void, _: *const u8, _: usize) -> i32 {
            status::OK
        }
        unsafe extern "C" fn noop_pass(_: *mut c_void, _: u32, _: u32) -> i32 {
            status::OK
        }
        unsafe extern "C" fn noop_video(
            _: *mut c_void,
            _: i64,
            _: u32,
            _: u32,
            _: u32,
            _: *const u8,
            _: usize,
        ) -> i32 {
            status::OK
        }
        unsafe extern "C" fn noop_audio(
            _: *mut c_void,
            _: i64,
            _: i64,
            _: u32,
            _: u32,
            _: u32,
            _: *const f32,
            _: usize,
        ) -> i32 {
            status::OK
        }
        unsafe extern "C" fn bad_end(instance: *mut c_void) -> i32 {
            // SAFETY: `instance` is the live `RawBadEmitHost`.
            let state = unsafe { &*instance.cast::<RawBadEmitHost>() };
            let bad_batch = [9_u8, 0, 0, 0, 0, 0, 0, 0];
            // SAFETY: host table outlives `instance`; `bad_batch` is borrowed for the call.
            unsafe { (state.emit)(state.context, bad_batch.as_ptr(), bad_batch.len()) }
        }

        let bad_table = PluginV1 {
            abi: ABI_MAJOR,
            size: u32::try_from(size_of::<PluginV1>()).expect("fits"),
            describe,
            create,
            destroy,
            begin: noop_begin,
            pass: noop_pass,
            video: noop_video,
            audio: noop_audio,
            end: bad_end,
        };
        // SAFETY: `bad_table` satisfies the `PluginV1` contract for this instance's lifetime.
        let mut instance = unsafe { Instance::new(&raw const bad_table, HashMap::new()) };
        assert_eq!(instance.end(), status::FAILED);
        let received = instance.take();
        assert_eq!(received.refused, 1);
        assert_eq!(received.records, Vec::<Record>::new());
        assert_eq!(
            received.failure.as_deref(),
            Some("record 0: unknown record tag")
        );
    }

    #[test]
    #[should_panic(expected = "null plugin table")]
    fn testing_instance_panics_on_null_table() {
        // SAFETY: intentionally passing null to verify the assertion.
        let _ = unsafe { Instance::new(std::ptr::null(), HashMap::new()) };
    }

    #[test]
    #[should_panic(expected = "plugin table of another ABI")]
    fn testing_instance_panics_on_wrong_abi() {
        let mut wrong = PROBE_TABLE;
        wrong.abi = ABI_MAJOR + 1;
        // SAFETY: `wrong` is a valid `PluginV1` struct with a mismatched ABI header.
        let _ = unsafe { Instance::new(&raw const wrong, HashMap::new()) };
    }

    #[test]
    #[should_panic(expected = "plugin table shorter than alpha2-plugin/1")]
    fn testing_instance_panics_on_short_table() {
        let mut short = PROBE_TABLE;
        short.size = 8;
        // SAFETY: `short` is a valid `PluginV1` struct advertising a short size.
        let _ = unsafe { Instance::new(&raw const short, HashMap::new()) };
    }

    #[test]
    #[should_panic(expected = "create returned null")]
    fn testing_instance_panics_when_create_returns_null() {
        unsafe extern "C" fn null_create(_: *const HostV1) -> *mut c_void {
            std::ptr::null_mut()
        }

        let mut failing = PROBE_TABLE;
        failing.create = null_create;
        // SAFETY: `failing` is a valid `PluginV1` struct whose `create` returns null.
        let _ = unsafe { Instance::new(&raw const failing, HashMap::new()) };
    }

    #[test]
    fn testing_instance_forwards_gpu_hints_into_begin() {
        struct GpuProbeExtractor;

        impl Extractor for GpuProbeExtractor {
            const DESCRIPTOR: &'static str = FIVE_OUTPUTS_DESCRIPTOR;

            fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
                let encoded = serde_json::to_string(&context.gpu).expect("serialize gpu");
                host.log(log_level::INFO, &encoded);
                Ok(Self)
            }
        }

        static GPU_PROBE_TABLE: PluginV1 = table::<GpuProbeExtractor>();

        // SAFETY: `GPU_PROBE_TABLE` is a static `PluginV1` table from `native::table`.
        let mut without_gpu = unsafe { Instance::new(&raw const GPU_PROBE_TABLE, HashMap::new()) };
        assert_eq!(without_gpu.begin(MINIMAL_CONTEXT), status::OK);
        assert_eq!(
            without_gpu.take().logs,
            vec![(log_level::INFO, "null".to_owned())]
        );

        let hints = GpuHints {
            allowed: true,
            preference: GpuPreference::Gpu,
            adapter_class: AdapterClass::Discrete,
            backend: GpuBackend::Dx12,
        };
        // SAFETY: `GPU_PROBE_TABLE` is a static `PluginV1` table from `native::table`.
        let mut with_gpu = unsafe { Instance::new(&raw const GPU_PROBE_TABLE, HashMap::new()) };
        with_gpu.set_gpu(Some(hints));
        assert_eq!(with_gpu.gpu, Some(hints));
        assert_eq!(with_gpu.begin(MINIMAL_CONTEXT), status::OK);
        let received = with_gpu.take();
        assert_eq!(received.logs.len(), 1);
        let parsed: Option<GpuHints> =
            serde_json::from_str(&received.logs[0].1).expect("logged gpu hints parse");
        assert_eq!(parsed, Some(hints));
    }
}

mod exported_macro {
    use super::DefaultExtractor;

    crate::export_extractor!(DefaultExtractor);
}

#[cfg(feature = "staticlib-only")]
mod exported_macro_second {
    use super::ProbeExtractor;

    crate::export_extractor!(ProbeExtractor);
}

#[test]
fn export_extractor_exposes_plugin_table_and_native_symbol() {
    let plugin = exported_macro::plugin_table();
    assert_eq!(plugin.abi, ABI_MAJOR);
    assert_eq!(plugin.size as usize, size_of::<PluginV1>());

    let mut len = 0;
    // SAFETY: `describe` returns static UTF-8 descriptor bytes and writes the length to `len`.
    let ptr = unsafe { (plugin.describe)(&raw mut len) };
    // SAFETY: `ptr` points to `FIVE_OUTPUTS_DESCRIPTOR` of length `len`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    assert_eq!(bytes, FIVE_OUTPUTS_DESCRIPTOR.as_bytes());

    let mock = MockHost::full();
    // SAFETY: `mock` owns a live `HostV1` table that outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    assert!(!instance.is_null());
    // SAFETY: `instance` came from `create` and is destroyed once.
    unsafe { (plugin.destroy)(instance) };

    #[cfg(not(any(feature = "staticlib-only", target_os = "ios")))]
    assert!(std::ptr::eq(exported_macro::alpha2_plugin_v1(), plugin));

    #[cfg(feature = "staticlib-only")]
    {
        let second = exported_macro_second::plugin_table();
        assert_eq!(second.abi, ABI_MAJOR);
        assert!(!std::ptr::eq(plugin, second));
    }
}

#[derive(Debug)]
struct FakeRunnable {
    name: &'static str,
    fail_on_call: Option<usize>,
    calls: usize,
}

impl FakeRunnable {
    fn invoke(&mut self) -> Result<&'static str, Error> {
        self.calls += 1;
        if self.fail_on_call == Some(self.calls) {
            Err(Error::new(format!(
                "{} failed on call {}",
                self.name, self.calls
            )))
        } else {
            Ok(self.name)
        }
    }
}

#[test]
fn fallback_runner_rebuilds_cpu_on_first_inference_error_under_auto() {
    use std::rc::Rc;

    use crate::{ExecutionMode, FallbackRunner};

    let cpu_builds = Rc::new(AtomicUsize::new(0));
    let cpu_builds_ref = Rc::clone(&cpu_builds);
    let mut runner = FallbackRunner::prepare(
        ExecutionMode::GpuAuto,
        "alpha2.test",
        || {
            Ok(FakeRunnable {
                name: "gpu",
                fail_on_call: Some(1),
                calls: 0,
            })
        },
        move || {
            cpu_builds_ref.fetch_add(1, Ordering::Relaxed);
            Ok(FakeRunnable {
                name: "cpu",
                fail_on_call: None,
                calls: 0,
            })
        },
    )
    .expect("prepare succeeds");

    assert!(!runner.is_cpu());
    assert_eq!(runner.take_warning(), None);

    let first = runner
        .run(FakeRunnable::invoke)
        .expect("first call falls back to CPU");
    assert_eq!(first, "cpu");
    assert!(runner.is_cpu());
    assert_eq!(cpu_builds.load(Ordering::Relaxed), 1);
    let warning = runner.take_warning().expect("fallback warning queued");
    assert!(warning.contains("alpha2.test"), "{warning}");
    assert!(warning.contains("GPU inference failed"), "{warning}");
    assert_eq!(runner.take_warning(), None);

    let second = runner
        .run(FakeRunnable::invoke)
        .expect("second call stays on CPU");
    assert_eq!(second, "cpu");
    assert_eq!(cpu_builds.load(Ordering::Relaxed), 1);
    assert_eq!(runner.take_warning(), None);
}

#[test]
fn fallback_runner_returns_later_gpu_error_after_one_success_and_never_falls_back_when_required() {
    use std::rc::Rc;

    use crate::{ExecutionMode, FallbackRunner};

    let cpu_builds = Rc::new(AtomicUsize::new(0));
    let cpu_builds_ref = Rc::clone(&cpu_builds);
    let mut auto = FallbackRunner::prepare(
        ExecutionMode::GpuAuto,
        "alpha2.test",
        || {
            Ok(FakeRunnable {
                name: "gpu",
                fail_on_call: Some(2),
                calls: 0,
            })
        },
        move || {
            cpu_builds_ref.fetch_add(1, Ordering::Relaxed);
            Ok(FakeRunnable {
                name: "cpu",
                fail_on_call: None,
                calls: 0,
            })
        },
    )
    .expect("prepare succeeds");

    assert_eq!(
        auto.run(FakeRunnable::invoke)
            .expect("first succeeds on GPU"),
        "gpu"
    );
    let err = auto
        .run(FakeRunnable::invoke)
        .expect_err("second call error is returned without fallback");
    assert!(err.0.contains("gpu failed on call 2"), "{err}");
    assert_eq!(cpu_builds.load(Ordering::Relaxed), 0);
    assert_eq!(auto.take_warning(), None);

    let mut required = FallbackRunner::prepare(
        ExecutionMode::GpuRequired,
        "alpha2.test",
        || {
            Ok(FakeRunnable {
                name: "gpu",
                fail_on_call: Some(1),
                calls: 0,
            })
        },
        || {
            Ok(FakeRunnable {
                name: "cpu",
                fail_on_call: None,
                calls: 0,
            })
        },
    )
    .expect("prepare succeeds");
    let err = required
        .run(FakeRunnable::invoke)
        .expect_err("required GPU fails on first error");
    assert!(err.0.contains("gpu failed on call 1"), "{err}");
    assert_eq!(required.take_warning(), None);
}

#[test]
fn emitter_log_forwards_step_warnings_to_host() {
    struct LoggingStepExtractor;

    impl Extractor for LoggingStepExtractor {
        const DESCRIPTOR: &'static str = FIVE_OUTPUTS_DESCRIPTOR;

        fn begin(_context: &Context, _host: &Host) -> Result<Self, Error> {
            Ok(Self)
        }

        fn video(&mut self, _frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
            out.log(log_level::WARN, "step-fallback-warn");
            Ok(())
        }
    }

    let plugin = table::<LoggingStepExtractor>();
    let mock = MockHost::full();
    // SAFETY: `mock` owns a live `HostV1` table that outlives `instance`.
    let instance = unsafe { (plugin.create)(mock.ptr()) };
    assert!(!instance.is_null());
    // SAFETY: `instance` is live and `MINIMAL_CONTEXT` is valid UTF-8.
    assert_eq!(
        unsafe { (plugin.begin)(instance, MINIMAL_CONTEXT.as_ptr(), MINIMAL_CONTEXT.len()) },
        status::OK
    );
    let pixels = [0_u8; 4];
    // SAFETY: `instance` is live and `pixels` holds one RGBA8 pixel.
    assert_eq!(
        unsafe {
            (plugin.video)(
                instance,
                0,
                1,
                1,
                video_format::RGBA8,
                pixels.as_ptr(),
                pixels.len(),
            )
        },
        status::OK
    );
    assert_eq!(
        mock.state().logs,
        vec![(log_level::WARN, "step-fallback-warn".to_owned())]
    );
    // SAFETY: `instance` came from `create` and is destroyed once.
    unsafe { (plugin.destroy)(instance) };
}
