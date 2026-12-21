#![forbid(unsafe_code)]
//! Exact deoptimization metadata, Tier 2 → Tier 0 frame reconstruction,
//! and deopt-storm circuit breaker.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::super::bytecode::BytecodeProto;
use super::super::interp::{InterpFrame, PolyHeap, PolyValue, resume_frame};

/// After this many deopts on a single prototype, pin it to Sparkplug (avoid recompiling storm).
pub const DEOPT_STORM_THRESHOLD: u32 = 5;

/// Cause of a speculative Tier 2 deoptimization exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeoptReason {
    WatchpointFired(String),
    SmiGuardFailed,
    ShapeGuardFailed,
    Overflow,
    ExplicitBailout(String),
}

/// Circuit breaker preventing repeated Tier 2 recompilation on oscillating functions.
#[derive(Clone, Debug, Default)]
pub struct DeoptCircuitBreaker {
    counts: HashMap<u64, u32>,
    pinned_sparkplug: HashSet<u64>,
    pub total_deopts: u64,
}

impl DeoptCircuitBreaker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a deopt for `proto_id`. Returns `true` when the breaker trips.
    pub fn record_deopt(&mut self, proto_id: u64) -> bool {
        self.total_deopts = self.total_deopts.saturating_add(1);
        let c = self.counts.entry(proto_id).or_insert(0);
        *c = c.saturating_add(1);
        if *c >= DEOPT_STORM_THRESHOLD {
            self.pinned_sparkplug.insert(proto_id);
            return true;
        }
        false
    }

    /// True if `proto_id` has tripped the deopt-storm circuit breaker.
    #[inline]
    pub fn is_pinned_sparkplug(&self, proto_id: u64) -> bool {
        self.pinned_sparkplug.contains(&proto_id)
    }

    pub fn deopt_count(&self, proto_id: u64) -> u32 {
        self.counts.get(&proto_id).copied().unwrap_or(0)
    }
}

/// Captured interpreter state sufficient to resume accurately in Tier 0.
#[derive(Clone, Debug)]
pub struct DeoptFrameState {
    pub proto: Arc<BytecodeProto>,
    pub resume_pc: usize,
    pub saved_regs: Vec<PolyValue>,
    pub saved_upvalues: Vec<PolyValue>,
    pub reason: DeoptReason,
}

impl DeoptFrameState {
    /// Materialize a live Tier 0 [`InterpFrame`] from this deopt snapshot.
    pub fn materialize_frame(&self) -> InterpFrame {
        InterpFrame {
            proto: Arc::clone(&self.proto),
            pc: self.resume_pc,
            regs: self.saved_regs.clone(),
            upvalues: self.saved_upvalues.clone(),
            this_val: PolyValue::Imm(crate::poly::imm::ImmKind::JsUndefined, 0),
            call_args: Vec::new(),
            handlers: Vec::new(),
        }
    }

    /// Reconstruct the Tier 0 frame, record deopt telemetry, and resume execution.
    pub fn execute_fallback(&self, heap: &mut PolyHeap) -> Result<PolyValue, String> {
        heap.feedback_for(&self.proto).record_deopt();
        let frame = self.materialize_frame();
        resume_frame(heap, frame)
    }
}
