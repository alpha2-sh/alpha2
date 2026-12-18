#![no_main]

use alpha2_diagnose::{Applicability, Path, fix, read, write};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let root = Path::root("doc");
    let read = read::json(text, &root);
    if serde_json::from_str::<serde_json::Value>(text).is_ok() {
        assert!(read.diagnostics.is_empty(), "{:?}", read.diagnostics);
        let tree = read.tree.as_ref().expect("a valid text has a tree");
        let (written, _) = write::json(tree, &root);
        let again = read::json(&written, &root);
        assert!(again.diagnostics.is_empty());
        assert!(again.tree.expect("tree").same_document(tree));
    }
    let fixable = read.diagnostics.iter().all(|diagnostic| {
        diagnostic
            .fixes
            .iter()
            .any(|fix| fix.applicability == Applicability::Certain)
    });
    if fixable && read.dropped == 0 && read.recovered() {
        let edits = fix::certain(&read.diagnostics).flat_map(|fix| &fix.edits);
        if let Ok(fixed) = fix::apply_text(text, edits) {
            let again = read::json(&fixed, &root);
            assert!(
                again.diagnostics.is_empty(),
                "{fixed:?}: {:?}",
                again.diagnostics
            );
        }
    }
});
