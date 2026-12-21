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
    Class { neg: bool, ranges: Vec<(char, char)> },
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

    fn parse_class(&mut self) -> Result<ReNode, String> {
        let neg = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        while let Some(ch) = self.next() {
            if ch == ']' {
                return Ok(ReNode::Atom(ReAtom::Class { neg, ranges }));
            }
            let first = if ch == '\\' {
                match self.next() {
                    Some('d') => {
                        ranges.push(('0', '9'));
                        continue;
                    }
                    Some('w') => {
                        ranges.push(('0', '9'));
                        ranges.push(('A', 'Z'));
                        ranges.push(('a', 'z'));
                        ranges.push(('_', '_'));
                        continue;
                    }
                    Some('s') => {
                        for sc in [' ', '\t', '\n', '\r', '\x0B', '\x0C'] {
                            ranges.push((sc, sc));
                        }
                        continue;
                    }
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some(c) => c,
                    None => return Err("SyntaxError: unterminated character class".to_string()),
                }
            } else {
                ch
            };
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                self.pos += 1;
                let end_ch = self.next().ok_or_else(|| "SyntaxError: unterminated range".to_string())?;
                let last = if end_ch == '\\' {
                    self.next().ok_or_else(|| "SyntaxError: unterminated escape".to_string())?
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
        ReAtom::Class { neg, ranges } => {
            let hit = ranges.iter().any(|&(lo, hi)| {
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
        let mut parser = ReParser::new(pattern);
        let ast = parser.parse_alt()?;
        if parser.pos != parser.chars.len() {
            return Err("SyntaxError: unexpected ')' in RegExp".to_string());
        }
        let num_groups = parser.group_names.len();
        Ok(Self {
            pattern: pattern.to_string(),
            flags: flags.to_string(),
            ignore_case: flags.contains('i'),
            global: flags.contains('g'),
            multiline: flags.contains('m'),
            dot_all: flags.contains('s'),
            sticky: flags.contains('y'),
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
        "Object.values" => {
            let mut vals = Vec::new();
            if let Some(PolyValue::Object(id)) = args.first() {
                if let Some(obj) = heap.objects.get(id) {
                    let keys = obj.own_keys(&heap.shapes);
                    for k in keys {
                        vals.push(
                            obj.get(&heap.shapes, &k)
                                .cloned()
                                .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)),
                        );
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
                        let v = obj
                            .get(&heap.shapes, &k)
                            .cloned()
                            .unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0));
                        pairs.push((k, v));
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
        "Number.isNaN" => Ok(PolyValue::Bool(matches!(
            args.first(),
            Some(PolyValue::Float(f)) if f.is_nan()
        ))),
        "Number.isFinite" => Ok(PolyValue::Bool(match args.first() {
            Some(PolyValue::Int(_)) => true,
            Some(PolyValue::Float(f)) => f.is_finite(),
            _ => false,
        })),
        "parseInt" => {
            let s = args.first().map_or_else(String::new, |v| v.to_display_string());
            let radix = args.get(1).map_or(10u32, |v| (v.to_f64() as i64).clamp(2, 36) as u32);
            let trimmed = s.trim();
            match i64::from_str_radix(trimmed, radix) {
                Ok(n) => Ok(PolyValue::Int(n)),
                Err(_) => Ok(PolyValue::Float(f64::NAN)),
            }
        }
        "parseFloat" => {
            let s = args.first().map_or_else(String::new, |v| v.to_display_string());
            Ok(PolyValue::Float(s.trim().parse::<f64>().unwrap_or(f64::NAN)))
        }
        "BigInt" => {
            let raw = args.first().map_or_else(|| "0".to_string(), |v| v.to_display_string());
            let trimmed = raw.trim().trim_end_matches('n');
            let n = trimmed.parse::<i64>().unwrap_or(0);
            Ok(PolyValue::Int(n))
        }
        "Array.isArray" => Ok(PolyValue::Bool(matches!(
            args.first(),
            Some(PolyValue::Array(_))
        ))),
        "Array.of" => Ok(PolyValue::Array(heap.alloc_array(args.to_vec()))),
        "Symbol" => {
            let desc = args.first().map_or_else(String::new, |v| v.to_display_string());
            Ok(PolyValue::Symbol(format!("Symbol({desc})")))
        }
        "Symbol.for" => {
            let desc = args.first().map_or_else(String::new, |v| v.to_display_string());
            Ok(PolyValue::Symbol(format!("Symbol.for({desc})")))
        }
        "String.fromCharCode" => {
            let units: Vec<u16> = args.iter().map(|a| (a.to_f64() as i64) as u16).collect();
            Ok(PolyValue::Str(PolyString::from_utf16_units(units)))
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
            if let (Some(target), Some(key_v), Some(desc)) = (args.first(), args.get(1), args.get(2)) {
                let key = key_v.to_display_string();
                let val = heap.get_prop(desc, "value");
                if !matches!(val, PolyValue::Nil) {
                    let _ = heap.set_prop(target, &key, val);
                }
                Ok(target.clone())
            } else {
                Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
            }
        }
        "getOwnPropertyDescriptor" | "Object.getOwnPropertyDescriptor" => {
            if let (Some(target), Some(key_v)) = (args.first(), args.get(1)) {
                let key = key_v.to_display_string();
                let val = heap.get_prop(target, &key);
                if matches!(val, PolyValue::Nil) {
                    return Ok(PolyValue::Imm(ImmKind::JsUndefined, 0));
                }
                let desc = heap.alloc_object(None);
                let _ = heap.set_prop(&PolyValue::Object(desc), "value", val);
                let _ = heap.set_prop(&PolyValue::Object(desc), "writable", PolyValue::Bool(true));
                let _ = heap.set_prop(&PolyValue::Object(desc), "enumerable", PolyValue::Bool(true));
                let _ = heap.set_prop(&PolyValue::Object(desc), "configurable", PolyValue::Bool(true));
                Ok(PolyValue::Object(desc))
            } else {
                Ok(PolyValue::Imm(ImmKind::JsUndefined, 0))
            }
        }
        "getOwnPropertyNames" | "Object.getOwnPropertyNames" => {
            call_builtin(heap, "Object.keys", args)
        }
        "isExtensible" | "Object.isExtensible" => Ok(PolyValue::Bool(true)),
        "preventExtensions" | "seal" | "Object.preventExtensions" | "Object.seal" => {
            Ok(args.first().cloned().unwrap_or(PolyValue::Imm(ImmKind::JsUndefined, 0)))
        }
        "Object" => {
            if let Some(v @ (PolyValue::Object(_) | PolyValue::Array(_) | PolyValue::Closure(_))) = args.first() {
                Ok(v.clone())
            } else {
                Ok(PolyValue::Object(heap.alloc_object(None)))
            }
        }
        "Map" | "Set" => Ok(PolyValue::Object(heap.alloc_object(None))),
        "Promise" => Ok(PolyValue::Promise(heap.event_loop.create_promise())),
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
        | "EvalError" => {
            let msg = args
                .first()
                .map_or_else(String::new, |v| v.to_display_string());
            let pid = match heap.get_prop(&PolyValue::Builtin(name.to_string()), "prototype") {
                PolyValue::Object(id) => Some(id),
                _ => None,
            };
            let id = heap.alloc_object(pid);
            let _ = heap.set_prop(&PolyValue::Object(id), "name", PolyValue::Str(PolyString::flat(name)));
            let _ = heap.set_prop(&PolyValue::Object(id), "message", PolyValue::Str(PolyString::flat(msg)));
            let _ = heap.set_prop(&PolyValue::Object(id), "constructor", PolyValue::Builtin(name.to_string()));
            Ok(PolyValue::Object(id))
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
        "RegExp" => {
            let pat = args.first().map_or_else(String::new, |v| v.to_display_string());
            let flags = args.get(1).map_or_else(String::new, |v| v.to_display_string());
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
                    .is_some_and(|a| a.to_vec().iter().any(|x| x.strict_eq(&needle)));
                Ok(PolyValue::Bool(hit))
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
        _ => call_builtin(heap, method, args),
    }
}
