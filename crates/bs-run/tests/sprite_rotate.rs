//! Headless proof of the rotating-square mechanic: a script spawns a `Sprite`
//! (which `#[require(Transform)]` auto-adds), then an `Update` system queries
//! `&mut Transform` and rewrites its `rotation` each frame. Asserts the real
//! `bevy::Transform.rotation` changed away from identity. Built only with
//! `--features window` (needs the Bevy sprite/transform stack).
#![cfg(feature = "window")]

use bevy::prelude::*;
use bs_runtime::{NativeTypeRegistry, compile_module};

const SRC: &str = r#"
#[component] struct Camera2d {}
#[component] struct Sprite { color: Color, custom_size: ?Vec2 }
#[component] struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }

#[resource] struct Spin { angle: f32 }

system setup(cmds: Commands) {
    // A camera is present, like the real windowed scene. It ALSO has a Transform,
    // so the rotate query must exclude it (else rotating the view cancels the spin).
    cmds.spawn(Camera2d {});
    cmds.spawn(Sprite {
        color: Color::Srgba(Srgba { red: 0.2, green: 0.7, blue: 0.9, alpha: 1.0 }),
        custom_size: Some(Vec2 { x: 64.0, y: 64.0 }),
        ..default()
    });
}

// Advance the angle and write a Z-axis rotation quaternion into the Sprite's
// Transform. A Z rotation of `a` radians is the quaternion (0, 0, sin(a/2), cos(a/2)).
// `&Sprite` in the query restricts it to the sprite — not the camera's Transform.
system rotate(
    resource mut spin: Spin,
    query q { s: &Sprite, t: &mut Transform },
) {
    spin.angle = spin.angle + 0.05;
    let half: f32 = spin.angle * 0.5;
    for p in q {
        p.t.rotation = Quat { x: 0.0, y: 0.0, z: half.sin(), w: half.cos() };
    }
}

plugin Scene {
    register component Camera2d;
    register component Sprite;
    register component Transform;
    register resource Spin;
    init resource Spin;
    schedule Startup { system setup; }
    schedule Update { system rotate; }
}
"#;

#[test]
fn script_rotates_sprite_transform() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.register_type::<Sprite>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Sprite>("Sprite");
    natives.bind::<Transform>("Transform");
    natives.bind::<Camera2d>("Camera2d");
    app.insert_resource(natives);

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Startup spawns the camera + sprite (Transforms auto-added at identity); a
    // few Updates advance the rotation. Track the sprite's angle each frame so we
    // can assert it *keeps* changing, not just that it left identity once.
    let mut sprite_angles = Vec::new();
    for _ in 0..4 {
        app.update();
        let mut q = app.world_mut().query::<(&Sprite, &Transform)>();
        let rot = q
            .iter(app.world())
            .next()
            .expect("sprite present")
            .1
            .rotation;
        sprite_angles.push(rot.to_axis_angle().1);
    }

    // The sprite's rotation must accumulate frame over frame (a live spin, not a
    // one-shot nudge that then sticks).
    assert!(
        sprite_angles.windows(2).all(|w| w[1] > w[0] + 1e-4),
        "sprite angle must keep increasing, got {sprite_angles:?}"
    );

    // The camera has a Transform too, but the `&Sprite`-filtered query must leave
    // it at identity — otherwise the rotating view cancels the visible spin.
    let mut cam_q = app
        .world_mut()
        .query_filtered::<&Transform, (With<Camera2d>, Without<Sprite>)>();
    let cam_rot = cam_q
        .iter(app.world())
        .next()
        .expect("camera present")
        .rotation;
    assert!(
        cam_rot.angle_between(Quat::IDENTITY) < 1e-6,
        "camera Transform must stay at identity, got {cam_rot:?}"
    );
}
