//! End-to-end: register a compiled `ScriptSystem` in a Bevy `Schedule` and let
//! the scheduler drive it against a real `World` — with a **script-defined**
//! component (no Rust type).

use std::collections::HashMap;

use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, LeafValue, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_system_runs_via_schedule() {
    let src = include_str!("fixtures/decay.bs");

    // ---- Compile ----
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "decay" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("decay", decl.span),
        )
        .unwrap();
    let body = MirBuilder::build_system(decl, &type_map, &resolved.def_map);
    let chunk = compile_body(
        &body,
        &HashMap::new(),
        Some(&resolved.def_map),
        Some(&type_map),
        &HashMap::new(),
        &HashMap::new(),
    );

    // ---- World + registry: register the script component (no Rust type) ----
    let mut world = World::new();
    let mut registry = ComponentRegistry::new();
    let health = type_def_id(&resolved, "Health");
    registry
        .register_component(&mut world, health, &type_map, &resolved.def_map)
        .expect("register Health");

    let e1 = registry
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(10.0))])
        .expect("spawn e1");
    let e2 = registry
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(5.0))])
        .expect("spawn e2");

    // ---- Wrap as a ScriptSystem and schedule it ----
    // Clone the registry so we can read results back after the system takes
    // ownership of its copy (both share the same World ComponentIds).
    let read_registry = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "decay",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );

    let mut schedule = Schedule::default();
    schedule.add_systems(system);

    // Run the schedule twice — the scheduler drives the script system each time.
    schedule.run(&mut world);
    schedule.run(&mut world);

    let v1 = read_registry
        .read_component_field(&world, e1, health, "value")
        .expect("read e1");
    let v2 = read_registry
        .read_component_field(&world, e2, health, "value")
        .expect("read e2");
    assert_eq!(v1, LeafValue::F32(8.0));
    assert_eq!(v2, LeafValue::F32(3.0));
}
