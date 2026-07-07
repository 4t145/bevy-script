//! Tests for the builtins system.

use bs_resolve::{Builtins, DefKind, Namespace, Resolver, StructKind, VariantShape};

#[test]
fn core_prelude_registers_option_some_none() {
    let builtins = Builtins::new();
    let mut def_map = bs_resolve::DefMap::default();
    builtins.inject(&mut def_map);

    // Option is in type namespace.
    assert!(def_map.lookup(Namespace::Type, "Option").is_some());

    // Some is a tuple variant constructor in value namespace.
    let some_id = def_map
        .lookup(Namespace::Value, "Some")
        .expect("Some should be in value namespace");
    let some_def = def_map.get(some_id).expect("Some def should exist");
    assert!(matches!(
        some_def.kind,
        DefKind::Ctor {
            of: bs_resolve::CtorOf::Variant,
            kind: bs_resolve::CtorKind::Fn,
            ..
        }
    ));

    // None is a unit variant constructor in value namespace.
    let none_id = def_map
        .lookup(Namespace::Value, "None")
        .expect("None should be in value namespace");
    let none_def = def_map.get(none_id).expect("None def should exist");
    assert!(matches!(
        none_def.kind,
        DefKind::Ctor {
            of: bs_resolve::CtorOf::Variant,
            kind: bs_resolve::CtorKind::Const,
            ..
        }
    ));
}

#[test]
fn custom_builtins_can_add_types() {
    let mut builtins = Builtins::new();
    builtins.add_type("Entity", DefKind::Struct(StructKind::Value));
    builtins.add_type("Commands", DefKind::Struct(StructKind::Value));

    let mut def_map = bs_resolve::DefMap::default();
    builtins.inject(&mut def_map);

    assert!(def_map.lookup(Namespace::Type, "Entity").is_some());
    assert!(def_map.lookup(Namespace::Type, "Commands").is_some());
}

#[test]
fn custom_builtins_can_add_enum() {
    let mut builtins = Builtins::new();
    builtins.add_enum("Result", |_enum_id, add| {
        add.add("Ok", VariantShape::Tuple);
        add.add("Err", VariantShape::Tuple);
    });

    let mut def_map = bs_resolve::DefMap::default();
    builtins.inject(&mut def_map);

    assert!(def_map.lookup(Namespace::Type, "Result").is_some());
    assert!(def_map.lookup(Namespace::Value, "Ok").is_some());
    assert!(def_map.lookup(Namespace::Value, "Err").is_some());
}

#[test]
fn resolver_uses_core_prelude_by_default() {
    // The resolver's default constructor injects Option/Some/None.
    let src = r#"
        fn foo(x: i32) -> f32 {
            match x {
                Some(d) => d,
                None => 0.0,
            }
        }
    "#;
    // Note: this won't parse because `x: i32` doesn't produce Option,
    // but the resolver should at least find Some/None in the def_map.
    let module = bs_ast::parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    // Should not report unresolved Some/None.
    if let Err(ref errs) = result {
        let has_some_none_error = errs.iter().any(|e| {
            matches!(
                &e.error,
                bs_resolve::ResolveError::Unresolved { name, .. }
                    if name == "Some" || name == "None"
            )
        });
        assert!(
            !has_some_none_error,
            "Some/None should be resolved via core prelude"
        );
    }
}

#[test]
fn resolver_with_custom_builtins() {
    let mut builtins = Builtins::new();
    builtins.add_type("Entity", DefKind::Struct(StructKind::Value));

    let src = r#"
        fn foo() -> Entity {
            let x: Entity = Entity::default();
            x
        }
    "#;
    let module = bs_ast::parse(src).expect("parse");
    let mut resolver = Resolver::with_builtins(builtins);
    resolver.collect_defs(&module);
    // Entity should be findable in the type namespace.
    assert!(
        resolver
            .def_map()
            .lookup(Namespace::Type, "Entity")
            .is_some()
    );
}
