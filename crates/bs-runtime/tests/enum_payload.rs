//! Flywheel: switching a host-backed enum field to a **payload-carrying**
//! variant (`p.a.dmg = Damage::Flat(25.0)`). Exercises writing a tuple-variant
//! (and later struct-variant) payload through reflect, not just a unit variant.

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

/// Compile a named system from the shared fixture and run it on one `Attack`
/// entity, returning `(registry, world, attack_def_id, entity)` for assertions.
fn run_system(system_name: &str) -> (ComponentRegistry, World, DefId, bevy_ecs::entity::Entity) {
    let src = include_str!("fixtures/enum_payload.bs");
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == system_name => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single(system_name, decl.span),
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
    let attack = type_def_id(&resolved, "Attack");
    registry
        .register_component(&mut world, attack, &type_map, &resolved.def_map)
        .expect("register Attack");

    let e = registry
        .spawn_with(&mut world, attack, &[])
        .expect("spawn attack");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        system_name,
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );

    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    (read, world, attack, e)
}

#[test]
fn enum_switched_to_tuple_variant() {
    let (read, world, attack, e) = run_system("charge");

    // Damage::Flat is variant index 1.
    let dmg = read
        .read_component_field(&world, e, attack, "dmg")
        .expect("read dmg");
    assert_eq!(dmg, LeafValue::U32(1), "dmg switched to Flat");

    // Its payload (the 25.0) must survive.
    let payload = read
        .read_component_enum_payload(&world, e, attack, "dmg", 0)
        .expect("read dmg payload");
    assert_eq!(payload, LeafValue::F32(25.0), "Flat payload survives");
}

#[test]
fn enum_switched_to_struct_variant() {
    let (read, world, attack, e) = run_system("charge_scaled");

    // Damage::Scaled is variant index 2.
    let dmg = read
        .read_component_field(&world, e, attack, "dmg")
        .expect("read dmg");
    assert_eq!(dmg, LeafValue::U32(2), "dmg switched to Scaled");

    // Both named payload fields (base=5.0, mult=3.0) must survive, read by
    // their declaration order as tuple slots.
    let base = read
        .read_component_enum_payload(&world, e, attack, "dmg", 0)
        .expect("read base");
    let mult = read
        .read_component_enum_payload(&world, e, attack, "dmg", 1)
        .expect("read mult");
    assert_eq!(base, LeafValue::F32(5.0), "Scaled.base survives");
    assert_eq!(mult, LeafValue::F32(3.0), "Scaled.mult survives");
}
