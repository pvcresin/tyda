//! Persistent map for the locals of a scope.
//!
//! A scope is forked for every branch, loop pass and block. With a plain map each fork that
//! writes one local copies all of them, and each join walks all of them. This hash trie shares
//! the entries a write leaves alone, so a clone is O(1), a write copies one path, and `diff`
//! visits only the entries that differ between two versions of the same map.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

const BITS: u32 = 5;
const MASK: u64 = (1 << BITS) - 1;

pub(crate) struct LocalMap<V> {
    root: Option<Arc<Node<V>>>,
    len: usize,
}

struct Node<V> {
    bitmap: u32,
    slots: Vec<Slot<V>>,
}

enum Slot<V> {
    Leaf(Arc<Leaf<V>>),
    Child(Arc<Node<V>>),
    /// Keys whose whole hash is equal.
    Bucket(Arc<Vec<Arc<Leaf<V>>>>),
}

struct Leaf<V> {
    hash: u64,
    key: Box<str>,
    value: V,
}

impl<V> Clone for LocalMap<V> {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            len: self.len,
        }
    }
}

impl<V> Default for LocalMap<V> {
    fn default() -> Self {
        Self { root: None, len: 0 }
    }
}

impl<V> Clone for Node<V> {
    fn clone(&self) -> Self {
        Self {
            bitmap: self.bitmap,
            slots: self.slots.clone(),
        }
    }
}

impl<V> Clone for Slot<V> {
    fn clone(&self) -> Self {
        match self {
            Slot::Leaf(leaf) => Slot::Leaf(leaf.clone()),
            Slot::Child(node) => Slot::Child(node.clone()),
            Slot::Bucket(bucket) => Slot::Bucket(bucket.clone()),
        }
    }
}

fn hash_key(key: &str) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

fn bit_at(hash: u64, shift: u32) -> u32 {
    1 << ((hash >> shift) & MASK)
}

impl<V> Node<V> {
    fn empty() -> Self {
        Self {
            bitmap: 0,
            slots: Vec::new(),
        }
    }

    fn index(&self, bit: u32) -> usize {
        (self.bitmap & (bit - 1)).count_ones() as usize
    }

    fn slot(&self, bit: u32) -> Option<&Slot<V>> {
        (self.bitmap & bit != 0).then(|| &self.slots[self.index(bit)])
    }

    /// A node holding two leaves whose hashes differ.
    fn pair(first: Arc<Leaf<V>>, second: Arc<Leaf<V>>, shift: u32) -> Self {
        let first_bit = bit_at(first.hash, shift);
        let second_bit = bit_at(second.hash, shift);
        if first_bit == second_bit {
            return Self {
                bitmap: first_bit,
                slots: vec![Slot::Child(Arc::new(Self::pair(
                    first,
                    second,
                    shift + BITS,
                )))],
            };
        }
        let slots = if first_bit < second_bit {
            vec![Slot::Leaf(first), Slot::Leaf(second)]
        } else {
            vec![Slot::Leaf(second), Slot::Leaf(first)]
        };
        Self {
            bitmap: first_bit | second_bit,
            slots,
        }
    }

    /// Returns whether the key is new.
    fn insert(&mut self, hash: u64, key: &str, value: V, shift: u32) -> bool {
        let bit = bit_at(hash, shift);
        let index = self.index(bit);
        if self.bitmap & bit == 0 {
            self.bitmap |= bit;
            self.slots.insert(
                index,
                Slot::Leaf(Arc::new(Leaf {
                    hash,
                    key: key.into(),
                    value,
                })),
            );
            return true;
        }
        match &mut self.slots[index] {
            Slot::Child(child) => Arc::make_mut(child).insert(hash, key, value, shift + BITS),
            Slot::Leaf(leaf) if leaf.hash == hash && *leaf.key == *key => {
                match Arc::get_mut(leaf) {
                    Some(leaf) => leaf.value = value,
                    None => {
                        *leaf = Arc::new(Leaf {
                            hash,
                            key: key.into(),
                            value,
                        })
                    }
                }
                false
            }
            Slot::Leaf(leaf) => {
                let existing = leaf.clone();
                let added = Arc::new(Leaf {
                    hash,
                    key: key.into(),
                    value,
                });
                self.slots[index] = if existing.hash == hash {
                    Slot::Bucket(Arc::new(vec![existing, added]))
                } else {
                    Slot::Child(Arc::new(Self::pair(existing, added, shift + BITS)))
                };
                true
            }
            Slot::Bucket(bucket) if bucket[0].hash == hash => {
                let bucket = Arc::make_mut(bucket);
                let added = Arc::new(Leaf {
                    hash,
                    key: key.into(),
                    value,
                });
                match bucket.iter_mut().find(|leaf| *leaf.key == *key) {
                    Some(leaf) => {
                        *leaf = added;
                        false
                    }
                    None => {
                        bucket.push(added);
                        true
                    }
                }
            }
            Slot::Bucket(bucket) => {
                let bucket_hash = bucket[0].hash;
                let mut child = Self {
                    bitmap: bit_at(bucket_hash, shift + BITS),
                    slots: vec![Slot::Bucket(bucket.clone())],
                };
                child.insert(hash, key, value, shift + BITS);
                self.slots[index] = Slot::Child(Arc::new(child));
                true
            }
        }
    }

    /// Returns whether the key was present.
    fn remove(&mut self, hash: u64, key: &str, shift: u32) -> bool {
        let bit = bit_at(hash, shift);
        if self.bitmap & bit == 0 {
            return false;
        }
        let index = self.index(bit);
        let (removed, now_empty) = match &mut self.slots[index] {
            Slot::Leaf(leaf) => {
                let found = leaf.hash == hash && *leaf.key == *key;
                (found, found)
            }
            Slot::Child(child) => {
                let child = Arc::make_mut(child);
                (
                    child.remove(hash, key, shift + BITS),
                    child.slots.is_empty(),
                )
            }
            Slot::Bucket(bucket) => {
                if !bucket.iter().any(|leaf| *leaf.key == *key) {
                    return false;
                }
                let bucket = Arc::make_mut(bucket);
                bucket.retain(|leaf| *leaf.key != *key);
                (true, bucket.is_empty())
            }
        };
        if now_empty {
            self.slots.remove(index);
            self.bitmap &= !bit;
        }
        removed
    }

    fn get(&self, hash: u64, key: &str, mut shift: u32) -> Option<&V> {
        let mut node = self;
        loop {
            match node.slot(bit_at(hash, shift))? {
                Slot::Leaf(leaf) => {
                    return (leaf.hash == hash && *leaf.key == *key).then_some(&leaf.value);
                }
                Slot::Child(child) => {
                    node = child;
                    shift += BITS;
                }
                Slot::Bucket(bucket) => {
                    return bucket
                        .iter()
                        .find(|leaf| *leaf.key == *key)
                        .map(|leaf| &leaf.value);
                }
            }
        }
    }
}

impl<V> Slot<V> {
    fn for_each_leaf<'a>(&'a self, visit: &mut impl FnMut(&'a Leaf<V>)) {
        match self {
            Slot::Leaf(leaf) => visit(leaf),
            Slot::Child(node) => {
                for slot in &node.slots {
                    slot.for_each_leaf(visit);
                }
            }
            Slot::Bucket(bucket) => {
                for leaf in bucket.iter() {
                    visit(leaf);
                }
            }
        }
    }

    /// `shift` is the level of the node holding this slot.
    fn get(&self, hash: u64, key: &str, shift: u32) -> Option<&V> {
        match self {
            Slot::Leaf(leaf) => (leaf.hash == hash && *leaf.key == *key).then_some(&leaf.value),
            Slot::Child(node) => node.get(hash, key, shift + BITS),
            Slot::Bucket(bucket) => bucket
                .iter()
                .find(|leaf| *leaf.key == *key)
                .map(|leaf| &leaf.value),
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Slot::Leaf(left), Slot::Leaf(right)) => Arc::ptr_eq(left, right),
            (Slot::Child(left), Slot::Child(right)) => Arc::ptr_eq(left, right),
            (Slot::Bucket(left), Slot::Bucket(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl<V> LocalMap<V> {
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn get(&self, key: &str) -> Option<&V> {
        self.root.as_ref()?.get(hash_key(key), key, 0)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub(crate) fn insert(&mut self, key: &str, value: V) {
        let root = self.root.get_or_insert_with(|| Arc::new(Node::empty()));
        if Arc::make_mut(root).insert(hash_key(key), key, value, 0) {
            self.len += 1;
        }
    }

    pub(crate) fn remove(&mut self, key: &str) {
        let hash = hash_key(key);
        let Some(root) = self.root.as_mut() else {
            return;
        };
        // Checked first so that a miss does not copy the path.
        if root.get(hash, key, 0).is_none() {
            return;
        }
        if Arc::make_mut(root).remove(hash, key, 0) {
            self.len -= 1;
        }
        if self.len == 0 {
            self.root = None;
        }
    }

    /// Whether both maps are the same version, sharing every entry.
    #[cfg(test)]
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.root, &other.root) {
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        let mut entries = Vec::with_capacity(self.len);
        if let Some(root) = &self.root {
            for slot in &root.slots {
                slot.for_each_leaf(&mut |leaf| entries.push((&*leaf.key, &leaf.value)));
            }
        }
        entries.into_iter()
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &str> {
        self.iter().map(|(key, _)| key)
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }
}

impl<V: PartialEq> LocalMap<V> {
    /// Calls `visit(key, in_self, in_other)` for every key whose value differs between the two
    /// maps. Subtrees the maps share are skipped, so the cost follows the number of entries
    /// written since the versions parted, not the size of the maps.
    pub(crate) fn diff<'a>(
        &'a self,
        other: &'a Self,
        mut visit: impl FnMut(&'a str, Option<&'a V>, Option<&'a V>),
    ) {
        match (&self.root, &other.root) {
            (Some(left), Some(right)) => Self::diff_nodes(left, right, 0, &mut visit),
            (Some(left), None) => {
                for slot in &left.slots {
                    slot.for_each_leaf(&mut |leaf| visit(&leaf.key, Some(&leaf.value), None));
                }
            }
            (None, Some(right)) => {
                for slot in &right.slots {
                    slot.for_each_leaf(&mut |leaf| visit(&leaf.key, None, Some(&leaf.value)));
                }
            }
            (None, None) => {}
        }
    }

    /// The map that holds `updates` on top of what all `versions` agree on. It is built on the
    /// version that already holds most of the updates, so it stays shared with that one and a
    /// later `diff` against it is cheap.
    pub(crate) fn with_updates(versions: &[&Self], updates: Vec<(&str, V)>) -> Self {
        let missing = |version: &Self| {
            updates
                .iter()
                .filter(|(key, value)| version.get(key) != Some(value))
                .count()
        };
        let Some(base) = versions.iter().rev().min_by_key(|version| missing(version)) else {
            return Self::default();
        };
        let mut merged = (*base).clone();
        for (key, value) in updates {
            if base.get(key) != Some(&value) {
                merged.insert(key, value);
            }
        }
        merged
    }

    pub(crate) fn same_entries(&self, other: &Self) -> bool {
        if self.len != other.len {
            return false;
        }
        let mut same = true;
        self.diff(other, |_, _, _| same = false);
        same
    }

    fn diff_nodes<'a>(
        left: &'a Arc<Node<V>>,
        right: &'a Arc<Node<V>>,
        shift: u32,
        visit: &mut impl FnMut(&'a str, Option<&'a V>, Option<&'a V>),
    ) {
        if Arc::ptr_eq(left, right) {
            return;
        }
        let mut bits = left.bitmap | right.bitmap;
        while bits != 0 {
            let bit = 1u32 << bits.trailing_zeros();
            bits &= !bit;
            match (left.slot(bit), right.slot(bit)) {
                (Some(left_slot), Some(right_slot)) => {
                    if left_slot.same(right_slot) {
                        continue;
                    }
                    if let (Slot::Child(left_child), Slot::Child(right_child)) =
                        (left_slot, right_slot)
                    {
                        Self::diff_nodes(left_child, right_child, shift + BITS, visit);
                        continue;
                    }
                    left_slot.for_each_leaf(&mut |leaf| {
                        let other = right_slot.get(leaf.hash, &leaf.key, shift);
                        if other != Some(&leaf.value) {
                            visit(&leaf.key, Some(&leaf.value), other);
                        }
                    });
                    right_slot.for_each_leaf(&mut |leaf| {
                        if left_slot.get(leaf.hash, &leaf.key, shift).is_none() {
                            visit(&leaf.key, None, Some(&leaf.value));
                        }
                    });
                }
                (Some(left_slot), None) => {
                    left_slot.for_each_leaf(&mut |leaf| visit(&leaf.key, Some(&leaf.value), None));
                }
                (None, Some(right_slot)) => {
                    right_slot.for_each_leaf(&mut |leaf| visit(&leaf.key, None, Some(&leaf.value)));
                }
                (None, None) => {}
            }
        }
    }
}

impl<V: fmt::Debug> fmt::Debug for LocalMap<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<K: AsRef<str>, V> FromIterator<(K, V)> for LocalMap<V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = Self::default();
        for (key, value) in iter {
            map.insert(key.as_ref(), value);
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn diff_of(
        left: &LocalMap<i32>,
        right: &LocalMap<i32>,
    ) -> Vec<(String, Option<i32>, Option<i32>)> {
        let mut changes = Vec::new();
        left.diff(right, |key, before, after| {
            changes.push((key.to_string(), before.copied(), after.copied()));
        });
        changes.sort();
        changes
    }

    fn expected_diff(
        left: &BTreeMap<String, i32>,
        right: &BTreeMap<String, i32>,
    ) -> Vec<(String, Option<i32>, Option<i32>)> {
        let mut changes = Vec::new();
        for (key, value) in left {
            if right.get(key) != Some(value) {
                changes.push((key.clone(), Some(*value), right.get(key).copied()));
            }
        }
        for (key, value) in right {
            if !left.contains_key(key) {
                changes.push((key.clone(), None, Some(*value)));
            }
        }
        changes.sort();
        changes
    }

    #[test]
    fn matches_a_plain_map_through_inserts_and_removes() {
        let mut map = LocalMap::default();
        let mut model = BTreeMap::new();
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        for step in 0..4000 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let key = format!("v{}", (seed >> 33) % 700);
            if seed & 3 == 0 {
                map.remove(&key);
                model.remove(&key);
            } else {
                map.insert(&key, step);
                model.insert(key, step);
            }
            assert_eq!(map.len(), model.len());
        }
        let mut entries: Vec<(String, i32)> = map
            .iter()
            .map(|(key, value)| (key.to_string(), *value))
            .collect();
        entries.sort();
        assert_eq!(entries, model.into_iter().collect::<Vec<_>>());
    }

    #[test]
    fn a_clone_keeps_its_entries_when_the_original_changes() {
        let mut map: LocalMap<i32> = (0..200).map(|i| (format!("v{i}"), i)).collect();
        let snapshot = map.clone();
        assert!(map.ptr_eq(&snapshot));
        map.insert("v7", -1);
        map.remove("v8");
        map.insert("fresh", 1);
        assert!(!map.ptr_eq(&snapshot));
        assert_eq!(snapshot.get("v7"), Some(&7));
        assert_eq!(snapshot.get("v8"), Some(&8));
        assert_eq!(snapshot.get("fresh"), None);
        assert_eq!(snapshot.len(), 200);
        assert_eq!(map.get("v7"), Some(&-1));
        assert_eq!(map.get("v8"), None);
        assert_eq!(map.len(), 200);
    }

    #[test]
    fn diff_reports_exactly_the_entries_that_differ() {
        let mut seed = 7_u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed >> 33
        };
        for size in [0, 1, 5, 40, 600] {
            let mut model: BTreeMap<String, i32> =
                (0..size).map(|i| (format!("v{i}"), i)).collect();
            let base: LocalMap<i32> = model.iter().map(|(k, v)| (k.clone(), *v)).collect();
            let base_model = model.clone();
            let mut changed = base.clone();
            for _ in 0..12 {
                let key = format!("v{}", next() % (size as u64 + 3));
                match next() % 3 {
                    0 => {
                        changed.remove(&key);
                        model.remove(&key);
                    }
                    1 => {
                        // Rewrites the value it already has: not a difference.
                        if let Some(value) = model.get(&key).copied() {
                            changed.insert(&key, value);
                        }
                    }
                    _ => {
                        changed.insert(&key, -1);
                        model.insert(key, -1);
                    }
                }
            }
            assert_eq!(diff_of(&base, &changed), expected_diff(&base_model, &model));
            assert_eq!(diff_of(&changed, &base), expected_diff(&model, &base_model));
            // Maps built apart share nothing and still compare by value.
            let rebuilt: LocalMap<i32> = model.iter().map(|(k, v)| (k.clone(), *v)).collect();
            assert!(rebuilt.same_entries(&changed));
            assert_eq!(diff_of(&base, &rebuilt), expected_diff(&base_model, &model));
        }
    }

    #[test]
    fn keys_with_equal_hashes_stay_apart() {
        let mut node = Node::empty();
        assert!(node.insert(42, "a", 1, 0));
        assert!(node.insert(42, "b", 2, 0));
        assert!(!node.insert(42, "a", 3, 0));
        assert!(node.insert(42 | (1 << 40), "c", 4, 0));
        assert_eq!(node.get(42, "a", 0), Some(&3));
        assert_eq!(node.get(42, "b", 0), Some(&2));
        assert_eq!(node.get(42 | (1 << 40), "c", 0), Some(&4));
        assert_eq!(node.get(42, "c", 0), None);
        assert!(node.remove(42, "a", 0));
        assert!(!node.remove(42, "a", 0));
        assert_eq!(node.get(42, "b", 0), Some(&2));
    }
}
