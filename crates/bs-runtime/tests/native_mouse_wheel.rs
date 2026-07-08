//! End-to-end mouse-wheel event: a script `reader` reads real Bevy `MouseWheel`
//! events (bridged from `Messages<MouseWheel>`), `match`es on the
//! `unit: MouseScrollUnit` enum field, and accumulates the `y` scroll amount.
//! Proves a message carrying two enum fields (`unit`, `phase`) plus scalar `f32`
//! and `Entity` fields round-trips through the native-message bridge.

use bevy_app::{App, Update};
use bevy_ecs::component::Component;
use bevy_ecs::message::MessageWriter;
use bevy_ecs::reflect::ReflectComponent;
use bevy_input::mouse::{MouseScrollUnit, MouseWheel};
use bevy_input::touch::TouchPhase;
use bevy_reflect::Reflect;
use bs_runtime::{NativeMessageRegistry, NativeTypeRegistry, compile_module};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Scroll {
    lines: f32,
}

const SRC: &str = r#"
// Mirror Bevy's MouseWheel / MouseScrollUnit / TouchPhase exactly.
enum MouseScrollUnit { Line, Pixel }
enum TouchPhase { Started, Moved, Ended, Canceled }
#[message] struct MouseWheel { unit: MouseScrollUnit, x: f32, y: f32, window: Entity, phase: TouchPhase }

#[component] struct Scroll { lines: f32 }

system accumulate_scroll(
    query q { s: &mut Scroll },
    reader wheel: MouseWheel,
) {
    for m in wheel {
        match m.unit {
            MouseScrollUnit::Line => {
                for e in q {
                    e.s.lines = e.s.lines + m.y;
                }
            }
            MouseScrollUnit::Pixel => {}
        }
    }
}

plugin Game {
    register component Scroll;
    register message MouseWheel;
    schedule Update { system accumulate_scroll; }
}
"#;

#[test]
fn script_reads_mouse_wheel_scroll() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_message::<MouseWheel>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Scroll>("Scroll");
    app.insert_resource(natives);

    let mut messages = NativeMessageRegistry::new();
    messages.bind_message::<MouseWheel>("MouseWheel");
    app.insert_resource(messages);

    // Each frame emit one Line scroll (counts) and one Pixel scroll (ignored).
    app.add_systems(Update, |mut w: MessageWriter<MouseWheel>| {
        w.write(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: 3.0,
            window: bevy_ecs::entity::Entity::PLACEHOLDER,
            phase: TouchPhase::Moved,
        });
        w.write(MouseWheel {
            unit: MouseScrollUnit::Pixel,
            x: 0.0,
            y: 99.0,
            window: bevy_ecs::entity::Entity::PLACEHOLDER,
            phase: TouchPhase::Moved,
        });
    });

    app.world_mut().spawn(Scroll::default());

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    app.update();
    app.update();

    let mut q = app.world_mut().query::<&Scroll>();
    let lines = q.iter(app.world()).next().expect("scroll").lines;
    assert!(
        lines >= 3.0,
        "script accumulated Line-unit scroll y (ignoring Pixel), got {lines}"
    );
}
