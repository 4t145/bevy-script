//! Flywheel: message passing between systems via `writer` / `reader` params
//! (Bevy's `MessageWriter` / `MessageReader`). A producer writes a `Damage`
//! message per source; a consumer reads them and subtracts from a Health.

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

fn compile_system(
    module: &bs_ast::item::Module,
    resolved: &bs_resolve::ResolvedModule,
    type_map: &TypeMap,
    name: &str,
) -> (bs_vm::Chunk, bs_types::SystemAccessSig) {
    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == name => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single(name, decl.span),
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
    (
        chunk,
        type_map.system_sigs.get(&sys_id).expect("sig").clone(),
    )
}

#[test]
fn message_send_and_read_across_systems() {
    let src = "#[component] struct Source { power: f32 }\n\
        #[component] struct Health { value: f32 }\n\
        #[message] struct Damage { amount: f32 }\n\
        system produce(\n\
            query q { s: &Source },\n\
            writer dmg: Damage,\n\
        ) {\n\
            for p in q {\n\
                dmg.write(Damage { amount: p.s.power });\n\
            }\n\
        }\n\
        system consume(\n\
            query h { hp: &mut Health },\n\
            reader dmg: Damage,\n\
        ) {\n\
            for m in dmg {\n\
                for e in h {\n\
                    e.hp.value = e.hp.value - m.amount;\n\
                }\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let (produce_chunk, produce_sig) = compile_system(&module, &resolved, &type_map, "produce");
    let (consume_chunk, consume_sig) = compile_system(&module, &resolved, &type_map, "consume");

    let mut world = World::new();
    let mut registry = ComponentRegistry::new();
    let source = type_def_id(&resolved, "Source");
    let health = type_def_id(&resolved, "Health");
    let damage = type_def_id(&resolved, "Damage");
    registry
        .register_component(&mut world, source, &type_map, &resolved.def_map)
        .unwrap();
    registry
        .register_component(&mut world, health, &type_map, &resolved.def_map)
        .unwrap();
    // A message type registers like a component/resource (dynamic buffer).
    registry
        .register_message(&mut world, damage, &type_map, &resolved.def_map)
        .unwrap();

    registry
        .spawn_with(&mut world, source, &[("power", LeafValue::F32(15.0))])
        .unwrap();
    let victim = registry
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(100.0))])
        .unwrap();

    let read = registry.clone();
    let produce = ScriptSystem::new(
        "produce",
        vec![produce_chunk],
        produce_sig,
        registry.clone(),
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let consume = ScriptSystem::new(
        "consume",
        vec![consume_chunk],
        consume_sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );

    let mut schedule = Schedule::default();
    // produce must run before consume so the message is available same-frame.
    use bevy_ecs::schedule::IntoScheduleConfigs;
    schedule.add_systems((produce, consume).chain());
    schedule.run(&mut world);

    // victim took 15 damage from the one message.
    let hp = read
        .read_component_field(&world, victim, health, "value")
        .expect("read health");
    assert_eq!(hp, LeafValue::F32(85.0), "consumer applied the message");
}

/// A message can be a **tuple struct** (`Damage(f32)`), not only a named struct.
/// Proves the message buffer stores any reflect shape (regression for the fix
/// that stopped assuming messages are `DynamicStruct`).
#[test]
fn tuple_struct_message_round_trips() {
    let src = "#[component] struct Source { power: f32 }\n\
        #[component] struct Health { value: f32 }\n\
        #[message] struct Damage(f32);\n\
        system produce(\n\
            query q { s: &Source },\n\
            writer dmg: Damage,\n\
        ) {\n\
            for p in q {\n\
                dmg.write(Damage(p.s.power));\n\
            }\n\
        }\n\
        system consume(\n\
            query h { hp: &mut Health },\n\
            reader dmg: Damage,\n\
        ) {\n\
            for m in dmg {\n\
                for e in h {\n\
                    e.hp.value = e.hp.value - m.0;\n\
                }\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let (produce_chunk, produce_sig) = compile_system(&module, &resolved, &type_map, "produce");
    let (consume_chunk, consume_sig) = compile_system(&module, &resolved, &type_map, "consume");

    let mut world = World::new();
    let mut registry = ComponentRegistry::new();
    let source = type_def_id(&resolved, "Source");
    let health = type_def_id(&resolved, "Health");
    let damage = type_def_id(&resolved, "Damage");
    registry
        .register_component(&mut world, source, &type_map, &resolved.def_map)
        .unwrap();
    registry
        .register_component(&mut world, health, &type_map, &resolved.def_map)
        .unwrap();
    registry
        .register_message(&mut world, damage, &type_map, &resolved.def_map)
        .unwrap();

    registry
        .spawn_with(&mut world, source, &[("power", LeafValue::F32(15.0))])
        .unwrap();
    let victim = registry
        .spawn_with(&mut world, health, &[("value", LeafValue::F32(100.0))])
        .unwrap();

    let read = registry.clone();
    let produce = ScriptSystem::new(
        "produce",
        vec![produce_chunk],
        produce_sig,
        registry.clone(),
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let consume = ScriptSystem::new(
        "consume",
        vec![consume_chunk],
        consume_sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );

    let mut schedule = Schedule::default();
    use bevy_ecs::schedule::IntoScheduleConfigs;
    schedule.add_systems((produce, consume).chain());
    schedule.run(&mut world);

    let hp = read
        .read_component_field(&world, victim, health, "value")
        .expect("read health");
    assert_eq!(
        hp,
        LeafValue::F32(85.0),
        "consumer applied the tuple-struct message's field 0"
    );
}
