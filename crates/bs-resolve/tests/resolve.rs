//! Integration tests for name resolution.

use bs_ast::parse;
use bs_resolve::{Resolution, Resolver};

// Fixtures live with the AST parse tests (`bs-ast/tests/fixtures/`); shared here.
const FLAGSHIP: &str = include_str!("../../bs-ast/tests/fixtures/flagship.bs");
const STRESS: &str = include_str!("../../bs-ast/tests/fixtures/stress.bs");
const MULTI_APP: &str = include_str!("../../bs-ast/tests/fixtures/multi_app.bs");

#[test]
fn flagship_resolves_without_errors() {
    let module = parse(FLAGSHIP).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    // Should have resolved a meaningful number of name references.
    assert!(
        resolved.resolutions.len() > 50,
        "expected many resolutions, got {}",
        resolved.resolutions.len()
    );
}

#[test]
fn stress_resolves_without_errors() {
    let module = parse(STRESS).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    assert!(!resolved.resolutions.is_empty());
}

#[test]
fn multi_app_resolves_without_errors() {
    let module = parse(MULTI_APP).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    assert!(!resolved.resolutions.is_empty());
}

#[test]
fn collects_type_definitions() {
    let src = r#"
        #[component] struct Health { max: f32, value: f32 }
        #[component] struct Dead;
        #[component] struct Position(f32, f32);
        enum Faction { Player, Enemy, Neutral }
        #[resource] struct GameConfig { difficulty: f32 }
        #[message] struct DamageEvent { target: Entity, amount: f32 }
        struct Point { x: f32, y: f32 }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");

    // Check that type namespace has the expected definitions.
    let type_defs: Vec<_> = resolved
        .def_map
        .iter()
        .filter(|d| {
            matches!(
                d.kind,
                bs_resolve::DefKind::Struct(..) | bs_resolve::DefKind::Enum
            )
        })
        .map(|d| d.name.as_str())
        .collect();
    assert!(type_defs.contains(&"Health"));
    assert!(type_defs.contains(&"Dead"));
    assert!(type_defs.contains(&"Position"));
    assert!(type_defs.contains(&"Faction"));
    assert!(type_defs.contains(&"GameConfig"));
    assert!(type_defs.contains(&"DamageEvent"));
    assert!(type_defs.contains(&"Point"));
}

#[test]
fn synthesizes_constructors() {
    let src = r#"
        #[component] struct Dead;
        #[component] struct Position(f32, f32);
        #[component] struct Named { x: f32 }
        enum Faction { Player, Enemy }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");

    // `Dead` (unit) should have a Const ctor in value namespace.
    assert!(
        resolved
            .def_map
            .lookup(bs_resolve::Namespace::Value, "Dead")
            .is_some()
    );

    // `Position` (tuple) should have a Fn ctor in value namespace.
    assert!(
        resolved
            .def_map
            .lookup(bs_resolve::Namespace::Value, "Position")
            .is_some()
    );

    // `Named` (struct) should NOT have a ctor in value namespace.
    assert!(
        resolved
            .def_map
            .lookup(bs_resolve::Namespace::Value, "Named")
            .is_none()
    );

    // `Player` (unit variant) should have a Const ctor in value namespace.
    assert!(
        resolved
            .def_map
            .lookup(bs_resolve::Namespace::Value, "Player")
            .is_some()
    );
}

#[test]
fn resolves_function_calls() {
    let src = r#"
        fn helper(x: f32) -> f32 { x }
        fn main() { let y = helper(42.0); }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    // The call to `helper` should be resolved.
    let helper_calls = resolved
        .resolutions
        .values()
        .filter(|r| matches!(r, Resolution::Def(id) if resolved.def_map.get(*id).is_some_and(|d| d.name == "helper")))
        .count();
    assert_eq!(helper_calls, 1, "expected one call to `helper`");
}

#[test]
fn resolves_let_bindings() {
    let src = r#"
        fn main() {
            let x = 42;
            let y = x + 1;
        }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    // `x` reference on line 3 should resolve to a Local.
    let local_resolutions = resolved
        .resolutions
        .values()
        .filter(|r| matches!(r, Resolution::Local(_)))
        .count();
    assert!(
        local_resolutions >= 1,
        "expected at least one local resolution, got {local_resolutions}"
    );
}

#[test]
fn resolves_enum_variants_in_patterns() {
    let src = r#"
        enum Faction { Player, Enemy, Neutral }
        fn classify(f: Faction) -> f32 {
            match f {
                Player => 1.0,
                Enemy => 2.0,
                Neutral => 3.0,
            }
        }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    // The three variant patterns should resolve to constructors.
    let variant_resolutions = resolved
        .resolutions
        .values()
        .filter(|r| {
            matches!(r, Resolution::Def(id) if {
                let def = resolved.def_map.get(*id);
                matches!(def.map(|d| &d.kind), Some(bs_resolve::DefKind::Ctor { .. }))
            })
        })
        .count();
    assert_eq!(
        variant_resolutions, 3,
        "expected 3 variant pattern resolutions"
    );
}

#[test]
fn resolves_tuple_struct_constructor_pattern() {
    let src = r#"
        #[component] struct Position(f32, f32);
        fn extract(p: Position) -> f32 {
            match p {
                Position(x, y) => x + y,
            }
        }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    // The constructor pattern `Position(x, y)` should resolve the `Position`
    // part to the tuple constructor.
    let ctor_resolutions = resolved
        .resolutions
        .values()
        .filter(|r| {
            matches!(r, Resolution::Def(id) if {
                let def = resolved.def_map.get(*id);
                matches!(def.map(|d| &d.kind), Some(bs_resolve::DefKind::Ctor { .. }))
            })
        })
        .count();
    assert_eq!(
        ctor_resolutions, 1,
        "expected 1 constructor resolution (Position pattern)"
    );
}

#[test]
fn reports_unresolved_name() {
    let src = r#"
        fn main() {
            let x = undefined_name + 1;
        }
    "#;
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err());
    let errors = result.unwrap_err();
    assert!(
        errors.iter().any(|e| matches!(
            &e.error,
            bs_resolve::ResolveError::Unresolved { name, .. } if name == "undefined_name"
        )),
        "expected unresolved error for `undefined_name`, got: {errors:?}"
    );
}

#[test]
fn bare_binding_pattern_introduces_local() {
    let src = r#"
        fn main() {
            match 42 {
                x => x,
            }
        }
    "#;
    let module = parse(src).expect("parse");
    let resolved = Resolver::resolve(&module).expect("resolve");
    // `x` in the match arm pattern is a binding (not a variant).
    // The `x` in the arm body should resolve to a Local.
    let local_count = resolved
        .resolutions
        .values()
        .filter(|r| matches!(r, Resolution::Local(_)))
        .count();
    assert!(
        local_count >= 1,
        "expected at least one local (the `x` reference in arm body), got {local_count}"
    );
}

// ===== TypeSpec validation tests (#9) =====

#[test]
fn undefined_param_type_reported() {
    let src = "fn foo(p: NonExistent) {}";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err(), "should fail on undefined type");
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(&e.error, bs_resolve::ResolveError::Unresolved { name, .. } if name == "NonExistent")),
        "should report Unresolved for NonExistent"
    );
}

#[test]
fn undefined_return_type_reported() {
    let src = "fn foo() -> BogusType { 0 }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err(), "should fail on undefined return type");
}

#[test]
fn undefined_struct_field_type_reported() {
    let src = "struct Foo { x: Missing }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err(), "should fail on undefined field type");
}

#[test]
fn undefined_generic_arg_reported() {
    let src = "fn foo(p: Vec[Unknown]) {}";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err(), "should fail on undefined generic arg");
    let errors = result.unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(&e.error, bs_resolve::ResolveError::Unresolved { name, .. } if name == "Unknown")),
        "should report Unresolved for Unknown generic arg"
    );
}

#[test]
fn valid_types_no_errors() {
    let src = r#"
        struct Point { x: f32, y: f32 }
        fn distance(p: Point) -> f32 {
            p.x
        }
    "#;
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_ok(), "valid types should resolve without errors");
}

#[test]
fn valid_generic_type_no_errors() {
    let src = r#"
        fn main(p: Vec[f32]) -> f32 {
            0.0
        }
    "#;
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_ok(), "Vec[f32] should resolve without errors");
}

#[test]
fn option_sugar_type_validated() {
    let src = "fn foo() -> ?f32 { None }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_ok(), "?f32 should resolve without errors");
}

#[test]
fn option_sugar_undefined_inner_reported() {
    let src = "fn foo() -> ?Missing { None }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err(), "?Missing should fail");
}

#[test]
fn impl_target_type_validated() {
    let src = r#"
        impl NonExistent {
            fn foo() {}
        }
    "#;
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err(), "impl on non-existent type should fail");
}

#[test]
fn impl_method_param_type_validated() {
    let src = r#"
        struct Foo { }
        impl Foo {
            fn bar(x: Missing) {}
        }
    "#;
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_err(),
        "impl method with undefined param type should fail"
    );
}

#[test]
fn self_type_not_reported_as_undefined() {
    let src = r#"
        struct Foo { }
        impl Foo {
            fn new() -> Self {
                Foo { }
            }
        }
    "#;
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "Self in impl should not be reported as undefined"
    );
}

#[test]
fn tuple_type_validated() {
    let src = "fn foo(p: (f32, Missing)) {}";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_err(), "tuple with Missing type should fail");
}

#[test]
fn enum_variant_data_type_validated() {
    let src = r#"
        enum E {
            Variant(Missing),
        }
    "#;
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_err(),
        "enum variant with Missing type should fail"
    );
}

// ===== Generic type parameter tests =====

#[test]
fn generic_impl_type_param_not_reported() {
    // `S` in `impl[S] Vec[S]` is a type param — should not be reported
    // as an unresolved type.
    let src = "impl[S] Vec[S] { fn push(&mut self, value: S); }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "generic impl type params should not be reported as unresolved"
    );
}

#[test]
fn generic_impl_target_resolves() {
    // `Vec` in `impl[S] Vec[S]` must resolve — `Vec` is a builtin type.
    let src = "impl[S] Vec[S] { fn push(&mut self, value: S); }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(result.is_ok(), "Vec target should resolve: {:?}", result);
}

#[test]
fn generic_struct_type_param_not_reported() {
    let src = "struct Container[T] { value: T }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "generic struct type param should not be reported"
    );
}

#[test]
fn generic_enum_type_params_not_reported() {
    let src = "enum Result[T, E] { Ok(T), Err(E) }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "generic enum type params should not be reported"
    );
}

#[test]
fn generic_fn_type_param_not_reported() {
    let src = "fn id[T](x: T) -> T { x }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "generic fn type param should not be reported"
    );
}

#[test]
fn generic_impl_multiple_params_not_reported() {
    let src = "impl[K, V] Map[K, V] { fn get(&self, key: K) -> Option[V]; }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "multiple generic type params should not be reported"
    );
}

#[test]
fn generic_impl_undefined_target_reported() {
    let src = "impl[S] NonExistent[S] { fn foo(&mut self, value: S); }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_err(),
        "undefined impl target should be reported even with type params"
    );
}

#[test]
fn std_vec_bs_generic_impl_resolves() {
    let module = parse(include_str!("../../../std/vec.bs")).expect("vec.bs parses");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "std/vec.bs with generic impl should resolve: {:?}",
        result
    );
}

#[test]
fn std_map_bs_generic_impl_resolves() {
    let module = parse(include_str!("../../../std/map.bs")).expect("map.bs parses");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "std/map.bs with generic impl should resolve: {:?}",
        result
    );
}

#[test]
fn std_ops_bs_range_types_resolve() {
    // ops.bs references `impl Iterator[T]` from iter.bs, so it must be
    // resolved in the context of the full std tree.
    let std_loaded = bs_resolve::load_std();
    let result = Resolver::resolve_loaded(&std_loaded);
    assert!(
        result.is_ok(),
        "std tree (including ops.bs) should resolve: {:?}",
        result
    );
}

#[test]
fn std_lib_bs_re_exports_range_types() {
    // lib.bs has `use ops::Range;` etc. — these re-exports should resolve.
    let module = parse(include_str!("../../../std/lib.bs")).expect("lib.bs parses");
    let result = Resolver::resolve(&module);
    assert!(
        result.is_ok(),
        "lib.bs with use re-exports should resolve: {:?}",
        result
    );
}

#[test]
fn range_type_visible_with_std() {
    // With std loaded, `Range` should be visible in the root module.
    let src = "fn main() { let r = 1..10; }";
    let module = parse(src).expect("parse");
    let result = Resolver::resolve_with_std(&module);
    assert!(
        result.is_ok(),
        "Range should be visible with std: {:?}",
        result
    );
}
