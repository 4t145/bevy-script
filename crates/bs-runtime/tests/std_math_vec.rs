//! Flywheel: the prelude math types (`Vec3` from `std/math.bs`) are usable
//! exactly like Rust — no user declaration. A system constructs a `Vec3`
//! literal, reads/writes its fields, and stores it into a component field.
//! Proves the std-declared math structs flow through the ordinary
//! dynamic-struct machinery.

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
fn prelude_vec3_construct_and_store() {
    // `Vec3` is never declared in source — it comes from the std prelude.
    // Seed pos = {1, 2, 3}; the system builds a fresh Vec3 with y bumped by
    // pos.x and stores it back, proving literal construction, field reads,
    // and whole-struct store all work on the prelude type.
    let src = "#[component] struct Transform { pos: Vec3 }\n\
        system bump(query q { t: &mut Transform }) {\n\
            for p in q {\n\
                let v = p.t.pos;\n\
                p.t.pos = Vec3 { x: v.x, y: v.y + v.x, z: v.z };\n\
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
    let transform = type_def_id(&resolved, "Transform");
    registry
        .register_component(&mut world, transform, &type_map, &resolved.def_map)
        .expect("register Transform");
    let e = registry
        .spawn_with(&mut world, transform, &[])
        .expect("spawn");
    for (field, val) in [("x", 1.0), ("y", 2.0), ("z", 3.0)] {
        registry
            .set_component_struct_leaf(&mut world, e, transform, "pos", field, LeafValue::F32(val))
            .expect("seed");
    }

    let read = registry.clone();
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

    // pos = { x: 1, y: 2 + 1 = 3, z: 3 }.
    for (field, expected) in [("x", 1.0), ("y", 3.0), ("z", 3.0)] {
        let got = read
            .read_component_struct_leaf(&world, e, transform, "pos", field)
            .expect("read pos field");
        assert_eq!(got, LeafValue::F32(expected), "pos.{field}");
    }
}
