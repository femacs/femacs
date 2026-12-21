#![forbid(unsafe_code)]
//! Unified register/accumulator bytecode (`BytecodeProto`) shared by all four languages.
//!
//! Elisp (`.elc` transpile), Eliscript (50 IR kinds), and JavaScript/TypeScript
//! all lower to [`BytecodeProto`], enabling uniform `FeedbackVector` collection,
//! Tier 1 Sparkplug emission, and Tier 2 Maglev + Cranelift optimization.

use std::fmt;
use std::sync::Arc;

use super::imm::ImmKind;

/// Constant pool entry carried by a [`BytecodeProto`].
#[derive(Clone, Debug, PartialEq)]
pub enum Constant {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Symbol(String),
    Imm(ImmKind, u32),
    Proto(Arc<BytecodeProto>),
    Builtin(String),
}

/// Unified register-machine opcode set.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// `r[dst] = consts[idx]`
    LoadConst { dst: u16, idx: u16 },
    /// `r[dst] = r[src]`
    Move { dst: u16, src: u16 },
    /// `r[dst] = globals[consts[name_idx]]` (with feedback slot)
    LoadGlobal { dst: u16, name_idx: u16, ic: u16 },
    /// `globals[consts[name_idx]] = r[src]`
    StoreGlobal { name_idx: u16, src: u16, ic: u16 },
    /// `r[dst] = upvalues[idx]`
    LoadUpvalue { dst: u16, idx: u16 },
    /// `upvalues[idx] = r[src]`
    StoreUpvalue { idx: u16, src: u16 },

    // Arithmetic & bitwise
    Add { dst: u16, lhs: u16, rhs: u16, ic: u16 },
    Sub { dst: u16, lhs: u16, rhs: u16, ic: u16 },
    Mul { dst: u16, lhs: u16, rhs: u16, ic: u16 },
    Div { dst: u16, lhs: u16, rhs: u16, ic: u16 },
    Mod { dst: u16, lhs: u16, rhs: u16, ic: u16 },
    Neg { dst: u16, src: u16 },
    BitAnd { dst: u16, lhs: u16, rhs: u16 },
    BitOr { dst: u16, lhs: u16, rhs: u16 },
    BitXor { dst: u16, lhs: u16, rhs: u16 },
    Shl { dst: u16, lhs: u16, rhs: u16 },
    Shr { dst: u16, lhs: u16, rhs: u16 },
    Not { dst: u16, src: u16 },
    TypeOf { dst: u16, src: u16 },

    // Comparisons
    Eq { dst: u16, lhs: u16, rhs: u16 },
    StrictEq { dst: u16, lhs: u16, rhs: u16 },
    Neq { dst: u16, lhs: u16, rhs: u16 },
    StrictNeq { dst: u16, lhs: u16, rhs: u16 },
    Lt { dst: u16, lhs: u16, rhs: u16 },
    Le { dst: u16, lhs: u16, rhs: u16 },
    Gt { dst: u16, lhs: u16, rhs: u16 },
    Ge { dst: u16, lhs: u16, rhs: u16 },

    // Control flow
    Jump { target: u32 },
    JumpIfTrue { cond: u16, target: u32 },
    JumpIfFalse { cond: u16, target: u32 },
    JumpIfNullish { cond: u16, target: u32 },
    LoopHeader { backedge_ic: u16 },

    // Calls & closures
    MakeClosure { dst: u16, proto_idx: u16, upvalues: Vec<(bool, u16)> },
    Call { dst: u16, callee: u16, arg_base: u16, argc: u16, ic: u16 },
    TailCall { callee: u16, arg_base: u16, argc: u16 },
    CallMethod { dst: u16, recv: u16, name_idx: u16, arg_base: u16, argc: u16, ic: u16 },
    Construct { dst: u16, ctor: u16, arg_base: u16, argc: u16, ic: u16 },
    Apply { dst: u16, callee: u16, args_vec: u16 },
    Return { src: u16 },

    // Objects, arrays & strings
    NewObject { dst: u16 },
    NewArray { dst: u16, start: u16, count: u16 },
    GetProp { dst: u16, obj: u16, name_idx: u16, ic: u16 },
    SetProp { obj: u16, name_idx: u16, val: u16, ic: u16 },
    DeleteProp { dst: u16, obj: u16, name_idx: u16 },
    GetElem { dst: u16, obj: u16, key: u16, ic: u16 },
    SetElem { obj: u16, key: u16, val: u16, ic: u16 },
    Concat { dst: u16, start: u16, count: u16 },

    // Persistent collections & Lisp cons primitives
    NewPVec { dst: u16, start: u16, count: u16 },
    NewPHamt { dst: u16, start: u16, pair_count: u16 },
    NewPList { dst: u16, start: u16, count: u16 },
    NewPQueue { dst: u16, start: u16, count: u16 },
    Cons { dst: u16, car: u16, cdr: u16 },
    Car { dst: u16, src: u16 },
    Cdr { dst: u16, src: u16 },

    // Upvalue mutable cells (shared across closures & per-iteration `let`)
    /// `cell = heap.alloc_cell(r[src]); r[dst] = cell`
    AllocCell { dst: u16, src: u16 },
    /// `r[dst] = heap.load_cell(r[cell])`
    LoadCell { dst: u16, cell: u16 },
    /// `heap.store_cell(r[cell], r[src])`
    StoreCell { cell: u16, src: u16 },

    // Prototypes, descriptors, `this`/`super`, iteration, generators & modules
    LoadThis { dst: u16 },
    LoadArguments { dst: u16 },
    NewObjWithProto { dst: u16, proto: u16 },
    DefineProp { obj: u16, name_idx: u16, val: u16, flags: u8 },
    DefineAccessor { obj: u16, name_idx: u16, getter: u16, setter: u16, has_get: bool, has_set: bool },
    InOp { dst: u16, key: u16, obj: u16 },
    InstanceOf { dst: u16, obj: u16, ctor: u16 },
    ForInKeys { dst: u16, obj: u16 },
    GetIterator { dst: u16, iterable: u16 },
    IterNext { dst_val: u16, dst_done: u16, iter: u16 },
    SpreadPush { arr: u16, src: u16 },
    ApplySpread { dst: u16, callee: u16, args_arr: u16 },
    Pow { dst: u16, lhs: u16, rhs: u16 },
    UShr { dst: u16, lhs: u16, rhs: u16 },
    BitNot { dst: u16, src: u16 },
    Yield { dst: u16, src: u16 },
    YieldDelegate { dst: u16, iterable: u16 },
    ImportModule { dst: u16, spec_idx: u16 },
    DynamicImport { dst: u16, spec: u16 },
    ExportBinding { name_idx: u16, src: u16 },
    NewPSet { dst: u16, start: u16, count: u16 },
    SuperCall { dst: u16, arg_base: u16, argc: u16 },
    LoadNewTarget { dst: u16 },
    HostElispCall { dst: u16, name_idx: u16, arg_base: u16, argc: u16 },
    ElispVarBind { name_idx: u16, src: u16 },
    ElispVarUnbind { count: u16 },

    // Exceptions & async
    PushHandler { catch_pc: u32, err_reg: u16 },
    PopHandler,
    Throw { src: u16 },
    Await { dst: u16, src: u16 },
    Print { src: u16 },
    Nop,
}

/// Exception handler range inside a [`BytecodeProto`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExceptionHandler {
    pub try_start: u32,
    pub try_end: u32,
    pub catch_pc: u32,
    pub err_reg: u16,
}

/// Bytecode PC -> source line/column mapping entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceMapEntry {
    pub pc: u32,
    pub line: u32,
    pub col: u16,
}

/// Source frontend language tag stored on [`BytecodeProto`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrontendLang {
    Elisp,
    Eliscript,
    JavaScript,
    TypeScript,
}

/// Immutable compiled bytecode unit executable by Tier 0, Tier 1, and Tier 2.
#[derive(Clone, Debug, PartialEq)]
pub struct BytecodeProto {
    pub id: u64,
    pub name: String,
    pub lang: FrontendLang,
    pub param_count: u16,
    pub register_count: u16,
    pub ic_slot_count: u16,
    pub is_async: bool,
    pub is_generator: bool,
    pub is_strict: bool,
    pub ops: Vec<Op>,
    pub consts: Vec<Constant>,
    pub handlers: Vec<ExceptionHandler>,
    pub source_map: Vec<SourceMapEntry>,
}

impl BytecodeProto {
    /// Deterministic structural checksum for bootstrap & caching verification.
    pub fn fingerprint(&self) -> u64 {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        let mix = |hash: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *hash ^= b as u64;
                *hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        mix(&mut h, self.name.as_bytes());
        mix(&mut h, &[self.lang as u8, self.is_async as u8, self.is_strict as u8]);
        mix(&mut h, &self.param_count.to_le_bytes());
        mix(&mut h, &self.register_count.to_le_bytes());
        mix(&mut h, &(self.ops.len() as u64).to_le_bytes());
        mix(&mut h, &(self.consts.len() as u64).to_le_bytes());
        h
    }

    /// Format a compact human-readable disassembly listing.
    pub fn disassemble(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "fn {} (lang={:?}, params={}, regs={}, ics={})\n",
            self.name, self.lang, self.param_count, self.register_count, self.ic_slot_count
        ));
        for (pc, op) in self.ops.iter().enumerate() {
            out.push_str(&format!("  {pc:04}: {op:?}\n"));
        }
        out
    }
}

impl fmt::Display for BytecodeProto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.disassemble())
    }
}

/// Ergonomic builder for constructing [`BytecodeProto`] units cleanly.
#[derive(Debug)]
pub struct BytecodeBuilder {
    id: u64,
    name: String,
    lang: FrontendLang,
    param_count: u16,
    next_reg: u16,
    max_reg: u16,
    next_ic: u16,
    is_async: bool,
    is_generator: bool,
    is_strict: bool,
    ops: Vec<Op>,
    consts: Vec<Constant>,
    handlers: Vec<ExceptionHandler>,
    source_map: Vec<SourceMapEntry>,
}

impl BytecodeBuilder {
    pub fn new(id: u64, name: impl Into<String>, lang: FrontendLang, param_count: u16) -> Self {
        Self {
            id,
            name: name.into(),
            lang,
            param_count,
            next_reg: param_count,
            max_reg: param_count,
            next_ic: 0,
            is_async: false,
            is_generator: false,
            is_strict: true,
            ops: Vec::new(),
            consts: Vec::new(),
            handlers: Vec::new(),
            source_map: Vec::new(),
        }
    }

    pub fn set_async(&mut self, is_async: bool) {
        self.is_async = is_async;
    }

    pub fn set_generator(&mut self, is_generator: bool) {
        self.is_generator = is_generator;
    }

    pub fn set_strict(&mut self, is_strict: bool) {
        self.is_strict = is_strict;
    }

    /// Allocate the next temporary register.
    pub fn alloc_reg(&mut self) -> u16 {
        let r = self.next_reg;
        self.next_reg = self.next_reg.saturating_add(1);
        if self.next_reg > self.max_reg {
            self.max_reg = self.next_reg;
        }
        r
    }

    /// Allocate a contiguous block of `count` registers and return the base register.
    pub fn alloc_regs(&mut self, count: u16) -> u16 {
        let base = self.next_reg;
        self.next_reg = self.next_reg.saturating_add(count);
        if self.next_reg > self.max_reg {
            self.max_reg = self.next_reg;
        }
        base
    }

    /// Ensure at least `reg + 1` registers are accounted for.
    pub fn reserve_reg(&mut self, reg: u16) {
        let needed = reg.saturating_add(1);
        if needed > self.max_reg {
            self.max_reg = needed;
        }
        if needed > self.next_reg {
            self.next_reg = needed;
        }
    }

    /// Allocate an inline-cache / feedback vector slot index.
    pub fn alloc_ic(&mut self) -> u16 {
        let ic = self.next_ic;
        self.next_ic = self.next_ic.saturating_add(1);
        ic
    }

    /// Intern a constant (reusing identical entries) and return its pool index.
    pub fn add_const(&mut self, c: Constant) -> u16 {
        if let Some(pos) = self.consts.iter().position(|x| x == &c) {
            return pos as u16;
        }
        let idx = self.consts.len() as u16;
        self.consts.push(c);
        idx
    }

    /// Emit an opcode and return its PC index.
    pub fn emit(&mut self, op: Op) -> u32 {
        let pc = self.ops.len() as u32;
        self.ops.push(op);
        pc
    }

    /// Record a source-map entry for the next emitted instruction.
    pub fn mark_span(&mut self, line: u32, col: u16) {
        self.source_map.push(SourceMapEntry {
            pc: self.ops.len() as u32,
            line,
            col,
        });
    }

    /// Current bytecode offset (length of emitted ops).
    #[inline]
    pub fn current_pc(&self) -> u32 {
        self.ops.len() as u32
    }

    /// Mutable access to emitted ops (used by transpilers patching jump/handler slots).
    pub fn code_mut(&mut self) -> &mut [Op] {
        &mut self.ops
    }

    /// Read-only access to emitted ops.
    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    /// Patch a previously emitted jump instruction target.
    pub fn patch_jump(&mut self, pc: u32, target: u32) {
        if let Some(op) = self.ops.get_mut(pc as usize) {
            match op {
                Op::Jump { target: t }
                | Op::JumpIfTrue { target: t, .. }
                | Op::JumpIfFalse { target: t, .. }
                | Op::JumpIfNullish { target: t, .. } => *t = target,
                Op::PushHandler { catch_pc, .. } => *catch_pc = target,
                _ => {}
            }
        }
    }

    /// Register an exception handler range.
    pub fn add_handler(&mut self, handler: ExceptionHandler) {
        self.handlers.push(handler);
    }

    /// Finalize and return the immutable [`BytecodeProto`].
    pub fn finish(self) -> BytecodeProto {
        BytecodeProto {
            id: self.id,
            name: self.name,
            lang: self.lang,
            param_count: self.param_count,
            register_count: self.max_reg.max(1),
            ic_slot_count: self.next_ic,
            is_async: self.is_async,
            is_generator: self.is_generator,
            is_strict: self.is_strict,
            ops: self.ops,
            consts: self.consts,
            handlers: self.handlers,
            source_map: self.source_map,
        }
    }
}
