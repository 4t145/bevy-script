//! Reproduces the windowed orbit-camera scenario headlessly with the **real**
//! `bevy_transform::Transform` component (not a stand-in): the script assigns a
//! whole `Transform` value to a `&mut Transform` query binding
//! (`e.t = Transform::from_translation(..).looking_at(..)`), driven by real
//! `MouseMotion` / `MouseWheel` messages and a `ButtonInput<MouseButton>` poll.
//! Asserts the component actually changes in the World — the write-back path a
//! stand-in component with only leaf fields never exercised.

use bevy_app::App;
use bevy_input::ButtonInput;
use bevy_input::mouse::{MouseButton, MouseMotion, MouseScrollUnit, MouseWheel};
use bevy_input::touch::TouchPhase;
use bevy_math::Vec2;
use bevy_transform::components::Transform;
use bs_runtime::{NativeInputRegistry, NativeMessageRegistry, NativeTypeRegistry, compile_module};

const SRC: &str = r#"
enum MouseButton { Left, Right, Middle, Back, Forward, Other(u16) }
#[message] struct MouseMotion { delta: Vec2 }
enum MouseScrollUnit { Line, Pixel }
enum TouchPhase { Started, Moved, Ended, Canceled }
#[message] struct MouseWheel { unit: MouseScrollUnit, x: f32, y: f32, window: Entity, phase: TouchPhase }

#[resource] struct Orbit { yaw: f32, pitch: f32, radius: f32 }

system setup(resource mut orbit: Orbit) {
    orbit.yaw = 0.0;
    orbit.pitch = 0.0;
    orbit.radius = 10.0;
}

system orbit(
    resource mut orbit: Orbit,
    query cam { t: &mut Transform },
    reader motion: MouseMotion,
    reader wheel: MouseWheel,
    input: ButtonInput[MouseButton],
) {
    if input.pressed(MouseButton::Right) {
        for m in motion {
            orbit.yaw = orbit.yaw + m.delta.x * 0.01;
            orbit.pitch = orbit.pitch + m.delta.y * 0.01;
        }
    }
    orbit.pitch = orbit.pitch.clamp(-1.5, 1.5);
    for w in wheel {
        orbit.radius = (orbit.radius - w.y).clamp(2.0, 40.0);
    }

    let cp: f32 = orbit.pitch.cos();
    let pos = Vec3 {
        x: orbit.radius * cp * orbit.yaw.sin(),
        y: orbit.radius * orbit.pitch.sin(),
        z: orbit.radius * cp * orbit.yaw.cos(),
    };
    for e in cam {
        e.t = Transform::from_translation(pos)
            .looking_at(Vec3 { x: 0.0, y: 0.0, z: 0.0 }, Vec3 { x: 0.0, y: 1.0, z: 0.0 });
    }
}

plugin Scene {
    register component Transform;
    register resource Orbit;
    register message MouseMotion;
    register message MouseWheel;
    init resource Orbit;
    schedule Startup { system setup; }
    schedule Update { system orbit; }
}
"#;

fn cam_translation(app: &mut App) -> Vec3Snapshot {
    let mut q = app.world_mut().query::<&Transform>();
    let t = q.iter(app.world()).next().expect("camera Transform");
    Vec3Snapshot {
        x: t.translation.x,
        y: t.translation.y,
        z: t.translation.z,
    }
}

struct Vec3Snapshot {
    x: f32,
    y: f32,
    z: f32,
}

#[test]
fn orbit_writes_back_real_transform() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_message::<MouseMotion>();
    app.add_message::<MouseWheel>();
    app.init_resource::<ButtonInput<MouseButton>>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Transform>("Transform");
    app.insert_resource(natives);
    let mut messages = NativeMessageRegistry::new();
    messages.bind_message::<MouseMotion>("MouseMotion");
    messages.bind_message::<MouseWheel>("MouseWheel");
    app.insert_resource(messages);
    let mut inputs = NativeInputRegistry::new();
    inputs.bind_button::<MouseButton>("MouseButton");
    app.insert_resource(inputs);

    // A camera entity carrying a real Transform, seeded away from the orbit
    // result so a successful write-back is unambiguous.
    app.world_mut().spawn(Transform::from_xyz(1.0, 2.0, 3.0));

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Frame 1: no input. Orbit starts at yaw=0/pitch=0/radius=10 → camera on +Z.
    app.update();
    let c0 = cam_translation(&mut app);
    assert!(
        (c0.z - 10.0).abs() < 1e-3 && c0.x.abs() < 1e-3 && c0.y.abs() < 1e-3,
        "whole-Transform write-back placed the camera at (0,0,10), got ({},{},{})",
        c0.x,
        c0.y,
        c0.z
    );

    // Right-drag: hold the button, feed one horizontal motion event.
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    app.world_mut()
        .resource_mut::<bevy_ecs::message::Messages<MouseMotion>>()
        .write(MouseMotion {
            delta: Vec2::new(90.0, 0.0),
        });
    app.update();
    let c1 = cam_translation(&mut app);
    assert!(
        c1.x.abs() > 1e-2,
        "right-drag rotated the camera off the Z axis, got x={}",
        c1.x
    );

    // Wheel: one scroll-up should shrink the radius.
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Right);
    let r_before = (c1.x * c1.x + c1.y * c1.y + c1.z * c1.z).sqrt();
    app.world_mut()
        .resource_mut::<bevy_ecs::message::Messages<MouseWheel>>()
        .write(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: 3.0,
            window: bevy_ecs::entity::Entity::PLACEHOLDER,
            phase: TouchPhase::Moved,
        });
    app.update();
    let c2 = cam_translation(&mut app);
    let r_after = (c2.x * c2.x + c2.y * c2.y + c2.z * c2.z).sqrt();
    assert!(
        r_after < r_before - 1e-2,
        "wheel zoom shrank the orbit radius: {r_before} -> {r_after}"
    );
}
