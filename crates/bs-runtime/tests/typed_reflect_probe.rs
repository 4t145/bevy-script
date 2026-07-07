//! Feasibility probe (not a script test): confirm the reflect boundary can
//! turn a native typed component's raw pointer into a `&dyn Reflect`, read it
//! out as a `DynamicStruct`, and apply a mutated dynamic back onto the real
//! value — the mechanism the typed-component copy-in/out path will use.

use bevy_ecs::world::World;
use bevy_math::Vec3;
use bevy_reflect::{PartialReflect, ReflectFromPtr, TypeRegistry};
use bevy_transform::components::Transform;

#[test]
fn native_component_roundtrips_through_reflect() {
    let mut world = World::new();
    let component_id = world.register_component::<Transform>();
    let entity = world
        .spawn(Transform::from_translation(Vec3::new(1.0, 2.0, 3.0)))
        .id();

    let mut registry = TypeRegistry::new();
    registry.register::<Transform>();
    let from_ptr = registry
        .get_type_data::<ReflectFromPtr>(std::any::TypeId::of::<Transform>())
        .expect("ReflectFromPtr for Transform")
        .clone();

    // --- read: native Transform ptr -> &dyn Reflect -> DynamicStruct ---
    let dynamic = {
        let ptr = world
            .entity(entity)
            .get_by_id(component_id)
            .expect("component present");
        // SAFETY: the stored value at `component_id` is a `Transform`, which is
        // exactly the type `from_ptr` was built for.
        let reflected = unsafe { from_ptr.as_reflect(ptr) };
        reflected.to_dynamic()
    };

    // The dynamic mirrors Transform's fields; bump translation.y by reading and
    // rebuilding via reflect on the dynamic itself.
    use bevy_reflect::ReflectRef;
    let ReflectRef::Struct(s) = dynamic.reflect_ref() else {
        panic!("Transform reflects as a struct");
    };
    let translation = s.field("translation").expect("translation field");
    let ReflectRef::Struct(t) = translation.reflect_ref() else {
        panic!("translation reflects as a struct (glam Vec3)");
    };
    let y = *t
        .field("y")
        .expect("y")
        .try_downcast_ref::<f32>()
        .expect("y is f32");
    assert_eq!(y, 2.0, "read translation.y out of native Transform");

    // --- write: build a dynamic patch and try_apply onto the real component ---
    let patch = Transform::from_translation(Vec3::new(1.0, 9.0, 3.0)).to_dynamic();
    {
        let mut entity_mut = world.entity_mut(entity);
        let mut untyped = entity_mut
            .get_mut_by_id(component_id)
            .expect("component present");
        let ptr = untyped.as_mut();
        // SAFETY: same type contract as the read side.
        let reflected = unsafe { from_ptr.as_reflect_mut(ptr) };
        reflected
            .try_apply(patch.as_ref())
            .expect("apply patch onto native Transform");
    }

    let updated = world.entity(entity).get::<Transform>().expect("transform");
    assert_eq!(
        updated.translation,
        Vec3::new(1.0, 9.0, 3.0),
        "native Transform mutated through reflect"
    );
}
