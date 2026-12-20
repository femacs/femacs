#![forbid(unsafe_code)]
//! Read-only `SharedImmutableSpace` shared zero-copy across isolates via `Arc`.
//!
//! Stores immutable `BytecodeProto` artifacts, interned strings, and frozen shape
//! snapshots. Never participates in per-isolate moving GC or lock contention on reads.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use super::super::bytecode::BytecodeProto;

/// Cross-isolate immutable space backing zero-copy worker startup.
#[derive(Debug, Default)]
pub struct SharedImmutableSpace {
    inner: RwLock<SharedInner>,
}

#[derive(Debug, Default)]
struct SharedInner {
    protos: HashMap<u64, Arc<BytecodeProto>>,
    strings: HashMap<String, Arc<str>>,
    snapshots: HashMap<String, Arc<[u8]>>,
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
        self.inner.read().ok()?.protos.get(&id).cloned()
    }

    /// Intern a read-only string shared across all isolates.
    pub fn intern_string(&self, s: &str) -> Arc<str> {
        if let Ok(guard) = self.inner.read() {
            if let Some(existing) = guard.strings.get(s) {
                return Arc::clone(existing);
            }
        }
        let arc: Arc<str> = Arc::from(s);
        if let Ok(mut guard) = self.inner.write() {
            guard.strings.entry(s.to_string()).or_insert_with(|| Arc::clone(&arc));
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
        self.inner.read().ok()?.snapshots.get(name).cloned()
    }

    pub fn stats(&self) -> (usize, usize, usize) {
        self.inner
            .read()
            .map(|g| (g.protos.len(), g.strings.len(), g.snapshots.len()))
            .unwrap_or((0, 0, 0))
    }
}
