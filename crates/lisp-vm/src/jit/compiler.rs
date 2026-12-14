#![forbid(unsafe_code)]
//! Cranelift SSA compiler lowering Emacs Lisp bytecode into native ARM64 / x86_64 code (`C16`).
//!
//! Operates completely in pure safe Rust (`#![forbid(unsafe_code)]`):
//! - Tier 1: emits relocation-free native machine code bytes for `MAP_JIT` / RW->RX execution,
//!   inlining unboxed 62-bit fixnum arithmetic, tag checks, car/cdr, local stack ops, branches,
//!   and direct self-recursion checks while spilling live VM stack slots around GC safepoints and
//!   propagating `NonLocalExit` cleanly via `ctx.unwind_pending`.
//! - Tier 2: wraps the identical relocation-free compiled code in a native Mach-O / ELF / COFF
//!   relocatable `.o` object file via `object::write::Object`.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    self, AbiParam, Block, Function, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value,
    types,
};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use object::write::{Object, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope};

use super::runtime::{
    ARITH_OP_DIFF, ARITH_OP_MAX, ARITH_OP_MIN, ARITH_OP_MULT, ARITH_OP_PLUS, ARITH_OP_QUO,
    ARITH_OP_REM, BUF_OP0_BOBP, BUF_OP0_BOLP, BUF_OP0_CURRENT_BUFFER, BUF_OP0_CURRENT_COLUMN,
    BUF_OP0_EOBP, BUF_OP0_EOLP, BUF_OP0_FOLLOWING_CHAR, BUF_OP0_POINT, BUF_OP0_POINT_MAX,
    BUF_OP0_POINT_MIN, BUF_OP0_PRECEDING_CHAR, BUF_OP1_CHAR_AFTER, BUF_OP1_GOTO_CHAR,
    BUF_OP1_INDENT_TO, BUF_OP1_MATCH_BEGINNING, BUF_OP1_MATCH_END, BUF_OP1_SET_BUFFER,
    CMP_OP_EQ_NUM, CMP_OP_GE, CMP_OP_GT, CMP_OP_LE,
    CMP_OP_LT, CONS_OFF_CAR, CONS_OFF_CDR, CTX_OFF_CALL_ICS, CTX_OFF_DEBUG_PTR,
    CTX_OFF_DEPTH_LEFT, CTX_OFF_EPOCH_PTR, CTX_OFF_EXPECTED_EPOCH, CTX_OFF_HELPERS,
    CTX_OFF_LISPSYM_BASE, CTX_OFF_OSR_EXIT_DEPTH, CTX_OFF_OSR_EXIT_KIND, CTX_OFF_OSR_EXIT_PC,
    CTX_OFF_QT_VAL, CTX_OFF_QUIT_COUNTER, CTX_OFF_QUNBOUND_VAL, CTX_OFF_SELF_ENTRY,
    CTX_OFF_SELF_SYM, CTX_OFF_SP_SLOTS, CTX_OFF_UNWIND_PENDING, CTX_OFF_VECTORP, H_AREF,
    H_ARITH_BIN, H_ARITH_UN, H_ASET, H_ASSQ, H_BUFFER_OP0, H_BUFFER_OP1, H_CALL_IC_FULL,
    H_CALL_IC_MISS, H_CALL_N, H_CALL_SELF, H_CAR_SLOW, H_CDR_SLOW, H_CMP_SLOW, H_CONCAT_N,
    H_CONS, H_ELT, H_EQ_SLOW, H_EQUAL, H_FSET_FN, H_GET_PROP, H_INSERT_N, H_INTEGERP, H_LENGTH,
    H_LIST_N, H_MEMBER, H_MEMQ, H_NCONC, H_NREVERSE, H_NTH, H_NTHCDR, H_NUMBERP, H_SAFEPOINT,
    H_SAVE_CURRENT_BUFFER, H_SAVE_EXCURSION, H_SAVE_RESTRICTION, H_SET_FN, H_SETCAR, H_SETCDR,
    H_STRING_EQUAL, H_STRING_LESSP, H_SUBSTRING, H_SWITCH_TARGET, H_SYMBOL_FUNCTION,
    H_SYMBOL_VALUE, H_SYMBOLP_SLOW, H_UNBIND, H_VARBIND, H_VARREF, H_VARSET, IC_KIND_DYN_LEAF,
    IC_KIND_EMPTY, IC_KIND_FIXNUM_AND, IC_KIND_FIXNUM_OR, IC_KIND_FIXNUM_XOR, IC_KIND_GENERIC,
    IC_KIND_LEX_LEAF, IC_KIND_MEGAMORPHIC, IC_OFF_DYN_ARG_SYM, IC_OFF_DYN_SYM_SLOT_PTR,
    IC_OFF_EXPECTED_CALLEE, IC_OFF_EXPECTED_EPOCH, IC_OFF_KIND, IC_OFF_LEAF_ENTRY,
    IC_OFF_LEAF_PARAM, IC_OFF_LEAF_SHAPE, IC_OFF_TARGET_CLOSURE, IC_OFF_TARGET_VECTORP, IC_SIZE,
    OSR_EXIT_CONTINUE, OSR_EXIT_RETURN, SWITCH_FALLTHROUGH, SYM_OFF_BITS, SYM_OFF_VAL,
    SYM_REDIRECT_AND_TRAP_MASK_I64, SYM_REDIRECT_MASK_I64, SYM_TAG_MASK, TINY_LEAF_ADD_CONST_SLOT,
    TINY_LEAF_ADD_IMM, TINY_LEAF_IDENTITY, TINY_LEAF_MUL_CONST_SLOT, TINY_LEAF_NONE,
    TINY_LEAF_SUB_CONST_SLOT,
    UNARY_OP_ADD1, UNARY_OP_NEGATE, UNARY_OP_SUB1, UNWIND_DEOPT_BYTESTR, VEC_OFF_CONTENTS,
};

const FIXNUM_MASK: i64 = 3;
const FIXNUM_TAG: i64 = 2;
const CONS_TAG: i64 = 3;
const STRING_TAG: i64 = 4;
const VECTORLIKE_TAG: i64 = 5;
const TAG_MASK: i64 = 7;

#[derive(Clone, Copy, Debug)]
enum BcOp {
    StackRef(usize),
    VarRef(usize),
    VarSet(usize),
    VarBind(usize),
    Call(usize),
    Unbind(usize),
    SaveExcursion,
    SaveCurrentBuffer,
    SaveRestriction,
    Setcar,
    Setcdr,
    Nth,
    Symbolp,
    Consp,
    Stringp,
    Listp,
    Eq,
    Memq,
    Assq,
    Member,
    Nthcdr,
    Elt,
    StringEqual,
    StringLessp,
    Not,
    Car,
    Cdr,
    Cons,
    ListN(usize),
    Length,
    Aref,
    Aset,
    SymbolValue,
    SymbolFunction,
    Set,
    Fset,
    Get,
    Substring,
    ConcatN(usize),
    Sub1,
    Add1,
    Eqlsign,
    Gtr,
    Lss,
    Leq,
    Geq,
    Diff,
    Negate,
    Plus,
    Max,
    Min,
    Mult,
    Quo,
    Rem,
    BufOp0(u64),
    BufOp1(u64),
    InsertN(usize),
    Constant(usize),
    Goto(usize),
    GotoIfNil(usize),
    GotoIfNonNil(usize),
    GotoIfNilElsePop(usize),
    GotoIfNonNilElsePop(usize),
    Switch(usize),
    Return,
    Discard,
    Dup,
    Equal,
    CarSafe,
    CdrSafe,
    Nreverse,
    Nconc,
    Integerp,
    Numberp,
    StackSet(usize),
    DiscardN { count: usize, preserve_tos: bool },
    OsrBail(usize),
}

impl BcOp {
    fn stack_effect(self) -> Result<(isize, Option<(usize, isize)>), &'static str> {
        let out = match self {
            BcOp::StackRef(_) => (1, None),
            BcOp::VarRef(_) => (1, None),
            BcOp::VarSet(_) => (-1, None),
            BcOp::VarBind(_) => (-1, None),
            BcOp::Call(n) => (-(n as isize), None),
            BcOp::Unbind(_) => (0, None),
            BcOp::SaveExcursion => (0, None),
            BcOp::SaveCurrentBuffer => (0, None),
            BcOp::SaveRestriction => (0, None),
            BcOp::Setcar | BcOp::Setcdr => (-1, None),
            BcOp::Nth => (-1, None),
            BcOp::Nreverse | BcOp::Integerp | BcOp::Numberp => (0, None),
            BcOp::Nconc => (-1, None),
            BcOp::Symbolp | BcOp::Consp | BcOp::Stringp | BcOp::Listp | BcOp::Not => (0, None),
            BcOp::Eq
            | BcOp::Memq
            | BcOp::Assq
            | BcOp::Member
            | BcOp::Nthcdr
            | BcOp::Elt
            | BcOp::StringEqual
            | BcOp::StringLessp => (-1, None),
            BcOp::Car | BcOp::Cdr | BcOp::CarSafe | BcOp::CdrSafe => (0, None),
            BcOp::Cons => (-1, None),
            BcOp::ListN(n) => (1 - n as isize, None),
            BcOp::Length => (0, None),
            BcOp::Aref => (-1, None),
            BcOp::Aset => (-2, None),
            BcOp::SymbolValue | BcOp::SymbolFunction => (0, None),
            BcOp::Set | BcOp::Fset | BcOp::Get => (-1, None),
            BcOp::Switch(_) => (-2, None),
            BcOp::Substring => (-2, None),
            BcOp::ConcatN(n) => (1 - n as isize, None),
            BcOp::Sub1 | BcOp::Add1 | BcOp::Negate => (0, None),
            BcOp::Eqlsign
            | BcOp::Gtr
            | BcOp::Lss
            | BcOp::Leq
            | BcOp::Geq
            | BcOp::Diff
            | BcOp::Plus
            | BcOp::Max
            | BcOp::Min
            | BcOp::Mult
            | BcOp::Quo
            | BcOp::Rem => (-1, None),
            BcOp::BufOp0(_) => (1, None),
            BcOp::BufOp1(_) => (0, None),
            BcOp::InsertN(n) => (1 - n as isize, None),
            BcOp::Constant(_) => (1, None),
            BcOp::Goto(t) => return Ok((0, Some((t, 0)))),
            BcOp::GotoIfNil(t) | BcOp::GotoIfNonNil(t) => (-1, Some((t, -1))),
            BcOp::GotoIfNilElsePop(t) | BcOp::GotoIfNonNilElsePop(t) => (-1, Some((t, 0))),
            BcOp::Return => (-1, None),
            BcOp::Discard => (-1, None),
            BcOp::Dup => (1, None),
            BcOp::Equal => (-1, None),
            BcOp::StackSet(_) => (-1, None),
            BcOp::DiscardN { count, .. } => (-(count as isize), None),
            BcOp::OsrBail(_) => (0, None),
        };
        Ok(out)
    }

    fn pops_count(self) -> usize {
        match self {
            BcOp::VarSet(_) | BcOp::VarBind(_) => 1,
            BcOp::Call(n) => n + 1,
            BcOp::Nth
            | BcOp::Eq
            | BcOp::Memq
            | BcOp::Assq
            | BcOp::Member
            | BcOp::Nthcdr
            | BcOp::Elt
            | BcOp::StringEqual
            | BcOp::StringLessp
            | BcOp::Cons
            | BcOp::Aref
            | BcOp::Set
            | BcOp::Fset
            | BcOp::Get
            | BcOp::Eqlsign
            | BcOp::Gtr
            | BcOp::Lss
            | BcOp::Leq
            | BcOp::Geq
            | BcOp::Diff
            | BcOp::Plus
            | BcOp::Max
            | BcOp::Min
            | BcOp::Mult
            | BcOp::Quo
            | BcOp::Rem
            | BcOp::Switch(_)
            | BcOp::Setcar
            | BcOp::Setcdr
            | BcOp::Nconc
            | BcOp::Equal => 2,
            BcOp::Symbolp
            | BcOp::Consp
            | BcOp::Stringp
            | BcOp::Listp
            | BcOp::Not
            | BcOp::Nreverse
            | BcOp::Integerp
            | BcOp::Numberp
            | BcOp::Car
            | BcOp::Cdr
            | BcOp::CarSafe
            | BcOp::CdrSafe
            | BcOp::Length
            | BcOp::SymbolValue
            | BcOp::SymbolFunction
            | BcOp::Sub1
            | BcOp::Add1
            | BcOp::Negate
            | BcOp::BufOp1(_)
            | BcOp::GotoIfNil(_)
            | BcOp::GotoIfNonNil(_)
            | BcOp::GotoIfNilElsePop(_)
            | BcOp::GotoIfNonNilElsePop(_)
            | BcOp::Return
            | BcOp::Discard
            | BcOp::Dup => 1,
            BcOp::Aset | BcOp::Substring => 3,
            BcOp::ListN(n) | BcOp::ConcatN(n) | BcOp::InsertN(n) => n,
            BcOp::StackRef(idx) => idx + 1,
            BcOp::StackSet(off) => off + 1,
            BcOp::DiscardN { count, preserve_tos } => {
                if preserve_tos { count + 1 } else { count }
            }
            BcOp::VarRef(_)
            | BcOp::Unbind(_)
            | BcOp::SaveExcursion
            | BcOp::SaveCurrentBuffer
            | BcOp::SaveRestriction
            | BcOp::BufOp0(_)
            | BcOp::Constant(_)
            | BcOp::Goto(_)
            | BcOp::OsrBail(_) => 0,
        }
    }
}

#[derive(Clone, Debug)]
struct DecodedInsn {
    pc: usize,
    #[allow(dead_code)]
    next_pc: usize,
    op: BcOp,
}

#[derive(Debug)]
struct VerifiedBytecode {
    insns: Vec<DecodedInsn>,
    pc_to_idx: HashMap<usize, usize>,
    entry_depths: Vec<Option<usize>>,
    block_leaders: BTreeSet<usize>,
    max_depth: usize,
    entry_idx: usize,
    has_backedge_to_entry: bool,
    switch_targets: Vec<Vec<usize>>,
}

type SwitchSnapshot<'a> = dyn Fn(usize) -> Option<Vec<usize>> + 'a;

/// Locate a loop that the bytecode VM can execute as a fused fixnum sum.
/// Return the counter's offset from the top of the stack at the loop header.
fn fused_sum_counter_offset(insns: &[DecodedInsn]) -> Option<usize> {
    use BcOp::*;
    let [header, DecodedInsn { op: StackRef(3), .. }, DecodedInsn { op: Lss, .. },
        DecodedInsn { op: GotoIfNil(_), .. }, body @ ..] = insns
    else {
        return None;
    };
    // The exact span excludes wider encodings of the same stack operations.
    let (counter, back_edge, end, span) = match (header.op, body) {
        (Dup, [DecodedInsn { op: StackRef(1), .. }, DecodedInsn { op: StackRef(1), .. },
            DecodedInsn { op: Plus, .. }, DecodedInsn { op: StackSet(2), .. },
            DecodedInsn { op: Add1, .. }, DecodedInsn { op: Goto(back), next_pc, .. }, ..])
            => (0, *back, *next_pc, 15),
        (StackRef(1), [DecodedInsn { op: Dup, .. }, DecodedInsn { op: StackRef(2), .. },
            DecodedInsn { op: Plus, .. }, DecodedInsn { op: StackSet(1), .. },
            DecodedInsn { op: StackRef(1), .. }, DecodedInsn { op: Add1, .. },
            DecodedInsn { op: StackSet(2), .. },
            DecodedInsn { op: Goto(back), next_pc, .. }, ..])
            => (1, *back, *next_pc, 18),
        _ => return None,
    };
    (back_edge == header.pc && end - header.pc == span).then_some(counter)
}

fn decode_u8(code: &[u8], pc: &mut usize) -> Result<usize, String> {
    if *pc >= code.len() {
        return Err("bytecode truncated (u8)".into());
    }
    let v = usize::from(code[*pc]);
    *pc += 1;
    Ok(v)
}

fn decode_u16(code: &[u8], pc: &mut usize) -> Result<usize, String> {
    if *pc + 1 >= code.len() {
        return Err("bytecode truncated (u16)".into());
    }
    let lo = usize::from(code[*pc]);
    let hi = usize::from(code[*pc + 1]);
    *pc += 2;
    Ok(lo | (hi << 8))
}

fn decode_and_verify(
    code: &[u8],
    const_len: usize,
    entry_pc: usize,
    entry_depth: usize,
    max_stack: usize,
    allow_osr_bail: bool,
    snapshot_switch: Option<&SwitchSnapshot<'_>>,
) -> Result<VerifiedBytecode, String> {
    if code.is_empty() {
        return Err("empty bytecode".into());
    }
    let mut insns: Vec<DecodedInsn> = Vec::with_capacity(code.len());
    let mut pc_to_idx = HashMap::new();
    let mut switch_targets = Vec::new();
    let mut pc = 0usize;

    while pc < code.len() {
        let start_pc = pc;
        let b = decode_u8(code, &mut pc)?;
        let op = match b {
            1..=5 => BcOp::StackRef(b),
            6 => BcOp::StackRef(decode_u8(code, &mut pc)?),
            7 => BcOp::StackRef(decode_u16(code, &mut pc)?),
            0o010..=0o015 => BcOp::VarRef(b - 0o010),
            0o016 => BcOp::VarRef(decode_u8(code, &mut pc)?),
            0o017 => BcOp::VarRef(decode_u16(code, &mut pc)?),
            0o020..=0o025 => BcOp::VarSet(b - 0o020),
            0o026 => BcOp::VarSet(decode_u8(code, &mut pc)?),
            0o027 => BcOp::VarSet(decode_u16(code, &mut pc)?),
            0o030..=0o035 => BcOp::VarBind(b - 0o030),
            0o036 => BcOp::VarBind(decode_u8(code, &mut pc)?),
            0o037 => BcOp::VarBind(decode_u16(code, &mut pc)?),
            0o040..=0o045 => BcOp::Call(b - 0o040),
            0o046 => BcOp::Call(decode_u8(code, &mut pc)?),
            0o047 => BcOp::Call(decode_u16(code, &mut pc)?),
            0o050..=0o055 => BcOp::Unbind(b - 0o050),
            0o056 => BcOp::Unbind(decode_u8(code, &mut pc)?),
            0o057 => BcOp::Unbind(decode_u16(code, &mut pc)?),
            0o060 if allow_osr_bail => BcOp::OsrBail(start_pc),
            0o061 | 0o062 if allow_osr_bail => {
                let _ = decode_u16(code, &mut pc)?;
                BcOp::OsrBail(start_pc)
            }
            0o070 => BcOp::Nth,
            0o071 => BcOp::Symbolp,
            0o072 => BcOp::Consp,
            0o073 => BcOp::Stringp,
            0o074 => BcOp::Listp,
            0o075 => BcOp::Eq,
            0o076 => BcOp::Memq,
            0o077 => BcOp::Not,
            0o100 => BcOp::Car,
            0o101 => BcOp::Cdr,
            0o102 => BcOp::Cons,
            0o103 => BcOp::ListN(1),
            0o104 => BcOp::ListN(2),
            0o105 => BcOp::ListN(3),
            0o106 => BcOp::ListN(4),
            0o107 => BcOp::Length,
            0o110 => BcOp::Aref,
            0o111 => BcOp::Aset,
            0o112 => BcOp::SymbolValue,
            0o113 => BcOp::SymbolFunction,
            0o114 => BcOp::Set,
            0o115 => BcOp::Fset,
            0o116 => BcOp::Get,
            0o117 => BcOp::Substring,
            0o120 => BcOp::ConcatN(2),
            0o121 => BcOp::ConcatN(3),
            0o122 => BcOp::ConcatN(4),
            0o123 => BcOp::Sub1,
            0o124 => BcOp::Add1,
            0o125 => BcOp::Eqlsign,
            0o126 => BcOp::Gtr,
            0o127 => BcOp::Lss,
            0o130 => BcOp::Leq,
            0o131 => BcOp::Geq,
            0o132 => BcOp::Diff,
            0o133 => BcOp::Negate,
            0o134 => BcOp::Plus,
            0o135 => BcOp::Max,
            0o136 => BcOp::Min,
            0o137 => BcOp::Mult,
            0o140 => BcOp::BufOp0(BUF_OP0_POINT),
            0o141 if allow_osr_bail => BcOp::OsrBail(start_pc),
            0o142 => BcOp::BufOp1(BUF_OP1_GOTO_CHAR),
            0o143 => BcOp::InsertN(1),
            0o144 => BcOp::BufOp0(BUF_OP0_POINT_MAX),
            0o145 => BcOp::BufOp0(BUF_OP0_POINT_MIN),
            0o146 => BcOp::BufOp1(BUF_OP1_CHAR_AFTER),
            0o147 => BcOp::BufOp0(BUF_OP0_FOLLOWING_CHAR),
            0o150 => BcOp::BufOp0(BUF_OP0_PRECEDING_CHAR),
            0o151 => BcOp::BufOp0(BUF_OP0_CURRENT_COLUMN),
            0o152 => BcOp::BufOp1(BUF_OP1_INDENT_TO),
            0o154 => BcOp::BufOp0(BUF_OP0_EOLP),
            0o155 => BcOp::BufOp0(BUF_OP0_EOBP),
            0o156 => BcOp::BufOp0(BUF_OP0_BOLP),
            0o157 => BcOp::BufOp0(BUF_OP0_BOBP),
            0o160 => BcOp::BufOp0(BUF_OP0_CURRENT_BUFFER),
            0o161 => BcOp::BufOp1(BUF_OP1_SET_BUFFER),
            0o162 => BcOp::SaveCurrentBuffer,
            0o164..=0o177 if allow_osr_bail => BcOp::OsrBail(start_pc),
            0o201 => BcOp::Constant(decode_u16(code, &mut pc)?),
            0o202 => BcOp::Goto(decode_u16(code, &mut pc)?),
            0o203 => BcOp::GotoIfNil(decode_u16(code, &mut pc)?),
            0o204 => BcOp::GotoIfNonNil(decode_u16(code, &mut pc)?),
            0o205 => BcOp::GotoIfNilElsePop(decode_u16(code, &mut pc)?),
            0o206 => BcOp::GotoIfNonNilElsePop(decode_u16(code, &mut pc)?),
            0o207 => BcOp::Return,
            0o210 => BcOp::Discard,
            0o211 => BcOp::Dup,
            0o212 => BcOp::SaveExcursion,
            0o214 => BcOp::SaveRestriction,
            0o224 => BcOp::BufOp1(BUF_OP1_MATCH_BEGINNING),
            0o225 => BcOp::BufOp1(BUF_OP1_MATCH_END),
            0o230 => BcOp::StringEqual,
            0o231 => BcOp::StringLessp,
            0o232 => BcOp::Equal,
            0o233 => BcOp::Nthcdr,
            0o234 => BcOp::Elt,
            0o235 => BcOp::Member,
            0o236 => BcOp::Assq,
            0o213 | 0o215..=0o221 | 0o223 | 0o226 | 0o227 if allow_osr_bail => {
                BcOp::OsrBail(start_pc)
            }
            0o237 => BcOp::Nreverse,
            0o244 => BcOp::Nconc,
            0o247 => BcOp::Numberp,
            0o250 => BcOp::Integerp,
            0o240 => BcOp::Setcar,
            0o241 => BcOp::Setcdr,
            0o242 => BcOp::CarSafe,
            0o243 => BcOp::CdrSafe,
            0o245 => BcOp::Quo,
            0o246 => BcOp::Rem,
            0o257 => {
                let n = decode_u8(code, &mut pc)?;
                if n == 0 {
                    return Err("BlistN 0 unsupported".into());
                }
                BcOp::ListN(n)
            }
            0o260 => {
                let n = decode_u8(code, &mut pc)?;
                if n == 0 {
                    return Err("BconcatN 0 unsupported".into());
                }
                BcOp::ConcatN(n)
            }
            0o261 => {
                let n = decode_u8(code, &mut pc)?;
                if n == 0 {
                    return Err("BinsertN 0 unsupported".into());
                }
                BcOp::InsertN(n)
            }
            0o262 => BcOp::StackSet(decode_u8(code, &mut pc)?),
            0o263 => BcOp::StackSet(decode_u16(code, &mut pc)?),
            0o266 => {
                let raw = decode_u8(code, &mut pc)?;
                BcOp::DiscardN {
                    count: raw & 0x7f,
                    preserve_tos: (raw & 0x80) != 0,
                }
            }
            0o267 => {
                let targets = match insns.last().map(|insn| insn.op) {
                    Some(BcOp::Constant(slot)) => snapshot_switch.and_then(|snapshot| snapshot(slot)),
                    _ => None,
                };
                match targets {
                    Some(targets) => {
                        let index = switch_targets.len();
                        switch_targets.push(targets);
                        BcOp::Switch(index)
                    }
                    None if allow_osr_bail => BcOp::OsrBail(start_pc),
                    None => return Err("Bswitch requires a verifiable constant jump table".into()),
                }
            }
            0o300..=0o377 => BcOp::Constant(b - 0o300),
            other => return Err(format!("unsupported bytecode opcode 0o{other:o}")),
        };
        match op {
            BcOp::VarRef(idx) | BcOp::VarSet(idx) | BcOp::VarBind(idx) | BcOp::Constant(idx) => {
                if idx >= const_len {
                    return Err(format!("constant index {idx} out of range ({const_len})"));
                }
            }
            _ => {}
        }
        pc_to_idx.insert(start_pc, insns.len());
        insns.push(DecodedInsn {
            pc: start_pc,
            next_pc: pc,
            op,
        });
    }

    let Some(&entry_idx) = pc_to_idx.get(&entry_pc) else {
        return Err(format!("invalid entry pc {entry_pc}"));
    };
    let mut entry_depths: Vec<Option<usize>> = vec![None; insns.len()];
    let mut block_leaders = BTreeSet::new();
    block_leaders.insert(entry_idx);
    let mut queue = VecDeque::new();

    if entry_depth > max_stack {
        return Err("entry depth exceeds max_stack".into());
    }
    entry_depths[entry_idx] = Some(entry_depth);
    queue.push_back(entry_idx);
    let mut observed_max = entry_depth;
    let mut has_backedge_to_entry = false;

    while let Some(idx) = queue.pop_front() {
        let cur_depth = entry_depths[idx].unwrap();
        observed_max = observed_max.max(cur_depth);
        let insn = &insns[idx];
        if matches!(insn.op, BcOp::OsrBail(_)) {
            continue;
        }
        let need_pop = insn.op.pops_count();
        if cur_depth < need_pop {
            return Err(format!("stack underflow at pc {}", insn.pc));
        }

        let (fall_delta, branch) = insn.op.stack_effect().map_err(|e| e.to_string())?;
        let cases = match insn.op {
            BcOp::Switch(index) => switch_targets[index].as_slice(),
            _ => &[],
        };
        for (target_pc, bdelta) in branch.into_iter().chain(cases.iter().map(|&pc| (pc, fall_delta))) {
            let Some(&t_idx) = pc_to_idx.get(&target_pc) else {
                return Err(format!("invalid branch target pc {target_pc}"));
            };
            if target_pc <= insn.pc && target_pc == entry_pc {
                has_backedge_to_entry = true;
            }
            let b_depth = (cur_depth as isize + bdelta) as usize;
            observed_max = observed_max.max(b_depth);
            if b_depth > max_stack {
                return Err("stack depth exceeds max_stack".into());
            }
            block_leaders.insert(t_idx);
            match entry_depths[t_idx] {
                Some(prev) if prev != b_depth => {
                    return Err(format!("stack height mismatch at pc {target_pc}"));
                }
                None => {
                    entry_depths[t_idx] = Some(b_depth);
                    queue.push_back(t_idx);
                }
                _ => {}
            }
        }

        if !matches!(insn.op, BcOp::Goto(_) | BcOp::Return | BcOp::OsrBail(_)) {
            let next_idx = idx + 1;
            if next_idx >= insns.len() {
                return Err("bytecode falls off end".into());
            }
            let f_depth = (cur_depth as isize + fall_delta) as usize;
            observed_max = observed_max.max(f_depth);
            if f_depth > max_stack {
                return Err("stack depth exceeds max_stack".into());
            }
            if branch.is_some() || matches!(insn.op, BcOp::Switch(_)) {
                block_leaders.insert(next_idx);
            }
            match entry_depths[next_idx] {
                Some(prev) if prev != f_depth => {
                    return Err(format!("fallthrough stack mismatch at idx {next_idx}"));
                }
                None => {
                    entry_depths[next_idx] = Some(f_depth);
                    queue.push_back(next_idx);
                }
                _ => {}
            }
        }
    }

    Ok(VerifiedBytecode {
        insns,
        pc_to_idx,
        entry_depths,
        block_leaders,
        max_depth: observed_max.max(max_stack),
        entry_idx,
        has_backedge_to_entry,
        switch_targets,
    })
}

#[inline]
fn count_bitwise_const_hits(constants: &[u64], bitwise_syms: &[u64]) -> usize {
    if bitwise_syms.is_empty() {
        0
    } else {
        constants.iter().filter(|c| bitwise_syms.contains(c)).count()
    }
}

#[inline]
fn decode_bc_step(code: &[u8], pc: usize) -> (bool, Option<usize>, usize) {
    let b = code[pc];
    let mut next_pc = pc + 1;
    let is_call = matches!(b, 0o040..=0o047);
    let jump_target = if matches!(b, 0o202..=0o206) {
        let target = if next_pc + 2 <= code.len() {
            Some((code[next_pc] as usize) | ((code[next_pc + 1] as usize) << 8))
        } else {
            None
        };
        next_pc = next_pc.saturating_add(2);
        target
    } else {
        match b {
            6 | 0o016 | 0o026 | 0o036 | 0o046 | 0o056 | 0o257 | 0o260 | 0o261 | 0o262 | 0o266 => {
                next_pc = next_pc.saturating_add(1);
            }
            7 | 0o017 | 0o027 | 0o037 | 0o047 | 0o057 | 0o061 | 0o062 | 0o201 | 0o263 => {
                next_pc = next_pc.saturating_add(2);
            }
            _ => {}
        }
        None
    };
    (is_call, jump_target, next_pc)
}

/// Fast O(N) profitability scan of raw bytecode (`(has_backward_jump, call_count)`).
///
/// Leaves straight-line call-heavy glue in the bytecode interpreter while admitting
/// loops, 0-call helpers, and compute-rich closures to Tier 1 JIT.
pub(crate) fn analyze_profitability(
    code: &[u8],
    constants: &[u64],
    self_sym: Option<u64>,
    bitwise_syms: &[u64],
) -> (bool, usize, usize, bool) {
    let mut pc = 0usize;
    let mut has_loop = false;
    let mut call_count = 0usize;
    while pc < code.len() {
        let start_pc = pc;
        let (is_call, jump_target, next_pc) = decode_bc_step(code, pc);
        if is_call {
            call_count += 1;
        }
        if jump_target.is_some_and(|target| target <= start_pc) {
            has_loop = true;
        }
        pc = next_pc;
    }
    let calls_self = self_sym.is_some_and(|s| s != 0 && constants.contains(&s));
    let bitwise_const_hits = count_bitwise_const_hits(constants, bitwise_syms);
    let mut inlined_estimate = 0usize;
    if bitwise_const_hits > 0 {
        inlined_estimate += bitwise_const_hits.min(call_count);
    }
    if calls_self {
        inlined_estimate += 1;
    }
    let non_inline_calls = call_count.saturating_sub(inlined_estimate.min(call_count));
    (has_loop, call_count, non_inline_calls, calls_self)
}

/// Measure only `[loop_header_pc .. loop_end_pc)` for OSR call-density gating so one-shot
/// post-loop epilogue calls cannot veto compiling a hot loop body.
pub(crate) fn analyze_osr_loop_profitability(
    code: &[u8],
    loop_header_pc: usize,
    constants: &[u64],
    bitwise_syms: &[u64],
) -> (usize, usize, usize) {
    let mut pc = loop_header_pc;
    let mut calls_so_far = 0usize;
    let mut loop_calls = 0usize;
    let mut loop_end_pc = loop_header_pc;
    while pc < code.len() {
        let (is_call, jump_target, next_pc) = decode_bc_step(code, pc);
        if is_call {
            calls_so_far += 1;
        }
        if matches!(code[pc], 0o202..=0o206) {
            if let Some(target) = jump_target {
                pc = next_pc;
                if target == loop_header_pc {
                    loop_end_pc = pc;
                    loop_calls = calls_so_far;
                }
            } else {
                pc = code.len();
            }
        } else {
            pc = next_pc;
        }
    }
    let (loop_len, final_calls) = if loop_end_pc > loop_header_pc {
        (loop_end_pc - loop_header_pc, loop_calls)
    } else {
        (code.len().saturating_sub(loop_header_pc), calls_so_far)
    };
    let bitwise_const_hits = count_bitwise_const_hits(constants, bitwise_syms);
    let non_inline_calls = final_calls.saturating_sub(bitwise_const_hits.min(final_calls));
    (loop_len, final_calls, non_inline_calls)
}

#[derive(Clone, Debug)]
pub struct CompiledArtifact {
    pub code: Vec<u8>,
    pub leaf_code: Option<Vec<u8>>,
    pub leaf_shape: u8,
    pub leaf_param: i64,
    pub call_site_count: usize,
}

#[derive(Clone, Debug)]
pub struct CompiledOsrArtifact {
    pub code: Vec<u8>,
    pub call_site_count: usize,
}

const LEAF_FIXNUM_MAX: i64 = i64::MAX >> 2;
const LEAF_FIXNUM_MIN: i64 = -1 - LEAF_FIXNUM_MAX;

#[derive(Clone, Copy)]
enum TinySymVal {
    Arg,
    AddImm(i64),
    AddSlot(usize),
    SubSlot(usize),
    MulSlot(usize),
    ConstSlot(usize),
}

/// Recognize ultra-compact 1-arg pure functions (`id`, `(1+ x)`, `(1- x)`, `(+ x slot)`, `(- x slot)`,
/// `(* x slot)`) for direct zero-call inline expansion at monomorphic `BcOp::Call` IC sites.
/// Constants are always addressed by live slot index so in-place `(aset (aref f 2) ...)` updates apply.
fn classify_tiny_leaf(
    verified: &VerifiedBytecode,
    constants_raw: &[u64],
    nargs: usize,
    dyn_arg_sym: Option<u64>,
) -> (u8, i64, Option<usize>) {
    if nargs != 1 || verified.insns.len() > 8 {
        return (TINY_LEAF_NONE, 0, None);
    }
    let mut dyn_sym_cidx: Option<usize> = None;
    let mut stk: Vec<TinySymVal> = if dyn_arg_sym.is_some() {
        Vec::new()
    } else {
        vec![TinySymVal::Arg]
    };
    for insn in &verified.insns {
        match insn.op {
            BcOp::Dup => {
                let Some(&top) = stk.last() else {
                    return (TINY_LEAF_NONE, 0, None);
                };
                stk.push(top);
            }
            BcOp::StackRef(off) => {
                if off >= stk.len() {
                    return (TINY_LEAF_NONE, 0, None);
                }
                let v = stk[stk.len() - 1 - off];
                stk.push(v);
            }
            BcOp::VarRef(cidx) => {
                let Some(sym) = dyn_arg_sym else {
                    return (TINY_LEAF_NONE, 0, None);
                };
                if constants_raw.get(cidx).copied() != Some(sym) {
                    return (TINY_LEAF_NONE, 0, None);
                }
                if let Some(prev) = dyn_sym_cidx {
                    if prev != cidx {
                        return (TINY_LEAF_NONE, 0, None);
                    }
                } else {
                    dyn_sym_cidx = Some(cidx);
                }
                stk.push(TinySymVal::Arg);
            }
            BcOp::Constant(cidx) => {
                if cidx >= constants_raw.len() {
                    return (TINY_LEAF_NONE, 0, None);
                }
                stk.push(TinySymVal::ConstSlot(cidx));
            }
            BcOp::Add1 => match stk.pop() {
                Some(TinySymVal::Arg) => stk.push(TinySymVal::AddImm(1)),
                Some(TinySymVal::AddImm(k)) => {
                    let Some(next) = k.checked_add(1) else {
                        return (TINY_LEAF_NONE, 0, None);
                    };
                    stk.push(TinySymVal::AddImm(next));
                }
                _ => return (TINY_LEAF_NONE, 0, None),
            },
            BcOp::Sub1 => match stk.pop() {
                Some(TinySymVal::Arg) => stk.push(TinySymVal::AddImm(-1)),
                Some(TinySymVal::AddImm(k)) => {
                    let Some(next) = k.checked_sub(1) else {
                        return (TINY_LEAF_NONE, 0, None);
                    };
                    stk.push(TinySymVal::AddImm(next));
                }
                _ => return (TINY_LEAF_NONE, 0, None),
            },
            BcOp::Plus => {
                if stk.len() < 2 {
                    return (TINY_LEAF_NONE, 0, None);
                }
                let b = stk.pop().unwrap();
                let a = stk.pop().unwrap();
                match (a, b) {
                    (TinySymVal::Arg, TinySymVal::ConstSlot(cidx))
                    | (TinySymVal::ConstSlot(cidx), TinySymVal::Arg) => {
                        stk.push(TinySymVal::AddSlot(cidx));
                    }
                    _ => return (TINY_LEAF_NONE, 0, None),
                }
            }
            BcOp::Diff => {
                if stk.len() < 2 {
                    return (TINY_LEAF_NONE, 0, None);
                }
                let b = stk.pop().unwrap();
                let a = stk.pop().unwrap();
                match (a, b) {
                    (TinySymVal::Arg, TinySymVal::ConstSlot(cidx)) => {
                        stk.push(TinySymVal::SubSlot(cidx));
                    }
                    _ => return (TINY_LEAF_NONE, 0, None),
                }
            }
            BcOp::Mult => {
                if stk.len() < 2 {
                    return (TINY_LEAF_NONE, 0, None);
                }
                let b = stk.pop().unwrap();
                let a = stk.pop().unwrap();
                match (a, b) {
                    (TinySymVal::Arg, TinySymVal::ConstSlot(cidx))
                    | (TinySymVal::ConstSlot(cidx), TinySymVal::Arg) => {
                        stk.push(TinySymVal::MulSlot(cidx));
                    }
                    _ => return (TINY_LEAF_NONE, 0, None),
                }
            }
            BcOp::Return => {
                return match stk.pop() {
                    Some(TinySymVal::Arg) | Some(TinySymVal::AddImm(0)) => {
                        (TINY_LEAF_IDENTITY, 0, dyn_sym_cidx)
                    }
                    Some(TinySymVal::AddImm(k))
                        if (LEAF_FIXNUM_MIN..=LEAF_FIXNUM_MAX).contains(&k) =>
                    {
                        (
                            TINY_LEAF_ADD_IMM,
                            (k as u64).wrapping_shl(2) as i64,
                            dyn_sym_cidx,
                        )
                    }
                    Some(TinySymVal::AddSlot(cidx)) => {
                        (TINY_LEAF_ADD_CONST_SLOT, cidx as i64, dyn_sym_cidx)
                    }
                    Some(TinySymVal::SubSlot(cidx)) => {
                        (TINY_LEAF_SUB_CONST_SLOT, cidx as i64, dyn_sym_cidx)
                    }
                    Some(TinySymVal::MulSlot(cidx)) => {
                        (TINY_LEAF_MUL_CONST_SLOT, cidx as i64, dyn_sym_cidx)
                    }
                    _ => (TINY_LEAF_NONE, 0, None),
                };
            }
            _ => return (TINY_LEAF_NONE, 0, None),
        }
    }
    (TINY_LEAF_NONE, 0, None)
}

fn is_leaf_pure(
    verified: &VerifiedBytecode,
    constants_raw: &[u64],
    nargs: usize,
    dyn_arg_sym: Option<u64>,
) -> bool {
    if nargs > 4 || verified.insns.len() > 64 {
        return false;
    }
    for (idx, insn) in verified.insns.iter().enumerate() {
        if verified.entry_depths[idx].is_none() {
            continue;
        }
        match insn.op {
            BcOp::StackRef(_)
            | BcOp::StackSet(_)
            | BcOp::Dup
            | BcOp::Discard
            | BcOp::DiscardN { .. }
            | BcOp::Add1
            | BcOp::Sub1
            | BcOp::Negate
            | BcOp::Plus
            | BcOp::Diff
            | BcOp::Mult
            | BcOp::Max
            | BcOp::Min
            | BcOp::Eqlsign
            | BcOp::Lss
            | BcOp::Gtr
            | BcOp::Leq
            | BcOp::Geq
            | BcOp::Not
            | BcOp::Consp
            | BcOp::Stringp
            | BcOp::Listp
            | BcOp::Eq
            | BcOp::Return => {}
            BcOp::Constant(cidx) => {
                if cidx >= constants_raw.len() {
                    return false;
                }
            }
            BcOp::VarRef(cidx) => {
                let Some(sym) = dyn_arg_sym else {
                    return false;
                };
                if constants_raw.get(cidx).copied() != Some(sym) {
                    return false;
                }
            }
            BcOp::Goto(t)
            | BcOp::GotoIfNil(t)
            | BcOp::GotoIfNonNil(t)
            | BcOp::GotoIfNilElsePop(t)
            | BcOp::GotoIfNonNilElsePop(t) => {
                if t <= insn.pc {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

type CachedIsa = Result<(std::sync::Arc<dyn cranelift_codegen::isa::TargetIsa>, CallConv), String>;

fn build_host_isa_with_opt(opt_level: &str) -> CachedIsa {
    let mut flag_builder = settings::builder();
    flag_builder
        .set("opt_level", opt_level)
        .map_err(|e| format!("cranelift opt_level: {e}"))?;
    if opt_level == "none" {
        flag_builder
            .set("regalloc_algorithm", "single_pass")
            .map_err(|e| format!("cranelift regalloc_algorithm: {e}"))?;
    }
    flag_builder
        .set("is_pic", "true")
        .map_err(|e| format!("cranelift is_pic: {e}"))?;
    flag_builder
        .set("enable_verifier", if cfg!(test) { "true" } else { "false" })
        .map_err(|e| format!("cranelift enable_verifier: {e}"))?;
    let isa_builder =
        cranelift_native::builder().map_err(|e| format!("cranelift host isa: {e}"))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| format!("cranelift finish isa: {e}"))?;
    let call_conv = isa.default_call_conv();
    Ok((isa, call_conv))
}

fn cached_host_isa_speed() -> CachedIsa {
    static ISA_SPEED: OnceLock<CachedIsa> = OnceLock::new();
    ISA_SPEED
        .get_or_init(|| build_host_isa_with_opt("speed"))
        .clone()
}

fn cached_host_isa_none() -> CachedIsa {
    static ISA_NONE: OnceLock<CachedIsa> = OnceLock::new();
    ISA_NONE
        .get_or_init(|| build_host_isa_with_opt("none"))
        .clone()
}

/// Compile a zero-frame register-ABI pure leaf (`FastLeafFn`), returning `Ok(None)` if not eligible.
pub fn compile_leaf_fast_entry(
    code: &[u8],
    const_vec_len: usize,
    constants_raw: &[u64],
    nargs: usize,
    max_stack: usize,
    _qt_raw: u64,
    dyn_arg_sym: Option<u64>,
) -> Result<Option<(Vec<u8>, u8, i64, Option<usize>)>, String> {
    let entry_depth = if dyn_arg_sym.is_some() { 0 } else { nargs };
    let verified = decode_and_verify(code, const_vec_len, 0, entry_depth, max_stack, false, None)?;
    if !is_leaf_pure(&verified, constants_raw, nargs, dyn_arg_sym) {
        return Ok(None);
    }
    let (leaf_shape, leaf_param, dyn_sym_cidx) =
        classify_tiny_leaf(&verified, constants_raw, nargs, dyn_arg_sym);

    let (isa, call_conv) = cached_host_isa_speed()?;
    let mut sig = ir::Signature::new(call_conv);
    for _ in 0..7 {
        sig.params.push(AbiParam::new(types::I64)); // a0, a1, a2, a3, fallback_out, qt_val, vectorp
    }
    sig.returns.push(AbiParam::new(types::I64));

    let mut func = Function::with_name_signature(ir::UserFuncName::user(0, 0), sig);
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut func, &mut fb_ctx);

    let entry_block = builder.create_block();
    builder.append_block_params_for_function_params(entry_block);
    let deopt_block = builder.create_block();

    builder.switch_to_block(entry_block);
    let params: Vec<Value> = builder.block_params(entry_block).to_vec();
    let fb_ptr_val = params[4];
    let qt_val = params[5];
    let vectorp_val = params[6];
    let nil_val = builder.ins().iconst(types::I64, 0);

    let slot_count = verified.max_depth.max(nargs).max(1);
    let mut stack_vars: Vec<Variable> = Vec::with_capacity(slot_count);
    for _ in 0..slot_count {
        stack_vars.push(builder.declare_var(types::I64));
    }
    for i in 0..entry_depth {
        builder.def_var(stack_vars[i], params[i]);
    }
    for i in entry_depth..slot_count {
        builder.def_var(stack_vars[i], nil_val);
    }

    let mut leader_blocks: HashMap<usize, Block> = HashMap::new();
    for &leader in &verified.block_leaders {
        leader_blocks.insert(leader, builder.create_block());
    }
    builder.ins().jump(leader_blocks[&verified.entry_idx], &[]);

    builder.set_cold_block(deopt_block);
    builder.switch_to_block(deopt_block);
    let one8 = builder.ins().iconst(types::I8, 1);
    builder.ins().store(MemFlags::trusted(), one8, fb_ptr_val, 0);
    builder.ins().return_(&[nil_val]);

    for (idx, insn) in verified.insns.iter().enumerate() {
        let Some(entry_depth) = verified.entry_depths[idx] else {
            continue;
        };
        if let Some(&blk) = leader_blocks.get(&idx) {
            if idx > 0 && verified.entry_depths[idx - 1].is_some() {
                let prev = &verified.insns[idx - 1];
                if !matches!(
                    prev.op,
                    BcOp::Goto(_)
                        | BcOp::Return
                        | BcOp::GotoIfNil(_)
                        | BcOp::GotoIfNonNil(_)
                        | BcOp::GotoIfNilElsePop(_)
                        | BcOp::GotoIfNonNilElsePop(_)
                ) {
                    builder.ins().jump(blk, &[]);
                }
            }
            builder.switch_to_block(blk);
        }

        let mut depth = entry_depth;
        let pop = |d: &mut usize, b: &mut FunctionBuilder| -> Value {
            *d -= 1;
            b.use_var(stack_vars[*d])
        };
        let push = |d: &mut usize, b: &mut FunctionBuilder, v: Value| {
            b.def_var(stack_vars[*d], v);
            *d += 1;
        };
        let peek = |d: usize, off: usize, b: &mut FunctionBuilder| -> Value {
            b.use_var(stack_vars[d - 1 - off])
        };

        match insn.op {
            BcOp::StackRef(off) => {
                let v = peek(depth, off, &mut builder);
                push(&mut depth, &mut builder, v);
            }
            BcOp::Dup => {
                let v = peek(depth, 0, &mut builder);
                push(&mut depth, &mut builder, v);
            }
            BcOp::Discard => depth -= 1,
            BcOp::DiscardN {
                count,
                preserve_tos,
            } => {
                if preserve_tos {
                    let tos = builder.use_var(stack_vars[depth - 1]);
                    builder.def_var(stack_vars[depth - 1 - count], tos);
                }
                depth -= count;
            }
            BcOp::StackSet(off) => {
                let v = pop(&mut depth, &mut builder);
                if off > 0 {
                    builder.def_var(stack_vars[depth - off], v);
                }
            }
            BcOp::Constant(cidx) => {
                let v = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    vectorp_val,
                    (cidx * 8) as i32,
                );
                push(&mut depth, &mut builder, v);
            }
            BcOp::VarRef(cidx) => {
                if let Some(exp_sym) = dyn_arg_sym {
                    let cur_sym = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        vectorp_val,
                        (cidx * 8) as i32,
                    );
                    let sym_ok = builder.ins().icmp_imm(IntCC::Equal, cur_sym, exp_sym as i64);
                    let ok_blk = builder.create_block();
                    builder.ins().brif(sym_ok, ok_blk, &[], deopt_block, &[]);
                    builder.switch_to_block(ok_blk);
                }
                push(&mut depth, &mut builder, params[0]);
            }
            BcOp::Add1 | BcOp::Sub1 | BcOp::Negate => {
                let x = pop(&mut depth, &mut builder);
                let fast_blk = builder.create_block();
                let ok_blk = builder.create_block();
                let tag = builder.ins().band_imm(x, FIXNUM_MASK);
                let is_fix = builder.ins().icmp_imm(IntCC::Equal, tag, FIXNUM_TAG);
                builder.ins().brif(is_fix, fast_blk, &[], deopt_block, &[]);

                builder.switch_to_block(fast_blk);
                let raw = builder.ins().sshr_imm(x, 2);
                let cand = match insn.op {
                    BcOp::Add1 => builder.ins().iadd_imm(raw, 1),
                    BcOp::Sub1 => builder.ins().iadd_imm(raw, -1),
                    _ => builder.ins().ineg(raw),
                };
                let shifted = builder.ins().ishl_imm(cand, 2);
                let roundtrip = builder.ins().sshr_imm(shifted, 2);
                let ok = builder.ins().icmp(IntCC::Equal, roundtrip, cand);
                builder.ins().brif(ok, ok_blk, &[], deopt_block, &[]);

                builder.switch_to_block(ok_blk);
                let tagged = builder.ins().bor_imm(shifted, FIXNUM_TAG);
                push(&mut depth, &mut builder, tagged);
            }
            BcOp::Plus | BcOp::Diff | BcOp::Mult | BcOp::Max | BcOp::Min => {
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let fast_blk = builder.create_block();
                let t1 = builder.ins().band_imm(lhs, FIXNUM_MASK);
                let t2 = builder.ins().band_imm(rhs, FIXNUM_MASK);
                let c1 = builder.ins().icmp_imm(IntCC::Equal, t1, FIXNUM_TAG);
                let c2 = builder.ins().icmp_imm(IntCC::Equal, t2, FIXNUM_TAG);
                let both = builder.ins().band(c1, c2);
                builder.ins().brif(both, fast_blk, &[], deopt_block, &[]);

                builder.switch_to_block(fast_blk);
                let r1 = builder.ins().sshr_imm(lhs, 2);
                let r2 = builder.ins().sshr_imm(rhs, 2);
                let res = match insn.op {
                    BcOp::Max => {
                        let use_lhs = builder.ins().icmp(IntCC::SignedGreaterThan, r1, r2);
                        builder.ins().select(use_lhs, lhs, rhs)
                    }
                    BcOp::Min => {
                        let use_lhs = builder.ins().icmp(IntCC::SignedLessThan, r1, r2);
                        builder.ins().select(use_lhs, lhs, rhs)
                    }
                    _ => {
                        let cand = match insn.op {
                            BcOp::Plus => builder.ins().iadd(r1, r2),
                            BcOp::Diff => builder.ins().isub(r1, r2),
                            BcOp::Mult => {
                                let (prod, ovf) = builder.ins().smul_overflow(r1, r2);
                                let mul_ok_blk = builder.create_block();
                                builder.ins().brif(ovf, deopt_block, &[], mul_ok_blk, &[]);
                                builder.switch_to_block(mul_ok_blk);
                                prod
                            }
                            _ => unreachable!(),
                        };
                        let shifted = builder.ins().ishl_imm(cand, 2);
                        let roundtrip = builder.ins().sshr_imm(shifted, 2);
                        let ok = builder.ins().icmp(IntCC::Equal, roundtrip, cand);
                        let ok_blk = builder.create_block();
                        builder.ins().brif(ok, ok_blk, &[], deopt_block, &[]);
                        builder.switch_to_block(ok_blk);
                        builder.ins().bor_imm(shifted, FIXNUM_TAG)
                    }
                };
                push(&mut depth, &mut builder, res);
            }
            BcOp::Eqlsign | BcOp::Lss | BcOp::Gtr | BcOp::Leq | BcOp::Geq => {
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let fast_blk = builder.create_block();
                let t1 = builder.ins().band_imm(lhs, FIXNUM_MASK);
                let t2 = builder.ins().band_imm(rhs, FIXNUM_MASK);
                let c1 = builder.ins().icmp_imm(IntCC::Equal, t1, FIXNUM_TAG);
                let c2 = builder.ins().icmp_imm(IntCC::Equal, t2, FIXNUM_TAG);
                let both = builder.ins().band(c1, c2);
                builder.ins().brif(both, fast_blk, &[], deopt_block, &[]);

                builder.switch_to_block(fast_blk);
                let cc = match insn.op {
                    BcOp::Eqlsign => IntCC::Equal,
                    BcOp::Lss => IntCC::SignedLessThan,
                    BcOp::Gtr => IntCC::SignedGreaterThan,
                    BcOp::Leq => IntCC::SignedLessThanOrEqual,
                    _ => IntCC::SignedGreaterThanOrEqual,
                };
                let cond = builder.ins().icmp(cc, lhs, rhs);
                let fast_res = builder.ins().select(cond, qt_val, nil_val);
                push(&mut depth, &mut builder, fast_res);
            }
            BcOp::Not => {
                let x = pop(&mut depth, &mut builder);
                let is_nil = builder.ins().icmp_imm(IntCC::Equal, x, 0);
                let res = builder.ins().select(is_nil, qt_val, nil_val);
                push(&mut depth, &mut builder, res);
            }
            BcOp::Consp => {
                let x = pop(&mut depth, &mut builder);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let cond = builder.ins().icmp_imm(IntCC::Equal, tag, CONS_TAG);
                let res = builder.ins().select(cond, qt_val, nil_val);
                push(&mut depth, &mut builder, res);
            }
            BcOp::Stringp => {
                let x = pop(&mut depth, &mut builder);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let cond = builder.ins().icmp_imm(IntCC::Equal, tag, STRING_TAG);
                let res = builder.ins().select(cond, qt_val, nil_val);
                push(&mut depth, &mut builder, res);
            }
            BcOp::Listp => {
                let x = pop(&mut depth, &mut builder);
                let is_nil = builder.ins().icmp_imm(IntCC::Equal, x, 0);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let is_cons = builder.ins().icmp_imm(IntCC::Equal, tag, CONS_TAG);
                let cond = builder.ins().bor(is_nil, is_cons);
                let res = builder.ins().select(cond, qt_val, nil_val);
                push(&mut depth, &mut builder, res);
            }
            BcOp::Eq => {
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let same_blk = builder.create_block();
                let diff_blk = builder.create_block();
                let ok_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);

                let fast_eq = builder.ins().icmp(IntCC::Equal, lhs, rhs);
                builder.ins().brif(fast_eq, same_blk, &[], diff_blk, &[]);
                builder.switch_to_block(same_blk);
                builder.ins().jump(merge_blk, &[qt_val.into()]);

                builder.switch_to_block(diff_blk);
                let t1 = builder.ins().band_imm(lhs, TAG_MASK);
                let t2 = builder.ins().band_imm(rhs, TAG_MASK);
                let v1 = builder.ins().icmp_imm(IntCC::Equal, t1, VECTORLIKE_TAG);
                let v2 = builder.ins().icmp_imm(IntCC::Equal, t2, VECTORLIKE_TAG);
                let maybe_sympos = builder.ins().bor(v1, v2);
                builder.ins().brif(maybe_sympos, deopt_block, &[], ok_blk, &[]);

                builder.switch_to_block(ok_blk);
                builder.ins().jump(merge_blk, &[nil_val.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut builder, final_v);
            }
            BcOp::Goto(target_pc) => {
                let target_blk = leader_blocks[&verified.pc_to_idx[&target_pc]];
                builder.ins().jump(target_blk, &[]);
            }
            BcOp::GotoIfNil(target_pc) | BcOp::GotoIfNonNil(target_pc) => {
                let cond_v = pop(&mut depth, &mut builder);
                let target_blk = leader_blocks[&verified.pc_to_idx[&target_pc]];
                let fall_blk = leader_blocks[&(idx + 1)];
                let cc = if matches!(insn.op, BcOp::GotoIfNil(_)) {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let take = builder.ins().icmp_imm(cc, cond_v, 0);
                builder.ins().brif(take, target_blk, &[], fall_blk, &[]);
            }
            BcOp::GotoIfNilElsePop(target_pc) | BcOp::GotoIfNonNilElsePop(target_pc) => {
                let cond_v = builder.use_var(stack_vars[depth - 1]);
                let target_blk = leader_blocks[&verified.pc_to_idx[&target_pc]];
                let fall_blk = leader_blocks[&(idx + 1)];
                let cc = if matches!(insn.op, BcOp::GotoIfNilElsePop(_)) {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let take = builder.ins().icmp_imm(cc, cond_v, 0);
                builder.ins().brif(take, target_blk, &[], fall_blk, &[]);
            }
            BcOp::Return => {
                let ret = pop(&mut depth, &mut builder);
                builder.ins().return_(&[ret]);
            }
            _ => unreachable!("is_leaf_pure rejected unsupported opcode"),
        }
    }

    builder.seal_all_blocks();
    builder.finalize();

    let mut ctx = Context::for_function(func);
    let mut ctrl_plane = ControlPlane::default();
    let compiled = ctx
        .compile(&*isa, &mut ctrl_plane)
        .map_err(|e| format!("cranelift leaf compile error: {}", e.inner))?;
    if !compiled.buffer.relocs().is_empty() {
        return Err(format!(
            "expected relocation-free FastLeaf code, got {} relocs",
            compiled.buffer.relocs().len()
        ));
    }
    Ok(Some((
        compiled.code_buffer().to_vec(),
        leaf_shape,
        leaf_param,
        dyn_sym_cidx,
    )))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallIcMode {
    Full,
    Compact,
    None,
}

fn compile_body(
    verified: &VerifiedBytecode,
    code_len: usize,
    nargs: usize,
    self_sym_raw: Option<u64>,
    allow_call_ic: bool,
    is_osr: bool,
) -> Result<(Vec<u8>, usize), String> {
    let call_count = verified
        .insns
        .iter()
        .enumerate()
        .filter(|(idx, insn)| {
            verified.entry_depths[*idx].is_some() && matches!(insn.op, BcOp::Call(_))
        })
        .count();
    let use_speed = (code_len <= 256 && call_count <= 4) || (code_len <= 128 && call_count <= 6);
    let (isa, call_conv) = if use_speed {
        cached_host_isa_speed()?
    } else {
        cached_host_isa_none()?
    };
    let ic_mode = if !allow_call_ic {
        CallIcMode::None
    } else if code_len <= 64 && call_count <= 2 {
        CallIcMode::Full
    } else {
        CallIcMode::Compact
    };

    let mut sig = ir::Signature::new(call_conv);
    sig.params.push(AbiParam::new(types::I64)); // ctx
    if !is_osr {
        sig.params.push(AbiParam::new(types::I64)); // args_ptr
        sig.params.push(AbiParam::new(types::I64)); // nargs
    }
    sig.returns.push(AbiParam::new(types::I64));

    let mut func = Function::with_name_signature(ir::UserFuncName::user(0, 0), sig);
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut func, &mut fb_ctx);

    let entry_block = builder.create_block();
    builder.append_block_params_for_function_params(entry_block);
    let abort_block = builder.create_block();
    // One cold interpreter-resume exit shared by every deopt site of this
    // function (Tier 1 and OSR use the same emitter). Sites jump here with the
    // exact `(pc, depth)` the interpreter must continue at; the block records
    // the exit and returns `nil`, exactly like the former per-site sequence.
    let deopt_resume_blk = builder.create_block();
    builder.append_block_param(deopt_resume_blk, types::I64); // resume pc
    builder.append_block_param(deopt_resume_blk, types::I32); // resume depth
    builder.set_cold_block(deopt_resume_blk);

    builder.switch_to_block(entry_block);
    let ctx_val = builder.block_params(entry_block)[0];
    let quit_counter = builder.declare_var(types::I32);
    let initial_counter =
        builder.ins().load(types::I32, MemFlags::trusted(), ctx_val, CTX_OFF_QUIT_COUNTER);
    builder.def_var(quit_counter, initial_counter);

    let helpers_val = builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_HELPERS);
    let vectorp_val = builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_VECTORP);
    let sp_slots_val =
        builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_SP_SLOTS);
    let qt_val = builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_QT_VAL);
    let lispsym_base_val =
        builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_LISPSYM_BASE);
    let qunbound_val =
        builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_QUNBOUND_VAL);
    let debug_ptr_val =
        builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_DEBUG_PTR);
    let epoch_ptr_val =
        builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_EPOCH_PTR);
    let call_ics_val = if allow_call_ic {
        builder.ins().load(types::I64, MemFlags::trusted(), ctx_val, CTX_OFF_CALL_ICS)
    } else {
        builder.ins().iconst(types::I64, 0)
    };
    let nil_val = builder.ins().iconst(types::I64, 0);

    // Common helper call signatures.
    let sig_ctx_1 = builder.import_signature(make_sig(call_conv, &[types::I64], types::I64));
    let sig_ctx_2 =
        builder.import_signature(make_sig(call_conv, &[types::I64, types::I64], types::I64));
    let sig_ctx_3 = builder.import_signature(make_sig(
        call_conv,
        &[types::I64, types::I64, types::I64],
        types::I64,
    ));
    let sig_ctx_4 = builder.import_signature(make_sig(
        call_conv,
        &[types::I64, types::I64, types::I64, types::I64],
        types::I64,
    ));
    let sig_leaf = builder.import_signature(make_sig(
        call_conv,
        &[
            types::I64,
            types::I64,
            types::I64,
            types::I64,
            types::I64,
            types::I64,
            types::I64,
        ],
        types::I64,
    ));

    let entry_depth_init = verified.entry_depths[verified.entry_idx].unwrap();
    let slot_count = verified.max_depth.max(nargs).max(entry_depth_init).max(1);
    let mut stack_vars: Vec<Variable> = Vec::with_capacity(slot_count);
    for _ in 0..slot_count {
        let var = builder.declare_var(types::I64);
        stack_vars.push(var);
    }
    if is_osr {
        for i in 0..entry_depth_init {
            let v = builder.ins().load(
                types::I64,
                MemFlags::trusted(),
                sp_slots_val,
                (i * 8) as i32,
            );
            builder.def_var(stack_vars[i], v);
        }
        for i in entry_depth_init..slot_count {
            builder.def_var(stack_vars[i], nil_val);
        }
    } else {
        let args_ptr_val = builder.block_params(entry_block)[1];
        for i in 0..nargs {
            let v = builder.ins().load(
                types::I64,
                MemFlags::trusted(),
                args_ptr_val,
                (i * 8) as i32,
            );
            builder.def_var(stack_vars[i], v);
        }
        for i in nargs..slot_count {
            builder.def_var(stack_vars[i], nil_val);
        }
    }

    let call_scratch_bytes = ((slot_count + 2) * 8) as u32;
    let call_scratch = builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        call_scratch_bytes,
        3,
    ));
    let leaf_fb_slot = builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        8,
        3,
    ));

    let mut leader_blocks: HashMap<usize, Block> = HashMap::new();
    for &leader in &verified.block_leaders {
        let blk = builder.create_block();
        leader_blocks.insert(leader, blk);
    }

    let first_blk = leader_blocks[&verified.entry_idx];
    builder.ins().jump(first_blk, &[]);

    builder.switch_to_block(abort_block);
    builder.ins().return_(&[nil_val]);

    let mut next_ic_idx = 0usize;
    let mut dirty_slots: u64 = 0;

    for (idx, insn) in verified.insns.iter().enumerate() {
        let Some(entry_depth) = verified.entry_depths[idx] else {
            continue;
        };
        if let Some(&blk) = leader_blocks.get(&idx) {
            if idx > 0 && verified.entry_depths[idx - 1].is_some() {
                let prev = &verified.insns[idx - 1];
                if !matches!(
                    prev.op,
                    BcOp::Goto(_)
                        | BcOp::Return
                        | BcOp::OsrBail(_)
                        | BcOp::Switch(_)
                        | BcOp::GotoIfNil(_)
                        | BcOp::GotoIfNonNil(_)
                        | BcOp::GotoIfNilElsePop(_)
                        | BcOp::GotoIfNonNilElsePop(_)
                ) {
                    builder.ins().jump(blk, &[]);
                }
            }
            builder.switch_to_block(blk);
            dirty_slots = u64::MAX;
        }

        let mut depth = entry_depth;
        let pop = |d: &mut usize, b: &mut FunctionBuilder| -> Value {
            *d -= 1;
            b.use_var(stack_vars[*d])
        };
        let push = |d: &mut usize, dirty: &mut u64, b: &mut FunctionBuilder, v: Value| {
            let slot = *d;
            b.def_var(stack_vars[slot], v);
            if slot < 64 {
                *dirty |= 1u64 << slot;
            }
            *d += 1;
        };
        let peek = |d: usize, off: usize, b: &mut FunctionBuilder| -> Value {
            b.use_var(stack_vars[d - 1 - off])
        };

        let spill_live_uncond = |live_d: usize, dirty: &mut u64, b: &mut FunctionBuilder| {
            for s in 0..live_d {
                if s >= 64 || (*dirty & (1u64 << s)) != 0 {
                    let v = b.use_var(stack_vars[s]);
                    b.ins().store(MemFlags::trusted(), v, sp_slots_val, (s * 8) as i32);
                }
            }
            if live_d >= 64 {
                *dirty = 0;
            } else {
                *dirty &= !((1u64 << live_d) - 1);
            }
        };
        let spill_live_branch = |live_d: usize, dirty: u64, b: &mut FunctionBuilder| {
            for s in 0..live_d {
                if s >= 64 || (dirty & (1u64 << s)) != 0 {
                    let v = b.use_var(stack_vars[s]);
                    b.ins().store(MemFlags::trusted(), v, sp_slots_val, (s * 8) as i32);
                }
            }
        };

        if allow_call_ic && entry_depth >= 3 && verified.block_leaders.contains(&idx) {
            if let Some(counter) = fused_sum_counter_offset(&verified.insns[idx..]) {
                let i = peek(depth, counter, &mut builder);
                let acc = peek(depth, 1 - counter, &mut builder);
                let limit = peek(depth, 2, &mut builder);
                let i_tag = builder.ins().bxor_imm(i, FIXNUM_TAG);
                let acc_tag = builder.ins().bxor_imm(acc, FIXNUM_TAG);
                let limit_tag = builder.ins().bxor_imm(limit, FIXNUM_TAG);
                let i_acc = builder.ins().bor(i_tag, acc_tag);
                let all = builder.ins().bor(i_acc, limit_tag);
                let tags = builder.ins().band_imm(all, FIXNUM_MASK);
                let all_fixnums = builder.ins().icmp_imm(IntCC::Equal, tags, 0);
                let in_range = builder.ins().icmp(IntCC::SignedLessThan, i, limit);
                let can_fuse = builder.ins().band(all_fixnums, in_range);
                let fused = builder.create_block();
                let native = builder.create_block();
                builder.ins().brif(can_fuse, fused, &[], native, &[]);
                builder.switch_to_block(fused);
                spill_live_branch(depth, dirty_slots, &mut builder);
                jump_to_interpreter_resume(
                    &mut builder,
                    deopt_resume_blk,
                    insn.pc,
                    depth,
                );
                builder.switch_to_block(native);
            }
        }

        // `prefix_spilled` records the invariant proven at every call site: its
        // block already spilled the live prefix (`spill_live(d)` with
        // `d >= base_depth`) immediately before the helper, and a helper cannot
        // write the caller's `frame_base[0..max_stack]` (callees start at
        // `frame_base + slot_count`, GC is non-moving, and no helper stores into
        // `sp_slots`). The post-helper prefix spill is duplicate work; only the
        // result slot and the exact resume pc/depth remain necessary.
        let check_unwind_or_deopt = |b: &mut FunctionBuilder,
                                     cont_blk: Block,
                                     post_pc: usize,
                                     base_depth: usize,
                                     opt_res: Option<Value>,
                                     prefix_spilled: bool| {
            let pend =
                b.ins()
                    .load(types::I32, MemFlags::trusted(), ctx_val, CTX_OFF_UNWIND_PENDING);
            let is_nz = b.ins().icmp_imm(IntCC::NotEqual, pend, 0);
            let slow_exit_blk = b.create_block();
            let deopt_blk = b.create_block();
            b.set_cold_block(slow_exit_blk);
            b.set_cold_block(deopt_blk);
            b.ins().brif(is_nz, slow_exit_blk, &[], cont_blk, &[]);

            b.switch_to_block(slow_exit_blk);
            let is_deopt = b
                .ins()
                .icmp_imm(IntCC::Equal, pend, UNWIND_DEOPT_BYTESTR as i64);
            b.ins().brif(is_deopt, deopt_blk, &[], abort_block, &[]);

            b.switch_to_block(deopt_blk);
            if !prefix_spilled {
                for s in 0..base_depth {
                    let v = b.use_var(stack_vars[s]);
                    b.ins()
                        .store(MemFlags::trusted(), v, sp_slots_val, (s * 8) as i32);
                }
            }
            let post_depth = if let Some(rv) = opt_res {
                b.ins()
                    .store(MemFlags::trusted(), rv, sp_slots_val, (base_depth * 8) as i32);
                base_depth + 1
            } else {
                base_depth
            };
            let zero32 = b.ins().iconst(types::I32, 0);
            b.ins()
                .store(MemFlags::trusted(), zero32, ctx_val, CTX_OFF_UNWIND_PENDING);
            jump_to_interpreter_resume(b, deopt_resume_blk, post_pc, post_depth);

            b.switch_to_block(cont_blk);
        };

        match insn.op {
            BcOp::OsrBail(bail_pc) => {
                spill_live_branch(depth, dirty_slots, &mut builder);
                jump_to_interpreter_resume(&mut builder, deopt_resume_blk, bail_pc, depth);
            }
            BcOp::StackRef(off) => {
                let v = peek(depth, off, &mut builder);
                push(&mut depth, &mut dirty_slots, &mut builder, v);
            }
            BcOp::Dup => {
                let v = peek(depth, 0, &mut builder);
                push(&mut depth, &mut dirty_slots, &mut builder, v);
            }
            BcOp::Discard => {
                depth -= 1;
            }
            BcOp::DiscardN {
                count,
                preserve_tos,
            } => {
                if preserve_tos {
                    let tos = builder.use_var(stack_vars[depth - 1]);
                    let dst_slot = depth - 1 - count;
                    builder.def_var(stack_vars[dst_slot], tos);
                    if dst_slot < 64 {
                        dirty_slots |= 1u64 << dst_slot;
                    }
                }
                depth -= count;
            }
            BcOp::StackSet(off) => {
                let v = pop(&mut depth, &mut builder);
                if off > 0 {
                    let dst_slot = depth - off;
                    builder.def_var(stack_vars[dst_slot], v);
                    if dst_slot < 64 {
                        dirty_slots |= 1u64 << dst_slot;
                    }
                }
            }
            BcOp::Constant(cidx) => {
                let v = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    vectorp_val,
                    (cidx * 8) as i32,
                );
                push(&mut depth, &mut dirty_slots, &mut builder, v);
            }
            BcOp::VarRef(cidx) => {
                let sym = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    vectorp_val,
                    (cidx * 8) as i32,
                );
                let fast_blk = builder.create_block();
                let chk_val_blk = builder.create_block();
                let ok_blk = builder.create_block();
                let slow_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(slow_blk);

                let tag = builder.ins().band_imm(sym, SYM_TAG_MASK);
                let is_sym = builder.ins().icmp_imm(IntCC::Equal, tag, 0);
                builder.ins().brif(is_sym, fast_blk, &[], slow_blk, &[]);

                builder.switch_to_block(fast_blk);
                let sym_ptr = builder.ins().iadd(lispsym_base_val, sym);
                let bits = builder
                    .ins()
                    .load(types::I32, MemFlags::trusted(), sym_ptr, SYM_OFF_BITS);
                let bits64 = builder.ins().uextend(types::I64, bits);
                let redir = builder.ins().band_imm(bits64, SYM_REDIRECT_MASK_I64);
                let is_plain = builder.ins().icmp_imm(IntCC::Equal, redir, 0);
                builder.ins().brif(is_plain, chk_val_blk, &[], slow_blk, &[]);

                builder.switch_to_block(chk_val_blk);
                let sval = builder
                    .ins()
                    .load(types::I64, MemFlags::trusted(), sym_ptr, SYM_OFF_VAL);
                let not_unbound = builder.ins().icmp(IntCC::NotEqual, sval, qunbound_val);
                builder.ins().brif(not_unbound, ok_blk, &[], slow_blk, &[]);

                builder.switch_to_block(ok_blk);
                builder.ins().jump(merge_blk, &[sval.into()]);

                builder.switch_to_block(slow_blk);
                spill_live_branch(depth, dirty_slots, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_VARREF);
                let call = builder.ins().call_indirect(sig_ctx_2, fptr, &[ctx_val, sym]);
                let res = builder.inst_results(call)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                builder.ins().jump(merge_blk, &[res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::VarSet(cidx) => {
                let sym = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    vectorp_val,
                    (cidx * 8) as i32,
                );
                let pre_pop_depth = depth;
                let val = pop(&mut depth, &mut builder);

                let chk_sym_blk = builder.create_block();
                let chk_bits_blk = builder.create_block();
                let fast_blk = builder.create_block();
                let slow_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.set_cold_block(slow_blk);

                // Only bypass `H_VARSET` for immediate fixnum / `nil` values so heap objects
                // always pass through `SET_SYMBOL_VAL` -> `write_barrier_slot`.
                let vtag = builder.ins().band_imm(val, FIXNUM_MASK);
                let is_fix = builder.ins().icmp_imm(IntCC::Equal, vtag, FIXNUM_TAG);
                let is_nil = builder.ins().icmp_imm(IntCC::Equal, val, 0);
                let is_imm = builder.ins().bor(is_fix, is_nil);
                builder.ins().brif(is_imm, chk_sym_blk, &[], slow_blk, &[]);

                builder.switch_to_block(chk_sym_blk);
                let stag = builder.ins().band_imm(sym, SYM_TAG_MASK);
                let is_sym = builder.ins().icmp_imm(IntCC::Equal, stag, 0);
                builder.ins().brif(is_sym, chk_bits_blk, &[], slow_blk, &[]);

                builder.switch_to_block(chk_bits_blk);
                let sym_ptr = builder.ins().iadd(lispsym_base_val, sym);
                let bits = builder
                    .ins()
                    .load(types::I32, MemFlags::trusted(), sym_ptr, SYM_OFF_BITS);
                let bits64 = builder.ins().uextend(types::I64, bits);
                let masked = builder.ins().band_imm(bits64, SYM_REDIRECT_AND_TRAP_MASK_I64);
                let plain_untrapped = builder.ins().icmp_imm(IntCC::Equal, masked, 0);
                builder.ins().brif(plain_untrapped, fast_blk, &[], slow_blk, &[]);

                builder.switch_to_block(fast_blk);
                builder
                    .ins()
                    .store(MemFlags::trusted(), val, sym_ptr, SYM_OFF_VAL);
                builder.ins().jump(merge_blk, &[]);

                builder.switch_to_block(slow_blk);
                spill_live_branch(pre_pop_depth, dirty_slots, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_VARSET);
                let _ = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, sym, val]);
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, None, true);
                builder.ins().jump(merge_blk, &[]);

                builder.switch_to_block(merge_blk);
            }
            BcOp::VarBind(cidx) => {
                let sym = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    vectorp_val,
                    (cidx * 8) as i32,
                );
                let pre_pop_depth = depth;
                let val = pop(&mut depth, &mut builder);
                spill_live_uncond(pre_pop_depth, &mut dirty_slots, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_VARBIND);
                let _ = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, sym, val]);
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, None, true);
            }
            BcOp::Unbind(cnt) => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_UNBIND);
                let cnt_v = builder.ins().iconst(types::I64, cnt as i64);
                let _ = builder
                    .ins()
                    .call_indirect(sig_ctx_2, fptr, &[ctx_val, cnt_v]);
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, None, true);
            }
            BcOp::SaveExcursion => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let fptr = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    helpers_val,
                    H_SAVE_EXCURSION,
                );
                let _ = builder.ins().call_indirect(sig_ctx_1, fptr, &[ctx_val]);
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, None, true);
            }
            BcOp::SaveCurrentBuffer => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let fptr = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    helpers_val,
                    H_SAVE_CURRENT_BUFFER,
                );
                let _ = builder.ins().call_indirect(sig_ctx_1, fptr, &[ctx_val]);
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, None, true);
            }
            BcOp::SaveRestriction => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let fptr = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    helpers_val,
                    H_SAVE_RESTRICTION,
                );
                let _ = builder.ins().call_indirect(sig_ctx_1, fptr, &[ctx_val]);
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, None, true);
            }
            BcOp::Setcar | BcOp::Setcdr => {
                let cell_slot = depth - 2;
                let cell = builder.use_var(stack_vars[cell_slot]);
                let newval = builder.use_var(stack_vars[cell_slot + 1]);
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let helper = match insn.op {
                    BcOp::Setcar => H_SETCAR,
                    _ => H_SETCDR,
                };
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, helper);
                let call = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, cell, newval]);
                let res = builder.inst_results(call)[0];
                builder.def_var(stack_vars[cell_slot], res);
                if cell_slot < 64 {
                    dirty_slots |= 1u64 << cell_slot;
                }
                depth -= 1;
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, None, true);
            }
            BcOp::Call(call_nargs) => {
                let pre_call_depth = depth;
                let base_slot = depth - 1 - call_nargs;
                let fun_val = builder.use_var(stack_vars[base_slot]);
                let arg_vals: [Value; 4] = [
                    if call_nargs >= 1 {
                        builder.use_var(stack_vars[base_slot + 1])
                    } else {
                        nil_val
                    },
                    if call_nargs >= 2 {
                        builder.use_var(stack_vars[base_slot + 2])
                    } else {
                        nil_val
                    },
                    if call_nargs >= 3 {
                        builder.use_var(stack_vars[base_slot + 3])
                    } else {
                        nil_val
                    },
                    if call_nargs >= 4 {
                        builder.use_var(stack_vars[base_slot + 4])
                    } else {
                        nil_val
                    },
                ];
                depth = base_slot;
                let nargs_v = builder.ins().iconst(types::I64, call_nargs as i64);

                let store_call_scratch = |b: &mut FunctionBuilder| {
                    for s in 0..=call_nargs {
                        let v = b.use_var(stack_vars[base_slot + s]);
                        b.ins().stack_store(v, call_scratch, (s * 8) as i32);
                    }
                };

                let res = if !is_osr && call_nargs == nargs && self_sym_raw.is_some() {
                    let fast_blk = builder.create_block();
                    let ep_ok_blk = builder.create_block();
                    let slow_blk = builder.create_block();
                    let merge_blk = builder.create_block();
                    builder.append_block_param(merge_blk, types::I64);
                    builder.set_cold_block(slow_blk);

                    let expected_sym = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ctx_val,
                        CTX_OFF_SELF_SYM,
                    );
                    let sym_nonzero = builder.ins().icmp_imm(IntCC::NotEqual, expected_sym, 0);
                    let same_fun = builder.ins().icmp(IntCC::Equal, fun_val, expected_sym);
                    let dbg = builder.ins().load(types::I8, MemFlags::trusted(), debug_ptr_val, 0);
                    let no_dbg = builder.ins().icmp_imm(IntCC::Equal, dbg, 0);
                    let sym_match = builder.ins().band(sym_nonzero, same_fun);
                    let guard1 = builder.ins().band(sym_match, no_dbg);
                    builder.ins().brif(guard1, ep_ok_blk, &[], slow_blk, &[]);

                    builder.switch_to_block(ep_ok_blk);
                    let cur_ep =
                        builder
                            .ins()
                            .load(types::I64, MemFlags::trusted(), epoch_ptr_val, 0);
                    let exp_ep = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ctx_val,
                        CTX_OFF_EXPECTED_EPOCH,
                    );
                    let same_ep = builder.ins().icmp(IntCC::Equal, cur_ep, exp_ep);
                    builder.ins().brif(same_ep, fast_blk, &[], slow_blk, &[]);

                    builder.switch_to_block(fast_blk);
                    spill_live_branch(pre_call_depth, dirty_slots, &mut builder);
                    store_call_scratch(&mut builder);
                    let args_addr = builder.ins().stack_addr(types::I64, call_scratch, 8);
                    let fptr_self = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        helpers_val,
                        H_CALL_SELF,
                    );
                    let counter = builder.use_var(quit_counter);
                    builder.ins().store(MemFlags::trusted(), counter, ctx_val, CTX_OFF_QUIT_COUNTER);
                    let c_fast = builder
                        .ins()
                        .call_indirect(sig_ctx_3, fptr_self, &[ctx_val, args_addr, nargs_v]);
                    let r_fast = builder.inst_results(c_fast)[0];
                    let cont_fast = builder.create_block();
                    check_unwind_or_deopt(&mut builder, cont_fast, insn.next_pc, depth, Some(r_fast), true);
                    builder.ins().jump(merge_blk, &[r_fast.into()]);

                    builder.switch_to_block(slow_blk);
                    spill_live_branch(pre_call_depth, dirty_slots, &mut builder);
                    store_call_scratch(&mut builder);
                    let scratch_addr = builder.ins().stack_addr(types::I64, call_scratch, 0);
                    let fptr_slow =
                        builder
                            .ins()
                            .load(types::I64, MemFlags::trusted(), helpers_val, H_CALL_N);
                    let c_slow = builder.ins().call_indirect(
                        sig_ctx_3,
                        fptr_slow,
                        &[ctx_val, scratch_addr, nargs_v],
                    );
                    let r_slow = builder.inst_results(c_slow)[0];
                    let cont_slow = builder.create_block();
                    check_unwind_or_deopt(&mut builder, cont_slow, insn.next_pc, depth, Some(r_slow), true);
                    builder.ins().jump(merge_blk, &[r_slow.into()]);

                    builder.switch_to_block(merge_blk);
                    builder.block_params(merge_blk)[0]
                } else if ic_mode == CallIcMode::Full && call_nargs <= 4 {
                    let ic_idx = next_ic_idx;
                    next_ic_idx += 1;
                    let ic_byte_off = (ic_idx as i64) * i64::from(IC_SIZE);
                    let ic_ptr = builder.ins().iadd_imm(call_ics_val, ic_byte_off);
                    let ic_idx_v = builder.ins().iconst(types::I64, ic_idx as i64);

                    let check_callee_blk = builder.create_block();
                    let check_ep_blk = builder.create_block();
                    let hit_blk = builder.create_block();
                    let check_dyn_blk = builder.create_block();
                    let check_tiny_blk = builder.create_block();
                    let check_leaf_blk = builder.create_block();
                    let run_leaf_blk = builder.create_block();
                    let ic_full_blk = builder.create_block();
                    let miss_blk = builder.create_block();
                    let leaf_deopt_blk = builder.create_block();
                    let merge_blk = builder.create_block();
                    builder.append_block_param(merge_blk, types::I64);
                    builder.set_cold_block(miss_blk);
                    builder.set_cold_block(leaf_deopt_blk);

                    let kind_pre =
                        builder
                            .ins()
                            .load(types::I8, MemFlags::trusted(), ic_ptr, IC_OFF_KIND);
                    let is_megamorphic = builder.ins().icmp_imm(
                        IntCC::Equal,
                        kind_pre,
                        IC_KIND_MEGAMORPHIC as i64,
                    );
                    builder
                        .ins()
                        .brif(is_megamorphic, leaf_deopt_blk, &[], check_callee_blk, &[]);

                    builder.switch_to_block(check_callee_blk);
                    let exp_callee = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_EXPECTED_CALLEE,
                    );
                    let same_callee = builder.ins().icmp(IntCC::Equal, fun_val, exp_callee);
                    builder.ins().brif(same_callee, check_ep_blk, &[], miss_blk, &[]);

                    builder.switch_to_block(check_ep_blk);
                    let cur_ep =
                        builder
                            .ins()
                            .load(types::I64, MemFlags::trusted(), epoch_ptr_val, 0);
                    let exp_ep = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_EXPECTED_EPOCH,
                    );
                    let dbg = builder.ins().load(types::I8, MemFlags::trusted(), debug_ptr_val, 0);
                    let same_ep = builder.ins().icmp(IntCC::Equal, cur_ep, exp_ep);
                    let no_dbg = builder.ins().icmp_imm(IntCC::Equal, dbg, 0);
                    let ep_ok = builder.ins().band(same_ep, no_dbg);
                    builder.ins().brif(ep_ok, hit_blk, &[], miss_blk, &[]);

                    builder.switch_to_block(hit_blk);
                    let kind =
                        builder
                            .ins()
                            .load(types::I8, MemFlags::trusted(), ic_ptr, IC_OFF_KIND);
                    let non_empty =
                        builder
                            .ins()
                            .icmp_imm(IntCC::NotEqual, kind, IC_KIND_EMPTY as i64);
                    let kind_ok_blk = builder.create_block();
                    builder.ins().brif(non_empty, kind_ok_blk, &[], miss_blk, &[]);

                    builder.switch_to_block(kind_ok_blk);
                    let native_kind_blk = builder.create_block();
                    let generic = builder.ins().icmp_imm(IntCC::Equal, kind, IC_KIND_GENERIC as i64);
                    builder.ins().brif(generic, leaf_deopt_blk, &[], native_kind_blk, &[]);
                    builder.switch_to_block(native_kind_blk);
                    if call_nargs == 2 {
                        let check_fixnums_blk = builder.create_block();
                        let closure_kind_blk = builder.create_block();
                        let bitwise_blk = builder.create_block();
                        let is_bitwise = builder.ins().icmp_imm(
                            IntCC::UnsignedGreaterThanOrEqual,
                            kind,
                            IC_KIND_FIXNUM_AND as i64,
                        );
                        let within_bitwise_range = builder.ins().icmp_imm(
                            IntCC::UnsignedLessThanOrEqual,
                            kind,
                            IC_KIND_FIXNUM_XOR as i64,
                        );
                        let is_bitwise = builder.ins().band(is_bitwise, within_bitwise_range);
                        builder.ins().brif(is_bitwise, check_fixnums_blk, &[], closure_kind_blk, &[]);

                        builder.switch_to_block(check_fixnums_blk);
                        let [lhs, rhs, ..] = arg_vals;
                        let lhs_tag = builder.ins().bxor_imm(lhs, FIXNUM_TAG);
                        let rhs_tag = builder.ins().bxor_imm(rhs, FIXNUM_TAG);
                        let either_wrong = builder.ins().bor(lhs_tag, rhs_tag);
                        let wrong_tag = builder.ins().band_imm(either_wrong, FIXNUM_MASK);
                        let both_fixnums = builder.ins().icmp_imm(IntCC::Equal, wrong_tag, 0);
                        builder.ins().brif(both_fixnums, bitwise_blk, &[], leaf_deopt_blk, &[]);

                        builder.switch_to_block(bitwise_blk);
                        // The payload starts above FIXNUM_MASK. AND and OR preserve the tag.
                        let and = builder.ins().band(lhs, rhs);
                        let or = builder.ins().bor(lhs, rhs);
                        let xor = builder.ins().bxor(lhs, rhs);
                        let xor = builder.ins().bor_imm(xor, FIXNUM_TAG);
                        let is_and = builder.ins().icmp_imm(IntCC::Equal, kind, IC_KIND_FIXNUM_AND as i64);
                        let is_or = builder.ins().icmp_imm(IntCC::Equal, kind, IC_KIND_FIXNUM_OR as i64);
                        let or_xor = builder.ins().select(is_or, or, xor);
                        let result = builder.ins().select(is_and, and, or_xor);
                        builder.ins().jump(merge_blk, &[result.into()]);
                        builder.switch_to_block(closure_kind_blk);
                    }
                    let is_dyn =
                        builder
                            .ins()
                            .icmp_imm(IntCC::Equal, kind, IC_KIND_DYN_LEAF as i64);
                    let check_lex_leaf_kind_blk = builder.create_block();
                    builder
                        .ins()
                        .brif(is_dyn, check_dyn_blk, &[], check_lex_leaf_kind_blk, &[]);

                    builder.switch_to_block(check_lex_leaf_kind_blk);
                    let is_lex_leaf = builder.ins().icmp_imm(
                        IntCC::Equal,
                        kind,
                        IC_KIND_LEX_LEAF as i64,
                    );
                    builder
                        .ins()
                        .brif(is_lex_leaf, check_tiny_blk, &[], ic_full_blk, &[]);

                    builder.switch_to_block(check_dyn_blk);
                    let dyn_sym = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_DYN_ARG_SYM,
                    );
                    let d_ptr = builder.ins().iadd(lispsym_base_val, dyn_sym);
                    let d_bits = builder.ins().load(
                        types::I32,
                        MemFlags::trusted(),
                        d_ptr,
                        SYM_OFF_BITS,
                    );
                    let d_bits64 = builder.ins().uextend(types::I64, d_bits);
                    let d_mask = builder
                        .ins()
                        .band_imm(d_bits64, SYM_REDIRECT_AND_TRAP_MASK_I64);
                    let d_ok = builder.ins().icmp_imm(IntCC::Equal, d_mask, 0);
                    let dyn_arglist_blk = builder.create_block();
                    let dyn_arglist_cons_blk = builder.create_block();
                    let dyn_sym_slot_blk = builder.create_block();
                    let dyn_sym_slot_load_blk = builder.create_block();
                    builder
                        .ins()
                        .brif(d_ok, dyn_arglist_blk, &[], leaf_deopt_blk, &[]);

                    // Re-verify live `(aref target_closure 0)` is `(dyn_arg_sym)` in case user mutated arglist.
                    builder.switch_to_block(dyn_arglist_blk);
                    let tc = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_TARGET_CLOSURE,
                    );
                    let tc_ptr = builder.ins().iadd_imm(tc, -VECTORLIKE_TAG);
                    let arglist = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        tc_ptr,
                        VEC_OFF_CONTENTS,
                    );
                    let al_tag = builder.ins().band_imm(arglist, TAG_MASK);
                    let al_is_cons = builder.ins().icmp_imm(IntCC::Equal, al_tag, CONS_TAG);
                    builder
                        .ins()
                        .brif(al_is_cons, dyn_arglist_cons_blk, &[], leaf_deopt_blk, &[]);

                    builder.switch_to_block(dyn_arglist_cons_blk);
                    let cons_ptr = builder.ins().iadd_imm(arglist, -CONS_TAG);
                    let al_car = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        cons_ptr,
                        CONS_OFF_CAR,
                    );
                    let al_cdr = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        cons_ptr,
                        CONS_OFF_CDR,
                    );
                    let car_ok = builder.ins().icmp(IntCC::Equal, al_car, dyn_sym);
                    let cdr_ok = builder.ins().icmp_imm(IntCC::Equal, al_cdr, 0);
                    let pair_ok = builder.ins().band(car_ok, cdr_ok);
                    builder
                        .ins()
                        .brif(pair_ok, dyn_sym_slot_blk, &[], leaf_deopt_blk, &[]);

                    // Re-verify constant slot holding `VarRef`'s symbol matches `dyn_sym` if mutated in-place.
                    builder.switch_to_block(dyn_sym_slot_blk);
                    let sym_slot_ptr = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_DYN_SYM_SLOT_PTR,
                    );
                    let has_sym_slot = builder.ins().icmp_imm(IntCC::NotEqual, sym_slot_ptr, 0);
                    builder
                        .ins()
                        .brif(has_sym_slot, dyn_sym_slot_load_blk, &[], check_tiny_blk, &[]);

                    builder.switch_to_block(dyn_sym_slot_load_blk);
                    let slot_sym =
                        builder
                            .ins()
                            .load(types::I64, MemFlags::trusted(), sym_slot_ptr, 0);
                    let slot_sym_ok = builder.ins().icmp(IntCC::Equal, slot_sym, dyn_sym);
                    builder
                        .ins()
                        .brif(slot_sym_ok, check_tiny_blk, &[], leaf_deopt_blk, &[]);

                    builder.switch_to_block(check_tiny_blk);
                    if call_nargs == 1 {
                        let a0 = arg_vals[0];
                        let shape = builder.ins().load(
                            types::I8,
                            MemFlags::trusted(),
                            ic_ptr,
                            IC_OFF_LEAF_SHAPE,
                        );
                        let is_add_slot = builder.ins().icmp_imm(
                            IntCC::Equal,
                            shape,
                            TINY_LEAF_ADD_CONST_SLOT as i64,
                        );
                        let tiny_add_slot_blk = builder.create_block();
                        let not_add_slot_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(is_add_slot, tiny_add_slot_blk, &[], not_add_slot_blk, &[]);

                        builder.switch_to_block(tiny_add_slot_blk);
                        let add_ptr = builder.ins().load(
                            types::I64,
                            MemFlags::trusted(),
                            ic_ptr,
                            IC_OFF_LEAF_PARAM,
                        );
                        let c_add = builder.ins().load(types::I64, MemFlags::trusted(), add_ptr, 0);
                        let a0_x = builder.ins().bxor_imm(a0, FIXNUM_TAG);
                        let ca_x = builder.ins().bxor_imm(c_add, FIXNUM_TAG);
                        let comb_a = builder.ins().bor(a0_x, ca_x);
                        let bad_a = builder.ins().band_imm(comb_a, FIXNUM_MASK);
                        let both_fix_a = builder.ins().icmp_imm(IntCC::Equal, bad_a, 0);
                        let tiny_add_do_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(both_fix_a, tiny_add_do_blk, &[], leaf_deopt_blk, &[]);
                        builder.switch_to_block(tiny_add_do_blk);
                        let c_add_shift = builder.ins().iadd_imm(c_add, -FIXNUM_TAG);
                        let (sum_slot, ovf_slot) = builder.ins().sadd_overflow(a0, c_add_shift);
                        builder
                            .ins()
                            .brif(ovf_slot, leaf_deopt_blk, &[], merge_blk, &[sum_slot.into()]);

                        builder.switch_to_block(not_add_slot_blk);
                        let is_id = builder.ins().icmp_imm(
                            IntCC::Equal,
                            shape,
                            TINY_LEAF_IDENTITY as i64,
                        );
                        let not_id_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(is_id, merge_blk, &[a0.into()], not_id_blk, &[]);

                        builder.switch_to_block(not_id_blk);
                        let is_mul_slot = builder.ins().icmp_imm(
                            IntCC::Equal,
                            shape,
                            TINY_LEAF_MUL_CONST_SLOT as i64,
                        );
                        let tiny_mul_blk = builder.create_block();
                        let not_mul_slot_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(is_mul_slot, tiny_mul_blk, &[], not_mul_slot_blk, &[]);

                        builder.switch_to_block(tiny_mul_blk);
                        let mul_ptr = builder.ins().load(
                            types::I64,
                            MemFlags::trusted(),
                            ic_ptr,
                            IC_OFF_LEAF_PARAM,
                        );
                        let c_mul = builder.ins().load(types::I64, MemFlags::trusted(), mul_ptr, 0);
                        let m_a0_x = builder.ins().bxor_imm(a0, FIXNUM_TAG);
                        let m_cm_x = builder.ins().bxor_imm(c_mul, FIXNUM_TAG);
                        let m_comb = builder.ins().bor(m_a0_x, m_cm_x);
                        let m_bad = builder.ins().band_imm(m_comb, FIXNUM_MASK);
                        let m_both_fix = builder.ins().icmp_imm(IntCC::Equal, m_bad, 0);
                        let tiny_mul_do_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(m_both_fix, tiny_mul_do_blk, &[], leaf_deopt_blk, &[]);
                        builder.switch_to_block(tiny_mul_do_blk);
                        let r0 = builder.ins().sshr_imm(a0, 2);
                        let rk = builder.ins().sshr_imm(c_mul, 2);
                        let (prod, movf) = builder.ins().smul_overflow(r0, rk);
                        let mul_fit_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(movf, leaf_deopt_blk, &[], mul_fit_blk, &[]);
                        builder.switch_to_block(mul_fit_blk);
                        let msh = builder.ins().ishl_imm(prod, 2);
                        let mrt = builder.ins().sshr_imm(msh, 2);
                        let mfit = builder.ins().icmp(IntCC::Equal, mrt, prod);
                        let mul_ok_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(mfit, mul_ok_blk, &[], leaf_deopt_blk, &[]);
                        builder.switch_to_block(mul_ok_blk);
                        let mtagged = builder.ins().bor_imm(msh, FIXNUM_TAG);
                        builder.ins().jump(merge_blk, &[mtagged.into()]);

                        builder.switch_to_block(not_mul_slot_blk);
                        let is_sub_slot = builder.ins().icmp_imm(
                            IntCC::Equal,
                            shape,
                            TINY_LEAF_SUB_CONST_SLOT as i64,
                        );
                        let tiny_sub_slot_blk = builder.create_block();
                        let not_sub_slot_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(is_sub_slot, tiny_sub_slot_blk, &[], not_sub_slot_blk, &[]);

                        builder.switch_to_block(tiny_sub_slot_blk);
                        let sub_ptr = builder.ins().load(
                            types::I64,
                            MemFlags::trusted(),
                            ic_ptr,
                            IC_OFF_LEAF_PARAM,
                        );
                        let c_sub = builder.ins().load(types::I64, MemFlags::trusted(), sub_ptr, 0);
                        let s_a0_x = builder.ins().bxor_imm(a0, FIXNUM_TAG);
                        let s_cs_x = builder.ins().bxor_imm(c_sub, FIXNUM_TAG);
                        let s_comb = builder.ins().bor(s_a0_x, s_cs_x);
                        let s_bad = builder.ins().band_imm(s_comb, FIXNUM_MASK);
                        let s_both_fix = builder.ins().icmp_imm(IntCC::Equal, s_bad, 0);
                        let tiny_sub_do_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(s_both_fix, tiny_sub_do_blk, &[], leaf_deopt_blk, &[]);
                        builder.switch_to_block(tiny_sub_do_blk);
                        let c_sub_shift = builder.ins().iadd_imm(c_sub, -FIXNUM_TAG);
                        let (diff_slot, ovf_sub) = builder.ins().ssub_overflow(a0, c_sub_shift);
                        builder
                            .ins()
                            .brif(ovf_sub, leaf_deopt_blk, &[], merge_blk, &[diff_slot.into()]);

                        builder.switch_to_block(not_sub_slot_blk);
                        let is_add_imm = builder.ins().icmp_imm(
                            IntCC::Equal,
                            shape,
                            TINY_LEAF_ADD_IMM as i64,
                        );
                        let tiny_add_imm_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(is_add_imm, tiny_add_imm_blk, &[], check_leaf_blk, &[]);

                        builder.switch_to_block(tiny_add_imm_blk);
                        let imm_tag = builder.ins().band_imm(a0, FIXNUM_MASK);
                        let imm_fix = builder.ins().icmp_imm(IntCC::Equal, imm_tag, FIXNUM_TAG);
                        let tiny_add_imm_do_blk = builder.create_block();
                        builder
                            .ins()
                            .brif(imm_fix, tiny_add_imm_do_blk, &[], leaf_deopt_blk, &[]);
                        builder.switch_to_block(tiny_add_imm_do_blk);
                        let imm_v = builder.ins().load(
                            types::I64,
                            MemFlags::trusted(),
                            ic_ptr,
                            IC_OFF_LEAF_PARAM,
                        );
                        let (sum_imm, ovf_imm) = builder.ins().sadd_overflow(a0, imm_v);
                        builder
                            .ins()
                            .brif(ovf_imm, leaf_deopt_blk, &[], merge_blk, &[sum_imm.into()]);
                    } else {
                        builder.ins().jump(check_leaf_blk, &[]);
                    }

                    builder.switch_to_block(check_leaf_blk);
                    let leaf_ptr = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_LEAF_ENTRY,
                    );
                    let has_leaf = builder.ins().icmp_imm(IntCC::NotEqual, leaf_ptr, 0);
                    builder
                        .ins()
                        .brif(has_leaf, run_leaf_blk, &[], ic_full_blk, &[]);

                    builder.switch_to_block(run_leaf_blk);
                    let zero8 = builder.ins().iconst(types::I8, 0);
                    builder.ins().stack_store(zero8, leaf_fb_slot, 0);
                    let fb_addr = builder.ins().stack_addr(types::I64, leaf_fb_slot, 0);
                    let target_vp = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_TARGET_VECTORP,
                    );
                    let c_leaf = builder.ins().call_indirect(
                        sig_leaf,
                        leaf_ptr,
                        &[
                            arg_vals[0],
                            arg_vals[1],
                            arg_vals[2],
                            arg_vals[3],
                            fb_addr,
                            qt_val,
                            target_vp,
                        ],
                    );
                    let l_res = builder.inst_results(c_leaf)[0];
                    let fb_v = builder.ins().stack_load(types::I8, leaf_fb_slot, 0);
                    let fb_zero = builder.ins().icmp_imm(IntCC::Equal, fb_v, 0);
                    builder
                        .ins()
                        .brif(fb_zero, merge_blk, &[l_res.into()], leaf_deopt_blk, &[]);

                    builder.switch_to_block(ic_full_blk);
                    spill_live_branch(pre_call_depth, dirty_slots, &mut builder);
                    store_call_scratch(&mut builder);
                    let scratch_full = builder.ins().stack_addr(types::I64, call_scratch, 0);
                    let fptr_full = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        helpers_val,
                        H_CALL_IC_FULL,
                    );
                    let counter = builder.use_var(quit_counter);
                    builder.ins().store(MemFlags::trusted(), counter, ctx_val, CTX_OFF_QUIT_COUNTER);
                    let c_full = builder.ins().call_indirect(
                        sig_ctx_4,
                        fptr_full,
                        &[ctx_val, ic_idx_v, scratch_full, nargs_v],
                    );
                    let r_full = builder.inst_results(c_full)[0];
                    let cont_full = builder.create_block();
                    check_unwind_or_deopt(&mut builder, cont_full, insn.next_pc, depth, Some(r_full), true);
                    builder.ins().jump(merge_blk, &[r_full.into()]);

                    builder.switch_to_block(miss_blk);
                    spill_live_branch(pre_call_depth, dirty_slots, &mut builder);
                    store_call_scratch(&mut builder);
                    let scratch_miss = builder.ins().stack_addr(types::I64, call_scratch, 0);
                    let fptr_miss = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        helpers_val,
                        H_CALL_IC_MISS,
                    );
                    let c_miss = builder.ins().call_indirect(
                        sig_ctx_4,
                        fptr_miss,
                        &[ctx_val, ic_idx_v, scratch_miss, nargs_v],
                    );
                    let r_miss = builder.inst_results(c_miss)[0];
                    let cont_miss = builder.create_block();
                    check_unwind_or_deopt(&mut builder, cont_miss, insn.next_pc, depth, Some(r_miss), true);
                    builder.ins().jump(merge_blk, &[r_miss.into()]);

                    builder.switch_to_block(leaf_deopt_blk);
                    spill_live_branch(pre_call_depth, dirty_slots, &mut builder);
                    store_call_scratch(&mut builder);
                    let scratch_deopt = builder.ins().stack_addr(types::I64, call_scratch, 0);
                    let fptr_slow = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        helpers_val,
                        H_CALL_N,
                    );
                    let c_slow = builder.ins().call_indirect(
                        sig_ctx_3,
                        fptr_slow,
                        &[ctx_val, scratch_deopt, nargs_v],
                    );
                    let r_slow = builder.inst_results(c_slow)[0];
                    let cont_deopt = builder.create_block();
                    check_unwind_or_deopt(&mut builder, cont_deopt, insn.next_pc, depth, Some(r_slow), true);
                    builder.ins().jump(merge_blk, &[r_slow.into()]);

                    builder.switch_to_block(merge_blk);
                    builder.block_params(merge_blk)[0]
                } else if ic_mode == CallIcMode::Compact && call_nargs <= 8 {
                    let ic_idx = next_ic_idx;
                    next_ic_idx += 1;
                    let ic_byte_off = (ic_idx as i64) * i64::from(IC_SIZE);
                    let ic_ptr = builder.ins().iadd_imm(call_ics_val, ic_byte_off);
                    let ic_idx_v = builder.ins().iconst(types::I64, ic_idx as i64);

                    spill_live_uncond(pre_call_depth, &mut dirty_slots, &mut builder);
                    store_call_scratch(&mut builder);
                    let scratch_addr = builder.ins().stack_addr(types::I64, call_scratch, 0);

                    let check_callee_blk = builder.create_block();
                    let check_ep_blk = builder.create_block();
                    let hit_blk = builder.create_block();
                    let kind_fast_blk = builder.create_block();
                    let full_blk = builder.create_block();
                    let miss_blk = builder.create_block();
                    let slow_blk = builder.create_block();
                    let merge_blk = builder.create_block();
                    builder.append_block_param(merge_blk, types::I64);
                    builder.set_cold_block(miss_blk);

                    let kind_pre =
                        builder
                            .ins()
                            .load(types::I8, MemFlags::trusted(), ic_ptr, IC_OFF_KIND);
                    let is_megamorphic = builder.ins().icmp_imm(
                        IntCC::Equal,
                        kind_pre,
                        IC_KIND_MEGAMORPHIC as i64,
                    );
                    builder.ins().brif(is_megamorphic, slow_blk, &[], check_callee_blk, &[]);

                    builder.switch_to_block(check_callee_blk);
                    let exp_callee = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_EXPECTED_CALLEE,
                    );
                    let same_callee = builder.ins().icmp(IntCC::Equal, fun_val, exp_callee);
                    builder.ins().brif(same_callee, check_ep_blk, &[], miss_blk, &[]);

                    builder.switch_to_block(check_ep_blk);
                    let cur_ep =
                        builder
                            .ins()
                            .load(types::I64, MemFlags::trusted(), epoch_ptr_val, 0);
                    let exp_ep = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        ic_ptr,
                        IC_OFF_EXPECTED_EPOCH,
                    );
                    let dbg = builder.ins().load(types::I8, MemFlags::trusted(), debug_ptr_val, 0);
                    let same_ep = builder.ins().icmp(IntCC::Equal, cur_ep, exp_ep);
                    let no_dbg = builder.ins().icmp_imm(IntCC::Equal, dbg, 0);
                    let ep_ok = builder.ins().band(same_ep, no_dbg);
                    builder.ins().brif(ep_ok, hit_blk, &[], miss_blk, &[]);

                    builder.switch_to_block(hit_blk);
                    let kind =
                        builder
                            .ins()
                            .load(types::I8, MemFlags::trusted(), ic_ptr, IC_OFF_KIND);
                    let is_empty = builder.ins().icmp_imm(IntCC::Equal, kind, IC_KIND_EMPTY as i64);
                    builder.ins().brif(is_empty, miss_blk, &[], kind_fast_blk, &[]);

                    builder.switch_to_block(kind_fast_blk);
                    let is_generic = builder.ins().icmp_imm(IntCC::Equal, kind, IC_KIND_GENERIC as i64);
                    builder.ins().brif(is_generic, slow_blk, &[], full_blk, &[]);

                    builder.switch_to_block(full_blk);
                    let fptr_full = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        helpers_val,
                        H_CALL_IC_FULL,
                    );
                    let counter = builder.use_var(quit_counter);
                    builder.ins().store(MemFlags::trusted(), counter, ctx_val, CTX_OFF_QUIT_COUNTER);
                    let c_full = builder.ins().call_indirect(
                        sig_ctx_4,
                        fptr_full,
                        &[ctx_val, ic_idx_v, scratch_addr, nargs_v],
                    );
                    let r_full = builder.inst_results(c_full)[0];
                    builder.ins().jump(merge_blk, &[r_full.into()]);

                    builder.switch_to_block(miss_blk);
                    let fptr_miss = builder.ins().load(
                        types::I64,
                        MemFlags::trusted(),
                        helpers_val,
                        H_CALL_IC_MISS,
                    );
                    let c_miss = builder.ins().call_indirect(
                        sig_ctx_4,
                        fptr_miss,
                        &[ctx_val, ic_idx_v, scratch_addr, nargs_v],
                    );
                    let r_miss = builder.inst_results(c_miss)[0];
                    builder.ins().jump(merge_blk, &[r_miss.into()]);

                    builder.switch_to_block(slow_blk);
                    let fptr_slow =
                        builder
                            .ins()
                            .load(types::I64, MemFlags::trusted(), helpers_val, H_CALL_N);
                    let c_slow = builder.ins().call_indirect(
                        sig_ctx_3,
                        fptr_slow,
                        &[ctx_val, scratch_addr, nargs_v],
                    );
                    let r_slow = builder.inst_results(c_slow)[0];
                    builder.ins().jump(merge_blk, &[r_slow.into()]);

                    builder.switch_to_block(merge_blk);
                    let merged_r = builder.block_params(merge_blk)[0];
                    let cont = builder.create_block();
                    check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(merged_r), true);
                    merged_r
                } else {
                    spill_live_uncond(pre_call_depth, &mut dirty_slots, &mut builder);
                    store_call_scratch(&mut builder);
                    let scratch_addr = builder.ins().stack_addr(types::I64, call_scratch, 0);
                    let fptr =
                        builder
                            .ins()
                            .load(types::I64, MemFlags::trusted(), helpers_val, H_CALL_N);
                    let call = builder.ins().call_indirect(
                        sig_ctx_3,
                        fptr,
                        &[ctx_val, scratch_addr, nargs_v],
                    );
                    let slow_r = builder.inst_results(call)[0];
                    let cont = builder.create_block();
                    check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(slow_r), true);
                    slow_r
                };

                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Add1 | BcOp::Sub1 | BcOp::Negate => {
                let pre_pop_depth = depth;
                let x = pop(&mut depth, &mut builder);
                let fast_blk = builder.create_block();
                let slow_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(slow_blk);

                let tag = builder.ins().band_imm(x, FIXNUM_MASK);
                let is_fix = builder.ins().icmp_imm(IntCC::Equal, tag, FIXNUM_TAG);
                builder.ins().brif(is_fix, fast_blk, &[], slow_blk, &[]);

                builder.switch_to_block(fast_blk);
                let (tagged, overflow) = match insn.op {
                    BcOp::Add1 | BcOp::Sub1 => {
                        let step = if matches!(insn.op, BcOp::Add1) { 4 } else { -4 };
                        let step = builder.ins().iconst(types::I64, step);
                        builder.ins().sadd_overflow(x, step)
                    }
                    _ => {
                        let tags = builder.ins().iconst(types::I64, FIXNUM_TAG * 2);
                        builder.ins().ssub_overflow(tags, x)
                    }
                };
                builder.ins().brif(overflow, slow_blk, &[], merge_blk, &[tagged.into()]);

                builder.switch_to_block(slow_blk);
                spill_live_branch(pre_pop_depth, dirty_slots, &mut builder);
                let op_code = match insn.op {
                    BcOp::Add1 => UNARY_OP_ADD1,
                    BcOp::Sub1 => UNARY_OP_SUB1,
                    _ => UNARY_OP_NEGATE,
                };
                let op_v = builder.ins().iconst(types::I64, op_code as i64);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_ARITH_UN);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, op_v, x]);
                let slow_res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(slow_res), true);
                builder.ins().jump(merge_blk, &[slow_res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Plus | BcOp::Diff | BcOp::Mult | BcOp::Max | BcOp::Min => {
                let pre_pop_depth = depth;
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let fast_blk = builder.create_block();
                let slow_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(slow_blk);

                let t1 = builder.ins().band_imm(lhs, FIXNUM_MASK);
                let t2 = builder.ins().band_imm(rhs, FIXNUM_MASK);
                let c1 = builder.ins().icmp_imm(IntCC::Equal, t1, FIXNUM_TAG);
                let c2 = builder.ins().icmp_imm(IntCC::Equal, t2, FIXNUM_TAG);
                let both = builder.ins().band(c1, c2);
                builder.ins().brif(both, fast_blk, &[], slow_blk, &[]);

                builder.switch_to_block(fast_blk);
                match insn.op {
                    BcOp::Max => {
                        let use_lhs = builder.ins().icmp(IntCC::SignedGreaterThan, lhs, rhs);
                        let picked = builder.ins().select(use_lhs, lhs, rhs);
                        builder.ins().jump(merge_blk, &[picked.into()]);
                    }
                    BcOp::Min => {
                        let use_lhs = builder.ins().icmp(IntCC::SignedLessThan, lhs, rhs);
                        let picked = builder.ins().select(use_lhs, lhs, rhs);
                        builder.ins().jump(merge_blk, &[picked.into()]);
                    }
                    BcOp::Plus | BcOp::Diff => {
                        // Clearing just the right tag leaves a scaled integer. Signed
                        // machine overflow then detects exactly the fixnum range limit.
                        let scaled_rhs = builder.ins().bxor_imm(rhs, FIXNUM_TAG);
                        let (tagged, overflow) = if matches!(insn.op, BcOp::Plus) {
                            builder.ins().sadd_overflow(lhs, scaled_rhs)
                        } else {
                            builder.ins().ssub_overflow(lhs, scaled_rhs)
                        };
                        builder.ins().brif(overflow, slow_blk, &[], merge_blk, &[tagged.into()]);
                    }
                    BcOp::Mult => {
                        let r1 = builder.ins().sshr_imm(lhs, 2);
                        let r2 = builder.ins().sshr_imm(rhs, 2);
                        let (prod, overflow) = builder.ins().smul_overflow(r1, r2);
                        let mul_ok_blk = builder.create_block();
                        builder.ins().brif(overflow, slow_blk, &[], mul_ok_blk, &[]);
                        builder.switch_to_block(mul_ok_blk);
                        let shifted = builder.ins().ishl_imm(prod, 2);
                        let roundtrip = builder.ins().sshr_imm(shifted, 2);
                        let ok = builder.ins().icmp(IntCC::Equal, roundtrip, prod);
                        let tagged = builder.ins().bor_imm(shifted, FIXNUM_TAG);
                        builder.ins().brif(ok, merge_blk, &[tagged.into()], slow_blk, &[]);
                    }
                    _ => unreachable!(),
                }

                builder.switch_to_block(slow_blk);
                spill_live_branch(pre_pop_depth, dirty_slots, &mut builder);
                let op_code = match insn.op {
                    BcOp::Plus => ARITH_OP_PLUS,
                    BcOp::Diff => ARITH_OP_DIFF,
                    BcOp::Mult => ARITH_OP_MULT,
                    BcOp::Max => ARITH_OP_MAX,
                    _ => ARITH_OP_MIN,
                };
                let op_v = builder.ins().iconst(types::I64, op_code as i64);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_ARITH_BIN);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_4, fptr, &[ctx_val, op_v, lhs, rhs]);
                let slow_res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(slow_res), true);
                builder.ins().jump(merge_blk, &[slow_res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Quo | BcOp::Rem => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let op_code = if matches!(insn.op, BcOp::Quo) {
                    ARITH_OP_QUO
                } else {
                    ARITH_OP_REM
                };
                let op_v = builder.ins().iconst(types::I64, op_code as i64);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_ARITH_BIN);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_4, fptr, &[ctx_val, op_v, lhs, rhs]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Eqlsign | BcOp::Lss | BcOp::Gtr | BcOp::Leq | BcOp::Geq => {
                let pre_pop_depth = depth;
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let fast_blk = builder.create_block();
                let slow_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(slow_blk);

                let t1 = builder.ins().band_imm(lhs, FIXNUM_MASK);
                let t2 = builder.ins().band_imm(rhs, FIXNUM_MASK);
                let c1 = builder.ins().icmp_imm(IntCC::Equal, t1, FIXNUM_TAG);
                let c2 = builder.ins().icmp_imm(IntCC::Equal, t2, FIXNUM_TAG);
                let both = builder.ins().band(c1, c2);
                builder.ins().brif(both, fast_blk, &[], slow_blk, &[]);

                builder.switch_to_block(fast_blk);
                let cc = match insn.op {
                    BcOp::Eqlsign => IntCC::Equal,
                    BcOp::Lss => IntCC::SignedLessThan,
                    BcOp::Gtr => IntCC::SignedGreaterThan,
                    BcOp::Leq => IntCC::SignedLessThanOrEqual,
                    _ => IntCC::SignedGreaterThanOrEqual,
                };
                // Tagged fixnums preserve signed order without untagging since `FIXNUM_TAG == 2`
                // on both operands (`(a << 2) + 2 < (b << 2) + 2` <=> `a < b`).
                let cond = builder.ins().icmp(cc, lhs, rhs);
                let fast_res = builder.ins().select(cond, qt_val, nil_val);
                builder.ins().jump(merge_blk, &[fast_res.into()]);

                builder.switch_to_block(slow_blk);
                spill_live_branch(pre_pop_depth, dirty_slots, &mut builder);
                let op_code = match insn.op {
                    BcOp::Eqlsign => CMP_OP_EQ_NUM,
                    BcOp::Lss => CMP_OP_LT,
                    BcOp::Gtr => CMP_OP_GT,
                    BcOp::Leq => CMP_OP_LE,
                    _ => CMP_OP_GE,
                };
                let op_v = builder.ins().iconst(types::I64, op_code as i64);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_CMP_SLOW);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_4, fptr, &[ctx_val, op_v, lhs, rhs]);
                let slow_res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(slow_res), true);
                builder.ins().jump(merge_blk, &[slow_res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Not => {
                let x = pop(&mut depth, &mut builder);
                let is_nil = builder.ins().icmp_imm(IntCC::Equal, x, 0);
                let res = builder.ins().select(is_nil, qt_val, nil_val);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Symbolp => {
                let x = pop(&mut depth, &mut builder);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let is_bare_sym = builder.ins().icmp_imm(IntCC::Equal, tag, 0);
                let is_vec = builder.ins().icmp_imm(IntCC::Equal, tag, VECTORLIKE_TAG);
                let sym_blk = builder.create_block();
                let non_bare_blk = builder.create_block();
                let vec_blk = builder.create_block();
                let not_sym_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(vec_blk);

                builder.ins().brif(is_bare_sym, sym_blk, &[], non_bare_blk, &[]);
                builder.switch_to_block(sym_blk);
                builder.ins().jump(merge_blk, &[qt_val.into()]);

                builder.switch_to_block(non_bare_blk);
                builder.ins().brif(is_vec, vec_blk, &[], not_sym_blk, &[]);

                builder.switch_to_block(vec_blk);
                let fptr = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    helpers_val,
                    H_SYMBOLP_SLOW,
                );
                let c = builder.ins().call_indirect(sig_ctx_2, fptr, &[ctx_val, x]);
                let vec_res = builder.inst_results(c)[0];
                builder.ins().jump(merge_blk, &[vec_res.into()]);

                builder.switch_to_block(not_sym_blk);
                builder.ins().jump(merge_blk, &[nil_val.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Consp => {
                let x = pop(&mut depth, &mut builder);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let cond = builder.ins().icmp_imm(IntCC::Equal, tag, CONS_TAG);
                let res = builder.ins().select(cond, qt_val, nil_val);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Stringp => {
                let x = pop(&mut depth, &mut builder);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let cond = builder.ins().icmp_imm(IntCC::Equal, tag, STRING_TAG);
                let res = builder.ins().select(cond, qt_val, nil_val);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Listp => {
                let x = pop(&mut depth, &mut builder);
                let is_nil = builder.ins().icmp_imm(IntCC::Equal, x, 0);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let is_cons = builder.ins().icmp_imm(IntCC::Equal, tag, CONS_TAG);
                let cond = builder.ins().bor(is_nil, is_cons);
                let res = builder.ins().select(cond, qt_val, nil_val);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Eq => {
                let pre_pop_depth = depth;
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let same_blk = builder.create_block();
                let diff_blk = builder.create_block();
                let check_vec_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(check_vec_blk);

                let fast_eq = builder.ins().icmp(IntCC::Equal, lhs, rhs);
                builder.ins().brif(fast_eq, same_blk, &[], diff_blk, &[]);
                builder.switch_to_block(same_blk);
                builder.ins().jump(merge_blk, &[qt_val.into()]);

                builder.switch_to_block(diff_blk);
                let t1 = builder.ins().band_imm(lhs, TAG_MASK);
                let t2 = builder.ins().band_imm(rhs, TAG_MASK);
                let v1 = builder.ins().icmp_imm(IntCC::Equal, t1, VECTORLIKE_TAG);
                let v2 = builder.ins().icmp_imm(IntCC::Equal, t2, VECTORLIKE_TAG);
                let maybe_sympos = builder.ins().bor(v1, v2);
                let not_sympos_blk = builder.create_block();
                builder.ins().brif(maybe_sympos, check_vec_blk, &[], not_sympos_blk, &[]);

                builder.switch_to_block(not_sympos_blk);
                builder.ins().jump(merge_blk, &[nil_val.into()]);

                builder.switch_to_block(check_vec_blk);
                spill_live_branch(pre_pop_depth, dirty_slots, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_EQ_SLOW);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, lhs, rhs]);
                let slow_res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(slow_res), true);
                builder.ins().jump(merge_blk, &[slow_res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Equal => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let rhs = pop(&mut depth, &mut builder);
                let lhs = pop(&mut depth, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_EQUAL);
                let call = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, lhs, rhs]);
                let res = builder.inst_results(call)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Car | BcOp::Cdr => {
                let pre_pop_depth = depth;
                let x = pop(&mut depth, &mut builder);
                let is_cons_blk = builder.create_block();
                let not_cons_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(not_cons_blk);

                let tag = builder.ins().band_imm(x, TAG_MASK);
                let is_cons = builder.ins().icmp_imm(IntCC::Equal, tag, CONS_TAG);
                builder.ins().brif(is_cons, is_cons_blk, &[], not_cons_blk, &[]);

                builder.switch_to_block(is_cons_blk);
                let field_off = if matches!(insn.op, BcOp::Car) {
                    -(CONS_TAG as i32)
                } else {
                    8 - (CONS_TAG as i32)
                };
                let loaded = builder.ins().load(types::I64, MemFlags::trusted(), x, field_off);
                builder.ins().jump(merge_blk, &[loaded.into()]);

                builder.switch_to_block(not_cons_blk);
                let is_nil = builder.ins().icmp_imm(IntCC::Equal, x, 0);
                let is_nil_blk = builder.create_block();
                let err_blk = builder.create_block();
                builder.ins().brif(is_nil, is_nil_blk, &[], err_blk, &[]);
                builder.switch_to_block(is_nil_blk);
                builder.ins().jump(merge_blk, &[nil_val.into()]);

                builder.switch_to_block(err_blk);
                spill_live_branch(pre_pop_depth, dirty_slots, &mut builder);
                let hoff = if matches!(insn.op, BcOp::Car) {
                    H_CAR_SLOW
                } else {
                    H_CDR_SLOW
                };
                let fptr = builder.ins().load(types::I64, MemFlags::trusted(), helpers_val, hoff);
                let c = builder.ins().call_indirect(sig_ctx_2, fptr, &[ctx_val, x]);
                let slow_res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(slow_res), true);
                builder.ins().jump(merge_blk, &[slow_res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::CarSafe | BcOp::CdrSafe => {
                let x = pop(&mut depth, &mut builder);
                let is_cons_blk = builder.create_block();
                let nil_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);

                let tag = builder.ins().band_imm(x, TAG_MASK);
                let is_cons = builder.ins().icmp_imm(IntCC::Equal, tag, CONS_TAG);
                builder.ins().brif(is_cons, is_cons_blk, &[], nil_blk, &[]);

                builder.switch_to_block(is_cons_blk);
                let field_off = if matches!(insn.op, BcOp::CarSafe) {
                    -(CONS_TAG as i32)
                } else {
                    8 - (CONS_TAG as i32)
                };
                let loaded = builder.ins().load(types::I64, MemFlags::trusted(), x, field_off);
                builder.ins().jump(merge_blk, &[loaded.into()]);

                builder.switch_to_block(nil_blk);
                builder.ins().jump(merge_blk, &[nil_val.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Nreverse => {
                let x = pop(&mut depth, &mut builder);
                builder
                    .ins()
                    .store(MemFlags::trusted(), x, sp_slots_val, (depth * 8) as i32);
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let ptr = builder.ins().iadd_imm(sp_slots_val, (depth * 8) as i64);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_NREVERSE);
                let call = builder
                    .ins()
                    .call_indirect(sig_ctx_2, fptr, &[ctx_val, ptr]);
                let res = builder.inst_results(call)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Nconc => {
                let b = pop(&mut depth, &mut builder);
                let a = pop(&mut depth, &mut builder);
                builder
                    .ins()
                    .store(MemFlags::trusted(), a, sp_slots_val, (depth * 8) as i32);
                builder.ins().store(
                    MemFlags::trusted(),
                    b,
                    sp_slots_val,
                    ((depth + 1) * 8) as i32,
                );
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let ptr = builder.ins().iadd_imm(sp_slots_val, (depth * 8) as i64);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_NCONC);
                let call = builder
                    .ins()
                    .call_indirect(sig_ctx_2, fptr, &[ctx_val, ptr]);
                let res = builder.inst_results(call)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Integerp => {
                let x = pop(&mut depth, &mut builder);
                let fix_tag = builder.ins().band_imm(x, FIXNUM_MASK);
                let is_fix = builder.ins().icmp_imm(IntCC::Equal, fix_tag, FIXNUM_TAG);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let is_vec = builder.ins().icmp_imm(IntCC::Equal, tag, VECTORLIKE_TAG);
                let fix_blk = builder.create_block();
                let slow_blk = builder.create_block();
                let helper_blk = builder.create_block();
                let nil_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(slow_blk);

                builder.ins().brif(is_fix, fix_blk, &[], slow_blk, &[]);
                builder.switch_to_block(fix_blk);
                builder.ins().jump(merge_blk, &[qt_val.into()]);

                builder.switch_to_block(slow_blk);
                builder.ins().brif(is_vec, helper_blk, &[], nil_blk, &[]);
                builder.switch_to_block(nil_blk);
                builder.ins().jump(merge_blk, &[nil_val.into()]);

                // Bignums are vectorlike; keep the rare case exact.
                builder.switch_to_block(helper_blk);
                builder
                    .ins()
                    .store(MemFlags::trusted(), x, sp_slots_val, (depth * 8) as i32);
                spill_live_branch(depth, dirty_slots, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_INTEGERP);
                let call = builder
                    .ins()
                    .call_indirect(sig_ctx_2, fptr, &[ctx_val, x]);
                let res = builder.inst_results(call)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                builder.ins().jump(merge_blk, &[res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Numberp => {
                let x = pop(&mut depth, &mut builder);
                let fix_tag = builder.ins().band_imm(x, FIXNUM_MASK);
                let is_fix = builder.ins().icmp_imm(IntCC::Equal, fix_tag, FIXNUM_TAG);
                let tag = builder.ins().band_imm(x, TAG_MASK);
                let is_vec = builder.ins().icmp_imm(IntCC::Equal, tag, VECTORLIKE_TAG);
                let is_float = builder.ins().icmp_imm(IntCC::Equal, tag, 7);
                let slow_tag = builder.ins().bor(is_vec, is_float);
                let fix_blk = builder.create_block();
                let slow_blk = builder.create_block();
                let helper_blk = builder.create_block();
                let nil_blk = builder.create_block();
                let merge_blk = builder.create_block();
                builder.append_block_param(merge_blk, types::I64);
                builder.set_cold_block(slow_blk);

                builder.ins().brif(is_fix, fix_blk, &[], slow_blk, &[]);
                builder.switch_to_block(fix_blk);
                builder.ins().jump(merge_blk, &[qt_val.into()]);

                builder.switch_to_block(slow_blk);
                builder.ins().brif(slow_tag, helper_blk, &[], nil_blk, &[]);
                builder.switch_to_block(nil_blk);
                builder.ins().jump(merge_blk, &[nil_val.into()]);

                // Floats and bignums reach the helper; all other tags are nil.
                builder.switch_to_block(helper_blk);
                builder
                    .ins()
                    .store(MemFlags::trusted(), x, sp_slots_val, (depth * 8) as i32);
                spill_live_branch(depth, dirty_slots, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_NUMBERP);
                let call = builder
                    .ins()
                    .call_indirect(sig_ctx_2, fptr, &[ctx_val, x]);
                let res = builder.inst_results(call)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                builder.ins().jump(merge_blk, &[res.into()]);

                builder.switch_to_block(merge_blk);
                let final_v = builder.block_params(merge_blk)[0];
                push(&mut depth, &mut dirty_slots, &mut builder, final_v);
            }
            BcOp::Cons => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let cdr = pop(&mut depth, &mut builder);
                let car = pop(&mut depth, &mut builder);
                let fptr =
                    builder
                        .ins()
                        .load(types::I64, MemFlags::trusted(), helpers_val, H_CONS);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, car, cdr]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::ListN(n) | BcOp::ConcatN(n) | BcOp::InsertN(n) => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let base = depth - n;
                for i in 0..n {
                    let v = builder.use_var(stack_vars[base + i]);
                    builder.ins().stack_store(v, call_scratch, (i * 8) as i32);
                }
                depth = base;
                let hoff = match insn.op {
                    BcOp::ListN(_) => H_LIST_N,
                    BcOp::ConcatN(_) => H_CONCAT_N,
                    _ => H_INSERT_N,
                };
                let fptr = builder.ins().load(types::I64, MemFlags::trusted(), helpers_val, hoff);
                let ptr_v = builder.ins().stack_addr(types::I64, call_scratch, 0);
                let n_v = builder.ins().iconst(types::I64, n as i64);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, ptr_v, n_v]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Length | BcOp::SymbolValue | BcOp::SymbolFunction => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let x = pop(&mut depth, &mut builder);
                let hoff = match insn.op {
                    BcOp::Length => H_LENGTH,
                    BcOp::SymbolValue => H_SYMBOL_VALUE,
                    _ => H_SYMBOL_FUNCTION,
                };
                let fptr = builder.ins().load(types::I64, MemFlags::trusted(), helpers_val, hoff);
                let c = builder.ins().call_indirect(sig_ctx_2, fptr, &[ctx_val, x]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Aref
            | BcOp::Nth
            | BcOp::Memq
            | BcOp::Assq
            | BcOp::Member
            | BcOp::Nthcdr
            | BcOp::Elt
            | BcOp::StringEqual
            | BcOp::StringLessp
            | BcOp::Set
            | BcOp::Fset
            | BcOp::Get => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let arg2 = pop(&mut depth, &mut builder);
                let arg1 = pop(&mut depth, &mut builder);
                let hoff = match insn.op {
                    BcOp::Aref => H_AREF,
                    BcOp::Nth => H_NTH,
                    BcOp::Memq => H_MEMQ,
                    BcOp::Assq => H_ASSQ,
                    BcOp::Member => H_MEMBER,
                    BcOp::Nthcdr => H_NTHCDR,
                    BcOp::Elt => H_ELT,
                    BcOp::StringEqual => H_STRING_EQUAL,
                    BcOp::StringLessp => H_STRING_LESSP,
                    BcOp::Set => H_SET_FN,
                    BcOp::Fset => H_FSET_FN,
                    _ => H_GET_PROP,
                };
                let fptr = builder.ins().load(types::I64, MemFlags::trusted(), helpers_val, hoff);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, arg1, arg2]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Aset | BcOp::Substring => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let a3 = pop(&mut depth, &mut builder);
                let a2 = pop(&mut depth, &mut builder);
                let a1 = pop(&mut depth, &mut builder);
                let hoff = if matches!(insn.op, BcOp::Aset) {
                    H_ASET
                } else {
                    H_SUBSTRING
                };
                let fptr = builder.ins().load(types::I64, MemFlags::trusted(), helpers_val, hoff);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_4, fptr, &[ctx_val, a1, a2, a3]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::BufOp0(op) => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let fptr = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    helpers_val,
                    H_BUFFER_OP0,
                );
                let op_v = builder.ins().iconst(types::I64, op as i64);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_2, fptr, &[ctx_val, op_v]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::BufOp1(op) => {
                spill_live_uncond(depth, &mut dirty_slots, &mut builder);
                let arg = pop(&mut depth, &mut builder);
                let fptr = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    helpers_val,
                    H_BUFFER_OP1,
                );
                let op_v = builder.ins().iconst(types::I64, op as i64);
                let c = builder
                    .ins()
                    .call_indirect(sig_ctx_3, fptr, &[ctx_val, op_v, arg]);
                let res = builder.inst_results(c)[0];
                let cont = builder.create_block();
                check_unwind_or_deopt(&mut builder, cont, insn.next_pc, depth, Some(res), true);
                push(&mut depth, &mut dirty_slots, &mut builder, res);
            }
            BcOp::Goto(target_pc) => {
                let target_idx = verified.pc_to_idx[&target_pc];
                let target_blk = leader_blocks[&target_idx];
                if target_pc <= insn.pc {
                    emit_backedge_safepoint(
                        &mut builder,
                        deopt_resume_blk,
                        quit_counter,
                        ctx_val,
                        helpers_val,
                        sig_ctx_1,
                        abort_block,
                        depth,
                        &stack_vars,
                        sp_slots_val,
                        target_pc,
                    );
                }
                builder.ins().jump(target_blk, &[]);
            }
            BcOp::Switch(index) => {
                let table = peek(depth, 0, &mut builder);
                let key = peek(depth, 1, &mut builder);
                let helper = builder.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    helpers_val,
                    H_SWITCH_TARGET,
                );
                let call = builder.ins().call_indirect(sig_ctx_3, helper, &[ctx_val, key, table]);
                let target = builder.inst_results(call)[0];
                let fall_blk = leader_blocks[&(idx + 1)];
                let deopt_blk = builder.create_block();
                builder.set_cold_block(deopt_blk);
                let mut dispatch = Switch::new();
                let mut backedges = Vec::new();
                dispatch.set_entry(SWITCH_FALLTHROUGH.into(), fall_blk);
                for &target_pc in &verified.switch_targets[index] {
                    let target_idx = verified.pc_to_idx[&target_pc];
                    let target_blk = leader_blocks[&target_idx];
                    let branch = if target_pc <= insn.pc {
                        let back_blk = builder.create_block();
                        backedges.push((back_blk, target_blk, target_pc));
                        back_blk
                    } else {
                        target_blk
                    };
                    dispatch.set_entry(target_pc as u128, branch);
                }
                dispatch.emit(&mut builder, target, deopt_blk);

                builder.switch_to_block(deopt_blk);
                spill_live_branch(depth, dirty_slots, &mut builder);
                jump_to_interpreter_resume(&mut builder, deopt_resume_blk, insn.pc, depth);

                for (back_blk, target_blk, target_pc) in backedges {
                    builder.switch_to_block(back_blk);
                    emit_backedge_safepoint(
                        &mut builder,
                        deopt_resume_blk,
                        quit_counter,
                        ctx_val,
                        helpers_val,
                        sig_ctx_1,
                        abort_block,
                        depth - 2,
                        &stack_vars,
                        sp_slots_val,
                        target_pc,
                    );
                    builder.ins().jump(target_blk, &[]);
                }
            }
            BcOp::GotoIfNil(target_pc) | BcOp::GotoIfNonNil(target_pc) => {
                let cond_v = pop(&mut depth, &mut builder);
                let target_idx = verified.pc_to_idx[&target_pc];
                let target_blk = leader_blocks[&target_idx];
                let fall_blk = leader_blocks[&(idx + 1)];
                let cc = if matches!(insn.op, BcOp::GotoIfNil(_)) {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let take = builder.ins().icmp_imm(cc, cond_v, 0);
                if target_pc <= insn.pc {
                    let back_blk = builder.create_block();
                    builder.ins().brif(take, back_blk, &[], fall_blk, &[]);
                    builder.switch_to_block(back_blk);
                    emit_backedge_safepoint(
                        &mut builder,
                        deopt_resume_blk,
                        quit_counter,
                        ctx_val,
                        helpers_val,
                        sig_ctx_1,
                        abort_block,
                        depth,
                        &stack_vars,
                        sp_slots_val,
                        target_pc,
                    );
                    builder.ins().jump(target_blk, &[]);
                } else {
                    builder.ins().brif(take, target_blk, &[], fall_blk, &[]);
                }
            }
            BcOp::GotoIfNilElsePop(target_pc) | BcOp::GotoIfNonNilElsePop(target_pc) => {
                let cond_v = builder.use_var(stack_vars[depth - 1]);
                let target_idx = verified.pc_to_idx[&target_pc];
                let target_blk = leader_blocks[&target_idx];
                let fall_blk = leader_blocks[&(idx + 1)];
                let cc = if matches!(insn.op, BcOp::GotoIfNilElsePop(_)) {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let take = builder.ins().icmp_imm(cc, cond_v, 0);
                if target_pc <= insn.pc {
                    let back_blk = builder.create_block();
                    builder.ins().brif(take, back_blk, &[], fall_blk, &[]);
                    builder.switch_to_block(back_blk);
                    emit_backedge_safepoint(
                        &mut builder,
                        deopt_resume_blk,
                        quit_counter,
                        ctx_val,
                        helpers_val,
                        sig_ctx_1,
                        abort_block,
                        depth,
                        &stack_vars,
                        sp_slots_val,
                        target_pc,
                    );
                    builder.ins().jump(target_blk, &[]);
                } else {
                    builder.ins().brif(take, target_blk, &[], fall_blk, &[]);
                }
            }
            BcOp::Return => {
                let ret = pop(&mut depth, &mut builder);
                if is_osr {
                    let ret_kind = builder.ins().iconst(types::I32, OSR_EXIT_RETURN as i64);
                    builder.ins().store(
                        MemFlags::trusted(),
                        ret_kind,
                        ctx_val,
                        CTX_OFF_OSR_EXIT_KIND,
                    );
                }
                builder.ins().return_(&[ret]);
            }
        }
    }

    // Emit the shared cold exit once: record the interpreter continuation and
    // return `nil` so the caller observes `OSR_EXIT_CONTINUE`.
    builder.switch_to_block(deopt_resume_blk);
    let resume_pc = builder.block_params(deopt_resume_blk)[0];
    let resume_depth = builder.block_params(deopt_resume_blk)[1];
    let kind_v = builder.ins().iconst(types::I32, OSR_EXIT_CONTINUE as i64);
    builder
        .ins()
        .store(MemFlags::trusted(), kind_v, ctx_val, CTX_OFF_OSR_EXIT_KIND);
    builder.ins().store(
        MemFlags::trusted(),
        resume_depth,
        ctx_val,
        CTX_OFF_OSR_EXIT_DEPTH,
    );
    builder
        .ins()
        .store(MemFlags::trusted(), resume_pc, ctx_val, CTX_OFF_OSR_EXIT_PC);
    builder.ins().return_(&[nil_val]);

    builder.seal_all_blocks();
    builder.finalize();

    let mut ctx = Context::for_function(func);
    let mut ctrl_plane = ControlPlane::default();
    let compiled = ctx
        .compile(&*isa, &mut ctrl_plane)
        .map_err(|e| format!("cranelift compile error: {}", e.inner))?;

    if !compiled.buffer.relocs().is_empty() {
        return Err(format!(
            "expected relocation-free Tier1 JIT code, got {} relocs",
            compiled.buffer.relocs().len()
        ));
    }

    Ok((compiled.code_buffer().to_vec(), next_ic_idx))
}

/// Compile a bytecode closure into relocation-free native machine code bytes (`Tier 1`),
/// optionally synthesizing a zero-frame `FastLeafFn` and per-site `JitCallSiteIc` dispatch.
pub fn compile_bytecode(
    code: &[u8],
    const_vec_len: usize,
    constants_raw: &[u64],
    nargs: usize,
    max_stack: usize,
    self_sym_raw: Option<u64>,
    qt_raw: u64,
    allow_call_ic: bool,
    snapshot_switch: Option<&SwitchSnapshot<'_>>,
) -> Result<CompiledArtifact, String> {
    let verified =
        decode_and_verify(code, const_vec_len, 0, nargs, max_stack, false, snapshot_switch)?;
    let (full_code, call_site_count) =
        compile_body(&verified, code.len(), nargs, self_sym_raw, allow_call_ic, false)?;
    let (leaf_code, leaf_shape, leaf_param) = if allow_call_ic && nargs <= 4
        && verified.switch_targets.is_empty()
    {
        match compile_leaf_fast_entry(
            code,
            const_vec_len,
            constants_raw,
            nargs,
            max_stack,
            qt_raw,
            None,
        )? {
            Some((lc, shape, param, _)) => (Some(lc), shape, param),
            None => (None, TINY_LEAF_NONE, 0),
        }
    } else {
        (None, TINY_LEAF_NONE, 0)
    };
    Ok(CompiledArtifact {
        code: full_code,
        leaf_code,
        leaf_shape,
        leaf_param,
        call_site_count,
    })
}

/// Compile a hot bytecode loop beginning at `loop_header_pc` (`entry_depth` live stack words)
/// for on-stack replacement (`OSR`) directly inside `exec_byte_code`.
pub fn compile_bytecode_osr(
    code: &[u8],
    const_vec_len: usize,
    snapshot_switch: Option<&SwitchSnapshot<'_>>,
    loop_header_pc: usize,
    entry_depth: usize,
    max_stack: usize,
) -> Result<CompiledOsrArtifact, String> {
    let verified = decode_and_verify(
        code,
        const_vec_len,
        loop_header_pc,
        entry_depth,
        max_stack,
        true,
        snapshot_switch,
    )?;
    if !verified.has_backedge_to_entry {
        return Err("OSR target has no reachable backedge inside native subgraph".into());
    }
    let (osr_code, call_site_count) = compile_body(&verified, code.len(), 0, None, true, true)?;
    Ok(CompiledOsrArtifact {
        code: osr_code,
        call_site_count,
    })
}

/// Emit a native relocatable object file (`.o`) wrapping Cranelift-compiled code (`Tier 2 AOT`).
pub fn compile_bytecode_to_object(
    symbol_name: &str,
    code: &[u8],
    const_vec_len: usize,
    constants_raw: &[u64],
    nargs: usize,
    max_stack: usize,
    self_sym_raw: Option<u64>,
) -> Result<Vec<u8>, String> {
    let artifact = compile_bytecode(
        code,
        const_vec_len,
        constants_raw,
        nargs,
        max_stack,
        self_sym_raw,
        0,
        false,
        None,
    )?;

    let format = if cfg!(target_os = "macos") {
        BinaryFormat::MachO
    } else if cfg!(target_os = "windows") {
        BinaryFormat::Coff
    } else {
        BinaryFormat::Elf
    };
    let arch = if cfg!(target_arch = "aarch64") {
        Architecture::Aarch64
    } else if cfg!(target_arch = "x86_64") {
        Architecture::X86_64
    } else {
        Architecture::Aarch64
    };
    let mut obj = Object::new(format, arch, Endianness::Little);
    let text_sec = obj.section_id(object::write::StandardSection::Text);
    let offset = obj.append_section_data(text_sec, &artifact.code, 16);
    let clean_name: String = symbol_name
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || ch == '_' { ch } else { '_' })
        .collect();
    let sym = format!("femacs_aot_{clean_name}");
    obj.add_symbol(Symbol {
        name: sym.into_bytes(),
        value: offset,
        size: artifact.code.len() as u64,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(text_sec),
        flags: SymbolFlags::None,
    });
    obj.write().map_err(|e| format!("object write failed: {e}"))
}

#[allow(clippy::too_many_arguments)]
fn emit_backedge_safepoint(
    builder: &mut FunctionBuilder,
    deopt_resume_blk: Block,
    quit_counter: Variable,
    ctx_val: Value,
    helpers_val: Value,
    sig_ctx_1: ir::SigRef,
    abort_block: Block,
    depth: usize,
    stack_vars: &[Variable],
    sp_slots_val: Value,
    target_pc: usize,
) {
    let qc = builder.use_var(quit_counter);
    let next_qc = builder.ins().iadd_imm(qc, 1);
    builder.def_var(quit_counter, next_qc);
    let masked = builder.ins().band_imm(next_qc, 255);
    let due = builder.ins().icmp_imm(IntCC::Equal, masked, 0);

    let call_blk = builder.create_block();
    let slow_exit_blk = builder.create_block();
    let deopt_blk = builder.create_block();
    let after_blk = builder.create_block();
    builder.set_cold_block(call_blk);
    builder.set_cold_block(slow_exit_blk);
    builder.set_cold_block(deopt_blk);
    builder.ins().brif(due, call_blk, &[], after_blk, &[]);

    builder.switch_to_block(call_blk);
    for s in 0..depth {
        let v = builder.use_var(stack_vars[s]);
        builder.ins().store(MemFlags::trusted(), v, sp_slots_val, (s * 8) as i32);
    }
    let fptr = builder
        .ins()
        .load(types::I64, MemFlags::trusted(), helpers_val, H_SAFEPOINT);
    let _ = builder.ins().call_indirect(sig_ctx_1, fptr, &[ctx_val]);
    let pend = builder.ins().load(
        types::I32,
        MemFlags::trusted(),
        ctx_val,
        CTX_OFF_UNWIND_PENDING,
    );
    let is_nz = builder.ins().icmp_imm(IntCC::NotEqual, pend, 0);
    builder.ins().brif(is_nz, slow_exit_blk, &[], after_blk, &[]);

    builder.switch_to_block(slow_exit_blk);
    let is_deopt = builder
        .ins()
        .icmp_imm(IntCC::Equal, pend, UNWIND_DEOPT_BYTESTR as i64);
    builder.ins().brif(is_deopt, deopt_blk, &[], abort_block, &[]);

    builder.switch_to_block(deopt_blk);
    let zero32 = builder.ins().iconst(types::I32, 0);
    builder
        .ins()
        .store(MemFlags::trusted(), zero32, ctx_val, CTX_OFF_UNWIND_PENDING);
    jump_to_interpreter_resume(builder, deopt_resume_blk, target_pc, depth);

    builder.switch_to_block(after_blk);
}

/// Jump to the function's shared cold interpreter-resume exit.
fn jump_to_interpreter_resume(
    builder: &mut FunctionBuilder,
    deopt_resume_blk: Block,
    pc: usize,
    depth: usize,
) {
    let pc_v = builder.ins().iconst(types::I64, pc as i64);
    let depth_v = builder.ins().iconst(types::I32, depth as i64);
    builder.ins().jump(deopt_resume_blk, &[pc_v.into(), depth_v.into()]);
}

fn make_sig(call_conv: CallConv, params: &[ir::Type], ret: ir::Type) -> ir::Signature {
    let mut s = ir::Signature::new(call_conv);
    for &p in params {
        s.params.push(AbiParam::new(p));
    }
    s.returns.push(AbiParam::new(ret));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_tier1_and_tier2_object_emit_reloc_free_code() {
        // Bytecode: Constant(0); Add1; Return.
        let code = [0o300, 0o124, 0o207];
        let consts = [0x06u64]; // tagged fixnum 1
        let tier1 = compile_bytecode(&code, consts.len(), &consts, 0, 4, None, 0x30, true, None)
            .expect("Tier 1 Cranelift compile failed");
        assert!(!tier1.code.is_empty());
        assert!(tier1.leaf_code.is_some());

        let obj = compile_bytecode_to_object(
            "femacs_jit_test_fn",
            &code,
            consts.len(),
            &consts,
            0,
            4,
            None,
        )
        .expect("Tier 2 Cranelift object emit failed");
        assert!(obj.len() > 64);
        #[cfg(target_os = "macos")]
        assert_eq!(&obj[..4], &[0xcf, 0xfa, 0xed, 0xfe]);
    }

    #[test]
    fn switch_checks_instruction_boundaries_and_successor_depths() {
        let code = [
            0o211,        // 0: Duplicate key
            0o300,        // 1: Jump table at constant 0
            0o267,        // 2: Switch
            0o201, 1, 0,  // 3: Wide constant 1
            0o207,        // 6: Return
            0o301, 0o207, // 7: Constant 1, then return
        ];
        let constants = [0, 2];
        let targets = |slot| (slot == 0).then(|| vec![7]);
        let art = compile_bytecode(&code, 2, &constants, 1, 3, None, 0, true, Some(&targets))
            .expect("valid switch must lower through the Cranelift verifier");
        assert!(!art.code.is_empty());
        assert!(art.leaf_code.is_none());

        let osr = compile_bytecode_osr(&code, 2, Some(&|_| Some(vec![0, 7])), 0, 1, 3)
            .expect("verified switch backedge is an OSR successor");
        assert!(!osr.code.is_empty());

        for (target, diagnostic) in [
            (4, "invalid branch target pc 4"),
            (6, "fallthrough stack mismatch"),
        ] {
            let error = decode_and_verify(
                &code, 2, 0, 1, 3, false, Some(&|_| Some(vec![target])),
            )
            .expect_err("switch must reject an invalid successor");
            assert!(error.starts_with(diagnostic), "{error}");
        }
    }

    #[test]
    fn malformed_or_out_of_range_bytecode_bails_out_cleanly() {
        assert!(compile_bytecode(&[0o300, 0o207], 0, &[], 0, 2, None, 0, false, None).is_err());
        assert!(compile_bytecode(&[0o277, 0o207], 0, &[], 0, 2, None, 0, false, None).is_err());
    }

    #[test]
    fn phase3_tiny_leaf_and_dyn_leaf_classification() {
        let sym = 0x100u64;
        // Lexical: Dup; Constant(0); Plus; Return -> ADD_CONST_SLOT(slot 0), without baking const value.
        let lex_add = [0o211, 0o300, 0o134, 0o207];
        let consts = [((3i64) << 2 | FIXNUM_TAG) as u64, sym];
        let art = compile_bytecode(&lex_add, consts.len(), &consts, 1, 3, None, 0x30, true, None)
            .expect("lexical leaf compile failed");
        assert_eq!(art.leaf_shape, super::super::runtime::TINY_LEAF_ADD_CONST_SLOT);
        assert_eq!(art.leaf_param, 0);
        assert!(art.leaf_code.is_some());

        // Same-length Diff: Dup; Constant(0); Diff; Return -> SUB_CONST_SLOT(slot 0).
        let lex_sub = [0o211, 0o300, 0o132, 0o207];
        let sub_art = compile_bytecode(&lex_sub, consts.len(), &consts, 1, 3, None, 0x30, true, None)
            .expect("lexical sub leaf compile failed");
        assert_eq!(
            sub_art.leaf_shape,
            super::super::runtime::TINY_LEAF_SUB_CONST_SLOT
        );
        assert_eq!(sub_art.leaf_param, 0);

        // Non-fixnum constant (e.g. mutated to float/vectorlike) still classifies by slot and compiles cleanly.
        let non_fix_consts = [0x12345u64, sym];
        let mut_art =
            compile_bytecode(&lex_add, non_fix_consts.len(), &non_fix_consts, 1, 3, None, 0x30, true, None)
                .expect("slot leaf with non-fixnum slot compile failed");
        assert_eq!(
            mut_art.leaf_shape,
            super::super::runtime::TINY_LEAF_ADD_CONST_SLOT
        );
        assert_eq!(mut_art.leaf_param, 0);

        // Dynamic 1-arg: VarRef(1)=sym; Constant(0); Plus; Return -> entry_depth = 0, dyn_sym_cidx = Some(1).
        let dyn_add = [0o011, 0o300, 0o134, 0o207];
        let dyn_leaf = compile_leaf_fast_entry(
            &dyn_add,
            consts.len(),
            &consts,
            1,
            2,
            0x30,
            Some(sym),
        )
        .expect("dyn leaf compile failed")
        .expect("dyn leaf should be classified");
        assert_eq!(dyn_leaf.1, super::super::runtime::TINY_LEAF_ADD_CONST_SLOT);
        assert_eq!(dyn_leaf.2, 0);
        assert_eq!(dyn_leaf.3, Some(1));
        assert!(!dyn_leaf.0.is_empty());
    }

    #[test]
    fn phase3_osr_nested_fallthrough_and_bail() {
        // Test fallthrough from `Discard` (idx-1) into `loop_header_pc` (`entry_idx > 0`),
        // plus backward edge and `OsrBail` inside the OSR subgraph under Cranelift IR verifier.
        // Bytecode layout:
        //  0: Constant(0)=1  (1B)
        //  1: Discard        (1B) -> zero-IR op falling straight into loop_header_pc = 2
        //  2: Constant(0)=1  (1B) <- loop_header_pc (entry_depth = 1)
        //  3: GotoIfNil(10)  (3B -> 6)
        //  6: Add1           (1B)
        //  7: Goto(2)        (3B -> 10)
        // 10: Return         (1B)
        let code = [
            0o300, // 0: Constant(0)
            0o210, // 1: Discard
            0o300, // 2: Constant(0) [loop header]
            0o203, 10, 0, // 3: GotoIfNil -> 10
            0o124, // 6: Add1
            0o202, 2, 0, // 7: Goto -> 2
            0o207, // 10: Return
        ];
        let consts = [((1i64) << 2 | FIXNUM_TAG) as u64];
        let osr = compile_bytecode_osr(&code, consts.len(), None, 2, 1, 4)
            .expect("OSR fallthrough compile failed");
        assert!(!osr.code.is_empty());
    }

    #[test]
    fn phase3_tier1_and_osr_call_and_backedge_emit_deopt_stubs() {
        // Tier-1 function with Call1 + trailing Plus + Return:
        //  0: StackRef(1)   (1B) [hook]
        //  1: Call(0)       (1B)
        //  2: Discard       (1B)
        //  3: Dup           (1B) [x]
        //  4: Constant(0)   (1B) [3]
        //  5: Plus          (1B)
        //  6: Return        (1B)
        let tier1_code = [0o001, 0o040, 0o210, 0o211, 0o300, 0o134, 0o207];
        let consts = [((3i64) << 2 | FIXNUM_TAG) as u64];
        let tier1 = compile_bytecode(&tier1_code, consts.len(), &consts, 2, 4, None, 0x30, true, None)
            .expect("Tier-1 Call + Plus deopt compile failed");
        assert!(!tier1.code.is_empty());
        assert_eq!(tier1.call_site_count, 1);

        // OSR loop containing Call0 + Discard + Plus + backward Goto:
        //  0: Constant(0) [loop header, depth=1]
        //  1: GotoIfNil(10) (3B -> 4)
        //  4: Constant(0)
        //  5: Call(0)
        //  6: Discard
        //  7: Goto(0)       (3B -> 10)
        // 10: Return
        let osr_code = [
            0o300,
            0o203, 10, 0,
            0o300,
            0o040,
            0o210,
            0o202, 0, 0,
            0o207,
        ];
        let osr = compile_bytecode_osr(&osr_code, consts.len(), None, 0, 1, 4)
            .expect("OSR Call + backedge deopt compile failed");
        assert!(!osr.code.is_empty());
        assert_eq!(osr.call_site_count, 1);
    }

    #[test]
    fn phase5_new_opcodes_and_compact_ic_compile_cleanly() {
        // Exercise Bsymbolp, Bassq, Bmember, Bnthcdr, Belt, Bstring=, Bstring<
        // inside a >128-byte bytecode body using Compact Call ICs (`code_len > 128`).
        let mut code = Vec::new();
        code.push(0o211); // Dup -> a0
        code.push(0o071); // Bsymbolp
        code.push(0o210); // Discard
        for _ in 0..42 {
            code.push(0o300); // Constant(0)
            code.push(0o301); // Constant(1)
            code.push(0o236); // Bassq
            code.push(0o210); // Discard
        }
        code.extend_from_slice(&[
            0o300, 0o301, 0o235, 0o210, // Bmember + Discard
            0o300, 0o301, 0o233, 0o210, // Bnthcdr + Discard
            0o301, 0o300, 0o234, 0o210, // Belt + Discard
            0o300, 0o301, 0o230, 0o210, // Bstring= + Discard
            0o300, 0o301, 0o231, 0o210, // Bstring< + Discard
            0o300, 0o001, 0o041, 0o207, // Constant(0), StackRef(1), Call(1), Return
        ]);
        assert!(code.len() > 128);
        let consts = [((1i64) << 2 | FIXNUM_TAG) as u64, 0];
        let art = compile_bytecode(&code, consts.len(), &consts, 1, 8, None, 0x30, true, None)
            .expect("new opcodes + compact IC compile failed");
        assert!(!art.code.is_empty());
        assert_eq!(art.call_site_count, 1);
    }
}
