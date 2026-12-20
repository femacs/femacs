#![forbid(unsafe_code)]
//! Inline-cache feedback vectors (`FeedbackVector`) driving Tier 1/Tier 2 tier-up.

use super::shape::ShapeId;

/// Maximum entries tracked in a polymorphic inline cache before becoming megamorphic.
pub const POLY_IC_LIMIT: usize = 4;
/// Invocation count threshold for promoting Tier 0 → Tier 1 Sparkplug.
pub const SPARKPLUG_THRESHOLD: u32 = 8;
/// Invocation count threshold for promoting Tier 1 → Tier 2 Maglev + Cranelift.
pub const MAGLEV_THRESHOLD: u32 = 64;

/// Observed value type lattice recorded at arithmetic / comparison sites.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeFeedback {
    None,
    Int,
    Float,
    Number,
    String,
    Bool,
    Object,
    Any,
}

impl TypeFeedback {
    /// Join two type observations in the feedback lattice.
    pub fn join(self, other: Self) -> Self {
        if self == Self::None {
            return other;
        }
        if other == Self::None || self == other {
            return self;
        }
        match (self, other) {
            (Self::Int, Self::Float)
            | (Self::Float, Self::Int)
            | (Self::Int, Self::Number)
            | (Self::Number, Self::Int)
            | (Self::Float, Self::Number)
            | (Self::Number, Self::Float) => Self::Number,
            _ => Self::Any,
        }
    }

    #[inline]
    pub fn is_int_only(self) -> bool {
        self == Self::Int
    }
}

/// Property-access inline cache state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IcState {
    Uninit,
    Monomorphic { shape: ShapeId, slot: u32 },
    Polymorphic(Vec<(ShapeId, u32)>),
    Megamorphic,
}

impl IcState {
    /// Record an observed `(shape, slot)` lookup outcome.
    pub fn record(&mut self, shape: ShapeId, slot: u32) {
        match self {
            Self::Uninit => *self = Self::Monomorphic { shape, slot },
            Self::Monomorphic { shape: s0, slot: p0 } => {
                if *s0 == shape {
                    *p0 = slot;
                } else {
                    *self = Self::Polymorphic(vec![(*s0, *p0), (shape, slot)]);
                }
            }
            Self::Polymorphic(entries) => {
                if let Some((_, existing_slot)) = entries.iter_mut().find(|(s, _)| *s == shape) {
                    *existing_slot = slot;
                } else if entries.len() < POLY_IC_LIMIT {
                    entries.push((shape, slot));
                } else {
                    *self = Self::Megamorphic;
                }
            }
            Self::Megamorphic => {}
        }
    }

    /// Look up a cached slot for `shape`.
    #[inline]
    pub fn lookup(&self, shape: ShapeId) -> Option<u32> {
        match self {
            Self::Monomorphic { shape: s0, slot } if *s0 == shape => Some(*slot),
            Self::Polymorphic(entries) => entries.iter().find(|(s, _)| *s == shape).map(|(_, p)| *p),
            _ => None,
        }
    }

    /// True if cache is megamorphic.
    #[inline]
    pub fn is_megamorphic(&self) -> bool {
        matches!(self, Self::Megamorphic)
    }
}

/// Combined feedback slot attached to a bytecode instruction.
#[derive(Clone, Debug)]
pub struct FeedbackSlot {
    pub ic: IcState,
    pub ty: TypeFeedback,
    pub hits: u64,
    pub misses: u64,
    pub call_target_proto: Option<u64>,
    pub polymorphic_call: bool,
}

impl Default for FeedbackSlot {
    fn default() -> Self {
        Self {
            ic: IcState::Uninit,
            ty: TypeFeedback::None,
            hits: 0,
            misses: 0,
            call_target_proto: None,
            polymorphic_call: false,
        }
    }
}

/// Per-prototype feedback vector tracking call counts, backedges, and IC slots.
#[derive(Clone, Debug)]
pub struct FeedbackVector {
    pub proto_id: u64,
    pub invocations: u32,
    pub loop_backedges: u32,
    pub deopt_count: u32,
    pub slots: Vec<FeedbackSlot>,
}

impl FeedbackVector {
    pub fn new(proto_id: u64, slot_count: usize) -> Self {
        Self {
            proto_id,
            invocations: 0,
            loop_backedges: 0,
            deopt_count: 0,
            slots: vec![FeedbackSlot::default(); slot_count],
        }
    }

    #[inline]
    pub fn record_invocation(&mut self) -> u32 {
        self.invocations = self.invocations.saturating_add(1);
        self.invocations
    }

    #[inline]
    pub fn record_backedge(&mut self) -> u32 {
        self.loop_backedges = self.loop_backedges.saturating_add(1);
        self.loop_backedges
    }

    #[inline]
    pub fn record_deopt(&mut self) {
        self.deopt_count = self.deopt_count.saturating_add(1);
    }

    pub fn record_type(&mut self, slot_idx: u16, ty: TypeFeedback) {
        if let Some(slot) = self.slots.get_mut(slot_idx as usize) {
            slot.ty = slot.ty.join(ty);
        }
    }

    pub fn record_ic(&mut self, slot_idx: u16, shape: ShapeId, prop_slot: u32, hit: bool) {
        if let Some(slot) = self.slots.get_mut(slot_idx as usize) {
            if hit {
                slot.hits = slot.hits.saturating_add(1);
            } else {
                slot.misses = slot.misses.saturating_add(1);
                slot.ic.record(shape, prop_slot);
            }
        }
    }

    pub fn record_call(&mut self, slot_idx: u16, target_proto: u64) {
        if let Some(slot) = self.slots.get_mut(slot_idx as usize) {
            match slot.call_target_proto {
                None => slot.call_target_proto = Some(target_proto),
                Some(prev) if prev == target_proto => slot.hits = slot.hits.saturating_add(1),
                Some(_) => {
                    slot.polymorphic_call = true;
                    slot.misses = slot.misses.saturating_add(1);
                }
            }
        }
    }

    #[inline]
    pub fn should_tier_sparkplug(&self) -> bool {
        self.invocations >= SPARKPLUG_THRESHOLD || self.loop_backedges >= SPARKPLUG_THRESHOLD * 4
    }

    #[inline]
    pub fn should_tier_maglev(&self) -> bool {
        self.deopt_count < 8
            && (self.invocations >= MAGLEV_THRESHOLD
                || self.loop_backedges >= MAGLEV_THRESHOLD * 4)
    }

    pub fn total_ic_misses(&self) -> u64 {
        self.slots.iter().map(|s| s.misses).sum()
    }
}
