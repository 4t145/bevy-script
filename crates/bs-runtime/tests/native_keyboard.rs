//! End-to-end `KeyboardInput`: a script `reader` reads real Bevy keyboard events
//! and `match`es on `key_code` (a 195-variant `KeyCode` enum) + `state`. This is
//! the full input chain — a 6-field message whose `logical_key: Key` and
//! `text: ?SmolStr` are opaque (script holds, doesn't inspect), while `key_code`
//! and `state` are matchable enums.

use bevy_app::{App, Update};
use bevy_ecs::component::Component;
use bevy_ecs::message::MessageWriter;
use bevy_ecs::reflect::ReflectComponent;
use bevy_input::ButtonState;
use bevy_input::keyboard::{Key, KeyCode, KeyboardInput};
use bevy_reflect::Reflect;
use bs_runtime::{NativeMessageRegistry, NativeTypeRegistry, compile_module};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Motion {
    x: f32,
}

const SRC: &str = r#"
// Mirror bevy's keyboard types (declared in std, re-declared here for the test's
// self-contained module — std prelude is loaded, so these shadow harmlessly).
#[component] struct Motion { x: f32 }

// Move right on Space press. `logical_key`/`text` are opaque (held, not read).
system move_on_key(
    query q { m: &mut Motion },
    reader keys: KeyboardInput,
) {
    for k in keys {
        match k.state {
            ButtonState::Pressed => {
                match k.key_code {
                    KeyCode::Space => {
                        for e in q {
                            e.m.x = e.m.x + 1.0;
                        }
                    }
                    KeyCode::ArrowRight => {
                        for e in q {
                            e.m.x = e.m.x + 10.0;
                        }
                    }
                    _ => {}
                }
            }
            ButtonState::Released => {}
        }
    }
}

plugin Game {
    register component Motion;
    register message KeyboardInput;
    schedule Update { system move_on_key; }
}
"#;

#[test]
fn script_matches_keycode_from_native_keyboard_input() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.add_message::<KeyboardInput>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Motion>("Motion");
    app.insert_resource(natives);

    let mut messages = NativeMessageRegistry::new();
    messages.bind_message::<KeyboardInput>("KeyboardInput");
    app.insert_resource(messages);

    // Emit a Space press each frame.
    app.add_systems(Update, |mut w: MessageWriter<KeyboardInput>| {
        w.write(KeyboardInput {
            key_code: KeyCode::Space,
            logical_key: Key::Space,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: bevy_ecs::entity::Entity::PLACEHOLDER,
        });
    });

    app.world_mut().spawn(Motion::default());

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    app.update();
    app.update();
    app.update();

    let mut q = app.world_mut().query::<&Motion>();
    let x = q.iter(app.world()).next().expect("motion").x;
    assert!(
        x >= 1.0,
        "script matched KeyCode::Space on a real KeyboardInput and moved, got x={x}"
    );
}
