#![forbid(unsafe_code)]
//! Direct compiler from Eliscript's 50 IR node kinds into unified [`BytecodeProto`].
//!
//! Aligns 1:1 with `eliscript-ir-node-kinds` (`compiler/eliscript-ir.el:26-42`).

use std::collections::HashMap;
use std::sync::Arc;

use super::bytecode::{BytecodeBuilder, BytecodeProto, Constant, FrontendLang, Op};
use super::imm::ImmKind;

/// All 50 canonical Eliscript IR node kind names.
pub const ELISCRIPT_IR_NODE_KINDS: [&str; 50] = [
    "module-declaration",
    "import-declaration",
    "import-default",
    "import-namespace",
    "import-named",
    "variable-declaration",
    "function-declaration",
    "export-declaration",
    "export-default",
    "expression-statement",
    "parameter-binding",
    "array-binding-pattern",
    "map-binding-pattern",
    "map-binding-entry",
    "binding-name",
    "binding-hole",
    "reference",
    "literal",
    "array-literal",
    "persistent-list-literal",
    "persistent-vector-literal",
    "persistent-map-literal",
    "persistent-set-literal",
    "persistent-queue-literal",
    "quoted-literal",
    "function-expression",
    "await-expression",
    "throw-expression",
    "try-expression",
    "catch-clause",
    "catch-binding",
    "finally-clause",
    "conditional",
    "conditional-sugar",
    "conditional-chain",
    "conditional-clause",
    "sequence",
    "lexical-bindings",
    "lexical-binding",
    "assignment",
    "assignment-pair",
    "loop",
    "binding-loop",
    "recur",
    "short-circuit",
    "intrinsic",
    "object-literal",
    "object-property",
    "property-read",
    "property-write",
];

/// Extended call/interop node kinds present at the tail of `eliscript-ir-node-kinds`.
pub const ELISCRIPT_IR_TAIL_KINDS: [&str; 9] = [
    "method-call",
    "constructor-call",
    "raw-javascript",
    "print",
    "string-concat",
    "invoke",
    "apply-call",
    "call",
    "module-declaration",
];

/// Structured Eliscript IR node exchanged as a native bundle.
#[derive(Clone, Debug, PartialEq)]
pub struct EliIrNode {
    pub kind: String,
    pub value: Option<EliLiteral>,
    pub children: Vec<EliIrNode>,
    pub props: Vec<(String, String)>,
}

/// Literal payloads carried inside [`EliIrNode`].
#[derive(Clone, Debug, PartialEq)]
pub enum EliLiteral {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Symbol(String),
}

impl EliIrNode {
    pub fn new(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            value: None,
            children: Vec::new(),
            props: Vec::new(),
        }
    }

    pub fn with_value(mut self, value: EliLiteral) -> Self {
        self.value = Some(value);
        self
    }

    pub fn with_children(mut self, children: Vec<EliIrNode>) -> Self {
        self.children = children;
        self
    }

    pub fn with_prop(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.props.push((key.into(), val.into()));
        self
    }

    pub fn prop(&self, key: &str) -> Option<&str> {
        self.props
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Return `true` when `kind` is a recognized Eliscript IR node kind.
pub fn is_known_ir_kind(kind: &str) -> bool {
    ELISCRIPT_IR_NODE_KINDS.contains(&kind) || ELISCRIPT_IR_TAIL_KINDS.contains(&kind)
}

/// Parse a minimal canonical S-expression bundle (`(node "kind" ...)`) emitted by
/// `eliscript-native-emitter.el` into [`EliIrNode`] trees.
pub fn parse_ir_sexpr(input: &str) -> Result<Vec<EliIrNode>, String> {
    let tokens = tokenize_sexpr(input)?;
    let mut pos = 0usize;
    let mut nodes = Vec::new();
    while pos < tokens.len() {
        nodes.push(parse_node_sexpr(&tokens, &mut pos)?);
    }
    Ok(nodes)
}

#[derive(Clone, Debug, PartialEq)]
enum SexpTok {
    LParen,
    RParen,
    Str(String),
    Atom(String),
}

fn tokenize_sexpr(input: &str) -> Result<Vec<SexpTok>, String> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b';' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'(' => {
                out.push(SexpTok::LParen);
                i += 1;
            }
            b')' => {
                out.push(SexpTok::RParen);
                i += 1;
            }
            b'"' => {
                i += 1;
                let mut s = String::new();
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        match bytes[i] {
                            b'n' => s.push('\n'),
                            b't' => s.push('\t'),
                            b'r' => s.push('\r'),
                            b'"' => s.push('"'),
                            b'\\' => s.push('\\'),
                            other => s.push(other as char),
                        }
                    } else {
                        let ch = input[i..].chars().next().unwrap();
                        s.push(ch);
                        i += ch.len_utf8();
                        continue;
                    }
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err("unterminated string in Eliscript IR bundle".to_string());
                }
                i += 1;
                out.push(SexpTok::Str(s));
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')' | b'"')
                {
                    i += 1;
                }
                out.push(SexpTok::Atom(input[start..i].to_string()));
            }
        }
    }
    Ok(out)
}

fn parse_node_sexpr(tokens: &[SexpTok], pos: &mut usize) -> Result<EliIrNode, String> {
    match tokens.get(*pos) {
        Some(SexpTok::LParen) => *pos += 1,
        _ => return Err("expected '(' starting IR node".to_string()),
    }
    let kind = match tokens.get(*pos) {
        Some(SexpTok::Str(s)) | Some(SexpTok::Atom(s)) => {
            *pos += 1;
            s.clone()
        }
        _ => return Err("expected IR node kind".to_string()),
    };
    let mut node = EliIrNode::new(kind);
    while *pos < tokens.len() {
        match &tokens[*pos] {
            SexpTok::RParen => {
                *pos += 1;
                return Ok(node);
            }
            SexpTok::Atom(a) if a == ":val" => {
                *pos += 1;
                node.value = Some(match tokens.get(*pos) {
                    Some(SexpTok::Str(s)) => {
                        *pos += 1;
                        EliLiteral::Str(s.clone())
                    }
                    Some(SexpTok::Atom(v)) => {
                        *pos += 1;
                        parse_atom_lit(v)
                    }
                    _ => return Err("expected value after :val".to_string()),
                });
            }
            SexpTok::Atom(a) if a == ":prop" => {
                *pos += 1;
                let k = match tokens.get(*pos) {
                    Some(SexpTok::Str(s)) | Some(SexpTok::Atom(s)) => {
                        *pos += 1;
                        s.clone()
                    }
                    _ => return Err("expected property key after :prop".to_string()),
                };
                let v = match tokens.get(*pos) {
                    Some(SexpTok::Str(s)) | Some(SexpTok::Atom(s)) => {
                        *pos += 1;
                        s.clone()
                    }
                    _ => return Err("expected property value after :prop key".to_string()),
                };
                node.props.push((k, v));
            }
            SexpTok::LParen => {
                node.children.push(parse_node_sexpr(tokens, pos)?);
            }
            SexpTok::Str(s) => {
                let s = s.clone();
                *pos += 1;
                node.value = Some(EliLiteral::Str(s));
            }
            SexpTok::Atom(a) => {
                let a = a.clone();
                *pos += 1;
                if node.value.is_none() {
                    node.value = Some(parse_atom_lit(&a));
                }
            }
        }
    }
    Err("unterminated '(' in IR node".to_string())
}

fn parse_atom_lit(atom: &str) -> EliLiteral {
    match atom {
        "nil" | "null" => EliLiteral::Nil,
        "t" | "true" => EliLiteral::Bool(true),
        "false" => EliLiteral::Bool(false),
        other => {
            if let Ok(i) = other.parse::<i64>() {
                EliLiteral::Int(i)
            } else if let Ok(f) = other.parse::<f64>() {
                EliLiteral::Float(f)
            } else {
                EliLiteral::Symbol(other.to_string())
            }
        }
    }
}

struct CompilerState {
    builder: BytecodeBuilder,
    locals: HashMap<String, u16>,
    loop_targets: Vec<(u32, Vec<u16>)>,
    next_proto_id: u64,
}

impl CompilerState {
    fn new(id: u64, name: &str, params: &[String]) -> Self {
        let mut builder = BytecodeBuilder::new(id, name, FrontendLang::Eliscript, params.len() as u16);
        let mut locals = HashMap::new();
        for (i, p) in params.iter().enumerate() {
            locals.insert(p.clone(), i as u16);
        }
        builder.reserve_reg(params.len() as u16);
        Self {
            builder,
            locals,
            loop_targets: Vec::new(),
            next_proto_id: id.wrapping_mul(1000).wrapping_add(1),
        }
    }

    fn alloc_proto_id(&mut self) -> u64 {
        let id = self.next_proto_id;
        self.next_proto_id = self.next_proto_id.wrapping_add(1);
        id
    }

    fn compile_lit(&mut self, lit: Option<&EliLiteral>) -> u16 {
        let dst = self.builder.alloc_reg();
        let c = match lit {
            None | Some(EliLiteral::Nil) => Constant::Nil,
            Some(EliLiteral::Bool(b)) => Constant::Bool(*b),
            Some(EliLiteral::Int(i)) => Constant::Int(*i),
            Some(EliLiteral::Float(f)) => Constant::Float(*f),
            Some(EliLiteral::Str(s)) => Constant::Str(s.clone()),
            Some(EliLiteral::Symbol(s)) => Constant::Symbol(s.clone()),
        };
        let idx = self.builder.add_const(c);
        self.builder.emit(Op::LoadConst { dst, idx });
        dst
    }

    fn compile_node(&mut self, node: &EliIrNode) -> Result<u16, String> {
        match node.kind.as_str() {
            "module-declaration" | "sequence" => {
                let mut last = self.compile_lit(Some(&EliLiteral::Nil));
                for ch in &node.children {
                    last = self.compile_node(ch)?;
                }
                Ok(last)
            }
            "import-declaration" | "import-default" | "import-namespace" | "import-named" => {
                Ok(self.compile_lit(Some(&EliLiteral::Nil)))
            }
            "export-declaration" | "export-default" => {
                if let Some(ch) = node.children.first() {
                    let v = self.compile_node(ch)?;
                    if let Some(name) = node.prop("name") {
                        let name_idx = self.builder.add_const(Constant::Str(name.to_string()));
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::StoreGlobal { name_idx, src: v, ic });
                    }
                    Ok(v)
                } else {
                    Ok(self.compile_lit(Some(&EliLiteral::Nil)))
                }
            }
            "expression-statement" => {
                if let Some(ch) = node.children.first() {
                    self.compile_node(ch)
                } else {
                    Ok(self.compile_lit(node.value.as_ref()))
                }
            }
            "literal" | "quoted-literal" => Ok(self.compile_lit(node.value.as_ref())),
            "reference" | "binding-name" => {
                let name = match &node.value {
                    Some(EliLiteral::Symbol(s)) | Some(EliLiteral::Str(s)) => s.as_str(),
                    _ => node.prop("name").unwrap_or("_"),
                };
                if let Some(&reg) = self.locals.get(name) {
                    Ok(reg)
                } else {
                    let dst = self.builder.alloc_reg();
                    let name_idx = self.builder.add_const(Constant::Str(name.to_string()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::LoadGlobal { dst, name_idx, ic });
                    Ok(dst)
                }
            }
            "binding-hole" => {
                let dst = self.builder.alloc_reg();
                let idx = self.builder.add_const(Constant::Imm(ImmKind::TheHole, 0));
                self.builder.emit(Op::LoadConst { dst, idx });
                Ok(dst)
            }
            "variable-declaration" | "lexical-binding" => {
                let name = node
                    .prop("name")
                    .or_else(|| match &node.value {
                        Some(EliLiteral::Symbol(s)) | Some(EliLiteral::Str(s)) => Some(s.as_str()),
                        _ => None,
                    })
                    .unwrap_or("_")
                    .to_string();
                let val_reg = if let Some(init) = node.children.last() {
                    self.compile_node(init)?
                } else {
                    self.compile_lit(Some(&EliLiteral::Nil))
                };
                if node.kind == "variable-declaration" {
                    let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::StoreGlobal {
                        name_idx,
                        src: val_reg,
                        ic,
                    });
                }
                self.locals.insert(name, val_reg);
                Ok(val_reg)
            }
            "lexical-bindings" => {
                let mut last = self.compile_lit(Some(&EliLiteral::Nil));
                for ch in &node.children {
                    last = self.compile_node(ch)?;
                }
                Ok(last)
            }
            "function-declaration" | "function-expression" => {
                let fn_name = node
                    .prop("name")
                    .unwrap_or("anon")
                    .to_string();
                let mut params = Vec::new();
                let mut body_nodes = Vec::new();
                for ch in &node.children {
                    if ch.kind == "parameter-binding"
                        || ch.kind == "binding-name"
                        || ch.kind == "array-binding-pattern"
                        || ch.kind == "map-binding-pattern"
                    {
                        let pname = match &ch.value {
                            Some(EliLiteral::Symbol(s)) | Some(EliLiteral::Str(s)) => s.clone(),
                            _ => format!("p{}", params.len()),
                        };
                        params.push(pname);
                    } else {
                        body_nodes.push(ch);
                    }
                }
                let pid = self.alloc_proto_id();
                let mut sub = CompilerState::new(pid, &fn_name, &params);
                let mut ret = sub.compile_lit(Some(&EliLiteral::Nil));
                for bn in body_nodes {
                    ret = sub.compile_node(bn)?;
                }
                sub.builder.emit(Op::Return { src: ret });
                let proto = Arc::new(sub.builder.finish());
                let pidx = self.builder.add_const(Constant::Proto(proto));
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::MakeClosure {
                    dst,
                    proto_idx: pidx,
                    upvalues: Vec::new(),
                });
                if node.kind == "function-declaration" {
                    let name_idx = self.builder.add_const(Constant::Str(fn_name.clone()));
                    let ic = self.builder.alloc_ic();
                    self.builder.emit(Op::StoreGlobal {
                        name_idx,
                        src: dst,
                        ic,
                    });
                    self.locals.insert(fn_name, dst);
                }
                Ok(dst)
            }
            "parameter-binding"
            | "array-binding-pattern"
            | "map-binding-pattern"
            | "map-binding-entry"
            | "catch-binding" => Ok(self.compile_lit(node.value.as_ref())),
            "persistent-vector-literal" | "array-literal" => {
                let mut regs = Vec::with_capacity(node.children.len());
                for ch in &node.children {
                    regs.push(self.compile_node(ch)?);
                }
                let start = self.builder.alloc_regs(regs.len() as u16);
                for (i, r) in regs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: start + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                if node.kind == "array-literal" {
                    self.builder.emit(Op::NewArray {
                        dst,
                        start,
                        count: regs.len() as u16,
                    });
                } else {
                    self.builder.emit(Op::NewPVec {
                        dst,
                        start,
                        count: regs.len() as u16,
                    });
                }
                Ok(dst)
            }
            "persistent-list-literal" => {
                let mut regs = Vec::with_capacity(node.children.len());
                for ch in &node.children {
                    regs.push(self.compile_node(ch)?);
                }
                let start = self.builder.alloc_regs(regs.len() as u16);
                for (i, r) in regs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: start + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::NewPList {
                    dst,
                    start,
                    count: regs.len() as u16,
                });
                Ok(dst)
            }
            "persistent-queue-literal" => {
                let mut regs = Vec::with_capacity(node.children.len());
                for ch in &node.children {
                    regs.push(self.compile_node(ch)?);
                }
                let start = self.builder.alloc_regs(regs.len() as u16);
                for (i, r) in regs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: start + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::NewPQueue {
                    dst,
                    start,
                    count: regs.len() as u16,
                });
                Ok(dst)
            }
            "persistent-map-literal" | "persistent-set-literal" => {
                let pairs = node.children.len() / 2;
                let mut regs = Vec::with_capacity(pairs * 2);
                for ch in node.children.iter().take(pairs * 2) {
                    regs.push(self.compile_node(ch)?);
                }
                let start = self.builder.alloc_regs(regs.len() as u16);
                for (i, r) in regs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: start + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::NewPHamt {
                    dst,
                    start,
                    pair_count: pairs as u16,
                });
                Ok(dst)
            }
            "object-literal" => {
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::NewObject { dst });
                for prop in &node.children {
                    if let Some(key) = prop.prop("key") {
                        let vreg = if let Some(val_node) = prop.children.first() {
                            self.compile_node(val_node)?
                        } else {
                            self.compile_lit(prop.value.as_ref())
                        };
                        let name_idx = self.builder.add_const(Constant::Str(key.to_string()));
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::SetProp {
                            obj: dst,
                            name_idx,
                            val: vreg,
                            ic,
                        });
                    }
                }
                Ok(dst)
            }
            "object-property" => {
                if let Some(ch) = node.children.first() {
                    self.compile_node(ch)
                } else {
                    Ok(self.compile_lit(node.value.as_ref()))
                }
            }
            "property-read" => {
                let obj = if let Some(ch) = node.children.first() {
                    self.compile_node(ch)?
                } else {
                    return Err("property-read missing target".to_string());
                };
                let prop = node.prop("name").unwrap_or("");
                let name_idx = self.builder.add_const(Constant::Str(prop.to_string()));
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::GetProp {
                    dst,
                    obj,
                    name_idx,
                    ic,
                });
                Ok(dst)
            }
            "property-write" => {
                if node.children.len() < 2 {
                    return Err("property-write missing target or value".to_string());
                }
                let obj = self.compile_node(&node.children[0])?;
                let val = self.compile_node(&node.children[1])?;
                let prop = node.prop("name").unwrap_or("");
                let name_idx = self.builder.add_const(Constant::Str(prop.to_string()));
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::SetProp {
                    obj,
                    name_idx,
                    val,
                    ic,
                });
                Ok(val)
            }
            "conditional" | "conditional-sugar" | "conditional-chain" | "conditional-clause" => {
                let dst = self.builder.alloc_reg();
                if node.children.len() >= 2 {
                    let cond = self.compile_node(&node.children[0])?;
                    let j_false = self.builder.emit(Op::JumpIfFalse { cond, target: 0 });
                    let then_v = self.compile_node(&node.children[1])?;
                    self.builder.emit(Op::Move { dst, src: then_v });
                    let j_end = self.builder.emit(Op::Jump { target: 0 });
                    let else_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_false, else_pc);
                    let else_v = if let Some(el) = node.children.get(2) {
                        self.compile_node(el)?
                    } else {
                        self.compile_lit(Some(&EliLiteral::Nil))
                    };
                    self.builder.emit(Op::Move { dst, src: else_v });
                    let end_pc = self.builder.current_pc();
                    self.builder.patch_jump(j_end, end_pc);
                    Ok(dst)
                } else {
                    Ok(self.compile_lit(Some(&EliLiteral::Nil)))
                }
            }
            "loop" | "binding-loop" => {
                let mut loop_regs = Vec::new();
                for ch in &node.children {
                    if ch.kind == "lexical-binding" {
                        let r = self.compile_node(ch)?;
                        loop_regs.push(r);
                    }
                }
                let start_pc = self.builder.current_pc();
                let bic = self.builder.alloc_ic();
                self.builder.emit(Op::LoopHeader { backedge_ic: bic });
                self.loop_targets.push((start_pc, loop_regs));
                let mut last = self.compile_lit(Some(&EliLiteral::Nil));
                for ch in &node.children {
                    if ch.kind != "lexical-binding" {
                        last = self.compile_node(ch)?;
                    }
                }
                self.loop_targets.pop();
                Ok(last)
            }
            "recur" => {
                let mut new_vals = Vec::with_capacity(node.children.len());
                for ch in &node.children {
                    new_vals.push(self.compile_node(ch)?);
                }
                if let Some((start_pc, loop_regs)) = self.loop_targets.last().cloned() {
                    for (dst, src) in loop_regs.iter().zip(new_vals.iter()) {
                        self.builder.emit(Op::Move { dst: *dst, src: *src });
                    }
                    self.builder.emit(Op::Jump { target: start_pc });
                }
                Ok(self.compile_lit(Some(&EliLiteral::Nil)))
            }
            "try-expression" => {
                let err_reg = self.builder.alloc_reg();
                let push_pc = self.builder.emit(Op::PushHandler {
                    catch_pc: 0,
                    err_reg,
                });
                let dst = self.builder.alloc_reg();
                if let Some(body) = node.children.first() {
                    let v = self.compile_node(body)?;
                    self.builder.emit(Op::Move { dst, src: v });
                }
                self.builder.emit(Op::PopHandler);
                let j_end = self.builder.emit(Op::Jump { target: 0 });
                let catch_pc = self.builder.current_pc();
                self.builder.patch_jump(push_pc, catch_pc);
                if let Some(catch_node) = node.children.get(1) {
                    let cv = self.compile_node(catch_node)?;
                    self.builder.emit(Op::Move { dst, src: cv });
                }
                let end_pc = self.builder.current_pc();
                self.builder.patch_jump(j_end, end_pc);
                if let Some(fin) = node.children.get(2) {
                    let _ = self.compile_node(fin)?;
                }
                Ok(dst)
            }
            "catch-clause" | "finally-clause" => {
                let mut last = self.compile_lit(Some(&EliLiteral::Nil));
                for ch in &node.children {
                    last = self.compile_node(ch)?;
                }
                Ok(last)
            }
            "throw-expression" => {
                let src = if let Some(ch) = node.children.first() {
                    self.compile_node(ch)?
                } else {
                    self.compile_lit(node.value.as_ref())
                };
                self.builder.emit(Op::Throw { src });
                Ok(src)
            }
            "await-expression" => {
                let src = if let Some(ch) = node.children.first() {
                    self.compile_node(ch)?
                } else {
                    self.compile_lit(Some(&EliLiteral::Nil))
                };
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::Await { dst, src });
                Ok(dst)
            }
            "print" => {
                let src = if let Some(ch) = node.children.first() {
                    self.compile_node(ch)?
                } else {
                    self.compile_lit(node.value.as_ref())
                };
                self.builder.emit(Op::Print { src });
                Ok(src)
            }
            "string-concat" => {
                let mut regs = Vec::with_capacity(node.children.len());
                for ch in &node.children {
                    regs.push(self.compile_node(ch)?);
                }
                let start = self.builder.alloc_regs(regs.len() as u16);
                for (i, r) in regs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: start + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::Concat {
                    dst,
                    start,
                    count: regs.len() as u16,
                });
                Ok(dst)
            }
            "intrinsic" => {
                let op = node.prop("op").unwrap_or("+");
                let lhs = if let Some(a) = node.children.first() {
                    self.compile_node(a)?
                } else {
                    self.compile_lit(Some(&EliLiteral::Int(0)))
                };
                let rhs = if let Some(b) = node.children.get(1) {
                    self.compile_node(b)?
                } else {
                    self.compile_lit(Some(&EliLiteral::Int(0)))
                };
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                match op {
                    "+" => self.builder.emit(Op::Add { dst, lhs, rhs, ic }),
                    "-" => self.builder.emit(Op::Sub { dst, lhs, rhs, ic }),
                    "*" => self.builder.emit(Op::Mul { dst, lhs, rhs, ic }),
                    "/" => self.builder.emit(Op::Div { dst, lhs, rhs, ic }),
                    "%" => self.builder.emit(Op::Mod { dst, lhs, rhs, ic }),
                    "=" | "===" => self.builder.emit(Op::StrictEq { dst, lhs, rhs }),
                    "==" => self.builder.emit(Op::Eq { dst, lhs, rhs }),
                    "!=" | "!==" => self.builder.emit(Op::StrictNeq { dst, lhs, rhs }),
                    "<" => self.builder.emit(Op::Lt { dst, lhs, rhs }),
                    "<=" => self.builder.emit(Op::Le { dst, lhs, rhs }),
                    ">" => self.builder.emit(Op::Gt { dst, lhs, rhs }),
                    ">=" => self.builder.emit(Op::Ge { dst, lhs, rhs }),
                    _ => self.builder.emit(Op::Add { dst, lhs, rhs, ic }),
                };
                Ok(dst)
            }
            "short-circuit" => {
                let op = node.prop("op").unwrap_or("and");
                if node.children.len() < 2 {
                    return Ok(self.compile_lit(Some(&EliLiteral::Nil)));
                }
                let dst = self.builder.alloc_reg();
                let lhs = self.compile_node(&node.children[0])?;
                self.builder.emit(Op::Move { dst, src: lhs });
                let jpc = if op == "or" {
                    self.builder.emit(Op::JumpIfTrue { cond: dst, target: 0 })
                } else {
                    self.builder.emit(Op::JumpIfFalse { cond: dst, target: 0 })
                };
                let rhs = self.compile_node(&node.children[1])?;
                self.builder.emit(Op::Move { dst, src: rhs });
                let end = self.builder.current_pc();
                self.builder.patch_jump(jpc, end);
                Ok(dst)
            }
            "assignment" | "assignment-pair" => {
                if node.children.len() >= 2 {
                    let val = self.compile_node(&node.children[1])?;
                    if let Some(EliLiteral::Symbol(name)) = &node.children[0].value {
                        if let Some(&reg) = self.locals.get(name) {
                            self.builder.emit(Op::Move { dst: reg, src: val });
                        } else {
                            let name_idx = self.builder.add_const(Constant::Str(name.clone()));
                            let ic = self.builder.alloc_ic();
                            self.builder.emit(Op::StoreGlobal {
                                name_idx,
                                src: val,
                                ic,
                            });
                        }
                    }
                    Ok(val)
                } else {
                    Ok(self.compile_lit(Some(&EliLiteral::Nil)))
                }
            }
            "call" | "invoke" => {
                if node.children.is_empty() {
                    return Ok(self.compile_lit(Some(&EliLiteral::Nil)));
                }
                let callee = self.compile_node(&node.children[0])?;
                let argc = (node.children.len() - 1) as u16;
                let mut arg_regs = Vec::with_capacity(argc as usize);
                for ch in &node.children[1..] {
                    arg_regs.push(self.compile_node(ch)?);
                }
                let arg_base = self.builder.alloc_regs(argc);
                for (i, r) in arg_regs.iter().enumerate() {
                    self.builder.emit(Op::Move {
                        dst: arg_base + i as u16,
                        src: *r,
                    });
                }
                let dst = self.builder.alloc_reg();
                let ic = self.builder.alloc_ic();
                self.builder.emit(Op::Call {
                    dst,
                    callee,
                    arg_base,
                    argc,
                    ic,
                });
                Ok(dst)
            }
            "apply-call" => {
                if node.children.len() < 2 {
                    return Ok(self.compile_lit(Some(&EliLiteral::Nil)));
                }
                let callee = self.compile_node(&node.children[0])?;
                let args_vec = self.compile_node(&node.children[1])?;
                let dst = self.builder.alloc_reg();
                self.builder.emit(Op::Apply {
                    dst,
                    callee,
                    args_vec,
                });
                Ok(dst)
            }
            "method-call" => {
                if node.children.is_empty() {
                    return Ok(self.compile_lit(Some(&EliLiteral::Nil)));
                }
                let recv = self.compile_node(&node.children[0])?;
                let name = node.prop("name").unwrap_or("");
                let name_idx = self.builder.add_const(Constant::Str(name.to_string()));
                let argc = (node.children.len() - 1) as u16;
                let mut arg_regs = Vec::with_capacity(argc as usize);
                for ch in &node.children[1..] {
                    arg_regs.push(self.compile_node(ch)?);
                }
                let arg_base = self.builder.alloc_regs(argc);
                for (i, r) in arg_regs.iter().enumerate() {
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
                    argc,
                    ic,
                });
                Ok(dst)
            }
            "constructor-call" => {
                if node.children.is_empty() {
                    return Ok(self.compile_lit(Some(&EliLiteral::Nil)));
                }
                let ctor = self.compile_node(&node.children[0])?;
                let argc = (node.children.len() - 1) as u16;
                let mut arg_regs = Vec::with_capacity(argc as usize);
                for ch in &node.children[1..] {
                    arg_regs.push(self.compile_node(ch)?);
                }
                let arg_base = self.builder.alloc_regs(argc);
                for (i, r) in arg_regs.iter().enumerate() {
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
                    argc,
                    ic,
                });
                Ok(dst)
            }
            "raw-javascript" => {
                if let Some(EliLiteral::Str(src)) = node.value.as_ref() {
                    #[cfg(feature = "poly_js")]
                    {
                        let inner_id = self.alloc_proto_id();
                        let inner = super::js_compile::compile_js_source(
                            inner_id,
                            "<eli-raw-js>",
                            src,
                        )
                        .map_err(|e| format!("raw-javascript compile error: {e}"))?;
                        let proto_idx = self.builder.add_const(Constant::Proto(Arc::new(inner)));
                        let callee = self.builder.alloc_reg();
                        self.builder.emit(Op::MakeClosure {
                            dst: callee,
                            proto_idx,
                            upvalues: Vec::new(),
                        });
                        let dst = self.builder.alloc_reg();
                        let ic = self.builder.alloc_ic();
                        self.builder.emit(Op::Call {
                            dst,
                            callee,
                            arg_base: 0,
                            argc: 0,
                            ic,
                        });
                        return Ok(dst);
                    }
                    #[cfg(not(feature = "poly_js"))]
                    {
                        return Ok(self.compile_lit(Some(&EliLiteral::Str(src.clone()))));
                    }
                }
                Ok(self.compile_lit(node.value.as_ref()))
            }
            unknown => Err(format!("unknown Eliscript IR node kind: {unknown}")),
        }
    }
}

/// Compile a sequence of top-level [`EliIrNode`] items into a [`BytecodeProto`].
pub fn compile_eli_ir(id: u64, name: &str, nodes: &[EliIrNode]) -> Result<BytecodeProto, String> {
    let mut state = CompilerState::new(id, name, &[]);
    let mut last = state.compile_lit(Some(&EliLiteral::Nil));
    for node in nodes {
        last = state.compile_node(node)?;
    }
    state.builder.emit(Op::Return { src: last });
    Ok(state.builder.finish())
}

/// Parse an S-expression IR bundle emitted by `eliscript-native-emitter.el` and compile it.
pub fn compile_eli_sexpr(id: u64, name: &str, sexpr: &str) -> Result<BytecodeProto, String> {
    let nodes = parse_ir_sexpr(sexpr)?;
    compile_eli_ir(id, name, &nodes)
}
