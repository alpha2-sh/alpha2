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
