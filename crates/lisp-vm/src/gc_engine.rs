//! Generational Bump-Allocated Nursery + Tri-Color Write-Barrier Incremental Major GC (`C17`).
//!
//! Architecture & mutator-safety invariants:
//! 1. **Per-Isolate `IsolateGcState` (No-GIL ownership)**:
//!    - Under `feature = "isolate_vm"`, every `IsolateContext` owns its own `IsolateGcState`
//!      (`nursery`, `major`, `stats`, phase flags, and `NURSERY_FAST_*` pointers), enabling
//!      zero-lock parallel execution across OS threads without cross-isolate interference.
//!    - Non-`isolate_vm` builds share one VM-lock-owned `IsolateGcState` across threads.
//! 2. **Young Nursery (`NurseryArena`, 512 KiB = 16 contiguous 32 KiB `cons_block`s)**:
//!    - Registered per-block in `alloc.rs`'s `mem_root` as `MEM_TYPE_CONS`, kept separate from
//!      the old-gen `cons_block` linked list. Unused/swept cells always hold `car = dead_object()`
//!      so conservative stack scans (`live_cons_holding`) remain 100% accurate.
//!    - `is_nursery_cons(ptr)` is a 2-instruction unsigned range subtraction against `nursery_base`.
//!    - Minor GC runs only at safepoints (`maybe_garbage_collect`) when `MajorGcPhase::Idle`
//!      and reclaims dead young conses in `< 0.3 ms` P99 without walking old-gen blocks.
//! 3. **Tri-Color Incremental Major GC (`MajorGcPhase::{Idle, Marking, Sweeping}`)**:
//!    - Never mutates `ARRAY_MARK_FLAG` on live `Lisp_String` / `Lisp_Vector` headers between
//!      incremental slices (avoiding `SCHARS` negative-length panics in the mutator). Instead,
//!      incremental marking sets out-of-line bits in `cons_block.gcmarkbits` for conses and
//!      records visited non-cons objects in an out-of-band `HashSet<usize>`.
//!    - Runs bounded `400 µs` mark and sweep slices at safepoints, finishing with a fast Atomic
//!      Remark + native non-cons sweep (`< 1.0 ms` P99 slice) and explicit synchronous drain on
//!      `(garbage-collect)` and `dump-emacs-portable`.

#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]

use core::ffi::c_void;
use std::time::Instant;

use crate::alloc::{BLOCK_ALIGN, CONS_BLOCK_SIZE, cons_block, deadp, object_ct};
use crate::common::*;

const NURSERY_BLOCKS: usize = 32;
const NURSERY_SPAN_BYTES: usize = NURSERY_BLOCKS * BLOCK_ALIGN; // 1 MiB
const MINOR_TRIGGER_ALLOCS: usize = 32_768;
const MINOR_TRIGGER_DIRTY_CONSES: usize = 65_536;
const MINOR_TRIGGER_NEW_VECTORS: usize = 32_768;
const MIN_NURSERY_USABLE_CONSES: usize = 4_096;
pub(crate) const MINOR_PREEMPT_MIN_ALLOCS: usize = MIN_NURSERY_USABLE_CONSES;
const MAX_RETIRED_ARENAS: usize = 64;
const SLICE_BUDGET_NS: u64 = 400_000; // 400 µs budget per mark/sweep slice to keep P99 < 1.0 ms

/// Fast open-addressed pointer/tagged-word set using Fibonacci hashing (0 = empty sentinel).
pub(crate) struct FxPtrSet {
    table: Vec<usize>,
    len: usize,
}

impl FxPtrSet {
    const INITIAL_CAP: usize = 64;

    pub(crate) const fn new() -> Self {
        Self {
            table: Vec::new(),
            len: 0,
        }
    }

    pub(crate) fn with_capacity(cap: usize) -> Self {
        if cap == 0 {
            return Self::new();
        }
        let target = cap
            .saturating_mul(10)
            .div_ceil(7)
            .next_power_of_two()
            .max(Self::INITIAL_CAP);
        Self {
            table: vec![0; target],
            len: 0,
        }
    }

    #[inline(always)]
    fn hash_ptr(key: usize) -> usize {
        let x = key ^ (key >> 12) ^ (key >> 24);
        let h = x.wrapping_mul(0x9E37_79B9_7F4A_7C15_u64 as usize);
        h ^ (h >> 32)
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        if !self.table.is_empty() {
            self.table.fill(0);
        }
        self.len = 0;
    }

    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.table.len()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    #[inline(always)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn rehash(&mut self, new_cap: usize) {
        let mut new_table = vec![0; new_cap];
        let mask = new_cap - 1;
        for &k in &self.table {
            if k != 0 {
                let mut idx = Self::hash_ptr(k) & mask;
                while new_table[idx] != 0 {
                    idx = (idx + 1) & mask;
                }
                new_table[idx] = k;
            }
        }
        self.table = new_table;
    }

    #[inline]
    pub(crate) fn insert(&mut self, key: usize) -> bool {
        if key == 0 {
            return false;
        }
        if self.table.is_empty() {
            self.table.resize(Self::INITIAL_CAP, 0);
        } else if (self.len + 1) * 10 >= self.table.len() * 7 {
            self.rehash(self.table.len() * 2);
        }
        let mask = self.table.len() - 1;
        let mut idx = Self::hash_ptr(key) & mask;
        loop {
            let slot = self.table[idx];
            if slot == 0 {
                self.table[idx] = key;
                self.len += 1;
                return true;
            }
            if slot == key {
                return false;
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline]
    pub(crate) fn contains(&self, key: usize) -> bool {
        if key == 0 || self.len == 0 || self.table.is_empty() {
            return false;
        }
        let mask = self.table.len() - 1;
        let mut idx = Self::hash_ptr(key) & mask;
        loop {
            let slot = self.table[idx];
            if slot == 0 {
                return false;
            }
            if slot == key {
                return true;
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline]
    pub(crate) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.table.iter().copied().filter(|&k| k != 0)
    }
}

impl Default for FxPtrSet {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MajorGcPhase {
    Idle = 0,
    Marking = 1,
    Sweeping = 2,
    Remark = 3,
}

#[cfg(unix)]
unsafe extern "C" {
    fn posix_memalign(memptr: *mut *mut c_void, alignment: usize, size: usize) -> core::ffi::c_int;
    fn free(ptr: *mut c_void);
    #[cfg(all(feature = "isolate_vm", target_os = "macos"))]
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    #[cfg(all(feature = "isolate_vm", target_os = "linux", target_env = "gnu"))]
    fn malloc_trim(pad: usize) -> core::ffi::c_int;
}

/// Fast lock-free phase query (`Idle = 0`, `Marking = 1`, `Sweeping = 2`, `Remark = 3`).
#[inline(always)]
pub fn major_phase() -> MajorGcPhase {
    // SAFETY: Short-scoped read of active isolate's (or VM's) GC phase.
    match unsafe { (*current_gc_ptr()).major_phase } {
        1 => MajorGcPhase::Marking,
        2 => MajorGcPhase::Sweeping,
        3 => MajorGcPhase::Remark,
        _ => MajorGcPhase::Idle,
    }
}

/// Two-instruction lock-free check whether raw pointer `ptr` lies inside `NurseryArena`.
#[inline(always)]
pub fn is_nursery_ptr(ptr: *const c_void) -> bool {
    // SAFETY: Short-scoped read of active isolate's (or VM's) nursery base address.
    let base = unsafe { (*current_gc_ptr()).nursery_base };
    base != 0 && (ptr as usize).wrapping_sub(base) < NURSERY_SPAN_BYTES
}

struct RetiredNurseryArena {
    base: usize,
    blocks: [*mut cons_block; NURSERY_BLOCKS],
    live_conses: usize,
}

// SAFETY: Every pointer inside `RetiredNurseryArena` belongs exclusively to its owning `IsolateGcState`.
unsafe impl Send for RetiredNurseryArena {}

struct NurseryState {
    initialized: bool,
    fast_published: bool,
    base: usize,
    blocks: [*mut cons_block; NURSERY_BLOCKS],
    oldbits: [[bits_word; 32]; NURSERY_BLOCKS],
    free_list: *mut Lisp_Cons,
    bump_block: usize,
    bump_idx: usize,
    allocs_since_minor: usize,
    live_conses: usize,
    total_conses: usize,
    retired_arenas: Vec<RetiredNurseryArena>,
    // Remembered set written by value write barrier when storing young pointers into old containers.
    remembered_nursery: Vec<Lisp_Object>,
    // Container-level remembered set written by slot barrier (`FxPtrSet` deduplicates per container).
    remembered_containers: FxPtrSet,
    // Old conses passed via `XCONS` whose fields may be mutated without `XSETCAR`/`XSETCDR`.
    dirty_old_conses: FxPtrSet,
    new_dirty_old_conses: usize,
    // Vectors/pseudovectors allocated since the last major cycle (some fields are initialized directly).
    young_vectors: Vec<usize>,
    new_young_vectors: usize,
    minor_filter_active: bool,
    minor_queue: Vec<*mut Lisp_Cons>,
}

// SAFETY: Every pointer inside `NurseryState` is exclusively owned by its owning `IsolateGcState`.
unsafe impl Send for NurseryState {}

impl NurseryState {
    const fn new() -> Self {
        Self {
            initialized: false,
            fast_published: false,
            base: 0,
            blocks: [core::ptr::null_mut(); NURSERY_BLOCKS],
            oldbits: [[0; 32]; NURSERY_BLOCKS],
            free_list: core::ptr::null_mut(),
            bump_block: 0,
            bump_idx: 0,
            allocs_since_minor: 0,
            live_conses: 0,
            total_conses: NURSERY_BLOCKS * CONS_BLOCK_SIZE,
            retired_arenas: Vec::new(),
            remembered_nursery: Vec::new(),
            remembered_containers: FxPtrSet::new(),
            dirty_old_conses: FxPtrSet::new(),
            new_dirty_old_conses: 0,
            young_vectors: Vec::new(),
            new_young_vectors: 0,
            minor_filter_active: false,
            minor_queue: Vec::new(),
        }
    }
}

#[inline]
unsafe fn publish_nursery_fast_list(gc: &mut IsolateGcState) {
    let free_conses = gc.nursery.total_conses.saturating_sub(gc.nursery.live_conses);
    gc.fast_allocs = 0;
    gc.fast_live_delta = 0;
    gc.nursery.allocs_since_minor = 0;
    if gc.nursery.free_list.is_null() || free_conses < MIN_NURSERY_USABLE_CONSES {
        gc.fast_free = core::ptr::null_mut();
        gc.nursery_exhausted = true;
        gc.nursery.fast_published = false;
    } else {
        gc.fast_free = gc.nursery.free_list;
        gc.nursery_exhausted = false;
        gc.nursery.fast_published = true;
    }
}

#[inline]
unsafe fn sync_nursery_fast_list_to_state(gc: &mut IsolateGcState) {
    if gc.nursery.fast_published {
        gc.nursery.free_list = gc.fast_free;
        gc.fast_free = core::ptr::null_mut();
        let allocs = gc.fast_allocs;
        gc.fast_allocs = 0;
        gc.nursery.allocs_since_minor = gc.nursery.allocs_since_minor.saturating_add(allocs);
        let delta = gc.fast_live_delta;
        gc.fast_live_delta = 0;
        if delta >= 0 {
            gc.nursery.live_conses = gc.nursery.live_conses.saturating_add(delta as usize);
        } else {
            gc.nursery.live_conses = gc.nursery.live_conses.saturating_sub((-delta) as usize);
        }
        gc.nursery.fast_published = false;
    }
}

struct MajorState {
    gray_stack: Vec<Lisp_Object>,
    visited_noncons: FxPtrSet,
    string_block_set: FxPtrSet,
    vector_block_set: FxPtrSet,
    remark_black_roots: Vec<Lisp_Object>,
    new_allocs_in_marking: Vec<Lisp_Object>,
    major_seed_active: bool,
    sweep_cursor: *mut cons_block,
    sweep_prev: *mut cons_block,
    sweep_first_block: *mut cons_block,
    sweep_first_lim: core::ffi::c_int,
    sweep_used: object_ct,
    sweep_free: object_ct,
    incr_budget_consed: EMACS_INT,
}

// SAFETY: Synchronized via single-owner `IsolateContext` (or active VM global lock).
unsafe impl Send for MajorState {}

impl MajorState {
    const fn new() -> Self {
        Self {
            gray_stack: Vec::new(),
            visited_noncons: FxPtrSet::new(),
            string_block_set: FxPtrSet::new(),
            vector_block_set: FxPtrSet::new(),
            remark_black_roots: Vec::new(),
            new_allocs_in_marking: Vec::new(),
            major_seed_active: false,
            sweep_cursor: core::ptr::null_mut(),
            sweep_prev: core::ptr::null_mut(),
            sweep_first_block: core::ptr::null_mut(),
            sweep_first_lim: 0,
            sweep_used: 0,
            sweep_free: 0,
            incr_budget_consed: 0,
        }
    }
}

#[derive(Default)]
struct GcStats {
    minor_count: u64,
    major_completed: u64,
    major_mark_slices: u64,
    major_sweep_slices: u64,
    minor_reclaimed_total: u64,
    minor_promoted_total: u64,
    minor_durations_us: Vec<u64>,
    major_slice_durations_us: Vec<u64>,
}

impl GcStats {
    const fn new() -> Self {
        Self {
            minor_count: 0,
            major_completed: 0,
            major_mark_slices: 0,
            major_sweep_slices: 0,
            minor_reclaimed_total: 0,
            minor_promoted_total: 0,
            minor_durations_us: Vec::new(),
            major_slice_durations_us: Vec::new(),
        }
    }
}

/// Per-isolate generational nursery + incremental major GC engine state.
pub(crate) struct IsolateGcState {
    major_phase: u8,
    minor_pending: bool,
    nursery_exhausted: bool,
    intercept_active: bool,
    nursery_base: usize,
    nursery_end: usize,
    fast_free: *mut Lisp_Cons,
    fast_allocs: usize,
    fast_live_delta: isize,
    pending_major_elapsed_ns: u64,
    static_root_slots: FxPtrSet,
    static_root_indexed_len: core::ffi::c_int,
    verified_static_root_cache: [usize; 16],
    nursery: NurseryState,
    major: MajorState,
    stats: GcStats,
}

// SAFETY: Every pointer and nursery block in `IsolateGcState` belongs exclusively to this isolate;
// an `IsolateContext` is entered on at most one OS thread at a time via `IsolateScopeGuard`.
unsafe impl Send for IsolateGcState {}

impl Default for IsolateGcState {
    fn default() -> Self {
        Self::new()
    }
}

impl IsolateGcState {
    pub(crate) const fn new() -> Self {
        Self {
            major_phase: MajorGcPhase::Idle as u8,
            minor_pending: false,
            nursery_exhausted: false,
            intercept_active: false,
            nursery_base: 0,
            nursery_end: 0,
            fast_free: core::ptr::null_mut(),
            fast_allocs: 0,
            fast_live_delta: 0,
            pending_major_elapsed_ns: 0,
            static_root_slots: FxPtrSet::new(),
            static_root_indexed_len: 0,
            verified_static_root_cache: [0; 16],
            nursery: NurseryState::new(),
            major: MajorState::new(),
            stats: GcStats::new(),
        }
    }
}

impl Drop for IsolateGcState {
    fn drop(&mut self) {
        // SAFETY: Idempotently frees any remaining nursery OS blocks when this state drops.
        unsafe {
            teardown_isolate_gc(self);
        }
    }
}

#[cfg(feature = "isolate_vm")]
#[cold]
#[inline(never)]
unsafe fn fallback_gc_ptr() -> *mut IsolateGcState {
    std::thread_local! {
        static FALLBACK_GC: core::cell::UnsafeCell<Option<Box<IsolateGcState>>> =
            const { core::cell::UnsafeCell::new(None) };
    }
    FALLBACK_GC.with(|cell| {
        // SAFETY: Thread-local fallback GC box is accessed only on the owning thread; no re-entrant mutable alias is held across this initializer.
        unsafe {
            let opt = &mut *cell.get();
            let boxed = opt.get_or_insert_with(|| Box::new(IsolateGcState::new()));
            &raw mut **boxed
        }
    })
}

#[cfg(feature = "isolate_vm")]
#[inline(always)]
unsafe fn current_gc_ptr() -> *mut IsolateGcState {
    // SAFETY: Fast path reads active `IsolateContext.gc`; falls back to TLS box when unit tests
    // exercise predicates outside an `IsolateScopeGuard`.
    if let Some(ptr) = unsafe { crate::sys::isolate::current_isolate_gc_ptr() } {
        return ptr;
    }
    // SAFETY: Fallback helper initializes and returns the thread-local GC box.
    unsafe { fallback_gc_ptr() }
}

#[cfg(not(feature = "isolate_vm"))]
#[inline(always)]
unsafe fn current_gc_ptr() -> *mut IsolateGcState {
    struct VmGcCell(core::cell::UnsafeCell<IsolateGcState>);
    // SAFETY: Non-`isolate_vm` editor builds share one heap/GC engine across Lisp threads under
    // the VM global lock.
    unsafe impl Sync for VmGcCell {}
    static GLOBAL_GC: VmGcCell = VmGcCell(core::cell::UnsafeCell::new(IsolateGcState::new()));
    GLOBAL_GC.0.get()
}

/// Idempotently release an isolate's nursery arena and reset GC state to uninitialized.
pub(crate) unsafe fn teardown_isolate_gc(gc: &mut IsolateGcState) {
    gc.fast_free = core::ptr::null_mut();
    gc.fast_allocs = 0;
    gc.fast_live_delta = 0;
    gc.major_phase = MajorGcPhase::Idle as u8;
    gc.minor_pending = false;
    gc.nursery_exhausted = false;
    gc.intercept_active = false;
    gc.nursery_base = 0;
    gc.nursery_end = 0;
    gc.pending_major_elapsed_ns = 0;
    gc.static_root_slots.clear();
    gc.static_root_indexed_len = 0;
    gc.verified_static_root_cache = [0; 16];

    gc.major = MajorState::new();
    gc.stats = GcStats::default();

    let base = gc.nursery.base;
    let retired = core::mem::take(&mut gc.nursery.retired_arenas);
    gc.nursery.base = 0;
    gc.nursery.initialized = false;
    gc.nursery.fast_published = false;
    gc.nursery.blocks.fill(core::ptr::null_mut());
    gc.nursery.oldbits.fill([0; 32]);
    gc.nursery.free_list = core::ptr::null_mut();
    gc.nursery.bump_block = 0;
    gc.nursery.bump_idx = 0;
    gc.nursery.allocs_since_minor = 0;
    gc.nursery.live_conses = 0;
    gc.nursery.remembered_nursery.clear();
    gc.nursery.remembered_containers.clear();
    gc.nursery.dirty_old_conses.clear();
    gc.nursery.new_dirty_old_conses = 0;
    gc.nursery.young_vectors.clear();
    gc.nursery.new_young_vectors = 0;
    gc.nursery.minor_filter_active = false;
    gc.nursery.minor_queue.clear();

    #[cfg(unix)]
    {
        if base != 0 {
            // SAFETY: `base` came from `posix_memalign` in `allocate_nursery_arena`.
            unsafe {
                free(base as *mut c_void);
            }
        }
        for arena in retired {
            if arena.base != 0 {
                // SAFETY: `arena.base` came from `posix_memalign` in `allocate_nursery_arena`.
                unsafe {
                    free(arena.base as *mut c_void);
                }
            }
        }
    }
    #[cfg(not(unix))]
    drop(retired);
}

/// Idempotently tear down the currently entered isolate's nursery arena before pdump unmapping.
pub(crate) unsafe fn teardown_current_isolate_gc() {
    // SAFETY: Caller is tearing down the current isolate before releasing pdump mappings.
    unsafe {
        teardown_isolate_gc(&mut *current_gc_ptr());
    }
}

/// Ask the OS allocator to release empty retained heap pages/magazines after isolate drop.
#[cfg(all(
    feature = "isolate_vm",
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub(crate) fn release_os_malloc_pressure() {
    #[cfg(target_os = "macos")]
    // SAFETY: Passing NULL flushes empty deferred-reclaim magazines across all macOS malloc
    // zones without affecting any live allocation; thread-safe per libsystem_malloc contract.
    unsafe {
        let _ = malloc_zone_pressure_relief(core::ptr::null_mut(), 0);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim(0)` releases free top/heap pages back to Linux without touching live allocations.
    unsafe {
        let _ = malloc_trim(0);
    }
}

/// Reset GC engine metadata on fresh VM startup (`init_alloc`).
pub unsafe fn reset_state() {
    // SAFETY: Runs during single-owner isolate `init_alloc`; releases any stale nursery blocks first.
    unsafe {
        let gc = &mut *current_gc_ptr();
        if gc.nursery.initialized || gc.nursery.base != 0 || !gc.nursery.retired_arenas.is_empty() {
            teardown_isolate_gc(gc);
        } else {
            gc.fast_free = core::ptr::null_mut();
            gc.fast_allocs = 0;
            gc.fast_live_delta = 0;
            gc.major = MajorState::new();
            gc.major_phase = MajorGcPhase::Idle as u8;
            gc.minor_pending = false;
            gc.nursery_exhausted = false;
            gc.intercept_active = false;
            gc.pending_major_elapsed_ns = 0;
            gc.static_root_slots.clear();
            gc.static_root_indexed_len = 0;
            gc.verified_static_root_cache = [0; 16];
            gc.nursery.fast_published = false;
            gc.nursery.remembered_nursery.clear();
            gc.nursery.remembered_containers.clear();
            gc.nursery.dirty_old_conses.clear();
            gc.nursery.new_dirty_old_conses = 0;
            gc.nursery.young_vectors.clear();
            gc.nursery.new_young_vectors = 0;
            gc.nursery.minor_queue.clear();
            gc.nursery.minor_filter_active = false;
            gc.stats = GcStats::default();
        }
    }
}

unsafe fn allocate_nursery_arena() -> Option<(usize, [*mut cons_block; NURSERY_BLOCKS], *mut Lisp_Cons)> {
    // SAFETY: Caller has released `&mut IsolateGcState`; allocates aligned 1 MiB nursery arena
    // and registers its blocks in `mem_root`.
    unsafe {
        #[cfg(unix)]
        {
            let mut raw: *mut c_void = core::ptr::null_mut();
            if posix_memalign(&raw mut raw, BLOCK_ALIGN, NURSERY_SPAN_BYTES) != 0 || raw.is_null() {
                return None;
            }
            core::ptr::write_bytes(raw as *mut u8, 0, NURSERY_SPAN_BYTES);
            let base = raw as usize;
            let blk_size = core::mem::size_of::<cons_block>();
            let mut blocks: [*mut cons_block; NURSERY_BLOCKS] =
                [core::ptr::null_mut(); NURSERY_BLOCKS];
            let mut free_head: *mut Lisp_Cons = core::ptr::null_mut();
            for b in (0..NURSERY_BLOCKS).rev() {
                let blk_ptr = (base + b * BLOCK_ALIGN) as *mut cons_block;
                blocks[b] = blk_ptr;
                for c in (0..CONS_BLOCK_SIZE).rev() {
                    let cell = &raw mut (*blk_ptr).conses[c];
                    (*cell).u.s.car = dead_object();
                    (*cell).u.s.u.chain = free_head;
                    free_head = cell;
                }
                crate::alloc::gc_register_nursery_block(blk_ptr as *mut c_void, blk_size);
            }
            Some((base, blocks, free_head))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

unsafe fn release_retired_arenas(arenas: Vec<RetiredNurseryArena>) {
    // SAFETY: Caller has released `&mut IsolateGcState`; unregisters each block from `mem_root`
    // and frees the backing `posix_memalign` allocation.
    unsafe {
        for arena in arenas {
            for blk in arena.blocks {
                if !blk.is_null() {
                    crate::alloc::gc_unregister_nursery_block(blk as *mut c_void);
                }
            }
            #[cfg(unix)]
            if arena.base != 0 {
                free(arena.base as *mut c_void);
            }
        }
    }
}

unsafe fn maybe_rotate_saturated_nursery() {
    // SAFETY: Caller has released `&mut IsolateGcState` and `major_phase == Idle`.
    unsafe {
        {
            let gc = &mut *current_gc_ptr();
            if !gc.nursery.initialized || gc.major_phase != MajorGcPhase::Idle as u8 {
                return;
            }
            let free_conses = gc
                .nursery
                .total_conses
                .saturating_sub(gc.nursery.live_conses);
            if free_conses >= MIN_NURSERY_USABLE_CONSES {
                return;
            }
            sync_nursery_fast_list_to_state(gc);
            let sparse_threshold = gc.nursery.total_conses / 4;
            if let Some(idx) = gc
                .nursery
                .retired_arenas
                .iter()
                .position(|a| a.live_conses < sparse_threshold)
            {
                let sparse = gc.nursery.retired_arenas.swap_remove(idx);
                let prev = RetiredNurseryArena {
                    base: gc.nursery.base,
                    blocks: gc.nursery.blocks,
                    live_conses: gc.nursery.live_conses,
                };
                gc.nursery.retired_arenas.push(prev);
                gc.nursery.base = sparse.base;
                gc.nursery.blocks = sparse.blocks;
                gc.nursery.oldbits.fill([0; 32]);
                let mut free_head: *mut Lisp_Cons = core::ptr::null_mut();
                let mut live = 0usize;
                for b in (0..NURSERY_BLOCKS).rev() {
                    let blk = gc.nursery.blocks[b];
                    if blk.is_null() {
                        continue;
                    }
                    for c in (0..CONS_BLOCK_SIZE).rev() {
                        let cell = &raw mut (*blk).conses[c];
                        let word = c / BITS_PER_BITS_WORD;
                        let bit = (1 as bits_word) << (c % BITS_PER_BITS_WORD);
                        if deadp((*cell).u.s.car) {
                            (*cell).u.s.u.chain = free_head;
                            free_head = cell;
                        } else {
                            gc.nursery.oldbits[b][word] |= bit;
                            live += 1;
                        }
                    }
                }
                gc.nursery.free_list = free_head;
                gc.nursery.live_conses = live;
                gc.nursery.allocs_since_minor = 0;
                gc.nursery.bump_block = NURSERY_BLOCKS;
                gc.nursery.bump_idx = 0;
                gc.nursery_base = sparse.base;
                gc.nursery_end = sparse.base + NURSERY_SPAN_BYTES;
                publish_nursery_fast_list(gc);
                return;
            }
            if gc.nursery.retired_arenas.len() >= MAX_RETIRED_ARENAS {
                return;
            }
        }

        let Some((new_base, new_blocks, new_free_head)) = allocate_nursery_arena() else {
            return;
        };

        let gc = &mut *current_gc_ptr();
        sync_nursery_fast_list_to_state(gc);
        let prev = RetiredNurseryArena {
            base: gc.nursery.base,
            blocks: gc.nursery.blocks,
            live_conses: gc.nursery.live_conses,
        };
        gc.nursery.retired_arenas.push(prev);
        gc.nursery.blocks = new_blocks;
        gc.nursery.base = new_base;
        gc.nursery.oldbits.fill([0; 32]);
        gc.nursery.bump_block = NURSERY_BLOCKS;
        gc.nursery.bump_idx = 0;
        gc.nursery.free_list = new_free_head;
        gc.nursery.live_conses = 0;
        gc.nursery.allocs_since_minor = 0;
        gc.nursery_base = new_base;
        gc.nursery_end = new_base + NURSERY_SPAN_BYTES;
        publish_nursery_fast_list(gc);
    }
}

unsafe fn ensure_nursery_initialized() -> bool {
    // SAFETY: Caller is on active Lisp thread after VM init (`!NILP(Vpurify_flag)` is skipped).
    unsafe {
        if (*current_gc_ptr()).nursery.initialized {
            return true;
        }
        if !*initialized.as_mut_ptr() || !NILP(*Vpurify_flag.as_mut_ptr()) {
            return false;
        }
        let Some((base, blocks, free_head)) = allocate_nursery_arena() else {
            return false;
        };
        let gc = &mut *current_gc_ptr();
        gc.nursery.blocks = blocks;
        gc.nursery.base = base;
        gc.nursery.initialized = true;
        gc.nursery.bump_block = NURSERY_BLOCKS;
        gc.nursery.bump_idx = 0;
        gc.nursery.free_list = free_head;
        gc.nursery.live_conses = 0;
        gc.nursery.allocs_since_minor = 0;
        gc.nursery_base = base;
        gc.nursery_end = base + NURSERY_SPAN_BYTES;
        publish_nursery_fast_list(gc);
        true
    }
}

#[cold]
#[inline(never)]
unsafe fn try_alloc_nursery_cons_slow(car: Lisp_Object, cdr: Lisp_Object) -> Option<Lisp_Object> {
    // SAFETY: Called only when per-isolate `fast_free` is null during `MajorGcPhase::Idle`.
    unsafe {
        if *gc_in_progress.as_ptr() {
            return None;
        }
        if major_phase() != MajorGcPhase::Idle {
            return None;
        }
        if !ensure_nursery_initialized() {
            return None;
        }
        let gc = &mut *current_gc_ptr();
        let cell = gc.fast_free;
        if cell.is_null() {
            if gc.fast_allocs >= MIN_NURSERY_USABLE_CONSES {
                gc.minor_pending = true;
            }
            gc.nursery_exhausted = true;
            return None;
        }
        gc.fast_free = (*cell).u.s.u.chain;
        (*cell).u.s.car = car;
        (*cell).u.s.u.cdr = cdr;
        let allocs = gc.fast_allocs + 1;
        gc.fast_allocs = allocs;
        gc.fast_live_delta += 1;
        if allocs >= MINOR_TRIGGER_ALLOCS {
            gc.minor_pending = true;
        } else if gc.fast_free.is_null() {
            if allocs >= MIN_NURSERY_USABLE_CONSES {
                gc.minor_pending = true;
            } else {
                gc.nursery_exhausted = true;
            }
        }
        let mut val: Lisp_Object = core::ptr::null_mut();
        XSETCONS!(val, cell);
        Some(val)
    }
}

/// Fast lock-free allocation of a `Lisp_Cons` in `NurseryArena` when idle & post-loadup.
///
/// Returns `None` if nursery is unavailable/full or incremental major GC is active.
#[inline(always)]
pub unsafe fn try_alloc_nursery_cons(car: Lisp_Object, cdr: Lisp_Object) -> Option<Lisp_Object> {
    // SAFETY: Caller holds active isolate / VM thread ownership.
    unsafe {
        let gc = &mut *current_gc_ptr();
        if gc.major_phase != 0 {
            return None;
        }
        let cell = gc.fast_free;
        if !cell.is_null() {
            let next = (*cell).u.s.u.chain;
            gc.fast_free = next;
            (*cell).u.s.car = car;
            (*cell).u.s.u.cdr = cdr;
            let allocs = gc.fast_allocs + 1;
            gc.fast_allocs = allocs;
            gc.fast_live_delta += 1;
            if allocs >= MINOR_TRIGGER_ALLOCS {
                gc.minor_pending = true;
            } else if next.is_null() {
                if allocs >= MIN_NURSERY_USABLE_CONSES {
                    gc.minor_pending = true;
                } else {
                    gc.nursery_exhausted = true;
                }
            }
            let mut val: Lisp_Object = core::ptr::null_mut();
            XSETCONS!(val, cell);
            return Some(val);
        }
        if gc.nursery_exhausted {
            return None;
        }
        try_alloc_nursery_cons_slow(car, cdr)
    }
}

/// Allocate a nursery `Lisp_Cons` and update consing counters with a single isolate TLS lookup.
#[inline(always)]
pub unsafe fn try_alloc_nursery_cons_and_account(
    car: Lisp_Object,
    cdr: Lisp_Object,
) -> Option<Lisp_Object> {
    #[cfg(feature = "isolate_vm")]
    // SAFETY: Caller holds active isolate / VM thread ownership.
    unsafe {
        let iso = crate::sys::isolate::current_isolate_ptr();
        if !iso.is_null() {
            let gc = &mut *(*iso).gc_ptr;
            if gc.major_phase != 0 {
                return None;
            }
            let cell = gc.fast_free;
            if !cell.is_null() {
                let next = (*cell).u.s.u.chain;
                gc.fast_free = next;
                (*cell).u.s.car = car;
                (*cell).u.s.u.cdr = cdr;
                let allocs = gc.fast_allocs + 1;
                gc.fast_allocs = allocs;
                gc.fast_live_delta += 1;
                if allocs >= MINOR_TRIGGER_ALLOCS {
                    gc.minor_pending = true;
                } else if next.is_null() {
                    if allocs >= MIN_NURSERY_USABLE_CONSES {
                        gc.minor_pending = true;
                    } else {
                        gc.nursery_exhausted = true;
                    }
                }
                (*iso).inline_hot.consing_until_gc -= core::mem::size_of::<Lisp_Cons>() as EMACS_INT;
                (*iso).inline_hot.cons_cells_consed += 1;
                let mut val: Lisp_Object = core::ptr::null_mut();
                XSETCONS!(val, cell);
                return Some(val);
            }
            if gc.nursery_exhausted {
                return None;
            }
            if let Some(val) = try_alloc_nursery_cons_slow(car, cdr) {
                (*iso).inline_hot.consing_until_gc -= core::mem::size_of::<Lisp_Cons>() as EMACS_INT;
                (*iso).inline_hot.cons_cells_consed += 1;
                return Some(val);
            }
            return None;
        }
    }
    // SAFETY: Fallback when `isolate_vm` is disabled or unit test runs without an isolate guard.
    unsafe {
        let val = try_alloc_nursery_cons(car, cdr)?;
        (*crate::alloc::consing_until_gc.as_mut_ptr()) -=
            core::mem::size_of::<Lisp_Cons>() as EMACS_INT;
        (*crate::alloc::cons_cells_consed.as_mut_ptr()) += 1;
        Some(val)
    }
}

#[cold]
#[inline(never)]
unsafe fn is_verified_static_root_slot_slow(key: usize) -> bool {
    // SAFETY: Executes on the owning Lisp thread under the active isolate/VM context.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let n = *crate::alloc::staticidx.as_ptr();
        if gc.static_root_indexed_len != n {
            if n < gc.static_root_indexed_len {
                gc.static_root_slots.clear();
                gc.static_root_indexed_len = 0;
                gc.verified_static_root_cache = [0; 16];
            }
            let table = crate::alloc::staticvec.as_ptr();
            let start = gc.static_root_indexed_len.max(0) as usize;
            let end = n.max(0) as usize;
            for i in start..end {
                let p = (*table)[i];
                if !p.is_null() {
                    let _ = gc.static_root_slots.insert(p as usize);
                }
            }
            gc.static_root_indexed_len = n;
        }
        if gc.static_root_slots.contains(key) {
            gc.verified_static_root_cache[(key >> 3) & 15] = key;
            true
        } else {
            false
        }
    }
}

/// Verify whether `slot` is a registered static GC root in `alloc::staticvec[0..staticidx]`.
#[inline(always)]
pub(crate) unsafe fn is_verified_static_root_slot(slot: *const Lisp_Object) -> bool {
    if slot.is_null() {
        return false;
    }
    let key = slot as usize;
    // SAFETY: Executes on the owning Lisp thread under the active isolate/VM context.
    unsafe {
        let gc = &*current_gc_ptr();
        if gc.verified_static_root_cache[(key >> 3) & 15] == key {
            return true;
        }
        is_verified_static_root_slot_slow(key)
    }
}

/// Write barrier for verified static GC root slots: pushes `val` during incremental major marking,
/// and skips generational remembered-set writes because static roots are scanned every minor GC.
#[inline(always)]
pub fn write_barrier_root_only(val: Lisp_Object) {
    if FIXNUMP(val)
        || NILP(val)
        || BASE_EQ(val, Qunbound())
        || deadp(val)
        || hash_unused_entry_key_p(val)
    {
        return;
    }
    // SAFETY: Reads VM-thread-owned gc_in_progress flag before mutating barrier buffers.
    if unsafe { *gc_in_progress.as_ptr() } {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let phase = gc.major_phase;
        if phase == MajorGcPhase::Marking as u8 || phase == MajorGcPhase::Remark as u8 {
            gc.major.gray_stack.push(val);
        }
    }
}

const LARGE_CONTAINER_SLOT_THRESHOLD: isize = 4_096;
const LARGE_HASH_TABLE_THRESHOLD: isize = 2_048;

/// Slot-level tri-color & generational write barrier: pushes `val` during incremental major
/// marking and remembers non-nursery `container` when assigning a nursery cons pointer.
#[inline(always)]
pub fn write_barrier_slot(container: Lisp_Object, val: Lisp_Object) {
    if FIXNUMP(val)
        || NILP(val)
        || BASE_EQ(val, Qunbound())
        || deadp(val)
        || hash_unused_entry_key_p(val)
    {
        return;
    }
    // SAFETY: Reads VM-thread-owned gc_in_progress flag before mutating barrier buffers.
    if unsafe { *gc_in_progress.as_ptr() } {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let phase = gc.major_phase;
        if phase == MajorGcPhase::Marking as u8 || phase == MajorGcPhase::Remark as u8 {
            gc.major.gray_stack.push(val);
        }
        let base = gc.nursery_base;
        if CONSP(val)
            && base != 0
            && gc.nursery.initialized
            && (val as usize).wrapping_sub(base) < NURSERY_SPAN_BYTES
        {
            let container_in_nursery =
                CONSP(container) && (container as usize).wrapping_sub(base) < NURSERY_SPAN_BYTES;
            // Note: `Qnil` (`0x0`) cannot be inserted into `FxPtrSet` (0 = empty sentinel),
            // so its mutable symbol slots (`plist`, `function`, `val`) are scanned unconditionally
            // in `run_minor_gc()` Step 1b (`Marking`/`Remark` already pushed `val` above).
            // Large containers (> `LARGE_CONTAINER_SLOT_THRESHOLD` / `LARGE_HASH_TABLE_THRESHOLD`)
            // fall back directly to `remembered_nursery` so minor GC never skips or re-scans huge arrays.
            if !container_in_nursery && !FIXNUMP(container) && !crate::poly::is_poly_imm(container) && !NILP(container) && !deadp(container)
            {
                let use_container_set = match XTYPE(container) {
                    Lisp_Type::Lisp_Cons | Lisp_Type::Lisp_Symbol => true,
                    Lisp_Type::Lisp_Vectorlike => {
                        let v = XVECTOR(container);
                        let raw_sz = (*v).header.size & !ARRAY_MARK_FLAG;
                        if (raw_sz & PSEUDOVECTOR_FLAG) == 0 {
                            raw_sz > 0 && raw_sz <= LARGE_CONTAINER_SLOT_THRESHOLD
                        } else {
                            match PSEUDOVECTOR_TYPE(v) {
                                pvec_type::PVEC_SYMBOL_WITH_POS | pvec_type::PVEC_OVERLAY => true,
                                pvec_type::PVEC_HASH_TABLE => {
                                    let h = v as *const Lisp_Hash_Table;
                                    (*h).table_size as isize <= LARGE_HASH_TABLE_THRESHOLD
                                }
                                pvec_type::PVEC_CLOSURE
                                | pvec_type::PVEC_RECORD
                                | pvec_type::PVEC_CHAR_TABLE
                                | pvec_type::PVEC_SUB_CHAR_TABLE => {
                                    (raw_sz & PSEUDOVECTOR_SIZE_MASK)
                                        <= LARGE_CONTAINER_SLOT_THRESHOLD
                                }
                                _ => false,
                            }
                        }
                    }
                    _ => false,
                };
                if use_container_set {
                    let _ = gc.nursery.remembered_containers.insert(container as usize);
                } else {
                    gc.nursery.remembered_nursery.push(val);
                }
            }
        }
    }
}

/// Tri-color & generational write barrier invoked whenever a Lisp container slot is assigned `val`.
#[inline(always)]
pub fn write_barrier_value(val: Lisp_Object) {
    if FIXNUMP(val)
        || NILP(val)
        || BASE_EQ(val, Qunbound())
        || deadp(val)
        || hash_unused_entry_key_p(val)
    {
        return;
    }
    // SAFETY: Reads VM-thread-owned gc_in_progress flag before mutating barrier buffers.
    if unsafe { *gc_in_progress.as_ptr() } {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let phase = gc.major_phase;
        let marking = phase == MajorGcPhase::Marking as u8 || phase == MajorGcPhase::Remark as u8;
        let base = gc.nursery_base;
        let nursery_cons = CONSP(val)
            && base != 0
            && (val as usize).wrapping_sub(base) < NURSERY_SPAN_BYTES;
        if marking {
            gc.major.gray_stack.push(val);
        }
        if nursery_cons && gc.nursery.initialized {
            gc.nursery.remembered_nursery.push(val);
        }
    }
}

/// Record raw mutable pointer escape via `XCONS(cell)`.
#[inline(always)]
pub fn note_raw_cons_escape(cell: Lisp_Object) {
    // SAFETY: Reads VM-thread-owned gc_in_progress flag before mutating barrier buffers.
    if unsafe { *gc_in_progress.as_ptr() } {
        return;
    }
    if !CONSP(cell) || pdumper_object_p(cell as *mut c_void) {
        return;
    }
    let ptr = cell as usize;
    // SAFETY: Short-scoped access to active isolate's GC state.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let base = gc.nursery_base;
        let in_nursery = base != 0 && ptr.wrapping_sub(base) < NURSERY_SPAN_BYTES;
        let phase = gc.major_phase;
        let marking = phase == MajorGcPhase::Marking as u8 || phase == MajorGcPhase::Remark as u8;
        if (marking || (!in_nursery && gc.nursery.initialized))
            && gc.nursery.dirty_old_conses.insert(ptr)
        {
            gc.nursery.new_dirty_old_conses += 1;
            if phase == MajorGcPhase::Idle as u8
                && gc.nursery.new_dirty_old_conses >= MINOR_TRIGGER_DIRTY_CONSES
            {
                gc.minor_pending = true;
            }
        }
        if marking {
            gc.major.gray_stack.push(cell);
        }
    }
}

/// Track newly allocated `string_block` during incremental major marking.
#[inline]
pub(crate) fn note_new_string_block(blk_addr: usize) {
    if blk_addr == 0 {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state on owning Lisp thread.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let p = gc.major_phase;
        if p == MajorGcPhase::Marking as u8 || p == MajorGcPhase::Remark as u8 {
            let _ = gc.major.string_block_set.insert(blk_addr);
        }
    }
}

/// Track newly allocated `vector_block` during incremental major marking.
#[inline]
pub(crate) fn note_new_vector_block(blk_addr: usize) {
    if blk_addr == 0 {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state on owning Lisp thread.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let p = gc.major_phase;
        if p == MajorGcPhase::Marking as u8 || p == MajorGcPhase::Remark as u8 {
            let _ = gc.major.vector_block_set.insert(blk_addr);
        }
    }
}

/// Track newly allocated `Lisp_Vector` / pseudovector for nursery minor roots and allocate-black.
#[inline(always)]
pub fn note_alloc_vectorlike(v: *mut Lisp_Vector) {
    if v.is_null() {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state.
    unsafe {
        let gc = &mut *current_gc_ptr();
        if gc.nursery.initialized {
            gc.nursery.young_vectors.push(v as usize);
            gc.nursery.new_young_vectors += 1;
            if gc.nursery.new_young_vectors >= MINOR_TRIGGER_NEW_VECTORS {
                gc.minor_pending = true;
            }
        }
        let p = gc.major_phase;
        if p == MajorGcPhase::Marking as u8 || p == MajorGcPhase::Remark as u8 {
            let obj = make_lisp_ptr(v as *mut c_void, Lisp_Type::Lisp_Vectorlike);
            gc.major.new_allocs_in_marking.push(obj);
        }
    }
}

/// Track newly allocated `Lisp_Vector` whose `slots[0..len]` are already initialized.
/// Skips `young_vectors` unless at least one initialized element points into the nursery.
#[inline(always)]
pub unsafe fn note_alloc_vectorlike_initialized(
    v: *mut Lisp_Vector,
    slots: *const Lisp_Object,
    len: ptrdiff_t,
) {
    if v.is_null() {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state; caller ensures `slots[0..len]` is valid.
    unsafe {
        let gc = &mut *current_gc_ptr();
        if gc.nursery.initialized {
            let base = gc.nursery.base;
            if base != 0 && len > 0 {
                let slice = core::slice::from_raw_parts(slots, len as usize);
                if slice.iter().any(|&elt| {
                    CONSP(elt) && (elt as usize).wrapping_sub(base) < NURSERY_SPAN_BYTES
                }) {
                    gc.nursery.young_vectors.push(v as usize);
                    gc.nursery.new_young_vectors += 1;
                    if gc.nursery.new_young_vectors >= MINOR_TRIGGER_NEW_VECTORS {
                        gc.minor_pending = true;
                    }
                }
            }
        }
        let p = gc.major_phase;
        if p == MajorGcPhase::Marking as u8 || p == MajorGcPhase::Remark as u8 {
            let obj = make_lisp_ptr(v as *mut c_void, Lisp_Type::Lisp_Vectorlike);
            gc.major.new_allocs_in_marking.push(obj);
        }
    }
}

/// Track newly allocated non-cons Lisp objects during `MajorGcPhase::Marking` / `Remark`.
#[inline(always)]
pub fn note_alloc_noncons(obj: Lisp_Object) {
    if NILP(obj) {
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let p = gc.major_phase;
        if p == MajorGcPhase::Marking as u8 || p == MajorGcPhase::Remark as u8 {
            gc.major.new_allocs_in_marking.push(obj);
        }
    }
}

/// Maintain allocate-black invariant when creating a new old-gen cons during incremental Marking,
/// and remember Nursery children written into newly created old-gen conses in Idle phase.
#[inline(always)]
pub fn note_cons_allocated_black(cell: *mut Lisp_Cons, car: Lisp_Object, cdr: Lisp_Object) {
    if cell.is_null() {
        return;
    }
    let phase = major_phase();
    if phase == MajorGcPhase::Marking || phase == MajorGcPhase::Remark {
        // SAFETY: Caller just allocated `cell` in an old-gen `cons_block`; mark before acquiring
        // `&mut IsolateGcState` so borrows stay strictly non-overlapping.
        unsafe {
            crate::alloc::gc_mark_cons_cell(cell);
            let gc = &mut *current_gc_ptr();
            if !FIXNUMP(car) && !NILP(car) {
                gc.major.gray_stack.push(car);
            }
            if !FIXNUMP(cdr) && !NILP(cdr) {
                gc.major.gray_stack.push(cdr);
            }
        }
        return;
    }
    // SAFETY: Short-scoped access to active isolate's GC state.
    unsafe {
        let gc = &mut *current_gc_ptr();
        if !gc.nursery.initialized {
            return;
        }
        let base = gc.nursery_base;
        if base == 0 {
            return;
        }
        let car_n = CONSP(car) && (car as usize).wrapping_sub(base) < NURSERY_SPAN_BYTES;
        let cdr_n = CONSP(cdr) && (cdr as usize).wrapping_sub(base) < NURSERY_SPAN_BYTES;
        if car_n || cdr_n {
            let mut cons_obj: Lisp_Object = core::ptr::null_mut();
            XSETCONS!(cons_obj, cell);
            let _ = gc.nursery.remembered_containers.insert(cons_obj as usize);
        }
    }
}

/// Explicitly free a cons cell if it lies in the active nursery or any retired nursery arena.
#[inline(always)]
pub unsafe fn try_free_nursery_or_retired_cons(ptr: *mut Lisp_Cons) -> bool {
    if ptr.is_null() {
        return true;
    }
    if is_nursery_ptr(ptr as *const c_void) {
        // SAFETY: `ptr` lies inside the active isolate nursery arena.
        unsafe {
            free_nursery_cons(ptr);
        }
        return true;
    }
    // SAFETY: Short-scoped scan over active isolate's retired arenas.
    unsafe {
        let gc = &mut *current_gc_ptr();
        let addr = ptr as usize;
        for arena in &mut gc.nursery.retired_arenas {
            if addr.wrapping_sub(arena.base) < NURSERY_SPAN_BYTES {
                if !deadp((*ptr).u.s.car) {
                    (*ptr).u.s.car = dead_object();
                    arena.live_conses = arena.live_conses.saturating_sub(1);
                }
                return true;
            }
        }
    }
    false
}

/// Explicitly free a cons cell allocated in `NurseryArena`.
#[inline(always)]
pub unsafe fn free_nursery_cons(ptr: *mut Lisp_Cons) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: Caller verified `is_nursery_ptr(ptr)` under active isolate/VM ownership.
    unsafe {
        (*ptr).u.s.car = dead_object();
        let gc = &mut *current_gc_ptr();
        if gc.major_phase == MajorGcPhase::Idle as u8
            && !*gc_in_progress.as_ptr()
            && gc.nursery.fast_published
        {
            (*ptr).u.s.u.chain = gc.fast_free;
            gc.fast_free = ptr;
            gc.fast_live_delta -= 1;
            return;
        }
        if gc.nursery.initialized {
            sync_nursery_fast_list_to_state(gc);
            let offset = (ptr as usize).saturating_sub(gc.nursery.base);
            let blk_idx = offset / BLOCK_ALIGN;
            let in_blk = (offset & (BLOCK_ALIGN - 1)) / core::mem::size_of::<Lisp_Cons>();
            if blk_idx < NURSERY_BLOCKS && in_blk < CONS_BLOCK_SIZE {
                let word = in_blk / BITS_PER_BITS_WORD;
                let bit = (1 as bits_word) << (in_blk % BITS_PER_BITS_WORD);
                gc.nursery.oldbits[blk_idx][word] &= !bit;
                let blk = gc.nursery.blocks[blk_idx];
                if !blk.is_null() {
                    (*blk).gcmarkbits[word] &= !bit;
                }
            }
            gc.nursery.live_conses = gc.nursery.live_conses.saturating_sub(1);
            if gc.major_phase == MajorGcPhase::Idle as u8 {
                (*ptr).u.s.u.chain = gc.nursery.free_list;
                gc.nursery.free_list = ptr;
                if !*gc_in_progress.as_ptr() {
                    publish_nursery_fast_list(gc);
                }
            }
        }
    }
}

/// Interception hook inside `alloc.rs::mark_object`:
/// - When Minor GC is scanning roots, intercepts all `mark_object` calls (`false` unused; always returns `true`).
/// - When Incremental Major GC is seeding initial roots, pushes onto `gray_stack` and returns `true`.
#[inline(always)]
pub unsafe fn intercept_mark_object(obj: Lisp_Object) -> bool {
    // SAFETY: Short-scoped access to active isolate's GC state; callers release outer `&mut`
    // before invoking root scanners that call into this hook.
    unsafe {
        let gc = &mut *current_gc_ptr();
        if !gc.intercept_active {
            return false;
        }
        if gc.nursery.minor_filter_active {
            trace_value_into_nursery(&mut gc.nursery, obj);
            return true;
        }
        if gc.major.major_seed_active {
            if !FIXNUMP(obj) && !crate::poly::is_poly_imm(obj) && !NILP(obj) && !deadp(obj) && !hash_unused_entry_key_p(obj) {
                gc.major.gray_stack.push(obj);
            }
            return true;
        }
        false
    }
}

#[inline]
unsafe fn mark_nursery_cell_and_enqueue(n: &mut NurseryState, cell: *mut Lisp_Cons) {
    let offset = (cell as usize).saturating_sub(n.base);
    let blk_idx = offset / BLOCK_ALIGN;
    let in_blk = (offset & (BLOCK_ALIGN - 1)) / core::mem::size_of::<Lisp_Cons>();
    if blk_idx >= NURSERY_BLOCKS || in_blk >= CONS_BLOCK_SIZE {
        return;
    }
    // SAFETY: Valid cell inside `n.blocks[blk_idx]`.
    unsafe {
        let word = in_blk / BITS_PER_BITS_WORD;
        let bit = (1 as bits_word) << (in_blk % BITS_PER_BITS_WORD);
        let blk = n.blocks[blk_idx];
        if ((*blk).gcmarkbits[word] & bit) == 0 && !deadp((*cell).u.s.car) {
            (*blk).gcmarkbits[word] |= bit;
            n.minor_queue.push(cell);
        }
    }
}

#[inline]
unsafe fn trace_value_into_nursery(n: &mut NurseryState, val: Lisp_Object) -> bool {
    if CONSP(val) && n.base != 0 {
        let raw = (val as usize) - (Lisp_Type::Lisp_Cons as usize);
        if raw.wrapping_sub(n.base) < NURSERY_SPAN_BYTES {
            // SAFETY: The active nursery is a separate allocation from every dump mapping.
            unsafe {
                mark_nursery_cell_and_enqueue(n, raw as *mut Lisp_Cons);
            }
            return true;
        }
    }
    false
}

/// Query whether Nursery minor collection watermark tripped.
#[inline(always)]
pub fn minor_pending() -> bool {
    // SAFETY: Short-scoped read of active isolate's minor pending flag.
    unsafe { (*current_gc_ptr()).minor_pending }
}

/// Return uncollected young cons allocations in the active nursery when idle.
#[inline(always)]
pub fn nursery_pending_allocs() -> usize {
    // SAFETY: Short-scoped read of active isolate's nursery counters.
    unsafe {
        let gc = &*current_gc_ptr();
        if !gc.nursery.initialized || gc.major_phase != MajorGcPhase::Idle as u8 {
            return 0;
        }
        gc.nursery.allocs_since_minor.saturating_add(gc.fast_allocs)
    }
}

/// Start an incremental tri-color major GC cycle and execute its first bounded mark slice.
pub unsafe fn start_and_step_major() {
    // SAFETY: Caller is at `maybe_garbage_collect` on active Lisp thread with threshold expired.
    unsafe {
        if major_phase() == MajorGcPhase::Idle {
            start_incremental_major();
        }
        match major_phase() {
            MajorGcPhase::Marking => step_major_mark_slice(),
            MajorGcPhase::Remark => step_major_remark_slice(),
            MajorGcPhase::Sweeping => step_major_sweep_slice(),
            MajorGcPhase::Idle => {}
        }
    }
}

/// Advance an active incremental major GC slice (`Marking`, `Remark`, or `Sweeping`) if running.
pub unsafe fn step_active_incremental() -> bool {
    // SAFETY: Caller is at `maybe_garbage_collect` on active Lisp thread.
    unsafe {
        match major_phase() {
            MajorGcPhase::Marking => {
                step_major_mark_slice();
                true
            }
            MajorGcPhase::Remark => {
                step_major_remark_slice();
                true
            }
            MajorGcPhase::Sweeping => {
                step_major_sweep_slice();
                true
            }
            MajorGcPhase::Idle => false,
        }
    }
}

/// Run stop-the-world Minor GC over the active 1 MiB nursery.
pub unsafe fn run_minor_gc() -> (usize, usize) {
    let t0 = Instant::now();
    // SAFETY: Caller is at safepoint (`!gc_in_progress && garbage_collection_inhibited == 0`).
    unsafe {
        {
            let gc = &mut *current_gc_ptr();
            gc.minor_pending = false;
            if !gc.nursery.initialized || gc.major_phase != MajorGcPhase::Idle as u8 {
                return (0, 0);
            }
        }
        block_input();
        {
            let gc = &mut *current_gc_ptr();
            sync_nursery_fast_list_to_state(gc);
            *gc_in_progress.as_mut_ptr() = true;

            gc.nursery.minor_queue.clear();

            // 1. Replace the mark bitmap with the surviving older conses.
            for b in 0..NURSERY_BLOCKS {
                let blk = gc.nursery.blocks[b];
                for (word, first) in (0..CONS_BLOCK_SIZE).step_by(BITS_PER_BITS_WORD).enumerate() {
                    let width = (CONS_BLOCK_SIZE - first).min(BITS_PER_BITS_WORD);
                    let mask = bits_word::MAX >> (BITS_PER_BITS_WORD - width);
                    let mut older = gc.nursery.oldbits[b][word] & mask;
                    let mut marked = older;
                    while older != 0 {
                        let bit = older.trailing_zeros() as usize;
                        older &= older - 1;
                        let cell = &raw mut (*blk).conses[first + bit];
                        if deadp((*cell).u.s.car) {
                            marked &= !(1 << bit);
                        } else {
                            gc.nursery.minor_queue.push(cell);
                        }
                    }
                    (*blk).gcmarkbits[word] = marked;
                }
            }

            // 1b. Always scan `Qnil` (`lispsym[0]`, encoded as 0x0 and thus excluded from `FxPtrSet`).
            let nil_sym = XBARE_SYMBOL(Qnil());
            trace_value_into_nursery(&mut gc.nursery, (*nil_sym).u.s.function);
            trace_value_into_nursery(&mut gc.nursery, (*nil_sym).u.s.plist);
            if (((*nil_sym).u.s.bits & SYMBOL_REDIRECT_MASK) >> SYMBOL_REDIRECT_SHIFT)
                == SYMBOL_PLAINVAL
            {
                trace_value_into_nursery(&mut gc.nursery, (*nil_sym).u.s.val.value);
            }

            // 2. Seed remembered nursery pointers from fallback value write barriers.
            let rem = core::mem::take(&mut gc.nursery.remembered_nursery);
            for val in rem {
                trace_value_into_nursery(&mut gc.nursery, val);
            }

            // 2b. Scan non-nursery containers recorded by `write_barrier_slot`.
            let mut rem_containers = core::mem::take(&mut gc.nursery.remembered_containers);
            for raw_container in rem_containers.iter() {
                let c = raw_container as Lisp_Object;
                if FIXNUMP(c) || crate::poly::is_poly_imm(c) || NILP(c) || deadp(c) {
                    continue;
                }
                match XTYPE(c) {
                    Lisp_Type::Lisp_Cons => {
                        let cell = lisp_h_XCONS_untracked(c);
                        let car = (*cell).u.s.car;
                        let cdr = (*cell).u.s.u.cdr;
                        if !deadp(car) {
                            trace_value_into_nursery(&mut gc.nursery, car);
                            trace_value_into_nursery(&mut gc.nursery, cdr);
                        }
                    }
                    Lisp_Type::Lisp_Symbol => {
                        let sym = XSYMBOL(c);
                        trace_value_into_nursery(&mut gc.nursery, (*sym).u.s.function);
                        trace_value_into_nursery(&mut gc.nursery, (*sym).u.s.plist);
                        let redir =
                            ((*sym).u.s.bits & SYMBOL_REDIRECT_MASK) >> SYMBOL_REDIRECT_SHIFT;
                        if redir == SYMBOL_PLAINVAL {
                            trace_value_into_nursery(&mut gc.nursery, (*sym).u.s.val.value);
                        }
                    }
                    Lisp_Type::Lisp_Vectorlike => {
                        let v = XVECTOR(c);
                        let raw_sz = (*v).header.size & !ARRAY_MARK_FLAG;
                        if (raw_sz & PSEUDOVECTOR_FLAG) == 0 {
                            if raw_sz > 0 {
                                let contents = fam_base(core::ptr::addr_of_mut!((*v).contents));
                                for i in 0..raw_sz {
                                    trace_value_into_nursery(&mut gc.nursery, *contents.offset(i));
                                }
                            }
                        } else {
                            let ptype = PSEUDOVECTOR_TYPE(v);
                            match ptype {
                                pvec_type::PVEC_FREE
                                | pvec_type::PVEC_BOOL_VECTOR
                                | pvec_type::PVEC_BIGNUM => {}
                                pvec_type::PVEC_SYMBOL_WITH_POS => {
                                    let sym = XSYMBOL(c);
                                    trace_value_into_nursery(&mut gc.nursery, (*sym).u.s.function);
                                    trace_value_into_nursery(&mut gc.nursery, (*sym).u.s.plist);
                                    let redir = ((*sym).u.s.bits & SYMBOL_REDIRECT_MASK)
                                        >> SYMBOL_REDIRECT_SHIFT;
                                    if redir == SYMBOL_PLAINVAL {
                                        trace_value_into_nursery(
                                            &mut gc.nursery,
                                            (*sym).u.s.val.value,
                                        );
                                    }
                                }
                                pvec_type::PVEC_OVERLAY => {
                                    let ov = XOVERLAY(c);
                                    trace_value_into_nursery(&mut gc.nursery, (*ov).plist);
                                }
                                pvec_type::PVEC_HASH_TABLE => {
                                    let h = v as *mut Lisp_Hash_Table;
                                    if !(*h).key_and_value.is_null() {
                                        let slots = 2 * (*h).table_size as isize;
                                        for i in 0..slots {
                                            let elt = *(*h).key_and_value.offset(i);
                                            if !hash_unused_entry_key_p(elt) {
                                                trace_value_into_nursery(&mut gc.nursery, elt);
                                            }
                                        }
                                    }
                                }
                                _ => {
                                    let end = raw_sz & PSEUDOVECTOR_SIZE_MASK;
                                    let start = if ptype == pvec_type::PVEC_SUB_CHAR_TABLE {
                                        SUB_CHAR_TABLE_OFFSET
                                    } else {
                                        0
                                    };
                                    if end > start {
                                        let contents =
                                            fam_base(core::ptr::addr_of_mut!((*v).contents));
                                        for i in start..end {
                                            trace_value_into_nursery(
                                                &mut gc.nursery,
                                                *contents.offset(i),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            rem_containers.clear();
            gc.nursery.remembered_containers = rem_containers;

            // 3. Seed old conses whose fields were mutated directly via `XCONS` without `XSETCAR`.
            let dirty = core::mem::take(&mut gc.nursery.dirty_old_conses);
            gc.nursery.new_dirty_old_conses = 0;
            let mut next_dirty = FxPtrSet::new();
            for raw in dirty.iter() {
                let c = raw as Lisp_Object;
                if CONSP(c) && !pdumper_object_p(c as *mut c_void) {
                    let cell = lisp_h_XCONS_untracked(c);
                    let car = (*cell).u.s.car;
                    let cdr = (*cell).u.s.u.cdr;
                    if !deadp(car) {
                        let car_n = trace_value_into_nursery(&mut gc.nursery, car);
                        let cdr_n = trace_value_into_nursery(&mut gc.nursery, cdr);
                        if car_n || cdr_n {
                            next_dirty.insert(raw);
                        }
                    }
                }
            }
            gc.nursery.dirty_old_conses = next_dirty;

            // 4. Scan newly allocated vectors & pseudovectors (`young_vectors`) in case slots were initialized directly.
            let yvecs = core::mem::take(&mut gc.nursery.young_vectors);
            gc.nursery.new_young_vectors = 0;
            let mut retained_vecs = Vec::new();
            for v_addr in yvecs {
                let v = v_addr as *mut Lisp_Vector;
                let raw_sz = (*v).header.size & !ARRAY_MARK_FLAG;
                let (start_idx, end_idx) = if (raw_sz & PSEUDOVECTOR_FLAG) != 0 {
                    let ptype = PSEUDOVECTOR_TYPE(v);
                    if matches!(
                        ptype,
                        pvec_type::PVEC_BOOL_VECTOR | pvec_type::PVEC_BIGNUM | pvec_type::PVEC_FREE
                    ) {
                        continue;
                    }
                    let end = raw_sz & PSEUDOVECTOR_SIZE_MASK;
                    let start = if ptype == pvec_type::PVEC_SUB_CHAR_TABLE {
                        SUB_CHAR_TABLE_OFFSET
                    } else {
                        0
                    };
                    (start, end)
                } else {
                    (0, raw_sz)
                };
                if end_idx > start_idx {
                    let contents = fam_base(core::ptr::addr_of_mut!((*v).contents));
                    let mut holds_nursery = false;
                    for i in start_idx..end_idx {
                        holds_nursery |= trace_value_into_nursery(&mut gc.nursery, *contents.offset(i));
                    }
                    if holds_nursery && end_idx <= LARGE_CONTAINER_SLOT_THRESHOLD {
                        retained_vecs.push(v_addr);
                    }
                }
            }
            gc.nursery.young_vectors = retained_vecs;

            // 5. Scan live buffers' primary mutable Lisp lists (`undo_list_`, `local_var_alist_`, etc.).
            let mut tail = *Vbuffer_alist.as_mut_ptr();
            while CONSP(tail) {
                let entry = XCAR(tail);
                if CONSP(entry) {
                    let buf = XBUFFER(XCDR(entry));
                    if !buf.is_null() {
                        trace_value_into_nursery(&mut gc.nursery, BVAR!(buf, undo_list_));
                        trace_value_into_nursery(&mut gc.nursery, BVAR!(buf, local_var_alist_));
                        trace_value_into_nursery(&mut gc.nursery, BVAR!(buf, mark_));
                        trace_value_into_nursery(&mut gc.nursery, BVAR!(buf, keymap_));
                    }
                }
                tail = XCDR(tail);
            }

            // 6. Enable root filter before dropping `&mut IsolateGcState` borrow for root scan.
            gc.nursery.minor_filter_active = true;
            gc.intercept_active = true;
        }

        crate::alloc::gc_scan_minor_roots(crate::alloc::GcRootScanMode::MinorOnly);

        let (reclaimed, promoted, elapsed_ns) = {
            let gc = &mut *current_gc_ptr();
            gc.intercept_active = false;
        gc.nursery.minor_filter_active = false;

        // 7. Trace transitively within NurseryArena only.
        while let Some(cell) = gc.nursery.minor_queue.pop() {
            let car = (*cell).u.s.car;
            let cdr = (*cell).u.s.u.cdr;
            trace_value_into_nursery(&mut gc.nursery, car);
            trace_value_into_nursery(&mut gc.nursery, cdr);
        }

        // 8. Promote survivors into `oldbits` and reclaim dead nursery cells onto `free_list`.
        let mut live = 0usize;
        let mut reclaimed = 0usize;
        let mut promoted = 0usize;
        gc.nursery.free_list = core::ptr::null_mut();
        for b in 0..NURSERY_BLOCKS {
            let blk = gc.nursery.blocks[b];
            for (word, first) in (0..CONS_BLOCK_SIZE).step_by(BITS_PER_BITS_WORD).enumerate() {
                let width = (CONS_BLOCK_SIZE - first).min(BITS_PER_BITS_WORD);
                let mask = bits_word::MAX >> (BITS_PER_BITS_WORD - width);
                let marked = core::mem::take(&mut (*blk).gcmarkbits[word]) & mask;
                live += marked.count_ones() as usize;
                promoted += (marked & !gc.nursery.oldbits[b][word]).count_ones() as usize;
                gc.nursery.oldbits[b][word] = marked;

                let mut free = mask & !marked;
                while free != 0 {
                    let bit = free.trailing_zeros() as usize;
                    free &= free - 1;
                    let cell = &raw mut (*blk).conses[first + bit];
                    if !deadp((*cell).u.s.car) {
                        (*cell).u.s.car = dead_object();
                        reclaimed += 1;
                    }
                    (*cell).u.s.u.chain = gc.nursery.free_list;
                    gc.nursery.free_list = cell;
                }
            }
        }
        gc.nursery.live_conses = live;
        gc.nursery.allocs_since_minor = 0;
        gc.nursery.bump_block = NURSERY_BLOCKS;
        gc.nursery.bump_idx = 0;
        publish_nursery_fast_list(gc);
        *gc_in_progress.as_mut_ptr() = false;

        let elapsed_ns = t0.elapsed().as_nanos() as u64;
        let us = (elapsed_ns / 1000).max(1);
        gc.stats.minor_count += 1;
        gc.stats.minor_reclaimed_total += reclaimed as u64;
        gc.stats.minor_promoted_total += promoted as u64;
        if gc.stats.minor_durations_us.len() < 4096 {
            gc.stats.minor_durations_us.push(us);
        }
        (reclaimed, promoted, elapsed_ns)
        };
        crate::alloc::gc_add_elapsed_ns(elapsed_ns);
        maybe_rotate_saturated_nursery();
        unblock_input();
        (reclaimed, promoted)
    }
}

unsafe fn start_incremental_major() {
    let t0 = Instant::now();
    // SAFETY: Caller checked VM initialized, not purifying, not inhibited.
    unsafe {
        if major_phase() != MajorGcPhase::Idle {
            return;
        }
        block_input();
        *gc_in_progress.as_mut_ptr() = true;
        crate::alloc::gc_clear_all_cons_markbits();
        crate::alloc::gc_clear_all_float_markbits();
        pdumper_clear_current_marks_only();
        {
            let gc = &mut *current_gc_ptr();
            if gc.nursery.initialized {
                sync_nursery_fast_list_to_state(gc);
                for b in 0..NURSERY_BLOCKS {
                    let blk = gc.nursery.blocks[b];
                    if !blk.is_null() {
                        (*blk).gcmarkbits.fill(0);
                    }
                }
                for arena in &gc.nursery.retired_arenas {
                    for b in 0..NURSERY_BLOCKS {
                        let blk = arena.blocks[b];
                        if !blk.is_null() {
                            (*blk).gcmarkbits.fill(0);
                        }
                    }
                }
            }
            gc.major.gray_stack.clear();
            gc.major.visited_noncons.clear();
            gc.major.string_block_set.clear();
            crate::alloc::gc_prepare_string_blocks_for_major(&mut gc.major.string_block_set);
            gc.major.vector_block_set.clear();
            crate::alloc::gc_prepare_vector_blocks_for_major(&mut gc.major.vector_block_set);
            gc.major.remark_black_roots.clear();
            gc.major.new_allocs_in_marking.clear();
            gc.major.major_seed_active = true;
            gc.intercept_active = true;
            gc.major_phase = MajorGcPhase::Marking as u8;
        }

        crate::alloc::gc_seed_incremental_major_roots();

        {
            let gc = &mut *current_gc_ptr();
            gc.intercept_active = false;
            gc.major.major_seed_active = false;
            let elapsed_ns = t0.elapsed().as_nanos() as u64;
            let us = (elapsed_ns / 1000).max(1);
            gc.pending_major_elapsed_ns = gc.pending_major_elapsed_ns.saturating_add(elapsed_ns);
            gc.stats.major_mark_slices += 1;
            if gc.stats.major_slice_durations_us.len() < 4096 {
                gc.stats.major_slice_durations_us.push(us);
            }
        }
        *gc_in_progress.as_mut_ptr() = false;
        unblock_input();
    }
}

#[inline(always)]
unsafe fn push_major_gray(stack: &mut Vec<Lisp_Object>, obj: Lisp_Object) {
    if !FIXNUMP(obj) && !crate::poly::is_poly_imm(obj) && !NILP(obj) && !hash_unused_entry_key_p(obj) {
        stack.push(obj);
    }
}

unsafe fn step_major_mark_slice() {
    let t0 = Instant::now();
    // SAFETY: Active Lisp thread at safepoint; only marks `cons_block.gcmarkbits` and pdumper
    // out-of-line mark bitmap, plus non-pdumper `visited_noncons`, never mutating `ARRAY_MARK_FLAG`.
    unsafe {
        if major_phase() != MajorGcPhase::Marking {
            return;
        }
        block_input();
        {
            let gc = &mut *current_gc_ptr();
        if !gc.major.new_allocs_in_marking.is_empty() {
            let major = &mut gc.major;
            major.gray_stack.append(&mut major.new_allocs_in_marking);
        }
        let mut steps = 0usize;
        while let Some(obj) = gc.major.gray_stack.pop() {
            steps += 1;
            if !FIXNUMP(obj) && !crate::poly::is_poly_imm(obj) && !NILP(obj) && !deadp(obj) && !hash_unused_entry_key_p(obj) {
                match XTYPE(obj) {
                    Lisp_Type::Lisp_Cons => {
                        let raw = (obj as usize) - (Lisp_Type::Lisp_Cons as usize);
                        let cell = raw as *mut Lisp_Cons;
                        if pdumper_object_p(raw as *mut c_void) {
                            if !pdumper_test_and_set_marked(raw as *const c_void) {
                                push_major_gray(&mut gc.major.gray_stack, (*cell).u.s.car);
                                push_major_gray(&mut gc.major.gray_stack, (*cell).u.s.u.cdr);
                            }
                        } else if !deadp((*cell).u.s.car) && !crate::alloc::gc_test_and_set_cons_mark(cell) {
                            push_major_gray(&mut gc.major.gray_stack, (*cell).u.s.car);
                            push_major_gray(&mut gc.major.gray_stack, (*cell).u.s.u.cdr);
                        }
                    }
                    Lisp_Type::Lisp_Symbol => {
                        let sym = XSYMBOL(obj);
                        let redir = ((*sym).u.s.bits & SYMBOL_REDIRECT_MASK) >> SYMBOL_REDIRECT_SHIFT;
                        if pdumper_object_p(sym as *const c_void) {
                            if redir == SYMBOL_PLAINVAL {
                                if !pdumper_test_and_set_marked(sym as *const c_void) {
                                    push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.name);
                                    push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.function);
                                    push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.plist);
                                    let next_sym = (*sym).u.s.next;
                                    if !next_sym.is_null() {
                                        push_major_gray(&mut gc.major.gray_stack, make_lisp_symbol(next_sym));
                                    }
                                    push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.val.value);
                                }
                            } else if gc.major.visited_noncons.insert(obj as usize) {
                                gc.major.remark_black_roots.push(obj);
                            }
                        } else if gc.major.visited_noncons.insert(obj as usize) {
                            push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.name);
                            push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.function);
                            push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.plist);
                            let next_sym = (*sym).u.s.next;
                            if !next_sym.is_null() {
                                push_major_gray(&mut gc.major.gray_stack, make_lisp_symbol(next_sym));
                            }
                            if redir == SYMBOL_PLAINVAL {
                                push_major_gray(&mut gc.major.gray_stack, (*sym).u.s.val.value);
                            } else {
                                gc.major.remark_black_roots.push(obj);
                            }
                        }
                    }
                    Lisp_Type::Lisp_Vectorlike => {
                        let vec = XVECTOR(obj);
                        let sz = (*vec).header.size & !ARRAY_MARK_FLAG;
                        if pdumper_object_p(vec as *const c_void) {
                            if pdumper_cold_object_p(vec as *const c_void) {
                                // Cold pdumper objects hold no traced Lisp references.
                            } else if (sz & PSEUDOVECTOR_FLAG) == 0 {
                                if sz > 1_000_000 {
                                    if gc.major.visited_noncons.insert(obj as usize) {
                                        gc.major.remark_black_roots.push(obj);
                                    }
                                } else if !pdumper_test_and_set_marked(vec as *const c_void) && sz > 0 {
                                    let contents = fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                    for i in 0..sz {
                                        push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                    }
                                }
                            } else {
                                let ptype = PSEUDOVECTOR_TYPE(vec);
                                let nslots = (sz & PSEUDOVECTOR_SIZE_MASK) as isize;
                                match ptype {
                                    pvec_type::PVEC_CLOSURE
                                    | pvec_type::PVEC_RECORD
                                    | pvec_type::PVEC_CHAR_TABLE => {
                                        if nslots > 1_000_000 {
                                            if gc.major.visited_noncons.insert(obj as usize) {
                                                gc.major.remark_black_roots.push(obj);
                                            }
                                        } else if !pdumper_test_and_set_marked(vec as *const c_void)
                                            && nslots > 0
                                        {
                                            let contents =
                                                fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                            for i in 0..nslots {
                                                push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                            }
                                        }
                                    }
                                    pvec_type::PVEC_SUB_CHAR_TABLE => {
                                        let start = SUB_CHAR_TABLE_OFFSET as isize;
                                        if nslots > 1_000_000 {
                                            if gc.major.visited_noncons.insert(obj as usize) {
                                                gc.major.remark_black_roots.push(obj);
                                            }
                                        } else if !pdumper_test_and_set_marked(vec as *const c_void)
                                            && nslots > start
                                        {
                                            let contents =
                                                fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                            for i in start..nslots {
                                                push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                            }
                                        }
                                    }
                                    pvec_type::PVEC_BOOL_VECTOR | pvec_type::PVEC_BIGNUM => {
                                        let _ = pdumper_test_and_set_marked(vec as *const c_void);
                                    }
                                    pvec_type::PVEC_SUBR => {
                                        #[cfg(not(feature = "have_native_comp"))]
                                        {
                                            let _ = pdumper_test_and_set_marked(vec as *const c_void);
                                        }
                                        #[cfg(feature = "have_native_comp")]
                                        if gc.major.visited_noncons.insert(obj as usize) {
                                            gc.major.remark_black_roots.push(obj);
                                        }
                                    }
                                    pvec_type::PVEC_OBARRAY => {
                                        if !pdumper_test_and_set_marked(vec as *const c_void) {
                                            let ob = vec as *mut Lisp_Obarray;
                                            let nbuckets = obarray_size(ob);
                                            let buckets = (*ob).buckets;
                                            if !buckets.is_null() {
                                                for i in 0..nbuckets {
                                                    let sym = *buckets.offset(i);
                                                    if !NILP(sym) {
                                                        push_major_gray(&mut gc.major.gray_stack, sym);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    pvec_type::PVEC_HASH_TABLE => {
                                        let h = vec as *mut Lisp_Hash_Table;
                                        if ((*h).bits & HASH_WEAKNESS_MASK) == Weak_None as u8 {
                                            if !pdumper_test_and_set_marked(vec as *const c_void) && !(*h).key_and_value.is_null() {
                                                let slots = 2 * (*h).table_size as isize;
                                                for i in 0..slots {
                                                    let v = *(*h).key_and_value.offset(i);
                                                    if !hash_unused_entry_key_p(v) {
                                                        push_major_gray(&mut gc.major.gray_stack, v);
                                                    }
                                                }
                                            }
                                        } else if gc.major.visited_noncons.insert(obj as usize) {
                                            gc.major.remark_black_roots.push(obj);
                                        }
                                    }
                                    _ => {
                                        if gc.major.visited_noncons.insert(obj as usize) {
                                            gc.major.remark_black_roots.push(obj);
                                        }
                                    }
                                }
                            }
                        } else {
                            let blk_addr = (vec as usize) & !(crate::alloc::VECTOR_BLOCK_SIZE as usize - 1);
                            let in_vblock = (vec as usize).is_multiple_of(8)
                                && gc.major.vector_block_set.contains(blk_addr);
                            if (sz & PSEUDOVECTOR_FLAG) == 0 {
                                if sz <= 1_000_000 && in_vblock {
                                    if !crate::alloc::gc_test_and_set_vector_block_mark(blk_addr, vec)
                                        && sz > 0
                                    {
                                        let contents = fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                        for i in 0..sz {
                                            push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                        }
                                    }
                                } else if gc.major.visited_noncons.insert(obj as usize) {
                                    if sz > 1_000_000 {
                                        gc.major.remark_black_roots.push(obj);
                                    } else if sz > 0 {
                                        let contents = fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                        for i in 0..sz {
                                            push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                        }
                                    }
                                }
                            } else {
                                let ptype = PSEUDOVECTOR_TYPE(vec);
                                let nslots = (sz & PSEUDOVECTOR_SIZE_MASK) as isize;
                                match ptype {
                                    pvec_type::PVEC_CLOSURE
                                    | pvec_type::PVEC_RECORD
                                    | pvec_type::PVEC_CHAR_TABLE => {
                                        if nslots <= 1_000_000 && in_vblock {
                                            if !crate::alloc::gc_test_and_set_vector_block_mark(blk_addr, vec)
                                                && nslots > 0
                                            {
                                                let contents = fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                                for i in 0..nslots {
                                                    push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                                }
                                            }
                                        } else if gc.major.visited_noncons.insert(obj as usize) {
                                            if nslots > 1_000_000 {
                                                gc.major.remark_black_roots.push(obj);
                                            } else if nslots > 0 {
                                                let contents = fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                                for i in 0..nslots {
                                                    push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                                }
                                            }
                                        }
                                    }
                                    pvec_type::PVEC_SUB_CHAR_TABLE => {
                                        let start = SUB_CHAR_TABLE_OFFSET as isize;
                                        if nslots <= 1_000_000 && in_vblock {
                                            if !crate::alloc::gc_test_and_set_vector_block_mark(blk_addr, vec)
                                                && nslots > start
                                            {
                                                let contents = fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                                for i in start..nslots {
                                                    push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                                }
                                            }
                                        } else if gc.major.visited_noncons.insert(obj as usize) {
                                            if nslots > 1_000_000 {
                                                gc.major.remark_black_roots.push(obj);
                                            } else if nslots > start {
                                                let contents = fam_base(core::ptr::addr_of_mut!((*vec).contents));
                                                for i in start..nslots {
                                                    push_major_gray(&mut gc.major.gray_stack, *contents.offset(i));
                                                }
                                            }
                                        }
                                    }
                                    pvec_type::PVEC_BOOL_VECTOR | pvec_type::PVEC_BIGNUM => {
                                        if in_vblock {
                                            let _ = crate::alloc::gc_test_and_set_vector_block_mark(blk_addr, vec);
                                        } else {
                                            let _ = gc.major.visited_noncons.insert(obj as usize);
                                        }
                                    }
                                    pvec_type::PVEC_SUBR => {
                                        #[cfg(feature = "have_native_comp")]
                                        if gc.major.visited_noncons.insert(obj as usize) {
                                            gc.major.remark_black_roots.push(obj);
                                        }
                                    }
                                    pvec_type::PVEC_OBARRAY => {
                                        let newly_marked = if in_vblock {
                                            !crate::alloc::gc_test_and_set_vector_block_mark(blk_addr, vec)
                                        } else {
                                            gc.major.visited_noncons.insert(obj as usize)
                                        };
                                        if newly_marked {
                                            let ob = vec as *mut Lisp_Obarray;
                                            let nbuckets = obarray_size(ob);
                                            let buckets = (*ob).buckets;
                                            if !buckets.is_null() {
                                                for i in 0..nbuckets {
                                                    let sym = *buckets.offset(i);
                                                    if !NILP(sym) {
                                                        push_major_gray(&mut gc.major.gray_stack, sym);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    pvec_type::PVEC_HASH_TABLE => {
                                        let h = vec as *mut Lisp_Hash_Table;
                                        if ((*h).bits & HASH_WEAKNESS_MASK) == Weak_None as u8 {
                                            let newly_marked = if in_vblock {
                                                !crate::alloc::gc_test_and_set_vector_block_mark(blk_addr, vec)
                                            } else {
                                                gc.major.visited_noncons.insert(obj as usize)
                                            };
                                            if newly_marked && !(*h).key_and_value.is_null() {
                                                let slots = 2 * (*h).table_size as isize;
                                                for i in 0..slots {
                                                    let v = *(*h).key_and_value.offset(i);
                                                    if !hash_unused_entry_key_p(v) {
                                                        push_major_gray(&mut gc.major.gray_stack, v);
                                                    }
                                                }
                                            }
                                        } else if gc.major.visited_noncons.insert(obj as usize) {
                                            gc.major.remark_black_roots.push(obj);
                                        }
                                    }
                                    _ => {
                                        if gc.major.visited_noncons.insert(obj as usize) {
                                            gc.major.remark_black_roots.push(obj);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Lisp_Type::Lisp_String => {
                        let s = XSTRING(obj);
                        if !s.is_null() {
                            if pdumper_object_p(s as *const c_void) {
                                if (*s).u.s.intervals.is_null() {
                                    if !pdumper_cold_object_p(s as *const c_void) {
                                        let _ = pdumper_test_and_set_marked(s as *const c_void);
                                    }
                                } else if gc.major.visited_noncons.insert(obj as usize) {
                                    gc.major.remark_black_roots.push(obj);
                                }
                            } else {
                                let blk_addr = (s as usize) & !(crate::alloc::BLOCK_ALIGN - 1);
                                if gc.major.string_block_set.contains(blk_addr) {
                                    if !crate::alloc::gc_test_and_set_string_inc_mark(s)
                                        && !(*s).u.s.intervals.is_null()
                                    {
                                        gc.major.remark_black_roots.push(obj);
                                    }
                                } else if !(*s).u.s.intervals.is_null()
                                    && gc.major.visited_noncons.insert(obj as usize)
                                {
                                    gc.major.remark_black_roots.push(obj);
                                }
                            }
                        }
                    }
                    Lisp_Type::Lisp_Float => {
                        let f = XFLOAT(obj);
                        if !f.is_null() && !pdumper_object_p(f as *const c_void) {
                            let _ = crate::alloc::gc_test_and_set_float_mark(f);
                        }
                    }
                    _ => {}
                }
            }
            if (steps & 1023) == 0 && t0.elapsed().as_nanos() as u64 >= SLICE_BUDGET_NS {
                break;
            }
        }

        let finished_marking = gc.major.gray_stack.is_empty() && gc.major.new_allocs_in_marking.is_empty();
        let elapsed_ns = t0.elapsed().as_nanos() as u64;
        let us = (elapsed_ns / 1000).max(1);
        gc.pending_major_elapsed_ns = gc.pending_major_elapsed_ns.saturating_add(elapsed_ns);
        gc.stats.major_mark_slices += 1;
        if gc.stats.major_slice_durations_us.len() < 4096 {
            gc.stats.major_slice_durations_us.push(us);
        }

        if finished_marking {
            gc.major_phase = MajorGcPhase::Remark as u8;
        }
        }
        unblock_input();
    }
}

unsafe fn step_major_remark_slice() {
    let t0 = Instant::now();
    // SAFETY: Active Lisp thread at safepoint; holds `block_input()` across remark, non-cons sweep,
    // nursery sweep, and phase transition so pending signals/timers cannot re-enter GC.
    unsafe {
        if major_phase() != MajorGcPhase::Remark {
            return;
        }
        block_input();
        let (remark_list, mut visited, dirty, nursery_rem, new_allocs, late_gray, mut young_vecs) = {
            let gc = &mut *current_gc_ptr();
            gc.nursery.remembered_containers.clear();
            gc.nursery.new_dirty_old_conses = 0;
            gc.nursery.new_young_vectors = 0;
            gc.major.string_block_set.clear();
            gc.major.vector_block_set.clear();
            (
                core::mem::take(&mut gc.major.remark_black_roots),
                core::mem::take(&mut gc.major.visited_noncons),
                core::mem::take(&mut gc.nursery.dirty_old_conses),
                core::mem::take(&mut gc.nursery.remembered_nursery),
                core::mem::take(&mut gc.major.new_allocs_in_marking),
                core::mem::take(&mut gc.major.gray_stack),
                core::mem::take(&mut gc.nursery.young_vectors),
            )
        };

        let (cursor, first_lim) = crate::alloc::gc_run_remark_and_noncons_sweep(
            &visited,
            &remark_list,
            &dirty,
            &nursery_rem,
            &new_allocs,
            &late_gray,
            &mut young_vecs,
        );
        visited.clear();

        let empty_arenas = {
            let gc = &mut *current_gc_ptr();
            if gc.major.visited_noncons.is_empty() {
                gc.major.visited_noncons = visited;
            }
            if gc.nursery.young_vectors.is_empty() {
                gc.nursery.young_vectors = young_vecs;
            } else {
                gc.nursery.young_vectors.extend(young_vecs);
            }
            let empty_arenas = sweep_nursery_cells_locked(gc);
            gc.major.sweep_cursor = cursor;
            gc.major.sweep_prev = core::ptr::null_mut();
            gc.major.sweep_first_block = cursor;
            gc.major.sweep_first_lim = first_lim;
            gc.major.sweep_used = 0;
            gc.major.sweep_free = 0;
            gc.major_phase = MajorGcPhase::Sweeping as u8;
            gc.stats.major_mark_slices += 1;
            let remark_ns = t0.elapsed().as_nanos() as u64;
            let remark_us = (remark_ns / 1000).max(1);
            gc.pending_major_elapsed_ns = gc.pending_major_elapsed_ns.saturating_add(remark_ns);
            if gc.stats.major_slice_durations_us.len() < 4096 {
                gc.stats.major_slice_durations_us.push(remark_us);
            }
            empty_arenas
        };
        if !empty_arenas.is_empty() {
            release_retired_arenas(empty_arenas);
        }
        *gc_in_progress.as_mut_ptr() = false;
        crate::state::finish_gc_root_cycle();
        unblock_input();
    }
}

unsafe fn step_major_sweep_slice() {
    let t0 = Instant::now();
    // SAFETY: Sweeps up to 8 `cons_block`s along `sweep_cursor` while holding `block_input()`.
    unsafe {
        if major_phase() != MajorGcPhase::Sweeping {
            return;
        }
        block_input();
        let (mut cursor, mut prev, first_blk, first_lim, mut used, mut free) = {
            let gc = &*current_gc_ptr();
            (
                gc.major.sweep_cursor,
                gc.major.sweep_prev,
                gc.major.sweep_first_block,
                gc.major.sweep_first_lim,
                gc.major.sweep_used,
                gc.major.sweep_free,
            )
        };

        let mut done_blocks = 0usize;
        while !cursor.is_null() && done_blocks < 8 {
            let lim = if cursor == first_blk {
                first_lim
            } else {
                CONS_BLOCK_SIZE as core::ffi::c_int
            };
            let (next_cur, next_prev, b_used, b_free) =
                crate::alloc::gc_sweep_one_cons_block(cursor, prev, lim, free);
            used += b_used;
            free += b_free;
            prev = next_prev;
            cursor = next_cur;
            done_blocks += 1;
            if t0.elapsed().as_nanos() as u64 >= SLICE_BUDGET_NS {
                break;
            }
        }

        let (finished, finished_ns) = {
            let gc = &mut *current_gc_ptr();
            gc.major.sweep_cursor = cursor;
            gc.major.sweep_prev = prev;
            gc.major.sweep_used = used;
            gc.major.sweep_free = free;
            gc.stats.major_sweep_slices += 1;
            let elapsed_ns = t0.elapsed().as_nanos() as u64;
            let us = (elapsed_ns / 1000).max(1);
            gc.pending_major_elapsed_ns = gc.pending_major_elapsed_ns.saturating_add(elapsed_ns);
            if gc.stats.major_slice_durations_us.len() < 4096 {
                gc.stats.major_slice_durations_us.push(us);
            }

            if cursor.is_null() {
                if gc.nursery.initialized {
                    publish_nursery_fast_list(gc);
                }
                gc.major_phase = MajorGcPhase::Idle as u8;
                gc.stats.major_completed += 1;
                let total_ns = gc.pending_major_elapsed_ns;
                gc.pending_major_elapsed_ns = 0;
                (true, total_ns)
            } else {
                (false, 0)
            }
        };

        if finished {
            maybe_rotate_saturated_nursery();
            crate::jit::bump_function_def_epoch();
            crate::alloc::gc_finish_incremental_major_stats(used, free, finished_ns);
        }
        unblock_input();
        if finished {
            crate::alloc::gc_run_post_incremental_major_callbacks();
        }
    }
}

unsafe fn sweep_nursery_cells_locked(gc: &mut IsolateGcState) -> Vec<RetiredNurseryArena> {
    let n = &mut gc.nursery;
    if !n.initialized {
        return Vec::new();
    }
    // SAFETY: Caller owns GC state during Atomic Remark / Full GC sweep.
    unsafe {
        n.free_list = core::ptr::null_mut();
        let mut live = 0usize;
        for b in 0..NURSERY_BLOCKS {
            let blk = n.blocks[b];
            for idx in 0..CONS_BLOCK_SIZE {
                let cell = &raw mut (*blk).conses[idx];
                let word = idx / BITS_PER_BITS_WORD;
                let bit = (1 as bits_word) << (idx % BITS_PER_BITS_WORD);
                if deadp((*cell).u.s.car) {
                    n.oldbits[b][word] &= !bit;
                    (*blk).gcmarkbits[word] &= !bit;
                    (*cell).u.s.u.chain = n.free_list;
                    n.free_list = cell;
                    continue;
                }
                if ((*blk).gcmarkbits[word] & bit) != 0 {
                    live += 1;
                    n.oldbits[b][word] |= bit;
                    (*blk).gcmarkbits[word] &= !bit;
                } else {
                    n.oldbits[b][word] &= !bit;
                    (*cell).u.s.car = dead_object();
                    (*cell).u.s.u.chain = n.free_list;
                    n.free_list = cell;
                }
            }
        }
        n.live_conses = live;
        n.allocs_since_minor = 0;
        n.bump_block = NURSERY_BLOCKS;
        n.bump_idx = 0;
        gc.minor_pending = false;

        let prev_retired = core::mem::take(&mut n.retired_arenas);
        let mut retained = Vec::new();
        let mut empty = Vec::new();
        for mut arena in prev_retired {
            let mut arena_live = 0usize;
            for b in 0..NURSERY_BLOCKS {
                let blk = arena.blocks[b];
                if blk.is_null() {
                    continue;
                }
                for idx in 0..CONS_BLOCK_SIZE {
                    let cell = &raw mut (*blk).conses[idx];
                    let word = idx / BITS_PER_BITS_WORD;
                    let bit = (1 as bits_word) << (idx % BITS_PER_BITS_WORD);
                    if deadp((*cell).u.s.car) {
                        (*blk).gcmarkbits[word] &= !bit;
                        continue;
                    }
                    if ((*blk).gcmarkbits[word] & bit) != 0 {
                        arena_live += 1;
                        (*blk).gcmarkbits[word] &= !bit;
                    } else {
                        (*cell).u.s.car = dead_object();
                    }
                }
            }
            arena.live_conses = arena_live;
            if arena_live == 0 {
                empty.push(arena);
            } else {
                retained.push(arena);
            }
        }
        n.retired_arenas = retained;
        empty
    }
}

/// Synchronously abort/finish any partial incremental state before explicit full `(garbage-collect)`
/// or `dump-emacs-portable`.
pub unsafe fn prepare_for_full_gc() {
    // SAFETY: Active Lisp thread entering full GC.
    unsafe {
        let phase = major_phase();
        if phase == MajorGcPhase::Sweeping {
            while major_phase() == MajorGcPhase::Sweeping {
                step_major_sweep_slice();
            }
        } else if phase == MajorGcPhase::Marking || phase == MajorGcPhase::Remark {
            crate::alloc::gc_clear_all_cons_markbits();
            crate::alloc::gc_clear_all_float_markbits();
            crate::alloc::gc_clear_all_string_inc_markbits();
            crate::alloc::gc_clear_all_vector_inc_markbits();
            pdumper_clear_current_marks_only();
        }
        let pending_ns = {
            let gc = &mut *current_gc_ptr();
            if gc.nursery.initialized {
                sync_nursery_fast_list_to_state(gc);
                for b in 0..NURSERY_BLOCKS {
                    let blk = gc.nursery.blocks[b];
                    if !blk.is_null() {
                        (*blk).gcmarkbits.fill(0);
                    }
                }
                for arena in &gc.nursery.retired_arenas {
                    for b in 0..NURSERY_BLOCKS {
                        let blk = arena.blocks[b];
                        if !blk.is_null() {
                            (*blk).gcmarkbits.fill(0);
                        }
                    }
                }
            }
            gc.major.gray_stack.clear();
            gc.major.visited_noncons.clear();
            gc.major.string_block_set.clear();
            gc.major.vector_block_set.clear();
            gc.major.remark_black_roots.clear();
            gc.major.new_allocs_in_marking.clear();
            gc.major.major_seed_active = false;
            gc.nursery.remembered_nursery.clear();
            gc.nursery.remembered_containers.clear();
            gc.nursery.dirty_old_conses.clear();
            gc.nursery.new_dirty_old_conses = 0;
            gc.nursery.young_vectors.clear();
            gc.nursery.new_young_vectors = 0;
            gc.nursery.minor_filter_active = false;
            gc.intercept_active = false;
            gc.major_phase = MajorGcPhase::Idle as u8;
            gc.minor_pending = false;
            let ns = gc.pending_major_elapsed_ns;
            gc.pending_major_elapsed_ns = 0;
            ns
        };
        if pending_ns > 0 {
            crate::alloc::gc_add_elapsed_ns(pending_ns);
        }
    }
}

/// Mark Nursery surviving cons cells right after full GC mark stack completes, and sweep nursery
/// cells inside `gc_sweep()`. Returns `(nursery_live, nursery_free)` to add to `gcstat`.
pub unsafe fn finalize_full_gc_nursery() -> (usize, usize) {
    // SAFETY: Runs during `gc_sweep()` under isolate/VM ownership after all roots were marked.
    unsafe {
        let empty_arenas = {
            let gc = &mut *current_gc_ptr();
            if !gc.nursery.initialized {
                return (0, 0);
            }
            sync_nursery_fast_list_to_state(gc);
            let empty_arenas = sweep_nursery_cells_locked(gc);
            publish_nursery_fast_list(gc);
            empty_arenas
        };
        if !empty_arenas.is_empty() {
            release_retired_arenas(empty_arenas);
        }
        maybe_rotate_saturated_nursery();
        nursery_live_and_free()
    }
}

/// Return current `(nursery_live, nursery_free)` counts without re-sweeping `NurseryArena`.
pub fn nursery_live_and_free() -> (usize, usize) {
    // SAFETY: Short-scoped read of active isolate's nursery counts.
    let gc = unsafe { &*current_gc_ptr() };
    if !gc.nursery.initialized {
        return (0, 0);
    }
    let delta = gc.fast_live_delta;
    let active_used = if gc.nursery.fast_published {
        if delta >= 0 {
            gc.nursery.live_conses.saturating_add(delta as usize)
        } else {
            gc.nursery.live_conses.saturating_sub((-delta) as usize)
        }
    } else {
        gc.nursery.live_conses
    }
    .min(gc.nursery.total_conses);
    let retired_live: usize = gc.nursery.retired_arenas.iter().map(|a| a.live_conses).sum();
    let free = gc.nursery.total_conses.saturating_sub(active_used);
    (active_used + retired_live, free)
}

fn percentile_us(samples: &[u64], pct: usize) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let idx = ((sorted.len() - 1) * pct) / 100;
    sorted[idx]
}

DEFUN!(
    "femacs-gc-stats",
    Ffemacs_gc_stats,
    Sfemacs_gc_stats,
    0,
    0,
    0,
    doc: "Return generational nursery and tri-color incremental GC telemetry plist.",
    (),
    {
        let (
            nursery_live,
            nursery_total,
            phase_str,
            minor_count,
            minor_reclaimed,
            minor_promoted,
            minor_p50,
            minor_p99,
            major_completed,
            major_mark_slices,
            major_sweep_slices,
            major_p50,
            major_p99,
        ) = {
            // SAFETY: Short-scoped snapshot copy before calling Lisp object allocators.
            let gc = unsafe { &*current_gc_ptr() };
            let phase_str = match gc.major_phase {
                1 => "marking",
                2 => "sweeping",
                3 => "remark",
                _ => "idle",
            };
            let delta = gc.fast_live_delta;
            let live_now = if gc.nursery.fast_published {
                if delta >= 0 {
                    gc.nursery.live_conses.saturating_add(delta as usize)
                } else {
                    gc.nursery.live_conses.saturating_sub((-delta) as usize)
                }
            } else {
                gc.nursery.live_conses
            }
            .min(gc.nursery.total_conses);
            (
                live_now,
                gc.nursery.total_conses,
                phase_str,
                gc.stats.minor_count,
                gc.stats.minor_reclaimed_total,
                gc.stats.minor_promoted_total,
                percentile_us(&gc.stats.minor_durations_us, 50),
                percentile_us(&gc.stats.minor_durations_us, 99),
                gc.stats.major_completed,
                gc.stats.major_mark_slices,
                gc.stats.major_sweep_slices,
                percentile_us(&gc.stats.major_slice_durations_us, 50),
                percentile_us(&gc.stats.major_slice_durations_us, 99),
            )
        };
        let mut items = [
            intern_c_string(c":nursery-bytes".as_ptr()),
            make_int(NURSERY_SPAN_BYTES as intmax_t),
            intern_c_string(c":nursery-live-conses".as_ptr()),
            make_int(nursery_live as intmax_t),
            intern_c_string(c":nursery-total-conses".as_ptr()),
            make_int(nursery_total as intmax_t),
            intern_c_string(c":phase".as_ptr()),
            build_utf8_str(phase_str),
            intern_c_string(c":minor-count".as_ptr()),
            make_int(minor_count as intmax_t),
            intern_c_string(c":minor-reclaimed".as_ptr()),
            make_int(minor_reclaimed as intmax_t),
            intern_c_string(c":minor-promoted".as_ptr()),
            make_int(minor_promoted as intmax_t),
            intern_c_string(c":minor-p50-us".as_ptr()),
            make_int(minor_p50 as intmax_t),
            intern_c_string(c":minor-p99-us".as_ptr()),
            make_int(minor_p99 as intmax_t),
            intern_c_string(c":major-completed".as_ptr()),
            make_int(major_completed as intmax_t),
            intern_c_string(c":major-mark-slices".as_ptr()),
            make_int(major_mark_slices as intmax_t),
            intern_c_string(c":major-sweep-slices".as_ptr()),
            make_int(major_sweep_slices as intmax_t),
            intern_c_string(c":major-slice-p50-us".as_ptr()),
            make_int(major_p50 as intmax_t),
            intern_c_string(c":major-slice-p99-us".as_ptr()),
            make_int(major_p99 as intmax_t),
        ];
        crate::common::Flist(items.len() as ptrdiff_t, items.as_mut_ptr())
    }
);

DEFUN!(
    "femacs-gc-reset-stats",
    Ffemacs_gc_reset_stats,
    Sfemacs_gc_reset_stats,
    0,
    0,
    0,
    doc: "Reset generational nursery and incremental GC telemetry counters.",
    (),
    {
        // SAFETY: Short-scoped mutation of active isolate's GC stats.
        unsafe {
            (*current_gc_ptr()).stats = GcStats::default();
        }
        Qt()
    }
);

/// Read-only generational and incremental GC snapshot for embedder diagnostics (`C19`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GcRuntimeSnapshot {
    pub nursery_bytes: usize,
    pub minor_count: u64,
    pub minor_reclaimed: u64,
    pub minor_promoted: u64,
    pub major_completed: u64,
}

#[inline]
pub(crate) fn snapshot_stats() -> GcRuntimeSnapshot {
    // SAFETY: Short-scoped read of the active isolate's GC telemetry on the VM thread.
    let gc = unsafe { &*current_gc_ptr() };
    GcRuntimeSnapshot {
        nursery_bytes: if gc.nursery.initialized {
            gc.nursery.total_conses * core::mem::size_of::<Lisp_Cons>()
        } else {
            0
        },
        minor_count: gc.stats.minor_count,
        minor_reclaimed: gc.stats.minor_reclaimed_total,
        minor_promoted: gc.stats.minor_promoted_total,
        major_completed: gc.stats.major_completed,
    }
}

/// Register generational & incremental GC diagnostic primitives.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn syms_of_gc_engine() {
    defsubr_global(&Sfemacs_gc_stats);
    defsubr_global(&Sfemacs_gc_reset_stats);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_and_nursery_pointer_predicates_behave_safely() {
        assert!(!is_nursery_ptr(core::ptr::null()));
        let stack_val: usize = 0x1234;
        assert!(!is_nursery_ptr(core::ptr::addr_of!(stack_val).cast()));
        let ph = major_phase();
        assert!(matches!(
            ph,
            MajorGcPhase::Idle | MajorGcPhase::Marking | MajorGcPhase::Sweeping | MajorGcPhase::Remark
        ));
    }

    #[test]
    fn percentile_us_computes_bounds_and_order_statistics() {
        assert_eq!(percentile_us(&[], 50), 0);
        assert_eq!(percentile_us(&[42], 99), 42);
        let samples = [500, 100, 400, 200, 300];
        assert_eq!(percentile_us(&samples, 0), 100);
        assert_eq!(percentile_us(&samples, 50), 300);
        assert_eq!(percentile_us(&samples, 100), 500);
    }

    #[cfg(feature = "isolate_vm")]
    #[test]
    fn dual_isolate_gc_state_and_idempotent_teardown() {
        let mut ctx_a = crate::sys::isolate::IsolateContext::new();
        let mut ctx_b = crate::sys::isolate::IsolateContext::new();

        let ptr_a = {
            // SAFETY: `ctx_a` is uniquely owned and active for this block.
            let _guard_a =
                unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx_a) };
            // SAFETY: Active isolate provides valid non-null GC pointer.
            unsafe {
                let ptr = current_gc_ptr();
                (*ptr).minor_pending = true;
                (*ptr).stats.minor_count = 7;
                ptr
            }
        };

        {
            // SAFETY: `ctx_b` is uniquely owned and active for this block.
            let _guard_b =
                unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx_b) };
            // SAFETY: Active isolate provides valid non-null GC pointer; double teardown is idempotent.
            unsafe {
                let ptr_b = current_gc_ptr();
                assert_ne!(ptr_a, ptr_b);
                assert!(!(*ptr_b).minor_pending);
                assert_eq!((*ptr_b).stats.minor_count, 0);
                teardown_isolate_gc(&mut *ptr_b);
                teardown_isolate_gc(&mut *ptr_b);
                assert_eq!((*ptr_b).nursery_base, 0);
                assert!(!(*ptr_b).nursery.initialized);
            }
        }
    }

    #[test]
    fn fx_ptr_set_insert_contains_grow_and_clear_reuses_capacity() {
        let mut set = FxPtrSet::new();
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
        assert!(!set.insert(0));
        assert!(!set.contains(0));

        let mut keys = Vec::new();
        for i in 1usize..=200 {
            let ptr = (i * 16) + 3;
            keys.push(ptr);
            assert!(set.insert(ptr));
            assert!(!set.insert(ptr));
        }
        assert_eq!(set.len(), 200);
        let cap_after_grow = set.capacity();
        assert!(cap_after_grow >= 256);

        for &k in &keys {
            assert!(set.contains(k));
            assert!(!set.contains(k + 8));
        }
        let collected: Vec<usize> = set.iter().collect();
        assert_eq!(collected.len(), 200);

        set.clear();
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
        assert_eq!(set.capacity(), cap_after_grow);
        for &k in &keys {
            assert!(!set.contains(k));
        }

        for &k in &keys[..64] {
            assert!(set.insert(k));
        }
        assert_eq!(set.capacity(), cap_after_grow);
        assert_eq!(set.len(), 64);
    }

    #[cfg(feature = "isolate_vm")]
    #[test]
    fn write_barrier_root_only_is_noop_in_idle_and_pushes_gray_in_marking() {
        let mut ctx = crate::sys::isolate::IsolateContext::new();
        // SAFETY: `ctx` is uniquely owned and entered exclusively in this scope.
        let _guard = unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx) };

        // SAFETY: Pod `#[repr(C)]` `Lisp_Cons` aligned for tagged `Lisp_Cons` test pointer.
        let mut dummy_cons: Lisp_Cons = unsafe { core::mem::zeroed() };
        dummy_cons.u.s.car = make_int(1);
        dummy_cons.u.s.u.cdr = Qnil();
        let mut cons_obj: Lisp_Object = core::ptr::null_mut();
        XSETCONS!(cons_obj, &raw mut dummy_cons);

        // SAFETY: Active isolate GC state is uniquely entered above; keep each `&mut IsolateGcState` borrow strictly scoped across barrier calls.
        unsafe {
            {
                let gc = &mut *current_gc_ptr();
                gc.nursery.initialized = true;
                gc.nursery_base = (&raw const dummy_cons as usize).saturating_sub(64);
                gc.major_phase = MajorGcPhase::Idle as u8;
            }
            write_barrier_root_only(cons_obj);
            {
                let gc = &*current_gc_ptr();
                assert!(gc.major.gray_stack.is_empty());
                assert!(gc.nursery.remembered_nursery.is_empty());
                assert!(gc.nursery.remembered_containers.is_empty());
            }

            {
                let gc = &mut *current_gc_ptr();
                gc.major_phase = MajorGcPhase::Marking as u8;
            }
            write_barrier_root_only(cons_obj);
            {
                let gc = &*current_gc_ptr();
                assert_eq!(gc.major.gray_stack, vec![cons_obj]);
                assert!(gc.nursery.remembered_nursery.is_empty());
                assert!(gc.nursery.remembered_containers.is_empty());
            }

            {
                let gc = &mut *current_gc_ptr();
                gc.major_phase = MajorGcPhase::Idle as u8;
                gc.nursery.initialized = false;
                gc.nursery_base = 0;
            }
        }
    }

    #[cfg(feature = "isolate_vm")]
    #[test]
    fn retired_arena_teardown_clears_state() {
        let mut ctx = crate::sys::isolate::IsolateContext::new();
        // SAFETY: `ctx` is uniquely owned and entered exclusively in this scope.
        let _guard = unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx) };
        // SAFETY: Allocates one zeroed arena buffer owned exclusively by `ctx` and tears it down.
        unsafe {
            let mut dummy_blk = core::mem::zeroed::<cons_block>();
            let gc = &mut *current_gc_ptr();
            gc.nursery.retired_arenas.push(RetiredNurseryArena {
                base: 0,
                blocks: [&raw mut dummy_blk; NURSERY_BLOCKS],
                live_conses: 123,
            });
            teardown_isolate_gc(gc);
            assert!(gc.nursery.retired_arenas.is_empty());
        }
    }

    #[cfg(feature = "isolate_vm")]
    #[test]
    fn write_barrier_slot_large_vector_falls_back_to_remembered_nursery() {
        let mut ctx = crate::sys::isolate::IsolateContext::new();
        // SAFETY: `ctx` is uniquely owned and entered exclusively in this scope.
        let _guard = unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx) };

        #[repr(C, align(8))]
        struct MockVec(Lisp_Vector);

        // SAFETY: Pod `#[repr(C)]` `Lisp_Cons` / `Lisp_Vector` structs initialized with valid sizes.
        let (mut dummy_cons, mut small_v, mut edge_v, mut huge_v) = unsafe {
            (
                core::mem::zeroed::<Lisp_Cons>(),
                core::mem::zeroed::<MockVec>(),
                core::mem::zeroed::<MockVec>(),
                core::mem::zeroed::<MockVec>(),
            )
        };
        dummy_cons.u.s.car = make_int(1);
        dummy_cons.u.s.u.cdr = Qnil();
        let mut cons_obj: Lisp_Object = core::ptr::null_mut();
        XSETCONS!(cons_obj, &raw mut dummy_cons);

        small_v.0.header.size = 16;
        edge_v.0.header.size = LARGE_CONTAINER_SLOT_THRESHOLD + 1;
        huge_v.0.header.size = 1_000_001;
        let small_obj = make_lisp_ptr((&raw mut small_v.0).cast(), Lisp_Type::Lisp_Vectorlike);
        let edge_obj = make_lisp_ptr((&raw mut edge_v.0).cast(), Lisp_Type::Lisp_Vectorlike);
        let huge_obj = make_lisp_ptr((&raw mut huge_v.0).cast(), Lisp_Type::Lisp_Vectorlike);

        // SAFETY: Active isolate GC state is uniquely entered above and mock vectors outlive this test;
        // keep each `&mut IsolateGcState` borrow strictly scoped across barrier calls.
        unsafe {
            {
                let gc = &mut *current_gc_ptr();
                gc.nursery.initialized = true;
                gc.nursery_base = (&raw const dummy_cons as usize).saturating_sub(64);
                gc.major_phase = MajorGcPhase::Idle as u8;
            }

            write_barrier_slot(small_obj, cons_obj);
            {
                let gc = &*current_gc_ptr();
                assert!(gc.nursery.remembered_containers.contains(small_obj as usize));
                assert!(gc.nursery.remembered_nursery.is_empty());
            }

            write_barrier_slot(edge_obj, cons_obj);
            write_barrier_slot(huge_obj, cons_obj);
            {
                let gc = &*current_gc_ptr();
                assert!(!gc.nursery.remembered_containers.contains(edge_obj as usize));
                assert!(!gc.nursery.remembered_containers.contains(huge_obj as usize));
                assert_eq!(gc.nursery.remembered_nursery, vec![cons_obj, cons_obj]);
            }

            {
                let gc = &mut *current_gc_ptr();
                gc.nursery.remembered_containers.clear();
                gc.nursery.remembered_nursery.clear();
                gc.nursery.initialized = false;
                gc.nursery_base = 0;
            }
        }
    }

    #[cfg(feature = "isolate_vm")]
    #[test]
    fn nursery_pending_allocs_tracks_idle_young_allocs() {
        let mut ctx = crate::sys::isolate::IsolateContext::new();
        // SAFETY: `ctx` is uniquely owned and entered exclusively in this scope.
        let _guard = unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx) };
        // SAFETY: Mutates only `ctx`'s isolated GC state in controlled steps and restores flags.
        unsafe {
            assert_eq!(nursery_pending_allocs(), 0);
            {
                let gc = &mut *current_gc_ptr();
                gc.nursery.initialized = true;
                gc.major_phase = MajorGcPhase::Idle as u8;
                gc.nursery.allocs_since_minor = 123;
                gc.fast_allocs = 456;
            }
            assert_eq!(nursery_pending_allocs(), 579);
            {
                let gc = &mut *current_gc_ptr();
                gc.major_phase = MajorGcPhase::Marking as u8;
            }
            assert_eq!(nursery_pending_allocs(), 0);
            {
                let gc = &mut *current_gc_ptr();
                gc.major_phase = MajorGcPhase::Idle as u8;
                gc.nursery.initialized = false;
                gc.nursery.allocs_since_minor = 0;
                gc.fast_allocs = 0;
            }
        }
    }

    #[test]
    fn fx_ptr_set_distributes_block_aligned_addresses() {
        let mut sblk_set = FxPtrSet::new();
        let mut sblk_buckets = std::collections::HashSet::new();
        for i in 1..=512usize {
            let addr = i << 15; // 32 KiB string_block alignment
            assert!(sblk_set.insert(addr));
        }
        let sblk_mask = sblk_set.capacity() - 1;
        for i in 1..=512usize {
            let addr = i << 15;
            assert!(sblk_set.contains(addr));
            sblk_buckets.insert(FxPtrSet::hash_ptr(addr) & sblk_mask);
        }
        assert!(
            sblk_buckets.len() >= 256,
            "32 KiB block hashes collided excessively: {} buckets",
            sblk_buckets.len()
        );

        let mut vblk_set = FxPtrSet::new();
        let mut vblk_buckets = std::collections::HashSet::new();
        for i in 1..=512usize {
            let addr = i << 12; // 4 KiB vector_block alignment
            assert!(vblk_set.insert(addr));
        }
        let vblk_mask = vblk_set.capacity() - 1;
        for i in 1..=512usize {
            let addr = i << 12;
            assert!(vblk_set.contains(addr));
            vblk_buckets.insert(FxPtrSet::hash_ptr(addr) & vblk_mask);
        }
        assert!(
            vblk_buckets.len() >= 256,
            "4 KiB block hashes collided excessively: {} buckets",
            vblk_buckets.len()
        );
    }
}
