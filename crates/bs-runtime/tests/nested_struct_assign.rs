//! Flywheel: assigning a whole struct value into a nested struct component
//! field (`p.t.pos = Vec2 { x: 7.0, y: 8.0 }`). The RHS is built in the VM's
//! linear memory, so writing it into the reflect-backed component requires the
//! host to read the linear-memory struct (direction B).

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
fn assign_whole_struct_into_field() {
    let src = "#[component] struct Transform { pos: Vec2, scale: f32 }\n\
        struct Vec2 { x: f32, y: f32 }\n\
        system place(query q { t: &mut Transform }) {\n\
            for p in q {\n\
                p.t.pos = Vec2 { x: 7.0, y: 8.0 };\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "place" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("place", decl.span),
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
    let transform = type_def_id(&resolved, "Transform");
    registry
        .register_component(&mut world, transform, &type_map, &resolved.def_map)
        .expect("register Transform");
    let e = registry
        .spawn_with(&mut world, transform, &[])
        .expect("spawn");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "place",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    let x = read
        .read_component_struct_leaf(&world, e, transform, "pos", "x")
        .expect("read pos.x");
    let y = read
        .read_component_struct_leaf(&world, e, transform, "pos", "y")
        .expect("read pos.y");
    assert_eq!(x, LeafValue::F32(7.0), "pos.x from whole-struct assign");
    assert_eq!(y, LeafValue::F32(8.0), "pos.y from whole-struct assign");
}
