//! Flywheel: `cmds.spawn(Component { .. })` — deferred entity creation via
//! Commands (Bevy's `Commands::spawn`). The spawn is recorded during the run
//! and applied in `apply_deferred` after the system body finishes.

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
fn commands_spawn_creates_entity() {
    // A `spawner` marker drives one spawn per matching entity. The system spawns
    // a new entity carrying a `Spawned { tag }` component via Commands.
    let src = "#[component] struct Spawner { count: u32 }\n\
        #[component] struct Spawned { tag: u32 }\n\
        system make(\n\
            query q { s: &Spawner },\n\
            cmds: Commands,\n\
        ) {\n\
            for p in q {\n\
                cmds.spawn(Spawned { tag: 99 });\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "make" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("make", decl.span),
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
    let spawner = type_def_id(&resolved, "Spawner");
    let spawned = type_def_id(&resolved, "Spawned");
    registry
        .register_component(&mut world, spawner, &type_map, &resolved.def_map)
        .expect("register Spawner");
    registry
        .register_component(&mut world, spawned, &type_map, &resolved.def_map)
        .expect("register Spawned");

    // One entity matches the query → one spawn.
    registry
        .spawn_with(&mut world, spawner, &[("count", LeafValue::U32(1))])
        .expect("spawn spawner");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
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

    // A new entity with `Spawned { tag: 99 }` should now exist.
    let spawned_cid = read.component_id_of(spawned).expect("spawned cid");
    let count = world
        .query::<bevy_ecs::entity::Entity>()
        .iter(&world)
        .filter(|&e| world.entity(e).contains_id(spawned_cid))
        .count();
    assert_eq!(count, 1, "one entity spawned with Spawned component");
}
