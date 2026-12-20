#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Tier 2 Cranelift `0.128.4` backend lowering [`MaglevGraph`] into native code.
//!
//! Uses `JitCodeSlab` for W^X executable pages and falls back gracefully to a pure-Rust
//! graph interpreter when `cranelift_jit` is disabled or lowering encounters unsupported ops.

use std::collections::HashMap;
use std::time::Instant;

use crate::jit::mem::JitCodeSlab;

use super::super::interp::PolyValue;
use super::deopt::DeoptCircuitBreaker;
use super::ir::{MaglevGraph, MaglevOp, NodeId};

/// Native entry signature for compiled integer-fast-path Maglev functions.
pub type MaglevEntryFn = extern "C" fn(params: *const i64, param_count: u64) -> i64;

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
    fn lower_with_cranelift(&mut self, graph: &MaglevGraph) -> Option<(usize, usize)> {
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
        ctx.func.signature.params.push(AbiParam::new(ptr_ty));
        ctx.func.signature.params.push(AbiParam::new(types::I64));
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
            fb.switch_to_block(entry);
            let params_ptr = fb.block_params(entry)[0];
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
                            vals.insert(node.id, fb.ins().iadd(a, b));
                        }
                        MaglevOp::SubInt(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            vals.insert(node.id, fb.ins().isub(a, b));
                        }
                        MaglevOp::MulInt(l, r) => {
                            let a = *vals.get(l)?;
                            let b = *vals.get(r)?;
                            vals.insert(node.id, fb.ins().imul(a, b));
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

    /// Execute a compiled Maglev function over integer arguments.
    pub fn execute_int(&self, compiled: &CompiledMaglev, args: &[PolyValue]) -> Option<PolyValue> {
        let mut params = vec![0i64; compiled.param_count.max(args.len())];
        for (i, a) in args.iter().enumerate() {
            match a {
                PolyValue::Int(n) => params[i] = *n,
                PolyValue::Bool(b) => params[i] = if *b { 1 } else { 0 },
                PolyValue::Nil => params[i] = 0,
                _ => return None,
            }
        }
        if compiled.code_ptr != 0 {
            // SAFETY: `compiled.code_ptr` was sealed RX by `self.slab.publish` from Cranelift
            // with signature `extern "C" fn(*const i64, u64) -> i64`; `params` stays live across the call.
            let res = unsafe {
                let f: MaglevEntryFn = core::mem::transmute(compiled.code_ptr);
                f(params.as_ptr(), params.len() as u64)
            };
            return Some(PolyValue::Int(res));
        }
        if let Some(graph) = &compiled.fallback_graph {
            return eval_maglev_graph(graph, &params).map(PolyValue::Int);
        }
        None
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
                    let v = vals.get(l)?.wrapping_add(*vals.get(r)?);
                    vals.insert(node.id, v);
                }
                MaglevOp::SubInt(l, r) => {
                    let v = vals.get(l)?.wrapping_sub(*vals.get(r)?);
                    vals.insert(node.id, v);
                }
                MaglevOp::MulInt(l, r) => {
                    let v = vals.get(l)?.wrapping_mul(*vals.get(r)?);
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
                MaglevOp::CheckSmi(_) | MaglevOp::GuardWatchpoint(_) | MaglevOp::Nop => {}
                _ => return None,
            }
        }
    }
    Some(0)
}
