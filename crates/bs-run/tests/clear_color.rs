//! Headless proof that a script can set the real `ClearColor` resource (a
//! tuple-struct `ClearColor(Color)`) — the window background — by constructing
//! a native `Color::Srgba(..)` enum value and writing it into `.0`. Exercises
//! typed resource + tuple struct + typed enum payload together. Built only with
//! `--features window` (needs the Bevy render/camera stack for `ClearColor`).
#![cfg(feature = "window")]

use bevy::prelude::*;
use bs_runtime::{NativeTypeRegistry, compile_module};

const SRC: &str = r#"
// `Color`/`Srgba` come from the std prelude.
#[resource] struct ClearColor(Color);

system paint(resource mut clear: ClearColor) {
    clear.0 = Color::Srgba(Srgba { red: 0.9, green: 0.3, blue: 0.2, alpha: 1.0 });
}

plugin Scene {
    register resource ClearColor;
    schedule Update { system paint; }
}
"#;

#[test]
fn script_sets_clear_color() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<ClearColor>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind_resource::<ClearColor>("ClearColor");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    app.update();

    // The script set ClearColor.0 to sRGB(0.9, 0.3, 0.2).
    let clear = app.world().resource::<ClearColor>();
    let Color::Srgba(s) = clear.0 else {
        panic!("expected Srgba, got {:?}", clear.0);
    };
    assert!((s.red - 0.9).abs() < 1e-6, "red = {}", s.red);
    assert!((s.green - 0.3).abs() < 1e-6, "green = {}", s.green);
    assert!((s.blue - 0.2).abs() < 1e-6, "blue = {}", s.blue);
}
