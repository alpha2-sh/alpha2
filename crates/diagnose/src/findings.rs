//! What one layer of a diagnosis keeps of the problems it finds.

use crate::diagnostic::{Collector, Diagnostic};
use crate::path::{Path, Segment};
use crate::shape::Finding;

const LEAST_KEY_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct Budget {
    admitted: usize,
    dropped: usize,
    key_bytes: usize,
    most_key_bytes: usize,
}

impl Budget {
    pub fn for_text(length: usize) -> Self {
        Self {
            admitted: 0,
            dropped: 0,
            key_bytes: 0,
            most_key_bytes: length.max(LEAST_KEY_BYTES),
        }
    }

    pub fn admits(&mut self, path: &Path, key: Option<&str>) -> bool {
        let key_bytes = self.key_bytes + key_bytes(path) + key.map_or(0, str::len);
        let fits = self.admitted == 0
            || (self.admitted < Collector::DEFAULT_CAPACITY && key_bytes <= self.most_key_bytes);
        if fits {
            self.admitted += 1;
            self.key_bytes = key_bytes;
        } else {
            self.dropped += 1;
        }
        fits
    }

    pub const fn dropped(&self) -> usize {
        self.dropped
    }
}

fn key_bytes(path: &Path) -> usize {
    path.segments()
        .iter()
        .map(|segment| match segment {
            Segment::Key(key) => key.len(),
            Segment::Index(_) => 0,
        })
        .sum()
}

/// The findings of one layer of a diagnosis, kept within a budget: at most
/// [`Collector::DEFAULT_CAPACITY`], whose paths together hold at most as many bytes of keys as
/// the text is long, or 256 KiB for a shorter text. The first one always fits; the ones past
/// the budget are counted.
#[derive(Clone, Debug)]
pub struct Findings {
    kept: Vec<Finding>,
    budget: Budget,
}

impl Findings {
    /// No findings yet, for a text of `length` bytes.
    #[must_use]
    pub fn for_text(length: usize) -> Self {
        Self {
            kept: Vec::new(),
            budget: Budget::for_text(length),
        }
    }

    /// Adds the finding `build` makes at `path`, or counts it without building it.
    pub fn add(&mut self, path: &Path, build: impl FnOnce() -> Finding) {
        self.add_below(path, None, build);
    }

    pub(crate) fn add_below(
        &mut self,
        path: &Path,
        key: Option<&str>,
        build: impl FnOnce() -> Finding,
    ) {
        if self.budget.admits(path, key) {
            self.kept.push(build());
        }
    }

    /// Adds a finding, or counts it.
    pub fn push(&mut self, finding: Finding) {
        if self.budget.admits(&finding.diagnostic.path, None) {
            self.kept.push(finding);
        }
    }

    /// Adds a diagnostic without schema context, or counts it.
    pub fn push_bare(&mut self, diagnostic: Diagnostic) {
        self.push(Finding::bare(diagnostic));
    }

    /// Counts `count` more that were found and not kept.
    pub const fn add_dropped(&mut self, count: usize) {
        self.budget.dropped += count;
    }

    pub(crate) fn absorb(&mut self, other: Self) {
        self.add_dropped(other.dropped());
        for finding in other.kept {
            self.push(finding);
        }
    }

    /// How many were found, kept or not.
    #[must_use]
    pub fn found(&self) -> usize {
        self.kept.len() + self.budget.dropped
    }

    /// The findings kept, in the order they were found.
    #[must_use]
    pub fn kept(&self) -> &[Finding] {
        &self.kept
    }

    /// How many were counted and not kept.
    #[must_use]
    pub const fn dropped(&self) -> usize {
        self.budget.dropped()
    }

    /// The findings kept, in the order they were found.
    #[must_use]
    pub fn into_kept(self) -> Vec<Finding> {
        self.kept
    }
}

#[cfg(test)]
mod tests {
    use super::{Findings, LEAST_KEY_BYTES};
    use crate::codes::SHAPE_NO_FORM;
    use crate::{Diagnostic, Path};

    fn bare(path: &Path) -> crate::shape::Finding {
        crate::shape::Finding::bare(Diagnostic::new(&SHAPE_NO_FORM, path.clone(), "wrong"))
    }

    #[test]
    fn the_first_finding_fits_whatever_its_path() {
        let path = Path::root("doc").key("K".repeat(2 * LEAST_KEY_BYTES));
        let mut findings = Findings::for_text(10);
        findings.push(bare(&path));
        findings.add(&path, || panic!("built past the budget"));
        assert_eq!((findings.kept().len(), findings.dropped()), (1, 1));
        assert_eq!(findings.found(), 2);
    }

    #[test]
    fn a_thousand_findings_with_ordinary_paths_fit_a_small_text() {
        let path = Path::root("doc").key("K".repeat(200));
        let mut findings = Findings::for_text(10);
        for _ in 0..1000 {
            findings.push(bare(&path));
        }
        assert_eq!((findings.kept().len(), findings.dropped()), (1000, 0));
        findings.add(&path, || panic!("built past the budget"));
        assert_eq!((findings.kept().len(), findings.dropped()), (1000, 1));
    }

    #[test]
    fn a_long_text_has_room_for_as_many_bytes_of_keys() {
        let path = Path::root("doc").key("K".repeat(LEAST_KEY_BYTES));
        let mut findings = Findings::for_text(3 * LEAST_KEY_BYTES);
        for _ in 0..5 {
            findings.push(bare(&path));
        }
        assert_eq!((findings.kept().len(), findings.dropped()), (3, 2));
    }
}
