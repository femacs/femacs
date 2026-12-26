#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Tier 2 Cranelift `0.128.4` backend lowering [`MaglevGraph`] into native code.
//!
//! Features:
//! - Multi-block CFG loop lowering via Cranelift `Variable` SSA construction (minimal Phis).
//! - Real inline atomic Watchpoint epoch guard (`load(I64, addr)` + `icmp` + `deopt` branch).
//! - Real hardware `i64` overflow detection (`sadd_overflow` / `ssub_overflow` / `smul_overflow`)
//!   branching cleanly to the deopt exit with the exact originating `bc_pc`.
//! - W^X executable pages via [`JitCodeSlab`].

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use crate::jit::mem::JitCodeSlab;

use super::super::bytecode::{BytecodeProto, Constant, Op};
use super::super::interp::PolyValue;
use super::deopt::DeoptCircuitBreaker;
use super::ir::{MaglevGraph, MaglevOp, NodeId};

/// Native entry signature for compiled Maglev functions with explicit deopt PC out-parameter.
pub type MaglevEntryFn =
    extern "C" fn(params: *const i64, param_count: u64, deopt_pc_out: *mut u32) -> i64;

/// Sentinel written to `*deopt_pc_out` when execution completed normally without deopt.
pub const NO_DEOPT_PC: u32 = u32::MAX;

/// Execution outcome of running a compiled Tier 2 Maglev artifact.
#[derive(Clone, Debug)]
pub enum MaglevRunOutcome {
    Value(PolyValue),
    Deopt { bc_pc: u32 },
    Unsupported,
}

/// Compiled Tier 2 Maglev artifact.
#[derive(Clone, Debug)]
pub struct CompiledMaglev {
    pub proto_id: u64,
    pub param_count: usize,
    pub code_ptr: usize,
    pub code_len: usize,
    pub compile_nanos: u64,
    pub backend: &'static str,
    pub fallback_graph: Option<MaglevGraph>,
}

/// Per-isolate cache of compiled Tier 2 Maglev functions.
pub struct MaglevCache {
    slab: JitCodeSlab,
    entries: HashMap<u64, CompiledMaglev>,
    pub total_compiles: u64,
    pub total_compile_nanos: u64,
    pub circuit_breaker: DeoptCircuitBreaker,
}

impl Default for MaglevCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MaglevCache {
    pub fn new() -> Self {
        Self {
            slab: JitCodeSlab::new(),
            entries: HashMap::new(),
            total_compiles: 0,
            total_compile_nanos: 0,
            circuit_breaker: DeoptCircuitBreaker::new(),
        }
    }

    /// Lower an optimized [`MaglevGraph`] via Cranelift (when enabled) or graph fallback.
    pub fn compile(&mut self, graph: &MaglevGraph) -> Option<CompiledMaglev> {
        if let Some(existing) = self.entries.get(&graph.proto_id) {
            return Some(existing.clone());
        }
        let t0 = Instant::now();

        #[cfg(feature = "cranelift_jit")]
        let native = self.lower_with_cranelift(graph);
        #[cfg(not(feature = "cranelift_jit"))]
        let native: Option<(usize, usize)> = None;

        let elapsed = t0.elapsed().as_nanos() as u64;
        let compiled = match native {
            Some((ptr, len)) => CompiledMaglev {
                proto_id: graph.proto_id,
                param_count: graph.param_count as usize,
                code_ptr: ptr,
                code_len: len,
                compile_nanos: elapsed,
                backend: "cranelift",
                fallback_graph: None,
            },
            None => CompiledMaglev {
                proto_id: graph.proto_id,
                param_count: graph.param_count as usize,
                code_ptr: 0,
                code_len: 0,
                compile_nanos: elapsed,
                backend: "maglev-eval",
                fallback_graph: Some(graph.clone()),
            },
        };
        self.total_compiles = self.total_compiles.saturating_add(1);
        self.total_compile_nanos = self.total_compile_nanos.saturating_add(elapsed);
        self.entries.insert(graph.proto_id, compiled.clone());
        Some(compiled)
    }

    #[cfg(feature = "cranelift_jit")]
    fn lower_cfg_proto_with_cranelift(
        &mut self,
        proto: &BytecodeProto,
        epoch_guards: &[(usize, u64)],
    ) -> Option<(usize, usize)> {
        use cranelift_codegen::Context;
        use cranelift_codegen::control::ControlPlane;
        use cranelift_codegen::ir::condcodes::IntCC;
        use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlags, UserFuncName, types};
        use cranelift_codegen::settings::{self, Configurable};
        use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};

        let mut flag_builder = settings::builder();
        flag_builder.set("opt_level", "speed").ok()?;
        flag_builder.set("is_pic", "true").ok()?;
        let isa = cranelift_native::builder()
            .ok()?
            .finish(settings::Flags::new(flag_builder))
            .ok()?;

        let mut ctx = Context::new();
        ctx.func.name = UserFuncName::user(0, proto.id as u32);
        let ptr_ty = isa.pointer_type();
        ctx.func.signature.call_conv = isa.default_call_conv();
        ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // params
        ctx.func.signature.params.push(AbiParam::new(types::I64)); // param_count
        ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // deopt_pc_out
        ctx.func.signature.returns.push(AbiParam::new(types::I64));

        let mut fb_ctx = FunctionBuilderContext::new();
        {
            let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
            let op_count = proto.ops.len();
            let reg_count = (proto.register_count as usize).max(proto.param_count as usize).max(1);

            // Identify basic-block leaders.
            let mut leaders: BTreeSet<usize> = BTreeSet::new();
            leaders.insert(0);
            for (pc, op) in proto.ops.iter().enumerate() {
                match op {
                    Op::Jump { target } => {
                        leaders.insert((*target as usize).min(op_count));
                        if pc + 1 < op_count {
                            leaders.insert(pc + 1);
                        }
                    }
                    Op::JumpIfFalse { target, .. } | Op::JumpIfTrue { target, .. } => {
                        leaders.insert((*target as usize).min(op_count));
                        if pc + 1 < op_count {
                            leaders.insert(pc + 1);
                        }
                    }
                    Op::LoopHeader { .. } => {
                        leaders.insert(pc);
                    }
                    Op::Return { .. } => {
                        if pc + 1 < op_count {
                            leaders.insert(pc + 1);
                        }
                    }
                    _ => {}
                }
            }

            let entry = fb.create_block();
            fb.append_block_params_for_function_params(entry);
            let deopt_block = fb.create_block();
            let deopt_pc_param = fb.append_block_param(deopt_block, types::I32);

            let mut pc_blocks: HashMap<usize, cranelift_codegen::ir::Block> = HashMap::new();
            for &ld in &leaders {
                pc_blocks.insert(ld, fb.create_block());
            }

            fb.switch_to_block(entry);
            let params_ptr = fb.block_params(entry)[0];
            let deopt_out_ptr = fb.block_params(entry)[2];

            // Declare SSA variables for every register so Cranelift builds minimal Phis across loops.
            let mut vars: Vec<Variable> = Vec::with_capacity(reg_count);
            let zero = fb.ins().iconst(types::I64, 0);
            for r in 0..reg_count {
                let v = fb.declare_var(types::I64);
                let init = if r < proto.param_count as usize {
                    fb.ins().load(types::I64, MemFlags::trusted(), params_ptr, (r as i32) * 8)
                } else {
                    zero
                };
                fb.def_var(v, init);
                vars.push(v);
            }

            // Inline atomic Watchpoint epoch guards in the entry block.
            for &(addr, expected) in epoch_guards {
                let addr_val = fb.ins().iconst(ptr_ty, addr as i64);
                let cur_epoch = fb.ins().load(types::I64, MemFlags::new(), addr_val, 0);
                let exp_val = fb.ins().iconst(types::I64, expected as i64);
                let changed = fb.ins().icmp(IntCC::NotEqual, cur_epoch, exp_val);
                let cont = fb.create_block();
                let dp = fb.ins().iconst(types::I32, 0);
                fb.ins().brif(changed, deopt_block, &[dp.into()], cont, &[]);
                fb.switch_to_block(cont);
            }

            let first_block = *pc_blocks.get(&0)?;
            fb.ins().jump(first_block, &[]);

            let mut terminated = false;
            let mut cur_open = false;
            for (pc, op) in proto.ops.iter().enumerate() {
                if let Some(&blk) = pc_blocks.get(&pc) {
                    if cur_open && !terminated {
                        fb.ins().jump(blk, &[]);
                    }
                    fb.switch_to_block(blk);
                    terminated = false;
                    cur_open = true;
                }
                if terminated {
                    continue;
                }
                match op {
                    Op::LoadConst { dst, idx } => {
                        let val = match proto.consts.get(*idx as usize) {
                            Some(Constant::Int(n)) => fb.ins().iconst(types::I64, *n),
                            Some(Constant::Bool(b)) => fb.ins().iconst(types::I64, if *b { 1 } else { 0 }),
                            Some(Constant::Nil) => fb.ins().iconst(types::I64, 0),
                            _ => return None,
                        };
                        fb.def_var(vars[*dst as usize], val);
                    }
                    Op::Move { dst, src } => {
                        let v = fb.use_var(vars[*src as usize]);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Add { dst, lhs, rhs, .. } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let (sum, ovf) = fb.ins().sadd_overflow(a, b);
                        let cont = fb.create_block();
                        let dp = fb.ins().iconst(types::I32, pc as i64);
                        fb.ins().brif(ovf, deopt_block, &[dp.into()], cont, &[]);
                        fb.switch_to_block(cont);
                        fb.def_var(vars[*dst as usize], sum);
                    }
                    Op::Sub { dst, lhs, rhs, .. } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let (diff, ovf) = fb.ins().ssub_overflow(a, b);
                        let cont = fb.create_block();
                        let dp = fb.ins().iconst(types::I32, pc as i64);
                        fb.ins().brif(ovf, deopt_block, &[dp.into()], cont, &[]);
                        fb.switch_to_block(cont);
                        fb.def_var(vars[*dst as usize], diff);
                    }
                    Op::Mul { dst, lhs, rhs, .. } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let (prod, ovf) = fb.ins().smul_overflow(a, b);
                        let cont = fb.create_block();
                        let dp = fb.ins().iconst(types::I32, pc as i64);
                        fb.ins().brif(ovf, deopt_block, &[dp.into()], cont, &[]);
                        fb.switch_to_block(cont);
                        fb.def_var(vars[*dst as usize], prod);
                    }
                    Op::Neg { dst, src } => {
                        let a = fb.use_var(vars[*src as usize]);
                        let v = fb.ins().ineg(a);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Eq { dst, lhs, rhs } | Op::StrictEq { dst, lhs, rhs } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let c = fb.ins().icmp(IntCC::Equal, a, b);
                        let v = fb.ins().uextend(types::I64, c);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Neq { dst, lhs, rhs } | Op::StrictNeq { dst, lhs, rhs } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let c = fb.ins().icmp(IntCC::NotEqual, a, b);
                        let v = fb.ins().uextend(types::I64, c);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Lt { dst, lhs, rhs } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let c = fb.ins().icmp(IntCC::SignedLessThan, a, b);
                        let v = fb.ins().uextend(types::I64, c);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Le { dst, lhs, rhs } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let c = fb.ins().icmp(IntCC::SignedLessThanOrEqual, a, b);
                        let v = fb.ins().uextend(types::I64, c);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Gt { dst, lhs, rhs } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let c = fb.ins().icmp(IntCC::SignedGreaterThan, a, b);
                        let v = fb.ins().uextend(types::I64, c);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Ge { dst, lhs, rhs } => {
                        let a = fb.use_var(vars[*lhs as usize]);
                        let b = fb.use_var(vars[*rhs as usize]);
                        let c = fb.ins().icmp(IntCC::SignedGreaterThanOrEqual, a, b);
                        let v = fb.ins().uextend(types::I64, c);
                        fb.def_var(vars[*dst as usize], v);
                    }
                    Op::Jump { target } => {
                        let tb = *pc_blocks.get(&(*target as usize).min(op_count))?;
                        fb.ins().jump(tb, &[]);
                        terminated = true;
                    }
                    Op::JumpIfFalse { cond, target } => {
                        let c = fb.use_var(vars[*cond as usize]);
                        let tb = *pc_blocks.get(&(*target as usize).min(op_count))?;
                        let fb_blk = pc_blocks.get(&(pc + 1)).copied().unwrap_or(deopt_block);
                        fb.ins().brif(c, fb_blk, &[], tb, &[]);
                        terminated = true;
                    }
                    Op::JumpIfTrue { cond, target } => {
                        let c = fb.use_var(vars[*cond as usize]);
                        let tb = *pc_blocks.get(&(*target as usize).min(op_count))?;
                        let fb_blk = pc_blocks.get(&(pc + 1)).copied().unwrap_or(deopt_block);
                        fb.ins().brif(c, tb, &[], fb_blk, &[]);
                        terminated = true;
                    }
                    Op::Return { src } => {
                        let v = fb.use_var(vars[*src as usize]);
                        fb.ins().return_(&[v]);
                        terminated = true;
                    }
                    Op::LoopHeader { .. } | Op::Nop => {}
                    _ => return None,
                }
            }
            if cur_open && !terminated {
                let z = fb.ins().iconst(types::I64, 0);
                fb.ins().return_(&[z]);
            }

            // Shared deopt exit block: writes deopt PC into `*deopt_pc_out` and returns 0.
            fb.switch_to_block(deopt_block);
            fb.ins().store(MemFlags::trusted(), deopt_pc_param, deopt_out_ptr, 0);
            let z = fb.ins().iconst(types::I64, 0);
            fb.ins().return_(&[z]);

            fb.seal_all_blocks();
            fb.finalize();
        }

        let mut ctrl = ControlPlane::default();
        let compiled = ctx.compile(isa.as_ref(), &mut ctrl).ok()?;
        let code = compiled.code_buffer();
        let ptr = self.slab.allocate(code).ok()?;
        Some((ptr as usize, code.len()))
    }

    #[cfg(feature = "cranelift_jit")]
    fn lower_with_cranelift(&mut self, graph: &MaglevGraph) -> Option<(usize, usize)> {
        if let Some(cfg_proto) = &graph.cfg_proto {
            return self.lower_cfg_proto_with_cranelift(cfg_proto, &graph.epoch_guards);
        }
        use cranelift_codegen::Context;
        use cranelift_codegen::control::ControlPlane;
        use cranelift_codegen::ir::condcodes::IntCC;
        use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlags, UserFuncName, types};
        use cranelift_codegen::settings::{self, Configurable};
        use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

        if !graph.fully_lowerable {
            return None;
        }
        let mut flag_builder = settings::builder();
        flag_builder.set("opt_level", "speed").ok()?;
        flag_builder.set("is_pic", "true").ok()?;
        let isa_builder = cranelift_native::builder().ok()?;
        let isa = isa_builder.finish(settings::Flags::new(flag_builder)).ok()?;

        let mut ctx = Context::new();
        ctx.func.name = UserFuncName::user(0, graph.proto_id as u32);
        let ptr_ty = isa.pointer_type();
        ctx.func.signature.call_conv = isa.default_call_conv();
        ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // params
        ctx.func.signature.params.push(AbiParam::new(types::I64)); // param_count
        ctx.func.signature.params.push(AbiParam::new(ptr_ty)); // deopt_pc_out
        ctx.func.signature.returns.push(AbiParam::new(types::I64));

        let mut fb_ctx = FunctionBuilderContext::new();
        {
            let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
            let mut cl_blocks: HashMap<u32, cranelift_codegen::ir::Block> = HashMap::new();
            for b in &graph.blocks {
                cl_blocks.insert(b.id, fb.create_block());
            }
            let entry_id = graph.blocks.first().map(|b| b.id).unwrap_or(0);
            let entry = *cl_blocks.get(&entry_id)?;
            fb.append_block_params_for_function_params(entry);

            let deopt_block = fb.create_block();
            let deopt_pc_param = fb.append_block_param(deopt_block, types::I32);

            fb.switch_to_block(entry);
            let params_ptr = fb.block_params(entry)[0];
            let deopt_out_ptr = fb.block_params(entry)[2];
            let mut vals: HashMap<NodeId, cranelift_codegen::ir::Value> = HashMap::new();

            for (bi, block) in graph.blocks.iter().enumerate() {
                let cur_cl = *cl_blocks.get(&block.id)?;
                if bi > 0 {
                    fb.switch_to_block(cur_cl);
                }
                let mut terminated = false;
                for node in &block.nodes {
                    if terminated {
                        break;
                    }
                    match &node.op {
                        MaglevOp::ConstInt(n) => {
                            let v = fb.ins().iconst(types::I64, *n);
                            vals.insert(node.id, v);
                        }
                        MaglevOp::ConstFloat(f) => {
                            let v = fb.ins().iconst(types::I64, f.to_bits() as i64);
                            vals.insert(node.id, v);
                        }
                        MaglevOp::ConstBool(b) => {
                            let v = fb.ins().iconst(types::I64, if *b { 1 } else { 0 });
                            vals.insert(node.id, v);
                        }
                        MaglevOp::Param(idx) => {
                            let offset = (*idx as i32) * 8;
                            let v = fb.ins().load(types::I64, MemFlags::trusted(), params_ptr, offset);
                            vals.insert(node.id, v);
                        }
                        MaglevOp::AddInt(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let (sum, ovf) = fb.ins().sadd_overflow(a, b);
                            let cont = fb.create_block();
                            let dp = fb.ins().iconst(types::I32, node.bc_pc as i64);
                            fb.ins().brif(ovf, deopt_block, &[dp.into()], cont, &[]);
                            fb.switch_to_block(cont);
                            vals.insert(node.id, sum);
                        }
                        MaglevOp::SubInt(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let (diff, ovf) = fb.ins().ssub_overflow(a, b);
                            let cont = fb.create_block();
                            let dp = fb.ins().iconst(types::I32, node.bc_pc as i64);
                            fb.ins().brif(ovf, deopt_block, &[dp.into()], cont, &[]);
                            fb.switch_to_block(cont);
                            vals.insert(node.id, diff);
                        }
                        MaglevOp::MulInt(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let (prod, ovf) = fb.ins().smul_overflow(a, b);
                            let cont = fb.create_block();
                            let dp = fb.ins().iconst(types::I32, node.bc_pc as i64);
                            fb.ins().brif(ovf, deopt_block, &[dp.into()], cont, &[]);
                            fb.switch_to_block(cont);
                            vals.insert(node.id, prod);
                        }
                        MaglevOp::AddFloat(l, r) => {
                            let a = fb.ins().bitcast(types::F64, MemFlags::new(), *vals.get(l)?);
                            let b = fb.ins().bitcast(types::F64, MemFlags::new(), *vals.get(r)?);
                            let s = fb.ins().fadd(a, b);
                            vals.insert(node.id, fb.ins().bitcast(types::I64, MemFlags::new(), s));
                        }
                        MaglevOp::SubFloat(l, r) => {
                            let a = fb.ins().bitcast(types::F64, MemFlags::new(), *vals.get(l)?);
                            let b = fb.ins().bitcast(types::F64, MemFlags::new(), *vals.get(r)?);
                            let s = fb.ins().fsub(a, b);
                            vals.insert(node.id, fb.ins().bitcast(types::I64, MemFlags::new(), s));
                        }
                        MaglevOp::MulFloat(l, r) => {
                            let a = fb.ins().bitcast(types::F64, MemFlags::new(), *vals.get(l)?);
                            let b = fb.ins().bitcast(types::F64, MemFlags::new(), *vals.get(r)?);
                            let s = fb.ins().fmul(a, b);
                            vals.insert(node.id, fb.ins().bitcast(types::I64, MemFlags::new(), s));
                        }
                        MaglevOp::NegInt(s) => {
                            let a = *vals.get(s)?;
                            vals.insert(node.id, fb.ins().ineg(a));
                        }
                        MaglevOp::GuardEpoch { addr, expected } => {
                            let addr_val = fb.ins().iconst(ptr_ty, *addr as i64);
                            let cur_epoch = fb.ins().load(types::I64, MemFlags::new(), addr_val, 0);
                            let exp_val = fb.ins().iconst(types::I64, *expected as i64);
                            let changed = fb.ins().icmp(IntCC::NotEqual, cur_epoch, exp_val);
                            let cont = fb.create_block();
                            let dp = fb.ins().iconst(types::I32, node.bc_pc as i64);
                            fb.ins().brif(changed, deopt_block, &[dp.into()], cont, &[]);
                            fb.switch_to_block(cont);
                        }
                        MaglevOp::CmpEq(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let c = fb.ins().icmp(IntCC::Equal, a, b);
                            vals.insert(node.id, fb.ins().uextend(types::I64, c));
                        }
                        MaglevOp::CmpLt(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let c = fb.ins().icmp(IntCC::SignedLessThan, a, b);
                            vals.insert(node.id, fb.ins().uextend(types::I64, c));
                        }
                        MaglevOp::CmpLe(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let c = fb.ins().icmp(IntCC::SignedLessThanOrEqual, a, b);
                            vals.insert(node.id, fb.ins().uextend(types::I64, c));
                        }
                        MaglevOp::CmpGt(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let c = fb.ins().icmp(IntCC::SignedGreaterThan, a, b);
                            vals.insert(node.id, fb.ins().uextend(types::I64, c));
                        }
                        MaglevOp::CmpGe(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            let c = fb.ins().icmp(IntCC::SignedGreaterThanOrEqual, a, b);
                            vals.insert(node.id, fb.ins().uextend(types::I64, c));
                        }
                        MaglevOp::Jump(tgt) => {
                            let tb = *cl_blocks.get(tgt)?;
                            fb.ins().jump(tb, &[]);
                            terminated = true;
                        }
                        MaglevOp::Branch { cond, then_bb, else_bb } => {
                            let c = *vals.get(cond)?;
                            let tb = *cl_blocks.get(then_bb)?;
                            let eb = *cl_blocks.get(else_bb)?;
                            fb.ins().brif(c, tb, &[], eb, &[]);
                            terminated = true;
                        }
                        MaglevOp::Return(src) => {
                            let v = *vals.get(src)?;
                            fb.ins().return_(&[v]);
                            terminated = true;
                        }
                        MaglevOp::CheckSmi(_)
                        | MaglevOp::CheckShape { .. }
                        | MaglevOp::GuardWatchpoint(_)
                        | MaglevOp::AllocObject { .. }
                        | MaglevOp::StoreField { .. }
                        | MaglevOp::Nop => {}
                        _ => return None,
                    }
                }
                if !terminated {
                    let zero = fb.ins().iconst(types::I64, 0);
                    fb.ins().return_(&[zero]);
                }
            }

            fb.switch_to_block(deopt_block);
            fb.ins().store(MemFlags::trusted(), deopt_pc_param, deopt_out_ptr, 0);
            let zero = fb.ins().iconst(types::I64, 0);
            fb.ins().return_(&[zero]);

            fb.seal_all_blocks();
            fb.finalize();
        }

        let mut ctrl = ControlPlane::default();
        let compiled = ctx.compile(isa.as_ref(), &mut ctrl).ok()?;
        let code = compiled.code_buffer();
        let ptr = self.slab.allocate(code).ok()?;
        Some((ptr as usize, code.len()))
    }

    #[inline]
    pub fn get(&self, proto_id: u64) -> Option<&CompiledMaglev> {
        self.entries.get(&proto_id)
    }

    pub fn invalidate(&mut self, proto_id: u64) {
        self.entries.remove(&proto_id);
    }

    /// Execute a compiled Maglev function over integer arguments, surfacing hardware
    /// overflow or inline atomic Watchpoint epoch deopts via [`MaglevRunOutcome::Deopt`].
    pub fn execute_int_with_deopt(
        &self,
        compiled: &CompiledMaglev,
        args: &[PolyValue],
    ) -> MaglevRunOutcome {
        let len = compiled.param_count.max(args.len());
        let mut inline = [0i64; 4];
        let mut overflow;
        let params = if let Some(slots) = inline.get_mut(..len) {
            slots
        } else {
            overflow = vec![0i64; len];
            &mut overflow[..]
        };
        for (i, a) in args.iter().enumerate() {
            match a {
                PolyValue::Int(n) => params[i] = *n,
                PolyValue::Bool(b) => params[i] = if *b { 1 } else { 0 },
                PolyValue::Nil => params[i] = 0,
                _ => return MaglevRunOutcome::Unsupported,
            }
        }
        if compiled.code_ptr != 0 {
            let mut deopt_pc: u32 = NO_DEOPT_PC;
            // SAFETY: `compiled.code_ptr` was sealed RX by `self.slab.allocate` from Cranelift
            // matching `MaglevEntryFn`; `params` and `deopt_pc` remain live across the call.
            let res = unsafe {
                let f: MaglevEntryFn = core::mem::transmute(compiled.code_ptr);
                f(params.as_ptr(), params.len() as u64, &mut deopt_pc as *mut u32)
            };
            if deopt_pc != NO_DEOPT_PC {
                return MaglevRunOutcome::Deopt { bc_pc: deopt_pc };
            }
            return MaglevRunOutcome::Value(PolyValue::Int(res));
        }
        if let Some(graph) = &compiled.fallback_graph {
            if let Some(v) = eval_maglev_graph(graph, params) {
                return MaglevRunOutcome::Value(PolyValue::Int(v));
            }
        }
        MaglevRunOutcome::Unsupported
    }

    /// Convenience wrapper returning `Some(PolyValue)` on normal completion.
    pub fn execute_int(&self, compiled: &CompiledMaglev, args: &[PolyValue]) -> Option<PolyValue> {
        match self.execute_int_with_deopt(compiled, args) {
            MaglevRunOutcome::Value(v) => Some(v),
            _ => None,
        }
    }

    pub fn compiled_count(&self) -> usize {
        self.entries.len()
    }
}

/// Pure-Rust fallback evaluator for a straight-line [`MaglevGraph`].
pub fn eval_maglev_graph(graph: &MaglevGraph, params: &[i64]) -> Option<i64> {
    let mut vals: HashMap<NodeId, i64> = HashMap::new();
    for block in &graph.blocks {
        for node in &block.nodes {
            match &node.op {
                MaglevOp::ConstInt(n) => { vals.insert(node.id, *n); }
                MaglevOp::ConstBool(b) => { vals.insert(node.id, if *b { 1 } else { 0 }); }
                MaglevOp::Param(idx) => {
                    vals.insert(node.id, params.get(*idx as usize).copied().unwrap_or(0));
                }
                MaglevOp::AddInt(l, r) => {
                    let v = vals.get(l)?.checked_add(*vals.get(r)?)?;
                    vals.insert(node.id, v);
                }
                MaglevOp::SubInt(l, r) => {
                    let v = vals.get(l)?.checked_sub(*vals.get(r)?)?;
                    vals.insert(node.id, v);
                }
                MaglevOp::MulInt(l, r) => {
                    let v = vals.get(l)?.checked_mul(*vals.get(r)?)?;
                    vals.insert(node.id, v);
                }
                MaglevOp::NegInt(s) => {
                    vals.insert(node.id, vals.get(s)?.wrapping_neg());
                }
                MaglevOp::CmpEq(l, r) => {
                    vals.insert(node.id, if vals.get(l)? == vals.get(r)? { 1 } else { 0 });
                }
                MaglevOp::CmpLt(l, r) => {
                    vals.insert(node.id, if vals.get(l)? < vals.get(r)? { 1 } else { 0 });
                }
                MaglevOp::CmpLe(l, r) => {
                    vals.insert(node.id, if vals.get(l)? <= vals.get(r)? { 1 } else { 0 });
                }
                MaglevOp::CmpGt(l, r) => {
                    vals.insert(node.id, if vals.get(l)? > vals.get(r)? { 1 } else { 0 });
                }
                MaglevOp::CmpGe(l, r) => {
                    vals.insert(node.id, if vals.get(l)? >= vals.get(r)? { 1 } else { 0 });
                }
                MaglevOp::Return(src) => return vals.get(src).copied(),
                MaglevOp::CheckSmi(_)
                | MaglevOp::GuardWatchpoint(_)
                | MaglevOp::GuardEpoch { .. }
                | MaglevOp::Nop => {}
                _ => return None,
            }
        }
    }
    Some(0)
}
