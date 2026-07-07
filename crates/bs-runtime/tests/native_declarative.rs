//! Declarative native-component binding: the host binds the script name
//! `Transform` to the real `bevy_transform::Transform` in a
//! [`NativeTypeRegistry`], so a script's `register component Transform;`
//! transparently backs it with the native type — the script reads/writes the
//! actual glam data, without any per-test `register_typed_component` call.

use bevy_app::App;
use bevy_math::Vec3;
use bevy_transform::components::Transform;
use bs_runtime::{NativeTypeRegistry, compile_module};

const SRC: &str = r#"
#[component] struct Transform {
    translation: Vec3,
    rotation: Quat,
    scale: Vec3,
}

system bump(query q { t: &mut Transform }) {
    for p in q {
        let v = p.t.translation;
        p.t.translation = Vec3 { x: v.x, y: v.y + 1.0, z: v.z };
    }
}

plugin Motion {
    register component Transform;
    schedule Update { system bump; }
}
"#;

#[test]
fn script_binds_native_transform_declaratively() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    // Host declares the binding once — the script never mentions the Rust type.
    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Transform>("Transform");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Spawn a real Transform. The script's Update bumps translation.y by 1.
    let e = app
        .world_mut()
        .spawn(Transform::from_translation(Vec3::new(1.0, 2.0, 3.0)))
        .id();

    app.update();
    app.update();

    // translation.y bumped twice: 2 -> 4, on the real native component.
    let t = app.world().entity(e).get::<Transform>().expect("transform");
    assert_eq!(
        t.translation,
        Vec3::new(1.0, 4.0, 3.0),
        "script mutated the native Transform declaratively"
    );
}
