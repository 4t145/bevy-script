//! Bevy/glam-coupled intrinsics: `Vec3` vector ops and `Transform` builders
//! (`from_translation` / `looking_at`) implemented by calling the real glam /
//! bevy_transform APIs. Proves struct-receiver AND associated (no-receiver)
//! intrinsics round-trip through linear memory, and that script-side math
//! matches Bevy exactly.

use bevy_app::App;
use bevy_ecs::component::Component;
use bevy_ecs::reflect::ReflectComponent;
use bevy_reflect::Reflect;
use bs_runtime::{NativeTypeRegistry, compile_module};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Out {
    len: f32,
    dot: f32,
    rx: f32,
    ry: f32,
    rz: f32,
    rw: f32,
}

const SRC: &str = r#"
#[component] struct Out { len: f32, dot: f32, rx: f32, ry: f32, rz: f32, rw: f32 }

system compute(query q { o: &mut Out }) {
    let a = Vec3 { x: 3.0, y: 4.0, z: 0.0 };
    let b = Vec3 { x: 1.0, y: 0.0, z: 0.0 };
    let cam = Transform::from_translation(Vec3 { x: 0.0, y: 0.0, z: 5.0 })
        .looking_at(Vec3 { x: 0.0, y: 0.0, z: 0.0 }, Vec3 { x: 0.0, y: 1.0, z: 0.0 });
    for e in q {
        e.o.len = a.length();
        e.o.dot = a.dot(b);
        e.o.rx = cam.rotation.x;
        e.o.ry = cam.rotation.y;
        e.o.rz = cam.rotation.z;
        e.o.rw = cam.rotation.w;
    }
}

plugin Game {
    register component Out;
    schedule Update { system compute; }
}
"#;

#[test]
fn glam_vector_ops_and_looking_at() {
    let compiled = compile_module(SRC).expect("compile");
    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Out>("Out");
    app.insert_resource(natives);
    app.world_mut().spawn(Out::default());
    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }
    app.update();

    let mut q = app.world_mut().query::<&Out>();
    let o = q.iter(app.world()).next().expect("out");
    assert!((o.len - 5.0).abs() < 1e-4, "3-4-5 length, got {}", o.len);
    assert!((o.dot - 3.0).abs() < 1e-4, "dot=3, got {}", o.dot);

    let want = bevy_transform::components::Transform::from_translation(bevy_math::Vec3::new(
        0.0, 0.0, 5.0,
    ))
    .looking_at(bevy_math::Vec3::ZERO, bevy_math::Vec3::Y);
    let r = want.rotation;
    assert!(
        (o.rx - r.x).abs() < 1e-4
            && (o.ry - r.y).abs() < 1e-4
            && (o.rz - r.z).abs() < 1e-4
            && (o.rw - r.w).abs() < 1e-4,
        "looking_at matches bevy: got ({},{},{},{}) want ({},{},{},{})",
        o.rx,
        o.ry,
        o.rz,
        o.rw,
        r.x,
        r.y,
        r.z,
        r.w
    );
}
