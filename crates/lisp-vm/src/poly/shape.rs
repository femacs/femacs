#![forbid(unsafe_code)]
//! Hidden classes (`Shape`), property descriptors, and transition trees.
//!
//! Objects transition monotonically through shared shapes on property addition so
//! monomorphic/polymorphic inline caches (`FeedbackVector`) can resolve field
//! offsets in O(1). Once an object exceeds [`DICT_MODE_THRESHOLD`] properties or
//! deletes a non-terminal property, it falls back cleanly to dictionary mode.

use std::collections::HashMap;

/// Unique identifier for a [`Shape`] inside a [`ShapeTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShapeId(pub u32);

impl ShapeId {
    /// Root empty-object shape allocated for every [`ShapeTable`].
    pub const EMPTY: Self = Self(0);
}

/// Maximum number of inline/fast-property slots before transitioning to dictionary mode.
pub const DICT_MODE_THRESHOLD: usize = 64;

/// ECMAScript-style property attribute bitmask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PropAttr(pub u8);

impl PropAttr {
    pub const WRITABLE: u8 = 0b001;
    pub const ENUMERABLE: u8 = 0b010;
    pub const CONFIGURABLE: u8 = 0b100;

    /// Standard data property (`writable: true, enumerable: true, configurable: true`).
    pub const DEFAULT: Self = Self(Self::WRITABLE | Self::ENUMERABLE | Self::CONFIGURABLE);
    /// Non-writable, non-enumerable, non-configurable internal property.
    pub const FROZEN: Self = Self(0);
    /// Read-only enumerable property.
    pub const READONLY_ENUM: Self = Self(Self::ENUMERABLE);

    #[inline]
    pub const fn writable(self) -> bool {
        (self.0 & Self::WRITABLE) != 0
    }

    #[inline]
    pub const fn enumerable(self) -> bool {
        (self.0 & Self::ENUMERABLE) != 0
    }

    #[inline]
    pub const fn configurable(self) -> bool {
        (self.0 & Self::CONFIGURABLE) != 0
    }
}

/// Metadata stored per property inside a [`Shape`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyDescriptor {
    pub name: String,
    pub slot: u32,
    pub attrs: PropAttr,
}

/// Transition edge key from one shape to a child shape.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TransitionKey {
    name: String,
    attrs: PropAttr,
}

/// Immutable descriptor node inside a [`ShapeTable`] transition tree.
#[derive(Clone, Debug)]
pub struct Shape {
    pub id: ShapeId,
    pub parent: Option<ShapeId>,
    pub proto_id: Option<u64>,
    pub property_count: u32,
    pub is_dictionary: bool,
    pub is_frozen: bool,
    descriptors: Vec<PropertyDescriptor>,
    lookup: HashMap<String, usize>,
    transitions: HashMap<TransitionKey, ShapeId>,
}

impl Shape {
    fn new_empty(id: ShapeId, proto_id: Option<u64>) -> Self {
        Self {
            id,
            parent: None,
            proto_id,
            property_count: 0,
            is_dictionary: false,
            is_frozen: false,
            descriptors: Vec::new(),
            lookup: HashMap::new(),
            transitions: HashMap::new(),
        }
    }

    /// Look up a property descriptor by name in O(1).
    #[inline]
    pub fn descriptor(&self, name: &str) -> Option<&PropertyDescriptor> {
        self.lookup.get(name).map(|&idx| &self.descriptors[idx])
    }

    /// Look up the fast property slot index for `name`.
    #[inline]
    pub fn lookup_slot(&self, name: &str) -> Option<u32> {
        self.descriptor(name).map(|d| d.slot)
    }

    /// Ordered slice of all property descriptors on this shape.
    #[inline]
    pub fn descriptors(&self) -> &[PropertyDescriptor] {
        &self.descriptors
    }
}

/// Per-isolate hidden class table owning all [`Shape`] nodes and transition edges.
#[derive(Clone, Debug)]
pub struct ShapeTable {
    shapes: Vec<Shape>,
    root_by_proto: HashMap<Option<u64>, ShapeId>,
}

impl Default for ShapeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ShapeTable {
    /// Create a new [`ShapeTable`] pre-seeded with [`ShapeId::EMPTY`].
    pub fn new() -> Self {
        let root = Shape::new_empty(ShapeId::EMPTY, None);
        let mut root_by_proto = HashMap::new();
        root_by_proto.insert(None, ShapeId::EMPTY);
        Self {
            shapes: vec![root],
            root_by_proto,
        }
    }

    /// Return the empty root shape for the given optional prototype handle id.
    pub fn root_for_proto(&mut self, proto_id: Option<u64>) -> ShapeId {
        if let Some(&id) = self.root_by_proto.get(&proto_id) {
            return id;
        }
        let id = ShapeId(self.shapes.len() as u32);
        self.shapes.push(Shape::new_empty(id, proto_id));
        self.root_by_proto.insert(proto_id, id);
        id
    }

    /// Borrow a [`Shape`] by id.
    #[inline]
    pub fn get(&self, id: ShapeId) -> Option<&Shape> {
        self.shapes.get(id.0 as usize)
    }

    /// Total number of allocated shapes.
    #[inline]
    pub fn len(&self) -> usize {
        self.shapes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    /// Look up the fast property slot index on `id`.
    #[inline]
    pub fn lookup_slot(&self, id: ShapeId, name: &str) -> Option<u32> {
        self.shapes.get(id.0 as usize)?.lookup_slot(name)
    }

    /// Transition `id` by adding property `name` with `attrs`.
    ///
    /// Returns `(next_shape_id, slot_index, entered_dictionary_mode)`.
    pub fn transition_add(
        &mut self,
        id: ShapeId,
        name: &str,
        attrs: PropAttr,
    ) -> (ShapeId, u32, bool) {
        let idx = id.0 as usize;
        if let Some(existing) = self.shapes[idx].lookup.get(name) {
            let slot = self.shapes[idx].descriptors[*existing].slot;
            return (id, slot, self.shapes[idx].is_dictionary);
        }
        let key = TransitionKey {
            name: name.to_string(),
            attrs,
        };
        if let Some(&child_id) = self.shapes[idx].transitions.get(&key) {
            let child = &self.shapes[child_id.0 as usize];
            let slot = child.lookup_slot(name).unwrap_or(0);
            return (child_id, slot, child.is_dictionary);
        }
        if self.shapes[idx].is_dictionary
            || self.shapes[idx].descriptors.len() >= DICT_MODE_THRESHOLD
        {
            return (id, 0, true);
        }
        let slot = self.shapes[idx].property_count;
        let proto_id = self.shapes[idx].proto_id;
        let mut descriptors = self.shapes[idx].descriptors.clone();
        let mut lookup = self.shapes[idx].lookup.clone();
        lookup.insert(name.to_string(), descriptors.len());
        descriptors.push(PropertyDescriptor {
            name: name.to_string(),
            slot,
            attrs,
        });
        let child_id = ShapeId(self.shapes.len() as u32);
        let child = Shape {
            id: child_id,
            parent: Some(id),
            proto_id,
            property_count: slot + 1,
            is_dictionary: false,
            is_frozen: false,
            descriptors,
            lookup,
            transitions: HashMap::new(),
        };
        self.shapes.push(child);
        self.shapes[idx].transitions.insert(key, child_id);
        (child_id, slot, false)
    }

    /// Derive a frozen shape variant mirroring `id` (used for `Object.freeze`).
    pub fn derive_frozen(&mut self, id: ShapeId) -> ShapeId {
        let idx = id.0 as usize;
        if self.shapes[idx].is_frozen {
            return id;
        }
        let mut cloned = self.shapes[idx].clone();
        let new_id = ShapeId(self.shapes.len() as u32);
        cloned.id = new_id;
        cloned.parent = Some(id);
        cloned.is_frozen = true;
        cloned.transitions.clear();
        for desc in &mut cloned.descriptors {
            desc.attrs = PropAttr(desc.attrs.0 & PropAttr::ENUMERABLE);
        }
        self.shapes.push(cloned);
        new_id
    }

    /// Number of transition edges recorded out of `id`.
    pub fn transition_count(&self, id: ShapeId) -> usize {
        self.shapes
            .get(id.0 as usize)
            .map_or(0, |s| s.transitions.len())
    }
}

/// Property storage backing a `PVEC_POLY_OBJECT`.
#[derive(Clone, Debug)]
pub struct PolyObjectData<V> {
    pub shape_id: ShapeId,
    pub proto_id: Option<u64>,
    pub slots: Vec<V>,
    pub dict: Option<HashMap<String, (V, PropAttr)>>,
    pub extensible: bool,
    pub sealed: bool,
    pub frozen: bool,
}

impl<V: Clone> PolyObjectData<V> {
    /// Allocate a new empty object with the given initial shape and optional prototype.
    pub fn new(shape_id: ShapeId, proto_id: Option<u64>) -> Self {
        Self {
            shape_id,
            proto_id,
            slots: Vec::new(),
            dict: None,
            extensible: true,
            sealed: false,
            frozen: false,
        }
    }

    /// Read a property by name from fast slots or dictionary fallback.
    pub fn get(&self, shapes: &ShapeTable, name: &str) -> Option<&V> {
        if let Some(dict) = &self.dict {
            return dict.get(name).map(|(v, _)| v);
        }
        let slot = shapes.lookup_slot(self.shape_id, name)? as usize;
        self.slots.get(slot)
    }

    /// Read a property using a pre-resolved inline-cache `(ShapeId, slot)` pair.
    #[inline]
    pub fn get_cached(&self, expected_shape: ShapeId, slot: u32) -> Option<&V> {
        if self.dict.is_none() && self.shape_id == expected_shape {
            self.slots.get(slot as usize)
        } else {
            None
        }
    }

    /// Write a property, transitioning the object's shape or promoting to dictionary mode.
    /// Returns `Ok(slot)` when stored in fast slots, or `Ok(u32::MAX)` in dictionary mode.
    pub fn set(
        &mut self,
        shapes: &mut ShapeTable,
        name: &str,
        value: V,
        attrs: PropAttr,
    ) -> Result<u32, &'static str> {
        if self.frozen {
            return Err("object is frozen");
        }
        if let Some(dict) = &mut self.dict {
            if let Some((entry, existing_attrs)) = dict.get_mut(name) {
                if !existing_attrs.writable() {
                    return Err("property is read-only");
                }
                *entry = value;
                return Ok(u32::MAX);
            }
            if !self.extensible {
                return Err("object is not extensible");
            }
            dict.insert(name.to_string(), (value, attrs));
            return Ok(u32::MAX);
        }
        if let Some(desc) = shapes
            .get(self.shape_id)
            .and_then(|s| s.descriptor(name))
            .cloned()
        {
            if !desc.attrs.writable() {
                return Err("property is read-only");
            }
            let idx = desc.slot as usize;
            if idx >= self.slots.len() {
                self.slots.resize(idx + 1, value.clone());
            }
            self.slots[idx] = value;
            return Ok(desc.slot);
        }
        if !self.extensible {
            return Err("object is not extensible");
        }
        let (next_shape, slot, use_dict) = shapes.transition_add(self.shape_id, name, attrs);
        if use_dict {
            self.materialize_dict(shapes);
            if let Some(dict) = &mut self.dict {
                dict.insert(name.to_string(), (value, attrs));
            }
            return Ok(u32::MAX);
        }
        self.shape_id = next_shape;
        let idx = slot as usize;
        if idx == self.slots.len() {
            self.slots.push(value);
        } else if idx > self.slots.len() {
            self.slots.resize(idx + 1, value.clone());
            self.slots[idx] = value;
        } else {
            self.slots[idx] = value;
        }
        Ok(slot)
    }

    /// Delete a property, materializing dictionary mode when necessary.
    pub fn delete(&mut self, shapes: &ShapeTable, name: &str) -> Result<bool, &'static str> {
        if self.frozen || self.sealed {
            return Err("cannot delete property on sealed/frozen object");
        }
        if self.dict.is_none() {
            if let Some(desc) = shapes.get(self.shape_id).and_then(|s| s.descriptor(name)) {
                if !desc.attrs.configurable() {
                    return Ok(false);
                }
                self.materialize_dict(shapes);
            } else {
                return Ok(true);
            }
        }
        if let Some(dict) = &mut self.dict {
            if let Some((_, attrs)) = dict.get(name) {
                if !attrs.configurable() {
                    return Ok(false);
                }
            }
            dict.remove(name);
        }
        Ok(true)
    }

    /// Return enumerable own property names in deterministic insertion order.
    pub fn own_keys(&self, shapes: &ShapeTable) -> Vec<String> {
        if let Some(dict) = &self.dict {
            let mut keys: Vec<String> = dict
                .iter()
                .filter(|(_, (_, a))| a.enumerable())
                .map(|(k, _)| k.clone())
                .collect();
            keys.sort();
            return keys;
        }
        let Some(shape) = shapes.get(self.shape_id) else {
            return Vec::new();
        };
        shape
            .descriptors()
            .iter()
            .filter(|d| d.attrs.enumerable())
            .map(|d| d.name.clone())
            .collect()
    }

    /// Convert fast shape-indexed slots into a dictionary map.
    pub fn materialize_dict(&mut self, shapes: &ShapeTable) {
        if self.dict.is_some() {
            return;
        }
        let mut map = HashMap::new();
        if let Some(shape) = shapes.get(self.shape_id) {
            for desc in shape.descriptors() {
                if let Some(val) = self.slots.get(desc.slot as usize) {
                    map.insert(desc.name.clone(), (val.clone(), desc.attrs));
                }
            }
        }
        self.dict = Some(map);
        self.slots.clear();
    }
}
