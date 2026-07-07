//! Flywheel: an enum variant whose payload is a **struct** (`Hit(Vec2)`),
//! assigned into a host-backed enum component field. The struct payload is built
//! in linear memory, so writing it requires the host to read that memory
//! (direction B) while building the enum's tuple payload.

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
fn enum_variant_with_struct_payload() {
    let src = "struct Vec2 { x: f32, y: f32 }\n\
        enum Event { Idle, Hit(Vec2) }\n\
        #[component] struct Actor { ev: Event }\n\
        system fire(query q { a: &mut Actor }) {\n\
            for p in q {\n\
                p.a.ev = Event::Hit(Vec2 { x: 4.0, y: 6.0 });\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "fire" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("fire", decl.span),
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
    let actor = type_def_id(&resolved, "Actor");
    registry
        .register_component(&mut world, actor, &type_map, &resolved.def_map)
        .expect("register Actor");
    let e = registry.spawn_with(&mut world, actor, &[]).expect("spawn");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "fire",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // ev switched to Hit (variant index 1).
    let ev = read
        .read_component_field(&world, e, actor, "ev")
        .expect("read ev");
    assert_eq!(ev, LeafValue::U32(1), "ev = Hit");

    // The struct payload's leaves (Vec2 { x: 4.0, y: 6.0 }) must survive. The
    // payload slot 0 is the Vec2 struct; read its leaves via a nested path from
    // the enum payload.
    let x = read
        .read_component_enum_payload_path(&world, e, actor, "ev", 0, "x")
        .expect("read payload.x");
    let y = read
        .read_component_enum_payload_path(&world, e, actor, "ev", 0, "y")
        .expect("read payload.y");
    assert_eq!(x, LeafValue::F32(4.0), "Vec2.x survives");
    assert_eq!(y, LeafValue::F32(6.0), "Vec2.y survives");
}
