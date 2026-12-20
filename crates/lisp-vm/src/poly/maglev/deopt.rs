#![forbid(unsafe_code)]
//! Exact deoptimization metadata and Tier 2 → Tier 0 frame reconstruction.

use std::sync::Arc;

use super::super::bytecode::BytecodeProto;
use super::super::interp::{InterpFrame, PolyHeap, PolyValue, resume_frame};

/// Cause of a speculative Tier 2 deoptimization exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeoptReason {
    WatchpointFired(String),
    SmiGuardFailed,
    ShapeGuardFailed,
    Overflow,
    ExplicitBailout(String),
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
