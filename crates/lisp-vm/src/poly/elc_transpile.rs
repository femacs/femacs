#![forbid(unsafe_code)]
//! Transpiler from GNU/FEmacs `.elc` stack bytecode into unified [`BytecodeProto`].
//!
//! Converts core arithmetic, comparison, list, control-flow, and call opcodes into
//! register instructions. Exotic editor-only opcodes return [`TranspileError`] so
//! `engine_switch` falls back cleanly to the legacy Elisp bytecode interpreter.

use std::collections::HashMap;

use super::bytecode::{BytecodeBuilder, BytecodeProto, Constant, FrontendLang, Op};

/// Error reported when an `.elc` stream uses an unsupported opcode or malformed jump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranspileError {
    pub pc: usize,
    pub opcode: u8,
    pub message: String,
}

impl std::fmt::Display for TranspileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "elc transpile error at pc {} (op 0o{:o}): {}", self.pc, self.opcode, self.message)
    }
}

/// Subset of standard Elisp bytecode opcodes handled natively.
pub mod elc_op {
    pub const STACK_REF: u8 = 0o00;
    pub const STACK_REF_MAX: u8 = 0o07;
    pub const VARREF: u8 = 0o10;
    pub const VARREF_MAX: u8 = 0o17;
    pub const VARSET: u8 = 0o20;
    pub const VARSET_MAX: u8 = 0o27;
    pub const CALL: u8 = 0o40;
    pub const CALL_MAX: u8 = 0o47;
    pub const UNBIND_ALL: u8 = 0o50;
    pub const CAR: u8 = 0o100;
    pub const CDR: u8 = 0o101;
    pub const CONS: u8 = 0o102;
    pub const LIST1: u8 = 0o103;
    pub const LIST2: u8 = 0o104;
    pub const PLUS: u8 = 0o113;
    pub const DIFF: u8 = 0o114;
    pub const MULT: u8 = 0o115;
    pub const QUO: u8 = 0o116;
    pub const EQLSIGN: u8 = 0o120;
    pub const LSS: u8 = 0o121;
    pub const GTR: u8 = 0o122;
    pub const SUB1: u8 = 0o123;
    pub const ADD1: u8 = 0o124;
    pub const EQ: u8 = 0o126;
    pub const LEQ: u8 = 0o127;
    pub const GEQ: u8 = 0o130;
    pub const NEGATE: u8 = 0o133;
    pub const DUP: u8 = 0o201;
    pub const DISCARD: u8 = 0o202;
    pub const GOTO: u8 = 0o203;
    pub const GOTO_IF_NIL: u8 = 0o204;
    pub const GOTO_IF_NOT_NIL: u8 = 0o205;
    pub const RETURN: u8 = 0o207;
    pub const CONSTANT: u8 = 0o300;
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

    let mut pc = 0usize;
    while pc < code.len() {
        let op_pc = pc;
        pc_map.insert(op_pc, b.current_pc());
        let byte = code[pc];
        pc += 1;

        match byte {
            elc_op::STACK_REF..=elc_op::STACK_REF_MAX => {
                let offset = if byte == 0o06 && pc < code.len() {
                    let o = code[pc] as usize;
                    pc += 1;
                    o
                } else {
                    (byte - elc_op::STACK_REF) as usize
                };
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
            elc_op::VARREF..=elc_op::VARREF_MAX => {
                let cidx = if byte == 0o16 && pc < code.len() {
                    let i = code[pc] as u16;
                    pc += 1;
                    i
                } else {
                    (byte - elc_op::VARREF) as u16
                };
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
                let cidx = if byte == 0o26 && pc < code.len() {
                    let i = code[pc] as u16;
                    pc += 1;
                    i
                } else {
                    (byte - elc_op::VARSET) as u16
                };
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
            elc_op::CALL..=elc_op::CALL_MAX => {
                let argc = if byte == 0o46 && pc < code.len() {
                    let n = code[pc] as u16;
                    pc += 1;
                    n
                } else {
                    (byte - elc_op::CALL) as u16
                };
                if stack.len() < (argc as usize + 1) {
                    return Err(TranspileError {
                        pc: op_pc,
                        opcode: byte,
                        message: "call stack underflow".to_string(),
                    });
                }
                let mut args = Vec::with_capacity(argc as usize);
                for _ in 0..argc {
                    args.push(stack.pop().unwrap());
                }
                args.reverse();
                let callee = stack.pop().unwrap();
                let arg_base = b.alloc_regs(argc);
                for (i, a) in args.iter().enumerate() {
                    b.emit(Op::Move {
                        dst: arg_base + i as u16,
                        src: *a,
                    });
                }
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Call {
                    dst,
                    callee,
                    arg_base,
                    argc,
                    ic,
                });
                stack.push(dst);
            }
            elc_op::CAR => {
                let src = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Car { dst, src });
                stack.push(dst);
            }
            elc_op::CDR => {
                let src = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Cdr { dst, src });
                stack.push(dst);
            }
            elc_op::CONS => {
                let cdr = pop_or_err(&mut stack, op_pc, byte)?;
                let car = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Cons { dst, car, cdr });
                stack.push(dst);
            }
            elc_op::LIST1 => {
                let car = pop_or_err(&mut stack, op_pc, byte)?;
                let nil_idx = b.add_const(Constant::Nil);
                let nil_r = b.alloc_reg();
                b.emit(Op::LoadConst { dst: nil_r, idx: nil_idx });
                let dst = b.alloc_reg();
                b.emit(Op::Cons { dst, car, cdr: nil_r });
                stack.push(dst);
            }
            elc_op::LIST2 => {
                let v2 = pop_or_err(&mut stack, op_pc, byte)?;
                let v1 = pop_or_err(&mut stack, op_pc, byte)?;
                let nil_idx = b.add_const(Constant::Nil);
                let nil_r = b.alloc_reg();
                b.emit(Op::LoadConst { dst: nil_r, idx: nil_idx });
                let tail = b.alloc_reg();
                b.emit(Op::Cons {
                    dst: tail,
                    car: v2,
                    cdr: nil_r,
                });
                let dst = b.alloc_reg();
                b.emit(Op::Cons {
                    dst,
                    car: v1,
                    cdr: tail,
                });
                stack.push(dst);
            }
            elc_op::PLUS => {
                let rhs = pop_or_err(&mut stack, op_pc, byte)?;
                let lhs = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Add { dst, lhs, rhs, ic });
                stack.push(dst);
            }
            elc_op::DIFF => {
                let rhs = pop_or_err(&mut stack, op_pc, byte)?;
                let lhs = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Sub { dst, lhs, rhs, ic });
                stack.push(dst);
            }
            elc_op::MULT => {
                let rhs = pop_or_err(&mut stack, op_pc, byte)?;
                let lhs = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Mul { dst, lhs, rhs, ic });
                stack.push(dst);
            }
            elc_op::QUO => {
                let rhs = pop_or_err(&mut stack, op_pc, byte)?;
                let lhs = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Div { dst, lhs, rhs, ic });
                stack.push(dst);
            }
            elc_op::ADD1 => {
                let lhs = pop_or_err(&mut stack, op_pc, byte)?;
                let one_idx = b.add_const(Constant::Int(1));
                let one = b.alloc_reg();
                b.emit(Op::LoadConst { dst: one, idx: one_idx });
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Add {
                    dst,
                    lhs,
                    rhs: one,
                    ic,
                });
                stack.push(dst);
            }
            elc_op::SUB1 => {
                let lhs = pop_or_err(&mut stack, op_pc, byte)?;
                let one_idx = b.add_const(Constant::Int(1));
                let one = b.alloc_reg();
                b.emit(Op::LoadConst { dst: one, idx: one_idx });
                let dst = b.alloc_reg();
                let ic = b.alloc_ic();
                b.emit(Op::Sub {
                    dst,
                    lhs,
                    rhs: one,
                    ic,
                });
                stack.push(dst);
            }
            elc_op::NEGATE => {
                let src = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::Neg { dst, src });
                stack.push(dst);
            }
            elc_op::EQLSIGN | elc_op::EQ => {
                let rhs = pop_or_err(&mut stack, op_pc, byte)?;
                let lhs = pop_or_err(&mut stack, op_pc, byte)?;
                let dst = b.alloc_reg();
                b.emit(Op::StrictEq { dst, lhs, rhs });
                stack.push(dst);
            }
            elc_op::LSS => emit_cmp(&mut b, &mut stack, op_pc, byte, |d, l, r| Op::Lt { dst: d, lhs: l, rhs: r })?,
            elc_op::GTR => emit_cmp(&mut b, &mut stack, op_pc, byte, |d, l, r| Op::Gt { dst: d, lhs: l, rhs: r })?,
            elc_op::LEQ => emit_cmp(&mut b, &mut stack, op_pc, byte, |d, l, r| Op::Le { dst: d, lhs: l, rhs: r })?,
            elc_op::GEQ => emit_cmp(&mut b, &mut stack, op_pc, byte, |d, l, r| Op::Ge { dst: d, lhs: l, rhs: r })?,
            elc_op::DUP => {
                let top = *stack.last().ok_or_else(|| TranspileError {
                    pc: op_pc,
                    opcode: byte,
                    message: "dup stack underflow".to_string(),
                })?;
                let dst = b.alloc_reg();
                b.emit(Op::Move { dst, src: top });
                stack.push(dst);
            }
            elc_op::DISCARD => {
                let _ = pop_or_err(&mut stack, op_pc, byte)?;
            }
            elc_op::GOTO => {
                let target = read_u16(code, &mut pc, op_pc, byte)? as usize;
                let jpc = b.emit(Op::Jump { target: 0 });
                pending_jumps.push((jpc, target));
            }
            elc_op::GOTO_IF_NIL => {
                let cond = pop_or_err(&mut stack, op_pc, byte)?;
                let target = read_u16(code, &mut pc, op_pc, byte)? as usize;
                let jpc = b.emit(Op::JumpIfFalse { cond, target: 0 });
                pending_jumps.push((jpc, target));
            }
            elc_op::GOTO_IF_NOT_NIL => {
                let cond = pop_or_err(&mut stack, op_pc, byte)?;
                let target = read_u16(code, &mut pc, op_pc, byte)? as usize;
                let jpc = b.emit(Op::JumpIfTrue { cond, target: 0 });
                pending_jumps.push((jpc, target));
            }
            elc_op::RETURN => {
                let src = pop_or_err(&mut stack, op_pc, byte)?;
                b.emit(Op::Return { src });
            }
            elc_op::CONSTANT..=0o377 => {
                let cidx = (byte - elc_op::CONSTANT) as u16;
                let dst = b.alloc_reg();
                b.emit(Op::LoadConst { dst, idx: cidx });
                stack.push(dst);
            }
            other => {
                return Err(TranspileError {
                    pc: op_pc,
                    opcode: other,
                    message: "unsupported bytecode opcode; fall back to legacy interpreter"
                        .to_string(),
                });
            }
        }
    }

    for (jpc, raw_target) in pending_jumps {
        let Some(&mapped) = pc_map.get(&raw_target) else {
            return Err(TranspileError {
                pc: raw_target,
                opcode: elc_op::GOTO,
                message: format!("unmapped jump target {raw_target}"),
            });
        };
        b.patch_jump(jpc, mapped);
    }

    Ok(b.finish())
}

fn pop_or_err(stack: &mut Vec<u16>, pc: usize, opcode: u8) -> Result<u16, TranspileError> {
    stack.pop().ok_or_else(|| TranspileError {
        pc,
        opcode,
        message: "operand stack underflow".to_string(),
    })
}

fn read_u16(code: &[u8], pc: &mut usize, op_pc: usize, opcode: u8) -> Result<u16, TranspileError> {
    if *pc + 2 > code.len() {
        return Err(TranspileError {
            pc: op_pc,
            opcode,
            message: "truncated 16-bit jump target".to_string(),
        });
    }
    let lo = code[*pc] as u16;
    let hi = code[*pc + 1] as u16;
    *pc += 2;
    Ok(lo | (hi << 8))
}

fn emit_cmp(
    b: &mut BytecodeBuilder,
    stack: &mut Vec<u16>,
    pc: usize,
    opcode: u8,
    ctor: impl FnOnce(u16, u16, u16) -> Op,
) -> Result<(), TranspileError> {
    let rhs = pop_or_err(stack, pc, opcode)?;
    let lhs = pop_or_err(stack, pc, opcode)?;
    let dst = b.alloc_reg();
    b.emit(ctor(dst, lhs, rhs));
    stack.push(dst);
    Ok(())
}
