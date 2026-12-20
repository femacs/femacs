#![forbid(unsafe_code)]
//! Exact moving GC subsystem (`stackmap`, `handles`, `scavenger`, `card_table`, `shared_space`).

pub mod card_table;
pub mod handles;
pub mod scavenger;
pub mod shared_space;
pub mod stackmap;
