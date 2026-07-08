use bevy_app::{App, Update};
use bevy_ecs::component::Component;
use bevy_ecs::message::MessageWriter;
use bevy_ecs::reflect::ReflectComponent;
use bevy_input::ButtonInput;
use bevy_input::mouse::{MouseButton, MouseMotion, MouseScrollUnit, MouseWheel};
use bevy_input::touch::TouchPhase;
use bevy_math::Vec2;
use bevy_reflect::Reflect;
use bs_runtime::{NativeInputRegistry, NativeMessageRegistry, NativeTypeRegistry, compile_module};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Cam {
    yaw: f32,
    pitch: f32,
    radius: f32,
}

const SRC: &str = r#"
enum MouseButton { Left, Right, Middle, Back, Forward, Other(u16) }
#[message] struct MouseMotion { delta: Vec2 }
enum MouseScrollUnit { Line, Pixel }
enum TouchPhase { Started, Moved, Ended, Canceled }
#[message] struct MouseWheel { unit: MouseScrollUnit, x: f32, y: f32, window: Entity, phase: TouchPhase }

#[component] struct Cam { yaw: f32, pitch: f32, radius: f32 }

system orbit(
    query q { c: &mut Cam },
    reader motion: MouseMotion,
    reader wheel: MouseWheel,
    input: ButtonInput[MouseButton],
) {
    for e in q {
        if input.pressed(MouseButton::Right) {
            for m in motion {
                e.c.yaw = e.c.yaw + m.delta.x * 0.01;
                e.c.pitch = e.c.pitch + m.delta.y * 0.01;
            }
        }
        for w in wheel {
            e.c.radius = e.c.radius - w.y;
        }
    }
}

plugin Game {
    register component Cam;
    register message MouseMotion;
    register message MouseWheel;
    schedule Update { system orbit; }
}
"#;

#[test]
fn orbit_combo_compiles_and_runs() {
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

    app.world_mut().spawn(Cam {
        yaw: 0.0,
        pitch: 0.0,
        radius: 10.0,
    });

    app.add_systems(
        Update,
        |mut mot: MessageWriter<MouseMotion>, mut wh: MessageWriter<MouseWheel>| {
            mot.write(MouseMotion {
                delta: Vec2::new(10.0, 4.0),
            });
            wh.write(MouseWheel {
                unit: MouseScrollUnit::Line,
                x: 0.0,
                y: 2.0,
                window: bevy_ecs::entity::Entity::PLACEHOLDER,
                phase: TouchPhase::Moved,
            });
        },
    );

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Press right mouse button.
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    app.update();
    app.update();

    let mut q = app.world_mut().query::<&Cam>();
    let c = q.iter(app.world()).next().expect("cam");
    println!("yaw={} pitch={} radius={}", c.yaw, c.pitch, c.radius);
    assert!(
        c.yaw > 0.0,
        "yaw advanced from motion while right held, got {}",
        c.yaw
    );
    assert!(
        c.radius < 10.0,
        "radius shrank from wheel, got {}",
        c.radius
    );
}
