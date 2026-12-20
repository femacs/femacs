#![forbid(unsafe_code)]
//! Exact moving generational GC: Cheney semi-space Scavenger + incremental OldSpace.
//!
//! Guarantees:
//! - Exact root rewriting via [`HandleArena`] (zero conservative stack guessing).
//! - Copying evacuation with forwarding pointers in nursery (`from_space` → `to_space`).
//! - Promotion to OldSpace after `TENURE_AGE` collections.
//! - Old → Young write barrier tracked via 512B [`CardTable`].
//! - `WeakRef` clearing when targets are reclaimed.
//! - Bounded incremental Major GC slices targeting `<= 400 µs` pause.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::card_table::CardTable;
use super::handles::{GcObjRef, HandleArena};
use super::stackmap::StackMapTable;

/// Survivor age threshold before promoting a nursery object to old space.
pub const TENURE_AGE: u8 = 2;
/// Default major GC incremental slice pause budget (400 µs).
pub const MAJOR_GC_SLICE_BUDGET_US: u64 = 400;

/// Heap object payload stored inside the exact moving collector.
#[derive(Clone, Debug)]
pub struct GcHeapObject {
    pub age: u8,
    pub in_old_space: bool,
    pub tag: u32,
    pub fields: Vec<GcObjRef>,
    pub weak_target: Option<GcObjRef>,
    pub payload_bytes: Vec<u8>,
    pub forward: Option<GcObjRef>,
    pub marked: bool,
}

/// Statistics collected across minor and major GC cycles.
#[derive(Clone, Debug, Default)]
pub struct PolyGcStats {
    pub minor_collections: u64,
    pub major_collections: u64,
    pub objects_copied: u64,
    pub objects_promoted: u64,
    pub objects_reclaimed: u64,
    pub weak_refs_cleared: u64,
    pub max_major_slice_us: u64,
    pub last_major_slice_us: u64,
}

/// Per-isolate exact moving GC state.
#[derive(Clone, Debug)]
pub struct PolyGcState {
    pub handles: HandleArena,
    pub stackmaps: StackMapTable,
    pub cards: CardTable,
    pub objects: HashMap<u32, GcHeapObject>,
    pub next_id: u32,
    pub nursery_limit: usize,
    pub nursery_count: usize,
    pub gc_every_alloc: bool,
    pub stats: PolyGcStats,
    old_gray: Vec<u32>,
    old_marking: bool,
}

impl Default for PolyGcState {
    fn default() -> Self {
        Self::new()
    }
}

impl PolyGcState {
    pub fn new() -> Self {
        Self {
            handles: HandleArena::new(),
            stackmaps: StackMapTable::new(),
            cards: CardTable::new(1024),
            objects: HashMap::new(),
            next_id: 1,
            nursery_limit: 1024,
            nursery_count: 0,
            gc_every_alloc: false,
            stats: PolyGcStats::default(),
            old_gray: Vec::new(),
            old_marking: false,
        }
    }

    /// Allocate a new object in the nursery, triggering a minor scavenge if needed.
    pub fn alloc(&mut self, tag: u32, fields: Vec<GcObjRef>, payload_bytes: Vec<u8>) -> GcObjRef {
        if self.gc_every_alloc || self.nursery_count >= self.nursery_limit {
            self.minor_scavenge();
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if id == u32::MAX {
            self.next_id = 1;
        }
        self.objects.insert(
            id,
            GcHeapObject {
                age: 0,
                in_old_space: false,
                tag,
                fields,
                weak_target: None,
                payload_bytes,
                forward: None,
                marked: false,
            },
        );
        self.nursery_count += 1;
        GcObjRef(id)
    }

    /// Allocate a `WeakRef` pointing to `target`.
    pub fn alloc_weak_ref(&mut self, target: GcObjRef) -> GcObjRef {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.objects.insert(
            id,
            GcHeapObject {
                age: 0,
                in_old_space: false,
                tag: 51, // PVEC_WEAK_REF
                fields: Vec::new(),
                weak_target: Some(target),
                payload_bytes: Vec::new(),
                forward: None,
                marked: false,
            },
        );
        self.nursery_count += 1;
        GcObjRef(id)
    }

    /// Write a field with a 512B card-table barrier when an old object references a young one.
    pub fn write_field(&mut self, owner: GcObjRef, field_idx: usize, value: GcObjRef) {
        let val_is_young = !value.is_null()
            && self
                .objects
                .get(&value.0)
                .is_some_and(|o| !o.in_old_space);
        let owner_is_old = self
            .objects
            .get(&owner.0)
            .is_some_and(|o| o.in_old_space);
        if let Some(obj) = self.objects.get_mut(&owner.0) {
            if field_idx >= obj.fields.len() {
                obj.fields.resize(field_idx + 1, GcObjRef::NULL);
            }
            obj.fields[field_idx] = value;
        }
        if owner_is_old && val_is_young {
            self.cards.mark_dirty((owner.0 as usize).saturating_mul(64));
        }
    }

    /// Run a Cheney copying minor scavenge evacuating live nursery objects into fresh IDs
    /// (simulating semi-space relocation) and promoting aged survivors to old space.
    pub fn minor_scavenge(&mut self) {
        self.stats.minor_collections += 1;
        let mut new_objects: HashMap<u32, GcHeapObject> = HashMap::new();
        let mut forward_map: HashMap<u32, GcObjRef> = HashMap::new();
        let mut queue: Vec<u32> = Vec::new();
        let mut next_id = self.next_id;

        let mut old_ids: Vec<u32> = Vec::new();
        for (&id, obj) in &self.objects {
            if obj.in_old_space {
                old_ids.push(id);
            }
        }
        let dirty_cards: HashSet<usize> = self.cards.drain_dirty().into_iter().collect();

        // Preserve old-space objects and collect card-marked remembered roots.
        let mut extra_roots: Vec<GcObjRef> = Vec::new();
        for oid in &old_ids {
            if let Some(obj) = self.objects.get(oid) {
                let card = CardTable::card_index((*oid as usize).saturating_mul(64));
                if dirty_cards.contains(&card) {
                    for &f in &obj.fields {
                        if !f.is_null() {
                            extra_roots.push(f);
                        }
                    }
                }
            }
        }

        let evacuate = |old_ref: &mut GcObjRef,
                        objects: &HashMap<u32, GcHeapObject>,
                        new_objects: &mut HashMap<u32, GcHeapObject>,
                        forward_map: &mut HashMap<u32, GcObjRef>,
                        queue: &mut Vec<u32>,
                        next_id: &mut u32,
                        copied: &mut u64,
                        promoted: &mut u64| {
            if old_ref.is_null() {
                return;
            }
            if let Some(&mapped) = forward_map.get(&old_ref.0) {
                *old_ref = mapped;
                return;
            }
            let Some(orig) = objects.get(&old_ref.0) else {
                *old_ref = GcObjRef::NULL;
                return;
            };
            if orig.in_old_space {
                return;
            }
            let new_id = *next_id;
            *next_id = next_id.wrapping_add(1);
            if *next_id == u32::MAX {
                *next_id = 1;
            }
            let mut cloned = orig.clone();
            cloned.age = cloned.age.saturating_add(1);
            if cloned.age >= TENURE_AGE {
                cloned.in_old_space = true;
                *promoted += 1;
            }
            cloned.forward = None;
            let new_ref = GcObjRef(new_id);
            forward_map.insert(old_ref.0, new_ref);
            new_objects.insert(new_id, cloned);
            queue.push(new_id);
            *old_ref = new_ref;
            *copied += 1;
        };

        let mut copied = 0u64;
        let mut promoted = 0u64;

        // 1. Evacuate exact roots from HandleArena.
        self.handles.visit_roots_mut(|r| {
            evacuate(
                r,
                &self.objects,
                &mut new_objects,
                &mut forward_map,
                &mut queue,
                &mut next_id,
                &mut copied,
                &mut promoted,
            );
        });

        // 2. Evacuate young references reachable from dirty old-space cards.
        let mut rem_updates: Vec<(u32, usize, GcObjRef)> = Vec::new();
        for oid in &old_ids {
            let card = CardTable::card_index((*oid as usize).saturating_mul(64));
            if dirty_cards.contains(&card) {
                if let Some(obj) = self.objects.get(oid) {
                    for (idx, mut f) in obj.fields.iter().copied().enumerate() {
                        let before = f;
                        evacuate(
                            &mut f,
                            &self.objects,
                            &mut new_objects,
                            &mut forward_map,
                            &mut queue,
                            &mut next_id,
                            &mut copied,
                            &mut promoted,
                        );
                        if f != before {
                            rem_updates.push((*oid, idx, f));
                        }
                    }
                }
            }
        }
        let _ = extra_roots;

        // 3. Cheney BFS scan of copied objects.
        let mut head = 0usize;
        while head < queue.len() {
            let id = queue[head];
            head += 1;
            let mut fields = new_objects
                .get(&id)
                .map(|o| o.fields.clone())
                .unwrap_or_default();
            for f in &mut fields {
                evacuate(
                    f,
                    &self.objects,
                    &mut new_objects,
                    &mut forward_map,
                    &mut queue,
                    &mut next_id,
                    &mut copied,
                    &mut promoted,
                );
            }
            if let Some(obj) = new_objects.get_mut(&id) {
                obj.fields = fields;
            }
        }

        // 4. Re-insert surviving old-space objects and apply card-table rewrites.
        let mut young_before = 0u64;
        for (id, obj) in self.objects.drain() {
            if obj.in_old_space {
                new_objects.insert(id, obj);
            } else {
                young_before += 1;
            }
        }
        for (oid, idx, new_ref) in rem_updates {
            if let Some(obj) = new_objects.get_mut(&oid) {
                if idx < obj.fields.len() {
                    obj.fields[idx] = new_ref;
                }
            }
        }

        // 5. Update WeakRefs (forward live targets, clear dead ones).
        let mut cleared = 0u64;
        let ids: Vec<u32> = new_objects.keys().copied().collect();
        for id in ids {
            let weak = new_objects.get(&id).and_then(|o| o.weak_target);
            if let Some(target) = weak {
                if let Some(&fwd) = forward_map.get(&target.0) {
                    if let Some(obj) = new_objects.get_mut(&id) {
                        obj.weak_target = Some(fwd);
                    }
                } else if !new_objects.contains_key(&target.0) {
                    if let Some(obj) = new_objects.get_mut(&id) {
                        obj.weak_target = None;
                    }
                    cleared += 1;
                }
            }
        }

        let young_after = new_objects.values().filter(|o| !o.in_old_space).count();
        self.stats.objects_copied += copied;
        self.stats.objects_promoted += promoted;
        self.stats.objects_reclaimed += young_before.saturating_sub(copied);
        self.stats.weak_refs_cleared += cleared;
        self.nursery_count = young_after;
        self.next_id = next_id;
        self.objects = new_objects;
    }

    /// Execute one incremental major GC mark-sweep slice bounded by `budget_us`.
    /// Returns `true` when the major cycle completed.
    pub fn major_gc_slice(&mut self, budget_us: u64) -> bool {
        let t0 = Instant::now();
        let budget = Duration::from_micros(budget_us.max(1));

        if !self.old_marking {
            self.old_marking = true;
            for obj in self.objects.values_mut() {
                obj.marked = false;
            }
            self.old_gray.clear();
            let mut roots = Vec::new();
            self.handles.visit_roots_mut(|r| {
                if !r.is_null() {
                    roots.push(r.0);
                }
            });
            for rid in roots {
                if let Some(obj) = self.objects.get_mut(&rid) {
                    if !obj.marked {
                        obj.marked = true;
                        self.old_gray.push(rid);
                    }
                }
            }
        }

        while let Some(id) = self.old_gray.pop() {
            let fields = self
                .objects
                .get(&id)
                .map(|o| o.fields.clone())
                .unwrap_or_default();
            for f in fields {
                if !f.is_null() {
                    if let Some(child) = self.objects.get_mut(&f.0) {
                        if !child.marked {
                            child.marked = true;
                            self.old_gray.push(f.0);
                        }
                    }
                }
            }
            if t0.elapsed() >= budget {
                let us = t0.elapsed().as_micros() as u64;
                self.stats.last_major_slice_us = us;
                self.stats.max_major_slice_us = self.stats.max_major_slice_us.max(us);
                return false;
            }
        }

        // Sweep unmarked objects and clear dangling WeakRefs.
        let before = self.objects.len() as u64;
        self.objects.retain(|_, obj| obj.marked);
        let after = self.objects.len() as u64;
        let dead_reclaimed = before.saturating_sub(after);
        let live_keys: HashSet<u32> = self.objects.keys().copied().collect();
        let mut cleared = 0u64;
        for obj in self.objects.values_mut() {
            if let Some(t) = obj.weak_target {
                if !live_keys.contains(&t.0) {
                    obj.weak_target = None;
                    cleared += 1;
                }
            }
        }
        self.nursery_count = self.objects.values().filter(|o| !o.in_old_space).count();
        self.old_marking = false;
        self.stats.major_collections += 1;
        self.stats.objects_reclaimed += dead_reclaimed;
        self.stats.weak_refs_cleared += cleared;
        let us = t0.elapsed().as_micros() as u64;
        self.stats.last_major_slice_us = us;
        self.stats.max_major_slice_us = self.stats.max_major_slice_us.max(us);
        true
    }

    /// Run incremental major GC slices until completion.
    pub fn major_collect_full(&mut self) {
        while !self.major_gc_slice(MAJOR_GC_SLICE_BUDGET_US) {}
    }

    #[inline]
    pub fn live_object_count(&self) -> usize {
        self.objects.len()
    }
}
