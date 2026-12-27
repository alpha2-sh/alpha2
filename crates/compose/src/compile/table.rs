use std::collections::HashMap;
use std::hash::Hash;

#[derive(Clone, Debug)]
pub(super) struct Table<K, T> {
    items: Vec<(K, T)>,
    places: HashMap<K, usize>,
}

impl<K: Clone + Eq + Hash, T> Table<K, T> {
    pub(super) fn push(&mut self, id: K, item: T) {
        let taken = self.places.insert(id.clone(), self.items.len());
        debug_assert!(taken.is_none(), "an id is pushed once");
        self.items.push((id, item));
    }

    pub(super) fn get(&self, id: &K) -> Option<&T> {
        self.places.get(id).map(|&place| &self.items[place].1)
    }

    pub(super) fn get_mut(&mut self, id: &K) -> Option<&mut T> {
        self.places.get(id).map(|&place| &mut self.items[place].1)
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn truncate(&mut self, len: usize) {
        for (id, _) in self.items.drain(len..) {
            self.places.remove(&id);
        }
    }

    pub(super) fn into_vec(self) -> Vec<T> {
        self.items.into_iter().map(|(_, item)| item).collect()
    }
}

impl<K, T> Default for Table<K, T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            places: HashMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_cut_off_is_free_again() {
        let mut table = Table::default();
        table.push("a", 1);
        table.push("b", 2);
        table.truncate(1);
        assert_eq!(table.get(&"b"), None);
        table.push("b", 3);
        assert_eq!(table.get(&"a"), Some(&1));
        assert_eq!(table.get(&"b"), Some(&3));
        assert_eq!(table.into_vec(), [1, 3]);
    }
}
