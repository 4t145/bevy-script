//! Flywheel: a script reads and writes a **native** Bevy component
//! (`bevy_transform::Transform`) through reflection — the first typed-component
//! interop. The script declares a `Transform` whose fields mirror the real one;
//! the host registers it as typed (backed by the real Rust `Transform`), so
//! copy-in/out flows through `ReflectFromPtr` onto the actual glam fields.

use std::collections::HashMap;

use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bevy_math::Vec3;
use bevy_transform::components::Transform;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_mutates_native_transform() {
    // The script's `Transform` mirrors glam's field layout. `bump` reads
    // translation and writes it back with y increased by x, proving the script
    // reads/writes the real native component through reflection.
    let src = "#[component] struct Transform {\n\
            translation: Vec3,\n\
            rotation: Quat,\n\
            scale: Vec3,\n\
        }\n\
        system bump(query q { t: &mut Transform }) {\n\
            for p in q {\n\
                let v = p.t.translation;\n\
                p.t.translation = Vec3 { x: v.x, y: v.y + v.x, z: v.z };\n\
            }\n\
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
    let mut registry = ComponentRegistry::new();
    let transform = type_def_id(&resolved, "Transform");
    // Bind the script's `Transform` to the real native component.
    registry
        .register_typed_component::<Transform>(&mut world, transform, &type_map, &resolved.def_map)
        .expect("register typed Transform");

    // Spawn a real Transform at translation (2, 5, 7).
    let e = world
        .spawn(Transform::from_translation(Vec3::new(2.0, 5.0, 7.0)))
        .id();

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

    // translation = (2, 5 + 2 = 7, 7) on the *real* Transform component.
    let t = world.entity(e).get::<Transform>().expect("transform");
    assert_eq!(
        t.translation,
        Vec3::new(2.0, 7.0, 7.0),
        "script mutated the native Transform's translation via reflect"
    );
}
