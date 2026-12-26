#![forbid(unsafe_code)]
//! Tier 0 register-bytecode interpreter with inline-cache feedback collection.

use std::collections::HashMap;
use std::sync::Arc;

use super::bytecode::{BytecodeProto, Constant, Op};
use super::collections::{
    PersistentHamt, PersistentList, PersistentQueue, PersistentSet, PersistentVec,
};
use super::event_loop::EventLoopState;
use super::feedback::{FeedbackVector, TypeFeedback};
use super::gc::card_table::CardTable;
use super::gc::handles::GcObjRef;
use super::gc::scavenger::PolyGcState;
use super::gc::shared_space::SharedImmutableSpace;
use super::imm::ImmKind;
use super::js_builtins::{self, JsArrayData, JsRegExp};
use super::shape::{PolyObjectData, PropAttr, ShapeId, ShapeTable};
use super::string::PolyString;
use super::watchpoint::{CodeId, WatchpointId, WatchpointRegistry};

/// Safe host bridge installed by `crates/lisp` to wire `module_loader`, `wintercg`,
/// and all 16 `node:*` modules directly into JS/TS VM execution.
pub trait PolyPlatformBridge: Send + Sync {
    /// Resolve & load an ESM/CJS/`node:*` module specifier, returning a namespace/exports value.
    fn import_module(&self, heap: &mut PolyHeap, specifier: &str) -> Result<PolyValue, String>;
    /// Dispatch a WinterCG global call (e.g. `fetch`, `URL`, `TextEncoder`, `crypto.randomUUID`).
    fn call_wintercg(
        &self,
        heap: &mut PolyHeap,
        name: &str,
        args: &[PolyValue],
    ) -> Option<Result<PolyValue, String>>;
}

/// Safe VM bridge installed by `poly/subrs.rs` to wire live `femacs.*` SDK operations
/// (buffers, commands, hooks, markers, overlays, bidirectional eval, exception propagation).
pub trait PolyVmBridge: Send + Sync {
    /// Call a live Elisp/FEmacs primitive or registered function.
    fn call_elisp(
        &self,
        heap: &mut PolyHeap,
        name: &str,
        args: &[PolyValue],
    ) -> Result<PolyValue, String>;
    /// Evaluate Elisp source code and return the converted [`PolyValue`].
    fn eval_elisp(&self, heap: &mut PolyHeap, code: &str) -> Result<PolyValue, String>;
}

/// Saved state for a suspended ES generator (`function*` / `yield`).
#[derive(Clone, Debug)]
pub struct GeneratorState {
    pub frame: InterpFrame,
    pub done: bool,
    pub resume_reg: Option<u16>,
}

/// Iterator cursor backing `for..of`, spread, and destructuring.
#[derive(Clone, Debug)]
pub struct IteratorState {
    pub items: Vec<PolyValue>,
    pub index: usize,
}

/// Runtime value carried inside the unified polyglot engine across Tiers 0–2.
#[derive(Clone, Debug)]
pub enum PolyValue {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(PolyString),
    Symbol(String),
    Imm(ImmKind, u32),
    Cons(Arc<(PolyValue, PolyValue)>),
    Object(u64),
    Array(u64),
    ArrayBuffer(u64),
    TypedArray(u64),
    RegExp(u64),
    Promise(u64),
    AsyncScope(u64),
    ModuleNs(u64),
    WeakRef(u64),
    Cell(u32),
    Generator(u64),
    Iterator(u64),
    PVec(PersistentVec<PolyValue>),
    PHamt(PersistentHamt<String, PolyValue>),
    PSet(PersistentSet<String>),
    PList(PersistentList<PolyValue>),
    PQueue(PersistentQueue<PolyValue>),
    Closure(Arc<PolyClosure>),
    Builtin(String),
}

impl PolyValue {
    /// Convert to a JS/TS truthiness boolean.
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Nil => false,
            Self::Bool(b) => *b,
            Self::Int(n) => *n != 0,
            Self::Float(f) => *f != 0.0 && !f.is_nan(),
            Self::Str(s) => !s.is_empty(),
            Self::Imm(k, p) => k.is_js_truthy(*p),
            _ => true,
        }
    }

    /// Convert to JavaScript `typeof` string.
    pub fn js_typeof(&self) -> &'static str {
        match self {
            Self::Nil => "undefined",
            Self::Bool(_) => "boolean",
            Self::Int(_) | Self::Float(_) => "number",
            Self::Str(_) => "string",
            Self::Symbol(_) => "symbol",
            Self::Imm(k, _) => k.js_typeof(),
            Self::Closure(_) | Self::Builtin(_) => "function",
            _ => "object",
        }
    }

    /// Convert to a floating-point number (JS `ToNumber` subset).
    pub fn to_f64(&self) -> f64 {
        match self {
            Self::Int(n) => *n as f64,
            Self::Float(f) => *f,
            Self::Bool(true) | Self::Imm(ImmKind::JsTrue, _) => 1.0,
            Self::Bool(false) | Self::Imm(ImmKind::JsFalse, _) | Self::Imm(ImmKind::JsNull, _) => {
                0.0
            }
            Self::Str(s) => {
                let raw = s.to_owned_string();
                let t = raw.trim();
                if t.is_empty() {
                    return 0.0;
                }
                if t == "Infinity" || t == "+Infinity" {
                    return f64::INFINITY;
                }
                if t == "-Infinity" {
                    return f64::NEG_INFINITY;
                }
                if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    return i64::from_str_radix(hex, 16).map(|n| n as f64).unwrap_or(f64::NAN);
                }
                if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
                    return i64::from_str_radix(bin, 2).map(|n| n as f64).unwrap_or(f64::NAN);
                }
                if let Some(oct) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
                    return i64::from_str_radix(oct, 8).map(|n| n as f64).unwrap_or(f64::NAN);
                }
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
            _ => f64::NAN,
        }
    }

    /// Convert to display string (JS `ToString` subset).
    pub fn to_display_string(&self) -> String {
        match self {
            Self::Nil | Self::Imm(ImmKind::JsUndefined, _) => "undefined".to_string(),
            Self::Imm(ImmKind::JsNull, _) => "null".to_string(),
            Self::Imm(ImmKind::JsTrue, _) | Self::Bool(true) => "true".to_string(),
            Self::Imm(ImmKind::JsFalse, _) | Self::Bool(false) => "false".to_string(),
            Self::Imm(k, _) => k.display_name().to_string(),
            Self::Int(n) => n.to_string(),
            Self::Float(f) => {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{:.0}", f)
                } else {
                    f.to_string()
                }
            }
            Self::Str(s) => s.to_owned_string(),
            Self::Symbol(s) => s.clone(),
            Self::Object(id) => format!("[object #{id}]"),
            Self::Array(id) => format!("[array #{id}]"),
            Self::ArrayBuffer(id) => format!("[ArrayBuffer #{id}]"),
            Self::TypedArray(id) => format!("[TypedArray #{id}]"),
            Self::RegExp(id) => format!("[RegExp #{id}]"),
            Self::Promise(id) => format!("[Promise #{id}]"),
            Self::AsyncScope(id) => format!("[AsyncScope #{id}]"),
            Self::ModuleNs(id) => format!("[Module #{id}]"),
            Self::WeakRef(id) => format!("[WeakRef #{id}]"),
            Self::Cell(id) => format!("[Cell #{id}]"),
            Self::Generator(id) => format!("[Generator #{id}]"),
            Self::Iterator(id) => format!("[Iterator #{id}]"),
            Self::PVec(v) => format!("[pvec len={}]", v.len()),
            Self::PHamt(m) => format!("[phamt len={}]", m.len()),
            Self::PSet(s) => format!("[pset len={}]", s.len()),
            Self::PList(l) => format!("[plist len={}]", l.len()),
            Self::PQueue(q) => format!("[pqueue len={}]", q.len()),
            Self::Closure(c) => format!("[Function {}]", c.proto.name),
            Self::Builtin(name) => format!("[Builtin {name}]"),
            Self::Cons(_) => "[cons]".to_string(),
        }
    }

    /// Map runtime value to a [`TypeFeedback`] observation.
    pub fn feedback_type(&self) -> TypeFeedback {
        match self {
            Self::Int(_) => TypeFeedback::Int,
            Self::Float(_) => TypeFeedback::Float,
            Self::Str(_) => TypeFeedback::String,
            Self::Bool(_) | Self::Imm(ImmKind::JsTrue | ImmKind::JsFalse, _) => TypeFeedback::Bool,
            Self::Object(_) | Self::Array(_) | Self::PVec(_) | Self::PHamt(_) => {
                TypeFeedback::Object
            }
            _ => TypeFeedback::Any,
        }
    }

    /// JavaScript strict equality (`===`).
    pub fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nil, Self::Nil)
            | (Self::Nil, Self::Imm(ImmKind::JsUndefined, _))
            | (Self::Imm(ImmKind::JsUndefined, _), Self::Nil) => true,
            (Self::Imm(a, pa), Self::Imm(b, pb)) => a == b && pa == pb,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Bool(a), Self::Imm(ImmKind::JsTrue, _))
            | (Self::Imm(ImmKind::JsTrue, _), Self::Bool(a)) => *a,
            (Self::Bool(a), Self::Imm(ImmKind::JsFalse, _))
            | (Self::Imm(ImmKind::JsFalse, _), Self::Bool(a)) => !*a,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a == b,
            (Self::Int(a), Self::Float(b)) | (Self::Float(b), Self::Int(a)) => (*a as f64) == *b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Symbol(a), Self::Symbol(b)) => a == b,
            (Self::Object(a), Self::Object(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => a == b,
            (Self::Promise(a), Self::Promise(b)) => a == b,
            (Self::Builtin(a), Self::Builtin(b)) => a == b,
            (Self::Closure(a), Self::Closure(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Loose equality (`==`).
    pub fn loose_eq(&self, other: &Self) -> bool {
        if self.strict_eq(other) {
            return true;
        }
        match (self, other) {
            (Self::Nil, Self::Imm(ImmKind::JsNull | ImmKind::JsUndefined, _))
            | (Self::Imm(ImmKind::JsNull | ImmKind::JsUndefined, _), Self::Nil)
            | (Self::Imm(ImmKind::JsNull, _), Self::Imm(ImmKind::JsUndefined, _))
            | (Self::Imm(ImmKind::JsUndefined, _), Self::Imm(ImmKind::JsNull, _)) => true,
            (Self::Str(_), Self::Int(_) | Self::Float(_))
            | (Self::Int(_) | Self::Float(_), Self::Str(_)) => {
                self.to_f64() == other.to_f64()
            }
            _ => false,
        }
    }

    /// Deep structural equality for persistent collections and primitives.
    pub fn deep_eq(&self, other: &Self) -> bool {
        if self.strict_eq(other) {
            return true;
        }
        match (self, other) {
            (Self::PVec(a), Self::PVec(b)) => {
                if a.len() != b.len() {
                    return false;
                }
                for i in 0..a.len() {
                    match (a.get(i), b.get(i)) {
                        (Some(x), Some(y)) if x.deep_eq(y) => {}
                        _ => return false,
                    }
                }
                true
            }
            (Self::PHamt(a), Self::PHamt(b)) => {
                if a.len() != b.len() {
                    return false;
                }
                for (k, v) in a.entries() {
                    match b.get(&k) {
                        Some(other_v) if v.deep_eq(other_v) => {}
                        _ => return false,
                    }
                }
                true
            }
            (Self::Cons(a), Self::Cons(b)) => a.0.deep_eq(&b.0) && a.1.deep_eq(&b.1),
            _ => false,
        }
    }

    /// Deterministic hash usable inside `sxhash_obj` and hash maps.
    pub fn hash_u64(&self) -> u64 {
        match self {
            Self::Nil => 0,
            Self::Bool(b) => if *b { 2 } else { 1 },
            Self::Int(n) => (*n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
            Self::Float(f) => f.to_bits(),
            Self::Str(s) => s.hash_u64(),
            Self::Symbol(s) => super::string::fnv1a_hash(s.as_bytes()) ^ 0x51A0_0001,
            Self::Imm(k, p) => super::imm::hash_imm(*k, *p),
            Self::Object(id) | Self::Array(id) | Self::ArrayBuffer(id) | Self::TypedArray(id)
            | Self::RegExp(id) | Self::Promise(id) | Self::AsyncScope(id) | Self::ModuleNs(id)
            | Self::WeakRef(id) | Self::Generator(id) | Self::Iterator(id) => {
                id.wrapping_mul(0xBF58_476D_1CE4_E5B9)
            }
            Self::Cell(id) => (*id as u64).wrapping_mul(0x94D0_49BB_1331_11EB),
            Self::PSet(s) => {
                let mut h = s.len() as u64 ^ 0x7053_6574;
                for k in s.to_vec().into_iter().take(16) {
                    h ^= super::string::fnv1a_hash(k.as_bytes());
                }
                h
            }
            Self::PVec(v) => {
                let mut h = v.len() as u64 ^ 0x7056_6563;
                for i in 0..v.len().min(16) {
                    if let Some(el) = v.get(i) {
                        h = h.rotate_left(7) ^ el.hash_u64();
                    }
                }
                h
            }
            Self::PHamt(m) => {
                let mut h = m.len() as u64 ^ 0x6861_6D74;
                for (k, v) in m.entries().into_iter().take(16) {
                    h ^= super::string::fnv1a_hash(k.as_bytes()) ^ v.hash_u64();
                }
                h
            }
            Self::PList(l) => l.len() as u64 ^ 0x706C_6973,
            Self::PQueue(q) => q.len() as u64 ^ 0x7071_7565,
            Self::Cons(c) => c.0.hash_u64().rotate_left(5) ^ c.1.hash_u64(),
            Self::Closure(c) => c.proto.fingerprint(),
            Self::Builtin(n) => super::string::fnv1a_hash(n.as_bytes()),
        }
    }
}

/// First-class closure capturing its bytecode prototype and lexical upvalues.
#[derive(Clone, Debug)]
pub struct PolyClosure {
    pub proto: Arc<BytecodeProto>,
    pub upvalues: Vec<PolyValue>,
}

/// Saved Tier 0 execution frame used for calls and Tier 2 deoptimization recovery.
#[derive(Clone, Debug)]
pub struct InterpFrame {
    pub proto: Arc<BytecodeProto>,
    pub pc: usize,
    pub regs: Vec<PolyValue>,
    pub upvalues: Vec<PolyValue>,
    pub this_val: PolyValue,
    pub call_args: Vec<PolyValue>,
    pub handlers: Vec<(usize, u16)>,
}

impl InterpFrame {
    pub fn new(proto: Arc<BytecodeProto>, upvalues: Vec<PolyValue>, args: &[PolyValue]) -> Self {
        Self::with_this(
            proto,
            upvalues,
            args,
            PolyValue::Imm(ImmKind::JsUndefined, 0),
        )
    }

    pub fn with_this(
        proto: Arc<BytecodeProto>,
        upvalues: Vec<PolyValue>,
        args: &[PolyValue],
        this_val: PolyValue,
    ) -> Self {
        let count = (proto.register_count as usize).max(args.len()).max(1);
        let mut regs = vec![PolyValue::Nil; count];
        for (i, arg) in args.iter().enumerate() {
            if i < regs.len() {
                regs[i] = arg.clone();
            }
        }
        Self {
            proto,
            pc: 0,
            regs,
            upvalues,
            this_val,
            call_args: args.to_vec(),
            handlers: Vec::new(),
        }
    }
}

/// Self-contained execution heap for Tier 0 interpretation, Sparkplug, and Tier 2 deopt fallback.
///
/// Backed directly by [`PolyGcState`] (contiguous semi-space moving nursery + incremental
/// tri-color old space), [`CardTable`] (512-byte write barrier), and [`SharedImmutableSpace`].
#[derive(Clone, Default)]
pub struct PolyHeap {
    pub shapes: ShapeTable,
    pub watchpoints: WatchpointRegistry,
    pub globals: HashMap<String, PolyValue>,
    pub global_wps: HashMap<String, WatchpointId>,
    pub objects: HashMap<u64, PolyObjectData<PolyValue>>,
    pub arrays: HashMap<u64, JsArrayData>,
    pub buffers: HashMap<u64, Vec<u8>>,
    pub typed_arrays: HashMap<u64, js_builtins::TypedArrayData>,
    pub regexps: HashMap<u64, JsRegExp>,
    pub cells: HashMap<u32, PolyValue>,
    pub generators: HashMap<u64, GeneratorState>,
    pub iterators: HashMap<u64, IteratorState>,
    pub module_exports: HashMap<String, PolyValue>,
    pub event_loop: EventLoopState,
    pub accessors: HashMap<(u64, String), (Option<PolyValue>, Option<PolyValue>)>,
    pub feedback: HashMap<u64, FeedbackVector>,
    pub output: Vec<String>,
    pub platform_bridge: Option<Arc<dyn PolyPlatformBridge>>,
    pub vm_bridge: Option<Arc<dyn PolyVmBridge>>,
    pub gc: PolyGcState,
    pub card_table: CardTable,
    pub shared_space: Arc<SharedImmutableSpace>,
    pub obj_gc_refs: HashMap<u64, GcObjRef>,
    pub arr_gc_refs: HashMap<u64, GcObjRef>,
    pub gc_alloc_since_minor: usize,
    pub gc_minor_threshold: usize,
    pub gc_pause_depth: usize,
    pub gc_needs_minor: bool,
    pub sdk_callbacks: HashMap<u64, PolyValue>,
    pub next_callback_id: u64,
    pub fn_props: HashMap<u64, u64>,
    pub builtin_props: HashMap<String, u64>,
    pub array_props: HashMap<(u64, String), PolyValue>,
    pub prop_attrs: HashMap<(u64, String), u8>,
    pub sealed_objs: std::collections::HashSet<u64>,
    pub js_maps: HashMap<u64, Vec<(PolyValue, PolyValue)>>,
    pub js_sets: HashMap<u64, Vec<PolyValue>>,
    pub js_dates: HashMap<u64, f64>,
    pub js_dataviews: HashMap<u64, js_builtins::DataViewData>,
    pub js_prototypes: HashMap<String, u64>,
    pub js_error_names: HashMap<u64, String>,
    pub js_symbol_registry: HashMap<String, String>,
    pub js_proxies: HashMap<u64, (PolyValue, PolyValue)>,
    next_id: u64,
    next_cell_id: u32,
}

impl std::fmt::Debug for PolyHeap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolyHeap")
            .field("globals_len", &self.globals.len())
            .field("objects_len", &self.objects.len())
            .field("arrays_len", &self.arrays.len())
            .field("cells_len", &self.cells.len())
            .field("gc_live", &self.gc.live_object_count())
            .field("has_platform_bridge", &self.platform_bridge.is_some())
            .field("has_vm_bridge", &self.vm_bridge.is_some())
            .finish()
    }
}

impl PolyHeap {
    pub fn new() -> Self {
        let mut globals = HashMap::new();
        globals.insert("undefined".to_string(), PolyValue::Imm(ImmKind::JsUndefined, 0));
        globals.insert("NaN".to_string(), PolyValue::Float(f64::NAN));
        globals.insert("Infinity".to_string(), PolyValue::Float(f64::INFINITY));
        for bname in [
            "Object",
            "Array",
            "String",
            "Number",
            "Boolean",
            "Function",
            "Math",
            "JSON",
            "RegExp",
            "Promise",
            "Map",
            "Set",
            "WeakMap",
            "WeakSet",
            "Date",
            "ArrayBuffer",
            "DataView",
            "Int8Array",
            "Uint8Array",
            "Uint8ClampedArray",
            "Int16Array",
            "Uint16Array",
            "Int32Array",
            "Uint32Array",
            "Float32Array",
            "Float64Array",
            "BigInt64Array",
            "BigUint64Array",
            "BigInt",
            "Symbol",
            "Error",
            "TypeError",
            "ReferenceError",
            "RangeError",
            "SyntaxError",
            "URIError",
            "EvalError",
            "AggregateError",
            "Proxy",
            "Reflect",
            "parseInt",
            "parseFloat",
            "isNaN",
            "isFinite",
            "encodeURI",
            "decodeURI",
            "encodeURIComponent",
            "decodeURIComponent",
            "queueMicrotask",
            "console",
            "Buffer",
            "crypto",
            "fetch",
            "URL",
            "atob",
            "btoa",
            "structuredClone",
        ] {
            globals.insert(bname.to_string(), PolyValue::Builtin(bname.to_string()));
        }
        let mut heap = Self {
            shapes: ShapeTable::new(),
            watchpoints: WatchpointRegistry::new(),
            globals,
            global_wps: HashMap::new(),
            objects: HashMap::new(),
            arrays: HashMap::new(),
            buffers: HashMap::new(),
            typed_arrays: HashMap::new(),
            regexps: HashMap::new(),
            cells: HashMap::new(),
            generators: HashMap::new(),
            iterators: HashMap::new(),
            module_exports: HashMap::new(),
            event_loop: EventLoopState::new(),
            accessors: HashMap::new(),
            feedback: HashMap::new(),
            output: Vec::new(),
            platform_bridge: None,
            vm_bridge: None,
            gc: PolyGcState::new(),
            card_table: CardTable::new(4096),
            shared_space: Arc::new(SharedImmutableSpace::new()),
            obj_gc_refs: HashMap::new(),
            arr_gc_refs: HashMap::new(),
            gc_alloc_since_minor: 0,
            gc_minor_threshold: 256,
            gc_pause_depth: 0,
            gc_needs_minor: false,
            sdk_callbacks: HashMap::new(),
            next_callback_id: 1,
            fn_props: HashMap::new(),
            builtin_props: HashMap::new(),
            array_props: HashMap::new(),
            prop_attrs: HashMap::new(),
            sealed_objs: std::collections::HashSet::new(),
            js_maps: HashMap::new(),
            js_sets: HashMap::new(),
            js_dates: HashMap::new(),
            js_dataviews: HashMap::new(),
            js_prototypes: HashMap::new(),
            js_error_names: HashMap::new(),
            js_symbol_registry: HashMap::new(),
            js_proxies: HashMap::new(),
            next_id: 1,
            next_cell_id: 1,
        };
        heap.init_global_constants();
        heap
    }

    fn init_global_constants(&mut self) {
        let obj_proto = self.alloc_object(None);
        self.js_prototypes.insert("Object".to_string(), obj_proto);
        let obj_ctor_meta = self.alloc_object(None);
        let _ = self.set_prop(&PolyValue::Object(obj_proto), "constructor", PolyValue::Builtin("Object".to_string()));
        for m in ["toString", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "valueOf"] {
            let _ = self.set_prop(
                &PolyValue::Object(obj_proto),
                m,
                PolyValue::Builtin(format!("Object.prototype.{m}")),
            );
            self.prop_attrs.insert((obj_proto, m.to_string()), 0b101);
        }
        self.prop_attrs.insert((obj_proto, "constructor".to_string()), 0b101);
        let _ = self.set_prop(&PolyValue::Object(obj_ctor_meta), "prototype", PolyValue::Object(obj_proto));
        let _ = self.set_prop(&PolyValue::Object(obj_ctor_meta), "name", PolyValue::Str(PolyString::flat("Object")));
        let _ = self.set_prop(&PolyValue::Object(obj_ctor_meta), "length", PolyValue::Int(1));
        self.builtin_props.insert("Object".to_string(), obj_ctor_meta);

        // Math constants
        let math_id = self.ensure_builtin_props("Math");
        for (k, v) in [
            ("E", std::f64::consts::E),
            ("LN10", std::f64::consts::LN_10),
            ("LN2", std::f64::consts::LN_2),
            ("LOG10E", std::f64::consts::LOG10_E),
            ("LOG2E", std::f64::consts::LOG2_E),
            ("PI", std::f64::consts::PI),
            ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
            ("SQRT2", std::f64::consts::SQRT_2),
        ] {
            let _ = self.set_prop(&PolyValue::Object(math_id), k, PolyValue::Float(v));
            self.prop_attrs.insert((math_id, k.to_string()), 0b000);
        }

        // Number constants
        let num_id = self.ensure_builtin_props("Number");
        for (k, v) in [
            ("MAX_VALUE", f64::MAX),
            ("MIN_VALUE", 5e-324_f64),
            ("EPSILON", f64::EPSILON),
            ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
            ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
            ("POSITIVE_INFINITY", f64::INFINITY),
            ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
            ("NaN", f64::NAN),
        ] {
            let _ = self.set_prop(&PolyValue::Object(num_id), k, PolyValue::Float(v));
            self.prop_attrs.insert((num_id, k.to_string()), 0b000);
        }

        // Symbol well-known symbols
        let sym_id = self.ensure_builtin_props("Symbol");
        for k in [
            "iterator",
            "asyncIterator",
            "toStringTag",
            "toPrimitive",
            "hasInstance",
            "species",
            "isConcatSpreadable",
            "match",
            "matchAll",
            "replace",
            "search",
            "split",
            "unscopables",
        ] {
            let _ = self.set_prop(
                &PolyValue::Object(sym_id),
                k,
                PolyValue::Symbol(format!("Symbol.{k}")),
            );
            self.prop_attrs.insert((sym_id, k.to_string()), 0b000);
        }

        // console object methods
        let console_id = self.ensure_builtin_props("console");
        for m in ["log", "warn", "error", "info", "debug"] {
            let _ = self.set_prop(
                &PolyValue::Object(console_id),
                m,
                PolyValue::Builtin("console.log".to_string()),
            );
        }

        // Buffer static helpers & crypto.getRandomValues
        let buf_id = self.ensure_builtin_props("Buffer");
        for m in ["alloc", "allocUnsafe", "from", "isBuffer", "concat", "byteLength"] {
            let _ = self.set_prop(
                &PolyValue::Object(buf_id),
                m,
                PolyValue::Builtin(format!("Buffer.{m}")),
            );
        }
        let crypto_id = self.ensure_builtin_props("crypto");
        let _ = self.set_prop(
            &PolyValue::Object(crypto_id),
            "getRandomValues",
            PolyValue::Builtin("crypto.getRandomValues".to_string()),
        );
        // String.raw / Uint8Array.from
        let str_id = self.ensure_builtin_props("String");
        let _ = self.set_prop(&PolyValue::Object(str_id), "raw", PolyValue::Builtin("String.raw".to_string()));
        let u8_id = self.ensure_builtin_props("Uint8Array");
        let _ = self.set_prop(&PolyValue::Object(u8_id), "from", PolyValue::Builtin("Uint8Array.from".to_string()));

        // globalThis mirrors global object safely via marker id
        let gt_id = self.alloc_object(Some(obj_proto));
        self.globals.insert("globalThis".to_string(), PolyValue::Object(gt_id));
        self.globals.insert("global".to_string(), PolyValue::Object(gt_id));
    }

    pub fn with_shared_space(mut self, shared: Arc<SharedImmutableSpace>) -> Self {
        self.shared_space = shared;
        self
    }

    /// Freeze an immutable persistent collection into [`SharedImmutableSpace`] for zero-copy
    /// cross-isolate sharing.
    pub fn freeze_into_shared(&mut self, key: &str, val: &PolyValue) -> bool {
        match val {
            PolyValue::PVec(v) => {
                let items: Vec<i64> = (0..v.len())
                    .filter_map(|i| match v.get(i) {
                        Some(PolyValue::Int(n)) => Some(*n),
                        _ => None,
                    })
                    .collect();
                if items.len() == v.len() {
                    self.shared_space
                        .publish_i64_vec(key.to_string(), PersistentVec::from_iter_items(items));
                    return true;
                }
                false
            }
            PolyValue::PHamt(m) => {
                let mut map: PersistentHamt<String, i64> = PersistentHamt::new();
                let mut all_int = true;
                for (k, v) in m.entries() {
                    if let PolyValue::Int(n) = v {
                        map = map.insert(k, n);
                    } else {
                        all_int = false;
                        break;
                    }
                }
                if all_int {
                    self.shared_space.publish_i64_map(key.to_string(), map);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Register a JS/TS SDK callback closure rooted directly on this [`PolyHeap`].
    pub fn register_sdk_callback(&mut self, cb: PolyValue) -> u64 {
        let id = self.next_callback_id;
        self.next_callback_id = self.next_callback_id.wrapping_add(1).max(1);
        self.sdk_callbacks.insert(id, cb);
        id
    }

    /// Look up a previously registered JS/TS SDK callback closure.
    #[inline]
    pub fn get_sdk_callback(&self, id: u64) -> Option<PolyValue> {
        self.sdk_callbacks.get(&id).cloned()
    }

    /// Recursively collect exact [`GcObjRef`] roots for all reachable heap objects/arrays.
    pub fn collect_exact_roots(
        &self,
        frame_regs: &[PolyValue],
        extra_roots: &[&PolyValue],
    ) -> Vec<GcObjRef> {
        let mut refs = Vec::new();
        let mut visited_objs = std::collections::HashSet::new();
        let mut visited_arrs = std::collections::HashSet::new();
        let mut work: Vec<PolyValue> = Vec::with_capacity(
            frame_regs.len()
                + extra_roots.len()
                + self.globals.len()
                + self.module_exports.len()
                + self.sdk_callbacks.len(),
        );
        work.extend(frame_regs.iter().cloned());
        for r in extra_roots {
            work.push((*r).clone());
        }
        work.extend(self.globals.values().cloned());
        work.extend(self.module_exports.values().cloned());
        work.extend(self.cells.values().cloned());
        work.extend(self.sdk_callbacks.values().cloned());
        for &oid in self.fn_props.values() {
            work.push(PolyValue::Object(oid));
        }
        for &oid in self.builtin_props.values() {
            work.push(PolyValue::Object(oid));
        }
        work.extend(self.array_props.values().cloned());
        for &oid in self.js_prototypes.values() {
            work.push(PolyValue::Object(oid));
        }
        for entries in self.js_maps.values() {
            for (k, v) in entries {
                work.push(k.clone());
                work.push(v.clone());
            }
        }
        for items in self.js_sets.values() {
            for v in items {
                work.push(v.clone());
            }
        }
        for (t, h) in self.js_proxies.values() {
            work.push(t.clone());
            work.push(h.clone());
        }
        for (g, s) in self.accessors.values() {
            if let Some(v) = g {
                work.push(v.clone());
            }
            if let Some(v) = s {
                work.push(v.clone());
            }
        }
        while let Some(v) = work.pop() {
            match v {
                PolyValue::Object(id) => {
                    if !visited_objs.insert(id) {
                        continue;
                    }
                    if let Some(&r) = self.obj_gc_refs.get(&id) {
                        refs.push(r);
                    }
                    if let Some(o) = self.objects.get(&id) {
                        if let Some(pid) = o.proto_id {
                            work.push(PolyValue::Object(pid));
                        }
                        for sv in &o.slots {
                            work.push(sv.clone());
                        }
                        if let Some(dict) = &o.dict {
                            for (dv, _) in dict.values() {
                                work.push(dv.clone());
                            }
                        }
                    }
                }
                PolyValue::Array(id) => {
                    if !visited_arrs.insert(id) {
                        continue;
                    }
                    if let Some(&r) = self.arr_gc_refs.get(&id) {
                        refs.push(r);
                    }
                    if let Some(a) = self.arrays.get(&id) {
                        for elem in a.to_vec() {
                            work.push(elem);
                        }
                    }
                }
                PolyValue::Cons(pair) => {
                    work.push(pair.0.clone());
                    work.push(pair.1.clone());
                }
                PolyValue::Closure(cl) => {
                    for uv in &cl.upvalues {
                        work.push(uv.clone());
                    }
                }
                PolyValue::PVec(pv) => {
                    for elem in pv.to_vec() {
                        work.push(elem);
                    }
                }
                PolyValue::PHamt(hm) => {
                    for (_, hv) in hm.entries() {
                        work.push(hv);
                    }
                }
                PolyValue::PList(pl) => {
                    for elem in pl.to_vec() {
                        work.push(elem);
                    }
                }
                _ => {}
            }
        }
        refs
    }

    /// Execute an exact semi-space Cheney minor scavenge backed by [`PolyGcState`],
    /// retaining only live objects/arrays and returning the number of reclaimed entries.
    pub fn run_minor_gc(&mut self, frame_regs: &[PolyValue], extra_roots: &[&PolyValue]) -> usize {
        let roots = self.collect_exact_roots(frame_regs, extra_roots);
        let live_heap_ids = self.gc.collect_minor_with_roots(&mut self.card_table, &roots);
        let before = self.objects.len() + self.arrays.len();
        self.objects
            .retain(|id, _| !self.obj_gc_refs.contains_key(id) || live_heap_ids.contains(id));
        self.arrays
            .retain(|id, _| !self.arr_gc_refs.contains_key(id) || live_heap_ids.contains(id));
        self.obj_gc_refs.retain(|id, _| live_heap_ids.contains(id));
        self.arr_gc_refs.retain(|id, _| live_heap_ids.contains(id));
        self.gc_alloc_since_minor = 0;
        self.gc_needs_minor = false;
        before.saturating_sub(self.objects.len() + self.arrays.len())
    }

    #[inline]
    fn record_write_barrier(&mut self, owner_id: u64, owner_is_array: bool, value: &PolyValue) {
        let owner_ref = if owner_is_array {
            self.arr_gc_refs.get(&owner_id).copied()
        } else {
            self.obj_gc_refs.get(&owner_id).copied()
        };
        let Some(owner) = owner_ref else {
            return;
        };
        let child_ref = match value {
            PolyValue::Object(cid) => self.obj_gc_refs.get(cid).copied(),
            PolyValue::Array(cid) => self.arr_gc_refs.get(cid).copied(),
            _ => None,
        };
        if let Some(child) = child_ref {
            self.gc.card_write_barrier(&mut self.card_table, owner, child);
        }
    }

    pub fn alloc_cell(&mut self, initial: PolyValue) -> u32 {
        let id = self.next_cell_id;
        self.next_cell_id = self.next_cell_id.wrapping_add(1).max(1);
        self.cells.insert(id, initial);
        id
    }

    pub fn load_cell(&self, id: u32) -> PolyValue {
        self.cells.get(&id).cloned().unwrap_or(PolyValue::Nil)
    }

    pub fn store_cell(&mut self, id: u32, val: PolyValue) {
        self.cells.insert(id, val);
    }

    pub fn alloc_iterator(&mut self, items: Vec<PolyValue>) -> u64 {
        let id = self.alloc_id();
        self.iterators.insert(id, IteratorState { items, index: 0 });
        id
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    pub fn alloc_object(&mut self, proto_id: Option<u64>) -> u64 {
        let id = self.alloc_id();
        let shape_id = self.shapes.root_for_proto(proto_id);
        self.objects.insert(id, PolyObjectData::new(shape_id, proto_id));
        let gc_ref = self.gc.alloc_heap_cell(36, id);
        self.obj_gc_refs.insert(id, gc_ref);
        self.gc_alloc_since_minor = self.gc_alloc_since_minor.saturating_add(1);
        id
    }

    pub fn alloc_array(&mut self, items: Vec<PolyValue>) -> u64 {
        let id = self.alloc_id();
        self.arrays.insert(id, JsArrayData::from_values(items.clone()));
        let gc_ref = self.gc.alloc_heap_cell(50, id);
        self.arr_gc_refs.insert(id, gc_ref);
        for item in &items {
            self.record_write_barrier(id, true, item);
        }
        self.gc_alloc_since_minor = self.gc_alloc_since_minor.saturating_add(1);
        id
    }

    pub fn alloc_buffer(&mut self, size: usize) -> u64 {
        let id = self.alloc_id();
        self.buffers.insert(id, vec![0u8; size]);
        id
    }

    pub fn alloc_regexp(&mut self, pattern: &str, flags: &str) -> Result<u64, String> {
        let re = JsRegExp::compile(pattern, flags)?;
        let id = self.alloc_id();
        self.regexps.insert(id, re);
        Ok(id)
    }

    pub fn set_global(&mut self, name: impl Into<String>, value: PolyValue) -> Vec<CodeId> {
        let key = name.into();
        let evicted = if let Some(&wp) = self.global_wps.get(&key) {
            self.watchpoints.fire(wp)
        } else {
            let wp = self.watchpoints.intern(format!("global:{key}"));
            self.watchpoints.mark_intact(wp);
            self.global_wps.insert(key.clone(), wp);
            Vec::new()
        };
        self.globals.insert(key, value);
        evicted
    }

    pub fn get_global(&self, name: &str) -> PolyValue {
        self.globals.get(name).cloned().unwrap_or(PolyValue::Nil)
    }

    pub fn feedback_for(&mut self, proto: &BytecodeProto) -> &mut FeedbackVector {
        self.feedback
            .entry(proto.id)
            .or_insert_with(|| FeedbackVector::new(proto.id, proto.ic_slot_count as usize))
    }

    pub fn ensure_fn_props(&mut self, closure: &PolyClosure) -> u64 {
        let fid = closure.proto.id;
        if let Some(&oid) = self.fn_props.get(&fid) {
            return oid;
        }
        let oid = self.alloc_object(None);
        let proto_obj = self.alloc_object(None);
        self.fn_props.insert(fid, oid);
        let _ = self.set_prop(&PolyValue::Object(proto_obj), "constructor", PolyValue::Closure(Arc::new(closure.clone())));
        let _ = self.set_prop(&PolyValue::Object(oid), "prototype", PolyValue::Object(proto_obj));
        let _ = self.set_prop(&PolyValue::Object(oid), "name", PolyValue::Str(PolyString::flat(closure.proto.name.as_str())));
        let _ = self.set_prop(&PolyValue::Object(oid), "length", PolyValue::Int(closure.proto.param_count as i64));
        oid
    }

    pub fn ensure_builtin_props(&mut self, bname: &str) -> u64 {
        if let Some(&oid) = self.builtin_props.get(bname) {
            return oid;
        }
        let obj_proto = self.js_prototypes.get("Object").copied();
        let parent_proto = match bname {
            "TypeError" | "ReferenceError" | "RangeError" | "SyntaxError" | "URIError"
            | "EvalError" | "AggregateError" => {
                let err_ctor = self.ensure_builtin_props("Error");
                match self.get_prop(&PolyValue::Object(err_ctor), "prototype") {
                    PolyValue::Object(pid) => Some(pid),
                    _ => obj_proto,
                }
            }
            "Object" => None,
            _ => obj_proto,
        };
        let oid = self.alloc_object(parent_proto);
        let proto_obj = self.alloc_object(parent_proto);
        self.builtin_props.insert(bname.to_string(), oid);
        self.js_prototypes.insert(bname.to_string(), proto_obj);
        let _ = self.set_prop(
            &PolyValue::Object(proto_obj),
            "constructor",
            PolyValue::Builtin(bname.to_string()),
        );
        self.prop_attrs.insert((proto_obj, "constructor".to_string()), 0b101);
        let methods: &[&str] = match bname {
            "Array" => &[
                "push", "pop", "shift", "unshift", "slice", "splice", "concat", "join",
                "indexOf", "lastIndexOf", "includes", "at", "reverse", "toReversed",
                "toSorted", "toSpliced", "with", "flat", "flatMap", "map", "filter",
                "forEach", "reduce", "reduceRight", "every", "some", "find", "findIndex",
                "findLast", "findLastIndex", "fill", "copyWithin", "sort", "entries",
                "keys", "values",
            ],
            "String" => &[
                "toUpperCase", "toLowerCase", "trim", "trimStart", "trimEnd", "slice",
                "substring", "substr", "split", "replace", "replaceAll", "match",
                "matchAll", "search", "indexOf", "lastIndexOf", "includes", "startsWith",
                "endsWith", "charAt", "charCodeAt", "codePointAt", "padStart", "padEnd",
                "repeat", "concat", "at", "valueOf", "toString",
            ],
            "Number" => &["toString", "toFixed", "toExponential", "toPrecision", "valueOf"],
            "Boolean" => &["toString", "valueOf"],
            "Function" => &["call", "apply", "bind", "toString"],
            "Promise" => &["then", "catch", "finally"],
            "Map" | "WeakMap" => &["get", "set", "has", "delete", "clear", "forEach", "keys", "values", "entries"],
            "Set" | "WeakSet" => &["add", "has", "delete", "clear", "forEach", "keys", "values", "entries"],
            "RegExp" => &["test", "exec", "toString"],
            "Error" | "TypeError" | "ReferenceError" | "RangeError" | "SyntaxError"
            | "URIError" | "EvalError" | "AggregateError" => &["toString"],
            "Date" => &["getTime", "valueOf", "toISOString", "toString", "toUTCString", "getFullYear", "getMonth", "getDate", "getDay", "getHours", "getMinutes", "getSeconds", "getMilliseconds", "getTimezoneOffset", "setTime"],
            _ => &[],
        };
        for m in methods {
            let _ = self.set_prop(
                &PolyValue::Object(proto_obj),
                m,
                PolyValue::Builtin(format!("{bname}.prototype.{m}")),
            );
            self.prop_attrs.insert((proto_obj, (*m).to_string()), 0b101);
        }
        let _ = self.set_prop(&PolyValue::Object(oid), "prototype", PolyValue::Object(proto_obj));
        self.prop_attrs.insert((oid, "prototype".to_string()), 0b000);
        let _ = self.set_prop(&PolyValue::Object(oid), "name", PolyValue::Str(PolyString::flat(bname)));
        self.prop_attrs.insert((oid, "name".to_string()), 0b100);
        oid
    }

    /// Construct a real catchable JS Error object wired to `<Kind>.prototype -> Error.prototype`.
    pub fn make_js_error(&mut self, raw_msg: &str) -> PolyValue {
        let (kind, msg) = if let Some((prefix, rest)) = raw_msg.split_once(": ") {
            if matches!(
                prefix,
                "TypeError"
                    | "RangeError"
                    | "ReferenceError"
                    | "SyntaxError"
                    | "URIError"
                    | "EvalError"
                    | "AggregateError"
                    | "Error"
            ) {
                (prefix, rest)
            } else {
                ("Error", raw_msg)
            }
        } else {
            ("Error", raw_msg)
        };
        let ctor_oid = self.ensure_builtin_props(kind);
        let proto_id = match self.get_prop(&PolyValue::Object(ctor_oid), "prototype") {
            PolyValue::Object(id) => Some(id),
            _ => None,
        };
        let id = self.alloc_object(proto_id);
        self.js_error_names.insert(id, kind.to_string());
        let _ = self.set_prop(&PolyValue::Object(id), "name", PolyValue::Str(PolyString::flat(kind)));
        let _ = self.set_prop(&PolyValue::Object(id), "message", PolyValue::Str(PolyString::flat(msg)));
        let _ = self.set_prop(&PolyValue::Object(id), "stack", PolyValue::Str(PolyString::flat(raw_msg)));
        let _ = self.set_prop(&PolyValue::Object(id), "constructor", PolyValue::Builtin(kind.to_string()));
        PolyValue::Object(id)
    }

    pub fn is_object_writable(&self, id: u64, name: &str) -> bool {
        self.prop_attrs
            .get(&(id, name.to_string()))
            .map_or(true, |&a| (a & 0b001) != 0)
    }

    pub fn is_object_enumerable(&self, id: u64, name: &str) -> bool {
        self.prop_attrs
            .get(&(id, name.to_string()))
            .map_or(true, |&a| (a & 0b010) != 0)
    }

    pub fn is_object_configurable(&self, id: u64, name: &str) -> bool {
        self.prop_attrs
            .get(&(id, name.to_string()))
            .map_or(true, |&a| (a & 0b100) != 0)
    }

    pub fn get_object_proto_id(&self, obj: &PolyValue) -> Option<u64> {
        match obj {
            PolyValue::Object(id) => self.objects.get(id).and_then(|o| o.proto_id),
            PolyValue::Array(_) => self.js_prototypes.get("Array").copied(),
            PolyValue::Str(_) => self.js_prototypes.get("String").copied(),
            PolyValue::Int(_) | PolyValue::Float(_) => self.js_prototypes.get("Number").copied(),
            PolyValue::Bool(_) | PolyValue::Imm(ImmKind::JsTrue | ImmKind::JsFalse, _) => {
                self.js_prototypes.get("Boolean").copied()
            }
            PolyValue::RegExp(_) => self.js_prototypes.get("RegExp").copied(),
            PolyValue::Promise(_) => self.js_prototypes.get("Promise").copied(),
            PolyValue::Closure(_) | PolyValue::Builtin(_) => {
                self.js_prototypes.get("Function").copied()
            }
            _ => self.js_prototypes.get("Object").copied(),
        }
    }

    pub fn get_prop(&mut self, obj: &PolyValue, name: &str) -> PolyValue {
        match obj {
            PolyValue::Closure(cl) => {
                let oid = self.ensure_fn_props(cl);
                let v = self.get_prop(&PolyValue::Object(oid), name);
                if !matches!(v, PolyValue::Nil) {
                    return v;
                }
                if let Some(&fp) = self.js_prototypes.get("Function") {
                    self.get_prop(&PolyValue::Object(fp), name)
                } else {
                    PolyValue::Nil
                }
            }
            PolyValue::Builtin(bname) => {
                if name == "prototype" && bname.contains(".prototype.") {
                    return PolyValue::Nil;
                }
                let oid = self.ensure_builtin_props(bname);
                let v = self.get_prop(&PolyValue::Object(oid), name);
                if !matches!(v, PolyValue::Nil) {
                    return v;
                }
                if let Some(&fp) = self.js_prototypes.get("Function") {
                    self.get_prop(&PolyValue::Object(fp), name)
                } else {
                    PolyValue::Nil
                }
            }
            PolyValue::Object(id) => {
                if name == "size" {
                    if let Some(m) = self.js_maps.get(id) {
                        return PolyValue::Int(m.len() as i64);
                    }
                    if let Some(s) = self.js_sets.get(id) {
                        return PolyValue::Int(s.len() as i64);
                    }
                }
                let mut cur_id = Some(*id);
                let mut depth = 0usize;
                while let Some(oid) = cur_id {
                    if depth >= 32 {
                        break;
                    }
                    depth += 1;
                    if let Some(o) = self.objects.get(&oid) {
                        if let Some(v) = o.get(&self.shapes, name) {
                            return v.clone();
                        }
                        if name == "__proto__" {
                            return o
                                .proto_id
                                .map(PolyValue::Object)
                                .unwrap_or(PolyValue::Imm(ImmKind::JsNull, 0));
                        }
                        if let Some(PolyValue::Object(pid)) = o.get(&self.shapes, "__proto__") {
                            cur_id = Some(*pid);
                            continue;
                        }
                        cur_id = o.proto_id;
                    } else {
                        break;
                    }
                }
                PolyValue::Nil
            }
            PolyValue::Array(id) => {
                if name == "length" {
                    let len = self.arrays.get(id).map_or(0, |a| a.len()) as i64;
                    PolyValue::Int(len)
                } else if let Some(v) = self.array_props.get(&(*id, name.to_string())) {
                    v.clone()
                } else if let Some(&ap) = self.js_prototypes.get("Array") {
                    self.get_prop(&PolyValue::Object(ap), name)
                } else {
                    PolyValue::Nil
                }
            }
            PolyValue::RegExp(id) => match name {
                "lastIndex" => PolyValue::Int(
                    self.regexps.get(id).map_or(0, |r| r.last_index as i64),
                ),
                "source" => self.regexps.get(id).map_or(PolyValue::Nil, |r| {
                    let s = if r.pattern.is_empty() {
                        "(?:)"
                    } else {
                        r.pattern.as_str()
                    };
                    PolyValue::Str(PolyString::flat(s))
                }),
                "flags" => self
                    .regexps
                    .get(id)
                    .map_or(PolyValue::Nil, |r| PolyValue::Str(PolyString::flat(r.flags.as_str()))),
                "global" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.global)),
                "ignoreCase" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.ignore_case)),
                "multiline" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.multiline)),
                "dotAll" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.dot_all)),
                "sticky" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.sticky)),
                "unicode" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.flags.contains('u'))),
                "unicodeSets" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.flags.contains('v'))),
                "hasIndices" => PolyValue::Bool(self.regexps.get(id).is_some_and(|r| r.flags.contains('d'))),
                _ => {
                    if let Some(&rp) = self.js_prototypes.get("RegExp") {
                        self.get_prop(&PolyValue::Object(rp), name)
                    } else {
                        PolyValue::Nil
                    }
                }
            },
            PolyValue::Str(s) => {
                if name == "length" {
                    PolyValue::Int(s.to_owned_string().chars().count() as i64)
                } else if let Some(&sp) = self.js_prototypes.get("String") {
                    self.get_prop(&PolyValue::Object(sp), name)
                } else {
                    PolyValue::Nil
                }
            }
            PolyValue::TypedArray(id) => match name {
                "length" => self
                    .typed_arrays
                    .get(id)
                    .map(|t| PolyValue::Int(t.length as i64))
                    .unwrap_or(PolyValue::Nil),
                "byteLength" => self
                    .typed_arrays
                    .get(id)
                    .map(|t| PolyValue::Int(t.byte_len() as i64))
                    .unwrap_or(PolyValue::Nil),
                "byteOffset" => self
                    .typed_arrays
                    .get(id)
                    .map(|t| PolyValue::Int(t.byte_offset as i64))
                    .unwrap_or(PolyValue::Nil),
                "BYTES_PER_ELEMENT" => self
                    .typed_arrays
                    .get(id)
                    .map(|t| PolyValue::Int(t.kind.elem_bytes() as i64))
                    .unwrap_or(PolyValue::Nil),
                "buffer" => self
                    .typed_arrays
                    .get(id)
                    .map(|t| PolyValue::ArrayBuffer(t.buffer_id))
                    .unwrap_or(PolyValue::Nil),
                _ => PolyValue::Nil,
            },
            PolyValue::ArrayBuffer(id) if name == "byteLength" => {
                PolyValue::Int(self.buffers.get(id).map_or(0, |b| b.len()) as i64)
            }
            _ => PolyValue::Nil,
        }
    }

    pub fn set_prop(
        &mut self,
        obj: &PolyValue,
        name: &str,
        value: PolyValue,
    ) -> Result<(ShapeId, u32), String> {
        match obj {
            PolyValue::Closure(cl) => {
                let oid = self.ensure_fn_props(cl);
                self.set_prop(&PolyValue::Object(oid), name, value)
            }
            PolyValue::Builtin(bname) => {
                let oid = self.ensure_builtin_props(bname);
                self.set_prop(&PolyValue::Object(oid), name, value)
            }
            PolyValue::Object(id) => {
                let is_existing = self.objects.get(id).is_some_and(|o| o.get(&self.shapes, name).is_some());
                if is_existing && !self.is_object_writable(*id, name) {
                    return Ok((ShapeId::EMPTY, u32::MAX));
                }
                if !is_existing && self.objects.get(id).is_some_and(|o| !o.extensible) {
                    return Ok((ShapeId::EMPTY, u32::MAX));
                }
                if name == "__proto__" {
                    let new_proto = match &value {
                        PolyValue::Object(pid) => Some(*pid),
                        PolyValue::Imm(ImmKind::JsNull, _) => None,
                        _ => self.objects.get(id).and_then(|o| o.proto_id),
                    };
                    if let Some(o) = self.objects.get_mut(id) {
                        o.proto_id = new_proto;
                    }
                    return Ok((ShapeId::EMPTY, u32::MAX));
                }
                let value_clone = value.clone();
                let (shape_id, slot) = {
                    let data = self
                        .objects
                        .get_mut(id)
                        .ok_or_else(|| format!("unknown object #{id}"))?;
                    let slot = data
                        .set(&mut self.shapes, name, value, PropAttr::DEFAULT)
                        .map_err(|e| e.to_string())?;
                    (data.shape_id, slot)
                };
                self.record_write_barrier(*id, false, &value_clone);
                Ok((shape_id, slot))
            }
            PolyValue::Array(id) => {
                if name == "length" {
                    if let Some(arr) = self.arrays.get_mut(id) {
                        let new_len = value.to_f64().max(0.0) as usize;
                        if new_len < 1_000_000 {
                            while arr.len() > new_len {
                                let _ = arr.pop();
                            }
                        }
                    }
                } else {
                    self.array_props.insert((*id, name.to_string()), value);
                }
                Ok((ShapeId::EMPTY, 0))
            }
            PolyValue::RegExp(id) => {
                if name == "lastIndex" {
                    if let Some(re) = self.regexps.get_mut(id) {
                        re.last_index = value.to_f64().max(0.0) as usize;
                    }
                }
                Ok((ShapeId::EMPTY, 0))
            }
            _ => Err(format!("cannot set property `{name}` on non-object")),
        }
    }
}

/// Maximum recursive/loop dispatch steps before raising a safety error.
const MAX_INTERP_STEPS: usize = 5_000_000;

/// Execute a [`BytecodeProto`] starting from `pc = 0`.
pub fn execute_proto(
    heap: &mut PolyHeap,
    proto: Arc<BytecodeProto>,
    args: &[PolyValue],
) -> Result<PolyValue, String> {
    let frame = InterpFrame::new(proto, Vec::new(), args);
    resume_frame(heap, frame)
}

/// Control-flow outcome of executing a single [`Op`] inside `step_one_op`
/// (shared identically by Tier 0 interpreter and Tier 1 Sparkplug frame helpers).
pub(crate) enum StepControl {
    Next,
    Jump(usize),
    CallFrame { callee: InterpFrame, dst: u16 },
    TailCallFrame(InterpFrame),
    Return(PolyValue),
    Throw(PolyValue),
}

/// Resume execution from a reconstructed [`InterpFrame`] (used by Tier 2 deopt).
pub fn resume_frame(heap: &mut PolyHeap, mut frame: InterpFrame) -> Result<PolyValue, String> {
    heap.feedback_for(&frame.proto).record_invocation();
    heap.gc_pause_depth += 1;
    let res = resume_frame_inner(heap, &mut frame);
    heap.gc_pause_depth = heap.gc_pause_depth.saturating_sub(1);
    res
}

fn resume_frame_inner(heap: &mut PolyHeap, frame: &mut InterpFrame) -> Result<PolyValue, String> {
    let mut call_stack: Vec<(InterpFrame, u16)> = Vec::new();
    let mut steps = 0usize;

    loop {
        steps += 1;
        if steps > MAX_INTERP_STEPS {
            return Err("interpreter step limit exceeded".to_string());
        }
        if frame.pc >= frame.proto.ops.len() {
            if let Some((mut caller, dst)) = call_stack.pop() {
                set_reg(&mut caller.regs, dst, PolyValue::Nil);
                *frame = caller;
                continue;
            }
            return Ok(PolyValue::Nil);
        }
        let res = step_one_op(heap, frame);
        let ctrl = match res {
            Ok(c) => c,
            Err(msg) => {
                let err = heap.make_js_error(&msg);
                StepControl::Throw(err)
            }
        };
        if heap.gc_needs_minor && heap.gc_pause_depth == 1 {
            let mut roots = Vec::with_capacity(
                frame.regs.len() + frame.upvalues.len() + frame.call_args.len() + 1,
            );
            roots.extend(frame.regs.iter().cloned());
            roots.extend(frame.upvalues.iter().cloned());
            roots.extend(frame.call_args.iter().cloned());
            roots.push(frame.this_val.clone());
            for (caller, _) in &call_stack {
                roots.extend(caller.regs.iter().cloned());
                roots.extend(caller.upvalues.iter().cloned());
                roots.extend(caller.call_args.iter().cloned());
                roots.push(caller.this_val.clone());
            }
            let _ = heap.run_minor_gc(&roots, &[]);
        }
        match ctrl {
            StepControl::Next => {}
            StepControl::Jump(target) => frame.pc = target,
            StepControl::CallFrame { callee, dst } => {
                if call_stack.len() >= 256 {
                    let err = heap.make_js_error("RangeError: Maximum call stack size exceeded");
                    if !unwind_exception(frame, &mut call_stack, err.clone()) {
                        return Err(format_thrown_error(heap, &err));
                    }
                    continue;
                }
                let caller = std::mem::replace(frame, callee);
                call_stack.push((caller, dst));
            }
            StepControl::TailCallFrame(callee) => {
                *frame = callee;
            }
            StepControl::Return(val) => {
                if let Some((mut caller, dst)) = call_stack.pop() {
                    set_reg(&mut caller.regs, dst, val);
                    *frame = caller;
                } else {
                    return Ok(val);
                }
            }
            StepControl::Throw(err) => {
                if !unwind_exception(frame, &mut call_stack, err.clone()) {
                    return Err(format_thrown_error(heap, &err));
                }
            }
        }
    }
}

/// Execute a single bytecode instruction at `frame.pc` and advance `frame.pc`.
pub(crate) fn step_one_op(
    heap: &mut PolyHeap,
    frame: &mut InterpFrame,
) -> Result<StepControl, String> {
    let op = match frame.proto.ops.get(frame.pc).cloned() {
        Some(op) => op,
        None => return Ok(StepControl::Return(PolyValue::Nil)),
    };
    frame.pc += 1;

    match op {
            Op::LoadConst { dst, idx } => {
                let val = match frame.proto.consts.get(idx as usize) {
                    Some(Constant::Nil) | None => PolyValue::Nil,
                    Some(Constant::Bool(b)) => PolyValue::Bool(*b),
                    Some(Constant::Int(n)) => PolyValue::Int(*n),
                    Some(Constant::Float(f)) => PolyValue::Float(*f),
                    Some(Constant::Str(s)) => PolyValue::Str(PolyString::flat(s.as_str())),
                    Some(Constant::Symbol(s)) => PolyValue::Symbol(s.clone()),
                    Some(Constant::Imm(k, p)) => PolyValue::Imm(*k, *p),
                    Some(Constant::Proto(p)) => PolyValue::Closure(Arc::new(PolyClosure {
                        proto: Arc::clone(p),
                        upvalues: Vec::new(),
                    })),
                    Some(Constant::Builtin(name)) => PolyValue::Builtin(name.clone()),
                };
                set_reg(&mut frame.regs, dst, val);
            }
            Op::Move { dst, src } => {
                let v = get_reg(&frame.regs, src);
                set_reg(&mut frame.regs, dst, v);
            }
            Op::LoadGlobal { dst, name_idx, .. } => {
                let name = const_name(&frame.proto, name_idx)?;
                let val = heap.get_global(name);
                set_reg(&mut frame.regs, dst, val);
            }
            Op::StoreGlobal { name_idx, src, .. } => {
                let name = const_str(&frame.proto, name_idx)?;
                let val = get_reg(&frame.regs, src);
                heap.set_global(name, val);
            }
            Op::LoadUpvalue { dst, idx } => {
                let raw = frame.upvalues.get(idx as usize).cloned().unwrap_or(PolyValue::Nil);
                let v = match raw {
                    PolyValue::Cell(cid) => heap.load_cell(cid),
                    other => other,
                };
                set_reg(&mut frame.regs, dst, v);
            }
            Op::StoreUpvalue { idx, src } => {
                let v = get_reg(&frame.regs, src);
                let i = idx as usize;
                let cell_id = match frame.upvalues.get(i) {
                    Some(PolyValue::Cell(cid)) => Some(*cid),
                    _ => None,
                };
                if let Some(cid) = cell_id {
                    heap.store_cell(cid, v);
                } else {
                    if i >= frame.upvalues.len() {
                        frame.upvalues.resize(i + 1, PolyValue::Nil);
                    }
                    frame.upvalues[i] = v;
                }
            }
            Op::Add { dst, lhs, rhs, ic } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let out = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) => match a.checked_add(*b) {
                        Some(s) => PolyValue::Int(s),
                        None => PolyValue::Float(*a as f64 + *b as f64),
                    },
                    (PolyValue::Str(a), b) => {
                        let bstr = PolyString::flat(b.to_display_string());
                        PolyValue::Str(PolyString::concat(a, &bstr))
                    }
                    (a, PolyValue::Str(b)) => {
                        let astr = PolyString::flat(a.to_display_string());
                        PolyValue::Str(PolyString::concat(&astr, b))
                    }
                    _ => PolyValue::Float(l.to_f64() + r.to_f64()),
                };
                heap.feedback_for(&frame.proto)
                    .record_type(ic, out.feedback_type());
                set_reg(&mut frame.regs, dst, out);
            }
            Op::Sub { dst, lhs, rhs, ic } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let out = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) => match a.checked_sub(*b) {
                        Some(d) => PolyValue::Int(d),
                        None => PolyValue::Float(*a as f64 - *b as f64),
                    },
                    _ => PolyValue::Float(l.to_f64() - r.to_f64()),
                };
                heap.feedback_for(&frame.proto)
                    .record_type(ic, out.feedback_type());
                set_reg(&mut frame.regs, dst, out);
            }
            Op::Mul { dst, lhs, rhs, ic } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let out = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) => match a.checked_mul(*b) {
                        Some(p) => PolyValue::Int(p),
                        None => PolyValue::Float(*a as f64 * *b as f64),
                    },
                    _ => PolyValue::Float(l.to_f64() * r.to_f64()),
                };
                heap.feedback_for(&frame.proto)
                    .record_type(ic, out.feedback_type());
                set_reg(&mut frame.regs, dst, out);
            }
            Op::Div { dst, lhs, rhs, ic } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let out = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) if *b != 0 && a % b == 0 => {
                        PolyValue::Int(a / b)
                    }
                    _ => PolyValue::Float(l.to_f64() / r.to_f64()),
                };
                heap.feedback_for(&frame.proto)
                    .record_type(ic, out.feedback_type());
                set_reg(&mut frame.regs, dst, out);
            }
            Op::Mod { dst, lhs, rhs, .. } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let out = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) if *b != 0 => PolyValue::Int(a % b),
                    _ => PolyValue::Float(l.to_f64() % r.to_f64()),
                };
                set_reg(&mut frame.regs, dst, out);
            }
            Op::Neg { dst, src } => {
                let v = get_reg(&frame.regs, src);
                let out = match v {
                    PolyValue::Int(0) => PolyValue::Float(-0.0),
                    PolyValue::Int(n) => match n.checked_neg() {
                        Some(neg) => PolyValue::Int(neg),
                        None => PolyValue::Float(-(n as f64)),
                    },
                    other => PolyValue::Float(-other.to_f64()),
                };
                set_reg(&mut frame.regs, dst, out);
            }
            Op::BitAnd { dst, lhs, rhs } => {
                let out = (get_reg(&frame.regs, lhs).to_f64() as i64)
                    & (get_reg(&frame.regs, rhs).to_f64() as i64);
                set_reg(&mut frame.regs, dst, PolyValue::Int(out));
            }
            Op::BitOr { dst, lhs, rhs } => {
                let out = (get_reg(&frame.regs, lhs).to_f64() as i64)
                    | (get_reg(&frame.regs, rhs).to_f64() as i64);
                set_reg(&mut frame.regs, dst, PolyValue::Int(out));
            }
            Op::BitXor { dst, lhs, rhs } => {
                let out = (get_reg(&frame.regs, lhs).to_f64() as i64)
                    ^ (get_reg(&frame.regs, rhs).to_f64() as i64);
                set_reg(&mut frame.regs, dst, PolyValue::Int(out));
            }
            Op::Shl { dst, lhs, rhs } => {
                let l = get_reg(&frame.regs, lhs).to_f64() as i64;
                let r = (get_reg(&frame.regs, rhs).to_f64() as u32) & 63;
                set_reg(&mut frame.regs, dst, PolyValue::Int(l.wrapping_shl(r)));
            }
            Op::Shr { dst, lhs, rhs } => {
                let l = get_reg(&frame.regs, lhs).to_f64() as i64;
                let r = (get_reg(&frame.regs, rhs).to_f64() as u32) & 63;
                set_reg(&mut frame.regs, dst, PolyValue::Int(l.wrapping_shr(r)));
            }
            Op::Not { dst, src } => {
                let b = !get_reg(&frame.regs, src).is_truthy();
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::TypeOf { dst, src } => {
                let t = get_reg(&frame.regs, src).js_typeof();
                set_reg(&mut frame.regs, dst, PolyValue::Str(PolyString::flat(t)));
            }
            Op::Eq { dst, lhs, rhs } => {
                let b = get_reg(&frame.regs, lhs).loose_eq(&get_reg(&frame.regs, rhs));
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::StrictEq { dst, lhs, rhs } => {
                let b = get_reg(&frame.regs, lhs).strict_eq(&get_reg(&frame.regs, rhs));
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::Neq { dst, lhs, rhs } => {
                let b = !get_reg(&frame.regs, lhs).loose_eq(&get_reg(&frame.regs, rhs));
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::StrictNeq { dst, lhs, rhs } => {
                let b = !get_reg(&frame.regs, lhs).strict_eq(&get_reg(&frame.regs, rhs));
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::Lt { dst, lhs, rhs } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let b = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) => a < b,
                    (PolyValue::Str(a), PolyValue::Str(b)) => {
                        a.to_owned_string() < b.to_owned_string()
                    }
                    _ => l.to_f64() < r.to_f64(),
                };
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::Le { dst, lhs, rhs } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let b = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) => a <= b,
                    _ => l.to_f64() <= r.to_f64(),
                };
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::Gt { dst, lhs, rhs } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let b = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) => a > b,
                    _ => l.to_f64() > r.to_f64(),
                };
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::Ge { dst, lhs, rhs } => {
                let l = get_reg(&frame.regs, lhs);
                let r = get_reg(&frame.regs, rhs);
                let b = match (&l, &r) {
                    (PolyValue::Int(a), PolyValue::Int(b)) => a >= b,
                    _ => l.to_f64() >= r.to_f64(),
                };
                set_reg(&mut frame.regs, dst, PolyValue::Bool(b));
            }
            Op::Jump { target } => frame.pc = target as usize,
            Op::JumpIfTrue { cond, target } => {
                if get_reg(&frame.regs, cond).is_truthy() {
                    frame.pc = target as usize;
                }
            }
            Op::JumpIfFalse { cond, target } => {
                if !get_reg(&frame.regs, cond).is_truthy() {
                    frame.pc = target as usize;
                }
            }
            Op::JumpIfNullish { cond, target } => {
                if matches!(
                    get_reg(&frame.regs, cond),
                    PolyValue::Nil | PolyValue::Imm(ImmKind::JsNull | ImmKind::JsUndefined, _)
                ) {
                    frame.pc = target as usize;
                }
            }
            Op::LoopHeader { .. } => {
                heap.feedback_for(&frame.proto).record_backedge();
                if heap.gc_alloc_since_minor >= heap.gc_minor_threshold {
                    heap.gc_needs_minor = true;
                }
            }
            Op::MakeClosure {
                dst,
                proto_idx,
                upvalues,
            } => {
                let proto = match frame.proto.consts.get(proto_idx as usize) {
                    Some(Constant::Proto(p)) => Arc::clone(p),
                    _ => return Err("MakeClosure constant is not a BytecodeProto".to_string()),
                };
                let captured = upvalues
                    .into_iter()
                    .map(|(is_local, idx)| {
                        if is_local {
                            get_reg(&frame.regs, idx)
                        } else {
                            frame.upvalues.get(idx as usize).cloned().unwrap_or(PolyValue::Nil)
                        }
                    })
                    .collect();
                set_reg(
                    &mut frame.regs,
                    dst,
                    PolyValue::Closure(Arc::new(PolyClosure {
                        proto,
                        upvalues: captured,
                    })),
                );
            }
            Op::Call {
                dst,
                callee,
                arg_base,
                argc,
                ic,
            } => {
                let fn_val = get_reg(&frame.regs, callee);
                let args: Vec<PolyValue> = (0..argc)
                    .map(|i| get_reg(&frame.regs, arg_base + i))
                    .collect();
                match fn_val {
                    PolyValue::Closure(closure) => {
                        heap.feedback_for(&frame.proto)
                            .record_call(ic, closure.proto.id);
                        heap.feedback_for(&closure.proto).record_invocation();
                        let next_frame =
                            InterpFrame::new(Arc::clone(&closure.proto), closure.upvalues.clone(), &args);
                        return Ok(StepControl::CallFrame {
                            callee: next_frame,
                            dst,
                        });
                    }
                    PolyValue::Builtin(name) => {
                        match call_femacs_sdk_builtin(heap, &name, &args) {
                            Ok(Some(res)) => {
                                set_reg(&mut frame.regs, dst, res);
                                return Ok(StepControl::Next);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                return Ok(StepControl::Throw(heap.make_js_error(&err)));
                            }
                        }
                        if name == "Promise" {
                            return Ok(StepControl::Throw(heap.make_js_error(
                                "TypeError: Promise constructor cannot be invoked without 'new'",
                            )));
                        }
                        let bridge_opt = heap
                            .platform_bridge
                            .clone()
                            .or_else(super::default_platform_bridge);
                        let res = if let Some(bridge) = bridge_opt {
                            match bridge.call_wintercg(heap, &name, &args) {
                                Some(r) => r?,
                                None => js_builtins::call_builtin_with_this(heap, &name, &PolyValue::Imm(ImmKind::JsUndefined, 0), &args)?,
                            }
                        } else {
                            js_builtins::call_builtin_with_this(heap, &name, &PolyValue::Imm(ImmKind::JsUndefined, 0), &args)?
                        };
                        set_reg(&mut frame.regs, dst, res);
                    }
                    other => {
                        let err = heap.make_js_error(&format!(
                            "TypeError: {} is not a function",
                            other.to_display_string()
                        ));
                        return Ok(StepControl::Throw(err));
                    }
                }
            }
            Op::TailCall {
                callee,
                arg_base,
                argc,
            } => {
                let fn_val = get_reg(&frame.regs, callee);
                let args: Vec<PolyValue> = (0..argc)
                    .map(|i| get_reg(&frame.regs, arg_base + i))
                    .collect();
                match fn_val {
                    PolyValue::Closure(closure) => {
                        heap.feedback_for(&closure.proto).record_invocation();
                        return Ok(StepControl::TailCallFrame(InterpFrame::new(
                            Arc::clone(&closure.proto),
                            closure.upvalues.clone(),
                            &args,
                        )));
                    }
                    PolyValue::Builtin(name) => {
                        match call_femacs_sdk_builtin(heap, &name, &args) {
                            Ok(Some(res)) => {
                                return Ok(StepControl::Return(res));
                            }
                            Ok(None) => {}
                            Err(err) => {
                                return Ok(StepControl::Throw(heap.make_js_error(&err)));
                            }
                        }
                        let bridge_opt = heap
                            .platform_bridge
                            .clone()
                            .or_else(super::default_platform_bridge);
                        let res = if let Some(bridge) = bridge_opt {
                            match bridge.call_wintercg(heap, &name, &args) {
                                Some(r) => r?,
                                None => js_builtins::call_builtin(heap, &name, &args)?,
                            }
                        } else {
                            js_builtins::call_builtin(heap, &name, &args)?
                        };
                        return Ok(StepControl::Return(res));
                    }
                    other => {
                        return Err(format!("TypeError: {} is not a function", other.to_display_string()));
                    }
                }
            }
            Op::CallMethod {
                dst,
                recv,
                name_idx,
                arg_base,
                argc,
                ..
            } => {
                let name = const_str(&frame.proto, name_idx)?;
                let receiver = get_reg(&frame.regs, recv);
                let args: Vec<PolyValue> = (0..argc)
                    .map(|i| get_reg(&frame.regs, arg_base + i))
                    .collect();
                if matches!(&receiver, PolyValue::Closure(_) | PolyValue::Builtin(_))
                    && name == "bind"
                {
                    let this_arg = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let bound_args: Vec<PolyValue> = args.iter().skip(1).cloned().collect();
                    let bid = heap.alloc_id();
                    let bound_val = PolyValue::Builtin(format!("__bound__:{bid}"));
                    let meta_oid = heap.ensure_builtin_props(&format!("__bound__:{bid}"));
                    let _ = heap.set_prop(&PolyValue::Object(meta_oid), "__target__", receiver);
                    let _ = heap.set_prop(&PolyValue::Object(meta_oid), "__this__", this_arg);
                    let aid = heap.alloc_array(bound_args);
                    let _ = heap.set_prop(&PolyValue::Object(meta_oid), "__args__", PolyValue::Array(aid));
                    set_reg(&mut frame.regs, dst, bound_val);
                    return Ok(StepControl::Next);
                }
                if name == "hasOwnProperty" {
                    let key = args.first().map_or_else(String::new, |v| v.to_display_string());
                    let has = match &receiver {
                        PolyValue::Object(oid) => heap
                            .objects
                            .get(oid)
                            .is_some_and(|o| o.get(&heap.shapes, &key).is_some()),
                        PolyValue::Array(aid) => {
                            if key == "length" {
                                true
                            } else if let Ok(idx) = key.parse::<usize>() {
                                heap.arrays.get(aid).is_some_and(|a| idx < a.len())
                            } else {
                                heap.array_props.contains_key(&(*aid, key))
                            }
                        }
                        PolyValue::Closure(_) | PolyValue::Builtin(_) => {
                            let oid = match &receiver {
                                PolyValue::Closure(cl) => Some(heap.ensure_fn_props(cl)),
                                PolyValue::Builtin(b) => Some(heap.ensure_builtin_props(b)),
                                _ => None,
                            };
                            oid.is_some_and(|id| heap.objects.get(&id).is_some_and(|o| o.get(&heap.shapes, &key).is_some()))
                        }
                        _ => false,
                    };
                    set_reg(&mut frame.regs, dst, PolyValue::Bool(has));
                    return Ok(StepControl::Next);
                }
                if name == "propertyIsEnumerable" {
                    let key = args.first().map_or_else(String::new, |v| v.to_display_string());
                    let en = match &receiver {
                        PolyValue::Object(oid) => {
                            heap.objects.get(oid).is_some_and(|o| o.get(&heap.shapes, &key).is_some())
                                && heap.is_object_enumerable(*oid, &key)
                        }
                        PolyValue::Array(aid) => key.parse::<usize>().ok().is_some_and(|i| {
                            heap.arrays.get(aid).is_some_and(|a| i < a.len())
                        }),
                        _ => false,
                    };
                    set_reg(&mut frame.regs, dst, PolyValue::Bool(en));
                    return Ok(StepControl::Next);
                }
                if name == "isPrototypeOf" {
                    let ok = match (&receiver, args.first()) {
                        (PolyValue::Object(proto_id), Some(PolyValue::Object(start_oid))) => {
                            let mut oid = *start_oid;
                            let mut found = false;
                            for _ in 0..32 {
                                let next = heap.objects.get(&oid).and_then(|o| o.proto_id);
                                if next == Some(*proto_id) {
                                    found = true;
                                    break;
                                }
                                match next {
                                    Some(n) => oid = n,
                                    None => break,
                                }
                            }
                            found
                        }
                        _ => false,
                    };
                    set_reg(&mut frame.regs, dst, PolyValue::Bool(ok));
                    return Ok(StepControl::Next);
                }
                if name == "valueOf" {
                    set_reg(&mut frame.regs, dst, receiver);
                    return Ok(StepControl::Next);
                }
                if name == "toString" && matches!(&receiver, PolyValue::Int(_) | PolyValue::Float(_) | PolyValue::Bool(_) | PolyValue::Symbol(_)) {
                    let s = match (&receiver, args.first()) {
                        (PolyValue::Int(n), Some(PolyValue::Int(radix))) if (2..=36).contains(radix) => {
                            format_int_radix(*n, *radix as u32)
                        }
                        _ => receiver.to_display_string(),
                    };
                    set_reg(&mut frame.regs, dst, PolyValue::Str(PolyString::flat(s)));
                    return Ok(StepControl::Next);
                }
                if matches!(&receiver, PolyValue::Object(oid) if heap.js_maps.contains_key(oid) || heap.js_sets.contains_key(oid))
                    && name == "forEach"
                {
                    if let (PolyValue::Object(oid), Some(PolyValue::Closure(cb))) = (&receiver, args.first().cloned()) {
                        let this_arg = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                        if let Some(entries) = heap.js_maps.get(oid).cloned() {
                            for (k, v) in entries {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&cb.proto),
                                    cb.upvalues.clone(),
                                    &[v, k, receiver.clone()],
                                    this_arg.clone(),
                                );
                                let _ = resume_frame(heap, cf)?;
                            }
                        } else if let Some(items) = heap.js_sets.get(oid).cloned() {
                            for v in items {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&cb.proto),
                                    cb.upvalues.clone(),
                                    &[v.clone(), v, receiver.clone()],
                                    this_arg.clone(),
                                );
                                let _ = resume_frame(heap, cf)?;
                            }
                        }
                        set_reg(&mut frame.regs, dst, PolyValue::Imm(ImmKind::JsUndefined, 0));
                        return Ok(StepControl::Next);
                    }
                }
                if matches!(&receiver, PolyValue::Array(_))
                    && matches!(
                        name.as_str(),
                        "forEach" | "map" | "filter" | "every" | "some"
                            | "reduce" | "reduceRight" | "find" | "findIndex"
                            | "findLast" | "findLastIndex" | "flatMap" | "sort"
                    )
                {
                    if let PolyValue::Array(aid) = &receiver {
                        let aid = *aid;
                        if name == "sort" {
                            let mut items = heap.arrays.get(&aid).map(|a| a.to_vec()).unwrap_or_default();
                            if let Some(PolyValue::Closure(cmp)) = args.first().cloned() {
                                let len = items.len();
                                for i in 1..len {
                                    let mut j = i;
                                    while j > 0 {
                                        let cf = InterpFrame::new(
                                            Arc::clone(&cmp.proto),
                                            cmp.upvalues.clone(),
                                            &[items[j - 1].clone(), items[j].clone()],
                                        );
                                        let r = resume_frame(heap, cf)?.to_f64();
                                        if r > 0.0 {
                                            items.swap(j - 1, j);
                                            j -= 1;
                                        } else {
                                            break;
                                        }
                                    }
                                }
                            } else {
                                items.sort_by(|a, b| a.to_display_string().cmp(&b.to_display_string()));
                            }
                            heap.arrays.insert(aid, js_builtins::JsArrayData::from_values(items));
                            set_reg(&mut frame.regs, dst, receiver);
                            return Ok(StepControl::Next);
                        }
                        if let Some(cb_val @ (PolyValue::Closure(_) | PolyValue::Builtin(_))) = args.first().cloned() {
                            let items = heap.arrays.get(&aid).map(|a| a.to_vec()).unwrap_or_default();
                            let this_arg = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                            let invoke_cb = |heap: &mut PolyHeap, cb_v: &PolyValue, cargs: &[PolyValue], cthis: PolyValue| -> Result<PolyValue, String> {
                                match cb_v {
                                    PolyValue::Closure(cb) => {
                                        let cf = InterpFrame::with_this(
                                            Arc::clone(&cb.proto),
                                            cb.upvalues.clone(),
                                            cargs,
                                            cthis,
                                        );
                                        resume_frame(heap, cf)
                                    }
                                    PolyValue::Builtin(bname) => {
                                        js_builtins::call_builtin_with_this(heap, bname, &cthis, cargs)
                                    }
                                    _ => Err("TypeError: callback is not a function".to_string()),
                                }
                            };
                            if name == "reduce" || name == "reduceRight" {
                                let rev = name == "reduceRight";
                                let mut acc;
                                let start_idx;
                                if args.len() >= 2 {
                                    acc = args[1].clone();
                                    start_idx = 0usize;
                                } else {
                                    if items.is_empty() {
                                        return Err("TypeError: Reduce of empty array with no initial value".to_string());
                                    }
                                    acc = if rev { items[items.len() - 1].clone() } else { items[0].clone() };
                                    start_idx = 1usize;
                                }
                                let order: Vec<usize> = if rev {
                                    (0..items.len().saturating_sub(start_idx)).rev().collect()
                                } else {
                                    (start_idx..items.len()).collect()
                                };
                                for idx in order {
                                    acc = invoke_cb(
                                        heap,
                                        &cb_val,
                                        &[acc, items[idx].clone(), PolyValue::Int(idx as i64), receiver.clone()],
                                        PolyValue::Imm(ImmKind::JsUndefined, 0),
                                    )?;
                                }
                                set_reg(&mut frame.regs, dst, acc);
                                return Ok(StepControl::Next);
                            }
                            let mut out_items = Vec::new();
                            let mut flag = name == "every";
                            let mut found_val = PolyValue::Imm(ImmKind::JsUndefined, 0);
                            let mut found_idx: i64 = -1;
                            let iter_indices: Vec<usize> = if name == "findLast" || name == "findLastIndex" {
                                (0..items.len()).rev().collect()
                            } else {
                                (0..items.len()).collect()
                            };
                            for idx in iter_indices {
                                let item = &items[idx];
                                let res = invoke_cb(
                                    heap,
                                    &cb_val,
                                    &[item.clone(), PolyValue::Int(idx as i64), receiver.clone()],
                                    this_arg.clone(),
                                )?;
                                match name.as_str() {
                                    "forEach" => {}
                                    "map" => out_items.push(res),
                                    "flatMap" => {
                                        if let PolyValue::Array(sub_id) = res {
                                            if let Some(sub) = heap.arrays.get(&sub_id) {
                                                out_items.extend(sub.to_vec());
                                                continue;
                                            }
                                        }
                                        out_items.push(res);
                                    }
                                    "filter" => {
                                        if res.is_truthy() {
                                            out_items.push(item.clone());
                                        }
                                    }
                                    "every" => {
                                        if !res.is_truthy() {
                                            flag = false;
                                            break;
                                        }
                                    }
                                    "some" => {
                                        if res.is_truthy() {
                                            flag = true;
                                            break;
                                        }
                                    }
                                    "find" | "findLast" => {
                                        if res.is_truthy() {
                                            found_val = item.clone();
                                            break;
                                        }
                                    }
                                    "findIndex" | "findLastIndex" => {
                                        if res.is_truthy() {
                                            found_idx = idx as i64;
                                            break;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let ret = match name.as_str() {
                                "forEach" => PolyValue::Imm(ImmKind::JsUndefined, 0),
                                "map" | "filter" | "flatMap" => PolyValue::Array(heap.alloc_array(out_items)),
                                "find" | "findLast" => found_val,
                                "findIndex" | "findLastIndex" => PolyValue::Int(found_idx),
                                _ => PolyValue::Bool(flag),
                            };
                            set_reg(&mut frame.regs, dst, ret);
                            return Ok(StepControl::Next);
                        }
                    }
                }
                if matches!(&receiver, PolyValue::Closure(_) | PolyValue::Builtin(_))
                    && (name == "call" || name == "apply")
                {
                    let this_arg = args
                        .first()
                        .cloned()
                        .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let call_args: Vec<PolyValue> = if name == "call" {
                        args.iter().skip(1).cloned().collect()
                    } else {
                        match args.get(1) {
                            Some(PolyValue::Array(aid)) => heap
                                .arrays
                                .get(aid)
                                .map(|a| a.to_vec())
                                .unwrap_or_default(),
                            _ => Vec::new(),
                        }
                    };
                    match receiver {
                        PolyValue::Closure(closure) => {
                            let next_frame = InterpFrame::with_this(
                                Arc::clone(&closure.proto),
                                closure.upvalues.clone(),
                                &call_args,
                                this_arg,
                            );
                            return Ok(StepControl::CallFrame {
                                callee: next_frame,
                                dst,
                            });
                        }
                        PolyValue::Builtin(bname) => {
                            let res = js_builtins::call_builtin_with_this(heap, &bname, &this_arg, &call_args)?;
                            set_reg(&mut frame.regs, dst, res);
                            return Ok(StepControl::Next);
                        }
                        _ => unreachable!(),
                    }
                }
                if matches!(&receiver, PolyValue::Object(oid) if heap.js_maps.contains_key(oid) || heap.js_sets.contains_key(oid) || heap.js_dates.contains_key(oid) || heap.js_dataviews.contains_key(oid)) {
                    let res = js_builtins::call_method(heap, &receiver, &name, &args)?;
                    set_reg(&mut frame.regs, dst, res);
                    return Ok(StepControl::Next);
                }
                if matches!(&receiver, PolyValue::Object(_) | PolyValue::Closure(_) | PolyValue::Builtin(_)) {
                    let prop = heap.get_prop(&receiver, &name);
                    if let PolyValue::Closure(closure) = prop {
                        let next_frame = InterpFrame::with_this(
                            Arc::clone(&closure.proto),
                            closure.upvalues.clone(),
                            &args,
                            receiver,
                        );
                        return Ok(StepControl::CallFrame {
                            callee: next_frame,
                            dst,
                        });
                    }
                    if let PolyValue::Builtin(bname) = prop {
                        match call_femacs_sdk_builtin(heap, &bname, &args) {
                            Ok(Some(res)) => {
                                set_reg(&mut frame.regs, dst, res);
                                return Ok(StepControl::Next);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                return Ok(StepControl::Throw(heap.make_js_error(&err)));
                            }
                        }
                        let bridge_opt = heap
                            .platform_bridge
                            .clone()
                            .or_else(super::default_platform_bridge);
                        let res = if let Some(bridge) = bridge_opt {
                            match bridge.call_wintercg(heap, &bname, &args) {
                                Some(r) => r?,
                                None => js_builtins::call_builtin_with_this(heap, &bname, &receiver, &args)?,
                            }
                        } else {
                            js_builtins::call_builtin_with_this(heap, &bname, &receiver, &args)?
                        };
                        set_reg(&mut frame.regs, dst, res);
                        return Ok(StepControl::Next);
                    }
                }
                let res = js_builtins::call_method(heap, &receiver, &name, &args)?;
                set_reg(&mut frame.regs, dst, res);
            }
            Op::Construct {
                dst,
                ctor,
                arg_base,
                argc,
                ..
            } => {
                let ctor_val = get_reg(&frame.regs, ctor);
                let args: Vec<PolyValue> = (0..argc)
                    .map(|i| get_reg(&frame.regs, arg_base + i))
                    .collect();
                let res = match ctor_val {
                    PolyValue::Builtin(name) => js_builtins::construct_builtin(heap, &name, &args)?,
                    PolyValue::Closure(closure) => {
                        let fn_oid = heap.ensure_fn_props(&closure);
                        let proto_id = match heap.get_prop(&PolyValue::Object(fn_oid), "prototype") {
                            PolyValue::Object(pid) => Some(pid),
                            _ => None,
                        };
                        let obj_id = heap.alloc_object(proto_id);
                        let inst = PolyValue::Object(obj_id);
                        let cframe = InterpFrame::with_this(
                            Arc::clone(&closure.proto),
                            closure.upvalues.clone(),
                            &args,
                            inst.clone(),
                        );
                        match resume_frame(heap, cframe)? {
                            ret @ (PolyValue::Object(_)
                            | PolyValue::Array(_)
                            | PolyValue::Closure(_)) => ret,
                            _ => inst,
                        }
                    }
                    _ => PolyValue::Object(heap.alloc_object(None)),
                };
                set_reg(&mut frame.regs, dst, res);
            }
            Op::Apply {
                dst,
                callee,
                args_vec,
            } => {
                let fn_val = get_reg(&frame.regs, callee);
                let args = match get_reg(&frame.regs, args_vec) {
                    PolyValue::PVec(v) => v.to_vec(),
                    PolyValue::Array(id) => heap
                        .arrays
                        .get(&id)
                        .map(|a| a.to_vec())
                        .unwrap_or_default(),
                    other => vec![other],
                };
                match fn_val {
                    PolyValue::Closure(closure) => {
                        let next_frame = InterpFrame::new(
                            Arc::clone(&closure.proto),
                            closure.upvalues.clone(),
                            &args,
                        );
                        return Ok(StepControl::CallFrame {
                            callee: next_frame,
                            dst,
                        });
                    }
                    PolyValue::Builtin(name) => {
                        match call_femacs_sdk_builtin(heap, &name, &args) {
                            Ok(Some(res)) => {
                                set_reg(&mut frame.regs, dst, res);
                                return Ok(StepControl::Next);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                return Ok(StepControl::Throw(heap.make_js_error(&err)));
                            }
                        }
                        let bridge_opt = heap
                            .platform_bridge
                            .clone()
                            .or_else(super::default_platform_bridge);
                        let res = if let Some(bridge) = bridge_opt {
                            match bridge.call_wintercg(heap, &name, &args) {
                                Some(r) => r?,
                                None => js_builtins::call_builtin(heap, &name, &args)?,
                            }
                        } else {
                            js_builtins::call_builtin(heap, &name, &args)?
                        };
                        set_reg(&mut frame.regs, dst, res);
                    }
                    _ => return Err("TypeError: apply target is not callable".to_string()),
                }
            }
            Op::Return { src } => {
                let val = get_reg(&frame.regs, src);
                return Ok(StepControl::Return(val));
            }
            Op::NewObject { dst } => {
                let obj_proto = heap.js_prototypes.get("Object").copied();
                let id = heap.alloc_object(obj_proto);
                set_reg(&mut frame.regs, dst, PolyValue::Object(id));
            }
            Op::NewArray { dst, start, count } => {
                let items: Vec<PolyValue> = (0..count)
                    .map(|i| get_reg(&frame.regs, start + i))
                    .collect();
                let id = heap.alloc_array(items);
                set_reg(&mut frame.regs, dst, PolyValue::Array(id));
            }
            Op::GetProp {
                dst,
                obj,
                name_idx,
                ic,
            } => {
                let name = const_str(&frame.proto, name_idx)?;
                let target = get_reg(&frame.regs, obj);
                if let PolyValue::Object(id) = target {
                    if let Some((ptarget, phandler)) = heap.js_proxies.get(&id).cloned() {
                        let trap = heap.get_prop(&phandler, "get");
                        let val = match trap {
                            PolyValue::Closure(cl) => {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&cl.proto),
                                    cl.upvalues.clone(),
                                    &[ptarget, PolyValue::Str(PolyString::flat(name)), target],
                                    phandler,
                                );
                                resume_frame(heap, cf)?
                            }
                            PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => {
                                heap.get_prop(&ptarget, &name)
                            }
                            _ => return Err("TypeError: Proxy 'get' trap is not a function".to_string()),
                        };
                        set_reg(&mut frame.regs, dst, val);
                        return Ok(StepControl::Next);
                    }
                    // An own fast slot shadows inherited accessors. Probe it after
                    // proxy traps, before walking the prototype chain by name.
                    if let Some(data) = heap.objects.get(&id) {
                        let shape = data.shape_id;
                        if let Some(fv) = heap.feedback.get_mut(&frame.proto.id) {
                            let cached = fv.slots.get(ic as usize).and_then(|s| s.ic.lookup(shape));
                            if let Some(slot) = cached {
                                if let Some(val) = data.get_cached(shape, slot) {
                                    fv.record_ic(ic, shape, slot, true);
                                    set_reg(&mut frame.regs, dst, val.clone());
                                    return Ok(StepControl::Next);
                                }
                            }
                        }
                    }
                    // Check accessor getters along the prototype chain on misses.
                    let mut cur_acc = Some(id);
                    for _ in 0..32 {
                        let Some(oid) = cur_acc else { break };
                        if heap.objects.get(&oid).is_some_and(|o| o.get(&heap.shapes, &name).is_some()) {
                            break;
                        }
                        if let Some((Some(PolyValue::Closure(getter)), _)) = heap.accessors.get(&(oid, name.clone())).cloned() {
                            let cf = InterpFrame::with_this(
                                Arc::clone(&getter.proto),
                                getter.upvalues.clone(),
                                &[],
                                target,
                            );
                            return Ok(StepControl::CallFrame { callee: cf, dst });
                        }
                        cur_acc = heap.objects.get(&oid).and_then(|o| o.proto_id);
                    }
                    if let Some(data) = heap.objects.get(&id) {
                        let shape = data.shape_id;
                        if let Some(slot) = heap.shapes.lookup_slot(shape, &name) {
                            heap.feedback_for(&frame.proto)
                                .record_ic(ic, shape, slot, false);
                        }
                    }
                }
                if let PolyValue::Closure(cl) = &target {
                    if let Some(&fn_oid) = heap.fn_props.get(&cl.proto.id) {
                        let mut cur_acc = Some(fn_oid);
                        for _ in 0..32 {
                            let Some(oid) = cur_acc else { break };
                            if heap.objects.get(&oid).is_some_and(|o| o.get(&heap.shapes, &name).is_some()) {
                                break;
                            }
                            if let Some((Some(PolyValue::Closure(getter)), _)) = heap.accessors.get(&(oid, name.clone())).cloned() {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&getter.proto),
                                    getter.upvalues.clone(),
                                    &[],
                                    target,
                                );
                                return Ok(StepControl::CallFrame { callee: cf, dst });
                            }
                            cur_acc = heap.objects.get(&oid).and_then(|o| o.proto_id);
                        }
                    }
                }
                let val = heap.get_prop(&target, &name);
                set_reg(&mut frame.regs, dst, val);
            }
            Op::SetProp {
                obj,
                name_idx,
                val,
                ic,
            } => {
                let name = const_str(&frame.proto, name_idx)?;
                let target = get_reg(&frame.regs, obj);
                let value = get_reg(&frame.regs, val);
                if let PolyValue::Object(id) = target {
                    if let Some((ptarget, phandler)) = heap.js_proxies.get(&id).cloned() {
                        let trap = heap.get_prop(&phandler, "set");
                        match trap {
                            PolyValue::Closure(cl) => {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&cl.proto),
                                    cl.upvalues.clone(),
                                    &[ptarget, PolyValue::Str(PolyString::flat(name)), value, target],
                                    phandler,
                                );
                                let _ = resume_frame(heap, cf)?;
                            }
                            PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => {
                                let _ = heap.set_prop(&ptarget, &name, value)?;
                            }
                            _ => return Err("TypeError: Proxy 'set' trap is not a function".to_string()),
                        }
                        return Ok(StepControl::Next);
                    }
                    let mut cur_acc = Some(id);
                    for _ in 0..32 {
                        let Some(oid) = cur_acc else { break };
                        if let Some((_, Some(PolyValue::Closure(setter)))) = heap.accessors.get(&(oid, name.clone())).cloned() {
                            let cf = InterpFrame::with_this(
                                Arc::clone(&setter.proto),
                                setter.upvalues.clone(),
                                &[value],
                                target,
                            );
                            let _ = resume_frame(heap, cf)?;
                            return Ok(StepControl::Next);
                        }
                        cur_acc = heap.objects.get(&oid).and_then(|o| o.proto_id);
                    }
                }
                if let PolyValue::Closure(cl) = &target {
                    if let Some(&fn_oid) = heap.fn_props.get(&cl.proto.id) {
                        let mut cur_acc = Some(fn_oid);
                        for _ in 0..32 {
                            let Some(oid) = cur_acc else { break };
                            if let Some((_, Some(PolyValue::Closure(setter)))) = heap.accessors.get(&(oid, name.clone())).cloned() {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&setter.proto),
                                    setter.upvalues.clone(),
                                    &[value],
                                    target,
                                );
                                let _ = resume_frame(heap, cf)?;
                                return Ok(StepControl::Next);
                            }
                            cur_acc = heap.objects.get(&oid).and_then(|o| o.proto_id);
                        }
                    }
                }
                let (shape, slot) = heap.set_prop(&target, &name, value)?;
                if slot != u32::MAX {
                    heap.feedback_for(&frame.proto)
                        .record_ic(ic, shape, slot, false);
                }
            }
            Op::DeleteProp { dst, obj, name_idx } => {
                let name = const_str(&frame.proto, name_idx)?;
                let target = get_reg(&frame.regs, obj);
                let ok = if let PolyValue::Object(id) = target {
                    if let Some((ptarget, phandler)) = heap.js_proxies.get(&id).cloned() {
                        let trap = heap.get_prop(&phandler, "deleteProperty");
                        match trap {
                            PolyValue::Closure(cl) => {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&cl.proto),
                                    cl.upvalues.clone(),
                                    &[ptarget, PolyValue::Str(PolyString::flat(name))],
                                    phandler,
                                );
                                resume_frame(heap, cf)?.is_truthy()
                            }
                            PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => {
                                if let PolyValue::Object(tid) = ptarget {
                                    let shapes = &heap.shapes;
                                    heap.objects.get_mut(&tid).map(|o| o.delete(shapes, &name).unwrap_or(false)).unwrap_or(true)
                                } else {
                                    false
                                }
                            }
                            _ => return Err("TypeError: Proxy 'deleteProperty' trap is not a function".to_string()),
                        }
                    } else {
                        let shapes = &heap.shapes;
                        heap.objects
                            .get_mut(&id)
                            .map(|o| o.delete(shapes, &name).unwrap_or(false))
                            .unwrap_or(true)
                    }
                } else {
                    false
                };
                set_reg(&mut frame.regs, dst, PolyValue::Bool(ok));
            }
            Op::GetElem { dst, obj, key, .. } => {
                let target = get_reg(&frame.regs, obj);
                let k = get_reg(&frame.regs, key);
                if let PolyValue::Object(id) = target {
                    if let Some((ptarget, phandler)) = heap.js_proxies.get(&id).cloned() {
                        let kstr = k.to_display_string();
                        let trap = heap.get_prop(&phandler, "get");
                        let val = match trap {
                            PolyValue::Closure(cl) => {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&cl.proto),
                                    cl.upvalues.clone(),
                                    &[ptarget, PolyValue::Str(PolyString::flat(kstr)), target],
                                    phandler,
                                );
                                resume_frame(heap, cf)?
                            }
                            PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => {
                                heap.get_prop(&ptarget, &kstr)
                            }
                            _ => return Err("TypeError: Proxy 'get' trap is not a function".to_string()),
                        };
                        set_reg(&mut frame.regs, dst, val);
                        return Ok(StepControl::Next);
                    }
                }
                let val = match (&target, &k) {
                    (PolyValue::Array(id), PolyValue::Int(idx)) if *idx >= 0 => heap
                        .arrays
                        .get(id)
                        .and_then(|a| a.get(*idx as usize))
                        .or_else(|| heap.array_props.get(&(*id, idx.to_string())).cloned())
                        .unwrap_or(PolyValue::Nil),
                    (PolyValue::PVec(v), PolyValue::Int(idx)) if *idx >= 0 => {
                        v.get(*idx as usize).cloned().unwrap_or(PolyValue::Nil)
                    }
                    (PolyValue::PHamt(m), k) => {
                        m.get(&k.to_display_string()).cloned().unwrap_or(PolyValue::Nil)
                    }
                    (PolyValue::TypedArray(id), PolyValue::Int(idx)) if *idx >= 0 => {
                        js_builtins::typed_array_get(heap, *id, *idx as usize)
                            .unwrap_or(PolyValue::Nil)
                    }
                    (obj, k) => heap.get_prop(obj, &k.to_display_string()),
                };
                set_reg(&mut frame.regs, dst, val);
            }
            Op::SetElem { obj, key, val, .. } => {
                let target = get_reg(&frame.regs, obj);
                let k = get_reg(&frame.regs, key);
                let v = get_reg(&frame.regs, val);
                if let PolyValue::Object(id) = target {
                    if let Some((ptarget, phandler)) = heap.js_proxies.get(&id).cloned() {
                        let kstr = k.to_display_string();
                        let trap = heap.get_prop(&phandler, "set");
                        match trap {
                            PolyValue::Closure(cl) => {
                                let cf = InterpFrame::with_this(
                                    Arc::clone(&cl.proto),
                                    cl.upvalues.clone(),
                                    &[ptarget, PolyValue::Str(PolyString::flat(kstr)), v, target],
                                    phandler,
                                );
                                let _ = resume_frame(heap, cf)?;
                            }
                            PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => {
                                let _ = heap.set_prop(&ptarget, &kstr, v)?;
                            }
                            _ => return Err("TypeError: Proxy 'set' trap is not a function".to_string()),
                        }
                        return Ok(StepControl::Next);
                    }
                }
                match (&target, &k) {
                    (PolyValue::Array(id), PolyValue::Int(idx)) if *idx >= 0 => {
                        if (*idx as usize) >= 1_000_000 {
                            heap.array_props.insert((*id, idx.to_string()), v);
                        } else {
                            let v_clone = v.clone();
                            if let Some(arr) = heap.arrays.get_mut(id) {
                                arr.set(*idx as usize, v);
                            }
                            heap.record_write_barrier(*id, true, &v_clone);
                        }
                    }
                    (PolyValue::TypedArray(id), PolyValue::Int(idx)) if *idx >= 0 => {
                        js_builtins::typed_array_set(heap, *id, *idx as usize, v);
                    }
                    (obj, k) => {
                        let _ = heap.set_prop(obj, &k.to_display_string(), v)?;
                    }
                }
            }
            Op::Concat { dst, start, count } => {
                let mut acc = PolyString::flat("");
                for i in 0..count {
                    let part = PolyString::flat(get_reg(&frame.regs, start + i).to_display_string());
                    acc = PolyString::concat(&acc, &part);
                }
                set_reg(&mut frame.regs, dst, PolyValue::Str(acc));
            }
            Op::NewPVec { dst, start, count } => {
                let v = PersistentVec::from_iter_items(
                    (0..count).map(|i| get_reg(&frame.regs, start + i)),
                );
                set_reg(&mut frame.regs, dst, PolyValue::PVec(v));
            }
            Op::NewPHamt {
                dst,
                start,
                pair_count,
            } => {
                let mut map = PersistentHamt::new();
                for i in 0..pair_count {
                    let k = get_reg(&frame.regs, start + i * 2).to_display_string();
                    let v = get_reg(&frame.regs, start + i * 2 + 1);
                    map = map.insert(k, v);
                }
                set_reg(&mut frame.regs, dst, PolyValue::PHamt(map));
            }
            Op::NewPList { dst, start, count } => {
                let mut list = PersistentList::new();
                for i in (0..count).rev() {
                    list = list.cons(get_reg(&frame.regs, start + i));
                }
                set_reg(&mut frame.regs, dst, PolyValue::PList(list));
            }
            Op::NewPQueue { dst, start, count } => {
                let mut q = PersistentQueue::new();
                for i in 0..count {
                    q = q.enqueue(get_reg(&frame.regs, start + i));
                }
                set_reg(&mut frame.regs, dst, PolyValue::PQueue(q));
            }
            Op::Cons { dst, car, cdr } => {
                let a = get_reg(&frame.regs, car);
                let b = get_reg(&frame.regs, cdr);
                set_reg(&mut frame.regs, dst, PolyValue::Cons(Arc::new((a, b))));
            }
            Op::Car { dst, src } => {
                let v = match get_reg(&frame.regs, src) {
                    PolyValue::Cons(c) => c.0.clone(),
                    _ => PolyValue::Nil,
                };
                set_reg(&mut frame.regs, dst, v);
            }
            Op::Cdr { dst, src } => {
                let v = match get_reg(&frame.regs, src) {
                    PolyValue::Cons(c) => c.1.clone(),
                    _ => PolyValue::Nil,
                };
                set_reg(&mut frame.regs, dst, v);
            }
            Op::AllocCell { dst, src } => {
                let v = get_reg(&frame.regs, src);
                let id = heap.alloc_cell(v);
                set_reg(&mut frame.regs, dst, PolyValue::Cell(id));
            }
            Op::LoadCell { dst, cell } => {
                let v = match get_reg(&frame.regs, cell) {
                    PolyValue::Cell(id) => heap.load_cell(id),
                    other => other,
                };
                set_reg(&mut frame.regs, dst, v);
            }
            Op::StoreCell { cell, src } => {
                let v = get_reg(&frame.regs, src);
                if let PolyValue::Cell(id) = get_reg(&frame.regs, cell) {
                    heap.store_cell(id, v);
                }
            }
            Op::LoadThis { dst } => {
                let this_val = frame.this_val.clone();
                set_reg(&mut frame.regs, dst, this_val);
            }
            Op::LoadArguments { dst } => {
                let aid = heap.alloc_array(frame.call_args.clone());
                set_reg(&mut frame.regs, dst, PolyValue::Array(aid));
            }
            Op::LoadNewTarget { dst } => {
                let nt = heap.get_global("__new_target__");
                set_reg(&mut frame.regs, dst, nt);
            }
            Op::NewObjWithProto { dst, proto } => {
                let pid = match get_reg(&frame.regs, proto) {
                    PolyValue::Object(id) => Some(id),
                    _ => None,
                };
                let oid = heap.alloc_object(pid);
                if let Some(p) = pid {
                    let _ = heap.set_prop(&PolyValue::Object(oid), "__proto__", PolyValue::Object(p));
                }
                set_reg(&mut frame.regs, dst, PolyValue::Object(oid));
            }
            Op::DefineProp { obj, name_idx, val, .. } => {
                let name = const_str(&frame.proto, name_idx)?;
                let target = get_reg(&frame.regs, obj);
                let v = get_reg(&frame.regs, val);
                let _ = heap.set_prop(&target, &name, v)?;
            }
            Op::DefineAccessor { obj, name_idx, getter, setter, has_get, has_set } => {
                let name = const_str(&frame.proto, name_idx)?;
                let target = get_reg(&frame.regs, obj);
                let oid_opt = match target {
                    PolyValue::Object(oid) => Some(oid),
                    PolyValue::Closure(ref cl) => Some(heap.ensure_fn_props(cl)),
                    _ => None,
                };
                if let Some(oid) = oid_opt {
                    let g = if has_get { Some(get_reg(&frame.regs, getter)) } else { None };
                    let s = if has_set { Some(get_reg(&frame.regs, setter)) } else { None };
                    heap.accessors.insert((oid, name), (g, s));
                }
            }
            Op::InOp { dst, key, obj } => {
                let k = get_reg(&frame.regs, key).to_display_string();
                let target = get_reg(&frame.regs, obj);
                let present = match target {
                    PolyValue::Object(id) => !matches!(heap.get_prop(&PolyValue::Object(id), &k), PolyValue::Nil),
                    PolyValue::Array(id) => {
                        if let Ok(idx) = k.parse::<usize>() {
                            heap.arrays.get(&id).is_some_and(|a| idx < a.len())
                        } else {
                            k == "length" || heap.array_props.contains_key(&(id, k.clone()))
                                || !matches!(heap.get_prop(&PolyValue::Array(id), &k), PolyValue::Nil)
                        }
                    }
                    PolyValue::Closure(_) | PolyValue::Builtin(_) => {
                        !matches!(heap.get_prop(&target, &k), PolyValue::Nil)
                    }
                    _ => return Err(format!("TypeError: Cannot use 'in' operator to search for '{k}' in non-object")),
                };
                set_reg(&mut frame.regs, dst, PolyValue::Bool(present));
            }
            Op::InstanceOf { dst, obj, ctor } => {
                let target = get_reg(&frame.regs, obj);
                let ctor_v = get_reg(&frame.regs, ctor);
                let ok = match (&target, &ctor_v) {
                    (PolyValue::Object(oid), PolyValue::Object(_) | PolyValue::Closure(_) | PolyValue::Builtin(_)) => {
                        let proto_target = heap.get_prop(&ctor_v, "prototype");
                        let mut cur = Some(*oid);
                        let mut found = false;
                        for _ in 0..32 {
                            let Some(id) = cur else { break };
                            let p = heap.objects.get(&id).and_then(|o| o.proto_id);
                            if let PolyValue::Object(pid) = proto_target {
                                if p == Some(pid) {
                                    found = true;
                                    break;
                                }
                            }
                            cur = p;
                        }
                        found
                    }
                    (PolyValue::Array(_), PolyValue::Builtin(b)) if b == "Array" || b == "Object" => true,
                    (PolyValue::RegExp(_), PolyValue::Builtin(b)) if b == "RegExp" || b == "Object" => true,
                    (PolyValue::Promise(_), PolyValue::Builtin(b)) if b == "Promise" || b == "Object" => true,
                    (PolyValue::ArrayBuffer(_), PolyValue::Builtin(b)) if b == "ArrayBuffer" || b == "Object" => true,
                    (PolyValue::TypedArray(_), PolyValue::Builtin(b)) if b.ends_with("Array") || b == "Object" => true,
                    (PolyValue::Closure(_) | PolyValue::Builtin(_), PolyValue::Builtin(b)) if b == "Function" || b == "Object" => true,
                    _ => false,
                };
                set_reg(&mut frame.regs, dst, PolyValue::Bool(ok));
            }
            Op::ForInKeys { dst, obj } => {
                let keys = match get_reg(&frame.regs, obj) {
                    PolyValue::Object(id) => {
                        let mut out = Vec::new();
                        let mut seen = std::collections::HashSet::new();
                        let mut cur = Some(id);
                        for _ in 0..32 {
                            let Some(oid) = cur else { break };
                            let (own, next) = match heap.objects.get(&oid) {
                                Some(o) => (o.own_keys(&heap.shapes), o.proto_id),
                                None => break,
                            };
                            for k in own {
                                if heap.is_object_enumerable(oid, &k) && seen.insert(k.clone()) {
                                    out.push(PolyValue::Str(PolyString::flat(k)));
                                }
                            }
                            cur = next;
                        }
                        out
                    }
                    PolyValue::Array(id) => (0..heap.arrays.get(&id).map_or(0, |a| a.len()))
                        .map(|i| PolyValue::Str(PolyString::flat(i.to_string())))
                        .collect(),
                    _ => Vec::new(),
                };
                let aid = heap.alloc_array(keys);
                set_reg(&mut frame.regs, dst, PolyValue::Array(aid));
            }
            Op::GetIterator { dst, iterable } => {
                let items = match get_reg(&frame.regs, iterable) {
                    PolyValue::Array(id) => heap.arrays.get(&id).map(|a| a.to_vec()).unwrap_or_default(),
                    PolyValue::Object(id) if heap.js_maps.contains_key(&id) => {
                        let entries = heap.js_maps.get(&id).cloned().unwrap_or_default();
                        entries
                            .into_iter()
                            .map(|(k, v)| PolyValue::Array(heap.alloc_array(vec![k, v])))
                            .collect()
                    }
                    PolyValue::Object(id) if heap.js_sets.contains_key(&id) => {
                        heap.js_sets.get(&id).cloned().unwrap_or_default()
                    }
                    PolyValue::PVec(v) => v.to_vec(),
                    PolyValue::PSet(s) => s.to_vec().into_iter().map(|k| PolyValue::Str(PolyString::flat(k))).collect(),
                    PolyValue::PList(l) => l.to_vec(),
                    PolyValue::Str(s) => s
                        .to_owned_string()
                        .chars()
                        .map(|c| PolyValue::Str(PolyString::flat(c.to_string())))
                        .collect(),
                    PolyValue::TypedArray(id) => {
                        let len = heap.typed_arrays.get(&id).map_or(0, |t| t.length);
                        (0..len)
                            .filter_map(|i| js_builtins::typed_array_get(heap, id, i))
                            .collect()
                    }
                    _ => Vec::new(),
                };
                let id = heap.alloc_iterator(items);
                set_reg(&mut frame.regs, dst, PolyValue::Iterator(id));
            }
            Op::IterNext { dst_val, dst_done, iter } => {
                let (val, done) = match get_reg(&frame.regs, iter) {
                    PolyValue::Iterator(id) => match heap.iterators.get_mut(&id) {
                        Some(st) if st.index < st.items.len() => {
                            let v = st.items[st.index].clone();
                            st.index += 1;
                            (v, false)
                        }
                        _ => (PolyValue::Imm(ImmKind::JsUndefined, 0), true),
                    },
                    _ => (PolyValue::Imm(ImmKind::JsUndefined, 0), true),
                };
                set_reg(&mut frame.regs, dst_val, val);
                set_reg(&mut frame.regs, dst_done, PolyValue::Bool(done));
            }
            Op::SpreadPush { arr, src } => {
                if let PolyValue::Array(aid) = get_reg(&frame.regs, arr) {
                    let items = match get_reg(&frame.regs, src) {
                        PolyValue::Array(sid) => heap.arrays.get(&sid).map(|a| a.to_vec()).unwrap_or_default(),
                        PolyValue::PVec(v) => v.to_vec(),
                        other => vec![other],
                    };
                    if let Some(target) = heap.arrays.get_mut(&aid) {
                        for it in items {
                            target.push(it);
                        }
                    }
                }
            }
            Op::ApplySpread { dst, callee, args_arr } => {
                let fn_v = get_reg(&frame.regs, callee);
                let items = match get_reg(&frame.regs, args_arr) {
                    PolyValue::Array(aid) => heap.arrays.get(&aid).map(|a| a.to_vec()).unwrap_or_default(),
                    PolyValue::PVec(v) => v.to_vec(),
                    _ => Vec::new(),
                };
                let res = match fn_v {
                    PolyValue::Builtin(name) => js_builtins::call_builtin(heap, &name, &items)?,
                    PolyValue::Closure(cl) => {
                        let sub_frame = InterpFrame::new(Arc::clone(&cl.proto), cl.upvalues.clone(), &items);
                        resume_frame(heap, sub_frame)?
                    }
                    _ => PolyValue::Imm(ImmKind::JsUndefined, 0),
                };
                set_reg(&mut frame.regs, dst, res);
            }
            Op::Pow { dst, lhs, rhs } => {
                let a = get_reg(&frame.regs, lhs).to_f64();
                let b = get_reg(&frame.regs, rhs).to_f64();
                set_reg(&mut frame.regs, dst, PolyValue::Float(a.powf(b)));
            }
            Op::UShr { dst, lhs, rhs } => {
                let a = get_reg(&frame.regs, lhs).to_f64() as u32;
                let b = (get_reg(&frame.regs, rhs).to_f64() as u32) & 31;
                set_reg(&mut frame.regs, dst, PolyValue::Int((a >> b) as i64));
            }
            Op::BitNot { dst, src } => {
                let a = get_reg(&frame.regs, src).to_f64() as i32;
                set_reg(&mut frame.regs, dst, PolyValue::Int((!a) as i64));
            }
            Op::Yield { dst, src } => {
                let v = get_reg(&frame.regs, src);
                let gid = heap.alloc_id();
                heap.generators.insert(
                    gid,
                    GeneratorState {
                        frame: frame.clone(),
                        done: false,
                        resume_reg: Some(dst),
                    },
                );
                set_reg(&mut frame.regs, dst, v.clone());
                return Ok(StepControl::Return(v));
            }
            Op::YieldDelegate { dst, iterable } => {
                let v = get_reg(&frame.regs, iterable);
                set_reg(&mut frame.regs, dst, v);
            }
            Op::ImportModule { dst, spec_idx } => {
                let spec = const_str(&frame.proto, spec_idx)?;
                let bridge_opt = heap
                    .platform_bridge
                    .clone()
                    .or_else(super::default_platform_bridge);
                let module_val = if let Some(bridge) = bridge_opt {
                    bridge.import_module(heap, &spec)?
                } else if let Some(cached) = heap.module_exports.get(&spec).cloned() {
                    cached
                } else {
                    return Err(format!("ERR_MODULE_NOT_FOUND: cannot import `{spec}` (no platform bridge installed)"));
                };
                set_reg(&mut frame.regs, dst, module_val);
            }
            Op::DynamicImport { dst, spec } => {
                let spec_s = get_reg(&frame.regs, spec).to_display_string();
                let pid = heap.event_loop.create_promise();
                let bridge_opt = heap
                    .platform_bridge
                    .clone()
                    .or_else(super::default_platform_bridge);
                if let Some(bridge) = bridge_opt {
                    match bridge.import_module(heap, &spec_s) {
                        Ok(val) => {
                            heap.event_loop.resolve_promise(pid, val);
                        }
                        Err(err) => {
                            heap.event_loop.reject_promise(pid, PolyValue::Str(PolyString::flat(err)));
                        }
                    }
                } else {
                    heap.event_loop.reject_promise(
                        pid,
                        PolyValue::Str(PolyString::flat(format!("ERR_MODULE_NOT_FOUND: {spec_s}"))),
                    );
                }
                set_reg(&mut frame.regs, dst, PolyValue::Promise(pid));
            }
            Op::ExportBinding { name_idx, src } => {
                let name = const_str(&frame.proto, name_idx)?;
                let v = get_reg(&frame.regs, src);
                heap.module_exports.insert(name.clone(), v.clone());
                heap.set_global(name, v);
            }
            Op::NewPSet { dst, start, count } => {
                let mut set = PersistentSet::new();
                for i in 0..count {
                    set = set.conj(get_reg(&frame.regs, start + i).to_display_string());
                }
                set_reg(&mut frame.regs, dst, PolyValue::PSet(set));
            }
            Op::SuperCall { dst, arg_base, argc } => {
                let args: Vec<PolyValue> = (0..argc).map(|i| get_reg(&frame.regs, arg_base + i)).collect();
                let super_val = heap.get_global("__super__");
                let this_val = frame.this_val.clone();
                let res = match super_val {
                    PolyValue::Closure(cl) => {
                        let sub = InterpFrame::with_this(
                            Arc::clone(&cl.proto),
                            cl.upvalues.clone(),
                            &args,
                            this_val.clone(),
                        );
                        resume_frame(heap, sub)?
                    }
                    PolyValue::Builtin(bname) => {
                        js_builtins::construct_builtin(heap, &bname, &args)?
                    }
                    _ => PolyValue::Imm(ImmKind::JsUndefined, 0),
                };
                set_reg(&mut frame.regs, dst, res);
            }
            Op::HostElispCall { dst, name_idx, arg_base, argc } => {
                let name = const_str(&frame.proto, name_idx)?;
                let args: Vec<PolyValue> = (0..argc).map(|i| get_reg(&frame.regs, arg_base + i)).collect();
                let res = if let Some(bridge) = heap.vm_bridge.clone() {
                    match bridge.call_elisp(heap, &name, &args) {
                        Ok(v) => v,
                        Err(err) => {
                            return Ok(StepControl::Throw(heap.make_js_error(&err)));
                        }
                    }
                } else {
                    return Err(format!("vm bridge not attached for Elisp call `{name}`"));
                };
                set_reg(&mut frame.regs, dst, res);
            }
            Op::ElispVarBind { name_idx, src } => {
                let name = const_str(&frame.proto, name_idx)?;
                let v = get_reg(&frame.regs, src);
                heap.set_global(name, v);
            }
            Op::ElispVarUnbind { .. } => {}
            Op::PushHandler { catch_pc, err_reg } => {
                frame.handlers.push((catch_pc as usize, err_reg));
            }
            Op::PopHandler => {
                frame.handlers.pop();
            }
            Op::Throw { src } => {
                let err = get_reg(&frame.regs, src);
                return Ok(StepControl::Throw(err));
            }
            Op::Await { dst, src } => {
                let v = get_reg(&frame.regs, src);
                let resolved = match v {
                    PolyValue::Promise(pid) => {
                        heap.event_loop.drain_microtasks();
                        match heap.event_loop.promise_value(pid) {
                            Some(val) => val,
                            None => match heap.event_loop.promise_reason(pid) {
                                Some(reason) => {
                                    return Ok(StepControl::Throw(reason));
                                }
                                None => PolyValue::Promise(pid),
                            },
                        }
                    }
                    other => other,
                };
                set_reg(&mut frame.regs, dst, resolved);
            }
            Op::Print { src } => {
                let text = get_reg(&frame.regs, src).to_display_string();
                heap.output.push(text);
            }
            Op::Nop => {}
        }
    Ok(StepControl::Next)
}

/// Drain up to `max_steps` queued microtasks, executing attached JS/TS closure callbacks
/// on the Tier 0 interpreter and settling chained `Promise` targets.
pub fn drain_microtasks_exec(heap: &mut PolyHeap, max_steps: usize) -> usize {
    let mut drained = 0usize;
    while drained < max_steps {
        let Some(task) = heap.event_loop.pop_microtask() else {
            break;
        };
        drained += 1;
        match task.callback {
            Some(PolyValue::Closure(cl)) => {
                let args: Vec<PolyValue> = if task.is_finally {
                    Vec::new()
                } else {
                    vec![task.payload.clone()]
                };
                let frame = InterpFrame::new(Arc::clone(&cl.proto), cl.upvalues.clone(), &args);
                match resume_frame(heap, frame) {
                    Ok(val) => {
                        if let Some(target_id) = task.target_promise {
                            if task.is_finally {
                                if task.is_reject {
                                    heap.event_loop.reject_promise(target_id, task.payload);
                                } else {
                                    heap.event_loop.resolve_promise(target_id, task.payload);
                                }
                            } else {
                                heap.event_loop.resolve_promise(target_id, val);
                            }
                        }
                    }
                    Err(msg) => {
                        if let Some(target_id) = task.target_promise {
                            let err = heap.make_js_error(&msg);
                            heap.event_loop.reject_promise(target_id, err);
                        }
                    }
                }
            }
            _ => {
                if let Some(target_id) = task.target_promise {
                    if task.is_reject {
                        heap.event_loop.reject_promise(target_id, task.payload);
                    } else {
                        heap.event_loop.resolve_promise(target_id, task.payload);
                    }
                }
            }
        }
    }
    drained
}

fn unwind_exception(
    frame: &mut InterpFrame,
    call_stack: &mut Vec<(InterpFrame, u16)>,
    err: PolyValue,
) -> bool {
    loop {
        if let Some((catch_pc, err_reg)) = frame.handlers.pop() {
            set_reg(&mut frame.regs, err_reg, err);
            frame.pc = catch_pc;
            return true;
        }
        if let Some((caller, _)) = call_stack.pop() {
            *frame = caller;
        } else {
            return false;
        }
    }
}

#[inline]
fn get_reg(regs: &[PolyValue], idx: u16) -> PolyValue {
    regs.get(idx as usize).cloned().unwrap_or(PolyValue::Nil)
}

#[inline]
fn set_reg(regs: &mut Vec<PolyValue>, idx: u16, val: PolyValue) {
    let i = idx as usize;
    if i >= regs.len() {
        regs.resize(i + 1, PolyValue::Nil);
    }
    regs[i] = val;
}

fn call_femacs_sdk_builtin(
    heap: &mut PolyHeap,
    name: &str,
    args: &[PolyValue],
) -> Result<Option<PolyValue>, String> {
    if !name.starts_with("femacs.") {
        return Ok(None);
    }
    if name == "femacs.version" {
        return Ok(Some(PolyValue::Str(PolyString::flat(
            super::femacs_sdk::sdk_version(),
        ))));
    }
    let Some(bridge) = heap.vm_bridge.clone() else {
        return Err(format!("vm bridge not attached for SDK call `{name}`"));
    };
    let res = match name {
        "femacs.evalElisp" => {
            let code = args.first().map(|v| v.to_display_string()).unwrap_or_default();
            bridge.eval_elisp(heap, &code)?
        }
        "femacs.callElisp" => {
            let fn_name = args.first().map(|v| v.to_display_string()).unwrap_or_default();
            bridge.call_elisp(heap, &fn_name, args.get(1..).unwrap_or(&[]))?
        }
        "femacs.buffer.insert" => bridge.call_elisp(heap, "insert", args)?,
        "femacs.buffer.text" => bridge.call_elisp(heap, "buffer-string", &[])?,
        "femacs.buffer.point" => bridge.call_elisp(heap, "point", &[])?,
        "femacs.buffer.pointMin" => bridge.call_elisp(heap, "point-min", &[])?,
        "femacs.buffer.pointMax" => bridge.call_elisp(heap, "point-max", &[])?,
        "femacs.buffer.gotoChar" => bridge.call_elisp(heap, "goto-char", args)?,
        "femacs.buffer.erase" => bridge.call_elisp(heap, "erase-buffer", &[])?,
        "femacs.buffer.name" => bridge.call_elisp(heap, "buffer-name", &[])?,
        "femacs.buffer.create" => bridge.call_elisp(heap, "get-buffer-create", args)?,
        "femacs.buffer.switchTo" => bridge.call_elisp(heap, "set-buffer", args)?,
        "femacs.markers.create" => bridge.call_elisp(heap, "point-marker", &[])?,
        "femacs.overlays.create" => bridge.call_elisp(heap, "make-overlay", args)?,
        "femacs.commands.register" | "femacs.command.register" => {
            bridge.call_elisp(heap, "__poly_register_command__", args)?
        }
        "femacs.hooks.add" => bridge.call_elisp(heap, "__poly_add_hook__", args)?,
        other => bridge.call_elisp(heap, other, args)?,
    };
    Ok(Some(res))
}

fn const_str(proto: &BytecodeProto, idx: u16) -> Result<String, String> {
    const_name(proto, idx).map(str::to_owned)
}

fn const_name(proto: &BytecodeProto, idx: u16) -> Result<&str, String> {
    match proto.consts.get(idx as usize) {
        Some(Constant::Str(s)) | Some(Constant::Symbol(s)) | Some(Constant::Builtin(s)) => {
            Ok(s)
        }
        _ => Err(format!("constant #{idx} is not a string/symbol")),
    }
}

fn format_thrown_error(heap: &mut PolyHeap, err: &PolyValue) -> String {
    if let PolyValue::Object(_) = err {
        let name = heap.get_prop(err, "name");
        let msg = heap.get_prop(err, "message");
        let name_s = if matches!(name, PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _)) {
            "Error".to_string()
        } else {
            name.to_display_string()
        };
        let msg_s = if matches!(msg, PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _)) {
            String::new()
        } else {
            msg.to_display_string()
        };
        if !msg_s.is_empty() {
            return format!("{name_s}: {msg_s}");
        }
        return name_s;
    }
    err.to_display_string()
}

pub(crate) fn format_int_radix(mut n: i64, radix: u32) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let neg = n < 0;
    let mut u = if neg { (-(n as i128)) as u128 } else { n as u128 };
    let mut buf = Vec::new();
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    while u > 0 {
        buf.push(digits[(u % radix as u128) as usize] as char);
        u /= radix as u128;
    }
    if neg {
        buf.push('-');
    }
    buf.into_iter().rev().collect()
}
