//! Flywheel: two-level nested struct assigned whole (`p.o.mid = Mid { inner:
//! Inner { v }, tag }`). Proves the host's memory→reflect deserialization
//! recurses through more than one level.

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
fn two_level_nested_struct_assign() {
    let src = "#[component] struct Outer { mid: Mid }\n\
        struct Mid { inner: Inner, tag: u32 }\n\
        struct Inner { v: f32 }\n\
        system build(query q { o: &mut Outer }) {\n\
            for p in q {\n\
                p.o.mid = Mid { inner: Inner { v: 9.5 }, tag: 7 };\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "build" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("build", decl.span),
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
    let outer = type_def_id(&resolved, "Outer");
    registry
        .register_component(&mut world, outer, &type_map, &resolved.def_map)
        .expect("register Outer");
    let e = registry.spawn_with(&mut world, outer, &[]).expect("spawn");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "build",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // Both the two-level-deep leaf `mid.inner.v` and the mid-level `mid.tag`
    // must round-trip — proving recursion through more than one nesting level.
    let v = read
        .read_component_path(&world, e, outer, "mid.inner.v")
        .expect("read mid.inner.v");
    let tag = read
        .read_component_path(&world, e, outer, "mid.tag")
        .expect("read mid.tag");
    assert_eq!(v, LeafValue::F32(9.5), "mid.inner.v round-trips (2 levels)");
    assert_eq!(tag, LeafValue::U32(7), "mid.tag round-trips");
}
