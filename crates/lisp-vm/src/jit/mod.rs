//! Pure-Rust Cranelift Tier 1 JIT + Tier 2 AOT execution engine (`C16`).
//!
//! Retires `libgccjit` completely while preserving 100% Emacs bytecode, `specpdl`,
//! `NonLocalExit`, and GC safepoint invariants.

#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]

#[cfg(feature = "cranelift_jit")]
pub mod compiler;
#[cfg(feature = "cranelift_jit")]
pub mod mem;
#[cfg(feature = "cranelift_jit")]
pub mod runtime;

use core::ffi::c_void;
use core::sync::atomic::{AtomicU8, Ordering};
#[cfg(feature = "cranelift_jit")]
use std::time::{Duration, Instant};

use crate::common::*;
use crate::gc_engine::FxPtrSet;

#[cfg(feature = "cranelift_jit")]
pub use runtime::JitEntryFn;

/// OSR execution exit state returned by [`try_execute_osr`].
pub enum OsrExit {
    Return(Lisp_Object),
    Continue { next_pc: usize, new_depth: usize },
}

/// Metadata published into [`runtime::JitCallSiteIc`] upon monomorphic lexical IC resolution.
#[cfg(feature = "cranelift_jit")]
pub(crate) struct IcCompileMeta {
    pub full_entry: *const u8,
    pub leaf_entry: *const u8,
    pub call_ics_ptr: *mut runtime::JitCallSiteIc,
    pub vectorp: *const u64,
    pub max_stack: usize,
    pub leaf_shape: u8,
    pub leaf_param: i64,
}

#[cfg(feature = "cranelift_jit")]
pub(crate) enum IcCompileLookup {
    Pending,
    Rejected,
    Compiled(IcCompileMeta),
}

pub(crate) const BC_LEAF_NONE: u8 = 0;
pub(crate) const BC_LEAF_IDENTITY: u8 = 1;
pub(crate) const BC_LEAF_ADD_IMM: u8 = 2;
pub(crate) const BC_LEAF_ADD_CONST_SLOT: u8 = 3;
pub(crate) const BC_LEAF_SUB_CONST_SLOT: u8 = 4;
pub(crate) const BC_LEAF_MUL_CONST_SLOT: u8 = 5;

/// Direct-mapped 64-byte per-isolate closure metadata cache invalidated on `function_def_epoch` bumps.
#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub(crate) struct ClosureFastMeta {
    pub epoch: u64,
    pub fun: usize,
    pub bytestr: usize,
    pub vector: usize,
    pub bytestr_data: *const u8,
    pub vectorp: *const Lisp_Object,
    pub leaf_param: i64,
    pub template: i32,
    pub max_stack: u16,
    pub leaf_op: u8,
    pub _pad: u8,
}

const _: () = core::assert!(core::mem::size_of::<ClosureFastMeta>() == 64);

impl ClosureFastMeta {
    pub(crate) const EMPTY: Self = Self {
        epoch: 0,
        fun: 0,
        bytestr: 0,
        vector: 0,
        bytestr_data: core::ptr::null(),
        vectorp: core::ptr::null(),
        leaf_param: 0,
        template: 0,
        max_stack: 0,
        leaf_op: BC_LEAF_NONE,
        _pad: 0,
    };
}

/// Classify compact, pure lexical closures shared by bytecode dispatch and native call-site caches.
/// Constants are indexed by slot so in-place `(aset (aref f 2) ...)` updates apply live.
#[inline]
pub(crate) unsafe fn classify_bc_leaf(
    tmpl_val: isize,
    bs: Lisp_Object,
    vec: Lisp_Object,
    bs_data: *const u8,
    _vecp: *const Lisp_Object,
) -> (u8, i64) {
    if tmpl_val != 0x101 {
        return (BC_LEAF_NONE, 0);
    }
    // SAFETY: `bs` and `vec` are live bytecode unibyte string and constants vector on VM thread.
    unsafe {
        let len = SCHARS(bs) as usize;
        let vlen = ASIZE(vec) as usize;
        if len == 2 && *bs_data == 0o211 && *bs_data.add(1) == 0o207 {
            return (BC_LEAF_IDENTITY, 0);
        }
        if len == 3 && *bs_data == 0o211 && *bs_data.add(2) == 0o207 {
            let op = *bs_data.add(1);
            if op == 0o124 {
                return (BC_LEAF_ADD_IMM, 1);
            }
            if op == 0o123 {
                return (BC_LEAF_ADD_IMM, -1);
            }
            return (BC_LEAF_NONE, 0);
        }
        if len == 4 && *bs_data == 0o211 && *bs_data.add(3) == 0o207 {
            let b1 = *bs_data.add(1);
            let b2 = *bs_data.add(2);
            if b1 >= 0o300 {
                let cidx = (b1 - 0o300) as usize;
                if cidx < vlen {
                    match b2 {
                        0o134 => return (BC_LEAF_ADD_CONST_SLOT, cidx as i64),
                        0o132 => return (BC_LEAF_SUB_CONST_SLOT, cidx as i64),
                        0o137 => return (BC_LEAF_MUL_CONST_SLOT, cidx as i64),
                        _ => {}
                    }
                }
            }
        }
        (BC_LEAF_NONE, 0)
    }
}

#[cfg(feature = "cranelift_jit")]
#[cold]
fn init_env_jit_enabled(state: &AtomicU8) -> bool {
    let enabled = match std::env::var("FEMACS_JIT") {
        Ok(val) if val == "0" || val.eq_ignore_ascii_case("false") => false,
        _ => true,
    };
    state.store(if enabled { 2 } else { 1 }, Ordering::Relaxed);
    enabled
}

#[inline(always)]
fn env_jit_enabled() -> bool {
    #[cfg(not(feature = "cranelift_jit"))]
    {
        false
    }
    #[cfg(feature = "cranelift_jit")]
    {
        static ENV_STATE: AtomicU8 = AtomicU8::new(0);
        match ENV_STATE.load(Ordering::Relaxed) {
            1 => false,
            2 => true,
            _ => init_env_jit_enabled(&ENV_STATE),
        }
    }
}

const DEFAULT_HOT_THRESHOLD: u64 = 16;

fn env_threshold_override() -> Option<u64> {
    std::env::var("FEMACS_JIT_THRESHOLD")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&v| v > 0)
}

#[cfg(feature = "cranelift_jit")]
#[derive(Clone, Copy)]
enum AutomaticCompileKind {
    Call,
    Loop,
}

#[cfg(feature = "cranelift_jit")]
struct AutomaticCompileBudget {
    debt_until: Option<Instant>,
    retry: u8,
    burst: Duration,
    ratio: u32,
}

#[cfg(feature = "cranelift_jit")]
impl AutomaticCompileBudget {
    fn new(burst_ms: u64, ratio: u32) -> Self {
        Self {
            debt_until: None,
            retry: 0,
            burst: Duration::from_millis(burst_ms * u64::from(ratio)),
            ratio,
        }
    }

    fn start(&mut self) -> Option<Instant> {
        if self.retry > 0 {
            self.retry -= 1;
            return None;
        }
        let now = Instant::now();
        if self
            .debt_until
            .is_some_and(|until| until.saturating_duration_since(now) >= self.burst)
        {
            // Sample the clock infrequently while this kind of compilation is deferred.
            self.retry = 63;
            return None;
        }
        Some(now)
    }

    fn charge(&mut self, started: Instant, elapsed: Duration) {
        let debt_start = self.debt_until.unwrap_or(started).max(started);
        self.debt_until = debt_start.checked_add(elapsed.saturating_mul(self.ratio));
    }

    fn clear(&mut self) {
        self.debt_until = None;
        self.retry = 0;
    }
}

#[cfg(feature = "cranelift_jit")]
#[inline(always)]
fn mix_ptr3(a: usize, b: usize, c: usize) -> usize {
    let mut h = (a as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= (b as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= (c as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    (h ^ (h >> 27)) as usize
}

#[cfg(feature = "cranelift_jit")]
#[inline(always)]
fn mix_ptr4(a: usize, b: usize, c: usize, d: usize) -> usize {
    let mut h = (a as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= (b as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= (c as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= (d as u64).wrapping_mul(0xd6e8_feb8_6659_fd93);
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    (h ^ (h >> 27)) as usize
}

#[cfg(feature = "cranelift_jit")]
struct CompiledDispatchEntry {
    full_entry: *const u8,
    leaf_entry: *const u8,
    leaf_shape: u8,
    leaf_param: i64,
    code_len: usize,
    vectorp: *const u64,
    max_stack: usize,
    call_ics: Option<Box<[runtime::JitCallSiteIc]>>,
}

#[cfg(feature = "cranelift_jit")]
enum DispatchSlotState {
    Empty,
    Tombstone,
    Counting(u64),
    Compiled(Box<CompiledDispatchEntry>),
    Rejected,
}

#[cfg(feature = "cranelift_jit")]
struct DispatchSlot {
    bytestr_obj: Lisp_Object,
    vector_obj: Lisp_Object,
    args_template: isize,
    state: DispatchSlotState,
}

#[cfg(feature = "cranelift_jit")]
impl DispatchSlot {
    const fn empty() -> Self {
        Self {
            bytestr_obj: 0 as Lisp_Object,
            vector_obj: 0 as Lisp_Object,
            args_template: 0,
            state: DispatchSlotState::Empty,
        }
    }
}

#[cfg(feature = "cranelift_jit")]
struct JitDispatchTable {
    slots: Vec<DispatchSlot>,
    occupied: usize,
    tombstones: usize,
    compiled_count: usize,
}

#[cfg(feature = "cranelift_jit")]
impl JitDispatchTable {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            occupied: 0,
            tombstones: 0,
            compiled_count: 0,
        }
    }

    #[cold]
    fn rehash(&mut self, new_cap: usize) {
        let mut new_slots = Vec::with_capacity(new_cap);
        for _ in 0..new_cap {
            new_slots.push(DispatchSlot::empty());
        }
        let mask = new_cap - 1;
        let old_slots = core::mem::take(&mut self.slots);
        self.occupied = 0;
        self.tombstones = 0;
        self.compiled_count = 0;
        for slot in old_slots {
            match slot.state {
                DispatchSlotState::Empty | DispatchSlotState::Tombstone => continue,
                DispatchSlotState::Compiled(_) => self.compiled_count += 1,
                DispatchSlotState::Counting(_) | DispatchSlotState::Rejected => {}
            }
            let mut idx =
                mix_ptr3(slot.bytestr_obj as usize, slot.vector_obj as usize, slot.args_template as usize)
                    & mask;
            loop {
                if matches!(new_slots[idx].state, DispatchSlotState::Empty) {
                    new_slots[idx] = slot;
                    self.occupied += 1;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
        self.slots = new_slots;
    }

    fn find_slot_index(&self, bytestr_obj: Lisp_Object, vector_obj: Lisp_Object, args_template: isize) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut idx =
            mix_ptr3(bytestr_obj as usize, vector_obj as usize, args_template as usize) & mask;
        loop {
            let slot = &self.slots[idx];
            match slot.state {
                DispatchSlotState::Empty => return None,
                DispatchSlotState::Tombstone => {}
                _ => {
                    if slot.bytestr_obj == bytestr_obj
                        && slot.vector_obj == vector_obj
                        && slot.args_template == args_template
                    {
                        return Some(idx);
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn find_or_insert_index(
        &mut self,
        bytestr_obj: Lisp_Object,
        vector_obj: Lisp_Object,
        args_template: isize,
    ) -> usize {
        if self.slots.is_empty() {
            self.rehash(256);
        }
        let hash = mix_ptr3(bytestr_obj as usize, vector_obj as usize, args_template as usize);
        let mut mask = self.slots.len() - 1;
        let mut idx = hash & mask;
        let mut first_tomb: Option<usize> = None;
        loop {
            let slot = &self.slots[idx];
            match slot.state {
                DispatchSlotState::Empty => {
                    let cap = self.slots.len();
                    if first_tomb.is_none() && (self.occupied + self.tombstones + 1) * 3 >= cap * 2 {
                        let next_cap = if self.occupied * 2 >= cap { cap * 2 } else { cap };
                        self.rehash(next_cap);
                        mask = next_cap - 1;
                        idx = hash & mask;
                        continue;
                    }
                    let target = first_tomb.unwrap_or(idx);
                    if first_tomb.is_some() {
                        self.tombstones -= 1;
                    }
                    self.slots[target].bytestr_obj = bytestr_obj;
                    self.slots[target].vector_obj = vector_obj;
                    self.slots[target].args_template = args_template;
                    self.slots[target].state = DispatchSlotState::Counting(0);
                    self.occupied += 1;
                    return target;
                }
                DispatchSlotState::Tombstone => {
                    if first_tomb.is_none() {
                        first_tomb = Some(idx);
                    }
                }
                _ => {
                    if slot.bytestr_obj == bytestr_obj
                        && slot.vector_obj == vector_obj
                        && slot.args_template == args_template
                    {
                        return idx;
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn clear_all(&mut self, active_frames: u32, retired: &mut Vec<Box<[runtime::JitCallSiteIc]>>) {
        for slot in &mut self.slots {
            if let DispatchSlotState::Compiled(ref mut entry) = slot.state {
                if let Some(ics) = entry.call_ics.take() {
                    if active_frames > 0 {
                        retired.push(ics);
                    }
                }
            }
            slot.state = DispatchSlotState::Empty;
        }
        self.occupied = 0;
        self.tombstones = 0;
        self.compiled_count = 0;
    }

    fn clear_counts_and_rejected(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            if matches!(slot.state, DispatchSlotState::Counting(_) | DispatchSlotState::Rejected) {
                slot.state = DispatchSlotState::Tombstone;
                self.occupied -= 1;
                self.tombstones += 1;
            }
        }
        if self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
    }

    unsafe fn sweep_dead(
        &mut self,
        active_frames: u32,
        retired: &mut Vec<Box<[runtime::JitCallSiteIc]>>,
    ) {
        if self.slots.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            if matches!(slot.state, DispatchSlotState::Empty | DispatchSlotState::Tombstone) {
                continue;
            }
            // SAFETY: Caller invokes before `sweep_strings`/`sweep_vectors` so mark bits are valid.
            let live = unsafe {
                crate::alloc::is_jit_bytecode_and_vector_live(slot.bytestr_obj, slot.vector_obj)
            };
            if !live {
                if let DispatchSlotState::Compiled(ref mut entry) = slot.state {
                    self.compiled_count = self.compiled_count.saturating_sub(1);
                    if let Some(ics) = entry.call_ics.take() {
                        if active_frames > 0 {
                            retired.push(ics);
                        }
                    }
                }
                slot.state = DispatchSlotState::Tombstone;
                self.occupied = self.occupied.saturating_sub(1);
                self.tombstones += 1;
            }
        }
        if self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
    }

    fn evict_bytestr(
        &mut self,
        bytestr_obj: Lisp_Object,
        active_frames: u32,
        retired: &mut Vec<Box<[runtime::JitCallSiteIc]>>,
    ) -> bool {
        if self.slots.is_empty() {
            return false;
        }
        let mut evicted = false;
        for slot in &mut self.slots {
            if matches!(slot.state, DispatchSlotState::Empty | DispatchSlotState::Tombstone)
                || slot.bytestr_obj != bytestr_obj
            {
                continue;
            }
            evicted = true;
            if let DispatchSlotState::Compiled(ref mut entry) = slot.state {
                self.compiled_count = self.compiled_count.saturating_sub(1);
                if let Some(ics) = entry.call_ics.take() {
                    if active_frames > 0 {
                        retired.push(ics);
                    }
                }
            }
            slot.state = DispatchSlotState::Tombstone;
            self.occupied = self.occupied.saturating_sub(1);
            self.tombstones += 1;
        }
        if evicted && self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
        evicted
    }

    fn register_bytecode_strings(&self, strings: &mut FxPtrSet) {
        for slot in &self.slots {
            if !matches!(slot.state, DispatchSlotState::Empty | DispatchSlotState::Tombstone) {
                strings.insert(slot.bytestr_obj as usize);
            }
        }
    }
}

#[cfg(feature = "cranelift_jit")]
struct OsrCompiledEntry {
    entry: *const u8,
    code_len: usize,
    max_stack: usize,
    call_ics: Option<Box<[runtime::JitCallSiteIc]>>,
}

#[cfg(feature = "cranelift_jit")]
enum OsrSlotState {
    Empty,
    Tombstone,
    Observed,
    Compiled(OsrCompiledEntry),
    Rejected,
}

#[cfg(feature = "cranelift_jit")]
struct OsrSlot {
    bytestr_obj: Lisp_Object,
    vector_obj: Lisp_Object,
    loop_header_pc: usize,
    entry_depth: usize,
    state: OsrSlotState,
}

#[cfg(feature = "cranelift_jit")]
impl OsrSlot {
    const fn empty() -> Self {
        Self {
            bytestr_obj: 0 as Lisp_Object,
            vector_obj: 0 as Lisp_Object,
            loop_header_pc: 0,
            entry_depth: 0,
            state: OsrSlotState::Empty,
        }
    }
}

#[cfg(feature = "cranelift_jit")]
struct OsrDispatchTable {
    slots: Vec<OsrSlot>,
    occupied: usize,
    tombstones: usize,
}

#[cfg(feature = "cranelift_jit")]
impl OsrDispatchTable {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            occupied: 0,
            tombstones: 0,
        }
    }

    fn ensure_capacity(&mut self) {
        if self.slots.is_empty() {
            let cap = 128;
            self.slots.reserve_exact(cap);
            for _ in 0..cap {
                self.slots.push(OsrSlot::empty());
            }
            return;
        }
        let cap = self.slots.len();
        if (self.occupied + self.tombstones + 1) * 3 >= cap * 2 {
            let next_cap = if self.occupied * 2 >= cap { cap * 2 } else { cap };
            self.rehash(next_cap);
        }
    }

    fn rehash(&mut self, new_cap: usize) {
        let mut new_slots = Vec::with_capacity(new_cap);
        for _ in 0..new_cap {
            new_slots.push(OsrSlot::empty());
        }
        let mask = new_cap - 1;
        let old_slots = core::mem::take(&mut self.slots);
        self.occupied = 0;
        self.tombstones = 0;
        for mut slot in old_slots {
            if matches!(slot.state, OsrSlotState::Empty | OsrSlotState::Tombstone) {
                continue;
            }
            let mut idx = mix_ptr4(
                slot.bytestr_obj as usize,
                slot.vector_obj as usize,
                slot.loop_header_pc,
                slot.entry_depth,
            ) & mask;
            loop {
                if matches!(new_slots[idx].state, OsrSlotState::Empty) {
                    new_slots[idx] = core::mem::replace(&mut slot, OsrSlot::empty());
                    self.occupied += 1;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
        self.slots = new_slots;
    }

    fn find_slot_index(
        &self,
        bytestr_obj: Lisp_Object,
        vector_obj: Lisp_Object,
        loop_header_pc: usize,
        entry_depth: usize,
    ) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut idx = mix_ptr4(
            bytestr_obj as usize,
            vector_obj as usize,
            loop_header_pc,
            entry_depth,
        ) & mask;
        loop {
            let slot = &self.slots[idx];
            match slot.state {
                OsrSlotState::Empty => return None,
                OsrSlotState::Tombstone => {}
                _ => {
                    if slot.bytestr_obj == bytestr_obj
                        && slot.vector_obj == vector_obj
                        && slot.loop_header_pc == loop_header_pc
                        && slot.entry_depth == entry_depth
                    {
                        return Some(idx);
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn insert_state(
        &mut self,
        bytestr_obj: Lisp_Object,
        vector_obj: Lisp_Object,
        loop_header_pc: usize,
        entry_depth: usize,
        state: OsrSlotState,
    ) {
        self.ensure_capacity();
        let mask = self.slots.len() - 1;
        let mut idx = mix_ptr4(
            bytestr_obj as usize,
            vector_obj as usize,
            loop_header_pc,
            entry_depth,
        ) & mask;
        let mut first_tomb: Option<usize> = None;
        loop {
            let slot = &self.slots[idx];
            match slot.state {
                OsrSlotState::Empty => {
                    let target = first_tomb.unwrap_or(idx);
                    if first_tomb.is_some() {
                        self.tombstones -= 1;
                    }
                    self.slots[target] = OsrSlot {
                        bytestr_obj,
                        vector_obj,
                        loop_header_pc,
                        entry_depth,
                        state,
                    };
                    self.occupied += 1;
                    return;
                }
                OsrSlotState::Tombstone => {
                    if first_tomb.is_none() {
                        first_tomb = Some(idx);
                    }
                }
                _ => {
                    if slot.bytestr_obj == bytestr_obj
                        && slot.vector_obj == vector_obj
                        && slot.loop_header_pc == loop_header_pc
                        && slot.entry_depth == entry_depth
                    {
                        self.slots[idx].state = state;
                        return;
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn clear_all(&mut self, active_frames: u32, retired: &mut Vec<Box<[runtime::JitCallSiteIc]>>) {
        for slot in &mut self.slots {
            if let OsrSlotState::Compiled(ref mut entry) = slot.state {
                if let Some(ics) = entry.call_ics.take() {
                    if active_frames > 0 {
                        retired.push(ics);
                    }
                }
            }
            slot.state = OsrSlotState::Empty;
        }
        self.occupied = 0;
        self.tombstones = 0;
    }

    fn clear_rejected(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            if matches!(slot.state, OsrSlotState::Rejected) {
                slot.state = OsrSlotState::Tombstone;
                self.occupied -= 1;
                self.tombstones += 1;
            }
        }
        if self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
    }

    unsafe fn sweep_dead(
        &mut self,
        active_frames: u32,
        retired: &mut Vec<Box<[runtime::JitCallSiteIc]>>,
    ) {
        if self.slots.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            if matches!(slot.state, OsrSlotState::Empty | OsrSlotState::Tombstone) {
                continue;
            }
            // SAFETY: Caller invokes before `sweep_strings`/`sweep_vectors` so mark bits are valid.
            let live = unsafe {
                crate::alloc::is_jit_bytecode_and_vector_live(slot.bytestr_obj, slot.vector_obj)
            };
            if !live {
                if let OsrSlotState::Compiled(ref mut entry) = slot.state {
                    if let Some(ics) = entry.call_ics.take() {
                        if active_frames > 0 {
                            retired.push(ics);
                        }
                    }
                }
                slot.state = OsrSlotState::Tombstone;
                self.occupied = self.occupied.saturating_sub(1);
                self.tombstones += 1;
            }
        }
        if self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
    }

    fn evict_bytestr(
        &mut self,
        bytestr_obj: Lisp_Object,
        active_frames: u32,
        retired: &mut Vec<Box<[runtime::JitCallSiteIc]>>,
    ) -> bool {
        if self.slots.is_empty() {
            return false;
        }
        let mut evicted = false;
        for slot in &mut self.slots {
            if matches!(slot.state, OsrSlotState::Empty | OsrSlotState::Tombstone)
                || slot.bytestr_obj != bytestr_obj
            {
                continue;
            }
            evicted = true;
            if let OsrSlotState::Compiled(ref mut entry) = slot.state {
                if let Some(ics) = entry.call_ics.take() {
                    if active_frames > 0 {
                        retired.push(ics);
                    }
                }
            }
            slot.state = OsrSlotState::Tombstone;
            self.occupied = self.occupied.saturating_sub(1);
            self.tombstones += 1;
        }
        if evicted && self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
        evicted
    }

    fn register_bytecode_strings(&self, strings: &mut FxPtrSet) {
        for slot in &self.slots {
            if !matches!(slot.state, OsrSlotState::Empty | OsrSlotState::Tombstone) {
                strings.insert(slot.bytestr_obj as usize);
            }
        }
    }
}

#[cfg(feature = "cranelift_jit")]
enum DynLeafSlotState {
    Empty,
    Tombstone,
    Compiled {
        leaf_entry: *const u8,
        leaf_shape: u8,
        leaf_param: i64,
        dyn_sym_cidx: Option<usize>,
    },
    Rejected,
}

#[cfg(feature = "cranelift_jit")]
struct DynLeafSlot {
    bytestr_obj: Lisp_Object,
    vector_obj: Lisp_Object,
    arg_sym_obj: Lisp_Object,
    state: DynLeafSlotState,
}

#[cfg(feature = "cranelift_jit")]
impl DynLeafSlot {
    const fn empty() -> Self {
        Self {
            bytestr_obj: 0 as Lisp_Object,
            vector_obj: 0 as Lisp_Object,
            arg_sym_obj: 0 as Lisp_Object,
            state: DynLeafSlotState::Empty,
        }
    }
}

#[cfg(feature = "cranelift_jit")]
struct DynLeafTable {
    slots: Vec<DynLeafSlot>,
    occupied: usize,
    tombstones: usize,
}

#[cfg(feature = "cranelift_jit")]
impl DynLeafTable {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            occupied: 0,
            tombstones: 0,
        }
    }

    fn ensure_capacity(&mut self) {
        if self.slots.is_empty() {
            let cap = 64;
            self.slots.reserve_exact(cap);
            for _ in 0..cap {
                self.slots.push(DynLeafSlot::empty());
            }
            return;
        }
        let cap = self.slots.len();
        if (self.occupied + self.tombstones + 1) * 3 >= cap * 2 {
            let next_cap = if self.occupied * 2 >= cap { cap * 2 } else { cap };
            self.rehash(next_cap);
        }
    }

    fn rehash(&mut self, new_cap: usize) {
        let mut new_slots = Vec::with_capacity(new_cap);
        for _ in 0..new_cap {
            new_slots.push(DynLeafSlot::empty());
        }
        let mask = new_cap - 1;
        let old_slots = core::mem::take(&mut self.slots);
        self.occupied = 0;
        self.tombstones = 0;
        for mut slot in old_slots {
            if matches!(slot.state, DynLeafSlotState::Empty | DynLeafSlotState::Tombstone) {
                continue;
            }
            let mut idx =
                mix_ptr3(slot.bytestr_obj as usize, slot.vector_obj as usize, slot.arg_sym_obj as usize)
                    & mask;
            loop {
                if matches!(new_slots[idx].state, DynLeafSlotState::Empty) {
                    new_slots[idx] = core::mem::replace(&mut slot, DynLeafSlot::empty());
                    self.occupied += 1;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
        self.slots = new_slots;
    }

    fn lookup(
        &self,
        bytestr_obj: Lisp_Object,
        vector_obj: Lisp_Object,
        arg_sym_obj: Lisp_Object,
    ) -> Option<Result<(*const u8, u8, i64, Option<usize>), ()>> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut idx =
            mix_ptr3(bytestr_obj as usize, vector_obj as usize, arg_sym_obj as usize) & mask;
        loop {
            let slot = &self.slots[idx];
            match slot.state {
                DynLeafSlotState::Empty => return None,
                DynLeafSlotState::Tombstone => {}
                DynLeafSlotState::Compiled {
                    leaf_entry,
                    leaf_shape,
                    leaf_param,
                    dyn_sym_cidx,
                } => {
                    if slot.bytestr_obj == bytestr_obj
                        && slot.vector_obj == vector_obj
                        && slot.arg_sym_obj == arg_sym_obj
                    {
                        return Some(Ok((leaf_entry, leaf_shape, leaf_param, dyn_sym_cidx)));
                    }
                }
                DynLeafSlotState::Rejected => {
                    if slot.bytestr_obj == bytestr_obj
                        && slot.vector_obj == vector_obj
                        && slot.arg_sym_obj == arg_sym_obj
                    {
                        return Some(Err(()));
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn insert(
        &mut self,
        bytestr_obj: Lisp_Object,
        vector_obj: Lisp_Object,
        arg_sym_obj: Lisp_Object,
        state: DynLeafSlotState,
    ) {
        self.ensure_capacity();
        let mask = self.slots.len() - 1;
        let mut idx =
            mix_ptr3(bytestr_obj as usize, vector_obj as usize, arg_sym_obj as usize) & mask;
        let mut first_tomb: Option<usize> = None;
        loop {
            let slot = &self.slots[idx];
            match slot.state {
                DynLeafSlotState::Empty => {
                    let target = first_tomb.unwrap_or(idx);
                    if first_tomb.is_some() {
                        self.tombstones -= 1;
                    }
                    self.slots[target] = DynLeafSlot {
                        bytestr_obj,
                        vector_obj,
                        arg_sym_obj,
                        state,
                    };
                    self.occupied += 1;
                    return;
                }
                DynLeafSlotState::Tombstone => {
                    if first_tomb.is_none() {
                        first_tomb = Some(idx);
                    }
                }
                _ => {
                    if slot.bytestr_obj == bytestr_obj
                        && slot.vector_obj == vector_obj
                        && slot.arg_sym_obj == arg_sym_obj
                    {
                        self.slots[idx].state = state;
                        return;
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn clear_all(&mut self) {
        self.slots.clear();
        self.occupied = 0;
        self.tombstones = 0;
    }

    fn clear_rejected(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            if matches!(slot.state, DynLeafSlotState::Rejected) {
                slot.state = DynLeafSlotState::Tombstone;
                self.occupied -= 1;
                self.tombstones += 1;
            }
        }
        if self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
    }

    unsafe fn sweep_dead(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        for slot in &mut self.slots {
            if matches!(slot.state, DynLeafSlotState::Empty | DynLeafSlotState::Tombstone) {
                continue;
            }
            // SAFETY: Caller invokes before `sweep_strings`/`sweep_vectors` so mark bits are valid.
            let live = unsafe {
                crate::alloc::is_jit_bytecode_and_vector_live(slot.bytestr_obj, slot.vector_obj)
            };
            if !live {
                slot.state = DynLeafSlotState::Tombstone;
                self.occupied = self.occupied.saturating_sub(1);
                self.tombstones += 1;
            }
        }
        if self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
    }

    fn evict_bytestr(&mut self, bytestr_obj: Lisp_Object) -> bool {
        if self.slots.is_empty() {
            return false;
        }
        let mut evicted = false;
        for slot in &mut self.slots {
            if matches!(slot.state, DynLeafSlotState::Empty | DynLeafSlotState::Tombstone)
                || slot.bytestr_obj != bytestr_obj
            {
                continue;
            }
            evicted = true;
            slot.state = DynLeafSlotState::Tombstone;
            self.occupied = self.occupied.saturating_sub(1);
            self.tombstones += 1;
        }
        if evicted && self.tombstones * 4 > self.slots.len() {
            let cap = self.slots.len();
            self.rehash(cap);
        }
        evicted
    }

    fn register_bytecode_strings(&self, strings: &mut FxPtrSet) {
        for slot in &self.slots {
            if !matches!(slot.state, DynLeafSlotState::Empty | DynLeafSlotState::Tombstone) {
                strings.insert(slot.bytestr_obj as usize);
            }
        }
    }
}

/// Per-isolate JIT state: isolated epoch, inline caches, dispatch tables, counters, and W^X slab.
pub(crate) struct IsolateJitState {
    pub(crate) function_def_epoch: u64,
    pub(crate) bytestr_mutation_epoch: u64,
    cached_bytecode_strings: FxPtrSet,
    pub(crate) enabled: bool,
    threshold_override: Option<u64>,
    #[cfg(feature = "cranelift_jit")]
    call_compile_budget: AutomaticCompileBudget,
    #[cfg(feature = "cranelift_jit")]
    loop_compile_budget: AutomaticCompileBudget,
    pub(crate) hits: u64,
    pub(crate) compiles: u64,
    pub(crate) bailouts: u64,
    pub(crate) compile_ns: u64,
    pub(crate) aot_units: u64,
    pub(crate) aot_bytes: u64,
    pub(crate) aot_compile_ns: u64,
    pub(crate) leaf_compiles: u64,
    pub(crate) leaf_hits: u64,
    pub(crate) osr_compiles: u64,
    pub(crate) osr_hits: u64,
    pub(crate) ic_misses: u64,
    pub(crate) active_jit_frames: u32,
    pub(crate) closure_meta: Box<[ClosureFastMeta; 64]>,
    #[cfg(feature = "cranelift_jit")]
    pub(crate) slab: mem::JitCodeSlab,
    #[cfg(feature = "cranelift_jit")]
    dispatch: JitDispatchTable,
    #[cfg(feature = "cranelift_jit")]
    osr_table: OsrDispatchTable,
    #[cfg(feature = "cranelift_jit")]
    dyn_leaf_table: DynLeafTable,
    #[cfg(feature = "cranelift_jit")]
    retired_call_ics: Vec<Box<[runtime::JitCallSiteIc]>>,
}

// SAFETY: All `JitCodeSlab` executable pointers and caches belong exclusively to this isolate;
// an `IsolateContext` is entered on at most one OS thread at a time via `IsolateScopeGuard`.
unsafe impl Send for IsolateJitState {}

impl Default for IsolateJitState {
    fn default() -> Self {
        Self::new()
    }
}

impl IsolateJitState {
    pub(crate) fn new() -> Self {
        Self {
            function_def_epoch: 1,
            bytestr_mutation_epoch: 1,
            cached_bytecode_strings: FxPtrSet::new(),
            enabled: env_jit_enabled(),
            threshold_override: env_threshold_override(),
            #[cfg(feature = "cranelift_jit")]
            call_compile_budget: AutomaticCompileBudget::new(10, 40),
            #[cfg(feature = "cranelift_jit")]
            loop_compile_budget: AutomaticCompileBudget::new(4, 128),
            hits: 0,
            compiles: 0,
            bailouts: 0,
            compile_ns: 0,
            aot_units: 0,
            aot_bytes: 0,
            aot_compile_ns: 0,
            leaf_compiles: 0,
            leaf_hits: 0,
            osr_compiles: 0,
            osr_hits: 0,
            ic_misses: 0,
            active_jit_frames: 0,
            closure_meta: Box::new([ClosureFastMeta::EMPTY; 64]),
            #[cfg(feature = "cranelift_jit")]
            slab: mem::JitCodeSlab::new(),
            #[cfg(feature = "cranelift_jit")]
            dispatch: JitDispatchTable::new(),
            #[cfg(feature = "cranelift_jit")]
            osr_table: OsrDispatchTable::new(),
            #[cfg(feature = "cranelift_jit")]
            dyn_leaf_table: DynLeafTable::new(),
            #[cfg(feature = "cranelift_jit")]
            retired_call_ics: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn register_bytecode_string(&mut self, bytestr: Lisp_Object) {
        self.cached_bytecode_strings.insert(bytestr as usize);
    }

    #[cfg(feature = "cranelift_jit")]
    fn automatic_compile_budget(&mut self, kind: AutomaticCompileKind) -> &mut AutomaticCompileBudget {
        match kind {
            AutomaticCompileKind::Call => &mut self.call_compile_budget,
            AutomaticCompileKind::Loop => &mut self.loop_compile_budget,
        }
    }

    #[cfg(feature = "cranelift_jit")]
    fn start_automatic_compile(&mut self, kind: AutomaticCompileKind) -> Option<Instant> {
        if self.threshold_override.is_some() {
            return Some(Instant::now());
        }
        self.automatic_compile_budget(kind).start()
    }

    #[cfg(feature = "cranelift_jit")]
    fn record_automatic_compile(&mut self, kind: AutomaticCompileKind, started: Instant, elapsed: Duration) {
        self.compile_ns = self.compile_ns.saturating_add(elapsed.as_nanos() as u64);
        if self.threshold_override.is_none() {
            self.automatic_compile_budget(kind).charge(started, elapsed);
        }
    }

    /// Idempotently tear down compiled caches, ICs, and mapped executable W^X slabs.
    pub(crate) fn teardown(&mut self) {
        self.closure_meta.fill(ClosureFastMeta::EMPTY);
        self.cached_bytecode_strings.clear();
        self.function_def_epoch = self.function_def_epoch.saturating_add(1);
        self.bytestr_mutation_epoch = self.bytestr_mutation_epoch.wrapping_add(1);
        #[cfg(feature = "cranelift_jit")]
        {
            self.dispatch.clear_all(self.active_jit_frames, &mut self.retired_call_ics);
            self.osr_table.clear_all(self.active_jit_frames, &mut self.retired_call_ics);
            self.dyn_leaf_table.clear_all();
            self.call_compile_budget.clear();
            self.loop_compile_budget.clear();
            if self.active_jit_frames == 0 {
                self.retired_call_ics.clear();
            }
            self.slab.clear();
        }
    }
}

impl Drop for IsolateJitState {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// Start the host's execution budget after its VM has bootstrapped from Lisp.
///
/// # Safety
/// The caller owns the active headless VM and has finished invoking bootstrap
/// Lisp. No other borrow of its JIT state may be live.
#[cfg(feature = "cranelift_jit")]
pub(crate) unsafe fn finish_headless_cold_bootstrap() {
    #[cfg(feature = "isolate_vm")]
    // SAFETY: The host's isolate is entered for the duration of bootstrap.
    let jit = unsafe { crate::sys::isolate::current_isolate_jit_ptr() };
    #[cfg(not(feature = "isolate_vm"))]
    let jit = core::ptr::NonNull::new(GLOBAL_JIT.load(Ordering::Acquire))
        .map(core::ptr::NonNull::as_ptr);
    if let Some(jit) = jit {
        // SAFETY: The caller has exclusive access to the active VM; these writes
        // do not run Lisp or invalidate any compiled code or telemetry.
        unsafe {
            (*jit).call_compile_budget.clear();
            (*jit).loop_compile_budget.clear();
        }
    }
}

#[cfg(feature = "isolate_vm")]
#[cold]
#[inline(never)]
unsafe fn fallback_jit_ptr() -> *mut IsolateJitState {
    std::thread_local! {
        static FALLBACK_JIT: core::cell::UnsafeCell<Option<Box<IsolateJitState>>> =
            const { core::cell::UnsafeCell::new(None) };
    }
    FALLBACK_JIT.with(|cell| {
        // SAFETY: Thread-local fallback JIT box is accessed only on the owning thread; no re-entrant mutable alias is held across this initializer.
        unsafe {
            let opt = &mut *cell.get();
            let boxed = opt.get_or_insert_with(|| Box::new(IsolateJitState::new()));
            &raw mut **boxed
        }
    })
}

#[cfg(feature = "isolate_vm")]
#[inline(always)]
pub(crate) unsafe fn current_jit_ptr() -> *mut IsolateJitState {
    // SAFETY: Fast path reads active `IsolateContext.jit`; falls back to TLS box when unit tests
    // invoke helpers without an active `IsolateScopeGuard`.
    if let Some(ptr) = unsafe { crate::sys::isolate::current_isolate_jit_ptr() } {
        return ptr;
    }
    // SAFETY: Fallback helper initializes and returns the thread-local JIT box.
    unsafe { fallback_jit_ptr() }
}

#[cfg(not(feature = "isolate_vm"))]
static GLOBAL_JIT: core::sync::atomic::AtomicPtr<IsolateJitState> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

#[cfg(not(feature = "isolate_vm"))]
#[inline(always)]
pub(crate) unsafe fn current_jit_ptr() -> *mut IsolateJitState {
    let ptr = GLOBAL_JIT.load(Ordering::Acquire);
    if !ptr.is_null() {
        return ptr;
    }
    let fresh = Box::into_raw(Box::new(IsolateJitState::new()));
    match GLOBAL_JIT.compare_exchange(
        core::ptr::null_mut(),
        fresh,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => fresh,
        Err(existing) => {
            // SAFETY: Lost CAS race; `fresh` has not been published to any caller yet.
            unsafe { drop(Box::from_raw(fresh)) };
            existing
        }
    }
}

/// Idempotently tear down the active isolate's JIT code slabs and inline caches.
pub(crate) unsafe fn teardown_current_isolate_jit() {
    // SAFETY: Caller is tearing down the current isolate before pdump unmapping.
    unsafe {
        (*current_jit_ptr()).teardown();
    }
}

#[cold]
#[inline(never)]
unsafe fn invalidate_mutated_bytestr(jit: &mut IsolateJitState, str_obj: Lisp_Object) {
    let target = str_obj as usize;
    for cm in jit.closure_meta.iter_mut() {
        if cm.fun != 0 && cm.bytestr == target {
            *cm = ClosureFastMeta::EMPTY;
        }
    }
    #[cfg(feature = "cranelift_jit")]
    {
        jit.dispatch
            .evict_bytestr(str_obj, jit.active_jit_frames, &mut jit.retired_call_ics);
        jit.osr_table
            .evict_bytestr(str_obj, jit.active_jit_frames, &mut jit.retired_call_ics);
        jit.dyn_leaf_table.evict_bytestr(str_obj);
    }
    // A registered bytecode string may be used only by an inline cache.
    jit.function_def_epoch = jit.function_def_epoch.wrapping_add(1);
    jit.bytestr_mutation_epoch = jit.bytestr_mutation_epoch.wrapping_add(1);
}

/// Invalidate bytecode caches when a registered code string is mutated.
#[inline(always)]
pub(crate) fn on_string_mutated(str_obj: Lisp_Object) {
    // SAFETY: Short-scoped atomic/TLS pointer probe returning `None` before isolate/JIT init.
    #[cfg(feature = "isolate_vm")]
    let ptr_opt = unsafe { crate::sys::isolate::current_isolate_jit_ptr() };
    #[cfg(not(feature = "isolate_vm"))]
    let ptr_opt = {
        let p = GLOBAL_JIT.load(Ordering::Relaxed);
        if p.is_null() { None } else { Some(p) }
    };
    let Some(ptr) = ptr_opt else {
        return;
    };
    // SAFETY: Non-null active isolate `IsolateJitState` on the VM thread; short-scoped access.
    unsafe {
        if (*ptr).cached_bytecode_strings.contains(str_obj as usize) {
            invalidate_mutated_bytestr(&mut *ptr, str_obj);
        }
    }
}

/// Bump epoch and evict unmarked JIT/OSR/leaf entries before GC sweep frees dead Lisp objects.
pub(crate) unsafe fn on_gc_before_sweep() {
    // SAFETY: Invoked at start of Major/Full GC sweep on active VM thread after marking finishes.
    unsafe {
        let jit = &mut *current_jit_ptr();
        jit.function_def_epoch = jit.function_def_epoch.wrapping_add(1);
        jit.closure_meta.fill(ClosureFastMeta::EMPTY);
        jit.cached_bytecode_strings.clear();
        #[cfg(feature = "cranelift_jit")]
        {
            if jit.active_jit_frames == 0 {
                jit.retired_call_ics.clear();
            }
            jit.dispatch.sweep_dead(jit.active_jit_frames, &mut jit.retired_call_ics);
            jit.osr_table.sweep_dead(jit.active_jit_frames, &mut jit.retired_call_ics);
            jit.dyn_leaf_table.sweep_dead();
            jit.dispatch.register_bytecode_strings(&mut jit.cached_bytecode_strings);
            jit.osr_table.register_bytecode_strings(&mut jit.cached_bytecode_strings);
            jit.dyn_leaf_table.register_bytecode_strings(&mut jit.cached_bytecode_strings);
        }
    }
}

#[cfg(feature = "cranelift_jit")]
#[inline(always)]
pub(crate) fn enter_active_jit_frame() {
    // SAFETY: Invoked on active VM thread; tracks active JIT/OSR frame nesting for IC deferral.
    unsafe {
        let jit = &mut *current_jit_ptr();
        jit.active_jit_frames = jit.active_jit_frames.saturating_add(1);
    }
}

#[cfg(feature = "cranelift_jit")]
#[inline(always)]
pub(crate) fn leave_active_jit_frame() {
    // SAFETY: Balanced with `enter_active_jit_frame` on unwind/return via `ActiveJitFrameGuard`.
    unsafe {
        let jit = &mut *current_jit_ptr();
        jit.active_jit_frames = jit.active_jit_frames.saturating_sub(1);
        if jit.active_jit_frames == 0 && !jit.retired_call_ics.is_empty() {
            jit.retired_call_ics.clear();
        }
    }
}

#[cfg(feature = "cranelift_jit")]
#[inline(always)]
pub(crate) fn record_ic_miss() {
    // SAFETY: Mutates active isolate telemetry counter on active VM thread.
    unsafe {
        (*current_jit_ptr()).ic_misses = (*current_jit_ptr()).ic_misses.saturating_add(1);
    }
}

#[cfg(feature = "cranelift_jit")]
#[inline(always)]
pub(crate) fn record_leaf_hit() {
    // SAFETY: Mutates active isolate telemetry counter on active VM thread.
    unsafe {
        let jit = &mut *current_jit_ptr();
        jit.hits = jit.hits.saturating_add(1);
        jit.leaf_hits = jit.leaf_hits.saturating_add(1);
    }
}

#[cfg(feature = "cranelift_jit")]
#[inline(always)]
pub(crate) fn record_jit_hit() {
    // SAFETY: Mutates active isolate telemetry counter on active VM thread.
    unsafe {
        let jit = &mut *current_jit_ptr();
        jit.hits = jit.hits.saturating_add(1);
    }
}

/// Bump the active isolate's monotonic function definition epoch (`O(1)` IC invalidation).
#[inline(always)]
pub fn bump_function_def_epoch() {
    // SAFETY: Mutates only the active isolate's (or VM's) epoch counter.
    unsafe {
        let ep = &raw mut (*current_jit_ptr()).function_def_epoch;
        *ep = (*ep).wrapping_add(1);
    }
}

/// Read the active isolate's current function definition epoch.
#[inline(always)]
pub fn current_function_def_epoch() -> u64 {
    // SAFETY: Reads the active isolate's (or VM's) epoch counter without cross-isolate locking.
    unsafe { (*current_jit_ptr()).function_def_epoch }
}

/// Return a stable pointer to the active isolate's `function_def_epoch` field.
#[inline(always)]
pub(crate) fn function_def_epoch_ptr() -> *const u64 {
    // SAFETY: `IsolateJitState` lives on heap in `Box`, giving a stable field pointer.
    unsafe { &raw const (*current_jit_ptr()).function_def_epoch }
}

/// Read the active isolate's monotonic bytecode-string mutation epoch.
#[cfg(feature = "cranelift_jit")]
#[inline(always)]
pub(crate) fn current_bytestr_mutation_epoch() -> u64 {
    // SAFETY: Reads the active isolate's bytecode-string mutation epoch counter.
    unsafe { (*current_jit_ptr()).bytestr_mutation_epoch }
}

/// Return a stable pointer to the active isolate's `bytestr_mutation_epoch` field.
#[cfg(feature = "cranelift_jit")]
#[inline(always)]
pub(crate) fn bytestr_mutation_epoch_ptr() -> *const u64 {
    // SAFETY: `IsolateJitState` lives on heap in `Box`, giving a stable field pointer.
    unsafe { &raw const (*current_jit_ptr()).bytestr_mutation_epoch }
}

#[inline(always)]
pub fn is_jit_enabled() -> bool {
    #[cfg(not(feature = "cranelift_jit"))]
    {
        false
    }
    #[cfg(feature = "cranelift_jit")]
    {
        // SAFETY: Short-scoped read of the active isolate's JIT enable flag.
        env_jit_enabled() && unsafe { (*current_jit_ptr()).enabled }
    }
}

#[inline]
fn hot_threshold(jit: &IsolateJitState) -> u64 {
    jit.threshold_override.unwrap_or(DEFAULT_HOT_THRESHOLD)
}

/// Fast-path lookup & auto-Tier-1 dispatch for fixed-arity lexical bytecode closures.
///
/// Returns `Some(result)` if executed via Cranelift JIT (or `None` to stay on bytecode VM).
#[inline(always)]
pub unsafe fn try_execute_closure(
    fun: Lisp_Object,
    args_template: ptrdiff_t,
    nargs: ptrdiff_t,
    args: *mut Lisp_Object,
    sym_hint: Option<Lisp_Object>,
) -> Option<Lisp_Object> {
    if !is_jit_enabled() {
        return None;
    }
    #[cfg(not(feature = "cranelift_jit"))]
    {
        let _ = (fun, args_template, nargs, args, sym_hint);
        None
    }
    #[cfg(feature = "cranelift_jit")]
    {
        let min_args = args_template & 0x7f;
        let has_rest = (args_template & 0x80) != 0;
        let max_args = (args_template >> 8) & 0x7f;
        if has_rest || min_args != max_args || nargs != max_args {
            return None;
        }
        // SAFETY: Caller supplies a valid lexical closure `CLOSUREP(fun)` on active Lisp thread.
        // Every mutable borrow of `IsolateJitState` ends before compiling or invoking machine code.
        unsafe {
            let bytestr = AREF(fun, CLOSURE_CODE as isize);
            let vector = AREF(fun, CLOSURE_CONSTANTS as isize);

            let mut hit_full: *const u8 = core::ptr::null();
            let mut hit_leaf: *const u8 = core::ptr::null();
            let mut hit_vectorp: *const u64 = core::ptr::null();
            let mut hit_ics: *mut runtime::JitCallSiteIc = core::ptr::null_mut();
            let mut need_compile = false;

            {
                let jit = &mut *current_jit_ptr();
                let thresh = hot_threshold(jit);
                let idx = jit.dispatch.find_or_insert_index(bytestr, vector, args_template);
                match &mut jit.dispatch.slots[idx].state {
                    DispatchSlotState::Compiled(entry) => {
                        hit_full = entry.full_entry;
                        hit_leaf = entry.leaf_entry;
                        hit_vectorp = entry.vectorp;
                        hit_ics = entry
                            .call_ics
                            .as_mut()
                            .map_or(core::ptr::null_mut(), |b| b.as_mut_ptr());
                    }
                    DispatchSlotState::Rejected => return None,
                    DispatchSlotState::Counting(cnt) => {
                        let first_call = *cnt == 0;
                        *cnt = cnt.saturating_add(1);
                        need_compile = *cnt >= thresh;
                        if first_call {
                            jit.register_bytecode_string(bytestr);
                        }
                        if !need_compile {
                            return None;
                        }
                    }
                    DispatchSlotState::Empty | DispatchSlotState::Tombstone => unreachable!(),
                }
            }

            if need_compile {
                let max_stack = XFIXNAT(AREF(fun, CLOSURE_STACK_DEPTH as isize)) as usize;
                let code_len = SCHARS(bytestr) as usize;
                let code_slice = core::slice::from_raw_parts(SDATA(bytestr) as *const u8, code_len);
                let meta = compile_and_insert(
                    bytestr,
                    vector,
                    args_template,
                    code_slice,
                    max_args as usize,
                    max_stack,
                    sym_hint,
                )?;
                hit_full = meta.full_entry;
                hit_leaf = meta.leaf_entry;
                hit_vectorp = meta.vectorp;
                hit_ics = meta.call_ics_ptr;
            }

            if !hit_leaf.is_null() {
                if let Some(res) =
                    runtime::invoke_leaf_entry(hit_leaf as usize, args, nargs, hit_vectorp)
                {
                    return Some(res);
                }
            }

            (*current_jit_ptr()).hits += 1;
            let entry: JitEntryFn = core::mem::transmute(hit_full);
            Some(runtime::invoke_jit_entry(
                entry,
                fun,
                args_template,
                nargs,
                args,
                sym_hint,
                hit_ics,
            ))
        }
    }
}

/// Retrieve an IC target after normal bytecode entry has promoted it to Tier 1.
#[cfg(feature = "cranelift_jit")]
pub(crate) unsafe fn lookup_compiled_for_ic(
    fun: Lisp_Object,
    args_template: ptrdiff_t,
) -> IcCompileLookup {
    if !is_jit_enabled() {
        return IcCompileLookup::Pending;
    }
    // SAFETY: Caller supplies a live fixed-arity lexical `CLOSUREP(fun)` on active Lisp thread.
    unsafe {
        let bytestr = AREF(fun, CLOSURE_CODE as isize);
        let vector = AREF(fun, CLOSURE_CONSTANTS as isize);
        let jit = &mut *current_jit_ptr();
        let Some(idx) = jit.dispatch.find_slot_index(bytestr, vector, args_template) else {
            return IcCompileLookup::Pending;
        };
        let entry = match &mut jit.dispatch.slots[idx].state {
            DispatchSlotState::Compiled(entry) => entry,
            DispatchSlotState::Rejected => return IcCompileLookup::Rejected,
            _ => return IcCompileLookup::Pending,
        };
        IcCompileLookup::Compiled(IcCompileMeta {
            full_entry: entry.full_entry,
            leaf_entry: entry.leaf_entry,
            call_ics_ptr: entry
                .call_ics
                .as_mut()
                .map_or(core::ptr::null_mut(), |b| b.as_mut_ptr()),
            vectorp: entry.vectorp,
            max_stack: entry.max_stack,
            leaf_shape: entry.leaf_shape,
            leaf_param: entry.leaf_param,
        })
    }
}

/// Compile or retrieve a 1-arg dynamic-binding bytecode closure leaf entry for `IC_KIND_DYN_LEAF`.
#[cfg(feature = "cranelift_jit")]
pub(crate) unsafe fn lookup_or_compile_dyn_leaf_for_ic(
    fun: Lisp_Object,
    arg_sym: Lisp_Object,
) -> Option<(*const u8, u8, i64, Option<usize>)> {
    if !is_jit_enabled() {
        return None;
    }
    // SAFETY: Caller verified 1-arg dynamic closure with bytecode `STRINGP(CLOSURE_CODE)` on VM thread.
    unsafe {
        let bytestr = AREF(fun, CLOSURE_CODE as isize);
        let vector = AREF(fun, CLOSURE_CONSTANTS as isize);
        {
            let jit = &*current_jit_ptr();
            if let Some(cached) = jit.dyn_leaf_table.lookup(bytestr, vector, arg_sym) {
                return cached.ok();
            }
        }
        let t0 = (&mut *current_jit_ptr()).start_automatic_compile(AutomaticCompileKind::Call)?;
        let max_stack = XFIXNAT(AREF(fun, CLOSURE_STACK_DEPTH as isize)) as usize;
        let code_len = SCHARS(bytestr) as usize;
        let code_slice = core::slice::from_raw_parts(SDATA(bytestr) as *const u8, code_len);
        let const_len = ASIZE(vector) as usize;
        let ptr = fam_base(core::ptr::addr_of_mut!((*XVECTOR(vector)).contents)) as *const u64;
        let constants_raw = core::slice::from_raw_parts(ptr, const_len).to_vec();
        let res = compiler::compile_leaf_fast_entry(
            code_slice,
            const_len,
            &constants_raw,
            1,
            max_stack,
            Qt() as u64,
            Some(arg_sym as u64),
        );
        let elapsed = t0.elapsed();
        let jit = &mut *current_jit_ptr();
        jit.record_automatic_compile(AutomaticCompileKind::Call, t0, elapsed);
        jit.register_bytecode_string(bytestr);
        match res {
            Ok(Some((leaf_code, leaf_shape, leaf_param, dyn_sym_cidx))) => {
                match jit.slab.allocate(&leaf_code) {
                    Ok(leaf_ptr) => {
                        jit.compiles += 1;
                        jit.leaf_compiles += 1;
                        jit.dyn_leaf_table.insert(
                            bytestr,
                            vector,
                            arg_sym,
                            DynLeafSlotState::Compiled {
                                leaf_entry: leaf_ptr,
                                leaf_shape,
                                leaf_param,
                                dyn_sym_cidx,
                            },
                        );
                        Some((leaf_ptr, leaf_shape, leaf_param, dyn_sym_cidx))
                    }
                    Err(_) => {
                        jit.bailouts += 1;
                        jit.dyn_leaf_table
                            .insert(bytestr, vector, arg_sym, DynLeafSlotState::Rejected);
                        None
                    }
                }
            }
            Ok(None) | Err(_) => {
                jit.dyn_leaf_table
                    .insert(bytestr, vector, arg_sym, DynLeafSlotState::Rejected);
                None
            }
        }
    }
}

/// On-Stack Replacement entry invoked from `exec_byte_code` on hot backward branches.
#[inline(always)]
pub unsafe fn try_execute_osr(
    fun: Lisp_Object,
    bytestr: Lisp_Object,
    vector: Lisp_Object,
    bytestr_data: *const u8,
    vectorp: *const Lisp_Object,
    loop_header_pc: usize,
    frame_base: *mut Lisp_Object,
    top: *mut Lisp_Object,
) -> Option<OsrExit> {
    if !is_jit_enabled() {
        return None;
    }
    #[cfg(not(feature = "cranelift_jit"))]
    {
        let _ = (
            fun,
            bytestr,
            vector,
            bytestr_data,
            vectorp,
            loop_header_pc,
            frame_base,
            top,
        );
        None
    }
    #[cfg(feature = "cranelift_jit")]
    {
        // SAFETY: Caller executes `fun` inside live `bc_frame` on active VM thread.
        unsafe {
            let depth_signed = top.offset_from(frame_base) + 1;
            if depth_signed < 0 {
                return None;
            }
            let entry_depth = depth_signed as usize;

            let mut hit_entry: *const u8 = core::ptr::null();
            let mut hit_max_stack = 0usize;
            let mut hit_ics: *mut runtime::JitCallSiteIc = core::ptr::null_mut();
            {
                let jit = &mut *current_jit_ptr();
                if let Some(idx) =
                    jit.osr_table
                        .find_slot_index(bytestr, vector, loop_header_pc, entry_depth)
                {
                    match &mut jit.osr_table.slots[idx].state {
                        OsrSlotState::Compiled(entry) => {
                            hit_entry = entry.entry;
                            hit_max_stack = entry.max_stack;
                            hit_ics = entry
                                .call_ics
                                .as_mut()
                                .map_or(core::ptr::null_mut(), |b| b.as_mut_ptr());
                        }
                        OsrSlotState::Rejected => return None,
                        OsrSlotState::Observed | OsrSlotState::Empty | OsrSlotState::Tombstone => {}
                    }
                } else if jit.threshold_override.is_none() {
                    // Require a second backedge probe for this loop. The first probe
                    // can belong to a different loop sharing the frame's quit counter.
                    jit.register_bytecode_string(bytestr);
                    jit.osr_table.insert_state(
                        bytestr,
                        vector,
                        loop_header_pc,
                        entry_depth,
                        OsrSlotState::Observed,
                    );
                    return None;
                }
            }

            if hit_entry.is_null() {
                let t0 = (&mut *current_jit_ptr()).start_automatic_compile(AutomaticCompileKind::Loop)?;
                let code_len = SCHARS(bytestr) as usize;
                let code_slice = core::slice::from_raw_parts(bytestr_data, code_len);
                let const_len = ASIZE(vector) as usize;
                let constants = core::slice::from_raw_parts(vectorp.cast::<u64>(), const_len);
                let max_stack = XFIXNAT(AREF(fun, CLOSURE_STACK_DEPTH as isize)).max(1) as usize;
                let res = compiler::compile_bytecode_osr(
                    code_slice,
                    const_len,
                    Some(&|slot| runtime::snapshot_switch_targets(constants[slot])),
                    loop_header_pc,
                    entry_depth,
                    max_stack,
                );
                let elapsed = t0.elapsed();
                let jit = &mut *current_jit_ptr();
                jit.record_automatic_compile(AutomaticCompileKind::Loop, t0, elapsed);
                jit.register_bytecode_string(bytestr);
                let artifact = match res {
                    Ok(art) => art,
                    Err(_) => {
                        jit.bailouts += 1;
                        jit.osr_table.insert_state(
                            bytestr,
                            vector,
                            loop_header_pc,
                            entry_depth,
                            OsrSlotState::Rejected,
                        );
                        return None;
                    }
                };
                let code_size = artifact.code.len();
                let ptr = match jit.slab.allocate(&artifact.code) {
                    Ok(p) => p,
                    Err(_) => {
                        jit.bailouts += 1;
                        jit.osr_table.insert_state(
                            bytestr,
                            vector,
                            loop_header_pc,
                            entry_depth,
                            OsrSlotState::Rejected,
                        );
                        return None;
                    }
                };
                let mut call_ics_box = if artifact.call_site_count > 0 {
                    Some(vec![runtime::JitCallSiteIc::EMPTY; artifact.call_site_count].into_boxed_slice())
                } else {
                    None
                };
                hit_ics = call_ics_box
                    .as_mut()
                    .map_or(core::ptr::null_mut(), |b| b.as_mut_ptr());
                hit_entry = ptr;
                hit_max_stack = max_stack;
                jit.compiles += 1;
                jit.osr_compiles += 1;
                jit.osr_table.insert_state(
                    bytestr,
                    vector,
                    loop_header_pc,
                    entry_depth,
                    OsrSlotState::Compiled(OsrCompiledEntry {
                        entry: ptr,
                        code_len: code_size,
                        max_stack,
                        call_ics: call_ics_box,
                    }),
                );
            }

            {
                let jit = &mut *current_jit_ptr();
                jit.hits += 1;
                jit.osr_hits += 1;
            }
            let osr_fn: runtime::OsrEntryFn = core::mem::transmute(hit_entry);
            Some(runtime::invoke_jit_osr_entry(
                osr_fn,
                fun,
                vectorp as *const u64,
                frame_base,
                entry_depth,
                hit_max_stack,
                hit_ics,
            ))
        }
    }
}

#[cfg(feature = "cranelift_jit")]
unsafe fn compile_and_insert(
    bytestr: Lisp_Object,
    vector: Lisp_Object,
    args_template: isize,
    code_slice: &[u8],
    nargs: usize,
    max_stack: usize,
    sym_hint: Option<Lisp_Object>,
) -> Option<IcCompileMeta> {
    // SAFETY: Update the owning isolate's budget without holding the state across compilation.
    let t0 = unsafe { (&mut *current_jit_ptr()).start_automatic_compile(AutomaticCompileKind::Call) }?;
    // SAFETY: `vector` is a live `Lisp_Vector` on the active Lisp thread; no `IsolateJitState`
    // borrow is active while compiling.
    let (const_len, vectorp, constants_raw): (usize, *const u64, Vec<u64>) = unsafe {
        let len = ASIZE(vector) as usize;
        let ptr = fam_base(core::ptr::addr_of_mut!((*XVECTOR(vector)).contents)) as *const u64;
        (len, ptr, core::slice::from_raw_parts(ptr, len).to_vec())
    };
    // SAFETY: Executed on the owning Lisp thread under VM lock where static symbol `Qt` is initialized.
    let qt_raw = unsafe { Qt() as u64 };
    // Automatic Tier 1 leaves switch tables to loop OSR: lowering one 826-byte
    // byte-compiler function here cost 184 ms (205 KiB of code) and charged the
    // call budget hard enough to stall every later promotion in the run. The
    // explicit `femacs-jit-compile` path still lowers them on request.
    let res = compiler::compile_bytecode(
        code_slice,
        const_len,
        &constants_raw,
        nargs,
        max_stack,
        sym_hint.map(|s| s as u64),
        qt_raw,
        true,
        None,
    );
    let elapsed = t0.elapsed();

    // SAFETY: Owning Lisp thread holds exclusive access to the active isolate's JIT state; no other borrow is live here.
    let jit = unsafe { &mut *current_jit_ptr() };
    jit.record_automatic_compile(AutomaticCompileKind::Call, t0, elapsed);
    jit.register_bytecode_string(bytestr);

    let artifact = match res {
        Ok(art) => art,
        Err(_err) => {
            jit.bailouts += 1;
            let idx = jit.dispatch.find_or_insert_index(bytestr, vector, args_template);
            if matches!(jit.dispatch.slots[idx].state, DispatchSlotState::Compiled(_)) {
                jit.dispatch.compiled_count = jit.dispatch.compiled_count.saturating_sub(1);
            }
            jit.dispatch.slots[idx].state = DispatchSlotState::Rejected;
            return None;
        }
    };

    let code_len = artifact.code.len();
    let full_entry = match jit.slab.allocate(&artifact.code) {
        Ok(p) => p,
        Err(_err) => {
            jit.bailouts += 1;
            let idx = jit.dispatch.find_or_insert_index(bytestr, vector, args_template);
            jit.dispatch.slots[idx].state = DispatchSlotState::Rejected;
            return None;
        }
    };
    let leaf_entry = if let Some(ref leaf_bytes) = artifact.leaf_code {
        jit.slab.allocate(leaf_bytes).unwrap_or(core::ptr::null())
    } else {
        core::ptr::null()
    };

    let mut call_ics_box = if artifact.call_site_count > 0 {
        Some(vec![runtime::JitCallSiteIc::EMPTY; artifact.call_site_count].into_boxed_slice())
    } else {
        None
    };
    let call_ics_ptr = call_ics_box
        .as_mut()
        .map_or(core::ptr::null_mut(), |b| b.as_mut_ptr());

    jit.compiles += 1;
    if !leaf_entry.is_null() {
        jit.leaf_compiles += 1;
    }

    let idx = jit.dispatch.find_or_insert_index(bytestr, vector, args_template);
    if !matches!(jit.dispatch.slots[idx].state, DispatchSlotState::Compiled(_)) {
        jit.dispatch.compiled_count += 1;
    }
    jit.dispatch.slots[idx].state = DispatchSlotState::Compiled(Box::new(CompiledDispatchEntry {
        full_entry,
        leaf_entry,
        leaf_shape: artifact.leaf_shape,
        leaf_param: artifact.leaf_param,
        code_len,
        vectorp,
        max_stack,
        call_ics: call_ics_box,
    }));

    Some(IcCompileMeta {
        full_entry,
        leaf_entry,
        call_ics_ptr,
        vectorp,
        max_stack,
        leaf_shape: artifact.leaf_shape,
        leaf_param: artifact.leaf_param,
    })
}

/// Compile bytecode function `fun` eagerly for Lisp `(femacs-jit-compile FUN)`.
pub unsafe fn force_compile_closure(fun: Lisp_Object, sym_hint: Option<Lisp_Object>) -> Result<usize, String> {
    #[cfg(not(feature = "cranelift_jit"))]
    {
        let _ = (fun, sym_hint);
        Err("cranelift_jit feature disabled".into())
    }
    #[cfg(feature = "cranelift_jit")]
    {
        if !CLOSUREP(fun) {
            return Err("expected compiled closure object".into());
        }
        // SAFETY: Caller verified `CLOSUREP(fun)` on active Lisp thread.
        unsafe {
            let tmpl = AREF(fun, CLOSURE_ARGLIST as isize);
            if !FIXNUMP(tmpl) {
                return Err("closure uses dynamic binding / interpreted form".into());
            }
            let args_template = XFIXNUM(tmpl);
            let min_args = args_template & 0x7f;
            let has_rest = (args_template & 0x80) != 0;
            let max_args = (args_template >> 8) & 0x7f;
            if has_rest || min_args != max_args {
                return Err("variable-arity closures stay on bytecode VM".into());
            }
            let bytestr = AREF(fun, CLOSURE_CODE as isize);
            let vector = AREF(fun, CLOSURE_CONSTANTS as isize);
            let max_stack = XFIXNAT(AREF(fun, CLOSURE_STACK_DEPTH as isize)) as usize;
            let code_len = SCHARS(bytestr) as usize;
            let code_slice = core::slice::from_raw_parts(SDATA(bytestr) as *const u8, code_len);
            {
                let jit = &*current_jit_ptr();
                if let Some(idx) = jit.dispatch.find_slot_index(bytestr, vector, args_template) {
                    if let DispatchSlotState::Compiled(ref entry) = jit.dispatch.slots[idx].state {
                        return Ok(entry.code_len);
                    }
                }
            }
            let const_len = ASIZE(vector) as usize;
            let ptr =
                fam_base(core::ptr::addr_of_mut!((*XVECTOR(vector)).contents)) as *const u64;
            let constants_raw = core::slice::from_raw_parts(ptr, const_len);
            let t0 = std::time::Instant::now();
            let artifact = compiler::compile_bytecode(
                code_slice,
                const_len,
                constants_raw,
                max_args as usize,
                max_stack,
                sym_hint.map(|s| s as u64),
                Qt() as u64,
                true,
                Some(&|slot| runtime::snapshot_switch_targets(constants_raw[slot])),
            )?;
            let elapsed_ns = t0.elapsed().as_nanos() as u64;
            let code_size = artifact.code.len();
            let jit = &mut *current_jit_ptr();
            jit.compile_ns = jit.compile_ns.saturating_add(elapsed_ns);
            jit.register_bytecode_string(bytestr);
            let exec_ptr = jit.slab.allocate(&artifact.code)?;
            let leaf_ptr = if let Some(ref leaf_bytes) = artifact.leaf_code {
                jit.slab.allocate(leaf_bytes).unwrap_or(core::ptr::null())
            } else {
                core::ptr::null()
            };
            let call_ics_box = if artifact.call_site_count > 0 {
                Some(
                    vec![runtime::JitCallSiteIc::EMPTY; artifact.call_site_count]
                        .into_boxed_slice(),
                )
            } else {
                None
            };
            jit.compiles += 1;
            if !leaf_ptr.is_null() {
                jit.leaf_compiles += 1;
            }
            let idx = jit.dispatch.find_or_insert_index(bytestr, vector, args_template);
            if matches!(jit.dispatch.slots[idx].state, DispatchSlotState::Rejected) {
                // Existing generic ICs may have cached this rejection.
                jit.function_def_epoch = jit.function_def_epoch.wrapping_add(1);
            }
            if !matches!(jit.dispatch.slots[idx].state, DispatchSlotState::Compiled(_)) {
                jit.dispatch.compiled_count += 1;
            }
            jit.dispatch.slots[idx].state = DispatchSlotState::Compiled(Box::new(CompiledDispatchEntry {
                full_entry: exec_ptr,
                leaf_entry: leaf_ptr,
                leaf_shape: artifact.leaf_shape,
                leaf_param: artifact.leaf_param,
                code_len: code_size,
                vectorp: ptr,
                max_stack,
                call_ics: call_ics_box,
            }));
            Ok(code_size)
        }
    }
}

/// Emit relocatable `.o` AOT object bytes for bytecode closure `fun` (`Tier 2 AOT`).
pub unsafe fn compile_closure_aot_bytes(
    sym_name: &str,
    fun: Lisp_Object,
    sym_hint: Option<Lisp_Object>,
) -> Result<Vec<u8>, String> {
    #[cfg(not(feature = "cranelift_jit"))]
    {
        let _ = (sym_name, fun, sym_hint);
        Err("cranelift_jit feature disabled".into())
    }
    #[cfg(feature = "cranelift_jit")]
    {
        if !CLOSUREP(fun) {
            return Err("expected compiled closure".into());
        }
        // SAFETY: Caller supplies live lexical closure on active Lisp thread.
        unsafe {
            let tmpl = AREF(fun, CLOSURE_ARGLIST as isize);
            if !FIXNUMP(tmpl) {
                return Err("closure is not fixed bytecode".into());
            }
            let args_template = XFIXNUM(tmpl);
            let min_args = args_template & 0x7f;
            let has_rest = (args_template & 0x80) != 0;
            let max_args = (args_template >> 8) & 0x7f;
            if has_rest || min_args != max_args {
                return Err("variable-arity closure not supported for AOT".into());
            }
            let bytestr = AREF(fun, CLOSURE_CODE as isize);
            let vector = AREF(fun, CLOSURE_CONSTANTS as isize);
            let max_stack = XFIXNAT(AREF(fun, CLOSURE_STACK_DEPTH as isize)) as usize;
            let code_len = SCHARS(bytestr) as usize;
            let code_slice = core::slice::from_raw_parts(SDATA(bytestr) as *const u8, code_len);
            let const_len = ASIZE(vector) as usize;
            let ptr =
                fam_base(core::ptr::addr_of_mut!((*XVECTOR(vector)).contents)) as *const u64;
            let constants_raw = core::slice::from_raw_parts(ptr, const_len);
            let t0 = std::time::Instant::now();
            let bytes = compiler::compile_bytecode_to_object(
                sym_name,
                code_slice,
                const_len,
                constants_raw,
                max_args as usize,
                max_stack,
                sym_hint.map(|s| s as u64),
            )?;
            record_aot_stats(bytes.len(), t0.elapsed().as_nanos() as u64);
            Ok(bytes)
        }
    }
}

/// Extract raw bytecode + constants snapshot from `fun` so background AOT worker threads (`C18`)
/// can emit `.o` object files without touching any Lisp pointers off-thread.
pub unsafe fn extract_aot_inputs(
    fun: Lisp_Object,
) -> Result<(Vec<u8>, usize, Vec<u64>, usize, usize), String> {
    // SAFETY: Caller reads immutable pinned `CLOSURE_CODE` and constant vector on VM thread.
    unsafe {
        if !CLOSUREP(fun) {
            return Err("expected compiled closure".into());
        }
        let tmpl = AREF(fun, CLOSURE_ARGLIST as isize);
        if !FIXNUMP(tmpl) {
            return Err("closure is not bytecode-compiled".into());
        }
        let args_template = XFIXNUM(tmpl);
        let min_args = args_template & 0x7f;
        let has_rest = (args_template & 0x80) != 0;
        let max_args = (args_template >> 8) & 0x7f;
        if has_rest || min_args != max_args {
            return Err("variable-arity closure not supported for AOT".into());
        }
        let bytestr = AREF(fun, CLOSURE_CODE as isize);
        let vector = AREF(fun, CLOSURE_CONSTANTS as isize);
        let max_stack = XFIXNAT(AREF(fun, CLOSURE_STACK_DEPTH as isize)) as usize;
        let code_len = SCHARS(bytestr) as usize;
        let code = core::slice::from_raw_parts(SDATA(bytestr) as *const u8, code_len).to_vec();
        let const_len = ASIZE(vector) as usize;
        let ptr = fam_base(core::ptr::addr_of_mut!((*XVECTOR(vector)).contents)) as *const u64;
        let constants = core::slice::from_raw_parts(ptr, const_len).to_vec();
        Ok((code, const_len, constants, max_args as usize, max_stack))
    }
}

pub fn record_aot_stats(bytes_len: usize, compile_ns: u64) {
    // SAFETY: Caller invokes on the owning isolate/VM thread (sync AOT or worker-poll drain).
    unsafe {
        let jit = &mut *current_jit_ptr();
        jit.aot_units = jit.aot_units.saturating_add(1);
        jit.aot_bytes = jit.aot_bytes.saturating_add(bytes_len as u64);
        jit.aot_compile_ns = jit.aot_compile_ns.saturating_add(compile_ns);
    }
}

unsafe fn resolve_fn_arg(arg: Lisp_Object) -> (Lisp_Object, Option<Lisp_Object>, String) {
    // SAFETY: Runs on active Lisp thread.
    unsafe {
        if SYMBOLP(arg) {
            let f = (*XBARE_SYMBOL(arg)).u.s.function;
            let name_obj = SYMBOL_NAME(arg);
            let name = core::str::from_utf8(core::slice::from_raw_parts(
                SDATA(name_obj) as *const u8,
                SBYTES(name_obj) as usize,
            ))
            .unwrap_or("anon")
            .to_string();
            (f, Some(arg), name)
        } else {
            (arg, None, "lambda".to_string())
        }
    }
}

DEFUN!(
    "femacs-jit-status",
    Ffemacs_jit_status,
    Sfemacs_jit_status,
    0,
    0,
    0,
    doc: "Return pure-Rust Cranelift JIT and Tier-2 AOT runtime statistics.",
    (),
    {
        let (
            cached,
            compiles,
            hits,
            bailouts,
            compile_ns,
            aot_units,
            aot_bytes,
            enabled,
            thresh,
            leaf_compiles,
            leaf_hits,
            osr_compiles,
            osr_hits,
            ic_misses,
        ) = {
            // SAFETY: Short-scoped snapshot copy before calling Lisp object allocators.
            let jit = unsafe { &*current_jit_ptr() };
            #[cfg(feature = "cranelift_jit")]
            let cached = jit.dispatch.compiled_count as intmax_t;
            #[cfg(not(feature = "cranelift_jit"))]
            let cached = 0 as intmax_t;
            let enabled = is_jit_enabled();
            let thresh = hot_threshold(jit);
            (
                cached,
                jit.compiles,
                jit.hits,
                jit.bailouts,
                jit.compile_ns.saturating_add(jit.aot_compile_ns),
                jit.aot_units,
                jit.aot_bytes,
                enabled,
                thresh,
                jit.leaf_compiles,
                jit.leaf_hits,
                jit.osr_compiles,
                jit.osr_hits,
                jit.ic_misses,
            )
        };
        let mut items = [
            intern_c_string(c":backend".as_ptr()),
            build_utf8_str("cranelift-0.128"),
            intern_c_string(c":enabled".as_ptr()),
            if enabled { Qt() } else { Qnil() },
            intern_c_string(c":threshold".as_ptr()),
            make_int(thresh as intmax_t),
            intern_c_string(c":cached".as_ptr()),
            make_int(cached),
            intern_c_string(c":compiles".as_ptr()),
            make_int(compiles as intmax_t),
            intern_c_string(c":hits".as_ptr()),
            make_int(hits as intmax_t),
            intern_c_string(c":bailouts".as_ptr()),
            make_int(bailouts as intmax_t),
            intern_c_string(c":aot-units".as_ptr()),
            make_int(aot_units as intmax_t),
            intern_c_string(c":aot-bytes".as_ptr()),
            make_int(aot_bytes as intmax_t),
            intern_c_string(c":compile-us".as_ptr()),
            make_int((compile_ns / 1000) as intmax_t),
            intern_c_string(c":leaf-compiles".as_ptr()),
            make_int(leaf_compiles as intmax_t),
            intern_c_string(c":leaf-hits".as_ptr()),
            make_int(leaf_hits as intmax_t),
            intern_c_string(c":osr-compiles".as_ptr()),
            make_int(osr_compiles as intmax_t),
            intern_c_string(c":osr-hits".as_ptr()),
            make_int(osr_hits as intmax_t),
            intern_c_string(c":ic-misses".as_ptr()),
            make_int(ic_misses as intmax_t),
        ];
        crate::common::Flist(items.len() as ptrdiff_t, items.as_mut_ptr())
    }
);

DEFUN!(
    "femacs-jit-set-enabled",
    Ffemacs_jit_set_enabled,
    Sfemacs_jit_set_enabled,
    1,
    1,
    0,
    doc: "Enable or disable Cranelift Tier-1 JIT execution and return previous state.",
    (enabled: Lisp_Object),
    {
        // SAFETY: Short-scoped mutation of active isolate's JIT enable flag.
        let prev = unsafe {
            let jit = &mut *current_jit_ptr();
            let prev = jit.enabled;
            jit.enabled = !NILP(enabled);
            prev
        };
        if prev { Qt() } else { Qnil() }
    }
);

DEFUN!(
    "femacs-jit-compile",
    Ffemacs_jit_compile,
    Sfemacs_jit_compile,
    1,
    1,
    0,
    doc: "Eagerly JIT-compile byte-compiled FUNCTION via Cranelift and return emitted code bytes.",
    (fun_arg: Lisp_Object),
    {
        let (fun, sym_hint, _name) = resolve_fn_arg(fun_arg);
        match force_compile_closure(fun, sym_hint) {
            Ok(bytes) => make_int(bytes as intmax_t),
            Err(msg) => {
                let cmsg = std::ffi::CString::new(msg).unwrap_or_else(|_| {
                    std::ffi::CString::new("Cranelift JIT compile failed").unwrap()
                });
                error(c"%s".as_ptr(), cmsg.as_ptr());
            }
        }
    }
);

DEFUN!(
    "femacs-jit-compile-aot",
    Ffemacs_jit_compile_aot,
    Sfemacs_jit_compile_aot,
    2,
    2,
    0,
    doc: "Compile byte-compiled FUNCTION into relocatable native object OUT-PATH via Cranelift Tier-2 AOT.",
    (fun_arg: Lisp_Object, out_path: Lisp_Object),
    {
        CHECK_STRING(out_path);
        let path_slice = core::slice::from_raw_parts(
            SDATA(out_path) as *const u8,
            SBYTES(out_path) as usize,
        );
        let path_str = core::str::from_utf8(path_slice).unwrap_or("");
        let (fun, sym_hint, name) = resolve_fn_arg(fun_arg);
        match compile_closure_aot_bytes(&name, fun, sym_hint) {
            Ok(bytes) => {
                if let Err(err) = std::fs::write(path_str, &bytes) {
                    let cmsg = std::ffi::CString::new(err.to_string()).unwrap_or_default();
                    error(c"AOT write failed: %s".as_ptr(), cmsg.as_ptr());
                }
                make_int(bytes.len() as intmax_t)
            }
            Err(msg) => {
                let cmsg = std::ffi::CString::new(msg).unwrap_or_default();
                error(c"AOT compile failed: %s".as_ptr(), cmsg.as_ptr());
            }
        }
    }
);

DEFUN!(
    "femacs-jit-clear-cache",
    Ffemacs_jit_clear_cache,
    Sfemacs_jit_clear_cache,
    0,
    0,
    0,
    doc: "Reset Cranelift JIT compile counters and bailout table.",
    (),
    {
        // SAFETY: Resets active isolate's JIT profiling counters and bailout table while keeping
        // live compiled slabs intact until teardown.
        unsafe {
            let jit = &mut *current_jit_ptr();
            #[cfg(feature = "cranelift_jit")]
            {
                jit.dispatch.clear_counts_and_rejected();
                jit.osr_table.clear_rejected();
                jit.dyn_leaf_table.clear_rejected();
            }
            jit.hits = 0;
            jit.bailouts = 0;
            jit.leaf_hits = 0;
            jit.osr_hits = 0;
            jit.ic_misses = 0;
        }
        Qnil()
    }
);

/// Read-only per-isolate JIT telemetry snapshot for embedder diagnostics (`C19`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct JitRuntimeSnapshot {
    pub enabled: bool,
    pub compiles: u64,
    pub hits: u64,
    pub leaf_hits: u64,
    pub osr_hits: u64,
}

#[inline]
pub(crate) fn snapshot_stats() -> JitRuntimeSnapshot {
    // SAFETY: Short-scoped read of the active isolate's JIT telemetry on the VM thread.
    let jit = unsafe { &*current_jit_ptr() };
    JitRuntimeSnapshot {
        enabled: is_jit_enabled(),
        compiles: jit.compiles,
        hits: jit.hits,
        leaf_hits: jit.leaf_hits,
        osr_hits: jit.osr_hits,
    }
}

/// Register Cranelift JIT/AOT Lisp subrs.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn syms_of_jit() {
    defsubr_global(&Sfemacs_jit_status);
    defsubr_global(&Sfemacs_jit_set_enabled);
    defsubr_global(&Sfemacs_jit_compile);
    defsubr_global(&Sfemacs_jit_compile_aot);
    defsubr_global(&Sfemacs_jit_clear_cache);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "isolate_vm")]
    #[test]
    fn dual_isolate_same_thread_epoch_and_closure_cache_isolation() {
        let mut ctx_a = crate::sys::isolate::IsolateContext::new();
        let mut ctx_b = crate::sys::isolate::IsolateContext::new();

        {
            // SAFETY: `ctx_a` is uniquely owned and pinned for the guard's lifetime.
            let _guard_a =
                unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx_a) };
            assert_eq!(current_function_def_epoch(), 1);
            bump_function_def_epoch();
            assert_eq!(current_function_def_epoch(), 2);
            record_aot_stats(512, 12_000);
            // SAFETY: Short-scoped snapshot verifying AOT telemetry isolation inside `ctx_a`.
            unsafe {
                let jit_a = &mut *current_jit_ptr();
                jit_a.register_bytecode_string(0x300 as Lisp_Object);
                jit_a.closure_meta[0] = ClosureFastMeta {
                    fun: 0x100,
                    bytestr: 0x300,
                    epoch: jit_a.function_def_epoch,
                    ..ClosureFastMeta::EMPTY
                };
                assert_eq!(
                    (jit_a.aot_units, jit_a.aot_bytes, jit_a.aot_compile_ns),
                    (1, 512, 12_000)
                );
            }
        }

        {
            // SAFETY: `ctx_b` is uniquely owned and pinned for the guard's lifetime.
            let _guard_b =
                unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx_b) };
            // SAFETY: Short-scoped snapshot verifying `ctx_b` sees zero AOT stats from `ctx_a`.
            unsafe {
                let jit_b = &mut *current_jit_ptr();
                assert_eq!(jit_b.closure_meta[0].fun, 0);
                assert!(!jit_b.cached_bytecode_strings.contains(0x300));
                jit_b.register_bytecode_string(0x400 as Lisp_Object);
                assert_eq!(
                    (jit_b.aot_units, jit_b.aot_bytes, jit_b.aot_compile_ns),
                    (0, 0, 0)
                );
            }
            assert_eq!(current_function_def_epoch(), 1);
            bump_function_def_epoch();
            bump_function_def_epoch();
            assert_eq!(current_function_def_epoch(), 3);
        }

        {
            // SAFETY: Re-entering `ctx_a` on the same thread preserves its epoch and IC state.
            let _guard_a =
                unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx_a) };
            assert_eq!(current_function_def_epoch(), 2);
            // SAFETY: Checks the re-entered isolate, then simulates the pre-sweep cache reset.
            unsafe {
                let jit_a = &*current_jit_ptr();
                assert_eq!(jit_a.closure_meta[0].bytestr, 0x300);
                assert!(jit_a.cached_bytecode_strings.contains(0x300));
                assert!(!jit_a.cached_bytecode_strings.contains(0x400));
                on_gc_before_sweep();
                let jit_a = &*current_jit_ptr();
                assert_eq!(jit_a.closure_meta[0].fun, 0);
                assert!(jit_a.cached_bytecode_strings.is_empty());
                teardown_current_isolate_jit();
                teardown_current_isolate_jit();
            }
        }
    }

    #[cfg(feature = "cranelift_jit")]
    #[test]
    fn automatic_call_debt_leaves_loop_credit_available() {
        let mut state = IsolateJitState::new();
        state.threshold_override = None;
        let start = Instant::now();
        let charge = Duration::from_secs(1);

        state.record_automatic_compile(AutomaticCompileKind::Call, start, charge);
        assert!(state.start_automatic_compile(AutomaticCompileKind::Call).is_none());
        assert!(state.start_automatic_compile(AutomaticCompileKind::Loop).is_some());

        state.record_automatic_compile(AutomaticCompileKind::Loop, start, charge);
        assert!(state.start_automatic_compile(AutomaticCompileKind::Loop).is_none());
        state.teardown();
        assert!(state.start_automatic_compile(AutomaticCompileKind::Call).is_some());
        assert!(state.start_automatic_compile(AutomaticCompileKind::Loop).is_some());
    }

    #[cfg(feature = "cranelift_jit")]
    #[test]
    fn phase3_dispatch_table_rehash_and_active_frame_ic_deferral() {
        assert_eq!(core::mem::size_of::<ClosureFastMeta>(), 64);

        let mut table = JitDispatchTable::new();
        for i in 1usize..=320usize {
            let bs = (i * 0x100) as Lisp_Object;
            let vec = (i * 0x200) as Lisp_Object;
            let idx = table.find_or_insert_index(bs, vec, 0x101);
            table.slots[idx].state = DispatchSlotState::Counting(i as u64);
        }
        assert_eq!(table.occupied, 320);
        for i in 1usize..=320usize {
            let bs = (i * 0x100) as Lisp_Object;
            let vec = (i * 0x200) as Lisp_Object;
            assert!(table.find_slot_index(bs, vec, 0x101).is_some());
        }
        table.clear_counts_and_rejected();
        assert_eq!(table.occupied, 0);

        let mut state = IsolateJitState::new();
        state.active_jit_frames = 1;
        let idx = state.dispatch.find_or_insert_index(0x1000 as Lisp_Object, 0x2000 as Lisp_Object, 0x101);
        state.dispatch.slots[idx].state = DispatchSlotState::Compiled(Box::new(CompiledDispatchEntry {
            full_entry: core::ptr::null(),
            leaf_entry: core::ptr::null(),
            leaf_shape: 0,
            leaf_param: 0,
            code_len: 16,
            vectorp: core::ptr::null(),
            max_stack: 2,
            call_ics: Some(vec![runtime::JitCallSiteIc::EMPTY; 2].into_boxed_slice()),
        }));
        state.dispatch.compiled_count = 1;
        state.teardown();
        assert_eq!(state.retired_call_ics.len(), 1);
        state.active_jit_frames = 0;
        state.teardown();
        assert!(state.retired_call_ics.is_empty());
    }

    #[cfg(all(feature = "cranelift_jit", feature = "isolate_vm"))]
    #[test]
    fn phase3_on_string_mutated_evicts_and_defers_active_ics() {
        let mut ctx = crate::sys::isolate::IsolateContext::new();
        // SAFETY: `ctx` is uniquely owned and pinned for this unit test scope.
        let _guard = unsafe { crate::sys::isolate::IsolateScopeGuard::enter(&raw mut *ctx) };
        let bs = 0x4000 as Lisp_Object;
        let other_bs = 0x5000 as Lisp_Object;
        let vec = 0x6000 as Lisp_Object;
        let sym = 0x7000 as Lisp_Object;

        // SAFETY: Short-scoped setup on the active test isolate.
        unsafe {
            let jit = &mut *current_jit_ptr();
            jit.register_bytecode_string(bs);
            jit.register_bytecode_string(other_bs);
            jit.closure_meta[1] = ClosureFastMeta {
                epoch: jit.function_def_epoch,
                fun: 0x1110,
                bytestr: bs as usize,
                vector: vec as usize,
                bytestr_data: core::ptr::null(),
                vectorp: core::ptr::null(),
                leaf_param: 0,
                template: 0x101,
                max_stack: 2,
                leaf_op: BC_LEAF_ADD_CONST_SLOT,
                _pad: 0,
            };
            let d_idx = jit.dispatch.find_or_insert_index(bs, vec, 0x101);
            jit.dispatch.slots[d_idx].state = DispatchSlotState::Compiled(Box::new(CompiledDispatchEntry {
                full_entry: core::ptr::null(),
                leaf_entry: core::ptr::null(),
                leaf_shape: 0,
                leaf_param: 0,
                code_len: 16,
                vectorp: core::ptr::null(),
                max_stack: 2,
                call_ics: Some(vec![runtime::JitCallSiteIc::EMPTY; 1].into_boxed_slice()),
            }));
            jit.dispatch.compiled_count = 1;
            jit.osr_table.insert_state(
                bs,
                vec,
                2,
                1,
                OsrSlotState::Compiled(OsrCompiledEntry {
                    entry: core::ptr::null(),
                    code_len: 16,
                    max_stack: 2,
                    call_ics: Some(vec![runtime::JitCallSiteIc::EMPTY; 1].into_boxed_slice()),
                }),
            );
            jit.dyn_leaf_table.insert(
                bs,
                vec,
                sym,
                DynLeafSlotState::Compiled {
                    leaf_entry: core::ptr::null(),
                    leaf_shape: 0,
                    leaf_param: 0,
                    dyn_sym_cidx: Some(1),
                },
            );
            jit.active_jit_frames = 1;
        }

        let epoch_before = current_function_def_epoch();
        let bs_epoch_before = current_bytestr_mutation_epoch();
        // Uncached string should not bump epochs.
        on_string_mutated(0x9900 as Lisp_Object);
        assert_eq!(current_function_def_epoch(), epoch_before);
        assert_eq!(current_bytestr_mutation_epoch(), bs_epoch_before);

        // Cached bytecode string mutation must bump epochs, evict dispatch/OSR/dyn/ICs, and defer ICs.
        on_string_mutated(bs);
        assert_eq!(current_function_def_epoch(), epoch_before + 1);
        assert_eq!(current_bytestr_mutation_epoch(), bs_epoch_before + 1);
        // SAFETY: Short-scoped verification & cleanup on the active test isolate.
        unsafe {
            let jit = &mut *current_jit_ptr();
            assert_eq!(jit.closure_meta[1].fun, 0);
            assert!(jit.dispatch.find_slot_index(bs, vec, 0x101).is_none());
            assert!(jit.osr_table.find_slot_index(bs, vec, 2, 1).is_none());
            assert!(jit.dyn_leaf_table.lookup(bs, vec, sym).is_none());
            assert_eq!(jit.retired_call_ics.len(), 2);
            jit.active_jit_frames = 0;
            jit.teardown();
            assert!(jit.retired_call_ics.is_empty());
        }
    }
}
