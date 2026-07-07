//! Dynamic (script-defined) components — no per-component Rust type.
//!
//! A script's `#[component] struct Health { value: f32 }` has no Rust
//! counterpart. Instead every script component/resource is stored in the World
//! as a single shared cell, [`ScriptComponent`], holding a boxed
//! [`PartialReflect`] value (a [`DynamicStruct`] carrying the fields). Each
//! script type gets its own [`ComponentId`] via a distinct descriptor *name* —
//! the descriptor's `type_id` is `None`, so the World treats it purely as
//! opaque bytes with the shared cell's layout.
//!
//! This is what lets scripts define unlimited components without any Rust
//! definition: the only fixed Rust types are the leaf primitives and this one
//! storage cell.

use std::alloc::Layout;

use bevy_ecs::component::{ComponentCloneBehavior, ComponentDescriptor, StorageType};
use bevy_ecs::ptr::OwningPtr;
use bevy_reflect::PartialReflect;
use bevy_reflect::enums::{DynamicEnum, DynamicVariant};
use bevy_reflect::structs::DynamicStruct;
use bs_vm::LeafType;

/// The single storage cell every script component/resource lives in.
///
/// Distinct script types share this Rust type but get distinct `ComponentId`s
/// (via distinct descriptor names), so the World can store any number of
/// script-defined types without a Rust type per script type.
pub struct ScriptComponent(pub Box<dyn PartialReflect>);

/// Drop glue for a script component's descriptor: reconstruct the
/// [`ScriptComponent`] from its raw pointer and drop it (freeing the boxed
/// reflect value).
///
/// # Safety
///
/// `ptr` must own a [`ScriptComponent`] value, as written by [`owning_ptr`].
unsafe fn drop_script_component(ptr: OwningPtr<'_>) {
    // SAFETY: the descriptor's layout is `ScriptComponent`'s, and every insert
    // for this `ComponentId` wrote a `ScriptComponent`.
    drop(unsafe { ptr.read::<ScriptComponent>() });
}

/// Build a `type_id: None` [`ComponentDescriptor`] for a script type named
/// `name`, whose storage layout is the shared [`ScriptComponent`] cell.
///
/// Works for both components and resources — resources register through the
/// same descriptor path in Bevy 0.19.
pub fn script_descriptor(name: &str) -> ComponentDescriptor {
    // SAFETY: the layout is `ScriptComponent`'s own layout, the drop fn
    // reconstructs exactly that type, and `mutable = true` because scripts
    // write their components/resources.
    unsafe {
        ComponentDescriptor::new_with_layout(
            name.to_string(),
            StorageType::Table,
            Layout::new::<ScriptComponent>(),
            Some(drop_script_component),
            /* mutable */ true,
            ComponentCloneBehavior::Default,
            None,
        )
    }
}

/// Run `f` with an [`OwningPtr`] that owns `cell`, handing ownership to the
/// World's `insert_by_id` / `insert_resource_by_id`.
pub fn owning_ptr<R>(cell: ScriptComponent, f: impl FnOnce(OwningPtr<'_>) -> R) -> R {
    OwningPtr::make(cell, f)
}

/// One field of a script type's runtime layout: its name and kind.
///
/// The registry resolves each field's `Ty` (using the `DefMap`/`TypeMap`) into
/// a [`FieldKind`] before handing it here, so this module never needs the type
/// checker's `Ty`.
#[derive(Clone)]
pub struct LeafField {
    pub name: String,
    pub kind: FieldKind,
}

/// The runtime kind of a script type's field.
#[derive(Clone)]
pub enum FieldKind {
    /// A primitive leaf (`f32`, `u32`, `Entity`, …).
    Leaf(LeafType),
    /// An enum field, carrying its variant names in declaration order. Stored
    /// as a [`DynamicEnum`]; the variant index is the runtime value.
    Enum { variants: Vec<String> },
    /// A nested struct field, carrying its own field layout. Stored as a nested
    /// [`DynamicStruct`].
    Struct { fields: Vec<LeafField> },
    /// An opaque field the script can hold but not inspect — e.g. an asset
    /// `Handle[A]`. Only meaningful on a native (typed) component, where the
    /// real value round-trips through reflection untouched; a script never
    /// reads or writes its contents. Not valid on a dynamic component (there's
    /// no value to synthesize), so `empty_dynamic_struct` rejects it.
    Opaque,
}

/// Build an empty [`DynamicStruct`] for a script type from its field layout,
/// giving each field a zero value (leaf → zero; enum → first variant; nested
/// struct → recursively zero). Copy-in overwrites these with the World's real
/// values; fresh spawns start from zero.
pub fn empty_dynamic_struct(fields: &[LeafField]) -> DynamicStruct {
    let mut dynamic = DynamicStruct::default();
    for field in fields {
        match &field.kind {
            FieldKind::Leaf(leaf) => insert_zero_leaf(&mut dynamic, &field.name, *leaf),
            FieldKind::Enum { variants } => {
                dynamic.insert_boxed(&*field.name, Box::new(default_enum(variants)));
            }
            FieldKind::Struct { fields } => {
                dynamic.insert_boxed(&*field.name, Box::new(empty_dynamic_struct(fields)));
            }
            // Opaque fields (asset handles) only exist on native components,
            // whose values come from the real Rust type — there's nothing to
            // synthesize here, so skip. A dynamic component reaching this arm is
            // a registration-layer bug (see `field_kind_of`).
            FieldKind::Opaque => {}
        }
    }
    dynamic
}

/// A [`DynamicEnum`] set to the first (index 0) unit variant.
fn default_enum(variants: &[String]) -> DynamicEnum {
    let name = variants.first().cloned().unwrap_or_default();
    DynamicEnum::new_with_index(0, name, DynamicVariant::Unit)
}

/// Insert a zero value of the given leaf type under `name`.
fn insert_zero_leaf(dynamic: &mut DynamicStruct, name: &str, leaf: LeafType) {
    match leaf {
        LeafType::I8 => dynamic.insert(name, 0i8),
        LeafType::I16 => dynamic.insert(name, 0i16),
        LeafType::I32 => dynamic.insert(name, 0i32),
        LeafType::I64 => dynamic.insert(name, 0i64),
        LeafType::Isize => dynamic.insert(name, 0isize),
        LeafType::U8 => dynamic.insert(name, 0u8),
        LeafType::U16 => dynamic.insert(name, 0u16),
        LeafType::U32 => dynamic.insert(name, 0u32),
        LeafType::U64 => dynamic.insert(name, 0u64),
        LeafType::Usize => dynamic.insert(name, 0usize),
        LeafType::F32 => dynamic.insert(name, 0f32),
        LeafType::F64 => dynamic.insert(name, 0f64),
        LeafType::Bool => dynamic.insert(name, false),
        LeafType::Char => dynamic.insert(name, '\0'),
        LeafType::Entity => dynamic.insert(name, bevy_ecs::entity::Entity::PLACEHOLDER),
    }
}

/// A concrete leaf value, for host-side building/reading of script
/// component/resource fields (e.g. spawning an entity with initial values, or
/// reading a field back for assertions).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LeafValue {
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    Isize(isize),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    Usize(usize),
    F32(f32),
    F64(f64),
    Bool(bool),
    Char(char),
    Entity(bevy_ecs::entity::Entity),
}

impl LeafValue {
    /// Insert this value into a [`DynamicStruct`] under `name`, overwriting any
    /// existing field of that name.
    pub fn insert_into(&self, dynamic: &mut DynamicStruct, name: &str) {
        match *self {
            LeafValue::I8(v) => dynamic.insert(name, v),
            LeafValue::I16(v) => dynamic.insert(name, v),
            LeafValue::I32(v) => dynamic.insert(name, v),
            LeafValue::I64(v) => dynamic.insert(name, v),
            LeafValue::Isize(v) => dynamic.insert(name, v),
            LeafValue::U8(v) => dynamic.insert(name, v),
            LeafValue::U16(v) => dynamic.insert(name, v),
            LeafValue::U32(v) => dynamic.insert(name, v),
            LeafValue::U64(v) => dynamic.insert(name, v),
            LeafValue::Usize(v) => dynamic.insert(name, v),
            LeafValue::F32(v) => dynamic.insert(name, v),
            LeafValue::F64(v) => dynamic.insert(name, v),
            LeafValue::Bool(v) => dynamic.insert(name, v),
            LeafValue::Char(v) => dynamic.insert(name, v),
            LeafValue::Entity(v) => dynamic.insert(name, v),
        }
    }

    /// This value as a boxed concrete reflect value.
    fn boxed(&self) -> Box<dyn PartialReflect> {
        match *self {
            LeafValue::I8(v) => Box::new(v),
            LeafValue::I16(v) => Box::new(v),
            LeafValue::I32(v) => Box::new(v),
            LeafValue::I64(v) => Box::new(v),
            LeafValue::Isize(v) => Box::new(v),
            LeafValue::U8(v) => Box::new(v),
            LeafValue::U16(v) => Box::new(v),
            LeafValue::U32(v) => Box::new(v),
            LeafValue::U64(v) => Box::new(v),
            LeafValue::Usize(v) => Box::new(v),
            LeafValue::F32(v) => Box::new(v),
            LeafValue::F64(v) => Box::new(v),
            LeafValue::Bool(v) => Box::new(v),
            LeafValue::Char(v) => Box::new(v),
            LeafValue::Entity(v) => Box::new(v),
        }
    }

    /// Write this value into a leaf `inner` of a nested struct `field` of a
    /// struct-like reflect value.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `value` isn't a struct, `field` is absent or not a
    /// struct, or `inner` is absent.
    pub fn write_struct_leaf(
        &self,
        value: &mut dyn PartialReflect,
        field: &str,
        inner: &str,
    ) -> Result<(), String> {
        use bevy_reflect::ReflectMut;

        let ReflectMut::Struct(s) = value.reflect_mut() else {
            return Err("value is not a struct".to_string());
        };
        let field_value = s
            .field_mut(field)
            .ok_or_else(|| format!("field `{field}` not found"))?;
        let ReflectMut::Struct(nested) = field_value.reflect_mut() else {
            return Err(format!("field `{field}` is not a struct"));
        };
        let leaf = nested
            .field_mut(inner)
            .ok_or_else(|| format!("nested field `{inner}` not found"))?;
        leaf.try_apply(self.boxed().as_ref())
            .map_err(|e| format!("apply leaf: {e:?}"))
    }

    /// Read a named field out of a struct-like reflect value. Leaf fields yield
    /// their primitive value; an enum field yields its variant index as
    /// [`LeafValue::U32`].
    ///
    /// # Errors
    ///
    /// Returns `Err` if `value` is not a struct, the field is absent, or the
    /// field's concrete type is neither a supported leaf nor an enum.
    pub fn read_from(value: &dyn PartialReflect, field: &str) -> Result<Self, String> {
        use bevy_reflect::ReflectRef;

        let ReflectRef::Struct(s) = value.reflect_ref() else {
            return Err("value is not a struct".to_string());
        };
        let field_value = s
            .field(field)
            .ok_or_else(|| format!("field `{field}` not found"))?;
        if let ReflectRef::Enum(e) = field_value.reflect_ref() {
            // A script enum switched via `try_apply` carries its variant index
            // in the variant name (see host `set_unit_variant`); its tracked
            // index goes stale. Decode the name, falling back to the tracked
            // index for fresh/typed enums.
            let idx = e
                .variant_name()
                .parse::<u32>()
                .unwrap_or_else(|_| e.variant_index() as u32);
            return Ok(LeafValue::U32(idx));
        }
        leaf_value_of(field_value)
            .ok_or_else(|| format!("field `{field}` is not a supported leaf or enum"))
    }

    /// Read a leaf from an enum field's tuple payload: `field` names the
    /// enum-typed field of `value`; `payload_index` selects a payload slot of
    /// the enum's current variant.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `value` isn't a struct, the field is absent or not an
    /// enum, or the payload slot is absent / not a leaf.
    pub fn read_enum_payload(
        value: &dyn PartialReflect,
        field: &str,
        payload_index: usize,
    ) -> Result<Self, String> {
        use bevy_reflect::ReflectRef;

        let ReflectRef::Struct(s) = value.reflect_ref() else {
            return Err("value is not a struct".to_string());
        };
        let field_value = s
            .field(field)
            .ok_or_else(|| format!("field `{field}` not found"))?;
        let ReflectRef::Enum(e) = field_value.reflect_ref() else {
            return Err(format!("field `{field}` is not an enum"));
        };
        let slot = e
            .field_at(payload_index)
            .ok_or_else(|| format!("enum payload slot {payload_index} absent"))?;
        leaf_value_of(slot).ok_or_else(|| format!("payload slot {payload_index} is not a leaf"))
    }

    /// Read a leaf from a **struct** enum-payload slot: `field` names the enum
    /// field, `payload_index` selects a payload slot (a nested struct), and
    /// `inner` is a dotted path of struct fields within it.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the field isn't an enum, the slot is absent or not a
    /// struct, or the inner path doesn't reach a leaf.
    pub fn read_enum_payload_path(
        value: &dyn PartialReflect,
        field: &str,
        payload_index: usize,
        inner: &str,
    ) -> Result<Self, String> {
        use bevy_reflect::ReflectRef;

        let ReflectRef::Struct(s) = value.reflect_ref() else {
            return Err("value is not a struct".to_string());
        };
        let field_value = s
            .field(field)
            .ok_or_else(|| format!("field `{field}` not found"))?;
        let ReflectRef::Enum(e) = field_value.reflect_ref() else {
            return Err(format!("field `{field}` is not an enum"));
        };
        let slot = e
            .field_at(payload_index)
            .ok_or_else(|| format!("enum payload slot {payload_index} absent"))?;
        Self::read_path(slot, inner)
    }

    /// Read a leaf from a nested struct field: `field` names a nested-struct
    /// field of `value`; `inner` selects a leaf within that nested struct.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `value` isn't a struct, the field is absent or not a
    /// struct, or the inner field is absent / not a leaf.
    pub fn read_struct_leaf(
        value: &dyn PartialReflect,
        field: &str,
        inner: &str,
    ) -> Result<Self, String> {
        use bevy_reflect::ReflectRef;

        let ReflectRef::Struct(s) = value.reflect_ref() else {
            return Err("value is not a struct".to_string());
        };
        let field_value = s
            .field(field)
            .ok_or_else(|| format!("field `{field}` not found"))?;
        let ReflectRef::Struct(nested) = field_value.reflect_ref() else {
            return Err(format!("field `{field}` is not a struct"));
        };
        let leaf = nested
            .field(inner)
            .ok_or_else(|| format!("nested field `{inner}` not found"))?;
        leaf_value_of(leaf).ok_or_else(|| format!("nested field `{inner}` is not a leaf"))
    }

    /// Read a leaf by walking a dotted struct-field `path` (`"mid.inner.v"`) to
    /// any depth.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a path segment isn't a struct field, or the final value
    /// isn't a leaf.
    pub fn read_path(value: &dyn PartialReflect, path: &str) -> Result<Self, String> {
        use bevy_reflect::ReflectRef;

        let mut node = value;
        for seg in path.split('.') {
            let ReflectRef::Struct(s) = node.reflect_ref() else {
                return Err(format!("path segment `{seg}`: value is not a struct"));
            };
            node = s
                .field(seg)
                .ok_or_else(|| format!("field `{seg}` not found"))?;
        }
        leaf_value_of(node).ok_or_else(|| format!("path `{path}` is not a leaf"))
    }
}

/// Recover a [`LeafValue`] from a concrete reflect leaf, trying each supported
/// primitive type.
fn leaf_value_of(leaf: &dyn PartialReflect) -> Option<LeafValue> {
    macro_rules! try_leaf {
        ($($ty:ty => $variant:ident),* $(,)?) => {
            $(
                if let Some(v) = leaf.try_downcast_ref::<$ty>() {
                    return Some(LeafValue::$variant(*v));
                }
            )*
        };
    }
    try_leaf! {
        i8 => I8, i16 => I16, i32 => I32, i64 => I64, isize => Isize,
        u8 => U8, u16 => U16, u32 => U32, u64 => U64, usize => Usize,
        f32 => F32, f64 => F64, bool => Bool, char => Char,
        bevy_ecs::entity::Entity => Entity,
    }
    None
}
