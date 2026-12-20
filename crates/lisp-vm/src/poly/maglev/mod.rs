#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Tier 2 Maglev mid-tier optimizer, Cranelift lowering, and exact deoptimization.

pub mod deopt;
pub mod ir;
pub mod lower_cranelift;
pub mod optimize;
