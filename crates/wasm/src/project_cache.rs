//! What a replacement project invalidates in the binding's media caches.

pub(crate) use alpha2_engine::{StalePresentations, stale_presentations, stale_sources};

pub(crate) fn grown_sources<'a>(
    previous: &'a alpha2_engine::EngineProject,
    next: &'a alpha2_engine::EngineProject,
) -> std::collections::HashSet<&'a str> {
    previous
        .source_reductions()
        .grown_in(next.source_reductions())
        .map(alpha2_media::SourceId::as_str)
        .collect()
}
