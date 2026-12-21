#![forbid(unsafe_code)]
//! Compiler from [`JsProgram`] (ES2023+ / type-stripped TS) into unified [`BytecodeProto`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::bytecode::{BytecodeBuilder, BytecodeProto, Constant, FrontendLang, Op};
use super::imm::ImmKind;
use super::js_parser::{BinaryOp, JsExpr, JsProgram, JsStmt, UnaryOp, parse_js, parse_ts};

struct JsCompiler {
    builder: BytecodeBuilder,
    locals: HashMap<String, u16>,
    /// Variables in this frame that are captured by an inner closure and stored in `PolyValue::Cell`.
    boxed_locals: HashSet<String>,
    /// Variables captured from an enclosing scope: `name -> upvalue_slot`.
    upvalues: HashMap<String, u16>,
    /// Ordered capture list `(is_parent_local, parent_reg_or_upvalue_idx)` for `Op::MakeClosure`.
    parent_captures: Vec<(bool, u16)>,
    /// Enclosing scope variable names available for capture.
    outer_names: HashSet<String>,
    lang: FrontendLang,
    next_id: u64,
}

impl JsCompiler {
    fn new(id: u64, name: &str, lang: FrontendLang, params: &[String], is_async: bool) -> Self {
        Self::with_outer(id, name, lang, params, is_async, HashSet::new())
    }

    fn with_outer(
        id: u64,
        name: &str,
        lang: FrontendLang,
        params: &[String],
        is_async: bool,
        outer_names: HashSet<String>,
    ) -> Self {
        let mut builder = BytecodeBuilder::new(id, name, lang, params.len() as u16);
        builder.set_async(is_async);
        builder.set_strict(true);
        let mut locals = HashMap::new();
        for (i, p) in params.iter().enumerate() {
            locals.insert(p.clone(), i as u16);
        }
        builder.reserve_reg(params.len() as u16);
        Self {
            builder,
            locals,
            boxed_locals: HashSet::new(),
            upvalues: HashMap::new(),
            parent_captures: Vec::new(),
            outer_names,
            lang,
            next_id: id.wrapping_mul(1000).wrapping_add(1),
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    fn emit_undef(&mut self) -> u16 {
        let dst = self.builder.alloc_reg();
        let idx = self.builder.add_const(Constant::Imm(ImmKind::JsUndefined, 0));
        self.builder.emit(Op::LoadConst { dst, idx });
        dst
    }

    fn compile_stmt(&mut self, stmt: &JsStmt) -> Result<Option<u16>, String> {
        match stmt {
            JsStmt::Empty => Ok(None),
            JsStmt::Import {
                specifier,
                default_binding,
                namespace_binding,
                named_bindings,
            } => {
                let mod_reg = self.builder.alloc_reg();
                let spec_idx = self.builder.add_const(Constant::Str(specifier.clone()));
                self.builder.emit(Op::ImportModule {
                    dst: mod_reg,
                    spec_idx,
                });
                if let Some(ns) = namespace_binding {
                    self.locals.insert(ns.clone(), mod_reg);
                    let name_idx = self.builder.add_const(Constant::Str(ns.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::StoreGlobal { name_idx, src: mod_reg, ic });
                }
                if let Some(def_name) = default_binding {
                    let dst = self.builder.alloc_reg();
                    let d_idx = self.builder.add_const(Constant::Str("default".to_string()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::GetProp { dst, obj: mod_reg, name_idx: d_idx, ic });
                    self.locals.insert(def_name.clone(), dst);
                    let g_idx = self.builder.add_const(Constant::Str(def_name.clone()));
                    let ic2 = self.builder.alloc_ic();
                    self.builder.emit(Op::StoreGlobal { name_idx: g_idx, src: dst, ic: ic2 });
                }
                for (imported, local) in named_bindings {
                    let dst = self.builder.alloc_reg();
                    let k_idx = self.builder.add_const(Constant::Str(imported.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::GetProp { dst, obj: mod_reg, name_idx: k_idx, ic });
                    self.locals.insert(local.clone(), dst);
                    let g_idx = self.builder.add_const(Constant::Str(local.clone()));
                    let ic2 = self.builder.alloc_ic();
                    self.builder.emit(Op::StoreGlobal { name_idx: g_idx, src: dst, ic: ic2 });
                }
                Ok(Some(mod_reg))
            }
            JsStmt::VarDecl { name, init, .. } => {
                let raw_reg = if let Some(expr) = init {
                    self.compile_expr(expr)?
                } else {
                    self.emit_undef()
                };
                if self.boxed_locals.contains(name) {
                    let cell_reg = self.builder.alloc_reg();
                    self.builder.emit(Op::AllocCell {
                        dst: cell_reg,
                        src: raw_reg,
                    });
                    self.locals.insert(name.clone(), cell_reg);
                } else {
                    self.locals.insert(name.clone(), raw_reg);
                }
                let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::StoreGlobal {
                    name_idx,
                    src: raw_reg,
                    ic,
                });
                Ok(Some(raw_reg))
            }
            JsStmt::FnDecl {
                name,
                params,
                is_async,
                body,
            } => {
                let fn_reg = self.compile_fn(name, params, *is_async, body)?;
                self.locals.insert(name.clone(), fn_reg);
                let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::StoreGlobal {
                    name_idx,
                    src: fn_reg,
                    ic,
                });
                Ok(Some(fn_reg))
            }
            JsStmt::ClassDecl {
                name,
                super_class,
                methods,
            } => {
                let obj = self.builder.alloc_reg();
                self.builder.emit(Op::NewObject { dst: obj });
                if let Some(sup) = super_class {
                    let sup_reg = self.compile_expr(&JsExpr::Ident(sup.clone()))?;
                    let proto_key = self.builder.add_const(Constant::Str("__proto__".to_string()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::SetProp {
                        obj,
                        name_idx: proto_key,
                        val: sup_reg,
                        ic,
                    });
                }
                for (mname, params, is_async, body) in methods {
                    let mreg = self.compile_fn(mname, params, *is_async, body)?;
                    let name_idx = self.builder.add_const(Constant::Str(mname.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::SetProp {
                        obj,
                        name_idx,
                        val: mreg,
                        ic,
                    });
                }
                self.locals.insert(name.clone(), obj);
                let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::StoreGlobal {
                    name_idx,
                    src: obj,
                    ic,
                });
                Ok(Some(obj))
            }
            JsStmt::EnumDecl { name, members } => {
                let obj = self.builder.alloc_reg();
                self.builder.emit(Op::NewObject { dst: obj });
                let mut next_num = 0i64;
                for (mname, init) in members {
                    let vreg = match init {
                        Some(expr) => {
                            if let JsExpr::Int(n) = expr {
                                next_num = *n + 1;
                            }
                            self.compile_expr(expr)?
                        }
                        None => {
                            let r = self.builder.alloc_reg();
                            let idx = self.builder.add_const(Constant::Int(next_num));
                            next_num += 1;
                            self.builder.emit(Op::LoadConst { dst: r, idx });
                            r
                        }
                    };
                    let name_idx = self.builder.add_const(Constant::Str(mname.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::SetProp {
                        obj,
                        name_idx,
                        val: vreg,
                        ic,
                    });
                }
                self.locals.insert(name.clone(), obj);
                let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::StoreGlobal {
                    name_idx,
                    src: obj,
                    ic,
                });
                Ok(Some(obj))
            }
            JsStmt::Return(expr) => {
                let src = match expr {
                    Some(e) => self.compile_expr(e)?,
                    None => self.emit_undef(),
                };
                self.builder.emit(Op::Return { src });
                Ok(Some(src))
            }
            JsStmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let creg = self.compile_expr(cond)?;
                let j_false = self.builder.emit(Op::JumpIfFalse {
                    cond: creg,
                    target: 0,
                });
                let _ = self.compile_stmt(then_branch)?;
                if let Some(el) = else_branch {
                    let j_end = self.builder.emit(Op::Jump { target: 0 });
                    let else_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_false, else_pc);
                    let _ = self.compile_stmt(el)?;
                    let end_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_end, end_pc);
                } else {
                    let end_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_false, end_pc);
                }
                Ok(None)
            }
            JsStmt::While { cond, body } => {
                let start = self.builder.current_pc();
                let bic = self.builder.alloc_ic();
                self.builder.emit(Op::LoopHeader { backedge_ic: bic });
                let creg = self.compile_expr(cond)?;
                let j_exit = self.builder.emit(Op::JumpIfFalse {
                    cond: creg,
                    target: 0,
                });
                let _ = self.compile_stmt(body)?;
                self.builder.emit(Op::Jump { target: start });
                let end_pc = self.builder.current_pc();
                self.builder.patch_jump(j_exit, end_pc);
                Ok(None)
            }
            JsStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    let _ = self.compile_stmt(i)?;
                }
                let start = self.builder.current_pc();
                let bic = self.builder.alloc_ic();
                self.builder.emit(Op::LoopHeader { backedge_ic: bic });
                let j_exit = if let Some(c) = cond {
                    let creg = self.compile_expr(c)?;
                    Some(self.builder.emit(Op::JumpIfFalse {
                        cond: creg,
                        target: 0,
                    }))
                } else {
                    None
                };
                let _ = self.compile_stmt(body)?;
                if let Some(s) = step {
                    let _ = self.compile_expr(s)?;
                }
                self.builder.emit(Op::Jump { target: start });
                let end_pc = self.builder.current_pc();
                if let Some(jx) = j_exit {
                    self.builder.patch_jump(jx, end_pc);
                }
                Ok(None)
            }
            JsStmt::DoWhile { body, cond } => {
                let start = self.builder.current_pc();
                let bic = self.builder.alloc_ic();
                self.builder.emit(Op::LoopHeader { backedge_ic: bic });
                let _ = self.compile_stmt(body)?;
                let creg = self.compile_expr(cond)?;
                self.builder.emit(Op::JumpIfTrue { cond: creg, target: start });
                Ok(None)
            }
            JsStmt::ForOf { binding, iterable, body } => {
                let it_src = self.compile_expr(iterable)?;
                let iter = self.builder.alloc_reg();
                self.builder.emit(Op::GetIterator { dst: iter, iterable: it_src });
                let val_reg = self.builder.alloc_reg();
                let done_reg = self.builder.alloc_reg();
                self.locals.insert(binding.clone(), val_reg);
                let start = self.builder.current_pc();
                let bic = self.builder.alloc_ic();
                self.builder.emit(Op::LoopHeader { backedge_ic: bic });
                self.builder.emit(Op::IterNext {
                    dst_val: val_reg,
                    dst_done: done_reg,
                    iter,
                });
                let j_exit = self.builder.emit(Op::JumpIfTrue { cond: done_reg, target: 0 });
                let _ = self.compile_stmt(body)?;
                self.builder.emit(Op::Jump { target: start });
                let end_pc = self.builder.current_pc();
                self.builder.patch_jump(j_exit, end_pc);
                Ok(None)
            }
            JsStmt::ForIn { binding, object, body } => {
                let obj_reg = self.compile_expr(object)?;
                let keys_arr = self.builder.alloc_reg();
                self.builder.emit(Op::ForInKeys { dst: keys_arr, obj: obj_reg });
                let iter = self.builder.alloc_reg();
                self.builder.emit(Op::GetIterator { dst: iter, iterable: keys_arr });
                let val_reg = self.builder.alloc_reg();
                let done_reg = self.builder.alloc_reg();
                self.locals.insert(binding.clone(), val_reg);
                let start = self.builder.current_pc();
                let bic = self.builder.alloc_ic();
                self.builder.emit(Op::LoopHeader { backedge_ic: bic });
                self.builder.emit(Op::IterNext {
                    dst_val: val_reg,
                    dst_done: done_reg,
                    iter,
                });
                let j_exit = self.builder.emit(Op::JumpIfTrue { cond: done_reg, target: 0 });
                let _ = self.compile_stmt(body)?;
                self.builder.emit(Op::Jump { target: start });
                let end_pc = self.builder.current_pc();
                self.builder.patch_jump(j_exit, end_pc);
                Ok(None)
            }
            JsStmt::Switch { discriminant, cases } => {
                let dreg = self.compile_expr(discriminant)?;
                let mut end_jumps = Vec::new();
                let mut default_stmts: Option<&Vec<JsStmt>> = None;
                for (test, stmts) in cases {
                    if let Some(expr) = test {
                        let treg = self.compile_expr(expr)?;
                        let cmp = self.builder.alloc_reg();
                        self.builder.emit(Op::StrictEq { dst: cmp, lhs: dreg, rhs: treg });
                        let j_next = self.builder.emit(Op::JumpIfFalse { cond: cmp, target: 0 });
                        for s in stmts {
                            if !matches!(s, JsStmt::Break) {
                                let _ = self.compile_stmt(s)?;
                            }
                        }
                        end_jumps.push(self.builder.emit(Op::Jump { target: 0 }));
                        let next_pc = self.builder.current_pc();
                        self.builder.patch_jump(j_next, next_pc);
                    } else {
                        default_stmts = Some(stmts);
                    }
                }
                if let Some(stmts) = default_stmts {
                    for s in stmts {
                        if !matches!(s, JsStmt::Break) {
                            let _ = self.compile_stmt(s)?;
                        }
                    }
                }
                let end_pc = self.builder.current_pc();
                for j in end_jumps {
                    self.builder.patch_jump(j, end_pc);
                }
                Ok(None)
            }
            JsStmt::Block(stmts) => {
                let mut last = None;
                for s in stmts {
                    if let Some(r) = self.compile_stmt(s)? {
                        last = Some(r);
                    }
                }
                Ok(last)
            }
            JsStmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                let err_reg = self.builder.alloc_reg();
                let push_pc = self.builder.emit(Op::PushHandler {
                    catch_pc: 0,
                    err_reg,
                });
                for s in try_block {
                    let _ = self.compile_stmt(s)?;
                }
                self.builder.emit(Op::PopHandler);
                let j_end = self.builder.emit(Op::Jump { target: 0 });
                let catch_pc = self.builder.current_pc();
                self.builder.patch_jump(push_pc, catch_pc);
                if let Some(cb) = catch_block {
                    if let Some(p) = catch_param {
                        self.locals.insert(p.clone(), err_reg);
                    }
                    for s in cb {
                        let _ = self.compile_stmt(s)?;
                    }
                }
                let end_pc = self.builder.current_pc();
                self.builder.patch_jump(j_end, end_pc);
                if let Some(fb) = finally_block {
                    for s in fb {
                        let _ = self.compile_stmt(s)?;
                    }
                }
                Ok(None)
            }
            JsStmt::Throw(expr) => {
                let src = self.compile_expr(expr)?;
                self.builder.emit(Op::Throw { src });
                Ok(None)
            }
            JsStmt::Break | JsStmt::Continue => Ok(None),
            JsStmt::Export(inner) => {
                let res = self.compile_stmt(inner)?;
                if let Some(src) = res {
                    let export_name = match inner.as_ref() {
                        JsStmt::VarDecl { name, .. }
                        | JsStmt::FnDecl { name, .. }
                        | JsStmt::ClassDecl { name, .. }
                        | JsStmt::EnumDecl { name, .. } => name.clone(),
                        _ => "default".to_string(),
                    };
                    let name_idx = self.builder.add_const(Constant::Str(export_name));
                    self.builder.emit(Op::ExportBinding { name_idx, src });
                }
                Ok(res)
            }
            JsStmt::Expr(expr) => Ok(Some(self.compile_expr(expr)?)),
        }
    }

    fn compile_fn(
        &mut self,
        name: &str,
        params: &[String],
        is_async: bool,
        body: &[JsStmt],
    ) -> Result<u16, String> {
        // Compute available enclosing names (both locals and upvalues of parent frame).
        let mut available: HashSet<String> = self.locals.keys().cloned().collect();
        for k in self.upvalues.keys() {
            available.insert(k.clone());
        }
        // Scan body for any variables captured by nested closures so we box them in `AllocCell`.
        let mut inner_outer = available.clone();
        for p in params {
            inner_outer.remove(p);
        }
        let fid = self.alloc_id();
        let mut sub = JsCompiler::with_outer(fid, name, self.lang, params, is_async, inner_outer);
        let mut scan_locals: HashSet<String> = params.iter().cloned().collect();
        let mut inner_free = HashSet::new();
        for s in body {
            collect_stmt_captures(s, &mut scan_locals, &mut inner_free);
        }
        for fv in inner_free {
            sub.boxed_locals.insert(fv);
        }
        // Box any captured parameter immediately on entry.
        for (i, p) in params.iter().enumerate() {
            if sub.boxed_locals.contains(p) {
                let cell_reg = sub.builder.alloc_reg();
                sub.builder.emit(Op::AllocCell {
                    dst: cell_reg,
                    src: i as u16,
                });
                sub.locals.insert(p.clone(), cell_reg);
            }
        }
        for s in body {
            let _ = sub.compile_stmt(s)?;
        }
        let u = sub.emit_undef();
        sub.builder.emit(Op::Return { src: u });

        // Build ordered capture descriptor list pointing into parent registers/upvalues.
        let mut captures: Vec<(bool, u16)> = vec![(true, 0); sub.upvalues.len()];
        for (cname, &up_idx) in &sub.upvalues {
            let idx = up_idx as usize;
            if let Some(&parent_reg) = self.locals.get(cname) {
                // If not already boxed in parent, preserve live register handle (box when possible).
                if idx < captures.len() {
                    captures[idx] = (true, parent_reg);
                }
            } else if let Some(&parent_up) = self.upvalues.get(cname) {
                if idx < captures.len() {
                    captures[idx] = (false, parent_up);
                }
            }
        }

        let proto = Arc::new(sub.builder.finish());
        let pidx = self.builder.add_const(Constant::Proto(proto));
        let dst = self.builder.alloc_reg();
        self.builder.emit(Op::MakeClosure {
            dst,
            proto_idx: pidx,
            upvalues: captures,
        });
        Ok(dst)
    }

    fn compile_expr(&mut self, expr: &JsExpr) -> Result<u16, String> {
        match expr {
            JsExpr::Null => {
                let dst = self.builder.alloc_reg();
                let idx = self.builder.add_const(Constant::Imm(ImmKind::JsNull, 0));
                self.builder.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            JsExpr::Undefined => Ok(self.emit_undef()),
            JsExpr::Bool(b) => {
                let dst = self.builder.alloc_reg();
                let idx = self.builder.add_const(Constant::Bool(*b));
                self.builder.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            JsExpr::Int(n) => {
                let dst = self.builder.alloc_reg();
                let idx = self.builder.add_const(Constant::Int(*n));
                self.builder.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            JsExpr::Float(f) => {
                let dst = self.builder.alloc_reg();
                let idx = self.builder.add_const(Constant::Float(*f));
                self.builder.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            JsExpr::Str(s) => {
                let dst = self.builder.alloc_reg();
                let idx = self.builder.add_const(Constant::Str(s.clone()));
                self.builder.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            JsExpr::Ident(name) => {
                if let Some(&reg) = self.locals.get(name) {
                    if self.boxed_locals.contains(name) {
                        let dst = self.builder.alloc_reg();
                        self.builder.emit(Op::LoadCell { dst, cell: reg });
                        Ok(dst)
                    } else {
                        Ok(reg)
                    }
                } else if self.outer_names.contains(name) {
                    let up_idx = if let Some(&u) = self.upvalues.get(name) {
                        u
                    } else {
                        let u = self.upvalues.len() as u16;
                        self.upvalues.insert(name.clone(), u);
                        u
                    };
                    let dst = self.builder.alloc_reg();
                    self.builder.emit(Op::LoadUpvalue { dst, idx: up_idx });
                    Ok(dst)
                } else {
                    let dst = self.builder.alloc_reg();
                    let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::LoadGlobal { dst, name_idx, ic });
                    Ok(dst)
                }
            }
            JsExpr::Array(items) => {
                let mut regs = Vec::with_capacity(items.len());
                for it in items {
                    regs.push(self.compile_expr(it)?);
                }
                let start = self.builder.alloc_regs(regs.len() as u16);
                for (i, r) in regs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: start + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::NewArray {
                    dst,
                    start,
                    count: regs.len() as u16,
                });
                Ok(dst)
            }
            JsExpr::Object(props) => {
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::NewObject { dst });
                for (k, v) in props {
                    let vreg = self.compile_expr(v)?;
                    let name_idx = self.builder.add_const(Constant::Str(k.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::SetProp {
                        obj: dst,
                        name_idx,
                        val: vreg,
                        ic,
                    });
                }
                Ok(dst)
            }
            JsExpr::Unary { op, expr } => {
                let src = self.compile_expr(expr)?;
                let dst = self.builder.alloc_reg();
                match op {
                    UnaryOp::Neg => self.builder.emit(Op::Neg { dst, src }),
                    UnaryOp::Not => self.builder.emit(Op::Not { dst, src }),
                    UnaryOp::BitNot => self.builder.emit(Op::BitNot { dst, src }),
                    UnaryOp::TypeOf => self.builder.emit(Op::TypeOf { dst, src }),
                    UnaryOp::Void => {
                        let idx = self.builder.add_const(Constant::Imm(ImmKind::JsUndefined, 0));
                        self.builder.emit(Op::LoadConst { dst, idx })
                    }
                };
                Ok(dst)
            }
            JsExpr::Binary { op, lhs, rhs } => {
                if *op == BinaryOp::Nullish {
                    let dst = self.builder.alloc_reg();
                    let l = self.compile_expr(lhs)?;
                    self.builder.emit(Op::Move { dst, src: l });
                    let j_null = self.builder.emit(Op::JumpIfNullish {
                        cond: dst,
                        target: 0,
                    });
                    let j_end = self.builder.emit(Op::Jump { target: 0 });
                    let null_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_null, null_pc);
                    let r = self.compile_expr(rhs)?;
                    self.builder.emit(Op::Move { dst, src: r });
                    let end_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_end, end_pc);
                    return Ok(dst);
                }
                if *op == BinaryOp::And || *op == BinaryOp::Or {
                    let dst = self.builder.alloc_reg();
                    let l = self.compile_expr(lhs)?;
                    self.builder.emit(Op::Move { dst, src: l });
                    let j = if *op == BinaryOp::Or {
                        self.builder.emit(Op::JumpIfTrue {
                            cond: dst,
                            target: 0,
                        })
                    } else {
                        self.builder.emit(Op::JumpIfFalse {
                            cond: dst,
                            target: 0,
                        })
                    };
                    let r = self.compile_expr(rhs)?;
                    self.builder.emit(Op::Move { dst, src: r });
                    let end = self.builder.current_pc();
                    self.builder.patch_jump(j, end);
                    return Ok(dst);
                }
                let l = self.compile_expr(lhs)?;
                let r = self.compile_expr(rhs)?;
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                let insn = match op {
                    BinaryOp::Add => Op::Add { dst, lhs: l, rhs: r, ic },
                    BinaryOp::Sub => Op::Sub { dst, lhs: l, rhs: r, ic },
                    BinaryOp::Mul => Op::Mul { dst, lhs: l, rhs: r, ic },
                    BinaryOp::Div => Op::Div { dst, lhs: l, rhs: r, ic },
                    BinaryOp::Mod => Op::Mod { dst, lhs: l, rhs: r, ic },
                    BinaryOp::Eq => Op::Eq { dst, lhs: l, rhs: r },
                    BinaryOp::StrictEq => Op::StrictEq { dst, lhs: l, rhs: r },
                    BinaryOp::Neq => Op::Neq { dst, lhs: l, rhs: r },
                    BinaryOp::StrictNeq => Op::StrictNeq { dst, lhs: l, rhs: r },
                    BinaryOp::Lt => Op::Lt { dst, lhs: l, rhs: r },
                    BinaryOp::Le => Op::Le { dst, lhs: l, rhs: r },
                    BinaryOp::Gt => Op::Gt { dst, lhs: l, rhs: r },
                    BinaryOp::Ge => Op::Ge { dst, lhs: l, rhs: r },
                    BinaryOp::BitAnd => Op::BitAnd { dst, lhs: l, rhs: r },
                    BinaryOp::BitOr => Op::BitOr { dst, lhs: l, rhs: r },
                    BinaryOp::BitXor => Op::BitXor { dst, lhs: l, rhs: r },
                    BinaryOp::Shl => Op::Shl { dst, lhs: l, rhs: r },
                    BinaryOp::Shr => Op::Shr { dst, lhs: l, rhs: r },
                    BinaryOp::UShr => Op::UShr { dst, lhs: l, rhs: r },
                    BinaryOp::Pow => Op::Pow { dst, lhs: l, rhs: r },
                    BinaryOp::In => Op::InOp { dst, key: l, obj: r },
                    BinaryOp::InstanceOf => Op::InstanceOf { dst, obj: l, ctor: r },
                    BinaryOp::And | BinaryOp::Or | BinaryOp::Nullish => unreachable!(),
                };
                self.builder.emit(insn);
                Ok(dst)
            }
            JsExpr::Assign { target, op, value } => {
                let rhs = self.compile_expr(value)?;
                match target.as_ref() {
                    JsExpr::Ident(name) => {
                        let final_val = if let Some(bop) = op {
                            let cur = self.compile_expr(target)?;
                            let dst = self.builder.alloc_reg();
                            let ic = self.builder.alloc_ic();
                            let insn = match bop {
                                BinaryOp::Add => Op::Add { dst, lhs: cur, rhs, ic },
                                BinaryOp::Sub => Op::Sub { dst, lhs: cur, rhs, ic },
                                BinaryOp::Mul => Op::Mul { dst, lhs: cur, rhs, ic },
                                _ => Op::Div { dst, lhs: cur, rhs, ic },
                            };
                            self.builder.emit(insn);
                            dst
                        } else {
                            rhs
                        };
                        if let Some(&reg) = self.locals.get(name) {
                            if self.boxed_locals.contains(name) {
                                self.builder.emit(Op::StoreCell {
                                    cell: reg,
                                    src: final_val,
                                });
                            } else {
                                self.builder.emit(Op::Move {
                                    dst: reg,
                                    src: final_val,
                                });
                            }
                        } else if self.outer_names.contains(name) {
                            let up_idx = if let Some(&u) = self.upvalues.get(name) {
                                u
                            } else {
                                let u = self.upvalues.len() as u16;
                                self.upvalues.insert(name.clone(), u);
                                u
                            };
                            self.builder.emit(Op::StoreUpvalue {
                                idx: up_idx,
                                src: final_val,
                            });
                        } else {
                            let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                            let ic = self.builder.alloc_ic();
                            self.builder.emit(Op::StoreGlobal {
                                name_idx,
                                src: final_val,
                                ic,
                            });
                        }
                        Ok(final_val)
                    }
                    JsExpr::Member {
                        object, property, ..
                    } => {
                        let obj = self.compile_expr(object)?;
                        let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::SetProp {
                            obj,
                            name_idx,
                            val: rhs,
                            ic,
                        });
                        Ok(rhs)
                    }
                    JsExpr::Index { object, index } => {
                        let obj = self.compile_expr(object)?;
                        let key = self.compile_expr(index)?;
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::SetElem {
                            obj,
                            key,
                            val: rhs,
                            ic,
                        });
                        Ok(rhs)
                    }
                    _ => Err("SyntaxError: invalid assignment target".to_string()),
                }
            }
            JsExpr::Conditional {
                cond,
                then_expr,
                else_expr,
            } => {
                let dst = self.builder.alloc_reg();
                let c = self.compile_expr(cond)?;
                let jf = self.builder.emit(Op::JumpIfFalse { cond: c, target: 0 });
                let t = self.compile_expr(then_expr)?;
                self.builder.emit(Op::Move { dst, src: t });
                let je = self.builder.emit(Op::Jump { target: 0 });
                let epc = self.builder.current_pc();
                self.builder.patch_jump(jf, epc);
                let e = self.compile_expr(else_expr)?;
                self.builder.emit(Op::Move { dst, src: e });
                let end = self.builder.current_pc();
                self.builder.patch_jump(je, end);
                Ok(dst)
            }
            JsExpr::Call { callee, args } => {
                // Fast-path well-known static builtin calls like `console.log(...)`, `Math.sqrt(...)`.
                if let JsExpr::Member {
                    object, property, ..
                } = callee.as_ref()
                {
                    if let JsExpr::Ident(obj_name) = object.as_ref() {
                        let full = format!("{obj_name}.{property}");
                        if matches!(
                            full.as_str(),
                            "console.log"
                                | "Math.abs"
                                | "Math.floor"
                                | "Math.ceil"
                                | "Math.round"
                                | "Math.trunc"
                                | "Math.sqrt"
                                | "Math.pow"
                                | "Math.sign"
                                | "Math.sin"
                                | "Math.cos"
                                | "Math.log"
                                | "Math.exp"
                                | "Math.max"
                                | "Math.min"
                                | "JSON.parse"
                                | "JSON.stringify"
                                | "Object.keys"
                                | "Object.values"
                                | "Object.entries"
                                | "Object.fromEntries"
                                | "Object.assign"
                                | "Object.create"
                                | "Object.getPrototypeOf"
                                | "Object.setPrototypeOf"
                                | "Object.hasOwn"
                                | "Object.is"
                                | "Object.isFrozen"
                                | "Object.freeze"
                                | "Array.isArray"
                                | "Array.of"
                                | "Number.isInteger"
                                | "Number.isNaN"
                                | "Number.isFinite"
                                | "String.fromCharCode"
                                | "String.fromCodePoint"
                                | "Symbol.for"
                                | "Promise.resolve"
                                | "Promise.reject"
                        ) {
                            let c_reg = self.builder.alloc_reg();
                            let c_idx = self.builder.add_const(Constant::Builtin(full));
                            self.builder.emit(Op::LoadConst { dst: c_reg, idx: c_idx });
                            let mut aregs = Vec::with_capacity(args.len());
                            for a in args {
                                aregs.push(self.compile_expr(a)?);
                            }
                            let arg_base = self.builder.alloc_regs(aregs.len() as u16);
                            for (i, r) in aregs.iter().enumerate() {
                                self.builder.emit(Op::Move {
                                    dst: arg_base + i as u16,
                                    src: *r,
                                });
                            }
                            let dst = self.builder.alloc_reg();
                            let ic = self.builder.alloc_ic();
                            self.builder.emit(Op::Call {
                                dst,
                                callee: c_reg,
                                arg_base,
                                argc: aregs.len() as u16,
                                ic,
                            });
                            return Ok(dst);
                        }
                    }
                    let recv = self.compile_expr(object)?;
                    let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                    let mut aregs = Vec::with_capacity(args.len());
                    for a in args {
                        aregs.push(self.compile_expr(a)?);
                    }
                    let arg_base = self.builder.alloc_regs(aregs.len() as u16);
                    for (i, r) in aregs.iter().enumerate() {
                        self.builder.emit(Op::Move {
                            dst: arg_base + i as u16,
                            src: *r,
                        });
                    }
                    let dst = self.builder.alloc_reg();
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::CallMethod {
                        dst,
                        recv,
                        name_idx,
                        arg_base,
                        argc: aregs.len() as u16,
                        ic,
                    });
                    return Ok(dst);
                }

                let c_reg = self.compile_expr(callee)?;
                let mut aregs = Vec::with_capacity(args.len());
                for a in args {
                    aregs.push(self.compile_expr(a)?);
                }
                let arg_base = self.builder.alloc_regs(aregs.len() as u16);
                for (i, r) in aregs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: arg_base + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::Call {
                    dst,
                    callee: c_reg,
                    arg_base,
                    argc: aregs.len() as u16,
                    ic,
                });
                Ok(dst)
            }
            JsExpr::New { callee, args } => {
                let ctor = if let JsExpr::Ident(name) = callee.as_ref() {
                    let r = self.builder.alloc_reg();
                    let idx = self.builder.add_const(Constant::Builtin(name.clone()));
                    self.builder.emit(Op::LoadConst { dst: r, idx });
                    r
                } else {
                    self.compile_expr(callee)?
                };
                let mut aregs = Vec::with_capacity(args.len());
                for a in args {
                    aregs.push(self.compile_expr(a)?);
                }
                let arg_base = self.builder.alloc_regs(aregs.len() as u16);
                for (i, r) in aregs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: arg_base + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::Construct {
                    dst,
                    ctor,
                    arg_base,
                    argc: aregs.len() as u16,
                    ic,
                });
                Ok(dst)
            }
            JsExpr::Member {
                object,
                property,
                optional,
            } => {
                let obj = self.compile_expr(object)?;
                let dst = self.builder.alloc_reg();
                if *optional {
                    let j_null = self.builder.emit(Op::JumpIfNullish {
                        cond: obj,
                        target: 0,
                    });
                    let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::GetProp {
                        dst,
                        obj,
                        name_idx,
                        ic,
                    });
                    let j_end = self.builder.emit(Op::Jump { target: 0 });
                    let npc = self.builder.current_pc();
                    self.builder.patch_jump(j_null, npc);
                    let u_idx = self.builder.add_const(Constant::Imm(ImmKind::JsUndefined, 0));
                    self.builder.emit(Op::LoadConst { dst, idx: u_idx });
                    let end = self.builder.current_pc();
                    self.builder.patch_jump(j_end, end);
                    return Ok(dst);
                }
                let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::GetProp {
                    dst,
                    obj,
                    name_idx,
                    ic,
                });
                Ok(dst)
            }
            JsExpr::Index { object, index } => {
                let obj = self.compile_expr(object)?;
                let key = self.compile_expr(index)?;
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::GetElem { dst, obj, key, ic });
                Ok(dst)
            }
            JsExpr::FnExpr {
                name,
                params,
                is_async,
                body,
            } => self.compile_fn(name.as_deref().unwrap_or("anon"), params, *is_async, body),
            JsExpr::Await(inner) => {
                let src = self.compile_expr(inner)?;
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::Await { dst, src });
                Ok(dst)
            }
            JsExpr::DynamicImport(spec) => {
                let sreg = self.compile_expr(spec)?;
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::DynamicImport { dst, spec: sreg });
                Ok(dst)
            }
            JsExpr::This => {
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::LoadThis { dst });
                Ok(dst)
            }
            JsExpr::Template { parts, exprs } => {
                let total = parts.len() + exprs.len();
                let mut regs = Vec::with_capacity(total);
                for (i, part) in parts.iter().enumerate() {
                    if !part.is_empty() {
                        let r = self.builder.alloc_reg();
                        let idx = self.builder.add_const(Constant::Str(part.clone()));
                        self.builder.emit(Op::LoadConst { dst: r, idx });
                        regs.push(r);
                    }
                    if let Some(ex) = exprs.get(i) {
                        regs.push(self.compile_expr(ex)?);
                    }
                }
                if regs.is_empty() {
                    let r = self.builder.alloc_reg();
                    let idx = self.builder.add_const(Constant::Str(String::new()));
                    self.builder.emit(Op::LoadConst { dst: r, idx });
                    return Ok(r);
                }
                let base = self.builder.alloc_regs(regs.len() as u16);
                for (i, r) in regs.iter().enumerate() {
                    self.builder.emit(Op::Move { dst: base + i as u16, src: *r });
                }
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::Concat { dst, start: base, count: regs.len() as u16 });
                Ok(dst)
            }
            JsExpr::RegExp { pattern, flags } => {
                let c_reg = self.builder.alloc_reg();
                let c_idx = self.builder.add_const(Constant::Builtin("RegExp".to_string()));
                self.builder.emit(Op::LoadConst { dst: c_reg, idx: c_idx });
                let base = self.builder.alloc_regs(2);
                let pi = self.builder.add_const(Constant::Str(pattern.clone()));
                let fi = self.builder.add_const(Constant::Str(flags.clone()));
                self.builder.emit(Op::LoadConst { dst: base, idx: pi });
                self.builder.emit(Op::LoadConst {
                    dst: base + 1,
                    idx: fi,
                });
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::Construct {
                    dst,
                    ctor: c_reg,
                    arg_base: base,
                    argc: 2,
                    ic,
                });
                Ok(dst)
            }
        }
    }
}

/// Compile a parsed [`JsProgram`] into a [`BytecodeProto`].
pub fn compile_program(id: u64, name: &str, program: &JsProgram) -> Result<BytecodeProto, String> {
    let lang = if program.is_typescript {
        FrontendLang::TypeScript
    } else {
        FrontendLang::JavaScript
    };
    let mut compiler = JsCompiler::new(id, name, lang, &[], false);
    let mut last = None;
    for stmt in &program.body {
        if let Some(r) = compiler.compile_stmt(stmt)? {
            last = Some(r);
        }
    }
    let ret = match last {
        Some(r) => r,
        None => compiler.emit_undef(),
    };
    compiler.builder.emit(Op::Return { src: ret });
    Ok(compiler.builder.finish())
}

/// Parse and compile JavaScript source code to a [`BytecodeProto`].
pub fn compile_js_source(id: u64, name: &str, source: &str) -> Result<BytecodeProto, String> {
    let program = parse_js(source)?;
    compile_program(id, name, &program)
}

/// Parse and compile TypeScript source code (with parse-time type erasure) to a [`BytecodeProto`].
pub fn compile_ts_source(id: u64, name: &str, source: &str) -> Result<BytecodeProto, String> {
    let program = parse_ts(source)?;
    compile_program(id, name, &program)
}

fn collect_stmt_captures(stmt: &JsStmt, locals: &mut HashSet<String>, out: &mut HashSet<String>) {
    match stmt {
        JsStmt::VarDecl { name, init, .. } => {
            if let Some(e) = init {
                collect_expr_captures(e, locals, out);
            }
            locals.insert(name.clone());
        }
        JsStmt::FnDecl { name, body, .. } => {
            locals.insert(name.clone());
            for s in body {
                collect_stmt_captures(s, locals, out);
            }
        }
        JsStmt::Block(stmts) => {
            for s in stmts {
                collect_stmt_captures(s, locals, out);
            }
        }
        JsStmt::Return(Some(e)) | JsStmt::Throw(e) | JsStmt::Expr(e) => {
            collect_expr_captures(e, locals, out);
        }
        JsStmt::If { cond, then_branch, else_branch } => {
            collect_expr_captures(cond, locals, out);
            collect_stmt_captures(then_branch, locals, out);
            if let Some(el) = else_branch {
                collect_stmt_captures(el, locals, out);
            }
        }
        JsStmt::While { cond, body } | JsStmt::DoWhile { body, cond } => {
            collect_expr_captures(cond, locals, out);
            collect_stmt_captures(body, locals, out);
        }
        JsStmt::For { init, cond, step, body } => {
            if let Some(i) = init {
                collect_stmt_captures(i, locals, out);
            }
            if let Some(c) = cond {
                collect_expr_captures(c, locals, out);
            }
            if let Some(st) = step {
                collect_expr_captures(st, locals, out);
            }
            collect_stmt_captures(body, locals, out);
        }
        JsStmt::ForOf { iterable, body, .. } => {
            collect_expr_captures(iterable, locals, out);
            collect_stmt_captures(body, locals, out);
        }
        JsStmt::ForIn { object, body, .. } => {
            collect_expr_captures(object, locals, out);
            collect_stmt_captures(body, locals, out);
        }
        _ => {}
    }
}

fn collect_expr_captures(expr: &JsExpr, locals: &HashSet<String>, out: &mut HashSet<String>) {
    match expr {
        JsExpr::FnExpr { body, .. } => {
            let mut dummy = locals.clone();
            for s in body {
                collect_stmt_captures(s, &mut dummy, out);
            }
        }
        JsExpr::Ident(n) if locals.contains(n) => {
            out.insert(n.clone());
        }
        JsExpr::Binary { lhs, rhs, .. } => {
            collect_expr_captures(lhs, locals, out);
            collect_expr_captures(rhs, locals, out);
        }
        JsExpr::Assign { target, value, .. } => {
            collect_expr_captures(target, locals, out);
            collect_expr_captures(value, locals, out);
        }
        JsExpr::Call { callee, args } | JsExpr::New { callee, args } => {
            collect_expr_captures(callee, locals, out);
            for a in args {
                collect_expr_captures(a, locals, out);
            }
        }
        _ => {}
    }
}
