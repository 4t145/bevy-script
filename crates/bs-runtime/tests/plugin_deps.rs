//! `use plugin X;` dependency ordering: a plugin that depends on another is
//! reordered so the dependency's registrations are in place first, regardless
//! of declaration order.

use bevy_app::App;
use bs_runtime::{ComponentRegistry, LeafValue, compile_module};

// `Game` is declared FIRST but depends on `Core`, which registers + inits the
// `Config` resource and the `Health` component. If ordering were ignored,
// adding `Game` first would find neither registered.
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
    use plugin Core;
    schedule Startup { system setup; }
    schedule Update { system decay; }
}

plugin Core {
    register component Health;
    register resource Config;
    init resource Config;
}
"#;

#[test]
fn use_plugin_orders_dependency_first() {
    let compiled = compile_module(SRC).expect("compile");
    assert_eq!(compiled.plugins.len(), 2, "two plugins");
    // `Core` must be ordered before `Game` (it's a dependency), even though
    // `Game` is declared first.
    assert_eq!(
        compiled.plugins[0].plugin_name(),
        "Core",
        "dependency ordered first"
    );
    assert_eq!(compiled.plugins[1].plugin_name(), "Game");

    let config = compiled.type_def_id("Config").expect("Config def");
    let health = compiled.type_def_id("Health").expect("Health def");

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
        .insert_resource_with(app.world_mut(), config, &[("falloff", LeafValue::F32(5.0))])
        .expect("set falloff");

    // Startup spawns Health{100}; two Updates decay by 5: 100 - 10 = 90.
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
    assert_eq!(v, LeafValue::F32(90.0), "100 - 5*2 frames");
}
