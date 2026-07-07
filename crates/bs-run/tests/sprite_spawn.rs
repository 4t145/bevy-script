//! Headless proof that a script spawns a real `bevy::Sprite` — a solid-colored
//! quad — using only the fields it cares about (`color`, `custom_size`) with
//! `..default()` for the rest (image handle, image_mode, …). Exercises the full
//! stack: typed component + `Color` enum (std) + `Option<Vec2>` + partial spawn.
//! Built only with `--features window` (needs the Bevy sprite/render types).
#![cfg(feature = "window")]

use bevy::prelude::*;
use bs_runtime::{NativeTypeRegistry, compile_module};

const SRC: &str = r#"
// Only the fields we set need declaring; `..default()` covers the rest.
#[component] struct Sprite { color: Color, custom_size: ?Vec2 }

system setup(cmds: Commands) {
    cmds.spawn(Sprite {
        color: Color::Srgba(Srgba { red: 0.2, green: 0.7, blue: 0.9, alpha: 1.0 }),
        custom_size: Some(Vec2 { x: 64.0, y: 64.0 }),
        ..default()
    });
}

plugin Scene {
    register component Sprite;
    schedule Startup { system setup; }
}
"#;

#[test]
fn script_spawns_solid_sprite() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    // Register Sprite's reflect data (normally done by SpritePlugin).
    app.register_type::<Sprite>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Sprite>("Sprite");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }
    app.update();

    let mut q = app.world_mut().query::<&Sprite>();
    let sprites: Vec<Sprite> = q.iter(app.world()).cloned().collect();
    assert_eq!(sprites.len(), 1, "one Sprite spawned");
    let s = &sprites[0];
    assert_eq!(
        s.color,
        Color::Srgba(Srgba::new(0.2, 0.7, 0.9, 1.0)),
        "color set by script"
    );
    assert_eq!(
        s.custom_size,
        Some(Vec2::new(64.0, 64.0)),
        "custom_size set by script"
    );
    // A field the script didn't set took its default.
    assert!(!s.flip_x, "flip_x took its default (false)");
}
