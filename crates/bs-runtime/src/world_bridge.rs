//! World bridge — the [`ComponentRegistry`] mapping script type `DefId`s to
//! their dynamic World `ComponentId`s and leaf-field layouts.
//!
//! A script's `#[component] struct Health { value: f32 }` has no Rust type. It
//! is registered as a dynamic (`type_id: None`) World component whose storage is
//! the shared [`ScriptComponent`](crate::dynamic::ScriptComponent) cell; the
//! registry records the resulting `ComponentId` and the leaf-field layout the
//! runtime uses to build/read its [`DynamicStruct`](bevy_reflect::structs::DynamicStruct).
//!
//! The actual query/resource driving lives in [`driver`](crate::driver), which
//! reads these entries.

use std::collections::HashMap;

use bevy_ecs::component::{Component, ComponentId};
use bevy_ecs::entity::Entity;
use bevy_ecs::reflect::{AppTypeRegistry, ReflectComponent};
use bevy_ecs::resource::IsResource;
use bevy_ecs::world::World;
use bevy_reflect::{GetTypeRegistration, ReflectFromPtr};
use bs_resolve::{DefId, DefMap};
use bs_types::{Ty, TypeMap};
use bs_vm::LeafType;

use crate::dynamic::{
    FieldKind, LeafField, LeafValue, ScriptComponent, empty_dynamic_struct, owning_ptr,
    script_descriptor,
};

/// Maps script type `DefId`s to how they're stored in the World. Every script
/// component/resource is a dynamic (`type_id: None`) component backed by the
/// shared [`ScriptComponent`](crate::dynamic::ScriptComponent) cell, identified
/// by a distinct `ComponentId`; the registry remembers its `ComponentId` and
/// leaf-field layout. The host builds this once at setup.
#[derive(Default, Clone, bevy_ecs::resource::Resource)]
pub struct ComponentRegistry {
    components: HashMap<DefId, TypeEntry>,
    resources: HashMap<DefId, TypeEntry>,
}

/// A registered script type: its World `ComponentId`, leaf-field layout, and
/// how its stored bytes reach a reflect value.
#[derive(Clone)]
pub(crate) struct TypeEntry {
    pub(crate) component_id: ComponentId,
    pub(crate) fields: Vec<LeafField>,
    /// How the component's stored bytes become a reflect value during
    /// copy-in/out. `Dynamic` is a script-defined [`ScriptComponent`] cell;
    /// `Typed` is a native Rust component reached via [`ReflectFromPtr`].
    pub(crate) storage: Storage,
}

/// How a registered component's bytes are turned into a reflect value.
#[derive(Clone)]
pub(crate) enum Storage {
    /// A script-defined component: stored as a [`ScriptComponent`] cell holding
    /// a `DynamicStruct`, read/written by `deref::<ScriptComponent>`.
    Dynamic,
    /// A native Rust component (e.g. `bevy_transform::Transform`): stored as its
    /// real Rust value, reached through reflection via [`ReflectFromPtr`].
    Typed(ReflectFromPtr),
}

impl ComponentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a script component from its `DefId`, allocating a dynamic World
    /// component from the type's leaf-field layout. Returns the new
    /// `ComponentId`.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the type has no recorded struct fields, or a field's
    /// type is not a supported leaf.
    pub fn register_component(
        &mut self,
        world: &mut World,
        def_id: DefId,
        type_map: &TypeMap,
        def_map: &DefMap,
    ) -> Result<ComponentId, String> {
        let entry = build_entry(world, def_id, type_map, def_map)?;
        let component_id = entry.component_id;
        self.components.insert(def_id, entry);
        Ok(component_id)
    }

    /// Register a native Rust component type `T` under a script `def_id`,
    /// binding the script name to the real World component. The script sees it
    /// like any other component (its fields must match `T`'s reflected fields),
    /// but copy-in/out goes through reflection on the real value rather than a
    /// dynamic cell — so scripts read/write actual Bevy components (e.g.
    /// `Transform`).
    ///
    /// The script's field layout for the type is resolved from `type_map` /
    /// `def_map` (same as a dynamic component), but must structurally match
    /// `T`'s reflected fields for copy-in/out to apply cleanly.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a field's type is unsupported, or `T` has no
    /// `ReflectFromPtr` type data (it must derive `Reflect`).
    pub fn register_typed_component<T>(
        &mut self,
        world: &mut World,
        def_id: DefId,
        type_map: &TypeMap,
        def_map: &DefMap,
    ) -> Result<ComponentId, String>
    where
        T: Component + GetTypeRegistration,
    {
        let struct_fields = type_map.struct_fields(def_id).unwrap_or(&[]);
        let fields = resolve_fields(struct_fields, type_map, def_map)?;
        let component_id = world.register_component::<T>();

        // Register `T` in the World's `AppTypeRegistry` — the standard Bevy
        // reflection home. Both copy-in/out (`ReflectFromPtr`) and reflect-based
        // spawn (`ReflectComponent`) read their type data from here.
        let app_registry = world.get_resource_or_insert_with(AppTypeRegistry::default);
        let from_ptr = {
            let mut registry = app_registry.write();
            registry.register::<T>();
            registry
                .get_type_data::<ReflectFromPtr>(std::any::TypeId::of::<T>())
                .ok_or_else(|| "component type lacks ReflectFromPtr (derive Reflect)".to_string())?
                .clone()
        };
        self.components.insert(
            def_id,
            TypeEntry {
                component_id,
                fields,
                storage: Storage::Typed(from_ptr),
            },
        );
        Ok(component_id)
    }

    /// Register a script resource from its `DefId`, allocating a dynamic World
    /// component (resources share the descriptor path in Bevy 0.19). Returns the
    /// new `ComponentId`.
    ///
    /// # Errors
    ///
    /// Same conditions as [`register_component`](Self::register_component).
    pub fn register_resource(
        &mut self,
        world: &mut World,
        def_id: DefId,
        type_map: &TypeMap,
        def_map: &DefMap,
    ) -> Result<ComponentId, String> {
        let entry = build_entry(world, def_id, type_map, def_map)?;
        let component_id = entry.component_id;
        self.resources.insert(def_id, entry);
        Ok(component_id)
    }

    /// Register a native Rust resource type `R` under a script `def_id`, binding
    /// the script name to the real World resource (reached via reflection), so a
    /// script reads/writes the actual Bevy resource (e.g. `ClearColor`).
    ///
    /// Unlike a dynamic resource, the script's declared fields need not resolve
    /// to leaves — copy-in/out goes through `ReflectFromPtr` on the real value,
    /// so tuple-struct / enum-carrying resources work.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `R` has no `ReflectFromPtr` type data (must derive
    /// `Reflect`).
    pub fn register_typed_resource<R>(
        &mut self,
        world: &mut World,
        def_id: DefId,
    ) -> Result<ComponentId, String>
    where
        R: bevy_ecs::resource::Resource + GetTypeRegistration,
    {
        let component_id = world.register_component::<R>();
        let app_registry = world.get_resource_or_insert_with(AppTypeRegistry::default);
        let from_ptr = {
            let mut registry = app_registry.write();
            registry.register::<R>();
            registry
                .get_type_data::<ReflectFromPtr>(std::any::TypeId::of::<R>())
                .ok_or_else(|| "resource type lacks ReflectFromPtr (derive Reflect)".to_string())?
                .clone()
        };
        self.resources.insert(
            def_id,
            TypeEntry {
                component_id,
                fields: Vec::new(),
                storage: Storage::Typed(from_ptr),
            },
        );
        Ok(component_id)
    }

    /// Register a script message type from its `DefId`: record its leaf-field
    /// layout and ensure the shared [`ScriptMessages`](crate::message::ScriptMessages)
    /// buffer resource exists in the World.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a field's type is not a supported leaf.
    pub fn register_message(
        &mut self,
        world: &mut World,
        def_id: DefId,
        type_map: &TypeMap,
        def_map: &DefMap,
    ) -> Result<(), String> {
        let struct_fields = type_map.struct_fields(def_id).unwrap_or(&[]);
        // Resolve to validate all fields are supported leaves; the runtime reads
        // message values field-by-field from the buffer, so no layout is stored.
        resolve_fields(struct_fields, type_map, def_map)?;
        world.init_resource::<crate::message::ScriptMessages>();
        Ok(())
    }

    /// How a registered component's bytes reach a reflect value (dynamic cell
    /// vs. native `ReflectFromPtr`), for the copy-in/out path.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` is not a registered component.
    pub(crate) fn storage_of(&self, def_id: DefId) -> Result<&Storage, String> {
        self.components
            .get(&def_id)
            .map(|e| &e.storage)
            .ok_or_else(|| format!("component def {def_id:?} not registered"))
    }

    /// A registered resource's `ComponentId` + storage (dynamic vs. native), for
    /// the resource copy-in/out path.
    pub(crate) fn resource_storage(&self, def_id: DefId) -> Option<(ComponentId, &Storage)> {
        self.resources
            .get(&def_id)
            .map(|e| (e.component_id, &e.storage))
    }

    /// The `ComponentId` for a registered type `DefId`, whether it was
    /// registered as a component or a resource.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` is registered as neither.
    pub fn component_id_of(&self, def_id: DefId) -> Result<ComponentId, String> {
        if let Some(c) = self.components.get(&def_id) {
            return Ok(c.component_id);
        }
        if let Some(r) = self.resources.get(&def_id) {
            return Ok(r.component_id);
        }
        Err(format!("type def {def_id:?} not registered"))
    }

    /// Build a fresh [`DynamicStruct`] for a registered component/resource,
    /// applying `values` (field name → leaf value) over the zero-initialized
    /// layout.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` is not registered.
    fn build_value(
        &self,
        def_id: DefId,
        values: &[(&str, LeafValue)],
    ) -> Result<ScriptComponent, String> {
        let entry = self
            .components
            .get(&def_id)
            .or_else(|| self.resources.get(&def_id))
            .ok_or_else(|| format!("type def {def_id:?} not registered"))?;
        let mut dynamic = empty_dynamic_struct(&entry.fields);
        for (name, value) in values {
            value.insert_into(&mut dynamic, name);
        }
        Ok(ScriptComponent(Box::new(dynamic)))
    }

    /// Spawn an entity carrying a script component `def_id` with the given field
    /// values. Returns the new entity.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` is not a registered component.
    pub fn spawn_with(
        &self,
        world: &mut World,
        def_id: DefId,
        values: &[(&str, LeafValue)],
    ) -> Result<Entity, String> {
        let component_id = self.component_id_of(def_id)?;
        let cell = self.build_value(def_id, values)?;
        let entity = world.spawn_empty().id();
        owning_ptr(cell, |ptr| {
            // SAFETY: `cell`'s layout matches `component_id`'s descriptor (both
            // are `ScriptComponent`).
            unsafe {
                world.entity_mut(entity).insert_by_id(component_id, ptr);
            }
        });
        Ok(entity)
    }

    /// Apply one deferred `Commands` entity operation: spawn a new entity (or
    /// target an existing one), insert its recorded components, then despawn if
    /// flagged. Backs `EntityCommands` in `apply_deferred`.
    ///
    /// # Errors
    ///
    /// Returns `Err` if a component `def_id` isn't registered, or the target
    /// existing entity is gone.
    pub fn apply_entity_command(
        &self,
        world: &mut World,
        cmd: crate::host::PendingEntity,
    ) -> Result<(), String> {
        let entity = match cmd.existing {
            Some(bits) => Entity::from_bits(bits),
            None => world.spawn_empty().id(),
        };
        // The `AppTypeRegistry` handle is `Arc`-backed; cloning it lets us hold
        // the type data while also taking `&mut World` for the typed inserts.
        let app_registry = world.get_resource::<AppTypeRegistry>().cloned();
        for (key, value) in cmd.components {
            match self.storage_of(DefId(key))? {
                Storage::Dynamic => self.insert_dynamic(world, entity, DefId(key), value)?,
                Storage::Typed(from_ptr) => {
                    let registry = app_registry.as_ref().ok_or_else(|| {
                        "typed component spawn requires an AppTypeRegistry".to_string()
                    })?;
                    insert_typed(world, entity, value, from_ptr.type_id(), registry)?;
                }
            }
        }
        if cmd.despawn {
            world.despawn(entity);
        }
        Ok(())
    }

    /// Insert a dynamic (script-defined) component's `DynamicStruct` onto an
    /// entity as a [`ScriptComponent`] cell.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the component isn't registered or the entity is gone.
    fn insert_dynamic(
        &self,
        world: &mut World,
        entity: Entity,
        def_id: DefId,
        value: Box<dyn bevy_reflect::PartialReflect>,
    ) -> Result<(), String> {
        let component_id = self.component_id_of(def_id)?;
        let cell = ScriptComponent(value);
        let mut entity_mut = world
            .get_entity_mut(entity)
            .map_err(|_| format!("command target entity {entity:?} is gone"))?;
        owning_ptr(cell, |ptr| {
            // SAFETY: `cell`'s layout matches `component_id`'s descriptor.
            unsafe {
                entity_mut.insert_by_id(component_id, ptr);
            }
        });
        Ok(())
    }

    /// Insert a script component `def_id` (with the given field values) onto an
    /// existing entity.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` is not a registered component.
    pub fn insert_component(
        &self,
        world: &mut World,
        entity: Entity,
        def_id: DefId,
        values: &[(&str, LeafValue)],
    ) -> Result<(), String> {
        let component_id = self.component_id_of(def_id)?;
        let cell = self.build_value(def_id, values)?;
        owning_ptr(cell, |ptr| {
            // SAFETY: `cell`'s layout matches `component_id`'s descriptor.
            unsafe {
                world.entity_mut(entity).insert_by_id(component_id, ptr);
            }
        });
        Ok(())
    }

    /// Insert a script resource `def_id` with the given field values.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` is not a registered resource.
    pub fn insert_resource_with(
        &self,
        world: &mut World,
        def_id: DefId,
        values: &[(&str, LeafValue)],
    ) -> Result<(), String> {
        let component_id = self.component_id_of(def_id)?;
        let cell = self.build_value(def_id, values)?;
        // A dynamic resource is a `ScriptComponent` on a dedicated entity plus an
        // `IsResource(cid)` marker; the marker's `on_insert` hook registers the
        // entity in the World's resource table (`insert_resource_by_id` alone
        // doesn't add the marker, so the resource would stay invisible). Reuse
        // the existing resource entity if one exists so we overwrite rather than
        // spawn a duplicate (which the resource hook would then reject).
        let existing = world.resource_entities().get(component_id);
        let entity = existing.unwrap_or_else(|| world.spawn_empty().id());
        owning_ptr(cell, |ptr| {
            // SAFETY: `cell`'s layout matches `component_id`'s descriptor.
            unsafe {
                world.entity_mut(entity).insert_by_id(component_id, ptr);
            }
        });
        if existing.is_none() {
            world
                .entity_mut(entity)
                .insert(IsResource::new(component_id));
        }
        Ok(())
    }

    /// Read a leaf field of a script component on `entity` back out of the
    /// World, for assertions/inspection.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` isn't registered, the entity lacks the
    /// component, or the field is absent.
    pub fn read_component_field(
        &self,
        world: &World,
        entity: Entity,
        def_id: DefId,
        field: &str,
    ) -> Result<LeafValue, String> {
        let component_id = self.component_id_of(def_id)?;
        let ptr = world
            .entity(entity)
            .get_by_id(component_id)
            .map_err(|e| format!("entity missing component: {e:?}"))?;
        // SAFETY: the stored value at `component_id` is a `ScriptComponent`.
        let cell = unsafe { ptr.deref::<ScriptComponent>() };
        LeafValue::read_from(cell.0.as_ref(), field)
    }

    /// Read a leaf from a nested struct component field: `field` names the
    /// nested-struct component field, `inner` selects a leaf within it.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the component/field is absent, the field isn't a struct,
    /// or the inner field is absent / not a leaf.
    pub fn read_component_struct_leaf(
        &self,
        world: &World,
        entity: Entity,
        def_id: DefId,
        field: &str,
        inner: &str,
    ) -> Result<LeafValue, String> {
        let component_id = self.component_id_of(def_id)?;
        let ptr = world
            .entity(entity)
            .get_by_id(component_id)
            .map_err(|e| format!("entity missing component: {e:?}"))?;
        // SAFETY: the stored value at `component_id` is a `ScriptComponent`.
        let cell = unsafe { ptr.deref::<ScriptComponent>() };
        LeafValue::read_struct_leaf(cell.0.as_ref(), field, inner)
    }

    /// Set a leaf inside a nested struct component field: `field` names the
    /// nested-struct field, `inner` the leaf within it.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the component/field is absent, the field isn't a struct,
    /// or the inner leaf is absent.
    pub fn set_component_struct_leaf(
        &self,
        world: &mut World,
        entity: Entity,
        def_id: DefId,
        field: &str,
        inner: &str,
        value: LeafValue,
    ) -> Result<(), String> {
        let component_id = self.component_id_of(def_id)?;
        let mut entity_mut = world.entity_mut(entity);
        let mut ptr = entity_mut
            .get_mut_by_id(component_id)
            .map_err(|e| format!("entity missing component: {e:?}"))?;
        // SAFETY: the stored value at `component_id` is a `ScriptComponent`.
        let cell = unsafe { ptr.as_mut().deref_mut::<ScriptComponent>() };
        value.write_struct_leaf(cell.0.as_mut(), field, inner)
    }

    /// Read a leaf by walking a dotted struct-field `path` (`"mid.inner.v"`)
    /// through a component to any depth.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the component is absent or the path doesn't reach a leaf.
    pub fn read_component_path(
        &self,
        world: &World,
        entity: Entity,
        def_id: DefId,
        path: &str,
    ) -> Result<LeafValue, String> {
        let component_id = self.component_id_of(def_id)?;
        let ptr = world
            .entity(entity)
            .get_by_id(component_id)
            .map_err(|e| format!("entity missing component: {e:?}"))?;
        // SAFETY: the stored value at `component_id` is a `ScriptComponent`.
        let cell = unsafe { ptr.deref::<ScriptComponent>() };
        LeafValue::read_path(cell.0.as_ref(), path)
    }

    /// Read a leaf from an enum component field's payload: `field` names the
    /// enum-typed component field, `payload_index` selects a tuple-payload slot
    /// of its current variant.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the component/field is absent, the field isn't an enum,
    /// or the payload slot is absent / not a leaf.
    pub fn read_component_enum_payload(
        &self,
        world: &World,
        entity: Entity,
        def_id: DefId,
        field: &str,
        payload_index: usize,
    ) -> Result<LeafValue, String> {
        let component_id = self.component_id_of(def_id)?;
        let ptr = world
            .entity(entity)
            .get_by_id(component_id)
            .map_err(|e| format!("entity missing component: {e:?}"))?;
        // SAFETY: the stored value at `component_id` is a `ScriptComponent`.
        let cell = unsafe { ptr.deref::<ScriptComponent>() };
        LeafValue::read_enum_payload(cell.0.as_ref(), field, payload_index)
    }

    /// Read a leaf from a struct enum-payload slot: `field` names the enum
    /// component field, `payload_index` selects a nested-struct payload slot,
    /// and `inner` is a dotted path within it.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the component/field is absent, not an enum, the slot
    /// isn't a struct, or the inner path doesn't reach a leaf.
    pub fn read_component_enum_payload_path(
        &self,
        world: &World,
        entity: Entity,
        def_id: DefId,
        field: &str,
        payload_index: usize,
        inner: &str,
    ) -> Result<LeafValue, String> {
        let component_id = self.component_id_of(def_id)?;
        let ptr = world
            .entity(entity)
            .get_by_id(component_id)
            .map_err(|e| format!("entity missing component: {e:?}"))?;
        // SAFETY: the stored value at `component_id` is a `ScriptComponent`.
        let cell = unsafe { ptr.deref::<ScriptComponent>() };
        LeafValue::read_enum_payload_path(cell.0.as_ref(), field, payload_index, inner)
    }

    /// Read a leaf field of a script resource back out of the World, for
    /// assertions/inspection.
    ///
    /// # Errors
    ///
    /// Returns `Err` if `def_id` isn't a registered resource, the resource is
    /// absent, or the field is absent.
    pub fn read_resource_field(
        &self,
        world: &World,
        def_id: DefId,
        field: &str,
    ) -> Result<LeafValue, String> {
        let entry = self
            .resources
            .get(&def_id)
            .ok_or_else(|| format!("resource def {def_id:?} not registered"))?;
        let ptr = world
            .get_resource_by_id(entry.component_id)
            .ok_or_else(|| format!("resource {def_id:?} absent from world"))?;
        // SAFETY: the stored value at `component_id` is a `ScriptComponent`.
        let cell = unsafe { ptr.deref::<ScriptComponent>() };
        LeafValue::read_from(cell.0.as_ref(), field)
    }
}

/// Build a [`TypeEntry`] for a script type: resolve its leaf-field layout and
/// register a dynamic World component for it.
fn build_entry(
    world: &mut World,
    def_id: DefId,
    type_map: &TypeMap,
    def_map: &DefMap,
) -> Result<TypeEntry, String> {
    // A unit/marker struct (`struct Dead;`) records no fields — that's a valid
    // zero-field component, not an error.
    let struct_fields = type_map.struct_fields(def_id).unwrap_or(&[]);
    let fields = resolve_fields(struct_fields, type_map, def_map)?;
    let name = def_map
        .get(def_id)
        .map(|d| d.name.to_string())
        .unwrap_or_else(|| format!("ScriptType{def_id:?}"));
    let component_id = world.register_component_with_descriptor(script_descriptor(&name));
    Ok(TypeEntry {
        component_id,
        fields,
        storage: Storage::Dynamic,
    })
}

/// Insert a native (typed) component onto `entity` from the script-built
/// `dynamic` value, going through Bevy's reflection: look up the concrete type's
/// [`ReflectComponent`] in `app_registry` and let it `from_reflect` + insert the
/// real Rust value. Mirrors Bevy's own `insert_reflect` command.
///
/// # Errors
///
/// Returns `Err` if the dynamic value carries no represented type, the type
/// isn't registered, lacks `#[reflect(Component)]`, or the entity is gone.
fn insert_typed(
    world: &mut World,
    entity: Entity,
    source: Box<dyn bevy_reflect::PartialReflect>,
    type_id: std::any::TypeId,
    app_registry: &AppTypeRegistry,
) -> Result<(), String> {
    use bevy_reflect::PartialReflect;

    use bevy_reflect::std_traits::ReflectDefault;
    let registry = app_registry.read();
    let registration = registry
        .get(type_id)
        .ok_or_else(|| format!("type {type_id:?} not in registry"))?;
    let type_path = registration.type_info().type_path();
    let reflect_component = registration
        .data::<ReflectComponent>()
        .ok_or_else(|| format!("type `{type_path}` lacks #[reflect(Component)]"))?
        .clone();

    // `source` is the shape the component declares — a `DynamicStruct` for named
    // structs, a `DynamicTupleStruct` for tuple structs (built by the host from
    // the layout's `StructKind`). Applying it onto the real type only needs
    // matching structure, so no `set_represented_type` reshaping here.
    //
    // If the type registers `ReflectDefault`, start from its default and overlay
    // only the fields the script set — so a spawn can omit fields (they take
    // their default, like Rust's `..default()`). This matters for real Bevy
    // components with many fields the script doesn't touch (e.g. `Sprite`'s
    // `image_mode`/`texture_atlas`). Without a default, fall back to the dynamic
    // value directly (requires all fields present).
    let value: Box<dyn PartialReflect> = match registration.data::<ReflectDefault>() {
        Some(reflect_default) => {
            let mut base = reflect_default.default();
            base.try_apply(source.as_ref())
                .map_err(|e| format!("apply spawn fields onto `{type_path}` default: {e:?}"))?;
            base.into_partial_reflect()
        }
        None => source,
    };
    let mut entity_mut = world
        .get_entity_mut(entity)
        .map_err(|_| format!("command target entity {entity:?} is gone"))?;
    reflect_component.insert(&mut entity_mut, value.as_ref(), &registry);
    Ok(())
}

/// Resolve each `(name, Ty)` field to a `(name, LeafType)` leaf field.
///
/// # Errors
///
/// Returns `Err` if a field's type is neither a primitive leaf nor an enum
/// (nested structs and collections aren't supported as dynamic-component fields
/// yet).
fn resolve_fields(
    fields: &[(String, Ty)],
    type_map: &TypeMap,
    def_map: &DefMap,
) -> Result<Vec<LeafField>, String> {
    fields
        .iter()
        .map(|(name, ty)| {
            let kind = field_kind_of(ty, type_map, def_map)
                .ok_or_else(|| format!("field `{name}` has unsupported type"))?;
            Ok(LeafField {
                name: name.clone(),
                kind,
            })
        })
        .collect()
}

/// Resolve a field type into a [`FieldKind`]: a primitive leaf, or an enum
/// (carrying its variant names). Returns `None` for unsupported types.
fn field_kind_of(ty: &Ty, type_map: &TypeMap, def_map: &DefMap) -> Option<FieldKind> {
    // `Option<T>` reflects as an enum (`None` / `Some(T)`). On a typed component
    // the real field round-trips via reflection; recording it as an enum field
    // lets the component register without rejecting it. (Dynamic components with
    // `Option` fields aren't the target here.)
    if let Ty::Option(_) = ty {
        return Some(FieldKind::Enum {
            variants: vec!["None".to_string(), "Some".to_string()],
        });
    }
    let Ty::Named { def_id, args } = ty else {
        return None;
    };
    let name = def_map.get(*def_id)?.name.as_str();
    // An opaque asset handle (`Handle[A]`) — the script holds it but never
    // inspects it. Only valid on native components (its real value round-trips
    // through reflection); dynamic components can't synthesize one.
    if name == "Handle" {
        return Some(FieldKind::Opaque);
    }
    if !args.is_empty() {
        return None;
    }
    if let Some(leaf) = LeafType::from_name(name) {
        return Some(FieldKind::Leaf(leaf));
    }
    // A script enum: carry its variant names (declaration order) so the runtime
    // can build/switch a `DynamicEnum`.
    if let Some(variants) = type_map.enum_variants.get(def_id) {
        return Some(FieldKind::Enum {
            variants: variants.iter().map(|v| v.name.clone()).collect(),
        });
    }
    // A nested script struct: recurse into its field layout so the runtime can
    // build a nested `DynamicStruct`.
    let nested = type_map.struct_fields(*def_id)?;
    let fields = resolve_fields(nested, type_map, def_map).ok()?;
    Some(FieldKind::Struct { fields })
}
