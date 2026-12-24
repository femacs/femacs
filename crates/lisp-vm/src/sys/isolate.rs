//! Per-isolate VM global state table (`isolate_vm` feature, Phase 2).
//!
//! When `feature = "isolate_vm"` is enabled, each VM instance owns an isolated
//! heap-backed copy of every touched `VmGlobal<T>` initialized from its static
//! `.data`/`.bss` template, enabling lock-free multi-core execution (`NoGil`)
//! without changing `#[repr(transparent)]` static layouts for editor builds.

#![deny(unsafe_op_in_unsafe_fn, static_mut_refs)]

use core::cell::Cell;
use core::ptr::{self, NonNull};
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::sys::VmGlobal;

static NEXT_ISOLATE_ID: AtomicU64 = AtomicU64::new(1);

const FAST_CACHE_LEN: usize = 1024;
const FAST_CACHE_MASK: usize = FAST_CACHE_LEN - 1;

#[repr(C, align(32))]
#[derive(Clone, Copy)]
struct FastSlot {
    key: usize,
    ptr: *mut u8,
    size: usize,
    _pad: usize,
}

impl Default for FastSlot {
    #[inline(always)]
    fn default() -> Self {
        Self {
            key: 0,
            ptr: ptr::null_mut(),
            size: 0,
            _pad: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct GlobalSlot {
    key: usize,
    ptr: *mut u8,
    size: usize,
}

impl Default for GlobalSlot {
    #[inline(always)]
    fn default() -> Self {
        Self {
            key: 0,
            ptr: ptr::null_mut(),
            size: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct IntervalEntry {
    static_start: usize,
    static_end: usize,
    isolate_start: usize,
}

#[derive(Clone, Copy)]
struct ReverseIntervalEntry {
    isolate_start: usize,
    isolate_end: usize,
    static_start: usize,
}

struct OwnedAlloc {
    ptr: NonNull<u8>,
    layout: Layout,
}

#[repr(C)]
pub(crate) struct InlineHotValues {
    pub(crate) current_thread: *mut crate::common::thread_state,
    pub(crate) lexenv: crate::common::Lisp_Object,
    pub(crate) max_lisp_eval_depth: crate::common::EMACS_INT,
    pub(crate) lisp_eval_depth_reserve: crate::common::EMACS_INT,
    pub(crate) quit_flag: crate::common::Lisp_Object,
    pub(crate) inhibit_quit: crate::common::Lisp_Object,
    pub(crate) autoload_queue: crate::common::Lisp_Object,
    pub(crate) consing_until_gc: crate::common::EMACS_INT,
    pub(crate) cons_cells_consed: crate::common::EMACS_INT,
    pub(crate) cons_free_list: *mut crate::common::Lisp_Cons,
    pub(crate) cons_block: *mut crate::alloc::cons_block,
    pub(crate) cons_block_index: core::ffi::c_int,
    pub(crate) gc_inhibited: crate::common::intptr_t,
    pub(crate) gc_cons_threshold: crate::common::EMACS_INT,
    pub(crate) dump_public: crate::common::pdumper_loaded_dump,
    pub(crate) macroexp_dynvars: crate::common::Lisp_Object,
    pub(crate) symbols_with_pos_enabled: bool,
    pub(crate) debug_on_next_call: bool,
    pub(crate) gc_in_progress: bool,
    pub(crate) pending_signals: bool,
}

impl Default for InlineHotValues {
    #[inline]
    fn default() -> Self {
        Self {
            current_thread: ptr::null_mut(),
            lexenv: ptr::null_mut(),
            max_lisp_eval_depth: 0,
            lisp_eval_depth_reserve: 0,
            quit_flag: ptr::null_mut(),
            inhibit_quit: ptr::null_mut(),
            autoload_queue: ptr::null_mut(),
            consing_until_gc: 0,
            cons_cells_consed: 0,
            cons_free_list: ptr::null_mut(),
            cons_block: ptr::null_mut(),
            cons_block_index: 0,
            gc_inhibited: 0,
            gc_cons_threshold: 0,
            dump_public: crate::common::pdumper_loaded_dump { start: 0, end: 0 },
            macroexp_dynvars: ptr::null_mut(),
            symbols_with_pos_enabled: false,
            debug_on_next_call: false,
            gc_in_progress: false,
            pending_signals: false,
        }
    }
}

/// Owned per-isolate heap copies of `VmGlobal<T>` storage and bidirectional
/// static <-> isolate address translation tables.
#[repr(C)]
pub struct IsolateContext {
    fast_cache_ptr: *mut FastSlot,
    pub(crate) hot_lispsym: *mut u8,
    pub(crate) hot_buffer_defaults: *mut u8,
    pub(crate) gc_ptr: *mut crate::gc_engine::IsolateGcState,
    pub(crate) inline_hot: InlineHotValues,
    fast_cache_buf: Box<[FastSlot]>,
    pub(crate) owner_id: u64,
    slots: Vec<GlobalSlot>,
    slot_count: usize,
    intervals: Vec<IntervalEntry>,
    intervals_sorted: bool,
    reverse_intervals: Vec<ReverseIntervalEntry>,
    reverse_sorted: bool,
    owned_allocs: Vec<OwnedAlloc>,
    pub(crate) roots: crate::roots::IsolateRootsState,
    pub(crate) nonlocal: crate::nonlocal::IsolateNonLocalState,
    pub(crate) vm_state: crate::state::IsolateVmState,
    pub(crate) host_flags: crate::host_runtime::IsolateHostFlags,
    pub(crate) gc: Box<crate::gc_engine::IsolateGcState>,
    pub(crate) jit: Box<crate::jit::IsolateJitState>,
    pub(crate) poly: Box<crate::poly::IsolatePolyState>,
    #[cfg(windows)]
    pub(crate) windows_children: super::windows_process::Children,
}

// SAFETY: Every allocation in `owned_allocs` and every slot/hot pointer (`hot_lispsym`,
// `hot_buffer_defaults`, `gc_ptr`, `inline_hot.*`) belongs exclusively to this heap-pinned
// `Box<IsolateContext>` (initialized by copying immutable `.data`/`.bss` static templates),
// and `fast_cache_ptr` points exclusively into `self.fast_cache_buf`. An `IsolateContext`
// is only entered on one OS thread at a time via `IsolateScopeGuard`.
unsafe impl Send for IsolateContext {}

std::thread_local! {
    static CURRENT_ISOLATE: Cell<*mut IsolateContext> = const { Cell::new(ptr::null_mut()) };
}

/// RAII guard binding `CURRENT_ISOLATE` on the current OS thread and restoring the
/// previous isolate pointer on drop. Intentionally `!Send`.
pub struct IsolateScopeGuard {
    prev: *mut IsolateContext,
    current: *mut IsolateContext,
}

impl IsolateScopeGuard {
    /// Enter `ctx` on the current thread.
    ///
    /// # Safety
    /// `ctx` must point to a live, uniquely accessed `IsolateContext` for the full
    /// lifetime of the returned guard (no concurrent mutable access on another thread).
    #[inline]
    pub unsafe fn enter(ctx: *mut IsolateContext) -> Self {
        let prev = CURRENT_ISOLATE.with(|cell| {
            let old = cell.get();
            cell.set(ctx);
            old
        });
        Self { prev, current: ctx }
    }
}

impl Drop for IsolateScopeGuard {
    #[inline]
    fn drop(&mut self) {
        let _ = self.current;
        CURRENT_ISOLATE.with(|cell| cell.set(self.prev));
    }
}

impl IsolateContext {
    /// Allocate a fresh heap-pinned per-isolate context with 2048-slot table, 1024-entry
    /// L1 cache, and contiguous by-value `InlineHotValues`.
    pub fn new() -> Box<Self> {
        let mut fast_cache_buf = vec![FastSlot::default(); FAST_CACHE_LEN].into_boxed_slice();
        let fast_cache_ptr = fast_cache_buf.as_mut_ptr();
        let mut ctx = Box::new(Self {
            fast_cache_ptr,
            hot_lispsym: ptr::null_mut(),
            hot_buffer_defaults: ptr::null_mut(),
            gc_ptr: ptr::null_mut(),
            inline_hot: InlineHotValues::default(),
            fast_cache_buf,
            owner_id: NEXT_ISOLATE_ID.fetch_add(1, Ordering::Relaxed),
            slots: vec![GlobalSlot::default(); 2048],
            slot_count: 0,
            intervals: Vec::with_capacity(2048),
            intervals_sorted: true,
            reverse_intervals: Vec::with_capacity(2048),
            reverse_sorted: true,
            owned_allocs: Vec::with_capacity(2048),
            roots: crate::roots::IsolateRootsState::default(),
            nonlocal: crate::nonlocal::IsolateNonLocalState::default(),
            vm_state: crate::state::IsolateVmState::default(),
            host_flags: crate::host_runtime::IsolateHostFlags::default(),
            gc: Box::new(crate::gc_engine::IsolateGcState::new()),
            jit: Box::new(crate::jit::IsolateJitState::new()),
            poly: Box::new(crate::poly::IsolatePolyState::new()),
            #[cfg(windows)]
            windows_children: super::windows_process::Children::new(),
        });
        ctx.gc_ptr = &raw mut *ctx.gc;
        ctx.hot_lispsym = ctx.pre_register(&crate::lread::lispsym_def::lispsym) as *mut u8;
        ctx.hot_buffer_defaults = ctx.pre_register(&crate::buffer::buffer_defaults) as *mut u8;
        ctx.register_inline_slot(&crate::thread::current_thread, |h| &raw mut h.current_thread);
        ctx.register_inline_slot(&crate::eval::Vinternal_interpreter_environment, |h| {
            &raw mut h.lexenv
        });
        ctx.register_inline_slot(&crate::eval::max_lisp_eval_depth, |h| {
            &raw mut h.max_lisp_eval_depth
        });
        ctx.register_inline_slot(&crate::eval::lisp_eval_depth_reserve, |h| {
            &raw mut h.lisp_eval_depth_reserve
        });
        ctx.register_inline_slot(&crate::eval::Vquit_flag, |h| &raw mut h.quit_flag);
        ctx.register_inline_slot(&crate::eval::Vinhibit_quit, |h| &raw mut h.inhibit_quit);
        ctx.register_inline_slot(&crate::eval::Vautoload_queue, |h| &raw mut h.autoload_queue);
        ctx.register_inline_slot(&crate::alloc::consing_until_gc, |h| {
            &raw mut h.consing_until_gc
        });
        ctx.register_inline_slot(&crate::alloc::cons_cells_consed, |h| {
            &raw mut h.cons_cells_consed
        });
        ctx.register_inline_slot(&crate::alloc::cons_free_list, |h| {
            &raw mut h.cons_free_list
        });
        ctx.register_inline_slot(&crate::alloc::cons_block, |h| &raw mut h.cons_block);
        ctx.register_inline_slot(&crate::alloc::cons_block_index, |h| {
            &raw mut h.cons_block_index
        });
        ctx.register_inline_slot(&crate::alloc::garbage_collection_inhibited, |h| {
            &raw mut h.gc_inhibited
        });
        ctx.register_inline_slot(&crate::alloc::gc_cons_threshold, |h| {
            &raw mut h.gc_cons_threshold
        });
        ctx.register_inline_slot(&crate::pdumper::dump_public, |h| &raw mut h.dump_public);
        ctx.register_inline_slot(&crate::lread::Vmacroexp__dynvars, |h| {
            &raw mut h.macroexp_dynvars
        });
        ctx.register_inline_slot(&crate::data::symbols_with_pos_enabled, |h| {
            &raw mut h.symbols_with_pos_enabled
        });
        ctx.register_inline_slot(&crate::eval::debug_on_next_call, |h| {
            &raw mut h.debug_on_next_call
        });
        ctx.register_inline_slot(&crate::alloc::gc_in_progress, |h| &raw mut h.gc_in_progress);
        ctx.register_inline_slot(&crate::keyboard::pending_signals, |h| {
            &raw mut h.pending_signals
        });
        ctx
    }

    fn register_inline_slot<T>(
        &mut self,
        global: &'static VmGlobal<T>,
        field_ptr: impl FnOnce(&mut InlineHotValues) -> *mut T,
    ) {
        let size = core::mem::size_of::<T>();
        if size == 0 {
            return;
        }
        let static_ptr = global.as_static_ptr() as *const u8;
        let key = static_ptr as usize;
        let dst = field_ptr(&mut self.inline_hot) as *mut u8;
        let dst_addr = dst as usize;
        // SAFETY: `static_ptr` is a `'static` `VmGlobal<T>` template of `size` bytes, and `dst`
        // points to the non-overlapping inline slot of type `T` inside heap-pinned `Box<Self>`.
        unsafe {
            ptr::copy_nonoverlapping(static_ptr, dst, size);
        }
        self.intervals.push(IntervalEntry {
            static_start: key,
            static_end: key.saturating_add(size),
            isolate_start: dst_addr,
        });
        self.intervals_sorted = false;
        self.reverse_intervals.push(ReverseIntervalEntry {
            isolate_start: dst_addr,
            isolate_end: dst_addr.saturating_add(size),
            static_start: key,
        });
        self.reverse_sorted = false;
        self.insert_slot(key, dst, size);
        let idx = Self::fast_hash(key);
        // SAFETY: `idx < FAST_CACHE_LEN` and `self.fast_cache_ptr` points into `self.fast_cache_buf`.
        unsafe {
            *self.fast_cache_ptr.add(idx) = FastSlot {
                key,
                ptr: dst,
                size,
                _pad: 0,
            };
        }
    }

    #[inline(always)]
    fn fast_hash(key: usize) -> usize {
        (key ^ (key >> 3) ^ (key >> 11)) & FAST_CACHE_MASK
    }

    #[inline(always)]
    fn hash_key(key: usize, mask: usize) -> usize {
        let mut h = (key >> 3).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h ^= h >> 32;
        h & mask
    }

    fn grow_slots(&mut self) {
        let new_cap = (self.slots.len() * 2).max(2048);
        let mask = new_cap - 1;
        let mut new_slots = vec![GlobalSlot::default(); new_cap];
        for slot in &self.slots {
            if slot.key == 0 {
                continue;
            }
            let mut idx = Self::hash_key(slot.key, mask);
            while new_slots[idx].key != 0 {
                idx = (idx + 1) & mask;
            }
            new_slots[idx] = *slot;
        }
        self.slots = new_slots;
    }

    #[inline]
    fn find_exact(&self, key: usize) -> Option<(*mut u8, usize)> {
        if key == 0 || self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut idx = Self::hash_key(key, mask);
        loop {
            let slot = self.slots[idx];
            if slot.key == key {
                return Some((slot.ptr, slot.size));
            }
            if slot.key == 0 {
                return None;
            }
            idx = (idx + 1) & mask;
        }
    }

    fn ensure_intervals_sorted(&mut self) {
        if !self.intervals_sorted {
            self.intervals.sort_unstable_by_key(|e| e.static_start);
            self.intervals_sorted = true;
        }
    }

    fn ensure_reverse_sorted(&mut self) {
        if !self.reverse_sorted {
            self.reverse_intervals.sort_unstable_by_key(|e| e.isolate_start);
            self.reverse_sorted = true;
        }
    }

    fn find_interval_entry(&mut self, addr: usize) -> Option<IntervalEntry> {
        self.ensure_intervals_sorted();
        let idx = self.intervals.partition_point(|e| e.static_start <= addr);
        if idx == 0 {
            return None;
        }
        let entry = self.intervals[idx - 1];
        if addr >= entry.static_start && addr < entry.static_end {
            Some(entry)
        } else {
            None
        }
    }

    fn find_interval(&mut self, addr: usize) -> Option<*mut u8> {
        let entry = self.find_interval_entry(addr)?;
        let offset = addr - entry.static_start;
        Some((entry.isolate_start + offset) as *mut u8)
    }

    fn insert_slot(&mut self, key: usize, ptr: *mut u8, size: usize) {
        if (self.slot_count + 1) * 10 >= self.slots.len() * 7 {
            self.grow_slots();
        }
        let mask = self.slots.len() - 1;
        let mut idx = Self::hash_key(key, mask);
        while self.slots[idx].key != 0 {
            idx = (idx + 1) & mask;
        }
        self.slots[idx] = GlobalSlot { key, ptr, size };
        self.slot_count += 1;
    }

    /// Return this isolate's copy of `[static_ptr, static_ptr + size)`, allocating and
    /// cloning the static template bytes on first access.
    #[inline(always)]
    pub fn get_or_alloc(&mut self, static_ptr: *const u8, size: usize, align: usize) -> *mut u8 {
        let key = static_ptr as usize;
        let idx = Self::fast_hash(key);
        // SAFETY: `self.fast_cache_ptr` points to `FAST_CACHE_LEN` initialized `FastSlot`s
        // owned by `self.fast_cache_buf` for the lifetime of `self`; `idx < FAST_CACHE_LEN`.
        let slot = unsafe { *self.fast_cache_ptr.add(idx) };
        if slot.key == key && slot.size >= size && size != 0 {
            return slot.ptr;
        }
        self.get_or_alloc_slow(static_ptr, size, align, idx)
    }

    #[cold]
    #[inline(never)]
    fn get_or_alloc_slow(
        &mut self,
        static_ptr: *const u8,
        size: usize,
        align: usize,
        idx: usize,
    ) -> *mut u8 {
        if size == 0 {
            return core::ptr::without_provenance_mut(align.max(1));
        }
        let key = static_ptr as usize;
        debug_assert!(key != 0);
        let (ptr, cached_size) = if let Some((ptr, existing_size)) = self.find_exact(key) {
            assert!(
                existing_size >= size,
                "isolate_vm: undersized pre-allocation at {key:#x}: existing={existing_size} < requested={size}"
            );
            (ptr, existing_size)
        } else {
            (self.alloc_and_insert(static_ptr, size, align), size)
        };
        // SAFETY: `idx < FAST_CACHE_LEN` and `self.fast_cache_ptr` is uniquely borrowed via `&mut self`.
        unsafe {
            *self.fast_cache_ptr.add(idx) = FastSlot {
                key,
                ptr,
                size: cached_size,
                _pad: 0,
            };
        }
        ptr
    }

    #[cold]
    #[inline(never)]
    fn alloc_and_insert(&mut self, static_ptr: *const u8, size: usize, align: usize) -> *mut u8 {
        if size == 0 {
            return core::ptr::without_provenance_mut(align.max(1));
        }
        let key = static_ptr as usize;
        if let Some((ptr, existing_size)) = self.find_exact(key) {
            assert!(
                existing_size >= size,
                "isolate_vm: undersized pre-allocation at {key:#x}: existing={existing_size} < requested={size}"
            );
            return ptr;
        }
        let next_idx = {
            let req_end = key
                .checked_add(size)
                .expect("isolate_vm: static address overflow");
            if let Some(entry) = self.find_interval_entry(key) {
                assert!(
                    req_end <= entry.static_end,
                    "isolate_vm: partial interval overlap at {key:#x}..{req_end:#x} against {:#x}..{:#x}",
                    entry.static_start,
                    entry.static_end
                );
                let sub_ptr = (entry.isolate_start + (key - entry.static_start)) as *mut u8;
                self.insert_slot(key, sub_ptr, size);
                return sub_ptr;
            }
            self.ensure_intervals_sorted();
            let next_idx = self.intervals.partition_point(|e| e.static_start <= key);
            if next_idx < self.intervals.len() && self.intervals[next_idx].static_start < req_end {
                let next = self.intervals[next_idx];
                panic!(
                    "isolate_vm: interval overlap allocating {key:#x}..{req_end:#x} against {:#x}..{:#x}",
                    next.static_start, next.static_end
                );
            }
            next_idx
        };
        let layout = Layout::from_size_align(size, align.max(1))
            .expect("invalid VmGlobal layout for isolate allocation");
        // SAFETY: `layout.size() > 0` and `layout.align()` is valid and power-of-two.
        let raw = unsafe { alloc(layout) };
        let Some(non_null) = NonNull::new(raw) else {
            handle_alloc_error(layout);
        };
        // SAFETY: `static_ptr` is a `'static` `VmGlobal<T>` template of `size` readable bytes
        // and `raw` is a freshly allocated, non-overlapping buffer of `size` writable bytes.
        unsafe {
            ptr::copy_nonoverlapping(static_ptr, non_null.as_ptr(), size);
        }
        self.owned_allocs.push(OwnedAlloc {
            ptr: non_null,
            layout,
        });
        self.intervals.insert(
            next_idx,
            IntervalEntry {
                static_start: key,
                static_end: key.saturating_add(size),
                isolate_start: non_null.as_ptr() as usize,
            },
        );
        self.reverse_intervals.push(ReverseIntervalEntry {
            isolate_start: non_null.as_ptr() as usize,
            isolate_end: (non_null.as_ptr() as usize).saturating_add(size),
            static_start: key,
        });
        self.reverse_sorted = false;
        let effective_ptr = non_null.as_ptr();

        self.insert_slot(key, effective_ptr, size);
        effective_ptr
    }

    /// Pre-register a static `VmGlobal<T>` in this isolate.
    #[inline]
    pub fn pre_register<T>(&mut self, global: &'static VmGlobal<T>) -> *mut T {
        self.get_or_alloc(
            global.as_static_ptr() as *const u8,
            core::mem::size_of::<T>(),
            core::mem::align_of::<T>(),
        ) as *mut T
    }

    /// Translate any exact or interior static `VmGlobal` pointer into this isolate's copy;
    /// returns `ptr` unchanged if it does not refer to a known static global.
    #[inline]
    pub fn resolve_ptr(&mut self, ptr: *const u8) -> *mut u8 {
        if ptr.is_null() {
            return ptr::null_mut();
        }
        let addr = ptr as usize;
        if let Some((exact, _)) = self.find_exact(addr) {
            return exact;
        }
        if let Some(interior) = self.find_interval(addr) {
            return interior;
        }
        ptr as *mut u8
    }

    /// Like `resolve_ptr`, also allocating a slot of `len.max(1)` if `.pdmp` relocation
    /// targets a standalone static `VmGlobal` not yet accessed in this isolate.
    #[inline]
    pub fn resolve_pdump_dst(&mut self, ptr: *mut u8, len: usize) -> *mut u8 {
        if ptr.is_null() {
            return ptr::null_mut();
        }
        let addr = ptr as usize;
        if let Some((exact, existing_size)) = self.find_exact(addr) {
            assert!(
                existing_size >= len,
                "isolate_vm: undersized pdump slot at {addr:#x}: existing={existing_size} < requested={len}"
            );
            return exact;
        }
        if let Some(entry) = self.find_interval_entry(addr) {
            let req_end = addr
                .checked_add(len)
                .expect("isolate_vm: static address overflow in resolve_pdump_dst");
            assert!(
                req_end <= entry.static_end,
                "isolate_vm: pdump partial overlap at {addr:#x}..{req_end:#x} against {:#x}..{:#x}",
                entry.static_start,
                entry.static_end
            );
            return (entry.isolate_start + (addr - entry.static_start)) as *mut u8;
        }
        if len > 0 {
            self.alloc_and_insert(ptr as *const u8, len, len.min(16).next_power_of_two())
        } else {
            ptr
        }
    }

    fn find_reverse_entry(&mut self, addr: usize) -> Option<ReverseIntervalEntry> {
        self.ensure_reverse_sorted();
        let idx = self
            .reverse_intervals
            .partition_point(|e| e.isolate_start <= addr);
        if idx == 0 {
            return None;
        }
        let entry = self.reverse_intervals[idx - 1];
        if addr >= entry.isolate_start && addr < entry.isolate_end {
            Some(entry)
        } else {
            None
        }
    }

    /// Translate an isolate-backed `VmGlobal` pointer back to its static template address.
    #[inline]
    pub fn isolate_to_static(&mut self, ptr: *const u8) -> *const u8 {
        if ptr.is_null() {
            return ptr::null();
        }
        let addr = ptr as usize;
        if let Some(entry) = self.find_reverse_entry(addr) {
            let offset = addr - entry.isolate_start;
            (entry.static_start + offset) as *const u8
        } else {
            ptr
        }
    }

    fn is_isolate_ptr(&mut self, addr: usize) -> bool {
        self.find_reverse_entry(addr).is_some()
    }

    /// Idempotently resolve a `DEFVAR_*` forwarding or `defsubr` pointer into this isolate:
    /// returns already-isolated pointers unchanged, resolves exact/interior static slots,
    /// and allocates an isolate copy for untouched standalone `VmGlobal<T>` pointers.
    #[inline(always)]
    pub fn resolve_fwd_ptr(&mut self, ptr: *mut u8, size: usize, align: usize) -> *mut u8 {
        if ptr.is_null() || size == 0 {
            return ptr;
        }
        let addr = ptr as usize;
        let lex_iso = (&raw mut self.inline_hot.lexenv) as *mut u8;
        if addr == lex_iso as usize
            || addr == crate::eval::Vinternal_interpreter_environment.as_static_ptr() as usize
        {
            return lex_iso;
        }
        let idx = Self::fast_hash(addr);
        // SAFETY: `idx < FAST_CACHE_LEN` and `self.fast_cache_ptr` is valid for `self`.
        let slot = unsafe { *self.fast_cache_ptr.add(idx) };
        if slot.key == addr && slot.size >= size {
            return slot.ptr;
        }
        if let Some((exact, existing_size)) = self.find_exact(addr) {
            assert!(
                existing_size >= size,
                "isolate_vm: undersized forwarding slot at {addr:#x}: existing={existing_size} < requested={size}"
            );
            // SAFETY: `idx < FAST_CACHE_LEN` and `self.fast_cache_ptr` is uniquely borrowed via `&mut self`.
            unsafe {
                *self.fast_cache_ptr.add(idx) = FastSlot {
                    key: addr,
                    ptr: exact,
                    size: existing_size,
                    _pad: 0,
                };
            }
            return exact;
        }
        self.resolve_fwd_ptr_cold(ptr, size, align)
    }

    #[cold]
    #[inline(never)]
    fn resolve_fwd_ptr_cold(&mut self, ptr: *mut u8, size: usize, align: usize) -> *mut u8 {
        if self.is_isolate_ptr(ptr as usize) {
            return ptr;
        }
        self.alloc_and_insert(ptr as *const u8, size, align)
    }
}

impl Drop for IsolateContext {
    fn drop(&mut self) {
        crate::worker_pool::purge_owner_outcomes_if_initialized(self.owner_id);
        self.jit.teardown();
        // SAFETY: Idempotently releases isolate-owned nursery arena before clearing `CURRENT_ISOLATE`
        // and freeing VM global allocations.
        unsafe {
            crate::gc_engine::teardown_isolate_gc(&mut self.gc);
        }
        let self_ptr = self as *mut IsolateContext;
        CURRENT_ISOLATE.with(|cell| {
            if cell.get() == self_ptr {
                cell.set(ptr::null_mut());
            }
        });
        for alloc_rec in self.owned_allocs.drain(..) {
            // SAFETY: Each `OwnedAlloc` was allocated via `std::alloc::alloc(layout)` with
            // `layout.size() > 0` and has not been freed yet.
            unsafe {
                dealloc(alloc_rec.ptr.as_ptr(), alloc_rec.layout);
            }
        }
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        crate::gc_engine::release_os_malloc_pressure();
    }
}

#[inline(always)]
pub(crate) fn current_isolate_ptr() -> *mut IsolateContext {
    CURRENT_ISOLATE.with(|cell| cell.get())
}

#[inline(always)]
pub(crate) fn current_isolate_owner_id() -> u64 {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        0
    } else {
        // SAFETY: `ctx` is uniquely entered on the current OS thread via `IsolateScopeGuard`.
        unsafe { (*ctx).owner_id }
    }
}

#[inline(always)]
pub(crate) unsafe fn current_isolate_gc_ptr() -> Option<*mut crate::gc_engine::IsolateGcState> {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        None
    } else {
        // SAFETY: `ctx` points to this thread's active `IsolateContext`; `gc_ptr` mirrors
        // `&raw mut *ctx.gc` initialized in `IsolateContext::new()`.
        Some(unsafe { (*ctx).gc_ptr })
    }
}

#[inline(always)]
pub(crate) unsafe fn current_isolate_jit_ptr() -> Option<*mut crate::jit::IsolateJitState> {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        None
    } else {
        // SAFETY: `ctx` points to this thread's active `IsolateContext`; callers keep borrows short
        // and never hold `&mut IsolateJitState` across re-entrant Lisp/JIT/GC callbacks.
        Some(unsafe { &raw mut *(*ctx).jit })
    }
}

#[inline(always)]
pub fn is_isolate_active() -> bool {
    !current_isolate_ptr().is_null()
}

#[inline]
pub fn with_current_isolate<R>(f: impl FnOnce(&mut IsolateContext) -> R) -> Option<R> {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        None
    } else {
        // SAFETY: `ctx` was bound by a live `IsolateScopeGuard` on this thread.
        Some(unsafe { f(&mut *ctx) })
    }
}

#[inline(always)]
pub(crate) fn get_or_alloc_for_current_isolate(
    static_ptr: *const u8,
    size: usize,
    align: usize,
) -> *mut u8 {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        return static_ptr as *mut u8;
    }
    // SAFETY: `ctx` is uniquely entered on the current thread and heap-pinned in `Box<IsolateContext>`.
    // All inline slots (`inline_hot.*`), `hot_lispsym`, and `hot_buffer_defaults` are registered in
    // `IsolateContext::new()` with exact static sizes, and raw field projections avoid aliasing references.
    unsafe {
        if core::ptr::eq(
            static_ptr,
            crate::thread::current_thread.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::thread::current_thread)
        {
            return (&raw mut (*ctx).inline_hot.current_thread) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::lread::lispsym_def::lispsym.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::lread::lispsym_def::lispsym)
        {
            return (*ctx).hot_lispsym;
        }
        if core::ptr::eq(
            static_ptr,
            crate::buffer::buffer_defaults.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::buffer::buffer_defaults)
        {
            return (*ctx).hot_buffer_defaults;
        }
        if core::ptr::eq(
            static_ptr,
            crate::eval::Vinternal_interpreter_environment.as_static_ptr() as *const u8,
        ) && size
            <= core::mem::size_of_val(&crate::eval::Vinternal_interpreter_environment)
        {
            return (&raw mut (*ctx).inline_hot.lexenv) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::data::symbols_with_pos_enabled.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::data::symbols_with_pos_enabled)
        {
            return (&raw mut (*ctx).inline_hot.symbols_with_pos_enabled) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::eval::max_lisp_eval_depth.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::eval::max_lisp_eval_depth)
        {
            return (&raw mut (*ctx).inline_hot.max_lisp_eval_depth) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::eval::lisp_eval_depth_reserve.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::eval::lisp_eval_depth_reserve)
        {
            return (&raw mut (*ctx).inline_hot.lisp_eval_depth_reserve) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::eval::Vquit_flag.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::eval::Vquit_flag)
        {
            return (&raw mut (*ctx).inline_hot.quit_flag) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::eval::Vinhibit_quit.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::eval::Vinhibit_quit)
        {
            return (&raw mut (*ctx).inline_hot.inhibit_quit) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::eval::debug_on_next_call.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::eval::debug_on_next_call)
        {
            return (&raw mut (*ctx).inline_hot.debug_on_next_call) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::eval::Vautoload_queue.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::eval::Vautoload_queue)
        {
            return (&raw mut (*ctx).inline_hot.autoload_queue) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::consing_until_gc.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::consing_until_gc)
        {
            return (&raw mut (*ctx).inline_hot.consing_until_gc) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::cons_cells_consed.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::cons_cells_consed)
        {
            return (&raw mut (*ctx).inline_hot.cons_cells_consed) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::cons_free_list.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::cons_free_list)
        {
            return (&raw mut (*ctx).inline_hot.cons_free_list) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::cons_block.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::cons_block)
        {
            return (&raw mut (*ctx).inline_hot.cons_block) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::cons_block_index.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::cons_block_index)
        {
            return (&raw mut (*ctx).inline_hot.cons_block_index) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::gc_in_progress.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::gc_in_progress)
        {
            return (&raw mut (*ctx).inline_hot.gc_in_progress) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::garbage_collection_inhibited.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::garbage_collection_inhibited)
        {
            return (&raw mut (*ctx).inline_hot.gc_inhibited) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::alloc::gc_cons_threshold.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::alloc::gc_cons_threshold)
        {
            return (&raw mut (*ctx).inline_hot.gc_cons_threshold) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::pdumper::dump_public.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::pdumper::dump_public)
        {
            return (&raw mut (*ctx).inline_hot.dump_public) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::lread::Vmacroexp__dynvars.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::lread::Vmacroexp__dynvars)
        {
            return (&raw mut (*ctx).inline_hot.macroexp_dynvars) as *mut u8;
        }
        if core::ptr::eq(
            static_ptr,
            crate::keyboard::pending_signals.as_static_ptr() as *const u8,
        ) && size <= core::mem::size_of_val(&crate::keyboard::pending_signals)
        {
            return (&raw mut (*ctx).inline_hot.pending_signals) as *mut u8;
        }
        (*ctx).get_or_alloc(static_ptr, size, align)
    }
}

/// Pre-register a static `VmGlobal<T>` on the current isolate (no-op when no isolate is active).
#[inline(always)]
pub fn pre_register_global<T>(global: &'static VmGlobal<T>) {
    let ctx = current_isolate_ptr();
    if !ctx.is_null() {
        // SAFETY: `ctx` points to this thread's active `IsolateContext`.
        unsafe {
            (*ctx).pre_register(global);
        }
    }
}

#[inline(always)]
pub fn resolve_global_ptr(ptr: *const u8) -> *mut u8 {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        ptr as *mut u8
    } else {
        // SAFETY: `ctx` points to this thread's active `IsolateContext`.
        unsafe { (*ctx).resolve_ptr(ptr) }
    }
}

#[inline(always)]
pub fn resolve_fwd_ptr<T>(ptr: *mut T) -> *mut T {
    if ptr.is_null() {
        return ptr;
    }
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        ptr
    } else {
        // SAFETY: `ctx` points to this thread's active `IsolateContext`.
        unsafe {
            (*ctx).resolve_fwd_ptr(
                ptr as *mut u8,
                core::mem::size_of::<T>(),
                core::mem::align_of::<T>(),
            ) as *mut T
        }
    }
}

#[inline(always)]
pub fn resolve_pdump_dst(ptr: *mut u8, len: usize) -> *mut u8 {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        ptr
    } else {
        // SAFETY: `ctx` points to this thread's active `IsolateContext`.
        unsafe { (*ctx).resolve_pdump_dst(ptr, len) }
    }
}

#[inline(always)]
pub fn resolve_if_known_global(ptr: *const u8) -> *mut u8 {
    resolve_global_ptr(ptr)
}

#[inline(always)]
pub fn isolate_to_static(ptr: *const u8) -> *const u8 {
    let ctx = current_isolate_ptr();
    if ctx.is_null() {
        ptr
    } else {
        // SAFETY: `ctx` points to this thread's active `IsolateContext`.
        unsafe { (*ctx).isolate_to_static(ptr) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CompositeGlobal {
        head: i64,
        tail: u64,
    }

    static TEST_SCALAR: VmGlobal<i64> = VmGlobal::new(11);
    static TEST_COMPOSITE: VmGlobal<CompositeGlobal> =
        VmGlobal::new(CompositeGlobal { head: 7, tail: 99 });

    #[test]
    fn isolates_keep_independent_global_copies_and_interior_pointers() {
        let mut iso_a = IsolateContext::new();
        let mut iso_b = IsolateContext::new();

        {
            // SAFETY: `iso_a` is uniquely borrowed in this test scope.
            let _guard = unsafe { IsolateScopeGuard::enter(&raw mut *iso_a) };
            assert!(is_isolate_active());
            assert_eq!(TEST_SCALAR.get(), 11);
            TEST_SCALAR.set(101);
            assert_eq!(TEST_SCALAR.get(), 101);

            pre_register_global(&TEST_COMPOSITE);
            // SAFETY: Computing interior static field address without dereferencing.
            let static_tail = unsafe { ptr::addr_of!((*TEST_COMPOSITE.as_static_ptr()).tail) as *const u8 };
            let iso_tail = resolve_global_ptr(static_tail) as *mut u64;
            assert_ne!(iso_tail as usize, static_tail as usize);
            // SAFETY: `iso_tail` points into `iso_a`'s cloned `CompositeGlobal`.
            unsafe {
                assert_eq!(*iso_tail, 99);
                *iso_tail = 777;
            }
            assert_eq!(isolate_to_static(iso_tail as *const u8), static_tail);
        }

        assert!(!is_isolate_active());
        assert_eq!(TEST_SCALAR.get(), 11);

        {
            // SAFETY: `iso_b` is uniquely borrowed in this test scope.
            let _guard = unsafe { IsolateScopeGuard::enter(&raw mut *iso_b) };
            assert_eq!(TEST_SCALAR.get(), 11);
            TEST_SCALAR.set(202);
            // SAFETY: `TEST_COMPOSITE.as_ptr()` points to `iso_b`'s cloned `CompositeGlobal`.
            unsafe {
                assert_eq!((*TEST_COMPOSITE.as_ptr()).tail, 99);
            }
        }

        // SAFETY: `iso_a` still holds its own mutated values until dropped.
        unsafe {
            let _guard = IsolateScopeGuard::enter(&raw mut *iso_a);
            assert_eq!(TEST_SCALAR.get(), 101);
            assert_eq!((*TEST_COMPOSITE.as_ptr()).tail, 777);
        }
    }

    #[test]
    fn parallel_threads_with_distinct_isolates_do_not_collide() {
        let h1 = std::thread::spawn(|| {
            let mut iso = IsolateContext::new();
            // SAFETY: `iso` belongs exclusively to this thread.
            let _guard = unsafe { IsolateScopeGuard::enter(&raw mut *iso) };
            for i in 0..5000_i64 {
                TEST_SCALAR.set(i * 2 + 1);
                assert_eq!(TEST_SCALAR.get(), i * 2 + 1);
            }
            TEST_SCALAR.get()
        });
        let h2 = std::thread::spawn(|| {
            let mut iso = IsolateContext::new();
            // SAFETY: `iso` belongs exclusively to this thread.
            let _guard = unsafe { IsolateScopeGuard::enter(&raw mut *iso) };
            for i in 0..5000_i64 {
                TEST_SCALAR.set(i * 3 + 2);
                assert_eq!(TEST_SCALAR.get(), i * 3 + 2);
            }
            TEST_SCALAR.get()
        });
        assert_eq!(h1.join().unwrap(), 4999 * 2 + 1);
        assert_eq!(h2.join().unwrap(), 4999 * 3 + 2);
        assert_eq!(TEST_SCALAR.get(), 11);
    }

    #[test]
    fn subrange_returns_interior_and_undersized_slot_panics() {
        static SUB_TEST: VmGlobal<CompositeGlobal> = VmGlobal::new(CompositeGlobal {
            head: 10,
            tail: 20,
        });
        static UNDER_TEST: VmGlobal<CompositeGlobal> = VmGlobal::new(CompositeGlobal {
            head: 30,
            tail: 40,
        });

        let mut iso = IsolateContext::new();
        // Pre-registering full CompositeGlobal allows subsequent sub-range requests cleanly.
        let full = iso.pre_register(&SUB_TEST);
        // SAFETY: Computing interior static field address without dereferencing.
        let tail_static = unsafe { ptr::addr_of!((*SUB_TEST.as_static_ptr()).tail) as *const u8 };
        let tail_iso = iso.get_or_alloc(tail_static, core::mem::size_of::<u64>(), 8);
        assert_eq!(
            tail_iso as usize,
            // SAFETY: `full` is a live pre-registered isolate `CompositeGlobal` allocation.
            unsafe { ptr::addr_of!((*full).tail) as usize }
        );

        // Simulating an undersized pdump slot at offset 0 of UNDER_TEST must panic loudly.
        let under_static = UNDER_TEST.as_static_ptr() as *mut u8;
        let _ = iso.resolve_pdump_dst(under_static, core::mem::size_of::<u64>());
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = iso.pre_register(&UNDER_TEST);
        }));
        assert!(caught.is_err(), "expected undersized slot panic");
    }

    #[test]
    fn resolve_fwd_ptr_allocates_untouched_scalar_and_resolves_composite_field() {
        static UNTOUCHED_FWD: VmGlobal<i64> = VmGlobal::new(42);
        static COMPOSITE_FWD: VmGlobal<CompositeGlobal> = VmGlobal::new(CompositeGlobal {
            head: 11,
            tail: 22,
        });

        let mut iso = IsolateContext::new();
        // SAFETY: `iso` is uniquely borrowed in this test scope.
        let _guard = unsafe { IsolateScopeGuard::enter(&raw mut *iso) };

        pre_register_global(&COMPOSITE_FWD);

        let scalar_iso = resolve_fwd_ptr(UNTOUCHED_FWD.as_static_mut_ptr());
        assert_ne!(
            scalar_iso as usize,
            UNTOUCHED_FWD.as_static_mut_ptr() as usize
        );
        // SAFETY: `scalar_iso` points into this isolate's cloned `i64` slot.
        unsafe {
            assert_eq!(*scalar_iso, 42);
            *scalar_iso = 99;
        }
        assert_eq!(UNTOUCHED_FWD.get(), 99);
        let scalar_iso_idempotent = resolve_fwd_ptr(UNTOUCHED_FWD.as_mut_ptr());
        assert_eq!(scalar_iso_idempotent, scalar_iso);
        assert_eq!(
            isolate_to_static(scalar_iso_idempotent as *const u8),
            UNTOUCHED_FWD.as_static_ptr() as *const u8
        );

        // SAFETY: Computing interior static field address without dereferencing.
        let tail_static = unsafe { ptr::addr_of_mut!((*COMPOSITE_FWD.as_static_mut_ptr()).tail) };
        let tail_iso = resolve_fwd_ptr(tail_static);
        assert_ne!(tail_iso as usize, tail_static as usize);
        // SAFETY: `tail_iso` points to the interior field inside `COMPOSITE_FWD`'s isolate copy.
        unsafe {
            assert_eq!(*tail_iso, 22);
            *tail_iso = 88;
            assert_eq!((*COMPOSITE_FWD.as_ptr()).tail, 88);
        }
    }

    #[test]
    fn zst_global_does_not_poison_adjacent_nonzero_slot() {
        static ZST_ADJACENT_TEST: VmGlobal<i64> = VmGlobal::new(12345);

        let mut iso = IsolateContext::new();
        let addr = ZST_ADJACENT_TEST.as_static_ptr() as *const u8;
        let zst_ptr = iso.get_or_alloc(addr, 0, 1);
        assert!(!zst_ptr.is_null());

        let iso_ptr = iso.pre_register(&ZST_ADJACENT_TEST);
        // SAFETY: `iso_ptr` is a freshly cloned per-isolate `i64` buffer.
        unsafe {
            assert_eq!(*iso_ptr, 12345);
            *iso_ptr = 67890;
        }
        assert_eq!(ZST_ADJACENT_TEST.get(), 12345);
        assert_eq!(iso.resolve_ptr(addr) as *mut i64, iso_ptr);
    }

    #[test]
    fn fast_cache_hit_eviction_and_undersized_check() {
        static CACHE_ARRAY: VmGlobal<[u64; FAST_CACHE_LEN + 2]> =
            VmGlobal::new([0u64; FAST_CACHE_LEN + 2]);
        static CACHE_UNDER: VmGlobal<CompositeGlobal> = VmGlobal::new(CompositeGlobal {
            head: 1,
            tail: 2,
        });

        let mut iso = IsolateContext::new();
        // Direct-mapped hit and collision/eviction refill across matching `fast_hash` indices.
        let mut ptrs = Vec::new();
        for i in [0usize, 1, FAST_CACHE_LEN] {
            // SAFETY: Computing element pointer within static array bounds.
            let elem_static =
                unsafe { (CACHE_ARRAY.as_static_ptr() as *const u64).add(i) as *const u8 };
            let p1 = iso.get_or_alloc(elem_static, 8, 8);
            let p2 = iso.get_or_alloc(elem_static, 8, 8);
            assert_eq!(p1, p2);
            ptrs.push((elem_static, p1));
        }
        for (elem_static, p1) in ptrs {
            assert_eq!(iso.get_or_alloc(elem_static, 8, 8), p1);
        }

        // Smaller cached lookup must still panic loudly if a larger size is later requested.
        let under_static = CACHE_UNDER.as_static_ptr() as *const u8;
        let _ = iso.get_or_alloc(under_static, 8, 8);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = iso.get_or_alloc(under_static, core::mem::size_of::<CompositeGlobal>(), 8);
        }));
        assert!(caught.is_err(), "expected undersized cached lookup panic");
    }

    #[test]
    fn hot_globals_match_pre_register_and_stay_isolated() {
        let mut iso_a = IsolateContext::new();
        let mut iso_b = IsolateContext::new();

        {
            // SAFETY: `iso_a` is uniquely owned by this test and stays pinned for the scope of `_guard`.
            let _guard = unsafe { IsolateScopeGuard::enter(&raw mut *iso_a) };
            let lex_a = (&raw const iso_a.inline_hot.lexenv) as *mut u8;
            let swp_a = (&raw const iso_a.inline_hot.symbols_with_pos_enabled) as *mut u8;
            let cug_a = (&raw const iso_a.inline_hot.consing_until_gc) as *mut u8;
            assert_eq!(
                crate::eval::Vinternal_interpreter_environment.as_mut_ptr() as *mut u8,
                lex_a
            );
            assert_eq!(
                crate::data::symbols_with_pos_enabled.as_mut_ptr() as *mut u8,
                swp_a
            );
            assert_eq!(
                crate::alloc::consing_until_gc.as_mut_ptr() as *mut u8,
                cug_a
            );
            assert_eq!(
                crate::alloc::cons_cells_consed.as_mut_ptr() as *mut u8,
                (&raw const iso_a.inline_hot.cons_cells_consed) as *mut u8
            );
            assert_eq!(
                crate::alloc::cons_free_list.as_mut_ptr() as *mut u8,
                (&raw const iso_a.inline_hot.cons_free_list) as *mut u8
            );
            assert_eq!(
                crate::alloc::cons_block.as_mut_ptr() as *mut u8,
                (&raw const iso_a.inline_hot.cons_block) as *mut u8
            );
            assert_eq!(
                crate::alloc::cons_block_index.as_mut_ptr() as *mut u8,
                (&raw const iso_a.inline_hot.cons_block_index) as *mut u8
            );
            assert_eq!(
                crate::alloc::cons_block_index.get(),
                crate::alloc::CONS_BLOCK_SIZE as core::ffi::c_int
            );
            assert_eq!(
                crate::pdumper::dump_public.as_mut_ptr() as *mut u8,
                (&raw const iso_a.inline_hot.dump_public) as *mut u8
            );
            assert_eq!(
                crate::lread::Vmacroexp__dynvars.as_mut_ptr() as *mut u8,
                (&raw const iso_a.inline_hot.macroexp_dynvars) as *mut u8
            );
            assert_ne!(
                lex_a,
                crate::eval::Vinternal_interpreter_environment.as_static_ptr() as *mut u8
            );
            let static_lex =
                crate::eval::Vinternal_interpreter_environment.as_static_ptr() as *const u8;
            assert_eq!(resolve_global_ptr(static_lex), lex_a);
            assert_eq!(isolate_to_static(lex_a), static_lex);
            assert_eq!(
                resolve_fwd_ptr(static_lex as *mut u8),
                lex_a,
                "static lexenv forwarding pointer must map to inline_hot.lexenv"
            );
            assert_eq!(
                resolve_fwd_ptr(lex_a),
                lex_a,
                "already-isolated lexenv forwarding pointer must be idempotent"
            );
            assert_eq!(
                crate::buffer::buffer_defaults.as_mut_ptr() as *mut u8,
                iso_a.hot_buffer_defaults
            );
            let qt = crate::common::Qt();
            assert_eq!(crate::common::Qnil(), ptr::null_mut());
            assert_eq!(
                qt,
                // SAFETY: `hot_lispsym` allocates the full `lispsym` array so slot index 1 (`Qt`) is in bounds.
                crate::common::make_lisp_symbol_internal(unsafe {
                    (iso_a.hot_lispsym as *mut crate::common::Lisp_Symbol).add(1)
                })
            );
            assert_eq!(
                crate::common::XBARE_SYMBOL(qt) as usize,
                iso_a.hot_lispsym as usize + core::mem::size_of::<crate::common::Lisp_Symbol>()
            );
            crate::eval::max_lisp_eval_depth.set(4242);
            assert_eq!(crate::eval::max_lisp_eval_depth.get(), 4242);
        }

        {
            // SAFETY: `iso_b` is uniquely owned by this test and stays pinned for the scope of `_guard`.
            let _guard = unsafe { IsolateScopeGuard::enter(&raw mut *iso_b) };
            assert_ne!(
                (&raw const iso_a.inline_hot.lexenv) as usize,
                (&raw const iso_b.inline_hot.lexenv) as usize
            );
            assert_ne!(iso_a.hot_lispsym, iso_b.hot_lispsym);
            assert_ne!(crate::eval::max_lisp_eval_depth.get(), 4242);
        }
    }
}
