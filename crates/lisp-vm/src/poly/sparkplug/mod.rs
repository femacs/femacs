#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Tier 1 Sparkplug template compiler driver reusing [`crate::jit::mem::JitCodeSlab`].
//!
//! Provides two REAL native execution tiers under one unified executable slab cache:
//! 1. **Native pure-`i64` fast path**: single-pass x86_64 / AArch64 machine code directly
//!    over `regs: *mut i64` (zero IR, zero SSA, microsecond-range compile time).
//! 2. **Native polyglot frame-assisted Sparkplug path (`code_ptr != 0`)**: compiles ANY
//!    mixed-type JS/TS/Eliscript/`.elc` function to real native x86_64 / AArch64 machine code
//!    invoking [`SparkplugHelperTable`] (`sp_exec_op`, `sp_loop_backedge_osr`, `sp_is_truthy`,
//!    `sp_set_return`) with true native branches and **Tier 0 -> Tier 1 loop OSR re-entry**!

pub mod aarch64;
pub mod x86_64;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crate::jit::mem::JitCodeSlab;

use super::bytecode::{BytecodeProto, Op};
use super::interp::{self, InterpFrame, PolyHeap, PolyValue, StepControl};

/// Native entry signature emitted for pure-`i64` Sparkplug fast-path functions.
pub type SparkplugEntryFn = extern "C" fn(regs: *mut i64, reg_count: u64) -> i64;

/// Native entry signature emitted for mixed-type polyglot Sparkplug functions.
pub type PolyglotSparkplugEntryFn =
    extern "C" fn(ctx: *mut SparkplugRuntimeCtx, helpers: *const SparkplugHelperTable) -> i32;

/// Runtime context passed to native polyglot Sparkplug code & helper trampolines.
///
/// `osr_entry_pc` MUST remain at byte offset `0` (read directly by emitted machine code).
#[repr(C)]
pub struct SparkplugRuntimeCtx {
    pub osr_entry_pc: u32,
    pub next_pc: u32,
    pub heap: *mut PolyHeap,
    pub frame: *mut InterpFrame,
    pub(crate) pending_control: Option<StepControl>,
    pub return_val: Option<PolyValue>,
    pub error_msg: Option<String>,
    pub step_count: u64,
    pub helper_calls: u64,
}

/// Function pointer table of `extern "C"` runtime helpers (fixed 8-byte offsets `0/8/16/24`).
#[repr(C)]
pub struct SparkplugHelperTable {
    pub sp_exec_op: extern "C" fn(*mut SparkplugRuntimeCtx, u32) -> i32,
    pub sp_loop_backedge_osr: extern "C" fn(*mut SparkplugRuntimeCtx, u32) -> i32,
    pub sp_is_truthy: extern "C" fn(*mut SparkplugRuntimeCtx, u32) -> i32,
    pub sp_set_return: extern "C" fn(*mut SparkplugRuntimeCtx, u32) -> i32,
}

const MAX_SPARKPLUG_STEPS: u64 = 5_000_000;

extern "C" fn helper_exec_op(ctx: *mut SparkplugRuntimeCtx, pc: u32) -> i32 {
    if ctx.is_null() {
        return 1;
    }
    // SAFETY: Caller constructs `SparkplugRuntimeCtx` on the owning thread with live pointers
    // to `heap` and `frame` for the synchronous duration of `execute_polyglot`.
    unsafe {
        let c = &mut *ctx;
        c.helper_calls = c.helper_calls.saturating_add(1);
        c.step_count = c.step_count.saturating_add(1);
        if c.step_count > MAX_SPARKPLUG_STEPS {
            c.error_msg = Some("sparkplug step limit exceeded".to_string());
            return 1;
        }
        let heap = &mut *c.heap;
        let frame = &mut *c.frame;
        frame.pc = pc as usize;
        match interp::step_one_op(heap, frame) {
            Ok(StepControl::Next) => {
                if frame.pc != (pc as usize) + 1 {
                    c.next_pc = frame.pc as u32;
                    2
                } else {
                    0
                }
            }
            Ok(StepControl::Jump(tgt)) => {
                c.next_pc = tgt as u32;
                2
            }
            Ok(StepControl::Return(val)) => {
                c.return_val = Some(val);
                3
            }
            Ok(ctrl) => {
                c.pending_control = Some(ctrl);
                4
            }
            Err(e) => {
                c.error_msg = Some(e);
                1
            }
        }
    }
}

extern "C" fn helper_loop_backedge_osr(ctx: *mut SparkplugRuntimeCtx, pc: u32) -> i32 {
    if ctx.is_null() {
        return 1;
    }
    // SAFETY: Caller guarantees valid live `SparkplugRuntimeCtx` for synchronous execution.
    unsafe {
        let c = &mut *ctx;
        c.step_count = c.step_count.saturating_add(1);
        if c.step_count > MAX_SPARKPLUG_STEPS {
            c.error_msg = Some("sparkplug loop step limit exceeded".to_string());
            return 1;
        }
        let heap = &mut *c.heap;
        let frame = &mut *c.frame;
        heap.feedback_for(&frame.proto).record_backedge();
        if heap.gc_alloc_since_minor >= heap.gc_minor_threshold {
            let regs_snap = frame.regs.clone();
            let _ = heap.run_minor_gc(&regs_snap, &[]);
        }
        c.next_pc = pc;
        0
    }
}

extern "C" fn helper_is_truthy(ctx: *mut SparkplugRuntimeCtx, cond_reg: u32) -> i32 {
    if ctx.is_null() {
        return 0;
    }
    // SAFETY: Caller guarantees valid live `SparkplugRuntimeCtx` for synchronous execution.
    unsafe {
        let c = &mut *ctx;
        c.helper_calls = c.helper_calls.saturating_add(1);
        let frame = &*c.frame;
        if frame
            .regs
            .get(cond_reg as usize)
            .is_some_and(|v| v.is_truthy())
        {
            1
        } else {
            0
        }
    }
}

extern "C" fn helper_set_return(ctx: *mut SparkplugRuntimeCtx, src_reg: u32) -> i32 {
    if ctx.is_null() {
        return 1;
    }
    // SAFETY: Caller guarantees valid live `SparkplugRuntimeCtx` for synchronous execution.
    unsafe {
        let c = &mut *ctx;
        c.helper_calls = c.helper_calls.saturating_add(1);
        let frame = &*c.frame;
        c.return_val = Some(
            frame
                .regs
                .get(src_reg as usize)
                .cloned()
                .unwrap_or(PolyValue::Nil),
        );
        0
    }
}

/// Shared constant helper table (zero `static mut`).
pub static DEFAULT_HELPER_TABLE: SparkplugHelperTable = SparkplugHelperTable {
    sp_exec_op: helper_exec_op,
    sp_loop_backedge_osr: helper_loop_backedge_osr,
    sp_is_truthy: helper_is_truthy,
    sp_set_return: helper_set_return,
};

/// Single-pass execution mode selected for a compiled Sparkplug artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SparkplugMode {
    /// Pure native x86_64/aarch64 `i64` machine code.
    NativeInt64,
    /// Native x86_64/aarch64 polyglot frame-assisted machine code backed by `SparkplugHelperTable`.
    PolyglotAssisted,
}

/// Metadata for a compiled Sparkplug function stored inside [`SparkplugCache`].
#[derive(Clone, Debug)]
pub struct CompiledSparkplug {
    pub proto_id: u64,
    pub mode: SparkplugMode,
    pub code_ptr: usize,
    pub code_len: usize,
    pub compile_nanos: u64,
    pub register_count: usize,
    pub supported_all: bool,
    pub arch: &'static str,
    pub safepoints: Vec<x86_64::SparkplugSafepoint>,
    /// PC -> native byte offset map for Tier 0 -> Tier 1 loop OSR entry.
    pub osr_entries: Vec<(u32, u32)>,
}

/// Per-isolate executable code cache for Tier 1 Sparkplug artifacts.
pub struct SparkplugCache {
    slab: JitCodeSlab,
    entries: HashMap<u64, CompiledSparkplug>,
    pub total_compiles: u64,
    pub total_compile_nanos: u64,
    pub osr_entries_taken: u64,
    pub polyglot_native_runs: u64,
}

impl Default for SparkplugCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SparkplugCache {
    pub fn new() -> Self {
        Self {
            slab: JitCodeSlab::new(),
            entries: HashMap::new(),
            total_compiles: 0,
            total_compile_nanos: 0,
            osr_entries_taken: 0,
            polyglot_native_runs: 0,
        }
    }

    /// Compile `proto` in a single linear pass: emits pure `NativeInt64` machine code when
    /// all ops are integer-safe, otherwise emits native `PolyglotAssisted` machine code
    /// (`code_ptr != 0`) calling `SparkplugHelperTable`.
    pub fn compile(&mut self, proto: &BytecodeProto) -> Option<CompiledSparkplug> {
        if let Some(existing) = self.entries.get(&proto.id) {
            return Some(existing.clone());
        }
        let t0 = Instant::now();
        #[cfg(target_arch = "x86_64")]
        let (mode, bytes, supported_all, safepoints, arch) = {
            let em = x86_64::emit_x86_64(proto);
            if em.supported_all && !em.bytes.is_empty() {
                (SparkplugMode::NativeInt64, em.bytes, true, em.safepoints, "x86_64")
            } else {
                let poly_em = x86_64::emit_x86_64_polyglot(proto);
                (
                    SparkplugMode::PolyglotAssisted,
                    poly_em.bytes,
                    true,
                    poly_em.safepoints,
                    "x86_64",
                )
            }
        };
        #[cfg(target_arch = "aarch64")]
        let (mode, bytes, supported_all, safepoints, arch) = {
            let em = aarch64::emit_aarch64(proto);
            if em.supported_all && !em.words.is_empty() {
                (SparkplugMode::NativeInt64, em.to_bytes(), true, em.safepoints, "aarch64")
            } else {
                let poly_em = aarch64::emit_aarch64_polyglot(proto);
                (
                    SparkplugMode::PolyglotAssisted,
                    poly_em.to_bytes(),
                    true,
                    poly_em.safepoints,
                    "aarch64",
                )
            }
        };
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let (mode, bytes, supported_all, safepoints, arch) =
            (SparkplugMode::PolyglotAssisted, Vec::new(), false, Vec::new(), "unsupported");

        let osr_entries: Vec<(u32, u32)> = proto
            .ops
            .iter()
            .enumerate()
            .filter_map(|(pc, op)| match op {
                Op::LoopHeader { .. } => {
                    let off = safepoints
                        .iter()
                        .find(|sp| sp.bc_pc == pc as u32)
                        .map(|sp| sp.code_offset)
                        .unwrap_or(0);
                    Some((pc as u32, off))
                }
                _ => None,
            })
            .collect();

        let (code_ptr, code_len) = if !bytes.is_empty() {
            let ptr = self.slab.allocate(&bytes).ok()?;
            (ptr as usize, bytes.len())
        } else {
            (0, 0)
        };

        let elapsed = t0.elapsed().as_nanos() as u64;
        let compiled = CompiledSparkplug {
            proto_id: proto.id,
            mode,
            code_ptr,
            code_len,
            compile_nanos: elapsed,
            register_count: (proto.register_count as usize).max(1),
            supported_all,
            arch,
            safepoints,
            osr_entries,
        };
        self.total_compiles = self.total_compiles.saturating_add(1);
        self.total_compile_nanos = self.total_compile_nanos.saturating_add(elapsed);
        self.entries.insert(proto.id, compiled.clone());
        Some(compiled)
    }

    #[inline]
    pub fn get(&self, proto_id: u64) -> Option<&CompiledSparkplug> {
        self.entries.get(&proto_id)
    }

    pub fn invalidate(&mut self, proto_id: u64) {
        self.entries.remove(&proto_id);
    }

    #[inline]
    pub fn compiled_count(&self) -> usize {
        self.entries.len()
    }

    /// Average compile latency across all Sparkplug compilations in microseconds.
    pub fn avg_compile_us(&self) -> f64 {
        if self.total_compiles == 0 {
            0.0
        } else {
            (self.total_compile_nanos as f64 / self.total_compiles as f64) / 1_000.0
        }
    }

    /// Execute a compiled native `i64` Sparkplug function.
    pub fn execute_int(&self, compiled: &CompiledSparkplug, args: &[PolyValue]) -> Option<PolyValue> {
        if compiled.mode != SparkplugMode::NativeInt64 || compiled.code_ptr == 0 {
            return None;
        }
        let len = compiled.register_count.max(args.len());
        let mut inline = [0i64; 16];
        let mut overflow;
        let regs = if let Some(slots) = inline.get_mut(..len) {
            slots
        } else {
            overflow = vec![0i64; len];
            &mut overflow[..]
        };
        for (i, a) in args.iter().enumerate() {
            match a {
                PolyValue::Int(n) => regs[i] = *n,
                PolyValue::Bool(b) => regs[i] = if *b { 1 } else { 0 },
                PolyValue::Nil => regs[i] = 0,
                _ => return None,
            }
        }
        // SAFETY: `compiled.code_ptr` was allocated by `self.slab.allocate` with valid
        // executable permissions matching `SparkplugEntryFn` ABI and `regs` has length
        // `>= compiled.register_count`.
        let entry: SparkplugEntryFn = unsafe { core::mem::transmute(compiled.code_ptr) };
        let res = entry(regs.as_mut_ptr(), regs.len() as u64);
        Some(PolyValue::Int(res))
    }

    /// Execute ANY polyglot function through native Sparkplug machine code (`code_ptr != 0`),
    /// supporting direct loop OSR entry (`osr_pc`), nested calls, exceptions, and auto-GC.
    pub fn execute_polyglot(
        &mut self,
        heap: &mut PolyHeap,
        proto: Arc<BytecodeProto>,
        args: &[PolyValue],
        osr_pc: Option<u32>,
    ) -> Result<PolyValue, String> {
        let compiled = self
            .compile(&proto)
            .ok_or_else(|| "sparkplug compilation failed".to_string())?;
        if osr_pc.is_none() && compiled.mode == SparkplugMode::NativeInt64 {
            if let Some(val) = self.execute_int(&compiled, args) {
                return Ok(val);
            }
        }
        if osr_pc.is_some() {
            self.osr_entries_taken = self.osr_entries_taken.saturating_add(1);
        }
        if compiled.code_ptr == 0 || compiled.mode != SparkplugMode::PolyglotAssisted {
            let mut frame = InterpFrame::new(proto, Vec::new(), args);
            if let Some(pc) = osr_pc {
                frame.pc = pc as usize;
            }
            return interp::resume_frame(heap, frame);
        }

        self.polyglot_native_runs = self.polyglot_native_runs.saturating_add(1);
        let mut frame = InterpFrame::new(proto, Vec::new(), args);
        let mut call_stack: Vec<(InterpFrame, u16)> = Vec::new();
        let mut resume_pc = osr_pc.unwrap_or(0);
        let mut cur_code_ptr = compiled.code_ptr;

        loop {
            let mut ctx = SparkplugRuntimeCtx {
                osr_entry_pc: resume_pc,
                next_pc: resume_pc,
                heap: heap as *mut PolyHeap,
                frame: &mut frame as *mut InterpFrame,
                pending_control: None,
                return_val: None,
                error_msg: None,
                step_count: 0,
                helper_calls: 0,
            };
            // SAFETY: `cur_code_ptr` was allocated by `self.slab.allocate` with valid RX
            // permissions for `PolyglotSparkplugEntryFn`; `ctx` and `DEFAULT_HELPER_TABLE`
            // remain live for the synchronous call.
            let entry: PolyglotSparkplugEntryFn = unsafe { core::mem::transmute(cur_code_ptr) };
            let rc = entry(&mut ctx as *mut SparkplugRuntimeCtx, &DEFAULT_HELPER_TABLE);
            match rc {
                0 => {
                    let val = ctx.return_val.unwrap_or(PolyValue::Nil);
                    if let Some((mut caller, dst)) = call_stack.pop() {
                        if (dst as usize) >= caller.regs.len() {
                            caller.regs.resize((dst as usize) + 1, PolyValue::Nil);
                        }
                        caller.regs[dst as usize] = val;
                        let caller_compiled = self
                            .compile(&caller.proto)
                            .ok_or_else(|| "sparkplug caller compile failed".to_string())?;
                        cur_code_ptr = caller_compiled.code_ptr;
                        resume_pc = caller.pc as u32;
                        frame = caller;
                    } else {
                        return Ok(val);
                    }
                }
                1 => return Err(ctx.error_msg.unwrap_or_else(|| "sparkplug runtime error".to_string())),
                2 => {
                    resume_pc = ctx.next_pc;
                }
                3 => {
                    let val = ctx.return_val.unwrap_or(PolyValue::Nil);
                    if let Some((mut caller, dst)) = call_stack.pop() {
                        if (dst as usize) >= caller.regs.len() {
                            caller.regs.resize((dst as usize) + 1, PolyValue::Nil);
                        }
                        caller.regs[dst as usize] = val;
                        let caller_compiled = self
                            .compile(&caller.proto)
                            .ok_or_else(|| "sparkplug caller compile failed".to_string())?;
                        cur_code_ptr = caller_compiled.code_ptr;
                        resume_pc = caller.pc as u32;
                        frame = caller;
                    } else {
                        return Ok(val);
                    }
                }
                4 => match ctx.pending_control {
                    Some(StepControl::CallFrame { callee, dst }) => {
                        let callee_res = interp::resume_frame(heap, callee)?;
                        if (dst as usize) >= frame.regs.len() {
                            frame.regs.resize((dst as usize) + 1, PolyValue::Nil);
                        }
                        frame.regs[dst as usize] = callee_res;
                        resume_pc = frame.pc as u32;
                    }
                    Some(StepControl::TailCallFrame(callee)) => {
                        let callee_res = interp::resume_frame(heap, callee)?;
                        if let Some((mut caller, dst)) = call_stack.pop() {
                            if (dst as usize) >= caller.regs.len() {
                                caller.regs.resize((dst as usize) + 1, PolyValue::Nil);
                            }
                            caller.regs[dst as usize] = callee_res;
                            let caller_compiled = self
                            .compile(&caller.proto)
                            .ok_or_else(|| "sparkplug caller compile failed".to_string())?;
                            cur_code_ptr = caller_compiled.code_ptr;
                            resume_pc = caller.pc as u32;
                            frame = caller;
                        } else {
                            return Ok(callee_res);
                        }
                    }
                    Some(StepControl::Throw(err)) => {
                        if let Some((catch_pc, err_reg)) = frame.handlers.pop() {
                            if (err_reg as usize) >= frame.regs.len() {
                                frame.regs.resize((err_reg as usize) + 1, PolyValue::Nil);
                            }
                            frame.regs[err_reg as usize] = err;
                            resume_pc = catch_pc as u32;
                        } else {
                            return Err(err.to_display_string());
                        }
                    }
                    _ => return Err("unexpected sparkplug control transition".to_string()),
                },
                other => return Err(format!("unexpected sparkplug exit code {other}")),
            }
        }
    }
}
