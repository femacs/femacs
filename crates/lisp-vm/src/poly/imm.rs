#![forbid(unsafe_code)]
//! Internal immediate value tags (`ImmKind`) encoded in `Lisp_Type_Unused0` (`0b001`).
//!
//! Layout within a 64-bit `Lisp_Object` word:
//! - bits `0..3`: `0b001` (`Lisp_Type::Lisp_Type_Unused0`)
//! - bits `3..6`: `ImmKind` discriminant (`1..=7`)
//! - bits `6..8`: reserved zero
//! - bits `8..32`: optional 24-bit payload (Unicode scalar for `SmallChar`)

/// Low 3-bit LSB tag reserved for internal polyglot immediates (`Lisp_Type_Unused0`).
pub const POLY_IMM_TAG: usize = 1;
/// Mask extracting the low 3-bit `Lisp_Type` tag.
pub const POLY_IMM_TAG_MASK: usize = 0b111;
/// Bit shift of the `ImmKind` discriminant.
pub const POLY_IMM_KIND_SHIFT: u32 = 3;
/// Mask extracting the 3-bit `ImmKind` discriminant after shifting.
pub const POLY_IMM_KIND_MASK: usize = 0b111;
/// Bit shift of the optional immediate payload.
pub const POLY_IMM_PAYLOAD_SHIFT: u32 = 8;
/// Mask extracting the 24-bit payload after shifting.
pub const POLY_IMM_PAYLOAD_MASK: usize = 0x00FF_FFFF;

/// Internal immediate kinds sharing the `0b001` tag slot.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImmKind {
    JsFalse = 1,
    JsTrue = 2,
    JsNull = 3,
    JsUndefined = 4,
    TheHole = 5,
    DeletedEntry = 6,
    SmallChar = 7,
}

impl ImmKind {
    /// Convert a raw 3-bit discriminant into an [`ImmKind`].
    #[inline(always)]
    pub const fn from_discriminant(disc: u8) -> Option<Self> {
        match disc {
            1 => Some(Self::JsFalse),
            2 => Some(Self::JsTrue),
            3 => Some(Self::JsNull),
            4 => Some(Self::JsUndefined),
            5 => Some(Self::TheHole),
            6 => Some(Self::DeletedEntry),
            7 => Some(Self::SmallChar),
            _ => None,
        }
    }

    /// JavaScript `typeof` string for this immediate value.
    #[inline]
    pub const fn js_typeof(self) -> &'static str {
        match self {
            Self::JsFalse | Self::JsTrue => "boolean",
            Self::JsNull => "object",
            Self::JsUndefined => "undefined",
            Self::SmallChar => "string",
            Self::TheHole | Self::DeletedEntry => "internal",
        }
    }

    /// Whether this immediate is truthy in JavaScript semantics.
    #[inline]
    pub const fn is_js_truthy(self, payload: u32) -> bool {
        match self {
            Self::JsTrue => true,
            Self::SmallChar => payload != 0 || true,
            Self::JsFalse | Self::JsNull | Self::JsUndefined | Self::TheHole | Self::DeletedEntry => {
                false
            }
        }
    }

    /// Human-readable diagnostic/printer label for this immediate.
    #[inline]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::JsFalse => "#<js:false>",
            Self::JsTrue => "#<js:true>",
            Self::JsNull => "#<js:null>",
            Self::JsUndefined => "#<js:undefined>",
            Self::TheHole => "#<poly:hole>",
            Self::DeletedEntry => "#<poly:deleted>",
            Self::SmallChar => "#<poly:small-char>",
        }
    }
}

/// Encode an [`ImmKind`] and 24-bit payload into a tagged raw `Lisp_Object` word.
#[inline(always)]
pub const fn encode_imm(kind: ImmKind, payload: u32) -> usize {
    POLY_IMM_TAG
        | ((kind as usize) << POLY_IMM_KIND_SHIFT)
        | (((payload as usize) & POLY_IMM_PAYLOAD_MASK) << POLY_IMM_PAYLOAD_SHIFT)
}

/// Return `true` when `raw` holds a valid encoded [`ImmKind`] immediate.
#[inline(always)]
pub const fn is_poly_imm_raw(raw: usize) -> bool {
    if (raw & POLY_IMM_TAG_MASK) != POLY_IMM_TAG {
        return false;
    }
    let disc = ((raw >> POLY_IMM_KIND_SHIFT) & POLY_IMM_KIND_MASK) as u8;
    ImmKind::from_discriminant(disc).is_some()
}

/// Decode a raw `Lisp_Object` word into `(ImmKind, payload)` if valid.
#[inline(always)]
pub const fn decode_imm(raw: usize) -> Option<(ImmKind, u32)> {
    if (raw & POLY_IMM_TAG_MASK) != POLY_IMM_TAG {
        return None;
    }
    let disc = ((raw >> POLY_IMM_KIND_SHIFT) & POLY_IMM_KIND_MASK) as u8;
    let kind = match ImmKind::from_discriminant(disc) {
        Some(k) => k,
        None => return None,
    };
    let payload = ((raw >> POLY_IMM_PAYLOAD_SHIFT) & POLY_IMM_PAYLOAD_MASK) as u32;
    Some((kind, payload))
}

/// Compute a deterministic hash for a valid internal immediate word.
#[inline]
pub const fn hash_imm(kind: ImmKind, payload: u32) -> u64 {
    let base = 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(kind as u64 + 17);
    base ^ ((payload as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9u64))
}

/// Format an immediate value for `prin1`/`princ` output.
pub fn format_imm(kind: ImmKind, payload: u32) -> String {
    match kind {
        ImmKind::SmallChar => match char::from_u32(payload) {
            Some(ch) => format!("#<poly:char {ch:?}>"),
            None => format!("#<poly:char U+{payload:04X}>"),
        },
        other => other.display_name().to_string(),
    }
}

/// Canonical `cl-type-of` / Lisp type symbol name for an immediate.
#[inline]
pub const fn imm_type_name(kind: ImmKind) -> &'static str {
    match kind {
        ImmKind::JsFalse | ImmKind::JsTrue => "poly-bool",
        ImmKind::JsNull => "poly-null",
        ImmKind::JsUndefined => "poly-undefined",
        ImmKind::TheHole => "poly-hole",
        ImmKind::DeletedEntry => "poly-deleted",
        ImmKind::SmallChar => "poly-small-char",
    }
}

/// Encode a JS boolean as a raw immediate word.
#[inline(always)]
pub const fn encode_js_bool(value: bool) -> usize {
    if value {
        encode_imm(ImmKind::JsTrue, 0)
    } else {
        encode_imm(ImmKind::JsFalse, 0)
    }
}

/// Encode a Unicode scalar value as a `SmallChar` raw immediate word.
#[inline(always)]
pub const fn encode_small_char(ch: char) -> usize {
    encode_imm(ImmKind::SmallChar, ch as u32)
}

/// Decode a `SmallChar` immediate into a Rust `char`.
#[inline]
pub fn decode_small_char(raw: usize) -> Option<char> {
    match decode_imm(raw) {
        Some((ImmKind::SmallChar, cp)) => char::from_u32(cp),
        _ => None,
    }
}
