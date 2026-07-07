//! Spike: a script-defined component with **no Rust type of its own**.
//!
//! This is a proof-of-concept for "route B" — script components stored in the
//! World with `type_id: None` descriptors, their data held as a `DynamicStruct`
//! inside one shared boxed-reflect storage cell. It does *not* touch the real
//! `ScriptSystem` path; it only demonstrates the usage style so we can judge it
//! before rolling it out.
//!
//! What it proves:
//!   1. Register a component from a *layout* (name + field list), not a Rust
//!      `struct` — `World::register_component_with_descriptor`.
//!   2. Build its value as a `DynamicStruct` and `insert_by_id` it onto an
//!      entity.
//!   3. Read it back through `get_by_id` → `&dyn PartialReflect` and project a
//!      field, exactly the way `HostArena` already walks reflect nodes.
//!
//! The only Rust types involved are the fixed leaf primitives (`f32`) and one
//! shared storage newtype (`ScriptComponent`) — never a per-component type.

use std::alloc::Layout;

use bevy_ecs::component::ComponentCloneBehavior;
use bevy_ecs::component::{ComponentDescriptor, ComponentId, StorageType};
use bevy_ecs::ptr::OwningPtr;
use bevy_ecs::world::World;
use bevy_reflect::PartialReflect;
use bevy_reflect::structs::DynamicStruct;

/// The single storage cell every script component lives in. Each script
/// component gets its own `ComponentId` (via a distinct descriptor name), but
/// they all *store* the same Rust type: a boxed dynamic reflect value.
///
/// This is the one shared Rust type — it scales to unlimited script components
/// without a Rust definition per component.
struct ScriptComponent(Box<dyn PartialReflect>);

/// Drop glue for the descriptor: reconstruct the `ScriptComponent` from the
/// raw pointer and let it drop (freeing the boxed reflect value).
///
/// # Safety
/// `ptr` must own a `ScriptComponent` value, as produced by `OwningPtr::make`.
unsafe fn drop_script_component(ptr: OwningPtr<'_>) {
    // SAFETY: the descriptor's layout is `ScriptComponent`'s, and every insert
    // for this ComponentId wrote a `ScriptComponent`.
    let _value = unsafe { ptr.read::<ScriptComponent>() };
}

/// Register a script component named `name` with a `type_id: None` descriptor
/// whose layout is the shared `ScriptComponent` cell.
fn register_script_component(world: &mut World, name: &str) -> ComponentId {
    // SAFETY: layout matches the `ScriptComponent` we always insert; the drop
    // fn reconstructs exactly that type; `mutable = true` (script writes it).
    let descriptor = unsafe {
        ComponentDescriptor::new_with_layout(
            name.to_string(),
            StorageType::Table,
            Layout::new::<ScriptComponent>(),
            Some(drop_script_component),
            /* mutable */ true,
            ComponentCloneBehavior::Default,
            None,
        )
    };
    world.register_component_with_descriptor(descriptor)
}

/// Build a script component value: a `DynamicStruct` carrying the given `f32`
/// fields, wrapped in the shared storage cell.
fn make_health(value: f32) -> ScriptComponent {
    let mut dynamic = DynamicStruct::default();
    dynamic.insert("value", value);
    ScriptComponent(Box::new(dynamic))
}

#[test]
fn script_defined_component_roundtrips_without_rust_type() {
    let mut world = World::new();

    // 1. "Compile time": the script declared `#[component] struct Health
    //    { value: f32 }`. We register it from that layout — no Rust `Health`.
    let health_id = register_script_component(&mut world, "Health");

    // 2. Spawn an entity and insert the dynamic component onto it.
    let entity = world.spawn_empty().id();
    let comp = make_health(42.0);
    // SAFETY: `health_id`'s descriptor layout is `ScriptComponent`, and `comp`
    // is a `ScriptComponent`; `OwningPtr::make` hands ownership to the World.
    OwningPtr::make(comp, |ptr| unsafe {
        world.entity_mut(entity).insert_by_id(health_id, ptr);
    });

    // 3. Read it back by id and project the `value` field via reflect — the
    //    same `ReflectRef::Struct(...).field(...)` walk `HostArena` performs.
    let entity_ref = world.entity(entity);
    let ptr = entity_ref
        .get_by_id(health_id)
        .expect("entity has the script component");
    // SAFETY: the stored value at `health_id` is a `ScriptComponent`.
    let stored = unsafe { ptr.deref::<ScriptComponent>() };

    let field = stored
        .0
        .reflect_ref()
        .as_struct()
        .expect("stored value is a struct")
        .field("value")
        .expect("has `value` field");
    let got = field
        .try_downcast_ref::<f32>()
        .copied()
        .expect("value field is f32");

    assert_eq!(got, 42.0);
}

#[test]
fn two_script_components_get_distinct_ids() {
    let mut world = World::new();
    let health = register_script_component(&mut world, "Health");
    let position = register_script_component(&mut world, "Position");
    assert_ne!(
        health, position,
        "distinct descriptor names → distinct ComponentIds, no Rust types needed"
    );
}
