#![forbid(unsafe_code)]
//! Exact rooting scopes (`HandleScope`, `HandleSlot`, `GlobalHandle`) for moving GC.

/// Opaque GC-relocatable object reference inside the exact moving heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GcObjRef(pub u32);

impl GcObjRef {
    pub const NULL: Self = Self(u32::MAX);

    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == u32::MAX
    }
}

/// Index into a [`HandleArena`] kept live for the duration of a [`HandleScope`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocalHandle(pub usize);

/// Arena storing exact roots updated in place during Cheney scavenging.
#[derive(Clone, Debug, Default)]
pub struct HandleArena {
    slots: Vec<GcObjRef>,
    scope_marks: Vec<usize>,
    globals: Vec<(u64, GcObjRef)>,
    next_global_id: u64,
}

impl HandleArena {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a new lexical rooting scope.
    pub fn enter_scope(&mut self) -> usize {
        let mark = self.slots.len();
        self.scope_marks.push(mark);
        mark
    }

    /// Pop the innermost rooting scope, releasing all locals allocated inside it.
    pub fn exit_scope(&mut self) {
        if let Some(mark) = self.scope_marks.pop() {
            self.slots.truncate(mark);
        }
    }

    /// Root an object reference inside the current scope.
    pub fn create_local(&mut self, obj: GcObjRef) -> LocalHandle {
        let idx = self.slots.len();
        self.slots.push(obj);
        LocalHandle(idx)
    }

    /// Read the (possibly relocated) object reference held by `handle`.
    #[inline]
    pub fn read_local(&self, handle: LocalHandle) -> Option<GcObjRef> {
        self.slots.get(handle.0).copied()
    }

    /// Pin a persistent global handle surviving scope exits.
    pub fn create_global(&mut self, obj: GcObjRef) -> u64 {
        let id = self.next_global_id;
        self.next_global_id = self.next_global_id.wrapping_add(1);
        self.globals.push((id, obj));
        id
    }

    pub fn read_global(&self, id: u64) -> Option<GcObjRef> {
        self.globals.iter().find(|(gid, _)| *gid == id).map(|(_, r)| *r)
    }

    pub fn release_global(&mut self, id: u64) {
        self.globals.retain(|(gid, _)| *gid != id);
    }

    /// Visit every live root slot mutably so a moving collector can rewrite forwarding refs.
    pub fn visit_roots_mut(&mut self, mut f: impl FnMut(&mut GcObjRef)) {
        for slot in &mut self.slots {
            f(slot);
        }
        for (_, slot) in &mut self.globals {
            f(slot);
        }
    }

    #[inline]
    pub fn live_local_count(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    pub fn live_global_count(&self) -> usize {
        self.globals.len()
    }
}
