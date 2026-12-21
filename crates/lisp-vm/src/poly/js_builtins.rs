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
        if idx >= 1_000_000 {
            return;
        }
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
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl TypedArrayKind {
    #[inline]
    pub const fn elem_bytes(self) -> usize {
        match self {
            Self::Int8 | Self::Uint8 | Self::Uint8Clamped => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    pub fn from_ctor_name(name: &str) -> Option<Self> {
        match name {
            "Int8Array" => Some(Self::Int8),
            "Uint8Array" => Some(Self::Uint8),
            "Uint8ClampedArray" => Some(Self::Uint8Clamped),
            "Int16Array" => Some(Self::Int16),
            "Uint16Array" => Some(Self::Uint16),
            "Int32Array" => Some(Self::Int32),
            "Uint32Array" => Some(Self::Uint32),
            "Float32Array" => Some(Self::Float32),
            "Float64Array" => Some(Self::Float64),
            "BigInt64Array" => Some(Self::BigInt64),
            "BigUint64Array" => Some(Self::BigUint64),
            _ => None,
        }
    }

    pub const fn tag_name(self) -> &'static str {
        match self {
            Self::Int8 => "Int8Array",
            Self::Uint8 => "Uint8Array",
            Self::Uint8Clamped => "Uint8ClampedArray",
            Self::Int16 => "Int16Array",
            Self::Uint16 => "Uint16Array",
            Self::Int32 => "Int32Array",
            Self::Uint32 => "Uint32Array",
            Self::Float32 => "Float32Array",
            Self::Float64 => "Float64Array",
            Self::BigInt64 => "BigInt64Array",
            Self::BigUint64 => "BigUint64Array",
        }
    }
}

/// View over a backing `ArrayBuffer` for `DataView`.
#[derive(Clone, Debug)]
pub struct DataViewData {
    pub buffer_id: u64,
    pub byte_offset: usize,
    pub byte_length: usize,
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
        TypedArrayKind::Int8 => buf.get(off).map(|&b| PolyValue::Int((b as i8) as i64)),
        TypedArrayKind::Uint8 | TypedArrayKind::Uint8Clamped => {
            buf.get(off).map(|&b| PolyValue::Int(b as i64))
        }
        TypedArrayKind::Int16 => {
            let s = buf.get(off..off + 2)?;
            Some(PolyValue::Int(i16::from_le_bytes([s[0], s[1]]) as i64))
        }
        TypedArrayKind::Uint16 => {
            let s = buf.get(off..off + 2)?;
            Some(PolyValue::Int(u16::from_le_bytes([s[0], s[1]]) as i64))
        }
        TypedArrayKind::Int32 => {
            let s = buf.get(off..off + 4)?;
            Some(PolyValue::Int(i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as i64))
        }
        TypedArrayKind::Uint32 => {
            let s = buf.get(off..off + 4)?;
            Some(PolyValue::Int(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as i64))
        }
        TypedArrayKind::Float32 => {
            let s = buf.get(off..off + 4)?;
            Some(PolyValue::Float(f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64))
        }
        TypedArrayKind::Float64 => {
            let s = buf.get(off..off + 8)?;
            let mut arr = [0u8; 8];
            arr.copy_from_slice(s);
            Some(PolyValue::Float(f64::from_le_bytes(arr)))
        }
        TypedArrayKind::BigInt64 => {
            let s = buf.get(off..off + 8)?;
            let mut arr = [0u8; 8];
            arr.copy_from_slice(s);
            Some(PolyValue::Int(i64::from_le_bytes(arr)))
        }
        TypedArrayKind::BigUint64 => {
            let s = buf.get(off..off + 8)?;
            let mut arr = [0u8; 8];
            arr.copy_from_slice(s);
            Some(PolyValue::Int(u64::from_le_bytes(arr) as i64))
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
    let f = val.to_f64();
    match ta.kind {
        TypedArrayKind::Int8 if off < buf.len() => buf[off] = (f as i64 as i8) as u8,
        TypedArrayKind::Uint8 if off < buf.len() => buf[off] = (f as i64) as u8,
        TypedArrayKind::Uint8Clamped if off < buf.len() => {
            buf[off] = if f.is_nan() || f <= 0.0 {
                0
            } else if f >= 255.0 {
                255
            } else {
                f.round() as u8
            };
        }
        TypedArrayKind::Int16 if off + 2 <= buf.len() => {
            buf[off..off + 2].copy_from_slice(&(f as i64 as i16).to_le_bytes());
        }
        TypedArrayKind::Uint16 if off + 2 <= buf.len() => {
            buf[off..off + 2].copy_from_slice(&(f as i64 as u16).to_le_bytes());
        }
        TypedArrayKind::Int32 if off + 4 <= buf.len() => {
            buf[off..off + 4].copy_from_slice(&(f as i64 as i32).to_le_bytes());
        }
        TypedArrayKind::Uint32 if off + 4 <= buf.len() => {
            buf[off..off + 4].copy_from_slice(&(f as i64 as u32).to_le_bytes());
        }
        TypedArrayKind::Float32 if off + 4 <= buf.len() => {
            buf[off..off + 4].copy_from_slice(&(f as f32).to_le_bytes());
        }
        TypedArrayKind::Float64 if off + 8 <= buf.len() => {
            buf[off..off + 8].copy_from_slice(&f.to_le_bytes());
        }
        TypedArrayKind::BigInt64 if off + 8 <= buf.len() => {
            buf[off..off + 8].copy_from_slice(&(f as i64).to_le_bytes());
        }
        TypedArrayKind::BigUint64 if off + 8 <= buf.len() => {
            buf[off..off + 8].copy_from_slice(&(f as i64 as u64).to_le_bytes());
        }
        _ => {}
    }
}

/// Full pure-Rust ES RegExp engine supporting character classes, `\d\D\w\W\s\S`,
/// anchors `^ $ \b \B`, greedy/lazy quantifiers `* + ? {m} {m,} {m,n}`, capturing
/// groups `(...)`, non-capturing `(?:...)`, named groups `(?<name>...)`,
/// backreferences `\1`, alternation `|`, lookaheads `(?=...)`/`(?!...)`, and flags
/// `g`/`i`/`m`/`s`/`u`/`y`.
#[derive(Clone, Debug)]
pub struct JsRegExp {
    pub pattern: String,
    pub flags: String,
    pub ignore_case: bool,
    pub global: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub sticky: bool,
    pub last_index: usize,
    ast: ReNode,
    group_names: Vec<Option<String>>,
    num_groups: usize,
}

/// Match result produced by [`JsRegExp::exec_full`].
#[derive(Clone, Debug)]
pub struct ReMatch {
    pub start: usize,
    pub end: usize,
    pub captures: Vec<Option<String>>,
    pub named: Vec<(String, Option<String>)>,
}

#[derive(Clone, Debug)]
enum ReNode {
    Seq(Vec<ReNode>),
    Alt(Vec<ReNode>),
    Atom(ReAtom),
    Repeat {
        inner: Box<ReNode>,
        min: usize,
        max: Option<usize>,
        lazy: bool,
    },
    Group {
        index: usize,
        inner: Box<ReNode>,
    },
    BackRef(usize),
    AnchorStart,
    AnchorEnd,
    WordBoundary(bool),
    Lookahead {
        positive: bool,
        inner: Box<ReNode>,
    },
}

#[derive(Clone, Debug)]
enum ReAtom {
    Lit(char),
    Any,
    Digit(bool),
    Word(bool),
    Space(bool),
    Class { neg: bool, ranges: Vec<(char, char)>, shorthands: Vec<u8> },
}

struct ReParser {
    chars: Vec<char>,
    pos: usize,
    group_names: Vec<Option<String>>,
}

impl ReParser {
    fn new(pattern: &str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            group_names: Vec::new(),
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alt(&mut self) -> Result<ReNode, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().unwrap())
        } else {
            Ok(ReNode::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<ReNode, String> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == '|' || ch == ')' {
                break;
            }
            let base = self.parse_primary()?;
            let node = self.parse_quantifier(base)?;
            items.push(node);
        }
        Ok(ReNode::Seq(items))
    }

    fn parse_primary(&mut self) -> Result<ReNode, String> {
        let ch = self.next().ok_or_else(|| "SyntaxError: unexpected end of RegExp".to_string())?;
        match ch {
            '^' => Ok(ReNode::AnchorStart),
            '$' => Ok(ReNode::AnchorEnd),
            '.' => Ok(ReNode::Atom(ReAtom::Any)),
            '\\' => self.parse_escape(),
            '[' => self.parse_class(),
            '(' => self.parse_group(),
            ')' => Err("SyntaxError: unmatched ')' in RegExp".to_string()),
            '*' | '+' | '?' => Err("SyntaxError: Nothing to repeat".to_string()),
            other => Ok(ReNode::Atom(ReAtom::Lit(other))),
        }
    }

    fn parse_escape(&mut self) -> Result<ReNode, String> {
        let esc = self.next().ok_or_else(|| "SyntaxError: trailing backslash in RegExp".to_string())?;
        match esc {
            'd' => Ok(ReNode::Atom(ReAtom::Digit(false))),
            'D' => Ok(ReNode::Atom(ReAtom::Digit(true))),
            'w' => Ok(ReNode::Atom(ReAtom::Word(false))),
            'W' => Ok(ReNode::Atom(ReAtom::Word(true))),
            's' => Ok(ReNode::Atom(ReAtom::Space(false))),
            'S' => Ok(ReNode::Atom(ReAtom::Space(true))),
            'b' => Ok(ReNode::WordBoundary(false)),
            'B' => Ok(ReNode::WordBoundary(true)),
            'n' => Ok(ReNode::Atom(ReAtom::Lit('\n'))),
            'r' => Ok(ReNode::Atom(ReAtom::Lit('\r'))),
            't' => Ok(ReNode::Atom(ReAtom::Lit('\t'))),
            '0' => Ok(ReNode::Atom(ReAtom::Lit('\0'))),
            '1'..='9' => {
                let mut num = (esc as u8 - b'0') as usize;
                while let Some(d) = self.peek() {
                    if d.is_ascii_digit() {
                        self.pos += 1;
                        num = num.saturating_mul(10).saturating_add((d as u8 - b'0') as usize);
                    } else {
                        break;
                    }
                }
                Ok(ReNode::BackRef(num))
            }
            'u' => {
                let mut code = 0u32;
                for _ in 0..4 {
                    let h = self.next().ok_or_else(|| "SyntaxError: invalid \\u escape".to_string())?;
                    let d = h.to_digit(16).ok_or_else(|| "SyntaxError: invalid \\u hex".to_string())?;
                    code = (code << 4) | d;
                }
                Ok(ReNode::Atom(ReAtom::Lit(char::from_u32(code).unwrap_or('\u{FFFD}'))))
            }
            'x' => {
                let mut code = 0u32;
                for _ in 0..2 {
                    let h = self.next().ok_or_else(|| "SyntaxError: invalid \\x escape".to_string())?;
                    let d = h.to_digit(16).ok_or_else(|| "SyntaxError: invalid \\x hex".to_string())?;
                    code = (code << 4) | d;
                }
                Ok(ReNode::Atom(ReAtom::Lit(char::from_u32(code).unwrap_or('\u{FFFD}'))))
            }
            other => Ok(ReNode::Atom(ReAtom::Lit(other))),
        }
    }

    fn parse_class_escape(&mut self) -> Result<Option<char>, String> {
        match self.next() {
            Some('d') | Some('w') | Some('s') | Some('D') | Some('W') | Some('S') => Ok(None),
            Some('n') => Ok(Some('\n')),
            Some('r') => Ok(Some('\r')),
            Some('t') => Ok(Some('\t')),
            Some('f') => Ok(Some('\x0C')),
            Some('v') => Ok(Some('\x0B')),
            Some('b') => Ok(Some('\x08')),
            Some('0') => Ok(Some('\0')),
            Some('x') => {
                let mut val = 0u32;
                for _ in 0..2 {
                    let h = self.next().ok_or_else(|| "SyntaxError: invalid \\x escape".to_string())?;
                    val = (val << 4) | h.to_digit(16).ok_or_else(|| "SyntaxError: invalid \\x hex".to_string())?;
                }
                Ok(Some(char::from_u32(val).unwrap_or('\u{FFFD}')))
            }
            Some('u') => {
                if self.peek() == Some('{') {
                    self.pos += 1;
                    let mut val = 0u32;
                    while let Some(c) = self.next() {
                        if c == '}' {
                            break;
                        }
                        val = (val << 4) | c.to_digit(16).ok_or_else(|| "SyntaxError: invalid \\u{} escape".to_string())?;
                    }
                    Ok(Some(char::from_u32(val).unwrap_or('\u{FFFD}')))
                } else {
                    let mut val = 0u32;
                    for _ in 0..4 {
                        let h = self.next().ok_or_else(|| "SyntaxError: invalid \\u escape".to_string())?;
                        val = (val << 4) | h.to_digit(16).ok_or_else(|| "SyntaxError: invalid \\u hex".to_string())?;
                    }
                    Ok(Some(char::from_u32(val).unwrap_or('\u{FFFD}')))
                }
            }
            Some(c) => Ok(Some(c)),
            None => Err("SyntaxError: unterminated character class".to_string()),
        }
    }

    fn parse_class(&mut self) -> Result<ReNode, String> {
        let neg = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut shorthands = Vec::new();
        while let Some(ch) = self.next() {
            if ch == ']' {
                return Ok(ReNode::Atom(ReAtom::Class { neg, ranges, shorthands }));
            }
            let first = if ch == '\\' {
                match self.chars.get(self.pos).copied() {
                    Some(c @ ('d' | 'D' | 'w' | 'W' | 's' | 'S')) => {
                        self.pos += 1;
                        shorthands.push(c as u8);
                        continue;
                    }
                    _ => match self.parse_class_escape()? {
                        Some(c) => c,
                        None => continue,
                    },
                }
            } else {
                ch
            };
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                self.pos += 1;
                let end_ch = self.next().ok_or_else(|| "SyntaxError: unterminated range".to_string())?;
                let last = if end_ch == '\\' {
                    self.parse_class_escape()?.unwrap_or(first)
                } else {
                    end_ch
                };
                ranges.push((first, last));
            } else {
                ranges.push((first, first));
            }
        }
        Err("SyntaxError: unterminated character class in RegExp".to_string())
    }

    fn parse_group(&mut self) -> Result<ReNode, String> {
        if self.peek() == Some('?') {
            self.pos += 1;
            match self.peek() {
                Some(':') => {
                    self.pos += 1;
                    let inner = self.parse_alt()?;
                    if self.next() != Some(')') {
                        return Err("SyntaxError: unterminated group in RegExp".to_string());
                    }
                    return Ok(inner);
                }
                Some('=') => {
                    self.pos += 1;
                    let inner = self.parse_alt()?;
                    if self.next() != Some(')') {
                        return Err("SyntaxError: unterminated lookahead in RegExp".to_string());
                    }
                    return Ok(ReNode::Lookahead {
                        positive: true,
                        inner: Box::new(inner),
                    });
                }
                Some('!') => {
                    self.pos += 1;
                    let inner = self.parse_alt()?;
                    if self.next() != Some(')') {
                        return Err("SyntaxError: unterminated negative lookahead in RegExp".to_string());
                    }
                    return Ok(ReNode::Lookahead {
                        positive: false,
                        inner: Box::new(inner),
                    });
                }
                Some('<') => {
                    self.pos += 1;
                    let mut gname = String::new();
                    while let Some(c) = self.next() {
                        if c == '>' {
                            break;
                        }
                        gname.push(c);
                    }
                    let index = self.group_names.len() + 1;
                    self.group_names.push(Some(gname));
                    let inner = self.parse_alt()?;
                    if self.next() != Some(')') {
                        return Err("SyntaxError: unterminated named group in RegExp".to_string());
                    }
                    return Ok(ReNode::Group {
                        index,
                        inner: Box::new(inner),
                    });
                }
                _ => {}
            }
        }
        let index = self.group_names.len() + 1;
        self.group_names.push(None);
        let inner = self.parse_alt()?;
        if self.next() != Some(')') {
            return Err("SyntaxError: unterminated capturing group in RegExp".to_string());
        }
        Ok(ReNode::Group {
            index,
            inner: Box::new(inner),
        })
    }

    fn parse_quantifier(&mut self, base: ReNode) -> Result<ReNode, String> {
        let Some(ch) = self.peek() else {
            return Ok(base);
        };
        let (min, max) = match ch {
            '*' => {
                self.pos += 1;
                (0, None)
            }
            '+' => {
                self.pos += 1;
                (1, None)
            }
            '?' => {
                self.pos += 1;
                (0, Some(1))
            }
            '{' => {
                let save = self.pos;
                self.pos += 1;
                let mut m_str = String::new();
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        m_str.push(c);
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if m_str.is_empty() {
                    self.pos = save;
                    return Ok(base);
                }
                let min_v = m_str.parse::<usize>().unwrap_or(0);
                let max_v = if self.peek() == Some(',') {
                    self.pos += 1;
                    let mut n_str = String::new();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() {
                            n_str.push(c);
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    if n_str.is_empty() {
                        None
                    } else {
                        Some(n_str.parse::<usize>().unwrap_or(min_v))
                    }
                } else {
                    Some(min_v)
                };
                if self.peek() == Some('}') {
                    self.pos += 1;
                    (min_v, max_v)
                } else {
                    self.pos = save;
                    return Ok(base);
                }
            }
            _ => return Ok(base),
        };
        let lazy = if self.peek() == Some('?') {
            self.pos += 1;
            true
        } else {
            false
        };
        Ok(ReNode::Repeat {
            inner: Box::new(base),
            min,
            max,
            lazy,
        })
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn re_atom_matches(atom: &ReAtom, ch: char, re: &JsRegExp) -> bool {
    let eq_ch = |a: char, b: char| {
        if re.ignore_case {
            a.to_lowercase().eq(b.to_lowercase())
        } else {
            a == b
        }
    };
    match atom {
        ReAtom::Lit(target) => eq_ch(ch, *target),
        ReAtom::Any => re.dot_all || (ch != '\n' && ch != '\r'),
        ReAtom::Digit(neg) => {
            let hit = ch.is_ascii_digit();
            if *neg { !hit } else { hit }
        }
        ReAtom::Word(neg) => {
            let hit = is_word_char(ch);
            if *neg { !hit } else { hit }
        }
        ReAtom::Space(neg) => {
            let hit = ch.is_whitespace();
            if *neg { !hit } else { hit }
        }
        ReAtom::Class { neg, ranges, shorthands } => {
            let hit_range = ranges.iter().any(|&(lo, hi)| {
                if re.ignore_case {
                    let lc = ch.to_ascii_lowercase();
                    lc >= lo.to_ascii_lowercase() && lc <= hi.to_ascii_lowercase()
                } else {
                    ch >= lo && ch <= hi
                }
            });
            let hit_short = shorthands.iter().any(|&s| match s {
                b'd' => ch.is_ascii_digit(),
                b'D' => !ch.is_ascii_digit(),
                b'w' => is_word_char(ch),
                b'W' => !is_word_char(ch),
                b's' => ch.is_whitespace(),
                b'S' => !ch.is_whitespace(),
                _ => false,
            });
            let hit = hit_range || hit_short;
            if *neg { !hit } else { hit }
        }
    }
}

fn match_re_node<'a>(
    node: &'a ReNode,
    cont: &mut Vec<&'a ReNode>,
    text: &[char],
    pos: usize,
    caps: &mut Vec<Option<(usize, usize)>>,
    re: &JsRegExp,
    steps: &mut usize,
) -> Option<usize> {
    *steps += 1;
    if *steps > 200_000 {
        return None;
    }
    match node {
        ReNode::Seq(items) => {
            let saved_len = cont.len();
            for item in items.iter().rev() {
                cont.push(item);
            }
            let res = if let Some(next_node) = cont.pop() {
                match_re_node(next_node, cont, text, pos, caps, re, steps)
            } else {
                Some(pos)
            };
            cont.truncate(saved_len);
            res
        }
        ReNode::Alt(branches) => {
            for br in branches {
                let saved_caps = caps.clone();
                let mut branch_cont = cont.clone();
                if let Some(end) = match_re_node(br, &mut branch_cont, text, pos, caps, re, steps) {
                    return Some(end);
                }
                *caps = saved_caps;
            }
            None
        }
        ReNode::Atom(atom) => {
            if pos < text.len() && re_atom_matches(atom, text[pos], re) {
                let mut next_cont = cont.clone();
                if let Some(next_node) = next_cont.pop() {
                    match_re_node(next_node, &mut next_cont, text, pos + 1, caps, re, steps)
                } else {
                    Some(pos + 1)
                }
            } else {
                None
            }
        }
        ReNode::AnchorStart => {
            let ok = pos == 0 || (re.multiline && text.get(pos - 1) == Some(&'\n'));
            if !ok {
                return None;
            }
            let mut next_cont = cont.clone();
            if let Some(next_node) = next_cont.pop() {
                match_re_node(next_node, &mut next_cont, text, pos, caps, re, steps)
            } else {
                Some(pos)
            }
        }
        ReNode::AnchorEnd => {
            let ok = pos == text.len() || (re.multiline && text.get(pos) == Some(&'\n'));
            if !ok {
                return None;
            }
            let mut next_cont = cont.clone();
            if let Some(next_node) = next_cont.pop() {
                match_re_node(next_node, &mut next_cont, text, pos, caps, re, steps)
            } else {
                Some(pos)
            }
        }
        ReNode::WordBoundary(neg) => {
            let left = pos > 0 && is_word_char(text[pos - 1]);
            let right = pos < text.len() && is_word_char(text[pos]);
            let boundary = left != right;
            if *neg == boundary {
                return None;
            }
            let mut next_cont = cont.clone();
            if let Some(next_node) = next_cont.pop() {
                match_re_node(next_node, &mut next_cont, text, pos, caps, re, steps)
            } else {
                Some(pos)
            }
        }
        ReNode::BackRef(idx) => {
            if *idx == 0 || *idx > caps.len() {
                return None;
            }
            let Some((cs, ce)) = caps[*idx - 1] else {
                let mut next_cont = cont.clone();
                return if let Some(next_node) = next_cont.pop() {
                    match_re_node(next_node, &mut next_cont, text, pos, caps, re, steps)
                } else {
                    Some(pos)
                };
            };
            let len = ce - cs;
            if pos + len > text.len() {
                return None;
            }
            for k in 0..len {
                let a = text[cs + k];
                let b = text[pos + k];
                let eq = if re.ignore_case {
                    a.to_ascii_lowercase() == b.to_ascii_lowercase()
                } else {
                    a == b
                };
                if !eq {
                    return None;
                }
            }
            let mut next_cont = cont.clone();
            if let Some(next_node) = next_cont.pop() {
                match_re_node(next_node, &mut next_cont, text, pos + len, caps, re, steps)
            } else {
                Some(pos + len)
            }
        }
        ReNode::Group { index, inner } => {
            let start = pos;
            let mut inner_caps = caps.clone();
            // Collect end positions by using a local continuation marker via recursion helper.
            fn run_group<'b>(
                inner: &'b ReNode,
                outer_cont: &[&'b ReNode],
                text: &[char],
                pos: usize,
                start: usize,
                index: usize,
                caps: &mut Vec<Option<(usize, usize)>>,
                re: &JsRegExp,
                steps: &mut usize,
            ) -> Option<usize> {
                match inner {
                    ReNode::Alt(branches) => {
                        for br in branches {
                            let saved = caps.clone();
                            if let Some(end) = run_group(br, outer_cont, text, pos, start, index, caps, re, steps) {
                                return Some(end);
                            }
                            *caps = saved;
                        }
                        None
                    }
                    _ => {
                        let mut c = Vec::new();
                        let inner_end = match_re_node(inner, &mut c, text, pos, caps, re, steps)?;
                        if index >= 1 && index <= caps.len() {
                            caps[index - 1] = Some((start, inner_end));
                        }
                        let mut next_cont = outer_cont.to_vec();
                        if let Some(next_node) = next_cont.pop() {
                            match_re_node(next_node, &mut next_cont, text, inner_end, caps, re, steps)
                        } else {
                            Some(inner_end)
                        }
                    }
                }
            }
            if let Some(end) = run_group(inner, cont, text, pos, start, *index, &mut inner_caps, re, steps) {
                *caps = inner_caps;
                Some(end)
            } else {
                None
            }
        }
        ReNode::Lookahead { positive, inner } => {
            let mut local_caps = caps.clone();
            let mut local_cont = Vec::new();
            let hit = match_re_node(inner, &mut local_cont, text, pos, &mut local_caps, re, steps).is_some();
            if hit != *positive {
                return None;
            }
            if *positive {
                *caps = local_caps;
            }
            let mut next_cont = cont.clone();
            if let Some(next_node) = next_cont.pop() {
                match_re_node(next_node, &mut next_cont, text, pos, caps, re, steps)
            } else {
                Some(pos)
            }
        }
        ReNode::Repeat {
            inner,
            min,
            max,
            lazy,
        } => {
            let max_limit = max.unwrap_or(text.len().saturating_sub(pos) + 1);
            // Collect reachable end positions for `0..=max_limit` repetitions (bounded).
            let mut positions = vec![(pos, caps.clone())];
            let mut cur_pos = pos;
            let mut cur_caps = caps.clone();
            let mut count = 0usize;
            while count < max_limit {
                let mut local_cont = Vec::new();
                if let Some(next_pos) =
                    match_re_node(inner, &mut local_cont, text, cur_pos, &mut cur_caps, re, steps)
                {
                    if next_pos == cur_pos && count >= *min {
                        break;
                    }
                    count += 1;
                    cur_pos = next_pos;
                    positions.push((cur_pos, cur_caps.clone()));
                } else {
                    break;
                }
            }
            if positions.len() <= *min {
                return None;
            }
            let iter_indices: Vec<usize> = if *lazy {
                (*min..positions.len()).collect()
            } else {
                (*min..positions.len()).rev().collect()
            };
            for idx in iter_indices {
                let (p, ref c) = positions[idx];
                let mut try_caps = c.clone();
                let mut next_cont = cont.clone();
                let res = if let Some(next_node) = next_cont.pop() {
                    match_re_node(next_node, &mut next_cont, text, p, &mut try_caps, re, steps)
                } else {
                    Some(p)
                };
                if let Some(end) = res {
                    *caps = try_caps;
                    return Some(end);
                }
            }
            None
        }
    }
}

impl JsRegExp {
    pub fn compile(pattern: &str, flags: &str) -> Result<Self, String> {
        let mut seen = [false; 8]; // d, g, i, m, s, u, v, y
        let mut has_u = false;
        let mut has_v = false;
        for ch in flags.chars() {
            let idx = match ch {
                'd' => 0,
                'g' => 1,
                'i' => 2,
                'm' => 3,
                's' => 4,
                'u' => {
                    has_u = true;
                    5
                }
                'v' => {
                    has_v = true;
                    6
                }
                'y' => 7,
                _ => {
                    return Err(format!(
                        "SyntaxError: Invalid flags supplied to RegExp constructor '{flags}'"
                    ));
                }
            };
            if seen[idx] {
                return Err(format!(
                    "SyntaxError: Invalid flags supplied to RegExp constructor '{flags}'"
                ));
            }
            seen[idx] = true;
        }
        if has_u && has_v {
            return Err(format!(
                "SyntaxError: Invalid flags supplied to RegExp constructor '{flags}'"
            ));
        }
        const FLAG_ORDER: [char; 8] = ['d', 'g', 'i', 'm', 's', 'u', 'v', 'y'];
        let mut canon_flags = String::with_capacity(8);
        for (i, ch) in FLAG_ORDER.iter().enumerate() {
            if seen[i] {
                canon_flags.push(*ch);
            }
        }
        let mut parser = ReParser::new(pattern);
        let ast = parser.parse_alt()?;
        if parser.pos != parser.chars.len() {
            return Err("SyntaxError: unexpected ')' in RegExp".to_string());
        }
        let num_groups = parser.group_names.len();
        Ok(Self {
            pattern: pattern.to_string(),
            flags: canon_flags,
            ignore_case: seen[2],
            global: seen[1],
            multiline: seen[3],
            dot_all: seen[4],
            sticky: seen[7],
            last_index: 0,
            ast,
            group_names: parser.group_names,
            num_groups,
        })
    }

    pub fn test(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    pub fn find(&self, text: &str) -> Option<(usize, usize)> {
        self.exec_full(text).map(|m| (m.start, m.end))
    }

    /// Execute regex returning full match, capture groups, and named groups.
    pub fn exec_full(&self, text: &str) -> Option<ReMatch> {
        let tchars: Vec<char> = text.chars().collect();
        let start_from = if self.global || self.sticky {
            self.last_index.min(tchars.len())
        } else {
            0
        };
        let end_limit = if self.sticky { start_from } else { tchars.len() };
        for s in start_from..=end_limit {
            let mut caps = vec![None; self.num_groups];
            let mut cont = Vec::new();
            let mut steps = 0usize;
            if let Some(end) = match_re_node(&self.ast, &mut cont, &tchars, s, &mut caps, self, &mut steps) {
                let mut captures = Vec::with_capacity(self.num_groups);
                let mut named = Vec::new();
                for (i, cap) in caps.iter().enumerate() {
                    let val = cap.map(|(cs, ce)| tchars[cs..ce].iter().collect::<String>());
                    if let Some(Some(gname)) = self.group_names.get(i) {
                        named.push((gname.clone(), val.clone()));
                    }
                    captures.push(val);
                }
                return Some(ReMatch {
                    start: s,
                    end,
                    captures,
                    named,
                });
            }
        }
        None
    }

    /// Replace first (or all when `global`) occurrences of `self` in `text`.
    pub fn replace_str(&self, text: &str, replacement: &str, replace_all: bool) -> String {
        let tchars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut cursor = 0usize;
        let all = replace_all || self.global;
        let mut cloned = self.clone();
        cloned.last_index = 0;
        cloned.global = true;
        while cursor <= tchars.len() {
            cloned.last_index = cursor;
            let Some(m) = cloned.exec_full(text) else {
                break;
            };
            for &ch in &tchars[cursor..m.start] {
                out.push(ch);
            }
            // Support `$&`, `$1..$9` substitution tokens.
            let rchars: Vec<char> = replacement.chars().collect();
            let mut ri = 0;
            while ri < rchars.len() {
                if rchars[ri] == '$' && ri + 1 < rchars.len() {
                    match rchars[ri + 1] {
                        '&' => {
                            for &ch in &tchars[m.start..m.end] {
                                out.push(ch);
                            }
                            ri += 2;
                            continue;
                        }
                        d @ '1'..='9' => {
                            let idx = (d as u8 - b'1') as usize;
                            if let Some(Some(g)) = m.captures.get(idx) {
                                out.push_str(g);
                            }
                            ri += 2;
                            continue;
                        }
                        '$' => {
                            out.push('$');
                            ri += 2;
                            continue;
                        }
                        _ => {}
                    }
                }
                out.push(rchars[ri]);
                ri += 1;
            }
            cursor = if m.end == m.start {
                if m.start < tchars.len() {
                    out.push(tchars[m.start]);
                }
                m.end + 1
            } else {
                m.end
            };
            if !all {
                break;
            }
        }
        if cursor < tchars.len() {
            for &ch in &tchars[cursor..] {
                out.push(ch);
            }
        }
        out
    }
}

/// RFC 8259 recursive-descent `JSON.parse` allocating values directly onto `heap`.
pub fn json_parse(heap: &mut PolyHeap, input: &str) -> Result<PolyValue, String> {
    struct Parser<'a> {
        bytes: &'a [u8],
        pos: usize,
    }
    impl<'a> Parser<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len() {
                match self.bytes[self.pos] {
                    b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                    _ => break,
                }
            }
        }
        fn peek(&self) -> Option<u8> {
            self.bytes.get(self.pos).copied()
        }
        fn next(&mut self) -> Option<u8> {
            let b = self.peek()?;
            self.pos += 1;
            Some(b)
        }
        fn parse_value(&mut self, heap: &mut PolyHeap, depth: usize) -> Result<PolyValue, String> {
            if depth > 128 {
                return Err("RangeError: JSON nesting depth exceeded".to_string());
            }
            self.skip_ws();
            match self.peek() {
                Some(b'n') => self.expect_kw(b"null", PolyValue::Imm(ImmKind::JsNull, 0)),
                Some(b't') => self.expect_kw(b"true", PolyValue::Bool(true)),
                Some(b'f') => self.expect_kw(b"false", PolyValue::Bool(false)),
                Some(b'"') => Ok(PolyValue::Str(PolyString::flat(self.parse_string()?))),
                Some(b'[') => self.parse_array(heap, depth + 1),
                Some(b'{') => self.parse_object(heap, depth + 1),
                Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
                other => Err(format!("SyntaxError: unexpected token {other:?} in JSON at {}", self.pos)),
            }
        }
        fn expect_kw(&mut self, kw: &[u8], val: PolyValue) -> Result<PolyValue, String> {
            if self.bytes.get(self.pos..self.pos + kw.len()) == Some(kw) {
                self.pos += kw.len();
                Ok(val)
            } else {
                Err(format!("SyntaxError: invalid JSON literal at {}", self.pos))
            }
        }
        fn parse_string(&mut self) -> Result<String, String> {
            if self.next() != Some(b'"') {
                return Err("SyntaxError: expected '\"'".to_string());
            }
            let mut out = String::new();
            while let Some(b) = self.next() {
                match b {
                    b'"' => return Ok(out),
                    b'\\' => {
                        let esc = self.next().ok_or_else(|| "SyntaxError: unterminated escape".to_string())?;
                        match esc {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\x08'),
                            b'f' => out.push('\x0C'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let code = self.parse_hex4()?;
                                if (0xD800..=0xDBFF).contains(&code)
                                    && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                                {
                                    self.pos += 2;
                                    let low = self.parse_hex4()?;
                                    let scalar = 0x10000
                                        + (((code - 0xD800) as u32) << 10)
                                        + ((low - 0xDC00) as u32);
                                    out.push(char::from_u32(scalar).unwrap_or('\u{FFFD}'));
                                } else {
                                    out.push(char::from_u32(code as u32).unwrap_or('\u{FFFD}'));
                                }
                            }
                            _ => return Err(format!("SyntaxError: invalid JSON escape at {}", self.pos)),
                        }
                    }
                    0x00..=0x1F => return Err("SyntaxError: unescaped control char in JSON string".to_string()),
                    _ => {
                        let start = self.pos - 1;
                        if b < 0x80 {
                            out.push(b as char);
                        } else {
                            let rest = std::str::from_utf8(&self.bytes[start..])
                                .map_err(|_| "SyntaxError: invalid UTF-8 in JSON".to_string())?;
                            let ch = rest.chars().next().unwrap();
                            out.push(ch);
                            self.pos = start + ch.len_utf8();
                        }
                    }
                }
            }
            Err("SyntaxError: unterminated JSON string".to_string())
        }
        fn parse_hex4(&mut self) -> Result<u16, String> {
            let slice = self
                .bytes
                .get(self.pos..self.pos + 4)
                .ok_or_else(|| "SyntaxError: truncated \\u escape".to_string())?;
            let s = std::str::from_utf8(slice)
                .map_err(|_| "SyntaxError: invalid \\u escape".to_string())?;
            self.pos += 4;
            u16::from_str_radix(s, 16)
                .map_err(|_| "SyntaxError: invalid \\u hex digits".to_string())
        }
        fn parse_number(&mut self) -> Result<PolyValue, String> {
            let start = self.pos;
            if self.peek() == Some(b'-') {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            let mut is_float = false;
            if self.peek() == Some(b'.') {
                is_float = true;
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            if matches!(self.peek(), Some(b'e' | b'E')) {
                is_float = true;
                self.pos += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            let raw = std::str::from_utf8(&self.bytes[start..self.pos])
                .map_err(|_| "SyntaxError: invalid JSON number".to_string())?;
            if !is_float {
                if let Ok(n) = raw.parse::<i64>() {
                    return Ok(PolyValue::Int(n));
                }
            }
            let f = raw
                .parse::<f64>()
                .map_err(|_| format!("SyntaxError: invalid JSON number `{raw}`"))?;
            Ok(PolyValue::Float(f))
        }
        fn parse_array(&mut self, heap: &mut PolyHeap, depth: usize) -> Result<PolyValue, String> {
            self.pos += 1;
            self.skip_ws();
            let mut items = Vec::new();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(PolyValue::Array(heap.alloc_array(items)));
            }
            loop {
                items.push(self.parse_value(heap, depth)?);
                self.skip_ws();
                match self.next() {
                    Some(b',') => continue,
                    Some(b']') => return Ok(PolyValue::Array(heap.alloc_array(items))),
                    _ => return Err("SyntaxError: expected ',' or ']' in JSON array".to_string()),
                }
            }
        }
        fn parse_object(&mut self, heap: &mut PolyHeap, depth: usize) -> Result<PolyValue, String> {
            self.pos += 1;
            self.skip_ws();
            let oid = heap.alloc_object(None);
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(PolyValue::Object(oid));
            }
            loop {
                self.skip_ws();
                let key = self.parse_string()?;
                self.skip_ws();
                if self.next() != Some(b':') {
                    return Err("SyntaxError: expected ':' in JSON object".to_string());
                }
                let val = self.parse_value(heap, depth)?;
                let _ = heap.set_prop(&PolyValue::Object(oid), &key, val);
                self.skip_ws();
                match self.next() {
                    Some(b',') => continue,
                    Some(b'}') => return Ok(PolyValue::Object(oid)),
                    _ => return Err("SyntaxError: expected ',' or '}' in JSON object".to_string()),
                }
            }
        }
    }
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = parser.parse_value(heap, 0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("SyntaxError: trailing characters in JSON at {}", parser.pos));
    }
    Ok(val)
}

fn json_escape_str(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_stringify_inner(
    heap: &PolyHeap,
    val: &PolyValue,
    visiting: &mut std::collections::HashSet<u64>,
    depth: usize,
    space: &str,
    indent_level: usize,
    replacer_keys: Option<&[String]>,
) -> Result<Option<String>, String> {
    if depth > 128 {
        return Err("RangeError: Maximum call stack size exceeded".to_string());
    }
    match val {
        PolyValue::Nil | PolyValue::Imm(ImmKind::JsNull, _) => Ok(Some("null".to_string())),
        PolyValue::Imm(ImmKind::JsUndefined, _)
        | PolyValue::Closure(_)
        | PolyValue::Builtin(_)
        | PolyValue::Symbol(_) => Ok(None),
        PolyValue::Bool(b) => Ok(Some(b.to_string())),
        PolyValue::Imm(ImmKind::JsTrue, _) => Ok(Some("true".to_string())),
        PolyValue::Imm(ImmKind::JsFalse, _) => Ok(Some("false".to_string())),
        PolyValue::Int(n) => Ok(Some(n.to_string())),
        PolyValue::Float(f) => {
            if f.is_finite() {
                if *f == 0.0 {
                    Ok(Some("0".to_string()))
                } else {
                    Ok(Some(f.to_string()))
                }
            } else {
                Ok(Some("null".to_string()))
            }
        }
        PolyValue::Str(s) => Ok(Some(json_escape_str(&s.to_owned_string()))),
        PolyValue::Array(id) => {
            let tag = (1u64 << 60) | (*id & 0x0FFF_FFFF_FFFF_FFFF);
            if !visiting.insert(tag) {
                return Err("TypeError: Converting circular structure to JSON".to_string());
            }
            let items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
            let mut parts = Vec::with_capacity(items.len());
            for v in &items {
                match json_stringify_inner(heap, v, visiting, depth + 1, space, indent_level + 1, replacer_keys)? {
                    Some(s) => parts.push(s),
                    None => parts.push("null".to_string()),
                }
            }
            visiting.remove(&tag);
            if parts.is_empty() || space.is_empty() {
                Ok(Some(format!("[{}]", parts.join(","))))
            } else {
                let inner_indent = space.repeat(indent_level + 1);
                let outer_indent = space.repeat(indent_level);
                let sep = format!(",\n{inner_indent}");
                Ok(Some(format!("[\n{inner_indent}{}\n{outer_indent}]", parts.join(&sep))))
            }
        }
        PolyValue::PVec(v) => {
            let mut parts = Vec::new();
            for x in &v.to_vec() {
                match json_stringify_inner(heap, x, visiting, depth + 1, space, indent_level + 1, replacer_keys)? {
                    Some(s) => parts.push(s),
                    None => parts.push("null".to_string()),
                }
            }
            Ok(Some(format!("[{}]", parts.join(","))))
        }
        PolyValue::Object(id) => {
            let tag = (2u64 << 60) | (*id & 0x0FFF_FFFF_FFFF_FFFF);
            if !visiting.insert(tag) {
                return Err("TypeError: Converting circular structure to JSON".to_string());
            }
            let res = if let Some(obj) = heap.objects.get(id) {
                let own_keys = obj.own_keys(&heap.shapes);
                let keys_to_visit: Vec<String> = match replacer_keys {
                    Some(wl) => wl
                        .iter()
                        .filter(|k| obj.get(&heap.shapes, k).is_some())
                        .cloned()
                        .collect(),
                    None => own_keys
                        .into_iter()
                        .filter(|k| heap.is_object_enumerable(*id, k))
                        .collect(),
                };
                let mut pairs = Vec::with_capacity(keys_to_visit.len());
                for k in keys_to_visit {
                    if let Some(v) = obj.get(&heap.shapes, &k) {
                        if let Some(encoded) = json_stringify_inner(
                            heap,
                            v,
                            visiting,
                            depth + 1,
                            space,
                            indent_level + 1,
                            replacer_keys,
                        )? {
                            let ek = json_escape_str(&k);
                            if space.is_empty() {
                                pairs.push(format!("{ek}:{encoded}"));
                            } else {
                                pairs.push(format!("{ek}: {encoded}"));
                            }
                        }
                    }
                }
                if pairs.is_empty() || space.is_empty() {
                    Ok(Some(format!("{{{}}}", pairs.join(","))))
                } else {
                    let inner_indent = space.repeat(indent_level + 1);
                    let outer_indent = space.repeat(indent_level);
                    let sep = format!(",\n{inner_indent}");
                    Ok(Some(format!("{{\n{inner_indent}{}\n{outer_indent}}}", pairs.join(&sep))))
                }
            } else {
                Ok(Some("{}".to_string()))
            };
            visiting.remove(&tag);
            res
        }
        PolyValue::RegExp(_) | PolyValue::ArrayBuffer(_) | PolyValue::TypedArray(_) => {
            Ok(Some("{}".to_string()))
        }
        _ => Ok(Some("null".to_string())),
    }
}

/// Strict `JSON.stringify(value, replacer, space)` with cycle detection, depth guard, and escaping.
pub fn json_stringify_strict(
    heap: &PolyHeap,
    val: &PolyValue,
    replacer_keys: Option<&[String]>,
    space: &str,
) -> Result<Option<String>, String> {
    let mut visiting = std::collections::HashSet::new();
    json_stringify_inner(heap, val, &mut visiting, 0, space, 0, replacer_keys)
}

/// Serialize a [`PolyValue`] into a compact JSON string (`JSON.stringify` helper).
pub fn json_stringify(heap: &PolyHeap, val: &PolyValue) -> String {
    json_stringify_strict(heap, val, None, "")
        .ok()
        .flatten()
        .unwrap_or_else(|| "undefined".to_string())
}

/// Helper implementing ES `SameValueZero` equality (used by `Map`/`Set`/`includes`).
pub fn same_value_zero(a: &PolyValue, b: &PolyValue) -> bool {
    match (a, b) {
        (PolyValue::Float(x), PolyValue::Float(y)) if x.is_nan() && y.is_nan() => true,
        (PolyValue::Float(x), PolyValue::Float(y)) if *x == 0.0 && *y == 0.0 => true,
        _ => a.strict_eq(b),
    }
}

/// Compute ES `Object.prototype.toString` tag for any runtime value.
pub fn object_to_string_tag(heap: &PolyHeap, val: &PolyValue) -> String {
    let tag = match val {
        PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => "Undefined",
        PolyValue::Imm(ImmKind::JsNull, _) => "Null",
        PolyValue::Bool(_) | PolyValue::Imm(ImmKind::JsTrue | ImmKind::JsFalse, _) => "Boolean",
        PolyValue::Int(_) | PolyValue::Float(_) => "Number",
        PolyValue::Str(_) => "String",
        PolyValue::Symbol(_) => "Symbol",
        PolyValue::Array(_) => "Array",
        PolyValue::RegExp(_) => "RegExp",
        PolyValue::Promise(_) => "Promise",
        PolyValue::ArrayBuffer(_) => "ArrayBuffer",
        PolyValue::TypedArray(id) => heap
            .typed_arrays
            .get(id)
            .map_or("TypedArray", |t| t.kind.tag_name()),
        PolyValue::Closure(_) | PolyValue::Builtin(_) => "Function",
        PolyValue::Object(id) => {
            if heap.js_maps.contains_key(id) {
                "Map"
            } else if heap.js_sets.contains_key(id) {
                "Set"
            } else if heap.js_dates.contains_key(id) {
                "Date"
            } else if heap.js_dataviews.contains_key(id) {
                "DataView"
            } else if heap.js_error_names.contains_key(id) {
                "Error"
            } else {
                "Object"
            }
        }
        _ => "Object",
    };
    format!("[object {tag}]")
}

fn percent_encode_str(input: &str, component: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')')
            || (!component
                && matches!(
                    b,
                    b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
                ));
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode_str(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("URIError: URI malformed".to_string());
            }
            let h1 = (bytes[i + 1] as char)
                .to_digit(16)
                .ok_or_else(|| "URIError: URI malformed".to_string())?;
            let h2 = (bytes[i + 2] as char)
                .to_digit(16)
                .ok_or_else(|| "URIError: URI malformed".to_string())?;
            out.push(((h1 << 4) | h2) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "URIError: URI malformed".to_string())
}

/// Dispatch a built-in global or prototype function call with explicit `this_arg`.
pub fn call_builtin_with_this(
    heap: &mut PolyHeap,
    name: &str,
    this_arg: &PolyValue,
    args: &[PolyValue],
) -> Result<PolyValue, String> {
    if name.starts_with("__bound__:") {
        let meta_oid = heap.ensure_builtin_props(name);
        let target = heap.get_prop(&PolyValue::Object(meta_oid), "__target__");
        let bound_this = heap.get_prop(&PolyValue::Object(meta_oid), "__this__");
        let mut combined = match heap.get_prop(&PolyValue::Object(meta_oid), "__args__") {
            PolyValue::Array(aid) => heap.arrays.get(&aid).map(|a| a.to_vec()).unwrap_or_default(),
            _ => Vec::new(),
        };
        combined.extend(args.iter().cloned());
        return match target {
            PolyValue::Closure(cl) => {
                let frame = super::interp::InterpFrame::with_this(
                    std::sync::Arc::clone(&cl.proto),
                    cl.upvalues.clone(),
                    &combined,
                    bound_this,
                );
                super::interp::resume_frame(heap, frame)
            }
            PolyValue::Builtin(bname) => call_builtin_with_this(heap, &bname, &bound_this, &combined),
            _ => Err("TypeError: bound target is not callable".to_string()),
        };
    }
    match name {
        "Object.prototype.toString" => Ok(PolyValue::Str(PolyString::flat(object_to_string_tag(heap, this_arg)))),
        "Object.prototype.valueOf" => Ok(this_arg.clone()),
        "Object.prototype.hasOwnProperty" => {
            let key = args.first().map_or_else(String::new, |v| v.to_display_string());
            let has = match this_arg {
                PolyValue::Object(oid) => heap
                    .objects
                    .get(oid)
                    .is_some_and(|o| o.get(&heap.shapes, &key).is_some()),
                PolyValue::Array(aid) => {
                    if key == "length" {
                        true
                    } else if let Ok(idx) = key.parse::<usize>() {
                        heap.arrays.get(aid).is_some_and(|a| idx < a.len())
                    } else {
                        heap.array_props.contains_key(&(*aid, key))
                    }
                }
                _ => false,
            };
            Ok(PolyValue::Bool(has))
        }
        "Object.prototype.isPrototypeOf" => {
            let ok = match (this_arg, args.first()) {
                (PolyValue::Object(proto_id), Some(PolyValue::Object(start_oid))) => {
                    let mut cur = Some(*start_oid);
                    let mut found = false;
                    for _ in 0..32 {
                        let Some(oid) = cur else { break };
                        let next = heap.objects.get(&oid).and_then(|o| o.proto_id);
                        if next == Some(*proto_id) {
                            found = true;
                            break;
                        }
                        cur = next;
                    }
                    found
                }
                _ => false,
            };
            Ok(PolyValue::Bool(ok))
        }
        "Object.prototype.propertyIsEnumerable" => {
            let key = args.first().map_or_else(String::new, |v| v.to_display_string());
            let en = match this_arg {
                PolyValue::Object(oid) => {
                    heap.objects.get(oid).is_some_and(|o| o.get(&heap.shapes, &key).is_some())
                        && heap.is_object_enumerable(*oid, &key)
                }
                PolyValue::Array(aid) => key
                    .parse::<usize>()
                    .ok()
                    .is_some_and(|i| heap.arrays.get(aid).is_some_and(|a| i < a.len())),
                _ => false,
            };
            Ok(PolyValue::Bool(en))
        }
        "String.prototype.toString" | "String.prototype.valueOf" => {
            Ok(PolyValue::Str(PolyString::flat(this_arg.to_display_string())))
        }
        "Number.prototype.toString" => {
            let f = this_arg.to_f64();
            let s = if let Some(PolyValue::Int(radix)) = args.first() {
                if (2..=36).contains(radix) && f.is_finite() && f.fract() == 0.0 {
                    super::interp::format_int_radix(f as i64, *radix as u32)
                } else {
                    this_arg.to_display_string()
                }
            } else {
                this_arg.to_display_string()
            };
            Ok(PolyValue::Str(PolyString::flat(s)))
        }
        "Number.prototype.toFixed" => {
            let f = this_arg.to_f64();
            let digits = args.first().map_or(0, |v| v.to_f64().clamp(0.0, 20.0) as usize);
            Ok(PolyValue::Str(PolyString::flat(format!("{f:.digits$}"))))
        }
        "Number.prototype.toExponential" => {
            let f = this_arg.to_f64();
            let digits = args.first().map_or(0, |v| v.to_f64().clamp(0.0, 20.0) as usize);
            Ok(PolyValue::Str(PolyString::flat(format!("{f:.digits$e}"))))
        }
        "Number.prototype.toPrecision" => {
            let f = this_arg.to_f64();
            let digits = args.first().map_or(0, |v| v.to_f64().clamp(0.0, 20.0) as usize);
            Ok(PolyValue::Str(PolyString::flat(format!("{f:.digits$}"))))
        }
        "Number.prototype.valueOf" => Ok(this_arg.clone()),
        "Boolean.prototype.toString" => Ok(PolyValue::Str(PolyString::flat(if this_arg.is_truthy() { "true" } else { "false" }))),
        "Boolean.prototype.valueOf" => Ok(PolyValue::Bool(this_arg.is_truthy())),
        "Function.prototype.toString" => Ok(PolyValue::Str(PolyString::flat("function () { [native code] }"))),
        "Function.prototype.call" => {
            let call_this = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let call_args: Vec<PolyValue> = args.iter().skip(1).cloned().collect();
            match this_arg {
                PolyValue::Closure(cl) => {
                    let cf = super::interp::InterpFrame::with_this(
                        std::sync::Arc::clone(&cl.proto),
                        cl.upvalues.clone(),
                        &call_args,
                        call_this,
                    );
                    super::interp::resume_frame(heap, cf)
                }
                PolyValue::Builtin(bname) => call_builtin_with_this(heap, bname, &call_this, &call_args),
                other => Err(format!("TypeError: {} is not a function", other.to_display_string())),
            }
        }
        "Function.prototype.apply" => {
            let call_this = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let call_args: Vec<PolyValue> = match args.get(1) {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            match this_arg {
                PolyValue::Closure(cl) => {
                    let cf = super::interp::InterpFrame::with_this(
                        std::sync::Arc::clone(&cl.proto),
                        cl.upvalues.clone(),
                        &call_args,
                        call_this,
                    );
                    super::interp::resume_frame(heap, cf)
                }
                PolyValue::Builtin(bname) => call_builtin_with_this(heap, bname, &call_this, &call_args),
                other => Err(format!("TypeError: {} is not a function", other.to_display_string())),
            }
        }
        "Function.prototype.bind" => {
            let bound_this = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let bound_args: Vec<PolyValue> = args.iter().skip(1).cloned().collect();
            let bid = heap.alloc_id();
            let bkey = format!("__bound__:{bid}");
            let meta_oid = heap.ensure_builtin_props(&bkey);
            let _ = heap.set_prop(&PolyValue::Object(meta_oid), "__target__", this_arg.clone());
            let _ = heap.set_prop(&PolyValue::Object(meta_oid), "__this__", bound_this);
            let aid = heap.alloc_array(bound_args);
            let _ = heap.set_prop(&PolyValue::Object(meta_oid), "__args__", PolyValue::Array(aid));
            Ok(PolyValue::Builtin(bkey))
        }
        "Error.prototype.toString" => {
            let name = match heap.get_prop(this_arg, "name") {
                PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => "Error".to_string(),
                v => v.to_display_string(),
            };
            let msg = match heap.get_prop(this_arg, "message") {
                PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _) => String::new(),
                v => v.to_display_string(),
            };
            let s = if name.is_empty() {
                msg
            } else if msg.is_empty() {
                name
            } else {
                format!("{name}: {msg}")
            };
            Ok(PolyValue::Str(PolyString::flat(s)))
        }
        "encodeURI" => Ok(PolyValue::Str(PolyString::flat(percent_encode_str(
            &args.first().map_or_else(String::new, |v| v.to_display_string()),
            false,
        )))),
        "encodeURIComponent" => Ok(PolyValue::Str(PolyString::flat(percent_encode_str(
            &args.first().map_or_else(String::new, |v| v.to_display_string()),
            true,
        )))),
        "decodeURI" | "decodeURIComponent" => {
            let raw = args.first().map_or_else(String::new, |v| v.to_display_string());
            Ok(PolyValue::Str(PolyString::flat(percent_decode_str(&raw)?)))
        }
        _ => {
            if let Some((type_name, method)) = name.split_once(".prototype.") {
                let _ = type_name;
                return call_method(heap, this_arg, method, args);
            }
            call_builtin(heap, name, args)
        }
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
        "JSON.parse" => {
            let text = args.first().map_or("", |v| match v {
                PolyValue::Str(s) => s.as_flat_str().unwrap_or(""),
                _ => "",
            });
            if text.is_empty() {
                let owned = args.first().map_or_else(String::new, |v| v.to_display_string());
                return json_parse(heap, &owned);
            }
            json_parse(heap, text)
        }
        "JSON.stringify" => {
            let v = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let replacer_keys: Option<Vec<String>> = match args.get(1) {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| {
                    let mut seen = std::collections::HashSet::new();
                    a.to_vec()
                        .into_iter()
                        .filter_map(|item| match item {
                            PolyValue::Str(s) => Some(s.to_owned_string()),
                            PolyValue::Int(n) => Some(n.to_string()),
                            PolyValue::Float(f) if f.is_finite() => Some(f.to_string()),
                            _ => None,
                        })
                        .filter(|k| seen.insert(k.clone()))
                        .collect()
                }),
                _ => None,
            };
            let space = match args.get(2) {
                Some(PolyValue::Int(n)) => " ".repeat((*n).clamp(0, 10) as usize),
                Some(PolyValue::Float(f)) if f.is_finite() => " ".repeat(((*f).trunc() as i64).clamp(0, 10) as usize),
                Some(PolyValue::Str(s)) => s.to_owned_string().chars().take(10).collect(),
                _ => String::new(),
            };
            match json_stringify_strict(heap, &v, replacer_keys.as_deref(), &space)? {
                Some(s) => Ok(PolyValue::Str(PolyString::flat(s))),
                None => Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)),
            }
        }
        "Object.keys" => {
            let keys = match args.first() {
                Some(PolyValue::Object(id)) => heap
                    .objects
                    .get(id)
                    .map(|o| {
                        o.own_keys(&heap.shapes)
                            .into_iter()
                            .filter(|k| heap.is_object_enumerable(*id, k))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                Some(PolyValue::Array(id)) => (0..heap.arrays.get(id).map_or(0, |a| a.len()))
                    .map(|i| i.to_string())
                    .collect(),
                _ => Vec::new(),
            };
            let vals = keys
                .into_iter()
                .map(|k| PolyValue::Str(PolyString::flat(k)))
                .collect();
            Ok(PolyValue::Array(heap.alloc_array(vals)))
        }
        "Object.values" => {
            let mut vals = Vec::new();
            if let Some(PolyValue::Object(id)) = args.first() {
                if let Some(obj) = heap.objects.get(id) {
                    let keys = obj.own_keys(&heap.shapes);
                    for k in keys {
                        if heap.is_object_enumerable(*id, &k) {
                            vals.push(
                                obj.get(&heap.shapes, &k)
                                    .cloned()
                                    .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)),
                            );
                        }
                    }
                }
            }
            Ok(PolyValue::Array(heap.alloc_array(vals)))
        }
        "Object.entries" => {
            let mut pairs = Vec::new();
            if let Some(PolyValue::Object(id)) = args.first() {
                if let Some(obj) = heap.objects.get(id) {
                    let keys = obj.own_keys(&heap.shapes);
                    for k in keys {
                        if heap.is_object_enumerable(*id, &k) {
                            let v = obj
                                .get(&heap.shapes, &k)
                                .cloned()
                                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                            pairs.push((k, v));
                        }
                    }
                }
            }
            let out: Vec<PolyValue> = pairs
                .into_iter()
                .map(|(k, v)| PolyValue::Array(heap.alloc_array(vec![PolyValue::Str(PolyString::flat(k)), v])))
                .collect();
            Ok(PolyValue::Array(heap.alloc_array(out)))
        }
        "Object.fromEntries" => {
            let oid = heap.alloc_object(None);
            if let Some(PolyValue::Array(aid)) = args.first() {
                let rows = heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default();
                for row in rows {
                    if let PolyValue::Array(rid) = row {
                        let pair = heap.arrays.get(&rid).map(|a| a.to_vec()).unwrap_or_default();
                        if let Some(k) = pair.first() {
                            let v = pair.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                            let _ = heap.set_prop(&PolyValue::Object(oid), &k.to_display_string(), v);
                        }
                    }
                }
            }
            Ok(PolyValue::Object(oid))
        }
        "Object.assign" => {
            let target_id = match args.first() {
                Some(PolyValue::Object(id)) => *id,
                _ => heap.alloc_object(None),
            };
            for src in args.iter().skip(1) {
                if let PolyValue::Object(sid) = src {
                    let kvs: Vec<(String, PolyValue)> = heap
                        .objects
                        .get(sid)
                        .map(|o| {
                            o.own_keys(&heap.shapes)
                                .into_iter()
                                .filter_map(|k| o.get(&heap.shapes, &k).cloned().map(|v| (k, v)))
                                .collect()
                        })
                        .unwrap_or_default();
                    for (k, v) in kvs {
                        let _ = heap.set_prop(&PolyValue::Object(target_id), &k, v);
                    }
                }
            }
            Ok(PolyValue::Object(target_id))
        }
        "Object.hasOwn" => {
            let key = args.get(1).map_or_else(String::new, |v| v.to_display_string());
            let hit = match args.first() {
                Some(PolyValue::Object(id)) => heap
                    .objects
                    .get(id)
                    .is_some_and(|o| o.get(&heap.shapes, &key).is_some()),
                _ => false,
            };
            Ok(PolyValue::Bool(hit))
        }
        "Object.is" => {
            let a = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let b = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let same = match (&a, &b) {
                (PolyValue::Float(x), PolyValue::Float(y)) if x.is_nan() && y.is_nan() => true,
                (PolyValue::Float(x), PolyValue::Float(y)) if *x == 0.0 && *y == 0.0 => {
                    x.to_bits() == y.to_bits()
                }
                _ => a.strict_eq(&b),
            };
            Ok(PolyValue::Bool(same))
        }
        "Object.isFrozen" => {
            let frozen = match args.first() {
                Some(PolyValue::Object(id)) => heap.objects.get(id).is_some_and(|o| o.frozen),
                _ => true,
            };
            Ok(PolyValue::Bool(frozen))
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
        "Object.create" => {
            let proto = match args.first() {
                Some(PolyValue::Object(proto_id)) => Some(*proto_id),
                _ => None,
            };
            let oid = heap.alloc_object(proto);
            if let Some(pid) = proto {
                let _ = heap.set_prop(&PolyValue::Object(oid), "__proto__", PolyValue::Object(pid));
            }
            Ok(PolyValue::Object(oid))
        }
        "Object.getPrototypeOf" => {
            if let Some(PolyValue::Object(id)) = args.first() {
                let p = heap
                    .objects
                    .get(id)
                    .and_then(|o| o.get(&heap.shapes, "__proto__").cloned())
                    .unwrap_or(PolyValue::Imm(ImmKind::JsNull, 0));
                return Ok(p);
            }
            Ok(PolyValue::Imm(ImmKind::JsNull, 0))
        }
        "Object.setPrototypeOf" => {
            if let Some(PolyValue::Object(id)) = args.first() {
                let proto = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsNull, 0));
                let _ = heap.set_prop(&PolyValue::Object(*id), "__proto__", proto);
                return Ok(PolyValue::Object(*id));
            }
            Ok(args.first().cloned().unwrap_or(PolyValue::Nil))
        }
        "Math.round" => Ok(PolyValue::Int(
            args.first().map_or(0, |a| a.to_f64().round() as i64),
        )),
        "Math.trunc" => Ok(PolyValue::Int(
            args.first().map_or(0, |a| a.to_f64().trunc() as i64),
        )),
        "Math.pow" => {
            let b = args.first().map_or(f64::NAN, |a| a.to_f64());
            let e = args.get(1).map_or(f64::NAN, |a| a.to_f64());
            Ok(PolyValue::Float(b.powf(e)))
        }
        "Math.sign" => {
            let x = args.first().map_or(f64::NAN, |a| a.to_f64());
            let s = if x.is_nan() || x == 0.0 {
                x
            } else if x > 0.0 {
                1.0
            } else {
                -1.0
            };
            Ok(PolyValue::Float(s))
        }
        "Math.sin" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |a| a.to_f64().sin()))),
        "Math.cos" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |a| a.to_f64().cos()))),
        "Math.log" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |a| a.to_f64().ln()))),
        "Math.exp" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |a| a.to_f64().exp()))),
        "BigInt" => {
            let raw = args.first().map_or_else(|| "0".to_string(), |v| v.to_display_string());
            let trimmed = raw.trim().trim_end_matches('n');
            let n = trimmed.parse::<i64>().unwrap_or(0);
            Ok(PolyValue::Int(n))
        }
        "Array.from" => {
            let mut out = match args.first() {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                Some(PolyValue::Str(s)) => s
                    .to_owned_string()
                    .chars()
                    .map(|c| PolyValue::Str(PolyString::flat(c.to_string())))
                    .collect(),
                Some(PolyValue::Object(oid)) if heap.js_sets.contains_key(oid) => {
                    heap.js_sets.get(oid).cloned().unwrap_or_default()
                }
                Some(PolyValue::Object(oid)) if heap.js_maps.contains_key(oid) => {
                    heap.js_maps
                        .get(oid)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(k, v)| PolyValue::Array(heap.alloc_array(vec![k, v])))
                        .collect()
                }
                Some(PolyValue::TypedArray(tid)) => {
                    let len = heap.typed_arrays.get(tid).map_or(0, |t| t.length);
                    (0..len).filter_map(|i| typed_array_get(heap, *tid, i)).collect()
                }
                Some(v @ PolyValue::Object(_)) => {
                    let len = heap.get_prop(v, "length").to_f64().max(0.0) as usize;
                    (0..len.min(100_000))
                        .map(|i| heap.get_prop(v, &i.to_string()))
                        .collect()
                }
                _ => Vec::new(),
            };
            if let Some(PolyValue::Closure(map_fn)) = args.get(1).cloned() {
                let mut mapped = Vec::with_capacity(out.len());
                for (i, item) in out.into_iter().enumerate() {
                    let cf = super::interp::InterpFrame::new(
                        std::sync::Arc::clone(&map_fn.proto),
                        map_fn.upvalues.clone(),
                        &[item, PolyValue::Int(i as i64)],
                    );
                    mapped.push(super::interp::resume_frame(heap, cf)?);
                }
                out = mapped;
            }
            Ok(PolyValue::Array(heap.alloc_array(out)))
        }
        "Array.isArray" => Ok(PolyValue::Bool(matches!(
            args.first(),
            Some(PolyValue::Array(_))
        ))),
        "Array.of" => Ok(PolyValue::Array(heap.alloc_array(args.to_vec()))),
        "Symbol" => {
            let desc = args.first().map_or_else(String::new, |v| v.to_display_string());
            let sid = heap.alloc_id();
            Ok(PolyValue::Symbol(format!("Symbol({desc})#{sid}")))
        }
        "Symbol.for" => {
            let key = args.first().map_or_else(String::new, |v| v.to_display_string());
            if let Some(existing) = heap.js_symbol_registry.get(&key).cloned() {
                return Ok(PolyValue::Symbol(existing));
            }
            let sym = format!("Symbol.for({key})");
            heap.js_symbol_registry.insert(key, sym.clone());
            Ok(PolyValue::Symbol(sym))
        }
        "Symbol.keyFor" => {
            let target = args.first().map_or_else(String::new, |v| v.to_display_string());
            let found = heap
                .js_symbol_registry
                .iter()
                .find(|(_, v)| **v == target)
                .map(|(k, _)| PolyValue::Str(PolyString::flat(k.as_str())))
                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            Ok(found)
        }
        "String.fromCharCode" => {
            let units: Vec<u16> = args.iter().map(|a| (a.to_f64() as i64) as u16).collect();
            Ok(PolyValue::Str(PolyString::from_utf16_units(units)))
        }
        "String.raw" => {
            let first = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let raw_val = match &first {
                PolyValue::Array(aid) => heap
                    .array_props
                    .get(&(*aid, "raw".to_string()))
                    .cloned()
                    .unwrap_or(first.clone()),
                PolyValue::Object(_) => {
                    let r = heap.get_prop(&first, "raw");
                    if matches!(r, PolyValue::Nil | PolyValue::Imm(ImmKind::JsUndefined, _)) {
                        first.clone()
                    } else {
                        r
                    }
                }
                _ => first.clone(),
            };
            let segments: Vec<String> = match raw_val {
                PolyValue::Array(aid) => heap
                    .arrays
                    .get(&aid)
                    .map(|a| a.to_vec().into_iter().map(|v| v.to_display_string()).collect())
                    .unwrap_or_default(),
                PolyValue::Str(s) => s.to_owned_string().chars().map(|c| c.to_string()).collect(),
                _ => Vec::new(),
            };
            let mut out = String::new();
            for (i, seg) in segments.iter().enumerate() {
                out.push_str(seg);
                if i + 1 < segments.len() {
                    if let Some(sub) = args.get(i + 1) {
                        out.push_str(&sub.to_display_string());
                    }
                }
            }
            Ok(PolyValue::Str(PolyString::flat(out)))
        }
        "Uint8Array.from" => {
            let mut items: Vec<PolyValue> = match args.first() {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                Some(PolyValue::TypedArray(tid)) => {
                    let len = heap.typed_arrays.get(tid).map_or(0, |t| t.length);
                    (0..len).filter_map(|i| typed_array_get(heap, *tid, i)).collect()
                }
                Some(PolyValue::Str(s)) => s
                    .to_owned_string()
                    .chars()
                    .map(|c| PolyValue::Str(PolyString::flat(c.to_string())))
                    .collect(),
                _ => Vec::new(),
            };
            if let Some(PolyValue::Closure(map_fn)) = args.get(1).cloned() {
                let mut mapped = Vec::with_capacity(items.len());
                for (i, v) in items.into_iter().enumerate() {
                    let cf = super::interp::InterpFrame::new(
                        std::sync::Arc::clone(&map_fn.proto),
                        map_fn.upvalues.clone(),
                        &[v, PolyValue::Int(i as i64)],
                    );
                    mapped.push(super::interp::resume_frame(heap, cf)?);
                }
                items = mapped;
            }
            let bid = heap.alloc_buffer(items.len());
            let id = heap.alloc_id();
            heap.typed_arrays.insert(
                id,
                TypedArrayData {
                    buffer_id: bid,
                    kind: TypedArrayKind::Uint8,
                    byte_offset: 0,
                    length: items.len(),
                },
            );
            for (i, v) in items.into_iter().enumerate() {
                typed_array_set(heap, id, i, v);
            }
            Ok(PolyValue::TypedArray(id))
        }
        "Buffer.alloc" | "Buffer.allocUnsafe" => {
            let len = args.first().map_or(0.0, |v| v.to_f64().max(0.0)) as usize;
            let fill = args.get(1).map_or(0u8, |v| (v.to_f64() as i64) as u8);
            let bid = heap.alloc_buffer(len);
            if fill != 0 {
                if let Some(buf) = heap.buffers.get_mut(&bid) {
                    buf.fill(fill);
                }
            }
            let id = heap.alloc_id();
            heap.typed_arrays.insert(
                id,
                TypedArrayData {
                    buffer_id: bid,
                    kind: TypedArrayKind::Uint8,
                    byte_offset: 0,
                    length: len,
                },
            );
            Ok(PolyValue::TypedArray(id))
        }
        "Buffer.from" => {
            let bytes: Vec<u8> = match args.first() {
                Some(PolyValue::Str(s)) => s.to_owned_string().into_bytes(),
                Some(PolyValue::Array(aid)) => heap
                    .arrays
                    .get(aid)
                    .map(|a| a.to_vec().into_iter().map(|v| (v.to_f64() as i64) as u8).collect())
                    .unwrap_or_default(),
                Some(PolyValue::TypedArray(tid)) => heap
                    .typed_arrays
                    .get(tid)
                    .and_then(|ta| {
                        heap.buffers
                            .get(&ta.buffer_id)
                            .and_then(|b| b.get(ta.byte_offset..ta.byte_offset + ta.length).map(|s| s.to_vec()))
                    })
                    .unwrap_or_default(),
                Some(PolyValue::ArrayBuffer(bid)) => heap.buffers.get(bid).cloned().unwrap_or_default(),
                _ => Vec::new(),
            };
            let len = bytes.len();
            let bid = heap.alloc_id();
            heap.buffers.insert(bid, bytes);
            let id = heap.alloc_id();
            heap.typed_arrays.insert(
                id,
                TypedArrayData {
                    buffer_id: bid,
                    kind: TypedArrayKind::Uint8,
                    byte_offset: 0,
                    length: len,
                },
            );
            Ok(PolyValue::TypedArray(id))
        }
        "Buffer.isBuffer" => Ok(PolyValue::Bool(matches!(
            args.first(),
            Some(PolyValue::TypedArray(tid)) if heap.typed_arrays.get(tid).is_some_and(|t| t.kind == TypedArrayKind::Uint8)
        ))),
        "Buffer.concat" => {
            let mut out = Vec::new();
            if let Some(PolyValue::Array(aid)) = args.first() {
                let items = heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default();
                for it in items {
                    if let PolyValue::TypedArray(tid) = it {
                        if let Some(ta) = heap.typed_arrays.get(&tid) {
                            if let Some(b) = heap.buffers.get(&ta.buffer_id) {
                                if let Some(s) = b.get(ta.byte_offset..ta.byte_offset + ta.length) {
                                    out.extend_from_slice(s);
                                }
                            }
                        }
                    }
                }
            }
            let len = out.len();
            let bid = heap.alloc_id();
            heap.buffers.insert(bid, out);
            let id = heap.alloc_id();
            heap.typed_arrays.insert(
                id,
                TypedArrayData {
                    buffer_id: bid,
                    kind: TypedArrayKind::Uint8,
                    byte_offset: 0,
                    length: len,
                },
            );
            Ok(PolyValue::TypedArray(id))
        }
        "Buffer.byteLength" => {
            let s = args.first().map_or_else(String::new, |v| v.to_display_string());
            Ok(PolyValue::Int(s.len() as i64))
        }
        "crypto.getRandomValues" => {
            let Some(PolyValue::TypedArray(tid)) = args.first().cloned() else {
                return Err("TypeError: crypto.getRandomValues requires a TypedArray".to_string());
            };
            let Some(ta) = heap.typed_arrays.get(&tid).cloned() else {
                return Err("TypeError: invalid TypedArray".to_string());
            };
            let byte_len = ta.byte_len();
            let mut seed = {
                use std::hash::{BuildHasher, Hasher};
                let mut h = std::collections::hash_map::RandomState::new().build_hasher();
                h.write_u64(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0x9E37_79B9_7F4A_7C15),
                );
                h.write_u64(tid);
                h.finish()
            };
            if seed == 0 {
                seed = 0x5EED_CAFE_BABE_1234;
            }
            if let Some(buf) = heap.buffers.get_mut(&ta.buffer_id) {
                if let Some(slice) = buf.get_mut(ta.byte_offset..ta.byte_offset + byte_len) {
                    for b in slice.iter_mut() {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        *b = (seed & 0xFF) as u8;
                    }
                }
            }
            Ok(PolyValue::TypedArray(tid))
        }
        "String.fromCodePoint" => {
            let mut units = Vec::new();
            for a in args {
                let cp = a.to_f64() as u32;
                let ch = char::from_u32(cp)
                    .ok_or_else(|| format!("RangeError: Invalid code point {cp}"))?;
                let mut buf = [0u16; 2];
                units.extend_from_slice(ch.encode_utf16(&mut buf));
            }
            Ok(PolyValue::Str(PolyString::from_utf16_units(units)))
        }
        "Number.isSafeInteger" => Ok(PolyValue::Bool(match args.first() {
            Some(PolyValue::Int(n)) => n.abs() <= 9_007_199_254_740_991,
            Some(PolyValue::Float(f)) => f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0,
            _ => false,
        })),
        "Math.hypot" => {
            let sum_sq: f64 = args.iter().map(|a| { let x = a.to_f64(); x * x }).sum();
            Ok(PolyValue::Float(sum_sq.sqrt()))
        }
        "Math.atan2" => {
            let y = args.first().map_or(f64::NAN, |v| v.to_f64());
            let x = args.get(1).map_or(f64::NAN, |v| v.to_f64());
            Ok(PolyValue::Float(y.atan2(x)))
        }
        "Math.clz32" => {
            let n = args.first().map_or(0u32, |v| (v.to_f64() as i64) as u32);
            Ok(PolyValue::Int(n.leading_zeros() as i64))
        }
        "Math.fround" => {
            let f = args.first().map_or(f64::NAN, |v| (v.to_f64() as f32) as f64);
            Ok(PolyValue::Float(f))
        }
        "Math.asin" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().asin()))),
        "Math.acos" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().acos()))),
        "Math.atan" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().atan()))),
        "Math.acosh" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().acosh()))),
        "Math.asinh" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().asinh()))),
        "Math.atanh" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().atanh()))),
        "Math.cbrt" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().cbrt()))),
        "Math.expm1" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().exp_m1()))),
        "Math.log1p" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().ln_1p()))),
        "Math.log2" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().log2()))),
        "Math.log10" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().log10()))),
        "Math.sinh" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().sinh()))),
        "Math.cosh" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().cosh()))),
        "Math.tanh" => Ok(PolyValue::Float(args.first().map_or(f64::NAN, |v| v.to_f64().tanh()))),
        "defineProperty" | "Object.defineProperty" => {
            let Some(target) = args.first() else {
                return Err("TypeError: Object.defineProperty called on non-object".to_string());
            };
            let Some(key_v) = args.get(1) else {
                return Ok(target.clone());
            };
            let Some(desc) = args.get(2) else {
                return Err("TypeError: Property description must be an object".to_string());
            };
            let key = key_v.to_display_string();
            let val = heap.get_prop(desc, "value");
            let w_v = heap.get_prop(desc, "writable");
            let e_v = heap.get_prop(desc, "enumerable");
            let c_v = heap.get_prop(desc, "configurable");
            let get_v = heap.get_prop(desc, "get");
            let set_v = heap.get_prop(desc, "set");
            if let PolyValue::Object(oid) = target {
                if !matches!(w_v, PolyValue::Nil) || !matches!(e_v, PolyValue::Nil) || !matches!(c_v, PolyValue::Nil) {
                    let prev = heap.prop_attrs.get(&(*oid, key.clone())).copied().unwrap_or(0b111);
                    let w = if matches!(w_v, PolyValue::Nil) { (prev & 1) != 0 } else { w_v.is_truthy() };
                    let e = if matches!(e_v, PolyValue::Nil) { (prev & 2) != 0 } else { e_v.is_truthy() };
                    let c = if matches!(c_v, PolyValue::Nil) { (prev & 4) != 0 } else { c_v.is_truthy() };
                    let bits = (if w { 1 } else { 0 }) | (if e { 2 } else { 0 }) | (if c { 4 } else { 0 });
                    heap.prop_attrs.insert((*oid, key.clone()), bits);
                }
                if !matches!(get_v, PolyValue::Nil) || !matches!(set_v, PolyValue::Nil) {
                    let g = if matches!(get_v, PolyValue::Nil) { None } else { Some(get_v) };
                    let s = if matches!(set_v, PolyValue::Nil) { None } else { Some(set_v) };
                    heap.accessors.insert((*oid, key.clone()), (g, s));
                }
            }
            if !matches!(val, PolyValue::Nil) {
                let _ = heap.set_prop(target, &key, val);
            }
            Ok(target.clone())
        }
        "defineProperties" | "Object.defineProperties" => {
            if let (Some(target), Some(PolyValue::Object(props_id))) = (args.first(), args.get(1)) {
                let keys = heap
                    .objects
                    .get(props_id)
                    .map(|o| o.own_keys(&heap.shapes))
                    .unwrap_or_default();
                for k in keys {
                    let desc = heap.get_prop(&PolyValue::Object(*props_id), &k);
                    let _ = call_builtin(
                        heap,
                        "Object.defineProperty",
                        &[target.clone(), PolyValue::Str(PolyString::flat(k)), desc],
                    )?;
                }
                Ok(target.clone())
            } else {
                Err("TypeError: Object.defineProperties called on non-object".to_string())
            }
        }
        "getOwnPropertyDescriptor" | "Object.getOwnPropertyDescriptor" => {
            if let (Some(target), Some(key_v)) = (args.first(), args.get(1)) {
                let key = key_v.to_display_string();
                let own_val = match target {
                    PolyValue::Object(oid) => heap
                        .objects
                        .get(oid)
                        .and_then(|o| o.get(&heap.shapes, &key).cloned()),
                    PolyValue::Array(aid) if key == "length" => {
                        Some(PolyValue::Int(heap.arrays.get(aid).map_or(0, |a| a.len()) as i64))
                    }
                    PolyValue::Array(aid) => key
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| heap.arrays.get(aid).and_then(|a| a.get(i)))
                        .or_else(|| heap.array_props.get(&(*aid, key.clone())).cloned()),
                    PolyValue::Closure(_) | PolyValue::Builtin(_) => {
                        let oid = match target {
                            PolyValue::Closure(cl) => Some(heap.ensure_fn_props(cl)),
                            PolyValue::Builtin(b) => Some(heap.ensure_builtin_props(b)),
                            _ => None,
                        };
                        oid.and_then(|id| heap.objects.get(&id).and_then(|o| o.get(&heap.shapes, &key).cloned()))
                    }
                    _ => None,
                };
                let Some(val) = own_val else {
                    return Ok(PolyValue::Imm(ImmKind::JsUndefined, 0));
                };
                let (w, e, c) = match target {
                    PolyValue::Object(oid) => (
                        heap.is_object_writable(*oid, &key),
                        heap.is_object_enumerable(*oid, &key),
                        heap.is_object_configurable(*oid, &key),
                    ),
                    _ => (true, true, true),
                };
                let desc = heap.alloc_object(heap.js_prototypes.get("Object").copied());
                let _ = heap.set_prop(&PolyValue::Object(desc), "value", val);
                let _ = heap.set_prop(&PolyValue::Object(desc), "writable", PolyValue::Bool(w));
                let _ = heap.set_prop(&PolyValue::Object(desc), "enumerable", PolyValue::Bool(e));
                let _ = heap.set_prop(&PolyValue::Object(desc), "configurable", PolyValue::Bool(c));
                Ok(PolyValue::Object(desc))
            } else {
                Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
            }
        }
        "getOwnPropertyDescriptors" | "Object.getOwnPropertyDescriptors" => {
            let out = heap.alloc_object(heap.js_prototypes.get("Object").copied());
            if let Some(target @ PolyValue::Object(id)) = args.first() {
                let keys = heap
                    .objects
                    .get(id)
                    .map(|o| o.own_keys(&heap.shapes))
                    .unwrap_or_default();
                for k in keys {
                    let desc = call_builtin(
                        heap,
                        "Object.getOwnPropertyDescriptor",
                        &[target.clone(), PolyValue::Str(PolyString::flat(k.clone()))],
                    )?;
                    let _ = heap.set_prop(&PolyValue::Object(out), &k, desc);
                }
            }
            Ok(PolyValue::Object(out))
        }
        "getOwnPropertyNames" | "Object.getOwnPropertyNames" => {
            let keys = match args.first() {
                Some(PolyValue::Object(id)) => heap
                    .objects
                    .get(id)
                    .map(|o| o.own_keys(&heap.shapes))
                    .unwrap_or_default(),
                Some(PolyValue::Array(id)) => {
                    let mut ks: Vec<String> = (0..heap.arrays.get(id).map_or(0, |a| a.len()))
                        .map(|i| i.to_string())
                        .collect();
                    ks.push("length".to_string());
                    ks
                }
                _ => Vec::new(),
            };
            let vals = keys
                .into_iter()
                .map(|k| PolyValue::Str(PolyString::flat(k)))
                .collect();
            Ok(PolyValue::Array(heap.alloc_array(vals)))
        }
        "isExtensible" | "Object.isExtensible" => {
            let ext = match args.first() {
                Some(PolyValue::Object(id)) => heap.objects.get(id).is_some_and(|o| o.extensible),
                _ => false,
            };
            Ok(PolyValue::Bool(ext))
        }
        "preventExtensions" | "Object.preventExtensions" => {
            if let Some(PolyValue::Object(id)) = args.first() {
                if let Some(o) = heap.objects.get_mut(id) {
                    o.extensible = false;
                }
                return Ok(PolyValue::Object(*id));
            }
            Ok(args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)))
        }
        "seal" | "Object.seal" => {
            if let Some(PolyValue::Object(id)) = args.first() {
                if let Some(o) = heap.objects.get_mut(id) {
                    o.extensible = false;
                }
                heap.sealed_objs.insert(*id);
                return Ok(PolyValue::Object(*id));
            }
            Ok(args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)))
        }
        "isSealed" | "Object.isSealed" => {
            let sealed = match args.first() {
                Some(PolyValue::Object(id)) => {
                    heap.sealed_objs.contains(id)
                        || heap.objects.get(id).is_some_and(|o| o.frozen)
                }
                _ => true,
            };
            Ok(PolyValue::Bool(sealed))
        }
        "Object" => {
            if let Some(v @ (PolyValue::Object(_) | PolyValue::Array(_) | PolyValue::Closure(_))) = args.first() {
                Ok(v.clone())
            } else {
                Ok(PolyValue::Object(heap.alloc_object(heap.js_prototypes.get("Object").copied())))
            }
        }
        "Map" | "WeakMap" => {
            let ctor_oid = heap.ensure_builtin_props(name);
            let proto_id = match heap.get_prop(&PolyValue::Object(ctor_oid), "prototype") {
                PolyValue::Object(pid) => Some(pid),
                _ => None,
            };
            let id = heap.alloc_object(proto_id);
            let mut entries = Vec::new();
            if let Some(PolyValue::Array(aid)) = args.first() {
                for row in heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default() {
                    if let PolyValue::Array(rid) = row {
                        let pair = heap.arrays.get(&rid).map(|a| a.to_vec()).unwrap_or_default();
                        if let Some(k) = pair.first().cloned() {
                            let v = pair.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                            if let Some(slot) = entries.iter_mut().find(|(ek, _): &&mut (PolyValue, PolyValue)| same_value_zero(ek, &k)) {
                                slot.1 = v;
                            } else {
                                entries.push((k, v));
                            }
                        }
                    }
                }
            }
            heap.js_maps.insert(id, entries);
            Ok(PolyValue::Object(id))
        }
        "Set" | "WeakSet" => {
            let ctor_oid = heap.ensure_builtin_props(name);
            let proto_id = match heap.get_prop(&PolyValue::Object(ctor_oid), "prototype") {
                PolyValue::Object(pid) => Some(pid),
                _ => None,
            };
            let id = heap.alloc_object(proto_id);
            let mut items = Vec::new();
            if let Some(PolyValue::Array(aid)) = args.first() {
                for v in heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default() {
                    if !items.iter().any(|existing: &PolyValue| same_value_zero(existing, &v)) {
                        items.push(v);
                    }
                }
            }
            heap.js_sets.insert(id, items);
            Ok(PolyValue::Object(id))
        }
        "Date" => {
            let ctor_oid = heap.ensure_builtin_props("Date");
            let proto_id = match heap.get_prop(&PolyValue::Object(ctor_oid), "prototype") {
                PolyValue::Object(pid) => Some(pid),
                _ => None,
            };
            let id = heap.alloc_object(proto_id);
            let ms = match args.first() {
                None => std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as f64)
                    .unwrap_or(0.0),
                Some(v) => v.to_f64(),
            };
            heap.js_dates.insert(id, ms);
            Ok(PolyValue::Object(id))
        }
        "Date.now" => Ok(PolyValue::Float(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as f64)
                .unwrap_or(0.0),
        )),
        "DataView" => {
            let Some(PolyValue::ArrayBuffer(bid)) = args.first() else {
                return Err("TypeError: First argument to DataView constructor must be an ArrayBuffer".to_string());
            };
            let blen = heap.buffers.get(bid).map_or(0, |b| b.len());
            let off = args.get(1).map_or(0, |v| v.to_f64().max(0.0) as usize);
            if off > blen {
                return Err("RangeError: Start offset is outside the bounds of the buffer".to_string());
            }
            let len = args
                .get(2)
                .map_or(blen - off, |v| v.to_f64().max(0.0) as usize);
            if off + len > blen {
                return Err("RangeError: Invalid DataView length".to_string());
            }
            let id = heap.alloc_object(None);
            heap.js_dataviews.insert(
                id,
                DataViewData {
                    buffer_id: *bid,
                    byte_offset: off,
                    byte_length: len,
                },
            );
            Ok(PolyValue::Object(id))
        }
        "Promise" => {
            let pid = heap.event_loop.create_promise();
            if let Some(PolyValue::Closure(exec)) = args.first().cloned() {
                let res_id = heap.alloc_id();
                let rej_id = heap.alloc_id();
                let res_name = format!("__promise_res__:{pid}:{res_id}");
                let rej_name = format!("__promise_rej__:{pid}:{rej_id}");
                let cf = super::interp::InterpFrame::new(
                    std::sync::Arc::clone(&exec.proto),
                    exec.upvalues.clone(),
                    &[PolyValue::Builtin(res_name), PolyValue::Builtin(rej_name)],
                );
                if let Err(err) = super::interp::resume_frame(heap, cf) {
                    let js_err = heap.make_js_error(&err);
                    heap.event_loop.reject_promise(pid, js_err);
                }
            }
            Ok(PolyValue::Promise(pid))
        }
        "Promise.all" => {
            let items = match args.first() {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            let mut results = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    PolyValue::Promise(pid) => {
                        let _ = super::interp::drain_microtasks_exec(heap, 256);
                        if let Some(r) = heap.event_loop.promise_reason(pid) {
                            return Ok(PolyValue::Promise(heap.event_loop.rejected_promise(r)));
                        }
                        results.push(
                            heap.event_loop
                                .promise_value(pid)
                                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)),
                        );
                    }
                    other => results.push(other),
                }
            }
            let arr = PolyValue::Array(heap.alloc_array(results));
            Ok(PolyValue::Promise(heap.event_loop.resolved_promise(arr)))
        }
        "Promise.race" => {
            let items = match args.first() {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            let _ = super::interp::drain_microtasks_exec(heap, 256);
            for item in items {
                match item {
                    PolyValue::Promise(pid) => {
                        if let Some(v) = heap.event_loop.promise_value(pid) {
                            return Ok(PolyValue::Promise(heap.event_loop.resolved_promise(v)));
                        }
                        if let Some(r) = heap.event_loop.promise_reason(pid) {
                            return Ok(PolyValue::Promise(heap.event_loop.rejected_promise(r)));
                        }
                    }
                    other => return Ok(PolyValue::Promise(heap.event_loop.resolved_promise(other))),
                }
            }
            Ok(PolyValue::Promise(heap.event_loop.create_promise()))
        }
        "Promise.allSettled" => {
            let items = match args.first() {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            let _ = super::interp::drain_microtasks_exec(heap, 256);
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let obj = heap.alloc_object(heap.js_prototypes.get("Object").copied());
                match item {
                    PolyValue::Promise(pid) => {
                        if let Some(r) = heap.event_loop.promise_reason(pid) {
                            let _ = heap.set_prop(&PolyValue::Object(obj), "status", PolyValue::Str(PolyString::flat("rejected")));
                            let _ = heap.set_prop(&PolyValue::Object(obj), "reason", r);
                        } else {
                            let v = heap.event_loop.promise_value(pid).unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                            let _ = heap.set_prop(&PolyValue::Object(obj), "status", PolyValue::Str(PolyString::flat("fulfilled")));
                            let _ = heap.set_prop(&PolyValue::Object(obj), "value", v);
                        }
                    }
                    other => {
                        let _ = heap.set_prop(&PolyValue::Object(obj), "status", PolyValue::Str(PolyString::flat("fulfilled")));
                        let _ = heap.set_prop(&PolyValue::Object(obj), "value", other);
                    }
                }
                out.push(PolyValue::Object(obj));
            }
            let arr = PolyValue::Array(heap.alloc_array(out));
            Ok(PolyValue::Promise(heap.event_loop.resolved_promise(arr)))
        }
        "Promise.any" => {
            let items = match args.first() {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            let _ = super::interp::drain_microtasks_exec(heap, 256);
            for item in items {
                match item {
                    PolyValue::Promise(pid) => {
                        if let Some(v) = heap.event_loop.promise_value(pid) {
                            return Ok(PolyValue::Promise(heap.event_loop.resolved_promise(v)));
                        }
                    }
                    other => return Ok(PolyValue::Promise(heap.event_loop.resolved_promise(other))),
                }
            }
            let err = heap.make_js_error("AggregateError: All promises were rejected");
            Ok(PolyValue::Promise(heap.event_loop.rejected_promise(err)))
        }
        "Reflect.get" => {
            let Some(target) = args.first() else {
                return Err("TypeError: Reflect.get called on non-object".to_string());
            };
            let key = args.get(1).map_or_else(String::new, |v| v.to_display_string());
            Ok(heap.get_prop(target, &key))
        }
        "Reflect.set" => {
            let Some(target) = args.first() else {
                return Err("TypeError: Reflect.set called on non-object".to_string());
            };
            let key = args.get(1).map_or_else(String::new, |v| v.to_display_string());
            let val = args.get(2).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            Ok(PolyValue::Bool(heap.set_prop(target, &key, val).is_ok()))
        }
        "Reflect.has" => {
            let Some(target) = args.first() else {
                return Err("TypeError: Reflect.has called on non-object".to_string());
            };
            let key = args.get(1).map_or_else(String::new, |v| v.to_display_string());
            Ok(PolyValue::Bool(!matches!(heap.get_prop(target, &key), PolyValue::Nil)))
        }
        "Reflect.deleteProperty" => {
            let Some(PolyValue::Object(oid)) = args.first() else {
                return Err("TypeError: Reflect.deleteProperty called on non-object".to_string());
            };
            let key = args.get(1).map_or_else(String::new, |v| v.to_display_string());
            let shapes = &heap.shapes;
            let ok = heap
                .objects
                .get_mut(oid)
                .map(|o| o.delete(shapes, &key).unwrap_or(false))
                .unwrap_or(true);
            Ok(PolyValue::Bool(ok))
        }
        "Reflect.ownKeys" => call_builtin(heap, "Object.getOwnPropertyNames", args),
        "Reflect.getPrototypeOf" => call_builtin(heap, "Object.getPrototypeOf", args),
        "Reflect.setPrototypeOf" => {
            let _ = call_builtin(heap, "Object.setPrototypeOf", args)?;
            Ok(PolyValue::Bool(true))
        }
        "Reflect.defineProperty" => {
            Ok(PolyValue::Bool(call_builtin(heap, "Object.defineProperty", args).is_ok()))
        }
        "Reflect.getOwnPropertyDescriptor" => call_builtin(heap, "Object.getOwnPropertyDescriptor", args),
        "Reflect.isExtensible" => call_builtin(heap, "Object.isExtensible", args),
        "Reflect.preventExtensions" => {
            let _ = call_builtin(heap, "Object.preventExtensions", args)?;
            Ok(PolyValue::Bool(true))
        }
        "Reflect.apply" => {
            let Some(target) = args.first() else {
                return Err("TypeError: Reflect.apply target is not callable".to_string());
            };
            let this_arg = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let call_args = match args.get(2) {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            match target {
                PolyValue::Closure(cl) => {
                    let cf = super::interp::InterpFrame::with_this(
                        std::sync::Arc::clone(&cl.proto),
                        cl.upvalues.clone(),
                        &call_args,
                        this_arg,
                    );
                    super::interp::resume_frame(heap, cf)
                }
                PolyValue::Builtin(bname) => call_builtin_with_this(heap, bname, &this_arg, &call_args),
                _ => Err("TypeError: Reflect.apply target is not callable".to_string()),
            }
        }
        "Reflect.construct" => {
            let Some(target) = args.first() else {
                return Err("TypeError: Reflect.construct target is not a constructor".to_string());
            };
            let ctor_args = match args.get(1) {
                Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                _ => Vec::new(),
            };
            let new_target = args.get(2).unwrap_or(target);
            match new_target {
                PolyValue::Closure(_) | PolyValue::Builtin(_) => {}
                _ => return Err("TypeError: newTarget is not a constructor".to_string()),
            }
            match target {
                PolyValue::Closure(cl) => {
                    let fn_oid = heap.ensure_fn_props(cl);
                    let proto_id = match heap.get_prop(&PolyValue::Object(fn_oid), "prototype") {
                        PolyValue::Object(pid) => Some(pid),
                        _ => None,
                    };
                    let obj_id = heap.alloc_object(proto_id);
                    let inst = PolyValue::Object(obj_id);
                    let cf = super::interp::InterpFrame::with_this(
                        std::sync::Arc::clone(&cl.proto),
                        cl.upvalues.clone(),
                        &ctor_args,
                        inst.clone(),
                    );
                    match super::interp::resume_frame(heap, cf)? {
                        ret @ (PolyValue::Object(_) | PolyValue::Array(_) | PolyValue::Closure(_)) => Ok(ret),
                        _ => Ok(inst),
                    }
                }
                PolyValue::Builtin(bname) => construct_builtin(heap, bname, &ctor_args),
                _ => Err("TypeError: Reflect.construct target is not a constructor".to_string()),
            }
        }
        "Object.getOwnPropertySymbols" => Ok(PolyValue::Array(heap.alloc_array(Vec::new()))),
        "ArrayBuffer.isView" => Ok(PolyValue::Bool(match args.first() {
            Some(PolyValue::TypedArray(_)) => true,
            Some(PolyValue::Object(oid)) => heap.js_dataviews.contains_key(oid),
            _ => false,
        })),
        "Date.UTC" => Ok(PolyValue::Float(0.0)),
        "Date.parse" => Ok(PolyValue::Float(f64::NAN)),
        _ if name.starts_with("__promise_res__:") => {
            if let Some(pid) = name.split(':').nth(1).and_then(|s| s.parse::<u64>().ok()) {
                let val = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                heap.event_loop.resolve_promise(pid, val);
                super::notify_pending_async_work(1);
            }
            Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
        }
        _ if name.starts_with("__promise_rej__:") => {
            if let Some(pid) = name.split(':').nth(1).and_then(|s| s.parse::<u64>().ok()) {
                let reason = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                heap.event_loop.reject_promise(pid, reason);
                super::notify_pending_async_work(1);
            }
            Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
        }
        "ArrayBuffer" => {
            let len = args.first().map_or(0.0, |v| v.to_f64());
            if !len.is_finite() || len < 0.0 || len > 16_777_216.0 {
                return Err("RangeError: Invalid array buffer length".to_string());
            }
            Ok(PolyValue::ArrayBuffer(heap.alloc_buffer(len as usize)))
        }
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
        "Number.isNaN" => Ok(PolyValue::Bool(matches!(
            args.first(),
            Some(PolyValue::Float(f)) if f.is_nan()
        ))),
        "Number.isFinite" => Ok(PolyValue::Bool(match args.first() {
            Some(PolyValue::Int(_)) => true,
            Some(PolyValue::Float(f)) => f.is_finite(),
            _ => false,
        })),
        "isNaN" => Ok(PolyValue::Bool(
            args.first().map_or(true, |v| v.to_f64().is_nan()),
        )),
        "isFinite" => Ok(PolyValue::Bool(
            args.first().is_some_and(|v| v.to_f64().is_finite()),
        )),
        "parseInt" => {
            let s = args.first().map_or_else(String::new, |v| v.to_display_string());
            let trimmed = s.trim_start();
            let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
                (true, r)
            } else if let Some(r) = trimmed.strip_prefix('+') {
                (false, r)
            } else {
                (false, trimmed)
            };
            let mut radix = args.get(1).map_or(0i32, |v| v.to_f64() as i32);
            let body = if (radix == 0 || radix == 16)
                && (rest.starts_with("0x") || rest.starts_with("0X"))
            {
                radix = 16;
                &rest[2..]
            } else {
                if radix == 0 {
                    radix = 10;
                }
                rest
            };
            if !(2..=36).contains(&radix) {
                return Ok(PolyValue::Float(f64::NAN));
            }
            let digits: String = body
                .chars()
                .take_while(|c| c.is_digit(radix as u32))
                .collect();
            if digits.is_empty() {
                return Ok(PolyValue::Float(f64::NAN));
            }
            match i64::from_str_radix(&digits, radix as u32) {
                Ok(n) => Ok(PolyValue::Int(if neg { -n } else { n })),
                Err(_) => Ok(PolyValue::Float(f64::NAN)),
            }
        }
        "parseFloat" => {
            let s = args.first().map_or_else(String::new, |v| v.to_display_string());
            let trimmed = s.trim_start();
            let f = trimmed.parse::<f64>().unwrap_or(f64::NAN);
            if f.is_finite() && f.fract() == 0.0 && !(f == 0.0 && f.is_sign_negative()) && f.abs() < 9e15 {
                Ok(PolyValue::Int(f as i64))
            } else {
                Ok(PolyValue::Float(f))
            }
        }
        "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError" | "URIError"
        | "EvalError" | "AggregateError" => {
            let msg = if name == "AggregateError" {
                args.get(1).map_or_else(String::new, |v| v.to_display_string())
            } else {
                args.first().map_or_else(String::new, |v| v.to_display_string())
            };
            Ok(heap.make_js_error(&format!("{name}: {msg}")))
        }
        "Promise.resolve" => {
            let val = args
                .first()
                .cloned()
                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let pid = heap.event_loop.resolved_promise(val);
            Ok(PolyValue::Promise(pid))
        }
        "Promise.reject" => {
            let reason = args
                .first()
                .cloned()
                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let pid = heap.event_loop.rejected_promise(reason);
            Ok(PolyValue::Promise(pid))
        }
        "Proxy.revocable" => {
            let target = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let handler = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let proxy = construct_builtin(heap, "Proxy", &[target, handler])?;
            let proxy_id = match proxy {
                PolyValue::Object(id) => id,
                _ => return Err("TypeError: Cannot create proxy with a non-object".to_string()),
            };
            let out = heap.alloc_object(None);
            let _ = heap.set_prop(&PolyValue::Object(out), "proxy", proxy);
            let rev_name = format!("__proxy_revoke__:{proxy_id}");
            let _ = heap.set_prop(&PolyValue::Object(out), "revoke", PolyValue::Builtin(rev_name));
            Ok(PolyValue::Object(out))
        }
        name if name.starts_with("__proxy_revoke__:") => {
            if let Ok(pid) = name["__proxy_revoke__:".len()..].parse::<u64>() {
                heap.js_proxies.remove(&pid);
                heap.objects.remove(&pid);
            }
            Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
        }
        "queueMicrotask" => {
            if let Some(cb) = args.first().cloned() {
                heap.event_loop.queue_microtask_cb("queueMicrotask", cb);
                super::notify_pending_async_work(1);
            }
            Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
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
            let len_f = args.first().map_or(0.0, |v| v.to_f64());
            if !len_f.is_finite() || len_f < 0.0 || len_f > 16_777_216.0 {
                return Err("RangeError: Invalid array buffer length".to_string());
            }
            Ok(PolyValue::ArrayBuffer(heap.alloc_buffer(len_f as usize)))
        }
        name if TypedArrayKind::from_ctor_name(name).is_some() => {
            let kind = TypedArrayKind::from_ctor_name(name).unwrap();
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
                Some(PolyValue::Array(aid)) => {
                    let items = heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default();
                    let len = items.len();
                    let bid = heap.alloc_buffer(len * kind.elem_bytes());
                    let id = heap.alloc_id();
                    heap.typed_arrays.insert(
                        id,
                        TypedArrayData {
                            buffer_id: bid,
                            kind,
                            byte_offset: 0,
                            length: len,
                        },
                    );
                    for (i, item) in items.into_iter().enumerate() {
                        typed_array_set(heap, id, i, item);
                    }
                    return Ok(PolyValue::TypedArray(id));
                }
                _ => {
                    let len_f = args.first().map_or(0.0, |v| v.to_f64());
                    if !len_f.is_finite() || len_f < 0.0 || len_f > 16_777_216.0 {
                        return Err("RangeError: Invalid typed array length".to_string());
                    }
                    let len = len_f as usize;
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
        "Proxy" => {
            let target = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let handler = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
            let is_obj = |v: &PolyValue| {
                matches!(
                    v,
                    PolyValue::Object(_)
                        | PolyValue::Array(_)
                        | PolyValue::Closure(_)
                        | PolyValue::Builtin(_)
                        | PolyValue::RegExp(_)
                        | PolyValue::Promise(_)
                        | PolyValue::ArrayBuffer(_)
                        | PolyValue::TypedArray(_)
                )
            };
            if !is_obj(&target) || !is_obj(&handler) {
                return Err("TypeError: Cannot create proxy with a non-object as target or handler".to_string());
            }
            let pid = heap.alloc_object(None);
            heap.js_proxies.insert(pid, (target, handler));
            Ok(PolyValue::Object(pid))
        }
        "RegExp" => {
            let (pat, inherited_flags) = match args.first() {
                None | Some(PolyValue::Nil) | Some(PolyValue::Imm(ImmKind::JsUndefined, _)) => {
                    (String::new(), None)
                }
                Some(PolyValue::RegExp(rid)) => heap
                    .regexps
                    .get(rid)
                    .map_or_else(|| (String::new(), None), |r| (r.pattern.clone(), Some(r.flags.clone()))),
                Some(v) => (v.to_display_string(), None),
            };
            let flags = match args.get(1) {
                None | Some(PolyValue::Nil) | Some(PolyValue::Imm(ImmKind::JsUndefined, _)) => {
                    inherited_flags.unwrap_or_default()
                }
                Some(v) => v.to_display_string(),
            };
            Ok(PolyValue::RegExp(heap.alloc_regexp(&pat, &flags)?))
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
    if let PolyValue::Object(oid) = receiver {
        if heap.js_maps.contains_key(oid) {
            return match method {
                "get" => {
                    let key = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let val = heap.js_maps.get(oid).and_then(|m| {
                        m.iter().find(|(k, _)| same_value_zero(k, &key)).map(|(_, v)| v.clone())
                    });
                    Ok(val.unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)))
                }
                "has" => {
                    let key = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let hit = heap.js_maps.get(oid).is_some_and(|m| m.iter().any(|(k, _)| same_value_zero(k, &key)));
                    Ok(PolyValue::Bool(hit))
                }
                "set" => {
                    let key = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let val = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    if let Some(m) = heap.js_maps.get_mut(oid) {
                        if let Some(slot) = m.iter_mut().find(|(k, _)| same_value_zero(k, &key)) {
                            slot.1 = val;
                        } else {
                            m.push((key, val));
                        }
                    }
                    Ok(receiver.clone())
                }
                "delete" => {
                    let key = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let removed = heap.js_maps.get_mut(oid).is_some_and(|m| {
                        if let Some(pos) = m.iter().position(|(k, _)| same_value_zero(k, &key)) {
                            m.remove(pos);
                            true
                        } else {
                            false
                        }
                    });
                    Ok(PolyValue::Bool(removed))
                }
                "clear" => {
                    if let Some(m) = heap.js_maps.get_mut(oid) {
                        m.clear();
                    }
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "keys" => {
                    let keys: Vec<PolyValue> = heap
                        .js_maps
                        .get(oid)
                        .map(|m| m.iter().map(|(k, _)| k.clone()).collect())
                        .unwrap_or_default();
                    Ok(PolyValue::Array(heap.alloc_array(keys)))
                }
                "values" => {
                    let vals: Vec<PolyValue> = heap
                        .js_maps
                        .get(oid)
                        .map(|m| m.iter().map(|(_, v)| v.clone()).collect())
                        .unwrap_or_default();
                    Ok(PolyValue::Array(heap.alloc_array(vals)))
                }
                "entries" => {
                    let raw = heap.js_maps.get(oid).cloned().unwrap_or_default();
                    let pairs: Vec<PolyValue> = raw
                        .into_iter()
                        .map(|(k, v)| PolyValue::Array(heap.alloc_array(vec![k, v])))
                        .collect();
                    Ok(PolyValue::Array(heap.alloc_array(pairs)))
                }
                "toString" => Ok(PolyValue::Str(PolyString::flat("[object Map]"))),
                other => Err(format!("TypeError: Map.prototype.{other} is not a function")),
            };
        }
        if heap.js_sets.contains_key(oid) {
            return match method {
                "add" => {
                    let val = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    if let Some(s) = heap.js_sets.get_mut(oid) {
                        if !s.iter().any(|existing| same_value_zero(existing, &val)) {
                            s.push(val);
                        }
                    }
                    Ok(receiver.clone())
                }
                "has" => {
                    let val = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let hit = heap.js_sets.get(oid).is_some_and(|s| s.iter().any(|v| same_value_zero(v, &val)));
                    Ok(PolyValue::Bool(hit))
                }
                "delete" => {
                    let val = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                    let removed = heap.js_sets.get_mut(oid).is_some_and(|s| {
                        if let Some(pos) = s.iter().position(|v| same_value_zero(v, &val)) {
                            s.remove(pos);
                            true
                        } else {
                            false
                        }
                    });
                    Ok(PolyValue::Bool(removed))
                }
                "clear" => {
                    if let Some(s) = heap.js_sets.get_mut(oid) {
                        s.clear();
                    }
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "keys" | "values" => {
                    let vals = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    Ok(PolyValue::Array(heap.alloc_array(vals)))
                }
                "entries" => {
                    let raw = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    let pairs: Vec<PolyValue> = raw
                        .into_iter()
                        .map(|v| PolyValue::Array(heap.alloc_array(vec![v.clone(), v])))
                        .collect();
                    Ok(PolyValue::Array(heap.alloc_array(pairs)))
                }
                "toString" => Ok(PolyValue::Str(PolyString::flat("[object Set]"))),
                "union" => {
                    let mut out = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    if let Some(PolyValue::Object(other_id)) = args.first() {
                        for v in heap.js_sets.get(other_id).cloned().unwrap_or_default() {
                            if !out.iter().any(|e| same_value_zero(e, &v)) {
                                out.push(v);
                            }
                        }
                    }
                    let new_id = heap.alloc_object(heap.js_prototypes.get("Set").copied());
                    heap.js_sets.insert(new_id, out);
                    Ok(PolyValue::Object(new_id))
                }
                "intersection" => {
                    let a = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    let b = match args.first() {
                        Some(PolyValue::Object(other_id)) => heap.js_sets.get(other_id).cloned().unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    let out: Vec<PolyValue> = a.into_iter().filter(|v| b.iter().any(|bv| same_value_zero(v, bv))).collect();
                    let new_id = heap.alloc_object(heap.js_prototypes.get("Set").copied());
                    heap.js_sets.insert(new_id, out);
                    Ok(PolyValue::Object(new_id))
                }
                "difference" => {
                    let a = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    let b = match args.first() {
                        Some(PolyValue::Object(other_id)) => heap.js_sets.get(other_id).cloned().unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    let out: Vec<PolyValue> = a.into_iter().filter(|v| !b.iter().any(|bv| same_value_zero(v, bv))).collect();
                    let new_id = heap.alloc_object(heap.js_prototypes.get("Set").copied());
                    heap.js_sets.insert(new_id, out);
                    Ok(PolyValue::Object(new_id))
                }
                "isSubsetOf" => {
                    let a = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    let b = match args.first() {
                        Some(PolyValue::Object(other_id)) => heap.js_sets.get(other_id).cloned().unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    Ok(PolyValue::Bool(a.iter().all(|v| b.iter().any(|bv| same_value_zero(v, bv)))))
                }
                "isSupersetOf" => {
                    let a = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    let b = match args.first() {
                        Some(PolyValue::Object(other_id)) => heap.js_sets.get(other_id).cloned().unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    Ok(PolyValue::Bool(b.iter().all(|v| a.iter().any(|av| same_value_zero(av, v)))))
                }
                "isDisjointFrom" => {
                    let a = heap.js_sets.get(oid).cloned().unwrap_or_default();
                    let b = match args.first() {
                        Some(PolyValue::Object(other_id)) => heap.js_sets.get(other_id).cloned().unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    Ok(PolyValue::Bool(!a.iter().any(|v| b.iter().any(|bv| same_value_zero(v, bv)))))
                }
                other => Err(format!("TypeError: Set.prototype.{other} is not a function")),
            };
        }
        if let Some(&ms) = heap.js_dates.get(oid) {
            return match method {
                "getTime" | "valueOf" => Ok(PolyValue::Float(ms)),
                "setTime" => {
                    let next = args.first().map_or(f64::NAN, |v| v.to_f64());
                    heap.js_dates.insert(*oid, next);
                    Ok(PolyValue::Float(next))
                }
                "getTimezoneOffset" => Ok(PolyValue::Int(0)),
                "toISOString" | "toString" | "toUTCString" => {
                    if !ms.is_finite() {
                        return Err("RangeError: Invalid time value".to_string());
                    }
                    Ok(PolyValue::Str(PolyString::flat(format!("{ms:.0}"))))
                }
                other => Err(format!("TypeError: Date.prototype.{other} is not a function")),
            };
        }
        if let Some(dv) = heap.js_dataviews.get(oid).cloned() {
            let dv_range = |raw_off: Option<&PolyValue>, width: usize| -> Result<(usize, usize), String> {
                let f = raw_off.map_or(0.0, |v| v.to_f64());
                if !f.is_finite() || f < 0.0 || f > (usize::MAX as f64) {
                    return Err("RangeError: Offset is outside the bounds of the DataView".to_string());
                }
                let rel = f.trunc() as usize;
                let end_rel = rel
                    .checked_add(width)
                    .ok_or_else(|| "RangeError: Offset is outside the bounds of the DataView".to_string())?;
                if end_rel > dv.byte_length {
                    return Err("RangeError: Offset is outside the bounds of the DataView".to_string());
                }
                let abs_start = dv
                    .byte_offset
                    .checked_add(rel)
                    .ok_or_else(|| "RangeError: Offset is outside the bounds of the DataView".to_string())?;
                let abs_end = abs_start
                    .checked_add(width)
                    .ok_or_else(|| "RangeError: Offset is outside the bounds of the DataView".to_string())?;
                Ok((abs_start, abs_end))
            };
            let oob = || "RangeError: Offset is outside the bounds of the DataView".to_string();
            let le_flag = |idx: usize| args.get(idx).is_some_and(|v| v.is_truthy());
            return match method {
                "getUint8" => {
                    let (s, e) = dv_range(args.first(), 1)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    Ok(PolyValue::Int(b[0] as i64))
                }
                "setUint8" => {
                    let (s, e) = dv_range(args.first(), 1)?;
                    let val = (args.get(1).map_or(0.0, |v| v.to_f64()) as i64) as u8;
                    let buf = heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?;
                    buf[0] = val;
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getInt8" => {
                    let (s, e) = dv_range(args.first(), 1)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    Ok(PolyValue::Int((b[0] as i8) as i64))
                }
                "setInt8" => {
                    let (s, e) = dv_range(args.first(), 1)?;
                    let val = (args.get(1).map_or(0.0, |v| v.to_f64()) as i64 as i8) as u8;
                    let buf = heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?;
                    buf[0] = val;
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getInt16" => {
                    let (s, e) = dv_range(args.first(), 2)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let arr = [b[0], b[1]];
                    Ok(PolyValue::Int((if le_flag(1) { i16::from_le_bytes(arr) } else { i16::from_be_bytes(arr) }) as i64))
                }
                "setInt16" => {
                    let (s, e) = dv_range(args.first(), 2)?;
                    let val = args.get(1).map_or(0.0, |v| v.to_f64()) as i64 as i16;
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getUint16" => {
                    let (s, e) = dv_range(args.first(), 2)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let arr = [b[0], b[1]];
                    Ok(PolyValue::Int((if le_flag(1) { u16::from_le_bytes(arr) } else { u16::from_be_bytes(arr) }) as i64))
                }
                "setUint16" => {
                    let (s, e) = dv_range(args.first(), 2)?;
                    let val = args.get(1).map_or(0.0, |v| v.to_f64()) as i64 as u16;
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getInt32" => {
                    let (s, e) = dv_range(args.first(), 4)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let arr = [b[0], b[1], b[2], b[3]];
                    Ok(PolyValue::Int((if le_flag(1) { i32::from_le_bytes(arr) } else { i32::from_be_bytes(arr) }) as i64))
                }
                "setInt32" => {
                    let (s, e) = dv_range(args.first(), 4)?;
                    let val = args.get(1).map_or(0.0, |v| v.to_f64()) as i64 as i32;
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getUint32" => {
                    let (s, e) = dv_range(args.first(), 4)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let arr = [b[0], b[1], b[2], b[3]];
                    Ok(PolyValue::Int((if le_flag(1) { u32::from_le_bytes(arr) } else { u32::from_be_bytes(arr) }) as i64))
                }
                "setUint32" => {
                    let (s, e) = dv_range(args.first(), 4)?;
                    let val = args.get(1).map_or(0.0, |v| v.to_f64()) as i64 as u32;
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getFloat32" => {
                    let (s, e) = dv_range(args.first(), 4)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let arr = [b[0], b[1], b[2], b[3]];
                    Ok(PolyValue::Float((if le_flag(1) { f32::from_le_bytes(arr) } else { f32::from_be_bytes(arr) }) as f64))
                }
                "setFloat32" => {
                    let (s, e) = dv_range(args.first(), 4)?;
                    let val = args.get(1).map_or(0.0, |v| v.to_f64()) as f32;
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getFloat64" => {
                    let (s, e) = dv_range(args.first(), 8)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let mut arr = [0u8; 8];
                    arr.copy_from_slice(b);
                    Ok(PolyValue::Float(if le_flag(1) { f64::from_le_bytes(arr) } else { f64::from_be_bytes(arr) }))
                }
                "setFloat64" => {
                    let (s, e) = dv_range(args.first(), 8)?;
                    let val = args.get(1).map_or(0.0, |v| v.to_f64());
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getBigInt64" => {
                    let (s, e) = dv_range(args.first(), 8)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let mut arr = [0u8; 8];
                    arr.copy_from_slice(b);
                    Ok(PolyValue::Int(if le_flag(1) { i64::from_le_bytes(arr) } else { i64::from_be_bytes(arr) }))
                }
                "setBigInt64" => {
                    let (s, e) = dv_range(args.first(), 8)?;
                    let val = args.get(1).map_or(0i64, |v| v.to_f64() as i64);
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                "getBigUint64" => {
                    let (s, e) = dv_range(args.first(), 8)?;
                    let b = heap.buffers.get(&dv.buffer_id).and_then(|buf| buf.get(s..e)).ok_or_else(oob)?;
                    let mut arr = [0u8; 8];
                    arr.copy_from_slice(b);
                    Ok(PolyValue::Float((if le_flag(1) { u64::from_le_bytes(arr) } else { u64::from_be_bytes(arr) }) as f64))
                }
                "setBigUint64" => {
                    let (s, e) = dv_range(args.first(), 8)?;
                    let val = args.get(1).map_or(0u64, |v| v.to_f64().max(0.0) as u64);
                    let bytes = if le_flag(2) { val.to_le_bytes() } else { val.to_be_bytes() };
                    heap.buffers.get_mut(&dv.buffer_id).and_then(|b| b.get_mut(s..e)).ok_or_else(oob)?.copy_from_slice(&bytes);
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
                other => Err(format!("TypeError: DataView.prototype.{other} is not a function")),
            };
        }
    }
    if let PolyValue::TypedArray(tid) = receiver {
        let tid = *tid;
        let Some(ta) = heap.typed_arrays.get(&tid).cloned() else {
            return Err("TypeError: invalid TypedArray".to_string());
        };
        return match method {
            "fill" => {
                let val = args.first().cloned().unwrap_or(PolyValue::Int(0));
                let len = ta.length as isize;
                let norm = |idx: isize| if idx < 0 { (len + idx).max(0) as usize } else { idx.min(len) as usize };
                let start = norm(args.get(1).map_or(0, |v| v.to_f64() as isize));
                let end = norm(args.get(2).map_or(len, |v| v.to_f64() as isize));
                for i in start..end {
                    typed_array_set(heap, tid, i, val.clone());
                }
                Ok(PolyValue::TypedArray(tid))
            }
            "subarray" => {
                let len = ta.length as isize;
                let norm = |idx: isize| if idx < 0 { (len + idx).max(0) as usize } else { idx.min(len) as usize };
                let start = norm(args.first().map_or(0, |v| v.to_f64() as isize));
                let end = norm(args.get(1).map_or(len, |v| v.to_f64() as isize));
                let sub_len = end.saturating_sub(start);
                let new_id = heap.alloc_id();
                heap.typed_arrays.insert(
                    new_id,
                    TypedArrayData {
                        buffer_id: ta.buffer_id,
                        kind: ta.kind,
                        byte_offset: ta.byte_offset + start * ta.kind.elem_bytes(),
                        length: sub_len,
                    },
                );
                Ok(PolyValue::TypedArray(new_id))
            }
            "slice" => {
                let len = ta.length as isize;
                let norm = |idx: isize| if idx < 0 { (len + idx).max(0) as usize } else { idx.min(len) as usize };
                let start = norm(args.first().map_or(0, |v| v.to_f64() as isize));
                let end = norm(args.get(1).map_or(len, |v| v.to_f64() as isize));
                let sub_len = end.saturating_sub(start);
                let new_bid = heap.alloc_buffer(sub_len * ta.kind.elem_bytes());
                let new_id = heap.alloc_id();
                heap.typed_arrays.insert(
                    new_id,
                    TypedArrayData {
                        buffer_id: new_bid,
                        kind: ta.kind,
                        byte_offset: 0,
                        length: sub_len,
                    },
                );
                for i in 0..sub_len {
                    if let Some(v) = typed_array_get(heap, tid, start + i) {
                        typed_array_set(heap, new_id, i, v);
                    }
                }
                Ok(PolyValue::TypedArray(new_id))
            }
            "at" => {
                let idx = args.first().map_or(0, |v| v.to_f64() as isize);
                let norm = if idx < 0 { ta.length as isize + idx } else { idx };
                if norm >= 0 && (norm as usize) < ta.length {
                    Ok(typed_array_get(heap, tid, norm as usize).unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)))
                } else {
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
            }
            "join" => {
                let sep = args.first().map_or_else(|| ",".to_string(), |v| v.to_display_string());
                let parts: Vec<String> = (0..ta.length)
                    .filter_map(|i| typed_array_get(heap, tid, i).map(|v| v.to_display_string()))
                    .collect();
                Ok(PolyValue::Str(PolyString::flat(parts.join(&sep))))
            }
            "toString" => {
                if let Some(enc) = args.first().map(|v| v.to_display_string().to_ascii_lowercase()) {
                    if let Some(buf) = heap.buffers.get(&ta.buffer_id) {
                        if let Some(slice) = buf.get(ta.byte_offset..ta.byte_offset + ta.byte_len()) {
                            return match enc.as_str() {
                                "latin1" | "binary" => {
                                    let s: String = slice.iter().map(|&b| b as char).collect();
                                    Ok(PolyValue::Str(PolyString::flat(s)))
                                }
                                "utf8" | "utf-8" => Ok(PolyValue::Str(PolyString::flat(
                                    String::from_utf8_lossy(slice).into_owned(),
                                ))),
                                "hex" => {
                                    let mut s = String::with_capacity(slice.len() * 2);
                                    for &b in slice {
                                        s.push_str(&format!("{b:02x}"));
                                    }
                                    Ok(PolyValue::Str(PolyString::flat(s)))
                                }
                                _ => Ok(PolyValue::Str(PolyString::flat(
                                    String::from_utf8_lossy(slice).into_owned(),
                                ))),
                            };
                        }
                    }
                }
                let parts: Vec<String> = (0..ta.length)
                    .filter_map(|i| typed_array_get(heap, tid, i).map(|v| v.to_display_string()))
                    .collect();
                Ok(PolyValue::Str(PolyString::flat(parts.join(","))))
            }
            "includes" => {
                let needle = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                let hit = (0..ta.length).any(|i| typed_array_get(heap, tid, i).is_some_and(|v| same_value_zero(&v, &needle)));
                Ok(PolyValue::Bool(hit))
            }
            "indexOf" => {
                let needle = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                let idx = (0..ta.length)
                    .position(|i| typed_array_get(heap, tid, i).is_some_and(|v| v.strict_eq(&needle)))
                    .map_or(-1i64, |i| i as i64);
                Ok(PolyValue::Int(idx))
            }
            "set" => {
                let off = args.get(1).map_or(0, |v| v.to_f64().max(0.0) as usize);
                let src_vals: Vec<PolyValue> = match args.first() {
                    Some(PolyValue::Array(aid)) => heap.arrays.get(aid).map(|a| a.to_vec()).unwrap_or_default(),
                    Some(PolyValue::TypedArray(stid)) => {
                        let slen = heap.typed_arrays.get(stid).map_or(0, |t| t.length);
                        (0..slen).filter_map(|i| typed_array_get(heap, *stid, i)).collect()
                    }
                    _ => Vec::new(),
                };
                if off + src_vals.len() > ta.length {
                    return Err("RangeError: offset is out of bounds".to_string());
                }
                for (i, v) in src_vals.into_iter().enumerate() {
                    typed_array_set(heap, tid, off + i, v);
                }
                Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
            }
            other => Err(format!("TypeError: TypedArray.prototype.{other} is not a function")),
        };
    }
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
            "shift" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                if items.is_empty() {
                    return Ok(PolyValue::Imm(ImmKind::JsUndefined, 0));
                }
                let first = items.remove(0);
                heap.arrays.insert(*id, JsArrayData::from_values(items));
                Ok(first)
            }
            "unshift" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let mut next = args.to_vec();
                next.append(&mut items);
                let len = next.len();
                heap.arrays.insert(*id, JsArrayData::from_values(next));
                Ok(PolyValue::Int(len as i64))
            }
            "at" => {
                let items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let idx = args.first().map_or(0, |v| v.to_f64() as isize);
                let norm = if idx < 0 { items.len() as isize + idx } else { idx };
                if norm >= 0 && (norm as usize) < items.len() {
                    Ok(items[norm as usize].clone())
                } else {
                    Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                }
            }
            "slice" => {
                let items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let len = items.len() as isize;
                let norm = |idx: isize| {
                    if idx < 0 { (len + idx).max(0) as usize } else { idx.min(len) as usize }
                };
                let start = norm(args.first().map_or(0, |v| v.to_f64() as isize));
                let end = norm(args.get(1).map_or(len, |v| v.to_f64() as isize));
                let sliced = if start < end { items[start..end].to_vec() } else { Vec::new() };
                Ok(PolyValue::Array(heap.alloc_array(sliced)))
            }
            "concat" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                for a in args {
                    if let PolyValue::Array(oid) = a {
                        if let Some(other) = heap.arrays.get(oid) {
                            items.extend(other.to_vec());
                            continue;
                        }
                    }
                    items.push(a.clone());
                }
                Ok(PolyValue::Array(heap.alloc_array(items)))
            }
            "reverse" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                items.reverse();
                heap.arrays.insert(*id, JsArrayData::from_values(items));
                Ok(PolyValue::Array(*id))
            }
            "toReversed" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                items.reverse();
                Ok(PolyValue::Array(heap.alloc_array(items)))
            }
            "toSorted" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                items.sort_by(|a, b| a.to_display_string().cmp(&b.to_display_string()));
                Ok(PolyValue::Array(heap.alloc_array(items)))
            }
            "with" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let idx = args.first().map_or(0, |v| v.to_f64() as isize);
                let norm = if idx < 0 { items.len() as isize + idx } else { idx };
                if norm < 0 || (norm as usize) >= items.len() {
                    return Err("RangeError: invalid index in Array.prototype.with".to_string());
                }
                items[norm as usize] = args.get(1).cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                Ok(PolyValue::Array(heap.alloc_array(items)))
            }
            "flat" => {
                let items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let mut out = Vec::new();
                for item in items {
                    if let PolyValue::Array(sub) = item {
                        if let Some(sub_a) = heap.arrays.get(&sub) {
                            out.extend(sub_a.to_vec());
                            continue;
                        }
                    }
                    out.push(item);
                }
                Ok(PolyValue::Array(heap.alloc_array(out)))
            }
            "indexOf" => {
                let needle = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                let pos = heap
                    .arrays
                    .get(id)
                    .and_then(|a| a.to_vec().iter().position(|x| x.strict_eq(&needle)))
                    .map_or(-1i64, |i| i as i64);
                Ok(PolyValue::Int(pos))
            }
            "lastIndexOf" => {
                let needle = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                let pos = heap
                    .arrays
                    .get(id)
                    .and_then(|a| a.to_vec().iter().rposition(|x| x.strict_eq(&needle)))
                    .map_or(-1i64, |i| i as i64);
                Ok(PolyValue::Int(pos))
            }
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
                    .is_some_and(|a| a.to_vec().iter().any(|x| same_value_zero(x, &needle)));
                Ok(PolyValue::Bool(hit))
            }
            "splice" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let len = items.len() as isize;
                let start = args.first().map_or(0, |v| {
                    let s = v.to_f64() as isize;
                    if s < 0 { (len + s).max(0) as usize } else { s.min(len) as usize }
                });
                let del_count = args
                    .get(1)
                    .map_or(items.len().saturating_sub(start), |v| v.to_f64().max(0.0) as usize)
                    .min(items.len().saturating_sub(start));
                let insert_items: Vec<PolyValue> = if args.len() > 2 {
                    args[2..].to_vec()
                } else {
                    Vec::new()
                };
                let removed: Vec<PolyValue> = items.splice(start..start + del_count, insert_items).collect();
                heap.arrays.insert(*id, JsArrayData::from_values(items));
                Ok(PolyValue::Array(heap.alloc_array(removed)))
            }
            "fill" => {
                let mut items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let len = items.len() as isize;
                let norm = |idx: isize| if idx < 0 { (len + idx).max(0) as usize } else { idx.min(len) as usize };
                let val = args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                let start = norm(args.get(1).map_or(0, |v| v.to_f64() as isize));
                let end = norm(args.get(2).map_or(len, |v| v.to_f64() as isize));
                for slot in items.iter_mut().take(end).skip(start) {
                    *slot = val.clone();
                }
                heap.arrays.insert(*id, JsArrayData::from_values(items));
                Ok(PolyValue::Array(*id))
            }
            "keys" => {
                let len = heap.arrays.get(id).map_or(0, |a| a.len());
                let keys: Vec<PolyValue> = (0..len).map(|i| PolyValue::Int(i as i64)).collect();
                Ok(PolyValue::Array(heap.alloc_array(keys)))
            }
            "values" => {
                let vals = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                Ok(PolyValue::Array(heap.alloc_array(vals)))
            }
            "entries" => {
                let vals = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let pairs: Vec<PolyValue> = vals
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| PolyValue::Array(heap.alloc_array(vec![PolyValue::Int(i as i64), v])))
                    .collect();
                Ok(PolyValue::Array(heap.alloc_array(pairs)))
            }
            "toString" => {
                let items = heap.arrays.get(id).map(|a| a.to_vec()).unwrap_or_default();
                let joined = items
                    .iter()
                    .map(|v| v.to_display_string())
                    .collect::<Vec<_>>()
                    .join(",");
                Ok(PolyValue::Str(PolyString::flat(joined)))
            }
            other => Err(format!("TypeError: Array.prototype.{other} is not a function")),
        },
        PolyValue::Str(s) => {
            match method {
                "toUpperCase" => Ok(PolyValue::Str(s.to_uppercase())),
                "toLowerCase" => Ok(PolyValue::Str(s.to_lowercase())),
                "trim" => Ok(PolyValue::Str(s.trim())),
                "trimStart" | "trimLeft" => Ok(PolyValue::Str(s.trim_start())),
                "trimEnd" | "trimRight" => Ok(PolyValue::Str(s.trim_end())),
                "repeat" => {
                    let n = args.first().map_or(0, |v| v.to_f64().max(0.0) as usize);
                    Ok(PolyValue::Str(s.repeat_n(n)))
                }
                "padStart" => {
                    let target = args.first().map_or(0, |v| v.to_f64().max(0.0) as usize);
                    let pad = args
                        .get(1)
                        .map_or_else(|| PolyString::flat(" "), |v| PolyString::flat(v.to_display_string()));
                    Ok(PolyValue::Str(s.pad_start(target, &pad)))
                }
                "padEnd" => {
                    let target = args.first().map_or(0, |v| v.to_f64().max(0.0) as usize);
                    let pad = args
                        .get(1)
                        .map_or_else(|| PolyString::flat(" "), |v| PolyString::flat(v.to_display_string()));
                    Ok(PolyValue::Str(s.pad_end(target, &pad)))
                }
                "charCodeAt" => {
                    let idx = args.first().map_or(0, |v| v.to_f64() as usize);
                    match s.char_code_at(idx) {
                        Some(u) => Ok(PolyValue::Int(u as i64)),
                        None => Ok(PolyValue::Float(f64::NAN)),
                    }
                }
                "codePointAt" => {
                    let idx = args.first().map_or(0, |v| v.to_f64() as usize);
                    match s.code_point_at(idx) {
                        Some(cp) => Ok(PolyValue::Int(cp as i64)),
                        None => Ok(PolyValue::Imm(ImmKind::JsUndefined, 0)),
                    }
                }
                "charAt" => {
                    let idx = args.first().map_or(0, |v| v.to_f64() as usize);
                    match s.char_code_at(idx) {
                        Some(u) => Ok(PolyValue::Str(PolyString::from_code_unit(u))),
                        None => Ok(PolyValue::Str(PolyString::flat(""))),
                    }
                }
                "indexOf" => {
                    let ndl = PolyString::flat(args.first().map_or_else(String::new, |v| v.to_display_string()));
                    let from = args.get(1).map_or(0, |v| v.to_f64().max(0.0) as usize);
                    Ok(PolyValue::Int(s.index_of(&ndl, from).map_or(-1, |i| i as i64)))
                }
                "lastIndexOf" => {
                    let ndl = PolyString::flat(args.first().map_or_else(String::new, |v| v.to_display_string()));
                    let from = args.get(1).map(|v| v.to_f64().max(0.0) as usize);
                    Ok(PolyValue::Int(s.last_index_of(&ndl, from).map_or(-1, |i| i as i64)))
                }
                "includes" => {
                    let ndl = PolyString::flat(args.first().map_or_else(String::new, |v| v.to_display_string()));
                    Ok(PolyValue::Bool(s.index_of(&ndl, 0).is_some()))
                }
                "startsWith" => {
                    let text = s.to_owned_string();
                    let sub = args.first().map_or_else(String::new, |v| v.to_display_string());
                    Ok(PolyValue::Bool(text.starts_with(&sub)))
                }
                "endsWith" => {
                    let text = s.to_owned_string();
                    let sub = args.first().map_or_else(String::new, |v| v.to_display_string());
                    Ok(PolyValue::Bool(text.ends_with(&sub)))
                }
                "slice" | "substring" => {
                    let start = args.first().map_or(0, |v| v.to_f64() as isize);
                    let end = args.get(1).map(|v| v.to_f64() as isize);
                    Ok(PolyValue::Str(s.utf16_slice(start, end)))
                }
                "split" => {
                    let sep = PolyString::flat(args.first().map_or_else(String::new, |v| v.to_display_string()));
                    let limit = args.get(1).map(|v| v.to_f64().max(0.0) as usize);
                    let parts: Vec<PolyValue> = s
                        .split_by(&sep, limit)
                        .into_iter()
                        .map(PolyValue::Str)
                        .collect();
                    Ok(PolyValue::Array(heap.alloc_array(parts)))
                }
                "replace" | "replaceAll" => {
                    let text = s.to_owned_string();
                    let repl = args.get(1).map_or_else(String::new, |v| v.to_display_string());
                    let all = method == "replaceAll";
                    if let Some(PolyValue::RegExp(rid)) = args.first() {
                        let out = heap
                            .regexps
                            .get(rid)
                            .map(|re| re.replace_str(&text, &repl, all))
                            .unwrap_or(text);
                        return Ok(PolyValue::Str(PolyString::flat(out)));
                    }
                    let needle = args.first().map_or_else(String::new, |v| v.to_display_string());
                    let out = if all {
                        text.replace(&needle, &repl)
                    } else {
                        text.replacen(&needle, &repl, 1)
                    };
                    Ok(PolyValue::Str(PolyString::flat(out)))
                }
                "match" => {
                    let text = s.to_owned_string();
                    let re = match args.first() {
                        Some(PolyValue::RegExp(rid)) => heap.regexps.get(rid).cloned(),
                        Some(v) => JsRegExp::compile(&v.to_display_string(), "").ok(),
                        None => return Ok(PolyValue::Imm(ImmKind::JsNull, 0)),
                    };
                    let Some(re) = re else {
                        return Ok(PolyValue::Imm(ImmKind::JsNull, 0));
                    };
                    let tchars: Vec<char> = text.chars().collect();
                    if re.global {
                        let mut matches = Vec::new();
                        let mut cur = re.clone();
                        cur.last_index = 0;
                        while cur.last_index <= tchars.len() {
                            let Some(m) = cur.exec_full(&text) else { break };
                            matches.push(PolyValue::Str(PolyString::flat(
                                tchars[m.start..m.end].iter().collect::<String>(),
                            )));
                            cur.last_index = if m.end == m.start { m.end + 1 } else { m.end };
                        }
                        if matches.is_empty() {
                            Ok(PolyValue::Imm(ImmKind::JsNull, 0))
                        } else {
                            Ok(PolyValue::Array(heap.alloc_array(matches)))
                        }
                    } else if let Some(m) = re.exec_full(&text) {
                        let mut arr = vec![PolyValue::Str(PolyString::flat(
                            tchars[m.start..m.end].iter().collect::<String>(),
                        ))];
                        for cap in m.captures {
                            arr.push(cap.map_or(PolyValue::Imm(ImmKind::JsUndefined, 0), |c| {
                                PolyValue::Str(PolyString::flat(c))
                            }));
                        }
                        Ok(PolyValue::Array(heap.alloc_array(arr)))
                    } else {
                        Ok(PolyValue::Imm(ImmKind::JsNull, 0))
                    }
                }
                "search" => {
                    let text = s.to_owned_string();
                    let re = match args.first() {
                        Some(PolyValue::RegExp(rid)) => heap.regexps.get(rid).cloned(),
                        Some(v) => JsRegExp::compile(&v.to_display_string(), "").ok(),
                        None => None,
                    };
                    let idx = re.and_then(|r| r.find(&text)).map_or(-1i64, |(st, _)| st as i64);
                    Ok(PolyValue::Int(idx))
                }
                "at" => {
                    let chars: Vec<char> = s.to_owned_string().chars().collect();
                    let idx = args.first().map_or(0, |v| v.to_f64() as isize);
                    let norm = if idx < 0 { chars.len() as isize + idx } else { idx };
                    if norm >= 0 && (norm as usize) < chars.len() {
                        Ok(PolyValue::Str(PolyString::flat(chars[norm as usize].to_string())))
                    } else {
                        Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
                    }
                }
                "concat" => {
                    let mut out = s.to_owned_string();
                    for a in args {
                        out.push_str(&a.to_display_string());
                    }
                    Ok(PolyValue::Str(PolyString::flat(out)))
                }
                other => Err(format!("TypeError: String.prototype.{other} is not a function")),
            }
        }
        PolyValue::ArrayBuffer(bid) => match method {
            "slice" => {
                let buf = heap.buffers.get(bid).cloned().unwrap_or_default();
                let len = buf.len() as i64;
                let norm = |idx: i64| -> usize {
                    if idx < 0 {
                        (len + idx).max(0) as usize
                    } else {
                        idx.min(len) as usize
                    }
                };
                let start = args.first().map_or(0, |v| norm(v.to_f64() as i64));
                let end = args.get(1).map_or(buf.len(), |v| match v {
                    PolyValue::Imm(ImmKind::JsUndefined, _) | PolyValue::Nil => buf.len(),
                    _ => norm(v.to_f64() as i64),
                });
                let slice = if start < end { buf[start..end].to_vec() } else { Vec::new() };
                let new_id = heap.alloc_id();
                heap.buffers.insert(new_id, slice);
                Ok(PolyValue::ArrayBuffer(new_id))
            }
            other => Err(format!("TypeError: ArrayBuffer.prototype.{other} is not a function")),
        },
        PolyValue::RegExp(id) => match method {
            "test" => {
                let text = args.first().map_or_else(String::new, |v| v.to_display_string());
                let res = heap.regexps.get_mut(id).and_then(|re| {
                    let m = re.exec_full(&text)?;
                    if re.global || re.sticky {
                        re.last_index = if m.end == m.start { m.end + 1 } else { m.end };
                    }
                    Some(m)
                });
                Ok(PolyValue::Bool(res.is_some()))
            }
            "exec" => {
                let text = args.first().map_or_else(String::new, |v| v.to_display_string());
                let m = heap.regexps.get_mut(id).and_then(|re| {
                    let m = re.exec_full(&text)?;
                    if re.global || re.sticky {
                        re.last_index = if m.end == m.start { m.end + 1 } else { m.end };
                    }
                    Some(m)
                });
                if let Some(m) = m {
                    let chars: Vec<char> = text.chars().collect();
                    let mut out = vec![PolyValue::Str(PolyString::flat(
                        chars[m.start..m.end].iter().collect::<String>(),
                    ))];
                    for cap in m.captures {
                        out.push(cap.map_or(PolyValue::Imm(ImmKind::JsUndefined, 0), |c| {
                            PolyValue::Str(PolyString::flat(c))
                        }));
                    }
                    let aid = heap.alloc_array(out);
                    let _ = heap.set_prop(&PolyValue::Array(aid), "index", PolyValue::Int(m.start as i64));
                    let _ = heap.set_prop(&PolyValue::Array(aid), "input", PolyValue::Str(PolyString::flat(text)));
                    Ok(PolyValue::Array(aid))
                } else {
                    if let Some(re) = heap.regexps.get_mut(id) {
                        if re.global || re.sticky {
                            re.last_index = 0;
                        }
                    }
                    Ok(PolyValue::Imm(ImmKind::JsNull, 0))
                }
            }
            other => Err(format!("TypeError: RegExp.prototype.{other} is not a function")),
        },
        PolyValue::Promise(pid) => match method {
            "then" => {
                let on_fulfilled = args.first().cloned().filter(|v| matches!(v, PolyValue::Closure(_)));
                let on_rejected = args.get(1).cloned().filter(|v| matches!(v, PolyValue::Closure(_)));
                let child = heap.event_loop.then_values(
                    *pid,
                    None,
                    None,
                    on_fulfilled,
                    on_rejected,
                    false,
                );
                super::notify_pending_async_work(1);
                Ok(PolyValue::Promise(child))
            }
            "catch" => {
                let on_rejected = args.first().cloned().filter(|v| matches!(v, PolyValue::Closure(_)));
                let child = heap
                    .event_loop
                    .then_values(*pid, None, None, None, on_rejected, false);
                super::notify_pending_async_work(1);
                Ok(PolyValue::Promise(child))
            }
            "finally" => {
                let on_finally = args.first().cloned().filter(|v| matches!(v, PolyValue::Closure(_)));
                let child = heap.event_loop.then_values(
                    *pid,
                    None,
                    None,
                    on_finally.clone(),
                    on_finally,
                    true,
                );
                super::notify_pending_async_work(1);
                Ok(PolyValue::Promise(child))
            }
            other => Err(format!("TypeError: Promise.prototype.{other} is not a function")),
        },
        _ => Err(format!("TypeError: {method} is not a function")),
    }
}
