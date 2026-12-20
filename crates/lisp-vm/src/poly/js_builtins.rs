#![forbid(unsafe_code)]
//! Core ES2023+ built-ins (`Array`, `Object`, `Map`, `Set`, `RegExp`, `ArrayBuffer`,
//! `TypedArray`, `JSON`, `Math`, `Number`, `String`, `Symbol`, `Error`).
//!
//! Pure Rust with zero external crates added to `Cargo.lock`.

use super::imm::ImmKind;
use super::interp::{PolyHeap, PolyValue};
use super::string::PolyString;

/// Element representation backing a `PVEC_JS_ARRAY`.
#[derive(Clone, Debug)]
pub enum JsArrayData {
    DenseSmi(Vec<i64>),
    DenseDouble(Vec<f64>),
    Tagged(Vec<PolyValue>),
}

impl Default for JsArrayData {
    fn default() -> Self {
        Self::DenseSmi(Vec::new())
    }
}

impl JsArrayData {
    pub fn from_values(values: Vec<PolyValue>) -> Self {
        if values.iter().all(|v| matches!(v, PolyValue::Int(_))) {
            let ints = values
                .into_iter()
                .map(|v| match v {
                    PolyValue::Int(n) => n,
                    _ => unreachable!(),
                })
                .collect();
            Self::DenseSmi(ints)
        } else if values
            .iter()
            .all(|v| matches!(v, PolyValue::Int(_) | PolyValue::Float(_)))
        {
            let floats = values.into_iter().map(|v| v.to_f64()).collect();
            Self::DenseDouble(floats)
        } else {
            Self::Tagged(values)
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::DenseSmi(v) => v.len(),
            Self::DenseDouble(v) => v.len(),
            Self::Tagged(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, idx: usize) -> Option<PolyValue> {
        match self {
            Self::DenseSmi(v) => v.get(idx).copied().map(PolyValue::Int),
            Self::DenseDouble(v) => v.get(idx).copied().map(PolyValue::Float),
            Self::Tagged(v) => v.get(idx).cloned(),
        }
    }

    pub fn set(&mut self, idx: usize, val: PolyValue) {
        if idx >= self.len() {
            self.promote_tagged();
            if let Self::Tagged(v) = self {
                v.resize(idx + 1, PolyValue::Imm(ImmKind::TheHole, 0));
                v[idx] = val;
            }
            return;
        }
        match (self, &val) {
            (Self::DenseSmi(v), PolyValue::Int(n)) => v[idx] = *n,
            (Self::DenseDouble(v), PolyValue::Int(_) | PolyValue::Float(_)) => v[idx] = val.to_f64(),
            (s, _) => {
                s.promote_tagged();
                if let Self::Tagged(v) = s {
                    v[idx] = val;
                }
            }
        }
    }

    pub fn push(&mut self, val: PolyValue) {
        match (self, &val) {
            (Self::DenseSmi(v), PolyValue::Int(n)) => v.push(*n),
            (Self::DenseDouble(v), PolyValue::Int(_) | PolyValue::Float(_)) => v.push(val.to_f64()),
            (s, _) => {
                s.promote_tagged();
                if let Self::Tagged(v) = s {
                    v.push(val);
                }
            }
        }
    }

    pub fn pop(&mut self) -> Option<PolyValue> {
        match self {
            Self::DenseSmi(v) => v.pop().map(PolyValue::Int),
            Self::DenseDouble(v) => v.pop().map(PolyValue::Float),
            Self::Tagged(v) => v.pop(),
        }
    }

    pub fn to_vec(&self) -> Vec<PolyValue> {
        match self {
            Self::DenseSmi(v) => v.iter().copied().map(PolyValue::Int).collect(),
            Self::DenseDouble(v) => v.iter().copied().map(PolyValue::Float).collect(),
            Self::Tagged(v) => v.clone(),
        }
    }

    pub fn element_kind(&self) -> &'static str {
        match self {
            Self::DenseSmi(_) => "smi",
            Self::DenseDouble(_) => "double",
            Self::Tagged(_) => "tagged",
        }
    }

    fn promote_tagged(&mut self) {
        let converted = match self {
            Self::Tagged(_) => return,
            Self::DenseSmi(v) => v.iter().copied().map(PolyValue::Int).collect(),
            Self::DenseDouble(v) => v.iter().copied().map(PolyValue::Float).collect(),
        };
        *self = Self::Tagged(converted);
    }
}

/// Element kind for `PVEC_TYPED_ARRAY` views over an `ArrayBuffer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedArrayKind {
    Uint8,
    Int32,
    Float64,
}

impl TypedArrayKind {
    #[inline]
    pub const fn elem_bytes(self) -> usize {
        match self {
            Self::Uint8 => 1,
            Self::Int32 => 4,
            Self::Float64 => 8,
        }
    }
}

/// View over a backing `ArrayBuffer` id inside [`PolyHeap::buffers`].
#[derive(Clone, Debug)]
pub struct TypedArrayData {
    pub buffer_id: u64,
    pub kind: TypedArrayKind,
    pub byte_offset: usize,
    pub length: usize,
}

impl TypedArrayData {
    #[inline]
    pub const fn byte_len(&self) -> usize {
        self.length * self.kind.elem_bytes()
    }
}

pub fn typed_array_get(heap: &PolyHeap, id: u64, idx: usize) -> Option<PolyValue> {
    let ta = heap.typed_arrays.get(&id)?;
    if idx >= ta.length {
        return None;
    }
    let buf = heap.buffers.get(&ta.buffer_id)?;
    let off = ta.byte_offset + idx * ta.kind.elem_bytes();
    match ta.kind {
        TypedArrayKind::Uint8 => buf.get(off).map(|&b| PolyValue::Int(b as i64)),
        TypedArrayKind::Int32 => {
            let slice = buf.get(off..off + 4)?;
            let val = i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
            Some(PolyValue::Int(val as i64))
        }
        TypedArrayKind::Float64 => {
            let slice = buf.get(off..off + 8)?;
            let mut arr = [0u8; 8];
            arr.copy_from_slice(slice);
            Some(PolyValue::Float(f64::from_le_bytes(arr)))
        }
    }
}

pub fn typed_array_set(heap: &mut PolyHeap, id: u64, idx: usize, val: PolyValue) {
    let Some(ta) = heap.typed_arrays.get(&id).cloned() else {
        return;
    };
    if idx >= ta.length {
        return;
    }
    let Some(buf) = heap.buffers.get_mut(&ta.buffer_id) else {
        return;
    };
    let off = ta.byte_offset + idx * ta.kind.elem_bytes();
    match ta.kind {
        TypedArrayKind::Uint8 if off < buf.len() => buf[off] = (val.to_f64() as i64) as u8,
        TypedArrayKind::Int32 if off + 4 <= buf.len() => {
            let bytes = ((val.to_f64() as i64) as i32).to_le_bytes();
            buf[off..off + 4].copy_from_slice(&bytes);
        }
        TypedArrayKind::Float64 if off + 8 <= buf.len() => {
            let bytes = val.to_f64().to_le_bytes();
            buf[off..off + 8].copy_from_slice(&bytes);
        }
        _ => {}
    }
}

/// Pure-Rust backtracking regex matcher supporting ES core anchors, classes, quantifiers,
/// alternation, and `i`/`g`/`m`/`s` flags without adding external regex crates to `lisp-vm`.
#[derive(Clone, Debug)]
pub struct JsRegExp {
    pub pattern: String,
    pub flags: String,
    pub ignore_case: bool,
    pub global: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub last_index: usize,
}

impl JsRegExp {
    pub fn compile(pattern: &str, flags: &str) -> Result<Self, String> {
        // Basic delimiter sanity check for malformed groups/classes.
        let mut parens = 0i32;
        let mut in_class = false;
        let chars: Vec<char> = pattern.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '\\' => i += 1,
                '[' if !in_class => in_class = true,
                ']' if in_class => in_class = false,
                '(' if !in_class => parens += 1,
                ')' if !in_class => {
                    parens -= 1;
                    if parens < 0 {
                        return Err("SyntaxError: unmatched ')' in RegExp".to_string());
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if in_class || parens != 0 {
            return Err("SyntaxError: unterminated group or class in RegExp".to_string());
        }
        Ok(Self {
            pattern: pattern.to_string(),
            flags: flags.to_string(),
            ignore_case: flags.contains('i'),
            global: flags.contains('g'),
            multiline: flags.contains('m'),
            dot_all: flags.contains('s'),
            last_index: 0,
        })
    }

    /// Test whether `text` matches this regular expression.
    pub fn test(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    /// Find the first `(start_char, end_char)` match in `text`.
    pub fn find(&self, text: &str) -> Option<(usize, usize)> {
        let tchars: Vec<char> = text.chars().collect();
        let alts = split_top_level_alts(&self.pattern);
        let start_from = if self.global { self.last_index.min(tchars.len()) } else { 0 };
        for alt in &alts {
            let anchored_start = alt.starts_with('^');
            let body = if anchored_start { &alt[1..] } else { alt.as_str() };
            let anchored_end = body.ends_with('$') && !body.ends_with("\\$");
            let core = if anchored_end {
                &body[..body.len() - 1]
            } else {
                body
            };
            let atoms = parse_atoms(core);
            for s in start_from..=tchars.len() {
                if anchored_start && s != 0 && !(self.multiline && s > 0 && tchars[s - 1] == '\n') {
                    continue;
                }
                if let Some(end) = match_atoms(&atoms, 0, &tchars, s, self) {
                    if !anchored_end
                        || end == tchars.len()
                        || (self.multiline && tchars.get(end) == Some(&'\n'))
                    {
                        return Some((s, end));
                    }
                }
                if anchored_start && !self.multiline {
                    break;
                }
            }
        }
        None
    }
}

#[derive(Clone, Debug)]
enum ReAtom {
    Lit(char),
    Any,
    Digit,
    Word,
    Space,
    Class { neg: bool, chars: Vec<(char, char)> },
}

#[derive(Clone, Debug)]
struct ReToken {
    atom: ReAtom,
    min: usize,
    max: Option<usize>,
}

fn split_top_level_alts(pat: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut in_cls = false;
    let mut esc = false;
    for ch in pat.chars() {
        if esc {
            cur.push(ch);
            esc = false;
            continue;
        }
        match ch {
            '\\' => {
                cur.push(ch);
                esc = true;
            }
            '[' if !in_cls => {
                in_cls = true;
                cur.push(ch);
            }
            ']' if in_cls => {
                in_cls = false;
                cur.push(ch);
            }
            '(' if !in_cls => {
                depth += 1;
                cur.push(ch);
            }
            ')' if !in_cls => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            '|' if !in_cls && depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            other => cur.push(other),
        }
    }
    out.push(cur);
    out
}

fn parse_atoms(core: &str) -> Vec<ReToken> {
    let cs: Vec<char> = core.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let atom = match cs[i] {
            '(' | ')' => {
                i += 1;
                continue;
            }
            '.' => {
                i += 1;
                ReAtom::Any
            }
            '\\' if i + 1 < cs.len() => {
                let next = cs[i + 1];
                i += 2;
                match next {
                    'd' => ReAtom::Digit,
                    'w' => ReAtom::Word,
                    's' => ReAtom::Space,
                    other => ReAtom::Lit(other),
                }
            }
            '[' => {
                i += 1;
                let neg = i < cs.len() && cs[i] == '^';
                if neg {
                    i += 1;
                }
                let mut ranges = Vec::new();
                while i < cs.len() && cs[i] != ']' {
                    let lo = cs[i];
                    if i + 2 < cs.len() && cs[i + 1] == '-' && cs[i + 2] != ']' {
                        ranges.push((lo, cs[i + 2]));
                        i += 3;
                    } else {
                        ranges.push((lo, lo));
                        i += 1;
                    }
                }
                if i < cs.len() && cs[i] == ']' {
                    i += 1;
                }
                ReAtom::Class { neg, chars: ranges }
            }
            ch => {
                i += 1;
                ReAtom::Lit(ch)
            }
        };
        let (min, max) = if i < cs.len() {
            match cs[i] {
                '*' => {
                    i += 1;
                    (0, None)
                }
                '+' => {
                    i += 1;
                    (1, None)
                }
                '?' => {
                    i += 1;
                    (0, Some(1))
                }
                _ => (1, Some(1)),
            }
        } else {
            (1, Some(1))
        };
        out.push(ReToken { atom, min, max });
    }
    out
}

fn atom_matches(atom: &ReAtom, ch: char, re: &JsRegExp) -> bool {
    let eq_ch = |a: char, b: char| {
        if re.ignore_case {
            a.to_ascii_lowercase() == b.to_ascii_lowercase()
        } else {
            a == b
        }
    };
    match atom {
        ReAtom::Lit(target) => eq_ch(ch, *target),
        ReAtom::Any => re.dot_all || ch != '\n',
        ReAtom::Digit => ch.is_ascii_digit(),
        ReAtom::Word => ch.is_ascii_alphanumeric() || ch == '_',
        ReAtom::Space => ch.is_whitespace(),
        ReAtom::Class { neg, chars } => {
            let hit = chars.iter().any(|&(lo, hi)| {
                if re.ignore_case {
                    let lc = ch.to_ascii_lowercase();
                    lc >= lo.to_ascii_lowercase() && lc <= hi.to_ascii_lowercase()
                } else {
                    ch >= lo && ch <= hi
                }
            });
            if *neg { !hit } else { hit }
        }
    }
}

fn match_atoms(
    tokens: &[ReToken],
    ti: usize,
    text: &[char],
    si: usize,
    re: &JsRegExp,
) -> Option<usize> {
    if ti >= tokens.len() {
        return Some(si);
    }
    let tok = &tokens[ti];
    let max_reps = match tok.max {
        Some(m) => m.min(text.len().saturating_sub(si)),
        None => text.len().saturating_sub(si),
    };
    let mut matched = 0usize;
    while matched < max_reps && atom_matches(&tok.atom, text[si + matched], re) {
        matched += 1;
    }
    if matched < tok.min {
        return None;
    }
    for reps in (tok.min..=matched).rev() {
        if let Some(end) = match_atoms(tokens, ti + 1, text, si + reps, re) {
            return Some(end);
        }
    }
    None
}

/// Serialize a [`PolyValue`] into a compact JSON string (`JSON.stringify` subset).
pub fn json_stringify(heap: &PolyHeap, val: &PolyValue) -> String {
    match val {
        PolyValue::Nil | PolyValue::Imm(ImmKind::JsNull | ImmKind::JsUndefined, _) => {
            "null".to_string()
        }
        PolyValue::Bool(b) => b.to_string(),
        PolyValue::Imm(ImmKind::JsTrue, _) => "true".to_string(),
        PolyValue::Imm(ImmKind::JsFalse, _) => "false".to_string(),
        PolyValue::Int(n) => n.to_string(),
        PolyValue::Float(f) => {
            if f.is_finite() {
                f.to_string()
            } else {
                "null".to_string()
            }
        }
        PolyValue::Str(s) => {
            let text = s.to_owned_string();
            let mut out = String::with_capacity(text.len() + 2);
            out.push('"');
            for ch in text.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        PolyValue::Array(id) => {
            let items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
            let parts: Vec<String> = items.iter().map(|v| json_stringify(heap, v)).collect();
            format!("[{}]", parts.join(","))
        }
        PolyValue::PVec(v) => {
            let parts: Vec<String> = v.to_vec().iter().map(|x| json_stringify(heap, x)).collect();
            format!("[{}]", parts.join(","))
        }
        PolyValue::Object(id) => {
            if let Some(obj) = heap.objects.get(id) {
                let keys = obj.own_keys(&heap.shapes);
                let mut pairs = Vec::with_capacity(keys.len());
                for k in keys {
                    if let Some(v) = obj.get(&heap.shapes, &k) {
                        pairs.push(format!("\"{k}\":{}", json_stringify(heap, v)));
                    }
                }
                format!("{{{}}}", pairs.join(","))
            } else {
                "{}".to_string()
            }
        }
        _ => "null".to_string(),
    }
}

/// Dispatch a built-in global function call.
pub fn call_builtin(heap: &mut PolyHeap, name: &str, args: &[PolyValue]) -> Result<PolyValue, String> {
    match name {
        "console.log" | "print" => {
            let line = args
                .iter()
                .map(|a| a.to_display_string())
                .collect::<Vec<_>>()
                .join(" ");
            heap.output.push(line);
            Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
        }
        "Math.abs" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |a| a.to_f64().abs()))),
        "Math.floor" => Ok(PolyValue::Int(
            args.first().map_or(0, |a| a.to_f64().floor() as i64),
        )),
        "Math.ceil" => Ok(PolyValue::Int(
            args.first().map_or(0, |a| a.to_f64().ceil() as i64),
        )),
        "Math.sqrt" => Ok(PolyValue::Float(
            args.first().map_or(f64::NAN, |a| a.to_f64().sqrt()),
        )),
        "Math.max" => {
            let m = args
                .iter()
                .map(|a| a.to_f64())
                .fold(f64::NEG_INFINITY, f64::max);
            Ok(PolyValue::Float(m))
        }
        "Math.min" => {
            let m = args
                .iter()
                .map(|a| a.to_f64())
                .fold(f64::INFINITY, f64::min);
            Ok(PolyValue::Float(m))
        }
        "JSON.stringify" => {
            let v = args.first().cloned().unwrap_or(PolyValue::Nil);
            Ok(PolyValue::Str(PolyString::flat(json_stringify(heap, &v))))
        }
        "Object.keys" => {
            let keys = match args.first() {
                Some(PolyValue::Object(id)) => heap
                    .objects
                    .get(id)
                    .map(|o| o.own_keys(&heap.shapes))
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            let vals = keys
                .into_iter()
                .map(|k| PolyValue::Str(PolyString::flat(k)))
                .collect();
            Ok(PolyValue::Array(heap.alloc_array(vals)))
        }
        "Object.freeze" => {
            if let Some(PolyValue::Object(id)) = args.first() {
                if let Some(obj) = heap.objects.get_mut(id) {
                    obj.frozen = true;
                    obj.extensible = false;
                    obj.shape_id = heap.shapes.derive_frozen(obj.shape_id);
                }
                return Ok(PolyValue::Object(*id));
            }
            Ok(args.first().cloned().unwrap_or(PolyValue::Nil))
        }
        "Array.isArray" => Ok(PolyValue::Bool(matches!(
            args.first(),
            Some(PolyValue::Array(_))
        ))),
        "Number.isInteger" => Ok(PolyValue::Bool(match args.first() {
            Some(PolyValue::Int(_)) => true,
            Some(PolyValue::Float(f)) => f.is_finite() && f.fract() == 0.0,
            _ => false,
        })),
        "Number" => {
            let f = args.first().map_or(0.0, |v| v.to_f64());
            if f.is_finite() && f.fract() == 0.0 && f.abs() < 9e15 {
                Ok(PolyValue::Int(f as i64))
            } else {
                Ok(PolyValue::Float(f))
            }
        }
        "String" => {
            let s = args.first().map_or_else(String::new, |v| v.to_display_string());
            Ok(PolyValue::Str(PolyString::flat(s)))
        }
        "Boolean" => Ok(PolyValue::Bool(
            args.first().is_some_and(|v| v.is_truthy()),
        )),
        "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError" => {
            let msg = args
                .first()
                .map_or_else(String::new, |v| v.to_display_string());
            let id = heap.alloc_object(None);
            let _ = heap.set_prop(&PolyValue::Object(id), "name", PolyValue::Str(PolyString::flat(name)));
            let _ = heap.set_prop(&PolyValue::Object(id), "message", PolyValue::Str(PolyString::flat(msg)));
            Ok(PolyValue::Object(id))
        }
        other => Err(format!("ReferenceError: unknown builtin `{other}`")),
    }
}

/// Construct a built-in object via `new`.
pub fn construct_builtin(
    heap: &mut PolyHeap,
    name: &str,
    args: &[PolyValue],
) -> Result<PolyValue, String> {
    match name {
        "Array" => Ok(PolyValue::Array(heap.alloc_array(args.to_vec()))),
        "Object" => Ok(PolyValue::Object(heap.alloc_object(None))),
        "ArrayBuffer" => {
            let len = args.first().map_or(0, |v| v.to_f64().max(0.0) as usize);
            Ok(PolyValue::ArrayBuffer(heap.alloc_buffer(len)))
        }
        "Uint8Array" | "Int32Array" | "Float64Array" => {
            let kind = match name {
                "Uint8Array" => TypedArrayKind::Uint8,
                "Int32Array" => TypedArrayKind::Int32,
                _ => TypedArrayKind::Float64,
            };
            let (buffer_id, byte_offset, length) = match args.first() {
                Some(PolyValue::ArrayBuffer(bid)) => {
                    let blen = heap.buffers.get(bid).map_or(0, |b| b.len());
                    let off = args.get(1).map_or(0, |v| v.to_f64().max(0.0) as usize);
                    let len = args
                        .get(2)
                        .map_or_else(|| blen.saturating_sub(off) / kind.elem_bytes(), |v| {
                            v.to_f64().max(0.0) as usize
                        });
                    (*bid, off, len)
                }
                _ => {
                    let len = args.first().map_or(0, |v| v.to_f64().max(0.0) as usize);
                    let bid = heap.alloc_buffer(len * kind.elem_bytes());
                    (bid, 0, len)
                }
            };
            let id = heap.alloc_id();
            heap.typed_arrays.insert(
                id,
                TypedArrayData {
                    buffer_id,
                    kind,
                    byte_offset,
                    length,
                },
            );
            Ok(PolyValue::TypedArray(id))
        }
        "RegExp" => {
            let pat = args.first().map_or("", |v| match v {
                PolyValue::Str(s) => s.as_flat_str().unwrap_or(""),
                _ => "",
            });
            let flags = args.get(1).map_or("", |v| match v {
                PolyValue::Str(s) => s.as_flat_str().unwrap_or(""),
                _ => "",
            });
            Ok(PolyValue::RegExp(heap.alloc_regexp(pat, flags)?))
        }
        other => call_builtin(heap, other, args),
    }
}

/// Dispatch a method call on a receiver value.
pub fn call_method(
    heap: &mut PolyHeap,
    receiver: &PolyValue,
    method: &str,
    args: &[PolyValue],
) -> Result<PolyValue, String> {
    match receiver {
        PolyValue::Array(id) => match method {
            "push" => {
                let arr = heap
                    .arrays
                    .get_mut(id)
                    .ok_or_else(|| "invalid array handle".to_string())?;
                for a in args {
                    arr.push(a.clone());
                }
                Ok(PolyValue::Int(arr.len() as i64))
            }
            "pop" => Ok(heap
                .arrays
                .get_mut(id)
                .and_then(|a| a.pop())
                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0))),
            "join" => {
                let sep = args
                    .first()
                    .map_or_else(|| ",".to_string(), |v| v.to_display_string());
                let items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let joined = items
                    .iter()
                    .map(|v| v.to_display_string())
                    .collect::<Vec<_>>()
                    .join(&sep);
                Ok(PolyValue::Str(PolyString::flat(joined)))
            }
            "includes" => {
                let needle = args.first().cloned().unwrap_or(PolyValue::Nil);
                let hit = heap
                    .arrays
                    .get(id)
                    .is_some_and(|a| a.to_vec().iter().any(|x| x.strict_eq(&needle)));
                Ok(PolyValue::Bool(hit))
            }
            other => Err(format!("TypeError: Array.prototype.{other} is not a function")),
        },
        PolyValue::Str(s) => {
            let text = s.to_owned_string();
            match method {
                "toUpperCase" => Ok(PolyValue::Str(PolyString::flat(text.to_uppercase()))),
                "toLowerCase" => Ok(PolyValue::Str(PolyString::flat(text.to_lowercase()))),
                "trim" => Ok(PolyValue::Str(PolyString::flat(text.trim()))),
                "includes" => {
                    let sub = args.first().map_or_else(String::new, |v| v.to_display_string());
                    Ok(PolyValue::Bool(text.contains(&sub)))
                }
                "startsWith" => {
                    let sub = args.first().map_or_else(String::new, |v| v.to_display_string());
                    Ok(PolyValue::Bool(text.starts_with(&sub)))
                }
                "endsWith" => {
                    let sub = args.first().map_or_else(String::new, |v| v.to_display_string());
                    Ok(PolyValue::Bool(text.ends_with(&sub)))
                }
                "slice" => {
                    let chars: Vec<char> = text.chars().collect();
                    let len = chars.len() as i64;
                    let norm = |idx: i64| {
                        if idx < 0 {
                            (len + idx).max(0) as usize
                        } else {
                            idx.min(len) as usize
                        }
                    };
                    let start = norm(args.first().map_or(0, |v| v.to_f64() as i64));
                    let end = norm(args.get(1).map_or(len, |v| v.to_f64() as i64));
                    let slice: String = if start < end {
                        chars[start..end].iter().collect()
                    } else {
                        String::new()
                    };
                    Ok(PolyValue::Str(PolyString::flat(slice)))
                }
                "split" => {
                    let sep = args.first().map_or_else(String::new, |v| v.to_display_string());
                    let parts: Vec<PolyValue> = if sep.is_empty() {
                        text.chars()
                            .map(|c| PolyValue::Str(PolyString::flat(c.to_string())))
                            .collect()
                    } else {
                        text.split(&sep)
                            .map(|p| PolyValue::Str(PolyString::flat(p)))
                            .collect()
                    };
                    Ok(PolyValue::Array(heap.alloc_array(parts)))
                }
                other => Err(format!("TypeError: String.prototype.{other} is not a function")),
            }
        }
        PolyValue::RegExp(id) => match method {
            "test" => {
                let text = args.first().map_or_else(String::new, |v| v.to_display_string());
                let matched = heap.regexps.get(id).is_some_and(|re| re.test(&text));
                Ok(PolyValue::Bool(matched))
            }
            "exec" => {
                let text = args.first().map_or_else(String::new, |v| v.to_display_string());
                let hit = heap.regexps.get(id).and_then(|re| re.find(&text));
                if let Some((s, e)) = hit {
                    let chars: Vec<char> = text.chars().collect();
                    let sub: String = chars[s..e].iter().collect();
                    Ok(PolyValue::Array(
                        heap.alloc_array(vec![PolyValue::Str(PolyString::flat(sub))]),
                    ))
                } else {
                    Ok(PolyValue::Imm(ImmKind::JsNull, 0))
                }
            }
            other => Err(format!("TypeError: RegExp.prototype.{other} is not a function")),
        },
        _ => call_builtin(heap, method, args),
    }
}
