//! A script sets a native component's enum field to a **named-field variant**
//! (`Mode::Tiled { stretch: f32, count: u32 }`) — variant payload carried by
//! named fields, not a tuple. Mirrors `SpriteImageMode::Tiled { .. }`. The host
//! must build a reflect `DynamicVariant::Struct` (named), not a tuple.

use std::collections::HashMap;

use bevy_ecs::component::Component;
use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bevy_reflect::Reflect;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

/// A native enum with a named-field variant.
#[derive(Reflect, Default, PartialEq, Debug)]
enum Mode {
    #[default]
    Auto,
    Tiled {
        stretch: f32,
        count: u32,
    },
}

#[derive(Component, Reflect, Default)]
struct Style {
    mode: Mode,
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_sets_named_field_variant() {
    // The script's `Mode` mirrors the native enum (variant order + field names
    // must match). Set `style.mode = Mode::Tiled { stretch: 2.0, count: 3 }`.
    let src = "enum Mode { Auto, Tiled { stretch: f32, count: u32 } }\n\
        #[component] struct Style { mode: Mode }\n\
        system set(query q { s: &mut Style }) {\n\
            for p in q {\n\
                p.s.mode = Mode::Tiled { stretch: 2.0, count: 3 };\n\
            }\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "set" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("set", decl.span),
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
    let style = type_def_id(&resolved, "Style");
    registry
        .register_typed_component::<Style>(&mut world, style, &type_map, &resolved.def_map)
        .expect("register typed Style");
    let e = world.spawn(Style { mode: Mode::Auto }).id();

    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "set",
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
        world.entity(e).get::<Style>().unwrap().mode,
        Mode::Tiled {
            stretch: 2.0,
            count: 3
        },
        "script set the named-field variant"
    );
}
