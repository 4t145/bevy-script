//! Confirm `usize`/`isize` leaf fields on a native component round-trip through
//! reflection (used by e.g. `TextureAtlas::index: usize`, `Camera::order: isize`).
//! No new machinery — `LeafType::Usize`/`Isize` + reflect downcast already
//! handle it; this pins it end to end.

use std::collections::HashMap;

use bevy_ecs::component::Component;
use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bevy_reflect::Reflect;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

#[derive(Component, Reflect, Default)]
struct Indexed {
    index: usize,
    order: isize,
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_reads_writes_usize_isize() {
    let src = "#[component] struct Indexed { index: usize, order: isize }\n\
        system bump(query q { i: &mut Indexed }) {\n\
            for p in q {\n\
                p.i.index = p.i.index + 5;\n\
                p.i.order = p.i.order - 3;\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "bump" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("bump", decl.span),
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
    let indexed = type_def_id(&resolved, "Indexed");
    registry
        .register_typed_component::<Indexed>(&mut world, indexed, &type_map, &resolved.def_map)
        .expect("register typed Indexed");
    let e = world
        .spawn(Indexed {
            index: 10,
            order: 0,
        })
        .id();

    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "bump",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    let c = world.entity(e).get::<Indexed>().unwrap();
    assert_eq!(c.index, 15, "usize field: 10 + 5");
    assert_eq!(c.order, -3, "isize field: 0 - 3");
}
