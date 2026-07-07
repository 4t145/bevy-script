//! End-to-end: a script `plugin { ... }` block compiled into a `ScriptPlugin`,
//! added to a real Bevy `App`, and driven by `app.update()`.

use std::collections::HashMap;

use bevy_app::App;
use bevy_ecs::world::World;
use bs_ast::item::ItemKind;
use bs_ast::parse;
use bs_ast::schedule::PluginDecl;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, LeafValue, ScriptPlugin, SystemArtifact};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

/// Compile every `system` in a module into a `SystemArtifact`.
fn compile_systems(
    module: &bs_ast::item::Module,
    resolved: &bs_resolve::ResolvedModule,
    type_map: &TypeMap,
) -> Vec<SystemArtifact> {
    let mut artifacts = Vec::new();
    for item in &module.items {
        let ItemKind::System(decl) = &item.kind else {
            continue;
        };
        let PathResolution::Resolved(sys_id) = resolved
            .def_map
            .resolve_path(
                Namespace::Value,
                &bs_ast::ident::Path::single(&decl.name.name, decl.span),
            )
            .unwrap();
        let body = MirBuilder::build_system(decl, type_map, &resolved.def_map);
        let chunk = compile_body(
            &body,
            &HashMap::new(),
            Some(&resolved.def_map),
            Some(type_map),
            &HashMap::new(),
            &HashMap::new(),
        );
        let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
        artifacts.push(SystemArtifact {
            name: decl.name.name.clone(),
            chunks: vec![chunk],
            sig,
            import_keys: Vec::new(),
        });
    }
    artifacts
}

#[test]
fn script_plugin_drives_app() {
    let src = include_str!("fixtures/combat_plugin.bs");

    // ---- Compile ----
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let artifacts = compile_systems(&module, &resolved, &type_map);
    let decl: &PluginDecl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            ItemKind::Plugin(d) if d.name.name == "Combat" => Some(d),
            _ => None,
        })
        .expect("plugin");

    let plugin = ScriptPlugin::resolve(
        decl,
        artifacts,
        type_map.clone(),
        resolved.def_map.clone(),
        IntrinsicRegistry::with_builtins(),
    )
    .expect("resolve plugin");

    // ---- Build the App ----
    let mut app = App::new();
    app.add_plugins(plugin);
    // Plugin build runs immediately; grab the registry it registered.
    let registry = app
        .world()
        .get_resource::<ComponentRegistry>()
        .expect("plugin exposed its registry")
        .clone();

    let health = type_def_id(&resolved, "Health");
    let config = type_def_id(&resolved, "Config");

    // The plugin `init resource Config` inserted a zero-initialized Config;
    // set its falloff to a real value for the test.
    registry
        .insert_resource_with(app.world_mut(), config, &[("falloff", LeafValue::F32(2.0))])
        .expect("set Config");

    let e = registry
        .spawn_with(app.world_mut(), health, &[("value", LeafValue::F32(10.0))])
        .expect("spawn entity");

    // ---- Drive the app: Update runs `decay` each frame ----
    app.update();
    app.update();
    app.update();

    let world: &World = app.world();
    let v = registry
        .read_component_field(world, e, health, "value")
        .expect("read Health.value");
    assert_eq!(v, LeafValue::F32(4.0), "10 - 2*3 frames");
}
