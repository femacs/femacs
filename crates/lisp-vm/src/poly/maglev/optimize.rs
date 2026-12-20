#![forbid(unsafe_code)]
//! Maglev SSA optimization passes: constant folding, redundant guard elimination, DCE.

use std::collections::{HashMap, HashSet};

use super::ir::{MaglevGraph, MaglevOp, NodeId};

/// Summary statistics produced by [`optimize_graph`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptStats {
    pub folded_constants: usize,
    pub eliminated_guards: usize,
    pub eliminated_dead_nodes: usize,
}

/// Run constant folding, redundant `CheckSmi` elimination, and dead-node elimination.
pub fn optimize_graph(graph: &mut MaglevGraph) -> OptStats {
    let mut stats = OptStats::default();
    let mut const_ints: HashMap<NodeId, i64> = HashMap::new();
    let mut checked_smi: HashSet<NodeId> = HashSet::new();

    for block in &mut graph.blocks {
        for node in &mut block.nodes {
            match node.op.clone() {
                MaglevOp::ConstInt(v) => {
                    const_ints.insert(node.id, v);
                    checked_smi.insert(node.id);
                }
                MaglevOp::CheckSmi(arg) => {
                    if checked_smi.contains(&arg) {
                        node.op = MaglevOp::Nop;
                        stats.eliminated_guards += 1;
                    } else {
                        checked_smi.insert(arg);
                    }
                }
                MaglevOp::AddInt(l, r) => {
                    if let (Some(&a), Some(&b)) = (const_ints.get(&l), const_ints.get(&r)) {
                        if let Some(sum) = a.checked_add(b) {
                            node.op = MaglevOp::ConstInt(sum);
                            const_ints.insert(node.id, sum);
                            checked_smi.insert(node.id);
                            stats.folded_constants += 1;
                        }
                    }
                }
                MaglevOp::SubInt(l, r) => {
                    if let (Some(&a), Some(&b)) = (const_ints.get(&l), const_ints.get(&r)) {
                        if let Some(diff) = a.checked_sub(b) {
                            node.op = MaglevOp::ConstInt(diff);
                            const_ints.insert(node.id, diff);
                            checked_smi.insert(node.id);
                            stats.folded_constants += 1;
                        }
                    }
                }
                MaglevOp::MulInt(l, r) => {
                    if let (Some(&a), Some(&b)) = (const_ints.get(&l), const_ints.get(&r)) {
                        if let Some(prod) = a.checked_mul(b) {
                            node.op = MaglevOp::ConstInt(prod);
                            const_ints.insert(node.id, prod);
                            checked_smi.insert(node.id);
                            stats.folded_constants += 1;
                        }
                    }
                }
                MaglevOp::NegInt(s) => {
                    if let Some(&a) = const_ints.get(&s) {
                        if let Some(neg) = a.checked_neg() {
                            node.op = MaglevOp::ConstInt(neg);
                            const_ints.insert(node.id, neg);
                            checked_smi.insert(node.id);
                            stats.folded_constants += 1;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Dead-node elimination (keep effectful nodes, guards, branches, returns).
    let mut used: HashSet<NodeId> = HashSet::new();
    for block in &graph.blocks {
        for node in block.nodes.iter().rev() {
            match &node.op {
                MaglevOp::Return(v) => {
                    used.insert(*v);
                }
                MaglevOp::Branch { cond, .. } | MaglevOp::DeoptIf { cond, .. } => {
                    used.insert(*cond);
                }
                MaglevOp::AddInt(l, r)
                | MaglevOp::SubInt(l, r)
                | MaglevOp::MulInt(l, r)
                | MaglevOp::CmpEq(l, r)
                | MaglevOp::CmpLt(l, r)
                | MaglevOp::CmpLe(l, r)
                | MaglevOp::CmpGt(l, r)
                | MaglevOp::CmpGe(l, r) => {
                    if used.contains(&node.id) {
                        used.insert(*l);
                        used.insert(*r);
                    }
                }
                MaglevOp::NegInt(s) | MaglevOp::LoadField { obj: s, .. } => {
                    if used.contains(&node.id) {
                        used.insert(*s);
                    }
                }
                _ => {}
            }
        }
    }

    for block in &mut graph.blocks {
        let before = block.nodes.len();
        block.nodes.retain(|n| match &n.op {
            MaglevOp::Nop => false,
            MaglevOp::GuardWatchpoint(_)
            | MaglevOp::CheckSmi(_)
            | MaglevOp::CheckShape { .. }
            | MaglevOp::DeoptIf { .. }
            | MaglevOp::Branch { .. }
            | MaglevOp::Jump(_)
            | MaglevOp::Return(_)
            | MaglevOp::Param(_) => true,
            _ => used.contains(&n.id),
        });
        stats.eliminated_dead_nodes += before.saturating_sub(block.nodes.len());
    }

    stats
}
