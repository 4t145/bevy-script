//! "Everything from the script" proof: the script is the *sole* source of
//! declarations, data, and logic. The host only supplies the Bevy skeleton it
//! structurally must — build an `App`, add the compiled `ScriptPlugin`, tick —
//! and reads one field back to assert. No `insert_resource_with`, no host-side
//! seeding, no `NativeTypeRegistry` binding: the script declares its own
//! component/resource, seeds its own starting data in `Startup`, and evolves it
//! in `Update`.

use bevy_app::App;
use bs_runtime::{ComponentRegistry, LeafValue, compile_module};

const SRC: &str = r#"
#[component] struct Score { value: i32 }
#[resource] struct Rules { step: i32 }

// Startup seeds *everything*: the resource's real value and the spawned entity.
system setup(cmds: Commands, resource mut rules: Rules) {
    rules.step = 7;
    cmds.spawn(Score { value: 0 });
}

// Update reads the script-seeded rule and evolves the script-spawned entity.
system tick(
    resource rules: Rules,
    query q { s: &mut Score },
) {
    for p in q {
        p.s.value = p.s.value + rules.step;
    }
}

plugin Game {
    register component Score;
    register resource Rules;
    init resource Rules;
    schedule Startup { system setup; }
    schedule Update { system tick; }
}
"#;

#[test]
fn script_is_the_sole_source_of_truth() {
    let compiled = compile_module(SRC).expect("compile");
    assert_eq!(compiled.plugins.len(), 1, "one plugin resolved");
    let score = compiled.type_def_id("Score").expect("Score def");

    let mut app = App::new();
    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Startup seeds step=7 and spawns Score{0}; three Updates add 7 each: 21.
    app.update();
    app.update();
    app.update();

    let registry = app
        .world()
        .get_resource::<ComponentRegistry>()
        .expect("registry")
        .clone();
    let entity = app
        .world_mut()
        .query::<bevy_ecs::entity::Entity>()
        .iter(app.world())
        .find(|&e| {
            registry
                .read_component_field(app.world(), e, score, "value")
                .is_ok()
        })
        .expect("script-spawned Score entity exists");
    let v = registry
        .read_component_field(app.world(), entity, score, "value")
        .expect("read Score.value");
    assert_eq!(v, LeafValue::I32(21), "0 + 7*3 frames, all script-driven");
}
