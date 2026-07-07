//! Probe: spawn a native component whose field is an opaque asset handle,
//! constructed inline in the spawn's struct literal (`cmds.spawn(Holder { h })`).
//! This is the "spawn with opaque field" gap — the handle lives in an arena slot,
//! not linear memory, so `read_struct_from_memory` must special-case it.

use bevy_app::App;
use bevy_asset::{Asset, AssetApp, AssetPlugin, Assets, Handle};
use bevy_ecs::component::Component;
use bevy_ecs::reflect::ReflectComponent;
use bevy_reflect::Reflect;
use bs_runtime::{NativeAssetRegistry, NativeTypeRegistry, compile_module};

#[derive(Asset, Reflect, Clone, Default, PartialEq, Debug)]
struct Paint {
    shade: f32,
}

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Holder {
    handle: Handle<Paint>,
}

const SRC: &str = r#"
struct Paint { shade: f32 }

#[component] struct Holder { handle: Handle[Paint] }

system setup(cmds: Commands, materials: Assets[Paint]) {
    let h: Handle[Paint] = materials.add(Paint { shade: 0.5 });
    cmds.spawn(Holder { handle: h });
}

plugin Scene {
    register component Holder;
    schedule Startup { system setup; }
}
"#;

#[test]
fn script_spawns_component_with_handle_field() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_plugins(AssetPlugin::default());
    app.init_asset::<Paint>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Holder>("Holder");
    app.insert_resource(natives);

    let mut assets = NativeAssetRegistry::new();
    assets.add_via::<Paint, Paint>("Paint");
    app.insert_resource(assets);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    app.update();

    let mut q = app.world_mut().query::<&Holder>();
    let handle = q
        .iter(app.world())
        .next()
        .expect("holder spawned")
        .handle
        .clone();
    assert!(
        handle.id() != Handle::<Paint>::default().id(),
        "handle set on spawn"
    );
    let paints = app.world().resource::<Assets<Paint>>();
    assert_eq!(paints.get(&handle).expect("asset present").shade, 0.5);
}
