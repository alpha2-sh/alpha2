//! Readers from text to a tree. Each reader is a module; JSON is the first.

mod json;

pub use json::{MAX_DEPTH, json};

use crate::diagnostic::Diagnostic;
use crate::path::Path;
use crate::tree::Node;

/// What a reader answers.
#[derive(Clone, Debug)]
pub struct Read {
    /// The document as read, recovered where the text needed it; `None` when nothing could be
    /// read.
    pub tree: Option<Node>,
    /// One `syntax.*` diagnostic per recovery, in text order: at most
    /// [`crate::Collector::DEFAULT_CAPACITY`], and only while the keys of their paths together
    /// hold no more bytes than the text.
    pub diagnostics: Vec<Diagnostic>,
    /// The recoveries past those limits, counted and not kept.
    pub dropped: usize,
    /// The innermost array or object the text ended or broke off inside. The reader closed it
    /// and every container around it; a missing field there is the cut, not a mistake of its
    /// own.
    pub incomplete: Option<Path>,
}

impl Read {
    /// Whether the text needed any recovery, so the document as written is not valid.
    #[must_use]
    pub fn recovered(&self) -> bool {
        !self.diagnostics.is_empty() || self.dropped > 0
    }
}

#[cfg(test)]
mod tests;
