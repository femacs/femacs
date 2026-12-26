#![forbid(unsafe_code)]
//! Compiler from [`JsProgram`] (ES2023+ / type-stripped TS) into unified [`BytecodeProto`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::bytecode::{BytecodeBuilder, BytecodeProto, Constant, FrontendLang, Op};
use super::imm::ImmKind;
use super::js_parser::{
    BinaryOp, ClassMethod, ClassMethodKind, JsExpr, JsProgram, JsStmt, ObjProp, UnaryOp, parse_js,
    parse_js_with_mode, parse_ts,
};

/// A literal string is immutable at this site. Keep the name in the pool
/// instead of constructing a JS string in a register on every iteration.
#[derive(Clone, Copy)]
enum IndexKey {
    Name(u16),
    Register(u16),
}

impl IndexKey {
    fn load(self, obj: u16, dst: u16, ic: u16) -> Op {
        match self {
            Self::Name(name_idx) => Op::GetProp { dst, obj, name_idx, ic },
            Self::Register(key) => Op::GetElem { dst, obj, key, ic },
        }
    }

    fn store(self, obj: u16, val: u16, ic: u16) -> Op {
        match self {
            Self::Name(name_idx) => Op::SetProp { obj, name_idx, val, ic },
            Self::Register(key) => Op::SetElem { obj, key, val, ic },
        }
    }
}

struct LoopTarget {
    label: Option<String>,
    allow_continue: bool,
    break_jumps: Vec<u32>,
    continue_jumps: Vec<u32>,
}

struct JsCompiler {
    builder: BytecodeBuilder,
    locals: HashMap<String, u16>,
    /// Variables in this frame that are captured by an inner closure and stored in `PolyValue::Cell`.
    boxed_locals: HashSet<String>,
    /// Variables captured from an enclosing scope: `name -> upvalue_slot`.
    upvalues: HashMap<String, u16>,
    /// Enclosing scope variable names available for capture.
    outer_names: HashSet<String>,
    /// Active loops / switches / labeled statements for `break` and `continue` patching.
    loop_stack: Vec<LoopTarget>,
    /// True when compiling top-level script/module body (bindings live in `heap.globals`).
    is_top_level: bool,
    /// True when compiling an arrow function (captures enclosing lexical `this`).
    is_arrow: bool,
    lang: FrontendLang,
    next_id: u64,
    depth: usize,
}

const MAX_COMPILE_DEPTH: usize = 256;

impl JsCompiler {
    fn new(id: u64, name: &str, lang: FrontendLang, params: &[String], is_async: bool) -> Self {
        Self::with_outer(id, name, lang, params, is_async, HashSet::new(), true)
    }

    fn with_outer(
        id: u64,
        name: &str,
        lang: FrontendLang,
        params: &[String],
        is_async: bool,
        outer_names: HashSet<String>,
        is_top_level: bool,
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
            outer_names,
            loop_stack: Vec::new(),
            is_top_level,
            is_arrow: false,
            lang,
            next_id: id.wrapping_mul(1000).wrapping_add(1),
            depth: 0,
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
        if self.depth >= MAX_COMPILE_DEPTH {
            return Err("RangeError: Maximum call stack size exceeded".to_string());
        }
        self.depth += 1;
        let res = self.compile_stmt_inner(stmt);
        self.depth -= 1;
        res
    }

    fn compile_stmt_inner(&mut self, stmt: &JsStmt) -> Result<Option<u16>, String> {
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
                if !self.is_top_level {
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
                let fn_reg = self.compile_fn(name, params, *is_async, false, body)?;
                if !self.is_top_level {
                    self.locals.insert(name.clone(), fn_reg);
                }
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
                let obj = self.compile_class(name, super_class.as_ref(), methods)?;
                if !self.is_top_level {
                    self.locals.insert(name.clone(), obj);
                }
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
            JsStmt::While { cond, body } => self.compile_while(None, cond, body),
            JsStmt::For {
                init,
                cond,
                step,
                body,
            } => self.compile_for(None, init.as_deref(), cond.as_ref(), step.as_ref(), body),
            JsStmt::DoWhile { body, cond } => self.compile_do_while(None, body, cond),
            JsStmt::ForOf { binding, iterable, body } => {
                self.compile_for_of(None, binding, iterable, body)
            }
            JsStmt::ForIn { binding, object, body } => {
                self.compile_for_in(None, binding, object, body)
            }
            JsStmt::Switch { discriminant, cases } => self.compile_switch(None, discriminant, cases),
            JsStmt::Labeled { label, body } => match body.as_ref() {
                JsStmt::While { cond, body } => self.compile_while(Some(label.clone()), cond, body),
                JsStmt::For { init, cond, step, body } => {
                    self.compile_for(Some(label.clone()), init.as_deref(), cond.as_ref(), step.as_ref(), body)
                }
                JsStmt::DoWhile { body, cond } => {
                    self.compile_do_while(Some(label.clone()), body, cond)
                }
                JsStmt::ForOf { binding, iterable, body } => {
                    self.compile_for_of(Some(label.clone()), binding, iterable, body)
                }
                JsStmt::ForIn { binding, object, body } => {
                    self.compile_for_in(Some(label.clone()), binding, object, body)
                }
                JsStmt::Switch { discriminant, cases } => {
                    self.compile_switch(Some(label.clone()), discriminant, cases)
                }
                other => {
                    self.loop_stack.push(LoopTarget {
                        label: Some(label.clone()),
                        allow_continue: false,
                        break_jumps: Vec::new(),
                        continue_jumps: Vec::new(),
                    });
                    let res = self.compile_stmt(other)?;
                    let target = self.loop_stack.pop().unwrap();
                    let end_pc = self.builder.current_pc();
                    for j in target.break_jumps {
                        self.builder.patch_jump(j, end_pc);
                    }
                    Ok(res)
                }
            },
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
                } else if let Some(fb) = finally_block {
                    // No catch block: run finally then re-throw the caught error.
                    for s in fb {
                        let _ = self.compile_stmt(s)?;
                    }
                    self.builder.emit(Op::Throw { src: err_reg });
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
            JsStmt::Break(label) => {
                let jmp = self.builder.emit(Op::Jump { target: 0 });
                let target = if let Some(lbl) = label {
                    self.loop_stack
                        .iter_mut()
                        .rev()
                        .find(|t| t.label.as_deref() == Some(lbl.as_str()))
                } else {
                    self.loop_stack.last_mut()
                };
                if let Some(t) = target {
                    t.break_jumps.push(jmp);
                }
                Ok(None)
            }
            JsStmt::Continue(label) => {
                let jmp = self.builder.emit(Op::Jump { target: 0 });
                let target = if let Some(lbl) = label {
                    self.loop_stack
                        .iter_mut()
                        .rev()
                        .find(|t| t.allow_continue && t.label.as_deref() == Some(lbl.as_str()))
                } else {
                    self.loop_stack.iter_mut().rev().find(|t| t.allow_continue)
                };
                if let Some(t) = target {
                    t.continue_jumps.push(jmp);
                }
                Ok(None)
            }
            JsStmt::ExportNamed {
                export_name,
                local_name,
            } => {
                let src = self.compile_expr(&JsExpr::Ident(local_name.clone()))?;
                let name_idx = self.builder.add_const(Constant::Str(export_name.clone()));
                self.builder.emit(Op::ExportBinding { name_idx, src });
                Ok(Some(src))
            }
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

    fn index_key(&mut self, index: &JsExpr) -> Result<IndexKey, String> {
        match index {
            JsExpr::Str(name) => Ok(IndexKey::Name(self.builder.add_const(Constant::Str(name.clone())))),
            _ => self.compile_expr(index).map(IndexKey::Register),
        }
    }

    fn compile_store_target(&mut self, target: &JsExpr, val: u16) -> Result<(), String> {
        match target {
            JsExpr::Ident(name) => {
                if let Some(&reg) = self.locals.get(name) {
                    if self.boxed_locals.contains(name) {
                        self.builder.emit(Op::StoreCell { cell: reg, src: val });
                    } else {
                        self.builder.emit(Op::Move { dst: reg, src: val });
                    }
                } else if self.outer_names.contains(name) {
                    let up_idx = if let Some(&u) = self.upvalues.get(name) {
                        u
                    } else {
                        let u = self.upvalues.len() as u16;
                        self.upvalues.insert(name.clone(), u);
                        u
                    };
                    self.builder.emit(Op::StoreUpvalue { idx: up_idx, src: val });
                } else {
                    let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::StoreGlobal { name_idx, src: val, ic });
                }
                Ok(())
            }
            JsExpr::Member { object, property, .. } => {
                let obj = self.compile_expr(object)?;
                let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::SetProp { obj, name_idx, val, ic });
                Ok(())
            }
            JsExpr::Index { object, index, .. } => {
                let obj = self.compile_expr(object)?;
                let key = self.index_key(index)?;
                let ic = self.builder.alloc_ic();
                self.builder.emit(key.store(obj, val, ic));
                Ok(())
            }
            _ => Err("SyntaxError: invalid assignment target".to_string()),
        }
    }

    fn compile_class(
        &mut self,
        name: &str,
        super_class: Option<&JsExpr>,
        methods: &[ClassMethod],
    ) -> Result<u16, String> {
        let ctor_method = methods
            .iter()
            .find(|m| m.kind == ClassMethodKind::Constructor);
        let sup_reg = if let Some(sup) = super_class {
            Some(self.compile_expr(sup)?)
        } else {
            None
        };

        // Compile the class constructor as a real callable/constructable closure.
        let cls_reg = if let Some(cm) = ctor_method {
            self.compile_fn(name, &cm.params, cm.is_async, false, &cm.body)?
        } else if super_class.is_some() {
            let body = vec![JsStmt::Expr(JsExpr::Call {
                callee: Box::new(JsExpr::Super),
                args: Vec::new(),
                optional: false,
            })];
            self.compile_fn(name, &[], false, false, &body)?
        } else {
            self.compile_fn(name, &[], false, false, &[])?
        };

        // Wire `Class.prototype` object (and `Sub.prototype.__proto__ = Super.prototype`,
        // `Sub.__proto__ = Super` for inheritance & `instanceof`).
        let proto_key = self.builder.add_const(Constant::Str("prototype".to_string()));
        let proto_reg = self.builder.alloc_reg();
        let ic_gp = self.builder.alloc_ic();
        self.builder.emit(Op::GetProp {
            dst: proto_reg,
            obj: cls_reg,
            name_idx: proto_key,
            ic: ic_gp,
        });
        let proto_obj = if let Some(sr) = sup_reg {
            // Link `Sub.__proto__ = Super`
            let dunder = self.builder.add_const(Constant::Str("__proto__".to_string()));
            let ic_sp = self.builder.alloc_ic();
            self.builder.emit(Op::SetProp {
                obj: cls_reg,
                name_idx: dunder,
                val: sr,
                ic: ic_sp,
            });
            // Fetch `Super.prototype` and create `Sub.prototype` inheriting from it.
            let sup_proto = self.builder.alloc_reg();
            let ic_sgp = self.builder.alloc_ic();
            self.builder.emit(Op::GetProp {
                dst: sup_proto,
                obj: sr,
                name_idx: proto_key,
                ic: ic_sgp,
            });
            let sub_proto = self.builder.alloc_reg();
            self.builder.emit(Op::NewObjWithProto {
                dst: sub_proto,
                proto: sup_proto,
            });
            let ctor_key = self.builder.add_const(Constant::Str("constructor".to_string()));
            let ic_ctor = self.builder.alloc_ic();
            self.builder.emit(Op::SetProp {
                obj: sub_proto,
                name_idx: ctor_key,
                val: cls_reg,
                ic: ic_ctor,
            });
            let ic_setp = self.builder.alloc_ic();
            self.builder.emit(Op::SetProp {
                obj: cls_reg,
                name_idx: proto_key,
                val: sub_proto,
                ic: ic_setp,
            });
            sub_proto
        } else {
            let new_proto = self.builder.alloc_reg();
            self.builder.emit(Op::NewObject { dst: new_proto });
            let ctor_key = self.builder.add_const(Constant::Str("constructor".to_string()));
            let ic_ctor = self.builder.alloc_ic();
            self.builder.emit(Op::SetProp {
                obj: new_proto,
                name_idx: ctor_key,
                val: cls_reg,
                ic: ic_ctor,
            });
            let ic_setp = self.builder.alloc_ic();
            self.builder.emit(Op::SetProp {
                obj: cls_reg,
                name_idx: proto_key,
                val: new_proto,
                ic: ic_setp,
            });
            new_proto
        };

        // Bind named class inside its own method/static-method scope (`var _ = class a { static lex() { new a() } }`).
        let saved_local = if !name.is_empty() && name != "AnonClass" {
            let prev_l = self.locals.remove(name);
            let prev_b = self.boxed_locals.remove(name);
            let cell_reg = self.builder.alloc_reg();
            self.builder.emit(Op::AllocCell {
                dst: cell_reg,
                src: cls_reg,
            });
            self.locals.insert(name.to_string(), cell_reg);
            self.boxed_locals.insert(name.to_string());
            Some((prev_l, prev_b))
        } else {
            None
        };

        for m in methods {
            if m.kind == ClassMethodKind::Constructor {
                continue;
            }
            let target_obj = if m.is_static { cls_reg } else { proto_obj };
            let mreg = self.compile_fn(&m.name, &m.params, m.is_async, false, &m.body)?;
            let name_idx = self.builder.add_const(Constant::Str(m.name.clone()));
            match m.kind {
                ClassMethodKind::Get => {
                    let dummy = self.emit_undef();
                    self.builder.emit(Op::DefineAccessor {
                        obj: target_obj,
                        name_idx,
                        getter: mreg,
                        setter: dummy,
                        has_get: true,
                        has_set: false,
                    });
                }
                ClassMethodKind::Set => {
                    let dummy = self.emit_undef();
                    self.builder.emit(Op::DefineAccessor {
                        obj: target_obj,
                        name_idx,
                        getter: dummy,
                        setter: mreg,
                        has_get: false,
                        has_set: true,
                    });
                }
                ClassMethodKind::Method => {
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::SetProp {
                        obj: target_obj,
                        name_idx,
                        val: mreg,
                        ic,
                    });
                }
                ClassMethodKind::Constructor => unreachable!(),
            }
        }
        if let Some((prev_l, prev_b)) = saved_local {
            match prev_l {
                Some(r) => {
                    self.locals.insert(name.to_string(), r);
                }
                None => {
                    self.locals.remove(name);
                }
            }
            if !prev_b {
                self.boxed_locals.remove(name);
            }
        }
        Ok(cls_reg)
    }

    fn compile_while(
        &mut self,
        label: Option<String>,
        cond: &JsExpr,
        body: &JsStmt,
    ) -> Result<Option<u16>, String> {
        let start = self.builder.current_pc();
        let bic = self.builder.alloc_ic();
        self.builder.emit(Op::LoopHeader { backedge_ic: bic });
        let creg = self.compile_expr(cond)?;
        let j_exit = self.builder.emit(Op::JumpIfFalse {
            cond: creg,
            target: 0,
        });
        self.loop_stack.push(LoopTarget {
            label,
            allow_continue: true,
            break_jumps: Vec::new(),
            continue_jumps: Vec::new(),
        });
        let _ = self.compile_stmt(body)?;
        let target = self.loop_stack.pop().unwrap();
        for j in target.continue_jumps {
            self.builder.patch_jump(j, start);
        }
        self.builder.emit(Op::Jump { target: start });
        let end_pc = self.builder.current_pc();
        self.builder.patch_jump(j_exit, end_pc);
        for j in target.break_jumps {
            self.builder.patch_jump(j, end_pc);
        }
        Ok(None)
    }

    fn compile_for(
        &mut self,
        label: Option<String>,
        init: Option<&JsStmt>,
        cond: Option<&JsExpr>,
        step: Option<&JsExpr>,
        body: &JsStmt,
    ) -> Result<Option<u16>, String> {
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
        self.loop_stack.push(LoopTarget {
            label,
            allow_continue: true,
            break_jumps: Vec::new(),
            continue_jumps: Vec::new(),
        });
        let _ = self.compile_stmt(body)?;
        let target = self.loop_stack.pop().unwrap();
        let step_pc = self.builder.current_pc();
        for j in target.continue_jumps {
            self.builder.patch_jump(j, step_pc);
        }
        if let Some(s) = step {
            let _ = self.compile_expr(s)?;
        }
        self.builder.emit(Op::Jump { target: start });
        let end_pc = self.builder.current_pc();
        if let Some(jx) = j_exit {
            self.builder.patch_jump(jx, end_pc);
        }
        for j in target.break_jumps {
            self.builder.patch_jump(j, end_pc);
        }
        Ok(None)
    }

    fn compile_do_while(
        &mut self,
        label: Option<String>,
        body: &JsStmt,
        cond: &JsExpr,
    ) -> Result<Option<u16>, String> {
        let start = self.builder.current_pc();
        let bic = self.builder.alloc_ic();
        self.builder.emit(Op::LoopHeader { backedge_ic: bic });
        self.loop_stack.push(LoopTarget {
            label,
            allow_continue: true,
            break_jumps: Vec::new(),
            continue_jumps: Vec::new(),
        });
        let _ = self.compile_stmt(body)?;
        let target = self.loop_stack.pop().unwrap();
        let cond_pc = self.builder.current_pc();
        for j in target.continue_jumps {
            self.builder.patch_jump(j, cond_pc);
        }
        let creg = self.compile_expr(cond)?;
        self.builder.emit(Op::JumpIfTrue {
            cond: creg,
            target: start,
        });
        let end_pc = self.builder.current_pc();
        for j in target.break_jumps {
            self.builder.patch_jump(j, end_pc);
        }
        Ok(None)
    }

    fn compile_for_of(
        &mut self,
        label: Option<String>,
        binding: &str,
        iterable: &JsExpr,
        body: &JsStmt,
    ) -> Result<Option<u16>, String> {
        let it_src = self.compile_expr(iterable)?;
        let iter = self.builder.alloc_reg();
        self.builder.emit(Op::GetIterator {
            dst: iter,
            iterable: it_src,
        });
        let val_reg = self.builder.alloc_reg();
        let done_reg = self.builder.alloc_reg();
        self.locals.insert(binding.to_string(), val_reg);
        let start = self.builder.current_pc();
        let bic = self.builder.alloc_ic();
        self.builder.emit(Op::LoopHeader { backedge_ic: bic });
        self.builder.emit(Op::IterNext {
            dst_val: val_reg,
            dst_done: done_reg,
            iter,
        });
        let j_exit = self.builder.emit(Op::JumpIfTrue {
            cond: done_reg,
            target: 0,
        });
        self.loop_stack.push(LoopTarget {
            label,
            allow_continue: true,
            break_jumps: Vec::new(),
            continue_jumps: Vec::new(),
        });
        let _ = self.compile_stmt(body)?;
        let target = self.loop_stack.pop().unwrap();
        for j in target.continue_jumps {
            self.builder.patch_jump(j, start);
        }
        self.builder.emit(Op::Jump { target: start });
        let end_pc = self.builder.current_pc();
        self.builder.patch_jump(j_exit, end_pc);
        for j in target.break_jumps {
            self.builder.patch_jump(j, end_pc);
        }
        Ok(None)
    }

    fn compile_for_in(
        &mut self,
        label: Option<String>,
        binding: &str,
        object: &JsExpr,
        body: &JsStmt,
    ) -> Result<Option<u16>, String> {
        let obj_reg = self.compile_expr(object)?;
        let keys_arr = self.builder.alloc_reg();
        self.builder.emit(Op::ForInKeys {
            dst: keys_arr,
            obj: obj_reg,
        });
        let iter = self.builder.alloc_reg();
        self.builder.emit(Op::GetIterator {
            dst: iter,
            iterable: keys_arr,
        });
        let val_reg = self.builder.alloc_reg();
        let done_reg = self.builder.alloc_reg();
        self.locals.insert(binding.to_string(), val_reg);
        let start = self.builder.current_pc();
        let bic = self.builder.alloc_ic();
        self.builder.emit(Op::LoopHeader { backedge_ic: bic });
        self.builder.emit(Op::IterNext {
            dst_val: val_reg,
            dst_done: done_reg,
            iter,
        });
        let j_exit = self.builder.emit(Op::JumpIfTrue {
            cond: done_reg,
            target: 0,
        });
        self.loop_stack.push(LoopTarget {
            label,
            allow_continue: true,
            break_jumps: Vec::new(),
            continue_jumps: Vec::new(),
        });
        let _ = self.compile_stmt(body)?;
        let target = self.loop_stack.pop().unwrap();
        for j in target.continue_jumps {
            self.builder.patch_jump(j, start);
        }
        self.builder.emit(Op::Jump { target: start });
        let end_pc = self.builder.current_pc();
        self.builder.patch_jump(j_exit, end_pc);
        for j in target.break_jumps {
            self.builder.patch_jump(j, end_pc);
        }
        Ok(None)
    }

    fn compile_switch(
        &mut self,
        label: Option<String>,
        discriminant: &JsExpr,
        cases: &[(Option<JsExpr>, Vec<JsStmt>)],
    ) -> Result<Option<u16>, String> {
        let dreg = self.compile_expr(discriminant)?;
        self.loop_stack.push(LoopTarget {
            label,
            allow_continue: false,
            break_jumps: Vec::new(),
            continue_jumps: Vec::new(),
        });
        // Emit test dispatch table first to preserve true JS fallthrough semantics.
        let mut case_jumps: Vec<(u32, usize)> = Vec::new();
        let mut default_idx: Option<usize> = None;
        for (idx, (test, _)) in cases.iter().enumerate() {
            if let Some(expr) = test {
                let treg = self.compile_expr(expr)?;
                let cmp = self.builder.alloc_reg();
                self.builder.emit(Op::StrictEq {
                    dst: cmp,
                    lhs: dreg,
                    rhs: treg,
                });
                let j = self.builder.emit(Op::JumpIfTrue {
                    cond: cmp,
                    target: 0,
                });
                case_jumps.push((j, idx));
            } else {
                default_idx = Some(idx);
            }
        }
        let j_default = self.builder.emit(Op::Jump { target: 0 });
        let mut case_pcs: Vec<u32> = Vec::with_capacity(cases.len());
        for (_, stmts) in cases {
            case_pcs.push(self.builder.current_pc());
            for s in stmts {
                let _ = self.compile_stmt(s)?;
            }
        }
        let end_pc = self.builder.current_pc();
        for (j, idx) in case_jumps {
            self.builder.patch_jump(j, case_pcs[idx]);
        }
        if let Some(didx) = default_idx {
            self.builder.patch_jump(j_default, case_pcs[didx]);
        } else {
            self.builder.patch_jump(j_default, end_pc);
        }
        let target = self.loop_stack.pop().unwrap();
        for j in target.break_jumps {
            self.builder.patch_jump(j, end_pc);
        }
        Ok(None)
    }

    fn emit_binary_op(&mut self, op: BinaryOp, lhs: u16, rhs: u16) -> u16 {
        let dst = self.builder.alloc_reg();
        let ic = self.builder.alloc_ic();
        let insn = match op {
            BinaryOp::Add => Op::Add { dst, lhs, rhs, ic },
            BinaryOp::Sub => Op::Sub { dst, lhs, rhs, ic },
            BinaryOp::Mul => Op::Mul { dst, lhs, rhs, ic },
            BinaryOp::Div => Op::Div { dst, lhs, rhs, ic },
            BinaryOp::Mod => Op::Mod { dst, lhs, rhs, ic },
            BinaryOp::Eq => Op::Eq { dst, lhs, rhs },
            BinaryOp::StrictEq => Op::StrictEq { dst, lhs, rhs },
            BinaryOp::Neq => Op::Neq { dst, lhs, rhs },
            BinaryOp::StrictNeq => Op::StrictNeq { dst, lhs, rhs },
            BinaryOp::Lt => Op::Lt { dst, lhs, rhs },
            BinaryOp::Le => Op::Le { dst, lhs, rhs },
            BinaryOp::Gt => Op::Gt { dst, lhs, rhs },
            BinaryOp::Ge => Op::Ge { dst, lhs, rhs },
            BinaryOp::BitAnd => Op::BitAnd { dst, lhs, rhs },
            BinaryOp::BitOr => Op::BitOr { dst, lhs, rhs },
            BinaryOp::BitXor => Op::BitXor { dst, lhs, rhs },
            BinaryOp::Shl => Op::Shl { dst, lhs, rhs },
            BinaryOp::Shr => Op::Shr { dst, lhs, rhs },
            BinaryOp::UShr => Op::UShr { dst, lhs, rhs },
            BinaryOp::Pow => Op::Pow { dst, lhs, rhs },
            BinaryOp::In => Op::InOp { dst, key: lhs, obj: rhs },
            BinaryOp::InstanceOf => Op::InstanceOf { dst, obj: lhs, ctor: rhs },
            BinaryOp::And | BinaryOp::Or | BinaryOp::Nullish => Op::Move { dst, src: rhs },
        };
        self.builder.emit(insn);
        dst
    }

    fn compile_fn(
        &mut self,
        name: &str,
        params: &[String],
        is_async: bool,
        is_arrow: bool,
        body: &[JsStmt],
    ) -> Result<u16, String> {
        // Compute available enclosing names (locals, upvalues, AND transitive outer_names).
        let mut available: HashSet<String> = self.locals.keys().cloned().collect();
        for k in self.upvalues.keys() {
            available.insert(k.clone());
        }
        for k in &self.outer_names {
            available.insert(k.clone());
        }
        // Scan body for any variables captured by nested closures so we box them in `AllocCell`.
        let mut inner_outer = available.clone();
        for p in params {
            inner_outer.remove(p);
        }
        let fid = self.alloc_id();
        let mut sub = JsCompiler::with_outer(fid, name, self.lang, params, is_async, inner_outer, false);
        sub.is_arrow = is_arrow;
        if !is_arrow {
            let this_raw = sub.builder.alloc_reg();
            sub.builder.emit(Op::LoadThis { dst: this_raw });
            let this_cell = sub.builder.alloc_reg();
            sub.builder.emit(Op::AllocCell {
                dst: this_cell,
                src: this_raw,
            });
            sub.locals.insert("__lexical_this__".to_string(), this_cell);
            sub.boxed_locals.insert("__lexical_this__".to_string());
        }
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
        // Hoist function declarations in 2 passes using boxed cells so forward and mutual calls work cleanly.
        let mut hoisted_fns: Vec<(&str, u16)> = Vec::new();
        for s in body {
            if let JsStmt::FnDecl { name, .. } = s {
                let undef = sub.emit_undef();
                let cell_reg = sub.builder.alloc_reg();
                sub.builder.emit(Op::AllocCell {
                    dst: cell_reg,
                    src: undef,
                });
                sub.locals.insert(name.clone(), cell_reg);
                sub.boxed_locals.insert(name.clone());
                hoisted_fns.push((name.as_str(), cell_reg));
            }
        }
        let mut hi = 0usize;
        for s in body {
            if let JsStmt::FnDecl {
                name,
                params,
                is_async,
                body: fn_body,
            } = s
            {
                let (_, cell_reg) = hoisted_fns[hi];
                hi += 1;
                let fn_reg = sub.compile_fn(name, params, *is_async, false, fn_body)?;
                sub.builder.emit(Op::StoreCell {
                    cell: cell_reg,
                    src: fn_reg,
                });
            }
        }
        for s in body {
            if !matches!(s, JsStmt::FnDecl { .. }) {
                let _ = sub.compile_stmt(s)?;
            }
        }
        let u = sub.emit_undef();
        sub.builder.emit(Op::Return { src: u });

        // Build ordered capture descriptor list pointing into parent registers/upvalues.
        let mut captures: Vec<(bool, u16)> = vec![(true, 0); sub.upvalues.len()];
        for (cname, &up_idx) in &sub.upvalues {
            let idx = up_idx as usize;
            if let Some(&parent_reg) = self.locals.get(cname) {
                if idx < captures.len() {
                    captures[idx] = (true, parent_reg);
                }
            } else if let Some(&parent_up) = self.upvalues.get(cname) {
                if idx < captures.len() {
                    captures[idx] = (false, parent_up);
                }
            } else if self.outer_names.contains(cname) {
                // Forward transitive capture from an enclosing ancestor function.
                let parent_up = self.upvalues.len() as u16;
                self.upvalues.insert(cname.clone(), parent_up);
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
        if self.depth >= MAX_COMPILE_DEPTH {
            return Err("RangeError: Maximum call stack size exceeded".to_string());
        }
        self.depth += 1;
        let res = self.compile_expr_inner(expr);
        self.depth -= 1;
        res
    }

    fn compile_expr_inner(&mut self, expr: &JsExpr) -> Result<u16, String> {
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
            JsExpr::BigInt(s) => {
                let dst = self.builder.alloc_reg();
                let idx = self.builder.add_const(Constant::Str(s.clone()));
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
                if name == "arguments" && !self.is_top_level && !self.locals.contains_key(name) {
                    let dst = self.builder.alloc_reg();
                    self.builder.emit(Op::LoadArguments { dst });
                    return Ok(dst);
                }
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
                let has_spread = items.iter().any(|it| matches!(it, JsExpr::Spread(_)));
                if has_spread {
                    let dst = self.builder.alloc_reg();
                    let empty_start = self.builder.alloc_regs(0);
                    self.builder.emit(Op::NewArray {
                        dst,
                        start: empty_start,
                        count: 0,
                    });
                    for it in items {
                        if let JsExpr::Spread(inner) = it {
                            let sreg = self.compile_expr(inner)?;
                            self.builder.emit(Op::SpreadPush { arr: dst, src: sreg });
                        } else {
                            let vreg = self.compile_expr(it)?;
                            let name_idx = self.builder.add_const(Constant::Str("push".to_string()));
                            let ic = self.builder.alloc_ic();
                            let tmp = self.builder.alloc_reg();
                            self.builder.emit(Op::CallMethod {
                                dst: tmp,
                                recv: dst,
                                name_idx,
                                arg_base: vreg,
                                argc: 1,
                                ic,
                            });
                        }
                    }
                    return Ok(dst);
                }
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
                for prop in props {
                    match prop {
                        ObjProp::Static { key, value } => {
                            let vreg = self.compile_expr(value)?;
                            let name_idx = self.builder.add_const(Constant::Str(key.clone()));
                            let ic = self.builder.alloc_ic();
                            self.builder.emit(Op::SetProp {
                                obj: dst,
                                name_idx,
                                val: vreg,
                                ic,
                            });
                        }
                        ObjProp::Computed { key, value } => {
                            let kreg = self.compile_expr(key)?;
                            let vreg = self.compile_expr(value)?;
                            let ic = self.builder.alloc_ic();
                            self.builder.emit(Op::SetElem {
                                obj: dst,
                                key: kreg,
                                val: vreg,
                                ic,
                            });
                        }
                        ObjProp::Getter { key, func } => {
                            let freg = self.compile_expr(func)?;
                            let dummy = self.emit_undef();
                            let name_idx = self.builder.add_const(Constant::Str(key.clone()));
                            self.builder.emit(Op::DefineAccessor {
                                obj: dst,
                                name_idx,
                                getter: freg,
                                setter: dummy,
                                has_get: true,
                                has_set: false,
                            });
                        }
                        ObjProp::Setter { key, func } => {
                            let freg = self.compile_expr(func)?;
                            let dummy = self.emit_undef();
                            let name_idx = self.builder.add_const(Constant::Str(key.clone()));
                            self.builder.emit(Op::DefineAccessor {
                                obj: dst,
                                name_idx,
                                getter: dummy,
                                setter: freg,
                                has_get: false,
                                has_set: true,
                            });
                        }
                        ObjProp::Spread(inner) => {
                            let sreg = self.compile_expr(inner)?;
                            let c_reg = self.builder.alloc_reg();
                            let c_idx = self.builder.add_const(Constant::Builtin("Object.assign".to_string()));
                            self.builder.emit(Op::LoadConst { dst: c_reg, idx: c_idx });
                            let base = self.builder.alloc_regs(2);
                            self.builder.emit(Op::Move { dst: base, src: dst });
                            self.builder.emit(Op::Move { dst: base + 1, src: sreg });
                            let ic = self.builder.alloc_ic();
                            let tmp = self.builder.alloc_reg();
                            self.builder.emit(Op::Call {
                                dst: tmp,
                                callee: c_reg,
                                arg_base: base,
                                argc: 2,
                                ic,
                            });
                        }
                    }
                }
                Ok(dst)
            }
            JsExpr::Unary { op, expr } => {
                if *op == UnaryOp::Delete {
                    let dst = self.builder.alloc_reg();
                    if let JsExpr::Member { object, property, .. } = expr.as_ref() {
                        let obj = self.compile_expr(object)?;
                        let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                        self.builder.emit(Op::DeleteProp { dst, obj, name_idx });
                        return Ok(dst);
                    }
                    let idx = self.builder.add_const(Constant::Bool(true));
                    self.builder.emit(Op::LoadConst { dst, idx });
                    return Ok(dst);
                }
                if *op == UnaryOp::Plus {
                    let src = self.compile_expr(expr)?;
                    let zero = self.builder.alloc_reg();
                    let zidx = self.builder.add_const(Constant::Int(0));
                    self.builder.emit(Op::LoadConst { dst: zero, idx: zidx });
                    return Ok(self.emit_binary_op(BinaryOp::Sub, src, zero));
                }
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
                    UnaryOp::Plus | UnaryOp::Delete => unreachable!(),
                };
                Ok(dst)
            }
            JsExpr::Update {
                target,
                increment,
                prefix,
            } => {
                let one = self.builder.alloc_reg();
                let oidx = self.builder.add_const(Constant::Int(1));
                self.builder.emit(Op::LoadConst { dst: one, idx: oidx });
                let bop = if *increment { BinaryOp::Add } else { BinaryOp::Sub };
                let old_val = self.compile_expr(target)?;
                let saved_old = if !*prefix {
                    let s = self.builder.alloc_reg();
                    self.builder.emit(Op::Move { dst: s, src: old_val });
                    s
                } else {
                    old_val
                };
                let new_val = self.emit_binary_op(bop, saved_old, one);
                match target.as_ref() {
                    JsExpr::Ident(name) => {
                        if let Some(&reg) = self.locals.get(name) {
                            if self.boxed_locals.contains(name) {
                                self.builder.emit(Op::StoreCell {
                                    cell: reg,
                                    src: new_val,
                                });
                            } else {
                                self.builder.emit(Op::Move {
                                    dst: reg,
                                    src: new_val,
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
                                src: new_val,
                            });
                        } else {
                            let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                            let ic = self.builder.alloc_ic();
                            self.builder.emit(Op::StoreGlobal {
                                name_idx,
                                src: new_val,
                                ic,
                            });
                        }
                    }
                    JsExpr::Member { object, property, .. } => {
                        let obj = self.compile_expr(object)?;
                        let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::SetProp {
                            obj,
                            name_idx,
                            val: new_val,
                            ic,
                        });
                    }
                    JsExpr::Index { object, index, .. } => {
                        let obj = self.compile_expr(object)?;
                        let key = self.compile_expr(index)?;
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::SetElem {
                            obj,
                            key,
                            val: new_val,
                            ic,
                        });
                    }
                    _ => return Err("SyntaxError: invalid update target".to_string()),
                }
                Ok(if *prefix { new_val } else { saved_old })
            }
            JsExpr::Sequence(exprs) => {
                let mut last = self.emit_undef();
                for e in exprs {
                    last = self.compile_expr(e)?;
                }
                Ok(last)
            }
            JsExpr::Spread(inner) => self.compile_expr(inner),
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
                if matches!(op, Some(BinaryOp::And | BinaryOp::Or | BinaryOp::Nullish)) {
                    let bop = op.unwrap();
                    let cur = self.compile_expr(target)?;
                    let dst = self.builder.alloc_reg();
                    self.builder.emit(Op::Move { dst, src: cur });
                    let j_skip = match bop {
                        BinaryOp::And => self.builder.emit(Op::JumpIfFalse { cond: dst, target: 0 }),
                        BinaryOp::Or => self.builder.emit(Op::JumpIfTrue { cond: dst, target: 0 }),
                        BinaryOp::Nullish => {
                            let j_null = self.builder.emit(Op::JumpIfNullish { cond: dst, target: 0 });
                            let j_end = self.builder.emit(Op::Jump { target: 0 });
                            let null_pc = self.builder.current_pc();
                            self.builder.patch_jump(j_null, null_pc);
                            j_end
                        }
                        _ => unreachable!(),
                    };
                    let rhs = self.compile_expr(value)?;
                    self.builder.emit(Op::Move { dst, src: rhs });
                    self.compile_store_target(target, dst)?;
                    let end_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_skip, end_pc);
                    return Ok(dst);
                }
                let rhs = self.compile_expr(value)?;
                match target.as_ref() {
                    JsExpr::Ident(name) => {
                        let final_val = if let Some(bop) = op {
                            let cur = self.compile_expr(target)?;
                            self.emit_binary_op(*bop, cur, rhs)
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
                        let final_val = if let Some(bop) = op {
                            let cur = self.builder.alloc_reg();
                            let ic_get = self.builder.alloc_ic();
                            self.builder.emit(Op::GetProp {
                                dst: cur,
                                obj,
                                name_idx,
                                ic: ic_get,
                            });
                            self.emit_binary_op(*bop, cur, rhs)
                        } else {
                            rhs
                        };
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::SetProp {
                            obj,
                            name_idx,
                            val: final_val,
                            ic,
                        });
                        Ok(final_val)
                    }
                    JsExpr::Index { object, index, .. } => {
                        let obj = self.compile_expr(object)?;
                        let key = self.index_key(index)?;
                        let final_val = if let Some(bop) = op {
                            let cur = self.builder.alloc_reg();
                            let ic_get = self.builder.alloc_ic();
                            self.builder.emit(key.load(obj, cur, ic_get));
                            self.emit_binary_op(*bop, cur, rhs)
                        } else {
                            rhs
                        };
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(key.store(obj, final_val, ic));
                        Ok(final_val)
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
            JsExpr::Call {
                callee,
                args,
                optional,
            } => {
                let has_spread = args.iter().any(|a| matches!(a, JsExpr::Spread(_)));
                if has_spread {
                    let c_reg = self.compile_expr(callee)?;
                    let args_arr = self.compile_expr(&JsExpr::Array(args.clone()))?;
                    let dst = self.builder.alloc_reg();
                    self.builder.emit(Op::ApplySpread {
                        dst,
                        callee: c_reg,
                        args_arr,
                    });
                    return Ok(dst);
                }
                if let JsExpr::Member {
                    object,
                    property,
                    optional: mem_opt,
                } = callee.as_ref()
                {
                    if *mem_opt || *optional || has_optional_chain(object) {
                        let obj = self.compile_expr(object)?;
                        let dst = self.builder.alloc_reg();
                        let j_null = self.builder.emit(Op::JumpIfNullish {
                            cond: obj,
                            target: 0,
                        });
                        let j_mnull = if *optional {
                            let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                            let mreg = self.builder.alloc_reg();
                            let ic_p = self.builder.alloc_ic();
                            self.builder.emit(Op::GetProp {
                                dst: mreg,
                                obj,
                                name_idx,
                                ic: ic_p,
                            });
                            Some(self.builder.emit(Op::JumpIfNullish {
                                cond: mreg,
                                target: 0,
                            }))
                        } else {
                            None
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
                        let name_idx = self.builder.add_const(Constant::Str(property.clone()));
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::CallMethod {
                            dst,
                            recv: obj,
                            name_idx,
                            arg_base,
                            argc: aregs.len() as u16,
                            ic,
                        });
                        let j_end = self.builder.emit(Op::Jump { target: 0 });
                        let npc = self.builder.current_pc();
                        self.builder.patch_jump(j_null, npc);
                        if let Some(jm) = j_mnull {
                            self.builder.patch_jump(jm, npc);
                        }
                        let u_idx = self.builder.add_const(Constant::Imm(ImmKind::JsUndefined, 0));
                        self.builder.emit(Op::LoadConst { dst, idx: u_idx });
                        let end = self.builder.current_pc();
                        self.builder.patch_jump(j_end, end);
                        return Ok(dst);
                    }
                }
                if *optional {
                    let c_reg = self.compile_expr(callee)?;
                    let dst = self.builder.alloc_reg();
                    let j_null = self.builder.emit(Op::JumpIfNullish {
                        cond: c_reg,
                        target: 0,
                    });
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
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::Call {
                        dst,
                        callee: c_reg,
                        arg_base,
                        argc: aregs.len() as u16,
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
                if matches!(callee.as_ref(), JsExpr::Super) {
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
                    self.builder.emit(Op::SuperCall {
                        dst,
                        arg_base,
                        argc: aregs.len() as u16,
                    });
                    return Ok(dst);
                }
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
                                | "Object.isSealed"
                                | "Object.seal"
                                | "Object.isExtensible"
                                | "Object.preventExtensions"
                                | "Object.defineProperty"
                                | "Object.defineProperties"
                                | "Object.getOwnPropertyDescriptor"
                                | "Object.getOwnPropertyDescriptors"
                                | "Object.getOwnPropertyNames"
                                | "Array.isArray"
                                | "Array.from"
                                | "Array.of"
                                | "Number.isInteger"
                                | "Number.isSafeInteger"
                                | "Number.isNaN"
                                | "Number.isFinite"
                                | "Math.hypot"
                                | "Math.atan2"
                                | "Math.clz32"
                                | "Math.fround"
                                | "Math.asin"
                                | "Math.acos"
                                | "Math.atan"
                                | "Math.cbrt"
                                | "Math.log2"
                                | "Math.log10"
                                | "String.fromCharCode"
                                | "String.fromCodePoint"
                                | "String.raw"
                                | "Uint8Array.from"
                                | "Buffer.alloc"
                                | "Buffer.allocUnsafe"
                                | "Buffer.from"
                                | "Buffer.isBuffer"
                                | "Buffer.concat"
                                | "Buffer.byteLength"
                                | "crypto.getRandomValues"
                                | "Symbol.for"
                                | "Symbol.keyFor"
                                | "Promise.resolve"
                                | "Promise.reject"
                                | "Promise.all"
                                | "Promise.race"
                                | "Promise.allSettled"
                                | "Promise.any"
                                | "Date.now"
                                | "Reflect.get"
                                | "Reflect.set"
                                | "Reflect.has"
                                | "Reflect.deleteProperty"
                                | "Reflect.ownKeys"
                                | "Reflect.apply"
                                | "Reflect.construct"
                                | "Reflect.getPrototypeOf"
                                | "Reflect.setPrototypeOf"
                                | "Reflect.defineProperty"
                                | "Reflect.getOwnPropertyDescriptor"
                                | "Reflect.isExtensible"
                                | "Reflect.preventExtensions"
                                | "Object.getOwnPropertySymbols"
                                | "ArrayBuffer.isView"
                                | "Date.UTC"
                                | "Date.parse"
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
                let ctor = self.compile_expr(callee)?;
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
                if *optional || has_optional_chain(object) {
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
            JsExpr::Index {
                object,
                index,
                optional,
            } => {
                let obj = self.compile_expr(object)?;
                let dst = self.builder.alloc_reg();
                if *optional || has_optional_chain(object) {
                    let j_null = self.builder.emit(Op::JumpIfNullish {
                        cond: obj,
                        target: 0,
                    });
                    let key = self.index_key(index)?;
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(key.load(obj, dst, ic));
                    let j_end = self.builder.emit(Op::Jump { target: 0 });
                    let npc = self.builder.current_pc();
                    self.builder.patch_jump(j_null, npc);
                    let u_idx = self.builder.add_const(Constant::Imm(ImmKind::JsUndefined, 0));
                    self.builder.emit(Op::LoadConst { dst, idx: u_idx });
                    let end = self.builder.current_pc();
                    self.builder.patch_jump(j_end, end);
                    return Ok(dst);
                }
                let key = self.index_key(index)?;
                let ic = self.builder.alloc_ic();
                self.builder.emit(key.load(obj, dst, ic));
                Ok(dst)
            }
            JsExpr::FnExpr {
                name,
                params,
                is_async,
                is_arrow,
                body,
            } => self.compile_fn(name.as_deref().unwrap_or("anon"), params, *is_async, *is_arrow, body),
            JsExpr::ClassExpr {
                name,
                super_class,
                methods,
            } => self.compile_class(
                name.as_deref().unwrap_or("AnonClass"),
                super_class.as_deref(),
                methods,
            ),
            JsExpr::Super => {
                let this_reg = self.builder.alloc_reg();
                self.builder.emit(Op::LoadThis { dst: this_reg });
                let get_proto = self.builder.alloc_reg();
                let gp_idx = self.builder.add_const(Constant::Builtin("Object.getPrototypeOf".to_string()));
                self.builder.emit(Op::LoadConst { dst: get_proto, idx: gp_idx });
                let a1 = self.builder.alloc_regs(1);
                self.builder.emit(Op::Move { dst: a1, src: this_reg });
                let p1 = self.builder.alloc_reg();
                let ic1 = self.builder.alloc_ic();
                self.builder.emit(Op::Call { dst: p1, callee: get_proto, arg_base: a1, argc: 1, ic: ic1 });
                let a2 = self.builder.alloc_regs(1);
                self.builder.emit(Op::Move { dst: a2, src: p1 });
                let p2 = self.builder.alloc_reg();
                let ic2 = self.builder.alloc_ic();
                self.builder.emit(Op::Call { dst: p2, callee: get_proto, arg_base: a2, argc: 1, ic: ic2 });
                Ok(p2)
            }
            JsExpr::NewTarget => {
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::LoadNewTarget { dst });
                Ok(dst)
            }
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
                if self.is_arrow && self.outer_names.contains("__lexical_this__") {
                    return self.compile_expr_inner(&JsExpr::Ident("__lexical_this__".to_string()));
                }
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
    // Hoist top-level function declarations before executing statements.
    for stmt in &program.body {
        if let JsStmt::FnDecl {
            name,
            params,
            is_async,
            body,
        } = stmt
        {
            let fn_reg = compiler.compile_fn(name, params, *is_async, false, body)?;
            let name_idx = compiler.builder.add_const(Constant::Str(name.clone()));
            let ic = compiler.builder.alloc_ic();
            compiler.builder.emit(Op::StoreGlobal {
                name_idx,
                src: fn_reg,
                ic,
            });
            last = Some(fn_reg);
        }
    }
    for stmt in &program.body {
        if !matches!(stmt, JsStmt::FnDecl { .. }) {
            if let Some(r) = compiler.compile_stmt(stmt)? {
                last = Some(r);
            }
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

/// Parse and compile JavaScript or TypeScript source code with explicit script/module mode.
pub fn compile_js_source_with_mode(
    id: u64,
    name: &str,
    source: &str,
    is_module: bool,
    is_ts: bool,
) -> Result<BytecodeProto, String> {
    let program = parse_js_with_mode(source, is_module, is_ts)?;
    compile_program(id, name, &program)
}

/// Parse and compile TypeScript source code (with parse-time type erasure) to a [`BytecodeProto`].
pub fn compile_ts_source(id: u64, name: &str, source: &str) -> Result<BytecodeProto, String> {
    let program = parse_ts(source)?;
    compile_program(id, name, &program)
}

fn has_optional_chain(expr: &JsExpr) -> bool {
    match expr {
        JsExpr::Member {
            object, optional, ..
        } => *optional || has_optional_chain(object),
        JsExpr::Index {
            object, optional, ..
        } => *optional || has_optional_chain(object),
        JsExpr::Call {
            callee, optional, ..
        } => *optional || has_optional_chain(callee),
        _ => false,
    }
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
        JsExpr::Call { callee, args, .. } | JsExpr::New { callee, args } => {
            collect_expr_captures(callee, locals, out);
            for a in args {
                collect_expr_captures(a, locals, out);
            }
        }
        _ => {}
    }
}
