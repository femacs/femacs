#![forbid(unsafe_code)]
//! Dependency invalidation sets (`WatchpointSet`) for speculative JIT guards.
//!
//! Global bindings, module exports, prototype methods, and constant slots attach
//! a [`WatchpointId`]. Compiled Tier 1/Tier 2 code subscribes its `CodeId` to the
//! watchpoint; mutating the guarded cell calls [`WatchpointRegistry::fire`],
//! returning every invalidated `CodeId` for immediate deoptimization.

use std::collections::{HashMap, HashSet};

/// Identifier for a watchpoint inside a [`WatchpointRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WatchpointId(pub u32);

/// Identifier for a compiled code artifact subscribed to watchpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CodeId(pub u64);

/// Lifecycle state of a single [`WatchpointSet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchpointState {
    /// Never written yet (no compiled code depends on a constant value).
    Clear,
    /// Initialized once and assumed stable by subscribed compiled code.
    Intact,
    /// Mutated after initialization; all prior assumptions are permanently broken.
    Invalidated,
}

/// Single invalidation cell tracking dependent compiled code IDs.
#[derive(Clone, Debug)]
pub struct WatchpointSet {
    pub id: WatchpointId,
    pub label: String,
    pub state: WatchpointState,
    pub fire_count: u64,
    subscribers: HashSet<CodeId>,
}

impl WatchpointSet {
    fn new(id: WatchpointId, label: String) -> Self {
        Self {
            id,
            label,
            state: WatchpointState::Clear,
            fire_count: 0,
            subscribers: HashSet::new(),
        }
    }

    /// True if speculative optimizations assuming stability are still valid.
    #[inline]
    pub fn is_valid(&self) -> bool {
        self.state != WatchpointState::Invalidated
    }

    /// Number of currently subscribed code artifacts.
    #[inline]
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }
}

/// Per-isolate registry managing named and anonymous [`WatchpointSet`] instances.
#[derive(Clone, Debug, Default)]
pub struct WatchpointRegistry {
    sets: Vec<WatchpointSet>,
    by_label: HashMap<String, WatchpointId>,
    invalidated_codes: HashSet<CodeId>,
}

impl WatchpointRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocate a fresh anonymous watchpoint.
    pub fn alloc(&mut self, label: impl Into<String>) -> WatchpointId {
        let id = WatchpointId(self.sets.len() as u32);
        let label = label.into();
        self.sets.push(WatchpointSet::new(id, label));
        id
    }

    /// Look up or create a named watchpoint (e.g., `global:<name>`, `proto:<shape>.<prop>`).
    pub fn intern(&mut self, label: impl Into<String>) -> WatchpointId {
        let key = label.into();
        if let Some(&id) = self.by_label.get(&key) {
            return id;
        }
        let id = WatchpointId(self.sets.len() as u32);
        self.sets.push(WatchpointSet::new(id, key.clone()));
        self.by_label.insert(key, id);
        id
    }

    /// Borrow a [`WatchpointSet`] by id.
    #[inline]
    pub fn get(&self, id: WatchpointId) -> Option<&WatchpointSet> {
        self.sets.get(id.0 as usize)
    }

    /// Mark `id` as intact (first stable observation).
    pub fn mark_intact(&mut self, id: WatchpointId) {
        if let Some(set) = self.sets.get_mut(id.0 as usize) {
            if set.state == WatchpointState::Clear {
                set.state = WatchpointState::Intact;
            }
        }
    }

    /// Subscribe `code_id` to `id`. Returns `false` if `id` is already invalidated.
    pub fn subscribe(&mut self, id: WatchpointId, code_id: CodeId) -> bool {
        let Some(set) = self.sets.get_mut(id.0 as usize) else {
            return false;
        };
        if set.state == WatchpointState::Invalidated {
            return false;
        }
        if set.state == WatchpointState::Clear {
            set.state = WatchpointState::Intact;
        }
        set.subscribers.insert(code_id);
        true
    }

    /// Fire `id`, transitioning it to [`WatchpointState::Invalidated`] and returning
    /// every subscribed [`CodeId`] to deoptimize.
    pub fn fire(&mut self, id: WatchpointId) -> Vec<CodeId> {
        let Some(set) = self.sets.get_mut(id.0 as usize) else {
            return Vec::new();
        };
        set.state = WatchpointState::Invalidated;
        set.fire_count = set.fire_count.saturating_add(1);
        let mut evicted: Vec<CodeId> = set.subscribers.drain().collect();
        evicted.sort();
        for &cid in &evicted {
            self.invalidated_codes.insert(cid);
        }
        evicted
    }

    /// Fire a named watchpoint if it exists.
    pub fn fire_label(&mut self, label: &str) -> Vec<CodeId> {
        match self.by_label.get(label).copied() {
            Some(id) => self.fire(id),
            None => Vec::new(),
        }
    }

    /// Return `true` when `code_id` has been invalidated by any fired watchpoint.
    #[inline]
    pub fn is_code_invalidated(&self, code_id: CodeId) -> bool {
        self.invalidated_codes.contains(&code_id)
    }

    /// Clear invalidation record after a code object has been discarded or recompiled.
    pub fn clear_code_invalidation(&mut self, code_id: CodeId) {
        self.invalidated_codes.remove(&code_id);
    }

    /// Total watchpoints allocated.
    #[inline]
    pub fn len(&self) -> usize {
        self.sets.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    /// Count of watchpoints currently in the invalidated state.
    pub fn invalidated_count(&self) -> usize {
        self.sets
            .iter()
            .filter(|s| s.state == WatchpointState::Invalidated)
            .count()
    }
}
