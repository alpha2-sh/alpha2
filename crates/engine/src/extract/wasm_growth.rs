//! Tells a browser host which growth its caps refused: V8 and the other engines only answer -1.

use std::ops::Range;

use wasmparser::{BinaryReader, FunctionBody, Operator, Parser, Payload};

use super::{MAX_TABLE_ELEMENTS, ModuleError, invalid, write_leb};

/// The exported global that a growth refused by a cap sets: 1 for memory, 2 for tables.
pub(super) const GROWTH_REFUSED: &str = "alpha2_growth_refused";

const CUSTOM_SECTION: u8 = 0;
const TYPE_SECTION: u8 = 1;
const FUNCTION_SECTION: u8 = 3;
const GLOBAL_SECTION: u8 = 6;
const EXPORT_SECTION: u8 = 7;
const CODE_SECTION: u8 = 10;

const I32: u8 = 0x7f;
const FUNCREF: u8 = 0x70;
const EMPTY_BLOCK: u8 = 0x40;
const END: u8 = 0x0b;
const IF: u8 = 0x04;
const CALL: u8 = 0x10;
const LOCAL_GET: u8 = 0x20;
const LOCAL_TEE: u8 = 0x22;
const GLOBAL_SET: u8 = 0x24;
const MEMORY_SIZE: [u8; 2] = [0x3f, 0x00];
const MEMORY_GROW: [u8; 2] = [0x40, 0x00];
const I32_CONST: u8 = 0x41;
const I64_CONST: u8 = 0x42;
const I32_EQ: u8 = 0x46;
const I64_GT_U: u8 = 0x56;
const I64_ADD: u8 = 0x7c;
const I64_EXTEND_I32_U: u8 = 0xad;
const TABLE_GROW: [u8; 2] = [0xfc, 0x0f];
const TABLE_SIZE: [u8; 2] = [0xfc, 0x10];

const MEMORY_REFUSED: u8 = 1;
const TABLES_REFUSED: u8 = 2;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Grown {
    Memory,
    Table(u32),
}

struct Site {
    grown: Grown,
    range: Range<usize>,
}

#[derive(Default)]
struct Survey {
    types: u32,
    functions: u32,
    tables: u32,
    globals: Option<u32>,
    bodies: Vec<(Range<usize>, Vec<Site>)>,
}

fn position(offset: u64) -> usize {
    usize::try_from(offset).unwrap_or(usize::MAX)
}

fn sites(body: &FunctionBody<'_>) -> Result<Vec<Site>, ModuleError> {
    let mut sites = Vec::new();
    let mut reader = body
        .get_operators_reader()
        .map_err(|error| invalid(&error))?;
    while !reader.eof() {
        let start = reader.original_position();
        let grown = match reader.read().map_err(|error| invalid(&error))? {
            Operator::MemoryGrow { .. } => Grown::Memory,
            Operator::TableGrow { table } => Grown::Table(table),
            _ => continue,
        };
        sites.push(Site {
            grown,
            range: position(start)..position(reader.original_position()),
        });
    }
    Ok(sites)
}

fn survey(module: &[u8]) -> Result<Survey, ModuleError> {
    let mut found = Survey::default();
    for payload in Parser::new(0).parse_all(module) {
        match payload.map_err(|error| invalid(&error))? {
            Payload::TypeSection(section) => found.types = section.count(),
            Payload::ImportSection(section) => {
                found.functions += u32::try_from(section.into_imports().count()).unwrap_or(0);
            }
            Payload::FunctionSection(section) => found.functions += section.count(),
            Payload::TableSection(section) => found.tables = section.count(),
            Payload::GlobalSection(section) => found.globals = Some(section.count()),
            Payload::CodeSectionEntry(body) => {
                let range = body.range();
                found
                    .bodies
                    .push((position(range.start)..position(range.end), sites(&body)?));
            }
            _ => {}
        }
    }
    Ok(found)
}

/// `module` with an exported global [`GROWTH_REFUSED`] that a growth past `memory_pages`, or past
/// the table elements all tables may hold, sets before its -1 is returned. A growth past a smaller
/// maximum of the module's own sets nothing. A module that never grows is returned as it is.
///
/// `module` has passed the plugin module check.
pub(super) fn with_growth_flag(module: Vec<u8>, memory_pages: u64) -> Result<Vec<u8>, ModuleError> {
    let survey = survey(&module)?;
    let mut grown: Vec<Grown> = Vec::new();
    for site in survey.bodies.iter().flat_map(|(_, sites)| sites) {
        if !grown.contains(&site.grown) {
            grown.push(site.grown);
        }
    }
    if grown.is_empty() {
        return Ok(module);
    }
    let added = u32::try_from(grown.len()).unwrap_or(u32::MAX);
    let flag = survey.globals.unwrap_or(0);
    let helper = |of: Grown| {
        let at = grown.iter().position(|kind| *kind == of).unwrap_or(0);
        survey.functions + u32::try_from(at).unwrap_or(u32::MAX)
    };

    let mut types = Vec::new();
    let mut declared = Vec::new();
    let mut helpers = Vec::new();
    for (index, kind) in (survey.types..).zip(&grown) {
        let params: &[u8] = match kind {
            Grown::Memory => &[I32],
            Grown::Table(_) => &[FUNCREF, I32],
        };
        types.push(0x60);
        write_sized(&mut types, params);
        write_sized(&mut types, &[I32]);
        write_leb(&mut declared, index.into());
        write_sized(
            &mut helpers,
            &helper_body(*kind, flag, survey.tables, memory_pages),
        );
    }
    let flag_global = [I32, 0x01, I32_CONST, 0x00, END];
    let mut flag_export = Vec::new();
    write_sized(&mut flag_export, GROWTH_REFUSED.as_bytes());
    flag_export.push(0x03);
    write_leb(&mut flag_export, flag.into());

    let mut out = Vec::with_capacity(module.len() + 256);
    let mut reader = BinaryReader::new(&module, 0);
    out.extend_from_slice(reader.read_bytes(8).map_err(|error| invalid(&error))?);
    while !reader.eof() {
        let start = reader.current_position();
        let id = reader.read_u8().map_err(|error| invalid(&error))?;
        let size = reader.read_var_u32().map_err(|error| invalid(&error))?;
        let content = reader
            .read_bytes(usize::try_from(size).unwrap_or(usize::MAX))
            .map_err(|error| invalid(&error))?;
        if id == EXPORT_SECTION && survey.globals.is_none() {
            out.push(GLOBAL_SECTION);
            write_sized(&mut out, &[&[0x01][..], &flag_global].concat());
        }
        let replaced = match id {
            TYPE_SECTION => appended(content, added, &types)?,
            FUNCTION_SECTION => appended(content, added, &declared)?,
            GLOBAL_SECTION => appended(content, 1, &flag_global)?,
            EXPORT_SECTION => appended(content, 1, &flag_export)?,
            CODE_SECTION => {
                let mut code = Vec::with_capacity(content.len() + 256);
                write_leb(
                    &mut code,
                    u64::try_from(survey.bodies.len()).unwrap_or(u64::MAX) + u64::from(added),
                );
                for (range, sites) in &survey.bodies {
                    let mut body = Vec::with_capacity(range.len() + 8 * sites.len());
                    let mut at = range.start;
                    for site in sites {
                        body.extend_from_slice(&module[at..site.range.start]);
                        body.push(CALL);
                        write_leb(&mut body, helper(site.grown).into());
                        at = site.range.end;
                    }
                    body.extend_from_slice(&module[at..range.end]);
                    write_sized(&mut code, &body);
                }
                code.extend_from_slice(&helpers);
                code
            }
            CUSTOM_SECTION if names_code_offsets(content) => continue,
            _ => {
                out.extend_from_slice(&module[start..reader.current_position()]);
                continue;
            }
        };
        out.push(id);
        write_sized(&mut out, &replaced);
    }
    Ok(out)
}

/// Whether a custom section addresses instructions by their offset in a function, as the
/// `metadata.code.*` sections of the tool conventions do.
fn names_code_offsets(content: &[u8]) -> bool {
    BinaryReader::new(content, 0)
        .read_string()
        .is_ok_and(|name| name.starts_with("metadata.code."))
}

fn appended(content: &[u8], added: u32, items: &[u8]) -> Result<Vec<u8>, ModuleError> {
    let mut reader = BinaryReader::new(content, 0);
    let count = reader.read_var_u32().map_err(|error| invalid(&error))?;
    let mut section = Vec::with_capacity(content.len() + items.len() + 5);
    write_leb(&mut section, u64::from(count) + u64::from(added));
    section.extend_from_slice(&content[reader.current_position()..]);
    section.extend_from_slice(items);
    Ok(section)
}

fn helper_body(kind: Grown, flag: u32, tables: u32, memory_pages: u64) -> Vec<u8> {
    let (delta, result, cap, refused) = match kind {
        Grown::Memory => (0, 1, memory_pages, MEMORY_REFUSED),
        Grown::Table(_) => (1, 2, MAX_TABLE_ELEMENTS, TABLES_REFUSED),
    };
    let mut body = vec![0x01, 0x01, I32];
    match kind {
        Grown::Memory => {
            body.extend_from_slice(&[LOCAL_GET, delta]);
            body.extend_from_slice(&MEMORY_GROW);
        }
        Grown::Table(table) => {
            body.extend_from_slice(&[LOCAL_GET, 0, LOCAL_GET, delta]);
            body.extend_from_slice(&TABLE_GROW);
            write_leb(&mut body, table.into());
        }
    }
    body.extend_from_slice(&[LOCAL_TEE, result, I32_CONST, 0x7f, I32_EQ, IF, EMPTY_BLOCK]);
    body.extend_from_slice(&[LOCAL_GET, delta, I64_EXTEND_I32_U]);
    match kind {
        Grown::Memory => {
            body.extend_from_slice(&MEMORY_SIZE);
            body.extend_from_slice(&[I64_EXTEND_I32_U, I64_ADD]);
        }
        Grown::Table(_) => {
            for table in 0..tables {
                body.extend_from_slice(&TABLE_SIZE);
                write_leb(&mut body, table.into());
                body.extend_from_slice(&[I64_EXTEND_I32_U, I64_ADD]);
            }
        }
    }
    body.push(I64_CONST);
    write_signed_leb(&mut body, cap);
    body.extend_from_slice(&[I64_GT_U, IF, EMPTY_BLOCK, I32_CONST, refused, GLOBAL_SET]);
    write_leb(&mut body, flag.into());
    body.extend_from_slice(&[END, END, LOCAL_GET, result, END]);
    body
}

fn write_sized(out: &mut Vec<u8>, bytes: &[u8]) {
    write_leb(out, u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    out.extend_from_slice(bytes);
}

/// A non-negative number as the signed LEB128 constants take, whose last byte keeps bit 6 clear.
fn write_signed_leb(out: &mut Vec<u8>, mut value: u64) {
    while value > 0x3f {
        out.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}
