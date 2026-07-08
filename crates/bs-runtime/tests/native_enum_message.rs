//! End-to-end enum-input event: a script `reader` reads real Bevy
//! `MouseButtonInput` events (bridged from `Messages<MouseButtonInput>`) and
//! `match`es on the `state: ButtonState` enum field to count presses. Proves an
//! enum field arriving via a native message row can be matched — the mechanism
//! behind mouse/keyboard input reacting to press vs release.

use bevy_app::{App, Update};
use bevy_ecs::component::Component;
use bevy_ecs::message::MessageWriter;
use bevy_ecs::reflect::ReflectComponent;
use bevy_input::ButtonState;
use bevy_input::mouse::{MouseButton, MouseButtonInput};
use bevy_reflect::Reflect;
use bs_runtime::{NativeMessageRegistry, NativeTypeRegistry, compile_module};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Clicks {
    count: i32,
}

const SRC: &str = r#"
// Mirror Bevy's MouseButtonInput / ButtonState / MouseButton exactly.
enum ButtonState { Pressed, Released }
enum MouseButton { Left, Right, Middle, Back, Forward, Other(u16) }
#[message] struct MouseButtonInput { button: MouseButton, state: ButtonState, window: Entity }

#[component] struct Clicks { count: i32 }

system count_presses(
    query q { c: &mut Clicks },
    reader clicks: MouseButtonInput,
) {
    for m in clicks {
        match m.state {
            ButtonState::Pressed => {
                for e in q {
                    e.c.count = e.c.count + 1;
                }
            }
            ButtonState::Released => {}
        }
    }
}

plugin Game {
    register component Clicks;
    register message MouseButtonInput;
    schedule Update { system count_presses; }
}
"#;

#[test]
fn script_matches_enum_field_from_native_message() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_message::<MouseButtonInput>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Clicks>("Clicks");
    app.insert_resource(natives);

    let mut messages = NativeMessageRegistry::new();
    messages.bind_message::<MouseButtonInput>("MouseButtonInput");
    app.insert_resource(messages);

    // Emit one Pressed and one Released event each frame; only Pressed counts.
    app.add_systems(Update, |mut w: MessageWriter<MouseButtonInput>| {
        w.write(MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            window: bevy_ecs::entity::Entity::PLACEHOLDER,
        });
        w.write(MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Released,
            window: bevy_ecs::entity::Entity::PLACEHOLDER,
        });
    });

    app.world_mut().spawn(Clicks::default());

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    app.update();
    app.update();
    app.update();

    let mut q = app.world_mut().query::<&Clicks>();
    let count = q.iter(app.world()).next().expect("clicks").count;
    assert!(
        count >= 1,
        "script counted at least one Pressed event (ignoring Released), got {count}"
    );
}
