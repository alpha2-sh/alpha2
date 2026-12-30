//! Close names: edit distance, one candidate or a short list.

use std::collections::HashMap;

/// The most candidates a list answers.
pub const MAX_CANDIDATES: usize = 8;

/// What [`closest`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suggestion<'a> {
    /// One candidate nearer than every other.
    One(&'a str),
    /// Several equally near ones, nearest first, at most [`MAX_CANDIDATES`].
    Several(Vec<&'a str>),
    /// Nothing near.
    None,
}

/// The edit distance of `a` and `b` (optimal string alignment: insertions, deletions,
/// substitutions and swaps of neighbors), or `None` past `limit`.
#[must_use]
pub fn distance(a: &str, b: &str, limit: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    distance_from(&a, b, b.chars().count(), limit)
}

fn distance_from(a: &[char], b: &str, length: usize, limit: usize) -> Option<usize> {
    if a.len().abs_diff(length) > limit {
        return None;
    }
    let b: Vec<char> = b.chars().collect();
    let past = limit + 1;
    let row = || -> Vec<usize> { (0..=length).map(|j| j.min(past)).collect() };
    let (mut previous2, mut previous, mut current) = (row(), row(), row());
    for i in 1..=a.len() {
        let first = i.saturating_sub(limit).max(1);
        let last = (i + limit).min(length);
        current[first - 1] = if first == 1 { i.min(past) } else { past };
        let mut row_min = current[first - 1];
        for j in first..=last {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(previous2[j - 2] + 1);
            }
            current[j] = best.min(past);
            row_min = row_min.min(best);
        }
        if row_min > limit {
            return None;
        }
        if last < length {
            current[last + 1] = past;
        }
        std::mem::swap(&mut previous2, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    let found = previous[length];
    (found <= limit).then_some(found)
}

fn folded(text: &str) -> impl Iterator<Item = char> {
    text.chars()
        .filter(|char| !matches!(char, '_' | '-' | ' '))
        .flat_map(char::to_lowercase)
}

/// Whether two names are one name written another way: case, `_` and `-` ignored.
#[must_use]
pub fn same_name(a: &str, b: &str) -> bool {
    folded(a).eq(folded(b))
}

/// The largest distance at which a name of `length` characters counts as near.
#[must_use]
pub const fn limit_for(length: usize) -> usize {
    match length {
        0..=2 => 1,
        3..=5 => 2,
        _ => 3,
    }
}

/// The candidates near `name`: one when it is nearer than every other, else every one at the
/// nearest distance, nearest first.
#[must_use]
pub fn closest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Suggestion<'a> {
    let written: Vec<char> = name.chars().collect();
    let limit = limit_for(written.len());
    nearest(
        candidates
            .into_iter()
            .filter(|candidate| *candidate != name)
            .filter_map(|candidate| {
                if same_name(name, candidate) {
                    return Some((0, candidate));
                }
                let length = candidate.chars().count();
                distance_from(&written, candidate, length, limit.min(limit_for(length)))
                    .map(|found| (found, candidate))
            })
            .collect(),
    )
}

/// Names that many written names are looked up in.
#[derive(Clone, Debug)]
pub struct NameList<'a> {
    names: Vec<&'a str>,
    by_fold: HashMap<String, Vec<&'a str>>,
}

impl<'a> NameList<'a> {
    /// A list of `names`, in their order.
    #[must_use]
    pub fn new(names: Vec<&'a str>) -> Self {
        let mut by_fold: HashMap<String, Vec<&'a str>> = HashMap::new();
        for name in &names {
            by_fold
                .entry(folded(name).collect())
                .or_default()
                .push(name);
        }
        for same in by_fold.values_mut() {
            same.sort_unstable();
            same.dedup();
        }
        Self { names, by_fold }
    }

    /// The names, in the order given.
    #[must_use]
    pub fn names(&self) -> &[&'a str] {
        &self.names
    }

    /// The names that are `name` written another way, by one lookup.
    #[must_use]
    pub fn same(&self, name: &str) -> Suggestion<'a> {
        let same = self.by_fold.get(&folded(name).collect::<String>());
        nearest(
            same.into_iter()
                .flatten()
                .filter(|candidate| **candidate != name)
                .take(MAX_CANDIDATES)
                .map(|candidate| (0, *candidate))
                .collect(),
        )
    }

    /// The names near `name`, as [`closest`] answers them, by a walk over every name.
    #[must_use]
    pub fn closest(&self, name: &str) -> Suggestion<'a> {
        closest(name, self.names.iter().copied())
    }
}

fn nearest(mut near: Vec<(usize, &str)>) -> Suggestion<'_> {
    near.sort_unstable();
    near.dedup_by(|a, b| a.1 == b.1);
    match near.as_slice() {
        [] => Suggestion::None,
        [(_, only)] => Suggestion::One(only),
        [(first, best), (second, _), ..] if first < second => Suggestion::One(best),
        list => {
            let nearest = list[0].0;
            Suggestion::Several(
                list.iter()
                    .take_while(|(found, _)| *found == nearest)
                    .take(MAX_CANDIDATES)
                    .map(|(_, candidate)| *candidate)
                    .collect(),
            )
        }
    }
}

/// Names as a short list for a help line: `"a", "b" and 3 more`.
#[must_use]
pub fn listed<'a>(names: impl IntoIterator<Item = &'a str>, shown: usize) -> String {
    let mut names = names.into_iter();
    let quoted: Vec<String> = names
        .by_ref()
        .take(shown)
        .map(crate::write::quote)
        .collect();
    let listed = quoted.join(", ");
    match names.count() {
        0 => listed,
        more => format!("{listed} and {more} more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_a_swap_as_one() {
        assert_eq!(distance("opactiy", "opacity", 3), Some(1));
        assert_eq!(distance("caption", "captions", 3), Some(1));
        assert_eq!(distance("kitten", "sitting", 3), Some(3));
        assert_eq!(distance("kitten", "sitting", 2), None);
        assert_eq!(distance("", "abc", 3), Some(3));
    }

    #[test]
    fn same_name_ignores_case_and_separators() {
        assert!(same_name("sourceId", "source_id"));
        assert!(same_name("Source-ID", "source_id"));
        assert!(!same_name("source", "source_id"));
    }

    #[test]
    fn closest_answers_one_or_a_list() {
        let fields = ["opacity", "position", "scale", "rotation_degrees", "anchor"];
        assert_eq!(closest("opactiy", fields), Suggestion::One("opacity"));
        assert_eq!(closest("sclae", fields), Suggestion::One("scale"));
        assert_eq!(closest("zzzz", fields), Suggestion::None);
        assert_eq!(
            closest("ab", ["ac", "ad", "xyz"]),
            Suggestion::Several(vec!["ac", "ad"])
        );
        assert_eq!(
            closest("sourceId", ["source_id", "sources"]),
            Suggestion::One("source_id")
        );
        assert_eq!(closest("opacity", ["opacity"]), Suggestion::None);
    }

    #[test]
    fn listed_caps_the_names() {
        assert_eq!(listed(["a", "b", "c"], 2), "\"a\", \"b\" and 1 more");
        assert_eq!(listed(["a"], 2), "\"a\"");
    }

    #[test]
    fn distance_is_the_full_table_cut_at_the_limit() {
        let words: Vec<String> = (0..81_usize)
            .flat_map(|index| {
                let letters = [index / 27, index / 9, index / 3, index];
                let word: String = letters
                    .iter()
                    .map(|letter| char::from(b"abc"[letter % 3]))
                    .collect();
                [word.clone(), format!("{word}ab"), format!("b{word}caa")]
            })
            .chain([String::new(), "a".into()])
            .collect();
        for a in words.iter().step_by(3) {
            for b in &words {
                let full = distance(a, b, 20).expect("within the longest word");
                for limit in 0..4 {
                    let cut = (full <= limit).then_some(full);
                    assert_eq!(distance(a, b, limit), cut, "{a} {b} {limit}");
                }
            }
        }
    }

    #[test]
    fn a_name_list_answers_as_a_walk_over_its_names() {
        let names = ["Source_1", "source1", "source-2", "other", "source-2"];
        let list = NameList::new(names.to_vec());
        for name in [
            "source-1", "SOURCE_2", "sourc-2", "othre", "zzzzzz", "other",
        ] {
            assert_eq!(list.closest(name), closest(name, names), "{name}");
            if list.same(name) != Suggestion::None {
                assert_eq!(list.same(name), closest(name, names), "{name}");
            }
        }
        assert_eq!(list.same("SOURCE_2"), Suggestion::One("source-2"));
        assert_eq!(list.same("sourc-2"), Suggestion::None);
    }

    #[test]
    fn a_list_quotes_the_shown_names_and_counts_the_others() {
        assert_eq!(listed(["a", "b"], 2), r#""a", "b""#);
        assert_eq!(listed(["a", "b", "c", "d"], 2), r#""a", "b" and 2 more"#);
        assert_eq!(listed([], 2), "");
    }
}
