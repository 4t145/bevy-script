//! Flywheel guard: two `&mut` queries touching the same component in one system
//! is a conflicting access. Per Bevy, such a system is rejected — its access set
//! must NOT be self-compatible. We assert the built access set flags the
//! conflict (mirroring what Bevy's scheduler would panic on).

use bevy_ecs::prelude::*;
use bs_ast::parse;
use bs_resolve::{DefId, Namespace, PathResolution, Resolver};
use bs_runtime::{ComponentRegistry, are_compatible, build_access_set};
use bs_types::{ParamAccessKind, SystemAccessSig, TypeChecker, TypeMap};

fn compile(src: &str) -> (TypeMap, bs_resolve::ResolvedModule) {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve_with_std(&module).expect("resolve");
    let type_map = TypeChecker::check_with_std(&module, &resolved).expect("type check");
    (type_map, resolved)
}

fn type_def_id(r: &bs_resolve::ResolvedModule, name: &str) -> DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    let PathResolution::Resolved(id) = r.def_map.resolve_path(Namespace::Type, &p).unwrap();
    id
}

/// Build a `FilteredAccessSet` per query param, then check the params are
/// mutually compatible. Two `&mut Health` queries must conflict.
#[test]
fn two_mut_queries_same_component_conflict() {
    let src = "#[component] struct Health { value: f32 }\n\
        #[component] struct Target { who: Entity }\n\
        system bad(\n\
            query a { hp: &mut Health, tgt: &Target },\n\
            query b { hp: &mut Health },\n\
        ) {\n\
            for x in a {\n\
                if let Some(y) = b.get_mut(x.tgt.who) {\n\
                    y.hp.value = x.hp.value;\n\
                }\n\
            }\n\
        }";
    let (tm, r) = compile(src);
    let mut world = World::new();
    let mut reg = ComponentRegistry::new();
    for name in ["Health", "Target"] {
        reg.register_component(&mut world, type_def_id(&r, name), &tm, &r.def_map)
            .unwrap();
    }

    let PathResolution::Resolved(id) = r
        .def_map
        .resolve_path(
            Namespace::Value,
            &bs_ast::ident::Path::single("bad", bs_ast::span::Span::zero()),
        )
        .unwrap();
    let sig: &SystemAccessSig = tm.system_sigs.get(&id).expect("sig");

    // Build a separate access set per query param and check pairwise
    // compatibility — two `&mut Health` queries must be incompatible, the same
    // signal Bevy uses to reject conflicting access within a system.
    let query_sets: Vec<_> = sig
        .params
        .iter()
        .filter_map(|p| match &p.kind {
            ParamAccessKind::Query(q) => {
                let single = SystemAccessSig {
                    params: vec![bs_types::ParamAccess {
                        binding: p.binding.clone(),
                        slot: p.slot,
                        kind: ParamAccessKind::Query(q.clone()),
                    }],
                };
                Some(build_access_set(&single, &reg).unwrap())
            }
            _ => None,
        })
        .collect();

    assert_eq!(query_sets.len(), 2, "two query params");
    assert!(
        !are_compatible(&query_sets[0], &query_sets[1]),
        "two &mut Health queries in one system must conflict (per Bevy)"
    );
}
