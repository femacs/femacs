#![forbid(unsafe_code)]
//! Safepoint stackmaps mapping native PC offsets to live managed register bitmaps.

/// Single safepoint descriptor emitted by Tier 1 Sparkplug or Tier 2 Maglev.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackMapEntry {
    pub pc_offset: u32,
    pub bc_pc: u32,
    pub frame_slots: u16,
    /// Bit `i` set => register/slot `i` holds a live GC-traced reference.
    pub ref_bitmap: u64,
}

/// Ordered safepoint table attached to a compiled code object.
#[derive(Clone, Debug, Default)]
pub struct StackMapTable {
    entries: Vec<StackMapEntry>,
}

impl StackMapTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, entry: StackMapEntry) {
        self.entries.push(entry);
    }

    pub fn sort(&mut self) {
        self.entries.sort_by_key(|e| e.pc_offset);
    }

    /// Look up the exact safepoint record for `pc_offset`.
    pub fn lookup(&self, pc_offset: u32) -> Option<&StackMapEntry> {
        self.entries
            .binary_search_by_key(&pc_offset, |e| e.pc_offset)
            .ok()
            .map(|idx| &self.entries[idx])
    }

    #[inline]
    pub fn entries(&self) -> &[StackMapEntry] {
        &self.entries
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
