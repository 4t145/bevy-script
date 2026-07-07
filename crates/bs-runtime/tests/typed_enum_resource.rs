//! A script constructs a real Bevy `Color` enum value (`Color::Srgba(Srgba{..})`,
//! from the std prelude) and writes it into a native resource field — exercising
//! typed enum-payload construction (variant + nested struct) across the reflect
//! boundary, the piece needed for `ClearColor`-style background control.

use std::collections::HashMap;

use bevy_color::Color;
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

/// A native resource holding a Bevy `Color` (stand-in for `ClearColor`).
#[derive(Resource, Reflect, Default)]
struct Background {
    color: Color,
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_builds_native_color_enum() {
    // The script mirrors Bevy's `Color`/`Srgba` shape (variant + field names
    // must match for the reflect apply to resolve). It sets the background to a
    // reddish sRGB color.
    // `Color`/`Srgba` come from the std prelude (std/color.bs), mirroring
    // `bevy_color`. No re-declaration needed.
    let src = "\
        #[resource] struct Background { color: Color }\n\
        system paint(resource mut bg: Background) {\n\
            bg.color = Color::Srgba(Srgba { red: 0.8, green: 0.2, blue: 0.1, alpha: 1.0 });\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "paint" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("paint", decl.span),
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
    world.insert_resource(Background {
        color: Color::WHITE,
    });
    let mut registry = ComponentRegistry::new();
    let bg = type_def_id(&resolved, "Background");
    registry
        .register_typed_resource::<Background>(&mut world, bg)
        .expect("register typed Background");

    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "paint",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    // The resource now holds Color::Srgba(0.8, 0.2, 0.1, 1.0).
    let Color::Srgba(s) = world.resource::<Background>().color else {
        panic!(
            "expected Srgba variant, got {:?}",
            world.resource::<Background>().color
        );
    };
    assert_eq!(s.red, 0.8, "red channel");
    assert_eq!(s.green, 0.2, "green channel");
    assert_eq!(s.blue, 0.1, "blue channel");
}
