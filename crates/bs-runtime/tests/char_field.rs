//! Flywheel: a `char` component field (a reflect-only leaf like `Entity`),
//! plus mixed-width neighbours, to confirm the leaf paths generalize.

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
fn char_component_field_roundtrips() {
    // Glyph holds a `char` and a `count`; the system sets the char and bumps
    // the count, exercising char (4-byte reflect leaf) alongside u8.
    let src = "#[component] struct Glyph { ch: char, count: u8 }\n\
        system stamp(query q { g: &mut Glyph }) {\n\
            for p in q {\n\
                p.g.ch = 'Z';\n\
                p.g.count = p.g.count + 1;\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "stamp" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("stamp", decl.span),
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
    let glyph = type_def_id(&resolved, "Glyph");
    registry
        .register_component(&mut world, glyph, &type_map, &resolved.def_map)
        .expect("register Glyph");
    let e = registry.spawn_with(&mut world, glyph, &[]).expect("spawn");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "stamp",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    let ch = read
        .read_component_field(&world, e, glyph, "ch")
        .expect("read ch");
    let count = read
        .read_component_field(&world, e, glyph, "count")
        .expect("read count");
    assert_eq!(ch, LeafValue::Char('Z'), "char field set");
    assert_eq!(count, LeafValue::U8(1), "u8 field bumped");
}
