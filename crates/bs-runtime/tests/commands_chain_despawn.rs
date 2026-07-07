//! Flywheel: `cmds.spawn(A).insert(B)` chaining + `cmds.entity(e).despawn()`
//! (Bevy's `EntityCommands`). One system spawns an entity with two components;
//! another despawns a marked entity.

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
fn spawn_chain_and_despawn() {
    let src = "#[component] struct Health { value: f32 }\n\
        #[component] struct Armor { amount: f32 }\n\
        #[component] struct Doomed { n: u32 }\n\
        system make(\n\
            query q { d: &Doomed, entity: Entity },\n\
            cmds: Commands,\n\
        ) {\n\
            for p in q {\n\
                cmds.spawn(Health { value: 50.0 }).insert(Armor { amount: 5.0 });\n\
                cmds.entity(p.entity).despawn();\n\
            }\n\
        }\n\
        system make2(\n\
            query q { d: &Doomed, entity: Entity },\n\
            cmds: Commands,\n\
        ) {\n\
            for p in q {\n\
                cmds.entity(p.entity).despawn();\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let (chunk, sig) = compile_system(&module, &resolved, &type_map, "make");

    let mut world = World::new();
    let mut registry = ComponentRegistry::new();
    let health = type_def_id(&resolved, "Health");
    let armor = type_def_id(&resolved, "Armor");
    let doomed = type_def_id(&resolved, "Doomed");
    for d in [health, armor, doomed] {
        registry
            .register_component(&mut world, d, &type_map, &resolved.def_map)
            .unwrap();
    }

    // One doomed entity to despawn.
    let victim = registry
        .spawn_with(&mut world, doomed, &[("n", LeafValue::U32(1))])
        .unwrap();

    let read = registry.clone();
    let system = ScriptSystem::new(
        "make",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // The doomed entity should be gone (cmds.entity(p.entity).despawn()).
    assert!(
        world.get_entity(victim).is_err(),
        "victim despawned via cmds.entity(e).despawn()"
    );

    // A new entity with both Health AND Armor was spawned via the chain
    // cmds.spawn(Health{..}).insert(Armor{..}).
    let health_cid = read.component_id_of(health).unwrap();
    let armor_cid = read.component_id_of(armor).unwrap();
    let with_both = world
        .query::<bevy_ecs::entity::Entity>()
        .iter(&world)
        .filter(|&e| {
            let er = world.entity(e);
            er.contains_id(health_cid) && er.contains_id(armor_cid)
        })
        .count();
    assert_eq!(
        with_both, 1,
        "chained spawn+insert created one entity with both"
    );
}
