//! Spawning a native (typed) component from a script: `cmds.spawn(Transform {..})`
//! where `Transform` is bound to `bevy_transform::Transform`. The script builds
//! a `DynamicStruct`; the deferred command turns it into the real Rust component
//! via reflection (`ReflectComponent::insert`), so the spawned entity carries an
//! actual `Transform` a native system would recognise.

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

system setup(cmds: Commands) {
    cmds.spawn(Transform {
        translation: Vec3 { x: 5.0, y: 6.0, z: 7.0 },
        rotation: Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 },
        scale: Vec3 { x: 1.0, y: 1.0, z: 1.0 },
    });
}

plugin Spawner {
    register component Transform;
    schedule Startup { system setup; }
}
"#;

#[test]
fn script_spawns_native_transform() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Transform>("Transform");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Startup runs `setup`, which spawns a real Transform.
    app.update();

    let mut q = app.world_mut().query::<&Transform>();
    let transforms: Vec<Transform> = q.iter(app.world()).copied().collect();
    assert_eq!(transforms.len(), 1, "one native Transform spawned");
    assert_eq!(
        transforms[0].translation,
        Vec3::new(5.0, 6.0, 7.0),
        "script-built translation reached the real Transform"
    );
    assert_eq!(
        transforms[0].scale,
        Vec3::new(1.0, 1.0, 1.0),
        "scale field too"
    );
}
