//! Foundation for asset-handle support: a native component with an opaque
//! `Handle[A]` field registers and round-trips through typed copy-in/out. The
//! script mutates a sibling scalar; the handle field survives untouched (the
//! script never inspects it).

use bevy_app::App;
use bevy_asset::{Asset, Handle};
use bevy_ecs::component::Component;
use bevy_reflect::Reflect;
use bs_runtime::{NativeTypeRegistry, compile_module};

#[derive(Asset, Reflect)]
struct Mesh;

/// A native component carrying an opaque asset handle alongside a scalar.
#[derive(Component, Reflect)]
struct Renderable {
    tint: f32,
    mesh: Handle<Mesh>,
}

const SRC: &str = r#"
struct Mesh {}

#[component] struct Renderable {
    tint: f32,
    mesh: Handle[Mesh],
}

system brighten(query q { r: &mut Renderable }) {
    for p in q {
        p.r.tint = p.r.tint + 1.0;
    }
}

plugin Render {
    register component Renderable;
    schedule Update { system brighten; }
}
"#;

#[test]
fn native_component_with_handle_field_roundtrips() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Renderable>("Renderable");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // A real handle we can later assert is preserved.
    let handle = Handle::<Mesh>::default();
    let e = app
        .world_mut()
        .spawn(Renderable {
            tint: 1.0,
            mesh: handle.clone(),
        })
        .id();

    app.update();
    app.update();

    let r = app
        .world()
        .entity(e)
        .get::<Renderable>()
        .expect("renderable");
    assert_eq!(r.tint, 3.0, "sibling scalar mutated: 1 + 1*2 frames");
    assert_eq!(r.mesh, handle, "opaque handle field survived untouched");
}
