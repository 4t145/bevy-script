//! Flywheel: an enum-typed component field, read + matched + written back via a
//! script system. Exercises dynamic components whose fields aren't plain leaves
//! (a `State` enum), plus the `match` / enum-variant write path end to end.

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
fn enum_component_field_advances_state() {
    let src = include_str!("fixtures/enum_state.bs");

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "advance" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("advance", decl.span),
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
    let unit = type_def_id(&resolved, "Unit");
    registry
        .register_component(&mut world, unit, &type_map, &resolved.def_map)
        .expect("register Unit");

    // An Idle unit should advance to Running after one tick.
    let e = registry
        .spawn_with(&mut world, unit, &[("hp", LeafValue::F32(10.0))])
        .expect("spawn unit");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "advance",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );

    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // Idle → Running is variant index 0 → 1.
    let state = read
        .read_component_field(&world, e, unit, "state")
        .expect("read state");
    assert_eq!(state, LeafValue::U32(1), "Idle advanced to Running");
}
