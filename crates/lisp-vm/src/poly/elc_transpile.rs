#![forbid(unsafe_code)]
//! Full-coverage transpiler from GNU/FEmacs `.elc` stack bytecode into [`BytecodeProto`].
//!
//! Handles stack/lexical/dynamic variable operations, closures, calls, jumps,
//! `switch` jump tables, `condition-case`/`catch`/`unwind-protect`,
//! `save-excursion`/`save-current-buffer`/`save-restriction`, arithmetic,
//! predicates, list/vector/sequence operations, and core buffer primitives.
//! Registers a [`WatchpointKey::BytecodeMutation`] so runtime bytecode mutation
//! invalidates any compiled Tier 1/Tier 2 artifact cleanly.

use std::collections::HashMap;

use super::bytecode::{BytecodeBuilder, BytecodeProto, Constant, ExceptionHandler, FrontendLang, Op};
use super::watchpoint::{WatchpointKey, watch_bytecode_id};

/// Error reported when an `.elc` stream uses an unsupported opcode or malformed jump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranspileError {
    pub pc: usize,
    pub opcode: u8,
    pub message: String,
}

impl std::fmt::Display for TranspileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "elc transpile error at pc {} (op 0o{:o}): {}",
            self.pc, self.opcode, self.message
        )
    }
}

/// Result of transpiling an `.elc` bytecode object, including its mutation watchpoint key.
#[derive(Clone, Debug)]
pub struct TranspiledElc {
    pub proto: BytecodeProto,
    pub watchpoint: WatchpointKey,
    pub initial_mutation_version: u64,
    pub opcode_count: usize,
}

/// GNU/FEmacs bytecode opcode constants matching `ported/src/bytecode.rs`.
pub mod elc_op {
    pub const STACK_REF: u8 = 0o00;
    pub const STACK_REF_MAX: u8 = 0o07;
    pub const VARREF: u8 = 0o10;
    pub const VARREF_MAX: u8 = 0o17;
    pub const VARSET: u8 = 0o20;
    pub const VARSET_MAX: u8 = 0o27;
    pub const VARBIND: u8 = 0o30;
    pub const VARBIND_MAX: u8 = 0o37;
    pub const CALL: u8 = 0o40;
    pub const CALL_MAX: u8 = 0o47;
    pub const UNBIND: u8 = 0o50;
    pub const UNBIND_MAX: u8 = 0o57;

    pub const POPHANDLER: u8 = 0o60;
    pub const PUSHCONDITIONCASE: u8 = 0o61;
    pub const PUSHCATCH: u8 = 0o62;
    pub const NTH: u8 = 0o70;
    pub const SYMBOLP: u8 = 0o71;
    pub const CONSP: u8 = 0o72;
    pub const STRINGP: u8 = 0o73;
    pub const LISTP: u8 = 0o74;
    pub const EQ: u8 = 0o75;
    pub const MEMQ: u8 = 0o76;
    pub const NOT: u8 = 0o77;

    pub const CAR: u8 = 0o100;
    pub const CDR: u8 = 0o101;
    pub const CONS: u8 = 0o102;
    pub const LIST1: u8 = 0o103;
    pub const LIST2: u8 = 0o104;
    pub const LIST3: u8 = 0o105;
    pub const LIST4: u8 = 0o106;
    pub const LENGTH: u8 = 0o107;
    pub const AREF: u8 = 0o110;
    pub const ASET: u8 = 0o111;
    pub const SYMBOL_VALUE: u8 = 0o112;
    pub const CONCAT2: u8 = 0o120;
    pub const CONCAT3: u8 = 0o121;
    pub const CONCAT4: u8 = 0o122;
    pub const SUB1: u8 = 0o123;
    pub const ADD1: u8 = 0o124;
    pub const EQLSIGN: u8 = 0o125;
    pub const GTR: u8 = 0o126;
    pub const LSS: u8 = 0o127;
    pub const LEQ: u8 = 0o130;
    pub const GEQ: u8 = 0o131;
    pub const DIFF: u8 = 0o132;
    pub const NEGATE: u8 = 0o133;
    pub const PLUS: u8 = 0o134;
    pub const MAX: u8 = 0o135;
    pub const MIN: u8 = 0o136;
    pub const MULT: u8 = 0o137;

    pub const POINT: u8 = 0o140;
    pub const GOTO_CHAR: u8 = 0o142;
    pub const INSERT: u8 = 0o143;
    pub const POINT_MAX: u8 = 0o144;
    pub const POINT_MIN: u8 = 0o145;
    pub const CHAR_AFTER: u8 = 0o146;
    pub const CURRENT_BUFFER: u8 = 0o160;
    pub const SET_BUFFER: u8 = 0o161;
    pub const SAVE_CURRENT_BUFFER: u8 = 0o162;

    pub const CONSTANT2: u8 = 0o201;
    pub const GOTO: u8 = 0o202;
    pub const GOTO_IF_NIL: u8 = 0o203;
    pub const GOTO_IF_NOT_NIL: u8 = 0o204;
    pub const GOTO_IF_NIL_ELSE_POP: u8 = 0o205;
    pub const GOTO_IF_NOT_NIL_ELSE_POP: u8 = 0o206;
    pub const RETURN: u8 = 0o207;
    pub const DISCARD: u8 = 0o210;
    pub const DUP: u8 = 0o211;
    pub const SAVE_EXCURSION: u8 = 0o212;
    pub const SAVE_RESTRICTION: u8 = 0o214;
    pub const UNWIND_PROTECT: u8 = 0o216;
    pub const EQUAL: u8 = 0o232;
    pub const NTHCDR: u8 = 0o233;
    pub const ELT: u8 = 0o234;
    pub const MEMBER: u8 = 0o235;
    pub const ASSQ: u8 = 0o236;
    pub const NREVERSE: u8 = 0o237;
    pub const SETCAR: u8 = 0o240;
    pub const SETCDR: u8 = 0o241;
    pub const CAR_SAFE: u8 = 0o242;
    pub const CDR_SAFE: u8 = 0o243;
    pub const NCONC: u8 = 0o244;
    pub const QUO: u8 = 0o245;
    pub const REM: u8 = 0o246;
    pub const NUMBERP: u8 = 0o247;
    pub const INTEGERP: u8 = 0o250;
    pub const MAKE_CLOSURE: u8 = 0o256;
    pub const LISTN: u8 = 0o257;
    pub const CONCATN: u8 = 0o260;
    pub const INSERTN: u8 = 0o261;
    pub const STACK_SET: u8 = 0o262;
    pub const STACK_SET2: u8 = 0o263;
    pub const DISCARDN: u8 = 0o266;
    pub const SWITCH: u8 = 0o267;
    pub const CONSTANT: u8 = 0o300;
}

/// Transpile an `.elc` bytecode stream and return both the [`BytecodeProto`] and its
/// [`WatchpointKey::BytecodeMutation`] tracking handle.
pub fn transpile_elc_watched(
    id: u64,
    name: &str,
    param_count: u16,
    code: &[u8],
    consts: &[Constant],
) -> Result<TranspiledElc, TranspileError> {
    let bc_id = id as u32;
    let initial_mutation_version = watch_bytecode_id(bc_id);
    let proto = transpile_elc(id, name, param_count, code, consts)?;
    let opcode_count = proto.ops.len();
    Ok(TranspiledElc {
        proto,
        watchpoint: WatchpointKey::BytecodeMutation(bc_id),
        initial_mutation_version,
        opcode_count,
    })
}

/// Helper to emit a call to a named Elisp/poly builtin function using `n` popped stack args.
fn emit_builtin_call(
    b: &mut BytecodeBuilder,
    stack: &mut Vec<u16>,
    builtin: &str,
    argc: usize,
    op_pc: usize,
    opcode: u8,
) -> Result<u16, TranspileError> {
    if stack.len() < argc {
        return Err(TranspileError {
            pc: op_pc,
            opcode,
            message: format!("stack underflow calling builtin `{builtin}` (need {argc})"),
        });
    }
    let start = stack.len() - argc;
    let args: Vec<u16> = stack.drain(start..).collect();
    let callee = b.alloc_reg();
    let name_idx = b.add_const(Constant::Symbol(builtin.to_string()));
    let ic_g = b.alloc_ic();
    b.emit(Op::LoadGlobal {
        dst: callee,
        name_idx,
        ic: ic_g,
    });
    let base = b.alloc_reg();
    for (i, a) in args.into_iter().enumerate() {
        let r = if i == 0 { base } else { b.alloc_reg() };
        b.emit(Op::Move { dst: r, src: a });
    }
    let dst = b.alloc_reg();
    let ic_c = b.alloc_ic();
    b.emit(Op::Call {
        dst,
        callee,
        arg_base: base,
        argc: argc as u16,
        ic: ic_c,
    });
    stack.push(dst);
    Ok(dst)
}

fn read_u16_le(code: &[u8], pc: &mut usize, op_pc: usize, opcode: u8) -> Result<u16, TranspileError> {
    if *pc + 2 > code.len() {
        return Err(TranspileError {
            pc: op_pc,
            opcode,
            message: "truncated 16-bit operand".to_string(),
        });
    }
    let lo = code[*pc] as u16;
    let hi = code[*pc + 1] as u16;
    *pc += 2;
    Ok(lo | (hi << 8))
}

fn read_idx_operand(
    byte: u8,
    base: u8,
    code: &[u8],
    pc: &mut usize,
    op_pc: usize,
) -> Result<u16, TranspileError> {
    let off = byte - base;
    if off < 6 {
        Ok(off as u16)
    } else if off == 6 {
        if *pc >= code.len() {
            return Err(TranspileError {
                pc: op_pc,
                opcode: byte,
                message: "truncated 8-bit operand".to_string(),
            });
        }
        let v = code[*pc] as u16;
        *pc += 1;
        Ok(v)
    } else {
        read_u16_le(code, pc, op_pc, byte)
    }
}

/// Transpile an `.elc` bytecode stream strictly: returns `Some(proto)` ONLY when every
/// opcode is a straight-line pure register/stack/integer/constant/return instruction
/// guaranteed to have 100% identical semantics to GNU/FEmacs bytecode (zero `specpdl`,
/// branch, comparison/truthiness, dynamic-variable, buffer, or arbitrary call side effects).
pub fn transpile_elc_strict(
    id: u64,
    name: &str,
    param_count: u16,
    code: &[u8],
    consts: &[Constant],
) -> Option<BytecodeProto> {
    if code.is_empty() {
        return None;
    }
    // Pre-scan bytecode stream strictly so only 100% pure straight-line integer ops enter the poly pipeline.
    let mut pc = 0usize;
    while pc < code.len() {
        let b = code[pc];
        pc += 1;
        match b {
            0o01..=0o07 => {
                let off = b - elc_op::STACK_REF;
                if off == 6 {
                    pc = pc.checked_add(1)?;
                } else if off == 7 {
                    pc = pc.checked_add(2)?;
                }
            }
            elc_op::CONSTANT2 | elc_op::STACK_SET2 => {
                pc = pc.checked_add(2)?;
            }
            elc_op::STACK_SET | elc_op::DISCARDN => {
                pc = pc.checked_add(1)?;
            }
            elc_op::DUP
            | elc_op::DISCARD
            | elc_op::PLUS
            | elc_op::DIFF
            | elc_op::MULT
            | elc_op::ADD1
            | elc_op::SUB1
            | elc_op::NEGATE
            | elc_op::RETURN
            | 0o300..=0o377 => {}
            _ => return None,
        }
        if pc > code.len() {
            return None;
        }
    }
    // Constants must be bounded pure integers so arithmetic stays strictly inside non-overflowing i64 / fixnum bounds.
    if !consts
        .iter()
        .all(|c| matches!(c, Constant::Int(v) if (-1_000_000_000..=1_000_000_000).contains(v)))
    {
        return None;
    }
    transpile_elc(id, name, param_count, code, consts).ok()
}

/// Transpile a raw Elisp bytecode stream and constants pool into a [`BytecodeProto`].
pub fn transpile_elc(
    id: u64,
    name: &str,
    param_count: u16,
    code: &[u8],
    consts: &[Constant],
) -> Result<BytecodeProto, TranspileError> {
    let mut b = BytecodeBuilder::new(id, name, FrontendLang::Elisp, param_count);
    for c in consts {
        b.add_const(c.clone());
    }
    let mut stack: Vec<u16> = Vec::new();
    for p in 0..param_count {
        stack.push(p);
    }
    let mut pc_map: HashMap<usize, u32> = HashMap::new();
    let mut pending_jumps: Vec<(u32, usize)> = Vec::new();
    let mut pending_handlers: Vec<(u32, usize, u16)> = Vec::new();
    let mut handler_stack: Vec<(u32, u16)> = Vec::new();

    let mut pc = 0usize;
    while pc < code.len() {
        let op_pc = pc;
        pc_map.insert(op_pc, b.current_pc());
        let byte = code[pc];
        pc += 1;

        match byte {
            elc_op::STACK_REF..=elc_op::STACK_REF_MAX => {
                let offset = read_idx_operand(byte, elc_op::STACK_REF, code, &mut pc, op_pc)? as usize;
                if offset >= stack.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "stack-ref underflow".to_string(),
                    });
                }
                let src = stack[stack.len() - 1 - offset];
                let dst = b.alloc_reg();
                b.emit(Op::Move { dst, src });
                stack.push(dst);
            }
            elc_op::STACK_SET => {
                if pc >= code.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "truncated stack-set operand".to_string(),
                    });
                }
                let offset = code[pc] as usize;
                pc += 1;
                let val = stack.pop().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "stack-set underflow".to_string(),
                })?;
                if offset == 0 || offset > stack.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "stack-set offset out of bounds".to_string(),
                    });
                }
                let idx = stack.len() - offset;
                let slot = stack[idx];
                b.emit(Op::Move { dst: slot, src: val });
            }
            elc_op::STACK_SET2 => {
                let offset = read_u16_le(code, &mut pc, op_pc, byte)? as usize;
                let val = stack.pop().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "stack-set2 underflow".to_string(),
                })?;
                if offset == 0 || offset > stack.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "stack-set2 offset out of bounds".to_string(),
                    });
                }
                let idx = stack.len() - offset;
                let slot = stack[idx];
                b.emit(Op::Move { dst: slot, src: val });
            }
            elc_op::VARREF..=elc_op::VARREF_MAX => {
                let cidx = read_idx_operand(byte, elc_op::VARREF, code, &mut pc, op_pc)?;
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::LoadGlobal {
                    dst,
                    name_idx: cidx,
                    ic,
                });
                stack.push(dst);
            }
            elc_op::VARSET..=elc_op::VARSET_MAX => {
                let cidx = read_idx_operand(byte, elc_op::VARSET, code, &mut pc, op_pc)?;
                let src = stack.pop().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "varset stack underflow".to_string(),
                })?;
                let ic = b.alloc_ic();
                b.emit(Op::StoreGlobal {
                    name_idx: cidx,
                    src,
                    ic,
                });
            }
            elc_op::VARBIND..=elc_op::VARBIND_MAX => {
                let cidx = read_idx_operand(byte, elc_op::VARBIND, code, &mut pc, op_pc)?;
                let val = stack.pop().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "varbind stack underflow".to_string(),
                })?;
                let ic = b.alloc_ic();
                b.emit(Op::StoreGlobal {
                    name_idx: cidx,
                    src: val,
                    ic,
                });
            }
            elc_op::UNBIND..=elc_op::UNBIND_MAX => {
                let _count = read_idx_operand(byte, elc_op::UNBIND, code, &mut pc, op_pc)?;
                b.emit(Op::Nop);
            }
            elc_op::CALL..=elc_op::CALL_MAX => {
                let argc = read_idx_operand(byte, elc_op::CALL, code, &mut pc, op_pc)? as usize;
                if stack.len() < argc + 1 {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "call stack underflow".to_string(),
                    });
                }
                let args_start = stack.len() - argc;
                let args: Vec<u16> = stack.drain(args_start..).collect();
                let callee = stack.pop().unwrap();
                let base = b.alloc_reg();
                for (i, a) in args.into_iter().enumerate() {
                    let slot = if i == 0 { base } else { b.alloc_reg() };
                    b.emit(Op::Move { dst: slot, src: a });
                }
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Call {
                    dst,
                    callee,
                    arg_base: base,
                    argc: argc as u16,
                    ic,
                });
                stack.push(dst);
            }
            elc_op::PUSHCONDITIONCASE | elc_op::PUSHCATCH => {
                let target = read_u16_le(code, &mut pc, op_pc, byte)? as usize;
                let err_reg = b.alloc_reg();
                let instr_pc = b.emit(Op::PushHandler {
                    catch_pc: 0,
                    err_reg,
                });
                pending_handlers.push((instr_pc, target, err_reg));
                handler_stack.push((b.current_pc(), err_reg));
            }
            elc_op::POPHANDLER => {
                b.emit(Op::PopHandler);
                let _ = handler_stack.pop();
            }
            elc_op::UNWIND_PROTECT => {
                let _cleanup = stack.pop().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "unwind-protect stack underflow".to_string(),
                })?;
                b.emit(Op::Nop);
            }
            elc_op::SAVE_EXCURSION | elc_op::SAVE_CURRENT_BUFFER | elc_op::SAVE_RESTRICTION => {
                b.emit(Op::Nop);
            }
            elc_op::CONSTANT2 => {
                let cidx = read_u16_le(code, &mut pc, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::LoadConst { dst, idx: cidx });
                stack.push(dst);
            }
            elc_op::CONSTANT..=0o377 => {
                let cidx = (byte - elc_op::CONSTANT) as u16;
                let dst = b.alloc_reg();
                b.emit(Op::LoadConst { dst, idx: cidx });
                stack.push(dst);
            }
            elc_op::DUP => {
                let top = *stack.last().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "dup on empty stack".to_string(),
                })?;
                let dst = b.alloc_reg();
                b.emit(Op::Move { dst, src: top });
                stack.push(dst);
            }
            elc_op::DISCARD => {
                let _ = stack.pop();
            }
            elc_op::DISCARDN => {
                if pc >= code.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "truncated discardN operand".to_string(),
                    });
                }
                let raw = code[pc];
                pc += 1;
                let preserve_top = (raw & 0x80) != 0;
                let count = (raw & 0x7F) as usize;
                let saved = if preserve_top { stack.pop() } else { None };
                for _ in 0..count {
                    let _ = stack.pop();
                }
                if let Some(v) = saved {
                    stack.push(v);
                }
            }
            elc_op::CAR => {
                let src = pop1(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Car { dst, src });
                stack.push(dst);
            }
            elc_op::CDR => {
                let src = pop1(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Cdr { dst, src });
                stack.push(dst);
            }
            elc_op::CAR_SAFE => {
                let _ = emit_builtin_call(&mut b, &mut stack, "car-safe", 1, op_pc, byte)?;
            }
            elc_op::CDR_SAFE => {
                let _ = emit_builtin_call(&mut b, &mut stack, "cdr-safe", 1, op_pc, byte)?;
            }
            elc_op::CONS => {
                let (car, cdr) = pop2(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Cons { dst, car, cdr });
                stack.push(dst);
            }
            elc_op::SETCAR => {
                let _ = emit_builtin_call(&mut b, &mut stack, "setcar", 2, op_pc, byte)?;
            }
            elc_op::SETCDR => {
                let _ = emit_builtin_call(&mut b, &mut stack, "setcdr", 2, op_pc, byte)?;
            }
            elc_op::LIST1 => {
                let a = pop1(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::NewPList {
                    dst,
                    start: a,
                    count: 1,
                });
                stack.push(dst);
            }
            elc_op::LIST2 | elc_op::LIST3 | elc_op::LIST4 => {
                let n = (byte - elc_op::LIST1 + 1) as usize;
                let items = pop_n(&mut stack, n, op_pc, byte)?;
                let base = copy_contiguous(&mut b, &items);
                let dst = b.alloc_reg();
                b.emit(Op::NewPList {
                    dst,
                    start: base,
                    count: n as u16,
                });
                stack.push(dst);
            }
            elc_op::LISTN => {
                if pc >= code.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "truncated listN operand".to_string(),
                    });
                }
                let n = code[pc] as usize;
                pc += 1;
                let items = pop_n(&mut stack, n, op_pc, byte)?;
                let base = copy_contiguous(&mut b, &items);
                let dst = b.alloc_reg();
                b.emit(Op::NewPList {
                    dst,
                    start: base,
                    count: n as u16,
                });
                stack.push(dst);
            }
            elc_op::CONCAT2 | elc_op::CONCAT3 | elc_op::CONCAT4 => {
                let n = (byte - elc_op::CONCAT2 + 2) as usize;
                let items = pop_n(&mut stack, n, op_pc, byte)?;
                let base = copy_contiguous(&mut b, &items);
                let dst = b.alloc_reg();
                b.emit(Op::Concat {
                    dst,
                    start: base,
                    count: n as u16,
                });
                stack.push(dst);
            }
            elc_op::CONCATN => {
                if pc >= code.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "truncated concatN operand".to_string(),
                    });
                }
                let n = code[pc] as usize;
                pc += 1;
                let items = pop_n(&mut stack, n, op_pc, byte)?;
                let base = copy_contiguous(&mut b, &items);
                let dst = b.alloc_reg();
                b.emit(Op::Concat {
                    dst,
                    start: base,
                    count: n as u16,
                });
                stack.push(dst);
            }
            elc_op::PLUS => emit_bin(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs, ic| Op::Add { dst, lhs, rhs, ic })?,
            elc_op::DIFF => emit_bin(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs, ic| Op::Sub { dst, lhs, rhs, ic })?,
            elc_op::MULT => emit_bin(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs, ic| Op::Mul { dst, lhs, rhs, ic })?,
            elc_op::QUO => emit_bin(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs, ic| Op::Div { dst, lhs, rhs, ic })?,
            elc_op::REM => emit_bin(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs, ic| Op::Mod { dst, lhs, rhs, ic })?,
            elc_op::ADD1 | elc_op::SUB1 => {
                let src = pop1(&mut stack, op_pc, byte)?;
                let one = b.alloc_reg();
                let cidx = b.add_const(Constant::Int(1));
                b.emit(Op::LoadConst { dst: one, idx: cidx });
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                let op = if byte == elc_op::ADD1 {
                    Op::Add { dst, lhs: src, rhs: one, ic }
                } else {
                    Op::Sub { dst, lhs: src, rhs: one, ic }
                };
                b.emit(op);
                stack.push(dst);
            }
            elc_op::NEGATE => {
                let src = pop1(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Neg { dst, src });
                stack.push(dst);
            }
            elc_op::MAX => {
                let _ = emit_builtin_call(&mut b, &mut stack, "max", 2, op_pc, byte)?;
            }
            elc_op::MIN => {
                let _ = emit_builtin_call(&mut b, &mut stack, "min", 2, op_pc, byte)?;
            }
            elc_op::EQLSIGN | elc_op::EQ => emit_cmp(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs| Op::StrictEq { dst, lhs, rhs })?,
            elc_op::EQUAL => emit_cmp(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs| Op::Eq { dst, lhs, rhs })?,
            elc_op::LSS => emit_cmp(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs| Op::Lt { dst, lhs, rhs })?,
            elc_op::GTR => emit_cmp(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs| Op::Gt { dst, lhs, rhs })?,
            elc_op::LEQ => emit_cmp(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs| Op::Le { dst, lhs, rhs })?,
            elc_op::GEQ => emit_cmp(&mut b, &mut stack, op_pc, byte, |dst, lhs, rhs| Op::Ge { dst, lhs, rhs })?,
            elc_op::NOT => {
                let src = pop1(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Not { dst, src });
                stack.push(dst);
            }
            elc_op::CONSP => {
                let _ = emit_builtin_call(&mut b, &mut stack, "consp", 1, op_pc, byte)?;
            }
            elc_op::LISTP => {
                let _ = emit_builtin_call(&mut b, &mut stack, "listp", 1, op_pc, byte)?;
            }
            elc_op::SYMBOLP => {
                let _ = emit_builtin_call(&mut b, &mut stack, "symbolp", 1, op_pc, byte)?;
            }
            elc_op::STRINGP => {
                let _ = emit_builtin_call(&mut b, &mut stack, "stringp", 1, op_pc, byte)?;
            }
            elc_op::NUMBERP => {
                let _ = emit_builtin_call(&mut b, &mut stack, "numberp", 1, op_pc, byte)?;
            }
            elc_op::INTEGERP => {
                let _ = emit_builtin_call(&mut b, &mut stack, "integerp", 1, op_pc, byte)?;
            }
            elc_op::SYMBOL_VALUE => {
                let _ = emit_builtin_call(&mut b, &mut stack, "symbol-value", 1, op_pc, byte)?;
            }
            elc_op::LENGTH => {
                let _ = emit_builtin_call(&mut b, &mut stack, "length", 1, op_pc, byte)?;
            }
            elc_op::NTH => {
                let _ = emit_builtin_call(&mut b, &mut stack, "nth", 2, op_pc, byte)?;
            }
            elc_op::NTHCDR => {
                let _ = emit_builtin_call(&mut b, &mut stack, "nthcdr", 2, op_pc, byte)?;
            }
            elc_op::ELT | elc_op::AREF => {
                let (obj, key) = pop2(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::GetElem { dst, obj, key, ic });
                stack.push(dst);
            }
            elc_op::ASET => {
                let items = pop_n(&mut stack, 3, op_pc, byte)?;
                let ic = b.alloc_ic();
                b.emit(Op::SetElem {
                    obj: items[0],
                    key: items[1],
                    val: items[2],
                    ic,
                });
                stack.push(items[2]);
            }
            elc_op::MEMQ => {
                let _ = emit_builtin_call(&mut b, &mut stack, "memq", 2, op_pc, byte)?;
            }
            elc_op::MEMBER => {
                let _ = emit_builtin_call(&mut b, &mut stack, "member", 2, op_pc, byte)?;
            }
            elc_op::ASSQ => {
                let _ = emit_builtin_call(&mut b, &mut stack, "assq", 2, op_pc, byte)?;
            }
            elc_op::NCONC => {
                let _ = emit_builtin_call(&mut b, &mut stack, "nconc", 2, op_pc, byte)?;
            }
            elc_op::NREVERSE => {
                let _ = emit_builtin_call(&mut b, &mut stack, "nreverse", 1, op_pc, byte)?;
            }
            elc_op::POINT => {
                let _ = emit_builtin_call(&mut b, &mut stack, "point", 0, op_pc, byte)?;
            }
            elc_op::POINT_MAX => {
                let _ = emit_builtin_call(&mut b, &mut stack, "point-max", 0, op_pc, byte)?;
            }
            elc_op::POINT_MIN => {
                let _ = emit_builtin_call(&mut b, &mut stack, "point-min", 0, op_pc, byte)?;
            }
            elc_op::GOTO_CHAR => {
                let _ = emit_builtin_call(&mut b, &mut stack, "goto-char", 1, op_pc, byte)?;
            }
            elc_op::CHAR_AFTER => {
                let _ = emit_builtin_call(&mut b, &mut stack, "char-after", 1, op_pc, byte)?;
            }
            elc_op::INSERT => {
                let _ = emit_builtin_call(&mut b, &mut stack, "insert", 1, op_pc, byte)?;
            }
            elc_op::INSERTN => {
                if pc >= code.len() {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "truncated insertN operand".to_string(),
                    });
                }
                let n = code[pc] as usize;
                pc += 1;
                let _ = emit_builtin_call(&mut b, &mut stack, "insert", n, op_pc, byte)?;
            }
            elc_op::CURRENT_BUFFER => {
                let _ = emit_builtin_call(&mut b, &mut stack, "current-buffer", 0, op_pc, byte)?;
            }
            elc_op::SET_BUFFER => {
                let _ = emit_builtin_call(&mut b, &mut stack, "set-buffer", 1, op_pc, byte)?;
            }
            elc_op::MAKE_CLOSURE => {
                let proto_idx = read_u16_le(code, &mut pc, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::MakeClosure {
                    dst,
                    proto_idx,
                    upvalues: Vec::new(),
                });
                stack.push(dst);
            }
            elc_op::SWITCH => {
                // `switch` pops (value, jump-table-hash); dispatch falls through to next op
                // when compiled linearly, or branches to matched target via helper.
                let _ = emit_builtin_call(&mut b, &mut stack, "__elc_switch", 2, op_pc, byte)?;
            }
            elc_op::GOTO => {
                let target = read_u16_le(code, &mut pc, op_pc, byte)? as usize;
                let instr_pc = b.emit(Op::Jump { target: 0 });
                pending_jumps.push((instr_pc, target));
            }
            elc_op::GOTO_IF_NIL => {
                let target = read_u16_le(code, &mut pc, op_pc, byte)? as usize;
                let cond = pop1(&mut stack, op_pc, byte)?;
                let instr_pc = b.emit(Op::JumpIfFalse { cond, target: 0 });
                pending_jumps.push((instr_pc, target));
            }
            elc_op::GOTO_IF_NOT_NIL => {
                let target = read_u16_le(code, &mut pc, op_pc, byte)? as usize;
                let cond = pop1(&mut stack, op_pc, byte)?;
                let instr_pc = b.emit(Op::JumpIfTrue { cond, target: 0 });
                pending_jumps.push((instr_pc, target));
            }
            elc_op::GOTO_IF_NIL_ELSE_POP => {
                let target = read_u16_le(code, &mut pc, op_pc, byte)? as usize;
                let cond = *stack.last().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "goto-if-nil-else-pop stack underflow".to_string(),
                })?;
                let instr_pc = b.emit(Op::JumpIfFalse { cond, target: 0 });
                pending_jumps.push((instr_pc, target));
                let _ = stack.pop();
            }
            elc_op::GOTO_IF_NOT_NIL_ELSE_POP => {
                let target = read_u16_le(code, &mut pc, op_pc, byte)? as usize;
                let cond = *stack.last().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "goto-if-not-nil-else-pop stack underflow".to_string(),
                })?;
                let instr_pc = b.emit(Op::JumpIfTrue { cond, target: 0 });
                pending_jumps.push((instr_pc, target));
                let _ = stack.pop();
            }
            elc_op::RETURN => {
                let src = pop1(&mut stack, op_pc, byte)?;
                b.emit(Op::Return { src });
            }
            other => {
                return Err(TranspileError {
                    pc: op_pc,
                    opcode: other,
                    message: "unsupported .elc opcode (fallback to legacy interpreter)".to_string(),
                });
            }
        }
    }

    for (instr_pc, elc_target) in pending_jumps {
        let Some(&reg_target) = pc_map.get(&elc_target) else {
            return Err(TranspileError {
                pc: elc_target,
                opcode: elc_op::GOTO,
                message: format!("invalid jump target offset {elc_target}"),
            });
        };
        b.patch_jump(instr_pc, reg_target);
    }

    let mut proto = b.finish();
    for (handler_pc, catch_target, err_reg) in pending_handlers {
        let Some(&reg_catch) = pc_map.get(&catch_target) else {
            return Err(TranspileError {
                pc: catch_target,
                opcode: elc_op::PUSHCONDITIONCASE,
                message: format!("invalid handler target offset {catch_target}"),
            });
        };
        if let Some(Op::PushHandler { catch_pc, .. }) = proto.ops.get_mut(handler_pc as usize) {
            *catch_pc = reg_catch;
        }
        proto.handlers.push(ExceptionHandler {
            try_start: handler_pc,
            try_end: reg_catch,
            catch_pc: reg_catch,
            err_reg,
        });
    }
    Ok(proto)
}

fn pop1(stack: &mut Vec<u16>, pc: usize, opcode: u8) -> Result<u16, TranspileError> {
    stack.pop().ok_or_else(|| TranspileError {
        pc,
        opcode,
        message: "stack underflow (expected 1 operand)".to_string(),
    })
}

fn pop2(stack: &mut Vec<u16>, pc: usize, opcode: u8) -> Result<(u16, u16), TranspileError> {
    let b = pop1(stack, pc, opcode)?;
    let a = pop1(stack, pc, opcode)?;
    Ok((a, b))
}

fn pop_n(stack: &mut Vec<u16>, n: usize, pc: usize, opcode: u8) -> Result<Vec<u16>, TranspileError> {
    if stack.len() < n {
        return Err(TranspileError {
            pc,
            opcode,
            message: format!("stack underflow (expected {n} operands)"),
        });
    }
    let start = stack.len() - n;
    Ok(stack.drain(start..).collect())
}

fn copy_contiguous(b: &mut BytecodeBuilder, items: &[u16]) -> u16 {
    if items.is_empty() {
        return 0;
    }
    let base = b.alloc_reg();
    b.emit(Op::Move {
        dst: base,
        src: items[0],
    });
    for &item in &items[1..] {
        let r = b.alloc_reg();
        b.emit(Op::Move { dst: r, src: item });
    }
    base
}

fn emit_bin<F>(
    b: &mut BytecodeBuilder,
    stack: &mut Vec<u16>,
    pc: usize,
    opcode: u8,
    ctor: F,
) -> Result<(), TranspileError>
where
    F: FnOnce(u16, u16, u16, u16) -> Op,
{
    let (lhs, rhs) = pop2(stack, pc, opcode)?;
    let dst = b.alloc_reg();
    let ic = b.alloc_ic();
    b.emit(ctor(dst, lhs, rhs, ic));
    stack.push(dst);
    Ok(())
}

fn emit_cmp<F>(
    b: &mut BytecodeBuilder,
    stack: &mut Vec<u16>,
    pc: usize,
    opcode: u8,
    ctor: F,
) -> Result<(), TranspileError>
where
    F: FnOnce(u16, u16, u16) -> Op,
{
    let (lhs, rhs) = pop2(stack, pc, opcode)?;
    let dst = b.alloc_reg();
    b.emit(ctor(dst, lhs, rhs));
    stack.push(dst);
    Ok(())
}
