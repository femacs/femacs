#![forbid(unsafe_code)]
//! Unified multi-representation immutable string (`PolyString`).
//!
//! Representations:
//! - [`PolyStringRepr::AsciiOneByte`]: compact 1-byte Latin-1/ASCII payload.
//! - [`PolyStringRepr::Utf8Multibyte`]: contiguous valid UTF-8 (Elisp multibyte fast path).
//! - [`PolyStringRepr::Utf16`]: arbitrary UTF-16 code units preserving lone surrogates
//!   (`0xD800..=0xDFFF`) and embedded NUL (`0x0000`) for exact ECMAScript/Eliscript parity.
//! - [`PolyStringRepr::Sliced`]: O(1) view over an underlying string representation.
//! - [`PolyStringRepr::ConsConcat`]: O(1) balanced concatenation rope with depth capping.
//!
//! Equality (`PartialEq`/`Eq`) and hashing (`Hash`/`sxhash`) are strictly
//! representation-independent over the canonical UTF-16 code-unit sequence so that
//! identical strings in ASCII, UTF-8, UTF-16, Slice, or Rope form compare and hash equal.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Handle to an interned string stored inside a [`StringInterner`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InternedStringId(pub u32);

/// Deterministic 64-bit FNV-1a hash over raw bytes.
#[inline]
pub fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

/// Deterministic 64-bit FNV-1a hash over UTF-16 code units (representation-independent).
#[inline]
pub fn fnv1a_hash_utf16(units: &[u16]) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &u in units {
        hash ^= (u & 0xFF) as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        hash ^= (u >> 8) as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

/// Internal backing storage for [`PolyString`].
#[derive(Clone, Debug)]
pub enum PolyStringRepr {
    /// Strictly ASCII (`< 0x80`) 1-byte storage; `byte_len == utf16_len == char_len`.
    AsciiOneByte(Arc<[u8]>),
    /// Valid UTF-8 multibyte storage (fast bridge for Rust `&str` and Elisp strings).
    Utf8Multibyte(Arc<str>),
    /// Arbitrary UTF-16 code units (exact JS semantics, preserves lone surrogates and `\0`).
    Utf16(Arc<[u16]>),
    /// O(1) UTF-16 code-unit slice view into `base`.
    Sliced {
        base: Arc<PolyStringRepr>,
        /// Start index in UTF-16 code units.
        start: usize,
        /// Length in UTF-16 code units.
        len: usize,
        /// Cached UTF-8 byte length if strictly valid UTF-8, otherwise replacement-encoded len.
        byte_len: usize,
    },
    /// O(1) balanced concatenation rope node.
    ConsConcat {
        left: Arc<PolyStringRepr>,
        right: Arc<PolyStringRepr>,
        utf16_len: usize,
        byte_len: usize,
        depth: u16,
    },
}

/// Threshold below which concatenation eagerly flattens to a contiguous buffer.
const ROPE_CONCAT_THRESHOLD: usize = 32;
/// Maximum rope depth before flattening to guarantee bounded traversal and shallow trees.
const MAX_ROPE_DEPTH: u16 = 32;

impl PolyStringRepr {
    #[inline]
    pub fn utf16_len(&self) -> usize {
        match self {
            Self::AsciiOneByte(b) => b.len(),
            Self::Utf8Multibyte(s) => s.encode_utf16().count(),
            Self::Utf16(u) => u.len(),
            Self::Sliced { len, .. } => *len,
            Self::ConsConcat { utf16_len, .. } => *utf16_len,
        }
    }

    #[inline]
    pub fn byte_len(&self) -> usize {
        match self {
            Self::AsciiOneByte(b) => b.len(),
            Self::Utf8Multibyte(s) => s.len(),
            Self::Utf16(u) => utf16_lossy_utf8_len(u),
            Self::Sliced { byte_len, .. } => *byte_len,
            Self::ConsConcat { byte_len, .. } => *byte_len,
        }
    }

    #[inline]
    pub fn depth(&self) -> u16 {
        match self {
            Self::ConsConcat { depth, .. } => *depth,
            _ => 0,
        }
    }

    /// True if this node is strictly ASCII (`0x00..=0x7F`).
    #[inline]
    pub fn is_ascii(&self) -> bool {
        match self {
            Self::AsciiOneByte(_) => true,
            Self::Utf8Multibyte(s) => s.is_ascii(),
            Self::Utf16(u) => u.iter().all(|&c| c < 0x80),
            Self::Sliced { base, start, len, .. } => {
                if base.is_ascii() {
                    return true;
                }
                let units = base.to_utf16_vec();
                units[*start..(*start + *len)].iter().all(|&c| c < 0x80)
            }
            Self::ConsConcat { left, right, .. } => left.is_ascii() && right.is_ascii(),
        }
    }

    /// True if the representation can hold lone UTF-16 surrogates.
    #[inline]
    pub fn may_have_lone_surrogates(&self) -> bool {
        match self {
            Self::AsciiOneByte(_) | Self::Utf8Multibyte(_) => false,
            Self::Utf16(_) | Self::Sliced { .. } => true,
            Self::ConsConcat { left, right, .. } => {
                left.may_have_lone_surrogates() || right.may_have_lone_surrogates()
            }
        }
    }

    /// Append UTF-16 code units iteratively (stack-safe for deep ropes).
    pub fn write_utf16(&self, out: &mut Vec<u16>) {
        let mut stack: Vec<(&PolyStringRepr, usize, usize)> = vec![(self, 0, self.utf16_len())];
        while let Some((node, start, len)) = stack.pop() {
            if len == 0 {
                continue;
            }
            match node {
                Self::AsciiOneByte(b) => {
                    for &byte in &b[start..start + len] {
                        out.push(byte as u16);
                    }
                }
                Self::Utf8Multibyte(s) => {
                    if start == 0 && len == s.encode_utf16().count() {
                        out.extend(s.encode_utf16());
                    } else {
                        out.extend(s.encode_utf16().skip(start).take(len));
                    }
                }
                Self::Utf16(u) => {
                    let end = (start + len).min(u.len());
                    if start < end {
                        out.extend_from_slice(&u[start..end]);
                    }
                }
                Self::Sliced {
                    base,
                    start: base_start,
                    len: base_len,
                    ..
                } => {
                    let clamped_len = len.min(base_len.saturating_sub(start));
                    stack.push((base, base_start + start, clamped_len));
                }
                Self::ConsConcat { left, right, .. } => {
                    let l_len = left.utf16_len();
                    let end = start + len;
                    if end <= l_len {
                        stack.push((left, start, len));
                    } else if start >= l_len {
                        stack.push((right, start - l_len, len));
                    } else {
                        let left_take = l_len - start;
                        let right_take = len - left_take;
                        stack.push((right, 0, right_take));
                        stack.push((left, start, left_take));
                    }
                }
            }
        }
    }

    pub fn to_utf16_vec(&self) -> Vec<u16> {
        let mut out = Vec::with_capacity(self.utf16_len());
        self.write_utf16(&mut out);
        out
    }

    /// Append UTF-8 representation (replacing lone UTF-16 surrogates with U+FFFD).
    pub fn write_utf8(&self, out: &mut String) {
        let mut stack: Vec<&PolyStringRepr> = vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::AsciiOneByte(b) => {
                    // SAFETY: invariant guaranteed by constructors — all bytes `< 0x80`.
                    // Avoid `unsafe` cleanly under `#![forbid(unsafe_code)]`.
                    for &byte in b.iter() {
                        out.push(byte as char);
                    }
                }
                Self::Utf8Multibyte(s) => out.push_str(s),
                Self::Utf16(u) => {
                    out.push_str(&String::from_utf16_lossy(u));
                }
                Self::Sliced {
                    base, start, len, ..
                } => {
                    if *len == 0 {
                        continue;
                    }
                    match base.as_ref() {
                        Self::AsciiOneByte(b) => {
                            let end = (*start + *len).min(b.len());
                            for &byte in &b[*start..end] {
                                out.push(byte as char);
                            }
                        }
                        Self::Utf16(u) => {
                            let end = (*start + *len).min(u.len());
                            out.push_str(&String::from_utf16_lossy(&u[*start..end]));
                        }
                        _ => {
                            let mut units = Vec::with_capacity(*len);
                            node.write_utf16(&mut units);
                            out.push_str(&String::from_utf16_lossy(&units));
                        }
                    }
                }
                Self::ConsConcat { left, right, .. } => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
    }
}

/// Compute the UTF-8 byte length of a lossy UTF-16 slice without allocating.
#[inline]
fn utf16_lossy_utf8_len(units: &[u16]) -> usize {
    let mut len = 0usize;
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        if u < 0x80 {
            len += 1;
            i += 1;
        } else if u < 0x800 {
            len += 2;
            i += 1;
        } else if (0xD800..=0xDBFF).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            // Valid surrogate pair -> 4-byte UTF-8 sequence.
            len += 4;
            i += 2;
        } else {
            // BMP char or lone surrogate -> U+FFFD (3-byte UTF-8).
            len += 3;
            i += 1;
        }
    }
    len
}

/// Build an ASCII or UTF-8 [`PolyStringRepr`] from a `&str`.
fn repr_from_str(s: &str) -> PolyStringRepr {
    if s.is_ascii() {
        PolyStringRepr::AsciiOneByte(Arc::from(s.as_bytes()))
    } else {
        PolyStringRepr::Utf8Multibyte(Arc::from(s))
    }
}

/// Build the tightest [`PolyStringRepr`] from raw UTF-16 units.
fn repr_from_utf16(units: Vec<u16>) -> PolyStringRepr {
    if units.iter().all(|&u| u < 0x80) {
        let bytes: Vec<u8> = units.into_iter().map(|u| u as u8).collect();
        return PolyStringRepr::AsciiOneByte(Arc::from(bytes));
    }
    if let Ok(s) = String::from_utf16(&units) {
        PolyStringRepr::Utf8Multibyte(Arc::from(s))
    } else {
        PolyStringRepr::Utf16(Arc::from(units))
    }
}

/// Unified polymorphic immutable string shared across Elisp, Eliscript, JS, and TS.
#[derive(Clone, Debug)]
pub enum PolyString {
    /// Contiguous UTF-8 storage (fast compatibility variant).
    Flat(Arc<str>),
    /// Arbitrary multi-representation node (ASCII / UTF-8 / UTF-16 / Sliced / ConsConcat).
    Repr(Arc<PolyStringRepr>),
    /// O(1) concatenation node storing total byte length and tree depth.
    Rope {
        left: Arc<PolyString>,
        right: Arc<PolyString>,
        byte_len: usize,
        depth: u16,
    },
    /// Zero-copy UTF-8 slice into an underlying `Arc<str>`.
    Slice {
        base: Arc<str>,
        start: usize,
        end: usize,
    },
    /// Interned string carrying its table handle and cached FNV-1a hash.
    Interned {
        id: InternedStringId,
        text: Arc<str>,
        hash: u64,
    },
}

impl PolyString {
    /// Construct a flat string, selecting `AsciiOneByte` internally when pure ASCII.
    #[inline]
    pub fn flat(s: impl Into<Arc<str>>) -> Self {
        let arc: Arc<str> = s.into();
        if arc.is_ascii() {
            Self::Repr(Arc::new(PolyStringRepr::AsciiOneByte(Arc::from(
                arc.as_bytes(),
            ))))
        } else {
            Self::Flat(arc)
        }
    }

    /// Construct a string directly from an ASCII byte slice.
    pub fn from_ascii_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.iter().all(|&b| b < 0x80) {
            Some(Self::Repr(Arc::new(PolyStringRepr::AsciiOneByte(
                Arc::from(bytes),
            ))))
        } else {
            None
        }
    }

    /// Construct a string from arbitrary UTF-16 code units (preserving lone surrogates & `\0`).
    pub fn from_utf16_units(units: Vec<u16>) -> Self {
        Self::Repr(Arc::new(repr_from_utf16(units)))
    }

    /// Construct a string containing a single UTF-16 code unit (including lone surrogates).
    pub fn from_code_unit(unit: u16) -> Self {
        if unit < 0x80 {
            Self::Repr(Arc::new(PolyStringRepr::AsciiOneByte(Arc::from([
                unit as u8
            ]))))
        } else {
            Self::Repr(Arc::new(PolyStringRepr::Utf16(Arc::from([unit]))))
        }
    }

    /// Construct a string from a Unicode scalar value (`String.fromCodePoint`).
    pub fn from_code_point(cp: u32) -> Option<Self> {
        let ch = char::from_u32(cp)?;
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        Some(Self::Repr(Arc::new(repr_from_str(s))))
    }

    /// Return the internal representation tag name for diagnostics/testing.
    pub fn repr_kind(&self) -> &'static str {
        match self {
            Self::Flat(_) => "utf8-flat",
            Self::Rope { .. } => "rope",
            Self::Slice { .. } => "utf8-slice",
            Self::Interned { .. } => "interned",
            Self::Repr(r) => match r.as_ref() {
                PolyStringRepr::AsciiOneByte(_) => "ascii-1b",
                PolyStringRepr::Utf8Multibyte(_) => "utf8-mb",
                PolyStringRepr::Utf16(_) => "utf16",
                PolyStringRepr::Sliced { .. } => "sliced",
                PolyStringRepr::ConsConcat { .. } => "cons-concat",
            },
        }
    }

    /// Return total UTF-8 byte length (lossy U+FFFD accounting for lone surrogates).
    #[inline]
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Flat(s) => s.len(),
            Self::Repr(r) => r.byte_len(),
            Self::Rope { byte_len, .. } => *byte_len,
            Self::Slice { start, end, .. } => end.saturating_sub(*start),
            Self::Interned { text, .. } => text.len(),
        }
    }

    /// Return exact ECMAScript `.length` in UTF-16 code units.
    #[inline]
    pub fn utf16_len(&self) -> usize {
        match self {
            Self::Flat(s) => {
                if s.is_ascii() {
                    s.len()
                } else {
                    s.encode_utf16().count()
                }
            }
            Self::Repr(r) => r.utf16_len(),
            Self::Rope { left, right, .. } => left.utf16_len() + right.utf16_len(),
            Self::Slice { base, start, end } => {
                let s = &base[*start..*end];
                if s.is_ascii() {
                    s.len()
                } else {
                    s.encode_utf16().count()
                }
            }
            Self::Interned { text, .. } => {
                if text.is_ascii() {
                    text.len()
                } else {
                    text.encode_utf16().count()
                }
            }
        }
    }

    /// Return exact Elisp Unicode scalar character count (`length` on Elisp strings).
    pub fn char_len(&self) -> usize {
        let units = self.to_utf16_vec();
        let mut count = 0usize;
        let mut i = 0usize;
        while i < units.len() {
            if (0xD800..=0xDBFF).contains(&units[i])
                && i + 1 < units.len()
                && (0xDC00..=0xDFFF).contains(&units[i + 1])
            {
                i += 2;
            } else {
                i += 1;
            }
            count += 1;
        }
        count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Flat(s) => s.is_empty(),
            Self::Repr(r) => r.utf16_len() == 0,
            Self::Rope { byte_len, .. } => *byte_len == 0,
            Self::Slice { start, end, .. } => start >= end,
            Self::Interned { text, .. } => text.is_empty(),
        }
    }

    /// Return true when strictly ASCII (`0x00..=0x7F`).
    #[inline]
    pub fn is_ascii(&self) -> bool {
        match self {
            Self::Flat(s) => s.is_ascii(),
            Self::Repr(r) => r.is_ascii(),
            Self::Rope { left, right, .. } => left.is_ascii() && right.is_ascii(),
            Self::Slice { base, start, end } => base[*start..*end].is_ascii(),
            Self::Interned { text, .. } => text.is_ascii(),
        }
    }

    /// Return true if this string may contain lone UTF-16 surrogates.
    #[inline]
    pub fn has_lone_surrogates(&self) -> bool {
        let Self::Repr(r) = self else {
            return false;
        };
        if !r.may_have_lone_surrogates() {
            return false;
        }
        let units = r.to_utf16_vec();
        let mut i = 0usize;
        while i < units.len() {
            let u = units[i];
            if (0xD800..=0xDBFF).contains(&u) {
                if i + 1 < units.len() && (0xDC00..=0xDFFF).contains(&units[i + 1]) {
                    i += 2;
                    continue;
                }
                return true;
            }
            if (0xDC00..=0xDFFF).contains(&u) {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Return nesting depth (0 for contiguous/sliced/interned strings).
    #[inline]
    pub fn rope_depth(&self) -> u16 {
        match self {
            Self::Rope { depth, .. } => *depth,
            Self::Repr(r) => r.depth(),
            _ => 0,
        }
    }

    fn to_repr_arc(&self) -> Arc<PolyStringRepr> {
        match self {
            Self::Repr(r) => Arc::clone(r),
            Self::Flat(s) => {
                if s.is_ascii() {
                    Arc::new(PolyStringRepr::AsciiOneByte(Arc::from(s.as_bytes())))
                } else {
                    Arc::new(PolyStringRepr::Utf8Multibyte(Arc::clone(s)))
                }
            }
            Self::Interned { text, .. } => {
                if text.is_ascii() {
                    Arc::new(PolyStringRepr::AsciiOneByte(Arc::from(text.as_bytes())))
                } else {
                    Arc::new(PolyStringRepr::Utf8Multibyte(Arc::clone(text)))
                }
            }
            Self::Slice { base, start, end } => {
                let s = &base[*start..*end];
                Arc::new(repr_from_str(s))
            }
            Self::Rope { left, right, .. } => {
                let l = left.to_repr_arc();
                let r = right.to_repr_arc();
                let utf16_len = l.utf16_len() + r.utf16_len();
                let byte_len = l.byte_len() + r.byte_len();
                let depth = l.depth().max(r.depth()).saturating_add(1);
                Arc::new(PolyStringRepr::ConsConcat {
                    left: l,
                    right: r,
                    utf16_len,
                    byte_len,
                    depth,
                })
            }
        }
    }

    /// Concatenate two strings in O(1) using `ConsConcat` when above the small threshold.
    pub fn concat(left: &Self, right: &Self) -> Self {
        if left.is_empty() {
            return right.clone();
        }
        if right.is_empty() {
            return left.clone();
        }
        let total_bytes = left.byte_len().saturating_add(right.byte_len());
        let total_u16 = left.utf16_len().saturating_add(right.utf16_len());
        let depth = left.rope_depth().max(right.rope_depth()).saturating_add(1);
        if total_bytes <= ROPE_CONCAT_THRESHOLD || depth > MAX_ROPE_DEPTH {
            if left.is_ascii() && right.is_ascii() {
                let mut bytes = Vec::with_capacity(total_bytes);
                let l = left.to_utf16_vec();
                let r = right.to_utf16_vec();
                for u in l.into_iter().chain(r) {
                    bytes.push(u as u8);
                }
                return Self::Repr(Arc::new(PolyStringRepr::AsciiOneByte(Arc::from(bytes))));
            }
            if !left.has_lone_surrogates() && !right.has_lone_surrogates() {
                let mut buf = String::with_capacity(total_bytes);
                left.write_to(&mut buf);
                right.write_to(&mut buf);
                return Self::Repr(Arc::new(repr_from_str(&buf)));
            }
            let mut units = Vec::with_capacity(total_u16);
            left.write_utf16(&mut units);
            right.write_utf16(&mut units);
            return Self::Repr(Arc::new(PolyStringRepr::Utf16(Arc::from(units))));
        }
        let l_repr = left.to_repr_arc();
        let r_repr = right.to_repr_arc();
        Self::Repr(Arc::new(PolyStringRepr::ConsConcat {
            left: l_repr,
            right: r_repr,
            utf16_len: total_u16,
            byte_len: total_bytes,
            depth,
        }))
    }

    /// O(1) UTF-16 code-unit slice (`String.prototype.slice` semantics, clamped).
    pub fn utf16_slice(&self, start: isize, end: Option<isize>) -> Self {
        let total = self.utf16_len() as isize;
        let s = if start < 0 {
            (total + start).max(0) as usize
        } else {
            start.min(total) as usize
        };
        let e = match end {
            Some(ev) => {
                if ev < 0 {
                    (total + ev).max(0) as usize
                } else {
                    ev.min(total) as usize
                }
            }
            None => total as usize,
        };
        if s >= e {
            return Self::flat("");
        }
        let slice_len = e - s;
        if s == 0 && slice_len == self.utf16_len() {
            return self.clone();
        }
        let base = self.to_repr_arc();
        // Flatten if nested slicing starts going too deep; otherwise O(1) view.
        let (root_base, abs_start) = match base.as_ref() {
            PolyStringRepr::Sliced {
                base: inner,
                start: inner_start,
                ..
            } => (Arc::clone(inner), inner_start + s),
            _ => (base, s),
        };
        let slice_byte_len = if root_base.is_ascii() {
            slice_len
        } else {
            let units = self.to_utf16_vec();
            utf16_lossy_utf8_len(&units[s..e])
        };
        Self::Repr(Arc::new(PolyStringRepr::Sliced {
            base: root_base,
            start: abs_start,
            len: slice_len,
            byte_len: slice_byte_len,
        }))
    }

    /// Extract a UTF-8 byte-range slice (returns `None` on out-of-bounds or non-char boundary).
    pub fn slice_bytes(&self, start: usize, end: usize) -> Option<Self> {
        let len = self.byte_len();
        if start > end || end > len {
            return None;
        }
        match self {
            Self::Flat(s) => {
                if s.is_char_boundary(start) && s.is_char_boundary(end) {
                    Some(Self::Slice {
                        base: Arc::clone(s),
                        start,
                        end,
                    })
                } else {
                    None
                }
            }
            Self::Slice { base, start: s0, .. } => {
                let abs_start = s0 + start;
                let abs_end = s0 + end;
                if base.is_char_boundary(abs_start) && base.is_char_boundary(abs_end) {
                    Some(Self::Slice {
                        base: Arc::clone(base),
                        start: abs_start,
                        end: abs_end,
                    })
                } else {
                    None
                }
            }
            Self::Interned { text, .. } => {
                if text.is_char_boundary(start) && text.is_char_boundary(end) {
                    Some(Self::Slice {
                        base: Arc::clone(text),
                        start,
                        end,
                    })
                } else {
                    None
                }
            }
            Self::Repr(r) => {
                if let PolyStringRepr::AsciiOneByte(b) = r.as_ref() {
                    return Some(Self::Repr(Arc::new(PolyStringRepr::Sliced {
                        base: Arc::clone(r),
                        start,
                        len: end - start,
                        byte_len: end - start,
                    })));
                }
                let flat = self.to_owned_string();
                if flat.is_char_boundary(start) && flat.is_char_boundary(end) {
                    let _ = b_unused(0);
                    Some(Self::Slice {
                        base: Arc::from(flat),
                        start,
                        end,
                    })
                } else {
                    None
                }
            }
            Self::Rope { .. } => {
                let flat = self.to_owned_string();
                if flat.is_char_boundary(start) && flat.is_char_boundary(end) {
                    Some(Self::Slice {
                        base: Arc::from(flat),
                        start,
                        end,
                    })
                } else {
                    None
                }
            }
        }
    }

    /// Convert an Elisp character index into a UTF-8 byte offset.
    pub fn char_index_to_byte_offset(&self, char_idx: usize) -> Option<usize> {
        let s = self.to_owned_string();
        if char_idx == 0 {
            return Some(0);
        }
        let mut seen = 0usize;
        for (byte_idx, _) in s.char_indices() {
            if seen == char_idx {
                return Some(byte_idx);
            }
            seen += 1;
        }
        if seen == char_idx {
            Some(s.len())
        } else {
            None
        }
    }

    /// Convert a UTF-8 byte offset into an Elisp character index.
    pub fn byte_offset_to_char_index(&self, byte_idx: usize) -> Option<usize> {
        let s = self.to_owned_string();
        if !s.is_char_boundary(byte_idx) {
            return None;
        }
        Some(s[..byte_idx].chars().count())
    }

    /// `String.prototype.charCodeAt(idx)` — returns the exact UTF-16 code unit.
    pub fn char_code_at(&self, utf16_idx: usize) -> Option<u16> {
        match self {
            Self::Repr(r) => match r.as_ref() {
                PolyStringRepr::AsciiOneByte(b) => b.get(utf16_idx).map(|&c| c as u16),
                PolyStringRepr::Utf16(u) => u.get(utf16_idx).copied(),
                PolyStringRepr::Sliced {
                    base, start, len, ..
                } if utf16_idx < *len => match base.as_ref() {
                    PolyStringRepr::AsciiOneByte(b) => b.get(start + utf16_idx).map(|&c| c as u16),
                    PolyStringRepr::Utf16(u) => u.get(start + utf16_idx).copied(),
                    _ => self.to_utf16_vec().get(utf16_idx).copied(),
                },
                PolyStringRepr::Sliced { .. } => None,
                _ => self.to_utf16_vec().get(utf16_idx).copied(),
            },
            Self::Flat(s) if s.is_ascii() => s.as_bytes().get(utf16_idx).map(|&c| c as u16),
            _ => self.to_utf16_vec().get(utf16_idx).copied(),
        }
    }

    /// `String.prototype.codePointAt(idx)` — decodes surrogate pairs cleanly.
    pub fn code_point_at(&self, utf16_idx: usize) -> Option<u32> {
        let units = self.to_utf16_vec();
        let first = *units.get(utf16_idx)?;
        if (0xD800..=0xDBFF).contains(&first) {
            if let Some(&second) = units.get(utf16_idx + 1) {
                if (0xDC00..=0xDFFF).contains(&second) {
                    let hi = (first - 0xD800) as u32;
                    let lo = (second - 0xDC00) as u32;
                    return Some(0x10000 + (hi << 10) + lo);
                }
            }
        }
        Some(first as u32)
    }

    /// `String.prototype.indexOf(needle, fromIndex)` over UTF-16 code units.
    pub fn index_of(&self, needle: &Self, from: usize) -> Option<usize> {
        let hay = self.to_utf16_vec();
        let ndl = needle.to_utf16_vec();
        if ndl.is_empty() {
            return Some(from.min(hay.len()));
        }
        if from > hay.len() || ndl.len() > hay.len() - from {
            return None;
        }
        hay[from..]
            .windows(ndl.len())
            .position(|w| w == ndl.as_slice())
            .map(|p| from + p)
    }

    /// `String.prototype.lastIndexOf(needle, fromIndex)` over UTF-16 code units.
    pub fn last_index_of(&self, needle: &Self, from: Option<usize>) -> Option<usize> {
        let hay = self.to_utf16_vec();
        let ndl = needle.to_utf16_vec();
        let max_start = from.unwrap_or(hay.len()).min(hay.len());
        if ndl.is_empty() {
            return Some(max_start);
        }
        if ndl.len() > hay.len() {
            return None;
        }
        let upper = max_start.min(hay.len() - ndl.len());
        (0..=upper)
            .rev()
            .find(|&i| &hay[i..i + ndl.len()] == ndl.as_slice())
    }

    /// `String.prototype.split(sep)` over UTF-16 code units.
    pub fn split_by(&self, sep: &Self, limit: Option<usize>) -> Vec<Self> {
        let max = limit.unwrap_or(usize::MAX);
        if max == 0 {
            return Vec::new();
        }
        let hay = self.to_utf16_vec();
        let ndl = sep.to_utf16_vec();
        if ndl.is_empty() {
            return hay
                .into_iter()
                .take(max)
                .map(Self::from_code_unit)
                .collect();
        }
        let mut out = Vec::new();
        let mut start = 0usize;
        while out.len() < max {
            if let Some(pos) = hay[start..]
                .windows(ndl.len())
                .position(|w| w == ndl.as_slice())
            {
                let abs = start + pos;
                out.push(Self::from_utf16_units(hay[start..abs].to_vec()));
                start = abs + ndl.len();
                if out.len() == max {
                    return out;
                }
            } else {
                out.push(Self::from_utf16_units(hay[start..].to_vec()));
                break;
            }
        }
        out
    }

    pub fn trim(&self) -> Self {
        Self::flat(self.to_owned_string().trim())
    }

    pub fn trim_start(&self) -> Self {
        Self::flat(self.to_owned_string().trim_start())
    }

    pub fn trim_end(&self) -> Self {
        Self::flat(self.to_owned_string().trim_end())
    }

    pub fn repeat_n(&self, count: usize) -> Self {
        if count == 0 || self.is_empty() {
            return Self::flat("");
        }
        if count == 1 {
            return self.clone();
        }
        let units = self.to_utf16_vec();
        let mut out = Vec::with_capacity(units.len().saturating_mul(count));
        for _ in 0..count {
            out.extend_from_slice(&units);
        }
        Self::from_utf16_units(out)
    }

    pub fn pad_start(&self, target_len: usize, pad: &Self) -> Self {
        let cur = self.utf16_len();
        if cur >= target_len || pad.is_empty() {
            return self.clone();
        }
        let needed = target_len - cur;
        let pad_u = pad.to_utf16_vec();
        let mut prefix = Vec::with_capacity(needed);
        while prefix.len() < needed {
            let rem = needed - prefix.len();
            prefix.extend_from_slice(&pad_u[..rem.min(pad_u.len())]);
        }
        prefix.extend_from_slice(&self.to_utf16_vec());
        Self::from_utf16_units(prefix)
    }

    pub fn pad_end(&self, target_len: usize, pad: &Self) -> Self {
        let cur = self.utf16_len();
        if cur >= target_len || pad.is_empty() {
            return self.clone();
        }
        let needed = target_len - cur;
        let pad_u = pad.to_utf16_vec();
        let mut out = self.to_utf16_vec();
        out.reserve(needed);
        let mut added = 0usize;
        while added < needed {
            let rem = needed - added;
            let take = rem.min(pad_u.len());
            out.extend_from_slice(&pad_u[..take]);
            added += take;
        }
        Self::from_utf16_units(out)
    }

    pub fn to_lowercase(&self) -> Self {
        Self::flat(self.to_owned_string().to_lowercase())
    }

    pub fn to_uppercase(&self) -> Self {
        Self::flat(self.to_owned_string().to_uppercase())
    }

    /// Append this string's UTF-16 code units into `out`.
    pub fn write_utf16(&self, out: &mut Vec<u16>) {
        let mut stack: Vec<&PolyString> = vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Flat(s) => out.extend(s.encode_utf16()),
                Self::Repr(r) => r.write_utf16(out),
                Self::Slice { base, start, end } => out.extend(base[*start..*end].encode_utf16()),
                Self::Interned { text, .. } => out.extend(text.encode_utf16()),
                Self::Rope { left, right, .. } => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
    }

    /// Materialize the exact UTF-16 code-unit vector.
    pub fn to_utf16_vec(&self) -> Vec<u16> {
        let mut out = Vec::with_capacity(self.utf16_len());
        self.write_utf16(&mut out);
        out
    }

    /// Append this string's UTF-8 contents into `out` iteratively (stack-safe for deep ropes).
    pub fn write_to(&self, out: &mut String) {
        let mut stack: Vec<&PolyString> = vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Flat(s) => out.push_str(s),
                Self::Repr(r) => r.write_utf8(out),
                Self::Slice { base, start, end } => out.push_str(&base[*start..*end]),
                Self::Interned { text, .. } => out.push_str(text),
                Self::Rope { left, right, .. } => {
                    stack.push(right);
                    stack.push(left);
                }
            }
        }
    }

    /// Materialize this string into an owned [`String`].
    pub fn to_owned_string(&self) -> String {
        let mut out = String::with_capacity(self.byte_len());
        self.write_to(&mut out);
        out
    }

    /// Borrow as a contiguous `&str` when already flat/sliced/interned UTF-8.
    pub fn as_flat_str(&self) -> Option<&str> {
        match self {
            Self::Flat(s) => Some(s),
            Self::Repr(r) => match r.as_ref() {
                PolyStringRepr::Utf8Multibyte(s) => Some(s),
                PolyStringRepr::AsciiOneByte(b) => std::str::from_utf8(b).ok(),
                _ => None,
            },
            Self::Slice { base, start, end } => Some(&base[*start..*end]),
            Self::Interned { text, .. } => Some(text),
            Self::Rope { .. } => None,
        }
    }

    /// Return representation-independent deterministic FNV-1a hash (over UTF-16 code units).
    pub fn stable_hash(&self) -> u64 {
        fnv1a_hash_utf16(&self.to_utf16_vec())
    }

    /// Fast byte-hash helper kept for backward compatibility.
    pub fn fnv_hash(&self) -> u64 {
        self.stable_hash()
    }

    /// Representation-independent 64-bit hash alias.
    #[inline]
    pub fn hash_u64(&self) -> u64 {
        self.stable_hash()
    }
}

#[inline]
fn b_unused(x: usize) -> usize {
    x
}

impl PartialEq for PolyString {
    fn eq(&self, other: &Self) -> bool {
        if let (Self::Interned { id: a, .. }, Self::Interned { id: b, .. }) = (self, other) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (self.as_flat_str(), other.as_flat_str()) {
            return a == b;
        }
        if self.utf16_len() != other.utf16_len() {
            return false;
        }
        self.to_utf16_vec() == other.to_utf16_vec()
    }
}

impl Eq for PolyString {}

impl Hash for PolyString {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.stable_hash().hash(state);
    }
}

impl fmt::Display for PolyString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(s) = self.as_flat_str() {
            f.write_str(s)
        } else {
            f.write_str(&self.to_owned_string())
        }
    }
}

/// Per-isolate string interning table providing O(1) equality for property keys/symbols.
#[derive(Clone, Debug, Default)]
pub struct StringInterner {
    entries: Vec<Arc<str>>,
    hashes: Vec<u64>,
    map: HashMap<Arc<str>, InternedStringId>,
}

impl StringInterner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern `text`, returning an existing [`InternedStringId`] if already present.
    pub fn intern(&mut self, text: &str) -> InternedStringId {
        if let Some(&id) = self.map.get(text) {
            return id;
        }
        let id = InternedStringId(self.entries.len() as u32);
        let arc: Arc<str> = Arc::from(text);
        let hash = fnv1a_hash_utf16(&text.encode_utf16().collect::<Vec<u16>>());
        self.entries.push(Arc::clone(&arc));
        self.hashes.push(hash);
        self.map.insert(arc, id);
        id
    }

    /// Intern `text` and return a [`PolyString::Interned`] handle.
    pub fn intern_poly(&mut self, text: &str) -> PolyString {
        let id = self.intern(text);
        PolyString::Interned {
            id,
            text: Arc::clone(&self.entries[id.0 as usize]),
            hash: self.hashes[id.0 as usize],
        }
    }

    /// Look up the string text for `id`.
    #[inline]
    pub fn resolve(&self, id: InternedStringId) -> Option<&str> {
        self.entries.get(id.0 as usize).map(|s| s.as_ref())
    }

    /// Look up the cached FNV-1a hash for `id`.
    #[inline]
    pub fn hash_of(&self, id: InternedStringId) -> Option<u64> {
        self.hashes.get(id.0 as usize).copied()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
