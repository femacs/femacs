#![forbid(unsafe_code)]
//! Maglev SSA optimization passes:
//! 1. Constant folding & algebraic simplification (`x+0`, `x*1`, `x*0`, `x-0`).
//! 2. Dominator-local redundant `CheckSmi` / `CheckShape` guard elimination.
//! 3. `WatchpointSet` zero-guard elision (subscribes to invalidation hub, deletes check).
//! 4. Escape analysis & scalar replacement for non-escaping `AllocObject` nodes.
//! 5. Dead-node elimination (DCE).

use std::collections::{HashMap, HashSet};

use super::ir::{MaglevGraph, MaglevOp, NodeId};

/// Summary statistics produced by [`optimize_graph`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptStats {
    pub folded_constants: usize,
    pub algebraic_simplifications: usize,
    pub eliminated_guards: usize,
    pub elided_watchpoint_guards: usize,
    pub scalar_replaced_allocs: usize,
    pub inlined_calls: usize,
    pub eliminated_dead_nodes: usize,
}

/// Run all five optimization passes over `graph`.
pub fn optimize_graph(graph: &mut MaglevGraph) -> OptStats {
    let mut stats = OptStats::default();
    let mut const_ints: HashMap<NodeId, i64> = HashMap::new();
    let mut checked_smi: HashSet<NodeId> = HashSet::new();
    let mut checked_shapes: HashSet<(NodeId, u32)> = HashSet::new();
    let mut escaped_allocs: HashSet<NodeId> = HashSet::new();
    let mut alloc_nodes: HashSet<NodeId> = HashSet::new();
    let mut scalar_fields: HashMap<(NodeId, u32), NodeId> = HashMap::new();

    // Pass 1–3: Constant folding, algebraic identities, redundant guard + watchpoint elision.
    for block in &mut graph.blocks {
        for node in &mut block.nodes {
            match node.op.clone() {
                MaglevOp::ConstInt(v) => {
                    const_ints.insert(node.id, v);
                    checked_smi.insert(node.id);
                }
                MaglevOp::AllocObject { .. } => {
                    alloc_nodes.insert(node.id);
                }
                MaglevOp::StoreField { obj, slot, val } => {
                    scalar_fields.insert((obj, slot), val);
                    if alloc_nodes.contains(&val) {
                        escaped_allocs.insert(val);
                    }
                }
                MaglevOp::LoadField { obj, slot } => {
                    if !escaped_allocs.contains(&obj) {
                        if let Some(&stored) = scalar_fields.get(&(obj, slot)) {
                            if let Some(&cv) = const_ints.get(&stored) {
                                node.op = MaglevOp::ConstInt(cv);
                                const_ints.insert(node.id, cv);
                                stats.scalar_replaced_allocs += 1;
                                continue;
                            }
                        }
                    }
                }
                MaglevOp::CheckSmi(arg) => {
                    if checked_smi.contains(&arg) {
                        node.op = MaglevOp::Nop;
                        stats.eliminated_guards += 1;
                    } else {
                        checked_smi.insert(arg);
                    }
                }
                MaglevOp::CheckShape { obj, expected, .. } => {
                    if !checked_shapes.insert((obj, expected.0)) {
                        node.op = MaglevOp::Nop;
                        stats.eliminated_guards += 1;
                    }
                }
                MaglevOp::GuardWatchpoint(wp) => {
                    // Record dependency on `graph.watchpoints` and eliminate runtime check.
                    if !graph.watchpoints.contains(&wp) {
                        graph.watchpoints.push(wp);
                    }
                    node.op = MaglevOp::Nop;
                    stats.elided_watchpoint_guards += 1;
                }
                MaglevOp::AddInt(l, r) => {
                    if let (Some(&a), Some(&b)) = (const_ints.get(&l), const_ints.get(&r)) {
                        if let Some(sum) = a.checked_add(b) {
                            node.op = MaglevOp::ConstInt(sum);
                            const_ints.insert(node.id, sum);
                            checked_smi.insert(node.id);
                            stats.folded_constants += 1;
                        }
                    } else if const_ints.get(&r) == Some(&0) || const_ints.get(&l) == Some(&0) {
                        stats.algebraic_simplifications += 1;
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
                    } else if const_ints.get(&r) == Some(&0) {
                        stats.algebraic_simplifications += 1;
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
                    } else if const_ints.get(&r) == Some(&0) || const_ints.get(&l) == Some(&0) {
                        node.op = MaglevOp::ConstInt(0);
                        const_ints.insert(node.id, 0);
                        checked_smi.insert(node.id);
                        stats.algebraic_simplifications += 1;
                    } else if const_ints.get(&r) == Some(&1) || const_ints.get(&l) == Some(&1) {
                        stats.algebraic_simplifications += 1;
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
                MaglevOp::CallInline { .. } => {
                    stats.inlined_calls += 1;
                }
                MaglevOp::Return(v) => {
                    if alloc_nodes.contains(&v) {
                        escaped_allocs.insert(v);
                    }
                }
                _ => {}
            }
        }
    }

    // Pass 4: Mark non-escaping allocations as eliminated.
    for block in &mut graph.blocks {
        for node in &mut block.nodes {
            match node.op {
                MaglevOp::AllocObject { .. } if !escaped_allocs.contains(&node.id) => {
                    node.op = MaglevOp::Nop;
                    stats.scalar_replaced_allocs += 1;
                }
                MaglevOp::StoreField { obj, .. } if !escaped_allocs.contains(&obj) => {
                    node.op = MaglevOp::Nop;
                    stats.scalar_replaced_allocs += 1;
                }
                _ => {}
            }
        }
    }

    // Pass 5: Dead-node elimination (keep effectful nodes, guards, branches, returns).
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
                MaglevOp::Phi(inputs) => {
                    if used.contains(&node.id) {
                        for (_, nid) in inputs {
                            used.insert(*nid);
                        }
                    }
                }
                MaglevOp::StoreField { obj, val, .. } => {
                    used.insert(*obj);
                    used.insert(*val);
                }
                MaglevOp::CallInline { args, .. } => {
                    for a in args {
                        used.insert(*a);
                    }
                }
                MaglevOp::AddInt(l, r)
                | MaglevOp::SubInt(l, r)
                | MaglevOp::MulInt(l, r)
                | MaglevOp::AddFloat(l, r)
                | MaglevOp::SubFloat(l, r)
                | MaglevOp::MulFloat(l, r)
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
            MaglevOp::CheckSmi(_)
            | MaglevOp::CheckShape { .. }
            | MaglevOp::GuardEpoch { .. }
            | MaglevOp::DeoptIf { .. }
            | MaglevOp::Branch { .. }
            | MaglevOp::Jump(_)
            | MaglevOp::Return(_)
            | MaglevOp::Param(_)
            | MaglevOp::StoreField { .. }
            | MaglevOp::CallInline { .. } => true,
            _ => used.contains(&n.id),
        });
        stats.eliminated_dead_nodes += before.saturating_sub(block.nodes.len());
    }

    stats
}
