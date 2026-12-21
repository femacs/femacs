#![forbid(unsafe_code)]
//! Dependency invalidation sets (`WatchpointSet`) for speculative JIT guards.
//!
//! Includes a global lock-free fast-path atomic counter (`ACTIVE_WATCHPOINTS`):
//! when zero watchpoints are subscribed to VM symbol functions, calling
//! [`notify_symbol_fn_ptr`] from `set_symbol_function` executes a single relaxed
//! atomic load (~1 ns) with zero lock contention.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Global count of active subscribed symbol-function/bytecode/shape watchpoints.
static ACTIVE_WATCHPOINTS: AtomicU64 = AtomicU64::new(0);
/// Global monotonic invalidation epoch bumped whenever any VM watchpoint fires.
static GLOBAL_INVALIDATION_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Lock-free fixed epoch slot table read directly by Cranelift-compiled Maglev code.
/// Zero `static mut`, zero locks: inline native code emits a single `load(I64, addr)` + `cmp`.
const WP_EPOCH_SLOTS: usize = 1024;
#[allow(clippy::declare_interior_mutable_const)]
const ZERO_ATOMIC_U64: AtomicU64 = AtomicU64::new(0);
static WP_EPOCHS: [AtomicU64; WP_EPOCH_SLOTS] = [ZERO_ATOMIC_U64; WP_EPOCH_SLOTS];

#[inline]
fn wp_epoch_slot(raw: usize) -> usize {
    raw.wrapping_mul(0x9E37_79B9_7F4A_7C15_usize) % WP_EPOCH_SLOTS
}

/// Return `(slot_addr, expected_epoch)` for a [`WatchpointId`] suitable for inline JIT guards.
#[inline]
pub fn epoch_slot_addr(id: WatchpointId) -> (usize, u64) {
    let slot = wp_epoch_slot(id.0 as usize);
    let atomic = &WP_EPOCHS[slot];
    (atomic as *const AtomicU64 as usize, atomic.load(Ordering::Acquire))
}

/// Return `(slot_addr, expected_epoch)` for a [`WatchpointKey`] suitable for inline JIT guards.
#[inline]
pub fn epoch_slot_addr_for_key(key: &WatchpointKey) -> (usize, u64) {
    let raw = match key {
        WatchpointKey::SymbolFnPtr(p) => *p,
        WatchpointKey::SymbolFn(s) => {
            s.bytes().fold(0xcbf2_9ce4_8422_2325_usize, |h, b| {
                (h ^ (b as usize)).wrapping_mul(0x100_0000_01b3)
            })
        }
        WatchpointKey::ModuleBinding { module: m, name: e } => {
            m.bytes().chain(e.bytes()).fold(0x811c_9dc5_usize, |h, b| {
                (h ^ (b as usize)).wrapping_mul(0x0100_0193)
            })
        }
        WatchpointKey::ShapeProto(sid) => (*sid as usize).wrapping_add(0x5000_0001),
        WatchpointKey::BytecodeMutation(bid) => (*bid as usize).wrapping_add(0x7000_0001),
        WatchpointKey::GlobalConst(s) => s
            .bytes()
            .fold(0x9e37_79b9_usize, |h, b| (h ^ (b as usize)).wrapping_mul(0x0100_0193)),
    };
    let slot = wp_epoch_slot(raw);
    let atomic = &WP_EPOCHS[slot];
    (atomic as *const AtomicU64 as usize, atomic.load(Ordering::Acquire))
}

/// Bump the lock-free atomic epoch slot for a [`WatchpointId`].
#[inline]
pub fn bump_epoch_slot(id: WatchpointId) {
    let slot = wp_epoch_slot(id.0 as usize);
    WP_EPOCHS[slot].fetch_add(1, Ordering::Release);
}

/// Bump the lock-free atomic epoch slot for a [`WatchpointKey`].
#[inline]
pub fn bump_epoch_slot_for_key(key: &WatchpointKey) {
    let (addr, _) = epoch_slot_addr_for_key(key);
    let _ = addr;
    let raw = match key {
        WatchpointKey::SymbolFnPtr(p) => *p,
        WatchpointKey::SymbolFn(s) => {
            s.bytes().fold(0xcbf2_9ce4_8422_2325_usize, |h, b| {
                (h ^ (b as usize)).wrapping_mul(0x100_0000_01b3)
            })
        }
        WatchpointKey::ModuleBinding { module: m, name: e } => {
            m.bytes().chain(e.bytes()).fold(0x811c_9dc5_usize, |h, b| {
                (h ^ (b as usize)).wrapping_mul(0x0100_0193)
            })
        }
        WatchpointKey::ShapeProto(sid) => (*sid as usize).wrapping_add(0x5000_0001),
        WatchpointKey::BytecodeMutation(bid) => (*bid as usize).wrapping_add(0x7000_0001),
        WatchpointKey::GlobalConst(s) => s
            .bytes()
            .fold(0x9e37_79b9_usize, |h, b| (h ^ (b as usize)).wrapping_mul(0x0100_0193)),
    };
    WP_EPOCHS[wp_epoch_slot(raw)].fetch_add(1, Ordering::Release);
}

/// Monotonic invalidation log for cross-hook VM symbol/bytecode/shape invalidation.
struct GlobalInvalidationHub {
    symbol_fn_versions: HashMap<usize, u64>,
    bytecode_versions: HashMap<u32, u64>,
    shape_proto_versions: HashMap<u32, u64>,
    subscribed_syms: HashSet<usize>,
    subscribed_bytecodes: HashSet<u32>,
    subscribed_shapes: HashSet<u32>,
    symbol_fn_fired_count: u64,
    bytecode_fired_count: u64,
    shape_proto_fired_count: u64,
}

impl GlobalInvalidationHub {
    fn new() -> Self {
        Self {
            symbol_fn_versions: HashMap::new(),
            bytecode_versions: HashMap::new(),
            shape_proto_versions: HashMap::new(),
            subscribed_syms: HashSet::new(),
            subscribed_bytecodes: HashSet::new(),
            subscribed_shapes: HashSet::new(),
            symbol_fn_fired_count: 0,
            bytecode_fired_count: 0,
            shape_proto_fired_count: 0,
        }
    }
}

fn global_hub() -> &'static Mutex<GlobalInvalidationHub> {
    static HUB: OnceLock<Mutex<GlobalInvalidationHub>> = OnceLock::new();
    HUB.get_or_init(|| Mutex::new(GlobalInvalidationHub::new()))
}

/// Fast-path hook invoked from `lisp-vm`'s `set_symbol_function`.
#[inline]
pub fn notify_symbol_fn_ptr(sym_ptr: usize) {
    WP_EPOCHS[wp_epoch_slot(sym_ptr)].fetch_add(1, Ordering::Release);
    if ACTIVE_WATCHPOINTS.load(Ordering::Relaxed) == 0 {
        return;
    }
    if let Ok(mut hub) = global_hub().lock() {
        if hub.subscribed_syms.contains(&sym_ptr) {
            let epoch = GLOBAL_INVALIDATION_EPOCH.fetch_add(1, Ordering::Release) + 1;
            hub.symbol_fn_versions.insert(sym_ptr, epoch);
            hub.symbol_fn_fired_count = hub.symbol_fn_fired_count.saturating_add(1);
        }
    }
}

/// Fast-path hook invoked when a bytecode object or its constant vector mutates.
#[inline]
pub fn notify_bytecode_mutation(bytecode_id: u32) {
    WP_EPOCHS[wp_epoch_slot((bytecode_id as usize).wrapping_add(0x7000_0001))]
        .fetch_add(1, Ordering::Release);
    if ACTIVE_WATCHPOINTS.load(Ordering::Relaxed) == 0 {
        return;
    }
    if let Ok(mut hub) = global_hub().lock() {
        if hub.subscribed_bytecodes.contains(&bytecode_id) {
            let epoch = GLOBAL_INVALIDATION_EPOCH.fetch_add(1, Ordering::Release) + 1;
            hub.bytecode_versions.insert(bytecode_id, epoch);
            hub.bytecode_fired_count = hub.bytecode_fired_count.saturating_add(1);
        }
    }
}

/// Fast-path hook invoked when a shape prototype chain mutates.
#[inline]
pub fn notify_shape_proto_mutation(shape_id: u32) {
    WP_EPOCHS[wp_epoch_slot((shape_id as usize).wrapping_add(0x5000_0001))]
        .fetch_add(1, Ordering::Release);
    if ACTIVE_WATCHPOINTS.load(Ordering::Relaxed) == 0 {
        return;
    }
    if let Ok(mut hub) = global_hub().lock() {
        if hub.subscribed_shapes.contains(&shape_id) {
            let epoch = GLOBAL_INVALIDATION_EPOCH.fetch_add(1, Ordering::Release) + 1;
            hub.shape_proto_versions.insert(shape_id, epoch);
            hub.shape_proto_fired_count = hub.shape_proto_fired_count.saturating_add(1);
        }
    }
}

/// Register interest in a VM symbol pointer so future `set_symbol_function` calls bump its epoch.
pub fn watch_symbol_fn_ptr(sym_ptr: usize) -> u64 {
    if let Ok(mut hub) = global_hub().lock() {
        if hub.subscribed_syms.insert(sym_ptr) {
            ACTIVE_WATCHPOINTS.fetch_add(1, Ordering::Release);
        }
        *hub.symbol_fn_versions.get(&sym_ptr).unwrap_or(&0)
    } else {
        0
    }
}

/// Register interest in a bytecode object ID for runtime self-modification detection.
pub fn watch_bytecode_id(bytecode_id: u32) -> u64 {
    if let Ok(mut hub) = global_hub().lock() {
        if hub.subscribed_bytecodes.insert(bytecode_id) {
            ACTIVE_WATCHPOINTS.fetch_add(1, Ordering::Release);
        }
        *hub.bytecode_versions.get(&bytecode_id).unwrap_or(&0)
    } else {
        0
    }
}

/// Register interest in a shape prototype ID for prototype-chain watchpoints.
pub fn watch_shape_proto(shape_id: u32) -> u64 {
    if let Ok(mut hub) = global_hub().lock() {
        if hub.subscribed_shapes.insert(shape_id) {
            ACTIVE_WATCHPOINTS.fetch_add(1, Ordering::Release);
        }
        *hub.shape_proto_versions.get(&shape_id).unwrap_or(&0)
    } else {
        0
    }
}

/// Query current invalidation version for a watched symbol function pointer.
pub fn symbol_fn_version(sym_ptr: usize) -> u64 {
    if ACTIVE_WATCHPOINTS.load(Ordering::Relaxed) == 0 {
        return 0;
    }
    global_hub()
        .lock()
        .ok()
        .and_then(|h| h.symbol_fn_versions.get(&sym_ptr).copied())
        .unwrap_or(0)
}

/// Query current invalidation version for a watched bytecode ID.
pub fn bytecode_version(bytecode_id: u32) -> u64 {
    if ACTIVE_WATCHPOINTS.load(Ordering::Relaxed) == 0 {
        return 0;
    }
    global_hub()
        .lock()
        .ok()
        .and_then(|h| h.bytecode_versions.get(&bytecode_id).copied())
        .unwrap_or(0)
}

/// Query current invalidation version for a watched shape prototype ID.
pub fn shape_proto_version(shape_id: u32) -> u64 {
    if ACTIVE_WATCHPOINTS.load(Ordering::Relaxed) == 0 {
        return 0;
    }
    global_hub()
        .lock()
        .ok()
        .and_then(|h| h.shape_proto_versions.get(&shape_id).copied())
        .unwrap_or(0)
}

/// Current global invalidation epoch.
#[inline]
pub fn global_invalidation_epoch() -> u64 {
    GLOBAL_INVALIDATION_EPOCH.load(Ordering::Acquire)
}

/// Diagnostic snapshot of global watchpoint invalidation counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlobalWatchpointStats {
    pub active_watchpoints: u64,
    pub symbol_fn_fired: u64,
    pub bytecode_fired: u64,
    pub shape_proto_fired: u64,
    pub epoch: u64,
}

pub fn global_watchpoint_stats() -> GlobalWatchpointStats {
    let active = ACTIVE_WATCHPOINTS.load(Ordering::Relaxed);
    let epoch = GLOBAL_INVALIDATION_EPOCH.load(Ordering::Acquire);
    if let Ok(hub) = global_hub().lock() {
        GlobalWatchpointStats {
            active_watchpoints: active,
            symbol_fn_fired: hub.symbol_fn_fired_count,
            bytecode_fired: hub.bytecode_fired_count,
            shape_proto_fired: hub.shape_proto_fired_count,
            epoch,
        }
    } else {
        GlobalWatchpointStats {
            active_watchpoints: active,
            epoch,
            ..Default::default()
        }
    }
}

/// Structured key identifying a watchpoint across Tier 1/Tier 2 code and the VM.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WatchpointKey {
    SymbolFn(String),
    SymbolFnPtr(usize),
    ModuleBinding { module: String, name: String },
    ShapeProto(u32),
    BytecodeMutation(u32),
    GlobalConst(String),
}

impl WatchpointKey {
    pub fn to_label(&self) -> String {
        match self {
            Self::SymbolFn(s) => format!("symfn:{s}"),
            Self::SymbolFnPtr(p) => format!("symfnptr:{p:#x}"),
            Self::ModuleBinding { module, name } => format!("mod:{module}:{name}"),
            Self::ShapeProto(id) => format!("shape_proto:{id}"),
            Self::BytecodeMutation(id) => format!("bytecode:{id}"),
            Self::GlobalConst(name) => format!("global:{name}"),
        }
    }
}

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

    #[inline]
    pub fn is_valid(&self) -> bool {
        self.state != WatchpointState::Invalidated
    }

    #[inline]
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }
}

/// Per-isolate registry managing named, keyed, and anonymous [`WatchpointSet`] instances.
#[derive(Clone, Debug, Default)]
pub struct WatchpointRegistry {
    sets: Vec<WatchpointSet>,
    by_label: HashMap<String, WatchpointId>,
    invalidated_codes: HashSet<CodeId>,
}

impl WatchpointRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn alloc(&mut self, label: impl Into<String>) -> WatchpointId {
        let id = WatchpointId(self.sets.len() as u32);
        self.sets.push(WatchpointSet::new(id, label.into()));
        id
    }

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

    pub fn intern_key(&mut self, key: &WatchpointKey) -> WatchpointId {
        match key {
            WatchpointKey::SymbolFnPtr(p) => {
                watch_symbol_fn_ptr(*p);
            }
            WatchpointKey::BytecodeMutation(id) => {
                watch_bytecode_id(*id);
            }
            WatchpointKey::ShapeProto(id) => {
                watch_shape_proto(*id);
            }
            _ => {}
        }
        self.intern(key.to_label())
    }

    #[inline]
    pub fn get(&self, id: WatchpointId) -> Option<&WatchpointSet> {
        self.sets.get(id.0 as usize)
    }

    pub fn mark_intact(&mut self, id: WatchpointId) {
        if let Some(set) = self.sets.get_mut(id.0 as usize) {
            if set.state == WatchpointState::Clear {
                set.state = WatchpointState::Intact;
            }
        }
    }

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

    /// Fire `id`, returning every subscribed [`CodeId`] to deoptimize.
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

    pub fn fire_label(&mut self, label: &str) -> Vec<CodeId> {
        match self.by_label.get(label).copied() {
            Some(id) => self.fire(id),
            None => Vec::new(),
        }
    }

    pub fn fire_key(&mut self, key: &WatchpointKey) -> Vec<CodeId> {
        match key {
            WatchpointKey::SymbolFnPtr(p) => notify_symbol_fn_ptr(*p),
            WatchpointKey::BytecodeMutation(id) => notify_bytecode_mutation(*id),
            WatchpointKey::ShapeProto(id) => notify_shape_proto_mutation(*id),
            _ => {}
        }
        self.fire_label(&key.to_label())
    }

    #[inline]
    pub fn is_code_invalidated(&self, code_id: CodeId) -> bool {
        self.invalidated_codes.contains(&code_id)
    }

    pub fn clear_code_invalidation(&mut self, code_id: CodeId) {
        self.invalidated_codes.remove(&code_id);
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.sets.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    pub fn invalidated_count(&self) -> usize {
        self.sets
            .iter()
            .filter(|s| s.state == WatchpointState::Invalidated)
            .count()
    }
}
