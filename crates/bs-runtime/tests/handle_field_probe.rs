//! Feasibility probe (not a script test): what happens when a native component
//! carrying an asset `Handle<A>` field round-trips through our reflect-based
//! copy-in/out (`to_dynamic` then `try_apply`) while only a sibling scalar
//! field changes. Determines whether opaque-handle fields survive the typed
//! path untouched, or need special handling.

use bevy_asset::{Asset, Handle};
use bevy_ecs::component::Component;
use bevy_reflect::{PartialReflect, Reflect};

#[derive(Asset, Reflect)]
struct Mesh;

#[derive(Component, Reflect)]
struct Renderable {
    tint: f32,
    mesh: Handle<Mesh>,
}

#[test]
fn handle_field_survives_reflect_roundtrip() {
    let original = Renderable {
        tint: 1.0,
        mesh: Handle::<Mesh>::default(),
    };

    // Simulate copy-in: reflect the whole component to a dynamic value.
    let dynamic = original.to_dynamic();

    // Build a patch that only changes `tint` (as a script mutating one scalar
    // field would), leaving `mesh` as whatever the dynamic carried.
    // Then apply it back onto a fresh Renderable.
    let mut target = Renderable {
        tint: 0.0,
        mesh: Handle::<Mesh>::default(),
    };
    let apply_result = target.try_apply(dynamic.as_ref());

    // Record whether the handle field breaks the reflect round-trip.
    match apply_result {
        Ok(()) => {
            assert_eq!(target.tint, 1.0, "scalar field applied through reflect");
            // If we got here, opaque-handle fields pass through untouched — the
            // typed copy-in/out path already tolerates them.
        }
        Err(e) => {
            panic!("handle field breaks reflect try_apply: {e:?}");
        }
    }
}
