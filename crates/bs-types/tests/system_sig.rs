//! Tests for system access-signature extraction + system body type checking.

use bs_ast::parse;
use bs_resolve::{Namespace, PathResolution, Resolver};
use bs_types::{ParamAccessKind, SystemAccessSig, TypeChecker, TypeMap};

fn check(src: &str) -> (TypeMap, bs_resolve::ResolvedModule) {
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let type_map = TypeChecker::check(&module, &resolved).expect("type check");
    (type_map, resolved)
}

/// Resolve a value-namespace name to its DefId.
fn def_id(resolved: &bs_resolve::ResolvedModule, name: &str) -> bs_resolve::DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    match resolved
        .def_map
        .resolve_path(Namespace::Value, &p)
        .expect("resolved")
    {
        PathResolution::Resolved(id) => id,
    }
}

fn type_id(resolved: &bs_resolve::ResolvedModule, name: &str) -> bs_resolve::DefId {
    let p = bs_ast::ident::Path::single(name, bs_ast::span::Span::zero());
    match resolved
        .def_map
        .resolve_path(Namespace::Type, &p)
        .expect("resolved")
    {
        PathResolution::Resolved(id) => id,
    }
}

fn sig<'a>(
    tm: &'a TypeMap,
    resolved: &bs_resolve::ResolvedModule,
    name: &str,
) -> &'a SystemAccessSig {
    tm.system_sigs
        .get(&def_id(resolved, name))
        .expect("system sig recorded")
}

#[test]
fn query_reads_writes_and_filter() {
    let src = r#"
        #[component] struct Health { value: f32 }
        #[component] struct Position { x: f32 }
        #[component] struct Dead;
        #[component] struct Invulnerable;

        system tick(
            query combatants {
                hp: &mut Health,
                pos: &Position,
                entity: Entity,
            } where !Dead & Invulnerable,
        ) {
        }
    "#;
    let (tm, r) = check(src);
    let s = sig(&tm, &r, "tick");
    assert_eq!(s.params.len(), 1);
    assert_eq!(s.params[0].slot, 0);
    assert_eq!(s.params[0].binding, "combatants");

    let ParamAccessKind::Query(q) = &s.params[0].kind else {
        panic!("expected query, got {:?}", s.params[0].kind);
    };
    // Fields are in declaration order: hp (write), pos (read), entity.
    assert_eq!(q.fields.len(), 3);
    assert_eq!(q.fields[0].binding, "hp");
    assert!(q.fields[0].mutable);
    assert_eq!(q.fields[0].component, type_id(&r, "Health"));
    assert_eq!(q.fields[1].binding, "pos");
    assert!(!q.fields[1].mutable);
    assert_eq!(q.fields[1].component, type_id(&r, "Position"));
    assert!(q.fields[2].is_entity);
    // View helpers.
    let writes: Vec<_> = q.writes().collect();
    assert_eq!(writes, vec![("hp", type_id(&r, "Health"))]);
    let reads: Vec<_> = q.reads().collect();
    assert_eq!(reads, vec![("pos", type_id(&r, "Position"))]);
    assert_eq!(q.entity_binding(), Some("entity"));
    // !Dead → without; Invulnerable → with
    assert_eq!(q.without, vec![type_id(&r, "Dead")]);
    assert_eq!(q.with, vec![type_id(&r, "Invulnerable")]);
}

#[test]
fn resource_mutability_and_slots() {
    let src = r#"
        #[resource] struct Config { falloff: f32 }
        #[resource] struct Stats { kills: u32 }

        system run(
            resource cfg: Config,
            resource mut stats: Stats,
            cmds: Commands,
        ) {
        }
    "#;
    let (tm, r) = check(src);
    let s = sig(&tm, &r, "run");
    assert_eq!(s.params.len(), 3);

    // Slots are declaration order.
    assert_eq!(s.params[0].slot, 0);
    assert_eq!(s.params[1].slot, 1);
    assert_eq!(s.params[2].slot, 2);

    match &s.params[0].kind {
        ParamAccessKind::Resource { ty, mutable } => {
            assert_eq!(*ty, type_id(&r, "Config"));
            assert!(!mutable);
        }
        other => panic!("expected Res, got {other:?}"),
    }
    match &s.params[1].kind {
        ParamAccessKind::Resource { ty, mutable } => {
            assert_eq!(*ty, type_id(&r, "Stats"));
            assert!(mutable);
        }
        other => panic!("expected ResMut, got {other:?}"),
    }
    // `cmds: Commands` has no dedicated keyword → Generic.
    assert!(matches!(s.params[2].kind, ParamAccessKind::Generic { .. }));
}

#[test]
fn optional_query_field() {
    let src = r#"
        #[component] struct Health { value: f32 }
        #[component] struct Buff { amount: f32 }

        system tick(
            query q {
                hp: &mut Health,
                buff: ?Buff,
            },
        ) {
        }
    "#;
    let (tm, r) = check(src);
    let s = sig(&tm, &r, "tick");
    let ParamAccessKind::Query(q) = &s.params[0].kind else {
        panic!("expected query");
    };
    let buff = q.fields.iter().find(|f| f.binding == "buff").unwrap();
    assert!(buff.optional);
}

#[test]
fn query_row_field_access_type_checks() {
    // `for p in q { p.hp.value ... }` — p is a structured row; p.hp is
    // &mut Health, and .value resolves to f32.
    let src = r#"
        #[component] struct Health { value: f32 }
        #[component] struct Position { x: f32 }

        system tick(
            query q {
                hp: &mut Health,
                pos: &Position,
                entity: Entity,
            },
        ) {
            for p in q {
                let v: f32 = p.hp.value;
                let x: f32 = p.pos.x;
            }
        }
    "#;
    // Body checks without error → row fields resolved correctly.
    let (tm, r) = check(src);
    assert!(tm.system_sigs.contains_key(&def_id(&r, "tick")));
}

#[test]
fn query_row_unknown_field_errors() {
    let src = r#"
        #[component] struct Health { value: f32 }

        system tick(
            query q {
                hp: &mut Health,
            },
        ) {
            for p in q {
                let v: f32 = p.nonexistent;
            }
        }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    let result = TypeChecker::check(&module, &resolved);
    assert!(result.is_err(), "unknown row field must be a type error");
}

#[test]
fn system_body_type_checks() {
    // Body references a resource binding; must type-check without error.
    let src = r#"
        #[resource] struct Config { falloff: f32 }

        system run(
            resource cfg: Config,
        ) {
            let x: f32 = cfg.falloff;
        }
    "#;
    // If body checking failed, `check` would return Err and this panics.
    let (tm, r) = check(src);
    assert!(tm.system_sigs.contains_key(&def_id(&r, "run")));
}
