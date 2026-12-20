#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Tier 1 Sparkplug template compiler driver reusing [`crate::jit::mem::JitCodeSlab`].

pub mod aarch64;
pub mod x86_64;

use std::collections::HashMap;
use std::time::Instant;

use crate::jit::mem::JitCodeSlab;

use super::bytecode::BytecodeProto;
use super::interp::PolyValue;

/// Native entry signature emitted by both `x86_64` and `aarch64` Sparkplug backends.
pub type SparkplugEntryFn = extern "C" fn(regs: *mut i64, reg_count: u64) -> i64;

/// Metadata for a compiled Sparkplug function stored inside [`SparkplugCache`].
#[derive(Clone, Debug)]
pub struct CompiledSparkplug {
    pub proto_id: u64,
    pub code_ptr: usize,
    pub code_len: usize,
    pub compile_nanos: u64,
    pub register_count: usize,
    pub supported_all: bool,
    pub arch: &'static str,
    pub safepoints: Vec<x86_64::SparkplugSafepoint>,
}

/// Per-isolate executable code cache for Tier 1 Sparkplug artifacts.
pub struct SparkplugCache {
    slab: JitCodeSlab,
    entries: HashMap<u64, CompiledSparkplug>,
    pub total_compiles: u64,
    pub total_compile_nanos: u64,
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
        }
    }

    /// Compile `proto` for the host architecture (and record safepoints).
    pub fn compile(&mut self, proto: &BytecodeProto) -> Option<CompiledSparkplug> {
        if let Some(existing) = self.entries.get(&proto.id) {
            return Some(existing.clone());
        }
        let t0 = Instant::now();
        #[cfg(target_arch = "x86_64")]
        let (bytes, supported_all, safepoints, arch) = {
            let em = x86_64::emit_x86_64(proto);
            (em.bytes, em.supported_all, em.safepoints, "x86_64")
        };
        #[cfg(target_arch = "aarch64")]
        let (bytes, supported_all, safepoints, arch) = {
            let em = aarch64::emit_aarch64(proto);
            (em.to_bytes(), em.supported_all, em.safepoints, "aarch64")
        };
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let (bytes, supported_all, safepoints, arch) = (Vec::new(), false, Vec::new(), "unsupported");

        if !supported_all || bytes.is_empty() {
            return None;
        }
        let ptr = self.slab.allocate(&bytes).ok()?;
        let elapsed = t0.elapsed().as_nanos() as u64;
        let compiled = CompiledSparkplug {
            proto_id: proto.id,
            code_ptr: ptr as usize,
            code_len: bytes.len(),
            compile_nanos: elapsed,
            register_count: (proto.register_count as usize).max(1),
            supported_all,
            arch,
            safepoints,
        };
        self.total_compiles = self.total_compiles.saturating_add(1);
        self.total_compile_nanos = self.total_compile_nanos.saturating_add(elapsed);
        self.entries.insert(proto.id, compiled.clone());
        Some(compiled)
    }

    /// Look up a previously compiled Sparkplug entry.
    #[inline]
    pub fn get(&self, proto_id: u64) -> Option<&CompiledSparkplug> {
        self.entries.get(&proto_id)
    }

    /// Invalidate a compiled entry (e.g. when a watchpoint fires).
    pub fn invalidate(&mut self, proto_id: u64) {
        self.entries.remove(&proto_id);
    }

    /// Execute a compiled Sparkplug function over integer [`PolyValue`] arguments.
    /// Returns `None` if arguments are non-integer or `code_ptr == 0`.
    pub fn execute_int(&self, compiled: &CompiledSparkplug, args: &[PolyValue]) -> Option<PolyValue> {
        if compiled.code_ptr == 0 {
            return None;
        }
        let mut regs = vec![0i64; compiled.register_count.max(args.len())];
        for (i, a) in args.iter().enumerate() {
            match a {
                PolyValue::Int(n) => regs[i] = *n,
                PolyValue::Bool(b) => regs[i] = if *b { 1 } else { 0 },
                PolyValue::Nil => regs[i] = 0,
                _ => return None,
            }
        }
        // SAFETY: `compiled.code_ptr` was allocated and sealed RX by `self.slab.publish`
        // with the exact ABI `extern "C" fn(*mut i64, u64) -> i64`; `regs` is exclusively
        // owned and has length >= `compiled.register_count`.
        let res = unsafe {
            let f: SparkplugEntryFn = core::mem::transmute(compiled.code_ptr);
            f(regs.as_mut_ptr(), regs.len() as u64)
        };
        Some(PolyValue::Int(res))
    }

    pub fn compiled_count(&self) -> usize {
        self.entries.len()
    }
}
