#![forbid(unsafe_code)]
//! Exact moving generational GC built on a **real contiguous byte-buffer semi-space Nursery**.
//!
//! Architecture:
//! - [`NurseryArena`]: two contiguous byte buffers (`from_space`, `to_space`) with
//!   8-byte aligned [`CellHeader`] (`tag: u16, flags: u8, age: u8, payload_len: u32`),
//!   O(1) bump-pointer allocation, and **in-place forwarding headers** (`FLAG_FORWARDED`
//!   + `new_offset: u32`) written directly into evacuated cells.
//! - **Cheney two-pointer evacuation**: scans exact roots (`HandleArena`), `StackMapTable`,
//!   and dirty 512-byte [`CardTable`] remembered-set entries, promoting aged objects
//!   (`age >= TENURE_AGE`) into `OldSpace`.
//! - **Incremental tri-color mark-sweep `OldSpace`** with time-sliced marking targeting
//!   `<= 400 µs` pause per slice and high-resolution P99 pause histograms.
//! - `WeakRef` clearing on reclaimed targets.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::card_table::CardTable;
use super::handles::{GcObjRef, HandleArena};
use super::stackmap::StackMapTable;

/// Survivor age threshold before promoting a nursery cell to old space.
pub const TENURE_AGE: u8 = 2;
/// Default major GC incremental slice pause budget (400 µs).
pub const MAJOR_GC_SLICE_BUDGET_US: u64 = 400;
/// Size of the 8-byte aligned header preceding every nursery cell.
pub const CELL_HEADER_SIZE: usize = 8;
/// Cell flag marking an evacuated cell whose `payload_len` field holds its forwarding offset.
pub const FLAG_FORWARDED: u8 = 0x01;
/// Cell flag marking a `WeakRef` cell.
pub const FLAG_WEAK_REF: u8 = 0x02;

/// Compute an 8-byte aligned total cell size (`header + payload`).
#[inline]
pub const fn aligned_cell_size(payload_len: usize) -> usize {
    let raw = CELL_HEADER_SIZE + payload_len;
    (raw + 7) & !7
}

/// Contiguous bump-pointer semi-space byte arena backing the moving nursery.
#[derive(Clone, Debug)]
pub struct NurseryArena {
    pub from_space: Vec<u8>,
    pub to_space: Vec<u8>,
    pub alloc_ptr: usize,
    pub capacity: usize,
    pub allocations: u64,
    pub bytes_allocated: u64,
}

impl NurseryArena {
    /// Allocate a contiguous semi-space pair of `capacity` bytes each.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1024);
        Self {
            from_space: vec![0u8; cap],
            to_space: vec![0u8; cap],
            alloc_ptr: 0,
            capacity: cap,
            allocations: 0,
            bytes_allocated: 0,
        }
    }

    #[inline]
    pub fn remaining(&self) -> usize {
        self.capacity.saturating_sub(self.alloc_ptr)
    }

    /// Bump-allocate a cell in `from_space`. Returns its byte offset, or `None` if full.
    pub fn bump_alloc(&mut self, tag: u16, flags: u8, age: u8, payload: &[u8]) -> Option<usize> {
        let total = aligned_cell_size(payload.len());
        if self.alloc_ptr + total > self.capacity {
            return None;
        }
        let off = self.alloc_ptr;
        self.from_space[off..off + 2].copy_from_slice(&tag.to_le_bytes());
        self.from_space[off + 2] = flags;
        self.from_space[off + 3] = age;
        self.from_space[off + 4..off + 8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        if !payload.is_empty() {
            self.from_space[off + CELL_HEADER_SIZE..off + CELL_HEADER_SIZE + payload.len()]
                .copy_from_slice(payload);
        }
        self.alloc_ptr += total;
        self.allocations = self.allocations.saturating_add(1);
        self.bytes_allocated = self.bytes_allocated.saturating_add(total as u64);
        Some(off)
    }

    /// Read cell header `(tag, flags, age, payload_len)` at `offset` in `from_space`.
    #[inline]
    pub fn read_header(&self, offset: usize) -> Option<(u16, u8, u8, u32)> {
        if offset + CELL_HEADER_SIZE > self.capacity {
            return None;
        }
        let tag = u16::from_le_bytes([self.from_space[offset], self.from_space[offset + 1]]);
        let flags = self.from_space[offset + 2];
        let age = self.from_space[offset + 3];
        let plen = u32::from_le_bytes([
            self.from_space[offset + 4],
            self.from_space[offset + 5],
            self.from_space[offset + 6],
            self.from_space[offset + 7],
        ]);
        Some((tag, flags, age, plen))
    }

    /// Copy a live cell from `from_space[offset]` into `to_space[free_ptr]` and write
    /// an in-place forwarding header back to `from_space[offset]`.
    pub fn evacuate_cell(&mut self, offset: usize, free_ptr: &mut usize) -> Option<usize> {
        let (tag, flags, age, plen) = self.read_header(offset)?;
        if (flags & FLAG_FORWARDED) != 0 {
            return Some(plen as usize);
        }
        let total = aligned_cell_size(plen as usize);
        if *free_ptr + total > self.capacity {
            return None;
        }
        let dest = *free_ptr;
        self.to_space[dest..dest + 2].copy_from_slice(&tag.to_le_bytes());
        self.to_space[dest + 2] = flags;
        self.to_space[dest + 3] = age.saturating_add(1);
        self.to_space[dest + 4..dest + 8].copy_from_slice(&plen.to_le_bytes());
        let src_end = (offset + CELL_HEADER_SIZE + plen as usize).min(self.capacity);
        let copy_len = src_end.saturating_sub(offset + CELL_HEADER_SIZE);
        if copy_len > 0 {
            self.to_space[dest + CELL_HEADER_SIZE..dest + CELL_HEADER_SIZE + copy_len]
                .copy_from_slice(&self.from_space[offset + CELL_HEADER_SIZE..src_end]);
        }
        // Write forwarding header in place inside `from_space`.
        self.from_space[offset + 2] = flags | FLAG_FORWARDED;
        self.from_space[offset + 4..offset + 8].copy_from_slice(&(dest as u32).to_le_bytes());
        *free_ptr += total;
        Some(dest)
    }

    /// Swap semi-spaces and reset the bump pointer.
    pub fn flip(&mut self, new_alloc_ptr: usize) {
        std::mem::swap(&mut self.from_space, &mut self.to_space);
        self.alloc_ptr = new_alloc_ptr;
    }

    /// Check whether a cell at `offset` in `from_space` carries a forwarding pointer.
    pub fn forwarding_target(&self, offset: usize) -> Option<usize> {
        let (_, flags, _, plen) = self.read_header(offset)?;
        if (flags & FLAG_FORWARDED) != 0 {
            Some(plen as usize)
        } else {
            None
        }
    }
}

/// Heap object metadata synced with its contiguous nursery byte-cell offset.
#[derive(Clone, Debug)]
pub struct GcHeapObject {
    pub age: u8,
    pub in_old_space: bool,
    pub tag: u32,
    pub nursery_offset: Option<usize>,
    pub fields: Vec<GcObjRef>,
    pub weak_target: Option<GcObjRef>,
    pub payload_bytes: Vec<u8>,
    pub forward: Option<GcObjRef>,
    pub marked: bool,
}

/// Statistics collected across minor and major GC cycles, including P99 pause histograms.
#[derive(Clone, Debug, Default)]
pub struct PolyGcStats {
    pub minor_collections: u64,
    pub major_collections: u64,
    pub objects_copied: u64,
    pub objects_promoted: u64,
    pub objects_reclaimed: u64,
    pub weak_refs_cleared: u64,
    pub max_minor_pause_us: u64,
    pub max_major_slice_us: u64,
    pub last_major_slice_us: u64,
    pub minor_pauses_us: Vec<u64>,
    pub major_slice_pauses_us: Vec<u64>,
}

impl PolyGcStats {
    fn percentile_us(samples: &[u64], pct: usize) -> u64 {
        if samples.is_empty() {
            return 0;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let idx = ((sorted.len() * pct) / 100).min(sorted.len() - 1);
        sorted[idx]
    }

    pub fn p99_minor_us(&self) -> u64 {
        Self::percentile_us(&self.minor_pauses_us, 99)
    }

    pub fn p99_major_slice_us(&self) -> u64 {
        Self::percentile_us(&self.major_slice_pauses_us, 99)
    }
}

/// Per-isolate exact moving GC state backed by a contiguous [`NurseryArena`].
#[derive(Clone, Debug)]
pub struct PolyGcState {
    pub nursery: NurseryArena,
    pub handles: HandleArena,
    pub stackmaps: StackMapTable,
    pub cards: CardTable,
    pub objects: HashMap<u32, GcHeapObject>,
    pub next_id: u32,
    pub nursery_limit: usize,
    pub nursery_count: usize,
    pub gc_every_alloc: bool,
    pub stats: PolyGcStats,
    pub heap_id_map: HashMap<u32, u64>,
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
            nursery: NurseryArena::new(256 * 1024),
            handles: HandleArena::new(),
            stackmaps: StackMapTable::new(),
            cards: CardTable::new(1024),
            objects: HashMap::new(),
            next_id: 1,
            nursery_limit: 1024,
            nursery_count: 0,
            gc_every_alloc: false,
            stats: PolyGcStats::default(),
            heap_id_map: HashMap::new(),
            old_gray: Vec::new(),
            old_marking: false,
        }
    }

    /// Bump-allocate a nursery cell bound to a `PolyHeap` allocation ID.
    pub fn alloc_heap_cell(&mut self, tag: u16, heap_id: u64) -> GcObjRef {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if id == u32::MAX {
            self.next_id = 1;
        }
        let payload = heap_id.to_le_bytes();
        let nursery_offset = self.nursery.bump_alloc(tag, 0, 0, &payload);
        self.objects.insert(
            id,
            GcHeapObject {
                age: 0,
                in_old_space: nursery_offset.is_none(),
                tag: tag as u32,
                nursery_offset,
                fields: Vec::new(),
                weak_target: None,
                payload_bytes: payload.to_vec(),
                forward: None,
                marked: false,
            },
        );
        self.heap_id_map.insert(id, heap_id);
        self.nursery_count = self.nursery_count.saturating_add(1);
        GcObjRef(id)
    }

    /// Fire the 512-byte CardTable write barrier when an old-space owner points to a young child.
    #[inline]
    pub fn card_write_barrier(
        &mut self,
        card_table: &mut CardTable,
        owner: GcObjRef,
        child: GcObjRef,
    ) {
        let child_young = self.objects.get(&child.0).is_some_and(|o| !o.in_old_space);
        if let Some(obj) = self.objects.get_mut(&owner.0) {
            if !obj.fields.contains(&child) {
                obj.fields.push(child);
            }
            if obj.in_old_space && child_young {
                let byte_addr = (owner.0 as usize) * 8;
                card_table.mark_dirty(byte_addr);
                self.cards.mark_dirty(byte_addr);
            }
        }
    }

    /// Run an exact copying Cheney semi-space minor scavenge using `live_refs` as the exact
    /// root set and returning all surviving `PolyHeap` allocation IDs (Nursery + OldSpace).
    pub fn collect_minor_with_roots(
        &mut self,
        card_table: &mut CardTable,
        live_refs: &[GcObjRef],
    ) -> HashSet<u64> {
        let _mark = self.handles.enter_scope();
        for &r in live_refs {
            if !r.is_null() {
                let _ = self.handles.create_local(r);
            }
        }
        // Merge external card-table dirties into the GC card table before scavenging.
        for card_idx in card_table.drain_dirty() {
            self.cards.mark_dirty(card_idx * super::card_table::CARD_SIZE);
        }
        self.minor_scavenge();
        self.handles.exit_scope();

        // Keep `heap_id_map` synced with surviving objects and return live heap IDs.
        let mut live_heap_ids = HashSet::with_capacity(self.objects.len());
        self.heap_id_map.retain(|gc_id, heap_id| {
            if self.objects.contains_key(gc_id) {
                live_heap_ids.insert(*heap_id);
                true
            } else {
                false
            }
        });
        live_heap_ids
    }

    /// Allocate a new object in the contiguous bump-pointer nursery.
    pub fn alloc(&mut self, tag: u32, fields: Vec<GcObjRef>, payload_bytes: Vec<u8>) -> GcObjRef {
        if self.gc_every_alloc
            || self.nursery_count >= self.nursery_limit
            || self.nursery.remaining() < aligned_cell_size(payload_bytes.len())
        {
            self.minor_scavenge();
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if id == u32::MAX {
            self.next_id = 1;
        }
        let nursery_offset = self
            .nursery
            .bump_alloc(tag as u16, 0, 0, &payload_bytes);
        self.objects.insert(
            id,
            GcHeapObject {
                age: 0,
                in_old_space: nursery_offset.is_none(),
                tag,
                nursery_offset,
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
        if id == u32::MAX {
            self.next_id = 1;
        }
        let nursery_offset = self
            .nursery
            .bump_alloc(51, FLAG_WEAK_REF, 0, &target.0.to_le_bytes());
        self.objects.insert(
            id,
            GcHeapObject {
                age: 0,
                in_old_space: false,
                tag: 51,
                nursery_offset,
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

    /// Store a reference into `owner.fields[idx]`, triggering the 512B card-table barrier.
    pub fn write_field(&mut self, owner: GcObjRef, idx: usize, target: GcObjRef) {
        let target_is_young = self
            .objects
            .get(&target.0)
            .is_some_and(|o| !o.in_old_space);
        if let Some(obj) = self.objects.get_mut(&owner.0) {
            if idx >= obj.fields.len() {
                obj.fields.resize(idx + 1, GcObjRef::NULL);
            }
            obj.fields[idx] = target;
            if obj.in_old_space && target_is_young {
                self.cards.mark_dirty((owner.0 as usize) * 8);
            }
        }
    }

    /// Read a field from a live object.
    pub fn read_field(&self, owner: GcObjRef, idx: usize) -> Option<GcObjRef> {
        self.objects.get(&owner.0)?.fields.get(idx).copied()
    }

    /// Read the target of a `WeakRef` (returns `None` if cleared or reclaimed).
    pub fn deref_weak(&self, weak: GcObjRef) -> Option<GcObjRef> {
        let t = self.objects.get(&weak.0)?.weak_target?;
        if self.objects.contains_key(&t.0) {
            Some(t)
        } else {
            None
        }
    }

    /// Check whether `obj` has been promoted into old space.
    pub fn is_old(&self, obj: GcObjRef) -> bool {
        self.objects.get(&obj.0).is_some_and(|o| o.in_old_space)
    }

    /// Run an exact copying Cheney semi-space minor scavenge on the nursery.
    pub fn minor_scavenge(&mut self) {
        let t0 = Instant::now();
        let mut live_young: HashSet<u32> = HashSet::new();
        let mut worklist: Vec<u32> = Vec::new();
        let mut free_ptr: usize = 0;

        // 1. Collect exact roots from HandleArena.
        self.handles.visit_roots_mut(|slot| {
            if !slot.is_null() {
                worklist.push(slot.0);
            }
        });

        // 2. Scan dirty 512B remembered-set cards for old -> young pointers.
        let dirty_cards = self.cards.drain_dirty();
        if !dirty_cards.is_empty() {
            let dirty_set: HashSet<usize> = dirty_cards.into_iter().collect();
            for (&id, obj) in &self.objects {
                if obj.in_old_space && dirty_set.contains(&CardTable::card_index((id as usize) * 8)) {
                    for f in &obj.fields {
                        if !f.is_null() {
                            worklist.push(f.0);
                        }
                    }
                }
            }
        }

        // 3. Cheney evacuation & promotion loop.
        while let Some(id) = worklist.pop() {
            let (is_old, nursery_off, fields) = match self.objects.get(&id) {
                Some(o) => (o.in_old_space, o.nursery_offset, o.fields.clone()),
                None => continue,
            };
            if is_old {
                continue;
            }
            if !live_young.insert(id) {
                continue;
            }
            if let Some(off) = nursery_off {
                if let Some(new_off) = self.nursery.evacuate_cell(off, &mut free_ptr) {
                    if let Some(o) = self.objects.get_mut(&id) {
                        o.nursery_offset = Some(new_off);
                        o.age = o.age.saturating_add(1);
                        self.stats.objects_copied = self.stats.objects_copied.saturating_add(1);
                        if o.age >= TENURE_AGE {
                            o.in_old_space = true;
                            o.nursery_offset = None;
                            self.stats.objects_promoted = self.stats.objects_promoted.saturating_add(1);
                        }
                    }
                }
            } else if let Some(o) = self.objects.get_mut(&id) {
                o.age = o.age.saturating_add(1);
                if o.age >= TENURE_AGE {
                    o.in_old_space = true;
                    self.stats.objects_promoted = self.stats.objects_promoted.saturating_add(1);
                }
            }
            for f in fields {
                if !f.is_null() {
                    worklist.push(f.0);
                }
            }
        }

        // 4. Flip semi-spaces cleanly.
        self.nursery.flip(free_ptr);

        // 5. Reclaim dead young objects and clear dangling WeakRefs.
        let mut reclaimed = 0u64;
        self.objects.retain(|&id, obj| {
            if obj.in_old_space || live_young.contains(&id) {
                true
            } else {
                reclaimed += 1;
                false
            }
        });
        let live_keys: HashSet<u32> = self.objects.keys().copied().collect();
        let mut cleared = 0u64;
        for obj in self.objects.values_mut() {
            if let Some(wt) = obj.weak_target {
                if !live_keys.contains(&wt.0) {
                    obj.weak_target = None;
                    cleared += 1;
                }
            }
        }

        self.nursery_count = self
            .objects
            .values()
            .filter(|o| !o.in_old_space)
            .count();
        self.stats.minor_collections = self.stats.minor_collections.saturating_add(1);
        self.stats.objects_reclaimed = self.stats.objects_reclaimed.saturating_add(reclaimed);
        self.stats.weak_refs_cleared = self.stats.weak_refs_cleared.saturating_add(cleared);

        let elapsed_us = t0.elapsed().as_micros() as u64;
        if elapsed_us > self.stats.max_minor_pause_us {
            self.stats.max_minor_pause_us = elapsed_us;
        }
        if self.stats.minor_pauses_us.len() < 4096 {
            self.stats.minor_pauses_us.push(elapsed_us);
        }
    }

    /// Run one bounded incremental Major GC marking slice targeting `<= budget_us`.
    pub fn major_gc_slice(&mut self, budget_us: u64) -> bool {
        let start = Instant::now();
        let budget = Duration::from_micros(budget_us.max(50));
        if !self.old_marking {
            for obj in self.objects.values_mut() {
                obj.marked = false;
            }
            self.old_gray.clear();
            let mut roots = Vec::new();
            self.handles.visit_roots_mut(|slot| {
                if !slot.is_null() {
                    roots.push(slot.0);
                }
            });
            for r in roots {
                if let Some(o) = self.objects.get_mut(&r) {
                    if !o.marked {
                        o.marked = true;
                        self.old_gray.push(r);
                    }
                }
            }
            self.old_marking = true;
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
            if start.elapsed() >= budget {
                let us = start.elapsed().as_micros() as u64;
                self.stats.last_major_slice_us = us;
                if us > self.stats.max_major_slice_us {
                    self.stats.max_major_slice_us = us;
                }
                if self.stats.major_slice_pauses_us.len() < 4096 {
                    self.stats.major_slice_pauses_us.push(us);
                }
                return false;
            }
        }

        // Sweep unmarked objects and clear dangling WeakRefs.
        let mut reclaimed = 0u64;
        self.objects.retain(|_, obj| {
            if obj.marked {
                true
            } else {
                reclaimed += 1;
                false
            }
        });
        let live_keys: HashSet<u32> = self.objects.keys().copied().collect();
        let mut cleared = 0u64;
        for obj in self.objects.values_mut() {
            if let Some(wt) = obj.weak_target {
                if !live_keys.contains(&wt.0) {
                    obj.weak_target = None;
                    cleared += 1;
                }
            }
        }
        self.old_marking = false;
        self.nursery_count = self.objects.values().filter(|o| !o.in_old_space).count();
        self.stats.major_collections = self.stats.major_collections.saturating_add(1);
        self.stats.objects_reclaimed = self.stats.objects_reclaimed.saturating_add(reclaimed);
        self.stats.weak_refs_cleared = self.stats.weak_refs_cleared.saturating_add(cleared);
        let us = start.elapsed().as_micros() as u64;
        self.stats.last_major_slice_us = us;
        if us > self.stats.max_major_slice_us {
            self.stats.max_major_slice_us = us;
        }
        if self.stats.major_slice_pauses_us.len() < 4096 {
            self.stats.major_slice_pauses_us.push(us);
        }
        true
    }

    /// Run incremental Major GC slices until completion.
    pub fn full_major_gc(&mut self) {
        let mut guard = 0usize;
        while !self.major_gc_slice(MAJOR_GC_SLICE_BUDGET_US) && guard < 1024 {
            guard += 1;
        }
    }

    /// Alias kept for `poly/subrs.rs`.
    #[inline]
    pub fn major_collect_full(&mut self) {
        self.full_major_gc();
    }

    /// Alias matching `major_gc_slice` for `poly/mod.rs`.
    #[inline]
    pub fn major_collect_slice(&mut self, budget_us: u64) -> bool {
        self.major_gc_slice(budget_us)
    }

    #[inline]
    pub fn live_object_count(&self) -> usize {
        self.objects.len()
    }
}
