//! Flywheel: an `Entity`-typed component field. Entity is a reflect-only leaf
//! (8 bytes, not a `ValType`), so it stresses the leaf layout/codegen paths that
//! the numeric leaves don't. The system copies the row's own entity id into a
//! `target` field.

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
fn entity_component_field_roundtrips() {
    // Each Link stores a `target` entity; the system copies the row's own
    // entity into it (`p.link.target = p.entity`).
    let src = "#[component] struct Link { target: Entity }\n\
        system aim(query q { link: &mut Link, entity: Entity }) {\n\
            for p in q {\n\
                p.link.target = p.entity;\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "aim" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("aim", decl.span),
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
    let link = type_def_id(&resolved, "Link");
    registry
        .register_component(&mut world, link, &type_map, &resolved.def_map)
        .expect("register Link");
    let e = registry.spawn_with(&mut world, link, &[]).expect("spawn");

    let read = registry.clone();
    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "aim",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // target should now equal the entity itself.
    let target = read
        .read_component_field(&world, e, link, "target")
        .expect("read target");
    assert_eq!(target, LeafValue::Entity(e), "target = own entity");
}
