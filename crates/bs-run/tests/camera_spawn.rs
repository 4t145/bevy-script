//! Headless proof that a script `cmds.spawn(Camera2d {})` produces a real
//! `bevy::Camera2d` *and* triggers its `#[require(Camera, Projection, ..)]`
//! components — i.e. our reflect-insert spawn goes through the normal bundle
//! path that pulls required components. Only built with `--features window`
//! (needs the full Bevy camera stack).
#![cfg(feature = "window")]

use bevy::prelude::*;
use bs_runtime::{NativeTypeRegistry, compile_module};

const SRC: &str = r#"
#[component] struct Camera2d {}

system setup(cmds: Commands) {
    cmds.spawn(Camera2d {});
}

plugin Scene {
    register component Camera2d;
    schedule Startup { system setup; }
}
"#;

#[test]
fn script_spawns_camera_with_required_components() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    // MinimalPlugins for the scheduler. Camera2d's `#[require(Camera, ..)]` is
    // registered by its derive at component-registration time, so no CameraPlugin
    // is needed to observe the required components getting pulled in.
    app.add_plugins(MinimalPlugins);

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Camera2d>("Camera2d");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    app.update();

    // Exactly one Camera2d, and it also has the required `Camera` component
    // (pulled in by `#[require(Camera, ..)]` through the spawn).
    let cam2d = app
        .world_mut()
        .query::<&Camera2d>()
        .iter(app.world())
        .count();
    assert_eq!(cam2d, 1, "one Camera2d spawned");
    let with_camera = app
        .world_mut()
        .query_filtered::<Entity, (With<Camera2d>, With<Camera>)>()
        .iter(app.world())
        .count();
    assert_eq!(
        with_camera, 1,
        "Camera2d's required `Camera` component was pulled in"
    );
}
