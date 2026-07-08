//! End-to-end orbit-camera control: the logic behind `examples/orbit_cube.bs`,
//! minus the (GPU-only) rendering. A script system polls the right mouse button
//! and mouse motion to rotate an orbit state, uses the wheel to zoom, then
//! places a camera on the orbit sphere via
//! `Transform::from_translation(..).looking_at(..)`. Proves the whole input and
//! glam-intrinsic chain drives a camera transform, and that the camera ends up
//! looking at the origin (its forward axis points at it).

use bevy_app::App;
use bevy_ecs::component::Component;
use bevy_ecs::reflect::ReflectComponent;
use bevy_input::ButtonInput;
use bevy_input::mouse::{MouseButton, MouseMotion, MouseScrollUnit, MouseWheel};
use bevy_input::touch::TouchPhase;
use bevy_math::Vec2;
use bevy_reflect::Reflect;
use bs_runtime::{NativeInputRegistry, NativeMessageRegistry, NativeTypeRegistry, compile_module};

/// Stand-in for the real `Camera3d`/`Transform`: a component holding the camera
/// position + a forward vector, so the test can assert the look-at result
/// without pulling the render stack.
#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Cam {
    px: f32,
    py: f32,
    pz: f32,
    // forward = rotation * -Z, written by the script from the Transform.
    fx: f32,
    fy: f32,
    fz: f32,
}

const SRC: &str = r#"
enum MouseButton { Left, Right, Middle, Back, Forward, Other(u16) }
#[message] struct MouseMotion { delta: Vec2 }
enum MouseScrollUnit { Line, Pixel }
enum TouchPhase { Started, Moved, Ended, Canceled }
#[message] struct MouseWheel { unit: MouseScrollUnit, x: f32, y: f32, window: Entity, phase: TouchPhase }

#[resource] struct Orbit { yaw: f32, pitch: f32, radius: f32 }
#[component] struct Cam { px: f32, py: f32, pz: f32, fx: f32, fy: f32, fz: f32 }

system setup(resource mut orbit: Orbit) {
    orbit.yaw = 0.0;
    orbit.pitch = 0.0;
    orbit.radius = 10.0;
}

system orbit_cam(
    resource mut orbit: Orbit,
    query cam { c: &mut Cam },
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
    let t = Transform::from_translation(pos)
        .looking_at(Vec3 { x: 0.0, y: 0.0, z: 0.0 }, Vec3 { x: 0.0, y: 1.0, z: 0.0 });
    // forward = rotation applied to -Z; derive it from the quaternion so the
    // test can check the camera faces the origin.
    let r = t.rotation;
    let fwd = Vec3 {
        x: 0.0 - (2.0 * (r.x * r.z + r.w * r.y)),
        y: 0.0 - (2.0 * (r.y * r.z - r.w * r.x)),
        z: 0.0 - (1.0 - 2.0 * (r.x * r.x + r.y * r.y)),
    };
    for e in cam {
        e.c.px = pos.x;
        e.c.py = pos.y;
        e.c.pz = pos.z;
        e.c.fx = fwd.x;
        e.c.fy = fwd.y;
        e.c.fz = fwd.z;
    }
}

plugin Scene {
    register component Cam;
    register resource Orbit;
    register message MouseMotion;
    register message MouseWheel;
    init resource Orbit;
    schedule Startup { system setup; }
    schedule Update { system orbit_cam; }
}
"#;

#[test]
fn orbit_camera_tracks_input_and_faces_origin() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_message::<MouseMotion>();
    app.add_message::<MouseWheel>();
    app.init_resource::<ButtonInput<MouseButton>>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Cam>("Cam");
    app.insert_resource(natives);
    let mut messages = NativeMessageRegistry::new();
    messages.bind_message::<MouseMotion>("MouseMotion");
    messages.bind_message::<MouseWheel>("MouseWheel");
    app.insert_resource(messages);
    let mut inputs = NativeInputRegistry::new();
    inputs.bind_button::<MouseButton>("MouseButton");
    app.insert_resource(inputs);

    app.world_mut().spawn(Cam::default());

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Frame 1 (Startup + Update): no input yet — camera at radius 10 on +Z.
    app.update();
    let c0 = cam_snapshot(&mut app);
    assert!(
        (c0.pz - 10.0).abs() < 1e-3 && c0.px.abs() < 1e-3,
        "starts pulled back on +Z, got pos ({},{},{})",
        c0.px,
        c0.py,
        c0.pz
    );
    assert_faces_origin(&c0);

    // Right-drag: hold the right button and write one horizontal motion event
    // straight into the buffer. The bridge drains it in `PreUpdate`, so the
    // script sees it on the following `update`.
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    app.world_mut()
        .resource_mut::<bevy_ecs::message::Messages<MouseMotion>>()
        .write(MouseMotion {
            delta: Vec2::new(50.0, 0.0),
        });
    app.update();
    let c1 = cam_snapshot(&mut app);
    assert!(
        c1.px.abs() > 1e-2,
        "right-drag rotated the camera off the Z axis, got px={}",
        c1.px
    );
    assert_faces_origin(&c1);

    // Wheel: one scroll-up notch should pull the camera closer (radius shrinks).
    // Release the button first so no further rotation muddies the radius check.
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .release(MouseButton::Right);
    let r_before = (c1.px * c1.px + c1.py * c1.py + c1.pz * c1.pz).sqrt();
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
    let c2 = cam_snapshot(&mut app);
    let r_after = (c2.px * c2.px + c2.py * c2.py + c2.pz * c2.pz).sqrt();
    assert!(
        r_after < r_before - 1e-2,
        "wheel zoom shrank the orbit radius: {r_before} -> {r_after}"
    );
    assert_faces_origin(&c2);
}

#[derive(Clone, Copy)]
struct Snapshot {
    px: f32,
    py: f32,
    pz: f32,
    fx: f32,
    fy: f32,
    fz: f32,
}

fn cam_snapshot(app: &mut App) -> Snapshot {
    let mut q = app.world_mut().query::<&Cam>();
    let c = q.iter(app.world()).next().expect("cam");
    Snapshot {
        px: c.px,
        py: c.py,
        pz: c.pz,
        fx: c.fx,
        fy: c.fy,
        fz: c.fz,
    }
}

/// The camera's forward axis should point from its position toward the origin:
/// `normalize(-pos)` ≈ `forward`.
fn assert_faces_origin(c: &Snapshot) {
    let len = (c.px * c.px + c.py * c.py + c.pz * c.pz).sqrt();
    let (tx, ty, tz) = (-c.px / len, -c.py / len, -c.pz / len);
    let dot = tx * c.fx + ty * c.fy + tz * c.fz;
    assert!(
        dot > 0.999,
        "camera forward faces the origin (dot≈1), got {dot} (fwd {},{},{})",
        c.fx,
        c.fy,
        c.fz
    );
}
