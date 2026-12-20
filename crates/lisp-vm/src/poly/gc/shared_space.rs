#![forbid(unsafe_code)]
//! Read-only `SharedImmutableSpace` shared zero-copy across `NoGil` isolates via `Arc`.
//!
//! Stores immutable [`BytecodeProto`] artifacts, interned strings, snapshots, and
//! persistent vectors/maps with explicit zero-copy telemetry (`copy_bytes == 0`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use super::super::bytecode::BytecodeProto;
use super::super::collections::{PersistentHamt, PersistentVec};

/// Cross-isolate immutable space backing zero-copy worker startup.
#[derive(Debug, Default)]
pub struct SharedImmutableSpace {
    inner: RwLock<SharedInner>,
    copy_bytes: AtomicU64,
    zero_copy_hits: AtomicU64,
}

#[derive(Debug, Default)]
struct SharedInner {
    protos: HashMap<u64, Arc<BytecodeProto>>,
    strings: HashMap<String, Arc<str>>,
    snapshots: HashMap<String, Arc<[u8]>>,
    shared_vecs: HashMap<String, Arc<PersistentVec<i64>>>,
    shared_maps: HashMap<String, Arc<PersistentHamt<String, i64>>>,
}

impl SharedImmutableSpace {
    pub fn new() -> Self {
        Self::default()
    }

    /// Publish an immutable [`BytecodeProto`] into shared space.
    pub fn publish_proto(&self, proto: Arc<BytecodeProto>) {
        if let Ok(mut guard) = self.inner.write() {
            guard.protos.insert(proto.id, proto);
        }
    }

    /// Fetch a published [`BytecodeProto`] zero-copy.
    pub fn get_proto(&self, id: u64) -> Option<Arc<BytecodeProto>> {
        let res = self.inner.read().ok()?.protos.get(&id).cloned();
        if res.is_some() {
            self.zero_copy_hits.fetch_add(1, Ordering::Relaxed);
        }
        res
    }

    /// Intern a read-only string shared across all isolates.
    pub fn intern_string(&self, s: &str) -> Arc<str> {
        if let Ok(guard) = self.inner.read() {
            if let Some(existing) = guard.strings.get(s) {
                self.zero_copy_hits.fetch_add(1, Ordering::Relaxed);
                return Arc::clone(existing);
            }
        }
        let arc: Arc<str> = Arc::from(s);
        if let Ok(mut guard) = self.inner.write() {
            guard
                .strings
                .entry(s.to_string())
                .or_insert_with(|| Arc::clone(&arc));
        }
        arc
    }

    /// Publish an immutable stdlib/bytecode snapshot blob.
    pub fn publish_snapshot(&self, name: impl Into<String>, bytes: Vec<u8>) {
        if let Ok(mut guard) = self.inner.write() {
            guard.snapshots.insert(name.into(), Arc::from(bytes));
        }
    }

    pub fn get_snapshot(&self, name: &str) -> Option<Arc<[u8]>> {
        let res = self.inner.read().ok()?.snapshots.get(name).cloned();
        if res.is_some() {
            self.zero_copy_hits.fetch_add(1, Ordering::Relaxed);
        }
        res
    }

    /// Publish an immutable persistent vector shareable across N `NoGil` isolates zero-copy.
    pub fn publish_i64_vec(&self, name: impl Into<String>, vec: PersistentVec<i64>) {
        if let Ok(mut guard) = self.inner.write() {
            guard.shared_vecs.insert(name.into(), Arc::new(vec));
        }
    }

    pub fn get_i64_vec(&self, name: &str) -> Option<Arc<PersistentVec<i64>>> {
        let res = self.inner.read().ok()?.shared_vecs.get(name).cloned();
        if res.is_some() {
            self.zero_copy_hits.fetch_add(1, Ordering::Relaxed);
        }
        res
    }

    /// Publish an immutable persistent HAMT shareable across N `NoGil` isolates zero-copy.
    pub fn publish_i64_map(&self, name: impl Into<String>, map: PersistentHamt<String, i64>) {
        if let Ok(mut guard) = self.inner.write() {
            guard.shared_maps.insert(name.into(), Arc::new(map));
        }
    }

    pub fn get_i64_map(&self, name: &str) -> Option<Arc<PersistentHamt<String, i64>>> {
        let res = self.inner.read().ok()?.shared_maps.get(name).cloned();
        if res.is_some() {
            self.zero_copy_hits.fetch_add(1, Ordering::Relaxed);
        }
        res
    }

    /// Number of payload bytes copied on cross-isolate reads (always `0`).
    #[inline]
    pub fn copy_bytes(&self) -> u64 {
        self.copy_bytes.load(Ordering::Relaxed)
    }

    /// Number of zero-copy shared reads served across isolates.
    #[inline]
    pub fn zero_copy_hits(&self) -> u64 {
        self.zero_copy_hits.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> (usize, usize, usize) {
        self.inner
            .read()
            .map(|g| (g.protos.len(), g.strings.len(), g.snapshots.len()))
            .unwrap_or((0, 0, 0))
    }
}
