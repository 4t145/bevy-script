//! Flywheel: reading a host-backed nested struct field **out as a whole value**
//! into a script local (`let v = p.t.pos; ... p.t.pos.x = v.y;`). The reverse of
//! direction B: the host must serialize a reflect `DynamicStruct` into the VM's
//! linear memory so the script can hold and read it.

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
fn read_nested_struct_into_local() {
    // Seed pos = {2, 5}. Read the whole struct into a local `v`, then write
    // v.y back into pos.x and v.x into pos.y (a swap through the local),
    // proving the whole struct round-trips out into linear memory.
    let src = "#[component] struct Transform { pos: Vec2 }\n\
        struct Vec2 { x: f32, y: f32 }\n\
        system swap(query q { t: &mut Transform }) {\n\
            for p in q {\n\
                let v = p.t.pos;\n\
                p.t.pos.x = v.y;\n\
                p.t.pos.y = v.x;\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "swap" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("swap", decl.span),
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
    let vec2 = type_def_id(&resolved, "Vec2");
    // Spawn with pos = {2, 5}.
    let e = registry
        .spawn_with(&mut world, transform, &[])
        .expect("spawn");
    // Seed pos.x=2, pos.y=5 via a nested-struct insert helper.
    registry
        .set_component_struct_leaf(&mut world, e, transform, "pos", "x", LeafValue::F32(2.0))
        .expect("seed x");
    registry
        .set_component_struct_leaf(&mut world, e, transform, "pos", "y", LeafValue::F32(5.0))
        .expect("seed y");
    let _ = vec2;

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "swap",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // After swap: pos.x = old y = 5, pos.y = old x = 2.
    let x = read
        .read_component_struct_leaf(&world, e, transform, "pos", "x")
        .expect("read pos.x");
    let y = read
        .read_component_struct_leaf(&world, e, transform, "pos", "y")
        .expect("read pos.y");
    assert_eq!(x, LeafValue::F32(5.0), "pos.x = old pos.y");
    assert_eq!(y, LeafValue::F32(2.0), "pos.y = old pos.x");
}
