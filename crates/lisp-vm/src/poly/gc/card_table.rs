#![forbid(unsafe_code)]
//! 512-byte granularity write-barrier card table tracking old → young references.

/// Byte span covered by a single card entry.
pub const CARD_SIZE: usize = 512;

/// Card table marking dirty 512-byte regions in old space.
#[derive(Clone, Debug)]
pub struct CardTable {
    cards: Vec<u8>,
    dirty_count: usize,
}

impl Default for CardTable {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl CardTable {
    /// Allocate a clean card table covering `card_count * 512` bytes.
    pub fn new(card_count: usize) -> Self {
        Self {
            cards: vec![0u8; card_count.max(1)],
            dirty_count: 0,
        }
    }

    #[inline]
    pub fn card_index(byte_offset: usize) -> usize {
        byte_offset / CARD_SIZE
    }

    /// Record a write at `byte_offset` from old space into young space.
    #[inline]
    pub fn mark_dirty(&mut self, byte_offset: usize) {
        let idx = Self::card_index(byte_offset);
        if idx >= self.cards.len() {
            self.cards.resize(idx + 1, 0);
        }
        if self.cards[idx] == 0 {
            self.cards[idx] = 1;
            self.dirty_count += 1;
        }
    }

    #[inline]
    pub fn is_dirty(&self, byte_offset: usize) -> bool {
        let idx = Self::card_index(byte_offset);
        self.cards.get(idx).copied().unwrap_or(0) != 0
    }

    /// Yield all dirty card indices and clear them.
    pub fn drain_dirty(&mut self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.dirty_count);
        for (idx, flag) in self.cards.iter_mut().enumerate() {
            if *flag != 0 {
                *flag = 0;
                out.push(idx);
            }
        }
        self.dirty_count = 0;
        out
    }

    pub fn clear(&mut self) {
        self.cards.fill(0);
        self.dirty_count = 0;
    }

    #[inline]
    pub fn dirty_count(&self) -> usize {
        self.dirty_count
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.cards.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }
}
