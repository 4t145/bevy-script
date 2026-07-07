//! End-to-end `assets.load(path)`: a script calls `AssetServer::load` (via the
//! `assets` token param), gets a `Handle[Mesh]`, and stores it into a native
//! component's handle field on a queried entity. Asserts the component then
//! holds a real `bevy_asset::Handle<Mesh>` for the requested path — proving the
//! full load bridge (token param → HostMethod → AssetServer → opaque handle).

use bevy_app::App;
use bevy_asset::{Asset, AssetApp, AssetPlugin, Handle};
use bevy_ecs::component::Component;
use bevy_reflect::Reflect;
use bs_runtime::{NativeAssetRegistry, NativeTypeRegistry, compile_module};

#[derive(Asset, Reflect)]
struct Mesh;

/// A native component carrying an asset handle (starts as the default handle).
#[derive(Component, Reflect, Default)]
struct MeshRef {
    handle: Handle<Mesh>,
}

const SRC: &str = r#"
struct Mesh {}

#[component] struct MeshRef {
    handle: Handle[Mesh],
}

system load_into(assets: AssetServer, query q { m: &mut MeshRef }) {
    for p in q {
        let h: Handle[Mesh] = assets.load("cube.obj");
        p.m.handle = h;
    }
}

plugin Assets {
    register component MeshRef;
    schedule Update { system load_into; }
}
"#;

#[test]
fn script_loads_asset_into_component() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_plugins(AssetPlugin::default());
    app.init_asset::<Mesh>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<MeshRef>("MeshRef");
    app.insert_resource(natives);
    let mut assets = NativeAssetRegistry::new();
    assets.bind::<Mesh>("Mesh");
    app.insert_resource(assets);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Seed an entity with a default (empty) MeshRef; the script loads into it.
    let e = app.world_mut().spawn(MeshRef::default()).id();

    app.update();

    let mesh_ref = app.world().entity(e).get::<MeshRef>().expect("MeshRef");
    assert!(
        mesh_ref
            .handle
            .path()
            .is_some_and(|p| p.path().to_str() == Some("cube.obj")),
        "component holds a real Handle<Mesh> loaded for `cube.obj`, got {:?}",
        mesh_ref.handle.path()
    );
}
