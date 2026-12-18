//! The plugin module check every wasm loader runs, and the caps written into a module's limits.

use std::fmt;

use alpha2_plugin_abi::wasm as names;
use wasmparser::{BinaryReader, Parser, Payload, RefType, TypeRef, Validator, WasmFeatures};

/// Elements all of a module's tables may hold together.
pub const MAX_TABLE_ELEMENTS: u64 = 1 << 20;

const PAGE_BYTES: u64 = 1 << 16;
const MAX_MEMORY32_PAGES: u64 = 1 << 16;

const HOST_FUNCTIONS: [&str; 5] = [
    names::EMIT,
    names::RESOURCE_SIZE,
    names::RESOURCE_READ,
    names::FAIL,
    names::LOG,
];

const TABLE_SECTION: u8 = 4;
const MEMORY_SECTION: u8 = 5;

/// Why a wasm plugin module was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ModuleError {
    /// The module uses a feature plugins may not use, or imports anything but the host functions.
    Unsupported(String),
    /// The bytes are not a valid module.
    Invalid(String),
    /// The module asks for more memory or table elements than the caps allow.
    Limit(String),
}

impl ModuleError {
    /// The plugin error code a loader answers: `PLUGIN_UNSUPPORTED_FEATURE`,
    /// `PLUGIN_LOAD_FAILED` or `PLUGIN_LIMIT`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "PLUGIN_UNSUPPORTED_FEATURE",
            Self::Invalid(_) => "PLUGIN_LOAD_FAILED",
            Self::Limit(_) => "PLUGIN_LIMIT",
        }
    }

    /// The refusal without its code.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Unsupported(message) | Self::Invalid(message) | Self::Limit(message) => message,
        }
    }
}

impl fmt::Display for ModuleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ModuleError {}

/// The WebAssembly features a plugin module may use: WebAssembly 2.0 (SIMD128 included), tail
/// calls and extended constant expressions. Relaxed SIMD, threads, shared memory, more than one
/// memory, 64-bit memory, exceptions, typed function references, GC and `externref` are left out.
#[must_use]
pub fn allowed_wasm_features() -> WasmFeatures {
    (WasmFeatures::WASM2 | WasmFeatures::TAIL_CALL | WasmFeatures::EXTENDED_CONST)
        - WasmFeatures::GC_TYPES
}

fn invalid(error: &wasmparser::BinaryReaderError) -> ModuleError {
    ModuleError::Invalid(format!("the module is not valid: {error}"))
}

fn too_many_table_elements() -> ModuleError {
    ModuleError::Limit(format!(
        "the plugin needed more than {MAX_TABLE_ELEMENTS} table elements"
    ))
}

fn checked_table_elements(module: &[u8]) -> Result<u64, ModuleError> {
    if let Err(error) = Validator::new_with_features(allowed_wasm_features()).validate_all(module) {
        return Err(
            if Validator::new_with_features(WasmFeatures::all())
                .validate_all(module)
                .is_ok()
            {
                ModuleError::Unsupported(format!(
                    "the module uses a feature plugins may not use; they may use WebAssembly 2.0, \
                     tail calls and extended constant expressions: {error}"
                ))
            } else {
                invalid(&error)
            },
        );
    }
    let mut table_elements = 0u64;
    for payload in Parser::new(0).parse_all(module) {
        match payload.map_err(|error| invalid(&error))? {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.map_err(|error| invalid(&error))?;
                    if import.module != names::IMPORT_MODULE
                        || !HOST_FUNCTIONS.contains(&import.name)
                        || !matches!(import.ty, TypeRef::Func(_))
                    {
                        return Err(ModuleError::Unsupported(format!(
                            "the module imports {}.{}; plugins import only the alpha2 host \
                             functions",
                            import.module, import.name
                        )));
                    }
                }
            }
            Payload::TableSection(section) => {
                for table in section {
                    let table = table.map_err(|error| invalid(&error))?;
                    table_elements = table_elements.saturating_add(table.ty.initial);
                }
            }
            _ => {}
        }
    }
    if table_elements > MAX_TABLE_ELEMENTS {
        return Err(too_many_table_elements());
    }
    Ok(table_elements)
}

/// Checks a plugin module as every loader does before it compiles it.
///
/// # Errors
/// [`ModuleError::Unsupported`] for a feature outside [`allowed_wasm_features`] or an import
/// other than the `alpha2` host functions; [`ModuleError::Invalid`] for bytes that are not a
/// valid module; [`ModuleError::Limit`] for tables that start with more than
/// [`MAX_TABLE_ELEMENTS`] elements together.
pub fn check_plugin_module(module: &[u8]) -> Result<(), ModuleError> {
    checked_table_elements(module).map(|_| ())
}

/// Checks `module` as [`check_plugin_module`] does and returns it with its memory's maximum at
/// most `memory_bytes` and each table's maximum at most what [`MAX_TABLE_ELEMENTS`] leaves once
/// the other tables hold their initial elements, so that growth past a cap fails inside the
/// module. A smaller maximum the module declares is kept.
///
/// # Errors
/// As [`check_plugin_module`], and [`ModuleError::Limit`] for a memory whose initial size is
/// past `memory_bytes`.
pub fn capped_plugin_module(module: &[u8], memory_bytes: u64) -> Result<Vec<u8>, ModuleError> {
    let table_elements = checked_table_elements(module)?;
    let memory_pages = (memory_bytes / PAGE_BYTES).min(MAX_MEMORY32_PAGES);
    let mut reader = BinaryReader::new(module, 0);
    let mut capped = Vec::with_capacity(module.len() + 16);
    capped.extend_from_slice(reader.read_bytes(8).map_err(|error| invalid(&error))?);
    while !reader.eof() {
        let start = reader.current_position();
        let id = reader.read_u8().map_err(|error| invalid(&error))?;
        let size = reader.read_var_u32().map_err(|error| invalid(&error))?;
        let content_offset = reader.original_position();
        let content = reader
            .read_bytes(usize::try_from(size).unwrap_or(usize::MAX))
            .map_err(|error| invalid(&error))?;
        let replaced = match id {
            MEMORY_SECTION => Some(capped_memories(
                content,
                content_offset,
                memory_bytes,
                memory_pages,
            )?),
            TABLE_SECTION => Some(capped_tables(content, content_offset, table_elements)?),
            _ => None,
        };
        match replaced {
            Some(section) => {
                capped.push(id);
                write_leb(
                    &mut capped,
                    u64::try_from(section.len()).unwrap_or(u64::MAX),
                );
                capped.extend_from_slice(&section);
            }
            None => capped.extend_from_slice(&module[start..reader.current_position()]),
        }
    }
    Ok(capped)
}

fn capped_memories(
    content: &[u8],
    offset: u64,
    memory_bytes: u64,
    memory_pages: u64,
) -> Result<Vec<u8>, ModuleError> {
    let mut reader = BinaryReader::new(content, offset);
    let count = reader.read_var_u32().map_err(|error| invalid(&error))?;
    let mut section = Vec::with_capacity(content.len() + 16);
    write_leb(&mut section, count.into());
    for _ in 0..count {
        let memory = reader
            .read::<wasmparser::MemoryType>()
            .map_err(|error| invalid(&error))?;
        if memory.memory64 || memory.shared || memory.page_size_log2.is_some() {
            return Err(ModuleError::Unsupported(
                "the module's memory is not a plain 32-bit memory".to_owned(),
            ));
        }
        if memory.initial > memory_pages {
            return Err(ModuleError::Limit(format!(
                "the plugin needed more than {memory_bytes} bytes of memory"
            )));
        }
        let maximum = memory
            .maximum
            .unwrap_or(MAX_MEMORY32_PAGES)
            .min(memory_pages);
        section.push(0x01);
        write_leb(&mut section, memory.initial);
        write_leb(&mut section, maximum);
    }
    Ok(section)
}

fn capped_tables(content: &[u8], offset: u64, table_elements: u64) -> Result<Vec<u8>, ModuleError> {
    let mut reader = BinaryReader::new(content, offset);
    let count = reader.read_var_u32().map_err(|error| invalid(&error))?;
    let mut section = Vec::with_capacity(content.len() + 16);
    write_leb(&mut section, count.into());
    for _ in 0..count {
        let start = reader.current_position();
        reader.read::<RefType>().map_err(|error| invalid(&error))?;
        let element_type = &content[start..reader.current_position()];
        let flags = reader.read_u8().map_err(|error| invalid(&error))?;
        if flags & !0x01 != 0 {
            return Err(ModuleError::Unsupported(
                "the module's table is not a plain 32-bit table".to_owned(),
            ));
        }
        let initial = u64::from(reader.read_var_u32().map_err(|error| invalid(&error))?);
        let declared = if flags & 0x01 == 0 {
            u64::from(u32::MAX)
        } else {
            u64::from(reader.read_var_u32().map_err(|error| invalid(&error))?)
        };
        let others = table_elements
            .checked_sub(initial)
            .ok_or_else(too_many_table_elements)?;
        let maximum = declared.min(MAX_TABLE_ELEMENTS - others);
        section.extend_from_slice(element_type);
        section.push(0x01);
        write_leb(&mut section, initial);
        write_leb(&mut section, maximum);
    }
    Ok(section)
}

fn write_leb(out: &mut Vec<u8>, mut value: u64) {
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

#[cfg(test)]
#[path = "wasm_module_tests.rs"]
mod tests;
