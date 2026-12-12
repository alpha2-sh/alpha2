//! Test extractor with two `lazy: true` pinned resources (`mode_a.bin` and `mode_b.bin`) gated by
//! `params.mode`. Verifies that only the matched mode's resource is present and the unmatched one
//! reads as absent.

use alpha2_plugin_sdk::{Context, Emitter, Error, Extractor, Host};

/// The lazy-mode test extractor.
pub struct LazyMode {
    start: i64,
    end: i64,
    report: String,
}

impl Extractor for LazyMode {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        if let Some(unknown) = context.params.keys().find(|key| key.as_str() != "mode") {
            return Err(Error(format!("unknown param {unknown}")));
        }
        let mode = match context.params.get("mode") {
            None => "a",
            Some(value) => value
                .as_str()
                .ok_or_else(|| Error("params.mode must be a string".to_owned()))?,
        };
        let (expected_name, absent_name) = match mode {
            "a" => ("mode_a.bin", "mode_b.bin"),
            "b" => ("mode_b.bin", "mode_a.bin"),
            other => return Err(Error(format!("unsupported mode {other:?}"))),
        };
        let expected = host.resource(expected_name).ok_or_else(|| {
            Error(format!(
                "expected lazy resource {expected_name} to be present for mode {mode:?}"
            ))
        })?;
        if host.resource(absent_name).is_some() {
            return Err(Error(format!(
                "unmatched lazy resource {absent_name} must be absent for mode {mode:?}"
            )));
        }
        let payload = std::str::from_utf8(&expected)
            .map_err(|error| Error(format!("resource {expected_name} is not UTF-8: {error}")))?
            .trim();
        Ok(Self {
            start: context.range.start,
            end: context.range.end,
            report: format!("{mode}:{payload}"),
        })
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        out.word("selected", self.start, self.end, &self.report, None);
        Ok(())
    }
}

alpha2_plugin_sdk::export_extractor!(LazyMode);

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use alpha2_plugin_abi::records::Record;
    use alpha2_plugin_abi::status;
    use alpha2_plugin_sdk::testing::Instance;

    use super::*;

    fn context(params: &str) -> String {
        format!(
            r#"{{
                "range": {{ "start": 0, "end": 4000 }},
                "passes": [{{ "start": 0, "direction": "forward" }}],
                "from": "timeline",
                "video": {{ "size": 32, "format": "luma8" }},
                "audio": null,
                "frame_rate": null,
                "params": {params}
            }}"#
        )
    }

    #[test]
    fn reads_matched_mode_and_refuses_unmatched() {
        let mut resources = HashMap::new();
        resources.insert("mode_a.bin".to_owned(), b"lazy-mode-payload-a\n".to_vec());
        // SAFETY: the plugin's own entry returns its static table.
        let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), resources) };
        assert_eq!(plugin.begin(&context(r#"{ "mode": "a" }"#)), status::OK);
        assert_eq!(plugin.end(), status::OK);
        assert_eq!(
            plugin.take().records,
            vec![Record::Word {
                output: 0,
                start: 0,
                end: 4000,
                text: "a:lazy-mode-payload-a".to_owned(),
                speaker: None,
            }]
        );
    }

    #[test]
    fn fails_if_unmatched_resource_was_supplied() {
        let mut resources = HashMap::new();
        resources.insert("mode_a.bin".to_owned(), b"lazy-mode-payload-a\n".to_vec());
        resources.insert("mode_b.bin".to_owned(), b"lazy-mode-payload-b\n".to_vec());
        // SAFETY: the plugin's own entry returns its static table.
        let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), resources) };
        assert_eq!(plugin.begin(&context(r#"{ "mode": "a" }"#)), status::FAILED);
    }
}
