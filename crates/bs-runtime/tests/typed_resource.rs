//! A script reads and writes a **native** Bevy resource through reflection: the
//! host binds the script name to a real Rust `Resource`, and the script's
//! `resource` param reads/writes the actual value (copy-in/out via
//! `ReflectFromPtr`), like typed components but on the resource side.

use std::collections::HashMap;

use bevy_ecs::resource::Resource;
use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bevy_reflect::Reflect;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

/// A native resource the script will mutate.
#[derive(Resource, Reflect, Default)]
struct Gravity {
    value: f32,
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_mutates_native_resource() {
    let src = "#[resource] struct Gravity { value: f32 }\n\
        system bump(resource mut g: Gravity) {\n\
            g.value = g.value + 5.0;\n\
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
    world.insert_resource(Gravity { value: 10.0 });
    let mut registry = ComponentRegistry::new();
    let gravity = type_def_id(&resolved, "Gravity");
    registry
        .register_typed_resource::<Gravity>(&mut world, gravity)
        .expect("register typed Gravity");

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

    // 10 + 5 = 15 on the real Gravity resource.
    assert_eq!(world.resource::<Gravity>().value, 15.0);
}
