//! What the pictures and the sound of a job lack, as its answer lists it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use alpha2_engine::{EngineProject, TextTextures};
use alpha2_host_media::recovery::DecodeReport;
use alpha2_host_media::video_stream::DroppedLayer;
use alpha2_host_pipeline::providers::{ProviderFiles, ProviderMedia, ProviderNotes};
use alpha2_media::SourceId;
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct DrawNotes {
    providers: Arc<ProviderNotes>,
    pub(crate) decode: Arc<DecodeReport>,
    families: BTreeSet<String>,
}

impl DrawNotes {
    pub(crate) fn provider_media(
        &self,
        snapshot: &EngineProject,
        files: ProviderFiles,
        fit: (u32, u32),
        budget: u64,
    ) -> Arc<ProviderMedia> {
        let registry = Arc::new(alpha2_extensions::Registry::with_defaults());
        let media = ProviderMedia::new(registry, snapshot, files, fit, budget);
        Arc::new(media.with_notes(Arc::clone(&self.providers)))
    }

    pub(crate) fn drew(
        &mut self,
        dropped: &BTreeMap<SourceId, DroppedLayer>,
        texts: &TextTextures,
    ) {
        for (source, dropped) in dropped {
            self.decode
                .note_dropped_layer(source, dropped.code, &dropped.reason);
        }
        self.families.extend(texts.unmatched_font_families());
    }

    pub(crate) fn write_into(&self, answer: &mut Value) {
        let (providers, omitted) = self.providers.to_json();
        answer["providerDiagnostics"] = providers;
        answer["providerDiagnosticsOmitted"] = json!(omitted);
        answer["decodeDiagnostics"] = Value::Array(self.decode.entries());
        answer["unmatchedFontFamilies"] = json!(self.families);
    }
}
