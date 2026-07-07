//! `SystemAccessSig → FilteredAccessSet` + scheduler conflict detection.

use bevy_ecs::prelude::*;
use bs_ast::parse;
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, are_compatible, build_access_set};
use bs_types::{SystemAccessSig, TypeChecker, TypeMap};

/// Compile a source module, returning (type_map, resolved).
fn compile(src: &str) -> (TypeMap, bs_resolve::ResolvedModule) {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map = TypeChecker::check_with_std(&module, &resolved).expect("type check");
    (type_map, resolved)
}

fn sig<'a>(tm: &'a TypeMap, r: &bs_resolve::ResolvedModule, name: &str) -> &'a SystemAccessSig {
    let PathResolution::Resolved(id) = r
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single(name, bs_ast::span::Span::zero()),
        )
        .unwrap();
    tm.system_sigs.get(&id).expect("sig")
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let PathResolution::Resolved(id) = r
        .def_map
        .resolve_path(
            Namespace::Type,
            &bs_ast::ident::Path::single(name, bs_ast::span::Span::zero()),
        )
        .unwrap();
    id
}

/// Build a registry mapping the script `Health`/`Dead` DefIds to a World's
/// dynamic component ids.
fn registry(tm: &TypeMap, r: &bs_resolve::ResolvedModule, world: &mut World) -> ComponentRegistry {
    let mut reg = ComponentRegistry::new();
    for name in ["Health", "Dead"] {
        reg.register_component(world, type_def_id(r, name), tm, &r.def_map)
            .unwrap_or_else(|e| panic!("register {name}: {e}"));
    }
    reg
}

#[test]
fn write_and_read_same_component_conflict() {
    let src = include_str!("fixtures/access_writer_reader.bs");
    let (tm, r) = compile(src);
    let mut world = World::new();
    let reg = registry(&tm, &r, &mut world);

    let a = build_access_set(sig(&tm, &r, "writer"), &reg).unwrap();
    let b = build_access_set(sig(&tm, &r, "reader"), &reg).unwrap();
    // &mut Health vs &Health on the same set of entities → conflict.
    assert!(
        !are_compatible(&a, &b),
        "write and read of Health must conflict"
    );
}

#[test]
fn disjoint_filters_are_compatible() {
    // Both write Health, but on disjoint entity sets (`Dead` vs `!Dead`),
    // so they can run in parallel.
    let src = include_str!("fixtures/access_disjoint_filters.bs");
    let (tm, r) = compile(src);
    let mut world = World::new();
    let reg = registry(&tm, &r, &mut world);

    let a = build_access_set(sig(&tm, &r, "living"), &reg).unwrap();
    let b = build_access_set(sig(&tm, &r, "corpses"), &reg).unwrap();
    assert!(
        are_compatible(&a, &b),
        "disjoint With/Without filters must be compatible"
    );
}

#[test]
fn two_readers_are_compatible() {
    let src = include_str!("fixtures/access_two_readers.bs");
    let (tm, r) = compile(src);
    let mut world = World::new();
    let reg = registry(&tm, &r, &mut world);

    let a = build_access_set(sig(&tm, &r, "r1"), &reg).unwrap();
    let b = build_access_set(sig(&tm, &r, "r2"), &reg).unwrap();
    assert!(are_compatible(&a, &b), "two readers must be compatible");
}
