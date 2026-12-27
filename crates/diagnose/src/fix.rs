//! Applying fixes: text edits to the text, path edits to the tree.

use std::collections::BTreeSet;

use crate::diagnostic::{Applicability, Diagnostic, Edit, Fix};
use crate::path::{Path, Segment};
use crate::tree::{Entry, Node, Span, Value};

/// Two edits that change one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    /// Byte offset where the edits meet.
    pub offset: usize,
}

/// `text` with the text edits applied; other edits are ignored.
///
/// # Errors
/// [`Overlap`] when two edits change overlapping bytes, or an edit lies outside the text or
/// splits a character.
pub fn apply_text<'e>(
    text: &str,
    edits: impl IntoIterator<Item = &'e Edit>,
) -> Result<String, Overlap> {
    let mut spans: Vec<(usize, usize, &str)> = edits
        .into_iter()
        .filter_map(|edit| match edit {
            Edit::Text {
                offset,
                length,
                replacement,
            } => Some((*offset, *length, replacement.as_str())),
            _ => None,
        })
        .collect();
    spans.sort_by_key(|&(offset, length, _)| (offset, length));
    for pair in spans.windows(2) {
        let (offset, length, _) = pair[0];
        if offset + length > pair[1].0 || (length == 0 && pair[1].1 == 0 && offset == pair[1].0) {
            return Err(Overlap { offset: pair[1].0 });
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (offset, length, replacement) in spans {
        let end = offset + length;
        if end > text.len() || !text.is_char_boundary(offset) || !text.is_char_boundary(end) {
            return Err(Overlap { offset });
        }
        out.push_str(&text[at..offset]);
        out.push_str(replacement);
        at = end;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

/// The certain fixes of `diagnostics`, in order.
pub fn certain(diagnostics: &[Diagnostic]) -> impl Iterator<Item = &Fix> {
    diagnostics
        .iter()
        .flat_map(|diagnostic| &diagnostic.fixes)
        .filter(|fix| fix.applicability == Applicability::Certain)
}

/// What [`apply`] did.
#[derive(Clone, Debug)]
pub struct Applied {
    /// The tree with the fixes applied.
    pub tree: Node,
    /// The fixes applied.
    pub applied: Vec<Fix>,
    /// The certain fixes not applied: two on one place, or one whose place is gone.
    pub skipped: Vec<Fix>,
}

fn paths(fix: &Fix) -> impl Iterator<Item = &Path> {
    fix.edits.iter().flat_map(|edit| match edit {
        Edit::Move { from, to } => vec![from, to],
        other => other.path().into_iter().collect(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owners {
    None,
    One(usize),
    Several,
}

impl Owners {
    fn with(self, other: Self) -> Self {
        match (self, other) {
            (Self::None, owners) | (owners, Self::None) => owners,
            (Self::One(a), Self::One(b)) if a == b => self,
            _ => Self::Several,
        }
    }

    fn other_than(self, fix: usize) -> bool {
        self != Self::None && self != Self::One(fix)
    }
}

struct Open<'p> {
    path: &'p Path,
    fix: usize,
    down_to_here: Owners,
    below: Owners,
}

fn close(open: &mut Vec<Open<'_>>, clashing: &mut [bool]) {
    let Some(closed) = open.pop() else {
        return;
    };
    clashing[closed.fix] |= closed.below.other_than(closed.fix);
    if let Some(parent) = open.last_mut() {
        parent.below = parent
            .below
            .with(closed.below)
            .with(Owners::One(closed.fix));
    }
}

fn clashing(fixes: &[&Fix]) -> Vec<bool> {
    let mut places: Vec<(&Path, usize)> = fixes
        .iter()
        .enumerate()
        .flat_map(|(index, fix)| paths(fix).map(move |path| (path, index)))
        .collect();
    places.sort_by_key(|(path, _)| (path.root_name(), path.segments()));
    let mut clashing = vec![false; fixes.len()];
    let mut open: Vec<Open<'_>> = Vec::new();
    for (path, fix) in places {
        while open.last().is_some_and(|top| !path.starts_with(top.path)) {
            close(&mut open, &mut clashing);
        }
        let above = open.last().map_or(Owners::None, |top| top.down_to_here);
        clashing[fix] |= above.other_than(fix);
        open.push(Open {
            path,
            fix,
            down_to_here: above.with(Owners::One(fix)),
            below: Owners::None,
        });
    }
    while !open.is_empty() {
        close(&mut open, &mut clashing);
    }
    clashing
}

fn order_key(fix: &Fix) -> Vec<std::cmp::Reverse<SortSegment>> {
    paths(fix)
        .next()
        .map(|path| {
            path.segments()
                .iter()
                .map(|segment| {
                    std::cmp::Reverse(match segment {
                        Segment::Key(key) => SortSegment::Key(key.clone()),
                        Segment::Index(index) => SortSegment::Index(*index),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SortSegment {
    Index(usize),
    Key(String),
}

/// Applies the certain path fixes to a copy of `tree`; two fixes on one place are both skipped.
/// Text edits are the reader's and already in the tree it read.
#[must_use]
pub fn apply(tree: &Node, fixes: &[Fix]) -> Applied {
    let certain: Vec<&Fix> = fixes
        .iter()
        .filter(|fix| fix.applicability == Applicability::Certain)
        .collect();
    let mut skipped = Vec::new();
    let mut chosen: Vec<&Fix> = Vec::new();
    for (fix, clashes) in certain.iter().zip(clashing(&certain)) {
        if clashes {
            skipped.push((*fix).clone());
        } else {
            chosen.push(fix);
        }
    }
    chosen.sort_by_cached_key(|fix| {
        let key = order_key(fix);
        (std::cmp::Reverse(key.len()), key)
    });
    let mut tree = tree.clone();
    let mut applied = Vec::new();
    for fix in chosen {
        let mut undos = Vec::new();
        if fix
            .edits
            .iter()
            .all(|edit| apply_edit(&mut tree, edit, &mut undos))
        {
            applied.push(fix.clone());
        } else {
            for undo in undos.into_iter().rev() {
                undo.apply(&mut tree);
            }
            skipped.push(fix.clone());
        }
    }
    Applied {
        tree,
        applied,
        skipped,
    }
}

enum Undo {
    Replace {
        path: Path,
        value: Node,
    },
    RenameKey {
        parent: Path,
        index: usize,
        key: String,
        key_span: Option<Span>,
    },
    PutEntry {
        parent: Path,
        index: usize,
        entry: Entry,
    },
    PutItem {
        parent: Path,
        index: usize,
        item: Node,
    },
    Take {
        parent: Path,
        index: usize,
    },
}

impl Undo {
    fn apply(self, tree: &mut Node) {
        let at = match &self {
            Self::Replace { path, .. } => path,
            Self::RenameKey { parent, .. }
            | Self::PutEntry { parent, .. }
            | Self::PutItem { parent, .. }
            | Self::Take { parent, .. } => parent,
        };
        let Some(node) = tree.at_mut(at) else {
            return;
        };
        match (self, &mut node.value) {
            (Self::Replace { value, .. }, _) => *node = value,
            (
                Self::RenameKey {
                    index,
                    key,
                    key_span,
                    ..
                },
                Value::Map(entries),
            ) => {
                entries[index].key = key;
                entries[index].key_span = key_span;
            }
            (Self::PutEntry { index, entry, .. }, Value::Map(entries)) => {
                entries.insert(index, entry);
            }
            (Self::PutItem { index, item, .. }, Value::List(items)) => items.insert(index, item),
            (Self::Take { index, .. }, Value::Map(entries)) => {
                entries.remove(index);
            }
            (Self::Take { index, .. }, Value::List(items)) => {
                items.remove(index);
            }
            _ => {}
        }
    }
}

fn split(path: &Path) -> Option<(Path, Segment)> {
    let mut parent = path.clone();
    let last = parent.pop()?;
    Some((parent, last))
}

fn take<'u>(tree: &mut Node, path: &Path, undos: &'u mut Vec<Undo>) -> Option<&'u Node> {
    let (parent, last) = split(path)?;
    let undo = match (&mut tree.at_mut(&parent)?.value, last) {
        (Value::Map(entries), Segment::Key(key)) => {
            let index = entries.iter().rposition(|entry| entry.key == key)?;
            Undo::PutEntry {
                parent,
                index,
                entry: entries.remove(index),
            }
        }
        (Value::List(items), Segment::Index(index)) if index < items.len() => Undo::PutItem {
            parent,
            index,
            item: items.remove(index),
        },
        _ => return None,
    };
    undos.push(undo);
    match undos.last()? {
        Undo::PutEntry { entry, .. } => Some(&entry.value),
        Undo::PutItem { item, .. } => Some(item),
        _ => None,
    }
}

fn put(tree: &mut Node, path: &Path, value: Node, undos: &mut Vec<Undo>) -> bool {
    let Some((parent, last)) = split(path) else {
        return false;
    };
    let Some(node) = tree.at_mut(&parent) else {
        return false;
    };
    let index = match (&mut node.value, last) {
        (Value::Map(entries), Segment::Key(key)) => {
            if entries.iter().any(|entry| entry.key == key) {
                return false;
            }
            entries.push(Entry {
                key,
                key_span: None,
                value,
            });
            entries.len() - 1
        }
        (Value::List(items), Segment::Index(index)) if index <= items.len() => {
            items.insert(index, value);
            index
        }
        _ => return false,
    };
    undos.push(Undo::Take { parent, index });
    true
}

fn rename(tree: &mut Node, path: &Path, to: &str, undos: &mut Vec<Undo>) -> bool {
    let Some((parent, Segment::Key(key))) = split(path) else {
        return false;
    };
    let Some(Value::Map(entries)) = tree.at_mut(&parent).map(|node| &mut node.value) else {
        return false;
    };
    if entries.iter().any(|entry| entry.key == to) {
        return false;
    }
    let Some(index) = entries.iter().rposition(|entry| entry.key == key) else {
        return false;
    };
    let entry = &mut entries[index];
    to.clone_into(&mut entry.key);
    undos.push(Undo::RenameKey {
        parent,
        index,
        key,
        key_span: entry.key_span.take(),
    });
    true
}

fn apply_edit(tree: &mut Node, edit: &Edit, undos: &mut Vec<Undo>) -> bool {
    match edit {
        Edit::Text { .. } => true,
        Edit::Replace { path, value } => tree.at_mut(path).is_some_and(|node| {
            undos.push(Undo::Replace {
                path: path.clone(),
                value: std::mem::replace(node, value.clone()),
            });
            true
        }),
        Edit::RenameKey { path, to } => rename(tree, path, to, undos),
        Edit::Remove { path } => take(tree, path, undos).is_some(),
        Edit::Insert { path, value } => put(tree, path, value.clone(), undos),
        Edit::Move { from, to } => {
            let taken = take(tree, from, undos).cloned();
            taken.is_some_and(|value| put(tree, to, value, undos))
        }
    }
}

#[derive(Default)]
struct Taken(BTreeSet<(usize, usize)>);

impl Taken {
    fn add(&mut self, text: &str, fix: &Fix) -> bool {
        let mut added = Vec::new();
        for edit in &fix.edits {
            let Edit::Text { offset, length, .. } = edit else {
                continue;
            };
            let span = (*offset, *length);
            if !self.has_room(text, span) {
                for span in added {
                    self.0.remove(&span);
                }
                return false;
            }
            self.0.insert(span);
            added.push(span);
        }
        true
    }

    fn has_room(&self, text: &str, span: (usize, usize)) -> bool {
        let meet = |first: (usize, usize), second: (usize, usize)| {
            first.0 + first.1 > second.0 || first == second
        };
        let (offset, length) = span;
        text.is_char_boundary(offset)
            && text.is_char_boundary(offset + length)
            && !self
                .0
                .range(..=span)
                .next_back()
                .is_some_and(|before| meet(*before, span))
            && !self
                .0
                .range(span..)
                .next()
                .is_some_and(|after| meet(span, *after))
    }
}

pub(crate) fn compatible(text: &str, fixes: Vec<Fix>) -> Vec<Fix> {
    let mut taken = Taken::default();
    fixes
        .into_iter()
        .filter(|fix| taken.add(text, fix))
        .collect()
}

/// The text edits that make `fixes` in `source`, keeping its layout, when every edit is a
/// rename or a replacement of a value read from it; `None` otherwise.
#[must_use]
pub fn as_text_edits(tree: &Node, fixes: &[Fix]) -> Option<Vec<Edit>> {
    let mut edits = Vec::new();
    for fix in fixes {
        for edit in &fix.edits {
            match edit {
                Edit::Text { .. } => edits.push(edit.clone()),
                Edit::Replace { path, value } => {
                    let span = tree.at(path)?.span?;
                    edits.push(Edit::Text {
                        offset: span.offset,
                        length: span.length,
                        replacement: crate::write::json(value, path).0,
                    });
                }
                Edit::RenameKey { path, to } => {
                    let parent = tree.at(&path.parent()?)?;
                    let span = parent.entry(path.last_key()?)?.key_span?;
                    edits.push(Edit::Text {
                        offset: span.offset,
                        length: span.length,
                        replacement: crate::write::quote(to),
                    });
                }
                _ => return None,
            }
        }
    }
    Some(edits)
}

#[cfg(test)]
mod tests {
    use super::{apply, apply_text, clashing, compatible, paths};
    use crate::diagnostic::{Edit, Fix};
    use crate::path::Path;
    use crate::tree::Node;

    fn tree(text: &str) -> Node {
        crate::read::json(text, &Path::root("doc"))
            .tree
            .expect("reads")
    }

    fn at(text: &str) -> Path {
        Path::parse(text).expect("a path")
    }

    fn text_edit(offset: usize, length: usize) -> Edit {
        Edit::Text {
            offset,
            length,
            replacement: "-".into(),
        }
    }

    #[test]
    fn a_fix_with_a_failing_edit_leaves_the_tree_as_it_was() {
        let tree = tree(r#"{"a": {"n": 1, "m": 2}, "b": [1, 2, 3], "c": 4}"#);
        let gone = Edit::Remove {
            path: at("doc.missing"),
        };
        let edits = [
            Edit::Replace {
                path: at("doc.a.n"),
                value: Node::text("x"),
            },
            Edit::RenameKey {
                path: at("doc.a.n"),
                to: "k".into(),
            },
            Edit::Remove {
                path: at("doc.a.n"),
            },
            Edit::Remove {
                path: at("doc.b[0]"),
            },
            Edit::Insert {
                path: at("doc.a.k"),
                value: Node::text("x"),
            },
            Edit::Insert {
                path: at("doc.b[1]"),
                value: Node::text("x"),
            },
            Edit::Move {
                from: at("doc.a.n"),
                to: at("doc.b[1]"),
            },
            Edit::Move {
                from: at("doc.b[1]"),
                to: at("doc.a.m"),
            },
        ];
        for edit in edits {
            let fix = Fix::certain("both", vec![edit.clone(), gone.clone()]);
            let result = apply(&tree, std::slice::from_ref(&fix));
            assert_eq!(result.tree, tree, "{edit:?}");
            assert_eq!((result.applied.len(), result.skipped), (0, vec![fix]));
        }
        let all = Fix::certain(
            "in turn",
            vec![
                Edit::Move {
                    from: at("doc.a.n"),
                    to: at("doc.b[0]"),
                },
                Edit::RenameKey {
                    path: at("doc.a.m"),
                    to: "n".into(),
                },
                Edit::Remove {
                    path: at("doc.b[2]"),
                },
                gone,
            ],
        );
        assert_eq!(apply(&tree, &[all]).tree, tree);
    }

    #[test]
    fn fixes_clash_where_a_path_of_one_leads_through_a_path_of_another() {
        let places = [
            "doc",
            "doc.a",
            "doc.a.b",
            "doc.a.b.c",
            "doc.a[0]",
            "doc.ab",
            "doc.b",
            "doc.b.c",
            "other.a",
        ];
        let remove = |place: &str| Edit::Remove { path: at(place) };
        let mut fixes: Vec<Fix> = places
            .iter()
            .map(|place| Fix::certain(*place, vec![remove(place)]))
            .collect();
        for (one, two) in [("doc.a", "doc.b.c"), ("doc.b", "doc.b"), ("doc.ab", "doc")] {
            fixes.push(Fix::certain("two", vec![remove(one), remove(two)]));
        }
        fixes.push(Fix::certain("text", vec![text_edit(0, 1)]));
        for skipped in 0..1_u32 << fixes.len() {
            let kept: Vec<&Fix> = fixes
                .iter()
                .enumerate()
                .filter(|(index, _)| skipped & (1 << index) == 0)
                .map(|(_, fix)| fix)
                .collect();
            let meet = |a: &Fix, b: &Fix| {
                paths(a).any(|a| paths(b).any(|b| a.starts_with(b) || b.starts_with(a)))
            };
            let expected: Vec<bool> = (0..kept.len())
                .map(|a| (0..kept.len()).any(|b| a != b && meet(kept[a], kept[b])))
                .collect();
            assert_eq!(clashing(&kept), expected, "{kept:?}");
        }
    }

    #[test]
    fn overlapping_text_fixes_keep_the_first() {
        let text = "ab\u{e9}cdefgh";
        let spans = [
            (0, 2),
            (2, 2),
            (3, 1),
            (4, 0),
            (4, 0),
            (4, 3),
            (5, 0),
            (6, 3),
            (7, 0),
            (9, 1),
            (9, 9),
        ];
        let single = spans.map(|(offset, length)| vec![text_edit(offset, length)]);
        let double = [
            vec![text_edit(9, 1), text_edit(0, 1)],
            vec![text_edit(5, 1), text_edit(5, 1)],
        ];
        let fixes: Vec<Fix> = single
            .into_iter()
            .chain(double)
            .map(|edits| Fix::certain("fix", edits))
            .collect();
        for turn in 0..fixes.len() {
            let mut ordered = fixes.clone();
            ordered.rotate_left(turn);
            let mut expected: Vec<Fix> = Vec::new();
            for fix in &ordered {
                let edits = expected.iter().chain([fix]).flat_map(|fix| &fix.edits);
                if apply_text(text, edits).is_ok() {
                    expected.push(fix.clone());
                }
            }
            assert_eq!(compatible(text, ordered), expected, "from {turn}");
        }
    }
}
