//! Test fixtures that never ship. `scripted` emits what it is given, and `digest` hashes what it
//! is supplied so equal data across surfaces proves byte-identical inputs.

use super::descriptor::{
    AudioFormat, DataOutputSpec, Descriptor, InputFrom, InputSpec, OutputSpec, VideoFormat,
};
use super::drive::{Emitter, Extractor, ExtractorError, PassInfo};
use super::session::{AudioInput, Emit, RunContext, VideoInput};
use alpha2_model::{DataInterpolation, DataKind};

/// The digest fixture's id.
pub const DIGEST_ID: &str = "alpha2.test.digest";
/// The scripted fixture's id.
pub const SCRIPTED_ID: &str = "alpha2.test.scripted";

/// 32-bit FNV-1a of `bytes`.
#[must_use]
pub fn fnv1a(bytes: impl IntoIterator<Item = u8>) -> u32 {
    bytes.into_iter().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// A hash as the two scalars the digest emits, its 16-bit halves over 65536, exact in f32.
#[must_use]
pub fn digest_values(hash: u32) -> [f32; 2] {
    let half = |bits: u32| f32::from(u16::try_from(bits & 0xffff).unwrap_or(0)) / 65_536.0;
    [half(hash >> 16), half(hash)]
}

/// The digest's descriptor for `input`, one `scalars` output `digest` with channels `hi`, `lo`.
#[must_use]
pub fn digest_descriptor(input: InputSpec) -> Descriptor {
    Descriptor {
        id: DIGEST_ID.to_owned(),
        version: 1,
        input,
        params_schema: serde_json::json!({ "type": "object" }),
        outputs: vec![OutputSpec::Data(DataOutputSpec {
            name: "digest".to_owned(),
            kind: DataKind::Scalars,
            channels: vec!["hi".to_owned(), "lo".to_owned()],
            interpolation: Some(DataInterpolation::Hold),
            suggest: None,
            label: None,
            description: None,
        })],
        recommended_backend: None,
    }
}

/// Video input from sources and the timeline in `format`, at most `max_size` pixels.
#[must_use]
pub fn video_input(format: VideoFormat, max_size: u32) -> InputSpec {
    InputSpec::Video {
        from: vec![InputFrom::Source, InputFrom::Timeline],
        format,
        max_size,
    }
}

/// Audio input from sources and the timeline, at any rate and layout, in blocks of `block`.
#[must_use]
pub fn audio_input(block: u32) -> InputSpec {
    InputSpec::Audio {
        from: vec![InputFrom::Source, InputFrom::Timeline],
        format: AudioFormat::F32,
        sample_rate: None,
        channels: None,
        block_frames: block,
    }
}

/// Emits, per delivered frame or block, the FNV-1a hash of its bytes at its time.
#[derive(Clone, Debug)]
pub struct Digest {
    descriptor: Descriptor,
}

impl Digest {
    /// The fixture for `input`.
    #[must_use]
    pub fn new(input: InputSpec) -> Self {
        Self {
            descriptor: digest_descriptor(input),
        }
    }
}

impl Extractor for Digest {
    fn describe(&self) -> &Descriptor {
        &self.descriptor
    }

    fn begin(&mut self, _context: &RunContext) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn pass(&mut self, _pass: &PassInfo) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn video(&mut self, frame: &VideoInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        let [hi, lo] = digest_values(fnv1a(frame.bytes.iter().copied()));
        out.sample("digest", frame.time, &[Some(hi), Some(lo)]);
        Ok(())
    }

    fn audio(&mut self, block: &AudioInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        let [hi, lo] = digest_values(fnv1a(
            block.samples.iter().flat_map(|sample| sample.to_le_bytes()),
        ));
        out.sample("digest", block.start, &[Some(hi), Some(lo)]);
        Ok(())
    }

    fn end(&mut self, _out: &mut Emitter) -> Result<(), ExtractorError> {
        Ok(())
    }
}

/// Emits a given list per delivery, in order, and another at the end.
#[derive(Clone, Debug)]
pub struct Scripted {
    descriptor: Descriptor,
    per_delivery: std::collections::VecDeque<Vec<Emit>>,
    at_end: Vec<Emit>,
}

impl Scripted {
    /// The fixture declaring `outputs` over `input`; deliveries past `per_delivery` emit nothing.
    #[must_use]
    pub fn new(
        input: InputSpec,
        outputs: Vec<OutputSpec>,
        per_delivery: Vec<Vec<Emit>>,
        at_end: Vec<Emit>,
    ) -> Self {
        Self {
            descriptor: Descriptor {
                id: SCRIPTED_ID.to_owned(),
                version: 1,
                input,
                params_schema: serde_json::json!({ "type": "object" }),
                outputs,
                recommended_backend: None,
            },
            per_delivery: per_delivery.into(),
            at_end,
        }
    }

    fn emit_next(&mut self, out: &mut Emitter) {
        for emit in self.per_delivery.pop_front().unwrap_or_default() {
            push(out, emit);
        }
    }
}

fn push(out: &mut Emitter, emit: Emit) {
    match emit {
        Emit::Sample {
            output,
            time,
            values,
        } => out.sample(&output, time, &values),
        Emit::Word { output, word } => out.word(&output, word),
        Emit::Interval { output, interval } => out.interval(&output, interval),
    }
}

impl Extractor for Scripted {
    fn describe(&self) -> &Descriptor {
        &self.descriptor
    }

    fn begin(&mut self, _context: &RunContext) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn pass(&mut self, _pass: &PassInfo) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn video(&mut self, _frame: &VideoInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        self.emit_next(out);
        Ok(())
    }

    fn audio(&mut self, _block: &AudioInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        self.emit_next(out);
        Ok(())
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), ExtractorError> {
        for emit in std::mem::take(&mut self.at_end) {
            push(out, emit);
        }
        Ok(())
    }
}

/// `i32`, `i64` and `funcref` in the binary format.
const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
const FUNCREF: u8 = 0x70;

/// A function of a [`WasmPluginModule`]; `body` is its instructions without the final `end`.
#[derive(Clone, Debug)]
pub struct WasmFunction {
    /// What it is exported as, or the name it is imported from `alpha2` by.
    pub name: &'static str,
    /// The parameters' value types.
    pub params: Vec<u8>,
    /// The results' value types.
    pub results: Vec<u8>,
    /// The instructions; unused in an import.
    pub body: Vec<u8>,
}

/// A plugin module written by hand: all that `alpha2-plugin/1` asks of one, each function a
/// constant result. `memory`, `tables` and `globals` are the contents of those sections, left out
/// when empty.
#[derive(Clone, Debug)]
pub struct WasmPluginModule {
    /// Host functions, which take the first function indices.
    pub imports: Vec<WasmFunction>,
    /// The module's own functions, all exported.
    pub functions: Vec<WasmFunction>,
    /// One memory of one page.
    pub memory: Vec<u8>,
    /// No table.
    pub tables: Vec<u8>,
    /// No global.
    pub globals: Vec<u8>,
    /// Names the first global is exported as.
    pub global_exports: Vec<&'static str>,
}

impl Default for WasmPluginModule {
    fn default() -> Self {
        type Function = (&'static str, &'static [u8], &'static [u8], &'static [u8]);
        let functions: [Function; 9] = [
            ("alpha2_abi", &[], &[I32], &[0x41, 0x01]),
            ("alpha2_alloc", &[I32, I32], &[I32], &[0x41, 0x80, 0x08]),
            ("alpha2_free", &[I32, I32, I32], &[], &[]),
            ("alpha2_describe", &[], &[I64], &[0x42, 0x00]),
            ("alpha2_begin", &[I32, I32], &[I32], &[0x41, 0x00]),
            ("alpha2_pass", &[I32, I32], &[I32], &[0x41, 0x00]),
            (
                "alpha2_video",
                &[I64, I32, I32, I32, I32, I32],
                &[I32],
                &[0x41, 0x00],
            ),
            (
                "alpha2_audio",
                &[I64, I64, I32, I32, I32, I32, I32],
                &[I32],
                &[0x41, 0x00],
            ),
            ("alpha2_end", &[], &[I32], &[0x41, 0x00]),
        ];
        Self {
            imports: Vec::new(),
            functions: functions
                .into_iter()
                .map(|(name, params, results, body)| WasmFunction {
                    name,
                    params: params.to_vec(),
                    results: results.to_vec(),
                    body: body.to_vec(),
                })
                .collect(),
            memory: vec![0x01, 0x00, 0x01],
            tables: Vec::new(),
            globals: Vec::new(),
            global_exports: Vec::new(),
        }
    }
}

impl WasmPluginModule {
    /// The module importing every host function: `emit`, `resource_size`, `resource_read`, `fail`
    /// and `log`, in this order from index 0.
    #[must_use]
    pub fn with_host_functions(mut self) -> Self {
        let signatures: [(&str, &[u8], &[u8]); 5] = [
            ("emit", &[I32, I32], &[I32]),
            ("resource_size", &[I32, I32], &[I64]),
            ("resource_read", &[I32, I32, I32, I32], &[I32]),
            ("fail", &[I32, I32], &[]),
            ("log", &[I32, I32, I32], &[]),
        ];
        self.imports = signatures
            .into_iter()
            .map(|(name, params, results)| WasmFunction {
                name,
                params: params.to_vec(),
                results: results.to_vec(),
                body: Vec::new(),
            })
            .collect();
        self
    }

    /// The module with the function `name` running `body`.
    #[must_use]
    pub fn with_body(mut self, name: &str, body: &[u8]) -> Self {
        for function in &mut self.functions {
            if function.name == name {
                function.body = body.to_vec();
            }
        }
        self
    }

    /// The module's binary.
    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        let signatures = self.imports.iter().chain(&self.functions);
        let mut types = Vec::new();
        wasm_leb(self.imports.len() + self.functions.len(), &mut types);
        for function in signatures {
            types.push(0x60);
            wasm_bytes(&function.params, &mut types);
            wasm_bytes(&function.results, &mut types);
        }
        let mut imports = Vec::new();
        wasm_leb(self.imports.len(), &mut imports);
        for (index, function) in self.imports.iter().enumerate() {
            wasm_bytes(b"alpha2", &mut imports);
            wasm_bytes(function.name.as_bytes(), &mut imports);
            imports.push(0x00);
            wasm_leb(index, &mut imports);
        }
        let mut declared = Vec::new();
        wasm_leb(self.functions.len(), &mut declared);
        let mut code = declared.clone();
        let mut exports = Vec::new();
        let memories = usize::from(!self.memory.is_empty());
        wasm_leb(
            self.functions.len() + memories + self.global_exports.len(),
            &mut exports,
        );
        if memories == 1 {
            wasm_bytes(b"memory", &mut exports);
            exports.extend_from_slice(&[0x02, 0x00]);
        }
        for name in &self.global_exports {
            wasm_bytes(name.as_bytes(), &mut exports);
            exports.extend_from_slice(&[0x03, 0x00]);
        }
        for (index, function) in self.functions.iter().enumerate() {
            let index = self.imports.len() + index;
            wasm_leb(index, &mut declared);
            wasm_bytes(function.name.as_bytes(), &mut exports);
            exports.push(0x00);
            wasm_leb(index, &mut exports);
            let body = [&[0x00][..], &function.body, &[0x0b]].concat();
            wasm_bytes(&body, &mut code);
        }
        let mut module = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        for (id, section) in [
            (1, &types),
            (2, &imports),
            (3, &declared),
            (4, &self.tables),
            (5, &self.memory),
            (6, &self.globals),
            (7, &exports),
            (10, &code),
        ] {
            if section.is_empty() || (id == 2 && self.imports.is_empty()) {
                continue;
            }
            module.push(id);
            wasm_bytes(section, &mut module);
        }
        module
    }
}

fn wasm_leb(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let byte = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn wasm_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    wasm_leb(bytes.len(), out);
    out.extend_from_slice(bytes);
}

/// One plugin module per WebAssembly feature, with a further function that uses it.
#[derive(Clone, Debug)]
pub struct WasmFeatureModule {
    /// The feature, as its proposal names it.
    pub feature: &'static str,
    /// Whether plugin modules may use it.
    pub allowed: bool,
    /// The module's binary.
    pub bytes: Vec<u8>,
}

/// The features plugin modules may use and the ones they may not, one module each.
#[must_use]
pub fn wasm_feature_modules() -> Vec<WasmFeatureModule> {
    const V128: u8 = 0x7b;
    const SELF: u8 = 9;
    let v128_zero = [&[0xfd, 0x0c][..], &[0; 16]].concat();
    let relaxed = [&v128_zero[..], &[0xfd, 0x81, 0x02]].concat();
    let cases: [(&'static str, bool, &[u8], &[u8]); 15] = [
        ("SIMD128", true, &[V128], &v128_zero),
        (
            "bulk memory",
            true,
            &[],
            &[0x41, 0x00, 0x41, 0x00, 0x41, 0x00, 0xfc, 0x0b, 0x00],
        ),
        ("reference types", true, &[FUNCREF], &[0xd0, 0x70]),
        ("multi-value", true, &[I32, I32], &[0x41, 0x00, 0x41, 0x00]),
        ("sign extension", true, &[I32], &[0x41, 0x00, 0xc0]),
        (
            "saturating float-to-int",
            true,
            &[I32],
            &[0x43, 0x00, 0x00, 0x00, 0x00, 0xfc, 0x00],
        ),
        ("tail calls", true, &[], &[0x12, SELF]),
        ("extended constant expressions", true, &[], &[]),
        ("relaxed SIMD", false, &[V128], &relaxed),
        (
            "threads",
            false,
            &[I32],
            &[0x41, 0x00, 0xfe, 0x10, 0x02, 0x00],
        ),
        ("exceptions", false, &[], &[0x1f, 0x40, 0x00, 0x0b]),
        ("GC", false, &[], &[0xd0, 0x6e, 0x1a]),
        ("externref", false, &[], &[0xd0, 0x6f, 0x1a]),
        (
            "typed function references",
            false,
            &[],
            &[0xd0, 0x70, 0xd4, 0x1a],
        ),
        (
            "wide arithmetic",
            false,
            &[I64, I64],
            &[0x42, 0x00, 0x42, 0x00, 0x42, 0x00, 0x42, 0x00, 0xfc, 0x13],
        ),
    ];
    cases
        .into_iter()
        .map(|(feature, allowed, results, body)| {
            let mut module = WasmPluginModule::default();
            module.functions.push(WasmFunction {
                name: "feature",
                params: Vec::new(),
                results: results.to_vec(),
                body: body.to_vec(),
            });
            if feature == "extended constant expressions" {
                module.globals = vec![0x01, I32, 0x00, 0x41, 0x01, 0x41, 0x02, 0x6a, 0x0b];
            }
            WasmFeatureModule {
                feature,
                allowed,
                bytes: module.bytes(),
            }
        })
        .collect()
}
