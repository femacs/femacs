#![forbid(unsafe_code)]
//! Pure-Rust ES2023+ and TypeScript parser backed by `oxc_parser` (`0.163.0`) with
//! parse-time TypeScript type erasure and clean lowering into [`JsProgram`].
//!
//! Zero C dependencies (`check-crate-boundaries.el` verified).

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    self, Argument, ArrayAssignmentTargetElement, ArrayExpressionElement, ArrayPatternElement,
    ArrowFunctionBody, AssignmentOperator, AssignmentTarget, AssignmentTargetMaybeDefault,
    AssignmentTargetProperty, BindingPattern, BinaryOperator, ChainElement, ClassElement,
    ExportDefaultDeclarationKind, Expression, ForStatementInit, ForStatementLeft,
    FormalParameters, Function, FunctionType, ImportDeclarationSpecifier, ImportOrExportKind,
    LogicalOperator, MemberExpression, MethodDefinitionKind, ModuleExportName, ObjectMethodKind,
    ObjectPropertyKind, PropertyKey, SimpleAssignmentTarget, Statement, TSEnumMemberName,
    UnaryOperator, UpdateOperator, VariableDeclaration, VariableDeclarationKind,
};
use oxc_parser::{ParseOptions, Parser};
use oxc_span::SourceType;

/// Parsed AST program node.
#[derive(Clone, Debug, PartialEq)]
pub struct JsProgram {
    pub is_typescript: bool,
    pub is_strict: bool,
    pub is_module: bool,
    pub body: Vec<JsStmt>,
}

/// Object literal property entry supporting static/computed keys, accessors, and spread.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjProp {
    Static {
        key: String,
        value: JsExpr,
    },
    Computed {
        key: JsExpr,
        value: JsExpr,
    },
    Getter {
        key: String,
        func: JsExpr,
    },
    Setter {
        key: String,
        func: JsExpr,
    },
    Spread(JsExpr),
}

/// Class method or accessor lowered from an ES/TS class declaration or expression.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassMethod {
    pub name: String,
    pub kind: ClassMethodKind,
    pub is_static: bool,
    pub params: Vec<String>,
    pub is_async: bool,
    pub body: Vec<JsStmt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassMethodKind {
    Constructor,
    Method,
    Get,
    Set,
}

/// Statement AST node.
#[derive(Clone, Debug, PartialEq)]
pub enum JsStmt {
    VarDecl {
        kind: VarKind,
        name: String,
        init: Option<JsExpr>,
    },
    FnDecl {
        name: String,
        params: Vec<String>,
        is_async: bool,
        body: Vec<JsStmt>,
    },
    ClassDecl {
        name: String,
        super_class: Option<JsExpr>,
        methods: Vec<ClassMethod>,
    },
    EnumDecl {
        name: String,
        members: Vec<(String, Option<JsExpr>)>,
    },
    Return(Option<JsExpr>),
    If {
        cond: JsExpr,
        then_branch: Box<JsStmt>,
        else_branch: Option<Box<JsStmt>>,
    },
    While {
        cond: JsExpr,
        body: Box<JsStmt>,
    },
    For {
        init: Option<Box<JsStmt>>,
        cond: Option<JsExpr>,
        step: Option<JsExpr>,
        body: Box<JsStmt>,
    },
    /// `for (const/let/var x of iterable) body`
    ForOf {
        binding: String,
        iterable: JsExpr,
        body: Box<JsStmt>,
    },
    /// `for (const/let/var k in obj) body`
    ForIn {
        binding: String,
        object: JsExpr,
        body: Box<JsStmt>,
    },
    DoWhile {
        body: Box<JsStmt>,
        cond: JsExpr,
    },
    Switch {
        discriminant: JsExpr,
        cases: Vec<(Option<JsExpr>, Vec<JsStmt>)>,
    },
    Labeled {
        label: String,
        body: Box<JsStmt>,
    },
    Block(Vec<JsStmt>),
    Try {
        try_block: Vec<JsStmt>,
        catch_param: Option<String>,
        catch_block: Option<Vec<JsStmt>>,
        finally_block: Option<Vec<JsStmt>>,
    },
    Throw(JsExpr),
    Break(Option<String>),
    Continue(Option<String>),
    Export(Box<JsStmt>),
    ExportNamed {
        export_name: String,
        local_name: String,
    },
    Import {
        specifier: String,
        default_binding: Option<String>,
        namespace_binding: Option<String>,
        named_bindings: Vec<(String, String)>,
    },
    Expr(JsExpr),
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Let,
    Const,
    Var,
}

/// Expression AST node.
#[derive(Clone, Debug, PartialEq)]
pub enum JsExpr {
    Null,
    Undefined,
    Bool(bool),
    Int(i64),
    Float(f64),
    BigInt(String),
    Str(String),
    Ident(String),
    Array(Vec<JsExpr>),
    Object(Vec<ObjProp>),
    Unary {
        op: UnaryOp,
        expr: Box<JsExpr>,
    },
    Update {
        target: Box<JsExpr>,
        increment: bool,
        prefix: bool,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<JsExpr>,
        rhs: Box<JsExpr>,
    },
    Assign {
        target: Box<JsExpr>,
        op: Option<BinaryOp>,
        value: Box<JsExpr>,
    },
    Sequence(Vec<JsExpr>),
    Spread(Box<JsExpr>),
    Conditional {
        cond: Box<JsExpr>,
        then_expr: Box<JsExpr>,
        else_expr: Box<JsExpr>,
    },
    Call {
        callee: Box<JsExpr>,
        args: Vec<JsExpr>,
        optional: bool,
    },
    New {
        callee: Box<JsExpr>,
        args: Vec<JsExpr>,
    },
    Member {
        object: Box<JsExpr>,
        property: String,
        optional: bool,
    },
    Index {
        object: Box<JsExpr>,
        index: Box<JsExpr>,
        optional: bool,
    },
    FnExpr {
        name: Option<String>,
        params: Vec<String>,
        is_async: bool,
        is_arrow: bool,
        body: Vec<JsStmt>,
    },
    ClassExpr {
        name: Option<String>,
        super_class: Option<Box<JsExpr>>,
        methods: Vec<ClassMethod>,
    },
    Await(Box<JsExpr>),
    DynamicImport(Box<JsExpr>),
    This,
    Super,
    NewTarget,
    Template {
        parts: Vec<String>,
        exprs: Vec<JsExpr>,
    },
    RegExp {
        pattern: String,
        flags: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Plus,
    Neg,
    Not,
    BitNot,
    TypeOf,
    Void,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eq,
    StrictEq,
    Neq,
    StrictNeq,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Nullish,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    In,
    InstanceOf,
}

struct Lowerer {
    next_tmp: u32,
    depth: usize,
}

const MAX_AST_DEPTH: usize = 256;

impl Lowerer {
    fn new() -> Self {
        Self { next_tmp: 0, depth: 0 }
    }

    fn fresh_tmp(&mut self, prefix: &str) -> String {
        let id = self.next_tmp;
        self.next_tmp = self.next_tmp.wrapping_add(1);
        format!("__poly_{prefix}_{id}")
    }

    fn lower_stmts(&mut self, stmts: &[Statement<'_>]) -> Result<Vec<JsStmt>, String> {
        let mut out = Vec::with_capacity(stmts.len());
        for s in stmts {
            self.lower_stmt_into(s, &mut out)?;
        }
        Ok(out)
    }

    fn lower_stmt(&mut self, stmt: &Statement<'_>) -> Result<JsStmt, String> {
        let mut out = Vec::new();
        self.lower_stmt_into(stmt, &mut out)?;
        match out.len() {
            0 => Ok(JsStmt::Empty),
            1 => Ok(out.remove(0)),
            _ => Ok(JsStmt::Block(out)),
        }
    }

    fn lower_stmt_into(&mut self, stmt: &Statement<'_>, out: &mut Vec<JsStmt>) -> Result<(), String> {
        if self.depth >= MAX_AST_DEPTH {
            return Err("RangeError: Maximum call stack size exceeded".to_string());
        }
        self.depth += 1;
        let res = self.lower_stmt_into_inner(stmt, out);
        self.depth -= 1;
        res
    }

    fn lower_stmt_into_inner(&mut self, stmt: &Statement<'_>, out: &mut Vec<JsStmt>) -> Result<(), String> {
        match stmt {
            Statement::EmptyStatement(_) | Statement::DebuggerStatement(_) => Ok(()),
            Statement::BlockStatement(b) => {
                out.push(JsStmt::Block(self.lower_stmts(&b.body)?));
                Ok(())
            }
            Statement::ExpressionStatement(e) => {
                let expr = self.lower_expr(&e.expression)?;
                out.push(JsStmt::Expr(expr));
                Ok(())
            }
            Statement::ReturnStatement(r) => {
                let arg = match &r.argument {
                    Some(e) => Some(self.lower_expr(e)?),
                    None => None,
                };
                out.push(JsStmt::Return(arg));
                Ok(())
            }
            Statement::IfStatement(i) => {
                let cond = self.lower_expr(&i.test)?;
                let then_branch = Box::new(self.lower_stmt(&i.consequent)?);
                let else_branch = match &i.alternate {
                    Some(a) => Some(Box::new(self.lower_stmt(a)?)),
                    None => None,
                };
                out.push(JsStmt::If {
                    cond,
                    then_branch,
                    else_branch,
                });
                Ok(())
            }
            Statement::WhileStatement(w) => {
                out.push(JsStmt::While {
                    cond: self.lower_expr(&w.test)?,
                    body: Box::new(self.lower_stmt(&w.body)?),
                });
                Ok(())
            }
            Statement::DoWhileStatement(dw) => {
                out.push(JsStmt::DoWhile {
                    body: Box::new(self.lower_stmt(&dw.body)?),
                    cond: self.lower_expr(&dw.test)?,
                });
                Ok(())
            }
            Statement::ForStatement(f) => {
                let init = match &f.init {
                    Some(ForStatementInit::VariableDeclaration(vd)) => {
                        let mut decls = Vec::new();
                        self.lower_var_decl(vd, &mut decls)?;
                        match decls.len() {
                            0 => None,
                            1 => Some(Box::new(decls.remove(0))),
                            _ => Some(Box::new(JsStmt::Block(decls))),
                        }
                    }
                    Some(init_expr) => {
                        let e = self.lower_expr(init_expr.to_expression())?;
                        Some(Box::new(JsStmt::Expr(e)))
                    }
                    None => None,
                };
                let cond = match &f.test {
                    Some(e) => Some(self.lower_expr(e)?),
                    None => None,
                };
                let step = match &f.update {
                    Some(e) => Some(self.lower_expr(e)?),
                    None => None,
                };
                let body = Box::new(self.lower_stmt(&f.body)?);
                out.push(JsStmt::For {
                    init,
                    cond,
                    step,
                    body,
                });
                Ok(())
            }
            Statement::ForOfStatement(fo) => {
                let iterable = self.lower_expr(&fo.right)?;
                let mut body_stmts = Vec::new();
                let binding = self.lower_for_left(&fo.left, &mut body_stmts)?;
                let inner_body = self.lower_stmt(&fo.body)?;
                let body = if body_stmts.is_empty() {
                    Box::new(inner_body)
                } else {
                    body_stmts.push(inner_body);
                    Box::new(JsStmt::Block(body_stmts))
                };
                out.push(JsStmt::ForOf {
                    binding,
                    iterable,
                    body,
                });
                Ok(())
            }
            Statement::ForInStatement(fi) => {
                let object = self.lower_expr(&fi.right)?;
                let mut body_stmts = Vec::new();
                let binding = self.lower_for_left(&fi.left, &mut body_stmts)?;
                let inner_body = self.lower_stmt(&fi.body)?;
                let body = if body_stmts.is_empty() {
                    Box::new(inner_body)
                } else {
                    body_stmts.push(inner_body);
                    Box::new(JsStmt::Block(body_stmts))
                };
                out.push(JsStmt::ForIn {
                    binding,
                    object,
                    body,
                });
                Ok(())
            }
            Statement::SwitchStatement(sw) => {
                let discriminant = self.lower_expr(&sw.discriminant)?;
                let mut cases = Vec::with_capacity(sw.cases.len());
                for c in &sw.cases {
                    let test = match &c.test {
                        Some(e) => Some(self.lower_expr(e)?),
                        None => None,
                    };
                    let body = self.lower_stmts(&c.consequent)?;
                    cases.push((test, body));
                }
                out.push(JsStmt::Switch {
                    discriminant,
                    cases,
                });
                Ok(())
            }
            Statement::LabeledStatement(l) => {
                out.push(JsStmt::Labeled {
                    label: l.label.name.to_string(),
                    body: Box::new(self.lower_stmt(&l.body)?),
                });
                Ok(())
            }
            Statement::BreakStatement(b) => {
                out.push(JsStmt::Break(b.label.as_ref().map(|l| l.name.to_string())));
                Ok(())
            }
            Statement::ContinueStatement(c) => {
                out.push(JsStmt::Continue(c.label.as_ref().map(|l| l.name.to_string())));
                Ok(())
            }
            Statement::ThrowStatement(t) => {
                out.push(JsStmt::Throw(self.lower_expr(&t.argument)?));
                Ok(())
            }
            Statement::TryStatement(t) => {
                let try_block = self.lower_stmts(&t.block.body)?;
                let (catch_param, catch_block) = match &t.handler {
                    Some(h) => {
                        let mut c_stmts = Vec::new();
                        let c_param = match &h.param {
                            Some(p) => match &p.pattern {
                                BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                                pat => {
                                    let tmp = self.fresh_tmp("err");
                                    self.lower_binding_pattern(
                                        pat,
                                        VarKind::Let,
                                        JsExpr::Ident(tmp.clone()),
                                        &mut c_stmts,
                                    )?;
                                    Some(tmp)
                                }
                            },
                            None => None,
                        };
                        c_stmts.extend(self.lower_stmts(&h.body.body)?);
                        (c_param, Some(c_stmts))
                    }
                    None => (None, None),
                };
                let finally_block = match &t.finalizer {
                    Some(fb) => Some(self.lower_stmts(&fb.body)?),
                    None => None,
                };
                out.push(JsStmt::Try {
                    try_block,
                    catch_param,
                    catch_block,
                    finally_block,
                });
                Ok(())
            }
            Statement::WithStatement(w) => {
                // Evaluate object for side effects and lower body cleanly.
                out.push(JsStmt::Expr(self.lower_expr(&w.object)?));
                self.lower_stmt_into(&w.body, out)?;
                Ok(())
            }
            Statement::VariableDeclaration(vd) => self.lower_var_decl(vd, out),
            Statement::FunctionDeclaration(f) => {
                if f.declare || f.r#type == FunctionType::TSDeclareFunction || f.body.is_none() {
                    return Ok(());
                }
                let name = f
                    .id
                    .as_ref()
                    .map(|id| id.name.to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let (params, body) = self.lower_fn_params_and_body(f)?;
                out.push(JsStmt::FnDecl {
                    name,
                    params,
                    is_async: f.r#async,
                    body,
                });
                Ok(())
            }
            Statement::ClassDeclaration(c) => {
                if c.declare {
                    return Ok(());
                }
                let name = c
                    .id
                    .as_ref()
                    .map(|id| id.name.to_string())
                    .unwrap_or_else(|| "AnonClass".to_string());
                let super_class = match c.heritage.as_ref().map(|h| &h.expression) {
                    Some(e) => Some(self.lower_expr(e)?),
                    None => None,
                };
                let methods = self.lower_class_elements(&c.body.body)?;
                out.push(JsStmt::ClassDecl {
                    name,
                    super_class,
                    methods,
                });
                Ok(())
            }
            // TypeScript type-only declarations are erased at parse time.
            Statement::TSTypeAliasDeclaration(_)
            | Statement::TSInterfaceDeclaration(_)
            | Statement::TSExternalModuleDeclaration(_)
            | Statement::TSNamespaceDeclaration(_)
            | Statement::TSGlobalDeclaration(_)
            | Statement::TSImportEqualsDeclaration(_) => Ok(()),
            Statement::TSEnumDeclaration(en) => {
                if en.declare {
                    return Ok(());
                }
                let mut members = Vec::with_capacity(en.body.members.len());
                for m in &en.body.members {
                    let mname = match &m.id {
                        TSEnumMemberName::Identifier(id) => id.name.to_string(),
                        TSEnumMemberName::String(s) | TSEnumMemberName::ComputedString(s) => {
                            s.value.display().to_string()
                        }
                        TSEnumMemberName::ComputedTemplateString(t) => t
                            .quasis
                            .first()
                            .map(|q| q.value.raw.to_string())
                            .unwrap_or_default(),
                    };
                    let init = match &m.initializer {
                        Some(e) => Some(self.lower_expr(e)?),
                        None => None,
                    };
                    members.push((mname, init));
                }
                out.push(JsStmt::EnumDecl {
                    name: en.id.name.to_string(),
                    members,
                });
                Ok(())
            }
            Statement::ImportDeclaration(imp) => {
                if imp.import_kind == ImportOrExportKind::Type {
                    return Ok(());
                }
                let mut default_binding = None;
                let mut namespace_binding = None;
                let mut named_bindings = Vec::new();
                if let Some(specs) = &imp.specifiers {
                    for sp in specs {
                        match sp {
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(d) => {
                                default_binding = Some(d.local.name.to_string());
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(n) => {
                                namespace_binding = Some(n.local.name.to_string());
                            }
                            ImportDeclarationSpecifier::ImportSpecifier(n) => {
                                if n.import_kind == ImportOrExportKind::Type {
                                    continue;
                                }
                                let imported = module_export_name(&n.imported);
                                let local = n.local.name.to_string();
                                named_bindings.push((imported, local));
                            }
                        }
                    }
                }
                out.push(JsStmt::Import {
                    specifier: imp.source.value.display().to_string(),
                    default_binding,
                    namespace_binding,
                    named_bindings,
                });
                Ok(())
            }
            Statement::ExportDeclaration(ed) => {
                let mut inner_stmts = Vec::new();
                self.lower_declaration_into(&ed.declaration, &mut inner_stmts)?;
                for s in inner_stmts {
                    out.push(JsStmt::Export(Box::new(s)));
                }
                Ok(())
            }
            Statement::ExportNamedDeclaration(en) => {
                if en.export_kind == ImportOrExportKind::Type {
                    return Ok(());
                }
                for sp in &en.specifiers {
                    if sp.export_kind == ImportOrExportKind::Type {
                        continue;
                    }
                    out.push(JsStmt::ExportNamed {
                        export_name: module_export_name(&sp.exported),
                        local_name: module_export_name(&sp.local),
                    });
                }
                Ok(())
            }
            Statement::ExportFromDeclaration(ef) => {
                if ef.export_kind == ImportOrExportKind::Type {
                    return Ok(());
                }
                let mut named_bindings = Vec::new();
                for sp in &ef.specifiers {
                    if sp.export_kind == ImportOrExportKind::Type {
                        continue;
                    }
                    let imported = module_export_name(&sp.local);
                    let exported = module_export_name(&sp.exported);
                    let tmp = self.fresh_tmp("reexp");
                    named_bindings.push((imported, tmp.clone()));
                    out.push(JsStmt::ExportNamed {
                        export_name: exported,
                        local_name: tmp,
                    });
                }
                if !named_bindings.is_empty() {
                    let imp = JsStmt::Import {
                        specifier: ef.source.value.display().to_string(),
                        default_binding: None,
                        namespace_binding: None,
                        named_bindings,
                    };
                    // Insert import before ExportNamed entries.
                    let insert_at = out.len() - ef.specifiers.len().min(out.len());
                    out.insert(insert_at, imp);
                }
                Ok(())
            }
            Statement::ExportAllDeclaration(ea) => {
                if ea.export_kind == ImportOrExportKind::Type {
                    return Ok(());
                }
                let ns = ea
                    .exported
                    .as_ref()
                    .map(module_export_name)
                    .unwrap_or_else(|| self.fresh_tmp("expall"));
                out.push(JsStmt::Import {
                    specifier: ea.source.value.display().to_string(),
                    default_binding: None,
                    namespace_binding: Some(ns.clone()),
                    named_bindings: Vec::new(),
                });
                if ea.exported.is_some() {
                    out.push(JsStmt::ExportNamed {
                        export_name: ns.clone(),
                        local_name: ns,
                    });
                }
                Ok(())
            }
            Statement::ExportDefaultDeclaration(ed) => {
                let inner = match &ed.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        if f.declare || f.body.is_none() {
                            return Ok(());
                        }
                        let name = f
                            .id
                            .as_ref()
                            .map(|id| id.name.to_string())
                            .unwrap_or_else(|| "default".to_string());
                        let (params, body) = self.lower_fn_params_and_body(f)?;
                        JsStmt::FnDecl {
                            name,
                            params,
                            is_async: f.r#async,
                            body,
                        }
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                        if c.declare {
                            return Ok(());
                        }
                        let name = c
                            .id
                            .as_ref()
                            .map(|id| id.name.to_string())
                            .unwrap_or_else(|| "default".to_string());
                        let super_class = match c.heritage.as_ref().map(|h| &h.expression) {
                            Some(e) => Some(self.lower_expr(e)?),
                            None => None,
                        };
                        let methods = self.lower_class_elements(&c.body.body)?;
                        JsStmt::ClassDecl {
                            name,
                            super_class,
                            methods,
                        }
                    }
                    ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => return Ok(()),
                    expr => JsStmt::Expr(self.lower_expr(expr.to_expression())?),
                };
                out.push(JsStmt::Export(Box::new(inner)));
                Ok(())
            }
            Statement::TSExportAssignment(ea) => {
                let expr = self.lower_expr(&ea.expression)?;
                out.push(JsStmt::Export(Box::new(JsStmt::Expr(expr))));
                Ok(())
            }
            Statement::TSNamespaceExportDeclaration(_) => Ok(()),
        }
    }

    fn lower_declaration_into(
        &mut self,
        decl: &ast::Declaration<'_>,
        out: &mut Vec<JsStmt>,
    ) -> Result<(), String> {
        match decl {
            ast::Declaration::VariableDeclaration(vd) => self.lower_var_decl(vd, out),
            ast::Declaration::FunctionDeclaration(f) => {
                if f.declare || f.r#type == FunctionType::TSDeclareFunction || f.body.is_none() {
                    return Ok(());
                }
                let name = f
                    .id
                    .as_ref()
                    .map(|id| id.name.to_string())
                    .unwrap_or_else(|| "anon".to_string());
                let (params, body) = self.lower_fn_params_and_body(f)?;
                out.push(JsStmt::FnDecl {
                    name,
                    params,
                    is_async: f.r#async,
                    body,
                });
                Ok(())
            }
            ast::Declaration::ClassDeclaration(c) => {
                if c.declare {
                    return Ok(());
                }
                let name = c
                    .id
                    .as_ref()
                    .map(|id| id.name.to_string())
                    .unwrap_or_else(|| "AnonClass".to_string());
                let super_class = match c.heritage.as_ref().map(|h| &h.expression) {
                    Some(e) => Some(self.lower_expr(e)?),
                    None => None,
                };
                let methods = self.lower_class_elements(&c.body.body)?;
                out.push(JsStmt::ClassDecl {
                    name,
                    super_class,
                    methods,
                });
                Ok(())
            }
            ast::Declaration::TSEnumDeclaration(en) => {
                if en.declare {
                    return Ok(());
                }
                let mut members = Vec::with_capacity(en.body.members.len());
                for m in &en.body.members {
                    let mname = match &m.id {
                        TSEnumMemberName::Identifier(id) => id.name.to_string(),
                        TSEnumMemberName::String(s) | TSEnumMemberName::ComputedString(s) => {
                            s.value.display().to_string()
                        }
                        TSEnumMemberName::ComputedTemplateString(t) => t
                            .quasis
                            .first()
                            .map(|q| q.value.raw.to_string())
                            .unwrap_or_default(),
                    };
                    let init = match &m.initializer {
                        Some(e) => Some(self.lower_expr(e)?),
                        None => None,
                    };
                    members.push((mname, init));
                }
                out.push(JsStmt::EnumDecl {
                    name: en.id.name.to_string(),
                    members,
                });
                Ok(())
            }
            ast::Declaration::TSTypeAliasDeclaration(_)
            | ast::Declaration::TSInterfaceDeclaration(_)
            | ast::Declaration::TSExternalModuleDeclaration(_)
            | ast::Declaration::TSNamespaceDeclaration(_)
            | ast::Declaration::TSGlobalDeclaration(_)
            | ast::Declaration::TSImportEqualsDeclaration(_) => Ok(()),
        }
    }

    fn lower_var_decl(
        &mut self,
        vd: &VariableDeclaration<'_>,
        out: &mut Vec<JsStmt>,
    ) -> Result<(), String> {
        if vd.declare {
            return Ok(());
        }
        let kind = match vd.kind {
            VariableDeclarationKind::Var => VarKind::Var,
            VariableDeclarationKind::Let => VarKind::Let,
            VariableDeclarationKind::Const
            | VariableDeclarationKind::Using
            | VariableDeclarationKind::AwaitUsing => VarKind::Const,
        };
        for d in &vd.declarations {
            let init = match &d.init {
                Some(e) => Some(self.lower_expr(e)?),
                None => None,
            };
            match &d.id {
                BindingPattern::BindingIdentifier(id) => {
                    out.push(JsStmt::VarDecl {
                        kind,
                        name: id.name.to_string(),
                        init,
                    });
                }
                pat => {
                    let src = init.unwrap_or(JsExpr::Undefined);
                    self.lower_binding_pattern(pat, kind, src, out)?;
                }
            }
        }
        Ok(())
    }

    fn lower_binding_pattern(
        &mut self,
        pat: &BindingPattern<'_>,
        kind: VarKind,
        value: JsExpr,
        out: &mut Vec<JsStmt>,
    ) -> Result<(), String> {
        match pat {
            BindingPattern::BindingIdentifier(id) => {
                out.push(JsStmt::VarDecl {
                    kind,
                    name: id.name.to_string(),
                    init: Some(value),
                });
                Ok(())
            }
            BindingPattern::AssignmentPattern(ap) => {
                let tmp = self.fresh_tmp("def");
                let default_expr = self.lower_expr(&ap.right)?;
                out.push(JsStmt::VarDecl {
                    kind: VarKind::Const,
                    name: tmp.clone(),
                    init: Some(value),
                });
                let resolved = JsExpr::Conditional {
                    cond: Box::new(JsExpr::Binary {
                        op: BinaryOp::StrictEq,
                        lhs: Box::new(JsExpr::Ident(tmp)),
                        rhs: Box::new(JsExpr::Undefined),
                    }),
                    then_expr: Box::new(default_expr),
                    else_expr: Box::new(JsExpr::Ident(format!("__poly_def_{}", self.next_tmp - 1))),
                };
                self.lower_binding_pattern(&ap.left, kind, resolved, out)
            }
            BindingPattern::ArrayPattern(arr) => {
                let tmp = self.fresh_tmp("arr");
                out.push(JsStmt::VarDecl {
                    kind: VarKind::Const,
                    name: tmp.clone(),
                    init: Some(value),
                });
                for (idx, elem) in arr.elements.iter().enumerate() {
                    if let Some(sub_pat) = elem.as_binding_pattern() {
                        let item_expr = JsExpr::Index {
                            object: Box::new(JsExpr::Ident(tmp.clone())),
                            index: Box::new(JsExpr::Int(idx as i64)),
                            optional: false,
                        };
                        self.lower_binding_pattern(sub_pat, kind, item_expr, out)?;
                    }
                }
                if let Some(rest) = &arr.rest {
                    let sliced = JsExpr::Call {
                        callee: Box::new(JsExpr::Member {
                            object: Box::new(JsExpr::Ident(tmp)),
                            property: "slice".to_string(),
                            optional: false,
                        }),
                        args: vec![JsExpr::Int(arr.elements.len() as i64)],
                        optional: false,
                    };
                    self.lower_binding_pattern(&rest.argument, kind, sliced, out)?;
                }
                Ok(())
            }
            BindingPattern::ObjectPattern(obj) => {
                let tmp = self.fresh_tmp("obj");
                out.push(JsStmt::VarDecl {
                    kind: VarKind::Const,
                    name: tmp.clone(),
                    init: Some(value),
                });
                for prop in &obj.properties {
                    let prop_expr = match self.lower_property_key(&prop.key)? {
                        PropKeyLower::Static(k) => JsExpr::Member {
                            object: Box::new(JsExpr::Ident(tmp.clone())),
                            property: k,
                            optional: false,
                        },
                        PropKeyLower::Computed(kexpr) => JsExpr::Index {
                            object: Box::new(JsExpr::Ident(tmp.clone())),
                            index: Box::new(kexpr),
                            optional: false,
                        },
                    };
                    self.lower_binding_pattern(&prop.value, kind, prop_expr, out)?;
                }
                if let Some(rest) = &obj.rest {
                    let copy = JsExpr::Call {
                        callee: Box::new(JsExpr::Member {
                            object: Box::new(JsExpr::Ident("Object".to_string())),
                            property: "assign".to_string(),
                            optional: false,
                        }),
                        args: vec![JsExpr::Object(Vec::new()), JsExpr::Ident(tmp)],
                        optional: false,
                    };
                    self.lower_binding_pattern(&rest.argument, kind, copy, out)?;
                }
                Ok(())
            }
        }
    }

    fn lower_for_left(
        &mut self,
        left: &ForStatementLeft<'_>,
        preamble: &mut Vec<JsStmt>,
    ) -> Result<String, String> {
        match left {
            ForStatementLeft::VariableDeclaration(vd) => {
                let kind = match vd.kind {
                    VariableDeclarationKind::Var => VarKind::Var,
                    VariableDeclarationKind::Let => VarKind::Let,
                    _ => VarKind::Const,
                };
                if let Some(d) = vd.declarations.first() {
                    match &d.id {
                        BindingPattern::BindingIdentifier(id) => Ok(id.name.to_string()),
                        pat => {
                            let tmp = self.fresh_tmp("it");
                            self.lower_binding_pattern(
                                pat,
                                kind,
                                JsExpr::Ident(tmp.clone()),
                                preamble,
                            )?;
                            Ok(tmp)
                        }
                    }
                } else {
                    Ok(self.fresh_tmp("it"))
                }
            }
            ForStatementLeft::AssignmentTargetIdentifier(id) => Ok(id.name.to_string()),
            other => {
                let tmp = self.fresh_tmp("it");
                if let Some(target) = other.as_assignment_target() {
                    self.lower_assignment_target_assign(
                        target,
                        JsExpr::Ident(tmp.clone()),
                        preamble,
                    )?;
                }
                Ok(tmp)
            }
        }
    }

    fn lower_assignment_target_assign(
        &mut self,
        target: &AssignmentTarget<'_>,
        value: JsExpr,
        out: &mut Vec<JsStmt>,
    ) -> Result<(), String> {
        match target {
            AssignmentTarget::ArrayAssignmentTarget(arr) => {
                let tmp = self.fresh_tmp("darr");
                out.push(JsStmt::VarDecl {
                    kind: VarKind::Const,
                    name: tmp.clone(),
                    init: Some(value),
                });
                for (i, el) in arr.elements.iter().enumerate() {
                    if let Some(md) = el.as_assignment_target_maybe_default() {
                        let item = JsExpr::Index {
                            object: Box::new(JsExpr::Ident(tmp.clone())),
                            index: Box::new(JsExpr::Int(i as i64)),
                            optional: false,
                        };
                        match md {
                            AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(def) => {
                                let dtmp = self.fresh_tmp("dval");
                                out.push(JsStmt::VarDecl {
                                    kind: VarKind::Const,
                                    name: dtmp.clone(),
                                    init: Some(item),
                                });
                                let dexpr = self.lower_expr(&def.init)?;
                                let v = JsExpr::Conditional {
                                    cond: Box::new(JsExpr::Binary {
                                        op: BinaryOp::StrictEq,
                                        lhs: Box::new(JsExpr::Ident(dtmp.clone())),
                                        rhs: Box::new(JsExpr::Undefined),
                                    }),
                                    then_expr: Box::new(dexpr),
                                    else_expr: Box::new(JsExpr::Ident(dtmp)),
                                };
                                self.lower_assignment_target_assign(&def.binding, v, out)?;
                            }
                            other => {
                                if let Some(inner) = other.as_assignment_target() {
                                    self.lower_assignment_target_assign(inner, item, out)?;
                                }
                            }
                        }
                    }
                }
                if let Some(rest) = &arr.rest {
                    let sliced = JsExpr::Call {
                        callee: Box::new(JsExpr::Member {
                            object: Box::new(JsExpr::Ident(tmp)),
                            property: "slice".to_string(),
                            optional: false,
                        }),
                        args: vec![JsExpr::Int(arr.elements.len() as i64)],
                        optional: false,
                    };
                    self.lower_assignment_target_assign(&rest.target, sliced, out)?;
                }
                Ok(())
            }
            AssignmentTarget::ObjectAssignmentTarget(obj) => {
                let tmp = self.fresh_tmp("dobj");
                out.push(JsStmt::VarDecl {
                    kind: VarKind::Const,
                    name: tmp.clone(),
                    init: Some(value),
                });
                for prop in &obj.properties {
                    match prop {
                        AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(id) => {
                            let name = id.binding.name.to_string();
                            let pexpr = JsExpr::Member {
                                object: Box::new(JsExpr::Ident(tmp.clone())),
                                property: name.clone(),
                                optional: false,
                            };
                            let final_val = if let Some(def) = &id.init {
                                let dtmp = self.fresh_tmp("dval");
                                out.push(JsStmt::VarDecl {
                                    kind: VarKind::Const,
                                    name: dtmp.clone(),
                                    init: Some(pexpr),
                                });
                                let dexpr = self.lower_expr(def)?;
                                JsExpr::Conditional {
                                    cond: Box::new(JsExpr::Binary {
                                        op: BinaryOp::StrictEq,
                                        lhs: Box::new(JsExpr::Ident(dtmp.clone())),
                                        rhs: Box::new(JsExpr::Undefined),
                                    }),
                                    then_expr: Box::new(dexpr),
                                    else_expr: Box::new(JsExpr::Ident(dtmp)),
                                }
                            } else {
                                pexpr
                            };
                            out.push(JsStmt::Expr(JsExpr::Assign {
                                target: Box::new(JsExpr::Ident(name)),
                                op: None,
                                value: Box::new(final_val),
                            }));
                        }
                        AssignmentTargetProperty::AssignmentTargetPropertyProperty(pp) => {
                            let pexpr = match self.lower_property_key(&pp.name)? {
                                PropKeyLower::Static(k) => JsExpr::Member {
                                    object: Box::new(JsExpr::Ident(tmp.clone())),
                                    property: k,
                                    optional: false,
                                },
                                PropKeyLower::Computed(k) => JsExpr::Index {
                                    object: Box::new(JsExpr::Ident(tmp.clone())),
                                    index: Box::new(k),
                                    optional: false,
                                },
                            };
                            match &pp.binding {
                                AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(def) => {
                                    let dtmp = self.fresh_tmp("dval");
                                    out.push(JsStmt::VarDecl {
                                        kind: VarKind::Const,
                                        name: dtmp.clone(),
                                        init: Some(pexpr),
                                    });
                                    let dexpr = self.lower_expr(&def.init)?;
                                    let final_val = JsExpr::Conditional {
                                        cond: Box::new(JsExpr::Binary {
                                            op: BinaryOp::StrictEq,
                                            lhs: Box::new(JsExpr::Ident(dtmp.clone())),
                                            rhs: Box::new(JsExpr::Undefined),
                                        }),
                                        then_expr: Box::new(dexpr),
                                        else_expr: Box::new(JsExpr::Ident(dtmp)),
                                    };
                                    self.lower_assignment_target_assign(
                                        &def.binding,
                                        final_val,
                                        out,
                                    )?;
                                }
                                other => {
                                    if let Some(inner) = other.as_assignment_target() {
                                        self.lower_assignment_target_assign(inner, pexpr, out)?;
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(())
            }
            _ => {
                let lhs = self.lower_assignment_target_expr(target)?;
                out.push(JsStmt::Expr(JsExpr::Assign {
                    target: Box::new(lhs),
                    op: None,
                    value: Box::new(value),
                }));
                Ok(())
            }
        }
    }

    fn lower_params(
        &mut self,
        params: &FormalParameters<'_>,
        preamble: &mut Vec<JsStmt>,
        param_props: Option<&mut Vec<JsStmt>>,
    ) -> Result<Vec<String>, String> {
        let mut names = Vec::with_capacity(params.items.len());
        let mut props = param_props;
        for item in &params.items {
            let pname = match &item.pattern {
                BindingPattern::BindingIdentifier(id) => {
                    let n = id.name.to_string();
                    if let Some(init) = &item.initializer {
                        let dexpr = self.lower_expr(init)?;
                        preamble.push(JsStmt::If {
                            cond: JsExpr::Binary {
                                op: BinaryOp::StrictEq,
                                lhs: Box::new(JsExpr::Ident(n.clone())),
                                rhs: Box::new(JsExpr::Undefined),
                            },
                            then_branch: Box::new(JsStmt::Expr(JsExpr::Assign {
                                target: Box::new(JsExpr::Ident(n.clone())),
                                op: None,
                                value: Box::new(dexpr),
                            })),
                            else_branch: None,
                        });
                    }
                    if item.accessibility.is_some() || item.readonly {
                        if let Some(pvec) = props.as_deref_mut() {
                            pvec.push(JsStmt::Expr(JsExpr::Assign {
                                target: Box::new(JsExpr::Member {
                                    object: Box::new(JsExpr::This),
                                    property: n.clone(),
                                    optional: false,
                                }),
                                op: None,
                                value: Box::new(JsExpr::Ident(n.clone())),
                            }));
                        }
                    }
                    n
                }
                pat => {
                    let tmp = self.fresh_tmp("param");
                    let init_expr = if let Some(def) = &item.initializer {
                        let dexpr = self.lower_expr(def)?;
                        JsExpr::Conditional {
                            cond: Box::new(JsExpr::Binary {
                                op: BinaryOp::StrictEq,
                                lhs: Box::new(JsExpr::Ident(tmp.clone())),
                                rhs: Box::new(JsExpr::Undefined),
                            }),
                            then_expr: Box::new(dexpr),
                            else_expr: Box::new(JsExpr::Ident(tmp.clone())),
                        }
                    } else {
                        JsExpr::Ident(tmp.clone())
                    };
                    self.lower_binding_pattern(pat, VarKind::Let, init_expr, preamble)?;
                    tmp
                }
            };
            names.push(pname);
        }
        if let Some(rest) = &params.rest {
            match &rest.rest.argument {
                BindingPattern::BindingIdentifier(id) => {
                    let n = id.name.to_string();
                    preamble.push(JsStmt::If {
                        cond: JsExpr::Binary {
                            op: BinaryOp::StrictEq,
                            lhs: Box::new(JsExpr::Ident(n.clone())),
                            rhs: Box::new(JsExpr::Undefined),
                        },
                        then_branch: Box::new(JsStmt::Expr(JsExpr::Assign {
                            target: Box::new(JsExpr::Ident(n.clone())),
                            op: None,
                            value: Box::new(JsExpr::Array(Vec::new())),
                        })),
                        else_branch: None,
                    });
                    names.push(n);
                }
                pat => {
                    let tmp = self.fresh_tmp("rest");
                    self.lower_binding_pattern(
                        pat,
                        VarKind::Let,
                        JsExpr::Ident(tmp.clone()),
                        preamble,
                    )?;
                    names.push(tmp);
                }
            }
        }
        Ok(names)
    }

    fn lower_fn_params_and_body(
        &mut self,
        f: &Function<'_>,
    ) -> Result<(Vec<String>, Vec<JsStmt>), String> {
        let mut preamble = Vec::new();
        let params = self.lower_params(&f.params, &mut preamble, None)?;
        if let Some(fb) = &f.body {
            preamble.extend(self.lower_stmts(&fb.statements)?);
        }
        Ok((params, preamble))
    }

    fn lower_class_elements(&mut self, elements: &[ClassElement<'_>]) -> Result<Vec<ClassMethod>, String> {
        let mut methods = Vec::new();
        let mut field_inits: Vec<JsStmt> = Vec::new();
        let mut param_props: Vec<JsStmt> = Vec::new();
        let mut ctor_idx: Option<usize> = None;

        for el in elements {
            match el {
                ClassElement::MethodDefinition(md) => {
                    if md.r#type == ast::MethodDefinitionType::TSAbstractMethodDefinition
                        || md.value.body.is_none()
                    {
                        continue;
                    }
                    let name = match self.lower_property_key(&md.key)? {
                        PropKeyLower::Static(s) => s,
                        PropKeyLower::Computed(_) => {
                            if let PropertyKey::StaticIdentifier(id) = &md.key {
                                id.name.to_string()
                            } else {
                                "[computed]".to_string()
                            }
                        }
                    };
                    let kind = match md.kind {
                        MethodDefinitionKind::Constructor => ClassMethodKind::Constructor,
                        MethodDefinitionKind::Method => ClassMethodKind::Method,
                        MethodDefinitionKind::Get => ClassMethodKind::Get,
                        MethodDefinitionKind::Set => ClassMethodKind::Set,
                    };
                    let mut preamble = Vec::new();
                    let params = if kind == ClassMethodKind::Constructor {
                        self.lower_params(&md.value.params, &mut preamble, Some(&mut param_props))?
                    } else {
                        self.lower_params(&md.value.params, &mut preamble, None)?
                    };
                    if let Some(fb) = &md.value.body {
                        preamble.extend(self.lower_stmts(&fb.statements)?);
                    }
                    if kind == ClassMethodKind::Constructor {
                        ctor_idx = Some(methods.len());
                    }
                    methods.push(ClassMethod {
                        name,
                        kind,
                        is_static: md.r#static,
                        params,
                        is_async: md.value.r#async,
                        body: preamble,
                    });
                }
                ClassElement::PropertyDefinition(pd) => {
                    if pd.declare {
                        continue;
                    }
                    if let Some(init) = &pd.value {
                        if let PropKeyLower::Static(k) = self.lower_property_key(&pd.key)? {
                            let val = self.lower_expr(init)?;
                            if !pd.r#static {
                                field_inits.push(JsStmt::Expr(JsExpr::Assign {
                                    target: Box::new(JsExpr::Member {
                                        object: Box::new(JsExpr::This),
                                        property: k,
                                        optional: false,
                                    }),
                                    op: None,
                                    value: Box::new(val),
                                }));
                            }
                        }
                    }
                }
                ClassElement::AccessorProperty(ap) => {
                    if let Some(init) = &ap.value {
                        if let PropKeyLower::Static(k) = self.lower_property_key(&ap.key)? {
                            let val = self.lower_expr(init)?;
                            if !ap.r#static {
                                field_inits.push(JsStmt::Expr(JsExpr::Assign {
                                    target: Box::new(JsExpr::Member {
                                        object: Box::new(JsExpr::This),
                                        property: k,
                                        optional: false,
                                    }),
                                    op: None,
                                    value: Box::new(val),
                                }));
                            }
                        }
                    }
                }
                ClassElement::StaticBlock(sb) => {
                    let stmts = self.lower_stmts(&sb.body)?;
                    methods.push(ClassMethod {
                        name: "__static_block__".to_string(),
                        kind: ClassMethodKind::Method,
                        is_static: true,
                        params: Vec::new(),
                        is_async: false,
                        body: stmts,
                    });
                }
                ClassElement::TSIndexSignature(_) => {}
            }
        }

        if !param_props.is_empty() || !field_inits.is_empty() {
            let mut prefix = param_props;
            prefix.extend(field_inits);
            if let Some(idx) = ctor_idx {
                let existing = std::mem::take(&mut methods[idx].body);
                prefix.extend(existing);
                methods[idx].body = prefix;
            } else {
                methods.push(ClassMethod {
                    name: "constructor".to_string(),
                    kind: ClassMethodKind::Constructor,
                    is_static: false,
                    params: Vec::new(),
                    is_async: false,
                    body: prefix,
                });
            }
        }
        Ok(methods)
    }

    fn lower_property_key(&mut self, key: &PropertyKey<'_>) -> Result<PropKeyLower, String> {
        match key {
            PropertyKey::StaticIdentifier(id) => Ok(PropKeyLower::Static(id.name.to_string())),
            PropertyKey::StaticStringLiteral(s) => Ok(PropKeyLower::Static(s.value.display().to_string())),
            PropertyKey::StaticNumericLiteral(n) => Ok(PropKeyLower::Static(n.raw.as_ref().map(|r| r.to_string()).unwrap_or_else(|| n.value.to_string()))),
            PropertyKey::StaticBigIntLiteral(b) => Ok(PropKeyLower::Static(b.value.to_string())),
            PropertyKey::PrivateIdentifier(p) => Ok(PropKeyLower::Static(format!("#{}", p.name))),
            other => Ok(PropKeyLower::Computed(self.lower_expr(other.to_expression())?)),
        }
    }

    fn lower_args(&mut self, args: &[Argument<'_>]) -> Result<Vec<JsExpr>, String> {
        let mut out = Vec::with_capacity(args.len());
        for a in args {
            match a {
                Argument::SpreadElement(sp) => {
                    out.push(JsExpr::Spread(Box::new(self.lower_expr(&sp.argument)?)));
                }
                other => out.push(self.lower_expr(other.to_expression())?),
            }
        }
        Ok(out)
    }

    fn lower_member(&mut self, mem: &MemberExpression<'_>) -> Result<JsExpr, String> {
        match mem {
            MemberExpression::StaticMemberExpression(s) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&s.object)?),
                property: s.property.name.to_string(),
                optional: s.optional,
            }),
            MemberExpression::ComputedMemberExpression(c) => Ok(JsExpr::Index {
                object: Box::new(self.lower_expr(&c.object)?),
                index: Box::new(self.lower_expr(&c.expression)?),
                optional: c.optional,
            }),
            MemberExpression::PrivateFieldExpression(p) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&p.object)?),
                property: format!("#{}", p.field.name),
                optional: p.optional,
            }),
        }
    }

    fn lower_assignment_target_expr(&mut self, target: &AssignmentTarget<'_>) -> Result<JsExpr, String> {
        match target {
            AssignmentTarget::AssignmentTargetIdentifier(id) => {
                Ok(JsExpr::Ident(id.name.to_string()))
            }
            AssignmentTarget::StaticMemberExpression(s) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&s.object)?),
                property: s.property.name.to_string(),
                optional: false,
            }),
            AssignmentTarget::ComputedMemberExpression(c) => Ok(JsExpr::Index {
                object: Box::new(self.lower_expr(&c.object)?),
                index: Box::new(self.lower_expr(&c.expression)?),
                optional: false,
            }),
            AssignmentTarget::PrivateFieldExpression(p) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&p.object)?),
                property: format!("#{}", p.field.name),
                optional: false,
            }),
            AssignmentTarget::TSAsExpression(e) => self.lower_expr(&e.expression),
            AssignmentTarget::TSSatisfiesExpression(e) => self.lower_expr(&e.expression),
            AssignmentTarget::TSNonNullExpression(e) => self.lower_expr(&e.expression),
            AssignmentTarget::TSTypeAssertion(e) => self.lower_expr(&e.expression),
            AssignmentTarget::ArrayAssignmentTarget(_) | AssignmentTarget::ObjectAssignmentTarget(_) => {
                Err("SyntaxError: destructuring assignment target requires full lowering".to_string())
            }
        }
    }

    fn lower_expr(&mut self, expr: &Expression<'_>) -> Result<JsExpr, String> {
        if self.depth >= MAX_AST_DEPTH {
            return Err("RangeError: Maximum call stack size exceeded".to_string());
        }
        self.depth += 1;
        let res = self.lower_expr_inner(expr);
        self.depth -= 1;
        res
    }

    fn lower_expr_inner(&mut self, expr: &Expression<'_>) -> Result<JsExpr, String> {
        match expr {
            Expression::NullLiteral(_) => Ok(JsExpr::Null),
            Expression::BooleanLiteral(b) => Ok(JsExpr::Bool(b.value)),
            Expression::NumericLiteral(n) => {
                let v = n.value;
                // Preserve -0.0 and out-of-range integers as Float per ES spec!
                if v.is_finite()
                    && v.fract() == 0.0
                    && !(v == 0.0 && v.is_sign_negative())
                    && v >= (i64::MIN as f64)
                    && v < (i64::MAX as f64)
                {
                    Ok(JsExpr::Int(v as i64))
                } else {
                    Ok(JsExpr::Float(v))
                }
            }
            Expression::BigIntLiteral(b) => Ok(JsExpr::BigInt(b.value.to_string())),
            Expression::StringLiteral(s) => Ok(JsExpr::Str(s.value.display().to_string())),
            Expression::RegExpLiteral(re) => Ok(JsExpr::RegExp {
                pattern: re.regex.pattern.text.to_string(),
                flags: re.regex.flags.to_string(),
            }),
            Expression::TemplateLiteral(t) => {
                let parts: Vec<String> = t
                    .quasis
                    .iter()
                    .map(|q| {
                        q.value
                            .cooked
                            .as_ref()
                            .map(|c| c.display().to_string())
                            .unwrap_or_else(|| q.value.raw.to_string())
                    })
                    .collect();
                let mut exprs = Vec::with_capacity(t.expressions.len());
                for e in &t.expressions {
                    exprs.push(self.lower_expr(e)?);
                }
                Ok(JsExpr::Template { parts, exprs })
            }
            Expression::TaggedTemplateExpression(tt) => {
                let tag = self.lower_expr(&tt.tag)?;
                let mut args = Vec::with_capacity(1 + tt.quasi.expressions.len());
                let cooked: Vec<JsExpr> = tt
                    .quasi
                    .quasis
                    .iter()
                    .map(|q| {
                        JsExpr::Str(
                            q.value
                                .cooked
                                .as_ref()
                                .map(|c| c.display().to_string())
                                .unwrap_or_else(|| q.value.raw.to_string()),
                        )
                    })
                    .collect();
                let raw: Vec<JsExpr> = tt
                    .quasi
                    .quasis
                    .iter()
                    .map(|q| JsExpr::Str(q.value.raw.to_string()))
                    .collect();
                let tpl_fn = JsExpr::FnExpr {
                    name: None,
                    params: vec!["__tpl_c".to_string(), "__tpl_r".to_string()],
                    is_async: false,
                    is_arrow: false,
                    body: vec![
                        JsStmt::Expr(JsExpr::Assign {
                            target: Box::new(JsExpr::Member {
                                object: Box::new(JsExpr::Ident("__tpl_c".to_string())),
                                property: "raw".to_string(),
                                optional: false,
                            }),
                            op: None,
                            value: Box::new(JsExpr::Ident("__tpl_r".to_string())),
                        }),
                        JsStmt::Return(Some(JsExpr::Ident("__tpl_c".to_string()))),
                    ],
                };
                args.push(JsExpr::Call {
                    callee: Box::new(tpl_fn),
                    args: vec![JsExpr::Array(cooked), JsExpr::Array(raw)],
                    optional: false,
                });
                for e in &tt.quasi.expressions {
                    args.push(self.lower_expr(e)?);
                }
                Ok(JsExpr::Call {
                    callee: Box::new(tag),
                    args,
                    optional: false,
                })
            }
            Expression::Identifier(id) => Ok(JsExpr::Ident(id.name.to_string())),
            Expression::ThisExpression(_) => Ok(JsExpr::This),
            Expression::Super(_) => Ok(JsExpr::Super),
            Expression::NewTarget(_) => Ok(JsExpr::NewTarget),
            Expression::ImportMeta(_) => Ok(JsExpr::Object(Vec::new())),
            Expression::ArrayExpression(arr) => {
                let mut items = Vec::with_capacity(arr.elements.len());
                for el in &arr.elements {
                    match el {
                        ArrayExpressionElement::SpreadElement(sp) => {
                            items.push(JsExpr::Spread(Box::new(self.lower_expr(&sp.argument)?)));
                        }
                        ArrayExpressionElement::Elision(_) => items.push(JsExpr::Undefined),
                        other => items.push(self.lower_expr(other.to_expression())?),
                    }
                }
                Ok(JsExpr::Array(items))
            }
            Expression::ObjectExpression(obj) => {
                let mut props = Vec::with_capacity(obj.properties.len());
                for p in &obj.properties {
                    match p {
                        ObjectPropertyKind::ObjectProperty(op) => {
                            let val = self.lower_expr(&op.value)?;
                            match self.lower_property_key(&op.key)? {
                                PropKeyLower::Static(key) => {
                                    props.push(ObjProp::Static { key, value: val });
                                }
                                PropKeyLower::Computed(key) => {
                                    props.push(ObjProp::Computed { key, value: val });
                                }
                            }
                        }
                        ObjectPropertyKind::MethodProperty(mp) => {
                            let (params, body) = self.lower_fn_params_and_body(&mp.value)?;
                            let fn_expr = JsExpr::FnExpr {
                                name: None,
                                params,
                                is_async: mp.value.r#async,
                                is_arrow: false,
                                body,
                            };
                            match self.lower_property_key(&mp.key)? {
                                PropKeyLower::Static(key) => match mp.kind {
                                    ObjectMethodKind::Method => {
                                        props.push(ObjProp::Static { key, value: fn_expr });
                                    }
                                    ObjectMethodKind::Get => {
                                        props.push(ObjProp::Getter { key, func: fn_expr });
                                    }
                                    ObjectMethodKind::Set => {
                                        props.push(ObjProp::Setter { key, func: fn_expr });
                                    }
                                },
                                PropKeyLower::Computed(key) => {
                                    props.push(ObjProp::Computed { key, value: fn_expr });
                                }
                            }
                        }
                        ObjectPropertyKind::SpreadProperty(sp) => {
                            props.push(ObjProp::Spread(self.lower_expr(&sp.argument)?));
                        }
                    }
                }
                Ok(JsExpr::Object(props))
            }
            Expression::UnaryExpression(u) => {
                let op = match u.operator {
                    UnaryOperator::UnaryPlus => UnaryOp::Plus,
                    UnaryOperator::UnaryNegation => UnaryOp::Neg,
                    UnaryOperator::LogicalNot => UnaryOp::Not,
                    UnaryOperator::BitwiseNot => UnaryOp::BitNot,
                    UnaryOperator::Typeof => UnaryOp::TypeOf,
                    UnaryOperator::Void => UnaryOp::Void,
                    UnaryOperator::Delete => UnaryOp::Delete,
                };
                Ok(JsExpr::Unary {
                    op,
                    expr: Box::new(self.lower_expr(&u.argument)?),
                })
            }
            Expression::UpdateExpression(u) => {
                let target = match &u.argument {
                    SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                        JsExpr::Ident(id.name.to_string())
                    }
                    SimpleAssignmentTarget::StaticMemberExpression(s) => JsExpr::Member {
                        object: Box::new(self.lower_expr(&s.object)?),
                        property: s.property.name.to_string(),
                        optional: false,
                    },
                    SimpleAssignmentTarget::ComputedMemberExpression(c) => JsExpr::Index {
                        object: Box::new(self.lower_expr(&c.object)?),
                        index: Box::new(self.lower_expr(&c.expression)?),
                        optional: false,
                    },
                    SimpleAssignmentTarget::PrivateFieldExpression(p) => JsExpr::Member {
                        object: Box::new(self.lower_expr(&p.object)?),
                        property: format!("#{}", p.field.name),
                        optional: false,
                    },
                    SimpleAssignmentTarget::TSAsExpression(e) => self.lower_expr(&e.expression)?,
                    SimpleAssignmentTarget::TSSatisfiesExpression(e) => {
                        self.lower_expr(&e.expression)?
                    }
                    SimpleAssignmentTarget::TSNonNullExpression(e) => {
                        self.lower_expr(&e.expression)?
                    }
                    SimpleAssignmentTarget::TSTypeAssertion(e) => self.lower_expr(&e.expression)?,
                };
                Ok(JsExpr::Update {
                    target: Box::new(target),
                    increment: u.operator == UpdateOperator::Increment,
                    prefix: u.prefix,
                })
            }
            Expression::BinaryExpression(b) => {
                let op = match b.operator {
                    BinaryOperator::Addition => BinaryOp::Add,
                    BinaryOperator::Subtraction => BinaryOp::Sub,
                    BinaryOperator::Multiplication => BinaryOp::Mul,
                    BinaryOperator::Division => BinaryOp::Div,
                    BinaryOperator::Remainder => BinaryOp::Mod,
                    BinaryOperator::Exponential => BinaryOp::Pow,
                    BinaryOperator::Equality => BinaryOp::Eq,
                    BinaryOperator::StrictEquality => BinaryOp::StrictEq,
                    BinaryOperator::Inequality => BinaryOp::Neq,
                    BinaryOperator::StrictInequality => BinaryOp::StrictNeq,
                    BinaryOperator::LessThan => BinaryOp::Lt,
                    BinaryOperator::LessEqualThan => BinaryOp::Le,
                    BinaryOperator::GreaterThan => BinaryOp::Gt,
                    BinaryOperator::GreaterEqualThan => BinaryOp::Ge,
                    BinaryOperator::BitwiseAnd => BinaryOp::BitAnd,
                    BinaryOperator::BitwiseOR => BinaryOp::BitOr,
                    BinaryOperator::BitwiseXOR => BinaryOp::BitXor,
                    BinaryOperator::ShiftLeft => BinaryOp::Shl,
                    BinaryOperator::ShiftRight => BinaryOp::Shr,
                    BinaryOperator::ShiftRightZeroFill => BinaryOp::UShr,
                    BinaryOperator::In => BinaryOp::In,
                    BinaryOperator::Instanceof => BinaryOp::InstanceOf,
                };
                Ok(JsExpr::Binary {
                    op,
                    lhs: Box::new(self.lower_expr(&b.left)?),
                    rhs: Box::new(self.lower_expr(&b.right)?),
                })
            }
            Expression::PrivateInExpression(p) => Ok(JsExpr::Binary {
                op: BinaryOp::In,
                lhs: Box::new(JsExpr::Str(format!("#{}", p.left.name))),
                rhs: Box::new(self.lower_expr(&p.right)?),
            }),
            Expression::LogicalExpression(l) => {
                let op = match l.operator {
                    LogicalOperator::And => BinaryOp::And,
                    LogicalOperator::Or => BinaryOp::Or,
                    LogicalOperator::Coalesce => BinaryOp::Nullish,
                };
                Ok(JsExpr::Binary {
                    op,
                    lhs: Box::new(self.lower_expr(&l.left)?),
                    rhs: Box::new(self.lower_expr(&l.right)?),
                })
            }
            Expression::AssignmentExpression(a) => {
                let value = self.lower_expr(&a.right)?;
                if matches!(
                    a.left,
                    AssignmentTarget::ArrayAssignmentTarget(_)
                        | AssignmentTarget::ObjectAssignmentTarget(_)
                ) {
                    let mut stmts = Vec::new();
                    let rtmp = self.fresh_tmp("rhs");
                    stmts.push(JsStmt::VarDecl {
                        kind: VarKind::Const,
                        name: rtmp.clone(),
                        init: Some(value),
                    });
                    self.lower_assignment_target_assign(
                        &a.left,
                        JsExpr::Ident(rtmp.clone()),
                        &mut stmts,
                    )?;
                    stmts.push(JsStmt::Return(Some(JsExpr::Ident(rtmp))));
                    return Ok(JsExpr::Call {
                        callee: Box::new(JsExpr::FnExpr {
                            name: None,
                            params: Vec::new(),
                            is_async: false,
                            is_arrow: false,
                            body: stmts,
                        }),
                        args: Vec::new(),
                        optional: false,
                    });
                }
                let target = self.lower_assignment_target_expr(&a.left)?;
                let op = match a.operator {
                    AssignmentOperator::Assign => None,
                    AssignmentOperator::Addition => Some(BinaryOp::Add),
                    AssignmentOperator::Subtraction => Some(BinaryOp::Sub),
                    AssignmentOperator::Multiplication => Some(BinaryOp::Mul),
                    AssignmentOperator::Division => Some(BinaryOp::Div),
                    AssignmentOperator::Remainder => Some(BinaryOp::Mod),
                    AssignmentOperator::Exponential => Some(BinaryOp::Pow),
                    AssignmentOperator::ShiftLeft => Some(BinaryOp::Shl),
                    AssignmentOperator::ShiftRight => Some(BinaryOp::Shr),
                    AssignmentOperator::ShiftRightZeroFill => Some(BinaryOp::UShr),
                    AssignmentOperator::BitwiseOR => Some(BinaryOp::BitOr),
                    AssignmentOperator::BitwiseXOR => Some(BinaryOp::BitXor),
                    AssignmentOperator::BitwiseAnd => Some(BinaryOp::BitAnd),
                    AssignmentOperator::LogicalOr => Some(BinaryOp::Or),
                    AssignmentOperator::LogicalAnd => Some(BinaryOp::And),
                    AssignmentOperator::LogicalNullish => Some(BinaryOp::Nullish),
                };
                Ok(JsExpr::Assign {
                    target: Box::new(target),
                    op,
                    value: Box::new(value),
                })
            }
            Expression::ConditionalExpression(c) => Ok(JsExpr::Conditional {
                cond: Box::new(self.lower_expr(&c.test)?),
                then_expr: Box::new(self.lower_expr(&c.consequent)?),
                else_expr: Box::new(self.lower_expr(&c.alternate)?),
            }),
            Expression::SequenceExpression(seq) => {
                let mut exprs = Vec::with_capacity(seq.expressions.len());
                for e in &seq.expressions {
                    exprs.push(self.lower_expr(e)?);
                }
                Ok(JsExpr::Sequence(exprs))
            }
            Expression::ParenthesizedExpression(p) => self.lower_expr(&p.expression),
            Expression::CallExpression(c) => Ok(JsExpr::Call {
                callee: Box::new(self.lower_expr(&c.callee)?),
                args: self.lower_args(&c.arguments)?,
                optional: c.optional,
            }),
            Expression::NewExpression(n) => Ok(JsExpr::New {
                callee: Box::new(self.lower_expr(&n.callee)?),
                args: self.lower_args(&n.arguments)?,
            }),
            Expression::ChainExpression(ch) => self.lower_chain_element(&ch.expression),
            Expression::StaticMemberExpression(s) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&s.object)?),
                property: s.property.name.to_string(),
                optional: s.optional,
            }),
            Expression::ComputedMemberExpression(c) => Ok(JsExpr::Index {
                object: Box::new(self.lower_expr(&c.object)?),
                index: Box::new(self.lower_expr(&c.expression)?),
                optional: c.optional,
            }),
            Expression::PrivateFieldExpression(p) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&p.object)?),
                property: format!("#{}", p.field.name),
                optional: p.optional,
            }),
            Expression::FunctionExpression(f) => {
                let name = f.id.as_ref().map(|id| id.name.to_string());
                let (params, body) = self.lower_fn_params_and_body(f)?;
                Ok(JsExpr::FnExpr {
                    name,
                    params,
                    is_async: f.r#async,
                    is_arrow: false,
                    body,
                })
            }
            Expression::ArrowFunctionExpression(a) => {
                let mut preamble = Vec::new();
                let params = self.lower_params(&a.params, &mut preamble, None)?;
                match &a.body {
                    ArrowFunctionBody::FunctionBody(fb) => {
                        preamble.extend(self.lower_stmts(&fb.statements)?);
                    }
                    expr => {
                        preamble.push(JsStmt::Return(Some(self.lower_expr(expr.to_expression())?)));
                    }
                }
                Ok(JsExpr::FnExpr {
                    name: None,
                    params,
                    is_async: a.r#async,
                    is_arrow: true,
                    body: preamble,
                })
            }
            Expression::ClassExpression(c) => {
                let name = c.id.as_ref().map(|id| id.name.to_string());
                let super_class = match c.heritage.as_ref().map(|h| &h.expression) {
                    Some(e) => Some(Box::new(self.lower_expr(e)?)),
                    None => None,
                };
                let methods = self.lower_class_elements(&c.body.body)?;
                Ok(JsExpr::ClassExpr {
                    name,
                    super_class,
                    methods,
                })
            }
            Expression::AwaitExpression(a) => Ok(JsExpr::Await(Box::new(self.lower_expr(&a.argument)?))),
            Expression::YieldExpression(y) => match &y.argument {
                Some(e) => self.lower_expr(e),
                None => Ok(JsExpr::Undefined),
            },
            Expression::ImportExpression(i) => {
                Ok(JsExpr::DynamicImport(Box::new(self.lower_expr(&i.source)?)))
            }
            // TypeScript type assertions erased cleanly at parse time.
            Expression::TSAsExpression(e) => self.lower_expr(&e.expression),
            Expression::TSSatisfiesExpression(e) => self.lower_expr(&e.expression),
            Expression::TSTypeAssertion(e) => self.lower_expr(&e.expression),
            Expression::TSNonNullExpression(e) => self.lower_expr(&e.expression),
            Expression::TSInstantiationExpression(e) => self.lower_expr(&e.expression),
            Expression::JSXElement(_) | Expression::JSXFragment(_) => {
                Err("SyntaxError: JSX syntax is not enabled".to_string())
            }
            Expression::V8IntrinsicExpression(_) => {
                Err("SyntaxError: V8 intrinsic syntax is not supported".to_string())
            }
        }
    }

    fn lower_chain_element(&mut self, el: &ChainElement<'_>) -> Result<JsExpr, String> {
        match el {
            ChainElement::CallExpression(c) => Ok(JsExpr::Call {
                callee: Box::new(self.lower_expr(&c.callee)?),
                args: self.lower_args(&c.arguments)?,
                optional: c.optional,
            }),
            ChainElement::TSNonNullExpression(e) => self.lower_expr(&e.expression),
            ChainElement::StaticMemberExpression(s) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&s.object)?),
                property: s.property.name.to_string(),
                optional: s.optional,
            }),
            ChainElement::ComputedMemberExpression(c) => Ok(JsExpr::Index {
                object: Box::new(self.lower_expr(&c.object)?),
                index: Box::new(self.lower_expr(&c.expression)?),
                optional: c.optional,
            }),
            ChainElement::PrivateFieldExpression(p) => Ok(JsExpr::Member {
                object: Box::new(self.lower_expr(&p.object)?),
                property: format!("#{}", p.field.name),
                optional: p.optional,
            }),
        }
    }
}

enum PropKeyLower {
    Static(String),
    Computed(JsExpr),
}

fn module_export_name(name: &ModuleExportName<'_>) -> String {
    match name {
        ModuleExportName::IdentifierName(id) => id.name.to_string(),
        ModuleExportName::IdentifierReference(id) => id.name.to_string(),
        ModuleExportName::StringLiteral(s) => s.value.display().to_string(),
    }
}

/// Parse JavaScript or TypeScript source code with explicit script/module/TS mode.
pub fn parse_js_with_mode(
    source: &str,
    is_module: bool,
    is_ts: bool,
) -> Result<JsProgram, String> {
    let source_type = if is_ts {
        SourceType::ts()
    } else if is_module {
        SourceType::mjs()
    } else {
        SourceType::script()
    };
    parse_with_source_type(source, source_type, is_ts)
}

/// Parse JavaScript (ES2023+ script or ESM) source code into a [`JsProgram`].
pub fn parse_js(source: &str) -> Result<JsProgram, String> {
    parse_with_source_type(source, SourceType::unambiguous(), false)
}

/// Parse TypeScript source code with parse-time type erasure into a [`JsProgram`].
pub fn parse_ts(source: &str) -> Result<JsProgram, String> {
    parse_with_source_type(source, SourceType::ts(), true)
}

fn parse_with_source_type(
    source: &str,
    source_type: SourceType,
    is_ts: bool,
) -> Result<JsProgram, String> {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type)
        .with_options(ParseOptions {
            parse_regular_expression: true,
            ..ParseOptions::default()
        })
        .parse();
    if ret.fatal_error || !ret.diagnostics.is_empty() {
        let msg = ret
            .diagnostics
            .first()
            .map(|d| d.to_string())
            .unwrap_or_else(|| "parse error".to_string());
        return Err(format!("SyntaxError: {msg}"));
    }
    let has_strict_directive = ret
        .program
        .directives
        .iter()
        .any(|d| d.directive.as_str() == "use strict");
    let is_module = ret.program.source_type.is_module();
    let mut lowerer = Lowerer::new();
    let body = lowerer.lower_stmts(&ret.program.body)?;
    Ok(JsProgram {
        is_typescript: is_ts,
        is_strict: is_module || has_strict_directive,
        is_module,
        body,
    })
}
