//! End-to-end `assets.add(value)`: a script builds an asset value inline, calls
//! `Assets::add` (via the `materials` token param), gets a `Handle[Paint]`, and
//! stores it into a native component's handle field on a queried entity. Asserts
//! the component then holds a real, populated `Handle<Paint>` — proving the full
//! add bridge (token param → HostMethod → reserve handle → deferred insert).

use bevy_app::App;
use bevy_asset::{Asset, AssetApp, AssetPlugin, Assets, Handle};
use bevy_ecs::component::Component;
use bevy_reflect::Reflect;
use bs_runtime::{NativeAssetRegistry, NativeTypeRegistry, compile_module};

/// A trivial asset the script can build field-by-field (identity `add`: the
/// value passed to `add` *is* the asset type).
#[derive(Asset, Reflect, Clone, Default, PartialEq, Debug)]
struct Paint {
    shade: f32,
}

/// A native component carrying a handle to a `Paint` (starts as the default).
#[derive(Component, Reflect, Default)]
struct Brush {
    handle: Handle<Paint>,
}

const SRC: &str = r#"
struct Paint { shade: f32 }

#[component] struct Brush { handle: Handle[Paint] }

system paint(materials: Assets[Paint], query q { b: &mut Brush }) {
    for p in q {
        let h: Handle[Paint] = materials.add(Paint { shade: 0.75 });
        p.b.handle = h;
    }
}

plugin Scene {
    register component Brush;
    schedule Update { system paint; }
}
"#;

#[test]
fn script_adds_asset_into_component() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_plugins(AssetPlugin::default());
    app.init_asset::<Paint>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Brush>("Brush");
    app.insert_resource(natives);

    let mut assets = NativeAssetRegistry::new();
    assets.add_via::<Paint, Paint>("Paint");
    app.insert_resource(assets);

    // Seed one entity with a default Brush for the script to fill in.
    app.world_mut().spawn(Brush::default());

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    app.update();

    // The script's handle must now resolve to a populated Paint { shade: 0.75 }.
    let mut q = app.world_mut().query::<&Brush>();
    let handle = q.iter(app.world()).next().expect("brush").handle.clone();
    assert!(
        handle.id() != Handle::<Paint>::default().id(),
        "handle was set"
    );
    let paints = app.world().resource::<Assets<Paint>>();
    let paint = paints.get(&handle).expect("asset inserted under handle");
    assert_eq!(paint.shade, 0.75, "asset value stored");
}
