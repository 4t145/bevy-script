//! A script spawns a native component setting only *some* fields; the rest take
//! their `Default` (like Rust's `..default()`). Requires the component to
//! register `ReflectDefault` — the runtime builds the default then overlays the
//! script's fields. This is what lets a script spawn real Bevy components (e.g.
//! `Sprite`) without listing every field.

use std::collections::HashMap;

use bevy_ecs::component::Component;
use bevy_ecs::reflect::ReflectComponent;
use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bevy_reflect::Reflect;
use bevy_reflect::std_traits::ReflectDefault;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

/// A native component with a non-trivial default and several fields.
#[derive(Component, Reflect)]
#[reflect(Component, Default)]
struct Settings {
    volume: f32,
    muted: bool,
    label: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 0.5,
            muted: true,
            label: 42,
        }
    }
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_spawns_with_partial_fields() {
    // The script spawns Settings setting only `volume`, with `..default()` for
    // the rest; `muted`/`label` must take their `Default` (true / 42).
    let src = "#[component] struct Settings { volume: f32, muted: bool, label: u32 }\n\
        system setup(cmds: Commands) {\n\
            cmds.spawn(Settings { volume: 0.9, ..default() });\n\
        }";

    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map: TypeMap = TypeChecker::check_with_std(&module, &resolved).expect("type check");

    let decl = module
        .items
        .iter()
        .find_map(|item| match &item.kind {
            bs_ast::item::ItemKind::System(d) if d.name.name == "setup" => Some(d),
            _ => None,
        })
        .expect("system");
    let PathResolution::Resolved(sys_id) = resolved
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("setup", decl.span),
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
    let settings = type_def_id(&resolved, "Settings");
    registry
        .register_typed_component::<Settings>(&mut world, settings, &type_map, &resolved.def_map)
        .expect("register typed Settings");

    let sig = type_map.system_sigs.get(&sys_id).expect("sig").clone();
    let system = ScriptSystem::new(
        "setup",
        vec![chunk],
        sig,
        registry,
        IntrinsicRegistry::with_builtins(),
        Vec::new(),
    );
    let mut schedule = Schedule::default();
    schedule.add_systems(system);
    schedule.run(&mut world);

    let s = world
        .query::<&Settings>()
        .iter(&world)
        .next()
        .expect("one Settings spawned");
    assert_eq!(s.volume, 0.9, "volume set by script");
    assert!(s.muted, "muted took its Default (true)");
    assert_eq!(s.label, 42, "label took its Default (42)");
}
