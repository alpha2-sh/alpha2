use super::*;
use crate::extract::fixtures::{WasmPluginModule, wasm_feature_modules};
use wasmparser::{MemoryType, TableType};

const HEADER: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

fn section(id: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![id];
    write_leb(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

fn module(sections: &[Vec<u8>]) -> Vec<u8> {
    let mut out = HEADER.to_vec();
    for section in sections {
        out.extend_from_slice(section);
    }
    out
}

fn limits(initial: u64, maximum: Option<u64>) -> Vec<u8> {
    let mut out = vec![u8::from(maximum.is_some())];
    write_leb(&mut out, initial);
    if let Some(maximum) = maximum {
        write_leb(&mut out, maximum);
    }
    out
}

fn memory(initial: u64, maximum: Option<u64>) -> Vec<u8> {
    [&[0x01][..], &limits(initial, maximum)].concat()
}

fn with_memory(initial: u64, maximum: Option<u64>) -> Vec<u8> {
    WasmPluginModule {
        memory: memory(initial, maximum),
        ..WasmPluginModule::default()
    }
    .bytes()
}

fn with_tables(sizes: &[(u64, Option<u64>)]) -> Vec<u8> {
    WasmPluginModule {
        tables: tables(sizes),
        ..WasmPluginModule::default()
    }
    .bytes()
}

fn tables(tables: &[(u64, Option<u64>)]) -> Vec<u8> {
    let mut body = vec![u8::try_from(tables.len()).expect("few")];
    for (initial, maximum) in tables {
        body.push(0x70);
        body.extend(limits(*initial, *maximum));
    }
    body
}

fn memories_of(module: &[u8]) -> Vec<MemoryType> {
    Parser::new(0)
        .parse_all(module)
        .filter_map(|payload| match payload.expect("payload") {
            Payload::MemorySection(section) => {
                Some(section.into_iter().map(|memory| memory.expect("memory")))
            }
            _ => None,
        })
        .flatten()
        .collect()
}

fn tables_of(module: &[u8]) -> Vec<TableType> {
    Parser::new(0)
        .parse_all(module)
        .filter_map(|payload| match payload.expect("payload") {
            Payload::TableSection(section) => {
                Some(section.into_iter().map(|table| table.expect("table").ty))
            }
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn each_feature_is_allowed_or_unsupported_as_the_allowlist_says() {
    for case in wasm_feature_modules() {
        assert!(
            Validator::new_with_features(WasmFeatures::all())
                .validate_all(&case.bytes)
                .is_ok(),
            "{} is not a valid module",
            case.feature
        );
        match check_plugin_module(&case.bytes) {
            Ok(()) => assert!(case.allowed, "{} was accepted", case.feature),
            Err(error) => {
                assert!(!case.allowed, "{} was refused: {error}", case.feature);
                assert_eq!(error.code(), "PLUGIN_UNSUPPORTED_FEATURE", "{error}");
                assert!(error.message().contains("plugins may not use"), "{error}");
            }
        }
    }
}

#[test]
fn memories_past_one_or_not_plain_are_unsupported() {
    let refused = [
        (
            "a second memory",
            section(MEMORY_SECTION, &[0x02, 0x00, 0x01, 0x00, 0x01]),
        ),
        (
            "a 64-bit memory",
            section(MEMORY_SECTION, &[0x01, 0x04, 0x01]),
        ),
        (
            "a shared memory",
            section(MEMORY_SECTION, &[0x01, 0x03, 0x01, 0x01]),
        ),
    ];
    for (name, memory) in refused {
        let error = check_plugin_module(&module(&[memory])).expect_err(name);
        assert_eq!(
            error.code(),
            "PLUGIN_UNSUPPORTED_FEATURE",
            "{name}: {error}"
        );
    }
}

#[test]
fn imports_other_than_the_host_functions_are_unsupported() {
    let import = |module_name: &str, name: &str, kind: &[u8]| {
        let mut body = vec![0x01, u8::try_from(module_name.len()).expect("short")];
        body.extend_from_slice(module_name.as_bytes());
        body.push(u8::try_from(name.len()).expect("short"));
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(kind);
        module(&[section(1, &[0x01, 0x60, 0x00, 0x00]), section(2, &body)])
    };
    for (name, refused) in [
        ("wasi", import("wasi", "fd_read", &[0x00, 0x00])),
        ("another name", import("alpha2", "clock", &[0x00, 0x00])),
        ("a memory", import("alpha2", "log", &[0x02, 0x00, 0x01])),
    ] {
        let error = check_plugin_module(&refused).expect_err(name);
        assert_eq!(
            error.code(),
            "PLUGIN_UNSUPPORTED_FEATURE",
            "{name}: {error}"
        );
        assert!(
            error.message().contains("the alpha2 host functions"),
            "{error}"
        );
    }
}

const I32: u8 = 0x7f;

#[test]
fn a_module_that_is_not_one_of_the_plugin_abi_is_invalid() {
    let whole = WasmPluginModule::default().with_host_functions();
    assert_eq!(check_plugin_module(&whole.bytes()), Ok(()));
    let refused = |module: &WasmPluginModule| {
        let error = check_plugin_module(&module.bytes()).expect_err("refused");
        assert_eq!(error.code(), "PLUGIN_LOAD_FAILED", "{error}");
        error.message().to_owned()
    };
    let mut memoryless = whole.clone();
    memoryless.memory.clear();
    assert_eq!(refused(&memoryless), "the module exports no memory");
    for index in 0..whole.functions.len() {
        let name = whole.functions[index].name;
        let missing = format!("the module does not export the function {name}");
        let mut without = whole.clone();
        without.functions.remove(index);
        assert_eq!(refused(&without), missing);
        without.globals = vec![0x01, I32, 0x00, 0x41, 0x01, 0x0b];
        without.global_exports = vec![name];
        assert_eq!(refused(&without), missing);
        let mut other = whole.clone();
        other.functions[index].params.push(I32);
        assert_eq!(
            refused(&other),
            format!("the module's {name} has another type than alpha2-plugin/1")
        );
    }
    for index in 0..whole.imports.len() {
        let mut other = whole.clone();
        other.imports[index].params.pop();
        assert_eq!(
            refused(&other),
            format!(
                "the module's import {} has another type than alpha2-plugin/1",
                whole.imports[index].name
            )
        );
    }
}

#[test]
fn bytes_that_are_no_module_are_invalid() {
    for bytes in [
        &b"nope"[..],
        &HEADER[..4],
        &[&HEADER[..], &[0x0a, 0x05]].concat(),
    ] {
        let error = check_plugin_module(bytes).expect_err("invalid");
        assert_eq!(error.code(), "PLUGIN_LOAD_FAILED", "{error}");
        assert!(
            error.message().starts_with("the module is not valid: "),
            "{error}"
        );
    }
}

#[test]
fn all_tables_together_start_with_at_most_the_element_bound() {
    let half = MAX_TABLE_ELEMENTS / 2;
    assert_eq!(
        check_plugin_module(&with_tables(&[(half, None), (half, None)])),
        Ok(())
    );
    let error = check_plugin_module(&with_tables(&[(half, None), (half + 1, None)]))
        .expect_err("past the bound");
    assert_eq!(
        (error.code(), error.message()),
        (
            "PLUGIN_LIMIT",
            "the plugin needed more than 1048576 table elements"
        )
    );
}

#[test]
fn the_memory_maximum_is_capped_and_never_widened() {
    let cap = 16 * PAGE_BYTES;
    for (declared, expected) in [(None, 16), (Some(4), 4), (Some(17), 16), (Some(65_536), 16)] {
        let capped = capped_plugin_module(&with_memory(2, declared), cap).expect("capped");
        let memories = memories_of(&capped);
        assert_eq!(memories.len(), 1);
        assert_eq!(
            (memories[0].initial, memories[0].maximum),
            (2, Some(expected)),
            "{declared:?}"
        );
        assert_eq!(check_plugin_module(&capped), Ok(()));
    }
    let capped = capped_plugin_module(&with_memory(2, None), cap + PAGE_BYTES - 1).expect("capped");
    assert_eq!(memories_of(&capped)[0].maximum, Some(16));
}

#[test]
fn a_memory_that_starts_past_the_cap_is_a_limit() {
    let cap = 16 * PAGE_BYTES;
    assert!(capped_plugin_module(&with_memory(16, None), cap).is_ok());
    let error = capped_plugin_module(&with_memory(17, None), cap).expect_err("past");
    assert_eq!(
        (error.code(), error.message()),
        (
            "PLUGIN_LIMIT",
            "the plugin needed more than 1048576 bytes of memory"
        )
    );
}

#[test]
fn each_table_maximum_leaves_the_others_their_initial_elements() {
    let capped = capped_plugin_module(
        &with_tables(&[(10, None), (5, Some(100)), (0, Some(u64::from(u32::MAX)))]),
        PAGE_BYTES,
    )
    .expect("capped");
    let maxima: Vec<_> = tables_of(&capped)
        .iter()
        .map(|table| (table.initial, table.maximum))
        .collect();
    assert_eq!(
        maxima,
        [
            (10, Some(MAX_TABLE_ELEMENTS - 5)),
            (5, Some(100)),
            (0, Some(MAX_TABLE_ELEMENTS - 15)),
        ]
    );
}

#[test]
fn capping_keeps_every_other_section_byte_for_byte() {
    let custom = [
        &[0x00, 0x85, 0x80, 0x80, 0x80, 0x00, 0x01, b'n'][..],
        b"ame",
    ]
    .concat();
    let with = |table_maximum, memory_maximum| {
        let plugin = WasmPluginModule {
            tables: tables(&[(1, table_maximum)]),
            memory: memory(1, memory_maximum),
            ..WasmPluginModule::default().with_host_functions()
        }
        .bytes();
        [&plugin[..HEADER.len()], &custom, &plugin[HEADER.len()..]].concat()
    };
    let capped = capped_plugin_module(&with(None, None), 4 * PAGE_BYTES).expect("capped");
    assert_eq!(capped, with(Some(MAX_TABLE_ELEMENTS), Some(4)));
}

#[test]
fn every_allowed_feature_module_survives_capping() {
    for case in wasm_feature_modules()
        .into_iter()
        .filter(|case| case.allowed)
    {
        let capped = capped_plugin_module(&case.bytes, 1 << 20).expect(case.feature);
        assert_eq!(check_plugin_module(&capped), Ok(()), "{}", case.feature);
        assert_eq!(
            memories_of(&capped)[0].maximum,
            Some(16),
            "{}",
            case.feature
        );
    }
}

fn growing(tables_of: &[(u64, Option<u64>)], body: &[u8]) -> WasmPluginModule {
    WasmPluginModule {
        tables: if tables_of.is_empty() {
            Vec::new()
        } else {
            tables(tables_of)
        },
        ..WasmPluginModule::default()
            .with_host_functions()
            .with_body("alpha2_pass", body)
    }
}

const GROW_MEMORY: [u8; 4] = [0x41, 0x01, 0x40, 0x00];

fn export_names(module: &[u8]) -> Vec<String> {
    Parser::new(0)
        .parse_all(module)
        .filter_map(|payload| match payload.expect("payload") {
            Payload::ExportSection(section) => Some(
                section
                    .into_iter()
                    .map(|export| export.expect("export").name.to_owned())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn a_module_that_grows_exports_the_growth_flag_and_stays_valid() {
    let grow_table = |table| [0xd0, 0x70, 0x41, 0x01, 0xfc, 0x0f, table];
    let both = [
        &GROW_MEMORY[..],
        &[0x1a],
        &grow_table(1),
        &[0x1a],
        &grow_table(0),
    ]
    .concat();
    let two_tables = [(1, None), (2, None)];
    let mut with_global = growing(&[], &GROW_MEMORY);
    with_global.globals = vec![0x01, I32, 0x00, 0x41, 0x05, 0x0b];
    with_global.global_exports = vec!["five"];
    let mut with_no_globals = growing(&[], &GROW_MEMORY);
    with_no_globals.globals = vec![0x00];
    for (name, module) in [
        ("memory", growing(&[], &GROW_MEMORY)),
        ("an empty global section", with_no_globals),
        ("both", growing(&two_tables, &both)),
        ("a global of its own", with_global),
    ] {
        let capped = capped_plugin_module(&module.bytes(), 16 * PAGE_BYTES).expect(name);
        if let Err(error) =
            Validator::new_with_features(allowed_wasm_features()).validate_all(&capped)
        {
            panic!("{name}: {error}");
        }
        let mut names = export_names(&module.bytes());
        names.push("alpha2_growth_refused".to_owned());
        assert_eq!(export_names(&capped), names, "{name}");
    }
}

#[test]
fn a_module_that_exports_the_growth_flag_itself_is_invalid() {
    let mut module = growing(&[], &GROW_MEMORY);
    module.globals = vec![0x01, I32, 0x00, 0x41, 0x05, 0x0b];
    module.global_exports = vec!["alpha2_growth_refused"];
    let error = check_plugin_module(&module.bytes()).expect_err("refused");
    assert_eq!(error.code(), "PLUGIN_LOAD_FAILED", "{error}");
}

#[test]
fn instruction_offsets_of_a_changed_module_are_left_out() {
    let custom = |name: &str| {
        let mut body = vec![u8::try_from(name.len()).expect("short")];
        body.extend_from_slice(name.as_bytes());
        section(0, &body)
    };
    let kept = |body: &[u8]| {
        let module = [
            growing(&[], body).bytes(),
            custom("metadata.code.branch_hint"),
            custom("name"),
        ]
        .concat();
        let capped = capped_plugin_module(&module, PAGE_BYTES).expect("capped");
        Parser::new(0)
            .parse_all(&capped)
            .filter_map(|payload| match payload.expect("payload") {
                Payload::CustomSection(section) => Some(section.name().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(kept(&GROW_MEMORY), ["name"]);
    assert_eq!(kept(&[0x41, 0x00]), ["metadata.code.branch_hint", "name"]);
}
