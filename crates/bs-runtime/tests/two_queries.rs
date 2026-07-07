//! Flywheel: a system with **two** query params. Exercises multi-query systems,
//! which the compiler's `query_idx` handling must distinguish (each `for` loop
//! must iterate its own query, not always query 0).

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
fn system_with_two_queries_iterates_each() {
    let src = include_str!("fixtures/two_queries.bs");

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "regen" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("regen", decl.span),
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

    let mut world = World::new();
    let mut registry = ComponentRegistry::new();
    let health = type_def_id(&resolved, "Health");
    let mana = type_def_id(&resolved, "Mana");
    registry
        .register_component(&mut world, health, &type_map, &resolved.def_map)
        .expect("register Health");
    registry
        .register_component(&mut world, mana, &type_map, &resolved.def_map)
        .expect("register Mana");

    // Two entities: one with Health only, one with Mana only.
    let hp_entity = registry
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(100.0))])
        .expect("spawn hp");
    let mp_entity = registry
        .spawn_with(&mut world, mana, &[("value", LeafValue::F32(50.0))])
        .expect("spawn mp");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "regen",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );

    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // hp_q adds 1.0 to Health; mp_q adds 10.0 to Mana. Each loop must hit its
    // own query — if both loops iterated query 0, Mana would stay 50.0.
    let hp = read
        .read_component_field(&world, hp_entity, health, "value")
        .expect("read Health");
    let mp = read
        .read_component_field(&world, mp_entity, mana, "value")
        .expect("read Mana");
    assert_eq!(hp, LeafValue::F32(101.0), "Health regen");
    assert_eq!(mp, LeafValue::F32(60.0), "Mana regen");
}
