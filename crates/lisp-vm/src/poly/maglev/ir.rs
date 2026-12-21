#![forbid(unsafe_code)]
//! Tier 2 Maglev CFG/SSA mid-tier IR built from `BytecodeProto` + `FeedbackVector`.

use super::super::bytecode::{BytecodeProto, Constant, Op};
use super::super::feedback::FeedbackVector;
use super::super::shape::ShapeId;
use super::super::watchpoint::WatchpointId;

/// SSA value identifier inside a [`MaglevGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// Specialized SSA operations consumed by optimization passes and Cranelift lowering.
#[derive(Clone, Debug, PartialEq)]
pub enum MaglevOp {
    ConstInt(i64),
    ConstFloat(f64),
    ConstBool(bool),
    Param(u16),
    Phi(Vec<(u32, NodeId)>),
    AddInt(NodeId, NodeId),
    SubInt(NodeId, NodeId),
    MulInt(NodeId, NodeId),
    AddFloat(NodeId, NodeId),
    SubFloat(NodeId, NodeId),
    MulFloat(NodeId, NodeId),
    NegInt(NodeId),
    AllocObject { shape_id: ShapeId },
    StoreField { obj: NodeId, slot: u32, val: NodeId },
    CallInline { callee_proto_id: u64, args: Vec<NodeId> },
    CmpEq(NodeId, NodeId),
    CmpLt(NodeId, NodeId),
    CmpLe(NodeId, NodeId),
    CmpGt(NodeId, NodeId),
    CmpGe(NodeId, NodeId),
    CheckSmi(NodeId),
    CheckShape { obj: NodeId, expected: ShapeId, slot: u32 },
    GuardWatchpoint(WatchpointId),
    /// Real inline atomic epoch check lowered to a native load + cmp + deopt branch.
    GuardEpoch { addr: usize, expected: u64 },
    LoadField { obj: NodeId, slot: u32 },
    DeoptIf { cond: NodeId, bc_pc: u32, reason: String },
    Branch { cond: NodeId, then_bb: u32, else_bb: u32 },
    Jump(u32),
    Return(NodeId),
    Nop,
}

/// Single SSA instruction with originating bytecode PC.
#[derive(Clone, Debug, PartialEq)]
pub struct MaglevNode {
    pub id: NodeId,
    pub bc_pc: u32,
    pub op: MaglevOp,
}

/// Basic block in a [`MaglevGraph`].
#[derive(Clone, Debug, Default)]
pub struct BasicBlock {
    pub id: u32,
    pub nodes: Vec<MaglevNode>,
}

/// Mid-tier CFG/SSA graph capturing watchpoint dependencies and deopt points.
#[derive(Clone, Debug)]
pub struct MaglevGraph {
    pub proto_id: u64,
    pub param_count: u16,
    pub blocks: Vec<BasicBlock>,
    pub watchpoints: Vec<WatchpointId>,
    pub epoch_guards: Vec<(usize, u64)>,
    pub osr_header: Option<u32>,
    pub deopt_supported: bool,
    pub fully_lowerable: bool,
    /// Original bytecode for multi-block CFG loop lowering via Cranelift SSA `Variable`s.
    pub cfg_proto: Option<BytecodeProto>,
    next_node_id: u32,
}

impl MaglevGraph {
    pub fn new(proto_id: u64, param_count: u16) -> Self {
        Self {
            proto_id,
            param_count,
            blocks: vec![BasicBlock {
                id: 0,
                nodes: Vec::new(),
            }],
            watchpoints: Vec::new(),
            epoch_guards: Vec::new(),
            osr_header: None,
            deopt_supported: true,
            fully_lowerable: true,
            cfg_proto: None,
            next_node_id: 0,
        }
    }

    pub fn push_node(&mut self, bb: usize, bc_pc: u32, op: MaglevOp) -> NodeId {
        let id = NodeId(self.next_node_id);
        self.next_node_id += 1;
        if let Some(block) = self.blocks.get_mut(bb) {
            block.nodes.push(MaglevNode { id, bc_pc, op });
        }
        id
    }

    pub fn node_count(&self) -> usize {
        self.blocks.iter().map(|b| b.nodes.len()).sum()
    }

    /// Look up the defining op of `id` across all blocks.
    pub fn get_op(&self, id: NodeId) -> Option<&MaglevOp> {
        for b in &self.blocks {
            if let Some(n) = b.nodes.iter().find(|n| n.id == id) {
                return Some(&n.op);
            }
        }
        None
    }
}

/// Build a [`MaglevGraph`] from a [`BytecodeProto`] and optional [`FeedbackVector`].
pub fn build_maglev_graph(
    proto: &BytecodeProto,
    feedback: Option<&FeedbackVector>,
    watchpoints: &[WatchpointId],
) -> MaglevGraph {
    let mut g = MaglevGraph::new(proto.id, proto.param_count);
    g.watchpoints.extend_from_slice(watchpoints);

    for &wp in watchpoints {
        g.push_node(0, 0, MaglevOp::GuardWatchpoint(wp));
        let (addr, expected) = super::super::watchpoint::epoch_slot_addr(wp);
        g.epoch_guards.push((addr, expected));
        g.push_node(0, 0, MaglevOp::GuardEpoch { addr, expected });
    }

    // Check whether the bytecode contains structured CFG branches/loops eligible for
    // direct Cranelift multi-block SSA lowering (`declare_var` / `def_var` / `use_var`).
    let has_cfg = proto.ops.iter().any(|op| {
        matches!(
            op,
            Op::Jump { .. } | Op::JumpIfFalse { .. } | Op::JumpIfTrue { .. } | Op::LoopHeader { .. }
        )
    });
    if has_cfg {
        let cfg_ok = proto.ops.iter().all(|op| match op {
            Op::LoadConst { idx, .. } => matches!(
                proto.consts.get(*idx as usize),
                Some(Constant::Int(_) | Constant::Bool(_) | Constant::Nil)
            ),
            Op::Move { .. }
            | Op::Add { .. }
            | Op::Sub { .. }
            | Op::Mul { .. }
            | Op::Neg { .. }
            | Op::Eq { .. }
            | Op::StrictEq { .. }
            | Op::Neq { .. }
            | Op::StrictNeq { .. }
            | Op::Lt { .. }
            | Op::Le { .. }
            | Op::Gt { .. }
            | Op::Ge { .. }
            | Op::Jump { .. }
            | Op::JumpIfFalse { .. }
            | Op::JumpIfTrue { .. }
            | Op::LoopHeader { .. }
            | Op::Return { .. }
            | Op::Nop => true,
            _ => false,
        });
        if cfg_ok {
            g.osr_header = proto.ops.iter().enumerate().find_map(|(pc, op)| match op {
                Op::LoopHeader { .. } => Some(pc as u32),
                _ => None,
            });
            g.cfg_proto = Some(proto.clone());
            g.fully_lowerable = true;
            return g;
        }
    }

    let mut reg_map: Vec<Option<NodeId>> = vec![None; (proto.register_count as usize).max(proto.param_count as usize).max(1)];
    for p in 0..proto.param_count {
        let nid = g.push_node(0, 0, MaglevOp::Param(p));
        reg_map[p as usize] = Some(nid);
    }

    for (pc, op) in proto.ops.iter().enumerate() {
        let bc_pc = pc as u32;
        match op {
            Op::LoadConst { dst, idx } => match proto.consts.get(*idx as usize) {
                Some(Constant::Int(n)) => {
                    let nid = g.push_node(0, bc_pc, MaglevOp::ConstInt(*n));
                    set_slot(&mut reg_map, *dst, nid);
                }
                Some(Constant::Bool(b)) => {
                    let nid = g.push_node(0, bc_pc, MaglevOp::ConstBool(*b));
                    set_slot(&mut reg_map, *dst, nid);
                }
                Some(Constant::Nil) => {
                    let nid = g.push_node(0, bc_pc, MaglevOp::ConstInt(0));
                    set_slot(&mut reg_map, *dst, nid);
                }
                _ => g.fully_lowerable = false,
            },
            Op::Move { dst, src } => {
                if let Some(nid) = get_slot(&reg_map, *src) {
                    set_slot(&mut reg_map, *dst, nid);
                }
            }
            Op::Add { dst, lhs, rhs, ic } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    if let Some(fv) = feedback {
                        if let Some(slot) = fv.slots.get(*ic as usize) {
                            if slot.ty.is_int_only() {
                                g.push_node(0, bc_pc, MaglevOp::CheckSmi(l));
                                g.push_node(0, bc_pc, MaglevOp::CheckSmi(r));
                            }
                        }
                    }
                    let nid = g.push_node(0, bc_pc, MaglevOp::AddInt(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Sub { dst, lhs, rhs, .. } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::SubInt(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Mul { dst, lhs, rhs, .. } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::MulInt(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Neg { dst, src } => {
                if let Some(s) = get_slot(&reg_map, *src) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::NegInt(s));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Eq { dst, lhs, rhs } | Op::StrictEq { dst, lhs, rhs } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::CmpEq(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Lt { dst, lhs, rhs } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::CmpLt(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Le { dst, lhs, rhs } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::CmpLe(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Gt { dst, lhs, rhs } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::CmpGt(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Ge { dst, lhs, rhs } => {
                if let (Some(l), Some(r)) = (get_slot(&reg_map, *lhs), get_slot(&reg_map, *rhs)) {
                    let nid = g.push_node(0, bc_pc, MaglevOp::CmpGe(l, r));
                    set_slot(&mut reg_map, *dst, nid);
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Return { src } => {
                if let Some(s) = get_slot(&reg_map, *src) {
                    g.push_node(0, bc_pc, MaglevOp::Return(s));
                } else {
                    g.fully_lowerable = false;
                }
            }
            Op::Nop | Op::LoopHeader { .. } => {}
            _ => {
                g.fully_lowerable = false;
            }
        }
    }
    g
}

fn get_slot(map: &[Option<NodeId>], reg: u16) -> Option<NodeId> {
    map.get(reg as usize).copied().flatten()
}

fn set_slot(map: &mut Vec<Option<NodeId>>, reg: u16, id: NodeId) {
    let i = reg as usize;
    if i >= map.len() {
        map.resize(i + 1, None);
    }
    map[i] = Some(id);
}
