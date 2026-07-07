//! Flywheel: a component with a **nested struct field**, accessed leaf-by-leaf
//! (`p.t.translation.x = ...`). This value lives entirely in reflect (World
//! stores a `DynamicStruct` with a nested `DynamicStruct`); the script reaches
//! its leaves via HostRef projection — no linear memory involved. Exercises
//! nested dynamic-component layout (registration + nested `DynamicStruct` build)
//! and nested host projection round-trip.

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
fn nested_struct_field_leaf_access() {
    let src = "#[component] struct Transform { pos: Vec2, scale: f32 }\n\
        struct Vec2 { x: f32, y: f32 }\n\
        system move_it(query q { t: &mut Transform }) {\n\
            for p in q {\n\
                p.t.pos.x = 3.0;\n\
                p.t.pos.y = p.t.pos.y + 1.0;\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "move_it" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("move_it", decl.span),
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
        "move_it",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // pos.x set to 3.0; pos.y advanced 0.0 → 1.0. Read via nested struct field.
    let x = read
        .read_component_struct_leaf(&world, e, transform, "pos", "x")
        .expect("read pos.x");
    let y = read
        .read_component_struct_leaf(&world, e, transform, "pos", "y")
        .expect("read pos.y");
    assert_eq!(x, LeafValue::F32(3.0), "pos.x");
    assert_eq!(y, LeafValue::F32(1.0), "pos.y");
}
