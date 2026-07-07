//! Flywheel: three-level struct nesting via the prelude matrix types
//! (`Mat3 { x_axis: Vec3 { x, y, z }, .. }`), exercised end-to-end against a
//! **native** component carrying a real `glam::Mat3`. Proves the matrix types
//! declared in `std/math.bs` round-trip through reflection (component → Mat3 →
//! Vec3 → f32) and interop with the actual glam type.

use std::collections::HashMap;

use bevy_ecs::component::Component;
use bevy_ecs::schedule::Schedule;
use bevy_ecs::world::World;
use bevy_math::{Mat3, Vec3};
use bevy_reflect::Reflect;
use bs_ast::parse;
use bs_mir::{MirBuilder, compile_body};
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, ScriptSystem};
use bs_types::{TypeChecker, TypeMap};
use bs_vm::IntrinsicRegistry;

/// A native component holding a real glam matrix.
#[derive(Component, Reflect)]
struct Basis {
    mat: Mat3,
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

#[test]
fn script_writes_native_mat3() {
    // The script's `Basis` mirrors the native one: a `Mat3` field. `set` reads
    // the current x_axis.x and rebuilds the whole matrix, bumping y_axis.y by
    // it — a three-level write (Basis → Mat3 → Vec3 → f32) onto the real glam
    // matrix.
    let src = "#[component] struct Basis { mat: Mat3 }\n\
        system set(query q { b: &mut Basis }) {\n\
            for p in q {\n\
                let m = p.b.mat;\n\
                p.b.mat = Mat3 {\n\
                    x_axis: m.x_axis,\n\
                    y_axis: Vec3 { x: m.y_axis.x, y: m.y_axis.y + m.x_axis.x, z: m.y_axis.z },\n\
                    z_axis: m.z_axis,\n\
                };\n\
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
    let basis = type_def_id(&resolved, "Basis");
    registry
        .register_typed_component::<Basis>(&mut world, basis, &type_map, &resolved.def_map)
        .expect("register typed Basis");

    // x_axis = (2,0,0); y_axis = (0,5,0); z_axis = (0,0,9).
    let e = world
        .spawn(Basis {
            mat: Mat3::from_cols(
                Vec3::new(2.0, 0.0, 0.0),
                Vec3::new(0.0, 5.0, 0.0),
                Vec3::new(0.0, 0.0, 9.0),
            ),
        })
        .id();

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

    // y_axis.y = 5 + x_axis.x(2) = 7; everything else unchanged.
    let m = world.entity(e).get::<Basis>().expect("basis").mat;
    assert_eq!(m.x_axis, Vec3::new(2.0, 0.0, 0.0), "x_axis unchanged");
    assert_eq!(
        m.y_axis,
        Vec3::new(0.0, 7.0, 0.0),
        "y_axis.y bumped by x_axis.x"
    );
    assert_eq!(m.z_axis, Vec3::new(0.0, 0.0, 9.0), "z_axis unchanged");
}
