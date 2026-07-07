//! End-to-end runner test: compile a self-seeding script, drive it on a real
//! headless `App`, and assert the World changed as the script dictates.

use bevy_app::App;
use bs_runtime::{ComponentRegistry, LeafValue, compile_module, compile_path};

const SRC: &str = r#"
#[component] struct Health { value: f32 }
#[resource] struct Config { falloff: f32 }

system setup(cmds: Commands) {
    cmds.spawn(Health { value: 100.0 });
}

system decay(
    resource cfg: Config,
    query q { hp: &mut Health },
) {
    for p in q {
        p.hp.value = p.hp.value - cfg.falloff;
    }
}

plugin Game {
    register component Health;
    register resource Config;
    init resource Config;
    schedule Startup { system setup; }
    schedule Update { system decay; }
}
"#;

#[test]
fn runner_drives_script_end_to_end() {
    let compiled = compile_module(SRC).expect("compile");
    assert_eq!(compiled.plugins.len(), 1, "one plugin resolved");
    let config = compiled.type_def_id("Config").expect("Config def");
    let health = compiled.type_def_id("Health").expect("Health def");

    let mut app = App::new();
    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }

    // Grab the registry the plugin exposed, and set a real falloff (the plugin
    // only zero-inits Config).
    let registry = app
        .world()
        .get_resource::<ComponentRegistry>()
        .expect("registry")
        .clone();
    registry
        .insert_resource_with(app.world_mut(), config, &[("falloff", LeafValue::F32(3.0))])
        .expect("set falloff");

    // Startup spawns Health{100}; three Updates decay by 3 each: 100 - 9 = 91.
    app.update();
    app.update();
    app.update();

    let entity = app
        .world_mut()
        .query::<bevy_ecs::entity::Entity>()
        .iter(app.world())
        .find(|&e| {
            registry
                .read_component_field(app.world(), e, health, "value")
                .is_ok()
        })
        .expect("spawned Health entity exists");
    let v = registry
        .read_component_field(app.world(), entity, health, "value")
        .expect("read Health.value");
    assert_eq!(v, LeafValue::F32(91.0), "100 - 3*3 frames");
}

#[test]
fn runner_loads_multi_file_from_disk() {
    // The real example: `main.bs` declares `mod physics;`, resolved from the
    // same directory. Proves the file-system loader walks `mod` declarations.
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/game/main.bs");
    let compiled = compile_path(std::path::Path::new(root)).expect("compile from disk");
    assert_eq!(compiled.plugins.len(), 1, "Game plugin resolved");
    let config = compiled.type_def_id("physics::Config").expect("Config def");
    let health = compiled.type_def_id("physics::Health").expect("Health def");

    let mut app = App::new();
    for plugin in compiled.plugins {
        app.add_plugins(plugin);
    }
    let registry = app
        .world()
        .get_resource::<ComponentRegistry>()
        .expect("registry")
        .clone();
    registry
        .insert_resource_with(
            app.world_mut(),
            config,
            &[("falloff", LeafValue::F32(10.0))],
        )
        .expect("set falloff");

    // Startup spawns Health{100}; two Updates decay by 10 each: 100 - 20 = 80.
    app.update();
    app.update();

    let entity = app
        .world_mut()
        .query::<bevy_ecs::entity::Entity>()
        .iter(app.world())
        .find(|&e| {
            registry
                .read_component_field(app.world(), e, health, "value")
                .is_ok()
        })
        .expect("spawned Health entity exists");
    let v = registry
        .read_component_field(app.world(), entity, health, "value")
        .expect("read Health.value");
    assert_eq!(
        v,
        LeafValue::F32(80.0),
        "100 - 10*2 frames, loaded from disk"
    );
}
