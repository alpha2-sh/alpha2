//! One problem found in a document, and what can be done about it.

use serde::{Deserialize, Serialize};

use crate::path::Path;
use crate::tree::{Node, Span};

/// How serious a diagnostic is. Ordered from most to least serious.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// The engine refuses the document.
    Error,
    /// The engine accepts the document, but it is likely not what was meant.
    Warning,
    /// Information that helps the next step.
    Hint,
}

impl Severity {
    /// The lower-case name, as serialized.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Hint => "hint",
        }
    }
}

/// A kind of diagnostic: its stable name, severity, level and one sentence. Codes are the
/// contract a consumer switches on; messages are not.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Code {
    /// `layer.name`, such as `shape.unknown_field`.
    pub name: &'static str,
    /// The severity of every diagnostic of this code.
    pub severity: Severity,
    /// 1 for a fact the rules state, 2 for a heuristic, 3 for a reviewer's finding.
    pub level: u8,
    /// What the code means, in one sentence.
    pub summary: &'static str,
}

impl Code {
    /// The layer: the part of the name before the first `.`.
    #[must_use]
    pub fn layer(&self) -> &'static str {
        self.name.split('.').next().unwrap_or(self.name)
    }
}

/// The prefix of the codes a reviewer outside the engine uses for its findings.
pub const REVIEW_PREFIX: &str = "review.";

/// Whether a fix may be applied by a program without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    /// The document's meaning cannot change: a syntax recovery, an integer's spelling, a key
    /// spelt another way. The engine applies these when asked.
    Certain,
    /// Probably right, never applied by the engine.
    Likely,
}

/// One change to a document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Edit {
    /// Replaces bytes of the text the document was read from; the reader's fixes only.
    Text {
        /// Byte offset in the text.
        offset: usize,
        /// Bytes replaced.
        length: usize,
        /// What goes in their place.
        replacement: String,
    },
    /// Replaces the value at `path`.
    Replace {
        /// The value replaced.
        path: Path,
        /// The new value.
        value: Node,
    },
    /// Renames the key that ends `path`, keeping its value and place.
    RenameKey {
        /// The entry renamed.
        path: Path,
        /// The new key.
        to: String,
    },
    /// Removes the entry or item at `path`.
    Remove {
        /// What is removed.
        path: Path,
    },
    /// Adds `value` at `path`: a new key of an object, or an index of an array, the items from
    /// it on moved one up.
    Insert {
        /// Where the value goes; its parent exists.
        path: Path,
        /// The value.
        value: Node,
    },
    /// Moves the value at `from` to `to`, whose parent exists and which is not taken.
    Move {
        /// The value moved.
        from: Path,
        /// Where it goes.
        to: Path,
    },
}

impl Edit {
    /// The path an edit changes first; `None` for a text edit.
    #[must_use]
    pub const fn path(&self) -> Option<&Path> {
        match self {
            Self::Text { .. } => None,
            Self::Replace { path, .. }
            | Self::RenameKey { path, .. }
            | Self::Remove { path }
            | Self::Insert { path, .. } => Some(path),
            Self::Move { from, .. } => Some(from),
        }
    }
}

/// A way to fix a diagnostic: edits applied together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Fix {
    /// What the fix does, in a few words.
    pub title: String,
    /// Whether a program may apply it without asking.
    pub applicability: Applicability,
    /// The edits, applied together.
    pub edits: Vec<Edit>,
}

impl Fix {
    /// A fix that cannot change what the document means.
    #[must_use]
    pub fn certain(title: impl Into<String>, edits: Vec<Edit>) -> Self {
        Self {
            title: title.into(),
            applicability: Applicability::Certain,
            edits,
        }
    }

    /// A fix that is probably right.
    #[must_use]
    pub fn likely(title: impl Into<String>, edits: Vec<Edit>) -> Self {
        Self {
            title: title.into(),
            applicability: Applicability::Likely,
            edits,
        }
    }
}

/// A section of the schema reference: a topic and a definition, as
/// `schema/reference/index.json` names them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Reference {
    /// `project`, `compose`, `effects`, ...
    pub topic: String,
    /// The definition's name.
    pub definition: String,
}

/// One problem in a document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Diagnostic {
    /// The code, `layer.name`.
    pub code: String,
    /// How serious it is.
    pub severity: Severity,
    /// 1 for a fact, 2 for a heuristic, 3 for a reviewer's finding.
    pub level: u8,
    /// Where in the document. It names a value that exists in the document read.
    pub path: Path,
    /// Where in the text; absent for a document without text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    /// What is wrong, in one sentence.
    pub message: String,
    /// What to do about it; a guess says so.
    #[serde(default)]
    pub help: Vec<String>,
    /// Changes that fix it.
    #[serde(default)]
    pub fixes: Vec<Fix>,
    /// The section of the schema reference about the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<Reference>,
    /// The object it is about, by id: `{"type": "clip", "clip": "clip-1"}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Node>,
    /// How many places have this problem; the others are in `also`.
    #[serde(default = "one")]
    pub count: usize,
    /// Up to three other places with the same problem.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Path>,
    /// Fields the code defines: what was found, a limit, the parts of a lint issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Node>,
    /// Who found it, when not the engine: a host's or a reviewer's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The text of the value it is about, when asked for; at most 400 bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

const fn one() -> usize {
    1
}

impl Diagnostic {
    /// A diagnostic of one of the engine's codes.
    #[must_use]
    pub fn new(code: &'static Code, path: Path, message: impl Into<String>) -> Self {
        Self::external(code.name, code.severity, code.level, path, message)
    }

    /// A diagnostic of a code outside the engine's tables, such as a reviewer's `review.*`
    /// finding; give it an [`origin`](Self::origin).
    #[must_use]
    pub fn external(
        code: impl Into<String>,
        severity: Severity,
        level: u8,
        path: Path,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            level,
            path,
            span: None,
            message: message.into(),
            help: Vec::new(),
            fixes: Vec::new(),
            reference: None,
            subject: None,
            count: 1,
            also: Vec::new(),
            data: None,
            origin: None,
            excerpt: None,
        }
    }

    /// Sets the place in the text.
    #[must_use]
    pub const fn at(mut self, span: Option<Span>) -> Self {
        self.span = span;
        self
    }

    /// Adds a help line.
    #[must_use]
    pub fn help(mut self, line: impl Into<String>) -> Self {
        self.help.push(line.into());
        self
    }

    /// Adds a fix.
    #[must_use]
    pub fn fix(mut self, fix: Fix) -> Self {
        self.fixes.push(fix);
        self
    }

    /// Sets the reference section.
    #[must_use]
    pub fn reference(mut self, topic: impl Into<String>, definition: impl Into<String>) -> Self {
        self.reference = Some(Reference {
            topic: topic.into(),
            definition: definition.into(),
        });
        self
    }

    /// Sets the object it is about.
    #[must_use]
    pub fn subject(mut self, subject: Node) -> Self {
        self.subject = Some(subject);
        self
    }

    /// Sets the code's fields.
    #[must_use]
    pub fn data(mut self, data: Node) -> Self {
        self.data = Some(data);
        self
    }

    /// Sets who found it.
    #[must_use]
    pub fn origin(mut self, origin: impl Into<String>) -> Self {
        self.origin = Some(origin.into());
        self
    }

    /// Whether the code is `code`.
    #[must_use]
    pub fn is(&self, code: &Code) -> bool {
        self.code == code.name
    }

    /// Whether it is an error.
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// A field of [`data`](Self::data).
    #[must_use]
    pub fn datum(&self, key: &str) -> Option<&Node> {
        self.data.as_ref()?.get(key)
    }

    /// Whether some help line or fix already exists.
    #[must_use]
    pub fn has_advice(&self) -> bool {
        !self.help.is_empty() || !self.fixes.is_empty()
    }
}

/// Collects diagnostics up to a capacity and counts the ones past it.
#[derive(Clone, Debug)]
pub struct Collector {
    items: Vec<Diagnostic>,
    dropped: usize,
    capacity: usize,
}

impl Default for Collector {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}

impl Collector {
    /// The most diagnostics collected for one document by default.
    pub const DEFAULT_CAPACITY: usize = 1000;

    /// A collector that keeps at most `capacity` diagnostics.
    #[must_use]
    pub const fn new(capacity: usize) -> Self {
        Self {
            items: Vec::new(),
            dropped: 0,
            capacity,
        }
    }

    /// Adds a diagnostic, or counts it when full.
    pub fn push(&mut self, diagnostic: Diagnostic) {
        if self.items.len() < self.capacity {
            self.items.push(diagnostic);
        } else {
            self.dropped += 1;
        }
    }

    /// Counts `count` diagnostics not kept before they reached the collector.
    pub const fn add_dropped(&mut self, count: usize) {
        self.dropped += count;
    }

    /// Whether no more diagnostics are kept.
    #[must_use]
    pub const fn is_full(&self) -> bool {
        self.items.len() >= self.capacity
    }

    /// The diagnostics kept.
    #[must_use]
    pub fn items(&self) -> &[Diagnostic] {
        &self.items
    }

    /// The diagnostics kept, for change.
    pub fn items_mut(&mut self) -> &mut [Diagnostic] {
        &mut self.items
    }

    /// How many were not kept.
    #[must_use]
    pub const fn dropped(&self) -> usize {
        self.dropped
    }

    /// Whether an error was kept.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.items.iter().any(Diagnostic::is_error)
    }

    /// The diagnostics kept and the count of those dropped.
    #[must_use]
    pub fn into_parts(self) -> (Vec<Diagnostic>, usize) {
        (self.items, self.dropped)
    }
}

impl Extend<Diagnostic> for Collector {
    fn extend<I: IntoIterator<Item = Diagnostic>>(&mut self, items: I) {
        for item in items {
            self.push(item);
        }
    }
}
