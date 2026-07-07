//! A script writes an `Option<T>` field of a native component through
//! reflection: `Option` reflects as an enum (`None`/`Some(T)`), so setting
//! `c.size = Some(Vec2 { .. })` must build a real `Some(Vec2)` onto the actual
//! Rust field. Foundation for `Sprite`'s `Option<Vec2>` / `Option<Rect>` fields.

use std::collections::HashMap;

use bevy_ecs::component::Component;
use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bevy_math::Vec2;
use bevy_reflect::Reflect;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

/// A native component with an optional Vec2 field (like `Sprite::custom_size`).
#[derive(Component, Reflect, Default)]
struct Sized2d {
    size: Option<Vec2>,
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_sets_option_field() {
    // `?Vec2` is the script's `Option<Vec2>`. Set it to `Some(Vec2{3,4})` — the
    // payload-carrying variant, which is the new capability (host `Option` enum
    // field with a nested-struct payload).
    let src = "#[component] struct Sized2d { size: ?Vec2 }\n\
        system resize(query q { s: &mut Sized2d }) {\n\
            for p in q {\n\
                p.s.size = Some(Vec2 { x: 3.0, y: 4.0 });\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "resize" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("resize", decl.span),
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
    let sized = type_def_id(&resolved, "Sized2d");
    registry
        .register_typed_component::<Sized2d>(&mut world, sized, &type_map, &resolved.def_map)
        .expect("register typed Sized2d");
    let e = world.spawn(Sized2d { size: None }).id();

    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "resize",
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
        world.entity(e).get::<Sized2d>().unwrap().size,
        Some(Vec2::new(3.0, 4.0)),
        "script set the Option<Vec2> field to Some(3,4)"
    );
}
