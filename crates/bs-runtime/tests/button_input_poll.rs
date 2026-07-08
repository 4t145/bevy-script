//! End-to-end `ButtonInput` polling: a script `input.pressed(KeyCode::Space)`
//! queries Bevy's real `Res<ButtonInput<KeyCode>>`. Proves the whole chain —
//! the general host-method argument channel carrying an **enum value**
//! (`KeyCode`), the opaque host-method id dispatch, and the input poll hook
//! reading a live resource snapshot.

use bevy_app::App;
use bevy_ecs::component::Component;
use bevy_ecs::reflect::ReflectComponent;
use bevy_input::ButtonInput;
use bevy_input::keyboard::KeyCode;
use bevy_reflect::Reflect;
use bs_runtime::{NativeInputRegistry, NativeTypeRegistry, compile_module};

#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Player {
    x: f32,
}

const SRC: &str = r#"
#[component] struct Player { x: f32 }

// Poll the keyboard each frame: move right while Space is held.
system move_player(
    query q { p: &mut Player },
    input: ButtonInput[KeyCode],
) {
    for e in q {
        if input.pressed(KeyCode::Space) {
            e.p.x = e.p.x + 1.0;
        }
    }
}

plugin Game {
    register component Player;
    schedule Update { system move_player; }
}
"#;

#[test]
fn script_polls_button_input_pressed() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    app.init_resource::<ButtonInput<KeyCode>>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Player>("Player");
    app.insert_resource(natives);

    let mut inputs = NativeInputRegistry::new();
    inputs.bind_button::<KeyCode>("KeyCode");
    app.insert_resource(inputs);

    app.world_mut().spawn(Player::default());

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Frame 1: Space not pressed — no movement.
    app.update();
    let x0 = player_x(&mut app);
    assert_eq!(x0, 0.0, "no movement while Space is up");

    // Press Space, run a few frames — the script should move the player.
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Space);
    app.update();
    app.update();
    let x1 = player_x(&mut app);
    assert!(x1 >= 2.0, "player moved while Space held, got x={x1}");

    // Release Space — movement stops (x stays put across another frame).
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(KeyCode::Space);
    app.update();
    let x2 = player_x(&mut app);
    assert_eq!(x2, x1, "no further movement after Space released");
}

fn player_x(app: &mut App) -> f32 {
    let mut q = app.world_mut().query::<&Player>();
    q.iter(app.world()).next().expect("player").x
}
