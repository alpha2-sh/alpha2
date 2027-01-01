//! Checks the artifacts. A wasm module must validate with the features the loaders accept, import
//! only the `alpha2` host functions, and export every `alpha2-plugin/1` function. A Windows library
//! must not need the Visual C++ runtime.

use object::LittleEndian as LE;
use object::read::pe::{ImageNtHeaders, PeFile, PeFile32, PeFile64, optional_header_magic};
use wasmparser::{Parser, Payload, TypeRef, Validator, WasmFeatures};

const IMPORTS: [&str; 5] = ["emit", "resource_size", "resource_read", "fail", "log"];
const EXPORTS: [&str; 10] = [
    "memory",
    "alpha2_abi",
    "alpha2_alloc",
    "alpha2_free",
    "alpha2_describe",
    "alpha2_begin",
    "alpha2_pass",
    "alpha2_video",
    "alpha2_audio",
    "alpha2_end",
];

/// Mirrors `alpha2_engine::extract::allowed_wasm_features`.
fn features() -> WasmFeatures {
    (WasmFeatures::WASM2 | WasmFeatures::TAIL_CALL | WasmFeatures::EXTENDED_CONST)
        - WasmFeatures::GC_TYPES
}

/// # Errors
/// Why `module` is not a plugin module this ABI loads.
pub fn wasm_module(module: &[u8]) -> Result<(), String> {
    Validator::new_with_features(features())
        .validate_all(module)
        .map_err(|error| {
            format!("the module uses a feature plugins may not use, or is invalid: {error}")
        })?;
    let mut exports = Vec::new();
    for payload in Parser::new(0).parse_all(module) {
        match payload.map_err(|error| error.to_string())? {
            Payload::ImportSection(section) => {
                for import in section.into_imports() {
                    let import = import.map_err(|error| error.to_string())?;
                    if import.module != "alpha2" || !IMPORTS.contains(&import.name) {
                        return Err(format!(
                            "the module imports {}.{}; plugins import only alpha2.{{{}}}",
                            import.module,
                            import.name,
                            IMPORTS.join(", ")
                        ));
                    }
                    if !matches!(import.ty, TypeRef::Func(_)) {
                        return Err(format!(
                            "alpha2.{} is imported as a non-function",
                            import.name
                        ));
                    }
                }
            }
            Payload::ExportSection(section) => {
                for export in section {
                    exports.push(export.map_err(|error| error.to_string())?.name.to_owned());
                }
            }
            _ => {}
        }
    }
    let missing = EXPORTS
        .iter()
        .filter(|name| !exports.iter().any(|export| export == *name))
        .copied()
        .collect::<Vec<_>>();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("the module does not export {}", missing.join(", ")))
    }
}

fn is_visual_cpp_runtime(library: &str) -> bool {
    let library = library.to_ascii_lowercase();
    // `msvcrt.dll` and `msvcp_win.dll` are part of Windows; the redistributed names carry a version.
    library == "ucrtbased.dll"
        || ["vcruntime", "msvcp", "msvcr", "concrt", "vcomp", "vccorlib"]
            .iter()
            .any(|family| {
                library
                    .strip_prefix(family)
                    .is_some_and(|rest| rest.starts_with(|next: char| next.is_ascii_digit()))
            })
}

fn name_addresses<Pe: ImageNtHeaders>(file: &PeFile<'_, Pe>) -> object::Result<Vec<u32>> {
    let mut names = Vec::new();
    if let Some(table) = file.import_table()? {
        for import in table.descriptors()? {
            names.push(import?.name.get(LE));
        }
    }
    if let Some(table) = file.delay_load_import_table()? {
        for import in table.descriptors()? {
            names.push(import?.dll_name_rva.get(LE));
        }
    }
    Ok(names)
}

fn imported_libraries<Pe: ImageNtHeaders>(
    library: &[u8],
    file: &PeFile<'_, Pe>,
) -> Result<Vec<String>, String> {
    let sections = file.section_table();
    name_addresses(file)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|address| {
            let text = sections
                .pe_data_at(library, address)
                .and_then(|data| data.split_inclusive(|byte| *byte == 0).next())
                .and_then(|text| text.strip_suffix(&[0]))
                .ok_or("an imported library has no name")?;
            Ok(String::from_utf8_lossy(text).into_owned())
        })
        .collect()
}

/// # Errors
/// Why `library`, the contents of `file`, does not load on every Windows.
pub fn windows_library(file: &str, library: &[u8]) -> Result<(), String> {
    let imports = match optional_header_magic(library) {
        Ok(object::pe::IMAGE_NT_OPTIONAL_HDR32_MAGIC) => PeFile32::parse(library)
            .map_err(|error| error.to_string())
            .and_then(|pe| imported_libraries(library, &pe)),
        _ => PeFile64::parse(library)
            .map_err(|error| error.to_string())
            .and_then(|pe| imported_libraries(library, &pe)),
    }
    .map_err(|error| format!("{file} is not a whole Windows library: {error}"))?;
    let runtime = imports
        .into_iter()
        .filter(|import| is_visual_cpp_runtime(import))
        .collect::<Vec<_>>();
    if runtime.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{file} imports {}, which Windows does not ship; link the Visual C++ runtime \
             statically (/MT), also in the plugin's C and C++ parts",
            runtime.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows_library_importing(imports: &[&str], delayed: &[&str]) -> Vec<u8> {
        const HEADERS: usize = 0x200;
        const SECTION: u32 = 0x1000;
        const IMPORT_SIZE: usize = 20;
        const DELAY_IMPORT_SIZE: usize = 32;
        let address = |offset: usize| SECTION + u32::try_from(offset).expect("small image");
        let delay_table = (imports.len() + 1) * IMPORT_SIZE;
        let mut section = vec![0; delay_table + (delayed.len() + 1) * DELAY_IMPORT_SIZE];
        let name_fields = (0..imports.len())
            .map(|index| index * IMPORT_SIZE + 12)
            .chain((0..delayed.len()).map(|index| delay_table + index * DELAY_IMPORT_SIZE + 4));
        for (field, name) in name_fields.zip(imports.iter().chain(delayed)) {
            let at = address(section.len());
            section[field..field + 4].copy_from_slice(&at.to_le_bytes());
            section.extend_from_slice(name.as_bytes());
            section.push(0);
        }
        let size = u32::try_from(section.len()).expect("small image");

        let mut image = vec![0; HEADERS];
        let mut put = |at: usize, bytes: &[u8]| image[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(0x3c, &0x40_u32.to_le_bytes());
        put(0x40, b"PE\0\0");
        let coff = 0x44;
        put(coff, &object::pe::IMAGE_FILE_MACHINE_AMD64.0.to_le_bytes());
        put(coff + 2, &1_u16.to_le_bytes());
        put(coff + 16, &240_u16.to_le_bytes());
        let optional = coff + 20;
        put(
            optional,
            &object::pe::IMAGE_NT_OPTIONAL_HDR64_MAGIC.to_le_bytes(),
        );
        put(optional + 108, &16_u32.to_le_bytes());
        let directory = |index: usize| optional + 112 + index * 8;
        put(directory(1), &SECTION.to_le_bytes());
        if !delayed.is_empty() {
            put(directory(13), &address(delay_table).to_le_bytes());
        }
        let header = optional + 240;
        put(header, b".rdata");
        put(header + 8, &size.to_le_bytes());
        put(header + 12, &SECTION.to_le_bytes());
        put(header + 16, &size.to_le_bytes());
        put(header + 20, &0x200_u32.to_le_bytes());
        image.extend_from_slice(&section);
        image
    }

    #[test]
    fn a_library_that_imports_the_visual_cpp_runtime_is_refused() {
        for (imports, delayed, named) in [
            (
                &["KERNEL32.dll", "VCRUNTIME140.dll"][..],
                &[][..],
                "VCRUNTIME140.dll",
            ),
            (&["VcRuntime140_1.DLL"], &[], "VcRuntime140_1.DLL"),
            (
                &["KERNEL32.dll"],
                &["USER32.dll", "msvcp140.dll"],
                "msvcp140.dll",
            ),
            (&["VCRUNTIME140D.dll"], &[], "VCRUNTIME140D.dll"),
            (&["ucrtbased.dll"], &[], "ucrtbased.dll"),
        ] {
            let error =
                windows_library("a_plugin.dll", &windows_library_importing(imports, delayed))
                    .expect_err(named);
            assert!(
                error.starts_with(&format!("a_plugin.dll imports {named}, ")),
                "{error}"
            );
        }
    }

    #[test]
    fn a_library_that_imports_what_windows_ships_is_taken() {
        let imports = [
            "KERNEL32.dll",
            "api-ms-win-crt-heap-l1-1-0.dll",
            "msvcrt.dll",
        ];
        assert_eq!(
            windows_library(
                "a_plugin.dll",
                &windows_library_importing(&imports, &["vulkan-1.dll"])
            ),
            Ok(())
        );
    }

    #[test]
    fn a_library_cut_anywhere_is_refused() {
        let image = windows_library_importing(&["KERNEL32.dll"], &["USER32.dll"]);
        for length in 0..image.len() {
            let error = windows_library("a_plugin.dll", &image[..length]).expect_err("refused");
            assert!(
                error.starts_with("a_plugin.dll is not a whole Windows library"),
                "{length}: {error}"
            );
        }
    }

    const HEADER: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

    /// A module with one function `() -> v128` whose body is `v128.const 0` and then `extra`.
    fn simd_module(extra: &[u8]) -> Vec<u8> {
        let mut body = vec![0x00, 0xfd, 0x0c];
        body.extend_from_slice(&[0; 16]);
        body.extend_from_slice(extra);
        body.push(0x0b);
        let mut module = HEADER.to_vec();
        module.extend_from_slice(&[0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7b]);
        module.extend_from_slice(&[0x03, 0x02, 0x01, 0x00]);
        let size = u8::try_from(body.len()).expect("small body");
        module.extend_from_slice(&[0x0a, size + 2, 0x01, size]);
        module.extend_from_slice(&body);
        module
    }

    fn refusal(module: &[u8]) -> String {
        wasm_module(module).expect_err("refused")
    }

    #[test]
    fn relaxed_simd_is_refused_and_plain_simd_is_not() {
        // `i32x4.relaxed_trunc_f32x4_s` is 0xfd 0x101.
        let relaxed = refusal(&simd_module(&[0xfd, 0x81, 0x02]));
        assert!(relaxed.contains("relaxed SIMD"), "{relaxed}");
        // Without it the module validates and fails only on the missing exports.
        let plain = refusal(&simd_module(&[]));
        assert!(
            plain.starts_with("the module does not export memory"),
            "{plain}"
        );
    }

    #[test]
    fn shared_memory_is_refused() {
        let mut module = HEADER.to_vec();
        // One memory, shared, minimum and maximum one page.
        module.extend_from_slice(&[0x05, 0x04, 0x01, 0x03, 0x01, 0x01]);
        let shared = refusal(&module);
        assert!(shared.contains("threads must be enabled"), "{shared}");
    }

    #[test]
    fn a_second_memory_and_a_64_bit_memory_are_refused() {
        let mut two = HEADER.to_vec();
        // Two memories of one page each.
        two.extend_from_slice(&[0x05, 0x05, 0x02, 0x00, 0x01, 0x00, 0x01]);
        let refused = refusal(&two);
        assert!(
            refused.starts_with("the module uses a feature"),
            "{refused}"
        );
        let mut wide = HEADER.to_vec();
        // One memory with the 64-bit flag, minimum one page.
        wide.extend_from_slice(&[0x05, 0x03, 0x01, 0x04, 0x01]);
        let refused = refusal(&wide);
        assert!(
            refused.starts_with("the module uses a feature"),
            "{refused}"
        );
    }

    #[test]
    fn only_alpha2_host_functions_are_imported() {
        let import = |module: &str, name: &str| {
            let mut entry = vec![u8::try_from(module.len()).expect("short")];
            entry.extend_from_slice(module.as_bytes());
            entry.push(u8::try_from(name.len()).expect("short"));
            entry.extend_from_slice(name.as_bytes());
            entry.extend_from_slice(&[0x00, 0x00]);
            let mut bytes = HEADER.to_vec();
            bytes.extend_from_slice(&[0x01, 0x04, 0x01, 0x60, 0x00, 0x00]);
            bytes.extend_from_slice(&[0x02, u8::try_from(entry.len() + 1).expect("short"), 0x01]);
            bytes.extend_from_slice(&entry);
            bytes
        };
        assert!(
            refusal(&import("wasi_snapshot_preview1", "fd_write"))
                .contains("imports wasi_snapshot_preview1.fd_write")
        );
        assert!(refusal(&import("alpha2", "clock")).contains("imports alpha2.clock"));
        assert!(refusal(&import("alpha2", "log")).starts_with("the module does not export"));
    }
}
