//! Feasibility probe (not a script test): can `AssetPlugin` run headless (no
//! window/render) and give a usable `AssetServer` whose type-erased
//! `load_erased(TypeId, path)` returns a handle? This is the make-or-break
//! check for the script `assets.load(path)` bridge.

use bevy_app::App;
use bevy_asset::{Asset, AssetApp, AssetPlugin, AssetServer, Handle};
use bevy_ecs::resource::Resource;
use bevy_reflect::TypePath;

#[derive(Asset, TypePath)]
struct Mesh;

#[test]
fn headless_asset_server_load_erased_returns_handle() {
    let mut app = App::new();
    // AssetServer spawns onto the IoTaskPool, so the task pools must exist.
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_plugins(AssetPlugin::default());
    app.init_asset::<Mesh>();

    let server = app
        .world()
        .get_resource::<AssetServer>()
        .expect("AssetPlugin provides AssetServer headless")
        .clone();

    // Type-erased load: exactly the path the script bridge will use (no
    // compile-time `A`, just the runtime TypeId).
    let untyped = server
        .load_builder()
        .load_erased(std::any::TypeId::of::<Mesh>(), "some/mesh.obj");

    // Turn it into a typed handle, as the bridge will (the asset won't actually
    // finish loading with no real file, but the handle is valid immediately).
    let typed: Handle<Mesh> = untyped.typed();
    let _keep = KeepHandle(typed.clone());
    assert_eq!(
        typed.id(),
        _keep.0.id(),
        "load_erased yields a usable typed handle headless"
    );
}

#[derive(Resource)]
struct KeepHandle(Handle<Mesh>);
