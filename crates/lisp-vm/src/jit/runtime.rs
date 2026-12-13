//! Runtime execution context, GC-rooted `bc_frame` bridge, and non-local exit trampoline for
//! Cranelift-compiled Lisp functions (`C16`).

#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]

use core::ffi::{c_int, c_uchar, c_void};
use core::mem::offset_of;

use crate::alloc::{Fcons, list1, list2, list3, list4};
use crate::bytecode::bc_frame;
use crate::common::*;
use crate::jit::IcCompileLookup;
use crate::nonlocal::{
    HostUnwindOutcome, catch_vm_nonlocal_or_host_exit, check_and_propagate_comp_native_exit,
    set_comp_native_exit, set_comp_native_host_exit,
};

/// Entry signature of every Cranelift-compiled Tier 1 / Tier 2 function:
/// `(ctx: *mut JitCallCtx, args_ptr: *const u64, nargs: i64) -> u64`.
pub type JitEntryFn = unsafe extern "C" fn(*mut JitCallCtx, *const u64, i64) -> u64;

/// Zero-frame register-ABI signature for pure leaf functions (`nargs <= 4`):
/// `(a0, a1, a2, a3, fallback_out: *mut u8, qt_val: u64, vectorp: *const u64) -> u64`.
pub type FastLeafFn = unsafe extern "C" fn(u64, u64, u64, u64, *mut u8, u64, *const u64) -> u64;

/// On-stack replacement (OSR) loop entry signature sharing caller `bc_frame`:
/// `(ctx: *mut JitCallCtx) -> u64`.
pub type OsrEntryFn = unsafe extern "C" fn(*mut JitCallCtx) -> u64;

pub const IC_KIND_EMPTY: u8 = 0;
pub const IC_KIND_LEX_LEAF: u8 = 1;
pub const IC_KIND_LEX_FULL: u8 = 2;
pub const IC_KIND_DYN_LEAF: u8 = 3;
pub const IC_KIND_GENERIC: u8 = 4;
pub const IC_KIND_FIXNUM_AND: u8 = 5;
pub const IC_KIND_FIXNUM_OR: u8 = 6;
pub const IC_KIND_FIXNUM_XOR: u8 = 7;

pub const TINY_LEAF_NONE: u8 = 0;
pub const TINY_LEAF_ADD_IMM: u8 = 1;
pub const TINY_LEAF_ADD_CONST_SLOT: u8 = 2;
pub const TINY_LEAF_SUB_CONST_SLOT: u8 = 3;
pub const TINY_LEAF_MUL_CONST_SLOT: u8 = 4;
pub const TINY_LEAF_IDENTITY: u8 = 5;

pub const OSR_EXIT_RETURN: u32 = 0;
pub const OSR_EXIT_CONTINUE: u32 = 1;
pub const SWITCH_FALLTHROUGH: u64 = u64::MAX;
const SWITCH_DEOPT: u64 = u64::MAX - 1;

pub const UNWIND_NONE: u32 = 0;
pub const UNWIND_NONLOCAL: u32 = 1;
pub const UNWIND_DEOPT_BYTESTR: u32 = 2;

pub const SYM_OFF_BITS: i32 = offset_of!(Lisp_Symbol_s, bits) as i32;
pub const SYM_OFF_VAL: i32 = offset_of!(Lisp_Symbol_s, val) as i32;
pub const VEC_OFF_CONTENTS: i32 = offset_of!(Lisp_Vector, contents) as i32;
pub const CONS_OFF_CAR: i32 = offset_of!(Lisp_Cons_s, car) as i32;
pub const CONS_OFF_CDR: i32 = offset_of!(Lisp_Cons_s, u) as i32;
pub const SYM_TAG_MASK: i64 = 7;
pub const SYM_REDIRECT_MASK_I64: i64 = SYMBOL_REDIRECT_MASK as i64;
pub const SYM_REDIRECT_AND_TRAP_MASK_I64: i64 =
    (SYMBOL_REDIRECT_MASK | SYMBOL_TRAPPED_WRITE_MASK) as i64;

const _: () = core::assert!(Lisp_Type::Lisp_Symbol as i64 == 0);
const _: () = core::assert!(core::mem::size_of::<bool>() == 1);
const _: () = core::assert!(offset_of!(Lisp_Cons, u) == 0);

/// Per-call-site monomorphic inline cache slot (`JitCallSiteIc`) owned by compiled closure
/// metadata inside `IsolateJitState`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct JitCallSiteIc {
    pub expected_callee: u64,
    pub expected_epoch: u64,
    pub target_closure: u64,
    pub full_entry: usize,
    pub leaf_entry: usize,
    pub target_call_ics: *mut JitCallSiteIc,
    pub target_vectorp: *const u64,
    pub dyn_sym_slot_ptr: *const u64,
    pub dyn_arg_sym: u64,
    pub leaf_param: i64,
    pub max_stack: u32,
    pub nargs: u16,
    pub kind: u8,
    pub leaf_shape: u8,
}

// SAFETY: `JitCallSiteIc` slots belong exclusively to one isolate's active JIT state (`Box<[JitCallSiteIc]>`).
unsafe impl Send for JitCallSiteIc {}

impl JitCallSiteIc {
    pub const EMPTY: Self = Self {
        expected_callee: 0,
        expected_epoch: 0,
        target_closure: 0,
        full_entry: 0,
        leaf_entry: 0,
        target_call_ics: core::ptr::null_mut(),
        target_vectorp: core::ptr::null(),
        dyn_sym_slot_ptr: core::ptr::null(),
        dyn_arg_sym: 0,
        leaf_param: 0,
        max_stack: 0,
        nargs: 0,
        kind: IC_KIND_EMPTY,
        leaf_shape: TINY_LEAF_NONE,
    };
}

pub const IC_SIZE: i32 = core::mem::size_of::<JitCallSiteIc>() as i32;
pub const IC_OFF_EXPECTED_CALLEE: i32 = offset_of!(JitCallSiteIc, expected_callee) as i32;
pub const IC_OFF_EXPECTED_EPOCH: i32 = offset_of!(JitCallSiteIc, expected_epoch) as i32;
pub const IC_OFF_TARGET_CLOSURE: i32 = offset_of!(JitCallSiteIc, target_closure) as i32;
pub const IC_OFF_LEAF_ENTRY: i32 = offset_of!(JitCallSiteIc, leaf_entry) as i32;
pub const IC_OFF_TARGET_VECTORP: i32 = offset_of!(JitCallSiteIc, target_vectorp) as i32;
pub const IC_OFF_DYN_SYM_SLOT_PTR: i32 = offset_of!(JitCallSiteIc, dyn_sym_slot_ptr) as i32;
pub const IC_OFF_DYN_ARG_SYM: i32 = offset_of!(JitCallSiteIc, dyn_arg_sym) as i32;
pub const IC_OFF_LEAF_PARAM: i32 = offset_of!(JitCallSiteIc, leaf_param) as i32;
pub const IC_OFF_KIND: i32 = offset_of!(JitCallSiteIc, kind) as i32;
pub const IC_OFF_LEAF_SHAPE: i32 = offset_of!(JitCallSiteIc, leaf_shape) as i32;

/// Per-invocation runtime context passed to Cranelift-compiled code.
#[repr(C)]
pub struct JitCallCtx {
    pub fun: u64,
    pub vectorp: *const u64,
    pub helpers: *const JitHelperTable,
    pub sp_slots: *mut u64,
    pub bc_ptr: *mut c_void,
    pub max_stack: usize,
    pub quit_counter: u32,
    pub unwind_pending: u32,
    pub qt_val: u64,
    pub depth_left: u32,
    pub _pad: u32,
    pub self_entry: usize,
    pub self_sym: u64,
    pub expected_epoch: u64,
    pub epoch_ptr: *const u64,
    pub call_ics: *mut JitCallSiteIc,
    pub lispsym_base: usize,
    pub qunbound_val: u64,
    pub debug_on_next_call_ptr: *const bool,
    pub osr_exit_kind: u32,
    pub osr_exit_depth: u32,
    pub osr_exit_pc: u64,
    pub expected_bytestr_epoch: u64,
    pub bytestr_epoch_ptr: *const u64,
}

pub const CTX_OFF_FUN: i32 = offset_of!(JitCallCtx, fun) as i32;
pub const CTX_OFF_VECTORP: i32 = offset_of!(JitCallCtx, vectorp) as i32;
pub const CTX_OFF_HELPERS: i32 = offset_of!(JitCallCtx, helpers) as i32;
pub const CTX_OFF_SP_SLOTS: i32 = offset_of!(JitCallCtx, sp_slots) as i32;
pub const CTX_OFF_QUIT_COUNTER: i32 = offset_of!(JitCallCtx, quit_counter) as i32;
pub const CTX_OFF_UNWIND_PENDING: i32 = offset_of!(JitCallCtx, unwind_pending) as i32;
pub const CTX_OFF_QT_VAL: i32 = offset_of!(JitCallCtx, qt_val) as i32;
pub const CTX_OFF_DEPTH_LEFT: i32 = offset_of!(JitCallCtx, depth_left) as i32;
pub const CTX_OFF_SELF_ENTRY: i32 = offset_of!(JitCallCtx, self_entry) as i32;
pub const CTX_OFF_SELF_SYM: i32 = offset_of!(JitCallCtx, self_sym) as i32;
pub const CTX_OFF_EXPECTED_EPOCH: i32 = offset_of!(JitCallCtx, expected_epoch) as i32;
pub const CTX_OFF_EPOCH_PTR: i32 = offset_of!(JitCallCtx, epoch_ptr) as i32;
pub const CTX_OFF_CALL_ICS: i32 = offset_of!(JitCallCtx, call_ics) as i32;
pub const CTX_OFF_LISPSYM_BASE: i32 = offset_of!(JitCallCtx, lispsym_base) as i32;
pub const CTX_OFF_QUNBOUND_VAL: i32 = offset_of!(JitCallCtx, qunbound_val) as i32;
pub const CTX_OFF_DEBUG_PTR: i32 = offset_of!(JitCallCtx, debug_on_next_call_ptr) as i32;
pub const CTX_OFF_OSR_EXIT_KIND: i32 = offset_of!(JitCallCtx, osr_exit_kind) as i32;
pub const CTX_OFF_OSR_EXIT_DEPTH: i32 = offset_of!(JitCallCtx, osr_exit_depth) as i32;
pub const CTX_OFF_OSR_EXIT_PC: i32 = offset_of!(JitCallCtx, osr_exit_pc) as i32;

/// Static relocation-free dispatch table loaded by Cranelift code through `ctx.helpers`.
#[repr(C)]
pub struct JitHelperTable {
    pub safepoint: unsafe extern "C" fn(*mut JitCallCtx) -> u64,
    pub arith_bin: unsafe extern "C" fn(*mut JitCallCtx, u64, u64, u64) -> u64,
    pub arith_un: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub cmp_slow: unsafe extern "C" fn(*mut JitCallCtx, u64, u64, u64) -> u64,
    pub eq_slow: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub equal: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub cons: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub car_slow: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub cdr_slow: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub list_n: unsafe extern "C" fn(*mut JitCallCtx, *mut u64, i64) -> u64,
    pub length: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub aref: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub aset: unsafe extern "C" fn(*mut JitCallCtx, u64, u64, u64) -> u64,
    pub nth: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub memq: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub varref: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub varset: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub varbind: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub unbind: unsafe extern "C" fn(*mut JitCallCtx, i64) -> u64,
    pub save_excursion: unsafe extern "C" fn(*mut JitCallCtx) -> u64,
    pub save_current_buffer: unsafe extern "C" fn(*mut JitCallCtx) -> u64,
    pub save_restriction: unsafe extern "C" fn(*mut JitCallCtx) -> u64,
    pub setcar: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub setcdr: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub nreverse: unsafe extern "C" fn(*mut JitCallCtx, *mut u64) -> u64,
    pub nconc: unsafe extern "C" fn(*mut JitCallCtx, *mut u64) -> u64,
    pub integerp: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub numberp: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub call_n: unsafe extern "C" fn(*mut JitCallCtx, *mut u64, i64) -> u64,
    pub call_self: unsafe extern "C" fn(*mut JitCallCtx, *mut u64, i64) -> u64,
    pub call_ic_miss: unsafe extern "C" fn(*mut JitCallCtx, u64, *mut u64, i64) -> u64,
    pub call_ic_full: unsafe extern "C" fn(*mut JitCallCtx, u64, *mut u64, i64) -> u64,
    pub concat_n: unsafe extern "C" fn(*mut JitCallCtx, *mut u64, i64) -> u64,
    pub substring: unsafe extern "C" fn(*mut JitCallCtx, u64, u64, u64) -> u64,
    pub symbol_value: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub symbol_function: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub set_fn: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub fset_fn: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub get_prop: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub buffer_op0: unsafe extern "C" fn(*mut JitCallCtx, u64) -> u64,
    pub buffer_op1: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
    pub insert_n: unsafe extern "C" fn(*mut JitCallCtx, *mut u64, i64) -> u64,
    pub switch_target: unsafe extern "C" fn(*mut JitCallCtx, u64, u64) -> u64,
}

pub const H_SAFEPOINT: i32 = offset_of!(JitHelperTable, safepoint) as i32;
pub const H_ARITH_BIN: i32 = offset_of!(JitHelperTable, arith_bin) as i32;
pub const H_ARITH_UN: i32 = offset_of!(JitHelperTable, arith_un) as i32;
pub const H_CMP_SLOW: i32 = offset_of!(JitHelperTable, cmp_slow) as i32;
pub const H_EQ_SLOW: i32 = offset_of!(JitHelperTable, eq_slow) as i32;
pub const H_EQUAL: i32 = offset_of!(JitHelperTable, equal) as i32;
pub const H_CONS: i32 = offset_of!(JitHelperTable, cons) as i32;
pub const H_CAR_SLOW: i32 = offset_of!(JitHelperTable, car_slow) as i32;
pub const H_CDR_SLOW: i32 = offset_of!(JitHelperTable, cdr_slow) as i32;
pub const H_LIST_N: i32 = offset_of!(JitHelperTable, list_n) as i32;
pub const H_LENGTH: i32 = offset_of!(JitHelperTable, length) as i32;
pub const H_AREF: i32 = offset_of!(JitHelperTable, aref) as i32;
pub const H_ASET: i32 = offset_of!(JitHelperTable, aset) as i32;
pub const H_NTH: i32 = offset_of!(JitHelperTable, nth) as i32;
pub const H_MEMQ: i32 = offset_of!(JitHelperTable, memq) as i32;
pub const H_VARREF: i32 = offset_of!(JitHelperTable, varref) as i32;
pub const H_VARSET: i32 = offset_of!(JitHelperTable, varset) as i32;
pub const H_VARBIND: i32 = offset_of!(JitHelperTable, varbind) as i32;
pub const H_UNBIND: i32 = offset_of!(JitHelperTable, unbind) as i32;
pub const H_SAVE_EXCURSION: i32 = offset_of!(JitHelperTable, save_excursion) as i32;
pub const H_SAVE_CURRENT_BUFFER: i32 = offset_of!(JitHelperTable, save_current_buffer) as i32;
pub const H_SAVE_RESTRICTION: i32 = offset_of!(JitHelperTable, save_restriction) as i32;
pub const H_SETCAR: i32 = offset_of!(JitHelperTable, setcar) as i32;
pub const H_SETCDR: i32 = offset_of!(JitHelperTable, setcdr) as i32;
pub const H_NREVERSE: i32 = offset_of!(JitHelperTable, nreverse) as i32;
pub const H_NCONC: i32 = offset_of!(JitHelperTable, nconc) as i32;
pub const H_INTEGERP: i32 = offset_of!(JitHelperTable, integerp) as i32;
pub const H_NUMBERP: i32 = offset_of!(JitHelperTable, numberp) as i32;
pub const H_CALL_N: i32 = offset_of!(JitHelperTable, call_n) as i32;
pub const H_CALL_SELF: i32 = offset_of!(JitHelperTable, call_self) as i32;
pub const H_CALL_IC_MISS: i32 = offset_of!(JitHelperTable, call_ic_miss) as i32;
pub const H_CALL_IC_FULL: i32 = offset_of!(JitHelperTable, call_ic_full) as i32;
pub const H_CONCAT_N: i32 = offset_of!(JitHelperTable, concat_n) as i32;
pub const H_SUBSTRING: i32 = offset_of!(JitHelperTable, substring) as i32;
pub const H_SYMBOL_VALUE: i32 = offset_of!(JitHelperTable, symbol_value) as i32;
pub const H_SYMBOL_FUNCTION: i32 = offset_of!(JitHelperTable, symbol_function) as i32;
pub const H_SET_FN: i32 = offset_of!(JitHelperTable, set_fn) as i32;
pub const H_FSET_FN: i32 = offset_of!(JitHelperTable, fset_fn) as i32;
pub const H_GET_PROP: i32 = offset_of!(JitHelperTable, get_prop) as i32;
pub const H_BUFFER_OP0: i32 = offset_of!(JitHelperTable, buffer_op0) as i32;
pub const H_BUFFER_OP1: i32 = offset_of!(JitHelperTable, buffer_op1) as i32;
pub const H_INSERT_N: i32 = offset_of!(JitHelperTable, insert_n) as i32;
pub const H_SWITCH_TARGET: i32 = offset_of!(JitHelperTable, switch_target) as i32;

pub const ARITH_OP_PLUS: u64 = 0;
pub const ARITH_OP_DIFF: u64 = 1;
pub const ARITH_OP_MULT: u64 = 2;
pub const ARITH_OP_QUO: u64 = 3;
pub const ARITH_OP_REM: u64 = 4;
pub const ARITH_OP_MAX: u64 = 5;
pub const ARITH_OP_MIN: u64 = 6;

pub const UNARY_OP_ADD1: u64 = 0;
pub const UNARY_OP_SUB1: u64 = 1;
pub const UNARY_OP_NEGATE: u64 = 2;

pub const CMP_OP_EQ_NUM: u64 = 0;
pub const CMP_OP_LT: u64 = 1;
pub const CMP_OP_GT: u64 = 2;
pub const CMP_OP_LE: u64 = 3;
pub const CMP_OP_GE: u64 = 4;

pub const BUF_OP0_POINT: u64 = 0;
pub const BUF_OP0_POINT_MIN: u64 = 1;
pub const BUF_OP0_POINT_MAX: u64 = 2;
pub const BUF_OP0_FOLLOWING_CHAR: u64 = 3;
pub const BUF_OP0_PRECEDING_CHAR: u64 = 4;
pub const BUF_OP0_EOLP: u64 = 5;
pub const BUF_OP0_EOBP: u64 = 6;
pub const BUF_OP0_BOLP: u64 = 7;
pub const BUF_OP0_BOBP: u64 = 8;
pub const BUF_OP0_CURRENT_BUFFER: u64 = 9;
pub const BUF_OP0_CURRENT_COLUMN: u64 = 10;

pub const BUF_OP1_GOTO_CHAR: u64 = 0;
pub const BUF_OP1_CHAR_AFTER: u64 = 1;
pub const BUF_OP1_SET_BUFFER: u64 = 2;
pub const BUF_OP1_INDENT_TO: u64 = 3;

#[inline(always)]
unsafe fn guard_jit_call<F: FnOnce() -> Lisp_Object>(ctx: *mut JitCallCtx, f: F) -> u64 {
    match catch_vm_nonlocal_or_host_exit(f) {
        HostUnwindOutcome::Ok(val) => {
            // SAFETY: Active Lisp thread inside JIT/OSR frame; `bytestr_epoch_ptr` points to
            // the active isolate's heap-pinned `bytestr_mutation_epoch` counter.
            unsafe {
                if !ctx.is_null()
                    && !(*ctx).bytestr_epoch_ptr.is_null()
                    && *(*ctx).bytestr_epoch_ptr != (*ctx).expected_bytestr_epoch
                {
                    (*ctx).unwind_pending = UNWIND_DEOPT_BYTESTR;
                }
            }
            val as u64
        }
        HostUnwindOutcome::NonLocal(exit) => {
            // SAFETY: Active Lisp thread inside `invoke_jit_entry`; records pending exit
            // cleanly without unwinding across `MAP_JIT` machine code frames.
            unsafe {
                set_comp_native_exit(exit);
                if !ctx.is_null() {
                    (*ctx).unwind_pending = UNWIND_NONLOCAL;
                }
            }
            0
        }
        HostUnwindOutcome::HostExit(code) => {
            // SAFETY: Active Lisp thread inside `invoke_jit_entry`.
            unsafe {
                set_comp_native_host_exit(code);
                if !ctx.is_null() {
                    (*ctx).unwind_pending = UNWIND_NONLOCAL;
                }
            }
            0
        }
    }
}

#[inline(always)]
fn obj_from_u64(raw: u64) -> Lisp_Object {
    raw as usize as Lisp_Object
}

unsafe extern "C" fn helper_safepoint(ctx: *mut JitCallCtx) -> u64 {
    // SAFETY: Executes on active Lisp thread with rooted `bc_frame`; catches non-local exits.
    unsafe {
        guard_jit_call(ctx, || {
            crate::bytecode::bc_periodic_gc_and_quit();
            Qnil()
        })
    }
}

unsafe extern "C" fn helper_arith_bin(ctx: *mut JitCallCtx, op: u64, a: u64, b: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread; delegates full numeric tower cleanly.
    unsafe {
        guard_jit_call(ctx, || {
            let mut args = [obj_from_u64(a), obj_from_u64(b)];
            match op {
                ARITH_OP_PLUS => crate::common::Fplus(2, args.as_mut_ptr()),
                ARITH_OP_DIFF => crate::common::Fminus(2, args.as_mut_ptr()),
                ARITH_OP_MULT => crate::common::Ftimes(2, args.as_mut_ptr()),
                ARITH_OP_QUO => crate::common::Fquo(2, args.as_mut_ptr()),
                ARITH_OP_REM => crate::common::Frem(args[0], args[1]),
                ARITH_OP_MAX => crate::common::Fmax(2, args.as_mut_ptr()),
                _ => crate::common::Fmin(2, args.as_mut_ptr()),
            }
        })
    }
}

unsafe extern "C" fn helper_arith_un(ctx: *mut JitCallCtx, op: u64, a: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread; handles bignum/float unary edge cases.
    unsafe {
        guard_jit_call(ctx, || {
            let mut args = [obj_from_u64(a)];
            match op {
                UNARY_OP_ADD1 => crate::common::Fadd1(args[0]),
                UNARY_OP_SUB1 => crate::common::Fsub1(args[0]),
                _ => crate::common::Fminus(1, args.as_mut_ptr()),
            }
        })
    }
}

unsafe extern "C" fn helper_cmp_slow(ctx: *mut JitCallCtx, op: u64, a: u64, b: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread; delegates bignum/float/marker comparisons.
    unsafe {
        guard_jit_call(ctx, || {
            let v1 = obj_from_u64(a);
            let v2 = obj_from_u64(b);
            let bits = crate::data::arithcompare(v1, v2);
            let matched = match op {
                CMP_OP_EQ_NUM => bits & (Cmp_EQ as cmp_bits_t) != 0,
                CMP_OP_LT => bits & (Cmp_LT as cmp_bits_t) != 0,
                CMP_OP_GT => bits & (Cmp_GT as cmp_bits_t) != 0,
                CMP_OP_LE => bits & ((Cmp_LT | Cmp_EQ) as cmp_bits_t) != 0,
                _ => bits & ((Cmp_GT | Cmp_EQ) as cmp_bits_t) != 0,
            };
            if matched { Qt() } else { Qnil() }
        })
    }
}

unsafe extern "C" fn helper_eq_slow(ctx: *mut JitCallCtx, a: u64, b: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread; preserves `EQ` semantics for symbol-with-pos.
    unsafe {
        guard_jit_call(ctx, || {
            if EQ(obj_from_u64(a), obj_from_u64(b)) {
                Qt()
            } else {
                Qnil()
            }
        })
    }
}

unsafe extern "C" fn helper_equal(ctx: *mut JitCallCtx, a: u64, b: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fequal(obj_from_u64(a), obj_from_u64(b))
        })
    }
}

unsafe extern "C" fn helper_cons(ctx: *mut JitCallCtx, car: u64, cdr: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread inside rooted JIT frame; lock-free Nursery
    // fast path cannot unwind, only falling back to `guard_jit_call(Fcons)` when full/non-idle.
    unsafe {
        let c = obj_from_u64(car);
        let d = obj_from_u64(cdr);
        if let Some(nval) = crate::gc_engine::try_alloc_nursery_cons(c, d) {
            (*consing_until_gc.as_mut_ptr()) -= core::mem::size_of::<Lisp_Cons>() as EMACS_INT;
            (*cons_cells_consed.as_mut_ptr()) += 1;
            return nval as u64;
        }
        guard_jit_call(ctx, || Fcons(c, d))
    }
}

unsafe extern "C" fn helper_car_slow(ctx: *mut JitCallCtx, val: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread; preserves `car` error/backtrace semantics.
    unsafe {
        guard_jit_call(ctx, || {
            let mut v = obj_from_u64(val);
            if CONSP(v) {
                XCAR(v)
            } else if NILP(v) {
                Qnil()
            } else {
                record_in_backtrace(Qcar(), &raw mut v, 1);
                wrong_type_argument(Qlistp(), v)
            }
        })
    }
}

unsafe extern "C" fn helper_cdr_slow(ctx: *mut JitCallCtx, val: u64) -> u64 {
    // SAFETY: Executes on active Lisp thread; preserves `cdr` error/backtrace semantics.
    unsafe {
        guard_jit_call(ctx, || {
            let mut v = obj_from_u64(val);
            if CONSP(v) {
                XCDR(v)
            } else if NILP(v) {
                Qnil()
            } else {
                record_in_backtrace(Qcdr(), &raw mut v, 1);
                wrong_type_argument(Qlistp(), v)
            }
        })
    }
}

unsafe extern "C" fn helper_list_n(ctx: *mut JitCallCtx, ptr: *mut u64, n: i64) -> u64 {
    // SAFETY: `ptr` points to `n` valid stacked `Lisp_Object` words in caller frame.
    unsafe {
        guard_jit_call(ctx, || {
            let args = ptr as *mut Lisp_Object;
            match n {
                1 => list1(*args),
                2 => list2(*args, *args.offset(1)),
                3 => list3(*args, *args.offset(1), *args.offset(2)),
                4 => list4(*args, *args.offset(1), *args.offset(2), *args.offset(3)),
                _ => crate::common::Flist(n as ptrdiff_t, args),
            }
        })
    }
}

unsafe extern "C" fn helper_length(ctx: *mut JitCallCtx, seq: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || crate::common::Flength(obj_from_u64(seq)))
    }
}

unsafe extern "C" fn helper_aref(ctx: *mut JitCallCtx, arr: u64, idx: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Faref(obj_from_u64(arr), obj_from_u64(idx))
        })
    }
}

unsafe extern "C" fn helper_aset(ctx: *mut JitCallCtx, arr: u64, idx: u64, val: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Faset(obj_from_u64(arr), obj_from_u64(idx), obj_from_u64(val))
        })
    }
}

unsafe extern "C" fn helper_nth(ctx: *mut JitCallCtx, n: u64, list: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fnth(obj_from_u64(n), obj_from_u64(list))
        })
    }
}

unsafe extern "C" fn helper_memq(ctx: *mut JitCallCtx, elt: u64, list: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fmemq(obj_from_u64(elt), obj_from_u64(list))
        })
    }
}

unsafe extern "C" fn helper_varref(ctx: *mut JitCallCtx, sym: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || crate::bytecode::bc_varref_slow(obj_from_u64(sym)))
    }
}

unsafe extern "C" fn helper_varset(ctx: *mut JitCallCtx, sym: u64, val: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            let s = obj_from_u64(sym);
            let v = obj_from_u64(val);
            if BARE_SYMBOL_P(s)
                && ((*XBARE_SYMBOL(s)).u.s.bits
                    & (SYMBOL_REDIRECT_MASK | SYMBOL_TRAPPED_WRITE_MASK))
                    == 0
            {
                SET_SYMBOL_VAL(XBARE_SYMBOL(s), v);
            } else {
                crate::bytecode::bc_varset_slow(s, v);
            }
            Qnil()
        })
    }
}

unsafe extern "C" fn helper_varbind(ctx: *mut JitCallCtx, sym: u64, val: u64) -> u64 {
    // SAFETY: Active Lisp thread; pushes onto `specpdl` matching bytecode `do_varbind`.
    unsafe {
        guard_jit_call(ctx, || {
            crate::bytecode::bc_varbind_slow(obj_from_u64(sym), obj_from_u64(val));
            Qnil()
        })
    }
}

unsafe extern "C" fn helper_unbind(ctx: *mut JitCallCtx, count_n: i64) -> u64 {
    // SAFETY: Active Lisp thread; unbinds `count_n` entries from `specpdl`.
    unsafe {
        guard_jit_call(ctx, || {
            let count_ref = specpdl_ref_add(SPECPDL_INDEX(), -(count_n as ptrdiff_t));
            unbind_to(count_ref, Qnil());
            Qnil()
        })
    }
}

unsafe extern "C" fn helper_save_excursion(ctx: *mut JitCallCtx) -> u64 {
    // SAFETY: Active Lisp thread; records one unwind-protect entry that the
    // enclosing bytecode function or its caller unwinds on normal and
    // nonlocal exits, exactly as the interpreter's `Bsave_excursion` does.
    unsafe {
        guard_jit_call(ctx, || {
            crate::eval::record_unwind_protect_excursion();
            Qnil()
        })
    }
}

unsafe extern "C" fn helper_save_current_buffer(ctx: *mut JitCallCtx) -> u64 {
    // SAFETY: Active Lisp thread; records the current-buffer restore entry
    // exactly as the interpreter's `Bsave_current_buffer` does.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::record_unwind_current_buffer();
            Qnil()
        })
    }
}

unsafe extern "C" fn helper_save_restriction(ctx: *mut JitCallCtx) -> u64 {
    // SAFETY: Active Lisp thread; records the restriction save/restore entry
    // exactly as the interpreter's `Bsave_restriction` does.
    unsafe {
        guard_jit_call(ctx, || {
            let data = crate::editfns::save_restriction_save();
            crate::eval::record_unwind_protect(
                Some(crate::editfns::save_restriction_restore),
                data,
            );
            Qnil()
        })
    }
}

unsafe extern "C" fn helper_setcar(ctx: *mut JitCallCtx, cell: u64, newval: u64) -> u64 {
    // SAFETY: Active Lisp thread; `setcar` performs the interpreter's
    // `CONSP` check and write barrier, and returns the new car value that
    // `Bsetcar` leaves in place of the cons cell on the stack.
    unsafe {
        guard_jit_call(ctx, || {
            crate::safe_data::setcar(obj_from_u64(cell), obj_from_u64(newval))
        })
    }
}

unsafe extern "C" fn helper_setcdr(ctx: *mut JitCallCtx, cell: u64, newval: u64) -> u64 {
    // SAFETY: Active Lisp thread; same contract as `helper_setcar` for
    // `Bsetcdr`, including the `CONSP` check and write barrier.
    unsafe {
        guard_jit_call(ctx, || {
            crate::safe_data::setcdr(obj_from_u64(cell), obj_from_u64(newval))
        })
    }
}

unsafe extern "C" fn helper_nreverse(ctx: *mut JitCallCtx, slot: *mut u64) -> u64 {
    // SAFETY: `slot` points at the caller's live stack word, which stays
    // rooted while `Fnreverse` allocates.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fnreverse(*(slot as *mut Lisp_Object))
        })
    }
}

unsafe extern "C" fn helper_nconc(ctx: *mut JitCallCtx, slots: *mut u64) -> u64 {
    // SAFETY: `slots` points at two live stack words in the caller's frame.
    unsafe {
        guard_jit_call(ctx, || {
            let args = core::slice::from_raw_parts_mut(slots as *mut Lisp_Object, 2);
            crate::common::Fnconc_slice(args)
        })
    }
}

unsafe extern "C" fn helper_integerp(ctx: *mut JitCallCtx, x: u64) -> u64 {
    // SAFETY: Active Lisp thread; bignums are the only non-fixnum case.
    unsafe {
        guard_jit_call(ctx, || {
            if crate::common::INTEGERP(obj_from_u64(x)) {
                Qt()
            } else {
                Qnil()
            }
        })
    }
}

unsafe extern "C" fn helper_numberp(ctx: *mut JitCallCtx, x: u64) -> u64 {
    // SAFETY: Active Lisp thread; floats and bignums reach this slow path.
    unsafe {
        guard_jit_call(ctx, || {
            if crate::common::NUMBERP(obj_from_u64(x)) {
                Qt()
            } else {
                Qnil()
            }
        })
    }
}

unsafe extern "C" fn helper_call_n(
    ctx: *mut JitCallCtx,
    fun_and_args: *mut u64,
    nargs: i64,
) -> u64 {
    // SAFETY: `fun_and_args` holds `[fn, arg0, ..., arg_{n-1}]` on active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            let slice = fun_and_args as *mut Lisp_Object;
            crate::common::Ffuncall((nargs + 1) as ptrdiff_t, slice)
        })
    }
}

unsafe extern "C" fn helper_call_self(
    ctx: *mut JitCallCtx,
    args_ptr: *mut u64,
    nargs: i64,
) -> u64 {
    // SAFETY: Fast self-recursive JIT call; allocates a nested `bc_frame` inside `(*bc).stack`
    // so recursive invocations never alias caller `sp_slots` and GC sees every active stack slot.
    unsafe {
        let fun = obj_from_u64((*ctx).fun);
        let template = XFIXNUM(AREF(fun, CLOSURE_ARGLIST as isize));
        let entry: JitEntryFn = core::mem::transmute((*ctx).self_entry);
        let ct = *current_thread.as_mut_ptr();
        let bc = &raw mut (*ct).bc;
        let saved_fp = (*bc).fp as *mut bc_frame;
        let slot_count = (*ctx).max_stack.max(1);
        let frame_base: *mut Lisp_Object =
            fam_base(core::ptr::addr_of_mut!((*saved_fp).next_stack));
        let fp: *mut bc_frame = frame_base.offset(slot_count as isize) as *mut bc_frame;

        if core::ptr::addr_of_mut!((*fp).next_stack) as *const core::ffi::c_char
            > (*bc).stack_end as *const core::ffi::c_char
        {
            return guard_jit_call(ctx, || {
                error(c"Bytecode stack overflow".as_ptr());
            });
        }

        let depth_left = (*ctx).depth_left.saturating_sub(1);
        if depth_left == 0 {
            return guard_jit_call(ctx, || {
                error(c"Lisp nesting exceeds `max-lisp-eval-depth'".as_ptr());
            });
        }

        let pdl = (*ct).m_specpdl_ptr;
        let saved_offset = (pdl as isize) - ((*ct).m_specpdl as isize);
        let next_pdl = pdl.add(1);
        if next_pdl == (*ct).m_specpdl_end {
            return guard_jit_call(ctx, || {
                let mut tmp = vec![fun];
                let slice =
                    core::slice::from_raw_parts(args_ptr as *const Lisp_Object, nargs as usize);
                tmp.extend_from_slice(slice);
                crate::common::Ffuncall(tmp.len() as ptrdiff_t, tmp.as_mut_ptr())
            });
        }

        let prev_depth = (*ct).m_lisp_eval_depth;
        (*ct).m_lisp_eval_depth = prev_depth + 1;
        (*pdl).bt.kind = SPECPDL_BACKTRACE as u8;
        (*pdl).bt.debug_on_exit = 0;
        (*pdl).bt.function = fun;
        (*pdl).bt.args = args_ptr as *mut Lisp_Object;
        (*pdl).bt.nargs = nargs as ptrdiff_t;
        (*ct).m_specpdl_ptr = next_pdl;

        for i in nargs as usize..slot_count {
            *frame_base.add(i) = Qnil();
        }
        if nargs > 0 {
            core::ptr::copy_nonoverlapping(args_ptr as *const Lisp_Object, frame_base, nargs as usize);
        }
        (*fp).fun = fun;
        (*fp).saved_top = std::ptr::null_mut();
        (*fp).saved_pc = std::ptr::null();
        (*fp).saved_fp = saved_fp;
        (*bc).fp = fp as *mut c_void;

        let mut sub_ctx = JitCallCtx {
            fun: (*ctx).fun,
            vectorp: (*ctx).vectorp,
            helpers: (*ctx).helpers,
            sp_slots: frame_base as *mut u64,
            bc_ptr: bc as *mut c_void,
            max_stack: slot_count,
            quit_counter: (*ctx).quit_counter.wrapping_add(1),
            unwind_pending: UNWIND_NONE,
            qt_val: (*ctx).qt_val,
            depth_left,
            _pad: 0,
            self_entry: (*ctx).self_entry,
            self_sym: (*ctx).self_sym,
            expected_epoch: (*ctx).expected_epoch,
            epoch_ptr: (*ctx).epoch_ptr,
            call_ics: (*ctx).call_ics,
            lispsym_base: (*ctx).lispsym_base,
            qunbound_val: (*ctx).qunbound_val,
            debug_on_next_call_ptr: (*ctx).debug_on_next_call_ptr,
            osr_exit_kind: OSR_EXIT_RETURN,
            osr_exit_depth: 0,
            osr_exit_pc: 0,
            expected_bytestr_epoch: crate::jit::current_bytestr_mutation_epoch(),
            bytestr_epoch_ptr: (*ctx).bytestr_epoch_ptr,
        };

        let same_arity = template == ((nargs as isize) << 8) | (nargs as isize);
        if (sub_ctx.quit_counter & 0x3ff) == 0 {
            let _ = helper_safepoint(&raw mut sub_ctx);
            if sub_ctx.unwind_pending == UNWIND_NONLOCAL {
                (*ctx).unwind_pending = UNWIND_NONLOCAL;
                return 0;
            }
            if sub_ctx.unwind_pending == UNWIND_DEOPT_BYTESTR {
                sub_ctx.unwind_pending = UNWIND_NONE;
                if same_arity {
                    sub_ctx.osr_exit_kind = OSR_EXIT_CONTINUE;
                    sub_ctx.osr_exit_pc = 0;
                    sub_ctx.osr_exit_depth = nargs as u32;
                }
            }
        }

        let mut res = if sub_ctx.osr_exit_kind == OSR_EXIT_CONTINUE {
            0
        } else if same_arity {
            entry(&raw mut sub_ctx, args_ptr, nargs)
        } else {
            guard_jit_call(&raw mut sub_ctx, || {
                let mut tmp = vec![fun];
                let slice =
                    core::slice::from_raw_parts(args_ptr as *const Lisp_Object, nargs as usize);
                tmp.extend_from_slice(slice);
                crate::common::Ffuncall(tmp.len() as ptrdiff_t, tmp.as_mut_ptr())
            })
        };

        if sub_ctx.unwind_pending == UNWIND_NONLOCAL {
            (*ctx).unwind_pending = UNWIND_NONLOCAL;
            return 0;
        }
        if sub_ctx.osr_exit_kind == OSR_EXIT_CONTINUE {
            res = guard_jit_call(ctx, || {
                crate::bytecode::exec_byte_code_resume(
                    fun,
                    sub_ctx.osr_exit_pc as usize,
                    frame_base,
                    sub_ctx.osr_exit_depth as usize,
                )
            });
            if (*ctx).unwind_pending == UNWIND_NONLOCAL {
                return 0;
            }
        }
        (*bc).fp = saved_fp as *mut c_void;
        (*ct).m_lisp_eval_depth = prev_depth;
        let pdl_now = ((*ct).m_specpdl as *mut u8).offset(saved_offset) as *mut specbinding;
        (*ct).m_specpdl_ptr = pdl_now;
        if !(*ctx).bytestr_epoch_ptr.is_null()
            && *(*ctx).bytestr_epoch_ptr != (*ctx).expected_bytestr_epoch
        {
            (*ctx).unwind_pending = UNWIND_DEOPT_BYTESTR;
        }
        res
    }
}

unsafe fn cold_tiny_lexical_ic(
    callee: Lisp_Object,
    target: Lisp_Object,
    template: ptrdiff_t,
) -> Option<JitCallSiteIc> {
    use crate::jit::{
        BC_LEAF_ADD_CONST_SLOT, BC_LEAF_ADD_IMM, BC_LEAF_IDENTITY, BC_LEAF_MUL_CONST_SLOT,
        BC_LEAF_SUB_CONST_SLOT, classify_bc_leaf, current_jit_ptr,
    };

    if template != 0x101 {
        return None;
    }
    // SAFETY: The caller resolved a live lexical closure on the active VM thread. The classifier
    // validates bytecode shape and slot indices. GC and registered bytecode writes advance the
    // guarded epoch before a cached constant slot can become stale.
    unsafe {
        let bytestr = AREF(target, CLOSURE_CODE as isize);
        let vector = AREF(target, CLOSURE_CONSTANTS as isize);
        if !STRINGP(bytestr) || STRING_MULTIBYTE(bytestr) || !VECTORP(vector) {
            return None;
        }
        let vectorp = fam_base(core::ptr::addr_of_mut!((*XVECTOR(vector)).contents));
        let (op, param) = classify_bc_leaf(template, bytestr, vector, SDATA(bytestr), vectorp);
        let (leaf_shape, leaf_param) = match op {
            BC_LEAF_IDENTITY => (TINY_LEAF_IDENTITY, 0),
            BC_LEAF_ADD_IMM => (TINY_LEAF_ADD_IMM, param << 2),
            BC_LEAF_ADD_CONST_SLOT => (TINY_LEAF_ADD_CONST_SLOT, vectorp.add(param as usize) as i64),
            BC_LEAF_SUB_CONST_SLOT => (TINY_LEAF_SUB_CONST_SLOT, vectorp.add(param as usize) as i64),
            BC_LEAF_MUL_CONST_SLOT => (TINY_LEAF_MUL_CONST_SLOT, vectorp.add(param as usize) as i64),
            _ => return None,
        };
        let jit = &mut *current_jit_ptr();
        jit.register_bytecode_string(bytestr);
        Some(JitCallSiteIc {
            expected_callee: callee as u64,
            expected_epoch: jit.function_def_epoch,
            kind: IC_KIND_LEX_LEAF,
            leaf_shape,
            leaf_param,
            ..JitCallSiteIc::EMPTY
        })
    }
}

unsafe extern "C" fn helper_call_ic_miss(
    ctx: *mut JitCallCtx,
    ic_idx: u64,
    fun_and_args: *mut u64,
    nargs: i64,
) -> u64 {
    // SAFETY: `fun_and_args` holds `[callee, arg0, ..., arg_{nargs-1}]` inside caller `call_scratch`;
    // `ctx.call_ics` remains valid until active JIT frames exit.
    unsafe {
        guard_jit_call(ctx, || {
            crate::jit::record_ic_miss();
            let slice = fun_and_args as *mut Lisp_Object;
            let callee = *slice;
            let args = slice.add(1);
            if !(*debug_on_next_call.as_mut_ptr())
                && !(*ctx).call_ics.is_null()
                && (0..=4).contains(&nargs)
            {
                let target = if BARE_SYMBOL_P(callee) {
                    (*XBARE_SYMBOL(callee)).u.s.function
                } else if CLOSUREP(callee) || SUBRP(callee) {
                    callee
                } else {
                    Qnil()
                };
                if SUBRP(target) {
                    let subr = XSUBR(target);
                    let mut kind = IC_KIND_GENERIC;
                    if nargs == 2 && (*subr).max_args as isize == MANY {
                        type ManyFn = unsafe extern "C-unwind" fn(isize, *mut Lisp_Object) -> Lisp_Object;
                        let entry = (*subr).function.aMANY.map(|f| f as usize);
                        kind = match entry {
                            Some(p) if p == (Flogand as ManyFn) as usize => IC_KIND_FIXNUM_AND,
                            Some(p) if p == (Flogior as ManyFn) as usize => IC_KIND_FIXNUM_OR,
                            Some(p) if p == (Flogxor as ManyFn) as usize => IC_KIND_FIXNUM_XOR,
                            _ => IC_KIND_GENERIC,
                        };
                    }
                    *(*ctx).call_ics.add(ic_idx as usize) = JitCallSiteIc {
                        expected_callee: callee as u64,
                        expected_epoch: crate::jit::current_function_def_epoch(),
                        kind,
                        ..JitCallSiteIc::EMPTY
                    };
                }
                if CLOSUREP(target) {
                    let tmpl = AREF(target, CLOSURE_ARGLIST as isize);
                    if FIXNUMP(tmpl) {
                        let args_template = XFIXNUM(tmpl);
                        let min_args = args_template & 0x7f;
                        let has_rest = (args_template & 0x80) != 0;
                        let max_args = (args_template >> 8) & 0x7f;
                        if !has_rest && min_args == max_args && nargs as isize == max_args {
                            // Cold targets reach bytecode entry via Ffuncall below,
                            // where they share the normal Tier 1 hotness counter.
                            let lookup = crate::jit::lookup_compiled_for_ic(target, args_template);
                            if let IcCompileLookup::Compiled(meta) = lookup {
                                let epoch_now = crate::jit::current_function_def_epoch();
                                let kind = if !meta.leaf_entry.is_null() {
                                    IC_KIND_LEX_LEAF
                                } else {
                                    IC_KIND_LEX_FULL
                                };
                                let ic_leaf_param = match meta.leaf_shape {
                                    TINY_LEAF_ADD_CONST_SLOT
                                    | TINY_LEAF_SUB_CONST_SLOT
                                    | TINY_LEAF_MUL_CONST_SLOT => {
                                        // SAFETY: `meta.vectorp` points into the live constants vector
                                        // and `meta.leaf_param` is a verified slot index `< ASIZE(vector)`.
                                        unsafe { meta.vectorp.add(meta.leaf_param as usize) as usize as i64 }
                                    }
                                    _ => meta.leaf_param,
                                };
                                let ic_ptr = (*ctx).call_ics.add(ic_idx as usize);
                                *ic_ptr = JitCallSiteIc {
                                    expected_callee: callee as u64,
                                    expected_epoch: epoch_now,
                                    target_closure: target as u64,
                                    full_entry: meta.full_entry as usize,
                                    leaf_entry: meta.leaf_entry as usize,
                                    target_call_ics: meta.call_ics_ptr,
                                    target_vectorp: meta.vectorp,
                                    dyn_sym_slot_ptr: core::ptr::null(),
                                    dyn_arg_sym: 0,
                                    leaf_param: ic_leaf_param,
                                    max_stack: meta.max_stack as u32,
                                    nargs: nargs as u16,
                                    kind,
                                    leaf_shape: meta.leaf_shape,
                                };
                                if !meta.leaf_entry.is_null() {
                                    if let Some(v) = invoke_leaf_entry(
                                        meta.leaf_entry as usize,
                                        args,
                                        nargs as ptrdiff_t,
                                        meta.vectorp,
                                    ) {
                                        return v;
                                    }
                                }
                            } else if let Some(ic) = cold_tiny_lexical_ic(callee, target, args_template) {
                                *(*ctx).call_ics.add(ic_idx as usize) = ic;
                            } else if matches!(lookup, IcCompileLookup::Rejected) {
                                // A rejected dispatch key cannot auto-promote. Keep normal
                                // call semantics and let the epoch guard refresh this result.
                                *(*ctx).call_ics.add(ic_idx as usize) = JitCallSiteIc {
                                    expected_callee: callee as u64,
                                    expected_epoch: crate::jit::current_function_def_epoch(),
                                    kind: IC_KIND_GENERIC,
                                    ..JitCallSiteIc::EMPTY
                                };
                            }
                        }
                    } else if nargs == 1
                        && CONSP(tmpl)
                        && NILP(XCDR(tmpl))
                        && STRINGP(AREF(target, CLOSURE_CODE as isize))
                    {
                        let arg_sym = XCAR(tmpl);
                        let const_vec = AREF(target, CLOSURE_CONSTANTS as isize);
                        if BARE_SYMBOL_P(arg_sym)
                            && VECTORP(const_vec)
                            && !BASE_EQ(arg_sym, Qand_rest())
                            && !BASE_EQ(arg_sym, Qand_optional())
                            && (((*XBARE_SYMBOL(arg_sym)).u.s.bits
                                & (SYMBOL_REDIRECT_MASK | SYMBOL_TRAPPED_WRITE_MASK))
                                == 0)
                        {
                            let vecp = fam_base(core::ptr::addr_of_mut!(
                                (*XVECTOR(const_vec)).contents
                            )) as *const u64;
                            if let Some((leaf_ptr, leaf_shape, leaf_param, dyn_sym_cidx)) =
                                crate::jit::lookup_or_compile_dyn_leaf_for_ic(target, arg_sym)
                            {
                                let ic_leaf_param = match leaf_shape {
                                    TINY_LEAF_ADD_CONST_SLOT
                                    | TINY_LEAF_SUB_CONST_SLOT
                                    | TINY_LEAF_MUL_CONST_SLOT => {
                                        // SAFETY: `leaf_param` is a verified constant slot index `< ASIZE(const_vec)`.
                                        unsafe { vecp.add(leaf_param as usize) as usize as i64 }
                                    }
                                    _ => leaf_param,
                                };
                                let dyn_sym_slot_ptr = dyn_sym_cidx.map_or(
                                    core::ptr::null(),
                                    // SAFETY: `dyn_sym_cidx` was verified `< ASIZE(const_vec)`.
                                    |cidx| unsafe { vecp.add(cidx) },
                                );
                                let epoch_now = crate::jit::current_function_def_epoch();
                                let ic_ptr = (*ctx).call_ics.add(ic_idx as usize);
                                *ic_ptr = JitCallSiteIc {
                                    expected_callee: callee as u64,
                                    expected_epoch: epoch_now,
                                    target_closure: target as u64,
                                    full_entry: 0,
                                    leaf_entry: leaf_ptr as usize,
                                    target_call_ics: core::ptr::null_mut(),
                                    target_vectorp: vecp,
                                    dyn_sym_slot_ptr,
                                    dyn_arg_sym: arg_sym as u64,
                                    leaf_param: ic_leaf_param,
                                    max_stack: 0,
                                    nargs: 1,
                                    kind: IC_KIND_DYN_LEAF,
                                    leaf_shape,
                                };
                                if let Some(v) = invoke_leaf_entry(leaf_ptr as usize, args, 1, vecp) {
                                    return v;
                                }
                            }
                        }
                    }
                }
            }
            crate::common::Ffuncall((nargs + 1) as ptrdiff_t, slice)
        })
    }
}

unsafe extern "C" fn helper_call_ic_full(
    ctx: *mut JitCallCtx,
    ic_idx: u64,
    fun_and_args: *mut u64,
    nargs: i64,
) -> u64 {
    // SAFETY: Caller already verified `expected_callee`, `expected_epoch`, and `!debug_on_next_call`;
    // `ic.target_call_ics` stays alive while any active JIT frame executes.
    unsafe {
        let ic = *(*ctx).call_ics.add(ic_idx as usize);
        if ic.full_entry == 0 || (*debug_on_next_call.as_mut_ptr()) {
            return helper_call_n(ctx, fun_and_args, nargs);
        }
        let target_fun = obj_from_u64(ic.target_closure);
        let args_ptr = fun_and_args.add(1);
        let entry: JitEntryFn = core::mem::transmute(ic.full_entry);
        let ct = *current_thread.as_mut_ptr();
        let bc = &raw mut (*ct).bc;
        let saved_fp = (*bc).fp as *mut bc_frame;
        let slot_count = (ic.max_stack as usize).max(nargs as usize).max(1);
        let frame_base: *mut Lisp_Object =
            fam_base(core::ptr::addr_of_mut!((*saved_fp).next_stack));
        let fp: *mut bc_frame = frame_base.offset(slot_count as isize) as *mut bc_frame;

        if core::ptr::addr_of_mut!((*fp).next_stack) as *const core::ffi::c_char
            > (*bc).stack_end as *const core::ffi::c_char
        {
            return guard_jit_call(ctx, || {
                error(c"Bytecode stack overflow".as_ptr());
            });
        }

        let depth_left = (*ctx).depth_left.saturating_sub(1);
        if depth_left == 0 {
            return guard_jit_call(ctx, || {
                error(c"Lisp nesting exceeds `max-lisp-eval-depth'".as_ptr());
            });
        }

        let pdl = (*ct).m_specpdl_ptr;
        let saved_offset = (pdl as isize) - ((*ct).m_specpdl as isize);
        let next_pdl = pdl.add(1);
        if next_pdl == (*ct).m_specpdl_end {
            return helper_call_n(ctx, fun_and_args, nargs);
        }

        let prev_depth = (*ct).m_lisp_eval_depth;
        (*ct).m_lisp_eval_depth = prev_depth + 1;
        (*pdl).bt.kind = SPECPDL_BACKTRACE as u8;
        (*pdl).bt.debug_on_exit = 0;
        (*pdl).bt.function = obj_from_u64(ic.expected_callee);
        (*pdl).bt.args = args_ptr as *mut Lisp_Object;
        (*pdl).bt.nargs = nargs as ptrdiff_t;
        (*ct).m_specpdl_ptr = next_pdl;

        if nargs > 0 {
            core::ptr::copy_nonoverlapping(args_ptr as *const Lisp_Object, frame_base, nargs as usize);
        }
        for i in nargs as usize..slot_count {
            *frame_base.add(i) = Qnil();
        }
        (*fp).fun = target_fun;
        (*fp).saved_top = std::ptr::null_mut();
        (*fp).saved_pc = std::ptr::null();
        (*fp).saved_fp = saved_fp;
        (*bc).fp = fp as *mut c_void;

        let self_sym = if BARE_SYMBOL_P(obj_from_u64(ic.expected_callee)) {
            ic.expected_callee
        } else {
            0
        };
        let mut sub_ctx = JitCallCtx {
            fun: ic.target_closure,
            vectorp: ic.target_vectorp,
            helpers: (*ctx).helpers,
            sp_slots: frame_base as *mut u64,
            bc_ptr: bc as *mut c_void,
            max_stack: slot_count,
            quit_counter: (*ctx).quit_counter.wrapping_add(1),
            unwind_pending: UNWIND_NONE,
            qt_val: (*ctx).qt_val,
            depth_left,
            _pad: 0,
            self_entry: ic.full_entry,
            self_sym,
            expected_epoch: ic.expected_epoch,
            epoch_ptr: (*ctx).epoch_ptr,
            call_ics: ic.target_call_ics,
            lispsym_base: (*ctx).lispsym_base,
            qunbound_val: (*ctx).qunbound_val,
            debug_on_next_call_ptr: (*ctx).debug_on_next_call_ptr,
            osr_exit_kind: OSR_EXIT_RETURN,
            osr_exit_depth: 0,
            osr_exit_pc: 0,
            expected_bytestr_epoch: crate::jit::current_bytestr_mutation_epoch(),
            bytestr_epoch_ptr: (*ctx).bytestr_epoch_ptr,
        };

        if (sub_ctx.quit_counter & 0x3ff) == 0 {
            let _ = helper_safepoint(&raw mut sub_ctx);
            if sub_ctx.unwind_pending == UNWIND_NONLOCAL {
                (*ctx).unwind_pending = UNWIND_NONLOCAL;
                return 0;
            }
            if sub_ctx.unwind_pending == UNWIND_DEOPT_BYTESTR {
                sub_ctx.unwind_pending = UNWIND_NONE;
                sub_ctx.osr_exit_kind = OSR_EXIT_CONTINUE;
                sub_ctx.osr_exit_pc = 0;
                sub_ctx.osr_exit_depth = nargs as u32;
            }
        }

        crate::jit::record_jit_hit();
        let mut res = if sub_ctx.osr_exit_kind == OSR_EXIT_CONTINUE {
            0
        } else {
            entry(&raw mut sub_ctx, args_ptr, nargs)
        };
        if sub_ctx.unwind_pending == UNWIND_NONLOCAL {
            (*ctx).unwind_pending = UNWIND_NONLOCAL;
            return 0;
        }
        if sub_ctx.osr_exit_kind == OSR_EXIT_CONTINUE {
            res = guard_jit_call(ctx, || {
                crate::bytecode::exec_byte_code_resume(
                    target_fun,
                    sub_ctx.osr_exit_pc as usize,
                    frame_base,
                    sub_ctx.osr_exit_depth as usize,
                )
            });
            if (*ctx).unwind_pending == UNWIND_NONLOCAL {
                return 0;
            }
        }
        (*bc).fp = saved_fp as *mut c_void;
        (*ct).m_lisp_eval_depth = prev_depth;
        let pdl_now = ((*ct).m_specpdl as *mut u8).offset(saved_offset) as *mut specbinding;
        if backtrace_debug_on_exit(pdl_now) {
            res = guard_jit_call(ctx, || {
                crate::bytecode::bc_debug_on_exit(obj_from_u64(res))
            });
            if (*ctx).unwind_pending == UNWIND_NONLOCAL {
                return 0;
            }
        }
        (*ct).m_specpdl_ptr = pdl_now;
        if !(*ctx).bytestr_epoch_ptr.is_null()
            && *(*ctx).bytestr_epoch_ptr != (*ctx).expected_bytestr_epoch
        {
            (*ctx).unwind_pending = UNWIND_DEOPT_BYTESTR;
        }
        res
    }
}

unsafe extern "C" fn helper_concat_n(ctx: *mut JitCallCtx, ptr: *mut u64, n: i64) -> u64 {
    // SAFETY: Active Lisp thread with `n` string/sequence args at `ptr`.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fconcat(n as ptrdiff_t, ptr as *mut Lisp_Object)
        })
    }
}

unsafe extern "C" fn helper_substring(ctx: *mut JitCallCtx, s: u64, from: u64, to: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fsubstring(obj_from_u64(s), obj_from_u64(from), obj_from_u64(to))
        })
    }
}

unsafe extern "C" fn helper_symbol_value(ctx: *mut JitCallCtx, s: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || crate::common::Fsymbol_value(obj_from_u64(s)))
    }
}

unsafe extern "C" fn helper_symbol_function(ctx: *mut JitCallCtx, s: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || crate::common::Fsymbol_function(obj_from_u64(s)))
    }
}

unsafe extern "C" fn helper_set_fn(ctx: *mut JitCallCtx, s: u64, v: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fset(obj_from_u64(s), obj_from_u64(v))
        })
    }
}

unsafe extern "C" fn helper_fset_fn(ctx: *mut JitCallCtx, s: u64, v: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Ffset(obj_from_u64(s), obj_from_u64(v))
        })
    }
}

unsafe extern "C" fn helper_get_prop(ctx: *mut JitCallCtx, s: u64, p: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Fget(obj_from_u64(s), obj_from_u64(p))
        })
    }
}

unsafe extern "C" fn helper_buffer_op0(ctx: *mut JitCallCtx, op: u64) -> u64 {
    // SAFETY: Active Lisp thread with valid current buffer.
    unsafe {
        guard_jit_call(ctx, || match op {
            BUF_OP0_POINT => make_fixed_natnum(PT!()),
            BUF_OP0_POINT_MIN => make_fixed_natnum(BEGV!()),
            BUF_OP0_POINT_MAX => make_fixed_natnum(ZV!()),
            BUF_OP0_FOLLOWING_CHAR => crate::common::Ffollowing_char(),
            BUF_OP0_PRECEDING_CHAR => crate::common::Fprevious_char(),
            BUF_OP0_EOLP => crate::common::Feolp(),
            BUF_OP0_EOBP => crate::common::Feobp(),
            BUF_OP0_BOLP => crate::common::Fbolp(),
            BUF_OP0_BOBP => crate::common::Fbobp(),
            BUF_OP0_CURRENT_BUFFER => crate::common::Fcurrent_buffer(),
            _ => make_fixed_natnum(current_column()),
        })
    }
}

unsafe extern "C" fn helper_buffer_op1(ctx: *mut JitCallCtx, op: u64, arg: u64) -> u64 {
    // SAFETY: Active Lisp thread.
    unsafe {
        guard_jit_call(ctx, || {
            let v = obj_from_u64(arg);
            match op {
                BUF_OP1_GOTO_CHAR => crate::common::Fgoto_char(v),
                BUF_OP1_CHAR_AFTER => crate::common::Fchar_after(v),
                BUF_OP1_SET_BUFFER => crate::common::Fset_buffer(v),
                _ => crate::common::Findent_to(v, Qnil()),
            }
        })
    }
}

unsafe extern "C" fn helper_insert_n(ctx: *mut JitCallCtx, ptr: *mut u64, n: i64) -> u64 {
    // SAFETY: Active Lisp thread with `n` args at `ptr`.
    unsafe {
        guard_jit_call(ctx, || {
            crate::common::Finsert(n as ptrdiff_t, ptr as *mut Lisp_Object)
        })
    }
}

/// Read candidate branch destinations without hashing keys or invoking Lisp.
///
/// The caller supplies an object from the live constant vector on its VM thread.
pub(super) unsafe fn snapshot_switch_targets(table: u64) -> Option<Vec<usize>> {
    let table = obj_from_u64(table);
    if !HASH_TABLE_P(table) {
        return None;
    }
    let h = XHASH_TABLE(table);
    // SAFETY: The checked hash table belongs to the calling VM thread. Only
    // branch offsets are retained. The live table is read again at execution.
    unsafe {
        let test = (*h).test;
        if test != crate::fns::hashtest_eq.as_ptr()
            && test != crate::fns::hashtest_eql.as_ptr()
            && test != crate::fns::hashtest_equal.as_ptr()
        {
            return None;
        }
        let mut targets: Vec<usize> = hash_table_collect_pairs(table)
            .into_iter()
            .map(|(_, target)| {
                if FIXNUMP(target) {
                    usize::try_from(XFIXNUM(target)).ok()
                } else {
                    None
                }
            })
            .collect::<Option<_>>()?;
        targets.sort_unstable();
        targets.dedup();
        Some(targets)
    }
}

unsafe extern "C" fn helper_switch_target(_ctx: *mut JitCallCtx, key: u64, table: u64) -> u64 {
    let table = obj_from_u64(table);
    let key = obj_from_u64(key);
    if !HASH_TABLE_P(table) {
        return SWITCH_DEOPT;
    }
    let h = XHASH_TABLE(table);
    // SAFETY: Operands are live on the owning VM thread. Built-in eq/eql and
    // scalar equal neither call Lisp nor reach a GC or quit safepoint here.
    unsafe {
        let test = (*h).test;
        let can_lookup = if test == crate::fns::hashtest_eq.as_ptr()
            || test == crate::fns::hashtest_eql.as_ptr()
        {
            true
        } else {
            test == crate::fns::hashtest_equal.as_ptr()
                && (STRINGP(key) || BARE_SYMBOL_P(key) || FIXNUMP(key)
                    || FLOATP(key) || BIGNUMP(key))
        };
        if !can_lookup {
            return SWITCH_DEOPT;
        }
        match crate::bytecode::bc_switch_lookup(h, key) {
            None => SWITCH_FALLTHROUGH,
            Some(target) if FIXNUMP(target) && XFIXNUM(target) >= 0 => XFIXNUM(target) as u64,
            Some(_) => SWITCH_DEOPT,
        }
    }
}

static HELPER_TABLE: JitHelperTable = JitHelperTable {
    safepoint: helper_safepoint,
    arith_bin: helper_arith_bin,
    arith_un: helper_arith_un,
    cmp_slow: helper_cmp_slow,
    eq_slow: helper_eq_slow,
    equal: helper_equal,
    cons: helper_cons,
    car_slow: helper_car_slow,
    cdr_slow: helper_cdr_slow,
    list_n: helper_list_n,
    length: helper_length,
    aref: helper_aref,
    aset: helper_aset,
    nth: helper_nth,
    memq: helper_memq,
    varref: helper_varref,
    varset: helper_varset,
    varbind: helper_varbind,
    unbind: helper_unbind,
    save_excursion: helper_save_excursion,
    save_current_buffer: helper_save_current_buffer,
    save_restriction: helper_save_restriction,
    setcar: helper_setcar,
    setcdr: helper_setcdr,
    nreverse: helper_nreverse,
    nconc: helper_nconc,
    integerp: helper_integerp,
    numberp: helper_numberp,
    call_n: helper_call_n,
    call_self: helper_call_self,
    call_ic_miss: helper_call_ic_miss,
    call_ic_full: helper_call_ic_full,
    concat_n: helper_concat_n,
    substring: helper_substring,
    symbol_value: helper_symbol_value,
    symbol_function: helper_symbol_function,
    set_fn: helper_set_fn,
    fset_fn: helper_fset_fn,
    get_prop: helper_get_prop,
    buffer_op0: helper_buffer_op0,
    buffer_op1: helper_buffer_op1,
    insert_n: helper_insert_n,
    switch_target: helper_switch_target,
};

struct ActiveJitFrameGuard;

impl ActiveJitFrameGuard {
    #[inline(always)]
    fn enter() -> Self {
        crate::jit::enter_active_jit_frame();
        Self
    }
}

impl Drop for ActiveJitFrameGuard {
    #[inline(always)]
    fn drop(&mut self) {
        crate::jit::leave_active_jit_frame();
    }
}

/// Invoke a zero-frame register-ABI pure leaf entry (`FastLeafFn`).
///
/// Returns `None` when the leaf bails out on a non-fixnum operand or 62-bit overflow.
#[inline(always)]
pub unsafe fn invoke_leaf_entry(
    leaf_entry: usize,
    args: *const Lisp_Object,
    nargs: ptrdiff_t,
    vectorp: *const u64,
) -> Option<Lisp_Object> {
    if leaf_entry == 0 || !(0..=4).contains(&nargs) {
        return None;
    }
    // SAFETY: Caller passes a valid `FastLeafFn` code pointer, `nargs <= 4` readable
    // `Lisp_Object` slots, and a valid live constants vector pointer `vectorp`.
    unsafe {
        let leaf: FastLeafFn = core::mem::transmute(leaf_entry);
        let a0 = if nargs > 0 { *args as u64 } else { 0 };
        let a1 = if nargs > 1 { *args.add(1) as u64 } else { 0 };
        let a2 = if nargs > 2 { *args.add(2) as u64 } else { 0 };
        let a3 = if nargs > 3 { *args.add(3) as u64 } else { 0 };
        let mut fallback: u8 = 0;
        let res = leaf(a0, a1, a2, a3, &raw mut fallback, Qt() as u64, vectorp);
        if fallback == 0 {
            crate::jit::record_leaf_hit();
            Some(res as usize as Lisp_Object)
        } else {
            None
        }
    }
}

/// Invoke a compiled Cranelift Tier 1 function safely within a GC-rooted `bc_frame`
/// in `bc_thread_state`, handling argument validation and propagating any pending `NonLocalExit`.
pub unsafe fn invoke_jit_entry(
    entry: JitEntryFn,
    fun: Lisp_Object,
    args_template: ptrdiff_t,
    nargs: ptrdiff_t,
    args: *mut Lisp_Object,
    self_sym: Option<Lisp_Object>,
    call_ics: *mut JitCallSiteIc,
) -> Lisp_Object {
    // SAFETY: Executed on active Lisp thread under VM lock; pushes a genuine `bc_frame` onto
    // `(*ct).bc` so `mark_bytecode` sees `sp_slots` cleanly during any nested GC cycle.
    unsafe {
        let _frame_guard = ActiveJitFrameGuard::enter();
        let ct = *current_thread.as_mut_ptr();
        let bc = &raw mut (*ct).bc;
        let vector = AREF(fun, CLOSURE_CONSTANTS as isize);
        let max_stack = XFIXNAT(AREF(fun, CLOSURE_STACK_DEPTH as isize)).max(1) as usize;
        let max_args = ((args_template >> 8) & 0x7f) as usize;
        let slot_count = max_stack.max(max_args).max(1);

        let saved_fp = (*bc).fp as *mut bc_frame;
        let frame_base: *mut Lisp_Object =
            fam_base(core::ptr::addr_of_mut!((*saved_fp).next_stack));
        let fp: *mut bc_frame = frame_base.offset(slot_count as isize) as *mut bc_frame;
        if core::ptr::addr_of_mut!((*fp).next_stack) as *const core::ffi::c_char
            > (*bc).stack_end as *const core::ffi::c_char
        {
            error(c"Bytecode stack overflow".as_ptr());
        }

        let actual_nargs = if args_template == ((nargs << 8) | nargs) && nargs >= 0 {
            if nargs > 0 {
                core::ptr::copy_nonoverlapping(args, frame_base, nargs as usize);
            }
            for i in nargs as usize..slot_count {
                *frame_base.add(i) = Qnil();
            }
            nargs
        } else {
            for i in 0..slot_count {
                *frame_base.add(i) = Qnil();
            }
            let arg_top = crate::bytecode::bc_setup_frame_args(frame_base, args_template, nargs, args);
            arg_top.offset_from(frame_base) + 1
        };

        (*fp).fun = fun;
        (*fp).saved_top = std::ptr::null_mut();
        (*fp).saved_pc = std::ptr::null();
        (*fp).saved_fp = saved_fp;
        (*bc).fp = fp as *mut c_void;

        let vectorp = fam_base(core::ptr::addr_of_mut!((*XVECTOR(vector)).contents)) as *const u64;
        let depth_left = (*max_lisp_eval_depth.as_mut_ptr())
            .saturating_sub((*ct).m_lisp_eval_depth as EMACS_INT)
            .max(1) as u32;
        let mut ctx = JitCallCtx {
            fun: fun as u64,
            vectorp,
            helpers: &raw const HELPER_TABLE,
            sp_slots: frame_base as *mut u64,
            bc_ptr: bc as *mut c_void,
            max_stack: slot_count,
            quit_counter: 1,
            unwind_pending: 0,
            qt_val: Qt() as u64,
            depth_left,
            _pad: 0,
            self_entry: entry as usize,
            self_sym: self_sym.map(|s| s as u64).unwrap_or(0),
            expected_epoch: crate::jit::current_function_def_epoch(),
            epoch_ptr: crate::jit::function_def_epoch_ptr(),
            call_ics,
            lispsym_base: lispsym.as_mut_ptr() as usize,
            qunbound_val: Qunbound() as u64,
            debug_on_next_call_ptr: debug_on_next_call.as_ptr(),
            osr_exit_kind: OSR_EXIT_RETURN,
            osr_exit_depth: 0,
            osr_exit_pc: 0,
            expected_bytestr_epoch: crate::jit::current_bytestr_mutation_epoch(),
            bytestr_epoch_ptr: crate::jit::bytestr_mutation_epoch_ptr(),
        };

        let result = entry(&raw mut ctx, frame_base as *const u64, actual_nargs as i64);
        if ctx.unwind_pending == UNWIND_NONLOCAL {
            // `unwind_to_catch` (or host exit) already restored `(*bc).fp`, `m_specpdl_ptr`,
            // and `m_lisp_eval_depth` to the target handler; do NOT overwrite `(*bc).fp`.
            check_and_propagate_comp_native_exit();
        }
        if ctx.osr_exit_kind == OSR_EXIT_CONTINUE {
            let resumed = crate::bytecode::exec_byte_code_resume(
                fun,
                ctx.osr_exit_pc as usize,
                frame_base,
                ctx.osr_exit_depth as usize,
            );
            (*bc).fp = saved_fp as *mut c_void;
            return resumed;
        }
        (*bc).fp = saved_fp as *mut c_void;
        result as usize as Lisp_Object
    }
}

/// Execute a compiled OSR loop entry directly inside caller's live `bc_frame`,
/// returning either a function return value (`OsrExit::Return`) or a bytecode continuation point.
pub unsafe fn invoke_jit_osr_entry(
    entry: OsrEntryFn,
    fun: Lisp_Object,
    vectorp: *const u64,
    frame_base: *mut Lisp_Object,
    sp_depth: usize,
    max_stack: usize,
    call_ics: *mut JitCallSiteIc,
) -> super::OsrExit {
    // SAFETY: Caller is executing `fun` inside `exec_byte_code` with live `bc_frame` spanning `frame_base[0..slot_count]`.
    unsafe {
        let _frame_guard = ActiveJitFrameGuard::enter();
        let ct = *current_thread.as_mut_ptr();
        let bc = &raw mut (*ct).bc;
        let slot_count = max_stack.max(sp_depth).max(1);
        for i in sp_depth..slot_count {
            *frame_base.add(i) = Qnil();
        }
        let depth_left = (*max_lisp_eval_depth.as_mut_ptr())
            .saturating_sub((*ct).m_lisp_eval_depth as EMACS_INT)
            .max(1) as u32;
        let mut ctx = JitCallCtx {
            fun: fun as u64,
            vectorp,
            helpers: &raw const HELPER_TABLE,
            sp_slots: frame_base as *mut u64,
            bc_ptr: bc as *mut c_void,
            max_stack: slot_count,
            quit_counter: 1,
            unwind_pending: 0,
            qt_val: Qt() as u64,
            depth_left,
            _pad: 0,
            self_entry: 0,
            self_sym: 0,
            expected_epoch: crate::jit::current_function_def_epoch(),
            epoch_ptr: crate::jit::function_def_epoch_ptr(),
            call_ics,
            lispsym_base: lispsym.as_mut_ptr() as usize,
            qunbound_val: Qunbound() as u64,
            debug_on_next_call_ptr: debug_on_next_call.as_ptr(),
            osr_exit_kind: OSR_EXIT_RETURN,
            osr_exit_depth: sp_depth as u32,
            osr_exit_pc: 0,
            expected_bytestr_epoch: crate::jit::current_bytestr_mutation_epoch(),
            bytestr_epoch_ptr: crate::jit::bytestr_mutation_epoch_ptr(),
        };
        let res = entry(&raw mut ctx);
        if ctx.unwind_pending == UNWIND_NONLOCAL {
            check_and_propagate_comp_native_exit();
        }
        if ctx.osr_exit_kind == OSR_EXIT_CONTINUE {
            super::OsrExit::Continue {
                next_pc: ctx.osr_exit_pc as usize,
                new_depth: ctx.osr_exit_depth as usize,
            }
        } else {
            super::OsrExit::Return(res as usize as Lisp_Object)
        }
    }
}
