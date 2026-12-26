#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Unified multi-language runtime core (`poly`) hosted inside `lisp-vm`.
//!
//! Locks the shared ABI across all 8 roadmap phases:
//! - `ImmKind` (`0b001`, discriminants `1..=7`) encoded in `Lisp_Type_Unused0`
//! - 16 contiguous `pvec_type` IDs (`36..=51`, `PVEC_TAG_MAX = PVEC_WEAK_REF`)
//! - `IsolatePolyState` attached at the tail of `IsolateContext`
//! - `Arc<SharedImmutableSpace>` for zero-copy read-only cross-isolate sharing
//! - Tier 0 interpreter -> Tier 1 Sparkplug -> Tier 2 Maglev + Cranelift
//! - Exact moving Scavenger GC, 512B CardTable, WeakRef, and EventLoop

pub mod bytecode;
pub mod collections;
pub mod dts_gen;
pub mod elc_transpile;
pub mod eli_compile;
pub mod engine_switch;
pub mod event_loop;
pub mod feedback;
pub mod femacs_sdk;
pub mod gc;
pub mod imm;
pub mod interp;
pub mod js_builtins;
#[cfg(feature = "poly_js")]
pub mod js_compile;
#[cfg(feature = "poly_js")]
pub mod js_parser;
pub mod maglev;
pub mod shape;
pub mod sparkplug;
pub mod string;
pub mod subrs;
pub mod watchpoint;

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use crate::common::*;

pub use bytecode::{BytecodeBuilder, BytecodeProto, Constant, FrontendLang, Op};
pub use collections::{
    PersistentHamt, PersistentList, PersistentQueue, PersistentVec, ProtoTable, TransientHamt,
    TransientVec,
};
pub use engine_switch::{EngineMode, EngineStats};
pub use feedback::{FeedbackVector, IcState, TypeFeedback};
pub use gc::shared_space::SharedImmutableSpace;
pub use imm::{ImmKind, decode_imm, encode_imm, is_poly_imm_raw};
pub use interp::{PolyHeap, PolyValue};
pub use shape::{PolyObjectData, PropAttr, Shape, ShapeId, ShapeTable};
pub use string::{PolyString, StringInterner};
pub use watchpoint::{CodeId, WatchpointId, WatchpointRegistry, WatchpointSet, WatchpointState};

/// Lowest `pvec_type` ID reserved for the polyglot runtime.
pub const PVEC_POLY_FIRST: i32 = 36;
/// Highest `pvec_type` ID reserved for the polyglot runtime.
pub const PVEC_POLY_LAST: i32 = 51;

/// Unified error type returned by polyglot runtime entrypoints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolyError {
    pub kind: &'static str,
    pub message: String,
}

impl PolyError {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PolyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for PolyError {}

/// GC-managed Lisp pseudovector header carrying a single traced Lisp slot plus an
/// opaque arena handle into [`IsolatePolyState`].
#[repr(C, align(8))]
pub struct Lisp_Poly_Handle {
    pub header: vectorlike_header,
    pub lisp_slot0: Lisp_Object,
    pub handle_id: u64,
    pub aux_tag: u64,
}

/// Entry stored inside [`IsolatePolyState::pvec_arena`].
#[derive(Clone, Debug)]
pub struct PolyArenaEntry {
    pub tag: i32,
    pub value: PolyValue,
}

/// Cached `.elc` transpilation validated against live closure bytecode & constant slots.
#[derive(Clone, Debug)]
pub struct ElcCacheEntry {
    pub epoch: u64,
    pub min_args: u16,
    pub code: Vec<u8>,
    pub consts: Vec<i64>,
    pub proto: Option<Arc<BytecodeProto>>,
    affine: Option<Affine>,
}

/// Coefficients of a*x + b*y + c for a proven, pure integer closure.
/// No Lisp pointers or mutable constant slots are retained here.
#[derive(Clone, Copy, Debug)]
struct Affine([i64; 3]);

impl Affine {
    /// Called only after bounded_integer_body has checked *all* intermediates.
    /// Cancellation in the final expression cannot justify skipping that check.
    fn analyze(proto: &BytecodeProto) -> Option<Self> {
        if !(1..=2).contains(&proto.param_count) {
            return None;
        }
        let mut regs = vec![None; proto.register_count as usize];
        for i in 0..proto.param_count as usize {
            let mut coeff = [0; 3];
            coeff[i] = 1;
            *regs.get_mut(i)? = Some(Self(coeff));
        }
        for op in &proto.ops {
            let get = |i: u16| regs.get(i as usize).copied().flatten();
            let (dst, value) = match *op {
                Op::LoadConst { dst, idx } => match proto.consts.get(idx as usize)? {
                    Constant::Int(n) => (dst, Self([0, 0, *n])),
                    _ => return None,
                },
                Op::Move { dst, src } => (dst, get(src)?),
                Op::Neg { dst, src } => (dst, get(src)?.scale(-1)?),
                Op::Add { dst, lhs, rhs, .. } | Op::Sub { dst, lhs, rhs, .. } => {
                    let [a, b, c] = get(lhs)?.0;
                    let [d, e, f] = get(rhs)?.0;
                    let combine = if matches!(op, Op::Add { .. }) {
                        i64::checked_add
                    } else {
                        i64::checked_sub
                    };
                    (dst, Self([combine(a, d)?, combine(b, e)?, combine(c, f)?]))
                }
                Op::Mul { dst, lhs, rhs, .. } => match (get(lhs)?, get(rhs)?) {
                    (Self([0, 0, k]), v) | (v, Self([0, 0, k])) => (dst, v.scale(k)?),
                    _ => return None,
                },
                Op::Return { src } => return get(src),
                _ => return None,
            };
            *regs.get_mut(dst as usize)? = Some(value);
        }
        None
    }

    fn scale(self, k: i64) -> Option<Self> {
        let [a, b, c] = self.0;
        Some(Self([a.checked_mul(k)?, b.checked_mul(k)?, c.checked_mul(k)?]))
    }

    #[inline]
    fn eval(self, x: i64, y: i64) -> Option<i64> {
        let [a, b, c] = self.0;
        a.checked_mul(x)?.checked_add(b.checked_mul(y)?)?.checked_add(c)
    }
}

/// Per-isolate state owned exclusively by `IsolateContext.poly` (or thread-local fallback
/// when standalone Rust tests run without booting the ported VM isolate).
pub struct IsolatePolyState {
    pub heap: PolyHeap,
    pub strings: StringInterner,
    pub pvec_arena: HashMap<u64, PolyArenaEntry>,
    pub next_pvec_handle: u64,
    pub sparkplug: sparkplug::SparkplugCache,
    pub maglev: maglev::lower_cranelift::MaglevCache,
    pub engine_mode: EngineMode,
    pub stats: EngineStats,
    pub elc_affine_runs: u64,
    scripts: Vec<CachedScript>,
    pub elc_proto_cache: HashMap<usize, ElcCacheEntry>,
}

impl Default for IsolatePolyState {
    fn default() -> Self {
        Self::new()
    }
}

impl IsolatePolyState {
    /// Allocate a fresh per-isolate polyglot state initialized to the default mode.
    pub fn new() -> Self {
        Self::with_shared(Arc::new(SharedImmutableSpace::new()))
    }

    /// Allocate a fresh state sharing a read-only [`SharedImmutableSpace`].
    pub fn with_shared(shared_space: Arc<SharedImmutableSpace>) -> Self {
        let engine_mode = engine_switch::engine_mode_from_env();
        Self {
            heap: PolyHeap::new().with_shared_space(shared_space),
            strings: StringInterner::new(),
            pvec_arena: HashMap::new(),
            next_pvec_handle: 1,
            sparkplug: sparkplug::SparkplugCache::new(),
            maglev: maglev::lower_cranelift::MaglevCache::new(),
            engine_mode,
            stats: EngineStats::default(),
            elc_affine_runs: 0,
            scripts: Vec::new(),
            elc_proto_cache: HashMap::new(),
        }
    }

    /// Insert a [`PolyValue`] into the per-isolate arena and return its handle id.
    pub fn insert_pvec(&mut self, tag: i32, value: PolyValue) -> u64 {
        let id = self.next_pvec_handle;
        self.next_pvec_handle = self.next_pvec_handle.wrapping_add(1);
        self.pvec_arena.insert(id, PolyArenaEntry { tag, value });
        id
    }

    /// Retrieve an arena entry by handle id.
    #[inline]
    pub fn get_pvec(&self, id: u64) -> Option<&PolyArenaEntry> {
        self.pvec_arena.get(&id)
    }

    /// Remove an arena entry when the legacy GC finalizes its carrier pseudovector.
    #[inline]
    pub fn remove_pvec(&mut self, id: u64) -> Option<PolyArenaEntry> {
        self.pvec_arena.remove(&id)
    }
}

std::thread_local! {
    static FALLBACK_POLY_STATE: RefCell<IsolatePolyState> = RefCell::new(IsolatePolyState::new());
    static POLY_STATE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DEFERRED_PVEC_REMOVALS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Return `true` if the current thread is already executing inside [`with_poly_state`].
#[inline]
pub fn is_in_poly_state() -> bool {
    POLY_STATE_DEPTH.with(|d| d.get() > 0)
}

struct PolyStateDepthGuard;

impl Drop for PolyStateDepthGuard {
    fn drop(&mut self) {
        POLY_STATE_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

fn drain_deferred_pvec_removals(state: &mut IsolatePolyState) {
    DEFERRED_PVEC_REMOVALS.with(|q| {
        if let Ok(mut list) = q.try_borrow_mut() {
            for id in list.drain(..) {
                let _ = state.remove_pvec(id);
            }
        }
    });
}

/// Execute `f` against the active isolate's [`IsolatePolyState`], falling back to a
/// thread-local instance when invoked from standalone unit tests outside an isolate.
pub fn with_poly_state<R>(f: impl FnOnce(&mut IsolatePolyState) -> R) -> R {
    let outer_depth = POLY_STATE_DEPTH.with(|d| {
        let prev = d.get();
        d.set(prev + 1);
        prev
    });
    let _guard = PolyStateDepthGuard;
    #[cfg(feature = "isolate_vm")]
    {
        let ctx_ptr = crate::sys::isolate::current_isolate_ptr();
        if !ctx_ptr.is_null() {
            // SAFETY: `ctx_ptr` is the live, uniquely bound `IsolateContext` on the current thread
            // (guaranteed by `IsolateScopeGuard`); `poly` is an owned `Box<IsolatePolyState>`.
            let state = unsafe { &mut *(*ctx_ptr).poly };
            if outer_depth == 0 {
                drain_deferred_pvec_removals(state);
            }
            let res = f(state);
            if outer_depth == 0 {
                drain_deferred_pvec_removals(state);
            }
            return res;
        }
    }
    FALLBACK_POLY_STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if outer_depth == 0 {
            drain_deferred_pvec_removals(&mut state);
        }
        let res = f(&mut state);
        if outer_depth == 0 {
            drain_deferred_pvec_removals(&mut state);
        }
        res
    })
}

/// Check whether `obj` carries a valid `ImmKind` tag in `Lisp_Type_Unused0` (`0b001`).
#[inline(always)]
pub fn is_poly_imm(obj: Lisp_Object) -> bool {
    is_poly_imm_raw(obj as usize)
}

/// Construct a tagged `Lisp_Object` for an [`ImmKind`] immediate.
#[inline(always)]
pub fn make_poly_imm(kind: ImmKind, payload: u32) -> Lisp_Object {
    encode_imm(kind, payload) as Lisp_Object
}

/// Decode a `Lisp_Object` immediate if it holds a valid [`ImmKind`].
#[inline(always)]
pub fn poly_imm_kind(obj: Lisp_Object) -> Option<(ImmKind, u32)> {
    decode_imm(obj as usize)
}

/// Return `true` when `ptype` falls inside the polyglot pseudovector range `36..=51`.
#[inline(always)]
pub const fn is_poly_pvec_type(ptype: pvec_type) -> bool {
    let id = ptype as i32;
    id >= PVEC_POLY_FIRST && id <= PVEC_POLY_LAST
}

/// Canonical Lisp type name for a polyglot `pvec_type`.
pub const fn poly_pvec_type_name(ptype: pvec_type) -> &'static str {
    match ptype {
        pvec_type::PVEC_POLY_OBJECT => "poly-object",
        pvec_type::PVEC_PERSISTENT_VEC => "persistent-vec",
        pvec_type::PVEC_PERSISTENT_HAMT => "persistent-hamt",
        pvec_type::PVEC_PERSISTENT_LIST => "persistent-list",
        pvec_type::PVEC_PERSISTENT_QUEUE => "persistent-queue",
        pvec_type::PVEC_TRANSIENT => "poly-transient",
        pvec_type::PVEC_ARRAY_BUFFER => "array-buffer",
        pvec_type::PVEC_TYPED_ARRAY => "typed-array",
        pvec_type::PVEC_PROMISE => "poly-promise",
        pvec_type::PVEC_ASYNC_SCOPE => "async-scope",
        pvec_type::PVEC_MICROTASK_CONT => "microtask-cont",
        pvec_type::PVEC_MODULE_NS => "module-ns",
        pvec_type::PVEC_PROTO_TABLE => "proto-table",
        pvec_type::PVEC_REGEXP => "poly-regexp",
        pvec_type::PVEC_JS_ARRAY => "js-array",
        pvec_type::PVEC_WEAK_REF => "weak-ref",
        _ => "poly-value",
    }
}

/// Allocate a GC-managed pseudovector carrying `value` inside the active isolate arena.
///
/// # Safety
/// Must be called on an active Lisp thread holding the VM lock.
pub unsafe fn allocate_poly_pvec(
    tag: pvec_type,
    value: PolyValue,
    lisp_slot0: Lisp_Object,
) -> Lisp_Object {
    let handle_id = with_poly_state(|s| s.insert_pvec(tag as i32, value));
    // SAFETY: Caller holds the VM lock on an active Lisp thread; `allocate_pseudovector(3, 1, 3, tag)`
    // allocates 3 words with 1 GC-traced Lisp slot (`lisp_slot0`) and 2 non-Lisp u64 words.
    unsafe {
        let vec = crate::alloc::allocate_pseudovector(3, 1, 3, tag);
        let h = vec as *mut Lisp_Poly_Handle;
        (*h).lisp_slot0 = lisp_slot0;
        (*h).handle_id = handle_id;
        (*h).aux_tag = tag as u64;
        make_lisp_ptr(vec as *mut c_void, Lisp_Type::Lisp_Vectorlike)
    }
}

/// Read the arena [`PolyValue`] associated with a polyglot pseudovector `obj`.
///
/// # Safety
/// `obj` must be a valid live `Lisp_Vectorlike` with `is_poly_pvec_type(PSEUDOVECTOR_TYPE(XVECTOR(obj)))`.
pub unsafe fn read_poly_pvec(obj: Lisp_Object) -> Option<PolyValue> {
    if !VECTORLIKEP(obj) {
        return None;
    }
    // SAFETY: `VECTORLIKEP(obj)` verified above; handle layout matches `allocate_poly_pvec`.
    let handle_id = unsafe {
        let vec = XVECTOR(obj);
        if !is_poly_pvec_type(PSEUDOVECTOR_TYPE(vec)) {
            return None;
        }
        let h = vec as *const Lisp_Poly_Handle;
        (*h).handle_id
    };
    with_poly_state(|s| s.get_pvec(handle_id).map(|e| e.value.clone()))
}

/// Release the arena entry owned by a swept polyglot pseudovector.
///
/// # Safety
/// `vector` must be a valid unmarked pseudovector being finalized during GC sweep.
pub unsafe fn finalize_poly_pvec(vector: *mut Lisp_Vector) {
    // SAFETY: Caller is `finalize_one_vector` operating on a live unmarked poly pseudovector.
    let handle_id = unsafe { (*(vector as *const Lisp_Poly_Handle)).handle_id };
    if is_in_poly_state() {
        DEFERRED_PVEC_REMOVALS.with(|q| {
            if let Ok(mut list) = q.try_borrow_mut() {
                list.push(handle_id);
            }
        });
        return;
    }
    with_poly_state(|s| {
        let _ = s.remove_pvec(handle_id);
    });
}

/// Compute a stable `sxhash` value for a polyglot pseudovector `obj`.
///
/// # Safety
/// `obj` must be a live polyglot pseudovector (`36..=51`).
pub unsafe fn sxhash_poly_pvec(obj: Lisp_Object) -> EMACS_UINT {
    // SAFETY: `obj` is a valid polyglot pseudovector checked by `sxhash_obj`.
    let val = unsafe { read_poly_pvec(obj) };
    match val {
        Some(v) => v.hash_u64() as EMACS_UINT,
        None => (obj as usize) as EMACS_UINT,
    }
}

/// Compare two polyglot pseudovectors for structural equality (`equal`).
///
/// # Safety
/// Both `o1` and `o2` must be live polyglot pseudovectors.
pub unsafe fn equal_poly_pvec(o1: Lisp_Object, o2: Lisp_Object) -> bool {
    if o1 == o2 {
        return true;
    }
    // SAFETY: Both operands are verified live polyglot pseudovectors.
    let (v1, v2) = unsafe { (read_poly_pvec(o1), read_poly_pvec(o2)) };
    match (v1, v2) {
        (Some(a), Some(b)) => a.deep_eq(&b),
        _ => false,
    }
}

/// Format a polyglot pseudovector for `prin1`/`princ` output.
///
/// # Safety
/// `obj` must be a live polyglot pseudovector.
pub unsafe fn format_poly_pvec(obj: Lisp_Object) -> String {
    // SAFETY: `obj` is a valid polyglot pseudovector verified by `print_object`.
    let ptype = unsafe { PSEUDOVECTOR_TYPE(XVECTOR(obj)) };
    // SAFETY: `obj` is a valid polyglot pseudovector verified by `print_object`.
    let val = unsafe { read_poly_pvec(obj) };
    match val {
        Some(v) => format!("#<{} {}>", poly_pvec_type_name(ptype), v.to_display_string()),
        None => format!("#<{}>", poly_pvec_type_name(ptype)),
    }
}

/// Return a printable label for a polyglot immediate `obj`.
pub fn format_poly_imm(obj: Lisp_Object) -> String {
    match poly_imm_kind(obj) {
        Some((k, p)) => imm::format_imm(k, p),
        None => "#<poly:invalid-imm>".to_string(),
    }
}

/// Safe type name lookup for `Lisp_Type_Unused0` internal immediates (never dereferences memory).
#[inline]
pub fn poly_imm_type_name(obj: Lisp_Object) -> &'static str {
    match poly_imm_kind(obj) {
        Some((k, _)) => imm::imm_type_name(k),
        None => "poly-value",
    }
}

/// Return the canonical `cl-type-of` string for a polyglot immediate or pseudovector.
///
/// # Safety
/// If `obj` is `Lisp_Vectorlike`, it must point to a valid header.
pub unsafe fn type_name_for_object(obj: Lisp_Object) -> &'static str {
    if let Some((k, _)) = poly_imm_kind(obj) {
        return imm::imm_type_name(k);
    }
    if VECTORLIKEP(obj) {
        // SAFETY: `VECTORLIKEP(obj)` guarantees a readable pseudovector header.
        let ptype = unsafe { PSEUDOVECTOR_TYPE(XVECTOR(obj)) };
        return poly_pvec_type_name(ptype);
    }
    "poly-value"
}

/// Compile JavaScript source into a [`BytecodeProto`] (feature-safe wrapper for downstream crates).
pub fn compile_js_source(id: u64, name: &str, source: &str) -> Result<BytecodeProto, String> {
    #[cfg(feature = "poly_js")]
    {
        js_compile::compile_js_source(id, name, source)
    }
    #[cfg(not(feature = "poly_js"))]
    {
        let _ = (id, name, source);
        Err("poly_js feature is disabled in this build".to_string())
    }
}

/// Compile TypeScript source with parse-time type erasure into a [`BytecodeProto`].
pub fn compile_ts_source(id: u64, name: &str, source: &str) -> Result<BytecodeProto, String> {
    #[cfg(feature = "poly_js")]
    {
        js_compile::compile_ts_source(id, name, source)
    }
    #[cfg(not(feature = "poly_js"))]
    {
        let _ = (id, name, source);
        Err("poly_js feature is disabled in this build".to_string())
    }
}

/// Process-wide default platform bridge installed by `crates/lisp` so every
/// isolate (including isolates created before or on other threads) resolves
/// `node:*`, `wintercg`, and `module_loader` consistently.
fn default_platform_bridge_slot()
-> &'static std::sync::RwLock<Option<Arc<dyn interp::PolyPlatformBridge>>> {
    static SLOT: std::sync::OnceLock<
        std::sync::RwLock<Option<Arc<dyn interp::PolyPlatformBridge>>>,
    > = std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::RwLock::new(None))
}

/// Return the currently registered default platform bridge, if any.
pub fn default_platform_bridge() -> Option<Arc<dyn interp::PolyPlatformBridge>> {
    default_platform_bridge_slot()
        .read()
        .ok()
        .and_then(|g| g.clone())
}

/// Install a safe platform bridge (`crates/lisp`: `module_loader`, `wintercg`, `node:*`)
/// onto the active isolate's [`PolyHeap`] and as the default for all isolates.
pub fn install_platform_bridge(bridge: Arc<dyn interp::PolyPlatformBridge>) {
    if let Ok(mut g) = default_platform_bridge_slot().write() {
        *g = Some(Arc::clone(&bridge));
    }
    with_poly_state(|s| {
        s.heap.platform_bridge = Some(bridge);
    });
}

/// Install a safe VM host bridge (`femacs.*` SDK) onto the active isolate's [`PolyHeap`].
pub fn install_vm_bridge(bridge: Arc<dyn interp::PolyVmBridge>) {
    with_poly_state(|s| {
        s.heap.vm_bridge = Some(bridge);
    });
}

/// Upper bound on each argument accepted at the host bytecode boundary.
const MAX_STRICT_INT: i64 = 1_000_000_000;

/// Prove that each intermediate stays in the native signed integer domain.
/// A bound on inputs alone does not cover repeated multiplication. Only
/// straight-line integer returns are compatible with both native entry ABIs.
fn bounded_integer_body(proto: &BytecodeProto) -> Option<()> {
    let mut bounds = vec![None; proto.register_count as usize];
    bounds.get_mut(..proto.param_count as usize)?.fill(Some(MAX_STRICT_INT));
    let (last, ops) = proto.ops.split_last()?;
    for op in ops {
        let read = |reg: u16| bounds.get(reg as usize).copied().flatten();
        let (dst, bound) = match *op {
            Op::LoadConst { dst, idx } => match proto.consts.get(idx as usize)? {
                Constant::Int(n) => (dst, n.checked_abs()?),
                _ => return None,
            },
            Op::Move { dst, src } | Op::Neg { dst, src } => (dst, read(src)?),
            Op::Add { dst, lhs, rhs, .. } | Op::Sub { dst, lhs, rhs, .. } => {
                (dst, read(lhs)?.checked_add(read(rhs)?)?)
            }
            Op::Mul { dst, lhs, rhs, .. } => (dst, read(lhs)?.checked_mul(read(rhs)?)?),
            _ => return None,
        };
        *bounds.get_mut(dst as usize)? = Some(bound);
    }
    let Op::Return { src } = *last else { return None };
    bounds.get(src as usize).copied().flatten().map(|_| ())
}

/// Keep only small immutable scripts. Nested functions have observable identity
/// and prototype properties keyed by their compile-time IDs on this heap.
const SCRIPT_CACHE_SLOTS: usize = 16;
struct CachedScript {
    language: FrontendLang,
    source: Box<str>,
    proto: Arc<BytecodeProto>,
    integer_body: bool,
}

impl IsolatePolyState {
    fn eval_script(
        &mut self,
        language: FrontendLang,
        name: &str,
        source: &str,
        compile: fn(u64, &str, &str) -> Result<BytecodeProto, String>,
    ) -> Result<PolyValue, String> {
        let hit = self.scripts.iter().position(|entry| {
            entry.language == language && entry.proto.name == name && entry.source.as_ref() == source
        });
        let (proto, integer_body) = if let Some(index) = hit {
            self.scripts[..=index].rotate_right(1);
            let entry = &self.scripts[0];
            (Arc::clone(&entry.proto), entry.integer_body)
        } else {
            let proto = Arc::new(compile(self.heap.alloc_id(), name, source)?);
            let cacheable = source.len() <= 32 * 1024 && name.len() <= 1024
                && proto.ops.len() <= 4096
                && !proto.consts.iter().any(|c| matches!(c, Constant::Proto(_)));
            let integer_body = cacheable && bounded_integer_body(&proto).is_some();
            if cacheable {
                if self.scripts.len() == SCRIPT_CACHE_SLOTS {
                    if let Some(old) = self.scripts.pop() {
                        self.heap.feedback.remove(&old.proto.id);
                        self.sparkplug.invalidate(old.proto.id);
                        self.maglev.invalidate(old.proto.id);
                    }
                }
                self.scripts.insert(0, CachedScript {
                    language,
                    source: source.into(),
                    proto: Arc::clone(&proto),
                    integer_body,
                });
            }
            (proto, integer_body)
        };
        // Repeated evaluations must never turn booleans into integers or
        // bypass mutable globals, calls, exceptions, or loop step limits.
        let mode = if integer_body || self.engine_mode == EngineMode::Legacy {
            self.engine_mode
        } else {
            EngineMode::PolyTier0
        };
        engine_switch::dispatch_proto(
            mode,
            &mut self.heap,
            &mut self.sparkplug,
            &mut self.maglev,
            &mut self.stats,
            proto,
            &[],
            &[],
        )
    }
}

/// Evaluate JavaScript source on the active isolate's polyglot engine.
pub fn eval_js_active(name: &str, source: &str) -> Result<PolyValue, String> {
    with_poly_state(|s| s.eval_script(FrontendLang::JavaScript, name, source, compile_js_source))
}

/// Evaluate TypeScript source (parse-time type erasure) on the active isolate's polyglot engine.
pub fn eval_ts_active(name: &str, source: &str) -> Result<PolyValue, String> {
    with_poly_state(|s| s.eval_script(FrontendLang::TypeScript, name, source, compile_ts_source))
}

/// Evaluate an Eliscript native IR S-expression bundle on the active isolate's polyglot engine.
pub fn eval_eli_ir_active(name: &str, bundle: &str) -> Result<PolyValue, String> {
    with_poly_state(|s| {
        let id = s.heap.alloc_id();
        let proto = eli_compile::compile_eli_sexpr(id, name, bundle)?;
        engine_switch::dispatch_proto(
            s.engine_mode,
            &mut s.heap,
            &mut s.sparkplug,
            &mut s.maglev,
            &mut s.stats,
            Arc::new(proto),
            &[],
            &[],
        )
    })
}

/// Cooperate with the host VM's `(garbage-collect)` by scavenging dead `PolyHeap`
/// objects (keeping all live `pvec_arena` handles rooted) and advancing one bounded
/// incremental Major GC slice.
pub fn on_host_gc_collect() {
    if is_in_poly_state() {
        return;
    }
    with_poly_state(|s| {
        let extra: Vec<PolyValue> = s.pvec_arena.values().map(|e| e.value.clone()).collect();
        let refs: Vec<&PolyValue> = extra.iter().collect();
        let _ = s.heap.run_minor_gc(&[], &refs);
        let _ = s
            .heap
            .gc
            .major_collect_slice(gc::scavenger::MAJOR_GC_SLICE_BUDGET_US);
        // Prevent pointer-reuse ABA across host GC cycles.
        s.elc_proto_cache.clear();
    });
}

/// Global lock-free hint counter for pending JS/TS Promise microtasks or timers.
static PENDING_ASYNC_WORK: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Notify the host event-loop pump that async work is queued on an isolate.
#[inline]
pub fn notify_pending_async_work(delta: usize) {
    PENDING_ASYNC_WORK.fetch_add(delta, std::sync::atomic::Ordering::Release);
}

/// Drain up to `max_steps` cooperative microtasks / due timers on the active isolate.
/// Returns `0` in a single relaxed atomic load when no async work is pending.
pub fn drain_active_microtasks_bounded(max_steps: usize) -> usize {
    if is_in_poly_state() {
        return 0;
    }
    if PENDING_ASYNC_WORK.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        return 0;
    }
    with_poly_state(|s| {
        let drained = interp::drain_microtasks_exec(&mut s.heap, max_steps);
        if s.heap.event_loop.microtasks.is_empty() {
            PENDING_ASYNC_WORK.store(0, std::sync::atomic::Ordering::Release);
        }
        drained
    })
}

/// A directly evaluable closure can pay for native compilation later than
/// an interpreted one. This is a scheduling hint only. The execution path
/// must still validate the live code, constants and arguments on every hit.
#[cfg(feature = "cranelift_jit")]
pub(crate) fn warming_affine_closure(fun: Lisp_Object, epoch: u64, calls: u16) -> bool {
    if u32::from(calls) >= feedback::MAGLEV_THRESHOLD || is_in_poly_state() {
        return false;
    }
    with_poly_state(|s| {
        s.engine_mode == EngineMode::PolyFull
            && s.elc_proto_cache.get(&(fun as usize)).is_some_and(|entry| {
                entry.epoch == epoch && entry.affine.is_some()
            })
    })
}

/// Attempt to execute a pure fixed-arity `.elc` closure on the unified polyglot engine
/// (`Tier 0 -> Tier 1 Sparkplug -> Tier 2 Maglev + Cranelift`).
///
/// Returns `None` immediately when `engine_mode == EngineMode::Legacy` or when the closure
/// uses any side-effecting / dynamic-binding / non-scalar opcode, falling back seamlessly
/// to the ported bytecode interpreter with zero semantic drift.
///
/// # Safety
/// Caller is `exec_byte_code` on the active Lisp thread holding a valid `CLOSUREP(fun)`
/// and `nargs` live arguments at `args`.
pub unsafe fn try_exec_elc_closure(
    fun: Lisp_Object,
    args_template: ptrdiff_t,
    nargs: ptrdiff_t,
    args: *mut Lisp_Object,
    bytestr_epoch: u64,
) -> Option<Lisp_Object> {
    if is_in_poly_state() || nargs < 0 || args_template < 0 {
        return None;
    }
    // Only intercept fixed-arity closures: min == max == nargs, no &rest (bit 7 == 0).
    let raw_t = args_template as usize;
    let min_args = raw_t & 0x7f;
    let max_args = raw_t >> 8;
    let has_rest = (raw_t & 0x80) != 0;
    if has_rest || min_args != max_args || min_args != (nargs as usize) {
        return None;
    }
    let result = with_poly_state(|s| {
        if s.engine_mode == EngineMode::Legacy {
            return None;
        }
        // SAFETY: the caller has verified this closure and argument frame.
        // No Lisp allocations occur while the isolate state is borrowed.
        unsafe { exec_integer_body(s, fun, min_args as u16, args, bytestr_epoch) }
    })?;
    // SAFETY: box only after releasing the isolate borrow; this may allocate.
    Some(unsafe { make_int(result as intmax_t) })
}

/// # Safety
/// Same as try_exec_elc_closure, with exactly arity live argument slots.
unsafe fn exec_integer_body(
    s: &mut IsolatePolyState,
    fun: Lisp_Object,
    arity: u16,
    args: *mut Lisp_Object,
    bytestr_epoch: u64,
) -> Option<i64> {
    // SAFETY: verified closure on the owning Lisp thread.
    let (bs_obj, vec_obj) = unsafe {
        (AREF(fun, CLOSURE_CODE as isize), AREF(fun, CLOSURE_CONSTANTS as isize))
    };
    if !STRINGP(bs_obj) || STRING_MULTIBYTE(bs_obj) || !VECTORP(vec_obj) {
        return None;
    }
    let bounded = |a| {
        if !FIXNUMP(a) {
            return None;
        }
        let v = XFIXNUM(a) as i64;
        (-MAX_STRICT_INT..=MAX_STRICT_INT).contains(&v).then_some(v)
    };
    // SAFETY: the closure has a unibyte code string and constant vector. Only
    // stack/ordinary Rust allocations occur before returning to the caller.
    let (live_code, vlen) = unsafe {
        (
            core::slice::from_raw_parts(SDATA(bs_obj) as *const u8, SBYTES(bs_obj).max(0) as usize),
            ASIZE(vec_obj).max(0) as usize,
        )
    };
    if vlen > 64 {
        return None;
    }
    let key = fun as usize;
    let entry = s.elc_proto_cache.get(&key).filter(|entry| {
        entry.epoch == bytestr_epoch
            && entry.min_args == arity
            && entry.code.as_slice() == live_code
            && entry.consts.len() == vlen
            && entry.consts.iter().enumerate().all(|(i, &expected)| {
                // SAFETY: cached length equals the current vector length.
                bounded(unsafe { AREF(vec_obj, i as isize) }) == Some(expected)
            })
    });
    let entry = if let Some(hit) = entry {
        hit
    } else {
        let mut values = Vec::with_capacity(vlen);
        for i in 0..vlen {
            // SAFETY: i is strictly within the current vector.
            values.push(bounded(unsafe { AREF(vec_obj, i as isize) })?);
        }
        if s.elc_proto_cache.contains_key(&key) {
            s.stats.elc_watchpoint_invalidations =
                s.stats.elc_watchpoint_invalidations.saturating_add(1);
        }
        let consts: Vec<_> = values.iter().copied().map(Constant::Int).collect();
        let compiled = elc_transpile::transpile_elc_strict(
            s.heap.alloc_id(), "<elc-closure>", arity, live_code, &consts,
        )
        .filter(|proto| bounded_integer_body(proto).is_some());
        if compiled.is_some() {
            s.stats.elc_poly_compiles = s.stats.elc_poly_compiles.saturating_add(1);
        }
        s.elc_proto_cache.insert(key, ElcCacheEntry {
            epoch: bytestr_epoch,
            min_args: arity,
            code: live_code.to_vec(),
            consts: values,
            affine: compiled.as_ref().and_then(Affine::analyze),
            proto: compiled.map(Arc::new),
        });
        s.elc_proto_cache.get(&key)?
    };
    let proto = entry.proto.as_ref()?;
    let arg = |i: usize| {
        if i >= arity as usize {
            return None;
        }
        // SAFETY: arity was checked against the caller's live argument count.
        bounded(unsafe { *args.add(i) })
    };
    if s.engine_mode == EngineMode::PolyFull {
        if let Some(affine) = entry.affine {
            let value = affine.eval(arg(0)?, if arity == 2 { arg(1)? } else { 0 })?;
            s.elc_affine_runs = s.elc_affine_runs.saturating_add(1);
            s.stats.elc_poly_runs = s.stats.elc_poly_runs.saturating_add(1);
            return Some(value);
        }
    }
    let mut inline = [const { PolyValue::Nil }; 4];
    let mut overflow;
    let poly_args = if let Some(slots) = inline.get_mut(..arity as usize) {
        slots
    } else {
        overflow = vec![PolyValue::Nil; arity as usize];
        &mut overflow[..]
    };
    for (i, slot) in poly_args.iter_mut().enumerate() {
        *slot = PolyValue::Int(arg(i)?);
    }
    let value = engine_switch::dispatch_proto(
        s.engine_mode,
        &mut s.heap,
        &mut s.sparkplug,
        &mut s.maglev,
        &mut s.stats,
        Arc::clone(proto),
        poly_args,
        &[],
    ).ok()?;
    let PolyValue::Int(n) = value else { return None };
    s.stats.elc_poly_runs = s.stats.elc_poly_runs.saturating_add(1);
    Some(n)
}

/// Bridge a [`PolyValue`] into a tagged `Lisp_Object` (primitives & persistent handles).
///
/// # Safety
/// Must be called on an active Lisp thread holding the VM lock.
pub unsafe fn poly_value_to_lisp(val: &PolyValue) -> Lisp_Object {
    // SAFETY: Caller holds VM lock on an active Lisp thread.
    unsafe {
        match val {
            PolyValue::Nil => Qnil(),
            PolyValue::Bool(true) => Qt(),
            PolyValue::Bool(false) => Qnil(),
            PolyValue::Imm(k, p) => make_poly_imm(*k, *p),
            PolyValue::Int(n) => make_int(*n as intmax_t),
            PolyValue::Float(f) => make_float(*f),
            PolyValue::Str(s) => {
                let text = s.to_owned_string();
                let ptr = text.as_ptr() as *const core::ffi::c_char;
                make_string(ptr, text.len() as ptrdiff_t)
            }
            PolyValue::Symbol(s) => intern_utf8_bytes(s.as_bytes()),
            PolyValue::PVec(_) => {
                allocate_poly_pvec(pvec_type::PVEC_PERSISTENT_VEC, val.clone(), Qnil())
            }
            PolyValue::PHamt(_) => {
                allocate_poly_pvec(pvec_type::PVEC_PERSISTENT_HAMT, val.clone(), Qnil())
            }
            PolyValue::PList(_) => {
                allocate_poly_pvec(pvec_type::PVEC_PERSISTENT_LIST, val.clone(), Qnil())
            }
            PolyValue::PQueue(_) => {
                allocate_poly_pvec(pvec_type::PVEC_PERSISTENT_QUEUE, val.clone(), Qnil())
            }
            PolyValue::Object(_) => {
                allocate_poly_pvec(pvec_type::PVEC_POLY_OBJECT, val.clone(), Qnil())
            }
            PolyValue::Array(_) => {
                allocate_poly_pvec(pvec_type::PVEC_JS_ARRAY, val.clone(), Qnil())
            }
            PolyValue::ArrayBuffer(_) => {
                allocate_poly_pvec(pvec_type::PVEC_ARRAY_BUFFER, val.clone(), Qnil())
            }
            PolyValue::TypedArray(_) => {
                allocate_poly_pvec(pvec_type::PVEC_TYPED_ARRAY, val.clone(), Qnil())
            }
            PolyValue::RegExp(_) => {
                allocate_poly_pvec(pvec_type::PVEC_REGEXP, val.clone(), Qnil())
            }
            PolyValue::Promise(_) => {
                allocate_poly_pvec(pvec_type::PVEC_PROMISE, val.clone(), Qnil())
            }
            PolyValue::AsyncScope(_) => {
                allocate_poly_pvec(pvec_type::PVEC_ASYNC_SCOPE, val.clone(), Qnil())
            }
            PolyValue::ModuleNs(_) => {
                allocate_poly_pvec(pvec_type::PVEC_MODULE_NS, val.clone(), Qnil())
            }
            PolyValue::WeakRef(_) => {
                allocate_poly_pvec(pvec_type::PVEC_WEAK_REF, val.clone(), Qnil())
            }
            PolyValue::PSet(_) => {
                allocate_poly_pvec(pvec_type::PVEC_PERSISTENT_HAMT, val.clone(), Qnil())
            }
            PolyValue::Cell(_) | PolyValue::Generator(_) | PolyValue::Iterator(_) => {
                allocate_poly_pvec(pvec_type::PVEC_POLY_OBJECT, val.clone(), Qnil())
            }
            PolyValue::Cons(pair) => {
                let car = poly_value_to_lisp(&pair.0);
                let cdr = poly_value_to_lisp(&pair.1);
                Fcons(car, cdr)
            }
            PolyValue::Closure(_) | PolyValue::Builtin(_) => {
                allocate_poly_pvec(pvec_type::PVEC_PROTO_TABLE, val.clone(), Qnil())
            }
        }
    }
}
