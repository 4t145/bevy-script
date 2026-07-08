//! End-to-end native-message bridge: a script `reader` reads a real Bevy
//! `Message` (not a script-declared `#[message]`). The host binds the script
//! message name to the native type via `NativeMessageRegistry::bind_message`;
//! the plugin installs a `PreUpdate` bridge that drains `Messages<M>` into the
//! script buffer, so the `reader` sees real events. This is the mechanism that
//! lets scripts consume user input (`MouseMotion`, `KeyboardInput`, …).

use bevy_app::{App, Update};
use bevy_ecs::component::Component;
use bevy_ecs::message::{Message, MessageWriter};
use bevy_ecs::reflect::ReflectComponent;
use bevy_reflect::Reflect;
use bs_runtime::{NativeMessageRegistry, NativeTypeRegistry, compile_module};

/// A stand-in for a Bevy input message: a named struct with a leaf field, so it
/// bridges through reflection exactly like `MouseMotion { delta }` would (Vec2
/// is itself a struct; a scalar keeps the test dependency-free).
#[derive(Message, Reflect, Clone)]
struct Bump {
    amount: f32,
}

/// A component the script mutates so we can observe that the reader ran.
#[derive(Component, Reflect, Default)]
#[reflect(Component)]
struct Tally {
    total: f32,
}

const SRC: &str = r#"
// `Bump` is a native Bevy message (bound by the host), declared field-for-field.
#[message] struct Bump { amount: f32 }

#[component] struct Tally { total: f32 }

system accumulate(
    query q { t: &mut Tally },
    reader bump: Bump,
) {
    for m in bump {
        for e in q {
            e.t.total = e.t.total + m.amount;
        }
    }
}

plugin Game {
    register component Tally;
    register message Bump;
    schedule Update { system accumulate; }
}
"#;

#[test]
fn script_reader_consumes_native_bevy_message() {
    let compiled = compile_module(SRC).expect("compile");

    let mut app = App::new();
    app.add_plugins(bevy_app::TaskPoolPlugin::default());
    // The bridge drains `Messages<Bump>`, so the message type must be registered.
    app.add_message::<Bump>();

    let mut natives = NativeTypeRegistry::new();
    natives.bind::<Tally>("Tally");
    app.insert_resource(natives);

    let mut messages = NativeMessageRegistry::new();
    messages.bind_message::<Bump>("Bump");
    app.insert_resource(messages);

    // A native system that emits one Bump(amount=2.5) each frame.
    app.add_systems(Update, |mut w: MessageWriter<Bump>| {
        w.write(Bump { amount: 2.5 });
    });

    // Seed a Tally to accumulate into.
    app.world_mut().spawn(Tally::default());

    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Frame 1: native writer emits Bump; bridge (PreUpdate) drains it next frame.
    // Run enough frames that the script reader observes at least one bump.
    app.update();
    app.update();
    app.update();

    let mut q = app.world_mut().query::<&Tally>();
    let total = q.iter(app.world()).next().expect("tally").total;
    assert!(
        total >= 2.5,
        "script reader accumulated at least one native Bump, got {total}"
    );
}
