//! Multi-file compilation: a root module declares `mod physics;`, the component
//! and system live in the sub-module, and the root plugin schedules the
//! sub-module system by path. Proves `compile_loaded` resolves and compiles
//! items across the module tree, not just the root.

use std::collections::HashMap;

use bevy_app::App;
use bs_runtime::{ComponentRegistry, LeafValue, compile_loaded};

const ROOT: &str = r#"
mod physics;

plugin Game {
    register component physics::Health;
    register resource physics::Config;
    init resource physics::Config;
    schedule Startup { system physics::setup; }
    schedule Update { system physics::decay; }
}
"#;

const PHYSICS: &str = r#"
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
"#;

#[test]
fn compiles_and_runs_across_modules() {
    let mut sources = HashMap::new();
    sources.insert("physics".to_string(), PHYSICS.to_string());
    let loaded = bs_resolve::load_from_sources(ROOT, &sources).expect("load tree");

    let compiled = compile_loaded(&loaded).expect("compile");
    assert_eq!(compiled.plugins.len(), 1, "one plugin resolved");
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
        .insert_resource_with(app.world_mut(), config, &[("falloff", LeafValue::F32(4.0))])
        .expect("set falloff");

    // Startup spawns Health{100}; two Updates decay by 4 each: 100 - 8 = 92.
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
    assert_eq!(v, LeafValue::F32(92.0), "100 - 4*2 frames, across modules");
}
