//! Probe: a tuple variant with multiple mixed-type fields (`Quad(f32,u32,i64,bool)`)
//! written into a host-backed enum component field.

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
fn tuple_variant_multiple_fields() {
    let src = "enum Packet { Empty, Quad(f32, u32, i64, bool) }\n\
        #[component] struct Wire { p: Packet }\n\
        system fill(query q { w: &mut Wire }) {\n\
            for e in q { e.w.p = Packet::Quad(1.5, 42, 100, true); }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "fill" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("fill", decl.span),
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
    let wire = type_def_id(&resolved, "Wire");
    registry
        .register_component(&mut world, wire, &type_map, &resolved.def_map)
        .expect("register Wire");
    let e = registry.spawn_with(&mut world, wire, &[]).expect("spawn");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "fill",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    assert_eq!(
        read.read_component_field(&world, e, wire, "p").unwrap(),
        LeafValue::U32(1),
        "variant = Quad"
    );
    let f0 = read
        .read_component_enum_payload(&world, e, wire, "p", 0)
        .unwrap();
    let f1 = read
        .read_component_enum_payload(&world, e, wire, "p", 1)
        .unwrap();
    let f2 = read
        .read_component_enum_payload(&world, e, wire, "p", 2)
        .unwrap();
    let f3 = read
        .read_component_enum_payload(&world, e, wire, "p", 3)
        .unwrap();
    assert_eq!(f0, LeafValue::F32(1.5), "field 0");
    assert_eq!(f1, LeafValue::U32(42), "field 1");
    assert_eq!(f2, LeafValue::I64(100), "field 2");
    assert_eq!(f3, LeafValue::Bool(true), "field 3");
}
