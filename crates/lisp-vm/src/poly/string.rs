#![forbid(unsafe_code)]
//! Unified polymorphic string representation (`Flat`, `Rope`, `Slice`, `Interned`).
//!
//! Avoids quadratic concatenation via O(1) balanced [`PolyString::Rope`] nodes and
//! caches deterministic FNV-1a hashes on interned symbols/property keys.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Handle to an interned string stored inside a [`StringInterner`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InternedStringId(pub u32);

/// Deterministic 64-bit FNV-1a hash used for cross-platform stable string hashing.
#[inline]
pub fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

/// Polymorphic immutable string node shared across all four frontend languages.
#[derive(Clone, Debug)]
pub enum PolyString {
    /// Contiguous UTF-8 storage.
    Flat(Arc<str>),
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

/// Threshold below which concatenation produces a flat string directly.
const ROPE_CONCAT_THRESHOLD: usize = 32;
/// Maximum rope depth before eagerly flattening to prevent stack overflow.
const MAX_ROPE_DEPTH: u16 = 48;

impl PolyString {
    /// Construct a flat string from any `Into<Arc<str>>`.
    #[inline]
    pub fn flat(s: impl Into<Arc<str>>) -> Self {
        Self::Flat(s.into())
    }

    /// Return total UTF-8 byte length in O(1).
    #[inline]
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Flat(s) => s.len(),
            Self::Rope { byte_len, .. } => *byte_len,
            Self::Slice { start, end, .. } => end.saturating_sub(*start),
            Self::Interned { text, .. } => text.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.byte_len() == 0
    }

    /// Return nesting depth (0 for flat/slice/interned).
    #[inline]
    pub fn rope_depth(&self) -> u16 {
        match self {
            Self::Rope { depth, .. } => *depth,
            _ => 0,
        }
    }

    /// Concatenate two strings using O(1) rope nodes for larger payloads.
    pub fn concat(left: &Self, right: &Self) -> Self {
        if left.is_empty() {
            return right.clone();
        }
        if right.is_empty() {
            return left.clone();
        }
        let total = left.byte_len().saturating_add(right.byte_len());
        let depth = left.rope_depth().max(right.rope_depth()).saturating_add(1);
        if total <= ROPE_CONCAT_THRESHOLD || depth > MAX_ROPE_DEPTH {
            let mut buf = String::with_capacity(total);
            left.write_to(&mut buf);
            right.write_to(&mut buf);
            return Self::Flat(Arc::from(buf));
        }
        Self::Rope {
            left: Arc::new(left.clone()),
            right: Arc::new(right.clone()),
            byte_len: total,
            depth,
        }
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

    /// Append this string's UTF-8 contents into `out` iteratively (stack-safe for deep ropes).
    pub fn write_to(&self, out: &mut String) {
        let mut stack: Vec<&PolyString> = vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Flat(s) => out.push_str(s),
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

    /// Borrow as a contiguous `&str` when already flat/sliced/interned.
    pub fn as_flat_str(&self) -> Option<&str> {
        match self {
            Self::Flat(s) => Some(s),
            Self::Slice { base, start, end } => Some(&base[*start..*end]),
            Self::Interned { text, .. } => Some(text),
            Self::Rope { .. } => None,
        }
    }

    /// Compute the deterministic FNV-1a hash of this string.
    pub fn hash_u64(&self) -> u64 {
        if let Self::Interned { hash, .. } = self {
            return *hash;
        }
        if let Some(s) = self.as_flat_str() {
            return fnv1a_hash(s.as_bytes());
        }
        let owned = self.to_owned_string();
        fnv1a_hash(owned.as_bytes())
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

impl PartialEq for PolyString {
    fn eq(&self, other: &Self) -> bool {
        if let (Self::Interned { id: a, .. }, Self::Interned { id: b, .. }) = (self, other) {
            return a == b;
        }
        if self.byte_len() != other.byte_len() {
            return false;
        }
        match (self.as_flat_str(), other.as_flat_str()) {
            (Some(a), Some(b)) => a == b,
            _ => self.to_owned_string() == other.to_owned_string(),
        }
    }
}

impl Eq for PolyString {}

/// Per-isolate string interning table.
#[derive(Clone, Debug, Default)]
pub struct StringInterner {
    entries: Vec<(Arc<str>, u64)>,
    index: HashMap<Arc<str>, InternedStringId>,
}

impl StringInterner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern `text`, returning a reusable [`PolyString::Interned`].
    pub fn intern(&mut self, text: &str) -> PolyString {
        if let Some(&id) = self.index.get(text) {
            let (stored, hash) = &self.entries[id.0 as usize];
            return PolyString::Interned {
                id,
                text: Arc::clone(stored),
                hash: *hash,
            };
        }
        let arc: Arc<str> = Arc::from(text);
        let hash = fnv1a_hash(text.as_bytes());
        let id = InternedStringId(self.entries.len() as u32);
        self.entries.push((Arc::clone(&arc), hash));
        self.index.insert(Arc::clone(&arc), id);
        PolyString::Interned {
            id,
            text: arc,
            hash,
        }
    }

    /// Look up an interned string by its id.
    #[inline]
    pub fn get(&self, id: InternedStringId) -> Option<&str> {
        self.entries.get(id.0 as usize).map(|(s, _)| s.as_ref())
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
