#![forbid(unsafe_code)]
//! Tier 1 Sparkplug linear AArch64 machine-code emitter for `BytecodeProto`.
//!
//! ABI for emitted functions: `extern "C" fn(regs: *mut i64, reg_count: u64) -> i64`
//! (`x0 = regs`, `x1 = reg_count`, `x0 = return value`).
//! Emits fixed-width 32-bit little-endian ARM64 instructions verifiable on any host.

use super::super::bytecode::{BytecodeProto, Constant, Op};
use super::x86_64::SparkplugSafepoint;

/// Assembled AArch64 instruction buffer (always a multiple of 4 bytes).
#[derive(Clone, Debug)]
pub struct AArch64Buffer {
    pub words: Vec<u32>,
    pub safepoints: Vec<SparkplugSafepoint>,
    pub supported_all: bool,
}

impl Default for AArch64Buffer {
    fn default() -> Self {
        Self::new()
    }
}

impl AArch64Buffer {
    pub fn new() -> Self {
        Self {
            words: Vec::with_capacity(64),
            safepoints: Vec::new(),
            supported_all: true,
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.words.len() * 4);
        for w in &self.words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }

    /// `stp x29, x30, [sp, #-16]!; mov x29, sp; stp x19, x20, [sp, #-16]!; mov x19, x0`
    pub fn emit_prologue(&mut self) {
        self.words.push(0xA9BF_7BFD); // stp x29, x30, [sp, #-16]!
        self.words.push(0x9100_03FD); // mov x29, sp
        self.words.push(0xA9BF_53F3); // stp x19, x20, [sp, #-16]!
        self.words.push(0xAA00_03F3); // mov x19, x0
    }

    /// `ldp x19, x20, [sp], #16; ldp x29, x30, [sp], #16; ret`
    pub fn emit_epilogue(&mut self) {
        self.words.push(0xA8C1_53F3); // ldp x19, x20, [sp], #16
        self.words.push(0xA8C1_7BFD); // ldp x29, x30, [sp], #16
        self.words.push(0xD65F_03C0); // ret
    }

    /// `movz/movk` materialization of a 64-bit immediate into `x9`.
    pub fn emit_mov_x9_imm64(&mut self, imm: i64) {
        let u = imm as u64;
        self.words.push(0xD280_0009 | (((u & 0xFFFF) as u32) << 5));
        let h1 = ((u >> 16) & 0xFFFF) as u32;
        let h2 = ((u >> 32) & 0xFFFF) as u32;
        let h3 = ((u >> 48) & 0xFFFF) as u32;
        if h1 != 0 {
            self.words.push(0xF2A0_0009 | (h1 << 5));
        }
        if h2 != 0 {
            self.words.push(0xF2C0_0009 | (h2 << 5));
        }
        if h3 != 0 {
            self.words.push(0xF2E0_0009 | (h3 << 5));
        }
    }

    /// `ldr x9, [x19, #(reg * 8)]`
    pub fn emit_load_x9(&mut self, reg: u16) {
        let imm12 = (reg as u32) & 0xFFF;
        self.words.push(0xF940_0269 | (imm12 << 10));
    }

    /// `ldr x10, [x19, #(reg * 8)]`
    pub fn emit_load_x10(&mut self, reg: u16) {
        let imm12 = (reg as u32) & 0xFFF;
        self.words.push(0xF940_026A | (imm12 << 10));
    }

    /// `str x9, [x19, #(reg * 8)]`
    pub fn emit_store_x9(&mut self, reg: u16) {
        let imm12 = (reg as u32) & 0xFFF;
        self.words.push(0xF900_0269 | (imm12 << 10));
    }

    /// `add x9, x9, x10`
    pub fn emit_add(&mut self) {
        self.words.push(0x8B0A_0129);
    }

    /// `sub x9, x9, x10`
    pub fn emit_sub(&mut self) {
        self.words.push(0xCB0A_0129);
    }

    /// `mul x9, x9, x10`
    pub fn emit_mul(&mut self) {
        self.words.push(0x9B0A_7D29);
    }

    /// `neg x9, x9` (`sub x9, xzr, x9`)
    pub fn emit_neg(&mut self) {
        self.words.push(0xCB09_03E9);
    }

    /// `and x9, x9, x10`
    pub fn emit_and(&mut self) {
        self.words.push(0x8A0A_0129);
    }

    /// `orr x9, x9, x10`
    pub fn emit_orr(&mut self) {
        self.words.push(0xAA0A_0129);
    }

    /// `eor x9, x9, x10`
    pub fn emit_eor(&mut self) {
        self.words.push(0xCA0A_0129);
    }

    /// `cmp x9, x10; cset x9, cond` (inverted cond bit for `cset`).
    pub fn emit_cmp_cset(&mut self, inv_cond: u32) {
        self.words.push(0xEB0A_013F); // cmp x9, x10
        self.words.push(0x9A9F_07E9 | ((inv_cond & 0xF) << 12)); // cset x9, cond
    }

    pub fn emit_b_placeholder(&mut self) -> usize {
        let idx = self.words.len();
        self.words.push(0x1400_0000);
        idx
    }

    pub fn emit_cbz_x9_placeholder(&mut self) -> usize {
        let idx = self.words.len();
        self.words.push(0xB400_0009);
        idx
    }

    pub fn emit_cbnz_x9_placeholder(&mut self) -> usize {
        let idx = self.words.len();
        self.words.push(0xB500_0009);
        idx
    }

    pub fn patch_branch(&mut self, idx: usize, target_word: usize, is_cb: bool) {
        let delta = target_word as i32 - idx as i32;
        if is_cb {
            let imm19 = (delta as u32) & 0x7_FFFF;
            self.words[idx] = (self.words[idx] & 0xFF00_001F) | (imm19 << 5);
        } else {
            let imm26 = (delta as u32) & 0x03FF_FFFF;
            self.words[idx] = (self.words[idx] & 0xFC00_0000) | imm26;
        }
    }
}

/// Compile the integer/control-flow fast path of `proto` into AArch64 machine code.
pub fn emit_aarch64(proto: &BytecodeProto) -> AArch64Buffer {
    let mut buf = AArch64Buffer::new();
    let mut pc_words = Vec::with_capacity(proto.ops.len() + 1);
    let mut jumps: Vec<(usize, u32, bool)> = Vec::new();
    buf.emit_prologue();

    for (pc, op) in proto.ops.iter().enumerate() {
        pc_words.push(buf.words.len());
        buf.safepoints.push(SparkplugSafepoint {
            bc_pc: pc as u32,
            code_offset: (buf.words.len() * 4) as u32,
            live_reg_bitmap: (1u64.wrapping_shl(proto.register_count.min(63) as u32)).wrapping_sub(1),
        });
        match op {
            Op::LoadConst { dst, idx } => match proto.consts.get(*idx as usize) {
                Some(Constant::Int(n)) => {
                    buf.emit_mov_x9_imm64(*n);
                    buf.emit_store_x9(*dst);
                }
                Some(Constant::Bool(b)) => {
                    buf.emit_mov_x9_imm64(if *b { 1 } else { 0 });
                    buf.emit_store_x9(*dst);
                }
                Some(Constant::Nil) => {
                    buf.emit_mov_x9_imm64(0);
                    buf.emit_store_x9(*dst);
                }
                _ => buf.supported_all = false,
            },
            Op::Move { dst, src } => {
                buf.emit_load_x9(*src);
                buf.emit_store_x9(*dst);
            }
            Op::Add { dst, lhs, rhs, .. } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_add();
                buf.emit_store_x9(*dst);
            }
            Op::Sub { dst, lhs, rhs, .. } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_sub();
                buf.emit_store_x9(*dst);
            }
            Op::Mul { dst, lhs, rhs, .. } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_mul();
                buf.emit_store_x9(*dst);
            }
            Op::Neg { dst, src } => {
                buf.emit_load_x9(*src);
                buf.emit_neg();
                buf.emit_store_x9(*dst);
            }
            Op::BitAnd { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_and();
                buf.emit_store_x9(*dst);
            }
            Op::BitOr { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_orr();
                buf.emit_store_x9(*dst);
            }
            Op::BitXor { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_eor();
                buf.emit_store_x9(*dst);
            }
            Op::Eq { dst, lhs, rhs } | Op::StrictEq { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_cmp_cset(1); // ne (inverted eq)
                buf.emit_store_x9(*dst);
            }
            Op::Neq { dst, lhs, rhs } | Op::StrictNeq { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_cmp_cset(0); // eq (inverted ne)
                buf.emit_store_x9(*dst);
            }
            Op::Lt { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_cmp_cset(10); // ge (inverted lt)
                buf.emit_store_x9(*dst);
            }
            Op::Le { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_cmp_cset(12); // gt (inverted le)
                buf.emit_store_x9(*dst);
            }
            Op::Gt { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_cmp_cset(13); // le (inverted gt)
                buf.emit_store_x9(*dst);
            }
            Op::Ge { dst, lhs, rhs } => {
                buf.emit_load_x9(*lhs);
                buf.emit_load_x10(*rhs);
                buf.emit_cmp_cset(11); // lt (inverted ge)
                buf.emit_store_x9(*dst);
            }
            Op::LoopHeader { .. } | Op::Nop => {}
            Op::Jump { target } => {
                let p = buf.emit_b_placeholder();
                jumps.push((p, *target, false));
            }
            Op::JumpIfFalse { cond, target } => {
                buf.emit_load_x9(*cond);
                let p = buf.emit_cbz_x9_placeholder();
                jumps.push((p, *target, true));
            }
            Op::JumpIfTrue { cond, target } => {
                buf.emit_load_x9(*cond);
                let p = buf.emit_cbnz_x9_placeholder();
                jumps.push((p, *target, true));
            }
            Op::Return { src } => {
                buf.emit_load_x9(*src);
                buf.words.push(0xAA09_03E0); // mov x0, x9
                buf.emit_epilogue();
            }
            _ => buf.supported_all = false,
        }
    }
    pc_words.push(buf.words.len());
    for (patch_idx, target_bc, is_cb) in jumps {
        let tgt = pc_words
            .get(target_bc as usize)
            .copied()
            .unwrap_or(buf.words.len());
        buf.patch_branch(patch_idx, tgt, is_cb);
    }
    buf.words.push(0xD280_0000); // mov x0, #0
    buf.emit_epilogue();
    buf
}

/// Emit valid 4-byte-aligned AAPCS64 machine code for ANY mixed-type polyglot [`BytecodeProto`]
/// using the helper-assisted ABI:
/// `extern "C" fn(ctx: *mut SparkplugRuntimeCtx, helpers: *const SparkplugHelperTable) -> i32`.
pub fn emit_aarch64_polyglot(proto: &BytecodeProto) -> AArch64Buffer {
    let mut buf = AArch64Buffer::new();
    let op_count = proto.ops.len();
    let mut pc_words: Vec<usize> = Vec::with_capacity(op_count + 1);
    let mut jumps: Vec<(usize, u32, bool)> = Vec::new();
    let mut exit_jumps: Vec<(usize, bool)> = Vec::new();

    // stp x29, x30, [sp, #-16]!; mov x29, sp; stp x19, x20, [sp, #-16]!
    buf.words.push(0xA9BF_7BFD);
    buf.words.push(0x9100_03FD);
    buf.words.push(0xA9BF_53F3);
    // mov x19, x0 (ctx); mov x20, x1 (helpers)
    buf.words.push(0xAA00_03F3);
    buf.words.push(0xAA01_03F4);

    // OSR / dynamic resume dispatch table on ctx.osr_entry_pc (offset 0).
    let mut osr_jumps: Vec<(usize, u32)> = Vec::new();
    buf.words.push(0xB940_0269); // ldr w9, [x19, #0]
    let skip_osr = buf.words.len();
    buf.words.push(0x3400_0009); // cbz w9, start_word
    for pc in 1..op_count {
        if pc < 4096 {
            buf.words.push(0x7100_013F | ((pc as u32) << 10)); // cmp w9, #pc
        } else {
            let pcu = pc as u32;
            buf.words.push(0x5280_000A | ((pcu & 0xFFFF) << 5)); // movz w10, lo
            if pcu > 0xFFFF {
                buf.words.push(0x72A0_000A | ((pcu >> 16) << 5)); // movk w10, hi, lsl #16
            }
            buf.words.push(0x6B0A_013F); // cmp w9, w10
        }
        let beq_idx = buf.words.len();
        buf.words.push(0x5400_0000); // b.eq target (cond=0 eq)
        osr_jumps.push((beq_idx, pc as u32));
    }
    let start_word = buf.words.len();
    buf.patch_branch(skip_osr, start_word, true);

    for (pc, op) in proto.ops.iter().enumerate() {
        pc_words.push(buf.words.len());
        match op {
            Op::Nop => {}
            Op::Jump { target } => {
                let p = buf.emit_b_placeholder();
                jumps.push((p, *target, false));
            }
            Op::JumpIfFalse { cond, target } => {
                buf.words.push(0xAA13_03E0); // mov x0, x19
                emit_mov_w1_u32(&mut buf, *cond as u32);
                buf.words.push(0xF940_0A90); // ldr x16, [x20, #16]
                buf.words.push(0xD63F_0200); // blr x16
                buf.words.push(0x2A00_03E9); // mov w9, w0 (zero-extend i32)
                let p = buf.emit_cbz_x9_placeholder();
                jumps.push((p, *target, true));
            }
            Op::JumpIfTrue { cond, target } => {
                buf.words.push(0xAA13_03E0);
                emit_mov_w1_u32(&mut buf, *cond as u32);
                buf.words.push(0xF940_0A90); // ldr x16, [x20, #16]
                buf.words.push(0xD63F_0200); // blr x16
                buf.words.push(0x2A00_03E9); // mov w9, w0 (zero-extend i32)
                let p = buf.emit_cbnz_x9_placeholder();
                jumps.push((p, *target, true));
            }
            Op::LoopHeader { .. } => {
                buf.safepoints.push(SparkplugSafepoint {
                    bc_pc: pc as u32,
                    code_offset: (buf.words.len() * 4) as u32,
                    live_reg_bitmap: 0,
                });
                buf.words.push(0xAA13_03E0);
                emit_mov_w1_u32(&mut buf, pc as u32);
                buf.words.push(0xF940_0690); // ldr x16, [x20, #8]
                buf.words.push(0xD63F_0200); // blr x16
                buf.words.push(0x2A00_03E9); // mov w9, w0 (zero-extend i32)
                exit_jumps.push((buf.emit_cbnz_x9_placeholder(), true));
            }
            Op::Return { src } => {
                buf.words.push(0xAA13_03E0);
                emit_mov_w1_u32(&mut buf, *src as u32);
                buf.words.push(0xF940_0E90); // ldr x16, [x20, #24]
                buf.words.push(0xD63F_0200); // blr x16
                buf.words.push(0x5280_0000); // mov w0, #0
                exit_jumps.push((buf.emit_b_placeholder(), false));
            }
            _ => {
                buf.words.push(0xAA13_03E0);
                emit_mov_w1_u32(&mut buf, pc as u32);
                buf.words.push(0xF940_0290); // ldr x16, [x20, #0]
                buf.words.push(0xD63F_0200); // blr x16
                buf.words.push(0x2A00_03E9); // mov w9, w0 (zero-extend i32)
                exit_jumps.push((buf.emit_cbnz_x9_placeholder(), true));
            }
        }
    }

    let end_word = buf.words.len();
    pc_words.push(end_word);
    buf.words.push(0x5280_0000); // mov w0, #0

    let epilogue_word = buf.words.len();
    // ldp x19, x20, [sp], #16; ldp x29, x30, [sp], #16; ret
    buf.words.push(0xA8C1_53F3);
    buf.words.push(0xA8C1_7BFD);
    buf.words.push(0xD65F_03C0);

    for (patch_idx, target_bc, is_cb) in jumps {
        let tgt = pc_words
            .get(target_bc as usize)
            .copied()
            .unwrap_or(end_word);
        buf.patch_branch(patch_idx, tgt, is_cb);
    }
    for (patch_idx, target_bc) in osr_jumps {
        let tgt = pc_words
            .get(target_bc as usize)
            .copied()
            .unwrap_or(end_word);
        buf.patch_branch(patch_idx, tgt, true);
    }
    for (patch_idx, is_cb) in exit_jumps {
        buf.patch_branch(patch_idx, epilogue_word, is_cb);
    }
    buf.supported_all = true;
    buf
}

#[inline]
fn emit_mov_w1_u32(buf: &mut AArch64Buffer, val: u32) {
    buf.words.push(0x5280_0001 | ((val & 0xFFFF) << 5)); // movz w1, lo
    if val > 0xFFFF {
        buf.words.push(0x72A0_0001 | ((val >> 16) << 5)); // movk w1, hi, lsl #16
    }
}
