#![forbid(unsafe_code)]
//! Persistent structural-sharing collections, transients, and prototype tables.
//!
//! Covers:
//! - `PVEC_PERSISTENT_VEC` (32-way branching trie)
//! - `PVEC_PERSISTENT_HAMT` (32-way bitmap-indexed HAMT)
//! - `PVEC_PERSISTENT_LIST` (immutable O(1) cons list)
//! - `PVEC_PERSISTENT_QUEUE` (amortized O(1) FIFO queue)
//! - `PVEC_TRANSIENT` (mutable batch builder frozen on `persistent!`)
//! - `PVEC_PROTO_TABLE` (prototype/protocol method dispatch table)

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Branching factor (32-way) for persistent vectors and HAMT nodes.
pub const BRANCH_BITS: u32 = 5;
pub const BRANCH_SIZE: usize = 1 << BRANCH_BITS;
pub const BRANCH_MASK: usize = BRANCH_SIZE - 1;

// ============================================================================
// PersistentVec (32-way branching trie with tail buffer)
// ============================================================================

#[derive(Clone, Debug)]
enum VecNode<V> {
    Internal(Arc<[Arc<VecNode<V>>]>),
    Leaf(Arc<[V]>),
}

/// Immutable persistent vector with structural sharing and O(log32 n) updates.
#[derive(Clone, Debug)]
pub struct PersistentVec<V> {
    len: usize,
    shift: u32,
    root: Option<Arc<VecNode<V>>>,
    tail: Arc<[V]>,
}

impl<V: Clone> Default for PersistentVec<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Clone> PersistentVec<V> {
    /// Construct an empty persistent vector.
    pub fn new() -> Self {
        Self {
            len: 0,
            shift: BRANCH_BITS,
            root: None,
            tail: Arc::from(Vec::new()),
        }
    }

    /// Construct a persistent vector from an iterator.
    pub fn from_iter_items(iter: impl IntoIterator<Item = V>) -> Self {
        let mut tr = TransientVec::new();
        for item in iter {
            let _ = tr.push(item);
        }
        tr.persistent()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    fn tail_offset(&self) -> usize {
        if self.len < BRANCH_SIZE {
            0
        } else {
            ((self.len - 1) >> BRANCH_BITS) << BRANCH_BITS
        }
    }

    /// Retrieve element at `index`, or `None` if out of bounds.
    pub fn get(&self, index: usize) -> Option<&V> {
        if index >= self.len {
            return None;
        }
        if index >= self.tail_offset() {
            return self.tail.get(index & BRANCH_MASK);
        }
        let mut node = self.root.as_ref()?.as_ref();
        let mut level = self.shift;
        loop {
            match node {
                VecNode::Internal(children) => {
                    let sub = (index >> level) & BRANCH_MASK;
                    node = children.get(sub)?.as_ref();
                    if level == 0 {
                        return None;
                    }
                    level -= BRANCH_BITS;
                }
                VecNode::Leaf(items) => {
                    return items.get(index & BRANCH_MASK);
                }
            }
        }
    }

    /// Return a new vector with `value` appended at the end.
    pub fn push(&self, value: V) -> Self {
        if self.tail.len() < BRANCH_SIZE {
            let mut new_tail = self.tail.to_vec();
            new_tail.push(value);
            return Self {
                len: self.len + 1,
                shift: self.shift,
                root: self.root.clone(),
                tail: Arc::from(new_tail),
            };
        }
        let tail_node = Arc::new(VecNode::Leaf(Arc::clone(&self.tail)));
        let new_tail: Arc<[V]> = Arc::from(vec![value]);
        if (self.len >> BRANCH_BITS) > (1usize << self.shift) {
            let new_root = match &self.root {
                Some(old_root) => {
                    let path = Self::new_path(self.shift, tail_node);
                    Arc::new(VecNode::Internal(Arc::from(vec![Arc::clone(old_root), path])))
                }
                None => Self::new_path(self.shift + BRANCH_BITS, tail_node),
            };
            Self {
                len: self.len + 1,
                shift: self.shift + BRANCH_BITS,
                root: Some(new_root),
                tail: new_tail,
            }
        } else {
            let new_root = match &self.root {
                Some(root) => Self::push_tail(self.len, self.shift, root, tail_node),
                None => tail_node,
            };
            Self {
                len: self.len + 1,
                shift: self.shift,
                root: Some(new_root),
                tail: new_tail,
            }
        }
    }

    /// Return a new vector with element at `index` replaced by `value`.
    pub fn assoc(&self, index: usize, value: V) -> Option<Self> {
        if index == self.len {
            return Some(self.push(value));
        }
        if index > self.len {
            return None;
        }
        if index >= self.tail_offset() {
            let mut new_tail = self.tail.to_vec();
            new_tail[index & BRANCH_MASK] = value;
            return Some(Self {
                len: self.len,
                shift: self.shift,
                root: self.root.clone(),
                tail: Arc::from(new_tail),
            });
        }
        let root = self.root.as_ref()?;
        let new_root = Self::do_assoc(self.shift, root, index, value);
        Some(Self {
            len: self.len,
            shift: self.shift,
            root: Some(new_root),
            tail: Arc::clone(&self.tail),
        })
    }

    /// Return a new vector without its last element, or `None` if empty.
    pub fn pop(&self) -> Option<Self> {
        if self.len == 0 {
            return None;
        }
        if self.len == 1 {
            return Some(Self::new());
        }
        if self.tail.len() > 1 {
            let mut new_tail = self.tail.to_vec();
            new_tail.pop();
            return Some(Self {
                len: self.len - 1,
                shift: self.shift,
                root: self.root.clone(),
                tail: Arc::from(new_tail),
            });
        }
        let mut items = self.to_vec();
        items.pop();
        Some(Self::from_iter_items(items))
    }

    /// Materialize into an owned `Vec<V>`.
    pub fn to_vec(&self) -> Vec<V> {
        let mut out = Vec::with_capacity(self.len);
        for i in 0..self.len {
            if let Some(v) = self.get(i) {
                out.push(v.clone());
            }
        }
        out
    }

    /// Open a mutable transient builder seeded with this vector's contents.
    pub fn to_transient(&self) -> TransientVec<V> {
        TransientVec {
            items: self.to_vec(),
            frozen: false,
        }
    }

    fn new_path(level: u32, node: Arc<VecNode<V>>) -> Arc<VecNode<V>> {
        if level == 0 {
            node
        } else {
            Arc::new(VecNode::Internal(Arc::from(vec![Self::new_path(
                level - BRANCH_BITS,
                node,
            )])))
        }
    }

    fn push_tail(
        cnt: usize,
        level: u32,
        parent: &Arc<VecNode<V>>,
        tail_node: Arc<VecNode<V>>,
    ) -> Arc<VecNode<V>> {
        let sub = ((cnt - 1) >> level) & BRANCH_MASK;
        match parent.as_ref() {
            VecNode::Internal(children) => {
                let mut next = children.to_vec();
                let child = if level == BRANCH_BITS {
                    tail_node
                } else if sub < next.len() {
                    Self::push_tail(cnt, level - BRANCH_BITS, &next[sub], tail_node)
                } else {
                    Self::new_path(level - BRANCH_BITS, tail_node)
                };
                if sub < next.len() {
                    next[sub] = child;
                } else {
                    next.push(child);
                }
                Arc::new(VecNode::Internal(Arc::from(next)))
            }
            VecNode::Leaf(_) => {
                Arc::new(VecNode::Internal(Arc::from(vec![Arc::clone(parent), tail_node])))
            }
        }
    }

    fn do_assoc(level: u32, node: &Arc<VecNode<V>>, index: usize, value: V) -> Arc<VecNode<V>> {
        match node.as_ref() {
            VecNode::Leaf(items) => {
                let mut next = items.to_vec();
                next[index & BRANCH_MASK] = value;
                Arc::new(VecNode::Leaf(Arc::from(next)))
            }
            VecNode::Internal(children) => {
                let sub = (index >> level) & BRANCH_MASK;
                let mut next = children.to_vec();
                next[sub] = Self::do_assoc(level - BRANCH_BITS, &next[sub], index, value);
                Arc::new(VecNode::Internal(Arc::from(next)))
            }
        }
    }
}

/// Mutable batch builder for [`PersistentVec`], invalidated upon [`Self::persistent`].
#[derive(Clone, Debug)]
pub struct TransientVec<V> {
    items: Vec<V>,
    frozen: bool,
}

impl<V: Clone> Default for TransientVec<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Clone> TransientVec<V> {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            frozen: false,
        }
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, value: V) -> Result<(), &'static str> {
        if self.frozen {
            return Err("transient vector already persisted");
        }
        self.items.push(value);
        Ok(())
    }

    pub fn assoc(&mut self, index: usize, value: V) -> Result<(), &'static str> {
        if self.frozen {
            return Err("transient vector already persisted");
        }
        if index == self.items.len() {
            self.items.push(value);
            return Ok(());
        }
        if let Some(slot) = self.items.get_mut(index) {
            *slot = value;
            Ok(())
        } else {
            Err("transient vector index out of bounds")
        }
    }

    /// Freeze this transient and materialize an immutable [`PersistentVec`].
    pub fn persistent(&mut self) -> PersistentVec<V> {
        self.frozen = true;
        if self.items.is_empty() {
            return PersistentVec::new();
        }
        let mut pvec = PersistentVec::new();
        let mut idx = 0usize;
        let len = self.items.len();
        while idx < len {
            let end = (idx + BRANCH_SIZE).min(len);
            let chunk: Arc<[V]> = Arc::from(self.items[idx..end].to_vec());
            if end == len {
                pvec.len = len;
                pvec.tail = chunk;
                break;
            }
            let leaf = Arc::new(VecNode::Leaf(chunk));
            let cnt = end;
            if pvec.root.is_none() {
                pvec.root = Some(leaf);
                pvec.shift = BRANCH_BITS;
            } else if (cnt >> BRANCH_BITS) > (1usize << pvec.shift) {
                let old_root = pvec.root.take().unwrap();
                let path = PersistentVec::new_path(pvec.shift, leaf);
                pvec.root = Some(Arc::new(VecNode::Internal(Arc::from(vec![old_root, path]))));
                pvec.shift += BRANCH_BITS;
            } else {
                let old_root = pvec.root.take().unwrap();
                pvec.root = Some(PersistentVec::push_tail(cnt, pvec.shift, &old_root, leaf));
            }
            pvec.len = cnt;
            idx = end;
        }
        pvec
    }
}

// ============================================================================
// PersistentHamt (32-way bitmap-indexed HAMT)
// ============================================================================

#[inline]
fn hash_key<K: Hash>(key: &K) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

#[derive(Clone, Debug)]
enum HamtNode<K, V> {
    BitmapIndexed {
        bitmap: u32,
        entries: Arc<[HamtEntry<K, V>]>,
    },
    Collision {
        hash: u64,
        entries: Arc<[(K, V)]>,
    },
}

#[derive(Clone, Debug)]
enum HamtEntry<K, V> {
    Leaf { hash: u64, key: K, value: V },
    Sub(Arc<HamtNode<K, V>>),
}

/// Immutable persistent hash map backed by a 32-way bitmap-indexed HAMT.
#[derive(Clone, Debug)]
pub struct PersistentHamt<K, V> {
    root: Option<Arc<HamtNode<K, V>>>,
    len: usize,
}

impl<K: Clone + Eq + Hash, V: Clone> Default for PersistentHamt<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Clone + Eq + Hash, V: Clone> PersistentHamt<K, V> {
    pub fn new() -> Self {
        Self { root: None, len: 0 }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Look up `key` in O(log32 n).
    pub fn get(&self, key: &K) -> Option<&V> {
        let root = self.root.as_ref()?;
        let hash = hash_key(key);
        Self::node_get(root, hash, 0, key)
    }

    /// Return a new map with `(key, value)` inserted or updated.
    pub fn insert(&self, key: K, value: V) -> Self {
        let hash = hash_key(&key);
        let (new_root, added) = match &self.root {
            None => (
                Arc::new(HamtNode::BitmapIndexed {
                    bitmap: 1u32 << ((hash as usize) & BRANCH_MASK),
                    entries: Arc::from(vec![HamtEntry::Leaf { hash, key, value }]),
                }),
                true,
            ),
            Some(root) => Self::node_insert(root, hash, 0, key, value),
        };
        Self {
            root: Some(new_root),
            len: if added { self.len + 1 } else { self.len },
        }
    }

    /// Return a new map with `key` removed.
    pub fn remove(&self, key: &K) -> Self {
        let Some(root) = &self.root else {
            return self.clone();
        };
        let hash = hash_key(key);
        let (new_root, removed) = Self::node_remove(root, hash, 0, key);
        Self {
            root: new_root,
            len: if removed { self.len - 1 } else { self.len },
        }
    }

    /// Collect all key-value pairs.
    pub fn entries(&self) -> Vec<(K, V)> {
        let mut out = Vec::with_capacity(self.len);
        if let Some(root) = &self.root {
            Self::collect(root, &mut out);
        }
        out
    }

    /// Open a mutable transient builder seeded with this map.
    pub fn to_transient(&self) -> TransientHamt<K, V> {
        let mut map = HashMap::with_capacity(self.len);
        for (k, v) in self.entries() {
            map.insert(k, v);
        }
        TransientHamt { map, frozen: false }
    }

    #[inline]
    fn bitpos(hash: u64, shift: u32) -> (u32, usize) {
        let idx = ((hash >> shift) as usize) & BRANCH_MASK;
        (1u32 << idx, idx)
    }

    #[inline]
    fn index(bitmap: u32, bit: u32) -> usize {
        (bitmap & (bit - 1)).count_ones() as usize
    }

    fn node_get<'a>(node: &'a HamtNode<K, V>, hash: u64, shift: u32, key: &K) -> Option<&'a V> {
        match node {
            HamtNode::Collision {
                hash: chash,
                entries,
            } => {
                if *chash != hash {
                    return None;
                }
                entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
            }
            HamtNode::BitmapIndexed { bitmap, entries } => {
                let (bit, _) = Self::bitpos(hash, shift);
                if (bitmap & bit) == 0 {
                    return None;
                }
                let idx = Self::index(*bitmap, bit);
                match &entries[idx] {
                    HamtEntry::Leaf {
                        hash: lh,
                        key: lk,
                        value,
                    } => {
                        if *lh == hash && lk == key {
                            Some(value)
                        } else {
                            None
                        }
                    }
                    HamtEntry::Sub(sub) => Self::node_get(sub, hash, shift + BRANCH_BITS, key),
                }
            }
        }
    }

    fn create_two(
        shift: u32,
        h1: u64,
        k1: K,
        v1: V,
        h2: u64,
        k2: K,
        v2: V,
    ) -> Arc<HamtNode<K, V>> {
        if h1 == h2 {
            return Arc::new(HamtNode::Collision {
                hash: h1,
                entries: Arc::from(vec![(k1, v1), (k2, v2)]),
            });
        }
        let (b1, _) = Self::bitpos(h1, shift);
        let (b2, _) = Self::bitpos(h2, shift);
        if b1 == b2 {
            let sub = Self::create_two(shift + BRANCH_BITS, h1, k1, v1, h2, k2, v2);
            Arc::new(HamtNode::BitmapIndexed {
                bitmap: b1,
                entries: Arc::from(vec![HamtEntry::Sub(sub)]),
            })
        } else if b1 < b2 {
            Arc::new(HamtNode::BitmapIndexed {
                bitmap: b1 | b2,
                entries: Arc::from(vec![
                    HamtEntry::Leaf {
                        hash: h1,
                        key: k1,
                        value: v1,
                    },
                    HamtEntry::Leaf {
                        hash: h2,
                        key: k2,
                        value: v2,
                    },
                ]),
            })
        } else {
            Arc::new(HamtNode::BitmapIndexed {
                bitmap: b1 | b2,
                entries: Arc::from(vec![
                    HamtEntry::Leaf {
                        hash: h2,
                        key: k2,
                        value: v2,
                    },
                    HamtEntry::Leaf {
                        hash: h1,
                        key: k1,
                        value: v1,
                    },
                ]),
            })
        }
    }

    fn node_insert(
        node: &Arc<HamtNode<K, V>>,
        hash: u64,
        shift: u32,
        key: K,
        value: V,
    ) -> (Arc<HamtNode<K, V>>, bool) {
        match node.as_ref() {
            HamtNode::Collision {
                hash: chash,
                entries,
            } => {
                if *chash != hash {
                    let sub = Self::create_two(
                        shift,
                        *chash,
                        entries[0].0.clone(),
                        entries[0].1.clone(),
                        hash,
                        key,
                        value,
                    );
                    return (sub, true);
                }
                let mut next = entries.to_vec();
                if let Some(pos) = next.iter().position(|(k, _)| k == &key) {
                    next[pos].1 = value;
                    (
                        Arc::new(HamtNode::Collision {
                            hash: *chash,
                            entries: Arc::from(next),
                        }),
                        false,
                    )
                } else {
                    next.push((key, value));
                    (
                        Arc::new(HamtNode::Collision {
                            hash: *chash,
                            entries: Arc::from(next),
                        }),
                        true,
                    )
                }
            }
            HamtNode::BitmapIndexed { bitmap, entries } => {
                let (bit, _) = Self::bitpos(hash, shift);
                let idx = Self::index(*bitmap, bit);
                let mut next = entries.to_vec();
                if (bitmap & bit) == 0 {
                    next.insert(idx, HamtEntry::Leaf { hash, key, value });
                    return (
                        Arc::new(HamtNode::BitmapIndexed {
                            bitmap: bitmap | bit,
                            entries: Arc::from(next),
                        }),
                        true,
                    );
                }
                match &next[idx] {
                    HamtEntry::Leaf {
                        hash: lh,
                        key: lk,
                        value: lv,
                    } => {
                        if *lh == hash && lk == &key {
                            next[idx] = HamtEntry::Leaf { hash, key, value };
                            (
                                Arc::new(HamtNode::BitmapIndexed {
                                    bitmap: *bitmap,
                                    entries: Arc::from(next),
                                }),
                                false,
                            )
                        } else {
                            let sub = Self::create_two(
                                shift + BRANCH_BITS,
                                *lh,
                                lk.clone(),
                                lv.clone(),
                                hash,
                                key,
                                value,
                            );
                            next[idx] = HamtEntry::Sub(sub);
                            (
                                Arc::new(HamtNode::BitmapIndexed {
                                    bitmap: *bitmap,
                                    entries: Arc::from(next),
                                }),
                                true,
                            )
                        }
                    }
                    HamtEntry::Sub(sub) => {
                        let (new_sub, added) =
                            Self::node_insert(sub, hash, shift + BRANCH_BITS, key, value);
                        next[idx] = HamtEntry::Sub(new_sub);
                        (
                            Arc::new(HamtNode::BitmapIndexed {
                                bitmap: *bitmap,
                                entries: Arc::from(next),
                            }),
                            added,
                        )
                    }
                }
            }
        }
    }

    fn node_remove(
        node: &Arc<HamtNode<K, V>>,
        hash: u64,
        shift: u32,
        key: &K,
    ) -> (Option<Arc<HamtNode<K, V>>>, bool) {
        match node.as_ref() {
            HamtNode::Collision {
                hash: chash,
                entries,
            } => {
                if *chash != hash {
                    return (Some(Arc::clone(node)), false);
                }
                let mut next = entries.to_vec();
                let Some(pos) = next.iter().position(|(k, _)| k == key) else {
                    return (Some(Arc::clone(node)), false);
                };
                next.remove(pos);
                if next.is_empty() {
                    (None, true)
                } else {
                    (
                        Some(Arc::new(HamtNode::Collision {
                            hash: *chash,
                            entries: Arc::from(next),
                        })),
                        true,
                    )
                }
            }
            HamtNode::BitmapIndexed { bitmap, entries } => {
                let (bit, _) = Self::bitpos(hash, shift);
                if (bitmap & bit) == 0 {
                    return (Some(Arc::clone(node)), false);
                }
                let idx = Self::index(*bitmap, bit);
                let mut next = entries.to_vec();
                match &next[idx] {
                    HamtEntry::Leaf {
                        hash: lh,
                        key: lk,
                        ..
                    } => {
                        if *lh != hash || lk != key {
                            return (Some(Arc::clone(node)), false);
                        }
                        next.remove(idx);
                        let new_bm = bitmap & !bit;
                        if new_bm == 0 {
                            (None, true)
                        } else {
                            (
                                Some(Arc::new(HamtNode::BitmapIndexed {
                                    bitmap: new_bm,
                                    entries: Arc::from(next),
                                })),
                                true,
                            )
                        }
                    }
                    HamtEntry::Sub(sub) => {
                        let (new_sub, removed) =
                            Self::node_remove(sub, hash, shift + BRANCH_BITS, key);
                        if !removed {
                            return (Some(Arc::clone(node)), false);
                        }
                        match new_sub {
                            Some(s) => {
                                next[idx] = HamtEntry::Sub(s);
                                (
                                    Some(Arc::new(HamtNode::BitmapIndexed {
                                        bitmap: *bitmap,
                                        entries: Arc::from(next),
                                    })),
                                    true,
                                )
                            }
                            None => {
                                next.remove(idx);
                                let new_bm = bitmap & !bit;
                                if new_bm == 0 {
                                    (None, true)
                                } else {
                                    (
                                        Some(Arc::new(HamtNode::BitmapIndexed {
                                            bitmap: new_bm,
                                            entries: Arc::from(next),
                                        })),
                                        true,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn collect(node: &HamtNode<K, V>, out: &mut Vec<(K, V)>) {
        match node {
            HamtNode::Collision { entries, .. } => {
                for (k, v) in entries.iter() {
                    out.push((k.clone(), v.clone()));
                }
            }
            HamtNode::BitmapIndexed { entries, .. } => {
                for e in entries.iter() {
                    match e {
                        HamtEntry::Leaf { key, value, .. } => out.push((key.clone(), value.clone())),
                        HamtEntry::Sub(sub) => Self::collect(sub, out),
                    }
                }
            }
        }
    }
}

/// Mutable transient builder for [`PersistentHamt`].
#[derive(Clone, Debug)]
pub struct TransientHamt<K, V> {
    map: HashMap<K, V>,
    frozen: bool,
}

impl<K: Clone + Eq + Hash, V: Clone> Default for TransientHamt<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Clone + Eq + Hash, V: Clone> TransientHamt<K, V> {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
            frozen: false,
        }
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn insert(&mut self, key: K, value: V) -> Result<(), &'static str> {
        if self.frozen {
            return Err("transient map already persisted");
        }
        self.map.insert(key, value);
        Ok(())
    }

    pub fn remove(&mut self, key: &K) -> Result<(), &'static str> {
        if self.frozen {
            return Err("transient map already persisted");
        }
        self.map.remove(key);
        Ok(())
    }

    pub fn persistent(&mut self) -> PersistentHamt<K, V> {
        self.frozen = true;
        let mut h = PersistentHamt::new();
        for (k, v) in self.map.drain() {
            h = h.insert(k, v);
        }
        h
    }
}

// ============================================================================
// PersistentList & PersistentQueue & ProtoTable
// ============================================================================

#[derive(Clone, Debug)]
struct ListNode<V> {
    head: V,
    tail: Option<Arc<ListNode<V>>>,
}

/// Immutable singly-linked list with O(1) `cons`, `head`, `tail`, and `len`.
#[derive(Clone, Debug)]
pub struct PersistentList<V> {
    top: Option<Arc<ListNode<V>>>,
    len: usize,
}

impl<V: Clone> Default for PersistentList<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Clone> PersistentList<V> {
    pub fn new() -> Self {
        Self { top: None, len: 0 }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn cons(&self, head: V) -> Self {
        Self {
            top: Some(Arc::new(ListNode {
                head,
                tail: self.top.clone(),
            })),
            len: self.len + 1,
        }
    }

    pub fn head(&self) -> Option<&V> {
        self.top.as_ref().map(|n| &n.head)
    }

    pub fn tail(&self) -> Self {
        match &self.top {
            None => Self::new(),
            Some(n) => Self {
                top: n.tail.clone(),
                len: self.len.saturating_sub(1),
            },
        }
    }

    pub fn to_vec(&self) -> Vec<V> {
        let mut out = Vec::with_capacity(self.len);
        let mut cur = self.top.as_ref();
        while let Some(node) = cur {
            out.push(node.head.clone());
            cur = node.tail.as_ref();
        }
        out
    }

    pub fn reverse(&self) -> Self {
        let mut out = Self::new();
        let mut cur = self.top.as_ref();
        while let Some(node) = cur {
            out = out.cons(node.head.clone());
            cur = node.tail.as_ref();
        }
        out
    }
}

/// Persistent amortized O(1) FIFO queue (`front` + reversed `rear`).
#[derive(Clone, Debug)]
pub struct PersistentQueue<V> {
    front: PersistentList<V>,
    rear: PersistentList<V>,
}

impl<V: Clone> Default for PersistentQueue<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Clone> PersistentQueue<V> {
    pub fn new() -> Self {
        Self {
            front: PersistentList::new(),
            rear: PersistentList::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.front.len() + self.rear.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn enqueue(&self, value: V) -> Self {
        if self.front.is_empty() {
            Self {
                front: self.front.cons(value),
                rear: self.rear.clone(),
            }
        } else {
            Self {
                front: self.front.clone(),
                rear: self.rear.cons(value),
            }
        }
    }

    pub fn peek(&self) -> Option<&V> {
        self.front.head()
    }

    pub fn dequeue(&self) -> Option<(V, Self)> {
        let head = self.front.head()?.clone();
        let next_front = self.front.tail();
        let next = if next_front.is_empty() {
            Self {
                front: self.rear.reverse(),
                rear: PersistentList::new(),
            }
        } else {
            Self {
                front: next_front,
                rear: self.rear.clone(),
            }
        };
        Some((head, next))
    }

    pub fn to_vec(&self) -> Vec<V> {
        let mut out = self.front.to_vec();
        let mut r = self.rear.to_vec();
        r.reverse();
        out.extend(r);
        out
    }
}

/// Polymorphic prototype/protocol dispatch table (`PVEC_PROTO_TABLE`).
#[derive(Clone, Debug)]
pub struct ProtoTable<V> {
    pub name: String,
    pub parent: Option<u64>,
    methods: HashMap<String, V>,
    version: u64,
}

impl<V: Clone> ProtoTable<V> {
    pub fn new(name: impl Into<String>, parent: Option<u64>) -> Self {
        Self {
            name: name.into(),
            parent,
            methods: HashMap::new(),
            version: 1,
        }
    }

    pub fn define(&mut self, method: impl Into<String>, value: V) {
        self.methods.insert(method.into(), value);
        self.version = self.version.wrapping_add(1);
    }

    pub fn lookup(&self, method: &str) -> Option<&V> {
        self.methods.get(method)
    }

    pub fn method_names(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.methods.keys().cloned().collect();
        keys.sort();
        keys
    }

    #[inline]
    pub fn version(&self) -> u64 {
        self.version
    }
}

// ============================================================================
// O(1) SubVec slice view & Metadata wrapper (IMeta / IWithMeta)
// ============================================================================

/// O(1) sliced view over a [`PersistentVec`], preserving structural sharing.
#[derive(Clone, Debug)]
pub struct PersistentSubVec<V> {
    base: PersistentVec<V>,
    start: usize,
    end: usize,
}

impl<V: Clone> PersistentSubVec<V> {
    pub fn new(base: PersistentVec<V>, start: usize, end: usize) -> Result<Self, &'static str> {
        if start > end || end > base.len() {
            return Err("subvec range out of bounds");
        }
        Ok(Self { base, start, end })
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    pub fn get(&self, index: usize) -> Option<&V> {
        let abs = self.start.checked_add(index)?;
        if abs >= self.end {
            return None;
        }
        self.base.get(abs)
    }

    /// Further slice in O(1) without flattening.
    pub fn subvec(&self, start: usize, end: usize) -> Result<Self, &'static str> {
        let len = self.len();
        if start > end || end > len {
            return Err("subvec range out of bounds");
        }
        Ok(Self {
            base: self.base.clone(),
            start: self.start + start,
            end: self.start + end,
        })
    }

    pub fn to_vec(&self) -> Vec<V> {
        let mut out = Vec::with_capacity(self.len());
        for i in self.start..self.end {
            if let Some(v) = self.base.get(i) {
                out.push(v.clone());
            }
        }
        out
    }

    pub fn materialize(&self) -> PersistentVec<V> {
        PersistentVec::from_iter_items(self.to_vec())
    }
}

/// Optional metadata attachment implementing Eliscript `IMeta` / `IWithMeta`.
#[derive(Clone, Debug)]
pub struct MetaCarrier<T, M> {
    pub value: T,
    pub meta: Option<Arc<M>>,
}

impl<T: Clone, M: Clone> MetaCarrier<T, M> {
    pub fn new(value: T) -> Self {
        Self { value, meta: None }
    }

    pub fn with_meta(&self, meta: M) -> Self {
        Self {
            value: self.value.clone(),
            meta: Some(Arc::new(meta)),
        }
    }

    pub fn meta(&self) -> Option<&M> {
        self.meta.as_deref()
    }
}

// ============================================================================
// PersistentSet (HAMT-backed immutable set algebra)
// ============================================================================

/// Immutable structural-sharing hash set backed by [`PersistentHamt`].
#[derive(Clone, Debug)]
pub struct PersistentSet<K> {
    inner: PersistentHamt<K, ()>,
}

impl<K: Clone + Eq + Hash> Default for PersistentSet<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Clone + Eq + Hash> PersistentSet<K> {
    pub fn new() -> Self {
        Self {
            inner: PersistentHamt::new(),
        }
    }

    pub fn from_iter_items(iter: impl IntoIterator<Item = K>) -> Self {
        let mut tr = TransientHamt::new();
        for item in iter {
            let _ = tr.insert(item, ());
        }
        Self {
            inner: tr.persistent(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn contains(&self, key: &K) -> bool {
        self.inner.get(key).is_some()
    }

    pub fn conj(&self, key: K) -> Self {
        Self {
            inner: self.inner.insert(key, ()),
        }
    }

    pub fn disj(&self, key: &K) -> Self {
        Self {
            inner: self.inner.remove(key),
        }
    }

    pub fn union(&self, other: &Self) -> Self {
        let mut out = self.inner.clone();
        for (k, _) in other.inner.entries() {
            out = out.insert(k.clone(), ());
        }
        Self { inner: out }
    }

    pub fn intersection(&self, other: &Self) -> Self {
        let mut tr = TransientHamt::new();
        for (k, _) in self.inner.entries() {
            if other.contains(&k) {
                let _ = tr.insert(k, ());
            }
        }
        Self {
            inner: tr.persistent(),
        }
    }

    pub fn difference(&self, other: &Self) -> Self {
        let mut tr = TransientHamt::new();
        for (k, _) in self.inner.entries() {
            if !other.contains(&k) {
                let _ = tr.insert(k, ());
            }
        }
        Self {
            inner: tr.persistent(),
        }
    }

    pub fn is_subset(&self, other: &Self) -> bool {
        self.inner.entries().iter().all(|(k, _)| other.contains(k))
    }

    pub fn to_vec(&self) -> Vec<K> {
        self.inner.entries().into_iter().map(|(k, _)| k).collect()
    }
}

impl<K: Clone + Eq + Hash> PartialEq for PersistentSet<K> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.is_subset(other)
    }
}

impl<K: Clone + Eq + Hash> Eq for PersistentSet<K> {}

// ============================================================================
// Persistent Path-Copying Self-Balancing AVL OrderedMap & OrderedSet
// ============================================================================

#[derive(Clone, Debug)]
struct AvlNode<K, V> {
    key: K,
    value: V,
    height: i32,
    left: Option<Arc<AvlNode<K, V>>>,
    right: Option<Arc<AvlNode<K, V>>>,
}

impl<K: Clone + Ord, V: Clone> AvlNode<K, V> {
    fn height_of(node: &Option<Arc<Self>>) -> i32 {
        node.as_ref().map(|n| n.height).unwrap_or(0)
    }

    fn make(
        key: K,
        value: V,
        left: Option<Arc<Self>>,
        right: Option<Arc<Self>>,
    ) -> Arc<Self> {
        let height = 1 + Self::height_of(&left).max(Self::height_of(&right));
        Arc::new(Self {
            key,
            value,
            height,
            left,
            right,
        })
    }

    fn balance_factor(&self) -> i32 {
        Self::height_of(&self.left) - Self::height_of(&self.right)
    }

    fn rotate_right(y: Arc<Self>) -> Arc<Self> {
        let x = y.left.as_ref().expect("rotate_right requires left child").clone();
        let t2 = x.right.clone();
        let new_y = Self::make(y.key.clone(), y.value.clone(), t2, y.right.clone());
        Self::make(x.key.clone(), x.value.clone(), x.left.clone(), Some(new_y))
    }

    fn rotate_left(x: Arc<Self>) -> Arc<Self> {
        let y = x.right.as_ref().expect("rotate_left requires right child").clone();
        let t2 = y.left.clone();
        let new_x = Self::make(x.key.clone(), x.value.clone(), x.left.clone(), t2);
        Self::make(y.key.clone(), y.value.clone(), Some(new_x), y.right.clone())
    }

    fn rebalance(node: Arc<Self>) -> Arc<Self> {
        let bf = node.balance_factor();
        if bf > 1 {
            let left = node.left.as_ref().unwrap().clone();
            if left.balance_factor() < 0 {
                let rot_left = Self::rotate_left(left);
                let rebuilt = Self::make(
                    node.key.clone(),
                    node.value.clone(),
                    Some(rot_left),
                    node.right.clone(),
                );
                return Self::rotate_right(rebuilt);
            }
            return Self::rotate_right(node);
        }
        if bf < -1 {
            let right = node.right.as_ref().unwrap().clone();
            if right.balance_factor() > 0 {
                let rot_right = Self::rotate_right(right);
                let rebuilt = Self::make(
                    node.key.clone(),
                    node.value.clone(),
                    node.left.clone(),
                    Some(rot_right),
                );
                return Self::rotate_left(rebuilt);
            }
            return Self::rotate_left(node);
        }
        node
    }

    fn insert_node(node: &Option<Arc<Self>>, key: K, value: V) -> (Arc<Self>, bool) {
        match node {
            None => (Self::make(key, value, None, None), true),
            Some(cur) => match key.cmp(&cur.key) {
                std::cmp::Ordering::Less => {
                    let (new_left, inserted) = Self::insert_node(&cur.left, key, value);
                    let rebuilt = Self::make(
                        cur.key.clone(),
                        cur.value.clone(),
                        Some(new_left),
                        cur.right.clone(),
                    );
                    (Self::rebalance(rebuilt), inserted)
                }
                std::cmp::Ordering::Greater => {
                    let (new_right, inserted) = Self::insert_node(&cur.right, key, value);
                    let rebuilt = Self::make(
                        cur.key.clone(),
                        cur.value.clone(),
                        cur.left.clone(),
                        Some(new_right),
                    );
                    (Self::rebalance(rebuilt), inserted)
                }
                std::cmp::Ordering::Equal => (
                    Self::make(key, value, cur.left.clone(), cur.right.clone()),
                    false,
                ),
            },
        }
    }

    fn min_entry(node: &Arc<Self>) -> (&K, &V) {
        let mut cur = node;
        while let Some(ref left) = cur.left {
            cur = left;
        }
        (&cur.key, &cur.value)
    }

    fn max_entry(node: &Arc<Self>) -> (&K, &V) {
        let mut cur = node;
        while let Some(ref right) = cur.right {
            cur = right;
        }
        (&cur.key, &cur.value)
    }

    fn remove_node(node: &Option<Arc<Self>>, key: &K) -> (Option<Arc<Self>>, bool) {
        let Some(cur) = node else {
            return (None, false);
        };
        match key.cmp(&cur.key) {
            std::cmp::Ordering::Less => {
                let (new_left, removed) = Self::remove_node(&cur.left, key);
                if !removed {
                    return (Some(Arc::clone(cur)), false);
                }
                let rebuilt = Self::make(
                    cur.key.clone(),
                    cur.value.clone(),
                    new_left,
                    cur.right.clone(),
                );
                (Some(Self::rebalance(rebuilt)), true)
            }
            std::cmp::Ordering::Greater => {
                let (new_right, removed) = Self::remove_node(&cur.right, key);
                if !removed {
                    return (Some(Arc::clone(cur)), false);
                }
                let rebuilt = Self::make(
                    cur.key.clone(),
                    cur.value.clone(),
                    cur.left.clone(),
                    new_right,
                );
                (Some(Self::rebalance(rebuilt)), true)
            }
            std::cmp::Ordering::Equal => match (&cur.left, &cur.right) {
                (None, None) => (None, true),
                (Some(l), None) => (Some(Arc::clone(l)), true),
                (None, Some(r)) => (Some(Arc::clone(r)), true),
                (Some(l), Some(r)) => {
                    let (succ_k, succ_v) = Self::min_entry(r);
                    let succ_k = succ_k.clone();
                    let succ_v = succ_v.clone();
                    let (new_right, _) = Self::remove_node(&Some(Arc::clone(r)), &succ_k);
                    let rebuilt = Self::make(succ_k, succ_v, Some(Arc::clone(l)), new_right);
                    (Some(Self::rebalance(rebuilt)), true)
                }
            },
        }
    }

    fn collect_inorder(node: &Option<Arc<Self>>, out: &mut Vec<(K, V)>) {
        if let Some(n) = node {
            Self::collect_inorder(&n.left, out);
            out.push((n.key.clone(), n.value.clone()));
            Self::collect_inorder(&n.right, out);
        }
    }

    fn collect_range(node: &Option<Arc<Self>>, lo: &K, hi: &K, out: &mut Vec<(K, V)>) {
        if let Some(n) = node {
            if &n.key > lo {
                Self::collect_range(&n.left, lo, hi, out);
            }
            if &n.key >= lo && &n.key <= hi {
                out.push((n.key.clone(), n.value.clone()));
            }
            if &n.key < hi {
                Self::collect_range(&n.right, lo, hi, out);
            }
        }
    }
}

/// Persistent self-balancing AVL ordered map with O(log n) updates and range queries.
#[derive(Clone, Debug)]
pub struct AvlOrderedMap<K, V> {
    root: Option<Arc<AvlNode<K, V>>>,
    len: usize,
}

impl<K: Clone + Ord, V: Clone> Default for AvlOrderedMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Clone + Ord, V: Clone> AvlOrderedMap<K, V> {
    pub fn new() -> Self {
        Self { root: None, len: 0 }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn height(&self) -> i32 {
        AvlNode::height_of(&self.root)
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        let mut cur = self.root.as_ref();
        while let Some(node) = cur {
            match key.cmp(&node.key) {
                std::cmp::Ordering::Less => cur = node.left.as_ref(),
                std::cmp::Ordering::Greater => cur = node.right.as_ref(),
                std::cmp::Ordering::Equal => return Some(&node.value),
            }
        }
        None
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    pub fn insert(&self, key: K, value: V) -> Self {
        let (new_root, inserted) = AvlNode::insert_node(&self.root, key, value);
        Self {
            root: Some(new_root),
            len: self.len + usize::from(inserted),
        }
    }

    pub fn remove(&self, key: &K) -> Self {
        let (new_root, removed) = AvlNode::remove_node(&self.root, key);
        Self {
            root: new_root,
            len: self.len.saturating_sub(usize::from(removed)),
        }
    }

    pub fn min(&self) -> Option<(&K, &V)> {
        self.root.as_ref().map(AvlNode::min_entry)
    }

    pub fn max(&self) -> Option<(&K, &V)> {
        self.root.as_ref().map(AvlNode::max_entry)
    }

    pub fn entries(&self) -> Vec<(K, V)> {
        let mut out = Vec::with_capacity(self.len);
        AvlNode::collect_inorder(&self.root, &mut out);
        out
    }

    /// Return all entries with `lo <= key <= hi` in sorted order.
    pub fn range(&self, lo: &K, hi: &K) -> Vec<(K, V)> {
        let mut out = Vec::new();
        if lo <= hi {
            AvlNode::collect_range(&self.root, lo, hi, &mut out);
        }
        out
    }
}

/// Persistent self-balancing AVL ordered set backed by [`AvlOrderedMap`].
#[derive(Clone, Debug)]
pub struct AvlOrderedSet<K> {
    inner: AvlOrderedMap<K, ()>,
}

impl<K: Clone + Ord> Default for AvlOrderedSet<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Clone + Ord> AvlOrderedSet<K> {
    pub fn new() -> Self {
        Self {
            inner: AvlOrderedMap::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn contains(&self, key: &K) -> bool {
        self.inner.contains_key(key)
    }

    pub fn insert(&self, key: K) -> Self {
        Self {
            inner: self.inner.insert(key, ()),
        }
    }

    pub fn remove(&self, key: &K) -> Self {
        Self {
            inner: self.inner.remove(key),
        }
    }

    pub fn min(&self) -> Option<&K> {
        self.inner.min().map(|(k, _)| k)
    }

    pub fn max(&self) -> Option<&K> {
        self.inner.max().map(|(k, _)| k)
    }

    pub fn to_vec(&self) -> Vec<K> {
        self.inner.entries().into_iter().map(|(k, _)| k).collect()
    }

    pub fn range(&self, lo: &K, hi: &K) -> Vec<K> {
        self.inner
            .range(lo, hi)
            .into_iter()
            .map(|(k, _)| k)
            .collect()
    }
}

// ============================================================================
// PolyRecord (defrecord / deftype) & ProtocolRegistry (defprotocol / extend-type)
// ============================================================================

/// Immutable record instance with O(1) indexed base fields, overflow map, and metadata.
#[derive(Clone, Debug)]
pub struct PolyRecord<V> {
    pub type_name: Arc<str>,
    pub field_names: Arc<[Arc<str>]>,
    pub fields: Vec<V>,
    pub extra: PersistentHamt<String, V>,
    pub meta: Option<Arc<PersistentHamt<String, V>>>,
}

impl<V: Clone> PolyRecord<V> {
    pub fn new(type_name: impl Into<Arc<str>>, field_names: Vec<String>, fields: Vec<V>) -> Self {
        let names: Vec<Arc<str>> = field_names.into_iter().map(Arc::from).collect();
        Self {
            type_name: type_name.into(),
            field_names: Arc::from(names),
            fields,
            extra: PersistentHamt::new(),
            meta: None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        if let Some(idx) = self.field_names.iter().position(|n| n.as_ref() == key) {
            return self.fields.get(idx);
        }
        self.extra.get(&key.to_string())
    }

    pub fn assoc(&self, key: impl Into<String>, val: V) -> Self {
        let k = key.into();
        if let Some(idx) = self.field_names.iter().position(|n| n.as_ref() == k.as_str()) {
            let mut next_fields = self.fields.clone();
            if idx < next_fields.len() {
                next_fields[idx] = val;
            }
            return Self {
                type_name: Arc::clone(&self.type_name),
                field_names: Arc::clone(&self.field_names),
                fields: next_fields,
                extra: self.extra.clone(),
                meta: self.meta.clone(),
            };
        }
        Self {
            type_name: Arc::clone(&self.type_name),
            field_names: Arc::clone(&self.field_names),
            fields: self.fields.clone(),
            extra: self.extra.insert(k, val),
            meta: self.meta.clone(),
        }
    }

    pub fn with_meta(&self, meta: PersistentHamt<String, V>) -> Self {
        Self {
            type_name: Arc::clone(&self.type_name),
            field_names: Arc::clone(&self.field_names),
            fields: self.fields.clone(),
            extra: self.extra.clone(),
            meta: Some(Arc::new(meta)),
        }
    }
}

/// Polymorphic protocol registry (`defprotocol` / `extend-type` / `reify`).
#[derive(Clone, Debug, Default)]
pub struct ProtocolRegistry<V> {
    protocols: HashMap<String, Vec<String>>,
    /// `(protocol_name, method_name, type_name) -> implementation`
    impls: HashMap<(String, String, String), V>,
    version: u64,
}

impl<V: Clone> ProtocolRegistry<V> {
    pub fn new() -> Self {
        Self {
            protocols: HashMap::new(),
            impls: HashMap::new(),
            version: 1,
        }
    }

    pub fn define_protocol(&mut self, name: impl Into<String>, methods: Vec<String>) {
        self.protocols.insert(name.into(), methods);
        self.version = self.version.wrapping_add(1);
    }

    pub fn extend_type(
        &mut self,
        protocol: impl Into<String>,
        type_name: impl Into<String>,
        method: impl Into<String>,
        implementation: V,
    ) {
        self.impls
            .insert((protocol.into(), method.into(), type_name.into()), implementation);
        self.version = self.version.wrapping_add(1);
    }

    pub fn resolve(&self, protocol: &str, method: &str, type_name: &str) -> Option<&V> {
        self.impls
            .get(&(protocol.to_string(), method.to_string(), type_name.to_string()))
            .or_else(|| {
                self.impls.get(&(
                    protocol.to_string(),
                    method.to_string(),
                    "Object".to_string(),
                ))
            })
    }

    pub fn version(&self) -> u64 {
        self.version
    }
}
