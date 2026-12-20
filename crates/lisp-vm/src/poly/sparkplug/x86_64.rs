#![forbid(unsafe_code)]
//! Tier 1 Sparkplug linear x86_64 machine-code emitter for `BytecodeProto`.
//!
//! ABI for emitted functions:
//! ```text
//! extern "C" fn(regs: *mut i64, reg_count: u64) -> i64
//! ```
//! Uses System V AMD64 (`rdi = regs`, `rsi = reg_count`, `rax = return value`).
//! Emits straight-line native code with zero SSA construction overhead.

use super::super::bytecode::{BytecodeProto, Constant, Op};

/// Recorded PC safepoint mapping bytecode PC -> native byte offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SparkplugSafepoint {
    pub bc_pc: u32,
    pub code_offset: u32,
    pub live_reg_bitmap: u64,
}

/// Assembled x86_64 buffer ready to copy into [`crate::jit::mem::JitCodeSlab`].
#[derive(Clone, Debug)]
pub struct X86_64Buffer {
    pub bytes: Vec<u8>,
    pub safepoints: Vec<SparkplugSafepoint>,
    pub supported_all: bool,
}

impl Default for X86_64Buffer {
    fn default() -> Self {
        Self::new()
    }
}

impl X86_64Buffer {
    pub fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(128),
            safepoints: Vec::new(),
            supported_all: true,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn emit_u8(&mut self, b: u8) {
        self.bytes.push(b);
    }

    fn emit_i32(&mut self, v: i32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    fn emit_i64(&mut self, v: i64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    /// `push rbp; mov rbp, rsp`
    pub fn emit_prologue(&mut self) {
        self.emit_u8(0x55);
        self.bytes.extend_from_slice(&[0x48, 0x89, 0xE5]);
    }

    /// `mov rsp, rbp; pop rbp; ret`
    pub fn emit_epilogue(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x89, 0xEC]);
        self.emit_u8(0x5D);
        self.emit_u8(0xC3);
    }

    /// `mov rax, imm64`
    pub fn emit_mov_rax_imm64(&mut self, imm: i64) {
        self.bytes.extend_from_slice(&[0x48, 0xB8]);
        self.emit_i64(imm);
    }

    /// `mov rax, [rdi + reg*8]`
    pub fn emit_load_rax(&mut self, reg: u16) {
        let disp = (reg as i32) * 8;
        self.bytes.extend_from_slice(&[0x48, 0x8B, 0x87]);
        self.emit_i32(disp);
    }

    /// `mov rcx, [rdi + reg*8]`
    pub fn emit_load_rcx(&mut self, reg: u16) {
        let disp = (reg as i32) * 8;
        self.bytes.extend_from_slice(&[0x48, 0x8B, 0x8F]);
        self.emit_i32(disp);
    }

    /// `mov [rdi + reg*8], rax`
    pub fn emit_store_rax(&mut self, reg: u16) {
        let disp = (reg as i32) * 8;
        self.bytes.extend_from_slice(&[0x48, 0x89, 0x87]);
        self.emit_i32(disp);
    }

    /// `add rax, rcx`
    pub fn emit_add_rax_rcx(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x01, 0xC8]);
    }

    /// `sub rax, rcx`
    pub fn emit_sub_rax_rcx(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x29, 0xC8]);
    }

    /// `imul rax, rcx`
    pub fn emit_imul_rax_rcx(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x0F, 0xAF, 0xC1]);
    }

    /// `neg rax`
    pub fn emit_neg_rax(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0xF7, 0xD8]);
    }

    /// `and rax, rcx`
    pub fn emit_and_rax_rcx(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x21, 0xC8]);
    }

    /// `or rax, rcx`
    pub fn emit_or_rax_rcx(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x09, 0xC8]);
    }

    /// `xor rax, rcx`
    pub fn emit_xor_rax_rcx(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x31, 0xC8]);
    }

    /// `cmp rax, rcx; setcc al; movzx rax, al`
    pub fn emit_cmp_set(&mut self, setcc_op: u8) {
        self.bytes.extend_from_slice(&[0x48, 0x39, 0xC8]);
        self.bytes.extend_from_slice(&[0x0F, setcc_op, 0xC0]);
        self.bytes.extend_from_slice(&[0x48, 0x0F, 0xB6, 0xC0]);
    }

    /// Emit `jmp rel32` returning the patch offset of the 4-byte displacement.
    pub fn emit_jmp_placeholder(&mut self) -> usize {
        self.emit_u8(0xE9);
        let patch = self.bytes.len();
        self.emit_i32(0);
        patch
    }

    /// Emit `test rax, rax; jz rel32` returning the patch offset of the 4-byte displacement.
    pub fn emit_jz_placeholder(&mut self) -> usize {
        self.bytes.extend_from_slice(&[0x48, 0x85, 0xC0, 0x0F, 0x84]);
        let patch = self.bytes.len();
        self.emit_i32(0);
        patch
    }

    /// Emit `test rax, rax; jnz rel32` returning the patch offset of the 4-byte displacement.
    pub fn emit_jnz_placeholder(&mut self) -> usize {
        self.bytes.extend_from_slice(&[0x48, 0x85, 0xC0, 0x0F, 0x85]);
        let patch = self.bytes.len();
        self.emit_i32(0);
        patch
    }

    pub fn patch_rel32(&mut self, patch_offset: usize, target_offset: usize) {
        let next = (patch_offset + 4) as i64;
        let rel = (target_offset as i64 - next) as i32;
        self.bytes[patch_offset..patch_offset + 4].copy_from_slice(&rel.to_le_bytes());
    }
}

/// Compile the integer/control-flow fast path of `proto` into x86_64 machine code.
pub fn emit_x86_64(proto: &BytecodeProto) -> X86_64Buffer {
    let mut buf = X86_64Buffer::new();
    let mut pc_offsets = Vec::with_capacity(proto.ops.len() + 1);
    let mut jumps: Vec<(usize, u32)> = Vec::new();
    buf.emit_prologue();

    for (pc, op) in proto.ops.iter().enumerate() {
        pc_offsets.push(buf.len());
        buf.safepoints.push(SparkplugSafepoint {
            bc_pc: pc as u32,
            code_offset: buf.len() as u32,
            live_reg_bitmap: (1u64.wrapping_shl(proto.register_count.min(63) as u32)).wrapping_sub(1),
        });
        match op {
            Op::LoadConst { dst, idx } => match proto.consts.get(*idx as usize) {
                Some(Constant::Int(n)) => {
                    buf.emit_mov_rax_imm64(*n);
                    buf.emit_store_rax(*dst);
                }
                Some(Constant::Bool(b)) => {
                    buf.emit_mov_rax_imm64(if *b { 1 } else { 0 });
                    buf.emit_store_rax(*dst);
                }
                Some(Constant::Nil) => {
                    buf.emit_mov_rax_imm64(0);
                    buf.emit_store_rax(*dst);
                }
                _ => {
                    buf.supported_all = false;
                }
            },
            Op::Move { dst, src } => {
                buf.emit_load_rax(*src);
                buf.emit_store_rax(*dst);
            }
            Op::Add { dst, lhs, rhs, .. } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_add_rax_rcx();
                buf.emit_store_rax(*dst);
            }
            Op::Sub { dst, lhs, rhs, .. } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_sub_rax_rcx();
                buf.emit_store_rax(*dst);
            }
            Op::Mul { dst, lhs, rhs, .. } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_imul_rax_rcx();
                buf.emit_store_rax(*dst);
            }
            Op::Neg { dst, src } => {
                buf.emit_load_rax(*src);
                buf.emit_neg_rax();
                buf.emit_store_rax(*dst);
            }
            Op::BitAnd { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_and_rax_rcx();
                buf.emit_store_rax(*dst);
            }
            Op::BitOr { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_or_rax_rcx();
                buf.emit_store_rax(*dst);
            }
            Op::BitXor { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_xor_rax_rcx();
                buf.emit_store_rax(*dst);
            }
            Op::Eq { dst, lhs, rhs } | Op::StrictEq { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_cmp_set(0x94); // sete
                buf.emit_store_rax(*dst);
            }
            Op::Neq { dst, lhs, rhs } | Op::StrictNeq { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_cmp_set(0x95); // setne
                buf.emit_store_rax(*dst);
            }
            Op::Lt { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_cmp_set(0x9C); // setl
                buf.emit_store_rax(*dst);
            }
            Op::Le { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_cmp_set(0x9E); // setle
                buf.emit_store_rax(*dst);
            }
            Op::Gt { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_cmp_set(0x9F); // setg
                buf.emit_store_rax(*dst);
            }
            Op::Ge { dst, lhs, rhs } => {
                buf.emit_load_rax(*lhs);
                buf.emit_load_rcx(*rhs);
                buf.emit_cmp_set(0x9D); // setge
                buf.emit_store_rax(*dst);
            }
            Op::LoopHeader { .. } | Op::Nop => {}
            Op::Jump { target } => {
                let p = buf.emit_jmp_placeholder();
                jumps.push((p, *target));
            }
            Op::JumpIfFalse { cond, target } => {
                buf.emit_load_rax(*cond);
                let p = buf.emit_jz_placeholder();
                jumps.push((p, *target));
            }
            Op::JumpIfTrue { cond, target } => {
                buf.emit_load_rax(*cond);
                let p = buf.emit_jnz_placeholder();
                jumps.push((p, *target));
            }
            Op::Return { src } => {
                buf.emit_load_rax(*src);
                buf.emit_epilogue();
            }
            _ => {
                buf.supported_all = false;
            }
        }
    }
    pc_offsets.push(buf.len());
    for (patch_off, target_bc) in jumps {
        let tgt = pc_offsets
            .get(target_bc as usize)
            .copied()
            .unwrap_or(buf.len());
        buf.patch_rel32(patch_off, tgt);
    }
    buf.emit_mov_rax_imm64(0);
    buf.emit_epilogue();
    buf
}
